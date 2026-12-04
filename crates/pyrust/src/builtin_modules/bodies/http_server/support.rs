//! Module state and the Python-level operations the `http.server` port is
//! written in.
//!
//! As in `Lib/http/server.py`, the methods read the module globals
//! (`HTTPStatus`, `http`, `html`, `email`, `os`, `sys`, `time`, `urllib`,
//! `posixpath`, `mimetypes`, `shutil`, `io`, `datetime`, `copy`, `select`,
//! `socket`, `socketserver`, `_url_collapse_path`, `nobody_uid`,
//! `executable`, ...) when they run, and call each other through the
//! instance, so patched globals and subclasses that override a hook
//! (`log_message`, `send_header`, `translate_path`, `do_GET`, ...) behave as
//! in CPython.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::threading::support::try_catch;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, class_is_subclass_of};
use crate::value::{PyClass, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, method, repr_of, truthy,
};

/// What the methods need besides the module globals.
pub(super) struct State {
    pub(super) module: Rc<RefCell<PyModule>>,
    /// The `HandlerClass=BaseHTTPRequestHandler` and
    /// `ServerClass=ThreadingHTTPServer` defaults of `test()`, bound when the
    /// `def` ran.
    pub(super) test_defaults: (Value, Value),
    /// The `DualStackServer(ThreadingHTTPServer)` class of the
    /// `python -m http.server` block (not a module attribute).
    pub(super) dual_stack_server: Value,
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
            .ok_or_else(|| PyError::runtime("http.server: module is not initialised".into()))
    })
}

/// The module object (for `global nobody`).
pub(super) fn module() -> Result<Rc<RefCell<PyModule>>> {
    with_state(|state| Rc::clone(&state.module))
}

/// The defaults of `test(HandlerClass=..., ServerClass=...)`.
pub(super) fn test_defaults() -> Result<(Value, Value)> {
    with_state(|state| state.test_defaults.clone())
}

/// The `DualStackServer` class `python -m http.server` serves with.
pub(super) fn dual_stack_server() -> Result<Value> {
    with_state(|state| state.dual_stack_server.clone())
}

/// A global of the `http.server` module, read when the source reads it
/// (falling back to `builtins`, as a global name lookup does).
pub(super) fn global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = module()?;
    let value = module.borrow().get_attr_value(name);
    match value {
        Some(value) => Ok(value),
        None => {
            let builtins = interp.load_module("builtins")?;
            match getattr_opt(interp, &builtins, name)? {
                Some(value) => Ok(value),
                None => Err(PyError::named(
                    "NameError",
                    format!("name '{name}' is not defined"),
                )),
            }
        }
    }
}

/// `module_global.a.b...` (`http.client.parse_headers`, `os.path.isdir`).
pub(super) fn global_path(interp: &mut Interpreter, path: &[&str]) -> Result<Value> {
    let (first, rest) = path
        .split_first()
        .ok_or_else(|| PyError::runtime("http.server: empty global path".into()))?;
    let mut value = global(interp, first)?;
    for name in rest {
        value = interp.get_attr(&value, name)?;
    }
    Ok(value)
}

/// `module_global.a.b(*pos)`.
pub(super) fn call_global(interp: &mut Interpreter, path: &[&str], pos: &[Value]) -> Result<Value> {
    let callee = global_path(interp, path)?;
    call(interp, callee, pos)
}

/// `module_global.a.b(*pos, **kw)`.
pub(super) fn call_global_kw(
    interp: &mut Interpreter,
    path: &[&str],
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = global_path(interp, path)?;
    call_kw(interp, callee, pos, kw)
}

/// `HTTPStatus.<name>`.
pub(super) fn status(interp: &mut Interpreter, name: &str) -> Result<Value> {
    global_path(interp, &["HTTPStatus", name])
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

/// `hasattr(target, name)`.
pub(super) fn hasattr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<bool> {
    Ok(getattr_opt(interp, target, name)?.is_some())
}

/// A builtin of the `builtins` module (`str`, `isinstance`, `print`, ...).
pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, pos: &[Value]) -> Result<Value> {
    let callee = builtin(interp, name)?;
    call(interp, callee, pos)
}

/// `callee(*args, **kwargs)` with already-expanded arguments.
pub(super) fn call_expanded(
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

/// `isinstance(value, class)`.
pub(super) fn isinstance(interp: &mut Interpreter, value: &Value, class: &Value) -> Result<bool> {
    let result = call_builtin(interp, "isinstance", &[value.clone(), class.clone()])?;
    truthy(interp, &result)
}

/// `str(value)`.
pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    match value.kind() {
        ValueKind::Str(_) => Ok(value.clone()),
        ValueKind::Int(n) => Ok(Value::string(n.to_string())),
        _ => call_builtin(interp, "str", std::slice::from_ref(value)),
    }
}

/// `len(value)`.
pub(super) fn len_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let ValueKind::Bytes(bytes) = value.kind() {
        return Ok(Value::int(bytes.len() as i64));
    }
    call_builtin(interp, "len", std::slice::from_ref(value))
}

/// `obj[key]`.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key)
}

/// `obj[key] = value`.
pub(super) fn setitem(
    interp: &mut Interpreter,
    obj: &Value,
    key: &str,
    value: Value,
) -> Result<()> {
    crate::builtin_modules::operator::setitem_value(interp, obj.clone(), Value::string(key), value)
}

/// `obj[start:end]`.
pub(super) fn slice(
    interp: &mut Interpreter,
    obj: &Value,
    start: Option<Value>,
    end: Option<Value>,
) -> Result<Value> {
    let bounds = call_builtin(
        interp,
        "slice",
        &[
            start.unwrap_or_else(Value::none),
            end.unwrap_or_else(Value::none),
        ],
    )?;
    getitem(interp, obj, bounds)
}

/// `a <op> b`.
pub(super) fn binary(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `a + b`.
pub(super) fn add(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    if let (ValueKind::Str(x), ValueKind::Str(y)) = (a.kind(), b.kind()) {
        let mut joined = String::with_capacity(x.len() + y.len());
        joined.push_str(x);
        joined.push_str(y);
        return Ok(Value::string(joined));
    }
    binary(interp, a, BinaryOp::Add, b)
}

/// `a <op> b` as a truth value.
pub(super) fn compare(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<bool> {
    crate::builtin_modules::bz2::support::compare(interp, a, op, b)
}

/// `value == text` for a `str` literal.
pub(super) fn eq_str(interp: &mut Interpreter, value: &Value, text: &str) -> Result<bool> {
    match value.kind() {
        ValueKind::Str(s) => Ok(s == text),
        _ => compare(interp, value, BinaryOp::Eq, &Value::string(text)),
    }
}

/// `value != text` for a `str` literal.
pub(super) fn ne_str(interp: &mut Interpreter, value: &Value, text: &str) -> Result<bool> {
    match value.kind() {
        ValueKind::Str(s) => Ok(s != text),
        _ => compare(interp, value, BinaryOp::Ne, &Value::string(text)),
    }
}

/// `value >= text` for a `str` literal (`self.protocol_version >= "HTTP/1.1"`).
pub(super) fn ge_str(interp: &mut Interpreter, value: &Value, text: &str) -> Result<bool> {
    match value.kind() {
        ValueKind::Str(s) => Ok(s >= text),
        _ => compare(interp, value, BinaryOp::Ge, &Value::string(text)),
    }
}

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, item: &Value, container: &Value) -> Result<bool> {
    compare(interp, item, BinaryOp::In, container)
}

/// `item in (a, b, ...)`: identity first, then `==`, as a tuple's
/// `__contains__` does.
pub(super) fn in_values(interp: &mut Interpreter, item: &Value, values: &[Value]) -> Result<bool> {
    for value in values {
        if value.is_identical_to(item) || compare(interp, value, BinaryOp::Eq, item)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `fmt % args` (a tuple of arguments).
pub(super) fn percent(interp: &mut Interpreter, fmt: &Value, args: Vec<Value>) -> Result<Value> {
    binary(interp, fmt, BinaryOp::Mod, &Value::tuple(args))
}

/// `"literal" % (args...)`.
pub(super) fn percent_str(interp: &mut Interpreter, fmt: &str, args: Vec<Value>) -> Result<Value> {
    percent(interp, &Value::string(fmt), args)
}

/// `value.lower()`.
pub(super) fn lower(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    method(interp, value, "lower", &[])
}

/// `value.startswith(prefix)` / `value.endswith(suffix)`.
pub(super) fn affix(
    interp: &mut Interpreter,
    value: &Value,
    name: &str,
    affix: &str,
) -> Result<bool> {
    if let ValueKind::Str(s) = value.kind() {
        return Ok(match name {
            "startswith" => s.starts_with(affix),
            _ => s.ends_with(affix),
        });
    }
    let result = method(interp, value, name, &[Value::string(affix)])?;
    truthy(interp, &result)
}

/// `a, b = value`.
pub(super) fn unpack(interp: &mut Interpreter, value: &Value, n: usize) -> Result<Vec<Value>> {
    if let ValueKind::Tuple(items) = value.kind()
        && items.len() == n
    {
        return Ok(items.to_vec());
    }
    let items = match try_catch(interp, |interp| interp.collect_iterable(value))? {
        Ok(items) => items,
        Err(caught) if caught.is("TypeError") => {
            caught.leave();
            return Err(PyError::named(
                "TypeError",
                format!(
                    "cannot unpack non-iterable {} object",
                    crate::interpreter::value_type_name_str(value)
                ),
            ));
        }
        Err(caught) => return Err(caught.reraise()),
    };
    if items.len() > n {
        return Err(PyError::named(
            "ValueError",
            format!("too many values to unpack (expected {n})"),
        ));
    }
    if items.len() < n {
        return Err(PyError::named(
            "ValueError",
            format!(
                "not enough values to unpack (expected {n}, got {})",
                items.len()
            ),
        ));
    }
    Ok(items)
}

/// `a, b = value`.
pub(super) fn unpack2(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value)> {
    let mut items = unpack(interp, value, 2)?.into_iter();
    let first = items.next().unwrap_or_else(Value::none);
    let second = items.next().unwrap_or_else(Value::none);
    Ok((first, second))
}

// ---------------------------------------------------------------------------
// Exceptions
// ---------------------------------------------------------------------------

/// The class object of an exception value.
fn exc_class(exc: &Value) -> Option<Rc<RefCell<PyClass>>> {
    match exc.kind() {
        ValueKind::PyInstance(instance) => Some(Rc::clone(&instance.borrow().class)),
        _ => None,
    }
}

/// Whether the caught exception `exc` is an instance of `class` (an
/// exception class value, `http.client.LineTooLong`).
pub(super) fn exc_is(exc: &Value, class: &Value) -> bool {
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

/// Run `body`; when it raises an exception `matches` accepts, run `handler`
/// as the `except` clause (so an exception it raises gets the caught one as
/// `__context__`).  Other exceptions propagate unchanged.
pub(super) fn try_except<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
    matches: impl FnOnce(&mut Interpreter, &Value) -> Result<bool>,
    handler: impl FnOnce(&mut Interpreter, &Value) -> Result<T>,
) -> Result<T> {
    match try_catch(interp, body)? {
        Ok(value) => Ok(value),
        Err(caught) => {
            if !matches(interp, &caught.exc)? {
                return Err(caught.reraise());
            }
            caught.handle(interp, |interp, exc| {
                handler(interp, exc).map_err(|err| chain_context(interp, err, exc))
            })
        }
    }
}

/// `try: body except <builtin names>: pass` — `Ok(None)` when one of the
/// named builtin exceptions was swallowed.
pub(super) fn try_except_pass<T>(
    interp: &mut Interpreter,
    names: &[&str],
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<Option<T>> {
    match try_catch(interp, body)? {
        Ok(value) => Ok(Some(value)),
        Err(caught) if names.iter().any(|name| caught.is(name)) => {
            caught.leave();
            Ok(None)
        }
        Err(caught) => Err(caught.reraise()),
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

/// `try: body except: cleanup(); raise`.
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
