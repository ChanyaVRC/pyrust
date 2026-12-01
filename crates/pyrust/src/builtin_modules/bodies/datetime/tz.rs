//! tzinfo helpers of `Modules/_datetimemodule.c`: `call_tzinfo_method`
//! (`utcoffset` / `dst` with their result checks), `call_tzname`,
//! `format_utcoffset` and the `timezone` naming rules.

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::args::str_text;
use super::state::{Delta, call_method, delta_of, normalize_delta, timezone_of, tp_name};

/// Which offset method of a tzinfo to call.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OffsetKind {
    UtcOffset,
    Dst,
}

impl OffsetKind {
    fn name(self) -> &'static str {
        match self {
            OffsetKind::UtcOffset => "utcoffset",
            OffsetKind::Dst => "dst",
        }
    }
}

/// A checked `utcoffset()` / `dst()` result: the returned object and its
/// value.
#[derive(Clone)]
pub(super) struct Offset {
    pub(super) value: Value,
    pub(super) delta: Delta,
}

/// `call_tzinfo_method(tzinfo, name, tzinfoarg)`; `tzinfo` may be `None`.
pub(super) fn call_offset(
    interp: &mut Interpreter,
    tzinfo: &Value,
    kind: OffsetKind,
    arg: &Value,
) -> Result<Option<Offset>> {
    if tzinfo.is_none() {
        return Ok(None);
    }
    // `timezone` is final and immutable, so its methods cannot be replaced.
    if let Some(tz) = timezone_of(tzinfo) {
        return Ok(match kind {
            OffsetKind::UtcOffset => Some(Offset {
                value: tz.offset.clone(),
                delta: tz.delta,
            }),
            OffsetKind::Dst => None,
        });
    }
    let result = call_method(interp, tzinfo, kind.name(), vec![arg.clone()])?;
    if result.is_none() {
        return Ok(None);
    }
    let Some(delta) = delta_of(&result) else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "tzinfo.{}() must return None or timedelta, not '{}'",
                kind.name(),
                tp_name(&result)
            ),
        ));
    };
    if !super::state::offset_in_range(delta) {
        return Err(PyError::named(
            "ValueError",
            "offset must be a timedelta strictly between -timedelta(hours=24) and \
             timedelta(hours=24).",
        ));
    }
    Ok(Some(Offset {
        value: result,
        delta,
    }))
}

/// `call_tzname(tzinfo, tzinfoarg)`: `None` or a `str`.
pub(super) fn call_tzname(interp: &mut Interpreter, tzinfo: &Value, arg: &Value) -> Result<Value> {
    if tzinfo.is_none() {
        return Ok(Value::none());
    }
    if timezone_of(tzinfo).is_some() {
        return Ok(timezone_name(tzinfo));
    }
    let result = call_method(interp, tzinfo, "tzname", vec![arg.clone()])?;
    if result.is_none() || str_text(&result).is_some() {
        return Ok(result);
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "tzinfo.tzname() must return None or a string, not '{}'",
            tp_name(&result)
        ),
    ))
}

/// `delta_negative`'s value.
pub(super) fn negate(delta: Delta) -> Delta {
    normalize_delta(-delta.days, -delta.seconds, -delta.us)
}

/// `sign HH sep MM [sep SS [.UUUUUU]]` for an in-range offset.
pub(super) fn format_offset(delta: Delta, sep: &str) -> String {
    let (sign, abs) = if delta.days < 0 {
        ('-', negate(delta))
    } else {
        ('+', delta)
    };
    let seconds = abs.seconds % 60;
    let minutes = (abs.seconds / 60) % 60;
    let hours = abs.seconds / 3600;
    if abs.us != 0 {
        format!(
            "{sign}{hours:02}{sep}{minutes:02}{sep}{seconds:02}.{:06}",
            abs.us
        )
    } else if seconds != 0 {
        format!("{sign}{hours:02}{sep}{minutes:02}{sep}{seconds:02}")
    } else {
        format!("{sign}{hours:02}{sep}{minutes:02}")
    }
}

/// `format_utcoffset(sep, tzinfo, tzinfoarg)`: empty for a `None` offset.
pub(super) fn format_utcoffset(
    interp: &mut Interpreter,
    sep: &str,
    tzinfo: &Value,
    arg: &Value,
) -> Result<String> {
    Ok(
        match call_offset(interp, tzinfo, OffsetKind::UtcOffset, arg)? {
            Some(offset) => format_offset(offset.delta, sep),
            None => String::new(),
        },
    )
}

/// Whether `tz` is the interned `timezone.utc`.
pub(super) fn is_utc(tz: &Value) -> bool {
    super::state::utc().is_ok_and(|utc| utc.is_identical_to(tz))
}

/// `timezone_str(tz)`: the name object, `UTC`, or `UTC±HH:MM[:SS[.ffffff]]`.
pub(super) fn timezone_name(tz: &Value) -> Value {
    let Some(data) = timezone_of(tz) else {
        return Value::none();
    };
    if let Some(name) = &data.name {
        return name.clone();
    }
    if is_utc(tz) || data.delta.is_zero() {
        return Value::string("UTC");
    }
    Value::string(format!("UTC{}", format_offset(data.delta, ":")))
}
