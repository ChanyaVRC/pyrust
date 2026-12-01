//! Date parsing of `Lib/email/_parseaddr.py`: `_parsedate_tz`,
//! `parsedate_tz`, `parsedate` and `mktime_tz`.
//!
//! `_parsedate_tz` runs natively on the words of the date string; the
//! integer conversions use the builtin `int()` (so its accepted spellings and
//! its `ValueError`s are the source's), and the arithmetic falls back to the
//! interpreter for values outside `i64`.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{
    binop, call_builtin, item, list, method, module_attr, s, slice, test, text_of, truthy,
    try_except, tuple, type_error,
};

/// `_monthnames`.
pub(super) const MONTHNAMES: [&str; 24] = [
    "jan",
    "feb",
    "mar",
    "apr",
    "may",
    "jun",
    "jul",
    "aug",
    "sep",
    "oct",
    "nov",
    "dec",
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// `_daynames`.
pub(super) const DAYNAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// `_timezones`, in the source's order.
pub(super) const TIMEZONES: [(&str, i64); 14] = [
    ("UT", 0),
    ("UTC", 0),
    ("GMT", 0),
    ("Z", 0),
    ("AST", -400),
    ("ADT", -300),
    ("EST", -500),
    ("EDT", -400),
    ("CST", -600),
    ("CDT", -500),
    ("MST", -700),
    ("MDT", -600),
    ("PST", -800),
    ("PDT", -700),
];

/// `text[-1] == ','`, raising the source's `IndexError` on an empty word.
fn ends_with_comma(text: &str) -> Result<bool> {
    if text.is_empty() {
        return Err(crate::error::PyError::named(
            "IndexError",
            "string index out of range",
        ));
    }
    Ok(text.ends_with(','))
}

/// `text[0].isdigit()`, raising the source's `IndexError` on an empty word.
fn first_is_digit(text: &str) -> Result<bool> {
    let Some((cp, _)) = pyrust_core::cesu8_next_codepoint(text, 0) else {
        return Err(crate::error::PyError::named(
            "IndexError",
            "string index out of range",
        ));
    };
    Ok(char::from_u32(cp).is_some_and(pyrust_builtins::string::is_python_digit))
}

/// CPython's `int(str)` first maps Unicode decimal digits to ASCII digits,
/// Unicode white space to `' '` and any other non-ASCII character to an
/// invalid one (`_PyUnicode_TransformDecimalAndSpaceToASCII`); do the same
/// before handing a non-ASCII word to the builtin.
fn ascii_int_text(text: &str) -> String {
    super::support::code_points(text)
        .map(|(_, _, cp)| {
            if cp < 0x80 {
                char::from_u32(cp).unwrap_or('?')
            } else if pyrust_builtins::string::is_python_space_cp(cp) {
                ' '
            } else if let Some(digit) = crate::builtin_modules::unicodedata::decimal_value(cp) {
                char::from_digit(digit, 10).unwrap_or('?')
            } else {
                '?'
            }
        })
        .collect()
}

/// `int(word)`, or `None` when it raises `ValueError`.
fn to_int(interp: &mut Interpreter, word: &Value) -> Result<Option<Value>> {
    let mut word = word.clone();
    if let Some(text) = word.as_str() {
        if !text.is_empty() && text.len() <= 18 && text.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(text.parse::<i64>().ok().map(Value::int));
        }
        if !text.is_ascii() {
            word = s(&ascii_int_text(text));
        }
    }
    Ok(try_except(interp, "ValueError", |interp| {
        call_builtin(interp, "int", std::slice::from_ref(&word))
    })?
    .ok())
}

/// `a <op> b` for Python ints, natively while the result fits in `i64`.
fn arith(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: i64) -> Result<Value> {
    if let Some(x) = a.as_int() {
        let native = match op {
            BinaryOp::Add => x.checked_add(b),
            BinaryOp::Sub => x.checked_sub(b),
            BinaryOp::Mul => x.checked_mul(b),
            BinaryOp::FloorDiv if b > 0 => Some(x.div_euclid(b)),
            BinaryOp::Mod if b > 0 => Some(x.rem_euclid(b)),
            _ => None,
        };
        if let Some(n) = native {
            return Ok(Value::int(n));
        }
    }
    binop(interp, a, op, &Value::int(b))
}

/// The words `_parsedate_tz` splits a date string into (`data.split()`).
enum Words {
    /// `data.split()` gave `str`s only.
    Text(Vec<String>),
    /// `data` is falsy, or not a date string at all.
    None,
}

fn split_words(interp: &mut Interpreter, data: &Value) -> Result<Words> {
    // if not data: return None
    if !truthy(interp, data)? {
        return Ok(Words::None);
    }
    // data = data.split()
    if let Some(text) = text_of(data) {
        return Ok(Words::Text(
            super::support::split_whitespace(&text)
                .into_iter()
                .map(str::to_string)
                .collect(),
        ));
    }
    let parts = method(interp, data, "split", &[])?;
    let parts = interp.collect_iterable(&parts)?;
    let mut words = Vec::with_capacity(parts.len());
    for part in &parts {
        match text_of(part) {
            Some(text) => words.push(text.into_owned()),
            None => {
                // The next step is `data[0].endswith(',')`, which a non-str
                // word (a `bytes.split()` piece) rejects with its own error.
                method(interp, &parts[0], "endswith", &[s(",")])?;
                return Err(type_error(format!(
                    "expected str words, got {}",
                    super::support::type_name(part)
                )));
            }
        }
    }
    Ok(Words::Text(words))
}

/// `_parsedate_tz(data)`: the 10-item list, or `None`.
pub(crate) fn parsedate_tz_list(interp: &mut Interpreter, data: &Value) -> Result<Option<Value>> {
    let mut data = match split_words(interp, data)? {
        Words::Text(words) => words,
        Words::None => return Ok(None),
    };
    if data.is_empty() {
        // This happens for whitespace-only input.
        return Ok(None);
    }
    // The FWS after the comma after the day-of-week is optional, so search
    // and adjust for this.
    if data[0].ends_with(',') || DAYNAMES.contains(&super::support::lower(&data[0]).as_ref()) {
        // There's a dayname here. Skip it
        data.remove(0);
    } else if let Some(i) = data[0].rfind(',') {
        data[0] = data[0][i + 1..].to_string();
    }
    if data.len() == 3 {
        // RFC 850 date, deprecated
        let stuff: Vec<String> = data[0].split('-').map(str::to_string).collect();
        if stuff.len() == 3 {
            let rest = data.split_off(1);
            data = stuff;
            data.extend(rest);
        }
    }
    if data.len() == 4 {
        let s4 = data[3].clone();
        let i = s4.find('+').or_else(|| s4.find('-'));
        match i {
            Some(i) if i > 0 => {
                data.truncate(3);
                data.push(s4[..i].to_string());
                data.push(s4[i..].to_string());
            }
            // Dummy tz
            _ => data.push(String::new()),
        }
    }
    if data.len() < 5 {
        return Ok(None);
    }
    data.truncate(5);
    let mut fields = data.into_iter();
    let (Some(mut dd), Some(mut mm), Some(mut yy), Some(mut tm), Some(mut tz)) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) else {
        return Ok(None);
    };
    if dd.is_empty() || mm.is_empty() || yy.is_empty() {
        return Ok(None);
    }
    mm = super::support::lower(&mm).into_owned();
    if !MONTHNAMES.contains(&mm.as_str()) {
        let lowered = super::support::lower(&dd).into_owned();
        dd = std::mem::replace(&mut mm, lowered);
        if !MONTHNAMES.contains(&mm.as_str()) {
            return Ok(None);
        }
    }
    let mut month = MONTHNAMES
        .iter()
        .position(|name| *name == mm)
        .map_or(0, |i| i as i64 + 1);
    if month > 12 {
        month -= 12;
    }
    if ends_with_comma(&dd)? {
        dd.pop();
    }
    if yy.find(':').is_some_and(|i| i > 0) {
        std::mem::swap(&mut yy, &mut tm);
    }
    if ends_with_comma(&yy)? {
        yy.pop();
        if yy.is_empty() {
            return Ok(None);
        }
    }
    if !first_is_digit(&yy)? {
        std::mem::swap(&mut yy, &mut tz);
    }
    if ends_with_comma(&tm)? {
        tm.pop();
    }
    let clock: Vec<&str> = tm.split(':').collect();
    let (thh, tmm, tss) = match clock.as_slice() {
        [h, m] => (s(h), s(m), s("0")),
        [h, m, sec] => (s(h), s(m), s(sec)),
        [only] if only.contains('.') => {
            // Some non-compliant MUAs use '.' to separate time elements.
            let dotted: Vec<&str> = only.split('.').collect();
            match dotted.as_slice() {
                [h, m] => (s(h), s(m), Value::int(0)),
                [h, m, sec] => (s(h), s(m), s(sec)),
                _ => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    let mut ints = Vec::with_capacity(5);
    for word in [s(&yy), s(&dd), thh, tmm, tss] {
        match to_int(interp, &word)? {
            Some(n) => ints.push(n),
            None => return Ok(None),
        }
    }
    let [mut year, day, hour, minute, second]: [Value; 5] = match ints.try_into() {
        Ok(ints) => ints,
        Err(_) => return Ok(None),
    };
    // Check for a yy specified in two-digit format, then convert it to the
    // appropriate four-digit format, according to the POSIX standard.
    if test(interp, &year, BinaryOp::Lt, &Value::int(100))? {
        if test(interp, &year, BinaryOp::Gt, &Value::int(68))? {
            // The year is between 1969 and 1999 (inclusive).
            year = arith(interp, &year, BinaryOp::Add, 1900)?;
        } else {
            // The year is between 2000 and 2068 (inclusive).
            year = arith(interp, &year, BinaryOp::Add, 2000)?;
        }
    }
    let tz = super::support::upper(&tz).into_owned();
    let mut tzoffset = match TIMEZONES.iter().find(|(name, _)| *name == tz) {
        Some((_, offset)) => Value::int(*offset),
        None => {
            let parsed = to_int(interp, &s(&tz))?;
            match parsed {
                Some(n) if n.as_int() == Some(0) && tz.starts_with('-') => Value::none(),
                Some(n) => n,
                None => Value::none(),
            }
        }
    };
    // Convert a timezone offset into seconds ; -0500 -> -18000
    if truthy(interp, &tzoffset)? {
        let negative = test(interp, &tzoffset, BinaryOp::Lt, &Value::int(0))?;
        if negative {
            tzoffset = binop(interp, &Value::int(0), BinaryOp::Sub, &tzoffset)?;
        }
        let hours = arith(interp, &tzoffset, BinaryOp::FloorDiv, 100)?;
        let hours = arith(interp, &hours, BinaryOp::Mul, 3600)?;
        let minutes = arith(interp, &tzoffset, BinaryOp::Mod, 100)?;
        let minutes = arith(interp, &minutes, BinaryOp::Mul, 60)?;
        let total = binop(interp, &hours, BinaryOp::Add, &minutes)?;
        tzoffset = if negative {
            arith(interp, &total, BinaryOp::Mul, -1)?
        } else {
            total
        };
    }
    // Daylight Saving Time flag is set to -1, since DST is unknown.
    Ok(Some(list(vec![
        year,
        Value::int(month),
        day,
        hour,
        minute,
        second,
        Value::int(0),
        Value::int(1),
        Value::int(-1),
        tzoffset,
    ])))
}

/// `parsedate_tz(data)`.
pub(crate) fn parsedate_tz(interp: &mut Interpreter, data: &Value) -> Result<Value> {
    let Some(res) = parsedate_tz_list(interp, data)? else {
        return Ok(Value::none());
    };
    let mut items = res.as_list().map(|items| items.clone()).unwrap_or_default();
    if items.get(9).is_some_and(Value::is_none) {
        items[9] = Value::int(0);
    }
    Ok(tuple(items))
}

/// `parsedate(data)`.
pub(crate) fn parsedate(interp: &mut Interpreter, data: &Value) -> Result<Value> {
    let t = parsedate_tz(interp, data)?;
    if let Some(items) = t.as_tuple() {
        return Ok(tuple(items[..9].to_vec()));
    }
    Ok(t)
}

/// `mktime_tz(data)`.
pub(crate) fn mktime_tz(interp: &mut Interpreter, data: &Value) -> Result<Value> {
    let offset = item(interp, data, 9)?;
    if offset.is_none() {
        // No zone info, so localtime is better assumption than GMT
        let head = slice(interp, data, None, Some(8))?;
        let args = binop(interp, &head, BinaryOp::Add, &tuple(vec![Value::int(-1)]))?;
        let mktime = module_attr(interp, "time", "mktime")?;
        return super::support::call(interp, mktime, &[args]);
    }
    let timegm = module_attr(interp, "calendar", "timegm")?;
    let t = super::support::call(interp, timegm, std::slice::from_ref(data))?;
    let offset = item(interp, data, 9)?;
    binop(interp, &t, BinaryOp::Sub, &offset)
}
