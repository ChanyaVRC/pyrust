//! The `_csv.reader` parser — CPython 3.12.3's `parse_process_char` /
//! `Reader_iternext` state machine (`Modules/_csv.c`, issue #3340).
//!
//! The state machine is carried across the physical lines pulled from the
//! input iterator, so a quoted field or an escaped newline can span several
//! lines; `EOL` (`None` here) is fed after the last character of each line.

use std::cell::Cell;
use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::{Interpreter, is_stop_iteration_error};
use crate::value::{Value, ValueKind};

use super::dialect::{DialectCfg, Quoting};

/// Native payload of a `_csv.reader` instance.
pub(super) struct ReaderState {
    pub(super) input_iter: Value,
    pub(super) dialect: Value,
    pub(super) cfg: Rc<DialectCfg>,
    pub(super) line_num: Cell<usize>,
}

/// `ParserState`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    StartRecord,
    StartField,
    EscapedChar,
    InField,
    InQuotedField,
    EscapeInQuotedField,
    QuoteInQuotedField,
    EatCrnl,
    AfterEscapedCrnl,
}

struct Parser<'a> {
    cfg: &'a DialectCfg,
    state: State,
    fields: Vec<Value>,
    field: String,
    /// Length of `field` in characters (CPython's `field_len`).
    field_len: usize,
    numeric_field: bool,
    field_limit: i64,
}

#[inline]
fn is_crlf(c: Option<char>) -> bool {
    matches!(c, Some('\n' | '\r'))
}

impl<'a> Parser<'a> {
    fn new(cfg: &'a DialectCfg) -> Self {
        Parser {
            cfg,
            state: State::StartRecord,
            fields: Vec::new(),
            field: String::new(),
            field_len: 0,
            numeric_field: false,
            field_limit: super::field_limit(),
        }
    }

    /// `parse_save_field`.
    fn save_field(&mut self, interp: &mut Interpreter) -> Result<()> {
        let text = std::mem::take(&mut self.field);
        self.field_len = 0;
        let value = if self.numeric_field {
            self.numeric_field = false;
            super::call_builtin(interp, "float", &[Value::string(text)])?
        } else {
            Value::string(text)
        };
        self.fields.push(value);
        Ok(())
    }

    /// `parse_add_char`.
    fn add_char(&mut self, c: char) -> Result<()> {
        if self.field_len as i64 >= self.field_limit {
            return Err(super::csv_error(format!(
                "field larger than field limit ({})",
                self.field_limit
            )));
        }
        self.field.push(c);
        self.field_len += 1;
        Ok(())
    }

    /// Finish the current field at an end of line: `[fields]` is complete
    /// when `c` is `EOL`, otherwise the rest of the line terminator is eaten.
    fn end_line(&mut self, interp: &mut Interpreter, c: Option<char>) -> Result<()> {
        self.save_field(interp)?;
        self.state = if c.is_none() {
            State::StartRecord
        } else {
            State::EatCrnl
        };
        Ok(())
    }

    /// `parse_process_char`; `c == None` is CPython's `EOL` sentinel.
    fn process_char(&mut self, interp: &mut Interpreter, c: Option<char>) -> Result<()> {
        let cfg = self.cfg;
        let quote_on = cfg.quoting != Quoting::None;
        let is_quote = |c: Option<char>| quote_on && c.is_some() && c == cfg.quotechar;
        let is_escape = |c: Option<char>| c.is_some() && c == cfg.escapechar;
        let is_delim = |c: Option<char>| c == Some(cfg.delimiter);

        if self.state == State::StartRecord {
            if c.is_none() {
                // empty line - return []
                return Ok(());
            }
            if is_crlf(c) {
                self.state = State::EatCrnl;
                return Ok(());
            }
            // normal character - handle as START_FIELD
            self.state = State::StartField;
        }

        match self.state {
            State::StartRecord => unreachable!("handled above"),
            State::StartField => {
                // expecting field
                if is_crlf(c) || c.is_none() {
                    // save empty field - return [fields]
                    self.end_line(interp, c)?;
                } else if is_quote(c) {
                    // start quoted field
                    self.state = State::InQuotedField;
                } else if is_escape(c) {
                    // possible escaped character
                    self.state = State::EscapedChar;
                } else if c == Some(' ') && cfg.skipinitialspace {
                    // ignore spaces at start of field
                } else if is_delim(c) {
                    // save empty field
                    self.save_field(interp)?;
                } else if let Some(ch) = c {
                    // begin new unquoted field
                    if cfg.quoting == Quoting::NonNumeric {
                        self.numeric_field = true;
                    }
                    self.add_char(ch)?;
                    self.state = State::InField;
                }
            }
            State::EscapedChar => {
                if let Some(ch @ ('\n' | '\r')) = c {
                    self.add_char(ch)?;
                    self.state = State::AfterEscapedCrnl;
                } else {
                    self.add_char(c.unwrap_or('\n'))?;
                    self.state = State::InField;
                }
            }
            State::AfterEscapedCrnl if c.is_none() => {}
            // `AFTER_ESCAPED_CRNL` falls through to `IN_FIELD` for any other
            // character *without* leaving its state: an ordinary character
            // keeps waiting for the record's real line end.
            State::InField | State::AfterEscapedCrnl => {
                // in unquoted field
                if is_crlf(c) || c.is_none() {
                    // end of line - return [fields]
                    self.end_line(interp, c)?;
                } else if is_escape(c) {
                    // possible escaped character
                    self.state = State::EscapedChar;
                } else if is_delim(c) {
                    // save field - wait for new field
                    self.save_field(interp)?;
                    self.state = State::StartField;
                } else if let Some(ch) = c {
                    // normal character - save in field
                    self.add_char(ch)?;
                }
            }
            State::InQuotedField => {
                // in quoted field
                if c.is_none() {
                } else if is_escape(c) {
                    // Possible escape character
                    self.state = State::EscapeInQuotedField;
                } else if is_quote(c) {
                    self.state = if cfg.doublequote {
                        // doublequote; " represented by ""
                        State::QuoteInQuotedField
                    } else {
                        // end of quote part of field
                        State::InField
                    };
                } else if let Some(ch) = c {
                    // normal character - save in field
                    self.add_char(ch)?;
                }
            }
            State::EscapeInQuotedField => {
                self.add_char(c.unwrap_or('\n'))?;
                self.state = State::InQuotedField;
            }
            State::QuoteInQuotedField => {
                // doublequote - seen a quote in a quoted field
                if is_quote(c) {
                    // save "" as "
                    if let Some(ch) = c {
                        self.add_char(ch)?;
                    }
                    self.state = State::InQuotedField;
                } else if is_delim(c) {
                    // save field - wait for new field
                    self.save_field(interp)?;
                    self.state = State::StartField;
                } else if is_crlf(c) || c.is_none() {
                    // end of line - return [fields]
                    self.end_line(interp, c)?;
                } else if !cfg.strict {
                    if let Some(ch) = c {
                        self.add_char(ch)?;
                    }
                    self.state = State::InField;
                } else {
                    // illegal
                    return Err(super::csv_error(format!(
                        "'{}' expected after '{}'",
                        cfg.delimiter,
                        cfg.quotechar.unwrap_or('"')
                    )));
                }
            }
            State::EatCrnl => {
                if is_crlf(c) {
                } else if c.is_none() {
                    self.state = State::StartRecord;
                } else {
                    return Err(super::csv_error(
                        "new-line character seen in unquoted field - do you need to open the file with newline=''?",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Fast unquoted ASCII/UTF-8 single-line scan using SIMD `memchr3`/`memchr`.
///
/// Returns `Some(fields)` only when the dialect has no escapechar, no
/// `QUOTE_NONNUMERIC`, no `skipinitialspace`, ASCII delimiter/quotechar, and
/// the line (after stripping at most one trailing `\r\n`, `\n`, or `\r`)
/// contains no quote character, no embedded `\r`/`\n`, and every field's byte
/// length is within `field_limit` (guaranteeing its char length is too).
/// Any special byte or oversized field returns `None` so the caller falls back
/// to the exact [`Parser::process_char`] state machine.
fn try_fast_unquoted_line(text: &str, cfg: &DialectCfg, field_limit: i64) -> Option<Vec<Value>> {
    if cfg.escapechar.is_some()
        || cfg.quoting == Quoting::NonNumeric
        || cfg.skipinitialspace
        || !cfg.delimiter.is_ascii()
    {
        return None;
    }
    let delim_b = cfg.delimiter as u8;
    if delim_b == b'\n' || delim_b == b'\r' {
        return None;
    }
    let quote_b = if cfg.quoting == Quoting::None {
        None
    } else {
        let q = cfg.quotechar?;
        if !q.is_ascii() {
            return None;
        }
        let qb = q as u8;
        if qb == delim_b {
            return None;
        }
        Some(qb)
    };

    let bytes = text.as_bytes();
    let body = if let Some(b) = bytes.strip_suffix(b"\r\n") {
        b
    } else if let Some(b) = bytes.strip_suffix(b"\n") {
        b
    } else if let Some(b) = bytes.strip_suffix(b"\r") {
        b
    } else {
        bytes
    };

    if body.is_empty() {
        return Some(Vec::new());
    }

    if let Some(qb) = quote_b {
        if memchr::memchr3(qb, b'\n', b'\r', body).is_some() {
            return None;
        }
    } else if memchr::memchr2(b'\n', b'\r', body).is_some() {
        return None;
    }

    let mut fields = Vec::with_capacity(8);
    let mut start = 0usize;
    while let Some(rel) = memchr::memchr(delim_b, &body[start..]) {
        let end = start + rel;
        let slice = &text[start..end];
        if !slice.is_empty() && (slice.len() as i64) > field_limit {
            return None;
        }
        fields.push(Value::string(slice));
        start = end + 1;
    }
    let last = &text[start..body.len()];
    if !last.is_empty() && (last.len() as i64) > field_limit {
        return None;
    }
    fields.push(Value::string(last));
    Some(fields)
}

#[inline]
fn bump_line_num(
    this: &Value,
    inline_state: Option<&Rc<std::cell::RefCell<dyn std::any::Any>>>,
) -> Result<()> {
    if let Some(rc) = inline_state
        && let Ok(guard) = rc.try_borrow()
        && let Some(st) = guard.downcast_ref::<ReaderState>()
    {
        st.line_num.set(st.line_num.get() + 1);
        return Ok(());
    }
    super::with_reader_state(this, |st| {
        st.line_num.set(st.line_num.get() + 1);
        Ok(())
    })
}

/// `Reader_iternext`: parse and return the next record.
pub(super) fn next_record(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let inline_state = match this.kind() {
        ValueKind::PyInstance(inst) => inst.borrow().attrs.native_state_inline().cloned(),
        _ => None,
    };
    let (input_iter, cfg) = if let Some(rc) = &inline_state
        && let Ok(guard) = rc.try_borrow()
        && let Some(st) = guard.downcast_ref::<ReaderState>()
    {
        (st.input_iter.clone(), Rc::clone(&st.cfg))
    } else {
        super::with_reader_state(this, |st| Ok((st.input_iter.clone(), Rc::clone(&st.cfg))))?
    };

    // Pull the first physical line before constructing `Parser`: simple
    // unquoted rows complete in one SIMD scan without allocating a scratch
    // field buffer or running `process_char`.
    let saved = pyrust_core::take_captured_error_frames();
    let first_line = interp.call_next(&input_iter, None)?;
    if saved.is_some() {
        pyrust_core::restore_captured_error_frames(saved);
    }
    let Some(first_text) = super::str_text(&first_line) else {
        return Err(super::csv_error(format!(
            "iterator should return strings, not {} (the file should be opened in text mode)",
            super::type_name(&first_line)
        )));
    };
    bump_line_num(this, inline_state.as_ref())?;
    let field_limit = super::field_limit();
    if let Some(fields) = try_fast_unquoted_line(&first_text, &cfg, field_limit) {
        return Ok(Value::list(fields));
    }

    let mut parser = Parser::new(&cfg);
    parser.field_limit = field_limit;
    for ch in first_text.chars() {
        parser.process_char(interp, Some(ch))?;
    }
    parser.process_char(interp, None)?;
    if parser.state == State::StartRecord {
        return Ok(Value::list(parser.fields));
    }

    loop {
        let saved = pyrust_core::take_captured_error_frames();
        let line = match interp.call_next(&input_iter, None) {
            Ok(line) => {
                if saved.is_some() {
                    pyrust_core::restore_captured_error_frames(saved);
                }
                line
            }
            Err(err) if is_stop_iteration_error(&err) => {
                // End of input inside a record.
                if parser.field_len != 0 || parser.state == State::InQuotedField {
                    pyrust_core::restore_captured_error_frames(saved);
                    if cfg.strict {
                        return Err(super::csv_error("unexpected end of data"));
                    }
                    parser.save_field(interp)?;
                    break;
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        };
        let Some(text) = super::str_text(&line) else {
            return Err(super::csv_error(format!(
                "iterator should return strings, not {} (the file should be opened in text mode)",
                super::type_name(&line)
            )));
        };
        bump_line_num(this, inline_state.as_ref())?;
        parser.field_limit = super::field_limit();
        for ch in text.chars() {
            parser.process_char(interp, Some(ch))?;
        }
        parser.process_char(interp, None)?;
        if parser.state == State::StartRecord {
            break;
        }
    }
    Ok(Value::list(parser.fields))
}
