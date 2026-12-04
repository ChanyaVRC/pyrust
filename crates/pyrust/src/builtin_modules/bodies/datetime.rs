// `datetime` module — 100% native-Rust Python 3.12 implementation (issues
// #2805, #3609); there is no Python-source injection.
//
// CPython 3.12's `datetime` re-exports the C accelerator `_datetime`
// (`Modules/_datetimemodule.c`), so this is a port of that C module:
// `timedelta`, `date`, `tzinfo`, `timezone`, `time`, `datetime` and the
// hidden `IsoCalendarDate` tuple type, with the same algorithms, argument
// parsing (`getargs.c` wording), error messages, comparison / hashing rules
// (PEP 495 `fold`), dynamic dispatch points (`str()` calls
// `self.isoformat()`, `strftime()` calls `self.timetuple()`, tzinfo methods
// are looked up on the tzinfo object, subclass constructors are called for
// subclass results) and compact pickle states.
//
// Each instance is a `PyInstance` of the module class (or a Python
// subclass) carrying an invisible native payload (`datetime/state.rs`);
// `post_load_init` installs the class constants (`min`, `max`,
// `resolution`, `timezone.utc`), makes the C types final / dict-less where
// CPython's are, and records the classes in a `gil_local!` registry.
//
// Submodules: `args` (getargs), `calendar` (ordinal math and normalizers),
// `iso_parse` (`fromisoformat`), `strftime`, `state`
// (payloads, registry, constructors), `delta` (timedelta), `tz` (tzinfo
// calls), `local` (timestamps and local time), `methods` / `dt_methods`
// (method bodies).
//
// `datetime_CAPI` is an opaque `PyCapsule` placeholder: there is no C API to
// export, but the attribute and its type match CPython's.
//
// Reference: <https://docs.python.org/3/library/datetime.html>

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};
use pyrust_derive::pyrust_module;

#[path = "datetime/args.rs"]
mod args;
#[path = "datetime/calendar.rs"]
mod calendar;
#[path = "datetime/delta.rs"]
mod delta;
#[path = "datetime/docs.rs"]
mod docs;
#[path = "datetime/dt_methods.rs"]
mod dt_methods;
#[path = "datetime/iso_parse.rs"]
mod iso_parse;
#[path = "datetime/local.rs"]
mod local;
#[path = "datetime/methods.rs"]
mod methods;
#[path = "datetime/state.rs"]
mod state;
#[path = "datetime/strftime.rs"]
mod strftime;
#[path = "datetime/tz.rs"]
mod tz;

use delta::DeltaOp;
use methods::CmpOp;
use state::{ClassRc, Delta, Hms, Payload, Ymd};
use tz::OffsetKind;

/// The `tzinfo` that `_strptime._strptime_datetime` appends to `cls(*args)`
/// for a parsed UTC offset.
pub(crate) fn strptime_tzinfo(
    interp: &mut Interpreter,
    gmtoff: i64,
    gmtoff_fraction: i64,
    tzname: Option<&str>,
) -> Result<Value> {
    dt_methods::strptime_tzinfo(interp, gmtoff, gmtoff_fraction, tzname)
}

/// Construct a `datetime.timedelta(seconds=seconds)` in the current interpreter.
pub(crate) fn make_timedelta_seconds(seconds: i64) -> Result<Value> {
    state::new_delta(0, seconds, 0)
}

/// Unpacked components of a `datetime.datetime` instance for internal stdlib callers.
pub(crate) struct DateTimeParts {
    pub(crate) year: i64,
    pub(crate) month: i64,
    pub(crate) day: i64,
    pub(crate) hour: i64,
    pub(crate) minute: i64,
    pub(crate) second: i64,
    pub(crate) fold: i64,
    pub(crate) tzinfo: Option<Value>,
}

/// Extract unpacked fields when `value` is a `datetime.datetime` instance
/// (including subclasses).
pub(crate) fn extract_datetime_parts(value: &Value) -> Option<DateTimeParts> {
    let (ymd, hms) = state::datetime_of(value)?;
    Some(DateTimeParts {
        year: ymd.year,
        month: ymd.month,
        day: ymd.day,
        hour: hms.hour,
        minute: hms.minute,
        second: hms.second,
        fold: hms.fold,
        tzinfo: hms.tzinfo,
    })
}

/// The docstring of a native callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// CPython's module namespace order for the names this module binds.
const MODULE_ORDER: &[&str] = &[
    "date",
    "datetime",
    "time",
    "timedelta",
    "tzinfo",
    "timezone",
    "MINYEAR",
    "MAXYEAR",
    "datetime_CAPI",
    "UTC",
    "__all__",
];

fn module_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    match module.borrow().attrs.get(name).map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("datetime: missing class {name}"))),
    }
}

fn set_class_attrs(class: &ClassRc, attrs: Vec<(&str, Value)>) {
    let mut class = class.borrow_mut();
    for (name, value) in attrs {
        class.attrs.insert(name.to_string(), value);
    }
    class.bump_mutation_version();
}

/// Post-import hook: class constants, CPython type flags and the registry.
pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let date = module_class(module, "date")?;
    let datetime = module_class(module, "datetime")?;
    let time = module_class(module, "time")?;
    let timedelta = module_class(module, "timedelta")?;
    let tzinfo = module_class(module, "tzinfo")?;
    let timezone = module_class(module, "timezone")?;
    let iso_calendar_date = module_class(module, "IsoCalendarDate")?;
    let capsule = module_class(module, "PyCapsule")?;
    {
        // The hidden `PyCapsule` type of `builtins`: no instance `__dict__`,
        // not creatable or subclassable from Python.
        let mut class = capsule.borrow_mut();
        class.error_name = Some("PyCapsule");
        class.slots = Some(Default::default());
        class.non_subclassable_name = Some("PyCapsule");
        class
            .attrs
            .insert("__module__".to_string(), Value::string("builtins"));
        class.bump_mutation_version();
    }

    for (class, tp_name) in [
        (&date, "datetime.date"),
        (&datetime, "datetime.datetime"),
        (&time, "datetime.time"),
        (&timedelta, "datetime.timedelta"),
        (&tzinfo, "datetime.tzinfo"),
        (&timezone, "datetime.timezone"),
        (&iso_calendar_date, "datetime.IsoCalendarDate"),
    ] {
        let mut class = class.borrow_mut();
        class.error_name = Some(tp_name);
        // The C types have no instance `__dict__` (Python subclasses do).
        class.slots = Some(Default::default());
        if matches!(tp_name, "datetime.timezone" | "datetime.IsoCalendarDate") {
            class.non_subclassable_name = Some(tp_name);
        }
    }

    let delta = |days, seconds, us| -> Result<Value> {
        state::alloc(
            &timedelta,
            Payload::Delta(state::check_delta(Delta { days, seconds, us })?),
        )
    };
    let zero = delta(0, 0, 0)?;
    let utc = state::create_timezone(&timezone, zero, Delta::default(), None)?;
    let tz_min = state::create_timezone(
        &timezone,
        delta(-1, 60, 0)?,
        Delta {
            days: -1,
            seconds: 60,
            us: 0,
        },
        None,
    )?;
    let tz_max = state::create_timezone(
        &timezone,
        delta(0, (23 * 60 + 59) * 60, 0)?,
        Delta {
            days: 0,
            seconds: (23 * 60 + 59) * 60,
            us: 0,
        },
        None,
    )?;
    let naive_time = |hour, minute, second, us| Hms {
        hour,
        minute,
        second,
        us,
        fold: 0,
        tzinfo: None,
    };
    let ymd = |year, month, day| Ymd { year, month, day };
    let epoch = state::alloc(
        &datetime,
        Payload::DateTime(
            ymd(1970, 1, 1),
            Hms {
                tzinfo: Some(utc.clone()),
                ..naive_time(0, 0, 0, 0)
            },
        ),
    )?;

    set_class_attrs(
        &timedelta,
        vec![
            ("min", delta(-calendar::MAX_DELTA_DAYS, 0, 0)?),
            ("max", delta(calendar::MAX_DELTA_DAYS, 86_399, 999_999)?),
            ("resolution", delta(0, 0, 1)?),
        ],
    );
    set_class_attrs(
        &date,
        vec![
            ("min", state::alloc(&date, Payload::Date(ymd(1, 1, 1)))?),
            (
                "max",
                state::alloc(&date, Payload::Date(ymd(9999, 12, 31)))?,
            ),
            ("resolution", delta(1, 0, 0)?),
        ],
    );
    set_class_attrs(
        &time,
        vec![
            (
                "min",
                state::alloc(&time, Payload::Time(naive_time(0, 0, 0, 0)))?,
            ),
            (
                "max",
                state::alloc(&time, Payload::Time(naive_time(23, 59, 59, 999_999)))?,
            ),
            ("resolution", delta(0, 0, 1)?),
        ],
    );
    set_class_attrs(
        &datetime,
        vec![
            (
                "min",
                state::alloc(
                    &datetime,
                    Payload::DateTime(ymd(1, 1, 1), naive_time(0, 0, 0, 0)),
                )?,
            ),
            (
                "max",
                state::alloc(
                    &datetime,
                    Payload::DateTime(ymd(9999, 12, 31), naive_time(23, 59, 59, 999_999)),
                )?,
            ),
            ("resolution", delta(0, 0, 1)?),
        ],
    );
    set_class_attrs(
        &timezone,
        vec![("utc", utc.clone()), ("min", tz_min), ("max", tz_max)],
    );

    state::register(state::Classes {
        date,
        datetime,
        time,
        timedelta,
        tzinfo,
        timezone,
        iso_calendar_date,
        utc: utc.clone(),
        epoch,
    });

    let mut module = module.borrow_mut();
    module.attrs.shift_remove("IsoCalendarDate");
    module.attrs.shift_remove("PyCapsule");
    module
        .attrs
        .insert("datetime_CAPI".to_string(), new_capsule(&capsule));
    module.attrs.insert("UTC".to_string(), utc);
    for name in MODULE_ORDER {
        if let Some(value) = module.attrs.shift_remove(*name) {
            module.attrs.insert((*name).to_string(), value);
        }
    }
    Ok(())
}

fn hms_int(f: fn(&Hms) -> i64) -> impl Fn(&Hms) -> Value {
    move |h| Value::int(f(h))
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "MINYEAR" => Value::int(calendar::MIN_YEAR),
        "MAXYEAR" => Value::int(calendar::MAX_YEAR),
        "__all__" => Value::tuple(
            ["date", "datetime", "time", "timedelta", "timezone", "tzinfo", "MINYEAR",
             "MAXYEAR", "UTC"]
                .into_iter()
                .map(Value::string)
                .collect(),
        ),
    }

    class timedelta {
        constants {
            "__doc__" => Value::string(docs::TIMEDELTA_DOC),
        }

        fn __new__(args) -> Result<Value> {
            methods::delta_new(args)
        }

        #[getter]
        fn days(args) -> Result<Value> {
            methods::delta_field(args, |d| d.days)
        }

        #[getter]
        fn seconds(args) -> Result<Value> {
            methods::delta_field(args, |d| d.seconds)
        }

        #[getter]
        fn microseconds(args) -> Result<Value> {
            methods::delta_field(args, |d| d.us)
        }

        fn total_seconds(args) -> Result<Value> {
            methods::delta_total_seconds(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::delta_reduce(args)
        }

        fn __repr__(args) -> Result<Value> {
            methods::delta_repr(args)
        }

        fn __str__(args) -> Result<Value> {
            methods::delta_str(args)
        }

        fn __hash__(args) -> Result<Value> {
            methods::delta_hash(_interp, args)
        }

        fn __bool__(args) -> Result<Value> {
            methods::delta_bool(args)
        }

        fn __add__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::Add, false)
        }

        fn __radd__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::Add, true)
        }

        fn __sub__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::Sub, false)
        }

        fn __rsub__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::Sub, true)
        }

        fn __mul__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::Mul, false)
        }

        fn __rmul__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::Mul, true)
        }

        fn __floordiv__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::FloorDiv, false)
        }

        fn __rfloordiv__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::FloorDiv, true)
        }

        fn __truediv__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::TrueDiv, false)
        }

        fn __rtruediv__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::TrueDiv, true)
        }

        fn __mod__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::Mod, false)
        }

        fn __rmod__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::Mod, true)
        }

        fn __divmod__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::DivMod, false)
        }

        fn __rdivmod__(args) -> Result<Value> {
            methods::delta_binary(_interp, args, DeltaOp::DivMod, true)
        }

        fn __neg__(args) -> Result<Value> {
            methods::delta_unary(args, b'-')
        }

        fn __pos__(args) -> Result<Value> {
            methods::delta_unary(args, b'+')
        }

        fn __abs__(args) -> Result<Value> {
            methods::delta_unary(args, b'a')
        }

        fn __eq__(args) -> Result<Value> {
            methods::delta_compare(args, CmpOp::Eq)
        }

        fn __ne__(args) -> Result<Value> {
            methods::delta_compare(args, CmpOp::Ne)
        }

        fn __lt__(args) -> Result<Value> {
            methods::delta_compare(args, CmpOp::Lt)
        }

        fn __le__(args) -> Result<Value> {
            methods::delta_compare(args, CmpOp::Le)
        }

        fn __gt__(args) -> Result<Value> {
            methods::delta_compare(args, CmpOp::Gt)
        }

        fn __ge__(args) -> Result<Value> {
            methods::delta_compare(args, CmpOp::Ge)
        }
    }

    class date {
        constants {
            "__doc__" => Value::string(docs::DATE_DOC),
        }

        fn __new__(args) -> Result<Value> {
            methods::date_new(_interp, args)
        }

        #[classmethod]
        fn fromtimestamp(args) -> Result<Value> {
            methods::date_fromtimestamp(_interp, args)
        }

        #[classmethod]
        fn fromordinal(args) -> Result<Value> {
            methods::date_fromordinal(_interp, args)
        }

        #[classmethod]
        fn fromisoformat(args) -> Result<Value> {
            methods::date_fromisoformat(_interp, args)
        }

        #[classmethod]
        fn fromisocalendar(args) -> Result<Value> {
            methods::date_fromisocalendar(_interp, args)
        }

        #[classmethod]
        fn today(args) -> Result<Value> {
            methods::date_today(_interp, args)
        }

        #[getter]
        fn year(args) -> Result<Value> {
            methods::date_field(args, |d| d.year)
        }

        #[getter]
        fn month(args) -> Result<Value> {
            methods::date_field(args, |d| d.month)
        }

        #[getter]
        fn day(args) -> Result<Value> {
            methods::date_field(args, |d| d.day)
        }

        fn ctime(args) -> Result<Value> {
            methods::date_ctime(args)
        }

        fn strftime(args) -> Result<Value> {
            methods::date_strftime(_interp, args)
        }

        fn __format__(args) -> Result<Value> {
            methods::date_format(_interp, args)
        }

        fn timetuple(args) -> Result<Value> {
            methods::date_timetuple(args)
        }

        fn isocalendar(args) -> Result<Value> {
            methods::date_isocalendar(args)
        }

        fn isoformat(args) -> Result<Value> {
            methods::date_isoformat(args)
        }

        fn isoweekday(args) -> Result<Value> {
            methods::date_weekday(args, true)
        }

        fn toordinal(args) -> Result<Value> {
            methods::date_toordinal(args)
        }

        fn weekday(args) -> Result<Value> {
            methods::date_weekday(args, false)
        }

        fn replace(args) -> Result<Value> {
            methods::date_replace(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::date_reduce(args)
        }

        fn __repr__(args) -> Result<Value> {
            methods::date_repr(args)
        }

        fn __str__(args) -> Result<Value> {
            methods::date_str(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            methods::date_hash(_interp, args)
        }

        fn __add__(args) -> Result<Value> {
            methods::date_binary(_interp, args, false, false)
        }

        fn __radd__(args) -> Result<Value> {
            methods::date_binary(_interp, args, false, true)
        }

        fn __sub__(args) -> Result<Value> {
            methods::date_binary(_interp, args, true, false)
        }

        fn __rsub__(args) -> Result<Value> {
            methods::date_binary(_interp, args, true, true)
        }

        fn __eq__(args) -> Result<Value> {
            methods::date_compare(args, CmpOp::Eq)
        }

        fn __ne__(args) -> Result<Value> {
            methods::date_compare(args, CmpOp::Ne)
        }

        fn __lt__(args) -> Result<Value> {
            methods::date_compare(args, CmpOp::Lt)
        }

        fn __le__(args) -> Result<Value> {
            methods::date_compare(args, CmpOp::Le)
        }

        fn __gt__(args) -> Result<Value> {
            methods::date_compare(args, CmpOp::Gt)
        }

        fn __ge__(args) -> Result<Value> {
            methods::date_compare(args, CmpOp::Ge)
        }
    }

    class tzinfo {
        constants {
            "__doc__" => Value::string(docs::TZINFO_DOC),
        }

        fn __new__(args) -> Result<Value> {
            methods::tzinfo_new(args)
        }

        fn tzname(args) -> Result<Value> {
            methods::tzinfo_nogo(args, "tzname")
        }

        fn utcoffset(args) -> Result<Value> {
            methods::tzinfo_nogo(args, "utcoffset")
        }

        fn dst(args) -> Result<Value> {
            methods::tzinfo_nogo(args, "dst")
        }

        fn fromutc(args) -> Result<Value> {
            methods::tzinfo_fromutc(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::tzinfo_reduce(_interp, args)
        }
    }

    class timezone("tzinfo") {
        constants {
            "__doc__" => Value::string(docs::TIMEZONE_DOC),
        }

        fn __new__(args) -> Result<Value> {
            methods::timezone_new(_interp, args)
        }

        fn tzname(args) -> Result<Value> {
            methods::timezone_tzname(args)
        }

        fn utcoffset(args) -> Result<Value> {
            methods::timezone_utcoffset(args)
        }

        fn dst(args) -> Result<Value> {
            methods::timezone_dst(args)
        }

        fn fromutc(args) -> Result<Value> {
            methods::timezone_fromutc(_interp, args)
        }

        fn __getinitargs__(args) -> Result<Value> {
            methods::timezone_getinitargs(args)
        }

        fn __repr__(args) -> Result<Value> {
            methods::timezone_repr(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            methods::timezone_str(args)
        }

        fn __hash__(args) -> Result<Value> {
            methods::timezone_hash(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            methods::timezone_compare(args, CmpOp::Eq)
        }

        fn __ne__(args) -> Result<Value> {
            methods::timezone_compare(args, CmpOp::Ne)
        }

        fn __lt__(args) -> Result<Value> {
            methods::timezone_compare(args, CmpOp::Lt)
        }

        fn __le__(args) -> Result<Value> {
            methods::timezone_compare(args, CmpOp::Le)
        }

        fn __gt__(args) -> Result<Value> {
            methods::timezone_compare(args, CmpOp::Gt)
        }

        fn __ge__(args) -> Result<Value> {
            methods::timezone_compare(args, CmpOp::Ge)
        }
    }

    class time {
        constants {
            "__doc__" => Value::string(docs::TIME_DOC),
        }

        fn __new__(args) -> Result<Value> {
            dt_methods::time_new(_interp, args)
        }

        #[getter]
        fn hour(args) -> Result<Value> {
            dt_methods::time_field(args, hms_int(|h| h.hour))
        }

        #[getter]
        fn minute(args) -> Result<Value> {
            dt_methods::time_field(args, hms_int(|h| h.minute))
        }

        #[getter]
        fn second(args) -> Result<Value> {
            dt_methods::time_field(args, hms_int(|h| h.second))
        }

        #[getter]
        fn microsecond(args) -> Result<Value> {
            dt_methods::time_field(args, hms_int(|h| h.us))
        }

        #[getter]
        fn tzinfo(args) -> Result<Value> {
            dt_methods::time_field(args, Hms::tz)
        }

        #[getter]
        fn fold(args) -> Result<Value> {
            dt_methods::time_field(args, hms_int(|h| h.fold))
        }

        fn isoformat(args) -> Result<Value> {
            dt_methods::time_isoformat(_interp, args)
        }

        fn strftime(args) -> Result<Value> {
            dt_methods::time_strftime(_interp, args)
        }

        fn __format__(args) -> Result<Value> {
            methods::date_format(_interp, args)
        }

        fn utcoffset(args) -> Result<Value> {
            dt_methods::time_offset(_interp, args, OffsetKind::UtcOffset)
        }

        fn tzname(args) -> Result<Value> {
            dt_methods::time_tzname(_interp, args)
        }

        fn dst(args) -> Result<Value> {
            dt_methods::time_offset(_interp, args, OffsetKind::Dst)
        }

        fn replace(args) -> Result<Value> {
            dt_methods::time_replace(_interp, args)
        }

        #[classmethod]
        fn fromisoformat(args) -> Result<Value> {
            dt_methods::time_fromisoformat(_interp, args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            dt_methods::time_reduce_ex(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            dt_methods::time_reduce(args)
        }

        fn __repr__(args) -> Result<Value> {
            dt_methods::time_repr(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            dt_methods::time_str(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            dt_methods::time_hash(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            dt_methods::time_compare(_interp, args, CmpOp::Eq)
        }

        fn __ne__(args) -> Result<Value> {
            dt_methods::time_compare(_interp, args, CmpOp::Ne)
        }

        fn __lt__(args) -> Result<Value> {
            dt_methods::time_compare(_interp, args, CmpOp::Lt)
        }

        fn __le__(args) -> Result<Value> {
            dt_methods::time_compare(_interp, args, CmpOp::Le)
        }

        fn __gt__(args) -> Result<Value> {
            dt_methods::time_compare(_interp, args, CmpOp::Gt)
        }

        fn __ge__(args) -> Result<Value> {
            dt_methods::time_compare(_interp, args, CmpOp::Ge)
        }
    }

    class datetime("date") {
        constants {
            "__doc__" => Value::string(docs::DATETIME_DOC),
        }

        fn __new__(args) -> Result<Value> {
            dt_methods::datetime_new(_interp, args)
        }

        #[getter]
        fn hour(args) -> Result<Value> {
            dt_methods::datetime_field(args, hms_int(|h| h.hour))
        }

        #[getter]
        fn minute(args) -> Result<Value> {
            dt_methods::datetime_field(args, hms_int(|h| h.minute))
        }

        #[getter]
        fn second(args) -> Result<Value> {
            dt_methods::datetime_field(args, hms_int(|h| h.second))
        }

        #[getter]
        fn microsecond(args) -> Result<Value> {
            dt_methods::datetime_field(args, hms_int(|h| h.us))
        }

        #[getter]
        fn tzinfo(args) -> Result<Value> {
            dt_methods::datetime_field(args, Hms::tz)
        }

        #[getter]
        fn fold(args) -> Result<Value> {
            dt_methods::datetime_field(args, hms_int(|h| h.fold))
        }

        #[classmethod]
        fn now(args) -> Result<Value> {
            dt_methods::datetime_now(_interp, args)
        }

        #[classmethod]
        fn utcnow(args) -> Result<Value> {
            dt_methods::datetime_utcnow(_interp, args)
        }

        #[classmethod]
        fn fromtimestamp(args) -> Result<Value> {
            dt_methods::datetime_fromtimestamp(_interp, args)
        }

        #[classmethod]
        fn utcfromtimestamp(args) -> Result<Value> {
            dt_methods::datetime_utcfromtimestamp(_interp, args)
        }

        #[classmethod]
        fn strptime(args) -> Result<Value> {
            dt_methods::datetime_strptime(_interp, args)
        }

        #[classmethod]
        fn combine(args) -> Result<Value> {
            dt_methods::datetime_combine(_interp, args)
        }

        #[classmethod]
        fn fromisoformat(args) -> Result<Value> {
            dt_methods::datetime_fromisoformat(_interp, args)
        }

        fn date(args) -> Result<Value> {
            dt_methods::datetime_date(args)
        }

        fn time(args) -> Result<Value> {
            dt_methods::datetime_time(args, false)
        }

        fn timetz(args) -> Result<Value> {
            dt_methods::datetime_time(args, true)
        }

        fn ctime(args) -> Result<Value> {
            dt_methods::datetime_ctime(args)
        }

        fn timetuple(args) -> Result<Value> {
            dt_methods::datetime_timetuple(_interp, args)
        }

        fn timestamp(args) -> Result<Value> {
            dt_methods::datetime_timestamp(_interp, args)
        }

        fn utctimetuple(args) -> Result<Value> {
            dt_methods::datetime_utctimetuple(_interp, args)
        }

        fn isoformat(args) -> Result<Value> {
            dt_methods::datetime_isoformat(_interp, args)
        }

        fn utcoffset(args) -> Result<Value> {
            dt_methods::datetime_offset(_interp, args, OffsetKind::UtcOffset)
        }

        fn tzname(args) -> Result<Value> {
            dt_methods::datetime_tzname(_interp, args)
        }

        fn dst(args) -> Result<Value> {
            dt_methods::datetime_offset(_interp, args, OffsetKind::Dst)
        }

        fn replace(args) -> Result<Value> {
            dt_methods::datetime_replace(_interp, args)
        }

        fn astimezone(args) -> Result<Value> {
            dt_methods::datetime_astimezone(_interp, args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            dt_methods::datetime_reduce_ex(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            dt_methods::datetime_reduce(args)
        }

        fn __repr__(args) -> Result<Value> {
            dt_methods::datetime_repr(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            dt_methods::datetime_str(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            dt_methods::datetime_hash(_interp, args)
        }

        fn __add__(args) -> Result<Value> {
            dt_methods::datetime_binary(_interp, args, false, false)
        }

        fn __radd__(args) -> Result<Value> {
            dt_methods::datetime_binary(_interp, args, false, true)
        }

        fn __sub__(args) -> Result<Value> {
            dt_methods::datetime_binary(_interp, args, true, false)
        }

        fn __rsub__(args) -> Result<Value> {
            dt_methods::datetime_binary(_interp, args, true, true)
        }

        fn __eq__(args) -> Result<Value> {
            dt_methods::datetime_compare(_interp, args, CmpOp::Eq)
        }

        fn __ne__(args) -> Result<Value> {
            dt_methods::datetime_compare(_interp, args, CmpOp::Ne)
        }

        fn __lt__(args) -> Result<Value> {
            dt_methods::datetime_compare(_interp, args, CmpOp::Lt)
        }

        fn __le__(args) -> Result<Value> {
            dt_methods::datetime_compare(_interp, args, CmpOp::Le)
        }

        fn __gt__(args) -> Result<Value> {
            dt_methods::datetime_compare(_interp, args, CmpOp::Gt)
        }

        fn __ge__(args) -> Result<Value> {
            dt_methods::datetime_compare(_interp, args, CmpOp::Ge)
        }
    }

    class IsoCalendarDate("tuple") {
        constants {
            "__doc__" => Value::string(docs::ISO_CALENDAR_DATE_DOC),
        }

        fn __new__(args) -> Result<Value> {
            methods::iso_calendar_new(_interp, args)
        }

        #[getter]
        fn year(args) -> Result<Value> {
            methods::iso_calendar_field(args, 0)
        }

        #[getter]
        fn week(args) -> Result<Value> {
            methods::iso_calendar_field(args, 1)
        }

        #[getter]
        fn weekday(args) -> Result<Value> {
            methods::iso_calendar_field(args, 2)
        }

        fn __repr__(args) -> Result<Value> {
            methods::iso_calendar_repr(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::iso_calendar_reduce(args)
        }
    }

    class PyCapsule {
        constants {
            "__doc__" => Value::string(docs::CAPSULE_DOC),
        }

        fn __new__(_args) -> Result<Value> {
            Err(PyError::named(
                "TypeError",
                "cannot create 'PyCapsule' instances".to_string(),
            ))
        }

        fn __repr__(args) -> Result<Value> {
            capsule_repr(args)
        }

        fn __reduce_ex__(_args) -> Result<Value> {
            Err(PyError::named(
                "TypeError",
                "cannot pickle 'PyCapsule' object".to_string(),
            ))
        }

        fn __reduce__(_args) -> Result<Value> {
            Err(PyError::named(
                "TypeError",
                "cannot pickle 'PyCapsule' object".to_string(),
            ))
        }
    }
}

/// `<capsule object "datetime.datetime_CAPI" at 0x...>`.
fn capsule_repr(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = args
        .first()
        .map(|arg| &arg.value)
        .ok_or_else(|| PyError::named("TypeError", "descriptor needs an argument".to_string()))?;
    let address = match this.object_id().kind() {
        ValueKind::Int(id) => id as usize,
        _ => 0,
    };
    Ok(Value::string(format!(
        "<capsule object \"{CAPSULE_NAME}\" at {address:#x}>"
    )))
}

/// The `PyCapsule_GetName` of the `datetime_CAPI` capsule.
const CAPSULE_NAME: &str = "datetime.datetime_CAPI";

/// The opaque `datetime_CAPI` capsule instance.
fn new_capsule(class: &ClassRc) -> Value {
    Value::py_instance(Rc::new(RefCell::new(crate::value::PyInstance {
        class: Rc::clone(class),
        attrs: crate::value::InstanceAttrs::new(),
    })))
}
