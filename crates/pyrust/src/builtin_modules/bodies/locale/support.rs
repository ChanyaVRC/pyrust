//! Interpreter plumbing of the native `locale` port: the per-interpreter
//! module state, the module globals the source reads and calls at call time,
//! CPython `def` argument binding, the generic Python operations the source
//! performs on arbitrary objects, and `str` slicing by code point.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Bound, Sig, bind};
use crate::builtin_modules::operator::getitem_value;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str};
use crate::value::{PyKey, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, is_exception, method, str_text, truthy, type_error, value_error,
};

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `locale_alias`, `locale_encoding_alias`, `_override_localeconv` and
//     calls `localeconv`, `normalize`, `_group`, `_localize`, ... through its
//     module namespace at call time, so patching the module (as the test
//     suites do with `_override_localeconv` and `localeconv`) behaves as in
//     CPython.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.
pyrust_core::gil_local! {
    static MODULE: RefCell<Option<Rc<RefCell<PyModule>>>> = const { RefCell::new(None) };
}

pub(super) fn install_state(module: Rc<RefCell<PyModule>>) {
    MODULE.with(|slot| *slot.borrow_mut() = Some(module));
}

/// A global of the `locale` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    MODULE
        .with(|slot| {
            slot.borrow()
                .as_ref()
                .and_then(|module| module.borrow().get_attr_value(name))
        })
        .ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// Whether `value` is the native function registered as `key`
/// (`"locale.normalize"`, `"_locale.setlocale"`).
fn is_native(value: &Value, key: &str) -> bool {
    matches!(value.kind(), ValueKind::BuiltinFunction(name) if name == key)
}

/// `<global name>(*pos, **kw)`: `native` runs directly while the module
/// global still is the native function `key`.
pub(super) fn call_global(
    interp: &mut Interpreter,
    name: &str,
    key: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
    native: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<Value> {
    let callee = global(name)?;
    if is_native(&callee, key) {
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

/// `obj[key]` for a `str` key.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: &str) -> Result<Value> {
    if let Some(found) = obj.as_dict().and_then(|d| {
        (!d.may_have_dynamic_key())
            .then(|| d.get(&PyKey::str_from(key)).cloned())
            .flatten()
    }) {
        return Ok(found);
    }
    getitem_value(interp, obj.clone(), Value::string(key))
}

/// `mapping.get(key, None)` for a `str` key, `None` when it is missing.
pub(super) fn dict_get(interp: &mut Interpreter, mapping: &Value, key: &str) -> Result<Value> {
    if let Some(found) = mapping.as_dict().and_then(|d| {
        (!d.may_have_dynamic_key()).then(|| {
            d.get(&PyKey::str_from(key))
                .cloned()
                .unwrap_or_else(Value::none)
        })
    }) {
        return Ok(found);
    }
    method(interp, mapping, "get", &[Value::string(key), Value::none()])
}

/// `key in container` for a `str` key.
pub(super) fn contains_str(interp: &mut Interpreter, container: &Value, key: &str) -> Result<bool> {
    if let Some(found) = container
        .as_dict()
        .and_then(|d| (!d.may_have_dynamic_key()).then(|| d.contains_key(&PyKey::str_from(key))))
    {
        return Ok(found);
    }
    let result = interp.eval_binary(Value::string(key), BinaryOp::In, container.clone())?;
    truthy(interp, &result)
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

/// `a == b` as a truth value, natively for `int`s.
pub(super) fn equals(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        return Ok(x == y);
    }
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x == y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `a == <int>`.
pub(super) fn equals_int(interp: &mut Interpreter, a: &Value, n: i64) -> Result<bool> {
    equals(interp, a, &Value::int(n))
}

/// `a < b` as a truth value.
pub(super) fn less(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        return Ok(x < y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Lt, b.clone())?;
    truthy(interp, &result)
}

/// `len(value)`.
pub(super) fn len_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let Some(text) = value.as_str() {
        return Ok(Value::int(cp_len(text) as i64));
    }
    call_builtin(interp, "len", std::slice::from_ref(value))
}

/// `sep.join(items)`, natively when everything is a `str`.
pub(super) fn join(interp: &mut Interpreter, sep: &Value, items: &[Value]) -> Result<Value> {
    if let Some(sep_text) = sep.as_str() {
        let texts: Option<Vec<&str>> = items.iter().map(Value::as_str).collect();
        if let Some(texts) = texts {
            return Ok(Value::string(texts.join(sep_text)));
        }
    }
    method(interp, sep, "join", &[Value::list(items.to_vec())])
}

/// `s.replace(old, new)`, natively for `str`s.
pub(super) fn replace(
    interp: &mut Interpreter,
    s: &Value,
    old: &Value,
    new: &Value,
) -> Result<Value> {
    if let (Some(text), Some(from), Some(to)) = (s.as_str(), old.as_str(), new.as_str())
        && !from.is_empty()
    {
        return Ok(Value::string(text.replace(from, to)));
    }
    method(interp, s, "replace", &[old.clone(), new.clone()])
}

/// `str(value)`.
pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let text = call_builtin(interp, "str", std::slice::from_ref(value))?;
    Ok(str_text(&text).unwrap_or_default())
}

/// The text of `value` for an operation the source performs on a `str`
/// (`what`, applied to the object): a `str` gives its text; anything else
/// first goes through that operation generically, so a non-`str` fails with
/// CPython's error, then is rejected as not being a `str`.
pub(super) fn text_or<F>(interp: &mut Interpreter, value: &Value, what: F) -> Result<String>
where
    F: FnOnce(&mut Interpreter, &Value) -> Result<Value>,
{
    if let Some(text) = str_text(value) {
        return Ok(text);
    }
    what(interp, value)?;
    Err(type_error(format!(
        "expected str instance, {} found",
        value_type_name_str(value)
    )))
}

/// The text behind `x in <str>` / `x.method(...)` probes: `'.' in value`.
pub(super) fn probe_contains(interp: &mut Interpreter, value: &Value, item: &str) -> Result<Value> {
    interp.eval_binary(Value::string(item), BinaryOp::In, value.clone())
}

/// `list(iterable)`.
pub(super) fn collect(interp: &mut Interpreter, value: &Value) -> Result<Vec<Value>> {
    if let Some(items) = value.list_with(Vec::clone) {
        return Ok(items);
    }
    if let Some(items) = value.as_tuple() {
        return Ok(items.to_vec());
    }
    interp.collect_iterable(value)
}

/// `a, b = value`.
pub(super) fn unpack2(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value)> {
    if let Some([a, b]) = value.as_tuple() {
        return Ok((a.clone(), b.clone()));
    }
    if matches!(
        value.kind(),
        ValueKind::None | ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::Float(_)
    ) {
        return Err(type_error(format!(
            "cannot unpack non-iterable {} object",
            value_type_name_str(value)
        )));
    }
    let items = collect(interp, value)?;
    match <[Value; 2]>::try_from(items) {
        Ok([a, b]) => Ok((a, b)),
        Err(items) if items.len() < 2 => Err(value_error(format!(
            "not enough values to unpack (expected 2, got {})",
            items.len()
        ))),
        Err(_) => Err(value_error("too many values to unpack (expected 2)")),
    }
}

// ---------------------------------------------------------------------------
// `str` by code point
// ---------------------------------------------------------------------------

/// `len(s)`.
pub(super) fn cp_len(s: &str) -> usize {
    pyrust_core::str_codepoint_count(s)
}

/// The byte offset of code point `index` (`s.len()` at or past the end).
fn cp_offset(s: &str, index: usize) -> usize {
    let mut offset = 0;
    for _ in 0..index {
        match pyrust_core::cesu8_next_codepoint(s, offset) {
            Some((_, next)) => offset = next,
            None => return s.len(),
        }
    }
    offset
}

/// Python's slice bound normalisation for a step of 1.
fn slice_bound(index: i64, len: usize) -> usize {
    let len = len as i64;
    let index = if index < 0 { index + len } else { index };
    index.clamp(0, len) as usize
}

/// `s[start:stop]` (either bound may be omitted, negative bounds count from
/// the end).
pub(super) fn cp_slice(s: &str, start: Option<i64>, stop: Option<i64>) -> String {
    let len = cp_len(s);
    let begin = start.map_or(0, |i| slice_bound(i, len));
    let end = stop.map_or(len, |i| slice_bound(i, len));
    if begin >= end {
        return String::new();
    }
    let from = cp_offset(s, begin);
    let to = from + cp_offset(&s[from..], end - begin);
    s[from..to].to_string()
}

/// `s[index]` as a code point; `IndexError` out of range.
pub(super) fn cp_at(s: &str, index: i64) -> Result<u32> {
    let len = cp_len(s) as i64;
    let index = if index < 0 { index + len } else { index };
    if index < 0 || index >= len {
        return Err(PyError::named("IndexError", "string index out of range"));
    }
    let offset = cp_offset(s, index as usize);
    Ok(pyrust_core::cesu8_next_codepoint(s, offset).map_or(0, |(cp, _)| cp))
}

/// The last code point of `s`, `IndexError` when it is empty (`s[-1]`).
pub(super) fn cp_last(s: &str) -> Result<u32> {
    pyrust_core::cesu8_prev_codepoint(s, s.len())
        .map(|(cp, _)| cp)
        .ok_or_else(|| PyError::named("IndexError", "string index out of range"))
}

// ---------------------------------------------------------------------------
// Exceptions and warnings
// ---------------------------------------------------------------------------

/// `raise <builtin class>(msg) from None` while handling `context`.
pub(super) fn raise_from_none(
    interp: &mut Interpreter,
    class: &str,
    msg: &str,
    context: PyError,
) -> PyError {
    let Some(class) = lookup_exc_class(class) else {
        return PyError::runtime(format!("locale: missing builtin {class}"));
    };
    let exc = crate::interpreter::instantiate_exception(class, vec![Value::string(msg)]);
    if let Ok(context) = interp.materialize_pyerror(context) {
        let _ = interp.assign_attr(exc.clone(), "__context__", context);
    }
    let _ = interp.assign_attr(exc.clone(), "__cause__", Value::none());
    let _ = interp.assign_attr(exc.clone(), "__suppress_context__", Value::bool_(true));
    PyError::raised(exc)
}

/// `warnings.warn(msg, <builtin category>, stacklevel=stacklevel)`.
pub(super) fn warn(
    interp: &mut Interpreter,
    msg: &str,
    category: &str,
    stacklevel: i64,
) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = builtin(interp, category)?;
    call_kw(
        interp,
        warn,
        &[Value::string(msg), category],
        &[("stacklevel", Value::int(stacklevel))],
    )?;
    Ok(())
}

/// `try: f() except <handled>:` — `Ok(Err(error))` when `handles` accepts
/// the raised exception.  A handled exception's captured traceback frames
/// are dropped, as leaving an `except` clause does.
fn try_except_with<T>(
    interp: &mut Interpreter,
    f: impl FnOnce(&mut Interpreter) -> Result<T>,
    handles: impl FnOnce(&mut Interpreter, &PyError) -> bool,
) -> Result<std::result::Result<T, PyError>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match f(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    if !handles(interp, &error) {
        return Err(error);
    }
    pyrust_core::reset_captured_error_frames();
    for frame in saved.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
    Ok(Err(error))
}

/// `try: f() except (TypeError, ValueError):`.
pub(super) fn try_except_type_or_value<T>(
    interp: &mut Interpreter,
    f: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, PyError>> {
    try_except_with(interp, f, |interp, error| {
        is_exception(interp, error, "TypeError") || is_exception(interp, error, "ValueError")
    })
}

/// `try: f() except Error:` with the module global `Error`.
pub(super) fn try_except_locale_error<T>(
    interp: &mut Interpreter,
    f: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, PyError>> {
    let class = match global("Error")?.kind() {
        ValueKind::PyClass(class) => Some(Rc::clone(class)),
        _ => None,
    };
    try_except_with(interp, f, |interp, error| {
        let Some(class) = class else {
            return false;
        };
        let Ok(exc) = interp.materialize_pyerror(error.clone()) else {
            return false;
        };
        let ValueKind::PyInstance(instance) = exc.kind() else {
            return false;
        };
        let exc_class = Rc::clone(&instance.borrow().class);
        crate::interpreter::class_is_subclass_of(&exc_class, &class)
    })
}
