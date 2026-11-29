//! Interpreter plumbing of the native `urllib.parse` port: the
//! per-interpreter module state, the module globals the source reads at call
//! time, CPython `def` argument binding, and the generic Python operations
//! the source performs on arbitrary objects (with native `str` / `bytes`
//! fast paths).

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Bound, Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, builtin_data_backing, value_type_name_str};
use crate::value::{InstanceAttrs, PyClass, PyInstance, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, method, repr_of, truthy, try_except, type_error, value_error,
};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// The result classes of one module generation.
pub(super) struct Classes {
    pub(super) defrag: ClassRc,
    pub(super) split: ClassRc,
    pub(super) parse: ClassRc,
    pub(super) defrag_bytes: ClassRc,
    pub(super) split_bytes: ClassRc,
    pub(super) parse_bytes: ClassRc,
}

/// One imported `urllib.parse` module.
pub(super) struct Generation {
    pub(super) module: Rc<RefCell<PyModule>>,
    pub(super) classes: Classes,
    /// The `functools.lru_cache` wrapper bound as `_byte_quoter_factory`.
    pub(super) quoter_factory: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `uses_netloc`, `uses_params`, `scheme_chars`, `SplitResult`,
//     `urlsplit`, `quote_from_bytes`, ... through its module namespace at call
//     time, so appending to `uses_netloc` or patching a module function
//     behaves as in CPython.  The classes are kept to recognise the module's
//     own result types on the fast paths.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<Generation>>> = const { RefCell::new(None) };
}

pub(super) fn install_state(generation: Generation) {
    STATE.with(|slot| *slot.borrow_mut() = Some(Rc::new(generation)));
}

pub(super) fn generation() -> Result<Rc<Generation>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("urllib.parse: module is not initialised".into()))
}

/// A global of the `urllib.parse` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let generation = generation()?;
    let value = generation.module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// Whether `value` is the native function registered as `key`
/// (`"urllib.parse.urlunsplit"`).
pub(super) fn is_native(value: &Value, key: &str) -> bool {
    matches!(value.kind(), ValueKind::BuiltinFunction(name) if name == key)
}

/// `<global name>(*pos, **kw)`: `native` runs directly while the module
/// global still is the native function `urllib.parse.<name>`.
pub(super) fn call_global(
    interp: &mut Interpreter,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
    native: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<Value> {
    let callee = global(name)?;
    if let ValueKind::BuiltinFunction(key) = callee.kind()
        && key.strip_prefix("urllib.parse.") == Some(name)
    {
        return native(interp);
    }
    call_kw(interp, callee, pos, kw)
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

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

/// Bind `args` to `sig` the way CPython binds a Python `def`'s arguments.
pub(super) fn bind_args(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Bound> {
    bind(sig, args)
}

/// The positional arguments of a `def f(*args)` call; keywords are rejected
/// with CPython's wording.
pub(super) fn var_positional(qualname: &str, args: &[ExpandedCallArg]) -> Result<Vec<Value>> {
    if let Some(name) = args.iter().find_map(|a| a.name.as_deref()) {
        return Err(type_error(format!(
            "{qualname}() got an unexpected keyword argument '{name}'"
        )));
    }
    Ok(args.iter().map(|a| a.value.clone()).collect())
}

// ---------------------------------------------------------------------------
// Type tests
// ---------------------------------------------------------------------------

/// `isinstance(value, str)`.
pub(super) fn is_str(value: &Value) -> bool {
    value.as_str().is_some()
        || builtin_data_backing(value).is_some_and(|backing| backing.as_str().is_some())
}

/// `isinstance(value, bytes)`.
pub(super) fn is_bytes(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::Bytes(_))
        || builtin_data_backing(value)
            .is_some_and(|backing| matches!(backing.kind(), ValueKind::Bytes(_)))
}

/// `isinstance(value, bytearray)`.
pub(super) fn is_bytearray(value: &Value) -> bool {
    pyrust_builtins::bytearray::as_bytearray_rc(value).is_some()
}

/// `isinstance(value, tuple)`.
pub(super) fn is_tuple(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::Tuple(_))
        || builtin_data_backing(value)
            .is_some_and(|backing| matches!(backing.kind(), ValueKind::Tuple(_)))
}

/// The text of a `str` (or `str` subclass instance).
pub(super) fn text_of(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    builtin_data_backing(value).and_then(|backing| backing.as_str().map(str::to_string))
}

/// The data of a `bytes` (or `bytes` subclass instance).
pub(super) fn bytes_of(value: &Value) -> Option<Vec<u8>> {
    if let ValueKind::Bytes(data) = value.kind() {
        return Some(data.as_ref().clone());
    }
    builtin_data_backing(value).and_then(|backing| match backing.kind() {
        ValueKind::Bytes(data) => Some(data.as_ref().clone()),
        _ => None,
    })
}

/// The data of a `bytes` or `bytearray` (or subclass instance).
pub(super) fn bytes_like_of(value: &Value) -> Option<Vec<u8>> {
    bytes_of(value).or_else(|| pyrust_builtins::bytearray::as_bytearray_snapshot(value))
}

/// `type(value).__name__`.
pub(super) fn type_name(value: &Value) -> String {
    value_type_name_str(value).into_owned()
}

// ---------------------------------------------------------------------------
// Generic operations
// ---------------------------------------------------------------------------

/// `builtins.<name>`.
pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `builtins.<name>(*args)`.
pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let callee = builtin(interp, name)?;
    call(interp, callee, args)
}

/// `str(value)` as an exact `str`.
pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let converted = call_builtin(interp, "str", std::slice::from_ref(value))?;
    Ok(text_of(&converted).unwrap_or_default())
}

/// `a + b`, natively for two `str`s.
pub(super) fn add(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        let mut out = String::with_capacity(x.len() + y.len());
        out.push_str(x);
        out.push_str(y);
        return Ok(Value::string(out));
    }
    interp.eval_binary(a.clone(), BinaryOp::Add, b.clone())
}

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let result = interp.eval_binary(item.clone(), BinaryOp::In, container.clone())?;
    truthy(interp, &result)
}

/// `a < b` as a truth value.
pub(super) fn less(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        return Ok(x < y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Lt, b.clone())?;
    truthy(interp, &result)
}

/// `a == b` as a truth value.
pub(super) fn equals(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x == y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `text in seq` for a `str` and a module table such as `uses_netloc`,
/// natively while the table is a `list` / `tuple`.
pub(super) fn in_table(interp: &mut Interpreter, table: &Value, text: &str) -> Result<bool> {
    let native = match table.kind() {
        ValueKind::List(items) => Some(scan_table(&items, text)),
        ValueKind::Tuple(items) => Some(scan_table(items, text)),
        _ => None,
    };
    match native {
        Some(Some(found)) => Ok(found),
        // A non-`str` element: compare through `==`.
        _ => contains(interp, table, &Value::string(text)),
    }
}

/// `Some(found)` when every element up to the match is an exact `str`.
fn scan_table(items: &[Value], text: &str) -> Option<bool> {
    for item in items {
        match item.as_str() {
            Some(entry) if entry == text => return Some(true),
            Some(_) => {}
            None => return None,
        }
    }
    Some(false)
}

/// `iter(value)` collected, with CPython's unpacking error for a
/// non-iterable.
pub(super) fn unpack(
    interp: &mut Interpreter,
    value: &Value,
    expected: usize,
) -> Result<Vec<Value>> {
    let items = match value.kind() {
        ValueKind::Tuple(items) => items.to_vec(),
        _ => match try_except(interp, "TypeError", |interp| interp.collect_iterable(value))? {
            Ok(items) => items,
            Err(error) => {
                if iterable(interp, value)? {
                    return Err(error);
                }
                return Err(type_error(format!(
                    "cannot unpack non-iterable {} object",
                    type_name(value)
                )));
            }
        },
    };
    if items.len() < expected {
        return Err(value_error(format!(
            "not enough values to unpack (expected {expected}, got {})",
            items.len()
        )));
    }
    if items.len() > expected {
        return Err(value_error(format!(
            "too many values to unpack (expected {expected})"
        )));
    }
    Ok(items)
}

/// Whether `iter(value)` succeeds.
fn iterable(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let iter = builtin(interp, "iter")?;
    Ok(try_except(interp, "TypeError", |interp| {
        call(interp, iter, std::slice::from_ref(value))
    })?
    .is_ok())
}

/// `sep.join(items)`, natively when everything is a `str`.
pub(super) fn join(interp: &mut Interpreter, sep: &str, items: Vec<Value>) -> Result<Value> {
    if items.iter().all(|item| item.as_str().is_some()) {
        let mut out = String::new();
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            out.push_str(item.as_str().unwrap_or_default());
        }
        return Ok(Value::string(out));
    }
    method(interp, &Value::string(sep), "join", &[Value::list(items)])
}

/// `exc_class(msg)` raised `from cause`.
pub(super) fn raise_from(interp: &mut Interpreter, error: PyError, cause: PyError) -> PyError {
    let Ok(cause) = interp.materialize_pyerror(cause) else {
        return error;
    };
    let Ok(exception) = interp.materialize_pyerror(error) else {
        return PyError::runtime("urllib.parse: could not build exception".into());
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
        return PyError::runtime("urllib.parse: could not build exception".into());
    };
    let _ = interp.assign_attr(exception.clone(), "__context__", context);
    PyError::raised(exception)
}

/// `warnings.warn(msg, DeprecationWarning, stacklevel=2)` from the source,
/// i.e. a warning attributed to the native function's caller.
pub(super) fn deprecation(interp: &mut Interpreter, msg: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = builtin(interp, "DeprecationWarning")?;
    call_kw(
        interp,
        warn,
        &[Value::string(msg), category],
        &[("stacklevel", Value::int(1))],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

/// `cls(*items)` for one of the module's own named tuple classes, built the
/// way `tuple.__new__(cls, items)` builds it.
pub(super) fn make_result(class: &ClassRc, items: Vec<Value>) -> Value {
    let mut attrs = InstanceAttrs::new();
    attrs.set_builtin_data(Value::tuple(items));
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs,
    })))
}

/// `<global class>(*items)`: built natively while the global is still
/// `native`.
pub(super) fn construct(
    interp: &mut Interpreter,
    name: &str,
    native: &ClassRc,
    items: Vec<Value>,
) -> Result<Value> {
    let class = global(name)?;
    if let ValueKind::PyClass(found) = class.kind()
        && Rc::ptr_eq(found, native)
    {
        return Ok(make_result(native, items));
    }
    call(interp, class, &items)
}

/// The items of a `tuple` or tuple-subclass instance.
pub(super) fn tuple_items(value: &Value) -> Option<Vec<Value>> {
    match value.kind() {
        ValueKind::Tuple(items) => Some(items.to_vec()),
        ValueKind::PyInstance(instance) => {
            let instance = instance.borrow();
            match instance.attrs.builtin_data().map(Value::kind) {
                Some(ValueKind::Tuple(items)) => Some(items.to_vec()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The class of a Python instance.
pub(super) fn class_of(value: &Value) -> Option<ClassRc> {
    match value.kind() {
        ValueKind::PyInstance(instance) => Some(Rc::clone(&instance.borrow().class)),
        _ => None,
    }
}

/// Whether `value`'s class is exactly `class`.
pub(super) fn is_exactly(value: &Value, class: &ClassRc) -> bool {
    class_of(value).is_some_and(|found| Rc::ptr_eq(&found, class))
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

/// `str.lower()`.
pub(super) fn lower(text: &str) -> String {
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        pyrust_builtins::string::unicode_lower(text)
    }
}

/// `s.find(needle, start)` on bytes, as a byte offset.
pub(super) fn find_from(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if start > haystack.len() {
        return None;
    }
    if needle.is_empty() {
        return Some(start);
    }
    haystack[start..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| at + start)
}

/// `s.rfind(needle)` on bytes.
pub(super) fn rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(haystack.len());
    }
    if needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .rev()
        .find(|&at| &haystack[at..at + needle.len()] == needle)
}

/// `s.split(sep)` for a non-empty `sep`, on bytes.
pub(super) fn split_all<'a>(haystack: &'a [u8], sep: &[u8]) -> Vec<&'a [u8]> {
    let mut parts = Vec::new();
    let mut start = 0;
    while let Some(at) = find_from(haystack, sep, start) {
        parts.push(&haystack[start..at]);
        start = at + sep.len();
    }
    parts.push(&haystack[start..]);
    parts
}

/// `s.count(sep)` for a non-empty `sep`, on bytes.
pub(super) fn count(haystack: &[u8], sep: &[u8]) -> usize {
    split_all(haystack, sep).len() - 1
}

/// `s.partition(sep)` on bytes: `(head, found, tail)`.
pub(super) fn partition<'a>(haystack: &'a [u8], sep: &[u8]) -> (&'a [u8], bool, &'a [u8]) {
    match find_from(haystack, sep, 0) {
        Some(at) => (&haystack[..at], true, &haystack[at + sep.len()..]),
        None => (haystack, false, &[]),
    }
}

/// `s.rpartition(sep)` on bytes: `(head, found, tail)`.
pub(super) fn rpartition<'a>(haystack: &'a [u8], sep: &[u8]) -> (&'a [u8], bool, &'a [u8]) {
    match rfind(haystack, sep) {
        Some(at) => (&haystack[..at], true, &haystack[at + sep.len()..]),
        None => (&[], false, haystack),
    }
}

/// A `str` built from bytes cut out of `str`s at ASCII boundaries.
pub(super) fn text(bytes: &[u8]) -> String {
    // SAFETY: every caller cuts and joins `str` data at ASCII bytes only, so
    // the result is still the (CESU-8 surrogate aware) encoding pyrust uses
    // for `str`.
    unsafe { String::from_utf8_unchecked(bytes.to_vec()) }
}

/// `Value::string` of [`text`].
pub(super) fn str_value(bytes: &[u8]) -> Value {
    Value::string(text(bytes))
}
