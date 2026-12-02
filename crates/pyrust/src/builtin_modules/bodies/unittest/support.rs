//! Shared helpers, exception/context-manager utilities, and per-interpreter
//! `gil_local!` state for the native Rust `unittest` package.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_subclass_of, lookup_exc_class, object_class_singleton,
    primitive_class_by_name, value_class,
};
use crate::value::{InstanceAttrs, PyDict, PyInstance, PyKey, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    ClassRc, call, call_kw, getattr_opt, hasattr, method, repr_of, truthy, type_error, value_error,
};

// ---------------------------------------------------------------------------
// Public `__all__` matching CPython 3.12.3 `Lib/unittest/__init__.py`
// ---------------------------------------------------------------------------

pub(super) const ALL: &[&str] = &[
    "TestResult",
    "TestCase",
    "IsolatedAsyncioTestCase",
    "TestSuite",
    "TextTestRunner",
    "TestLoader",
    "FunctionTestCase",
    "main",
    "defaultTestLoader",
    "SkipTest",
    "skip",
    "skipIf",
    "skipUnless",
    "expectedFailure",
    "TextTestResult",
    "installHandler",
    "registerResult",
    "removeResult",
    "removeHandler",
    "addModuleCleanup",
    "doModuleCleanups",
    "enterModuleContext",
    "getTestCaseNames",
    "makeSuite",
    "findTestCases",
];

// ---------------------------------------------------------------------------
// Per-interpreter state (`gil_local!`)
// ---------------------------------------------------------------------------

pub(super) struct CleanupEntry {
    pub(super) func: Value,
    pub(super) args: Vec<Value>,
    pub(super) kwargs: Vec<(String, Value)>,
}

pub(super) struct State {
    // Public & internal classes
    pub(super) test_result_cls: ClassRc,
    pub(super) text_test_result_cls: ClassRc,
    pub(super) text_test_runner_cls: ClassRc,
    pub(super) test_case_cls: ClassRc,
    pub(super) function_test_case_cls: ClassRc,
    pub(super) isolated_asyncio_test_case_cls: ClassRc,
    pub(super) test_suite_cls: ClassRc,
    pub(super) test_loader_cls: ClassRc,
    pub(super) skip_test_cls: ClassRc,
    pub(super) should_stop_cls: ClassRc,
    pub(super) unexpected_success_cls: ClassRc,
    pub(super) outcome_cls: ClassRc,
    pub(super) test_part_executor_cls: ClassRc,
    pub(super) assert_raises_cls: ClassRc,
    pub(super) assert_warns_cls: ClassRc,
    pub(super) assert_logs_cls: ClassRc,
    pub(super) capturing_handler_cls: ClassRc,
    pub(super) ordered_chain_map_cls: ClassRc,
    pub(super) subtest_context_cls: ClassRc,
    pub(super) subtest_cls: ClassRc,
    pub(super) error_holder_cls: ClassRc,
    pub(super) debug_result_cls: ClassRc,
    pub(super) failed_test_cls: ClassRc,
    pub(super) failed_test_method_cls: ClassRc,
    pub(super) writeln_decorator_cls: ClassRc,
    pub(super) skip_decorator_cls: ClassRc,
    pub(super) skip_wrapper_cls: ClassRc,
    pub(super) failfast_wrapper_cls: ClassRc,
    pub(super) remove_handler_wrapper_cls: ClassRc,
    pub(super) interrupt_handler_cls: ClassRc,
    pub(super) bound_wrapper_cls: ClassRc,
    // Namedtuple & compiled regex & singletons
    pub(super) mismatch_cls: Value,
    pub(super) logging_watcher_cls: Value,
    pub(super) subtest_msg_sentinel: Value,
    pub(super) valid_module_name: Value,
    pub(super) default_test_loader: Value,
    // Mutable per-interpreter runtime state
    pub(super) module_cleanups: Vec<CleanupEntry>,
    pub(super) registered_results: Value,
    pub(super) interrupt_handler: Option<Value>,
    pub(super) capturing_handler_wired: bool,
    // Submodule handles
    pub(super) sub_util: Value,
    pub(super) sub_signals: Value,
    pub(super) sub_result: Value,
    pub(super) sub_log: Value,
    pub(super) sub_case: Value,
    pub(super) sub_suite: Value,
    pub(super) sub_loader: Value,
    pub(super) sub_runner: Value,
    pub(super) sub_main: Value,
    pub(super) sub_async_case: Value,
}

pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) fn install_state(state: State) {
    STATE.with(|slot| *slot.borrow_mut() = Some(state));
}

pub(super) fn with_state<R>(f: impl FnOnce(&State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(f)
            .ok_or_else(|| PyError::runtime("unittest: module state is not initialised".into()))
    })
}

pub(super) fn with_state_mut<R>(f: impl FnOnce(&mut State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(f)
            .ok_or_else(|| PyError::runtime("unittest: module state is not initialised".into()))
    })
}

// ---------------------------------------------------------------------------
// Class & instance helpers
// ---------------------------------------------------------------------------

pub(super) fn class_of(val: Option<Value>, name: &str) -> Result<ClassRc> {
    match val.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(cls)) => Ok(Rc::clone(cls)),
        _ => Err(PyError::runtime(format!("unittest: {name} is not a class"))),
    }
}

pub(super) fn set_class_doc(cls: &ClassRc, doc: &str) {
    let mut c = cls.borrow_mut();
    c.attrs.insert("__doc__".to_string(), Value::string(doc));
    c.bump_mutation_version();
}

pub(super) fn set_class_module(cls: &ClassRc, module_name: &str) {
    let mut c = cls.borrow_mut();
    c.attrs
        .insert("__module__".to_string(), Value::string(module_name));
    c.bump_mutation_version();
}

pub(super) fn set_class_attr(cls: &ClassRc, name: &str, value: Value) {
    let mut c = cls.borrow_mut();
    c.attrs.insert(name.to_string(), value);
    c.bump_mutation_version();
}

pub(super) fn set_class_base(cls: &ClassRc, base: &ClassRc) {
    {
        let mut c = cls.borrow_mut();
        c.base = Some(Rc::clone(base));
        c.extra_bases.clear();
        c.bump_mutation_version();
    }
    base.borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(cls));
}

pub(super) fn make_bare_instance(cls: &ClassRc) -> Value {
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs: InstanceAttrs::new(),
    })))
}

pub(super) fn primitive_type(name: &str) -> Result<Value> {
    if name == "object" {
        return Ok(Value::py_class(object_class_singleton()));
    }
    primitive_class_by_name(name)
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime(format!("unittest: missing builtin type '{name}'")))
}

pub(super) fn exc_type_by_name(name: &str) -> Result<Value> {
    lookup_exc_class(name)
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime(format!("unittest: missing exception class '{name}'")))
}

// ---------------------------------------------------------------------------
// Python call, attribute, operator, and protocol helpers
// ---------------------------------------------------------------------------

pub(super) fn call_expanded(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some(k.clone()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

pub(super) fn method_expanded(
    interp: &mut Interpreter,
    receiver: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(receiver, name)?;
    call_expanded(interp, callee, pos, kw)
}

pub(super) fn method_kw(
    interp: &mut Interpreter,
    receiver: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(receiver, name)?;
    call_kw(interp, callee, pos, kw)
}

pub(super) fn setattr_val(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    val: Value,
) -> Result<()> {
    interp.assign_attr(obj.clone(), name, val)
}

pub(super) fn getattr_or(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    default: Value,
) -> Result<Value> {
    Ok(getattr_opt(interp, obj, name)?.unwrap_or(default))
}

pub(super) fn getattr_bool(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    default: bool,
) -> Result<bool> {
    match getattr_opt(interp, obj, name)? {
        Some(v) => truthy(interp, &v),
        None => Ok(default),
    }
}

pub(super) fn str_of(interp: &mut Interpreter, val: &Value) -> Result<String> {
    interp.render_value_as_str(val)
}

pub(super) fn type_of(val: &Value) -> Value {
    value_class(val)
}

pub(super) fn is_type_obj(val: &Value) -> bool {
    matches!(val.kind(), ValueKind::PyClass(_))
}

pub(super) fn isinstance(interp: &mut Interpreter, obj: &Value, cls: &Value) -> Result<bool> {
    let r = call(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), cls.clone()],
    )?;
    truthy(interp, &r)
}

pub(super) fn issubclass(interp: &mut Interpreter, cls: &Value, base: &Value) -> Result<bool> {
    let r = call(
        interp,
        Value::builtin_function("issubclass"),
        &[cls.clone(), base.clone()],
    )?;
    truthy(interp, &r)
}

pub(super) fn is_callable(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    let r = call(
        interp,
        Value::builtin_function("callable"),
        std::slice::from_ref(obj),
    )?;
    truthy(interp, &r)
}

pub(super) fn py_eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let v = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &v)
}

pub(super) fn py_ne(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let v = interp.eval_binary(a.clone(), BinaryOp::Ne, b.clone())?;
    truthy(interp, &v)
}

pub(super) fn py_lt(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let v = interp.eval_binary(a.clone(), BinaryOp::Lt, b.clone())?;
    truthy(interp, &v)
}

pub(super) fn py_le(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let v = interp.eval_binary(a.clone(), BinaryOp::Le, b.clone())?;
    truthy(interp, &v)
}

pub(super) fn py_gt(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let v = interp.eval_binary(a.clone(), BinaryOp::Gt, b.clone())?;
    truthy(interp, &v)
}

pub(super) fn py_ge(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let v = interp.eval_binary(a.clone(), BinaryOp::Ge, b.clone())?;
    truthy(interp, &v)
}

pub(super) fn py_contains(
    interp: &mut Interpreter,
    member: &Value,
    container: &Value,
) -> Result<bool> {
    let v = interp.eval_binary(member.clone(), BinaryOp::In, container.clone())?;
    truthy(interp, &v)
}

pub(super) fn py_len(interp: &mut Interpreter, obj: &Value) -> Result<usize> {
    let v = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(obj),
    )?;
    match v.kind() {
        ValueKind::Int(n) if n >= 0 => Ok(n as usize),
        _ => Err(value_error("len() returned invalid length")),
    }
}

pub(super) fn py_hash(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    call(
        interp,
        Value::builtin_function("hash"),
        std::slice::from_ref(obj),
    )
}

pub(super) fn py_id(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    call(
        interp,
        Value::builtin_function("id"),
        std::slice::from_ref(obj),
    )
}

pub(super) fn super_of(interp: &mut Interpreter, cls: &ClassRc, obj: &Value) -> Result<Value> {
    call(
        interp,
        Value::builtin_function("super"),
        &[Value::py_class(Rc::clone(cls)), obj.clone()],
    )
}

pub(super) fn dict_from_kw(kw: &[(String, Value)]) -> Result<Value> {
    let d = Value::dict(PyDict::default());
    for (k, v) in kw {
        d.dict_insert(PyKey::str_from(k), v.clone())?;
    }
    Ok(d)
}

/// Copy `functools.WRAPPER_ASSIGNMENTS` + `__wrapped__` + `__dict__` onto a
/// wrapper instance (like `@functools.wraps`).
pub(super) fn update_wrapper_attrs(
    interp: &mut Interpreter,
    wrapper: &Value,
    wrapped: &Value,
) -> Result<()> {
    for attr in [
        "__module__",
        "__name__",
        "__qualname__",
        "__doc__",
        "__annotations__",
        "__type_params__",
    ] {
        if let Some(val) = getattr_opt(interp, wrapped, attr)? {
            let _ = setattr_val(interp, wrapper, attr, val);
        }
    }
    if let Some(wrapped_dict) = getattr_opt(interp, wrapped, "__dict__")?
        && let Some(wrapper_dict) = getattr_opt(interp, wrapper, "__dict__")?
    {
        let _ = method(interp, &wrapper_dict, "update", &[wrapped_dict]);
    }
    let _ = setattr_val(interp, wrapper, "__wrapped__", wrapped.clone());
    Ok(())
}

/// Bind a descriptor wrapper to an instance when accessed on an instance
/// (`wrapper.__get__(obj, objtype)`), returning a bound callable that forwards
/// calls (`func(obj, *args, **kwargs)`) and attribute lookups to `self_val`.
pub(super) fn descriptor_get_method(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: &Value,
) -> Result<Value> {
    if obj.is_none() {
        return Ok(self_val.clone());
    }
    let bw_cls = with_state(|s| Rc::clone(&s.bound_wrapper_cls))?;
    let inst = make_bare_instance(&bw_cls);
    setattr_val(interp, &inst, "__func__", self_val.clone())?;
    setattr_val(interp, &inst, "__self__", obj.clone())?;
    if let Some(doc) = getattr_opt(interp, self_val, "__doc__")? {
        setattr_val(interp, &inst, "__doc__", doc)?;
    }
    if let Some(wrapped) = getattr_opt(interp, self_val, "__wrapped__")? {
        setattr_val(interp, &inst, "__wrapped__", wrapped)?;
    }
    Ok(inst)
}

pub(super) fn bound_wrapper_call(
    interp: &mut Interpreter,
    self_val: &Value,
    args: &[Value],
    kwargs: &indexmap::IndexMap<String, Value>,
) -> Result<Value> {
    let func = interp.get_attr(self_val, "__func__")?;
    let receiver = interp.get_attr(self_val, "__self__")?;
    let mut pos = Vec::with_capacity(args.len() + 1);
    pos.push(receiver);
    pos.extend_from_slice(args);
    let kw: Vec<(String, Value)> = kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    call_expanded(interp, func, &pos, &kw)
}

pub(super) fn bound_wrapper_getattr(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
) -> Result<Value> {
    let func = interp.get_attr(self_val, "__func__")?;
    let name_s = str_of(interp, &name)?;
    interp.get_attr(&func, &name_s)
}

/// Call `warnings.warn(message, category, stacklevel=stacklevel)`.
pub(super) fn warn_msg(
    interp: &mut Interpreter,
    message: &str,
    category_name: &str,
    stacklevel: i64,
) -> Result<()> {
    let warnings_mod = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let cat = exc_type_by_name(category_name)?;
    let _ = call_kw(
        interp,
        warn_fn,
        &[Value::string(message), cat],
        &[("stacklevel", Value::int(stacklevel))],
    )?;
    Ok(())
}

/// Raise `exc_cls(*args)`.
pub(super) fn raise_exc_cls(
    interp: &mut Interpreter,
    exc_cls: &Value,
    args: &[Value],
) -> Result<PyError> {
    let exc = call(interp, exc_cls.clone(), args)?;
    Ok(PyError::raised(exc))
}

/// Raise `exc_cls(*args) from None`.
pub(super) fn raise_exc_cls_from_none(
    interp: &mut Interpreter,
    exc_cls: &Value,
    args: &[Value],
) -> Result<PyError> {
    let exc = call(interp, exc_cls.clone(), args)?;
    let _ = setattr_val(interp, &exc, "__cause__", Value::none());
    let _ = setattr_val(interp, &exc, "__suppress_context__", Value::bool_(true));
    Ok(PyError::raised(exc))
}

/// Raise `SkipTest(reason)`.
pub(super) fn raise_skip_test(interp: &mut Interpreter, reason: &str) -> Result<PyError> {
    let cls = with_state(|s| Value::py_class(Rc::clone(&s.skip_test_cls)))?;
    raise_exc_cls(interp, &cls, &[Value::string(reason)])
}

/// Raise `_ShouldStop()`.
pub(super) fn raise_should_stop(interp: &mut Interpreter) -> Result<PyError> {
    let cls = with_state(|s| Value::py_class(Rc::clone(&s.should_stop_cls)))?;
    raise_exc_cls(interp, &cls, &[])
}

/// Raise `self.failureException(msg)` (handling custom `failureException` overrides).
pub(super) fn raise_failure(
    interp: &mut Interpreter,
    test_case: &Value,
    msg: Value,
) -> Result<PyError> {
    let fail_exc_cls = interp.get_attr(test_case, "failureException")?;
    if msg.is_none() {
        raise_exc_cls(interp, &fail_exc_cls, &[Value::none()])
    } else {
        raise_exc_cls(interp, &fail_exc_cls, &[msg])
    }
}

// ---------------------------------------------------------------------------
// Exception catching & context manager (`with`) helpers
// ---------------------------------------------------------------------------

pub(super) struct CaughtExc {
    pub(super) error: PyError,
    pub(super) exc: Value,
    saved_frames: Option<Vec<pyrust_core::FrameInfo>>,
}

/// Execute `body` like a Python `try:` block. On exception, materializes the
/// exception value and records its caught traceback frames so `exc.__traceback__`
/// and `sys.exc_info()` work identically to CPython.
pub(super) fn try_catch<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, CaughtExc>> {
    let saved_frames = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match body(interp) {
        Ok(val) => return Ok(Ok(val)),
        Err(err) => err,
    };
    let Ok(exc) = interp.materialize_pyerror(error.clone()) else {
        return Err(error);
    };
    let catch_lineno = pyrust_core::get_current_vm_line();
    interp.record_caught_exception_traceback(&exc, catch_lineno as u32, false);
    Ok(Err(CaughtExc {
        error,
        exc,
        saved_frames,
    }))
}

impl CaughtExc {
    pub(super) fn exc_type(&self) -> Value {
        match self.exc.kind() {
            ValueKind::PyInstance(instance) => Value::py_class(Rc::clone(&instance.borrow().class)),
            _ => Value::none(),
        }
    }

    pub(super) fn traceback(&self, interp: &mut Interpreter) -> Value {
        interp.exception_traceback_value(&self.exc)
    }

    pub(super) fn exc_info(&self, interp: &mut Interpreter) -> Value {
        let et = self.exc_type();
        let tb = self.traceback(interp);
        Value::tuple(vec![et, self.exc.clone(), tb])
    }

    pub(super) fn is_builtin(&self, name: &str) -> bool {
        let Some(class) = lookup_exc_class(name) else {
            return false;
        };
        match self.exc.kind() {
            ValueKind::PyInstance(instance) => {
                let exc_class = Rc::clone(&instance.borrow().class);
                class_is_subclass_of(&exc_class, &class)
            }
            _ => false,
        }
    }

    pub(super) fn is_class(&self, cls: &ClassRc) -> bool {
        match self.exc.kind() {
            ValueKind::PyInstance(instance) => {
                let exc_class = Rc::clone(&instance.borrow().class);
                class_is_subclass_of(&exc_class, cls)
            }
            _ => false,
        }
    }

    pub(super) fn is_exception(&self) -> bool {
        self.is_builtin("Exception")
    }

    /// Run `handler` inside an active `except` scope (`sys.exc_info()` is set).
    pub(super) fn handle<T>(
        self,
        interp: &mut Interpreter,
        handler: impl FnOnce(&mut Interpreter, &Value, Value) -> Result<T>,
    ) -> Result<T> {
        let info = self.exc_info(interp);
        let previous = interp.active_exception.replace(self.exc.clone());
        let mark = interp.enter_native_handler(&self.exc);
        let outcome = handler(interp, &self.exc, info);
        interp.leave_native_handler(mark);
        interp.active_exception = previous;
        self.leave();
        outcome
    }

    pub(super) fn leave(self) {
        pyrust_core::reset_captured_error_frames();
        for frame in self.saved_frames.into_iter().flatten().rev() {
            pyrust_core::record_traceback_frame(frame);
        }
    }

    pub(super) fn reraise(self) -> PyError {
        self.error
    }
}

/// Execute `body` inside `with mgr: body`.
/// Returns `Ok(Some(val))` if body completed normally, `Ok(None)` if an
/// exception was suppressed by `mgr.__exit__`.
pub(super) fn with_cm<T>(
    interp: &mut Interpreter,
    mgr: &Value,
    body: impl FnOnce(&mut Interpreter, Value) -> Result<T>,
) -> Result<Option<T>> {
    let enter = interp.get_attr(mgr, "__enter__")?;
    let exit = interp.get_attr(mgr, "__exit__")?;
    let entered = call(interp, enter, &[])?;
    match try_catch(interp, |interp| body(interp, entered))? {
        Ok(val) => {
            call(interp, exit, &[Value::none(), Value::none(), Value::none()])?;
            Ok(Some(val))
        }
        Err(caught) => {
            let exc_type = caught.exc_type();
            let tb = caught.traceback(interp);
            let exc = caught.exc.clone();
            let suppressed = {
                let previous = interp.active_exception.replace(exc.clone());
                let mark = interp.enter_native_handler(&exc);
                let result = call(interp, exit, &[exc_type, exc, tb]);
                interp.leave_native_handler(mark);
                interp.active_exception = previous;
                result
            };
            match suppressed {
                Ok(flag) if truthy(interp, &flag)? => {
                    caught.leave();
                    Ok(None)
                }
                Ok(_) => Err(caught.reraise()),
                Err(err) => {
                    caught.leave();
                    Err(err)
                }
            }
        }
    }
}
