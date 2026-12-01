//! Module state and Python-level helper operations for `urllib.request`.
//!
//! Per-interpreter state (`_opener`, `_url_tempfiles`, cached host/ftp/header
//! helpers, default timeout, private callable classes, and the live module
//! handle) lives in `gil_local!` so multiple interpreters stay completely
//! isolated.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::Sig;
use crate::builtin_modules::threading::support::try_catch;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, class_is_subclass_of};
use crate::value::{PyClass, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, method, repr_of, truthy,
};

/// Shorthand for a plain Python `def` signature without `*args`/`**kwargs`.
pub(super) const fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

/// Per-interpreter state for `urllib.request`.
pub(super) struct State {
    pub(super) module: Rc<RefCell<PyModule>>,
    /// `socket._GLOBAL_DEFAULT_TIMEOUT` captured at module import time.
    pub(super) default_timeout: Value,
    /// Per-interpreter `_opener` (kept in sync with module `_opener`).
    pub(super) opener: Option<Value>,
    /// Per-interpreter `_url_tempfiles` list (shared with module `_url_tempfiles`).
    pub(super) url_tempfiles: Value,
    /// Cached `localhost()` IP string.
    pub(super) localhost: Option<Value>,
    /// Cached `thishost()` IP tuple.
    pub(super) thishost: Option<Value>,
    /// Cached `ftperrors()` tuple.
    pub(super) ftperrors: Option<Value>,
    /// Cached `noheaders()` empty Message.
    pub(super) noheaders: Option<Value>,
    /// Private callable classes (not exported in module namespace).
    pub(super) proxy_open_cls: Value,
    pub(super) realm_iter_cls: Value,
    pub(super) digest_hash_cls: Value,
    pub(super) digest_kd_cls: Value,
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
            .ok_or_else(|| PyError::runtime("urllib.request: module is not initialised".into()))
    })
}

fn with_state_mut<R>(f: impl FnOnce(&mut State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(f)
            .ok_or_else(|| PyError::runtime("urllib.request: module is not initialised".into()))
    })
}

pub(super) fn module() -> Result<Rc<RefCell<PyModule>>> {
    with_state(|s| Rc::clone(&s.module))
}

pub(super) fn default_timeout() -> Result<Value> {
    with_state(|s| s.default_timeout.clone())
}

pub(super) fn get_opener() -> Result<Option<Value>> {
    // Prefer module global if user explicitly mutated `urllib.request._opener`,
    // falling back to our gil_local slot.
    let mod_rc = module()?;
    if let Some(val) = mod_rc.borrow().get_attr_value("_opener") {
        if val.is_none() {
            return Ok(None);
        }
        return Ok(Some(val));
    }
    with_state(|s| s.opener.clone())
}

pub(super) fn set_opener(opener: Option<Value>) -> Result<()> {
    let val = opener.clone().unwrap_or_else(Value::none);
    with_state_mut(|s| {
        s.opener = opener;
    })?;
    set_global("_opener", val)
}

pub(super) fn url_tempfiles() -> Result<Value> {
    let mod_rc = module()?;
    if let Some(val) = mod_rc.borrow().get_attr_value("_url_tempfiles") {
        return Ok(val);
    }
    with_state(|s| s.url_tempfiles.clone())
}

pub(super) fn get_cached_localhost() -> Result<Option<Value>> {
    let mod_rc = module()?;
    if let Some(val) = mod_rc.borrow().get_attr_value("_localhost") {
        return Ok((!val.is_none()).then_some(val));
    }
    with_state(|s| s.localhost.clone())
}

pub(super) fn set_cached_localhost(val: Value) -> Result<()> {
    with_state_mut(|s| s.localhost = Some(val.clone()))?;
    set_global("_localhost", val)
}

pub(super) fn get_cached_thishost() -> Result<Option<Value>> {
    let mod_rc = module()?;
    if let Some(val) = mod_rc.borrow().get_attr_value("_thishost") {
        return Ok((!val.is_none()).then_some(val));
    }
    with_state(|s| s.thishost.clone())
}

pub(super) fn set_cached_thishost(val: Value) -> Result<()> {
    with_state_mut(|s| s.thishost = Some(val.clone()))?;
    set_global("_thishost", val)
}

pub(super) fn get_cached_ftperrors() -> Result<Option<Value>> {
    let mod_rc = module()?;
    if let Some(val) = mod_rc.borrow().get_attr_value("_ftperrors") {
        return Ok((!val.is_none()).then_some(val));
    }
    with_state(|s| s.ftperrors.clone())
}

pub(super) fn set_cached_ftperrors(val: Value) -> Result<()> {
    with_state_mut(|s| s.ftperrors = Some(val.clone()))?;
    set_global("_ftperrors", val)
}

pub(super) fn get_cached_noheaders() -> Result<Option<Value>> {
    let mod_rc = module()?;
    if let Some(val) = mod_rc.borrow().get_attr_value("_noheaders") {
        return Ok((!val.is_none()).then_some(val));
    }
    with_state(|s| s.noheaders.clone())
}

pub(super) fn set_cached_noheaders(val: Value) -> Result<()> {
    with_state_mut(|s| s.noheaders = Some(val.clone()))?;
    set_global("_noheaders", val)
}

pub(super) fn proxy_open_cls() -> Result<Value> {
    with_state(|s| s.proxy_open_cls.clone())
}

pub(super) fn realm_iter_cls() -> Result<Value> {
    with_state(|s| s.realm_iter_cls.clone())
}

pub(super) fn digest_hash_cls() -> Result<Value> {
    with_state(|s| s.digest_hash_cls.clone())
}

pub(super) fn digest_kd_cls() -> Result<Value> {
    with_state(|s| s.digest_kd_cls.clone())
}

/// Read a module global (falling back to `builtins`).
pub(super) fn global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let mod_rc = module()?;
    if let Some(val) = mod_rc.borrow().get_attr_value(name) {
        return Ok(val);
    }
    let builtins = interp.load_module("builtins")?;
    match getattr_opt(interp, &builtins, name)? {
        Some(value) => Ok(value),
        None => Err(PyError::named(
            "NameError",
            format!("name '{name}' is not defined"),
        )),
    }
}

/// Set a module global.
pub(super) fn set_global(name: &str, value: Value) -> Result<()> {
    let mod_rc = module()?;
    mod_rc.borrow_mut().insert_attr(name.to_string(), value);
    Ok(())
}

/// Traverse a dotted path starting from a module global.
pub(super) fn global_path(interp: &mut Interpreter, path: &[&str]) -> Result<Value> {
    let (first, rest) = path
        .split_first()
        .ok_or_else(|| PyError::runtime("urllib.request: empty global path".into()))?;
    let mut value = global(interp, first)?;
    for name in rest {
        value = interp.get_attr(&value, name)?;
    }
    Ok(value)
}

pub(super) fn call_global(interp: &mut Interpreter, path: &[&str], pos: &[Value]) -> Result<Value> {
    let callee = global_path(interp, path)?;
    call(interp, callee, pos)
}

pub(super) fn call_global_kw(
    interp: &mut Interpreter,
    path: &[&str],
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = global_path(interp, path)?;
    call_kw(interp, callee, pos, kw)
}

// ---------------------------------------------------------------------------
// Attributes, calls, and builtins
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

pub(super) fn hasattr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<bool> {
    Ok(getattr_opt(interp, target, name)?.is_some())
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

pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, pos: &[Value]) -> Result<Value> {
    let callee = builtin(interp, name)?;
    call(interp, callee, pos)
}

pub(super) fn isinstance(interp: &mut Interpreter, value: &Value, class: &Value) -> Result<bool> {
    let result = call_builtin(interp, "isinstance", &[value.clone(), class.clone()])?;
    truthy(interp, &result)
}

pub(super) fn issubclass(interp: &mut Interpreter, sub: &Value, class: &Value) -> Result<bool> {
    let result = call_builtin(interp, "issubclass", &[sub.clone(), class.clone()])?;
    truthy(interp, &result)
}

pub(super) fn is_str(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if matches!(value.kind(), ValueKind::Str(_)) {
        return Ok(true);
    }
    let str_cls = builtin(interp, "str")?;
    isinstance(interp, value, &str_cls)
}

pub(super) fn is_type(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if matches!(value.kind(), ValueKind::PyClass(_)) {
        return Ok(true);
    }
    let type_cls = builtin(interp, "type")?;
    isinstance(interp, value, &type_cls)
}

pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    match value.kind() {
        ValueKind::Str(_) => Ok(value.clone()),
        ValueKind::Int(n) => Ok(Value::string(n.to_string())),
        _ => call_builtin(interp, "str", std::slice::from_ref(value)),
    }
}

pub(super) fn len_of(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    if let ValueKind::Bytes(b) = value.kind() {
        return Ok(b.len() as i64);
    }
    let v = call_builtin(interp, "len", std::slice::from_ref(value))?;
    match v.kind() {
        ValueKind::Int(n) => Ok(n),
        _ => Ok(0),
    }
}

pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key)
}

pub(super) fn setitem(
    interp: &mut Interpreter,
    obj: &Value,
    key: Value,
    value: Value,
) -> Result<()> {
    crate::builtin_modules::operator::setitem_value(interp, obj.clone(), key, value)
}

pub(super) fn delitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<()> {
    crate::builtin_modules::operator::delitem_value(interp, obj.clone(), key)
}

pub(super) fn binary(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

pub(super) fn compare(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<bool> {
    crate::builtin_modules::bz2::support::compare(interp, a, op, b)
}

pub(super) fn contains(interp: &mut Interpreter, item: &Value, container: &Value) -> Result<bool> {
    compare(interp, item, BinaryOp::In, container)
}

pub(super) fn falsy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    Ok(!truthy(interp, value)?)
}

pub(super) fn percent_str(interp: &mut Interpreter, fmt: &str, args: Value) -> Result<Value> {
    binary(interp, &Value::string(fmt), BinaryOp::Mod, &args)
}

pub(super) fn eq_str(interp: &mut Interpreter, value: &Value, text: &str) -> Result<bool> {
    match value.kind() {
        ValueKind::Str(s) => Ok(s == text),
        _ => compare(interp, value, BinaryOp::Eq, &Value::string(text)),
    }
}

pub(super) fn unpack2(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value)> {
    if let ValueKind::Tuple(items) = value.kind()
        && let [a, b] = items
    {
        return Ok((a.clone(), b.clone()));
    }
    let items = interp.collect_iterable(value)?;
    match <[Value; 2]>::try_from(items) {
        Ok([a, b]) => Ok((a, b)),
        Err(items) if items.len() > 2 => Err(PyError::named(
            "ValueError",
            "too many values to unpack (expected 2)".to_string(),
        )),
        Err(items) => Err(PyError::named(
            "ValueError",
            format!(
                "not enough values to unpack (expected 2, got {})",
                items.len()
            ),
        )),
    }
}

pub(super) fn unpack_n(interp: &mut Interpreter, value: &Value, n: usize) -> Result<Vec<Value>> {
    if let ValueKind::Tuple(items) = value.kind()
        && items.len() == n
    {
        return Ok(items.to_vec());
    }
    let items = interp.collect_iterable(value)?;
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

/// `super(<class_name>, self).<method>`.
pub(super) fn super_method(
    interp: &mut Interpreter,
    class_name: &str,
    self_val: &Value,
    method_name: &str,
) -> Result<Value> {
    let class = global(interp, class_name)?;
    let (ValueKind::PyClass(class_rc), ValueKind::PyInstance(inst)) =
        (class.kind(), self_val.kind())
    else {
        return Err(PyError::named(
            "TypeError",
            "super(type, obj): obj must be an instance or subtype of type".to_string(),
        ));
    };
    let proxy = Value::super_proxy(Rc::clone(class_rc), Rc::clone(inst));
    interp.get_attr(&proxy, method_name)
}

// ---------------------------------------------------------------------------
// Exceptions
// ---------------------------------------------------------------------------

fn exc_class(exc: &Value) -> Option<Rc<RefCell<PyClass>>> {
    match exc.kind() {
        ValueKind::PyInstance(instance) => Some(Rc::clone(&instance.borrow().class)),
        _ => None,
    }
}

pub(super) fn exc_is(exc: &Value, class: &Value) -> bool {
    let ValueKind::PyClass(class) = class.kind() else {
        return false;
    };
    exc_class(exc).is_some_and(|exc_class| class_is_subclass_of(&exc_class, class))
}

pub(super) fn exc_is_any(interp: &mut Interpreter, exc: &Value, classes: &Value) -> Result<bool> {
    if matches!(classes.kind(), ValueKind::PyClass(_)) {
        return Ok(exc_is(exc, classes));
    }
    if let ValueKind::Tuple(items) = classes.kind() {
        for item in items {
            if exc_is_any(interp, exc, item)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    isinstance(interp, exc, classes)
}

pub(super) fn exc_is_builtin(exc: &Value, name: &str) -> bool {
    let Some(class) = crate::interpreter::lookup_exc_class(name) else {
        return false;
    };
    exc_class(exc).is_some_and(|exc_class| class_is_subclass_of(&exc_class, &class))
}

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

pub(super) fn raise_from(interp: &mut Interpreter, error: PyError, cause: &Value) -> PyError {
    let exception = match interp.materialize_pyerror(error) {
        Ok(exception) => exception,
        Err(error) => return error,
    };
    for (name, value) in [
        ("__cause__", cause.clone()),
        ("__suppress_context__", Value::bool_(true)),
    ] {
        if let Err(err) = interp.assign_attr(exception.clone(), name, value) {
            return err;
        }
    }
    PyError::raised(exception)
}

pub(super) fn raise_global(interp: &mut Interpreter, name: &str, args: &[Value]) -> PyError {
    let class = match global(interp, name) {
        Ok(class) => class,
        Err(err) => return err,
    };
    match call(interp, class, args) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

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

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

pub(super) fn os_error(args: &[Value], interp: &mut Interpreter) -> PyError {
    match call_builtin(interp, "OSError", args) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}
