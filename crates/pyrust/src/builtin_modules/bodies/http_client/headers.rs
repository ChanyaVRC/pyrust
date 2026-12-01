//! The module-level helpers of `Lib/http/client.py` (`_encode`,
//! `_strip_ipv6_iface`, `_read_headers`, `_parse_header_lines`,
//! `parse_headers`), `HTTPMessage.getallmatchingheaders`, and native
//! scanners equivalent to the source's four regular expressions.
//!
//! The regexes stay module globals (`_is_legal_header_name`, ...) as in
//! CPython; the methods match exact `bytes` / `str` arguments with the
//! scanners below and call the globals for anything else, so the errors
//! for odd argument types are `re`'s.

use crate::builtin_modules::threading::args::{Sig, bind, sig};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::response::{is_blank_line, read_limited_line};
use super::support::{
    attr, call, call_builtin, default_message_class, eq, exc_is_builtin, global, gt, is_none,
    len_of, method, raise_from_none, raise_global, repr_of, truthy, try_except,
};

const ENCODE: Sig = sig("_encode", &["data", "name"], 1);
const STRIP_IPV6_IFACE: Sig = sig("_strip_ipv6_iface", &["enc_name"], 0);
const READ_HEADERS: Sig = sig("_read_headers", &["fp"], 0);
const PARSE_HEADER_LINES: Sig = sig("_parse_header_lines", &["header_lines", "_class"], 1);
const PARSE_HEADERS: Sig = sig("parse_headers", &["fp", "_class"], 1);
const GETALLMATCHINGHEADERS: Sig = sig("HTTPMessage.getallmatchingheaders", &["self", "name"], 0);

// ---------------------------------------------------------------------------
// The regular expressions
// ---------------------------------------------------------------------------

/// `rb'[^:\s][^:\r\n]*'` (`_is_legal_header_name`, a `fullmatch`).
pub(super) fn is_legal_header_name(name: &[u8]) -> bool {
    let Some((&first, rest)) = name.split_first() else {
        return false;
    };
    let first_ok = first != b':' && !matches!(first, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
    first_ok && !rest.iter().any(|&b| matches!(b, b':' | b'\r' | b'\n'))
}

/// `rb'\n(?![ \t])|\r(?![ \t\n])'` (`_is_illegal_header_value`, a `search`).
pub(super) fn is_illegal_header_value(value: &[u8]) -> bool {
    value.iter().enumerate().any(|(i, &b)| {
        let next = value.get(i + 1).copied();
        match b {
            b'\n' => !matches!(next, Some(b' ' | b'\t')),
            b'\r' => !matches!(next, Some(b' ' | b'\t' | b'\n')),
            _ => false,
        }
    })
}

/// The first character of `text` in `[\x00-\x20\x7f]`
/// (`_contains_disallowed_url_pchar_re`).
pub(super) fn disallowed_url_pchar(text: &str) -> Option<u8> {
    text.bytes().find(|&b| b <= 0x20 || b == 0x7f)
}

/// The first character of `text` in `[\x00-\x1f]`
/// (`_contains_disallowed_method_pchar_re`).
pub(super) fn disallowed_method_pchar(text: &str) -> Option<u8> {
    text.bytes().find(|&b| b <= 0x1f)
}

/// The source of the module's regex globals, compiled by `post_load_init`:
/// `(global name, pattern, is_bytes, method)`.
pub(super) const REGEX_GLOBALS: [(&str, &[u8], bool, &str); 4] = [
    (
        "_is_legal_header_name",
        b"[^:\\s][^:\\r\\n]*",
        true,
        "fullmatch",
    ),
    (
        "_is_illegal_header_value",
        b"\\n(?![ \\t])|\\r(?![ \\t\\n])",
        true,
        "search",
    ),
    (
        "_contains_disallowed_url_pchar_re",
        b"[\x00-\x20\x7f]",
        false,
        "",
    ),
    (
        "_contains_disallowed_method_pchar_re",
        b"[\x00-\x1f]",
        false,
        "",
    ),
];

// ---------------------------------------------------------------------------
// Module functions
// ---------------------------------------------------------------------------

/// `_encode(data, name='data')`: `data.encode("latin-1")` with a better
/// error message.
pub(super) fn encode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ENCODE, args)?;
    let data = b.req(0);
    let name = b.or(1, || Value::string("data"));
    encode_latin1(interp, &data, &name)
}

/// The body of `_encode(data, name)`.
pub(super) fn encode_latin1(interp: &mut Interpreter, data: &Value, name: &Value) -> Result<Value> {
    if let Some(text) = data.as_str()
        && text.bytes().all(|b| b < 0x80)
    {
        return Ok(Value::bytes(text.as_bytes().to_vec()));
    }
    try_except(
        interp,
        |interp| method(interp, data, "encode", &[Value::string("latin-1")]),
        |exc| exc_is_builtin(exc, "UnicodeEncodeError"),
        |interp, err, _| {
            let encoding = attr(interp, err, "encoding")?;
            let object = attr(interp, err, "object")?;
            let start = attr(interp, err, "start")?;
            let end = attr(interp, err, "end")?;
            let title = method(interp, name, "title", &[])?;
            let bad = {
                let key = call_builtin(interp, "slice", &[start.clone(), end.clone()])?;
                crate::builtin_modules::operator::getitem_value(interp, data.clone(), key)?
            };
            let reason = interp.eval_binary(
                Value::string(
                    "%s (%.20r) is not valid Latin-1. Use %s.encode('utf-8') \
                     if you want to send it encoded in UTF-8.",
                ),
                crate::ast::BinaryOp::Mod,
                Value::tuple(vec![title, bad, name.clone()]),
            )?;
            let error = match call_builtin(
                interp,
                "UnicodeEncodeError",
                &[encoding, object, start, end, reason],
            ) {
                Ok(exc) => PyError::raised(exc),
                Err(err) => err,
            };
            Err(raise_from_none(interp, error))
        },
    )
}

/// `_strip_ipv6_iface(enc_name)`: remove interface scope from IPv6 address.
pub(super) fn strip_ipv6_iface(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let enc_name = bind(&STRIP_IPV6_IFACE, args)?.req(0);
    strip_ipv6_iface_value(interp, &enc_name)
}

/// The body of `_strip_ipv6_iface(enc_name)`.
pub(super) fn strip_ipv6_iface_value(interp: &mut Interpreter, enc_name: &Value) -> Result<Value> {
    if let ValueKind::Bytes(bytes) = enc_name.kind() {
        let Some(percent) = bytes.iter().position(|&b| b == b'%') else {
            return Ok(enc_name.clone());
        };
        let head = &bytes[..percent];
        if !head.starts_with(b"[") {
            let head = Value::bytes(head.to_vec());
            return Err(assertion_error(interp, head));
        }
        let mut out = head.to_vec();
        out.push(b']');
        return Ok(Value::bytes(out));
    }
    // enc_name, percent, _ = enc_name.partition(b"%")
    let parts = method(
        interp,
        enc_name,
        "partition",
        &[Value::bytes(b"%".to_vec())],
    )?;
    let parts = interp.collect_iterable(&parts)?;
    let [head, percent, _rest] = <[Value; 3]>::try_from(parts).map_err(|items| {
        super::support::value_error(format!(
            "not enough values to unpack (expected 3, got {})",
            items.len()
        ))
    })?;
    if truthy(interp, &percent)? {
        let starts = method(interp, &head, "startswith", &[Value::bytes(b"[".to_vec())])?;
        if !truthy(interp, &starts)? {
            return Err(assertion_error(interp, head));
        }
        return interp.eval_binary(head, crate::ast::BinaryOp::Add, Value::bytes(b"]".to_vec()));
    }
    Ok(head)
}

/// `AssertionError(value)` (`assert cond, value`).
fn assertion_error(interp: &mut Interpreter, value: Value) -> PyError {
    match call_builtin(interp, "AssertionError", &[value]) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

/// `_read_headers(fp)`: the header lines up to and including the blank
/// line, limited by `_MAXLINE` and `_MAXHEADERS`.
pub(super) fn read_headers(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let fp = bind(&READ_HEADERS, args)?.req(0);
    read_headers_list(interp, &fp).map(Value::list)
}

pub(super) fn read_headers_list(interp: &mut Interpreter, fp: &Value) -> Result<Vec<Value>> {
    let mut headers = Vec::new();
    loop {
        let line = read_limited_line(interp, fp, "header line")?;
        headers.push(line.clone());
        let max_headers = global("_MAXHEADERS")?;
        if gt(interp, &Value::int(headers.len() as i64), &max_headers)? {
            let message = interp.eval_binary(
                Value::string("got more than %d headers"),
                crate::ast::BinaryOp::Mod,
                max_headers,
            )?;
            return Err(raise_global(interp, "HTTPException", &[message]));
        }
        if is_blank_line(interp, &line)? {
            break;
        }
    }
    Ok(headers)
}

/// `b''.join(header_lines).decode('iso-8859-1')`.
fn header_string(interp: &mut Interpreter, header_lines: &Value) -> Result<Value> {
    let mut joined: Option<Vec<u8>> = None;
    if let ValueKind::List(items) = header_lines.kind() {
        let mut out = Vec::new();
        let mut all_bytes = true;
        for item in items.iter() {
            match item.kind() {
                ValueKind::Bytes(bytes) => out.extend_from_slice(bytes.as_slice()),
                _ => {
                    all_bytes = false;
                    break;
                }
            }
        }
        if all_bytes {
            joined = Some(out);
        }
    }
    let joined = match joined {
        Some(bytes) => bytes,
        None => {
            let value = method(
                interp,
                &Value::bytes(Vec::new()),
                "join",
                std::slice::from_ref(header_lines),
            )?;
            super::support::bytes_like(interp, &value)?
        }
    };
    Ok(Value::string(super::support::latin1_text(&joined)))
}

/// `email.parser.Parser(_class=_class).parsestr(hstring)`.
fn parse_string(interp: &mut Interpreter, hstring: Value, class: Value) -> Result<Value> {
    let email = global("email")?;
    let parser_mod = attr(interp, &email, "parser")?;
    let parser_class = attr(interp, &parser_mod, "Parser")?;
    let parser = super::support::call_kw(interp, parser_class, &[], &[("_class", class)])?;
    method(interp, &parser, "parsestr", &[hstring])
}

/// `_parse_header_lines(header_lines, _class=HTTPMessage)`.
pub(super) fn parse_header_lines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&PARSE_HEADER_LINES, args)?;
    let header_lines = b.req(0);
    let class = class_arg(&mut b)?;
    let hstring = header_string(interp, &header_lines)?;
    parse_string(interp, hstring, class)
}

/// The `_class=HTTPMessage` argument (slot 1).
fn class_arg(b: &mut crate::builtin_modules::threading::args::Bound) -> Result<Value> {
    let mut given = true;
    let class = b.or(1, || {
        given = false;
        Value::none()
    });
    if given {
        Ok(class)
    } else {
        default_message_class()
    }
}

/// `parse_headers(fp, _class=HTTPMessage)`: parses only RFC 2822 headers
/// from a file pointer.
pub(super) fn parse_headers(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PARSE_HEADERS, args)?;
    let fp = b.req(0);
    let class = class_arg(&mut b)?;
    let read_headers = global("_read_headers")?;
    let headers = call(interp, read_headers, &[fp])?;
    let parse_header_lines = global("_parse_header_lines")?;
    call(interp, parse_header_lines, &[headers, class])
}

/// `HTTPMessage.getallmatchingheaders(self, name)`.
pub(super) fn getallmatchingheaders(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&GETALLMATCHINGHEADERS, args)?;
    let this = b.req(0);
    let name = b.req(1);
    let lowered = method(interp, &name, "lower", &[])?;
    let name = interp.eval_binary(lowered, crate::ast::BinaryOp::Add, Value::string(":"))?;
    let n = Value::int(len_of(interp, &name)?);
    let mut lst = Vec::new();
    let mut hit = false;
    let keys = method(interp, &this, "keys", &[])?;
    let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &keys)?;
    while let Some(line) = iter.next(interp)? {
        let head = slice_to(interp, &line, n.clone())?;
        let head = method(interp, &head, "lower", &[])?;
        if eq(interp, &head, &name)? {
            hit = true;
        } else {
            let first = slice_to(interp, &line, Value::int(1))?;
            let space = method(interp, &first, "isspace", &[])?;
            if !truthy(interp, &space)? {
                hit = false;
            }
        }
        if hit {
            lst.push(line);
        }
    }
    Ok(Value::list(lst))
}

/// `value[:stop]`.
fn slice_to(interp: &mut Interpreter, value: &Value, stop: Value) -> Result<Value> {
    let key = call_builtin(interp, "slice", &[Value::none(), stop])?;
    crate::builtin_modules::operator::getitem_value(interp, value.clone(), key)
}

// ---------------------------------------------------------------------------
// Validation helpers used by `HTTPConnection`
// ---------------------------------------------------------------------------

/// `match = <regex global>.search(text)`, as `Some(repr(match.group()))`.
pub(super) fn search_disallowed(
    interp: &mut Interpreter,
    text: &Value,
    global_name: &str,
    scan: fn(&str) -> Option<u8>,
) -> Result<Option<String>> {
    if let Some(s) = text.as_str() {
        return match scan(s) {
            Some(byte) => Ok(Some(repr_of(
                interp,
                &Value::string(char::from(byte).to_string()),
            )?)),
            None => Ok(None),
        };
    }
    let regex = global(global_name)?;
    let found = method(interp, &regex, "search", std::slice::from_ref(text))?;
    if is_none(&found) {
        return Ok(None);
    }
    let group = method(interp, &found, "group", &[])?;
    Ok(Some(repr_of(interp, &group)?))
}

/// `_is_legal_header_name(header)` is truthy.
pub(super) fn legal_header_name(interp: &mut Interpreter, header: &Value) -> Result<bool> {
    if let ValueKind::Bytes(bytes) = header.kind() {
        return Ok(is_legal_header_name(bytes.as_slice()));
    }
    let check = global("_is_legal_header_name")?;
    let found = call(interp, check, std::slice::from_ref(header))?;
    truthy(interp, &found)
}

/// `_is_illegal_header_value(value)` is truthy.
pub(super) fn illegal_header_value(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if let ValueKind::Bytes(bytes) = value.kind() {
        return Ok(is_illegal_header_value(bytes.as_slice()));
    }
    let check = global("_is_illegal_header_value")?;
    let found = call(interp, check, std::slice::from_ref(value))?;
    truthy(interp, &found)
}
