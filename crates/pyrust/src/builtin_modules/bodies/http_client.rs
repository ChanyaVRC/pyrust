// `http.client` module — 100% native Rust port of CPython 3.12.3's
// `Lib/http/client.py` (issues #3207, #3612); no Python source is injected.
//
// The public surface is the source's: `HTTPConnection` / `HTTPSConnection`
// (when `ssl` imports), `HTTPResponse` (an `io.BufferedIOBase`),
// `HTTPMessage` (an `email.message.Message`), `parse_headers`, `responses`,
// `HTTP_PORT` / `HTTPS_PORT`, the `HTTPStatus` members mirrored as module
// constants, the `HTTPException` hierarchy and `error`, plus the private
// helpers other modules and tests use (`_MAXLINE`, `_MAXHEADERS`,
// `_read_headers`, `_parse_header_lines`, `_encode`, `_strip_ipv6_iface`,
// `_create_https_context`, the `_CS_*` states, the header/URL regexes) and
// the source's imports (`email`, `errno`, `http`, `io`, `re`, `socket`,
// `sys`, `collections`, `urlsplit`, `ssl`), in the source's namespace order.
//
// As in the source, the classes keep their state in the instance `__dict__`
// and the methods call each other through the instance and read the module
// globals at call time, so subclasses (`urllib.request`'s handlers,
// `xmlrpc.client`, user code overriding `response_class`, `_http_vsn`,
// `_create_connection`, ...) and patched globals behave as in CPython.
// Headers are parsed by `email.parser.Parser`, exactly as the source does.
//
// Layout of `bodies/http_client/`: `connection` (`HTTPConnection`,
// `HTTPSConnection`, `_create_https_context`), `response` (`HTTPResponse`
// and the `io.IOBase` defaults it inherits), `headers` (the module-level
// helpers, `HTTPMessage.getallmatchingheaders` and the regex scanners),
// `errors` (the exception `__init__`s), `support` (module state and Python
// operations) and `docs` (CPython's docstrings).
//
// Reference: <https://docs.python.org/3.12/library/http.client.html>

#[path = "http_client/connection.rs"]
mod connection;
#[path = "http_client/docs.rs"]
mod docs;
#[path = "http_client/errors.rs"]
mod errors;
#[path = "http_client/headers.rs"]
mod headers;
#[path = "http_client/response.rs"]
mod response;
#[path = "http_client/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

/// `__all__` (`"HTTPSConnection"` is appended when `ssl` imports).
const ALL: [&str; 18] = [
    "HTTPResponse",
    "HTTPConnection",
    "HTTPException",
    "NotConnected",
    "UnknownProtocol",
    "UnknownTransferEncoding",
    "UnimplementedFileMode",
    "IncompleteRead",
    "InvalidURL",
    "ImproperConnectionState",
    "CannotSendRequest",
    "CannotSendHeader",
    "ResponseNotReady",
    "BadStatusLine",
    "LineTooLong",
    "RemoteDisconnected",
    "error",
    "responses",
];

/// Module attributes before the `HTTPStatus` members, in CPython's order.
const ORDER_HEAD: [&str; 16] = [
    "email",
    "errno",
    "http",
    "io",
    "re",
    "socket",
    "sys",
    "collections",
    "urlsplit",
    "__all__",
    "HTTP_PORT",
    "HTTPS_PORT",
    "_UNKNOWN",
    "_CS_IDLE",
    "_CS_REQ_STARTED",
    "_CS_REQ_SENT",
];

/// Module attributes after the `HTTPStatus` members, in CPython's order.
const ORDER_TAIL: [&str; 34] = [
    "responses",
    "_MAXLINE",
    "_MAXHEADERS",
    "_is_legal_header_name",
    "_is_illegal_header_value",
    "_contains_disallowed_url_pchar_re",
    "_contains_disallowed_method_pchar_re",
    "_METHODS_EXPECTING_BODY",
    "_encode",
    "_strip_ipv6_iface",
    "HTTPMessage",
    "_read_headers",
    "_parse_header_lines",
    "parse_headers",
    "HTTPResponse",
    "_create_https_context",
    "HTTPConnection",
    "ssl",
    "HTTPSConnection",
    "HTTPException",
    "NotConnected",
    "InvalidURL",
    "UnknownProtocol",
    "UnknownTransferEncoding",
    "UnimplementedFileMode",
    "IncompleteRead",
    "ImproperConnectionState",
    "CannotSendRequest",
    "CannotSendHeader",
    "ResponseNotReady",
    "BadStatusLine",
    "LineTooLong",
    "RemoteDisconnected",
    "error",
];

/// `HTTPResponse`'s own attributes, in CPython's order (the `io` defaults
/// pyrust's empty `io.IOBase` lacks follow them).
const RESPONSE_ORDER: [&str; 31] = [
    "__module__",
    "__init__",
    "_read_status",
    "begin",
    "_check_close",
    "_close_conn",
    "close",
    "flush",
    "readable",
    "isclosed",
    "read",
    "readinto",
    "_read_next_chunk_size",
    "_read_and_discard_trailer",
    "_get_chunk_left",
    "_read_chunked",
    "_readinto_chunked",
    "_safe_read",
    "_safe_readinto",
    "read1",
    "peek",
    "readline",
    "_read1_chunked",
    "_peek_chunked",
    "fileno",
    "getheader",
    "getheaders",
    "__iter__",
    "info",
    "geturl",
    "getcode",
];

/// `HTTPConnection`'s attributes, in CPython's order.
const CONNECTION_ORDER: [&str; 32] = [
    "__module__",
    "_http_vsn",
    "_http_vsn_str",
    "response_class",
    "default_port",
    "auto_open",
    "debuglevel",
    "_is_textIO",
    "_get_content_length",
    "__init__",
    "set_tunnel",
    "_get_hostport",
    "set_debuglevel",
    "_wrap_ipv6",
    "_tunnel",
    "get_proxy_response_headers",
    "connect",
    "close",
    "send",
    "_output",
    "_read_readable",
    "_send_output",
    "putrequest",
    "_encode_request",
    "_validate_method",
    "_validate_path",
    "_validate_host",
    "putheader",
    "endheaders",
    "request",
    "_send_request",
    "getresponse",
];

/// The docstring of a native `http.client` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// A class of the module, by name.
fn class_rc(
    module: &Rc<RefCell<PyModule>>,
    name: &str,
) -> Result<Rc<RefCell<crate::value::PyClass>>> {
    match module
        .borrow()
        .get_attr_value(name)
        .as_ref()
        .map(Value::kind)
    {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "http.client: missing class {name}"
        ))),
    }
}

/// The class object behind a class value.
fn class_of_value(value: &Value, what: &str) -> Result<Rc<RefCell<crate::value::PyClass>>> {
    match value.kind() {
        ValueKind::PyClass(class) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "http.client: {what} is not a class"
        ))),
    }
}

/// Bind what `Lib/http/client.py` gets from its imports and module-level
/// statements, finish the classes and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // import email.parser; import email.message; import errno; import http
    // import io; import re; import socket; import sys; import collections.abc
    // from urllib.parse import urlsplit
    interp.load_module("email.parser")?;
    let email_message = interp.load_module("email.message")?;
    let email = interp.load_module("email")?;
    let errno = interp.load_module("errno")?;
    let http = interp.load_module("http")?;
    let io = interp.load_module("io")?;
    let re = interp.load_module("re")?;
    let socket = interp.load_module("socket")?;
    let sys = interp.load_module("sys")?;
    interp.load_module("collections.abc")?;
    let collections = interp.load_module("collections")?;
    let urllib_parse = interp.load_module("urllib.parse")?;
    let urlsplit = interp.get_attr(&urllib_parse, "urlsplit")?;
    let builtins = interp.load_module("builtins")?;
    let print = interp.get_attr(&builtins, "print")?;
    let set_type = interp.get_attr(&builtins, "set")?;
    let default_timeout = interp.get_attr(&socket, "_GLOBAL_DEFAULT_TIMEOUT")?;

    // class HTTPMessage(email.message.Message)
    let message_base = interp.get_attr(&email_message, "Message")?;
    let http_message = class_rc(module, "HTTPMessage")?;
    link_class_bases(
        &http_message,
        vec![class_of_value(&message_base, "Message")?],
    );
    // class HTTPResponse(io.BufferedIOBase)
    let buffered_io_base = interp.get_attr(&io, "BufferedIOBase")?;
    let http_response = class_rc(module, "HTTPResponse")?;
    link_class_bases(
        &http_response,
        vec![class_of_value(&buffered_io_base, "BufferedIOBase")?],
    );
    {
        let mut class = http_response.borrow_mut();
        crate::builtin_modules::_socket::reorder_namespace(
            &mut class.attrs,
            &RESPONSE_ORDER,
            false,
        );
        class.bump_mutation_version();
    }
    // response_class = HTTPResponse; default_port = HTTP_PORT
    let http_connection = class_rc(module, "HTTPConnection")?;
    {
        let mut class = http_connection.borrow_mut();
        class.attrs.insert(
            "response_class".to_string(),
            Value::py_class(Rc::clone(&http_response)),
        );
        crate::builtin_modules::_socket::reorder_namespace(
            &mut class.attrs,
            &CONNECTION_ORDER,
            false,
        );
        class.bump_mutation_version();
    }

    // globals().update(http.HTTPStatus.__members__)
    // responses = {v: v.phrase for v in http.HTTPStatus.__members__.values()}
    let http_status = interp.get_attr(&http, "HTTPStatus")?;
    let members = interp.get_attr(&http_status, "__members__")?;
    let items = support::method(interp, &members, "items", &[])?;
    let mut status_names: Vec<String> = Vec::new();
    let mut status_members: Vec<(String, Value)> = Vec::new();
    let responses = Value::dict(crate::value::PyDict::default());
    for item in interp.collect_iterable(&items)? {
        let (name, member) = support::unpack2(interp, &item)?;
        let name = name.as_str().unwrap_or_default().to_string();
        let phrase = interp.get_attr(&member, "phrase")?;
        interp.dict_set_value(&responses, member.clone(), phrase)?;
        status_names.push(name.clone());
        status_members.push((name, member));
    }

    // The header-name / header-value / URL / method regexes.
    let compile = interp.get_attr(&re, "compile")?;
    let mut regexes: Vec<(&str, Value)> = Vec::new();
    for (name, pattern, is_bytes, bound) in headers::REGEX_GLOBALS {
        let pattern = if is_bytes {
            Value::bytes(pattern.to_vec())
        } else {
            Value::string(String::from_utf8_lossy(pattern))
        };
        let compiled = support::call(interp, compile.clone(), &[pattern])?;
        let value = if bound.is_empty() {
            compiled
        } else {
            interp.get_attr(&compiled, bound)?
        };
        regexes.push((name, value));
    }

    // _METHODS_EXPECTING_BODY = {'PATCH', 'POST', 'PUT'}
    let methods_expecting_body = support::call(
        interp,
        set_type,
        &[Value::list(vec![
            Value::string("PATCH"),
            Value::string("POST"),
            Value::string("PUT"),
        ])],
    )?;

    // try: import ssl / except ImportError: pass
    let ssl = crate::builtin_modules::bz2::support::try_except(interp, "ImportError", |i| {
        i.load_module("ssl")
    })?
    .ok();

    let mut all: Vec<Value> = ALL.iter().map(|name| Value::string(*name)).collect();
    {
        let mut m = module.borrow_mut();
        if ssl.is_some() {
            all.push(Value::string("HTTPSConnection"));
        } else {
            m.attrs.shift_remove("HTTPSConnection");
        }
        let error = m.get_attr_value("HTTPException");
        let mut bindings: Vec<(String, Value)> = vec![
            ("__doc__".to_string(), Value::string(docs::MODULE_DOC)),
            ("email".to_string(), email),
            ("errno".to_string(), errno),
            ("http".to_string(), http),
            ("io".to_string(), io),
            ("re".to_string(), re),
            ("socket".to_string(), socket),
            ("sys".to_string(), sys),
            ("collections".to_string(), collections),
            ("urlsplit".to_string(), urlsplit),
            ("__all__".to_string(), Value::list(all)),
            ("responses".to_string(), responses),
            (
                "_METHODS_EXPECTING_BODY".to_string(),
                methods_expecting_body,
            ),
        ];
        bindings.extend(status_members);
        bindings.extend(
            regexes
                .into_iter()
                .map(|(name, value)| (name.to_string(), value)),
        );
        if let Some(ssl) = ssl {
            bindings.push(("ssl".to_string(), ssl));
        }
        if let Some(error) = error {
            // for backwards compatibility
            bindings.push(("error".to_string(), error));
        }
        for (name, value) in bindings {
            m.insert_attr(name, value);
        }
        let mut order: Vec<&str> = ORDER_HEAD.to_vec();
        order.extend(status_names.iter().map(String::as_str));
        order.extend(ORDER_TAIL);
        crate::builtin_modules::_socket::reorder_namespace(&mut m.attrs, &order, true);
    }

    support::install(support::State {
        module: Rc::clone(module),
        http_message: Value::py_class(http_message),
        print,
        default_timeout,
    });
    Ok(())
}

pyrust_module! {
    constants {
        "HTTP_PORT" => Value::int(80),
        "HTTPS_PORT" => Value::int(443),
        "_UNKNOWN" => Value::string("UNKNOWN"),
        "_CS_IDLE" => Value::string("Idle"),
        "_CS_REQ_STARTED" => Value::string("Request-started"),
        "_CS_REQ_SENT" => Value::string("Request-sent"),
        "_MAXLINE" => Value::int(65536),
        "_MAXHEADERS" => Value::int(100),
    }

    fn _encode(args) -> Result<Value> {
        headers::encode(_interp, args)
    }

    fn _strip_ipv6_iface(args) -> Result<Value> {
        headers::strip_ipv6_iface(_interp, args)
    }

    fn _read_headers(args) -> Result<Value> {
        headers::read_headers(_interp, args)
    }

    fn _parse_header_lines(args) -> Result<Value> {
        headers::parse_header_lines(_interp, args)
    }

    fn parse_headers(args) -> Result<Value> {
        headers::parse_headers(_interp, args)
    }

    fn _create_https_context(args) -> Result<Value> {
        connection::create_https_context(_interp, args)
    }

    class HTTPMessage {
        constants {
            "__doc__" => support::doc(docs::HTTP_MESSAGE_DOC),
        }

        fn getallmatchingheaders(args) -> Result<Value> {
            headers::getallmatchingheaders(_interp, args)
        }
    }

    class HTTPResponse {
        constants {
            "__doc__" => support::doc(docs::HTTP_RESPONSE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            response::init(_interp, args)
        }

        fn _read_status(args) -> Result<Value> {
            response::read_status(_interp, args)
        }

        fn begin(args) -> Result<Value> {
            response::begin(_interp, args)
        }

        fn _check_close(args) -> Result<Value> {
            response::check_close(_interp, args)
        }

        fn _close_conn(args) -> Result<Value> {
            response::close_conn_method(_interp, args)
        }

        fn close(args) -> Result<Value> {
            response::close(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            response::flush(_interp, args)
        }

        fn readable(args) -> Result<Value> {
            response::readable(_interp, args)
        }

        fn isclosed(args) -> Result<Value> {
            response::isclosed(_interp, args)
        }

        fn read(args) -> Result<Value> {
            response::read(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            response::readinto(_interp, args)
        }

        fn _read_next_chunk_size(args) -> Result<Value> {
            response::read_next_chunk_size(_interp, args)
        }

        fn _read_and_discard_trailer(args) -> Result<Value> {
            response::read_and_discard_trailer(_interp, args)
        }

        fn _get_chunk_left(args) -> Result<Value> {
            response::get_chunk_left(_interp, args)
        }

        fn _read_chunked(args) -> Result<Value> {
            response::read_chunked(_interp, args)
        }

        fn _readinto_chunked(args) -> Result<Value> {
            response::readinto_chunked(_interp, args)
        }

        fn _safe_read(args) -> Result<Value> {
            response::safe_read(_interp, args)
        }

        fn _safe_readinto(args) -> Result<Value> {
            response::safe_readinto(_interp, args)
        }

        fn read1(args) -> Result<Value> {
            response::read1(_interp, args)
        }

        fn peek(args) -> Result<Value> {
            response::peek(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            response::readline(_interp, args)
        }

        fn _read1_chunked(args) -> Result<Value> {
            response::read1_chunked(_interp, args)
        }

        fn _peek_chunked(args) -> Result<Value> {
            response::peek_chunked(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            response::fileno(_interp, args)
        }

        fn getheader(args) -> Result<Value> {
            response::getheader(_interp, args)
        }

        fn getheaders(args) -> Result<Value> {
            response::getheaders(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            response::iter(_interp, args)
        }

        fn info(args) -> Result<Value> {
            response::info(_interp, args)
        }

        fn geturl(args) -> Result<Value> {
            response::geturl(_interp, args)
        }

        fn getcode(args) -> Result<Value> {
            response::getcode(_interp, args)
        }

        // The `io.IOBase` / `io.BufferedIOBase` defaults.

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            response::closed_getter(_interp, self_val.0)
        }

        fn __enter__(args) -> Result<Value> {
            response::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            response::exit(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            response::next(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            response::readlines(_interp, args)
        }

        fn readinto1(args) -> Result<Value> {
            response::readinto1(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            response::writelines(_interp, args)
        }

        fn writable(args) -> Result<Value> {
            response::always_false(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            response::always_false(_interp, args)
        }

        fn isatty(args) -> Result<Value> {
            response::isatty(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            response::tell(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            response::unsupported_op(_interp, args, "seek")
        }

        fn truncate(args) -> Result<Value> {
            response::unsupported_op(_interp, args, "truncate")
        }

        fn write(args) -> Result<Value> {
            response::unsupported_op(_interp, args, "write")
        }

        fn detach(args) -> Result<Value> {
            response::unsupported_op(_interp, args, "detach")
        }
    }

    class HTTPConnection {
        constants {
            "__doc__" => support::doc(docs::HTTP_CONNECTION_DOC),
            "_http_vsn" => Value::int(11),
            "_http_vsn_str" => Value::string("HTTP/1.1"),
            "default_port" => Value::int(80),
            "auto_open" => Value::int(1),
            "debuglevel" => Value::int(0),
        }

        #[staticmethod]
        fn _is_textIO(args) -> Result<Value> {
            connection::is_text_io(_interp, args)
        }

        #[staticmethod]
        fn _get_content_length(args) -> Result<Value> {
            connection::get_content_length(_interp, args)
        }

        fn __init__(args) -> Result<Value> {
            connection::init(_interp, args)
        }

        fn set_tunnel(args) -> Result<Value> {
            connection::set_tunnel(_interp, args)
        }

        fn _get_hostport(args) -> Result<Value> {
            connection::get_hostport(_interp, args)
        }

        fn set_debuglevel(args) -> Result<Value> {
            connection::set_debuglevel(_interp, args)
        }

        fn _wrap_ipv6(args) -> Result<Value> {
            connection::wrap_ipv6(_interp, args)
        }

        fn _tunnel(args) -> Result<Value> {
            connection::tunnel(_interp, args)
        }

        fn get_proxy_response_headers(args) -> Result<Value> {
            connection::get_proxy_response_headers(_interp, args)
        }

        fn connect(args) -> Result<Value> {
            connection::connect(_interp, args)
        }

        fn close(args) -> Result<Value> {
            connection::close(_interp, args)
        }

        fn send(args) -> Result<Value> {
            connection::send(_interp, args)
        }

        fn _output(args) -> Result<Value> {
            connection::output(_interp, args)
        }

        fn _read_readable(args) -> Result<Value> {
            connection::read_readable(_interp, args)
        }

        fn _send_output(args) -> Result<Value> {
            connection::send_output(_interp, args)
        }

        fn putrequest(args) -> Result<Value> {
            connection::putrequest(_interp, args)
        }

        fn _encode_request(args) -> Result<Value> {
            connection::encode_request(_interp, args)
        }

        fn _validate_method(args) -> Result<Value> {
            connection::validate_method(_interp, args)
        }

        fn _validate_path(args) -> Result<Value> {
            connection::validate_path(_interp, args)
        }

        fn _validate_host(args) -> Result<Value> {
            connection::validate_host(_interp, args)
        }

        fn putheader(args) -> Result<Value> {
            connection::putheader(_interp, args)
        }

        fn endheaders(args) -> Result<Value> {
            connection::endheaders(_interp, args)
        }

        fn request(args) -> Result<Value> {
            connection::request(_interp, args)
        }

        fn _send_request(args) -> Result<Value> {
            connection::send_request(_interp, args)
        }

        fn getresponse(args) -> Result<Value> {
            connection::getresponse(_interp, args)
        }
    }

    class HTTPSConnection("HTTPConnection") {
        constants {
            "__doc__" => support::doc(docs::HTTPS_CONNECTION_DOC),
            "default_port" => Value::int(443),
        }

        fn __init__(args) -> Result<Value> {
            connection::https_init(_interp, args)
        }

        fn connect(args) -> Result<Value> {
            connection::https_connect(_interp, args)
        }
    }

    class HTTPException("Exception") {
        constants {
            "__doc__" => support::doc(docs::HTTP_EXCEPTION_DOC),
        }
    }

    class NotConnected("HTTPException") {
        constants {
            "__doc__" => support::doc(docs::NOT_CONNECTED_DOC),
        }
    }

    class InvalidURL("HTTPException") {
        constants {
            "__doc__" => support::doc(docs::INVALID_URL_DOC),
        }
    }

    class UnknownProtocol("HTTPException") {
        constants {
            "__doc__" => support::doc(docs::UNKNOWN_PROTOCOL_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::unknown_protocol_init(_interp, args)
        }
    }

    class UnknownTransferEncoding("HTTPException") {
        constants {
            "__doc__" => support::doc(docs::UNKNOWN_TRANSFER_ENCODING_DOC),
        }
    }

    class UnimplementedFileMode("HTTPException") {
        constants {
            "__doc__" => support::doc(docs::UNIMPLEMENTED_FILE_MODE_DOC),
        }
    }

    class IncompleteRead("HTTPException") {
        constants {
            "__doc__" => support::doc(docs::INCOMPLETE_READ_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::incomplete_read_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            errors::incomplete_read_repr(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            errors::incomplete_read_str(_interp, args)
        }
    }

    class ImproperConnectionState("HTTPException") {
        constants {
            "__doc__" => support::doc(docs::IMPROPER_CONNECTION_STATE_DOC),
        }
    }

    class CannotSendRequest("ImproperConnectionState") {
        constants {
            "__doc__" => support::doc(docs::CANNOT_SEND_REQUEST_DOC),
        }
    }

    class CannotSendHeader("ImproperConnectionState") {
        constants {
            "__doc__" => support::doc(docs::CANNOT_SEND_HEADER_DOC),
        }
    }

    class ResponseNotReady("ImproperConnectionState") {
        constants {
            "__doc__" => support::doc(docs::RESPONSE_NOT_READY_DOC),
        }
    }

    class BadStatusLine("HTTPException") {
        constants {
            "__doc__" => support::doc(docs::BAD_STATUS_LINE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::bad_status_line_init(_interp, args)
        }
    }

    class LineTooLong("HTTPException") {
        constants {
            "__doc__" => support::doc(docs::LINE_TOO_LONG_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::line_too_long_init(_interp, args)
        }
    }

    class RemoteDisconnected("ConnectionResetError", "BadStatusLine") {
        constants {
            "__doc__" => support::doc(docs::REMOTE_DISCONNECTED_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::remote_disconnected_init(_interp, args)
        }
    }
}
