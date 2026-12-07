use pyrust_core::{PyBigInt, PyError, PyToPrimitive, PyZero, Result, Value};

pub const TYPE_NAME: &str = "float";

/// Canonical list of *instance* method names dispatched by [`call`].
/// Single source of truth for `has_method` and the drift-guard test.
/// `fromhex` is classified as a classmethod by [`CLASS_ATTRS`].
/// Note: `real` and `imag` are read-only properties intercepted in `get_attr`;
/// `conjugate` is a zero-arg method and lives here.
pub const METHODS: &[&str] = &[
    "conjugate",
    "is_integer",
    "as_integer_ratio",
    "hex",
    "__getnewargs__",
];

pub const CLASS_ATTRS: crate::primitive_class_attrs::PrimitiveClassAttrs =
    crate::primitive_class_attrs::PrimitiveClassAttrs::new(TYPE_NAME, METHODS)
        .with_native_class_methods(&["fromhex", "__getformat__"])
        .with_flags(crate::primitive_class_attrs::PrimitiveClassFlags::NONE.with_new());

pub fn has_method(method: &str) -> bool {
    METHODS.contains(&method)
}

/// Dispatch a float instance method.
///
/// `receiver` is already extracted as `f64`; `args` are the remaining
/// positional arguments (after the receiver).
pub fn call(method: &str, receiver: f64, args: &[Value]) -> Result<Value> {
    match method {
        "conjugate" => {
            if !args.is_empty() {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "float.conjugate() takes no arguments ({} given)",
                        args.len()
                    ),
                ));
            }
            // float.conjugate() returns self (float has no imaginary part),
            // so `n.conjugate() is n` holds in CPython.  Rebuild from the raw
            // bits rather than via `Value::float`: the latter mints a fresh
            // object identity for a NaN, which would break that (#2911).  The
            // receiver f64 was decoded from the Value's bits, so its payload
            // still carries the original identity.
            Ok(Value::float_from_bits(receiver.to_bits()))
        }
        "is_integer" => {
            if !args.is_empty() {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "float.is_integer() takes no arguments ({} given)",
                        args.len()
                    ),
                ));
            }
            // NaN and Inf are not integers; all finite floats with zero
            // fractional part are integers.
            Ok(Value::bool_(
                receiver.is_finite() && receiver.fract() == 0.0,
            ))
        }

        "as_integer_ratio" => {
            if !args.is_empty() {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "float.as_integer_ratio() takes no arguments ({} given)",
                        args.len()
                    ),
                ));
            }
            if receiver.is_infinite() {
                return Err(PyError::named(
                    "OverflowError",
                    "cannot convert Infinity to integer ratio".to_string(),
                ));
            }
            if receiver.is_nan() {
                return Err(PyError::named(
                    "ValueError",
                    "cannot convert NaN to integer ratio".to_string(),
                ));
            }
            let (numerator, denominator) = float_as_integer_ratio(receiver);
            Ok(Value::tuple(vec![numerator, denominator]))
        }

        "hex" => {
            if !args.is_empty() {
                return Err(PyError::named(
                    "TypeError",
                    format!("float.hex() takes no arguments ({} given)", args.len()),
                ));
            }
            Ok(Value::string(float_to_hex(receiver)))
        }

        "__getnewargs__" => {
            if !args.is_empty() {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "float.__getnewargs__() takes no arguments ({} given)",
                        args.len()
                    ),
                ));
            }
            // __getnewargs__ returns a 1-tuple containing the float itself.
            Ok(Value::tuple(vec![Value::float(receiver)]))
        }

        _ => Err(PyError::attribute_error(
            format!("'float' object has no attribute '{method}'"),
            Some(method.to_string()),
            Some(Value::float(receiver)),
        )),
    }
}

/// Parse a hex float string (CPython's `float.fromhex` semantics).
///
/// Mirrors `float_fromhex` in CPython 3.12.3 `Objects/floatobject.c`:
/// optional leading/trailing ASCII whitespace, an optional sign, then either
/// `inf`/`infinity`/`nan` (case-insensitive) or a hexadecimal mantissa with
/// an optional `0x`/`0X` prefix, an optional `.` fraction and an optional
/// `p`/`P` binary exponent.  The mantissa is rounded to nearest-even, with
/// correct handling of subnormals.  Malformed input raises `ValueError`;
/// values too large for a double raise `OverflowError`.
pub fn fromhex(s: &str) -> Result<f64> {
    let bad = || PyError::named("ValueError", "invalid hexadecimal floating-point string");
    let is_space = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);

    let mut b = s.as_bytes();
    while let [first, rest @ ..] = b {
        if is_space(*first) {
            b = rest;
        } else {
            break;
        }
    }
    while let [rest @ .., last] = b {
        if is_space(*last) {
            b = rest;
        } else {
            break;
        }
    }

    // Optional sign.
    let (neg, b) = match b {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, b),
    };

    // `inf`, `infinity` and `nan`, case-insensitively.
    if b.eq_ignore_ascii_case(b"inf") || b.eq_ignore_ascii_case(b"infinity") {
        return Ok(if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    if b.eq_ignore_ascii_case(b"nan") {
        return Ok(if neg { -f64::NAN } else { f64::NAN });
    }

    // Optional `0x` / `0X` prefix.
    let b = match b {
        [b'0', b'x' | b'X', rest @ ..] => rest,
        _ => b,
    };

    // Mantissa digits: `[hex*][.hex*]` with at least one digit overall.
    let mut mant: Vec<u8> = Vec::new();
    let mut frac_digits: i64 = 0;
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_hexdigit() {
        mant.push(b[i]);
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_hexdigit() {
            mant.push(b[i]);
            frac_digits += 1;
            i += 1;
        }
    }
    if mant.is_empty() {
        return Err(bad());
    }

    // Optional binary exponent; the digits saturate like `strtol`.
    let mut exp: i64 = 0;
    if i < b.len() && matches!(b[i], b'p' | b'P') {
        i += 1;
        let exp_neg = match b.get(i) {
            Some(b'-') => {
                i += 1;
                true
            }
            Some(b'+') => {
                i += 1;
                false
            }
            _ => false,
        };
        if !b.get(i).is_some_and(u8::is_ascii_digit) {
            return Err(bad());
        }
        while i < b.len() && b[i].is_ascii_digit() {
            exp = (exp * 10 + i64::from(b[i] - b'0')).min(1 << 40);
            i += 1;
        }
        if exp_neg {
            exp = -exp;
        }
    }
    if i != b.len() {
        return Err(bad());
    }

    let sign = |f: f64| if neg { -f } else { f };
    let mantissa = PyBigInt::parse_bytes(&mant, 16).ok_or_else(bad)?;
    if PyZero::is_zero(&mantissa) {
        return Ok(sign(0.0));
    }

    // value = mantissa * 2^e, with `top` the exponent of its leading bit.
    let e = exp - 4 * frac_digits;
    let nbits = mantissa.bits() as i64;
    let top = e + nbits - 1;
    let overflow = || {
        PyError::named(
            "OverflowError",
            "hexadecimal value too large to represent as a float",
        )
    };
    if top > 1023 {
        return Err(overflow());
    }
    if top < -1076 {
        return Ok(sign(0.0));
    }

    // Round to a multiple of 2^q: 53 significant bits for normals, fewer for
    // subnormals (q is clamped at the smallest subnormal exponent, -1074).
    let q = (top - 52).max(-1074);
    let rounded: u64 = if q > e {
        let shift = (q - e) as u64;
        let kept = &mantissa >> shift;
        let rem = &mantissa & ((PyBigInt::from(1u8) << shift) - PyBigInt::from(1u8));
        let half = PyBigInt::from(1u8) << (shift - 1);
        let odd = (&kept & PyBigInt::from(1u8)) != PyBigInt::from(0u8);
        let up = rem > half || (rem == half && odd);
        let kept = kept.to_u64().unwrap_or(0);
        kept + u64::from(up)
    } else {
        (&mantissa << ((e - q) as u64)).to_u64().unwrap_or(0)
    };

    // `rounded` is at most 2^53, so it converts exactly; 2^q is exactly
    // representable for q in [-1074, 971], and the product is exact (or
    // rounds up to infinity, which is the overflow case).
    let scale = if q >= -1022 {
        f64::from_bits(((q + 1023) as u64) << 52)
    } else {
        f64::from_bits(1u64 << (q + 1074))
    };
    let f = rounded as f64 * scale;
    if f.is_infinite() {
        return Err(overflow());
    }
    Ok(sign(f))
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Exact rational representation of a finite `f64`.
///
/// Returns `(numerator, denominator)` as [`Value`]s (either `Int` or `BigInt`)
/// such that `receiver == numerator / denominator` exactly and
/// `gcd(numerator, denominator) == 1`.  Panics on NaN/Inf — callers must
/// check first.
fn float_as_integer_ratio(f: f64) -> (Value, Value) {
    debug_assert!(f.is_finite(), "as_integer_ratio called on non-finite float");

    if f == 0.0 {
        return (Value::int(0), Value::int(1));
    }

    // IEEE 754 double decomposition:
    //   bits[62:52] — biased exponent (0 = denormal/zero)
    //   bits[51:0]  — mantissa fraction
    let bits = f.to_bits();
    let sign_neg = bits >> 63 != 0;
    let exp_raw = ((bits >> 52) & 0x7ff) as i32;
    let frac_bits = bits & 0x000f_ffff_ffff_ffff;

    let (mantissa_u64, bin_exp): (u64, i32) = if exp_raw == 0 {
        // Subnormal: no implicit leading bit.  Value = frac_bits * 2^(-1074).
        (frac_bits, -1074)
    } else {
        // Normal: implicit leading 1.  Value = (frac_bits | 2^52) * 2^(exp_raw - 1075).
        (frac_bits | 0x0010_0000_0000_0000, exp_raw - 1075)
    };

    // Remove trailing zero bits to reduce
    let trailing = mantissa_u64.trailing_zeros();
    let mantissa = mantissa_u64 >> trailing;
    let exp = bin_exp + trailing as i32;

    // mantissa is at most 53 bits — fits in i64
    let num_i64 = mantissa as i64;
    let num_i64 = if sign_neg { -num_i64 } else { num_i64 };

    if exp >= 0 {
        // denominator = 1, numerator = mantissa * 2^exp
        // exp can be at most ~971 (for the largest finite float),
        // so we need BigInt for the numerator.
        let num_big = PyBigInt::from(num_i64) << exp as usize;
        let num_val = bigint_to_value(num_big);
        (num_val, Value::int(1))
    } else {
        // denominator = 2^(-exp), numerator = mantissa (possibly negative)
        // (-exp) can be up to 1074 — must be BigInt.
        let denom_big = PyBigInt::from(1u64) << (-exp) as usize;
        let denom_val = bigint_to_value(denom_big);
        // numerator always fits in i64 (mantissa ≤ 53 bits)
        (Value::int(num_i64), denom_val)
    }
}

/// Produce a `Value::int` when the `BigInt` fits in i64, otherwise `Value::bigint`.
fn bigint_to_value(n: PyBigInt) -> Value {
    match n.to_i64() {
        Some(i) => Value::int(i),
        None => Value::bigint(n),
    }
}

/// Format a finite `f64` as CPython's `float.hex()` output.
///
/// Output format: `[-]0x<1>.<13-hex-digit-mantissa>p[+-]<decimal-exp>`
/// Special cases: `inf`, `-inf`, `nan` (CPython returns these without `0x`).
/// `-0.0` → `'-0x0.0p+0'` (CPython uses shortest form for zero).
fn float_to_hex(f: f64) -> String {
    if f.is_nan() {
        return "nan".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 {
            "inf".to_string()
        } else {
            "-inf".to_string()
        };
    }
    if f == 0.0 {
        let sign = if f.is_sign_negative() { "-" } else { "" };
        return format!("{sign}0x0.0p+0");
    }

    let bits = f.to_bits();
    let sign = if bits >> 63 != 0 { "-" } else { "" };
    let exp_raw = ((bits >> 52) & 0x7ff) as i32;
    let mantissa = bits & 0x000f_ffff_ffff_ffff;

    if exp_raw == 0 {
        // Subnormal: value = stored_mantissa * 2^(-1074)
        // Format: 0x0.<13-hex-digits>p-1022
        // The stored 52-bit mantissa is displayed directly as 13 hex digits.
        let hex_mant = format!("{:013x}", mantissa);
        format!("{sign}0x0.{hex_mant}p-1022")
    } else {
        // Normal: implicit leading 1
        let exponent = exp_raw - 1023;
        let hex_mant = format!("{:013x}", mantissa);
        let exp_sign = if exponent >= 0 { "+" } else { "" };
        format!("{sign}0x1.{hex_mant}p{exp_sign}{exponent}")
    }
}
