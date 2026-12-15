//! Method bodies of `time` and `datetime` (`Modules/_datetimemodule.c`),
//! plus `tzinfo.fromutc` and the tz-aware `datetime` arithmetic they share.

use std::cmp::Ordering;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{
    Spec, arg_type_name, c_int, conversion_error, exact_varargs, no_args, one_arg, parse, receiver,
    str_text,
};
use super::calendar::{normalize_datetime, ymd_to_ord};
use super::iso_parse::{parse_isoformat_datetime, parse_isoformat_time};
use super::local::{
    EPOCH_SECONDS, Tm, datetime_from_timet_and_us, local_timezone_from_timestamp, local_to_seconds,
    now, object_to_timeval,
};
use super::methods::{
    CmpOp, build_struct_time, bytes_hash, cmp_result, descriptor_error, exact, format_ctime,
    invalid_iso, iso_date, month_is_sane, new_receiver, pickle_state, slot_arg, slot_self,
    strftime_format_arg, strftime_object, type_error, value_error,
};
use super::state::{
    ClassRc, Delta, Hms, Kind, Payload, Ymd, alloc, cached_hash, call, call_method,
    check_tzinfo_subclass, class_of, classes, datetime_of, delta_of, is_datetime, is_subclass,
    is_tzinfo, new_date, new_datetime_in, new_datetime_subclass, new_delta, new_time_in,
    normalize_delta, set_tzinfo_in_place, store_hash, time_of, tp_name, tzinfo_from_offset, utc,
    ymd_of,
};
use super::strftime::TimeTuple;
use super::tz::{Offset, OffsetKind, call_offset, call_tzname, format_utcoffset};

fn recv_time<'a>(
    name: &str,
    args: &'a [ExpandedCallArg],
) -> Result<(Value, Hms, &'a [ExpandedCallArg])> {
    let (this, rest) = receiver(args)?;
    let hms = time_of(this).ok_or_else(|| descriptor_error(name, "datetime.time", this))?;
    Ok((this.clone(), hms, rest))
}

fn recv_dt<'a>(
    name: &str,
    args: &'a [ExpandedCallArg],
) -> Result<(Value, Ymd, Hms, &'a [ExpandedCallArg])> {
    let (this, rest) = receiver(args)?;
    let (ymd, hms) =
        datetime_of(this).ok_or_else(|| descriptor_error(name, "datetime.datetime", this))?;
    Ok((this.clone(), ymd, hms, rest))
}

/// `type(value)` as a class object.
fn type_value(value: &Value) -> Result<Value> {
    class_of(value)
        .map(Value::py_class)
        .ok_or_else(|| type_error("expected an instance"))
}

/// `"%c"`-style DeprecationWarning from a native function (stacklevel 1).
fn warn_deprecated(interp: &mut Interpreter, message: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = crate::interpreter::lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("DeprecationWarning is missing".to_string()))?;
    call(
        interp,
        warn,
        vec![Value::string(message), category, Value::int(1)],
    )?;
    Ok(())
}

// ── Shared tz-aware helpers ─────────────────────────────────────────────────

/// `datetime.utcoffset()` (`call_utcoffset(tzinfo, self)`).
fn dt_offset(
    interp: &mut Interpreter,
    dt: &Value,
    hms: &Hms,
    kind: OffsetKind,
) -> Result<Option<Offset>> {
    call_offset(interp, &hms.tz(), kind, dt)
}

/// `add_datetime_timedelta(date, delta, factor)`.
pub(super) fn add_datetime_delta(
    interp: &mut Interpreter,
    dt: &Value,
    ymd: Ymd,
    hms: &Hms,
    delta: Delta,
    factor: i64,
) -> Result<Value> {
    let (mut year, mut month) = (ymd.year, ymd.month);
    let mut day = ymd.day + delta.days * factor;
    let mut hour = hms.hour;
    let mut minute = hms.minute;
    let mut second = hms.second + delta.seconds * factor;
    let mut us = hms.us + delta.us * factor;
    normalize_datetime(
        &mut year,
        &mut month,
        &mut day,
        &mut hour,
        &mut minute,
        &mut second,
        &mut us,
    )?;
    let cls = type_value(dt)?;
    let ymd = Ymd { year, month, day };
    new_datetime_subclass(interp, &cls, ymd, hour, minute, second, us, &hms.tz(), 0)
}

fn delta_sub(a: Delta, b: Delta) -> Delta {
    normalize_delta(a.days - b.days, a.seconds - b.seconds, a.us - b.us)
}

fn same_offset_object(a: &Option<Offset>, b: &Option<Offset>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.value.is_identical_to(&y.value),
        _ => false,
    }
}

/// `datetime - datetime`.
fn datetime_difference(
    interp: &mut Interpreter,
    left: &Value,
    lymd: Ymd,
    lhms: &Hms,
    right: &Value,
    rymd: Ymd,
    rhms: &Hms,
) -> Result<Delta> {
    let (off1, off2) = if lhms.same_tz(rhms) {
        (None, None)
    } else {
        let o1 = dt_offset(interp, left, lhms, OffsetKind::UtcOffset)?;
        let o2 = dt_offset(interp, right, rhms, OffsetKind::UtcOffset)?;
        if o1.is_some() != o2.is_some() {
            return Err(type_error(
                "can't subtract offset-naive and offset-aware datetimes",
            ));
        }
        (o1, o2)
    };
    let offdiff = match (&off1, &off2) {
        (Some(a), Some(b))
            if !same_offset_object(&off1, &off2) && a.delta.cmp(b.delta) != Ordering::Equal =>
        {
            Some(delta_sub(a.delta, b.delta))
        }
        _ => None,
    };
    let days =
        ymd_to_ord(lymd.year, lymd.month, lymd.day) - ymd_to_ord(rymd.year, rymd.month, rymd.day);
    let seconds = (lhms.hour - rhms.hour) * 3600
        + (lhms.minute - rhms.minute) * 60
        + (lhms.second - rhms.second);
    let us = lhms.us - rhms.us;
    let result = super::state::check_delta(normalize_delta(days, seconds, us))?;
    match offdiff {
        Some(diff) => super::state::check_delta(delta_sub(result, diff)),
        None => Ok(result),
    }
}

// ── tzinfo.fromutc ──────────────────────────────────────────────────────────

/// `tzinfo_fromutc(self, dt)`.
pub(super) fn tzinfo_fromutc(interp: &mut Interpreter, this: &Value, dt: &Value) -> Result<Value> {
    let Some((ymd, hms)) = datetime_of(dt) else {
        return Err(type_error("fromutc: argument must be a datetime"));
    };
    if !hms.tz().is_identical_to(this) {
        return Err(value_error("fromutc: dt.tzinfo is not self"));
    }
    let Some(off) = dt_offset(interp, dt, &hms, OffsetKind::UtcOffset)? else {
        return Err(value_error("fromutc: non-None utcoffset() result required"));
    };
    let Some(dst) = dt_offset(interp, dt, &hms, OffsetKind::Dst)? else {
        return Err(value_error("fromutc: non-None dst() result required"));
    };
    let delta = delta_sub(off.delta, dst.delta);
    let result = add_datetime_delta(interp, dt, ymd, &hms, delta, 1)?;
    let Some(dst) = call_offset(interp, &hms.tz(), OffsetKind::Dst, &result)? else {
        return Err(value_error(
            "fromutc: tz.dst() gave inconsistent results; cannot convert",
        ));
    };
    if dst.delta.is_zero() {
        return Ok(result);
    }
    let Some((rymd, rhms)) = datetime_of(&result) else {
        return Err(type_error("fromutc: result is not a datetime"));
    };
    add_datetime_delta(interp, &result, rymd, &rhms, dst.delta, 1)
}

// ── time ────────────────────────────────────────────────────────────────────

const TIME_KWS: &[&str] = &["hour", "minute", "second", "microsecond", "tzinfo", "fold"];

/// `"|iiiiO$i"` into `[h, m, s, us, fold]` and `tzinfo`.
fn parse_time_fields(
    interp: &mut Interpreter,
    spec: &Spec,
    args: &[ExpandedCallArg],
    fields: &mut [i64; 5],
    tzinfo: &mut Value,
) -> Result<()> {
    parse(spec, args, |i, v| {
        match i {
            4 => *tzinfo = v.clone(),
            5 => fields[4] = i64::from(c_int(interp, v)?),
            _ => fields[i] = i64::from(c_int(interp, v)?),
        }
        Ok(())
    })
}

pub(super) fn time_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: None,
        kwlist: TIME_KWS,
        min: 0,
        max: 5,
    };
    let (_, class, rest) = new_receiver("datetime.time", Kind::Time, args)?;
    let positional = rest.iter().filter(|a| a.name.is_none()).count();
    if (1..=2).contains(&positional) {
        let tzinfo = if positional == 2 {
            rest[1].value.clone()
        } else {
            Value::none()
        };
        if let Some(data) = pickle_state(&rest[0].value, 6, 0, |c| (c & 0x7f) < 24, "time")? {
            if !tzinfo.is_none() && !is_tzinfo(&tzinfo) {
                return Err(type_error("bad tzinfo state arg"));
            }
            let fold = i64::from(data[0] >> 7);
            let hms = Hms {
                hour: i64::from(data[0] & 0x7f),
                minute: i64::from(data[1]),
                second: i64::from(data[2]),
                us: (i64::from(data[3]) << 16) | (i64::from(data[4]) << 8) | i64::from(data[5]),
                fold,
                tzinfo: (!tzinfo.is_none()).then_some(tzinfo),
            };
            return alloc(&class, Payload::Time(hms));
        }
    }
    let mut fields = [0i64; 5];
    let mut tzinfo = Value::none();
    parse_time_fields(interp, &SPEC, rest, &mut fields, &mut tzinfo)?;
    new_time_in(
        &class, fields[0], fields[1], fields[2], fields[3], &tzinfo, fields[4],
    )
}

pub(super) fn time_field(args: &[ExpandedCallArg], field: impl Fn(&Hms) -> Value) -> Result<Value> {
    let (_, hms, _) = recv_time("hour", args)?;
    Ok(field(&hms))
}

pub(super) fn time_offset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    kind: OffsetKind,
) -> Result<Value> {
    let name = if kind == OffsetKind::Dst {
        "dst"
    } else {
        "utcoffset"
    };
    let (_, hms, rest) = recv_time(name, args)?;
    no_args(&format!("time.{name}"), rest)?;
    Ok(call_offset(interp, &hms.tz(), kind, &Value::none())?.map_or_else(Value::none, |o| o.value))
}

pub(super) fn time_tzname(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, hms, rest) = recv_time("tzname", args)?;
    no_args("time.tzname", rest)?;
    call_tzname(interp, &hms.tz(), &Value::none())
}

pub(super) fn time_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let hms = time_of(&this).ok_or_else(|| descriptor_error("__repr__", "datetime.time", &this))?;
    let name = tp_name(&this);
    let mut repr = if hms.us != 0 {
        format!(
            "{name}({}, {}, {}, {}",
            hms.hour, hms.minute, hms.second, hms.us
        )
    } else if hms.second != 0 {
        format!("{name}({}, {}, {}", hms.hour, hms.minute, hms.second)
    } else {
        format!("{name}({}, {}", hms.hour, hms.minute)
    };
    if let Some(tz) = &hms.tzinfo {
        repr.push_str(&format!(
            ", tzinfo={}",
            crate::interpreter::render_value_repr(interp, tz)?
        ));
    }
    if hms.fold != 0 {
        repr.push_str(&format!(", fold={}", hms.fold));
    }
    repr.push(')');
    Ok(Value::string(repr))
}

/// The time part of `isoformat()` for `timespec` (`None` = `"auto"`).
fn iso_time(hms: &Hms, timespec: Option<&str>) -> Result<String> {
    let (h, m, s, us) = (hms.hour, hms.minute, hms.second, hms.us);
    let spec = match timespec {
        None | Some("auto") => {
            if us == 0 {
                "seconds"
            } else {
                "microseconds"
            }
        }
        Some(other) => other,
    };
    Ok(match spec {
        "hours" => format!("{h:02}"),
        "minutes" => format!("{h:02}:{m:02}"),
        "seconds" => format!("{h:02}:{m:02}:{s:02}"),
        "milliseconds" => format!("{h:02}:{m:02}:{s:02}.{:03}", us / 1000),
        "microseconds" => format!("{h:02}:{m:02}:{s:02}.{us:06}"),
        _ => return Err(value_error("Unknown timespec value")),
    })
}

/// The `"s"` converter for `timespec`.
fn timespec_arg(spec: &Spec, index: usize, value: &Value) -> Result<String> {
    let text = str_text(value).ok_or_else(|| conversion_error(spec, index, "str", value))?;
    if text.contains('\0') {
        return Err(value_error("embedded null character"));
    }
    Ok(text)
}

fn time_isoformat_text(
    interp: &mut Interpreter,
    hms: &Hms,
    timespec: Option<&str>,
) -> Result<String> {
    let mut text = iso_time(hms, timespec)?;
    if let Some(tz) = &hms.tzinfo {
        text.push_str(&format_utcoffset(interp, ":", tz, &Value::none())?);
    }
    Ok(text)
}

pub(super) fn time_isoformat(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("isoformat"),
        kwlist: &["timespec"],
        min: 0,
        max: 1,
    };
    let (_, hms, rest) = recv_time("isoformat", args)?;
    let mut timespec = None;
    parse(&SPEC, rest, |i, v| {
        timespec = Some(timespec_arg(&SPEC, i, v)?);
        Ok(())
    })?;
    Ok(Value::string(time_isoformat_text(
        interp,
        &hms,
        timespec.as_deref(),
    )?))
}

pub(super) fn time_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let hms = time_of(&this).ok_or_else(|| descriptor_error("__str__", "datetime.time", &this))?;
    if exact(&this, Kind::Time) {
        return Ok(Value::string(time_isoformat_text(interp, &hms, None)?));
    }
    call_method(interp, &this, "isoformat", Vec::new())
}

pub(super) fn time_strftime(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, hms, rest) = recv_time("strftime", args)?;
    let format = strftime_format_arg(rest)?;
    // The year is forced to 1900 (`time_strftime`).
    let tt = TimeTuple {
        year: 1900,
        month: 1,
        day: 1,
        hour: hms.hour,
        minute: hms.minute,
        second: hms.second,
        wday: 0,
        yday: 1,
    };
    let text = strftime_object(interp, &format, &tt, &hms.tz(), &Value::none(), hms.us)?;
    Ok(Value::string(text))
}

pub(super) fn time_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let hms = time_of(&this).ok_or_else(|| descriptor_error("__hash__", "datetime.time", &this))?;
    if let Some(h) = cached_hash(&this) {
        return Ok(Value::int(h));
    }
    // CPython builds a fold-0 copy first; `time.utcoffset()` passes `None`
    // to the tzinfo either way.
    let offset = call_offset(interp, &hms.tz(), OffsetKind::UtcOffset, &Value::none())?;
    let h = match offset {
        None => bytes_hash(interp, &hms.bytes())?,
        Some(offset) => {
            let seconds = hms.hour * 3600 + hms.minute * 60 + hms.second;
            let temp = delta_sub(normalize_delta(0, seconds, hms.us), offset.delta);
            super::delta::hash(interp, super::state::check_delta(temp)?)?
        }
    };
    store_hash(&this, h);
    Ok(Value::int(h))
}

pub(super) fn time_compare(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: CmpOp,
) -> Result<Value> {
    let (this, other) = slot_arg(args)?;
    let Some(a) = time_of(&this) else {
        return Err(descriptor_error("__eq__", "datetime.time", &this));
    };
    let Some(b) = time_of(other) else {
        return Ok(Value::not_implemented());
    };
    if a.same_tz(&b) {
        return Ok(cmp_result(a.bytes().cmp(&b.bytes()), op));
    }
    let off1 = call_offset(interp, &a.tz(), OffsetKind::UtcOffset, &Value::none())?;
    let off2 = call_offset(interp, &b.tz(), OffsetKind::UtcOffset, &Value::none())?;
    let same = match (&off1, &off2) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            x.value.is_identical_to(&y.value) || x.delta.cmp(y.delta) == Ordering::Equal
        }
        _ => false,
    };
    if same {
        return Ok(cmp_result(a.bytes().cmp(&b.bytes()), op));
    }
    if let (Some(x), Some(y)) = (&off1, &off2) {
        let secs1 =
            a.hour * 3600 + a.minute * 60 + a.second - x.delta.days * 86_400 - x.delta.seconds;
        let secs2 =
            b.hour * 3600 + b.minute * 60 + b.second - y.delta.days * 86_400 - y.delta.seconds;
        let ordering = secs1.cmp(&secs2).then(a.us.cmp(&b.us));
        return Ok(cmp_result(ordering, op));
    }
    match op {
        CmpOp::Eq => Ok(Value::bool_(false)),
        CmpOp::Ne => Ok(Value::bool_(true)),
        _ => Err(type_error(
            "can't compare offset-naive and offset-aware times",
        )),
    }
}

pub(super) fn time_replace(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("replace"),
        kwlist: TIME_KWS,
        min: 0,
        max: 5,
    };
    let (this, hms, rest) = recv_time("replace", args)?;
    let mut fields = [hms.hour, hms.minute, hms.second, hms.us, hms.fold];
    let mut tzinfo = hms.tz();
    parse_time_fields(interp, &SPEC, rest, &mut fields, &mut tzinfo)?;
    if fields[4] != 0 && fields[4] != 1 {
        return Err(value_error("fold must be either 0 or 1"));
    }
    let class = class_of(&this).ok_or_else(|| type_error("replace() requires an instance"))?;
    new_time_in(
        &class, fields[0], fields[1], fields[2], fields[3], &tzinfo, fields[4],
    )
}

pub(super) fn time_fromisoformat(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    let arg = one_arg("time.fromisoformat", rest)?.clone();
    let Some(text) = str_text(&arg) else {
        return Err(type_error("fromisoformat: argument must be str"));
    };
    let bytes = text.as_bytes();
    let start = usize::from(bytes.first() == Some(&b'T'));
    let Some(parsed) = parse_isoformat_time(bytes, start, bytes.len() - start) else {
        return Err(invalid_iso(interp, &arg)?);
    };
    let tzinfo = tzinfo_from_offset(interp, parsed.offset)?;
    if let ValueKind::PyClass(class) = cls.kind()
        && super::state::is_exact(class, Kind::Time)
    {
        return new_time_in(
            class,
            parsed.hour,
            parsed.minute,
            parsed.second,
            parsed.microsecond,
            &tzinfo,
            0,
        );
    }
    call(
        interp,
        cls,
        vec![
            Value::int(parsed.hour),
            Value::int(parsed.minute),
            Value::int(parsed.second),
            Value::int(parsed.microsecond),
            tzinfo,
        ],
    )
}

/// `time_getstate(self, proto)`.
fn time_state(hms: &Hms, proto: i64) -> Value {
    let mut data = hms.bytes();
    if proto > 3 && hms.fold != 0 {
        data[0] |= 0x80;
    }
    let mut items = vec![Value::bytes(data.to_vec())];
    if let Some(tz) = &hms.tzinfo {
        items.push(tz.clone());
    }
    Value::tuple(items)
}

pub(super) fn time_reduce_ex(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, hms, rest) = recv_time("__reduce_ex__", args)?;
    let values = exact_varargs("__reduce_ex__", 1, rest)?;
    let proto = i64::from(c_int(interp, values[0])?);
    Ok(Value::tuple(vec![
        type_value(&this)?,
        time_state(&hms, proto),
    ]))
}

pub(super) fn time_reduce(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, hms, rest) = recv_time("__reduce__", args)?;
    no_args("time.__reduce__", rest)?;
    Ok(Value::tuple(vec![type_value(&this)?, time_state(&hms, 2)]))
}

// ── datetime ────────────────────────────────────────────────────────────────

const DATETIME_KWS: &[&str] = &[
    "year",
    "month",
    "day",
    "hour",
    "minute",
    "second",
    "microsecond",
    "tzinfo",
    "fold",
];

/// `"iii|iiiiO$i"`-style parsing into `[y, m, d, h, mi, s, us, fold]` and
/// `tzinfo`.
fn parse_datetime_fields(
    interp: &mut Interpreter,
    spec: &Spec,
    args: &[ExpandedCallArg],
    fields: &mut [i64; 8],
    tzinfo: &mut Value,
) -> Result<()> {
    parse(spec, args, |i, v| {
        match i {
            7 => *tzinfo = v.clone(),
            8 => fields[7] = i64::from(c_int(interp, v)?),
            _ => fields[i] = i64::from(c_int(interp, v)?),
        }
        Ok(())
    })
}

/// Register-window fast path for 3..=7 positional exact-int `datetime(...)`
/// (#4153). Any non-inline-int (`bool`, `__index__`, `BigInt`, `float`),
/// C `int` overflow, `tzinfo`/`fold`/pickle args, or non-`datetime` receiver
/// returns `Ok(None)` so `datetime_new` remains the single owner of every
/// diagnostic.
pub(super) fn datetime_new_fast(
    _interp: &mut Interpreter,
    class: &ClassRc,
    args: &[Value],
) -> Result<Option<Value>> {
    let len = args.len();
    if !(3..=7).contains(&len) || !is_subclass(class, Kind::DateTime) {
        return Ok(None);
    }
    let mut f = [0i64; 7];
    for (slot, arg) in f[..len].iter_mut().zip(args.iter()) {
        let Some(n) = arg.as_inline_int() else {
            return Ok(None);
        };
        if i32::try_from(n).is_err() {
            return Ok(None);
        }
        *slot = n;
    }
    new_datetime_in(
        class,
        Ymd {
            year: f[0],
            month: f[1],
            day: f[2],
        },
        f[3],
        f[4],
        f[5],
        f[6],
        &Value::none(),
        0,
    )
    .map(Some)
}

pub(super) fn datetime_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: None,
        kwlist: DATETIME_KWS,
        min: 3,
        max: 8,
    };
    let (_, class, rest) = new_receiver("datetime.datetime", Kind::DateTime, args)?;
    // Fast positional inline-int parse for 3..=7 arg `datetime(y, m, d, ...)`.
    // Matches only exact `TAG_INT` within C `int` range; any keyword, `bool`,
    // `__index__`, `BigInt`, `tzinfo`, `fold`, or pickle state falls through.
    let len = rest.len();
    if (3..=7).contains(&len) {
        let mut f = [0i64; 7];
        let mut all_inline_c_int = true;
        for (slot, arg) in f[..len].iter_mut().zip(rest.iter()) {
            if arg.name.is_some() {
                all_inline_c_int = false;
                break;
            }
            let Some(n) = arg.value.as_inline_int() else {
                all_inline_c_int = false;
                break;
            };
            if i32::try_from(n).is_err() {
                all_inline_c_int = false;
                break;
            }
            *slot = n;
        }
        if all_inline_c_int {
            return new_datetime_in(
                &class,
                Ymd {
                    year: f[0],
                    month: f[1],
                    day: f[2],
                },
                f[3],
                f[4],
                f[5],
                f[6],
                &Value::none(),
                0,
            );
        }
    }
    let positional = rest.iter().filter(|a| a.name.is_none()).count();
    if (1..=2).contains(&positional) {
        let tzinfo = if positional == 2 {
            rest[1].value.clone()
        } else {
            Value::none()
        };
        if let Some(data) = pickle_state(
            &rest[0].value,
            10,
            2,
            |c| month_is_sane(c & 0x7f),
            "datetime",
        )? {
            if !tzinfo.is_none() && !is_tzinfo(&tzinfo) {
                return Err(type_error("bad tzinfo state arg"));
            }
            let ymd = Ymd {
                year: (i64::from(data[0]) << 8) | i64::from(data[1]),
                month: i64::from(data[2] & 0x7f),
                day: i64::from(data[3]),
            };
            let hms = Hms {
                hour: i64::from(data[4]),
                minute: i64::from(data[5]),
                second: i64::from(data[6]),
                us: (i64::from(data[7]) << 16) | (i64::from(data[8]) << 8) | i64::from(data[9]),
                fold: i64::from(data[2] >> 7),
                tzinfo: (!tzinfo.is_none()).then_some(tzinfo),
            };
            return alloc(&class, Payload::DateTime(ymd, hms));
        }
    }
    let mut fields = [0i64; 8];
    let mut tzinfo = Value::none();
    parse_datetime_fields(interp, &SPEC, rest, &mut fields, &mut tzinfo)?;
    let ymd = Ymd {
        year: fields[0],
        month: fields[1],
        day: fields[2],
    };
    new_datetime_in(
        &class, ymd, fields[3], fields[4], fields[5], fields[6], &tzinfo, fields[7],
    )
}

pub(super) fn datetime_field(
    args: &[ExpandedCallArg],
    field: impl Fn(&Hms) -> Value,
) -> Result<Value> {
    let (_, _, hms, _) = recv_dt("hour", args)?;
    Ok(field(&hms))
}

pub(super) fn datetime_now(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("now"),
        kwlist: &["tz"],
        min: 0,
        max: 1,
    };
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    let mut tz = Value::none();
    parse(&SPEC, rest, |_, v| {
        tz = v.clone();
        Ok(())
    })?;
    check_tzinfo_subclass(&tz)?;
    let (secs, us) = now();
    let dt = datetime_from_timet_and_us(interp, &cls, tz.is_none(), secs, us, &tz)?;
    if tz.is_none() {
        return Ok(dt);
    }
    call_method(interp, &tz, "fromutc", vec![dt])
}

pub(super) fn datetime_utcnow(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    no_args("datetime.utcnow", rest)?;
    warn_deprecated(
        interp,
        "datetime.datetime.utcnow() is deprecated and scheduled for removal in a future \
         version. Use timezone-aware objects to represent datetimes in UTC: \
         datetime.datetime.now(datetime.UTC).",
    )?;
    let (secs, us) = now();
    datetime_from_timet_and_us(interp, &cls, false, secs, us, &Value::none())
}

pub(super) fn datetime_fromtimestamp(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("fromtimestamp"),
        kwlist: &["timestamp", "tz"],
        min: 1,
        max: 2,
    };
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    let mut timestamp = Value::none();
    let mut tz = Value::none();
    parse(&SPEC, rest, |i, v| {
        if i == 0 {
            timestamp = v.clone();
        } else {
            tz = v.clone();
        }
        Ok(())
    })?;
    check_tzinfo_subclass(&tz)?;
    let (secs, us) = object_to_timeval(interp, &timestamp)?;
    let dt = datetime_from_timet_and_us(interp, &cls, tz.is_none(), secs, us, &tz)?;
    if tz.is_none() {
        return Ok(dt);
    }
    call_method(interp, &tz, "fromutc", vec![dt])
}

pub(super) fn datetime_utcfromtimestamp(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(type_error("utcfromtimestamp() takes no keyword arguments"));
    }
    warn_deprecated(
        interp,
        "datetime.datetime.utcfromtimestamp() is deprecated and scheduled for removal in a \
         future version. Use timezone-aware objects to represent datetimes in UTC: \
         datetime.datetime.fromtimestamp(timestamp, datetime.UTC).",
    )?;
    let values = exact_varargs("utcfromtimestamp", 1, rest)?;
    let (secs, us) = object_to_timeval(interp, values[0])?;
    datetime_from_timet_and_us(interp, &cls, false, secs, us, &Value::none())
}

pub(super) fn datetime_strptime(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    let values = exact_varargs("strptime", 2, rest)?;
    for (i, v) in values.iter().enumerate() {
        if str_text(v).is_none() {
            return Err(type_error(format!(
                "strptime() argument {} must be str, not {}",
                i + 1,
                arg_type_name(v)
            )));
        }
    }
    let module = interp.load_module("_strptime")?;
    let func = interp.get_attr(&module, "_strptime_datetime")?;
    call(
        interp,
        func,
        vec![cls, values[0].clone(), values[1].clone()],
    )
}

pub(super) fn datetime_combine(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("combine"),
        kwlist: &["date", "time", "tzinfo"],
        min: 2,
        max: 3,
    };
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    let mut ymd = None;
    let mut hms = None;
    let mut tzinfo = None;
    parse(&SPEC, rest, |i, v| {
        match i {
            0 => {
                ymd = Some(ymd_of(v).ok_or_else(|| conversion_error(&SPEC, i, "datetime.date", v))?)
            }
            1 => {
                hms =
                    Some(time_of(v).ok_or_else(|| conversion_error(&SPEC, i, "datetime.time", v))?)
            }
            _ => tzinfo = Some(v.clone()),
        }
        Ok(())
    })?;
    let (Some(ymd), Some(hms)) = (ymd, hms) else {
        return Err(type_error("combine() missing required arguments"));
    };
    let tzinfo = tzinfo.unwrap_or_else(|| hms.tz());
    new_datetime_subclass(
        interp, &cls, ymd, hms.hour, hms.minute, hms.second, hms.us, &tzinfo, hms.fold,
    )
}

pub(super) fn datetime_fromisoformat(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    let arg = one_arg("datetime.fromisoformat", rest)?.clone();
    let Some(text) = str_text(&arg) else {
        return Err(type_error("fromisoformat: argument must be str"));
    };
    if text.chars().count() < 7 {
        return Err(invalid_iso(interp, &arg)?);
    }
    let Some((year, month, day, time)) = parse_isoformat_datetime(text.as_bytes()) else {
        return Err(invalid_iso(interp, &arg)?);
    };
    let tzinfo = tzinfo_from_offset(interp, time.offset)?;
    let ymd = Ymd { year, month, day };
    new_datetime_subclass(
        interp,
        &cls,
        ymd,
        time.hour,
        time.minute,
        time.second,
        time.microsecond,
        &tzinfo,
        0,
    )
}

pub(super) fn datetime_date(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, ymd, _, rest) = recv_dt("date", args)?;
    no_args("datetime.date", rest)?;
    new_date(ymd.year, ymd.month, ymd.day)
}

pub(super) fn datetime_time(args: &[ExpandedCallArg], with_tz: bool) -> Result<Value> {
    let name = if with_tz { "timetz" } else { "time" };
    let (_, _, hms, rest) = recv_dt(name, args)?;
    no_args(&format!("datetime.{name}"), rest)?;
    let tz = if with_tz { hms.tz() } else { Value::none() };
    new_time_in(
        &classes()?.time,
        hms.hour,
        hms.minute,
        hms.second,
        hms.us,
        &tz,
        hms.fold,
    )
}

pub(super) fn datetime_ctime(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, ymd, hms, rest) = recv_dt("ctime", args)?;
    no_args("datetime.ctime", rest)?;
    Ok(Value::string(format_ctime(
        ymd, hms.hour, hms.minute, hms.second,
    )))
}

pub(super) fn datetime_timetuple(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, ymd, hms, rest) = recv_dt("timetuple", args)?;
    no_args("datetime.timetuple", rest)?;
    let dstflag = match dt_offset(interp, &this, &hms, OffsetKind::Dst)? {
        None => -1,
        Some(dst) => i64::from(!dst.delta.is_zero()),
    };
    Ok(build_struct_time(
        ymd, hms.hour, hms.minute, hms.second, dstflag,
    ))
}

fn tm_of(ymd: Ymd, hms: &Hms) -> Tm {
    Tm {
        year: ymd.year,
        month: ymd.month,
        day: ymd.day,
        hour: hms.hour,
        minute: hms.minute,
        second: hms.second,
    }
}

pub(super) fn datetime_timestamp(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, ymd, hms, rest) = recv_dt("timestamp", args)?;
    no_args("datetime.timestamp", rest)?;
    if hms.tzinfo.is_some() {
        let epoch = classes()?.epoch.clone();
        let Some((eymd, ehms)) = datetime_of(&epoch) else {
            return Err(PyError::runtime(
                "datetime epoch is not a datetime".to_string(),
            ));
        };
        let delta = datetime_difference(interp, &this, ymd, &hms, &epoch, eymd, &ehms)?;
        return super::delta::total_seconds(interp, delta);
    }
    let seconds = local_to_seconds(tm_of(ymd, &hms), hms.fold)?;
    Ok(Value::float(
        (seconds - EPOCH_SECONDS) as f64 + hms.us as f64 / 1e6,
    ))
}

pub(super) fn datetime_utctimetuple(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, ymd, hms, rest) = recv_dt("utctimetuple", args)?;
    no_args("datetime.utctimetuple", rest)?;
    let (uymd, uhms) = match dt_offset(interp, &this, &hms, OffsetKind::UtcOffset)? {
        None => (ymd, hms),
        Some(offset) => {
            let utc_self = add_datetime_delta(interp, &this, ymd, &hms, offset.delta, -1)?;
            datetime_of(&utc_self).ok_or_else(|| type_error("utctimetuple(): not a datetime"))?
        }
    };
    Ok(build_struct_time(
        uymd,
        uhms.hour,
        uhms.minute,
        uhms.second,
        0,
    ))
}

fn datetime_isoformat_text(
    interp: &mut Interpreter,
    this: &Value,
    ymd: Ymd,
    hms: &Hms,
    sep: char,
    timespec: Option<&str>,
) -> Result<String> {
    let mut text = format!("{}{sep}{}", iso_date(ymd), iso_time(hms, timespec)?);
    if let Some(tz) = &hms.tzinfo {
        text.push_str(&format_utcoffset(interp, ":", tz, this)?);
    }
    Ok(text)
}

pub(super) fn datetime_isoformat(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("isoformat"),
        kwlist: &["sep", "timespec"],
        min: 0,
        max: 2,
    };
    let (this, ymd, hms, rest) = recv_dt("isoformat", args)?;
    let mut sep = 'T';
    let mut timespec = None;
    parse(&SPEC, rest, |i, v| {
        if i == 0 {
            let text = str_text(v);
            let mut chars = text.as_deref().unwrap_or("").chars();
            match (text.is_some(), chars.next(), chars.next()) {
                (true, Some(c), None) => sep = c,
                _ => return Err(conversion_error(&SPEC, i, "a unicode character", v)),
            }
        } else {
            timespec = Some(timespec_arg(&SPEC, i, v)?);
        }
        Ok(())
    })?;
    Ok(Value::string(datetime_isoformat_text(
        interp,
        &this,
        ymd,
        &hms,
        sep,
        timespec.as_deref(),
    )?))
}

pub(super) fn datetime_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let (ymd, hms) = datetime_of(&this)
        .ok_or_else(|| descriptor_error("__str__", "datetime.datetime", &this))?;
    if exact(&this, Kind::DateTime) {
        return Ok(Value::string(datetime_isoformat_text(
            interp, &this, ymd, &hms, ' ', None,
        )?));
    }
    call_method(interp, &this, "isoformat", vec![Value::string(" ")])
}

pub(super) fn datetime_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let (ymd, hms) = datetime_of(&this)
        .ok_or_else(|| descriptor_error("__repr__", "datetime.datetime", &this))?;
    let name = tp_name(&this);
    let head = format!(
        "{name}({}, {}, {}, {}, {}",
        ymd.year, ymd.month, ymd.day, hms.hour, hms.minute
    );
    let mut repr = if hms.us != 0 {
        format!("{head}, {}, {}", hms.second, hms.us)
    } else if hms.second != 0 {
        format!("{head}, {}", hms.second)
    } else {
        head
    };
    if hms.fold != 0 {
        repr.push_str(&format!(", fold={}", hms.fold));
    }
    if let Some(tz) = &hms.tzinfo {
        repr.push_str(&format!(
            ", tzinfo={}",
            crate::interpreter::render_value_repr(interp, tz)?
        ));
    }
    repr.push(')');
    Ok(Value::string(repr))
}

pub(super) fn datetime_offset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    kind: OffsetKind,
) -> Result<Value> {
    let name = if kind == OffsetKind::Dst {
        "dst"
    } else {
        "utcoffset"
    };
    let (this, _, hms, rest) = recv_dt(name, args)?;
    no_args(&format!("datetime.{name}"), rest)?;
    Ok(dt_offset(interp, &this, &hms, kind)?.map_or_else(Value::none, |o| o.value))
}

pub(super) fn datetime_tzname(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _, hms, rest) = recv_dt("tzname", args)?;
    no_args("datetime.tzname", rest)?;
    call_tzname(interp, &hms.tz(), &this)
}

pub(super) fn datetime_replace(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("replace"),
        kwlist: DATETIME_KWS,
        min: 0,
        max: 8,
    };
    let (this, ymd, hms, rest) = recv_dt("replace", args)?;
    let mut fields = [
        ymd.year, ymd.month, ymd.day, hms.hour, hms.minute, hms.second, hms.us, hms.fold,
    ];
    let mut tzinfo = hms.tz();
    parse_datetime_fields(interp, &SPEC, rest, &mut fields, &mut tzinfo)?;
    if fields[7] != 0 && fields[7] != 1 {
        return Err(value_error("fold must be either 0 or 1"));
    }
    let class = class_of(&this).ok_or_else(|| type_error("replace() requires an instance"))?;
    let ymd = Ymd {
        year: fields[0],
        month: fields[1],
        day: fields[2],
    };
    new_datetime_in(
        &class, ymd, fields[3], fields[4], fields[5], fields[6], &tzinfo, fields[7],
    )
}

/// `local_timezone_from_local(local_dt)`.
fn local_timezone_from_local(interp: &mut Interpreter, ymd: Ymd, hms: &Hms) -> Result<Value> {
    let fold = hms.fold;
    let mut seconds = local_to_seconds(tm_of(ymd, hms), fold)?;
    let seconds2 = local_to_seconds(tm_of(ymd, hms), i64::from(fold == 0))?;
    // Detect a gap.
    if seconds2 != seconds && (seconds2 > seconds) == (fold != 0) {
        seconds = seconds2;
    }
    local_timezone_from_timestamp(interp, seconds - EPOCH_SECONDS)
}

/// `local_timezone(utc_time)`.
fn local_timezone(interp: &mut Interpreter, utc_time: &Value) -> Result<Value> {
    let epoch = classes()?.epoch.clone();
    let (Some((uymd, uhms)), Some((eymd, ehms))) = (datetime_of(utc_time), datetime_of(&epoch))
    else {
        return Err(type_error("astimezone(): not a datetime"));
    };
    let delta = datetime_difference(interp, utc_time, uymd, &uhms, &epoch, eymd, &ehms)?;
    let seconds = delta.total_us().div_euclid(1_000_000);
    let timestamp = i64::try_from(seconds).map_err(|_| {
        PyError::named(
            "OverflowError",
            "timestamp out of range for platform time_t",
        )
    })?;
    local_timezone_from_timestamp(interp, timestamp)
}

pub(super) fn datetime_astimezone(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("astimezone"),
        kwlist: &["tz"],
        min: 0,
        max: 1,
    };
    let (this, ymd, hms, rest) = recv_dt("astimezone", args)?;
    let mut tzinfo = Value::none();
    parse(&SPEC, rest, |_, v| {
        tzinfo = v.clone();
        Ok(())
    })?;
    check_tzinfo_subclass(&tzinfo)?;
    let mut self_tzinfo = match &hms.tzinfo {
        None => local_timezone_from_local(interp, ymd, &hms)?,
        Some(tz) => tz.clone(),
    };
    let offset = loop {
        // Conversion to self's own time zone is a no-op.
        if self_tzinfo.is_identical_to(&tzinfo) {
            return Ok(this);
        }
        match call_offset(interp, &self_tzinfo, OffsetKind::UtcOffset, &this)? {
            Some(offset) => break offset,
            None => self_tzinfo = local_timezone_from_local(interp, ymd, &hms)?,
        }
    };
    // result = self - offset, made aware in UTC.
    let result = add_datetime_delta(interp, &this, ymd, &hms, offset.delta, -1)?;
    let utc = utc()?;
    let result = match datetime_of(&result) {
        Some((rymd, rhms)) if rhms.tzinfo.is_none() => {
            let class = class_of(&result).ok_or_else(|| type_error("astimezone(): bad result"))?;
            new_datetime_in(
                &class,
                rymd,
                rhms.hour,
                rhms.minute,
                rhms.second,
                rhms.us,
                &utc,
                rhms.fold,
            )?
        }
        Some(_) => {
            set_tzinfo_in_place(&result, &utc)?;
            result
        }
        None => return Err(type_error("astimezone(): result is not a datetime")),
    };
    // Attach the new tzinfo and let fromutc() do the rest.
    let tzinfo = if tzinfo.is_none() {
        local_timezone(interp, &result)?
    } else {
        tzinfo
    };
    set_tzinfo_in_place(&result, &tzinfo)?;
    call_method(interp, &tzinfo, "fromutc", vec![result])
}

/// `datetime_getstate(self, proto)`.
fn datetime_state(ymd: Ymd, hms: &Hms, proto: i64) -> Value {
    let date = ymd.bytes();
    let time = hms.bytes();
    let mut data = [
        date[0], date[1], date[2], date[3], time[0], time[1], time[2], time[3], time[4], time[5],
    ];
    if proto > 3 && hms.fold != 0 {
        data[2] |= 0x80;
    }
    let mut items = vec![Value::bytes(data.to_vec())];
    if let Some(tz) = &hms.tzinfo {
        items.push(tz.clone());
    }
    Value::tuple(items)
}

pub(super) fn datetime_reduce_ex(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, ymd, hms, rest) = recv_dt("__reduce_ex__", args)?;
    let values = exact_varargs("__reduce_ex__", 1, rest)?;
    let proto = i64::from(c_int(interp, values[0])?);
    Ok(Value::tuple(vec![
        type_value(&this)?,
        datetime_state(ymd, &hms, proto),
    ]))
}

pub(super) fn datetime_reduce(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, ymd, hms, rest) = recv_dt("__reduce__", args)?;
    no_args("datetime.__reduce__", rest)?;
    Ok(Value::tuple(vec![
        type_value(&this)?,
        datetime_state(ymd, &hms, 2),
    ]))
}

/// `datetime_utcoffset(flip_fold(dt))`.
fn flip_fold_offset(
    interp: &mut Interpreter,
    dt: &Value,
    ymd: Ymd,
    hms: &Hms,
) -> Result<Option<Offset>> {
    let class = class_of(dt).ok_or_else(|| type_error("expected a datetime"))?;
    let flipped = Hms {
        fold: i64::from(hms.fold == 0),
        ..hms.clone()
    };
    let flip_dt = new_datetime_in(
        &class,
        ymd,
        hms.hour,
        hms.minute,
        hms.second,
        hms.us,
        &hms.tz(),
        flipped.fold,
    )?;
    dt_offset(interp, &flip_dt, &flipped, OffsetKind::UtcOffset)
}

fn offsets_differ(a: &Option<Offset>, b: &Option<Offset>) -> bool {
    match (a, b) {
        (None, None) => false,
        (Some(x), Some(y)) => {
            !x.value.is_identical_to(&y.value) && x.delta.cmp(y.delta) != Ordering::Equal
        }
        _ => true,
    }
}

/// `pep495_eq_exception`.
#[allow(clippy::too_many_arguments)]
fn pep495_eq_exception(
    interp: &mut Interpreter,
    this: &Value,
    aymd: Ymd,
    a: &Hms,
    other: &Value,
    bymd: Ymd,
    b: &Hms,
    off1: &Option<Offset>,
    off2: &Option<Offset>,
) -> Result<bool> {
    let flip = flip_fold_offset(interp, this, aymd, a)?;
    if offsets_differ(&flip, off1) {
        return Ok(true);
    }
    let flip = flip_fold_offset(interp, other, bymd, b)?;
    Ok(offsets_differ(&flip, off2))
}

pub(super) fn datetime_compare(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: CmpOp,
) -> Result<Value> {
    let (this, other) = slot_arg(args)?;
    let Some((aymd, a)) = datetime_of(&this) else {
        return Err(descriptor_error("__eq__", "datetime.datetime", &this));
    };
    let Some((bymd, b)) = datetime_of(other) else {
        if ymd_of(other).is_some() {
            return match op {
                CmpOp::Eq => Ok(Value::bool_(false)),
                CmpOp::Ne => Ok(Value::bool_(true)),
                _ => Err(type_error(format!(
                    "can't compare {} to {}",
                    tp_name(&this),
                    tp_name(other)
                ))),
            };
        }
        return Ok(Value::not_implemented());
    };
    let data = |ymd: Ymd, hms: &Hms| {
        let mut bytes = ymd.bytes().to_vec();
        bytes.extend_from_slice(&hms.bytes());
        bytes
    };
    if a.same_tz(&b) {
        return Ok(cmp_result(data(aymd, &a).cmp(&data(bymd, &b)), op));
    }
    let off1 = dt_offset(interp, &this, &a, OffsetKind::UtcOffset)?;
    let off2 = dt_offset(interp, other, &b, OffsetKind::UtcOffset)?;
    let same = match (&off1, &off2) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            x.value.is_identical_to(&y.value) || x.delta.cmp(y.delta) == Ordering::Equal
        }
        _ => false,
    };
    let eq_op = matches!(op, CmpOp::Eq | CmpOp::Ne);
    if same {
        let mut ordering = data(aymd, &a).cmp(&data(bymd, &b));
        if eq_op
            && ordering == Ordering::Equal
            && pep495_eq_exception(interp, &this, aymd, &a, other, bymd, &b, &off1, &off2)?
        {
            ordering = Ordering::Greater;
        }
        return Ok(cmp_result(ordering, op));
    }
    if off1.is_some() && off2.is_some() {
        let delta = datetime_difference(interp, &this, aymd, &a, other, bymd, &b)?;
        let mut ordering = if delta.days != 0 {
            delta.days.cmp(&0)
        } else {
            (delta.seconds | delta.us).cmp(&0)
        };
        if eq_op
            && ordering == Ordering::Equal
            && pep495_eq_exception(interp, &this, aymd, &a, other, bymd, &b, &off1, &off2)?
        {
            ordering = Ordering::Greater;
        }
        return Ok(cmp_result(ordering, op));
    }
    match op {
        CmpOp::Eq => Ok(Value::bool_(false)),
        CmpOp::Ne => Ok(Value::bool_(true)),
        _ => Err(type_error(
            "can't compare offset-naive and offset-aware datetimes",
        )),
    }
}

pub(super) fn datetime_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let (ymd, hms) = datetime_of(&this)
        .ok_or_else(|| descriptor_error("__hash__", "datetime.datetime", &this))?;
    if let Some(h) = cached_hash(&this) {
        return Ok(Value::int(h));
    }
    let offset = if hms.fold != 0 {
        let class = class_of(&this).ok_or_else(|| type_error("expected a datetime"))?;
        let unfolded = Hms {
            fold: 0,
            ..hms.clone()
        };
        let self0 = new_datetime_in(
            &class,
            ymd,
            hms.hour,
            hms.minute,
            hms.second,
            hms.us,
            &hms.tz(),
            0,
        )?;
        dt_offset(interp, &self0, &unfolded, OffsetKind::UtcOffset)?
    } else {
        dt_offset(interp, &this, &hms, OffsetKind::UtcOffset)?
    };
    let h = match offset {
        None => {
            let mut data = ymd.bytes().to_vec();
            data.extend_from_slice(&hms.bytes());
            bytes_hash(interp, &data)?
        }
        Some(offset) => {
            let days = ymd_to_ord(ymd.year, ymd.month, ymd.day);
            let seconds = hms.hour * 3600 + hms.minute * 60 + hms.second;
            let temp1 = super::state::check_delta(normalize_delta(days, seconds, hms.us))?;
            let temp2 = super::state::check_delta(delta_sub(temp1, offset.delta))?;
            super::delta::hash(interp, temp2)?
        }
    };
    store_hash(&this, h);
    Ok(Value::int(h))
}

/// `datetime_add(left, right)`.
fn datetime_add(interp: &mut Interpreter, left: &Value, right: &Value) -> Result<Value> {
    if let Some((ymd, hms)) = datetime_of(left) {
        if let Some(delta) = delta_of(right) {
            return add_datetime_delta(interp, left, ymd, &hms, delta, 1);
        }
    } else if let Some(delta) = delta_of(left)
        && let Some((ymd, hms)) = datetime_of(right)
    {
        return add_datetime_delta(interp, right, ymd, &hms, delta, 1);
    }
    Ok(Value::not_implemented())
}

/// `datetime_subtract(left, right)`.
fn datetime_subtract(interp: &mut Interpreter, left: &Value, right: &Value) -> Result<Value> {
    let Some((lymd, lhms)) = datetime_of(left) else {
        return Ok(Value::not_implemented());
    };
    if let Some((rymd, rhms)) = datetime_of(right) {
        let delta = datetime_difference(interp, left, lymd, &lhms, right, rymd, &rhms)?;
        return super::state::delta_value(delta);
    }
    if let Some(delta) = delta_of(right) {
        return add_datetime_delta(interp, left, lymd, &lhms, delta, -1);
    }
    Ok(Value::not_implemented())
}

/// A `datetime` number slot as `__op__` / `__rop__`.
pub(super) fn datetime_binary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    subtract: bool,
    reflected: bool,
) -> Result<Value> {
    let (this, other) = slot_arg(args)?;
    if !is_datetime(&this) {
        return Err(descriptor_error("__add__", "datetime.datetime", &this));
    }
    let (left, right) = if reflected {
        (other.clone(), this)
    } else {
        (this, other.clone())
    };
    if subtract {
        datetime_subtract(interp, &left, &right)
    } else {
        datetime_add(interp, &left, &right)
    }
}

/// The `tzinfo` argument `_strptime._strptime_datetime` appends to
/// `cls(*args)` when the parsed string carried a UTC offset:
/// `timezone(timedelta(seconds=gmtoff, microseconds=gmtoff_fraction)[, tzname])`.
pub(super) fn strptime_tzinfo(
    interp: &mut Interpreter,
    gmtoff: i64,
    gmtoff_fraction: i64,
    tzname: Option<&str>,
) -> Result<Value> {
    let delta = new_delta(0, gmtoff, gmtoff_fraction)?;
    let name = tzname.filter(|n| !n.is_empty()).map(Value::string);
    super::state::new_timezone(interp, &delta, name)
}
