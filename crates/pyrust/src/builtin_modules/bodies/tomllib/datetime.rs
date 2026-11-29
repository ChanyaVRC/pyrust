//! Dates and times of CPython 3.12.3's `Lib/tomllib/_re.py`: byte scanners
//! equivalent to `RE_DATETIME.match(src, pos)` / `RE_LOCALTIME.match(src,
//! pos)`, and `match_to_datetime` / `cached_tz` / `match_to_localtime` over
//! the `datetime` classes bound at import time.
//!
//! ```text
//! _TIME_RE_STR = r"([01][0-9]|2[0-3]):([0-5][0-9]):([0-5][0-9])(?:\.([0-9]{1,6})[0-9]*)?"
//! RE_DATETIME  = ([0-9]{4})-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])
//!                (?:[Tt ]<time>(?:([Zz])|([+-])([01][0-9]|2[0-3]):([0-5][0-9]))?)?
//! ```

use super::support::{State, TzKey, cache_tz, cached_tz, call, call_kw, frame};
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

/// A matched `_TIME_RE_STR`.
pub(super) struct TimeMatch {
    hour: u8,
    minute: u8,
    second: u8,
    micros: u32,
    /// Byte offset just past the match.
    pub(super) end: usize,
}

/// The optional time offset of a datetime.
enum Offset {
    /// `Z` / `z`: `timezone.utc`.
    Zulu,
    /// `[+-]HH:MM`.
    Fixed(TzKey),
}

/// A matched `RE_DATETIME`.
pub(super) struct DatetimeMatch {
    year: u16,
    month: u8,
    day: u8,
    time: Option<(TimeMatch, Option<Offset>)>,
    /// Byte offset just past the match.
    pub(super) end: usize,
}

fn digit(b: &[u8], i: usize) -> Option<u8> {
    b.get(i).filter(|c| c.is_ascii_digit()).map(|c| c - b'0')
}

/// Two ASCII digits at `i` whose first digit is at most `first_max`, and
/// whose value is at least `min` and at most `max`.
fn field(b: &[u8], i: usize, first_max: u8, min: u8, max: u8) -> Option<u8> {
    let hi = digit(b, i).filter(|d| *d <= first_max)?;
    let value = hi * 10 + digit(b, i + 1)?;
    (min..=max).contains(&value).then_some(value)
}

/// `[01][0-9]|2[0-3]`.
fn hour(b: &[u8], i: usize) -> Option<u8> {
    field(b, i, 2, 0, 23)
}

/// `[0-5][0-9]`.
fn sexagesimal(b: &[u8], i: usize) -> Option<u8> {
    field(b, i, 5, 0, 59)
}

fn is_byte(b: &[u8], i: usize, want: u8) -> bool {
    b.get(i) == Some(&want)
}

/// `_TIME_RE_STR` at `pos`.
fn match_time(b: &[u8], pos: usize) -> Option<TimeMatch> {
    let hour = hour(b, pos)?;
    if !is_byte(b, pos + 2, b':') {
        return None;
    }
    let minute = sexagesimal(b, pos + 3)?;
    if !is_byte(b, pos + 5, b':') {
        return None;
    }
    let second = sexagesimal(b, pos + 6)?;
    let mut end = pos + 8;
    let mut micros = 0;
    if is_byte(b, end, b'.') && digit(b, end + 1).is_some() {
        let start = end + 1;
        end = start;
        while digit(b, end).is_some() {
            end += 1;
        }
        // `int(micros_str.ljust(6, "0"))` of the first six digits.
        let kept = &b[start..end.min(start + 6)];
        micros = kept
            .iter()
            .chain(std::iter::repeat(&b'0'))
            .take(6)
            .fold(0u32, |acc, d| acc * 10 + u32::from(d - b'0'));
    }
    Some(TimeMatch {
        hour,
        minute,
        second,
        micros,
        end,
    })
}

/// `RE_DATETIME.match(src, pos)`.
pub(super) fn match_datetime(b: &[u8], pos: usize) -> Option<DatetimeMatch> {
    let year = (0..4).try_fold(0u16, |acc, i| {
        Some(acc * 10 + u16::from(digit(b, pos + i)?))
    })?;
    if !is_byte(b, pos + 4, b'-') {
        return None;
    }
    let month = field(b, pos + 5, 1, 1, 12)?;
    if !is_byte(b, pos + 7, b'-') {
        return None;
    }
    let day = field(b, pos + 8, 3, 1, 31)?;
    let date_end = pos + 10;
    let time = match b.get(date_end) {
        Some(b'T' | b't' | b' ') => match_time(b, date_end + 1),
        _ => None,
    };
    let Some(time) = time else {
        return Some(DatetimeMatch {
            year,
            month,
            day,
            time: None,
            end: date_end,
        });
    };
    let mut end = time.end;
    let offset = match b.get(end) {
        Some(b'Z' | b'z') => {
            end += 1;
            Some(Offset::Zulu)
        }
        Some(&sign @ (b'+' | b'-')) => match (hour(b, end + 1), sexagesimal(b, end + 4)) {
            (Some(hour), Some(minute)) if is_byte(b, end + 3, b':') => {
                end += 6;
                Some(Offset::Fixed((sign == b'-', hour, minute)))
            }
            _ => None,
        },
        _ => None,
    };
    Some(DatetimeMatch {
        year,
        month,
        day,
        time: Some((time, offset)),
        end,
    })
}

/// `RE_LOCALTIME.match(src, pos)`.
pub(super) fn match_localtime(b: &[u8], pos: usize) -> Option<TimeMatch> {
    match_time(b, pos)
}

fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `cached_tz(hour_str, minute_str, sign_str)`: the `lru_cache` hands out
/// one `timezone` per offset and runs the Python function on a miss only.
fn tz_for(interp: &mut Interpreter, state: &State, key: TzKey) -> Result<Value> {
    if let Some(tz) = cached_tz(key) {
        return Ok(tz);
    }
    let _frame = frame(interp)?;
    let (negative, hour, minute) = key;
    let sign = if negative { -1 } else { 1 };
    let delta = call_kw(
        interp,
        state.timedelta.clone(),
        &[],
        &[
            ("hours", Value::int(sign * i64::from(hour))),
            ("minutes", Value::int(sign * i64::from(minute))),
        ],
    )?;
    let tz = call(interp, state.timezone.clone(), &[delta])?;
    cache_tz(key, tz.clone());
    Ok(tz)
}

/// `match_to_datetime(match)`: `Err(msg)` is the `ValueError` message of a
/// match that is no valid date (CPython's `_datetime` wording).
pub(super) fn match_to_datetime(
    interp: &mut Interpreter,
    state: &State,
    m: &DatetimeMatch,
) -> Result<std::result::Result<Value, &'static str>> {
    let _frame = frame(interp)?;
    let tz = match &m.time {
        Some((_, Some(Offset::Fixed(key)))) => Some(tz_for(interp, state, *key)?),
        Some((_, Some(Offset::Zulu))) => Some(interp.get_attr(&state.timezone, "utc")?),
        Some((_, None)) => Some(Value::none()),
        None => None,
    };
    if m.year == 0 {
        return Ok(Err("year 0 is out of range"));
    }
    if m.day > days_in_month(m.year, m.month) {
        return Ok(Err("day is out of range for month"));
    }
    let date = [
        Value::int(i64::from(m.year)),
        Value::int(i64::from(m.month)),
        Value::int(i64::from(m.day)),
    ];
    let (Some((time, _)), Some(tz)) = (&m.time, tz) else {
        return call(interp, state.date.clone(), &date).map(Ok);
    };
    let args = [
        date[0].clone(),
        date[1].clone(),
        date[2].clone(),
        Value::int(i64::from(time.hour)),
        Value::int(i64::from(time.minute)),
        Value::int(i64::from(time.second)),
        Value::int(i64::from(time.micros)),
    ];
    call_kw(interp, state.datetime.clone(), &args, &[("tzinfo", tz)]).map(Ok)
}

/// `match_to_localtime(match)`.
pub(super) fn match_to_localtime(
    interp: &mut Interpreter,
    state: &State,
    t: &TimeMatch,
) -> Result<Value> {
    let _frame = frame(interp)?;
    call(
        interp,
        state.time.clone(),
        &[
            Value::int(i64::from(t.hour)),
            Value::int(i64::from(t.minute)),
            Value::int(i64::from(t.second)),
            Value::int(i64::from(t.micros)),
        ],
    )
}
