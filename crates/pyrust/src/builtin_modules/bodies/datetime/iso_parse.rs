//! ISO 8601 parsing for `date` / `time` / `datetime.fromisoformat`: a port of
//! `parse_isoformat_date`, `parse_hh_mm_ss_ff`, `parse_isoformat_time` and
//! `_find_isoformat_datetime_separator` from CPython 3.12's
//! `Modules/_datetimemodule.c`.
//!
//! The C code walks a NUL-terminated UTF-8 buffer and sometimes reads past
//! the end of the component it is parsing (into the time-zone suffix or the
//! terminator); [`at`] reproduces that by reading `0` past the end.  Every
//! parse failure maps to CPython's `Invalid isoformat string: %R`; range
//! errors (`month must be in 1..12`, ...) come later from the constructors.

use super::calendar::iso_to_ymd;

/// A parsed `HH[:MM[:SS[.ffffff]]]` plus the optional UTC offset
/// `(seconds, microseconds)` (both carrying the sign).
pub(super) struct IsoTime {
    pub(super) hour: i64,
    pub(super) minute: i64,
    pub(super) second: i64,
    pub(super) microsecond: i64,
    pub(super) offset: Option<(i64, i64)>,
}

/// The value of a non-empty run of ASCII digits (used by `strptime`).
pub(super) fn parse_ascii_digits(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut acc = 0i64;
    for &b in bytes {
        acc = acc.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
    }
    Some(acc)
}

/// The byte at `i`, or the C string terminator past the end.
fn at(s: &[u8], i: usize) -> u8 {
    s.get(i).copied().unwrap_or(0)
}

/// `parse_digits`: `n` ASCII digits at `pos`.
fn parse_digits(s: &[u8], pos: usize, n: usize) -> Option<(i64, usize)> {
    let mut acc = 0i64;
    for i in 0..n {
        let c = at(s, pos + i);
        if !c.is_ascii_digit() {
            return None;
        }
        acc = acc * 10 + i64::from(c - b'0');
    }
    Some((acc, pos + n))
}

/// `parse_isoformat_date(dtstr, len)`: `YYYY-MM-DD`, `YYYYMMDD`,
/// `YYYY-Www[-D]` or `YYYYWww[D]`.  The day/month values are unchecked.
pub(super) fn parse_isoformat_date(s: &[u8], len: usize) -> Option<(i64, i64, i64)> {
    let (year, mut p) = parse_digits(s, 0, 4)?;
    let uses_separator = at(s, p) == b'-';
    if uses_separator {
        p += 1;
    }
    if at(s, p) == b'W' {
        p += 1;
        let (week, np) = parse_digits(s, p, 2)?;
        p = np;
        let day = if p < len {
            if uses_separator {
                let c = at(s, p);
                p += 1;
                if c != b'-' {
                    return None;
                }
            }
            parse_digits(s, p, 1)?.0
        } else {
            1
        };
        // Both `iso_to_ymd` failures are invalid strings here.
        return iso_to_ymd(year, week, day).ok();
    }
    let (month, np) = parse_digits(s, p, 2)?;
    p = np;
    if uses_separator {
        let c = at(s, p);
        p += 1;
        if c != b'-' {
            return None;
        }
    }
    let (day, _) = parse_digits(s, p, 2)?;
    Some((year, month, day))
}

/// `parse_hh_mm_ss_ff(tstr, tstr_end)`: `Err` on a malformed component,
/// `Ok((values, not_at_end))` otherwise (`not_at_end` is the C `1` return:
/// something other than the string terminator follows).
fn parse_hh_mm_ss_ff(s: &[u8], start: usize, end: usize) -> Result<([i64; 4], bool), ()> {
    let mut vals = [0i64; 4];
    let mut p = start;
    let mut has_separator = true;
    for i in 0..3 {
        let (v, np) = parse_digits(s, p, 2).ok_or(())?;
        vals[i] = v;
        p = np;
        let c = at(s, p);
        p += 1;
        if i == 0 {
            has_separator = c == b':';
        }
        if p >= end {
            return Ok((vals, c != 0));
        } else if has_separator && c == b':' {
            continue;
        } else if c == b'.' || c == b',' {
            break;
        } else if !has_separator {
            p -= 1;
        } else {
            // Malformed time separator.
            return Err(());
        }
    }
    // Fractional seconds: at most six digits count, the rest are skipped.
    let len_remains = end.saturating_sub(p);
    let to_parse = len_remains.min(6);
    let (mut us, np) = parse_digits(s, p, to_parse).ok_or(())?;
    p = np;
    const CORRECTION: [i64; 5] = [100_000, 10_000, 1000, 100, 10];
    if (1..6).contains(&to_parse) {
        us *= CORRECTION[to_parse - 1];
    }
    while at(s, p).is_ascii_digit() {
        p += 1;
    }
    vals[3] = us;
    Ok((vals, at(s, p) != 0))
}

/// `parse_isoformat_time(dtstr + start, len)`.
pub(super) fn parse_isoformat_time(s: &[u8], start: usize, len: usize) -> Option<IsoTime> {
    let p_end = start + len;
    let mut tz_pos = start;
    loop {
        if matches!(at(s, tz_pos), b'Z' | b'+' | b'-') {
            break;
        }
        tz_pos += 1;
        if tz_pos >= p_end {
            break;
        }
    }
    let (vals, not_at_end) = parse_hh_mm_ss_ff(s, start, tz_pos).ok()?;
    let mut parsed = IsoTime {
        hour: vals[0],
        minute: vals[1],
        second: vals[2],
        microsecond: vals[3],
        offset: None,
    };
    if tz_pos == p_end {
        // No time zone, so trailing text is an error.
        return (!not_at_end).then_some(parsed);
    }
    if at(s, tz_pos) == b'Z' {
        if at(s, tz_pos + 1) != 0 {
            return None;
        }
        parsed.offset = Some((0, 0));
        return Some(parsed);
    }
    let sign = if at(s, tz_pos) == b'-' { -1 } else { 1 };
    let (tz, tz_not_at_end) = parse_hh_mm_ss_ff(s, tz_pos + 1, p_end).ok()?;
    if tz_not_at_end {
        return None;
    }
    parsed.offset = Some((sign * (tz[0] * 3600 + tz[1] * 60 + tz[2]), sign * tz[3]));
    Some(parsed)
}

/// `_find_isoformat_datetime_separator`: the byte index of the date/time
/// separator (`None` for CPython's `-1`).
pub(super) fn find_datetime_separator(s: &[u8]) -> Option<usize> {
    let len = s.len();
    if len == 7 {
        return Some(7);
    }
    if at(s, 4) == b'-' {
        if at(s, 5) == b'W' {
            if len < 8 {
                return None;
            }
            if len > 8 && at(s, 8) == b'-' {
                if len == 9 {
                    return None;
                }
                if len > 10 && at(s, 10).is_ascii_digit() {
                    return Some(8);
                }
                return Some(10);
            }
            return Some(8);
        }
        return Some(10);
    }
    if at(s, 4) == b'W' {
        let mut idx = 7;
        while idx < len && at(s, idx).is_ascii_digit() {
            idx += 1;
        }
        if idx < 9 {
            return Some(idx);
        }
        return Some(if idx % 2 == 0 { 7 } else { 8 });
    }
    Some(8)
}

/// `datetime_fromisoformat`'s parse: `(y, m, d, time)`.
pub(super) fn parse_isoformat_datetime(s: &[u8]) -> Option<(i64, i64, i64, IsoTime)> {
    let sep = find_datetime_separator(s)?;
    let (y, m, d) = parse_isoformat_date(s, sep)?;
    let len = s.len();
    if len <= sep {
        let time = IsoTime {
            hour: 0,
            minute: 0,
            second: 0,
            microsecond: 0,
            offset: None,
        };
        return Some((y, m, d, time));
    }
    // Skip the (possibly multi-byte) separator character.
    let lead = at(s, sep);
    let width = if lead & 0x80 == 0 {
        1
    } else {
        match lead & 0xf0 {
            0xe0 => 3,
            0xf0 => 4,
            _ => 2,
        }
    };
    let start = sep + width;
    let time = parse_isoformat_time(s, start, len.saturating_sub(start))?;
    Some((y, m, d, time))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Parsed = (i64, i64, i64, i64, Option<(i64, i64)>);

    fn time(s: &str) -> Option<Parsed> {
        let b = s.as_bytes();
        let (start, len) = if b.first() == Some(&b'T') {
            (1, b.len() - 1)
        } else {
            (0, b.len())
        };
        parse_isoformat_time(b, start, len)
            .map(|t| (t.hour, t.minute, t.second, t.microsecond, t.offset))
    }

    #[test]
    fn dates_follow_the_c_parser() {
        assert_eq!(parse_isoformat_date(b"2024-02-29", 10), Some((2024, 2, 29)));
        assert_eq!(parse_isoformat_date(b"20240229", 8), Some((2024, 2, 29)));
        assert_eq!(parse_isoformat_date(b"2024-W09-4", 10), Some((2024, 2, 29)));
        assert_eq!(parse_isoformat_date(b"2024W094", 8), Some((2024, 2, 29)));
        assert_eq!(parse_isoformat_date(b"2024W09", 7), Some((2024, 2, 26)));
        assert_eq!(parse_isoformat_date(b"2024-13-01", 10), Some((2024, 13, 1)));
        assert_eq!(parse_isoformat_date(b"2024-W53-1", 10), None);
        assert_eq!(parse_isoformat_date(b"2024-0101", 9), None);
    }

    #[test]
    fn times_follow_the_c_parser() {
        assert_eq!(time("12"), Some((12, 0, 0, 0, None)));
        assert_eq!(time("12:30.5"), Some((12, 30, 0, 500_000, None)));
        assert_eq!(time("1230.5"), Some((12, 30, 0, 500_000, None)));
        assert_eq!(time("12,5"), Some((12, 0, 0, 500_000, None)));
        assert_eq!(
            time("12:30:45.1234567890"),
            Some((12, 30, 45, 123_456, None))
        );
        assert_eq!(time("12Z"), Some((12, 0, 0, 0, Some((0, 0)))));
        assert_eq!(time("12+01"), Some((12, 0, 0, 0, Some((3600, 0)))));
        assert_eq!(
            time("12:00+0000.5"),
            Some((12, 0, 0, 0, Some((0, 500_000))))
        );
        assert_eq!(
            time("12:30:45-05:30:15"),
            Some((12, 30, 45, 0, Some((-19815, 0))))
        );
        for bad in [
            "",
            "1",
            "12:3",
            "12:30:",
            "12:30:45.",
            "12:30:45.123a",
            "12:3045",
            "1230:45",
            "12:30:45+",
            "12:30:45+5",
            "12:30:45+05:3",
            "12:30:45 ",
            "T",
            "12:00Z ",
            "12:00z",
        ] {
            assert!(time(bad).is_none(), "{bad:?} parsed");
        }
    }

    #[test]
    fn separators_follow_the_c_heuristic() {
        assert_eq!(find_datetime_separator(b"2024-01-01T00"), Some(10));
        assert_eq!(find_datetime_separator(b"20240101T00"), Some(8));
        assert_eq!(find_datetime_separator(b"2024-W01T00"), Some(8));
        assert_eq!(find_datetime_separator(b"2024-W01-1T00"), Some(10));
        assert_eq!(find_datetime_separator(b"2024-W01-0000"), Some(8));
        assert_eq!(find_datetime_separator(b"2024W01T00"), Some(7));
        assert_eq!(find_datetime_separator(b"2024W011T00"), Some(8));
        assert_eq!(find_datetime_separator(b"2024W010000"), Some(8));
        assert_eq!(find_datetime_separator(b"2024W01000"), Some(7));
        assert_eq!(find_datetime_separator(b"2024-W01-"), None);
    }
}
