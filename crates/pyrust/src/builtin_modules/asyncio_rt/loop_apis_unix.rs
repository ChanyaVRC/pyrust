//! Unix-flavoured `asyncio` APIs of CPython 3.12.3 (`unix_events.py`),
//! written natively (issue #3903): pipe transports, signal handlers,
//! `create_unix_connection` / `create_unix_server` and the `os.sendfile`
//! fast path of `sock_sendfile`.
//!
//! Everything is expressed through Python-level calls (`os`, `signal`,
//! `socket`, the loop's own `add_reader`/`add_writer`), so the module builds
//! on every platform; only the Unix event loop class exposes the methods.

use std::cell::RefCell;
use std::rc::Rc;
#[cfg(unix)]
use std::sync::atomic::{AtomicI32, Ordering};

use super::loop_apis::{
    builtin, call_builtin, is_would_block, raise_named, sendfile_unavailable, value_eq,
};
use crate::builtin_modules::asyncio_proactor_events::{
    call, cm, exc_is, exc_of, ga, ga_opt, make_closure, module_attr, repr_of, sa, truthy,
};
use crate::builtin_modules::asyncio_rt;
use crate::builtin_modules::contextlib::coroutine::{Flow, coroutine};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

fn os_call(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let f = module_attr(interp, "os", name)?;
    call(interp, f, args)
}

fn errno_of(interp: &mut Interpreter, exc: &Value) -> Option<i64> {
    ga_opt(interp, exc, "errno").ok().and_then(|v| v.as_int())
}

fn errno_const(interp: &mut Interpreter, name: &str) -> Result<i64> {
    Ok(module_attr(interp, "errno", name)?.as_int().unwrap_or(-1))
}

/// `loop.call_soon(<callable value>, *args)`.
fn call_soon_v(interp: &mut Interpreter, lp: &Value, cb: Value, args: &[Value]) -> Result<()> {
    let mut pos = Vec::with_capacity(args.len() + 1);
    pos.push(cb);
    pos.extend_from_slice(args);
    cm(interp, lp, "call_soon", &pos)?;
    Ok(())
}

/// `futures._set_result_unless_cancelled(waiter, None)` as a callable.
fn set_result_unless_cancelled(interp: &mut Interpreter, waiter: Value) -> Result<Value> {
    make_closure(interp, move |interp, _| {
        let cancelled = cm(interp, &waiter, "cancelled", &[])?;
        if !truthy(interp, &cancelled)? {
            cm(interp, &waiter, "set_result", &[Value::none()])?;
        }
        Ok(Value::none())
    })
}

fn mode_checks(interp: &mut Interpreter, fileno: &Value) -> Result<(bool, bool, bool)> {
    let st = os_call(interp, "fstat", std::slice::from_ref(fileno))?;
    let mode = ga(interp, &st, "st_mode")?;
    let stat = interp.load_module("stat")?;
    let mut out = [false; 3];
    for (i, f) in ["S_ISCHR", "S_ISFIFO", "S_ISSOCK"].iter().enumerate() {
        let func = ga(interp, &stat, f)?;
        let r = call(interp, func, std::slice::from_ref(&mode))?;
        out[i] = truthy(interp, &r)?;
    }
    Ok((out[0], out[1], out[2]))
}

fn dbg_log(
    interp: &mut Interpreter,
    lp: &Value,
    level: &str,
    fmt: &str,
    this: &Value,
) -> Result<()> {
    let debug = cm(interp, lp, "get_debug", &[])?;
    if truthy(interp, &debug)? {
        let logger = module_attr(interp, "asyncio.log", "logger")?;
        cm(interp, &logger, level, &[Value::string(fmt), this.clone()])?;
    }
    Ok(())
}

fn exc_errno_is(interp: &mut Interpreter, exc: &Value, name: &str) -> bool {
    match (errno_of(interp, exc), errno_const(interp, name)) {
        (Some(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn is_oserror(interp: &mut Interpreter, exc: &Value) -> bool {
    exc_is(interp, exc, "OSError")
}

fn attr_truthy_v(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let v = ga(interp, obj, name)?;
    truthy(interp, &v)
}

// -- read pipe transport ------------------------------------------------------

pub(crate) fn urt_init(
    interp: &mut Interpreter,
    this: &Value,
    lp: Value,
    pipe: Value,
    protocol: Value,
    waiter: Value,
) -> Result<()> {
    sa(interp, this, "_loop", lp.clone())?;
    sa(interp, this, "_pipe", pipe.clone())?;
    let fileno = cm(interp, &pipe, "fileno", &[])?;
    sa(interp, this, "_fileno", fileno.clone())?;
    sa(interp, this, "_protocol", protocol.clone())?;
    sa(interp, this, "_closing", Value::bool_(false))?;
    sa(interp, this, "_paused", Value::bool_(false))?;
    let (ischr, isfifo, issock) = mode_checks(interp, &fileno)?;
    if !(ischr || isfifo || issock) {
        sa(interp, this, "_pipe", Value::none())?;
        sa(interp, this, "_fileno", Value::none())?;
        sa(interp, this, "_protocol", Value::none())?;
        return Err(raise_named(
            "ValueError",
            "Pipe transport is for pipes/sockets only.".to_string(),
        ));
    }
    os_call(
        interp,
        "set_blocking",
        &[fileno.clone(), Value::bool_(false)],
    )?;
    let made = ga(interp, &protocol, "connection_made")?;
    call_soon_v(interp, &lp, made, std::slice::from_ref(this))?;
    let add_reader = ga(interp, this, "_add_reader")?;
    let read_ready = ga(interp, this, "_read_ready")?;
    call_soon_v(interp, &lp, add_reader, &[fileno, read_ready])?;
    if !waiter.is_none() {
        let cb = set_result_unless_cancelled(interp, waiter)?;
        call_soon_v(interp, &lp, cb, &[])?;
    }
    Ok(())
}

pub(crate) fn urt_is_reading(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let paused = ga(interp, this, "_paused")?;
    let closing = ga(interp, this, "_closing")?;
    Ok(!truthy(interp, &paused)? && !truthy(interp, &closing)?)
}

pub(crate) fn urt_add_reader(
    interp: &mut Interpreter,
    this: &Value,
    fd: Value,
    callback: Value,
) -> Result<()> {
    if !urt_is_reading(interp, this)? {
        return Ok(());
    }
    let lp = ga(interp, this, "_loop")?;
    cm(interp, &lp, "add_reader", &[fd, callback])?;
    Ok(())
}

pub(crate) fn pipe_repr(interp: &mut Interpreter, this: &Value) -> Result<String> {
    let cls = ga(interp, this, "__class__")?;
    let name = ga(interp, &cls, "__name__")?;
    let mut info = vec![name.as_str().unwrap_or_default().to_string()];
    let pipe = ga(interp, this, "_pipe")?;
    let closing = attr_truthy_v(interp, this, "_closing")?;
    if pipe.is_none() {
        info.push("closed".to_string());
    } else if closing {
        info.push("closing".to_string());
    }
    let fileno = ga(interp, this, "_fileno")?;
    info.push(format!("fd={}", repr_of(interp, &fileno)?));
    Ok(format!("<{}>", info.join(" ")))
}

fn urt_fatal_error(
    interp: &mut Interpreter,
    this: &Value,
    exc: Value,
    message: &str,
) -> Result<()> {
    let lp = ga(interp, this, "_loop")?;
    if is_oserror(interp, &exc) && exc_errno_is(interp, &exc, "EIO") {
        dbg_log(interp, &lp, "debug", &format!("%r: {message}"), this)?;
    } else {
        let proto = ga(interp, this, "_protocol")?;
        let ctx = asyncio_rt::make_py_dict(&[
            ("message", Value::string(message)),
            ("exception", exc.clone()),
            ("transport", this.clone()),
            ("protocol", proto),
        ]);
        cm(interp, &lp, "call_exception_handler", &[ctx])?;
    }
    pipe_close(interp, this, exc, false)
}

pub(crate) fn urt_read_ready(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let fileno = ga(interp, this, "_fileno")?;
    let max_size = ga(interp, this, "max_size")?;
    match os_call(interp, "read", &[fileno.clone(), max_size]) {
        Ok(data) => {
            let proto = ga(interp, this, "_protocol")?;
            if truthy(interp, &data)? {
                cm(interp, &proto, "data_received", &[data])?;
            } else {
                let lp = ga(interp, this, "_loop")?;
                dbg_log(interp, &lp, "info", "%r was closed by peer", this)?;
                sa(interp, this, "_closing", Value::bool_(true))?;
                cm(interp, &lp, "remove_reader", &[fileno])?;
                let eof = ga(interp, &proto, "eof_received")?;
                call_soon_v(interp, &lp, eof, &[])?;
                let lost = ga(interp, this, "_call_connection_lost")?;
                call_soon_v(interp, &lp, lost, &[Value::none()])?;
            }
            Ok(())
        }
        Err(e) => {
            let ev = exc_of(interp, e)?;
            if is_would_block(interp, &ev) {
                return Ok(());
            }
            if is_oserror(interp, &ev) {
                return urt_fatal_error(interp, this, ev, "Fatal read error on pipe transport");
            }
            Err(PyError::raised(ev))
        }
    }
}

pub(crate) fn urt_pause_reading(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if !urt_is_reading(interp, this)? {
        return Ok(());
    }
    sa(interp, this, "_paused", Value::bool_(true))?;
    let lp = ga(interp, this, "_loop")?;
    let fileno = ga(interp, this, "_fileno")?;
    cm(interp, &lp, "remove_reader", &[fileno])?;
    dbg_log(interp, &lp, "debug", "%r pauses reading", this)
}

pub(crate) fn urt_resume_reading(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let closing = attr_truthy_v(interp, this, "_closing")?;
    let paused = attr_truthy_v(interp, this, "_paused")?;
    if closing || !paused {
        return Ok(());
    }
    sa(interp, this, "_paused", Value::bool_(false))?;
    let lp = ga(interp, this, "_loop")?;
    let fileno = ga(interp, this, "_fileno")?;
    let rr = ga(interp, this, "_read_ready")?;
    cm(interp, &lp, "add_reader", &[fileno, rr])?;
    dbg_log(interp, &lp, "debug", "%r resumes reading", this)
}

/// `_close(exc)` of both pipe transports (`writer` also drops the buffer).
pub(crate) fn pipe_close(
    interp: &mut Interpreter,
    this: &Value,
    exc: Value,
    writer: bool,
) -> Result<()> {
    sa(interp, this, "_closing", Value::bool_(true))?;
    let lp = ga(interp, this, "_loop")?;
    let fileno = ga(interp, this, "_fileno")?;
    if writer {
        let buf = ga(interp, this, "_buffer")?;
        if truthy(interp, &buf)? {
            cm(interp, &lp, "remove_writer", std::slice::from_ref(&fileno))?;
        }
        cm(interp, &buf, "clear", &[])?;
    }
    cm(interp, &lp, "remove_reader", &[fileno])?;
    let lost = ga(interp, this, "_call_connection_lost")?;
    call_soon_v(interp, &lp, lost, &[exc])
}

pub(crate) fn pipe_call_connection_lost(
    interp: &mut Interpreter,
    this: &Value,
    exc: Value,
) -> Result<()> {
    let proto = ga(interp, this, "_protocol")?;
    let res = cm(interp, &proto, "connection_lost", &[exc]);
    let pipe = ga(interp, this, "_pipe")?;
    let closed = if pipe.is_none() {
        Ok(Value::none())
    } else {
        cm(interp, &pipe, "close", &[])
    };
    sa(interp, this, "_pipe", Value::none())?;
    sa(interp, this, "_protocol", Value::none())?;
    sa(interp, this, "_loop", Value::none())?;
    res?;
    closed?;
    Ok(())
}

// -- write pipe transport -----------------------------------------------------

pub(crate) fn uwt_init(
    interp: &mut Interpreter,
    this: &Value,
    lp: Value,
    pipe: Value,
    protocol: Value,
    waiter: Value,
) -> Result<()> {
    sa(interp, this, "_pipe", pipe.clone())?;
    let fileno = cm(interp, &pipe, "fileno", &[])?;
    sa(interp, this, "_fileno", fileno.clone())?;
    sa(interp, this, "_protocol", protocol.clone())?;
    let buf = call_builtin(interp, "bytearray", &[])?;
    sa(interp, this, "_buffer", buf)?;
    sa(interp, this, "_conn_lost", Value::int(0))?;
    sa(interp, this, "_closing", Value::bool_(false))?;
    let (ischr, isfifo, issock) = mode_checks(interp, &fileno)?;
    if !(ischr || isfifo || issock) {
        sa(interp, this, "_pipe", Value::none())?;
        sa(interp, this, "_fileno", Value::none())?;
        sa(interp, this, "_protocol", Value::none())?;
        return Err(raise_named(
            "ValueError",
            "Pipe transport is only for pipes, sockets and character devices".to_string(),
        ));
    }
    os_call(
        interp,
        "set_blocking",
        &[fileno.clone(), Value::bool_(false)],
    )?;
    let made = ga(interp, &protocol, "connection_made")?;
    call_soon_v(interp, &lp, made, std::slice::from_ref(this))?;
    if issock || isfifo {
        let add_reader = ga(interp, &lp, "add_reader")?;
        let rr = ga(interp, this, "_read_ready")?;
        call_soon_v(interp, &lp, add_reader, &[fileno, rr])?;
    }
    if !waiter.is_none() {
        let cb = set_result_unless_cancelled(interp, waiter)?;
        call_soon_v(interp, &lp, cb, &[])?;
    }
    Ok(())
}

pub(crate) fn uwt_read_ready(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let lp = ga(interp, this, "_loop")?;
    dbg_log(interp, &lp, "info", "%r was closed by peer", this)?;
    let buf = ga(interp, this, "_buffer")?;
    if truthy(interp, &buf)? {
        let exc = call_builtin(interp, "BrokenPipeError", &[])?;
        pipe_close(interp, this, exc, true)
    } else {
        pipe_close(interp, this, Value::none(), true)
    }
}

fn uwt_fatal_error(
    interp: &mut Interpreter,
    this: &Value,
    exc: Value,
    message: &str,
) -> Result<()> {
    let lp = ga(interp, this, "_loop")?;
    if is_oserror(interp, &exc) {
        dbg_log(interp, &lp, "debug", &format!("%r: {message}"), this)?;
    } else {
        let proto = ga(interp, this, "_protocol")?;
        let ctx = asyncio_rt::make_py_dict(&[
            ("message", Value::string(message)),
            ("exception", exc.clone()),
            ("transport", this.clone()),
            ("protocol", proto),
        ]);
        cm(interp, &lp, "call_exception_handler", &[ctx])?;
    }
    pipe_close(interp, this, exc, true)
}

pub(crate) fn uwt_write(interp: &mut Interpreter, this: &Value, data: Value) -> Result<()> {
    let ba = builtin(interp, "bytearray")?;
    let bytes = builtin(interp, "bytes")?;
    let mv = builtin(interp, "memoryview")?;
    let is_ok = asyncio_rt::is_isinstance(interp, &data, &bytes)
        || asyncio_rt::is_isinstance(interp, &data, &ba)
        || asyncio_rt::is_isinstance(interp, &data, &mv);
    if !is_ok {
        let r = repr_of(interp, &data)?;
        return Err(raise_named("AssertionError", r));
    }
    let mut data = data;
    if asyncio_rt::is_isinstance(interp, &data, &ba) {
        data = call(interp, mv.clone(), std::slice::from_ref(&data))?;
    }
    if !truthy(interp, &data)? {
        return Ok(());
    }
    let lp = ga(interp, this, "_loop")?;
    let conn_lost = ga(interp, this, "_conn_lost")?.as_int().unwrap_or(0);
    let closing = attr_truthy_v(interp, this, "_closing")?;
    if conn_lost != 0 || closing {
        if conn_lost >= 5 {
            let logger = module_attr(interp, "asyncio.log", "logger")?;
            cm(
                interp,
                &logger,
                "warning",
                &[Value::string(
                    "pipe closed by peer or os.write(pipe, data) raised exception.",
                )],
            )?;
        }
        sa(interp, this, "_conn_lost", Value::int(conn_lost + 1))?;
        return Ok(());
    }
    let buf = ga(interp, this, "_buffer")?;
    let fileno = ga(interp, this, "_fileno")?;
    if !truthy(interp, &buf)? {
        let n = match os_call(interp, "write", &[fileno.clone(), data.clone()]) {
            Ok(n) => n.as_int().unwrap_or(0),
            Err(e) => {
                let ev = exc_of(interp, e)?;
                if is_would_block(interp, &ev) {
                    0
                } else if exc_is(interp, &ev, "SystemExit")
                    || exc_is(interp, &ev, "KeyboardInterrupt")
                {
                    return Err(PyError::raised(ev));
                } else {
                    sa(interp, this, "_conn_lost", Value::int(conn_lost + 1))?;
                    return uwt_fatal_error(
                        interp,
                        this,
                        ev,
                        "Fatal write error on pipe transport",
                    );
                }
            }
        };
        let total = call_builtin(interp, "len", std::slice::from_ref(&data))?
            .as_int()
            .unwrap_or(0);
        if n == total {
            return Ok(());
        } else if n > 0 {
            let mv_data = call(interp, mv, std::slice::from_ref(&data))?;
            let slice = call_builtin(interp, "slice", &[Value::int(n), Value::none()])?;
            let getitem = module_attr(interp, "operator", "getitem")?;
            data = call(interp, getitem, &[mv_data, slice])?;
        }
        let wr = ga(interp, this, "_write_ready")?;
        cm(interp, &lp, "add_writer", &[fileno, wr])?;
    }
    let iadd = module_attr(interp, "operator", "iadd")?;
    call(interp, iadd, &[buf, data])?;
    cm(interp, this, "_maybe_pause_protocol", &[])?;
    Ok(())
}

pub(crate) fn uwt_write_ready(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let buf = ga(interp, this, "_buffer")?;
    if !truthy(interp, &buf)? {
        return Err(raise_named(
            "AssertionError",
            "Data should not be empty".to_string(),
        ));
    }
    let lp = ga(interp, this, "_loop")?;
    let fileno = ga(interp, this, "_fileno")?;
    match os_call(interp, "write", &[fileno.clone(), buf.clone()]) {
        Err(e) => {
            let ev = exc_of(interp, e)?;
            if is_would_block(interp, &ev) {
                return Ok(());
            }
            if exc_is(interp, &ev, "SystemExit") || exc_is(interp, &ev, "KeyboardInterrupt") {
                return Err(PyError::raised(ev));
            }
            cm(interp, &buf, "clear", &[])?;
            let lost = ga(interp, this, "_conn_lost")?.as_int().unwrap_or(0);
            sa(interp, this, "_conn_lost", Value::int(lost + 1))?;
            cm(interp, &lp, "remove_writer", &[fileno])?;
            uwt_fatal_error(interp, this, ev, "Fatal write error on pipe transport")
        }
        Ok(n) => {
            let n = n.as_int().unwrap_or(0);
            let total = call_builtin(interp, "len", std::slice::from_ref(&buf))?
                .as_int()
                .unwrap_or(0);
            if n == total {
                cm(interp, &buf, "clear", &[])?;
                cm(interp, &lp, "remove_writer", std::slice::from_ref(&fileno))?;
                cm(interp, this, "_maybe_resume_protocol", &[])?;
                if attr_truthy_v(interp, this, "_closing")? {
                    cm(interp, &lp, "remove_reader", &[fileno])?;
                    pipe_call_connection_lost(interp, this, Value::none())?;
                }
            } else if n > 0 {
                let slice = call_builtin(interp, "slice", &[Value::none(), Value::int(n)])?;
                let delitem = module_attr(interp, "operator", "delitem")?;
                call(interp, delitem, &[buf, slice])?;
            }
            Ok(())
        }
    }
}

pub(crate) fn uwt_write_eof(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if attr_truthy_v(interp, this, "_closing")? {
        return Ok(());
    }
    let pipe = ga(interp, this, "_pipe")?;
    if pipe.is_none() {
        return Err(raise_named("AssertionError", String::new()));
    }
    sa(interp, this, "_closing", Value::bool_(true))?;
    let buf = ga(interp, this, "_buffer")?;
    if !truthy(interp, &buf)? {
        let lp = ga(interp, this, "_loop")?;
        let fileno = ga(interp, this, "_fileno")?;
        cm(interp, &lp, "remove_reader", &[fileno])?;
        let lost = ga(interp, this, "_call_connection_lost")?;
        call_soon_v(interp, &lp, lost, &[Value::none()])?;
    }
    Ok(())
}

// -- connect_read_pipe / connect_write_pipe -----------------------------------

/// `BaseEventLoop.connect_read_pipe` / `connect_write_pipe`.
pub(crate) fn connect_pipe(
    this: Value,
    protocol_factory: Value,
    pipe: Value,
    write: bool,
) -> Result<Value> {
    coroutine(move |interp| {
        let protocol = call(interp, protocol_factory, &[])?;
        let waiter = cm(interp, &this, "create_future", &[])?;
        let make = if write {
            "_make_write_pipe_transport"
        } else {
            "_make_read_pipe_transport"
        };
        let transport = cm(
            interp,
            &this,
            make,
            &[pipe.clone(), protocol.clone(), waiter.clone()],
        )?;
        let transport_err = transport.clone();
        Ok(Flow::Await(
            waiter,
            Box::new(move |interp, res| {
                if let Err(e) = res {
                    let _ = cm(interp, &transport_err, "close", &[]);
                    return Err(e);
                }
                let debug = cm(interp, &this, "get_debug", &[])?;
                if truthy(interp, &debug)? {
                    let fileno = cm(interp, &pipe, "fileno", &[])?;
                    let logger = module_attr(interp, "asyncio.log", "logger")?;
                    let kind = if write { "Write" } else { "Read" };
                    cm(
                        interp,
                        &logger,
                        "debug",
                        &[
                            Value::string(format!("{kind} pipe %r connected: (%r, %r)")),
                            fileno,
                            transport.clone(),
                            protocol.clone(),
                        ],
                    )?;
                }
                Ok(Flow::Return(Value::tuple(vec![transport, protocol])))
            }),
        ))
    })
}

// -- signals --------------------------------------------------------------------

#[cfg(unix)]
static SIGNAL_WAKEUP_FD: AtomicI32 = AtomicI32::new(-1);

#[cfg(unix)]
extern "C" fn asyncio_signal_trampoline(sig: libc::c_int) {
    let fd = SIGNAL_WAKEUP_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let byte = [sig as u8];
        // SAFETY: `libc::write` is async-signal-safe and `byte` is a 1-byte
        // stack buffer; `fd` is a non-blocking socket fd cleared before close.
        unsafe {
            let _ = libc::write(fd, byte.as_ptr().cast(), 1);
        }
    }
}

#[cfg(unix)]
fn install_posix_signal(signum: i64) -> std::io::Result<()> {
    // SAFETY: `sigaction` with our async-signal-safe trampoline and `SA_RESTART`.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = asyncio_signal_trampoline as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = libc::SA_RESTART;
        if libc::sigaction(signum as libc::c_int, &sa, std::ptr::null_mut()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(unix)]
fn restore_posix_signal(signum: i64) -> std::io::Result<()> {
    // SAFETY: restoring `SIG_DFL` via `sigaction`.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = libc::SIG_DFL;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = 0;
        if libc::sigaction(signum as libc::c_int, &sa, std::ptr::null_mut()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

fn to_i64_int(interp: &mut Interpreter, v: &Value) -> Result<i64> {
    if let Some(n) = v.as_int() {
        return Ok(n);
    }
    Ok(call_builtin(interp, "int", std::slice::from_ref(v))?
        .as_int()
        .unwrap_or(0))
}

fn loop_signal_handlers(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let v = ga_opt(interp, this, "_signal_handlers")?;
    if v.is_none() {
        let d = call_builtin(interp, "dict", &[])?;
        sa(interp, this, "_signal_handlers", d.clone())?;
        Ok(d)
    } else {
        Ok(v)
    }
}

/// `_make_self_pipe()`, done lazily on the first signal handler.
fn ensure_self_pipe(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let csock = ga_opt(interp, this, "_csock")?;
    if !csock.is_none() {
        return Ok(csock);
    }
    let socketpair = module_attr(interp, "socket", "socketpair")?;
    let pair = call(interp, socketpair, &[])?;
    let (ssock, csock) = match pair.kind() {
        ValueKind::Tuple(t) if t.len() == 2 => (t[0].clone(), t[1].clone()),
        _ => return Err(PyError::runtime("socketpair() failed".to_string())),
    };
    cm(interp, &ssock, "setblocking", &[Value::bool_(false)])?;
    cm(interp, &csock, "setblocking", &[Value::bool_(false)])?;
    sa(interp, this, "_ssock", ssock.clone())?;
    sa(interp, this, "_csock", csock.clone())?;
    let this_cb = this.clone();
    let ssock_cb = ssock.clone();
    let reader = make_closure(interp, move |interp, _| {
        loop {
            match cm(interp, &ssock_cb, "recv", &[Value::int(4096)]) {
                Ok(data) => {
                    if !truthy(interp, &data)? {
                        break;
                    }
                    let nums = call_builtin(interp, "list", &[data])?;
                    if let ValueKind::List(items) = nums.kind() {
                        for n in items.iter() {
                            if n.as_int().unwrap_or(0) != 0 {
                                handle_signal(interp, &this_cb, n.clone())?;
                            }
                        }
                    }
                }
                Err(e) => {
                    let ev = exc_of(interp, e)?;
                    if is_would_block(interp, &ev) {
                        break;
                    }
                    return Err(PyError::raised(ev));
                }
            }
        }
        Ok(Value::none())
    })?;
    let fd = cm(interp, &ssock, "fileno", &[])?;
    cm(interp, this, "add_reader", &[fd, reader])?;
    Ok(csock)
}

fn close_self_pipe(interp: &mut Interpreter, this: &Value) -> Result<()> {
    #[cfg(unix)]
    SIGNAL_WAKEUP_FD.store(-1, Ordering::Release);
    let ssock = ga_opt(interp, this, "_ssock")?;
    if ssock.is_none() {
        return Ok(());
    }
    let csock = ga_opt(interp, this, "_csock")?;
    let fd = cm(interp, &ssock, "fileno", &[])?;
    if fd.as_int() != Some(-1) {
        let _ = cm(interp, this, "remove_reader", &[fd]);
    }
    cm(interp, &ssock, "close", &[])?;
    if !csock.is_none() {
        cm(interp, &csock, "close", &[])?;
    }
    sa(interp, this, "_ssock", Value::none())?;
    sa(interp, this, "_csock", Value::none())?;
    Ok(())
}

fn handle_signal(interp: &mut Interpreter, this: &Value, sig: Value) -> Result<()> {
    let handlers = loop_signal_handlers(interp, this)?;
    let handle = cm(interp, &handlers, "get", std::slice::from_ref(&sig))?;
    if handle.is_none() {
        return Ok(());
    }
    let cancelled = cm(interp, &handle, "cancelled", &[])?;
    if truthy(interp, &cancelled)? {
        cm(interp, this, "remove_signal_handler", &[sig])?;
    } else {
        let run = ga(interp, &handle, "_run")?;
        cm(interp, this, "call_soon", &[run])?;
    }
    Ok(())
}

fn check_signal(interp: &mut Interpreter, sig: &Value) -> Result<i64> {
    let int_cls = builtin(interp, "int")?;
    if !asyncio_rt::is_isinstance(interp, sig, &int_cls) {
        let r = repr_of(interp, sig)?;
        return Err(raise_named(
            "TypeError",
            format!("sig must be an int, not {r}"),
        ));
    }
    let valid_fn = module_attr(interp, "signal", "valid_signals")?;
    let valid = call(interp, valid_fn, &[])?;
    let present = cm(interp, &valid, "__contains__", std::slice::from_ref(sig))?;
    if !truthy(interp, &present)? {
        let r = repr_of(interp, sig)?;
        return Err(raise_named(
            "ValueError",
            format!("invalid signal number {r}"),
        ));
    }
    to_i64_int(interp, sig)
}

pub(crate) fn add_signal_handler(
    interp: &mut Interpreter,
    this: &Value,
    sig: Value,
    callback: Value,
    args: Vec<Value>,
) -> Result<()> {
    let is_coro = {
        let iscoro = module_attr(interp, "asyncio.coroutines", "iscoroutine")?;
        let isfn = module_attr(interp, "asyncio.coroutines", "iscoroutinefunction")?;
        let a = call(interp, iscoro, std::slice::from_ref(&callback))?;
        let b = call(interp, isfn, std::slice::from_ref(&callback))?;
        truthy(interp, &a)? || truthy(interp, &b)?
    };
    if is_coro {
        return Err(raise_named(
            "TypeError",
            "coroutines cannot be used with add_signal_handler()".to_string(),
        ));
    }
    let signum = check_signal(interp, &sig)?;
    asyncio_rt::io_engine::check_loop_open(this)?;
    let csock = ensure_self_pipe(interp, this)?;
    let set_wakeup = module_attr(interp, "signal", "set_wakeup_fd")?;
    let fd = cm(interp, &csock, "fileno", &[])?;
    let fd_num = to_i64_int(interp, &fd)?;
    if let Err(e) = call(interp, set_wakeup, &[fd]) {
        let ev = exc_of(interp, e)?;
        if exc_is(interp, &ev, "ValueError") || exc_is(interp, &ev, "OSError") {
            let msg = call_builtin(interp, "str", &[ev])?;
            return Err(PyError::named(
                "RuntimeError",
                msg.as_str().unwrap_or_default().to_string(),
            ));
        }
        return Err(PyError::raised(ev));
    }
    #[cfg(unix)]
    SIGNAL_WAKEUP_FD.store(fd_num as i32, Ordering::Release);
    #[cfg(not(unix))]
    let _ = fd_num;
    let handle_cls = asyncio_rt::asyncio_attr(interp, "Handle")?;
    let handle = call(
        interp,
        handle_cls,
        &[callback, Value::tuple(args), this.clone(), Value::none()],
    )?;
    let handlers = loop_signal_handlers(interp, this)?;
    cm(interp, &handlers, "__setitem__", &[sig.clone(), handle])?;
    let noop = make_closure(interp, |_, _| Ok(Value::none()))?;
    let setup = (|| -> Result<()> {
        let sigmod = interp.load_module("signal")?;
        let signal_fn = ga(interp, &sigmod, "signal")?;
        call(interp, signal_fn, &[sig.clone(), noop])?;
        let sigint = ga_opt(interp, &sigmod, "siginterrupt")?;
        if !sigint.is_none() {
            call(interp, sigint, &[sig.clone(), Value::bool_(false)])?;
        }
        #[cfg(unix)]
        if let Err(io_err) = install_posix_signal(signum) {
            return Err(PyError::from_io_error(&io_err, None));
        }
        Ok(())
    })();
    if let Err(e) = setup {
        let ev = exc_of(interp, e)?;
        cm(interp, &handlers, "__delitem__", &[sig])?;
        if !truthy(interp, &handlers)? {
            #[cfg(unix)]
            SIGNAL_WAKEUP_FD.store(-1, Ordering::Release);
            let f = module_attr(interp, "signal", "set_wakeup_fd")?;
            let _ = call(interp, f, &[Value::int(-1)]);
        }
        if is_oserror(interp, &ev) && exc_errno_is(interp, &ev, "EINVAL") {
            return Err(raise_named(
                "RuntimeError",
                format!("sig {signum} cannot be caught"),
            ));
        }
        return Err(PyError::raised(ev));
    }
    Ok(())
}

pub(crate) fn remove_signal_handler(
    interp: &mut Interpreter,
    this: &Value,
    sig: Value,
) -> Result<bool> {
    let signum = check_signal(interp, &sig)?;
    let handlers = loop_signal_handlers(interp, this)?;
    let present = cm(
        interp,
        &handlers,
        "__contains__",
        std::slice::from_ref(&sig),
    )?;
    if !truthy(interp, &present)? {
        return Ok(false);
    }
    cm(interp, &handlers, "__delitem__", std::slice::from_ref(&sig))?;
    let sigmod = interp.load_module("signal")?;
    let sigint_val = ga(interp, &sigmod, "SIGINT")?;
    let sigint = to_i64_int(interp, &sigint_val)?;
    let handler = if signum == sigint {
        ga(interp, &sigmod, "default_int_handler")?
    } else {
        ga(interp, &sigmod, "SIG_DFL")?
    };
    let signal_fn = ga(interp, &sigmod, "signal")?;
    if let Err(e) = call(interp, signal_fn, &[sig, handler]) {
        let ev = exc_of(interp, e)?;
        if is_oserror(interp, &ev) && exc_errno_is(interp, &ev, "EINVAL") {
            return Err(raise_named(
                "RuntimeError",
                format!("sig {signum} cannot be caught"),
            ));
        }
        return Err(PyError::raised(ev));
    }
    #[cfg(unix)]
    let _ = restore_posix_signal(signum);
    if !truthy(interp, &handlers)? {
        #[cfg(unix)]
        SIGNAL_WAKEUP_FD.store(-1, Ordering::Release);
        let f = ga(interp, &sigmod, "set_wakeup_fd")?;
        let _ = call(interp, f, &[Value::int(-1)]);
        close_self_pipe(interp, this)?;
    }
    Ok(true)
}

/// `_UnixSelectorEventLoop.close()`'s signal-handler removal.
pub(crate) fn remove_all_signal_handlers(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let handlers = ga_opt(interp, this, "_signal_handlers")?;
    if handlers.is_none() {
        return Ok(());
    }
    let keys = call_builtin(interp, "list", &[handlers])?;
    if let ValueKind::List(items) = keys.kind() {
        for sig in items.iter() {
            remove_signal_handler(interp, this, sig.clone())?;
        }
    }
    close_self_pipe(interp, this)
}

// -- create_unix_connection / create_unix_server --------------------------------

fn socket_ctor_args(interp: &mut Interpreter) -> Result<(Value, Value, Value)> {
    Ok((
        module_attr(interp, "socket", "socket")?,
        module_attr(interp, "socket", "AF_UNIX")?,
        module_attr(interp, "socket", "SOCK_STREAM")?,
    ))
}

fn check_unix_stream(interp: &mut Interpreter, sock: &Value) -> Result<()> {
    let (_, af_unix, stream) = socket_ctor_args(interp)?;
    let fam = ga(interp, sock, "family")?;
    let ty = ga(interp, sock, "type")?;
    if !value_eq(interp, &fam, &af_unix)? || !value_eq(interp, &ty, &stream)? {
        let r = repr_of(interp, sock)?;
        return Err(raise_named(
            "ValueError",
            format!("A UNIX Domain Stream Socket was expected, got {r}"),
        ));
    }
    Ok(())
}

pub(crate) struct UnixConnectArgs {
    pub(crate) protocol_factory: Value,
    pub(crate) path: Value,
    pub(crate) ssl: Value,
    pub(crate) sock: Value,
    pub(crate) server_hostname: Value,
    pub(crate) ssl_handshake_timeout: Value,
    pub(crate) ssl_shutdown_timeout: Value,
}

fn finish_unix_connection(
    interp: &mut Interpreter,
    this: Value,
    sock: Value,
    a: UnixConnectArgs,
) -> Result<Flow> {
    let create = ga(interp, &this, "create_connection")?;
    let aw = asyncio_rt::call_kw(
        interp,
        create,
        &[a.protocol_factory],
        &[
            ("sock", sock),
            ("ssl", a.ssl),
            ("server_hostname", a.server_hostname),
        ],
    )?;
    Ok(Flow::Await(aw, Box::new(|_, res| res.map(Flow::Return))))
}

pub(crate) fn create_unix_connection(this: Value, a: UnixConnectArgs) -> Result<Value> {
    coroutine(move |interp| {
        let has_ssl = truthy(interp, &a.ssl)?;
        if has_ssl {
            if a.server_hostname.is_none() {
                return Err(raise_named(
                    "ValueError",
                    "you have to pass server_hostname when using ssl".to_string(),
                ));
            }
        } else {
            if !a.server_hostname.is_none() {
                return Err(raise_named(
                    "ValueError",
                    "server_hostname is only meaningful with ssl".to_string(),
                ));
            }
            if !a.ssl_handshake_timeout.is_none() {
                return Err(raise_named(
                    "ValueError",
                    "ssl_handshake_timeout is only meaningful with ssl".to_string(),
                ));
            }
            if !a.ssl_shutdown_timeout.is_none() {
                return Err(raise_named(
                    "ValueError",
                    "ssl_shutdown_timeout is only meaningful with ssl".to_string(),
                ));
            }
        }
        if !a.path.is_none() {
            if !a.sock.is_none() {
                return Err(raise_named(
                    "ValueError",
                    "path and sock can not be specified at the same time".to_string(),
                ));
            }
            let path = os_call(interp, "fspath", std::slice::from_ref(&a.path))?;
            let (ctor, af_unix, stream) = socket_ctor_args(interp)?;
            let sock = call(interp, ctor, &[af_unix, stream, Value::int(0)])?;
            let started = (|| -> Result<Value> {
                cm(interp, &sock, "setblocking", &[Value::bool_(false)])?;
                cm(interp, &this, "sock_connect", &[sock.clone(), path])
            })();
            let aw = match started {
                Ok(aw) => aw,
                Err(e) => {
                    let _ = cm(interp, &sock, "close", &[]);
                    return Err(e);
                }
            };
            let sock_cb = sock.clone();
            return Ok(Flow::Await(
                aw,
                Box::new(move |interp, res| {
                    if let Err(e) = res {
                        let _ = cm(interp, &sock_cb, "close", &[]);
                        return Err(e);
                    }
                    finish_unix_connection(interp, this, sock_cb, a)
                }),
            ));
        }
        if a.sock.is_none() {
            return Err(raise_named(
                "ValueError",
                "no path and sock were specified".to_string(),
            ));
        }
        let sock = a.sock.clone();
        check_unix_stream(interp, &sock)?;
        cm(interp, &sock, "setblocking", &[Value::bool_(false)])?;
        finish_unix_connection(interp, this, sock, a)
    })
}

pub(crate) struct UnixServerArgs {
    pub(crate) protocol_factory: Value,
    pub(crate) path: Value,
    pub(crate) sock: Value,
    pub(crate) backlog: Value,
    pub(crate) ssl: Value,
    pub(crate) ssl_handshake_timeout: Value,
    pub(crate) ssl_shutdown_timeout: Value,
    pub(crate) start_serving: Value,
}

fn remove_stale_socket(interp: &mut Interpreter, path: &Value) -> Result<()> {
    let is_abstract = match path.as_str() {
        Some(s) => s.starts_with('\0'),
        None => match path.kind() {
            ValueKind::Bytes(b) => b.first() == Some(&0),
            _ => false,
        },
    };
    if is_abstract {
        return Ok(());
    }
    match os_call(interp, "stat", std::slice::from_ref(path)) {
        Ok(st) => {
            let mode = ga(interp, &st, "st_mode")?;
            let is_sock = module_attr(interp, "stat", "S_ISSOCK")?;
            let issock = call(interp, is_sock, &[mode])?;
            if truthy(interp, &issock)? {
                os_call(interp, "remove", std::slice::from_ref(path))?;
            }
            Ok(())
        }
        Err(e) => {
            let ev = exc_of(interp, e)?;
            if exc_is(interp, &ev, "FileNotFoundError") {
                Ok(())
            } else if is_oserror(interp, &ev) {
                let logger = module_attr(interp, "asyncio.log", "logger")?;
                cm(
                    interp,
                    &logger,
                    "error",
                    &[
                        Value::string("Unable to check or remove stale UNIX socket %r: %r"),
                        path.clone(),
                        ev,
                    ],
                )?;
                Ok(())
            } else {
                Err(PyError::raised(ev))
            }
        }
    }
}

pub(crate) fn create_unix_server(this: Value, a: UnixServerArgs) -> Result<Value> {
    coroutine(move |interp| {
        let bool_cls = builtin(interp, "bool")?;
        if asyncio_rt::is_isinstance(interp, &a.ssl, &bool_cls) {
            return Err(raise_named(
                "TypeError",
                "ssl argument must be an SSLContext or None".to_string(),
            ));
        }
        let has_ssl = truthy(interp, &a.ssl)?;
        if !a.ssl_handshake_timeout.is_none() && !has_ssl {
            return Err(raise_named(
                "ValueError",
                "ssl_handshake_timeout is only meaningful with ssl".to_string(),
            ));
        }
        if !a.ssl_shutdown_timeout.is_none() && !has_ssl {
            return Err(raise_named(
                "ValueError",
                "ssl_shutdown_timeout is only meaningful with ssl".to_string(),
            ));
        }
        let sock = if !a.path.is_none() {
            if !a.sock.is_none() {
                return Err(raise_named(
                    "ValueError",
                    "path and sock can not be specified at the same time".to_string(),
                ));
            }
            let path = os_call(interp, "fspath", std::slice::from_ref(&a.path))?;
            let (ctor, af_unix, stream) = socket_ctor_args(interp)?;
            let sock = call(interp, ctor, &[af_unix, stream])?;
            remove_stale_socket(interp, &path)?;
            if let Err(e) = cm(interp, &sock, "bind", std::slice::from_ref(&path)) {
                let ev = exc_of(interp, e)?;
                let _ = cm(interp, &sock, "close", &[]);
                if is_oserror(interp, &ev) && exc_errno_is(interp, &ev, "EADDRINUSE") {
                    let pr = repr_of(interp, &path)?;
                    let code = errno_const(interp, "EADDRINUSE")?;
                    let err = call_builtin(
                        interp,
                        "OSError",
                        &[
                            Value::int(code),
                            Value::string(format!("Address {pr} is already in use")),
                        ],
                    )?;
                    return Err(PyError::raised(err));
                }
                return Err(PyError::raised(ev));
            }
            sock
        } else {
            if a.sock.is_none() {
                return Err(raise_named(
                    "ValueError",
                    "path was not specified, and no sock specified".to_string(),
                ));
            }
            check_unix_stream(interp, &a.sock)?;
            a.sock.clone()
        };
        cm(interp, &sock, "setblocking", &[Value::bool_(false)])?;
        let create = ga(interp, &this, "create_server")?;
        let aw = asyncio_rt::call_kw(
            interp,
            create,
            &[a.protocol_factory],
            &[
                ("sock", sock),
                ("backlog", a.backlog),
                ("ssl", a.ssl),
                ("start_serving", a.start_serving),
            ],
        )?;
        Ok(Flow::Await(aw, Box::new(|_, res| res.map(Flow::Return))))
    })
}

// -- os.sendfile native path ------------------------------------------------------

struct NativeSendfile {
    fut: Value,
    sock: Value,
    fileno: Value,
    offset: i64,
    count: Value,
    blocksize: i64,
    total_sent: i64,
}

fn sendfile_update_filepos(interp: &mut Interpreter, st: &NativeSendfile) -> Result<()> {
    if st.total_sent > 0 {
        os_call(
            interp,
            "lseek",
            &[st.fileno.clone(), Value::int(st.offset), Value::int(0)],
        )?;
    }
    Ok(())
}

fn exc_is_exact(interp: &mut Interpreter, exc: &Value, name: &str) -> bool {
    let Ok(cls) = ga(interp, exc, "__class__") else {
        return false;
    };
    let Ok(n) = ga(interp, &cls, "__name__") else {
        return false;
    };
    n.as_str() == Some(name)
}

/// (Re-)arm the writer that continues the native `os.sendfile` loop.
fn sendfile_rearm(
    interp: &mut Interpreter,
    this: &Value,
    state: &Rc<RefCell<NativeSendfile>>,
    first: bool,
) -> Result<()> {
    let sock = state.borrow().sock.clone();
    let fut = state.borrow().fut.clone();
    let fd = cm(interp, &sock, "fileno", &[])?;
    if first {
        let sock_cb = sock.clone();
        let this_cb = this.clone();
        let cb = make_closure(interp, move |interp, args| {
            let f = args.first().cloned().unwrap_or_else(Value::none);
            let c = cm(interp, &f, "cancelled", &[])?;
            if truthy(interp, &c)? {
                let fd = cm(interp, &sock_cb, "fileno", &[])?;
                if fd.as_int() != Some(-1) {
                    cm(interp, &this_cb, "remove_writer", &[fd])?;
                }
            }
            Ok(Value::none())
        })?;
        cm(interp, &fut, "add_done_callback", &[cb])?;
    }
    let this_w = this.clone();
    let state_w = state.clone();
    let fd_w = fd.clone();
    let writer = make_closure(interp, move |interp, _| {
        sendfile_native_impl(interp, &this_w, &state_w, Some(fd_w.clone()))?;
        Ok(Value::none())
    })?;
    cm(interp, this, "add_writer", &[fd, writer])?;
    Ok(())
}

fn sendfile_native_impl(
    interp: &mut Interpreter,
    this: &Value,
    state: &Rc<RefCell<NativeSendfile>>,
    registered_fd: Option<Value>,
) -> Result<()> {
    let sock = state.borrow().sock.clone();
    let fd = cm(interp, &sock, "fileno", &[])?;
    if let Some(rfd) = &registered_fd {
        cm(interp, this, "remove_writer", std::slice::from_ref(rfd))?;
    }
    let fut = state.borrow().fut.clone();
    let cancelled = cm(interp, &fut, "cancelled", &[])?;
    if truthy(interp, &cancelled)? {
        return sendfile_update_filepos(interp, &state.borrow());
    }
    let count = state.borrow().count.clone();
    if truthy(interp, &count)? {
        let count = count.as_int().unwrap_or(0);
        let total = state.borrow().total_sent;
        state.borrow_mut().blocksize = count - total;
        if count - total <= 0 {
            sendfile_update_filepos(interp, &state.borrow())?;
            cm(interp, &fut, "set_result", &[Value::int(total)])?;
            return Ok(());
        }
    }
    let (fileno, offset, blocksize) = {
        let s = state.borrow();
        (s.fileno.clone(), s.offset, s.blocksize)
    };
    let sent = os_call(
        interp,
        "sendfile",
        &[fd, fileno, Value::int(offset), Value::int(blocksize)],
    );
    match sent {
        Ok(sent) => {
            let sent = sent.as_int().unwrap_or(0);
            if sent == 0 {
                sendfile_update_filepos(interp, &state.borrow())?;
                let total = state.borrow().total_sent;
                cm(interp, &fut, "set_result", &[Value::int(total)])?;
            } else {
                {
                    let mut s = state.borrow_mut();
                    s.offset += sent;
                    s.total_sent += sent;
                }
                sendfile_rearm(interp, this, state, registered_fd.is_none())?;
            }
            Ok(())
        }
        Err(e) => {
            let ev = exc_of(interp, e)?;
            if is_would_block(interp, &ev) {
                return sendfile_rearm(interp, this, state, registered_fd.is_none());
            }
            if exc_is(interp, &ev, "SystemExit") || exc_is(interp, &ev, "KeyboardInterrupt") {
                return Err(PyError::raised(ev));
            }
            if is_oserror(interp, &ev) {
                let mut exc = ev;
                if registered_fd.is_some()
                    && exc_errno_is(interp, &exc, "ENOTCONN")
                    && !exc_is_exact(interp, &exc, "ConnectionError")
                {
                    let code = errno_const(interp, "ENOTCONN")?;
                    let new_exc = call_builtin(
                        interp,
                        "ConnectionError",
                        &[Value::string("socket is not connected"), Value::int(code)],
                    )?;
                    sa(interp, &new_exc, "__cause__", exc)?;
                    exc = new_exc;
                }
                let total = state.borrow().total_sent;
                sendfile_update_filepos(interp, &state.borrow())?;
                if total == 0 {
                    let err = sendfile_unavailable(interp, "os.sendfile call failed".to_string());
                    let ev = exc_of(interp, err)?;
                    cm(interp, &fut, "set_exception", &[ev])?;
                } else {
                    cm(interp, &fut, "set_exception", &[exc])?;
                }
                return Ok(());
            }
            sendfile_update_filepos(interp, &state.borrow())?;
            cm(interp, &fut, "set_exception", &[ev])?;
            Ok(())
        }
    }
}

/// `_UnixSelectorEventLoop._sock_sendfile_native`.
pub(crate) fn unix_sock_sendfile_native(
    this: Value,
    sock: Value,
    file: Value,
    offset: Value,
    count: Value,
) -> Result<Value> {
    coroutine(move |interp| {
        let os = interp.load_module("os")?;
        if ga_opt(interp, &os, "sendfile")?.is_none() {
            return Err(sendfile_unavailable(
                interp,
                "os.sendfile() is not available".to_string(),
            ));
        }
        let fileno = match cm(interp, &file, "fileno", &[]) {
            Ok(f) => f,
            Err(e) => {
                let ev = exc_of(interp, e)?;
                if exc_is(interp, &ev, "AttributeError") || exc_is(interp, &ev, "ValueError") {
                    return Err(sendfile_unavailable(
                        interp,
                        "not a regular file".to_string(),
                    ));
                }
                return Err(PyError::raised(ev));
            }
        };
        let fsize = match os_call(interp, "fstat", std::slice::from_ref(&fileno)) {
            Ok(st) => ga(interp, &st, "st_size")?.as_int().unwrap_or(0),
            Err(e) => {
                let ev = exc_of(interp, e)?;
                if is_oserror(interp, &ev) {
                    return Err(sendfile_unavailable(
                        interp,
                        "not a regular file".to_string(),
                    ));
                }
                return Err(PyError::raised(ev));
            }
        };
        let blocksize = if truthy(interp, &count)? {
            count.as_int().unwrap_or(0)
        } else {
            fsize
        };
        if blocksize == 0 {
            return Ok(Flow::Return(Value::int(0)));
        }
        let fut = cm(interp, &this, "create_future", &[])?;
        let state = Rc::new(RefCell::new(NativeSendfile {
            fut: fut.clone(),
            sock,
            fileno,
            offset: offset.as_int().unwrap_or(0),
            count,
            blocksize,
            total_sent: 0,
        }));
        sendfile_native_impl(interp, &this, &state, None)?;
        Ok(Flow::Await(fut, Box::new(|_, res| res.map(Flow::Return))))
    })
}
