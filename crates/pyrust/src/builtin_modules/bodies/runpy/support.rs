//! Interpreter plumbing of the native `runpy` port: the module namespace the
//! `def`s read their globals from, and the Python operations they share.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, lookup_exc_class, value_type_name_str};
use crate::value::{PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, method, repr_of, str_text, truthy,
};
pub(super) use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_star};
pub(super) use crate::builtin_modules::threading::support::{try_catch, with_cm_as};

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `sys`, `importlib`, `io`, `os`, `ModuleType`, `_TempModule`,
//     `_ModifiedArgv0`, `_Error`, `_run_code`, `_run_module_code`,
//     `_get_module_details`, `_get_main_module_details` and
//     `_get_code_from_file` through its module namespace at call time, so
//     patched globals behave as in CPython.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds the module only, no user data.
pyrust_core::gil_local! {
    static MODULE: RefCell<Option<Rc<RefCell<PyModule>>>> = const { RefCell::new(None) };
}

/// Remember the module whose globals the `def`s read.
pub(super) fn install(module: &Rc<RefCell<PyModule>>) {
    MODULE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(module)));
}

/// The module namespace.
pub(super) fn module() -> Result<Rc<RefCell<PyModule>>> {
    MODULE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("runpy: module is not initialised".into()))
}

/// A global of the `runpy` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let value = module()?.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// Call the global `name`, running `native` directly while the global is
/// still this module's own native callable (`runpy.<name>`).
pub(super) fn call_global(
    interp: &mut Interpreter,
    name: &str,
    args: &[Value],
    native: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<Value> {
    let callee = global(name)?;
    if let ValueKind::BuiltinFunction(key) = callee.kind()
        && key.strip_prefix("runpy.") == Some(name)
    {
        return native(interp);
    }
    call(interp, callee, args)
}

// ---------------------------------------------------------------------------
// Generic operations
// ---------------------------------------------------------------------------

pub(super) fn s(text: &str) -> Value {
    Value::string(text)
}

/// `obj.name`.
pub(super) fn attr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Value> {
    interp.get_attr(obj, name)
}

/// `obj.name = value`.
pub(super) fn set_attr(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(obj.clone(), name, value)
}

/// `builtins.<name>`, looked up at call time.
pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `isinstance(value, cls)`.
pub(super) fn isinstance(interp: &mut Interpreter, value: &Value, cls: &Value) -> Result<bool> {
    let isinstance = builtin(interp, "isinstance")?;
    let result = call(interp, isinstance, &[value.clone(), cls.clone()])?;
    truthy(interp, &result)
}

/// `a is b`.
pub(super) fn is_same(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    Ok(interp
        .eval_binary(a.clone(), crate::ast::BinaryOp::Is, b.clone())?
        .as_bool())
}

/// `a == b`.
pub(super) fn equals(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let result = interp.eval_binary(a.clone(), crate::ast::BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `a + b`.
pub(super) fn add(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), crate::ast::BinaryOp::Add, b.clone())
}

/// `obj[key]`.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key.clone())
}

/// `obj[key] = value`.
pub(super) fn setitem(
    interp: &mut Interpreter,
    obj: &Value,
    key: &Value,
    value: Value,
) -> Result<()> {
    crate::builtin_modules::operator::setitem_value(interp, obj.clone(), key.clone(), value)
}

/// `del obj[key]`.
pub(super) fn delitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<()> {
    crate::builtin_modules::operator::delitem_value(interp, obj.clone(), key.clone())
}

/// `str(value)`.
pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let str_class = builtin(interp, "str")?;
    let converted = call(interp, str_class, std::slice::from_ref(value))?;
    Ok(str_text(&converted).unwrap_or_default())
}

/// `type(value).__name__`.
pub(super) fn type_name(value: &Value) -> String {
    value_type_name_str(value).into_owned()
}

/// `sys.<name>`.
pub(super) fn sys_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let sys = global("sys")?;
    attr(interp, &sys, name)
}

/// A new instance of the builtin exception class `name`, as a raisable error.
pub(super) fn new_exception(interp: &mut Interpreter, name: &str, args: &[Value]) -> PyError {
    let Some(class) = lookup_exc_class(name) else {
        return PyError::runtime(format!("runpy: no builtin exception {name}"));
    };
    match call(interp, Value::py_class(class), args) {
        Ok(exception) => PyError::raised(exception),
        Err(error) => error,
    }
}

/// `raise error(message)` for an `error` class given by the caller.
pub(super) fn raise_new(interp: &mut Interpreter, error: &Value, message: String) -> PyError {
    match call(interp, error.clone(), &[Value::string(message)]) {
        Ok(exception) => PyError::raised(exception),
        Err(error) => error,
    }
}

/// Set `exception.__context__` (the exception being handled when it is
/// raised inside an `except` clause).
pub(super) fn with_context(interp: &mut Interpreter, error: PyError, context: &Value) -> PyError {
    let exception = match interp.materialize_pyerror(error) {
        Ok(exception) => exception,
        Err(error) => return error,
    };
    if let Err(error) = set_attr(interp, &exception, "__context__", context.clone()) {
        return error;
    }
    PyError::raised(exception)
}

/// `raise error from cause` inside the `except` clause that caught `cause`.
pub(super) fn raise_from(interp: &mut Interpreter, error: PyError, cause: &Value) -> PyError {
    let exception = match interp.materialize_pyerror(error) {
        Ok(exception) => exception,
        Err(error) => return error,
    };
    for (name, value) in [
        ("__context__", cause.clone()),
        ("__cause__", cause.clone()),
        ("__suppress_context__", Value::bool_(true)),
    ] {
        if let Err(error) = set_attr(interp, &exception, name, value) {
            return error;
        }
    }
    PyError::raised(exception)
}

// ---------------------------------------------------------------------------
// Warnings
// ---------------------------------------------------------------------------

/// The line of `Lib/runpy.py` 3.12.3 that calls `warn(RuntimeWarning(msg))`.
const WARN_LINE: i64 = 128;

/// `from warnings import warn; warn(RuntimeWarning(msg))` run by `runpy`'s
/// own code: as in CPython the warning belongs to module `runpy`.
pub(super) fn warn_runtime(interp: &mut Interpreter, message: String) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let category = lookup_exc_class("RuntimeWarning")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("runpy: RuntimeWarning is missing".into()))?;
    let instance = call(interp, category.clone(), &[Value::string(message)])?;
    let module = module()?;
    // globals.setdefault("__warningregistry__", {})
    let existing = module.borrow().get_attr_value("__warningregistry__");
    let registry = match existing {
        Some(registry) => registry,
        None => {
            let registry = Value::dict(crate::value::PyDict::default());
            module
                .borrow_mut()
                .insert_attr("__warningregistry__".to_string(), registry.clone());
            registry
        }
    };
    let warn_explicit = attr(interp, &warnings, "warn_explicit")?;
    call_kw(
        interp,
        warn_explicit,
        &[
            instance,
            category,
            s("<frozen runpy>"),
            Value::int(WARN_LINE),
        ],
        &[("module", s("runpy")), ("registry", registry)],
    )?;
    Ok(())
}
