//! Arbitrary-precision integer helpers with Python's `int` semantics (floor
//! division, floor shifts), shared by the decimal arithmetic.

use num_bigint::{BigInt, Sign};
use num_traits::{One, ToPrimitive, Zero};

/// `int(digits)` for a non-empty ASCII digit string.
pub(super) fn parse(digits: &str) -> BigInt {
    if digits.len() <= 18 {
        return BigInt::from(digits.parse::<u64>().unwrap_or(0));
    }
    BigInt::parse_bytes(digits.as_bytes(), 10).unwrap_or_default()
}

/// `10 ** n`.
pub(super) fn pow10(n: u64) -> BigInt {
    if n <= 18 {
        return BigInt::from(10u64.pow(n as u32));
    }
    num_traits::pow(BigInt::from(10u8), n as usize)
}

/// `len(str(abs(n)))`.
pub(super) fn ndigits(n: &BigInt) -> i64 {
    if let Some(small) = n.magnitude().to_u64() {
        return i64::from(small.checked_ilog10().map_or(1, |d| d + 1));
    }
    n.magnitude().to_string().len() as i64
}

/// `divmod(a, b)` with Python's floor semantics (`b` must be non-zero).
pub(super) fn divmod_floor(a: &BigInt, b: &BigInt) -> (BigInt, BigInt) {
    let q = a / b;
    let r = a - &q * b;
    if !r.is_zero() && (r.sign() == Sign::Minus) != (b.sign() == Sign::Minus) {
        (q - 1, r + b)
    } else {
        (q, r)
    }
}

/// `a // b`.
pub(super) fn div_floor(a: &BigInt, b: &BigInt) -> BigInt {
    divmod_floor(a, b).0
}

/// `n.bit_length()`.
pub(super) fn nbits(n: &BigInt) -> u64 {
    n.bits()
}

/// Whether `n` is odd.
pub(super) fn is_odd(n: &BigInt) -> bool {
    n.bit(0)
}

/// `n % small` for a small positive modulus.
pub(super) fn rem_small(n: &BigInt, small: u32) -> u32 {
    let (_, r) = divmod_floor(n, &BigInt::from(small));
    r.to_u32().unwrap_or(0)
}

/// Closest integer to `a / b`, `a` and `b` positive integers; rounds to even
/// in the case of a tie (`_div_nearest`; `a` may be negative, `b` is
/// positive).
pub(super) fn div_nearest(a: &BigInt, b: &BigInt) -> BigInt {
    let (q, r) = divmod_floor(a, b);
    let twice: BigInt = (r << 1usize) + u8::from(is_odd(&q));
    if twice > *b { q + 1 } else { q }
}

/// Closest integer to `x / 2**shift`; rounds to even on a tie
/// (`_rshift_nearest`).
pub(super) fn rshift_nearest(x: &BigInt, shift: u64) -> BigInt {
    let b = BigInt::one() << shift;
    let q: BigInt = x >> shift;
    let low = x - (&q << shift);
    let twice: BigInt = (low << 1usize) + u8::from(is_odd(&q));
    if twice > b { q + 1 } else { q }
}

/// Closest integer to the square root of the positive integer `n`; `a` is an
/// initial approximation (`_sqrt_nearest`).
pub(super) fn sqrt_nearest(n: &BigInt, a: &BigInt) -> BigInt {
    let mut a = a.clone();
    let mut b = BigInt::zero();
    let neg_n = -n;
    while a != b {
        // b, a = a, a--n//a>>1
        let next: BigInt = (&a - div_floor(&neg_n, &a)) >> 1usize;
        b = a;
        a = next;
    }
    a
}

/// `abs(n)` as a decimal digit string.
pub(super) fn abs_digits(n: &BigInt) -> String {
    if let Some(small) = n.magnitude().to_u64() {
        return small.to_string();
    }
    n.magnitude().to_string()
}
