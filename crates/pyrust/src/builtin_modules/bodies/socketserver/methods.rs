//! The `def`s of `Lib/socketserver.py`.
//!
//! As in the source, the server and handler state lives in the instance
//! `__dict__` (`server_address`, `RequestHandlerClass`, `socket`,
//! `_BaseServer__is_shut_down`, `_BaseServer__shutdown_request`,
//! `active_children`, `request`, `rfile`, `wfile`, ...), the methods call each
//! other through the instance (`self.get_request()`, `self.process_request()`,
//! `self.shutdown_request()`) and the module globals (`socket`, `selectors`,
//! `os`, `sys`, `threading`, `time`, `_ServerSelector`, `_Threads`,
//! `_SocketWriter`, ...) are read at call time, so subclasses such as
//! `http.server.HTTPServer` that override any hook, and patched globals,
//! behave as in CPython.  Blocking waits end in `selector.select()` /
//! `Event.wait()` / `Thread.join()`, which release the GIL.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::{
    call, call_kw, compare, hasattr, method, truthy, try_except,
};
use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_kwonly, sig_star};
use crate::builtin_modules::threading::support::{try_catch, with_cm};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{PyModule, Value};

pyrust_core::gil_local! {
    static MODULE: RefCell<Option<Rc<RefCell<PyModule>>>> = const { RefCell::new(None) };
}

/// Remember the module whose globals the methods read.
pub(super) fn install(module: &Rc<RefCell<PyModule>>) {
    MODULE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(module)));
}

/// A global of the `socketserver` module, read when the source reads it.
fn global(name: &str) -> Result<Value> {
    let module = MODULE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("socketserver: module is not initialised".into()))?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

fn int(n: i64) -> Value {
    Value::int(n)
}

fn attr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<Value> {
    interp.get_attr(target, name)
}

fn set_attr(interp: &mut Interpreter, target: &Value, name: &str, value: Value) -> Result<()> {
    interp.assign_attr(target.clone(), name, value)
}

fn binary(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

fn builtin(name: &'static str) -> Value {
    Value::builtin_function(name)
}

/// `time()` (the `time.monotonic` global).
fn now(interp: &mut Interpreter) -> Result<Value> {
    let clock = global("time")?;
    call(interp, clock, &[])
}

/// `selectors.EVENT_READ`.
fn event_read(interp: &mut Interpreter) -> Result<Value> {
    let selectors = global("selectors")?;
    attr(interp, &selectors, "EVENT_READ")
}

/// `with mgr: body`, then the body's value (`None` when `__exit__`
/// suppressed an exception, which falls off the end of the `def`).
fn with_block(
    interp: &mut Interpreter,
    mgr: &Value,
    body: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<Value> {
    Ok(with_cm(interp, mgr, body)?.unwrap_or_else(Value::none))
}

/// `a, b = value`.
fn unpack_pair(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value)> {
    let items = match try_except(interp, "TypeError", |interp| interp.collect_iterable(value))? {
        Ok(items) => items,
        Err(_) => {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "cannot unpack non-iterable {} object",
                    value_type_name_str(value)
                ),
            ));
        }
    };
    match <[Value; 2]>::try_from(items) {
        Ok([first, second]) => Ok((first, second)),
        Err(items) if items.len() > 2 => Err(PyError::named(
            "ValueError",
            "too many values to unpack (expected 2)".to_string(),
        )),
        Err(items) => Err(PyError::named(
            "ValueError",
            format!(
                "not enough values to unpack (expected 2, got {})",
                items.len()
            ),
        )),
    }
}

// ---------------------------------------------------------------------------
// BaseServer
// ---------------------------------------------------------------------------

const BASE_INIT: Sig = sig(
    "BaseServer.__init__",
    &["self", "server_address", "RequestHandlerClass"],
    0,
);
const SERVER_ACTIVATE: Sig = sig("BaseServer.server_activate", &["self"], 0);
const SERVE_FOREVER: Sig = sig("BaseServer.serve_forever", &["self", "poll_interval"], 1);
const SHUTDOWN: Sig = sig("BaseServer.shutdown", &["self"], 0);
const SERVICE_ACTIONS: Sig = sig("BaseServer.service_actions", &["self"], 0);
const HANDLE_REQUEST: Sig = sig("BaseServer.handle_request", &["self"], 0);
const HANDLE_REQUEST_NOBLOCK: Sig = sig("BaseServer._handle_request_noblock", &["self"], 0);
const HANDLE_TIMEOUT: Sig = sig("BaseServer.handle_timeout", &["self"], 0);
const VERIFY_REQUEST: Sig = sig(
    "BaseServer.verify_request",
    &["self", "request", "client_address"],
    0,
);
const PROCESS_REQUEST: Sig = sig(
    "BaseServer.process_request",
    &["self", "request", "client_address"],
    0,
);
const SERVER_CLOSE: Sig = sig("BaseServer.server_close", &["self"], 0);
const FINISH_REQUEST: Sig = sig(
    "BaseServer.finish_request",
    &["self", "request", "client_address"],
    0,
);
const SHUTDOWN_REQUEST: Sig = sig("BaseServer.shutdown_request", &["self", "request"], 0);
const CLOSE_REQUEST: Sig = sig("BaseServer.close_request", &["self", "request"], 0);
const HANDLE_ERROR: Sig = sig(
    "BaseServer.handle_error",
    &["self", "request", "client_address"],
    0,
);
const ENTER: Sig = sig("BaseServer.__enter__", &["self"], 0);
const EXIT: Sig = sig_star("BaseServer.__exit__", &["self"], 0);

pub(super) fn base_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&BASE_INIT, args)?;
    let this = b.req(0);
    let server_address = b.req(1);
    let handler_class = b.req(2);
    set_attr(interp, &this, "server_address", server_address)?;
    set_attr(interp, &this, "RequestHandlerClass", handler_class)?;
    let threading = global("threading")?;
    let event_class = attr(interp, &threading, "Event")?;
    let event = call(interp, event_class, &[])?;
    set_attr(interp, &this, "_BaseServer__is_shut_down", event)?;
    set_attr(
        interp,
        &this,
        "_BaseServer__shutdown_request",
        Value::bool_(false),
    )?;
    Ok(Value::none())
}

pub(super) fn base_server_activate(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&SERVER_ACTIVATE, args)?;
    Ok(Value::none())
}

/// `self.__shutdown_request`.
fn shutdown_requested(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let flag = attr(interp, this, "_BaseServer__shutdown_request")?;
    truthy(interp, &flag)
}

/// The `with _ServerSelector() as selector:` loop of `serve_forever()`.
fn serve_loop(interp: &mut Interpreter, this: &Value, poll_interval: &Value) -> Result<()> {
    let selector_class = global("_ServerSelector")?;
    let selector = call(interp, selector_class, &[])?;
    with_cm(interp, &selector, |interp| {
        let read = event_read(interp)?;
        method(interp, &selector, "register", &[this.clone(), read])?;
        while !shutdown_requested(interp, this)? {
            let ready = method(
                interp,
                &selector,
                "select",
                std::slice::from_ref(poll_interval),
            )?;
            // bpo-35017: shutdown() called during select(), exit immediately.
            if shutdown_requested(interp, this)? {
                break;
            }
            if truthy(interp, &ready)? {
                method(interp, this, "_handle_request_noblock", &[])?;
            }
            method(interp, this, "service_actions", &[])?;
        }
        Ok(())
    })?;
    Ok(())
}

pub(super) fn serve_forever(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SERVE_FOREVER, args)?;
    let this = b.req(0);
    let poll_interval = b.or(1, || Value::float(0.5));
    let is_shut_down = attr(interp, &this, "_BaseServer__is_shut_down")?;
    method(interp, &is_shut_down, "clear", &[])?;
    let outcome = serve_loop(interp, &this, &poll_interval);
    // finally:
    let cleanup = (|| {
        set_attr(
            interp,
            &this,
            "_BaseServer__shutdown_request",
            Value::bool_(false),
        )?;
        let is_shut_down = attr(interp, &this, "_BaseServer__is_shut_down")?;
        method(interp, &is_shut_down, "set", &[])
    })();
    cleanup?;
    outcome?;
    Ok(Value::none())
}

pub(super) fn shutdown(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&SHUTDOWN, args)?.req(0);
    set_attr(
        interp,
        &this,
        "_BaseServer__shutdown_request",
        Value::bool_(true),
    )?;
    let is_shut_down = attr(interp, &this, "_BaseServer__is_shut_down")?;
    method(interp, &is_shut_down, "wait", &[])?;
    Ok(Value::none())
}

pub(super) fn base_service_actions(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&SERVICE_ACTIONS, args)?;
    Ok(Value::none())
}

pub(super) fn handle_request(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&HANDLE_REQUEST, args)?.req(0);
    // Support people who used socket.settimeout() to escape handle_request
    // before self.timeout was available.
    let sock = attr(interp, &this, "socket")?;
    let mut timeout = method(interp, &sock, "gettimeout", &[])?;
    let own_timeout = attr(interp, &this, "timeout")?;
    if timeout.is_none() {
        timeout = own_timeout;
    } else if !own_timeout.is_none() {
        timeout = call(interp, builtin("min"), &[timeout, own_timeout])?;
    }
    let mut deadline = Value::none();
    if !timeout.is_none() {
        let start = now(interp)?;
        deadline = binary(interp, &start, BinaryOp::Add, &timeout)?;
    }
    // Wait until a request arrives or the timeout expires - the loop is
    // necessary to accommodate early wakeups due to EINTR.
    let selector_class = global("_ServerSelector")?;
    let selector = call(interp, selector_class, &[])?;
    with_block(interp, &selector, |interp| {
        let read = event_read(interp)?;
        method(interp, &selector, "register", &[this.clone(), read])?;
        loop {
            let ready = method(interp, &selector, "select", &[timeout.clone()])?;
            if truthy(interp, &ready)? {
                return method(interp, &this, "_handle_request_noblock", &[]);
            }
            if !timeout.is_none() {
                let current = now(interp)?;
                timeout = binary(interp, &deadline, BinaryOp::Sub, &current)?;
                if compare(interp, &timeout, BinaryOp::Lt, &int(0))? {
                    return method(interp, &this, "handle_timeout", &[]);
                }
            }
        }
    })
}

pub(super) fn handle_request_noblock(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&HANDLE_REQUEST_NOBLOCK, args)?.req(0);
    let fetched = match try_catch(interp, |interp| {
        let got = method(interp, &this, "get_request", &[])?;
        unpack_pair(interp, &got)
    })? {
        Ok(pair) => pair,
        // except OSError: return
        Err(caught) if caught.is("OSError") => {
            caught.leave();
            return Ok(Value::none());
        }
        Err(caught) => return Err(caught.reraise()),
    };
    let (request, client_address) = fetched;
    let verified = method(
        interp,
        &this,
        "verify_request",
        &[request.clone(), client_address.clone()],
    )?;
    if !truthy(interp, &verified)? {
        method(interp, &this, "shutdown_request", &[request])?;
        return Ok(Value::none());
    }
    let processed = try_catch(interp, |interp| {
        method(
            interp,
            &this,
            "process_request",
            &[request.clone(), client_address.clone()],
        )
    })?;
    let Err(caught) = processed else {
        return Ok(Value::none());
    };
    if caught.is("Exception") {
        // except Exception: handle_error(); shutdown_request()
        caught.handle(interp, |interp, _| {
            method(
                interp,
                &this,
                "handle_error",
                &[request.clone(), client_address.clone()],
            )?;
            method(
                interp,
                &this,
                "shutdown_request",
                std::slice::from_ref(&request),
            )
        })?;
        return Ok(Value::none());
    }
    // except: shutdown_request(); raise
    Err(caught.handle_then_reraise(interp, |interp, _| {
        method(
            interp,
            &this,
            "shutdown_request",
            std::slice::from_ref(&request),
        )?;
        Ok(())
    }))
}

pub(super) fn base_handle_timeout(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&HANDLE_TIMEOUT, args)?;
    Ok(Value::none())
}

pub(super) fn verify_request(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&VERIFY_REQUEST, args)?;
    Ok(Value::bool_(true))
}

pub(super) fn base_process_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&PROCESS_REQUEST, args)?;
    let this = b.req(0);
    let request = b.req(1);
    let client_address = b.req(2);
    method(
        interp,
        &this,
        "finish_request",
        &[request.clone(), client_address],
    )?;
    method(interp, &this, "shutdown_request", &[request])?;
    Ok(Value::none())
}

pub(super) fn base_server_close(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&SERVER_CLOSE, args)?;
    Ok(Value::none())
}

pub(super) fn finish_request(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&FINISH_REQUEST, args)?;
    let this = b.req(0);
    let request = b.req(1);
    let client_address = b.req(2);
    let handler_class = attr(interp, &this, "RequestHandlerClass")?;
    call(interp, handler_class, &[request, client_address, this])?;
    Ok(Value::none())
}

pub(super) fn base_shutdown_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SHUTDOWN_REQUEST, args)?;
    let this = b.req(0);
    let request = b.req(1);
    method(interp, &this, "close_request", &[request])?;
    Ok(Value::none())
}

pub(super) fn base_close_request(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&CLOSE_REQUEST, args)?;
    Ok(Value::none())
}

pub(super) fn handle_error(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HANDLE_ERROR, args)?;
    b.req(0);
    b.req(1);
    let client_address = b.req(2);
    let sys = global("sys")?;
    let stderr = attr(interp, &sys, "stderr")?;
    let rule = Value::string("-".repeat(40));
    let print = |interp: &mut Interpreter, items: &[Value]| {
        call_kw(interp, builtin("print"), items, &[("file", stderr.clone())])
    };
    print(interp, std::slice::from_ref(&rule))?;
    print(
        interp,
        &[
            Value::string("Exception occurred during processing of request from"),
            client_address,
        ],
    )?;
    let traceback = interp.load_module("traceback")?;
    method(interp, &traceback, "print_exc", &[])?;
    print(interp, std::slice::from_ref(&rule))?;
    Ok(Value::none())
}

pub(super) fn enter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(bind(&ENTER, args)?.req(0))
}

pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&EXIT, args)?.req(0);
    method(interp, &this, "server_close", &[])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// TCPServer / UDPServer
// ---------------------------------------------------------------------------

const TCP_INIT: Sig = sig(
    "TCPServer.__init__",
    &[
        "self",
        "server_address",
        "RequestHandlerClass",
        "bind_and_activate",
    ],
    1,
);
const SERVER_BIND: Sig = sig("TCPServer.server_bind", &["self"], 0);
const TCP_SERVER_ACTIVATE: Sig = sig("TCPServer.server_activate", &["self"], 0);
const TCP_SERVER_CLOSE: Sig = sig("TCPServer.server_close", &["self"], 0);
const FILENO: Sig = sig("TCPServer.fileno", &["self"], 0);
const GET_REQUEST: Sig = sig("TCPServer.get_request", &["self"], 0);
const TCP_SHUTDOWN_REQUEST: Sig = sig("TCPServer.shutdown_request", &["self", "request"], 0);
const TCP_CLOSE_REQUEST: Sig = sig("TCPServer.close_request", &["self", "request"], 0);
const UDP_GET_REQUEST: Sig = sig("UDPServer.get_request", &["self"], 0);
const UDP_SERVER_ACTIVATE: Sig = sig("UDPServer.server_activate", &["self"], 0);
const UDP_SHUTDOWN_REQUEST: Sig = sig("UDPServer.shutdown_request", &["self", "request"], 0);
const UDP_CLOSE_REQUEST: Sig = sig("UDPServer.close_request", &["self", "request"], 0);

pub(super) fn tcp_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&TCP_INIT, args)?;
    let this = b.req(0);
    let server_address = b.req(1);
    let handler_class = b.req(2);
    let bind_and_activate = b.or(3, || Value::bool_(true));
    let base = global("BaseServer")?;
    let base_init = attr(interp, &base, "__init__")?;
    call(
        interp,
        base_init,
        &[this.clone(), server_address, handler_class],
    )?;
    let socket_module = global("socket")?;
    let socket_class = attr(interp, &socket_module, "socket")?;
    let family = attr(interp, &this, "address_family")?;
    let socket_type = attr(interp, &this, "socket_type")?;
    let sock = call(interp, socket_class, &[family, socket_type])?;
    set_attr(interp, &this, "socket", sock)?;
    if truthy(interp, &bind_and_activate)? {
        let outcome = try_catch(interp, |interp| {
            method(interp, &this, "server_bind", &[])?;
            method(interp, &this, "server_activate", &[])
        })?;
        if let Err(caught) = outcome {
            // except: self.server_close(); raise
            return Err(caught.handle_then_reraise(interp, |interp, _| {
                method(interp, &this, "server_close", &[])?;
                Ok(())
            }));
        }
    }
    Ok(Value::none())
}

pub(super) fn server_bind(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&SERVER_BIND, args)?.req(0);
    let socket_module = global("socket")?;
    for (flag, option) in [
        ("allow_reuse_address", "SO_REUSEADDR"),
        ("allow_reuse_port", "SO_REUSEPORT"),
    ] {
        let enabled = attr(interp, &this, flag)?;
        if truthy(interp, &enabled)? && hasattr(interp, &socket_module, option)? {
            let level = attr(interp, &socket_module, "SOL_SOCKET")?;
            let name = attr(interp, &socket_module, option)?;
            let sock = attr(interp, &this, "socket")?;
            method(interp, &sock, "setsockopt", &[level, name, int(1)])?;
        }
    }
    let sock = attr(interp, &this, "socket")?;
    let address = attr(interp, &this, "server_address")?;
    method(interp, &sock, "bind", &[address])?;
    let sock = attr(interp, &this, "socket")?;
    let bound = method(interp, &sock, "getsockname", &[])?;
    set_attr(interp, &this, "server_address", bound)?;
    Ok(Value::none())
}

pub(super) fn tcp_server_activate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&TCP_SERVER_ACTIVATE, args)?.req(0);
    let sock = attr(interp, &this, "socket")?;
    let backlog = attr(interp, &this, "request_queue_size")?;
    method(interp, &sock, "listen", &[backlog])?;
    Ok(Value::none())
}

pub(super) fn tcp_server_close(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&TCP_SERVER_CLOSE, args)?.req(0);
    let sock = attr(interp, &this, "socket")?;
    method(interp, &sock, "close", &[])?;
    Ok(Value::none())
}

pub(super) fn fileno(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&FILENO, args)?.req(0);
    let sock = attr(interp, &this, "socket")?;
    method(interp, &sock, "fileno", &[])
}

pub(super) fn tcp_get_request(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&GET_REQUEST, args)?.req(0);
    let sock = attr(interp, &this, "socket")?;
    method(interp, &sock, "accept", &[])
}

pub(super) fn tcp_shutdown_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&TCP_SHUTDOWN_REQUEST, args)?;
    let this = b.req(0);
    let request = b.req(1);
    // explicitly shutdown.  socket.close() merely releases the socket and
    // waits for GC to perform the actual close.
    let outcome = try_catch(interp, |interp| {
        let socket_module = global("socket")?;
        let how = attr(interp, &socket_module, "SHUT_WR")?;
        method(interp, &request, "shutdown", &[how])
    })?;
    if let Err(caught) = outcome {
        // except OSError: pass  # some platforms may raise ENOTCONN here
        if !caught.is("OSError") {
            return Err(caught.reraise());
        }
        caught.leave();
    }
    method(interp, &this, "close_request", &[request])?;
    Ok(Value::none())
}

pub(super) fn tcp_close_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&TCP_CLOSE_REQUEST, args)?;
    b.req(0);
    let request = b.req(1);
    method(interp, &request, "close", &[])?;
    Ok(Value::none())
}

pub(super) fn udp_get_request(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&UDP_GET_REQUEST, args)?.req(0);
    let sock = attr(interp, &this, "socket")?;
    let size = attr(interp, &this, "max_packet_size")?;
    let received = method(interp, &sock, "recvfrom", &[size])?;
    let (data, client_addr) = unpack_pair(interp, &received)?;
    let sock = attr(interp, &this, "socket")?;
    Ok(Value::tuple(vec![
        Value::tuple(vec![data, sock]),
        client_addr,
    ]))
}

pub(super) fn udp_server_activate(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    // No need to call listen() for UDP.
    bind(&UDP_SERVER_ACTIVATE, args)?;
    Ok(Value::none())
}

pub(super) fn udp_shutdown_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    // No need to shutdown anything.
    let mut b = bind(&UDP_SHUTDOWN_REQUEST, args)?;
    let this = b.req(0);
    let request = b.req(1);
    method(interp, &this, "close_request", &[request])?;
    Ok(Value::none())
}

pub(super) fn udp_close_request(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    // No need to close anything.
    bind(&UDP_CLOSE_REQUEST, args)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// ForkingMixIn
// ---------------------------------------------------------------------------

const COLLECT_CHILDREN: Sig =
    sig_kwonly("ForkingMixIn.collect_children", &["self"], 0, &["blocking"]);
const FORK_HANDLE_TIMEOUT: Sig = sig("ForkingMixIn.handle_timeout", &["self"], 0);
const FORK_SERVICE_ACTIONS: Sig = sig("ForkingMixIn.service_actions", &["self"], 0);
const FORK_PROCESS_REQUEST: Sig = sig(
    "ForkingMixIn.process_request",
    &["self", "request", "client_address"],
    0,
);
const FORK_SERVER_CLOSE: Sig = sig("ForkingMixIn.server_close", &["self"], 0);

/// `pid, _ = os.waitpid(pid, flags)`, then the pid.
fn waitpid(interp: &mut Interpreter, pid: Value, flags: Value) -> Result<Value> {
    let os = global("os")?;
    let result = method(interp, &os, "waitpid", &[pid, flags])?;
    Ok(unpack_pair(interp, &result)?.0)
}

pub(super) fn collect_children(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&COLLECT_CHILDREN, args)?;
    let this = b.req(0);
    let blocking = b.or(1, || Value::bool_(false));
    let children = attr(interp, &this, "active_children")?;
    if children.is_none() {
        return Ok(Value::none());
    }
    // If we're above the max number of children, wait and reap them until we
    // go back below threshold.  Note that we use waitpid(-1) below to be able
    // to collect children in size(<defunct children>) syscalls instead of
    // size(<children>): the downside is that this might reap children which
    // we didn't spawn, which is why we only resort to this when we're above
    // max_children.
    loop {
        let active = attr(interp, &this, "active_children")?;
        let count = call(interp, builtin("len"), &[active])?;
        let limit = attr(interp, &this, "max_children")?;
        if !compare(interp, &count, BinaryOp::Ge, &limit)? {
            break;
        }
        let outcome = try_catch(interp, |interp| {
            let pid = waitpid(interp, int(-1), int(0))?;
            let active = attr(interp, &this, "active_children")?;
            method(interp, &active, "discard", &[pid])
        })?;
        if let Err(caught) = outcome {
            if caught.is("ChildProcessError") {
                // we don't have any children, we're done
                caught.handle(interp, |interp, _| {
                    let active = attr(interp, &this, "active_children")?;
                    method(interp, &active, "clear", &[])
                })?;
            } else if caught.is("OSError") {
                caught.leave();
                break;
            } else {
                return Err(caught.reraise());
            }
        }
    }
    // Now reap all defunct children.
    let active = attr(interp, &this, "active_children")?;
    let copy = method(interp, &active, "copy", &[])?;
    let pids = interp.collect_iterable(&copy)?;
    for mut pid in pids {
        let outcome = try_catch(interp, |interp| {
            let os = global("os")?;
            let flags = if truthy(interp, &blocking)? {
                int(0)
            } else {
                attr(interp, &os, "WNOHANG")?
            };
            // if the child hasn't exited yet, pid will be 0 and ignored by
            // discard() below
            pid = waitpid(interp, pid.clone(), flags)?;
            let active = attr(interp, &this, "active_children")?;
            method(interp, &active, "discard", &[pid.clone()])
        })?;
        if let Err(caught) = outcome {
            if caught.is("ChildProcessError") {
                // someone else reaped it
                let reaped = pid.clone();
                caught.handle(interp, |interp, _| {
                    let active = attr(interp, &this, "active_children")?;
                    method(interp, &active, "discard", &[reaped])
                })?;
            } else if caught.is("OSError") {
                caught.leave();
            } else {
                return Err(caught.reraise());
            }
        }
    }
    Ok(Value::none())
}

pub(super) fn fork_handle_timeout(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&FORK_HANDLE_TIMEOUT, args)?.req(0);
    method(interp, &this, "collect_children", &[])?;
    Ok(Value::none())
}

pub(super) fn fork_service_actions(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&FORK_SERVICE_ACTIONS, args)?.req(0);
    method(interp, &this, "collect_children", &[])?;
    Ok(Value::none())
}

pub(super) fn fork_process_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&FORK_PROCESS_REQUEST, args)?;
    let this = b.req(0);
    let request = b.req(1);
    let client_address = b.req(2);
    let os = global("os")?;
    let pid = method(interp, &os, "fork", &[])?;
    if truthy(interp, &pid)? {
        // Parent process
        let children = attr(interp, &this, "active_children")?;
        if children.is_none() {
            let fresh = call(interp, builtin("set"), &[])?;
            set_attr(interp, &this, "active_children", fresh)?;
        }
        let children = attr(interp, &this, "active_children")?;
        method(interp, &children, "add", &[pid])?;
        method(interp, &this, "close_request", &[request])?;
        return Ok(Value::none());
    }
    // Child process.  This must never return, hence os._exit()!
    let mut status = 1;
    let attempt = try_catch(interp, |interp| {
        method(
            interp,
            &this,
            "finish_request",
            &[request.clone(), client_address.clone()],
        )
    })?;
    let mut pending: Result<()> = Ok(());
    match attempt {
        Ok(_) => status = 0,
        Err(caught) if caught.is("Exception") => {
            pending = caught
                .handle(interp, |interp, _| {
                    method(
                        interp,
                        &this,
                        "handle_error",
                        &[request.clone(), client_address.clone()],
                    )
                })
                .map(|_| ());
        }
        Err(caught) => pending = Err(caught.reraise()),
    }
    // finally: try: self.shutdown_request(request) finally: os._exit(status)
    let shutdown = method(interp, &this, "shutdown_request", &[request]);
    let exited = method(interp, &os, "_exit", &[int(status)]);
    exited?;
    shutdown?;
    pending?;
    Ok(Value::none())
}

pub(super) fn fork_server_close(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&FORK_SERVER_CLOSE, args)?.req(0);
    super_method(interp, "ForkingMixIn", &this, "server_close")?;
    let blocking = attr(interp, &this, "block_on_close")?;
    let collect = attr(interp, &this, "collect_children")?;
    call_kw(interp, collect, &[], &[("blocking", blocking)])?;
    Ok(Value::none())
}

/// `super().name()` inside a method of the module class `class_name`.
fn super_method(
    interp: &mut Interpreter,
    class_name: &str,
    this: &Value,
    name: &str,
) -> Result<Value> {
    let class = global(class_name)?;
    let proxy = call(interp, builtin("super"), &[class, this.clone()])?;
    method(interp, &proxy, name, &[])
}

// ---------------------------------------------------------------------------
// _Threads / _NoThreads / ThreadingMixIn
// ---------------------------------------------------------------------------

const THREADS_APPEND: Sig = sig("_Threads.append", &["self", "thread"], 0);
const THREADS_POP_ALL: Sig = sig("_Threads.pop_all", &["self"], 0);
const THREADS_JOIN: Sig = sig("_Threads.join", &["self"], 0);
const THREADS_REAP: Sig = sig("_Threads.reap", &["self"], 0);
const NO_THREADS_APPEND: Sig = sig("_NoThreads.append", &["self", "thread"], 0);
const NO_THREADS_JOIN: Sig = sig("_NoThreads.join", &["self"], 0);
const PROCESS_REQUEST_THREAD: Sig = sig(
    "ThreadingMixIn.process_request_thread",
    &["self", "request", "client_address"],
    0,
);
const THREADING_PROCESS_REQUEST: Sig = sig(
    "ThreadingMixIn.process_request",
    &["self", "request", "client_address"],
    0,
);
const THREADING_SERVER_CLOSE: Sig = sig("ThreadingMixIn.server_close", &["self"], 0);

/// `self[:] = items`.
fn assign_all(interp: &mut Interpreter, this: &Value, items: Value) -> Result<()> {
    let everything = call(interp, builtin("slice"), &[Value::none(), Value::none()])?;
    crate::builtin_modules::operator::setitem_value(interp, this.clone(), everything, items)?;
    Ok(())
}

pub(super) fn threads_append(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&THREADS_APPEND, args)?;
    let this = b.req(0);
    let thread = b.req(1);
    method(interp, &this, "reap", &[])?;
    let daemon = attr(interp, &thread, "daemon")?;
    if truthy(interp, &daemon)? {
        return Ok(Value::none());
    }
    let class = global("_Threads")?;
    let proxy = call(interp, builtin("super"), &[class, this])?;
    method(interp, &proxy, "append", &[thread])?;
    Ok(Value::none())
}

pub(super) fn threads_pop_all(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREADS_POP_ALL, args)?.req(0);
    // self[:], result = [], self[:]
    let snapshot = call(interp, builtin("list"), std::slice::from_ref(&this))?;
    assign_all(interp, &this, Value::list(Vec::new()))?;
    Ok(snapshot)
}

pub(super) fn threads_join(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREADS_JOIN, args)?.req(0);
    let popped = method(interp, &this, "pop_all", &[])?;
    for thread in interp.collect_iterable(&popped)? {
        method(interp, &thread, "join", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn threads_reap(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREADS_REAP, args)?.req(0);
    // self[:] = (thread for thread in self if thread.is_alive())
    let mut alive = Vec::new();
    for thread in interp.collect_iterable(&this)? {
        let running = method(interp, &thread, "is_alive", &[])?;
        if truthy(interp, &running)? {
            alive.push(thread);
        }
    }
    assign_all(interp, &this, Value::list(alive))?;
    Ok(Value::none())
}

pub(super) fn no_threads_append(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&NO_THREADS_APPEND, args)?;
    Ok(Value::none())
}

pub(super) fn no_threads_join(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&NO_THREADS_JOIN, args)?;
    Ok(Value::none())
}

pub(super) fn process_request_thread(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&PROCESS_REQUEST_THREAD, args)?;
    let this = b.req(0);
    let request = b.req(1);
    let client_address = b.req(2);
    let attempt = try_catch(interp, |interp| {
        method(
            interp,
            &this,
            "finish_request",
            &[request.clone(), client_address.clone()],
        )
    })?;
    let outcome: Result<()> = match attempt {
        Ok(_) => Ok(()),
        Err(caught) if caught.is("Exception") => caught
            .handle(interp, |interp, _| {
                method(
                    interp,
                    &this,
                    "handle_error",
                    &[request.clone(), client_address.clone()],
                )
            })
            .map(|_| ()),
        Err(caught) => Err(caught.reraise()),
    };
    // finally:
    method(interp, &this, "shutdown_request", &[request])?;
    outcome?;
    Ok(Value::none())
}

pub(super) fn threading_process_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&THREADING_PROCESS_REQUEST, args)?;
    let this = b.req(0);
    let request = b.req(1);
    let client_address = b.req(2);
    let block_on_close = attr(interp, &this, "block_on_close")?;
    if truthy(interp, &block_on_close)? {
        let namespace = call(interp, builtin("vars"), std::slice::from_ref(&this))?;
        let threads_class = global("_Threads")?;
        let fresh = call(interp, threads_class, &[])?;
        method(
            interp,
            &namespace,
            "setdefault",
            &[Value::string("_threads"), fresh],
        )?;
    }
    let threading = global("threading")?;
    let thread_class = attr(interp, &threading, "Thread")?;
    let target = attr(interp, &this, "process_request_thread")?;
    let thread = call_kw(
        interp,
        thread_class,
        &[],
        &[
            ("target", target),
            ("args", Value::tuple(vec![request, client_address])),
        ],
    )?;
    let daemon = attr(interp, &this, "daemon_threads")?;
    set_attr(interp, &thread, "daemon", daemon)?;
    let threads = attr(interp, &this, "_threads")?;
    method(interp, &threads, "append", std::slice::from_ref(&thread))?;
    method(interp, &thread, "start", &[])?;
    Ok(Value::none())
}

pub(super) fn threading_server_close(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&THREADING_SERVER_CLOSE, args)?.req(0);
    super_method(interp, "ThreadingMixIn", &this, "server_close")?;
    let threads = attr(interp, &this, "_threads")?;
    method(interp, &threads, "join", &[])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Request handlers
// ---------------------------------------------------------------------------

const HANDLER_INIT: Sig = sig(
    "BaseRequestHandler.__init__",
    &["self", "request", "client_address", "server"],
    0,
);
const HANDLER_SETUP: Sig = sig("BaseRequestHandler.setup", &["self"], 0);
const HANDLER_HANDLE: Sig = sig("BaseRequestHandler.handle", &["self"], 0);
const HANDLER_FINISH: Sig = sig("BaseRequestHandler.finish", &["self"], 0);
const STREAM_SETUP: Sig = sig("StreamRequestHandler.setup", &["self"], 0);
const STREAM_FINISH: Sig = sig("StreamRequestHandler.finish", &["self"], 0);
const WRITER_INIT: Sig = sig("_SocketWriter.__init__", &["self", "sock"], 0);
const WRITER_WRITABLE: Sig = sig("_SocketWriter.writable", &["self"], 0);
const WRITER_WRITE: Sig = sig("_SocketWriter.write", &["self", "b"], 0);
const WRITER_FILENO: Sig = sig("_SocketWriter.fileno", &["self"], 0);
const DATAGRAM_SETUP: Sig = sig("DatagramRequestHandler.setup", &["self"], 0);
const DATAGRAM_FINISH: Sig = sig("DatagramRequestHandler.finish", &["self"], 0);

pub(super) fn handler_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HANDLER_INIT, args)?;
    let this = b.req(0);
    let request = b.req(1);
    let client_address = b.req(2);
    let server = b.req(3);
    set_attr(interp, &this, "request", request)?;
    set_attr(interp, &this, "client_address", client_address)?;
    set_attr(interp, &this, "server", server)?;
    method(interp, &this, "setup", &[])?;
    let handled = try_catch(interp, |interp| method(interp, &this, "handle", &[]))?;
    match handled {
        Ok(_) => {
            method(interp, &this, "finish", &[])?;
            Ok(Value::none())
        }
        // try: self.handle() finally: self.finish()
        Err(caught) => Err(caught.handle_then_reraise(interp, |interp, _| {
            method(interp, &this, "finish", &[])?;
            Ok(())
        })),
    }
}

pub(super) fn handler_setup(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&HANDLER_SETUP, args)?;
    Ok(Value::none())
}

pub(super) fn handler_handle(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&HANDLER_HANDLE, args)?;
    Ok(Value::none())
}

pub(super) fn handler_finish(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&HANDLER_FINISH, args)?;
    Ok(Value::none())
}

pub(super) fn stream_setup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&STREAM_SETUP, args)?.req(0);
    let request = attr(interp, &this, "request")?;
    set_attr(interp, &this, "connection", request)?;
    let timeout = attr(interp, &this, "timeout")?;
    if !timeout.is_none() {
        let connection = attr(interp, &this, "connection")?;
        let timeout = attr(interp, &this, "timeout")?;
        method(interp, &connection, "settimeout", &[timeout])?;
    }
    let nagle = attr(interp, &this, "disable_nagle_algorithm")?;
    if truthy(interp, &nagle)? {
        let socket_module = global("socket")?;
        let connection = attr(interp, &this, "connection")?;
        let level = attr(interp, &socket_module, "IPPROTO_TCP")?;
        let option = attr(interp, &socket_module, "TCP_NODELAY")?;
        method(
            interp,
            &connection,
            "setsockopt",
            &[level, option, Value::bool_(true)],
        )?;
    }
    let connection = attr(interp, &this, "connection")?;
    let rbufsize = attr(interp, &this, "rbufsize")?;
    let rfile = method(
        interp,
        &connection,
        "makefile",
        &[Value::string("rb"), rbufsize],
    )?;
    set_attr(interp, &this, "rfile", rfile)?;
    let wbufsize = attr(interp, &this, "wbufsize")?;
    let wfile = if compare(interp, &wbufsize, BinaryOp::Eq, &int(0))? {
        let writer_class = global("_SocketWriter")?;
        let connection = attr(interp, &this, "connection")?;
        call(interp, writer_class, &[connection])?
    } else {
        let connection = attr(interp, &this, "connection")?;
        let wbufsize = attr(interp, &this, "wbufsize")?;
        method(
            interp,
            &connection,
            "makefile",
            &[Value::string("wb"), wbufsize],
        )?
    };
    set_attr(interp, &this, "wfile", wfile)?;
    Ok(Value::none())
}

pub(super) fn stream_finish(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&STREAM_FINISH, args)?.req(0);
    let wfile = attr(interp, &this, "wfile")?;
    let closed = attr(interp, &wfile, "closed")?;
    if !truthy(interp, &closed)? {
        let flushed = try_catch(interp, |interp| {
            let wfile = attr(interp, &this, "wfile")?;
            method(interp, &wfile, "flush", &[])
        })?;
        if let Err(caught) = flushed {
            // except socket.error: pass  (a final socket error may have
            // occurred here, such as the local error ECONNABORTED)
            if !caught.is("OSError") {
                return Err(caught.reraise());
            }
            caught.leave();
        }
    }
    let wfile = attr(interp, &this, "wfile")?;
    method(interp, &wfile, "close", &[])?;
    let rfile = attr(interp, &this, "rfile")?;
    method(interp, &rfile, "close", &[])?;
    Ok(Value::none())
}

pub(super) fn writer_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&WRITER_INIT, args)?;
    let this = b.req(0);
    let sock = b.req(1);
    set_attr(interp, &this, "_sock", sock)?;
    Ok(Value::none())
}

pub(super) fn writer_writable(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&WRITER_WRITABLE, args)?;
    Ok(Value::bool_(true))
}

pub(super) fn writer_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&WRITER_WRITE, args)?;
    let this = b.req(0);
    let data = b.req(1);
    let sock = attr(interp, &this, "_sock")?;
    method(interp, &sock, "sendall", std::slice::from_ref(&data))?;
    let view = call(interp, builtin("memoryview"), &[data])?;
    with_block(interp, &view, |interp| attr(interp, &view, "nbytes"))
}

pub(super) fn writer_fileno(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&WRITER_FILENO, args)?.req(0);
    let sock = attr(interp, &this, "_sock")?;
    method(interp, &sock, "fileno", &[])
}

pub(super) fn datagram_setup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&DATAGRAM_SETUP, args)?.req(0);
    let io = interp.load_module("io")?;
    let request = attr(interp, &this, "request")?;
    let (packet, sock) = unpack_pair(interp, &request)?;
    set_attr(interp, &this, "packet", packet)?;
    set_attr(interp, &this, "socket", sock)?;
    let bytes_io = attr(interp, &io, "BytesIO")?;
    let packet = attr(interp, &this, "packet")?;
    let rfile = call(interp, bytes_io.clone(), &[packet])?;
    set_attr(interp, &this, "rfile", rfile)?;
    let wfile = call(interp, bytes_io, &[])?;
    set_attr(interp, &this, "wfile", wfile)?;
    Ok(Value::none())
}

pub(super) fn datagram_finish(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&DATAGRAM_FINISH, args)?.req(0);
    let sock = attr(interp, &this, "socket")?;
    let wfile = attr(interp, &this, "wfile")?;
    let payload = method(interp, &wfile, "getvalue", &[])?;
    let address = attr(interp, &this, "client_address")?;
    method(interp, &sock, "sendto", &[payload, address])?;
    Ok(Value::none())
}
