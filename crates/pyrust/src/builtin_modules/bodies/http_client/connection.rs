//! `HTTPConnection`, `HTTPSConnection` and `_create_https_context`
//! (`Lib/http/client.py`).
//!
//! The connection state lives in the instance `__dict__` under the source's
//! names, including the name-mangled `_HTTPConnection__response` and
//! `_HTTPConnection__state`, and every step goes through the instance
//! (`self._get_hostport()`, `self.putrequest()`, `self.putheader()`,
//! `self.send()`, `self.connect()`, `self._create_connection(...)`,
//! `self.response_class(...)`, ...), so subclasses and the hooks tests
//! replace (`_create_connection`, `response_class`, `_http_vsn`,
//! `auto_open`, ...) behave as in CPython.

use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_kwonly, sig_star};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::headers::{
    disallowed_method_pchar, disallowed_url_pchar, illegal_header_value, legal_header_name,
    search_disallowed, strip_ipv6_iface_value,
};
use super::support::{
    attr, builtin, call, call_builtin, call_kw, debugging, default_timeout, encode, encode_idna,
    eq, exc_is_builtin, falsy, global, hasattr, is_none, isinstance, len_of, method, method_kw,
    print, raise_global, repr_of, set_attr, truthy, try_except, try_finally, type_error, unpack2,
    value_error,
};

const RESPONSE_ATTR: &str = "_HTTPConnection__response";
const STATE_ATTR: &str = "_HTTPConnection__state";

const IS_TEXT_IO: Sig = sig("HTTPConnection._is_textIO", &["stream"], 0);
const GET_CONTENT_LENGTH: Sig = sig("HTTPConnection._get_content_length", &["body", "method"], 0);
const INIT: Sig = sig(
    "HTTPConnection.__init__",
    &[
        "self",
        "host",
        "port",
        "timeout",
        "source_address",
        "blocksize",
    ],
    4,
);
const SET_TUNNEL: Sig = sig(
    "HTTPConnection.set_tunnel",
    &["self", "host", "port", "headers"],
    2,
);
const GET_HOSTPORT: Sig = sig("HTTPConnection._get_hostport", &["self", "host", "port"], 0);
const SET_DEBUGLEVEL: Sig = sig("HTTPConnection.set_debuglevel", &["self", "level"], 0);
const WRAP_IPV6: Sig = sig("HTTPConnection._wrap_ipv6", &["self", "ip"], 0);
const SELF_ONLY: Sig = sig("HTTPConnection.method", &["self"], 0);
const SEND: Sig = sig("HTTPConnection.send", &["self", "data"], 0);
const OUTPUT: Sig = sig("HTTPConnection._output", &["self", "s"], 0);
const READ_READABLE: Sig = sig("HTTPConnection._read_readable", &["self", "readable"], 0);
const SEND_OUTPUT: Sig = sig(
    "HTTPConnection._send_output",
    &["self", "message_body", "encode_chunked"],
    2,
);
const PUTREQUEST: Sig = sig(
    "HTTPConnection.putrequest",
    &["self", "method", "url", "skip_host", "skip_accept_encoding"],
    2,
);
const ENCODE_REQUEST: Sig = sig("HTTPConnection._encode_request", &["self", "request"], 0);
const VALIDATE_METHOD: Sig = sig("HTTPConnection._validate_method", &["self", "method"], 0);
const VALIDATE_PATH: Sig = sig("HTTPConnection._validate_path", &["self", "url"], 0);
const VALIDATE_HOST: Sig = sig("HTTPConnection._validate_host", &["self", "host"], 0);
const PUTHEADER: Sig = sig_star("HTTPConnection.putheader", &["self", "header"], 0);
const ENDHEADERS: Sig = sig_kwonly(
    "HTTPConnection.endheaders",
    &["self", "message_body"],
    1,
    &["encode_chunked"],
);
const REQUEST: Sig = sig_kwonly(
    "HTTPConnection.request",
    &["self", "method", "url", "body", "headers"],
    2,
    &["encode_chunked"],
);
const SEND_REQUEST: Sig = sig(
    "HTTPConnection._send_request",
    &["self", "method", "url", "body", "headers", "encode_chunked"],
    0,
);
const HTTPS_INIT: Sig = sig_kwonly(
    "HTTPSConnection.__init__",
    &["self", "host", "port"],
    1,
    &["timeout", "source_address", "context", "blocksize"],
);
const HTTPS_CONNECT: Sig = sig("HTTPSConnection.connect", &["self"], 0);
const CREATE_HTTPS_CONTEXT: Sig = sig("_create_https_context", &["http_version"], 0);

fn receiver(args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(bind(&SELF_ONLY, args)?.req(0))
}

/// `sys.audit(event, *args)`.
fn audit(interp: &mut Interpreter, event: &str, args: &[Value]) -> Result<()> {
    let sys = global("sys")?;
    let mut pos = vec![Value::string(event)];
    pos.extend_from_slice(args);
    method(interp, &sys, "audit", &pos).map(|_| ())
}

/// `self._HTTPConnection__state`.
fn state_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    attr(interp, this, STATE_ATTR)
}

/// `self.__state == <global name>`.
fn state_is(interp: &mut Interpreter, this: &Value, name: &str) -> Result<bool> {
    let state = state_of(interp, this)?;
    let expected = global(name)?;
    if let (Some(a), Some(b)) = (state.as_str(), expected.as_str()) {
        return Ok(a == b);
    }
    eq(interp, &state, &expected)
}

fn set_state(interp: &mut Interpreter, this: &Value, name: &str) -> Result<()> {
    let value = global(name)?;
    set_attr(interp, this, STATE_ATTR, value)
}

/// `if self.__response and self.__response.isclosed(): self.__response = None`.
fn forget_finished_response(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let response = attr(interp, this, RESPONSE_ATTR)?;
    if truthy(interp, &response)? {
        let closed = method(interp, &response, "isclosed", &[])?;
        if truthy(interp, &closed)? {
            set_attr(interp, this, RESPONSE_ATTR, Value::none())?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Static helpers
// ---------------------------------------------------------------------------

/// `HTTPConnection._is_textIO(stream)`: `isinstance(stream, io.TextIOBase)`.
pub(super) fn is_text_io(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let stream = bind(&IS_TEXT_IO, args)?.req(0);
    let io = global("io")?;
    let text_io_base = attr(interp, &io, "TextIOBase")?;
    Ok(Value::bool_(isinstance(interp, &stream, &text_io_base)?))
}

/// `HTTPConnection._get_content_length(body, method)`.
pub(super) fn get_content_length(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&GET_CONTENT_LENGTH, args)?;
    let body = b.req(0);
    let request_method = b.req(1);
    if is_none(&body) {
        // do an explicit check for not None here to distinguish
        // between unset and set but empty
        let upper = method(interp, &request_method, "upper", &[])?;
        let expecting = global("_METHODS_EXPECTING_BODY")?;
        let found = interp.eval_binary(upper, crate::ast::BinaryOp::In, expecting)?;
        return Ok(if truthy(interp, &found)? {
            Value::int(0)
        } else {
            Value::none()
        });
    }

    if hasattr(interp, &body, "read")? {
        // file-like object.
        return Ok(Value::none());
    }

    if let ValueKind::Bytes(bytes) = body.kind() {
        return Ok(Value::int(bytes.len() as i64));
    }
    // does it implement the buffer protocol (bytes, bytearray, array)?
    let nbytes = try_except(
        interp,
        |interp| {
            let mv = call_builtin(interp, "memoryview", std::slice::from_ref(&body))?;
            attr(interp, &mv, "nbytes").map(Some)
        },
        |exc| exc_is_builtin(exc, "TypeError"),
        |_, _, _| Ok(None),
    )?;
    if let Some(nbytes) = nbytes {
        return Ok(nbytes);
    }

    let str_type = builtin(interp, "str")?;
    if isinstance(interp, &body, &str_type)? {
        return Ok(Value::int(len_of(interp, &body)?));
    }

    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Construction and tunnelling
// ---------------------------------------------------------------------------

/// The body of `HTTPConnection.__init__`.
fn init_impl(
    interp: &mut Interpreter,
    this: &Value,
    host: Value,
    port: Value,
    timeout: Value,
    source_address: Value,
    blocksize: Value,
) -> Result<()> {
    set_attr(interp, this, "timeout", timeout)?;
    set_attr(interp, this, "source_address", source_address)?;
    set_attr(interp, this, "blocksize", blocksize)?;
    set_attr(interp, this, "sock", Value::none())?;
    set_attr(interp, this, "_buffer", Value::list(Vec::new()))?;
    set_attr(interp, this, RESPONSE_ATTR, Value::none())?;
    set_state(interp, this, "_CS_IDLE")?;
    set_attr(interp, this, "_method", Value::none())?;
    set_attr(interp, this, "_tunnel_host", Value::none())?;
    set_attr(interp, this, "_tunnel_port", Value::none())?;
    set_attr(
        interp,
        this,
        "_tunnel_headers",
        Value::dict(crate::value::PyDict::default()),
    )?;
    set_attr(interp, this, "_raw_proxy_headers", Value::none())?;

    let hostport = method(interp, this, "_get_hostport", &[host, port])?;
    let (host, port) = unpack2(interp, &hostport)?;
    set_attr(interp, this, "host", host.clone())?;
    set_attr(interp, this, "port", port)?;

    method(interp, this, "_validate_host", &[host])?;

    // This is stored as an instance variable to allow unit
    // tests to replace it with a suitable mockup
    let socket = global("socket")?;
    let create_connection = attr(interp, &socket, "create_connection")?;
    set_attr(interp, this, "_create_connection", create_connection)
}

/// `HTTPConnection.__init__(self, host, port=None,
/// timeout=socket._GLOBAL_DEFAULT_TIMEOUT, source_address=None,
/// blocksize=8192)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&INIT, args)?;
    let this = b.req(0);
    let host = b.req(1);
    let port = b.or_none(2);
    let timeout = timeout_arg(&mut b, 3)?;
    let source_address = b.or_none(4);
    let blocksize = b.or(5, || Value::int(8192));
    init_impl(
        interp,
        &this,
        host,
        port,
        timeout,
        source_address,
        blocksize,
    )?;
    Ok(Value::none())
}

/// The `timeout=socket._GLOBAL_DEFAULT_TIMEOUT` argument (slot `i`).
fn timeout_arg(b: &mut crate::builtin_modules::threading::args::Bound, i: usize) -> Result<Value> {
    let mut given = true;
    let timeout = b.or(i, || {
        given = false;
        Value::none()
    });
    if given {
        Ok(timeout)
    } else {
        default_timeout()
    }
}

/// `HTTPConnection.set_tunnel(self, host, port=None, headers=None)`.
pub(super) fn set_tunnel(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_TUNNEL, args)?;
    let this = b.req(0);
    let host = b.req(1);
    let port = b.or_none(2);
    let headers = b.or_none(3);

    let sock = attr(interp, &this, "sock")?;
    if truthy(interp, &sock)? {
        return Err(PyError::named(
            "RuntimeError",
            "Can't set up tunnel for established connection".to_string(),
        ));
    }

    let hostport = method(interp, &this, "_get_hostport", &[host, port])?;
    let (tunnel_host, tunnel_port) = unpack2(interp, &hostport)?;
    set_attr(interp, &this, "_tunnel_host", tunnel_host)?;
    set_attr(interp, &this, "_tunnel_port", tunnel_port)?;
    if truthy(interp, &headers)? {
        let copy = method(interp, &headers, "copy", &[])?;
        set_attr(interp, &this, "_tunnel_headers", copy)?;
    } else {
        let current = attr(interp, &this, "_tunnel_headers")?;
        method(interp, &current, "clear", &[])?;
    }

    let tunnel_headers = attr(interp, &this, "_tunnel_headers")?;
    let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &tunnel_headers)?;
    let mut has_host = false;
    while let Some(header) = iter.next(interp)? {
        let lowered = method(interp, &header, "lower", &[])?;
        if eq(interp, &lowered, &Value::string("host"))? {
            has_host = true;
            break;
        }
    }
    if !has_host {
        let tunnel_host = attr(interp, &this, "_tunnel_host")?;
        let encoded = encode_idna(interp, &tunnel_host)?;
        let encoded_host = method(
            interp,
            &Value::bytes(encoded),
            "decode",
            &[Value::string("ascii")],
        )?;
        let tunnel_port = attr(interp, &this, "_tunnel_port")?;
        let value = interp.eval_binary(
            Value::string("%s:%d"),
            crate::ast::BinaryOp::Mod,
            Value::tuple(vec![encoded_host, tunnel_port]),
        )?;
        crate::builtin_modules::operator::setitem_value(
            interp,
            tunnel_headers,
            Value::string("Host"),
            value,
        )?;
    }
    Ok(Value::none())
}

/// `host[start:stop]`.
fn slice(interp: &mut Interpreter, value: &Value, start: Value, stop: Value) -> Result<Value> {
    let key = call_builtin(interp, "slice", &[start, stop])?;
    crate::builtin_modules::operator::getitem_value(interp, value.clone(), key)
}

fn getitem(interp: &mut Interpreter, value: &Value, key: Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, value.clone(), key)
}

/// `HTTPConnection._get_hostport(self, host, port)`.
pub(super) fn get_hostport(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_HOSTPORT, args)?;
    let this = b.req(0);
    let mut host = b.req(1);
    let mut port = b.req(2);
    if is_none(&port) {
        let i = method(interp, &host, "rfind", &[Value::string(":")])?;
        let j = method(interp, &host, "rfind", &[Value::string("]")])?; // ipv6 addresses have [...]
        if super::support::gt(interp, &i, &j)? {
            let after = interp.eval_binary(i.clone(), crate::ast::BinaryOp::Add, Value::int(1))?;
            let tail = slice(interp, &host, after, Value::none())?;
            port = try_except(
                interp,
                |interp| call_builtin(interp, "int", std::slice::from_ref(&tail)),
                |exc| exc_is_builtin(exc, "ValueError"),
                |interp, _, _| {
                    if eq(interp, &tail, &Value::string(""))? {
                        // http://foo.com:/ == http://foo.com/
                        attr(interp, &this, "default_port")
                    } else {
                        let message = interp.eval_binary(
                            Value::string("nonnumeric port: '%s'"),
                            crate::ast::BinaryOp::Mod,
                            tail.clone(),
                        )?;
                        Err(raise_global(interp, "InvalidURL", &[message]))
                    }
                },
            )?;
            host = slice(interp, &host, Value::none(), i)?;
        } else {
            port = attr(interp, &this, "default_port")?;
        }
    }
    if truthy(interp, &host)? {
        let first = getitem(interp, &host, Value::int(0))?;
        if eq(interp, &first, &Value::string("["))? {
            let last = getitem(interp, &host, Value::int(-1))?;
            if eq(interp, &last, &Value::string("]"))? {
                host = slice(interp, &host, Value::int(1), Value::int(-1))?;
            }
        }
    }
    Ok(Value::tuple(vec![host, port]))
}

/// `HTTPConnection.set_debuglevel(self, level)`.
pub(super) fn set_debuglevel(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_DEBUGLEVEL, args)?;
    let this = b.req(0);
    let level = b.req(1);
    set_attr(interp, &this, "debuglevel", level)?;
    Ok(Value::none())
}

/// `HTTPConnection._wrap_ipv6(self, ip)`.
pub(super) fn wrap_ipv6(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&WRAP_IPV6, args)?;
    let _this = b.req(0);
    let ip = b.req(1);
    wrap_ipv6_value(interp, &ip)
}

fn wrap_ipv6_value(interp: &mut Interpreter, ip: &Value) -> Result<Value> {
    if let ValueKind::Bytes(bytes) = ip.kind() {
        if bytes.contains(&b':') && bytes.first() != Some(&b'[') {
            let mut out = Vec::with_capacity(bytes.len() + 2);
            out.push(b'[');
            out.extend_from_slice(bytes.as_slice());
            out.push(b']');
            return Ok(Value::bytes(out));
        }
        return Ok(ip.clone());
    }
    let colon = interp.eval_binary(
        Value::bytes(b":".to_vec()),
        crate::ast::BinaryOp::In,
        ip.clone(),
    )?;
    if truthy(interp, &colon)? {
        let first = getitem(interp, ip, Value::int(0))?;
        if !eq(interp, &first, &Value::int(i64::from(b'[')))? {
            let wrapped = interp.eval_binary(
                Value::bytes(b"[".to_vec()),
                crate::ast::BinaryOp::Add,
                ip.clone(),
            )?;
            return interp.eval_binary(
                wrapped,
                crate::ast::BinaryOp::Add,
                Value::bytes(b"]".to_vec()),
            );
        }
    }
    Ok(ip.clone())
}

/// `self._wrap_ipv6(ip)`.
fn call_wrap_ipv6(interp: &mut Interpreter, this: &Value, ip: Value) -> Result<Value> {
    method(interp, this, "_wrap_ipv6", &[ip])
}

/// `HTTPConnection._tunnel(self)`.
pub(super) fn tunnel(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    let tunnel_host = attr(interp, &this, "_tunnel_host")?;
    let encoded = Value::bytes(encode_idna(interp, &tunnel_host)?);
    let wrapped = call_wrap_ipv6(interp, &this, encoded)?;
    let tunnel_port = attr(interp, &this, "_tunnel_port")?;
    let vsn_str = attr(interp, &this, "_http_vsn_str")?;
    let vsn = encode(interp, &vsn_str, "ascii")?;
    let connect = interp.eval_binary(
        Value::bytes(b"CONNECT %s:%d %s\r\n".to_vec()),
        crate::ast::BinaryOp::Mod,
        Value::tuple(vec![wrapped, tunnel_port, vsn]),
    )?;
    let mut headers = vec![connect];
    let tunnel_headers = attr(interp, &this, "_tunnel_headers")?;
    let items = method(interp, &tunnel_headers, "items", &[])?;
    let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &items)?;
    while let Some(item) = iter.next(interp)? {
        let (header, value) = unpack2(interp, &item)?;
        let header = call_builtin(interp, "format", &[header])?;
        let value = call_builtin(interp, "format", &[value])?;
        let line = format!(
            "{}: {}\r\n",
            header.as_str().unwrap_or_default(),
            value.as_str().unwrap_or_default()
        );
        headers.push(encode(interp, &Value::string(line), "latin-1")?);
    }
    headers.push(Value::bytes(b"\r\n".to_vec()));
    // Making a single send() call instead of one per line encourages
    // the host OS to use a more optimal packet size instead of
    // potentially emitting a series of small packets.
    let joined = join_bytes(interp, b"", headers)?;
    method(interp, &this, "send", &[joined])?;

    let response_class = attr(interp, &this, "response_class")?;
    let sock = attr(interp, &this, "sock")?;
    let request_method = attr(interp, &this, "_method")?;
    let response = call_kw(
        interp,
        response_class,
        &[sock],
        &[("method", request_method)],
    )?;
    try_finally(
        interp,
        |interp| {
            let status = method(interp, &response, "_read_status", &[])?;
            let items = interp.collect_iterable(&status)?;
            let [_version, code, message] = <[Value; 3]>::try_from(items).map_err(|items| {
                value_error(format!(
                    "not enough values to unpack (expected 3, got {})",
                    items.len()
                ))
            })?;

            let read_headers = global("_read_headers")?;
            let fp = attr(interp, &response, "fp")?;
            let raw = call(interp, read_headers, &[fp])?;
            set_attr(interp, &this, "_raw_proxy_headers", raw.clone())?;

            if debugging(interp, &this)? {
                let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &raw)?;
                while let Some(header) = iter.next(interp)? {
                    let decoded = method(interp, &header, "decode", &[])?;
                    print(interp, vec![Value::string("header:"), decoded])?;
                }
            }

            if !eq(interp, &code, &Value::int(200))? {
                method(interp, &this, "close", &[])?;
                let code = call_builtin(interp, "format", &[code])?;
                let message = method(interp, &message, "strip", &[])?;
                let message = call_builtin(interp, "format", &[message])?;
                return Err(PyError::named(
                    "OSError",
                    format!(
                        "Tunnel connection failed: {} {}",
                        code.as_str().unwrap_or_default(),
                        message.as_str().unwrap_or_default()
                    ),
                ));
            }
            Ok(())
        },
        |interp| method(interp, &response, "close", &[]).map(|_| ()),
    )?;
    Ok(Value::none())
}

/// `HTTPConnection.get_proxy_response_headers(self)`.
pub(super) fn get_proxy_response_headers(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    let raw = attr(interp, &this, "_raw_proxy_headers")?;
    if is_none(&raw) {
        return Ok(Value::none());
    }
    let parse = global("_parse_header_lines")?;
    call(interp, parse, &[raw])
}

// ---------------------------------------------------------------------------
// Connecting and sending
// ---------------------------------------------------------------------------

/// `HTTPConnection.connect(self)`.
pub(super) fn connect(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    connect_impl(interp, &this)?;
    Ok(Value::none())
}

fn connect_impl(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let host = attr(interp, this, "host")?;
    let port = attr(interp, this, "port")?;
    audit(
        interp,
        "http.client.connect",
        &[this.clone(), host.clone(), port.clone()],
    )?;
    let create_connection = attr(interp, this, "_create_connection")?;
    let timeout = attr(interp, this, "timeout")?;
    let source_address = attr(interp, this, "source_address")?;
    let sock = call(
        interp,
        create_connection,
        &[Value::tuple(vec![host, port]), timeout, source_address],
    )?;
    set_attr(interp, this, "sock", sock)?;
    // Might fail in OSs that don't implement TCP_NODELAY
    try_except(
        interp,
        |interp| {
            let socket = global("socket")?;
            let level = attr(interp, &socket, "IPPROTO_TCP")?;
            let option = attr(interp, &socket, "TCP_NODELAY")?;
            let sock = attr(interp, this, "sock")?;
            method(interp, &sock, "setsockopt", &[level, option, Value::int(1)]).map(|_| ())
        },
        |exc| exc_is_builtin(exc, "OSError"),
        |interp, exc, error| {
            let errno = attr(interp, exc, "errno")?;
            let errno_mod = global("errno")?;
            let enoprotoopt = attr(interp, &errno_mod, "ENOPROTOOPT")?;
            if !eq(interp, &errno, &enoprotoopt)? {
                return Err(error);
            }
            Ok(())
        },
    )?;

    let tunnel_host = attr(interp, this, "_tunnel_host")?;
    if truthy(interp, &tunnel_host)? {
        method(interp, this, "_tunnel", &[])?;
    }
    Ok(())
}

/// `HTTPConnection.close(self)`.
pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    set_state(interp, &this, "_CS_IDLE")?;
    try_finally(
        interp,
        |interp| {
            let sock = attr(interp, &this, "sock")?;
            if truthy(interp, &sock)? {
                set_attr(interp, &this, "sock", Value::none())?;
                method(interp, &sock, "close", &[])?; // close it manually... there may be other refs
            }
            Ok(())
        },
        |interp| {
            let response = attr(interp, &this, RESPONSE_ATTR)?;
            if truthy(interp, &response)? {
                set_attr(interp, &this, RESPONSE_ATTR, Value::none())?;
                method(interp, &response, "close", &[])?;
            }
            Ok(())
        },
    )?;
    Ok(Value::none())
}

/// `self._is_textIO(stream)`.
fn call_is_text_io(interp: &mut Interpreter, this: &Value, stream: &Value) -> Result<bool> {
    let result = method(interp, this, "_is_textIO", std::slice::from_ref(stream))?;
    truthy(interp, &result)
}

/// `print(*items)` when `self.debuglevel > 0`.
fn trace(interp: &mut Interpreter, this: &Value, items: Vec<Value>) -> Result<()> {
    if debugging(interp, this)? {
        print(interp, items)?;
    }
    Ok(())
}

/// `HTTPConnection.send(self, data)`.
pub(super) fn send(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SEND, args)?;
    let this = b.req(0);
    let data = b.req(1);

    let sock = attr(interp, &this, "sock")?;
    if is_none(&sock) {
        let auto_open = attr(interp, &this, "auto_open")?;
        if truthy(interp, &auto_open)? {
            method(interp, &this, "connect", &[])?;
        } else {
            return Err(raise_global(interp, "NotConnected", &[]));
        }
    }

    if debugging(interp, &this)? {
        let shown = repr_of(interp, &data)?;
        print(interp, vec![Value::string("send:"), Value::string(shown)])?;
    }
    if hasattr(interp, &data, "read")? {
        trace(interp, &this, vec![Value::string("sending a readable")])?;
        let encode_text = call_is_text_io(interp, &this, &data)?;
        if encode_text {
            trace(
                interp,
                &this,
                vec![Value::string("encoding file using iso-8859-1")],
            )?;
        }
        loop {
            let blocksize = attr(interp, &this, "blocksize")?;
            let mut datablock = method(interp, &data, "read", &[blocksize])?;
            if falsy(interp, &datablock)? {
                break;
            }
            if encode_text {
                datablock = encode(interp, &datablock, "iso-8859-1")?;
            }
            audit(
                interp,
                "http.client.send",
                &[this.clone(), datablock.clone()],
            )?;
            let sock = attr(interp, &this, "sock")?;
            method(interp, &sock, "sendall", &[datablock])?;
        }
        return Ok(Value::none());
    }
    audit(interp, "http.client.send", &[this.clone(), data.clone()])?;
    try_except(
        interp,
        |interp| {
            let sock = attr(interp, &this, "sock")?;
            method(interp, &sock, "sendall", std::slice::from_ref(&data)).map(|_| ())
        },
        |exc| exc_is_builtin(exc, "TypeError"),
        |interp, _, _| {
            let collections = global("collections")?;
            let abc = attr(interp, &collections, "abc")?;
            let iterable = attr(interp, &abc, "Iterable")?;
            if isinstance(interp, &data, &iterable)? {
                let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &data)?;
                while let Some(d) = iter.next(interp)? {
                    let sock = attr(interp, &this, "sock")?;
                    method(interp, &sock, "sendall", &[d])?;
                }
                Ok(())
            } else {
                let kind = super::support::type_of(interp, &data)?;
                let message = format!(
                    "data should be a bytes-like object or an iterable, got {}",
                    repr_of(interp, &kind)?
                );
                Err(type_error(message))
            }
        },
    )?;
    Ok(Value::none())
}

/// `HTTPConnection._output(self, s)`: add a line of output to the current
/// request buffer.
pub(super) fn output(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&OUTPUT, args)?;
    let this = b.req(0);
    let s = b.req(1);
    let buffer = attr(interp, &this, "_buffer")?;
    method(interp, &buffer, "append", &[s])?;
    Ok(Value::none())
}

/// The generator `HTTPConnection._read_readable(self, readable)` returns.
struct ReadReadable {
    this: Value,
    readable: Value,
    /// `None` until the body has started: whether blocks are encoded.
    encode: Option<bool>,
}

impl crate::builtin_modules::traceback::support::GenBody for ReadReadable {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        let encode_text = match self.encode {
            Some(encode_text) => encode_text,
            None => {
                trace(
                    interp,
                    &self.this,
                    vec![Value::string("reading a readable")],
                )?;
                let encode_text = call_is_text_io(interp, &self.this, &self.readable)?;
                if encode_text {
                    trace(
                        interp,
                        &self.this,
                        vec![Value::string("encoding file using iso-8859-1")],
                    )?;
                }
                self.encode = Some(encode_text);
                encode_text
            }
        };
        let blocksize = attr(interp, &self.this, "blocksize")?;
        let datablock = method(interp, &self.readable, "read", &[blocksize])?;
        if falsy(interp, &datablock)? {
            return Ok(None);
        }
        if encode_text {
            return encode(interp, &datablock, "iso-8859-1").map(Some);
        }
        Ok(Some(datablock))
    }
}

/// `HTTPConnection._read_readable(self, readable)`.
pub(super) fn read_readable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let mut b = bind(&READ_READABLE, args)?;
    let this = b.req(0);
    let readable = b.req(1);
    Ok(crate::builtin_modules::traceback::support::generator(
        ReadReadable {
            this,
            readable,
            encode: None,
        },
    ))
}

/// `sep.join(parts)` for `bytes`.
fn join_bytes(interp: &mut Interpreter, sep: &[u8], parts: Vec<Value>) -> Result<Value> {
    if parts
        .iter()
        .all(|part| matches!(part.kind(), ValueKind::Bytes(_)))
    {
        let mut out = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                out.extend_from_slice(sep);
            }
            if let ValueKind::Bytes(bytes) = part.kind() {
                out.extend_from_slice(bytes.as_slice());
            }
        }
        return Ok(Value::bytes(out));
    }
    method(
        interp,
        &Value::bytes(sep.to_vec()),
        "join",
        &[Value::list(parts)],
    )
}

/// `self._http_vsn == 11`.
fn is_http11(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let vsn = attr(interp, this, "_http_vsn")?;
    eq(interp, &vsn, &Value::int(11))
}

/// `HTTPConnection._send_output(self, message_body=None,
/// encode_chunked=False)`.
pub(super) fn send_output(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SEND_OUTPUT, args)?;
    let this = b.req(0);
    let message_body = b.or_none(1);
    let encode_chunked = b.or(2, || Value::bool_(false));

    let buffer = attr(interp, &this, "_buffer")?;
    method(
        interp,
        &buffer,
        "extend",
        &[Value::tuple(vec![
            Value::bytes(Vec::new()),
            Value::bytes(Vec::new()),
        ])],
    )?;
    let parts = interp.collect_iterable(&buffer)?;
    let msg = join_bytes(interp, b"\r\n", parts)?;
    let everything = call_builtin(interp, "slice", &[Value::none(), Value::none()])?;
    crate::builtin_modules::operator::delitem_value(interp, buffer, everything)?;
    method(interp, &this, "send", &[msg])?;

    if is_none(&message_body) {
        return Ok(Value::none());
    }

    // create a consistent interface to message_body
    let chunks = if hasattr(interp, &message_body, "read")? {
        // Let file-like take precedence over byte-like.  This
        // is needed to allow the current position of mmap'ed
        // files to be taken into account.
        method(interp, &this, "_read_readable", &[message_body])?
    } else {
        // this is solely to check to see if message_body
        // implements the buffer API.
        let is_buffer = matches!(message_body.kind(), ValueKind::Bytes(_))
            || try_except(
                interp,
                |interp| {
                    call_builtin(interp, "memoryview", std::slice::from_ref(&message_body))
                        .map(|_| true)
                },
                |exc| exc_is_builtin(exc, "TypeError"),
                |_, _, _| Ok(false),
            )?;
        if is_buffer {
            // the object implements the buffer interface and
            // can be passed directly into socket methods
            Value::tuple(vec![message_body])
        } else {
            try_except(
                interp,
                |interp| call_builtin(interp, "iter", std::slice::from_ref(&message_body)),
                |exc| exc_is_builtin(exc, "TypeError"),
                |interp, _, _| {
                    let kind = super::support::type_of(interp, &message_body)?;
                    Err(type_error(format!(
                        "message_body should be a bytes-like object or an iterable, got {}",
                        repr_of(interp, &kind)?
                    )))
                },
            )?
        }
    };

    let chunked = truthy(interp, &encode_chunked)?;
    let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &chunks)?;
    while let Some(mut chunk) = iter.next(interp)? {
        if falsy(interp, &chunk)? {
            trace(
                interp,
                &this,
                vec![Value::string("Zero length chunk ignored")],
            )?;
            continue;
        }

        if chunked && is_http11(interp, &this)? {
            // chunked encoding
            let size = len_of(interp, &chunk)?;
            let head = format!("{size:X}\r\n").into_bytes();
            let framed = match chunk.kind() {
                ValueKind::Bytes(bytes) => {
                    let mut out = head.clone();
                    out.extend_from_slice(bytes.as_slice());
                    out.extend_from_slice(b"\r\n");
                    Some(Value::bytes(out))
                }
                _ => None,
            };
            chunk = match framed {
                Some(framed) => framed,
                None => {
                    let joined = interp.eval_binary(
                        Value::bytes(head),
                        crate::ast::BinaryOp::Add,
                        chunk.clone(),
                    )?;
                    interp.eval_binary(
                        joined,
                        crate::ast::BinaryOp::Add,
                        Value::bytes(b"\r\n".to_vec()),
                    )?
                }
            };
        }
        method(interp, &this, "send", &[chunk])?;
    }

    if chunked && is_http11(interp, &this)? {
        // end chunked transfer
        method(
            interp,
            &this,
            "send",
            &[Value::bytes(b"0\r\n\r\n".to_vec())],
        )?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Building the request
// ---------------------------------------------------------------------------

/// `host.encode("ascii")`, falling back to `host.encode("idna")`.
fn encode_host(interp: &mut Interpreter, host: &Value) -> Result<Value> {
    if let Some(text) = host.as_str()
        && text.is_ascii()
    {
        return Ok(Value::bytes(text.as_bytes().to_vec()));
    }
    try_except(
        interp,
        |interp| encode(interp, host, "ascii"),
        |exc| exc_is_builtin(exc, "UnicodeEncodeError"),
        |interp, _, _| encode_idna(interp, host).map(Value::bytes),
    )
}

/// `HTTPConnection.putrequest(self, method, url, skip_host=False,
/// skip_accept_encoding=False)`.
pub(super) fn putrequest(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PUTREQUEST, args)?;
    let this = b.req(0);
    let request_method = b.req(1);
    let url = b.req(2);
    let skip_host = b.or(3, || Value::bool_(false));
    let skip_accept_encoding = b.or(4, || Value::bool_(false));

    // if a prior response has been completed, then forget about it.
    forget_finished_response(interp, &this)?;

    // in certain cases, we cannot issue another request on this connection.
    if state_is(interp, &this, "_CS_IDLE")? {
        set_state(interp, &this, "_CS_REQ_STARTED")?;
    } else {
        let state = state_of(interp, &this)?;
        return Err(raise_global(interp, "CannotSendRequest", &[state]));
    }

    method(
        interp,
        &this,
        "_validate_method",
        std::slice::from_ref(&request_method),
    )?;

    // Save the method for use later in the response phase
    set_attr(interp, &this, "_method", request_method.clone())?;

    let url = if truthy(interp, &url)? {
        url
    } else {
        Value::string("/")
    };
    method(interp, &this, "_validate_path", std::slice::from_ref(&url))?;

    let vsn_str = attr(interp, &this, "_http_vsn_str")?;
    let request = interp.eval_binary(
        Value::string("%s %s %s"),
        crate::ast::BinaryOp::Mod,
        Value::tuple(vec![request_method, url.clone(), vsn_str]),
    )?;

    let encoded = method(interp, &this, "_encode_request", &[request])?;
    method(interp, &this, "_output", &[encoded])?;

    if is_http11(interp, &this)? {
        // Issue some standard headers for better HTTP/1.1 compliance

        if !truthy(interp, &skip_host)? {
            // If we need a non-standard port,include it in the
            // header.  If the request is going through a proxy,
            // but the host of the actual URL, not the host of the
            // proxy.

            let mut netloc = Value::string("");
            let starts = method(interp, &url, "startswith", &[Value::string("http")])?;
            if truthy(interp, &starts)? {
                let urlsplit = global("urlsplit")?;
                let parts = call(interp, urlsplit, std::slice::from_ref(&url))?;
                let parts = interp.collect_iterable(&parts)?;
                let [_, loc, _, _, _] = <[Value; 5]>::try_from(parts).map_err(|items| {
                    value_error(format!(
                        "not enough values to unpack (expected 5, got {})",
                        items.len()
                    ))
                })?;
                netloc = loc;
            }

            if truthy(interp, &netloc)? {
                let netloc_enc = encode_host(interp, &netloc)?;
                let header = strip_ipv6_iface_value(interp, &netloc_enc)?;
                method(interp, &this, "putheader", &[Value::string("Host"), header])?;
            } else {
                let tunnel_host = attr(interp, &this, "_tunnel_host")?;
                let (host, port) = if truthy(interp, &tunnel_host)? {
                    let port = attr(interp, &this, "_tunnel_port")?;
                    (tunnel_host, port)
                } else {
                    let host = attr(interp, &this, "host")?;
                    let port = attr(interp, &this, "port")?;
                    (host, port)
                };

                let host_enc = encode_host(interp, &host)?;

                // As per RFC 273, IPv6 address should be wrapped with []
                // when used as Host header
                let mut host_enc = call_wrap_ipv6(interp, &this, host_enc)?;
                let has_colon =
                    interp.eval_binary(Value::string(":"), crate::ast::BinaryOp::In, host)?;
                if truthy(interp, &has_colon)? {
                    host_enc = strip_ipv6_iface_value(interp, &host_enc)?;
                }

                let default_port = attr(interp, &this, "default_port")?;
                if eq(interp, &port, &default_port)? {
                    method(
                        interp,
                        &this,
                        "putheader",
                        &[Value::string("Host"), host_enc],
                    )?;
                } else {
                    let host_str = method(interp, &host_enc, "decode", &[Value::string("ascii")])?;
                    let value = interp.eval_binary(
                        Value::string("%s:%s"),
                        crate::ast::BinaryOp::Mod,
                        Value::tuple(vec![host_str, port]),
                    )?;
                    method(interp, &this, "putheader", &[Value::string("Host"), value])?;
                }
            }
        }

        // we only want a Content-Encoding of "identity" since we don't
        // support encodings such as x-gzip or x-deflate.
        if !truthy(interp, &skip_accept_encoding)? {
            method(
                interp,
                &this,
                "putheader",
                &[Value::string("Accept-Encoding"), Value::string("identity")],
            )?;
        }
    }
    Ok(Value::none())
}

/// `HTTPConnection._encode_request(self, request)`.
pub(super) fn encode_request(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ENCODE_REQUEST, args)?;
    let _this = b.req(0);
    let request = b.req(1);
    // ASCII also helps prevent CVE-2019-9740.
    encode(interp, &request, "ascii")
}

/// `HTTPConnection._validate_method(self, method)`.
pub(super) fn validate_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&VALIDATE_METHOD, args)?;
    let _this = b.req(0);
    let request_method = b.req(1);
    // prevent http header injection
    if let Some(found) = search_disallowed(
        interp,
        &request_method,
        "_contains_disallowed_method_pchar_re",
        disallowed_method_pchar,
    )? {
        let shown = repr_of(interp, &request_method)?;
        return Err(value_error(format!(
            "method can't contain control characters. {shown} (found at least {found})"
        )));
    }
    Ok(Value::none())
}

/// `InvalidURL("URL can't contain control characters. ...")` when `text`
/// contains a disallowed character.
fn validate_url_text(interp: &mut Interpreter, text: &Value) -> Result<Value> {
    if let Some(found) = search_disallowed(
        interp,
        text,
        "_contains_disallowed_url_pchar_re",
        disallowed_url_pchar,
    )? {
        let shown = repr_of(interp, text)?;
        let message =
            format!("URL can't contain control characters. {shown} (found at least {found})");
        return Err(raise_global(
            interp,
            "InvalidURL",
            &[Value::string(message)],
        ));
    }
    Ok(Value::none())
}

/// `HTTPConnection._validate_path(self, url)`: prevent CVE-2019-9740.
pub(super) fn validate_path(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&VALIDATE_PATH, args)?;
    let _this = b.req(0);
    let url = b.req(1);
    validate_url_text(interp, &url)
}

/// `HTTPConnection._validate_host(self, host)`: prevent CVE-2019-18348.
pub(super) fn validate_host(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&VALIDATE_HOST, args)?;
    let _this = b.req(0);
    let host = b.req(1);
    validate_url_text(interp, &host)
}

/// `HTTPConnection.putheader(self, header, *values)`.
pub(super) fn putheader(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PUTHEADER, args)?;
    let this = b.req(0);
    let mut header = b.req(1);
    let values = std::mem::take(&mut b.var_pos);

    if !state_is(interp, &this, "_CS_REQ_STARTED")? {
        return Err(raise_global(interp, "CannotSendHeader", &[]));
    }

    if hasattr(interp, &header, "encode")? {
        header = encode(interp, &header, "ascii")?;
    }

    if !legal_header_name(interp, &header)? {
        let shown = repr_of(interp, &header)?;
        return Err(value_error(format!("Invalid header name {shown}")));
    }

    let int_type = builtin(interp, "int")?;
    let mut encoded = Vec::with_capacity(values.len());
    for one_value in values {
        let one_value = if hasattr(interp, &one_value, "encode")? {
            encode(interp, &one_value, "latin-1")?
        } else if isinstance(interp, &one_value, &int_type)? {
            let text = call_builtin(interp, "str", &[one_value])?;
            encode(interp, &text, "ascii")?
        } else {
            one_value
        };

        if illegal_header_value(interp, &one_value)? {
            let shown = repr_of(interp, &one_value)?;
            return Err(value_error(format!("Invalid header value {shown}")));
        }
        encoded.push(one_value);
    }

    let value = join_bytes(interp, b"\r\n\t", encoded)?;
    let header = interp.eval_binary(
        header,
        crate::ast::BinaryOp::Add,
        Value::bytes(b": ".to_vec()),
    )?;
    let header = interp.eval_binary(header, crate::ast::BinaryOp::Add, value)?;
    method(interp, &this, "_output", &[header])?;
    Ok(Value::none())
}

/// `HTTPConnection.endheaders(self, message_body=None, *,
/// encode_chunked=False)`.
pub(super) fn endheaders(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ENDHEADERS, args)?;
    let this = b.req(0);
    let message_body = b.or_none(1);
    let encode_chunked = b.or(2, || Value::bool_(false));
    if state_is(interp, &this, "_CS_REQ_STARTED")? {
        set_state(interp, &this, "_CS_REQ_SENT")?;
    } else {
        return Err(raise_global(interp, "CannotSendHeader", &[]));
    }
    method_kw(
        interp,
        &this,
        "_send_output",
        &[message_body],
        &[("encode_chunked", encode_chunked)],
    )?;
    Ok(Value::none())
}

/// `HTTPConnection.request(self, method, url, body=None, headers={}, *,
/// encode_chunked=False)`.
pub(super) fn request(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&REQUEST, args)?;
    let this = b.req(0);
    let request_method = b.req(1);
    let url = b.req(2);
    let body = b.or_none(3);
    let headers = b.or(4, || Value::dict(crate::value::PyDict::default()));
    let encode_chunked = b.or(5, || Value::bool_(false));
    method(
        interp,
        &this,
        "_send_request",
        &[request_method, url, body, headers, encode_chunked],
    )?;
    Ok(Value::none())
}

/// `HTTPConnection._send_request(self, method, url, body, headers,
/// encode_chunked)`.
pub(super) fn send_request(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SEND_REQUEST, args)?;
    let this = b.req(0);
    let request_method = b.req(1);
    let url = b.req(2);
    let mut body = b.req(3);
    let headers = b.req(4);
    let mut encode_chunked = b.req(5);

    // Honor explicitly requested Host: and Accept-Encoding: headers.
    let mut header_names: Vec<String> = Vec::new();
    let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &headers)?;
    while let Some(k) = iter.next(interp)? {
        let lowered = method(interp, &k, "lower", &[])?;
        if let Some(text) = crate::builtin_modules::bz2::support::str_text(&lowered) {
            header_names.push(text);
        }
    }
    let has = |name: &str| header_names.iter().any(|n| n == name);
    let mut skips: Vec<(&str, Value)> = Vec::new();
    if has("host") {
        skips.push(("skip_host", Value::int(1)));
    }
    if has("accept-encoding") {
        skips.push(("skip_accept_encoding", Value::int(1)));
    }

    method_kw(
        interp,
        &this,
        "putrequest",
        &[request_method.clone(), url],
        &skips,
    )?;

    // chunked encoding will happen if HTTP/1.1 is used and either
    // the caller passes encode_chunked=True or the following
    // conditions hold:
    // 1. content-length has not been explicitly set
    // 2. the body is a file or iterable, but not a str or bytes-like
    // 3. Transfer-Encoding has NOT been explicitly set by the caller

    if !has("content-length") {
        // only chunk body if not explicitly set for backwards
        // compatibility, assuming the client code is already handling the
        // chunking
        if !has("transfer-encoding") {
            // if content-length cannot be automatically determined, fall
            // back to chunked encoding
            encode_chunked = Value::bool_(false);
            let content_length = method(
                interp,
                &this,
                "_get_content_length",
                &[body.clone(), request_method],
            )?;
            if is_none(&content_length) {
                if !is_none(&body) {
                    if debugging(interp, &this)? {
                        let message = interp.eval_binary(
                            Value::string("Unable to determine size of %r"),
                            crate::ast::BinaryOp::Mod,
                            body.clone(),
                        )?;
                        print(interp, vec![message])?;
                    }
                    encode_chunked = Value::bool_(true);
                    method(
                        interp,
                        &this,
                        "putheader",
                        &[Value::string("Transfer-Encoding"), Value::string("chunked")],
                    )?;
                }
            } else {
                let length = call_builtin(interp, "str", &[content_length])?;
                method(
                    interp,
                    &this,
                    "putheader",
                    &[Value::string("Content-Length"), length],
                )?;
            }
        }
    } else {
        encode_chunked = Value::bool_(false);
    }

    let items = method(interp, &headers, "items", &[])?;
    let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &items)?;
    while let Some(item) = iter.next(interp)? {
        let (hdr, value) = unpack2(interp, &item)?;
        method(interp, &this, "putheader", &[hdr, value])?;
    }
    let str_type = builtin(interp, "str")?;
    if isinstance(interp, &body, &str_type)? {
        // RFC 2616 Section 3.7.1 says that text default has a
        // default charset of iso-8859-1.
        let encode_fn = global("_encode")?;
        body = call(interp, encode_fn, &[body, Value::string("body")])?;
    }
    method_kw(
        interp,
        &this,
        "endheaders",
        &[body],
        &[("encode_chunked", encode_chunked)],
    )?;
    Ok(Value::none())
}

/// `HTTPConnection.getresponse(self)`.
pub(super) fn getresponse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;

    // if a prior response has been completed, then forget about it.
    forget_finished_response(interp, &this)?;

    // if a prior response exists, then it must be completed (otherwise, we
    // cannot read this response's header to determine the connection-close
    // behavior)
    let pending = attr(interp, &this, RESPONSE_ATTR)?;
    if !state_is(interp, &this, "_CS_REQ_SENT")? || truthy(interp, &pending)? {
        let state = state_of(interp, &this)?;
        return Err(raise_global(interp, "ResponseNotReady", &[state]));
    }

    let response_class = attr(interp, &this, "response_class")?;
    let sock = attr(interp, &this, "sock")?;
    let request_method = attr(interp, &this, "_method")?;
    let response = if debugging(interp, &this)? {
        let level = attr(interp, &this, "debuglevel")?;
        call_kw(
            interp,
            response_class,
            &[sock, level],
            &[("method", request_method)],
        )?
    } else {
        call_kw(
            interp,
            response_class,
            &[sock],
            &[("method", request_method)],
        )?
    };

    super::support::on_error(
        interp,
        |interp| {
            super::support::on_matching_error(
                interp,
                |interp| method(interp, &response, "begin", &[]).map(|_| ()),
                |exc| exc_is_builtin(exc, "ConnectionError"),
                |interp| method(interp, &this, "close", &[]).map(|_| ()),
            )?;
            let will_close = attr(interp, &response, "will_close")?;
            let unknown = global("_UNKNOWN")?;
            if eq(interp, &will_close, &unknown)? {
                return Err(PyError::named("AssertionError", String::new()));
            }
            set_state(interp, &this, "_CS_IDLE")?;

            if truthy(interp, &will_close)? {
                // this effectively passes the connection to the response
                method(interp, &this, "close", &[])?;
            } else {
                // remember this, so we can tell when it is complete
                set_attr(interp, &this, RESPONSE_ATTR, response.clone())?;
            }
            Ok(())
        },
        |interp| method(interp, &response, "close", &[]).map(|_| ()),
    )?;
    Ok(response)
}

// ---------------------------------------------------------------------------
// HTTPS
// ---------------------------------------------------------------------------

/// `_create_https_context(http_version)`.
pub(super) fn create_https_context(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let http_version = bind(&CREATE_HTTPS_CONTEXT, args)?.req(0);
    // Function also used by urllib.request to be able to set the check_hostname
    // attribute on a context object.
    let ssl = global("ssl")?;
    let context = method(interp, &ssl, "_create_default_https_context", &[])?;
    // send ALPN extension to indicate HTTP/1.1 protocol
    if eq(interp, &http_version, &Value::int(11))? {
        method(
            interp,
            &context,
            "set_alpn_protocols",
            &[Value::list(vec![Value::string("http/1.1")])],
        )?;
    }
    // enable PHA for TLS 1.3 connections if available
    let pha = attr(interp, &context, "post_handshake_auth")?;
    if !is_none(&pha) {
        set_attr(interp, &context, "post_handshake_auth", Value::bool_(true))?;
    }
    Ok(context)
}

/// `HTTPSConnection.__init__(self, host, port=None, *,
/// timeout=socket._GLOBAL_DEFAULT_TIMEOUT, source_address=None,
/// context=None, blocksize=8192)`.
pub(super) fn https_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HTTPS_INIT, args)?;
    let this = b.req(0);
    let host = b.req(1);
    let port = b.or_none(2);
    let timeout = timeout_arg(&mut b, 3)?;
    let source_address = b.or_none(4);
    let mut context = b.or_none(5);
    let blocksize = b.or(6, || Value::int(8192));

    let class = global("HTTPSConnection")?;
    let parent = call_builtin(interp, "super", &[class, this.clone()])?;
    method_kw(
        interp,
        &parent,
        "__init__",
        &[host, port, timeout, source_address],
        &[("blocksize", blocksize)],
    )?;
    if is_none(&context) {
        let vsn = attr(interp, &this, "_http_vsn")?;
        let create = global("_create_https_context")?;
        context = call(interp, create, &[vsn])?;
    }
    set_attr(interp, &this, "_context", context)?;
    Ok(Value::none())
}

/// `HTTPSConnection.connect(self)`: connect to a host on a given (SSL)
/// port.
pub(super) fn https_connect(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&HTTPS_CONNECT, args)?.req(0);
    let class = global("HTTPSConnection")?;
    let parent = call_builtin(interp, "super", &[class, this.clone()])?;
    method(interp, &parent, "connect", &[])?;

    let tunnel_host = attr(interp, &this, "_tunnel_host")?;
    let server_hostname = if truthy(interp, &tunnel_host)? {
        tunnel_host
    } else {
        attr(interp, &this, "host")?
    };

    let context = attr(interp, &this, "_context")?;
    let sock = attr(interp, &this, "sock")?;
    let wrapped = method_kw(
        interp,
        &context,
        "wrap_socket",
        &[sock],
        &[("server_hostname", server_hostname)],
    )?;
    set_attr(interp, &this, "sock", wrapped)?;
    Ok(Value::none())
}
