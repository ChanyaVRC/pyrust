// Native Rust `asyncio.windows_events` (issue #3898).
//
// CPython 3.12.3's `Lib/asyncio/windows_events.py`: `IocpProactor` (an I/O
// completion port driving `_overlapped` operations), the overlapped and
// wait-handle futures, `PipeServer`, `ProactorEventLoop` and the Windows
// event loop policies.  The module only exists on Windows; elsewhere
// importing it raises `ImportError('win32 only')` like CPython's guard.
//
// PyRust's `ProactorEventLoop` keeps the native event-loop engine of
// `BaseEventLoop` (timers, TCP, subprocesses, `call_soon_threadsafe`) and
// adds the completion port to each iteration: the loop blocks in
// `GetQueuedCompletionStatus()` with the GIL released, and other threads
// wake it with an empty completion packet.

#[cfg(windows)]
pub(crate) use imp::*;

/// CPython 3.12.3 docstrings of the native `asyncio.windows_events`
/// methods, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let doc = match registry_key {
        "asyncio.windows_events.IocpProactor.wait_for_handle" => {
            "Wait for a handle.\n\n        Return a Future object. The result of the future is \
             True if the wait\n        completed, or False if the wait did not complete (on \
             timeout).\n        "
        }
        "asyncio.windows_events.IocpProactor._unregister" => {
            "Unregister an overlapped object.\n\n        Call this method when its future has \
             been cancelled. The event can\n        already be signalled (pending in the \
             proactor event queue). It is also\n        safe if the event is never signalled \
             (because it was cancelled).\n        "
        }
        _ => return None,
    };
    Some(Some(doc))
}

#[cfg(not(windows))]
use pyrust_derive::pyrust_module;

#[cfg(not(windows))]
use crate::value::Value;

#[cfg(not(windows))]
pyrust_module! {
    constants {
        "INFINITE" => Value::int(0xFFFF_FFFF),
    }
}

/// CPython's `if sys.platform != 'win32': raise ImportError('win32 only')`.
#[cfg(not(windows))]
pub(crate) fn post_load_init(
    _interp: &mut crate::interpreter::Interpreter,
    _module: &std::rc::Rc<std::cell::RefCell<crate::value::PyModule>>,
) -> crate::error::Result<()> {
    Err(crate::error::PyError::named("ImportError", "win32 only"))
}

#[cfg(windows)]
mod imp {
    use super::{FN_PREFIX, MODULE_NAME};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::Duration;

    use pyrust_derive::pyrust_module;

    use crate::builtin_modules::_overlapped::get_queued_completion_status;
    use crate::builtin_modules::_winapi::{
        as_handle, handle_from_value as handle_of, handle_to_value, win_error,
    };
    use crate::builtin_modules::asyncio_proactor_events::{
        asyncio_class, attr_truthy, bind_module_refs, call, class_of_value, class_rc, cm, exc_is,
        exc_of, finish_class, ga, ga_opt, len_of, make_closure, module_attr, opt, repr_of, sa,
        truthy,
    };
    use crate::builtin_modules::asyncio_rt::{self, io_engine::LoopWaker};
    use crate::builtin_modules::contextlib::coroutine::{Flow, coroutine};
    use crate::error::{PyError, Result};
    use crate::interpreter::builtin_args::{
        FromValue, OptValueRef, OptionalArg, PyNumber, PyValue, PyValueRef,
    };
    use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
    use crate::value::{PyModule, Value};

    const MODULE: &str = "asyncio.windows_events";
    const INFINITE: i64 = 0xFFFF_FFFF;
    const ERROR_CONNECTION_REFUSED: i64 = 1225;
    const ERROR_CONNECTION_ABORTED: i64 = 1236;
    const ERROR_IO_PENDING: i64 = 997;
    const ERROR_NETNAME_DELETED: i64 = 64;
    const ERROR_OPERATION_ABORTED: i64 = 995;
    const ERROR_PORT_UNREACHABLE: i64 = 1234;
    const ERROR_PIPE_BUSY: i64 = 231;
    const WAIT_OBJECT_0: i64 = 0;
    const CONNECT_PIPE_INIT_DELAY: f64 = 0.001;
    const CONNECT_PIPE_MAX_DELAY: f64 = 0.100;

    // ── Helpers ──────────────────────────────────────────────────────────────

    fn or_int(v: OptValueRef<'_>, default: i64) -> Value {
        v.as_value().cloned().unwrap_or_else(|| Value::int(default))
    }

    fn this_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
        module_attr(interp, MODULE, name)
    }

    fn ov_fn(interp: &mut Interpreter, name: &str) -> Result<Value> {
        module_attr(interp, "_overlapped", name)
    }

    fn winapi_fn(interp: &mut Interpreter, name: &str) -> Result<Value> {
        module_attr(interp, "_winapi", name)
    }

    fn kw(
        interp: &mut Interpreter,
        f: Value,
        pos: &[Value],
        kw: &[(&str, Value)],
    ) -> Result<Value> {
        asyncio_rt::call_kw(interp, f, pos, kw)
    }

    /// `getattr(type(self).__mro__[...], name)(self, *args)` for an explicit
    /// base class (`super().name(...)`).
    fn call_base(
        interp: &mut Interpreter,
        base: &Value,
        name: &str,
        this: &Value,
        args: &[Value],
        kwargs: &[(&str, Value)],
    ) -> Result<Value> {
        let f = ga(interp, base, name)?;
        let mut pos = Vec::with_capacity(1 + args.len());
        pos.push(this.clone());
        pos.extend_from_slice(args);
        kw(interp, f, &pos, kwargs)
    }

    fn future_class(interp: &mut Interpreter) -> Result<Value> {
        asyncio_rt::asyncio_attr(interp, "Future")
    }

    /// `if self._source_traceback: del self._source_traceback[-1]`.
    fn drop_source_traceback_frame(interp: &mut Interpreter, this: &Value) -> Result<()> {
        let tb = ga_opt(interp, this, "_source_traceback")?;
        if !tb.is_none() && truthy(interp, &tb)? {
            cm(interp, &tb, "pop", &[])?;
        }
        Ok(())
    }

    fn add_source_traceback(interp: &mut Interpreter, this: &Value, context: &Value) -> Result<()> {
        let tb = ga_opt(interp, this, "_source_traceback")?;
        if !tb.is_none() && truthy(interp, &tb)? {
            crate::builtin_modules::operator::setitem_value(
                interp,
                context.clone(),
                Value::string("source_traceback"),
                tb,
            )?;
        }
        Ok(())
    }

    fn get_loop(interp: &mut Interpreter, fut: &Value) -> Result<Value> {
        cm(interp, fut, "get_loop", &[])
    }

    fn hex(interp: &mut Interpreter, v: &Value) -> Result<String> {
        let f = Value::builtin_function("format");
        let s = call(interp, f, &[v.clone(), Value::string("#x")])?;
        Ok(s.as_str().unwrap_or_default().to_string())
    }

    /// `super()._repr_info()`: CPython 3.12's C `Future` has no
    /// `_repr_info`, so these subclasses' `_repr_info()` raise (and their
    /// `repr()` is the plain `Future` one).
    fn future_repr_info(interp: &mut Interpreter, this: &Value) -> Result<Value> {
        let future = future_class(interp)?;
        match ga(interp, &future, "_repr_info") {
            Ok(f) => call(interp, f, std::slice::from_ref(this)),
            Err(e) if e.class_name_is("AttributeError") => Err(PyError::named(
                "AttributeError",
                "'super' object has no attribute '_repr_info'",
            )),
            Err(e) => Err(e),
        }
    }

    fn call_exception_handler(
        interp: &mut Interpreter,
        loop_val: &Value,
        context: Value,
    ) -> Result<()> {
        cm(interp, loop_val, "call_exception_handler", &[context])?;
        Ok(())
    }

    fn ms_from_timeout(interp: &mut Interpreter, timeout: &Value, poll: bool) -> Result<u32> {
        if timeout.is_none() {
            return Ok(INFINITE as u32);
        }
        let secs =
            <PyNumber as FromValue>::try_from_value_with_interp(interp, timeout, "", "timeout")?
                .as_f64();
        if poll && secs < 0.0 {
            return Err(PyError::named("ValueError", "negative timeout"));
        }
        let ms = (secs * 1e3).ceil();
        if poll && ms >= INFINITE as f64 {
            return Err(PyError::named("ValueError", "timeout too big"));
        }
        Ok(ms.clamp(0.0, INFINITE as f64) as u32)
    }

    // ── IocpProactor ─────────────────────────────────────────────────────────

    /// Owner of an `IocpProactor`'s completion port: closed when the
    /// proactor dies unclosed (CPython's `__del__` -> `close()`).
    pub(crate) struct IocpState {
        port: Cell<isize>,
    }

    impl Drop for IocpState {
        fn drop(&mut self) {
            let port = self.port.replace(0);
            if port != 0 {
                // SAFETY: the proactor owned this completion port.
                unsafe { windows_sys::Win32::Foundation::CloseHandle(as_handle(port)) };
            }
        }
    }

    fn check_closed(interp: &mut Interpreter, this: &Value) -> Result<()> {
        if ga(interp, this, "_iocp")?.is_none() {
            return Err(PyError::named("RuntimeError", "IocpProactor is closed"));
        }
        Ok(())
    }

    /// An unbound datagram socket has no OS handle here yet; Windows
    /// auto-binds on the first `WSASendTo`, so bind the wildcard address up
    /// front (a bound or connected socket rejects the call, which is fine).
    fn ensure_udp_handle(interp: &mut Interpreter, sock: &Value) -> Result<()> {
        let Ok(ty) = ga(interp, sock, "type") else {
            return Ok(());
        };
        let dgram = module_attr(interp, "socket", "SOCK_DGRAM")?;
        let same = cm(interp, &ty, "__eq__", &[dgram])?;
        if !truthy(interp, &same)? {
            return Ok(());
        }
        // The family may be an enum member, so try both wildcards rather than
        // comparing it; the wrong one fails to resolve and a bound or
        // connected socket rejects the call, both of which are fine.
        for host in ["0.0.0.0", "::"] {
            let addr = Value::tuple(vec![Value::string(host), Value::int(0)]);
            if cm(interp, sock, "bind", &[addr]).is_ok() {
                break;
            }
        }
        Ok(())
    }

    fn register_with_iocp(interp: &mut Interpreter, this: &Value, obj: &Value) -> Result<()> {
        let registered = ga(interp, this, "_registered")?;
        let present = cm(
            interp,
            &registered,
            "__contains__",
            std::slice::from_ref(obj),
        )?;
        if !truthy(interp, &present)? {
            cm(interp, &registered, "add", std::slice::from_ref(obj))?;
            let fd = cm(interp, obj, "fileno", &[])?;
            let iocp = ga(interp, this, "_iocp")?;
            let create = ov_fn(interp, "CreateIoCompletionPort")?;
            call(interp, create, &[fd, iocp, Value::int(0), Value::int(0)])?;
        }
        Ok(())
    }

    fn proactor_result(interp: &mut Interpreter, this: &Value, value: Value) -> Result<Value> {
        let loop_val = ga(interp, this, "_loop")?;
        let fut = cm(interp, &loop_val, "create_future", &[])?;
        cm(interp, &fut, "set_result", &[value])?;
        Ok(fut)
    }

    fn register(
        interp: &mut Interpreter,
        this: &Value,
        ov: Value,
        obj: Value,
        callback: Value,
    ) -> Result<Value> {
        check_closed(interp, this)?;
        let loop_val = ga(interp, this, "_loop")?;
        let cls = this_attr(interp, "_OverlappedFuture")?;
        let f = kw(
            interp,
            cls,
            std::slice::from_ref(&ov),
            &[("loop", loop_val)],
        )?;
        drop_source_traceback_frame(interp, &f)?;
        let pending = ga(interp, &ov, "pending")?;
        if !truthy(interp, &pending)? {
            match call(
                interp,
                callback.clone(),
                &[Value::none(), Value::none(), ov.clone()],
            ) {
                Ok(value) => {
                    cm(interp, &f, "set_result", &[value])?;
                }
                Err(err) => {
                    let exc = exc_of(interp, err)?;
                    if !exc_is(interp, &exc, "OSError") {
                        return Err(PyError::raised(exc));
                    }
                    cm(interp, &f, "set_exception", &[exc])?;
                }
            }
        }
        let address = ga(interp, &ov, "address")?;
        let cache = ga(interp, this, "_cache")?;
        crate::builtin_modules::operator::setitem_value(
            interp,
            cache,
            address,
            Value::tuple(vec![f.clone(), ov, obj, callback]),
        )?;
        Ok(f)
    }

    fn new_ov(interp: &mut Interpreter) -> Result<Value> {
        crate::builtin_modules::_overlapped::new_overlapped(interp)
    }

    fn is_socket(interp: &mut Interpreter, conn: &Value) -> Result<bool> {
        let cls = module_attr(interp, "socket", "socket")?;
        Ok(asyncio_rt::is_isinstance(interp, conn, &cls))
    }

    /// Run `op`, mapping `BrokenPipeError` to `self._result(empty)`.
    fn start_or_result(
        interp: &mut Interpreter,
        this: &Value,
        conn: &Value,
        ov: Value,
        started: Result<Value>,
        empty: Value,
        callback: Value,
    ) -> Result<Value> {
        if let Err(err) = started {
            let exc = exc_of(interp, err)?;
            if exc_is(interp, &exc, "BrokenPipeError") {
                return proactor_result(interp, this, empty);
            }
            return Err(PyError::raised(exc));
        }
        register(interp, this, ov, conn.clone(), callback)
    }

    fn fileno(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
        cm(interp, obj, "fileno", &[])
    }

    /// A packet's result for its `_OverlappedFuture` (or wait future).
    fn complete(
        interp: &mut Interpreter,
        this: &Value,
        entry: Value,
        transferred: Value,
        key: Value,
    ) -> Result<()> {
        let parts = entry.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
        let [f, ov, obj, callback] = parts.as_slice() else {
            return Err(PyError::named("ValueError", "bad IocpProactor cache entry"));
        };
        let stopped = ga(interp, this, "_stopped_serving")?;
        let is_stopped = cm(interp, &stopped, "__contains__", std::slice::from_ref(obj))
            .and_then(|v| truthy(interp, &v))
            .unwrap_or(false);
        if is_stopped {
            cm(interp, f, "cancel", &[])?;
            return Ok(());
        }
        let done = cm(interp, f, "done", &[])?;
        if truthy(interp, &done)? {
            return Ok(());
        }
        let results = ga(interp, this, "_results")?;
        match call(interp, callback.clone(), &[transferred, key, ov.clone()]) {
            Ok(value) => {
                cm(interp, f, "set_result", &[value])?;
            }
            Err(err) => {
                let exc = exc_of(interp, err)?;
                if !exc_is(interp, &exc, "OSError") {
                    return Err(PyError::raised(exc));
                }
                cm(interp, f, "set_exception", &[exc])?;
            }
        }
        cm(interp, &results, "append", std::slice::from_ref(f))?;
        Ok(())
    }

    /// `IocpProactor._poll(timeout)`; with `waker`, a blocking wait can be
    /// interrupted by the owning loop's `call_soon_threadsafe()`.
    fn poll(
        interp: &mut Interpreter,
        this: &Value,
        mut ms: u32,
        waker: Option<&LoopWaker>,
    ) -> Result<()> {
        let iocp = ga(interp, this, "_iocp")?;
        let port = handle_of(interp, &iocp)?;
        loop {
            let status = match waker {
                Some(waker) if ms != 0 => {
                    if waker.begin_iocp_wait(port) {
                        let status = get_queued_completion_status(interp, port, ms);
                        waker.end_iocp_wait();
                        status
                    } else {
                        get_queued_completion_status(interp, port, 0)
                    }
                }
                _ => get_queued_completion_status(interp, port, ms),
            };
            let (err, transferred, key, address) = match status {
                Ok(None) => break,
                // An empty packet: a loop wake-up.
                Err(0) => {
                    ms = 0;
                    continue;
                }
                Err(code) => return Err(win_error(interp, code)),
                Ok(Some(status)) => status,
            };
            ms = 0;
            let address_val = handle_to_value(address as isize);
            let key_val = handle_to_value(key as isize);
            let cache = ga(interp, this, "_cache")?;
            let entry = cm(interp, &cache, "pop", &[address_val.clone(), Value::none()])?;
            if entry.is_none() {
                let loop_val = ga(interp, this, "_loop")?;
                if !loop_val.is_none() {
                    let debug = cm(interp, &loop_val, "get_debug", &[])?;
                    if truthy(interp, &debug)? {
                        let status = format!(
                            "err={err} transferred={transferred} key={} address={}",
                            hex(interp, &key_val)?,
                            hex(interp, &address_val)?
                        );
                        let context = asyncio_rt::make_py_dict(&[
                            (
                                "message",
                                Value::string(
                                    "GetQueuedCompletionStatus() returned an unexpected event",
                                ),
                            ),
                            ("status", Value::string(status)),
                        ]);
                        call_exception_handler(interp, &loop_val, context)?;
                    }
                }
                if key != 0 && key != usize::MAX {
                    let close = winapi_fn(interp, "CloseHandle")?;
                    call(interp, close, &[key_val])?;
                }
                continue;
            }
            complete(
                interp,
                this,
                entry,
                Value::int(i64::from(transferred)),
                key_val,
            )?;
        }
        let unregistered = ga(interp, this, "_unregistered")?;
        let cache = ga(interp, this, "_cache")?;
        for ov in interp.collect_iterable(&unregistered)? {
            let address = ga(interp, &ov, "address")?;
            cm(interp, &cache, "pop", &[address, Value::none()])?;
        }
        cm(interp, &unregistered, "clear", &[])?;
        Ok(())
    }

    /// One proactor wait of a `ProactorEventLoop` iteration:
    /// `event_list = self._selector.select(timeout)` (the event list is
    /// always processed as empty: completions already resolved futures).
    pub(crate) fn proactor_select(
        interp: &mut Interpreter,
        proactor: &Value,
        timeout: Option<Duration>,
        waker: &LoopWaker,
    ) -> Result<()> {
        if !crate::builtin_modules::macros::native_state::has_native_state::<IocpState>(proactor) {
            let secs = timeout.map_or_else(Value::none, |d| Value::float(d.as_secs_f64()));
            cm(interp, proactor, "select", &[secs])?;
            return Ok(());
        }
        if ga(interp, proactor, "_iocp")?.is_none() {
            if let Some(d) = timeout
                && !d.is_zero()
            {
                interp.release_gil_during(|| std::thread::sleep(d.min(Duration::from_millis(5))));
            }
            return Ok(());
        }
        let results = ga(interp, proactor, "_results")?;
        if !truthy(interp, &results)? {
            let ms = match timeout {
                None => INFINITE as u32,
                Some(d) => (d.as_secs_f64() * 1e3).ceil().min(INFINITE as f64 - 1.0) as u32,
            };
            poll(interp, proactor, ms, Some(waker))?;
        }
        sa(interp, proactor, "_results", Value::list(Vec::new()))
    }

    /// Whether the proactor has overlapped operations in flight.
    pub(crate) fn proactor_has_pending(interp: &mut Interpreter, proactor: &Value) -> bool {
        ga(interp, proactor, "_cache")
            .and_then(|cache| len_of(interp, &cache))
            .is_ok_and(|n| n > 0)
    }

    /// `asyncio.ensure_future(coro, loop=loop)`.
    fn ensure_future(interp: &mut Interpreter, coro: Value, loop_val: &Value) -> Result<Value> {
        let f = asyncio_rt::asyncio_attr(interp, "ensure_future")?;
        kw(interp, f, &[coro], &[("loop", loop_val.clone())])
    }

    /// A task running `BaseEventLoop.<method>(loop, *args)` (the native
    /// engine's socket operation), returning `ret` when given.
    fn native_sock_task(
        interp: &mut Interpreter,
        this: &Value,
        method: &'static str,
        args: Vec<Value>,
        ret: Option<Value>,
    ) -> Result<Value> {
        let loop_val = ga(interp, this, "_loop")?;
        let base = asyncio_rt::asyncio_attr(interp, "BaseEventLoop")?;
        let f = ga(interp, &base, method)?;
        let mut pos = vec![loop_val.clone()];
        pos.extend(args);
        let inner = call(interp, f, &pos)?;
        let coro = match ret {
            None => inner,
            Some(ret) => coroutine(move |_| {
                Ok(Flow::Await(
                    inner,
                    Box::new(move |_, res| res.map(|_| Flow::Return(ret))),
                ))
            })?,
        };
        ensure_future(interp, coro, &loop_val)
    }

    /// `IocpProactor.connect_pipe(address)`'s retry loop.
    fn connect_pipe_step(interp: &mut Interpreter, address: Value, delay: f64) -> Result<Flow> {
        let connect = ov_fn(interp, "ConnectPipe")?;
        match call(interp, connect, std::slice::from_ref(&address)) {
            Ok(handle) => {
                let cls = module_attr(interp, "asyncio.windows_utils", "PipeHandle")?;
                Ok(Flow::Return(call(interp, cls, &[handle])?))
            }
            Err(err) => {
                let exc = exc_of(interp, err)?;
                let winerror = ga_opt(interp, &exc, "winerror")?;
                if winerror.as_int() != Some(ERROR_PIPE_BUSY) {
                    return Err(PyError::raised(exc));
                }
                let delay = (delay * 2.0).min(CONNECT_PIPE_MAX_DELAY);
                let sleep = asyncio_rt::asyncio_attr(interp, "sleep")?;
                let aw = call(interp, sleep, &[Value::float(delay)])?;
                Ok(Flow::Await(
                    aw,
                    Box::new(move |interp, res| {
                        res?;
                        connect_pipe_step(interp, address, delay)
                    }),
                ))
            }
        }
    }

    fn wait_for_handle_impl(
        interp: &mut Interpreter,
        this: &Value,
        handle: Value,
        timeout: Value,
        is_cancel: bool,
    ) -> Result<Value> {
        check_closed(interp, this)?;
        let ms = ms_from_timeout(interp, &timeout, false)?;
        let ov = new_ov(interp)?;
        let iocp = ga(interp, this, "_iocp")?;
        let address = ga(interp, &ov, "address")?;
        let register = ov_fn(interp, "RegisterWaitWithQueue")?;
        let wait_handle = call(
            interp,
            register,
            &[
                handle.clone(),
                iocp,
                address.clone(),
                Value::int(i64::from(ms)),
            ],
        )?;
        let loop_val = ga(interp, this, "_loop")?;
        let f = if is_cancel {
            let cls = this_attr(interp, "_WaitCancelFuture")?;
            kw(
                interp,
                cls,
                &[ov.clone(), handle, wait_handle],
                &[("loop", loop_val)],
            )?
        } else {
            let cls = this_attr(interp, "_WaitHandleFuture")?;
            kw(
                interp,
                cls,
                &[ov.clone(), handle, wait_handle, this.clone()],
                &[("loop", loop_val)],
            )?
        };
        drop_source_traceback_frame(interp, &f)?;
        let fut = f.clone();
        let callback = make_closure(interp, move |interp, _args| cm(interp, &fut, "_poll", &[]))?;
        let cache = ga(interp, this, "_cache")?;
        crate::builtin_modules::operator::setitem_value(
            interp,
            cache,
            address,
            Value::tuple(vec![f.clone(), ov, Value::int(0), callback]),
        )?;
        Ok(f)
    }

    fn proactor_close(interp: &mut Interpreter, this: &Value) -> Result<()> {
        if ga(interp, this, "_iocp")?.is_none() {
            return Ok(());
        }
        let cache = ga(interp, this, "_cache")?;
        let values = cm(interp, &cache, "values", &[])?;
        let wait_cancel = this_attr(interp, "_WaitCancelFuture")?;
        for entry in interp.collect_iterable(&values)? {
            let parts = entry.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
            let Some(fut) = parts.first().cloned() else {
                continue;
            };
            let cancelled = cm(interp, &fut, "cancelled", &[])?;
            if truthy(interp, &cancelled)? || asyncio_rt::is_isinstance(interp, &fut, &wait_cancel)
            {
                continue;
            }
            if let Err(err) = cm(interp, &fut, "cancel", &[]) {
                let exc = exc_of(interp, err)?;
                if !exc_is(interp, &exc, "OSError") {
                    return Err(PyError::raised(exc));
                }
                let loop_val = ga(interp, this, "_loop")?;
                if !loop_val.is_none() {
                    let context = asyncio_rt::make_py_dict(&[
                        ("message", Value::string("Cancelling a future failed")),
                        ("exception", exc),
                        ("future", fut.clone()),
                    ]);
                    add_source_traceback(interp, &fut, &context)?;
                    call_exception_handler(interp, &loop_val, context)?;
                }
            }
        }
        let start = asyncio_rt::monotonic_secs();
        let mut next_msg = start + 1.0;
        while len_of(interp, &cache)? > 0 {
            let now = asyncio_rt::monotonic_secs();
            if next_msg <= now {
                let logger = module_attr(interp, "asyncio.log", "logger")?;
                cm(
                    interp,
                    &logger,
                    "debug",
                    &[
                        Value::string("%r is running after closing for %.1f seconds"),
                        this.clone(),
                        Value::float(now - start),
                    ],
                )?;
                next_msg = asyncio_rt::monotonic_secs() + 1.0;
            }
            poll(interp, this, 1000, None)?;
        }
        sa(interp, this, "_results", Value::list(Vec::new()))?;
        let iocp = ga(interp, this, "_iocp")?;
        crate::builtin_modules::macros::native_state::try_with_native_state::<IocpState, _>(
            this,
            |st| st.port.set(0),
        );
        let close = winapi_fn(interp, "CloseHandle")?;
        call(interp, close, &[iocp])?;
        sa(interp, this, "_iocp", Value::none())
    }

    // ── Wait-handle futures ──────────────────────────────────────────────────

    fn base_wait_init(
        interp: &mut Interpreter,
        this: &Value,
        ov: Value,
        handle: Value,
        wait_handle: Value,
        loop_val: Value,
    ) -> Result<()> {
        let future = future_class(interp)?;
        call_base(
            interp,
            &future,
            "__init__",
            this,
            &[],
            &[("loop", loop_val)],
        )?;
        drop_source_traceback_frame(interp, this)?;
        sa(interp, this, "_ov", ov)?;
        sa(interp, this, "_handle", handle)?;
        sa(interp, this, "_wait_handle", wait_handle)?;
        sa(interp, this, "_registered", Value::bool_(true))
    }

    /// The `except OSError` arm shared by both `_unregister_wait()`s;
    /// `Ok(false)` means "return early".
    fn unregister_failed(interp: &mut Interpreter, this: &Value, err: PyError) -> Result<bool> {
        let exc = exc_of(interp, err)?;
        if !exc_is(interp, &exc, "OSError") {
            return Err(PyError::raised(exc));
        }
        let winerror = ga_opt(interp, &exc, "winerror")?;
        if winerror.as_int() != Some(ERROR_IO_PENDING) {
            let context = asyncio_rt::make_py_dict(&[
                (
                    "message",
                    Value::string("Failed to unregister the wait handle"),
                ),
                ("exception", exc),
                ("future", this.clone()),
            ]);
            add_source_traceback(interp, this, &context)?;
            let loop_val = get_loop(interp, this)?;
            call_exception_handler(interp, &loop_val, context)?;
            return Ok(false);
        }
        Ok(true)
    }

    /// `_WaitCancelFuture.set_result/set_exception`'s `_done_callback` tail.
    fn run_done_callback(interp: &mut Interpreter, this: &Value) -> Result<()> {
        let cb = ga(interp, this, "_done_callback")?;
        if !cb.is_none() {
            call(interp, cb, std::slice::from_ref(this))?;
        }
        Ok(())
    }

    // ── PipeServer / pipe accept loop ────────────────────────────────────────

    fn pipe_server_handle(interp: &mut Interpreter, this: &Value, first: bool) -> Result<Value> {
        let closed = cm(interp, this, "closed", &[])?;
        if truthy(interp, &closed)? {
            return Ok(Value::none());
        }
        let winapi = interp.load_module("_winapi")?;
        let constant = |interp: &mut Interpreter, name: &str| -> Result<i64> {
            Ok(interp.get_attr(&winapi, name)?.as_int().unwrap_or(0))
        };
        let mut flags =
            constant(interp, "PIPE_ACCESS_DUPLEX")? | constant(interp, "FILE_FLAG_OVERLAPPED")?;
        if first {
            flags |= constant(interp, "FILE_FLAG_FIRST_PIPE_INSTANCE")?;
        }
        let mode = constant(interp, "PIPE_TYPE_MESSAGE")?
            | constant(interp, "PIPE_READMODE_MESSAGE")?
            | constant(interp, "PIPE_WAIT")?;
        let address = ga(interp, this, "_address")?;
        let bufsize = module_attr(interp, "asyncio.windows_utils", "BUFSIZE")?;
        let unlimited = constant(interp, "PIPE_UNLIMITED_INSTANCES")?;
        let wait_forever = constant(interp, "NMPWAIT_WAIT_FOREVER")?;
        let create = interp.get_attr(&winapi, "CreateNamedPipe")?;
        let h = call(
            interp,
            create,
            &[
                address,
                Value::int(flags),
                Value::int(mode),
                Value::int(unlimited),
                bufsize.clone(),
                bufsize,
                Value::int(wait_forever),
                Value::int(0),
            ],
        )?;
        let cls = module_attr(interp, "asyncio.windows_utils", "PipeHandle")?;
        let pipe = call(interp, cls, &[h])?;
        let free = ga(interp, this, "_free_instances")?;
        cm(interp, &free, "add", std::slice::from_ref(&pipe))?;
        Ok(pipe)
    }

    /// `ProactorEventLoop.start_serving_pipe()`'s nested `loop_accept_pipe`.
    fn loop_accept_pipe(
        interp: &mut Interpreter,
        this: &Value,
        server: &Value,
        protocol_factory: &Value,
        address: &Value,
        f: Value,
        again: &Value,
    ) -> Result<()> {
        let mut pipe = Value::none();
        let body = (|| -> Result<Value> {
            if !f.is_none() && truthy(interp, &f)? {
                pipe = cm(interp, &f, "result", &[])?;
                let free = ga(interp, server, "_free_instances")?;
                cm(interp, &free, "discard", std::slice::from_ref(&pipe))?;
                let closed = cm(interp, server, "closed", &[])?;
                if truthy(interp, &closed)? {
                    cm(interp, &pipe, "close", &[])?;
                    return Ok(Value::none());
                }
                let protocol = call(interp, protocol_factory.clone(), &[])?;
                let extra = asyncio_rt::make_py_dict(&[("addr", address.clone())]);
                let make = ga(interp, this, "_make_duplex_pipe_transport")?;
                kw(interp, make, &[pipe.clone(), protocol], &[("extra", extra)])?;
            }
            pipe = cm(interp, server, "_get_unconnected_pipe", &[])?;
            if pipe.is_none() {
                return Ok(Value::none());
            }
            let proactor = ga(interp, this, "_proactor")?;
            cm(
                interp,
                &proactor,
                "accept_pipe",
                std::slice::from_ref(&pipe),
            )
        })();
        let pipe_open = |interp: &mut Interpreter, pipe: &Value| -> Result<bool> {
            if pipe.is_none() || !truthy(interp, pipe)? {
                return Ok(false);
            }
            let fd = cm(interp, pipe, "fileno", &[])?;
            Ok(fd.as_int() != Some(-1))
        };
        match body {
            Ok(fut) if fut.is_none() => Ok(()),
            Ok(fut) => {
                sa(interp, server, "_accept_pipe_future", fut.clone())?;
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
                if exc_is(interp, &exc, "BrokenPipeError") {
                    if pipe_open(interp, &pipe)? {
                        cm(interp, &pipe, "close", &[])?;
                    }
                    cm(interp, this, "call_soon", std::slice::from_ref(again))?;
                    Ok(())
                } else if exc_is(interp, &exc, "OSError") {
                    if pipe_open(interp, &pipe)? {
                        let context = asyncio_rt::make_py_dict(&[
                            ("message", Value::string("Pipe accept failed")),
                            ("exception", exc),
                            ("pipe", pipe.clone()),
                        ]);
                        call_exception_handler(interp, this, context)?;
                        cm(interp, &pipe, "close", &[])?;
                    } else {
                        let debug = cm(interp, this, "get_debug", &[])?;
                        if truthy(interp, &debug)? {
                            let logger = module_attr(interp, "asyncio.log", "logger")?;
                            let warning = ga(interp, &logger, "warning")?;
                            kw(
                                interp,
                                warning,
                                &[Value::string("Accept pipe failed on pipe %r"), pipe.clone()],
                                &[("exc_info", Value::bool_(true))],
                            )?;
                        }
                    }
                    cm(interp, this, "call_soon", std::slice::from_ref(again))?;
                    Ok(())
                } else if asyncio_rt::is_cancelled_error_val(interp, &exc) {
                    if !pipe.is_none() && truthy(interp, &pipe)? {
                        cm(interp, &pipe, "close", &[])?;
                    }
                    Ok(())
                } else {
                    Err(PyError::raised(exc))
                }
            }
        }
    }

    // ── Module ───────────────────────────────────────────────────────────────

    pyrust_module! {
        constants {
            "NULL" => Value::int(0),
            "INFINITE" => Value::int(INFINITE),
            "ERROR_CONNECTION_REFUSED" => Value::int(ERROR_CONNECTION_REFUSED),
            "ERROR_CONNECTION_ABORTED" => Value::int(ERROR_CONNECTION_ABORTED),
            "CONNECT_PIPE_INIT_DELAY" => Value::float(CONNECT_PIPE_INIT_DELAY),
            "CONNECT_PIPE_MAX_DELAY" => Value::float(CONNECT_PIPE_MAX_DELAY),
        }

        class _OverlappedFuture {
            fn __init__(
                #[positional_only] self_val: PyValueRef<'_>,
                ov: PyValue,
                #[keyword_only] #[default(OptionalArg::Omitted)] r#loop: OptValueRef<'_>,
            ) -> Result<Value> {
                let this = self_val.0;
                let future = future_class(_interp)?;
                call_base(_interp, &future, "__init__", this, &[], &[("loop", opt(r#loop))])?;
                drop_source_traceback_frame(_interp, this)?;
                sa(_interp, this, "_ov", ov.0)?;
                Ok(Value::none())
            }

            fn _repr_info(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let this = self_val.0;
                let info = future_repr_info(_interp, this)?;
                let ov = ga(_interp, this, "_ov")?;
                if !ov.is_none() {
                    let pending = ga(_interp, &ov, "pending")?;
                    let state = if truthy(_interp, &pending)? { "pending" } else { "completed" };
                    let address = ga(_interp, &ov, "address")?;
                    let text = format!("overlapped=<{state}, {}>", hex(_interp, &address)?);
                    cm(_interp, &info, "insert", &[Value::int(1), Value::string(text)])?;
                }
                Ok(info)
            }
            fn _cancel_overlapped(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let this = self_val.0;
                let ov = ga(_interp, this, "_ov")?;
                if ov.is_none() {
                    return Ok(Value::none());
                }
                if let Err(err) = cm(_interp, &ov, "cancel", &[]) {
                    let exc = exc_of(_interp, err)?;
                    if !exc_is(_interp, &exc, "OSError") {
                        return Err(PyError::raised(exc));
                    }
                    let context = asyncio_rt::make_py_dict(&[
                        ("message", Value::string("Cancelling an overlapped future failed")),
                        ("exception", exc),
                        ("future", this.clone()),
                    ]);
                    add_source_traceback(_interp, this, &context)?;
                    let loop_val = get_loop(_interp, this)?;
                    call_exception_handler(_interp, &loop_val, context)?;
                }
                sa(_interp, this, "_ov", Value::none())?;
                Ok(Value::none())
            }

            fn cancel(
                #[positional_only] self_val: PyValueRef<'_>,
                #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
            ) -> Result<Value> {
                let this = self_val.0;
                cm(_interp, this, "_cancel_overlapped", &[])?;
                let future = future_class(_interp)?;
                call_base(_interp, &future, "cancel", this, &[], &[("msg", opt(msg))])
            }

            fn set_exception(#[positional_only] self_val: PyValueRef<'_>, exception: PyValue) -> Result<Value> {
                let this = self_val.0;
                let future = future_class(_interp)?;
                call_base(_interp, &future, "set_exception", this, &[exception.0], &[])?;
                cm(_interp, this, "_cancel_overlapped", &[])?;
                Ok(Value::none())
            }

            fn set_result(#[positional_only] self_val: PyValueRef<'_>, result: PyValue) -> Result<Value> {
                let this = self_val.0;
                let future = future_class(_interp)?;
                call_base(_interp, &future, "set_result", this, &[result.0], &[])?;
                sa(_interp, this, "_ov", Value::none())?;
                Ok(Value::none())
            }
        }

        class _BaseWaitHandleFuture {
            fn __init__(
                #[positional_only] self_val: PyValueRef<'_>,
                ov: PyValue,
                handle: PyValue,
                wait_handle: PyValue,
                #[keyword_only] #[default(OptionalArg::Omitted)] r#loop: OptValueRef<'_>,
            ) -> Result<Value> {
                base_wait_init(_interp, self_val.0, ov.0, handle.0, wait_handle.0, opt(r#loop))?;
                Ok(Value::none())
            }

            fn _poll(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let handle = ga(_interp, self_val.0, "_handle")?;
                let wait = winapi_fn(_interp, "WaitForSingleObject")?;
                let res = call(_interp, wait, &[handle, Value::int(0)])?;
                Ok(Value::bool_(res.as_int() == Some(WAIT_OBJECT_0)))
            }

            fn _repr_info(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let this = self_val.0;
                let info = future_repr_info(_interp, this)?;
                let handle = ga(_interp, this, "_handle")?;
                let text = format!("handle={}", hex(_interp, &handle)?);
                cm(_interp, &info, "append", &[Value::string(text)])?;
                if !handle.is_none() {
                    let signaled = cm(_interp, this, "_poll", &[])?;
                    let state = if truthy(_interp, &signaled)? { "signaled" } else { "waiting" };
                    cm(_interp, &info, "append", &[Value::string(state)])?;
                }
                let wait_handle = ga(_interp, this, "_wait_handle")?;
                if !wait_handle.is_none() {
                    let text = format!("wait_handle={}", hex(_interp, &wait_handle)?);
                    cm(_interp, &info, "append", &[Value::string(text)])?;
                }
                Ok(info)
            }
            fn _unregister_wait_cb(#[positional_only] self_val: PyValueRef<'_>, _fut: PyValue) -> Result<Value> {
                sa(_interp, self_val.0, "_ov", Value::none())?;
                Ok(Value::none())
            }

            fn _unregister_wait(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let this = self_val.0;
                if !attr_truthy(_interp, this, "_registered")? {
                    return Ok(Value::none());
                }
                sa(_interp, this, "_registered", Value::bool_(false))?;
                let wait_handle = ga(_interp, this, "_wait_handle")?;
                sa(_interp, this, "_wait_handle", Value::none())?;
                let unregister = ov_fn(_interp, "UnregisterWait")?;
                if let Err(err) = call(_interp, unregister, &[wait_handle])
                    && !unregister_failed(_interp, this, err)?
                {
                    return Ok(Value::none());
                }
                cm(_interp, this, "_unregister_wait_cb", &[Value::none()])?;
                Ok(Value::none())
            }

            fn cancel(
                #[positional_only] self_val: PyValueRef<'_>,
                #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
            ) -> Result<Value> {
                let this = self_val.0;
                cm(_interp, this, "_unregister_wait", &[])?;
                let future = future_class(_interp)?;
                call_base(_interp, &future, "cancel", this, &[], &[("msg", opt(msg))])
            }

            fn set_exception(#[positional_only] self_val: PyValueRef<'_>, exception: PyValue) -> Result<Value> {
                let this = self_val.0;
                cm(_interp, this, "_unregister_wait", &[])?;
                let future = future_class(_interp)?;
                call_base(_interp, &future, "set_exception", this, &[exception.0], &[])?;
                Ok(Value::none())
            }

            fn set_result(#[positional_only] self_val: PyValueRef<'_>, result: PyValue) -> Result<Value> {
                let this = self_val.0;
                cm(_interp, this, "_unregister_wait", &[])?;
                let future = future_class(_interp)?;
                call_base(_interp, &future, "set_result", this, &[result.0], &[])?;
                Ok(Value::none())
            }
        }

        class _WaitCancelFuture {
            fn __init__(
                #[positional_only] self_val: PyValueRef<'_>,
                ov: PyValue,
                event: PyValue,
                wait_handle: PyValue,
                #[keyword_only] #[default(OptionalArg::Omitted)] r#loop: OptValueRef<'_>,
            ) -> Result<Value> {
                let this = self_val.0;
                base_wait_init(_interp, this, ov.0, event.0, wait_handle.0, opt(r#loop))?;
                sa(_interp, this, "_done_callback", Value::none())?;
                Ok(Value::none())
            }

            fn cancel(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Err(PyError::named("RuntimeError", "_WaitCancelFuture must not be cancelled"))
            }

            fn set_result(#[positional_only] self_val: PyValueRef<'_>, result: PyValue) -> Result<Value> {
                let this = self_val.0;
                let base = this_attr(_interp, "_BaseWaitHandleFuture")?;
                call_base(_interp, &base, "set_result", this, &[result.0], &[])?;
                run_done_callback(_interp, this)?;
                Ok(Value::none())
            }

            fn set_exception(#[positional_only] self_val: PyValueRef<'_>, exception: PyValue) -> Result<Value> {
                let this = self_val.0;
                let base = this_attr(_interp, "_BaseWaitHandleFuture")?;
                call_base(_interp, &base, "set_exception", this, &[exception.0], &[])?;
                run_done_callback(_interp, this)?;
                Ok(Value::none())
            }
        }

        class _WaitHandleFuture {
            fn __init__(
                #[positional_only] self_val: PyValueRef<'_>,
                ov: PyValue,
                handle: PyValue,
                wait_handle: PyValue,
                proactor: PyValue,
                #[keyword_only] #[default(OptionalArg::Omitted)] r#loop: OptValueRef<'_>,
            ) -> Result<Value> {
                let this = self_val.0;
                base_wait_init(_interp, this, ov.0, handle.0, wait_handle.0, opt(r#loop))?;
                sa(_interp, this, "_proactor", proactor.0)?;
                sa(_interp, this, "_unregister_proactor", Value::bool_(true))?;
                let create = ov_fn(_interp, "CreateEvent")?;
                let event = call(
                    _interp,
                    create,
                    &[Value::none(), Value::bool_(true), Value::bool_(false), Value::none()],
                )?;
                sa(_interp, this, "_event", event)?;
                sa(_interp, this, "_event_fut", Value::none())?;
                Ok(Value::none())
            }

            fn _unregister_wait_cb(#[positional_only] self_val: PyValueRef<'_>, fut: PyValue) -> Result<Value> {
                let this = self_val.0;
                let event = ga(_interp, this, "_event")?;
                if !event.is_none() {
                    let close = winapi_fn(_interp, "CloseHandle")?;
                    call(_interp, close, &[event])?;
                    sa(_interp, this, "_event", Value::none())?;
                    sa(_interp, this, "_event_fut", Value::none())?;
                }
                let proactor = ga(_interp, this, "_proactor")?;
                let ov = ga(_interp, this, "_ov")?;
                cm(_interp, &proactor, "_unregister", &[ov])?;
                sa(_interp, this, "_proactor", Value::none())?;
                let base = this_attr(_interp, "_BaseWaitHandleFuture")?;
                call_base(_interp, &base, "_unregister_wait_cb", this, &[fut.0], &[])?;
                Ok(Value::none())
            }

            fn _unregister_wait(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let this = self_val.0;
                if !attr_truthy(_interp, this, "_registered")? {
                    return Ok(Value::none());
                }
                sa(_interp, this, "_registered", Value::bool_(false))?;
                let wait_handle = ga(_interp, this, "_wait_handle")?;
                sa(_interp, this, "_wait_handle", Value::none())?;
                let event = ga(_interp, this, "_event")?;
                let unregister = ov_fn(_interp, "UnregisterWaitEx")?;
                if let Err(err) = call(_interp, unregister, &[wait_handle, event.clone()])
                    && !unregister_failed(_interp, this, err)?
                {
                    return Ok(Value::none());
                }
                let proactor = ga(_interp, this, "_proactor")?;
                let cb = ga(_interp, this, "_unregister_wait_cb")?;
                let event_fut = cm(_interp, &proactor, "_wait_cancel", &[event, cb])?;
                sa(_interp, this, "_event_fut", event_fut)?;
                Ok(Value::none())
            }
        }

        class PipeServer {
            fn __init__(#[positional_only] self_val: PyValueRef<'_>, address: PyValue) -> Result<Value> {
                let this = self_val.0;
                sa(_interp, this, "_address", address.0)?;
                let weakset = module_attr(_interp, "weakref", "WeakSet")?;
                let free = call(_interp, weakset, &[])?;
                sa(_interp, this, "_free_instances", free)?;
                sa(_interp, this, "_pipe", Value::none())?;
                sa(_interp, this, "_accept_pipe_future", Value::none())?;
                let pipe = cm(_interp, this, "_server_pipe_handle", &[Value::bool_(true)])?;
                sa(_interp, this, "_pipe", pipe)?;
                Ok(Value::none())
            }

            fn _get_unconnected_pipe(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let this = self_val.0;
                let tmp = ga(_interp, this, "_pipe")?;
                let pipe = cm(_interp, this, "_server_pipe_handle", &[Value::bool_(false)])?;
                sa(_interp, this, "_pipe", pipe)?;
                Ok(tmp)
            }

            fn _server_pipe_handle(#[positional_only] self_val: PyValueRef<'_>, first: PyValue) -> Result<Value> {
                let first = truthy(_interp, &first.0)?;
                pipe_server_handle(_interp, self_val.0, first)
            }

            fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                Ok(Value::bool_(ga(_interp, self_val.0, "_address")?.is_none()))
            }

            fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let this = self_val.0;
                let fut = ga(_interp, this, "_accept_pipe_future")?;
                if !fut.is_none() {
                    cm(_interp, &fut, "cancel", &[])?;
                    sa(_interp, this, "_accept_pipe_future", Value::none())?;
                }
                if !ga(_interp, this, "_address")?.is_none() {
                    let free = ga(_interp, this, "_free_instances")?;
                    for pipe in _interp.collect_iterable(&free)? {
                        cm(_interp, &pipe, "close", &[])?;
                    }
                    sa(_interp, this, "_pipe", Value::none())?;
                    sa(_interp, this, "_address", Value::none())?;
                    cm(_interp, &free, "clear", &[])?;
                }
                Ok(Value::none())
            }

            fn __del__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                cm(_interp, self_val.0, "close", &[])
            }
        }

        class ProactorEventLoop {
            fn __init__(
                #[positional_only] self_val: PyValueRef<'_>,
                #[default(OptionalArg::Omitted)] proactor: OptValueRef<'_>,
            ) -> Result<Value> {
                let mut proactor = opt(proactor);
                if proactor.is_none() {
                    let cls = this_attr(_interp, "IocpProactor")?;
                    proactor = call(_interp, cls, &[])?;
                }
                let base = module_attr(_interp, "asyncio.proactor_events", "BaseProactorEventLoop")?;
                call_base(_interp, &base, "__init__", self_val.0, &[proactor], &[])?;
                Ok(Value::none())
            }

            fn run_forever(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let base = asyncio_rt::asyncio_attr(_interp, "BaseEventLoop")?;
                call_base(_interp, &base, "run_forever", self_val.0, &[], &[])
            }

            fn create_pipe_connection(
                #[positional_only] self_val: PyValueRef<'_>,
                protocol_factory: PyValue,
                address: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                let this = self_val.0.clone();
                let factory = protocol_factory.0;
                let address = address.0;
                coroutine(move |interp| {
                    let proactor = ga(interp, &this, "_proactor")?;
                    let f = cm(interp, &proactor, "connect_pipe", std::slice::from_ref(&address))?;
                    Ok(Flow::Await(
                        f,
                        Box::new(move |interp, res| {
                            let pipe = res?;
                            let protocol = call(interp, factory, &[])?;
                            let extra = asyncio_rt::make_py_dict(&[("addr", address)]);
                            let make = ga(interp, &this, "_make_duplex_pipe_transport")?;
                            let trans = kw(interp, make, &[pipe, protocol.clone()], &[("extra", extra)])?;
                            Ok(Flow::Return(Value::tuple(vec![trans, protocol])))
                        }),
                    ))
                })
            }

            fn start_serving_pipe(
                #[positional_only] self_val: PyValueRef<'_>,
                protocol_factory: PyValue,
                address: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                let this = self_val.0.clone();
                let factory = protocol_factory.0;
                let address = address.0;
                coroutine(move |interp| {
                    let cls = this_attr(interp, "PipeServer")?;
                    let server = call(interp, cls, std::slice::from_ref(&address))?;
                    let slot: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
                    let slot_in = Rc::clone(&slot);
                    let (lp, srv) = (this.clone(), server.clone());
                    let step = make_closure(interp, move |interp, args| {
                        let again = slot_in.borrow().clone().unwrap_or_else(Value::none);
                        let f = args.first().cloned().unwrap_or_else(Value::none);
                        loop_accept_pipe(interp, &lp, &srv, &factory, &address, f, &again)?;
                        Ok(Value::none())
                    })?;
                    *slot.borrow_mut() = Some(step.clone());
                    cm(interp, &this, "call_soon", &[step])?;
                    Ok(Flow::Return(Value::list(vec![server])))
                })
            }
        }

        #[native_state(IocpState)]
        class IocpProactor {
            fn __init__(
                #[positional_only] self_val: PyValueRef<'_>,
                #[default(OptionalArg::Omitted)] concurrency: OptValueRef<'_>,
            ) -> Result<Value> {
                let this = self_val.0;
                sa(_interp, this, "_loop", Value::none())?;
                sa(_interp, this, "_results", Value::list(Vec::new()))?;
                let create = ov_fn(_interp, "CreateIoCompletionPort")?;
                let invalid = ov_fn(_interp, "INVALID_HANDLE_VALUE")?;
                let iocp = call(_interp, create, &[invalid, Value::int(0), Value::int(0), or_int(concurrency, INFINITE)])?;
                let port = handle_of(_interp, &iocp)?;
                if has_state(this) {
                    with_state(this, |st| {
                        st.port.set(port);
                        Ok(())
                    })?;
                } else {
                    set_state(this, IocpState { port: Cell::new(port) })?;
                }
                sa(_interp, this, "_iocp", iocp)?;
                sa(_interp, this, "_cache", asyncio_rt::make_py_dict(&[]))?;
                let weakset = module_attr(_interp, "weakref", "WeakSet")?;
                let registered = call(_interp, weakset.clone(), &[])?;
                sa(_interp, this, "_registered", registered)?;
                sa(_interp, this, "_unregistered", Value::list(Vec::new()))?;
                let stopped = call(_interp, weakset, &[])?;
                sa(_interp, this, "_stopped_serving", stopped)?;
                Ok(Value::none())
            }

            fn _check_closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                check_closed(_interp, self_val.0)?;
                Ok(Value::none())
            }

            fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let this = self_val.0;
                let cache = ga(_interp, this, "_cache")?;
                let results = ga(_interp, this, "_results")?;
                let mut info = vec![
                    format!("overlapped#={}", len_of(_interp, &cache)?),
                    format!("result#={}", len_of(_interp, &results)?),
                ];
                if ga(_interp, this, "_iocp")?.is_none() {
                    info.push("closed".to_string());
                }
                Ok(Value::string(format!(
                    "<{} {}>",
                    value_type_name_str(this),
                    info.join(" ")
                )))
            }

            fn set_loop(#[positional_only] self_val: PyValueRef<'_>, r#loop: PyValue) -> Result<Value> {
                sa(_interp, self_val.0, "_loop", r#loop.0)?;
                Ok(Value::none())
            }

            fn select(
                #[positional_only] self_val: PyValueRef<'_>,
                #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
            ) -> Result<Value> {
                let this = self_val.0;
                let results = ga(_interp, this, "_results")?;
                if !truthy(_interp, &results)? {
                    cm(_interp, this, "_poll", &[opt(timeout)])?;
                }
                let tmp = ga(_interp, this, "_results")?;
                sa(_interp, this, "_results", Value::list(Vec::new()))?;
                Ok(tmp)
            }

            fn _result(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
                proactor_result(_interp, self_val.0, value.0)
            }

            #[staticmethod]
            fn finish_socket_func(trans: PyValue, key: PyValue, ov: PyValue) -> Result<Value> {
                let _ = (trans, key);
                match cm(_interp, &ov.0, "getresult", &[]) {
                    Ok(v) => Ok(v),
                    Err(err) => {
                        let exc = exc_of(_interp, err)?;
                        if exc_is(_interp, &exc, "OSError") {
                            let winerror = ga_opt(_interp, &exc, "winerror")?.as_int();
                            if matches!(winerror, Some(ERROR_NETNAME_DELETED | ERROR_OPERATION_ABORTED)) {
                                let args = ga(_interp, &exc, "args")?;
                                let cls = module_attr(_interp, "builtins", "ConnectionResetError")?;
                                let star = _interp.collect_iterable(&args)?;
                                let reset = call(_interp, cls, &star)?;
                                return Err(PyError::raised(reset));
                            }
                        }
                        Err(PyError::raised(exc))
                    }
                }
            }

            #[classmethod]
            fn _finish_recvfrom(
                #[positional_only] cls: PyValueRef<'_>,
                trans: PyValue,
                key: PyValue,
                ov: PyValue,
                #[keyword_only] empty_result: PyValue,
            ) -> Result<Value> {
                let finish = ga(_interp, cls.0, "finish_socket_func")?;
                match call(_interp, finish, &[trans.0, key.0, ov.0]) {
                    Ok(v) => Ok(v),
                    Err(err) => {
                        let exc = exc_of(_interp, err)?;
                        if exc_is(_interp, &exc, "OSError")
                            && ga_opt(_interp, &exc, "winerror")?.as_int() == Some(ERROR_PORT_UNREACHABLE)
                        {
                            return Ok(Value::tuple(vec![empty_result.0, Value::none()]));
                        }
                        Err(PyError::raised(exc))
                    }
                }
            }

            fn recv(
                #[positional_only] self_val: PyValueRef<'_>,
                conn: PyValue,
                nbytes: PyValue,
                #[default(OptionalArg::Omitted)] flags: OptValueRef<'_>,
            ) -> Result<Value> {
                let (this, conn) = (self_val.0, conn.0);
                register_with_iocp(_interp, this, &conn)?;
                let ov = new_ov(_interp)?;
                let fd = fileno(_interp, &conn)?;
                let started = if is_socket(_interp, &conn)? {
                    cm(_interp, &ov, "WSARecv", &[fd, nbytes.0, or_int(flags, 0)])
                } else {
                    cm(_interp, &ov, "ReadFile", &[fd, nbytes.0])
                };
                let cb = ga(_interp, this, "finish_socket_func")?;
                start_or_result(_interp, this, &conn, ov, started, Value::bytes(Vec::new()), cb)
            }

            fn recv_into(
                #[positional_only] self_val: PyValueRef<'_>,
                conn: PyValue,
                buf: PyValue,
                #[default(OptionalArg::Omitted)] flags: OptValueRef<'_>,
            ) -> Result<Value> {
                let (this, conn) = (self_val.0, conn.0);
                register_with_iocp(_interp, this, &conn)?;
                let ov = new_ov(_interp)?;
                let fd = fileno(_interp, &conn)?;
                let started = if is_socket(_interp, &conn)? {
                    cm(_interp, &ov, "WSARecvInto", &[fd, buf.0, or_int(flags, 0)])
                } else {
                    cm(_interp, &ov, "ReadFileInto", &[fd, buf.0])
                };
                let cb = ga(_interp, this, "finish_socket_func")?;
                start_or_result(_interp, this, &conn, ov, started, Value::int(0), cb)
            }

            fn recvfrom(
                #[positional_only] self_val: PyValueRef<'_>,
                conn: PyValue,
                nbytes: PyValue,
                #[default(OptionalArg::Omitted)] flags: OptValueRef<'_>,
            ) -> Result<Value> {
                let (this, conn) = (self_val.0, conn.0);
                register_with_iocp(_interp, this, &conn)?;
                let ov = new_ov(_interp)?;
                let fd = fileno(_interp, &conn)?;
                let started = cm(_interp, &ov, "WSARecvFrom", &[fd, nbytes.0, or_int(flags, 0)]);
                let finish = ga(_interp, this, "_finish_recvfrom")?;
                let partial = module_attr(_interp, "functools", "partial")?;
                let cb = kw(_interp, partial, &[finish], &[("empty_result", Value::bytes(Vec::new()))])?;
                let empty = Value::tuple(vec![Value::bytes(Vec::new()), Value::none()]);
                start_or_result(_interp, this, &conn, ov, started, empty, cb)
            }

            fn recvfrom_into(
                #[positional_only] self_val: PyValueRef<'_>,
                conn: PyValue,
                buf: PyValue,
                #[default(OptionalArg::Omitted)] flags: OptValueRef<'_>,
            ) -> Result<Value> {
                let (this, conn) = (self_val.0, conn.0);
                register_with_iocp(_interp, this, &conn)?;
                let ov = new_ov(_interp)?;
                let fd = fileno(_interp, &conn)?;
                let started = cm(_interp, &ov, "WSARecvFromInto", &[fd, buf.0, or_int(flags, 0)]);
                let finish = ga(_interp, this, "_finish_recvfrom")?;
                let partial = module_attr(_interp, "functools", "partial")?;
                let cb = kw(_interp, partial, &[finish], &[("empty_result", Value::int(0))])?;
                let empty = Value::tuple(vec![Value::int(0), Value::none()]);
                start_or_result(_interp, this, &conn, ov, started, empty, cb)
            }

            fn sendto(
                #[positional_only] self_val: PyValueRef<'_>,
                conn: PyValue,
                buf: PyValue,
                #[default(OptionalArg::Omitted)] flags: OptValueRef<'_>,
                #[default(OptionalArg::Omitted)] addr: OptValueRef<'_>,
            ) -> Result<Value> {
                let (this, conn) = (self_val.0, conn.0);
                ensure_udp_handle(_interp, &conn)?;
                register_with_iocp(_interp, this, &conn)?;
                let ov = new_ov(_interp)?;
                let fd = fileno(_interp, &conn)?;
                cm(_interp, &ov, "WSASendTo", &[fd, buf.0, or_int(flags, 0), opt(addr)])?;
                let cb = ga(_interp, this, "finish_socket_func")?;
                register(_interp, this, ov, conn, cb)
            }

            fn send(
                #[positional_only] self_val: PyValueRef<'_>,
                conn: PyValue,
                buf: PyValue,
                #[default(OptionalArg::Omitted)] flags: OptValueRef<'_>,
            ) -> Result<Value> {
                let (this, conn) = (self_val.0, conn.0);
                register_with_iocp(_interp, this, &conn)?;
                let ov = new_ov(_interp)?;
                let fd = fileno(_interp, &conn)?;
                if is_socket(_interp, &conn)? {
                    cm(_interp, &ov, "WSASend", &[fd, buf.0, or_int(flags, 0)])?;
                } else {
                    cm(_interp, &ov, "WriteFile", &[fd, buf.0])?;
                }
                let cb = ga(_interp, this, "finish_socket_func")?;
                register(_interp, this, ov, conn, cb)
            }

            fn accept(#[positional_only] self_val: PyValueRef<'_>, listener: PyValue) -> Result<Value> {
                // PyRust sockets own their OS socket only once bound or
                // connected, so the accept runs on the native engine.
                check_closed(_interp, self_val.0)?;
                native_sock_task(_interp, self_val.0, "sock_accept", vec![listener.0], None)
            }

            fn connect(
                #[positional_only] self_val: PyValueRef<'_>,
                conn: PyValue,
                address: PyValue,
            ) -> Result<Value> {
                let this = self_val.0;
                check_closed(_interp, this)?;
                let conn = conn.0;
                let ty = ga(_interp, &conn, "type")?;
                let dgram = module_attr(_interp, "socket", "SOCK_DGRAM")?;
                let is_dgram = crate::builtin_modules::mp_rt::py_eq(_interp, ty, dgram)?;
                let ret = if is_dgram { Value::none() } else { conn.clone() };
                native_sock_task(_interp, this, "sock_connect", vec![conn, address.0], Some(ret))
            }

            fn sendfile(
                #[positional_only] self_val: PyValueRef<'_>,
                sock: PyValue,
                file: PyValue,
                offset: PyValue,
                count: PyValue,
            ) -> Result<Value> {
                let (this, sock) = (self_val.0, sock.0);
                register_with_iocp(_interp, this, &sock)?;
                let ov = new_ov(_interp)?;
                let offset = offset.0.as_int().unwrap_or(0);
                let file_fd = cm(_interp, &file.0, "fileno", &[])?;
                let get_osfhandle = module_attr(_interp, "msvcrt", "get_osfhandle")?;
                let file_handle = call(_interp, get_osfhandle, &[file_fd])?;
                let fd = fileno(_interp, &sock)?;
                cm(
                    _interp,
                    &ov,
                    "TransmitFile",
                    &[
                        fd,
                        file_handle,
                        Value::int(offset & 0xffff_ffff),
                        Value::int((offset >> 32) & 0xffff_ffff),
                        count.0,
                        Value::int(0),
                        Value::int(0),
                    ],
                )?;
                let cb = ga(_interp, this, "finish_socket_func")?;
                register(_interp, this, ov, sock, cb)
            }

            fn accept_pipe(#[positional_only] self_val: PyValueRef<'_>, pipe: PyValue) -> Result<Value> {
                let (this, pipe) = (self_val.0, pipe.0);
                register_with_iocp(_interp, this, &pipe)?;
                let ov = new_ov(_interp)?;
                let fd = fileno(_interp, &pipe)?;
                let connected = cm(_interp, &ov, "ConnectNamedPipe", &[fd])?;
                if truthy(_interp, &connected)? {
                    return proactor_result(_interp, this, pipe);
                }
                let result_pipe = pipe.clone();
                let cb = make_closure(_interp, move |interp, args| {
                    let ov = args.get(2).cloned().unwrap_or_else(Value::none);
                    cm(interp, &ov, "getresult", &[])?;
                    Ok(result_pipe.clone())
                })?;
                register(_interp, this, ov, pipe, cb)
            }

            fn connect_pipe(#[positional_only] _self: PyValueRef<'_>, address: PyValue) -> Result<Value> {
                let _ = _interp;
                let address = address.0;
                coroutine(move |interp| connect_pipe_step(interp, address, CONNECT_PIPE_INIT_DELAY))
            }

            fn wait_for_handle(
                #[positional_only] self_val: PyValueRef<'_>,
                handle: PyValue,
                #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
            ) -> Result<Value> {
                wait_for_handle_impl(_interp, self_val.0, handle.0, opt(timeout), false)
            }

            fn _wait_cancel(
                #[positional_only] self_val: PyValueRef<'_>,
                event: PyValue,
                done_callback: PyValue,
            ) -> Result<Value> {
                let fut = wait_for_handle_impl(_interp, self_val.0, event.0, Value::none(), true)?;
                sa(_interp, &fut, "_done_callback", done_callback.0)?;
                Ok(fut)
            }

            fn _wait_for_handle(
                #[positional_only] self_val: PyValueRef<'_>,
                handle: PyValue,
                timeout: PyValue,
                _is_cancel: PyValue,
            ) -> Result<Value> {
                let is_cancel = truthy(_interp, &_is_cancel.0)?;
                wait_for_handle_impl(_interp, self_val.0, handle.0, timeout.0, is_cancel)
            }

            fn _register_with_iocp(#[positional_only] self_val: PyValueRef<'_>, obj: PyValue) -> Result<Value> {
                register_with_iocp(_interp, self_val.0, &obj.0)?;
                Ok(Value::none())
            }

            fn _register(
                #[positional_only] self_val: PyValueRef<'_>,
                ov: PyValue,
                obj: PyValue,
                callback: PyValue,
            ) -> Result<Value> {
                register(_interp, self_val.0, ov.0, obj.0, callback.0)
            }

            fn _unregister(#[positional_only] self_val: PyValueRef<'_>, ov: PyValue) -> Result<Value> {
                let this = self_val.0;
                check_closed(_interp, this)?;
                let unregistered = ga(_interp, this, "_unregistered")?;
                cm(_interp, &unregistered, "append", &[ov.0])?;
                Ok(Value::none())
            }

            fn _get_accept_socket(#[positional_only] _self: PyValueRef<'_>, family: PyValue) -> Result<Value> {
                let cls = module_attr(_interp, "socket", "socket")?;
                let s = call(_interp, cls, &[family.0])?;
                cm(_interp, &s, "settimeout", &[Value::int(0)])?;
                Ok(s)
            }

            fn _poll(
                #[positional_only] self_val: PyValueRef<'_>,
                #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
            ) -> Result<Value> {
                let ms = ms_from_timeout(_interp, &opt(timeout), true)?;
                poll(_interp, self_val.0, ms, None)?;
                Ok(Value::none())
            }

            fn _stop_serving(#[positional_only] self_val: PyValueRef<'_>, obj: PyValue) -> Result<Value> {
                let stopped = ga(_interp, self_val.0, "_stopped_serving")?;
                cm(_interp, &stopped, "add", &[obj.0])?;
                Ok(Value::none())
            }

            fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                proactor_close(_interp, self_val.0)?;
                Ok(Value::none())
            }

            fn __del__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                proactor_close(_interp, self_val.0)?;
                Ok(Value::none())
            }
        }

        class _WindowsSubprocessTransport {
            fn _start(
                #[positional_only] self_val: PyValueRef<'_>,
                args: PyValue,
                shell: PyValue,
                stdin: PyValue,
                stdout: PyValue,
                stderr: PyValue,
                bufsize: PyValue,
                #[varkwargs] kwargs: Vec<(String, Value)>,
            ) -> Result<Value> {
                let this = self_val.0.clone();
                let popen = module_attr(_interp, "asyncio.windows_utils", "Popen")?;
                let mut kws: Vec<(&str, Value)> = vec![
                    ("shell", shell.0),
                    ("stdin", stdin.0),
                    ("stdout", stdout.0),
                    ("stderr", stderr.0),
                    ("bufsize", bufsize.0),
                ];
                for (k, v) in &kwargs {
                    kws.push((k.as_str(), v.clone()));
                }
                let proc = kw(_interp, popen, &[args.0], &kws)?;
                sa(_interp, &this, "_proc", proc.clone())?;
                let me = this.clone();
                let callback = make_closure(_interp, move |interp, _args| {
                    let proc = ga(interp, &me, "_proc")?;
                    let returncode = cm(interp, &proc, "poll", &[])?;
                    cm(interp, &me, "_process_exited", &[returncode])
                })?;
                let loop_val = ga(_interp, &this, "_loop")?;
                let proactor = ga(_interp, &loop_val, "_proactor")?;
                let handle = ga(_interp, &proc, "_handle")?;
                let handle = call(_interp, Value::builtin_function("int"), &[handle])?;
                let f = cm(_interp, &proactor, "wait_for_handle", &[handle])?;
                cm(_interp, &f, "add_done_callback", &[callback])?;
                Ok(Value::none())
            }
        }
    }

    /// `class name(base): <attrs>` built at import: the classes CPython
    /// declares without methods.
    fn plain_class(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
        name: &str,
        base: Value,
        attrs: &[(&str, Value)],
    ) -> Result<Value> {
        let mut entries = vec![("__module__", Value::string(MODULE))];
        entries.extend(attrs.iter().cloned());
        let namespace = asyncio_rt::make_py_dict(&entries);
        let cls = call(
            interp,
            Value::builtin_function("type"),
            &[Value::string(name), Value::tuple(vec![base]), namespace],
        )?;
        module
            .borrow_mut()
            .insert_attr(name.to_string(), cls.clone());
        Ok(cls)
    }

    /// Link the classes to their `asyncio` bases and bind the module
    /// attributes of CPython's `windows_events`.
    pub(crate) fn post_load_init(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        let future = asyncio_class(interp, "Future")?;
        let base_selector = asyncio_rt::asyncio_attr(interp, "BaseSelectorEventLoop")?;
        let base_policy = asyncio_rt::asyncio_attr(interp, "BaseDefaultEventLoopPolicy")?;
        let subprocess_transport = asyncio_class(interp, "_SubprocessTransport")?;
        let proactor_events = interp.load_module("asyncio.proactor_events")?;
        let base_proactor = interp.get_attr(&proactor_events, "BaseProactorEventLoop")?;
        let base_proactor = class_of_value(&base_proactor, "BaseProactorEventLoop")?;
        let object = crate::interpreter::object_class_singleton();

        let overlapped_future = class_rc(module, "_OverlappedFuture")?;
        let base_wait = class_rc(module, "_BaseWaitHandleFuture")?;
        let wait_cancel = class_rc(module, "_WaitCancelFuture")?;
        let wait_handle = class_rc(module, "_WaitHandleFuture")?;
        let pipe_server = class_rc(module, "PipeServer")?;
        let proactor_loop = class_rc(module, "ProactorEventLoop")?;
        let iocp = class_rc(module, "IocpProactor")?;
        let subprocess = class_rc(module, "_WindowsSubprocessTransport")?;

        let doc = |text: &str| vec![("__doc__", Value::string(text))];
        finish_class(
            &overlapped_future,
            vec![Rc::clone(&future)],
            doc(
                "Subclass of Future which represents an overlapped operation.\n\n    \
                 Cancelling it will immediately cancel the overlapped operation.\n    ",
            ),
        );
        finish_class(
            &base_wait,
            vec![future],
            doc("Subclass of Future which represents a wait handle."),
        );
        finish_class(
            &wait_cancel,
            vec![Rc::clone(&base_wait)],
            doc(
                "Subclass of Future which represents a wait for the cancellation of a\n    \
                 _WaitHandleFuture using an event.\n    ",
            ),
        );
        finish_class(
            &wait_handle,
            vec![base_wait],
            vec![("__doc__", Value::none())],
        );
        finish_class(
            &pipe_server,
            vec![Rc::clone(&object)],
            doc(
                "Class representing a pipe server.\n\n    This is much like a bound, \
                 listening socket.\n    ",
            ),
        );
        finish_class(
            &proactor_loop,
            vec![base_proactor],
            doc("Windows version of proactor event loop using IOCP."),
        );
        finish_class(
            &iocp,
            vec![object],
            doc("Proactor implementation using IOCP."),
        );
        finish_class(
            &subprocess,
            vec![subprocess_transport],
            vec![("__doc__", Value::none())],
        );

        let selector_loop = plain_class(
            interp,
            module,
            "_WindowsSelectorEventLoop",
            base_selector,
            &[(
                "__doc__",
                Value::string("Windows version of selector event loop."),
            )],
        )?;
        plain_class(
            interp,
            module,
            "WindowsSelectorEventLoopPolicy",
            base_policy.clone(),
            &[("_loop_factory", selector_loop.clone())],
        )?;
        let proactor_policy = plain_class(
            interp,
            module,
            "WindowsProactorEventLoopPolicy",
            base_policy,
            &[("_loop_factory", Value::py_class(Rc::clone(&proactor_loop)))],
        )?;

        {
            let mut m = module.borrow_mut();
            m.insert_attr("SelectorEventLoop".to_string(), selector_loop);
            m.insert_attr("DefaultEventLoopPolicy".to_string(), proactor_policy);
            m.insert_attr(
                "__doc__".to_string(),
                Value::string("Selector and proactor event loops for Windows."),
            );
            m.insert_attr(
                "__all__".to_string(),
                Value::tuple(
                    [
                        "SelectorEventLoop",
                        "ProactorEventLoop",
                        "IocpProactor",
                        "DefaultEventLoopPolicy",
                        "WindowsSelectorEventLoopPolicy",
                        "WindowsProactorEventLoopPolicy",
                    ]
                    .into_iter()
                    .map(Value::string)
                    .collect(),
                ),
            );
        }
        bind_module_refs(
            interp,
            module,
            &[
                ("sys", "sys"),
                ("_overlapped", "_overlapped"),
                ("_winapi", "_winapi"),
                ("errno", "errno"),
                ("math", "math"),
                ("msvcrt", "msvcrt"),
                ("socket", "socket"),
                ("struct", "struct"),
                ("time", "time"),
                ("weakref", "weakref"),
                ("base_subprocess", "asyncio.base_subprocess"),
                ("futures", "asyncio.futures"),
                ("exceptions", "asyncio.exceptions"),
                ("proactor_events", "asyncio.proactor_events"),
                ("tasks", "asyncio.tasks"),
                ("windows_utils", "asyncio.windows_utils"),
                ("logger", ""),
            ],
        );
        if let Ok(partial) = module_attr(interp, "functools", "partial") {
            module
                .borrow_mut()
                .insert_attr("partial".to_string(), partial);
        }
        let _ = (
            ExpandedCallArg {
                name: None,
                value: Value::none(),
            },
            repr_of,
        );
        Ok(())
    }

    /// Bind `events` / `selector_events` once `asyncio` exposes the Windows
    /// loop classes (their re-export modules copy `asyncio`'s namespace).
    pub(crate) fn bind_late_refs(interp: &mut Interpreter, module: &Value) {
        if let crate::value::ValueKind::PyModule(m) = module.kind() {
            bind_module_refs(
                interp,
                m,
                &[
                    ("events", "asyncio.events"),
                    ("selector_events", "asyncio.selector_events"),
                ],
            );
        }
    }
}
