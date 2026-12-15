//! Method bodies of `timedelta`, `date`, `tzinfo`, `timezone` and
//! `IsoCalendarDate` (`Modules/_datetimemodule.c`), plus the receiver,
//! comparison and pickle-state helpers shared with `dt_methods.rs`.
//!
//! Each `pub(super) fn` takes the raw call arguments (receiver first) of
//! the `pyrust_module!` method that forwards to it.

use std::cmp::Ordering;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr};
use crate::value::{Value, ValueKind};

use super::args::{
    Spec, c_int, conversion_error, exact_varargs, no_args, one_arg, parse, receiver, str_text,
};
use super::calendar::{
    IsoError, MAX_YEAR, MIN_YEAR, calc_iso_calendar, day_of_year, iso_to_ymd, normalize_date,
    ord_to_ymd, weekday, ymd_to_ord,
};
use super::delta::{self, DeltaOp};
use super::iso_parse::parse_isoformat_date;
use super::local::{broken_down, object_to_time_t_floor, time_time};
use super::state::{
    ClassRc, Delta, Kind, Payload, TzData, Ymd, alloc, cached_hash, call, call_method, class_of,
    classes, delta_of, delta_value, is_exact, is_exact_current, is_subclass, is_tzinfo,
    new_date_in, new_date_subclass, new_delta, new_timezone, payload, store_hash, timezone_of,
    tp_name, ymd_of,
};
use super::strftime::{Special, TimeTuple, wrap_strftime};
use super::tz::{OffsetKind, call_offset, call_tzname, timezone_name};

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

/// `descriptor 'name' for 'owner' objects doesn't apply to a 'X' object`.
pub(super) fn descriptor_error(name: &str, owner: &str, value: &Value) -> PyError {
    type_error(format!(
        "descriptor '{name}' for '{owner}' objects doesn't apply to a '{}' object",
        tp_name(value)
    ))
}

// ── Receivers ───────────────────────────────────────────────────────────────

pub(super) fn recv_delta<'a>(
    name: &str,
    args: &'a [ExpandedCallArg],
) -> Result<(Value, Delta, &'a [ExpandedCallArg])> {
    let (this, rest) = receiver(args)?;
    let delta = delta_of(this).ok_or_else(|| descriptor_error(name, "datetime.timedelta", this))?;
    Ok((this.clone(), delta, rest))
}

pub(super) fn recv_date<'a>(
    name: &str,
    args: &'a [ExpandedCallArg],
) -> Result<(Value, Ymd, &'a [ExpandedCallArg])> {
    let (this, rest) = receiver(args)?;
    let ymd = ymd_of(this).ok_or_else(|| descriptor_error(name, "datetime.date", this))?;
    Ok((this.clone(), ymd, rest))
}

pub(super) fn recv_tz<'a>(
    name: &str,
    args: &'a [ExpandedCallArg],
) -> Result<(Value, Rc<TzData>, &'a [ExpandedCallArg])> {
    let (this, rest) = receiver(args)?;
    let tz = timezone_of(this).ok_or_else(|| descriptor_error(name, "datetime.timezone", this))?;
    Ok((this.clone(), tz, rest))
}

fn recv_tzinfo<'a>(
    name: &str,
    args: &'a [ExpandedCallArg],
) -> Result<(Value, &'a [ExpandedCallArg])> {
    let (this, rest) = receiver(args)?;
    if !is_tzinfo(this) {
        return Err(descriptor_error(name, "datetime.tzinfo", this));
    }
    Ok((this.clone(), rest))
}

/// Whether `value`'s class is exactly the module class `kind`.
pub(super) fn exact(value: &Value, kind: Kind) -> bool {
    class_of(value).is_some_and(|class| is_exact(&class, kind))
}

/// `tp_name` of a class object.
fn class_tp_name(class: &ClassRc) -> String {
    let class = class.borrow();
    class
        .error_name
        .map_or_else(|| class.name.clone(), str::to_string)
}

/// `Py_TYPE(value)` as a class object.
pub(super) fn type_of(value: &Value) -> Result<Value> {
    class_of(value)
        .map(Value::py_class)
        .ok_or_else(|| type_error("expected an instance"))
}

/// Borrow-only `tp_new_wrapper` checks for `<owner>.__new__(cls, ...)`.
#[inline]
fn validate_new_receiver<'a>(
    owner: &str,
    kind: Kind,
    args: &'a [ExpandedCallArg],
) -> Result<(&'a Value, &'a ClassRc, &'a [ExpandedCallArg])> {
    let Some((first, rest)) = args.split_first() else {
        return Err(type_error(format!(
            "{owner}.__new__(): not enough arguments"
        )));
    };
    let cls = &first.value;
    let ValueKind::PyClass(class) = cls.kind() else {
        return Err(type_error(format!(
            "{owner}.__new__(X): X is not a type object ({})",
            tp_name(cls)
        )));
    };
    // Exact pointer-identity check against the current generation's canonical
    // class: provably `is_subclass(kind)` and not a stricter subclass (e.g.
    // exact `date` is never `datetime`, exact `tzinfo` is never `timezone`).
    // Subclasses, cross-calls, invalid types, and pre-reload generations fall
    // through to the GENERATIONS MRO walk below.
    if is_exact_current(class, kind) {
        return Ok((cls, class, rest));
    }
    if !is_subclass(class, kind) {
        let sub = class_tp_name(class);
        return Err(type_error(format!(
            "{owner}.__new__({sub}): {sub} is not a subtype of {owner}"
        )));
    }
    // `date.__new__(datetime)` / `tzinfo.__new__(timezone)` are unsafe.
    let unsafe_base = match kind {
        Kind::Date if is_subclass(class, Kind::DateTime) => Some("datetime.datetime"),
        Kind::TzInfo if is_subclass(class, Kind::TimeZone) => Some("datetime.timezone"),
        _ => None,
    };
    if let Some(base) = unsafe_base {
        return Err(type_error(format!(
            "{owner}.__new__({}) is not safe, use {base}.__new__()",
            class_tp_name(class)
        )));
    }
    Ok((cls, class, rest))
}

/// The `tp_new_wrapper` checks for `<owner>.__new__(cls, ...)`.
pub(super) fn new_receiver<'a>(
    owner: &str,
    kind: Kind,
    args: &'a [ExpandedCallArg],
) -> Result<(Value, ClassRc, &'a [ExpandedCallArg])> {
    let (cls, class, rest) = validate_new_receiver(owner, kind, args)?;
    Ok((cls.clone(), Rc::clone(class), rest))
}

// ── Comparisons ─────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CmpOp {
    Lt,
    Le,
    Eq,
    Ne,
    Gt,
    Ge,
}

/// `Py_RETURN_RICHCOMPARE(diff, 0, op)`.
pub(super) fn cmp_result(ordering: Ordering, op: CmpOp) -> Value {
    Value::bool_(match op {
        CmpOp::Lt => ordering == Ordering::Less,
        CmpOp::Le => ordering != Ordering::Greater,
        CmpOp::Eq => ordering == Ordering::Equal,
        CmpOp::Ne => ordering != Ordering::Equal,
        CmpOp::Gt => ordering == Ordering::Greater,
        CmpOp::Ge => ordering != Ordering::Less,
    })
}

/// The single argument of a rich-comparison / binary slot wrapper.
pub(super) fn slot_arg(args: &[ExpandedCallArg]) -> Result<(Value, &Value)> {
    let (this, rest) = receiver(args)?;
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(type_error("wrapper takes no keyword arguments"));
    }
    if rest.len() != 1 {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            rest.len()
        )));
    }
    Ok((this.clone(), &rest[0].value))
}

/// The receiver of a unary slot wrapper.
pub(super) fn slot_self(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    if !rest.is_empty() {
        return Err(type_error(format!(
            "expected 0 arguments, got {}",
            rest.len()
        )));
    }
    Ok(this.clone())
}

// ── Pickle states ───────────────────────────────────────────────────────────

/// The `bytes` payload of a pickle state argument (`bytes` or a latin-1
/// `str`) of length `size` whose sanity byte passes `sane`.
pub(super) fn pickle_state(
    state: &Value,
    size: usize,
    sanity_index: usize,
    sane: impl Fn(u32) -> bool,
    kind: &str,
) -> Result<Option<Vec<u8>>> {
    if let Some(bytes) = bytes_of(state) {
        let ok = bytes.len() == size && sane(u32::from(bytes[sanity_index]));
        return Ok(ok.then_some(bytes));
    }
    if let Some(text) = str_text(state) {
        let chars: Vec<char> = text.chars().collect();
        if chars.len() != size || !sane(chars[sanity_index] as u32) {
            return Ok(None);
        }
        if chars.iter().any(|&c| c as u32 > 0xff) {
            return Err(value_error(format!(
                "Failed to encode latin1 string when unpickling a {kind} object. \
                 pickle.load(data, encoding='latin1') is assumed."
            )));
        }
        return Ok(Some(chars.iter().map(|&c| c as u8).collect()));
    }
    Ok(None)
}

/// The data of a `bytes` (or subclass) value.
fn bytes_of(value: &Value) -> Option<Vec<u8>> {
    match value.kind() {
        ValueKind::Bytes(b) => Some(b.to_vec()),
        ValueKind::PyInstance(_) => {
            match crate::interpreter::coerce_subclass_backing(value, &[])?.kind() {
                ValueKind::Bytes(b) => Some(b.to_vec()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `generic_hash(data)` for a naive object's state bytes.
pub(super) fn bytes_hash(interp: &mut Interpreter, data: &[u8]) -> Result<i64> {
    crate::interpreter::hash_value_with_interp(interp, &Value::bytes(data.to_vec()))
}

// ── strftime ────────────────────────────────────────────────────────────────

/// The `wrap_strftime` replacements of an object with these time fields.
pub(super) fn strftime_object(
    interp: &mut Interpreter,
    format: &str,
    tt: &TimeTuple,
    tzinfo: &Value,
    tzinfo_arg: &Value,
    us: i64,
) -> Result<String> {
    let mut special = |which: Special| -> Result<String> {
        match which {
            Special::Offset => super::tz::format_utcoffset(interp, "", tzinfo, tzinfo_arg),
            Special::ColonOffset => super::tz::format_utcoffset(interp, ":", tzinfo, tzinfo_arg),
            Special::ZoneName => {
                let name = call_tzname(interp, tzinfo, tzinfo_arg)?;
                Ok(str_text(&name).unwrap_or_default())
            }
            Special::Micro => Ok(format!("{us:06}")),
        }
    };
    wrap_strftime(format, tt, &mut special)
}

/// The fields of a `time.struct_time` / 9-tuple returned by `timetuple()`.
pub(super) fn time_tuple_fields(interp: &mut Interpreter, tuple: &Value) -> Result<TimeTuple> {
    let items = interp.collect_iterable(tuple)?;
    let mut fields = [0i64; 9];
    if items.len() != 9 {
        return Err(type_error(
            "strftime(): illegal time tuple argument".to_string(),
        ));
    }
    for (slot, item) in fields.iter_mut().zip(&items) {
        *slot = i64::from(c_int(interp, item)?);
    }
    Ok(TimeTuple {
        year: fields[0],
        month: fields[1],
        day: fields[2],
        hour: fields[3],
        minute: fields[4],
        second: fields[5],
        wday: fields[6],
        yday: fields[7],
    })
}

/// `time.struct_time((y, m, d, hh, mm, ss, wday, yday, dst))`
/// (`build_struct_time`).
pub(super) fn build_struct_time(ymd: Ymd, hour: i64, minute: i64, second: i64, dst: i64) -> Value {
    let Ymd { year, month, day } = ymd;
    crate::builtin_modules::time::struct_time::make([
        Value::int(year),
        Value::int(month),
        Value::int(day),
        Value::int(hour),
        Value::int(minute),
        Value::int(second),
        Value::int(weekday(year, month, day)),
        Value::int(day_of_year(year, month, day)),
        Value::int(dst),
    ])
}

/// The `TimeTuple` of a date's `timetuple()`.
pub(super) fn date_time_tuple(ymd: Ymd, hour: i64, minute: i64, second: i64) -> TimeTuple {
    TimeTuple {
        year: ymd.year,
        month: ymd.month,
        day: ymd.day,
        hour,
        minute,
        second,
        wday: weekday(ymd.year, ymd.month, ymd.day),
        yday: day_of_year(ymd.year, ymd.month, ymd.day),
    }
}

/// `"%s %s %2d %02d:%02d:%02d %04d"` (`format_ctime`).
pub(super) fn format_ctime(ymd: Ymd, hour: i64, minute: i64, second: i64) -> String {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let wday = weekday(ymd.year, ymd.month, ymd.day);
    format!(
        "{} {} {:2} {:02}:{:02}:{:02} {:04}",
        DAYS[wday as usize],
        MONTHS[(ymd.month.clamp(1, 12) - 1) as usize],
        ymd.day,
        hour,
        minute,
        second,
        ymd.year
    )
}

// ── timedelta ───────────────────────────────────────────────────────────────

/// Register-window fast path for positional exact-int `timedelta(...)` (#4153).
///
/// Positional order matches `timedelta(days, seconds, microseconds,
/// milliseconds, minutes, hours, weeks)`. Any non-inline-int (`bool`, `float`,
/// `BigInt`, `__index__`), >7 args, or non-`timedelta` receiver returns
/// `Ok(None)` to let `delta_new` own every diagnostic.
pub(super) fn delta_new_fast(
    _interp: &mut Interpreter,
    class: &ClassRc,
    args: &[Value],
) -> Result<Option<Value>> {
    if args.len() > delta::POS_FACTORS.len() || !is_subclass(class, Kind::TimeDelta) {
        return Ok(None);
    }
    let mut total: i128 = 0;
    for (arg, &factor) in args.iter().zip(delta::POS_FACTORS.iter()) {
        let Some(n) = arg.as_inline_int() else {
            return Ok(None);
        };
        total += i128::from(n) * i128::from(factor);
    }
    let d = delta::us_to_delta(total)?;
    alloc(class, Payload::Delta(d)).map(Some)
}

/// Register-window keyword fast path for exact numeric `timedelta(...)`
/// (#4159), staged for Wave 3 (`NativeNewKwFastFn`).
///
/// Accepts the register-window slice `args` (`[pos..., kw_vals...]`) and the
/// constant keyword-name tuple slice `kwnames`. Returns `Ok(None)` on any
/// unknown/duplicate keyword, non-`timedelta` receiver, or non-`int`/non-`bool`
/// argument so canonical `delta_new` owns every diagnostic.
#[allow(dead_code)]
pub(crate) fn delta_new_kw_fast(
    _interp: &mut Interpreter,
    class: &ClassRc,
    args: &[Value],
    kwnames: &[Value],
) -> Result<Option<Value>> {
    if !is_subclass(class, Kind::TimeDelta) {
        return Ok(None);
    }
    delta::construct_kw_fast(class, args, kwnames)
}

pub(super) fn delta_new(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, class, rest) = validate_new_receiver("datetime.timedelta", Kind::TimeDelta, args)?;
    delta::construct(class, rest)
}

pub(super) fn delta_field(args: &[ExpandedCallArg], field: fn(Delta) -> i64) -> Result<Value> {
    let (_, d, _) = recv_delta("days", args)?;
    Ok(Value::int(field(d)))
}

pub(super) fn delta_total_seconds(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (_, d, rest) = recv_delta("total_seconds", args)?;
    no_args("timedelta.total_seconds", rest)?;
    delta::total_seconds(interp, d)
}

pub(super) fn delta_reduce(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, d, rest) = recv_delta("__reduce__", args)?;
    no_args("timedelta.__reduce__", rest)?;
    let cls = type_of(&this)?;
    Ok(Value::tuple(vec![
        cls,
        Value::tuple(vec![
            Value::int(d.days),
            Value::int(d.seconds),
            Value::int(d.us),
        ]),
    ]))
}

pub(super) fn delta_repr(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let d =
        delta_of(&this).ok_or_else(|| descriptor_error("__repr__", "datetime.timedelta", &this))?;
    Ok(Value::string(format!(
        "{}({})",
        tp_name(&this),
        delta::repr_args(d)
    )))
}

pub(super) fn delta_str(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let d =
        delta_of(&this).ok_or_else(|| descriptor_error("__str__", "datetime.timedelta", &this))?;
    Ok(Value::string(delta::to_str(d)))
}

pub(super) fn delta_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let d =
        delta_of(&this).ok_or_else(|| descriptor_error("__hash__", "datetime.timedelta", &this))?;
    if let Some(h) = cached_hash(&this) {
        return Ok(Value::int(h));
    }
    let h = delta::hash(interp, d)?;
    store_hash(&this, h);
    Ok(Value::int(h))
}

pub(super) fn delta_bool(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let d =
        delta_of(&this).ok_or_else(|| descriptor_error("__bool__", "datetime.timedelta", &this))?;
    Ok(Value::bool_(!d.is_zero()))
}

/// `__op__` (`reflected == false`) or `__rop__` of a number slot.
pub(super) fn delta_binary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: DeltaOp,
    reflected: bool,
) -> Result<Value> {
    let (this, other) = slot_arg(args)?;
    if delta_of(&this).is_none() {
        return Err(descriptor_error("__add__", "datetime.timedelta", &this));
    }
    if reflected {
        delta::binary(interp, op, other, &this)
    } else {
        delta::binary(interp, op, &this, other)
    }
}

pub(super) fn delta_unary(args: &[ExpandedCallArg], which: u8) -> Result<Value> {
    let this = slot_self(args)?;
    let d =
        delta_of(&this).ok_or_else(|| descriptor_error("__neg__", "datetime.timedelta", &this))?;
    match which {
        b'-' => delta::negative(d),
        b'+' => delta_value(d),
        _ => {
            if d.days < 0 {
                delta::negative(d)
            } else {
                delta_value(d)
            }
        }
    }
}

pub(super) fn delta_compare(args: &[ExpandedCallArg], op: CmpOp) -> Result<Value> {
    let (this, other) = slot_arg(args)?;
    let Some(a) = delta_of(&this) else {
        return Err(descriptor_error("__eq__", "datetime.timedelta", &this));
    };
    Ok(match delta_of(other) {
        Some(b) => cmp_result(a.cmp(b), op),
        None => Value::not_implemented(),
    })
}

// ── date ────────────────────────────────────────────────────────────────────

const DATE_SPEC: Spec = Spec {
    fname: None,
    kwlist: &["year", "month", "day"],
    min: 3,
    max: 3,
};

/// `MONTH_IS_SANE`.
pub(super) fn month_is_sane(m: u32) -> bool {
    (1..=12).contains(&m)
}

/// Parse `(year, month, day)` like `"iii"` with `spec`.
fn parse_ymd(
    interp: &mut Interpreter,
    spec: &Spec,
    args: &[ExpandedCallArg],
    ymd: &mut [i64; 3],
) -> Result<()> {
    parse(spec, args, |i, v| {
        ymd[i] = i64::from(c_int(interp, v)?);
        Ok(())
    })
}

/// Register-window fast path for positional exact-int `date(year, month, day)`
/// (#4153). Any non-inline-int, C `int` overflow, non-3 arity (including
/// 4-byte pickle state), or non-`date` receiver returns `Ok(None)` so
/// `date_new` stays the single owner of every diagnostic.
pub(super) fn date_new_fast(
    _interp: &mut Interpreter,
    class: &ClassRc,
    args: &[Value],
) -> Result<Option<Value>> {
    let [a0, a1, a2] = args else {
        return Ok(None);
    };
    let (Some(y), Some(m), Some(d)) = (a0.as_inline_int(), a1.as_inline_int(), a2.as_inline_int())
    else {
        return Ok(None);
    };
    if i32::try_from(y).is_err()
        || i32::try_from(m).is_err()
        || i32::try_from(d).is_err()
        || !is_subclass(class, Kind::Date)
    {
        return Ok(None);
    }
    new_date_in(class, y, m, d).map(Some)
}

pub(super) fn date_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, class, rest) = validate_new_receiver("datetime.date", Kind::Date, args)?;
    // Fast positional inline-int parse for 3-arg `date(year, month, day)`.
    // `as_inline_int` matches only exact `TAG_INT` (never `bool`, `int`
    // subclasses, `__index__`, `float`, `BigInt`, or pickle states); any
    // non-inline value or C `int` overflow falls through to `parse_ymd` so
    // the slow path remains the single owner of every diagnostic.
    if let [a0, a1, a2] = rest
        && a0.name.is_none()
        && a1.name.is_none()
        && a2.name.is_none()
        && let (Some(y), Some(m), Some(d)) = (
            a0.value.as_inline_int(),
            a1.value.as_inline_int(),
            a2.value.as_inline_int(),
        )
        && i32::try_from(y).is_ok()
        && i32::try_from(m).is_ok()
        && i32::try_from(d).is_ok()
    {
        return new_date_in(class, y, m, d);
    }
    let positional = rest.iter().filter(|a| a.name.is_none()).count();
    if positional == 1
        && let Some(data) = pickle_state(&rest[0].value, 4, 2, month_is_sane, "date")?
    {
        let ymd = Ymd {
            year: (i64::from(data[0]) << 8) | i64::from(data[1]),
            month: i64::from(data[2]),
            day: i64::from(data[3]),
        };
        return alloc(class, Payload::Date(ymd));
    }
    let mut ymd = [0i64; 3];
    parse_ymd(interp, &DATE_SPEC, rest, &mut ymd)?;
    new_date_in(class, ymd[0], ymd[1], ymd[2])
}

pub(super) fn date_field(args: &[ExpandedCallArg], field: fn(Ymd) -> i64) -> Result<Value> {
    let (_, ymd, _) = recv_date("year", args)?;
    Ok(Value::int(field(ymd)))
}

pub(super) fn date_fromtimestamp(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    let timestamp = one_arg("date.fromtimestamp", rest)?;
    let t = object_to_time_t_floor(interp, timestamp)?;
    let tm = broken_down(t, true)?;
    new_date_subclass(interp, &cls, tm.year, tm.month, tm.day)
}

pub(super) fn date_today(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    no_args("date.today", rest)?;
    let now = time_time(interp)?;
    call_method(interp, &cls, "fromtimestamp", vec![now])
}

pub(super) fn date_fromordinal(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    let values = exact_varargs("fromordinal", 1, rest)?;
    let ordinal = i64::from(c_int(interp, values[0])?);
    if ordinal < 1 {
        return Err(value_error("ordinal must be >= 1"));
    }
    let (y, m, d) = ord_to_ymd(ordinal);
    new_date_subclass(interp, &cls, y, m, d)
}

/// `Invalid isoformat string: %R`.
pub(super) fn invalid_iso(interp: &mut Interpreter, text: &Value) -> Result<PyError> {
    Ok(value_error(format!(
        "Invalid isoformat string: {}",
        render_value_repr(interp, text)?
    )))
}

pub(super) fn date_fromisoformat(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    let arg = one_arg("date.fromisoformat", rest)?;
    let Some(text) = str_text(arg) else {
        return Err(type_error("fromisoformat: argument must be str"));
    };
    let bytes = text.as_bytes();
    let parsed = if matches!(bytes.len(), 7 | 8 | 10) {
        parse_isoformat_date(bytes, bytes.len())
    } else {
        None
    };
    let Some((y, m, d)) = parsed else {
        return Err(invalid_iso(interp, arg)?);
    };
    new_date_subclass(interp, &cls, y, m, d)
}

pub(super) fn date_fromisocalendar(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("fromisocalendar"),
        kwlist: &["year", "week", "day"],
        min: 3,
        max: 3,
    };
    let (cls, rest) = receiver(args)?;
    let cls = cls.clone();
    let mut parts = [0i64; 3];
    if let Err(err) = parse_ymd(interp, &SPEC, rest, &mut parts) {
        if err.class_name_is("OverflowError") {
            return Err(value_error("ISO calendar component out of range"));
        }
        return Err(err);
    }
    let [year, week, day] = parts;
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return Err(value_error(format!("Year is out of range: {year}")));
    }
    match iso_to_ymd(year, week, day) {
        Ok((y, m, d)) => new_date_subclass(interp, &cls, y, m, d),
        Err(IsoError::Week) => Err(value_error(format!("Invalid week: {week}"))),
        Err(IsoError::Day) => Err(value_error(format!("Invalid day: {day} (range is [1, 7])"))),
    }
}

pub(super) fn date_repr(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let ymd = ymd_of(&this).ok_or_else(|| descriptor_error("__repr__", "datetime.date", &this))?;
    Ok(Value::string(format!(
        "{}({}, {}, {})",
        tp_name(&this),
        ymd.year,
        ymd.month,
        ymd.day
    )))
}

pub(super) fn iso_date(ymd: Ymd) -> String {
    format!("{:04}-{:02}-{:02}", ymd.year, ymd.month, ymd.day)
}

pub(super) fn date_isoformat(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, ymd, rest) = recv_date("isoformat", args)?;
    no_args("date.isoformat", rest)?;
    Ok(Value::string(iso_date(ymd)))
}

pub(super) fn date_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let Some(ymd) = ymd_of(&this) else {
        return Err(descriptor_error("__str__", "datetime.date", &this));
    };
    if exact(&this, Kind::Date) {
        return Ok(Value::string(iso_date(ymd)));
    }
    call_method(interp, &this, "isoformat", Vec::new())
}

pub(super) fn date_ctime(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, ymd, rest) = recv_date("ctime", args)?;
    no_args("date.ctime", rest)?;
    Ok(Value::string(format_ctime(ymd, 0, 0, 0)))
}

const STRFTIME_SPEC: Spec = Spec {
    fname: Some("strftime"),
    kwlist: &["format"],
    min: 1,
    max: 1,
};

/// `"U:strftime"`: the format argument.
pub(super) fn strftime_format_arg(rest: &[ExpandedCallArg]) -> Result<String> {
    let mut format = String::new();
    parse(&STRFTIME_SPEC, rest, |i, v| {
        format = str_text(v).ok_or_else(|| conversion_error(&STRFTIME_SPEC, i, "str", v))?;
        Ok(())
    })?;
    Ok(format)
}

/// `date_strftime` (also `datetime.strftime`).
pub(super) fn date_strftime(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, ymd, rest) = recv_date("strftime", args)?;
    let format = strftime_format_arg(rest)?;
    let (tzinfo, us) = match payload(&this) {
        Some(Payload::DateTime(_, hms)) => (hms.tz(), hms.us),
        _ => (Value::none(), 0),
    };
    // `self.timetuple()` (overridable by subclasses).
    let tt = if exact(&this, Kind::Date) {
        date_time_tuple(ymd, 0, 0, 0)
    } else if exact(&this, Kind::DateTime) {
        let Some(Payload::DateTime(_, hms)) = payload(&this) else {
            unreachable!("exact datetime holds a DateTime payload");
        };
        // `datetime.timetuple()` consults `dst()`.
        call_offset(interp, &hms.tz(), OffsetKind::Dst, &this)?;
        date_time_tuple(ymd, hms.hour, hms.minute, hms.second)
    } else {
        let tuple = call_method(interp, &this, "timetuple", Vec::new())?;
        time_tuple_fields(interp, &tuple)?
    };
    let text = strftime_object(interp, &format, &tt, &tzinfo, &this, us)?;
    Ok(Value::string(text))
}

/// `date_format` (`__format__` of `date`, `time` and `datetime`).
pub(super) fn date_format(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let this = this.clone();
    let values = exact_varargs("__format__", 1, rest)?;
    let Some(format) = str_text(values[0]) else {
        return Err(type_error(format!(
            "__format__() argument 1 must be str, not {}",
            super::args::arg_type_name(values[0])
        )));
    };
    if format.is_empty() {
        return call(interp, Value::builtin_function("str"), vec![this]);
    }
    call_method(interp, &this, "strftime", vec![values[0].clone()])
}

pub(super) fn date_timetuple(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, ymd, rest) = recv_date("timetuple", args)?;
    no_args("date.timetuple", rest)?;
    Ok(build_struct_time(ymd, 0, 0, 0, -1))
}

pub(super) fn date_toordinal(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, ymd, rest) = recv_date("toordinal", args)?;
    no_args("date.toordinal", rest)?;
    Ok(Value::int(ymd_to_ord(ymd.year, ymd.month, ymd.day)))
}

pub(super) fn date_weekday(args: &[ExpandedCallArg], iso: bool) -> Result<Value> {
    let name = if iso { "isoweekday" } else { "weekday" };
    let (_, ymd, rest) = recv_date(name, args)?;
    no_args(&format!("date.{name}"), rest)?;
    Ok(Value::int(
        weekday(ymd.year, ymd.month, ymd.day) + i64::from(iso),
    ))
}

pub(super) fn date_isocalendar(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, ymd, rest) = recv_date("isocalendar", args)?;
    no_args("date.isocalendar", rest)?;
    let (y, w, d) = calc_iso_calendar(ymd.year, ymd.month, ymd.day);
    new_iso_calendar_date(&classes()?.iso_calendar_date, y, w, d)
}

pub(super) fn date_replace(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("replace"),
        kwlist: &["year", "month", "day"],
        min: 0,
        max: 3,
    };
    let (this, ymd, rest) = recv_date("replace", args)?;
    let mut parts = [ymd.year, ymd.month, ymd.day];
    parse_ymd(interp, &SPEC, rest, &mut parts)?;
    let class = class_of(&this).ok_or_else(|| type_error("replace() requires an instance"))?;
    // `date_new(Py_TYPE(self), (y, m, d))`: no subclass `__new__` / `__init__`.
    new_date_in(&class, parts[0], parts[1], parts[2])
}

pub(super) fn date_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let ymd = ymd_of(&this).ok_or_else(|| descriptor_error("__hash__", "datetime.date", &this))?;
    if let Some(h) = cached_hash(&this) {
        return Ok(Value::int(h));
    }
    let h = bytes_hash(interp, &ymd.bytes())?;
    store_hash(&this, h);
    Ok(Value::int(h))
}

pub(super) fn date_reduce(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, ymd, rest) = recv_date("__reduce__", args)?;
    no_args("date.__reduce__", rest)?;
    let cls = type_of(&this)?;
    Ok(Value::tuple(vec![
        cls,
        Value::tuple(vec![Value::bytes(ymd.bytes().to_vec())]),
    ]))
}

pub(super) fn date_compare(args: &[ExpandedCallArg], op: CmpOp) -> Result<Value> {
    let (this, other) = slot_arg(args)?;
    let Some(a) = ymd_of(&this) else {
        return Err(descriptor_error("__eq__", "datetime.date", &this));
    };
    Ok(match ymd_of(other) {
        Some(b) => cmp_result(a.bytes().cmp(&b.bytes()), op),
        None => Value::not_implemented(),
    })
}

/// `add_date_timedelta(date, delta, negate)`.
fn add_date_delta(
    interp: &mut Interpreter,
    date: &Value,
    ymd: Ymd,
    delta: Delta,
    negate: bool,
) -> Result<Value> {
    let (mut y, mut m) = (ymd.year, ymd.month);
    let mut d = ymd.day + if negate { -delta.days } else { delta.days };
    normalize_date(&mut y, &mut m, &mut d)?;
    let cls = type_of(date)?;
    new_date_subclass(interp, &cls, y, m, d)
}

/// `date_add(left, right)`.
pub(super) fn date_add(interp: &mut Interpreter, left: &Value, right: &Value) -> Result<Value> {
    if super::state::is_datetime(left) || super::state::is_datetime(right) {
        return Ok(Value::not_implemented());
    }
    if let Some(ymd) = ymd_of(left) {
        if let Some(delta) = delta_of(right) {
            return add_date_delta(interp, left, ymd, delta, false);
        }
    } else if let (Some(delta), Some(ymd)) = (delta_of(left), ymd_of(right)) {
        return add_date_delta(interp, right, ymd, delta, false);
    }
    Ok(Value::not_implemented())
}

/// `date_subtract(left, right)`.
pub(super) fn date_subtract(
    interp: &mut Interpreter,
    left: &Value,
    right: &Value,
) -> Result<Value> {
    if super::state::is_datetime(left) || super::state::is_datetime(right) {
        return Ok(Value::not_implemented());
    }
    if let Some(a) = ymd_of(left) {
        if let Some(b) = ymd_of(right) {
            let days = ymd_to_ord(a.year, a.month, a.day) - ymd_to_ord(b.year, b.month, b.day);
            return new_delta(days, 0, 0);
        }
        if let Some(delta) = delta_of(right) {
            return add_date_delta(interp, left, a, delta, true);
        }
    }
    Ok(Value::not_implemented())
}

/// A `date` number slot as `__op__` / `__rop__`.
pub(super) fn date_binary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    subtract: bool,
    reflected: bool,
) -> Result<Value> {
    let (this, other) = slot_arg(args)?;
    if ymd_of(&this).is_none() {
        return Err(descriptor_error("__add__", "datetime.date", &this));
    }
    let (left, right) = if reflected {
        (other.clone(), this)
    } else {
        (this, other.clone())
    };
    if subtract {
        date_subtract(interp, &left, &right)
    } else {
        date_add(interp, &left, &right)
    }
}

// ── IsoCalendarDate ─────────────────────────────────────────────────────────

pub(super) fn new_iso_calendar_date(
    class: &ClassRc,
    year: i64,
    week: i64,
    weekday: i64,
) -> Result<Value> {
    let mut attrs = crate::value::InstanceAttrs::new();
    attrs.set_builtin_data(Value::tuple(vec![
        Value::int(year),
        Value::int(week),
        Value::int(weekday),
    ]));
    Ok(Value::py_instance(Rc::new(std::cell::RefCell::new(
        crate::value::PyInstance {
            class: Rc::clone(class),
            attrs,
        },
    ))))
}

pub(super) fn iso_calendar_new(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("IsoCalendarDate"),
        kwlist: &["year", "week", "weekday"],
        min: 3,
        max: 3,
    };
    let Some((first, rest)) = args.split_first() else {
        return Err(type_error(
            "IsoCalendarDate.__new__(): not enough arguments",
        ));
    };
    let ValueKind::PyClass(class) = first.value.kind() else {
        return Err(type_error(
            "IsoCalendarDate.__new__(X): X is not a type object",
        ));
    };
    let class = Rc::clone(class);
    let mut parts = [0i64; 3];
    parse_ymd(interp, &SPEC, rest, &mut parts)?;
    new_iso_calendar_date(&class, parts[0], parts[1], parts[2])
}

/// The `(year, week, weekday)` items of an `IsoCalendarDate`.
pub(super) fn iso_calendar_items(value: &Value) -> Result<Vec<Value>> {
    if let ValueKind::PyInstance(inst) = value.kind()
        && let Some(data) = inst.borrow().attrs.builtin_data()
        && let ValueKind::Tuple(items) = data.kind()
    {
        return Ok(items.to_vec());
    }
    Err(type_error(format!(
        "descriptor requires a 'datetime.IsoCalendarDate' object but received a '{}'",
        tp_name(value)
    )))
}

pub(super) fn iso_calendar_field(args: &[ExpandedCallArg], index: usize) -> Result<Value> {
    let (this, _) = receiver(args)?;
    let items = iso_calendar_items(this)?;
    items
        .get(index)
        .cloned()
        .ok_or_else(|| PyError::named("IndexError", "tuple index out of range"))
}

pub(super) fn iso_calendar_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = slot_self(args)?;
    let items = iso_calendar_items(&this)?;
    let mut parts = Vec::with_capacity(3);
    for item in items.iter().take(3) {
        let text = call(interp, Value::builtin_function("str"), vec![item.clone()])?;
        parts.push(str_text(&text).unwrap_or_default());
    }
    let name: String = tp_name(&this).chars().take(200).collect();
    Ok(Value::string(format!(
        "{name}(year={}, week={}, weekday={})",
        parts.first().cloned().unwrap_or_default(),
        parts.get(1).cloned().unwrap_or_default(),
        parts.get(2).cloned().unwrap_or_default()
    )))
}

pub(super) fn iso_calendar_reduce(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    no_args("IsoCalendarDate.__reduce__", rest)?;
    let items = iso_calendar_items(this)?;
    let tuple_class = crate::interpreter::primitive_class_by_name("tuple")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("tuple class missing".to_string()))?;
    Ok(Value::tuple(vec![
        tuple_class,
        Value::tuple(vec![Value::tuple(items)]),
    ]))
}

// ── tzinfo ──────────────────────────────────────────────────────────────────

pub(super) fn tzinfo_new(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, class, _) = validate_new_receiver("datetime.tzinfo", Kind::TzInfo, args)?;
    Ok(Value::py_instance(Rc::new(std::cell::RefCell::new(
        crate::value::PyInstance {
            class: Rc::clone(class),
            attrs: crate::value::InstanceAttrs::new(),
        },
    ))))
}

pub(super) fn tzinfo_nogo(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    let (_, rest) = recv_tzinfo(name, args)?;
    one_arg(&format!("tzinfo.{name}"), rest)?;
    Err(PyError::named(
        "NotImplementedError",
        format!("a tzinfo subclass must implement {name}()"),
    ))
}

pub(super) fn tzinfo_fromutc(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = recv_tzinfo("fromutc", args)?;
    let dt = one_arg("tzinfo.fromutc", rest)?.clone();
    super::dt_methods::tzinfo_fromutc(interp, &this, &dt)
}

pub(super) fn tzinfo_reduce(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let this = this.clone();
    no_args("tzinfo.__reduce__", rest)?;
    let init_args = match interp.get_attr(&this, "__getinitargs__") {
        Ok(getinitargs) => call(interp, getinitargs, Vec::new())?,
        Err(err) if err.class_name_is("AttributeError") => Value::tuple(Vec::new()),
        Err(err) => return Err(err),
    };
    let state = call_method(interp, &this, "__getstate__", Vec::new())?;
    let cls = type_of(&this)?;
    Ok(Value::tuple(vec![cls, init_args, state]))
}

// ── timezone ────────────────────────────────────────────────────────────────

pub(super) fn timezone_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SPEC: Spec = Spec {
        fname: Some("timezone"),
        kwlist: &["offset", "name"],
        min: 1,
        max: 2,
    };
    let (_, _, rest) = validate_new_receiver("datetime.timezone", Kind::TimeZone, args)?;
    let mut offset = Value::none();
    let mut name = None;
    parse(&SPEC, rest, |i, v| {
        if i == 0 {
            if delta_of(v).is_none() {
                return Err(conversion_error(&SPEC, i, "datetime.timedelta", v));
            }
            offset = v.clone();
        } else {
            if str_text(v).is_none() {
                return Err(conversion_error(&SPEC, i, "str", v));
            }
            name = Some(v.clone());
        }
        Ok(())
    })?;
    new_timezone(interp, &offset, name)
}

/// `_timezone_check_argument(dt, meth)`.
fn timezone_check_argument(dt: &Value, meth: &str) -> Result<()> {
    if dt.is_none() || super::state::is_datetime(dt) {
        return Ok(());
    }
    Err(type_error(format!(
        "{meth}(dt) argument must be a datetime instance or None, not {}",
        tp_name(dt)
    )))
}

pub(super) fn timezone_tzname(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _, rest) = recv_tz("tzname", args)?;
    let dt = one_arg("timezone.tzname", rest)?;
    timezone_check_argument(dt, "tzname")?;
    Ok(timezone_name(&this))
}

pub(super) fn timezone_utcoffset(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, tz, rest) = recv_tz("utcoffset", args)?;
    let dt = one_arg("timezone.utcoffset", rest)?;
    timezone_check_argument(dt, "utcoffset")?;
    Ok(tz.offset.clone())
}

pub(super) fn timezone_dst(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, _, rest) = recv_tz("dst", args)?;
    let dt = one_arg("timezone.dst", rest)?;
    timezone_check_argument(dt, "dst")?;
    Ok(Value::none())
}

pub(super) fn timezone_fromutc(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, tz, rest) = recv_tz("fromutc", args)?;
    let dt = one_arg("timezone.fromutc", rest)?.clone();
    let Some((ymd, hms)) = super::state::datetime_of(&dt) else {
        return Err(type_error("fromutc: argument must be a datetime"));
    };
    if !hms
        .tzinfo
        .as_ref()
        .is_some_and(|t| t.is_identical_to(&this))
    {
        return Err(value_error("fromutc: dt.tzinfo is not self"));
    }
    super::dt_methods::add_datetime_delta(interp, &dt, ymd, &hms, tz.delta, 1)
}

pub(super) fn timezone_getinitargs(args: &[ExpandedCallArg]) -> Result<Value> {
    let (_, tz, rest) = recv_tz("__getinitargs__", args)?;
    no_args("timezone.__getinitargs__", rest)?;
    let mut items = vec![tz.offset.clone()];
    if let Some(name) = &tz.name {
        items.push(name.clone());
    }
    Ok(Value::tuple(items))
}

pub(super) fn timezone_compare(args: &[ExpandedCallArg], op: CmpOp) -> Result<Value> {
    let (this, other) = slot_arg(args)?;
    let Some(a) = timezone_of(&this) else {
        return Err(descriptor_error("__eq__", "datetime.timezone", &this));
    };
    if !matches!(op, CmpOp::Eq | CmpOp::Ne) {
        return Ok(Value::not_implemented());
    }
    Ok(match timezone_of(other) {
        Some(b) => cmp_result(a.delta.cmp(b.delta), op),
        None => Value::not_implemented(),
    })
}

pub(super) fn timezone_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let tz = timezone_of(&this)
        .ok_or_else(|| descriptor_error("__hash__", "datetime.timezone", &this))?;
    // `delta_hash(self->offset)`, cached on the offset object.
    if let Some(h) = cached_hash(&tz.offset) {
        return Ok(Value::int(h));
    }
    let h = delta::hash(interp, tz.delta)?;
    store_hash(&tz.offset, h);
    Ok(Value::int(h))
}

pub(super) fn timezone_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    let tz = timezone_of(&this)
        .ok_or_else(|| descriptor_error("__repr__", "datetime.timezone", &this))?;
    let type_name = tp_name(&this);
    if super::tz::is_utc(&this) {
        return Ok(Value::string(format!("{type_name}.utc")));
    }
    let offset = render_value_repr(interp, &tz.offset)?;
    Ok(Value::string(match &tz.name {
        None => format!("{type_name}({offset})"),
        Some(name) => format!(
            "{type_name}({offset}, {})",
            render_value_repr(interp, name)?
        ),
    }))
}

pub(super) fn timezone_str(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = slot_self(args)?;
    if timezone_of(&this).is_none() {
        return Err(descriptor_error("__str__", "datetime.timezone", &this));
    }
    Ok(timezone_name(&this))
}
