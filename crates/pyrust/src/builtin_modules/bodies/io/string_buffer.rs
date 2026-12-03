//! Character-oriented buffer policy for `io.StringIO`.
//!
//! The `io` module facade owns Python argument validation and closed-stream
//! errors. This module owns Unicode-character cursor semantics, the `newline`
//! translation / line-splitting policy (CPython's `Modules/_io/stringio.c`), and
//! mutations of the `_buf` / `_pos` / `_nl` / `_seen` instance state.
//!
//! Character cursors are resolved to byte offsets by counting codepoint lead
//! bytes, never by decoding `char`s: the buffer may hold lone surrogates (e.g.
//! `surrogateescape`-decoded text that `email` feeds through a StringIO), and
//! a surrogate is not a valid `char` (#3315).

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use pyrust_core::{str_codepoint_count, str_codepoint_offset, str_codepoint_prefix};

use crate::error::{PyError, Result};
use crate::value::{PyInstance, Value, ValueKind};

use super::{get_pos, set_pos};

/// The `newline` mode of a `StringIO`: CPython's `readuniversal` /
/// `readtranslate` / `readnl` / `writenl` quadruple.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Newline {
    /// `newline=None`: universal newlines, translated to `\n` on write.
    Universal,
    /// `newline=""`: universal line splitting, no translation.
    Untranslated,
    /// `newline="\n"` (the default): no translation, split on `\n` only.
    Lf,
    /// `newline="\r"`: `\n` is written as `\r`, lines split on `\r` only.
    Cr,
    /// `newline="\r\n"`: `\n` is written as `\r\n`, lines split on `\r\n`.
    CrLf,
}

impl Newline {
    /// The mode of a legal `newline` text. CPython compares C strings, so a
    /// text starting with NUL counts as the empty string.
    pub(super) fn from_text(text: &str) -> Option<Newline> {
        match text {
            "\n" => Some(Newline::Lf),
            "\r" => Some(Newline::Cr),
            "\r\n" => Some(Newline::CrLf),
            _ if text.is_empty() || text.starts_with('\0') => Some(Newline::Untranslated),
            _ => None,
        }
    }

    /// The `readnl` value reported by `__getstate__`.
    fn to_value(self) -> Value {
        match self {
            Newline::Universal => Value::none(),
            Newline::Untranslated => Value::string(""),
            Newline::Lf => Value::string("\n"),
            Newline::Cr => Value::string("\r"),
            Newline::CrLf => Value::string("\r\n"),
        }
    }

    fn from_value(value: Option<&Value>) -> Newline {
        match value.map(Value::kind) {
            Some(ValueKind::None) => Newline::Universal,
            Some(ValueKind::Str(text)) => Newline::from_text(text).unwrap_or(Newline::Lf),
            _ => Newline::Lf,
        }
    }
}

const SEEN_LF: i64 = 1;
const SEEN_CR: i64 = 2;
const SEEN_CRLF: i64 = 4;

fn newline_mode(inst: &Rc<RefCell<PyInstance>>) -> Newline {
    Newline::from_value(inst.borrow().attrs.get_slot("_nl"))
}

/// Reset the stream: empty buffer, cursor 0, open, nothing seen, `newline` mode.
fn reset(inst: &Rc<RefCell<PyInstance>>, newline: Newline) {
    let mut attrs = inst.borrow_mut();
    attrs.attrs.insert_slot("_buf", Value::string(""));
    attrs.attrs.insert_slot("_pos", Value::int(0));
    attrs.attrs.insert_slot("_closed", Value::bool_(false));
    attrs.attrs.insert_slot("_nl", newline.to_value());
    attrs.attrs.insert_slot("_seen", Value::int(0));
}

/// `StringIO.__init__` state set-up: the initial value goes through the same
/// translation as `write()`, then the cursor returns to 0.
pub(super) fn initialize(
    inst: &Rc<RefCell<PyInstance>>,
    initial: &str,
    newline: Newline,
) -> Result<()> {
    reset(inst, newline);
    write(inst, initial)?;
    set_pos(inst, 0);
    Ok(())
}

/// `StringIO.__setstate__`: re-run `__init__(initial, newline)`, then keep the
/// already-translated text verbatim (it was translated when it was written).
pub(super) fn restore(
    inst: &Rc<RefCell<PyInstance>>,
    initial: &str,
    newline: Newline,
) -> Result<()> {
    initialize(inst, initial, newline)?;
    inst.borrow_mut()
        .attrs
        .insert_slot("_buf", Value::string(initial));
    Ok(())
}

/// The `readnl` item of `__getstate__`.
pub(super) fn newline_state(inst: &Rc<RefCell<PyInstance>>) -> Value {
    newline_mode(inst).to_value()
}

pub(super) fn is_initialized(inst: &Rc<RefCell<PyInstance>>) -> bool {
    matches!(
        inst.borrow().attrs.get_slot("_buf").map(Value::kind),
        Some(ValueKind::Str(_))
    )
}

/// The `newlines` property: the line endings seen so far, in the order
/// CPython's `IncrementalNewlineDecoder` reports them.
pub(super) fn newlines(inst: &Rc<RefCell<PyInstance>>) -> Value {
    if newline_mode(inst) != Newline::Universal && newline_mode(inst) != Newline::Untranslated {
        return Value::none();
    }
    let seen = match inst.borrow().attrs.get_slot("_seen").map(Value::kind) {
        Some(ValueKind::Int(bits)) => bits,
        _ => 0,
    };
    let mut kinds = Vec::new();
    if seen & SEEN_CR != 0 {
        kinds.push(Value::string("\r"));
    }
    if seen & SEEN_LF != 0 {
        kinds.push(Value::string("\n"));
    }
    if seen & SEEN_CRLF != 0 {
        kinds.push(Value::string("\r\n"));
    }
    match kinds.len() {
        0 => Value::none(),
        1 => kinds.remove(0),
        _ => Value::tuple(kinds),
    }
}

/// What `write()` stores for `text`, and the line-ending bits it contained.
fn translate_for_write(mode: Newline, text: &str) -> (Cow<'_, str>, i64) {
    match mode {
        Newline::Lf => (Cow::Borrowed(text), 0),
        Newline::Cr => (replace_lf(text, "\r"), 0),
        Newline::CrLf => (replace_lf(text, "\r\n"), 0),
        Newline::Universal | Newline::Untranslated => {
            let bytes = text.as_bytes();
            let (mut crlf, mut cr, mut lf) = (0usize, 0usize, 0usize);
            let mut i = 0;
            while i < bytes.len() {
                match bytes[i] {
                    b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                        crlf += 1;
                        i += 1;
                    }
                    b'\r' => cr += 1,
                    b'\n' => lf += 1,
                    _ => {}
                }
                i += 1;
            }
            let mut seen = 0;
            if lf > 0 {
                seen |= SEEN_LF;
            }
            if cr > 0 {
                seen |= SEEN_CR;
            }
            if crlf > 0 {
                seen |= SEEN_CRLF;
            }
            if mode == Newline::Universal && (crlf > 0 || cr > 0) {
                let translated = text.replace("\r\n", "\n").replace('\r', "\n");
                (Cow::Owned(translated), seen)
            } else {
                (Cow::Borrowed(text), seen)
            }
        }
    }
}

fn replace_lf<'a>(text: &'a str, with: &str) -> Cow<'a, str> {
    if text.as_bytes().contains(&b'\n') {
        Cow::Owned(text.replace('\n', with))
    } else {
        Cow::Borrowed(text)
    }
}

pub(super) fn contents(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<String> {
    match inst
        .borrow()
        .attrs
        .get_slot("_buf")
        .map(|value| value.kind())
    {
        Some(ValueKind::Str(buffer)) => Ok(buffer.to_string()),
        _ => Err(uninitialized(fn_name)),
    }
}

/// CPython's `CHECK_INITIALIZED` error (`__new__` ran but `__init__` did not).
fn uninitialized(_fn_name: &str) -> PyError {
    PyError::named(
        "ValueError",
        "I/O operation on uninitialized object".to_string(),
    )
}

fn character_len(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<usize> {
    match inst
        .borrow()
        .attrs
        .get_slot("_buf")
        .map(|value| value.kind())
    {
        Some(ValueKind::Str(buffer)) => Ok(str_codepoint_count(buffer)),
        _ => Err(uninitialized(fn_name)),
    }
}

/// Byte length of the line at the start of `window` (CPython's
/// `_PyIO_find_line_ending`): through the line terminator, or all of `window`
/// when it holds none. Every terminator is ASCII, so byte searches land on
/// codepoint boundaries.
fn line_end(window: &str, mode: Newline) -> usize {
    let bytes = window.as_bytes();
    let first = |needle: u8| {
        bytes
            .iter()
            .position(|&b| b == needle)
            .map_or(bytes.len(), |i| i + 1)
    };
    match mode {
        // The text was already translated on write: only `\n` is a terminator.
        Newline::Universal | Newline::Lf => first(b'\n'),
        Newline::Cr => first(b'\r'),
        Newline::CrLf => bytes
            .windows(2)
            .position(|pair| pair == b"\r\n")
            .map_or(bytes.len(), |i| i + 2),
        Newline::Untranslated => {
            for (i, &b) in bytes.iter().enumerate() {
                match b {
                    b'\n' => return i + 1,
                    b'\r' if bytes.get(i + 1) == Some(&b'\n') => return i + 2,
                    b'\r' => return i + 1,
                    _ => {}
                }
            }
            bytes.len()
        }
    }
}

pub(super) fn read(
    inst: &Rc<RefCell<PyInstance>>,
    size: Option<usize>,
    fn_name: &str,
) -> Result<String> {
    let buffer = contents(inst, fn_name)?;
    let total = str_codepoint_count(&buffer);
    let position = get_pos(inst);
    let start = usize::try_from(position).unwrap_or(usize::MAX).min(total);
    let end = match size {
        None => total,
        Some(size) => start.saturating_add(size).min(total),
    };
    let rest = &buffer[str_codepoint_offset(&buffer, start)..];
    let result = str_codepoint_prefix(rest, end - start).to_string();
    if position <= total as i64 {
        set_pos(inst, end as i64);
    }
    Ok(result)
}

pub(super) fn read_line(
    inst: &Rc<RefCell<PyInstance>>,
    size_limit: Option<usize>,
    fn_name: &str,
) -> Result<String> {
    let buffer = contents(inst, fn_name)?;
    let total = str_codepoint_count(&buffer);
    let position = get_pos(inst);
    let start = usize::try_from(position).unwrap_or(usize::MAX).min(total);
    let rest = &buffer[str_codepoint_offset(&buffer, start)..];
    let window = match size_limit {
        Some(limit) => str_codepoint_prefix(rest, limit),
        None => rest,
    };
    let line = &window[..line_end(window, newline_mode(inst))];
    let count = str_codepoint_count(line);
    let result = line.to_string();
    if position <= total as i64 {
        set_pos(inst, (start + count) as i64);
    }
    Ok(result)
}

/// `readlines(hint)`: whole lines until their accumulated length would exceed
/// `hint` (`IOBase.readlines`: the line that crosses the bound is kept).
/// `hint <= 0` reads every remaining line.
pub(super) fn read_lines(
    inst: &Rc<RefCell<PyInstance>>,
    hint: i64,
    fn_name: &str,
) -> Result<Vec<String>> {
    let buffer = contents(inst, fn_name)?;
    let total = str_codepoint_count(&buffer);
    let position = get_pos(inst);
    let start = usize::try_from(position).unwrap_or(usize::MAX).min(total);
    let mode = newline_mode(inst);

    let mut remaining = &buffer[str_codepoint_offset(&buffer, start)..];
    let mut lines = Vec::new();
    let mut consumed = 0usize;
    let mut length = 0i64;
    while !remaining.is_empty() {
        let line = &remaining[..line_end(remaining, mode)];
        let count = str_codepoint_count(line);
        consumed += count;
        lines.push(line.to_string());
        remaining = &remaining[line.len()..];
        if hint > 0 {
            let count = i64::try_from(count).unwrap_or(i64::MAX);
            if count > hint - length {
                break;
            }
            length += count;
        }
    }
    if position <= total as i64 {
        set_pos(inst, (start + consumed) as i64);
    }
    Ok(lines)
}

/// `StringIO.write`: translate per the `newline` mode, record the line endings
/// seen, splice the result at the cursor, and return the length of the
/// *input* text (not of what was stored).
pub(super) fn write(inst: &Rc<RefCell<PyInstance>>, text: &str) -> Result<usize> {
    if !is_initialized(inst) {
        return Err(uninitialized("write"));
    }
    // CPython leaves both the cursor and backing buffer untouched for an empty
    // write, including when the cursor is positioned far beyond EOF.
    if text.is_empty() {
        return Ok(0);
    }
    let input_len = str_codepoint_count(text);
    let (stored, seen) = translate_for_write(newline_mode(inst), text);
    splice(inst, &stored)?;
    if seen != 0 {
        let mut attrs = inst.borrow_mut();
        let bits = match attrs.attrs.get_slot("_seen").map(Value::kind) {
            Some(ValueKind::Int(bits)) => bits,
            _ => 0,
        };
        attrs.attrs.insert_slot("_seen", Value::int(bits | seen));
    }
    Ok(input_len)
}

/// Splice text at the current character cursor, overwriting existing
/// characters, NUL-padding a gap past EOF, and advancing the cursor.
fn splice(inst: &Rc<RefCell<PyInstance>>, text: &str) -> Result<()> {
    let written_len = str_codepoint_count(text);
    let written_len_i64 = i64::try_from(written_len)
        .map_err(|_| PyError::named("OverflowError", "new position too large".to_string()))?;
    let pos_i64 = get_pos(inst);
    let new_pos_i64 = pos_i64
        .checked_add(written_len_i64)
        .ok_or_else(|| PyError::named("OverflowError", "new position too large".to_string()))?;
    let pos = usize::try_from(pos_i64)
        .map_err(|_| PyError::named("OverflowError", "new position too large".to_string()))?;
    let new_pos = usize::try_from(new_pos_i64)
        .map_err(|_| PyError::named("OverflowError", "new position too large".to_string()))?;
    let buffer = match inst
        .borrow()
        .attrs
        .get_slot("_buf")
        .map(|value| value.kind())
    {
        Some(ValueKind::Str(buffer)) => buffer.to_string(),
        _ => String::new(),
    };
    let total = str_codepoint_count(&buffer);

    // Resolve character cursor positions to byte offsets before allocating.
    // StringIO indexes characters, while the Rust backing is UTF-8 bytes.
    let mut prefix_byte = buffer.len();
    let mut end_byte = buffer.len();
    if pos <= total {
        let end = new_pos.min(total);
        prefix_byte = str_codepoint_offset(&buffer, pos);
        end_byte = prefix_byte + str_codepoint_offset(&buffer[prefix_byte..], end - pos);
    }

    let capacity = if pos > total {
        buffer
            .len()
            .checked_add(pos - total)
            .and_then(|size| size.checked_add(text.len()))
    } else {
        prefix_byte
            .checked_add(text.len())
            .and_then(|size| size.checked_add(buffer.len() - end_byte))
    }
    .ok_or_else(|| PyError::named("OverflowError", "new buffer size too large".to_string()))?;
    if capacity > u32::MAX as usize {
        return Err(PyError::named(
            "OverflowError",
            "new buffer size too large".to_string(),
        ));
    }
    let mut new_buffer = String::new();
    new_buffer
        .try_reserve_exact(capacity)
        .map_err(|_| PyError::named("MemoryError", String::new()))?;
    if pos > total {
        new_buffer.push_str(&buffer);
        new_buffer.extend(std::iter::repeat_n('\0', pos - total));
    } else {
        new_buffer.push_str(&buffer[..prefix_byte]);
    }
    new_buffer.push_str(text);
    if end_byte < buffer.len() {
        new_buffer.push_str(&buffer[end_byte..]);
    }
    inst.borrow_mut()
        .attrs
        .insert_slot("_buf", Value::string(new_buffer));
    set_pos(inst, new_pos_i64);
    Ok(())
}

pub(super) fn seek(
    inst: &Rc<RefCell<PyInstance>>,
    offset: i64,
    whence: i64,
    fn_name: &str,
) -> Result<i64> {
    let char_len = i64::try_from(character_len(inst, fn_name)?)
        .map_err(|_| PyError::named("OverflowError", "new position too large".to_string()))?;
    let new_pos = match whence {
        0 => {
            if offset < 0 {
                return Err(PyError::named(
                    "ValueError",
                    format!("{fn_name}(): negative seek position {offset}"),
                ));
            }
            offset
        }
        1 => {
            if offset != 0 {
                return Err(PyError::named(
                    "OSError",
                    "Can't do nonzero cur-relative seeks".to_string(),
                ));
            }
            get_pos(inst)
        }
        2 => {
            if offset != 0 {
                return Err(PyError::named(
                    "OSError",
                    "Can't do nonzero end-relative seeks".to_string(),
                ));
            }
            char_len
        }
        _ => {
            return Err(PyError::named(
                "ValueError",
                format!("{fn_name}(): unsupported whence value {whence}"),
            ));
        }
    };
    let clamped = new_pos.max(0);
    set_pos(inst, clamped);
    Ok(clamped)
}

pub(super) fn truncate(inst: &Rc<RefCell<PyInstance>>, size: i64, fn_name: &str) -> Result<i64> {
    let char_len = character_len(inst, fn_name)?;
    if size < char_len as i64 {
        let buffer = contents(inst, fn_name)?;
        let new_len = usize::try_from(size).expect("truncate size is validated as non-negative");
        let new_buffer = str_codepoint_prefix(&buffer, new_len).to_string();
        inst.borrow_mut()
            .attrs
            .insert_slot("_buf", Value::string(new_buffer));
    }
    // CPython reports the requested size even though truncating past EOF does
    // not extend an in-memory stream.
    Ok(size)
}

pub(super) fn next_line(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<Option<String>> {
    let buffer = contents(inst, fn_name)?;
    let total = str_codepoint_count(&buffer);
    let start = usize::try_from(get_pos(inst))
        .unwrap_or(usize::MAX)
        .min(total);
    if start >= total {
        return Ok(None);
    }

    let rest = &buffer[str_codepoint_offset(&buffer, start)..];
    let line = &rest[..line_end(rest, newline_mode(inst))];
    let count = str_codepoint_count(line);
    set_pos(inst, (start + count) as i64);
    Ok(Some(line.to_string()))
}
