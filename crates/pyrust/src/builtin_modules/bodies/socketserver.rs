// `socketserver` module — 100% native Rust port of CPython 3.12.3's
// `Lib/socketserver.py` (issues #3223, #3595); no Python source is injected.
//
// The public surface is the source's: `BaseServer`, `TCPServer`,
// `UDPServer`, `ForkingMixIn` / `ForkingUDPServer` / `ForkingTCPServer` (when
// `os.fork` exists), `ThreadingMixIn` / `ThreadingUDPServer` /
// `ThreadingTCPServer`, the `Unix*` / `ThreadingUnix*` / `ForkingUnix*`
// servers (when `socket.AF_UNIX` exists), `BaseRequestHandler`,
// `StreamRequestHandler`, `DatagramRequestHandler`, the private `_Threads`,
// `_NoThreads` and `_SocketWriter` helpers, and the source's imports
// (`socket`, `selectors`, `os`, `sys`, `threading`, `BufferedIOBase`, `time`),
// in the source's namespace order.
//
// As in the source, the classes keep their state in the instance `__dict__`
// and the methods call each other through the instance, so subclasses
// (`http.server.HTTPServer`, `xmlrpc.server.SimpleXMLRPCServer`, user
// servers) that override any hook (`server_bind`, `get_request`,
// `verify_request`, `process_request`, `finish_request`, `handle_error`,
// `service_actions`, ...) behave as in CPython.  Blocking waits (`select()`,
// `Event.wait()`, `Thread.join()`) release the GIL.
//
// Layout of `bodies/socketserver/`: `methods` (the `def`s), `docs`
// (CPython's docstrings).
//
// Reference: <https://docs.python.org/3.12/library/socketserver.html>

#[path = "socketserver/docs.rs"]
pub(crate) mod docs;
#[path = "socketserver/iobase.rs"]
mod iobase;
#[path = "socketserver/methods.rs"]
mod methods;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::hasattr;
use crate::builtin_modules::macros::link_class_bases;
use crate::error::Result;
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

/// `__all__` before the platform-dependent additions.
const ALL: [&str; 9] = [
    "BaseServer",
    "TCPServer",
    "UDPServer",
    "ThreadingUDPServer",
    "ThreadingTCPServer",
    "BaseRequestHandler",
    "StreamRequestHandler",
    "DatagramRequestHandler",
    "ThreadingMixIn",
];
/// `__all__.extend(...)` when `hasattr(os, "fork")`.
const ALL_FORK: [&str; 3] = ["ForkingUDPServer", "ForkingTCPServer", "ForkingMixIn"];
/// `__all__.extend(...)` when `hasattr(socket, "AF_UNIX")`.
const ALL_UNIX: [&str; 4] = [
    "UnixStreamServer",
    "UnixDatagramServer",
    "ThreadingUnixStreamServer",
    "ThreadingUnixDatagramServer",
];
/// `__all__.extend(...)` when both exist.
const ALL_FORK_UNIX: [&str; 2] = ["ForkingUnixStreamServer", "ForkingUnixDatagramServer"];

/// Classes only defined when `os.fork` exists.
const FORK_CLASSES: [&str; 3] = ["ForkingMixIn", "ForkingUDPServer", "ForkingTCPServer"];
/// Classes only defined when `socket.AF_UNIX` exists.
const UNIX_CLASSES: [&str; 4] = [
    "UnixStreamServer",
    "UnixDatagramServer",
    "ThreadingUnixStreamServer",
    "ThreadingUnixDatagramServer",
];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 32] = [
    "__doc__",
    "__version__",
    "socket",
    "selectors",
    "os",
    "sys",
    "threading",
    "BufferedIOBase",
    "time",
    "__all__",
    "_ServerSelector",
    "BaseServer",
    "TCPServer",
    "UDPServer",
    "ForkingMixIn",
    "_Threads",
    "_NoThreads",
    "ThreadingMixIn",
    "ForkingUDPServer",
    "ForkingTCPServer",
    "ThreadingUDPServer",
    "ThreadingTCPServer",
    "UnixStreamServer",
    "UnixDatagramServer",
    "ThreadingUnixStreamServer",
    "ThreadingUnixDatagramServer",
    "ForkingUnixStreamServer",
    "ForkingUnixDatagramServer",
    "BaseRequestHandler",
    "StreamRequestHandler",
    "_SocketWriter",
    "DatagramRequestHandler",
];

/// The docstring of a native `socketserver` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// A class of the module, by name.
fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Option<Value> {
    module.borrow().get_attr_value(name)
}

/// Bind what `Lib/socketserver.py` gets from its imports and module-level
/// statements, finish the classes' attributes and put the namespace in
/// CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    methods::install(module);
    // import socket; import selectors; import os; import sys; import threading
    // from io import BufferedIOBase; from time import monotonic as time
    let socket = interp.load_module("socket")?;
    let selectors = interp.load_module("selectors")?;
    let os = interp.load_module("os")?;
    let sys = interp.load_module("sys")?;
    let threading = interp.load_module("threading")?;
    let io = interp.load_module("io")?;
    let buffered_io_base = interp.get_attr(&io, "BufferedIOBase")?;
    let time_mod = interp.load_module("time")?;
    let monotonic = interp.get_attr(&time_mod, "monotonic")?;
    // poll/select have the advantage of not requiring any extra file
    // descriptor, contrarily to epoll/kqueue.
    let selector_name = if hasattr(interp, &selectors, "PollSelector")? {
        "PollSelector"
    } else {
        "SelectSelector"
    };
    let server_selector = interp.get_attr(&selectors, selector_name)?;
    let has_fork = hasattr(interp, &os, "fork")?;
    let has_unix = hasattr(interp, &socket, "AF_UNIX")?;

    // The classes the platform does not define.
    {
        let mut m = module.borrow_mut();
        if !has_fork {
            for name in FORK_CLASSES {
                m.attrs.shift_remove(name);
            }
        }
        if !has_unix {
            for name in UNIX_CLASSES {
                m.attrs.shift_remove(name);
            }
        }
        // `ForkingUnix*` need both `os.fork` and `AF_UNIX`.
        if !(has_fork && has_unix) {
            for name in ALL_FORK_UNIX {
                m.attrs.shift_remove(name);
            }
        }
    }

    // `class _SocketWriter(BufferedIOBase)`.
    if let (Some(writer), ValueKind::PyClass(base)) =
        (class_of(module, "_SocketWriter"), buffered_io_base.kind())
        && let ValueKind::PyClass(writer) = writer.kind()
    {
        link_class_bases(writer, vec![Rc::clone(base)]);
    }

    // `address_family = socket.AF_INET` and friends.
    let af_inet = interp.get_attr(&socket, "AF_INET")?;
    let sock_stream = interp.get_attr(&socket, "SOCK_STREAM")?;
    let sock_dgram = interp.get_attr(&socket, "SOCK_DGRAM")?;
    let mut class_attrs: Vec<(&str, &str, Value)> = vec![
        ("TCPServer", "address_family", af_inet),
        ("TCPServer", "socket_type", sock_stream),
        ("UDPServer", "socket_type", sock_dgram),
    ];
    if has_unix {
        let af_unix = interp.get_attr(&socket, "AF_UNIX")?;
        class_attrs.push(("UnixStreamServer", "address_family", af_unix.clone()));
        class_attrs.push(("UnixDatagramServer", "address_family", af_unix));
    }
    for (class_name, attr_name, value) in class_attrs {
        if let Some(class) = class_of(module, class_name) {
            interp.assign_attr(class, attr_name, value)?;
        }
    }
    // `_threads = _NoThreads()`
    if let (Some(no_threads), Some(mixin)) = (
        class_of(module, "_NoThreads"),
        class_of(module, "ThreadingMixIn"),
    ) {
        let placeholder = interp.call_function_expanded(no_threads, &[])?;
        interp.assign_attr(mixin, "_threads", placeholder)?;
    }

    let mut all: Vec<&str> = ALL.to_vec();
    if has_fork {
        all.extend(ALL_FORK);
    }
    if has_unix {
        all.extend(ALL_UNIX);
        if has_fork {
            all.extend(ALL_FORK_UNIX);
        }
    }
    {
        let mut m = module.borrow_mut();
        for (name, value) in [
            ("__doc__", Value::string(docs::MODULE_DOC)),
            ("__version__", Value::string("0.4")),
            ("socket", socket),
            ("selectors", selectors),
            ("os", os),
            ("sys", sys),
            ("threading", threading),
            ("BufferedIOBase", buffered_io_base),
            ("time", monotonic),
            (
                "__all__",
                Value::list(all.iter().map(|name| Value::string(*name)).collect()),
            ),
            ("_ServerSelector", server_selector),
        ] {
            m.insert_attr(name.to_string(), value);
        }
        let attrs = &mut m.attrs;
        for name in MODULE_ORDER.iter().rev() {
            if let Some(value) = attrs.shift_remove(*name) {
                attrs.shift_insert(0, (*name).to_string(), value);
            }
        }
    }
    Ok(())
}

pyrust_module! {
    class BaseServer {
        constants {
            "__doc__" => Value::string(docs::BASE_SERVER_DOC),
            "timeout" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            methods::base_init(_interp, args)
        }

        fn server_activate(args) -> Result<Value> {
            methods::base_server_activate(_interp, args)
        }

        fn serve_forever(args) -> Result<Value> {
            methods::serve_forever(_interp, args)
        }

        fn shutdown(args) -> Result<Value> {
            methods::shutdown(_interp, args)
        }

        fn service_actions(args) -> Result<Value> {
            methods::base_service_actions(_interp, args)
        }

        fn handle_request(args) -> Result<Value> {
            methods::handle_request(_interp, args)
        }

        fn _handle_request_noblock(args) -> Result<Value> {
            methods::handle_request_noblock(_interp, args)
        }

        fn handle_timeout(args) -> Result<Value> {
            methods::base_handle_timeout(_interp, args)
        }

        fn verify_request(args) -> Result<Value> {
            methods::verify_request(_interp, args)
        }

        fn process_request(args) -> Result<Value> {
            methods::base_process_request(_interp, args)
        }

        fn server_close(args) -> Result<Value> {
            methods::base_server_close(_interp, args)
        }

        fn finish_request(args) -> Result<Value> {
            methods::finish_request(_interp, args)
        }

        fn shutdown_request(args) -> Result<Value> {
            methods::base_shutdown_request(_interp, args)
        }

        fn close_request(args) -> Result<Value> {
            methods::base_close_request(_interp, args)
        }

        fn handle_error(args) -> Result<Value> {
            methods::handle_error(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            methods::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            methods::exit(_interp, args)
        }
    }

    class TCPServer("BaseServer") {
        constants {
            "__doc__" => Value::string(docs::TCP_SERVER_DOC),
            "request_queue_size" => Value::int(5),
            "allow_reuse_address" => Value::bool_(false),
            "allow_reuse_port" => Value::bool_(false),
        }

        fn __init__(args) -> Result<Value> {
            methods::tcp_init(_interp, args)
        }

        fn server_bind(args) -> Result<Value> {
            methods::server_bind(_interp, args)
        }

        fn server_activate(args) -> Result<Value> {
            methods::tcp_server_activate(_interp, args)
        }

        fn server_close(args) -> Result<Value> {
            methods::tcp_server_close(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            methods::fileno(_interp, args)
        }

        fn get_request(args) -> Result<Value> {
            methods::tcp_get_request(_interp, args)
        }

        fn shutdown_request(args) -> Result<Value> {
            methods::tcp_shutdown_request(_interp, args)
        }

        fn close_request(args) -> Result<Value> {
            methods::tcp_close_request(_interp, args)
        }
    }

    class UDPServer("TCPServer") {
        constants {
            "__doc__" => Value::string(docs::UDP_SERVER_DOC),
            "allow_reuse_address" => Value::bool_(false),
            "allow_reuse_port" => Value::bool_(false),
            "max_packet_size" => Value::int(8192),
        }

        fn get_request(args) -> Result<Value> {
            methods::udp_get_request(_interp, args)
        }

        fn server_activate(args) -> Result<Value> {
            methods::udp_server_activate(_interp, args)
        }

        fn shutdown_request(args) -> Result<Value> {
            methods::udp_shutdown_request(_interp, args)
        }

        fn close_request(args) -> Result<Value> {
            methods::udp_close_request(_interp, args)
        }
    }

    class ForkingMixIn {
        constants {
            "__doc__" => Value::string(docs::FORKING_MIXIN_DOC),
            "timeout" => Value::int(300),
            "active_children" => Value::none(),
            "max_children" => Value::int(40),
            "block_on_close" => Value::bool_(true),
        }

        fn collect_children(args) -> Result<Value> {
            methods::collect_children(_interp, args)
        }

        fn handle_timeout(args) -> Result<Value> {
            methods::fork_handle_timeout(_interp, args)
        }

        fn service_actions(args) -> Result<Value> {
            methods::fork_service_actions(_interp, args)
        }

        fn process_request(args) -> Result<Value> {
            methods::fork_process_request(_interp, args)
        }

        fn server_close(args) -> Result<Value> {
            methods::fork_server_close(_interp, args)
        }
    }

    class _Threads("list") {
        constants {
            "__doc__" => Value::string(docs::THREADS_DOC),
        }

        fn append(args) -> Result<Value> {
            methods::threads_append(_interp, args)
        }

        fn pop_all(args) -> Result<Value> {
            methods::threads_pop_all(_interp, args)
        }

        fn join(args) -> Result<Value> {
            methods::threads_join(_interp, args)
        }

        fn reap(args) -> Result<Value> {
            methods::threads_reap(_interp, args)
        }
    }

    class _NoThreads {
        constants {
            "__doc__" => Value::string(docs::NO_THREADS_DOC),
        }

        fn append(args) -> Result<Value> {
            methods::no_threads_append(_interp, args)
        }

        fn join(args) -> Result<Value> {
            methods::no_threads_join(_interp, args)
        }
    }

    class ThreadingMixIn {
        constants {
            "__doc__" => Value::string(docs::THREADING_MIXIN_DOC),
            "daemon_threads" => Value::bool_(false),
            "block_on_close" => Value::bool_(true),
        }

        fn process_request_thread(args) -> Result<Value> {
            methods::process_request_thread(_interp, args)
        }

        fn process_request(args) -> Result<Value> {
            methods::threading_process_request(_interp, args)
        }

        fn server_close(args) -> Result<Value> {
            methods::threading_server_close(_interp, args)
        }
    }

    class ForkingUDPServer("ForkingMixIn", "UDPServer") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class ForkingTCPServer("ForkingMixIn", "TCPServer") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class ThreadingUDPServer("ThreadingMixIn", "UDPServer") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class ThreadingTCPServer("ThreadingMixIn", "TCPServer") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class UnixStreamServer("TCPServer") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class UnixDatagramServer("UDPServer") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class ThreadingUnixStreamServer("ThreadingMixIn", "UnixStreamServer") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class ThreadingUnixDatagramServer("ThreadingMixIn", "UnixDatagramServer") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class ForkingUnixStreamServer("ForkingMixIn", "UnixStreamServer") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class ForkingUnixDatagramServer("ForkingMixIn", "UnixDatagramServer") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class BaseRequestHandler {
        constants {
            "__doc__" => Value::string(docs::BASE_REQUEST_HANDLER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            methods::handler_init(_interp, args)
        }

        fn setup(args) -> Result<Value> {
            methods::handler_setup(_interp, args)
        }

        fn handle(args) -> Result<Value> {
            methods::handler_handle(_interp, args)
        }

        fn finish(args) -> Result<Value> {
            methods::handler_finish(_interp, args)
        }
    }

    class StreamRequestHandler("BaseRequestHandler") {
        constants {
            "__doc__" => Value::string(docs::STREAM_REQUEST_HANDLER_DOC),
            "rbufsize" => Value::int(-1),
            "wbufsize" => Value::int(0),
            "timeout" => Value::none(),
            "disable_nagle_algorithm" => Value::bool_(false),
        }

        fn setup(args) -> Result<Value> {
            methods::stream_setup(_interp, args)
        }

        fn finish(args) -> Result<Value> {
            methods::stream_finish(_interp, args)
        }
    }

    class _SocketWriter {
        constants {
            "__doc__" => Value::string(docs::SOCKET_WRITER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            methods::writer_init(_interp, args)
        }

        fn writable(args) -> Result<Value> {
            methods::writer_writable(_interp, args)
        }

        fn write(args) -> Result<Value> {
            methods::writer_write(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            methods::writer_fileno(_interp, args)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            iobase::closed_getter(_interp, self_val.0)
        }

        fn close(args) -> Result<Value> {
            iobase::close(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            iobase::flush(_interp, args)
        }

        fn readable(args) -> Result<Value> {
            iobase::always_false(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            iobase::always_false(_interp, args)
        }

        fn isatty(args) -> Result<Value> {
            iobase::always_false(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            iobase::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            iobase::exit(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            iobase::writelines(_interp, args)
        }

        fn read(args) -> Result<Value> {
            iobase::unsupported_op(_interp, args, "read")
        }

        fn read1(args) -> Result<Value> {
            iobase::unsupported_op(_interp, args, "read1")
        }

        fn readinto(args) -> Result<Value> {
            iobase::unsupported_op(_interp, args, "readinto")
        }

        fn readinto1(args) -> Result<Value> {
            iobase::unsupported_op(_interp, args, "readinto1")
        }

        fn detach(args) -> Result<Value> {
            iobase::unsupported_op(_interp, args, "detach")
        }

        fn seek(args) -> Result<Value> {
            iobase::unsupported_op(_interp, args, "seek")
        }

        fn tell(args) -> Result<Value> {
            iobase::unsupported_op(_interp, args, "seek")
        }

        fn truncate(args) -> Result<Value> {
            iobase::unsupported_op(_interp, args, "truncate")
        }
    }

    class DatagramRequestHandler("BaseRequestHandler") {
        constants {
            "__doc__" => Value::string(docs::DATAGRAM_REQUEST_HANDLER_DOC),
        }

        fn setup(args) -> Result<Value> {
            methods::datagram_setup(_interp, args)
        }

        fn finish(args) -> Result<Value> {
            methods::datagram_finish(_interp, args)
        }
    }
}
