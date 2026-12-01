//! `_Accumulator` and `_ValueFormatter` of `Lib/email/header.py`: the RFC 2822
//! folding algorithm, on code points (a lone surrogate counts as one).

use crate::builtin_modules::email_parseaddr::support::{call, method, module_attr, text_of};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

/// Number of code points of `text`.
pub(super) fn cp_len(text: &str) -> i64 {
    pyrust_core::str_codepoint_count(text) as i64
}

/// The first code point of `text`.
fn first_cp(text: &str) -> Option<u32> {
    pyrust_core::cesu8_next_codepoint(text, 0).map(|(cp, _)| cp)
}

/// The last code point of `text`.
fn last_cp(text: &str) -> Option<u32> {
    pyrust_core::cesu8_prev_codepoint(text, text.len()).map(|(cp, _)| cp)
}

/// `bool(text) and text.isspace()`.
pub(super) fn is_space_text(text: &str) -> bool {
    !text.is_empty()
        && super::super::email_parseaddr::support::code_points(text)
            .all(|(_, _, cp)| pyrust_builtins::string::is_python_space_cp(cp))
}

/// `_Accumulator`: the `(fws, part)` pairs of the line being built, plus the
/// size of the header name already on it.
#[derive(Clone, Default)]
pub(super) struct Accumulator {
    pub(super) initial_size: i64,
    pub(super) parts: Vec<(String, String)>,
}

impl Accumulator {
    pub(super) fn new(initial_size: i64) -> Self {
        Self {
            initial_size,
            parts: Vec::new(),
        }
    }

    pub(super) fn push(&mut self, fws: String, string: String) {
        self.parts.push((fws, string));
    }

    pub(super) fn pop_from(&mut self, i: usize) -> Vec<(String, String)> {
        let i = i.min(self.parts.len());
        self.parts.split_off(i)
    }

    /// `pop()`: the last pair, or `('', '')` when empty.
    pub(super) fn pop(&mut self) -> (String, String) {
        self.parts.pop().unwrap_or_default()
    }

    /// `len(self)`: the initial size plus the length of every pair.
    pub(super) fn len(&self) -> i64 {
        self.parts.iter().fold(self.initial_size, |n, (fws, part)| {
            n + cp_len(fws) + cp_len(part)
        })
    }

    /// `str(self)`.
    pub(super) fn text(&self) -> String {
        let mut out = String::new();
        for (fws, part) in &self.parts {
            out.push_str(fws);
            out.push_str(part);
        }
        out
    }

    pub(super) fn reset(&mut self, startval: Option<Vec<(String, String)>>) {
        self.parts = startval.unwrap_or_default();
        self.initial_size = 0;
    }

    pub(super) fn is_onlyws(&self) -> bool {
        self.initial_size == 0 && (self.parts.is_empty() || is_space_text(&self.text()))
    }

    pub(super) fn part_count(&self) -> usize {
        self.parts.len()
    }
}

/// `_ValueFormatter`.
pub(super) struct Formatter {
    pub(super) maxlen: i64,
    pub(super) continuation_ws: String,
    pub(super) continuation_ws_len: i64,
    pub(super) splitchars: String,
    /// Type name of a `splitchars` that is not a `str` (iterating it raises
    /// only when a line actually has to be split).
    pub(super) bad_splitchars: Option<String>,
    /// Type name of a `maxlen` that is not an `int` (comparing it raises
    /// only when a line is measured).
    pub(super) bad_maxlen: Option<String>,
    pub(super) lines: Vec<String>,
    pub(super) current_line: Accumulator,
}

/// The text of a string argument, or the `TypeError` CPython raises for the
/// operation `what` on a non-string.
fn string_arg(value: &Value, what: &str) -> Result<String> {
    text_of(value).map(|text| text.into_owned()).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "{what} must be str, not {}",
                super::super::email_parseaddr::support::type_name(value)
            ),
        )
    })
}

impl Formatter {
    pub(super) fn new(
        headerlen: i64,
        maxlen: i64,
        continuation_ws: String,
        splitchars: String,
    ) -> Self {
        Self {
            maxlen,
            continuation_ws_len: cp_len(&continuation_ws),
            continuation_ws,
            splitchars,
            bad_splitchars: None,
            bad_maxlen: None,
            lines: Vec::new(),
            current_line: Accumulator::new(headerlen),
        }
    }

    /// `_str(linesep)`.
    pub(super) fn text(&mut self, linesep: &str) -> String {
        self.newline();
        self.lines.join(linesep)
    }

    pub(super) fn newline(&mut self) {
        let end_of_line = self.current_line.pop();
        if !(end_of_line.0 == " " && end_of_line.1.is_empty()) {
            self.current_line.push(end_of_line.0, end_of_line.1);
        }
        if self.current_line.len() > 0 {
            if self.current_line.is_onlyws() && !self.lines.is_empty() {
                let text = self.current_line.text();
                if let Some(last) = self.lines.last_mut() {
                    last.push_str(&text);
                }
            } else {
                self.lines.push(self.current_line.text());
            }
        }
        self.current_line.reset(None);
    }

    pub(super) fn add_transition(&mut self) {
        self.current_line.push(" ".to_string(), String::new());
    }

    /// `_maxlengths()`: the first line's length, then the continuation
    /// lines' length forever (an `itertools` chain, as a generator would
    /// yield them).
    pub(super) fn maxlengths(&self, interp: &mut Interpreter) -> Result<Value> {
        if let Some(kind) = &self.bad_maxlen {
            return Err(PyError::named(
                "TypeError",
                format!("unsupported operand type(s) for -: '{kind}' and 'int'"),
            ));
        }
        let first = Value::int(self.maxlen - self.current_line.len());
        let rest = Value::int(self.maxlen - self.continuation_ws_len);
        let repeat = module_attr(interp, "itertools", "repeat")?;
        let chain = module_attr(interp, "itertools", "chain")?;
        let repeated = call(interp, repeat, &[rest])?;
        call(interp, chain, &[Value::list(vec![first]), repeated])
    }

    /// `feed(fws, string, charset)`.
    pub(super) fn feed(
        &mut self,
        interp: &mut Interpreter,
        fws: &str,
        string: &str,
        charset: &Value,
    ) -> Result<()> {
        let header_encoding = interp.get_attr(charset, "header_encoding")?;
        // If the charset has no header encoding (i.e. it is an ASCII
        // encoding) then we must split the header at the "highest level
        // syntactic break" possible.
        if header_encoding.is_none() {
            return self.ascii_split(fws, string);
        }
        // Otherwise, we're doing either a Base64 or a quoted-printable
        // encoding which means we don't need to split the line on syntactic
        // breaks.
        let maxlengths = self.maxlengths(interp)?;
        let encoded = method(
            interp,
            charset,
            "header_encode_lines",
            &[Value::string(string), maxlengths],
        )?;
        let mut encoded_lines = interp.collect_iterable(&encoded)?.into_iter();
        // The first element extends the current line, but if it's None then
        // nothing more fit on the current line so start a new line.
        let Some(first_line) = encoded_lines.next() else {
            return Ok(());
        };
        if !first_line.is_none() {
            let first_line = string_arg(&first_line, "encoded line")?;
            self.append_chunk(fws.to_string(), first_line)?;
        }
        let mut rest: Vec<Value> = encoded_lines.collect();
        let Some(last_line) = rest.pop() else {
            // There was only one line.
            return Ok(());
        };
        self.newline();
        let last_line = string_arg(&last_line, "encoded line")?;
        self.current_line
            .push(self.continuation_ws.clone(), last_line);
        // Everything else are full lines in themselves.
        for line in rest {
            let line = string_arg(&line, "encoded line")?;
            self.lines.push(format!("{}{line}", self.continuation_ws));
        }
        Ok(())
    }

    /// `_ascii_split(fws, string, splitchars)`: feed the folding-whitespace
    /// separated parts of `fws + string` to `_append_chunk`.
    pub(super) fn ascii_split(&mut self, fws: &str, string: &str) -> Result<()> {
        let text = format!("{fws}{string}");
        for (fws_part, part) in split_fws_pairs(&text) {
            self.append_chunk(fws_part, part)?;
        }
        Ok(())
    }

    /// `_append_chunk(fws, string)`.
    pub(super) fn append_chunk(&mut self, fws: String, string: String) -> Result<()> {
        self.current_line.push(fws, string);
        if let Some(kind) = &self.bad_maxlen {
            return Err(PyError::named(
                "TypeError",
                format!("'>' not supported between instances of 'int' and '{kind}'"),
            ));
        }
        if self.current_line.len() <= self.maxlen {
            return Ok(());
        }
        if let Some(kind) = &self.bad_splitchars {
            return Err(PyError::named(
                "TypeError",
                format!("'{kind}' object is not iterable"),
            ));
        }
        // Find the best split point, working backward from the end.  There
        // might be none, on a long first line.
        let mut split_at = None;
        'search: for (_, _, ch) in
            super::super::email_parseaddr::support::code_points(&self.splitchars)
        {
            for i in (1..self.current_line.part_count()).rev() {
                if pyrust_builtins::string::is_python_space_cp(ch) {
                    let cur_fws = &self.current_line.parts[i].0;
                    if first_cp(cur_fws) == Some(ch) {
                        split_at = Some(i);
                        break 'search;
                    }
                }
                let prevpart = &self.current_line.parts[i - 1].1;
                if last_cp(prevpart) == Some(ch) {
                    split_at = Some(i);
                    break 'search;
                }
            }
        }
        match split_at {
            None => {
                let (mut fws, part) = self.current_line.pop();
                if self.current_line.initial_size > 0 {
                    // There will be a header, so leave it on a line by itself.
                    self.newline();
                    if fws.is_empty() {
                        // We don't use continuation_ws here because the
                        // whitespace after a header should always be a space.
                        fws = " ".to_string();
                    }
                }
                self.current_line.push(fws, part);
            }
            Some(i) => {
                let remainder = self.current_line.pop_from(i);
                self.lines.push(self.current_line.text());
                self.current_line.reset(Some(remainder));
            }
        }
        Ok(())
    }
}

/// `re.split("([ \t]+)", text)` reshaped as `_ascii_split` does: the
/// `(folding whitespace, part)` pairs of `text`.
pub(super) fn split_fws_pairs(text: &str) -> Vec<(String, String)> {
    // `re.split` with a capturing group: parts and separators alternate,
    // starting and ending with a part.
    let mut tokens: Vec<&str> = Vec::new();
    let bytes = text.as_bytes();
    let (mut start, mut i) = (0, 0);
    while i < bytes.len() {
        if bytes[i] == b' ' || bytes[i] == b'\t' {
            let run = i;
            while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
            tokens.push(&text[start..run]);
            tokens.push(&text[run..i]);
            start = i;
        } else {
            i += 1;
        }
    }
    tokens.push(&text[start..]);
    // `if parts[0]: parts[:0] = ['']  else: parts.pop(0)`.
    let mut items: Vec<&str> = Vec::with_capacity(tokens.len() + 1);
    if tokens[0].is_empty() {
        items.extend(&tokens[1..]);
    } else {
        items.push("");
        items.extend(&tokens);
    }
    // `zip(*[iter(parts)] * 2)`: consecutive pairs, an odd leftover dropped.
    let mut iter = items.into_iter();
    std::iter::from_fn(|| Some((iter.next()?, iter.next()?)))
        .map(|(fws, part)| (fws.to_string(), part.to_string()))
        .collect()
}
