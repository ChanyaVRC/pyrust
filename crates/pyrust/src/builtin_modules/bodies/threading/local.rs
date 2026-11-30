//! `_thread._local` (`threading.local`): the attributes of one object live in
//! a separate dictionary per thread.  As in `Modules/_threadmodule.c`, a
//! thread's dictionary is created the first time that thread touches the
//! object, and `__init__` then runs again with the constructor arguments;
//! a finishing thread's dictionaries are dropped from every live `local`
//! (`lock::finish_thread_state`).
//!
//! Attribute access is CPython's `local_getattro` / `local_setattro`: the
//! generic attribute protocol with the per-thread dictionary standing in
//! for the instance `__dict__` (data descriptors such as `__slots__`
//! members and properties keep priority, except that a subclass instance
//! reads its dictionary first), and `__dict__` itself is read-only.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::builtin_modules::macros::native_state::{has_native_state, with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, current_os_thread_ident};
use crate::value::{PyClass, PyDict, PyKey, Value, ValueKind};

use super::args::receiver;
use super::support::{
    LocalDicts, call_owned, class, native_instance, type_error, type_name, with_state,
};

/// `tp_name` of `_thread._local`.
pub(super) const LOCAL_TP: &str = "_thread._local";

/// Native state of a `local` (or subclass) instance.
pub(super) struct LocalState {
    dicts: Rc<LocalDicts>,
    args: Vec<Value>,
    kwargs: Vec<(String, Value)>,
}

/// Whether `type(obj).tp_init` is not `object.__init__`.
fn defines_init(class: &Rc<RefCell<PyClass>>) -> bool {
    match crate::interpreter::lookup_class_attr_owner(class, "__init__") {
        None => false,
        Some(owner) => !Rc::ptr_eq(&owner, &crate::interpreter::object_class_singleton()),
    }
}

fn class_of(value: &Value) -> Option<Rc<RefCell<PyClass>>> {
    match value.kind() {
        ValueKind::PyInstance(instance) => Some(Rc::clone(&instance.borrow().class)),
        _ => None,
    }
}

/// `Py_TYPE(self)->tp_name`.
fn tp_name(value: &Value) -> String {
    match class_of(value) {
        Some(class) => {
            let class = class.borrow();
            class
                .error_name
                .map_or_else(|| class.name.clone(), str::to_string)
        }
        None => LOCAL_TP.to_string(),
    }
}

/// Whether `value` is the exact `_thread._local` type (not a subclass).
fn is_exact(value: &Value) -> Result<bool> {
    let base = class(|c| &c.local)?;
    Ok(class_of(value).is_some_and(|cls| Rc::ptr_eq(&cls, &base)))
}

/// `local.__new__(cls, *args, **kw)`.
pub(super) fn local_new(args: &[ExpandedCallArg]) -> Result<Value> {
    let Some((cls_arg, rest)) = args.split_first() else {
        return Err(type_error("_local.__new__(): not enough arguments"));
    };
    let ValueKind::PyClass(cls) = cls_arg.value.kind() else {
        return Err(type_error(format!(
            "_local.__new__(X): X is not a type object ({})",
            type_name(&cls_arg.value)
        )));
    };
    let base = class(|c| &c.local)?;
    if !crate::interpreter::class_is_subclass_of(cls, &base) {
        let name = cls.borrow().name.clone();
        return Err(type_error(format!(
            "_local.__new__({name}): {name} is not a subtype of {LOCAL_TP}"
        )));
    }
    let mut pos = Vec::new();
    let mut kw = Vec::new();
    for arg in rest {
        match &arg.name {
            Some(name) => kw.push((name.clone(), arg.value.clone())),
            None => pos.push(arg.value.clone()),
        }
    }
    if (!pos.is_empty() || !kw.is_empty()) && !defines_init(cls) {
        return Err(type_error("Initialization arguments are not supported"));
    }
    let dicts: Rc<LocalDicts> = Rc::new(RefCell::new(HashMap::new()));
    dicts
        .borrow_mut()
        .insert(current_os_thread_ident(), Value::dict(PyDict::default()));
    with_state(|s| {
        s.locals.retain(|weak| weak.strong_count() > 0);
        s.locals.push(Rc::downgrade(&dicts));
    })?;
    native_instance(
        Rc::clone(cls),
        LocalState {
            dicts,
            args: pos,
            kwargs: kw,
        },
    )
}

/// `_ldict(self)`: the calling thread's dictionary, created (running
/// `__init__` again) on the thread's first access.
fn ldict(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    if !has_native_state::<LocalState>(this) {
        return Err(type_error(format!(
            "descriptor '__getattribute__' requires a '{LOCAL_TP}' object but received a '{}'",
            type_name(this)
        )));
    }
    let ident = current_os_thread_ident();
    let (dicts, existing) = with_native_state::<LocalState, _>(this, LOCAL_TP, |s| {
        let existing = s.dicts.borrow().get(&ident).cloned();
        Ok((Rc::clone(&s.dicts), existing))
    })?;
    if let Some(dict) = existing {
        return Ok(dict);
    }
    let dict = Value::dict(PyDict::default());
    dicts.borrow_mut().insert(ident, dict.clone());
    let Some(cls) = class_of(this) else {
        return Ok(dict);
    };
    if defines_init(&cls) {
        // We need to get rid of ldict from thread so we create a new one
        // the next time we do an attr access.
        let (args, kwargs) = with_native_state::<LocalState, _>(this, LOCAL_TP, |s| {
            Ok((s.args.clone(), s.kwargs.clone()))
        })?;
        let init = interp.get_attr(&Value::py_class(Rc::clone(&cls)), "__init__")?;
        let mut pos = Vec::with_capacity(args.len() + 1);
        pos.push(this.clone());
        pos.extend(args);
        if let Err(err) = call_owned(interp, init, pos, kwargs) {
            let removed = dicts.borrow_mut().remove(&ident);
            drop(removed);
            return Err(err);
        }
    }
    Ok(dict)
}

/// Whether the class attribute `value` is a data descriptor (its type
/// defines `__set__` or `__delete__`).
fn is_data_descriptor(value: &Value) -> bool {
    if pyrust_builtins::property::as_property(value).is_some()
        || pyrust_builtins::member_descriptor::as_member_descriptor(value).is_some()
    {
        return true;
    }
    match class_of(value) {
        Some(cls) => {
            crate::interpreter::lookup_class_attr(&cls, "__set__").is_some()
                || crate::interpreter::lookup_class_attr(&cls, "__delete__").is_some()
        }
        None => false,
    }
}

/// The attribute name argument as text.
fn name_text(name: &Value) -> Result<String> {
    name.as_str().map(str::to_string).ok_or_else(|| {
        type_error(format!(
            "attribute name must be string, not '{}'",
            type_name(name)
        ))
    })
}

fn instance_rc(this: &Value) -> Result<Rc<RefCell<crate::value::PyInstance>>> {
    match this.kind() {
        ValueKind::PyInstance(instance) => Ok(Rc::clone(instance)),
        _ => Err(type_error(format!(
            "descriptor requires a '{LOCAL_TP}' object but received a '{}'",
            type_name(this)
        ))),
    }
}

/// `object.__getattribute__(self, name)` with the error spelled for
/// `tp_name`.
fn generic_get(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    interp.get_attr_instance_raw(instance_rc(this)?, name)
}

fn no_attribute(this: &Value, name: &str) -> PyError {
    PyError::named(
        "AttributeError",
        format!("'{}' object has no attribute '{name}'", tp_name(this)),
    )
}

fn readonly_dict(this: &Value) -> PyError {
    PyError::named(
        "AttributeError",
        format!(
            "'{}' object attribute '__dict__' is read-only",
            tp_name(this)
        ),
    )
}

/// `local.__getattribute__(self, name)`.
pub(super) fn local_getattribute(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let [name] = rest else {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            rest.len()
        )));
    };
    let name = name_text(&name.value)?;
    let dict = ldict(interp, this)?;
    if name == "__dict__" {
        return Ok(dict);
    }
    let key = PyKey::str_from(name.as_str());
    let cls = class_of(this).ok_or_else(|| no_attribute(this, &name))?;
    let descriptor = crate::interpreter::lookup_class_attr(&cls, &name);
    if is_exact(this)? && descriptor.as_ref().is_some_and(is_data_descriptor) {
        return generic_get(interp, this, &name);
    }
    if let Some(value) = dict.as_dict().and_then(|d| d.get(&key).cloned()) {
        return Ok(value);
    }
    // Fall back on generic to get __class__ and the class attributes.
    generic_get(interp, this, &name)
}

/// `local.__setattr__(self, name, value)`.
pub(super) fn local_setattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let [name, value] = rest else {
        return Err(type_error(format!(
            "expected 2 arguments, got {}",
            rest.len()
        )));
    };
    let name = name_text(&name.value)?;
    let dict = ldict(interp, this)?;
    if name == "__dict__" {
        return Err(readonly_dict(this));
    }
    let cls = class_of(this).ok_or_else(|| no_attribute(this, &name))?;
    let descriptor = crate::interpreter::lookup_class_attr(&cls, &name);
    if descriptor.as_ref().is_some_and(is_data_descriptor) {
        interp.assign_attr_instance_raw(instance_rc(this)?, &name, value.value.clone())?;
        return Ok(Value::none());
    }
    dict.dict_insert(PyKey::str_from(name.as_str()), value.value.clone())?;
    Ok(Value::none())
}

/// `local.__delattr__(self, name)`.
pub(super) fn local_delattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let [name] = rest else {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            rest.len()
        )));
    };
    let name = name_text(&name.value)?;
    let dict = ldict(interp, this)?;
    if name == "__dict__" {
        return Err(readonly_dict(this));
    }
    let cls = class_of(this).ok_or_else(|| no_attribute(this, &name))?;
    let descriptor = crate::interpreter::lookup_class_attr(&cls, &name);
    if descriptor.as_ref().is_some_and(is_data_descriptor) {
        interp.delete_attr_instance_raw(instance_rc(this)?, &name)?;
        return Ok(Value::none());
    }
    let key = PyKey::str_from(name.as_str());
    let present = dict.as_dict().is_some_and(|d| d.contains_key(&key));
    if !present {
        return Err(no_attribute(this, &name));
    }
    super::support::delitem(interp, &dict, Value::string(name.as_str()))?;
    Ok(Value::none())
}

/// `dir(local)`: the class attributes plus the calling thread's
/// dictionary (CPython's `object.__dir__` reads `self.__dict__`).
pub(super) fn local_dir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args)?;
    let dict = ldict(interp, this)?;
    let cls = class_of(this).ok_or_else(|| no_attribute(this, "__dir__"))?;
    let dir = super::support::builtin(interp, "dir")?;
    let class_names = super::support::call(interp, dir, &[Value::py_class(cls)])?;
    let mut names: Vec<String> = interp
        .collect_iterable(&class_names)?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    if let Some(d) = dict.as_dict() {
        for key in d.keys() {
            if let Some(name) = crate::interpreter::key_ref_to_value(key).as_str() {
                names.push(name.to_string());
            }
        }
    }
    names.push("__dict__".to_string());
    names.sort();
    names.dedup();
    Ok(Value::list(names.into_iter().map(Value::string).collect()))
}
