//! Integers and finite floats of CPython 3.12.3's `Lib/tomllib/_re.py`: a
//! byte scanner equivalent to `RE_NUMBER.match(src, pos)` and the
//! conversions `match_to_number` applies (`int(text, 0)` and the default
//! `parse_float=float`).
//!
//! ```text
//! RE_NUMBER = 0(?:x[0-9A-Fa-f](?:_?[0-9A-Fa-f])*|b[01](?:_?[01])*|o[0-7](?:_?[0-7])*)
//!           | [+-]?(?:0|[1-9](?:_?[0-9])*)
//!             (?P<floatpart>(?:\.[0-9](?:_?[0-9])*)?(?:[eE][+-]?[0-9](?:_?[0-9])*)?)
//! ```

use pyrust_core::{check_int_parse_digits, value_from_bigint};

use super::support::value_error;
use crate::error::Result;
use crate::value::{PyBigInt, Value};

/// A matched `RE_NUMBER`.
pub(super) struct NumberMatch {
    /// Byte offset just past the match.
    pub(super) end: usize,
    /// The `floatpart` group matched something: `parse_float` applies.
    pub(super) is_float: bool,
}

/// `<digit>(?:_?<digit>)*` from a `pos` known to hold a digit: the offset
/// past the run.
fn digit_run(b: &[u8], pos: usize, is_digit: fn(&u8) -> bool) -> usize {
    let mut end = pos + 1;
    loop {
        match b.get(end) {
            Some(c) if is_digit(c) => end += 1,
            Some(b'_') if b.get(end + 1).is_some_and(is_digit) => end += 2,
            _ => return end,
        }
    }
}

fn is_dec(c: &u8) -> bool {
    c.is_ascii_digit()
}

fn is_hex(c: &u8) -> bool {
    c.is_ascii_hexdigit()
}

fn is_oct(c: &u8) -> bool {
    (b'0'..=b'7').contains(c)
}

fn is_bin(c: &u8) -> bool {
    matches!(c, b'0' | b'1')
}

/// `RE_NUMBER.match(src, pos)`.
pub(super) fn match_number(b: &[u8], pos: usize) -> Option<NumberMatch> {
    if b.get(pos) == Some(&b'0') {
        let prefixed: Option<fn(&u8) -> bool> = match b.get(pos + 1) {
            Some(b'x') => Some(is_hex),
            Some(b'b') => Some(is_bin),
            Some(b'o') => Some(is_oct),
            _ => None,
        };
        if let Some(is_digit) = prefixed
            && b.get(pos + 2).is_some_and(is_digit)
        {
            return Some(NumberMatch {
                end: digit_run(b, pos + 2, is_digit),
                is_float: false,
            });
        }
    }
    let mut end = pos;
    if matches!(b.get(end), Some(b'+' | b'-')) {
        end += 1;
    }
    end = match b.get(end) {
        Some(b'0') => end + 1,
        Some(b'1'..=b'9') => digit_run(b, end, is_dec),
        _ => return None,
    };
    let int_end = end;
    if b.get(end) == Some(&b'.') && b.get(end + 1).is_some_and(is_dec) {
        end = digit_run(b, end + 1, is_dec);
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let mut exp = end + 1;
        if matches!(b.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        if b.get(exp).is_some_and(is_dec) {
            end = digit_run(b, exp, is_dec);
        }
    }
    Some(NumberMatch {
        end,
        is_float: end > int_end,
    })
}

/// `int(text, 0)` for a matched non-float `RE_NUMBER`.
pub(super) fn int_value(text: &str) -> Result<Value> {
    let (negative, body) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let (radix, digits) = match body.as_bytes() {
        [b'0', b'x', ..] => (16, &body[2..]),
        [b'0', b'o', ..] => (8, &body[2..]),
        [b'0', b'b', ..] => (2, &body[2..]),
        _ => (10, body),
    };
    check_int_parse_digits(digits, radix)?;
    let digits: Vec<u8> = digits.bytes().filter(|c| *c != b'_').collect();
    let digits = std::str::from_utf8(&digits).unwrap_or_default();
    if let Ok(n) = i64::from_str_radix(digits, radix) {
        return Ok(Value::int(if negative { -n } else { n }));
    }
    let n = PyBigInt::parse_bytes(digits.as_bytes(), radix)
        .ok_or_else(|| value_error(format!("invalid literal for int() with base 0: '{text}'")))?;
    Ok(value_from_bigint(if negative { -n } else { n }))
}

/// `float(text)` for a matched float `RE_NUMBER` or a special float
/// (`inf`, `+nan`, ...): PEP 515 underscores are dropped first, exactly as
/// the `float` constructor does.
pub(super) fn float_value(text: &str) -> Result<Value> {
    let cleaned: String = text.chars().filter(|c| *c != '_').collect();
    cleaned
        .parse::<f64>()
        .map(Value::float)
        .map_err(|_| value_error(format!("could not convert string to float: '{text}'")))
}
