//! Context-dependent decimal arithmetic: rounding (`fix`, `rescale`), the
//! four operations, division with remainder, `quantize`, comparisons,
//! `sqrt`, and the miscellaneous General Decimal Arithmetic operations.
//!
//! Every function is a port of the corresponding `_pydecimal` method.  They
//! never fail: a condition is recorded in the working context's `status` and
//! the operation returns the result the specification defines for the
//! untrapped case.  The caller raises afterwards if a recorded condition is
//! trapped, which is exactly how the C implementation behaves.

use num_bigint::BigInt;
use num_traits::{One, Signed, Zero};

use super::bigint;
use super::context::{
    ALLOC_LIMIT, CLAMPED, Ctx, DIVISION_BY_ZERO, DIVISION_IMPOSSIBLE, DIVISION_UNDEFINED, INEXACT,
    INVALID_OPERATION, MALLOC_ERROR, OVERFLOW, ROUNDED, Rounding, SUBNORMAL, UNDERFLOW,
};
use super::number::{Dec, Kind};

// ── Rounding primitives ──────────────────────────────────────────────────────

/// Whether `digits[from..]` is all zeros.
fn all_zeros(digits: &[u8], from: usize) -> bool {
    digits[from.min(digits.len())..].iter().all(|&b| b == b'0')
}

/// Whether `digits[from..]` is a `5` followed by zeros.
fn exact_half(digits: &[u8], from: usize) -> bool {
    digits.get(from) == Some(&b'5') && all_zeros(digits, from + 1)
}

/// The rounding decision when keeping the first `prec` digits of `int`:
/// `1` to round up (away from zero), `-1` to truncate inexactly, `0` when the
/// discarded digits are all zero.
fn round_decision(rounding: Rounding, sign: bool, int: &str, prec: usize) -> i32 {
    let digits = int.as_bytes();
    let down = || if all_zeros(digits, prec) { 0 } else { -1 };
    let half_up = || {
        if matches!(digits.get(prec), Some(b'5'..=b'9')) {
            1
        } else if all_zeros(digits, prec) {
            0
        } else {
            -1
        }
    };
    match rounding {
        Rounding::Down => down(),
        Rounding::Up => -down(),
        Rounding::HalfUp => half_up(),
        Rounding::HalfDown => {
            if exact_half(digits, prec) {
                -1
            } else {
                half_up()
            }
        }
        Rounding::HalfEven => {
            if exact_half(digits, prec)
                && (prec == 0 || matches!(digits[prec - 1], b'0' | b'2' | b'4' | b'6' | b'8'))
            {
                -1
            } else {
                half_up()
            }
        }
        Rounding::Ceiling => {
            if sign {
                down()
            } else {
                -down()
            }
        }
        Rounding::Floor => {
            if sign {
                -down()
            } else {
                down()
            }
        }
        Rounding::R05Up => {
            if prec > 0 && !matches!(digits[prec - 1], b'0' | b'5') {
                down()
            } else {
                -down()
            }
        }
    }
}

/// `str(int(coeff) + 1)` for a digit string.
fn increment(coeff: &str) -> String {
    let mut digits = coeff.as_bytes().to_vec();
    for digit in digits.iter_mut().rev() {
        if *digit == b'9' {
            *digit = b'0';
        } else {
            *digit += 1;
            return String::from_utf8(digits).unwrap_or_default();
        }
    }
    let mut out = String::with_capacity(digits.len() + 1);
    out.push('1');
    out.push_str(std::str::from_utf8(&digits).unwrap_or_default());
    out
}

fn padded(int: &str, zeros_after: i64) -> String {
    let mut out = String::with_capacity(int.len() + zeros_after.max(0) as usize);
    out.push_str(int);
    out.extend(std::iter::repeat_n('0', zeros_after.max(0) as usize));
    out
}

fn strip_leading_zeros(digits: &str) -> String {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn from_coeff(sign: bool, coeff: &BigInt, exp: i64) -> Dec {
    Dec::finite(sign, bigint::abs_digits(coeff), exp)
}

// ── Conditions ───────────────────────────────────────────────────────────────

/// `context._raise_error(InvalidOperation, ...)`: the quiet NaN result.
pub(super) fn invalid(ctx: &mut Ctx) -> Dec {
    ctx.raise(INVALID_OPERATION);
    Dec::nan()
}

/// An `InvalidOperation` sub-condition (`DivisionUndefined`, ...).
fn invalid_condition(ctx: &mut Ctx, condition: u32) -> Dec {
    ctx.raise(condition);
    Dec::nan()
}

/// `InvalidOperation` caused by a NaN operand: a quiet NaN with the
/// operand's sign and (truncated) payload.
fn invalid_operand(ctx: &mut Ctx, operand: &Dec) -> Dec {
    ctx.raise(INVALID_OPERATION);
    let quiet = Dec {
        kind: Kind::NaN,
        ..operand.clone()
    };
    fix_nan(&quiet, ctx)
}

/// `Overflow.handle`: the result of an overflow under the context rounding.
fn overflow_result(sign: bool, ctx: &mut Ctx) -> Dec {
    let to_infinity = match ctx.rounding {
        Rounding::HalfUp | Rounding::HalfEven | Rounding::HalfDown | Rounding::Up => true,
        Rounding::Ceiling => !sign,
        Rounding::Floor => sign,
        Rounding::Down | Rounding::R05Up => false,
    };
    if to_infinity {
        return Dec::inf(sign);
    }
    if ctx.too_big() {
        return Dec::nan();
    }
    Dec::finite(sign, "9".repeat(ctx.prec as usize), ctx.emax - ctx.prec + 1)
}

/// Refuse a scale by `10 ** shift` that could not be allocated.
fn shift_too_big(ctx: &mut Ctx, shift: i64) -> bool {
    if shift > ALLOC_LIMIT {
        ctx.raise(MALLOC_ERROR);
        return true;
    }
    false
}

/// `_check_nans`: the NaN result of an operation with a NaN operand, if any.
pub(super) fn check_nans(a: &Dec, b: Option<&Dec>, ctx: &mut Ctx) -> Option<Dec> {
    let b_nan = b.is_some_and(Dec::is_nan);
    if !a.is_nan() && !b_nan {
        return None;
    }
    if a.is_snan() {
        return Some(invalid_operand(ctx, a));
    }
    if let Some(b) = b
        && b.is_snan()
    {
        return Some(invalid_operand(ctx, b));
    }
    if a.is_nan() {
        return Some(fix_nan(a, ctx));
    }
    b.map(|b| fix_nan(b, ctx))
}

/// `_compare_check_nans`: every NaN signals in a signaling comparison.
pub(super) fn compare_check_nans(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Option<Dec> {
    if !a.is_special() && !b.is_special() {
        return None;
    }
    for operand in [a, b] {
        if operand.is_snan() {
            return Some(invalid_operand(ctx, operand));
        }
    }
    for operand in [a, b] {
        if operand.is_qnan() {
            return Some(invalid_operand(ctx, operand));
        }
    }
    None
}

// ── fix / rescale ────────────────────────────────────────────────────────────

/// `_fix_nan`: decapitate the payload of a NaN to fit the context.
pub(super) fn fix_nan(d: &Dec, ctx: &Ctx) -> Dec {
    let max_payload_len = (ctx.prec - i64::from(ctx.clamp)).max(0);
    if d.len() > max_payload_len {
        let start = (d.len() - max_payload_len) as usize;
        return Dec {
            sign: d.sign,
            int: d.int[start..].trim_start_matches('0').to_string(),
            exp: 0,
            kind: d.kind,
        };
    }
    d.clone()
}

/// `_fix`: round to the context precision and exponent range.
pub(super) fn fix(d: &Dec, ctx: &mut Ctx) -> Dec {
    if d.is_special() {
        if d.is_nan() {
            return fix_nan(d, ctx);
        }
        return d.clone();
    }
    let etiny = ctx.etiny();
    let etop = ctx.etop();
    if !d.is_nonzero() {
        // A zero: only the exponent can need adjusting.
        let exp_max = if ctx.clamp { etop } else { ctx.emax };
        let new_exp = d.exp.max(etiny).min(exp_max);
        if new_exp != d.exp {
            ctx.raise(CLAMPED);
            return Dec::finite(d.sign, "0", new_exp);
        }
        return d.clone();
    }
    // exp_min is the smallest allowable exponent of the result, equal to
    // max(d.adjusted() - prec + 1, Etiny).
    let mut exp_min = d.len() + d.exp - ctx.prec;
    if exp_min > etop {
        // Overflow: exp_min > Etop iff d.adjusted() > Emax.
        ctx.raise(OVERFLOW | INEXACT | ROUNDED);
        return overflow_result(d.sign, ctx);
    }
    let is_subnormal = exp_min < etiny;
    if is_subnormal {
        exp_min = etiny;
    }
    if d.exp < exp_min {
        // Round if the exponent is too small.
        let mut digits = d.len() + d.exp - exp_min;
        let placeholder;
        let source = if digits < 0 {
            placeholder = Dec::finite(d.sign, "1", exp_min - 1);
            digits = 0;
            &placeholder
        } else {
            d
        };
        let keep = digits as usize;
        let changed = round_decision(ctx.rounding, source.sign, &source.int, keep);
        let mut coeff = if keep == 0 {
            "0".to_string()
        } else {
            source.int[..keep].to_string()
        };
        if changed > 0 {
            coeff = increment(&coeff);
            if coeff.len() as i64 > ctx.prec {
                coeff.pop();
                exp_min += 1;
            }
        }
        // Check whether the rounding pushed the exponent out of range.
        let ans = if exp_min > etop {
            ctx.raise(OVERFLOW | INEXACT | ROUNDED);
            overflow_result(d.sign, ctx)
        } else {
            Dec::finite(d.sign, coeff, exp_min)
        };
        if changed != 0 && is_subnormal {
            ctx.raise(UNDERFLOW);
        }
        if is_subnormal {
            ctx.raise(SUBNORMAL);
        }
        if changed != 0 {
            ctx.raise(INEXACT);
        }
        ctx.raise(ROUNDED);
        if !ans.is_nonzero() {
            // A subnormal result that rounds to zero.
            ctx.raise(CLAMPED);
        }
        return ans;
    }
    if is_subnormal {
        ctx.raise(SUBNORMAL);
    }
    // Fold down if clamp is set and the number has too few digits.
    if ctx.clamp && d.exp > etop {
        ctx.raise(CLAMPED);
        return Dec::finite(d.sign, padded(&d.int, d.exp - etop), etop);
    }
    d.clone()
}

/// `_rescale`: round a non-special number to the given exponent, without
/// regard to any context.
pub(super) fn rescale(d: &Dec, exp: i64, rounding: Rounding) -> Dec {
    if d.is_special() {
        return d.clone();
    }
    if !d.is_nonzero() {
        return Dec::finite(d.sign, "0", exp);
    }
    if d.exp >= exp {
        // Pad with zeros.
        return Dec::finite(d.sign, padded(&d.int, d.exp - exp), exp);
    }
    // Too many digits: round and lose data.
    let mut digits = d.len() + d.exp - exp;
    let placeholder;
    let source = if digits < 0 {
        placeholder = Dec::finite(d.sign, "1", exp - 1);
        digits = 0;
        &placeholder
    } else {
        d
    };
    let keep = digits as usize;
    let changed = round_decision(rounding, source.sign, &source.int, keep);
    let mut coeff = if keep == 0 {
        "0".to_string()
    } else {
        source.int[..keep].to_string()
    };
    if changed == 1 {
        coeff = increment(&coeff);
    }
    Dec::finite(d.sign, coeff, exp)
}

/// `_round`: round a non-zero, non-special number to `places` significant
/// figures (`places >= 1`).
pub(super) fn round_places(d: &Dec, places: i64, rounding: Rounding) -> Dec {
    if d.is_special() || !d.is_nonzero() {
        return d.clone();
    }
    let ans = rescale(d, d.adjusted() + 1 - places, rounding);
    // The rounding may have added a digit (99.97 -> 100).
    if ans.adjusted() != d.adjusted() {
        return rescale(&ans, ans.adjusted() + 1 - places, rounding);
    }
    ans
}

// ── Unary plus / minus / abs ─────────────────────────────────────────────────

/// `__neg__`: `0 - self` rounded to the context.
pub(super) fn minus(a: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, None, ctx) {
        return nan;
    }
    let ans = if !a.is_nonzero() && ctx.rounding != Rounding::Floor {
        // -Decimal('0') is Decimal('0'), not Decimal('-0'), except in
        // ROUND_FLOOR rounding mode.
        a.copy_abs()
    } else {
        a.copy_negate()
    };
    fix(&ans, ctx)
}

/// `__pos__`: `0 + self` rounded to the context.
pub(super) fn plus(a: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, None, ctx) {
        return nan;
    }
    let ans = if !a.is_nonzero() && ctx.rounding != Rounding::Floor {
        a.copy_abs()
    } else {
        a.clone()
    };
    fix(&ans, ctx)
}

/// `__abs__`.
pub(super) fn abs(a: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, None, ctx) {
        return nan;
    }
    if a.sign { minus(a, ctx) } else { plus(a, ctx) }
}

// ── Addition and multiplication ──────────────────────────────────────────────

/// `__add__`.
pub(super) fn add(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if a.is_special() || b.is_special() {
        if let Some(nan) = check_nans(a, Some(b), ctx) {
            return nan;
        }
        if a.is_inf() {
            // If both are infinite, the signs must agree.
            if a.sign != b.sign && b.is_inf() {
                return invalid(ctx);
            }
            return a.clone();
        }
        if b.is_inf() {
            return b.clone();
        }
    }
    let mut exp = a.exp.min(b.exp);
    // If the answer is 0, the sign should be negative in ROUND_FLOOR.
    let negativezero = ctx.rounding == Rounding::Floor && a.sign != b.sign;
    if !a.is_nonzero() && !b.is_nonzero() {
        let sign = (a.sign && b.sign) || negativezero;
        return fix(&Dec::finite(sign, "0", exp), ctx);
    }
    if !a.is_nonzero() {
        exp = exp.max(b.exp.saturating_sub(ctx.prec).saturating_sub(1));
        if shift_too_big(ctx, b.exp - exp) {
            return Dec::nan();
        }
        return fix(&rescale(b, exp, ctx.rounding), ctx);
    }
    if !b.is_nonzero() {
        exp = exp.max(a.exp.saturating_sub(ctx.prec).saturating_sub(1));
        if shift_too_big(ctx, a.exp - exp) {
            return Dec::nan();
        }
        return fix(&rescale(a, exp, ctx.rounding), ctx);
    }

    // `_normalize`: bring both operands to a common exponent.  The operand
    // with the larger exponent is scaled up; if the other one is too small
    // to affect the rounded result it is replaced by a sticky 1.
    let (mut a_int, mut a_exp) = (a.coeff(), a.exp);
    let (mut b_int, mut b_exp) = (b.coeff(), b.exp);
    {
        let a_is_tmp = a_exp >= b_exp;
        let (tmp_len, tmp_exp, other_len, other_exp) = if a_is_tmp {
            (a.len(), a_exp, b.len(), b_exp)
        } else {
            (b.len(), b_exp, a.len(), a_exp)
        };
        let limit = tmp_exp.saturating_add((-1).min(tmp_len.saturating_sub(ctx.prec) - 2));
        let (mut other_exp_new, mut other_replaced) = (other_exp, false);
        if other_len + other_exp - 1 < limit {
            other_replaced = true;
            other_exp_new = limit;
        }
        let scale = tmp_exp - other_exp_new;
        if shift_too_big(ctx, scale) {
            return Dec::nan();
        }
        let factor = bigint::pow10(scale as u64);
        if a_is_tmp {
            a_int *= factor;
            a_exp = other_exp_new;
            if other_replaced {
                b_int = BigInt::one();
            }
            b_exp = other_exp_new;
        } else {
            b_int *= factor;
            b_exp = other_exp_new;
            if other_replaced {
                a_int = BigInt::one();
            }
            a_exp = other_exp_new;
        }
    }
    debug_assert_eq!(a_exp, b_exp);

    let (result_sign, result_int);
    if a.sign != b.sign {
        // Equal and opposite.
        if a_int == b_int {
            return fix(&Dec::finite(negativezero, "0", exp), ctx);
        }
        // The larger magnitude determines the sign.
        if a_int < b_int {
            result_sign = b.sign;
            result_int = b_int - a_int;
        } else {
            result_sign = a.sign;
            result_int = a_int - b_int;
        }
    } else {
        result_sign = a.sign;
        result_int = a_int + b_int;
    }
    fix(&from_coeff(result_sign, &result_int, a_exp), ctx)
}

/// `__sub__`.
pub(super) fn sub(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if (a.is_special() || b.is_special())
        && let Some(nan) = check_nans(a, Some(b), ctx)
    {
        return nan;
    }
    add(a, &b.copy_negate(), ctx)
}

/// The exact product of two coefficients.
fn mul_coeffs(a: &str, b: &str) -> String {
    if a.len() <= 18 && b.len() <= 18 {
        let x = u128::from(a.parse::<u64>().unwrap_or(0));
        let y = u128::from(b.parse::<u64>().unwrap_or(0));
        return (x * y).to_string();
    }
    (bigint::parse(a) * bigint::parse(b)).to_string()
}

/// `__mul__`.
pub(super) fn mul(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    let sign = a.sign ^ b.sign;
    if a.is_special() || b.is_special() {
        if let Some(nan) = check_nans(a, Some(b), ctx) {
            return nan;
        }
        if a.is_inf() {
            if !b.is_nonzero() {
                return invalid(ctx);
            }
            return Dec::inf(sign);
        }
        if b.is_inf() {
            if !a.is_nonzero() {
                return invalid(ctx);
            }
            return Dec::inf(sign);
        }
    }
    let exp = a.exp + b.exp;
    // Special case for multiplying by zero.
    if !a.is_nonzero() || !b.is_nonzero() {
        return fix(&Dec::finite(sign, "0", exp), ctx);
    }
    // Special case for multiplying by power of 10.
    if a.int == "1" {
        return fix(&Dec::finite(sign, b.int.clone(), exp), ctx);
    }
    if b.int == "1" {
        return fix(&Dec::finite(sign, a.int.clone(), exp), ctx);
    }
    fix(&Dec::finite(sign, mul_coeffs(&a.int, &b.int), exp), ctx)
}

/// `fma`: `a * b + c` with a single final rounding.
pub(super) fn fma(a: &Dec, b: &Dec, c: &Dec, ctx: &mut Ctx) -> Dec {
    let product = if a.is_special() || b.is_special() {
        if a.is_snan() {
            return invalid_operand(ctx, a);
        }
        if b.is_snan() {
            return invalid_operand(ctx, b);
        }
        if a.is_qnan() {
            a.clone()
        } else if b.is_qnan() {
            b.clone()
        } else if a.is_inf() {
            if !b.is_nonzero() {
                return invalid(ctx);
            }
            Dec::inf(a.sign ^ b.sign)
        } else {
            if !a.is_nonzero() {
                return invalid(ctx);
            }
            Dec::inf(a.sign ^ b.sign)
        }
    } else {
        Dec::finite(a.sign ^ b.sign, mul_coeffs(&a.int, &b.int), a.exp + b.exp)
    };
    add(&product, c, ctx)
}

// ── Division ─────────────────────────────────────────────────────────────────

/// The number of decimal places after which `a / b` terminates, or `None`
/// when its expansion is infinite (`a`, `b` positive).
fn exact_quotient_digits(a: &BigInt, b: &BigInt) -> Option<i64> {
    // Reduce the denominator by gcd(a, b) (Euclid).
    let (mut x, mut y) = (a.clone(), b.clone());
    while !y.is_zero() {
        let r = &x % &y;
        x = y;
        y = r;
    }
    let mut rest = b / &x;
    let mut counts = [0i64; 2];
    for (count, factor) in counts.iter_mut().zip([2u32, 5]) {
        while bigint::rem_small(&rest, factor) == 0 {
            rest /= BigInt::from(factor);
            *count += 1;
        }
    }
    rest.is_one().then(|| counts[0].max(counts[1]))
}

/// `__truediv__`.
pub(super) fn div(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    let sign = a.sign ^ b.sign;
    if a.is_special() || b.is_special() {
        if let Some(nan) = check_nans(a, Some(b), ctx) {
            return nan;
        }
        if a.is_inf() && b.is_inf() {
            return invalid(ctx);
        }
        if a.is_inf() {
            return Dec::inf(sign);
        }
        if b.is_inf() {
            ctx.raise(CLAMPED);
            return Dec::finite(sign, "0", ctx.etiny());
        }
    }
    // Special cases for zeroes.
    if !b.is_nonzero() {
        if !a.is_nonzero() {
            return invalid_condition(ctx, DIVISION_UNDEFINED);
        }
        ctx.raise(DIVISION_BY_ZERO);
        return Dec::inf(sign);
    }
    let (coeff, exp);
    if !a.is_nonzero() {
        exp = a.exp - b.exp;
        coeff = BigInt::zero();
    } else {
        // OK, so neither = 0, INF or NaN.
        let mut shift = b.len() - a.len() + ctx.prec + 1;
        if shift > ALLOC_LIMIT {
            // A precision this large cannot be materialised, but a quotient
            // with a terminating expansion needs only a few digits.
            match exact_quotient_digits(&a.coeff(), &b.coeff()) {
                Some(digits) if digits <= ALLOC_LIMIT => shift = digits,
                _ => {
                    ctx.raise(MALLOC_ERROR);
                    return Dec::nan();
                }
            }
        }
        let mut e = a.exp - b.exp - shift;
        let (mut q, r) = if shift >= 0 {
            bigint::divmod_floor(&(a.coeff() * bigint::pow10(shift as u64)), &b.coeff())
        } else {
            bigint::divmod_floor(&a.coeff(), &(b.coeff() * bigint::pow10((-shift) as u64)))
        };
        if !r.is_zero() {
            // The result is not exact: adjust to ensure correct rounding.
            if bigint::rem_small(&q, 5) == 0 {
                q += 1;
            }
        } else {
            // The result is exact: get as close to the ideal exponent as
            // possible.
            let ideal_exp = a.exp - b.exp;
            let ten = BigInt::from(10u8);
            while e < ideal_exp && bigint::rem_small(&q, 10) == 0 {
                q /= &ten;
                e += 1;
            }
        }
        coeff = q;
        exp = e;
    }
    fix(&from_coeff(sign, &coeff, exp), ctx)
}

/// `_divide`: `(a // b, a % b)` for finite operands with `b` non-zero; the
/// remainder is not yet rounded.
fn divide(a: &Dec, b: &Dec, ctx: &mut Ctx) -> (Dec, Dec) {
    let sign = a.sign ^ b.sign;
    let ideal_exp = if b.is_inf() { a.exp } else { a.exp.min(b.exp) };
    let expdiff = a.adjusted() - b.adjusted();
    if !a.is_nonzero() || b.is_inf() || expdiff <= -2 {
        return (
            Dec::finite(sign, "0", 0),
            rescale(a, ideal_exp, ctx.rounding),
        );
    }
    if expdiff <= ctx.prec {
        let mut x = a.coeff();
        let mut y = b.coeff();
        if a.exp >= b.exp {
            x *= bigint::pow10((a.exp - b.exp) as u64);
        } else {
            y *= bigint::pow10((b.exp - a.exp) as u64);
        }
        let (q, r) = bigint::divmod_floor(&x, &y);
        if bigint::ndigits(&q) <= ctx.prec {
            return (from_coeff(sign, &q, 0), from_coeff(a.sign, &r, ideal_exp));
        }
    }
    // Here the quotient is too large to be representable.
    let nan = invalid_condition(ctx, DIVISION_IMPOSSIBLE);
    (nan.clone(), nan)
}

/// `__divmod__`.
pub(super) fn divmod(a: &Dec, b: &Dec, ctx: &mut Ctx) -> (Dec, Dec) {
    if let Some(nan) = check_nans(a, Some(b), ctx) {
        return (nan.clone(), nan);
    }
    let sign = a.sign ^ b.sign;
    if a.is_inf() {
        if b.is_inf() {
            let nan = invalid(ctx);
            return (nan.clone(), nan);
        }
        return (Dec::inf(sign), invalid(ctx));
    }
    if !b.is_nonzero() {
        if !a.is_nonzero() {
            let nan = invalid_condition(ctx, DIVISION_UNDEFINED);
            return (nan.clone(), nan);
        }
        ctx.raise(DIVISION_BY_ZERO);
        return (Dec::inf(sign), invalid(ctx));
    }
    let (quotient, remainder) = divide(a, b, ctx);
    // libmpdec finalizes the integer quotient as well as the remainder,
    // except for the plain zero of a division by an infinity.
    if b.is_inf() {
        return (quotient, fix(&remainder, ctx));
    }
    (fix(&quotient, ctx), fix(&remainder, ctx))
}

/// `__mod__`.
pub(super) fn rem(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, Some(b), ctx) {
        return nan;
    }
    if a.is_inf() {
        return invalid(ctx);
    }
    if !b.is_nonzero() {
        if a.is_nonzero() {
            return invalid(ctx);
        }
        return invalid_condition(ctx, DIVISION_UNDEFINED);
    }
    let remainder = divide(a, b, ctx).1;
    fix(&remainder, ctx)
}

/// `__floordiv__`.
pub(super) fn floor_div(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, Some(b), ctx) {
        return nan;
    }
    let sign = a.sign ^ b.sign;
    if a.is_inf() {
        if b.is_inf() {
            return invalid(ctx);
        }
        return Dec::inf(sign);
    }
    if !b.is_nonzero() {
        if a.is_nonzero() {
            ctx.raise(DIVISION_BY_ZERO);
            return Dec::inf(sign);
        }
        return invalid_condition(ctx, DIVISION_UNDEFINED);
    }
    let quotient = divide(a, b, ctx).0;
    // libmpdec finalizes the integer quotient, except for the plain zero
    // of a division by an infinity.
    if b.is_inf() {
        return quotient;
    }
    fix(&quotient, ctx)
}

/// `remainder_near`: the remainder with the smallest magnitude.
pub(super) fn remainder_near(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, Some(b), ctx) {
        return nan;
    }
    // self == +/-infinity -> InvalidOperation
    if a.is_inf() {
        return invalid(ctx);
    }
    // other == 0 -> either InvalidOperation or DivisionUndefined
    if !b.is_nonzero() {
        if a.is_nonzero() {
            return invalid(ctx);
        }
        return invalid_condition(ctx, DIVISION_UNDEFINED);
    }
    // other = +/-infinity -> remainder = self
    if b.is_inf() {
        return fix(a, ctx);
    }
    // self = 0 -> remainder = self, with ideal exponent
    let ideal_exponent = a.exp.min(b.exp);
    if !a.is_nonzero() {
        return fix(&Dec::finite(a.sign, "0", ideal_exponent), ctx);
    }
    // catch most cases of large or small quotient
    let expdiff = a.adjusted() - b.adjusted();
    if expdiff > ctx.prec {
        // expdiff >= prec+1 => abs(self/other) > 10**prec
        return invalid_condition(ctx, DIVISION_IMPOSSIBLE);
    }
    if expdiff <= -2 {
        // expdiff <= -2 => abs(self/other) < 0.1
        return fix(&rescale(a, ideal_exponent, ctx.rounding), ctx);
    }
    // adjust both arguments to have the same exponent, then divide
    let mut x = a.coeff();
    let mut y = b.coeff();
    if a.exp >= b.exp {
        x *= bigint::pow10((a.exp - b.exp) as u64);
    } else {
        y *= bigint::pow10((b.exp - a.exp) as u64);
    }
    let (mut q, mut r) = bigint::divmod_floor(&x, &y);
    // remainder is r*10**ideal_exponent; other is +/-y*10**ideal_exponent.
    // rounding is done using round-half-even
    let twice: BigInt = (&r << 1usize) + u8::from(bigint::is_odd(&q));
    if twice > y {
        r -= &y;
        q += 1;
    }
    if bigint::ndigits(&q) > ctx.prec {
        return invalid_condition(ctx, DIVISION_IMPOSSIBLE);
    }
    // result has same sign as self unless r is negative
    let mut sign = a.sign;
    if r.is_negative() {
        sign = !sign;
        r = -r;
    }
    fix(&from_coeff(sign, &r, ideal_exponent), ctx)
}

// ── quantize / to_integral / normalize ───────────────────────────────────────

/// `quantize`: round `a` to the exponent of `b`.
pub(super) fn quantize(a: &Dec, b: &Dec, rounding: Rounding, ctx: &mut Ctx) -> Dec {
    if a.is_special() || b.is_special() {
        if let Some(nan) = check_nans(a, Some(b), ctx) {
            return nan;
        }
        if a.is_inf() || b.is_inf() {
            if a.is_inf() && b.is_inf() {
                return a.clone(); // if both are inf, it is OK
            }
            return invalid(ctx);
        }
    }
    // exp._exp should be between Etiny and Emax
    if !(ctx.etiny() <= b.exp && b.exp <= ctx.emax) {
        return invalid(ctx);
    }
    if !a.is_nonzero() {
        return fix(&Dec::finite(a.sign, "0", b.exp), ctx);
    }
    let self_adjusted = a.adjusted();
    if self_adjusted > ctx.emax {
        return invalid(ctx);
    }
    if self_adjusted - b.exp + 1 > ctx.prec {
        return invalid(ctx);
    }
    let ans = rescale(a, b.exp, rounding);
    if ans.adjusted() > ctx.emax {
        return invalid(ctx);
    }
    if ans.len() > ctx.prec {
        return invalid(ctx);
    }
    // raise appropriate flags
    if ans.is_nonzero() && ans.adjusted() < ctx.emin {
        ctx.raise(SUBNORMAL);
    }
    if ans.exp > a.exp {
        if ans.cmp(a) != 0 {
            ctx.raise(INEXACT);
        }
        ctx.raise(ROUNDED);
    }
    // call to fix takes care of any necessary folddown, and signals Clamped
    // if necessary
    fix(&ans, ctx)
}

/// `same_quantum`.
pub(super) fn same_quantum(a: &Dec, b: &Dec) -> bool {
    if a.is_special() || b.is_special() {
        return (a.is_nan() && b.is_nan()) || (a.is_inf() && b.is_inf());
    }
    a.exp == b.exp
}

/// `to_integral_exact`: round to an integer, signaling `Inexact` / `Rounded`.
pub(super) fn to_integral_exact(a: &Dec, rounding: Rounding, ctx: &mut Ctx) -> Dec {
    if a.is_special() {
        if let Some(nan) = check_nans(a, None, ctx) {
            return nan;
        }
        return a.clone();
    }
    if a.exp >= 0 {
        return a.clone();
    }
    if !a.is_nonzero() {
        return Dec::finite(a.sign, "0", 0);
    }
    let ans = rescale(a, 0, rounding);
    if ans.cmp(a) != 0 {
        ctx.raise(INEXACT);
    }
    ctx.raise(ROUNDED);
    ans
}

/// `to_integral_value`: round to an integer without signaling.
pub(super) fn to_integral_value(a: &Dec, rounding: Rounding, ctx: &mut Ctx) -> Dec {
    if a.is_special() {
        if let Some(nan) = check_nans(a, None, ctx) {
            return nan;
        }
        return a.clone();
    }
    if a.exp >= 0 {
        return a.clone();
    }
    rescale(a, 0, rounding)
}

/// `normalize`: strip trailing zeros.
pub(super) fn normalize(a: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, None, ctx) {
        return nan;
    }
    let dup = fix(a, ctx);
    if dup.is_inf() || dup.is_nan() {
        return dup;
    }
    if !dup.is_nonzero() {
        return Dec::finite(dup.sign, "0", 0);
    }
    let exp_max = if ctx.clamp { ctx.etop() } else { ctx.emax };
    let digits = dup.int.as_bytes();
    let mut end = digits.len();
    let mut exp = dup.exp;
    while end > 1 && digits[end - 1] == b'0' && exp < exp_max {
        exp += 1;
        end -= 1;
    }
    Dec::finite(dup.sign, dup.int[..end].to_string(), exp)
}

// ── Square root ──────────────────────────────────────────────────────────────

/// `sqrt`: correctly rounded square root.
pub(super) fn sqrt(a: &Dec, ctx: &mut Ctx) -> Dec {
    if a.is_special() {
        if let Some(nan) = check_nans(a, None, ctx) {
            return nan;
        }
        if a.is_inf() && !a.sign {
            return a.clone();
        }
    }
    if !a.is_nonzero() {
        // exponent = self._exp // 2.  sqrt(-0) = -0
        return fix(&Dec::finite(a.sign, "0", a.exp.div_euclid(2)), ctx);
    }
    if a.sign {
        return invalid(ctx);
    }
    if ctx.too_big() {
        return Dec::nan();
    }
    // At this point self represents a positive number.  Write it as
    // c*100**e with c a positive integer of 2*prec or 2*prec+1 digits, take
    // the integer square root of c and round it half-even; an inexact root
    // is nudged off a multiple of 5 so the final rounding is correct.
    let prec = ctx.prec + 1;
    let mut e = a.exp >> 1;
    let (mut c, l) = if a.exp & 1 != 0 {
        (a.coeff() * 10, (a.len() >> 1) + 1)
    } else {
        (a.coeff(), (a.len() + 1) >> 1)
    };
    // rescale so that c has exactly prec base 100 'digits'
    let shift = prec - l;
    let mut exact;
    if shift >= 0 {
        c *= bigint::pow10(2 * shift as u64);
        exact = true;
    } else {
        let (q, r) = bigint::divmod_floor(&c, &bigint::pow10(2 * (-shift) as u64));
        c = q;
        exact = r.is_zero();
    }
    e -= shift;
    // find n = floor(sqrt(c)) using Newton's method
    let mut n = bigint::pow10(prec as u64);
    loop {
        let q = &c / &n;
        if n <= q {
            break;
        }
        n = (n + q) >> 1usize;
    }
    exact = exact && &n * &n == c;
    if exact {
        // result is exact; rescale to use ideal exponent e
        if shift >= 0 {
            n /= bigint::pow10(shift as u64);
        } else {
            n *= bigint::pow10((-shift) as u64);
        }
        e += shift;
    } else if bigint::rem_small(&n, 5) == 0 {
        // result is not exact; fix last digit as described above
        n += 1;
    }
    let ans = from_coeff(false, &n, e);
    // round, and fit to current context
    let saved = ctx.rounding;
    ctx.rounding = Rounding::HalfEven;
    let ans = fix(&ans, ctx);
    ctx.rounding = saved;
    ans
}

// ── Comparisons ──────────────────────────────────────────────────────────────

/// `compare`: `-1`, `0`, `1` or NaN.
pub(super) fn compare(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if (a.is_special() || b.is_special())
        && let Some(nan) = check_nans(a, Some(b), ctx)
    {
        return nan;
    }
    Dec::from_i64(i64::from(a.cmp(b)))
}

/// `compare_signal`: like `compare`, but every NaN signals.
pub(super) fn compare_signal(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = compare_check_nans(a, b, ctx) {
        return nan;
    }
    compare(a, b, ctx)
}

/// `compare_total`: the total order of the abstract representations.
pub(super) fn compare_total(a: &Dec, b: &Dec) -> i32 {
    // if one is negative and the other is positive, it's easy
    if a.sign && !b.sign {
        return -1;
    }
    if !a.sign && b.sign {
        return 1;
    }
    let sign = a.sign;
    let flip = |value: i32| if sign { -value } else { value };
    // let's handle both NaN types
    let nan_code = |d: &Dec| match d.kind {
        Kind::NaN => 1,
        Kind::SNaN => 2,
        _ => 0,
    };
    let (a_nan, b_nan) = (nan_code(a), nan_code(b));
    if a_nan != 0 || b_nan != 0 {
        if a_nan == b_nan {
            // compare payloads as though they're integers
            let a_key = (a.int.len(), a.int.as_str());
            let b_key = (b.int.len(), b.int.as_str());
            return match a_key.cmp(&b_key) {
                std::cmp::Ordering::Less => flip(-1),
                std::cmp::Ordering::Greater => flip(1),
                std::cmp::Ordering::Equal => 0,
            };
        }
        // A quiet NaN sorts above a signaling NaN, which sorts above every
        // number (and the reverse for negative operands).
        if a_nan == 1 {
            return flip(1);
        }
        if b_nan == 1 {
            return flip(-1);
        }
        if a_nan == 2 {
            return flip(1);
        }
        return flip(-1);
    }
    match a.cmp(b) {
        c if c < 0 => return -1,
        c if c > 0 => return 1,
        _ => {}
    }
    if a.exp < b.exp {
        return flip(-1);
    }
    if a.exp > b.exp {
        return flip(1);
    }
    0
}

/// `compare_total_mag`: `compare_total` ignoring the signs.
pub(super) fn compare_total_mag(a: &Dec, b: &Dec) -> i32 {
    compare_total(&a.copy_abs(), &b.copy_abs())
}

/// The shared NaN handling of `max` / `min` / `max_mag` / `min_mag`: a
/// single quiet NaN operand loses to the number.
fn max_min_nan(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Option<Dec> {
    if !a.is_nan() && !b.is_nan() {
        return None;
    }
    if b.is_qnan() && !a.is_nan() {
        return Some(fix(a, ctx));
    }
    if a.is_qnan() && !b.is_nan() {
        return Some(fix(b, ctx));
    }
    check_nans(a, Some(b), ctx)
}

fn select(a: &Dec, b: &Dec, ctx: &mut Ctx, magnitude: bool, want_max: bool) -> Dec {
    if let Some(nan) = max_min_nan(a, b, ctx) {
        return nan;
    }
    let mut c = if magnitude {
        a.copy_abs().cmp(&b.copy_abs())
    } else {
        a.cmp(b)
    };
    if c == 0 {
        // If both operands are numerically equal, the total order decides
        // (sign first, then exponent).
        c = compare_total(a, b);
    }
    let pick_b = if want_max { c == -1 } else { c != -1 };
    fix(if pick_b { b } else { a }, ctx)
}

pub(super) fn max(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    select(a, b, ctx, false, true)
}

pub(super) fn min(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    select(a, b, ctx, false, false)
}

pub(super) fn max_mag(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    select(a, b, ctx, true, true)
}

pub(super) fn min_mag(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    select(a, b, ctx, true, false)
}

// ── next_minus / next_plus / next_toward ─────────────────────────────────────

/// `next_minus`: the largest representable number smaller than `a`.
pub(super) fn next_minus(a: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, None, ctx) {
        return nan;
    }
    match a.infinity_sign() {
        -1 => return Dec::inf(true),
        1 => {
            if ctx.too_big() {
                return Dec::nan();
            }
            return Dec::finite(false, "9".repeat(ctx.prec as usize), ctx.etop());
        }
        _ => {}
    }
    let mut work = ctx.scratch();
    work.rounding = Rounding::Floor;
    let new_self = fix(a, &mut work);
    if new_self.cmp(a) != 0 {
        return new_self;
    }
    let tiny = Dec::finite(false, "1", work.etiny() - 1);
    let ans = sub(a, &tiny, &mut work);
    ctx.status |= work.status & MALLOC_ERROR;
    ans
}

/// `next_plus`: the smallest representable number larger than `a`.
pub(super) fn next_plus(a: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, None, ctx) {
        return nan;
    }
    match a.infinity_sign() {
        1 => return Dec::inf(false),
        -1 => {
            if ctx.too_big() {
                return Dec::nan();
            }
            return Dec::finite(true, "9".repeat(ctx.prec as usize), ctx.etop());
        }
        _ => {}
    }
    let mut work = ctx.scratch();
    work.rounding = Rounding::Ceiling;
    let new_self = fix(a, &mut work);
    if new_self.cmp(a) != 0 {
        return new_self;
    }
    let tiny = Dec::finite(false, "1", work.etiny() - 1);
    let ans = add(a, &tiny, &mut work);
    ctx.status |= work.status & MALLOC_ERROR;
    ans
}

/// `next_toward`: the number closest to `a` in the direction of `b`.
pub(super) fn next_toward(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, Some(b), ctx) {
        return nan;
    }
    let comparison = a.cmp(b);
    if comparison == 0 {
        return a.with_sign(b.sign);
    }
    let ans = if comparison == -1 {
        next_plus(a, ctx)
    } else {
        next_minus(a, ctx)
    };
    // decide which flags to raise using value of ans
    if ans.is_inf() {
        ctx.raise(OVERFLOW | INEXACT | ROUNDED);
    } else if ans.is_finite() && ans.adjusted() < ctx.emin {
        ctx.raise(UNDERFLOW | SUBNORMAL | INEXACT | ROUNDED);
        // if precision == 1 then we don't raise Clamped for a result 0E-Etiny.
        if !ans.is_nonzero() {
            ctx.raise(CLAMPED);
        }
    }
    ans
}

// ── logb / scaleb / rotate / shift / logical ─────────────────────────────────

/// `logb`: the adjusted exponent as a decimal.
pub(super) fn logb(a: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, None, ctx) {
        return nan;
    }
    // logb(+/-Inf) = +Inf
    if a.is_inf() {
        return Dec::inf(false);
    }
    // logb(0) = -Inf, DivisionByZero
    if !a.is_nonzero() {
        ctx.raise(DIVISION_BY_ZERO);
        return Dec::inf(true);
    }
    // otherwise, simply return the adjusted exponent of self, as a Decimal.
    // Note that if context precision is not large enough to hold the full
    // exponent, the result is rounded.
    fix(&Dec::from_i64(a.adjusted()), ctx)
}

/// The integer value of an operand that must be an integer with exponent 0
/// and magnitude at most `limit`.
fn small_int_operand(b: &Dec, limit: i64) -> Option<i64> {
    if !b.is_finite() || b.exp != 0 || b.int.len() > 19 {
        return None;
    }
    let magnitude = b.int.parse::<i64>().ok()?;
    if magnitude > limit {
        return None;
    }
    Some(if b.sign { -magnitude } else { magnitude })
}

/// `scaleb`: `a * 10**b`.
pub(super) fn scaleb(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, Some(b), ctx) {
        return nan;
    }
    let limit = 2 * (ctx.emax + ctx.prec);
    let Some(shift) = small_int_operand(b, limit) else {
        return invalid(ctx);
    };
    if a.is_inf() {
        return a.clone();
    }
    fix(&Dec::finite(a.sign, a.int.clone(), a.exp + shift), ctx)
}

/// The coefficient of `a` as exactly `prec` digits (zero padded on the left
/// or truncated to the least significant digits).
fn fill_to_prec(int: &str, prec: usize) -> String {
    if int.len() < prec {
        let mut out = "0".repeat(prec - int.len());
        out.push_str(int);
        out
    } else {
        int[int.len() - prec..].to_string()
    }
}

/// `rotate`: rotate the coefficient by `b` digits.
pub(super) fn rotate(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, Some(b), ctx) {
        return nan;
    }
    let Some(torot) = small_int_operand(b, ctx.prec) else {
        return invalid(ctx);
    };
    if a.is_inf() {
        return a.clone();
    }
    if ctx.too_big() {
        return Dec::nan();
    }
    // get values, pad if necessary
    let prec = ctx.prec as usize;
    let rotdig = fill_to_prec(&a.int, prec);
    // let's rotate!
    let split = if torot >= 0 {
        torot as usize
    } else {
        prec - (-torot) as usize
    };
    let rotated = format!("{}{}", &rotdig[split..], &rotdig[..split]);
    Dec::finite(a.sign, strip_leading_zeros(&rotated), a.exp)
}

/// `shift`: shift the coefficient by `b` digits.
pub(super) fn shift(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    if let Some(nan) = check_nans(a, Some(b), ctx) {
        return nan;
    }
    let Some(torot) = small_int_operand(b, ctx.prec) else {
        return invalid(ctx);
    };
    if a.is_inf() {
        return a.clone();
    }
    if ctx.too_big() {
        return Dec::nan();
    }
    let prec = ctx.prec as usize;
    let rotdig = fill_to_prec(&a.int, prec);
    let shifted = if torot < 0 {
        rotdig[..prec - (-torot) as usize].to_string()
    } else {
        let extended = padded(&rotdig, torot);
        extended[extended.len() - prec..].to_string()
    };
    Dec::finite(a.sign, strip_leading_zeros(&shifted), a.exp)
}

/// `_islogical`: a non-negative integer of zeros and ones with exponent 0.
fn is_logical(d: &Dec) -> bool {
    d.is_finite() && !d.sign && d.exp == 0 && d.int.bytes().all(|b| b == b'0' || b == b'1')
}

fn logical(a: &Dec, b: &Dec, ctx: &mut Ctx, op: impl Fn(bool, bool) -> bool) -> Dec {
    if !is_logical(a) || !is_logical(b) {
        return invalid(ctx);
    }
    if ctx.too_big() {
        return Dec::nan();
    }
    // fill to context.prec
    let prec = ctx.prec as usize;
    let x = fill_to_prec(&a.int, prec);
    let y = fill_to_prec(&b.int, prec);
    let result: String = x
        .bytes()
        .zip(y.bytes())
        .map(|(p, q)| if op(p == b'1', q == b'1') { '1' } else { '0' })
        .collect();
    Dec::finite(false, strip_leading_zeros(&result), 0)
}

pub(super) fn logical_and(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    logical(a, b, ctx, |p, q| p && q)
}

pub(super) fn logical_or(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    logical(a, b, ctx, |p, q| p || q)
}

pub(super) fn logical_xor(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    logical(a, b, ctx, |p, q| p != q)
}

/// `logical_invert`: invert all the digits within the context precision.
pub(super) fn logical_invert(a: &Dec, ctx: &mut Ctx) -> Dec {
    if ctx.too_big() {
        return Dec::nan();
    }
    let ones = Dec::finite(false, "1".repeat(ctx.prec as usize), 0);
    logical_xor(a, &ones, ctx)
}

// ── Classification ───────────────────────────────────────────────────────────

/// `is_normal`.
pub(super) fn is_normal(a: &Dec, ctx: &Ctx) -> bool {
    if a.is_special() || !a.is_nonzero() {
        return false;
    }
    ctx.emin <= a.adjusted()
}

/// `is_subnormal`.
pub(super) fn is_subnormal(a: &Dec, ctx: &Ctx) -> bool {
    if a.is_special() || !a.is_nonzero() {
        return false;
    }
    a.adjusted() < ctx.emin
}

/// `number_class`.
pub(super) fn number_class(a: &Dec, ctx: &Ctx) -> &'static str {
    match a.kind {
        Kind::SNaN => return "sNaN",
        Kind::NaN => return "NaN",
        Kind::Inf => return if a.sign { "-Infinity" } else { "+Infinity" },
        Kind::Finite => {}
    }
    if a.is_zero() {
        return if a.sign { "-Zero" } else { "+Zero" };
    }
    if is_subnormal(a, ctx) {
        return if a.sign { "-Subnormal" } else { "+Subnormal" };
    }
    if a.sign { "-Normal" } else { "+Normal" }
}
