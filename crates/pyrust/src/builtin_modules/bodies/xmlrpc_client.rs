// `xmlrpc.client` module — 100% native-Rust Python 3.12 XML-RPC client and
// wire-format codec using PyRust's expanded macro toolkit (`pyrust_module!`,
// `exception`, `class`, `#[native_state]`, `#[varargs]`, `#[varkwargs]`,
// `PyBytesLike`, `link_class_bases` in `post_load_init`).
//
// Provides `Error`, `ProtocolError`, `ResponseError`, `Fault`, `Boolean`,
// `boolean`, `DateTime`, `Binary`, `WRAPPERS`, `Marshaller` (with `dispatch`
// and `dump_*` methods), `Unmarshaller` (with `dispatch` and `end_*` methods),
// `ExpatParser`, `FastParser`, `FastMarshaller`, `FastUnmarshaller`,
// `getparser`, `dumps`, `loads`, `escape`, `gzip_encode`, `gzip_decode`,
// `GzipDecodedResponse`, `Transport` (with `send_request`/`send_headers`/
// `send_content` hooks), `SafeTransport`, `ServerProxy`, `Server`,
// `MultiCall`, and `MultiCallIterator`.
//
// Reference: <https://docs.python.org/3/library/xmlrpc.client.html>

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBool, PyBytesLike, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr, value_class};
use crate::value::{PyDict, PyKey, PyModule, Value, ValueKind};

const MAXINT: i64 = 2_147_483_647;
const MININT: i64 = -2_147_483_648;
const DEFAULT_MAX_DECODE: i64 = 20_971_520;

// ── Shared helpers ───────────────────────────────────────────────────────────

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_args(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded = Vec::with_capacity(pos.len() + kw.len());
    for value in pos {
        expanded.push(ExpandedCallArg {
            name: None,
            value: value.clone(),
        });
    }
    for (name, value) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*name).to_string()),
            value: value.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(interp: &mut Interpreter, obj: &Value, name: &str, args: &[Value]) -> Result<Value> {
    let m = interp.get_attr(obj, name)?;
    call_pos(interp, m, args)
}

fn call_method_args(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let m = interp.get_attr(obj, name)?;
    call_args(interp, m, pos, kw)
}

fn get_attr_truthy(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let v = interp.get_attr(obj, name)?;
    interp.truthy_value(&v)
}

fn xc_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = interp.load_module("xmlrpc.client")?;
    interp.get_attr(&m, name)
}

fn is_instance_of_xc(interp: &mut Interpreter, val: &Value, cls_name: &str) -> Result<bool> {
    let cls = xc_attr(interp, cls_name)?;
    let res = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[val.clone(), cls],
    )?;
    interp.truthy_value(&res)
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if ch == '&' {
            let rest = &s[i + 1..];
            if let Some(semi) = rest.find(';') {
                let ent = &rest[..semi];
                let decoded: Option<char> = match ent {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                        u32::from_str_radix(&ent[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    _ if ent.starts_with('#') => {
                        ent[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(c) = decoded {
                    out.push(c);
                    let target_end = i + 1 + semi;
                    while let Some(&(next_i, _)) = chars.peek() {
                        chars.next();
                        if next_i == target_end {
                            break;
                        }
                    }
                    continue;
                }
            }
        }
        out.push(ch);
    }
    out
}

// ── Pure-Rust RFC 4648 Base64 codec ──────────────────────────────────────────

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode_raw(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(B64_TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_encode_mime(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let raw = base64_encode_raw(input);
    let mut out = String::with_capacity(raw.len() + raw.len() / 76 + 1);
    for chunk in raw.as_bytes().chunks(76) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
        out.push('\n');
    }
    out
}

fn base64_decode(input: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &b in input {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val: u32 = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => {
                return Err(PyError::named(
                    "ValueError",
                    format!("invalid base64 byte: {b}"),
                ));
            }
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

// ── ISO 8601 DateTime helpers ────────────────────────────────────────────────

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m_u = m as u64;
    let doy = (153 * (if m_u > 2 { m_u - 3 } else { m_u + 9 }) + 2) / 5 + (d as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn parse_iso8601_parts(s: &str) -> Option<(i64, i64, i64, i64, i64, i64)> {
    let s = s.trim();
    let (date_part, time_part) = s.split_once('T').or_else(|| s.split_once('t'))?;
    let date_digits: String = date_part.chars().filter(|c| c.is_ascii_digit()).collect();
    if date_digits.len() != 8 {
        return None;
    }
    let y: i64 = date_digits[0..4].parse().ok()?;
    let mo: i64 = date_digits[4..6].parse().ok()?;
    let d: i64 = date_digits[6..8].parse().ok()?;
    let time_clean = time_part
        .trim_end_matches(['Z', 'z'])
        .split(['+', '-', '.'])
        .next()
        .unwrap_or(time_part);
    let tparts: Vec<&str> = time_clean.split(':').collect();
    if tparts.len() != 3 {
        return None;
    }
    let hh: i64 = tparts[0].parse().ok()?;
    let mm: i64 = tparts[1].parse().ok()?;
    let ss: i64 = tparts[2].parse().ok()?;
    Some((y, mo, d, hh, mm, ss))
}

fn iso8601_format_datetime(interp: &mut Interpreter, value: &Value) -> Result<Option<String>> {
    if let (Ok(y), Ok(mo), Ok(d), Ok(h), Ok(mi), Ok(s)) = (
        interp.get_attr(value, "year"),
        interp.get_attr(value, "month"),
        interp.get_attr(value, "day"),
        interp.get_attr(value, "hour"),
        interp.get_attr(value, "minute"),
        interp.get_attr(value, "second"),
    ) && let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(s)) = (
        y.as_int(),
        mo.as_int(),
        d.as_int(),
        h.as_int(),
        mi.as_int(),
        s.as_int(),
    ) {
        return Ok(Some(format!("{y:04}{mo:02}{d:02}T{h:02}:{mi:02}:{s:02}")));
    }
    Ok(None)
}

fn strftime_impl(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let dt_mod = interp.load_module("datetime")?;
    let dt_cls = interp.get_attr(&dt_mod, "datetime")?;
    let is_dt = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[value.clone(), dt_cls],
    )?;
    if interp.truthy_value(&is_dt)?
        && let Some(formatted) = iso8601_format_datetime(interp, value)?
    {
        return Ok(formatted);
    }

    let time_mod = interp.load_module("time")?;
    let st_cls = interp.get_attr(&time_mod, "struct_time")?;
    let builtins = interp.load_module("builtins")?;
    let tuple_cls = interp.get_attr(&builtins, "tuple")?;
    let is_tup = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[value.clone(), Value::tuple(vec![tuple_cls, st_cls])],
    )?;
    let seq_val = if interp.truthy_value(&is_tup)? {
        value.clone()
    } else {
        let eq_zero = interp.eval_binary(value.clone(), BinaryOp::Eq, Value::int(0))?;
        let ts = if interp.truthy_value(&eq_zero)? {
            let time_fn = interp.get_attr(&time_mod, "time")?;
            call_pos(interp, time_fn, &[])?
        } else {
            value.clone()
        };
        let localtime_fn = interp.get_attr(&time_mod, "localtime")?;
        call_pos(interp, localtime_fn, &[ts])?
    };

    let items = interp.collect_iterable(&seq_val)?;
    if items.len() < 6 {
        return Err(PyError::named(
            "TypeError",
            "not enough arguments for format string",
        ));
    }
    let y = items[0].as_int().unwrap_or(0);
    let mo = items[1].as_int().unwrap_or(0);
    let d = items[2].as_int().unwrap_or(0);
    let h = items[3].as_int().unwrap_or(0);
    let mi = items[4].as_int().unwrap_or(0);
    let s = items[5].as_int().unwrap_or(0);
    Ok(format!("{y:04}{mo:02}{d:02}T{h:02}:{mi:02}:{s:02}"))
}

fn datetime_make_comparable(
    interp: &mut Interpreter,
    self_val: &Value,
    other: &Value,
) -> Result<(Value, Value)> {
    let my_val = interp.get_attr(self_val, "value")?;
    if is_instance_of_xc(interp, other, "DateTime")? {
        let o_val = interp.get_attr(other, "value")?;
        return Ok((my_val, o_val));
    }
    if let Ok(dt_mod) = interp.load_module("datetime")
        && let Ok(dt_cls) = interp.get_attr(&dt_mod, "datetime")
    {
        let is_dt = call_pos(
            interp,
            Value::builtin_function("isinstance"),
            &[other.clone(), dt_cls],
        )?;
        if interp.truthy_value(&is_dt)?
            && let Some(formatted) = iso8601_format_datetime(interp, other)?
        {
            return Ok((my_val, Value::string(formatted)));
        }
    }
    if other.as_str().is_some() {
        return Ok((my_val, other.clone()));
    }
    if let Ok(other_tt) = interp.get_attr(other, "timetuple") {
        let s_tt = call_method(interp, self_val, "timetuple", &[])?;
        let o_tt = call_pos(interp, other_tt, &[])?;
        return Ok((s_tt, o_tt));
    }
    Ok((self_val.clone(), Value::not_implemented()))
}

// ── Pure-Rust XML 1.0 Streaming Parser (ExpatParser) ─────────────────────────

struct ExpatParserState {
    target: Value,
    buffer: String,
}

fn parse_xml_attrs(attr_src: &str) -> Value {
    let mut dict = PyDict::default();
    let bytes = attr_src.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        let k_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = &attr_src[k_start..i];
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let v_start = i;
                while i < len && bytes[i] != quote {
                    i += 1;
                }
                let val = xml_unescape(&attr_src[v_start..i]);
                if i < len {
                    i += 1;
                }
                if !key.is_empty() {
                    dict.insert(PyKey::str_from(key), Value::string(val));
                }
            }
        }
    }
    Value::dict(dict)
}

fn parse_xml_document(interp: &mut Interpreter, target: &Value, xml: &str) -> Result<()> {
    let mut pos = 0usize;
    let bytes = xml.as_bytes();
    let len = bytes.len();

    while pos < len {
        if let Some(lt_rel) = xml[pos..].find('<') {
            if lt_rel > 0 {
                let text = xml_unescape(&xml[pos..pos + lt_rel]);
                call_method(interp, target, "data", &[Value::string(text)])?;
            }
            pos += lt_rel;
            if xml[pos..].starts_with("<!--") {
                let end = xml[pos + 4..]
                    .find("-->")
                    .ok_or_else(|| PyError::named("ValueError", "unclosed XML comment"))?;
                pos = pos + 4 + end + 3;
                continue;
            }
            if xml[pos..].starts_with("<![CDATA[") {
                let end = xml[pos + 9..]
                    .find("]]>")
                    .ok_or_else(|| PyError::named("ValueError", "unclosed XML CDATA"))?;
                let cdata = &xml[pos + 9..pos + 9 + end];
                call_method(interp, target, "data", &[Value::string(cdata)])?;
                pos = pos + 9 + end + 3;
                continue;
            }
            if xml[pos..].starts_with("<?") {
                let end = xml[pos + 2..]
                    .find("?>")
                    .ok_or_else(|| PyError::named("ValueError", "unclosed XML declaration"))?;
                pos = pos + 2 + end + 2;
                continue;
            }
            if xml[pos..].starts_with("<!") {
                let end = xml[pos + 2..]
                    .find('>')
                    .ok_or_else(|| PyError::named("ValueError", "unclosed XML directive"))?;
                pos = pos + 2 + end + 1;
                continue;
            }
            let gt_rel = xml[pos + 1..]
                .find('>')
                .ok_or_else(|| PyError::named("ValueError", "unclosed XML tag"))?;
            let inside = xml[pos + 1..pos + 1 + gt_rel].trim();
            pos = pos + 1 + gt_rel + 1;

            if let Some(close_name) = inside.strip_prefix('/') {
                let tag = close_name.trim();
                call_method(interp, target, "end", &[Value::string(tag)])?;
            } else {
                let (body, self_closing) = match inside.strip_suffix('/') {
                    Some(b) => (b.trim(), true),
                    None => (inside, false),
                };
                let (tag, attrs_src) = match body.find(|c: char| c.is_ascii_whitespace()) {
                    Some(idx) => (&body[..idx], &body[idx..]),
                    None => (body, ""),
                };
                let attrs = parse_xml_attrs(attrs_src);
                call_method(interp, target, "start", &[Value::string(tag), attrs])?;
                if self_closing {
                    call_method(interp, target, "end", &[Value::string(tag)])?;
                }
            }
        } else {
            let text = xml_unescape(&xml[pos..]);
            if !text.is_empty() {
                call_method(interp, target, "data", &[Value::string(text)])?;
            }
            break;
        }
    }
    Ok(())
}

// ── Unmarshaller dispatch helper ─────────────────────────────────────────────

fn unmarshaller_lookup_dispatch(
    interp: &mut Interpreter,
    self_val: &Value,
    tag: &str,
) -> Result<Option<Value>> {
    let dispatch = interp.get_attr(self_val, "dispatch")?;
    let sentinel = Value::none();
    let f = call_method(
        interp,
        &dispatch,
        "get",
        &[Value::string(tag), sentinel.clone()],
    )?;
    if !f.is_none() {
        return Ok(Some(f));
    }
    if let Some((_, short)) = tag.rsplit_once(':') {
        let f2 = call_method(interp, &dispatch, "get", &[Value::string(short), sentinel])?;
        if !f2.is_none() {
            return Ok(Some(f2));
        }
    }
    Ok(None)
}

// ── Client proxy / multicall state ───────────────────────────────────────────

struct MethodState {
    send: Value,
    name: String,
}

struct MultiCallMethodState {
    call_list: Value,
    name: String,
}

fn parse_xmlrpc_uri(uri: &str) -> Result<(String, String, String)> {
    let (scheme, rest) = if let Some(r) = uri.strip_prefix("http://") {
        ("http".to_string(), r)
    } else if let Some(r) = uri.strip_prefix("https://") {
        ("https".to_string(), r)
    } else {
        return Err(PyError::named("OSError", "unsupported XML-RPC protocol"));
    };
    let (host, handler) = match rest.find('/') {
        Some(idx) => (rest[..idx].to_string(), rest[idx..].to_string()),
        None => (rest.to_string(), "/RPC2".to_string()),
    };
    let handler = if handler.is_empty() {
        "/RPC2".to_string()
    } else {
        handler
    };
    Ok((scheme, host, handler))
}

fn is_py_error_instance(interp: &mut Interpreter, exc: &Value, cls: &Value) -> Result<bool> {
    let res = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[exc.clone(), cls.clone()],
    )?;
    interp.truthy_value(&res)
}

/// Wire module-level aliases, `WRAPPERS`, `GzipDecodedResponse` base class,
/// `Marshaller.dump_int`/`Marshaller.dispatch`, and `Unmarshaller.dispatch`.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let builtins = interp.load_module("builtins")?;
    let dt_mod = interp.load_module("datetime")?;
    let gzip_mod = interp.load_module("gzip")?;

    let bool_cls = interp.get_attr(&builtins, "bool")?;
    let int_cls = interp.get_attr(&builtins, "int")?;
    let float_cls = interp.get_attr(&builtins, "float")?;
    let str_cls = interp.get_attr(&builtins, "str")?;
    let bytes_cls = interp.get_attr(&builtins, "bytes")?;
    let bytearray_cls = interp.get_attr(&builtins, "bytearray")?;
    let tuple_cls = interp.get_attr(&builtins, "tuple")?;
    let list_cls = interp.get_attr(&builtins, "list")?;
    let dict_cls = interp.get_attr(&builtins, "dict")?;
    let none_type = call_pos(interp, Value::builtin_function("type"), &[Value::none()])?;
    let datetime_cls = interp.get_attr(&dt_mod, "datetime")?;
    let gzip_file_cls = interp.get_attr(&gzip_mod, "GzipFile")?;

    let (server_proxy, dt_cls, bin_cls, marshaller_val, unmarshaller_val, gzip_resp_val) = {
        let m = module.borrow();
        (
            m.attrs.get("ServerProxy").cloned(),
            m.attrs.get("DateTime").cloned(),
            m.attrs.get("Binary").cloned(),
            m.attrs.get("Marshaller").cloned(),
            m.attrs.get("Unmarshaller").cloned(),
            m.attrs.get("GzipDecodedResponse").cloned(),
        )
    };

    // Link GzipDecodedResponse -> gzip.GzipFile
    if let (Some(gdr), ValueKind::PyClass(gf_rc)) = (gzip_resp_val.as_ref(), gzip_file_cls.kind())
        && let ValueKind::PyClass(gdr_rc) = gdr.kind()
    {
        link_class_bases(gdr_rc, vec![Rc::clone(gf_rc)]);
    }

    // Wire module-level aliases and constants
    {
        let mut m = module.borrow_mut();
        if let Some(sp) = server_proxy {
            m.insert_attr("Server".to_string(), sp);
        }
        m.insert_attr("Boolean".to_string(), bool_cls.clone());
        m.insert_attr("boolean".to_string(), bool_cls.clone());
        if let (Some(dt), Some(bin)) = (dt_cls.clone(), bin_cls.clone()) {
            m.insert_attr("WRAPPERS".to_string(), Value::tuple(vec![dt, bin]));
        }
        m.insert_attr("FastParser".to_string(), Value::none());
        m.insert_attr("FastMarshaller".to_string(), Value::none());
        m.insert_attr("FastUnmarshaller".to_string(), Value::none());
        m.insert_attr("gzip".to_string(), gzip_mod);
        m.insert_attr("datetime".to_string(), datetime_cls.clone());
    }

    // Populate Marshaller.dump_int alias and Marshaller.dispatch
    if let Some(m_val) = marshaller_val.as_ref()
        && let ValueKind::PyClass(m_rc) = m_val.kind()
    {
        let dump_nil = interp.get_attr(m_val, "dump_nil")?;
        let dump_bool = interp.get_attr(m_val, "dump_bool")?;
        let dump_long = interp.get_attr(m_val, "dump_long")?;
        let dump_double = interp.get_attr(m_val, "dump_double")?;
        let dump_unicode = interp.get_attr(m_val, "dump_unicode")?;
        let dump_bytes = interp.get_attr(m_val, "dump_bytes")?;
        let dump_array = interp.get_attr(m_val, "dump_array")?;
        let dump_struct = interp.get_attr(m_val, "dump_struct")?;
        let dump_datetime = interp.get_attr(m_val, "dump_datetime")?;
        let dump_instance = interp.get_attr(m_val, "dump_instance")?;

        let dispatch = Value::dict(PyDict::default());
        let mut entries: Vec<(Value, Value)> = vec![
            (none_type, dump_nil),
            (bool_cls, dump_bool),
            (int_cls, dump_long.clone()),
            (float_cls, dump_double),
            (str_cls, dump_unicode),
            (bytes_cls, dump_bytes.clone()),
            (bytearray_cls, dump_bytes),
            (tuple_cls, dump_array.clone()),
            (list_cls, dump_array),
            (dict_cls, dump_struct),
            (datetime_cls, dump_datetime),
        ];
        if let Some(dt) = dt_cls {
            entries.push((dt, dump_instance.clone()));
        }
        if let Some(bin) = bin_cls {
            entries.push((bin, dump_instance.clone()));
        }
        entries.push((Value::string("_arbitrary_instance"), dump_instance));

        for (k, v) in entries {
            interp.dict_set_value(&dispatch, k, v)?;
        }

        {
            let mut cls = m_rc.borrow_mut();
            cls.attrs.insert("dump_int".to_string(), dump_long);
            cls.attrs.insert("dispatch".to_string(), dispatch);
        }
        m_rc.borrow().bump_mutation_version();
    }

    // Populate Unmarshaller.dispatch
    if let Some(u_val) = unmarshaller_val.as_ref()
        && let ValueKind::PyClass(u_rc) = u_val.kind()
    {
        let end_nil = interp.get_attr(u_val, "end_nil")?;
        let end_boolean = interp.get_attr(u_val, "end_boolean")?;
        let end_int = interp.get_attr(u_val, "end_int")?;
        let end_double = interp.get_attr(u_val, "end_double")?;
        let end_bigdecimal = interp.get_attr(u_val, "end_bigdecimal")?;
        let end_string = interp.get_attr(u_val, "end_string")?;
        let end_array = interp.get_attr(u_val, "end_array")?;
        let end_struct = interp.get_attr(u_val, "end_struct")?;
        let end_base64 = interp.get_attr(u_val, "end_base64")?;
        let end_date_time = interp.get_attr(u_val, "end_dateTime")?;
        let end_value = interp.get_attr(u_val, "end_value")?;
        let end_params = interp.get_attr(u_val, "end_params")?;
        let end_fault = interp.get_attr(u_val, "end_fault")?;
        let end_method_name = interp.get_attr(u_val, "end_methodName")?;

        let dispatch = Value::dict(PyDict::default());
        let entries: [(&str, Value); 21] = [
            ("nil", end_nil),
            ("boolean", end_boolean),
            ("i1", end_int.clone()),
            ("i2", end_int.clone()),
            ("i4", end_int.clone()),
            ("i8", end_int.clone()),
            ("int", end_int.clone()),
            ("biginteger", end_int),
            ("double", end_double.clone()),
            ("float", end_double),
            ("bigdecimal", end_bigdecimal),
            ("string", end_string.clone()),
            ("name", end_string),
            ("array", end_array),
            ("struct", end_struct),
            ("base64", end_base64),
            ("dateTime.iso8601", end_date_time),
            ("value", end_value),
            ("params", end_params),
            ("fault", end_fault),
            ("methodName", end_method_name),
        ];
        for (k, v) in entries {
            interp.dict_set_value(&dispatch, Value::string(k), v)?;
        }

        u_rc.borrow_mut()
            .attrs
            .insert("dispatch".to_string(), dispatch);
        u_rc.borrow().bump_mutation_version();
    }

    Ok(())
}

pyrust_module! {
    constants {
        "PARSE_ERROR" => Value::int(-32700),
        "SERVER_ERROR" => Value::int(-32600),
        "APPLICATION_ERROR" => Value::int(-32500),
        "SYSTEM_ERROR" => Value::int(-32400),
        "TRANSPORT_ERROR" => Value::int(-32300),
        "NOT_WELLFORMED_ERROR" => Value::int(-32700),
        "UNSUPPORTED_ENCODING" => Value::int(-32701),
        "INVALID_ENCODING_CHAR" => Value::int(-32702),
        "INVALID_XMLRPC" => Value::int(-32600),
        "METHOD_NOT_FOUND" => Value::int(-32601),
        "INVALID_METHOD_PARAMS" => Value::int(-32602),
        "INTERNAL_ERROR" => Value::int(-32603),
        "MAXINT" => Value::int(MAXINT),
        "MININT" => Value::int(MININT),
        "__version__" => Value::string("3.12"),
    }

    // ── Helper functions ─────────────────────────────────────────────────────

    fn escape(s: PyStr<'_>) -> Result<Value> {
        Ok(Value::string(xml_escape(&s.0)))
    }

    fn _strftime(value: PyValue) -> Result<Value> {
        Ok(Value::string(strftime_impl(_interp, &value.0)?))
    }

    fn _datetime(data: PyValue) -> Result<Value> {
        let dt_cls = xc_attr(_interp, "DateTime")?;
        let inst = call_pos(_interp, dt_cls, &[])?;
        call_method(_interp, &inst, "decode", &[data.0])?;
        Ok(inst)
    }

    fn _datetime_type(data: PyStr<'_>) -> Result<Value> {
        let dt_mod = _interp.load_module("datetime")?;
        let dt_cls = _interp.get_attr(&dt_mod, "datetime")?;
        call_method(
            _interp,
            &dt_cls,
            "strptime",
            &[
                Value::string(data.0.as_ref()),
                Value::string("%Y%m%dT%H:%M:%S"),
            ],
        )
    }

    fn _binary(data: PyValue) -> Result<Value> {
        let bin_cls = xc_attr(_interp, "Binary")?;
        let inst = call_pos(_interp, bin_cls, &[])?;
        call_method(_interp, &inst, "decode", &[data.0])?;
        Ok(inst)
    }

    fn gzip_encode(data: PyValue) -> Result<Value> {
        let gzip_mod = _interp.load_module("gzip")?;
        let io_mod = _interp.load_module("io")?;
        let bytes_io_cls = _interp.get_attr(&io_mod, "BytesIO")?;
        let f = call_pos(_interp, bytes_io_cls, &[])?;
        let gf_cls = _interp.get_attr(&gzip_mod, "GzipFile")?;
        let gzf = call_args(
            _interp,
            gf_cls,
            &[],
            &[
                ("mode", Value::string("wb")),
                ("fileobj", f.clone()),
                ("compresslevel", Value::int(1)),
            ],
        )?;
        let write_res = call_method(_interp, &gzf, "write", &[data.0]);
        let close_res = call_method(_interp, &gzf, "close", &[]);
        write_res?;
        close_res?;
        call_method(_interp, &f, "getvalue", &[])
    }

    fn gzip_decode(
        data: PyValue,
        #[default(OptionalArg::Omitted)] max_decode: OptValueRef<'_>,
    ) -> Result<Value> {
        let max_dec = match max_decode.as_value() {
            Some(v) => v.as_int().ok_or_else(|| {
                PyError::named("TypeError", "max_decode must be an integer")
            })?,
            None => DEFAULT_MAX_DECODE,
        };
        let gzip_mod = _interp.load_module("gzip")?;
        let io_mod = _interp.load_module("io")?;
        let bytes_io_cls = _interp.get_attr(&io_mod, "BytesIO")?;
        let bio = call_pos(_interp, bytes_io_cls, &[data.0])?;
        let gf_cls = _interp.get_attr(&gzip_mod, "GzipFile")?;
        let gzf = call_args(
            _interp,
            gf_cls,
            &[],
            &[("mode", Value::string("rb")), ("fileobj", bio)],
        )?;
        let read_res = if max_dec < 0 {
            call_method(_interp, &gzf, "read", &[])
        } else {
            call_method(_interp, &gzf, "read", &[Value::int(max_dec.saturating_add(1))])
        };
        let _ = call_method(_interp, &gzf, "close", &[]);
        let decoded = match read_res {
            Ok(v) => v,
            Err(err) => {
                let exc = _interp.materialize_pyerror(err)?;
                let builtins = _interp.load_module("builtins")?;
                let os_err = _interp.get_attr(&builtins, "OSError")?;
                if is_py_error_instance(_interp, &exc, &os_err)? {
                    return Err(PyError::named("ValueError", "invalid data"));
                }
                return Err(PyError::raised(exc));
            }
        };
        if max_dec >= 0 {
            let dec_len = call_pos(
                _interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&decoded),
            )?
            .as_int()
            .unwrap_or(0);
            if dec_len > max_dec {
                return Err(PyError::named(
                    "ValueError",
                    "max gzipped payload length exceeded",
                ));
            }
        }
        Ok(decoded)
    }

    // ── Exceptions ───────────────────────────────────────────────────────────

    exception Error;
    exception ResponseError(Error);

    class ProtocolError("Error") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            url: PyValue,
            errcode: PyValue,
            errmsg: PyValue,
            headers: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "url", url.0)?;
            _interp.assign_attr(self_val.0.clone(), "errcode", errcode.0)?;
            _interp.assign_attr(self_val.0.clone(), "errmsg", errmsg.0)?;
            _interp.assign_attr(self_val.0.clone(), "headers", headers.0)?;
            _interp.assign_attr(self_val.0.clone(), "args", Value::tuple(Vec::new()))?;
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls = value_class(self_val.0);
            let cname = _interp
                .get_attr(&cls, "__name__")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "ProtocolError".to_string());
            let url = _interp.get_attr(self_val.0, "url")?;
            let code = _interp.get_attr(self_val.0, "errcode")?;
            let msg = _interp.get_attr(self_val.0, "errmsg")?;
            let url_s = call_pos(_interp, Value::builtin_function("str"), &[url])?;
            let code_s = call_pos(_interp, Value::builtin_function("str"), &[code])?;
            let msg_s = call_pos(_interp, Value::builtin_function("str"), &[msg])?;
            Ok(Value::string(format!(
                "<{cname} for {}: {} {}>",
                url_s.as_str().unwrap_or_default(),
                code_s.as_str().unwrap_or_default(),
                msg_s.as_str().unwrap_or_default()
            )))
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "__repr__", &[])
        }
    }

    class Fault("Error") {
        #[allow(non_snake_case)]
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            faultCode: PyValue,
            faultString: PyValue,
            #[varkwargs] _extra: IndexMap<String, Value>,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "faultCode", faultCode.0)?;
            _interp.assign_attr(self_val.0.clone(), "faultString", faultString.0)?;
            _interp.assign_attr(self_val.0.clone(), "args", Value::tuple(Vec::new()))?;
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls = value_class(self_val.0);
            let cname = _interp
                .get_attr(&cls, "__name__")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "Fault".to_string());
            let code = _interp.get_attr(self_val.0, "faultCode")?;
            let msg = _interp.get_attr(self_val.0, "faultString")?;
            let code_s = call_pos(_interp, Value::builtin_function("str"), &[code])?;
            let msg_r = render_value_repr(_interp, &msg)?;
            Ok(Value::string(format!(
                "<{cname} {}: {msg_r}>",
                code_s.as_str().unwrap_or_default()
            )))
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "__repr__", &[])
        }
    }

    // ── GzipDecodedResponse ──────────────────────────────────────────────────

    class GzipDecodedResponse {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            response: PyValue,
        ) -> Result<Value> {
            let gzip_mod = _interp.load_module("gzip")?;
            let io_mod = _interp.load_module("io")?;
            let bytes_io_cls = _interp.get_attr(&io_mod, "BytesIO")?;
            let raw = call_method(_interp, &response.0, "read", &[])?;
            let bio = call_pos(_interp, bytes_io_cls, &[raw])?;
            _interp.assign_attr(self_val.0.clone(), "io", bio.clone())?;
            let gf_cls = _interp.get_attr(&gzip_mod, "GzipFile")?;
            let gf_init = _interp.get_attr(&gf_cls, "__init__")?;
            call_args(
                _interp,
                gf_init,
                std::slice::from_ref(self_val.0),
                &[("mode", Value::string("rb")), ("fileobj", bio)],
            )?;
            Ok(Value::none())
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let gzip_mod = _interp.load_module("gzip")?;
            let gf_cls = _interp.get_attr(&gzip_mod, "GzipFile")?;
            let gf_close = _interp.get_attr(&gf_cls, "close")?;
            let close_res = call_pos(_interp, gf_close, std::slice::from_ref(self_val.0));
            let io_res = _interp
                .get_attr(self_val.0, "io")
                .and_then(|bio| call_method(_interp, &bio, "close", &[]));
            close_res?;
            io_res?;
            Ok(Value::none())
        }
    }

    // ── DateTime & Binary ────────────────────────────────────────────────────

    class DateTime {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] value: OptValueRef<'_>,
        ) -> Result<Value> {
            let val = value
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::int(0));
            let iso = if let Some(s) = val.as_str() {
                s.to_string()
            } else {
                strftime_impl(_interp, &val)?
            };
            _interp.assign_attr(self_val.0.clone(), "value", Value::string(iso))?;
            Ok(Value::none())
        }

        fn make_comparable(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            let (s, o) = datetime_make_comparable(_interp, self_val.0, &other.0)?;
            Ok(Value::tuple(vec![s, o]))
        }

        fn __lt__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let (s, o) = datetime_make_comparable(_interp, self_val.0, &other.0)?;
            if matches!(o.kind(), ValueKind::NotImplemented) {
                return Ok(Value::not_implemented());
            }
            _interp.eval_binary(s, BinaryOp::Lt, o)
        }

        fn __le__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let (s, o) = datetime_make_comparable(_interp, self_val.0, &other.0)?;
            if matches!(o.kind(), ValueKind::NotImplemented) {
                return Ok(Value::not_implemented());
            }
            _interp.eval_binary(s, BinaryOp::Le, o)
        }

        fn __gt__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let (s, o) = datetime_make_comparable(_interp, self_val.0, &other.0)?;
            if matches!(o.kind(), ValueKind::NotImplemented) {
                return Ok(Value::not_implemented());
            }
            _interp.eval_binary(s, BinaryOp::Gt, o)
        }

        fn __ge__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let (s, o) = datetime_make_comparable(_interp, self_val.0, &other.0)?;
            if matches!(o.kind(), ValueKind::NotImplemented) {
                return Ok(Value::not_implemented());
            }
            _interp.eval_binary(s, BinaryOp::Ge, o)
        }

        fn __eq__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let (s, o) = datetime_make_comparable(_interp, self_val.0, &other.0)?;
            if matches!(o.kind(), ValueKind::NotImplemented) {
                return Ok(Value::not_implemented());
            }
            _interp.eval_binary(s, BinaryOp::Eq, o)
        }

        fn timetuple(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let val = _interp.get_attr(self_val.0, "value")?;
            let s = val.as_str().unwrap_or_default().to_string();
            let (y, mo, d, hh, mm, ss) = parse_iso8601_parts(&s).ok_or_else(|| {
                PyError::named(
                    "ValueError",
                    format!("time data {s:?} does not match format '%Y%m%dT%H:%M:%S'"),
                )
            })?;
            let days = days_from_civil(y, mo as u32, d as u32);
            let jan1 = days_from_civil(y, 1, 1);
            let wday = (days + 3).rem_euclid(7);
            let yday = (days - jan1) + 1;
            let time_mod = _interp.load_module("time")?;
            let st_cls = _interp.get_attr(&time_mod, "struct_time")?;
            let tup = Value::tuple(vec![
                Value::int(y),
                Value::int(mo),
                Value::int(d),
                Value::int(hh),
                Value::int(mm),
                Value::int(ss),
                Value::int(wday),
                Value::int(yday),
                Value::int(-1),
            ]);
            call_pos(_interp, st_cls, &[tup])
        }

        fn decode(#[positional_only] self_val: PyValueRef<'_>, data: PyValue) -> Result<Value> {
            let s = call_pos(_interp, Value::builtin_function("str"), &[data.0])?;
            let trimmed = s.as_str().unwrap_or_default().trim().to_string();
            _interp.assign_attr(self_val.0.clone(), "value", Value::string(trimmed))?;
            Ok(Value::none())
        }

        fn encode(#[positional_only] self_val: PyValueRef<'_>, out: PyValue) -> Result<Value> {
            let val = _interp
                .get_attr(self_val.0, "value")?
                .as_str()
                .unwrap_or_default()
                .to_string();
            call_method(
                _interp,
                &out.0,
                "write",
                &[Value::string("<value><dateTime.iso8601>")],
            )?;
            call_method(_interp, &out.0, "write", &[Value::string(val)])?;
            call_method(
                _interp,
                &out.0,
                "write",
                &[Value::string("</dateTime.iso8601></value>\n")],
            )?;
            Ok(Value::none())
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "value")
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls = value_class(self_val.0);
            let cname = _interp
                .get_attr(&cls, "__name__")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "DateTime".to_string());
            let val = _interp.get_attr(self_val.0, "value")?;
            let r = render_value_repr(_interp, &val)?;
            let id_val = call_pos(
                _interp,
                Value::builtin_function("id"),
                std::slice::from_ref(self_val.0),
            )?
            .as_int()
            .unwrap_or(0);
            Ok(Value::string(format!("<{cname} {r} at {id_val:#x}>")))
        }
    }

    class Binary {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] data: OptValueRef<'_>,
        ) -> Result<Value> {
            let bytes_val = match data.as_value() {
                None => Value::bytes(Vec::new()),
                Some(v) if v.is_none() => Value::bytes(Vec::new()),
                Some(v) => match v.kind() {
                    ValueKind::Bytes(_) => v.clone(),
                    _ => {
                        if let Some(ba) = pyrust_builtins::bytearray::as_bytearray_snapshot(v) {
                            Value::bytes(ba)
                        } else {
                            return Err(PyError::named(
                                "TypeError",
                                format!(
                                    "expected bytes or bytearray, not {}",
                                    crate::interpreter::value_type_name_str(v)
                                ),
                            ));
                        }
                    }
                },
            };
            _interp.assign_attr(self_val.0.clone(), "data", bytes_val)?;
            Ok(Value::none())
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let data = _interp.get_attr(self_val.0, "data")?;
            if let ValueKind::Bytes(b) = data.kind() {
                let s: String = b.iter().map(|&byte| byte as char).collect();
                return Ok(Value::string(s));
            }
            call_pos(_interp, Value::builtin_function("str"), &[data])
        }

        fn __eq__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            let my_data = _interp.get_attr(self_val.0, "data")?;
            let other_data = if is_instance_of_xc(_interp, &other.0, "Binary")? {
                _interp.get_attr(&other.0, "data")?
            } else {
                other.0
            };
            _interp.eval_binary(my_data, BinaryOp::Eq, other_data)
        }

        fn decode(#[positional_only] self_val: PyValueRef<'_>, data: PyValue) -> Result<Value> {
            let raw_bytes: Vec<u8> = match data.0.kind() {
                ValueKind::Bytes(b) => b.as_ref().clone(),
                ValueKind::Str(s) => s.as_bytes().to_vec(),
                _ => {
                    return Err(PyError::named(
                        "TypeError",
                        "Binary.decode() expects bytes or str",
                    ));
                }
            };
            let decoded = base64_decode(&raw_bytes)?;
            _interp.assign_attr(self_val.0.clone(), "data", Value::bytes(decoded))?;
            Ok(Value::none())
        }

        fn encode(#[positional_only] self_val: PyValueRef<'_>, out: PyValue) -> Result<Value> {
            let data = _interp.get_attr(self_val.0, "data")?;
            let bytes = match data.kind() {
                ValueKind::Bytes(b) => b.as_ref().clone(),
                _ => Vec::new(),
            };
            call_method(
                _interp,
                &out.0,
                "write",
                &[Value::string("<value><base64>\n")],
            )?;
            call_method(
                _interp,
                &out.0,
                "write",
                &[Value::string(base64_encode_mime(&bytes))],
            )?;
            call_method(
                _interp,
                &out.0,
                "write",
                &[Value::string("</base64></value>\n")],
            )?;
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls = value_class(self_val.0);
            let cname = _interp
                .get_attr(&cls, "__name__")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "Binary".to_string());
            let id_val = call_pos(
                _interp,
                Value::builtin_function("id"),
                std::slice::from_ref(self_val.0),
            )?
            .as_int()
            .unwrap_or(0);
            Ok(Value::string(format!("<{cname} object at {id_val:#x}>")))
        }
    }

    // ── Marshaller ───────────────────────────────────────────────────────────

    class Marshaller {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
            #[default(false.into())] allow_none: PyBool,
        ) -> Result<Value> {
            let enc = encoding.as_value().cloned().unwrap_or_else(Value::none);
            _interp.assign_attr(self_val.0.clone(), "memo", Value::dict(PyDict::default()))?;
            _interp.assign_attr(self_val.0.clone(), "data", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "encoding", enc)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "allow_none",
                Value::bool_(allow_none.0),
            )?;
            Ok(Value::none())
        }

        fn dumps(#[positional_only] self_val: PyValueRef<'_>, values: PyValue) -> Result<Value> {
            let out = Value::list(Vec::new());
            let write = _interp.get_attr(&out, "append")?;
            let dump = _interp.get_attr(self_val.0, "_Marshaller__dump")?;
            if is_instance_of_xc(_interp, &values.0, "Fault")? {
                call_pos(_interp, write.clone(), &[Value::string("<fault>\n")])?;
                let fc = _interp.get_attr(&values.0, "faultCode")?;
                let fs = _interp.get_attr(&values.0, "faultString")?;
                let mut d = PyDict::default();
                d.insert(PyKey::str_from("faultCode"), fc);
                d.insert(PyKey::str_from("faultString"), fs);
                call_pos(_interp, dump, &[Value::dict(d), write.clone()])?;
                call_pos(_interp, write, &[Value::string("</fault>\n")])?;
            } else {
                call_pos(_interp, write.clone(), &[Value::string("<params>\n")])?;
                let items = _interp.collect_iterable(&values.0)?;
                for v in items {
                    call_pos(_interp, write.clone(), &[Value::string("<param>\n")])?;
                    call_pos(_interp, dump.clone(), &[v, write.clone()])?;
                    call_pos(_interp, write.clone(), &[Value::string("</param>\n")])?;
                }
                call_pos(_interp, write, &[Value::string("</params>\n")])?;
            }
            call_method(_interp, &Value::string(""), "join", &[out])
        }

        #[py_name = "_Marshaller__dump"]
        fn __dump(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
            write: PyValue,
        ) -> Result<Value> {
            let dispatch = _interp.get_attr(self_val.0, "dispatch")?;
            let ty = call_pos(
                _interp,
                Value::builtin_function("type"),
                std::slice::from_ref(&value.0),
            )?;
            let f = match _interp.eval_index(&dispatch, ty.clone()) {
                Ok(func) => func,
                Err(err) => {
                    let exc = _interp.materialize_pyerror(err)?;
                    let builtins = _interp.load_module("builtins")?;
                    let key_err = _interp.get_attr(&builtins, "KeyError")?;
                    if !is_py_error_instance(_interp, &exc, &key_err)? {
                        return Err(PyError::raised(exc));
                    }
                    let ty_s = call_pos(
                        _interp,
                        Value::builtin_function("str"),
                        std::slice::from_ref(&ty),
                    )?;
                    let ty_str = ty_s.as_str().unwrap_or_default().to_string();
                    if _interp.get_attr(&value.0, "__dict__").is_err() {
                        return Err(PyError::named(
                            "TypeError",
                            format!("cannot marshal {ty_str} objects"),
                        ));
                    }
                    if let Ok(mro) = _interp.get_attr(&ty, "__mro__") {
                        for base_ty in _interp.collect_iterable(&mro)? {
                            let in_d = _interp.eval_binary(
                                base_ty,
                                BinaryOp::In,
                                dispatch.clone(),
                            )?;
                            if _interp.truthy_value(&in_d)? {
                                return Err(PyError::named(
                                    "TypeError",
                                    format!("cannot marshal {ty_str} objects"),
                                ));
                            }
                        }
                    }
                    _interp.eval_index(&dispatch, Value::string("_arbitrary_instance"))?
                }
            };
            call_pos(_interp, f, &[self_val.0.clone(), value.0, write.0])?;
            Ok(Value::none())
        }

        fn dump_nil(
            #[positional_only] self_val: PyValueRef<'_>,
            _value: PyValue,
            write: PyValue,
        ) -> Result<Value> {
            if !get_attr_truthy(_interp, self_val.0, "allow_none")? {
                return Err(PyError::named(
                    "TypeError",
                    "cannot marshal None unless allow_none is enabled",
                ));
            }
            call_pos(_interp, write.0, &[Value::string("<value><nil/></value>")])?;
            Ok(Value::none())
        }

        fn dump_bool(
            #[positional_only] _self: PyValueRef<'_>,
            value: PyValue,
            write: PyValue,
        ) -> Result<Value> {
            let b = _interp.truthy_value(&value.0)?;
            call_pos(_interp, write.0.clone(), &[Value::string("<value><boolean>")])?;
            call_pos(
                _interp,
                write.0.clone(),
                &[Value::string(if b { "1" } else { "0" })],
            )?;
            call_pos(_interp, write.0, &[Value::string("</boolean></value>\n")])?;
            Ok(Value::none())
        }

        fn dump_long(
            #[positional_only] _self: PyValueRef<'_>,
            value: PyValue,
            write: PyValue,
        ) -> Result<Value> {
            let gt_max = _interp.eval_binary(value.0.clone(), BinaryOp::Gt, Value::int(MAXINT))?;
            let lt_min = _interp.eval_binary(value.0.clone(), BinaryOp::Lt, Value::int(MININT))?;
            if _interp.truthy_value(&gt_max)? || _interp.truthy_value(&lt_min)? {
                return Err(PyError::named(
                    "OverflowError",
                    "int exceeds XML-RPC limits",
                ));
            }
            let as_int = call_pos(_interp, Value::builtin_function("int"), &[value.0])?;
            let s = call_pos(_interp, Value::builtin_function("str"), &[as_int])?;
            call_pos(_interp, write.0.clone(), &[Value::string("<value><int>")])?;
            call_pos(_interp, write.0.clone(), &[s])?;
            call_pos(_interp, write.0, &[Value::string("</int></value>\n")])?;
            Ok(Value::none())
        }

        fn dump_double(
            #[positional_only] _self: PyValueRef<'_>,
            value: PyValue,
            write: PyValue,
        ) -> Result<Value> {
            let s = render_value_repr(_interp, &value.0)?;
            call_pos(
                _interp,
                write.0.clone(),
                &[Value::string("<value><double>")],
            )?;
            call_pos(_interp, write.0.clone(), &[Value::string(s)])?;
            call_pos(_interp, write.0, &[Value::string("</double></value>\n")])?;
            Ok(Value::none())
        }

        fn dump_unicode(
            #[positional_only] _self: PyValueRef<'_>,
            value: PyValue,
            write: PyValue,
            #[default(OptionalArg::Omitted)] escape: OptValueRef<'_>,
        ) -> Result<Value> {
            let escaped = match escape.as_value() {
                Some(esc_fn) => call_pos(_interp, esc_fn.clone(), &[value.0])?,
                None => {
                    let s = value.0.as_str().ok_or_else(|| {
                        PyError::named("TypeError", "dump_unicode expects str")
                    })?;
                    Value::string(xml_escape(s))
                }
            };
            call_pos(
                _interp,
                write.0.clone(),
                &[Value::string("<value><string>")],
            )?;
            call_pos(_interp, write.0.clone(), &[escaped])?;
            call_pos(_interp, write.0, &[Value::string("</string></value>\n")])?;
            Ok(Value::none())
        }

        fn dump_bytes(
            #[positional_only] _self: PyValueRef<'_>,
            value: PyBytesLike<'_>,
            write: PyValue,
        ) -> Result<Value> {
            call_pos(
                _interp,
                write.0.clone(),
                &[Value::string("<value><base64>\n")],
            )?;
            call_pos(
                _interp,
                write.0.clone(),
                &[Value::string(base64_encode_mime(value.as_bytes()))],
            )?;
            call_pos(_interp, write.0, &[Value::string("</base64></value>\n")])?;
            Ok(Value::none())
        }

        fn dump_array(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
            write: PyValue,
        ) -> Result<Value> {
            let memo = _interp.get_attr(self_val.0, "memo")?;
            let id_val = call_pos(
                _interp,
                Value::builtin_function("id"),
                std::slice::from_ref(&value.0),
            )?;
            let in_memo = _interp.eval_binary(id_val.clone(), BinaryOp::In, memo.clone())?;
            if _interp.truthy_value(&in_memo)? {
                return Err(PyError::named(
                    "TypeError",
                    "cannot marshal recursive sequences",
                ));
            }
            _interp.dict_set_value(&memo, id_val.clone(), Value::none())?;
            let dump = _interp.get_attr(self_val.0, "_Marshaller__dump")?;
            call_pos(
                _interp,
                write.0.clone(),
                &[Value::string("<value><array><data>\n")],
            )?;
            let items = _interp.collect_iterable(&value.0)?;
            for v in items {
                call_pos(_interp, dump.clone(), &[v, write.0.clone()])?;
            }
            call_pos(_interp, write.0, &[Value::string("</data></array></value>\n")])?;
            call_method(_interp, &memo, "__delitem__", &[id_val])?;
            Ok(Value::none())
        }

        fn dump_struct(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
            write: PyValue,
            #[default(OptionalArg::Omitted)] escape: OptValueRef<'_>,
        ) -> Result<Value> {
            let memo = _interp.get_attr(self_val.0, "memo")?;
            let id_val = call_pos(
                _interp,
                Value::builtin_function("id"),
                std::slice::from_ref(&value.0),
            )?;
            let in_memo = _interp.eval_binary(id_val.clone(), BinaryOp::In, memo.clone())?;
            if _interp.truthy_value(&in_memo)? {
                return Err(PyError::named(
                    "TypeError",
                    "cannot marshal recursive dictionaries",
                ));
            }
            _interp.dict_set_value(&memo, id_val.clone(), Value::none())?;
            let dump = _interp.get_attr(self_val.0, "_Marshaller__dump")?;
            call_pos(
                _interp,
                write.0.clone(),
                &[Value::string("<value><struct>\n")],
            )?;
            let items_view = call_method(_interp, &value.0, "items", &[])?;
            let pairs = _interp.collect_iterable(&items_view)?;
            let builtins = _interp.load_module("builtins")?;
            let str_cls = _interp.get_attr(&builtins, "str")?;
            for pair in pairs {
                let kv = _interp.collect_iterable(&pair)?;
                let k = &kv[0];
                let v = &kv[1];
                call_pos(_interp, write.0.clone(), &[Value::string("<member>\n")])?;
                if !is_py_error_instance(_interp, k, &str_cls)? {
                    return Err(PyError::named("TypeError", "dictionary key must be string"));
                }
                let esc_k = match escape.as_value() {
                    Some(esc_fn) => call_pos(_interp, esc_fn.clone(), std::slice::from_ref(k))?,
                    None => Value::string(xml_escape(k.as_str().unwrap_or_default())),
                };
                let esc_k_s = esc_k.as_str().unwrap_or_default();
                call_pos(
                    _interp,
                    write.0.clone(),
                    &[Value::string(format!("<name>{esc_k_s}</name>\n"))],
                )?;
                call_pos(_interp, dump.clone(), &[v.clone(), write.0.clone()])?;
                call_pos(_interp, write.0.clone(), &[Value::string("</member>\n")])?;
            }
            call_pos(_interp, write.0, &[Value::string("</struct></value>\n")])?;
            call_method(_interp, &memo, "__delitem__", &[id_val])?;
            Ok(Value::none())
        }

        fn dump_datetime(
            #[positional_only] _self: PyValueRef<'_>,
            value: PyValue,
            write: PyValue,
        ) -> Result<Value> {
            let formatted = strftime_impl(_interp, &value.0)?;
            call_pos(
                _interp,
                write.0.clone(),
                &[Value::string("<value><dateTime.iso8601>")],
            )?;
            call_pos(_interp, write.0.clone(), &[Value::string(formatted)])?;
            call_pos(
                _interp,
                write.0,
                &[Value::string("</dateTime.iso8601></value>\n")],
            )?;
            Ok(Value::none())
        }

        fn dump_instance(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
            write: PyValue,
        ) -> Result<Value> {
            let wrappers = xc_attr(_interp, "WRAPPERS")?;
            let val_cls = _interp.get_attr(&value.0, "__class__")?;
            let in_wrappers = _interp.eval_binary(val_cls, BinaryOp::In, wrappers)?;
            if _interp.truthy_value(&in_wrappers)? {
                _interp.assign_attr(self_val.0.clone(), "write", write.0)?;
                let enc_res = call_method(
                    _interp,
                    &value.0,
                    "encode",
                    std::slice::from_ref(self_val.0),
                );
                let _ = _interp.delete_attr(self_val.0.clone(), "write");
                enc_res?;
            } else {
                let d = _interp.get_attr(&value.0, "__dict__")?;
                call_method(_interp, self_val.0, "dump_struct", &[d, write.0])?;
            }
            Ok(Value::none())
        }
    }

    // ── Unmarshaller ─────────────────────────────────────────────────────────

    class Unmarshaller {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(false.into())] use_datetime: PyBool,
            #[default(false.into())] use_builtin_types: PyBool,
        ) -> Result<Value> {
            let stack = Value::list(Vec::new());
            let append = _interp.get_attr(&stack, "append")?;
            _interp.assign_attr(self_val.0.clone(), "_type", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "_stack", stack)?;
            _interp.assign_attr(self_val.0.clone(), "_marks", Value::list(Vec::new()))?;
            _interp.assign_attr(self_val.0.clone(), "_data", Value::list(Vec::new()))?;
            _interp.assign_attr(self_val.0.clone(), "_value", Value::bool_(false))?;
            _interp.assign_attr(self_val.0.clone(), "_methodname", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "_encoding", Value::string("utf-8"))?;
            _interp.assign_attr(self_val.0.clone(), "append", append)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_use_datetime",
                Value::bool_(use_builtin_types.0 || use_datetime.0),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_use_bytes",
                Value::bool_(use_builtin_types.0),
            )?;
            Ok(Value::none())
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let resp_type = _interp.get_attr(self_val.0, "_type")?;
            let marks = _interp.get_attr(self_val.0, "_marks")?;
            if resp_type.is_none() || _interp.truthy_value(&marks)? {
                let re_cls = xc_attr(_interp, "ResponseError")?;
                let exc = call_pos(_interp, re_cls, &[])?;
                return Err(PyError::raised(exc));
            }
            let stack = _interp.get_attr(self_val.0, "_stack")?;
            if resp_type.as_str() == Some("fault") {
                let first = _interp.eval_index(&stack, Value::int(0))?;
                let fault_cls = xc_attr(_interp, "Fault")?;
                let mut kw_args: Vec<ExpandedCallArg> = Vec::new();
                if let Some(d) = first.as_dict() {
                    for (k, v) in d.iter() {
                        if let PyKey::Str(sv) = k
                            && let Some(ks) = sv.as_str()
                        {
                            kw_args.push(ExpandedCallArg {
                                name: Some(ks.to_string()),
                                value: v.clone(),
                            });
                        }
                    }
                }
                let exc = _interp.call_function_expanded(fault_cls, &kw_args)?;
                return Err(PyError::raised(exc));
            }
            let items = _interp.collect_iterable(&stack)?;
            Ok(Value::tuple(items))
        }

        fn getmethodname(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_methodname")
        }

        fn xml(
            #[positional_only] self_val: PyValueRef<'_>,
            encoding: PyValue,
            _standalone: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_encoding", encoding.0)?;
            Ok(Value::none())
        }

        fn start(
            #[positional_only] self_val: PyValueRef<'_>,
            tag: PyStr<'_>,
            _attrs: PyValue,
        ) -> Result<Value> {
            let short = tag.0.rsplit(':').next().unwrap_or(&tag.0);
            if short == "array" || short == "struct" {
                let stack = _interp.get_attr(self_val.0, "_stack")?;
                let slen = call_pos(_interp, Value::builtin_function("len"), &[stack])?;
                let marks = _interp.get_attr(self_val.0, "_marks")?;
                call_method(_interp, &marks, "append", &[slen])?;
            }
            _interp.assign_attr(self_val.0.clone(), "_data", Value::list(Vec::new()))?;
            if get_attr_truthy(_interp, self_val.0, "_value")? {
                let dispatch = _interp.get_attr(self_val.0, "dispatch")?;
                let in_d = _interp.eval_binary(Value::string(short), BinaryOp::In, dispatch)?;
                if !_interp.truthy_value(&in_d)? {
                    let re_cls = xc_attr(_interp, "ResponseError")?;
                    let msg = format!("unknown tag '{short}'");
                    let exc = call_pos(_interp, re_cls, &[Value::string(msg)])?;
                    return Err(PyError::raised(exc));
                }
            }
            _interp.assign_attr(
                self_val.0.clone(),
                "_value",
                Value::bool_(short == "value"),
            )?;
            Ok(Value::none())
        }

        fn data(#[positional_only] self_val: PyValueRef<'_>, text: PyValue) -> Result<Value> {
            let data = _interp.get_attr(self_val.0, "_data")?;
            call_method(_interp, &data, "append", &[text.0])?;
            Ok(Value::none())
        }

        fn end(#[positional_only] self_val: PyValueRef<'_>, tag: PyStr<'_>) -> Result<Value> {
            let Some(f) = unmarshaller_lookup_dispatch(_interp, self_val.0, &tag.0)? else {
                return Ok(Value::none());
            };
            let data_list = _interp.get_attr(self_val.0, "_data")?;
            let joined = call_method(_interp, &Value::string(""), "join", &[data_list])?;
            call_pos(_interp, f, &[self_val.0.clone(), joined])
        }

        fn end_dispatch(
            #[positional_only] self_val: PyValueRef<'_>,
            tag: PyStr<'_>,
            data: PyValue,
        ) -> Result<Value> {
            let Some(f) = unmarshaller_lookup_dispatch(_interp, self_val.0, &tag.0)? else {
                return Ok(Value::none());
            };
            call_pos(_interp, f, &[self_val.0.clone(), data.0])
        }

        fn end_nil(#[positional_only] self_val: PyValueRef<'_>, _data: PyValue) -> Result<Value> {
            call_method(_interp, self_val.0, "append", &[Value::none()])?;
            _interp.assign_attr(self_val.0.clone(), "_value", Value::int(0))?;
            Ok(Value::none())
        }

        fn end_boolean(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            let b = match data.0.as_str() {
                Some("0") => false,
                Some("1") => true,
                _ => {
                    return Err(PyError::named("TypeError", "bad boolean value"));
                }
            };
            call_method(_interp, self_val.0, "append", &[Value::bool_(b)])?;
            _interp.assign_attr(self_val.0.clone(), "_value", Value::int(0))?;
            Ok(Value::none())
        }

        fn end_int(#[positional_only] self_val: PyValueRef<'_>, data: PyValue) -> Result<Value> {
            let val = call_pos(_interp, Value::builtin_function("int"), &[data.0])?;
            call_method(_interp, self_val.0, "append", &[val])?;
            _interp.assign_attr(self_val.0.clone(), "_value", Value::int(0))?;
            Ok(Value::none())
        }

        fn end_double(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            let val = call_pos(_interp, Value::builtin_function("float"), &[data.0])?;
            call_method(_interp, self_val.0, "append", &[val])?;
            _interp.assign_attr(self_val.0.clone(), "_value", Value::int(0))?;
            Ok(Value::none())
        }

        fn end_bigdecimal(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            let dec_mod = _interp.load_module("decimal")?;
            let dec_cls = _interp.get_attr(&dec_mod, "Decimal")?;
            let val = call_pos(_interp, dec_cls, &[data.0])?;
            call_method(_interp, self_val.0, "append", &[val])?;
            _interp.assign_attr(self_val.0.clone(), "_value", Value::int(0))?;
            Ok(Value::none())
        }

        fn end_string(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            let enc = _interp.get_attr(self_val.0, "_encoding")?;
            let val = if _interp.truthy_value(&enc)? {
                call_method(_interp, &data.0, "decode", &[enc])?
            } else {
                data.0
            };
            call_method(_interp, self_val.0, "append", &[val])?;
            _interp.assign_attr(self_val.0.clone(), "_value", Value::int(0))?;
            Ok(Value::none())
        }

        fn end_array(
            #[positional_only] self_val: PyValueRef<'_>,
            _data: PyValue,
        ) -> Result<Value> {
            let marks = _interp.get_attr(self_val.0, "_marks")?;
            let mark = call_method(_interp, &marks, "pop", &[])?
                .as_int()
                .unwrap_or(0)
                .max(0) as usize;
            let stack = _interp.get_attr(self_val.0, "_stack")?;
            let mut items = _interp.collect_iterable(&stack)?;
            let tail = items.split_off(mark.min(items.len()));
            items.push(Value::list(tail));
            // Mutate _stack in place so self.append (bound to _stack.append) stays valid!
            call_method(_interp, &stack, "clear", &[])?;
            call_method(_interp, &stack, "extend", &[Value::list(items)])?;
            _interp.assign_attr(self_val.0.clone(), "_value", Value::int(0))?;
            Ok(Value::none())
        }

        fn end_struct(
            #[positional_only] self_val: PyValueRef<'_>,
            _data: PyValue,
        ) -> Result<Value> {
            let marks = _interp.get_attr(self_val.0, "_marks")?;
            let mark = call_method(_interp, &marks, "pop", &[])?
                .as_int()
                .unwrap_or(0)
                .max(0) as usize;
            let stack = _interp.get_attr(self_val.0, "_stack")?;
            let mut items = _interp.collect_iterable(&stack)?;
            let tail = items.split_off(mark.min(items.len()));
            let dict = Value::dict(PyDict::default());
            let mut i = 0;
            while i + 1 < tail.len() {
                _interp.dict_set_value(&dict, tail[i].clone(), tail[i + 1].clone())?;
                i += 2;
            }
            items.push(dict);
            call_method(_interp, &stack, "clear", &[])?;
            call_method(_interp, &stack, "extend", &[Value::list(items)])?;
            _interp.assign_attr(self_val.0.clone(), "_value", Value::int(0))?;
            Ok(Value::none())
        }

        fn end_base64(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            let bin_cls = xc_attr(_interp, "Binary")?;
            let bin_val = call_pos(_interp, bin_cls, &[])?;
            let encoded_ascii = call_method(&mut *_interp, &data.0, "encode", &[Value::string("ascii")])?;
            call_method(_interp, &bin_val, "decode", &[encoded_ascii])?;
            let out = if get_attr_truthy(_interp, self_val.0, "_use_bytes")? {
                _interp.get_attr(&bin_val, "data")?
            } else {
                bin_val
            };
            call_method(_interp, self_val.0, "append", &[out])?;
            _interp.assign_attr(self_val.0.clone(), "_value", Value::int(0))?;
            Ok(Value::none())
        }

        #[py_name = "end_dateTime"]
        fn end_date_time(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            let dt_cls = xc_attr(_interp, "DateTime")?;
            let dt_val = call_pos(_interp, dt_cls, &[])?;
            call_method(_interp, &dt_val, "decode", std::slice::from_ref(&data.0))?;
            let out = if get_attr_truthy(_interp, self_val.0, "_use_datetime")? {
                let dt_type_fn = xc_attr(_interp, "_datetime_type")?;
                call_pos(_interp, dt_type_fn, &[data.0])?
            } else {
                dt_val
            };
            call_method(_interp, self_val.0, "append", &[out])?;
            Ok(Value::none())
        }

        fn end_value(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            if get_attr_truthy(_interp, self_val.0, "_value")? {
                call_method(_interp, self_val.0, "end_string", &[data.0])?;
            }
            Ok(Value::none())
        }

        fn end_params(
            #[positional_only] self_val: PyValueRef<'_>,
            _data: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_type", Value::string("params"))?;
            Ok(Value::none())
        }

        fn end_fault(
            #[positional_only] self_val: PyValueRef<'_>,
            _data: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_type", Value::string("fault"))?;
            Ok(Value::none())
        }

        #[py_name = "end_methodName"]
        fn end_method_name(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
        ) -> Result<Value> {
            let enc = _interp.get_attr(self_val.0, "_encoding")?;
            let val = if _interp.truthy_value(&enc)? {
                call_method(_interp, &data.0, "decode", &[enc])?
            } else {
                data.0
            };
            _interp.assign_attr(self_val.0.clone(), "_methodname", val)?;
            _interp.assign_attr(self_val.0.clone(), "_type", Value::string("methodName"))?;
            Ok(Value::none())
        }
    }

    // ── ExpatParser ──────────────────────────────────────────────────────────

    #[native_state(ExpatParserState)]
    class ExpatParser {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            target: PyValue,
        ) -> Result<Value> {
            if let Ok(xml_fn) = _interp.get_attr(&target.0, "xml") {
                call_pos(_interp, xml_fn, &[Value::none(), Value::none()])?;
            }
            set_state(
                self_val.0,
                ExpatParserState {
                    target: target.0,
                    buffer: String::new(),
                },
            )?;
            Ok(Value::none())
        }

        fn feed(#[positional_only] self_val: PyValueRef<'_>, data: PyValue) -> Result<Value> {
            let chunk = match data.0.kind() {
                ValueKind::Str(s) => s.to_string(),
                ValueKind::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
                _ => {
                    return Err(PyError::named(
                        "TypeError",
                        "ExpatParser.feed() expects str or bytes",
                    ));
                }
            };
            with_state_mut(self_val.0, |st| {
                st.buffer.push_str(&chunk);
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (target, xml) = with_state_mut(self_val.0, |st| {
                Ok((st.target.clone(), std::mem::take(&mut st.buffer)))
            })?;
            parse_xml_document(_interp, &target, &xml)?;
            Ok(Value::none())
        }
    }

    fn getparser(
        #[default(false.into())] use_datetime: PyBool,
        #[default(false.into())] use_builtin_types: PyBool,
    ) -> Result<Value> {
        let u_cls = xc_attr(_interp, "Unmarshaller")?;
        let target = call_args(
            _interp,
            u_cls,
            &[],
            &[
                ("use_datetime", Value::bool_(use_datetime.0)),
                ("use_builtin_types", Value::bool_(use_builtin_types.0)),
            ],
        )?;
        let p_cls = xc_attr(_interp, "ExpatParser")?;
        let parser = call_pos(_interp, p_cls, std::slice::from_ref(&target))?;
        Ok(Value::tuple(vec![parser, target]))
    }

    fn dumps(
        params: PyValue,
        #[default(OptionalArg::Omitted)] methodname: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] methodresponse: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
        #[default(false.into())] allow_none: PyBool,
    ) -> Result<Value> {
        let is_fault = is_instance_of_xc(_interp, &params.0, "Fault")?;
        let is_tuple = matches!(params.0.kind(), ValueKind::Tuple(_));
        if !is_fault && !is_tuple {
            return Err(PyError::named(
                "AssertionError",
                "argument must be tuple or Fault instance",
            ));
        }
        let mut methodresp = match methodresponse.as_value() {
            Some(v) => _interp.truthy_value(v)?,
            None => false,
        };
        if is_fault {
            methodresp = true;
        } else if methodresp && is_tuple {
            let len = call_pos(
                _interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&params.0),
            )?
            .as_int()
            .unwrap_or(0);
            if len != 1 {
                return Err(PyError::named(
                    "AssertionError",
                    "response tuple must be a singleton",
                ));
            }
        }
        let enc_str = match encoding.as_value() {
            Some(v) if _interp.truthy_value(v)? => {
                let s = call_pos(_interp, Value::builtin_function("str"), std::slice::from_ref(v))?;
                s.as_str().unwrap_or("utf-8").to_string()
            }
            _ => "utf-8".to_string(),
        };
        let fast_m = xc_attr(_interp, "FastMarshaller")?;
        let marshaller = if _interp.truthy_value(&fast_m)? {
            call_pos(_interp, fast_m, &[Value::string(enc_str.clone())])?
        } else {
            let m_cls = xc_attr(_interp, "Marshaller")?;
            call_pos(
                _interp,
                m_cls,
                &[Value::string(enc_str.clone()), Value::bool_(allow_none.0)],
            )?
        };
        let data_val = call_method(_interp, &marshaller, "dumps", &[params.0])?;
        let data = data_val.as_str().unwrap_or_default();
        let xml_header = if enc_str != "utf-8" {
            format!("<?xml version='1.0' encoding='{enc_str}'?>\n")
        } else {
            "<?xml version='1.0'?>\n".to_string()
        };
        let out = if let Some(mval) = methodname.as_value()
            && _interp.truthy_value(mval)?
        {
            let mname = mval.as_str().unwrap_or_default();
            format!(
                "{xml_header}<methodCall>\n<methodName>{mname}</methodName>\n{data}</methodCall>\n"
            )
        } else if methodresp {
            format!("{xml_header}<methodResponse>\n{data}</methodResponse>\n")
        } else {
            data.to_string()
        };
        Ok(Value::string(out))
    }

    fn loads(
        data: PyValue,
        #[default(false.into())] use_datetime: PyBool,
        #[default(false.into())] use_builtin_types: PyBool,
    ) -> Result<Value> {
        let gp = xc_attr(_interp, "getparser")?;
        let pair = call_args(
            _interp,
            gp,
            &[],
            &[
                ("use_datetime", Value::bool_(use_datetime.0)),
                ("use_builtin_types", Value::bool_(use_builtin_types.0)),
            ],
        )?;
        let items = _interp.collect_iterable(&pair)?;
        let p = &items[0];
        let u = &items[1];
        call_method(_interp, p, "feed", &[data.0])?;
        call_method(_interp, p, "close", &[])?;
        let res = call_method(_interp, u, "close", &[])?;
        let mname = call_method(_interp, u, "getmethodname", &[])?;
        Ok(Value::tuple(vec![res, mname]))
    }

    // ── Transport, SafeTransport, ServerProxy, MultiCall ─────────────────────

    class Transport {
        constants {
            "user_agent" => Value::string("Python-xmlrpc/3.12"),
            "accept_gzip_encoding" => Value::bool_(true),
            "encode_threshold" => Value::none(),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(false.into())] use_datetime: PyBool,
            #[default(false.into())] use_builtin_types: PyBool,
            #[default(OptionalArg::Omitted)] headers: OptValueRef<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(
                self_val.0.clone(),
                "_use_datetime",
                Value::bool_(use_datetime.0),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_use_builtin_types",
                Value::bool_(use_builtin_types.0),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_connection",
                Value::tuple(vec![Value::none(), Value::none()]),
            )?;
            let hdrs = match headers.as_value() {
                Some(v) if !v.is_none() => Value::list(_interp.collect_iterable(v)?),
                _ => Value::list(Vec::new()),
            };
            _interp.assign_attr(self_val.0.clone(), "_headers", hdrs)?;
            _interp.assign_attr(self_val.0.clone(), "_extra_headers", Value::list(Vec::new()))?;
            Ok(Value::none())
        }

        fn request(
            #[positional_only] self_val: PyValueRef<'_>,
            host: PyValue,
            handler: PyStr<'_>,
            request_body: PyBytesLike<'_>,
            #[default(false.into())] verbose: PyBool,
        ) -> Result<Value> {
            let body_vec = request_body.as_bytes().to_vec();
            for i in 0..2 {
                match call_method(
                    _interp,
                    self_val.0,
                    "single_request",
                    &[
                        host.0.clone(),
                        Value::string(handler.0.as_ref()),
                        Value::bytes(body_vec.clone()),
                        Value::bool_(verbose.0),
                    ],
                ) {
                    Ok(v) => return Ok(v),
                    Err(err) => {
                        let exc = _interp.materialize_pyerror(err)?;
                        if i == 1 {
                            return Err(PyError::raised(exc));
                        }
                        let hc = _interp.load_module("http.client")?;
                        if let Ok(rd_cls) = _interp.get_attr(&hc, "RemoteDisconnected")
                            && is_py_error_instance(_interp, &exc, &rd_cls)?
                        {
                            continue;
                        }
                        let builtins = _interp.load_module("builtins")?;
                        let os_err = _interp.get_attr(&builtins, "OSError")?;
                        if is_py_error_instance(_interp, &exc, &os_err)?
                            && let Ok(eno) = _interp.get_attr(&exc, "errno")
                            && let Some(e_int) = eno.as_int()
                        {
                            let errno_mod = _interp.load_module("errno")?;
                            let mut retry = false;
                            for name in ["ECONNRESET", "ECONNABORTED", "EPIPE"] {
                                if let Ok(v) = _interp.get_attr(&errno_mod, name)
                                    && v.as_int() == Some(e_int)
                                {
                                    retry = true;
                                    break;
                                }
                            }
                            if retry {
                                continue;
                            }
                        }
                        return Err(PyError::raised(exc));
                    }
                }
            }
            Ok(Value::none())
        }

        fn single_request(
            #[positional_only] self_val: PyValueRef<'_>,
            host: PyValue,
            handler: PyStr<'_>,
            request_body: PyBytesLike<'_>,
            #[default(false.into())] verbose: PyBool,
        ) -> Result<Value> {
            let req_res: Result<Value> = (|| {
                let http_conn = call_method(
                    _interp,
                    self_val.0,
                    "send_request",
                    &[
                        host.0.clone(),
                        Value::string(handler.0.as_ref()),
                        Value::bytes(request_body.as_bytes().to_vec()),
                        Value::bool_(verbose.0),
                    ],
                )?;
                let resp = call_method(_interp, &http_conn, "getresponse", &[])?;
                let status = _interp.get_attr(&resp, "status")?.as_int().unwrap_or(0);
                if status == 200 {
                    _interp.assign_attr(
                        self_val.0.clone(),
                        "verbose",
                        Value::bool_(verbose.0),
                    )?;
                    let parsed = call_method(_interp, self_val.0, "parse_response", &[resp])?;
                    return Ok(Value::tuple(vec![Value::bool_(true), parsed]));
                }
                Ok(Value::tuple(vec![Value::bool_(false), resp]))
            })();

            let outcome = match req_res {
                Ok(v) => v,
                Err(err) => {
                    let exc = _interp.materialize_pyerror(err)?;
                    let fault_cls = xc_attr(_interp, "Fault")?;
                    if !is_py_error_instance(_interp, &exc, &fault_cls)? {
                        let _ = call_method(_interp, self_val.0, "close", &[]);
                    }
                    return Err(PyError::raised(exc));
                }
            };

            let pair = _interp.collect_iterable(&outcome)?;
            if _interp.truthy_value(&pair[0])? {
                return Ok(pair[1].clone());
            }

            let resp = &pair[1];
            if let Ok(cl) = call_method(
                _interp,
                resp,
                "getheader",
                &[Value::string("content-length"), Value::string("")],
            ) && _interp.truthy_value(&cl)?
            {
                let _ = call_method(_interp, resp, "read", &[]);
            }
            let status = _interp.get_attr(resp, "status")?;
            let reason = _interp.get_attr(resp, "reason")?;
            let raw_hdrs = call_method(_interp, resp, "getheaders", &[])
                .unwrap_or_else(|_| Value::list(Vec::new()));
            let hdrs_dict = call_pos(_interp, Value::builtin_function("dict"), &[raw_hdrs])
                .unwrap_or_else(|_| Value::dict(PyDict::default()));
            let host_str = host.0.as_str().unwrap_or_default();
            let pe_cls = xc_attr(_interp, "ProtocolError")?;
            let exc = call_pos(
                _interp,
                pe_cls,
                &[
                    Value::string(format!("{host_str}{}", handler.0)),
                    status,
                    reason,
                    hdrs_dict,
                ],
            )?;
            Err(PyError::raised(exc))
        }

        fn getparser(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let use_dt = _interp.get_attr(self_val.0, "_use_datetime")?;
            let use_bt = _interp.get_attr(self_val.0, "_use_builtin_types")?;
            let gp = xc_attr(_interp, "getparser")?;
            call_args(
                _interp,
                gp,
                &[],
                &[("use_datetime", use_dt), ("use_builtin_types", use_bt)],
            )
        }

        fn get_host_info(
            #[positional_only] _self: PyValueRef<'_>,
            host: PyValue,
        ) -> Result<Value> {
            let mut x509 = Value::dict(PyDict::default());
            let host_str = if matches!(host.0.kind(), ValueKind::Tuple(_)) {
                let parts = _interp.collect_iterable(&host.0)?;
                let h = parts
                    .first()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                if let Some(x) = parts.get(1) {
                    x509 = x.clone();
                }
                h
            } else {
                host.0.as_str().unwrap_or_default().to_string()
            };
            let mut extra_headers: Vec<Value> = Vec::new();
            let clean_host = if let Some((auth, h)) = host_str.rsplit_once('@') {
                let b64 = base64_encode_raw(auth.as_bytes());
                extra_headers.push(Value::tuple(vec![
                    Value::string("Authorization"),
                    Value::string(format!("Basic {b64}")),
                ]));
                h.to_string()
            } else {
                host_str
            };
            Ok(Value::tuple(vec![
                Value::string(clean_host),
                Value::list(extra_headers),
                x509,
            ]))
        }

        fn make_connection(
            #[positional_only] self_val: PyValueRef<'_>,
            host: PyValue,
        ) -> Result<Value> {
            let cur_conn = _interp.get_attr(self_val.0, "_connection")?;
            if _interp.truthy_value(&cur_conn)? {
                let parts = _interp.collect_iterable(&cur_conn)?;
                if parts.len() >= 2 {
                    let eq = _interp.eval_binary(host.0.clone(), BinaryOp::Eq, parts[0].clone())?;
                    if _interp.truthy_value(&eq)? {
                        return Ok(parts[1].clone());
                    }
                }
            }
            let info = call_method(
                _interp,
                self_val.0,
                "get_host_info",
                std::slice::from_ref(&host.0),
            )?;
            let parts = _interp.collect_iterable(&info)?;
            let chost = parts[0].clone();
            let extra_headers = parts[1].clone();
            _interp.assign_attr(self_val.0.clone(), "_extra_headers", extra_headers)?;
            let hc = _interp.load_module("http.client")?;
            let conn_cls = _interp.get_attr(&hc, "HTTPConnection")?;
            let conn = call_pos(_interp, conn_cls, &[chost])?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_connection",
                Value::tuple(vec![host.0, conn.clone()]),
            )?;
            Ok(conn)
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let conn_pair = _interp.get_attr(self_val.0, "_connection")?;
            let parts = _interp.collect_iterable(&conn_pair)?;
            if parts.len() >= 2 && _interp.truthy_value(&parts[1])? {
                _interp.assign_attr(
                    self_val.0.clone(),
                    "_connection",
                    Value::tuple(vec![Value::none(), Value::none()]),
                )?;
                call_method(_interp, &parts[1], "close", &[])?;
            }
            Ok(Value::none())
        }

        fn send_request(
            #[positional_only] self_val: PyValueRef<'_>,
            host: PyValue,
            handler: PyStr<'_>,
            request_body: PyValue,
            debug: PyBool,
        ) -> Result<Value> {
            let connection = call_method(_interp, self_val.0, "make_connection", &[host.0])?;
            let hdrs_attr = _interp.get_attr(self_val.0, "_headers")?;
            let mut hdr_items = _interp.collect_iterable(&hdrs_attr)?;
            let extra_attr = _interp.get_attr(self_val.0, "_extra_headers")?;
            let extra = _interp.collect_iterable(&extra_attr)?;
            hdr_items.extend(extra);
            if debug.0 {
                call_method(_interp, &connection, "set_debuglevel", &[Value::int(1)])?;
            }
            let accept_gzip = get_attr_truthy(_interp, self_val.0, "accept_gzip_encoding")?;
            let gzip_val = xc_attr(_interp, "gzip")?;
            if accept_gzip && _interp.truthy_value(&gzip_val)? {
                call_method_args(
                    _interp,
                    &connection,
                    "putrequest",
                    &[Value::string("POST"), Value::string(handler.0.as_ref())],
                    &[("skip_accept_encoding", Value::bool_(true))],
                )?;
                hdr_items.push(Value::tuple(vec![
                    Value::string("Accept-Encoding"),
                    Value::string("gzip"),
                ]));
            } else {
                call_method(
                    _interp,
                    &connection,
                    "putrequest",
                    &[Value::string("POST"), Value::string(handler.0.as_ref())],
                )?;
            }
            hdr_items.push(Value::tuple(vec![
                Value::string("Content-Type"),
                Value::string("text/xml"),
            ]));
            let ua = _interp.get_attr(self_val.0, "user_agent")?;
            hdr_items.push(Value::tuple(vec![Value::string("User-Agent"), ua]));
            call_method(
                _interp,
                self_val.0,
                "send_headers",
                &[connection.clone(), Value::list(hdr_items)],
            )?;
            call_method(
                _interp,
                self_val.0,
                "send_content",
                &[connection.clone(), request_body.0],
            )?;
            Ok(connection)
        }

        fn send_headers(
            #[positional_only] _self: PyValueRef<'_>,
            connection: PyValue,
            headers: PyValue,
        ) -> Result<Value> {
            for entry in _interp.collect_iterable(&headers.0)? {
                let pair = _interp.collect_iterable(&entry)?;
                if pair.len() != 2 {
                    return Err(PyError::named(
                        "ValueError",
                        "expected (key, val) pairs in headers",
                    ));
                }
                call_method(
                    _interp,
                    &connection.0,
                    "putheader",
                    &[pair[0].clone(), pair[1].clone()],
                )?;
            }
            Ok(Value::none())
        }

        fn send_content(
            #[positional_only] self_val: PyValueRef<'_>,
            connection: PyValue,
            request_body: PyValue,
        ) -> Result<Value> {
            let mut body = request_body.0;
            let threshold = _interp.get_attr(self_val.0, "encode_threshold")?;
            let gzip_val = xc_attr(_interp, "gzip")?;
            if !threshold.is_none() && _interp.truthy_value(&gzip_val)? {
                let blen = call_pos(
                    _interp,
                    Value::builtin_function("len"),
                    std::slice::from_ref(&body),
                )?;
                let exceeds = _interp.eval_binary(threshold, BinaryOp::Lt, blen)?;
                if _interp.truthy_value(&exceeds)? {
                    call_method(
                        _interp,
                        &connection.0,
                        "putheader",
                        &[Value::string("Content-Encoding"), Value::string("gzip")],
                    )?;
                    let enc_fn = xc_attr(_interp, "gzip_encode")?;
                    body = call_pos(_interp, enc_fn, &[body])?;
                }
            }
            let final_len = call_pos(
                _interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&body),
            )?;
            let len_str = call_pos(_interp, Value::builtin_function("str"), &[final_len])?;
            call_method(
                _interp,
                &connection.0,
                "putheader",
                &[Value::string("Content-Length"), len_str],
            )?;
            call_method(_interp, &connection.0, "endheaders", &[body])?;
            Ok(Value::none())
        }

        fn parse_response(
            #[positional_only] self_val: PyValueRef<'_>,
            response: PyValue,
        ) -> Result<Value> {
            let mut is_gzip_stream = false;
            let stream = if let Ok(gh) = _interp.get_attr(&response.0, "getheader") {
                let enc = call_pos(
                    _interp,
                    gh,
                    &[Value::string("Content-Encoding"), Value::string("")],
                )?;
                if enc.as_str() == Some("gzip") {
                    is_gzip_stream = true;
                    let gdr_cls = xc_attr(_interp, "GzipDecodedResponse")?;
                    call_pos(_interp, gdr_cls, std::slice::from_ref(&response.0))?
                } else {
                    response.0.clone()
                }
            } else {
                response.0.clone()
            };

            let pair = call_method(_interp, self_val.0, "getparser", &[])?;
            let items = _interp.collect_iterable(&pair)?;
            let p = &items[0];
            let u = &items[1];
            let verbose = _interp
                .get_attr(self_val.0, "verbose")
                .ok()
                .and_then(|v| _interp.truthy_value(&v).ok())
                .unwrap_or(false);

            loop {
                let chunk = call_method(_interp, &stream, "read", &[Value::int(1024)])?;
                if !_interp.truthy_value(&chunk)? {
                    break;
                }
                if verbose {
                    let r = render_value_repr(_interp, &chunk)?;
                    call_pos(
                        _interp,
                        Value::builtin_function("print"),
                        &[Value::string("body:"), Value::string(r)],
                    )?;
                }
                call_method(_interp, p, "feed", &[chunk])?;
            }

            if is_gzip_stream {
                call_method(_interp, &stream, "close", &[])?;
            }
            call_method(_interp, p, "close", &[])?;
            call_method(_interp, u, "close", &[])
        }
    }

    class SafeTransport("Transport") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(false.into())] use_datetime: PyBool,
            #[default(false.into())] use_builtin_types: PyBool,
            #[default(OptionalArg::Omitted)] headers: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] context: OptValueRef<'_>,
        ) -> Result<Value> {
            let t_cls = xc_attr(_interp, "Transport")?;
            let t_init = _interp.get_attr(&t_cls, "__init__")?;
            let hdrs = headers.as_value().cloned().unwrap_or_else(Value::none);
            call_args(
                _interp,
                t_init,
                std::slice::from_ref(self_val.0),
                &[
                    ("use_datetime", Value::bool_(use_datetime.0)),
                    ("use_builtin_types", Value::bool_(use_builtin_types.0)),
                    ("headers", hdrs),
                ],
            )?;
            let ctx = context.as_value().cloned().unwrap_or_else(Value::none);
            _interp.assign_attr(self_val.0.clone(), "context", ctx)?;
            Ok(Value::none())
        }

        fn make_connection(
            #[positional_only] self_val: PyValueRef<'_>,
            host: PyValue,
        ) -> Result<Value> {
            let cur_conn = _interp.get_attr(self_val.0, "_connection")?;
            if _interp.truthy_value(&cur_conn)? {
                let parts = _interp.collect_iterable(&cur_conn)?;
                if parts.len() >= 2 {
                    let eq = _interp.eval_binary(host.0.clone(), BinaryOp::Eq, parts[0].clone())?;
                    if _interp.truthy_value(&eq)? {
                        return Ok(parts[1].clone());
                    }
                }
            }
            let hc = _interp.load_module("http.client")?;
            let Ok(conn_cls) = _interp.get_attr(&hc, "HTTPSConnection") else {
                return Err(PyError::named(
                    "NotImplementedError",
                    "your version of http.client doesn't support HTTPS",
                ));
            };
            let info = call_method(
                _interp,
                self_val.0,
                "get_host_info",
                std::slice::from_ref(&host.0),
            )?;
            let parts = _interp.collect_iterable(&info)?;
            let chost = parts[0].clone();
            let extra_headers = parts[1].clone();
            let x509 = parts[2].clone();
            _interp.assign_attr(self_val.0.clone(), "_extra_headers", extra_headers)?;
            let ctx = _interp.get_attr(self_val.0, "context")?;
            let mut call_vec = vec![
                ExpandedCallArg {
                    name: None,
                    value: chost,
                },
                ExpandedCallArg {
                    name: None,
                    value: Value::none(),
                },
                ExpandedCallArg {
                    name: Some("context".to_string()),
                    value: ctx,
                },
            ];
            if let Some(d) = x509.as_dict() {
                for (k, v) in d.iter() {
                    if let PyKey::Str(sv) = k
                        && let Some(ks) = sv.as_str()
                    {
                        call_vec.push(ExpandedCallArg {
                            name: Some(ks.to_string()),
                            value: v.clone(),
                        });
                    }
                }
            }
            let conn = _interp.call_function_expanded(conn_cls, &call_vec)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_connection",
                Value::tuple(vec![host.0, conn.clone()]),
            )?;
            Ok(conn)
        }
    }

    #[native_state(MethodState)]
    class _Method {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            send: PyValue,
            name: PyStr<'_>,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                MethodState {
                    send: send.0,
                    name: name.0.to_string(),
                },
            )?;
            Ok(Value::none())
        }

        fn __getattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyStr<'_>,
        ) -> Result<Value> {
            let (send, base) = with_state(self_val.0, |st| {
                Ok((st.send.clone(), st.name.clone()))
            })?;
            let m_cls = xc_attr(_interp, "_Method")?;
            call_pos(
                _interp,
                m_cls,
                &[send, Value::string(format!("{base}.{}", name.0))],
            )
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            let (send, name) = with_state(self_val.0, |st| {
                Ok((st.send.clone(), st.name.clone()))
            })?;
            call_pos(
                _interp,
                send,
                &[Value::string(name), Value::tuple(args.to_vec())],
            )
        }
    }

    class ServerProxy {
        #[allow(clippy::too_many_arguments)]
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            uri: PyStr<'_>,
            #[default(OptionalArg::Omitted)] transport: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
            #[default(false.into())] verbose: PyBool,
            #[default(false.into())] allow_none: PyBool,
            #[default(false.into())] use_datetime: PyBool,
            #[default(false.into())] use_builtin_types: PyBool,
            #[default(OptionalArg::Omitted)] headers: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] context: OptValueRef<'_>,
        ) -> Result<Value> {
            let (scheme, host, handler) = parse_xmlrpc_uri(&uri.0)?;
            let trans = match transport.as_value() {
                Some(v) if !v.is_none() => v.clone(),
                _ => {
                    let hdrs = headers
                        .as_value()
                        .cloned()
                        .unwrap_or_else(|| Value::tuple(Vec::new()));
                    if scheme == "https" {
                        let st_cls = xc_attr(_interp, "SafeTransport")?;
                        let ctx = context.as_value().cloned().unwrap_or_else(Value::none);
                        call_args(
                            _interp,
                            st_cls,
                            &[],
                            &[
                                ("use_datetime", Value::bool_(use_datetime.0)),
                                ("use_builtin_types", Value::bool_(use_builtin_types.0)),
                                ("headers", hdrs),
                                ("context", ctx),
                            ],
                        )?
                    } else {
                        let t_cls = xc_attr(_interp, "Transport")?;
                        call_args(
                            _interp,
                            t_cls,
                            &[],
                            &[
                                ("use_datetime", Value::bool_(use_datetime.0)),
                                ("use_builtin_types", Value::bool_(use_builtin_types.0)),
                                ("headers", hdrs),
                            ],
                        )?
                    }
                }
            };
            let enc = match encoding.as_value() {
                Some(v) if _interp.truthy_value(v)? => v.clone(),
                _ => Value::string("utf-8"),
            };
            _interp.assign_attr(self_val.0.clone(), "_ServerProxy__host", Value::string(host))?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_ServerProxy__handler",
                Value::string(handler),
            )?;
            _interp.assign_attr(self_val.0.clone(), "_ServerProxy__transport", trans)?;
            _interp.assign_attr(self_val.0.clone(), "_ServerProxy__encoding", enc)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_ServerProxy__verbose",
                Value::bool_(verbose.0),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_ServerProxy__allow_none",
                Value::bool_(allow_none.0),
            )?;
            Ok(Value::none())
        }

        fn _request(
            #[positional_only] self_val: PyValueRef<'_>,
            methodname: PyStr<'_>,
            params: PyValue,
        ) -> Result<Value> {
            let enc = _interp.get_attr(self_val.0, "_ServerProxy__encoding")?;
            let allow_none = _interp.get_attr(self_val.0, "_ServerProxy__allow_none")?;
            let dumps_fn = xc_attr(_interp, "dumps")?;
            let req_xml = call_args(
                _interp,
                dumps_fn,
                &[params.0, Value::string(methodname.0.as_ref())],
                &[("encoding", enc.clone()), ("allow_none", allow_none)],
            )?;
            let req_bytes = call_method(
                _interp,
                &req_xml,
                "encode",
                &[enc, Value::string("xmlcharrefreplace")],
            )?;
            let transport = _interp.get_attr(self_val.0, "_ServerProxy__transport")?;
            let host = _interp.get_attr(self_val.0, "_ServerProxy__host")?;
            let handler = _interp.get_attr(self_val.0, "_ServerProxy__handler")?;
            let verbose = _interp.get_attr(self_val.0, "_ServerProxy__verbose")?;
            let response = call_method_args(
                _interp,
                &transport,
                "request",
                &[host, handler, req_bytes],
                &[("verbose", verbose)],
            )?;
            let items = _interp.collect_iterable(&response)?;
            if items.len() == 1 {
                return Ok(items[0].clone());
            }
            Ok(response)
        }

        fn _close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let transport = _interp.get_attr(self_val.0, "_ServerProxy__transport")?;
            call_method(_interp, &transport, "close", &[])
        }

        fn __getattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyStr<'_>,
        ) -> Result<Value> {
            if name.0.starts_with("__") && name.0.ends_with("__") {
                return Err(PyError::named(
                    "AttributeError",
                    format!("'ServerProxy' object has no attribute {:?}", name.0),
                ));
            }
            let send = _interp.get_attr(self_val.0, "_request")?;
            let m_cls = xc_attr(_interp, "_Method")?;
            call_pos(_interp, m_cls, &[send, Value::string(name.0.as_ref())])
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            attr: PyStr<'_>,
        ) -> Result<Value> {
            match attr.0.as_ref() {
                "close" => _interp.get_attr(self_val.0, "_close"),
                "transport" => _interp.get_attr(self_val.0, "_ServerProxy__transport"),
                other => Err(PyError::named(
                    "AttributeError",
                    format!("Attribute '{other}' not found"),
                )),
            }
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls = value_class(self_val.0);
            let cname = _interp
                .get_attr(&cls, "__name__")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "ServerProxy".to_string());
            let host = _interp
                .get_attr(self_val.0, "_ServerProxy__host")?
                .as_str()
                .unwrap_or_default()
                .to_string();
            let handler = _interp
                .get_attr(self_val.0, "_ServerProxy__handler")?
                .as_str()
                .unwrap_or_default()
                .to_string();
            Ok(Value::string(format!("<{cname} for {host}{handler}>")))
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "__repr__", &[])
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
        ) -> Result<Value> {
            let _ = call_method(_interp, self_val.0, "_close", &[]);
            Ok(Value::none())
        }
    }

    #[native_state(MultiCallMethodState)]
    class _MultiCallMethod {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            call_list: PyValue,
            name: PyStr<'_>,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                MultiCallMethodState {
                    call_list: call_list.0,
                    name: name.0.to_string(),
                },
            )?;
            Ok(Value::none())
        }

        fn __getattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyStr<'_>,
        ) -> Result<Value> {
            let (cl, base) = with_state(self_val.0, |st| {
                Ok((st.call_list.clone(), st.name.clone()))
            })?;
            let cls = xc_attr(_interp, "_MultiCallMethod")?;
            call_pos(
                _interp,
                cls,
                &[cl, Value::string(format!("{base}.{}", name.0))],
            )
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            let (cl, name) = with_state(self_val.0, |st| {
                Ok((st.call_list.clone(), st.name.clone()))
            })?;
            call_method(
                _interp,
                &cl,
                "append",
                &[Value::tuple(vec![
                    Value::string(name),
                    Value::tuple(args.to_vec()),
                ])],
            )?;
            Ok(Value::none())
        }
    }

    class MultiCallIterator {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            results: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "results", results.0)?;
            Ok(Value::none())
        }

        fn __getitem__(
            #[positional_only] self_val: PyValueRef<'_>,
            i: PyValue,
        ) -> Result<Value> {
            let results = _interp.get_attr(self_val.0, "results")?;
            let item = _interp.eval_index(&results, i.0)?;
            if let Some(d) = item.as_dict() {
                let fc = d
                    .get(&PyKey::str_from("faultCode"))
                    .cloned()
                    .unwrap_or_else(|| Value::int(0));
                let fs = d
                    .get(&PyKey::str_from("faultString"))
                    .cloned()
                    .unwrap_or_else(|| Value::string(""));
                let fault_cls = xc_attr(_interp, "Fault")?;
                let exc = call_pos(_interp, fault_cls, &[fc, fs])?;
                return Err(PyError::raised(exc));
            }
            if matches!(item.kind(), ValueKind::List(_)) {
                let elems = _interp.collect_iterable(&item)?;
                if let Some(first) = elems.into_iter().next() {
                    return Ok(first);
                }
            }
            Err(PyError::named(
                "ValueError",
                "unexpected type in multicall result",
            ))
        }
    }

    class MultiCall {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            server: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_MultiCall__server", server.0)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_MultiCall__call_list",
                Value::list(Vec::new()),
            )?;
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls = value_class(self_val.0);
            let cname = _interp
                .get_attr(&cls, "__name__")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "MultiCall".to_string());
            let id_val = call_pos(
                _interp,
                Value::builtin_function("id"),
                std::slice::from_ref(self_val.0),
            )?
            .as_int()
            .unwrap_or(0);
            Ok(Value::string(format!("<{cname} at {id_val:#x}>")))
        }

        fn __getattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyStr<'_>,
        ) -> Result<Value> {
            if name.0.starts_with("__") && name.0.ends_with("__") {
                return Err(PyError::named(
                    "AttributeError",
                    format!("'MultiCall' object has no attribute {:?}", name.0),
                ));
            }
            let cl = _interp.get_attr(self_val.0, "_MultiCall__call_list")?;
            let cls = xc_attr(_interp, "_MultiCallMethod")?;
            call_pos(_interp, cls, &[cl, Value::string(name.0.as_ref())])
        }

        fn __call__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cl = _interp.get_attr(self_val.0, "_MultiCall__call_list")?;
            let calls = _interp.collect_iterable(&cl)?;
            let mut marshalled = Vec::with_capacity(calls.len());
            for entry in calls {
                let pair = _interp.collect_iterable(&entry)?;
                let mut d = PyDict::default();
                d.insert(PyKey::str_from("methodName"), pair[0].clone());
                d.insert(PyKey::str_from("params"), pair[1].clone());
                marshalled.push(Value::dict(d));
            }
            let server = _interp.get_attr(self_val.0, "_MultiCall__server")?;
            let sys_proxy = _interp.get_attr(&server, "system")?;
            let mc_fn = _interp.get_attr(&sys_proxy, "multicall")?;
            let results = call_pos(_interp, mc_fn, &[Value::list(marshalled)])?;
            let iter_cls = xc_attr(_interp, "MultiCallIterator")?;
            call_pos(_interp, iter_cls, &[results])
        }
    }
}
