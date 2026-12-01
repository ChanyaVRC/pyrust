//! Payload handling of `Message`: `get_payload`, `set_payload`,
//! `set_charset`, and the decoders they use (`_decode_uu`, and `decode_b`
//! of `email._encoded_words`).

use crate::ast::BinaryOp;
use crate::builtin_modules::binascii::{a2b_base64_bytes, a2b_uu_bytes, binascii_error};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    Sig, attr, bind, bytes_of, call, call_global_attr, call_kw, contains, encode_ascii_se,
    getattr_opt, global, global_attr, is_list, is_str, isinstance, method, raise_builtin,
    raise_class, s, set_attr, sig, test, truthy, try_except,
};

const DECODE_UU: Sig = sig("_decode_uu", &["encoded"], 0);
const DECODE_B: Sig = sig("decode_b", &["encoded"], 0);
const GET_PAYLOAD: Sig = sig("Message.get_payload", &["self", "i", "decode"], 2);
const SET_PAYLOAD: Sig = sig("Message.set_payload", &["self", "payload", "charset"], 1);
const SET_CHARSET: Sig = sig("Message.set_charset", &["self", "charset"], 0);

// ---------------------------------------------------------------------------
// Pure decoders
// ---------------------------------------------------------------------------

/// The defects `decode_b` reports, by `email.errors` class name.
pub(super) const PADDING: &str = "InvalidBase64PaddingDefect";
pub(super) const CHARACTERS: &str = "InvalidBase64CharactersDefect";
pub(super) const LENGTH: &str = "InvalidBase64LengthDefect";

/// `email._encoded_words.decode_b(encoded)`: the decoded bytes (or the input
/// when it cannot be decoded) and the names of the defects found.
pub(super) fn decode_b_bytes(encoded: &[u8]) -> (Vec<u8>, Vec<&'static str>) {
    // First try encoding with validate=True, fixing the padding if needed.
    // This will succeed only if encoded includes no invalid characters.
    let pad_err = encoded.len() % 4;
    let mut padded = encoded.to_vec();
    if pad_err != 0 {
        padded.extend_from_slice(&b"==="[..4 - pad_err]);
    }
    if let Ok(value) = a2b_base64_bytes(&padded, true) {
        let defects = if pad_err != 0 {
            vec![PADDING]
        } else {
            Vec::new()
        };
        return (value, defects);
    }
    // Since we had correct padding, this is likely an invalid char error.
    //
    // The non-alphabet characters are ignored as far as padding goes, but
    // we don't know how many there are.  So try without adding padding to
    // see if it works.
    if let Ok(value) = a2b_base64_bytes(encoded, false) {
        return (value, vec![CHARACTERS]);
    }
    // Add as much padding as could possibly be necessary (extra padding is
    // ignored).
    let mut padded = encoded.to_vec();
    padded.extend_from_slice(b"==");
    if let Ok(value) = a2b_base64_bytes(&padded, false) {
        return (value, vec![CHARACTERS, PADDING]);
    }
    // This only happens when the encoded string's length is 1 more than a
    // multiple of 4, which is invalid.
    //
    // bpo-27397: Just return the encoded string since there's no way to
    // decode.
    (encoded.to_vec(), vec![LENGTH])
}

/// Whether `int(text, 8)` accepts the bytes `text` (CPython's
/// `PyLong_FromString` grammar for base 8).
pub(super) fn parses_as_octal(text: &[u8]) -> bool {
    let is_space = |b: &u8| matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
    let start = text.iter().position(|b| !is_space(b)).unwrap_or(text.len());
    let end = text
        .iter()
        .rposition(|b| !is_space(b))
        .map_or(start, |i| i + 1);
    let mut digits = &text[start..end.max(start)];
    if let Some((b'+' | b'-', rest)) = digits.split_first() {
        digits = rest;
    }
    if digits.len() >= 2 && digits[0] == b'0' && matches!(digits[1], b'o' | b'O') {
        digits = &digits[2..];
        // One underscore allowed here.
        if digits.first() == Some(&b'_') {
            digits = &digits[1..];
        }
    }
    if digits.is_empty() {
        return false;
    }
    let mut prev_underscore = true; // a leading underscore is not allowed
    for &b in digits {
        match b {
            b'0'..=b'7' => prev_underscore = false,
            b'_' if !prev_underscore => prev_underscore = true,
            _ => return false,
        }
    }
    !prev_underscore
}

/// `bytes.splitlines()` (`\n`, `\r` and `\r\n`, without the line ends).
fn split_lines(data: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'\n' => {
                lines.push(&data[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                lines.push(&data[start..i]);
                i += if data.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < data.len() {
        lines.push(&data[start..]);
    }
    lines
}

/// What `_decode_uu` raises.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum UuError {
    /// `ValueError(message)`.
    Value(&'static str),
    /// `binascii.Error(message)`.
    Binascii(String),
}

/// `_decode_uu(encoded)` for a bytes object.
pub(super) fn decode_uu_bytes(encoded: &[u8]) -> std::result::Result<Vec<u8>, UuError> {
    let mut decoded = Vec::new();
    let mut lines = split_lines(encoded).into_iter();
    let mut found = false;
    for line in lines.by_ref() {
        if let Some(rest) = line.strip_prefix(b"begin ") {
            let mode = rest.split(|b| *b == b' ').next().unwrap_or_default();
            if parses_as_octal(mode) {
                found = true;
                break;
            }
        }
    }
    if !found {
        return Err(UuError::Value("`begin` line not found"));
    }
    for line in lines {
        if line.is_empty() {
            return Err(UuError::Value("Truncated input"));
        }
        let stripped = strip_bytes(line, b" \t\r\n\x0c");
        if stripped == b"end" {
            break;
        }
        let decoded_line = match a2b_uu_bytes(line) {
            Ok(bytes) => bytes,
            Err(_) => {
                // Workaround for broken uuencoders by /Fredrik Lundh
                let nbytes = ((usize::from(line[0].wrapping_sub(32)) & 63) * 4 + 5) / 3;
                let cut = &line[..nbytes.min(line.len())];
                a2b_uu_bytes(cut).map_err(UuError::Binascii)?
            }
        };
        decoded.extend_from_slice(&decoded_line);
    }
    Ok(decoded)
}

/// `data.strip(chars)`.
fn strip_bytes<'a>(data: &'a [u8], chars: &[u8]) -> &'a [u8] {
    let start = data
        .iter()
        .position(|b| !chars.contains(b))
        .unwrap_or(data.len());
    let end = data
        .iter()
        .rposition(|b| !chars.contains(b))
        .map_or(start, |i| i + 1);
    &data[start..end.max(start)]
}

// ---------------------------------------------------------------------------
// Module functions
// ---------------------------------------------------------------------------

/// The bytes of a bytes-like argument (`bytes`, `bytearray`, `memoryview`).
fn bytes_arg(interp: &mut Interpreter, value: &Value, fname: &str) -> Result<Vec<u8>> {
    if let Some(data) = bytes_of(value) {
        return Ok(data.as_ref().clone());
    }
    let view = PyBytesLike::try_from_value_with_interp(interp, value, fname, "encoded")?;
    Ok(view.as_bytes().to_vec())
}

/// A `UuError` as the exception `_decode_uu` raises.
fn uu_error(interp: &mut Interpreter, error: UuError) -> PyError {
    match error {
        UuError::Value(message) => raise_builtin(interp, "ValueError", &[s(message)]),
        UuError::Binascii(message) => binascii_error(interp, message),
    }
}

pub(super) fn decode_uu_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let encoded = bind(&DECODE_UU, args)?.req(0);
    if is_str(&encoded) {
        // `line.startswith(b"begin ")` on a `str` line.
        let lines = method(interp, &encoded, "splitlines", &[])?;
        if super::support::length(interp, &lines)? == 0 {
            return Err(uu_error(interp, UuError::Value("`begin` line not found")));
        }
        return Err(super::support::type_error(
            "startswith first arg must be str or a tuple of str, not bytes",
        ));
    }
    let data = bytes_arg(interp, &encoded, "_decode_uu")?;
    match decode_uu_bytes(&data) {
        Ok(decoded) => Ok(Value::bytes(decoded)),
        Err(error) => Err(uu_error(interp, error)),
    }
}

/// `decode_b(encoded)` as `(value, [defects...])`.
fn decode_b_value(interp: &mut Interpreter, encoded: &[u8]) -> Result<(Value, Vec<Value>)> {
    let (value, names) = decode_b_bytes(encoded);
    let mut defects = Vec::with_capacity(names.len());
    for name in names {
        let class = global_attr(interp, "errors", name)?;
        defects.push(call(interp, class, &[])?);
    }
    Ok((Value::bytes(value), defects))
}

pub(super) fn decode_b_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let encoded = bind(&DECODE_B, args)?.req(0);
    let data = bytes_arg(interp, &encoded, "decode_b")?;
    let (value, defects) = decode_b_value(interp, &data)?;
    Ok(super::support::tuple(vec![value, Value::list(defects)]))
}

// ---------------------------------------------------------------------------
// Message methods
// ---------------------------------------------------------------------------

/// `UnboundLocalError` for the source's `bpayload` read before assignment.
fn unbound_bpayload(interp: &mut Interpreter) -> PyError {
    raise_builtin(
        interp,
        "UnboundLocalError",
        &[s(
            "cannot access local variable 'bpayload' where it is not associated with a value",
        )],
    )
}

/// `Message.get_payload(self, i=None, decode=False)`.
pub(super) fn get_payload(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_PAYLOAD, args)?;
    let this = b.req(0);
    let i = b.or_none(1);
    let decode = b.or(2, || Value::bool_(false));
    // Here is the logic table for this code, based on the email5.0.0 code:
    //   i     decode  is_multipart  result
    // ------  ------  ------------  ------------------------------
    //  None   True    True          None
    //   i     True    True          None
    //  None   False   True          _payload (a list)
    //   i     False   True          _payload element i (a Message)
    //   i     False   False         error (not a list)
    //   i     True    False         error (not a list)
    //  None   False   False         _payload
    //  None   True    False         _payload decoded (bytes)
    let multipart = method(interp, &this, "is_multipart", &[])?;
    if truthy(interp, &multipart)? {
        if truthy(interp, &decode)? {
            return Ok(Value::none());
        }
        let payload = attr(interp, &this, "_payload")?;
        if i.is_none() {
            return Ok(payload);
        }
        return super::support::getitem(interp, &payload, &i);
    }
    // For backward compatibility, Use isinstance and this error message
    // instead of the more logical is_multipart test.
    if !i.is_none() {
        let payload = attr(interp, &this, "_payload")?;
        if !is_list(&payload) {
            let kind = crate::interpreter::value_class(&payload);
            let message = super::support::format_strs(interp, "Expected list, got %s", vec![kind])?;
            return Err(raise_builtin(interp, "TypeError", &[message]));
        }
    }
    let payload = attr(interp, &this, "_payload")?;
    // cte might be a Header, so for now stringify it.
    let cte = {
        let value = method(
            interp,
            &this,
            "get",
            &[s("content-transfer-encoding"), s("")],
        )?;
        let text = super::support::str_text(interp, &value)?;
        super::support::lower(&text).into_owned()
    };
    // payload may be bytes here.
    if !truthy(interp, &decode)? {
        if is_str(&payload) {
            let has = call_global_attr(
                interp,
                "utils",
                "_has_surrogates",
                std::slice::from_ref(&payload),
            )?;
            if truthy(interp, &has)?
                && let Some(bpayload) = encode_ascii_se(interp, &payload)?
            {
                let decoded = try_except(interp, "LookupError", |interp| {
                    let charset = method(interp, &this, "get_param", &[s("charset"), s("ascii")])?;
                    method(interp, &bpayload, "decode", &[charset, s("replace")])
                })?;
                return match decoded {
                    Ok(text) => Ok(text),
                    Err(_) => method(interp, &bpayload, "decode", &[s("ascii"), s("replace")]),
                };
            }
        }
        return Ok(payload);
    }
    let bpayload = if is_str(&payload) {
        Some(match encode_ascii_se(interp, &payload)? {
            Some(bytes) => bytes,
            // This won't happen for RFC compliant messages (messages
            // containing only ASCII code points in the unicode input).
            // If it does happen, turn the string into bytes in a way
            // guaranteed not to fail.
            None => method(interp, &payload, "encode", &[s("raw-unicode-escape")])?,
        })
    } else {
        None
    };
    match cte.as_str() {
        "quoted-printable" => {
            let Some(bpayload) = bpayload else {
                return Err(unbound_bpayload(interp));
            };
            let data = bytes_arg(interp, &bpayload, "decodestring")?;
            Ok(Value::bytes(crate::builtin_modules::binascii::decode_qp(
                &data, false,
            )))
        }
        "base64" => {
            let Some(bpayload) = bpayload else {
                return Err(unbound_bpayload(interp));
            };
            // XXX: this is a bit of a hack; decode_b should probably be
            // factored out somewhere, but I haven't figured out where yet.
            let data = bytes_arg(interp, &bpayload, "decode_b")?;
            let joined: Vec<u8> = data
                .iter()
                .copied()
                .filter(|b| *b != b'\n' && *b != b'\r')
                .collect();
            let (value, defects) = decode_b_value(interp, &joined)?;
            for defect in defects {
                let policy = attr(interp, &this, "policy")?;
                method(interp, &policy, "handle_defect", &[this.clone(), defect])?;
            }
            Ok(value)
        }
        "x-uuencode" | "uuencode" | "uue" | "x-uue" => {
            let Some(bpayload) = bpayload else {
                return Err(unbound_bpayload(interp));
            };
            let data = bytes_arg(interp, &bpayload, "_decode_uu")?;
            match decode_uu_bytes(&data) {
                Ok(decoded) => Ok(Value::bytes(decoded)),
                // Some decoding problem.
                Err(_) => Ok(bpayload),
            }
        }
        _ => Ok(bpayload.unwrap_or(payload)),
    }
}

/// `hasattr(value, name)`, natively for an exact `str`.
fn has_method(interp: &mut Interpreter, value: &Value, name: &str) -> Result<bool> {
    if value.as_str().is_some() {
        return Ok(name == "encode");
    }
    if let crate::value::ValueKind::Bytes(_) = value.kind() {
        return Ok(name == "decode");
    }
    Ok(getattr_opt(interp, value, name)?.is_some())
}

/// `charset` as a `Charset` instance (`Charset(charset)` unless it is one).
fn as_charset(interp: &mut Interpreter, charset: Value) -> Result<Value> {
    let class = global("Charset")?;
    if isinstance(interp, &charset, &class)? {
        return Ok(charset);
    }
    call(interp, class, &[charset])
}

/// `Message.set_payload(self, payload, charset=None)`.
pub(super) fn set_payload(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_PAYLOAD, args)?;
    let this = b.req(0);
    let mut payload = b.req(1);
    let mut charset = b.or_none(2);
    if has_method(interp, &payload, "encode")? {
        if charset.is_none() {
            set_attr(interp, &this, "_payload", payload)?;
            return Ok(Value::none());
        }
        charset = as_charset(interp, charset)?;
        let output = attr(interp, &charset, "output_charset")?;
        payload = method(interp, &payload, "encode", &[output, s("surrogateescape")])?;
    }
    if has_method(interp, &payload, "decode")? {
        let text = method(
            interp,
            &payload,
            "decode",
            &[s("ascii"), s("surrogateescape")],
        )?;
        set_attr(interp, &this, "_payload", text)?;
    } else {
        set_attr(interp, &this, "_payload", payload)?;
    }
    if !charset.is_none() {
        method(interp, &this, "set_charset", &[charset])?;
    }
    Ok(Value::none())
}

/// `Message.set_charset(self, charset)`.
pub(super) fn set_charset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_CHARSET, args)?;
    let this = b.req(0);
    let charset = b.req(1);
    if charset.is_none() {
        method(interp, &this, "del_param", &[s("charset")])?;
        set_attr(interp, &this, "_charset", Value::none())?;
        return Ok(Value::none());
    }
    let charset = as_charset(interp, charset)?;
    set_attr(interp, &this, "_charset", charset.clone())?;
    if !contains(interp, &this, &s("MIME-Version"))? {
        method(interp, &this, "add_header", &[s("MIME-Version"), s("1.0")])?;
    }
    if !contains(interp, &this, &s("Content-Type"))? {
        let output = method(interp, &charset, "get_output_charset", &[])?;
        let add_header = attr(interp, &this, "add_header")?;
        call_kw(
            interp,
            add_header,
            &[s("Content-Type"), s("text/plain")],
            &[("charset", output)],
        )?;
    } else {
        let output = method(interp, &charset, "get_output_charset", &[])?;
        method(interp, &this, "set_param", &[s("charset"), output])?;
    }
    let output = method(interp, &charset, "get_output_charset", &[])?;
    if test(interp, &charset, BinaryOp::Ne, &output)? {
        let payload = attr(interp, &this, "_payload")?;
        let encoded = method(interp, &charset, "body_encode", &[payload])?;
        set_attr(interp, &this, "_payload", encoded)?;
    }
    if !contains(interp, &this, &s("Content-Transfer-Encoding"))? {
        let cte = method(interp, &charset, "get_body_encoding", &[])?;
        let applied = try_except(interp, "TypeError", |interp| {
            call(interp, cte.clone(), std::slice::from_ref(&this))
        })?;
        if applied.is_err() {
            // This 'if' is for backward compatibility, it allows unicode
            // through even though that won't work correctly if the
            // message is serialized.
            let mut payload = attr(interp, &this, "_payload")?;
            if truthy(interp, &payload)? {
                let encoded = try_except(interp, "UnicodeError", |interp| {
                    method(
                        interp,
                        &payload,
                        "encode",
                        &[s("ascii"), s("surrogateescape")],
                    )
                })?;
                payload = match encoded {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        let output = attr(interp, &charset, "output_charset")?;
                        method(interp, &payload, "encode", &[output])?
                    }
                };
            }
            let encoded = method(interp, &charset, "body_encode", &[payload])?;
            set_attr(interp, &this, "_payload", encoded)?;
            method(
                interp,
                &this,
                "add_header",
                &[s("Content-Transfer-Encoding"), cte],
            )?;
        }
    }
    Ok(Value::none())
}

/// `raise errors.<name>(*args)`.
pub(super) fn raise_email_error(interp: &mut Interpreter, name: &str, args: &[Value]) -> PyError {
    match global_attr(interp, "errors", name) {
        Ok(class) => raise_class(interp, class, args),
        Err(error) => error,
    }
}
