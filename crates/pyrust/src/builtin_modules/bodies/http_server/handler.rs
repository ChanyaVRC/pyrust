//! The `def`s of `BaseHTTPRequestHandler` (`Lib/http/server.py`).
//!
//! As in the source, the handler keeps its state in the instance `__dict__`
//! (`raw_requestline`, `requestline`, `command`, `path`, `request_version`,
//! `headers`, `close_connection`, `_headers_buffer`, ...) and every step goes
//! through the instance (`self.parse_request()`, `self.send_error()`,
//! `self.send_header()`, `self.log_message()`, `getattr(self, 'do_' +
//! command)`), so Python subclasses that override a hook or a class
//! attribute (`protocol_version`, `MessageClass`, `responses`,
//! `error_message_format`, ...) behave as in CPython.

use crate::ast::BinaryOp;
use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_star};
use crate::builtin_modules::threading::support::try_catch;
use crate::error::Result;
use crate::interpreter::builtin_args::{FromValue, PyBytesLike};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value, ValueKind};

use super::support::{
    add, affix, attr, call, call_builtin, call_global, call_global_kw, call_kw, chain_context,
    compare, contains, eq_str, exc_is, exc_is_builtin, ge_str, getattr_opt, getitem, global,
    global_path, hasattr, in_values, isinstance, len_of, lower, method, ne_str, percent,
    percent_str, repr_of, set_attr, status, str_of, truthy, try_except, try_except_pass, unpack,
    unpack2,
};

const PARSE_REQUEST: Sig = sig("BaseHTTPRequestHandler.parse_request", &["self"], 0);
const HANDLE_EXPECT_100: Sig = sig("BaseHTTPRequestHandler.handle_expect_100", &["self"], 0);
const HANDLE_ONE_REQUEST: Sig = sig("BaseHTTPRequestHandler.handle_one_request", &["self"], 0);
const HANDLE: Sig = sig("BaseHTTPRequestHandler.handle", &["self"], 0);
const SEND_ERROR: Sig = sig(
    "BaseHTTPRequestHandler.send_error",
    &["self", "code", "message", "explain"],
    2,
);
const SEND_RESPONSE: Sig = sig(
    "BaseHTTPRequestHandler.send_response",
    &["self", "code", "message"],
    1,
);
const SEND_RESPONSE_ONLY: Sig = sig(
    "BaseHTTPRequestHandler.send_response_only",
    &["self", "code", "message"],
    1,
);
const SEND_HEADER: Sig = sig(
    "BaseHTTPRequestHandler.send_header",
    &["self", "keyword", "value"],
    0,
);
const END_HEADERS: Sig = sig("BaseHTTPRequestHandler.end_headers", &["self"], 0);
const FLUSH_HEADERS: Sig = sig("BaseHTTPRequestHandler.flush_headers", &["self"], 0);
const LOG_REQUEST: Sig = sig(
    "BaseHTTPRequestHandler.log_request",
    &["self", "code", "size"],
    2,
);
const LOG_ERROR: Sig = sig_star("BaseHTTPRequestHandler.log_error", &["self", "format"], 0);
const LOG_MESSAGE: Sig = sig_star("BaseHTTPRequestHandler.log_message", &["self", "format"], 0);
const VERSION_STRING: Sig = sig("BaseHTTPRequestHandler.version_string", &["self"], 0);
const DATE_TIME_STRING: Sig = sig(
    "BaseHTTPRequestHandler.date_time_string",
    &["self", "timestamp"],
    1,
);
const LOG_DATE_TIME_STRING: Sig = sig("BaseHTTPRequestHandler.log_date_time_string", &["self"], 0);
const ADDRESS_STRING: Sig = sig("BaseHTTPRequestHandler.address_string", &["self"], 0);

/// `self.send_error(HTTPStatus.<name>, message[, explain])`.
pub(super) fn send_error_status(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    message: Option<Value>,
    explain: Option<Value>,
) -> Result<()> {
    let code = status(interp, name)?;
    let mut pos = vec![code];
    pos.extend(message);
    pos.extend(explain);
    method(interp, this, "send_error", &pos)?;
    Ok(())
}

/// `self.send_error(HTTPStatus.<name>, "<prefix>(%r)" % value)`.
fn send_error_repr(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    prefix: &str,
    value: &Value,
) -> Result<()> {
    let text = format!("{prefix}({})", repr_of(interp, value)?);
    send_error_status(interp, this, name, Some(Value::string(text)), None)
}

/// `str(raw, 'iso-8859-1')`: any bytes-like object (`bytes`, `bytearray`,
/// `memoryview`, ...) decodes byte for byte; anything else gets `str()`'s
/// own error.
fn latin1_text(interp: &mut Interpreter, raw: &Value) -> Result<Value> {
    let decode =
        |bytes: &[u8]| Value::string(bytes.iter().map(|&b| char::from(b)).collect::<String>());
    if let ValueKind::Bytes(bytes) = raw.kind() {
        return Ok(decode(bytes.as_slice()));
    }
    if <PyBytesLike as FromValue>::matches(raw) {
        let bytes = crate::builtin_modules::_bz2::buffer_arg(interp, raw)?;
        return Ok(decode(&bytes));
    }
    call_builtin(interp, "str", &[raw.clone(), Value::string("iso-8859-1")])
}

/// `text.rstrip('\r\n')`.
fn rstrip_crlf(interp: &mut Interpreter, text: &Value) -> Result<Value> {
    if let ValueKind::Str(s) = text.kind() {
        let stripped = s.trim_end_matches(['\r', '\n']);
        if stripped.len() == s.len() {
            return Ok(text.clone());
        }
        return Ok(Value::string(stripped));
    }
    method(interp, text, "rstrip", &[Value::string("\r\n")])
}

/// `str.split()` with no separator: runs of Python whitespace
/// (`str.isspace()`: `\t\n\v\f\r`, `\x1c`-`\x1f`, space, `\x85`, `\xa0` in
/// the latin-1 range a decoded request line is made of) separate the words.
/// The text is only cut at ASCII bytes and at the two-byte encodings of
/// `\x85` / `\xa0`, which are always character boundaries.
fn split_py_whitespace(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    let mut i = 0;
    while i < bytes.len() {
        let space = match bytes[i] {
            b'\t'..=b'\r' | 0x1c..=0x1f | b' ' => 1,
            0xc2 if matches!(bytes.get(i + 1), Some(0x85 | 0xa0)) => 2,
            _ => 0,
        };
        if space > 0 {
            if let Some(begin) = start.take() {
                words.push(&text[begin..i]);
            }
            i += space;
        } else {
            if start.is_none() {
                start = Some(i);
            }
            i += 1;
        }
    }
    if let Some(begin) = start {
        words.push(&text[begin..]);
    }
    words
}

/// `requestline.split()`.
fn split_words(interp: &mut Interpreter, requestline: &Value) -> Result<Vec<Value>> {
    if let ValueKind::Str(s) = requestline.kind() {
        return Ok(split_py_whitespace(s)
            .into_iter()
            .map(Value::string)
            .collect());
    }
    let words = method(interp, requestline, "split", &[])?;
    interp.collect_iterable(&words)
}

/// The `(major, minor)` of an `HTTP/<major>.<minor>` version word and the
/// text after `HTTP/`, or `None` when the source's checks raise `ValueError`
/// (`int()` of a non-ASCII digit `str.isdigit()` accepts fails the same way).
fn parse_version(version: &str) -> Option<((u64, u64), &str)> {
    let base = version.strip_prefix("HTTP/")?;
    let (major, minor) = base.split_once('.')?;
    let component = |text: &str| -> Option<u64> {
        if text.is_empty() || text.len() > 10 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    };
    if minor.contains('.') {
        return None;
    }
    Some(((component(major)?, component(minor)?), base))
}

pub(super) fn parse_request(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&PARSE_REQUEST, args)?.req(0);
    Ok(Value::bool_(parse_request_impl(interp, &this)?))
}

fn parse_request_impl(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    set_attr(interp, this, "command", Value::none())?; // set in case of error on the first line
    let default_version = attr(interp, this, "default_request_version")?;
    set_attr(interp, this, "request_version", default_version)?;
    set_attr(interp, this, "close_connection", Value::bool_(true))?;
    let raw = attr(interp, this, "raw_requestline")?;
    let requestline = latin1_text(interp, &raw)?;
    let requestline = rstrip_crlf(interp, &requestline)?;
    set_attr(interp, this, "requestline", requestline.clone())?;
    let words = split_words(interp, &requestline)?;
    if words.is_empty() {
        return Ok(false);
    }

    if words.len() >= 3 {
        // Enough to determine protocol version
        let version = words[words.len() - 1].clone();
        let parsed = match version.kind() {
            ValueKind::Str(text) => parse_version(text).map(|(n, base)| (n, base.to_string())),
            _ => None,
        };
        let Some((version_number, base_version_number)) = parsed else {
            send_error_repr(
                interp,
                this,
                "BAD_REQUEST",
                "Bad request version ",
                &version,
            )?;
            return Ok(false);
        };
        if version_number >= (1, 1) {
            let protocol = attr(interp, this, "protocol_version")?;
            if ge_str(interp, &protocol, "HTTP/1.1")? {
                set_attr(interp, this, "close_connection", Value::bool_(false))?;
            }
        }
        if version_number >= (2, 0) {
            let text = format!("Invalid HTTP version ({base_version_number})");
            send_error_status(
                interp,
                this,
                "HTTP_VERSION_NOT_SUPPORTED",
                Some(Value::string(text)),
                None,
            )?;
            return Ok(false);
        }
        set_attr(interp, this, "request_version", version)?;
    }

    if !(2..=3).contains(&words.len()) {
        send_error_repr(
            interp,
            this,
            "BAD_REQUEST",
            "Bad request syntax ",
            &requestline,
        )?;
        return Ok(false);
    }
    let command = words[0].clone();
    let path = words[1].clone();
    if words.len() == 2 {
        set_attr(interp, this, "close_connection", Value::bool_(true))?;
        if ne_str(interp, &command, "GET")? {
            send_error_repr(
                interp,
                this,
                "BAD_REQUEST",
                "Bad HTTP/0.9 request type ",
                &command,
            )?;
            return Ok(false);
        }
    }
    set_attr(interp, this, "command", command)?;
    set_attr(interp, this, "path", path)?;

    // gh-87389: The purpose of replacing '//' with '/' is to protect against
    // open redirect attacks possibly triggered if the path starts with '//'
    // because http clients treat //path as an absolute URI without scheme
    // (similar to http://path) rather than a path.
    let current = attr(interp, this, "path")?;
    if affix(interp, &current, "startswith", "//")? {
        let current = attr(interp, this, "path")?;
        let stripped = method(interp, &current, "lstrip", &[Value::string("/")])?;
        let reduced = add(interp, &Value::string("/"), &stripped)?; // Reduce to a single /
        set_attr(interp, this, "path", reduced)?;
    }

    // Examine the headers and look for a Connection directive.
    let parsed = try_catch(interp, |interp| {
        let parse_headers = global_path(interp, &["http", "client", "parse_headers"])?;
        let rfile = attr(interp, this, "rfile")?;
        let class = attr(interp, this, "MessageClass")?;
        call_kw(interp, parse_headers, &[rfile], &[("_class", class)])
    })?;
    let headers = match parsed {
        Ok(headers) => headers,
        Err(caught) => {
            let line_too_long = global_path(interp, &["http", "client", "LineTooLong"])?;
            let message = if exc_is(&caught.exc, &line_too_long) {
                "Line too long"
            } else {
                let http_exception = global_path(interp, &["http", "client", "HTTPException"])?;
                if !exc_is(&caught.exc, &http_exception) {
                    return Err(caught.reraise());
                }
                "Too many headers"
            };
            caught.handle(interp, |interp, err| {
                let sent = (|| {
                    let explain = str_of(interp, err)?;
                    send_error_status(
                        interp,
                        this,
                        "REQUEST_HEADER_FIELDS_TOO_LARGE",
                        Some(Value::string(message)),
                        Some(explain),
                    )
                })();
                sent.map_err(|error| chain_context(interp, error, err))
            })?;
            return Ok(false);
        }
    };
    set_attr(interp, this, "headers", headers)?;

    let headers = attr(interp, this, "headers")?;
    let conntype = method(
        interp,
        &headers,
        "get",
        &[Value::string("Connection"), Value::string("")],
    )?;
    let conntype = lower(interp, &conntype)?;
    if eq_str(interp, &conntype, "close")? {
        set_attr(interp, this, "close_connection", Value::bool_(true))?;
    } else if eq_str(interp, &conntype, "keep-alive")? {
        let protocol = attr(interp, this, "protocol_version")?;
        if ge_str(interp, &protocol, "HTTP/1.1")? {
            set_attr(interp, this, "close_connection", Value::bool_(false))?;
        }
    }
    // Examine the headers and look for an Expect directive
    let headers = attr(interp, this, "headers")?;
    let expect = method(
        interp,
        &headers,
        "get",
        &[Value::string("Expect"), Value::string("")],
    )?;
    let expect = lower(interp, &expect)?;
    if eq_str(interp, &expect, "100-continue")? {
        let protocol = attr(interp, this, "protocol_version")?;
        if ge_str(interp, &protocol, "HTTP/1.1")? {
            let request_version = attr(interp, this, "request_version")?;
            if ge_str(interp, &request_version, "HTTP/1.1")? {
                let accepted = method(interp, this, "handle_expect_100", &[])?;
                if !truthy(interp, &accepted)? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

pub(super) fn handle_expect_100(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&HANDLE_EXPECT_100, args)?.req(0);
    let code = status(interp, "CONTINUE")?;
    method(interp, &this, "send_response_only", &[code])?;
    method(interp, &this, "end_headers", &[])?;
    Ok(Value::bool_(true))
}

pub(super) fn handle_one_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&HANDLE_ONE_REQUEST, args)?.req(0);
    try_except(
        interp,
        |interp| handle_one_request_body(interp, &this),
        |_, exc| Ok(exc_is_builtin(exc, "TimeoutError")),
        |interp, exc| {
            // a read or a write timed out.  Discard this connection
            method(
                interp,
                &this,
                "log_error",
                &[Value::string("Request timed out: %r"), exc.clone()],
            )?;
            set_attr(interp, &this, "close_connection", Value::bool_(true))
        },
    )?;
    Ok(Value::none())
}

fn handle_one_request_body(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let rfile = attr(interp, this, "rfile")?;
    let line = method(interp, &rfile, "readline", &[Value::int(65537)])?;
    set_attr(interp, this, "raw_requestline", line)?;
    let raw = attr(interp, this, "raw_requestline")?;
    let length = len_of(interp, &raw)?;
    if compare(interp, &length, BinaryOp::Gt, &Value::int(65536))? {
        set_attr(interp, this, "requestline", Value::string(""))?;
        set_attr(interp, this, "request_version", Value::string(""))?;
        set_attr(interp, this, "command", Value::string(""))?;
        send_error_status(interp, this, "REQUEST_URI_TOO_LONG", None, None)?;
        return Ok(());
    }
    let raw = attr(interp, this, "raw_requestline")?;
    if !truthy(interp, &raw)? {
        set_attr(interp, this, "close_connection", Value::bool_(true))?;
        return Ok(());
    }
    let parsed = method(interp, this, "parse_request", &[])?;
    if !truthy(interp, &parsed)? {
        // An error code has been sent, just exit
        return Ok(());
    }
    let command = attr(interp, this, "command")?;
    let mname = add(interp, &Value::string("do_"), &command)?;
    let name = match mname.kind() {
        ValueKind::Str(name) => Some(name.to_string()),
        _ => None,
    };
    let handler = match name {
        Some(name) => getattr_opt(interp, this, &name)?,
        None => {
            let found = call_builtin(interp, "hasattr", &[this.clone(), mname.clone()])?;
            if truthy(interp, &found)? {
                Some(call_builtin(interp, "getattr", &[this.clone(), mname])?)
            } else {
                None
            }
        }
    };
    let Some(handler) = handler else {
        let command = attr(interp, this, "command")?;
        send_error_repr(
            interp,
            this,
            "NOT_IMPLEMENTED",
            "Unsupported method ",
            &command,
        )?;
        return Ok(());
    };
    call(interp, handler, &[])?;
    // actually send the response if not already done.
    let wfile = attr(interp, this, "wfile")?;
    method(interp, &wfile, "flush", &[])?;
    Ok(())
}

pub(super) fn handle(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&HANDLE, args)?.req(0);
    set_attr(interp, &this, "close_connection", Value::bool_(true))?;
    method(interp, &this, "handle_one_request", &[])?;
    loop {
        let close = attr(interp, &this, "close_connection")?;
        if truthy(interp, &close)? {
            break;
        }
        method(interp, &this, "handle_one_request", &[])?;
    }
    Ok(Value::none())
}

/// `html.escape(text, quote=False)`.
fn escape(interp: &mut Interpreter, text: &Value) -> Result<Value> {
    call_global_kw(
        interp,
        &["html", "escape"],
        std::slice::from_ref(text),
        &[("quote", Value::bool_(false))],
    )
}

pub(super) fn send_error(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SEND_ERROR, args)?;
    let this = b.req(0);
    let code = b.req(1);
    let mut message = b.or_none(2);
    let mut explain = b.or_none(3);

    let entry = try_except_pass(interp, &["KeyError"], |interp| {
        let responses = attr(interp, &this, "responses")?;
        let entry = getitem(interp, &responses, code.clone())?;
        unpack2(interp, &entry)
    })?;
    let (shortmsg, longmsg) = entry.unwrap_or_else(|| (Value::string("???"), Value::string("???")));
    if message.is_none() {
        message = shortmsg;
    }
    if explain.is_none() {
        explain = longmsg;
    }
    method(
        interp,
        &this,
        "log_error",
        &[
            Value::string("code %d, message %s"),
            code.clone(),
            message.clone(),
        ],
    )?;
    method(
        interp,
        &this,
        "send_response",
        &[code.clone(), message.clone()],
    )?;
    method(
        interp,
        &this,
        "send_header",
        &[Value::string("Connection"), Value::string("close")],
    )?;

    // Message body is omitted for cases described in:
    //  - RFC7230: 3.3. 1xx, 204(No Content), 304(Not Modified)
    //  - RFC7231: 6.3.6. 205(Reset Content)
    let mut body = Value::none();
    let has_body = if compare(interp, &code, BinaryOp::Ge, &Value::int(200))? {
        let mut omitted = Vec::with_capacity(3);
        for name in ["NO_CONTENT", "RESET_CONTENT", "NOT_MODIFIED"] {
            omitted.push(status(interp, name)?);
        }
        !in_values(interp, &code, &omitted)?
    } else {
        false
    };
    if has_body {
        // HTML encode to prevent Cross Site Scripting attacks
        // (see bug #1100201)
        let format = attr(interp, &this, "error_message_format")?;
        let fields = Value::dict(PyDict::default());
        interp.dict_set_value(&fields, Value::string("code"), code.clone())?;
        let escaped = escape(interp, &message)?;
        interp.dict_set_value(&fields, Value::string("message"), escaped)?;
        let escaped = escape(interp, &explain)?;
        interp.dict_set_value(&fields, Value::string("explain"), escaped)?;
        let content = interp.eval_binary(format, BinaryOp::Mod, fields)?;
        body = method(
            interp,
            &content,
            "encode",
            &[Value::string("UTF-8"), Value::string("replace")],
        )?;
        let content_type = attr(interp, &this, "error_content_type")?;
        method(
            interp,
            &this,
            "send_header",
            &[Value::string("Content-Type"), content_type],
        )?;
        let length = len_of(interp, &body)?;
        let length = str_of(interp, &length)?;
        method(
            interp,
            &this,
            "send_header",
            &[Value::string("Content-Length"), length],
        )?;
    }
    method(interp, &this, "end_headers", &[])?;

    let command = attr(interp, &this, "command")?;
    if ne_str(interp, &command, "HEAD")? && truthy(interp, &body)? {
        let wfile = attr(interp, &this, "wfile")?;
        method(interp, &wfile, "write", &[body])?;
    }
    Ok(Value::none())
}

pub(super) fn send_response(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SEND_RESPONSE, args)?;
    let this = b.req(0);
    let code = b.req(1);
    let message = b.or_none(2);
    method(interp, &this, "log_request", std::slice::from_ref(&code))?;
    method(interp, &this, "send_response_only", &[code, message])?;
    let version = method(interp, &this, "version_string", &[])?;
    method(
        interp,
        &this,
        "send_header",
        &[Value::string("Server"), version],
    )?;
    let date = method(interp, &this, "date_time_string", &[])?;
    method(interp, &this, "send_header", &[Value::string("Date"), date])?;
    Ok(Value::none())
}

/// `if not hasattr(self, '_headers_buffer'): self._headers_buffer = []`,
/// then `self._headers_buffer.append(line)`.
fn buffer_line(interp: &mut Interpreter, this: &Value, line: Value) -> Result<()> {
    if !hasattr(interp, this, "_headers_buffer")? {
        set_attr(interp, this, "_headers_buffer", Value::list(Vec::new()))?;
    }
    let buffer = attr(interp, this, "_headers_buffer")?;
    method(interp, &buffer, "append", &[line])?;
    Ok(())
}

/// `text.encode('latin-1', 'strict')`.
fn encode_latin1(interp: &mut Interpreter, text: &Value) -> Result<Value> {
    method(
        interp,
        text,
        "encode",
        &[Value::string("latin-1"), Value::string("strict")],
    )
}

pub(super) fn send_response_only(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SEND_RESPONSE_ONLY, args)?;
    let this = b.req(0);
    let code = b.req(1);
    let mut message = b.or_none(2);
    let request_version = attr(interp, &this, "request_version")?;
    if ne_str(interp, &request_version, "HTTP/0.9")? {
        if message.is_none() {
            let responses = attr(interp, &this, "responses")?;
            message = if contains(interp, &code, &responses)? {
                let responses = attr(interp, &this, "responses")?;
                let entry = getitem(interp, &responses, code.clone())?;
                getitem(interp, &entry, Value::int(0))?
            } else {
                Value::string("")
            };
        }
        let protocol = attr(interp, &this, "protocol_version")?;
        let line = percent_str(interp, "%s %d %s\r\n", vec![protocol, code, message])?;
        let line = encode_latin1(interp, &line)?;
        buffer_line(interp, &this, line)?;
    }
    Ok(Value::none())
}

pub(super) fn send_header(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SEND_HEADER, args)?;
    let this = b.req(0);
    let keyword = b.req(1);
    let value = b.req(2);
    let request_version = attr(interp, &this, "request_version")?;
    if ne_str(interp, &request_version, "HTTP/0.9")? {
        let line = percent_str(interp, "%s: %s\r\n", vec![keyword.clone(), value.clone()])?;
        let line = encode_latin1(interp, &line)?;
        buffer_line(interp, &this, line)?;
    }

    let keyword = lower(interp, &keyword)?;
    if eq_str(interp, &keyword, "connection")? {
        let lowered = lower(interp, &value)?;
        if eq_str(interp, &lowered, "close")? {
            set_attr(interp, &this, "close_connection", Value::bool_(true))?;
        } else {
            let lowered = lower(interp, &value)?;
            if eq_str(interp, &lowered, "keep-alive")? {
                set_attr(interp, &this, "close_connection", Value::bool_(false))?;
            }
        }
    }
    Ok(Value::none())
}

pub(super) fn end_headers(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&END_HEADERS, args)?.req(0);
    let request_version = attr(interp, &this, "request_version")?;
    if ne_str(interp, &request_version, "HTTP/0.9")? {
        let buffer = attr(interp, &this, "_headers_buffer")?;
        method(interp, &buffer, "append", &[Value::bytes(b"\r\n".to_vec())])?;
        method(interp, &this, "flush_headers", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn flush_headers(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&FLUSH_HEADERS, args)?.req(0);
    if hasattr(interp, &this, "_headers_buffer")? {
        let wfile = attr(interp, &this, "wfile")?;
        let write = attr(interp, &wfile, "write")?;
        let buffer = attr(interp, &this, "_headers_buffer")?;
        let joined = method(interp, &Value::bytes(Vec::new()), "join", &[buffer])?;
        call(interp, write, &[joined])?;
        set_attr(interp, &this, "_headers_buffer", Value::list(Vec::new()))?;
    }
    Ok(Value::none())
}

pub(super) fn log_request(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&LOG_REQUEST, args)?;
    let this = b.req(0);
    let mut code = b.or(1, || Value::string("-"));
    let size = b.or(2, || Value::string("-"));
    let http_status = global(interp, "HTTPStatus")?;
    if isinstance(interp, &code, &http_status)? {
        code = attr(interp, &code, "value")?;
    }
    let requestline = attr(interp, &this, "requestline")?;
    let code = str_of(interp, &code)?;
    let size = str_of(interp, &size)?;
    method(
        interp,
        &this,
        "log_message",
        &[Value::string("\"%s\" %s %s"), requestline, code, size],
    )?;
    Ok(Value::none())
}

pub(super) fn log_error(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&LOG_ERROR, args)?;
    let this = b.req(0);
    let format = b.req(1);
    let mut pos = vec![format];
    pos.append(&mut b.var_pos);
    method(interp, &this, "log_message", &pos)?;
    Ok(Value::none())
}

pub(super) fn log_message(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&LOG_MESSAGE, args)?;
    let this = b.req(0);
    let format = b.req(1);
    let message = percent(interp, &format, std::mem::take(&mut b.var_pos))?;
    let write = global_path(interp, &["sys", "stderr", "write"])?;
    let address = method(interp, &this, "address_string", &[])?;
    let when = method(interp, &this, "log_date_time_string", &[])?;
    let table = attr(interp, &this, "_control_char_table")?;
    let escaped = method(interp, &message, "translate", &[table])?;
    let line = percent_str(interp, "%s - - [%s] %s\n", vec![address, when, escaped])?;
    call(interp, write, &[line])?;
    Ok(Value::none())
}

pub(super) fn version_string(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&VERSION_STRING, args)?.req(0);
    let server_version = attr(interp, &this, "server_version")?;
    let head = add(interp, &server_version, &Value::string(" "))?;
    let sys_version = attr(interp, &this, "sys_version")?;
    add(interp, &head, &sys_version)
}

pub(super) fn date_time_string(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&DATE_TIME_STRING, args)?;
    b.req(0);
    let mut timestamp = b.or_none(1);
    if timestamp.is_none() {
        timestamp = call_global(interp, &["time", "time"], &[])?;
    }
    call_global_kw(
        interp,
        &["email", "utils", "formatdate"],
        &[timestamp],
        &[("usegmt", Value::bool_(true))],
    )
}

pub(super) fn log_date_time_string(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&LOG_DATE_TIME_STRING, args)?.req(0);
    let now = call_global(interp, &["time", "time"], &[])?;
    let local = call_global(interp, &["time", "localtime"], &[now])?;
    let fields = unpack(interp, &local, 9)?;
    let (year, month, day, hh, mm, ss) = (
        fields[0].clone(),
        fields[1].clone(),
        fields[2].clone(),
        fields[3].clone(),
        fields[4].clone(),
        fields[5].clone(),
    );
    let monthname = attr(interp, &this, "monthname")?;
    let month_name = getitem(interp, &monthname, month)?;
    percent_str(
        interp,
        "%02d/%3s/%04d %02d:%02d:%02d",
        vec![day, month_name, year, hh, mm, ss],
    )
}

pub(super) fn address_string(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&ADDRESS_STRING, args)?.req(0);
    let client_address = attr(interp, &this, "client_address")?;
    getitem(interp, &client_address, Value::int(0))
}

#[cfg(test)]
mod tests {
    use super::{parse_version, split_py_whitespace};

    #[test]
    fn splits_on_python_whitespace() {
        assert_eq!(
            split_py_whitespace("GET / HTTP/1.1"),
            ["GET", "/", "HTTP/1.1"]
        );
        assert_eq!(
            split_py_whitespace("  GET\t/a\x1cb\u{85}c\u{a0}d  "),
            ["GET", "/a", "b", "c", "d"]
        );
        assert_eq!(split_py_whitespace("\u{e9}\u{c5}x"), ["\u{e9}\u{c5}x"]);
        assert!(split_py_whitespace(" \r\n").is_empty());
    }

    #[test]
    fn parses_http_versions_like_the_source() {
        assert_eq!(parse_version("HTTP/1.1"), Some(((1, 1), "1.1")));
        assert_eq!(parse_version("HTTP/01.010"), Some(((1, 10), "01.010")));
        assert_eq!(parse_version("HTTP/2.0"), Some(((2, 0), "2.0")));
        assert_eq!(parse_version("HTTP/1"), None);
        assert_eq!(parse_version("HTTP/1.1.1"), None);
        assert_eq!(parse_version("HTTP/1.x"), None);
        assert_eq!(parse_version("HTTP/.1"), None);
        assert_eq!(parse_version("HTTP/12345678901.1"), None);
        assert_eq!(parse_version("http/1.1"), None);
        assert_eq!(parse_version("HTTP/1.\u{b2}"), None);
    }
}
