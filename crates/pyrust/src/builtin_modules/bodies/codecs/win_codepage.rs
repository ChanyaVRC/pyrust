//! Windows code-page codecs (`code_page_encode`, `code_page_decode`,
//! `mbcs_encode`, `mbcs_decode`, `oem_encode`, `oem_decode`) implemented
//! natively via Win32 `WideCharToMultiByte` / `MultiByteToWideChar`, matching
//! CPython 3.12.3's `Objects/unicodeobject.c`.

use std::ptr::{null, null_mut};

use pyrust_core::{cesu8_codepoints, cesu8_encode_codepoint};
use windows_sys::Win32::Foundation::{
    BOOL, ERROR_INVALID_FLAGS, ERROR_NO_UNICODE_TRANSLATION, GetLastError,
};
use windows_sys::Win32::Globalization::{
    CP_ACP, CP_OEMCP, CP_UTF7, CP_UTF8, MB_ERR_INVALID_CHARS, MultiByteToWideChar,
    WC_ERR_INVALID_CHARS, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte,
};

use crate::builtin_modules::_winapi::win_error;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyIndex};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::Value;

use super::errors::{invoke_decode_error, invoke_encode_error};
use super::support::{
    extract_bytes_like, extract_str, make_unicode_decode_error, make_unicode_encode_error,
    type_error, value_error,
};

const ENCODE_ERR_REASON: &str = "invalid character";
const ENCODE_HANDLER_ASCII_REASON: &str = "unable to encode error handler result to ASCII";
const DECODE_ERR_REASON: &str =
    "No mapping for the Unicode character exists in the target code page.";
/// Maximum multibyte character width probed when resynchronizing or withholding
/// an incomplete trailing sequence on `final=False` (matches CPython's
/// `decode_code_page_errors` window of 5 bytes).
const MAX_CHAR_BYTES: usize = 5;

enum Win32UnitError {
    Unmapped,
    Os(u32),
}

// ── Positional-only argument binding helpers ─────────────────────────────────

pub(super) fn check_pos_only<'a>(
    func_name: &str,
    args: &'a [ExpandedCallArg],
    min: usize,
    max: usize,
) -> Result<&'a [ExpandedCallArg]> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "_codecs.{func_name}() takes no keyword arguments"
        )));
    }
    if args.len() < min {
        let noun = if min == 1 { "argument" } else { "arguments" };
        return Err(type_error(format!(
            "{func_name} expected at least {min} {noun}, got {}",
            args.len()
        )));
    }
    if args.len() > max {
        let noun = if max == 1 { "argument" } else { "arguments" };
        return Err(type_error(format!(
            "{func_name} expected at most {max} {noun}, got {}",
            args.len()
        )));
    }
    Ok(args)
}

pub(super) fn parse_code_page(
    interp: &mut Interpreter,
    val: &Value,
    func_name: &str,
) -> Result<u32> {
    let idx = PyIndex::try_from_value_with_interp(interp, val, func_name, "code_page")?;
    let Some(cp_i32) = idx.as_i64().and_then(|n| i32::try_from(n).ok()) else {
        return Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C int",
        ));
    };
    if cp_i32 < 0 {
        return Err(value_error("invalid code page number"));
    }
    Ok(cp_i32 as u32)
}

pub(super) fn require_str_pos(val: &Value, func_name: &str, pos: usize) -> Result<String> {
    extract_str(val).ok_or_else(|| {
        type_error(format!(
            "{func_name}() argument {pos} must be str, not {}",
            value_type_name_str(val)
        ))
    })
}

pub(super) fn check_errors_pos(
    val: Option<&Value>,
    func_name: &str,
    pos: usize,
) -> Result<String> {
    match val {
        None => Ok("strict".to_string()),
        Some(v) if v.is_none() => Ok("strict".to_string()),
        Some(v) => extract_str(v).ok_or_else(|| {
            type_error(format!(
                "{func_name}() argument {pos} must be str or None, not {}",
                value_type_name_str(v)
            ))
        }),
    }
}

// ── UTF-16 <-> Python str conversion helpers ─────────────────────────────────

fn code_page_name(code_page: u32) -> String {
    match code_page {
        CP_ACP => "mbcs".to_string(),
        CP_UTF8 => "CP_UTF8".to_string(),
        cp => format!("cp{cp}"),
    }
}

#[inline]
fn codepoint_to_utf16(cp: u32, buf: &mut [u16; 2]) -> usize {
    if cp <= 0xFFFF {
        buf[0] = cp as u16;
        1
    } else {
        let v = cp - 0x10000;
        buf[0] = (0xD800 + (v >> 10)) as u16;
        buf[1] = (0xDC00 + (v & 0x3FF)) as u16;
        2
    }
}

fn str_to_utf16_and_count(s: &str) -> (Vec<u16>, usize) {
    let mut wbuf = Vec::with_capacity(s.len());
    let mut char_count = 0usize;
    let mut pair = [0u16; 2];
    for cp in cesu8_codepoints(s) {
        let len = codepoint_to_utf16(cp, &mut pair);
        wbuf.extend_from_slice(&pair[..len]);
        char_count += 1;
    }
    (wbuf, char_count)
}

fn utf16_to_py_string(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xD800..=0xDBFF).contains(&u)
            && i + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[i + 1])
        {
            let cp =
                0x10000 + ((u32::from(u) - 0xD800) << 10) + (u32::from(units[i + 1]) - 0xDC00);
            if let Some(ch) = char::from_u32(cp) {
                out.push(ch);
            }
            i += 2;
        } else if let Some(ch) = char::from_u32(u32::from(u)) {
            out.push(ch);
            i += 1;
        } else {
            out.push_str(&cesu8_encode_codepoint(u32::from(u)));
            i += 1;
        }
    }
    out
}

// ── Win32 WideCharToMultiByte wrapper & encoder ──────────────────────────────

fn encode_flags(code_page: u32, errors: &str) -> (u32, bool) {
    if code_page == CP_UTF7 {
        (0, false)
    } else if code_page == CP_UTF8 {
        (WC_ERR_INVALID_CHARS, false)
    } else if errors == "replace" {
        (0, true)
    } else {
        (WC_NO_BEST_FIT_CHARS, true)
    }
}

fn wide_to_mb_chunk(
    code_page: u32,
    flags: u32,
    use_default_char: bool,
    wslice: &[u16],
) -> std::result::Result<Vec<u8>, Win32UnitError> {
    let wlen = wslice.len() as i32;
    let mut used_default: BOOL = 0;
    let used_ptr = if use_default_char {
        &mut used_default as *mut BOOL
    } else {
        null_mut()
    };

    // SAFETY: `wslice` is a valid slice of `wlen` UTF-16 code units; passing
    // `null_mut()` and `0` queries the required output byte length without
    // writing to an output buffer. `used_ptr` is either null or points to a
    // valid stack `BOOL`.
    let needed = unsafe {
        WideCharToMultiByte(
            code_page,
            flags,
            wslice.as_ptr(),
            wlen,
            null_mut(),
            0,
            null(),
            used_ptr,
        )
    };
    if needed <= 0 {
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error.
        let err = unsafe { GetLastError() };
        return if err == ERROR_NO_UNICODE_TRANSLATION {
            Err(Win32UnitError::Unmapped)
        } else {
            Err(Win32UnitError::Os(err))
        };
    }
    if use_default_char && used_default != 0 {
        return Err(Win32UnitError::Unmapped);
    }

    let mut out = vec![0u8; needed as usize];
    used_default = 0;
    let used_ptr = if use_default_char {
        &mut used_default as *mut BOOL
    } else {
        null_mut()
    };
    // SAFETY: `out` has capacity and length `needed`; `wslice` has length `wlen`.
    let written = unsafe {
        WideCharToMultiByte(
            code_page,
            flags,
            wslice.as_ptr(),
            wlen,
            out.as_mut_ptr(),
            needed,
            null(),
            used_ptr,
        )
    };
    if written <= 0 {
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error.
        let err = unsafe { GetLastError() };
        return if err == ERROR_NO_UNICODE_TRANSLATION {
            Err(Win32UnitError::Unmapped)
        } else {
            Err(Win32UnitError::Os(err))
        };
    }
    if use_default_char && used_default != 0 {
        return Err(Win32UnitError::Unmapped);
    }
    out.truncate(written as usize);
    Ok(out)
}

fn encode_code_page_errors(
    interp: &mut Interpreter,
    code_page: u32,
    flags: u32,
    use_default_char: bool,
    s: &str,
    errors: &str,
) -> Result<(Vec<u8>, usize)> {
    let enc_name = code_page_name(code_page);
    let cps: Vec<u32> = cesu8_codepoints(s).collect();
    let n = cps.len();
    let mut out = Vec::with_capacity(n);
    let mut pair = [0u16; 2];
    let mut i = 0usize;

    while i < n {
        let len = codepoint_to_utf16(cps[i], &mut pair);
        match wide_to_mb_chunk(code_page, flags, use_default_char, &pair[..len]) {
            Ok(bytes) => {
                out.extend_from_slice(&bytes);
                i += 1;
            }
            Err(Win32UnitError::Unmapped) => {
                let exc = make_unicode_encode_error(&enc_name, s, i, i + 1, ENCODE_ERR_REASON)?;
                let (rep, next_i) = invoke_encode_error(interp, errors, exc, n, |_, rep_str| {
                    if rep_str.is_ascii() {
                        Ok(rep_str.as_bytes().to_vec())
                    } else {
                        Err(PyError::raised(make_unicode_encode_error(
                            &enc_name,
                            s,
                            i,
                            i + 1,
                            ENCODE_HANDLER_ASCII_REASON,
                        )?))
                    }
                })?;
                out.extend_from_slice(&rep);
                i = next_i;
            }
            Err(Win32UnitError::Os(err)) => return Err(win_error(interp, err)),
        }
    }

    Ok((out, n))
}

pub(super) fn code_page_encode_impl(
    interp: &mut Interpreter,
    code_page: u32,
    input: &Value,
    errors: &str,
    func_name: &str,
    str_arg_pos: usize,
) -> Result<Value> {
    let s = require_str_pos(input, func_name, str_arg_pos)?;
    if s.is_empty() {
        return Ok(Value::tuple(vec![Value::bytes(Vec::new()), Value::int(0)]));
    }

    let (wbuf, char_count) = str_to_utf16_and_count(&s);
    if wbuf.len() > i32::MAX as usize {
        return Err(PyError::named("OverflowError", "string is too long"));
    }

    let (flags, use_default_char) = encode_flags(code_page, errors);
    match wide_to_mb_chunk(code_page, flags, use_default_char, &wbuf) {
        Ok(bytes) => Ok(Value::tuple(vec![
            Value::bytes(bytes),
            Value::int(char_count as i64),
        ])),
        Err(Win32UnitError::Unmapped) => {
            if errors == "strict" {
                let enc_name = code_page_name(code_page);
                return Err(PyError::raised(make_unicode_encode_error(
                    &enc_name,
                    &s,
                    0,
                    0,
                    ENCODE_ERR_REASON,
                )?));
            }
            let (bytes, consumed) =
                encode_code_page_errors(interp, code_page, flags, use_default_char, &s, errors)?;
            Ok(Value::tuple(vec![
                Value::bytes(bytes),
                Value::int(consumed as i64),
            ]))
        }
        Err(Win32UnitError::Os(err)) => Err(win_error(interp, err)),
    }
}

pub(super) fn mbcs_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    code_page_encode_impl(interp, CP_ACP, input, errors, "mbcs_encode", 1)
}

pub(super) fn oem_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
) -> Result<Value> {
    code_page_encode_impl(interp, CP_OEMCP, input, errors, "oem_encode", 1)
}

// ── Win32 MultiByteToWideChar wrapper & decoder ──────────────────────────────

fn mb_to_wide_chunk(
    code_page: u32,
    flags: &mut u32,
    slice: &[u8],
) -> std::result::Result<Vec<u16>, Win32UnitError> {
    let len = slice.len() as i32;
    // SAFETY: `slice` has `len` valid bytes; passing `null_mut()` and `0`
    // queries the required UTF-16 output length.
    let mut needed = unsafe {
        MultiByteToWideChar(code_page, *flags, slice.as_ptr(), len, null_mut(), 0)
    };
    if needed <= 0 {
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error.
        let mut err = unsafe { GetLastError() };
        if *flags != 0 && err == ERROR_INVALID_FLAGS {
            // Some code pages (e.g. CP_SYMBOL=42, ISO-2022 50220..50229,
            // ISCII 57002..57011) reject MB_ERR_INVALID_CHARS and require
            // dwFlags == 0.
            *flags = 0;
            // SAFETY: same as above with `dwFlags = 0`.
            needed = unsafe {
                MultiByteToWideChar(code_page, 0, slice.as_ptr(), len, null_mut(), 0)
            };
            if needed <= 0 {
                // SAFETY: `GetLastError` reads the calling thread's last Win32 error.
                err = unsafe { GetLastError() };
                return if err == ERROR_NO_UNICODE_TRANSLATION {
                    Err(Win32UnitError::Unmapped)
                } else {
                    Err(Win32UnitError::Os(err))
                };
            }
        } else {
            return if err == ERROR_NO_UNICODE_TRANSLATION {
                Err(Win32UnitError::Unmapped)
            } else {
                Err(Win32UnitError::Os(err))
            };
        }
    }

    let mut wbuf = vec![0u16; needed as usize];
    // SAFETY: `wbuf` has capacity and length `needed`; `slice` has length `len`.
    let written = unsafe {
        MultiByteToWideChar(
            code_page,
            *flags,
            slice.as_ptr(),
            len,
            wbuf.as_mut_ptr(),
            needed,
        )
    };
    if written <= 0 {
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error.
        let err = unsafe { GetLastError() };
        return if err == ERROR_NO_UNICODE_TRANSLATION {
            Err(Win32UnitError::Unmapped)
        } else {
            Err(Win32UnitError::Os(err))
        };
    }
    wbuf.truncate(written as usize);
    Ok(wbuf)
}

fn decode_code_page_errors(
    interp: &mut Interpreter,
    code_page: u32,
    flags: &mut u32,
    raw: &[u8],
    errors: &str,
    final_flag: bool,
) -> Result<(String, usize)> {
    let enc_name = code_page_name(code_page);
    let n = raw.len();
    let mut out = String::with_capacity(n);
    let mut start = 0usize;

    while start < n {
        let remaining = n - start;
        let max_try = remaining.min(MAX_CHAR_BYTES);
        let mut decoded_step: Option<(Vec<u16>, usize)> = None;

        for try_len in 1..=max_try {
            match mb_to_wide_chunk(code_page, flags, &raw[start..start + try_len]) {
                Ok(wbuf) => {
                    decoded_step = Some((wbuf, try_len));
                    break;
                }
                Err(Win32UnitError::Unmapped) => continue,
                Err(Win32UnitError::Os(err)) => return Err(win_error(interp, err)),
            }
        }

        if let Some((wbuf, step)) = decoded_step {
            out.push_str(&utf16_to_py_string(&wbuf));
            start += step;
            continue;
        }

        if !final_flag && remaining <= MAX_CHAR_BYTES {
            // Tail may be an incomplete multibyte sequence; leave unconsumed
            // bytes for the incremental caller to buffer.
            break;
        }

        let exc =
            make_unicode_decode_error(&enc_name, raw, start, start + 1, DECODE_ERR_REASON)?;
        let (rep, next_start) = invoke_decode_error(interp, errors, exc, n)?;
        out.push_str(&rep);
        start = next_start;
    }

    Ok((out, start))
}

pub(super) fn code_page_decode_impl(
    interp: &mut Interpreter,
    code_page: u32,
    input: &Value,
    errors: &str,
    final_flag: bool,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    if raw.is_empty() {
        return Ok(Value::tuple(vec![Value::string(""), Value::int(0)]));
    }
    if raw.len() > i32::MAX as usize {
        return Err(PyError::named("OverflowError", "bytes object is too long"));
    }

    let mut flags = if code_page == CP_UTF7 {
        0
    } else {
        MB_ERR_INVALID_CHARS
    };

    match mb_to_wide_chunk(code_page, &mut flags, &raw) {
        Ok(wbuf) => {
            let text = utf16_to_py_string(&wbuf);
            Ok(Value::tuple(vec![
                Value::string(text),
                Value::int(raw.len() as i64),
            ]))
        }
        Err(Win32UnitError::Unmapped) => {
            if final_flag && errors == "strict" {
                let enc_name = code_page_name(code_page);
                return Err(PyError::raised(make_unicode_decode_error(
                    &enc_name,
                    &raw,
                    0,
                    0,
                    DECODE_ERR_REASON,
                )?));
            }
            let (text, consumed) =
                decode_code_page_errors(interp, code_page, &mut flags, &raw, errors, final_flag)?;
            Ok(Value::tuple(vec![
                Value::string(text),
                Value::int(consumed as i64),
            ]))
        }
        Err(Win32UnitError::Os(err)) => Err(win_error(interp, err)),
    }
}

pub(super) fn mbcs_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    final_flag: bool,
) -> Result<Value> {
    code_page_decode_impl(interp, CP_ACP, input, errors, final_flag)
}

pub(super) fn oem_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    final_flag: bool,
) -> Result<Value> {
    code_page_decode_impl(interp, CP_OEMCP, input, errors, final_flag)
}
