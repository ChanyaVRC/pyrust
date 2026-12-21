/// Round a float to the nearest integer using banker's rounding (round half to even),
/// matching CPython's `round(x)` with no ndigits argument.
pub(crate) fn py_round_half_even(v: f64) -> i64 {
    let floor = v.floor();
    let diff = v - floor;
    if diff < 0.5 {
        floor as i64
    } else if diff > 0.5 {
        (floor + 1.0) as i64
    } else {
        // Exactly 0.5: round to even
        let floor_i = floor as i64;
        if floor_i % 2 == 0 {
            floor_i
        } else {
            floor_i + 1
        }
    }
}

/// Round a float to the nearest integer (banker's rounding) for `round(x)`
/// with no `ndigits`, which returns an `int`.  Non-finite inputs cannot be
/// converted to an integer, so they raise the same errors as `int(float)` /
/// `math.floor` / `math.ceil`:
/// - `OverflowError("cannot convert float infinity to integer")` for ±inf
/// - `ValueError("cannot convert float NaN to integer")` for NaN
///
/// Values in `[-2^63, 2^63)` fit in `i64` and delegate to [`py_round_half_even`];
/// larger finite floats are already exact integers (since `|v| >= 2^52`) and
/// convert directly to `BigInt` without saturating to `i64::MAX`/`i64::MIN`.
pub(crate) fn py_round_half_even_checked(v: f64) -> crate::error::Result<Value> {
    use num_traits::FromPrimitive;
    if v.is_nan() {
        return Err(crate::error::PyError::named(
            "ValueError",
            "cannot convert float NaN to integer".to_string(),
        ));
    }
    if v.is_infinite() {
        return Err(crate::error::PyError::named(
            "OverflowError",
            "cannot convert float infinity to integer".to_string(),
        ));
    }
    // `2^63` (`9223372036854775808.0`) and `-2^63` are exact in IEEE 754 f64.
    // Every finite float in `[-2^63, 2^63)` rounds to an integer that fits in `i64`.
    const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;
    if (-TWO_POW_63..TWO_POW_63).contains(&v) {
        return Ok(Value::int(py_round_half_even(v)));
    }
    // `|v| >= 2^63 > 2^52`, so `v` has no fractional part and is strictly
    // outside `i64` range.
    let big = PyBigInt::from_f64(v).expect("finite f64 must convert to BigInt");
    Ok(Value::bigint(big))
}

/// Round an f64 to `ndigits` decimal places using CPython's half-even semantics.
///
/// CPython's `float.__round__(ndigits)` determines the rounding direction from the
/// float's **exact** rational value (via `_Py_dg_dtoa` internally), not from a
/// scaled intermediate float.  The naïve multiply-round-divide approach fails for
/// values like `round(2.675, 2)` because `2.675 * 100` may be exactly `267.5` in
/// f64, rounding the wrong way, even though the true exact value of the IEEE 754
/// float `2.675` is slightly *below* 2.675.
///
/// For `n >= 0` this function delegates to Rust's built-in `{:.prec$}` formatter,
/// which already uses the exact float value internally (Grisu3/Dragon4), then
/// parses the string back to f64.  NaN and infinities pass through as-is.
///
/// For `n < 0` (rounding to the nearest `10^(-n)`) the function uses big-integer
/// exact arithmetic: the float's mantissa and binary exponent are extracted from
/// the IEEE 754 bits, scaled to integers, and compared against the target factor
/// to determine the tie-breaking direction without any floating-point rounding.
/// NaN and infinities pass through as-is.
pub(crate) fn round_float_ndigits(v: f64, n: i32) -> crate::error::Result<Value> {
    if n >= 0 {
        // A f64 has at most 1074 significant decimal digits (the subnormal 5e-324
        // has exactly 324 significant decimal digits; normal floats have fewer).
        // Any ndigits > 1074 cannot change the float's value, so return v unchanged.
        // This cap also prevents Rust's formatter from panicking: format!("{:.prec$}")
        // panics when prec >= 65536, and ndigits_i32 can be as large as i32::MAX.
        if n > 1074 {
            return Ok(Value::float(v));
        }
        let prec = n as usize;
        // Rust's {:.prec$} formatter uses the exact float value (Grisu3/Dragon4),
        // so it correctly rounds 2.675 to 2.67 (the exact IEEE 754 value is slightly
        // below 2.675).  Parse back to f64 to recover the rounded float.
        // NaN and ±Inf format as "NaN" / "inf" / "-inf" and parse back unchanged.
        let s = format!("{:.prec$}", v, prec = prec);
        // parse() produces -0.0 for "-0.00" etc., matching CPython's sign semantics.
        let result: f64 = s.parse().unwrap_or(v);
        return Ok(Value::float(result));
    }

    // n < 0: round to nearest 10^(-n).  NaN and ±Inf pass through unchanged
    // (CPython: round(nan, -2) == nan, round(inf, -2) == inf).
    if !v.is_finite() {
        return Ok(Value::float(v));
    }

    // n < 0: round to nearest 10^(-n).  Use exact big-integer arithmetic.
    let neg_n = (-n) as u32;

    // The largest finite f64 is ~1.7977e308 < 0.5 * 10^309, so any neg_n > 308
    // strictly rounds every finite f64 to signed zero.
    if neg_n > 308 {
        return Ok(Value::float(if v.is_sign_negative() {
            -0.0f64
        } else {
            0.0f64
        }));
    }

    // Decompose |v| = m * 2^e2  (exact IEEE 754 representation).
    let bits = v.to_bits();
    let sign_neg = (bits >> 63) != 0;
    let biased_exp = ((bits >> 52) & 0x7FF) as i32;
    let mantissa_bits = bits & ((1u64 << 52) - 1);

    // e2 = biased_exp - 1023 - 52  (normal); -1074 for subnormals.
    let (m_u64, e2): (u64, i32) = if biased_exp == 0 {
        (mantissa_bits, -1074)
    } else {
        (mantissa_bits | (1u64 << 52), biased_exp - 1075)
    };

    // v = sign * m_u64 * 2^e2.
    //
    // To avoid fractions: if e2 < 0, we scale both |v| and the factor by 2^(-e2).
    // Then:  |v| * 2^(-e2)  = m_u64           (exact integer)
    //        factor * 2^(-e2) = 10^neg_n * 2^(-e2)
    //
    // If e2 >= 0: |v| * 1 = m_u64 * 2^e2     (exact integer)
    //             factor * 1 = 10^neg_n
    //
    // In both cases the quotient |v| / factor equals v_num / factor_scaled exactly.
    let e2_neg = if e2 < 0 { (-e2) as u32 } else { 0u32 };

    let v_num: PyBigInt = if e2 >= 0 {
        let pow2 = PyPow::pow(PyBigInt::from(2u64), e2 as u32);
        PyBigInt::from(m_u64) * pow2
    } else {
        // e2 < 0: v_num = m (the 2^(-e2) scaling is absorbed into factor_scaled)
        PyBigInt::from(m_u64)
    };

    let factor_bigint = PyPow::pow(PyBigInt::from(10u64), neg_n);
    let factor_scaled: PyBigInt = if e2_neg > 0 {
        let pow2 = PyPow::pow(PyBigInt::from(2u64), e2_neg);
        factor_bigint * pow2
    } else {
        factor_bigint
    };

    // floor-divmod: v_num = q * factor_scaled + r,  0 <= r < factor_scaled.
    let (q, r) = bigint_divmod_floor(&v_num, &factor_scaled);

    // Compare 2*r to factor_scaled to determine half-even rounding direction.
    use num_traits::Zero;
    let two_r = &r + &r;
    use std::cmp::Ordering;
    let q_rounded: PyBigInt = match two_r.cmp(&factor_scaled) {
        Ordering::Less => q,
        Ordering::Greater => &q + &PyBigInt::from(1u64),
        Ordering::Equal => {
            // Exactly at the halfway point: round to even.
            if (&q % &PyBigInt::from(2u64)).is_zero() {
                q
            } else {
                &q + &PyBigInt::from(1u64)
            }
        }
    };

    // Sign: negative zero is preserved when |v| rounds to zero and v was negative.
    if q_rounded.is_zero() {
        return Ok(Value::float(if sign_neg { -0.0f64 } else { 0.0f64 }));
    }

    // Parse the exact decimal value `±q_rounded * 10^neg_n` directly to `f64`
    // in a single rounding step. Multiplying `q_rounded.to_f64() * 10^neg_n`
    // double-rounds whenever `neg_n >= 23` (where 10^neg_n is inexact in f64)
    // or `q_rounded` exceeds 53 significant bits.
    let dec = if sign_neg {
        format!("-{q_rounded}e{neg_n}")
    } else {
        format!("{q_rounded}e{neg_n}")
    };
    let result: f64 = dec.parse().unwrap_or(if sign_neg {
        f64::NEG_INFINITY
    } else {
        f64::INFINITY
    });

    // Overflow check: if the rounded result doesn't fit in f64.
    if v.is_finite() && result.is_infinite() {
        return Err(PyError::named(
            "OverflowError",
            "rounded value too large to represent".to_string(),
        ));
    }

    Ok(Value::float(result))
}

/// Round a `PyBigInt` to the nearest `10^neg_n` using banker's rounding.
///
/// This implements CPython's `int.__round__(ndigits)` semantics for negative
/// `ndigits`: divide by `factor = 10^neg_n` using floor division, keep the
/// floor multiple, then apply half-even tie-breaking.  The result is returned
/// as `Value::int` if it fits in `i64`, otherwise `Value::bigint`.
///
/// Called by `round()` in builtins for `Int`, `Bool`, and `BigInt` inputs
/// when `ndigits` is negative.
pub(crate) fn round_bigint_neg_ndigits(x: PyBigInt, neg_n: u32) -> Value {
    use num_traits::ToPrimitive;

    // Early-exit: if 10^neg_n is so large that even the biggest possible
    // rounding (halfway up) can't reach the first non-zero multiple, the
    // result is always 0.  This prevents the hang that occurs when neg_n is
    // clamped from a large-negative BigInt ndigits to i32::MAX (~2 billion),
    // which would otherwise cause PyPow::pow(10, 2_147_483_647) to allocate
    // an ~850 MB intermediate value.  CPython returns 0 for this case too.
    //
    // A BigInt with D decimal digits satisfies |x| < 10^D, so:
    //   - At neg_n == D: rounding to 10^D is possible if |x| >= 5*10^(D-1).
    //   - At neg_n > D: |x| < 10^D < 10^neg_n / 10, which is always less
    //     than half = 10^neg_n / 2, so the rounded value is always 0.
    //
    // The exact decimal digit count via to_str_radix(10) is O(digits) but
    // this path is not hot (only reached for BigInt rounding).
    let decimal_digits = x.magnitude().to_str_radix(10).len() as u32;
    if neg_n > decimal_digits {
        return Value::int(0);
    }

    let factor = PyPow::pow(PyBigInt::from(10i64), neg_n);
    let half = &factor / PyBigInt::from(2i64);
    // floor-divmod: 0 ≤ r < factor, q = floor(x / factor)
    let (q, r) = bigint_divmod_floor(&x, &factor);
    let base = &q * &factor;
    let rounded = if r < half {
        base
    } else if r > half {
        base + &factor
    } else {
        // Tie: banker's rounding — round to even quotient.
        if (&q % PyBigInt::from(2i64)).is_zero() {
            base
        } else {
            base + &factor
        }
    };
    match rounded.to_i64() {
        Some(v) => Value::int(v),
        None => Value::bigint(rounded),
    }
}

/// Modular exponentiation: (base^exp) % modulus using BigInt arithmetic.
///
/// Callers MUST ensure exp >= 0 and modulus != 0 before calling; this
/// function panics if either precondition is violated (delegated to
/// BigInt::modpow).  The result is returned as Value::int when it fits in
/// i64, otherwise Value::bigint.
pub(crate) fn modpow_bigint(base: &PyBigInt, exp: &PyBigInt, modulus: &PyBigInt) -> Value {
    use num_traits::ToPrimitive;
    let result = base.modpow(exp, modulus);
    match result.to_i64() {
        Some(v) => Value::int(v),
        None => Value::bigint(result),
    }
}

/// Modular exponentiation: (base^exp) % modulus for i64, matching Python's
/// floored-modulo sign semantics (result in `[0, m)` when `m > 0`, and in
/// `(m, 0]` when `m < 0`).
///
/// Intermediate products are widened to `u128` to prevent overflow for any
/// non-zero `i64` modulus (including `i64::MIN`, where
/// `(|m| - 1)^2 < 2^126 < u128::MAX`).  Issue #1697, #4276.
pub(crate) fn modpow_i64(base: i64, exp: u64, modulus: i64) -> i64 {
    let abs_m = modulus.unsigned_abs() as u128;
    if abs_m == 1 {
        return 0;
    }
    let mut result: u128 = 1;
    let mut b: u128 = (base as i128).rem_euclid(abs_m as i128) as u128;
    let mut e = exp;
    while e > 0 {
        if e & 1 == 1 {
            result = (result * b) % abs_m;
        }
        e >>= 1;
        b = (b * b) % abs_m;
    }
    if modulus < 0 && result != 0 {
        ((result as i128) + (modulus as i128)) as i64
    } else {
        result as i64
    }
}

/// Modular inverse of `value` modulo `|modulus|` using the extended Euclidean
/// algorithm.  Returns `None` if the inverse does not exist (i.e.
/// `gcd(value, |modulus|) != 1`).
///
/// The result is in the range `[0, |modulus| - 1]` (always non-negative).
/// Callers that need the result adjusted for a negative `modulus` must handle
/// the sign themselves.
///
/// `modulus` must not be zero.
pub(crate) fn modinv_bigint(value: &PyBigInt, modulus: &PyBigInt) -> Option<PyBigInt> {
    use num_traits::One;

    // Absolute value of modulus so the algorithm works on positive numbers.
    let m: PyBigInt = if *modulus < PyBigInt::from(0i64) {
        -modulus
    } else {
        modulus.clone()
    };

    // Reduce value modulo m so old_r starts non-negative.
    let v = ((value % &m) + &m) % &m;

    // Extended Euclidean algorithm (Knuth Vol. 2, §4.5.2 Algorithm X).
    let mut old_r = v;
    let mut r = m.clone();
    let mut old_s = PyBigInt::one();
    let mut s = PyBigInt::from(0i64);

    while r != PyBigInt::from(0i64) {
        let quotient = &old_r / &r;
        let tmp_r = old_r - &quotient * &r;
        old_r = r;
        r = tmp_r;
        let tmp_s = old_s - &quotient * &s;
        old_s = s;
        s = tmp_s;
    }

    // old_r is gcd(value, m).  Inverse exists only when gcd == 1.
    if old_r != PyBigInt::one() {
        return None;
    }

    // Normalise the Bézout coefficient to [0, m).
    let result = ((old_s % &m) + &m) % &m;
    Some(result)
}

/// Modular inverse of `value` modulo `|modulus|` for i64.  Returns `None` if
/// the inverse does not exist.  The result is in `[0, |modulus| - 1]`.
///
/// Callers must ensure `modulus != 0`.
pub(crate) fn modinv_i64(value: i64, modulus: i64) -> Option<i64> {
    let m = modulus.unsigned_abs() as i128;
    if m == 0 {
        return None;
    }
    // Reduce value modulo m so old_r starts non-negative.
    let v = ((value as i128 % m) + m) % m;
    let mut old_r = v;
    let mut r = m;
    let mut old_s: i128 = 1;
    let mut s: i128 = 0;

    while r != 0 {
        let quotient = old_r / r;
        let tmp_r = old_r - quotient * r;
        old_r = r;
        r = tmp_r;
        let tmp_s = old_s - quotient * s;
        old_s = s;
        s = tmp_s;
    }

    if old_r != 1 {
        return None;
    }

    // Normalise to [0, m).
    let result = ((old_s % m) + m) % m;
    Some(result as i64)
}

/// CPython's `_Py_HashDouble` algorithm for float hashing.
///
/// Implements the Mersenne-prime hash (P = 2^61 - 1) that CPython uses for
/// floating-point values.  The float is represented as `m * 2^e` (with integer
/// `m` and `e`) and the hash is `m * 2^e mod P`, signed to match the float's
/// sign.  The `-1 → -2` sentinel remap is applied at the end.
///
/// Special cases:
/// - `+inf` → `314159`, `-inf` → `-314159`  (CPython: `sys.hash_info.inf`)
/// - `NaN`  → a stable per-object hash derived from its minted identity payload
/// - `0.0` / `-0.0` → `0`
/// - Integral floats (e.g. `1.0`, `2.0`) hash the same as the corresponding
///   integer: `hash(1.0) == hash(1)` (CPython invariant).
pub(crate) fn py_hash_float(v: f64) -> i64 {
    // CPython Mersenne prime: P = 2^61 - 1.
    const P: u64 = (1u64 << 61) - 1;

    if v.is_infinite() {
        return if v > 0.0 { 314159 } else { -314159 };
    }
    if v.is_nan() {
        return pyrust_core::py_hash_nan(v);
    }
    if v == 0.0 {
        return 0;
    }

    // Decompose v using IEEE 754 bits: [sign(1)][exponent(11)][mantissa(52)].
    let bits = v.to_bits();
    let sign: i64 = if v < 0.0 { -1 } else { 1 };
    let biased_exp = ((bits >> 52) & 0x7ff) as i64;
    let mantissa_bits = bits & 0x000f_ffff_ffff_ffff;

    // Build (m, e) such that |v| = m * 2^e with m a positive integer.
    // For normal numbers:  m = mantissa | (1 << 52),  e = biased_exp - 1023 - 52
    // For subnormal numbers: m = mantissa,             e = 1 - 1023 - 52 = -1074
    let (m, e): (u64, i64) = if biased_exp == 0 {
        (mantissa_bits, -1074)
    } else {
        (mantissa_bits | (1u64 << 52), biased_exp - 1023 - 52)
    };

    // Compute h = m * 2^e mod P.
    //
    // Key identity: 2^61 ≡ 1 (mod P), so only the residue of e mod 61 matters
    // for the shift direction.
    //
    // Positive e: h = m * 2^(e mod 61) mod P.
    //   m fits in 53 bits, 2^(e mod 61) fits in 61 bits; product ≤ 2^114 → u128.
    //
    // Negative e: h = m * inv(2^|e|) mod P.
    //   inv(2^k) ≡ 2^(61 - k mod 61) mod P  when k mod 61 ≠ 0,
    //            ≡ 1                          when k mod 61 == 0.
    //   (Proof: 2^(k mod 61) * 2^(61 - k mod 61) = 2^61 ≡ 1 mod P.)
    let h: u64 = if e >= 0 {
        let shift = (e as u64) % 61;
        ((m as u128 * (1u128 << shift)) % (P as u128)) as u64
    } else {
        let neg_e_mod = ((-e) as u64) % 61;
        let inv_shift = if neg_e_mod == 0 { 0u64 } else { 61 - neg_e_mod };
        ((m as u128 * (1u128 << inv_shift)) % (P as u128)) as u64
    };

    // Apply sign, then remap the C-level sentinel -1 to -2.
    let signed = h as i64 * sign;
    if signed == -1 { -2 } else { signed }
}
