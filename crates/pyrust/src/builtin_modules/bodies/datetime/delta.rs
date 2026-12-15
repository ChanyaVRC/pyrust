//! `timedelta` construction and arithmetic (`delta_new`, `accum`,
//! `microseconds_to_delta_ex`, `delta_add` ... `delta_divmod` in
//! `Modules/_datetimemodule.c`).
//!
//! Microsecond totals are exact integers: `i128` when every operand is a
//! machine-sized `int`, `BigInt` otherwise, so results and overflow errors
//! match CPython's `PyLong` arithmetic.

use num_bigint::BigInt;

use num_traits::{One, Signed, ToPrimitive, Zero};

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, coerce_subclass_backing};
use crate::value::{Value, ValueKind};

use super::args::{Spec, as_c_int_strict, parse};
use super::state::{
    ClassRc, Delta, Payload, alloc, call_method, check_delta, delta_of, delta_value,
    normalize_delta, tp_name,
};

const US_PER_SECOND: i128 = 1_000_000;
const SECONDS_PER_DAY: i128 = 86_400;

pub(super) const NEW_SPEC: Spec = Spec {
    fname: Some("__new__"),
    kwlist: &[
        "days",
        "seconds",
        "microseconds",
        "milliseconds",
        "minutes",
        "hours",
        "weeks",
    ],
    min: 0,
    max: 7,
};

fn zero_division(msg: &str) -> PyError {
    PyError::named("ZeroDivisionError", msg.to_string())
}

/// A Python `int` value as a `Value`.
pub(super) fn int_value(n: i128) -> Value {
    match i64::try_from(n) {
        Ok(small) => Value::int(small),
        Err(_) => pyrust_core::value_from_bigint(BigInt::from(n)),
    }
}

/// `PyLong_Check(value)`: the integer value of an `int` / `bool` / subclass.
pub(super) fn int_of(value: &Value) -> Option<BigInt> {
    match value.kind() {
        ValueKind::Int(n) => Some(BigInt::from(n)),
        ValueKind::Bool(b) => Some(BigInt::from(u8::from(b))),
        ValueKind::BigInt(b) => Some(b.clone()),
        ValueKind::PyInstance(_) => match coerce_subclass_backing(value, &[])?.kind() {
            ValueKind::Int(n) => Some(BigInt::from(n)),
            ValueKind::Bool(b) => Some(BigInt::from(u8::from(b))),
            ValueKind::BigInt(b) => Some(b.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// `PyFloat_Check(value)`: the value and whether it is an exact `float`.
pub(super) fn float_of(value: &Value) -> Option<(f64, bool)> {
    match value.kind() {
        ValueKind::Float(f) => Some((f, true)),
        ValueKind::PyInstance(_) => match coerce_subclass_backing(value, &[])?.kind() {
            ValueKind::Float(f) => Some((f, false)),
            _ => None,
        },
        _ => None,
    }
}

/// The exact ratio of a finite `f64` (`float.as_integer_ratio`).
fn float_ratio(f: f64) -> Result<(BigInt, BigInt)> {
    if f.is_nan() {
        return Err(PyError::named(
            "ValueError",
            "cannot convert NaN to integer ratio",
        ));
    }
    if f.is_infinite() {
        return Err(PyError::named(
            "OverflowError",
            "cannot convert Infinity to integer ratio",
        ));
    }
    if f == 0.0 {
        return Ok((BigInt::zero(), BigInt::one()));
    }
    let bits = f.to_bits();
    let negative = bits >> 63 != 0;
    let exp_raw = ((bits >> 52) & 0x7ff) as i64;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    let (mantissa, exp) = if exp_raw == 0 {
        (frac, -1074)
    } else {
        (frac | 0x0010_0000_0000_0000, exp_raw - 1075)
    };
    let trailing = mantissa.trailing_zeros();
    let mantissa = mantissa >> trailing;
    let exp = exp + i64::from(trailing);
    let mut num = BigInt::from(mantissa);
    if negative {
        num = -num;
    }
    Ok(if exp >= 0 {
        (num << exp as usize, BigInt::one())
    } else {
        (num, BigInt::one() << (-exp) as usize)
    })
}

/// `get_float_as_integer_ratio(floatobj)`.
fn as_integer_ratio(interp: &mut Interpreter, value: &Value) -> Result<(BigInt, BigInt)> {
    if let ValueKind::Float(f) = value.kind() {
        return float_ratio(f);
    }
    let ratio = call_method(interp, value, "as_integer_ratio", Vec::new())?;
    let items = match ratio.kind() {
        ValueKind::Tuple(items) => items.to_vec(),
        _ => {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "unexpected return type from as_integer_ratio(): expected tuple, got '{}'",
                    tp_name(&ratio)
                ),
            ));
        }
    };
    if items.len() != 2 {
        return Err(PyError::named(
            "ValueError",
            "as_integer_ratio() must return a 2-tuple",
        ));
    }
    let part = |v: &Value| {
        int_of(v).ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!(
                    "unsupported operand type(s) for *: 'int' and '{}'",
                    tp_name(v)
                ),
            )
        })
    };
    Ok((part(&items[0])?, part(&items[1])?))
}

/// Python's floor `divmod` for `BigInt` (`b != 0`).
fn big_divmod_floor(a: &BigInt, b: &BigInt) -> (BigInt, BigInt) {
    let (q, r) = (a / b, a % b);
    if !r.is_zero() && r.is_negative() != b.is_negative() {
        (q - 1, r + b)
    } else {
        (q, r)
    }
}

/// `divide_nearest(m, n)`: `m / n` rounded half to even.
fn divide_nearest(m: &BigInt, n: &BigInt) -> Result<BigInt> {
    if n.is_zero() {
        return Err(zero_division("integer division or modulo by zero"));
    }
    let (m, n) = if n.is_negative() {
        (-m, -n)
    } else {
        (m.clone(), n.clone())
    };
    let (mut q, r) = big_divmod_floor(&m, &n);
    let twice = r * 2;
    if twice > n || (twice == n && q.bit(0)) {
        q += 1;
    }
    Ok(q)
}

/// `microseconds_to_delta` for an exact total.
pub(super) fn us_to_delta(total: i128) -> Result<Delta> {
    let us = total.rem_euclid(US_PER_SECOND);
    let seconds_total = total.div_euclid(US_PER_SECOND);
    let seconds = seconds_total.rem_euclid(SECONDS_PER_DAY);
    let days = seconds_total.div_euclid(SECONDS_PER_DAY);
    let days = i32::try_from(days)
        .map_err(|_| PyError::named("OverflowError", "Python int too large to convert to C int"))?;
    check_delta(Delta {
        days: i64::from(days),
        seconds: seconds as i64,
        us: us as i64,
    })
}

/// `microseconds_to_delta` for an arbitrary-precision total.
pub(super) fn big_us_to_delta(total: &BigInt) -> Result<Delta> {
    match total.to_i128() {
        Some(small) => us_to_delta(small),
        // Far beyond a C `int` of days.
        None => Err(as_c_int_strict(total).expect_err("a total beyond i128 overflows a C int")),
    }
}

fn delta_big(delta: Delta) -> BigInt {
    BigInt::from(delta.total_us())
}

// ── Construction ────────────────────────────────────────────────────────────

/// `PyLong_FromDouble(intpart)`.
fn big_from_double(f: f64) -> Result<BigInt> {
    if f.is_nan() {
        return Err(PyError::named(
            "ValueError",
            "cannot convert float NaN to integer",
        ));
    }
    if f.is_infinite() {
        return Err(PyError::named(
            "OverflowError",
            "cannot convert float infinity to integer",
        ));
    }
    Ok(num_traits::FromPrimitive::from_f64(f.trunc()).unwrap_or_default())
}

/// C `modf`: `(fractional, integral)` parts with the sign of `x`.
fn modf(x: f64) -> (f64, f64) {
    if x.is_infinite() {
        return (0.0_f64.copysign(x), x);
    }
    let int = x.trunc();
    (x - int, int)
}

/// `accum(tag, sofar, num, factor, &leftover)`.
fn accum(tag: &str, sofar: BigInt, num: &Value, factor: i64, leftover: &mut f64) -> Result<BigInt> {
    if let Some(n) = int_of(num) {
        return Ok(sofar + n * factor);
    }
    if let Some((dnum, _)) = float_of(num) {
        let (fracpart, intpart) = modf(dnum);
        let sum = sofar + big_from_double(intpart)? * factor;
        if fracpart == 0.0 {
            return Ok(sum);
        }
        let scaled = factor as f64 * fracpart;
        let (fracpart, intpart) = modf(scaled);
        let sum = sum + big_from_double(intpart)?;
        *leftover += fracpart;
        return Ok(sum);
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "unsupported type for timedelta {tag} component: {}",
            tp_name(num)
        ),
    ))
}

/// The unit factors (in microseconds) of the constructor parameters, in
/// positional order (`days, seconds, microseconds, milliseconds, minutes,
/// hours, weeks`).
pub(super) const POS_FACTORS: [i64; 7] = [
    86_400_000_000,  // days
    1_000_000,       // seconds
    1,               // microseconds
    1_000,           // milliseconds
    60_000_000,      // minutes
    3_600_000_000,   // hours
    604_800_000_000, // weeks
];

/// Map a `timedelta` constructor keyword name to `(positional_index, us_factor)`.
#[inline]
fn kw_slot_and_factor(name: &str) -> Option<(u8, i64)> {
    match name {
        "days" => Some((0, 86_400_000_000)),
        "seconds" => Some((1, 1_000_000)),
        "microseconds" => Some((2, 1)),
        "milliseconds" => Some((3, 1_000)),
        "minutes" => Some((4, 60_000_000)),
        "hours" => Some((5, 3_600_000_000)),
        "weeks" => Some((6, 604_800_000_000)),
        _ => None,
    }
}

/// Extract an exact machine-sized integer (`int` or `bool`) for fast
/// `timedelta` construction without invoking Python arithmetic.
#[inline]
fn exact_int_arg(value: &Value) -> Option<i128> {
    match value.kind() {
        ValueKind::Int(n) => Some(i128::from(n)),
        ValueKind::Bool(b) => Some(i128::from(b)),
        _ => None,
    }
}

/// Register-window keyword fast path for exact-integer `timedelta(...)` (#4159).
///
/// `args` holds `[pos_0..pos_{npos-1}, kw_0..kw_{nkw-1}]` where `nkw ==
/// kwnames.len()` and `kwnames` holds the constant `str` keyword names in order.
/// Returns `Ok(None)` on unknown/duplicate keywords, `>7` arguments, or any
/// non-`int`/non-`bool` argument (`float`, `BigInt`, subclass, invalid type) so
/// canonical `construct` owns every diagnostic and floating-point rounding path.
pub(super) fn construct_kw_fast(
    cls: &ClassRc,
    args: &[Value],
    kwnames: &[Value],
) -> Result<Option<Value>> {
    let total_args = args.len();
    let nkw = kwnames.len();
    if total_args < nkw || total_args > POS_FACTORS.len() {
        return Ok(None);
    }
    let npos = total_args - nkw;
    let mut seen: u8 = (1u8 << npos) - 1;
    let mut total: i128 = 0;
    for (arg, &factor) in args[..npos].iter().zip(POS_FACTORS.iter()) {
        let Some(n) = exact_int_arg(arg) else {
            return Ok(None);
        };
        total += n * i128::from(factor);
    }
    for (name_val, val) in kwnames.iter().zip(&args[npos..]) {
        let Some(name) = name_val.as_str() else {
            return Ok(None);
        };
        let Some((slot, factor)) = kw_slot_and_factor(name) else {
            return Ok(None);
        };
        let bit = 1u8 << slot;
        if seen & bit != 0 {
            return Ok(None);
        }
        seen |= bit;
        let Some(n) = exact_int_arg(val) else {
            return Ok(None);
        };
        total += n * i128::from(factor);
    }
    let delta = us_to_delta(total)?;
    alloc(cls, Payload::Delta(delta)).map(Some)
}

/// Fast path over `&[ExpandedCallArg]` for exact `int`/`bool` arguments,
/// bypassing `args::parse` temporary buffers while preserving every CPython
/// error on fallback.
#[inline]
fn try_construct_expanded_fast(cls: &ClassRc, args: &[ExpandedCallArg]) -> Result<Option<Value>> {
    if args.len() > POS_FACTORS.len() {
        return Ok(None);
    }
    let mut seen: u8 = 0;
    let mut pos_idx = 0usize;
    let mut kw_seen = false;
    let mut total: i128 = 0;
    for arg in args {
        let (slot, factor) = match arg.name.as_deref() {
            None => {
                if kw_seen {
                    return Ok(None);
                }
                let idx = pos_idx;
                pos_idx += 1;
                (idx as u8, POS_FACTORS[idx])
            }
            Some(name) => {
                kw_seen = true;
                let Some(pair) = kw_slot_and_factor(name) else {
                    return Ok(None);
                };
                pair
            }
        };
        let bit = 1u8 << slot;
        if seen & bit != 0 {
            return Ok(None);
        }
        seen |= bit;
        let Some(n) = exact_int_arg(&arg.value) else {
            return Ok(None);
        };
        total += n * i128::from(factor);
    }
    let delta = us_to_delta(total)?;
    alloc(cls, Payload::Delta(delta)).map(Some)
}

/// The unit factors (in microseconds) of the constructor keywords, in the
/// order `delta_new` folds them in.
const ACCUM_ORDER: [(usize, &str, i64); 7] = [
    (2, "microseconds", 1),
    (3, "milliseconds", 1000),
    (1, "seconds", 1_000_000),
    (4, "minutes", 60_000_000),
    (5, "hours", 3_600_000_000),
    (0, "days", 86_400_000_000),
    (6, "weeks", 604_800_000_000),
];

/// `delta_new(type, args, kw)`.
pub(super) fn construct(cls: &ClassRc, args: &[ExpandedCallArg]) -> Result<Value> {
    if let Some(delta) = try_construct_expanded_fast(cls, args)? {
        return Ok(delta);
    }
    let mut slots: [Option<Value>; 7] = Default::default();
    parse(&NEW_SPEC, args, |i, v| {
        slots[i] = Some(v.clone());
        Ok(())
    })?;
    // Fast path: only machine-sized ints.
    let mut fast: Option<i128> = Some(0);
    for (index, _, factor) in ACCUM_ORDER {
        let Some(v) = &slots[index] else { continue };
        fast = match (fast, v.kind()) {
            (Some(acc), ValueKind::Int(n)) => Some(acc + i128::from(n) * i128::from(factor)),
            (Some(acc), ValueKind::Bool(b)) => Some(acc + i128::from(b) * i128::from(factor)),
            _ => None,
        };
    }
    let delta = match fast {
        Some(total) => us_to_delta(total)?,
        None => {
            let mut x = BigInt::zero();
            let mut leftover = 0.0f64;
            for (index, tag, factor) in ACCUM_ORDER {
                if let Some(v) = &slots[index] {
                    x = accum(tag, x, v, factor, &mut leftover)?;
                }
            }
            if leftover != 0.0 {
                // Round to the nearest whole microsecond, halves to even.
                let mut whole_us = leftover.round();
                if (whole_us - leftover).abs() == 0.5 {
                    let x_is_odd = if x.bit(0) { 1.0 } else { 0.0 };
                    whole_us = 2.0 * ((leftover + x_is_odd) * 0.5).round() - x_is_odd;
                }
                x += BigInt::from(whole_us as i64);
            }
            big_us_to_delta(&x)?
        }
    };
    alloc(cls, Payload::Delta(delta))
}

// ── Arithmetic ──────────────────────────────────────────────────────────────

/// The binary number slots of `timedelta`.
#[derive(Clone, Copy)]
pub(super) enum DeltaOp {
    Add,
    Sub,
    Mul,
    FloorDiv,
    TrueDiv,
    Mod,
    DivMod,
}

/// The `nb_*` slot for `left <op> right` (either side may be the
/// `timedelta`); `NotImplemented` when the operands do not apply.
pub(super) fn binary(
    interp: &mut Interpreter,
    op: DeltaOp,
    left: &Value,
    right: &Value,
) -> Result<Value> {
    let not_implemented = || Ok(Value::not_implemented());
    let ld = delta_of(left);
    let rd = delta_of(right);
    match op {
        DeltaOp::Add | DeltaOp::Sub => {
            let (Some(a), Some(b)) = (ld, rd) else {
                return not_implemented();
            };
            let sign = if matches!(op, DeltaOp::Add) { 1 } else { -1 };
            delta_value(normalize_delta(
                a.days + sign * b.days,
                a.seconds + sign * b.seconds,
                a.us + sign * b.us,
            ))
        }
        DeltaOp::Mul => {
            let (delta, other) = match (ld, rd) {
                (Some(d), _) => (d, right),
                (None, Some(d)) => (d, left),
                (None, None) => return not_implemented(),
            };
            if let Some(n) = int_of(other) {
                return delta_value(big_us_to_delta(&(delta_big(delta) * n))?);
            }
            if float_of(other).is_some() {
                let (num, den) = as_integer_ratio(interp, other)?;
                let product = delta_big(delta) * num;
                return delta_value(big_us_to_delta(&divide_nearest(&product, &den)?)?);
            }
            not_implemented()
        }
        DeltaOp::FloorDiv => {
            let Some(a) = ld else {
                return not_implemented();
            };
            if let Some(n) = int_of(right) {
                if n.is_zero() {
                    return Err(zero_division("integer division or modulo by zero"));
                }
                return delta_value(big_us_to_delta(&big_divmod_floor(&delta_big(a), &n).0)?);
            }
            if let Some(b) = rd {
                if b.is_zero() {
                    return Err(zero_division("integer division or modulo by zero"));
                }
                return Ok(int_value(floor_divmod_i128(a.total_us(), b.total_us()).0));
            }
            not_implemented()
        }
        DeltaOp::TrueDiv => {
            let Some(a) = ld else {
                return not_implemented();
            };
            if let Some(b) = rd {
                return interp.eval_binary(
                    int_value(a.total_us()),
                    BinaryOp::Div,
                    int_value(b.total_us()),
                );
            }
            if float_of(right).is_some() {
                let (num, den) = as_integer_ratio(interp, right)?;
                let product = delta_big(a) * den;
                return delta_value(big_us_to_delta(&divide_nearest(&product, &num)?)?);
            }
            if let Some(n) = int_of(right) {
                return delta_value(big_us_to_delta(&divide_nearest(&delta_big(a), &n)?)?);
            }
            not_implemented()
        }
        DeltaOp::Mod | DeltaOp::DivMod => {
            let (Some(a), Some(b)) = (ld, rd) else {
                return not_implemented();
            };
            if b.is_zero() {
                return Err(zero_division(if matches!(op, DeltaOp::Mod) {
                    "integer modulo by zero"
                } else {
                    "integer division or modulo by zero"
                }));
            }
            let (x, y) = (a.total_us(), b.total_us());
            let (q, r) = floor_divmod_i128(x, y);
            let rem = delta_value(us_to_delta(r)?)?;
            if matches!(op, DeltaOp::Mod) {
                Ok(rem)
            } else {
                Ok(Value::tuple(vec![int_value(q), rem]))
            }
        }
    }
}

/// Python's floor `divmod` for `i128` (`y != 0`).
fn floor_divmod_i128(x: i128, y: i128) -> (i128, i128) {
    let q = x.div_euclid(y);
    let r = x.rem_euclid(y);
    if y < 0 && r != 0 {
        (q - 1, r + y)
    } else {
        (q, r)
    }
}

/// `-delta`.
pub(super) fn negative(delta: Delta) -> Result<Value> {
    delta_value(normalize_delta(-delta.days, -delta.seconds, -delta.us))
}

/// `delta_total_seconds`.
pub(super) fn total_seconds(interp: &mut Interpreter, delta: Delta) -> Result<Value> {
    let total = delta.total_us();
    if total.unsigned_abs() < (1u128 << 53) {
        // Both operands are exact doubles, so one IEEE division is the
        // correctly rounded `int / int` result.
        return Ok(Value::float(total as f64 / 1e6));
    }
    interp.eval_binary(int_value(total), BinaryOp::Div, Value::int(1_000_000))
}

/// `delta_repr`'s argument list.
pub(super) fn repr_args(delta: Delta) -> String {
    let mut parts = Vec::new();
    if delta.days != 0 {
        parts.push(format!("days={}", delta.days));
    }
    if delta.seconds != 0 {
        parts.push(format!("seconds={}", delta.seconds));
    }
    if delta.us != 0 {
        parts.push(format!("microseconds={}", delta.us));
    }
    if parts.is_empty() {
        "0".to_string()
    } else {
        parts.join(", ")
    }
}

/// `delta_str`.
pub(super) fn to_str(delta: Delta) -> String {
    let seconds = delta.seconds % 60;
    let minutes = (delta.seconds / 60) % 60;
    let hours = delta.seconds / 3600;
    let clock = if delta.us != 0 {
        format!("{hours}:{minutes:02}:{seconds:02}.{:06}", delta.us)
    } else {
        format!("{hours}:{minutes:02}:{seconds:02}")
    };
    if delta.days != 0 {
        let plural = if delta.days == 1 || delta.days == -1 {
            ""
        } else {
            "s"
        };
        format!("{} day{plural}, {clock}", delta.days)
    } else {
        clock
    }
}

/// `hash((days, seconds, microseconds))` (`delta_hash`).
pub(super) fn hash(interp: &mut Interpreter, delta: Delta) -> Result<i64> {
    let state = Value::tuple(vec![
        Value::int(delta.days),
        Value::int(delta.seconds),
        Value::int(delta.us),
    ]);
    crate::interpreter::hash_value_with_interp(interp, &state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divide_nearest_rounds_half_to_even() {
        let d = |m: i64, n: i64| divide_nearest(&BigInt::from(m), &BigInt::from(n)).unwrap();
        assert_eq!(d(5, 2), BigInt::from(2));
        assert_eq!(d(7, 2), BigInt::from(4));
        assert_eq!(d(-5, 2), BigInt::from(-2));
        assert_eq!(d(-7, 2), BigInt::from(-4));
        assert_eq!(d(5, -2), BigInt::from(-2));
        assert_eq!(d(10, 3), BigInt::from(3));
        assert!(divide_nearest(&BigInt::one(), &BigInt::zero()).is_err());
    }

    #[test]
    fn microseconds_normalize_like_cpython() {
        let d = us_to_delta(-1).unwrap();
        assert_eq!((d.days, d.seconds, d.us), (-1, 86_399, 999_999));
        assert!(us_to_delta(1_000_000_000 * 86_400 * 1_000_000).is_err());
    }

    #[test]
    fn floor_divmod_matches_python() {
        assert_eq!(floor_divmod_i128(7, 2), (3, 1));
        assert_eq!(floor_divmod_i128(-7, 2), (-4, 1));
        assert_eq!(floor_divmod_i128(7, -2), (-4, -1));
        assert_eq!(floor_divmod_i128(-7, -2), (3, -1));
    }

    #[test]
    fn delta_new_kw_fast_handles_all_keywords_and_fallbacks() {
        let mut interp = Interpreter::default();
        let dt_mod = interp.load_module("datetime").expect("datetime module");
        let td_cls_val = interp
            .get_attr(&dt_mod, "timedelta")
            .expect("timedelta class");
        let ValueKind::PyClass(td_cls) = td_cls_val.kind() else {
            panic!("datetime.timedelta must be a class");
        };
        let td_cls = td_cls.clone();

        // All 7 keywords in non-positional order.
        let args = [
            Value::int(1),
            Value::int(2),
            Value::int(3),
            Value::int(4),
            Value::int(5),
            Value::int(6),
            Value::bool_(true),
        ];
        let kwnames = [
            Value::string("weeks"),
            Value::string("hours"),
            Value::string("minutes"),
            Value::string("milliseconds"),
            Value::string("microseconds"),
            Value::string("seconds"),
            Value::string("days"),
        ];
        let val = super::super::methods::delta_new_kw_fast(&mut interp, &td_cls, &args, &kwnames)
            .expect("valid kwargs")
            .expect("fast hit");
        let d = delta_of(&val).expect("delta payload");
        assert_eq!((d.days, d.seconds, d.us), (8, 7386, 4005));

        // Mixed positional + keyword.
        let mixed_args = [Value::int(3), Value::int(45)];
        let mixed_kw = [Value::string("seconds")];
        let val =
            super::super::methods::delta_new_kw_fast(&mut interp, &td_cls, &mixed_args, &mixed_kw)
                .expect("mixed")
                .expect("fast hit");
        let d = delta_of(&val).expect("delta payload");
        assert_eq!((d.days, d.seconds, d.us), (3, 45, 0));

        // Duplicate positional + keyword falls back (`Ok(None)`).
        let dup_pos_kw = [Value::int(1), Value::int(2)];
        let dup_names = [Value::string("days")];
        assert!(
            super::super::methods::delta_new_kw_fast(&mut interp, &td_cls, &dup_pos_kw, &dup_names)
                .expect("dup pos+kw ok")
                .is_none()
        );

        // Duplicate keyword falls back (`Ok(None)`).
        let dup_kw_names = [Value::string("seconds"), Value::string("seconds")];
        assert!(
            super::super::methods::delta_new_kw_fast(
                &mut interp,
                &td_cls,
                &dup_pos_kw,
                &dup_kw_names
            )
            .expect("dup kw ok")
            .is_none()
        );

        // Unknown keyword falls back (`Ok(None)`).
        let bad_names = [Value::string("months")];
        assert!(
            super::super::methods::delta_new_kw_fast(
                &mut interp,
                &td_cls,
                &[Value::int(1)],
                &bad_names
            )
            .expect("unknown kw ok")
            .is_none()
        );

        // Non-integer value (float / str) falls back (`Ok(None)`).
        let sec_names = [Value::string("seconds")];
        assert!(
            super::super::methods::delta_new_kw_fast(
                &mut interp,
                &td_cls,
                &[Value::float(1.5)],
                &sec_names
            )
            .expect("float ok")
            .is_none()
        );
        assert!(
            super::super::methods::delta_new_kw_fast(
                &mut interp,
                &td_cls,
                &[Value::string("x")],
                &sec_names
            )
            .expect("str ok")
            .is_none()
        );

        // Overflow returns Err(OverflowError) matching construct.
        let days_names = [Value::string("days")];
        let err = super::super::methods::delta_new_kw_fast(
            &mut interp,
            &td_cls,
            &[Value::int(1_000_000_000)],
            &days_names,
        )
        .expect_err("overflow");
        assert!(err.class_name_is("OverflowError"));
    }
}
