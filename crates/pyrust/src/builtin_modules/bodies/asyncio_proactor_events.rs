// Native Rust `asyncio.proactor_events` (issue #3898).
//
// CPython 3.12.3's `Lib/asyncio/proactor_events.py`: the transports driven
// by a proactor's completion futures and `BaseProactorEventLoop`.  The
// module imports on every platform; only Windows ships a proactor
// (`asyncio.windows_events.IocpProactor`).  Transport state lives in the
// same instance attributes CPython uses (`_sock`, `_read_fut`, ...), so
// subclasses and debugging code see the familiar shape.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::asyncio_rt;
use crate::builtin_modules::contextlib::coroutine::{Flow, coroutine};
use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBytesLike, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str};
use crate::value::{InstanceAttrs, PyClass, PyInstance, PyModule, Value, ValueKind};

type ClassRc = Rc<RefCell<PyClass>>;

// ── Small Python-level helpers (shared with `asyncio.windows_*`) ─────────────

pub(crate) fn ga(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Value> {
    interp.get_attr(obj, name)
}

/// `getattr(obj, name, None)`.
pub(crate) fn ga_opt(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Value> {
    match interp.get_attr(obj, name) {
        Ok(v) => Ok(v),
        Err(e) if e.class_name_is("AttributeError") => Ok(Value::none()),
        Err(e) => Err(e),
    }
}

pub(crate) fn sa(interp: &mut Interpreter, obj: &Value, name: &str, value: Value) -> Result<()> {
    interp.assign_attr(obj.clone(), name, value)
}

pub(crate) fn cm(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    asyncio_rt::call_method(interp, obj, name, args)
}

pub(crate) fn call(interp: &mut Interpreter, f: Value, args: &[Value]) -> Result<Value> {
    asyncio_rt::call_pos(interp, f, args)
}

pub(crate) fn truthy(interp: &mut Interpreter, v: &Value) -> Result<bool> {
    interp.truthy_value(v)
}

pub(crate) fn attr_truthy(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let v = ga(interp, obj, name)?;
    truthy(interp, &v)
}

pub(crate) fn attr_is_none(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    Ok(ga(interp, obj, name)?.is_none())
}

pub(crate) fn int_attr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<i64> {
    let v = ga(interp, obj, name)?;
    v.as_int().ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!("'{name}' must be an int, not {}", value_type_name_str(&v)),
        )
    })
}

pub(crate) fn opt(v: OptValueRef<'_>) -> Value {
    v.as_value().cloned().unwrap_or_else(Value::none)
}

pub(crate) fn len_of(interp: &mut Interpreter, v: &Value) -> Result<i64> {
    let n = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(v),
    )?;
    Ok(n.as_int().unwrap_or(0))
}

/// `isinstance(exc, <builtin exception named name>)`.
pub(crate) fn exc_is(interp: &mut Interpreter, exc: &Value, name: &str) -> bool {
    lookup_exc_class(name)
        .is_some_and(|cls| asyncio_rt::is_isinstance(interp, exc, &Value::py_class(cls)))
}

/// The exception object behind `err` (`except BaseException as exc`).
pub(crate) fn exc_of(interp: &mut Interpreter, err: PyError) -> Result<Value> {
    asyncio_rt::pyerror_to_exc_value(interp, err)
}

pub(crate) fn module_attr(interp: &mut Interpreter, module: &str, name: &str) -> Result<Value> {
    let m = interp.load_module(module)?;
    interp.get_attr(&m, name)
}

/// `loop.call_soon(callback, *args)`.
pub(crate) fn call_soon(
    interp: &mut Interpreter,
    loop_val: &Value,
    callback: Value,
    args: Vec<Value>,
) -> Result<()> {
    let mut pos = Vec::with_capacity(1 + args.len());
    pos.push(callback);
    pos.extend(args);
    cm(interp, loop_val, "call_soon", &pos)?;
    Ok(())
}

/// `asyncio.log.logger.<level>(message)`.
pub(crate) fn log(interp: &mut Interpreter, level: &str, message: &str) -> Result<()> {
    let logger = module_attr(interp, "asyncio.log", "logger")?;
    cm(interp, &logger, level, &[Value::string(message)])?;
    Ok(())
}

/// `warnings.warn(message, ResourceWarning, source=source)`.
pub(crate) fn resource_warning(
    interp: &mut Interpreter,
    message: String,
    source: &Value,
) -> Result<()> {
    let warn = module_attr(interp, "warnings", "warn")?;
    let category = Value::py_class(
        lookup_exc_class("ResourceWarning")
            .ok_or_else(|| PyError::runtime("ResourceWarning".to_string()))?,
    );
    asyncio_rt::call_kw(
        interp,
        warn,
        &[Value::string(message), category],
        &[("source", source.clone())],
    )?;
    Ok(())
}

/// `repr(value)`.
pub(crate) fn repr_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let r = call(
        interp,
        Value::builtin_function("repr"),
        std::slice::from_ref(value),
    )?;
    Ok(r.as_str().unwrap_or_default().to_string())
}

/// The class named `name` of a loaded module.
pub(crate) fn class_rc(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    match module
        .borrow()
        .get_attr_value(name)
        .as_ref()
        .map(Value::kind)
    {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("missing class {name}"))),
    }
}

/// The class behind a class value.
pub(crate) fn class_of_value(value: &Value, what: &str) -> Result<ClassRc> {
    match value.kind() {
        ValueKind::PyClass(class) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("{what} is not a class"))),
    }
}

/// `asyncio.<name>` as a class.
pub(crate) fn asyncio_class(interp: &mut Interpreter, name: &str) -> Result<ClassRc> {
    let v = asyncio_rt::asyncio_attr(interp, name)?;
    class_of_value(&v, name)
}

/// Link `class` to `bases` and set class attributes.
pub(crate) fn finish_class(class: &ClassRc, bases: Vec<ClassRc>, attrs: Vec<(&str, Value)>) {
    link_class_bases(class, bases);
    let mut class = class.borrow_mut();
    for (name, value) in attrs {
        class.attrs.insert(name.to_string(), value);
    }
    class.bump_mutation_version();
}

/// Bind the listed modules (and `asyncio.log.logger`) as module attributes,
/// skipping any PyRust does not provide.
pub(crate) fn bind_module_refs(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
    refs: &[(&str, &str)],
) {
    for &(attr, full) in refs {
        if attr == "logger" {
            if let Ok(logger) = module_attr(interp, "asyncio.log", "logger") {
                module
                    .borrow_mut()
                    .insert_attr("logger".to_string(), logger);
            }
            continue;
        }
        if let Ok(m) = interp.load_module(full) {
            module.borrow_mut().insert_attr(attr.to_string(), m);
        }
    }
}

// ── Native closures ──────────────────────────────────────────────────────────

pub(crate) type ClosureFn = Rc<dyn Fn(&mut Interpreter, &[Value]) -> Result<Value>>;

/// State of the hidden `_NativeClosure` class: CPython's nested `def`s
/// (done callbacks, accept loops) as callables.
pub(crate) struct ClosureState {
    f: ClosureFn,
}

// `gil_local!` justification:
// (a) Why: the hidden `_NativeClosure` class is a `!Send` `Rc` handle shared
//     by every Python thread of one interpreter under the GIL.
// (b) Isolation: independent interpreters on separate OS threads each get
//     their own slot, so classes never leak between them.
pyrust_core::gil_local! {
    static CLOSURE_CLASS: RefCell<Option<ClassRc>> = const { RefCell::new(None) };
}

/// A Python callable running `f(args)`.
pub(crate) fn make_closure(
    interp: &mut Interpreter,
    f: impl Fn(&mut Interpreter, &[Value]) -> Result<Value> + 'static,
) -> Result<Value> {
    let class = match CLOSURE_CLASS.with(|c| c.borrow().clone()) {
        Some(class) => class,
        None => {
            interp.load_module("asyncio.proactor_events")?;
            CLOSURE_CLASS
                .with(|c| c.borrow().clone())
                .ok_or_else(|| PyError::runtime("_NativeClosure is not initialised".to_string()))?
        }
    };
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs: InstanceAttrs::new(),
    })));
    crate::builtin_modules::macros::native_state::set_native_state(
        &inst,
        ClosureState { f: Rc::new(f) },
    )?;
    Ok(inst)
}

/// A coroutine returning `await <awaitable made by start>`.
pub(crate) fn await_coroutine(
    start: impl FnOnce(&mut Interpreter) -> Result<Value> + 'static,
) -> Result<Value> {
    coroutine(move |interp| {
        let awaitable = start(interp)?;
        Ok(Flow::Await(
            awaitable,
            Box::new(|_, res| res.map(Flow::Return)),
        ))
    })
}

// ── Transport helpers ────────────────────────────────────────────────────────

const SHUT_WR: i64 = 1;
const SHUT_RDWR: i64 = 2;
const LOG_THRESHOLD_FOR_CONNLOST_WRITES: i64 = 5;

fn is_bytes_like_type(v: &Value) -> bool {
    matches!(v.kind(), ValueKind::Bytes(_))
        || pyrust_builtins::bytearray::as_bytearray_rc(v).is_some()
        || pyrust_builtins::memoryview::is_memoryview(v)
}

fn bytes_of(interp: &mut Interpreter, v: &Value) -> Result<Vec<u8>> {
    use crate::interpreter::builtin_args::FromValue;
    Ok(
        PyBytesLike::try_from_value_with_interp(interp, v, "write", "data")?
            .as_bytes()
            .to_vec(),
    )
}

/// `_set_socket_extra(transport, sock)`.
fn set_socket_extra(interp: &mut Interpreter, this: &Value, sock: &Value) -> Result<()> {
    let trsock = module_attr(interp, "asyncio.trsock", "TransportSocket")?;
    let wrapped = call(interp, trsock, std::slice::from_ref(sock))?;
    crate::builtin_modules::asyncio::transport_extra_set(this, "socket", wrapped)?;
    match cm(interp, sock, "getsockname", &[]) {
        Ok(name) => crate::builtin_modules::asyncio::transport_extra_set(this, "sockname", name)?,
        Err(e) if e.class_name_is("OSError") => {}
        Err(e) => return Err(e),
    }
    if !crate::builtin_modules::asyncio::transport_extra_has(this, "peername") {
        let peer = match cm(interp, sock, "getpeername", &[]) {
            Ok(peer) => peer,
            Err(e) if e.class_name_is("OSError") => Value::none(),
            Err(e) => return Err(e),
        };
        crate::builtin_modules::asyncio::transport_extra_set(this, "peername", peer)?;
    }
    Ok(())
}

/// `base_events._set_nodelay(sock)`.
fn set_nodelay(interp: &mut Interpreter, sock: &Value) -> Result<()> {
    let family = ga(interp, sock, "family")?.as_int().unwrap_or(-1);
    let ty = ga(interp, sock, "type")?.as_int().unwrap_or(-1);
    let proto = ga(interp, sock, "proto")?.as_int().unwrap_or(-1);
    // AF_INET (2) / AF_INET6 (23 on Windows, 10 on Linux, 30 on macOS),
    // SOCK_STREAM (1), IPPROTO_TCP (6); TCP_NODELAY is 1 everywhere.
    let af_inet6 = module_attr(interp, "socket", "AF_INET6")?
        .as_int()
        .unwrap_or(-1);
    if (family == 2 || family == af_inet6) && ty == 1 && proto == 6 {
        cm(
            interp,
            sock,
            "setsockopt",
            &[Value::int(6), Value::int(1), Value::int(1)],
        )?;
    }
    Ok(())
}

/// `_ProactorBasePipeTransport.__init__`.
#[allow(clippy::too_many_arguments)]
fn pipe_init(
    interp: &mut Interpreter,
    this: &Value,
    loop_val: Value,
    sock: Value,
    protocol: Value,
    waiter: Value,
    extra: Value,
    server: Value,
) -> Result<()> {
    let mixin = asyncio_rt::asyncio_attr(interp, "_FlowControlMixin")?;
    let init = ga(interp, &mixin, "__init__")?;
    call(interp, init, &[this.clone(), extra, loop_val.clone()])?;
    cm(interp, this, "_set_extra", std::slice::from_ref(&sock))?;
    sa(interp, this, "_sock", sock)?;
    cm(
        interp,
        this,
        "set_protocol",
        std::slice::from_ref(&protocol),
    )?;
    sa(interp, this, "_server", server.clone())?;
    for (name, value) in [
        ("_buffer", Value::none()),
        ("_read_fut", Value::none()),
        ("_write_fut", Value::none()),
        ("_pending_write", Value::int(0)),
        ("_conn_lost", Value::int(0)),
        ("_closing", Value::bool_(false)),
        ("_called_connection_lost", Value::bool_(false)),
        ("_eof_written", Value::bool_(false)),
    ] {
        sa(interp, this, name, value)?;
    }
    if !server.is_none() && !ga_opt(interp, &server, "_attach")?.is_none() {
        cm(interp, &server, "_attach", &[])?;
    }
    let made = ga(interp, &protocol, "connection_made")?;
    call_soon(interp, &loop_val, made, vec![this.clone()])?;
    if !waiter.is_none() {
        let set = module_attr(interp, "asyncio.futures", "_set_result_unless_cancelled")?;
        call_soon(interp, &loop_val, set, vec![waiter, Value::none()])?;
    }
    Ok(())
}

/// `_ProactorBaseWritePipeTransport.__init__`.
#[allow(clippy::too_many_arguments)]
fn write_pipe_init(
    interp: &mut Interpreter,
    this: &Value,
    loop_val: Value,
    sock: Value,
    protocol: Value,
    waiter: Value,
    extra: Value,
    server: Value,
) -> Result<()> {
    pipe_init(
        interp, this, loop_val, sock, protocol, waiter, extra, server,
    )?;
    sa(interp, this, "_empty_waiter", Value::none())
}

/// `_ProactorReadPipeTransport.__init__`; `write_side` continues the MRO
/// into `_ProactorBaseWritePipeTransport.__init__` (duplex and socket).
#[allow(clippy::too_many_arguments)]
fn read_pipe_init(
    interp: &mut Interpreter,
    this: &Value,
    loop_val: Value,
    sock: Value,
    protocol: Value,
    waiter: Value,
    extra: Value,
    server: Value,
    buffer_size: Value,
    write_side: bool,
) -> Result<()> {
    sa(interp, this, "_pending_data_length", Value::int(-1))?;
    sa(interp, this, "_paused", Value::bool_(true))?;
    if write_side {
        write_pipe_init(
            interp,
            this,
            loop_val.clone(),
            sock,
            protocol,
            waiter,
            extra,
            server,
        )?;
    } else {
        pipe_init(
            interp,
            this,
            loop_val.clone(),
            sock,
            protocol,
            waiter,
            extra,
            server,
        )?;
    }
    let data = call(interp, Value::builtin_function("bytearray"), &[buffer_size])?;
    sa(interp, this, "_data", data)?;
    let reading = ga(interp, this, "_loop_reading")?;
    call_soon(interp, &loop_val, reading, Vec::new())?;
    sa(interp, this, "_paused", Value::bool_(false))
}

fn proactor_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let loop_val = ga(interp, this, "_loop")?;
    ga(interp, &loop_val, "_proactor")
}

fn transport_repr(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let class = ga(interp, this, "__class__")?;
    let mut info = vec![
        ga(interp, &class, "__name__")?
            .as_str()
            .unwrap_or_default()
            .to_string(),
    ];
    let sock = ga(interp, this, "_sock")?;
    if sock.is_none() {
        info.push("closed".to_string());
    } else if attr_truthy(interp, this, "_closing")? {
        info.push("closing".to_string());
    }
    if !sock.is_none() {
        let fd = cm(interp, &sock, "fileno", &[])?;
        info.push(format!("fd={}", repr_of(interp, &fd)?));
    }
    let read_fut = ga(interp, this, "_read_fut")?;
    if !read_fut.is_none() {
        info.push(format!("read={}", repr_of(interp, &read_fut)?));
    }
    let write_fut = ga(interp, this, "_write_fut")?;
    if !write_fut.is_none() {
        info.push(format!("write={}", repr_of(interp, &write_fut)?));
    }
    let buffer = ga(interp, this, "_buffer")?;
    if truthy(interp, &buffer)? {
        info.push(format!("write_bufsize={}", len_of(interp, &buffer)?));
    }
    if attr_truthy(interp, this, "_eof_written")? {
        info.push("EOF written".to_string());
    }
    Ok(Value::string(format!("<{}>", info.join(" "))))
}

fn transport_close(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if attr_truthy(interp, this, "_closing")? {
        return Ok(());
    }
    sa(interp, this, "_closing", Value::bool_(true))?;
    let lost = int_attr(interp, this, "_conn_lost")?;
    sa(interp, this, "_conn_lost", Value::int(lost + 1))?;
    let buffer = ga(interp, this, "_buffer")?;
    if !truthy(interp, &buffer)? && attr_is_none(interp, this, "_write_fut")? {
        let loop_val = ga(interp, this, "_loop")?;
        let cb = ga(interp, this, "_call_connection_lost")?;
        call_soon(interp, &loop_val, cb, vec![Value::none()])?;
    }
    let read_fut = ga(interp, this, "_read_fut")?;
    if !read_fut.is_none() {
        cm(interp, &read_fut, "cancel", &[])?;
        sa(interp, this, "_read_fut", Value::none())?;
    }
    Ok(())
}

fn transport_fatal_error(
    interp: &mut Interpreter,
    this: &Value,
    exc: Value,
    message: &str,
) -> Result<()> {
    let reported = if exc_is(interp, &exc, "OSError") {
        Ok(())
    } else {
        (|| -> Result<()> {
            let loop_val = ga(interp, this, "_loop")?;
            let protocol = ga(interp, this, "_protocol")?;
            let context = asyncio_rt::make_py_dict(&[
                ("message", Value::string(message)),
                ("exception", exc.clone()),
                ("transport", this.clone()),
                ("protocol", protocol),
            ]);
            cm(interp, &loop_val, "call_exception_handler", &[context])?;
            Ok(())
        })()
    };
    cm(interp, this, "_force_close", &[exc])?;
    reported
}

fn transport_force_close(interp: &mut Interpreter, this: &Value, exc: Value) -> Result<()> {
    let waiter = ga_opt(interp, this, "_empty_waiter")?;
    if !waiter.is_none() {
        let done = cm(interp, &waiter, "done", &[])?;
        if !truthy(interp, &done)? {
            if exc.is_none() {
                cm(interp, &waiter, "set_result", &[Value::none()])?;
            } else {
                cm(interp, &waiter, "set_exception", std::slice::from_ref(&exc))?;
            }
        }
    }
    if attr_truthy(interp, this, "_closing")?
        && attr_truthy(interp, this, "_called_connection_lost")?
    {
        return Ok(());
    }
    sa(interp, this, "_closing", Value::bool_(true))?;
    let lost = int_attr(interp, this, "_conn_lost")?;
    sa(interp, this, "_conn_lost", Value::int(lost + 1))?;
    for name in ["_write_fut", "_read_fut"] {
        let fut = ga(interp, this, name)?;
        if !fut.is_none() {
            cm(interp, &fut, "cancel", &[])?;
            sa(interp, this, name, Value::none())?;
        }
    }
    sa(interp, this, "_pending_write", Value::int(0))?;
    sa(interp, this, "_buffer", Value::none())?;
    let loop_val = ga(interp, this, "_loop")?;
    let cb = ga(interp, this, "_call_connection_lost")?;
    call_soon(interp, &loop_val, cb, vec![exc])
}

fn transport_call_connection_lost(
    interp: &mut Interpreter,
    this: &Value,
    exc: Value,
) -> Result<()> {
    if attr_truthy(interp, this, "_called_connection_lost")? {
        return Ok(());
    }
    let protocol = ga(interp, this, "_protocol")?;
    let lost = cm(interp, &protocol, "connection_lost", &[exc]).map(|_| ());
    let cleanup = (|| -> Result<()> {
        let sock = ga(interp, this, "_sock")?;
        if !ga_opt(interp, &sock, "shutdown")?.is_none() {
            let fd = cm(interp, &sock, "fileno", &[])?;
            if fd.as_int() != Some(-1) {
                cm(interp, &sock, "shutdown", &[Value::int(SHUT_RDWR)])?;
            }
        }
        cm(interp, &sock, "close", &[])?;
        sa(interp, this, "_sock", Value::none())?;
        let server = ga(interp, this, "_server")?;
        if !server.is_none() {
            if !ga_opt(interp, &server, "_detach")?.is_none() {
                cm(interp, &server, "_detach", &[])?;
            }
            sa(interp, this, "_server", Value::none())?;
        }
        sa(interp, this, "_called_connection_lost", Value::bool_(true))
    })();
    cleanup?;
    lost
}

fn transport_write_buffer_size(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let mut size = int_attr(interp, this, "_pending_write")?;
    let buffer = ga(interp, this, "_buffer")?;
    if !buffer.is_none() {
        size += len_of(interp, &buffer)?;
    }
    Ok(Value::int(size))
}

/// `protocols._feed_data_to_buffered_proto(proto, data)`.
fn feed_buffered_proto(interp: &mut Interpreter, proto: &Value, data: &[u8]) -> Result<()> {
    let mut data = data;
    while !data.is_empty() {
        let buf = cm(
            interp,
            proto,
            "get_buffer",
            &[Value::int(data.len() as i64)],
        )?;
        let (rc, offset, len) = crate::builtin_modules::_socket::extract_writable_buffer_pub(&buf)?;
        if len == 0 {
            return Err(PyError::named(
                "RuntimeError",
                "get_buffer() returned an empty buffer",
            ));
        }
        let n = len.min(data.len());
        rc.borrow_mut()[offset..offset + n].copy_from_slice(&data[..n]);
        cm(interp, proto, "buffer_updated", &[Value::int(n as i64)])?;
        data = &data[n..];
    }
    Ok(())
}

fn read_eof_received(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let protocol = ga(interp, this, "_protocol")?;
    let keep_open = match cm(interp, &protocol, "eof_received", &[]) {
        Ok(v) => v,
        Err(err) => {
            let exc = exc_of(interp, err)?;
            if asyncio_rt::is_base_fatal_error_val(interp, &exc) {
                return Err(PyError::raised(exc));
            }
            return transport_fatal_error(
                interp,
                this,
                exc,
                "Fatal error: protocol.eof_received() call failed.",
            );
        }
    };
    if !truthy(interp, &keep_open)? {
        cm(interp, this, "close", &[])?;
    }
    Ok(())
}

fn read_data_received(
    interp: &mut Interpreter,
    this: &Value,
    data: Value,
    length: i64,
) -> Result<()> {
    if attr_truthy(interp, this, "_paused")? {
        return sa(interp, this, "_pending_data_length", Value::int(length));
    }
    if length == 0 {
        return cm(interp, this, "_eof_received", &[]).map(|_| ());
    }
    let protocol = ga(interp, this, "_protocol")?;
    let buffered = module_attr(interp, "asyncio.protocols", "BufferedProtocol")?;
    if asyncio_rt::is_isinstance(interp, &protocol, &buffered) {
        let bytes = bytes_of(interp, &data)?;
        if let Err(err) = feed_buffered_proto(interp, &protocol, &bytes) {
            let exc = exc_of(interp, err)?;
            if asyncio_rt::is_base_fatal_error_val(interp, &exc) {
                return Err(PyError::raised(exc));
            }
            return transport_fatal_error(
                interp,
                this,
                exc,
                "Fatal error: protocol.buffer_updated() call failed.",
            );
        }
        return Ok(());
    }
    cm(interp, &protocol, "data_received", &[data]).map(|_| ())
}

enum Step {
    Done,
    Early,
}

fn read_loop_reading(interp: &mut Interpreter, this: &Value, fut: Value) -> Result<()> {
    let mut length: i64 = -1;
    let mut data = Value::none();
    let body = (|| -> Result<Step> {
        if !fut.is_none() {
            sa(interp, this, "_read_fut", Value::none())?;
            let done = cm(interp, &fut, "done", &[])?;
            if truthy(interp, &done)? {
                let res = cm(interp, &fut, "result", &[])?;
                length = res.as_int().unwrap_or(0);
                if length == 0 {
                    return Ok(Step::Early);
                }
                let buf = ga(interp, this, "_data")?;
                let (rc, offset, len) =
                    crate::builtin_modules::_socket::extract_writable_buffer_pub(&buf)?;
                let n = (length.max(0) as usize).min(len);
                data = Value::bytes(rc.borrow()[offset..offset + n].to_vec());
            } else {
                cm(interp, &fut, "cancel", &[])?;
            }
        }
        if attr_truthy(interp, this, "_closing")? {
            return Ok(Step::Early);
        }
        if !attr_truthy(interp, this, "_paused")? {
            let proactor = proactor_of(interp, this)?;
            let sock = ga(interp, this, "_sock")?;
            let buf = ga(interp, this, "_data")?;
            let read_fut = cm(interp, &proactor, "recv_into", &[sock, buf])?;
            sa(interp, this, "_read_fut", read_fut)?;
        }
        Ok(Step::Done)
    })();
    let handled = match body {
        Ok(Step::Done) => (|| -> Result<()> {
            if !attr_truthy(interp, this, "_paused")? {
                let read_fut = ga(interp, this, "_read_fut")?;
                let cb = ga(interp, this, "_loop_reading")?;
                cm(interp, &read_fut, "add_done_callback", &[cb])?;
            }
            Ok(())
        })(),
        Ok(Step::Early) => Ok(()),
        Err(err) => (|| -> Result<()> {
            let exc = exc_of(interp, err)?;
            if exc_is(interp, &exc, "ConnectionAbortedError") {
                if !attr_truthy(interp, this, "_closing")? {
                    transport_fatal_error(interp, this, exc, "Fatal read error on pipe transport")?;
                }
                Ok(())
            } else if exc_is(interp, &exc, "ConnectionResetError") {
                cm(interp, this, "_force_close", &[exc]).map(|_| ())
            } else if exc_is(interp, &exc, "OSError") {
                transport_fatal_error(interp, this, exc, "Fatal read error on pipe transport")
            } else if asyncio_rt::is_cancelled_error_val(interp, &exc) {
                if attr_truthy(interp, this, "_closing")? {
                    Ok(())
                } else {
                    Err(PyError::raised(exc))
                }
            } else {
                Err(PyError::raised(exc))
            }
        })(),
    };
    if length > -1 {
        cm(interp, this, "_data_received", &[data, Value::int(length)])?;
    }
    handled
}

fn write_write(interp: &mut Interpreter, this: &Value, data: Value) -> Result<()> {
    if !is_bytes_like_type(&data) {
        return Err(PyError::named(
            "TypeError",
            format!(
                "data argument must be a bytes-like object, not {}",
                value_type_name_str(&data)
            ),
        ));
    }
    if attr_truthy(interp, this, "_eof_written")? {
        return Err(PyError::named("RuntimeError", "write_eof() already called"));
    }
    if !ga_opt(interp, this, "_empty_waiter")?.is_none() {
        return Err(PyError::named(
            "RuntimeError",
            "unable to write; sendfile is in progress",
        ));
    }
    let bytes = bytes_of(interp, &data)?;
    if bytes.is_empty() {
        return Ok(());
    }
    let lost = int_attr(interp, this, "_conn_lost")?;
    if lost != 0 {
        if lost >= LOG_THRESHOLD_FOR_CONNLOST_WRITES {
            log(interp, "warning", "socket.send() raised exception.")?;
        }
        return sa(interp, this, "_conn_lost", Value::int(lost + 1));
    }
    if attr_is_none(interp, this, "_write_fut")? {
        let loop_writing = ga(interp, this, "_loop_writing")?;
        asyncio_rt::call_kw(interp, loop_writing, &[], &[("data", Value::bytes(bytes))])?;
        return Ok(());
    }
    let buffer = ga(interp, this, "_buffer")?;
    if !truthy(interp, &buffer)? {
        sa(
            interp,
            this,
            "_buffer",
            pyrust_builtins::bytearray::bytearray(bytes),
        )?;
    } else {
        cm(interp, &buffer, "extend", &[Value::bytes(bytes)])?;
    }
    crate::builtin_modules::asyncio::flow_control_maybe_pause(interp, this)
}

fn write_loop_writing(interp: &mut Interpreter, this: &Value, f: Value, data: Value) -> Result<()> {
    let body = (|| -> Result<()> {
        if !f.is_none()
            && attr_is_none(interp, this, "_write_fut")?
            && attr_truthy(interp, this, "_closing")?
        {
            return Ok(());
        }
        sa(interp, this, "_write_fut", Value::none())?;
        sa(interp, this, "_pending_write", Value::int(0))?;
        if !f.is_none() {
            cm(interp, &f, "result", &[])?;
        }
        let mut data = data;
        if data.is_none() {
            data = ga(interp, this, "_buffer")?;
            sa(interp, this, "_buffer", Value::none())?;
        }
        let loop_val = ga(interp, this, "_loop")?;
        if !truthy(interp, &data)? {
            if attr_truthy(interp, this, "_closing")? {
                let cb = ga(interp, this, "_call_connection_lost")?;
                call_soon(interp, &loop_val, cb, vec![Value::none()])?;
            }
            if attr_truthy(interp, this, "_eof_written")? {
                let sock = ga(interp, this, "_sock")?;
                cm(interp, &sock, "shutdown", &[Value::int(SHUT_WR)])?;
            }
            crate::builtin_modules::asyncio::flow_control_maybe_resume(interp, this)?;
        } else {
            let proactor = ga(interp, &loop_val, "_proactor")?;
            let sock = ga(interp, this, "_sock")?;
            let n = len_of(interp, &data)?;
            let write_fut = cm(interp, &proactor, "send", &[sock, data])?;
            sa(interp, this, "_write_fut", write_fut.clone())?;
            let cb = ga(interp, this, "_loop_writing")?;
            let done = cm(interp, &write_fut, "done", &[])?;
            if !truthy(interp, &done)? {
                sa(interp, this, "_pending_write", Value::int(n))?;
                cm(interp, &write_fut, "add_done_callback", &[cb])?;
                crate::builtin_modules::asyncio::flow_control_maybe_pause(interp, this)?;
            } else {
                cm(interp, &write_fut, "add_done_callback", &[cb])?;
            }
        }
        let waiter = ga_opt(interp, this, "_empty_waiter")?;
        if !waiter.is_none() && attr_is_none(interp, this, "_write_fut")? {
            cm(interp, &waiter, "set_result", &[Value::none()])?;
        }
        Ok(())
    })();
    match body {
        Ok(()) => Ok(()),
        Err(err) => {
            let exc = exc_of(interp, err)?;
            if exc_is(interp, &exc, "ConnectionResetError") {
                cm(interp, this, "_force_close", &[exc]).map(|_| ())
            } else if exc_is(interp, &exc, "OSError") {
                transport_fatal_error(interp, this, exc, "Fatal write error on pipe transport")
            } else {
                Err(PyError::raised(exc))
            }
        }
    }
}

fn datagram_sendto(interp: &mut Interpreter, this: &Value, data: Value, addr: Value) -> Result<()> {
    if !is_bytes_like_type(&data) {
        let class = ga(interp, &data, "__class__")?;
        let exc = call(
            interp,
            Value::py_class(
                lookup_exc_class("TypeError")
                    .ok_or_else(|| PyError::runtime("TypeError".to_string()))?,
            ),
            &[
                Value::string("data argument must be bytes-like object (%r)"),
                class,
            ],
        )?;
        return Err(PyError::raised(exc));
    }
    let bytes = bytes_of(interp, &data)?;
    if bytes.is_empty() {
        return Ok(());
    }
    let address = ga(interp, this, "_address")?;
    if !address.is_none()
        && !addr.is_none()
        && !crate::builtin_modules::mp_rt::py_eq(interp, addr.clone(), address.clone())?
    {
        let shown = call(
            interp,
            Value::builtin_function("str"),
            std::slice::from_ref(&address),
        )?;
        return Err(PyError::named(
            "ValueError",
            format!(
                "Invalid address: must be None or {}",
                shown.as_str().unwrap_or_default()
            ),
        ));
    }
    let lost = int_attr(interp, this, "_conn_lost")?;
    if lost != 0 && truthy(interp, &address)? {
        if lost >= LOG_THRESHOLD_FOR_CONNLOST_WRITES {
            log(interp, "warning", "socket.sendto() raised exception.")?;
        }
        return sa(interp, this, "_conn_lost", Value::int(lost + 1));
    }
    let n = bytes.len() as i64;
    let buffer = ga(interp, this, "_buffer")?;
    cm(
        interp,
        &buffer,
        "append",
        &[Value::tuple(vec![Value::bytes(bytes), addr])],
    )?;
    let size = int_attr(interp, this, "_buffer_size")?;
    sa(interp, this, "_buffer_size", Value::int(size + n))?;
    if attr_is_none(interp, this, "_write_fut")? {
        cm(interp, this, "_loop_writing", &[])?;
    }
    crate::builtin_modules::asyncio::flow_control_maybe_pause(interp, this)
}

fn datagram_loop_writing(interp: &mut Interpreter, this: &Value, fut: Value) -> Result<()> {
    let body = (|| -> Result<Step> {
        if int_attr(interp, this, "_conn_lost")? != 0 {
            return Ok(Step::Early);
        }
        sa(interp, this, "_write_fut", Value::none())?;
        if !fut.is_none() {
            cm(interp, &fut, "result", &[])?;
        }
        let buffer = ga(interp, this, "_buffer")?;
        let address = ga(interp, this, "_address")?;
        let lost = int_attr(interp, this, "_conn_lost")?;
        if !truthy(interp, &buffer)? || (lost != 0 && truthy(interp, &address)?) {
            if attr_truthy(interp, this, "_closing")? {
                let loop_val = ga(interp, this, "_loop")?;
                let cb = ga(interp, this, "_call_connection_lost")?;
                call_soon(interp, &loop_val, cb, vec![Value::none()])?;
            }
            return Ok(Step::Early);
        }
        let item = cm(interp, &buffer, "popleft", &[])?;
        let pair = item.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
        let (data, addr) = (
            pair.first().cloned().unwrap_or_else(Value::none),
            pair.get(1).cloned().unwrap_or_else(Value::none),
        );
        let n = len_of(interp, &data)?;
        let size = int_attr(interp, this, "_buffer_size")?;
        sa(interp, this, "_buffer_size", Value::int(size - n))?;
        let proactor = proactor_of(interp, this)?;
        let sock = ga(interp, this, "_sock")?;
        let write_fut = if address.is_none() {
            let sendto = ga(interp, &proactor, "sendto")?;
            asyncio_rt::call_kw(interp, sendto, &[sock, data], &[("addr", addr)])?
        } else {
            cm(interp, &proactor, "send", &[sock, data])?
        };
        sa(interp, this, "_write_fut", write_fut)?;
        Ok(Step::Done)
    })();
    match body {
        Ok(Step::Done) => {
            let write_fut = ga(interp, this, "_write_fut")?;
            let cb = ga(interp, this, "_loop_writing")?;
            cm(interp, &write_fut, "add_done_callback", &[cb])?;
            crate::builtin_modules::asyncio::flow_control_maybe_resume(interp, this)
        }
        Ok(Step::Early) => Ok(()),
        Err(err) => {
            let exc = exc_of(interp, err)?;
            if exc_is(interp, &exc, "OSError") {
                let protocol = ga(interp, this, "_protocol")?;
                cm(interp, &protocol, "error_received", &[exc]).map(|_| ())
            } else if exc_is(interp, &exc, "Exception") {
                transport_fatal_error(interp, this, exc, "Fatal write error on datagram transport")
            } else {
                Err(PyError::raised(exc))
            }
        }
    }
}

fn datagram_loop_reading(interp: &mut Interpreter, this: &Value, fut: Value) -> Result<()> {
    let mut data = Value::none();
    let mut addr = Value::none();
    let body = (|| -> Result<Step> {
        if int_attr(interp, this, "_conn_lost")? != 0 {
            return Ok(Step::Early);
        }
        sa(interp, this, "_read_fut", Value::none())?;
        let address = ga(interp, this, "_address")?;
        if !fut.is_none() {
            let res = cm(interp, &fut, "result", &[])?;
            if attr_truthy(interp, this, "_closing")? {
                data = Value::none();
                return Ok(Step::Early);
            }
            if address.is_none() {
                let pair = res.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
                data = pair.first().cloned().unwrap_or_else(Value::none);
                addr = pair.get(1).cloned().unwrap_or_else(Value::none);
            } else {
                data = res;
                addr = address.clone();
            }
        }
        if int_attr(interp, this, "_conn_lost")? != 0 {
            return Ok(Step::Early);
        }
        let proactor = proactor_of(interp, this)?;
        let sock = ga(interp, this, "_sock")?;
        let max_size = ga(interp, this, "max_size")?;
        let read_fut = if address.is_none() {
            cm(interp, &proactor, "recvfrom", &[sock, max_size])?
        } else {
            cm(interp, &proactor, "recv", &[sock, max_size])?
        };
        sa(interp, this, "_read_fut", read_fut)?;
        Ok(Step::Done)
    })();
    let handled = match body {
        Ok(Step::Done) => (|| -> Result<()> {
            let read_fut = ga(interp, this, "_read_fut")?;
            if !read_fut.is_none() {
                let cb = ga(interp, this, "_loop_reading")?;
                cm(interp, &read_fut, "add_done_callback", &[cb])?;
            }
            Ok(())
        })(),
        Ok(Step::Early) => Ok(()),
        Err(err) => (|| -> Result<()> {
            let exc = exc_of(interp, err)?;
            if exc_is(interp, &exc, "OSError") {
                let protocol = ga(interp, this, "_protocol")?;
                cm(interp, &protocol, "error_received", &[exc]).map(|_| ())
            } else if asyncio_rt::is_cancelled_error_val(interp, &exc) {
                if attr_truthy(interp, this, "_closing")? {
                    Ok(())
                } else {
                    Err(PyError::raised(exc))
                }
            } else {
                Err(PyError::raised(exc))
            }
        })(),
    };
    if truthy(interp, &data)? {
        let protocol = ga(interp, this, "_protocol")?;
        cm(interp, &protocol, "datagram_received", &[data, addr])?;
    }
    handled
}

// ── `BaseProactorEventLoop` helpers ──────────────────────────────────────────

/// What `BaseProactorEventLoop._start_serving()`'s accept loop closes over.
struct AcceptLoop {
    this: Value,
    protocol_factory: Value,
    sock: Value,
    sslcontext: Value,
    server: Value,
    ssl_handshake_timeout: Value,
    ssl_shutdown_timeout: Value,
}

/// `BaseProactorEventLoop._start_serving()`'s nested `loop(f=None)`.
fn accept_loop_step(
    interp: &mut Interpreter,
    st: &AcceptLoop,
    f: Value,
    again: &Value,
) -> Result<()> {
    let AcceptLoop {
        this,
        protocol_factory,
        sock,
        sslcontext,
        server,
        ssl_handshake_timeout,
        ssl_shutdown_timeout,
    } = st;
    let body = (|| -> Result<Value> {
        if !f.is_none() {
            let res = cm(interp, &f, "result", &[])?;
            let pair = res.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
            let conn = pair.first().cloned().unwrap_or_else(Value::none);
            let addr = pair.get(1).cloned().unwrap_or_else(Value::none);
            let debug = cm(interp, this, "get_debug", &[])?;
            if truthy(interp, &debug)? {
                let logger = module_attr(interp, "asyncio.log", "logger")?;
                cm(
                    interp,
                    &logger,
                    "debug",
                    &[
                        Value::string("%r got a new connection from %r: %r"),
                        server.clone(),
                        addr.clone(),
                        conn.clone(),
                    ],
                )?;
            }
            let protocol = call(interp, protocol_factory.clone(), &[])?;
            let extra = asyncio_rt::make_py_dict(&[("peername", addr)]);
            if sslcontext.is_none() {
                let make = ga(interp, this, "_make_socket_transport")?;
                asyncio_rt::call_kw(
                    interp,
                    make,
                    &[conn, protocol],
                    &[("extra", extra), ("server", server.clone())],
                )?;
            } else {
                let make = ga(interp, this, "_make_ssl_transport")?;
                asyncio_rt::call_kw(
                    interp,
                    make,
                    &[conn, protocol, sslcontext.clone()],
                    &[
                        ("server_side", Value::bool_(true)),
                        ("extra", extra),
                        ("server", server.clone()),
                        ("ssl_handshake_timeout", ssl_handshake_timeout.clone()),
                        ("ssl_shutdown_timeout", ssl_shutdown_timeout.clone()),
                    ],
                )?;
            }
        }
        let closed = cm(interp, this, "is_closed", &[])?;
        if truthy(interp, &closed)? {
            return Ok(Value::none());
        }
        let proactor = ga(interp, this, "_proactor")?;
        cm(interp, &proactor, "accept", std::slice::from_ref(sock))
    })();
    match body {
        Ok(fut) if fut.is_none() => Ok(()),
        Ok(fut) => {
            let fd = cm(interp, sock, "fileno", &[])?;
            let futures = ga(interp, this, "_accept_futures")?;
            crate::builtin_modules::operator::setitem_value(interp, futures, fd, fut.clone())?;
            cm(
                interp,
                &fut,
                "add_done_callback",
                std::slice::from_ref(again),
            )?;
            Ok(())
        }
        Err(err) => {
            let exc = exc_of(interp, err)?;
            if exc_is(interp, &exc, "OSError") {
                let fd = cm(interp, sock, "fileno", &[])?;
                if fd.as_int() != Some(-1) {
                    let trsock = module_attr(interp, "asyncio.trsock", "TransportSocket")?;
                    let wrapped = call(interp, trsock, std::slice::from_ref(sock))?;
                    let context = asyncio_rt::make_py_dict(&[
                        ("message", Value::string("Accept failed on a socket")),
                        ("exception", exc),
                        ("socket", wrapped),
                    ]);
                    cm(interp, this, "call_exception_handler", &[context])?;
                    cm(interp, sock, "close", &[])?;
                } else {
                    let debug = cm(interp, this, "get_debug", &[])?;
                    if truthy(interp, &debug)? {
                        let logger = module_attr(interp, "asyncio.log", "logger")?;
                        let log_debug = ga(interp, &logger, "debug")?;
                        asyncio_rt::call_kw(
                            interp,
                            log_debug,
                            &[Value::string("Accept failed on socket %r"), sock.clone()],
                            &[("exc_info", Value::bool_(true))],
                        )?;
                    }
                }
                Ok(())
            } else if asyncio_rt::is_cancelled_error_val(interp, &exc) {
                cm(interp, sock, "close", &[]).map(|_| ())
            } else {
                Err(PyError::raised(exc))
            }
        }
    }
}

/// `asyncio.exceptions.SendfileNotAvailableError("not a regular file")`.
fn not_a_regular_file(interp: &mut Interpreter) -> PyError {
    match asyncio_rt::asyncio_attr(interp, "SendfileNotAvailableError")
        .and_then(|cls| call(interp, cls, &[Value::string("not a regular file")]))
    {
        Ok(exc) => PyError::raised(exc),
        Err(e) => e,
    }
}

/// The running state of `BaseProactorEventLoop._sock_sendfile_native()`.
struct SendfileLoop {
    this: Value,
    sock: Value,
    file: Value,
    offset: i64,
    end_pos: i64,
    blocksize: i64,
    total_sent: i64,
}

impl SendfileLoop {
    /// The `finally: if total_sent > 0: file.seek(offset)` clause.
    fn finish(&self, interp: &mut Interpreter) -> Result<()> {
        if self.total_sent > 0 {
            cm(interp, &self.file, "seek", &[Value::int(self.offset)])?;
        }
        Ok(())
    }

    fn step(mut self, interp: &mut Interpreter) -> Result<Flow> {
        self.blocksize = self.blocksize.min(self.end_pos - self.offset);
        if self.blocksize <= 0 {
            self.finish(interp)?;
            return Ok(Flow::Return(Value::int(self.total_sent)));
        }
        let started = (|| -> Result<Value> {
            let proactor = ga(interp, &self.this, "_proactor")?;
            cm(
                interp,
                &proactor,
                "sendfile",
                &[
                    self.sock.clone(),
                    self.file.clone(),
                    Value::int(self.offset),
                    Value::int(self.blocksize),
                ],
            )
        })();
        let aw = match started {
            Ok(aw) => aw,
            Err(err) => {
                self.finish(interp)?;
                return Err(err);
            }
        };
        Ok(Flow::Await(
            aw,
            Box::new(move |interp, res| {
                if let Err(err) = res {
                    self.finish(interp)?;
                    return Err(err);
                }
                self.offset += self.blocksize;
                self.total_sent += self.blocksize;
                self.step(interp)
            }),
        ))
    }
}

/// `BaseProactorEventLoop._sock_sendfile_native()` up to its loop.
fn sock_sendfile_start(
    interp: &mut Interpreter,
    this: Value,
    sock: Value,
    file: Value,
    offset: Value,
    count: Value,
) -> Result<Flow> {
    let fileno = match cm(interp, &file, "fileno", &[]) {
        Ok(fd) => fd,
        Err(err) => {
            let exc = exc_of(interp, err)?;
            let unsupported = module_attr(interp, "io", "UnsupportedOperation")?;
            if exc_is(interp, &exc, "AttributeError")
                || asyncio_rt::is_isinstance(interp, &exc, &unsupported)
            {
                return Err(not_a_regular_file(interp));
            }
            return Err(PyError::raised(exc));
        }
    };
    let fstat = module_attr(interp, "os", "fstat")?;
    let fsize = match call(interp, fstat, &[fileno]).and_then(|st| ga(interp, &st, "st_size")) {
        Ok(size) => size.as_int().unwrap_or(0),
        Err(err) => {
            let exc = exc_of(interp, err)?;
            if exc_is(interp, &exc, "OSError") {
                return Err(not_a_regular_file(interp));
            }
            return Err(PyError::raised(exc));
        }
    };
    let count = if truthy(interp, &count)? {
        count.as_int()
    } else {
        None
    };
    let offset = offset.as_int().unwrap_or(0);
    let blocksize = count.unwrap_or(fsize);
    if blocksize == 0 {
        return Ok(Flow::Return(Value::int(0)));
    }
    let end_pos = match count {
        Some(count) => (offset + count).min(fsize),
        None => fsize,
    };
    SendfileLoop {
        this,
        sock,
        file,
        offset: offset.min(fsize),
        end_pos,
        blocksize: blocksize.min(0xffff_ffff),
        total_sent: 0,
    }
    .step(interp)
}

/// Register `proactor` with the native loop engine so `run_once` polls it.
fn attach_proactor(loop_val: &Value, proactor: &Value) {
    #[cfg(windows)]
    crate::builtin_modules::asyncio_rt::io_engine::set_loop_proactor(
        loop_val,
        Some(proactor.clone()),
    );
    #[cfg(not(windows))]
    let _ = (loop_val, proactor);
}

fn detach_proactor(loop_val: &Value) {
    #[cfg(windows)]
    crate::builtin_modules::asyncio_rt::io_engine::set_loop_proactor(loop_val, None);
    #[cfg(not(windows))]
    let _ = loop_val;
}

// ── Module ───────────────────────────────────────────────────────────────────

pyrust_module! {
    fn _set_socket_extra(transport: PyValue, sock: PyValue) -> Result<Value> {
        set_socket_extra(_interp, &transport.0, &sock.0)?;
        Ok(Value::none())
    }

    #[native_state(ClosureState)]
    class _NativeClosure {
        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            let f = with_state(self_val.0, |st| Ok(Rc::clone(&st.f)))?;
            f(_interp, args)
        }
    }

    class _ProactorBasePipeTransport {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            r#loop: PyValue,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] server: OptValueRef<'_>,
        ) -> Result<Value> {
            pipe_init(
                _interp, self_val.0, r#loop.0, sock.0, protocol.0, opt(waiter), opt(extra), opt(server),
            )?;
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            transport_repr(_interp, self_val.0)
        }

        fn _set_extra(#[positional_only] self_val: PyValueRef<'_>, sock: PyValue) -> Result<Value> {
            let _ = _interp;
            crate::builtin_modules::asyncio::transport_extra_set(self_val.0, "pipe", sock.0)?;
            Ok(Value::none())
        }

        fn set_protocol(#[positional_only] self_val: PyValueRef<'_>, protocol: PyValue) -> Result<Value> {
            sa(_interp, self_val.0, "_protocol", protocol.0)?;
            Ok(Value::none())
        }

        fn get_protocol(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            ga(_interp, self_val.0, "_protocol")
        }

        fn is_closing(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            ga(_interp, self_val.0, "_closing")
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            transport_close(_interp, self_val.0)?;
            Ok(Value::none())
        }

        fn __del__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let sock = ga_opt(_interp, self_val.0, "_sock")?;
            if !sock.is_none() {
                let shown = repr_of(_interp, self_val.0)?;
                resource_warning(_interp, format!("unclosed transport {shown}"), self_val.0)?;
                cm(_interp, &sock, "close", &[])?;
            }
            Ok(Value::none())
        }

        fn _fatal_error(
            #[positional_only] self_val: PyValueRef<'_>,
            exc: PyValue,
            #[default(OptionalArg::Omitted)] message: OptValueRef<'_>,
        ) -> Result<Value> {
            let message = message
                .as_value()
                .and_then(|m| m.as_str().map(str::to_string))
                .unwrap_or_else(|| "Fatal error on pipe transport".to_string());
            transport_fatal_error(_interp, self_val.0, exc.0, &message)?;
            Ok(Value::none())
        }

        fn _force_close(#[positional_only] self_val: PyValueRef<'_>, exc: PyValue) -> Result<Value> {
            transport_force_close(_interp, self_val.0, exc.0)?;
            Ok(Value::none())
        }

        fn _call_connection_lost(#[positional_only] self_val: PyValueRef<'_>, exc: PyValue) -> Result<Value> {
            transport_call_connection_lost(_interp, self_val.0, exc.0)?;
            Ok(Value::none())
        }

        fn get_write_buffer_size(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            transport_write_buffer_size(_interp, self_val.0)
        }
    }

    class _ProactorReadPipeTransport {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            r#loop: PyValue,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] server: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] buffer_size: OptValueRef<'_>,
        ) -> Result<Value> {
            let size = buffer_size.as_value().cloned().unwrap_or_else(|| Value::int(65536));
            // `super().__init__(...)` continues into
            // `_ProactorBaseWritePipeTransport` for duplex pipes.
            let base_write =
                module_attr(_interp, "asyncio.proactor_events", "_ProactorBaseWritePipeTransport")?;
            let write_side = asyncio_rt::is_isinstance(_interp, self_val.0, &base_write);
            read_pipe_init(
                _interp, self_val.0, r#loop.0, sock.0, protocol.0, opt(waiter), opt(extra), opt(server),
                size, write_side,
            )?;
            Ok(Value::none())
        }

        fn is_reading(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let reading = !attr_truthy(_interp, self_val.0, "_paused")?
                && !attr_truthy(_interp, self_val.0, "_closing")?;
            Ok(Value::bool_(reading))
        }

        fn pause_reading(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            if attr_truthy(_interp, self_val.0, "_closing")? || attr_truthy(_interp, self_val.0, "_paused")? {
                return Ok(Value::none());
            }
            sa(_interp, self_val.0, "_paused", Value::bool_(true))?;
            Ok(Value::none())
        }

        fn resume_reading(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let this = self_val.0;
            if attr_truthy(_interp, this, "_closing")? || !attr_truthy(_interp, this, "_paused")? {
                return Ok(Value::none());
            }
            sa(_interp, this, "_paused", Value::bool_(false))?;
            let loop_val = ga(_interp, this, "_loop")?;
            if attr_is_none(_interp, this, "_read_fut")? {
                let cb = ga(_interp, this, "_loop_reading")?;
                call_soon(_interp, &loop_val, cb, vec![Value::none()])?;
            }
            let length = int_attr(_interp, this, "_pending_data_length")?;
            sa(_interp, this, "_pending_data_length", Value::int(-1))?;
            if length > -1 {
                let buf = ga(_interp, this, "_data")?;
                let (rc, offset, len) = crate::builtin_modules::_socket::extract_writable_buffer_pub(&buf)?;
                let n = (length as usize).min(len);
                let chunk = pyrust_builtins::bytearray::bytearray(rc.borrow()[offset..offset + n].to_vec());
                let cb = ga(_interp, this, "_data_received")?;
                call_soon(_interp, &loop_val, cb, vec![chunk, Value::int(length)])?;
            }
            Ok(Value::none())
        }

        fn _eof_received(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            read_eof_received(_interp, self_val.0)?;
            Ok(Value::none())
        }

        fn _data_received(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
            length: PyValue,
        ) -> Result<Value> {
            let n = length.0.as_int().unwrap_or(0);
            read_data_received(_interp, self_val.0, data.0, n)?;
            Ok(Value::none())
        }

        fn _loop_reading(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] fut: OptValueRef<'_>,
        ) -> Result<Value> {
            read_loop_reading(_interp, self_val.0, opt(fut))?;
            Ok(Value::none())
        }
    }

    class _ProactorBaseWritePipeTransport {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            r#loop: PyValue,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] server: OptValueRef<'_>,
        ) -> Result<Value> {
            write_pipe_init(
                _interp, self_val.0, r#loop.0, sock.0, protocol.0, opt(waiter), opt(extra), opt(server),
            )?;
            Ok(Value::none())
        }

        fn write(#[positional_only] self_val: PyValueRef<'_>, data: PyValue) -> Result<Value> {
            write_write(_interp, self_val.0, data.0)?;
            Ok(Value::none())
        }

        fn _loop_writing(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] f: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] data: OptValueRef<'_>,
        ) -> Result<Value> {
            write_loop_writing(_interp, self_val.0, opt(f), opt(data))?;
            Ok(Value::none())
        }

        fn can_write_eof(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(true))
        }

        fn write_eof(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            cm(_interp, self_val.0, "close", &[])?;
            Ok(Value::none())
        }

        fn abort(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            cm(_interp, self_val.0, "_force_close", &[Value::none()])?;
            Ok(Value::none())
        }

        fn _make_empty_waiter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let this = self_val.0;
            if !ga_opt(_interp, this, "_empty_waiter")?.is_none() {
                return Err(PyError::named("RuntimeError", "Empty waiter is already set"));
            }
            let loop_val = ga(_interp, this, "_loop")?;
            let waiter = cm(_interp, &loop_val, "create_future", &[])?;
            sa(_interp, this, "_empty_waiter", waiter.clone())?;
            if attr_is_none(_interp, this, "_write_fut")? {
                cm(_interp, &waiter, "set_result", &[Value::none()])?;
            }
            Ok(waiter)
        }

        fn _reset_empty_waiter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            sa(_interp, self_val.0, "_empty_waiter", Value::none())?;
            Ok(Value::none())
        }
    }

    class _ProactorWritePipeTransport {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            r#loop: PyValue,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] server: OptValueRef<'_>,
        ) -> Result<Value> {
            let this = self_val.0;
            write_pipe_init(
                _interp, this, r#loop.0, sock.0, protocol.0, opt(waiter), opt(extra), opt(server),
            )?;
            let proactor = proactor_of(_interp, this)?;
            let sock = ga(_interp, this, "_sock")?;
            let read_fut = cm(_interp, &proactor, "recv", &[sock, Value::int(16)])?;
            sa(_interp, this, "_read_fut", read_fut.clone())?;
            let cb = ga(_interp, this, "_pipe_closed")?;
            cm(_interp, &read_fut, "add_done_callback", &[cb])?;
            Ok(Value::none())
        }

        fn _pipe_closed(#[positional_only] self_val: PyValueRef<'_>, fut: PyValue) -> Result<Value> {
            let this = self_val.0;
            let cancelled = cm(_interp, &fut.0, "cancelled", &[])?;
            if truthy(_interp, &cancelled)? {
                return Ok(Value::none());
            }
            cm(_interp, &fut.0, "result", &[])?;
            if attr_truthy(_interp, this, "_closing")? {
                return Ok(Value::none());
            }
            sa(_interp, this, "_read_fut", Value::none())?;
            if attr_is_none(_interp, this, "_write_fut")? {
                cm(_interp, this, "close", &[])?;
            } else {
                let exc = call(
                    _interp,
                    Value::py_class(lookup_exc_class("BrokenPipeError").ok_or_else(|| PyError::runtime("BrokenPipeError".to_string()))?),
                    &[],
                )?;
                cm(_interp, this, "_force_close", &[exc])?;
            }
            Ok(Value::none())
        }
    }

    class _ProactorDatagramTransport {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            r#loop: PyValue,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] address: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
        ) -> Result<Value> {
            let this = self_val.0;
            sa(_interp, this, "_address", opt(address))?;
            sa(_interp, this, "_empty_waiter", Value::none())?;
            sa(_interp, this, "_buffer_size", Value::int(0))?;
            let loop_val = r#loop.0;
            pipe_init(
                _interp, this, loop_val.clone(), sock.0, protocol.0, opt(waiter), opt(extra), Value::none(),
            )?;
            let deque = module_attr(_interp, "collections", "deque")?;
            let buffer = call(_interp, deque, &[])?;
            sa(_interp, this, "_buffer", buffer)?;
            let reading = ga(_interp, this, "_loop_reading")?;
            call_soon(_interp, &loop_val, reading, Vec::new())?;
            Ok(Value::none())
        }

        fn _set_extra(#[positional_only] self_val: PyValueRef<'_>, sock: PyValue) -> Result<Value> {
            set_socket_extra(_interp, self_val.0, &sock.0)?;
            Ok(Value::none())
        }

        fn get_write_buffer_size(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            ga(_interp, self_val.0, "_buffer_size")
        }

        fn abort(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            cm(_interp, self_val.0, "_force_close", &[Value::none()])?;
            Ok(Value::none())
        }

        fn sendto(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyValue,
            #[default(OptionalArg::Omitted)] addr: OptValueRef<'_>,
        ) -> Result<Value> {
            datagram_sendto(_interp, self_val.0, data.0, opt(addr))?;
            Ok(Value::none())
        }

        fn _loop_writing(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] fut: OptValueRef<'_>,
        ) -> Result<Value> {
            datagram_loop_writing(_interp, self_val.0, opt(fut))?;
            Ok(Value::none())
        }

        fn _loop_reading(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] fut: OptValueRef<'_>,
        ) -> Result<Value> {
            datagram_loop_reading(_interp, self_val.0, opt(fut))?;
            Ok(Value::none())
        }
    }

    class _ProactorDuplexPipeTransport {
        fn can_write_eof(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(false))
        }

        fn write_eof(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named("NotImplementedError", String::new()))
        }
    }

    class _ProactorSocketTransport {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            r#loop: PyValue,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] server: OptValueRef<'_>,
        ) -> Result<Value> {
            let sock_val = sock.0;
            read_pipe_init(
                _interp, self_val.0, r#loop.0, sock_val.clone(), protocol.0, opt(waiter), opt(extra),
                opt(server), Value::int(65536), true,
            )?;
            set_nodelay(_interp, &sock_val)?;
            Ok(Value::none())
        }

        fn _set_extra(#[positional_only] self_val: PyValueRef<'_>, sock: PyValue) -> Result<Value> {
            set_socket_extra(_interp, self_val.0, &sock.0)?;
            Ok(Value::none())
        }

        fn can_write_eof(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(true))
        }

        fn write_eof(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let this = self_val.0;
            if attr_truthy(_interp, this, "_closing")? || attr_truthy(_interp, this, "_eof_written")? {
                return Ok(Value::none());
            }
            sa(_interp, this, "_eof_written", Value::bool_(true))?;
            if attr_is_none(_interp, this, "_write_fut")? {
                let sock = ga(_interp, this, "_sock")?;
                cm(_interp, &sock, "shutdown", &[Value::int(SHUT_WR)])?;
            }
            Ok(Value::none())
        }
    }

    class BaseProactorEventLoop {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, proactor: PyValue) -> Result<Value> {
            let this = self_val.0;
            let base = asyncio_rt::asyncio_attr(_interp, "BaseEventLoop")?;
            let init = ga(_interp, &base, "__init__")?;
            call(_interp, init, std::slice::from_ref(this))?;
            let proactor = proactor.0;
            let class = ga(_interp, &proactor, "__class__")?;
            let name = ga(_interp, &class, "__name__")?;
            let logger = module_attr(_interp, "asyncio.log", "logger")?;
            cm(_interp, &logger, "debug", &[Value::string("Using proactor: %s"), name])?;
            sa(_interp, this, "_proactor", proactor.clone())?;
            sa(_interp, this, "_selector", proactor.clone())?;
            sa(_interp, this, "_self_reading_future", Value::none())?;
            sa(_interp, this, "_accept_futures", asyncio_rt::make_py_dict(&[]))?;
            cm(_interp, &proactor, "set_loop", std::slice::from_ref(this))?;
            attach_proactor(this, &proactor);
            Ok(Value::none())
        }

        fn _make_socket_transport(
            #[positional_only] self_val: PyValueRef<'_>,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] server: OptValueRef<'_>,
        ) -> Result<Value> {
            let cls = module_attr(_interp, "asyncio.proactor_events", "_ProactorSocketTransport")?;
            call(
                _interp,
                cls,
                &[self_val.0.clone(), sock.0, protocol.0, opt(waiter), opt(extra), opt(server)],
            )
        }

        fn _make_datagram_transport(
            #[positional_only] self_val: PyValueRef<'_>,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] address: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
        ) -> Result<Value> {
            let cls = module_attr(_interp, "asyncio.proactor_events", "_ProactorDatagramTransport")?;
            call(
                _interp,
                cls,
                &[self_val.0.clone(), sock.0, protocol.0, opt(address), opt(waiter), opt(extra)],
            )
        }

        fn _make_duplex_pipe_transport(
            #[positional_only] self_val: PyValueRef<'_>,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
        ) -> Result<Value> {
            let cls = module_attr(_interp, "asyncio.proactor_events", "_ProactorDuplexPipeTransport")?;
            call(_interp, cls, &[self_val.0.clone(), sock.0, protocol.0, opt(waiter), opt(extra)])
        }

        fn _make_read_pipe_transport(
            #[positional_only] self_val: PyValueRef<'_>,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
        ) -> Result<Value> {
            let cls = module_attr(_interp, "asyncio.proactor_events", "_ProactorReadPipeTransport")?;
            call(_interp, cls, &[self_val.0.clone(), sock.0, protocol.0, opt(waiter), opt(extra)])
        }

        fn _make_write_pipe_transport(
            #[positional_only] self_val: PyValueRef<'_>,
            sock: PyValue,
            protocol: PyValue,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
        ) -> Result<Value> {
            let cls = module_attr(_interp, "asyncio.proactor_events", "_ProactorWritePipeTransport")?;
            call(_interp, cls, &[self_val.0.clone(), sock.0, protocol.0, opt(waiter), opt(extra)])
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let this = self_val.0;
            let running = cm(_interp, this, "is_running", &[])?;
            if truthy(_interp, &running)? {
                return Err(PyError::named("RuntimeError", "Cannot close a running event loop"));
            }
            let closed = cm(_interp, this, "is_closed", &[])?;
            if truthy(_interp, &closed)? {
                return Ok(Value::none());
            }
            cm(_interp, this, "_stop_accept_futures", &[])?;
            cm(_interp, this, "_close_self_pipe", &[])?;
            let proactor = ga(_interp, this, "_proactor")?;
            if !proactor.is_none() {
                cm(_interp, &proactor, "close", &[])?;
            }
            detach_proactor(this);
            sa(_interp, this, "_proactor", Value::none())?;
            sa(_interp, this, "_selector", Value::none())?;
            let base = asyncio_rt::asyncio_attr(_interp, "BaseEventLoop")?;
            let close = ga(_interp, &base, "close")?;
            call(_interp, close, std::slice::from_ref(this))
        }

        fn sock_recv(#[positional_only] self_val: PyValueRef<'_>, sock: PyValue, n: PyValue) -> Result<Value> {
            let _ = _interp;
            let this = self_val.0.clone();
            await_coroutine(move |interp| {
                let proactor = ga(interp, &this, "_proactor")?;
                cm(interp, &proactor, "recv", &[sock.0, n.0])
            })
        }

        fn sock_recv_into(#[positional_only] self_val: PyValueRef<'_>, sock: PyValue, buf: PyValue) -> Result<Value> {
            let _ = _interp;
            let this = self_val.0.clone();
            await_coroutine(move |interp| {
                let proactor = ga(interp, &this, "_proactor")?;
                cm(interp, &proactor, "recv_into", &[sock.0, buf.0])
            })
        }

        fn sock_recvfrom(#[positional_only] self_val: PyValueRef<'_>, sock: PyValue, bufsize: PyValue) -> Result<Value> {
            let _ = _interp;
            let this = self_val.0.clone();
            await_coroutine(move |interp| {
                let proactor = ga(interp, &this, "_proactor")?;
                cm(interp, &proactor, "recvfrom", &[sock.0, bufsize.0])
            })
        }

        fn sock_recvfrom_into(
            #[positional_only] self_val: PyValueRef<'_>,
            sock: PyValue,
            buf: PyValue,
            #[default(OptionalArg::Omitted)] nbytes: OptValueRef<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            let this = self_val.0.clone();
            let nbytes = opt(nbytes);
            await_coroutine(move |interp| {
                let mut nbytes = nbytes;
                if !truthy(interp, &nbytes)? {
                    nbytes = Value::int(len_of(interp, &buf.0)?);
                }
                let proactor = ga(interp, &this, "_proactor")?;
                cm(interp, &proactor, "recvfrom_into", &[sock.0, buf.0, nbytes])
            })
        }

        fn sock_sendall(#[positional_only] self_val: PyValueRef<'_>, sock: PyValue, data: PyValue) -> Result<Value> {
            let _ = _interp;
            let this = self_val.0.clone();
            await_coroutine(move |interp| {
                let proactor = ga(interp, &this, "_proactor")?;
                cm(interp, &proactor, "send", &[sock.0, data.0])
            })
        }

        fn sock_sendto(
            #[positional_only] self_val: PyValueRef<'_>,
            sock: PyValue,
            data: PyValue,
            address: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            let this = self_val.0.clone();
            await_coroutine(move |interp| {
                let proactor = ga(interp, &this, "_proactor")?;
                cm(interp, &proactor, "sendto", &[sock.0, data.0, Value::int(0), address.0])
            })
        }

        fn sock_connect(#[positional_only] self_val: PyValueRef<'_>, sock: PyValue, address: PyValue) -> Result<Value> {
            let _ = _interp;
            let this = self_val.0.clone();
            await_coroutine(move |interp| {
                let proactor = ga(interp, &this, "_proactor")?;
                cm(interp, &proactor, "connect", &[sock.0, address.0])
            })
        }

        fn sock_accept(#[positional_only] self_val: PyValueRef<'_>, sock: PyValue) -> Result<Value> {
            let _ = _interp;
            let this = self_val.0.clone();
            await_coroutine(move |interp| {
                let proactor = ga(interp, &this, "_proactor")?;
                cm(interp, &proactor, "accept", &[sock.0])
            })
        }

        fn _start_serving(
            #[positional_only] self_val: PyValueRef<'_>,
            protocol_factory: PyValue,
            sock: PyValue,
            #[default(OptionalArg::Omitted)] sslcontext: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] server: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] backlog: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] ssl_handshake_timeout: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] ssl_shutdown_timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let _ = backlog;
            let state = AcceptLoop {
                this: self_val.0.clone(),
                protocol_factory: protocol_factory.0,
                sock: sock.0,
                sslcontext: opt(sslcontext),
                server: opt(server),
                ssl_handshake_timeout: opt(ssl_handshake_timeout),
                ssl_shutdown_timeout: opt(ssl_shutdown_timeout),
            };
            let slot: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
            let slot_in = Rc::clone(&slot);
            let step = make_closure(_interp, move |interp, args| {
                let again = slot_in.borrow().clone().unwrap_or_else(Value::none);
                let f = args.first().cloned().unwrap_or_else(Value::none);
                accept_loop_step(interp, &state, f, &again)?;
                Ok(Value::none())
            })?;
            *slot.borrow_mut() = Some(step.clone());
            call_soon(_interp, self_val.0, step, Vec::new())?;
            Ok(Value::none())
        }

        fn _make_ssl_transport(
            #[positional_only] self_val: PyValueRef<'_>,
            rawsock: PyValue,
            protocol: PyValue,
            sslcontext: PyValue,
            #[default(OptionalArg::Omitted)] waiter: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] server_side: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] server_hostname: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] server: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] ssl_handshake_timeout: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] ssl_shutdown_timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            let this = self_val.0;
            let ssl_protocol_cls = module_attr(_interp, "asyncio.sslproto", "SSLProtocol")?;
            let server_side = server_side.as_value().cloned().unwrap_or_else(|| Value::bool_(false));
            let ssl_protocol = asyncio_rt::call_kw(
                _interp,
                ssl_protocol_cls,
                &[this.clone(), protocol.0, sslcontext.0, opt(waiter), server_side, opt(server_hostname)],
                &[
                    ("ssl_handshake_timeout", opt(ssl_handshake_timeout)),
                    ("ssl_shutdown_timeout", opt(ssl_shutdown_timeout)),
                ],
            )?;
            let cls = module_attr(_interp, "asyncio.proactor_events", "_ProactorSocketTransport")?;
            asyncio_rt::call_kw(
                _interp,
                cls,
                &[this.clone(), rawsock.0, ssl_protocol.clone()],
                &[("extra", opt(extra)), ("server", opt(server))],
            )?;
            ga(_interp, &ssl_protocol, "_app_transport")
        }

        fn _sock_sendfile_native(
            #[positional_only] self_val: PyValueRef<'_>,
            sock: PyValue,
            file: PyValue,
            offset: PyValue,
            count: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            let this = self_val.0.clone();
            let (sock, file, offset, count) = (sock.0, file.0, offset.0, count.0);
            coroutine(move |interp| sock_sendfile_start(interp, this, sock, file, offset, count))
        }

        fn _sendfile_native(
            #[positional_only] self_val: PyValueRef<'_>,
            transp: PyValue,
            file: PyValue,
            offset: PyValue,
            count: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            let this = self_val.0.clone();
            let (transp, file, offset, count) = (transp.0, file.0, offset.0, count.0);
            coroutine(move |interp| {
                let reading = cm(interp, &transp, "is_reading", &[])?;
                let resume_reading = truthy(interp, &reading)?;
                cm(interp, &transp, "pause_reading", &[])?;
                let waiter = cm(interp, &transp, "_make_empty_waiter", &[])?;
                Ok(Flow::Await(
                    waiter,
                    Box::new(move |interp, res| {
                        res?;
                        let sock = ga(interp, &transp, "_sock")?;
                        let sendfile = ga(interp, &this, "sock_sendfile")?;
                        let sent = asyncio_rt::call_kw(
                            interp,
                            sendfile,
                            &[sock, file, offset, count],
                            &[("fallback", Value::bool_(false))],
                        );
                        let finish = move |interp: &mut Interpreter| -> Result<()> {
                            cm(interp, &transp, "_reset_empty_waiter", &[])?;
                            if resume_reading {
                                cm(interp, &transp, "resume_reading", &[])?;
                            }
                            Ok(())
                        };
                        let aw = match sent {
                            Ok(aw) => aw,
                            Err(err) => {
                                finish(interp)?;
                                return Err(err);
                            }
                        };
                        Ok(Flow::Await(
                            aw,
                            Box::new(move |interp, res| {
                                finish(interp)?;
                                res.map(Flow::Return)
                            }),
                        ))
                    }),
                ))
            })
        }

        fn _close_self_pipe(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let this = self_val.0;
            let reading = ga_opt(_interp, this, "_self_reading_future")?;
            if !reading.is_none() {
                cm(_interp, &reading, "cancel", &[])?;
                sa(_interp, this, "_self_reading_future", Value::none())?;
            }
            // PyRust wakes proactor loops through the completion port, so
            // the self-pipe exists only once `_make_self_pipe()` ran.
            let ssock = ga_opt(_interp, this, "_ssock")?;
            if ssock.is_none() {
                return Ok(Value::none());
            }
            cm(_interp, &ssock, "close", &[])?;
            sa(_interp, this, "_ssock", Value::none())?;
            let csock = ga_opt(_interp, this, "_csock")?;
            if !csock.is_none() {
                cm(_interp, &csock, "close", &[])?;
            }
            sa(_interp, this, "_csock", Value::none())?;
            let fds = ga_opt(_interp, this, "_internal_fds")?.as_int().unwrap_or(1);
            sa(_interp, this, "_internal_fds", Value::int(fds - 1))?;
            Ok(Value::none())
        }

        fn _make_self_pipe(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let this = self_val.0;
            let socketpair = module_attr(_interp, "socket", "socketpair")?;
            let pair = call(_interp, socketpair, &[])?;
            let socks = _interp.collect_iterable(&pair)?;
            let [ssock, csock] = socks.as_slice() else {
                return Err(PyError::runtime("socketpair() did not return a pair".to_string()));
            };
            cm(_interp, ssock, "setblocking", &[Value::bool_(false)])?;
            cm(_interp, csock, "setblocking", &[Value::bool_(false)])?;
            sa(_interp, this, "_ssock", ssock.clone())?;
            sa(_interp, this, "_csock", csock.clone())?;
            let fds = ga_opt(_interp, this, "_internal_fds")?.as_int().unwrap_or(0);
            sa(_interp, this, "_internal_fds", Value::int(fds + 1))?;
            Ok(Value::none())
        }

        fn _loop_self_reading(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] f: OptValueRef<'_>,
        ) -> Result<Value> {
            let this = self_val.0;
            let f = opt(f);
            let started = (|| -> Result<Option<Value>> {
                if !f.is_none() {
                    cm(_interp, &f, "result", &[])?;
                }
                let current = ga_opt(_interp, this, "_self_reading_future")?;
                let same = (current.is_none() && f.is_none()) || asyncio_rt::same_object(&current, &f);
                if !same {
                    return Ok(None);
                }
                let proactor = ga(_interp, this, "_proactor")?;
                let ssock = ga(_interp, this, "_ssock")?;
                Ok(Some(cm(_interp, &proactor, "recv", &[ssock, Value::int(4096)])?))
            })();
            match started {
                Ok(None) => Ok(Value::none()),
                Ok(Some(fut)) => {
                    sa(_interp, this, "_self_reading_future", fut.clone())?;
                    let cb = ga(_interp, this, "_loop_self_reading")?;
                    cm(_interp, &fut, "add_done_callback", &[cb])?;
                    Ok(Value::none())
                }
                Err(err) => {
                    let exc = exc_of(_interp, err)?;
                    if asyncio_rt::is_cancelled_error_val(_interp, &exc) {
                        return Ok(Value::none());
                    }
                    if asyncio_rt::is_base_fatal_error_val(_interp, &exc) {
                        return Err(PyError::raised(exc));
                    }
                    let context = asyncio_rt::make_py_dict(&[
                        ("message", Value::string("Error on reading from the event loop self pipe")),
                        ("exception", exc),
                        ("loop", this.clone()),
                    ]);
                    cm(_interp, this, "call_exception_handler", &[context])?;
                    Ok(Value::none())
                }
            }
        }

        fn _write_to_self(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let this = self_val.0;
            let csock = ga_opt(_interp, this, "_csock")?;
            if csock.is_none() {
                // No self-pipe: wake the loop through its completion port.
                if let Some(waker) = asyncio_rt::io_engine::loop_waker(this) {
                    waker.wake();
                }
                return Ok(Value::none());
            }
            if let Err(err) = cm(_interp, &csock, "send", &[Value::bytes(vec![0])]) {
                let exc = exc_of(_interp, err)?;
                if !exc_is(_interp, &exc, "OSError") {
                    return Err(PyError::raised(exc));
                }
                let debug = cm(_interp, this, "get_debug", &[])?;
                if truthy(_interp, &debug)? {
                    let logger = module_attr(_interp, "asyncio.log", "logger")?;
                    let log_debug = ga(_interp, &logger, "debug")?;
                    asyncio_rt::call_kw(
                        _interp,
                        log_debug,
                        &[Value::string("Fail to write a null byte into the self-pipe socket")],
                        &[("exc_info", Value::bool_(true))],
                    )?;
                }
            }
            Ok(Value::none())
        }

        fn _process_events(#[positional_only] _self: PyValueRef<'_>, _event_list: PyValue) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }

        fn _stop_accept_futures(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let futures = ga(_interp, self_val.0, "_accept_futures")?;
            let values = cm(_interp, &futures, "values", &[])?;
            for fut in _interp.collect_iterable(&values)? {
                cm(_interp, &fut, "cancel", &[])?;
            }
            cm(_interp, &futures, "clear", &[])?;
            Ok(Value::none())
        }

        fn _stop_serving(#[positional_only] self_val: PyValueRef<'_>, sock: PyValue) -> Result<Value> {
            let this = self_val.0;
            let futures = ga(_interp, this, "_accept_futures")?;
            let fd = cm(_interp, &sock.0, "fileno", &[])?;
            let future = cm(_interp, &futures, "pop", &[fd, Value::none()])?;
            if !future.is_none() {
                cm(_interp, &future, "cancel", &[])?;
            }
            let proactor = ga(_interp, this, "_proactor")?;
            cm(_interp, &proactor, "_stop_serving", std::slice::from_ref(&sock.0))?;
            cm(_interp, &sock.0, "close", &[])?;
            Ok(Value::none())
        }
    }
}

/// Link the classes to their `asyncio` bases, hide the helper class and
/// bind the module references CPython's module imports.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let flow = asyncio_class(interp, "_FlowControlMixin")?;
    let base_transport = asyncio_class(interp, "BaseTransport")?;
    let read_transport = asyncio_class(interp, "ReadTransport")?;
    let write_transport = asyncio_class(interp, "WriteTransport")?;
    let transport = asyncio_class(interp, "Transport")?;
    let datagram_transport = asyncio_class(interp, "DatagramTransport")?;
    let base_event_loop = asyncio_class(interp, "BaseEventLoop")?;

    let base = class_rc(module, "_ProactorBasePipeTransport")?;
    let read = class_rc(module, "_ProactorReadPipeTransport")?;
    let base_write = class_rc(module, "_ProactorBaseWritePipeTransport")?;
    let write = class_rc(module, "_ProactorWritePipeTransport")?;
    let datagram = class_rc(module, "_ProactorDatagramTransport")?;
    let duplex = class_rc(module, "_ProactorDuplexPipeTransport")?;
    let socket = class_rc(module, "_ProactorSocketTransport")?;
    let event_loop = class_rc(module, "BaseProactorEventLoop")?;

    let doc = |text: &str| ("__doc__", Value::string(text));
    finish_class(
        &base,
        vec![flow, base_transport],
        vec![doc("Base class for pipe and socket transports.")],
    );
    finish_class(
        &read,
        vec![Rc::clone(&base), read_transport],
        vec![doc("Transport for read pipes.")],
    );
    finish_class(
        &base_write,
        vec![Rc::clone(&base), write_transport],
        vec![
            doc("Transport for write pipes."),
            ("_start_tls_compatible", Value::bool_(true)),
        ],
    );
    finish_class(
        &write,
        vec![Rc::clone(&base_write)],
        vec![("__doc__", Value::none())],
    );
    finish_class(
        &datagram,
        vec![Rc::clone(&base), datagram_transport],
        vec![
            ("__doc__", Value::none()),
            ("max_size", Value::int(256 * 1024)),
        ],
    );
    finish_class(
        &duplex,
        vec![
            Rc::clone(&read),
            Rc::clone(&base_write),
            Rc::clone(&transport),
        ],
        vec![doc("Transport for duplex pipes.")],
    );
    let sendfile_mode = module_attr(interp, "asyncio.constants", "_SendfileMode")
        .and_then(|mode| ga(interp, &mode, "TRY_NATIVE"))
        .unwrap_or_else(|_| Value::none());
    finish_class(
        &socket,
        vec![read, base_write, transport],
        vec![
            doc("Transport for connected sockets."),
            ("_sendfile_compatible", sendfile_mode),
        ],
    );
    finish_class(
        &event_loop,
        vec![base_event_loop],
        vec![("__doc__", Value::none())],
    );

    let closure = class_rc(module, "_NativeClosure")?;
    CLOSURE_CLASS.with(|c| *c.borrow_mut() = Some(closure));
    module.borrow_mut().remove_attr("_NativeClosure");

    bind_module_refs(
        interp,
        module,
        &[
            ("io", "io"),
            ("os", "os"),
            ("socket", "socket"),
            ("warnings", "warnings"),
            ("signal", "signal"),
            ("threading", "threading"),
            ("collections", "collections"),
            ("base_events", "asyncio.base_events"),
            ("constants", "asyncio.constants"),
            ("futures", "asyncio.futures"),
            ("exceptions", "asyncio.exceptions"),
            ("protocols", "asyncio.protocols"),
            ("sslproto", "asyncio.sslproto"),
            ("transports", "asyncio.transports"),
            ("trsock", "asyncio.trsock"),
            ("logger", ""),
        ],
    );
    {
        let mut m = module.borrow_mut();
        m.insert_attr(
            "__all__".to_string(),
            Value::tuple(vec![Value::string("BaseProactorEventLoop")]),
        );
        m.insert_attr(
            "__doc__".to_string(),
            Value::string(
                "Event loop using a proactor and related classes.\n\nA proactor is a \
                 \"notify-on-completion\" multiplexer.  Currently a\nproactor is only \
                 implemented on Windows with IOCP.\n",
            ),
        );
    }
    let _ = ExpandedCallArg {
        name: None,
        value: Value::none(),
    };
    Ok(())
}
