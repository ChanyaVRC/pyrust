//! Instance payloads, the per-interpreter class registry and the object
//! constructors of the native `datetime` module (`new_delta_ex`,
//! `new_date_ex`, `new_time_ex2`, `new_datetime_ex2`, `new_timezone`, ... in
//! `Modules/_datetimemodule.c`).
//!
//! Every `timedelta` / `date` / `time` / `datetime` / `timezone` instance is a
//! `PyInstance` of the module class (or a Python subclass) whose invisible
//! native slot holds a [`DtState`].  Type tests (`PyDelta_Check`,
//! `PyDate_Check`, ...) look at the payload variant, so they also accept
//! instances of Python subclasses and of classes from an earlier import of
//! the module.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::builtin_modules::macros::native_state::try_with_native_state;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_subclass_of, error_type_name_str, render_value_repr,
};
use crate::value::{PyClass, Value, ValueKind};

use super::calendar::{MAX_DELTA_DAYS, normalize_pair, validate_hms, validate_ymd};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

/// A normalized `timedelta`: `0 <= seconds < 86400`, `0 <= us < 10**6`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) struct Delta {
    pub(super) days: i64,
    pub(super) seconds: i64,
    pub(super) us: i64,
}

impl Delta {
    /// `(days * 86400 + seconds) * 10**6 + us` (fits easily in `i128`).
    pub(super) fn total_us(self) -> i128 {
        (i128::from(self.days) * 86_400 + i128::from(self.seconds)) * 1_000_000
            + i128::from(self.us)
    }

    pub(super) fn is_zero(self) -> bool {
        self.days == 0 && self.seconds == 0 && self.us == 0
    }

    /// `delta_cmp`.
    pub(super) fn cmp(self, other: Delta) -> std::cmp::Ordering {
        (self.days, self.seconds, self.us).cmp(&(other.days, other.seconds, other.us))
    }
}

/// `normalize_d_s_us`.
pub(super) fn normalize_delta(mut days: i64, mut seconds: i64, mut us: i64) -> Delta {
    if !(0..1_000_000).contains(&us) {
        normalize_pair(&mut seconds, &mut us, 1_000_000);
    }
    if !(0..86_400).contains(&seconds) {
        normalize_pair(&mut days, &mut seconds, 86_400);
    }
    Delta { days, seconds, us }
}

/// `check_delta_day_range`.
pub(super) fn check_delta(delta: Delta) -> Result<Delta> {
    if (-MAX_DELTA_DAYS..=MAX_DELTA_DAYS).contains(&delta.days) {
        Ok(delta)
    } else {
        Err(PyError::named(
            "OverflowError",
            format!(
                "days={}; must have magnitude <= {MAX_DELTA_DAYS}",
                delta.days
            ),
        ))
    }
}

/// Date fields (verbatim from a pickle, so possibly out of range).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Ymd {
    pub(super) year: i64,
    pub(super) month: i64,
    pub(super) day: i64,
}

impl Ymd {
    /// The 4-byte `date` state (`_PyDateTime_DATE_DATASIZE`).
    pub(super) fn bytes(self) -> [u8; 4] {
        [
            (self.year >> 8) as u8,
            self.year as u8,
            self.month as u8,
            self.day as u8,
        ]
    }
}

/// Time fields plus `fold` and the optional `tzinfo`.
#[derive(Clone, Debug)]
pub(super) struct Hms {
    pub(super) hour: i64,
    pub(super) minute: i64,
    pub(super) second: i64,
    pub(super) us: i64,
    pub(super) fold: i64,
    pub(super) tzinfo: Option<Value>,
}

impl Hms {
    /// The 6-byte `time` state without the fold bit.
    pub(super) fn bytes(&self) -> [u8; 6] {
        [
            self.hour as u8,
            self.minute as u8,
            self.second as u8,
            (self.us >> 16) as u8,
            (self.us >> 8) as u8,
            self.us as u8,
        ]
    }

    /// `HASTZINFO(self) ? self->tzinfo : Py_None`.
    pub(super) fn tz(&self) -> Value {
        self.tzinfo.clone().unwrap_or_else(Value::none)
    }

    /// Identity of the tzinfo member (`None` for a naive object).
    pub(super) fn same_tz(&self, other: &Hms) -> bool {
        match (&self.tzinfo, &other.tzinfo) {
            (None, None) => true,
            (Some(a), Some(b)) => a.is_identical_to(b),
            _ => false,
        }
    }
}

/// A `datetime.timezone`.
#[derive(Debug)]
pub(super) struct TzData {
    /// The `timedelta` (or subclass) object passed to the constructor.
    pub(super) offset: Value,
    pub(super) delta: Delta,
    /// The `str` name, when one was given.
    pub(super) name: Option<Value>,
}

#[derive(Clone, Debug)]
pub(super) enum Payload {
    Delta(Delta),
    Date(Ymd),
    Time(Hms),
    DateTime(Ymd, Hms),
    TimeZone(Rc<TzData>),
}

/// The native slot of a datetime-module instance.
pub(super) struct DtState {
    pub(super) payload: Payload,
    /// CPython's cached `hashcode`.
    pub(super) hash: Cell<Option<i64>>,
}

/// The payload of a datetime-module instance.
pub(super) fn payload(value: &Value) -> Option<Payload> {
    try_with_native_state::<DtState, _>(value, |s| s.payload.clone())
}

pub(super) fn delta_of(value: &Value) -> Option<Delta> {
    try_with_native_state::<DtState, _>(value, |s| match s.payload {
        Payload::Delta(d) => Some(d),
        _ => None,
    })
    .flatten()
}

/// `PyDate_Check`: the date part of a `date` or `datetime`.
pub(super) fn ymd_of(value: &Value) -> Option<Ymd> {
    try_with_native_state::<DtState, _>(value, |s| match s.payload {
        Payload::Date(d) | Payload::DateTime(d, _) => Some(d),
        _ => None,
    })
    .flatten()
}

pub(super) fn datetime_of(value: &Value) -> Option<(Ymd, Hms)> {
    try_with_native_state::<DtState, _>(value, |s| match &s.payload {
        Payload::DateTime(d, t) => Some((*d, t.clone())),
        _ => None,
    })
    .flatten()
}

pub(super) fn time_of(value: &Value) -> Option<Hms> {
    try_with_native_state::<DtState, _>(value, |s| match &s.payload {
        Payload::Time(t) => Some(t.clone()),
        _ => None,
    })
    .flatten()
}

pub(super) fn timezone_of(value: &Value) -> Option<Rc<TzData>> {
    try_with_native_state::<DtState, _>(value, |s| match &s.payload {
        Payload::TimeZone(tz) => Some(Rc::clone(tz)),
        _ => None,
    })
    .flatten()
}

pub(super) fn is_datetime(value: &Value) -> bool {
    try_with_native_state::<DtState, _>(value, |s| matches!(s.payload, Payload::DateTime(..)))
        .unwrap_or(false)
}

/// Replace a `datetime`'s tzinfo member in place (`datetime_astimezone`
/// rewrites `result->tzinfo` of the object it just built).
pub(super) fn set_tzinfo_in_place(value: &Value, tzinfo: &Value) -> Result<()> {
    crate::builtin_modules::macros::native_state::with_native_state_mut::<DtState, _>(
        value,
        "datetime",
        |s| {
            if let Payload::DateTime(_, hms) = &mut s.payload {
                hms.tzinfo = (!tzinfo.is_none()).then(|| tzinfo.clone());
            }
            s.hash.set(None);
            Ok(())
        },
    )
}

/// The cached hash of a datetime-module instance.
pub(super) fn cached_hash(value: &Value) -> Option<i64> {
    try_with_native_state::<DtState, _>(value, |s| s.hash.get()).flatten()
}

pub(super) fn store_hash(value: &Value, hash: i64) {
    let _ = try_with_native_state::<DtState, _>(value, |s| s.hash.set(Some(hash)));
}

/// `Py_TYPE(value)->tp_name`.
pub(super) fn tp_name(value: &Value) -> String {
    error_type_name_str(value).into_owned()
}

/// `type(value)` as a class.
pub(super) fn class_of(value: &Value) -> Option<ClassRc> {
    match value.kind() {
        ValueKind::PyInstance(inst) => Some(Rc::clone(&inst.borrow().class)),
        _ => None,
    }
}

// ── The class registry ──────────────────────────────────────────────────────

/// The module's classes and the interned objects built from them.
pub(super) struct Classes {
    pub(super) date: ClassRc,
    pub(super) datetime: ClassRc,
    pub(super) time: ClassRc,
    pub(super) timedelta: ClassRc,
    pub(super) tzinfo: ClassRc,
    pub(super) timezone: ClassRc,
    pub(super) iso_calendar_date: ClassRc,
    /// `timezone.utc` (`PyDateTime_TimeZone_UTC`).
    pub(super) utc: Value,
    /// `datetime(1970, 1, 1, tzinfo=timezone.utc)` (`PyDateTime_Epoch`).
    pub(super) epoch: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: the native methods have no module reference, yet they build
//     results of the module's classes, use the interned `timezone.utc` and
//     tell the exact base classes (CPython's static types) from Python
//     subclasses.
// (b) Every import generation is kept (a re-import after
//     `del sys.modules["datetime"]` creates new classes); new objects use the
//     newest, exactness checks accept any, like CPython's single static types
//     shared by every import.
pyrust_core::gil_local! {
    static GENERATIONS: RefCell<Vec<Rc<Classes>>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn register(classes: Classes) {
    crate::interpreter::install_native_new_fast(
        "datetime.date.__new__",
        super::methods::date_new_fast,
    );
    crate::interpreter::install_native_new_fast(
        "datetime.datetime.__new__",
        super::dt_methods::datetime_new_fast,
    );
    crate::interpreter::install_native_new_fast(
        "datetime.timedelta.__new__",
        super::methods::delta_new_fast,
    );
    crate::interpreter::install_native_new_kw_fast(
        "datetime.timedelta.__new__",
        super::methods::delta_new_kw_fast,
    );
    GENERATIONS.with(|g| g.borrow_mut().push(Rc::new(classes)));
}

/// The newest registered generation.
pub(super) fn classes() -> Result<Rc<Classes>> {
    GENERATIONS
        .with(|g| g.borrow().last().cloned())
        .ok_or_else(|| PyError::runtime("datetime is not initialised".to_string()))
}

/// Which module class a test refers to.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Date,
    DateTime,
    Time,
    TimeDelta,
    TzInfo,
    TimeZone,
}

fn pick(classes: &Classes, kind: Kind) -> &ClassRc {
    match kind {
        Kind::Date => &classes.date,
        Kind::DateTime => &classes.datetime,
        Kind::Time => &classes.time,
        Kind::TimeDelta => &classes.timedelta,
        Kind::TzInfo => &classes.tzinfo,
        Kind::TimeZone => &classes.timezone,
    }
}

/// Fast pointer-identity check against the newest registered generation.
#[inline]
pub(super) fn is_exact_current(class: &ClassRc, kind: Kind) -> bool {
    GENERATIONS.with(|g| {
        g.borrow()
            .last()
            .is_some_and(|c| Rc::ptr_eq(pick(c, kind), class))
    })
}

/// `type is <module class>` for any import generation.
pub(super) fn is_exact(class: &ClassRc, kind: Kind) -> bool {
    GENERATIONS.with(|g| {
        g.borrow()
            .iter()
            .rev()
            .any(|c| Rc::ptr_eq(pick(c, kind), class))
    })
}

/// `issubclass(class, <module class>)` for any import generation.
pub(super) fn is_subclass(class: &ClassRc, kind: Kind) -> bool {
    GENERATIONS.with(|g| {
        let gens = g.borrow();
        if gens
            .last()
            .is_some_and(|c| Rc::ptr_eq(pick(c, kind), class))
        {
            return true;
        }
        gens.iter()
            .any(|c| class_is_subclass_of(class, pick(c, kind)))
    })
}

/// `PyTZInfo_Check`.
pub(super) fn is_tzinfo(value: &Value) -> bool {
    match value.kind() {
        ValueKind::PyInstance(inst) => {
            let class = Rc::clone(&inst.borrow().class);
            is_subclass(&class, Kind::TzInfo)
        }
        _ => false,
    }
}

/// `timezone.utc`.
pub(super) fn utc() -> Result<Value> {
    Ok(classes()?.utc.clone())
}

// ── Object construction ─────────────────────────────────────────────────────

/// A new instance of `class` holding `payload` (`tp_alloc` + field setup).
pub(super) fn alloc(class: &ClassRc, payload: Payload) -> Result<Value> {
    let state: Rc<RefCell<dyn std::any::Any>> = Rc::new(RefCell::new(DtState {
        payload,
        hash: Cell::new(None),
    }));
    Ok(Value::py_instance_native_state_inline(
        Rc::clone(class),
        state,
    ))
}

pub(super) fn call(interp: &mut Interpreter, callee: Value, args: Vec<Value>) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

/// `obj.<name>(*args)`.
pub(super) fn call_method(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    args: Vec<Value>,
) -> Result<Value> {
    let method = interp.get_attr(obj, name)?;
    call(interp, method, args)
}

/// `new_delta_ex(d, s, us, normalize, type)` for the base `timedelta`.
pub(super) fn new_delta(days: i64, seconds: i64, us: i64) -> Result<Value> {
    delta_value(normalize_delta(days, seconds, us))
}

/// A `timedelta` holding an already-normalized value.
pub(super) fn delta_value(delta: Delta) -> Result<Value> {
    let delta = check_delta(delta)?;
    alloc(&classes()?.timedelta, Payload::Delta(delta))
}

/// `check_tzinfo_subclass`.
pub(super) fn check_tzinfo_subclass(value: &Value) -> Result<()> {
    if value.is_none() || is_tzinfo(value) {
        return Ok(());
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "tzinfo argument must be None or of a tzinfo subclass, not type '{}'",
            tp_name(value)
        ),
    ))
}

fn tz_member(tzinfo: &Value) -> Option<Value> {
    (!tzinfo.is_none()).then(|| tzinfo.clone())
}

/// `new_date_ex(year, month, day, type)`.
pub(super) fn new_date_in(class: &ClassRc, year: i64, month: i64, day: i64) -> Result<Value> {
    validate_ymd(year, month, day)?;
    alloc(class, Payload::Date(Ymd { year, month, day }))
}

/// `new_date(year, month, day)`.
pub(super) fn new_date(year: i64, month: i64, day: i64) -> Result<Value> {
    new_date_in(&classes()?.date, year, month, day)
}

/// `new_datetime_ex2(...)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn new_datetime_in(
    class: &ClassRc,
    ymd: Ymd,
    hour: i64,
    minute: i64,
    second: i64,
    us: i64,
    tzinfo: &Value,
    fold: i64,
) -> Result<Value> {
    validate_ymd(ymd.year, ymd.month, ymd.day)?;
    validate_hms(hour, minute, second, us, fold)?;
    check_tzinfo_subclass(tzinfo)?;
    alloc(
        class,
        Payload::DateTime(
            ymd,
            Hms {
                hour,
                minute,
                second,
                us,
                fold,
                tzinfo: tz_member(tzinfo),
            },
        ),
    )
}

/// `new_time_ex2(...)`.
pub(super) fn new_time_in(
    class: &ClassRc,
    hour: i64,
    minute: i64,
    second: i64,
    us: i64,
    tzinfo: &Value,
    fold: i64,
) -> Result<Value> {
    validate_hms(hour, minute, second, us, fold)?;
    check_tzinfo_subclass(tzinfo)?;
    alloc(
        class,
        Payload::Time(Hms {
            hour,
            minute,
            second,
            us,
            fold,
            tzinfo: tz_member(tzinfo),
        }),
    )
}

/// `new_date_subclass_ex(year, month, day, cls)`.
pub(super) fn new_date_subclass(
    interp: &mut Interpreter,
    cls: &Value,
    year: i64,
    month: i64,
    day: i64,
) -> Result<Value> {
    if let ValueKind::PyClass(class) = cls.kind() {
        if is_exact(class, Kind::Date) {
            return new_date_in(class, year, month, day);
        }
        if is_exact(class, Kind::DateTime) {
            let ymd = Ymd { year, month, day };
            return new_datetime_in(class, ymd, 0, 0, 0, 0, &Value::none(), 0);
        }
    }
    call(
        interp,
        cls.clone(),
        vec![Value::int(year), Value::int(month), Value::int(day)],
    )
}

/// `new_datetime_subclass_fold_ex(...)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn new_datetime_subclass(
    interp: &mut Interpreter,
    cls: &Value,
    ymd: Ymd,
    hour: i64,
    minute: i64,
    second: i64,
    us: i64,
    tzinfo: &Value,
    fold: i64,
) -> Result<Value> {
    if let ValueKind::PyClass(class) = cls.kind()
        && is_exact(class, Kind::DateTime)
    {
        return new_datetime_in(class, ymd, hour, minute, second, us, tzinfo, fold);
    }
    call(
        interp,
        cls.clone(),
        vec![
            Value::int(ymd.year),
            Value::int(ymd.month),
            Value::int(ymd.day),
            Value::int(hour),
            Value::int(minute),
            Value::int(second),
            Value::int(us),
            tzinfo.clone(),
        ],
    )
}

fn offset_range_error(interp: &mut Interpreter, offset: &Value) -> Result<PyError> {
    Ok(PyError::named(
        "ValueError",
        format!(
            "offset must be a timedelta strictly between -timedelta(hours=24) and \
             timedelta(hours=24), not {}.",
            render_value_repr(interp, offset)?
        ),
    ))
}

/// `-timedelta(hours=24) < delta < timedelta(hours=24)`.
pub(super) fn offset_in_range(delta: Delta) -> bool {
    !((delta.days == -1 && delta.seconds == 0 && delta.us < 1)
        || delta.days < -1
        || delta.days >= 1)
}

/// `create_timezone(offset, name)` (no range check, no `utc` interning).
pub(super) fn create_timezone(
    class: &ClassRc,
    offset: Value,
    delta: Delta,
    name: Option<Value>,
) -> Result<Value> {
    alloc(
        class,
        Payload::TimeZone(Rc::new(TzData {
            offset,
            delta,
            name,
        })),
    )
}

/// `new_timezone(offset, name)`.
pub(super) fn new_timezone(
    interp: &mut Interpreter,
    offset: &Value,
    name: Option<Value>,
) -> Result<Value> {
    let delta = delta_of(offset)
        .ok_or_else(|| PyError::named("TypeError", "offset must be a timedelta"))?;
    let classes = classes()?;
    if name.is_none() && delta.is_zero() {
        return Ok(classes.utc.clone());
    }
    if !offset_in_range(delta) {
        return Err(offset_range_error(interp, offset)?);
    }
    create_timezone(&classes.timezone, offset.clone(), delta, name)
}

/// `tzinfo_from_isoformat_results`.
pub(super) fn tzinfo_from_offset(
    interp: &mut Interpreter,
    offset: Option<(i64, i64)>,
) -> Result<Value> {
    match offset {
        None => Ok(Value::none()),
        Some((0, _)) => utc(),
        Some((seconds, us)) => {
            let delta = new_delta(0, seconds, us)?;
            new_timezone(interp, &delta, None)
        }
    }
}
