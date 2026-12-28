//! Low-level codec functions (`_codecs` surface: UTF-8/16/32/7, ASCII,
//! Latin-1, CP1252, unicode_escape, raw_unicode_escape, escape, readbuffer,
//! charmap, and non-text transform codecs: rot_13, hex, base64, zlib, bz2,
//! quopri, uu).

use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, value_type_name_str};
use crate::value::{PyDict, PyKey, Value, ValueKind};
use pyrust_core::{cesu8_codepoints, cesu8_encode_codepoint};

use super::errors::{invoke_decode_error, invoke_encode_error, invoke_encode_error_aligned};
use super::support::{
    call_method, call_pos, call_with_kw, codepoints_to_string, extract_bytes_like, extract_int,
    extract_str, extract_str_or_bytes_like, is_big_endian_host, make_unicode_decode_error,
    make_unicode_encode_error, require_str, type_error, value_error,
};

pub(super) const BOM_UTF8_BYTES: &[u8] = b"\xef\xbb\xbf";
pub(super) const BOM_UTF16_LE_BYTES: &[u8] = b"\xff\xfe";
pub(super) const BOM_UTF16_BE_BYTES: &[u8] = b"\xfe\xff";
pub(super) const BOM_UTF32_LE_BYTES: &[u8] = b"\xff\xfe\x00\x00";
pub(super) const BOM_UTF32_BE_BYTES: &[u8] = b"\x00\x00\xfe\xff";

// ── ASCII ────────────────────────────────────────────────────────────────────

pub(super) fn ascii_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    let s = require_str(input, "ascii_encode")?;
    if s.is_ascii() {
        let len = s.len();
        return Ok(Value::tuple(vec![
            Value::bytes(s.into_bytes()),
            Value::int(len as i64),
        ]));
    }
    let cps: Vec<u32> = cesu8_codepoints(&s).collect();
    let n = cps.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let cp = cps[i];
        if cp < 0x80 {
            out.push(cp as u8);
            i += 1;
        } else {
            let mut j = i + 1;
            while j < n && cps[j] >= 0x80 {
                j += 1;
            }
            let exc = make_unicode_encode_error("ascii", &s, i, j, "ordinal not in range(128)")?;
            let exc_orig = exc.clone();
            let (rep, next_i) = invoke_encode_error(interp, errors, exc, n, |_, sub| {
                if sub.is_ascii() {
                    Ok(sub.as_bytes().to_vec())
                } else {
                    Err(PyError::raised(exc_orig))
                }
            })?;
            out.extend_from_slice(&rep);
            i = next_i;
        }
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

pub(super) fn ascii_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    if raw.is_ascii() {
        let s = String::from_utf8(raw).expect("ASCII is valid UTF-8");
        return Ok(Value::tuple(vec![Value::string(s), Value::int(n as i64)]));
    }
    let mut out = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        let b = raw[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
        } else {
            let exc =
                make_unicode_decode_error("ascii", &raw, i, i + 1, "ordinal not in range(128)")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
        }
    }
    Ok(Value::tuple(vec![Value::string(out), Value::int(n as i64)]))
}

// ── Latin-1 / ISO-8859-1 ─────────────────────────────────────────────────────

pub(super) fn latin_1_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    let s = require_str(input, "latin_1_encode")?;
    if s.is_ascii() {
        let len = s.len();
        return Ok(Value::tuple(vec![
            Value::bytes(s.into_bytes()),
            Value::int(len as i64),
        ]));
    }
    let cps: Vec<u32> = cesu8_codepoints(&s).collect();
    let n = cps.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let cp = cps[i];
        if cp < 0x100 {
            out.push(cp as u8);
            i += 1;
        } else {
            let mut j = i + 1;
            while j < n && cps[j] >= 0x100 {
                j += 1;
            }
            let exc = make_unicode_encode_error("latin-1", &s, i, j, "ordinal not in range(256)")?;
            let exc_orig = exc.clone();
            let (rep, next_i) = invoke_encode_error(interp, errors, exc, n, |_, sub| {
                let mut sub_out = Vec::with_capacity(sub.len());
                for sub_cp in cesu8_codepoints(sub) {
                    if sub_cp < 0x100 {
                        sub_out.push(sub_cp as u8);
                    } else {
                        return Err(PyError::raised(exc_orig));
                    }
                }
                Ok(sub_out)
            })?;
            out.extend_from_slice(&rep);
            i = next_i;
        }
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

pub(super) fn latin_1_decode_impl(interp: &mut Interpreter, input: &Value) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let s: String = raw.iter().map(|&b| b as char).collect();
    Ok(Value::tuple(vec![Value::string(s), Value::int(n as i64)]))
}

// ── UTF-8 ────────────────────────────────────────────────────────────────────

pub(super) fn utf_8_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    let s = require_str(input, "utf_8_encode")?;
    // Fast path: if no surrogate bytes exist (CESU-8 surrogates always start with 0xED),
    // the string is already valid UTF-8.
    let cps_check = !s.as_bytes().contains(&0xED);
    if cps_check {
        let char_len = s.chars().count();
        return Ok(Value::tuple(vec![
            Value::bytes(s.into_bytes()),
            Value::int(char_len as i64),
        ]));
    }
    let cps: Vec<u32> = cesu8_codepoints(&s).collect();
    let n = cps.len();
    let mut out = Vec::with_capacity(s.len());
    let mut buf = [0u8; 4];
    let mut i = 0;
    while i < n {
        let cp = cps[i];
        if let Some(ch) = char::from_u32(cp) {
            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            i += 1;
        } else {
            let mut j = i + 1;
            while j < n && (0xD800..=0xDFFF).contains(&cps[j]) {
                j += 1;
            }
            let exc = make_unicode_encode_error("utf-8", &s, i, j, "surrogates not allowed")?;
            let exc_orig = exc.clone();
            let (rep, next_i) = invoke_encode_error(interp, errors, exc, n, |_, sub| {
                if !sub.as_bytes().contains(&0xED) {
                    return Ok(sub.as_bytes().to_vec());
                }
                let mut sub_out = Vec::with_capacity(sub.len());
                let mut sub_buf = [0u8; 4];
                for sub_cp in cesu8_codepoints(sub) {
                    if let Some(ch) = char::from_u32(sub_cp) {
                        sub_out.extend_from_slice(ch.encode_utf8(&mut sub_buf).as_bytes());
                    } else {
                        return Err(PyError::raised(exc_orig));
                    }
                }
                Ok(sub_out)
            })?;
            out.extend_from_slice(&rep);
            i = next_i;
        }
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

pub(super) fn utf_8_decode_raw(
    interp: &mut Interpreter,
    raw: &[u8],
    errors: &str,
    final_flag: bool,
    codec_name: &str,
) -> Result<(String, usize)> {
    let n = raw.len();
    if n == 0 {
        return Ok((String::new(), 0));
    }
    if let Ok(s) = std::str::from_utf8(raw) {
        return Ok((s.to_owned(), n));
    }
    let mut out = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        let b0 = raw[i];
        if b0 < 0x80 {
            out.push(b0 as char);
            i += 1;
            continue;
        }
        if !(0xC2..=0xF4).contains(&b0) {
            let exc = make_unicode_decode_error(codec_name, raw, i, i + 1, "invalid start byte")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        if b0 < 0xE0 {
            if i + 1 >= n {
                if !final_flag {
                    break;
                }
                let exc =
                    make_unicode_decode_error(codec_name, raw, i, n, "unexpected end of data")?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
                continue;
            }
            let b1 = raw[i + 1];
            if !(0x80..=0xBF).contains(&b1) {
                let exc = make_unicode_decode_error(
                    codec_name,
                    raw,
                    i,
                    i + 1,
                    "invalid continuation byte",
                )?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
                continue;
            }
            let cp = ((u32::from(b0) & 0x1F) << 6) | (u32::from(b1) & 0x3F);
            out.push(char::from_u32(cp).expect("valid 2-byte UTF-8"));
            i += 2;
            continue;
        }
        if b0 < 0xF0 {
            if i + 1 >= n {
                if !final_flag {
                    break;
                }
                let exc =
                    make_unicode_decode_error(codec_name, raw, i, n, "unexpected end of data")?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
                continue;
            }
            let b1 = raw[i + 1];
            let lo1 = if b0 == 0xE0 { 0xA0 } else { 0x80 };
            let hi1 = if b0 == 0xED { 0x9F } else { 0xBF };
            if !(lo1..=hi1).contains(&b1) {
                let exc = make_unicode_decode_error(
                    codec_name,
                    raw,
                    i,
                    i + 1,
                    "invalid continuation byte",
                )?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
                continue;
            }
            if i + 2 >= n {
                if !final_flag {
                    break;
                }
                let exc =
                    make_unicode_decode_error(codec_name, raw, i, n, "unexpected end of data")?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
                continue;
            }
            let b2 = raw[i + 2];
            if !(0x80..=0xBF).contains(&b2) {
                let exc = make_unicode_decode_error(
                    codec_name,
                    raw,
                    i,
                    i + 2,
                    "invalid continuation byte",
                )?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
                continue;
            }
            let cp = ((u32::from(b0) & 0x0F) << 12)
                | ((u32::from(b1) & 0x3F) << 6)
                | (u32::from(b2) & 0x3F);
            out.push(char::from_u32(cp).expect("valid 3-byte UTF-8"));
            i += 3;
            continue;
        }
        // 4-byte sequence (0xF0..=0xF4)
        if i + 1 >= n {
            if !final_flag {
                break;
            }
            let exc = make_unicode_decode_error(codec_name, raw, i, n, "unexpected end of data")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        let b1 = raw[i + 1];
        let lo1 = if b0 == 0xF0 { 0x90 } else { 0x80 };
        let hi1 = if b0 == 0xF4 { 0x8F } else { 0xBF };
        if !(lo1..=hi1).contains(&b1) {
            let exc =
                make_unicode_decode_error(codec_name, raw, i, i + 1, "invalid continuation byte")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        if i + 2 >= n {
            if !final_flag {
                break;
            }
            let exc = make_unicode_decode_error(codec_name, raw, i, n, "unexpected end of data")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        let b2 = raw[i + 2];
        if !(0x80..=0xBF).contains(&b2) {
            let exc =
                make_unicode_decode_error(codec_name, raw, i, i + 2, "invalid continuation byte")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        if i + 3 >= n {
            if !final_flag {
                break;
            }
            let exc = make_unicode_decode_error(codec_name, raw, i, n, "unexpected end of data")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        let b3 = raw[i + 3];
        if !(0x80..=0xBF).contains(&b3) {
            let exc =
                make_unicode_decode_error(codec_name, raw, i, i + 3, "invalid continuation byte")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        let cp = ((u32::from(b0) & 0x07) << 18)
            | ((u32::from(b1) & 0x3F) << 12)
            | ((u32::from(b2) & 0x3F) << 6)
            | (u32::from(b3) & 0x3F);
        out.push(char::from_u32(cp).expect("valid 4-byte UTF-8"));
        i += 4;
    }
    Ok((out, i))
}

pub(super) fn utf_8_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    final_flag: bool,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let (text, consumed) = utf_8_decode_raw(interp, &raw, errors, final_flag, "utf-8")?;
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int(consumed as i64),
    ]))
}

pub(super) fn utf_8_sig_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    let res = utf_8_encode_impl(interp, input, errors)?;
    let Some(items) = res.as_tuple() else {
        unreachable!()
    };
    let ValueKind::Bytes(rc) = items[0].kind() else {
        unreachable!()
    };
    let mut out = Vec::with_capacity(BOM_UTF8_BYTES.len() + rc.len());
    out.extend_from_slice(BOM_UTF8_BYTES);
    out.extend_from_slice(rc.as_slice());
    Ok(Value::tuple(vec![Value::bytes(out), items[1].clone()]))
}

pub(super) fn utf_8_sig_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let (slice, prefix) = if raw.starts_with(BOM_UTF8_BYTES) {
        (&raw[3..], 3usize)
    } else {
        (raw.as_slice(), 0usize)
    };
    let (text, consumed) = utf_8_decode_raw(interp, slice, errors, true, "utf-8")?;
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int((consumed + prefix) as i64),
    ]))
}

// ── UTF-16 ───────────────────────────────────────────────────────────────────

fn encode_utf16_cp(cp: u32, big_endian: bool, out: &mut Vec<u8>) {
    if cp < 0x10000 {
        let u = cp as u16;
        let bytes = if big_endian {
            u.to_be_bytes()
        } else {
            u.to_le_bytes()
        };
        out.extend_from_slice(&bytes);
    } else {
        let v = cp - 0x10000;
        let hi = (0xD800 + (v >> 10)) as u16;
        let lo = (0xDC00 + (v & 0x3FF)) as u16;
        if big_endian {
            out.extend_from_slice(&hi.to_be_bytes());
            out.extend_from_slice(&lo.to_be_bytes());
        } else {
            out.extend_from_slice(&hi.to_le_bytes());
            out.extend_from_slice(&lo.to_le_bytes());
        }
    }
}

pub(super) fn utf_16_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    byteorder: i64,
    codec_name: &str,
    func_name: &str,
) -> Result<Value> {
    let s = require_str(input, func_name)?;
    let big_endian = byteorder > 0 || (byteorder == 0 && is_big_endian_host());
    let cps: Vec<u32> = cesu8_codepoints(&s).collect();
    let n = cps.len();
    let mut out = Vec::with_capacity(2 + n * 2);
    if byteorder == 0 {
        out.extend_from_slice(if big_endian {
            BOM_UTF16_BE_BYTES
        } else {
            BOM_UTF16_LE_BYTES
        });
    }
    let mut i = 0;
    while i < n {
        let cp = cps[i];
        if !(0xD800..=0xDFFF).contains(&cp) {
            encode_utf16_cp(cp, big_endian, &mut out);
            i += 1;
        } else {
            let mut j = i + 1;
            while j < n && (0xD800..=0xDFFF).contains(&cps[j]) {
                j += 1;
            }
            let exc = make_unicode_encode_error(codec_name, &s, i, j, "surrogates not allowed")?;
            let exc_orig = exc.clone();
            let (rep, next_i) =
                invoke_encode_error_aligned(interp, errors, exc, n, 2, |_, sub| {
                    let mut sub_out = Vec::new();
                    for sub_cp in cesu8_codepoints(sub) {
                        if (0xD800..=0xDFFF).contains(&sub_cp) {
                            return Err(PyError::raised(exc_orig));
                        }
                        encode_utf16_cp(sub_cp, big_endian, &mut sub_out);
                    }
                    Ok(sub_out)
                })?;
            out.extend_from_slice(&rep);
            i = next_i;
        }
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

pub(super) fn utf_16_ex_decode_raw(
    interp: &mut Interpreter,
    raw: &[u8],
    errors: &str,
    byteorder: i64,
    final_flag: bool,
) -> Result<(String, usize, i64)> {
    let n = raw.len();
    let mut i = 0usize;
    let mut bo = byteorder;
    if bo == 0 {
        if n < 2 {
            if !final_flag || n == 0 {
                return Ok((String::new(), 0, 0));
            }
            bo = if is_big_endian_host() { 1 } else { -1 };
        } else if raw[0] == 0xFF && raw[1] == 0xFE {
            bo = -1;
            i = 2;
        } else if raw[0] == 0xFE && raw[1] == 0xFF {
            bo = 1;
            i = 2;
        } else {
            bo = if is_big_endian_host() { 1 } else { -1 };
        }
    }
    let big_endian = bo > 0;
    let codec_name = if big_endian { "utf-16-be" } else { "utf-16-le" };
    let mut out = String::with_capacity(n / 2);
    while i < n {
        if i + 2 > n {
            if !final_flag {
                break;
            }
            let exc = make_unicode_decode_error(codec_name, raw, i, n, "truncated data")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        let u1 = if big_endian {
            u16::from_be_bytes([raw[i], raw[i + 1]])
        } else {
            u16::from_le_bytes([raw[i], raw[i + 1]])
        };
        if (0xD800..=0xDBFF).contains(&u1) {
            if i + 4 > n {
                if !final_flag {
                    break;
                }
                let exc =
                    make_unicode_decode_error(codec_name, raw, i, n, "unexpected end of data")?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
                continue;
            }
            let u2 = if big_endian {
                u16::from_be_bytes([raw[i + 2], raw[i + 3]])
            } else {
                u16::from_le_bytes([raw[i + 2], raw[i + 3]])
            };
            if (0xDC00..=0xDFFF).contains(&u2) {
                let cp = 0x10000 + ((u32::from(u1) - 0xD800) << 10) + (u32::from(u2) - 0xDC00);
                out.push(char::from_u32(cp).expect("valid surrogate pair"));
                i += 4;
            } else {
                let exc = make_unicode_decode_error(
                    codec_name,
                    raw,
                    i,
                    i + 2,
                    "illegal UTF-16 surrogate",
                )?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
            }
        } else if (0xDC00..=0xDFFF).contains(&u1) {
            let exc = make_unicode_decode_error(codec_name, raw, i, i + 2, "illegal encoding")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
        } else {
            out.push(char::from_u32(u32::from(u1)).expect("valid BMP scalar"));
            i += 2;
        }
    }
    Ok((out, i, bo))
}

pub(super) fn utf_16_ex_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    byteorder: i64,
    final_flag: bool,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let (text, consumed, bo) = utf_16_ex_decode_raw(interp, &raw, errors, byteorder, final_flag)?;
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int(consumed as i64),
        Value::int(bo),
    ]))
}

pub(super) fn utf_16_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    byteorder: i64,
    final_flag: bool,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let (text, consumed, _) = utf_16_ex_decode_raw(interp, &raw, errors, byteorder, final_flag)?;
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int(consumed as i64),
    ]))
}

// ── UTF-32 ───────────────────────────────────────────────────────────────────

pub(super) fn utf_32_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    byteorder: i64,
    codec_name: &str,
    func_name: &str,
) -> Result<Value> {
    let s = require_str(input, func_name)?;
    let big_endian = byteorder > 0 || (byteorder == 0 && is_big_endian_host());
    let cps: Vec<u32> = cesu8_codepoints(&s).collect();
    let n = cps.len();
    let mut out = Vec::with_capacity(4 + n * 4);
    if byteorder == 0 {
        out.extend_from_slice(if big_endian {
            BOM_UTF32_BE_BYTES
        } else {
            BOM_UTF32_LE_BYTES
        });
    }
    let mut i = 0;
    while i < n {
        let cp = cps[i];
        if !(0xD800..=0xDFFF).contains(&cp) {
            out.extend_from_slice(&if big_endian {
                cp.to_be_bytes()
            } else {
                cp.to_le_bytes()
            });
            i += 1;
        } else {
            let mut j = i + 1;
            while j < n && (0xD800..=0xDFFF).contains(&cps[j]) {
                j += 1;
            }
            let exc = make_unicode_encode_error(codec_name, &s, i, j, "surrogates not allowed")?;
            let exc_orig = exc.clone();
            let (rep, next_i) =
                invoke_encode_error_aligned(interp, errors, exc, n, 4, |_, sub| {
                    let mut sub_out = Vec::new();
                    for sub_cp in cesu8_codepoints(sub) {
                        if (0xD800..=0xDFFF).contains(&sub_cp) {
                            return Err(PyError::raised(exc_orig));
                        }
                        sub_out.extend_from_slice(&if big_endian {
                            sub_cp.to_be_bytes()
                        } else {
                            sub_cp.to_le_bytes()
                        });
                    }
                    Ok(sub_out)
                })?;
            out.extend_from_slice(&rep);
            i = next_i;
        }
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

pub(super) fn utf_32_ex_decode_raw(
    interp: &mut Interpreter,
    raw: &[u8],
    errors: &str,
    byteorder: i64,
    final_flag: bool,
) -> Result<(String, usize, i64)> {
    let n = raw.len();
    let mut i = 0usize;
    let mut bo = byteorder;
    if bo == 0 {
        if n < 4 {
            if !final_flag || n == 0 {
                return Ok((String::new(), 0, 0));
            }
            bo = if is_big_endian_host() { 1 } else { -1 };
        } else if raw.starts_with(BOM_UTF32_LE_BYTES) {
            bo = -1;
            i = 4;
        } else if raw.starts_with(BOM_UTF32_BE_BYTES) {
            bo = 1;
            i = 4;
        } else {
            bo = if is_big_endian_host() { 1 } else { -1 };
        }
    }
    let big_endian = bo > 0;
    let codec_name = if big_endian { "utf-32-be" } else { "utf-32-le" };
    let mut out = String::with_capacity(n / 4);
    while i < n {
        if i + 4 > n {
            if !final_flag {
                break;
            }
            let exc = make_unicode_decode_error(codec_name, raw, i, n, "truncated data")?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        let bytes = [raw[i], raw[i + 1], raw[i + 2], raw[i + 3]];
        let cp = if big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        };
        if cp > 0x10FFFF {
            let exc = make_unicode_decode_error(
                codec_name,
                raw,
                i,
                i + 4,
                "code point not in range(0x110000)",
            )?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
        } else if (0xD800..=0xDFFF).contains(&cp) {
            let exc = make_unicode_decode_error(
                codec_name,
                raw,
                i,
                i + 4,
                "code point in surrogate code point range(0xd800, 0xe000)",
            )?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
        } else {
            out.push(char::from_u32(cp).expect("valid Unicode scalar"));
            i += 4;
        }
    }
    Ok((out, i, bo))
}

pub(super) fn utf_32_ex_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    byteorder: i64,
    final_flag: bool,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let (text, consumed, bo) = utf_32_ex_decode_raw(interp, &raw, errors, byteorder, final_flag)?;
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int(consumed as i64),
        Value::int(bo),
    ]))
}

pub(super) fn utf_32_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    byteorder: i64,
    final_flag: bool,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let (text, consumed, _) = utf_32_ex_decode_raw(interp, &raw, errors, byteorder, final_flag)?;
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int(consumed as i64),
    ]))
}

// ── unicode_escape / raw_unicode_escape / utf_7 ──────────────────────────────

fn parse_hex_escape_digits(
    bytes: &[u8],
    start: usize,
    count: usize,
) -> std::result::Result<u32, usize> {
    let mut v: u32 = 0;
    for k in 0..count {
        match bytes.get(start + k).and_then(|b| (*b as char).to_digit(16)) {
            Some(d) => v = (v << 4) | d,
            None => return Err(k),
        }
    }
    Ok(v)
}

fn unicode_escape_decode_raw(interp: &mut Interpreter, raw: &[u8], errors: &str) -> Result<String> {
    let n = raw.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;
    while i < n {
        if raw[i] != b'\\' {
            pyrust_core::push_codepoint(&mut out, u32::from(raw[i]));
            i += 1;
            continue;
        }
        let esc_start = i;
        let Some(&c) = raw.get(i + 1) else {
            let exc = make_unicode_decode_error(
                "unicodeescape",
                raw,
                esc_start,
                esc_start + 1,
                "\\ at end of string",
            )?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        };
        match c {
            b'\n' => i += 2,
            b'\\' => {
                out.push('\\');
                i += 2;
            }
            b'\'' => {
                out.push('\'');
                i += 2;
            }
            b'"' => {
                out.push('"');
                i += 2;
            }
            b'a' => {
                out.push('\x07');
                i += 2;
            }
            b'b' => {
                out.push('\x08');
                i += 2;
            }
            b'f' => {
                out.push('\x0C');
                i += 2;
            }
            b'n' => {
                out.push('\n');
                i += 2;
            }
            b'r' => {
                out.push('\r');
                i += 2;
            }
            b't' => {
                out.push('\t');
                i += 2;
            }
            b'v' => {
                out.push('\x0B');
                i += 2;
            }
            b'0'..=b'7' => {
                let mut val: u32 = 0;
                let mut k = i + 1;
                let mut count = 0;
                while k < n && count < 3 && (b'0'..=b'7').contains(&raw[k]) {
                    val = val * 8 + u32::from(raw[k] - b'0');
                    k += 1;
                    count += 1;
                }
                pyrust_core::push_codepoint(&mut out, val);
                i = k;
            }
            b'x' => match parse_hex_escape_digits(raw, i + 2, 2) {
                Ok(cp) => {
                    pyrust_core::push_codepoint(&mut out, cp);
                    i += 4;
                }
                Err(consumed) => {
                    let exc = make_unicode_decode_error(
                        "unicodeescape",
                        raw,
                        esc_start,
                        i + 2 + consumed,
                        "truncated \\xXX escape",
                    )?;
                    let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                    out.push_str(&rep);
                    i = next_i;
                }
            },
            b'u' => match parse_hex_escape_digits(raw, i + 2, 4) {
                Ok(cp) => {
                    pyrust_core::push_codepoint(&mut out, cp);
                    i += 6;
                }
                Err(consumed) => {
                    let exc = make_unicode_decode_error(
                        "unicodeescape",
                        raw,
                        esc_start,
                        i + 2 + consumed,
                        "truncated \\uXXXX escape",
                    )?;
                    let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                    out.push_str(&rep);
                    i = next_i;
                }
            },
            b'U' => match parse_hex_escape_digits(raw, i + 2, 8) {
                Ok(cp) if cp <= 0x10FFFF => {
                    pyrust_core::push_codepoint(&mut out, cp);
                    i += 10;
                }
                Ok(_) => {
                    let exc = make_unicode_decode_error(
                        "unicodeescape",
                        raw,
                        esc_start,
                        esc_start + 10,
                        "illegal Unicode character",
                    )?;
                    let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                    out.push_str(&rep);
                    i = next_i;
                }
                Err(consumed) => {
                    let exc = make_unicode_decode_error(
                        "unicodeescape",
                        raw,
                        esc_start,
                        i + 2 + consumed,
                        "truncated \\UXXXXXXXX escape",
                    )?;
                    let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                    out.push_str(&rep);
                    i = next_i;
                }
            },
            b'N' => {
                if raw.get(i + 2) != Some(&b'{') {
                    let exc = make_unicode_decode_error(
                        "unicodeescape",
                        raw,
                        esc_start,
                        esc_start + 2,
                        "malformed \\N character escape",
                    )?;
                    let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                    out.push_str(&rep);
                    i = next_i;
                    continue;
                }
                let Some(rel) = raw[i + 3..].iter().position(|&b| b == b'}') else {
                    let exc = make_unicode_decode_error(
                        "unicodeescape",
                        raw,
                        esc_start,
                        n,
                        "malformed \\N character escape",
                    )?;
                    let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                    out.push_str(&rep);
                    i = next_i;
                    continue;
                };
                let name_end = i + 3 + rel;
                let found = std::str::from_utf8(&raw[i + 3..name_end])
                    .ok()
                    .and_then(crate::builtin_modules::unicodedata::unicode15_lookup);
                if let Some(ch) = found {
                    out.push(ch);
                    i = name_end + 1;
                } else {
                    let exc = make_unicode_decode_error(
                        "unicodeescape",
                        raw,
                        esc_start,
                        name_end + 1,
                        "unknown Unicode character name",
                    )?;
                    let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                    out.push_str(&rep);
                    i = next_i;
                }
            }
            _ => {
                out.push('\\');
                pyrust_core::push_codepoint(&mut out, u32::from(c));
                i += 2;
            }
        }
    }
    Ok(out)
}

fn raw_unicode_escape_decode_raw(
    interp: &mut Interpreter,
    raw: &[u8],
    errors: &str,
) -> Result<String> {
    let n = raw.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;
    while i < n {
        if raw[i] != b'\\' {
            pyrust_core::push_codepoint(&mut out, u32::from(raw[i]));
            i += 1;
            continue;
        }
        let bs_start = i;
        let mut j = i;
        while j < n && raw[j] == b'\\' {
            j += 1;
        }
        let bs_count = j - bs_start;
        let next = raw.get(j).copied();
        let is_escape = bs_count % 2 == 1 && matches!(next, Some(b'u') | Some(b'U'));
        if !is_escape {
            for _ in 0..bs_count {
                out.push('\\');
            }
            i = j;
            continue;
        }
        for _ in 0..(bs_count - 1) {
            out.push('\\');
        }
        let kind = next.unwrap();
        let digits = if kind == b'u' { 4 } else { 8 };
        let esc_start = j - 1;
        match parse_hex_escape_digits(raw, j + 1, digits) {
            Ok(cp) if cp <= 0x10FFFF => {
                pyrust_core::push_codepoint(&mut out, cp);
                i = j + 1 + digits;
            }
            Ok(_) => {
                let exc = make_unicode_decode_error(
                    "rawunicodeescape",
                    raw,
                    esc_start,
                    j + 1 + digits,
                    "\\Uxxxxxxxx out of range",
                )?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
            }
            Err(consumed) => {
                let reason = if kind == b'u' {
                    "truncated \\uXXXX escape"
                } else {
                    "truncated \\UXXXXXXXX escape"
                };
                let exc = make_unicode_decode_error(
                    "rawunicodeescape",
                    raw,
                    esc_start,
                    j + 1 + consumed,
                    reason,
                )?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
            }
        }
    }
    Ok(out)
}

pub(super) fn unicode_escape_encode_impl(input: &Value) -> Result<Value> {
    let s = require_str(input, "unicode_escape_encode")?;
    let char_len = cesu8_codepoints(&s).count();
    let encoded = pyrust_builtins::string::encode_str_to_bytes(&s, "unicode-escape", "strict")?;
    Ok(Value::tuple(vec![encoded, Value::int(char_len as i64)]))
}

pub(super) fn unicode_escape_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    let raw = extract_str_or_bytes_like(interp, input)?;
    let n = raw.len();
    let text = unicode_escape_decode_raw(interp, &raw, errors)?;
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int(n as i64),
    ]))
}

pub(super) fn raw_unicode_escape_encode_impl(input: &Value) -> Result<Value> {
    let s = require_str(input, "raw_unicode_escape_encode")?;
    let char_len = cesu8_codepoints(&s).count();
    let encoded = pyrust_builtins::string::encode_str_to_bytes(&s, "raw-unicode-escape", "strict")?;
    Ok(Value::tuple(vec![encoded, Value::int(char_len as i64)]))
}

pub(super) fn raw_unicode_escape_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    let raw = extract_str_or_bytes_like(interp, input)?;
    let n = raw.len();
    let text = raw_unicode_escape_decode_raw(interp, &raw, errors)?;
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int(n as i64),
    ]))
}

pub(super) fn utf_7_encode_impl(input: &Value) -> Result<Value> {
    let s = require_str(input, "utf_7_encode")?;
    let char_len = cesu8_codepoints(&s).count();
    let encoded = pyrust_builtins::string::encode_str_to_bytes(&s, "utf-7", "strict")?;
    Ok(Value::tuple(vec![encoded, Value::int(char_len as i64)]))
}

fn utf7_b64_val(b: u8) -> Option<u32> {
    match b {
        b'A'..=b'Z' => Some(u32::from(b - b'A')),
        b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
        b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn is_utf7_b64(b: u8) -> bool {
    utf7_b64_val(b).is_some()
}

fn utf7_push_units(units: &[u16], out: &mut String) {
    let mut k = 0usize;
    while k < units.len() {
        let u = units[k];
        if (0xD800..=0xDBFF).contains(&u)
            && let Some(&low) = units.get(k + 1)
            && (0xDC00..=0xDFFF).contains(&low)
        {
            let cp = 0x10000 + ((u32::from(u) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
            pyrust_core::push_codepoint(out, cp);
            k += 2;
            continue;
        }
        pyrust_core::push_codepoint(out, u32::from(u));
        k += 1;
    }
}

fn utf_7_decode_raw(interp: &mut Interpreter, raw: &[u8], errors: &str) -> Result<String> {
    let n = raw.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;
    while i < n {
        let b = raw[i];
        if b != b'+' {
            if b >= 0x80 {
                let exc = make_unicode_decode_error(
                    "utf7",
                    raw,
                    i,
                    i + 1,
                    "unexpected special character",
                )?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
            } else {
                out.push(b as char);
                i += 1;
            }
            continue;
        }
        let section_start = i;
        i += 1;
        if i == n {
            // Bare '+' at EOF produces nothing (matches CPython).
            break;
        }
        if raw[i] == b'-' {
            out.push('+');
            i += 1;
            continue;
        }
        if utf7_b64_val(raw[i]).is_none() {
            let exc = make_unicode_decode_error(
                "utf7",
                raw,
                section_start,
                i + 1,
                "ill-formed sequence",
            )?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        let mut acc: u32 = 0;
        let mut nbits: u32 = 0;
        let mut units: Vec<u16> = Vec::new();
        while i < n
            && let Some(v) = utf7_b64_val(raw[i])
        {
            acc = (acc << 6) | v;
            nbits += 6;
            if nbits >= 16 {
                nbits -= 16;
                units.push(((acc >> nbits) & 0xFFFF) as u16);
            }
            i += 1;
        }
        utf7_push_units(&units, &mut out);
        let nonzero_pad = nbits > 0 && (acc & ((1u32 << nbits) - 1)) != 0;
        if i == n {
            if nbits >= 6 || nonzero_pad {
                let exc = make_unicode_decode_error(
                    "utf7",
                    raw,
                    section_start,
                    n,
                    "unterminated shift sequence",
                )?;
                let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
                out.push_str(&rep);
                i = next_i;
            }
            continue;
        }
        if nbits >= 6 {
            let exc = make_unicode_decode_error(
                "utf7",
                raw,
                section_start,
                i + 1,
                "partial character in shift sequence",
            )?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        if nonzero_pad {
            let exc = make_unicode_decode_error(
                "utf7",
                raw,
                section_start,
                i + 1,
                "non-zero padding bits in shift sequence",
            )?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
            continue;
        }
        if raw[i] == b'-' {
            i += 1;
        }
        // Otherwise leave `i` pointing at the terminating byte so the outer
        // loop processes it as a direct (or invalid >= 0x80) byte.
    }
    Ok(out)
}

/// Find the byte offset up to which UTF-7 can be decoded when `final_flag == false`.
fn utf7_partial_limit(raw: &[u8]) -> usize {
    let mut i = 0;
    let n = raw.len();
    while i < n {
        if raw[i] == b'+' {
            let shift_start = i;
            i += 1;
            if i == n {
                return shift_start;
            }
            if raw[i] == b'-' {
                i += 1;
                continue;
            }
            while i < n && is_utf7_b64(raw[i]) {
                i += 1;
            }
            if i == n {
                // Still inside an unterminated shifted base64 sequence.
                return shift_start;
            }
            if raw[i] == b'-' {
                i += 1;
            }
            // Otherwise raw[i] terminates the shift and is processed as direct.
        } else {
            i += 1;
        }
    }
    n
}

pub(super) fn utf_7_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    final_flag: bool,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let limit = if final_flag {
        raw.len()
    } else {
        utf7_partial_limit(&raw)
    };
    let slice = &raw[..limit];
    let text = utf_7_decode_raw(interp, slice, errors)?;
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int(limit as i64),
    ]))
}

// ── escape_encode / escape_decode / readbuffer_encode ────────────────────────

pub(super) fn escape_encode_impl(interp: &mut Interpreter, input: &Value) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let mut out = Vec::with_capacity(n);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &b in &raw {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\'' => out.extend_from_slice(b"\\'"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            0x20..=0x7E => out.push(b),
            _ => {
                out.push(b'\\');
                out.push(b'x');
                out.push(HEX[(b >> 4) as usize]);
                out.push(HEX[(b & 0x0F) as usize]);
            }
        }
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(super) fn escape_decode_impl(interp: &mut Interpreter, input: &Value) -> Result<Value> {
    let raw = extract_str_or_bytes_like(interp, input)?;
    let n = raw.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let b = raw[i];
        if b != b'\\' {
            out.push(b);
            i += 1;
            continue;
        }
        i += 1;
        if i >= n {
            return Err(value_error("Trailing \\ in string"));
        }
        let c = raw[i];
        i += 1;
        match c {
            b'\n' => {}
            b'\\' => out.push(b'\\'),
            b'\'' => out.push(b'\''),
            b'"' => out.push(b'"'),
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0C),
            b'n' => out.push(0x0A),
            b'r' => out.push(0x0D),
            b't' => out.push(0x09),
            b'v' => out.push(0x0B),
            b'0'..=b'7' => {
                let mut val = u32::from(c - b'0');
                for _ in 0..2 {
                    if i < n && (b'0'..=b'7').contains(&raw[i]) {
                        val = (val << 3) + u32::from(raw[i] - b'0');
                        i += 1;
                    } else {
                        break;
                    }
                }
                out.push((val & 0xFF) as u8);
            }
            b'x' => {
                if i + 2 > n {
                    return Err(value_error(format!(
                        "invalid \\x escape at position {}",
                        i - 2
                    )));
                }
                let (Some(hi), Some(lo)) = (hex_digit(raw[i]), hex_digit(raw[i + 1])) else {
                    return Err(value_error(format!(
                        "invalid \\x escape at position {}",
                        i - 2
                    )));
                };
                out.push((hi << 4) | lo);
                i += 2;
            }
            _ => {
                out.push(b'\\');
                out.push(c);
            }
        }
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

pub(super) fn readbuffer_encode_impl(interp: &mut Interpreter, input: &Value) -> Result<Value> {
    let bytes = if let Some(s) = extract_str(input) {
        let encoded = pyrust_builtins::string::encode_str_to_bytes(&s, "utf-8", "strict")?;
        if let ValueKind::Bytes(rc) = encoded.kind() {
            rc.as_ref().clone()
        } else {
            Vec::new()
        }
    } else {
        extract_bytes_like(interp, input)?
    };
    let n = bytes.len();
    Ok(Value::tuple(vec![
        Value::bytes(bytes),
        Value::int(n as i64),
    ]))
}

// ── Charmap helpers ──────────────────────────────────────────────────────────

pub(super) fn make_identity_dict_impl(interp: &mut Interpreter, rng: &Value) -> Result<Value> {
    let items = interp.collect_iterable(rng)?;
    let dict = Value::dict(PyDict::default());
    for item in items {
        let key = interp.value_to_pykey(&item)?;
        dict.dict_insert(key, item)?;
    }
    Ok(dict)
}

pub(super) fn make_encoding_map_impl(
    interp: &mut Interpreter,
    decoding_map: &Value,
) -> Result<Value> {
    let items_view = call_method(interp, decoding_map, "items", &[])?;
    let pairs = interp.collect_iterable(&items_view)?;
    let out = Value::dict(PyDict::default());
    for pair in pairs {
        let elems = interp.collect_iterable(&pair)?;
        if elems.len() != 2 {
            return Err(value_error("expected 2-tuple from mapping.items()"));
        }
        let k = elems[0].clone();
        let v = elems[1].clone();
        let v_key = interp.value_to_pykey(&v)?;
        let already = out.as_dict().is_some_and(|d| d.contains_key(&v_key));
        if !already {
            out.dict_insert(v_key, k)?;
        } else {
            out.dict_insert(v_key, Value::none())?;
        }
    }
    Ok(out)
}

pub(super) fn charmap_build_from_str(table_str: &str) -> Result<Value> {
    let cps: Vec<u32> = cesu8_codepoints(table_str).collect();
    // CPython's `PyUnicode_BuildEncodingMap` builds an `EncodingMap` (which
    // treats U+FFFE as unmapped) whenever the table has 256 BMP entries and
    // index 0 is not U+FFFE; shorter/other tables fall back to a plain dict
    // that retains U+FFFE entries.
    let skip_undef = cps.len() == 256 && cps[0] != 0xFFFE && cps.iter().all(|&cp| cp <= 0xFFFF);
    let dict = Value::dict(PyDict::default());
    for (i, cp) in cps.into_iter().enumerate() {
        if skip_undef && cp == 0xFFFE {
            continue;
        }
        dict.dict_insert(PyKey::Int(i64::from(cp)), Value::int(i as i64))?;
    }
    Ok(dict)
}

pub(super) fn charmap_build_impl(decoding_table: &Value) -> Result<Value> {
    let table_str = extract_str(decoding_table).ok_or_else(|| {
        type_error(format!(
            "charmap_build() argument must be str, not {}",
            value_type_name_str(decoding_table)
        ))
    })?;
    charmap_build_from_str(&table_str)
}

fn charmap_lookup_encode(
    interp: &mut Interpreter,
    mapping: &Value,
    cp: u32,
) -> Result<Option<Vec<u8>>> {
    let val = if let Some(d) = mapping.as_dict() {
        d.get(&PyKey::Int(i64::from(cp))).cloned()
    } else {
        match call_method(interp, mapping, "__getitem__", &[Value::int(i64::from(cp))]) {
            Ok(v) => Some(v),
            Err(e) if e.class_name_is("KeyError") => None,
            Err(e) => return Err(e),
        }
    };
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_none() {
        return Ok(None);
    }
    if let Some(n) = extract_int(&v) {
        if (0..=255).contains(&n) {
            return Ok(Some(vec![n as u8]));
        }
        return Err(type_error("character mapping must be in range(256)"));
    }
    if let ValueKind::Bytes(rc) = v.kind() {
        return Ok(Some(rc.as_ref().clone()));
    }
    Err(type_error(
        "character mapping must return integer, bytes or None",
    ))
}

pub(super) fn charmap_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    mapping: Option<&Value>,
) -> Result<Value> {
    let s = require_str(input, "charmap_encode")?;
    let Some(map_val) = mapping.filter(|m| !m.is_none()) else {
        return latin_1_encode_impl(interp, input, errors);
    };
    let cps: Vec<u32> = cesu8_codepoints(&s).collect();
    let n = cps.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        if let Some(enc) = charmap_lookup_encode(interp, map_val, cps[i])? {
            out.extend_from_slice(&enc);
            i += 1;
        } else {
            let mut j = i + 1;
            while j < n && charmap_lookup_encode(interp, map_val, cps[j])?.is_none() {
                j += 1;
            }
            let exc =
                make_unicode_encode_error("charmap", &s, i, j, "character maps to <undefined>")?;
            let (rep, next_i) = invoke_encode_error(interp, errors, exc, n, |interp, sub| {
                let mut sub_out = Vec::new();
                for sub_cp in cesu8_codepoints(sub) {
                    match charmap_lookup_encode(interp, map_val, sub_cp)? {
                        Some(bytes) => sub_out.extend_from_slice(&bytes),
                        None => {
                            // `charmap_encoding_error`: an unmappable replacement
                            // raises for the original run, not the replacement.
                            return Err(PyError::raised(make_unicode_encode_error(
                                "charmap",
                                &s,
                                i,
                                j,
                                "character maps to <undefined>",
                            )?));
                        }
                    }
                }
                Ok(sub_out)
            })?;
            out.extend_from_slice(&rep);
            i = next_i;
        }
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

pub(super) fn charmap_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    mapping: Option<&Value>,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let Some(map_val) = mapping.filter(|m| !m.is_none()) else {
        return latin_1_decode_impl(interp, input);
    };
    let n = raw.len();
    let str_table: Option<Vec<u32>> = extract_str(map_val).map(|s| cesu8_codepoints(&s).collect());
    let mut out = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        let b = raw[i];
        let mapped: Option<String> = if let Some(ref table) = str_table {
            table.get(usize::from(b)).and_then(|&cp| {
                if cp == 0xFFFE {
                    None
                } else {
                    Some(codepoints_to_string(&[cp]))
                }
            })
        } else {
            let entry = if let Some(d) = map_val.as_dict() {
                d.get(&PyKey::Int(i64::from(b))).cloned()
            } else {
                match call_method(interp, map_val, "__getitem__", &[Value::int(i64::from(b))]) {
                    Ok(v) => Some(v),
                    Err(e) if e.class_name_is("KeyError") => None,
                    Err(e) => return Err(e),
                }
            };
            match entry {
                None => None,
                Some(v) if v.is_none() => None,
                Some(v) => {
                    if let Some(cp_i) = extract_int(&v) {
                        if cp_i == 0xFFFE {
                            None
                        } else if (0..=0x10FFFF).contains(&cp_i) {
                            Some(codepoints_to_string(&[cp_i as u32]))
                        } else {
                            return Err(type_error("character mapping must be in range(0x110000)"));
                        }
                    } else if let Some(s) = extract_str(&v) {
                        Some(s)
                    } else {
                        return Err(type_error(
                            "character mapping must return integer, None or str",
                        ));
                    }
                }
            }
        };
        if let Some(ch_str) = mapped {
            out.push_str(&ch_str);
            i += 1;
        } else {
            let exc = make_unicode_decode_error(
                "charmap",
                &raw,
                i,
                i + 1,
                "character maps to <undefined>",
            )?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
        }
    }
    Ok(Value::tuple(vec![Value::string(out), Value::int(n as i64)]))
}

// ── CP1252 ───────────────────────────────────────────────────────────────────

const CP1252_HIGH: [u16; 32] = [
    0x20AC, 0xFFFE, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0xFFFE, 0x017D, 0xFFFE, 0xFFFE, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0xFFFE, 0x017E, 0x0178,
];

/// `encodings.cp1252.decoding_table`, derived directly from [`CP1252_HIGH`].
pub(super) fn cp1252_decoding_table_string() -> String {
    (0u8..=255)
        .map(|b| {
            let cp = if (0x80..0xA0).contains(&b) {
                u32::from(CP1252_HIGH[usize::from(b - 0x80)])
            } else {
                u32::from(b)
            };
            char::from_u32(cp).unwrap_or('\u{fffe}')
        })
        .collect()
}

fn cp1252_encode_cp(cp: u32) -> Option<u8> {
    if cp < 0x80 || (0xA0..=0xFF).contains(&cp) {
        return Some(cp as u8);
    }
    for (idx, &mapped) in CP1252_HIGH.iter().enumerate() {
        if mapped != 0xFFFE && u32::from(mapped) == cp {
            return Some((0x80 + idx) as u8);
        }
    }
    None
}

fn cp1252_decode_byte(b: u8) -> Option<char> {
    if !(0x80..0xA0).contains(&b) {
        return Some(b as char);
    }
    let cp = CP1252_HIGH[usize::from(b - 0x80)];
    if cp == 0xFFFE {
        None
    } else {
        char::from_u32(u32::from(cp))
    }
}

pub(super) fn cp1252_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    let s = require_str(input, "charmap_encode")?;
    let cps: Vec<u32> = cesu8_codepoints(&s).collect();
    let n = cps.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        if let Some(b) = cp1252_encode_cp(cps[i]) {
            out.push(b);
            i += 1;
        } else {
            let mut j = i + 1;
            while j < n && cp1252_encode_cp(cps[j]).is_none() {
                j += 1;
            }
            let exc =
                make_unicode_encode_error("charmap", &s, i, j, "character maps to <undefined>")?;
            let (rep, next_i) = invoke_encode_error(interp, errors, exc, n, |_, sub| {
                let mut sub_out = Vec::new();
                for sub_cp in cesu8_codepoints(sub) {
                    match cp1252_encode_cp(sub_cp) {
                        Some(b) => sub_out.push(b),
                        None => {
                            // `charmap_encoding_error`: an unmappable replacement
                            // raises for the original run, not the replacement.
                            return Err(PyError::raised(make_unicode_encode_error(
                                "charmap",
                                &s,
                                i,
                                j,
                                "character maps to <undefined>",
                            )?));
                        }
                    }
                }
                Ok(sub_out)
            })?;
            out.extend_from_slice(&rep);
            i = next_i;
        }
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

pub(super) fn cp1252_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        if let Some(ch) = cp1252_decode_byte(raw[i]) {
            out.push(ch);
            i += 1;
        } else {
            let exc = make_unicode_decode_error(
                "charmap",
                &raw,
                i,
                i + 1,
                "character maps to <undefined>",
            )?;
            let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
            out.push_str(&rep);
            i = next_i;
        }
    }
    Ok(Value::tuple(vec![Value::string(out), Value::int(n as i64)]))
}

// ── Non-text transforms: rot_13, hex, base64, zlib, bz2, quopri, uu ──────────

fn require_strict_errors(errors: &str) -> Result<()> {
    if errors != "strict" {
        return Err(value_error(format!(
            "unsupported error handling '{errors}'"
        )));
    }
    Ok(())
}

pub(super) fn rot13_encode_impl(input: &Value, errors: &str) -> Result<Value> {
    let s = extract_str(input).ok_or_else(|| {
        type_error(format!(
            "descriptor 'translate' for 'str' objects doesn't apply to a '{}' object",
            value_type_name_str(input)
        ))
    })?;
    require_strict_errors(errors)?;
    let mut out = String::with_capacity(s.len());
    let mut count = 0usize;
    for cp in cesu8_codepoints(&s) {
        count += 1;
        let mapped = match cp {
            0x41..=0x5A => 0x41 + ((cp - 0x41 + 13) % 26),
            0x61..=0x7A => 0x61 + ((cp - 0x61 + 13) % 26),
            other => other,
        };
        if let Some(ch) = char::from_u32(mapped) {
            out.push(ch);
        } else {
            out.push_str(&cesu8_encode_codepoint(mapped));
        }
    }
    Ok(Value::tuple(vec![
        Value::string(out),
        Value::int(count as i64),
    ]))
}

pub(super) fn hex_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let binascii = interp.load_module("binascii")?;
    let b2a_hex = interp.get_attr(&binascii, "b2a_hex")?;
    let out = call_pos(interp, b2a_hex, &[Value::bytes(raw)])?;
    Ok(Value::tuple(vec![out, Value::int(n as i64)]))
}

pub(super) fn hex_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let binascii = interp.load_module("binascii")?;
    let a2b_hex = interp.get_attr(&binascii, "a2b_hex")?;
    if let Some(s) = extract_str(input) {
        let n = cesu8_codepoints(&s).count();
        let out = call_pos(interp, a2b_hex, &[Value::string(s)])?;
        return Ok(Value::tuple(vec![out, Value::int(n as i64)]));
    }
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let out = call_pos(interp, a2b_hex, &[Value::bytes(raw)])?;
    Ok(Value::tuple(vec![out, Value::int(n as i64)]))
}

pub(super) fn base64_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let base64 = interp.load_module("base64")?;
    let encodebytes = interp.get_attr(&base64, "encodebytes")?;
    let out = call_pos(interp, encodebytes, &[Value::bytes(raw)])?;
    Ok(Value::tuple(vec![out, Value::int(n as i64)]))
}

pub(super) fn base64_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let base64 = interp.load_module("base64")?;
    let decodebytes = interp.get_attr(&base64, "decodebytes")?;
    let out = call_pos(interp, decodebytes, &[Value::bytes(raw)])?;
    Ok(Value::tuple(vec![out, Value::int(n as i64)]))
}

pub(super) fn zlib_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let zlib = interp.load_module("zlib")?;
    let compress = interp.get_attr(&zlib, "compress")?;
    let out = call_pos(interp, compress, &[Value::bytes(raw)])?;
    Ok(Value::tuple(vec![out, Value::int(n as i64)]))
}

pub(super) fn zlib_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let zlib = interp.load_module("zlib")?;
    let decompress = interp.get_attr(&zlib, "decompress")?;
    let out = call_pos(interp, decompress, &[Value::bytes(raw)])?;
    Ok(Value::tuple(vec![out, Value::int(n as i64)]))
}

pub(super) fn bz2_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let bz2 = interp.load_module("bz2")?;
    let compress = interp.get_attr(&bz2, "compress")?;
    let out = call_pos(interp, compress, &[Value::bytes(raw)])?;
    Ok(Value::tuple(vec![out, Value::int(n as i64)]))
}

pub(super) fn bz2_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let bz2 = interp.load_module("bz2")?;
    let decompress = interp.get_attr(&bz2, "decompress")?;
    let out = call_pos(interp, decompress, &[Value::bytes(raw)])?;
    Ok(Value::tuple(vec![out, Value::int(n as i64)]))
}

pub(super) fn quopri_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let quopri = interp.load_module("quopri")?;
    let encodestring = interp.get_attr(&quopri, "encodestring")?;
    let out = call_with_kw(
        interp,
        encodestring,
        &[Value::bytes(raw)],
        &[("quotetabs".to_string(), Value::bool_(true))],
    )?;
    Ok(Value::tuple(vec![out, Value::int(n as i64)]))
}

pub(super) fn quopri_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let quopri = interp.load_module("quopri")?;
    let decodestring = interp.get_attr(&quopri, "decodestring")?;
    let out = call_pos(interp, decodestring, &[Value::bytes(raw)])?;
    Ok(Value::tuple(vec![out, Value::int(n as i64)]))
}

pub(super) fn uu_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    filename: &str,
    mode: i64,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let clean_name = filename.replace('\n', "\\n").replace('\r', "\\r");
    let mut out = format!("begin {:o} {}\n", mode & 0o777, clean_name).into_bytes();
    let binascii = interp.load_module("binascii")?;
    let b2a_uu = interp.get_attr(&binascii, "b2a_uu")?;
    for chunk in raw.chunks(45) {
        let line = call_pos(interp, b2a_uu.clone(), &[Value::bytes(chunk.to_vec())])?;
        if let ValueKind::Bytes(rc) = line.kind() {
            out.extend_from_slice(rc.as_slice());
        }
    }
    out.extend_from_slice(b" \nend\n");
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

pub(super) fn uu_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    require_strict_errors(errors)?;
    let raw = extract_bytes_like(interp, input)?;
    let n = raw.len();
    let binascii = interp.load_module("binascii")?;
    let a2b_uu = interp.get_attr(&binascii, "a2b_uu")?;
    let mut pos = 0usize;

    // Find "begin" line
    let mut found_begin = false;
    while pos < n {
        let start = pos;
        while pos < n && raw[pos] != b'\n' {
            pos += 1;
        }
        if pos < n {
            pos += 1;
        }
        let line = &raw[start..pos];
        if line.starts_with(b"begin") {
            found_begin = true;
            break;
        }
    }
    if !found_begin {
        return Err(value_error("Missing \"begin\" line in input data"));
    }

    let mut out = Vec::new();
    let mut saw_end = false;
    while pos < n {
        let start = pos;
        while pos < n && raw[pos] != b'\n' {
            pos += 1;
        }
        if pos < n {
            pos += 1;
        }
        let line = &raw[start..pos];
        if line == b"end\n" {
            saw_end = true;
            break;
        }
        let decoded = match call_pos(interp, a2b_uu.clone(), &[Value::bytes(line.to_vec())]) {
            Ok(v) => v,
            Err(e) if e.class_name_is("Error") || e.class_name_is("binascii.Error") => {
                if line.is_empty() {
                    return Err(e);
                }
                let nbytes = ((((usize::from(line[0].wrapping_sub(32))) & 63) * 4) + 5) / 3;
                let trimmed = &line[..nbytes.min(line.len())];
                call_pos(interp, a2b_uu.clone(), &[Value::bytes(trimmed.to_vec())])?
            }
            Err(e) => return Err(e),
        };
        if let ValueKind::Bytes(rc) = decoded.kind() {
            out.extend_from_slice(rc.as_slice());
        }
    }
    if !saw_end {
        return Err(value_error("Truncated input data"));
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}
