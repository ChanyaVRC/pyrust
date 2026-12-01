//! Low-level tar header encoding/decoding helpers (`stn`, `nts`, `nti`, `itn`,
//! `calc_chksums`, `copyfileobj`, `_safe_print`) matching CPython 3.12.3
//! `Lib/tarfile.py`.

use num_bigint::BigInt;
use num_traits::{Num, Signed, ToPrimitive, Zero};

use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::support::{
    BLOCKSIZE, DEFAULT_FORMAT, GNU_FORMAT, bytes_vec, call, call_kw, decode_bytes, encode_str,
    getattr_opt, int_i64, is_int, method, raise_class, raise_mod_exc_msg, str_text, to_py_int,
    value_error,
};

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_STN: Sig = sig("stn", &["s", "length", "encoding", "errors"], 0);
const SIG_NTS: Sig = sig("nts", &["s", "encoding", "errors"], 0);
const SIG_NTI: Sig = sig("nti", &["s"], 0);
const SIG_ITN: Sig = sig("itn", &["n", "digits", "format"], 2);
const SIG_CALC_CHKSUMS: Sig = sig("calc_chksums", &["buf"], 0);
const SIG_COPYFILEOBJ: Sig = sig(
    "copyfileobj",
    &["src", "dst", "length", "exception", "bufsize"],
    3,
);
const SIG_SAFE_PRINT: Sig = sig("_safe_print", &["s"], 0);

/// Round up `count` to the next `BLOCKSIZE` (512-byte) boundary.
pub(super) fn block_round_up(count: i64) -> i64 {
    if count <= 0 {
        return 0;
    }
    let bs = BLOCKSIZE as i64;
    let blocks = count / bs;
    let rem = count % bs;
    if rem != 0 {
        (blocks + 1) * bs
    } else {
        blocks * bs
    }
}

/// Convert a Python `int`/`BigInt`/`bool` value to `BigInt`.
pub(super) fn value_to_bigint(interp: &mut Interpreter, val: &Value) -> Result<BigInt> {
    let iv = to_py_int(interp, val)?;
    let backing;
    let iv = match iv.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => &iv,
        _ => {
            backing = crate::interpreter::builtin_data_backing(&iv).unwrap_or_else(|| iv.clone());
            &backing
        }
    };
    match iv.kind() {
        ValueKind::Int(n) => Ok(BigInt::from(n)),
        ValueKind::Bool(b) => Ok(BigInt::from(i64::from(b))),
        ValueKind::BigInt(n) => Ok(n.clone()),
        _ => Err(value_error("expected integer")),
    }
}

/// Convert `BigInt` back to `Value::int` (if it fits in `i64`) or `Value::bigint`.
pub(super) fn bigint_to_value(n: BigInt) -> Value {
    if let Some(i) = n.to_i64() {
        Value::int(i)
    } else {
        Value::bigint(n)
    }
}

/// Rust core of `stn(s, length, encoding, errors)`.
pub(super) fn stn_bytes(
    interp: &mut Interpreter,
    s: &Value,
    length: usize,
    encoding: &str,
    errors: &str,
) -> Result<Vec<u8>> {
    if s.is_none() {
        return Err(value_error("metadata cannot contain None"));
    }
    let encoded = encode_str(interp, s, encoding, errors)?;
    let mut out = Vec::with_capacity(length);
    if encoded.len() >= length {
        out.extend_from_slice(&encoded[..length]);
    } else {
        out.extend_from_slice(&encoded);
        out.resize(length, 0);
    }
    Ok(out)
}

/// Rust core of `nts(s, encoding, errors)`.
pub(super) fn nts_str(
    interp: &mut Interpreter,
    s: &[u8],
    encoding: &str,
    errors: &str,
) -> Result<String> {
    let slice = match s.iter().position(|&b| b == 0) {
        Some(pos) => &s[..pos],
        None => s,
    };
    decode_bytes(interp, slice, encoding, errors)
}

/// Rust core of `nti(s)`: parse octal or GNU base-256 number field.
pub(super) fn nti_val(interp: &mut Interpreter, s: &[u8]) -> Result<Value> {
    if s.is_empty() {
        return Err(raise_mod_exc_msg(
            interp,
            "InvalidHeaderError",
            "invalid header",
        ));
    }
    if s[0] == 0o200 || s[0] == 0o377 {
        let mut n = BigInt::zero();
        for &byte in &s[1..] {
            n <<= 8usize;
            n += BigInt::from(byte);
        }
        if s[0] == 0o377 {
            let pow = BigInt::from(1u8) << (8 * (s.len() - 1));
            n = -(pow - n);
        }
        return Ok(bigint_to_value(n));
    }
    let slice = match s.iter().position(|&b| b == 0) {
        Some(pos) => &s[..pos],
        None => s,
    };
    let text = match std::str::from_utf8(slice) {
        Ok(t) if t.is_ascii() => t.trim(),
        _ => {
            return Err(raise_mod_exc_msg(
                interp,
                "InvalidHeaderError",
                "invalid header",
            ));
        }
    };
    if text.is_empty() {
        return Ok(Value::int(0));
    }
    match BigInt::from_str_radix(text, 8) {
        Ok(n) => Ok(bigint_to_value(n)),
        Err(_) => Err(raise_mod_exc_msg(
            interp,
            "InvalidHeaderError",
            "invalid header",
        )),
    }
}

/// Rust core of `itn(n, digits=8, format=DEFAULT_FORMAT)`.
pub(super) fn itn_bytes(
    interp: &mut Interpreter,
    n_val: &Value,
    digits: usize,
    format: i64,
) -> Result<Vec<u8>> {
    if digits == 0 {
        return Err(value_error("overflow in number field"));
    }
    let n = value_to_bigint(interp, n_val)?;
    let max_oct = BigInt::from(1u8) << (3 * (digits - 1));
    if !n.is_negative() && n < max_oct {
        let width = digits - 1;
        let oct = format!("{n:0width$o}");
        let mut out = oct.into_bytes();
        out.push(0);
        return Ok(out);
    }
    let max_gnu = BigInt::from(1u8) << (8 * (digits - 1));
    let min_gnu = -&max_gnu;
    if format == GNU_FORMAT && n >= min_gnu && n < max_gnu {
        let mut out = vec![0u8; digits];
        let mut work = if !n.is_negative() {
            out[0] = 0o200;
            n
        } else {
            out[0] = 0o377;
            (BigInt::from(1u8) << (8 * digits)) + n
        };
        let mask = BigInt::from(0xffu16);
        for idx in (1..digits).rev() {
            let byte = (&work & &mask).to_u8().unwrap_or(0);
            out[idx] = byte;
            work >>= 8usize;
        }
        return Ok(out);
    }
    Err(value_error("overflow in number field"))
}

/// Rust core of `calc_chksums(buf)`.
pub(super) fn calc_chksums_pair(buf: &[u8]) -> Result<(i64, i64)> {
    if buf.len() < BLOCKSIZE {
        return Err(value_error(
            "unpack_from requires a buffer of at least 512 bytes",
        ));
    }
    let mut unsigned_sum: i64 = 256;
    let mut signed_sum: i64 = 256;
    for &b in &buf[0..148] {
        unsigned_sum += i64::from(b);
        signed_sum += i64::from(b as i8);
    }
    for &b in &buf[156..BLOCKSIZE] {
        unsigned_sum += i64::from(b);
        signed_sum += i64::from(b as i8);
    }
    Ok((unsigned_sum, signed_sum))
}

/// Rust core of `copyfileobj(src, dst, length=None, exception=OSError, bufsize=None)`.
pub(super) fn copyfileobj_impl(
    interp: &mut Interpreter,
    src: &Value,
    dst: &Value,
    length: Option<i64>,
    exception_cls: &Value,
    bufsize: Option<i64>,
) -> Result<()> {
    let bsize = match bufsize {
        Some(n) if n > 0 => n,
        _ => 16 * 1024,
    };
    if let Some(0) = length {
        return Ok(());
    }
    if length.is_none() {
        let shutil = interp.load_module("shutil")?;
        method(
            interp,
            &shutil,
            "copyfileobj",
            &[src.clone(), dst.clone(), Value::int(bsize)],
        )?;
        return Ok(());
    }
    let length = length.unwrap();
    if length < 0 {
        return Ok(());
    }
    let blocks = length / bsize;
    let remainder = length % bsize;
    let read_fn = interp.get_attr(src, "read")?;
    let write_fn = interp.get_attr(dst, "write")?;

    for _ in 0..blocks {
        let chunk = call(interp, read_fn.clone(), &[Value::int(bsize)])?;
        let data = bytes_vec(interp, &chunk)?;
        if (data.len() as i64) < bsize {
            return Err(raise_class(
                interp,
                exception_cls.clone(),
                &[Value::string("unexpected end of data")],
            ));
        }
        call(interp, write_fn.clone(), &[chunk])?;
    }
    if remainder != 0 {
        let chunk = call(interp, read_fn, &[Value::int(remainder)])?;
        let data = bytes_vec(interp, &chunk)?;
        if (data.len() as i64) < remainder {
            return Err(raise_class(
                interp,
                exception_cls.clone(),
                &[Value::string("unexpected end of data")],
            ));
        }
        call(interp, write_fn, &[chunk])?;
    }
    Ok(())
}

/// Pad a byte slice with NUL bytes to the next `BLOCKSIZE` boundary.
pub(super) fn pad_to_blocksize(mut data: Vec<u8>) -> Vec<u8> {
    let rem = data.len() % BLOCKSIZE;
    if rem > 0 {
        data.resize(data.len() + (BLOCKSIZE - rem), 0);
    }
    data
}

/// `_safe_print(s)`: print `s` with `end=' '`, escaping characters unencodable
/// in `sys.stdout.encoding`.
pub(super) fn safe_print_str(interp: &mut Interpreter, s: &str) -> Result<()> {
    let sys = interp.load_module("sys")?;
    let stdout = interp.get_attr(&sys, "stdout")?;
    let enc = getattr_opt(interp, &stdout, "encoding")?.and_then(|v| str_text(&v));
    let printable = if let Some(encoding) = enc {
        let encoded = encode_str(interp, &Value::string(s), &encoding, "backslashreplace")?;
        decode_bytes(interp, &encoded, &encoding, "strict")?
    } else {
        s.to_string()
    };
    call_kw(
        interp,
        Value::builtin_function("print"),
        &[Value::string(printable)],
        &[("end", Value::string(" "))],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Python entry points exposed on the `tarfile` module
// ---------------------------------------------------------------------------

pub(super) fn stn_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STN, args)?;
    let s = b.take_or_none(0);
    let length_val = b.take_or_none(1);
    let encoding_val = b.take_or_none(2);
    let errors_val = b.take_or_none(3);
    let length = int_i64(&length_val)
        .filter(|&n| n >= 0 && is_int(&length_val))
        .ok_or_else(|| value_error("length must be a non-negative integer"))?
        as usize;
    let encoding = str_text(&encoding_val).ok_or_else(|| value_error("encoding must be str"))?;
    let errors = str_text(&errors_val).ok_or_else(|| value_error("errors must be str"))?;
    Ok(Value::bytes(stn_bytes(
        interp, &s, length, &encoding, &errors,
    )?))
}

pub(super) fn nts_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NTS, args)?;
    let s = b.take_or_none(0);
    let encoding_val = b.take_or_none(1);
    let errors_val = b.take_or_none(2);
    let raw = bytes_vec(interp, &s)?;
    let encoding = str_text(&encoding_val).ok_or_else(|| value_error("encoding must be str"))?;
    let errors = str_text(&errors_val).ok_or_else(|| value_error("errors must be str"))?;
    Ok(Value::string(nts_str(interp, &raw, &encoding, &errors)?))
}

pub(super) fn nti_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NTI, args)?;
    let s = b.take_or_none(0);
    let raw = bytes_vec(interp, &s)?;
    nti_val(interp, &raw)
}

pub(super) fn itn_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ITN, args)?;
    let n = b.take_or_none(0);
    let digits_val = b.take_or(1, || Value::int(8));
    let format_val = b.take_or(2, || Value::int(DEFAULT_FORMAT));
    let digits = int_i64(&digits_val).unwrap_or(8).max(0) as usize;
    let format = int_i64(&format_val).unwrap_or(DEFAULT_FORMAT);
    Ok(Value::bytes(itn_bytes(interp, &n, digits, format)?))
}

pub(super) fn calc_chksums_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_CALC_CHKSUMS, args)?;
    let buf = b.take_or_none(0);
    let raw = bytes_vec(interp, &buf)?;
    let (u, s) = calc_chksums_pair(&raw)?;
    Ok(Value::tuple(vec![Value::int(u), Value::int(s)]))
}

pub(super) fn copyfileobj_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_COPYFILEOBJ, args)?;
    let src = b.take_or_none(0);
    let dst = b.take_or_none(1);
    let length_val = b.take_or_none(2);
    let exc_val = b.take_or(3, || {
        crate::interpreter::lookup_exc_class("OSError")
            .map(Value::py_class)
            .unwrap_or_else(Value::none)
    });
    let bufsize_val = b.take_or_none(4);

    let length = if length_val.is_none() {
        None
    } else {
        Some(int_i64(&length_val).ok_or_else(|| value_error("length must be int or None"))?)
    };
    let bufsize = if bufsize_val.is_none() {
        None
    } else {
        Some(int_i64(&bufsize_val).ok_or_else(|| value_error("bufsize must be int or None"))?)
    };
    copyfileobj_impl(interp, &src, &dst, length, &exc_val, bufsize)?;
    Ok(Value::none())
}

pub(super) fn safe_print_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_SAFE_PRINT, args)?;
    let s_val = b.take_or_none(0);
    let s = str_text(&s_val).ok_or_else(|| value_error("_safe_print requires str"))?;
    safe_print_str(interp, &s)?;
    Ok(Value::none())
}
