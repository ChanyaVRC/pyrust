//! Python operations shared by the native `email._parseaddr` and
//! `email.utils` ports.
//!
//! Both sources are plain Python, so every operation keeps its Python
//! meaning for arbitrary operands: exact `str` values take a native fast path
//! and anything else goes through the interpreter's protocols (`len`, `[]`,
//! `in`, `==`, `%`, `str.join`, method calls), which raise CPython's own
//! errors.

use std::borrow::Cow;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

pub(crate) use crate::builtin_modules::bz2::support::{call, call_kw, method, truthy, try_except};
pub(crate) use crate::builtin_modules::threading::args::{Sig, bind, sig};

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// A Python `str` value.
pub(crate) fn s(text: &str) -> Value {
    Value::string(text)
}

/// The text of an exact `str` or a `str` subclass instance, borrowed when the
/// value is an exact `str`.
pub(crate) fn text_of(value: &Value) -> Option<Cow<'_, str>> {
    if let Some(text) = value.as_str() {
        return Some(Cow::Borrowed(text));
    }
    crate::builtin_modules::bz2::support::str_text(value).map(Cow::Owned)
}

/// `(a, b, ...)`.
pub(crate) fn tuple(items: Vec<Value>) -> Value {
    Value::tuple(items)
}

/// `[a, b, ...]`.
pub(crate) fn list(items: Vec<Value>) -> Value {
    Value::list(items)
}

/// The Python type name of `value`, as error messages spell it.
pub(crate) fn type_name(value: &Value) -> Cow<'static, str> {
    pyrust_core::builtin_type_name(value)
}

pub(crate) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(crate) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

// ---------------------------------------------------------------------------
// Calls and lookups
// ---------------------------------------------------------------------------

/// `module.name`, with `module` imported (or found in `sys.modules`).
pub(crate) fn module_attr(interp: &mut Interpreter, module: &str, name: &str) -> Result<Value> {
    let module = interp.load_module(module)?;
    interp.get_attr(&module, name)
}

/// `builtins.<name>(*args)`.
pub(crate) fn call_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let function = module_attr(interp, "builtins", name)?;
    call(interp, function, args)
}

// ---------------------------------------------------------------------------
// Operators
// ---------------------------------------------------------------------------

/// `a <op> b`.
pub(crate) fn binop(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `bool(a <op> b)`.
pub(crate) fn test(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<bool> {
    let result = binop(interp, a, op, b)?;
    truthy(interp, &result)
}

/// `obj[key]`.
pub(crate) fn getitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key.clone())
}

/// `obj[index]`.
pub(crate) fn item(interp: &mut Interpreter, obj: &Value, index: i64) -> Result<Value> {
    getitem(interp, obj, &Value::int(index))
}

/// `obj[start:stop]`.
pub(crate) fn slice(
    interp: &mut Interpreter,
    obj: &Value,
    start: Option<i64>,
    stop: Option<i64>,
) -> Result<Value> {
    let bound = |n: Option<i64>| n.map_or_else(Value::none, Value::int);
    let key = call_builtin(interp, "slice", &[bound(start), bound(stop)])?;
    getitem(interp, obj, &key)
}

/// `len(obj)`.
pub(crate) fn length(interp: &mut Interpreter, obj: &Value) -> Result<i64> {
    let len = call_builtin(interp, "len", std::slice::from_ref(obj))?;
    Ok(len.as_int().unwrap_or(i64::MAX))
}

/// `str(obj)`.
pub(crate) fn to_str(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    if obj.as_str().is_some() {
        return Ok(obj.clone());
    }
    call_builtin(interp, "str", std::slice::from_ref(obj))
}

/// `fmt % (args...)`, the `%`-formatting of the source.
pub(crate) fn percent(interp: &mut Interpreter, fmt: &str, args: Vec<Value>) -> Result<Value> {
    binop(interp, &s(fmt), BinaryOp::Mod, &tuple(args))
}

/// `a, b, ... = value` with `n` targets.
pub(crate) fn unpack(interp: &mut Interpreter, value: &Value, n: usize) -> Result<Vec<Value>> {
    interp.unpack_exact_values(value, n)
}

/// `sep.join(items)` over items that should all be `str`.
pub(crate) fn join(interp: &mut Interpreter, sep: &str, items: &[Value]) -> Result<Value> {
    let mut out = String::new();
    for (i, piece) in items.iter().enumerate() {
        let Some(text) = piece.as_str() else {
            // Non-exact `str` items: let `str.join` decide (it accepts `str`
            // subclasses and raises CPython's error for anything else).
            return method(interp, &s(sep), "join", &[list(items.to_vec())]);
        };
        if i > 0 {
            out.push_str(sep);
        }
        out.push_str(text);
    }
    Ok(Value::string(out))
}

/// `sep.join(iterable)` for an arbitrary Python iterable.
pub(crate) fn join_value(interp: &mut Interpreter, sep: &str, iterable: &Value) -> Result<Value> {
    if let Some(items) = iterable.as_list() {
        let items = items.clone();
        return join(interp, sep, &items);
    }
    method(interp, &s(sep), "join", std::slice::from_ref(iterable))
}

/// `a + b` for two values that are normally `str`.
pub(crate) fn concat(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        let mut out = String::with_capacity(x.len() + y.len());
        out.push_str(x);
        out.push_str(y);
        return Ok(Value::string(out));
    }
    binop(interp, a, BinaryOp::Add, b)
}

/// `iter(iterable)`, for a live `for x in iterable:` loop.
pub(crate) fn iterate(interp: &mut Interpreter, iterable: &Value) -> Result<Value> {
    crate::interpreter::make_iterator(interp, iterable)
}

/// The next item of an iterator from [`iterate`], `None` when exhausted.
pub(crate) fn next_item(interp: &mut Interpreter, iterator: &Value) -> Result<Option<Value>> {
    let sentinel = list(Vec::new());
    let value = interp.call_next(iterator, Some(sentinel.clone()))?;
    Ok((!value.is_identical_to(&sentinel)).then_some(value))
}

/// `container.append(value)`.
pub(crate) fn append(interp: &mut Interpreter, container: &Value, value: Value) -> Result<()> {
    if container.is_list() {
        container.list_push(value)?;
        return Ok(());
    }
    method(interp, container, "append", &[value])?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

/// The code points of `text` (lone surrogates included) with their byte
/// offsets.
pub(crate) fn code_points(text: &str) -> impl Iterator<Item = (usize, usize, u32)> + '_ {
    let mut offset = 0;
    std::iter::from_fn(move || {
        let start = offset;
        let (cp, next) = pyrust_core::cesu8_next_codepoint(text, start)?;
        offset = next;
        Some((start, next, cp))
    })
}

/// Python's `str.split()` (runs of whitespace).
pub(crate) fn split_whitespace(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start: Option<usize> = None;
    for (begin, _, cp) in code_points(text) {
        if pyrust_builtins::string::is_python_space_cp(cp) {
            if let Some(from) = start.take() {
                parts.push(&text[from..begin]);
            }
        } else if start.is_none() {
            start = Some(begin);
        }
    }
    if let Some(from) = start {
        parts.push(&text[from..]);
    }
    parts
}

/// `not text.strip()`: `text` is empty or all whitespace.
pub(crate) fn is_blank(text: &str) -> bool {
    code_points(text).all(|(_, _, cp)| pyrust_builtins::string::is_python_space_cp(cp))
}

/// Python's `str.lower()`.
pub(crate) fn lower(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        if text.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(text.to_ascii_lowercase())
        } else {
            Cow::Borrowed(text)
        }
    } else {
        Cow::Owned(pyrust_builtins::string::unicode_lower(text))
    }
}

/// Python's `str.upper()`.
pub(crate) fn upper(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        if text.bytes().any(|b| b.is_ascii_lowercase()) {
            Cow::Owned(text.to_ascii_uppercase())
        } else {
            Cow::Borrowed(text)
        }
    } else {
        Cow::Owned(pyrust_builtins::string::unicode_upper(text))
    }
}

/// Python's `quote(str)`: backslashes and double quotes become quoted pairs.
pub(crate) fn quote_text(text: &str) -> String {
    // Only the ASCII bytes `\` and `"` are escaped, so the text is spliced at
    // those bytes (never inside a multi-byte sequence or a lone surrogate).
    let mut out = String::with_capacity(text.len() + 8);
    let mut last = 0;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\\' || b == b'"' {
            out.push_str(&text[last..i]);
            out.push('\\');
            last = i;
        }
    }
    out.push_str(&text[last..]);
    out
}
