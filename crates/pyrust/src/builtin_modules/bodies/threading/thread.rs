//! `Thread`, `Timer`, `_MainThread` and `_DummyThread`, the thread registry
//! (`_active`, `_limbo`, `current_thread()`, `enumerate()`, ...), the
//! trace / profile hooks, `excepthook` / `ExceptHookArgs` (the C
//! `_thread._excepthook` / `_thread._ExceptHookArgs`), `stack_size()`,
//! `_register_atexit()` / `_shutdown()` and the raw `_start_new_thread()`.
//!
//! A started thread runs a hidden native bootstrap callable on a new OS
//! thread (`Interpreter::spawn_python_thread`).  It calls
//! `thread._bootstrap()` and then tears the Python thread state down: the
//! thread's `local` dictionaries are dropped and its `_set_sentinel()`
//! locks are released, which is what `Thread.join()` / `is_alive()` wait
//! for (`Thread._tstate_lock`), exactly as in CPython.

use crate::ast::BinaryOp;
use crate::builtin_modules::macros::native_state::with_native_state;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, current_os_native_id, current_os_thread_ident,
};
use crate::value::{PyDict, PyKey, Value, ValueKind};

use super::args::{
    Sig, bind, no_args, receiver, sig, sig_kwonly, sig_posonly, sig_star_kw, varargs_no_kw,
};
use super::lock::{finish_thread_state, new_lock};
use super::support::{
    attr, attr_truthy, binary, builtin, call, call_kw, call_owned, call_star, check_assert, class,
    compare, del_attr, delitem, deprecated, format_text, getattr_opt, global, is, method,
    native_instance, percent, py_len, runtime_error, set_attr, set_global, setitem, ssize_of,
    str_text, sys_module, truthy, try_catch, type_error, value_error, with_state,
};

const ASSERT_INIT: &str = "Thread.__init__() not called";

// ---------------------------------------------------------------------------
// Module functions: identity, hooks, registry
// ---------------------------------------------------------------------------

/// `_thread.get_ident()`.
pub(super) fn get_ident(args: &[ExpandedCallArg]) -> Result<Value> {
    no_args("_thread.get_ident", args)?;
    Ok(Value::int(current_os_thread_ident()))
}

/// `_thread.get_native_id()`.
pub(super) fn get_native_id(args: &[ExpandedCallArg]) -> Result<Value> {
    no_args("_thread.get_native_id", args)?;
    Ok(Value::int(current_os_native_id()))
}

/// `_thread.allocate_lock()` (`threading.Lock`, `_allocate_lock`).
pub(super) fn allocate_lock(args: &[ExpandedCallArg]) -> Result<Value> {
    no_args("_thread.allocate_lock", args)?;
    new_lock()
}

/// `_thread.daemon_threads_allowed()`.
pub(super) fn daemon_threads_allowed(args: &[ExpandedCallArg]) -> Result<Value> {
    no_args("_thread.daemon_threads_allowed", args)?;
    Ok(Value::bool_(true))
}

/// `_thread._is_main_interpreter()`.
pub(super) fn is_main_interpreter(args: &[ExpandedCallArg]) -> Result<Value> {
    no_args("_thread._is_main_interpreter", args)?;
    Ok(Value::bool_(true))
}

const SETPROFILE: Sig = sig("setprofile", &["func"], 0);
const SETPROFILE_ALL: Sig = sig("setprofile_all_threads", &["func"], 0);
const GETPROFILE: Sig = sig("getprofile", &[], 0);
const SETTRACE: Sig = sig("settrace", &["func"], 0);
const SETTRACE_ALL: Sig = sig("settrace_all_threads", &["func"], 0);
const GETTRACE: Sig = sig("gettrace", &[], 0);

#[derive(Clone, Copy)]
pub(super) enum Hook {
    Trace,
    Profile,
}

impl Hook {
    fn global_name(self) -> &'static str {
        match self {
            Hook::Trace => "_trace_hook",
            Hook::Profile => "_profile_hook",
        }
    }
}

fn hook_value(hook: Hook) -> Result<Value> {
    with_state(|s| match hook {
        Hook::Trace => s.trace_hook.clone(),
        Hook::Profile => s.profile_hook.clone(),
    })
}

fn set_hook(hook: Hook, func: Value) -> Result<()> {
    let previous = with_state(|s| match hook {
        Hook::Trace => std::mem::replace(&mut s.trace_hook, func.clone()),
        Hook::Profile => std::mem::replace(&mut s.profile_hook, func.clone()),
    })?;
    drop(previous);
    set_global(hook.global_name(), func)
}

/// `settrace(func)` / `setprofile(func)`.
pub(super) fn set_hook_entry(hook: Hook, args: &[ExpandedCallArg]) -> Result<Value> {
    let sig = match hook {
        Hook::Trace => &SETTRACE,
        Hook::Profile => &SETPROFILE,
    };
    let func = bind(sig, args)?.req(0);
    set_hook(hook, func)?;
    Ok(Value::none())
}

/// `settrace_all_threads(func)` / `setprofile_all_threads(func)`.
pub(super) fn set_hook_all_entry(
    interp: &mut Interpreter,
    hook: Hook,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (sig, setter, all_threads, fallback) = match hook {
        Hook::Trace => (&SETTRACE_ALL, "settrace", "_settraceallthreads", "settrace"),
        Hook::Profile => (
            &SETPROFILE_ALL,
            "setprofile",
            "_setprofileallthreads",
            "setprofile",
        ),
    };
    let func = bind(sig, args)?.req(0);
    let set = global(setter)?;
    call(interp, set, std::slice::from_ref(&func))?;
    let sys = sys_module(interp)?;
    // pyrust's `sys` has no `_set*allthreads`; the calling thread's hook is
    // the one it can install.
    let installer = match getattr_opt(interp, &sys, all_threads)? {
        Some(installer) => installer,
        None => attr(interp, &sys, fallback)?,
    };
    call(interp, installer, &[func])?;
    Ok(Value::none())
}

/// `gettrace()` / `getprofile()`.
pub(super) fn get_hook_entry(hook: Hook, args: &[ExpandedCallArg]) -> Result<Value> {
    let sig = match hook {
        Hook::Trace => &GETTRACE,
        Hook::Profile => &GETPROFILE,
    };
    bind(sig, args)?;
    hook_value(hook)
}

const RLOCK_FACTORY: Sig = sig_star_kw("RLock", &[], 0);

/// `RLock(*args, **kwargs)`: the C `_CRLock` unless it is `None`.
pub(super) fn rlock_factory(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&RLOCK_FACTORY, args)?;
    let crlock = global("_CRLock")?;
    let factory = if crlock.is_none() {
        global("_PyRLock")?
    } else {
        crlock
    };
    call_owned(
        interp,
        factory,
        std::mem::take(&mut b.var_pos),
        std::mem::take(&mut b.var_kw),
    )
}

/// `_counter()` (`itertools.count(1).__next__`).
pub(super) fn counter(args: &[ExpandedCallArg]) -> Result<Value> {
    no_args("count.__next__", args)?;
    with_state(|s| {
        let n = s.counter;
        s.counter += 1;
        Value::int(n)
    })
}

const NEWNAME: Sig = sig("_newname", &["name_template"], 0);

/// `_newname(name_template)`.
pub(super) fn newname(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let template = bind(&NEWNAME, args)?.req(0);
    newname_impl(interp, template)
}

fn newname_impl(interp: &mut Interpreter, template: Value) -> Result<Value> {
    let counter = global("_counter")?;
    let n = call(interp, counter, &[])?;
    interp.eval_binary(template, BinaryOp::Mod, n)
}

const MAINTAIN: Sig = sig("_maintain_shutdown_locks", &[], 0);

/// `_maintain_shutdown_locks()`: drop the released locks from
/// `_shutdown_locks`.
pub(super) fn maintain_shutdown_locks(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&MAINTAIN, args)?;
    maintain_shutdown_locks_impl(interp)?;
    Ok(Value::none())
}

fn maintain_shutdown_locks_impl(interp: &mut Interpreter) -> Result<()> {
    let locks = global("_shutdown_locks")?;
    let mut to_remove = Vec::new();
    for lock in interp.collect_iterable(&locks)? {
        if !attr_call_truthy(interp, &lock, "locked")? {
            to_remove.push(lock);
        }
    }
    method(
        interp,
        &locks,
        "difference_update",
        &[Value::list(to_remove)],
    )?;
    Ok(())
}

/// `bool(obj.name())`.
fn attr_call_truthy(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    if name == "locked"
        && let Some(lock) = super::lock::lock_of(obj)
    {
        return Ok(lock.is_locked());
    }
    let result = method(interp, obj, name, &[])?;
    truthy(interp, &result)
}

const CURRENT_THREAD: Sig = sig("current_thread", &[], 0);
const CURRENTTHREAD: Sig = sig("currentThread", &[], 0);
const ACTIVE_COUNT: Sig = sig("active_count", &[], 0);
const ACTIVECOUNT: Sig = sig("activeCount", &[], 0);
const ENUMERATE_PRIVATE: Sig = sig("_enumerate", &[], 0);
const ENUMERATE: Sig = sig("enumerate", &[], 0);
const MAIN_THREAD: Sig = sig("main_thread", &[], 0);

/// `current_thread()`: `_active[get_ident()]`, or a new `_DummyThread`.
pub(super) fn current_thread_value(interp: &mut Interpreter) -> Result<Value> {
    let ident = current_os_thread_ident();
    let active = with_state(|s| s.active.clone())?;
    let found = active
        .as_dict()
        .and_then(|d| d.get(&PyKey::Int(ident)).cloned());
    if let Some(thread) = found {
        return Ok(thread);
    }
    let dummy = global("_DummyThread")?;
    call(interp, dummy, &[])
}

pub(super) fn current_thread(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&CURRENT_THREAD, args)?;
    current_thread_value(interp)
}

pub(super) fn current_thread_deprecated(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&CURRENTTHREAD, args)?;
    deprecated(
        interp,
        "currentThread() is deprecated, use current_thread() instead",
    )?;
    let current = global("current_thread")?;
    call(interp, current, &[])
}

fn registry_len() -> Result<i64> {
    with_state(|s| {
        let active = s.active.as_dict().map_or(0, |d| d.len());
        let limbo = s.limbo.as_dict().map_or(0, |d| d.len());
        (active + limbo) as i64
    })
}

pub(super) fn active_count(args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&ACTIVE_COUNT, args)?;
    Ok(Value::int(registry_len()?))
}

pub(super) fn active_count_deprecated(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&ACTIVECOUNT, args)?;
    deprecated(
        interp,
        "activeCount() is deprecated, use active_count() instead",
    )?;
    let count = global("active_count")?;
    call(interp, count, &[])
}

/// `list(_active.values()) + list(_limbo.values())`.
fn registry_threads() -> Result<Value> {
    with_state(|s| {
        let mut threads: Vec<Value> = Vec::new();
        for registry in [&s.active, &s.limbo] {
            if let Some(dict) = registry.as_dict() {
                threads.extend(dict.values().cloned());
            }
        }
        Value::list(threads)
    })
}

pub(super) fn enumerate_private(args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&ENUMERATE_PRIVATE, args)?;
    registry_threads()
}

pub(super) fn enumerate(args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&ENUMERATE, args)?;
    registry_threads()
}

pub(super) fn main_thread(args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&MAIN_THREAD, args)?;
    global("_main_thread")
}

/// `_thread.stack_size([size])`: return the old size and set the new one
/// (`stack_size()` resets it to the platform default, as in CPython).
pub(super) fn stack_size(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error("stack_size() takes no keyword arguments"));
    }
    if args.len() > 1 {
        return Err(type_error(format!(
            "stack_size() takes at most 1 argument ({} given)",
            args.len()
        )));
    }
    let new_size = match args.first() {
        Some(arg) => ssize_of(interp, &arg.value)?,
        None => 0,
    };
    if new_size < 0 {
        return Err(value_error("size must be 0 or a positive value"));
    }
    if new_size != 0 && !stack_size_valid(new_size) {
        return Err(value_error(format!("size not valid: {new_size} bytes")));
    }
    let old = with_state(|s| {
        let old = s.stack_size;
        s.stack_size = new_size as usize;
        old
    })?;
    Ok(Value::int(old as i64))
}

/// `THREAD_MIN_STACKSIZE <= size <= THREAD_MAX_STACKSIZE` (`thread_nt.h`).
#[cfg(windows)]
fn stack_size_valid(size: i64) -> bool {
    (0x8000..=0x1000_0000).contains(&size)
}

/// `size >= THREAD_STACK_MIN` (`thread_pthread.h`).
#[cfg(not(windows))]
fn stack_size_valid(size: i64) -> bool {
    size >= 0x8000
}

// ---------------------------------------------------------------------------
// excepthook / ExceptHookArgs
// ---------------------------------------------------------------------------

crate::pyrust_struct_seq! {
    pub(crate) _ExceptHookArgs in "_thread" {
        fields: [exc_type, exc_value, exc_traceback, thread],
    }
}

/// `_thread._excepthook(args, /)`: print `Exception in thread <name>:` and
/// the traceback to `sys.stderr` (or the thread's saved `_stderr`).
pub(super) fn excepthook(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(
            "_thread._excepthook() takes no keyword arguments",
        ));
    }
    let [hook_args] = args else {
        return Err(type_error(format!(
            "_thread._excepthook() takes exactly one argument ({} given)",
            args.len()
        )));
    };
    let hook_args = &hook_args.value;
    let is_hook_args = match hook_args.kind() {
        ValueKind::PyInstance(instance) => {
            std::rc::Rc::ptr_eq(&instance.borrow().class, &_ExceptHookArgs::class_rc())
        }
        _ => false,
    };
    if !is_hook_args {
        return Err(type_error(
            "_thread.excepthook argument type must be ExceptHookArgs",
        ));
    }
    let items = interp.collect_iterable(hook_args)?;
    let [exc_type, exc_value, exc_traceback, thread] = <[Value; 4]>::try_from(items)
        .map_err(|_| type_error("_thread.excepthook argument type must be ExceptHookArgs"))?;
    if let Some(system_exit) = crate::interpreter::lookup_exc_class("SystemExit")
        && is(&exc_type, &Value::py_class(system_exit))
    {
        // silently ignore SystemExit
        return Ok(Value::none());
    }
    let sys = interp.load_module("sys")?;
    let mut file = getattr_opt(interp, &sys, "stderr")?.unwrap_or_else(Value::none);
    if file.is_none() {
        if thread.is_none() {
            // do nothing if sys.stderr is None and thread is None
            return Ok(Value::none());
        }
        file = attr(interp, &thread, "_stderr")?;
        if file.is_none() {
            // do nothing if sys.stderr is None and sys.stderr was None
            // when the thread was created
            return Ok(Value::none());
        }
    }
    write(interp, &file, "Exception in thread ")?;
    let name = if thread.is_none() {
        None
    } else {
        getattr_opt(interp, &thread, "name")?
    };
    let name = match name {
        Some(name) => {
            let str_fn = builtin(interp, "str")?;
            let text = call(interp, str_fn, &[name])?;
            str_text(&text).unwrap_or_default()
        }
        None => current_os_thread_ident().to_string(),
    };
    write(interp, &file, &name)?;
    write(interp, &file, ":\n")?;
    // Display the traceback
    let traceback = interp.load_module("traceback")?;
    let print_exception = attr(interp, &traceback, "print_exception")?;
    call_kw(
        interp,
        print_exception,
        &[exc_type, exc_value, exc_traceback],
        &[("file", file.clone())],
    )?;
    method(interp, &file, "flush", &[])?;
    Ok(Value::none())
}

fn write(interp: &mut Interpreter, file: &Value, text: &str) -> Result<()> {
    method(interp, file, "write", &[Value::string(text)])?;
    Ok(())
}

const MAKE_INVOKE: Sig = sig("_make_invoke_excepthook", &[], 0);

/// Native state of `_make_invoke_excepthook()`'s `invoke_excepthook`.
pub(super) struct InvokeExcepthook {
    old_excepthook: Value,
    old_sys_excepthook: Value,
}

/// `_make_invoke_excepthook()`.
pub(super) fn make_invoke_excepthook(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&MAKE_INVOKE, args)?;
    make_invoke_excepthook_impl(interp)
}

fn make_invoke_excepthook_impl(interp: &mut Interpreter) -> Result<Value> {
    // Create a local namespace to ensure that variables remain alive
    // when _invoke_excepthook() is called, even if it is called late during
    // Python shutdown. It is mostly needed for daemon threads.
    let old_excepthook = global("excepthook")?;
    let sys = sys_module(interp)?;
    let old_sys_excepthook = attr(interp, &sys, "excepthook")?;
    if old_excepthook.is_none() {
        return Err(runtime_error("threading.excepthook is None"));
    }
    if old_sys_excepthook.is_none() {
        return Err(runtime_error("sys.excepthook is None"));
    }
    native_instance(
        class(|c| &c.invoke_excepthook)?,
        InvokeExcepthook {
            old_excepthook,
            old_sys_excepthook,
        },
    )
}

/// `invoke_excepthook(thread)`: call `threading.excepthook` with the
/// exception being handled; report a failing hook through `sys.excepthook`.
pub(super) fn invoke_excepthook_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let [thread] = rest else {
        return Err(type_error(format!(
            "_make_invoke_excepthook.<locals>.invoke_excepthook() takes 1 positional argument but {} were given",
            rest.len()
        )));
    };
    let thread = thread.value.clone();
    let (old_excepthook, old_sys_excepthook) =
        with_native_state::<InvokeExcepthook, _>(this, "function", |s| {
            Ok((s.old_excepthook.clone(), s.old_sys_excepthook.clone()))
        })?;
    let current_exc = exc_info(interp);
    let outcome = try_catch(interp, |interp| {
        let mut hook = global("excepthook")?;
        if hook.is_none() {
            hook = old_excepthook.clone();
        }
        let mut items = current_exc.to_vec();
        items.push(thread.clone());
        let hook_args_type = global("ExceptHookArgs")?;
        let hook_args = call(interp, hook_args_type, &[Value::list(items)])?;
        call(interp, hook, &[hook_args])
    })?;
    let caught = match outcome {
        Ok(_) => return Ok(Value::none()),
        Err(caught) if caught.is("Exception") => caught,
        Err(caught) => return Err(caught.reraise()),
    };
    let _ = set_attr(
        interp,
        &caught.exc,
        "__suppress_context__",
        Value::bool_(true),
    );
    caught.handle(interp, |interp, _| {
        let sys = interp.load_module("sys")?;
        let stderr = getattr_opt(interp, &sys, "stderr")?.unwrap_or_else(Value::none);
        let stderr = if stderr.is_none() {
            attr(interp, &thread, "_stderr")?
        } else {
            stderr
        };
        let print = builtin(interp, "print")?;
        call_kw(
            interp,
            print,
            &[Value::string("Exception in threading.excepthook:")],
            &[("file", stderr), ("flush", Value::bool_(true))],
        )?;
        let sys_excepthook = getattr_opt(interp, &sys, "excepthook")?.unwrap_or_else(Value::none);
        let sys_excepthook = if sys_excepthook.is_none() {
            old_sys_excepthook.clone()
        } else {
            sys_excepthook
        };
        let info = exc_info(interp);
        call(interp, sys_excepthook, &info)?;
        Ok(Value::none())
    })
}

/// `sys.exc_info()`.
fn exc_info(interp: &mut Interpreter) -> [Value; 3] {
    match interp.active_exception.clone() {
        Some(exc) if !exc.is_none() => {
            let exc_type = match exc.kind() {
                ValueKind::PyInstance(instance) => {
                    Value::py_class(std::rc::Rc::clone(&instance.borrow().class))
                }
                _ => Value::none(),
            };
            let tb = interp
                .get_attr(&exc, "__traceback__")
                .unwrap_or_else(|_| Value::none());
            [exc_type, exc, tb]
        }
        _ => [Value::none(), Value::none(), Value::none()],
    }
}

// ---------------------------------------------------------------------------
// Thread
// ---------------------------------------------------------------------------

const THREAD_INIT: Sig = sig_kwonly(
    "Thread.__init__",
    &["self", "group", "target", "name", "args", "kwargs"],
    5,
    &["daemon"],
);
const THREAD_RESET_LOCKS: Sig = sig("Thread._reset_internal_locks", &["self", "is_alive"], 0);
const THREAD_REPR: Sig = sig("Thread.__repr__", &["self"], 0);
const THREAD_START: Sig = sig("Thread.start", &["self"], 0);
const THREAD_RUN: Sig = sig("Thread.run", &["self"], 0);
const THREAD_BOOTSTRAP: Sig = sig("Thread._bootstrap", &["self"], 0);
const THREAD_SET_IDENT: Sig = sig("Thread._set_ident", &["self"], 0);
const THREAD_SET_NATIVE_ID: Sig = sig("Thread._set_native_id", &["self"], 0);
const THREAD_SET_TSTATE_LOCK: Sig = sig("Thread._set_tstate_lock", &["self"], 0);
const THREAD_BOOTSTRAP_INNER: Sig = sig("Thread._bootstrap_inner", &["self"], 0);
const THREAD_STOP: Sig = sig("Thread._stop", &["self"], 0);
const THREAD_DELETE: Sig = sig("Thread._delete", &["self"], 0);
const THREAD_JOIN: Sig = sig("Thread.join", &["self", "timeout"], 1);
const THREAD_WAIT_TSTATE: Sig = sig(
    "Thread._wait_for_tstate_lock",
    &["self", "block", "timeout"],
    2,
);
const THREAD_NAME: Sig = sig("Thread.name", &["self"], 0);
const THREAD_SET_NAME_PROP: Sig = sig("Thread.name", &["self", "name"], 0);
const THREAD_IDENT: Sig = sig("Thread.ident", &["self"], 0);
const THREAD_NATIVE_ID: Sig = sig("Thread.native_id", &["self"], 0);
const THREAD_IS_ALIVE: Sig = sig("Thread.is_alive", &["self"], 0);
const THREAD_DAEMON: Sig = sig("Thread.daemon", &["self"], 0);
const THREAD_SET_DAEMON_PROP: Sig = sig("Thread.daemon", &["self", "daemonic"], 0);
const THREAD_IS_DAEMON: Sig = sig("Thread.isDaemon", &["self"], 0);
const THREAD_SET_DAEMON: Sig = sig("Thread.setDaemon", &["self", "daemonic"], 0);
const THREAD_GET_NAME: Sig = sig("Thread.getName", &["self"], 0);
const THREAD_SET_NAME: Sig = sig("Thread.setName", &["self", "name"], 0);

pub(super) fn thread_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&THREAD_INIT, args)?;
    let this = b.req(0);
    let group = b.or_none(1);
    let target = b.or_none(2);
    let name = b.or_none(3);
    let targs = b.or(4, || Value::tuple(Vec::new()));
    let kwargs = b.or_none(5);
    let daemon = b.or_none(6);
    thread_init_impl(interp, &this, &group, target, name, targs, kwargs, daemon)?;
    Ok(Value::none())
}

#[allow(clippy::too_many_arguments)]
fn thread_init_impl(
    interp: &mut Interpreter,
    this: &Value,
    group: &Value,
    target: Value,
    name: Value,
    targs: Value,
    kwargs: Value,
    daemon: Value,
) -> Result<()> {
    check_assert(group.is_none(), Some("group argument must be None for now"))?;
    let kwargs = if kwargs.is_none() {
        Value::dict(PyDict::default())
    } else {
        kwargs
    };
    let name = if truthy(interp, &name)? {
        let str_fn = builtin(interp, "str")?;
        call(interp, str_fn, &[name])?
    } else {
        let mut name = newname_impl(interp, Value::string("Thread-%d"))?;
        if !target.is_none()
            && let Some(target_name) = getattr_opt(interp, &target, "__name__")?
        {
            let suffix = format_text(interp, &target_name)?;
            name = binary(
                interp,
                &name,
                BinaryOp::Add,
                &Value::string(format!(" ({suffix})")),
            )?;
        }
        name
    };
    set_attr(interp, this, "_target", target)?;
    set_attr(interp, this, "_name", name)?;
    set_attr(interp, this, "_args", targs)?;
    set_attr(interp, this, "_kwargs", kwargs)?;
    if daemon.is_none() {
        let current = global("current_thread")?;
        let current = call(interp, current, &[])?;
        let inherited = attr(interp, &current, "daemon")?;
        set_attr(interp, this, "_daemonic", inherited)?;
    } else {
        if truthy(interp, &daemon)? {
            let allowed = global("_daemon_threads_allowed")?;
            let allowed = call(interp, allowed, &[])?;
            if !truthy(interp, &allowed)? {
                return Err(runtime_error(
                    "daemon threads are disabled in this (sub)interpreter",
                ));
            }
        }
        set_attr(interp, this, "_daemonic", daemon)?;
    }
    set_attr(interp, this, "_ident", Value::none())?;
    set_attr(interp, this, "_native_id", Value::none())?;
    set_attr(interp, this, "_tstate_lock", Value::none())?;
    let event = global("Event")?;
    let started = call(interp, event, &[])?;
    set_attr(interp, this, "_started", started)?;
    set_attr(interp, this, "_is_stopped", Value::bool_(false))?;
    set_attr(interp, this, "_initialized", Value::bool_(true))?;
    // Copy of sys.stderr used by self._invoke_excepthook()
    let sys = sys_module(interp)?;
    let stderr = attr(interp, &sys, "stderr")?;
    set_attr(interp, this, "_stderr", stderr)?;
    let make_invoke = global("_make_invoke_excepthook")?;
    let invoke = call(interp, make_invoke, &[])?;
    set_attr(interp, this, "_invoke_excepthook", invoke)?;
    // For debugging and _after_fork()
    add_dangling(interp, this)?;
    Ok(())
}

/// `_dangling.add(thread)` (or remember it for the lazily bound
/// `_dangling`).
fn add_dangling(interp: &mut Interpreter, thread: &Value) -> Result<()> {
    let module = super::support::module()?;
    let bound = module.borrow().get_attr_value("_dangling");
    if let Some(dangling) = bound {
        method(interp, &dangling, "add", std::slice::from_ref(thread))?;
        return Ok(());
    }
    if let ValueKind::PyInstance(instance) = thread.kind() {
        let weak = std::rc::Rc::downgrade(instance);
        with_state(|s| {
            if s.dangling.len() >= 64 && s.dangling.len().is_power_of_two() {
                s.dangling.retain(|w| w.strong_count() > 0);
            }
            s.dangling.push(weak);
        })?;
    }
    Ok(())
}

pub(super) fn thread_reset_internal_locks(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&THREAD_RESET_LOCKS, args)?;
    let this = b.req(0);
    let is_alive = b.req(1);
    // private!  Called by _after_fork() to reset our internal locks as
    // they may be in an invalid state leading to a deadlock or crash.
    let started = attr(interp, &this, "_started")?;
    method(interp, &started, "_at_fork_reinit", &[])?;
    if truthy(interp, &is_alive)? {
        let tstate_lock = attr(interp, &this, "_tstate_lock")?;
        if !tstate_lock.is_none() {
            method(interp, &tstate_lock, "_at_fork_reinit", &[])?;
            method(interp, &tstate_lock, "acquire", &[])?;
        }
    } else {
        // The thread isn't alive after fork: it doesn't have a tstate
        // anymore.
        set_attr(interp, &this, "_is_stopped", Value::bool_(true))?;
        set_attr(interp, &this, "_tstate_lock", Value::none())?;
    }
    Ok(Value::none())
}

pub(super) fn thread_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREAD_REPR, args)?.req(0);
    check_assert(
        attr_truthy(interp, &this, "_initialized")?,
        Some("Thread.__init__() was not called"),
    )?;
    let mut status = "initial".to_string();
    let started = attr(interp, &this, "_started")?;
    if attr_call_truthy(interp, &started, "is_set")? {
        status = "started".to_string();
    }
    method(interp, &this, "is_alive", &[])?; // easy way to get ._is_stopped set when appropriate
    if attr_truthy(interp, &this, "_is_stopped")? {
        status = "stopped".to_string();
    }
    if attr_truthy(interp, &this, "_daemonic")? {
        status.push_str(" daemon");
    }
    let ident = attr(interp, &this, "_ident")?;
    if !ident.is_none() {
        status = percent(interp, "%s %s", vec![Value::string(status), ident])?;
    }
    let cls = attr(interp, &this, "__class__")?;
    let cls_name = attr(interp, &cls, "__name__")?;
    let name = attr(interp, &this, "_name")?;
    let text = percent(
        interp,
        "<%s(%s, %s)>",
        vec![cls_name, name, Value::string(status)],
    )?;
    Ok(Value::string(text))
}

pub(super) fn thread_start(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREAD_START, args)?.req(0);
    if !attr_truthy(interp, &this, "_initialized")? {
        return Err(runtime_error("thread.__init__() not called"));
    }
    let started = attr(interp, &this, "_started")?;
    if attr_call_truthy(interp, &started, "is_set")? {
        return Err(runtime_error("threads can only be started once"));
    }
    let limbo = with_state(|s| s.limbo.clone())?;
    setitem(interp, &limbo, this.clone(), this.clone())?;
    let start_new = global("_start_new_thread")?;
    let spawned = try_catch(interp, |interp| {
        if is_native(&start_new, "start_new_thread") {
            spawn_thread(interp, &this)
        } else {
            let bootstrap = attr(interp, &this, "_bootstrap")?;
            call(interp, start_new, &[bootstrap, Value::tuple(Vec::new())]).map(drop)
        }
    })?;
    if let Err(caught) = spawned {
        if !caught.is("Exception") {
            return Err(caught.reraise());
        }
        let error = caught.error.clone();
        caught.handle(interp, |interp, _| delitem(interp, &limbo, this.clone()))?;
        return Err(error);
    }
    method(interp, &started, "wait", &[])?;
    Ok(Value::none())
}

/// Whether `value` is this module's native function `name`.
fn is_native(value: &Value, name: &str) -> bool {
    matches!(value.kind(), ValueKind::BuiltinFunction(registered)
        if registered.strip_prefix("threading.") == Some(name))
}

/// `_start_new_thread(self._bootstrap, ())` for a `Thread`, with the
/// thread's daemon flag handed to the runtime (non-daemon threads are also
/// joined by the interpreter itself at exit).
fn spawn_thread(interp: &mut Interpreter, thread: &Value) -> Result<()> {
    let bootstrap = attr(interp, thread, "_bootstrap")?;
    interp.emit_audit_event(
        "_thread.start_new_thread",
        &[bootstrap, Value::tuple(Vec::new()), Value::none()],
    )?;
    let daemon = attr_truthy(interp, thread, "_daemonic")?;
    let runner = native_instance(
        class(|c| &c.thread_bootstrap)?,
        ThreadBootstrap {
            thread: thread.clone(),
        },
    )?;
    let stack_size = with_state(|s| s.stack_size)?;
    interp.spawn_python_thread(runner, daemon, stack_size)?;
    Ok(())
}

/// Native state of the callable a `Thread.start()` runs on the new thread.
pub(super) struct ThreadBootstrap {
    thread: Value,
}

/// Run `thread._bootstrap()`, then tear the thread state down.
pub(super) fn thread_bootstrap_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, _) = receiver(args)?;
    let thread =
        with_native_state::<ThreadBootstrap, _>(this, "function", |s| Ok(s.thread.clone()))?;
    let ident = current_os_thread_ident();
    let bootstrap = attr(interp, &thread, "_bootstrap");
    let outcome = bootstrap
        .clone()
        .and_then(|bootstrap| call(interp, bootstrap, &[]));
    if let Err(err) = outcome {
        report_thread_error(interp, err, bootstrap.unwrap_or_else(|_| thread.clone()));
    }
    drop(thread);
    finish_thread_state(ident);
    Ok(Value::none())
}

/// CPython's `thread_run`: an exception escaping the thread's function is
/// cleared when it is `SystemExit` (or a daemon unwinding at interpreter
/// shutdown) and otherwise reported as unraisable "in thread started by".
fn report_thread_error(interp: &mut Interpreter, err: PyError, func: Value) {
    let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
    let is_exit = interp
        .materialize_pyerror(err.clone())
        .ok()
        .and_then(|exc| match exc.kind() {
            ValueKind::PyInstance(instance) => Some(std::rc::Rc::clone(&instance.borrow().class)),
            _ => None,
        })
        .is_some_and(|cls| pyrust_core::class_chain_contains_builtin_exception(&cls, "SystemExit"));
    if !is_exit && !interp.cold.gil_state.is_shutting_down() {
        interp.report_unraisable(
            err,
            &frames,
            Some("Exception ignored in thread started by"),
            func,
        );
    }
    pyrust_core::reset_captured_error_frames();
}

pub(super) fn thread_run(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREAD_RUN, args)?.req(0);
    let outcome = (|| {
        let target = attr(interp, &this, "_target")?;
        if !target.is_none() {
            let targs = attr(interp, &this, "_args")?;
            let kwargs = attr(interp, &this, "_kwargs")?;
            call_star(interp, target, &targs, &kwargs)?;
        }
        Ok(())
    })();
    // finally:
    // Avoid a refcycle if the thread is running a function with
    // an argument that has a member that points to the thread.
    let cleanup = (|| {
        del_attr(interp, &this, "_target")?;
        del_attr(interp, &this, "_args")?;
        del_attr(interp, &this, "_kwargs")
    })();
    cleanup?;
    outcome.map(|()| Value::none())
}

pub(super) fn thread_bootstrap(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&THREAD_BOOTSTRAP, args)?.req(0);
    // Wrapper around the real bootstrap code that ignores exceptions during
    // interpreter cleanup (`_sys` is never None in pyrust, so they propagate).
    method(interp, &this, "_bootstrap_inner", &[])?;
    Ok(Value::none())
}

pub(super) fn thread_set_ident(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&THREAD_SET_IDENT, args)?.req(0);
    let get_ident = global("get_ident")?;
    let ident = call(interp, get_ident, &[])?;
    set_attr(interp, &this, "_ident", ident)?;
    Ok(Value::none())
}

pub(super) fn thread_set_native_id(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&THREAD_SET_NATIVE_ID, args)?.req(0);
    let get_native_id = global("get_native_id")?;
    let native_id = call(interp, get_native_id, &[])?;
    set_attr(interp, &this, "_native_id", native_id)?;
    Ok(Value::none())
}

pub(super) fn thread_set_tstate_lock(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&THREAD_SET_TSTATE_LOCK, args)?.req(0);
    // Set a lock object which will be released by the interpreter when
    // the underlying thread state (see pystate.h) gets deleted.
    let set_sentinel = global("_set_sentinel")?;
    let lock = call(interp, set_sentinel, &[])?;
    set_attr(interp, &this, "_tstate_lock", lock)?;
    let lock = attr(interp, &this, "_tstate_lock")?;
    method(interp, &lock, "acquire", &[])?;
    if !attr_truthy(interp, &this, "daemon")? {
        maintain_shutdown_locks_impl(interp)?;
        let locks = global("_shutdown_locks")?;
        let lock = attr(interp, &this, "_tstate_lock")?;
        method(interp, &locks, "add", &[lock])?;
    }
    Ok(Value::none())
}

pub(super) fn thread_bootstrap_inner(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&THREAD_BOOTSTRAP_INNER, args)?.req(0);
    let body: Result<()> = (|| {
        method(interp, &this, "_set_ident", &[])?;
        method(interp, &this, "_set_tstate_lock", &[])?;
        method(interp, &this, "_set_native_id", &[])?;
        let started = attr(interp, &this, "_started")?;
        method(interp, &started, "set", &[])?;
        let (active, limbo) = with_state(|s| (s.active.clone(), s.limbo.clone()))?;
        let ident = attr(interp, &this, "_ident")?;
        setitem(interp, &active, ident, this.clone())?;
        delitem(interp, &limbo, this.clone())?;

        let sys = sys_module(interp)?;
        let trace_hook = hook_value(Hook::Trace)?;
        if truthy(interp, &trace_hook)? {
            method(interp, &sys, "settrace", &[trace_hook])?;
        }
        let profile_hook = hook_value(Hook::Profile)?;
        if truthy(interp, &profile_hook)? {
            method(interp, &sys, "setprofile", &[profile_hook])?;
        }

        match try_catch(interp, |interp| method(interp, &this, "run", &[]))? {
            Ok(_) => Ok(()),
            // A daemon thread unwinding at interpreter shutdown is not an
            // error to report.
            Err(caught) if interp.cold.gil_state.is_shutting_down() => Err(caught.reraise()),
            Err(caught) => caught.handle(interp, |interp, _| {
                let invoke = attr(interp, &this, "_invoke_excepthook")?;
                call(interp, invoke, std::slice::from_ref(&this)).map(drop)
            }),
        }
    })();
    // finally:
    let deleted = method(interp, &this, "_delete", &[]);
    deleted?;
    body.map(|()| Value::none())
}

pub(super) fn thread_stop(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREAD_STOP, args)?.req(0);
    let lock = attr(interp, &this, "_tstate_lock")?;
    if !lock.is_none() {
        check_assert(!attr_call_truthy(interp, &lock, "locked")?, None)?;
    }
    set_attr(interp, &this, "_is_stopped", Value::bool_(true))?;
    set_attr(interp, &this, "_tstate_lock", Value::none())?;
    if !attr_truthy(interp, &this, "daemon")? {
        // Remove our lock and other released locks from _shutdown_locks
        maintain_shutdown_locks_impl(interp)?;
    }
    Ok(Value::none())
}

pub(super) fn thread_delete(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&THREAD_DELETE, args)?;
    let active = with_state(|s| s.active.clone())?;
    delitem(interp, &active, Value::int(current_os_thread_ident()))?;
    Ok(Value::none())
}

pub(super) fn thread_join(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&THREAD_JOIN, args)?;
    let this = b.req(0);
    let timeout = b.or_none(1);
    if !attr_truthy(interp, &this, "_initialized")? {
        return Err(runtime_error("Thread.__init__() not called"));
    }
    let started = attr(interp, &this, "_started")?;
    if !attr_call_truthy(interp, &started, "is_set")? {
        return Err(runtime_error("cannot join thread before it is started"));
    }
    let current = global("current_thread")?;
    let current = call(interp, current, &[])?;
    if is(&this, &current) {
        return Err(runtime_error("cannot join current thread"));
    }
    if timeout.is_none() {
        method(interp, &this, "_wait_for_tstate_lock", &[])?;
    } else {
        // the behavior of a negative timeout isn't documented, but
        // historically .join(timeout=x) for x<0 has acted as if timeout=0
        let zero = Value::int(0);
        let timeout = if compare(interp, &zero, BinaryOp::Gt, &timeout)? {
            zero
        } else {
            timeout
        };
        let wait = attr(interp, &this, "_wait_for_tstate_lock")?;
        call_kw(interp, wait, &[], &[("timeout", timeout)])?;
    }
    Ok(Value::none())
}

pub(super) fn thread_wait_for_tstate_lock(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&THREAD_WAIT_TSTATE, args)?;
    let this = b.req(0);
    let block = b.or(1, || Value::bool_(true));
    let timeout = b.or(2, || Value::int(-1));
    wait_for_tstate_lock(interp, &this, block, timeout)?;
    Ok(Value::none())
}

fn wait_for_tstate_lock(
    interp: &mut Interpreter,
    this: &Value,
    block: Value,
    timeout: Value,
) -> Result<()> {
    // Issue #18808: wait for the thread state to be gone.
    let lock = attr(interp, this, "_tstate_lock")?;
    if lock.is_none() {
        // already determined that the C code is done
        check_assert(attr_truthy(interp, this, "_is_stopped")?, None)?;
        return Ok(());
    }
    let outcome = try_catch(interp, |interp| {
        let acquired = method(interp, &lock, "acquire", &[block, timeout])?;
        if truthy(interp, &acquired)? {
            method(interp, &lock, "release", &[])?;
            method(interp, this, "_stop", &[])?;
        }
        Ok(())
    })?;
    if let Err(caught) = outcome {
        let error = caught.error.clone();
        caught.handle(interp, |interp, _| {
            if attr_call_truthy(interp, &lock, "locked")? {
                // bpo-45274: lock.acquire() acquired the lock, but the
                // function was interrupted with an exception before reaching
                // the lock.release().
                method(interp, &lock, "release", &[])?;
                method(interp, this, "_stop", &[])?;
            }
            Ok(())
        })?;
        return Err(error);
    }
    Ok(())
}

pub(super) fn thread_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREAD_NAME, args)?.req(0);
    check_assert(
        attr_truthy(interp, &this, "_initialized")?,
        Some(ASSERT_INIT),
    )?;
    attr(interp, &this, "_name")
}

pub(super) fn thread_set_name_prop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&THREAD_SET_NAME_PROP, args)?;
    let this = b.req(0);
    let name = b.req(1);
    check_assert(
        attr_truthy(interp, &this, "_initialized")?,
        Some(ASSERT_INIT),
    )?;
    let str_fn = builtin(interp, "str")?;
    let name = call(interp, str_fn, &[name])?;
    set_attr(interp, &this, "_name", name)?;
    Ok(Value::none())
}

pub(super) fn thread_ident(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREAD_IDENT, args)?.req(0);
    check_assert(
        attr_truthy(interp, &this, "_initialized")?,
        Some(ASSERT_INIT),
    )?;
    attr(interp, &this, "_ident")
}

pub(super) fn thread_native_id(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&THREAD_NATIVE_ID, args)?.req(0);
    check_assert(
        attr_truthy(interp, &this, "_initialized")?,
        Some(ASSERT_INIT),
    )?;
    attr(interp, &this, "_native_id")
}

pub(super) fn thread_is_alive(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREAD_IS_ALIVE, args)?.req(0);
    check_assert(
        attr_truthy(interp, &this, "_initialized")?,
        Some(ASSERT_INIT),
    )?;
    if attr_truthy(interp, &this, "_is_stopped")? {
        return Ok(Value::bool_(false));
    }
    let started = attr(interp, &this, "_started")?;
    if !attr_call_truthy(interp, &started, "is_set")? {
        return Ok(Value::bool_(false));
    }
    method(
        interp,
        &this,
        "_wait_for_tstate_lock",
        &[Value::bool_(false)],
    )?;
    Ok(Value::bool_(!attr_truthy(interp, &this, "_is_stopped")?))
}

pub(super) fn thread_daemon(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREAD_DAEMON, args)?.req(0);
    check_assert(
        attr_truthy(interp, &this, "_initialized")?,
        Some(ASSERT_INIT),
    )?;
    attr(interp, &this, "_daemonic")
}

pub(super) fn thread_set_daemon_prop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&THREAD_SET_DAEMON_PROP, args)?;
    let this = b.req(0);
    let daemonic = b.req(1);
    if !attr_truthy(interp, &this, "_initialized")? {
        return Err(runtime_error("Thread.__init__() not called"));
    }
    if truthy(interp, &daemonic)? {
        let allowed = global("_daemon_threads_allowed")?;
        let allowed = call(interp, allowed, &[])?;
        if !truthy(interp, &allowed)? {
            return Err(runtime_error(
                "daemon threads are disabled in this interpreter",
            ));
        }
    }
    let started = attr(interp, &this, "_started")?;
    if attr_call_truthy(interp, &started, "is_set")? {
        return Err(runtime_error("cannot set daemon status of active thread"));
    }
    set_attr(interp, &this, "_daemonic", daemonic)?;
    Ok(Value::none())
}

pub(super) fn thread_is_daemon(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&THREAD_IS_DAEMON, args)?.req(0);
    deprecated(
        interp,
        "isDaemon() is deprecated, get the daemon attribute instead",
    )?;
    attr(interp, &this, "daemon")
}

pub(super) fn thread_set_daemon(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&THREAD_SET_DAEMON, args)?;
    let this = b.req(0);
    let daemonic = b.req(1);
    deprecated(
        interp,
        "setDaemon() is deprecated, set the daemon attribute instead",
    )?;
    set_attr(interp, &this, "daemon", daemonic)?;
    Ok(Value::none())
}

pub(super) fn thread_get_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&THREAD_GET_NAME, args)?.req(0);
    deprecated(
        interp,
        "getName() is deprecated, get the name attribute instead",
    )?;
    attr(interp, &this, "name")
}

pub(super) fn thread_set_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&THREAD_SET_NAME, args)?;
    let this = b.req(0);
    let name = b.req(1);
    deprecated(
        interp,
        "setName() is deprecated, set the name attribute instead",
    )?;
    set_attr(interp, &this, "name", name)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Timer, _MainThread, _DummyThread
// ---------------------------------------------------------------------------

const TIMER_INIT: Sig = sig(
    "Timer.__init__",
    &["self", "interval", "function", "args", "kwargs"],
    2,
);
const TIMER_CANCEL: Sig = sig("Timer.cancel", &["self"], 0);
const TIMER_RUN: Sig = sig("Timer.run", &["self"], 0);
const MAIN_INIT: Sig = sig("_MainThread.__init__", &["self"], 0);
const DUMMY_INIT: Sig = sig("_DummyThread.__init__", &["self"], 0);
const DUMMY_STOP: Sig = sig("_DummyThread._stop", &["self"], 0);
const DUMMY_IS_ALIVE: Sig = sig("_DummyThread.is_alive", &["self"], 0);
const DUMMY_JOIN: Sig = sig("_DummyThread.join", &["self", "timeout"], 1);

/// `Thread.__init__(self, *pos, **kw)` through the `Thread` global.
fn base_init(interp: &mut Interpreter, this: &Value, kw: &[(&str, Value)]) -> Result<()> {
    let thread_cls = global("Thread")?;
    let init = attr(interp, &thread_cls, "__init__")?;
    call_kw(interp, init, std::slice::from_ref(this), kw)?;
    Ok(())
}

pub(super) fn timer_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&TIMER_INIT, args)?;
    let this = b.req(0);
    let interval = b.req(1);
    let function = b.req(2);
    let targs = b.or_none(3);
    let kwargs = b.or_none(4);
    base_init(interp, &this, &[])?;
    set_attr(interp, &this, "interval", interval)?;
    set_attr(interp, &this, "function", function)?;
    let targs = if targs.is_none() {
        Value::list(Vec::new())
    } else {
        targs
    };
    set_attr(interp, &this, "args", targs)?;
    let kwargs = if kwargs.is_none() {
        Value::dict(PyDict::default())
    } else {
        kwargs
    };
    set_attr(interp, &this, "kwargs", kwargs)?;
    let event = global("Event")?;
    let finished = call(interp, event, &[])?;
    set_attr(interp, &this, "finished", finished)?;
    Ok(Value::none())
}

pub(super) fn timer_cancel(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&TIMER_CANCEL, args)?.req(0);
    // Stop the timer if it hasn't finished yet.
    let finished = attr(interp, &this, "finished")?;
    method(interp, &finished, "set", &[])?;
    Ok(Value::none())
}

pub(super) fn timer_run(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&TIMER_RUN, args)?.req(0);
    let finished = attr(interp, &this, "finished")?;
    let interval = attr(interp, &this, "interval")?;
    method(interp, &finished, "wait", &[interval])?;
    let finished = attr(interp, &this, "finished")?;
    if !attr_call_truthy(interp, &finished, "is_set")? {
        let function = attr(interp, &this, "function")?;
        let targs = attr(interp, &this, "args")?;
        let kwargs = attr(interp, &this, "kwargs")?;
        call_star(interp, function, &targs, &kwargs)?;
    }
    let finished = attr(interp, &this, "finished")?;
    method(interp, &finished, "set", &[])?;
    Ok(Value::none())
}

pub(super) fn main_thread_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&MAIN_INIT, args)?.req(0);
    base_init(
        interp,
        &this,
        &[
            ("name", Value::string("MainThread")),
            ("daemon", Value::bool_(false)),
        ],
    )?;
    method(interp, &this, "_set_tstate_lock", &[])?;
    let started = attr(interp, &this, "_started")?;
    method(interp, &started, "set", &[])?;
    method(interp, &this, "_set_ident", &[])?;
    method(interp, &this, "_set_native_id", &[])?;
    register_active(interp, &this)?;
    Ok(Value::none())
}

/// `with _active_limbo_lock: _active[self._ident] = self`.
fn register_active(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let active = with_state(|s| s.active.clone())?;
    let ident = attr(interp, this, "_ident")?;
    setitem(interp, &active, ident, this.clone())
}

pub(super) fn dummy_thread_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&DUMMY_INIT, args)?.req(0);
    let name = newname_impl(interp, Value::string("Dummy-%d"))?;
    let allowed = global("_daemon_threads_allowed")?;
    let daemon = call(interp, allowed, &[])?;
    base_init(interp, &this, &[("name", name), ("daemon", daemon)])?;
    let started = attr(interp, &this, "_started")?;
    method(interp, &started, "set", &[])?;
    method(interp, &this, "_set_ident", &[])?;
    method(interp, &this, "_set_native_id", &[])?;
    register_active(interp, &this)?;
    Ok(Value::none())
}

pub(super) fn dummy_thread_stop(args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&DUMMY_STOP, args)?;
    Ok(Value::none())
}

pub(super) fn dummy_thread_is_alive(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&DUMMY_IS_ALIVE, args)?.req(0);
    let alive = !attr_truthy(interp, &this, "_is_stopped")? && {
        let started = attr(interp, &this, "_started")?;
        attr_call_truthy(interp, &started, "is_set")?
    };
    check_assert(alive, None)?;
    Ok(Value::bool_(true))
}

pub(super) fn dummy_thread_join(args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&DUMMY_JOIN, args)?;
    Err(super::support::assertion_error(Some(
        "cannot join a dummy thread",
    )))
}

// ---------------------------------------------------------------------------
// _register_atexit / _shutdown / _after_fork
// ---------------------------------------------------------------------------

const REGISTER_ATEXIT: Sig = sig_star_kw("_register_atexit", &["func"], 0);
const SHUTDOWN: Sig = sig("_shutdown", &[], 0);
const AFTER_FORK: Sig = sig("_after_fork", &[], 0);

pub(super) fn register_atexit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&REGISTER_ATEXIT, args)?;
    let func = b.req(0);
    if attr_truthy_global("_SHUTTING_DOWN", interp)? {
        return Err(runtime_error("can't register atexit after shutdown"));
    }
    let functools = interp.load_module("functools")?;
    let partial = attr(interp, &functools, "partial")?;
    let mut pos = vec![func];
    pos.append(&mut b.var_pos);
    let call_obj = call_owned(interp, partial, pos, std::mem::take(&mut b.var_kw))?;
    let atexits = global("_threading_atexits")?;
    method(interp, &atexits, "append", &[call_obj])?;
    Ok(Value::none())
}

fn attr_truthy_global(name: &str, interp: &mut Interpreter) -> Result<bool> {
    let value = global(name)?;
    truthy(interp, &value)
}

pub(super) fn shutdown(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&SHUTDOWN, args)?;
    let main = global("_main_thread")?;
    // Obscure:  other threads may be waiting to join _main_thread.  That's
    // dubious, but some code does it.  We can't wait for C code to release
    // the main thread's tstate_lock - that won't happen until the interpreter
    // is nearly dead.  So we release it here.
    if attr_truthy(interp, &main, "_is_stopped")? {
        let is_main = global("_is_main_interpreter")?;
        let is_main = call(interp, is_main, &[])?;
        if truthy(interp, &is_main)? {
            // _shutdown() was already called
            return Ok(Value::none());
        }
    }
    set_global("_SHUTTING_DOWN", Value::bool_(true))?;
    // Call registered threading atexit functions before threads are joined.
    // Order is reversed, similar to atexit.
    let atexits = global("_threading_atexits")?;
    let mut calls = interp.collect_iterable(&atexits)?;
    calls.reverse();
    for atexit_call in calls {
        call(interp, atexit_call, &[])?;
    }
    // Main thread
    let main_ident = attr(interp, &main, "ident")?;
    if compare(
        interp,
        &main_ident,
        BinaryOp::Eq,
        &Value::int(current_os_thread_ident()),
    )? {
        let tlock = attr(interp, &main, "_tstate_lock")?;
        // The main thread isn't finished yet, so its thread state lock can't
        // have been released.
        check_assert(!tlock.is_none(), None)?;
        check_assert(attr_call_truthy(interp, &tlock, "locked")?, None)?;
        method(interp, &tlock, "release", &[])?;
        method(interp, &main, "_stop", &[])?;
    }
    // Join all non-deamon threads
    loop {
        let shutdown_locks = global("_shutdown_locks")?;
        let locks = interp.collect_iterable(&shutdown_locks)?;
        method(interp, &shutdown_locks, "clear", &[])?;
        if locks.is_empty() {
            break;
        }
        for lock in locks {
            // mimic Thread.join()
            method(interp, &lock, "acquire", &[])?;
            method(interp, &lock, "release", &[])?;
        }
        // new threads can be spawned while we were waiting for the other
        // threads to complete
    }
    Ok(Value::none())
}

pub(super) fn after_fork(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&AFTER_FORK, args)?;
    // Reset _active_limbo_lock, in case we forked while the lock was held
    // by another (non-forked) thread.
    let rlock = global("RLock")?;
    let fresh = call(interp, rlock, &[])?;
    set_global("_active_limbo_lock", fresh)?;
    let ident = current_os_thread_ident();
    let (active, limbo) = with_state(|s| (s.active.clone(), s.limbo.clone()))?;
    let found = active
        .as_dict()
        .and_then(|d| d.get(&PyKey::Int(ident)).cloned());
    let current = match found {
        Some(current) => current,
        None => {
            let main_cls = global("_MainThread")?;
            call(interp, main_cls, &[])?
        }
    };
    set_global("_main_thread", current.clone())?;
    // reset _shutdown() locks: threads re-register their _tstate_lock below
    let allocate = global("_allocate_lock")?;
    let fresh_lock = call(interp, allocate, &[])?;
    set_global("_shutdown_locks_lock", fresh_lock)?;
    let set_type = builtin(interp, "set")?;
    let fresh_set = call(interp, set_type, &[])?;
    set_global("_shutdown_locks", fresh_set)?;

    // threads = set(_enumerate()); threads.update(_dangling)
    let registered = registry_threads()?;
    let mut threads = interp.collect_iterable(&registered)?;
    let module_value = Value::py_module(super::support::module()?);
    let dangling = interp.get_attr(&module_value, "_dangling")?;
    threads.extend(interp.collect_iterable(&dangling)?);
    let mut seen: Vec<Value> = Vec::new();
    let mut new_active: Vec<(Value, Value)> = Vec::new();
    for thread in threads {
        if seen.iter().any(|t| is(t, &thread)) {
            continue;
        }
        seen.push(thread.clone());
        if is(&thread, &current) {
            // There is only one active thread. We reset the ident to
            // its new value since it can have changed.
            method(
                interp,
                &thread,
                "_reset_internal_locks",
                &[Value::bool_(true)],
            )?;
            let dummy_cls = global("_DummyThread")?;
            let isinstance = builtin(interp, "isinstance")?;
            let is_dummy = call(interp, isinstance, &[thread.clone(), dummy_cls])?;
            if truthy(interp, &is_dummy)? {
                let main_cls = global("_MainThread")?;
                set_attr(interp, &thread, "__class__", main_cls)?;
                set_attr(interp, &thread, "_name", Value::string("MainThread"))?;
                set_attr(interp, &thread, "_daemonic", Value::bool_(false))?;
                method(interp, &thread, "_set_tstate_lock", &[])?;
            }
            set_attr(interp, &thread, "_ident", Value::int(ident))?;
            new_active.push((Value::int(ident), thread));
        } else {
            // All the others are already stopped.
            method(
                interp,
                &thread,
                "_reset_internal_locks",
                &[Value::bool_(false)],
            )?;
            method(interp, &thread, "_stop", &[])?;
        }
    }
    method(interp, &limbo, "clear", &[])?;
    method(interp, &active, "clear", &[])?;
    for (key, thread) in new_active {
        setitem(interp, &active, key, thread)?;
    }
    let n = py_len(interp, &active)?;
    check_assert(compare(interp, &n, BinaryOp::Eq, &Value::int(1))?, None)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _start_new_thread (`_thread.start_new_thread`)
// ---------------------------------------------------------------------------

/// Native state of the callable a raw `_start_new_thread()` runs.
pub(super) struct RawBootstrap {
    func: Value,
    args: Vec<Value>,
    kwargs: Vec<(String, Value)>,
}

/// `_thread.start_new_thread(function, args[, kwargs])`: run
/// `function(*args, **kwargs)` on a new (daemonic) thread and return its
/// identifier.
pub(super) fn start_new_thread(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let pos = varargs_no_kw("start_new_thread", args)?;
    if pos.len() < 2 || pos.len() > 3 {
        let expected = if pos.len() < 2 {
            "at least 2"
        } else {
            "at most 3"
        };
        return Err(type_error(format!(
            "start_new_thread expected {expected} arguments, got {}",
            pos.len()
        )));
    }
    let func = pos[0].clone();
    let callable = builtin(interp, "callable")?;
    let is_callable = call(interp, callable, std::slice::from_ref(&func))?;
    if !truthy(interp, &is_callable)? {
        return Err(type_error("first arg must be callable"));
    }
    let ValueKind::Tuple(items) = pos[1].kind() else {
        return Err(type_error("2nd arg must be a tuple"));
    };
    let fargs = items.to_vec();
    let kwargs = pos.get(2).cloned().unwrap_or_else(Value::none);
    if !kwargs.is_none() && kwargs.as_dict().is_none() {
        return Err(type_error("optional 3rd arg must be a dictionary"));
    }
    interp.emit_audit_event(
        "_thread.start_new_thread",
        &[func.clone(), pos[1].clone(), kwargs.clone()],
    )?;
    let kw = super::support::mapping_items(interp, &kwargs)?;
    let runner = native_instance(
        class(|c| &c.raw_bootstrap)?,
        RawBootstrap {
            func,
            args: fargs,
            kwargs: kw,
        },
    )?;
    let stack_size = with_state(|s| s.stack_size)?;
    let ident = interp
        .spawn_python_thread(runner, true, stack_size)
        .map_err(|_| runtime_error("can't start new thread"))?;
    Ok(Value::int(ident))
}

/// Run a raw thread's function; report its exception (not `SystemExit`) as
/// unraisable, then tear the thread state down.
pub(super) fn raw_bootstrap_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, _) = receiver(args)?;
    let (func, fargs, kwargs) = with_native_state::<RawBootstrap, _>(this, "function", |s| {
        Ok((s.func.clone(), s.args.clone(), s.kwargs.clone()))
    })?;
    let ident = current_os_thread_ident();
    if let Err(err) = call_owned(interp, func.clone(), fargs, kwargs) {
        report_thread_error(interp, err, func);
    }
    finish_thread_state(ident);
    Ok(Value::none())
}

/// `_thread._set_sentinel` re-export for the module table.
pub(super) fn set_sentinel(args: &[ExpandedCallArg]) -> Result<Value> {
    super::lock::set_sentinel(args)
}

/// `module.__getattr__(name)` for the names bound lazily (their imports
/// cost more than the rest of the module): `functools`, `WeakSet` and
/// `_dangling`.
pub(super) fn module_getattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const GETATTR: Sig = sig_posonly("__getattr__", &["name"], 0);
    let name = bind(&GETATTR, args)?.req(0);
    let module = super::support::module()?;
    let value = match name.as_str() {
        Some("functools") => interp.load_module("functools")?,
        Some("WeakSet") => {
            let weakrefset = interp.load_module("_weakrefset")?;
            attr(interp, &weakrefset, "WeakSet")?
        }
        Some("_dangling") => {
            let weakrefset = interp.load_module("_weakrefset")?;
            let weak_set = attr(interp, &weakrefset, "WeakSet")?;
            let pending = with_state(|s| std::mem::take(&mut s.dangling))?;
            let live: Vec<Value> = pending
                .iter()
                .filter_map(std::rc::Weak::upgrade)
                .map(Value::py_instance)
                .collect();
            call(interp, weak_set, &[Value::list(live)])?
        }
        _ => {
            let shown = super::support::repr_of(interp, &name)?;
            return Err(PyError::named(
                "AttributeError",
                format!("module 'threading' has no attribute {shown}"),
            ));
        }
    };
    if let Some(text) = name.as_str() {
        module
            .borrow_mut()
            .insert_attr(text.to_string(), value.clone());
    }
    Ok(value)
}
