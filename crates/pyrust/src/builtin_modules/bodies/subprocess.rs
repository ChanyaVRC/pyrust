// `subprocess` module — 100% native Rust port of CPython 3.12.3's
// `Lib/subprocess.py` (issues #3187, #3548); no Python source is injected.
//
// The public surface is the source's: `PIPE` / `STDOUT` / `DEVNULL`, the
// Windows `CREATE_*` / `*_PRIORITY_CLASS` / `STD_*_HANDLE` / `STARTF_*`
// constants with `STARTUPINFO` and `Handle`, `SubprocessError`,
// `CalledProcessError` and `TimeoutExpired` (with the `stdout` alias of
// `output` and CPython's `__str__`, `signal.Signals` names included),
// `CompletedProcess` (`check_returncode`, `__repr__`, `__class_getitem__`),
// `Popen` (`poll`, `wait`, `communicate`, `send_signal`, `terminate`,
// `kill`, the context manager, `__del__`, `__repr__`, `universal_newlines`,
// `__class_getitem__` and the private methods they call through the
// instance), `run`, `call`, `check_call`, `check_output`,
// `getstatusoutput`, `getoutput`, `list2cmdline` and the private helpers
// (`_args_from_interpreter_flags`, `_text_encoding`, `_cleanup`, ...), in
// the source's namespace and class-dictionary order with its docstrings and
// `def` argument errors.
//
// As in the source, the module globals (`Popen`, `CompletedProcess`, the
// exception classes, `PIPE`, `run`, `_time`, `os`, `sys`, ...) are read at
// call time and the methods call each other through the instance, so
// subclasses and patched globals behave as in CPython.  Platform-specific
// methods follow the platform's branch of the source (`_communicate` raises
// `TimeoutExpired` with the partial output on POSIX and without it on
// Windows, `run()` then collects it there; `kill is terminate` on Windows).
//
// The child is started with `std::process::Command`; waits, the
// `communicate()` drain / feed threads and blocking pipe reads run with the
// GIL released, so other Python threads keep running.  The pipe objects are
// the `_io.BufferedReader` / `_io.BufferedWriter` (text mode:
// `_io.TextIOWrapper`) views of `bodies/subprocess/pipes.rs`.
//
// Deliberate differences: the `threading`, `signal` and `_winapi` /
// `_posixsubprocess` imports are not bound (`signal` is imported when a
// signal is needed; pyrust has no `_winapi` / `_posixsubprocess`), so
// `Popen` objects carry no `_waitpid_lock` / `_handle`.  `preexec_fn` is
// accepted but not run on POSIX (the interpreter is never forked), and on
// Windows `executable=` becomes the child's `argv[0]` (the rest of the
// command line is the source's `list2cmdline()` text, verbatim).  `__del__`
// is defined but, like every native finalizer, only runs once some class
// armed the interpreter's finalizers.
//
// Layout of `bodies/subprocess/`: `args` (CPython `def` argument binding),
// `support` (interpreter plumbing and per-interpreter state), `pipes` (the
// pipe objects and the `communicate()` threads), `process` (spawning and
// the GIL-free wait / poll / kill primitives), `popen` (`Popen`), `api`
// (the exceptions, `CompletedProcess`, `STARTUPINFO`, `Handle` and the
// module functions), `docs` (CPython's docstrings), `tests` (Rust unit
// tests).
//
// Reference: <https://docs.python.org/3.12/library/subprocess.html>

#[path = "subprocess/api.rs"]
mod api;
#[path = "subprocess/args.rs"]
mod args;
#[path = "subprocess/docs.rs"]
mod docs;
#[path = "subprocess/pipes.rs"]
mod pipes;
#[path = "subprocess/popen.rs"]
mod popen;
#[path = "subprocess/process.rs"]
mod process;
#[path = "subprocess/support.rs"]
mod support;
#[cfg(test)]
#[path = "subprocess/tests.rs"]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyModule, Value, ValueKind};

/// `__all__` (the Windows names follow on Windows).
const ALL: [&str; 14] = [
    "Popen",
    "PIPE",
    "STDOUT",
    "call",
    "check_call",
    "getstatusoutput",
    "getoutput",
    "check_output",
    "run",
    "CalledProcessError",
    "DEVNULL",
    "SubprocessError",
    "TimeoutExpired",
    "CompletedProcess",
];

/// `__all__.extend([...])` of the Windows branch.
#[cfg(windows)]
const ALL_WINDOWS: [&str; 19] = [
    "CREATE_NEW_CONSOLE",
    "CREATE_NEW_PROCESS_GROUP",
    "STD_INPUT_HANDLE",
    "STD_OUTPUT_HANDLE",
    "STD_ERROR_HANDLE",
    "SW_HIDE",
    "STARTF_USESTDHANDLES",
    "STARTF_USESHOWWINDOW",
    "STARTUPINFO",
    "ABOVE_NORMAL_PRIORITY_CLASS",
    "BELOW_NORMAL_PRIORITY_CLASS",
    "HIGH_PRIORITY_CLASS",
    "IDLE_PRIORITY_CLASS",
    "NORMAL_PRIORITY_CLASS",
    "REALTIME_PRIORITY_CLASS",
    "CREATE_NO_WINDOW",
    "DETACHED_PROCESS",
    "CREATE_DEFAULT_ERROR_MODE",
    "CREATE_BREAKAWAY_FROM_JOB",
];

fn all_list() -> Value {
    #[cfg(windows)]
    let names = ALL.iter().chain(ALL_WINDOWS.iter());
    #[cfg(not(windows))]
    let names = ALL.iter();
    Value::list(names.map(Value::string).collect())
}

/// The module namespace after the import-system dunders, in CPython's order.
#[cfg(windows)]
const NAMESPACE_ORDER: &[&str] = &[
    "builtins",
    "errno",
    "io",
    "locale",
    "os",
    "time",
    "sys",
    "warnings",
    "contextlib",
    "_time",
    "types",
    "fcntl",
    "__all__",
    "msvcrt",
    "_mswindows",
    "_can_fork_exec",
    "CREATE_NEW_CONSOLE",
    "CREATE_NEW_PROCESS_GROUP",
    "STD_INPUT_HANDLE",
    "STD_OUTPUT_HANDLE",
    "STD_ERROR_HANDLE",
    "SW_HIDE",
    "STARTF_USESTDHANDLES",
    "STARTF_USESHOWWINDOW",
    "ABOVE_NORMAL_PRIORITY_CLASS",
    "BELOW_NORMAL_PRIORITY_CLASS",
    "HIGH_PRIORITY_CLASS",
    "IDLE_PRIORITY_CLASS",
    "NORMAL_PRIORITY_CLASS",
    "REALTIME_PRIORITY_CLASS",
    "CREATE_NO_WINDOW",
    "DETACHED_PROCESS",
    "CREATE_DEFAULT_ERROR_MODE",
    "CREATE_BREAKAWAY_FROM_JOB",
    "SubprocessError",
    "CalledProcessError",
    "TimeoutExpired",
    "STARTUPINFO",
    "Handle",
    "_active",
    "_cleanup",
    "PIPE",
    "STDOUT",
    "DEVNULL",
    "_optim_args_from_interpreter_flags",
    "_args_from_interpreter_flags",
    "_text_encoding",
    "call",
    "check_call",
    "check_output",
    "CompletedProcess",
    "run",
    "list2cmdline",
    "getstatusoutput",
    "getoutput",
    "_use_posix_spawn",
    "_USE_POSIX_SPAWN",
    "_USE_VFORK",
    "Popen",
];

/// The module namespace after the import-system dunders, in CPython's order.
#[cfg(not(windows))]
const NAMESPACE_ORDER: &[&str] = &[
    "builtins",
    "errno",
    "io",
    "locale",
    "os",
    "time",
    "sys",
    "warnings",
    "contextlib",
    "_time",
    "types",
    "fcntl",
    "__all__",
    "_mswindows",
    "_can_fork_exec",
    "_waitpid",
    "_waitstatus_to_exitcode",
    "_WIFSTOPPED",
    "_WSTOPSIG",
    "_WNOHANG",
    "select",
    "selectors",
    "SubprocessError",
    "CalledProcessError",
    "TimeoutExpired",
    "_PIPE_BUF",
    "_PopenSelector",
    "_active",
    "_cleanup",
    "PIPE",
    "STDOUT",
    "DEVNULL",
    "_optim_args_from_interpreter_flags",
    "_args_from_interpreter_flags",
    "_text_encoding",
    "call",
    "check_call",
    "check_output",
    "CompletedProcess",
    "run",
    "list2cmdline",
    "getstatusoutput",
    "getoutput",
    "_use_posix_spawn",
    "_USE_POSIX_SPAWN",
    "_USE_VFORK",
    "Popen",
];

/// The class-dictionary order of each class.
const CLASS_ORDERS: &[(&str, &[&str])] = &[
    ("SubprocessError", &["__module__", "__doc__"]),
    (
        "CalledProcessError",
        &["__module__", "__doc__", "__init__", "__str__", "stdout"],
    ),
    (
        "TimeoutExpired",
        &["__module__", "__doc__", "__init__", "__str__", "stdout"],
    ),
    (
        "CompletedProcess",
        &[
            "__module__",
            "__doc__",
            "__init__",
            "__repr__",
            "__class_getitem__",
            "check_returncode",
        ],
    ),
    (
        "Popen",
        &[
            "__module__",
            "__doc__",
            "_child_created",
            "__init__",
            "__repr__",
            "__class_getitem__",
            "universal_newlines",
            "_translate_newlines",
            "__enter__",
            "__exit__",
            "__del__",
            "_stdin_write",
            "communicate",
            "poll",
            "_remaining_time",
            "_check_timeout",
            "wait",
            "_internal_poll",
            "_wait",
            "_communicate",
            "send_signal",
            "terminate",
            "kill",
        ],
    ),
    #[cfg(windows)]
    (
        "STARTUPINFO",
        &["__module__", "__init__", "copy", "__doc__"],
    ),
    #[cfg(windows)]
    (
        "Handle",
        &[
            "__module__",
            "closed",
            "Close",
            "Detach",
            "__repr__",
            "__del__",
            "__doc__",
        ],
    ),
];

/// The docstring of a native `subprocess` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Rc<RefCell<PyClass>>> {
    let value = module.borrow().get_attr_value(name);
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "subprocess: {name} is not a class"
        ))),
    }
}

/// Move `order`'s names, in that order, ahead of every other entry.
fn reorder<S: std::hash::BuildHasher>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    order: &[&str],
) {
    for name in order.iter().rev() {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.shift_insert(0, (*name).to_string(), value);
        }
    }
}

/// `getattr(obj, name)` or `None`.
#[cfg(not(windows))]
fn getattr_or_none(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Value> {
    Ok(
        crate::builtin_modules::bz2::support::getattr_opt(interp, obj, name)?
            .unwrap_or_else(Value::none),
    )
}

/// Bind what `Lib/subprocess.py` gets from its imports and module-level
/// statements, finish the classes (`__class_getitem__`, the Windows
/// aliases, exception names) and put the namespaces in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    support::install_state(module);

    // import builtins, errno, io, locale, os, time, sys, warnings,
    // contextlib; from time import monotonic as _time; import types
    let mut bindings: Vec<(&str, Value)> = Vec::new();
    for name in [
        "builtins",
        "errno",
        "io",
        "locale",
        "os",
        "time",
        "sys",
        "warnings",
        "contextlib",
    ] {
        bindings.push((name, interp.load_module(name)?));
    }
    let time = interp.load_module("time")?;
    bindings.push(("_time", interp.get_attr(&time, "monotonic")?));
    let types = interp.load_module("types")?;
    bindings.push(("types", types.clone()));

    // try: import fcntl except ImportError: fcntl = None
    #[cfg(unix)]
    let fcntl = interp
        .load_module("fcntl")
        .unwrap_or_else(|_| Value::none());
    #[cfg(not(unix))]
    let fcntl = Value::none();
    bindings.push(("fcntl", fcntl));

    #[cfg(windows)]
    bindings.push(("msvcrt", interp.load_module("msvcrt")?));
    bindings.push(("_mswindows", Value::bool_(cfg!(windows))));
    bindings.push(("_can_fork_exec", Value::bool_(true)));

    #[cfg(not(windows))]
    {
        let os = interp.load_module("os")?;
        for (name, attr) in [
            ("_waitpid", "waitpid"),
            ("_waitstatus_to_exitcode", "waitstatus_to_exitcode"),
            ("_WIFSTOPPED", "WIFSTOPPED"),
            ("_WSTOPSIG", "WSTOPSIG"),
            ("_WNOHANG", "WNOHANG"),
        ] {
            bindings.push((name, getattr_or_none(interp, &os, attr)?));
        }
        let select = interp.load_module("select")?;
        let selectors = interp.load_module("selectors")?;
        bindings.push(("select", select.clone()));
        bindings.push(("selectors", selectors.clone()));
        let pipe_buf =
            crate::builtin_modules::bz2::support::getattr_opt(interp, &select, "PIPE_BUF")?
                .unwrap_or_else(|| Value::int(512));
        bindings.push(("_PIPE_BUF", pipe_buf));
        let selector = match crate::builtin_modules::bz2::support::getattr_opt(
            interp,
            &selectors,
            "PollSelector",
        )? {
            Some(selector) => selector,
            None => getattr_or_none(interp, &selectors, "SelectSelector")?,
        };
        bindings.push(("_PopenSelector", selector));
        bindings.push(("_active", Value::list(Vec::new())));
    }
    #[cfg(windows)]
    bindings.push(("_active", Value::none()));
    bindings.push(("_USE_VFORK", Value::bool_(true)));

    {
        let mut m = module.borrow_mut();
        for (name, value) in bindings {
            m.insert_attr(name.to_string(), value);
        }
    }

    // __class_getitem__ = classmethod(types.GenericAlias)
    let generic_alias = interp.get_attr(&types, "GenericAlias")?;
    let builtins = interp.load_module("builtins")?;
    let classmethod = interp.get_attr(&builtins, "classmethod")?;
    for name in ["CompletedProcess", "Popen"] {
        let descriptor = support::call(
            interp,
            classmethod.clone(),
            std::slice::from_ref(&generic_alias),
        )?;
        let class = class_of(module, name)?;
        class
            .borrow_mut()
            .attrs
            .insert("__class_getitem__".to_string(), descriptor);
    }

    // Windows: `kill = terminate` and `Handle.__del__ = Close`.
    #[cfg(windows)]
    for (class_name, alias, target) in [
        ("Popen", "kill", "terminate"),
        ("Handle", "__del__", "Close"),
    ] {
        let class = class_of(module, class_name)?;
        let mut class = class.borrow_mut();
        if let Some(value) = class.attrs.get(target).cloned() {
            class.attrs.insert(alias.to_string(), value);
        }
    }

    for (name, qualified) in [
        ("SubprocessError", "subprocess.SubprocessError"),
        ("CalledProcessError", "subprocess.CalledProcessError"),
        ("TimeoutExpired", "subprocess.TimeoutExpired"),
    ] {
        class_of(module, name)?.borrow_mut().error_name = Some(qualified);
    }

    for (name, order) in CLASS_ORDERS {
        let class = class_of(module, name)?;
        let mut class = class.borrow_mut();
        reorder(&mut class.attrs, order);
        class.bump_mutation_version();
    }

    // _USE_POSIX_SPAWN = _use_posix_spawn()
    let use_posix_spawn = module
        .borrow()
        .get_attr_value("_use_posix_spawn")
        .ok_or_else(|| PyError::runtime("subprocess: _use_posix_spawn missing".into()))?;
    let use_posix_spawn = support::call(interp, use_posix_spawn, &[])?;

    {
        let mut m = module.borrow_mut();
        m.insert_attr("_USE_POSIX_SPAWN".to_string(), use_posix_spawn);
        let head: Vec<String> = m
            .attrs
            .keys()
            .filter(|name| name.starts_with("__") && name.ends_with("__") && *name != "__all__")
            .cloned()
            .collect();
        let mut order: Vec<&str> = head.iter().map(String::as_str).collect();
        order.extend_from_slice(NAMESPACE_ORDER);
        reorder(&mut m.attrs, &order);
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
        "PIPE" => Value::int(-1),
        "STDOUT" => Value::int(-2),
        "DEVNULL" => Value::int(-3),
        #[cfg(windows)]
        "CREATE_NEW_CONSOLE" => Value::int(0x0000_0010),
        #[cfg(windows)]
        "CREATE_NEW_PROCESS_GROUP" => Value::int(0x0000_0200),
        #[cfg(windows)]
        "STD_INPUT_HANDLE" => Value::int(4_294_967_286),
        #[cfg(windows)]
        "STD_OUTPUT_HANDLE" => Value::int(4_294_967_285),
        #[cfg(windows)]
        "STD_ERROR_HANDLE" => Value::int(4_294_967_284),
        #[cfg(windows)]
        "SW_HIDE" => Value::int(0),
        #[cfg(windows)]
        "STARTF_USESTDHANDLES" => Value::int(0x0000_0100),
        #[cfg(windows)]
        "STARTF_USESHOWWINDOW" => Value::int(0x0000_0001),
        #[cfg(windows)]
        "ABOVE_NORMAL_PRIORITY_CLASS" => Value::int(0x0000_8000),
        #[cfg(windows)]
        "BELOW_NORMAL_PRIORITY_CLASS" => Value::int(0x0000_4000),
        #[cfg(windows)]
        "HIGH_PRIORITY_CLASS" => Value::int(0x0000_0080),
        #[cfg(windows)]
        "IDLE_PRIORITY_CLASS" => Value::int(0x0000_0040),
        #[cfg(windows)]
        "NORMAL_PRIORITY_CLASS" => Value::int(0x0000_0020),
        #[cfg(windows)]
        "REALTIME_PRIORITY_CLASS" => Value::int(0x0000_0100),
        #[cfg(windows)]
        "CREATE_NO_WINDOW" => Value::int(0x0800_0000),
        #[cfg(windows)]
        "DETACHED_PROCESS" => Value::int(0x0000_0008),
        #[cfg(windows)]
        "CREATE_DEFAULT_ERROR_MODE" => Value::int(0x0400_0000),
        #[cfg(windows)]
        "CREATE_BREAKAWAY_FROM_JOB" => Value::int(0x0100_0000),
    }

    // --- exceptions ----------------------------------------------------------

    class SubprocessError("Exception") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class CalledProcessError("SubprocessError") {
        constants {
            "__doc__" => Value::string(docs::CALLED_PROCESS_ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            api::cpe_init(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            api::cpe_str(_interp, args)
        }

        #[getter("stdout")]
        fn stdout(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            api::stdout_alias(_interp, self_val.0)
        }

        #[setter("stdout")]
        fn set_stdout(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            api::set_stdout_alias(_interp, self_val.0, value.0)
        }
    }

    class TimeoutExpired("SubprocessError") {
        constants {
            "__doc__" => Value::string(docs::TIMEOUT_EXPIRED_DOC),
        }

        fn __init__(args) -> Result<Value> {
            api::te_init(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            api::te_str(_interp, args)
        }

        #[getter("stdout")]
        fn stdout(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            api::stdout_alias(_interp, self_val.0)
        }

        #[setter("stdout")]
        fn set_stdout(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            api::set_stdout_alias(_interp, self_val.0, value.0)
        }
    }

    // --- Windows classes -----------------------------------------------------

    #[cfg(windows)]
    class STARTUPINFO {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            api::startupinfo_init(_interp, args)
        }

        fn copy(args) -> Result<Value> {
            api::startupinfo_copy(_interp, args)
        }
    }

    #[cfg(windows)]
    class Handle("int") {
        constants {
            "__doc__" => Value::none(),
            "closed" => Value::bool_(false),
        }

        fn Close(args) -> Result<Value> {
            api::handle_close(_interp, args)
        }

        fn Detach(args) -> Result<Value> {
            api::handle_detach(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            api::handle_repr(_interp, args)
        }
    }

    // --- module functions ----------------------------------------------------

    #[cfg(windows)]
    fn _cleanup() -> Result<Value> {
        Ok(Value::none())
    }

    #[cfg(unix)]
    fn _cleanup(args) -> Result<Value> {
        api::cleanup(_interp, args)
    }

    fn _optim_args_from_interpreter_flags(args) -> Result<Value> {
        api::optim_args_from_interpreter_flags(_interp, args)
    }

    fn _args_from_interpreter_flags(args) -> Result<Value> {
        api::args_from_interpreter_flags(_interp, args)
    }

    fn _text_encoding(args) -> Result<Value> {
        api::text_encoding(_interp, args)
    }

    fn call(args) -> Result<Value> {
        api::call_entry(_interp, args)
    }

    fn check_call(args) -> Result<Value> {
        api::check_call(_interp, args)
    }

    fn check_output(args) -> Result<Value> {
        api::check_output(_interp, args)
    }

    class CompletedProcess {
        constants {
            "__doc__" => Value::string(docs::COMPLETED_PROCESS_DOC),
        }

        fn __init__(args) -> Result<Value> {
            api::cp_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            api::cp_repr(_interp, args)
        }

        fn check_returncode(args) -> Result<Value> {
            api::cp_check_returncode(_interp, args)
        }
    }

    fn run(args) -> Result<Value> {
        api::run(_interp, args)
    }

    fn list2cmdline(args) -> Result<Value> {
        api::list2cmdline(_interp, args)
    }

    fn getstatusoutput(args) -> Result<Value> {
        api::getstatusoutput(_interp, args)
    }

    fn getoutput(args) -> Result<Value> {
        api::getoutput(_interp, args)
    }

    fn _use_posix_spawn(args) -> Result<Value> {
        api::use_posix_spawn(_interp, args)
    }

    // --- Popen ---------------------------------------------------------------

    class Popen {
        constants {
            "__doc__" => Value::string(docs::POPEN_DOC),
            "_child_created" => Value::bool_(false),
        }

        fn __init__(args) -> Result<Value> {
            popen::init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            popen::repr(_interp, args)
        }

        #[getter("universal_newlines")]
        fn universal_newlines(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            popen::universal_newlines(_interp, self_val.0)
        }

        #[setter("universal_newlines")]
        fn set_universal_newlines(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
        ) -> Result<Value> {
            popen::set_universal_newlines(_interp, self_val.0, &value.0)
        }

        fn _translate_newlines(args) -> Result<Value> {
            popen::translate_newlines(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            popen::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            popen::exit(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            popen::del(_interp, args)
        }

        fn _stdin_write(args) -> Result<Value> {
            popen::stdin_write(_interp, args)
        }

        fn communicate(args) -> Result<Value> {
            popen::communicate(_interp, args)
        }

        fn poll(args) -> Result<Value> {
            popen::poll(_interp, args)
        }

        fn _remaining_time(args) -> Result<Value> {
            popen::remaining_time(_interp, args)
        }

        fn _check_timeout(args) -> Result<Value> {
            popen::check_timeout(_interp, args)
        }

        fn wait(args) -> Result<Value> {
            popen::wait(_interp, args)
        }

        fn _internal_poll(args) -> Result<Value> {
            popen::internal_poll(_interp, args)
        }

        fn _wait(args) -> Result<Value> {
            popen::wait_impl(_interp, args)
        }

        fn _communicate(args) -> Result<Value> {
            popen::communicate_impl(_interp, args)
        }

        fn send_signal(args) -> Result<Value> {
            popen::send_signal(_interp, args)
        }

        fn terminate(args) -> Result<Value> {
            popen::terminate(_interp, args)
        }

        #[cfg(unix)]
        fn kill(args) -> Result<Value> {
            popen::kill(_interp, args)
        }
    }
}
