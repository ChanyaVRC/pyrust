// `_pylong` module — native Rust implementation of CPython 3.12.3's
// `Lib/_pylong.py` asymptotic big-integer conversion and division helpers
// (issue #3974).
//
// Exposes `int_to_decimal`, `int_to_decimal_string`, `int_from_string`,
// `str_to_int`, `int_divmod`, `_str_to_int_inner`, `_int2digits`,
// `_digits2int`, `_div2n1n`, `_div3n2n`, `_divmod_pos`, `_DIV_LIMIT`, plus
// the `re` and `decimal` module bindings present on CPython's `_pylong`.

use std::cell::RefCell;
use std::rc::Rc;

use num_bigint::{BigInt, Sign};
use num_traits::{ToPrimitive, Zero};
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{
    ExpandedCallArg, Interpreter, coerce_subclass_backing, value_type_name_str,
};
use crate::value::{PyModule, Value, ValueKind};

const PYLONG_DOC: &str = "Python implementations of some algorithms for use by longobject.c.\n\
The goal is to provide asymptotically faster algorithms that can be\n\
used for operations on integers with many digits.  In those cases, the\n\
performance overhead of the Python implementation is not significant\n\
since the asymptotic behavior is what dominates runtime. Functions\n\
provided by this module should be considered private and not part of any\n\
public API.";

#[inline]
fn positional(value: Value) -> ExpandedCallArg {
    ExpandedCallArg { name: None, value }
}

fn is_python_space(c: char) -> bool {
    if c.is_ascii() {
        matches!(
            c,
            ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1f'
        )
    } else {
        pyrust_builtins::string::is_python_space_cp(c as u32)
    }
}

fn extract_bigint(value: &Value) -> Option<BigInt> {
    let direct = |v: &Value| match v.kind() {
        ValueKind::Int(n) => Some(BigInt::from(n)),
        ValueKind::BigInt(b) => Some(b.clone()),
        ValueKind::Bool(b) => Some(BigInt::from(u8::from(b))),
        _ => None,
    };
    if let Some(n) = direct(value) {
        return Some(n);
    }
    if matches!(value.kind(), ValueKind::PyInstance(_)) {
        return direct(&coerce_subclass_backing(value, &[])?);
    }
    None
}

fn extract_str(value: &Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        return Some(s.to_string());
    }
    if matches!(value.kind(), ValueKind::PyInstance(_)) {
        let backing = coerce_subclass_backing(value, &[])?;
        return backing.as_str().map(str::to_string);
    }
    None
}

fn is_bytes_like(value: &Value) -> bool {
    let direct = |v: &Value| match v.kind() {
        ValueKind::Bytes(_) => true,
        ValueKind::BuiltinObject { ops, .. } => {
            ops.canonical_class_tag() == Some(pyrust_core::CanonicalClassTag::Bytearray)
                || ops.type_name() == "memoryview"
        }
        _ => false,
    };
    if direct(value) {
        return true;
    }
    if matches!(value.kind(), ValueKind::PyInstance(_))
        && let Some(backing) = coerce_subclass_backing(value, &[])
    {
        return direct(&backing);
    }
    false
}

fn expect_int_for_decimal(value: &Value) -> Result<BigInt> {
    if let Some(n) = extract_bigint(value) {
        return Ok(n);
    }
    let is_float = matches!(value.kind(), ValueKind::Float(_))
        || (matches!(value.kind(), ValueKind::PyInstance(_))
            && coerce_subclass_backing(value, &[])
                .is_some_and(|b| matches!(b.kind(), ValueKind::Float(_))));
    if is_float {
        return Err(PyError::named(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'bit_length'",
                value_type_name_str(value)
            ),
        ));
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "'<' not supported between instances of '{}' and 'int'",
            value_type_name_str(value)
        ),
    ))
}

fn expect_bigint(value: &Value, context: &str) -> Result<BigInt> {
    extract_bigint(value).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "{context}: expected 'int', got '{}'",
                value_type_name_str(value)
            ),
        )
    })
}

fn expect_shift_usize(value: &Value) -> Result<usize> {
    let n = expect_bigint(value, "shift")?;
    if n.sign() == Sign::Minus {
        return Err(PyError::named("ValueError", "negative shift count"));
    }
    n.to_usize()
        .ok_or_else(|| PyError::named("OverflowError", "shift count too large"))
}

fn py_divmod(a: &BigInt, b: &BigInt) -> Result<(BigInt, BigInt)> {
    if b.is_zero() {
        return Err(PyError::named("ZeroDivisionError", ""));
    }
    let q = a / b;
    let r = a % b;
    if !r.is_zero() && r.sign() != b.sign() {
        Ok((q - BigInt::from(1u8), r + b))
    } else {
        Ok((q, r))
    }
}

fn str_to_int_inner_impl(interp: &mut Interpreter, text: &str) -> Result<Value> {
    if !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && let Some(n) = BigInt::parse_bytes(text.as_bytes(), 10)
    {
        return Ok(pyrust_core::value_from_bigint(n));
    }
    // Delegate signs, leading whitespace, Unicode digits, and exact ValueError
    // formatting to built-in `int(s)`, matching CPython's base case `int(s[a:b])`.
    interp.call_function_expanded(
        Value::builtin_function("int"),
        &[positional(Value::string(text))],
    )
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    let decimal_mod = interp.load_module("decimal")?;
    let mut dst = module.borrow_mut();
    dst.insert_attr("re".to_string(), re_mod);
    dst.insert_attr("decimal".to_string(), decimal_mod);
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(PYLONG_DOC),
        "_DIV_LIMIT" => Value::int(4000),
    }

    /// Asymptotically fast conversion of an 'int' to Decimal.
    fn int_to_decimal(n: PyValueRef<'_>) -> Result<Value> {
        let big = expect_int_for_decimal(n.0)?;
        let decimal_mod = _interp.load_module("decimal")?;
        let decimal_cls = _interp.get_attr(&decimal_mod, "Decimal")?;
        // `Decimal(int)` converts exact integers via `Dec::from_bigint` without
        // rounding or mutating the active context precision.
        let int_val = pyrust_core::value_from_bigint(big);
        _interp.call_function_expanded(decimal_cls, &[positional(int_val)])
    }

    /// Asymptotically fast conversion of an 'int' to a decimal string.
    fn int_to_decimal_string(n: PyValueRef<'_>) -> Result<Value> {
        let _ = _interp;
        let big = expect_int_for_decimal(n.0)?;
        Ok(Value::string(big.to_str_radix(10)))
    }

    /// Asymptotically fast conversion of a 'str' to an 'int'.
    fn _str_to_int_inner(s: PyValueRef<'_>) -> Result<Value> {
        let Some(text) = extract_str(s.0) else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "_str_to_int_inner() argument must be str, not '{}'",
                    value_type_name_str(s.0)
                ),
            ));
        };
        str_to_int_inner_impl(_interp, &text)
    }

    /// Asymptotically fast version of PyLong_FromString(), conversion
    /// of a string of decimal digits into an 'int'.
    fn int_from_string(s: PyValueRef<'_>) -> Result<Value> {
        if let Some(text) = extract_str(s.0) {
            let trimmed = text.trim_end_matches(is_python_space);
            let cleaned: String = trimmed.chars().filter(|&c| c != '_').collect();
            return str_to_int_inner_impl(_interp, &cleaned);
        }
        // Match CPython's `s = s.rstrip().replace('_', '')` error behavior for
        // non-str values (AttributeError for int/None, TypeError for bytes).
        let rstrip = _interp.get_attr(s.0, "rstrip")?;
        let stripped = _interp.call_function_expanded(rstrip, &[])?;
        let replace = _interp.get_attr(&stripped, "replace")?;
        let replaced = _interp.call_function_expanded(
            replace,
            &[positional(Value::string("_")), positional(Value::string(""))],
        )?;
        let Some(text) = extract_str(&replaced) else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "int_from_string() expected str, got '{}'",
                    value_type_name_str(&replaced)
                ),
            ));
        };
        str_to_int_inner_impl(_interp, &text)
    }

    /// Asymptotically fast version of decimal string to 'int' conversion.
    fn str_to_int(s: PyValueRef<'_>) -> Result<Value> {
        let _ = _interp;
        let Some(text) = extract_str(s.0) else {
            if is_bytes_like(s.0) {
                return Err(PyError::named(
                    "TypeError",
                    "cannot use a string pattern on a bytes-like object",
                ));
            }
            return Err(PyError::named(
                "TypeError",
                format!(
                    "expected string or bytes-like object, got '{}'",
                    value_type_name_str(s.0)
                ),
            ));
        };
        // Equivalent to CPython's `re.match(r'\s*([+-]?)([0-9_]+)\s*', s)`.
        let rest = text.trim_start_matches(is_python_space);
        let (neg, rest) = if let Some(after) = rest.strip_prefix('-') {
            (true, after)
        } else if let Some(after) = rest.strip_prefix('+') {
            (false, after)
        } else {
            (false, rest)
        };
        let mut digit_end = 0usize;
        for (idx, b) in rest.bytes().enumerate() {
            if b.is_ascii_digit() || b == b'_' {
                digit_end = idx + 1;
            } else {
                break;
            }
        }
        if digit_end == 0 {
            return Err(PyError::named(
                "ValueError",
                "invalid literal for int() with base 10",
            ));
        }
        let digits: String = rest[..digit_end]
            .bytes()
            .filter(|&b| b != b'_')
            .map(char::from)
            .collect();
        if digits.is_empty() {
            return Err(PyError::named(
                "ValueError",
                "invalid literal for int() with base 10: ''",
            ));
        }
        let Some(mut v) = BigInt::parse_bytes(digits.as_bytes(), 10) else {
            return Err(PyError::named(
                "ValueError",
                "invalid literal for int() with base 10",
            ));
        };
        if neg {
            v = -v;
        }
        Ok(pyrust_core::value_from_bigint(v))
    }

    /// Divide a 2n-bit nonnegative integer a by an n-bit positive integer b.
    fn _div2n1n(a: PyValueRef<'_>, b: PyValueRef<'_>, _n: PyValueRef<'_>) -> Result<Value> {
        let _ = _interp;
        let a = expect_bigint(a.0, "_div2n1n")?;
        let b = expect_bigint(b.0, "_div2n1n")?;
        let (q, r) = py_divmod(&a, &b)?;
        Ok(Value::tuple(vec![
            pyrust_core::value_from_bigint(q),
            pyrust_core::value_from_bigint(r),
        ]))
    }

    /// Helper function for _div2n1n.
    fn _div3n2n(
        a12: PyValueRef<'_>,
        a3: PyValueRef<'_>,
        b: PyValueRef<'_>,
        b1: PyValueRef<'_>,
        b2: PyValueRef<'_>,
        n: PyValueRef<'_>,
    ) -> Result<Value> {
        let _ = _interp;
        let a12 = expect_bigint(a12.0, "_div3n2n")?;
        let a3 = expect_bigint(a3.0, "_div3n2n")?;
        let b = expect_bigint(b.0, "_div3n2n")?;
        let b1 = expect_bigint(b1.0, "_div3n2n")?;
        let b2 = expect_bigint(b2.0, "_div3n2n")?;
        let shift = expect_shift_usize(n.0)?;
        let (mut q, mut r) = if (&a12 >> shift) == b1 {
            let q = (BigInt::from(1u8) << shift) - BigInt::from(1u8);
            let r = &a12 - (&b1 << shift) + &b1;
            (q, r)
        } else {
            py_divmod(&a12, &b1)?
        };
        r = ((r << shift) | a3) - (&q * &b2);
        while r.sign() == Sign::Minus {
            q -= BigInt::from(1u8);
            r += &b;
        }
        Ok(Value::tuple(vec![
            pyrust_core::value_from_bigint(q),
            pyrust_core::value_from_bigint(r),
        ]))
    }

    /// Decompose non-negative int a into base 2**n (little-endian list).
    fn _int2digits(a: PyValueRef<'_>, n: PyValueRef<'_>) -> Result<Value> {
        let _ = _interp;
        let a = expect_bigint(a.0, "_int2digits")?;
        let shift = expect_shift_usize(n.0)?;
        if shift == 0 {
            return Err(PyError::named(
                "ZeroDivisionError",
                "integer division or modulo by zero",
            ));
        }
        if a.is_zero() {
            return Ok(Value::list(Vec::new()));
        }
        let mask = (BigInt::from(1u8) << shift) - BigInt::from(1u8);
        let mut cur = a;
        let mut digits = Vec::new();
        while !cur.is_zero() {
            let d = &cur & &mask;
            digits.push(pyrust_core::value_from_bigint(d));
            cur >>= shift;
        }
        Ok(Value::list(digits))
    }

    /// Combine little-endian base-2**n digits into an int.
    fn _digits2int(digits: PyValueRef<'_>, n: PyValueRef<'_>) -> Result<Value> {
        let shift = expect_shift_usize(n.0)?;
        let items = _interp.collect_iterable(digits.0)?;
        if items.is_empty() {
            return Ok(Value::int(0));
        }
        let mut acc = BigInt::zero();
        for item in items.into_iter().rev() {
            let d = expect_bigint(&item, "_digits2int")?;
            acc = (acc << shift) + d;
        }
        Ok(pyrust_core::value_from_bigint(acc))
    }

    /// Divide a non-negative integer a by a positive integer b.
    fn _divmod_pos(a: PyValueRef<'_>, b: PyValueRef<'_>) -> Result<Value> {
        let _ = _interp;
        let a = expect_bigint(a.0, "_divmod_pos")?;
        let b = expect_bigint(b.0, "_divmod_pos")?;
        let (q, r) = py_divmod(&a, &b)?;
        Ok(Value::tuple(vec![
            pyrust_core::value_from_bigint(q),
            pyrust_core::value_from_bigint(r),
        ]))
    }

    /// Asymptotically fast replacement for divmod, for 'int'.
    fn int_divmod(a: PyValueRef<'_>, b: PyValueRef<'_>) -> Result<Value> {
        let _ = _interp;
        let a = expect_bigint(a.0, "int_divmod")?;
        let b = expect_bigint(b.0, "int_divmod")?;
        let (q, r) = py_divmod(&a, &b)?;
        Ok(Value::tuple(vec![
            pyrust_core::value_from_bigint(q),
            pyrust_core::value_from_bigint(r),
        ]))
    }
}
