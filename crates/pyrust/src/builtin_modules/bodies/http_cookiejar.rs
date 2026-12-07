// `http.cookiejar` module — 100% native-Rust Python 3.12.3 implementation using
// PyRust's expanded macro toolkit (`pyrust_module!`, `exception`, `class`,
// `#[native_state]`, `post_load_init`).
//
// Provides `LoadError`, `Absent`, `Cookie`, `CookiePolicy`,
// `DefaultCookiePolicy`, `CookieJar`, `FileCookieJar`, `MozillaCookieJar`,
// `LWPCookieJar`, and all CPython 3.12.3 module-level helpers, constants,
// compiled regex patterns, and `CookieJar` class-level regex attributes.
//
// Reference: CPython 3.12.3 `Lib/http/cookiejar.py`

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::is_exception;
use crate::builtin_modules::operator::getitem_value;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBool, PyInt, PyPath, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, render_value_repr, value_class, values_are_identical,
};
use crate::value::{PyDict, PyKey, PyModule, Value, ValueKind};

// ── Constants matching CPython 3.12.3 `Lib/http/cookiejar.py` ────────────────

const HTTPONLY_ATTR: &str = "HTTPOnly";
const HTTPONLY_PREFIX: &str = "#HttpOnly_";
const DEFAULT_HTTP_PORT: &str = "80";
const MISSING_FILENAME_TEXT: &str =
    "a filename was not supplied (nor was the CookieJar instance initialised with one)";
const NETSCAPE_HEADER_TEXT: &str = "# Netscape HTTP Cookie File\n# http://curl.haxx.se/rfc/cookie_spec.html\n# This is a generated file!  Do not edit.\n\n";
const EPOCH_YEAR: i64 = 1970;
const MAXYEAR: i64 = 9999;

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTHS_LOWER: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const HTTP_PATH_SAFE: &str = "%/;:@&=+$,!~*'()";

const NETSCAPE_MAGIC_PAT: &str = "#( Netscape)? HTTP Cookie File";
const TIMEZONE_PAT: &str = r"^([-+])?(\d\d?):?(\d\d)?$";
const STRICT_DATE_PAT: &str =
    r"^[SMTWF][a-z][a-z], (\d\d) ([JFMASOND][a-z][a-z]) (\d\d\d\d) (\d\d):(\d\d):(\d\d) GMT$";
const WEEKDAY_PAT: &str = r"^(?:Sun|Mon|Tue|Wed|Thu|Fri|Sat)[a-z]*,?\s*";
const LOOSE_HTTP_DATE_PAT: &str = r"^
    (\d\d?)            # day
       (?:\s+|[-\/])
    (\w+)              # month
        (?:\s+|[-\/])
    (\d+)              # year
    (?:
          (?:\s+|:)    # separator before clock
       (\d\d?):(\d\d)  # hour:min
       (?::(\d\d))?    # optional seconds
    )?                 # optional clock
       \s*
    (?:
       ([-+]?\d{2,4}|(?![APap][Mm]\b)[A-Za-z]+) # timezone
       \s*
    )?
    (?:
       \(\w+\)         # ASCII representation of timezone in parens.
       \s*
    )?$";
const ISO_DATE_PAT_EXACT: &str = r#"^
    (\d{4})              # year
       [-\/]?
    (\d\d?)              # numerical month
       [-\/]?
    (\d\d?)              # day
   (?:
         (?:\s+|[-:Tt])  # separator before clock
      (\d\d?):?(\d\d)    # hour:min
      (?::?(\d\d(?:\.\d*)?))?  # optional seconds (and fractional)
   )?                    # optional clock
      \s*
   (?:
      ([-+]?\d\d?:?(:?\d\d)?
       |Z|z)             # timezone  (Z is "zero meridian", i.e. GMT)
      \s*
   )?$"#;

const HEADER_TOKEN_PAT: &str = r"^\s*([^=\s;,]+)";
const HEADER_QUOTED_VALUE_PAT: &str = r#"^\s*=\s*\"([^\"\\]*(?:\\.[^\"\\]*)*)\""#;
const HEADER_VALUE_PAT: &str = r"^\s*=\s*([^\s;,]*)";
const HEADER_ESCAPE_PAT: &str = r"\\(.)";
const HEADER_JOIN_ESCAPE_PAT: &str = r#"([\"\\])"#;
const IPV4_PAT: &str = r"\.\d+$";
const CUT_PORT_PAT: &str = r":\d+$";
const ESCAPED_CHAR_PAT: &str = r"%([0-9a-fA-F][0-9a-fA-F])";

const CJ_NON_WORD_PAT: &str = r"\W";
const CJ_QUOTE_PAT: &str = r#"([\"\\])"#;
const CJ_STRICT_DOMAIN_PAT: &str = r"\.?[^.]*";
const CJ_DOMAIN_PAT: &str = r"[^.]*";
const CJ_DOTS_PAT: &str = r"^\.+";
const CJ_MAGIC_PAT: &str = r"^\#LWP-Cookies-(\d+\.\d+)";

const SLD_2CHAR_TLDS: [&str; 21] = [
    "co", "ac", "com", "edu", "org", "net", "gov", "mil", "int", "aero", "biz", "cat", "coop",
    "info", "jobs", "mobi", "museum", "name", "pro", "travel", "eu",
];

// ── Per-interpreter `gil_local!` state ───────────────────────────────────────

struct State {
    module: Rc<RefCell<PyModule>>,
    deepvalues_iter_cls: Value,
    absent_cls: Value,
    word_only_re: Value,
    header_junk_re: Value,
    ws_re: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: stores the hidden `_DeepValuesIter` class, `Absent` sentinel class,
//     module handle, and internal pre-compiled regexes (`^\w+$`, `^[=\s;]*`,
//     `\s+`) as `!Send` `Value` handles.
// (b) Multi-interpreter / multi-threaded impact: `gil_local!` isolates each
//     interpreter so classes and compiled regexes never leak across interpreters.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow().as_ref().map(f).ok_or_else(|| {
            PyError::runtime("http.cookiejar: module state is not initialised".into())
        })
    })
}

fn mod_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let found = STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|s| s.module.borrow().attrs.get(name).cloned())
    });
    if let Some(v) = found {
        return Ok(v);
    }
    let m = interp.load_module("http.cookiejar")?;
    interp.get_attr(&m, name)
}

fn set_mod_attr(name: &str, val: Value) -> Result<()> {
    with_state(|s| {
        s.module.borrow_mut().insert_attr(name.to_string(), val);
    })
}

// ── Native iterator state for `deepvalues(mapping)` ──────────────────────────

#[derive(Default)]
struct DeepValuesIterState {
    /// Initial mapping to lazily expand on the first `__next__` call.
    initial: Option<Value>,
    /// DFS stack of iterators over snapped `list(mapping.values())`.
    stack: Vec<std::vec::IntoIter<Value>>,
    done: bool,
}

fn deepvalues_next(interp: &mut Interpreter, st: &mut DeepValuesIterState) -> Result<Value> {
    if st.done {
        return Err(PyError::named("StopIteration", ""));
    }
    if let Some(mapping) = st.initial.take() {
        let vals_view = call_method(interp, &mapping, "values", &[])?;
        let snapped = interp.collect_iterable(&vals_view)?;
        st.stack.push(snapped.into_iter());
    }
    while let Some(top) = st.stack.last_mut() {
        let Some(obj) = top.next() else {
            st.stack.pop();
            continue;
        };
        match interp.get_attr(&obj, "items") {
            Ok(_) => {
                let vals_view = call_method(interp, &obj, "values", &[])?;
                let snapped = interp.collect_iterable(&vals_view)?;
                st.stack.push(snapped.into_iter());
            }
            Err(err) if is_exception(interp, &err, "AttributeError") => {
                return Ok(obj);
            }
            Err(err) => {
                st.done = true;
                return Err(err);
            }
        }
    }
    st.done = true;
    Err(PyError::named("StopIteration", ""))
}

// ── Python interop & calendar helpers ────────────────────────────────────────

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded = Vec::with_capacity(pos.len() + kw.len());
    for value in pos {
        expanded.push(ExpandedCallArg {
            name: None,
            value: value.clone(),
        });
    }
    for (k, value) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: value.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(interp: &mut Interpreter, obj: &Value, name: &str, args: &[Value]) -> Result<Value> {
    let m = interp.get_attr(obj, name)?;
    call_pos(interp, m, args)
}

fn get_attr_truthy(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let v = interp.get_attr(obj, name)?;
    interp.truthy_value(&v)
}

fn value_as_f64(val: &Value) -> Option<f64> {
    match val.kind() {
        ValueKind::Float(f) => Some(f),
        ValueKind::Int(i) => Some(i as f64),
        ValueKind::Bool(b) => Some(if b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn is_str_instance(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    if val.as_str().is_some() {
        return Ok(true);
    }
    let res = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[val.clone(), Value::builtin_function("str")],
    )?;
    interp.truthy_value(&res)
}

fn compile_re(
    interp: &mut Interpreter,
    compile_fn: &Value,
    pattern: &str,
    flags: Option<&Value>,
) -> Result<Value> {
    match flags {
        Some(f) => call_pos(
            interp,
            compile_fn.clone(),
            &[Value::string(pattern), f.clone()],
        ),
        None => call_pos(interp, compile_fn.clone(), &[Value::string(pattern)]),
    }
}

fn now_unix_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Howard Hinnant's civil-from-days algorithm: days since 1970-01-01 -> (Y, M, D).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// Weekday index matching Python (`0 = Mon .. 6 = Sun`) from days since 1970-01-01 (Thu = 3).
fn weekday_from_days(days: i64) -> usize {
    (days + 3).rem_euclid(7) as usize
}

fn unix_to_ymdhms(ts: i64) -> (i64, u32, u32, u32, u32, u32, usize) {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400) as u32;
    let (y, m, d) = civil_from_days(days);
    let hh = secs / 3600;
    let mm = (secs % 3600) / 60;
    let ss = secs % 60;
    let wd = weekday_from_days(days);
    (y, m, d, hh, mm, ss, wd)
}

fn extract_timestamp(t: OptValueRef<'_>) -> Result<f64> {
    match t.as_value() {
        None => Ok(now_unix_secs()),
        Some(v) if v.is_none() => Ok(now_unix_secs()),
        Some(v) => value_as_f64(v)
            .ok_or_else(|| PyError::named("TypeError", "an integer or float is required")),
    }
}

fn format_time2isoz(ts: f64) -> String {
    let t = ts.floor() as i64;
    let (y, m, d, hh, mm, ss, _) = unix_to_ymdhms(t);
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}Z")
}

fn format_time2netscape(ts: f64) -> String {
    let t = ts.floor() as i64;
    let (y, m, d, hh, mm, ss, wd) = unix_to_ymdhms(t);
    let wdy = DAYS[wd];
    let mon = MONTHS[(m - 1) as usize];
    format!("{wdy}, {d:02}-{mon}-{y:04} {hh:02}:{mm:02}:{ss:02} GMT")
}

fn raise_load_error(interp: &mut Interpreter, msg: impl Into<String>) -> PyError {
    let msg = msg.into();
    match mod_attr(interp, "LoadError")
        .and_then(|cls| call_pos(interp, cls, &[Value::string(&msg)]))
    {
        Ok(exc) => PyError::raised(exc),
        Err(e) => e,
    }
}

fn debug_log(interp: &mut Interpreter, args: &[Value]) -> Result<Value> {
    let dbg = mod_attr(interp, "debug")?;
    if !interp.truthy_value(&dbg)? {
        return Ok(Value::none());
    }
    let mut logger = mod_attr(interp, "logger")?;
    if !interp.truthy_value(&logger)? {
        let logging = interp.load_module("logging")?;
        let get_logger = interp.get_attr(&logging, "getLogger")?;
        logger = call_pos(interp, get_logger, &[Value::string("http.cookiejar")])?;
        set_mod_attr("logger", logger.clone())?;
    }
    call_method(interp, &logger, "debug", args)
}

fn warn_unhandled_exception_impl(interp: &mut Interpreter) -> Result<Value> {
    let io_mod = interp.load_module("io")?;
    let warnings_mod = interp.load_module("warnings")?;
    let traceback_mod = interp.load_module("traceback")?;
    let string_io = interp.get_attr(&io_mod, "StringIO")?;
    let f = call_pos(interp, string_io, &[])?;
    let print_exc = interp.get_attr(&traceback_mod, "print_exc")?;
    call_pos(interp, print_exc, &[Value::none(), f.clone()])?;
    let msg_val = call_method(interp, &f, "getvalue", &[])?;
    let msg = msg_val.as_str().unwrap_or_default();
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    call_kw(
        interp,
        warn_fn,
        &[Value::string(format!("http.cookiejar bug!\n{msg}"))],
        &[("stacklevel", Value::int(2))],
    )?;
    Ok(Value::none())
}

// ── Date/time parsing helpers (exact CPython 3.12.3 parity) ──────────────────

fn timegm_impl(interp: &mut Interpreter, tt: &Value) -> Result<Value> {
    let items = interp.collect_iterable(tt)?;
    if items.len() < 6 {
        return Err(PyError::named(
            "ValueError",
            format!(
                "not enough values to unpack (expected 6, got {})",
                items.len()
            ),
        ));
    }
    let year = items[0]
        .as_int()
        .or_else(|| value_as_f64(&items[0]).map(|f| f as i64));
    let month = items[1]
        .as_int()
        .or_else(|| value_as_f64(&items[1]).map(|f| f as i64));
    let mday = items[2]
        .as_int()
        .or_else(|| value_as_f64(&items[2]).map(|f| f as i64));
    let hour = items[3]
        .as_int()
        .or_else(|| value_as_f64(&items[3]).map(|f| f as i64));
    let min = items[4]
        .as_int()
        .or_else(|| value_as_f64(&items[4]).map(|f| f as i64));
    let sec = value_as_f64(&items[5]);

    let epoch_year = mod_attr(interp, "EPOCH_YEAR")
        .ok()
        .and_then(|v| v.as_int())
        .unwrap_or(EPOCH_YEAR);

    if let (Some(y), Some(mo), Some(md), Some(hr), Some(mi), Some(se)) =
        (year, month, mday, hour, min, sec)
        && y >= epoch_year
        && (1..=12).contains(&mo)
        && (1..=31).contains(&md)
        && (0..=24).contains(&hr)
        && (0..=59).contains(&mi)
        && (0.0..=61.0).contains(&se)
    {
        let timegm_fn = mod_attr(interp, "timegm")?;
        return call_pos(interp, timegm_fn, std::slice::from_ref(tt));
    }
    Ok(Value::none())
}

fn offset_from_tz_string_impl(interp: &mut Interpreter, tz: &Value) -> Result<Value> {
    let utc_zones = mod_attr(interp, "UTC_ZONES")?;
    let in_utc = interp.eval_binary(tz.clone(), BinaryOp::In, utc_zones)?;
    if interp.truthy_value(&in_utc)? {
        return Ok(Value::int(0));
    }
    let tz_re = mod_attr(interp, "TIMEZONE_RE")?;
    let m = call_method(interp, &tz_re, "search", std::slice::from_ref(tz))?;
    if m.is_none() {
        return Ok(Value::none());
    }
    let g1 = call_method(interp, &m, "group", &[Value::int(1)])?;
    let g2 = call_method(interp, &m, "group", &[Value::int(2)])?;
    let g3 = call_method(interp, &m, "group", &[Value::int(3)])?;

    let g2_int = call_pos(interp, Value::builtin_function("int"), &[g2])?
        .as_int()
        .unwrap_or(0);
    let mut offset = 3600 * g2_int;
    if interp.truthy_value(&g3)? {
        let g3_int = call_pos(interp, Value::builtin_function("int"), &[g3])?
            .as_int()
            .unwrap_or(0);
        offset += 60 * g3_int;
    }
    if g1.as_str() == Some("-") {
        offset = -offset;
    }
    Ok(Value::int(offset))
}

#[allow(clippy::too_many_arguments)]
fn str2time_impl(
    interp: &mut Interpreter,
    day: &Value,
    mon: &Value,
    yr: &Value,
    hr: &Value,
    min: &Value,
    sec: &Value,
    tz: &Value,
) -> Result<Value> {
    let int_fn = Value::builtin_function("int");
    let yr_val = call_pos(interp, int_fn.clone(), std::slice::from_ref(yr))?;
    let mut yr_i = yr_val.as_int().unwrap_or(i64::MAX);
    if yr_i > MAXYEAR {
        return Ok(Value::none());
    }

    // Translate month name (or numeric month) to 1..=12.
    let mon_lower = call_method(interp, mon, "lower", &[])?;
    let mon_num: i64 = if let Some(ms) = mon_lower.as_str()
        && let Some(idx) = MONTHS_LOWER.iter().position(|&m| m == ms)
    {
        (idx as i64) + 1
    } else {
        match call_pos(interp, int_fn.clone(), std::slice::from_ref(mon)) {
            Ok(v) => {
                let imon = v.as_int().unwrap_or(0);
                if (1..=12).contains(&imon) {
                    imon
                } else {
                    return Ok(Value::none());
                }
            }
            Err(err) if is_exception(interp, &err, "ValueError") => return Ok(Value::none()),
            Err(err) => return Err(err),
        }
    };

    let zero = Value::int(0);
    let hr_v = if hr.is_none() { &zero } else { hr };
    let min_v = if min.is_none() { &zero } else { min };
    let sec_v = if sec.is_none() { &zero } else { sec };

    let day_i = call_pos(interp, int_fn.clone(), std::slice::from_ref(day))?;
    let hr_i = call_pos(interp, int_fn.clone(), std::slice::from_ref(hr_v))?;
    let min_i = call_pos(interp, int_fn.clone(), std::slice::from_ref(min_v))?;
    let sec_i = call_pos(interp, int_fn, std::slice::from_ref(sec_v))?;

    if yr_i < 1000 {
        let time_mod = interp.load_module("time")?;
        let now_val = call_method(interp, &time_mod, "time", &[])?;
        let local = call_method(interp, &time_mod, "localtime", &[now_val])?;
        let cur_yr_val = getitem_value(interp, local, Value::int(0))?;
        let cur_yr = cur_yr_val.as_int().unwrap_or(2000);
        let mut m = cur_yr % 100;
        let tmp = yr_i;
        yr_i = yr_i + cur_yr - m;
        m -= tmp;
        if m.abs() > 50 {
            if m > 0 {
                yr_i += 100;
            } else {
                yr_i -= 100;
            }
        }
    }

    let tt = Value::tuple(vec![
        Value::int(yr_i),
        Value::int(mon_num),
        day_i,
        hr_i,
        min_i,
        sec_i,
        tz.clone(),
    ]);
    let t = timegm_impl(interp, &tt)?;
    if t.is_none() {
        return Ok(Value::none());
    }

    let tz_str = if tz.is_none() {
        Value::string("UTC")
    } else {
        call_method(interp, tz, "upper", &[])?
    };
    let offset = offset_from_tz_string_impl(interp, &tz_str)?;
    if offset.is_none() {
        return Ok(Value::none());
    }
    interp.eval_binary(t, BinaryOp::Sub, offset)
}

fn http2time_impl(interp: &mut Interpreter, text: &Value) -> Result<Value> {
    let strict_re = mod_attr(interp, "STRICT_DATE_RE")?;
    let m = call_method(interp, &strict_re, "search", std::slice::from_ref(text))?;
    if !m.is_none() {
        let groups_val = call_method(interp, &m, "groups", &[])?;
        let g = interp.collect_iterable(&groups_val)?;
        if g.len() == 6 {
            let mon_low = call_method(interp, &g[1], "lower", &[])?;
            let months_lower = mod_attr(interp, "MONTHS_LOWER")?;
            let mon_idx = call_method(interp, &months_lower, "index", &[mon_low])?
                .as_int()
                .unwrap_or(0);
            let int_fn = Value::builtin_function("int");
            let float_fn = Value::builtin_function("float");
            let tt = Value::tuple(vec![
                call_pos(interp, int_fn.clone(), std::slice::from_ref(&g[2]))?,
                Value::int(mon_idx + 1),
                call_pos(interp, int_fn.clone(), std::slice::from_ref(&g[0]))?,
                call_pos(interp, int_fn.clone(), std::slice::from_ref(&g[3]))?,
                call_pos(interp, int_fn, std::slice::from_ref(&g[4]))?,
                call_pos(interp, float_fn, std::slice::from_ref(&g[5]))?,
            ]);
            return timegm_impl(interp, &tt);
        }
    }

    let stripped = call_method(interp, text, "lstrip", &[])?;
    let weekday_re = mod_attr(interp, "WEEKDAY_RE")?;
    let cleaned = call_method(
        interp,
        &weekday_re,
        "sub",
        &[Value::string(""), stripped, Value::int(1)],
    )?;
    let loose_re = mod_attr(interp, "LOOSE_HTTP_DATE_RE")?;
    let m = call_method(interp, &loose_re, "search", &[cleaned])?;
    if m.is_none() {
        return Ok(Value::none());
    }
    let groups_val = call_method(interp, &m, "groups", &[])?;
    let g = interp.collect_iterable(&groups_val)?;
    if g.len() < 7 {
        return Ok(Value::none());
    }
    str2time_impl(interp, &g[0], &g[1], &g[2], &g[3], &g[4], &g[5], &g[6])
}

fn iso2time_impl(interp: &mut Interpreter, text: &Value) -> Result<Value> {
    let stripped = call_method(interp, text, "lstrip", &[])?;
    let iso_re = mod_attr(interp, "ISO_DATE_RE")?;
    let m = call_method(interp, &iso_re, "search", &[stripped])?;
    if m.is_none() {
        return Ok(Value::none());
    }
    let groups_val = call_method(interp, &m, "groups", &[])?;
    let g = interp.collect_iterable(&groups_val)?;
    if g.len() < 7 {
        return Ok(Value::none());
    }
    // groups: (yr, mon, day, hr, min, sec, tz, _)
    str2time_impl(interp, &g[2], &g[1], &g[0], &g[3], &g[4], &g[5], &g[6])
}

// ── Header parsing & joining helpers ─────────────────────────────────────────

fn unmatched_impl(interp: &mut Interpreter, match_obj: &Value) -> Result<Value> {
    let span = call_method(interp, match_obj, "span", &[Value::int(0)])?;
    let bounds = interp.collect_iterable(&span)?;
    let start = bounds.first().and_then(Value::as_int).unwrap_or(0) as usize;
    let end = bounds.get(1).and_then(Value::as_int).unwrap_or(0) as usize;
    let string_val = interp.get_attr(match_obj, "string")?;
    let s = string_val
        .as_str()
        .ok_or_else(|| PyError::named("TypeError", "match.string must be a str"))?;
    let mut out = String::with_capacity(s.len());
    for (idx, ch) in s.chars().enumerate() {
        if idx < start || idx >= end {
            out.push(ch);
        }
    }
    Ok(Value::string(out))
}

fn split_header_words_impl(interp: &mut Interpreter, header_values: &Value) -> Result<Value> {
    if is_str_instance(interp, header_values)? {
        return Err(PyError::named("AssertionError", ""));
    }
    let token_re = mod_attr(interp, "HEADER_TOKEN_RE")?;
    let quoted_re = mod_attr(interp, "HEADER_QUOTED_VALUE_RE")?;
    let value_re = mod_attr(interp, "HEADER_VALUE_RE")?;
    let escape_re = mod_attr(interp, "HEADER_ESCAPE_RE")?;
    let junk_re = with_state(|s| s.header_junk_re.clone())?;

    let mut result: Vec<Value> = Vec::new();
    for orig_text in interp.collect_iterable(header_values)? {
        let mut text = orig_text.clone();
        let mut pairs: Vec<Value> = Vec::new();
        while interp.truthy_value(&text)? {
            let m = call_method(interp, &token_re, "search", std::slice::from_ref(&text))?;
            if !m.is_none() {
                text = unmatched_impl(interp, &m)?;
                let name = call_method(interp, &m, "group", &[Value::int(1)])?;
                let mq = call_method(interp, &quoted_re, "search", std::slice::from_ref(&text))?;
                let value = if !mq.is_none() {
                    text = unmatched_impl(interp, &mq)?;
                    let raw = call_method(interp, &mq, "group", &[Value::int(1)])?;
                    call_method(interp, &escape_re, "sub", &[Value::string(r"\1"), raw])?
                } else {
                    let mv = call_method(interp, &value_re, "search", std::slice::from_ref(&text))?;
                    if !mv.is_none() {
                        text = unmatched_impl(interp, &mv)?;
                        let raw = call_method(interp, &mv, "group", &[Value::int(1)])?;
                        call_method(interp, &raw, "rstrip", &[])?
                    } else {
                        Value::none()
                    }
                };
                pairs.push(Value::tuple(vec![name, value]));
            } else {
                let lstripped = call_method(interp, &text, "lstrip", &[])?;
                if lstripped.as_str().is_some_and(|s| s.starts_with(',')) {
                    let rest = &lstripped.as_str().unwrap()[1..];
                    text = Value::string(rest);
                    if !pairs.is_empty() {
                        result.push(Value::list(std::mem::take(&mut pairs)));
                    }
                } else {
                    let subn_res =
                        call_method(interp, &junk_re, "subn", &[Value::string(""), text.clone()])?;
                    let parts = interp.collect_iterable(&subn_res)?;
                    let non_junk = parts.first().cloned().unwrap_or_else(|| Value::string(""));
                    let nr_junk = parts.get(1).and_then(Value::as_int).unwrap_or(0);
                    if nr_junk <= 0 {
                        let o = orig_text.as_str().unwrap_or_default();
                        let t = text.as_str().unwrap_or_default();
                        return Err(PyError::named(
                            "AssertionError",
                            format!("split_header_words bug: '{o}', '{t}'"),
                        ));
                    }
                    text = non_junk;
                }
            }
        }
        if !pairs.is_empty() {
            result.push(Value::list(pairs));
        }
    }
    Ok(Value::list(result))
}

fn join_header_words_impl(interp: &mut Interpreter, lists: &Value) -> Result<Value> {
    let join_escape_re = mod_attr(interp, "HEADER_JOIN_ESCAPE_RE")?;
    let word_only_re = with_state(|s| s.word_only_re.clone())?;

    let mut headers: Vec<String> = Vec::new();
    for pairs in interp.collect_iterable(lists)? {
        let mut attr: Vec<String> = Vec::new();
        for pair in interp.collect_iterable(&pairs)? {
            let items = interp.collect_iterable(&pair)?;
            if items.len() != 2 {
                return Err(PyError::named(
                    "ValueError",
                    format!("expected 2 values to unpack, got {}", items.len()),
                ));
            }
            let k_val = &items[0];
            let v_val = &items[1];
            let k_str = k_val.as_str().map(str::to_string).unwrap_or_else(|| {
                call_pos(
                    interp,
                    Value::builtin_function("str"),
                    std::slice::from_ref(k_val),
                )
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default()
            });
            if !v_val.is_none() {
                let m = call_method(interp, &word_only_re, "search", std::slice::from_ref(v_val))?;
                let v_formatted = if m.is_none() {
                    let escaped = call_method(
                        interp,
                        &join_escape_re,
                        "sub",
                        &[Value::string(r"\\\1"), v_val.clone()],
                    )?;
                    let es = escaped.as_str().unwrap_or_default();
                    format!("\"{es}\"")
                } else {
                    v_val.as_str().unwrap_or_default().to_string()
                };
                attr.push(format!("{k_str}={v_formatted}"));
            } else {
                attr.push(k_str);
            }
        }
        if !attr.is_empty() {
            headers.push(attr.join("; "));
        }
    }
    Ok(Value::string(headers.join(", ")))
}

fn strip_quotes_str(text: &str) -> String {
    let text = text.strip_prefix('"').unwrap_or(text);
    let text = text.strip_suffix('"').unwrap_or(text);
    text.to_string()
}

fn parse_ns_headers_impl(interp: &mut Interpreter, ns_headers: &Value) -> Result<Value> {
    const KNOWN_ATTRS: [&str; 7] = [
        "expires", "domain", "path", "secure", "version", "port", "max-age",
    ];
    let mut result: Vec<Value> = Vec::new();
    for ns_header_val in interp.collect_iterable(ns_headers)? {
        let ns_header = ns_header_val
            .as_str()
            .ok_or_else(|| PyError::named("TypeError", "header must be a str"))?;
        let mut pairs: Vec<Value> = Vec::new();
        let mut version_set = false;
        for (ii, raw_param) in ns_header.split(';').enumerate() {
            let param_val = call_method(interp, &Value::string(raw_param), "strip", &[])?;
            let param = param_val.as_str().unwrap_or_default();
            let (raw_key, has_sep, raw_val) = match param.split_once('=') {
                Some((k, v)) => (k, true, v),
                None => (param, false, ""),
            };
            let key_val = call_method(interp, &Value::string(raw_key), "strip", &[])?;
            let mut key = key_val.as_str().unwrap_or_default().to_string();
            if key.is_empty() {
                if ii == 0 {
                    break;
                } else {
                    continue;
                }
            }
            let mut val: Value = if has_sep {
                call_method(interp, &Value::string(raw_val), "strip", &[])?
            } else {
                Value::none()
            };
            if ii != 0 {
                let lc = key.to_lowercase();
                if KNOWN_ATTRS.contains(&lc.as_str()) {
                    key = lc;
                }
                if key == "version" {
                    if let Some(vs) = val.as_str() {
                        val = Value::string(strip_quotes_str(vs));
                    }
                    version_set = true;
                } else if key == "expires"
                    && let Some(vs) = val.as_str()
                {
                    let unquoted = Value::string(strip_quotes_str(vs));
                    val = http2time_impl(interp, &unquoted)?;
                }
            }
            pairs.push(Value::tuple(vec![Value::string(key), val]));
        }
        if !pairs.is_empty() {
            if !version_set {
                pairs.push(Value::tuple(vec![
                    Value::string("version"),
                    Value::string("0"),
                ]));
            }
            result.push(Value::list(pairs));
        }
    }
    Ok(Value::list(result))
}

// ── Domain, host, path, port, and URL helpers (exact CPython 3.12.3 parity) ──

fn ipv4_re_search(interp: &mut Interpreter, text: &str) -> Result<bool> {
    let ipv4_re = mod_attr(interp, "IPV4_RE")?;
    let m = call_method(interp, &ipv4_re, "search", &[Value::string(text)])?;
    Ok(!m.is_none())
}

fn is_hdn_impl(interp: &mut Interpreter, text: &str) -> Result<bool> {
    if ipv4_re_search(interp, text)? {
        return Ok(false);
    }
    if text.is_empty() {
        return Ok(false);
    }
    if text.starts_with('.') || text.ends_with('.') {
        return Ok(false);
    }
    Ok(true)
}

fn liberal_is_hdn_impl(interp: &mut Interpreter, text: &str) -> Result<bool> {
    Ok(!ipv4_re_search(interp, text)?)
}

fn domain_match_impl(interp: &mut Interpreter, a: &str, b: &str) -> Result<bool> {
    let a = a.to_lowercase();
    let b = b.to_lowercase();
    if a == b {
        return Ok(true);
    }
    if !is_hdn_impl(interp, &a)? {
        return Ok(false);
    }
    let Some(i) = a.rfind(&b) else {
        return Ok(false);
    };
    if i == 0 {
        return Ok(false);
    }
    if !b.starts_with('.') {
        return Ok(false);
    }
    if !is_hdn_impl(interp, &b[1..])? {
        return Ok(false);
    }
    Ok(true)
}

fn user_domain_match_impl(interp: &mut Interpreter, a: &str, b: &str) -> Result<bool> {
    let a = a.to_lowercase();
    let b = b.to_lowercase();
    if !(liberal_is_hdn_impl(interp, &a)? && liberal_is_hdn_impl(interp, &b)?) {
        return Ok(a == b);
    }
    let initial_dot = b.starts_with('.');
    if initial_dot && a.ends_with(&b) {
        return Ok(true);
    }
    if !initial_dot && a == b {
        return Ok(true);
    }
    Ok(false)
}

fn reach_impl(interp: &mut Interpreter, h: &str) -> Result<String> {
    if let Some(i) = h.find('.') {
        let b = &h[i + 1..];
        if is_hdn_impl(interp, h)? && (b.contains('.') || b == "local") {
            return Ok(format!(".{b}"));
        }
    }
    Ok(h.to_string())
}

fn request_host_impl(interp: &mut Interpreter, request: &Value) -> Result<String> {
    let url = call_method(interp, request, "get_full_url", &[])?;
    let urllib_parse = interp.load_module("urllib.parse")?;
    let parsed = call_method(interp, &urllib_parse, "urlparse", &[url])?;
    let mut host = getitem_value(interp, parsed, Value::int(1))?;
    if host.as_str() == Some("") {
        host = call_method(
            interp,
            request,
            "get_header",
            &[Value::string("Host"), Value::string("")],
        )?;
    }
    let cut_re = mod_attr(interp, "cut_port_re")?;
    let cut = call_method(
        interp,
        &cut_re,
        "sub",
        &[Value::string(""), host, Value::int(1)],
    )?;
    let low = call_method(interp, &cut, "lower", &[])?;
    Ok(low.as_str().unwrap_or_default().to_string())
}

fn eff_request_host_impl(interp: &mut Interpreter, request: &Value) -> Result<(String, String)> {
    let req_host = request_host_impl(interp, request)?;
    let erhn = if !req_host.contains('.') {
        format!("{req_host}.local")
    } else {
        req_host.clone()
    };
    Ok((req_host, erhn))
}

fn uppercase_escaped_char_impl(interp: &mut Interpreter, match_obj: &Value) -> Result<Value> {
    let g1 = call_method(interp, match_obj, "group", &[Value::int(1)])?;
    let up = call_method(interp, &g1, "upper", &[])?;
    let s = up.as_str().unwrap_or_default();
    Ok(Value::string(format!("%{s}")))
}

fn escape_path_impl(interp: &mut Interpreter, path: &Value) -> Result<Value> {
    let urllib_parse = interp.load_module("urllib.parse")?;
    let safe = mod_attr(interp, "HTTP_PATH_SAFE")?;
    let quoted = call_method(interp, &urllib_parse, "quote", &[path.clone(), safe])?;
    let escaped_re = mod_attr(interp, "ESCAPED_CHAR_RE")?;
    let upper_fn = mod_attr(interp, "uppercase_escaped_char")?;
    call_method(interp, &escaped_re, "sub", &[upper_fn, quoted])
}

fn request_path_impl(interp: &mut Interpreter, request: &Value) -> Result<String> {
    let url = call_method(interp, request, "get_full_url", &[])?;
    let urllib_parse = interp.load_module("urllib.parse")?;
    let parts = call_method(interp, &urllib_parse, "urlsplit", &[url])?;
    let raw_path = interp.get_attr(&parts, "path")?;
    let escaped = escape_path_impl(interp, &raw_path)?;
    let path = escaped.as_str().unwrap_or_default();
    if !path.starts_with('/') {
        Ok(format!("/{path}"))
    } else {
        Ok(path.to_string())
    }
}

fn request_port_impl(interp: &mut Interpreter, request: &Value) -> Result<Value> {
    let host_val = interp.get_attr(request, "host")?;
    let host = host_val.as_str().unwrap_or_default();
    if let Some(i) = host.find(':') {
        let port = &host[i + 1..];
        let port_val = Value::string(port);
        match call_pos(
            interp,
            Value::builtin_function("int"),
            std::slice::from_ref(&port_val),
        ) {
            Ok(_) => Ok(port_val),
            Err(err) if is_exception(interp, &err, "ValueError") => {
                let _ = debug_log(interp, &[Value::string("nonnumeric port: '%s'"), port_val]);
                Ok(Value::none())
            }
            Err(err) => Err(err),
        }
    } else {
        mod_attr(interp, "DEFAULT_HTTP_PORT")
    }
}

fn is_third_party_impl(interp: &mut Interpreter, request: &Value) -> Result<bool> {
    let req_host = request_host_impl(interp, request)?;
    let origin_val = interp.get_attr(request, "origin_req_host")?;
    let origin = origin_val.as_str().unwrap_or_default();
    let r = reach_impl(interp, origin)?;
    Ok(!domain_match_impl(interp, &req_host, &r)?)
}

fn request_scheme_str(interp: &mut Interpreter, request: &Value) -> Result<String> {
    let t = interp.get_attr(request, "type")?;
    Ok(t.as_str().unwrap_or_default().to_string())
}

// ── LWP serialization helper (exact CPython 3.12.3 parity) ───────────────────

fn lwp_cookie_str_impl(interp: &mut Interpreter, cookie: &Value) -> Result<Value> {
    let name = interp.get_attr(cookie, "name")?;
    let value = interp.get_attr(cookie, "value")?;
    let path = interp.get_attr(cookie, "path")?;
    let domain = interp.get_attr(cookie, "domain")?;
    let port = interp.get_attr(cookie, "port")?;
    let path_spec = get_attr_truthy(interp, cookie, "path_specified")?;
    let port_spec = get_attr_truthy(interp, cookie, "port_specified")?;
    let domain_dot = get_attr_truthy(interp, cookie, "domain_initial_dot")?;
    let secure = get_attr_truthy(interp, cookie, "secure")?;
    let expires = interp.get_attr(cookie, "expires")?;
    let discard = get_attr_truthy(interp, cookie, "discard")?;
    let comment = interp.get_attr(cookie, "comment")?;
    let comment_url = interp.get_attr(cookie, "comment_url")?;
    let version = interp.get_attr(cookie, "version")?;

    let mut h: Vec<Value> = vec![
        Value::tuple(vec![name, value]),
        Value::tuple(vec![Value::string("path"), path]),
        Value::tuple(vec![Value::string("domain"), domain]),
    ];
    if !port.is_none() {
        h.push(Value::tuple(vec![Value::string("port"), port]));
    }
    if path_spec {
        h.push(Value::tuple(vec![
            Value::string("path_spec"),
            Value::none(),
        ]));
    }
    if port_spec {
        h.push(Value::tuple(vec![
            Value::string("port_spec"),
            Value::none(),
        ]));
    }
    if domain_dot {
        h.push(Value::tuple(vec![
            Value::string("domain_dot"),
            Value::none(),
        ]));
    }
    if secure {
        h.push(Value::tuple(vec![Value::string("secure"), Value::none()]));
    }
    if interp.truthy_value(&expires)? {
        let exp_f = call_pos(interp, Value::builtin_function("float"), &[expires])?;
        let exp_ts = value_as_f64(&exp_f).unwrap_or(0.0);
        h.push(Value::tuple(vec![
            Value::string("expires"),
            Value::string(format_time2isoz(exp_ts)),
        ]));
    }
    if discard {
        h.push(Value::tuple(vec![Value::string("discard"), Value::none()]));
    }
    if interp.truthy_value(&comment)? {
        h.push(Value::tuple(vec![Value::string("comment"), comment]));
    }
    if interp.truthy_value(&comment_url)? {
        h.push(Value::tuple(vec![Value::string("commenturl"), comment_url]));
    }

    let rest = interp.get_attr(cookie, "_rest")?;
    let keys_view = call_method(interp, &rest, "keys", &[])?;
    let sorted_keys = call_pos(interp, Value::builtin_function("sorted"), &[keys_view])?;
    let str_fn = Value::builtin_function("str");
    for k in interp.collect_iterable(&sorted_keys)? {
        let v = getitem_value(interp, rest.clone(), k.clone())?;
        let vs = call_pos(interp, str_fn.clone(), &[v])?;
        h.push(Value::tuple(vec![k, vs]));
    }

    let ver_str = call_pos(interp, str_fn, &[version])?;
    h.push(Value::tuple(vec![Value::string("version"), ver_str]));

    let outer = Value::list(vec![Value::list(h)]);
    join_header_words_impl(interp, &outer)
}

// ── CookieJar internal helpers ───────────────────────────────────────────────

fn make_deepvalues_iter(interp: &mut Interpreter, mapping: Value) -> Result<Value> {
    let cls = with_state(|s| s.deepvalues_iter_cls.clone())?;
    call_pos(interp, cls, &[mapping])
}

#[allow(clippy::too_many_arguments)]
fn construct_cookie(
    interp: &mut Interpreter,
    version: Value,
    name: Value,
    value: Value,
    port: Value,
    port_specified: bool,
    domain: Value,
    domain_specified: bool,
    domain_initial_dot: bool,
    path: Value,
    path_specified: bool,
    secure: bool,
    expires: Value,
    discard: bool,
    comment: Value,
    comment_url: Value,
    rest: Value,
) -> Result<Value> {
    let cookie_cls = mod_attr(interp, "Cookie")?;
    call_pos(
        interp,
        cookie_cls,
        &[
            version,
            name,
            value,
            port,
            Value::bool_(port_specified),
            domain,
            Value::bool_(domain_specified),
            Value::bool_(domain_initial_dot),
            path,
            Value::bool_(path_specified),
            Value::bool_(secure),
            expires,
            Value::bool_(discard),
            comment,
            comment_url,
            rest,
        ],
    )
}

fn snapshot_cookies_dict(cookies_val: &Value) -> Value {
    let mut top = PyDict::default();
    if let Some(dom_map) = cookies_val.as_dict() {
        for (dk, dv) in dom_map.iter() {
            let mut pdict = PyDict::default();
            if let Some(pm) = dv.as_dict() {
                for (pk, pv) in pm.iter() {
                    let mut ndict = PyDict::default();
                    if let Some(nm) = pv.as_dict() {
                        for (nk, nv) in nm.iter() {
                            ndict.insert(nk.clone(), nv.clone());
                        }
                    }
                    pdict.insert(pk.clone(), Value::dict(ndict));
                }
            }
            top.insert(dk.clone(), Value::dict(pdict));
        }
    }
    Value::dict(top)
}

fn resolve_jar_filename(
    interp: &mut Interpreter,
    jar: &Value,
    filename: OptValueRef<'_>,
) -> Result<String> {
    let chosen = match filename.as_value() {
        Some(v) if !v.is_none() => v.clone(),
        _ => interp.get_attr(jar, "filename")?,
    };
    if chosen.is_none() {
        return Err(PyError::named("ValueError", MISSING_FILENAME_TEXT));
    }
    let os_mod = interp.load_module("os")?;
    let fspath = call_method(interp, &os_mod, "fspath", &[chosen])?;
    if let Some(s) = fspath.as_str() {
        return Ok(s.to_string());
    }
    Err(PyError::named(
        "TypeError",
        "filename must be a string or PathLike object",
    ))
}

fn should_skip_cookie(
    interp: &mut Interpreter,
    cookie: &Value,
    ignore_discard: bool,
    ignore_expires: bool,
    now: f64,
) -> Result<bool> {
    if !ignore_discard && get_attr_truthy(interp, cookie, "discard")? {
        return Ok(true);
    }
    if !ignore_expires {
        let expired = call_method(interp, cookie, "is_expired", &[Value::float(now)])?;
        if interp.truthy_value(&expired)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_all_text_from_file(interp: &mut Interpreter, f: &Value) -> Result<String> {
    let data = call_method(interp, f, "read", &[])?;
    if let Some(s) = data.as_str() {
        return Ok(s.to_string());
    }
    if let ValueKind::Bytes(b) = data.kind() {
        return Ok(String::from_utf8_lossy(b).into_owned());
    }
    Err(PyError::named(
        "TypeError",
        "file read() did not return str",
    ))
}

fn with_cookies_lock<F>(interp: &mut Interpreter, jar: &Value, body: F) -> Result<Value>
where
    F: FnOnce(&mut Interpreter) -> Result<Value>,
{
    let lock = interp.get_attr(jar, "_cookies_lock")?;
    call_method(interp, &lock, "acquire", &[])?;
    let res = body(interp);
    let _ = call_method(interp, &lock, "release", &[]);
    res
}

fn get_now_attr(interp: &mut Interpreter, jar: &Value) -> f64 {
    interp
        .get_attr(jar, "_now")
        .ok()
        .and_then(|v| value_as_f64(&v))
        .unwrap_or_else(|| now_unix_secs().floor())
}

// ── Post-load module initialization ──────────────────────────────────────────

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Imports matching CPython 3.12.3 `Lib/http/cookiejar.py`
    let os_mod = interp.load_module("os")?;
    let copy_mod = interp.load_module("copy")?;
    let datetime_mod = interp.load_module("datetime")?;
    let re_mod = interp.load_module("re")?;
    let time_mod = interp.load_module("time")?;
    let _urllib_parse = interp.load_module("urllib.parse")?;
    let _urllib_request = interp.load_module("urllib.request")?;
    let urllib_mod = interp.load_module("urllib")?;
    let threading_mod = interp.load_module("threading")?;
    let http_client = interp.load_module("http.client")?;
    let http_mod = interp.load_module("http")?;
    let calendar_mod = interp.load_module("calendar")?;
    let timegm_fn = interp.get_attr(&calendar_mod, "timegm")?;

    let http_port = interp.get_attr(&http_client, "HTTP_PORT")?;
    let default_http_port = call_pos(interp, Value::builtin_function("str"), &[http_port])?;

    let compile_fn = interp.get_attr(&re_mod, "compile")?;
    let re_ascii = interp.get_attr(&re_mod, "ASCII")?;
    let re_i = interp.get_attr(&re_mod, "I")?;
    let re_x = interp.get_attr(&re_mod, "X")?;
    let re_i_ascii = interp.eval_binary(re_i, BinaryOp::BitOr, re_ascii.clone())?;
    let re_x_ascii = interp.eval_binary(re_x, BinaryOp::BitOr, re_ascii.clone())?;

    // Module-level compiled regexes
    let netscape_magic_rgx = compile_re(interp, &compile_fn, NETSCAPE_MAGIC_PAT, None)?;
    let timezone_re = compile_re(interp, &compile_fn, TIMEZONE_PAT, Some(&re_ascii))?;
    let strict_date_re = compile_re(interp, &compile_fn, STRICT_DATE_PAT, Some(&re_ascii))?;
    let weekday_re = compile_re(interp, &compile_fn, WEEKDAY_PAT, Some(&re_i_ascii))?;
    let loose_http_date_re =
        compile_re(interp, &compile_fn, LOOSE_HTTP_DATE_PAT, Some(&re_x_ascii))?;
    let iso_date_re = compile_re(interp, &compile_fn, ISO_DATE_PAT_EXACT, Some(&re_x_ascii))?;
    let header_token_re = compile_re(interp, &compile_fn, HEADER_TOKEN_PAT, None)?;
    let header_quoted_value_re = compile_re(interp, &compile_fn, HEADER_QUOTED_VALUE_PAT, None)?;
    let header_value_re = compile_re(interp, &compile_fn, HEADER_VALUE_PAT, None)?;
    let header_escape_re = compile_re(interp, &compile_fn, HEADER_ESCAPE_PAT, None)?;
    let header_join_escape_re = compile_re(interp, &compile_fn, HEADER_JOIN_ESCAPE_PAT, None)?;
    let ipv4_re = compile_re(interp, &compile_fn, IPV4_PAT, Some(&re_ascii))?;
    let cut_port_re = compile_re(interp, &compile_fn, CUT_PORT_PAT, Some(&re_ascii))?;
    let escaped_char_re = compile_re(interp, &compile_fn, ESCAPED_CHAR_PAT, None)?;

    // Internal helper regexes (not exposed on module)
    let word_only_re = compile_re(interp, &compile_fn, r"^\w+$", None)?;
    let header_junk_re = compile_re(interp, &compile_fn, r"^[=\s;]*", None)?;
    let ws_re = compile_re(interp, &compile_fn, r"\s+", None)?;

    // CookieJar class-level regex attributes
    let cj_cls = module.borrow().attrs.get("CookieJar").cloned();
    if let Some(cj_cls) = cj_cls {
        for (attr, pat, flags) in [
            ("non_word_re", CJ_NON_WORD_PAT, None),
            ("quote_re", CJ_QUOTE_PAT, None),
            ("strict_domain_re", CJ_STRICT_DOMAIN_PAT, None),
            ("domain_re", CJ_DOMAIN_PAT, None),
            ("dots_re", CJ_DOTS_PAT, None),
            ("magic_re", CJ_MAGIC_PAT, Some(&re_ascii)),
        ] {
            let compiled = compile_re(interp, &compile_fn, pat, flags)?;
            interp.assign_attr(cj_cls.clone(), attr, compiled)?;
        }
    }

    // Build `UTC_ZONES = {"GMT": None, "UTC": None, "UT": None, "Z": None}`
    let mut utc_zones_dict = PyDict::default();
    for z in ["GMT", "UTC", "UT", "Z"] {
        utc_zones_dict.insert(PyKey::str_from(z), Value::none());
    }
    let utc_zones = Value::dict(utc_zones_dict);

    // Extract private `_DeepValuesIter` class and remove from public module namespace.
    let deepvalues_iter_cls = module
        .borrow_mut()
        .attrs
        .shift_remove("_DeepValuesIter")
        .ok_or_else(|| PyError::runtime("http.cookiejar: missing _DeepValuesIter".into()))?;
    // Create empty sentinel class `Absent` (`class Absent: pass`).
    let mut absent_ns = PyDict::default();
    absent_ns.insert(
        PyKey::str_from("__module__"),
        Value::string("http.cookiejar"),
    );
    let absent_cls = call_pos(
        interp,
        Value::builtin_function("type"),
        &[
            Value::string("Absent"),
            Value::tuple(Vec::new()),
            Value::dict(absent_ns),
        ],
    )?;

    // Insert all module-level imports, constants, and compiled regexes deterministically.
    {
        let mut m = module.borrow_mut();
        for (name, val) in [
            ("os", os_mod),
            ("copy", copy_mod),
            ("datetime", datetime_mod),
            ("re", re_mod),
            ("time", time_mod),
            ("urllib", urllib_mod),
            ("_threading", threading_mod),
            ("http", http_mod),
            ("timegm", timegm_fn),
            ("DEFAULT_HTTP_PORT", default_http_port),
            ("NETSCAPE_MAGIC_RGX", netscape_magic_rgx),
            ("UTC_ZONES", utc_zones),
            ("TIMEZONE_RE", timezone_re),
            ("STRICT_DATE_RE", strict_date_re),
            ("WEEKDAY_RE", weekday_re),
            ("LOOSE_HTTP_DATE_RE", loose_http_date_re),
            ("ISO_DATE_RE", iso_date_re),
            ("HEADER_TOKEN_RE", header_token_re),
            ("HEADER_QUOTED_VALUE_RE", header_quoted_value_re),
            ("HEADER_VALUE_RE", header_value_re),
            ("HEADER_ESCAPE_RE", header_escape_re),
            ("HEADER_JOIN_ESCAPE_RE", header_join_escape_re),
            ("IPV4_RE", ipv4_re),
            ("cut_port_re", cut_port_re),
            ("ESCAPED_CHAR_RE", escaped_char_re),
            ("Absent", absent_cls.clone()),
        ] {
            m.insert_attr(name.to_string(), val);
        }
    }

    STATE.with(|slot| {
        *slot.borrow_mut() = Some(State {
            module: Rc::clone(module),
            deepvalues_iter_cls,
            absent_cls,
            word_only_re,
            header_junk_re,
            ws_re,
        });
    });

    Ok(())
}

pyrust_module! {
    constants {
        "__all__" => Value::list(vec![
            Value::string("Cookie"),
            Value::string("CookieJar"),
            Value::string("CookiePolicy"),
            Value::string("DefaultCookiePolicy"),
            Value::string("FileCookieJar"),
            Value::string("LWPCookieJar"),
            Value::string("LoadError"),
            Value::string("MozillaCookieJar"),
        ]),
        "debug" => Value::bool_(false),
        "logger" => Value::none(),
        "HTTPONLY_ATTR" => Value::string(HTTPONLY_ATTR),
        "HTTPONLY_PREFIX" => Value::string(HTTPONLY_PREFIX),
        "DEFAULT_HTTP_PORT" => Value::string(DEFAULT_HTTP_PORT),
        "MISSING_FILENAME_TEXT" => Value::string(MISSING_FILENAME_TEXT),
        "NETSCAPE_HEADER_TEXT" => Value::string(NETSCAPE_HEADER_TEXT),
        "EPOCH_YEAR" => Value::int(EPOCH_YEAR),
        "DAYS" => Value::list(DAYS.iter().map(|s| Value::string(*s)).collect()),
        "MONTHS" => Value::list(MONTHS.iter().map(|s| Value::string(*s)).collect()),
        "MONTHS_LOWER" => Value::list(MONTHS_LOWER.iter().map(|s| Value::string(*s)).collect()),
        "HTTP_PATH_SAFE" => Value::string(HTTP_PATH_SAFE),
    }

    /// Raised when `FileCookieJar.load()` fails to load a cookie file.
    exception LoadError(OSError);

    // Hidden iterator backing `deepvalues(mapping)` (removed from module namespace in `post_load_init`).
    #[native_state(DeepValuesIterState)]
    class _DeepValuesIter {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            mapping: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            set_state(
                self_val.0,
                DeepValuesIterState {
                    initial: Some(mapping.0),
                    stack: Vec::new(),
                    done: false,
                },
            )?;
            Ok(Value::none())
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(self_val.0.clone())
        }

        fn __next__(#[state_mut] st: &mut DeepValuesIterState) -> Result<Value> {
            deepvalues_next(_interp, st)
        }
    }

    // ── Module-level helper functions ────────────────────────────────────────

    fn _debug(#[varargs] args: &[Value]) -> Result<Value> {
        debug_log(_interp, args)
    }

    fn _warn_unhandled_exception() -> Result<Value> {
        warn_unhandled_exception_impl(_interp)
    }

    fn _timegm(tt: PyValue) -> Result<Value> {
        timegm_impl(_interp, &tt.0)
    }

    fn time2isoz(#[default(OptionalArg::Omitted)] t: OptValueRef<'_>) -> Result<Value> {
        let ts = extract_timestamp(t)?;
        Ok(Value::string(format_time2isoz(ts)))
    }

    fn time2netscape(#[default(OptionalArg::Omitted)] t: OptValueRef<'_>) -> Result<Value> {
        let ts = extract_timestamp(t)?;
        Ok(Value::string(format_time2netscape(ts)))
    }

    fn offset_from_tz_string(tz: PyValue) -> Result<Value> {
        offset_from_tz_string_impl(_interp, &tz.0)
    }

    #[allow(clippy::too_many_arguments)]
    fn _str2time(
        day: PyValue,
        mon: PyValue,
        yr: PyValue,
        hr: PyValue,
        min: PyValue,
        sec: PyValue,
        tz: PyValue,
    ) -> Result<Value> {
        str2time_impl(_interp, &day.0, &mon.0, &yr.0, &hr.0, &min.0, &sec.0, &tz.0)
    }

    fn http2time(text: PyValue) -> Result<Value> {
        http2time_impl(_interp, &text.0)
    }

    fn iso2time(text: PyValue) -> Result<Value> {
        iso2time_impl(_interp, &text.0)
    }

    fn unmatched(r#match: PyValue) -> Result<Value> {
        unmatched_impl(_interp, &r#match.0)
    }

    fn split_header_words(header_values: PyValue) -> Result<Value> {
        split_header_words_impl(_interp, &header_values.0)
    }

    fn join_header_words(lists: PyValue) -> Result<Value> {
        join_header_words_impl(_interp, &lists.0)
    }

    fn strip_quotes(text: PyStr<'_>) -> Result<Value> {
        Ok(Value::string(strip_quotes_str(&text.0)))
    }

    fn parse_ns_headers(ns_headers: PyValue) -> Result<Value> {
        parse_ns_headers_impl(_interp, &ns_headers.0)
    }

    #[py_name = "is_HDN"]
    fn is_hdn(text: PyStr<'_>) -> Result<Value> {
        Ok(Value::bool_(is_hdn_impl(_interp, &text.0)?))
    }

    #[allow(non_snake_case)]
    fn domain_match(A: PyStr<'_>, B: PyStr<'_>) -> Result<Value> {
        Ok(Value::bool_(domain_match_impl(_interp, &A.0, &B.0)?))
    }

    #[py_name = "liberal_is_HDN"]
    fn liberal_is_hdn(text: PyStr<'_>) -> Result<Value> {
        Ok(Value::bool_(liberal_is_hdn_impl(_interp, &text.0)?))
    }

    #[allow(non_snake_case)]
    fn user_domain_match(A: PyStr<'_>, B: PyStr<'_>) -> Result<Value> {
        Ok(Value::bool_(user_domain_match_impl(_interp, &A.0, &B.0)?))
    }

    fn request_host(request: PyValue) -> Result<Value> {
        Ok(Value::string(request_host_impl(_interp, &request.0)?))
    }

    fn eff_request_host(request: PyValue) -> Result<Value> {
        let (req_host, erhn) = eff_request_host_impl(_interp, &request.0)?;
        Ok(Value::tuple(vec![
            Value::string(req_host),
            Value::string(erhn),
        ]))
    }

    fn request_path(request: PyValue) -> Result<Value> {
        Ok(Value::string(request_path_impl(_interp, &request.0)?))
    }

    fn request_port(request: PyValue) -> Result<Value> {
        request_port_impl(_interp, &request.0)
    }

    fn uppercase_escaped_char(r#match: PyValue) -> Result<Value> {
        uppercase_escaped_char_impl(_interp, &r#match.0)
    }

    fn escape_path(path: PyValue) -> Result<Value> {
        escape_path_impl(_interp, &path.0)
    }

    fn reach(h: PyStr<'_>) -> Result<Value> {
        Ok(Value::string(reach_impl(_interp, &h.0)?))
    }

    fn is_third_party(request: PyValue) -> Result<Value> {
        Ok(Value::bool_(is_third_party_impl(_interp, &request.0)?))
    }

    fn deepvalues(mapping: PyValue) -> Result<Value> {
        make_deepvalues_iter(_interp, mapping.0)
    }

    fn lwp_cookie_str(cookie: PyValue) -> Result<Value> {
        lwp_cookie_str_impl(_interp, &cookie.0)
    }

    // ── Cookie ───────────────────────────────────────────────────────────────

    class Cookie {
        #[allow(clippy::too_many_arguments)]
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            version: PyValue,
            name: PyValue,
            value: PyValue,
            port: PyValue,
            port_specified: PyValue,
            domain: PyValue,
            domain_specified: PyValue,
            domain_initial_dot: PyValue,
            path: PyValue,
            path_specified: PyValue,
            secure: PyValue,
            expires: PyValue,
            discard: PyValue,
            comment: PyValue,
            comment_url: PyValue,
            rest: PyValue,
            #[default(false.into())] rfc2109: PyBool,
        ) -> Result<Value> {
            let version_val = if version.0.is_none() {
                Value::none()
            } else {
                call_pos(_interp, Value::builtin_function("int"), &[version.0])?
            };
            let expires_val = if expires.0.is_none() {
                Value::none()
            } else {
                let fl = call_pos(_interp, Value::builtin_function("float"), &[expires.0])?;
                call_pos(_interp, Value::builtin_function("int"), &[fl])?
            };
            if port.0.is_none() && matches!(port_specified.0.kind(), ValueKind::Bool(true)) {
                return Err(PyError::named(
                    "ValueError",
                    "if port is None, port_specified must be false",
                ));
            }
            let domain_low = call_method(_interp, &domain.0, "lower", &[])?;
            let copy_mod = _interp.load_module("copy")?;
            let rest_copy = call_method(_interp, &copy_mod, "copy", &[rest.0])?;

            let attrs: [(&str, Value); 17] = [
                ("version", version_val),
                ("name", name.0),
                ("value", value.0),
                ("port", port.0),
                ("port_specified", port_specified.0),
                ("domain", domain_low),
                ("domain_specified", domain_specified.0),
                ("domain_initial_dot", domain_initial_dot.0),
                ("path", path.0),
                ("path_specified", path_specified.0),
                ("secure", secure.0),
                ("expires", expires_val),
                ("discard", discard.0),
                ("comment", comment.0),
                ("comment_url", comment_url.0),
                ("rfc2109", Value::bool_(rfc2109.0)),
                ("_rest", rest_copy),
            ];
            for (k, v) in attrs {
                _interp.assign_attr(self_val.0.clone(), k, v)?;
            }
            Ok(Value::none())
        }

        fn has_nonstandard_attr(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
        ) -> Result<Value> {
            let rest = _interp.get_attr(self_val.0, "_rest")?;
            let res = _interp.eval_binary(name.0, BinaryOp::In, rest)?;
            Ok(Value::bool_(_interp.truthy_value(&res)?))
        }

        fn get_nonstandard_attr(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
        ) -> Result<Value> {
            let rest = _interp.get_attr(self_val.0, "_rest")?;
            let def = default.as_value().cloned().unwrap_or_else(Value::none);
            call_method(_interp, &rest, "get", &[name.0, def])
        }

        fn set_nonstandard_attr(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            let rest = _interp.get_attr(self_val.0, "_rest")?;
            call_method(_interp, &rest, "__setitem__", &[name.0, value.0])?;
            Ok(Value::none())
        }

        fn is_expired(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] now: OptValueRef<'_>,
        ) -> Result<Value> {
            let expires = _interp.get_attr(self_val.0, "expires")?;
            if expires.is_none() {
                return Ok(Value::bool_(false));
            }
            let now_val = match now.as_value() {
                Some(v) if !v.is_none() => v.clone(),
                _ => Value::float(now_unix_secs()),
            };
            let cmp = _interp.eval_binary(expires, BinaryOp::Le, now_val)?;
            Ok(Value::bool_(_interp.truthy_value(&cmp)?))
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let name = _interp
                .get_attr(self_val.0, "name")?
                .as_str()
                .unwrap_or_default()
                .to_string();
            let val = _interp.get_attr(self_val.0, "value")?;
            let domain = _interp
                .get_attr(self_val.0, "domain")?
                .as_str()
                .unwrap_or_default()
                .to_string();
            let port = _interp.get_attr(self_val.0, "port")?;
            let path = _interp
                .get_attr(self_val.0, "path")?
                .as_str()
                .unwrap_or_default()
                .to_string();
            let nv = if let Some(vs) = val.as_str() {
                format!("{name}={vs}")
            } else if val.is_none() {
                name
            } else {
                let s = call_pos(_interp, Value::builtin_function("str"), &[val])?;
                format!("{name}={}", s.as_str().unwrap_or_default())
            };
            let dom_port = if let Some(ps) = port.as_str() {
                format!("{domain}:{ps}")
            } else {
                domain
            };
            Ok(Value::string(format!("<Cookie {nv} for {dom_port}{path}>")))
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls = value_class(self_val.0);
            let cls_name = _interp
                .get_attr(&cls, "__name__")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "Cookie".to_string());
            let fields = [
                ("version", "version"),
                ("name", "name"),
                ("value", "value"),
                ("port", "port"),
                ("port_specified", "port_specified"),
                ("domain", "domain"),
                ("domain_specified", "domain_specified"),
                ("domain_initial_dot", "domain_initial_dot"),
                ("path", "path"),
                ("path_specified", "path_specified"),
                ("secure", "secure"),
                ("expires", "expires"),
                ("discard", "discard"),
                ("comment", "comment"),
                ("comment_url", "comment_url"),
                ("rest", "_rest"),
                ("rfc2109", "rfc2109"),
            ];
            let mut parts = Vec::with_capacity(fields.len());
            for (label, attr) in fields {
                let v = _interp.get_attr(self_val.0, attr)?;
                let r = render_value_repr(_interp, &v)?;
                parts.push(format!("{label}={r}"));
            }
            Ok(Value::string(format!("{cls_name}({})", parts.join(", "))))
        }
    }

    // ── CookiePolicy & DefaultCookiePolicy ───────────────────────────────────

    class CookiePolicy {
        fn set_ok(
            #[positional_only] _self: PyValueRef<'_>,
            _cookie: PyValue,
            _request: PyValue,
        ) -> Result<Value> {
            Err(PyError::named("NotImplementedError", ""))
        }

        fn return_ok(
            #[positional_only] _self: PyValueRef<'_>,
            _cookie: PyValue,
            _request: PyValue,
        ) -> Result<Value> {
            Err(PyError::named("NotImplementedError", ""))
        }

        fn domain_return_ok(
            #[positional_only] _self: PyValueRef<'_>,
            _domain: PyValue,
            _request: PyValue,
        ) -> Result<Value> {
            Ok(Value::bool_(true))
        }

        fn path_return_ok(
            #[positional_only] _self: PyValueRef<'_>,
            _path: PyValue,
            _request: PyValue,
        ) -> Result<Value> {
            Ok(Value::bool_(true))
        }
    }

    class DefaultCookiePolicy("CookiePolicy") {
        constants {
            "DomainStrictNoDots" => Value::int(1),
            "DomainStrictNonDomain" => Value::int(2),
            "DomainRFC2965Match" => Value::int(4),
            "DomainLiberal" => Value::int(0),
            "DomainStrict" => Value::int(3),
        }

        #[allow(clippy::too_many_arguments)]
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] blocked_domains: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] allowed_domains: OptValueRef<'_>,
            #[default(true.into())] netscape: PyBool,
            #[default(false.into())] rfc2965: PyBool,
            #[default(OptionalArg::Omitted)] rfc2109_as_netscape: OptValueRef<'_>,
            #[default(false.into())] hide_cookie2: PyBool,
            #[default(false.into())] strict_domain: PyBool,
            #[default(true.into())] strict_rfc2965_unverifiable: PyBool,
            #[default(false.into())] strict_ns_unverifiable: PyBool,
            #[default(PyInt::from(0i64))] strict_ns_domain: PyInt,
            #[default(false.into())] strict_ns_set_initial_dollar: PyBool,
            #[default(false.into())] strict_ns_set_path: PyBool,
            #[default(OptionalArg::Omitted)] secure_protocols: OptValueRef<'_>,
        ) -> Result<Value> {
            let blocked = match blocked_domains.as_value() {
                Some(v) if !v.is_none() => Value::tuple(_interp.collect_iterable(v)?),
                _ => Value::tuple(Vec::new()),
            };
            let allowed = match allowed_domains.as_value() {
                Some(v) if !v.is_none() => Value::tuple(_interp.collect_iterable(v)?),
                _ => Value::none(),
            };
            let sec_protos = match secure_protocols.as_value() {
                Some(v) => v.clone(),
                None => Value::tuple(vec![Value::string("https"), Value::string("wss")]),
            };
            let r2109 = match rfc2109_as_netscape.as_value() {
                Some(v) => v.clone(),
                None => Value::none(),
            };
            let ns_dom = strict_ns_domain.expect_i64(FN_NAME, "strict_ns_domain")?;
            let attrs: [(&str, Value); 13] = [
                ("netscape", Value::bool_(netscape.0)),
                ("rfc2965", Value::bool_(rfc2965.0)),
                ("rfc2109_as_netscape", r2109),
                ("hide_cookie2", Value::bool_(hide_cookie2.0)),
                ("strict_domain", Value::bool_(strict_domain.0)),
                (
                    "strict_rfc2965_unverifiable",
                    Value::bool_(strict_rfc2965_unverifiable.0),
                ),
                (
                    "strict_ns_unverifiable",
                    Value::bool_(strict_ns_unverifiable.0),
                ),
                ("strict_ns_domain", Value::int(ns_dom)),
                (
                    "strict_ns_set_initial_dollar",
                    Value::bool_(strict_ns_set_initial_dollar.0),
                ),
                ("strict_ns_set_path", Value::bool_(strict_ns_set_path.0)),
                ("secure_protocols", sec_protos),
                ("_blocked_domains", blocked),
                ("_allowed_domains", allowed),
            ];
            for (k, v) in attrs {
                _interp.assign_attr(self_val.0.clone(), k, v)?;
            }
            Ok(Value::none())
        }

        fn blocked_domains(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_blocked_domains")
        }

        fn set_blocked_domains(
            #[positional_only] self_val: PyValueRef<'_>,
            blocked_domains: PyValue,
        ) -> Result<Value> {
            let t = Value::tuple(_interp.collect_iterable(&blocked_domains.0)?);
            _interp.assign_attr(self_val.0.clone(), "_blocked_domains", t)?;
            Ok(Value::none())
        }

        fn is_blocked(
            #[positional_only] self_val: PyValueRef<'_>,
            domain: PyStr<'_>,
        ) -> Result<Value> {
            let blocked = _interp.get_attr(self_val.0, "_blocked_domains")?;
            for item in _interp.collect_iterable(&blocked)? {
                if let Some(d) = item.as_str()
                    && user_domain_match_impl(_interp, &domain.0, d)?
                {
                    return Ok(Value::bool_(true));
                }
            }
            Ok(Value::bool_(false))
        }

        fn allowed_domains(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_allowed_domains")
        }

        fn set_allowed_domains(
            #[positional_only] self_val: PyValueRef<'_>,
            allowed_domains: PyValue,
        ) -> Result<Value> {
            let v = if allowed_domains.0.is_none() {
                Value::none()
            } else {
                Value::tuple(_interp.collect_iterable(&allowed_domains.0)?)
            };
            _interp.assign_attr(self_val.0.clone(), "_allowed_domains", v)?;
            Ok(Value::none())
        }

        fn is_not_allowed(
            #[positional_only] self_val: PyValueRef<'_>,
            domain: PyStr<'_>,
        ) -> Result<Value> {
            let allowed = _interp.get_attr(self_val.0, "_allowed_domains")?;
            if allowed.is_none() {
                return Ok(Value::bool_(false));
            }
            for item in _interp.collect_iterable(&allowed)? {
                if let Some(d) = item.as_str()
                    && user_domain_match_impl(_interp, &domain.0, d)?
                {
                    return Ok(Value::bool_(false));
                }
            }
            Ok(Value::bool_(true))
        }

        fn set_ok_version(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            _request: PyValue,
        ) -> Result<Value> {
            let ver_val = _interp.get_attr(&cookie.0, "version")?;
            if ver_val.is_none() {
                return Ok(Value::bool_(false));
            }
            let ver = ver_val.as_int().unwrap_or(0);
            if ver > 0 && !get_attr_truthy(_interp, self_val.0, "rfc2965")? {
                return Ok(Value::bool_(false));
            }
            if ver == 0 && !get_attr_truthy(_interp, self_val.0, "netscape")? {
                return Ok(Value::bool_(false));
            }
            Ok(Value::bool_(true))
        }

        fn set_ok_verifiability(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            if get_attr_truthy(_interp, &request.0, "unverifiable")?
                && is_third_party_impl(_interp, &request.0)?
            {
                let ver = _interp.get_attr(&cookie.0, "version")?.as_int().unwrap_or(0);
                if ver > 0 && get_attr_truthy(_interp, self_val.0, "strict_rfc2965_unverifiable")? {
                    return Ok(Value::bool_(false));
                }
                if ver == 0 && get_attr_truthy(_interp, self_val.0, "strict_ns_unverifiable")? {
                    return Ok(Value::bool_(false));
                }
            }
            Ok(Value::bool_(true))
        }

        fn set_ok_name(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            _request: PyValue,
        ) -> Result<Value> {
            let ver = _interp.get_attr(&cookie.0, "version")?.as_int().unwrap_or(0);
            if ver == 0
                && get_attr_truthy(_interp, self_val.0, "strict_ns_set_initial_dollar")?
                && _interp
                    .get_attr(&cookie.0, "name")?
                    .as_str()
                    .is_some_and(|n| n.starts_with('$'))
            {
                return Ok(Value::bool_(false));
            }
            Ok(Value::bool_(true))
        }

        fn set_ok_path(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            if get_attr_truthy(_interp, &cookie.0, "path_specified")? {
                let ver = _interp.get_attr(&cookie.0, "version")?.as_int().unwrap_or(0);
                if ver > 0
                    || (ver == 0 && get_attr_truthy(_interp, self_val.0, "strict_ns_set_path")?)
                {
                    let c_path = _interp.get_attr(&cookie.0, "path")?;
                    let ok = call_method(
                        _interp,
                        self_val.0,
                        "path_return_ok",
                        &[c_path, request.0],
                    )?;
                    if !_interp.truthy_value(&ok)? {
                        return Ok(Value::bool_(false));
                    }
                }
            }
            Ok(Value::bool_(true))
        }

        fn set_ok_domain(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            let domain = _interp
                .get_attr(&cookie.0, "domain")?
                .as_str()
                .unwrap_or_default()
                .to_string();
            let blk = call_method(_interp, self_val.0, "is_blocked", &[Value::string(&domain)])?;
            if _interp.truthy_value(&blk)? {
                return Ok(Value::bool_(false));
            }
            let not_alw =
                call_method(_interp, self_val.0, "is_not_allowed", &[Value::string(&domain)])?;
            if _interp.truthy_value(&not_alw)? {
                return Ok(Value::bool_(false));
            }
            if get_attr_truthy(_interp, &cookie.0, "domain_specified")? {
                let (req_host, erhn) = eff_request_host_impl(_interp, &request.0)?;
                if get_attr_truthy(_interp, self_val.0, "strict_domain")?
                    && domain.matches('.').count() >= 2
                    && let Some(i) = domain.rfind('.')
                    && let Some(j) = domain[..i].rfind('.')
                    && j == 0
                {
                    let tld = &domain[i + 1..];
                    let sld = domain[j + 1..i].to_lowercase();
                    if tld.len() == 2 && SLD_2CHAR_TLDS.contains(&sld.as_str()) {
                        return Ok(Value::bool_(false));
                    }
                }
                let undotted_domain = domain.strip_prefix('.').unwrap_or(&domain);
                let embedded_dots = undotted_domain.contains('.');
                if !embedded_dots && !erhn.ends_with(".local") {
                    return Ok(Value::bool_(false));
                }
                let ver = _interp.get_attr(&cookie.0, "version")?.as_int().unwrap_or(0);
                if ver == 0 {
                    let dot_erhn = format!(".{erhn}");
                    if !(erhn.ends_with(&domain)
                        || erhn.ends_with(&format!("{undotted_domain}.local")))
                        && !erhn.starts_with('.')
                        && !dot_erhn.ends_with(&domain)
                    {
                        return Ok(Value::bool_(false));
                    }
                }
                let ns_dom = _interp
                    .get_attr(self_val.0, "strict_ns_domain")?
                    .as_int()
                    .unwrap_or(0);
                if (ver > 0 || (ns_dom & 4) != 0) && !domain_match_impl(_interp, &erhn, &domain)? {
                    return Ok(Value::bool_(false));
                }
                if ver > 0 || (ns_dom & 1) != 0 {
                    let prefix_len = req_host.len().saturating_sub(domain.len());
                    let host_prefix = &req_host[..prefix_len];
                    if host_prefix.contains('.') && !ipv4_re_search(_interp, &req_host)? {
                        return Ok(Value::bool_(false));
                    }
                }
            }
            Ok(Value::bool_(true))
        }

        fn set_ok_port(
            #[positional_only] _self: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            if get_attr_truthy(_interp, &cookie.0, "port_specified")? {
                let req_port_val = request_port_impl(_interp, &request.0)?;
                let req_port = if req_port_val.is_none() {
                    "80".to_string()
                } else {
                    req_port_val.as_str().unwrap_or("80").to_string()
                };
                let c_port = _interp
                    .get_attr(&cookie.0, "port")?
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let int_fn = Value::builtin_function("int");
                let mut matched = false;
                for p in c_port.split(',') {
                    match call_pos(_interp, int_fn.clone(), &[Value::string(p)]) {
                        Ok(_) => {}
                        Err(err) if is_exception(_interp, &err, "ValueError") => {
                            return Ok(Value::bool_(false));
                        }
                        Err(err) => return Err(err),
                    }
                    if p == req_port {
                        matched = true;
                        break;
                    }
                }
                return Ok(Value::bool_(matched));
            }
            Ok(Value::bool_(true))
        }

        fn set_ok(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            let name = _interp.get_attr(&cookie.0, "name")?;
            if name.is_none() {
                return Err(PyError::named("AssertionError", ""));
            }
            for check in [
                "set_ok_version",
                "set_ok_verifiability",
                "set_ok_name",
                "set_ok_path",
                "set_ok_domain",
                "set_ok_port",
            ] {
                let res = call_method(
                    _interp,
                    self_val.0,
                    check,
                    &[cookie.0.clone(), request.0.clone()],
                )?;
                if !_interp.truthy_value(&res)? {
                    return Ok(Value::bool_(false));
                }
            }
            Ok(Value::bool_(true))
        }

        fn return_ok_version(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            _request: PyValue,
        ) -> Result<Value> {
            let ver = _interp.get_attr(&cookie.0, "version")?.as_int().unwrap_or(0);
            if ver > 0 && !get_attr_truthy(_interp, self_val.0, "rfc2965")? {
                return Ok(Value::bool_(false));
            }
            if ver == 0 && !get_attr_truthy(_interp, self_val.0, "netscape")? {
                return Ok(Value::bool_(false));
            }
            Ok(Value::bool_(true))
        }

        fn return_ok_verifiability(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            if get_attr_truthy(_interp, &request.0, "unverifiable")?
                && is_third_party_impl(_interp, &request.0)?
            {
                let ver = _interp.get_attr(&cookie.0, "version")?.as_int().unwrap_or(0);
                if ver > 0 && get_attr_truthy(_interp, self_val.0, "strict_rfc2965_unverifiable")? {
                    return Ok(Value::bool_(false));
                }
                if ver == 0 && get_attr_truthy(_interp, self_val.0, "strict_ns_unverifiable")? {
                    return Ok(Value::bool_(false));
                }
            }
            Ok(Value::bool_(true))
        }

        fn return_ok_secure(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            if get_attr_truthy(_interp, &cookie.0, "secure")? {
                let scheme = request_scheme_str(_interp, &request.0)?;
                let protos = _interp.get_attr(self_val.0, "secure_protocols")?;
                let in_protos =
                    _interp.eval_binary(Value::string(scheme), BinaryOp::In, protos)?;
                if !_interp.truthy_value(&in_protos)? {
                    return Ok(Value::bool_(false));
                }
            }
            Ok(Value::bool_(true))
        }

        fn return_ok_expires(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            _request: PyValue,
        ) -> Result<Value> {
            let now_val = _interp
                .get_attr(self_val.0, "_now")
                .unwrap_or_else(|_| Value::float(now_unix_secs()));
            let expired = call_method(_interp, &cookie.0, "is_expired", &[now_val])?;
            Ok(Value::bool_(!_interp.truthy_value(&expired)?))
        }

        fn return_ok_port(
            #[positional_only] _self: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            let port_val = _interp.get_attr(&cookie.0, "port")?;
            if _interp.truthy_value(&port_val)?
                && let Some(c_port) = port_val.as_str()
            {
                let req_port_val = request_port_impl(_interp, &request.0)?;
                let req_port = if req_port_val.is_none() {
                    "80".to_string()
                } else {
                    req_port_val.as_str().unwrap_or("80").to_string()
                };
                let ok = c_port.split(',').any(|p| p == req_port);
                return Ok(Value::bool_(ok));
            }
            Ok(Value::bool_(true))
        }

        fn return_ok_domain(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            let (_, erhn) = eff_request_host_impl(_interp, &request.0)?;
            let domain = _interp
                .get_attr(&cookie.0, "domain")?
                .as_str()
                .unwrap_or_default()
                .to_string();
            let dotdomain = if !domain.is_empty() && !domain.starts_with('.') {
                format!(".{domain}")
            } else {
                domain.clone()
            };
            let ver = _interp.get_attr(&cookie.0, "version")?.as_int().unwrap_or(0);
            let ns_dom = _interp
                .get_attr(self_val.0, "strict_ns_domain")?
                .as_int()
                .unwrap_or(0);
            if ver == 0
                && (ns_dom & 2) != 0
                && !get_attr_truthy(_interp, &cookie.0, "domain_specified")?
                && domain != erhn
            {
                return Ok(Value::bool_(false));
            }
            if ver > 0 && !domain_match_impl(_interp, &erhn, &domain)? {
                return Ok(Value::bool_(false));
            }
            if ver == 0 && !format!(".{erhn}").ends_with(&dotdomain) {
                return Ok(Value::bool_(false));
            }
            Ok(Value::bool_(true))
        }

        fn return_ok(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            for check in [
                "return_ok_version",
                "return_ok_verifiability",
                "return_ok_secure",
                "return_ok_expires",
                "return_ok_port",
                "return_ok_domain",
            ] {
                let res = call_method(
                    _interp,
                    self_val.0,
                    check,
                    &[cookie.0.clone(), request.0.clone()],
                )?;
                if !_interp.truthy_value(&res)? {
                    return Ok(Value::bool_(false));
                }
            }
            Ok(Value::bool_(true))
        }

        fn domain_return_ok(
            #[positional_only] self_val: PyValueRef<'_>,
            domain: PyStr<'_>,
            request: PyValue,
        ) -> Result<Value> {
            let (mut req_host, mut erhn) = eff_request_host_impl(_interp, &request.0)?;
            if !req_host.starts_with('.') {
                req_host.insert(0, '.');
            }
            if !erhn.starts_with('.') {
                erhn.insert(0, '.');
            }
            let dom = domain.0.as_ref();
            let dotdomain = if !dom.is_empty() && !dom.starts_with('.') {
                format!(".{dom}")
            } else {
                dom.to_string()
            };
            if !(req_host.ends_with(&dotdomain) || erhn.ends_with(&dotdomain)) {
                return Ok(Value::bool_(false));
            }
            let blk = call_method(_interp, self_val.0, "is_blocked", &[Value::string(dom)])?;
            if _interp.truthy_value(&blk)? {
                return Ok(Value::bool_(false));
            }
            let not_alw =
                call_method(_interp, self_val.0, "is_not_allowed", &[Value::string(dom)])?;
            if _interp.truthy_value(&not_alw)? {
                return Ok(Value::bool_(false));
            }
            Ok(Value::bool_(true))
        }

        fn path_return_ok(
            #[positional_only] _self: PyValueRef<'_>,
            path: PyStr<'_>,
            request: PyValue,
        ) -> Result<Value> {
            let req_path = request_path_impl(_interp, &request.0)?;
            let p = path.0.as_ref();
            if req_path == p {
                return Ok(Value::bool_(true));
            }
            if req_path.starts_with(p)
                && (p.ends_with('/') || req_path.as_bytes().get(p.len()) == Some(&b'/'))
            {
                return Ok(Value::bool_(true));
            }
            Ok(Value::bool_(false))
        }
    }

    // ── CookieJar ────────────────────────────────────────────────────────────

    class CookieJar {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] policy: OptValueRef<'_>,
        ) -> Result<Value> {
            let pol = match policy.as_value() {
                Some(v) if !v.is_none() => v.clone(),
                _ => {
                    let dcp = mod_attr(_interp, "DefaultCookiePolicy")?;
                    call_pos(_interp, dcp, &[])?
                }
            };
            let threading_mod = mod_attr(_interp, "_threading")?;
            let rlock = call_method(_interp, &threading_mod, "RLock", &[])?;
            _interp.assign_attr(self_val.0.clone(), "_policy", pol)?;
            _interp.assign_attr(self_val.0.clone(), "_cookies_lock", rlock)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_cookies",
                Value::dict(PyDict::default()),
            )?;
            Ok(Value::none())
        }

        fn set_policy(
            #[positional_only] self_val: PyValueRef<'_>,
            policy: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_policy", policy.0)?;
            Ok(Value::none())
        }

        fn _cookies_for_domain(
            #[positional_only] self_val: PyValueRef<'_>,
            domain: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            let policy = _interp.get_attr(self_val.0, "_policy")?;
            let dom_ok = call_method(
                _interp,
                &policy,
                "domain_return_ok",
                &[domain.0.clone(), request.0.clone()],
            )?;
            if !_interp.truthy_value(&dom_ok)? {
                return Ok(Value::list(Vec::new()));
            }
            let cookies_map = _interp.get_attr(self_val.0, "_cookies")?;
            let cookies_by_path = getitem_value(_interp, cookies_map, domain.0)?;
            let path_keys = call_method(_interp, &cookies_by_path, "keys", &[])?;
            let mut cookies = Vec::new();
            for path in _interp.collect_iterable(&path_keys)? {
                let path_ok = call_method(
                    _interp,
                    &policy,
                    "path_return_ok",
                    &[path.clone(), request.0.clone()],
                )?;
                if !_interp.truthy_value(&path_ok)? {
                    continue;
                }
                let cookies_by_name = getitem_value(_interp, cookies_by_path.clone(), path)?;
                let vals = call_method(_interp, &cookies_by_name, "values", &[])?;
                for cookie in _interp.collect_iterable(&vals)? {
                    let ret_ok = call_method(
                        _interp,
                        &policy,
                        "return_ok",
                        &[cookie.clone(), request.0.clone()],
                    )?;
                    if _interp.truthy_value(&ret_ok)? {
                        cookies.push(cookie);
                    }
                }
            }
            Ok(Value::list(cookies))
        }

        fn _cookies_for_request(
            #[positional_only] self_val: PyValueRef<'_>,
            request: PyValue,
        ) -> Result<Value> {
            let cookies_map = _interp.get_attr(self_val.0, "_cookies")?;
            let dom_keys = call_method(_interp, &cookies_map, "keys", &[])?;
            let mut cookies = Vec::new();
            for domain in _interp.collect_iterable(&dom_keys)? {
                let dom_cookies = call_method(
                    _interp,
                    self_val.0,
                    "_cookies_for_domain",
                    &[domain, request.0.clone()],
                )?;
                cookies.extend(_interp.collect_iterable(&dom_cookies)?);
            }
            Ok(Value::list(cookies))
        }

        fn _cookie_attrs(
            #[positional_only] self_val: PyValueRef<'_>,
            cookies: PyValue,
        ) -> Result<Value> {
            let mut cookie_list = _interp.collect_iterable(&cookies.0)?;
            let mut keyed: Vec<(usize, Value)> = Vec::with_capacity(cookie_list.len());
            for c in cookie_list.drain(..) {
                let p = _interp.get_attr(&c, "path")?;
                let plen = p.as_str().map(|s| s.chars().count()).unwrap_or(0);
                keyed.push((plen, c));
            }
            // Stable descending sort by path length (longest/most specific first).
            keyed.sort_by_key(|a| std::cmp::Reverse(a.0));

            let non_word_re = _interp.get_attr(self_val.0, "non_word_re")?;
            let quote_re = _interp.get_attr(self_val.0, "quote_re")?;

            let mut version_set = false;
            let mut attrs: Vec<Value> = Vec::new();
            for (_, cookie) in keyed {
                let version = _interp.get_attr(&cookie, "version")?.as_int().unwrap_or(0);
                if !version_set {
                    version_set = true;
                    if version > 0 {
                        attrs.push(Value::string(format!("$Version={version}")));
                    }
                }
                let raw_val = _interp.get_attr(&cookie, "value")?;
                let value = if !raw_val.is_none() && version > 0 {
                    let m =
                        call_method(_interp, &non_word_re, "search", std::slice::from_ref(&raw_val))?;
                    if !m.is_none() {
                        call_method(
                            _interp,
                            &quote_re,
                            "sub",
                            &[Value::string(r"\\\1"), raw_val.clone()],
                        )?
                    } else {
                        raw_val.clone()
                    }
                } else {
                    raw_val.clone()
                };
                let name = _interp
                    .get_attr(&cookie, "name")?
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                if raw_val.is_none() {
                    attrs.push(Value::string(name));
                } else {
                    let vs = value.as_str().unwrap_or_default();
                    attrs.push(Value::string(format!("{name}={vs}")));
                }
                if version > 0 {
                    if get_attr_truthy(_interp, &cookie, "path_specified")? {
                        let p = _interp
                            .get_attr(&cookie, "path")?
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        attrs.push(Value::string(format!("$Path=\"{p}\"")));
                    }
                    let domain = _interp
                        .get_attr(&cookie, "domain")?
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    if let Some(stripped) = domain.strip_prefix('.') {
                        let d_out = if !get_attr_truthy(_interp, &cookie, "domain_initial_dot")? {
                            stripped
                        } else {
                            &domain
                        };
                        attrs.push(Value::string(format!("$Domain=\"{d_out}\"")));
                    }
                    let port = _interp.get_attr(&cookie, "port")?;
                    if !port.is_none() {
                        let mut p = "$Port".to_string();
                        if get_attr_truthy(_interp, &cookie, "port_specified")? {
                            let ps = port.as_str().unwrap_or_default();
                            p.push_str(&format!("=\"{ps}\""));
                        }
                        attrs.push(Value::string(p));
                    }
                }
            }
            Ok(Value::list(attrs))
        }

        fn add_cookie_header(
            #[positional_only] self_val: PyValueRef<'_>,
            request: PyValue,
        ) -> Result<Value> {
            with_cookies_lock(_interp, self_val.0, |interp| {
                let now = Value::int(now_unix_secs().floor() as i64);
                let policy = interp.get_attr(self_val.0, "_policy")?;
                let _ = interp.assign_attr(policy.clone(), "_now", now.clone());
                interp.assign_attr(self_val.0.clone(), "_now", now)?;

                let cookies =
                    call_method(interp, self_val.0, "_cookies_for_request", std::slice::from_ref(&request.0))?;
                let attrs =
                    call_method(interp, self_val.0, "_cookie_attrs", std::slice::from_ref(&cookies))?;
                let attr_items = interp.collect_iterable(&attrs)?;
                if !attr_items.is_empty() {
                    let has_cookie =
                        call_method(interp, &request.0, "has_header", &[Value::string("Cookie")])?;
                    if !interp.truthy_value(&has_cookie)? {
                        let joined: Vec<String> = attr_items
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect();
                        call_method(
                            interp,
                            &request.0,
                            "add_unredirected_header",
                            &[Value::string("Cookie"), Value::string(joined.join("; "))],
                        )?;
                    }
                }
                if get_attr_truthy(interp, &policy, "rfc2965")?
                    && !get_attr_truthy(interp, &policy, "hide_cookie2")?
                {
                    let has_c2 =
                        call_method(interp, &request.0, "has_header", &[Value::string("Cookie2")])?;
                    if !interp.truthy_value(&has_c2)? {
                        for c in interp.collect_iterable(&cookies)? {
                            let ver = interp.get_attr(&c, "version")?.as_int().unwrap_or(0);
                            if ver != 1 {
                                call_method(
                                    interp,
                                    &request.0,
                                    "add_unredirected_header",
                                    &[Value::string("Cookie2"), Value::string("$Version=\"1\"")],
                                )?;
                                break;
                            }
                        }
                    }
                }
                Ok(Value::none())
            })?;
            call_method(_interp, self_val.0, "clear_expired_cookies", &[])?;
            Ok(Value::none())
        }

        fn _normalized_cookie_tuples(
            #[positional_only] self_val: PyValueRef<'_>,
            attrs_set: PyValue,
        ) -> Result<Value> {
            const BOOLEAN_ATTRS: [&str; 2] = ["discard", "secure"];
            const VALUE_ATTRS: [&str; 8] = [
                "version",
                "expires",
                "max-age",
                "domain",
                "path",
                "port",
                "comment",
                "commenturl",
            ];
            let now_i = get_now_attr(_interp, self_val.0) as i64;
            let int_fn = Value::builtin_function("int");
            let mut cookie_tuples: Vec<Value> = Vec::new();

            for cookie_attrs_val in _interp.collect_iterable(&attrs_set.0)? {
                let cookie_attrs = _interp.collect_iterable(&cookie_attrs_val)?;
                if cookie_attrs.is_empty() {
                    continue;
                }
                let first = _interp.collect_iterable(&cookie_attrs[0])?;
                if first.len() != 2 {
                    continue;
                }
                let name = first[0].clone();
                let value = first[1].clone();

                let mut max_age_set = false;
                let mut bad_cookie = false;
                let mut standard = PyDict::default();
                let mut rest = PyDict::default();

                for pair_val in cookie_attrs.iter().skip(1) {
                    let pair = _interp.collect_iterable(pair_val)?;
                    if pair.len() != 2 {
                        continue;
                    }
                    let mut k = pair[0].as_str().unwrap_or_default().to_string();
                    let mut v = pair[1].clone();
                    let lc = k.to_lowercase();
                    if VALUE_ATTRS.contains(&lc.as_str()) || BOOLEAN_ATTRS.contains(&lc.as_str()) {
                        k = lc;
                    }
                    if BOOLEAN_ATTRS.contains(&k.as_str()) && v.is_none() {
                        v = Value::bool_(true);
                    }
                    if standard.get(&PyKey::str_from(&k)).is_some() {
                        continue;
                    }
                    if k == "domain" {
                        if v.is_none() {
                            bad_cookie = true;
                            break;
                        }
                        v = call_method(_interp, &v, "lower", &[])?;
                    }
                    if k == "expires" {
                        if max_age_set {
                            continue;
                        }
                        if v.is_none() {
                            continue;
                        }
                    }
                    if k == "max-age" {
                        max_age_set = true;
                        match call_pos(_interp, int_fn.clone(), std::slice::from_ref(&v)) {
                            Ok(iv) => {
                                let delta = iv.as_int().unwrap_or(0);
                                k = "expires".to_string();
                                v = Value::int(now_i + delta);
                            }
                            Err(err) if is_exception(_interp, &err, "ValueError") => {
                                bad_cookie = true;
                                break;
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    if VALUE_ATTRS.contains(&k.as_str()) || BOOLEAN_ATTRS.contains(&k.as_str()) {
                        if v.is_none() && !matches!(k.as_str(), "port" | "comment" | "commenturl") {
                            bad_cookie = true;
                            break;
                        }
                        standard.insert(PyKey::str_from(&k), v);
                    } else {
                        rest.insert(PyKey::str_from(&k), v);
                    }
                }
                if bad_cookie {
                    continue;
                }
                cookie_tuples.push(Value::tuple(vec![
                    name,
                    value,
                    Value::dict(standard),
                    Value::dict(rest),
                ]));
            }
            Ok(Value::list(cookie_tuples))
        }

        fn _cookie_from_cookie_tuple(
            #[positional_only] self_val: PyValueRef<'_>,
            tup: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            let items = _interp.collect_iterable(&tup.0)?;
            if items.len() != 4 {
                return Err(PyError::named(
                    "ValueError",
                    format!("not enough values to unpack (expected 4, got {})", items.len()),
                ));
            }
            let name = items[0].clone();
            let value = items[1].clone();
            let standard = &items[2];
            let rest = items[3].clone();

            let absent = with_state(|s| s.absent_cls.clone())?;
            let get_std = |interp: &mut Interpreter, key: &str, default: Value| -> Result<Value> {
                call_method(interp, standard, "get", &[Value::string(key), default])
            };

            let domain_raw = get_std(_interp, "domain", absent.clone())?;
            let path_raw = get_std(_interp, "path", absent.clone())?;
            let port_raw = get_std(_interp, "port", absent.clone())?;
            let expires_raw = get_std(_interp, "expires", absent.clone())?;

            let version_raw = get_std(_interp, "version", Value::none())?;
            let version = if version_raw.is_none() {
                Value::none()
            } else {
                match call_pos(_interp, Value::builtin_function("int"), &[version_raw]) {
                    Ok(v) => v,
                    Err(err) if is_exception(_interp, &err, "ValueError") => return Ok(Value::none()),
                    Err(err) => return Err(err),
                }
            };
            let secure = {
                let s = get_std(_interp, "secure", Value::bool_(false))?;
                _interp.truthy_value(&s)?
            };
            let mut discard = {
                let d = get_std(_interp, "discard", Value::bool_(false))?;
                _interp.truthy_value(&d)?
            };
            let comment = get_std(_interp, "comment", Value::none())?;
            let comment_url = get_std(_interp, "commenturl", Value::none())?;

            // Path
            let (path, path_specified) =
                if !values_are_identical(&path_raw, &absent) && path_raw.as_str() != Some("") {
                    (escape_path_impl(_interp, &path_raw)?, true)
                } else {
                    let mut p = request_path_impl(_interp, &request.0)?;
                    if let Some(i) = p.rfind('/') {
                        if version.as_int() == Some(0) {
                            p.truncate(i);
                        } else {
                            p.truncate(i + 1);
                        }
                    }
                    if p.is_empty() {
                        p = "/".to_string();
                    }
                    (Value::string(p), false)
                };

            // Domain
            let domain_specified = !values_are_identical(&domain_raw, &absent);
            let domain_initial_dot =
                domain_specified && domain_raw.as_str().is_some_and(|s| s.starts_with('.'));
            let domain = if !domain_specified {
                let (_, erhn) = eff_request_host_impl(_interp, &request.0)?;
                Value::string(erhn)
            } else if let Some(ds) = domain_raw.as_str() {
                if ds.starts_with('.') {
                    domain_raw
                } else {
                    Value::string(format!(".{ds}"))
                }
            } else {
                domain_raw
            };

            // Port
            let (port, port_specified) = if !values_are_identical(&port_raw, &absent) {
                if port_raw.is_none() {
                    (request_port_impl(_interp, &request.0)?, false)
                } else {
                    let ws_re = with_state(|s| s.ws_re.clone())?;
                    let cleaned = call_method(_interp, &ws_re, "sub", &[Value::string(""), port_raw])?;
                    (cleaned, true)
                }
            } else {
                (Value::none(), false)
            };

            // Expires & discard
            let expires = if values_are_identical(&expires_raw, &absent) {
                discard = true;
                Value::none()
            } else {
                let now_val = _interp
                    .get_attr(self_val.0, "_now")
                    .unwrap_or_else(|_| Value::int(now_unix_secs().floor() as i64));
                let is_past = _interp.eval_binary(expires_raw.clone(), BinaryOp::Le, now_val)?;
                if _interp.truthy_value(&is_past)? {
                    let _ = call_method(
                        _interp,
                        self_val.0,
                        "clear",
                        &[domain.clone(), path.clone(), name.clone()],
                    );
                    return Ok(Value::none());
                }
                expires_raw
            };

            construct_cookie(
                _interp,
                version,
                name,
                value,
                port,
                port_specified,
                domain,
                domain_specified,
                domain_initial_dot,
                path,
                path_specified,
                secure,
                expires,
                discard,
                comment,
                comment_url,
                rest,
            )
        }

        fn _cookies_from_attrs_set(
            #[positional_only] self_val: PyValueRef<'_>,
            attrs_set: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            let tuples = call_method(
                _interp,
                self_val.0,
                "_normalized_cookie_tuples",
                &[attrs_set.0],
            )?;
            let mut cookies = Vec::new();
            for tup in _interp.collect_iterable(&tuples)? {
                let cookie = call_method(
                    _interp,
                    self_val.0,
                    "_cookie_from_cookie_tuple",
                    &[tup, request.0.clone()],
                )?;
                if _interp.truthy_value(&cookie)? {
                    cookies.push(cookie);
                }
            }
            Ok(Value::list(cookies))
        }

        fn _process_rfc2109_cookies(
            #[positional_only] self_val: PyValueRef<'_>,
            cookies: PyValue,
        ) -> Result<Value> {
            let policy = _interp.get_attr(self_val.0, "_policy")?;
            let rfc2109_as_ns = match _interp.get_attr(&policy, "rfc2109_as_netscape") {
                Ok(v) if !v.is_none() => _interp.truthy_value(&v)?,
                _ => !get_attr_truthy(_interp, &policy, "rfc2965")?,
            };
            for cookie in _interp.collect_iterable(&cookies.0)? {
                let ver = _interp.get_attr(&cookie, "version")?.as_int();
                if ver == Some(1) {
                    _interp.assign_attr(cookie.clone(), "rfc2109", Value::bool_(true))?;
                    if rfc2109_as_ns {
                        _interp.assign_attr(cookie, "version", Value::int(0))?;
                    }
                }
            }
            Ok(Value::none())
        }

        fn make_cookies(
            #[positional_only] self_val: PyValueRef<'_>,
            response: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            let headers = call_method(_interp, &response.0, "info", &[])?;
            let rfc2965_hdrs = call_method(
                _interp,
                &headers,
                "get_all",
                &[Value::string("Set-Cookie2"), Value::list(Vec::new())],
            )?;
            let rfc2965_hdrs = if rfc2965_hdrs.is_none() {
                Value::list(Vec::new())
            } else {
                rfc2965_hdrs
            };
            let ns_hdrs = call_method(
                _interp,
                &headers,
                "get_all",
                &[Value::string("Set-Cookie"), Value::list(Vec::new())],
            )?;
            let ns_hdrs = if ns_hdrs.is_none() {
                Value::list(Vec::new())
            } else {
                ns_hdrs
            };

            let policy = _interp.get_attr(self_val.0, "_policy")?;
            let now = Value::int(now_unix_secs().floor() as i64);
            let _ = _interp.assign_attr(policy.clone(), "_now", now.clone());
            _interp.assign_attr(self_val.0.clone(), "_now", now)?;

            let rfc2965 = get_attr_truthy(_interp, &policy, "rfc2965")?;
            let netscape = get_attr_truthy(_interp, &policy, "netscape")?;
            let has_rfc = _interp.truthy_value(&rfc2965_hdrs)?;
            let has_ns = _interp.truthy_value(&ns_hdrs)?;

            if (!has_rfc && !has_ns)
                || (!has_ns && !rfc2965)
                || (!has_rfc && !netscape)
                || (!netscape && !rfc2965)
            {
                return Ok(Value::list(Vec::new()));
            }

            let mut cookies: Vec<Value> = match split_header_words_impl(_interp, &rfc2965_hdrs)
                .and_then(|attrs| {
                    call_method(
                        _interp,
                        self_val.0,
                        "_cookies_from_attrs_set",
                        &[attrs, request.0.clone()],
                    )
                })
                .and_then(|v| _interp.collect_iterable(&v))
            {
                Ok(c) => c,
                Err(_) => {
                    let _ = warn_unhandled_exception_impl(_interp);
                    Vec::new()
                }
            };

            if has_ns && netscape {
                let ns_cookies_val = match parse_ns_headers_impl(_interp, &ns_hdrs).and_then(
                    |attrs| {
                        call_method(
                            _interp,
                            self_val.0,
                            "_cookies_from_attrs_set",
                            &[attrs, request.0.clone()],
                        )
                    },
                ) {
                    Ok(v) => v,
                    Err(_) => {
                        let _ = warn_unhandled_exception_impl(_interp);
                        Value::list(Vec::new())
                    }
                };
                call_method(
                    _interp,
                    self_val.0,
                    "_process_rfc2109_cookies",
                    std::slice::from_ref(&ns_cookies_val),
                )?;
                let ns_cookies = _interp.collect_iterable(&ns_cookies_val)?;
                if rfc2965 {
                    let mut lookup = std::collections::HashSet::new();
                    for c in &cookies {
                        let d = _interp
                            .get_attr(c, "domain")?
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        let p = _interp
                            .get_attr(c, "path")?
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        let n = _interp
                            .get_attr(c, "name")?
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        lookup.insert((d, p, n));
                    }
                    for nc in ns_cookies {
                        let d = _interp
                            .get_attr(&nc, "domain")?
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        let p = _interp
                            .get_attr(&nc, "path")?
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        let n = _interp
                            .get_attr(&nc, "name")?
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        if !lookup.contains(&(d, p, n)) {
                            cookies.push(nc);
                        }
                    }
                } else {
                    cookies.extend(ns_cookies);
                }
            }

            Ok(Value::list(cookies))
        }

        fn set_cookie(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
        ) -> Result<Value> {
            with_cookies_lock(_interp, self_val.0, |interp| {
                let domain = interp
                    .get_attr(&cookie.0, "domain")?
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let path = interp
                    .get_attr(&cookie.0, "path")?
                    .as_str()
                    .unwrap_or("/")
                    .to_string();
                let name = interp
                    .get_attr(&cookie.0, "name")?
                    .as_str()
                    .unwrap_or_default()
                    .to_string();

                let cookies = interp.get_attr(self_val.0, "_cookies")?;
                let dom_dict = {
                    let existing = cookies
                        .as_dict()
                        .and_then(|d| d.get(&PyKey::str_from(&domain)).cloned());
                    match existing {
                        Some(v) => v,
                        None => {
                            let nd = Value::dict(PyDict::default());
                            cookies.dict_insert(PyKey::str_from(&domain), nd.clone())?;
                            nd
                        }
                    }
                };
                let path_dict = {
                    let existing = dom_dict
                        .as_dict()
                        .and_then(|d| d.get(&PyKey::str_from(&path)).cloned());
                    match existing {
                        Some(v) => v,
                        None => {
                            let nd = Value::dict(PyDict::default());
                            dom_dict.dict_insert(PyKey::str_from(&path), nd.clone())?;
                            nd
                        }
                    }
                };
                path_dict.dict_insert(PyKey::str_from(&name), cookie.0)?;
                Ok(Value::none())
            })
        }

        fn set_cookie_if_ok(
            #[positional_only] self_val: PyValueRef<'_>,
            cookie: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            with_cookies_lock(_interp, self_val.0, |interp| {
                let policy = interp.get_attr(self_val.0, "_policy")?;
                let now = Value::int(now_unix_secs().floor() as i64);
                let _ = interp.assign_attr(policy.clone(), "_now", now.clone());
                interp.assign_attr(self_val.0.clone(), "_now", now)?;
                let ok = call_method(
                    interp,
                    &policy,
                    "set_ok",
                    &[cookie.0.clone(), request.0],
                )?;
                if interp.truthy_value(&ok)? {
                    call_method(interp, self_val.0, "set_cookie", &[cookie.0])?;
                }
                Ok(Value::none())
            })
        }

        fn extract_cookies(
            #[positional_only] self_val: PyValueRef<'_>,
            response: PyValue,
            request: PyValue,
        ) -> Result<Value> {
            with_cookies_lock(_interp, self_val.0, |interp| {
                let policy = interp.get_attr(self_val.0, "_policy")?;
                let cookies_val = call_method(
                    interp,
                    self_val.0,
                    "make_cookies",
                    &[response.0, request.0.clone()],
                )?;
                for cookie in interp.collect_iterable(&cookies_val)? {
                    let ok = call_method(
                        interp,
                        &policy,
                        "set_ok",
                        &[cookie.clone(), request.0.clone()],
                    )?;
                    if interp.truthy_value(&ok)? {
                        call_method(interp, self_val.0, "set_cookie", &[cookie])?;
                    }
                }
                Ok(Value::none())
            })
        }

        fn clear(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] domain: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] path: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] name: OptValueRef<'_>,
        ) -> Result<Value> {
            let d_opt = domain.as_value().filter(|v| !v.is_none());
            let p_opt = path.as_value().filter(|v| !v.is_none());
            let n_opt = name.as_value().filter(|v| !v.is_none());

            if n_opt.is_some() && (d_opt.is_none() || p_opt.is_none()) {
                return Err(PyError::named(
                    "ValueError",
                    "domain and path must be given to remove a cookie by name",
                ));
            }
            if p_opt.is_some() && d_opt.is_none() {
                return Err(PyError::named(
                    "ValueError",
                    "domain must be given to remove cookies by path",
                ));
            }
            let cookies = _interp.get_attr(self_val.0, "_cookies")?;
            let Some(d_val) = d_opt else {
                _interp.assign_attr(
                    self_val.0.clone(),
                    "_cookies",
                    Value::dict(PyDict::default()),
                )?;
                return Ok(Value::none());
            };
            let d_str = d_val.as_str().unwrap_or_default().to_string();
            let d_key = PyKey::str_from(&d_str);
            let Some(p_val) = p_opt else {
                let removed = cookies.dict_shift_remove(&d_key)?;
                if removed.is_none() {
                    return Err(PyError::named("KeyError", format!("{d_str:?}")));
                }
                return Ok(Value::none());
            };
            let p_str = p_val.as_str().unwrap_or_default().to_string();
            let p_key = PyKey::str_from(&p_str);
            let dom_dict = cookies
                .as_dict()
                .and_then(|d| d.get(&d_key).cloned())
                .ok_or_else(|| PyError::named("KeyError", format!("{d_str:?}")))?;
            let Some(n_val) = n_opt else {
                let removed = dom_dict.dict_shift_remove(&p_key)?;
                if removed.is_none() {
                    return Err(PyError::named("KeyError", format!("{p_str:?}")));
                }
                return Ok(Value::none());
            };
            let n_str = n_val.as_str().unwrap_or_default().to_string();
            let n_key = PyKey::str_from(&n_str);
            let path_dict = dom_dict
                .as_dict()
                .and_then(|d| d.get(&p_key).cloned())
                .ok_or_else(|| PyError::named("KeyError", format!("{p_str:?}")))?;
            let removed = path_dict.dict_shift_remove(&n_key)?;
            if removed.is_none() {
                return Err(PyError::named("KeyError", format!("{n_str:?}")));
            }
            Ok(Value::none())
        }

        fn clear_session_cookies(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_cookies_lock(_interp, self_val.0, |interp| {
                let all = interp.collect_iterable(self_val.0)?;
                for c in all {
                    if get_attr_truthy(interp, &c, "discard")? {
                        let d = interp.get_attr(&c, "domain")?;
                        let p = interp.get_attr(&c, "path")?;
                        let n = interp.get_attr(&c, "name")?;
                        call_method(interp, self_val.0, "clear", &[d, p, n])?;
                    }
                }
                Ok(Value::none())
            })
        }

        fn clear_expired_cookies(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_cookies_lock(_interp, self_val.0, |interp| {
                let now = Value::float(now_unix_secs());
                let all = interp.collect_iterable(self_val.0)?;
                for c in all {
                    let expired =
                        call_method(interp, &c, "is_expired", std::slice::from_ref(&now))?;
                    if interp.truthy_value(&expired)? {
                        let d = interp.get_attr(&c, "domain")?;
                        let p = interp.get_attr(&c, "path")?;
                        let n = interp.get_attr(&c, "name")?;
                        call_method(interp, self_val.0, "clear", &[d, p, n])?;
                    }
                }
                Ok(Value::none())
            })
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cookies = _interp.get_attr(self_val.0, "_cookies")?;
            make_deepvalues_iter(_interp, cookies)
        }

        fn __len__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let all = _interp.collect_iterable(self_val.0)?;
            Ok(Value::int(all.len() as i64))
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls = value_class(self_val.0);
            let cls_name = _interp
                .get_attr(&cls, "__name__")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "CookieJar".to_string());
            let all = _interp.collect_iterable(self_val.0)?;
            let mut parts = Vec::with_capacity(all.len());
            for c in &all {
                parts.push(render_value_repr(_interp, c)?);
            }
            Ok(Value::string(format!("<{cls_name}[{}]>", parts.join(", "))))
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls = value_class(self_val.0);
            let cls_name = _interp
                .get_attr(&cls, "__name__")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "CookieJar".to_string());
            let all = _interp.collect_iterable(self_val.0)?;
            let mut parts = Vec::with_capacity(all.len());
            for c in &all {
                let s = call_pos(_interp, Value::builtin_function("str"), std::slice::from_ref(c))?;
                parts.push(s.as_str().unwrap_or_default().to_string());
            }
            Ok(Value::string(format!("<{cls_name}[{}]>", parts.join(", "))))
        }
    }

    // ── FileCookieJar ────────────────────────────────────────────────────────

    class FileCookieJar("CookieJar") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] filename: OptValueRef<'_>,
            #[default(false.into())] delayload: PyBool,
            #[default(OptionalArg::Omitted)] policy: OptValueRef<'_>,
        ) -> Result<Value> {
            let pol_arg = match policy.as_value() {
                Some(v) => v.clone(),
                None => Value::none(),
            };
            let cj_cls = mod_attr(_interp, "CookieJar")?;
            let cj_init = _interp.get_attr(&cj_cls, "__init__")?;
            call_pos(_interp, cj_init, &[self_val.0.clone(), pol_arg])?;

            let fname_val = match filename.as_value() {
                Some(v) if !v.is_none() => {
                    let os_mod = _interp.load_module("os")?;
                    call_method(_interp, &os_mod, "fspath", std::slice::from_ref(v))?
                }
                _ => Value::none(),
            };
            _interp.assign_attr(self_val.0.clone(), "filename", fname_val)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "delayload",
                Value::bool_(delayload.0),
            )?;
            Ok(Value::none())
        }

        fn save(
            #[positional_only] _self: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] _filename: OptValueRef<'_>,
            #[default(false.into())] _ignore_discard: PyBool,
            #[default(false.into())] _ignore_expires: PyBool,
        ) -> Result<Value> {
            Err(PyError::named("NotImplementedError", ""))
        }

        fn load(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] filename: OptValueRef<'_>,
            #[default(false.into())] ignore_discard: PyBool,
            #[default(false.into())] ignore_expires: PyBool,
        ) -> Result<Value> {
            let fname = resolve_jar_filename(_interp, self_val.0, filename)?;
            let f = call_pos(
                _interp,
                Value::builtin_function("open"),
                &[Value::string(&fname)],
            )?;
            let res = call_method(
                _interp,
                self_val.0,
                "_really_load",
                &[
                    f.clone(),
                    Value::string(&fname),
                    Value::bool_(ignore_discard.0),
                    Value::bool_(ignore_expires.0),
                ],
            );
            let _ = call_method(_interp, &f, "close", &[]);
            res?;
            Ok(Value::none())
        }

        fn revert(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] filename: OptValueRef<'_>,
            #[default(false.into())] ignore_discard: PyBool,
            #[default(false.into())] ignore_expires: PyBool,
        ) -> Result<Value> {
            let fname = resolve_jar_filename(_interp, self_val.0, filename)?;
            with_cookies_lock(_interp, self_val.0, |interp| {
                let backup = snapshot_cookies_dict(&interp.get_attr(self_val.0, "_cookies")?);
                interp.assign_attr(
                    self_val.0.clone(),
                    "_cookies",
                    Value::dict(PyDict::default()),
                )?;
                let res = call_method(
                    interp,
                    self_val.0,
                    "load",
                    &[
                        Value::string(&fname),
                        Value::bool_(ignore_discard.0),
                        Value::bool_(ignore_expires.0),
                    ],
                );
                if let Err(err) = res {
                    if is_exception(interp, &err, "OSError") {
                        let _ = interp.assign_attr(self_val.0.clone(), "_cookies", backup);
                    }
                    return Err(err);
                }
                Ok(Value::none())
            })
        }
    }

    // ── MozillaCookieJar ─────────────────────────────────────────────────────

    class MozillaCookieJar("FileCookieJar") {
        fn save(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] filename: OptValueRef<'_>,
            #[default(false.into())] ignore_discard: PyBool,
            #[default(false.into())] ignore_expires: PyBool,
        ) -> Result<Value> {
            let fname = resolve_jar_filename(_interp, self_val.0, filename)?;
            let header = mod_attr(_interp, "NETSCAPE_HEADER_TEXT")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| NETSCAPE_HEADER_TEXT.to_string());
            let now = now_unix_secs();
            let mut out = String::from(&header);
            for cookie in _interp.collect_iterable(self_val.0)? {
                if should_skip_cookie(_interp, &cookie, ignore_discard.0, ignore_expires.0, now)? {
                    continue;
                }
                let mut domain = _interp
                    .get_attr(&cookie, "domain")?
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let initial_dot = if domain.starts_with('.') {
                    "TRUE"
                } else {
                    "FALSE"
                };
                let path = _interp
                    .get_attr(&cookie, "path")?
                    .as_str()
                    .unwrap_or("/")
                    .to_string();
                let secure = if get_attr_truthy(_interp, &cookie, "secure")? {
                    "TRUE"
                } else {
                    "FALSE"
                };
                let expires_val = _interp.get_attr(&cookie, "expires")?;
                let expires_str = if expires_val.is_none() {
                    String::new()
                } else if let Some(i) = expires_val.as_int() {
                    i.to_string()
                } else if let Some(fl) = value_as_f64(&expires_val) {
                    (fl as i64).to_string()
                } else {
                    String::new()
                };
                let name = _interp
                    .get_attr(&cookie, "name")?
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let val_obj = _interp.get_attr(&cookie, "value")?;
                let (col_name, col_val) = if let Some(vs) = val_obj.as_str() {
                    (name, vs.to_string())
                } else {
                    (String::new(), name)
                };
                let has_ho = call_method(
                    _interp,
                    &cookie,
                    "has_nonstandard_attr",
                    &[Value::string(HTTPONLY_ATTR)],
                )?;
                if _interp.truthy_value(&has_ho)? {
                    domain = format!("{HTTPONLY_PREFIX}{domain}");
                }
                out.push_str(&format!(
                    "{domain}\t{initial_dot}\t{path}\t{secure}\t{expires_str}\t{col_name}\t{col_val}\n"
                ));
            }
            std::fs::write(&fname, out.as_bytes())
                .map_err(|e| PyError::named("OSError", format!("{e}")))?;
            Ok(Value::none())
        }

        fn _really_load(
            #[positional_only] self_val: PyValueRef<'_>,
            f: PyValue,
            filename: PyPath,
            ignore_discard: PyBool,
            ignore_expires: PyBool,
        ) -> Result<Value> {
            let content = read_all_text_from_file(_interp, &f.0)?;
            let mut lines = content.split('\n');
            let first_line = lines.next().unwrap_or("");
            let magic_rgx = mod_attr(_interp, "NETSCAPE_MAGIC_RGX")?;
            let magic_m =
                call_method(_interp, &magic_rgx, "match", &[Value::string(first_line)])?;
            if magic_m.is_none() {
                return Err(raise_load_error(
                    _interp,
                    format!(
                        "{:?} does not look like a Netscape format cookies file",
                        filename.as_path().display().to_string()
                    ),
                ));
            }
            let now = now_unix_secs();
            for raw_line in lines {
                let line = raw_line.trim_end_matches('\r');
                let mut rest_dict = PyDict::default();
                let effective = if let Some(stripped) = line.strip_prefix(HTTPONLY_PREFIX) {
                    rest_dict.insert(PyKey::str_from(HTTPONLY_ATTR), Value::string(""));
                    stripped
                } else {
                    line
                };
                let trimmed = effective.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('$') {
                    continue;
                }
                let cols: Vec<&str> = effective.split('\t').collect();
                if cols.len() != 7 {
                    let _ = warn_unhandled_exception_impl(_interp);
                    return Err(raise_load_error(
                        _interp,
                        format!(
                            "invalid Netscape format cookies file {:?}: {line:?}",
                            filename.as_path().display().to_string()
                        ),
                    ));
                }
                let domain = cols[0].to_string();
                let domain_specified = cols[1] == "TRUE";
                let path = cols[2].to_string();
                let secure = cols[3] == "TRUE";
                let initial_dot = domain.starts_with('.');
                if domain_specified != initial_dot {
                    let _ = warn_unhandled_exception_impl(_interp);
                    return Err(raise_load_error(
                        _interp,
                        format!(
                            "invalid Netscape format cookies file {:?}: {line:?}",
                            filename.as_path().display().to_string()
                        ),
                    ));
                }
                let (expires, discard) = if cols[4].is_empty() {
                    (Value::none(), true)
                } else {
                    (Value::string(cols[4]), false)
                };
                let (name, value) = if cols[5].is_empty() {
                    (Value::string(cols[6]), Value::none())
                } else {
                    (Value::string(cols[5]), Value::string(cols[6]))
                };
                let cookie = construct_cookie(
                    _interp,
                    Value::int(0),
                    name,
                    value,
                    Value::none(),
                    false,
                    Value::string(domain),
                    domain_specified,
                    initial_dot,
                    Value::string(path),
                    false,
                    secure,
                    expires,
                    discard,
                    Value::none(),
                    Value::none(),
                    Value::dict(rest_dict),
                )?;
                if should_skip_cookie(
                    _interp,
                    &cookie,
                    ignore_discard.0,
                    ignore_expires.0,
                    now,
                )? {
                    continue;
                }
                call_method(_interp, self_val.0, "set_cookie", &[cookie])?;
            }
            Ok(Value::none())
        }
    }

    // ── LWPCookieJar ─────────────────────────────────────────────────────────

    class LWPCookieJar("FileCookieJar") {
        fn as_lwp_str(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(true.into())] ignore_discard: PyBool,
            #[default(true.into())] ignore_expires: PyBool,
        ) -> Result<Value> {
            let now = now_unix_secs();
            let mut lines = Vec::new();
            for cookie in _interp.collect_iterable(self_val.0)? {
                if should_skip_cookie(_interp, &cookie, ignore_discard.0, ignore_expires.0, now)? {
                    continue;
                }
                let s = lwp_cookie_str_impl(_interp, &cookie)?;
                let ss = s.as_str().unwrap_or_default();
                lines.push(format!("Set-Cookie3: {ss}\n"));
            }
            Ok(Value::string(lines.concat()))
        }

        fn save(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] filename: OptValueRef<'_>,
            #[default(false.into())] ignore_discard: PyBool,
            #[default(false.into())] ignore_expires: PyBool,
        ) -> Result<Value> {
            let fname = resolve_jar_filename(_interp, self_val.0, filename)?;
            let body = call_method(
                _interp,
                self_val.0,
                "as_lwp_str",
                &[Value::bool_(ignore_discard.0), Value::bool_(ignore_expires.0)],
            )?;
            let body_str = body.as_str().unwrap_or_default();
            let full = format!("#LWP-Cookies-2.0\n{body_str}");
            std::fs::write(&fname, full.as_bytes())
                .map_err(|e| PyError::named("OSError", format!("{e}")))?;
            Ok(Value::none())
        }

        fn _really_load(
            #[positional_only] self_val: PyValueRef<'_>,
            f: PyValue,
            filename: PyPath,
            ignore_discard: PyBool,
            ignore_expires: PyBool,
        ) -> Result<Value> {
            const BOOLEAN_ATTRS: [&str; 5] = [
                "port_spec",
                "path_spec",
                "domain_dot",
                "secure",
                "discard",
            ];
            const VALUE_ATTRS: [&str; 7] = [
                "version",
                "port",
                "path",
                "domain",
                "expires",
                "comment",
                "commenturl",
            ];

            let magic = call_method(_interp, &f.0, "readline", &[])?;
            let magic_re = _interp.get_attr(self_val.0, "magic_re")?;
            let magic_m = call_method(_interp, &magic_re, "search", &[magic])?;
            if magic_m.is_none() {
                return Err(raise_load_error(
                    _interp,
                    format!(
                        "{:?} does not look like a Set-Cookie3 (LWP) format file",
                        filename.as_path().display().to_string()
                    ),
                ));
            }
            let now = now_unix_secs();
            let content = read_all_text_from_file(_interp, &f.0)?;
            for raw_line in content.lines() {
                let Some(rest_str) = raw_line.strip_prefix("Set-Cookie3:") else {
                    continue;
                };
                let trimmed = rest_str.trim();
                let words = split_header_words_impl(
                    _interp,
                    &Value::list(vec![Value::string(trimmed)]),
                )?;
                for data_val in _interp.collect_iterable(&words)? {
                    let data = _interp.collect_iterable(&data_val)?;
                    if data.is_empty() {
                        continue;
                    }
                    let first = _interp.collect_iterable(&data[0])?;
                    if first.len() != 2 {
                        continue;
                    }
                    let name = first[0].clone();
                    let value = first[1].clone();

                    let mut standard = PyDict::default();
                    for k in BOOLEAN_ATTRS {
                        standard.insert(PyKey::str_from(k), Value::bool_(false));
                    }
                    let mut rest_dict = PyDict::default();
                    for pair_val in data.iter().skip(1) {
                        let pair = _interp.collect_iterable(pair_val)?;
                        if pair.len() != 2 {
                            continue;
                        }
                        let mut k = pair[0].as_str().unwrap_or_default().to_string();
                        let v = pair[1].clone();
                        let lc = k.to_lowercase();
                        if VALUE_ATTRS.contains(&lc.as_str()) || BOOLEAN_ATTRS.contains(&lc.as_str())
                        {
                            k = lc;
                        }
                        if BOOLEAN_ATTRS.contains(&k.as_str()) {
                            let bv = if v.is_none() { Value::bool_(true) } else { v };
                            standard.insert(PyKey::str_from(&k), bv);
                        } else if VALUE_ATTRS.contains(&k.as_str()) {
                            standard.insert(PyKey::str_from(&k), v);
                        } else {
                            rest_dict.insert(PyKey::str_from(&k), v);
                        }
                    }

                    let get_h = |key: &str| -> Value {
                        standard
                            .get(&PyKey::str_from(key))
                            .cloned()
                            .unwrap_or_else(Value::none)
                    };
                    let mut expires = get_h("expires");
                    let mut discard = _interp.truthy_value(&get_h("discard"))?;
                    if !expires.is_none() {
                        expires = iso2time_impl(_interp, &expires)?;
                    }
                    if expires.is_none() {
                        discard = true;
                    }
                    let domain_val = get_h("domain");
                    let domain_str = domain_val.as_str().unwrap_or_default().to_string();
                    let domain_specified = domain_str.starts_with('.');
                    let port_spec = _interp.truthy_value(&get_h("port_spec"))?;
                    let domain_dot = _interp.truthy_value(&get_h("domain_dot"))?;
                    let path_spec = _interp.truthy_value(&get_h("path_spec"))?;
                    let secure = _interp.truthy_value(&get_h("secure"))?;

                    let cookie = construct_cookie(
                        _interp,
                        get_h("version"),
                        name,
                        value,
                        get_h("port"),
                        port_spec,
                        domain_val,
                        domain_specified,
                        domain_dot,
                        get_h("path"),
                        path_spec,
                        secure,
                        expires,
                        discard,
                        get_h("comment"),
                        get_h("commenturl"),
                        Value::dict(rest_dict),
                    )?;
                    if should_skip_cookie(
                        _interp,
                        &cookie,
                        ignore_discard.0,
                        ignore_expires.0,
                        now,
                    )? {
                        continue;
                    }
                    call_method(_interp, self_val.0, "set_cookie", &[cookie])?;
                }
            }
            Ok(Value::none())
        }
    }
}
