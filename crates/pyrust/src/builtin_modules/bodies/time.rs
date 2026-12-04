// `time` module — wall-clock, monotonic and CPU clocks plus the
// `struct_time` calendar conversions (issue #2787).
//
// Included into `pub mod time { … }` declared by the
// `pyrust_builtin_modules!` invocation in `builtin_modules/mod.rs`.
//
// The clock / sleep functions are pure Rust (`std::time` + a process-wide
// monotonic epoch).  UTC calendar conversion (`gmtime`) and the
// `strftime` / `asctime` formatting are pure Rust (proleptic-Gregorian
// integer math).  Local time (`localtime` / `mktime` / `ctime`, `%z` / `%Z`
// and the `timezone` / `altzone` / `daylight` / `tzname` constants, plus
// `tzset` on Unix) goes through the platform C library exactly like CPython
// 3.12.3 — see `time/localtz.rs`, which `datetime` shares (issue #3795).
//
// `struct_time` — the 9-field sequence (plus the `tm_zone` / `tm_gmtoff`
// extra attributes) returned by `gmtime` / `localtime` — is a native
// `pyrust_struct_seq!` type, so it needs no Python source or post-load hook.
//
// Reference: <https://docs.python.org/3/library/time.html>

use std::sync::LazyLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, reject_keyword_args_expanded};
use crate::value::{Value, ValueKind};
use num_traits::ToPrimitive;
use pyrust_derive::pyrust_module;

#[path = "time/localtz.rs"]
pub(crate) mod localtz;

pyrust_struct_seq! {
    pub(crate) struct_time in "time" {
        fields: [
            tm_year, tm_mon, tm_mday, tm_hour, tm_min, tm_sec, tm_wday, tm_yday, tm_isdst
        ],
        extra_fields: [tm_zone, tm_gmtoff],
    }
}

/// Process-wide monotonic reference point. `monotonic()` / `perf_counter()`
/// report seconds elapsed from this instant, so values from different
/// interpreter threads share one comparable clock.
static MONO_EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

pyrust_module! {
    constants {
        "struct_time" => struct_time::class(),
        // Timezone constants, read from the C library at module load like
        // CPython's `init_timezone` (and refreshed by `tzset` on Unix).
        // Offsets are seconds *west* of UTC, as in CPython.
        "timezone" => Value::int(localtz::init_timezone().timezone),
        "altzone"  => Value::int(localtz::init_timezone().altzone),
        "daylight" => Value::int(localtz::init_timezone().daylight),
        "tzname"   => tzname_value(&localtz::init_timezone()),
    }

    /// CPython: time.time() → float.  Seconds since the Unix epoch (UTC).
    /// <https://docs.python.org/3/library/time.html#time.time>
    fn time(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        Ok(Value::float(unix_time_secs()))
    }

    /// CPython: time.time_ns() → int.  Nanoseconds since the Unix epoch.
    /// <https://docs.python.org/3/library/time.html#time.time_ns>
    fn time_ns(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        u128_nanos_to_value(unix_time_nanos())
    }

    /// CPython: time.monotonic() → float.  Monotonic clock in seconds; the
    /// value never decreases.  <https://docs.python.org/3/library/time.html#time.monotonic>
    fn monotonic(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        Ok(Value::float(monotonic_secs()))
    }

    /// CPython: time.monotonic_ns() → int.  Monotonic clock in nanoseconds.
    /// <https://docs.python.org/3/library/time.html#time.monotonic_ns>
    fn monotonic_ns(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        u128_nanos_to_value(monotonic_nanos())
    }

    /// CPython: time.perf_counter() → float.  Highest-resolution timer for
    /// measuring short durations.  pyrust uses the same monotonic source.
    /// <https://docs.python.org/3/library/time.html#time.perf_counter>
    fn perf_counter(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        Ok(Value::float(monotonic_secs()))
    }

    /// CPython: time.perf_counter_ns() → int.  perf_counter in nanoseconds.
    /// <https://docs.python.org/3/library/time.html#time.perf_counter_ns>
    fn perf_counter_ns(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        u128_nanos_to_value(monotonic_nanos())
    }

    /// CPython: time.process_time() → float.  Sum of system and user CPU time
    /// of the current process, in seconds.
    /// <https://docs.python.org/3/library/time.html#time.process_time>
    fn process_time(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        Ok(Value::float(process_time_secs()))
    }

    /// CPython: time.process_time_ns() → int.  process_time in nanoseconds.
    /// <https://docs.python.org/3/library/time.html#time.process_time_ns>
    fn process_time_ns(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        u128_nanos_to_value(process_time_nanos())
    }

    /// CPython: time.thread_time() → float.  Sum of system and user CPU time
    /// of the current thread, in seconds.
    /// <https://docs.python.org/3/library/time.html#time.thread_time>
    fn thread_time(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        Ok(Value::float(thread_time_nanos() as f64 / 1e9))
    }

    /// CPython: time.thread_time_ns() → int.  thread_time in nanoseconds.
    /// <https://docs.python.org/3/library/time.html#time.thread_time_ns>
    fn thread_time_ns(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        u128_nanos_to_value(thread_time_nanos())
    }

    /// CPython: time.get_clock_info(name) → SimpleNamespace.  Describe one of
    /// the clocks behind `time`, `monotonic`, `perf_counter`, `process_time`
    /// and `thread_time`.
    /// <https://docs.python.org/3/library/time.html#time.get_clock_info>
    fn get_clock_info(args) -> Result<Value> {
        const BARE: &str = "get_clock_info";
        reject_keyword_args_expanded(BARE, args)?;
        if args.len() != 1 {
            return Err(PyError::named(
                "TypeError",
                format!("{BARE}() takes exactly 1 argument ({} given)", args.len()),
            ));
        }
        let name = match args[0].value.kind() {
            ValueKind::Str(s) => s.to_string(),
            _ => {
                let type_name = if args[0].value.is_none() {
                    "None".into()
                } else {
                    crate::interpreter::error_type_name_str(&args[0].value)
                };
                return Err(PyError::named(
                    "TypeError",
                    format!("{BARE}() argument 1 must be str, not {type_name}"),
                ));
            }
        };
        let Some(info) = clock_info(&name) else {
            return Err(PyError::named("ValueError", "unknown clock".to_string()));
        };
        let types = _interp.load_module("types")?;
        let namespace = _interp.get_attr(&types, "SimpleNamespace")?;
        let field = |name: &str, value: Value| ExpandedCallArg {
            name: Some(name.to_string()),
            value,
        };
        let fields = [
            field("implementation", Value::string(info.implementation)),
            field("monotonic", Value::bool_(info.monotonic)),
            field("adjustable", Value::bool_(info.adjustable)),
            field("resolution", Value::float(info.resolution)),
        ];
        _interp.call_function_expanded(namespace, &fields)
    }

    /// CPython: time.strptime(string[, format]) → struct_time.  Parse `string`
    /// per `format` (default `'%a %b %d %H:%M:%S %Y'`); delegates to
    /// `_strptime._strptime_time` exactly like `Modules/timemodule.c`.
    /// <https://docs.python.org/3/library/time.html#time.strptime>
    fn strptime(args) -> Result<Value> {
        reject_keyword_args_expanded("strptime", args)?;
        let module = _interp.load_module("_strptime")?;
        let func = _interp.get_attr(&module, "_strptime_time")?;
        _interp.call_function_expanded(func, args)
    }

    /// CPython: time.sleep(secs).  Suspend the calling thread for `secs`
    /// seconds.  A negative value raises ValueError.
    /// <https://docs.python.org/3/library/time.html#time.sleep>
    fn sleep(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        if args.len() != 1 {
            return Err(PyError::named(
                "TypeError",
                format!("{FN_NAME}() takes exactly one argument ({} given)", args.len()),
            ));
        }
        let secs = arg_to_f64(&args[0].value)?;
        if secs.is_nan() {
            // CPython: sleep(nan) raises ValueError.
            return Err(PyError::named(
                "ValueError",
                "Invalid value NaN (not a number)".to_string(),
            ));
        }
        if secs < 0.0 {
            return Err(PyError::named(
                "ValueError",
                "sleep length must be non-negative".to_string(),
            ));
        }
        if secs >= 0.0 {
            _interp.sleep_releasing_gil(std::time::Duration::from_secs_f64(secs))?;
        }
        Ok(Value::none())
    }

    /// CPython: time.gmtime([secs]) → struct_time.  Convert `secs` (default:
    /// now) to a `struct_time` in UTC (`_PyTime_gmtime`: `gmtime_r` /
    /// `gmtime_s`, with their per-platform range errors).
    /// <https://docs.python.org/3/library/time.html#time.gmtime>
    fn gmtime(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        let t = optional_time_t(_interp, FN_NAME, args)?;
        Ok(make_struct_time(&tm_from_c(localtz::gmtime(t)?)))
    }

    /// CPython: time.localtime([secs]) → struct_time.  Convert `secs` (default:
    /// now) to a `struct_time` in local time.
    /// <https://docs.python.org/3/library/time.html#time.localtime>
    fn localtime(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        let t = optional_time_t(_interp, FN_NAME, args)?;
        Ok(make_struct_time(&local_tm(t)?))
    }

    /// CPython: time.asctime([t]) → str.  Format the `struct_time` `t`
    /// (default: current local time) as `'Sun Jun 20 23:21:05 1993'`.
    /// <https://docs.python.org/3/library/time.html#time.asctime>
    fn asctime(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        if args.len() > 1 {
            return Err(PyError::named(
                "TypeError",
                format!("asctime expected at most 1 argument, got {}", args.len()),
            ));
        }
        let tm = match args.first() {
            Some(arg) => {
                let mut tm = struct_time_to_tm(_interp, FN_NAME, &arg.value)?;
                check_tm(&mut tm)?;
                tm
            }
            None => local_tm(now_time_t())?,
        };
        Ok(Value::string(asctime_text(&tm)))
    }

    /// CPython: time.ctime([secs]) → str.  `asctime(localtime(secs))`.
    /// <https://docs.python.org/3/library/time.html#time.ctime>
    fn ctime(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        if args.len() > 1 {
            return Err(PyError::named(
                "TypeError",
                format!("ctime expected at most 1 argument, got {}", args.len()),
            ));
        }
        let t = optional_time_t(_interp, FN_NAME, args)?;
        Ok(Value::string(asctime_text(&local_tm(t)?)))
    }

    /// CPython: time.mktime(t) → float.  Inverse of `localtime`: interpret the
    /// `struct_time` `t` as local time (honouring `tm_isdst` -1 / 0 / 1) and
    /// return seconds since the epoch, via the C library's `mktime`.
    /// <https://docs.python.org/3/library/time.html#time.mktime>
    fn mktime(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        if args.len() != 1 {
            return Err(PyError::named(
                "TypeError",
                format!("{FN_NAME}() takes exactly one argument ({} given)", args.len()),
            ));
        }
        let tm = struct_time_to_tm(_interp, FN_NAME, &args[0].value)?;
        // `gettmarg` stores C ints and decrements the month / day of year
        // in place (wrapping like the C code); `mktime` ignores `tm_wday`.
        let c_int = |n: i64| n as i32;
        let input = localtz::MktimeInput {
            tm_year: c_int(tm.year - 1900),
            tm_mon: c_int(tm.mon).wrapping_sub(1),
            tm_mday: c_int(tm.mday),
            tm_hour: c_int(tm.hour),
            tm_min: c_int(tm.min),
            tm_sec: c_int(tm.sec),
            tm_yday: c_int(tm.yday).wrapping_sub(1),
            tm_isdst: c_int(tm.isdst),
        };
        match localtz::mktime(&input) {
            Some(t) => Ok(Value::float(t as f64)),
            None => Err(PyError::named(
                "OverflowError",
                "mktime argument out of range".to_string(),
            )),
        }
    }

    /// CPython: time.strftime(format[, t]) → str.  Format the `struct_time` `t`
    /// (default: current local time) per the `format` directives.
    /// <https://docs.python.org/3/library/time.html#time.strftime>
    fn strftime(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        if args.is_empty() || args.len() > 2 {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "strftime() takes at least 1 argument ({} given)",
                    args.len()
                ),
            ));
        }
        let fmt = match args[0].value.kind() {
            ValueKind::Str(s) => s.to_string(),
            _ => {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "strftime() argument 1 must be str, not {}",
                        crate::interpreter::value_type_name_str(&args[0].value)
                    ),
                ));
            }
        };
        let mut tm = if args.len() == 2 {
            let mut tm = struct_time_to_tm(_interp, FN_NAME, &args[1].value)?;
            check_tm(&mut tm)?;
            tm
        } else {
            local_tm(now_time_t())?
        };
        // CPython normalizes `tm_isdst` into [-1, 1] before formatting.
        tm.isdst = tm.isdst.clamp(-1, 1);
        Ok(Value::string(&strftime_impl(&fmt, &tm)?))
    }

    /// CPython: time.tzset().  Re-read the `TZ` environment variable and
    /// reset `timezone`, `altzone`, `daylight` and `tzname` (Unix only:
    /// CPython defines it only with a working `tzset(3)`).
    /// <https://docs.python.org/3/library/time.html#time.tzset>
    #[cfg(unix)]
    fn tzset(args) -> Result<Value> {
        reject_keyword_args_expanded(FN_NAME, args)?;
        require_no_args(FN_NAME, args)?;
        let module = _interp.load_module("time")?;
        localtz::tzset();
        let tz = localtz::init_timezone();
        for (name, value) in [
            ("timezone", Value::int(tz.timezone)),
            ("altzone", Value::int(tz.altzone)),
            ("daylight", Value::int(tz.daylight)),
            ("tzname", tzname_value(&tz)),
        ] {
            _interp.assign_attr(module.clone(), name, value)?;
        }
        Ok(Value::none())
    }
}

/// `time.tzname`: the `(standard, daylight)` zone name pair.
fn tzname_value(tz: &localtz::TzConstants) -> Value {
    Value::tuple(tz.tzname.iter().map(Value::string).collect())
}

// ── clock helpers ────────────────────────────────────────────────────────────

/// Wall-clock seconds since the Unix epoch as `f64`.
fn unix_time_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        // A clock before 1970 is degenerate; report the magnitude as negative.
        .unwrap_or_else(|e| -e.duration().as_secs_f64())
}

/// Wall-clock nanoseconds since the Unix epoch.
fn unix_time_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Monotonic seconds elapsed since the process-wide epoch.
fn monotonic_secs() -> f64 {
    MONO_EPOCH.elapsed().as_secs_f64()
}

/// Monotonic nanoseconds elapsed since the process-wide epoch.
fn monotonic_nanos() -> u128 {
    MONO_EPOCH.elapsed().as_nanos()
}

/// One `clock_gettime` CPU-time clock, in nanoseconds (0 if the call fails).
#[cfg(unix)]
fn cpu_clock_nanos(clock: libc::clockid_t) -> u128 {
    // SAFETY: `clock_gettime` writes a `timespec` through the supplied pointer
    // and reads nothing else; on success it returns 0.  We zero-init the
    // destination and only read it when the call succeeded.
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::clock_gettime(clock, &mut ts) };
    if rc == 0 {
        (ts.tv_sec as u128) * 1_000_000_000 + ts.tv_nsec as u128
    } else {
        0
    }
}

/// Kernel + user CPU time of the current process (`thread == false`) or
/// thread (`thread == true`) in nanoseconds (0 if the call fails).
#[cfg(windows)]
fn cpu_times_nanos(thread: bool) -> u128 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes,
    };

    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut creation, mut exit, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the pseudo-handles are always valid for the calling process /
    // thread and the four `FILETIME` out-pointers refer to live stack values.
    let ok = unsafe {
        if thread {
            GetThreadTimes(
                GetCurrentThread(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        } else {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        }
    };
    if ok == 0 {
        return 0;
    }
    // `FILETIME` counts 100 ns intervals.
    let ticks = |ft: FILETIME| (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    (u128::from(ticks(kernel)) + u128::from(ticks(user))) * 100
}

/// CPU time (user + system) consumed by the process, in nanoseconds.
fn process_time_nanos() -> u128 {
    #[cfg(unix)]
    {
        cpu_clock_nanos(libc::CLOCK_PROCESS_CPUTIME_ID)
    }
    #[cfg(windows)]
    {
        cpu_times_nanos(false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        // No CPU-time primitive; fall back to monotonic elapsed time.
        monotonic_nanos()
    }
}

/// CPU time (user + system) consumed by the calling thread, in nanoseconds.
fn thread_time_nanos() -> u128 {
    #[cfg(unix)]
    {
        cpu_clock_nanos(libc::CLOCK_THREAD_CPUTIME_ID)
    }
    #[cfg(windows)]
    {
        cpu_times_nanos(true)
    }
    #[cfg(not(any(unix, windows)))]
    {
        monotonic_nanos()
    }
}

/// CPU time (user + system) consumed by the process, in seconds.
fn process_time_secs() -> f64 {
    process_time_nanos() as f64 / 1e9
}

/// What `time.get_clock_info(name)` reports for one clock.
struct ClockInfo {
    implementation: &'static str,
    monotonic: bool,
    adjustable: bool,
    resolution: f64,
}

/// The clock description for `name`, or `None` for an unknown clock.  The
/// implementation strings name the primitive this build actually reads.
fn clock_info(name: &str) -> Option<ClockInfo> {
    let (windows, macos) = (cfg!(windows), cfg!(target_os = "macos"));
    let resolution = if windows { 1e-7 } else { 1e-9 };
    let (implementation, monotonic, adjustable) = match name {
        "time" => (
            if windows {
                "GetSystemTimePreciseAsFileTime()"
            } else {
                "clock_gettime(CLOCK_REALTIME)"
            },
            false,
            true,
        ),
        "monotonic" | "perf_counter" => (
            if windows {
                "QueryPerformanceCounter()"
            } else if macos {
                "mach_absolute_time()"
            } else {
                "clock_gettime(CLOCK_MONOTONIC)"
            },
            true,
            false,
        ),
        "process_time" => (
            if windows {
                "GetProcessTimes()"
            } else {
                "clock_gettime(CLOCK_PROCESS_CPUTIME_ID)"
            },
            true,
            false,
        ),
        "thread_time" => (
            if windows {
                "GetThreadTimes()"
            } else {
                "clock_gettime(CLOCK_THREAD_CPUTIME_ID)"
            },
            true,
            false,
        ),
        _ => return None,
    };
    Some(ClockInfo {
        implementation,
        monotonic,
        adjustable,
        resolution,
    })
}

/// Convert a nanosecond count to an `int` Value, promoting to BigInt when the
/// value exceeds `i64` (a current Unix-epoch nanosecond count already does).
fn u128_nanos_to_value(n: u128) -> Result<Value> {
    if let Ok(i) = i64::try_from(n) {
        Ok(Value::int(i))
    } else {
        Ok(Value::bigint(crate::value::PyBigInt::from(n)))
    }
}

/// Coerce a numeric argument (`sleep` delay, optional `secs`) to `f64`.
/// Accepts int / float / bool; rejects everything else with CPython's wording.
fn arg_to_f64(v: &Value) -> Result<f64> {
    match v.kind() {
        ValueKind::Float(f) => Ok(f),
        ValueKind::Int(i) => Ok(i as f64),
        ValueKind::Bool(b) => Ok(b as i64 as f64),
        ValueKind::BigInt(b) => Ok(b.to_f64().unwrap_or(f64::INFINITY)),
        _ => Err(PyError::named(
            "TypeError",
            format!(
                "'{}' object cannot be interpreted as an integer",
                crate::interpreter::value_type_name_str(v)
            ),
        )),
    }
}

/// Demand zero positional arguments for the niladic clock functions.
fn require_no_args(fn_name: &str, args: &[ExpandedCallArg]) -> Result<()> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(PyError::named(
            "TypeError",
            format!("{fn_name}() takes no arguments ({} given)", args.len()),
        ))
    }
}

/// `time(NULL)`: the current time in whole seconds since the epoch.
fn now_time_t() -> i64 {
    unix_time_secs().floor() as i64
}

/// CPython's `parse_time_t_args`: resolve the optional `secs` argument of
/// `gmtime` / `localtime` / `ctime`.  `None` or an omitted argument means
/// "now"; anything else goes through `_PyTime_ObjectToTime_t(ROUND_FLOOR)`.
fn optional_time_t(
    interp: &mut Interpreter,
    fn_name: &str,
    args: &[ExpandedCallArg],
) -> Result<i64> {
    if args.len() > 1 {
        // CPython's Argument Clinic functions (`gmtime` / `localtime`) report
        // the bare name here, not the `time.`-prefixed one used by the niladic
        // clocks above.
        let bare = fn_name.rsplit('.').next().unwrap_or(fn_name);
        return Err(PyError::named(
            "TypeError",
            format!("{bare}() takes at most 1 argument ({} given)", args.len()),
        ));
    }
    match args.first().map(|a| a.value.kind()) {
        None | Some(ValueKind::None) => Ok(now_time_t()),
        Some(_) => object_to_time_t(interp, &args[0].value),
    }
}

/// `_PyTime_ObjectToTime_t(obj, &t, _PyTime_ROUND_FLOOR)`: floats are
/// floored and range-checked, anything else must be an integer (via
/// `__index__`) that fits a 64-bit `time_t`.
fn object_to_time_t(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let int_value = |v: &Value| match v.kind() {
        ValueKind::Int(i) => Some(Ok(i)),
        ValueKind::Bool(b) => Some(Ok(i64::from(b))),
        ValueKind::BigInt(b) => Some(b.to_i64().ok_or_else(localtz::time_t_overflow)),
        _ => None,
    };
    if let ValueKind::Float(d) = value.kind() {
        if d.is_nan() {
            return Err(PyError::named(
                "ValueError",
                "Invalid value NaN (not a number)".to_string(),
            ));
        }
        let floored = d.floor();
        // `_Py_InIntegralTypeRange(time_t, intpart)`: -2**63 <= x < 2**63.
        if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&floored) {
            return Err(localtz::time_t_overflow());
        }
        return Ok(floored as i64);
    }
    if let Some(n) = int_value(value) {
        return n;
    }
    let index = interp.value_to_index(value, |v| {
        PyError::named(
            "TypeError",
            format!(
                "'{}' object cannot be interpreted as an integer",
                crate::interpreter::value_type_name_str(v)
            ),
        )
    })?;
    int_value(&index).unwrap_or_else(|| Err(localtz::time_t_overflow()))
}

// ── calendar conversion ──────────────────────────────────────────────────────

/// Broken-down calendar time, holding the nine CPython `struct_time` fields
/// (already in CPython's conventions: full year, 1-based month/day-of-year,
/// 0=Monday weekday) plus the `tm_zone` / `tm_gmtoff` a C `struct tm`
/// carries on Unix.
struct Tm {
    year: i64,
    mon: i64,  // 1..=12
    mday: i64, // 1..=31
    hour: i64,
    min: i64,
    sec: i64,
    wday: i64, // 0=Monday..6=Sunday
    yday: i64, // 1-based day of year
    isdst: i64,
    /// `tm_zone`: set by `gmtime` / `localtime`, or (on Unix) from a
    /// `struct_time` argument whose `tm_zone` is not `None`.
    zone: Option<String>,
    /// `tm_gmtoff` (seconds east of UTC), 0 when unknown.
    gmtoff: i64,
}

/// A C library `struct tm` (with its zone extras) as a `Tm`.
fn tm_from_c(b: localtz::BrokenDown) -> Tm {
    Tm {
        year: b.year,
        mon: b.mon,
        mday: b.mday,
        hour: b.hour,
        min: b.min,
        sec: b.sec,
        wday: b.wday,
        yday: b.yday,
        isdst: b.isdst,
        zone: Some(b.zone),
        gmtoff: b.gmtoff,
    }
}

/// `_PyTime_localtime(t)` through the C library, as a `Tm`.
fn local_tm(t: i64) -> Result<Tm> {
    Ok(tm_from_c(localtz::localtime(t)?))
}

/// CPython's `_asctime`: `"%s %s%3d %.2d:%.2d:%.2d %d"` of the weekday and
/// month abbreviations, day, time and year.
fn asctime_text(tm: &Tm) -> String {
    const WDAY: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MON: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let wday = WDAY[usize::try_from(tm.wday.rem_euclid(7)).unwrap_or(0)];
    let mon = MON[usize::try_from((tm.mon - 1).rem_euclid(12)).unwrap_or(0)];
    format!(
        "{wday} {mon}{:>3} {:02}:{:02}:{:02} {}",
        tm.mday, tm.hour, tm.min, tm.sec, tm.year
    )
}

/// Build a `time.struct_time` instance (with the `tm_zone` / `tm_gmtoff`
/// extras) from broken-down time.
fn make_struct_time(tm: &Tm) -> Value {
    let zone = tm.zone.as_deref().map_or_else(Value::none, Value::string);
    struct_time::make_with_extra(
        tm_to_fields(tm).iter().map(|&n| Value::int(n)).collect(),
        vec![zone, Value::int(tm.gmtoff)],
    )
}

/// The nine `struct_time` fields from a broken-down `Tm`.
fn tm_to_fields(tm: &Tm) -> [i64; 9] {
    [
        tm.year, tm.mon, tm.mday, tm.hour, tm.min, tm.sec, tm.wday, tm.yday, tm.isdst,
    ]
}

/// Convert a `struct_time` (or any other `tuple` / `tuple` subclass) into a
/// broken-down `Tm` for `mktime` / `strftime` / `asctime` — CPython's
/// `gettmarg`.  A `list` or `str` is rejected even though it is iterable
/// (`PyTuple_Check`), each field goes through the `i` converter, and on Unix
/// an exact `struct_time` also supplies `tm_zone` / `tm_gmtoff`.
fn struct_time_to_tm(interp: &mut Interpreter, fn_name: &str, val: &Value) -> Result<Tm> {
    // CPython reports the wrong-length tuple error with the bare function name
    // (`mktime(): illegal time tuple argument`), not the `time.`-prefixed one.
    let bare = fn_name.rsplit('.').next().unwrap_or(fn_name);
    if !crate::interpreter::is_tuple_or_tuple_subclass(val) {
        return Err(PyError::named(
            "TypeError",
            "Tuple or struct_time argument required".to_string(),
        ));
    }
    let items = interp.collect_iterable(val)?;
    if items.len() != 9 {
        return Err(PyError::named(
            "TypeError",
            format!("{bare}(): illegal time tuple argument"),
        ));
    }
    let mut f = [0i64; 9];
    for (slot, item) in f.iter_mut().zip(&items) {
        *slot = i64::from(c_int_arg(interp, item)?);
    }
    if f[0] < i64::from(i32::MIN) + 1900 {
        return Err(PyError::named(
            "OverflowError",
            "year out of range".to_string(),
        ));
    }
    let (zone, gmtoff) = if cfg!(unix) && is_exact_struct_time(val) {
        struct_time_zone_fields(interp, val)?
    } else {
        (None, 0)
    };
    Ok(Tm {
        year: f[0],
        mon: f[1],
        mday: f[2],
        hour: f[3],
        min: f[4],
        sec: f[5],
        wday: f[6],
        yday: f[7],
        isdst: f[8],
        zone,
        gmtoff,
    })
}

/// `Py_IS_TYPE(args, state->struct_time_type)`.
fn is_exact_struct_time(val: &Value) -> bool {
    match val.kind() {
        ValueKind::PyInstance(inst) => {
            std::rc::Rc::ptr_eq(&inst.borrow().class, &struct_time::class_rc())
        }
        _ => false,
    }
}

/// `gettmarg`'s `HAVE_STRUCT_TM_TM_ZONE` branch: `tm_zone` from a non-`None`
/// item 9 (`PyUnicode_AsUTF8`) and `tm_gmtoff` from a non-`None` item 10
/// (`PyLong_AsLong`).
fn struct_time_zone_fields(interp: &mut Interpreter, val: &Value) -> Result<(Option<String>, i64)> {
    let zone_item = interp.get_attr(val, "tm_zone")?;
    let zone = match zone_item.kind() {
        ValueKind::None => None,
        ValueKind::Str(s) => Some(s.to_string()),
        _ => {
            return Err(PyError::named(
                "TypeError",
                "bad argument type for built-in operation".to_string(),
            ));
        }
    };
    let gmtoff_item = interp.get_attr(val, "tm_gmtoff")?;
    let gmtoff = if gmtoff_item.is_none() {
        0
    } else {
        c_long_arg(interp, &gmtoff_item)?
    };
    Ok((zone, gmtoff))
}

/// `PyLong_AsLong(v)`: an integer (via `__index__`) that fits a C `long`
/// (32-bit on Windows, 64-bit on LP64 Unix).
fn c_long_arg(interp: &mut Interpreter, v: &Value) -> Result<i64> {
    let int_value = |v: &Value| match v.kind() {
        ValueKind::Int(i) => Some(Some(i)),
        ValueKind::Bool(b) => Some(Some(i64::from(b))),
        ValueKind::BigInt(b) => Some(b.to_i64()),
        _ => None,
    };
    let n = match int_value(v) {
        Some(n) => n,
        None => {
            let index = interp.value_to_index(v, |v| {
                PyError::named(
                    "TypeError",
                    format!(
                        "'{}' object cannot be interpreted as an integer",
                        crate::interpreter::value_type_name_str(v)
                    ),
                )
            })?;
            int_value(&index).flatten()
        }
    };
    n.filter(|&n| !cfg!(windows) || i32::try_from(n).is_ok())
        .ok_or_else(|| {
            PyError::named(
                "OverflowError",
                "Python int too large to convert to C long".to_string(),
            )
        })
}

/// `PyArg_ParseTuple`'s `i` converter (`Python/getargs.c`): floats are
/// rejected outright, then `PyLong_AsLong` and the C `int` range check.
fn c_int_arg(interp: &mut Interpreter, v: &Value) -> Result<i32> {
    if matches!(v.kind(), ValueKind::Float(_)) {
        return Err(PyError::named(
            "TypeError",
            "'float' object cannot be interpreted as an integer".to_string(),
        ));
    }
    let n = c_long_arg(interp, v)?;
    i32::try_from(n).map_err(|_| {
        let msg = if n > 0 {
            "signed integer is greater than maximum"
        } else {
            "signed integer is less than minimum"
        };
        PyError::named("OverflowError", msg.to_string())
    })
}

/// CPython's `checktm` (`Modules/timemodule.c`) for `strftime` / `asctime`:
/// range-check every field and, like CPython, force a zero month, day of month
/// or day of year (and a `tm_wday` of -1) to the lowest valid value.  The
/// bounds are CPython's, expressed in `struct_time` conventions (1-based month
/// and day of year, 0=Monday weekday).
fn check_tm(tm: &mut Tm) -> Result<()> {
    let out_of_range = |what: &str| PyError::named("ValueError", format!("{what} out of range"));
    if tm.mon == 0 {
        tm.mon = 1;
    } else if !(1..=12).contains(&tm.mon) {
        return Err(out_of_range("month"));
    }
    if tm.mday == 0 {
        tm.mday = 1;
    } else if !(1..=31).contains(&tm.mday) {
        return Err(out_of_range("day of month"));
    }
    if !(0..=23).contains(&tm.hour) {
        return Err(out_of_range("hour"));
    }
    if !(0..=59).contains(&tm.min) {
        return Err(out_of_range("minute"));
    }
    if !(0..=61).contains(&tm.sec) {
        return Err(out_of_range("seconds"));
    }
    // gettmarg stores `(wday + 1) % 7` with C's truncating remainder, so only
    // a negative result that is not a multiple of 7 is rejected.
    if (tm.wday.saturating_add(1)) % 7 < 0 {
        return Err(out_of_range("day of week"));
    }
    if tm.yday == 0 {
        tm.yday = 1;
    } else if !(1..=366).contains(&tm.yday) {
        return Err(out_of_range("day of year"));
    }
    Ok(())
}

const WEEKDAY_FULL: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const WEEKDAY_ABBR: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTH_FULL: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const MONTH_ABBR: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Format broken-down time `tm` with `fmt`, in pure Rust.  Supports the common
/// `strftime(3)` directives; unrecognised directives are passed through with
/// their leading `%`, matching the lenient behaviour the parity fixture needs.
fn strftime_impl(fmt: &str, tm: &Tm) -> Result<String> {
    if fmt.contains('\0') {
        // CPython rejects an embedded NUL in the format with this exact wording
        // (the C-string conversion error), independent of the directive set.
        return Err(PyError::named(
            "ValueError",
            "embedded null character".to_string(),
        ));
    }
    let wday = tm.wday.rem_euclid(7) as usize;
    let mon = (tm.mon.clamp(1, 12) - 1) as usize;
    let mut out = String::with_capacity(fmt.len() + 16);
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('Y') => out.push_str(&tm.year.to_string()),
            Some('y') => out.push_str(&format!("{:02}", tm.year.rem_euclid(100))),
            Some('m') => out.push_str(&format!("{:02}", tm.mon)),
            Some('d') => out.push_str(&format!("{:02}", tm.mday)),
            Some('H') => out.push_str(&format!("{:02}", tm.hour)),
            Some('I') => {
                let h12 = match tm.hour % 12 {
                    0 => 12,
                    h => h,
                };
                out.push_str(&format!("{h12:02}"));
            }
            Some('M') => out.push_str(&format!("{:02}", tm.min)),
            Some('S') => out.push_str(&format!("{:02}", tm.sec)),
            Some('p') => out.push_str(if tm.hour < 12 { "AM" } else { "PM" }),
            Some('j') => out.push_str(&format!("{:03}", tm.yday)),
            Some('w') => out.push_str(&((wday + 1) % 7).to_string()),
            Some('a') => out.push_str(WEEKDAY_ABBR[wday]),
            Some('A') => out.push_str(WEEKDAY_FULL[wday]),
            Some('b') | Some('h') => out.push_str(MONTH_ABBR[mon]),
            Some('B') => out.push_str(MONTH_FULL[mon]),
            // The C library's zone directives (Unix: `tm_gmtoff` / `tm_zone`
            // of the struct; Windows: the UCRT's `_timezone` / `_tzname`).
            Some('z') => out.push_str(&localtz::strftime_offset(tm.gmtoff, tm.isdst)),
            Some('Z') => out.push_str(&localtz::strftime_zone(tm.zone.as_deref(), tm.isdst)),
            Some('%') => out.push('%'),
            Some(other) => {
                // Unknown directive: emit verbatim (`%` + the char).
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod monotonic_tests {
    use super::monotonic_secs;

    #[test]
    fn monotonic_epoch_is_shared_across_threads() {
        let before = monotonic_secs();
        std::thread::sleep(std::time::Duration::from_millis(10));
        let from_new_thread = std::thread::spawn(monotonic_secs).join().unwrap();
        let after = monotonic_secs();

        assert!(from_new_thread > before);
        assert!(from_new_thread <= after);
    }
}
