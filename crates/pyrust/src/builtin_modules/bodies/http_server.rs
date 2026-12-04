// `http.server` module — 100% native Rust port of CPython 3.12.3's
// `Lib/http/server.py` (issues #3207, #3626); no Python source is injected.
//
// The public surface is the source's: `HTTPServer` (a
// `socketserver.TCPServer`), `ThreadingHTTPServer`
// (`socketserver.ThreadingMixIn` + `HTTPServer`), `BaseHTTPRequestHandler`
// (a `socketserver.StreamRequestHandler`), `SimpleHTTPRequestHandler`,
// `CGIHTTPRequestHandler`, `DEFAULT_ERROR_MESSAGE` /
// `DEFAULT_ERROR_CONTENT_TYPE`, the CGI helpers (`_url_collapse_path`,
// `nobody`, `nobody_uid`, `executable`), `_get_best_family` and `test`,
// plus the source's imports (`copy`, `datetime`, `email`, `html`, `http`,
// `io`, `itertools`, `mimetypes`, `os`, `posixpath`, `select`, `shutil`,
// `socket`, `socketserver`, `sys`, `time`, `urllib`, `HTTPStatus`), in the
// source's namespace order.
//
// As in the source, the classes keep their state in the instance `__dict__`
// and the methods call each other through the instance and read the module
// globals at call time, so subclasses (`xmlrpc.server`, `wsgiref`, user
// handlers overriding `do_GET`, `log_message`, `send_header`,
// `translate_path`, `protocol_version`, ...) and patched globals behave as in
// CPython.  Request headers are parsed by `http.client.parse_headers`.
//
// Layout of `bodies/http_server/`: `handler` (`BaseHTTPRequestHandler`),
// `simple` (`SimpleHTTPRequestHandler`), `cgi` (`CGIHTTPRequestHandler` and
// the CGI helpers), `server` (`HTTPServer.server_bind`, `_get_best_family`,
// `test`), `support` (module state and Python operations) and `docs`
// (CPython's docstrings).
//
// Reference: <https://docs.python.org/3.12/library/http.server.html>

#[path = "http_server/cgi.rs"]
mod cgi;
#[path = "http_server/docs.rs"]
mod docs;
#[path = "http_server/handler.rs"]
mod handler;
#[path = "http_server/server.rs"]
mod server;
#[path = "http_server/simple.rs"]
mod simple;
#[path = "http_server/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyDict, PyModule, Value, ValueKind};

/// `__all__`.
const ALL: [&str; 5] = [
    "HTTPServer",
    "ThreadingHTTPServer",
    "BaseHTTPRequestHandler",
    "SimpleHTTPRequestHandler",
    "CGIHTTPRequestHandler",
];

/// Module attributes after the leading dunders, in CPython's order.
const MODULE_ORDER: [&str; 33] = [
    "__version__",
    "__all__",
    "copy",
    "datetime",
    "email",
    "html",
    "http",
    "io",
    "itertools",
    "mimetypes",
    "os",
    "posixpath",
    "select",
    "shutil",
    "socket",
    "socketserver",
    "sys",
    "time",
    "urllib",
    "HTTPStatus",
    "DEFAULT_ERROR_MESSAGE",
    "DEFAULT_ERROR_CONTENT_TYPE",
    "HTTPServer",
    "ThreadingHTTPServer",
    "BaseHTTPRequestHandler",
    "SimpleHTTPRequestHandler",
    "_url_collapse_path",
    "nobody",
    "nobody_uid",
    "executable",
    "CGIHTTPRequestHandler",
    "_get_best_family",
    "test",
];

/// `HTTPServer`'s attributes, in CPython's order.
const HTTP_SERVER_ORDER: [&str; 4] = [
    "__module__",
    "allow_reuse_address",
    "server_bind",
    "__doc__",
];

/// `ThreadingHTTPServer`'s attributes, in CPython's order.
const THREADING_SERVER_ORDER: [&str; 3] = ["__module__", "daemon_threads", "__doc__"];

/// `BaseHTTPRequestHandler`'s attributes, in CPython's order.
const BASE_HANDLER_ORDER: [&str; 30] = [
    "__module__",
    "__doc__",
    "sys_version",
    "server_version",
    "error_message_format",
    "error_content_type",
    "default_request_version",
    "parse_request",
    "handle_expect_100",
    "handle_one_request",
    "handle",
    "send_error",
    "send_response",
    "send_response_only",
    "send_header",
    "end_headers",
    "flush_headers",
    "log_request",
    "log_error",
    "_control_char_table",
    "log_message",
    "version_string",
    "date_time_string",
    "log_date_time_string",
    "weekdayname",
    "monthname",
    "address_string",
    "protocol_version",
    "MessageClass",
    "responses",
];

/// `SimpleHTTPRequestHandler`'s attributes, in CPython's order.
const SIMPLE_HANDLER_ORDER: [&str; 14] = [
    "__module__",
    "__doc__",
    "server_version",
    "index_pages",
    "extensions_map",
    "_encodings_map_default",
    "__init__",
    "do_GET",
    "do_HEAD",
    "send_head",
    "list_directory",
    "translate_path",
    "copyfile",
    "guess_type",
];

/// `CGIHTTPRequestHandler`'s attributes, in CPython's order.
const CGI_HANDLER_ORDER: [&str; 11] = [
    "__module__",
    "__doc__",
    "have_fork",
    "rbufsize",
    "do_POST",
    "send_head",
    "is_cgi",
    "cgi_directories",
    "is_executable",
    "is_python",
    "run_cgi",
];

/// `DEFAULT_ERROR_MESSAGE`.
const DEFAULT_ERROR_MESSAGE: &str = r#"<!DOCTYPE HTML>
<html lang="en">
    <head>
        <meta charset="utf-8">
        <title>Error response</title>
    </head>
    <body>
        <h1>Error response</h1>
        <p>Error code: %(code)d</p>
        <p>Message: %(message)s.</p>
        <p>Error code explanation: %(code)s - %(explain)s.</p>
    </body>
</html>
"#;

/// `DEFAULT_ERROR_CONTENT_TYPE`.
const DEFAULT_ERROR_CONTENT_TYPE: &str = "text/html;charset=utf-8";

/// `SimpleHTTPRequestHandler.extensions_map = _encodings_map_default`.
const ENCODINGS_MAP_DEFAULT: [(&str, &str); 4] = [
    (".gz", "application/gzip"),
    (".Z", "application/octet-stream"),
    (".bz2", "application/x-bzip2"),
    (".xz", "application/x-xz"),
];

/// The docstring of a native `http.server` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// The `if __name__ == '__main__':` block of `Lib/http/server.py`
/// (`python -m http.server`), run by the private `_pyrust_cli` module.
pub(crate) fn run_main(interp: &mut Interpreter) -> Result<Value> {
    // The module state (`post_load_init`) is set up by importing it.
    interp.load_module("http.server")?;
    server::main(interp)
}

/// A class of the module, by name.
fn class_rc(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Rc<RefCell<PyClass>>> {
    match module
        .borrow()
        .get_attr_value(name)
        .as_ref()
        .map(Value::kind)
    {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "http.server: missing class {name}"
        ))),
    }
}

/// The class object behind a class value.
fn class_of_value(value: &Value, what: &str) -> Result<Rc<RefCell<PyClass>>> {
    match value.kind() {
        ValueKind::PyClass(class) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "http.server: {what} is not a class"
        ))),
    }
}

/// Set class attributes, then put the class namespace in CPython's order.
fn finish_class(class: &Rc<RefCell<PyClass>>, attrs: Vec<(&str, Value)>, order: &[&str]) {
    let mut class = class.borrow_mut();
    for (name, value) in attrs {
        class.attrs.insert(name.to_string(), value);
    }
    crate::builtin_modules::_socket::reorder_namespace(&mut class.attrs, order, false);
    class.bump_mutation_version();
}

/// `str.maketrans({c: fr'\x{c:02x}' for c in itertools.chain(range(0x20),
/// range(0x7f, 0xa0))})` with `[ord('\\')] = r'\\'`.
fn control_char_table(interp: &mut Interpreter) -> Result<Value> {
    let table = Value::dict(PyDict::default());
    for c in (0x00..0x20).chain(0x7f..0xa0) {
        interp.dict_set_value(&table, Value::int(c), Value::string(format!("\\x{c:02x}")))?;
    }
    interp.dict_set_value(&table, Value::int(0x5c), Value::string("\\\\"))?;
    Ok(table)
}

/// Bind what `Lib/http/server.py` gets from its imports and module-level
/// statements, finish the classes and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // import copy, datetime, email.utils, html, http.client, io, itertools,
    // mimetypes, os, posixpath, select, shutil, socket, socketserver, sys,
    // time, urllib.parse; from http import HTTPStatus
    let copy = interp.load_module("copy")?;
    let datetime = interp.load_module("datetime")?;
    interp.load_module("email.utils")?;
    let email = interp.load_module("email")?;
    let html = interp.load_module("html")?;
    let http_client = interp.load_module("http.client")?;
    let http = interp.load_module("http")?;
    let io = interp.load_module("io")?;
    let itertools = interp.load_module("itertools")?;
    let mimetypes = interp.load_module("mimetypes")?;
    let os = interp.load_module("os")?;
    let posixpath = interp.load_module("posixpath")?;
    let select = interp.load_module("select")?;
    let shutil = interp.load_module("shutil")?;
    let socket = interp.load_module("socket")?;
    let socketserver = interp.load_module("socketserver")?;
    let sys = interp.load_module("sys")?;
    let time = interp.load_module("time")?;
    interp.load_module("urllib.parse")?;
    let urllib = interp.load_module("urllib")?;
    let http_status = interp.get_attr(&http, "HTTPStatus")?;

    // class HTTPServer(socketserver.TCPServer)
    let tcp_server = interp.get_attr(&socketserver, "TCPServer")?;
    let http_server = class_rc(module, "HTTPServer")?;
    link_class_bases(
        &http_server,
        vec![class_of_value(&tcp_server, "socketserver.TCPServer")?],
    );
    finish_class(&http_server, Vec::new(), &HTTP_SERVER_ORDER);
    // class ThreadingHTTPServer(socketserver.ThreadingMixIn, HTTPServer)
    let threading_mixin = interp.get_attr(&socketserver, "ThreadingMixIn")?;
    let threading_server = class_rc(module, "ThreadingHTTPServer")?;
    link_class_bases(
        &threading_server,
        vec![
            class_of_value(&threading_mixin, "socketserver.ThreadingMixIn")?,
            Rc::clone(&http_server),
        ],
    );
    finish_class(&threading_server, Vec::new(), &THREADING_SERVER_ORDER);
    // class DualStackServer(ThreadingHTTPServer): defined inside the
    // `__main__` block, so it is not a module attribute.
    let dual_stack = class_rc(module, "DualStackServer")?;
    link_class_bases(&dual_stack, vec![Rc::clone(&threading_server)]);
    finish_class(
        &dual_stack,
        Vec::new(),
        &["__module__", "server_bind", "finish_request"],
    );
    module.borrow_mut().attrs.shift_remove("DualStackServer");

    // class BaseHTTPRequestHandler(socketserver.StreamRequestHandler)
    let stream_handler = interp.get_attr(&socketserver, "StreamRequestHandler")?;
    let base_handler = class_rc(module, "BaseHTTPRequestHandler")?;
    link_class_bases(
        &base_handler,
        vec![class_of_value(
            &stream_handler,
            "socketserver.StreamRequestHandler",
        )?],
    );
    // sys_version = "Python/" + sys.version.split()[0]
    let version = interp.get_attr(&sys, "version")?;
    let words = support::method(interp, &version, "split", &[])?;
    let first = support::getitem(interp, &words, Value::int(0))?;
    let sys_version = support::add(interp, &Value::string("Python/"), &first)?;
    // responses = {v: (v.phrase, v.description)
    //              for v in HTTPStatus.__members__.values()}
    let members = interp.get_attr(&http_status, "__members__")?;
    let values = support::method(interp, &members, "values", &[])?;
    let responses = Value::dict(PyDict::default());
    for member in interp.collect_iterable(&values)? {
        let phrase = interp.get_attr(&member, "phrase")?;
        let description = interp.get_attr(&member, "description")?;
        interp.dict_set_value(&responses, member, Value::tuple(vec![phrase, description]))?;
    }
    let message_class = interp.get_attr(&http_client, "HTTPMessage")?;
    let control_chars = control_char_table(interp)?;
    finish_class(
        &base_handler,
        vec![
            ("sys_version", sys_version),
            ("_control_char_table", control_chars),
            ("MessageClass", message_class),
            ("responses", responses),
        ],
        &BASE_HANDLER_ORDER,
    );

    // extensions_map = _encodings_map_default = {...}
    let encodings_map = Value::dict(PyDict::default());
    for (ext, mime) in ENCODINGS_MAP_DEFAULT {
        interp.dict_set_value(&encodings_map, Value::string(ext), Value::string(mime))?;
    }
    let simple_handler = class_rc(module, "SimpleHTTPRequestHandler")?;
    finish_class(
        &simple_handler,
        vec![
            ("extensions_map", encodings_map.clone()),
            ("_encodings_map_default", encodings_map),
        ],
        &SIMPLE_HANDLER_ORDER,
    );

    // have_fork = hasattr(os, 'fork')
    let have_fork = support::hasattr(interp, &os, "fork")?;
    let cgi_handler = class_rc(module, "CGIHTTPRequestHandler")?;
    finish_class(
        &cgi_handler,
        vec![("have_fork", Value::bool_(have_fork))],
        &CGI_HANDLER_ORDER,
    );

    {
        let mut m = module.borrow_mut();
        for (name, value) in [
            ("__doc__", Value::string(docs::MODULE_DOC)),
            (
                "__all__",
                Value::list(ALL.iter().map(|name| Value::string(*name)).collect()),
            ),
            ("copy", copy),
            ("datetime", datetime),
            ("email", email),
            ("html", html),
            ("http", http),
            ("io", io),
            ("itertools", itertools),
            ("mimetypes", mimetypes),
            ("os", os),
            ("posixpath", posixpath),
            ("select", select),
            ("shutil", shutil),
            ("socket", socket),
            ("socketserver", socketserver),
            ("sys", sys),
            ("time", time),
            ("urllib", urllib),
            ("HTTPStatus", http_status),
        ] {
            m.insert_attr(name.to_string(), value);
        }
        crate::builtin_modules::_socket::reorder_namespace(&mut m.attrs, &MODULE_ORDER, true);
    }

    support::install(support::State {
        module: Rc::clone(module),
        dual_stack_server: Value::py_class(dual_stack),
        test_defaults: (
            Value::py_class(Rc::clone(&base_handler)),
            Value::py_class(Rc::clone(&threading_server)),
        ),
    });
    Ok(())
}

pyrust_module! {
    constants {
        "__version__" => Value::string("0.6"),
        "DEFAULT_ERROR_MESSAGE" => Value::string(DEFAULT_ERROR_MESSAGE),
        "DEFAULT_ERROR_CONTENT_TYPE" => Value::string(DEFAULT_ERROR_CONTENT_TYPE),
        "nobody" => Value::none(),
    }

    fn _url_collapse_path(args) -> Result<Value> {
        cgi::url_collapse_path(_interp, args)
    }

    fn nobody_uid(args) -> Result<Value> {
        cgi::nobody_uid(_interp, args)
    }

    fn executable(args) -> Result<Value> {
        cgi::executable(_interp, args)
    }

    fn _get_best_family(args) -> Result<Value> {
        server::get_best_family(_interp, args)
    }

    fn test(args) -> Result<Value> {
        server::test(_interp, args)
    }

    /// `class DualStackServer(ThreadingHTTPServer)` of that block: bound by
    /// `post_load_init` and kept out of the module namespace.
    class DualStackServer {
        fn server_bind(args) -> Result<Value> {
            server::dual_stack_server_bind(_interp, args)
        }

        fn finish_request(args) -> Result<Value> {
            server::dual_stack_finish_request(_interp, args)
        }
    }

    class HTTPServer {
        constants {
            "allow_reuse_address" => Value::int(1),
            "__doc__" => Value::none(),
        }

        fn server_bind(args) -> Result<Value> {
            server::server_bind(_interp, args)
        }
    }

    class ThreadingHTTPServer {
        constants {
            "daemon_threads" => Value::bool_(true),
            "__doc__" => Value::none(),
        }
    }

    class BaseHTTPRequestHandler {
        constants {
            "__doc__" => Value::string(docs::BASE_HANDLER_DOC),
            "server_version" => Value::string("BaseHTTP/0.6"),
            "error_message_format" => Value::string(DEFAULT_ERROR_MESSAGE),
            "error_content_type" => Value::string(DEFAULT_ERROR_CONTENT_TYPE),
            "default_request_version" => Value::string("HTTP/0.9"),
            "weekdayname" => Value::list(
                ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
                    .into_iter()
                    .map(Value::string)
                    .collect(),
            ),
            "monthname" => Value::list(
                std::iter::once(Value::none())
                    .chain(
                        [
                            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep",
                            "Oct", "Nov", "Dec",
                        ]
                        .into_iter()
                        .map(Value::string),
                    )
                    .collect(),
            ),
            "protocol_version" => Value::string("HTTP/1.0"),
        }

        fn parse_request(args) -> Result<Value> {
            handler::parse_request(_interp, args)
        }

        fn handle_expect_100(args) -> Result<Value> {
            handler::handle_expect_100(_interp, args)
        }

        fn handle_one_request(args) -> Result<Value> {
            handler::handle_one_request(_interp, args)
        }

        fn handle(args) -> Result<Value> {
            handler::handle(_interp, args)
        }

        fn send_error(args) -> Result<Value> {
            handler::send_error(_interp, args)
        }

        fn send_response(args) -> Result<Value> {
            handler::send_response(_interp, args)
        }

        fn send_response_only(args) -> Result<Value> {
            handler::send_response_only(_interp, args)
        }

        fn send_header(args) -> Result<Value> {
            handler::send_header(_interp, args)
        }

        fn end_headers(args) -> Result<Value> {
            handler::end_headers(_interp, args)
        }

        fn flush_headers(args) -> Result<Value> {
            handler::flush_headers(_interp, args)
        }

        fn log_request(args) -> Result<Value> {
            handler::log_request(_interp, args)
        }

        fn log_error(args) -> Result<Value> {
            handler::log_error(_interp, args)
        }

        fn log_message(args) -> Result<Value> {
            handler::log_message(_interp, args)
        }

        fn version_string(args) -> Result<Value> {
            handler::version_string(_interp, args)
        }

        fn date_time_string(args) -> Result<Value> {
            handler::date_time_string(_interp, args)
        }

        fn log_date_time_string(args) -> Result<Value> {
            handler::log_date_time_string(_interp, args)
        }

        fn address_string(args) -> Result<Value> {
            handler::address_string(_interp, args)
        }
    }

    class SimpleHTTPRequestHandler("BaseHTTPRequestHandler") {
        constants {
            "__doc__" => Value::string(docs::SIMPLE_HANDLER_DOC),
            "server_version" => Value::string("SimpleHTTP/0.6"),
            "index_pages" => Value::tuple(vec![
                Value::string("index.html"),
                Value::string("index.htm"),
            ]),
        }

        fn __init__(args) -> Result<Value> {
            simple::init(_interp, args)
        }

        fn do_GET(args) -> Result<Value> {
            simple::do_get(_interp, args)
        }

        fn do_HEAD(args) -> Result<Value> {
            simple::do_head(_interp, args)
        }

        fn send_head(args) -> Result<Value> {
            simple::send_head(_interp, args)
        }

        fn list_directory(args) -> Result<Value> {
            simple::list_directory(_interp, args)
        }

        fn translate_path(args) -> Result<Value> {
            simple::translate_path(_interp, args)
        }

        fn copyfile(args) -> Result<Value> {
            simple::copyfile(_interp, args)
        }

        fn guess_type(args) -> Result<Value> {
            simple::guess_type(_interp, args)
        }
    }

    class CGIHTTPRequestHandler("SimpleHTTPRequestHandler") {
        constants {
            "__doc__" => Value::string(docs::CGI_HANDLER_DOC),
            "rbufsize" => Value::int(0),
            "cgi_directories" => Value::list(vec![
                Value::string("/cgi-bin"),
                Value::string("/htbin"),
            ]),
        }

        fn do_POST(args) -> Result<Value> {
            cgi::do_post(_interp, args)
        }

        fn send_head(args) -> Result<Value> {
            cgi::send_head(_interp, args)
        }

        fn is_cgi(args) -> Result<Value> {
            cgi::is_cgi(_interp, args)
        }

        fn is_executable(args) -> Result<Value> {
            cgi::is_executable(_interp, args)
        }

        fn is_python(args) -> Result<Value> {
            cgi::is_python(_interp, args)
        }

        fn run_cgi(args) -> Result<Value> {
            cgi::run_cgi(_interp, args)
        }
    }
}
