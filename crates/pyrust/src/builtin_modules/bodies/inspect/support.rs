//! Interpreter plumbing of the native `inspect` port: the per-interpreter
//! module state, the module globals the source reads at call time, and
//! generic Python operations (calls, `isinstance`, identity, containment,
//! `raise ... from ...`) with native fast paths for exact builtins.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, builtin_data_backing, instantiate_exception};
use crate::value::{PyClass, PyDict, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, hasattr, repr_of, truthy, try_except, type_error,
};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

pub(super) fn os_error(msg: impl Into<String>) -> PyError {
    PyError::named("OSError", msg.into())
}

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// What the native functions of the most recently imported `inspect`
/// module share: the module namespace (the source's globals) and the
/// objects the source's `def`s captured as default values or compare by
/// identity.
pub(super) struct Generation {
    /// The module namespace.
    pub(super) module: Rc<RefCell<PyModule>>,
    /// `_empty` (`Parameter.empty`, `Signature.empty`).
    pub(super) empty: Value,
    /// `_void`, the `replace()` defaults.
    pub(super) void: Value,
    /// `_sentinel`, the `getattr_static()` default.
    pub(super) sentinel: Value,
    /// `_is_coroutine_marker`.
    pub(super) marker: Value,
    /// The five `_ParameterKind` members, in value order.
    pub(super) kinds: [Value; 5],
    /// `EndOfBlock`.
    pub(super) end_of_block: ClassRc,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `Parameter`, `Signature`, `linecache`, `sys`, `types`, ... through its
//     module namespace at call time, its `def`s captured `_empty`, `_void`
//     and `_sentinel` as default values, and it compares `param.kind` with
//     the `_ParameterKind` members by identity.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds the module and its marker objects, no user data.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<Generation>>> = const { RefCell::new(None) };
}

pub(super) fn install_state(generation: Generation) {
    STATE.with(|slot| *slot.borrow_mut() = Some(Rc::new(generation)));
}

pub(super) fn generation() -> Result<Rc<Generation>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("inspect: module is not initialised".into()))
}

/// A global of the `inspect` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let generation = generation()?;
    let value = generation.module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `global.attr` for a module global such as `sys` or `types`.
pub(super) fn global_attr(
    interp: &mut Interpreter,
    global_name: &str,
    attr: &str,
) -> Result<Value> {
    let module = global(global_name)?;
    interp.get_attr(&module, attr)
}

/// `types.<name>`.
pub(super) fn types_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    global_attr(interp, "types", name)
}

pub(super) fn empty() -> Result<Value> {
    Ok(generation()?.empty.clone())
}

pub(super) fn void() -> Result<Value> {
    Ok(generation()?.void.clone())
}

pub(super) fn sentinel() -> Result<Value> {
    Ok(generation()?.sentinel.clone())
}

/// `raise EndOfBlock`.
pub(super) fn end_of_block() -> PyError {
    match generation() {
        Ok(generation) => PyError::raised(instantiate_exception(
            Rc::clone(&generation.end_of_block),
            Vec::new(),
        )),
        Err(err) => err,
    }
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

/// `builtins.<name>`, looked up at call time.
pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `builtins.<name>(*pos)`.
pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, pos: &[Value]) -> Result<Value> {
    let callee = builtin(interp, name)?;
    call(interp, callee, pos)
}

/// `target.name(*pos)`.
pub(super) fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call(interp, callee, pos)
}

/// `target.name(*pos, **kw)`.
pub(super) fn call_method_kw(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_kw(interp, callee, pos, kw)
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

/// `getattr(obj, name, default)`.
pub(super) fn getattr_or(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    default: Value,
) -> Result<Value> {
    Ok(getattr_opt(interp, obj, name)?.unwrap_or(default))
}

// ---------------------------------------------------------------------------
// Generic operations
// ---------------------------------------------------------------------------

/// `type(value)`.
pub(super) fn type_of(value: &Value) -> Value {
    crate::interpreter::value_class(value)
}

/// `type(value).__name__`.
pub(super) fn type_name(value: &Value) -> String {
    crate::interpreter::value_type_name_str(value).into_owned()
}

/// `a is b`.
pub(super) fn is(a: &Value, b: &Value) -> bool {
    a.is_identical_to(b)
}

/// `isinstance(value, cls)`.
pub(super) fn isinstance(interp: &mut Interpreter, value: &Value, cls: &Value) -> Result<bool> {
    let result = call_builtin(interp, "isinstance", &[value.clone(), cls.clone()])?;
    truthy(interp, &result)
}

/// `isinstance(value, <builtin name>)`.
pub(super) fn isinstance_builtin(
    interp: &mut Interpreter,
    value: &Value,
    name: &str,
) -> Result<bool> {
    let cls = builtin(interp, name)?;
    isinstance(interp, value, &cls)
}

/// `isinstance(value, types.<name>)`.
pub(super) fn isinstance_types(
    interp: &mut Interpreter,
    value: &Value,
    name: &str,
) -> Result<bool> {
    let cls = types_attr(interp, name)?;
    isinstance(interp, value, &cls)
}

/// `type(value) is types.<name>`.
pub(super) fn type_is_types(interp: &mut Interpreter, value: &Value, name: &str) -> Result<bool> {
    let cls = types_attr(interp, name)?;
    Ok(is(&type_of(value), &cls))
}

/// `issubclass(cls, base)`.
pub(super) fn issubclass(interp: &mut Interpreter, cls: &Value, base: &Value) -> Result<bool> {
    let result = call_builtin(interp, "issubclass", &[cls.clone(), base.clone()])?;
    truthy(interp, &result)
}

/// `callable(value)`.
pub(super) fn callable(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let result = call_builtin(interp, "callable", std::slice::from_ref(value))?;
    truthy(interp, &result)
}

/// `a == b` as a truth value, natively for exact `str` / `int` operands.
pub(super) fn eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x == y);
    }
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        return Ok(x == y);
    }
    if is(a, b) && matches!(a.kind(), ValueKind::None | ValueKind::Bool(_)) {
        return Ok(true);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `a == b`, the result object.
pub(super) fn eq_value(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())
}

/// `key in container`.
pub(super) fn contains(interp: &mut Interpreter, container: &Value, key: &Value) -> Result<bool> {
    let result = interp.eval_binary(key.clone(), BinaryOp::In, container.clone())?;
    truthy(interp, &result)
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
    if matches!(obj.kind(), ValueKind::Dict(_)) {
        return interp.dict_set_value(obj, key, value);
    }
    call_method(interp, obj, "__setitem__", &[key, value])?;
    Ok(())
}

/// `obj[lo:hi]` (either bound may be Python `None`).
pub(super) fn slice(interp: &mut Interpreter, obj: &Value, lo: Value, hi: Value) -> Result<Value> {
    let lo = (!lo.is_none()).then_some(lo);
    let hi = (!hi.is_none()).then_some(hi);
    let key = crate::interpreter::make_slice_value(lo, hi, None);
    getitem(interp, obj, key)
}

/// `len(obj)`.
pub(super) fn len(interp: &mut Interpreter, obj: &Value) -> Result<i64> {
    interp.object_len(obj)
}

/// `list(iterable)` as a vector.
pub(super) fn collect(interp: &mut Interpreter, iterable: &Value) -> Result<Vec<Value>> {
    if let Some(items) = iterable.as_tuple() {
        return Ok(items.to_vec());
    }
    if let ValueKind::List(items) = iterable.kind() {
        return Ok(items.clone());
    }
    interp.collect_iterable(iterable)
}

/// A new empty `dict`.
pub(super) fn new_dict() -> Value {
    Value::dict(PyDict::default())
}

/// `str(value)` as text.
pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    interp.render_value_as_str(value)
}

/// The text of a `str` (or `str` subclass instance).
pub(super) fn text_of(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    builtin_data_backing(value).and_then(|backing| backing.as_str().map(str::to_string))
}

/// An exact `int` (or `bool`, or `int` subclass instance) as an `i64`.
pub(super) fn small_int(value: &Value) -> Option<i64> {
    match value.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        _ => builtin_data_backing(value).and_then(|backing| match backing.kind() {
            ValueKind::Int(n) => Some(n),
            ValueKind::Bool(b) => Some(i64::from(b)),
            _ => None,
        }),
    }
}

/// `int(value)` as an `i64` (`__index__` / `__int__` through the runtime).
pub(super) fn int_of(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    if let Some(n) = small_int(value) {
        return Ok(n);
    }
    let result = call_builtin(interp, "int", std::slice::from_ref(value))?;
    small_int(&result).ok_or_else(|| PyError::named("OverflowError", "int too large".to_string()))
}

/// `sep.join(items)` for exact strings.
pub(super) fn str_list(items: &[&str]) -> Value {
    Value::list(items.iter().map(|s| Value::string(*s)).collect())
}

// ---------------------------------------------------------------------------
// Exceptions
// ---------------------------------------------------------------------------

/// `raise error from cause`.
pub(super) fn raise_from(interp: &mut Interpreter, error: PyError, cause: PyError) -> PyError {
    let Ok(cause) = interp.materialize_pyerror(cause) else {
        return error;
    };
    let Ok(exception) = interp.materialize_pyerror(error) else {
        return PyError::runtime("inspect: could not build exception".into());
    };
    let _ = interp.assign_attr(exception.clone(), "__context__", cause.clone());
    let _ = interp.assign_attr(exception.clone(), "__cause__", cause);
    let _ = interp.assign_attr(
        exception.clone(),
        "__suppress_context__",
        Value::bool_(true),
    );
    PyError::raised(exception)
}

/// `raise error from None` inside the `except` clause that caught `context`.
pub(super) fn raise_from_none(
    interp: &mut Interpreter,
    error: PyError,
    context: Option<PyError>,
) -> PyError {
    let context = match context {
        Some(context) => interp.materialize_pyerror(context).ok(),
        None => None,
    };
    let Ok(exception) = interp.materialize_pyerror(error) else {
        return PyError::runtime("inspect: could not build exception".into());
    };
    if let Some(context) = context {
        let _ = interp.assign_attr(exception.clone(), "__context__", context);
    }
    let _ = interp.assign_attr(exception.clone(), "__cause__", Value::none());
    let _ = interp.assign_attr(
        exception.clone(),
        "__suppress_context__",
        Value::bool_(true),
    );
    PyError::raised(exception)
}

/// `raise error` inside the `except` clause that caught `context`.
pub(super) fn raise_in_except(
    interp: &mut Interpreter,
    error: PyError,
    context: PyError,
) -> PyError {
    let Ok(context) = interp.materialize_pyerror(context) else {
        return error;
    };
    let Ok(exception) = interp.materialize_pyerror(error) else {
        return PyError::runtime("inspect: could not build exception".into());
    };
    let _ = interp.assign_attr(exception.clone(), "__context__", context);
    PyError::raised(exception)
}
