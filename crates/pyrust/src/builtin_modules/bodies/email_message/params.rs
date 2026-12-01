//! The MIME parameter helpers of `Lib/email/message.py`: `_splitparam`,
//! `_formatparam`, `_parseparam` and `_unquotevalue`.

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    Sig, bind, call_global_attr, format_strs, global, is_tuple, length, lower, method, py_strip, s,
    sig, str_text, truthy, tuple,
};

const SPLITPARAM: Sig = sig("_splitparam", &["param"], 0);
const FORMATPARAM: Sig = sig("_formatparam", &["param", "value", "quote"], 2);
const PARSEPARAM: Sig = sig("_parseparam", &["s"], 0);
const UNQUOTEVALUE: Sig = sig("_unquotevalue", &["value"], 0);

/// The characters of `tspecials` (`[ \(\)<>@,;:\\"/\[\]\?=]`).
fn is_tspecial(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'('
            | b')'
            | b'<'
            | b'>'
            | b'@'
            | b','
            | b';'
            | b':'
            | b'\\'
            | b'"'
            | b'/'
            | b'['
            | b']'
            | b'?'
            | b'='
    )
}

/// `a, sep, b = text.partition(';')` with both sides stripped; `None` for
/// the second part when there is no `;`.
pub(super) fn splitparam_text(text: &str) -> (&str, Option<&str>) {
    match text.find(';') {
        None => (py_strip(text), None),
        Some(at) => (py_strip(&text[..at]), Some(py_strip(&text[at + 1..]))),
    }
}

/// `_parseparam(s)` on the text of `str(s)`.
pub(super) fn parseparam_text(text: &str) -> Vec<String> {
    let mut s = String::with_capacity(text.len() + 1);
    s.push(';');
    s.push_str(text);
    let mut s: &str = &s;
    let mut plist = Vec::new();
    while s.starts_with(';') {
        s = &s[1..];
        // Every delimiter is ASCII, so byte offsets stand in for the code
        // point indices of the source.
        let mut end = s.find(';');
        while let Some(at) = end
            && at > 0
            && odd_quotes(&s[..at])
        {
            end = s[at + 1..].find(';').map(|next| at + 1 + next);
        }
        let end = end.unwrap_or(s.len());
        let f = &s[..end];
        let item = match f.find('=') {
            Some(i) => {
                let mut joined = lower(py_strip(&f[..i])).into_owned();
                joined.push('=');
                joined.push_str(py_strip(&f[i + 1..]));
                py_strip(&joined).to_string()
            }
            None => py_strip(f).to_string(),
        };
        plist.push(item);
        s = &s[end..];
    }
    plist
}

/// `(s.count('"', 0, end) - s.count('\\"', 0, end)) % 2` for `s[:end]`.
fn odd_quotes(prefix: &str) -> bool {
    let quotes = prefix.matches('"').count();
    let escaped = prefix.matches("\\\"").count();
    (quotes - escaped) % 2 == 1
}

/// `_splitparam(param)`.
pub(super) fn splitparam(interp: &mut Interpreter, param: &Value) -> Result<(Value, Value)> {
    let text = str_text(interp, param)?;
    let (a, b) = splitparam_text(&text);
    Ok((Value::string(a), b.map_or_else(Value::none, Value::string)))
}

/// `_splitparam(param)[0].lower()`.
pub(super) fn splitparam_head_lower(interp: &mut Interpreter, param: &Value) -> Result<String> {
    let text = str_text(interp, param)?;
    Ok(lower(splitparam_text(&text).0).into_owned())
}

/// `_parseparam(s)` as a list of `str` values.
pub(super) fn parseparam(interp: &mut Interpreter, value: &Value) -> Result<Vec<String>> {
    let text = str_text(interp, value)?;
    Ok(parseparam_text(&text))
}

/// `value.encode('ascii')` succeeds.
fn encodes_as_ascii(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if let Some(text) = value.as_str() {
        return Ok(text.is_ascii());
    }
    let result = super::support::try_except(interp, "UnicodeEncodeError", |interp| {
        method(interp, value, "encode", &[s("ascii")])
    })?;
    Ok(result.is_ok())
}

/// `tspecials.search(value)` is truthy.
fn has_tspecials(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if let Some(text) = value.as_str() {
        return Ok(text.bytes().any(is_tspecial));
    }
    let pattern = global("tspecials")?;
    let found = method(interp, &pattern, "search", std::slice::from_ref(value))?;
    Ok(!found.is_none())
}

/// `param + '*'`.
fn starred(interp: &mut Interpreter, param: &Value) -> Result<Value> {
    super::support::concat(interp, param, &s("*"))
}

/// `_formatparam(param, value, quote)`.
pub(super) fn formatparam(
    interp: &mut Interpreter,
    param: &Value,
    value: &Value,
    quote: &Value,
) -> Result<Value> {
    if value.is_none() || length(interp, value)? <= 0 {
        return Ok(param.clone());
    }
    // A tuple is used for RFC 2231 encoded parameter values where items
    // are (charset, language, value).  charset is a string, not a Charset
    // instance.  RFC 2231 encoded values are never quoted, per RFC.
    if is_tuple(value) {
        let param = starred(interp, param)?;
        let items = super::support::items_of(interp, value)?;
        let get = |i: usize| items.get(i).cloned();
        let (Some(text), Some(charset), Some(language)) = (get(2), get(0), get(1)) else {
            // `value[2]` / `value[0]` / `value[1]` of a short tuple.
            return Err(crate::error::PyError::named(
                "IndexError",
                "tuple index out of range",
            ));
        };
        let encoded = call_global_attr(
            interp,
            "utils",
            "encode_rfc2231",
            &[text, charset, language],
        )?;
        return format_strs(interp, "%s=%s", vec![param, encoded]);
    }
    if !encodes_as_ascii(interp, value)? {
        let param = starred(interp, param)?;
        let encoded = call_global_attr(
            interp,
            "utils",
            "encode_rfc2231",
            &[value.clone(), s("utf-8"), s("")],
        )?;
        return format_strs(interp, "%s=%s", vec![param, encoded]);
    }
    // BAW: Please check this.  I think that if quote is set it should
    // force quoting even if not necessary.
    if truthy(interp, quote)? || has_tspecials(interp, value)? {
        let quoted = call_global_attr(interp, "utils", "quote", std::slice::from_ref(value))?;
        format_strs(interp, "%s=\"%s\"", vec![param.clone(), quoted])
    } else {
        format_strs(interp, "%s=%s", vec![param.clone(), value.clone()])
    }
}

/// `_unquotevalue(value)`.
pub(super) fn unquotevalue(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if is_tuple(value) {
        let items = super::support::items_of(interp, value)?;
        let get = |i: usize| items.get(i).cloned();
        let (Some(charset), Some(language), Some(text)) = (get(0), get(1), get(2)) else {
            return Err(crate::error::PyError::named(
                "IndexError",
                "tuple index out of range",
            ));
        };
        let unquoted = call_global_attr(interp, "utils", "unquote", &[text])?;
        return Ok(tuple(vec![charset, language, unquoted]));
    }
    call_global_attr(interp, "utils", "unquote", std::slice::from_ref(value))
}

// ---------------------------------------------------------------------------
// Module functions
// ---------------------------------------------------------------------------

pub(super) fn splitparam_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let param = bind(&SPLITPARAM, args)?.req(0);
    let (a, b) = splitparam(interp, &param)?;
    Ok(tuple(vec![a, b]))
}

pub(super) fn formatparam_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&FORMATPARAM, args)?;
    let param = b.req(0);
    let value = b.or_none(1);
    let quote = b.or(2, || Value::bool_(true));
    formatparam(interp, &param, &value, &quote)
}

pub(super) fn parseparam_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let value = bind(&PARSEPARAM, args)?.req(0);
    let plist = parseparam(interp, &value)?;
    Ok(Value::list(plist.into_iter().map(Value::string).collect()))
}

pub(super) fn unquotevalue_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let value = bind(&UNQUOTEVALUE, args)?.req(0);
    unquotevalue(interp, &value)
}
