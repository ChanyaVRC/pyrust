// Native Rust `asyncio.unix_events` (issue #3982).
//
// CPython 3.12.3's `Lib/asyncio/unix_events.py`: `_UnixSelectorEventLoop`
// (`SelectorEventLoop`), `_UnixReadPipeTransport`, `_UnixWritePipeTransport`,
// `_UnixSubprocessTransport`, `AbstractChildWatcher`, `BaseChildWatcher`,
// `SafeChildWatcher`, `FastChildWatcher`, `PidfdChildWatcher`,
// `MultiLoopChildWatcher`, `ThreadedChildWatcher`, `can_use_pidfd`,
// `waitstatus_to_exitcode`, and `_UnixDefaultEventLoopPolicy`
// (`DefaultEventLoopPolicy`).
//
// On non-Unix platforms (Windows), importing `asyncio.unix_events` raises
// `ImportError('Signals are not really supported on Windows')`, matching
// CPython 3.12.3's exact top-level guard.

#[cfg(unix)]
pub(crate) use imp::*;

#[cfg(not(unix))]
use pyrust_derive::pyrust_module;

#[cfg(not(unix))]
use crate::value::Value;

#[cfg(not(unix))]
pyrust_module! {
    constants {
        "__package__" => Value::string("asyncio"),
    }
}

/// CPython's `if sys.platform == 'win32': raise ImportError('Signals are not really supported on Windows')`.
#[cfg(not(unix))]
pub(crate) fn post_load_init(
    _interp: &mut crate::interpreter::Interpreter,
    _module: &std::rc::Rc<std::cell::RefCell<crate::value::PyModule>>,
) -> crate::error::Result<()> {
    Err(crate::error::PyError::named(
        "ImportError",
        "Signals are not really supported on Windows",
    ))
}

#[cfg(unix)]
mod imp {
    use super::{FN_PREFIX, MODULE_NAME};
    use std::cell::RefCell;
    use std::rc::Rc;

    use pyrust_derive::pyrust_module;

    use crate::builtin_modules::asyncio_proactor_events::{
        asyncio_class, bind_module_refs, call, class_rc, cm, exc_is, exc_of, finish_class, ga,
        ga_opt, log, module_attr, sa, truthy,
    };
    use crate::builtin_modules::asyncio_rt;
    use crate::error::{PyError, Result};
    use crate::interpreter::builtin_args::{PyValue, PyValueRef};
    use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
    use crate::value::{PyDict, PyModule, Value, ValueKind};

    const MODULE: &str = "asyncio.unix_events";

    fn kw(
        interp: &mut Interpreter,
        f: Value,
        pos: &[Value],
        kwargs: &[(&str, Value)],
    ) -> Result<Value> {
        asyncio_rt::call_kw(interp, f, pos, kwargs)
    }

    fn emit_deprecated(interp: &mut Interpreter, name: &str) -> Result<()> {
        let warnings_mod = interp.load_module("warnings")?;
        let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
        let category = lookup_exc_class("DeprecationWarning")
            .map(Value::py_class)
            .ok_or_else(|| PyError::runtime("DeprecationWarning is missing".to_string()))?;
        let msg =
            format!("'{name}' is deprecated as of Python 3.12 and will be removed in Python 3.14.");
        kw(
            interp,
            warn_fn,
            &[Value::string(msg), category],
            &[("stacklevel", Value::int(2))],
        )?;
        Ok(())
    }

    fn emit_runtime_warning(interp: &mut Interpreter, msg: &str) -> Result<()> {
        let warnings_mod = interp.load_module("warnings")?;
        let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
        let category = lookup_exc_class("RuntimeWarning")
            .map(Value::py_class)
            .ok_or_else(|| PyError::runtime("RuntimeWarning is missing".to_string()))?;
        call(interp, warn_fn, &[Value::string(msg), category])?;
        Ok(())
    }

    fn waitstatus_to_exitcode_impl(interp: &mut Interpreter, status: Value) -> Result<Value> {
        let os_fn = module_attr(interp, "os", "waitstatus_to_exitcode")?;
        match call(interp, os_fn, std::slice::from_ref(&status)) {
            Ok(code) => Ok(code),
            Err(err) => {
                let exc = exc_of(interp, err)?;
                if exc_is(interp, &exc, "ValueError") {
                    Ok(status)
                } else {
                    Err(PyError::raised(exc))
                }
            }
        }
    }

    fn can_use_pidfd_impl(interp: &mut Interpreter) -> Result<bool> {
        let os_mod = interp.load_module("os")?;
        let pidfd_open = ga_opt(interp, &os_mod, "pidfd_open")?;
        if pidfd_open.is_none() {
            return Ok(false);
        }
        let getpid = ga(interp, &os_mod, "getpid")?;
        let close_fn = ga(interp, &os_mod, "close")?;
        let pid = call(interp, getpid, &[])?;
        match call(interp, pidfd_open, &[pid, Value::int(0)]) {
            Ok(fd) => match call(interp, close_fn, &[fd]) {
                Ok(_) => Ok(true),
                Err(err) => {
                    let exc = exc_of(interp, err)?;
                    if exc_is(interp, &exc, "OSError") {
                        Ok(false)
                    } else {
                        Err(PyError::raised(exc))
                    }
                }
            },
            Err(err) => {
                let exc = exc_of(interp, err)?;
                if exc_is(interp, &exc, "OSError") {
                    Ok(false)
                } else {
                    Err(PyError::raised(exc))
                }
            }
        }
    }

    fn is_main_thread(interp: &mut Interpreter) -> Result<bool> {
        let threading = interp.load_module("threading")?;
        let cur_fn = ga(interp, &threading, "current_thread")?;
        let cur = call(interp, cur_fn, &[])?;
        let main_fn = ga(interp, &threading, "main_thread")?;
        let main = call(interp, main_fn, &[])?;
        Ok(asyncio_rt::same_object(&cur, &main))
    }

    fn call_callback_with_tuple(
        interp: &mut Interpreter,
        callback: Value,
        pid: Value,
        returncode: Value,
        extra_args: &Value,
    ) -> Result<()> {
        let extra = interp.collect_iterable(extra_args)?;
        let mut pos = Vec::with_capacity(2 + extra.len());
        pos.push(pid);
        pos.push(returncode);
        pos.extend(extra);
        call(interp, callback, &pos)?;
        Ok(())
    }

    fn call_soon_threadsafe_with_tuple(
        interp: &mut Interpreter,
        loop_val: &Value,
        callback: Value,
        pid: Value,
        returncode: Value,
        extra_args: &Value,
    ) -> Result<()> {
        let extra = interp.collect_iterable(extra_args)?;
        let mut pos = Vec::with_capacity(3 + extra.len());
        pos.push(callback);
        pos.push(pid);
        pos.push(returncode);
        pos.extend(extra);
        cm(interp, loop_val, "call_soon_threadsafe", &pos)?;
        Ok(())
    }

    fn waitpid_nohang(interp: &mut Interpreter, pid: Value) -> Result<Option<(Value, Value)>> {
        let os_mod = interp.load_module("os")?;
        let waitpid_fn = ga(interp, &os_mod, "waitpid")?;
        let wnohang = ga(interp, &os_mod, "WNOHANG")?;
        match call(interp, waitpid_fn, &[pid, wnohang]) {
            Ok(pair) => {
                let items = interp.collect_iterable(&pair)?;
                if items.len() != 2 {
                    return Err(PyError::runtime(
                        "os.waitpid returned unexpected result".into(),
                    ));
                }
                Ok(Some((items[0].clone(), items[1].clone())))
            }
            Err(err) => {
                let exc = exc_of(interp, err)?;
                if exc_is(interp, &exc, "ChildProcessError") {
                    Ok(None)
                } else {
                    Err(PyError::raised(exc))
                }
            }
        }
    }

    fn dict_set(interp: &mut Interpreter, dict: &Value, key: Value, value: Value) -> Result<()> {
        crate::builtin_modules::operator::setitem_value(interp, dict.clone(), key, value)
    }

    fn dict_del(interp: &mut Interpreter, dict: &Value, key: Value) -> Result<bool> {
        match crate::builtin_modules::operator::delitem_value(interp, dict.clone(), key) {
            Ok(()) => Ok(true),
            Err(err) => {
                let exc = exc_of(interp, err)?;
                if exc_is(interp, &exc, "KeyError") {
                    Ok(false)
                } else {
                    Err(PyError::raised(exc))
                }
            }
        }
    }

    fn dict_pop(interp: &mut Interpreter, dict: &Value, key: Value) -> Result<Option<Value>> {
        match cm(interp, dict, "pop", &[key]) {
            Ok(val) => Ok(Some(val)),
            Err(err) => {
                let exc = exc_of(interp, err)?;
                if exc_is(interp, &exc, "KeyError") {
                    Ok(None)
                } else {
                    Err(PyError::raised(exc))
                }
            }
        }
    }

    fn lock_acquire(interp: &mut Interpreter, lock: &Value) -> Result<()> {
        cm(interp, lock, "acquire", &[])?;
        Ok(())
    }

    fn lock_release(interp: &mut Interpreter, lock: &Value) {
        let _ = cm(interp, lock, "release", &[]);
    }

    fn assert_positive_pid(pid: &Value) -> Result<()> {
        if let Some(n) = pid.as_int()
            && n <= 0
        {
            return Err(PyError::named("AssertionError", String::new()));
        }
        Ok(())
    }

    pyrust_module! {
        constants {
            "__package__" => Value::string("asyncio"),
            "__doc__" => Value::string("Selector event loop for Unix with signal handling."),
        }

        /// Dummy signal handler.
        fn _sighandler_noop(_signum: PyValue, _frame: PyValue) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }

        fn waitstatus_to_exitcode(status: PyValue) -> Result<Value> {
            waitstatus_to_exitcode_impl(_interp, status.0)
        }

        fn can_use_pidfd() -> Result<Value> {
            Ok(Value::bool_(can_use_pidfd_impl(_interp)?))
        }

        class _UnixSubprocessTransport {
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
                let popen = module_attr(_interp, "subprocess", "Popen")?;
                let mut kws: Vec<(&str, Value)> = vec![
                    ("shell", shell.0),
                    ("stdin", stdin.0),
                    ("stdout", stdout.0),
                    ("stderr", stderr.0),
                    ("universal_newlines", Value::bool_(false)),
                    ("bufsize", bufsize.0),
                ];
                for (k, v) in &kwargs {
                    kws.push((k.as_str(), v.clone()));
                }
                let proc = kw(_interp, popen, &[args.0], &kws)?;
                sa(_interp, self_val.0, "_proc", proc)?;
                Ok(Value::none())
            }
        }

        class AbstractChildWatcher {
            #[classmethod]
            fn __init_subclass__(#[positional_only] cls: PyValueRef<'_>) -> Result<Value> {
                let mod_name = ga_opt(_interp, cls.0, "__module__")?;
                if mod_name.as_str() != Some(MODULE) {
                    emit_deprecated(_interp, "AbstractChildWatcher")?;
                }
                Ok(Value::none())
            }

            fn add_child_handler(
                #[positional_only] _self: PyValueRef<'_>,
                _pid: PyValue,
                _callback: PyValue,
                #[varargs] _args: &[Value],
            ) -> Result<Value> {
                let _ = _interp;
                Err(PyError::named("NotImplementedError", String::new()))
            }

            fn remove_child_handler(
                #[positional_only] _self: PyValueRef<'_>,
                _pid: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Err(PyError::named("NotImplementedError", String::new()))
            }

            fn attach_loop(
                #[positional_only] _self: PyValueRef<'_>,
                _loop_val: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Err(PyError::named("NotImplementedError", String::new()))
            }

            fn close(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Err(PyError::named("NotImplementedError", String::new()))
            }

            fn is_active(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Err(PyError::named("NotImplementedError", String::new()))
            }

            fn __enter__(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Err(PyError::named("NotImplementedError", String::new()))
            }

            fn __exit__(
                #[positional_only] _self: PyValueRef<'_>,
                _a: PyValue,
                _b: PyValue,
                _c: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Err(PyError::named("NotImplementedError", String::new()))
            }
        }

        class BaseChildWatcher {
            fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                sa(_interp, self_val.0, "_loop", Value::none())?;
                sa(_interp, self_val.0, "_callbacks", Value::dict(PyDict::default()))?;
                Ok(Value::none())
            }

            fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                cm(_interp, self_val.0, "attach_loop", &[Value::none()])?;
                Ok(Value::none())
            }

            fn is_active(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let lp = ga(_interp, self_val.0, "_loop")?;
                if lp.is_none() {
                    return Ok(Value::bool_(false));
                }
                let running = cm(_interp, &lp, "is_running", &[])?;
                Ok(Value::bool_(truthy(_interp, &running)?))
            }

            fn _do_waitpid(
                #[positional_only] _self: PyValueRef<'_>,
                _expected_pid: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Err(PyError::named("NotImplementedError", String::new()))
            }

            fn _do_waitpid_all(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Err(PyError::named("NotImplementedError", String::new()))
            }

            fn attach_loop(
                #[positional_only] self_val: PyValueRef<'_>,
                loop_val: PyValue,
            ) -> Result<Value> {
                if !loop_val.0.is_none() {
                    let abs_loop = asyncio_rt::asyncio_attr(_interp, "AbstractEventLoop")?;
                    if !asyncio_rt::is_isinstance(_interp, &loop_val.0, &abs_loop) {
                        return Err(PyError::named("AssertionError", String::new()));
                    }
                }
                let old_loop = ga(_interp, self_val.0, "_loop")?;
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                if !old_loop.is_none() && loop_val.0.is_none() && truthy(_interp, &callbacks)? {
                    emit_runtime_warning(
                        _interp,
                        "A loop is being detached from a child watcher with pending handlers",
                    )?;
                }
                let sigchld = module_attr(_interp, "signal", "SIGCHLD")?;
                if !old_loop.is_none() {
                    cm(_interp, &old_loop, "remove_signal_handler", std::slice::from_ref(&sigchld))?;
                }
                sa(_interp, self_val.0, "_loop", loop_val.0.clone())?;
                if !loop_val.0.is_none() {
                    let sig_chld = ga(_interp, self_val.0, "_sig_chld")?;
                    cm(_interp, &loop_val.0, "add_signal_handler", &[sigchld, sig_chld])?;
                    cm(_interp, self_val.0, "_do_waitpid_all", &[])?;
                }
                Ok(Value::none())
            }

            fn _sig_chld(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                match cm(_interp, self_val.0, "_do_waitpid_all", &[]) {
                    Ok(_) => Ok(Value::none()),
                    Err(err) => {
                        let exc = exc_of(_interp, err)?;
                        if exc_is(_interp, &exc, "SystemExit")
                            || exc_is(_interp, &exc, "KeyboardInterrupt")
                        {
                            return Err(PyError::raised(exc));
                        }
                        let lp = ga(_interp, self_val.0, "_loop")?;
                        let ctx = asyncio_rt::make_py_dict(&[
                            ("message", Value::string("Unknown exception in SIGCHLD handler")),
                            ("exception", exc),
                        ]);
                        cm(_interp, &lp, "call_exception_handler", &[ctx])?;
                        Ok(Value::none())
                    }
                }
            }
        }

        class SafeChildWatcher {
            fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                sa(_interp, self_val.0, "_loop", Value::none())?;
                sa(_interp, self_val.0, "_callbacks", Value::dict(PyDict::default()))?;
                emit_deprecated(_interp, "SafeChildWatcher")?;
                Ok(Value::none())
            }

            fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                cm(_interp, &callbacks, "clear", &[])?;
                cm(_interp, self_val.0, "attach_loop", &[Value::none()])?;
                Ok(Value::none())
            }

            fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Ok(self_val.0.clone())
            }

            fn __exit__(
                #[positional_only] _self: PyValueRef<'_>,
                _a: PyValue,
                _b: PyValue,
                _c: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Ok(Value::none())
            }

            fn add_child_handler(
                #[positional_only] self_val: PyValueRef<'_>,
                pid: PyValue,
                callback: PyValue,
                #[varargs] args: &[Value],
            ) -> Result<Value> {
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                let pair = Value::tuple(vec![callback.0, Value::tuple(args.to_vec())]);
                dict_set(_interp, &callbacks, pid.0.clone(), pair)?;
                cm(_interp, self_val.0, "_do_waitpid", &[pid.0])?;
                Ok(Value::none())
            }

            fn remove_child_handler(
                #[positional_only] self_val: PyValueRef<'_>,
                pid: PyValue,
            ) -> Result<Value> {
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                Ok(Value::bool_(dict_del(_interp, &callbacks, pid.0)?))
            }

            fn _do_waitpid_all(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                let pids = _interp.collect_iterable(&callbacks)?;
                for pid in pids {
                    cm(_interp, self_val.0, "_do_waitpid", &[pid])?;
                }
                Ok(Value::none())
            }

            fn _do_waitpid(
                #[positional_only] self_val: PyValueRef<'_>,
                expected_pid: PyValue,
            ) -> Result<Value> {
                assert_positive_pid(&expected_pid.0)?;
                let (pid, returncode) = match waitpid_nohang(_interp, expected_pid.0.clone())? {
                    None => {
                        let _ = log(
                            _interp,
                            "warning",
                            "Unknown child process pid, will report returncode 255",
                        );
                        (expected_pid.0, Value::int(255))
                    }
                    Some((pid, status)) => {
                        if pid.as_int() == Some(0) {
                            return Ok(Value::none());
                        }
                        let rc = waitstatus_to_exitcode_impl(_interp, status)?;
                        (pid, rc)
                    }
                };
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                if let Some(entry) = dict_pop(_interp, &callbacks, pid.clone())? {
                    let parts = _interp.collect_iterable(&entry)?;
                    if parts.len() == 2 {
                        call_callback_with_tuple(
                            _interp,
                            parts[0].clone(),
                            pid,
                            returncode,
                            &parts[1],
                        )?;
                    }
                }
                Ok(Value::none())
            }
        }

        class FastChildWatcher {
            fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                sa(_interp, self_val.0, "_loop", Value::none())?;
                sa(_interp, self_val.0, "_callbacks", Value::dict(PyDict::default()))?;
                let lock_fn = module_attr(_interp, "threading", "Lock")?;
                let lock = call(_interp, lock_fn, &[])?;
                sa(_interp, self_val.0, "_lock", lock)?;
                sa(_interp, self_val.0, "_zombies", Value::dict(PyDict::default()))?;
                sa(_interp, self_val.0, "_forks", Value::int(0))?;
                emit_deprecated(_interp, "FastChildWatcher")?;
                Ok(Value::none())
            }

            fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                cm(_interp, &callbacks, "clear", &[])?;
                let zombies = ga(_interp, self_val.0, "_zombies")?;
                cm(_interp, &zombies, "clear", &[])?;
                cm(_interp, self_val.0, "attach_loop", &[Value::none()])?;
                Ok(Value::none())
            }

            fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let lock = ga(_interp, self_val.0, "_lock")?;
                lock_acquire(_interp, &lock)?;
                let res = (|| {
                    let forks = ga(_interp, self_val.0, "_forks")?.as_int().unwrap_or(0);
                    sa(_interp, self_val.0, "_forks", Value::int(forks + 1))?;
                    Ok(self_val.0.clone())
                })();
                lock_release(_interp, &lock);
                res
            }

            fn __exit__(
                #[positional_only] self_val: PyValueRef<'_>,
                _a: PyValue,
                _b: PyValue,
                _c: PyValue,
            ) -> Result<Value> {
                let lock = ga(_interp, self_val.0, "_lock")?;
                lock_acquire(_interp, &lock)?;
                let mut warn_zombies = false;
                let res = (|| -> Result<()> {
                    let forks = ga(_interp, self_val.0, "_forks")?.as_int().unwrap_or(0) - 1;
                    sa(_interp, self_val.0, "_forks", Value::int(forks))?;
                    let zombies = ga(_interp, self_val.0, "_zombies")?;
                    if forks == 0 && truthy(_interp, &zombies)? {
                        warn_zombies = true;
                        cm(_interp, &zombies, "clear", &[])?;
                    }
                    Ok(())
                })();
                lock_release(_interp, &lock);
                res?;
                if warn_zombies {
                    let _ = log(
                        _interp,
                        "warning",
                        "Caught subprocesses termination from unknown pids",
                    );
                }
                Ok(Value::none())
            }

            fn add_child_handler(
                #[positional_only] self_val: PyValueRef<'_>,
                pid: PyValue,
                callback: PyValue,
                #[varargs] args: &[Value],
            ) -> Result<Value> {
                let forks = ga(_interp, self_val.0, "_forks")?.as_int().unwrap_or(0);
                if forks == 0 {
                    return Err(PyError::named("AssertionError", "Must use the context manager"));
                }
                let args_tuple = Value::tuple(args.to_vec());
                let lock = ga(_interp, self_val.0, "_lock")?;
                lock_acquire(_interp, &lock)?;
                let found_rc = (|| -> Result<Option<Value>> {
                    let zombies = ga(_interp, self_val.0, "_zombies")?;
                    if let Some(rc) = dict_pop(_interp, &zombies, pid.0.clone())? {
                        return Ok(Some(rc));
                    }
                    let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                    let entry = Value::tuple(vec![callback.0.clone(), args_tuple.clone()]);
                    dict_set(_interp, &callbacks, pid.0.clone(), entry)?;
                    Ok(None)
                })();
                lock_release(_interp, &lock);
                if let Some(returncode) = found_rc? {
                    call_callback_with_tuple(_interp, callback.0, pid.0, returncode, &args_tuple)?;
                }
                Ok(Value::none())
            }

            fn remove_child_handler(
                #[positional_only] self_val: PyValueRef<'_>,
                pid: PyValue,
            ) -> Result<Value> {
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                Ok(Value::bool_(dict_del(_interp, &callbacks, pid.0)?))
            }

            fn _do_waitpid_all(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                loop {
                    let Some((pid, status)) = waitpid_nohang(_interp, Value::int(-1))? else {
                        return Ok(Value::none());
                    };
                    if pid.as_int() == Some(0) {
                        return Ok(Value::none());
                    }
                    let returncode = waitstatus_to_exitcode_impl(_interp, status)?;
                    let lock = ga(_interp, self_val.0, "_lock")?;
                    lock_acquire(_interp, &lock)?;
                    let cb_entry = (|| -> Result<Option<(Value, Value)>> {
                        let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                        if let Some(entry) = dict_pop(_interp, &callbacks, pid.clone())? {
                            let parts = _interp.collect_iterable(&entry)?;
                            if parts.len() == 2 {
                                return Ok(Some((parts[0].clone(), parts[1].clone())));
                            }
                        }
                        let forks = ga(_interp, self_val.0, "_forks")?.as_int().unwrap_or(0);
                        if forks != 0 {
                            let zombies = ga(_interp, self_val.0, "_zombies")?;
                            dict_set(_interp, &zombies, pid.clone(), returncode.clone())?;
                        }
                        Ok(None)
                    })();
                    lock_release(_interp, &lock);
                    if let Some((callback, extra_args)) = cb_entry? {
                        call_callback_with_tuple(_interp, callback, pid, returncode, &extra_args)?;
                    }
                }
            }
        }

        class PidfdChildWatcher {
            fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Ok(self_val.0.clone())
            }

            fn __exit__(
                #[positional_only] _self: PyValueRef<'_>,
                _exc_type: PyValue,
                _exc_value: PyValue,
                _exc_traceback: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Ok(Value::none())
            }

            fn is_active(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Ok(Value::bool_(true))
            }

            fn close(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Ok(Value::none())
            }

            fn attach_loop(
                #[positional_only] _self: PyValueRef<'_>,
                _loop_val: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Ok(Value::none())
            }

            fn add_child_handler(
                #[positional_only] self_val: PyValueRef<'_>,
                pid: PyValue,
                callback: PyValue,
                #[varargs] args: &[Value],
            ) -> Result<Value> {
                let get_running = asyncio_rt::asyncio_attr(_interp, "get_running_loop")?;
                let lp = call(_interp, get_running, &[])?;
                let pidfd_open = module_attr(_interp, "os", "pidfd_open")?;
                let pidfd = call(_interp, pidfd_open, std::slice::from_ref(&pid.0))?;
                let do_wait = ga(_interp, self_val.0, "_do_wait")?;
                let args_tuple = Value::tuple(args.to_vec());
                cm(
                    _interp,
                    &lp,
                    "add_reader",
                    &[pidfd.clone(), do_wait, pid.0, pidfd, callback.0, args_tuple],
                )?;
                Ok(Value::none())
            }

            fn _do_wait(
                #[positional_only] _self: PyValueRef<'_>,
                pid: PyValue,
                pidfd: PyValue,
                callback: PyValue,
                args: PyValue,
            ) -> Result<Value> {
                let get_running = asyncio_rt::asyncio_attr(_interp, "get_running_loop")?;
                let lp = call(_interp, get_running, &[])?;
                cm(_interp, &lp, "remove_reader", std::slice::from_ref(&pidfd.0))?;
                let waitpid_fn = module_attr(_interp, "os", "waitpid")?;
                let returncode = match call(_interp, waitpid_fn, &[pid.0.clone(), Value::int(0)]) {
                    Ok(pair) => {
                        let items = _interp.collect_iterable(&pair)?;
                        let status = items.get(1).cloned().unwrap_or_else(|| Value::int(0));
                        waitstatus_to_exitcode_impl(_interp, status)?
                    }
                    Err(err) => {
                        let exc = exc_of(_interp, err)?;
                        if exc_is(_interp, &exc, "ChildProcessError") {
                            Value::int(255)
                        } else {
                            return Err(PyError::raised(exc));
                        }
                    }
                };
                let os_close = module_attr(_interp, "os", "close")?;
                call(_interp, os_close, &[pidfd.0])?;
                call_callback_with_tuple(_interp, callback.0, pid.0, returncode, &args.0)?;
                Ok(Value::none())
            }

            fn remove_child_handler(
                #[positional_only] _self: PyValueRef<'_>,
                _pid: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Ok(Value::bool_(true))
            }
        }

        class MultiLoopChildWatcher {
            fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                sa(_interp, self_val.0, "_callbacks", Value::dict(PyDict::default()))?;
                sa(_interp, self_val.0, "_saved_sighandler", Value::none())?;
                emit_deprecated(_interp, "MultiLoopChildWatcher")?;
                Ok(Value::none())
            }

            fn is_active(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let saved = ga(_interp, self_val.0, "_saved_sighandler")?;
                Ok(Value::bool_(!saved.is_none()))
            }

            fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                cm(_interp, &callbacks, "clear", &[])?;
                let saved = ga(_interp, self_val.0, "_saved_sighandler")?;
                if saved.is_none() {
                    return Ok(Value::none());
                }
                let signal_mod = _interp.load_module("signal")?;
                let sigchld = ga(_interp, &signal_mod, "SIGCHLD")?;
                let getsignal = ga(_interp, &signal_mod, "getsignal")?;
                let current = call(_interp, getsignal, std::slice::from_ref(&sigchld))?;
                let sig_chld = ga(_interp, self_val.0, "_sig_chld")?;
                let eq = cm(_interp, &current, "__eq__", &[sig_chld])?;
                if truthy(_interp, &eq)? {
                    let set_sig = ga(_interp, &signal_mod, "signal")?;
                    call(_interp, set_sig, &[sigchld, saved])?;
                } else {
                    let _ = log(_interp, "warning", "SIGCHLD handler was changed by outside code");
                }
                sa(_interp, self_val.0, "_saved_sighandler", Value::none())?;
                Ok(Value::none())
            }

            fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Ok(self_val.0.clone())
            }

            fn __exit__(
                #[positional_only] _self: PyValueRef<'_>,
                _exc_type: PyValue,
                _exc_val: PyValue,
                _exc_tb: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Ok(Value::none())
            }

            fn add_child_handler(
                #[positional_only] self_val: PyValueRef<'_>,
                pid: PyValue,
                callback: PyValue,
                #[varargs] args: &[Value],
            ) -> Result<Value> {
                let get_running = asyncio_rt::asyncio_attr(_interp, "get_running_loop")?;
                let lp = call(_interp, get_running, &[])?;
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                let entry = Value::tuple(vec![lp, callback.0, Value::tuple(args.to_vec())]);
                dict_set(_interp, &callbacks, pid.0.clone(), entry)?;
                cm(_interp, self_val.0, "_do_waitpid", &[pid.0])?;
                Ok(Value::none())
            }

            fn remove_child_handler(
                #[positional_only] self_val: PyValueRef<'_>,
                pid: PyValue,
            ) -> Result<Value> {
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                Ok(Value::bool_(dict_del(_interp, &callbacks, pid.0)?))
            }

            fn attach_loop(
                #[positional_only] self_val: PyValueRef<'_>,
                _loop_val: PyValue,
            ) -> Result<Value> {
                let saved = ga(_interp, self_val.0, "_saved_sighandler")?;
                if !saved.is_none() {
                    return Ok(Value::none());
                }
                let signal_mod = _interp.load_module("signal")?;
                let sigchld = ga(_interp, &signal_mod, "SIGCHLD")?;
                let set_sig = ga(_interp, &signal_mod, "signal")?;
                let sig_chld = ga(_interp, self_val.0, "_sig_chld")?;
                let prev = call(_interp, set_sig, &[sigchld.clone(), sig_chld])?;
                let stored = if prev.is_none() {
                    ga(_interp, &signal_mod, "SIG_DFL")?
                } else {
                    prev
                };
                sa(_interp, self_val.0, "_saved_sighandler", stored)?;
                let siginterrupt = ga_opt(_interp, &signal_mod, "siginterrupt")?;
                if !siginterrupt.is_none() {
                    call(_interp, siginterrupt, &[sigchld, Value::bool_(false)])?;
                }
                Ok(Value::none())
            }

            fn _do_waitpid_all(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                let pids = _interp.collect_iterable(&callbacks)?;
                for pid in pids {
                    cm(_interp, self_val.0, "_do_waitpid", &[pid])?;
                }
                Ok(Value::none())
            }

            fn _do_waitpid(
                #[positional_only] self_val: PyValueRef<'_>,
                expected_pid: PyValue,
            ) -> Result<Value> {
                assert_positive_pid(&expected_pid.0)?;
                let (pid, returncode) = match waitpid_nohang(_interp, expected_pid.0.clone())? {
                    None => (expected_pid.0, Value::int(255)),
                    Some((pid, status)) => {
                        if pid.as_int() == Some(0) {
                            return Ok(Value::none());
                        }
                        let rc = waitstatus_to_exitcode_impl(_interp, status)?;
                        (pid, rc)
                    }
                };
                let callbacks = ga(_interp, self_val.0, "_callbacks")?;
                if let Some(entry) = dict_pop(_interp, &callbacks, pid.clone())? {
                    let parts = _interp.collect_iterable(&entry)?;
                    if parts.len() == 3 {
                        let lp = &parts[0];
                        let closed = cm(_interp, lp, "is_closed", &[])?;
                        if !truthy(_interp, &closed)? {
                            call_soon_threadsafe_with_tuple(
                                _interp,
                                lp,
                                parts[1].clone(),
                                pid,
                                returncode,
                                &parts[2],
                            )?;
                        }
                    }
                }
                Ok(Value::none())
            }

            fn _sig_chld(
                #[positional_only] self_val: PyValueRef<'_>,
                _signum: PyValue,
                _frame: PyValue,
            ) -> Result<Value> {
                match cm(_interp, self_val.0, "_do_waitpid_all", &[]) {
                    Ok(_) => Ok(Value::none()),
                    Err(err) => {
                        let exc = exc_of(_interp, err)?;
                        if exc_is(_interp, &exc, "SystemExit")
                            || exc_is(_interp, &exc, "KeyboardInterrupt")
                        {
                            return Err(PyError::raised(exc));
                        }
                        let _ = log(_interp, "warning", "Unknown exception in SIGCHLD handler");
                        Ok(Value::none())
                    }
                }
            }
        }

        class ThreadedChildWatcher {
            fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let count_fn = module_attr(_interp, "itertools", "count")?;
                let counter = call(_interp, count_fn, &[Value::int(0)])?;
                sa(_interp, self_val.0, "_pid_counter", counter)?;
                sa(_interp, self_val.0, "_threads", Value::dict(PyDict::default()))?;
                Ok(Value::none())
            }

            fn is_active(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Ok(Value::bool_(true))
            }

            fn close(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Ok(Value::none())
            }

            fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Ok(self_val.0.clone())
            }

            fn __exit__(
                #[positional_only] _self: PyValueRef<'_>,
                _exc_type: PyValue,
                _exc_val: PyValue,
                _exc_tb: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Ok(Value::none())
            }

            fn add_child_handler(
                #[positional_only] self_val: PyValueRef<'_>,
                pid: PyValue,
                callback: PyValue,
                #[varargs] args: &[Value],
            ) -> Result<Value> {
                let get_running = asyncio_rt::asyncio_attr(_interp, "get_running_loop")?;
                let lp = call(_interp, get_running, &[])?;
                let counter = ga(_interp, self_val.0, "_pid_counter")?;
                let next_fn = Value::builtin_function("next");
                let idx = call(_interp, next_fn, &[counter])?;
                let idx_num = idx.as_int().unwrap_or(0);
                let thread_cls = module_attr(_interp, "threading", "Thread")?;
                let do_waitpid = ga(_interp, self_val.0, "_do_waitpid")?;
                let thread_args = Value::tuple(vec![
                    lp,
                    pid.0.clone(),
                    callback.0,
                    Value::tuple(args.to_vec()),
                ]);
                let thread = kw(
                    _interp,
                    thread_cls,
                    &[],
                    &[
                        ("target", do_waitpid),
                        ("name", Value::string(format!("asyncio-waitpid-{idx_num}"))),
                        ("args", thread_args),
                        ("daemon", Value::bool_(true)),
                    ],
                )?;
                let threads = ga(_interp, self_val.0, "_threads")?;
                dict_set(_interp, &threads, pid.0, thread.clone())?;
                cm(_interp, &thread, "start", &[])?;
                Ok(Value::none())
            }

            fn remove_child_handler(
                #[positional_only] _self: PyValueRef<'_>,
                _pid: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Ok(Value::bool_(true))
            }

            fn attach_loop(
                #[positional_only] _self: PyValueRef<'_>,
                _loop_val: PyValue,
            ) -> Result<Value> {
                let _ = _interp;
                Ok(Value::none())
            }

            fn _do_waitpid(
                #[positional_only] self_val: PyValueRef<'_>,
                loop_val: PyValue,
                expected_pid: PyValue,
                callback: PyValue,
                args: PyValue,
            ) -> Result<Value> {
                assert_positive_pid(&expected_pid.0)?;
                let waitpid_fn = module_attr(_interp, "os", "waitpid")?;
                let (pid, returncode) =
                    match call(_interp, waitpid_fn, &[expected_pid.0.clone(), Value::int(0)]) {
                        Ok(pair) => {
                            let items = _interp.collect_iterable(&pair)?;
                            let p = items.first().cloned().unwrap_or_else(|| expected_pid.0.clone());
                            let status = items.get(1).cloned().unwrap_or_else(|| Value::int(0));
                            let rc = waitstatus_to_exitcode_impl(_interp, status)?;
                            (p, rc)
                        }
                        Err(err) => {
                            let exc = exc_of(_interp, err)?;
                            if exc_is(_interp, &exc, "ChildProcessError") {
                                (expected_pid.0.clone(), Value::int(255))
                            } else {
                                return Err(PyError::raised(exc));
                            }
                        }
                    };
                let closed = cm(_interp, &loop_val.0, "is_closed", &[])?;
                if !truthy(_interp, &closed)? {
                    call_soon_threadsafe_with_tuple(
                        _interp,
                        &loop_val.0,
                        callback.0,
                        pid,
                        returncode,
                        &args.0,
                    )?;
                }
                let threads = ga(_interp, self_val.0, "_threads")?;
                let _ = dict_pop(_interp, &threads, expected_pid.0)?;
                Ok(Value::none())
            }
        }

        class _UnixDefaultEventLoopPolicy {
            fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let base_policy = asyncio_rt::asyncio_attr(_interp, "BaseDefaultEventLoopPolicy")?;
                let base_init = ga(_interp, &base_policy, "__init__")?;
                call(_interp, base_init, std::slice::from_ref(self_val.0))?;
                sa(_interp, self_val.0, "_watcher", Value::none())?;
                Ok(Value::none())
            }

            fn _init_watcher(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let watcher = ga(_interp, self_val.0, "_watcher")?;
                if watcher.is_none() {
                    let cls_name = if can_use_pidfd_impl(_interp)? {
                        "PidfdChildWatcher"
                    } else {
                        "ThreadedChildWatcher"
                    };
                    let cls = module_attr(_interp, MODULE, cls_name)?;
                    let inst = call(_interp, cls, &[])?;
                    sa(_interp, self_val.0, "_watcher", inst)?;
                }
                Ok(Value::none())
            }

            fn set_event_loop(
                #[positional_only] self_val: PyValueRef<'_>,
                loop_val: PyValue,
            ) -> Result<Value> {
                let base_policy = asyncio_rt::asyncio_attr(_interp, "BaseDefaultEventLoopPolicy")?;
                let base_set = ga(_interp, &base_policy, "set_event_loop")?;
                call(_interp, base_set, &[self_val.0.clone(), loop_val.0.clone()])?;
                let watcher = ga(_interp, self_val.0, "_watcher")?;
                if !watcher.is_none() && is_main_thread(_interp)? {
                    cm(_interp, &watcher, "attach_loop", &[loop_val.0])?;
                }
                Ok(Value::none())
            }

            fn get_child_watcher(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let watcher = ga(_interp, self_val.0, "_watcher")?;
                if watcher.is_none() {
                    cm(_interp, self_val.0, "_init_watcher", &[])?;
                }
                emit_deprecated(_interp, "get_child_watcher")?;
                ga(_interp, self_val.0, "_watcher")
            }

            fn set_child_watcher(
                #[positional_only] self_val: PyValueRef<'_>,
                watcher: PyValue,
            ) -> Result<Value> {
                if !watcher.0.is_none() {
                    let abs_watcher = module_attr(_interp, MODULE, "AbstractChildWatcher")?;
                    if !asyncio_rt::is_isinstance(_interp, &watcher.0, &abs_watcher) {
                        return Err(PyError::named("AssertionError", String::new()));
                    }
                }
                let old = ga(_interp, self_val.0, "_watcher")?;
                if !old.is_none() {
                    cm(_interp, &old, "close", &[])?;
                }
                sa(_interp, self_val.0, "_watcher", watcher.0)?;
                emit_deprecated(_interp, "set_child_watcher")?;
                Ok(Value::none())
            }
        }
    }

    pub(crate) fn post_load_init(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        let base_policy = asyncio_class(interp, "BaseDefaultEventLoopPolicy")?;
        let subprocess_transport = asyncio_class(interp, "_SubprocessTransport")?;
        let selector_loop_val = asyncio_rt::asyncio_attr(interp, "SelectorEventLoop")?;
        let read_pipe = asyncio_rt::asyncio_attr(interp, "_UnixReadPipeTransport")?;
        let write_pipe = asyncio_rt::asyncio_attr(interp, "_UnixWritePipeTransport")?;
        let object = crate::interpreter::object_class_singleton();

        // Retag asyncio's Unix `SelectorEventLoop` as `_UnixSelectorEventLoop`
        // living in `asyncio.unix_events`, matching CPython 3.12.3's exact MRO
        // (`_UnixSelectorEventLoop` -> `BaseSelectorEventLoop` -> `BaseEventLoop`).
        if let ValueKind::PyClass(cls_rc) = selector_loop_val.kind() {
            let mut cls = cls_rc.borrow_mut();
            cls.name = "_UnixSelectorEventLoop".to_string();
            cls.attrs.insert(
                "__name__".to_string(),
                Value::string("_UnixSelectorEventLoop"),
            );
            cls.attrs.insert(
                "__qualname__".to_string(),
                Value::string("_UnixSelectorEventLoop"),
            );
            cls.attrs
                .insert("__module__".to_string(), Value::string(MODULE));
            cls.attrs.insert(
                "__doc__".to_string(),
                Value::string(
                    "Unix event loop.\n\n    Adds signal handling and UNIX Domain Socket support to SelectorEventLoop.\n    ",
                ),
            );
            cls.bump_mutation_version();
        }

        let unix_subprocess = class_rc(module, "_UnixSubprocessTransport")?;
        let abstract_watcher = class_rc(module, "AbstractChildWatcher")?;
        let base_watcher = class_rc(module, "BaseChildWatcher")?;
        let safe_watcher = class_rc(module, "SafeChildWatcher")?;
        let fast_watcher = class_rc(module, "FastChildWatcher")?;
        let pidfd_watcher = class_rc(module, "PidfdChildWatcher")?;
        let multiloop_watcher = class_rc(module, "MultiLoopChildWatcher")?;
        let threaded_watcher = class_rc(module, "ThreadedChildWatcher")?;
        let unix_policy = class_rc(module, "_UnixDefaultEventLoopPolicy")?;

        finish_class(
            &unix_subprocess,
            vec![subprocess_transport],
            vec![("__doc__", Value::none())],
        );
        finish_class(
            &abstract_watcher,
            vec![Rc::clone(&object)],
            vec![(
                "__doc__",
                Value::string("Abstract base class for monitoring child processes."),
            )],
        );
        finish_class(
            &base_watcher,
            vec![Rc::clone(&abstract_watcher)],
            vec![("__doc__", Value::none())],
        );
        finish_class(
            &safe_watcher,
            vec![Rc::clone(&base_watcher)],
            vec![(
                "__doc__",
                Value::string("'Safe' child watcher implementation."),
            )],
        );
        finish_class(
            &fast_watcher,
            vec![base_watcher],
            vec![(
                "__doc__",
                Value::string("'Fast' child watcher implementation."),
            )],
        );
        finish_class(
            &pidfd_watcher,
            vec![Rc::clone(&abstract_watcher)],
            vec![(
                "__doc__",
                Value::string("Child watcher implementation using Linux's pid file descriptors."),
            )],
        );
        finish_class(
            &multiloop_watcher,
            vec![Rc::clone(&abstract_watcher)],
            vec![(
                "__doc__",
                Value::string("A watcher that doesn't require running loop in the main thread."),
            )],
        );
        finish_class(
            &threaded_watcher,
            vec![abstract_watcher],
            vec![(
                "__doc__",
                Value::string("Threaded child watcher implementation."),
            )],
        );
        finish_class(
            &unix_policy,
            vec![base_policy],
            vec![
                (
                    "__doc__",
                    Value::string("UNIX event loop policy with a watcher for child processes."),
                ),
                ("_loop_factory", selector_loop_val.clone()),
            ],
        );

        let policy_val = Value::py_class(unix_policy);
        {
            let mut m = module.borrow_mut();
            m.insert_attr(
                "_UnixSelectorEventLoop".to_string(),
                selector_loop_val.clone(),
            );
            m.insert_attr("SelectorEventLoop".to_string(), selector_loop_val);
            m.insert_attr("_UnixReadPipeTransport".to_string(), read_pipe);
            m.insert_attr("_UnixWritePipeTransport".to_string(), write_pipe);
            m.insert_attr("DefaultEventLoopPolicy".to_string(), policy_val);
            m.insert_attr(
                "__all__".to_string(),
                Value::tuple(
                    [
                        "SelectorEventLoop",
                        "AbstractChildWatcher",
                        "SafeChildWatcher",
                        "FastChildWatcher",
                        "PidfdChildWatcher",
                        "MultiLoopChildWatcher",
                        "ThreadedChildWatcher",
                        "DefaultEventLoopPolicy",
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
                ("errno", "errno"),
                ("io", "io"),
                ("itertools", "itertools"),
                ("os", "os"),
                ("selectors", "selectors"),
                ("signal", "signal"),
                ("socket", "socket"),
                ("stat", "stat"),
                ("subprocess", "subprocess"),
                ("sys", "sys"),
                ("threading", "threading"),
                ("warnings", "warnings"),
                ("logger", ""),
            ],
        );
        Ok(())
    }

    /// Bind `asyncio.*` submodule refs once `asyncio` has installed the Unix
    /// event loop classes and eager submodules.
    pub(crate) fn bind_late_refs(interp: &mut Interpreter, module: &Value) {
        if let ValueKind::PyModule(m) = module.kind() {
            bind_module_refs(
                interp,
                m,
                &[
                    ("base_events", "asyncio.base_events"),
                    ("base_subprocess", "asyncio.base_subprocess"),
                    ("constants", "asyncio.constants"),
                    ("coroutines", "asyncio.coroutines"),
                    ("events", "asyncio.events"),
                    ("exceptions", "asyncio.exceptions"),
                    ("futures", "asyncio.futures"),
                    ("selector_events", "asyncio.selector_events"),
                    ("tasks", "asyncio.tasks"),
                    ("transports", "asyncio.transports"),
                ],
            );
        }
    }
}
