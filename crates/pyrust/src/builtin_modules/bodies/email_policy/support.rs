//! Python operations shared by the native `email._policybase` and
//! `email.policy` ports.

use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

pub(crate) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, method, repr_of, truthy,
};
pub(crate) use crate::builtin_modules::email_parseaddr::support::{
    module_attr, s, text_of, to_str, tuple, type_error, unpack, value_error,
};

/// `object.__setattr__(target, name, value)`.
pub(crate) fn object_setattr(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    if let ValueKind::PyInstance(instance) = target.kind() {
        return interp.assign_attr_instance_raw(Rc::clone(instance), name, value);
    }
    call(
        interp,
        Value::builtin_function("object.__setattr__"),
        &[target.clone(), s(name), value],
    )?;
    Ok(())
}

/// `raise obj`: a class is instantiated first, anything that is not an
/// exception is a `TypeError`.
pub(crate) fn raise_object(interp: &mut Interpreter, obj: Value) -> PyError {
    let (is_class, is_instance) = match obj.kind() {
        ValueKind::PyClass(_) => (true, false),
        ValueKind::PyInstance(_) => (false, true),
        _ => (false, false),
    };
    if is_class {
        return match call(interp, obj, &[]) {
            Ok(instance) => PyError::raised(instance),
            Err(error) => error,
        };
    }
    if is_instance {
        return PyError::raised(obj);
    }
    PyError::named("TypeError", "exceptions must derive from BaseException")
}

/// `type(obj).__name__` as `self.__class__.__name__` reads it.
pub(crate) fn class_name(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    let class = interp.get_attr(obj, "__class__")?;
    interp.get_attr(&class, "__name__")
}

/// `isinstance(value, str)`.
pub(crate) fn is_str(value: &Value) -> bool {
    text_of(value).is_some()
}

/// `hasattr(obj, name)`.
pub(crate) fn hasattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    Ok(getattr_opt(interp, obj, name)?.is_some())
}

/// `"{!r} is an invalid keyword argument for {}".format(name,
/// self.__class__.__name__)`.
pub(crate) fn invalid_keyword(interp: &mut Interpreter, this: &Value, name: &str) -> PyError {
    let build = |interp: &mut Interpreter| -> Result<String> {
        let name = repr_of(interp, &s(name))?;
        let class = class_name(interp, this)?;
        let class = to_str(interp, &class)?;
        let class = text_of(&class).map(|t| t.into_owned()).unwrap_or_default();
        Ok(format!("{name} is an invalid keyword argument for {class}"))
    };
    match build(interp) {
        Ok(message) => type_error(message),
        Err(error) => error,
    }
}
