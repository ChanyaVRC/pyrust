//! Interpreter plumbing shared by the native `_markupbase` and `html.parser`
//! methods: calls, errors, integer positions, attribute and string helpers.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, extract_str_value, is_str_or_str_subclass, value_type_name_str,
};
use crate::value::{PyModule, Value, ValueKind};

pub(crate) fn assertion_error(msg: impl Into<String>) -> PyError {
    PyError::named("AssertionError", msg.into())
}

pub(crate) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

fn positional(pos: &[Value]) -> Vec<ExpandedCallArg> {
    pos.iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect()
}

/// `callee(*pos)`.
pub(crate) fn call(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    interp.call_function_expanded(callee, &positional(pos))
}

/// `target.name(*pos)`.
pub(crate) fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call(interp, callee, pos)
}

/// `builtins.<name>`.
pub(crate) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// A global of `module` (the functions' `__globals__`), read when the source
/// reads it so patching the module behaves as in CPython.
pub(crate) fn global(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

pub(crate) fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    match value.kind() {
        ValueKind::Bool(b) => Ok(b),
        ValueKind::None => Ok(false),
        ValueKind::Int(n) => Ok(n != 0),
        _ => interp.truthy_value(value),
    }
}

/// `self.<name>`.
pub(crate) fn attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    interp.get_attr(this, name)
}

/// `self.<name> = value`.
pub(crate) fn set_attr(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(this.clone(), name, value)
}

/// Bound of the positions the native code computes with: far beyond any
/// string length, and far enough from `i64`'s limits that `i + 9` and the
/// like never overflow.
const POSITION_LIMIT: i64 = 1 << 60;

/// A position returned by Python code (`k = self.parse_starttag(i)`), as the
/// integer the source goes on to compare and index with (saturated to
/// [`POSITION_LIMIT`]).
pub(crate) fn position(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    use num_traits::Signed;
    let clamp = |n: i64| n.clamp(-POSITION_LIMIT, POSITION_LIMIT);
    let saturate = |negative: bool| {
        if negative {
            -POSITION_LIMIT
        } else {
            POSITION_LIMIT
        }
    };
    match value.kind() {
        ValueKind::Int(n) => return Ok(clamp(n)),
        ValueKind::Bool(b) => return Ok(i64::from(b)),
        ValueKind::BigInt(n) => return Ok(saturate(n.is_negative())),
        _ => {}
    }
    let index = interp.value_to_index(value, |v| {
        type_error(format!(
            "'<' not supported between instances of '{}' and 'int'",
            value_type_name_str(v)
        ))
    })?;
    match index.kind() {
        ValueKind::Int(n) => Ok(clamp(n)),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        ValueKind::BigInt(n) => Ok(saturate(n.is_negative())),
        _ => Ok(POSITION_LIMIT),
    }
}

/// The `pos` argument of `pattern.match(rawdata, pos)` when the source passes
/// a caller's `i` straight to `re`: an `int` that fits a C `ssize_t`, with
/// the errors `re` raises otherwise.
pub(crate) fn regex_pos(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    use num_traits::ToPrimitive;
    let overflow = || {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t".to_string(),
        )
    };
    let index = match value.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) => value.clone(),
        _ => interp.value_to_index(value, |v| {
            type_error(format!(
                "'{}' object cannot be interpreted as an integer",
                value_type_name_str(v)
            ))
        })?,
    };
    match index.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) => position(interp, &index),
        ValueKind::BigInt(n) if n.to_i64().is_none() => Err(overflow()),
        _ => position(interp, &index),
    }
}

/// A `(name, j)` pair returned by `self._scan_name(...)`.
pub(crate) fn unpack_pair(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value)> {
    if let ValueKind::Tuple(items) = value.kind()
        && items.len() == 2
    {
        return Ok((items[0].clone(), items[1].clone()));
    }
    let items = interp.collect_iterable(value)?;
    match items.len() {
        2 => Ok((items[0].clone(), items[1].clone())),
        n if n < 2 => Err(PyError::named(
            "ValueError",
            format!("not enough values to unpack (expected 2, got {n})"),
        )),
        _ => Err(PyError::named(
            "ValueError",
            "too many values to unpack (expected 2)".to_string(),
        )),
    }
}

/// The text of a `str` (or `str` subclass) value.
pub(crate) fn str_of(value: &Value) -> Option<String> {
    match value.kind() {
        ValueKind::Str(s) => Some(s.to_string()),
        _ if is_str_or_str_subclass(value) => Some(extract_str_value(value)),
        _ => None,
    }
}

/// `s.lower()` of a `str`.
pub(crate) fn lower(interp: &mut Interpreter, s: &str) -> Result<Value> {
    if s.is_ascii() {
        if !s.bytes().any(|b| b.is_ascii_uppercase()) {
            return Ok(Value::string(s));
        }
        return Ok(Value::string(s.to_ascii_lowercase()));
    }
    call_method(interp, &Value::string(s), "lower", &[])
}

/// `value.lower()` for any object.
pub(crate) fn lower_value(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let Some(s) = value.as_str() {
        return lower(interp, s);
    }
    call_method(interp, value, "lower", &[])
}

/// `repr(s)` of a `str`.
pub(crate) fn repr_str(s: &str) -> String {
    Value::string(s).repr_raw()
}

/// `repr(value)`.
pub(crate) fn repr_value(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(s) = value.as_str() {
        return Ok(repr_str(s));
    }
    if value.is_none() {
        return Ok("None".to_string());
    }
    let text = call(
        interp,
        Value::builtin_function("repr"),
        std::slice::from_ref(value),
    )?;
    Ok(str_of(&text).unwrap_or_default())
}

/// `a != b`, natively for two `str`s.
pub(crate) fn not_equals(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x != y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Ne, b.clone())?;
    truthy(interp, &result)
}

/// `a == b`, natively for two `str`s.
pub(crate) fn equals(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x == y);
    }
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        return Ok(x == y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `a + b`, natively for two ints.
pub(crate) fn add(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind())
        && let Some(sum) = x.checked_add(y)
    {
        return Ok(Value::int(sum));
    }
    interp.eval_binary(a.clone(), BinaryOp::Add, b.clone())
}

/// `a - b`, natively for two ints.
pub(crate) fn sub(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind())
        && let Some(diff) = x.checked_sub(y)
    {
        return Ok(Value::int(diff));
    }
    interp.eval_binary(a.clone(), BinaryOp::Sub, b.clone())
}

/// `a >= b`, natively for two ints.
pub(crate) fn ge(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        return Ok(x >= y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Ge, b.clone())?;
    truthy(interp, &result)
}

/// `item in container`, natively for a tuple or list of `str`s.
pub(crate) fn contains(interp: &mut Interpreter, container: &Value, item: &str) -> Result<bool> {
    let items = match container.kind() {
        ValueKind::Tuple(items) => Some(items.to_vec()),
        ValueKind::List(items) => Some(items.to_vec()),
        _ => None,
    };
    if let Some(items) = items
        && items.iter().all(|v| v.as_str().is_some())
    {
        return Ok(items.iter().any(|v| v.as_str() == Some(item)));
    }
    crate::builtin_modules::mp_rt::py_contains(interp, container.clone(), Value::string(item))
}
