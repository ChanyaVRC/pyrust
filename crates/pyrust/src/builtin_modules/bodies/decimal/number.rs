//! The value of one `Decimal`: sign, coefficient digits and exponent, as in
//! the General Decimal Arithmetic model, plus the conversions that need no
//! context (parsing, `str()`, exact `float` / `int` conversion, hashing,
//! ordering).

use num_bigint::BigInt;
use num_traits::{One, Zero};

use super::bigint;

/// CPython's numeric hash modulus (`sys.hash_info.modulus`).
const HASH_MODULUS: u64 = (1 << 61) - 1;
/// `sys.hash_info.inf`.
const HASH_INF: i64 = 314_159;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Finite,
    Inf,
    NaN,
    SNaN,
}

/// A decimal number.  For a finite number the value is
/// `(-1)**sign * int * 10**exp`, with `int` a string of ASCII digits without
/// redundant leading zeros.  A NaN keeps its diagnostic payload in `int`
/// (possibly empty); an infinity has `int == "0"`.  `exp` is unused (zero)
/// for the special values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Dec {
    pub(super) sign: bool,
    pub(super) int: String,
    pub(super) exp: i64,
    pub(super) kind: Kind,
}

impl Dec {
    pub(super) fn finite(sign: bool, int: impl Into<String>, exp: i64) -> Dec {
        Dec {
            sign,
            int: int.into(),
            exp,
            kind: Kind::Finite,
        }
    }

    pub(super) fn inf(sign: bool) -> Dec {
        Dec {
            sign,
            int: "0".to_string(),
            exp: 0,
            kind: Kind::Inf,
        }
    }

    /// The quiet NaN without payload that an invalid operation returns.
    pub(super) fn nan() -> Dec {
        Dec {
            sign: false,
            int: String::new(),
            exp: 0,
            kind: Kind::NaN,
        }
    }

    pub(super) fn zero() -> Dec {
        Dec::finite(false, "0", 0)
    }

    pub(super) fn one() -> Dec {
        Dec::finite(false, "1", 0)
    }

    pub(super) fn from_i64(n: i64) -> Dec {
        Dec::finite(n < 0, n.unsigned_abs().to_string(), 0)
    }

    pub(super) fn from_bigint(n: &BigInt) -> Dec {
        Dec::finite(
            n.sign() == num_bigint::Sign::Minus,
            bigint::abs_digits(n),
            0,
        )
    }

    pub(super) fn is_special(&self) -> bool {
        self.kind != Kind::Finite
    }

    pub(super) fn is_finite(&self) -> bool {
        self.kind == Kind::Finite
    }

    pub(super) fn is_nan(&self) -> bool {
        matches!(self.kind, Kind::NaN | Kind::SNaN)
    }

    pub(super) fn is_qnan(&self) -> bool {
        self.kind == Kind::NaN
    }

    pub(super) fn is_snan(&self) -> bool {
        self.kind == Kind::SNaN
    }

    pub(super) fn is_inf(&self) -> bool {
        self.kind == Kind::Inf
    }

    /// `_isinfinity()`: `1` for `+Infinity`, `-1` for `-Infinity`, else `0`.
    pub(super) fn infinity_sign(&self) -> i32 {
        match (self.kind, self.sign) {
            (Kind::Inf, false) => 1,
            (Kind::Inf, true) => -1,
            _ => 0,
        }
    }

    /// A finite zero.
    pub(super) fn is_zero(&self) -> bool {
        self.kind == Kind::Finite && self.int == "0"
    }

    /// `bool(self)`: true for special values and non-zero numbers.
    pub(super) fn is_nonzero(&self) -> bool {
        !self.is_zero()
    }

    pub(super) fn len(&self) -> i64 {
        self.int.len() as i64
    }

    /// The exponent of the most significant digit (`0` for special values).
    pub(super) fn adjusted(&self) -> i64 {
        if self.is_special() {
            return 0;
        }
        self.exp + self.len() - 1
    }

    /// The coefficient as an integer.
    pub(super) fn coeff(&self) -> BigInt {
        bigint::parse(&self.int)
    }

    pub(super) fn copy_abs(&self) -> Dec {
        self.with_sign(false)
    }

    pub(super) fn copy_negate(&self) -> Dec {
        self.with_sign(!self.sign)
    }

    pub(super) fn with_sign(&self, sign: bool) -> Dec {
        Dec {
            sign,
            ..self.clone()
        }
    }

    /// `_isinteger()`.
    pub(super) fn is_integer(&self) -> bool {
        if self.is_special() {
            return false;
        }
        if self.exp >= 0 {
            return true;
        }
        let keep = self.len() + self.exp;
        let start = keep.max(0) as usize;
        self.int.as_bytes()[start..].iter().all(|&b| b == b'0')
    }

    /// `_iseven()` (for an integral value).
    pub(super) fn is_even(&self) -> bool {
        if !self.is_nonzero() || self.exp > 0 {
            return true;
        }
        let index = self.len() - 1 + self.exp;
        if index < 0 {
            return true;
        }
        matches!(
            self.int.as_bytes()[index as usize],
            b'0' | b'2' | b'4' | b'6' | b'8'
        )
    }

    /// `_cmp`: `-1`, `0` or `1` for two non-NaN numbers.
    pub(super) fn cmp(&self, other: &Dec) -> i32 {
        if self.is_special() || other.is_special() {
            let a = self.infinity_sign();
            let b = other.infinity_sign();
            return (a > b) as i32 - (a < b) as i32;
        }
        let sign_of = |negative: bool| if negative { -1 } else { 1 };
        if !self.is_nonzero() {
            if !other.is_nonzero() {
                return 0;
            }
            return -sign_of(other.sign);
        }
        if !other.is_nonzero() {
            return sign_of(self.sign);
        }
        if other.sign && !self.sign {
            return 1;
        }
        if self.sign && !other.sign {
            return -1;
        }
        let self_adjusted = self.adjusted();
        let other_adjusted = other.adjusted();
        if self_adjusted == other_adjusted {
            // Equal adjusted exponents: compare the digit strings, padded
            // with zeros to a common exponent.
            let (a, b) = (self.int.as_bytes(), other.int.as_bytes());
            let width = a.len().max(b.len());
            let digit = |s: &[u8], i: usize| s.get(i).copied().unwrap_or(b'0');
            for i in 0..width {
                let (x, y) = (digit(a, i), digit(b, i));
                if x != y {
                    return if x < y {
                        -sign_of(self.sign)
                    } else {
                        sign_of(self.sign)
                    };
                }
            }
            0
        } else if self_adjusted > other_adjusted {
            sign_of(self.sign)
        } else {
            -sign_of(self.sign)
        }
    }

    /// `str(self)` (`eng` selects engineering notation).
    pub(super) fn to_string(&self, eng: bool, capitals: bool) -> String {
        let sign = if self.sign { "-" } else { "" };
        match self.kind {
            Kind::Inf => return format!("{sign}Infinity"),
            Kind::NaN => return format!("{sign}NaN{}", self.int),
            Kind::SNaN => return format!("{sign}sNaN{}", self.int),
            Kind::Finite => {}
        }
        let len = self.len();
        let leftdigits = self.exp + len;
        let dotplace = if self.exp <= 0 && leftdigits > -6 {
            leftdigits
        } else if !eng {
            1
        } else if self.int == "0" {
            (leftdigits + 1).rem_euclid(3) - 1
        } else {
            (leftdigits - 1).rem_euclid(3) + 1
        };
        let mut out = String::with_capacity(self.int.len() + 12);
        out.push_str(sign);
        if dotplace <= 0 {
            out.push_str("0.");
            out.extend(std::iter::repeat_n('0', (-dotplace) as usize));
            out.push_str(&self.int);
        } else if dotplace >= len {
            out.push_str(&self.int);
            out.extend(std::iter::repeat_n('0', (dotplace - len) as usize));
        } else {
            out.push_str(&self.int[..dotplace as usize]);
            out.push('.');
            out.push_str(&self.int[dotplace as usize..]);
        }
        if leftdigits != dotplace {
            out.push(if capitals { 'E' } else { 'e' });
            let e = leftdigits - dotplace;
            if e >= 0 {
                out.push('+');
            }
            out.push_str(&e.to_string());
        }
        out
    }

    /// `int(self)` for a finite number (truncation toward zero).
    pub(super) fn to_bigint(&self) -> BigInt {
        let magnitude = if self.exp >= 0 {
            self.coeff() * bigint::pow10(self.exp as u64)
        } else {
            let keep = self.len() + self.exp;
            if keep <= 0 {
                BigInt::zero()
            } else {
                bigint::parse(&self.int[..keep as usize])
            }
        };
        if self.sign { -magnitude } else { magnitude }
    }

    /// `float(self)` for anything but a signaling NaN.
    pub(super) fn to_f64(&self) -> f64 {
        match self.kind {
            Kind::NaN | Kind::SNaN => f64::NAN,
            Kind::Inf if self.sign => f64::NEG_INFINITY,
            Kind::Inf => f64::INFINITY,
            Kind::Finite => {
                // `float(str(self))`: the shortest exact text, correctly
                // rounded by the float parser.
                let text = format!(
                    "{}{}e{}",
                    if self.sign { "-" } else { "" },
                    self.int,
                    self.exp
                );
                text.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
    }

    /// `Decimal.from_float(f)`: the exact value of a binary float.
    pub(super) fn from_f64(f: f64) -> Dec {
        if f.is_nan() {
            return Dec::nan();
        }
        let sign = f.is_sign_negative();
        if f.is_infinite() {
            return Dec::inf(sign);
        }
        if f == 0.0 {
            return Dec::finite(sign, "0", 0);
        }
        let bits = f.to_bits();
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
        if exp >= 0 {
            let coeff = BigInt::from(mantissa) << exp as usize;
            return Dec::finite(sign, coeff.to_string(), 0);
        }
        let k = (-exp) as usize;
        let coeff = BigInt::from(mantissa) * num_traits::pow(BigInt::from(5u8), k);
        Dec::finite(sign, coeff.to_string(), exp)
    }

    /// `as_integer_ratio()` for a finite number: a fraction in lowest terms
    /// with a positive denominator.
    pub(super) fn as_integer_ratio(&self) -> (BigInt, BigInt) {
        if !self.is_nonzero() {
            return (BigInt::zero(), BigInt::one());
        }
        let mut n = self.coeff();
        let d = if self.exp >= 0 {
            n *= bigint::pow10(self.exp as u64);
            BigInt::one()
        } else {
            // Reduce n / 10**-exp by the powers of 5 and 2 they share.
            let mut d5 = -self.exp;
            let five = BigInt::from(5u8);
            while d5 > 0 && bigint::rem_small(&n, 5) == 0 {
                n /= &five;
                d5 -= 1;
            }
            let mut d2 = -self.exp;
            let shift2 = (n.trailing_zeros().unwrap_or(0) as i64).min(d2);
            if shift2 > 0 {
                n >>= shift2 as usize;
                d2 -= shift2;
            }
            num_traits::pow(five, d5 as usize) << d2 as usize
        };
        if self.sign {
            n = -n;
        }
        (n, d)
    }

    /// `hash(self)` for a finite number or an infinity: CPython's numeric
    /// hash, equal to the hash of the same value as `int`, `float` or
    /// `Fraction`.
    pub(super) fn numeric_hash(&self) -> i64 {
        if self.is_inf() {
            return if self.sign { -HASH_INF } else { HASH_INF };
        }
        let p = u128::from(HASH_MODULUS);
        let mod_pow = |mut base: u128, mut exp: u64| -> u128 {
            let mut acc = 1u128;
            base %= p;
            while exp > 0 {
                if exp & 1 == 1 {
                    acc = acc * base % p;
                }
                base = base * base % p;
                exp >>= 1;
            }
            acc
        };
        let exp_hash = if self.exp >= 0 {
            mod_pow(10, self.exp as u64)
        } else {
            // 10 ** -1 mod P, raised to -exp.
            let inverse = mod_pow(10, HASH_MODULUS - 2);
            mod_pow(inverse, self.exp.unsigned_abs())
        };
        let mut coeff = 0u128;
        for b in self.int.bytes() {
            coeff = (coeff * 10 + u128::from(b - b'0')) % p;
        }
        let hash = (coeff * exp_hash % p) as i64;
        let ans = if self.sign { -hash } else { hash };
        if ans == -1 { -2 } else { ans }
    }
}

/// Parse a numeric string: the grammar of libmpdec's `mpd_qset_string` /
/// `_pydecimal`'s `_parser`, on text whose surrounding whitespace and
/// underscores were already removed.  `None` is a syntax error.
pub(super) fn parse(text: &str) -> Option<Dec> {
    let bytes = text.as_bytes();
    let mut pos = 0;
    let mut sign = false;
    match bytes.first() {
        Some(b'-') => {
            sign = true;
            pos = 1;
        }
        Some(b'+') => pos = 1,
        _ => {}
    }
    let rest = &bytes[pos..];
    if rest.eq_ignore_ascii_case(b"inf") || rest.eq_ignore_ascii_case(b"infinity") {
        return Some(Dec::inf(sign));
    }
    // An (optionally signaling) NaN with diagnostic digits.
    let (signaling, nan_rest) = match rest.first() {
        Some(b's' | b'S') => (true, &rest[1..]),
        _ => (false, rest),
    };
    if nan_rest.len() >= 3 && nan_rest[..3].eq_ignore_ascii_case(b"nan") {
        let payload = &nan_rest[3..];
        if !payload.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let payload = std::str::from_utf8(payload).ok()?.trim_start_matches('0');
        return Some(Dec {
            sign,
            int: payload.to_string(),
            exp: 0,
            kind: if signaling { Kind::SNaN } else { Kind::NaN },
        });
    }
    // A number: digits with an optional point, then an optional exponent.
    let digits_end = |from: usize| {
        from + rest[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let int_end = digits_end(0);
    let mut frac: &[u8] = &[];
    let mut cursor = int_end;
    if rest.get(cursor) == Some(&b'.') {
        let frac_end = digits_end(cursor + 1);
        frac = &rest[cursor + 1..frac_end];
        cursor = frac_end;
    }
    if int_end == 0 && frac.is_empty() {
        return None;
    }
    let mut exp: i64 = 0;
    if matches!(rest.get(cursor), Some(b'e' | b'E')) {
        cursor += 1;
        let mut negative = false;
        match rest.get(cursor) {
            Some(b'-') => {
                negative = true;
                cursor += 1;
            }
            Some(b'+') => cursor += 1,
            _ => {}
        }
        let exp_end = digits_end(cursor);
        if exp_end == cursor {
            return None;
        }
        // Saturate: anything this large is rejected by the exactness check
        // of the caller anyway.
        const EXP_SATURATED: i64 = 4_000_000_000_000_000_000;
        let mut value: i64 = 0;
        for &b in &rest[cursor..exp_end] {
            value = value
                .saturating_mul(10)
                .saturating_add(i64::from(b - b'0'))
                .min(EXP_SATURATED);
        }
        exp = if negative { -value } else { value };
        cursor = exp_end;
    }
    if cursor != rest.len() {
        return None;
    }
    let mut int = String::with_capacity(int_end + frac.len());
    int.push_str(std::str::from_utf8(&rest[..int_end]).ok()?);
    int.push_str(std::str::from_utf8(frac).ok()?);
    let trimmed = int.trim_start_matches('0');
    let int = if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    };
    Some(Dec::finite(sign, int, exp - frac.len() as i64))
}
