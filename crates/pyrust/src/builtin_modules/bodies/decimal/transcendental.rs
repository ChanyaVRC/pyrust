//! Correctly rounded `exp`, `ln` and `log10`, ported from `_pydecimal`'s
//! integer algorithms (`_ilog`, `_iexp`, `_dlog`, `_dlog10`, `_dexp`), and
//! `power` (with its three-argument modular form), which follows libmpdec's
//! `mpd_qpow` because that function is not correctly rounded: its results
//! are what CPython's `decimal` reports.

use std::cell::RefCell;

use num_bigint::BigInt;
use num_traits::{Signed, ToPrimitive, Zero};

use super::arith::{check_nans, div, fix, invalid, mul, rescale};
use super::bigint::{
    self, div_floor, div_nearest, divmod_floor, nbits, ndigits, pow10, rshift_nearest, sqrt_nearest,
};
use super::context::{CLAMPED, Ctx, INEXACT, MALLOC_ERROR, ROUNDED, Rounding};
use super::number::Dec;

/// Exponents beyond this are certain to overflow or underflow in `fix`, so
/// intermediate exponents saturate here instead of wrapping.
const EXP_SATURATED: i64 = 4_000_000_000_000_000_000;

fn saturate(n: &BigInt) -> i64 {
    match n.to_i64() {
        Some(v) => v.clamp(-EXP_SATURATED, EXP_SATURATED),
        None if n.is_negative() => -EXP_SATURATED,
        None => EXP_SATURATED,
    }
}

// Per-interpreter state (`gil_local!`):
// (a) Why: `_pydecimal` memoizes the digits of log(10) (`_Log10Memoize`), so
//     repeated `ln` / `exp` / `power` calls do not recompute them.
// (b) Only ever grows; holds plain digits, no Python objects.
pyrust_core::gil_local! {
    static LOG10_DIGITS: RefCell<String> =
        RefCell::new("23025850929940456840179914546843642076011014886".to_string());
}

/// Given an integer `p >= 0`, return `floor(10**p * log(10))`.
fn log10_digits(p: i64) -> BigInt {
    let p = p.max(0) as usize;
    LOG10_DIGITS.with(|cell| {
        let mut known = cell.borrow_mut();
        if p >= known.len() {
            // compute p+3, p+6, p+9, ... digits; continue until at least
            // one of the extra digits is nonzero
            let mut extra = 3usize;
            let digits = loop {
                // compute p+extra digits, correct to within 1ulp
                let m = pow10((p + extra + 2) as u64);
                let digits =
                    div_nearest(&ilog(&(&m * 10), &m, 8), &BigInt::from(100u8)).to_string();
                if !digits[digits.len() - extra..].bytes().all(|b| b == b'0') {
                    break digits;
                }
                extra += 3;
            };
            // keep all reliable digits so far; remove trailing zeros and
            // next nonzero digit
            let trimmed = digits.trim_end_matches('0');
            *known = trimmed[..trimmed.len() - 1].to_string();
        }
        bigint::parse(&known[..p + 1])
    })
}

/// Integer approximation to `M*log(x/M)`, with absolute error boundable in
/// terms only of `x/M` (`_ilog`).
fn ilog(x: &BigInt, m: &BigInt, l: u64) -> BigInt {
    // Method: reduce the argument with the identity
    //   log(1+x) = 2*log(1 + x/(1 + sqrt(1+x)))
    // repeated R times until it is small, then sum the Taylor series of
    // log(1+x) on the reduced argument.
    let mut y = x - m;
    let mut r: u64 = 0;
    loop {
        let magnitude = y.abs();
        let large = if r <= l {
            (magnitude << (l - r)) >= *m
        } else {
            (magnitude >> (r - l)) >= *m
        };
        if !large {
            break;
        }
        let root = sqrt_nearest(&(m * (m + rshift_nearest(&y, r))), m);
        y = div_nearest(&((m * &y) << 1usize), &(m + root));
        r += 1;
    }
    // Taylor series with T terms
    let t = (10 * ndigits(m) + 3 * l as i64 - 1) / (3 * l as i64);
    let yshift = rshift_nearest(&y, r);
    let mut w = div_nearest(m, &BigInt::from(t));
    let mut k = t - 1;
    while k > 0 {
        w = div_nearest(m, &BigInt::from(k)) - div_nearest(&(&yshift * &w), m);
        k -= 1;
    }
    div_nearest(&(w * y), m)
}

/// Given integers `c`, `e` and `p` with `c > 0`, compute an integer
/// approximation to `10**p * log10(c*10**e)`, with an absolute error of at
/// most 1 (`_dlog10`).
fn dlog10(c: &BigInt, e: i64, p: i64) -> BigInt {
    // increase precision by 2; compensate for this by dividing final result
    // by 100
    let p = p + 2;
    // write c*10**e as d*10**f with either:
    //   f >= 0 and 1 <= d <= 10, or
    //   f <= 0 and 0.1 <= d <= 1.
    // Thus for c*10**e close to 1, f = 0
    let l = ndigits(c);
    let f = e + l - i64::from(e + l >= 1);
    let (log_d, log_tenpower);
    if p > 0 {
        let m = pow10(p as u64);
        let k = e + p - f;
        let c = if k >= 0 {
            c * pow10(k as u64)
        } else {
            div_nearest(c, &pow10((-k) as u64))
        };
        let log_c = ilog(&c, &m, 8); // error < 5 + 22 = 27
        let log_10 = log10_digits(p); // error < 1
        log_d = div_nearest(&(log_c * &m), &log_10);
        log_tenpower = BigInt::from(f) * m; // exact
    } else {
        log_d = BigInt::zero(); // error < 2.31
        log_tenpower = div_nearest(&BigInt::from(f), &pow10((-p) as u64)); // error < 0.5
    }
    div_nearest(&(log_tenpower + log_d), &BigInt::from(100u8))
}

/// Given integers `c`, `e` and `p` with `c > 0`, compute an integer
/// approximation to `10**p * log(c*10**e)`, with an absolute error of at
/// most 1 (`_dlog`).
fn dlog(c: &BigInt, e: i64, p: i64) -> BigInt {
    // Increase precision by 2. The precision increase is compensated for at
    // the end with a division by 100.
    let p = p + 2;
    // rewrite c*10**e as d*10**f with either f >= 0 and 1 <= d <= 10, or
    // f <= 0 and 0.1 <= d <= 1.  Then we can compute 10**p * log(c*10**e) as
    // 10**p * log(d) + 10**p*f * log(10).
    let l = ndigits(c);
    let f = e + l - i64::from(e + l >= 1);
    // compute approximation to 10**p*log(d), with error < 27
    let log_d = if p > 0 {
        let k = e + p - f;
        let c = if k >= 0 {
            c * pow10(k as u64)
        } else {
            div_nearest(c, &pow10((-k) as u64)) // error of <= 0.5 in c
        };
        // _ilog magnifies existing error in c by a factor of at most 10
        ilog(&c, &pow10(p as u64), 8) // error < 5 + 22 = 27
    } else {
        // p <= 0: just approximate the whole thing by 0; error < 2.31
        BigInt::zero()
    };
    // compute approximation to f*10**p*log(10), with error < 11.
    let f_log_ten = if f != 0 {
        let extra = ndigits(&BigInt::from(f)) - 1;
        if p + extra >= 0 {
            // error in f * _log10_digits(p+extra) < |f| * 1 = |f|
            // after division, error < |f|/10**extra + 0.5 < 10 + 0.5 < 11
            div_nearest(
                &(BigInt::from(f) * log10_digits(p + extra)),
                &pow10(extra as u64),
            )
        } else {
            BigInt::zero()
        }
    } else {
        BigInt::zero()
    };
    // error in sum < 11+27 = 38; error after division < 0.38 + 0.5 < 1
    div_nearest(&(f_log_ten + log_d), &BigInt::from(100u8))
}

/// Given integers `x` and `M`, `M > 0`, such that `x/M` is small in absolute
/// value, compute an integer approximation to `M*exp(x/M)` (`_iexp`).
fn iexp(x: &BigInt, m: &BigInt, l: u64) -> BigInt {
    // Algorithm: to compute exp(z) for a real number z, first divide z by a
    // suitable power R of 2 so that |z/2**R| < 2**-L.  Then compute
    // expm1(z/2**R) = exp(z/2**R) - 1 using the usual Taylor series, and
    // recover expm1(z) with the identity expm1(2x) = expm1(x)*(expm1(x)+2).

    // Find R such that x/2**R/M <= 2**-L
    let r = nbits(&div_floor(&(x << l), m));
    // Taylor series.  (2**L)**T > M
    let t = (10 * ndigits(m) + 3 * l as i64 - 1) / (3 * l as i64);
    let mut y = div_nearest(x, &BigInt::from(t));
    let mut mshift: BigInt = m << r;
    let mut i = t - 1;
    while i > 0 {
        y = div_nearest(&(x * (&mshift + &y)), &(&mshift * i));
        i -= 1;
    }
    // Expansion
    let mut k = r as i64 - 1;
    while k >= 0 {
        mshift = m << (k as u64 + 2);
        y = div_nearest(&(&y * (&y + &mshift)), &mshift);
        k -= 1;
    }
    m + y
}

/// Compute an approximation to `exp(c*10**e)`, with `p` decimal places of
/// precision.  Returns integers `d`, `f` such that
/// `10**(p-1) <= d <= 10**p` and `(d-1)*10**f < exp(c*10**e) < (d+1)*10**f`
/// (`_dexp`).
fn dexp(c: &BigInt, e: i64, p: i64) -> (BigInt, i64) {
    // we'll call iexp with M = 10**(p+2), giving p+3 digits of precision
    let p = p + 2;
    // compute log(10) with extra precision = adjusted exponent of c*10**e
    let extra = (e + ndigits(c) - 1).max(0);
    let q = p + extra;
    // compute quotient c*10**e/(log(10)) = c*10**(e+q)/(log(10)*10**q),
    // rounding down
    let shift = e + q;
    let cshift = if shift >= 0 {
        c * pow10(shift as u64)
    } else {
        div_floor(c, &pow10((-shift) as u64))
    };
    let (quot, rem) = divmod_floor(&cshift, &log10_digits(q));
    // reduce remainder back to original precision
    let rem = div_nearest(&rem, &pow10(extra as u64));
    // error in result of _iexp < 120;  error after division < 0.62
    (
        div_nearest(&iexp(&rem, &pow10(p as u64), 8), &BigInt::from(1000u16)),
        saturate(&quot) - p + 3,
    )
}

/// Whether the working precision must be raised: the computed coefficient
/// sits exactly on a rounding boundary of the `p`-digit result.
fn on_rounding_boundary(coeff: &BigInt, p: i64) -> bool {
    let k = ndigits(coeff) - p - 1;
    if k < 0 {
        return false;
    }
    let (_, r) = divmod_floor(coeff, &(pow10(k as u64) * 5));
    r.is_zero()
}

/// Round a computed approximation with `ROUND_HALF_EVEN` (the caller made
/// sure the approximation is on the correct side of every boundary).
fn fix_half_even(ans: &Dec, ctx: &mut Ctx) -> Dec {
    let saved = ctx.rounding;
    ctx.rounding = Rounding::HalfEven;
    let ans = fix(ans, ctx);
    ctx.rounding = saved;
    ans
}

fn from_coeff(sign: bool, coeff: &BigInt, exp: i64) -> Dec {
    Dec::finite(sign, bigint::abs_digits(coeff), exp)
}

/// `exp`: e to the power of `a`.
/// The largest precision `exp` accepts (libmpdec: `1 << 52` digits).
const EXP_MAX_PREC: i64 = 1 << 52;

pub(super) fn exp(a: &Dec, ctx: &mut Ctx) -> Dec {
    // exp(NaN) = NaN
    if let Some(nan) = check_nans(a, None, ctx) {
        return nan;
    }
    // exp(-Infinity) = 0
    if a.infinity_sign() == -1 {
        return Dec::zero();
    }
    // exp(0) = 1
    if !a.is_nonzero() {
        return Dec::one();
    }
    // exp(Infinity) = Infinity
    if a.infinity_sign() == 1 {
        return a.clone();
    }
    // libmpdec cannot bound the number of series terms beyond this working
    // precision (`_mpd_get_exp_iterations`) and reports an invalid operation.
    if ctx.prec > EXP_MAX_PREC {
        return super::arith::invalid(ctx);
    }
    if ctx.too_big() {
        return Dec::nan();
    }
    // the result is now guaranteed to be inexact (the true mathematical
    // result is transcendental).  There's no need to raise Rounded and
    // Inexact here, since the call to fix will take care of it.
    let p = ctx.prec;
    let adj = a.adjusted();
    let digits_of = |n: i64| n.to_string().len() as i64;
    let ans = if !a.sign && adj > digits_of((ctx.emax + 1) * 3) {
        // overflow
        Dec::finite(false, "1", ctx.emax + 1)
    } else if a.sign && adj > digits_of((-ctx.etiny() + 1) * 3) {
        // underflow to 0
        Dec::finite(false, "1", ctx.etiny() - 1)
    } else if !a.sign && adj < -p {
        // p+1 digits; final round will raise correct flags
        let mut int = String::with_capacity(p as usize + 1);
        int.push('1');
        int.extend(std::iter::repeat_n('0', (p - 1) as usize));
        int.push('1');
        Dec::finite(false, int, -p)
    } else if a.sign && adj < -p - 1 {
        // p+1 digits; final round will raise correct flags
        Dec::finite(false, "9".repeat(p as usize + 1), -p - 1)
    } else {
        // general case
        let mut c = a.coeff();
        if a.sign {
            c = -c;
        }
        // compute correctly rounded result: increase precision by 3 digits
        // at a time until we get an unambiguously roundable result
        let mut extra = 3;
        loop {
            let (coeff, exp) = dexp(&c, a.exp, p + extra);
            if !on_rounding_boundary(&coeff, p) {
                break from_coeff(false, &coeff, exp);
            }
            extra += 3;
        }
    };
    // at this stage, ans should round correctly with *any* rounding mode,
    // not just with ROUND_HALF_EVEN
    fix_half_even(&ans, ctx)
}

/// Compute a lower bound for the adjusted exponent of `ln(a)`
/// (`_ln_exp_bound`).
fn ln_exp_bound(a: &Dec) -> i64 {
    // For x >= 10 or x < 0.1 we only need a bound on the integer part of
    // ln(x), which can be computed quickly.
    let adj = a.exp + a.len() - 1;
    let digits_of = |n: i64| n.to_string().len() as i64;
    if adj >= 1 {
        // argument >= 10; we use 23/10 = 2.3 as a lower bound for ln(10)
        return digits_of(adj * 23 / 10) - 1;
    }
    if adj <= -2 {
        // argument <= 0.1
        return digits_of((-1 - adj) * 23 / 10) - 1;
    }
    let c = a.coeff();
    let e = a.exp;
    if adj == 0 {
        // 1 < self < 10
        let num = (&c - pow10((-e) as u64)).to_string();
        let den = c.to_string();
        return num.len() as i64 - den.len() as i64 - i64::from(num < den);
    }
    // adj == -1, 0.1 <= self < 1
    e + ndigits(&(pow10((-e) as u64) - c)) - 1
}

/// `ln`: the natural logarithm.
pub(super) fn ln(a: &Dec, ctx: &mut Ctx) -> Dec {
    // ln(NaN) = NaN
    if let Some(nan) = check_nans(a, None, ctx) {
        return nan;
    }
    // ln(0.0) == -Infinity
    if !a.is_nonzero() {
        return Dec::inf(true);
    }
    // ln(Infinity) = Infinity
    if a.infinity_sign() == 1 {
        return Dec::inf(false);
    }
    // ln(1.0) == 0.0
    if a.cmp(&Dec::one()) == 0 {
        return Dec::zero();
    }
    // ln(negative) raises InvalidOperation
    if a.sign {
        return invalid(ctx);
    }
    if ctx.too_big() {
        return Dec::nan();
    }
    // result is irrational, so necessarily inexact
    let c = a.coeff();
    let p = ctx.prec;
    // correctly rounded result: repeatedly increase precision by 3 until we
    // get an unambiguously roundable result
    let mut places = p - ln_exp_bound(a) + 2; // at least p+3 places
    let coeff = loop {
        let coeff = dlog(&c, a.exp, places);
        // assert len(str(abs(coeff)))-p >= 1
        if !on_rounding_boundary(&coeff, p) {
            break coeff;
        }
        places += 3;
    };
    let ans = from_coeff(coeff.is_negative(), &coeff, -places);
    fix_half_even(&ans, ctx)
}

/// Compute a lower bound for the adjusted exponent of `log10(a)`
/// (`_log10_exp_bound`).
fn log10_exp_bound(a: &Dec) -> i64 {
    // For x >= 10 or x < 0.1 we only need a bound on the integer part of
    // log10(self), and this comes directly from the exponent of x.  For
    // 0.1 <= x <= 10 we use the inequalities 1-1/x <= ln(x) <= x-1.
    let adj = a.exp + a.len() - 1;
    let digits_of = |n: i64| n.to_string().len() as i64;
    if adj >= 1 {
        // self >= 10
        return digits_of(adj) - 1;
    }
    if adj <= -2 {
        // self < 0.1
        return digits_of(-1 - adj) - 1;
    }
    let c = a.coeff();
    let e = a.exp;
    if adj == 0 {
        // 1 < self < 10
        let num = (&c - pow10((-e) as u64)).to_string();
        let den = (&c * BigInt::from(231u32)).to_string();
        return num.len() as i64 - den.len() as i64 - i64::from(num < den) + 2;
    }
    // adj == -1, 0.1 <= self < 1
    let num = (pow10((-e) as u64) - c).to_string();
    num.len() as i64 + e - i64::from(num.as_str() < "231") - 1
}

/// `log10`: the base 10 logarithm.
pub(super) fn log10(a: &Dec, ctx: &mut Ctx) -> Dec {
    // log10(NaN) = NaN
    if let Some(nan) = check_nans(a, None, ctx) {
        return nan;
    }
    // log10(0.0) == -Infinity
    if !a.is_nonzero() {
        return Dec::inf(true);
    }
    // log10(Infinity) = Infinity
    if a.infinity_sign() == 1 {
        return Dec::inf(false);
    }
    // log10(negative or -Infinity) raises InvalidOperation
    if a.sign {
        return invalid(ctx);
    }
    if ctx.too_big() {
        return Dec::nan();
    }
    // log10(10**n) = n
    let digits = a.int.as_bytes();
    let ans = if digits[0] == b'1' && digits[1..].iter().all(|&b| b == b'0') {
        // answer may need rounding
        Dec::from_i64(a.exp + a.len() - 1)
    } else {
        // result is irrational, so necessarily inexact
        let c = a.coeff();
        let p = ctx.prec;
        // correctly rounded result: repeatedly increase precision until
        // result is unambiguously roundable
        let mut places = p - log10_exp_bound(a) + 2;
        let coeff = loop {
            let coeff = dlog10(&c, a.exp, places);
            // assert len(str(abs(coeff)))-p >= 1
            if !on_rounding_boundary(&coeff, p) {
                break coeff;
            }
            places += 3;
        };
        from_coeff(coeff.is_negative(), &coeff, -places)
    };
    fix_half_even(&ans, ctx)
}

// ── Power ────────────────────────────────────────────────────────────────────

/// `__pow__` (two arguments): `a ** b`.
pub(super) fn power(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    // either argument is a NaN => result is NaN
    if let Some(nan) = check_nans(a, Some(b), ctx) {
        return nan;
    }
    // 0**0 = NaN (!), x**0 = 1 for nonzero x (including +/-Infinity)
    if !b.is_nonzero() {
        if !a.is_nonzero() {
            return invalid(ctx);
        }
        return Dec::one();
    }
    // result has sign 1 iff self._sign is 1 and other is an odd integer
    let mut result_sign = false;
    let negated;
    let mut a = a;
    if a.sign {
        if b.is_integer() {
            if !b.is_even() {
                result_sign = true;
            }
        } else if a.is_nonzero() {
            // -ve**noninteger = NaN (-0**noninteger = 0**noninteger)
            return invalid(ctx);
        }
        // negate self, without doing any unwanted rounding
        negated = a.copy_negate();
        a = &negated;
    }
    // 0**(+ve or Inf)= 0; 0**(-ve or -Inf) = Infinity
    if !a.is_nonzero() {
        if !b.sign {
            return Dec::finite(result_sign, "0", 0);
        }
        return Dec::inf(result_sign);
    }
    // Inf**(+ve or Inf) = Inf; Inf**(-ve or -Inf) = 0
    if a.is_inf() {
        if !b.sign {
            return Dec::inf(result_sign);
        }
        return Dec::finite(result_sign, "0", 0);
    }
    if ctx.too_big() {
        return Dec::nan();
    }
    // 1**other = 1, but the choice of exponent and the flags depend on the
    // exponent of self, and on whether other is an integer
    if a.cmp(&Dec::one()) == 0 {
        let exp = if b.is_integer() {
            // exp = max(self._exp*max(int(other), 0), 1-context.prec) but
            // computed without the (possibly huge) int(other)
            let multiplier = if b.sign {
                0
            } else if b.cmp(&Dec::from_i64(ctx.prec)) > 0 {
                ctx.prec
            } else {
                b.to_bigint().to_i64().unwrap_or(ctx.prec)
            };
            let mut e = a.exp.saturating_mul(multiplier);
            if e < 1 - ctx.prec {
                e = 1 - ctx.prec;
                ctx.raise(ROUNDED);
            }
            e
        } else {
            ctx.raise(INEXACT | ROUNDED);
            1 - ctx.prec
        };
        let mut int = String::with_capacity((-exp) as usize + 1);
        int.push('1');
        int.extend(std::iter::repeat_n('0', (-exp) as usize));
        return Dec::finite(result_sign, int, exp);
    }
    // compute adjusted exponent of self
    let self_adj = a.adjusted();
    // self ** infinity is infinity if self > 1, 0 if self < 1
    // self ** -infinity is infinity if self < 1, 0 if self > 1
    if b.is_inf() {
        if !b.sign == (self_adj < 0) {
            return Dec::finite(result_sign, "0", 0);
        }
        return Dec::inf(result_sign);
    }
    // From here on the computation follows libmpdec (`mpd_qpow`), whose
    // results CPython's `decimal` reports: first a cheap test for certain
    // overflow / underflow, then repeated multiplication for an integer
    // exponent and `exp(b * ln(a))` otherwise.
    let bound = lower_bound_zeta(a) + b.adjusted();
    if (self_adj < 0) == b.sign {
        // self > 1 and other +ve, or self < 1 and other -ve: possibility
        // of overflow
        if exp_digits(ctx.emax) < bound {
            return fix(&Dec::finite(result_sign, "1", ctx.emax + 1), ctx);
        }
    } else {
        // self > 1 and other -ve, or self < 1 and other +ve: possibility
        // of underflow to 0
        let etiny = ctx.etiny();
        if exp_digits(etiny) < bound {
            return fix(&Dec::finite(result_sign, "1", etiny - 1), ctx);
        }
    }
    if b.is_integer() {
        power_int(a, b, result_sign, ctx)
    } else {
        power_real(a, b, ctx)
    }
}

/// The number of decimal digits of `|n|` (`mpd_exp_digits`).
fn exp_digits(n: i64) -> i64 {
    n.unsigned_abs().to_string().len() as i64
}

/// A lower bound for `floor(log10(|log10(x)|))` of a positive finite
/// `x != 1` (`_lower_bound_zeta`).
fn lower_bound_zeta(x: &Dec) -> i64 {
    let t = x.adjusted();
    if t > 0 {
        // x >= 10
        return exp_digits(t) - 1;
    }
    if t < -1 {
        // x < 1/10
        return exp_digits(t + 1) - 1;
    }
    // 1/10 <= x < 10: |log10(x)| is bounded through x - 1, whose adjusted
    // exponent is needed (the exponent of x is not positive here).
    let diff = x.coeff() - pow10(x.exp.unsigned_abs());
    let u = ndigits(&diff.abs()) - 1 + x.exp;
    if t == 0 { u - 2 } else { u - 1 }
}

/// `a ** b` for a positive finite `a` and a non-zero integer `b`
/// (`_mpd_qpow_int`): binary exponentiation in a working context with a few
/// guard digits, ROUND_HALF_EVEN and the caller's exponent range, rounded to
/// the context at the end.
fn power_int(a: &Dec, b: &Dec, result_sign: bool, ctx: &mut Ctx) -> Dec {
    let mut work = ctx.scratch();
    work.prec = ctx.prec.saturating_add(b.len() + b.exp + 2);
    work.rounding = Rounding::HalfEven;
    work.clamp = false;
    let base = if b.sign {
        work.prec = work.prec.saturating_add(1);
        let inverse = div(&Dec::one(), a, &mut work);
        ctx.raise(work.status);
        if inverse.is_nan() {
            return Dec::nan();
        }
        work.status = 0;
        inverse
    } else {
        a.clone()
    };
    let n = b.to_bigint().abs();
    let underflowed =
        |value: &Dec, status: u32| value.is_special() || (value.is_zero() && status & CLAMPED != 0);
    let mut result;
    if let Some(n) = n.to_u64() {
        // `_mpd_qpow_uint`: left to right.
        result = base.clone();
        for bit in (0..n.ilog2()).rev() {
            result = mul(&result, &result, &mut work);
            if n >> bit & 1 == 1 {
                result = mul(&result, &base, &mut work);
            }
            if underflowed(&result, work.status) {
                break;
            }
        }
        ctx.raise(work.status);
    } else {
        // `_mpd_qpow_mpd`: right to left; only errors are reported.
        result = Dec::one();
        let mut square = base;
        let mut n = n;
        while !n.is_zero() {
            if bigint::is_odd(&n) {
                result = mul(&result, &square, &mut work);
                if underflowed(&result, work.status) {
                    break;
                }
            }
            square = mul(&square, &square, &mut work);
            n >>= 1u32;
        }
        ctx.raise(work.status & MALLOC_ERROR);
    }
    if result.is_nan() {
        return result;
    }
    // An overflow is rounded by the context itself (ROUND_DOWN and friends
    // give the largest finite number).
    let result = if result.is_inf() {
        Dec::finite(result_sign, "1", ctx.emax.saturating_add(1))
    } else {
        result.with_sign(result_sign)
    };
    fix(&result, ctx)
}

/// libmpdec's `MPD_EXPDIGITS`: guard digits covering any exponent.
const EXP_DIGITS: i64 = 19;

/// `a ** b` for a positive finite `a` and a finite non-integer `b`
/// (`_mpd_qpow_real`): `exp(b * ln(a))` in a wide working context.  The
/// result always counts as inexact, so an exactly representable power is
/// returned as the working value rounded by the context's rounding mode.
fn power_real(a: &Dec, b: &Dec, ctx: &mut Ctx) -> Dec {
    let mut work = Ctx::max_context();
    work.prec = a.len().max(ctx.prec) + 4 + EXP_DIGITS;
    let log = ln(a, &mut work);
    let product = mul(&log, b, &mut work);
    work.status = 0;
    let value = exp(&product, &mut work);
    ctx.raise(work.status);
    let mut result = fix(&value, ctx);
    ctx.raise(INEXACT | ROUNDED);
    if result.is_finite() && result.cmp(&Dec::one()) == 0 {
        let shift = (ctx.prec - 1) as usize;
        let mut int = String::with_capacity(shift + 1);
        int.push('1');
        int.extend(std::iter::repeat_n('0', shift));
        result = Dec::finite(false, int, -(ctx.prec - 1));
    }
    if result.is_inf() {
        result = Dec::finite(false, "1", ctx.emax.saturating_add(1));
    }
    fix(&result, ctx)
}

/// Three argument version of `__pow__`: `(a ** b) % modulo`.
pub(super) fn power_modulo(a: &Dec, b: &Dec, modulo: &Dec, ctx: &mut Ctx) -> Dec {
    // deal with NaNs: if there are any sNaNs then first one wins, (i.e.
    // left to right); if there are no sNaNs then first NaN wins
    let operands = [a, b, modulo];
    if operands.iter().any(|d| d.is_nan()) {
        if let Some(snan) = operands.iter().find(|d| d.is_snan()) {
            return check_nans(snan, None, ctx).unwrap_or_else(Dec::nan);
        }
        let first = operands.iter().find(|d| d.is_nan()).copied().unwrap_or(a);
        return check_nans(first, None, ctx).unwrap_or_else(Dec::nan);
    }
    // check inputs: we apply same restrictions as Python's pow()
    if !(a.is_integer() && b.is_integer() && modulo.is_integer()) {
        return invalid(ctx);
    }
    if b.sign && b.is_nonzero() {
        return invalid(ctx);
    }
    if !modulo.is_nonzero() {
        return invalid(ctx);
    }
    // additional restriction for decimal: the modulus must be less than
    // 10**prec in absolute value
    if modulo.adjusted() >= ctx.prec {
        return invalid(ctx);
    }
    // define 0**0 == NaN, for consistency with two-argument pow (even
    // though it hurts!)
    if !b.is_nonzero() && !a.is_nonzero() {
        return invalid(ctx);
    }
    // compute sign of result
    let sign = if b.is_even() { false } else { a.sign };
    // convert modulo to a Python integer, and self and other to Decimal
    // integers (i.e. force their exponents to be >= 0)
    let modulus = modulo.to_bigint().abs();
    let base_dec = if a.exp >= 0 {
        a.clone()
    } else {
        rescale(a, 0, ctx.rounding)
    };
    let exponent_dec = if b.exp >= 0 {
        b.clone()
    } else {
        rescale(b, 0, ctx.rounding)
    };
    // compute result using integer pow()
    let ten = BigInt::from(10u8);
    let (_, base_mod) = divmod_floor(&base_dec.coeff(), &modulus);
    let mut base = (base_mod * ten.modpow(&BigInt::from(base_dec.exp), &modulus)) % &modulus;
    for _ in 0..exponent_dec.exp {
        base = base.modpow(&ten, &modulus);
    }
    base = base.modpow(&exponent_dec.coeff(), &modulus);
    from_coeff(sign, &base, 0)
}
