//! CPython 3.12.3 `asyncio` loop / stream APIs written as native coroutines
//! (issue #3903).
//!
//! Every function here is a line-by-line translation of the matching
//! `Lib/asyncio` method (`selector_events.py`, `base_events.py`,
//! `streams.py`, `unix_events.py`): `await` points become [`Flow::Await`]
//! continuations and nested callbacks become [`make_closure`] callables, so
//! the Python-visible behaviour (error types, ordering, file positions)
//! follows CPython without embedding any Python source.

use std::cell::RefCell;
use std::rc::Rc;

use crate::builtin_modules::asyncio_proactor_events::{
    call, cm, exc_is, exc_of, ga, ga_opt, make_closure, module_attr, repr_of, sa, truthy,
};
use crate::builtin_modules::asyncio_rt;
use crate::builtin_modules::contextlib::coroutine::{Flow, coroutine};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

/// `SENDFILE_FALLBACK_READBUFFER_SIZE` (`asyncio.constants`).
const SENDFILE_FALLBACK_READBUFFER_SIZE: i64 = 1024 * 256;
/// `_sendfile_fallback` reads in blocks of this size.
const TRANSPORT_FALLBACK_BLOCKSIZE: i64 = 16384;

type Attempt = Rc<dyn Fn(&mut Interpreter) -> Result<Value>>;

pub(crate) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    module_attr(interp, "builtins", name)
}

pub(crate) fn call_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let f = builtin(interp, name)?;
    call(interp, f, args)
}

pub(crate) fn raise_named(name: &'static str, msg: String) -> PyError {
    PyError::named(name, msg)
}

/// `isinstance(exc, (BlockingIOError, InterruptedError))`.
pub(crate) fn is_would_block(interp: &mut Interpreter, exc: &Value) -> bool {
    exc_is(interp, exc, "BlockingIOError") || exc_is(interp, exc, "InterruptedError")
}

/// `isinstance(exc, exceptions.SendfileNotAvailableError)`.
fn is_sendfile_unavailable(interp: &mut Interpreter, exc: &Value) -> bool {
    match asyncio_rt::asyncio_attr(interp, "SendfileNotAvailableError") {
        Ok(cls) => asyncio_rt::is_isinstance(interp, exc, &cls),
        Err(_) => false,
    }
}

pub(crate) fn sendfile_unavailable(interp: &mut Interpreter, msg: String) -> PyError {
    match asyncio_rt::asyncio_attr(interp, "SendfileNotAvailableError")
        .and_then(|cls| call(interp, cls, &[Value::string(msg)]))
    {
        Ok(exc) => PyError::raised(exc),
        Err(e) => e,
    }
}

pub(crate) fn value_eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let eq = module_attr(interp, "operator", "eq")?;
    let r = call(interp, eq, &[a.clone(), b.clone()])?;
    truthy(interp, &r)
}

fn is_zero(v: &Value) -> bool {
    match v.as_int() {
        Some(n) => n == 0,
        None => v.as_float().is_some_and(|f| f == 0.0),
    }
}

/// `if self._debug and sock.gettimeout() != 0: raise ValueError(...)`.
fn check_nonblocking(interp: &mut Interpreter, this: &Value, sock: &Value) -> Result<()> {
    let debug = cm(interp, this, "get_debug", &[])?;
    if truthy(interp, &debug)? {
        let t = cm(interp, sock, "gettimeout", &[])?;
        if !is_zero(&t) {
            return Err(raise_named(
                "ValueError",
                "the socket must be non-blocking".to_string(),
            ));
        }
    }
    Ok(())
}

// ── asyncio.streams.FlowControlMixin ─────────────────────────────────────────

/// `FlowControlMixin.__init__(self, loop=None)`.
pub(crate) fn fcm_init(interp: &mut Interpreter, this: &Value, loop_arg: Value) -> Result<()> {
    let lp = if loop_arg.is_none() {
        asyncio_rt::get_event_loop_compat(interp)?
    } else {
        loop_arg
    };
    sa(interp, this, "_loop", lp)?;
    sa(interp, this, "_paused", Value::bool_(false))?;
    let deque = module_attr(interp, "collections", "deque")?;
    let waiters = call(interp, deque, &[])?;
    sa(interp, this, "_drain_waiters", waiters)?;
    sa(interp, this, "_connection_lost", Value::bool_(false))?;
    Ok(())
}

fn fcm_debug_log(interp: &mut Interpreter, this: &Value, fmt: &str) -> Result<()> {
    let lp = ga(interp, this, "_loop")?;
    let debug = cm(interp, &lp, "get_debug", &[])?;
    if truthy(interp, &debug)? {
        let logger = module_attr(interp, "asyncio.log", "logger")?;
        cm(
            interp,
            &logger,
            "debug",
            &[Value::string(fmt), this.clone()],
        )?;
    }
    Ok(())
}

pub(crate) fn fcm_pause_writing(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let paused = ga(interp, this, "_paused")?;
    if truthy(interp, &paused)? {
        return Err(raise_named("AssertionError", String::new()));
    }
    sa(interp, this, "_paused", Value::bool_(true))?;
    fcm_debug_log(interp, this, "%r pauses writing")?;
    Ok(Value::none())
}

fn drain_waiters_snapshot(interp: &mut Interpreter, this: &Value) -> Result<Vec<Value>> {
    let waiters = ga(interp, this, "_drain_waiters")?;
    let list = call_builtin(interp, "list", &[waiters])?;
    match list.kind() {
        ValueKind::List(items) => Ok(items.iter().cloned().collect()),
        _ => Ok(Vec::new()),
    }
}

pub(crate) fn fcm_resume_writing(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let paused = ga(interp, this, "_paused")?;
    if !truthy(interp, &paused)? {
        return Err(raise_named("AssertionError", String::new()));
    }
    sa(interp, this, "_paused", Value::bool_(false))?;
    fcm_debug_log(interp, this, "%r resumes writing")?;
    for waiter in drain_waiters_snapshot(interp, this)? {
        let done = cm(interp, &waiter, "done", &[])?;
        if !truthy(interp, &done)? {
            cm(interp, &waiter, "set_result", &[Value::none()])?;
        }
    }
    Ok(Value::none())
}

pub(crate) fn fcm_connection_lost(
    interp: &mut Interpreter,
    this: &Value,
    exc: Value,
) -> Result<Value> {
    sa(interp, this, "_connection_lost", Value::bool_(true))?;
    let paused = ga(interp, this, "_paused")?;
    if !truthy(interp, &paused)? {
        return Ok(Value::none());
    }
    for waiter in drain_waiters_snapshot(interp, this)? {
        let done = cm(interp, &waiter, "done", &[])?;
        if !truthy(interp, &done)? {
            if exc.is_none() {
                cm(interp, &waiter, "set_result", &[Value::none()])?;
            } else {
                cm(interp, &waiter, "set_exception", std::slice::from_ref(&exc))?;
            }
        }
    }
    Ok(Value::none())
}

pub(crate) fn fcm_drain_helper(this: Value) -> Result<Value> {
    coroutine(move |interp| {
        let lost = ga(interp, &this, "_connection_lost")?;
        if truthy(interp, &lost)? {
            return Err(raise_named(
                "ConnectionResetError",
                "Connection lost".to_string(),
            ));
        }
        let paused = ga(interp, &this, "_paused")?;
        if !truthy(interp, &paused)? {
            return Ok(Flow::Return(Value::none()));
        }
        let lp = ga(interp, &this, "_loop")?;
        let waiter = cm(interp, &lp, "create_future", &[])?;
        let waiters = ga(interp, &this, "_drain_waiters")?;
        cm(interp, &waiters, "append", std::slice::from_ref(&waiter))?;
        let waiter_in = waiter.clone();
        Ok(Flow::Await(
            waiter,
            Box::new(move |interp, res| {
                cm(interp, &waiters, "remove", &[waiter_in])?;
                res.map(|_| Flow::Return(Value::none()))
            }),
        ))
    })
}

// ── Selector-loop socket coroutines ──────────────────────────────────────────

/// The "try now, else wait for readiness and retry" tail shared by
/// `sock_recvfrom`, `sock_recvfrom_into` and `sock_sendto`: a future, an
/// `add_reader`/`add_writer` callback running `retry`, and a done-callback
/// removing the watcher.
fn wait_and_retry(
    interp: &mut Interpreter,
    this: &Value,
    sock: &Value,
    writer: bool,
    retry: Attempt,
) -> Result<Flow> {
    let fut = cm(interp, this, "create_future", &[])?;
    let fd = cm(interp, sock, "fileno", &[])?;
    let fut_cb = fut.clone();
    let cb = make_closure(interp, move |interp, _args| {
        let done = cm(interp, &fut_cb, "done", &[])?;
        if truthy(interp, &done)? {
            return Ok(Value::none());
        }
        match retry(interp) {
            Ok(v) => {
                cm(interp, &fut_cb, "set_result", &[v])?;
            }
            Err(e) => {
                let ev = exc_of(interp, e)?;
                if is_would_block(interp, &ev) {
                    return Ok(Value::none());
                }
                if exc_is(interp, &ev, "SystemExit") || exc_is(interp, &ev, "KeyboardInterrupt") {
                    return Err(PyError::raised(ev));
                }
                cm(interp, &fut_cb, "set_exception", &[ev])?;
            }
        }
        Ok(Value::none())
    })?;
    let (add, remove) = if writer {
        ("add_writer", "remove_writer")
    } else {
        ("add_reader", "remove_reader")
    };
    cm(interp, this, add, &[fd.clone(), cb])?;
    let this_done = this.clone();
    let done_cb = make_closure(interp, move |interp, _args| {
        cm(interp, &this_done, remove, std::slice::from_ref(&fd))?;
        Ok(Value::none())
    })?;
    cm(interp, &fut, "add_done_callback", &[done_cb])?;
    Ok(Flow::Await(fut, Box::new(|_, res| res.map(Flow::Return))))
}

/// Run `first`; on would-block fall back to [`wait_and_retry`] with `retry`.
fn sock_op(
    this: Value,
    sock: Value,
    writer: bool,
    first: Attempt,
    retry: Attempt,
) -> Result<Value> {
    coroutine(move |interp| {
        check_nonblocking(interp, &this, &sock)?;
        match first(interp) {
            Ok(v) => Ok(Flow::Return(v)),
            Err(e) => {
                let ev = exc_of(interp, e)?;
                if !is_would_block(interp, &ev) {
                    return Err(PyError::raised(ev));
                }
                wait_and_retry(interp, &this, &sock, writer, retry)
            }
        }
    })
}

pub(crate) fn sock_recvfrom(this: Value, sock: Value, bufsize: Value) -> Result<Value> {
    let (s1, b1) = (sock.clone(), bufsize.clone());
    let first: Attempt =
        Rc::new(move |interp| cm(interp, &s1, "recvfrom", std::slice::from_ref(&b1)));
    let (s2, b2) = (sock.clone(), bufsize);
    let retry: Attempt =
        Rc::new(move |interp| cm(interp, &s2, "recvfrom", std::slice::from_ref(&b2)));
    sock_op(this, sock, false, first, retry)
}

pub(crate) fn sock_recvfrom_into(
    this: Value,
    sock: Value,
    buf: Value,
    nbytes: Value,
) -> Result<Value> {
    coroutine(move |interp| {
        check_nonblocking(interp, &this, &sock)?;
        let mut nbytes = nbytes;
        if !truthy(interp, &nbytes)? {
            let n = call_builtin(interp, "len", std::slice::from_ref(&buf))?;
            nbytes = n;
        }
        let (s1, b1, n1) = (sock.clone(), buf.clone(), nbytes.clone());
        match cm(interp, &s1, "recvfrom_into", &[b1, n1]) {
            Ok(v) => Ok(Flow::Return(v)),
            Err(e) => {
                let ev = exc_of(interp, e)?;
                if !is_would_block(interp, &ev) {
                    return Err(PyError::raised(ev));
                }
                let (s2, b2, n2) = (sock.clone(), buf.clone(), nbytes);
                let retry: Attempt = Rc::new(move |interp| {
                    cm(interp, &s2, "recvfrom_into", &[b2.clone(), n2.clone()])
                });
                wait_and_retry(interp, &this, &sock, false, retry)
            }
        }
    })
}

pub(crate) fn sock_sendto(this: Value, sock: Value, data: Value, address: Value) -> Result<Value> {
    let (s1, d1, a1) = (sock.clone(), data.clone(), address.clone());
    let first: Attempt =
        Rc::new(move |interp| cm(interp, &s1, "sendto", &[d1.clone(), a1.clone()]));
    let (s2, d2, a2) = (sock.clone(), data, address);
    let retry: Attempt = Rc::new(move |interp| {
        cm(
            interp,
            &s2,
            "sendto",
            &[d2.clone(), Value::int(0), a2.clone()],
        )
    });
    sock_op(this, sock, true, first, retry)
}

// ── sock_sendfile / sendfile ─────────────────────────────────────────────────

/// `BaseEventLoop._check_sendfile_params`.
pub(crate) fn check_sendfile_params(
    interp: &mut Interpreter,
    sock: &Value,
    file: &Value,
    offset: &Value,
    count: &Value,
) -> Result<()> {
    let mode = ga_opt(interp, file, "mode")?;
    let mode_has_b = if mode.is_none() {
        true
    } else {
        match mode.as_str() {
            Some(s) => s.contains('b'),
            None => true,
        }
    };
    if !mode_has_b {
        return Err(raise_named(
            "ValueError",
            "file should be opened in binary mode".to_string(),
        ));
    }
    let ty = ga(interp, sock, "type")?;
    let stream = module_attr(interp, "socket", "SOCK_STREAM")?;
    if !value_eq(interp, &ty, &stream)? {
        return Err(raise_named(
            "ValueError",
            "only SOCK_STREAM type sockets are supported".to_string(),
        ));
    }
    let int_cls = builtin(interp, "int")?;
    if !count.is_none() {
        let r = repr_of(interp, count)?;
        if !asyncio_rt::is_isinstance(interp, count, &int_cls) {
            return Err(raise_named(
                "TypeError",
                format!("count must be a positive integer (got {r})"),
            ));
        }
        let count_i = call_builtin(interp, "int", std::slice::from_ref(count))?.as_int();
        if count_i.is_some_and(|c| c <= 0) {
            return Err(raise_named(
                "ValueError",
                format!("count must be a positive integer (got {r})"),
            ));
        }
    }
    let r = repr_of(interp, offset)?;
    if !asyncio_rt::is_isinstance(interp, offset, &int_cls) {
        return Err(raise_named(
            "TypeError",
            format!("offset must be a non-negative integer (got {r})"),
        ));
    }
    let offset_i = call_builtin(interp, "int", std::slice::from_ref(offset))?.as_int();
    if offset_i.is_some_and(|o| o < 0) {
        return Err(raise_named(
            "ValueError",
            format!("offset must be a non-negative integer (got {r})"),
        ));
    }
    Ok(())
}

/// `BaseEventLoop.sock_sendfile`.
pub(crate) fn sock_sendfile(
    this: Value,
    sock: Value,
    file: Value,
    offset: Value,
    count: Value,
    fallback: bool,
) -> Result<Value> {
    coroutine(move |interp| {
        check_nonblocking(interp, &this, &sock)?;
        check_sendfile_params(interp, &sock, &file, &offset, &count)?;
        let native = cm(
            interp,
            &this,
            "_sock_sendfile_native",
            &[sock.clone(), file.clone(), offset.clone(), count.clone()],
        )?;
        Ok(Flow::Await(
            native,
            Box::new(move |interp, res| match res {
                Ok(v) => Ok(Flow::Return(v)),
                Err(e) => {
                    let ev = exc_of(interp, e)?;
                    if !(is_sendfile_unavailable(interp, &ev) && fallback) {
                        return Err(PyError::raised(ev));
                    }
                    let fb = cm(
                        interp,
                        &this,
                        "_sock_sendfile_fallback",
                        &[sock, file, offset, count],
                    )?;
                    Ok(Flow::Await(fb, Box::new(|_, res| res.map(Flow::Return))))
                }
            }),
        ))
    })
}

/// `BaseEventLoop._sock_sendfile_native` (the base class has no native path).
pub(crate) fn sock_sendfile_native_unavailable(sock: Value, file: Value) -> Result<Value> {
    coroutine(move |interp| {
        let (s, f) = (repr_of(interp, &sock)?, repr_of(interp, &file)?);
        Err(sendfile_unavailable(
            interp,
            format!("syscall sendfile is not available for socket {s} and file {f} combination"),
        ))
    })
}

/// State shared by the two `*_sendfile_fallback` read/send loops.
struct Fallback {
    this: Value,
    file: Value,
    offset: i64,
    count: i64,
    blocksize: i64,
    buf: Value,
    total_sent: i64,
    sink: Sink,
}

enum Sink {
    Socket(Value),
    /// `(transport, _SendfileFallbackProtocol)`.
    Transport(Value, Value),
}

impl Fallback {
    /// `finally:` of both fallbacks.
    fn finish(&self, interp: &mut Interpreter) -> Result<()> {
        if self.total_sent > 0 {
            let has_seek = ga_opt(interp, &self.file, "seek")?;
            if !has_seek.is_none() {
                cm(
                    interp,
                    &self.file,
                    "seek",
                    &[Value::int(self.offset + self.total_sent)],
                )?;
            }
        }
        Ok(())
    }
}

fn fallback_result(
    interp: &mut Interpreter,
    st: &Rc<RefCell<Fallback>>,
    res: Result<Value>,
) -> Result<Flow> {
    // `finally:` — runs for both the normal return and an error.
    let finish = st.borrow().finish(interp);
    let sink_restore = match &st.borrow().sink {
        Sink::Transport(_, proto) => Some(proto.clone()),
        Sink::Socket(_) => None,
    };
    let total = st.borrow().total_sent;
    let value = match res {
        Ok(_) => Ok(Value::int(total)),
        Err(e) => Err(e),
    };
    if let Some(proto) = sink_restore {
        let restore = cm(interp, &proto, "restore", &[])?;
        return Ok(Flow::Await(
            restore,
            Box::new(move |_, r| {
                finish?;
                r?;
                value.map(Flow::Return)
            }),
        ));
    }
    finish?;
    value.map(Flow::Return)
}

fn fallback_step(interp: &mut Interpreter, st: Rc<RefCell<Fallback>>) -> Result<Flow> {
    let (this, file, view_len, buf) = {
        let mut s = st.borrow_mut();
        if s.count > 0 {
            s.blocksize = s.blocksize.min(s.count - s.total_sent);
            if s.blocksize <= 0 {
                drop(s);
                return fallback_result(interp, &st, Ok(Value::none()));
            }
        }
        (s.this.clone(), s.file.clone(), s.blocksize, s.buf.clone())
    };
    let step = (|| -> Result<Flow> {
        let mv = call_builtin(interp, "memoryview", std::slice::from_ref(&buf))?;
        let slice = call_builtin(interp, "slice", &[Value::none(), Value::int(view_len)])?;
        let getitem = module_attr(interp, "operator", "getitem")?;
        let view = call(interp, getitem, &[mv, slice])?;
        let readinto = ga(interp, &file, "readinto")?;
        let fut = cm(
            interp,
            &this,
            "run_in_executor",
            &[Value::none(), readinto, view.clone()],
        )?;
        let st2 = st.clone();
        Ok(Flow::Await(
            fut,
            Box::new(move |interp, res| {
                let read = match res {
                    Ok(v) => v,
                    Err(e) => return fallback_result(interp, &st2, Err(e)),
                };
                let n = read.as_int().unwrap_or(0);
                if n == 0 {
                    return fallback_result(interp, &st2, Ok(Value::none()));
                }
                let sliced = (|| -> Result<Value> {
                    let slice = call_builtin(interp, "slice", &[Value::none(), Value::int(n)])?;
                    let getitem = module_attr(interp, "operator", "getitem")?;
                    call(interp, getitem, &[view, slice])
                })();
                let part = match sliced {
                    Ok(p) => p,
                    Err(e) => return fallback_result(interp, &st2, Err(e)),
                };
                let send = {
                    let s = st2.borrow();
                    match &s.sink {
                        Sink::Socket(sock) => cm(
                            interp,
                            &s.this,
                            "sock_sendall",
                            &[sock.clone(), part.clone()],
                        )
                        .map(|aw| (aw, false)),
                        Sink::Transport(_, proto) => {
                            cm(interp, proto, "drain", &[]).map(|aw| (aw, true))
                        }
                    }
                };
                let (aw, is_transport) = match send {
                    Ok(x) => x,
                    Err(e) => return fallback_result(interp, &st2, Err(e)),
                };
                let st3 = st2.clone();
                Ok(Flow::Await(
                    aw,
                    Box::new(move |interp, res| {
                        if let Err(e) = res {
                            return fallback_result(interp, &st3, Err(e));
                        }
                        if is_transport {
                            let transp = match &st3.borrow().sink {
                                Sink::Transport(t, _) => t.clone(),
                                Sink::Socket(_) => unreachable!(),
                            };
                            if let Err(e) = cm(interp, &transp, "write", &[part]) {
                                return fallback_result(interp, &st3, Err(e));
                            }
                        }
                        st3.borrow_mut().total_sent += n;
                        fallback_step(interp, st3)
                    }),
                ))
            }),
        ))
    })();
    match step {
        Ok(flow) => Ok(flow),
        Err(e) => fallback_result(interp, &st, Err(e)),
    }
}

fn start_fallback(
    interp: &mut Interpreter,
    this: Value,
    file: Value,
    offset: Value,
    count: Value,
    default_block: i64,
    sink: Sink,
) -> Result<Flow> {
    let offset_n = offset.as_int().unwrap_or(0);
    if offset_n != 0 {
        cm(interp, &file, "seek", &[offset])?;
    }
    let count_n = count.as_int().unwrap_or(0);
    let blocksize = if count_n != 0 {
        count_n.min(default_block)
    } else {
        default_block
    };
    let buf = call_builtin(interp, "bytearray", &[Value::int(blocksize)])?;
    let st = Rc::new(RefCell::new(Fallback {
        this,
        file,
        offset: offset_n,
        count: count_n,
        blocksize,
        buf,
        total_sent: 0,
        sink,
    }));
    fallback_step(interp, st)
}

/// `BaseEventLoop._sock_sendfile_fallback`.
pub(crate) fn sock_sendfile_fallback(
    this: Value,
    sock: Value,
    file: Value,
    offset: Value,
    count: Value,
) -> Result<Value> {
    coroutine(move |interp| {
        start_fallback(
            interp,
            this,
            file,
            offset,
            count,
            SENDFILE_FALLBACK_READBUFFER_SIZE,
            Sink::Socket(sock),
        )
    })
}

/// `BaseSelectorEventLoop._sendfile_native`.
pub(crate) fn selector_sendfile_native(
    this: Value,
    transp: Value,
    file: Value,
    offset: Value,
    count: Value,
) -> Result<Value> {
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
                let sock_sendfile = ga(interp, &this, "sock_sendfile")?;
                let sent = asyncio_rt::call_kw(
                    interp,
                    sock_sendfile,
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

/// `BaseEventLoop._sendfile_native` (the base class has no native path).
pub(crate) fn sendfile_native_unavailable() -> Result<Value> {
    coroutine(|interp| {
        Err(sendfile_unavailable(
            interp,
            "sendfile syscall is not supported".to_string(),
        ))
    })
}

/// `BaseEventLoop._sendfile_fallback`.
pub(crate) fn sendfile_fallback(
    this: Value,
    transp: Value,
    file: Value,
    offset: Value,
    count: Value,
) -> Result<Value> {
    coroutine(move |interp| {
        let cls = module_attr(interp, "asyncio.base_events", "_SendfileFallbackProtocol")?;
        let proto = call(interp, cls, std::slice::from_ref(&transp))?;
        start_fallback(
            interp,
            this,
            file,
            offset,
            count,
            TRANSPORT_FALLBACK_BLOCKSIZE,
            Sink::Transport(transp, proto),
        )
    })
}

/// `BaseEventLoop.sendfile`.
pub(crate) fn sendfile(
    this: Value,
    transport: Value,
    file: Value,
    offset: Value,
    count: Value,
    fallback: bool,
) -> Result<Value> {
    coroutine(move |interp| {
        let closing = cm(interp, &transport, "is_closing", &[])?;
        if truthy(interp, &closing)? {
            return Err(raise_named(
                "RuntimeError",
                "Transport is closing".to_string(),
            ));
        }
        let mode_cls = module_attr(interp, "asyncio.constants", "_SendfileMode")?;
        let unsupported = ga(interp, &mode_cls, "UNSUPPORTED")?;
        let try_native = ga(interp, &mode_cls, "TRY_NATIVE")?;
        let mode = match interp.get_attr(&transport, "_sendfile_compatible") {
            Ok(m) => m,
            Err(e) if e.class_name_is("AttributeError") => unsupported.clone(),
            Err(e) => return Err(e),
        };
        if value_eq(interp, &mode, &unsupported)? {
            let r = repr_of(interp, &transport)?;
            return Err(raise_named(
                "RuntimeError",
                format!("sendfile is not supported for transport {r}"),
            ));
        }
        let run_fallback = move |interp: &mut Interpreter,
                                 this: Value,
                                 transport: Value,
                                 file: Value,
                                 offset: Value,
                                 count: Value,
                                 fallback: bool|
              -> Result<Flow> {
            if !fallback {
                let r = repr_of(interp, &transport)?;
                return Err(raise_named(
                    "RuntimeError",
                    format!(
                        "fallback is disabled and native sendfile is not supported for transport {r}"
                    ),
                ));
            }
            let fb = cm(
                interp,
                &this,
                "_sendfile_fallback",
                &[transport, file, offset, count],
            )?;
            Ok(Flow::Await(fb, Box::new(|_, res| res.map(Flow::Return))))
        };
        if value_eq(interp, &mode, &try_native)? {
            let native = cm(
                interp,
                &this,
                "_sendfile_native",
                &[
                    transport.clone(),
                    file.clone(),
                    offset.clone(),
                    count.clone(),
                ],
            )?;
            return Ok(Flow::Await(
                native,
                Box::new(move |interp, res| match res {
                    Ok(v) => Ok(Flow::Return(v)),
                    Err(e) => {
                        let ev = exc_of(interp, e)?;
                        if !is_sendfile_unavailable(interp, &ev) || !fallback {
                            return Err(PyError::raised(ev));
                        }
                        run_fallback(interp, this, transport, file, offset, count, fallback)
                    }
                }),
            ));
        }
        run_fallback(interp, this, transport, file, offset, count, fallback)
    })
}

// ── _SendfileFallbackProtocol ────────────────────────────────────────────────

/// `_SendfileFallbackProtocol.__init__(self, transp)`.
pub(crate) fn sfp_init(interp: &mut Interpreter, this: &Value, transp: &Value) -> Result<()> {
    let flow = asyncio_rt::asyncio_attr(interp, "_FlowControlMixin")?;
    let sock_transport = asyncio_rt::asyncio_attr(interp, "_SelectorSocketTransport")?;
    if !asyncio_rt::is_isinstance(interp, transp, &flow)
        && !asyncio_rt::is_isinstance(interp, transp, &sock_transport)
    {
        return Err(raise_named(
            "TypeError",
            "transport should be _FlowControlMixin instance".to_string(),
        ));
    }
    sa(interp, this, "_transport", transp.clone())?;
    let proto = cm(interp, transp, "get_protocol", &[])?;
    sa(interp, this, "_proto", proto)?;
    let reading = cm(interp, transp, "is_reading", &[])?;
    sa(interp, this, "_should_resume_reading", reading)?;
    let paused = ga(interp, transp, "_protocol_paused")?;
    sa(interp, this, "_should_resume_writing", paused.clone())?;
    cm(interp, transp, "pause_reading", &[])?;
    cm(interp, transp, "set_protocol", std::slice::from_ref(this))?;
    if truthy(interp, &paused)? {
        let lp = ga(interp, transp, "_loop")?;
        let fut = cm(interp, &lp, "create_future", &[])?;
        sa(interp, this, "_write_ready_fut", fut)?;
    } else {
        sa(interp, this, "_write_ready_fut", Value::none())?;
    }
    Ok(())
}

pub(crate) fn sfp_drain(this: Value) -> Result<Value> {
    coroutine(move |interp| {
        let transp = ga(interp, &this, "_transport")?;
        let closing = cm(interp, &transp, "is_closing", &[])?;
        if truthy(interp, &closing)? {
            return Err(raise_named(
                "ConnectionError",
                "Connection closed by peer".to_string(),
            ));
        }
        let fut = ga(interp, &this, "_write_ready_fut")?;
        if fut.is_none() {
            return Ok(Flow::Return(Value::none()));
        }
        Ok(Flow::Await(
            fut,
            Box::new(|_, res| res.map(|_| Flow::Return(Value::none()))),
        ))
    })
}

pub(crate) fn sfp_connection_lost(
    interp: &mut Interpreter,
    this: &Value,
    exc: Value,
) -> Result<Value> {
    let fut = ga(interp, this, "_write_ready_fut")?;
    if !fut.is_none() {
        if exc.is_none() {
            let err = call_builtin(
                interp,
                "ConnectionError",
                &[Value::string("Connection is closed by peer")],
            )?;
            cm(interp, &fut, "set_exception", &[err])?;
        } else {
            cm(interp, &fut, "set_exception", std::slice::from_ref(&exc))?;
        }
    }
    let proto = ga(interp, this, "_proto")?;
    cm(interp, &proto, "connection_lost", &[exc])
}

pub(crate) fn sfp_pause_writing(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let fut = ga(interp, this, "_write_ready_fut")?;
    if !fut.is_none() {
        return Ok(Value::none());
    }
    let transp = ga(interp, this, "_transport")?;
    let lp = ga(interp, &transp, "_loop")?;
    let fut = cm(interp, &lp, "create_future", &[])?;
    sa(interp, this, "_write_ready_fut", fut)?;
    Ok(Value::none())
}

pub(crate) fn sfp_resume_writing(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let fut = ga(interp, this, "_write_ready_fut")?;
    if fut.is_none() {
        return Ok(Value::none());
    }
    cm(interp, &fut, "set_result", &[Value::bool_(false)])?;
    sa(interp, this, "_write_ready_fut", Value::none())?;
    Ok(Value::none())
}

pub(crate) fn sfp_restore(this: Value) -> Result<Value> {
    coroutine(move |interp| {
        let transp = ga(interp, &this, "_transport")?;
        let proto = ga(interp, &this, "_proto")?;
        cm(
            interp,
            &transp,
            "set_protocol",
            std::slice::from_ref(&proto),
        )?;
        let resume_reading = ga(interp, &this, "_should_resume_reading")?;
        if truthy(interp, &resume_reading)? {
            cm(interp, &transp, "resume_reading", &[])?;
        }
        let fut = ga(interp, &this, "_write_ready_fut")?;
        if !fut.is_none() {
            cm(interp, &fut, "cancel", &[])?;
        }
        let resume_writing = ga(interp, &this, "_should_resume_writing")?;
        if truthy(interp, &resume_writing)? {
            cm(interp, &proto, "resume_writing", &[])?;
        }
        Ok(Flow::Return(Value::none()))
    })
}

// ── connect_accepted_socket ──────────────────────────────────────────────────

/// `BaseEventLoop.connect_accepted_socket`.
pub(crate) fn connect_accepted_socket(
    this: Value,
    protocol_factory: Value,
    sock: Value,
    ssl: Value,
    ssl_handshake_timeout: Value,
    ssl_shutdown_timeout: Value,
) -> Result<Value> {
    coroutine(move |interp| {
        let ty = ga(interp, &sock, "type")?;
        let stream = module_attr(interp, "socket", "SOCK_STREAM")?;
        if !value_eq(interp, &ty, &stream)? {
            let r = repr_of(interp, &sock)?;
            return Err(raise_named(
                "ValueError",
                format!("A Stream Socket was expected, got {r}"),
            ));
        }
        let has_ssl = truthy(interp, &ssl)?;
        if !ssl_handshake_timeout.is_none() && !has_ssl {
            return Err(raise_named(
                "ValueError",
                "ssl_handshake_timeout is only meaningful with ssl".to_string(),
            ));
        }
        if !ssl_shutdown_timeout.is_none() && !has_ssl {
            return Err(raise_named(
                "ValueError",
                "ssl_shutdown_timeout is only meaningful with ssl".to_string(),
            ));
        }
        asyncio_rt::io_engine::check_loop_open(&this)?;
        let ssl_ctx = asyncio_rt::io_engine::resolve_ssl_context(
            interp,
            if ssl.is_none() { None } else { Some(&ssl) },
            true,
        )?;
        let protocol = call(interp, protocol_factory, &[])?;
        match ssl_ctx {
            None => {
                let transport = asyncio_rt::io_engine::create_socket_transport(
                    interp,
                    this.clone(),
                    sock,
                    protocol.clone(),
                    None,
                    None,
                )?;
                Ok(Flow::Return(Value::tuple(vec![transport, protocol])))
            }
            Some(ctx) => {
                let waiter = asyncio_rt::loop_create_future(interp, &this)?;
                let tls = asyncio_rt::io_engine::TlsLayer::new(
                    interp,
                    ctx,
                    true,
                    None,
                    Some(waiter.clone()),
                )?;
                let transport = asyncio_rt::io_engine::create_socket_transport(
                    interp,
                    this.clone(),
                    sock,
                    protocol.clone(),
                    Some(tls),
                    None,
                )?;
                let transport_err = transport.clone();
                Ok(Flow::Await(
                    waiter,
                    Box::new(move |interp, res| {
                        if let Err(e) = res {
                            let _ = asyncio_rt::io_engine::transport_force_close(
                                interp,
                                &transport_err,
                                None,
                            );
                            return Err(e);
                        }
                        Ok(Flow::Return(Value::tuple(vec![transport, protocol])))
                    }),
                ))
            }
        }
    })
}
