// `tomllib._re` — 100% native-Rust port of CPython 3.12.3's
// `Lib/tomllib/_re.py` (issue #3975).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyStr, PyValue};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

const TIME_RE_STR: &str = r"([01][0-9]|2[0-3]):([0-5][0-9]):([0-5][0-9])(?:\.([0-9]{1,6})[0-9]*)?";

const RE_NUMBER_PATTERN: &str = r"
0
(?:
    x[0-9A-Fa-f](?:_?[0-9A-Fa-f])*   # hex
    |
    b[01](?:_?[01])*                 # bin
    |
    o[0-7](?:_?[0-7])*               # oct
)
|
[+-]?(?:0|[1-9](?:_?[0-9])*)         # dec, integer part
(?P<floatpart>
    (?:\.[0-9](?:_?[0-9])*)?         # optional fractional part
    (?:[eE][+-]?[0-9](?:_?[0-9])*)?  # optional exponent part
)
";

const RE_DATETIME_PATTERN: &str = r"
([0-9]{4})-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])  # date, e.g. 1988-10-27
(?:
    [Tt ]
    ([01][0-9]|2[0-3]):([0-5][0-9]):([0-5][0-9])(?:\.([0-9]{1,6})[0-9]*)?
    (?:([Zz])|([+-])([01][0-9]|2[0-3]):([0-5][0-9]))?  # optional time offset
)?
";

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
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn parse_micros(micros_val: &Value) -> Result<i64> {
    let Some(s) = micros_val.as_str() else {
        return Ok(0);
    };
    if s.is_empty() {
        return Ok(0);
    }
    let mut padded = String::with_capacity(6);
    padded.push_str(s);
    while padded.len() < 6 {
        padded.push('0');
    }
    padded
        .parse::<i64>()
        .map_err(|e| PyError::named("ValueError", format!("invalid microseconds: {e}")))
}

fn parse_int_field(val: &Value, name: &str) -> Result<i64> {
    let s = val
        .as_str()
        .ok_or_else(|| PyError::named("ValueError", format!("missing {name} group")))?;
    s.parse::<i64>()
        .map_err(|e| PyError::named("ValueError", format!("invalid {name}: {e}")))
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let future_mod = interp.load_module("__future__")?;
    let annotations = interp.get_attr(&future_mod, "annotations")?;

    let dt_mod = interp.load_module("datetime")?;
    let date_cls = interp.get_attr(&dt_mod, "date")?;
    let datetime_cls = interp.get_attr(&dt_mod, "datetime")?;
    let time_cls = interp.get_attr(&dt_mod, "time")?;
    let timedelta_cls = interp.get_attr(&dt_mod, "timedelta")?;
    let timezone_cls = interp.get_attr(&dt_mod, "timezone")?;
    let tzinfo_cls = interp.get_attr(&dt_mod, "tzinfo")?;

    let functools_mod = interp.load_module("functools")?;
    let lru_cache = interp.get_attr(&functools_mod, "lru_cache")?;

    let re_mod = interp.load_module("re")?;
    let re_compile = interp.get_attr(&re_mod, "compile")?;
    let re_verbose = interp.get_attr(&re_mod, "VERBOSE")?;

    let typing_mod = interp.load_module("typing")?;
    let any_val = interp.get_attr(&typing_mod, "Any")?;

    let types_mod = interp.load_module("tomllib._types")?;
    let parse_float = interp.get_attr(&types_mod, "ParseFloat")?;

    let re_number = call_kw(
        interp,
        re_compile.clone(),
        &[Value::string(RE_NUMBER_PATTERN)],
        &[("flags", re_verbose.clone())],
    )?;
    let re_localtime = call_pos(interp, re_compile.clone(), &[Value::string(TIME_RE_STR)])?;
    let re_datetime = call_kw(
        interp,
        re_compile,
        &[Value::string(RE_DATETIME_PATTERN)],
        &[("flags", re_verbose)],
    )?;

    // Wrap `cached_tz` with `functools.lru_cache(maxsize=None)` for exact CPython parity.
    let raw_cached_tz = module
        .borrow()
        .get_attr_value("cached_tz")
        .unwrap_or_else(|| Value::builtin_function("tomllib._re.cached_tz"));
    let lru_dec = call_kw(
        interp,
        lru_cache.clone(),
        &[],
        &[("maxsize", Value::none())],
    )?;
    let wrapped_cached_tz = call_pos(interp, lru_dec, &[raw_cached_tz])?;

    let mut m = module.borrow_mut();
    m.insert_attr("annotations".to_string(), annotations);
    m.insert_attr("date".to_string(), date_cls);
    m.insert_attr("datetime".to_string(), datetime_cls);
    m.insert_attr("time".to_string(), time_cls);
    m.insert_attr("timedelta".to_string(), timedelta_cls);
    m.insert_attr("timezone".to_string(), timezone_cls);
    m.insert_attr("tzinfo".to_string(), tzinfo_cls);
    m.insert_attr("lru_cache".to_string(), lru_cache);
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("Any".to_string(), any_val);
    m.insert_attr("ParseFloat".to_string(), parse_float);
    m.insert_attr("RE_NUMBER".to_string(), re_number);
    m.insert_attr("RE_LOCALTIME".to_string(), re_localtime);
    m.insert_attr("RE_DATETIME".to_string(), re_datetime);
    m.insert_attr("cached_tz".to_string(), wrapped_cached_tz);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("tomllib"),
        "_TIME_RE_STR" => Value::string(TIME_RE_STR),
    }

    fn cached_tz(hour_str: PyStr<'_>, minute_str: PyStr<'_>, sign_str: PyStr<'_>) -> Result<Value> {
        let sign: i64 = if &*sign_str.0 == "+" { 1 } else { -1 };
        let hours: i64 = hour_str
            .0
            .parse()
            .map_err(|e| PyError::named("ValueError", format!("invalid hour: {e}")))?;
        let minutes: i64 = minute_str
            .0
            .parse()
            .map_err(|e| PyError::named("ValueError", format!("invalid minute: {e}")))?;
        let dt_mod = _interp.load_module("datetime")?;
        let td_cls = _interp.get_attr(&dt_mod, "timedelta")?;
        let tz_cls = _interp.get_attr(&dt_mod, "timezone")?;
        let delta = call_kw(
            _interp,
            td_cls,
            &[],
            &[
                ("hours", Value::int(sign * hours)),
                ("minutes", Value::int(sign * minutes)),
            ],
        )?;
        call_pos(_interp, tz_cls, &[delta])
    }

    fn match_to_datetime(r#match: PyValue) -> Result<Value> {
        let groups_fn = _interp.get_attr(&r#match.0, "groups")?;
        let groups_val = call_pos(_interp, groups_fn, &[])?;
        let groups = _interp.collect_iterable(&groups_val)?;
        if groups.len() != 11 {
            return Err(PyError::named(
                "ValueError",
                format!("expected 11 regex groups, got {}", groups.len()),
            ));
        }
        let year = parse_int_field(&groups[0], "year")?;
        let month = parse_int_field(&groups[1], "month")?;
        let day = parse_int_field(&groups[2], "day")?;
        let dt_mod = _interp.load_module("datetime")?;
        if groups[3].is_none() {
            let date_cls = _interp.get_attr(&dt_mod, "date")?;
            return call_pos(
                _interp,
                date_cls,
                &[Value::int(year), Value::int(month), Value::int(day)],
            );
        }
        let hour = parse_int_field(&groups[3], "hour")?;
        let minute = parse_int_field(&groups[4], "minute")?;
        let sec = parse_int_field(&groups[5], "second")?;
        let micros = parse_micros(&groups[6])?;
        let tz = if _interp.truthy_value(&groups[8])? {
            let re_mod = _interp.load_module("tomllib._re")?;
            let cached_tz_fn = _interp.get_attr(&re_mod, "cached_tz")?;
            call_pos(
                _interp,
                cached_tz_fn,
                &[groups[9].clone(), groups[10].clone(), groups[8].clone()],
            )?
        } else if _interp.truthy_value(&groups[7])? {
            let tz_cls = _interp.get_attr(&dt_mod, "timezone")?;
            _interp.get_attr(&tz_cls, "utc")?
        } else {
            Value::none()
        };
        let datetime_cls = _interp.get_attr(&dt_mod, "datetime")?;
        call_kw(
            _interp,
            datetime_cls,
            &[
                Value::int(year),
                Value::int(month),
                Value::int(day),
                Value::int(hour),
                Value::int(minute),
                Value::int(sec),
                Value::int(micros),
            ],
            &[("tzinfo", tz)],
        )
    }

    fn match_to_localtime(r#match: PyValue) -> Result<Value> {
        let groups_fn = _interp.get_attr(&r#match.0, "groups")?;
        let groups_val = call_pos(_interp, groups_fn, &[])?;
        let groups = _interp.collect_iterable(&groups_val)?;
        if groups.len() != 4 {
            return Err(PyError::named(
                "ValueError",
                format!("expected 4 regex groups, got {}", groups.len()),
            ));
        }
        let hour = parse_int_field(&groups[0], "hour")?;
        let minute = parse_int_field(&groups[1], "minute")?;
        let sec = parse_int_field(&groups[2], "second")?;
        let micros = parse_micros(&groups[3])?;
        let dt_mod = _interp.load_module("datetime")?;
        let time_cls = _interp.get_attr(&dt_mod, "time")?;
        call_pos(
            _interp,
            time_cls,
            &[
                Value::int(hour),
                Value::int(minute),
                Value::int(sec),
                Value::int(micros),
            ],
        )
    }

    fn match_to_number(r#match: PyValue, parse_float: PyValue) -> Result<Value> {
        let group_fn = _interp.get_attr(&r#match.0, "group")?;
        let fp = call_pos(_interp, group_fn.clone(), &[Value::string("floatpart")])?;
        let full = call_pos(_interp, group_fn, &[])?;
        if _interp.truthy_value(&fp)? {
            call_pos(_interp, parse_float.0, &[full])
        } else {
            call_pos(_interp, Value::builtin_function("int"), &[full, Value::int(0)])
        }
    }
}
