// Native Rust `asyncio.windows_utils` (issue #3898).
//
// CPython 3.12.3's `Lib/asyncio/windows_utils.py`: `pipe()` (overlapped
// named-pipe pairs), `PipeHandle` and the overlapped-pipe `Popen`.  The
// module only exists on Windows; elsewhere importing it raises
// `ImportError('win32 only')` like CPython's platform guard.

#[cfg(windows)]
pub(crate) use imp::*;

/// CPython 3.12.3 docstrings of the native `asyncio.windows_utils`
/// callables, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    match registry_key {
        "asyncio.windows_utils.pipe" => Some(Some(
            "Like os.pipe() but with overlapped support and using handles not fds.",
        )),
        _ => None,
    }
}

#[cfg(not(windows))]
use pyrust_derive::pyrust_module;

#[cfg(not(windows))]
use crate::value::Value;

#[cfg(not(windows))]
pyrust_module! {
    constants {
        "BUFSIZE" => Value::int(8192),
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

    use pyrust_derive::pyrust_module;

    use crate::builtin_modules::_winapi::as_handle;
    use crate::builtin_modules::asyncio_proactor_events::{
        bind_module_refs, call, class_of_value, class_rc, cm, ga, module_attr, repr_of,
        resource_warning, sa, truthy,
    };
    use crate::error::{PyError, Result};
    use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyValue, PyValueRef};
    use crate::interpreter::{ExpandedCallArg, Interpreter};
    use crate::value::{PyModule, Value};

    pub(crate) const BUFSIZE: i64 = 8192;

    /// Owner of a `PipeHandle`'s handle: closes it when the wrapper dies
    /// unclosed (CPython's `__del__`).
    pub(crate) struct PipeHandleState {
        handle: Cell<Option<isize>>,
    }

    impl Drop for PipeHandleState {
        fn drop(&mut self) {
            if let Some(handle) = self.handle.take() {
                // SAFETY: the wrapper owned this handle and nothing else
                // closed it (`close()` clears the slot first).
                unsafe { windows_sys::Win32::Foundation::CloseHandle(as_handle(handle)) };
            }
        }
    }

    fn assertion_error() -> PyError {
        PyError::named("AssertionError", String::new())
    }

    /// `windows_utils.pipe(...)` from Rust (`Popen`).
    fn make_pipe(
        interp: &mut Interpreter,
        duplex: bool,
        overlapped: (bool, bool),
    ) -> Result<(Value, Value)> {
        let pipe = module_attr(interp, "asyncio.windows_utils", "pipe")?;
        let res = crate::builtin_modules::asyncio_rt::call_kw(
            interp,
            pipe,
            &[],
            &[
                ("duplex", Value::bool_(duplex)),
                (
                    "overlapped",
                    Value::tuple(vec![Value::bool_(overlapped.0), Value::bool_(overlapped.1)]),
                ),
            ],
        )?;
        let pair = res.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
        match pair.as_slice() {
            [a, b] => Ok((a.clone(), b.clone())),
            _ => Err(PyError::runtime("pipe() did not return a pair".to_string())),
        }
    }

    fn is_pipe_sentinel(interp: &mut Interpreter, value: &Value, name: &str) -> Result<bool> {
        let sentinel = module_attr(interp, "subprocess", name)?;
        crate::builtin_modules::mp_rt::py_eq(interp, value.clone(), sentinel)
    }

    fn open_osfhandle(interp: &mut Interpreter, handle: &Value, flags: i64) -> Result<Value> {
        let f = module_attr(interp, "msvcrt", "open_osfhandle")?;
        call(interp, f, &[handle.clone(), Value::int(flags)])
    }

    fn close_handle(interp: &mut Interpreter, handle: &Value) -> Result<()> {
        let f = module_attr(interp, "_winapi", "CloseHandle")?;
        call(interp, f, std::slice::from_ref(handle))?;
        Ok(())
    }

    fn os_close(interp: &mut Interpreter, fd: &Value) -> Result<()> {
        let f = module_attr(interp, "os", "close")?;
        call(interp, f, std::slice::from_ref(fd))?;
        Ok(())
    }

    fn new_pipe_handle(interp: &mut Interpreter, handle: Value) -> Result<Value> {
        let cls = module_attr(interp, "asyncio.windows_utils", "PipeHandle")?;
        call(interp, cls, &[handle])
    }

    /// `Popen.__init__`'s body between the pipe set-up and the `finally`.
    #[allow(clippy::too_many_arguments)]
    fn popen_init(
        interp: &mut Interpreter,
        this: &Value,
        args: Value,
        stdin: Value,
        stdout: Value,
        stderr: Value,
        kwds: &[(String, Value)],
        stdin_pipe: bool,
        stdout_pipe: bool,
        stderr_pipe: bool,
        stdin_rfd: &mut Value,
        stdout_wfd: &mut Value,
        stderr_wfd: &mut Value,
    ) -> Result<()> {
        let mut stdin_wh = Value::none();
        let mut stdout_rh = Value::none();
        let mut stderr_rh = Value::none();
        if stdin_pipe {
            let (rh, wh) = make_pipe(interp, true, (false, true))?;
            stdin_wh = wh;
            *stdin_rfd = open_osfhandle(interp, &rh, 0)?;
        } else {
            *stdin_rfd = stdin;
        }
        if stdout_pipe {
            let (rh, wh) = make_pipe(interp, false, (true, false))?;
            stdout_rh = rh;
            *stdout_wfd = open_osfhandle(interp, &wh, 0)?;
        } else {
            *stdout_wfd = stdout;
        }
        if stderr_pipe {
            let (rh, wh) = make_pipe(interp, false, (true, false))?;
            stderr_rh = rh;
            *stderr_wfd = open_osfhandle(interp, &wh, 0)?;
        } else if is_pipe_sentinel(interp, &stderr, "STDOUT")? {
            *stderr_wfd = stdout_wfd.clone();
        } else {
            *stderr_wfd = stderr;
        }
        let base = module_attr(interp, "subprocess", "Popen")?;
        let init = ga(interp, &base, "__init__")?;
        let mut kw: Vec<(&str, Value)> = vec![
            ("stdin", stdin_rfd.clone()),
            ("stdout", stdout_wfd.clone()),
            ("stderr", stderr_wfd.clone()),
        ];
        for (k, v) in kwds {
            kw.push((k.as_str(), v.clone()));
        }
        let started =
            crate::builtin_modules::asyncio_rt::call_kw(interp, init, &[this.clone(), args], &kw);
        if let Err(err) = started {
            for h in [&stdin_wh, &stdout_rh, &stderr_rh] {
                if !h.is_none() {
                    close_handle(interp, h)?;
                }
            }
            return Err(err);
        }
        if !stdin_wh.is_none() {
            let wrapped = new_pipe_handle(interp, stdin_wh)?;
            sa(interp, this, "stdin", wrapped)?;
        }
        if !stdout_rh.is_none() {
            let wrapped = new_pipe_handle(interp, stdout_rh)?;
            sa(interp, this, "stdout", wrapped)?;
        }
        if !stderr_rh.is_none() {
            let wrapped = new_pipe_handle(interp, stderr_rh)?;
            sa(interp, this, "stderr", wrapped)?;
        }
        Ok(())
    }

    pyrust_module! {
        constants {
            "BUFSIZE" => Value::int(BUFSIZE),
        }

        fn pipe(
            #[keyword_only] #[default(OptionalArg::Omitted)] duplex: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] overlapped: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] bufsize: OptValueRef<'_>,
        ) -> Result<Value> {
            let interp = _interp;
            let counter = module_attr(interp, "asyncio.windows_utils", "_mmap_counter")?;
            let next = call(interp, Value::builtin_function("next"), &[counter])?;
            let pid = module_attr(interp, "os", "getpid")?;
            let pid = call(interp, pid, &[])?;
            let prefix = format!(
                "\\\\.\\pipe\\python-pipe-{}-{}-",
                repr_of(interp, &pid)?,
                repr_of(interp, &next)?
            );
            let mktemp = module_attr(interp, "tempfile", "mktemp")?;
            let address = crate::builtin_modules::asyncio_rt::call_kw(
                interp,
                mktemp,
                &[],
                &[("prefix", Value::string(prefix))],
            )?;
            let winapi = interp.load_module("_winapi")?;
            let constant = |interp: &mut Interpreter, name: &str| -> Result<i64> {
                Ok(interp.get_attr(&winapi, name)?.as_int().unwrap_or(0))
            };
            let duplex = match duplex.as_value() {
                Some(v) => truthy(interp, v)?,
                None => false,
            };
            let bufsize = bufsize.as_value().cloned().unwrap_or_else(|| Value::int(BUFSIZE));
            let (mut openmode, access, obsize, ibsize) = if duplex {
                (
                    constant(interp, "PIPE_ACCESS_DUPLEX")?,
                    constant(interp, "GENERIC_READ")? | constant(interp, "GENERIC_WRITE")?,
                    bufsize.clone(),
                    bufsize,
                )
            } else {
                (
                    constant(interp, "PIPE_ACCESS_INBOUND")?,
                    constant(interp, "GENERIC_WRITE")?,
                    Value::int(0),
                    bufsize,
                )
            };
            openmode |= constant(interp, "FILE_FLAG_FIRST_PIPE_INSTANCE")?;
            let overlapped = overlapped
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::tuple(vec![Value::bool_(true), Value::bool_(true)]));
            let ov0 = crate::builtin_modules::operator::getitem_value(interp, overlapped.clone(), Value::int(0))?;
            if truthy(interp, &ov0)? {
                openmode |= constant(interp, "FILE_FLAG_OVERLAPPED")?;
            }
            let ov1 = crate::builtin_modules::operator::getitem_value(interp, overlapped, Value::int(1))?;
            let flags_and_attribs = if truthy(interp, &ov1)? {
                constant(interp, "FILE_FLAG_OVERLAPPED")?
            } else {
                0
            };
            let pipe_wait = constant(interp, "PIPE_WAIT")?;
            let wait_forever = constant(interp, "NMPWAIT_WAIT_FOREVER")?;
            let open_existing = constant(interp, "OPEN_EXISTING")?;
            let mut h1 = Value::none();
            let mut h2 = Value::none();
            let made = (|| -> Result<()> {
                let create_pipe = interp.get_attr(&winapi, "CreateNamedPipe")?;
                h1 = call(
                    interp,
                    create_pipe,
                    &[
                        address.clone(),
                        Value::int(openmode),
                        Value::int(pipe_wait),
                        Value::int(1),
                        obsize,
                        ibsize,
                        Value::int(wait_forever),
                        Value::int(0),
                    ],
                )?;
                let create_file = interp.get_attr(&winapi, "CreateFile")?;
                h2 = call(
                    interp,
                    create_file,
                    &[
                        address.clone(),
                        Value::int(access),
                        Value::int(0),
                        Value::int(0),
                        Value::int(open_existing),
                        Value::int(flags_and_attribs),
                        Value::int(0),
                    ],
                )?;
                let connect = interp.get_attr(&winapi, "ConnectNamedPipe")?;
                let ov = crate::builtin_modules::asyncio_rt::call_kw(
                    interp,
                    connect,
                    std::slice::from_ref(&h1),
                    &[("overlapped", Value::bool_(true))],
                )?;
                cm(interp, &ov, "GetOverlappedResult", &[Value::bool_(true)])?;
                Ok(())
            })();
            match made {
                Ok(()) => Ok(Value::tuple(vec![h1, h2])),
                Err(err) => {
                    for h in [&h1, &h2] {
                        if !h.is_none() {
                            close_handle(interp, h)?;
                        }
                    }
                    Err(err)
                }
            }
        }

        #[native_state(PipeHandleState)]
        class PipeHandle {
            constants {
                "__doc__" => Value::string(
                    "Wrapper for an overlapped pipe handle which is vaguely file-object like.\n\n    \
                     The IOCP event loop can use these instead of socket objects.\n    ",
                ),
            }

            fn __init__(#[positional_only] self_val: PyValueRef<'_>, handle: PyValue) -> Result<Value> {
                let this = self_val.0;
                let owned = match handle.0.as_int() {
                    Some(raw) => Some(raw as isize),
                    None if handle.0.is_none() => None,
                    None => crate::builtin_modules::_winapi::handle_from_value(_interp, &handle.0).ok(),
                };
                if has_state(this) {
                    with_state(this, |st| {
                        st.handle.set(owned);
                        Ok(())
                    })?;
                } else {
                    set_state(this, PipeHandleState { handle: Cell::new(owned) })?;
                }
                sa(_interp, this, "_handle", handle.0)?;
                Ok(Value::none())
            }

            fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let this = self_val.0;
                let handle = ga(_interp, this, "_handle")?;
                let shown = if handle.is_none() {
                    "closed".to_string()
                } else {
                    format!("handle={}", repr_of(_interp, &handle)?)
                };
                let class = ga(_interp, this, "__class__")?;
                let name = ga(_interp, &class, "__name__")?;
                Ok(Value::string(format!(
                    "<{} {shown}>",
                    name.as_str().unwrap_or_default()
                )))
            }

            #[getter]
            fn handle(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                ga(_interp, self_val.0, "_handle")
            }

            fn fileno(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let handle = ga(_interp, self_val.0, "_handle")?;
                if handle.is_none() {
                    return Err(PyError::named("ValueError", "I/O operation on closed pipe"));
                }
                Ok(handle)
            }

            #[allow(non_snake_case)]

            fn close(
                #[positional_only] self_val: PyValueRef<'_>,
                #[keyword_only] #[default(OptionalArg::Omitted)] CloseHandle: OptValueRef<'_>,
            ) -> Result<Value> {
                let this = self_val.0;
                let handle = ga(_interp, this, "_handle")?;
                if !handle.is_none() {
                    let closer = match CloseHandle.as_value() {
                        Some(f) => f.clone(),
                        None => module_attr(_interp, "_winapi", "CloseHandle")?,
                    };
                    if has_state(this) {
                        with_state(this, |st| {
                            st.handle.set(None);
                            Ok(())
                        })?;
                    }
                    call(_interp, closer, &[handle])?;
                    sa(_interp, this, "_handle", Value::none())?;
                }
                Ok(Value::none())
            }

            fn __del__(
                #[positional_only] self_val: PyValueRef<'_>,
                #[default(OptionalArg::Omitted)] _warn: OptValueRef<'_>,
            ) -> Result<Value> {
                let this = self_val.0;
                let handle = ga(_interp, this, "_handle")?;
                if !handle.is_none() {
                    let shown = repr_of(_interp, this)?;
                    match _warn.as_value() {
                        Some(warn) => {
                            let category = module_attr(_interp, "builtins", "ResourceWarning")?;
                            crate::builtin_modules::asyncio_rt::call_kw(
                                _interp,
                                warn.clone(),
                                &[Value::string(format!("unclosed {shown}")), category],
                                &[("source", this.clone())],
                            )?;
                        }
                        None => resource_warning(_interp, format!("unclosed {shown}"), this)?,
                    }
                    cm(_interp, this, "close", &[])?;
                }
                Ok(Value::none())
            }

            fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Ok(self_val.0.clone())
            }

            fn __exit__(
                #[positional_only] self_val: PyValueRef<'_>,
                _t: PyValue,
                _v: PyValue,
                _tb: PyValue,
            ) -> Result<Value> {
                cm(_interp, self_val.0, "close", &[])?;
                Ok(Value::none())
            }
        }

        class Popen {
            fn __init__(
                #[positional_only] self_val: PyValueRef<'_>,
                args: PyValue,
                #[default(OptionalArg::Omitted)] stdin: OptValueRef<'_>,
                #[default(OptionalArg::Omitted)] stdout: OptValueRef<'_>,
                #[default(OptionalArg::Omitted)] stderr: OptValueRef<'_>,
                #[varkwargs] kwds: Vec<(String, Value)>,
            ) -> Result<Value> {
                let interp = _interp;
                let this = self_val.0;
                for (k, v) in &kwds {
                    if k == "universal_newlines" && truthy(interp, v)? {
                        return Err(assertion_error());
                    }
                }
                if let Some((_, bufsize)) = kwds.iter().find(|(k, _)| k == "bufsize")
                    && !crate::builtin_modules::mp_rt::py_eq(interp, bufsize.clone(), Value::int(0))?
                {
                    return Err(assertion_error());
                }
                let stdin = stdin.as_value().cloned().unwrap_or_else(Value::none);
                let stdout = stdout.as_value().cloned().unwrap_or_else(Value::none);
                let stderr = stderr.as_value().cloned().unwrap_or_else(Value::none);
                let stdin_pipe = is_pipe_sentinel(interp, &stdin, "PIPE")?;
                let stdout_pipe = is_pipe_sentinel(interp, &stdout, "PIPE")?;
                let stderr_pipe = is_pipe_sentinel(interp, &stderr, "PIPE")?;
                let mut stdin_rfd = Value::none();
                let mut stdout_wfd = Value::none();
                let mut stderr_wfd = Value::none();
                let body = popen_init(
                    interp,
                    this,
                    args.0,
                    stdin,
                    stdout,
                    stderr,
                    &kwds,
                    stdin_pipe,
                    stdout_pipe,
                    stderr_pipe,
                    &mut stdin_rfd,
                    &mut stdout_wfd,
                    &mut stderr_wfd,
                );
                let mut closed = Ok(());
                for (is_pipe, fd) in [
                    (stdin_pipe, &stdin_rfd),
                    (stdout_pipe, &stdout_wfd),
                    (stderr_pipe, &stderr_wfd),
                ] {
                    if is_pipe
                        && closed.is_ok()
                        && let Err(err) = os_close(interp, fd)
                    {
                        closed = Err(err);
                    }
                }
                closed?;
                body?;
                Ok(Value::none())
            }
        }
    }

    /// Link `Popen` to `subprocess.Popen` and bind the module globals
    /// CPython's `windows_utils` defines.
    pub(crate) fn post_load_init(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        let subprocess = interp.load_module("subprocess")?;
        let base = interp.get_attr(&subprocess, "Popen")?;
        let base = class_of_value(&base, "subprocess.Popen")?;
        let popen = class_rc(module, "Popen")?;
        crate::builtin_modules::asyncio_proactor_events::finish_class(
            &popen,
            vec![base],
            vec![(
                "__doc__",
                Value::string(
                    "Replacement for subprocess.Popen using overlapped pipe handles.\n\n    \
                     The stdin, stdout, stderr are None or instances of PipeHandle.\n    ",
                ),
            )],
        );

        let pipe = interp.get_attr(&subprocess, "PIPE")?;
        let stdout = interp.get_attr(&subprocess, "STDOUT")?;
        let itertools = interp.load_module("itertools")?;
        let count = interp.get_attr(&itertools, "count")?;
        let counter = call(interp, count, &[])?;
        {
            let mut m = module.borrow_mut();
            m.insert_attr(
                "__doc__".to_string(),
                Value::string("Various Windows specific bits and pieces."),
            );
            m.insert_attr("PIPE".to_string(), pipe);
            m.insert_attr("STDOUT".to_string(), stdout);
            m.insert_attr("_mmap_counter".to_string(), counter);
            m.insert_attr(
                "__all__".to_string(),
                Value::tuple(
                    ["pipe", "Popen", "PIPE", "PipeHandle"]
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
                ("_winapi", "_winapi"),
                ("itertools", "itertools"),
                ("msvcrt", "msvcrt"),
                ("os", "os"),
                ("subprocess", "subprocess"),
                ("tempfile", "tempfile"),
                ("warnings", "warnings"),
            ],
        );
        let _ = ExpandedCallArg {
            name: None,
            value: Value::none(),
        };
        Ok(())
    }
}
