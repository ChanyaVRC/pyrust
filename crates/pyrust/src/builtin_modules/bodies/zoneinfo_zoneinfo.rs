// `zoneinfo._zoneinfo` — 100% native-Rust port of CPython 3.12.3's
// `Lib/zoneinfo/_zoneinfo.py` (issue #3975).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBool, PyInt, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr};
use crate::value::{PyModule, Value};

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

fn days_before_year(year: i64) -> i64 {
    let y = year - 1;
    y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

const DAYS_BEFORE_MONTH: [i64; 13] = [0, 0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];

fn parse_hms_delta(s: &str) -> Result<i64> {
    let (sign, rest) = if let Some(r) = s.strip_prefix('-') {
        (-1i64, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (1i64, r)
    } else {
        (1i64, s)
    };
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return Err(PyError::named(
            "ValueError",
            format!("Invalid time offset: {s}"),
        ));
    }
    let h: i64 = parts[0]
        .parse()
        .map_err(|_| PyError::named("ValueError", format!("Invalid hour in {s}")))?;
    let m: i64 = if parts.len() >= 2 {
        parts[1]
            .parse()
            .map_err(|_| PyError::named("ValueError", format!("Invalid minute in {s}")))?
    } else {
        0
    };
    let sec: i64 = if parts.len() == 3 {
        parts[2]
            .parse()
            .map_err(|_| PyError::named("ValueError", format!("Invalid second in {s}")))?
    } else {
        0
    };
    Ok(sign * (h * 3600 + m * 60 + sec))
}

fn parse_transition_time_impl(time_str: &str) -> Result<(i64, i64, i64)> {
    let parts: Vec<&str> = time_str.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return Err(PyError::named(
            "ValueError",
            format!("Invalid transition time: {time_str}"),
        ));
    }
    let h: i64 = parts[0]
        .parse()
        .map_err(|_| PyError::named("ValueError", "Invalid transition hour"))?;
    let m: i64 = if parts.len() >= 2 {
        parts[1]
            .parse()
            .map_err(|_| PyError::named("ValueError", "Invalid transition minute"))?
    } else {
        0
    };
    let s: i64 = if parts.len() == 3 {
        parts[2]
            .parse()
            .map_err(|_| PyError::named("ValueError", "Invalid transition second"))?
    } else {
        0
    };
    Ok((h, m, s))
}

fn parse_dst_start_end_impl(interp: &mut Interpreter, dststr: &str) -> Result<Value> {
    let (date_part, time_part) = match dststr.split_once('/') {
        Some((d, t)) => (d, Some(t)),
        None => (dststr, None),
    };
    let (hour, minute, second) = match time_part {
        Some(t) => parse_transition_time_impl(t)?,
        None => (2, 0, 0),
    };
    let sub = interp.load_module("zoneinfo._zoneinfo")?;
    if let Some(rest) = date_part.strip_prefix('M') {
        let nums: Vec<&str> = rest.split('.').collect();
        if nums.len() != 3 {
            return Err(PyError::named(
                "ValueError",
                format!("Invalid M-rule: {date_part}"),
            ));
        }
        let m: i64 = nums[0]
            .parse()
            .map_err(|_| PyError::named("ValueError", "Invalid month"))?;
        let w: i64 = nums[1]
            .parse()
            .map_err(|_| PyError::named("ValueError", "Invalid week"))?;
        let d: i64 = nums[2]
            .parse()
            .map_err(|_| PyError::named("ValueError", "Invalid weekday"))?;
        let cls = interp.get_attr(&sub, "_CalendarOffset")?;
        return call_pos(
            interp,
            cls,
            &[
                Value::int(m),
                Value::int(w),
                Value::int(d),
                Value::int(hour),
                Value::int(minute),
                Value::int(second),
            ],
        );
    }
    let (julian, num_str) = if let Some(rest) = date_part.strip_prefix('J') {
        (true, rest)
    } else {
        (false, date_part)
    };
    let d: i64 = num_str
        .parse()
        .map_err(|_| PyError::named("ValueError", format!("Invalid day offset: {date_part}")))?;
    let cls = interp.get_attr(&sub, "_DayOffset")?;
    call_pos(
        interp,
        cls,
        &[
            Value::int(d),
            Value::bool_(julian),
            Value::int(hour),
            Value::int(minute),
            Value::int(second),
        ],
    )
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let bisect_mod = interp.load_module("bisect")?;
    let calendar_mod = interp.load_module("calendar")?;
    let collections_mod = interp.load_module("collections")?;
    let functools_mod = interp.load_module("functools")?;
    let re_mod = interp.load_module("re")?;
    let weakref_mod = interp.load_module("weakref")?;

    let dt_mod = interp.load_module("datetime")?;
    let datetime_cls = interp.get_attr(&dt_mod, "datetime")?;
    let timedelta_cls = interp.get_attr(&dt_mod, "timedelta")?;
    let tzinfo_cls = interp.get_attr(&dt_mod, "tzinfo")?;

    let epoch = call_pos(
        interp,
        datetime_cls.clone(),
        &[Value::int(1970), Value::int(1), Value::int(1)],
    )?;

    let common_mod = interp.load_module("zoneinfo._common")?;
    let tzpath_mod = interp.load_module("zoneinfo._tzpath")?;
    let zi_mod = interp.load_module("zoneinfo")?;
    let zoneinfo_cls = interp.get_attr(&zi_mod, "ZoneInfo")?;

    let lru_cache = interp.get_attr(&functools_mod, "lru_cache")?;
    let raw_load_td = module
        .borrow()
        .get_attr_value("_load_timedelta")
        .unwrap_or_else(|| Value::builtin_function("zoneinfo._zoneinfo._load_timedelta"));
    let dec = call_pos(interp, lru_cache, &[])?;
    let wrapped_load_td = call_pos(interp, dec, &[raw_load_td])?;

    let ttinfo_cls = module
        .borrow()
        .get_attr_value("_ttinfo")
        .ok_or_else(|| PyError::runtime("zoneinfo._zoneinfo missing _ttinfo".to_string()))?;
    let no_ttinfo = call_pos(
        interp,
        ttinfo_cls,
        &[Value::none(), Value::none(), Value::none()],
    )?;

    let mut m = module.borrow_mut();
    m.insert_attr("bisect".to_string(), bisect_mod);
    m.insert_attr("calendar".to_string(), calendar_mod);
    m.insert_attr("collections".to_string(), collections_mod);
    m.insert_attr("functools".to_string(), functools_mod);
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("weakref".to_string(), weakref_mod);
    m.insert_attr("datetime".to_string(), datetime_cls);
    m.insert_attr("timedelta".to_string(), timedelta_cls);
    m.insert_attr("tzinfo".to_string(), tzinfo_cls);
    m.insert_attr("_common".to_string(), common_mod);
    m.insert_attr("_tzpath".to_string(), tzpath_mod);
    m.insert_attr("EPOCH".to_string(), epoch);
    m.insert_attr("EPOCHORDINAL".to_string(), Value::int(719_163));
    m.insert_attr("ZoneInfo".to_string(), zoneinfo_cls);
    m.insert_attr("_load_timedelta".to_string(), wrapped_load_td);
    m.insert_attr("_NO_TTINFO".to_string(), no_ttinfo);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("zoneinfo"),
    }

    fn _load_timedelta(seconds: PyInt<'_>) -> Result<Value> {
        let dt_mod = _interp.load_module("datetime")?;
        let td_cls = _interp.get_attr(&dt_mod, "timedelta")?;
        let secs = seconds.as_i64().unwrap_or(0);
        call_kw(_interp, td_cls, &[], &[("seconds", Value::int(secs))])
    }

    fn _post_epoch_days_before_year(year: PyInt<'_>) -> Result<Value> {
        let y = year.as_i64().unwrap_or(1970);
        let days = days_before_year(y) - 719_163;
        Ok(Value::int(days))
    }

    class _ttinfo {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            utcoff: PyValue,
            dstoff: PyValue,
            tzname: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "utcoff", utcoff.0)?;
            _interp.assign_attr(self_val.0.clone(), "dstoff", dstoff.0)?;
            _interp.assign_attr(self_val.0.clone(), "tzname", tzname.0)?;
            Ok(Value::none())
        }

        fn __eq__(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            let Ok(ou) = _interp.get_attr(&other.0, "utcoff") else {
                return Ok(Value::not_implemented());
            };
            let Ok(od) = _interp.get_attr(&other.0, "dstoff") else {
                return Ok(Value::not_implemented());
            };
            let Ok(on) = _interp.get_attr(&other.0, "tzname") else {
                return Ok(Value::not_implemented());
            };
            let su = _interp.get_attr(self_val.0, "utcoff")?;
            let sd = _interp.get_attr(self_val.0, "dstoff")?;
            let sn = _interp.get_attr(self_val.0, "tzname")?;
            let eq_u = _interp.eval_binary(su, crate::ast::BinaryOp::Eq, ou)?;
            let eq_d = _interp.eval_binary(sd, crate::ast::BinaryOp::Eq, od)?;
            let eq_n = _interp.eval_binary(sn, crate::ast::BinaryOp::Eq, on)?;
            Ok(Value::bool_(
                _interp.truthy_value(&eq_u)?
                    && _interp.truthy_value(&eq_d)?
                    && _interp.truthy_value(&eq_n)?,
            ))
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let su = _interp.get_attr(self_val.0, "utcoff")?;
            let sd = _interp.get_attr(self_val.0, "dstoff")?;
            let sn = _interp.get_attr(self_val.0, "tzname")?;
            let u = render_value_repr(_interp, &su)?;
            let d = render_value_repr(_interp, &sd)?;
            let n = render_value_repr(_interp, &sn)?;
            Ok(Value::string(format!("_ttinfo({u}, {d}, {n})")))
        }
    }

    class _DayOffset {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            d: PyInt<'_>,
            julian: PyBool,
            #[default(2i64.into())] hour: PyInt<'_>,
            #[default(0i64.into())] minute: PyInt<'_>,
            #[default(0i64.into())] second: PyInt<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "d", Value::int(d.as_i64().unwrap_or(0)))?;
            _interp.assign_attr(self_val.0.clone(), "julian", Value::bool_(julian.0))?;
            _interp.assign_attr(self_val.0.clone(), "hour", Value::int(hour.as_i64().unwrap_or(2)))?;
            _interp.assign_attr(self_val.0.clone(), "minute", Value::int(minute.as_i64().unwrap_or(0)))?;
            _interp.assign_attr(self_val.0.clone(), "second", Value::int(second.as_i64().unwrap_or(0)))?;
            Ok(Value::none())
        }

        fn year_to_epoch(#[positional_only] self_val: PyValueRef<'_>, year: PyInt<'_>) -> Result<Value> {
            let y = year.as_i64().unwrap_or(1970);
            let mut days = days_before_year(y) - days_before_year(1970);
            let d = _interp.get_attr(self_val.0, "d")?.as_int().unwrap_or(0);
            let julian_v = _interp.get_attr(self_val.0, "julian")?;
            let julian = _interp.truthy_value(&julian_v)?;
            let hour = _interp.get_attr(self_val.0, "hour")?.as_int().unwrap_or(2);
            let minute = _interp.get_attr(self_val.0, "minute")?.as_int().unwrap_or(0);
            let second = _interp.get_attr(self_val.0, "second")?.as_int().unwrap_or(0);
            if julian {
                days += d - 1;
                if d >= 60 && is_leap_year(y) {
                    days += 1;
                }
            } else {
                days += d;
            }
            Ok(Value::int(days * 86400 + hour * 3600 + minute * 60 + second))
        }
    }

    class _CalendarOffset {
        constants {
            "_DAYS_BEFORE_MONTH" => Value::tuple(
                DAYS_BEFORE_MONTH.iter().map(|&d| Value::int(d)).collect()
            ),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            m: PyInt<'_>,
            w: PyInt<'_>,
            d: PyInt<'_>,
            #[default(2i64.into())] hour: PyInt<'_>,
            #[default(0i64.into())] minute: PyInt<'_>,
            #[default(0i64.into())] second: PyInt<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "m", Value::int(m.as_i64().unwrap_or(1)))?;
            _interp.assign_attr(self_val.0.clone(), "w", Value::int(w.as_i64().unwrap_or(1)))?;
            _interp.assign_attr(self_val.0.clone(), "d", Value::int(d.as_i64().unwrap_or(0)))?;
            _interp.assign_attr(self_val.0.clone(), "hour", Value::int(hour.as_i64().unwrap_or(2)))?;
            _interp.assign_attr(self_val.0.clone(), "minute", Value::int(minute.as_i64().unwrap_or(0)))?;
            _interp.assign_attr(self_val.0.clone(), "second", Value::int(second.as_i64().unwrap_or(0)))?;
            Ok(Value::none())
        }

        fn year_to_epoch(#[positional_only] self_val: PyValueRef<'_>, year: PyInt<'_>) -> Result<Value> {
            let y = year.as_i64().unwrap_or(1970);
            let m = _interp.get_attr(self_val.0, "m")?.as_int().unwrap_or(1) as usize;
            let w = _interp.get_attr(self_val.0, "w")?.as_int().unwrap_or(1);
            let d = _interp.get_attr(self_val.0, "d")?.as_int().unwrap_or(0);
            let hour = _interp.get_attr(self_val.0, "hour")?.as_int().unwrap_or(2);
            let minute = _interp.get_attr(self_val.0, "minute")?.as_int().unwrap_or(0);
            let second = _interp.get_attr(self_val.0, "second")?.as_int().unwrap_or(0);

            let month_days = [
                0i64,
                31,
                if is_leap_year(y) { 29 } else { 28 },
                31,
                30,
                31,
                30,
                31,
                31,
                30,
                31,
                30,
                31,
            ];
            let dim = *month_days.get(m).unwrap_or(&31);
            let mut yday_start = *DAYS_BEFORE_MONTH.get(m).unwrap_or(&0);
            if m > 2 && is_leap_year(y) {
                yday_start += 1;
            }
            let first_ord = days_before_year(y) + yday_start + 1;
            let first_wday = first_ord.rem_euclid(7);
            let mut day = 1 + (d - first_wday).rem_euclid(7) + (w - 1) * 7;
            if day > dim {
                day -= 7;
            }
            let days_since_epoch =
                days_before_year(y) + yday_start + (day - 1) - days_before_year(1970);
            Ok(Value::int(
                days_since_epoch * 86400 + hour * 3600 + minute * 60 + second,
            ))
        }
    }

    class _TZStr {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            std_abbr: PyValue,
            std_offset: PyValue,
            #[default(OptionalArg::Omitted)] dst_abbr: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] dst_offset: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] start: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] end: OptValueRef<'_>,
        ) -> Result<Value> {
            let sub = _interp.load_module("zoneinfo._zoneinfo")?;
            let tt_cls = _interp.get_attr(&sub, "_ttinfo")?;
            let load_td = _interp.get_attr(&sub, "_load_timedelta")?;

            let std_off_s = std_offset.0.as_int().unwrap_or(0);
            let std_td = call_pos(_interp, load_td.clone(), &[Value::int(std_off_s)])?;
            let zero_td = call_pos(_interp, load_td.clone(), &[Value::int(0)])?;
            let std_tt = call_pos(_interp, tt_cls.clone(), &[std_td, zero_td, std_abbr.0])?;
            _interp.assign_attr(self_val.0.clone(), "std", std_tt)?;

            let dst_abbr_v = dst_abbr.as_value().cloned().unwrap_or_else(Value::none);
            if !dst_abbr_v.is_none() {
                let dst_off_s = dst_offset
                    .as_value()
                    .and_then(Value::as_int)
                    .unwrap_or(std_off_s + 3600);
                let diff_s = dst_off_s - std_off_s;
                let dst_td = call_pos(_interp, load_td.clone(), &[Value::int(dst_off_s)])?;
                let diff_td = call_pos(_interp, load_td, &[Value::int(diff_s)])?;
                let dst_tt = call_pos(_interp, tt_cls, &[dst_td, diff_td.clone(), dst_abbr_v])?;
                _interp.assign_attr(self_val.0.clone(), "dst", dst_tt)?;
                _interp.assign_attr(self_val.0.clone(), "dst_diff", diff_td)?;
            } else {
                _interp.assign_attr(self_val.0.clone(), "dst", Value::none())?;
                _interp.assign_attr(self_val.0.clone(), "dst_diff", Value::none())?;
            }
            _interp.assign_attr(
                self_val.0.clone(),
                "start",
                start.as_value().cloned().unwrap_or_else(Value::none),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "end",
                end.as_value().cloned().unwrap_or_else(Value::none),
            )?;
            Ok(Value::none())
        }

        fn transitions(#[positional_only] self_val: PyValueRef<'_>, year: PyInt<'_>) -> Result<Value> {
            let y = year.as_i64().unwrap_or(1970);
            let start = _interp.get_attr(self_val.0, "start")?;
            let end = _interp.get_attr(self_val.0, "end")?;
            let s_fn = _interp.get_attr(&start, "year_to_epoch")?;
            let e_fn = _interp.get_attr(&end, "year_to_epoch")?;
            let s_ts = call_pos(_interp, s_fn, &[Value::int(y)])?;
            let e_ts = call_pos(_interp, e_fn, &[Value::int(y)])?;
            Ok(Value::tuple(vec![s_ts, e_ts]))
        }
    }

    fn _parse_tz_delta(tz_delta: PyStr<'_>) -> Result<Value> {
        let secs = parse_hms_delta(&tz_delta.0)?;
        Ok(Value::int(-secs))
    }

    fn _parse_transition_time(time_str: PyStr<'_>) -> Result<Value> {
        let (h, m, s) = parse_transition_time_impl(&time_str.0)?;
        Ok(Value::tuple(vec![Value::int(h), Value::int(m), Value::int(s)]))
    }

    fn _parse_dst_start_end(dststr: PyStr<'_>) -> Result<Value> {
        parse_dst_start_end_impl(_interp, &dststr.0)
    }

    fn _parse_tz_str(tz_str: PyValue) -> Result<Value> {
        let s = match tz_str.0.kind() {
            crate::value::ValueKind::Bytes(b) => std::str::from_utf8(b)
                .map_err(|_| PyError::named("ValueError", "TZ string must be ASCII"))?
                .to_string(),
            crate::value::ValueKind::Str(s) => s.to_string(),
            _ => return Err(PyError::named("TypeError", "tz_str must be bytes or str")),
        };
        let mut parts = s.split(',');
        let main_part = parts.next().unwrap_or("");
        let start_part = parts.next();
        let end_part = parts.next();

        let bytes = main_part.as_bytes();
        let mut pos = 0usize;
        let read_abbr = |pos: &mut usize| -> Result<String> {
            if *pos < bytes.len() && bytes[*pos] == b'<' {
                *pos += 1;
                let start = *pos;
                while *pos < bytes.len() && bytes[*pos] != b'>' {
                    *pos += 1;
                }
                if *pos >= bytes.len() {
                    return Err(PyError::named("ValueError", "Unterminated quoted TZ abbr"));
                }
                let out = main_part[start..*pos].to_string();
                *pos += 1;
                Ok(out)
            } else {
                let start = *pos;
                while *pos < bytes.len() && bytes[*pos].is_ascii_alphabetic() {
                    *pos += 1;
                }
                Ok(main_part[start..*pos].to_string())
            }
        };
        let read_off = |pos: &mut usize| -> Option<String> {
            let start = *pos;
            while *pos < bytes.len()
                && (bytes[*pos].is_ascii_digit()
                    || bytes[*pos] == b'+'
                    || bytes[*pos] == b'-'
                    || bytes[*pos] == b':')
            {
                *pos += 1;
            }
            if *pos > start {
                Some(main_part[start..*pos].to_string())
            } else {
                None
            }
        };

        let std_abbr = read_abbr(&mut pos)?;
        let std_off_str = read_off(&mut pos)
            .ok_or_else(|| PyError::named("ValueError", format!("Invalid TZ string: {s}")))?;
        let std_offset = -parse_hms_delta(&std_off_str)?;

        let mut dst_abbr = Value::none();
        let mut dst_offset = Value::none();
        if pos < bytes.len() {
            let d_abbr = read_abbr(&mut pos)?;
            if !d_abbr.is_empty() {
                dst_abbr = Value::string(d_abbr);
                if let Some(d_off_str) = read_off(&mut pos) {
                    dst_offset = Value::int(-parse_hms_delta(&d_off_str)?);
                } else {
                    dst_offset = Value::int(std_offset + 3600);
                }
            }
        }

        let start_val = match start_part {
            Some(sp) => parse_dst_start_end_impl(_interp, sp)?,
            None => Value::none(),
        };
        let end_val = match end_part {
            Some(ep) => parse_dst_start_end_impl(_interp, ep)?,
            None => Value::none(),
        };

        let sub = _interp.load_module("zoneinfo._zoneinfo")?;
        let tzstr_cls = _interp.get_attr(&sub, "_TZStr")?;
        call_pos(
            _interp,
            tzstr_cls,
            &[
                Value::string(std_abbr),
                Value::int(std_offset),
                dst_abbr,
                dst_offset,
                start_val,
                end_val,
            ],
        )
    }
}
