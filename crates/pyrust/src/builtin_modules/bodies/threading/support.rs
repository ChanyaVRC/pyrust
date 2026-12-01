//! Interpreter plumbing of the native `threading` port: the per-interpreter
//! state (`gil_local!`), the module globals read at call time, call and
//! attribute helpers, the `with` statement, `except` clauses and CPython's
//! error constructors.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, NativeLock, value_type_name_str};
use crate::value::{PyClass, PyInstance, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, index_of, int_i64, method, repr_of, ssize_of, str_text, truthy,
    type_error, value_error,
};

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// The `threading.local` per-thread dictionaries of one `local` object,
/// keyed by `get_ident()`.  Shared (weakly) with [`State::locals`] so a
/// finishing thread can drop its dictionaries from every live `local`.
pub(super) type LocalDicts = RefCell<HashMap<i64, Value>>;

/// The native classes the functions instantiate directly; the hidden ones
/// are kept out of the module namespace.
pub(super) struct Classes {
    /// `_thread.lock` (`type(threading.Lock())`).
    pub(super) lock: Rc<RefCell<PyClass>>,
    /// `_thread.RLock` (`threading._CRLock`).
    pub(super) rlock: Rc<RefCell<PyClass>>,
    /// `_thread._local` (`threading.local`).
    pub(super) local: Rc<RefCell<PyClass>>,
    /// `_make_invoke_excepthook()`'s closure.
    pub(super) invoke_excepthook: Rc<RefCell<PyClass>>,
    /// The callable a `Thread.start()` hands to the new OS thread.
    pub(super) thread_bootstrap: Rc<RefCell<PyClass>>,
    /// The callable a raw `_start_new_thread()` hands to the new OS thread.
    pub(super) raw_bootstrap: Rc<RefCell<PyClass>>,
    /// `Barrier._wait`'s `lambda: self._state != 0`.
    pub(super) barrier_predicate: Rc<RefCell<PyClass>>,
}

/// Everything the native `threading` functions share within one
/// interpreter (one GIL): the source's module namespace plus the registries
/// CPython keeps in module globals and in the C `_thread` module.
pub(super) struct State {
    /// The module namespace: the source's globals.
    pub(super) module: Rc<RefCell<PyModule>>,
    /// `_active`: `get_ident()` -> `Thread` (the dict bound as the global).
    pub(super) active: Value,
    /// `_limbo`: `Thread` -> `Thread` for started-but-not-running threads.
    pub(super) limbo: Value,
    /// `_trace_hook` / `_profile_hook` of `settrace()` / `setprofile()`.
    pub(super) trace_hook: Value,
    pub(super) profile_hook: Value,
    /// The next value of `_counter()` (`itertools.count(1).__next__`).
    pub(super) counter: i64,
    /// `_thread.stack_size()`, in bytes (0: the platform default).
    pub(super) stack_size: usize,
    /// `_thread._set_sentinel()` locks still held by each running thread,
    /// released when that thread's Python state goes away.
    pub(super) sentinels: HashMap<i64, Vec<Arc<NativeLock>>>,
    /// Every live `local` object's per-thread dictionaries.
    pub(super) locals: Vec<Weak<LocalDicts>>,
    /// Threads created before `_dangling` was first read (it is bound
    /// lazily, see `module_getattr`).
    pub(super) dangling: Vec<Weak<RefCell<PyInstance>>>,
    pub(super) classes: Classes,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own, and the registries
//     (`_active`, `_limbo`, the trace / profile hooks, the name counter, the
//     thread state sentinels and `local` dictionaries) must be shared by
//     every Python thread of one interpreter.  A `thread_local!` would give
//     each OS thread its own copy; `gil_local!` is shared by all threads
//     running under the same GIL and isolated across interpreters.
// (b) A re-import replaces the slot: the newest module generation's globals
//     and registries are the ones used.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) fn install_state(state: State) {
    // Drop a previous generation after the borrow ends: its objects may run
    // finalizers that call back into this module.
    let previous = STATE.with(|slot| slot.borrow_mut().replace(state));
    drop(previous);
}

/// Run `f` on the state.  `f` must not call back into Python, nor drop the
/// last reference to a Python object (return replaced values instead).
pub(super) fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Result<R> {
    STATE.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.as_mut() {
            Some(state) => Ok(f(state)),
            None => Err(PyError::runtime(
                "threading: module is not initialised".into(),
            )),
        }
    })
}

/// The module namespace.
pub(super) fn module() -> Result<Rc<RefCell<PyModule>>> {
    with_state(|s| Rc::clone(&s.module))
}

/// A global of the `threading` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let module = module()?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `global name; name = value`.
pub(super) fn set_global(name: &str, value: Value) -> Result<()> {
    let module = module()?;
    module.borrow_mut().insert_attr(name.to_string(), value);
    Ok(())
}

/// One of the module's native classes.
pub(super) fn class(
    pick: impl FnOnce(&Classes) -> &Rc<RefCell<PyClass>>,
) -> Result<Rc<RefCell<PyClass>>> {
    with_state(|s| Rc::clone(pick(&s.classes)))
}

/// A new instance of `class` carrying native state `T` (no `__init__`).
pub(super) fn native_instance<T: 'static>(class: Rc<RefCell<PyClass>>, state: T) -> Result<Value> {
    let instance = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs: pyrust_core::InstanceAttrs::new(),
    })));
    crate::builtin_modules::macros::native_state::set_native_state(&instance, state)?;
    Ok(instance)
}

// ---------------------------------------------------------------------------
// Calls and attributes
// ---------------------------------------------------------------------------

/// `target.name`.
pub(super) fn attr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<Value> {
    interp.get_attr(target, name)
}

/// `target.name = value`.
pub(super) fn set_attr(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(target.clone(), name, value)
}

/// `del target.name`.
pub(super) fn del_attr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<()> {
    interp.delete_attr(target.clone(), name)
}

/// `bool(target.name)`.
pub(super) fn attr_truthy(interp: &mut Interpreter, target: &Value, name: &str) -> Result<bool> {
    let value = interp.get_attr(target, name)?;
    truthy(interp, &value)
}

/// `callee(*pos, **kw)` with owned keyword names.
pub(super) fn call_owned(
    interp: &mut Interpreter,
    callee: Value,
    pos: Vec<Value>,
    kw: Vec<(String, Value)>,
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    expanded.extend(kw.into_iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name),
        value,
    }));
    interp.call_function_expanded(callee, &expanded)
}

/// `callee(*args, **kwargs)` for Python-level `args` / `kwargs` objects.
pub(super) fn call_star(
    interp: &mut Interpreter,
    callee: Value,
    args: &Value,
    kwargs: &Value,
) -> Result<Value> {
    let pos = interp.collect_iterable(args)?;
    let kw = mapping_items(interp, kwargs)?;
    call_owned(interp, callee, pos, kw)
}

/// The `(key, value)` pairs of a `**mapping` argument.
pub(super) fn mapping_items(
    interp: &mut Interpreter,
    mapping: &Value,
) -> Result<Vec<(String, Value)>> {
    if mapping.is_none() {
        return Ok(Vec::new());
    }
    let keys = if let Some(dict) = mapping.as_dict() {
        dict.keys()
            .map(crate::interpreter::key_ref_to_value)
            .collect::<Vec<Value>>()
    } else {
        let keys = method(interp, mapping, "keys", &[])?;
        interp.collect_iterable(&keys)?
    };
    let mut items = Vec::with_capacity(keys.len());
    for key in keys {
        let Some(name) = str_text(&key) else {
            return Err(type_error("keywords must be strings"));
        };
        let value = getitem(interp, mapping, key)?;
        items.push((name, value));
    }
    Ok(items)
}

/// `builtins.<name>`.
pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `obj[key]`.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key)
}

/// `obj[key] = value`.
pub(super) fn setitem(
    interp: &mut Interpreter,
    obj: &Value,
    key: Value,
    value: Value,
) -> Result<()> {
    crate::builtin_modules::operator::setitem_value(interp, obj.clone(), key, value)
}

/// `del obj[key]`.
pub(super) fn delitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<()> {
    crate::builtin_modules::operator::delitem_value(interp, obj.clone(), key)
}

/// `len(obj)`.
pub(super) fn py_len(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    if let Some(dict) = obj.as_dict() {
        return Ok(Value::int(dict.len() as i64));
    }
    let len = builtin(interp, "len")?;
    call(interp, len, std::slice::from_ref(obj))
}

/// `a <op> b`.
pub(super) fn binary(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<Value> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        let fast = match op {
            BinaryOp::Add => x.checked_add(y).map(Value::int),
            BinaryOp::Sub => x.checked_sub(y).map(Value::int),
            BinaryOp::Eq => Some(Value::bool_(x == y)),
            BinaryOp::Ne => Some(Value::bool_(x != y)),
            BinaryOp::Lt => Some(Value::bool_(x < y)),
            BinaryOp::Le => Some(Value::bool_(x <= y)),
            BinaryOp::Gt => Some(Value::bool_(x > y)),
            BinaryOp::Ge => Some(Value::bool_(x >= y)),
            _ => None,
        };
        if let Some(value) = fast {
            return Ok(value);
        }
    }
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `bool(a <op> b)`.
pub(super) fn compare(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<bool> {
    let result = binary(interp, a, op, b)?;
    truthy(interp, &result)
}

/// `a is b`.
pub(super) fn is(a: &Value, b: &Value) -> bool {
    a.is_identical_to(b)
}

/// `type(value).__name__`.
pub(super) fn type_name(value: &Value) -> String {
    value_type_name_str(value).into_owned()
}

/// `fmt % (items...)`.
pub(super) fn percent(interp: &mut Interpreter, fmt: &str, items: Vec<Value>) -> Result<String> {
    let text = interp.eval_binary(Value::string(fmt), BinaryOp::Mod, Value::tuple(items))?;
    Ok(str_text(&text).unwrap_or_default())
}

/// `format(value)` (an f-string `{value}` field), as text.
pub(super) fn format_text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    match value.kind() {
        ValueKind::Str(s) => return Ok(s.to_string()),
        ValueKind::Int(n) => return Ok(n.to_string()),
        ValueKind::None => return Ok("None".to_string()),
        ValueKind::Bool(b) => return Ok(if b { "True" } else { "False" }.to_string()),
        _ => {}
    }
    let format = builtin(interp, "format")?;
    let formatted = call(interp, format, std::slice::from_ref(value))?;
    Ok(str_text(&formatted).unwrap_or_default())
}

/// `hex(id(value))` / `f"{id(value):#x}"`.
pub(super) fn address(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let id = builtin(interp, "id")?;
    let id = call(interp, id, std::slice::from_ref(value))?;
    Ok(match int_i64(&id) {
        Some(n) => format!("{n:#x}"),
        None => repr_of(interp, &id)?,
    })
}

/// `f"{cls.__module__}.{cls.__qualname__}"` of `type(value)`.
pub(super) fn class_path(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let cls = interp.get_attr(value, "__class__")?;
    let module = interp.get_attr(&cls, "__module__")?;
    let qualname = interp.get_attr(&cls, "__qualname__")?;
    let module = format_text(interp, &module)?;
    let qualname = format_text(interp, &qualname)?;
    Ok(format!("{module}.{qualname}"))
}

/// `raise <global exception class>` without arguments.
pub(super) fn raise_global(interp: &mut Interpreter, name: &str) -> PyError {
    match global(name).and_then(|cls| call(interp, cls, &[])) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

/// `_time()` (the `time.monotonic` global).
pub(super) fn now(interp: &mut Interpreter) -> Result<Value> {
    let clock = global("_time")?;
    call(interp, clock, &[])
}

/// `warnings.warn(message, DeprecationWarning, stacklevel=2)`.
pub(super) fn deprecated(interp: &mut Interpreter, message: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = builtin(interp, "DeprecationWarning")?;
    call_kw(
        interp,
        warn,
        &[Value::string(message), category],
        &[("stacklevel", Value::int(2))],
    )?;
    Ok(())
}

/// `_sys` (the `sys` global, or a fresh import when it was deleted).
pub(super) fn sys_module(interp: &mut Interpreter) -> Result<Value> {
    match global("_sys") {
        Ok(value) if matches!(value.kind(), ValueKind::PyModule(_)) => Ok(value),
        _ => interp.load_module("sys"),
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub(super) fn runtime_error(msg: impl Into<String>) -> PyError {
    PyError::named("RuntimeError", msg.into())
}

/// `assert False, msg` (`None`: a bare `assert`).
pub(super) fn assertion_error(msg: Option<&str>) -> PyError {
    match msg {
        Some(msg) => PyError::named("AssertionError", msg.to_string()),
        None => match crate::interpreter::lookup_exc_class("AssertionError") {
            Some(class) => {
                PyError::raised(crate::interpreter::instantiate_exception(class, Vec::new()))
            }
            None => PyError::named("AssertionError", String::new()),
        },
    }
}

/// `assert cond, msg`.
pub(super) fn check_assert(cond: bool, msg: Option<&str>) -> Result<()> {
    if cond {
        Ok(())
    } else {
        Err(assertion_error(msg))
    }
}

// ---------------------------------------------------------------------------
// `try` / `except` / `with`
// ---------------------------------------------------------------------------

/// An exception caught by [`try_catch`], not handled yet.
pub(crate) struct Caught {
    /// The original error, re-raised unchanged by [`Caught::reraise`].
    pub(crate) error: PyError,
    /// The exception object.
    pub(crate) exc: Value,
    saved_frames: Option<Vec<pyrust_core::FrameInfo>>,
}

/// Run `body` as the `try:` of an `except BaseException:` clause.
pub(crate) fn try_catch<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, Caught>> {
    let saved_frames = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match body(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    let Ok(exc) = interp.materialize_pyerror(error.clone()) else {
        return Err(error);
    };
    Ok(Err(Caught {
        error,
        exc,
        saved_frames,
    }))
}

impl Caught {
    /// Whether the exception is an instance of the builtin class `name`.
    pub(crate) fn is(&self, name: &str) -> bool {
        let Some(class) = crate::interpreter::lookup_exc_class(name) else {
            return false;
        };
        match self.exc.kind() {
            ValueKind::PyInstance(instance) => {
                let exc_class = Rc::clone(&instance.borrow().class);
                crate::interpreter::class_is_subclass_of(&exc_class, &class)
            }
            _ => false,
        }
    }

    /// `type(exc)`.
    pub(super) fn exc_type(&self) -> Value {
        match self.exc.kind() {
            ValueKind::PyInstance(instance) => Value::py_class(Rc::clone(&instance.borrow().class)),
            _ => Value::none(),
        }
    }

    /// `exc.__traceback__`.
    pub(super) fn traceback(&self, interp: &mut Interpreter) -> Value {
        interp
            .get_attr(&self.exc, "__traceback__")
            .unwrap_or_else(|_| Value::none())
    }

    /// Run `handler` as the body of the `except` clause: the caught
    /// exception is `sys.exc_info()` / `sys.exception()` and its
    /// `__traceback__` holds the frames it unwound through.  Leaving the
    /// clause drops the frames captured while it unwound.
    pub(crate) fn handle<T>(
        self,
        interp: &mut Interpreter,
        handler: impl FnOnce(&mut Interpreter, &Value) -> Result<T>,
    ) -> Result<T> {
        let catch_lineno = pyrust_core::get_current_vm_line();
        interp.record_caught_exception_traceback(&self.exc, catch_lineno as u32, false);
        let previous = interp.active_exception.replace(self.exc.clone());
        let mark = interp.enter_native_handler(&self.exc);
        let outcome = handler(interp, &self.exc);
        interp.leave_native_handler(mark);
        interp.active_exception = previous;
        self.leave();
        outcome
    }

    /// Run `handler` as the body of an `except:` clause that ends in a bare
    /// `raise`: the error to propagate is the handler's own when it raises,
    /// the caught one (traceback frames intact) otherwise.
    pub(crate) fn handle_then_reraise(
        self,
        interp: &mut Interpreter,
        handler: impl FnOnce(&mut Interpreter, &Value) -> Result<()>,
    ) -> PyError {
        let catch_lineno = pyrust_core::get_current_vm_line();
        interp.record_caught_exception_traceback(&self.exc, catch_lineno as u32, false);
        let previous = interp.active_exception.replace(self.exc.clone());
        let mark = interp.enter_native_handler(&self.exc);
        let outcome = handler(interp, &self.exc);
        interp.leave_native_handler(mark);
        interp.active_exception = previous;
        match outcome {
            Ok(()) => self.error,
            Err(err) => err,
        }
    }

    /// Leave the `except` clause without running anything.
    pub(crate) fn leave(self) {
        pyrust_core::reset_captured_error_frames();
        for frame in self.saved_frames.into_iter().flatten().rev() {
            pyrust_core::record_traceback_frame(frame);
        }
    }

    /// A bare `raise` of the caught exception.
    pub(crate) fn reraise(self) -> PyError {
        self.error
    }
}

/// `with mgr: body` — `Ok(None)` when `mgr.__exit__` suppressed an
/// exception the body raised (execution continues after the block).
pub(crate) fn with_cm<T>(
    interp: &mut Interpreter,
    mgr: &Value,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<Option<T>> {
    with_cm_as(interp, mgr, |interp, _entered| body(interp))
}

/// `with mgr as entered: body` — like [`with_cm`], the body receives what
/// `mgr.__enter__()` returned.
pub(crate) fn with_cm_as<T>(
    interp: &mut Interpreter,
    mgr: &Value,
    body: impl FnOnce(&mut Interpreter, Value) -> Result<T>,
) -> Result<Option<T>> {
    let exit = context_exit(interp, mgr)?;
    let enter = interp.get_attr(mgr, "__enter__")?;
    let entered = call(interp, enter, &[])?;
    match try_catch(interp, |interp| body(interp, entered))? {
        Ok(value) => {
            call(interp, exit, &[Value::none(), Value::none(), Value::none()])?;
            Ok(Some(value))
        }
        Err(caught) => {
            let exc_type = caught.exc_type();
            let tb = caught.traceback(interp);
            let exc = caught.exc.clone();
            let suppressed = {
                let previous = interp.active_exception.replace(exc.clone());
                let result = call(interp, exit, &[exc_type, exc, tb]);
                interp.active_exception = previous;
                result
            };
            match suppressed {
                Ok(flag) if truthy(interp, &flag)? => {
                    caught.leave();
                    Ok(None)
                }
                Ok(_) => Err(caught.reraise()),
                Err(err) => Err(err),
            }
        }
    }
}

/// `type(mgr).__exit__` bound to `mgr`, with the `with` statement's error.
fn context_exit(interp: &mut Interpreter, mgr: &Value) -> Result<Value> {
    match interp.get_attr(mgr, "__exit__") {
        Ok(exit) => Ok(exit),
        Err(_) => {
            let _ = pyrust_core::take_captured_error_frames();
            Err(type_error(format!(
                "'{}' object does not support the context manager protocol",
                type_name(mgr)
            )))
        }
    }
}
