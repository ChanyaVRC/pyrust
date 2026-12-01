//! Timestamps and local time: `_PyTime_ObjectToTimeval` /
//! `_PyTime_ObjectToTime_t`, `utc_to_seconds`, `local`, `local_to_seconds`,
//! `datetime_from_timet_and_us` and `local_timezone_from_timestamp` of
//! `Modules/_datetimemodule.c`.
//!
//! Local time follows pyrust's `time.localtime` model (the platform standard
//! offset, see `time::local_gmtoff_and_zone`), so `datetime` and `time` give
//! consistent answers.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::calendar::{MAX_YEAR, MIN_YEAR, ord_to_ymd, ymd_to_ord};
use super::delta::{float_of, int_of};
use super::state::{Ymd, new_datetime_subclass, new_delta, new_timezone};

/// `date(1970, 1, 1).toordinal() * 86400`.
pub(super) const EPOCH_SECONDS: i64 = 719_163 * 86_400;
/// The largest fold in the IANA database (23 hours) rounded up to a day.
const MAX_FOLD_SECONDS: i64 = 24 * 3600;

fn time_t_overflow() -> PyError {
    PyError::named(
        "OverflowError",
        "timestamp out of range for platform time_t",
    )
}

/// Broken-down time (`struct tm` fields used by the module).
#[derive(Clone, Copy)]
pub(super) struct Tm {
    pub(super) year: i64,
    pub(super) month: i64,
    pub(super) day: i64,
    pub(super) hour: i64,
    pub(super) minute: i64,
    pub(super) second: i64,
}

/// `(gmtoff, zone)` of local time.
fn local_zone() -> (i64, String) {
    crate::builtin_modules::time::local_gmtoff_and_zone()
}

/// `_PyTime_gmtime(t)` / `_PyTime_localtime(t)`.
pub(super) fn broken_down(t: i64, local: bool) -> Result<Tm> {
    let secs = if local {
        t.checked_add(local_zone().0).ok_or_else(time_t_overflow)?
    } else {
        t
    };
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = ord_to_ymd(days + 719_163);
    Ok(Tm {
        year,
        month,
        day,
        hour: rem / 3600,
        minute: (rem % 3600) / 60,
        second: rem % 60,
    })
}

/// `utc_to_seconds(year, month, day, hour, minute, second)`.
pub(super) fn utc_to_seconds(tm: Tm) -> Result<i64> {
    if !(MIN_YEAR..=MAX_YEAR).contains(&tm.year) {
        return Err(PyError::named(
            "ValueError",
            format!("year {} is out of range", tm.year),
        ));
    }
    let ordinal = ymd_to_ord(tm.year, tm.month, tm.day);
    Ok(((ordinal * 24 + tm.hour) * 60 + tm.minute) * 60 + tm.second)
}

/// `local(u)`: the local wall time (in "seconds since 0001-01-01") of the
/// UTC instant `u`.
fn local(u: i64) -> Result<i64> {
    utc_to_seconds(broken_down(u - EPOCH_SECONDS, true)?)
}

/// `local_to_seconds(...)`: solve `t = local(u)` for `u`, choosing by `fold`.
pub(super) fn local_to_seconds(tm: Tm, fold: i64) -> Result<i64> {
    let t = utc_to_seconds(tm)?;
    let lt = local(t)?;
    let a = lt - t;
    let u1 = t - a;
    let t1 = local(u1)?;
    let b;
    if t1 == t {
        // One solution found; look for an earlier (fold 0) or later
        // (fold 1) one.
        let u2 = if fold != 0 {
            u1 + MAX_FOLD_SECONDS
        } else {
            u1 - MAX_FOLD_SECONDS
        };
        let lt = local(u2)?;
        b = lt - u2;
        if a == b {
            return Ok(u1);
        }
    } else {
        b = t1 - u1;
    }
    let u2 = t - b;
    let t2 = local(u2)?;
    if t2 == t {
        return Ok(u2);
    }
    if t1 == t {
        return Ok(u1);
    }
    // `t` is in a gap.
    Ok(if fold != 0 { u1.min(u2) } else { u1.max(u2) })
}

/// `_PyTime_RoundHalfEven`.
fn round_half_even(x: f64) -> f64 {
    let rounded = x.round();
    if (x - rounded).abs() == 0.5 {
        2.0 * (x / 2.0).round()
    } else {
        rounded
    }
}

/// `-2**63 <= f < 2**63` (`_Py_InIntegralTypeRange(time_t, f)`).
fn in_time_t_range(f: f64) -> bool {
    (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&f)
}

/// `_PyLong_AsTime_t(obj)`.
fn as_time_t(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    if let Some(n) = int_of(value) {
        return num_traits::ToPrimitive::to_i64(&n).ok_or_else(time_t_overflow);
    }
    let resolved = interp.value_to_index(value, |v| {
        PyError::named(
            "TypeError",
            format!(
                "'{}' object cannot be interpreted as an integer",
                super::state::tp_name(v)
            ),
        )
    })?;
    match int_of(&resolved) {
        Some(n) => num_traits::ToPrimitive::to_i64(&n).ok_or_else(time_t_overflow),
        None => Err(time_t_overflow()),
    }
}

fn nan_error() -> PyError {
    PyError::named("ValueError", "Invalid value NaN (not a number)")
}

/// `_PyTime_ObjectToTimeval(obj, ROUND_HALF_EVEN)`: `(seconds, us)`.
pub(super) fn object_to_timeval(interp: &mut Interpreter, value: &Value) -> Result<(i64, i64)> {
    if let Some((d, _)) = float_of(value) {
        if d.is_nan() {
            return Err(nan_error());
        }
        let mut intpart = d.trunc();
        let mut floatpart = if d.is_infinite() { 0.0 } else { d - intpart };
        floatpart = round_half_even(floatpart * 1e6);
        if floatpart >= 1e6 {
            floatpart -= 1e6;
            intpart += 1.0;
        } else if floatpart < 0.0 {
            floatpart += 1e6;
            intpart -= 1.0;
        }
        if !in_time_t_range(intpart) {
            return Err(time_t_overflow());
        }
        return Ok((intpart as i64, floatpart as i64));
    }
    Ok((as_time_t(interp, value)?, 0))
}

/// `_PyTime_ObjectToTime_t(obj, ROUND_FLOOR)`.
pub(super) fn object_to_time_t_floor(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    if let Some((d, _)) = float_of(value) {
        if d.is_nan() {
            return Err(nan_error());
        }
        let intpart = d.floor();
        if !in_time_t_range(intpart) {
            return Err(time_t_overflow());
        }
        return Ok(intpart as i64);
    }
    as_time_t(interp, value)
}

/// `_PyTime_GetSystemClock()` as `(seconds, us)` rounded toward -inf.
pub(super) fn now() -> (i64, i64) {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, i64::from(d.subsec_micros())),
        Err(e) => {
            let d = e.duration();
            let us = i64::from(d.subsec_micros());
            let secs = -(d.as_secs() as i64);
            if us == 0 {
                (secs, 0)
            } else {
                (secs - 1, 1_000_000 - us)
            }
        }
    }
}

/// Whether the local fold probe runs for `timet`: Windows' `localtime_s`
/// rejects negative timestamps, so CPython skips the probe there for the
/// first `MAX_FOLD_SECONDS` (no zone had a fold in that range).
#[cfg(windows)]
fn fold_probe_allowed(timet: i64) -> bool {
    timet - MAX_FOLD_SECONDS > 0
}

#[cfg(not(windows))]
fn fold_probe_allowed(_timet: i64) -> bool {
    true
}

/// `datetime_from_timet_and_us(cls, f, timet, us, tzinfo)`.
pub(super) fn datetime_from_timet_and_us(
    interp: &mut Interpreter,
    cls: &Value,
    local_time: bool,
    timet: i64,
    us: i64,
    tzinfo: &Value,
) -> Result<Value> {
    let tm = broken_down(timet, local_time)?;
    let second = tm.second.min(59);
    let mut fold = 0;
    if tzinfo.is_none() && local_time && fold_probe_allowed(timet) {
        let result_seconds = utc_to_seconds(Tm { second, ..tm })?;
        // Probe `MAX_FOLD_SECONDS` back to detect a fold.
        let probe = local(EPOCH_SECONDS + timet - MAX_FOLD_SECONDS)?;
        let transition = result_seconds - probe - MAX_FOLD_SECONDS;
        if transition < 0 {
            let probe = local(EPOCH_SECONDS + timet + transition)?;
            if probe == result_seconds {
                fold = 1;
            }
        }
    }
    let ymd = Ymd {
        year: tm.year,
        month: tm.month,
        day: tm.day,
    };
    new_datetime_subclass(
        interp, cls, ymd, tm.hour, tm.minute, second, us, tzinfo, fold,
    )
}

/// `local_timezone_from_timestamp(timestamp)`: the local `timezone` (with
/// its zone name) in effect at `t`.
pub(super) fn local_timezone_from_timestamp(interp: &mut Interpreter, t: i64) -> Result<Value> {
    // Validate the timestamp like `_PyTime_localtime`.
    broken_down(t, true)?;
    let (gmtoff, zone) = local_zone();
    let delta = new_delta(0, gmtoff, 0)?;
    new_timezone(interp, &delta, Some(Value::string(zone)))
}

/// `time.time()` through the `time` module (CPython's `time_time()`).
pub(super) fn time_time(interp: &mut Interpreter) -> Result<Value> {
    let time = interp.load_module("time")?;
    let func = interp.get_attr(&time, "time")?;
    super::state::call(interp, func, Vec::new())
}
