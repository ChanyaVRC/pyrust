//! RFC 8536 TZif v1/v2/v3/v4 binary parser, POSIX TZ footer parser/evaluator,
//! calendar math, and cross-platform built-in IANA fallback table.

use std::io::Read;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike};
use crate::interpreter::{ExpandedCallArg, Interpreter, instantiate_exception};
use crate::value::{Value, ValueKind};

pub(super) const EPOCH_ORDINAL: i64 = 719_163; // datetime.date(1970, 1, 1).toordinal()
const DAYS_BEFORE_MONTH: [i64; 13] = [0, 0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
const DAYS_IN_MONTH: [i64; 13] = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

#[inline]
pub(super) fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

#[inline]
pub(super) fn days_before_year(year: i64) -> i64 {
    let y = year - 1;
    y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)
}

#[inline]
pub(super) fn ymd_to_ordinal(year: i64, month: i64, day: i64) -> i64 {
    let mut d = days_before_year(year) + DAYS_BEFORE_MONTH[month as usize] + day;
    if month > 2 && is_leap(year) {
        d += 1;
    }
    d
}

#[inline]
pub(super) fn ordinal_hms_to_epoch_secs(ordinal: i64, hour: i64, minute: i64, second: i64) -> i64 {
    (ordinal - EPOCH_ORDINAL) * 86_400 + hour * 3600 + minute * 60 + second
}

/// One local time type record (`utoff`, `dstoff`, `tzname`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Ttinfo {
    pub(super) utoff: i64,
    pub(super) dstoff: i64,
    pub(super) tzname: String,
}

/// One POSIX TZ transition date/time specification (`Mm.w.d`, `Jn`, or `n`, plus `/time`).
#[derive(Clone, Debug)]
pub(super) enum CalendarRule {
    MonthWeekDay {
        month: u8,
        week: u8,
        weekday: u8,
        time_secs: i64,
    },
    /// 1-based Julian day `1..=365` (skips Feb 29, matching CPython `_zoneinfo._DayOffset`).
    Julian { day: u16, time_secs: i64 },
    /// 0-based day `0..=365` (matching CPython `_zoneinfo._DayOffset`).
    ZeroBased { day: u16, time_secs: i64 },
}

impl CalendarRule {
    /// Wall-clock seconds since `1970-01-01 00:00:00` for this rule in `year`.
    pub(super) fn year_to_epoch(&self, year: i64) -> i64 {
        match *self {
            Self::MonthWeekDay {
                month,
                week,
                weekday,
                time_secs,
            } => {
                // weekday: 0=Sunday .. 6=Saturday; ordinal % 7: 0=Sunday .. 6=Saturday
                let first_ord = ymd_to_ordinal(year, i64::from(month), 1);
                let first_wday = first_ord.rem_euclid(7);
                let mut day =
                    1 + (i64::from(weekday) - first_wday).rem_euclid(7) + (i64::from(week) - 1) * 7;
                let dim = DAYS_IN_MONTH[month as usize] + i64::from(month == 2 && is_leap(year));
                if day > dim {
                    day -= 7;
                }
                let day_ord = first_ord + (day - 1);
                (day_ord - EPOCH_ORDINAL) * 86_400 + time_secs
            }
            Self::Julian { day, time_secs } => {
                let days_before = days_before_year(year) - EPOCH_ORDINAL;
                let mut jday = i64::from(day);
                if jday >= 59 && is_leap(year) {
                    jday += 1;
                }
                (days_before + jday) * 86_400 + time_secs
            }
            Self::ZeroBased { day, time_secs } => {
                let days_before = days_before_year(year) - EPOCH_ORDINAL;
                (days_before + i64::from(day)) * 86_400 + time_secs
            }
        }
    }
}

/// Annual DST POSIX TZ footer rule (`_TZStr` in CPython `_zoneinfo`).
#[derive(Clone, Debug)]
pub(super) struct TzRule {
    pub(super) std: Ttinfo,
    pub(super) dst: Ttinfo,
    pub(super) start: CalendarRule,
    pub(super) end: CalendarRule,
    pub(super) dst_diff: i64,
}

impl TzRule {
    pub(super) fn get_trans_info(&self, ts_local: i64, year: i64, fold: i64) -> &Ttinfo {
        let mut start = self.start.year_to_epoch(year);
        let mut end = self.end.year_to_epoch(year);

        if (fold != 0) == (self.dst_diff >= 0) {
            end -= self.dst_diff;
        } else {
            start += self.dst_diff;
        }

        let isdst = if start < end {
            start <= ts_local && ts_local < end
        } else {
            !(end <= ts_local && ts_local < start)
        };

        if isdst { &self.dst } else { &self.std }
    }

    pub(super) fn get_trans_info_fromutc(&self, ts_utc: i64, year: i64) -> (&Ttinfo, bool) {
        let start = self.start.year_to_epoch(year) - self.std.utoff;
        let end = self.end.year_to_epoch(year) - self.dst.utoff;

        let isdst = if start < end {
            start <= ts_utc && ts_utc < end
        } else {
            !(end <= ts_utc && ts_utc < start)
        };

        let (ambig_start, ambig_end) = if self.dst_diff > 0 {
            (end, end + self.dst_diff)
        } else {
            (start, start - self.dst_diff)
        };

        let fold = ambig_start <= ts_utc && ts_utc < ambig_end;
        (if isdst { &self.dst } else { &self.std }, fold)
    }
}

/// Fallback timezone specification after the last explicit TZif transition.
#[derive(Clone, Debug)]
pub(super) enum TzAfter {
    Fixed(Ttinfo),
    Rule(TzRule),
}

/// Fully parsed TZif / POSIX-rule data attached to a `ZoneInfo` instance.
#[derive(Clone, Debug)]
pub(super) struct TzData {
    pub(super) trans_utc: Vec<i64>,
    pub(super) trans_local_0: Vec<i64>,
    pub(super) trans_local_1: Vec<i64>,
    pub(super) trans_ttinfos: Vec<Ttinfo>,
    pub(super) ttinfo_before: Option<Ttinfo>,
    pub(super) tz_after: TzAfter,
    pub(super) fixed_offset: bool,
}

impl TzData {
    /// Construct a `TzData` solely from a POSIX TZ string (used by built-in fallback zones).
    pub(super) fn from_posix_tz(tz_str: &str) -> Result<Self> {
        let tz_after = parse_tz_string(tz_str)?;
        let (ttinfo_before, fixed_offset) = match &tz_after {
            TzAfter::Fixed(tt) => (Some(tt.clone()), true),
            TzAfter::Rule(rule) => (Some(rule.std.clone()), false),
        };
        Ok(Self {
            trans_utc: Vec::new(),
            trans_local_0: Vec::new(),
            trans_local_1: Vec::new(),
            trans_ttinfos: Vec::new(),
            ttinfo_before,
            tz_after,
            fixed_offset,
        })
    }

    /// Lookup for `dt is None` (returns fixed offset iff this is a fixed-offset zone).
    pub(super) fn find_trans_none(&self) -> Option<&Ttinfo> {
        if !self.fixed_offset {
            return None;
        }
        match &self.tz_after {
            TzAfter::Fixed(tt) => Some(tt),
            TzAfter::Rule(_) => None,
        }
    }

    /// Lookup `Ttinfo` for local wall-clock timestamp `(ts_local, year, fold)`.
    pub(super) fn find_trans(&self, ts_local: i64, year: i64, fold: i64) -> &Ttinfo {
        let lt = if fold != 0 {
            &self.trans_local_1
        } else {
            &self.trans_local_0
        };
        let n = lt.len();
        if n > 0 && ts_local < lt[0] {
            return self
                .ttinfo_before
                .as_ref()
                .unwrap_or(&self.trans_ttinfos[0]);
        }
        if n == 0 || ts_local > lt[n - 1] {
            return match &self.tz_after {
                TzAfter::Rule(rule) => rule.get_trans_info(ts_local, year, fold),
                TzAfter::Fixed(tt) => tt,
            };
        }
        let idx = lt.partition_point(|&t| t <= ts_local) - 1;
        &self.trans_ttinfos[idx]
    }

    /// Lookup `(Ttinfo, fold)` for a UTC timestamp `(ts_utc, year)`.
    pub(super) fn find_trans_fromutc(&self, ts_utc: i64, year: i64) -> (&Ttinfo, bool) {
        let n = self.trans_utc.len();
        if n >= 1 && ts_utc < self.trans_utc[0] {
            let tt = self
                .ttinfo_before
                .as_ref()
                .unwrap_or(&self.trans_ttinfos[0]);
            return (tt, false);
        }
        if n == 0 || ts_utc > self.trans_utc[n - 1] {
            if let TzAfter::Rule(rule) = &self.tz_after {
                return rule.get_trans_info_fromutc(ts_utc, year);
            }
            if n == 0 {
                let TzAfter::Fixed(tt) = &self.tz_after else {
                    unreachable!()
                };
                return (tt, false);
            }
        }

        let idx = self.trans_utc.partition_point(|&t| t <= ts_utc);
        let (tti_prev, tti) = if ts_utc > self.trans_utc[n - 1] {
            if let TzAfter::Fixed(after_tt) = &self.tz_after
                && *after_tt != self.trans_ttinfos[n - 1]
            {
                (&self.trans_ttinfos[n - 1], after_tt)
            } else if n > 1 && ts_utc >= self.trans_utc[1] {
                (&self.trans_ttinfos[idx - 2], &self.trans_ttinfos[idx - 1])
            } else {
                (
                    self.ttinfo_before
                        .as_ref()
                        .unwrap_or(&self.trans_ttinfos[0]),
                    &self.trans_ttinfos[0],
                )
            }
        } else if idx >= 2 {
            (&self.trans_ttinfos[idx - 2], &self.trans_ttinfos[idx - 1])
        } else {
            (
                self.ttinfo_before
                    .as_ref()
                    .unwrap_or(&self.trans_ttinfos[0]),
                &self.trans_ttinfos[0],
            )
        };

        let shift = tti_prev.utoff - tti.utoff;
        let fold = shift > (ts_utc - self.trans_utc[idx - 1]);
        (tti, fold)
    }
}

// ---------------------------------------------------------------------------
// POSIX TZ string parser (RFC 8536 / CPython _zoneinfo._parse_tz_str)
// ---------------------------------------------------------------------------

fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

fn parse_tz_abbr(s: &str, pos: usize) -> Result<(String, usize)> {
    let bytes = s.as_bytes();
    let n = bytes.len();
    if pos >= n {
        return Err(value_error(format!(
            "Invalid TZ string (missing abbreviation): {s:?}"
        )));
    }
    if bytes[pos] == b'<' {
        let rest = &s[pos + 1..];
        let Some(rel_end) = rest.find('>') else {
            return Err(value_error(format!(
                "Invalid quoted abbreviation in TZ string: {s:?}"
            )));
        };
        if rel_end == 0 {
            return Err(value_error(format!(
                "Invalid quoted abbreviation in TZ string: {s:?}"
            )));
        }
        let abbr = &rest[..rel_end];
        if !abbr
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-')
        {
            return Err(value_error(format!(
                "Invalid quoted abbreviation in TZ string: {s:?}"
            )));
        }
        return Ok((abbr.to_string(), pos + 1 + rel_end + 1));
    }

    let start = pos;
    let mut cur = pos;
    while cur < n {
        let b = bytes[cur];
        if matches!(
            b,
            b'+' | b'-' | b'0'..=b'9' | b',' | b'/' | b':' | b'.' | b'<' | b'>'
        ) {
            break;
        }
        cur += 1;
    }
    if cur == start {
        return Err(value_error(format!(
            "Invalid abbreviation in TZ string: {s:?}"
        )));
    }
    Ok((s[start..cur].to_string(), cur))
}

fn parse_tz_hms(s: &str, mut pos: usize, max_hour: i64) -> Result<(i64, usize)> {
    let bytes = s.as_bytes();
    let n = bytes.len();
    if pos >= n {
        return Err(value_error(format!("Invalid offset in TZ string: {s:?}")));
    }
    let mut sign = 1i64;
    if bytes[pos] == b'+' {
        pos += 1;
    } else if bytes[pos] == b'-' {
        sign = -1;
        pos += 1;
    }

    let h_start = pos;
    while pos < n && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    if pos == h_start || pos - h_start > 3 {
        return Err(value_error(format!("Invalid hours in TZ string: {s:?}")));
    }
    let hours: i64 = s[h_start..pos]
        .parse()
        .map_err(|_| value_error(format!("Invalid hours in TZ string: {s:?}")))?;
    if hours > max_hour {
        return Err(value_error(format!(
            "Hours out of range in TZ string: {s:?}"
        )));
    }

    let mut minutes = 0i64;
    let mut seconds = 0i64;
    if pos < n && bytes[pos] == b':' {
        pos += 1;
        let m_start = pos;
        while pos < n && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == m_start {
            return Err(value_error(format!("Invalid minutes in TZ string: {s:?}")));
        }
        minutes = s[m_start..pos]
            .parse()
            .map_err(|_| value_error(format!("Invalid minutes in TZ string: {s:?}")))?;
        if minutes > 59 {
            return Err(value_error(format!(
                "Minutes out of range in TZ string: {s:?}"
            )));
        }
        if pos < n && bytes[pos] == b':' {
            pos += 1;
            let s_start = pos;
            while pos < n && bytes[pos].is_ascii_digit() {
                pos += 1;
            }
            if pos == s_start {
                return Err(value_error(format!("Invalid seconds in TZ string: {s:?}")));
            }
            seconds = s[s_start..pos]
                .parse()
                .map_err(|_| value_error(format!("Invalid seconds in TZ string: {s:?}")))?;
            if seconds > 59 {
                return Err(value_error(format!(
                    "Seconds out of range in TZ string: {s:?}"
                )));
            }
        }
    }

    let total = sign * (hours * 3600 + minutes * 60 + seconds);
    Ok((total, pos))
}

fn parse_tz_rule_date(s: &str, mut pos: usize) -> Result<(CalendarRule, usize)> {
    let bytes = s.as_bytes();
    let n = bytes.len();
    if pos >= n {
        return Err(value_error(format!("Invalid rule in TZ string: {s:?}")));
    }

    let (kind, a, b, c) = if bytes[pos] == b'M' {
        pos += 1;
        let start = pos;
        while pos < n && bytes[pos] != b',' && bytes[pos] != b'/' {
            pos += 1;
        }
        let parts: Vec<&str> = s[start..pos].split('.').collect();
        if parts.len() != 3 {
            return Err(value_error(format!("Invalid M rule in TZ string: {s:?}")));
        }
        let m: u8 = parts[0]
            .parse()
            .map_err(|_| value_error(format!("Invalid M rule in TZ string: {s:?}")))?;
        let w: u8 = parts[1]
            .parse()
            .map_err(|_| value_error(format!("Invalid M rule in TZ string: {s:?}")))?;
        let d: u8 = parts[2]
            .parse()
            .map_err(|_| value_error(format!("Invalid M rule in TZ string: {s:?}")))?;
        if !(1..=12).contains(&m) || !(1..=5).contains(&w) || d > 6 {
            return Err(value_error(format!(
                "M rule out of range in TZ string: {s:?}"
            )));
        }
        ('M', u16::from(m), w, d)
    } else if bytes[pos] == b'J' {
        pos += 1;
        let start = pos;
        while pos < n && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == start {
            return Err(value_error(format!("Invalid J rule in TZ string: {s:?}")));
        }
        let j: u16 = s[start..pos]
            .parse()
            .map_err(|_| value_error(format!("Invalid J rule in TZ string: {s:?}")))?;
        if !(1..=365).contains(&j) {
            return Err(value_error(format!(
                "J rule out of range in TZ string: {s:?}"
            )));
        }
        ('J', j, 0, 0)
    } else {
        let start = pos;
        while pos < n && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == start {
            return Err(value_error(format!("Invalid day rule in TZ string: {s:?}")));
        }
        let day: u16 = s[start..pos]
            .parse()
            .map_err(|_| value_error(format!("Invalid day rule in TZ string: {s:?}")))?;
        if day > 365 {
            return Err(value_error(format!(
                "Day rule out of range in TZ string: {s:?}"
            )));
        }
        ('n', day, 0, 0)
    };

    let mut time_secs = 7200i64; // Default 02:00:00
    if pos < n && bytes[pos] == b'/' {
        pos += 1;
        let (secs, next_pos) = parse_tz_hms(s, pos, 167)?;
        time_secs = secs;
        pos = next_pos;
    }

    let rule = match kind {
        'M' => CalendarRule::MonthWeekDay {
            month: a as u8,
            week: b,
            weekday: c,
            time_secs,
        },
        'J' => CalendarRule::Julian { day: a, time_secs },
        _ => CalendarRule::ZeroBased { day: a, time_secs },
    };
    Ok((rule, pos))
}

/// Parse an RFC 8536 / POSIX TZ string into a [`TzAfter`].
pub(super) fn parse_tz_string(tz_str: &str) -> Result<TzAfter> {
    if tz_str.is_empty() {
        return Err(value_error("Empty TZ string"));
    }
    let bytes = tz_str.as_bytes();
    let n = bytes.len();

    let (std_abbr, mut pos) = parse_tz_abbr(tz_str, 0)?;

    // Optional STD offset (defaults to 0 when omitted, matching CPython).
    let std_utoff = if pos < n && bytes[pos] != b',' {
        let (std_posix_off, next_pos) = parse_tz_hms(tz_str, pos, 24)?;
        pos = next_pos;
        -std_posix_off
    } else {
        0
    };
    let std_tt = Ttinfo {
        utoff: std_utoff,
        dstoff: 0,
        tzname: std_abbr,
    };

    if pos == n {
        return Ok(TzAfter::Fixed(std_tt));
    }

    if bytes[pos] == b',' {
        return Err(value_error(format!(
            "Transition rule present without DST: {tz_str}"
        )));
    }

    let (dst_abbr, next_pos) = parse_tz_abbr(tz_str, pos)?;
    pos = next_pos;

    let dst_utoff = if pos < n && bytes[pos] != b',' {
        let (dst_posix_off, next_pos) = parse_tz_hms(tz_str, pos, 24)?;
        pos = next_pos;
        -dst_posix_off
    } else {
        std_utoff + 3600
    };
    let dst_diff = dst_utoff - std_utoff;
    let dst_tt = Ttinfo {
        utoff: dst_utoff,
        dstoff: dst_diff,
        tzname: dst_abbr,
    };

    if pos >= n || bytes[pos] != b',' {
        return Err(value_error(format!("Missing transition rules: {tz_str}")));
    }
    pos += 1;
    let (start, next_pos) = parse_tz_rule_date(tz_str, pos)?;
    pos = next_pos;

    if pos >= n || bytes[pos] != b',' {
        return Err(value_error(format!("Invalid TZ string: {tz_str}")));
    }
    pos += 1;
    let (end, next_pos) = parse_tz_rule_date(tz_str, pos)?;
    pos = next_pos;

    if pos != n {
        return Err(value_error(format!(
            "Trailing characters in TZ string: {tz_str:?}"
        )));
    }

    Ok(TzAfter::Rule(TzRule {
        std: std_tt,
        dst: dst_tt,
        start,
        end,
        dst_diff,
    }))
}

// ---------------------------------------------------------------------------
// Binary TZif v1 / v2 / v3 / v4 parser
// ---------------------------------------------------------------------------

struct TzifHeader {
    version: u8,
    isutcnt: usize,
    isstdcnt: usize,
    leapcnt: usize,
    timecnt: usize,
    typecnt: usize,
    charcnt: usize,
}

fn struct_unpack_error(interp: &mut Interpreter, expected: usize) -> PyError {
    let msg = format!("unpack requires a buffer of {expected} bytes");
    if let Ok(struct_mod) = interp.load_module("struct")
        && let Ok(err_cls) = interp.get_attr(&struct_mod, "error")
        && let ValueKind::PyClass(cls) = err_cls.kind()
    {
        return PyError::raised(instantiate_exception(
            std::rc::Rc::clone(cls),
            vec![Value::string(msg)],
        ));
    }
    value_error(msg)
}

/// Abstract binary byte reader over either a Python file-like object (`.read()`)
/// or an OS file / in-memory byte slice.
trait ByteSource {
    fn read_n(&mut self, n: usize) -> Result<Vec<u8>>;
    fn read_all(&mut self) -> Result<Vec<u8>>;
    fn unpack_err(&mut self, expected: usize) -> PyError;
}

struct PyFileSource<'a> {
    interp: &'a mut Interpreter,
    read_method: Value,
}

impl<'a> PyFileSource<'a> {
    fn new(interp: &'a mut Interpreter, fobj: &Value) -> Result<Self> {
        let read_method = interp.get_attr(fobj, "read")?;
        Ok(Self {
            interp,
            read_method,
        })
    }

    fn extract_bytes(interp: &mut Interpreter, val: &Value) -> Result<Vec<u8>> {
        let buf =
            PyBytesLike::try_from_value_with_interp(interp, val, "ZoneInfo.from_file", "data")?;
        Ok(buf.into_vec())
    }
}

impl ByteSource for PyFileSource<'_> {
    fn read_n(&mut self, n: usize) -> Result<Vec<u8>> {
        let arg = ExpandedCallArg {
            name: None,
            value: Value::int(n as i64),
        };
        let out = self
            .interp
            .call_function_expanded(self.read_method.clone(), &[arg])?;
        Self::extract_bytes(self.interp, &out)
    }

    fn read_all(&mut self) -> Result<Vec<u8>> {
        let out = self
            .interp
            .call_function_expanded(self.read_method.clone(), &[])?;
        Self::extract_bytes(self.interp, &out)
    }

    fn unpack_err(&mut self, expected: usize) -> PyError {
        struct_unpack_error(self.interp, expected)
    }
}

struct SliceSource<'a> {
    interp: &'a mut Interpreter,
    data: &'a [u8],
    pos: usize,
}

impl ByteSource for SliceSource<'_> {
    fn read_n(&mut self, n: usize) -> Result<Vec<u8>> {
        let end = self.pos.saturating_add(n).min(self.data.len());
        let out = self.data[self.pos..end].to_vec();
        self.pos = end;
        Ok(out)
    }

    fn read_all(&mut self) -> Result<Vec<u8>> {
        let out = self.data[self.pos..].to_vec();
        self.pos = self.data.len();
        Ok(out)
    }

    fn unpack_err(&mut self, expected: usize) -> PyError {
        struct_unpack_error(self.interp, expected)
    }
}

fn read_tzif_header<S: ByteSource>(src: &mut S) -> Result<TzifHeader> {
    let magic = src.read_n(4)?;
    if magic.as_slice() != b"TZif" {
        return Err(value_error("Invalid TZif file: magic not found"));
    }
    let ver_bytes = src.read_n(1)?;
    let version = match ver_bytes.as_slice() {
        [0] => 1,
        [b'2'] => 2,
        [b'3'] => 3,
        [b'4'] => 4,
        [other] => {
            return Err(value_error(format!(
                "Unsupported TZif version: b'\\x{other:02x}'"
            )));
        }
        _ => return Err(value_error("Invalid TZif file: unexpected end of file")),
    };
    let _reserved = src.read_n(15)?;
    let counts = src.read_n(24)?;
    if counts.len() < 24 {
        return Err(src.unpack_err(24));
    }

    let read_i32 = |off: usize| -> Result<usize> {
        let v = i32::from_be_bytes(counts[off..off + 4].try_into().unwrap());
        if v < 0 {
            return Err(value_error("Invalid TZif file: negative header count"));
        }
        Ok(v as usize)
    };

    Ok(TzifHeader {
        version,
        isutcnt: read_i32(0)?,
        isstdcnt: read_i32(4)?,
        leapcnt: read_i32(8)?,
        timecnt: read_i32(12)?,
        typecnt: read_i32(16)?,
        charcnt: read_i32(20)?,
    })
}

fn parse_tzif_from_source<S: ByteSource>(src: &mut S) -> Result<TzData> {
    let mut header = read_tzif_header(src)?;

    let (time_size, leap_size) = if header.version >= 2 {
        let v1_skip = header
            .timecnt
            .checked_mul(5)
            .and_then(|v| v.checked_add(header.typecnt.checked_mul(6)?))
            .and_then(|v| v.checked_add(header.charcnt))
            .and_then(|v| v.checked_add(header.leapcnt.checked_mul(8)?))
            .and_then(|v| v.checked_add(header.isstdcnt))
            .and_then(|v| v.checked_add(header.isutcnt))
            .ok_or_else(|| value_error("Invalid TZif file: size overflow"))?;
        if v1_skip > 0 {
            let skipped = src.read_n(v1_skip)?;
            if skipped.len() != v1_skip {
                return Err(value_error("Invalid TZif file: unexpected end of file"));
            }
        }
        header = read_tzif_header(src)?;
        (8usize, 12usize)
    } else {
        (4usize, 8usize)
    };

    let timecnt = header.timecnt;
    let typecnt = header.typecnt;
    let charcnt = header.charcnt;

    let trans_utc = if timecnt > 0 {
        let need = timecnt
            .checked_mul(time_size)
            .ok_or_else(|| value_error("Invalid TZif file: size overflow"))?;
        let buf = src.read_n(need)?;
        if buf.len() != need {
            return Err(src.unpack_err(need));
        }
        let mut out = Vec::with_capacity(timecnt);
        if time_size == 8 {
            for &chunk in buf.as_chunks::<8>().0 {
                out.push(i64::from_be_bytes(chunk));
            }
        } else {
            for &chunk in buf.as_chunks::<4>().0 {
                out.push(i64::from(i32::from_be_bytes(chunk)));
            }
        }
        out
    } else {
        Vec::new()
    };

    let trans_idx = if timecnt > 0 {
        let buf = src.read_n(timecnt)?;
        if buf.len() != timecnt {
            return Err(src.unpack_err(timecnt));
        }
        buf
    } else {
        Vec::new()
    };

    let mut utoffs = Vec::with_capacity(typecnt);
    let mut isdsts = Vec::with_capacity(typecnt);
    let mut abbrinds = Vec::with_capacity(typecnt);
    if typecnt > 0 {
        let need = typecnt
            .checked_mul(6)
            .ok_or_else(|| value_error("Invalid TZif file: size overflow"))?;
        let raw_tt = src.read_n(need)?;
        if raw_tt.len() != need {
            return Err(src.unpack_err(6));
        }
        for chunk in raw_tt.as_chunks::<6>().0 {
            utoffs.push(i64::from(i32::from_be_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3],
            ])));
            isdsts.push(chunk[4] != 0);
            abbrinds.push(usize::from(chunk[5]));
        }
    }

    let abbrevs_raw = if charcnt > 0 {
        let buf = src.read_n(charcnt)?;
        if buf.len() != charcnt {
            return Err(value_error("Invalid TZif file: unexpected end of file"));
        }
        buf
    } else {
        Vec::new()
    };

    for &idx in &trans_idx {
        if usize::from(idx) >= typecnt {
            return Err(value_error(
                "Invalid TZif file: transition index out of range",
            ));
        }
    }

    let abbrs: Vec<String> = abbrinds
        .iter()
        .map(|&ind| {
            if ind < abbrevs_raw.len() {
                let tail = &abbrevs_raw[ind..];
                let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
                String::from_utf8_lossy(&tail[..end]).into_owned()
            } else {
                String::new()
            }
        })
        .collect();

    // Skip leap seconds, std/wall indicators, and UT/local indicators.
    let tail_skip = header
        .leapcnt
        .checked_mul(leap_size)
        .and_then(|v| v.checked_add(header.isstdcnt))
        .and_then(|v| v.checked_add(header.isutcnt))
        .ok_or_else(|| value_error("Invalid TZif file: size overflow"))?;
    if tail_skip > 0 {
        let skipped = src.read_n(tail_skip)?;
        if skipped.len() != tail_skip {
            return Err(value_error("Invalid TZif file: unexpected end of file"));
        }
    }

    // Read optional POSIX TZ footer (v2+).
    let footer_tz_str: Option<String> = if header.version >= 2 {
        let footer = src.read_all()?;
        if footer.is_empty() {
            None
        } else {
            if !footer.starts_with(b"\n") {
                return Err(value_error("Invalid TZif file: malformed TZ footer"));
            }
            let rest = &footer[1..];
            let Some(nl_end) = rest.iter().position(|&b| b == b'\n') else {
                return Err(value_error("Invalid TZif file: unexpected end of file"));
            };
            let tz_bytes = &rest[..nl_end];
            if tz_bytes.is_empty() {
                None
            } else {
                let s = std::str::from_utf8(tz_bytes)
                    .map_err(|_| value_error("Invalid TZif file: non-UTF-8 TZ footer"))?;
                Some(s.to_string())
            }
        }
    } else {
        None
    };

    // Infer DST offsets per type index (matching RFC 8536 & CPython _zoneinfo).
    let dstoffs = infer_dst_offsets(&trans_idx, &utoffs, &isdsts);

    let ttinfo_list: Vec<Ttinfo> = (0..typecnt)
        .map(|i| Ttinfo {
            utoff: utoffs[i],
            dstoff: dstoffs[i],
            tzname: abbrs[i].clone(),
        })
        .collect();

    let trans_ttinfos: Vec<Ttinfo> = trans_idx
        .iter()
        .map(|&idx| ttinfo_list[usize::from(idx)].clone())
        .collect();

    // First non-DST ttinfo entry, else trans_ttinfos[0], else ttinfo_list[0].
    let ttinfo_before = isdsts
        .iter()
        .position(|&isdst| !isdst)
        .map(|i| ttinfo_list[i].clone())
        .or_else(|| trans_ttinfos.first().cloned())
        .or_else(|| ttinfo_list.first().cloned());

    let tz_after = if let Some(tz_str) = footer_tz_str {
        parse_tz_string(&tz_str)?
    } else if let Some(last) = trans_ttinfos.last() {
        TzAfter::Fixed(last.clone())
    } else if let Some(last) = ttinfo_list.last() {
        TzAfter::Fixed(last.clone())
    } else {
        return Err(value_error("No time zone information found."));
    };

    let fixed_offset = if ttinfo_list.len() > 1 || matches!(tz_after, TzAfter::Rule(_)) {
        false
    } else if ttinfo_list.is_empty() {
        true
    } else {
        match &tz_after {
            TzAfter::Fixed(after) => ttinfo_list[0] == *after,
            TzAfter::Rule(_) => false,
        }
    };

    let (trans_local_0, trans_local_1) =
        build_local_transition_tables(&trans_utc, &trans_ttinfos, ttinfo_before.as_ref());

    Ok(TzData {
        trans_utc,
        trans_local_0,
        trans_local_1,
        trans_ttinfos,
        ttinfo_before,
        tz_after,
        fixed_offset,
    })
}

fn infer_dst_offsets(trans_idx: &[u8], utoffs: &[i64], isdsts: &[bool]) -> Vec<i64> {
    let typecnt = isdsts.len();
    let mut dstoffs = vec![0i64; typecnt];

    for (i, &idx_u8) in trans_idx.iter().enumerate() {
        let idx = usize::from(idx_u8);
        if !isdsts[idx] || dstoffs[idx] != 0 {
            continue;
        }
        let utoff = utoffs[idx];
        let mut dstoff = 0i64;
        if i > 0 {
            let prev = usize::from(trans_idx[i - 1]);
            if !isdsts[prev] {
                dstoff = utoff - utoffs[prev];
            }
        }
        if dstoff == 0 && i + 1 < trans_idx.len() {
            let next = usize::from(trans_idx[i + 1]);
            if !isdsts[next] {
                dstoff = utoff - utoffs[next];
            }
        }
        if dstoff != 0 {
            dstoffs[idx] = dstoff;
        }
    }

    // Fallback for any DST type without an adjacent non-DST transition.
    for idx in 0..typecnt {
        if isdsts[idx] && dstoffs[idx] == 0 {
            dstoffs[idx] = 3600;
        }
    }

    dstoffs
}

fn build_local_transition_tables(
    trans_utc: &[i64],
    trans_ttinfos: &[Ttinfo],
    ttinfo_before: Option<&Ttinfo>,
) -> (Vec<i64>, Vec<i64>) {
    let n = trans_utc.len();
    let mut trans_local_0 = Vec::with_capacity(n);
    let mut trans_local_1 = Vec::with_capacity(n);
    let mut prev_off = ttinfo_before.map_or(0, |t| t.utoff);

    for (&t_utc, tt) in trans_utc.iter().zip(trans_ttinfos.iter()) {
        let curr_off = tt.utoff;
        let t_before = t_utc + prev_off;
        let t_after = t_utc + curr_off;
        if t_before >= t_after {
            // Fall-back (fold) or no-op: fold=0 switches later, fold=1 switches earlier.
            trans_local_0.push(t_before);
            trans_local_1.push(t_after);
        } else {
            // Spring-forward (gap): fold=0 stays in prev through gap, fold=1 uses curr.
            trans_local_0.push(t_after);
            trans_local_1.push(t_before);
        }
        prev_off = curr_off;
    }

    (trans_local_0, trans_local_1)
}

/// Parse TZif binary data from a Python file-like object supporting `.read()`.
pub(super) fn load_tzif_from_pyfile(interp: &mut Interpreter, fobj: &Value) -> Result<TzData> {
    let mut src = PyFileSource::new(interp, fobj)?;
    parse_tzif_from_source(&mut src)
}

/// Parse TZif binary data from an OS file path on disk.
pub(super) fn load_tzif_from_path(
    interp: &mut Interpreter,
    path: &std::path::Path,
) -> Result<TzData> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| PyError::named("OSError", format!("{}: {e}", path.display())))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| PyError::named("OSError", format!("{}: {e}", path.display())))?;
    let mut src = SliceSource {
        interp,
        data: &bytes,
        pos: 0,
    };
    parse_tzif_from_source(&mut src)
}

// ---------------------------------------------------------------------------
// Built-in IANA timezone rules (POSIX TZ strings) for cross-platform fallback
// when system /usr/share/zoneinfo and tzdata are unavailable (e.g. Windows).
// ---------------------------------------------------------------------------

pub(super) const BUILTIN_ZONES: &[(&str, &str)] = &[
    ("UTC", "UTC0"),
    ("Etc/UTC", "UTC0"),
    ("Etc/UCT", "UTC0"),
    ("Etc/GMT", "GMT0"),
    ("Etc/GMT+0", "GMT0"),
    ("Etc/GMT-0", "GMT0"),
    ("Etc/GMT0", "GMT0"),
    ("Etc/Greenwich", "GMT0"),
    ("Etc/Universal", "UTC0"),
    ("Etc/Zulu", "UTC0"),
    ("GMT", "GMT0"),
    ("GMT+0", "GMT0"),
    ("GMT-0", "GMT0"),
    ("GMT0", "GMT0"),
    ("Greenwich", "GMT0"),
    ("Universal", "UTC0"),
    ("Zulu", "UTC0"),
    ("Etc/GMT+1", "<-01>1"),
    ("Etc/GMT+2", "<-02>2"),
    ("Etc/GMT+3", "<-03>3"),
    ("Etc/GMT+4", "<-04>4"),
    ("Etc/GMT+5", "<-05>5"),
    ("Etc/GMT+6", "<-06>6"),
    ("Etc/GMT+7", "<-07>7"),
    ("Etc/GMT+8", "<-08>8"),
    ("Etc/GMT+9", "<-09>9"),
    ("Etc/GMT+10", "<-10>10"),
    ("Etc/GMT+11", "<-11>11"),
    ("Etc/GMT+12", "<-12>12"),
    ("Etc/GMT-1", "<+01>-1"),
    ("Etc/GMT-2", "<+02>-2"),
    ("Etc/GMT-3", "<+03>-3"),
    ("Etc/GMT-4", "<+04>-4"),
    ("Etc/GMT-5", "<+05>-5"),
    ("Etc/GMT-6", "<+06>-6"),
    ("Etc/GMT-7", "<+07>-7"),
    ("Etc/GMT-8", "<+08>-8"),
    ("Etc/GMT-9", "<+09>-9"),
    ("Etc/GMT-10", "<+10>-10"),
    ("Etc/GMT-11", "<+11>-11"),
    ("Etc/GMT-12", "<+12>-12"),
    ("Etc/GMT-13", "<+13>-13"),
    ("Etc/GMT-14", "<+14>-14"),
    // Americas
    ("America/New_York", "EST5EDT,M3.2.0,M11.1.0"),
    ("US/Eastern", "EST5EDT,M3.2.0,M11.1.0"),
    ("EST5EDT", "EST5EDT,M3.2.0,M11.1.0"),
    ("EST", "EST5"),
    ("America/Chicago", "CST6CDT,M3.2.0,M11.1.0"),
    ("US/Central", "CST6CDT,M3.2.0,M11.1.0"),
    ("CST6CDT", "CST6CDT,M3.2.0,M11.1.0"),
    ("America/Denver", "MST7MDT,M3.2.0,M11.1.0"),
    ("US/Mountain", "MST7MDT,M3.2.0,M11.1.0"),
    ("MST7MDT", "MST7MDT,M3.2.0,M11.1.0"),
    ("MST", "MST7"),
    ("America/Los_Angeles", "PST8PDT,M3.2.0,M11.1.0"),
    ("US/Pacific", "PST8PDT,M3.2.0,M11.1.0"),
    ("PST8PDT", "PST8PDT,M3.2.0,M11.1.0"),
    ("America/Phoenix", "MST7"),
    ("America/Anchorage", "AKST9AKDT,M3.2.0,M11.1.0"),
    ("Pacific/Honolulu", "HST10"),
    ("HST", "HST10"),
    ("America/Toronto", "EST5EDT,M3.2.0,M11.1.0"),
    ("America/Vancouver", "PST8PDT,M3.2.0,M11.1.0"),
    ("America/Halifax", "AST4ADT,M3.2.0,M11.1.0"),
    ("America/St_Johns", "NST3:30NDT,M3.2.0,M11.1.0"),
    ("America/Mexico_City", "CST6"),
    ("America/Bogota", "<-05>5"),
    ("America/Lima", "<-05>5"),
    ("America/Santiago", "<-04>4<-03>,M9.1.6/24,M4.1.6/24"),
    ("America/Sao_Paulo", "<-03>3"),
    ("America/Argentina/Buenos_Aires", "<-03>3"),
    // Europe
    ("Europe/London", "GMT0BST,M3.5.0/1,M10.5.0"),
    ("GB", "GMT0BST,M3.5.0/1,M10.5.0"),
    ("Europe/Dublin", "IST-1GMT0,M10.5.0,M3.5.0/1"),
    ("Europe/Lisbon", "WET0WEST,M3.5.0/1,M10.5.0"),
    ("Europe/Paris", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Berlin", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Amsterdam", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Brussels", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Madrid", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Rome", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Vienna", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Zurich", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Stockholm", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Oslo", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Copenhagen", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Warsaw", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Prague", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("CET", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Athens", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    ("Europe/Helsinki", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    ("Europe/Bucharest", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    ("Europe/Kyiv", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    ("Europe/Kiev", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    ("Europe/Istanbul", "<+03>-3"),
    ("Europe/Moscow", "MSK-3"),
    // Asia
    ("Asia/Tokyo", "JST-9"),
    ("Japan", "JST-9"),
    ("Asia/Seoul", "KST-9"),
    ("Asia/Shanghai", "CST-8"),
    ("Asia/Chongqing", "CST-8"),
    ("Asia/Hong_Kong", "HKT-8"),
    ("Asia/Taipei", "CST-8"),
    ("Asia/Singapore", "<+08>-8"),
    ("Asia/Manila", "PST-8"),
    ("Asia/Kuala_Lumpur", "<+08>-8"),
    ("Asia/Bangkok", "<+07>-7"),
    ("Asia/Jakarta", "WIB-7"),
    ("Asia/Ho_Chi_Minh", "<+07>-7"),
    ("Asia/Kolkata", "IST-5:30"),
    ("Asia/Calcutta", "IST-5:30"),
    ("Asia/Colombo", "<+0530>-5:30"),
    ("Asia/Kathmandu", "<+0545>-5:45"),
    ("Asia/Dhaka", "<+06>-6"),
    ("Asia/Karachi", "PKT-5"),
    ("Asia/Dubai", "<+04>-4"),
    ("Asia/Riyadh", "<+03>-3"),
    ("Asia/Jerusalem", "IST-2IDT,M3.4.4/26,M10.5.0"),
    ("Asia/Tehran", "<+0330>-3:30"),
    // Oceania
    ("Australia/Sydney", "AEST-10AEDT,M10.1.0,M4.1.0/3"),
    ("Australia/Melbourne", "AEST-10AEDT,M10.1.0,M4.1.0/3"),
    ("Australia/Brisbane", "AEST-10"),
    ("Australia/Adelaide", "ACST-9:30ACDT,M10.1.0,M4.1.0/3"),
    ("Australia/Darwin", "ACST-9:30"),
    ("Australia/Perth", "AWST-8"),
    ("Pacific/Auckland", "NZST-12NZDT,M9.5.0,M4.1.0/3"),
    // Africa
    ("Africa/Cairo", "EET-2EEST,M4.5.5/0,M10.5.4/24"),
    ("Africa/Johannesburg", "SAST-2"),
    ("Africa/Lagos", "WAT-1"),
    ("Africa/Nairobi", "EAT-3"),
    ("Africa/Casablanca", "<+01>-1"),
];

pub(super) fn lookup_builtin_zone(key: &str) -> Option<&'static str> {
    BUILTIN_ZONES
        .iter()
        .find_map(|&(k, rule)| (k == key).then_some(rule))
}
