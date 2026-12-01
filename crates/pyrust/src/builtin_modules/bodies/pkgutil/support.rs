//! Interpreter plumbing of the native `pkgutil` port: the module namespace
//! the `def`s read their globals from, and the Python operations they share.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{
    Interpreter, builtin_data_backing, lookup_exc_class, value_type_name_str,
};
use crate::value::{PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, hasattr, method, repr_of, str_text, truthy, try_except,
};
pub(super) use crate::builtin_modules::threading::args::{Sig, bind, sig};
pub(super) use crate::builtin_modules::threading::support::try_catch;
pub(super) use crate::builtin_modules::traceback::support::{
    GenBody, PyIter, drive, generator, unpack,
};

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `sys`, `os`, `importlib`, `warnings`, `ModuleType`, `ModuleInfo`,
//     `get_importer`, `iter_importers`, `iter_modules`,
//     `iter_importer_modules`, `walk_packages`, `find_loader` and
//     `_NAME_PATTERN` through its module namespace at call time, so patched
//     globals behave as in CPython.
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
        .ok_or_else(|| PyError::runtime("pkgutil: module is not initialised".into()))
}

/// A global of the `pkgutil` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let value = module()?.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// Call the global `name`, running `native` directly while the global is
/// still this module's own native callable (`pkgutil.<name>`).
pub(super) fn call_global(
    interp: &mut Interpreter,
    name: &str,
    args: &[Value],
    native: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<Value> {
    let callee = global(name)?;
    if let ValueKind::BuiltinFunction(key) = callee.kind()
        && key.strip_prefix("pkgutil.") == Some(name)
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

/// `{}`.
pub(super) fn new_dict() -> Value {
    Value::dict(crate::value::PyDict::default())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

/// `obj.name`.
pub(super) fn attr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Value> {
    interp.get_attr(obj, name)
}

/// `getattr(obj, name, None)`.
pub(super) fn attr_or_none(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Value> {
    Ok(getattr_opt(interp, obj, name)?.unwrap_or_else(Value::none))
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

/// `isinstance(value, str)`.
pub(super) fn is_str(value: &Value) -> bool {
    value.as_str().is_some()
        || builtin_data_backing(value).is_some_and(|backing| backing.as_str().is_some())
}

/// `isinstance(value, list)`.
pub(super) fn is_list(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::List(_))
        || builtin_data_backing(value)
            .is_some_and(|backing| matches!(backing.kind(), ValueKind::List(_)))
}

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let found = interp.eval_in(container.clone(), item.clone())?;
    truthy(interp, &found)
}

/// `a + b`.
pub(super) fn add(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), crate::ast::BinaryOp::Add, b.clone())
}

/// `obj[key]`.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key.clone())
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

/// `type(value)`.
pub(super) fn type_of(value: &Value) -> Value {
    crate::interpreter::value_class(value)
}

/// `type(value).__name__`.
pub(super) fn type_name(value: &Value) -> String {
    value_type_name_str(value).into_owned()
}

/// `text.startswith('.')` for a `str`; any other receiver goes through the
/// attribute protocol, so it raises what CPython raises.
pub(super) fn starts_with_dot(interp: &mut Interpreter, text: &Value) -> Result<bool> {
    if let Some(text) = text.as_str() {
        return Ok(text.starts_with('.'));
    }
    let result = method(interp, text, "startswith", &[s(".")])?;
    truthy(interp, &result)
}

/// A new instance of the builtin exception class `name`, as a raisable error.
pub(super) fn new_exception(interp: &mut Interpreter, name: &str, args: &[Value]) -> PyError {
    let Some(class) = lookup_exc_class(name) else {
        return PyError::runtime(format!("pkgutil: no builtin exception {name}"));
    };
    match call(interp, Value::py_class(class), args) {
        Ok(exception) => PyError::raised(exception),
        Err(error) => error,
    }
}

/// `raise ImportError("Relative module name {!r} not supported".format(fullname))`.
pub(super) fn relative_name_error(interp: &mut Interpreter, fullname: &Value) -> PyError {
    match repr_of(interp, fullname) {
        Ok(repr) => new_exception(
            interp,
            "ImportError",
            &[Value::string(format!(
                "Relative module name {repr} not supported"
            ))],
        ),
        Err(error) => error,
    }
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

/// Objects `re` scans through the buffer protocol (`bytes`, `bytearray`,
/// `memoryview`, `array.array`, `mmap.mmap` and `bytes` subclasses).
pub(super) fn is_bytes_like(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::Bytes(_))
        || matches!(
            &*type_name(value),
            "bytearray" | "memoryview" | "array" | "mmap"
        )
        || builtin_data_backing(value).is_some_and(|data| {
            matches!(data.kind(), ValueKind::Bytes(_)) || matches!(&*type_name(&data), "bytearray")
        })
}

// ---------------------------------------------------------------------------
// Deprecation warnings
// ---------------------------------------------------------------------------

/// The message of `warnings._deprecated(name, f"{warnings._DEPRECATED_MSG};
/// use importlib.util.find_spec() instead", remove=(3, 14))`.
fn deprecated_message(name: &str) -> Value {
    Value::string(format!(
        "'{name}' is deprecated and slated for removal in Python 3.14; \
         use importlib.util.find_spec() instead"
    ))
}

fn deprecation_warning() -> Result<Value> {
    lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("pkgutil: DeprecationWarning is missing".into()))
}

/// `warnings._deprecated(name, ...)` called from a `def` the user called:
/// the warning carries the calling line (the VM publishes it for the
/// `warns_natively` callables, so `stacklevel=1` names the caller).
pub(super) fn warn_deprecated(interp: &mut Interpreter, name: &str) -> Result<()> {
    let warnings = global("warnings")?;
    let warn = attr(interp, &warnings, "warn")?;
    let category = deprecation_warning()?;
    call_kw(
        interp,
        warn,
        &[deprecated_message(name), category],
        &[("stacklevel", Value::int(1))],
    )?;
    Ok(())
}

/// `warnings._deprecated(name, ...)` called from `pkgutil`'s own code (line
/// `lineno` of `Lib/pkgutil.py`): as in CPython the warning belongs to module
/// `pkgutil`, so the default filters ignore it.
pub(super) fn warn_deprecated_in_module(
    interp: &mut Interpreter,
    name: &str,
    lineno: i64,
) -> Result<()> {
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
    let warnings = global("warnings")?;
    let warn_explicit = attr(interp, &warnings, "warn_explicit")?;
    let category = deprecation_warning()?;
    call_kw(
        interp,
        warn_explicit,
        &[
            deprecated_message(name),
            category,
            s("<frozen pkgutil>"),
            Value::int(lineno),
        ],
        &[("module", s("pkgutil")), ("registry", registry)],
    )?;
    Ok(())
}
