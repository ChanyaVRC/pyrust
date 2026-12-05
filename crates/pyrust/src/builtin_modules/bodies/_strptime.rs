// `_strptime` internal module — 100% native-Rust Python 3.12 strptime helper
// module delegating to `time.strptime` and `datetime.datetime.strptime`
// (issue #3250).
//
// Exposes `LocaleTime`, `TimeRE`, `_strptime`, `_strptime_time`,
// `_strptime_datetime`, and `IGNORECASE`.
//
// Reference: CPython 3.12 `Lib/_strptime.py`

use pyrust_derive::pyrust_module;

use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr};
use crate::value::{PyDict, PyKey, Value};

const DEFAULT_FMT: &str = "%a %b %d %H:%M:%S %Y";

const A_WEEKDAY: &[&str] = &["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const F_WEEKDAY: &[&str] = &[
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
const A_MONTH: &[&str] = &[
    "", "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const F_MONTH: &[&str] = &[
    "",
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

fn call_positional(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn str_list(items: &[&str]) -> Value {
    Value::list(items.iter().map(|s| Value::string(*s)).collect())
}

fn call_method(
    interp: &mut Interpreter,
    object: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let method = interp.get_attr(object, name)?;
    call_positional(interp, method, args)
}

fn value_error(message: impl Into<String>) -> PyError {
    PyError::named("ValueError", message.into())
}

/// `int(text)` with Python semantics (the regex `\d` also matches non-ASCII
/// decimal digits, which `int` accepts).
fn py_int(interp: &mut Interpreter, text: &str) -> Result<i64> {
    let value = call_positional(
        interp,
        Value::builtin_function("int"),
        &[Value::string(text)],
    )?;
    value
        .as_int()
        .ok_or_else(|| value_error(format!("int too large: {text}")))
}

// ── C-locale `LocaleTime` data and the `TimeRE` regex builder ───────────────

const LC_DATE_TIME: &str = "%a %b %d %H:%M:%S %Y";
const LC_DATE: &str = "%m/%d/%y";
const LC_TIME: &str = "%H:%M:%S";

/// `time.tzname[0]`, `time.tzname[1]` and `time.daylight`, which CPython's
/// `LocaleTime.__calc_timezone` folds into the `%Z` alternatives.
struct LocalZones {
    names: [String; 2],
    daylight: bool,
}

impl LocalZones {
    fn load(interp: &mut Interpreter) -> Result<Self> {
        let time = interp.load_module("time")?;
        let tzname = interp.get_attr(&time, "tzname")?;
        let items = interp.collect_iterable(&tzname)?;
        let name = |i: usize| {
            items
                .get(i)
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default()
        };
        let daylight = interp.get_attr(&time, "daylight")?;
        Ok(Self {
            names: [name(0), name(1)],
            daylight: daylight.as_int().is_some_and(|n| n != 0),
        })
    }

    /// `LocaleTime.timezone`: the (no-DST, DST) lower-cased name groups.
    fn groups(&self) -> [Vec<String>; 2] {
        let mut no_saving = vec!["utc".to_string(), "gmt".to_string()];
        let std_name = self.names[0].to_lowercase();
        if !no_saving.contains(&std_name) {
            no_saving.push(std_name);
        }
        let has_saving = if self.daylight {
            vec![self.names[1].to_lowercase()]
        } else {
            Vec::new()
        };
        [no_saving, has_saving]
    }
}

/// `re.escape` for the characters Python 3.7+ escapes.
fn re_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "()[]{}?*+-|^$\\.&~# \t\n\r\x0b\x0c".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `TimeRE.__seqToRE`: longest alternatives first so a name never matches as
/// a prefix of a longer one.
fn seq_to_re(names: &[&str], directive: char) -> String {
    let mut sorted: Vec<&str> = names.to_vec();
    sorted.sort_by_key(|n| std::cmp::Reverse(n.chars().count()));
    if sorted.iter().all(|n| n.is_empty()) {
        return String::new();
    }
    let alternatives: Vec<String> = sorted.iter().map(|n| re_escape(n)).collect();
    format!("(?P<{directive}>{})", alternatives.join("|"))
}

/// Why `TimeRE.pattern` rejected a format.
enum PatternError {
    /// `KeyError`: the directive character is not recognised.
    BadDirective(char),
    /// `IndexError`: the format ends in a lone `%`.
    Stray,
}

/// `TimeRE.__getitem__` for one directive character, or `None` (`KeyError`).
fn directive_regex(directive: char, zones: &[Vec<String>; 2]) -> Option<String> {
    let fixed = match directive {
        'd' => r"(?P<d>3[0-1]|[1-2]\d|0[1-9]|[1-9]| [1-9])",
        'f' => r"(?P<f>[0-9]{1,6})",
        'H' => r"(?P<H>2[0-3]|[0-1]\d|\d)",
        'I' => r"(?P<I>1[0-2]|0[1-9]|[1-9])",
        'G' => r"(?P<G>\d\d\d\d)",
        'j' => r"(?P<j>36[0-6]|3[0-5]\d|[1-2]\d\d|0[1-9]\d|00[1-9]|[1-9]\d|0[1-9]|[1-9])",
        'm' => r"(?P<m>1[0-2]|0[1-9]|[1-9])",
        'M' => r"(?P<M>[0-5]\d|\d)",
        'S' => r"(?P<S>6[0-1]|[0-5]\d|\d)",
        'U' => r"(?P<U>5[0-3]|[0-4]\d|\d)",
        'W' => r"(?P<W>5[0-3]|[0-4]\d|\d)",
        'w' => r"(?P<w>[0-6])",
        'u' => r"(?P<u>[1-7])",
        'V' => r"(?P<V>5[0-3]|0[1-9]|[1-4]\d|\d)",
        'y' => r"(?P<y>\d\d)",
        'Y' => r"(?P<Y>\d\d\d\d)",
        'z' => r"(?P<z>[+-]\d\d:?[0-5]\d(:?[0-5]\d(\.\d{1,6})?)?|(?-i:Z))",
        '%' => "%",
        _ => "",
    };
    if !fixed.is_empty() {
        return Some(fixed.to_string());
    }
    Some(match directive {
        'A' => seq_to_re(F_WEEKDAY, 'A'),
        'a' => seq_to_re(A_WEEKDAY, 'a'),
        'B' => seq_to_re(&F_MONTH[1..], 'B'),
        'b' => seq_to_re(&A_MONTH[1..], 'b'),
        'p' => seq_to_re(&["am", "pm"], 'p'),
        'Z' => {
            let names: Vec<&str> = zones.iter().flatten().map(String::as_str).collect();
            seq_to_re(&names, 'Z')
        }
        'c' => build_pattern(LC_DATE_TIME, zones).ok()?,
        'x' => build_pattern(LC_DATE, zones).ok()?,
        'X' => build_pattern(LC_TIME, zones).ok()?,
        _ => return None,
    })
}

/// `TimeRE.pattern`: escape regex syntax, turn whitespace runs into `\s+` and
/// substitute every `%x` directive with its regex.
fn build_pattern(
    format: &str,
    zones: &[Vec<String>; 2],
) -> std::result::Result<String, PatternError> {
    let mut escaped: Vec<char> = Vec::with_capacity(format.len() + 8);
    let mut in_space = false;
    for c in format.chars() {
        if is_py_space(c) {
            if !in_space {
                escaped.extend(['\\', 's', '+']);
                in_space = true;
            }
            continue;
        }
        in_space = false;
        if "\\.^$*+?(){}[]|".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    let mut processed = String::new();
    let mut rest: &[char] = &escaped;
    while let Some(percent) = rest.iter().position(|&c| c == '%') {
        let Some(&directive) = rest.get(percent + 1) else {
            return Err(PatternError::Stray);
        };
        let Some(regex) = directive_regex(directive, zones) else {
            return Err(PatternError::BadDirective(if directive == '\\' {
                '%'
            } else {
                directive
            }));
        };
        processed.extend(&rest[..percent]);
        processed.push_str(&regex);
        rest = &rest[percent + 2..];
    }
    processed.extend(rest);
    Ok(processed)
}

/// Characters the regex `\s` class (and `str.isspace`) treats as whitespace.
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

// ── calendar helpers (proleptic Gregorian, `datetime.date` semantics) ───────

/// Ordinal of 1970-01-01 in `date.toordinal()` numbering.
const UNIX_EPOCH_ORDINAL: i64 = 719_163;
const MAX_ORDINAL: i64 = 3_652_059;

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `datetime.date(year, month, day).toordinal()`, with its `ValueError`s.
fn date_ordinal(year: i64, month: i64, day: i64) -> Result<i64> {
    if !(1..=9999).contains(&year) {
        return Err(value_error(format!("year {year} is out of range")));
    }
    if !(1..=12).contains(&month) {
        return Err(value_error("month must be in 1..12"));
    }
    if !(1..=days_in_month(year, month)).contains(&day) {
        return Err(value_error("day is out of range for month"));
    }
    Ok(days_from_civil(year, month, day) + UNIX_EPOCH_ORDINAL)
}

/// `date.weekday()` (0 = Monday) of a `toordinal()` value.
fn ordinal_weekday(ordinal: i64) -> i64 {
    (ordinal + 6).rem_euclid(7)
}

/// `datetime.date.fromordinal(ordinal)` as `(year, month, day)`.
fn date_from_ordinal(ordinal: i64) -> Result<(i64, i64, i64)> {
    if ordinal < 1 {
        return Err(value_error("ordinal must be >= 1"));
    }
    let (y, m, d) = civil_from_days(ordinal - UNIX_EPOCH_ORDINAL);
    if ordinal > MAX_ORDINAL {
        return Err(value_error(format!("year {y} is out of range")));
    }
    Ok((y, m, d))
}

/// `datetime.date.fromisocalendar(year, week, day)` as `(year, month, day)`.
fn date_from_isocalendar(year: i64, week: i64, day: i64) -> Result<(i64, i64, i64)> {
    if !(1..=9999).contains(&year) {
        return Err(value_error(format!("Year is out of range: {year}")));
    }
    let first = days_from_civil(year, 1, 1) + UNIX_EPOCH_ORDINAL;
    let first_weekday = ordinal_weekday(first);
    if !(1..53).contains(&week) {
        // 53-week ISO years start on a Thursday, or on a Wednesday if leap.
        let long_year = first_weekday == 3 || (first_weekday == 2 && is_leap(year));
        if week != 53 || !long_year {
            return Err(value_error(format!("Invalid week: {week}")));
        }
    }
    if !(1..8).contains(&day) {
        return Err(value_error(format!("Invalid weekday: {day}")));
    }
    let mut week1_monday = first - first_weekday;
    if first_weekday > 3 {
        week1_monday += 7;
    }
    date_from_ordinal(week1_monday + (week - 1) * 7 + (day - 1))
}

/// `_calc_julian_from_U_or_W`.
fn julian_from_week(
    year: i64,
    week_of_year: i64,
    day_of_week: i64,
    week_starts_monday: bool,
) -> Result<i64> {
    let mut first_weekday = ordinal_weekday(date_ordinal(year, 1, 1)?);
    let mut day_of_week = day_of_week;
    if !week_starts_monday {
        first_weekday = (first_weekday + 1) % 7;
        day_of_week = (day_of_week + 1) % 7;
    }
    let week_0_length = (7 - first_weekday) % 7;
    if week_of_year == 0 {
        Ok(1 + day_of_week - first_weekday)
    } else {
        Ok(1 + week_0_length + 7 * (week_of_year - 1) + day_of_week)
    }
}

// ── `_strptime._strptime` ────────────────────────────────────────────────────

/// The result of `_strptime._strptime`: the 11-field time tuple plus the
/// sub-second `fraction` and `gmtoff_fraction` microseconds.
struct Parsed {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    weekday: i64,
    julian: i64,
    /// `tm_isdst` candidate: -1, 0 or 1.
    tz: i64,
    tzname: Option<String>,
    gmtoff: Option<i64>,
    fraction: i64,
    gmtoff_fraction: i64,
}

impl Parsed {
    fn time_fields(&self) -> Vec<Value> {
        [
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.second,
            self.weekday,
            self.julian,
            self.tz,
        ]
        .iter()
        .map(|&n| Value::int(n))
        .collect()
    }

    fn tzname_value(&self) -> Value {
        self.tzname
            .as_deref()
            .map_or_else(Value::none, Value::string)
    }

    fn gmtoff_value(&self) -> Value {
        self.gmtoff.map_or_else(Value::none, Value::int)
    }
}

/// The `str` check `_strptime._strptime` opens with.
fn str_argument(interp: &mut Interpreter, index: usize, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let class = interp.get_attr(value, "__class__")?;
    let class_repr = render_value_repr(interp, &class)?;
    Err(PyError::named(
        "TypeError",
        format!("strptime() argument {index} must be str, not {class_repr}"),
    ))
}

/// Bind `(data_string, format=DEFAULT_FMT)` like the `def`s of
/// `Lib/_strptime.py` (their `TypeError` wordings) and check both are `str`.
fn bind_data_and_format(
    interp: &mut Interpreter,
    qualname: &'static str,
    args: &[ExpandedCallArg],
) -> Result<(String, String)> {
    let sig = Sig {
        qualname,
        params: &["data_string", "format"],
        defaults: 1,
        kwonly: &[],
        var_kw: false,
    };
    let mut bound = bind(&sig, args)?;
    let data = bound.take_or_none(0);
    let format = bound.take_or(1, || Value::string(DEFAULT_FMT));
    let data = str_argument(interp, 0, &data)?;
    let format = str_argument(interp, 1, &format)?;
    Ok((data, format))
}

/// Port of `Lib/_strptime.py::_strptime` for the C locale.
fn strptime_core(interp: &mut Interpreter, data: &str, format: &str) -> Result<Parsed> {
    let zones = LocalZones::load(interp)?;
    let group_names = zones.groups();
    let pattern = match build_pattern(format, &group_names) {
        Ok(pattern) => pattern,
        Err(PatternError::BadDirective(directive)) => {
            return Err(value_error(format!(
                "'{directive}' is a bad directive in format '{format}'"
            )));
        }
        Err(PatternError::Stray) => {
            return Err(value_error(format!("stray % in format '{format}'")));
        }
    };
    let re_module = interp.load_module("re")?;
    let compile = interp.get_attr(&re_module, "compile")?;
    let regex = call_positional(interp, compile, &[Value::string(&pattern), Value::int(2)])?;
    let found = call_method(interp, &regex, "match", &[Value::string(data)])?;
    if found.is_none() {
        let data_repr = render_value_repr(interp, &Value::string(data))?;
        let format_repr = render_value_repr(interp, &Value::string(format))?;
        return Err(value_error(format!(
            "time data {data_repr} does not match format {format_repr}"
        )));
    }
    let end = call_method(interp, &found, "end", &[])?
        .as_int()
        .unwrap_or_default();
    let data_len = i64::try_from(data.chars().count()).unwrap_or(i64::MAX);
    if data_len != end {
        let skip = usize::try_from(end).unwrap_or(0);
        let remaining: String = data.chars().skip(skip).collect();
        return Err(value_error(format!(
            "unconverted data remains: {remaining}"
        )));
    }

    let groupdict = call_method(interp, &found, "groupdict", &[])?;
    let items_view = call_method(interp, &groupdict, "items", &[])?;
    let mut found_dict: Vec<(String, Option<String>)> = Vec::new();
    for item in interp.collect_iterable(&items_view)? {
        let pair = interp.collect_iterable(&item)?;
        if let [key, value] = pair.as_slice() {
            found_dict.push((
                key.as_str().unwrap_or_default().to_string(),
                value.as_str().map(str::to_string),
            ));
        }
    }
    let lookup = |key: &str| -> Option<&str> {
        found_dict
            .iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.as_deref())
    };

    let mut iso_year: Option<i64> = None;
    let mut year: Option<i64> = None;
    let (mut month, mut day) = (1i64, 1i64);
    let (mut hour, mut minute, mut second, mut fraction) = (0i64, 0i64, 0i64, 0i64);
    let mut tz = -1i64;
    let mut gmtoff: Option<i64> = None;
    let mut gmtoff_fraction = 0i64;
    let mut iso_week: Option<i64> = None;
    let mut week_of_year: Option<i64> = None;
    let mut week_of_year_start: Option<i64> = None;
    let mut weekday: Option<i64> = None;
    let mut julian: Option<i64> = None;

    let not_in_list = |text: &str| value_error(format!("{text:?} is not in list"));
    for (key, value) in &found_dict {
        let Some(text) = value.as_deref() else {
            continue;
        };
        match key.as_str() {
            "y" => {
                let y = py_int(interp, text)?;
                year = Some(if y <= 68 { y + 2000 } else { y + 1900 });
            }
            "Y" => year = Some(py_int(interp, text)?),
            "G" => iso_year = Some(py_int(interp, text)?),
            "m" => month = py_int(interp, text)?,
            "B" => {
                let lower = text.to_lowercase();
                let index = F_MONTH.iter().position(|m| *m == lower);
                month = index.ok_or_else(|| not_in_list(&lower))? as i64;
            }
            "b" => {
                let lower = text.to_lowercase();
                let index = A_MONTH.iter().position(|m| *m == lower);
                month = index.ok_or_else(|| not_in_list(&lower))? as i64;
            }
            "d" => day = py_int(interp, text)?,
            "H" => hour = py_int(interp, text)?,
            "I" => {
                hour = py_int(interp, text)?;
                let ampm = lookup("p").unwrap_or("").to_lowercase();
                if ampm.is_empty() || ampm == "am" {
                    if hour == 12 {
                        hour = 0;
                    }
                } else if ampm == "pm" && hour != 12 {
                    hour += 12;
                }
            }
            "M" => minute = py_int(interp, text)?,
            "S" => second = py_int(interp, text)?,
            "f" => {
                let padded = format!(
                    "{text}{}",
                    "0".repeat(6usize.saturating_sub(text.chars().count()))
                );
                fraction = py_int(interp, &padded)?;
            }
            "A" => {
                let lower = text.to_lowercase();
                let index = F_WEEKDAY.iter().position(|d| *d == lower);
                weekday = Some(index.ok_or_else(|| not_in_list(&lower))? as i64);
            }
            "a" => {
                let lower = text.to_lowercase();
                let index = A_WEEKDAY.iter().position(|d| *d == lower);
                weekday = Some(index.ok_or_else(|| not_in_list(&lower))? as i64);
            }
            "w" => {
                let w = py_int(interp, text)?;
                weekday = Some(if w == 0 { 6 } else { w - 1 });
            }
            "u" => weekday = Some(py_int(interp, text)? - 1),
            "j" => julian = Some(py_int(interp, text)?),
            "U" | "W" => {
                week_of_year = Some(py_int(interp, text)?);
                week_of_year_start = Some(if key == "U" { 6 } else { 0 });
            }
            "V" => iso_week = Some(py_int(interp, text)?),
            "z" => {
                if text == "Z" {
                    gmtoff = Some(0);
                    continue;
                }
                let mut z: Vec<char> = text.chars().collect();
                if z.get(3) == Some(&':') {
                    z.remove(3);
                    if z.len() > 5 {
                        if z[5] != ':' {
                            return Err(value_error(format!("Inconsistent use of : in {text}")));
                        }
                        z.remove(5);
                    }
                }
                let slice = |from: usize, to: usize| -> String {
                    z.iter().skip(from).take(to.saturating_sub(from)).collect()
                };
                let hours = py_int(interp, &slice(1, 3))?;
                let minutes = py_int(interp, &slice(3, 5))?;
                let seconds_text = slice(5, 7);
                let seconds = if seconds_text.is_empty() {
                    0
                } else {
                    py_int(interp, &seconds_text)?
                };
                let mut offset = hours * 3600 + minutes * 60 + seconds;
                let remainder: String = z.iter().skip(8).collect();
                let padded = format!(
                    "{remainder}{}",
                    "0".repeat(6usize.saturating_sub(remainder.chars().count()))
                );
                let mut offset_fraction = py_int(interp, &padded)?;
                if z.first() == Some(&'-') {
                    offset = -offset;
                    offset_fraction = -offset_fraction;
                }
                gmtoff = Some(offset);
                gmtoff_fraction = offset_fraction;
            }
            "Z" => {
                let found_zone = text.to_lowercase();
                for (value, names) in group_names.iter().enumerate() {
                    if names.contains(&found_zone) {
                        // A bad locale setup where both names are equal yet
                        // `time.daylight` is true is too ambiguous to tell.
                        if zones.names[0] == zones.names[1]
                            && zones.daylight
                            && found_zone != "utc"
                            && found_zone != "gmt"
                        {
                            break;
                        }
                        tz = value as i64;
                        break;
                    }
                }
            }
            _ => {}
        }
    }

    // Resolve the ISO-calendar ambiguities before filling defaults.
    if iso_year.is_some() {
        if julian.is_some() {
            return Err(value_error(
                "Day of the year directive '%j' is not compatible with ISO year directive '%G'. Use '%Y' instead.",
            ));
        } else if iso_week.is_none() || weekday.is_none() {
            return Err(value_error(
                "ISO year directive '%G' must be used with the ISO week directive '%V' and a weekday directive ('%A', '%a', '%w', or '%u').",
            ));
        }
    } else if iso_week.is_some() {
        if year.is_none() || weekday.is_none() {
            return Err(value_error(
                "ISO week directive '%V' must be used with the ISO year directive '%G' and a weekday directive ('%A', '%a', '%w', or '%u').",
            ));
        }
        return Err(value_error(
            "ISO week directive '%V' is incompatible with the year directive '%Y'. Use the ISO year '%G' instead.",
        ));
    }

    let mut leap_year_fix = false;
    let mut year = match year {
        Some(y) => y,
        None if month == 2 && day == 29 => {
            leap_year_fix = true;
            1904 // the first leap year of the 20th century
        }
        None => 1900,
    };

    if julian.is_none()
        && let Some(wd) = weekday
    {
        if let Some(week) = week_of_year {
            julian = Some(julian_from_week(
                year,
                week,
                wd,
                week_of_year_start == Some(0),
            )?);
        } else if let (Some(iy), Some(iw)) = (iso_year, iso_week) {
            (year, month, day) = date_from_isocalendar(iy, iw, wd + 1)?;
        }
        if let Some(j) = julian
            && j <= 0
        {
            year -= 1;
            julian = Some(j + if is_leap(year) { 366 } else { 365 });
        }
    }

    let julian = match julian {
        None => date_ordinal(year, month, day)? - date_ordinal(year, 1, 1)? + 1,
        Some(j) => {
            // Trust an explicit (or derived) day of the year.
            (year, month, day) = date_from_ordinal(j - 1 + date_ordinal(year, 1, 1)?)?;
            j
        }
    };
    let weekday = match weekday {
        Some(w) => w,
        None => ordinal_weekday(date_ordinal(year, month, day)?),
    };
    if leap_year_fix {
        // No year was supplied with Feb 29th: report 1900 so that Feb 29th
        // still sorts before March 1st.
        year = 1900;
    }

    Ok(Parsed {
        year,
        month,
        day,
        hour,
        minute,
        second,
        weekday,
        julian,
        tz,
        tzname: lookup("Z").map(str::to_string),
        gmtoff,
        fraction,
        gmtoff_fraction,
    })
}

pyrust_module! {
    constants {
        "__all__" => Value::list(Vec::new()),
        "IGNORECASE" => Value::int(2),
    }

    class LocaleTime {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.assign_attr(
                self_val.0.clone(),
                "lang",
                Value::tuple(vec![Value::none(), Value::none()]),
            )?;
            _interp.assign_attr(self_val.0.clone(), "a_weekday", str_list(A_WEEKDAY))?;
            _interp.assign_attr(self_val.0.clone(), "f_weekday", str_list(F_WEEKDAY))?;
            _interp.assign_attr(self_val.0.clone(), "a_month", str_list(A_MONTH))?;
            _interp.assign_attr(self_val.0.clone(), "f_month", str_list(F_MONTH))?;
            _interp.assign_attr(
                self_val.0.clone(),
                "am_pm",
                Value::list(vec![Value::string("am"), Value::string("pm")]),
            )?;
            _interp.assign_attr(self_val.0.clone(), "LC_date_time", Value::string("%a %b %d %H:%M:%S %Y"))?;
            _interp.assign_attr(self_val.0.clone(), "LC_date", Value::string("%m/%d/%y"))?;
            _interp.assign_attr(self_val.0.clone(), "LC_time", Value::string("%H:%M:%S"))?;
            let zones = LocalZones::load(_interp)?;
            let [no_saving, has_saving] = zones.groups();
            let to_frozenset = |interp: &mut Interpreter, names: Vec<String>| {
                let items = Value::list(names.iter().map(Value::string).collect());
                call_positional(interp, Value::builtin_function("frozenset"), &[items])
            };
            let tz_std = to_frozenset(_interp, no_saving)?;
            let tz_dst = to_frozenset(_interp, has_saving)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "timezone",
                Value::tuple(vec![tz_std, tz_dst]),
            )?;
            let tzname = Value::tuple(zones.names.iter().map(Value::string).collect());
            _interp.assign_attr(self_val.0.clone(), "tzname", tzname)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "daylight",
                Value::int(i64::from(zones.daylight)),
            )?;
            Ok(Value::none())
        }
    }

    class TimeRE("dict") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(PyValue(Value::none()))] locale_time: PyValue,
        ) -> Result<Value> {
            let lt = if locale_time.0.is_none() {
                let m = _interp.load_module("_strptime")?;
                let lt_cls = _interp.get_attr(&m, "LocaleTime")?;
                call_positional(_interp, lt_cls, &[])?
            } else {
                locale_time.0.clone()
            };
            _interp.assign_attr(self_val.0.clone(), "locale_time", lt)?;
            let mut entries = PyDict::default();
            for &(k, v) in &[
                ("d", r"(?P<d>3[0-1]|[1-2]\d|0[1-9]|[1-9]| [1-9])"),
                ("f", r"(?P<f>[0-9]{1,6})"),
                ("H", r"(?P<H>2[0-3]|[0-1]\d|\d)"),
                ("I", r"(?P<I>1[0-2]|0[1-9]|[1-9])"),
                ("G", r"(?P<G>\d\d\d\d)"),
                ("j", r"(?P<j>36[0-6]|3[0-5]\d|[1-2]\d\d|0[1-9]\d|00[1-9]|[1-9]\d|0[1-9]|[1-9])"),
                ("m", r"(?P<m>1[0-2]|0[1-9]|[1-9])"),
                ("M", r"(?P<M>[0-5]\d|\d)"),
                ("S", r"(?P<S>6[0-1]|[0-5]\d|\d)"),
                ("U", r"(?P<U>5[0-3]|[0-4]\d|\d)"),
                ("w", r"(?P<w>[0-6])"),
                ("u", r"(?P<u>[1-7])"),
                ("V", r"(?P<V>5[0-3]|0[1-9]|[1-4]\d|\d)"),
                ("y", r"(?P<y>\d\d)"),
                ("Y", r"(?P<Y>\d\d\d\d)"),
                ("z", r"(?P<z>[+-]\d\d:?[0-5]\d(:?[0-5]\d(\.\d{1,6})?)?|(?-i:Z))"),
                ("%", "%"),
            ] {
                entries.insert(PyKey::str_from(k), Value::string(v));
            }
            let update_fn = _interp.get_attr(self_val.0, "update")?;
            call_positional(_interp, update_fn, &[Value::dict(entries)])?;
            Ok(Value::none())
        }

        fn pattern(#[positional_only] self_val: PyValueRef<'_>, format: PyStr<'_>) -> Result<Value> {
            let fmt: &str = &format;
            let mut out = String::new();
            let mut chars = fmt.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '%'
                    && let Some(spec) = chars.next()
                {
                    let key = spec.to_string();
                    let get_fn = _interp.get_attr(self_val.0, "get")?;
                    let repl = call_positional(_interp, get_fn, &[Value::string(&key)])?;
                    if let Some(rs) = repl.as_str() {
                        out.push_str(rs);
                    } else {
                        out.push('%');
                        out.push(spec);
                    }
                } else {
                    out.push(c);
                }
            }
            Ok(Value::string(out))
        }

        fn compile(#[positional_only] self_val: PyValueRef<'_>, format: PyStr<'_>) -> Result<Value> {
            let pat_fn = _interp.get_attr(self_val.0, "pattern")?;
            let pat = call_positional(_interp, pat_fn, &[Value::string(&*format)])?;
            let re_mod = _interp.load_module("re")?;
            let compile_fn = _interp.get_attr(&re_mod, "compile")?;
            call_positional(_interp, compile_fn, &[pat, Value::int(2)])
        }
    }

    /// `_strptime._strptime(data_string, format)`: `((year, month, day, hour,
    /// minute, second, weekday, julian, tz, tzname, gmtoff), fraction,
    /// gmtoff_fraction)`.
    fn _strptime(args) -> Result<Value> {
        let (data, fmt) = bind_data_and_format(_interp, "_strptime", args)?;
        let parsed = strptime_core(_interp, &data, &fmt)?;
        let mut fields = parsed.time_fields();
        fields.push(parsed.tzname_value());
        fields.push(parsed.gmtoff_value());
        Ok(Value::tuple(vec![
            Value::tuple(fields),
            Value::int(parsed.fraction),
            Value::int(parsed.gmtoff_fraction),
        ]))
    }

    /// `_strptime._strptime_time(data_string, format)`: the parsed
    /// `time.struct_time`, including `tm_zone` / `tm_gmtoff`.
    fn _strptime_time(args) -> Result<Value> {
        let (data, fmt) = bind_data_and_format(_interp, "_strptime_time", args)?;
        let parsed = strptime_core(_interp, &data, &fmt)?;
        Ok(crate::builtin_modules::time::struct_time::make_with_extra(
            parsed.time_fields(),
            vec![parsed.tzname_value(), parsed.gmtoff_value()],
        ))
    }

    fn _strptime_datetime(
        cls: PyValueRef<'_>,
        data_string: PyStr<'_>,
        #[default(DEFAULT_FMT.into())] format: PyStr<'_>,
    ) -> Result<Value> {
        // `cls(*args)`, like `Lib/_strptime.py`.
        let parsed = strptime_core(_interp, &data_string, &format)?;
        let mut args: Vec<Value> = parsed.time_fields().into_iter().take(6).collect();
        args.push(Value::int(parsed.fraction));
        if let Some(gmtoff) = parsed.gmtoff {
            args.push(crate::builtin_modules::datetime::strptime_tzinfo(
                _interp,
                gmtoff,
                parsed.gmtoff_fraction,
                parsed.tzname.as_deref(),
            )?);
        }
        call_positional(_interp, cls.0.clone(), &args)
    }
}
