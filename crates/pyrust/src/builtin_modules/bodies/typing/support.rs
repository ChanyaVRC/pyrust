//! Interpreter plumbing shared by the native `typing` port: the module
//! generation whose globals the functions read at call time, call and
//! attribute helpers, and CPython's `_type_repr`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyDict, PyKey, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, method as call_method, try_except,
};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `Union`, `ForwardRef`, `Annotated`, `Generic`, ... through its module
//     namespace at call time, so patched globals take effect.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds only the module, no user data.
pyrust_core::gil_local! {
    static MODULE: RefCell<Option<Rc<RefCell<PyModule>>>> = const { RefCell::new(None) };
}

pub(super) fn install_module(module: &Rc<RefCell<PyModule>>) {
    MODULE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(module)));
}

/// A global of the most recently imported `typing` module.
pub(super) fn global(name: &str) -> Result<Value> {
    let module = MODULE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("typing: module is not initialised".into()))?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// The global `name`, or `None` before the module has been initialised.
pub(super) fn global_opt(name: &str) -> Option<Value> {
    let module = MODULE.with(|slot| slot.borrow().clone())?;
    module.borrow().get_attr_value(name)
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

// ---------------------------------------------------------------------------
// Calls, attributes and builtins
// ---------------------------------------------------------------------------

/// `builtins.<name>(*values)`.
pub(super) fn call_builtin(
    interp: &mut Interpreter,
    name: &str,
    values: &[Value],
) -> Result<Value> {
    let dispatch = crate::builtin_registry::lookup(name)
        .ok_or_else(|| PyError::runtime(format!("internal: builtin {name} is not registered")))?;
    let args: Vec<ExpandedCallArg> = values
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    dispatch(interp, &args)
}

pub(super) fn isinstance(interp: &mut Interpreter, obj: &Value, classinfo: &Value) -> Result<bool> {
    let result = call_builtin(interp, "isinstance", &[obj.clone(), classinfo.clone()])?;
    interp.truthy_value(&result)
}

pub(super) fn issubclass(interp: &mut Interpreter, cls: &Value, classinfo: &Value) -> Result<bool> {
    let result = call_builtin(interp, "issubclass", &[cls.clone(), classinfo.clone()])?;
    interp.truthy_value(&result)
}

pub(super) fn callable(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let result = call_builtin(interp, "callable", std::slice::from_ref(value))?;
    interp.truthy_value(&result)
}

/// `isinstance(obj, types.<name>)`.
pub(super) fn isinstance_types(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let types = interp.load_module("types")?;
    let class = interp.get_attr(&types, name)?;
    isinstance(interp, obj, &class)
}

/// `repr(value)`.
pub(super) fn repr_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    crate::interpreter::render_value_repr(interp, value)
}

/// `str(value)`.
pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    interp.render_value_as_str(value)
}

pub(super) fn none_type() -> Value {
    crate::interpreter::primitive_class_by_name("NoneType")
        .map(Value::py_class)
        .unwrap_or_else(Value::none)
}

pub(super) fn type_of(value: &Value) -> Value {
    crate::interpreter::value_class(value)
}

/// An instance attribute stored directly on a `PyInstance`.
pub(super) fn own_attr(value: &Value, name: &str) -> Option<Value> {
    value
        .as_py_instance_rc()
        .and_then(|instance| instance.borrow().attrs.get(name).cloned())
}

/// The items of a tuple value (a non-tuple is one item).
pub(super) fn tuple_items(value: &Value) -> Vec<Value> {
    match value.kind() {
        ValueKind::Tuple(items) => items.to_vec(),
        _ => vec![value.clone()],
    }
}

/// `value.__name__` as text.
pub(super) fn name_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let name = interp.get_attr(value, "__name__")?;
    str_of(interp, &name)
}

/// A fresh `dict` value.
pub(super) fn new_dict() -> Value {
    Value::dict(PyDict::default())
}

/// `dict[key] = value` for a `str` key.
pub(super) fn dict_set(dict: &Value, key: &str, value: Value) -> Result<()> {
    dict.dict_insert(PyKey::str_from(key), value).map(|_| ())
}

/// `dict(mapping).items()` as owned pairs, through the mapping protocol so
/// any mapping is accepted.
pub(super) fn mapping_items(
    interp: &mut Interpreter,
    mapping: &Value,
) -> Result<Vec<(Value, Value)>> {
    let as_dict = call_builtin(interp, "dict", std::slice::from_ref(mapping))?;
    let items = call_method(interp, &as_dict, "items", &[])?;
    let mut pairs = Vec::new();
    for item in interp.collect_iterable(&items)? {
        let parts = tuple_items(&item);
        if let [key, value] = parts.as_slice() {
            pairs.push((key.clone(), value.clone()));
        }
    }
    Ok(pairs)
}

/// The module name of the innermost Python frame (CPython's `_caller()`
/// as seen from a `typing` function: its own frame does not exist natively).
pub(super) fn caller_module(interp: &mut Interpreter) -> Result<Option<Value>> {
    let frame = interp.build_frame_object(0, pyrust_core::get_current_vm_line() as i64);
    if frame.is_none() {
        return Ok(None);
    }
    let globals = interp.get_attr(&frame, "f_globals")?;
    if let Some(dict) = globals.as_dict()
        && let Some(name) = dict.get(&PyKey::str_from("__name__"))
    {
        return Ok(Some(name.clone()));
    }
    Ok(None)
}

/// CPython's `_caller(default='__main__')`.
pub(super) fn caller_module_or_main(interp: &mut Interpreter) -> Result<Value> {
    Ok(match caller_module(interp)? {
        Some(name) if name.as_str().is_some_and(|name| !name.is_empty()) => name,
        _ => Value::string("__main__"),
    })
}

/// CPython 3.12 `typing._type_repr`.
pub(super) fn type_repr(interp: &mut Interpreter, value: &Value) -> Result<String> {
    match value.kind() {
        ValueKind::Ellipsis => return Ok("...".to_string()),
        ValueKind::Tuple(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for item in items.iter() {
                parts.push(type_repr(interp, item)?);
            }
            return Ok(format!("[{}]", parts.join(", ")));
        }
        ValueKind::PyClass(_) => return super::aliases::generic_arg_repr(interp, value),
        ValueKind::UserFunction(_) => return name_of(interp, value),
        _ => {}
    }
    super::aliases::generic_arg_repr(interp, value)
}
