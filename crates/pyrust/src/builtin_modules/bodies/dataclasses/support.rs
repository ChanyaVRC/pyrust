//! Interpreter plumbing of the native `dataclasses` port: the per-interpreter
//! module state (the sentinels and classes the source's functions close
//! over), and generic Python operations.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, class_is_subclass_of};
use crate::value::{PyClass, PyKey, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, hasattr, repr_of, truthy, try_except,
};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// The `_FIELD_BASE` markers of the field kinds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FieldKind {
    Field,
    ClassVar,
    InitVar,
}

/// What the native functions of the most recently imported `dataclasses`
/// module share: the module-level sentinels and classes the source's
/// functions read as globals.
pub(super) struct Generation {
    pub(super) module: Rc<RefCell<PyModule>>,
    pub(super) missing: Value,
    pub(super) has_default_factory: Value,
    pub(super) field_marker: Value,
    pub(super) classvar_marker: Value,
    pub(super) initvar_marker: Value,
    pub(super) empty_metadata: Value,
    pub(super) field_class: ClassRc,
    pub(super) initvar_class: ClassRc,
    pub(super) params_class: ClassRc,
    pub(super) frozen_error: ClassRc,
    pub(super) decorator_class: ClassRc,
    /// The class of the generated functions' `__signature__` factories.
    pub(super) signature_class: ClassRc,
}

impl Generation {
    /// The field kind `marker` denotes, if it is one of the markers.
    pub(super) fn kind_of(&self, marker: &Value) -> Option<FieldKind> {
        if marker.is_identical_to(&self.field_marker) {
            Some(FieldKind::Field)
        } else if marker.is_identical_to(&self.classvar_marker) {
            Some(FieldKind::ClassVar)
        } else if marker.is_identical_to(&self.initvar_marker) {
            Some(FieldKind::InitVar)
        } else {
            None
        }
    }

    pub(super) fn is_missing(&self, value: &Value) -> bool {
        value.is_identical_to(&self.missing)
    }
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source's
//     functions read `MISSING`, `_HAS_DEFAULT_FACTORY`, `_FIELD`, `Field`,
//     `InitVar`, `FrozenInstanceError`, ... through the module namespace,
//     and its generated methods close over them.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose objects are
//     used.  The slot holds the module and its own objects, no user data.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<Generation>>> = const { RefCell::new(None) };
}

pub(super) fn install_state(generation: Generation) {
    STATE.with(|slot| *slot.borrow_mut() = Some(Rc::new(generation)));
}

pub(super) fn generation() -> Result<Rc<Generation>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("dataclasses: module is not initialised".into()))
}

// ---------------------------------------------------------------------------
// Generic operations
// ---------------------------------------------------------------------------

/// `type(value)`.
pub(super) fn type_of(value: &Value) -> Value {
    crate::interpreter::value_class(value)
}

/// The class of `value` when `type(value)` is a Python-level class.
pub(super) fn class_of(value: &Value) -> Option<ClassRc> {
    match type_of(value).kind() {
        ValueKind::PyClass(class) => Some(Rc::clone(class)),
        _ => None,
    }
}

/// `value` as a class, when it is one.
pub(super) fn as_class(value: &Value) -> Option<ClassRc> {
    match value.kind() {
        ValueKind::PyClass(class) => Some(Rc::clone(class)),
        _ => None,
    }
}

/// `isinstance(value, class)` by the real type (no `__instancecheck__`
/// hook is involved: every class tested is a plain class of this module).
pub(super) fn is_instance_of(value: &Value, class: &ClassRc) -> bool {
    class_of(value).is_some_and(|own| class_is_subclass_of(&own, class))
}

/// `builtins.<name>`.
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

/// `isinstance(value, cls)` through the full protocol.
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

/// `target.name = value`.
pub(super) fn set_attr(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(target.clone(), name, value)
}

/// `object.__setattr__(target, name, value)`.
pub(super) fn object_setattr(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    if let ValueKind::PyInstance(instance) = target.kind() {
        let instance = Rc::clone(instance);
        return interp.assign_attr_instance_raw(instance, name, value);
    }
    let setattr = Value::builtin_function("object.__setattr__");
    call(
        interp,
        setattr,
        &[target.clone(), Value::string(name), value],
    )?;
    Ok(())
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

/// `a == b` / `a < b` / ... through the full comparison protocol.
pub(super) fn binary(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `str(value)` as Rust text (the result must be a `str`).
pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let text = call_builtin(interp, "str", std::slice::from_ref(value))?;
    Ok(crate::builtin_modules::bz2::support::str_text(&text).unwrap_or_default())
}

/// `format(value, '')`: what an f-string `{value}` field renders.
pub(super) fn format_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let text = call_builtin(interp, "format", &[value.clone(), Value::string("")])?;
    Ok(crate::builtin_modules::bz2::support::str_text(&text).unwrap_or_default())
}

/// The text of a `str` (or `str` subclass) value.
pub(super) fn text_of(value: &Value) -> Option<String> {
    crate::builtin_modules::bz2::support::str_text(value)
}

/// `id(value)`.
pub(super) fn id_of(value: &Value) -> i64 {
    value.object_id().as_int().unwrap_or_default()
}

/// An own entry of `class.__dict__`.
pub(super) fn own_class_attr(class: &ClassRc, name: &str) -> Option<Value> {
    class.borrow().attrs.get(name).cloned()
}

/// `type.__mro__` of `class` as classes.
pub(super) fn mro_classes(interp: &mut Interpreter, class: &ClassRc) -> Result<Vec<ClassRc>> {
    let mro = interp.get_attr(&Value::py_class(Rc::clone(class)), "__mro__")?;
    Ok(interp
        .collect_iterable(&mro)?
        .iter()
        .filter_map(as_class)
        .collect())
}

/// `sys.modules`.
pub(super) fn sys_modules(interp: &mut Interpreter) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    interp.get_attr(&sys, "modules")
}

/// `sys.modules.get(name)`.
pub(super) fn sys_module(interp: &mut Interpreter, name: &Value) -> Result<Value> {
    let modules = sys_modules(interp)?;
    if let Some(dict) = modules.as_dict()
        && let Some(text) = name.as_str()
    {
        return Ok(dict
            .get(&PyKey::str_from(text))
            .cloned()
            .unwrap_or_else(Value::none));
    }
    call_method(interp, &modules, "get", std::slice::from_ref(name))
}

/// `types.<name>`.
pub(super) fn types_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let types = interp.load_module("types")?;
    interp.get_attr(&types, name)
}

/// A fresh empty `dict`.
pub(super) fn new_dict() -> Value {
    Value::dict(crate::value::PyDict::default())
}

/// `d[key] = value` through the full protocol.
pub(super) fn setitem(interp: &mut Interpreter, d: &Value, key: Value, value: Value) -> Result<()> {
    crate::builtin_modules::operator::setitem_value(interp, d.clone(), key, value)?;
    Ok(())
}

/// `str(type(value))`: `"<class 'list'>"`.
pub(super) fn type_text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let class = type_of(value);
    str_of(interp, &class)
}

/// `cls.__name__` as text.
pub(super) fn class_name(interp: &mut Interpreter, cls: &Value) -> Result<String> {
    let name = interp.get_attr(cls, "__name__")?;
    str_of(interp, &name)
}

/// `cls.__qualname__` as text.
pub(super) fn class_qualname(interp: &mut Interpreter, cls: &Value) -> Result<String> {
    let name = interp.get_attr(cls, "__qualname__")?;
    str_of(interp, &name)
}
