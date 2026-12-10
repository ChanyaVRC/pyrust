//! Built-in codec error handlers and the per-interpreter error handler
//! registry (`register_error`, `lookup_error`).

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyIndex};
use crate::interpreter::{Interpreter, builtin_data_backing, value_type_name_str};
use crate::value::{Value, ValueKind};
use pyrust_core::{cesu8_codepoints, cesu8_encode_codepoint};

use super::support::{
    as_pair, call_pos, codepoints_to_string, escape_codepoint, extract_bytes_like,
    extract_exc_span, extract_str, is_big_endian_host, is_callable, isinstance_exc,
    lookup_error_exc, normalize_encoding, type_error, with_state, with_state_mut,
};

fn bad_handler_exc_type(val: &Value) -> PyError {
    type_error(format!(
        "don't know how to handle {} in error callback",
        value_type_name_str(val)
    ))
}

fn extract_exc_str_codepoints(interp: &mut Interpreter, exc: &Value) -> Result<Vec<u32>> {
    let obj = interp.get_attr(exc, "object")?;
    let s = extract_str(&obj)
        .ok_or_else(|| type_error(format!("expected str, not '{}'", value_type_name_str(&obj))))?;
    Ok(cesu8_codepoints(&s).collect())
}

pub(super) fn strict_errors_impl(interp: &mut Interpreter, exc: Value) -> Result<Value> {
    if isinstance_exc(interp, &exc, "BaseException")? {
        return Err(PyError::raised(exc));
    }
    Err(type_error("codec must pass exception instance"))
}

pub(super) fn ignore_errors_impl(interp: &mut Interpreter, exc: Value) -> Result<Value> {
    let ok = isinstance_exc(interp, &exc, "UnicodeEncodeError")?
        || isinstance_exc(interp, &exc, "UnicodeDecodeError")?
        || isinstance_exc(interp, &exc, "UnicodeTranslateError")?;
    if !ok {
        return Err(bad_handler_exc_type(&exc));
    }
    let end = interp.get_attr(&exc, "end")?;
    Ok(Value::tuple(vec![Value::string(""), end]))
}

pub(super) fn replace_errors_impl(interp: &mut Interpreter, exc: Value) -> Result<Value> {
    if isinstance_exc(interp, &exc, "UnicodeEncodeError")? {
        let (start, end) = extract_exc_span(interp, &exc)?;
        let count = end.saturating_sub(start);
        return Ok(Value::tuple(vec![
            Value::string("?".repeat(count)),
            Value::int(end as i64),
        ]));
    }
    if isinstance_exc(interp, &exc, "UnicodeDecodeError")? {
        let end = interp.get_attr(&exc, "end")?;
        return Ok(Value::tuple(vec![Value::string("\u{FFFD}"), end]));
    }
    if isinstance_exc(interp, &exc, "UnicodeTranslateError")? {
        let (start, end) = extract_exc_span(interp, &exc)?;
        let count = end.saturating_sub(start);
        return Ok(Value::tuple(vec![
            Value::string("\u{FFFD}".repeat(count)),
            Value::int(end as i64),
        ]));
    }
    Err(bad_handler_exc_type(&exc))
}

pub(super) fn xmlcharrefreplace_errors_impl(interp: &mut Interpreter, exc: Value) -> Result<Value> {
    if !isinstance_exc(interp, &exc, "UnicodeEncodeError")? {
        return Err(bad_handler_exc_type(&exc));
    }
    let (start, end) = extract_exc_span(interp, &exc)?;
    let cps = extract_exc_str_codepoints(interp, &exc)?;
    let s = start.min(cps.len());
    let e = end.min(cps.len());
    let mut out = String::new();
    for &cp in &cps[s..e] {
        use std::fmt::Write as _;
        let _ = write!(out, "&#{cp};");
    }
    Ok(Value::tuple(vec![
        Value::string(out),
        Value::int(end as i64),
    ]))
}

pub(super) fn backslashreplace_errors_impl(interp: &mut Interpreter, exc: Value) -> Result<Value> {
    if isinstance_exc(interp, &exc, "UnicodeDecodeError")? {
        let obj = interp.get_attr(&exc, "object")?;
        let raw = extract_bytes_like(interp, &obj)?;
        let (start, end) = extract_exc_span(interp, &exc)?;
        let s = start.min(raw.len());
        let e = end.min(raw.len());
        let mut out = String::with_capacity((e.saturating_sub(s)) * 4);
        for &b in &raw[s..e] {
            use std::fmt::Write as _;
            let _ = write!(out, "\\x{b:02x}");
        }
        return Ok(Value::tuple(vec![
            Value::string(out),
            Value::int(end as i64),
        ]));
    }
    if isinstance_exc(interp, &exc, "UnicodeEncodeError")?
        || isinstance_exc(interp, &exc, "UnicodeTranslateError")?
    {
        let (start, end) = extract_exc_span(interp, &exc)?;
        let cps = extract_exc_str_codepoints(interp, &exc)?;
        let s = start.min(cps.len());
        let e = end.min(cps.len());
        let mut out = String::new();
        for &cp in &cps[s..e] {
            out.push_str(&escape_codepoint(cp));
        }
        return Ok(Value::tuple(vec![
            Value::string(out),
            Value::int(end as i64),
        ]));
    }
    Err(bad_handler_exc_type(&exc))
}

pub(super) fn namereplace_errors_impl(interp: &mut Interpreter, exc: Value) -> Result<Value> {
    if !isinstance_exc(interp, &exc, "UnicodeEncodeError")? {
        return Err(bad_handler_exc_type(&exc));
    }
    let (start, end) = extract_exc_span(interp, &exc)?;
    let cps = extract_exc_str_codepoints(interp, &exc)?;
    let s = start.min(cps.len());
    let e = end.min(cps.len());
    let mut out = String::new();
    for &cp in &cps[s..e] {
        if let Some(name) = crate::builtin_modules::unicodedata::unicode15_name(cp) {
            out.push_str("\\N{");
            out.push_str(&name);
            out.push('}');
        } else {
            out.push_str(&escape_codepoint(cp));
        }
    }
    Ok(Value::tuple(vec![
        Value::string(out),
        Value::int(end as i64),
    ]))
}

pub(super) fn surrogateescape_errors_impl(interp: &mut Interpreter, exc: Value) -> Result<Value> {
    if isinstance_exc(interp, &exc, "UnicodeEncodeError")? {
        let (start, end) = extract_exc_span(interp, &exc)?;
        let cps = extract_exc_str_codepoints(interp, &exc)?;
        let s = start.min(cps.len());
        let e = end.min(cps.len());
        let mut out = Vec::with_capacity(e.saturating_sub(s));
        for &cp in &cps[s..e] {
            if (0xDC80..=0xDCFF).contains(&cp) {
                out.push((cp - 0xDC00) as u8);
            } else {
                return Err(PyError::raised(exc));
            }
        }
        return Ok(Value::tuple(vec![
            Value::bytes(out),
            Value::int(end as i64),
        ]));
    }
    if isinstance_exc(interp, &exc, "UnicodeDecodeError")? {
        let obj = interp.get_attr(&exc, "object")?;
        let raw = extract_bytes_like(interp, &obj)?;
        let (start, end) = extract_exc_span(interp, &exc)?;
        let mut out = Vec::new();
        let limit = end.min(start.saturating_add(4)).min(raw.len());
        let mut consumed = 0usize;
        for &b in &raw[start.min(raw.len())..limit] {
            if b < 0x80 {
                break;
            }
            out.push(0xDC00u32 + u32::from(b));
            consumed += 1;
        }
        if consumed == 0 {
            return Err(PyError::raised(exc));
        }
        return Ok(Value::tuple(vec![
            Value::string(codepoints_to_string(&out)),
            Value::int((start + consumed) as i64),
        ]));
    }
    Err(bad_handler_exc_type(&exc))
}

pub(super) fn surrogatepass_errors_impl(interp: &mut Interpreter, exc: Value) -> Result<Value> {
    if isinstance_exc(interp, &exc, "UnicodeEncodeError")? {
        let enc_val = interp.get_attr(&exc, "encoding")?;
        let enc_raw = extract_str(&enc_val).unwrap_or_default();
        let enc = normalize_encoding(&enc_raw);
        let is_cp_utf8 = cfg!(windows) && enc_raw == "CP_UTF8";
        let (start, end) = extract_exc_span(interp, &exc)?;
        let cps = extract_exc_str_codepoints(interp, &exc)?;
        let s = start.min(cps.len());
        let e = end.min(cps.len());
        let mut out = Vec::new();
        let host_be = is_big_endian_host();
        for &cp in &cps[s..e] {
            if !(0xD800..=0xDFFF).contains(&cp) {
                return Err(PyError::raised(exc));
            }
            match enc.as_str() {
                "utf_8" | "utf8" | "u8" | "utf" | "utf_8_sig" => {
                    out.extend_from_slice(cesu8_encode_codepoint(cp).as_bytes());
                }
                _ if is_cp_utf8 => {
                    out.extend_from_slice(cesu8_encode_codepoint(cp).as_bytes());
                }
                "utf_16_le" | "utf16le" => {
                    out.push((cp & 0xFF) as u8);
                    out.push(((cp >> 8) & 0xFF) as u8);
                }
                "utf_16_be" | "utf16be" => {
                    out.push(((cp >> 8) & 0xFF) as u8);
                    out.push((cp & 0xFF) as u8);
                }
                "utf_16" | "utf16" => {
                    if host_be {
                        out.push(((cp >> 8) & 0xFF) as u8);
                        out.push((cp & 0xFF) as u8);
                    } else {
                        out.push((cp & 0xFF) as u8);
                        out.push(((cp >> 8) & 0xFF) as u8);
                    }
                }
                "utf_32_le" | "utf32le" => {
                    out.extend_from_slice(&cp.to_le_bytes());
                }
                "utf_32_be" | "utf32be" => {
                    out.extend_from_slice(&cp.to_be_bytes());
                }
                "utf_32" | "utf32" => {
                    if host_be {
                        out.extend_from_slice(&cp.to_be_bytes());
                    } else {
                        out.extend_from_slice(&cp.to_le_bytes());
                    }
                }
                _ => return Err(PyError::raised(exc)),
            }
        }
        return Ok(Value::tuple(vec![
            Value::bytes(out),
            Value::int(end as i64),
        ]));
    }
    if isinstance_exc(interp, &exc, "UnicodeDecodeError")? {
        let enc_val = interp.get_attr(&exc, "encoding")?;
        let enc_raw = extract_str(&enc_val).unwrap_or_default();
        let enc = normalize_encoding(&enc_raw);
        let is_cp_utf8 = cfg!(windows) && enc_raw == "CP_UTF8";
        let obj = interp.get_attr(&exc, "object")?;
        let raw = extract_bytes_like(interp, &obj)?;
        let (start, _) = extract_exc_span(interp, &exc)?;
        let host_be = is_big_endian_host();
        match enc.as_str() {
            "utf_8" | "utf8" | "u8" | "utf" | "utf_8_sig" => {
                if start + 3 <= raw.len() && raw[start] == 0xED {
                    let b1 = raw[start + 1];
                    let b2 = raw[start + 2];
                    if (0xA0..=0xBF).contains(&b1) && (0x80..=0xBF).contains(&b2) {
                        let cp = ((0xEDu32 & 0x0F) << 12)
                            | ((u32::from(b1) & 0x3F) << 6)
                            | (u32::from(b2) & 0x3F);
                        return Ok(Value::tuple(vec![
                            Value::string(codepoints_to_string(&[cp])),
                            Value::int((start + 3) as i64),
                        ]));
                    }
                }
            }
            _ if is_cp_utf8 => {
                if start + 3 <= raw.len() && raw[start] == 0xED {
                    let b1 = raw[start + 1];
                    let b2 = raw[start + 2];
                    if (0xA0..=0xBF).contains(&b1) && (0x80..=0xBF).contains(&b2) {
                        let cp = ((0xEDu32 & 0x0F) << 12)
                            | ((u32::from(b1) & 0x3F) << 6)
                            | (u32::from(b2) & 0x3F);
                        return Ok(Value::tuple(vec![
                            Value::string(codepoints_to_string(&[cp])),
                            Value::int((start + 3) as i64),
                        ]));
                    }
                }
            }
            "utf_16_le" | "utf16le" => {
                if start + 2 <= raw.len() {
                    let u = u32::from(raw[start]) | (u32::from(raw[start + 1]) << 8);
                    if (0xD800..=0xDFFF).contains(&u) {
                        return Ok(Value::tuple(vec![
                            Value::string(codepoints_to_string(&[u])),
                            Value::int((start + 2) as i64),
                        ]));
                    }
                }
            }
            "utf_16_be" | "utf16be" => {
                if start + 2 <= raw.len() {
                    let u = (u32::from(raw[start]) << 8) | u32::from(raw[start + 1]);
                    if (0xD800..=0xDFFF).contains(&u) {
                        return Ok(Value::tuple(vec![
                            Value::string(codepoints_to_string(&[u])),
                            Value::int((start + 2) as i64),
                        ]));
                    }
                }
            }
            "utf_16" | "utf16" => {
                if start + 2 <= raw.len() {
                    let u = if host_be {
                        (u32::from(raw[start]) << 8) | u32::from(raw[start + 1])
                    } else {
                        u32::from(raw[start]) | (u32::from(raw[start + 1]) << 8)
                    };
                    if (0xD800..=0xDFFF).contains(&u) {
                        return Ok(Value::tuple(vec![
                            Value::string(codepoints_to_string(&[u])),
                            Value::int((start + 2) as i64),
                        ]));
                    }
                }
            }
            "utf_32_le" | "utf32le" => {
                if start + 4 <= raw.len() {
                    let u = u32::from_le_bytes([
                        raw[start],
                        raw[start + 1],
                        raw[start + 2],
                        raw[start + 3],
                    ]);
                    if (0xD800..=0xDFFF).contains(&u) {
                        return Ok(Value::tuple(vec![
                            Value::string(codepoints_to_string(&[u])),
                            Value::int((start + 4) as i64),
                        ]));
                    }
                }
            }
            "utf_32_be" | "utf32be" => {
                if start + 4 <= raw.len() {
                    let u = u32::from_be_bytes([
                        raw[start],
                        raw[start + 1],
                        raw[start + 2],
                        raw[start + 3],
                    ]);
                    if (0xD800..=0xDFFF).contains(&u) {
                        return Ok(Value::tuple(vec![
                            Value::string(codepoints_to_string(&[u])),
                            Value::int((start + 4) as i64),
                        ]));
                    }
                }
            }
            "utf_32" | "utf32" if start + 4 <= raw.len() => {
                let bytes = [raw[start], raw[start + 1], raw[start + 2], raw[start + 3]];
                let u = if host_be {
                    u32::from_be_bytes(bytes)
                } else {
                    u32::from_le_bytes(bytes)
                };
                if (0xD800..=0xDFFF).contains(&u) {
                    return Ok(Value::tuple(vec![
                        Value::string(codepoints_to_string(&[u])),
                        Value::int((start + 4) as i64),
                    ]));
                }
            }
            _ => {}
        }
        return Err(PyError::raised(exc));
    }
    Err(bad_handler_exc_type(&exc))
}

pub(super) fn register_error_impl(
    interp: &mut Interpreter,
    name: Value,
    handler: Value,
) -> Result<Value> {
    let name_str = extract_str(&name).ok_or_else(|| {
        type_error(format!(
            "register_error() argument 1 must be str, not {}",
            value_type_name_str(&name)
        ))
    })?;
    if !is_callable(interp, &handler)? {
        return Err(type_error("handler must be callable"));
    }
    with_state_mut(|st| {
        st.error_registry.insert(name_str, handler);
    });
    Ok(Value::none())
}

pub(super) fn lookup_error_by_name(name: &str) -> Result<Value> {
    with_state(|st| st.error_registry.get(name).cloned())
        .ok_or_else(|| lookup_error_exc(format!("unknown error handler name '{name}'")))
}

pub(super) fn lookup_error_impl(name: Value) -> Result<Value> {
    let name_str = extract_str(&name).ok_or_else(|| {
        type_error(format!(
            "lookup_error() argument must be str, not {}",
            value_type_name_str(&name)
        ))
    })?;
    lookup_error_by_name(&name_str)
}

/// Extract an exact `bytes` or `bytes`-subclass buffer (not `bytearray`).
fn extract_exact_bytes(val: &Value) -> Option<Vec<u8>> {
    if let ValueKind::Bytes(rc) = val.kind() {
        return Some(rc.as_ref().clone());
    }
    if let Some(backing) = builtin_data_backing(val)
        && let ValueKind::Bytes(rc) = backing.kind()
    {
        return Some(rc.as_ref().clone());
    }
    None
}

/// Convert a codec error handler's returned position via `__index__` /
/// `PyNumber_AsSsize_t`, applying negative-index adjustment and bounds checks
/// matching CPython 3.12.3.
fn parse_handler_pos(interp: &mut Interpreter, pos_val: &Value, obj_len: usize) -> Result<usize> {
    let idx = PyIndex::try_from_value_with_interp(interp, pos_val, "codecs", "position")?;
    let Some(raw_pos) = idx.as_isize() else {
        return Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t",
        ));
    };
    let len_i128 = obj_len as i128;
    let mut new_pos = raw_pos as i128;
    if new_pos < 0 {
        new_pos += len_i128;
    }
    if new_pos < 0 || new_pos > len_i128 {
        return Err(PyError::named(
            "IndexError",
            format!("position {new_pos} from error handler out of bounds"),
        ));
    }
    Ok(new_pos as usize)
}

/// Invoke an encoding error handler and validate its `(str/bytes, int)` return
/// value.
pub(super) fn invoke_encode_error(
    interp: &mut Interpreter,
    errors: &str,
    exc: Value,
    obj_len: usize,
    encode_str_fn: impl FnOnce(&mut Interpreter, &str) -> Result<Vec<u8>>,
) -> Result<(Vec<u8>, usize)> {
    invoke_encode_error_aligned(interp, errors, exc, obj_len, 1, encode_str_fn)
}

/// Invoke an encoding error handler, enforcing that a raw `bytes` replacement
/// has a length divisible by `bytes_align` (2 for UTF-16, 4 for UTF-32;
/// unaligned raw bytes re-raise the original exception, matching CPython).
pub(super) fn invoke_encode_error_aligned(
    interp: &mut Interpreter,
    errors: &str,
    exc: Value,
    obj_len: usize,
    bytes_align: usize,
    encode_str_fn: impl FnOnce(&mut Interpreter, &str) -> Result<Vec<u8>>,
) -> Result<(Vec<u8>, usize)> {
    let exc_orig = exc.clone();
    let handler = lookup_error_by_name(errors)?;
    let res = call_pos(interp, handler, &[exc])?;
    let Some((rep, pos_val)) = as_pair(&res) else {
        return Err(type_error(
            "encoding error handler must return (str/bytes, int) tuple",
        ));
    };
    let pos = parse_handler_pos(interp, &pos_val, obj_len)?;
    if let Some(raw) = extract_exact_bytes(&rep) {
        if bytes_align > 1 && !raw.len().is_multiple_of(bytes_align) {
            return Err(PyError::raised(exc_orig));
        }
        return Ok((raw, pos));
    }
    if let Some(s) = extract_str(&rep) {
        let encoded = encode_str_fn(interp, &s)?;
        return Ok((encoded, pos));
    }
    Err(type_error(
        "encoding error handler must return (str/bytes, int) tuple",
    ))
}

/// Invoke a decoding error handler and validate its `(str, int)` return value.
pub(super) fn invoke_decode_error(
    interp: &mut Interpreter,
    errors: &str,
    exc: Value,
    obj_len: usize,
) -> Result<(String, usize)> {
    let handler = lookup_error_by_name(errors)?;
    let res = call_pos(interp, handler, &[exc])?;
    let Some((rep, pos_val)) = as_pair(&res) else {
        return Err(type_error(
            "decoding error handler must return (str, int) tuple",
        ));
    };
    let Some(rep_str) = extract_str(&rep) else {
        return Err(type_error(
            "decoding error handler must return (str, int) tuple",
        ));
    };
    let pos = parse_handler_pos(interp, &pos_val, obj_len)?;
    Ok((rep_str, pos))
}
