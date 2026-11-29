//! Percent-quoting: `quote`, `quote_plus`, `quote_from_bytes`, the
//! `_Quoter` mapping and `_byte_quoter_factory`, and the unquoting side
//! (`unquote`, `unquote_plus`, `unquote_to_bytes`, `_unquote_impl`,
//! `_generate_unquoted_parts`).

use crate::builtin_modules::json::args::Sig;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::coerce::{decode, decode_data, encode, encode_text};
use super::support::{
    bind_args, builtin, bytes_like_of, bytes_of, call, call_builtin, call_global, contains,
    generation, global, is_bytearray, is_bytes, is_str, join, less, method, repr_of, sig, text_of,
    truthy, type_error, type_name,
};

const QUOTE: Sig = sig("quote", &["string", "safe", "encoding", "errors"], 3);
const QUOTE_PLUS: Sig = sig("quote_plus", &["string", "safe", "encoding", "errors"], 3);
const QUOTE_FROM_BYTES: Sig = sig("quote_from_bytes", &["bs", "safe"], 1);
const BYTE_QUOTER_FACTORY: Sig = sig("_byte_quoter_factory", &["safe"], 0);
const UNQUOTE: Sig = sig("unquote", &["string", "encoding", "errors"], 2);
const UNQUOTE_PLUS: Sig = sig("unquote_plus", &["string", "encoding", "errors"], 2);
const UNQUOTE_TO_BYTES: Sig = sig("unquote_to_bytes", &["string"], 0);
const UNQUOTE_IMPL: Sig = sig("_unquote_impl", &["string"], 0);
const GENERATE_UNQUOTED_PARTS: Sig = sig(
    "_generate_unquoted_parts",
    &["string", "encoding", "errors"],
    0,
);
const QUOTER_INIT: Sig = sig("_Quoter.__init__", &["self", "safe"], 0);
const QUOTER_REPR: Sig = sig("_Quoter.__repr__", &["self"], 0);
const QUOTER_MISSING: Sig = sig("_Quoter.__missing__", &["self", "b"], 0);

/// `_ALWAYS_SAFE_BYTES = bytes(_ALWAYS_SAFE)`: the frozenset's (ascending)
/// iteration order.
pub(super) const ALWAYS_SAFE_BYTES: &[u8] =
    b"-.0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyz~";

/// `_hexdig`.
pub(super) const HEXDIG: &str = "0123456789ABCDEFabcdef";

const UPPER_HEX: &[u8; 16] = b"0123456789ABCDEF";

// ---------------------------------------------------------------------------
// quote
// ---------------------------------------------------------------------------

/// `quote(string, safe='/', encoding=None, errors=None)`.
pub(super) fn quote_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&QUOTE, args)?;
    let string = b.take_or_none(0);
    let safe = b.take_or(1, || Value::string("/"));
    let encoding = b.take_or_none(2);
    let errors = b.take_or_none(3);
    quote(interp, string, safe, encoding, errors)
}

pub(super) fn quote(
    interp: &mut Interpreter,
    string: Value,
    safe: Value,
    encoding: Value,
    errors: Value,
) -> Result<Value> {
    let string = if is_str(&string) {
        if text_of(&string).is_some_and(|text| text.is_empty()) {
            return Ok(string);
        }
        let encoding = if encoding.is_none() {
            Value::string("utf-8")
        } else {
            encoding
        };
        let errors = if errors.is_none() {
            Value::string("strict")
        } else {
            errors
        };
        encode(interp, &string, &encoding, &errors)?
    } else {
        if !encoding.is_none() {
            return Err(type_error("quote() doesn't support 'encoding' for bytes"));
        }
        if !errors.is_none() {
            return Err(type_error("quote() doesn't support 'errors' for bytes"));
        }
        string
    };
    let pos = [string.clone(), safe.clone()];
    call_global(interp, "quote_from_bytes", &pos, &[], |interp| {
        quote_from_bytes(interp, &string, &safe)
    })
}

/// `quote_plus(string, safe='', encoding=None, errors=None)`.
pub(super) fn quote_plus_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&QUOTE_PLUS, args)?;
    let string = b.take_or_none(0);
    let safe = b.take_or(1, || Value::string(""));
    let encoding = b.take_or_none(2);
    let errors = b.take_or_none(3);
    quote_plus(interp, string, safe, encoding, errors)
}

pub(super) fn quote_plus(
    interp: &mut Interpreter,
    string: Value,
    safe: Value,
    encoding: Value,
    errors: Value,
) -> Result<Value> {
    // Check if ' ' in string, where string may either be a str or bytes.  If
    // there are no spaces, the regular quote will produce the right answer.
    let no_space = if let Some(text) = text_of(&string) {
        !text.contains(' ')
    } else if let Some(data) = bytes_of(&string) {
        !data.contains(&b' ')
    } else {
        false
    };
    if no_space {
        return call_quote(interp, string, safe, encoding, errors);
    }
    let space = if is_str(&safe) {
        Value::string(" ")
    } else {
        Value::bytes(vec![b' '])
    };
    let safe = super::support::add(interp, &safe, &space)?;
    let quoted = call_quote(interp, string, safe, encoding, errors)?;
    if let Some(text) = quoted.as_str() {
        return Ok(Value::string(text.replace(' ', "+")));
    }
    method(
        interp,
        &quoted,
        "replace",
        &[Value::string(" "), Value::string("+")],
    )
}

/// `quote(string, safe, encoding, errors)` through the module global.
fn call_quote(
    interp: &mut Interpreter,
    string: Value,
    safe: Value,
    encoding: Value,
    errors: Value,
) -> Result<Value> {
    let pos = [
        string.clone(),
        safe.clone(),
        encoding.clone(),
        errors.clone(),
    ];
    call_global(interp, "quote", &pos, &[], |interp| {
        quote(interp, string, safe, encoding, errors)
    })
}

/// `quote_from_bytes(bs, safe='/')`.
pub(super) fn quote_from_bytes_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&QUOTE_FROM_BYTES, args)?;
    let bs = b.take_or_none(0);
    let safe = b.take_or(1, || Value::string("/"));
    quote_from_bytes(interp, &bs, &safe)
}

pub(super) fn quote_from_bytes(
    interp: &mut Interpreter,
    bs: &Value,
    safe: &Value,
) -> Result<Value> {
    let Some(data) = bytes_like_of(bs) else {
        return Err(type_error("quote_from_bytes() expected bytes"));
    };
    if data.is_empty() {
        return Ok(Value::string(""));
    }
    let safe = normalize_safe(interp, safe)?;
    // if not bs.rstrip(_ALWAYS_SAFE_BYTES + safe): return bs.decode()
    let mut table = [false; 256];
    for &b in ALWAYS_SAFE_BYTES.iter().chain(safe.iter()) {
        table[usize::from(b)] = true;
    }
    if data.iter().all(|&b| table[usize::from(b)]) {
        return Ok(super::support::str_value(&data));
    }
    let safe_value = Value::bytes(safe);
    let factory = global("_byte_quoter_factory")?;
    let own_factory = factory.is_identical_to(&generation()?.quoter_factory);
    let quoter = call(interp, factory, &[safe_value])?;
    if own_factory {
        return Ok(Value::string(quote_with_table(&data, &table)));
    }
    let mut parts = Vec::with_capacity(data.len());
    for &b in &data {
        parts.push(call(interp, quoter.clone(), &[Value::int(i64::from(b))])?);
    }
    join(interp, "", parts)
}

/// `safe` as `quote_from_bytes` normalises it: ASCII bytes only.
fn normalize_safe(interp: &mut Interpreter, safe: &Value) -> Result<Vec<u8>> {
    if let Some(text) = text_of(safe) {
        // safe.encode('ascii', 'ignore')
        return Ok(text.bytes().filter(u8::is_ascii).collect());
    }
    // bytes([c for c in safe if c < 128])
    if let Some(data) = bytes_like_of(safe) {
        return Ok(data.into_iter().filter(u8::is_ascii).collect());
    }
    let items = interp.collect_iterable(safe)?;
    let limit = Value::int(128);
    let mut kept = Vec::new();
    for item in items {
        if less(interp, &item, &limit)? {
            kept.push(item);
        }
    }
    let all_small = kept
        .iter()
        .all(|item| matches!(item.kind(), ValueKind::Int(n) if (0..128).contains(&n)));
    if all_small {
        return Ok(kept
            .iter()
            .filter_map(|item| item.as_int().map(|n| n as u8))
            .collect());
    }
    let built = call_builtin(interp, "bytes", &[Value::list(kept)])?;
    Ok(bytes_of(&built).unwrap_or_default())
}

/// `''.join(map(quoter, bs))` for the default quoter.
fn quote_with_table(data: &[u8], table: &[bool; 256]) -> String {
    let mut out = String::with_capacity(data.len() * 3);
    for &b in data {
        if table[usize::from(b)] {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(UPPER_HEX[usize::from(b >> 4)]));
            out.push(char::from(UPPER_HEX[usize::from(b & 0xF)]));
        }
    }
    out
}

/// `_byte_quoter_factory(safe)` (the function `functools.lru_cache` wraps):
/// `_Quoter(safe).__getitem__`.
pub(super) fn byte_quoter_factory_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&BYTE_QUOTER_FACTORY, args)?;
    let safe = b.take_or_none(0);
    let quoter_class = global("_Quoter")?;
    let quoter = call(interp, quoter_class, &[safe])?;
    interp.get_attr(&quoter, "__getitem__")
}

// ---------------------------------------------------------------------------
// _Quoter
// ---------------------------------------------------------------------------

/// `_Quoter.__init__(self, safe)`: `self.safe = _ALWAYS_SAFE.union(safe)`.
pub(super) fn quoter_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&QUOTER_INIT, args)?;
    let this = b.take_or_none(0);
    let safe = b.take_or_none(1);
    let always_safe = global("_ALWAYS_SAFE")?;
    let union = method(interp, &always_safe, "union", &[safe])?;
    interp.assign_attr(this, "safe", union)?;
    Ok(Value::none())
}

/// `_Quoter.__repr__(self)`: `f"<Quoter {dict(self)!r}>"`.
pub(super) fn quoter_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&QUOTER_REPR, args)?;
    let this = b.take_or_none(0);
    let plain = call_builtin(interp, "dict", &[this])?;
    let shown = repr_of(interp, &plain)?;
    Ok(Value::string(format!("<Quoter {shown}>")))
}

/// `_Quoter.__missing__(self, b)`.
pub(super) fn quoter_missing(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&QUOTER_MISSING, args)?;
    let this = b.take_or_none(0);
    let byte = b.take_or_none(1);
    // Handle a cache miss. Store quoted string in cache and return.
    let safe = interp.get_attr(&this, "safe")?;
    let res = if contains(interp, &safe, &byte)? {
        call_builtin(interp, "chr", std::slice::from_ref(&byte))?
    } else {
        method(
            interp,
            &Value::string("%{:02X}"),
            "format",
            std::slice::from_ref(&byte),
        )?
    };
    method(interp, &this, "__setitem__", &[byte, res.clone()])?;
    Ok(res)
}

// ---------------------------------------------------------------------------
// unquote
// ---------------------------------------------------------------------------

/// The value of a two-digit hex escape.
fn hex_pair(pair: &[u8]) -> Option<u8> {
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    match pair {
        [hi, lo] => Some(digit(*hi)? << 4 | digit(*lo)?),
        _ => None,
    }
}

/// The `_unquote_impl` loop over bytes: `%XX` escapes decoded, anything else
/// kept.  `None` when there is no `%` at all (the input is returned as is).
fn unquote_bytes(data: &[u8]) -> Option<Vec<u8>> {
    if !data.contains(&b'%') {
        return None;
    }
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i] == b'%'
            && let Some(byte) = data.get(i + 1..i + 3).and_then(hex_pair)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(data[i]);
        i += 1;
    }
    Some(out)
}

/// `_unquote_impl(string)`: `bytes` or `bytearray`.
pub(super) fn unquote_impl(interp: &mut Interpreter, string: &Value) -> Result<Value> {
    if !truthy(interp, string)? {
        // Is it a string-like object?
        interp.get_attr(string, "split")?;
        return Ok(Value::bytes(Vec::new()));
    }
    if let Some(text) = text_of(string) {
        let encoded = encode_text(&text, "utf-8", "strict")?;
        let data = bytes_of(&encoded).unwrap_or_default();
        return Ok(match unquote_bytes(&data) {
            Some(out) => pyrust_builtins::bytearray::bytearray(out),
            None => encoded,
        });
    }
    if is_bytes(string) {
        let data = bytes_of(string).unwrap_or_default();
        return Ok(match unquote_bytes(&data) {
            Some(out) => pyrust_builtins::bytearray::bytearray(out),
            None => string.clone(),
        });
    }
    if is_bytearray(string) {
        let data = bytes_like_of(string).unwrap_or_default();
        if !data.contains(&b'%') {
            return Ok(string.clone());
        }
        // `_hextobyte[item[:2]]` with a `bytearray` key.
        return Err(type_error("unhashable type: 'bytearray'"));
    }
    // bits = string.split(b'%')
    let split = interp.get_attr(string, "split")?;
    let bits = call(interp, split, &[Value::bytes(vec![b'%'])])?;
    let bits = interp.collect_iterable(&bits)?;
    if bits.len() == 1 {
        return Ok(string.clone());
    }
    let mut parts = Vec::with_capacity(bits.len());
    for bit in &bits {
        match bytes_like_of(bit) {
            Some(data) => parts.push(data),
            None => {
                return Err(type_error(format!(
                    "a bytes-like object is required, not '{}'",
                    type_name(bit)
                )));
            }
        }
    }
    let joined = parts.join(&b'%');
    Ok(pyrust_builtins::bytearray::bytearray(
        unquote_bytes(&joined).unwrap_or(joined),
    ))
}

/// `_unquote_impl(string)`.
pub(super) fn unquote_impl_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&UNQUOTE_IMPL, args)?;
    let string = b.take_or_none(0);
    unquote_impl(interp, &string)
}

/// `unquote_to_bytes(string)`: `bytes(_unquote_impl(string))`.
pub(super) fn unquote_to_bytes_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&UNQUOTE_TO_BYTES, args)?;
    let string = b.take_or_none(0);
    unquote_to_bytes(interp, &string)
}

pub(super) fn unquote_to_bytes(interp: &mut Interpreter, string: &Value) -> Result<Value> {
    if let Some(text) = string.as_str() {
        let encoded = encode_text(text, "utf-8", "strict")?;
        let data = bytes_of(&encoded).unwrap_or_default();
        return Ok(match unquote_bytes(&data) {
            Some(out) => Value::bytes(out),
            None => encoded,
        });
    }
    if let ValueKind::Bytes(data) = string.kind() {
        return Ok(match unquote_bytes(data) {
            Some(out) => Value::bytes(out),
            None => string.clone(),
        });
    }
    let raw = unquote_impl(interp, string)?;
    if matches!(raw.kind(), ValueKind::Bytes(_)) {
        return Ok(raw);
    }
    match bytes_like_of(&raw) {
        Some(data) => Ok(Value::bytes(data)),
        None => call_builtin(interp, "bytes", &[raw]),
    }
}

/// The parts `_generate_unquoted_parts(string, encoding, errors)` yields:
/// non-ASCII runs kept, ASCII runs unquoted and decoded.
fn unquoted_parts(
    interp: &mut Interpreter,
    text: &str,
    encoding: &Value,
    errors: &Value,
) -> Result<Vec<Value>> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut previous_end = 0;
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii() {
            i += 1;
        }
        parts.push(super::support::str_value(&bytes[previous_end..start]));
        let run = &bytes[start..i];
        let unquoted = unquote_bytes(run).unwrap_or_else(|| run.to_vec());
        parts.push(decode_run(interp, unquoted, encoding, errors)?);
        previous_end = i;
    }
    parts.push(super::support::str_value(&bytes[previous_end..]));
    Ok(parts)
}

/// `_unquote_impl(run).decode(encoding, errors)`.
fn decode_run(
    interp: &mut Interpreter,
    data: Vec<u8>,
    encoding: &Value,
    errors: &Value,
) -> Result<Value> {
    if let (Some(enc), Some(err)) = (encoding.as_str(), errors.as_str()) {
        return decode_data(&data, enc, err);
    }
    decode(interp, &Value::bytes(data), encoding, errors)
}

/// `_generate_unquoted_parts(string, encoding, errors)`.
pub(super) fn generate_unquoted_parts_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&GENERATE_UNQUOTED_PARTS, args)?;
    let string = b.take_or_none(0);
    let encoding = b.take_or_none(1);
    let errors = b.take_or_none(2);
    let Some(text) = text_of(&string) else {
        return Err(regex_subject_error(&string));
    };
    let parts = unquoted_parts(interp, &text, &encoding, &errors)?;
    let iter = builtin(interp, "iter")?;
    call(interp, iter, &[Value::list(parts)])
}

/// The `TypeError` `re` raises for a subject that is not `str` / bytes-like.
fn regex_subject_error(value: &Value) -> crate::error::PyError {
    type_error(format!(
        "expected string or bytes-like object, got '{}'",
        type_name(value)
    ))
}

/// `unquote(string, encoding='utf-8', errors='replace')`.
pub(super) fn unquote_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&UNQUOTE, args)?;
    let string = b.take_or_none(0);
    let encoding = b.take_or(1, || Value::string("utf-8"));
    let errors = b.take_or(2, || Value::string("replace"));
    unquote(interp, &string, encoding, errors)
}

pub(super) fn unquote(
    interp: &mut Interpreter,
    string: &Value,
    encoding: Value,
    errors: Value,
) -> Result<Value> {
    if is_bytes(string) {
        let raw = unquote_impl(interp, string)?;
        return decode(interp, &raw, &encoding, &errors);
    }
    let text = match text_of(string) {
        Some(text) => {
            if !text.contains('%') {
                return Ok(string.clone());
            }
            text
        }
        None => {
            if !contains(interp, string, &Value::string("%"))? {
                // Is it a string-like object?
                interp.get_attr(string, "split")?;
                return Ok(string.clone());
            }
            return Err(regex_subject_error(string));
        }
    };
    let encoding = if encoding.is_none() {
        Value::string("utf-8")
    } else {
        encoding
    };
    let errors = if errors.is_none() {
        Value::string("replace")
    } else {
        errors
    };
    let parts = unquoted_parts(interp, &text, &encoding, &errors)?;
    join(interp, "", parts)
}

/// `unquote_plus(string, encoding='utf-8', errors='replace')`.
pub(super) fn unquote_plus_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&UNQUOTE_PLUS, args)?;
    let string = b.take_or_none(0);
    let encoding = b.take_or(1, || Value::string("utf-8"));
    let errors = b.take_or(2, || Value::string("replace"));
    unquote_plus(interp, &string, encoding, errors)
}

pub(super) fn unquote_plus(
    interp: &mut Interpreter,
    string: &Value,
    encoding: Value,
    errors: Value,
) -> Result<Value> {
    let string = match string.as_str() {
        Some(text) if !text.contains('+') => string.clone(),
        Some(text) => Value::string(text.replace('+', " ")),
        None => method(
            interp,
            string,
            "replace",
            &[Value::string("+"), Value::string(" ")],
        )?,
    };
    let pos = [string.clone(), encoding.clone(), errors.clone()];
    call_global(interp, "unquote", &pos, &[], |interp| {
        unquote(interp, &string, encoding, errors)
    })
}
