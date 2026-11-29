//! The TOML 1.0.0 parser of CPython 3.12.3's `Lib/tomllib/_parser.py`.
//!
//! Each method mirrors the source function of the same name: same checks,
//! same order, same error messages and positions.  The document is scanned
//! as bytes (every syntax character is ASCII, and a Python `str` is stored
//! as UTF-8 with lone surrogates as CESU-8, so a multi-byte sequence never
//! contains an ASCII byte); positions become code-point coordinates only
//! when an error message is built.
//!
//! Every function that is a Python `def` in CPython enters one native frame
//! (`support::frame`), so deeply nested arrays and inline tables raise
//! `RecursionError` at exactly the depth CPython does instead of exhausting
//! the native stack.

use std::rc::Rc;

use super::datetime::{match_datetime, match_localtime, match_to_datetime, match_to_localtime};
use super::nest::{Arena, EXPLICIT_NEST, FROZEN, Flags, Item, NestError, ROOT, empty_list_error};
use super::number::{float_value, int_value, match_number};
use super::support::{
    Chain, Context, State, builtin_exception, call, decode_error, frame, value_error,
};
use crate::builtin_modules::json::support::with_stack;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, primitive_class_by_name};
use crate::value::{Value, ValueKind};

/// The `parse_float` callable of one `loads` call.
pub(super) enum ParseFloat {
    /// The builtin `float` (`make_safe_parse_float` returns it unwrapped).
    Float,
    /// Any other callable, wrapped by `safe_parse_float`.
    Custom(Value),
}

/// `ILLEGAL_BASIC_STR_CHARS` (= `ILLEGAL_LITERAL_STR_CHARS` =
/// `ILLEGAL_COMMENT_CHARS`): ASCII control characters except tab.
fn illegal_basic(c: u8) -> bool {
    (c < 0x20 && c != b'\t') || c == 0x7f
}

/// `ILLEGAL_MULTILINE_BASIC_STR_CHARS` (=
/// `ILLEGAL_MULTILINE_LITERAL_STR_CHARS`): also allows the newline.
fn illegal_multiline(c: u8) -> bool {
    illegal_basic(c) && c != b'\n'
}

/// `TOML_WS`.
fn is_ws(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

/// `TOML_WS_AND_NEWLINE`.
fn is_ws_or_newline(c: u8) -> bool {
    is_ws(c) || c == b'\n'
}

/// `BARE_KEY_CHARS`.
fn is_bare_key(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b'_'
}

/// `KEY_INITIAL_CHARS`.
fn is_key_initial(c: u8) -> bool {
    is_bare_key(c) || c == b'"' || c == b'\''
}

/// The byte length of the code point starting at lead byte `c` (CESU-8
/// surrogates have a three-byte lead, like the BMP).
fn code_point_len(c: u8) -> usize {
    match c {
        0xf0.. => 4,
        0xe0.. => 3,
        0xc0.. => 2,
        _ => 1,
    }
}

/// `repr(s)` of a Python `str`.
fn str_repr(s: &str) -> String {
    Value::string(s).repr_raw()
}

/// `str(key)` of a key tuple: `('a',)`, `('a', 'b')`, `()`.
fn key_repr(key: &[&str]) -> String {
    let parts: Vec<String> = key.iter().map(|part| str_repr(part)).collect();
    match parts.len() {
        1 => format!("({},)", parts[0]),
        _ => format!("({})", parts.join(", ")),
    }
}

/// `coord_repr(src, pos)` of `suffixed_err`, in code points.
fn coord_repr(src: &str, pos: usize) -> String {
    let b = src.as_bytes();
    if pos >= b.len() {
        return "end of document".to_string();
    }
    let before = &b[..pos];
    let line = before.iter().filter(|c| **c == b'\n').count() + 1;
    let line_start = before
        .iter()
        .rposition(|c| *c == b'\n')
        .map_or(0, |i| i + 1);
    let column = b[line_start..pos]
        .iter()
        .filter(|c| !(0x80..0xc0).contains(*c))
        .count()
        + 1;
    format!("line {line}, column {column}")
}

fn as_strs(key: &[String]) -> Vec<&str> {
    key.iter().map(String::as_str).collect()
}

/// `isinstance(value, (dict, list))`.
fn is_dict_or_list(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    match value.kind() {
        ValueKind::Dict(_) | ValueKind::List(_) => return Ok(true),
        ValueKind::None
        | ValueKind::Bool(_)
        | ValueKind::Int(_)
        | ValueKind::BigInt(_)
        | ValueKind::Float(_)
        | ValueKind::Str(_)
        | ValueKind::Tuple(_) => return Ok(false),
        _ => {}
    }
    let classes: Vec<Value> = ["dict", "list"]
        .into_iter()
        .filter_map(primitive_class_by_name)
        .map(Value::py_class)
        .collect();
    let result = call(
        interp,
        Value::builtin_function("isinstance"),
        &[value.clone(), Value::tuple(classes)],
    )?;
    interp.truthy_value(&result)
}

/// `loads` after `src = s.replace("\r\n", "\n")`; the caller has entered
/// the `loads` frame.
pub(super) fn parse(
    interp: &mut Interpreter,
    state: Rc<State>,
    src: &str,
    parse_float: ParseFloat,
) -> Result<Value> {
    let mut parser = Parser {
        interp,
        state,
        src,
        parse_float,
        arena: Arena::new(),
        flags: Flags::new(),
    };
    parser.run()?;
    Ok(parser.arena.build(Item::Table(ROOT)))
}

struct Parser<'a> {
    interp: &'a mut Interpreter,
    state: Rc<State>,
    src: &'a str,
    parse_float: ParseFloat,
    /// `out.data`, plus the tables and arrays of every inline value.
    arena: Arena,
    /// `out.flags`.
    flags: Flags,
}

impl Parser<'_> {
    fn bytes(&self) -> &[u8] {
        self.src.as_bytes()
    }

    // -- errors ------------------------------------------------------------

    /// `suffixed_err(src, pos, msg)`, raised with `chain`.
    fn error_chain(&mut self, pos: usize, msg: &str, chain: Chain) -> PyError {
        // `suffixed_err` and its nested `coord_repr` are Python frames.
        let _suffixed_err = match frame(self.interp) {
            Ok(guard) => guard,
            Err(err) => return err,
        };
        let coord = match frame(self.interp) {
            Ok(_coord_repr) => coord_repr(self.src, pos),
            Err(err) => return err,
        };
        decode_error(self.interp, format!("{msg} (at {coord})"), chain)
    }

    fn error(&mut self, pos: usize, msg: &str) -> PyError {
        self.error_chain(pos, msg, Chain::None)
    }

    /// The `"Cannot overwrite a value"` raised `from None` for a
    /// `NestedDict` `KeyError`.
    fn nest_error(&mut self, pos: usize, err: NestError) -> PyError {
        match err {
            NestError::Key(msg) => self.error_chain(
                pos,
                "Cannot overwrite a value",
                Chain::FromNone(Context::KeyError(msg.to_string())),
            ),
            NestError::EmptyList => empty_list_error(),
        }
    }

    // -- statements --------------------------------------------------------

    /// The statement loop of `loads`.
    fn run(&mut self) -> Result<()> {
        let mut pos = 0;
        let mut header: Vec<String> = Vec::new();
        loop {
            // 1. Skip line leading whitespace
            pos = self.skip_chars(pos, is_ws)?;

            // 2. Parse rules.
            let Some(&char) = self.bytes().get(pos) else {
                break;
            };
            if char == b'\n' {
                pos += 1;
                continue;
            }
            if is_key_initial(char) {
                pos = self.key_value_rule(pos, &header)?;
                pos = self.skip_chars(pos, is_ws)?;
            } else if char == b'[' {
                let second_char = self.bytes().get(pos + 1).copied();
                self.flags.finalize_pending(self.interp)?;
                let (next, key) = if second_char == Some(b'[') {
                    self.create_list_rule(pos)?
                } else {
                    self.create_dict_rule(pos)?
                };
                pos = self.skip_chars(next, is_ws)?;
                header = key;
            } else if char != b'#' {
                return Err(self.error(pos, "Invalid statement"));
            }

            // 3. Skip comment
            pos = self.skip_comment(pos)?;

            // 4. Expect end of line or end of file
            let Some(&char) = self.bytes().get(pos) else {
                break;
            };
            if char != b'\n' {
                return Err(
                    self.error(pos, "Expected newline or end of document after a statement")
                );
            }
            pos += 1;
        }
        Ok(())
    }

    fn skip_chars(&self, mut pos: usize, chars: fn(u8) -> bool) -> Result<usize> {
        let _frame = frame(self.interp)?;
        let b = self.bytes();
        while b.get(pos).is_some_and(|c| chars(*c)) {
            pos += 1;
        }
        Ok(pos)
    }

    fn skip_until(
        &mut self,
        pos: usize,
        expect: &str,
        error_on: fn(u8) -> bool,
        error_on_eof: bool,
    ) -> Result<usize> {
        let _frame = frame(self.interp)?;
        let len = self.src.len();
        let found = self
            .src
            .get(pos..)
            .and_then(|rest| rest.find(expect))
            .map(|i| pos + i);
        let new_pos = match found {
            Some(new_pos) => new_pos,
            None if error_on_eof => {
                let msg = format!("Expected {}", str_repr(expect));
                return Err(self.error_chain(len, &msg, Chain::FromNone(Context::ValueError)));
            }
            None => len,
        };
        let bad = self
            .bytes()
            .get(pos..new_pos)
            .and_then(|span| span.iter().position(|c| error_on(*c)));
        if let Some(i) = bad {
            let bad_pos = pos + i;
            let bad_char = char::from(self.bytes()[bad_pos]).to_string();
            let msg = format!("Found invalid character {}", str_repr(&bad_char));
            return Err(self.error(bad_pos, &msg));
        }
        Ok(new_pos)
    }

    fn skip_comment(&mut self, pos: usize) -> Result<usize> {
        let _frame = frame(self.interp)?;
        if self.bytes().get(pos) == Some(&b'#') {
            return self.skip_until(pos + 1, "\n", illegal_basic, false);
        }
        Ok(pos)
    }

    fn skip_comments_and_array_ws(&mut self, mut pos: usize) -> Result<usize> {
        let _frame = frame(self.interp)?;
        loop {
            let pos_before_skip = pos;
            pos = self.skip_chars(pos, is_ws_or_newline)?;
            pos = self.skip_comment(pos)?;
            if pos == pos_before_skip {
                return Ok(pos);
            }
        }
    }

    fn create_dict_rule(&mut self, pos: usize) -> Result<(usize, Vec<String>)> {
        let _frame = frame(self.interp)?;
        let pos = self.skip_chars(pos + 1, is_ws)?; // Skip "["
        let (pos, key) = self.parse_key(pos)?;
        let parts = as_strs(&key);

        if self.flags.is_(self.interp, &parts, EXPLICIT_NEST)?
            || self.flags.is_(self.interp, &parts, FROZEN)?
        {
            let msg = format!("Cannot declare {} twice", key_repr(&parts));
            return Err(self.error(pos, &msg));
        }
        self.flags.set(self.interp, &parts, EXPLICIT_NEST, false)?;
        if let Err(err) = self
            .arena
            .get_or_create_nest(self.interp, ROOT, &parts, true)?
        {
            return Err(self.nest_error(pos, err));
        }

        if self.bytes().get(pos) != Some(&b']') {
            return Err(self.error(pos, "Expected ']' at the end of a table declaration"));
        }
        Ok((pos + 1, key))
    }

    fn create_list_rule(&mut self, pos: usize) -> Result<(usize, Vec<String>)> {
        let _frame = frame(self.interp)?;
        let pos = self.skip_chars(pos + 2, is_ws)?; // Skip "[["
        let (pos, key) = self.parse_key(pos)?;
        let parts = as_strs(&key);

        if self.flags.is_(self.interp, &parts, FROZEN)? {
            let msg = format!("Cannot mutate immutable namespace {}", key_repr(&parts));
            return Err(self.error(pos, &msg));
        }
        // Free the namespace now that it points to another empty list item...
        self.flags.unset_all(self.interp, &parts)?;
        // ...but this key precisely is still prohibited from table declaration
        self.flags.set(self.interp, &parts, EXPLICIT_NEST, false)?;
        if let Err(err) = self.arena.append_nest_to_list(self.interp, &parts)? {
            return Err(self.nest_error(pos, err));
        }

        if !self.bytes()[pos..].starts_with(b"]]") {
            return Err(self.error(pos, "Expected ']]' at the end of an array declaration"));
        }
        Ok((pos + 2, key))
    }

    fn key_value_rule(&mut self, pos: usize, header: &[String]) -> Result<usize> {
        let _frame = frame(self.interp)?;
        let (pos, key, value) = self.parse_key_value_pair(pos)?;
        let abs_key: Vec<&str> = header.iter().chain(&key).map(String::as_str).collect();
        let (key_stem, abs_key_parent) = abs_key.split_last().expect("a key has a part");

        for i in 1..key.len() {
            let cont_key = &abs_key[..header.len() + i];
            // Check that dotted key syntax does not redefine an existing table
            if self.flags.is_(self.interp, cont_key, EXPLICIT_NEST)? {
                let msg = format!("Cannot redefine namespace {}", key_repr(cont_key));
                return Err(self.error(pos, &msg));
            }
            // Containers in the relative path can't be opened with the table
            // syntax or dotted key/value syntax in following table sections.
            self.flags
                .add_pending(self.interp, cont_key, EXPLICIT_NEST)?;
        }

        if self.flags.is_(self.interp, abs_key_parent, FROZEN)? {
            let msg = format!(
                "Cannot mutate immutable namespace {}",
                key_repr(abs_key_parent)
            );
            return Err(self.error(pos, &msg));
        }

        let nest = match self
            .arena
            .get_or_create_nest(self.interp, ROOT, abs_key_parent, true)?
        {
            Ok(nest) => nest,
            Err(err) => return Err(self.nest_error(pos, err)),
        };
        if self.arena.contains(nest, key_stem) {
            return Err(self.error(pos, "Cannot overwrite a value"));
        }
        // Mark inline table and array namespaces recursively immutable
        if value.is_container() {
            self.flags.set(self.interp, &abs_key, FROZEN, true)?;
        }
        self.arena.insert(nest, (*key_stem).to_string(), value);
        Ok(pos)
    }

    fn parse_key_value_pair(&mut self, pos: usize) -> Result<(usize, Vec<String>, Item)> {
        let _frame = frame(self.interp)?;
        let (pos, key) = self.parse_key(pos)?;
        if self.bytes().get(pos) != Some(&b'=') {
            return Err(self.error(pos, "Expected '=' after a key in a key/value pair"));
        }
        let pos = self.skip_chars(pos + 1, is_ws)?;
        let (pos, value) = self.parse_value(pos)?;
        Ok((pos, key, value))
    }

    fn parse_key(&mut self, pos: usize) -> Result<(usize, Vec<String>)> {
        let _frame = frame(self.interp)?;
        let (pos, key_part) = self.parse_key_part(pos)?;
        let mut key = vec![key_part];
        let mut pos = self.skip_chars(pos, is_ws)?;
        loop {
            if self.bytes().get(pos) != Some(&b'.') {
                return Ok((pos, key));
            }
            pos = self.skip_chars(pos + 1, is_ws)?;
            let (next, key_part) = self.parse_key_part(pos)?;
            key.push(key_part);
            pos = self.skip_chars(next, is_ws)?;
        }
    }

    fn parse_key_part(&mut self, pos: usize) -> Result<(usize, String)> {
        let _frame = frame(self.interp)?;
        match self.bytes().get(pos) {
            Some(c) if is_bare_key(*c) => {
                let end = self.skip_chars(pos, is_bare_key)?;
                Ok((end, self.src[pos..end].to_string()))
            }
            Some(b'\'') => self.parse_literal_str(pos),
            Some(b'"') => self.parse_one_line_basic_str(pos),
            _ => Err(self.error(pos, "Invalid initial character for a key part")),
        }
    }

    fn parse_one_line_basic_str(&mut self, pos: usize) -> Result<(usize, String)> {
        let _frame = frame(self.interp)?;
        self.parse_basic_str(pos + 1, false)
    }

    // -- containers --------------------------------------------------------

    fn parse_array(&mut self, pos: usize) -> Result<(usize, Item)> {
        let _frame = frame(self.interp)?;
        let mut array: Vec<Item> = Vec::new();
        let mut pos = self.skip_comments_and_array_ws(pos + 1)?;
        if self.bytes().get(pos) != Some(&b']') {
            loop {
                let (next, value) = self.parse_value(pos)?;
                array.push(value);
                pos = self.skip_comments_and_array_ws(next)?;

                match self.bytes().get(pos) {
                    Some(b']') => break,
                    Some(b',') => {}
                    _ => return Err(self.error(pos, "Unclosed array")),
                }
                pos = self.skip_comments_and_array_ws(pos + 1)?;
                if self.bytes().get(pos) == Some(&b']') {
                    break;
                }
            }
        }
        Ok((pos + 1, Item::Array(self.arena.new_array(array))))
    }

    fn parse_inline_table(&mut self, pos: usize) -> Result<(usize, Item)> {
        let _frame = frame(self.interp)?;
        let table = self.arena.new_table();
        let mut flags = Flags::new();

        let mut pos = self.skip_chars(pos + 1, is_ws)?;
        if self.bytes().get(pos) == Some(&b'}') {
            return Ok((pos + 1, Item::Table(table)));
        }
        loop {
            let (next, key, value) = self.parse_key_value_pair(pos)?;
            pos = next;
            let parts = as_strs(&key);
            let (key_stem, key_parent) = parts.split_last().expect("a key has a part");
            if flags.is_(self.interp, &parts, FROZEN)? {
                let msg = format!("Cannot mutate immutable namespace {}", key_repr(&parts));
                return Err(self.error(pos, &msg));
            }
            let nest = match self
                .arena
                .get_or_create_nest(self.interp, table, key_parent, false)?
            {
                Ok(nest) => nest,
                Err(err) => return Err(self.nest_error(pos, err)),
            };
            if self.arena.contains(nest, key_stem) {
                let msg = format!("Duplicate inline table key {}", str_repr(key_stem));
                return Err(self.error(pos, &msg));
            }
            let is_container = value.is_container();
            self.arena.insert(nest, (*key_stem).to_string(), value);
            pos = self.skip_chars(pos, is_ws)?;
            match self.bytes().get(pos) {
                Some(b'}') => return Ok((pos + 1, Item::Table(table))),
                Some(b',') => {}
                _ => return Err(self.error(pos, "Unclosed inline table")),
            }
            if is_container {
                flags.set(self.interp, &parts, FROZEN, true)?;
            }
            pos = self.skip_chars(pos + 1, is_ws)?;
        }
    }

    // -- strings -----------------------------------------------------------

    /// `parse_basic_str_escape(src, pos, multiline=...)`: the position after
    /// the escape and the character it stands for (`None` for a
    /// line-ending backslash).
    fn parse_basic_str_escape(
        &mut self,
        pos: usize,
        multiline: bool,
    ) -> Result<(usize, Option<char>)> {
        let _frame = frame(self.interp)?;
        let b = self.bytes();
        let next = b.get(pos + 1).copied();
        // `escape_id = src[pos : pos + 2]`, two code points.
        let id_end = pos + 1 + next.map_or(0, code_point_len);
        if multiline && matches!(next, Some(b' ' | b'\t' | b'\n')) {
            // Skip whitespace until next non-whitespace character or end of
            // the doc. Error if non-whitespace is found before newline.
            let mut pos = pos + 2;
            if next != Some(b'\n') {
                pos = self.skip_chars(pos, is_ws)?;
                match self.bytes().get(pos) {
                    None => return Ok((pos, None)),
                    Some(b'\n') => {}
                    Some(_) => return Err(self.error(pos, "Unescaped '\\' in a string")),
                }
                pos += 1;
            }
            pos = self.skip_chars(pos, is_ws_or_newline)?;
            return Ok((pos, None));
        }
        let replacement = match next {
            Some(b'u') => return self.parse_hex_char(pos + 2, 4),
            Some(b'U') => return self.parse_hex_char(pos + 2, 8),
            Some(b'b') => '\u{8}',
            Some(b't') => '\t',
            Some(b'n') => '\n',
            Some(b'f') => '\u{c}',
            Some(b'r') => '\r',
            Some(b'"') => '"',
            Some(b'\\') => '\\',
            _ => {
                let escape_id = self.src[pos..id_end].to_string();
                return Err(self.error_chain(
                    id_end,
                    "Unescaped '\\' in a string",
                    Chain::FromNone(Context::KeyError(escape_id)),
                ));
            }
        };
        Ok((pos + 2, Some(replacement)))
    }

    fn parse_basic_str_escape_multiline(&mut self, pos: usize) -> Result<(usize, Option<char>)> {
        let _frame = frame(self.interp)?;
        self.parse_basic_str_escape(pos, true)
    }

    fn parse_hex_char(&mut self, pos: usize, hex_len: usize) -> Result<(usize, Option<char>)> {
        let _frame = frame(self.interp)?;
        let hex_str = self
            .bytes()
            .get(pos..pos + hex_len)
            .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit));
        let Some(hex_str) = hex_str else {
            return Err(self.error(pos, "Invalid hex value"));
        };
        let hex_int = hex_str.iter().fold(0u32, |acc, c| {
            (acc << 4) | char::from(*c).to_digit(16).unwrap_or(0)
        });
        let pos = pos + hex_len;
        let scalar = {
            // `is_unicode_scalar_value(hex_int)`
            let _frame = frame(self.interp)?;
            char::from_u32(hex_int)
        };
        match scalar {
            Some(c) => Ok((pos, Some(c))),
            None => Err(self.error(pos, "Escaped character is not a Unicode scalar value")),
        }
    }

    fn parse_literal_str(&mut self, pos: usize) -> Result<(usize, String)> {
        let _frame = frame(self.interp)?;
        let start_pos = pos + 1; // Skip starting apostrophe
        let pos = self.skip_until(start_pos, "'", illegal_basic, true)?;
        Ok((pos + 1, self.src[start_pos..pos].to_string())) // Skip ending apostrophe
    }

    fn parse_multiline_str(&mut self, pos: usize, literal: bool) -> Result<(usize, String)> {
        let _frame = frame(self.interp)?;
        let mut pos = pos + 3;
        if self.bytes().get(pos) == Some(&b'\n') {
            pos += 1;
        }

        let (mut pos, mut result, delim) = if literal {
            let end_pos = self.skip_until(pos, "'''", illegal_multiline, true)?;
            (end_pos + 3, self.src[pos..end_pos].to_string(), '\'')
        } else {
            let (end, result) = self.parse_basic_str(pos, true)?;
            (end, result, '"')
        };

        // Add at maximum two extra apostrophes/quotes if the end sequence
        // is 4 or 5 chars long instead of just 3.
        for _ in 0..2 {
            if self.bytes().get(pos) != Some(&(delim as u8)) {
                break;
            }
            pos += 1;
            result.push(delim);
        }
        Ok((pos, result))
    }

    fn parse_basic_str(&mut self, mut pos: usize, multiline: bool) -> Result<(usize, String)> {
        let _frame = frame(self.interp)?;
        let error_on = if multiline {
            illegal_multiline
        } else {
            illegal_basic
        };
        let mut result = String::new();
        let mut start_pos = pos;
        loop {
            let Some(&char) = self.bytes().get(pos) else {
                return Err(self.error_chain(
                    pos,
                    "Unterminated string",
                    Chain::FromNone(Context::IndexError),
                ));
            };
            if char == b'"' {
                if !multiline {
                    result.push_str(&self.src[start_pos..pos]);
                    return Ok((pos + 1, result));
                }
                if self.bytes()[pos..].starts_with(b"\"\"\"") {
                    result.push_str(&self.src[start_pos..pos]);
                    return Ok((pos + 3, result));
                }
                pos += 1;
                continue;
            }
            if char == b'\\' {
                result.push_str(&self.src[start_pos..pos]);
                let (next, parsed_escape) = if multiline {
                    self.parse_basic_str_escape_multiline(pos)?
                } else {
                    self.parse_basic_str_escape(pos, false)?
                };
                result.extend(parsed_escape);
                pos = next;
                start_pos = pos;
                continue;
            }
            if error_on(char) {
                let msg = format!(
                    "Illegal character {}",
                    str_repr(&char::from(char).to_string())
                );
                return Err(self.error(pos, &msg));
            }
            pos += 1;
        }
    }

    // -- values ------------------------------------------------------------

    /// The safe `parse_float` (`make_safe_parse_float`) applied to `text`.
    fn parse_float(&mut self, text: &str) -> Result<Value> {
        let ParseFloat::Custom(parse_float) = &self.parse_float else {
            return float_value(text);
        };
        let parse_float = parse_float.clone();
        // `safe_parse_float(float_str)`
        let _frame = frame(self.interp)?;
        let float_value = call(self.interp, parse_float, &[Value::string(text)])?;
        if is_dict_or_list(self.interp, &float_value)? {
            return Err(value_error("parse_float must not return dicts or lists"));
        }
        Ok(float_value)
    }

    fn parse_value(&mut self, pos: usize) -> Result<(usize, Item)> {
        let _frame = frame(self.interp)?;
        // Every nesting level of arrays and inline tables passes through
        // here; with a raised recursion limit CPython keeps going on the
        // heap, so grow the native stack instead of overflowing it.
        with_stack(|| self.parse_value_inner(pos))
    }

    fn parse_value_inner(&mut self, pos: usize) -> Result<(usize, Item)> {
        let src = self.src;
        let b = src.as_bytes();
        let rest = &b[pos.min(b.len())..];

        match rest.first() {
            // Basic strings
            Some(b'"') => {
                let (end, s) = if rest.starts_with(b"\"\"\"") {
                    self.parse_multiline_str(pos, false)?
                } else {
                    self.parse_one_line_basic_str(pos)?
                };
                return Ok((end, Item::Scalar(Value::string(s))));
            }
            // Literal strings
            Some(b'\'') => {
                let (end, s) = if rest.starts_with(b"'''") {
                    self.parse_multiline_str(pos, true)?
                } else {
                    self.parse_literal_str(pos)?
                };
                return Ok((end, Item::Scalar(Value::string(s))));
            }
            // Booleans
            Some(b't') if rest.starts_with(b"true") => {
                return Ok((pos + 4, Item::Scalar(Value::bool_(true))));
            }
            Some(b'f') if rest.starts_with(b"false") => {
                return Ok((pos + 5, Item::Scalar(Value::bool_(false))));
            }
            // Arrays
            Some(b'[') => return self.parse_array(pos),
            // Inline tables
            Some(b'{') => return self.parse_inline_table(pos),
            _ => {}
        }

        // Dates and times
        if let Some(m) = match_datetime(b, pos) {
            let state = Rc::clone(&self.state);
            match match_to_datetime(self.interp, &state, &m)? {
                Ok(datetime_obj) => return Ok((m.end, Item::Scalar(datetime_obj))),
                Err(msg) => {
                    let cause =
                        builtin_exception(self.interp, "ValueError", &[Value::string(msg)])?;
                    return Err(self.error_chain(
                        pos,
                        "Invalid date or datetime",
                        Chain::From(cause),
                    ));
                }
            }
        }
        if let Some(m) = match_localtime(b, pos) {
            let state = Rc::clone(&self.state);
            let time_obj = match_to_localtime(self.interp, &state, &m)?;
            return Ok((m.end, Item::Scalar(time_obj)));
        }

        // Integers and "normal" floats.
        if let Some(m) = match_number(b, pos) {
            // `match_to_number(number_match, parse_float)`
            let _frame = frame(self.interp)?;
            let text = &src[pos..m.end];
            let value = if m.is_float {
                self.parse_float(text)?
            } else {
                int_value(text)?
            };
            return Ok((m.end, Item::Scalar(value)));
        }

        // Special floats
        let len = match (rest.get(..3), rest.get(..4)) {
            (Some(b"inf" | b"nan"), _) => 3,
            (_, Some(b"-inf" | b"+inf" | b"-nan" | b"+nan")) => 4,
            _ => return Err(self.error(pos, "Invalid value")),
        };
        let value = self.parse_float(&src[pos..pos + len])?;
        Ok((pos + len, Item::Scalar(value)))
    }
}
