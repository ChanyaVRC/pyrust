// `threading` module — 100% native Rust port of CPython 3.12.3's
// `Lib/threading.py` together with the parts of `Modules/_threadmodule.c`
// it imports (issues #3208, #3263, #3555); no Python source is injected.
//
// The public surface is the source's: `Lock` (`_thread.allocate_lock`) and
// its `_thread.lock` objects, `RLock()` returning `_thread.RLock` objects
// (`_CRLock`) with the pure-Python `_RLock` / `_PyRLock` beside it,
// `Condition`, `Semaphore`, `BoundedSemaphore`, `Event`, `Barrier` /
// `BrokenBarrierError`, `Thread`, `Timer`, `_MainThread`, `_DummyThread`,
// `local` (`_thread._local`), `excepthook` / `__excepthook__`
// (`_thread._excepthook`), `ExceptHookArgs` (the `_thread._ExceptHookArgs`
// struct sequence), `current_thread`, `main_thread`, `enumerate`,
// `active_count`, `get_ident`, `get_native_id`, `stack_size`, the trace /
// profile hook functions, `TIMEOUT_MAX`, `ThreadError`, the deprecated
// camelCase aliases (with their `DeprecationWarning`s) and the private
// helpers other modules use (`_active`, `_limbo`, `_register_atexit`,
// `_shutdown`, `_newname`, `_start_new_thread`, ...), in the source's
// namespace order.
//
// As in the source, the Python-level classes keep their state in the
// instance `__dict__` under the source's names, their methods call each
// other through the instance, and the module globals are read at call time,
// so subclasses (`class MyThread(Thread)`, custom locks handed to
// `Condition`) and patched globals (`threading.excepthook = hook`) behave as
// in CPython.  The per-interpreter registries (`_active` / `_limbo`, the
// trace / profile hooks, the name counter, the thread state sentinels and
// the `local` dictionaries) live in a `gil_local!` slot shared by every
// Python thread of the interpreter.
//
// Threads are real OS threads under pyrust's cooperative GIL: every
// blocking operation (`Lock.acquire`, `RLock.acquire`, `Condition.wait`,
// `Event.wait`, `Semaphore.acquire`, `Barrier.wait`, `Thread.join`) ends in
// a `_thread.lock` acquire that waits with the GIL released.  A thread's
// `_tstate_lock` is released when its Python state is torn down, which is
// what `join()` and `is_alive()` observe; `_shutdown()` runs before the
// interpreter joins its non-daemon threads at exit.
//
// Deliberate differences: `functools`, `WeakSet` and `_dangling` are bound
// by a module `__getattr__` on first access (their imports cost more than
// the rest of the module); `settrace_all_threads` / `setprofile_all_threads`
// install the hook on the calling thread only (pyrust's `sys` has no
// `_settraceallthreads`); daemon threads unwinding at interpreter shutdown
// do not report their exception; `os.register_at_fork` does not exist, so
// `_after_fork` is never registered; `local` defines `__dir__` (CPython's
// `object.__dir__` reads the per-thread `__dict__`, pyrust's does not); a
// blocking, untimed acquire of a held lock with no other thread running
// raises `RuntimeError` instead of deadlocking (`NativeLock`).
//
// Layout of `bodies/threading/`: `args` (`def` / `PyArg_Parse*` argument
// binding), `support` (per-interpreter state and interpreter plumbing),
// `lock` (`_thread.lock`, `_thread.RLock`, the state sentinels), `sync`
// (`_RLock`, `Condition`, the semaphores, `Event`, `Barrier`), `local`
// (`_thread._local`), `thread` (`Thread` and its subclasses, the registry
// functions, `excepthook`, `_shutdown`), `docs` (CPython's docstrings),
// `tests` (Rust unit tests).
//
// Reference: <https://docs.python.org/3.12/library/threading.html>

#[path = "threading/args.rs"]
pub(crate) mod args;
#[path = "threading/docs.rs"]
mod docs;
#[path = "threading/local.rs"]
mod local;
#[path = "threading/lock.rs"]
pub(crate) mod lock;
#[path = "threading/support.rs"]
pub(crate) mod support;
#[path = "threading/sync.rs"]
mod sync;
#[cfg(test)]
#[path = "threading/tests.rs"]
mod tests;
#[path = "threading/thread.rs"]
mod thread;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyDict, PyModule, Value, ValueKind};

/// `__all__`.
const ALL: [&str; 28] = [
    "get_ident",
    "active_count",
    "Condition",
    "current_thread",
    "enumerate",
    "main_thread",
    "TIMEOUT_MAX",
    "Event",
    "Lock",
    "RLock",
    "Semaphore",
    "BoundedSemaphore",
    "Thread",
    "Barrier",
    "BrokenBarrierError",
    "Timer",
    "ThreadError",
    "setprofile",
    "settrace",
    "local",
    "stack_size",
    "excepthook",
    "ExceptHookArgs",
    "gettrace",
    "getprofile",
    "setprofile_all_threads",
    "settrace_all_threads",
    "get_native_id",
];

fn all_list() -> Value {
    Value::list(ALL.iter().map(|name| Value::string(*name)).collect())
}

/// The module namespace after the import-system dunders, in CPython's
/// order (`functools`, `WeakSet` and `_dangling` are bound lazily).
const NAMESPACE_ORDER: &[&str] = &[
    "_os",
    "_sys",
    "functools",
    "_time",
    "WeakSet",
    "_count",
    "_deque",
    "__all__",
    "_start_new_thread",
    "_daemon_threads_allowed",
    "_allocate_lock",
    "_set_sentinel",
    "get_ident",
    "_is_main_interpreter",
    "get_native_id",
    "_HAVE_THREAD_NATIVE_ID",
    "ThreadError",
    "_CRLock",
    "TIMEOUT_MAX",
    "_profile_hook",
    "_trace_hook",
    "setprofile",
    "setprofile_all_threads",
    "getprofile",
    "settrace",
    "settrace_all_threads",
    "gettrace",
    "Lock",
    "RLock",
    "_RLock",
    "_PyRLock",
    "Condition",
    "Semaphore",
    "BoundedSemaphore",
    "Event",
    "Barrier",
    "BrokenBarrierError",
    "_counter",
    "_newname",
    "_active_limbo_lock",
    "_active",
    "_limbo",
    "_dangling",
    "_shutdown_locks_lock",
    "_shutdown_locks",
    "_maintain_shutdown_locks",
    "Thread",
    "excepthook",
    "ExceptHookArgs",
    "__excepthook__",
    "_make_invoke_excepthook",
    "Timer",
    "_MainThread",
    "_DummyThread",
    "current_thread",
    "currentThread",
    "active_count",
    "activeCount",
    "_enumerate",
    "enumerate",
    "_threading_atexits",
    "_SHUTTING_DOWN",
    "_register_atexit",
    "stack_size",
    "_main_thread",
    "_shutdown",
    "main_thread",
    "local",
    "_after_fork",
    "__getattr__",
];

/// The class-dictionary order of each Python-level class.
const CLASS_ORDERS: &[(&str, &[&str])] = &[
    (
        "_RLock",
        &[
            "__module__",
            "__doc__",
            "__init__",
            "__repr__",
            "_at_fork_reinit",
            "acquire",
            "__enter__",
            "release",
            "__exit__",
            "_acquire_restore",
            "_release_save",
            "_is_owned",
            "_recursion_count",
        ],
    ),
    (
        "Condition",
        &[
            "__module__",
            "__doc__",
            "__init__",
            "_at_fork_reinit",
            "__enter__",
            "__exit__",
            "__repr__",
            "_release_save",
            "_acquire_restore",
            "_is_owned",
            "wait",
            "wait_for",
            "notify",
            "notify_all",
            "notifyAll",
        ],
    ),
    (
        "Semaphore",
        &[
            "__module__",
            "__doc__",
            "__init__",
            "__repr__",
            "acquire",
            "__enter__",
            "release",
            "__exit__",
        ],
    ),
    (
        "BoundedSemaphore",
        &["__module__", "__doc__", "__init__", "__repr__", "release"],
    ),
    (
        "Event",
        &[
            "__module__",
            "__doc__",
            "__init__",
            "__repr__",
            "_at_fork_reinit",
            "is_set",
            "isSet",
            "set",
            "clear",
            "wait",
        ],
    ),
    (
        "Barrier",
        &[
            "__module__",
            "__doc__",
            "__init__",
            "__repr__",
            "wait",
            "_enter",
            "_release",
            "_wait",
            "_exit",
            "reset",
            "abort",
            "_break",
            "parties",
            "n_waiting",
            "broken",
        ],
    ),
    ("BrokenBarrierError", &["__module__", "__doc__"]),
    (
        "Thread",
        &[
            "__module__",
            "__doc__",
            "_initialized",
            "__init__",
            "_reset_internal_locks",
            "__repr__",
            "start",
            "run",
            "_bootstrap",
            "_set_ident",
            "_set_native_id",
            "_set_tstate_lock",
            "_bootstrap_inner",
            "_stop",
            "_delete",
            "join",
            "_wait_for_tstate_lock",
            "name",
            "ident",
            "native_id",
            "is_alive",
            "daemon",
            "isDaemon",
            "setDaemon",
            "getName",
            "setName",
        ],
    ),
    (
        "Timer",
        &["__module__", "__doc__", "__init__", "cancel", "run"],
    ),
    ("_MainThread", &["__module__", "__init__", "__doc__"]),
    (
        "_DummyThread",
        &[
            "__module__",
            "__init__",
            "_stop",
            "is_alive",
            "join",
            "__doc__",
        ],
    ),
];

/// The docstring of a native `threading` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Rc<RefCell<PyClass>>> {
    let value = module.borrow().get_attr_value(name);
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "threading: {name} is not a class"
        ))),
    }
}

/// Remove `name` from the namespace and return it as a class.
fn take_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Rc<RefCell<PyClass>>> {
    let class = class_of(module, name)?;
    module.borrow_mut().attrs.shift_remove(name);
    Ok(class)
}

/// Remove `name` from the namespace and return its value.
fn take_attr(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow_mut()
        .attrs
        .shift_remove(name)
        .ok_or_else(|| PyError::runtime(format!("threading: missing {name}")))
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

/// Present a native class as the C type `_thread.<name>`.
fn finish_c_type(
    class: &Rc<RefCell<PyClass>>,
    name: &str,
    tp_name: &'static str,
    doc: Option<&'static str>,
    subclassable: bool,
    weakref_only: bool,
) {
    let mut class = class.borrow_mut();
    class.name = name.to_string();
    class.qualname = name.to_string();
    class
        .attrs
        .insert("__module__".to_string(), Value::string("_thread"));
    class.attrs.insert(
        "__doc__".to_string(),
        doc.map_or_else(Value::none, Value::string),
    );
    class.error_name = Some(tp_name);
    if !subclassable {
        class.non_subclassable_name = Some(tp_name);
    }
    if weakref_only {
        class.slots = Some(std::iter::once("__weakref__".to_string()).collect());
    }
    class.bump_mutation_version();
}

/// Bind what `Lib/threading.py` gets from its imports and module-level
/// statements, create `_main_thread`, and put the namespaces in CPython's
/// order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // The C types and the hidden helper classes.
    let lock_class = take_class(module, "lock")?;
    finish_c_type(
        &lock_class,
        "lock",
        lock::LOCK_TP,
        Some(docs::LOCK_DOC),
        false,
        true,
    );
    let rlock_class = class_of(module, "_CRLock")?;
    finish_c_type(&rlock_class, "RLock", lock::RLOCK_TP, None, true, true);
    let local_class = class_of(module, "local")?;
    finish_c_type(
        &local_class,
        "_local",
        local::LOCAL_TP,
        Some(docs::LOCAL_DOC),
        true,
        false,
    );
    let classes = support::Classes {
        lock: lock_class,
        rlock: rlock_class,
        local: local_class,
        invoke_excepthook: take_class(module, "_InvokeExcepthook")?,
        thread_bootstrap: take_class(module, "_ThreadBootstrap")?,
        raw_bootstrap: take_class(module, "_RawThreadBootstrap")?,
        barrier_predicate: take_class(module, "_BarrierPredicate")?,
    };
    class_of(module, "BrokenBarrierError")?
        .borrow_mut()
        .error_name = Some("threading.BrokenBarrierError");
    thread::_ExceptHookArgs::class_rc()
        .borrow_mut()
        .attrs
        .insert(
            "__doc__".to_string(),
            Value::string(docs::EXCEPTHOOK_ARGS_DOC),
        );

    let active = Value::dict(PyDict::default());
    let limbo = Value::dict(PyDict::default());
    support::install_state(support::State {
        module: Rc::clone(module),
        active: active.clone(),
        limbo: limbo.clone(),
        trace_hook: Value::none(),
        profile_hook: Value::none(),
        counter: 1,
        stack_size: 0,
        sentinels: std::collections::HashMap::new(),
        locals: Vec::new(),
        dangling: Vec::new(),
        classes,
    });

    // import os as _os; import sys as _sys; from time import monotonic as
    // _time; from itertools import count as _count; from _collections import
    // deque as _deque
    let os = interp.load_module("os")?;
    let sys = interp.load_module("sys")?;
    let time = interp.load_module("time")?;
    let monotonic = interp.get_attr(&time, "monotonic")?;
    let itertools = interp.load_module("itertools")?;
    let count = interp.get_attr(&itertools, "count")?;
    let collections = interp.load_module("collections")?;
    let deque = interp.get_attr(&collections, "deque")?;

    let allocate_lock = take_attr(module, "allocate_lock")?;
    let start_new_thread = take_attr(module, "start_new_thread")?;
    let daemon_threads_allowed = take_attr(module, "daemon_threads_allowed")?;
    let excepthook = take_attr(module, "_excepthook")?;
    let runtime_error = crate::interpreter::lookup_exc_class("RuntimeError")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    let shutdown_locks = {
        let set_type = support::builtin(interp, "set")?;
        support::call(interp, set_type, &[])?
    };

    {
        let mut m = module.borrow_mut();
        let pyrlock = m.get_attr_value("_RLock").unwrap_or_else(Value::none);
        for (name, value) in [
            ("_os", os),
            ("_sys", sys),
            ("_time", monotonic),
            ("_count", count),
            ("_deque", deque),
            ("_start_new_thread", start_new_thread),
            ("_daemon_threads_allowed", daemon_threads_allowed),
            ("_allocate_lock", allocate_lock.clone()),
            ("_HAVE_THREAD_NATIVE_ID", Value::bool_(true)),
            ("ThreadError", runtime_error),
            ("TIMEOUT_MAX", Value::float(lock::TIMEOUT_MAX)),
            ("_profile_hook", Value::none()),
            ("_trace_hook", Value::none()),
            ("Lock", allocate_lock),
            ("_PyRLock", pyrlock),
            ("_active", active),
            ("_limbo", limbo),
            ("_shutdown_locks", shutdown_locks),
            ("ExceptHookArgs", thread::_ExceptHookArgs::class()),
            ("excepthook", excepthook.clone()),
            ("__excepthook__", excepthook),
            ("_threading_atexits", Value::list(Vec::new())),
            ("_SHUTTING_DOWN", Value::bool_(false)),
        ] {
            m.insert_attr(name.to_string(), value);
        }
    }
    let active_limbo_lock = lock::new_rlock()?;
    let shutdown_locks_lock = lock::new_lock()?;
    {
        let mut m = module.borrow_mut();
        m.insert_attr("_active_limbo_lock".to_string(), active_limbo_lock);
        m.insert_attr("_shutdown_locks_lock".to_string(), shutdown_locks_lock);
    }

    // `__enter__ = acquire` in the Python classes.
    for name in ["_RLock", "Semaphore"] {
        let class = class_of(module, name)?;
        let mut class = class.borrow_mut();
        if let Some(acquire) = class.attrs.get("acquire").cloned() {
            class.attrs.insert("__enter__".to_string(), acquire);
        }
    }
    for (name, order) in CLASS_ORDERS {
        let class = class_of(module, name)?;
        let mut class = class.borrow_mut();
        reorder(&mut class.attrs, order);
        class.bump_mutation_version();
    }

    // _main_thread = _MainThread()
    let main_class = module
        .borrow()
        .get_attr_value("_MainThread")
        .ok_or_else(|| PyError::runtime("threading: missing _MainThread".into()))?;
    let main_thread = support::call(interp, main_class, &[])?;
    module
        .borrow_mut()
        .insert_attr("_main_thread".to_string(), main_thread);

    {
        let mut m = module.borrow_mut();
        let head: Vec<String> = m
            .attrs
            .keys()
            .filter(|name| name.starts_with("__") && name.ends_with("__"))
            .filter(|name| !matches!(name.as_str(), "__all__" | "__excepthook__" | "__getattr__"))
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
    }

    // --- `_thread` functions --------------------------------------------------

    fn start_new_thread(args) -> Result<Value> {
        thread::start_new_thread(_interp, args)
    }

    fn daemon_threads_allowed(args) -> Result<Value> {
        let _ = _interp;
        thread::daemon_threads_allowed(args)
    }

    fn allocate_lock(args) -> Result<Value> {
        let _ = _interp;
        thread::allocate_lock(args)
    }

    fn _set_sentinel(args) -> Result<Value> {
        let _ = _interp;
        thread::set_sentinel(args)
    }

    fn get_ident(args) -> Result<Value> {
        let _ = _interp;
        thread::get_ident(args)
    }

    fn _is_main_interpreter(args) -> Result<Value> {
        let _ = _interp;
        thread::is_main_interpreter(args)
    }

    fn get_native_id(args) -> Result<Value> {
        let _ = _interp;
        thread::get_native_id(args)
    }

    // --- profile and trace hooks ----------------------------------------------

    fn setprofile(args) -> Result<Value> {
        let _ = _interp;
        thread::set_hook_entry(thread::Hook::Profile, args)
    }

    fn setprofile_all_threads(args) -> Result<Value> {
        thread::set_hook_all_entry(_interp, thread::Hook::Profile, args)
    }

    fn getprofile(args) -> Result<Value> {
        let _ = _interp;
        thread::get_hook_entry(thread::Hook::Profile, args)
    }

    fn settrace(args) -> Result<Value> {
        let _ = _interp;
        thread::set_hook_entry(thread::Hook::Trace, args)
    }

    fn settrace_all_threads(args) -> Result<Value> {
        thread::set_hook_all_entry(_interp, thread::Hook::Trace, args)
    }

    fn gettrace(args) -> Result<Value> {
        let _ = _interp;
        thread::get_hook_entry(thread::Hook::Trace, args)
    }

    // --- synchronization ------------------------------------------------------

    fn RLock(args) -> Result<Value> {
        thread::rlock_factory(_interp, args)
    }

    /// `_thread.lock`: renamed and hidden by `post_load_init`.
    class lock {
        fn __new__(_args) -> Result<Value> {
            let _ = _interp;
            lock::lock_new()
        }

        fn acquire(args) -> Result<Value> {
            lock::lock_acquire(_interp, args)
        }

        fn acquire_lock(args) -> Result<Value> {
            lock::lock_acquire(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            lock::lock_acquire(_interp, args)
        }

        fn release(args) -> Result<Value> {
            let _ = _interp;
            lock::lock_release(args, "release")
        }

        fn release_lock(args) -> Result<Value> {
            let _ = _interp;
            lock::lock_release(args, "release_lock")
        }

        fn __exit__(args) -> Result<Value> {
            let _ = _interp;
            lock::lock_exit(args)
        }

        fn locked(args) -> Result<Value> {
            let _ = _interp;
            lock::lock_locked(args, "locked")
        }

        fn locked_lock(args) -> Result<Value> {
            let _ = _interp;
            lock::lock_locked(args, "locked_lock")
        }

        #[cfg(unix)]
        fn _at_fork_reinit(args) -> Result<Value> {
            let _ = _interp;
            lock::lock_at_fork_reinit(args)
        }

        fn __repr__(args) -> Result<Value> {
            lock::lock_repr(_interp, args)
        }
    }

    /// `_thread.RLock`, renamed by `post_load_init`.
    class _CRLock {
        fn __new__(args) -> Result<Value> {
            let _ = _interp;
            lock::rlock_new(args)
        }

        fn acquire(args) -> Result<Value> {
            lock::rlock_acquire(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            lock::rlock_acquire(_interp, args)
        }

        fn release(args) -> Result<Value> {
            let _ = _interp;
            lock::rlock_release(args, "release", false)
        }

        fn __exit__(args) -> Result<Value> {
            let _ = _interp;
            lock::rlock_release(args, "__exit__", true)
        }

        fn _is_owned(args) -> Result<Value> {
            let _ = _interp;
            lock::rlock_is_owned(args)
        }

        fn _recursion_count(args) -> Result<Value> {
            let _ = _interp;
            lock::rlock_recursion_count(args)
        }

        fn _acquire_restore(args) -> Result<Value> {
            lock::rlock_acquire_restore(_interp, args)
        }

        fn _release_save(args) -> Result<Value> {
            let _ = _interp;
            lock::rlock_release_save(args)
        }

        #[cfg(unix)]
        fn _at_fork_reinit(args) -> Result<Value> {
            let _ = _interp;
            lock::rlock_at_fork_reinit(args)
        }

        fn __repr__(args) -> Result<Value> {
            lock::rlock_repr(_interp, args)
        }
    }

    class _RLock {
        constants {
            "__doc__" => Value::string(docs::PYRLOCK_DOC),
        }

        fn __init__(args) -> Result<Value> {
            sync::pyrlock_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            sync::pyrlock_repr(_interp, args)
        }

        fn _at_fork_reinit(args) -> Result<Value> {
            sync::pyrlock_at_fork_reinit(_interp, args)
        }

        fn acquire(args) -> Result<Value> {
            sync::pyrlock_acquire(_interp, args)
        }

        fn release(args) -> Result<Value> {
            sync::pyrlock_release(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            sync::pyrlock_exit(_interp, args)
        }

        fn _acquire_restore(args) -> Result<Value> {
            sync::pyrlock_acquire_restore(_interp, args)
        }

        fn _release_save(args) -> Result<Value> {
            sync::pyrlock_release_save(_interp, args)
        }

        fn _is_owned(args) -> Result<Value> {
            sync::pyrlock_is_owned(_interp, args)
        }

        fn _recursion_count(args) -> Result<Value> {
            sync::pyrlock_recursion_count(_interp, args)
        }
    }

    class Condition {
        constants {
            "__doc__" => Value::string(docs::CONDITION_DOC),
        }

        fn __init__(args) -> Result<Value> {
            sync::cond_init(_interp, args)
        }

        fn _at_fork_reinit(args) -> Result<Value> {
            sync::cond_at_fork_reinit(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            sync::cond_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            sync::cond_exit(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            sync::cond_repr(_interp, args)
        }

        fn _release_save(args) -> Result<Value> {
            sync::cond_release_save(_interp, args)
        }

        fn _acquire_restore(args) -> Result<Value> {
            sync::cond_acquire_restore(_interp, args)
        }

        fn _is_owned(args) -> Result<Value> {
            sync::cond_is_owned(_interp, args)
        }

        fn wait(args) -> Result<Value> {
            sync::cond_wait(_interp, args)
        }

        fn wait_for(args) -> Result<Value> {
            sync::cond_wait_for(_interp, args)
        }

        fn notify(args) -> Result<Value> {
            sync::cond_notify(_interp, args)
        }

        fn notify_all(args) -> Result<Value> {
            sync::cond_notify_all(_interp, args)
        }

        fn notifyAll(args) -> Result<Value> {
            sync::cond_notify_all_deprecated(_interp, args)
        }
    }

    class Semaphore {
        constants {
            "__doc__" => Value::string(docs::SEMAPHORE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            sync::sem_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            sync::sem_repr(_interp, args)
        }

        fn acquire(args) -> Result<Value> {
            sync::sem_acquire(_interp, args)
        }

        fn release(args) -> Result<Value> {
            sync::sem_release(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            sync::sem_exit(_interp, args)
        }
    }

    class BoundedSemaphore("Semaphore") {
        constants {
            "__doc__" => Value::string(docs::BOUNDED_SEMAPHORE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            sync::bsem_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            sync::bsem_repr(_interp, args)
        }

        fn release(args) -> Result<Value> {
            sync::bsem_release(_interp, args)
        }
    }

    class Event {
        constants {
            "__doc__" => Value::string(docs::EVENT_DOC),
        }

        fn __init__(args) -> Result<Value> {
            sync::event_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            sync::event_repr(_interp, args)
        }

        fn _at_fork_reinit(args) -> Result<Value> {
            sync::event_at_fork_reinit(_interp, args)
        }

        fn is_set(args) -> Result<Value> {
            sync::event_is_set(_interp, args)
        }

        fn isSet(args) -> Result<Value> {
            sync::event_is_set_deprecated(_interp, args)
        }

        fn set(args) -> Result<Value> {
            sync::event_set(_interp, args)
        }

        fn clear(args) -> Result<Value> {
            sync::event_clear(_interp, args)
        }

        fn wait(args) -> Result<Value> {
            sync::event_wait(_interp, args)
        }
    }

    class Barrier {
        constants {
            "__doc__" => Value::string(docs::BARRIER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            sync::barrier_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            sync::barrier_repr(_interp, args)
        }

        fn wait(args) -> Result<Value> {
            sync::barrier_wait(_interp, args)
        }

        fn _enter(args) -> Result<Value> {
            sync::barrier_enter(_interp, args)
        }

        fn _release(args) -> Result<Value> {
            sync::barrier_release(_interp, args)
        }

        fn _wait(args) -> Result<Value> {
            sync::barrier_wait_inner(_interp, args)
        }

        fn _exit(args) -> Result<Value> {
            sync::barrier_exit(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            sync::barrier_reset(_interp, args)
        }

        fn abort(args) -> Result<Value> {
            sync::barrier_abort(_interp, args)
        }

        fn _break(args) -> Result<Value> {
            sync::barrier_break(_interp, args)
        }

        #[getter("parties")]
        fn parties(args) -> Result<Value> {
            sync::barrier_parties(_interp, args)
        }

        #[getter("n_waiting")]
        fn n_waiting(args) -> Result<Value> {
            sync::barrier_n_waiting(_interp, args)
        }

        #[getter("broken")]
        fn broken(args) -> Result<Value> {
            sync::barrier_broken(_interp, args)
        }
    }

    class BrokenBarrierError("RuntimeError") {
        constants {
            "__doc__" => Value::none(),
        }
    }

    /// `Barrier._wait`'s predicate (hidden by `post_load_init`).
    class _BarrierPredicate {
        fn __call__(args) -> Result<Value> {
            sync::barrier_predicate_call(_interp, args)
        }
    }

    // --- thread names and registry --------------------------------------------

    fn _counter(args) -> Result<Value> {
        let _ = _interp;
        thread::counter(args)
    }

    fn _newname(args) -> Result<Value> {
        thread::newname(_interp, args)
    }

    fn _maintain_shutdown_locks(args) -> Result<Value> {
        thread::maintain_shutdown_locks(_interp, args)
    }

    // --- Thread ---------------------------------------------------------------

    class Thread {
        constants {
            "__doc__" => Value::string(docs::THREAD_DOC),
            "_initialized" => Value::bool_(false),
        }

        fn __init__(args) -> Result<Value> {
            thread::thread_init(_interp, args)
        }

        fn _reset_internal_locks(args) -> Result<Value> {
            thread::thread_reset_internal_locks(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            thread::thread_repr(_interp, args)
        }

        fn start(args) -> Result<Value> {
            thread::thread_start(_interp, args)
        }

        fn run(args) -> Result<Value> {
            thread::thread_run(_interp, args)
        }

        fn _bootstrap(args) -> Result<Value> {
            thread::thread_bootstrap(_interp, args)
        }

        fn _set_ident(args) -> Result<Value> {
            thread::thread_set_ident(_interp, args)
        }

        fn _set_native_id(args) -> Result<Value> {
            thread::thread_set_native_id(_interp, args)
        }

        fn _set_tstate_lock(args) -> Result<Value> {
            thread::thread_set_tstate_lock(_interp, args)
        }

        fn _bootstrap_inner(args) -> Result<Value> {
            thread::thread_bootstrap_inner(_interp, args)
        }

        fn _stop(args) -> Result<Value> {
            thread::thread_stop(_interp, args)
        }

        fn _delete(args) -> Result<Value> {
            thread::thread_delete(_interp, args)
        }

        fn join(args) -> Result<Value> {
            thread::thread_join(_interp, args)
        }

        fn _wait_for_tstate_lock(args) -> Result<Value> {
            thread::thread_wait_for_tstate_lock(_interp, args)
        }

        #[getter("name")]
        fn name(args) -> Result<Value> {
            thread::thread_name(_interp, args)
        }

        #[setter("name")]
        fn set_name_prop(args) -> Result<Value> {
            thread::thread_set_name_prop(_interp, args)
        }

        #[getter("ident")]
        fn ident(args) -> Result<Value> {
            thread::thread_ident(_interp, args)
        }

        #[getter("native_id")]
        fn native_id(args) -> Result<Value> {
            thread::thread_native_id(_interp, args)
        }

        fn is_alive(args) -> Result<Value> {
            thread::thread_is_alive(_interp, args)
        }

        #[getter("daemon")]
        fn daemon(args) -> Result<Value> {
            thread::thread_daemon(_interp, args)
        }

        #[setter("daemon")]
        fn set_daemon_prop(args) -> Result<Value> {
            thread::thread_set_daemon_prop(_interp, args)
        }

        fn isDaemon(args) -> Result<Value> {
            thread::thread_is_daemon(_interp, args)
        }

        fn setDaemon(args) -> Result<Value> {
            thread::thread_set_daemon(_interp, args)
        }

        fn getName(args) -> Result<Value> {
            thread::thread_get_name(_interp, args)
        }

        fn setName(args) -> Result<Value> {
            thread::thread_set_name(_interp, args)
        }
    }

    /// `Thread.start()`'s bootstrap callable (hidden by `post_load_init`).
    class _ThreadBootstrap {
        fn __call__(args) -> Result<Value> {
            thread::thread_bootstrap_call(_interp, args)
        }
    }

    /// `_start_new_thread()`'s bootstrap callable (hidden by `post_load_init`).
    class _RawThreadBootstrap {
        fn __call__(args) -> Result<Value> {
            thread::raw_bootstrap_call(_interp, args)
        }
    }

    fn _excepthook(args) -> Result<Value> {
        thread::excepthook(_interp, args)
    }

    fn _make_invoke_excepthook(args) -> Result<Value> {
        thread::make_invoke_excepthook(_interp, args)
    }

    /// `_make_invoke_excepthook()`'s closure (hidden by `post_load_init`).
    class _InvokeExcepthook {
        fn __call__(args) -> Result<Value> {
            thread::invoke_excepthook_call(_interp, args)
        }
    }

    class Timer("Thread") {
        constants {
            "__doc__" => Value::string(docs::TIMER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            thread::timer_init(_interp, args)
        }

        fn cancel(args) -> Result<Value> {
            thread::timer_cancel(_interp, args)
        }

        fn run(args) -> Result<Value> {
            thread::timer_run(_interp, args)
        }
    }

    class _MainThread("Thread") {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            thread::main_thread_init(_interp, args)
        }
    }

    class _DummyThread("Thread") {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            thread::dummy_thread_init(_interp, args)
        }

        fn _stop(args) -> Result<Value> {
            let _ = _interp;
            thread::dummy_thread_stop(args)
        }

        fn is_alive(args) -> Result<Value> {
            thread::dummy_thread_is_alive(_interp, args)
        }

        fn join(args) -> Result<Value> {
            let _ = _interp;
            thread::dummy_thread_join(args)
        }
    }

    // --- global API functions -------------------------------------------------

    fn current_thread(args) -> Result<Value> {
        thread::current_thread(_interp, args)
    }

    fn currentThread(args) -> Result<Value> {
        thread::current_thread_deprecated(_interp, args)
    }

    fn active_count(args) -> Result<Value> {
        let _ = _interp;
        thread::active_count(args)
    }

    fn activeCount(args) -> Result<Value> {
        thread::active_count_deprecated(_interp, args)
    }

    fn _enumerate(args) -> Result<Value> {
        let _ = _interp;
        thread::enumerate_private(args)
    }

    fn enumerate(args) -> Result<Value> {
        let _ = _interp;
        thread::enumerate(args)
    }

    fn _register_atexit(args) -> Result<Value> {
        thread::register_atexit(_interp, args)
    }

    fn stack_size(args) -> Result<Value> {
        thread::stack_size(_interp, args)
    }

    fn _shutdown(args) -> Result<Value> {
        thread::shutdown(_interp, args)
    }

    fn main_thread(args) -> Result<Value> {
        let _ = _interp;
        thread::main_thread(args)
    }

    /// `_thread._local`, renamed by `post_load_init`.
    class local {
        fn __new__(args) -> Result<Value> {
            let _ = _interp;
            local::local_new(args)
        }

        fn __getattribute__(args) -> Result<Value> {
            local::local_getattribute(_interp, args)
        }

        fn __setattr__(args) -> Result<Value> {
            local::local_setattr(_interp, args)
        }

        fn __delattr__(args) -> Result<Value> {
            local::local_delattr(_interp, args)
        }

        fn __dir__(args) -> Result<Value> {
            local::local_dir(_interp, args)
        }
    }

    fn _after_fork(args) -> Result<Value> {
        thread::after_fork(_interp, args)
    }

    fn __getattr__(args) -> Result<Value> {
        thread::module_getattr(_interp, args)
    }
}
