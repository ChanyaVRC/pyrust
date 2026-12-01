//! Module state and the Python-level operations the `http.client` port is
//! written in.
//!
//! As in `Lib/http/client.py`, the methods read the module globals
//! (`_MAXLINE`, `LineTooLong`, `parse_headers`, `socket`, `sys`, ...) when they
//! run, and call each other through the instance, so patched globals and
//! subclasses that override a hook behave as in CPython.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::{getattr_opt, int_i64};
use crate::builtin_modules::threading::support::try_catch;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, class_is_subclass_of, value_type_name_str};
use crate::value::{PyClass, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{call, call_kw, method, truthy};

/// What the methods need besides the module globals.
pub(super) struct State {
    pub(super) module: Rc<RefCell<PyModule>>,
    /// The `_class=HTTPMessage` default of `parse_headers()` and
    /// `_parse_header_lines()`, bound when the `def`s ran.
    pub(super) http_message: Value,
    /// `builtins.print`, for the `debuglevel > 0` traces.
    pub(super) print: Value,
    /// The `timeout=socket._GLOBAL_DEFAULT_TIMEOUT` default of the
    /// connection classes, bound when the `def`s ran.
    pub(super) default_timeout: Value,
}

/// `socket._GLOBAL_DEFAULT_TIMEOUT` as bound by the `__init__` defaults.
pub(super) fn default_timeout() -> Result<Value> {
    with_state(|state| state.default_timeout.clone())
}

pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) fn install(state: State) {
    STATE.with(|slot| *slot.borrow_mut() = Some(state));
}

fn with_state<R>(f: impl FnOnce(&State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(f)
            .ok_or_else(|| PyError::runtime("http.client: module is not initialised".into()))
    })
}

/// A global of the `http.client` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let module = with_state(|state| Rc::clone(&state.module))?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// The class `parse_headers()` builds by default.
pub(super) fn default_message_class() -> Result<Value> {
    with_state(|state| state.http_message.clone())
}

/// `print(*items)`.
pub(super) fn print(interp: &mut Interpreter, items: Vec<Value>) -> Result<()> {
    let print = with_state(|state| state.print.clone())?;
    call(interp, print, &items).map(|_| ())
}

/// `self.debuglevel > 0`.
pub(super) fn debugging(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let level = attr(interp, this, "debuglevel")?;
    gt(interp, &level, &Value::int(0))
}

// ---------------------------------------------------------------------------
// Attributes and calls
// ---------------------------------------------------------------------------

pub(super) fn attr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<Value> {
    interp.get_attr(target, name)
}

pub(super) fn set_attr(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(target.clone(), name, value)
}

pub(super) fn method_kw(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_kw(interp, callee, pos, kw)
}

pub(super) fn hasattr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<bool> {
    Ok(getattr_opt(interp, target, name)?.is_some())
}

/// A builtin of the `builtins` module (`isinstance`, `memoryview`, ...).
pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, pos: &[Value]) -> Result<Value> {
    let callee = builtin(interp, name)?;
    call(interp, callee, pos)
}

/// `repr(value)`.
pub(super) fn repr_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    crate::interpreter::render_value_repr(interp, value)
}

/// `isinstance(value, class)`.
pub(super) fn isinstance(interp: &mut Interpreter, value: &Value, class: &Value) -> Result<bool> {
    let result = call_builtin(interp, "isinstance", &[value.clone(), class.clone()])?;
    truthy(interp, &result)
}

/// `len(value)`.
pub(super) fn len_of(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    if let ValueKind::Bytes(bytes) = value.kind() {
        return Ok(bytes.len() as i64);
    }
    if let Some(text) = value.as_str()
        && text.is_ascii()
    {
        return Ok(text.len() as i64);
    }
    let len = call_builtin(interp, "len", std::slice::from_ref(value))?;
    Ok(int_i64(&len).unwrap_or(0))
}

/// `value is None`.
pub(super) fn is_none(value: &Value) -> bool {
    value.is_none()
}

/// The class of `value` (`type(value)`).
pub(super) fn type_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    call_builtin(interp, "type", std::slice::from_ref(value))
}

/// `type(value).__name__`.
pub(super) fn type_name(value: &Value) -> String {
    value_type_name_str(value).into_owned()
}

// ---------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------

fn both_ints(a: &Value, b: &Value) -> Option<(i64, i64)> {
    match (a.kind(), b.kind()) {
        (ValueKind::Int(x), ValueKind::Int(y)) => Some((x, y)),
        _ => None,
    }
}

fn compare(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<bool> {
    crate::builtin_modules::bz2::support::compare(interp, a, op, b)
}

/// `a > b`.
pub(super) fn gt(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    match both_ints(a, b) {
        Some((x, y)) => Ok(x > y),
        None => compare(interp, a, BinaryOp::Gt, b),
    }
}

/// `a < b`.
pub(super) fn lt(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    match both_ints(a, b) {
        Some((x, y)) => Ok(x < y),
        None => compare(interp, a, BinaryOp::Lt, b),
    }
}

/// `a <= b`.
pub(super) fn le(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    match both_ints(a, b) {
        Some((x, y)) => Ok(x <= y),
        None => compare(interp, a, BinaryOp::Le, b),
    }
}

/// `a == b`.
pub(super) fn eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    match both_ints(a, b) {
        Some((x, y)) => Ok(x == y),
        None => compare(interp, a, BinaryOp::Eq, b),
    }
}

/// `a - b`.
pub(super) fn sub(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    if let Some((x, y)) = both_ints(a, b)
        && let Some(n) = x.checked_sub(y)
    {
        return Ok(Value::int(n));
    }
    interp.eval_binary(a.clone(), BinaryOp::Sub, b.clone())
}

/// `not value`.
pub(super) fn falsy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    Ok(!truthy(interp, value)?)
}

// ---------------------------------------------------------------------------
// Bytes and text
// ---------------------------------------------------------------------------

/// The bytes of an exact `bytes` object.
pub(super) fn exact_bytes(value: &Value) -> Option<Vec<u8>> {
    match value.kind() {
        ValueKind::Bytes(bytes) => Some(bytes.as_slice().to_vec()),
        _ => None,
    }
}

/// The bytes of any bytes-like object (`bytes`, `bytearray`, `memoryview`,
/// subclasses, ...).
pub(super) fn bytes_like(interp: &mut Interpreter, value: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(bytes) = value.kind() {
        return Ok(bytes.as_slice().to_vec());
    }
    crate::builtin_modules::_bz2::buffer_arg(interp, value).map(|b| b.into_owned())
}

/// `str(value, "iso-8859-1")` of raw bytes.
pub(super) fn latin1_text(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// `value.encode(encoding)`.
pub(super) fn encode(interp: &mut Interpreter, value: &Value, encoding: &str) -> Result<Value> {
    method(interp, value, "encode", &[Value::string(encoding)])
}

/// `value.encode("idna")`: the ASCII form of a host name (the runtime's
/// `str.encode` has no `idna` codec, so the `encodings.idna` port's encoder
/// is called directly; its `UnicodeError`s are CPython's).
pub(super) fn encode_idna(interp: &mut Interpreter, value: &Value) -> Result<Vec<u8>> {
    match crate::builtin_modules::bz2::support::str_text(value) {
        Some(text) => crate::builtin_modules::encodings_idna::idna_encode_str(&text),
        None => {
            let encoded = encode(interp, value, "idna")?;
            bytes_like(interp, &encoded)
        }
    }
}

// ---------------------------------------------------------------------------
// Exceptions
// ---------------------------------------------------------------------------

/// `raise <global class>(*args)`.
pub(super) fn raise_global(interp: &mut Interpreter, name: &str, args: &[Value]) -> PyError {
    let class = match global(name) {
        Ok(class) => class,
        Err(err) => return err,
    };
    match call(interp, class, args) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

/// The class object of an exception value.
fn exc_class(exc: &Value) -> Option<Rc<RefCell<PyClass>>> {
    match exc.kind() {
        ValueKind::PyInstance(instance) => Some(Rc::clone(&instance.borrow().class)),
        _ => None,
    }
}

/// Whether the caught exception `exc` is an instance of the module global
/// class `name` (`except IncompleteRead:`).
pub(super) fn exc_is_global(exc: &Value, name: &str) -> bool {
    let Ok(class) = global(name) else {
        return false;
    };
    let ValueKind::PyClass(class) = class.kind() else {
        return false;
    };
    exc_class(exc).is_some_and(|exc_class| class_is_subclass_of(&exc_class, class))
}

/// Whether `exc` is an instance of the builtin exception class `name`.
pub(super) fn exc_is_builtin(exc: &Value, name: &str) -> bool {
    let Some(class) = crate::interpreter::lookup_exc_class(name) else {
        return false;
    };
    exc_class(exc).is_some_and(|exc_class| class_is_subclass_of(&exc_class, &class))
}

/// Run `body`; when it raises an exception matching `matches`, run
/// `handler` as the `except` clause (so an exception it raises gets the
/// caught one as `__context__`).  Other exceptions propagate unchanged.
pub(super) fn try_except<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
    matches: impl FnOnce(&Value) -> bool,
    handler: impl FnOnce(&mut Interpreter, &Value, PyError) -> Result<T>,
) -> Result<T> {
    match try_catch(interp, body)? {
        Ok(value) => Ok(value),
        Err(caught) => {
            if !matches(&caught.exc) {
                return Err(caught.reraise());
            }
            let error = caught.error.clone();
            caught.handle(interp, |interp, exc| {
                handler(interp, exc, error).map_err(|err| chain_context(interp, err, exc))
            })
        }
    }
}

/// An exception raised inside an `except` clause gets the handled exception
/// as its implicit `__context__` (unless it is that exception, or already
/// chained while it unwound).
pub(super) fn chain_context(interp: &mut Interpreter, error: PyError, context: &Value) -> PyError {
    let exception = match interp.materialize_pyerror(error) {
        Ok(exception) => exception,
        Err(error) => return error,
    };
    if !exception.is_identical_to(context)
        && interp
            .get_attr(&exception, "__context__")
            .is_ok_and(|current| current.is_none())
    {
        let _ = interp.assign_attr(exception.clone(), "__context__", context.clone());
    }
    PyError::raised(exception)
}

/// Run `body`; when it raises anything, run `cleanup` and re-raise
/// (`try: body except: cleanup(); raise`).  An exception `cleanup` raises
/// replaces the original, with it as `__context__`.
pub(super) fn on_error<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
    cleanup: impl FnOnce(&mut Interpreter) -> Result<()>,
) -> Result<T> {
    match try_catch(interp, body)? {
        Ok(value) => Ok(value),
        Err(caught) => Err(caught.handle_then_reraise(interp, |interp, exc| {
            cleanup(interp).map_err(|err| chain_context(interp, err, exc))
        })),
    }
}

/// `try: body except <matching>: cleanup(); raise`.
pub(super) fn on_matching_error<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
    matches: impl FnOnce(&Value) -> bool,
    cleanup: impl FnOnce(&mut Interpreter) -> Result<()>,
) -> Result<T> {
    match try_catch(interp, body)? {
        Ok(value) => Ok(value),
        Err(caught) if matches(&caught.exc) => Err(caught
            .handle_then_reraise(interp, |interp, exc| {
                cleanup(interp).map_err(|err| chain_context(interp, err, exc))
            })),
        Err(caught) => Err(caught.reraise()),
    }
}

/// `a, b = value`.
pub(super) fn unpack2(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value)> {
    if let ValueKind::Tuple(items) = value.kind()
        && let [a, b] = items
    {
        return Ok((a.clone(), b.clone()));
    }
    let items = interp.collect_iterable(value)?;
    match <[Value; 2]>::try_from(items) {
        Ok([a, b]) => Ok((a, b)),
        Err(items) if items.len() > 2 => Err(value_error("too many values to unpack (expected 2)")),
        Err(items) => Err(value_error(format!(
            "not enough values to unpack (expected 2, got {})",
            items.len()
        ))),
    }
}

/// `try: body finally: cleanup()`.
pub(super) fn try_finally<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
    cleanup: impl FnOnce(&mut Interpreter) -> Result<()>,
) -> Result<T> {
    match try_catch(interp, body)? {
        Ok(value) => {
            cleanup(interp)?;
            Ok(value)
        }
        Err(caught) => Err(caught.handle_then_reraise(interp, |interp, exc| {
            cleanup(interp).map_err(|err| chain_context(interp, err, exc))
        })),
    }
}

/// `raise error from cause`.
pub(super) fn raise_from(interp: &mut Interpreter, error: PyError, cause: &Value) -> PyError {
    let exception = match interp.materialize_pyerror(error) {
        Ok(exception) => exception,
        Err(error) => return error,
    };
    for (name, value) in [
        ("__cause__", cause.clone()),
        ("__suppress_context__", Value::bool_(true)),
    ] {
        if let Err(error) = interp.assign_attr(exception.clone(), name, value) {
            return error;
        }
    }
    PyError::raised(exception)
}

/// `raise error from None`.
pub(super) fn raise_from_none(interp: &mut Interpreter, error: PyError) -> PyError {
    let exception = match interp.materialize_pyerror(error) {
        Ok(exception) => exception,
        Err(error) => return error,
    };
    for (name, value) in [
        ("__cause__", Value::none()),
        ("__suppress_context__", Value::bool_(true)),
    ] {
        if let Err(error) = interp.assign_attr(exception.clone(), name, value) {
            return error;
        }
    }
    PyError::raised(exception)
}

/// `TypeError(msg)`.
pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

/// `ValueError(msg)`.
pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

/// `class.__doc__` from an optional docstring.
pub(super) fn doc(text: Option<&'static str>) -> Value {
    text.map_or_else(Value::none, Value::string)
}
