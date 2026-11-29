//! Interpreter plumbing for the native `pprint` module: calls, attribute and
//! number helpers, the output [`Stream`], the `context` dictionary operations,
//! the `(repr, readable, recursive)` triples, and the `_safe_key` ordering.

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, extract_str_value, is_str_or_str_subclass};
use crate::value::{PyKey, Value, ValueKind};

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

fn positional(pos: &[Value]) -> Vec<ExpandedCallArg> {
    pos.iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect()
}

/// `callee(*pos)`.
pub(super) fn call(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    interp.call_function_expanded(callee, &positional(pos))
}

/// `callee(*pos, **kw)`.
pub(super) fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let mut args = positional(pos);
    args.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name.clone()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &args)
}

/// `target.name(*pos)`.
pub(super) fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call(interp, callee, pos)
}

/// `builtins.<name>` (a function or a class).
pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `builtins.<name>(*pos)`.
pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, pos: &[Value]) -> Result<Value> {
    let callee = builtin(interp, name)?;
    call(interp, callee, pos)
}

/// A global of the `pprint` module (CPython's function globals), read at the
/// time the source reads it so patching it behaves as in CPython.
pub(super) fn global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = interp.load_module("pprint")?;
    interp.get_attr(&module, name)
}

pub(super) fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    interp.truthy_value(value)
}

/// `a <op> b` as a truth value, natively for two exact `int`s.
pub(super) fn compare(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<bool> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        return Ok(match op {
            BinaryOp::Lt => x < y,
            BinaryOp::Le => x <= y,
            BinaryOp::Gt => x > y,
            BinaryOp::Ge => x >= y,
            BinaryOp::Eq => x == y,
            _ => x != y,
        });
    }
    let result = interp.eval_binary(a.clone(), op, b.clone())?;
    truthy(interp, &result)
}

/// Run `f`.  An error accepted by `swallow` is handed back as `Ok(Err(err))`
/// after the traceback frames recorded while it unwound are dropped (the
/// swallowed exception is CPython's `except` clause); any other error
/// propagates unchanged.
pub(super) fn try_swallow<T>(
    f: impl FnOnce() -> Result<T>,
    swallow: impl FnOnce(&PyError) -> bool,
) -> Result<std::result::Result<T, PyError>> {
    let saved = pyrust_core::clone_captured_error_frames();
    match f() {
        Ok(value) => Ok(Ok(value)),
        Err(err) if swallow(&err) => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            Ok(Err(err))
        }
        Err(err) => Err(err),
    }
}

/// `getattr(obj, name, None)`.
pub(super) fn getattr_or_none(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Value> {
    Ok(try_swallow(
        || interp.get_attr(obj, name),
        |err| err.class_name_is("AttributeError"),
    )?
    .unwrap_or_else(|_| Value::none()))
}

// --- numbers ------------------------------------------------------------------

fn saturate(n: &num_bigint::BigInt) -> i64 {
    use num_traits::{Signed, ToPrimitive};
    n.to_i64()
        .unwrap_or(if n.is_negative() { i64::MIN } else { i64::MAX })
}

/// An integer argument (`indent`, `allowance`, `level`, `self._width`, ...)
/// as an `i64`; out-of-range values saturate, which keeps every width
/// comparison the source makes exact.
pub(super) fn int_arg(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    match value.kind() {
        ValueKind::Int(n) => return Ok(n),
        ValueKind::Bool(b) => return Ok(i64::from(b)),
        ValueKind::BigInt(n) => return Ok(saturate(n)),
        _ => {}
    }
    let index = interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            pyrust_core::builtin_type_name(v)
        ))
    })?;
    match index.kind() {
        ValueKind::Int(n) => Ok(n),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        ValueKind::BigInt(n) => Ok(saturate(n)),
        _ => Ok(0),
    }
}

/// `self.<name>` as an integer.
pub(super) fn attr_int(interp: &mut Interpreter, this: &Value, name: &str) -> Result<i64> {
    let value = interp.get_attr(this, name)?;
    int_arg(interp, &value)
}

/// `' ' * n`.
pub(super) fn spaces(n: i64) -> String {
    " ".repeat(usize::try_from(n).unwrap_or(0))
}

/// `len(s)` of a Python `str`: its code points (lone surrogates included).
pub(super) fn char_len(s: &str) -> i64 {
    s.bytes().filter(|b| (b & 0xC0) != 0x80).count() as i64
}

/// `len(value)`.
pub(super) fn len_of(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    match value.kind() {
        ValueKind::Str(s) => return Ok(char_len(s)),
        ValueKind::List(items) => return Ok(items.len() as i64),
        ValueKind::Tuple(items) => return Ok(items.len() as i64),
        ValueKind::Dict(d) => return Ok(d.len() as i64),
        ValueKind::Set(s) => return Ok(s.len() as i64),
        ValueKind::Bytes(b) => return Ok(b.len() as i64),
        _ => {}
    }
    let n = call_builtin(interp, "len", std::slice::from_ref(value))?;
    int_arg(interp, &n)
}

// --- text -----------------------------------------------------------------------

/// The text of a `str` (or `str` subclass) value.
pub(super) fn str_of(value: &Value) -> Option<String> {
    match value.kind() {
        ValueKind::Str(s) => Some(s.to_string()),
        _ if is_str_or_str_subclass(value) => Some(extract_str_value(value)),
        _ => None,
    }
}

/// `str(value)` (`'%s' % value`).
pub(super) fn str_text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let ValueKind::Str(s) = value.kind() {
        return Ok(s.to_string());
    }
    let text = call_builtin(interp, "str", std::slice::from_ref(value))?;
    Ok(str_of(&text).unwrap_or_default())
}

/// `repr(value)`.
pub(super) fn repr_text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    match value.kind() {
        ValueKind::Str(_)
        | ValueKind::Bytes(_)
        | ValueKind::Float(_)
        | ValueKind::Complex(..)
        | ValueKind::Bool(_)
        | ValueKind::None => return Ok(value.repr_raw()),
        ValueKind::Int(n) => return Ok(n.to_string()),
        _ => {}
    }
    let text = call(
        interp,
        Value::builtin_function("repr"),
        std::slice::from_ref(value),
    )?;
    Ok(str_of(&text).unwrap_or_default())
}

/// `obj.__name__` of a class (`cls.__name__ + '('`).
pub(super) fn name_of(interp: &mut Interpreter, cls: &Value) -> Result<String> {
    let name = interp.get_attr(cls, "__name__")?;
    str_of(&name).ok_or_else(|| {
        type_error(format!(
            "unsupported operand type(s) for +: '{}' and 'str'",
            pyrust_core::builtin_type_name(&name)
        ))
    })
}

/// `type(value)`.
pub(super) fn type_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let Some(instance) = value.as_py_instance_rc() {
        return Ok(Value::py_class(std::rc::Rc::clone(
            &instance.borrow().class,
        )));
    }
    call_builtin(interp, "type", std::slice::from_ref(value))
}

/// `id(value)`.
pub(super) fn id_of(value: &Value) -> i64 {
    value.object_id().as_int().unwrap_or_default()
}

/// `_recursion(object)`: `"<Recursion on %s with id=%s>"`.
pub(super) fn recursion_text(interp: &mut Interpreter, object: &Value) -> Result<String> {
    let typ = type_of(interp, object)?;
    let name = interp.get_attr(&typ, "__name__")?;
    let name = str_text(interp, &name)?;
    Ok(format!("<Recursion on {name} with id={}>", id_of(object)))
}

// --- `context` ------------------------------------------------------------------

/// `objid in context`.
pub(super) fn ctx_contains(interp: &mut Interpreter, context: &Value, id: i64) -> Result<bool> {
    if let Some(dict) = context.as_dict() {
        return Ok(dict.contains_key(&PyKey::Int(id)));
    }
    compare(interp, &Value::int(id), BinaryOp::In, context)
}

/// `context[objid] = 1`.
pub(super) fn ctx_set(interp: &mut Interpreter, context: &Value, id: i64) -> Result<()> {
    if context.get_dict_rc().is_some() {
        context.dict_insert(PyKey::Int(id), Value::int(1))?;
        return Ok(());
    }
    crate::builtin_modules::operator::setitem_value(
        interp,
        context.clone(),
        Value::int(id),
        Value::int(1),
    )?;
    Ok(())
}

/// `del context[objid]`.
pub(super) fn ctx_del(interp: &mut Interpreter, context: &Value, id: i64) -> Result<()> {
    if context.get_dict_rc().is_some() {
        if context.dict_shift_remove(&PyKey::Int(id))?.is_none() {
            return Err(PyError::key_error(Value::int(id)));
        }
        return Ok(());
    }
    crate::builtin_modules::operator::delitem_value(interp, context.clone(), Value::int(id))?;
    Ok(())
}

/// `context.copy()`.
pub(super) fn ctx_copy(interp: &mut Interpreter, context: &Value) -> Result<Value> {
    if let Some(dict) = context.as_dict() {
        return Ok(Value::dict(dict.clone()));
    }
    call_method(interp, context, "copy", &[])
}

/// A fresh `{}`.
pub(super) fn new_context() -> Value {
    Value::dict(crate::value::PyDict::default())
}

// --- the output stream ----------------------------------------------------------

/// Where `_format` and the `_pprint_*` handlers write.
pub(super) enum Stream {
    /// `pformat`'s private `_StringIO()`, not yet seen by Python code: the text
    /// accumulates natively.  It becomes a real `StringIO` holding the text
    /// written so far ([`Stream::value`]) the moment Python code needs it.
    Buffer(String),
    /// A Python stream object; every write is a `stream.write(text)` call.
    Py(Value),
}

impl Stream {
    /// `stream.write(text)`.
    pub(super) fn write(&mut self, interp: &mut Interpreter, text: &str) -> Result<()> {
        match self {
            Stream::Buffer(buf) => {
                buf.push_str(text);
                Ok(())
            }
            Stream::Py(stream) => {
                call_method(interp, stream, "write", &[Value::string(text)])?;
                Ok(())
            }
        }
    }

    /// `stream.write(value)` for a value Python code produced.
    pub(super) fn write_value(&mut self, interp: &mut Interpreter, value: &Value) -> Result<()> {
        match self {
            Stream::Buffer(buf) => match str_of(value) {
                Some(text) => {
                    buf.push_str(&text);
                    Ok(())
                }
                None => Err(type_error(format!(
                    "string argument expected, got '{}'",
                    pyrust_core::builtin_type_name(value)
                ))),
            },
            Stream::Py(stream) => {
                call_method(interp, stream, "write", std::slice::from_ref(value))?;
                Ok(())
            }
        }
    }

    /// The stream as a Python object (the `_StringIO()` CPython creates).
    pub(super) fn value(&mut self, interp: &mut Interpreter) -> Result<Value> {
        if let Stream::Buffer(buf) = self {
            let text = std::mem::take(buf);
            let string_io = global(interp, "_StringIO")?;
            let sio = call(interp, string_io, &[])?;
            if !text.is_empty() {
                call_method(interp, &sio, "write", &[Value::string(text)])?;
            }
            *self = Stream::Py(sio);
        }
        match self {
            Stream::Py(stream) => Ok(stream.clone()),
            Stream::Buffer(_) => unreachable!("materialized above"),
        }
    }

    /// `sio.getvalue()`.
    pub(super) fn into_text(self, interp: &mut Interpreter) -> Result<Value> {
        match self {
            Stream::Buffer(buf) => Ok(Value::string(buf)),
            Stream::Py(sio) => call_method(interp, &sio, "getvalue", &[]),
        }
    }
}

// --- `(repr, readable, recursive)` ----------------------------------------------

/// The triple `format()` / `_safe_repr()` return.
pub(super) struct Triple {
    pub(super) repr: Value,
    pub(super) readable: Value,
    pub(super) recursive: Value,
}

impl Triple {
    pub(super) fn new(repr: impl AsRef<str>, readable: bool, recursive: bool) -> Self {
        Triple {
            repr: Value::string(repr),
            readable: Value::bool_(readable),
            recursive: Value::bool_(recursive),
        }
    }

    pub(super) fn into_value(self) -> Value {
        Value::tuple(vec![self.repr, self.readable, self.recursive])
    }
}

/// CPython 3.12's `UNPACK_SEQUENCE` errors.
fn unpack_error(expected: usize, got: usize) -> PyError {
    if got < expected {
        value_error(format!(
            "not enough values to unpack (expected {expected}, got {got})"
        ))
    } else {
        value_error(format!("too many values to unpack (expected {expected})"))
    }
}

/// `a, b, ... = value` for exactly `N` targets.
pub(super) fn unpack<const N: usize>(
    interp: &mut Interpreter,
    value: &Value,
) -> Result<[Value; N]> {
    let items = match value.kind() {
        ValueKind::Tuple(items) => items.to_vec(),
        _ => interp.collect_iterable(value)?,
    };
    let got = items.len();
    <[Value; N]>::try_from(items).map_err(|_| unpack_error(N, got))
}

/// What a `self.format(...)` / `self._safe_repr(...)` call produced.
pub(super) enum Fmt {
    /// The native implementation's triple.
    Native(Triple),
    /// Whatever a Python override returned.
    Py(Value),
}

impl Fmt {
    /// `repr, readable, recursive = <result>`.
    pub(super) fn unpack(self, interp: &mut Interpreter) -> Result<Triple> {
        match self {
            Fmt::Native(triple) => Ok(triple),
            Fmt::Py(value) => {
                let [repr, readable, recursive] = unpack::<3>(interp, &value)?;
                Ok(Triple {
                    repr,
                    readable,
                    recursive,
                })
            }
        }
    }

    /// `<result>[index]`.
    pub(super) fn item(self, interp: &mut Interpreter, index: usize) -> Result<Value> {
        match self {
            Fmt::Native(triple) => Ok(match index {
                0 => triple.repr,
                1 => triple.readable,
                _ => triple.recursive,
            }),
            Fmt::Py(value) => crate::builtin_modules::operator::getitem_value(
                interp,
                value,
                Value::int(index as i64),
            ),
        }
    }

    pub(super) fn into_value(self) -> Value {
        match self {
            Fmt::Native(triple) => triple.into_value(),
            Fmt::Py(value) => value,
        }
    }
}

// --- `_safe_key` ordering ---------------------------------------------------------

/// `str(type(value))`.
fn type_str(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let typ = type_of(interp, value)?;
    str_text(interp, &typ)
}

/// `_safe_key(a) < _safe_key(b)` as `sorted()` evaluates it: `a < b`, or, when
/// that raises `TypeError`, `(str(type(a)), id(a)) < (str(type(b)), id(b))`.
pub(super) fn safe_lt(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    match (a.kind(), b.kind()) {
        (ValueKind::Int(x), ValueKind::Int(y)) => return Ok(x < y),
        (ValueKind::Str(x), ValueKind::Str(y)) => return Ok(x < y),
        (ValueKind::Float(x), ValueKind::Float(y)) => return Ok(x < y),
        _ => {}
    }
    let attempt = try_swallow(
        || interp.eval_binary(a.clone(), BinaryOp::Lt, b.clone()),
        |err| err.class_name_is("TypeError"),
    )?;
    match attempt {
        Ok(result) => truthy(interp, &result),
        Err(_) => safe_lt_fallback(interp, a, b),
    }
}

/// `(str(type(a)), id(a)) < (str(type(b)), id(b))`.
pub(super) fn safe_lt_fallback(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let ta = type_str(interp, a)?;
    let tb = type_str(interp, b)?;
    if ta != tb {
        return Ok(ta < tb);
    }
    Ok(id_of(a) < id_of(b))
}

/// `sorted(items, key=...)` where every comparison is [`safe_lt`] on
/// `key(item)`.
///
/// Below 64 elements CPython 3.12's `list.sort` is one `count_run` plus a
/// binary insertion sort; that is reproduced comparison for comparison, so
/// even the inconsistent orders the `_safe_key` fallback can produce (mixed
/// types compared partly by value, partly by type name) sort exactly as in
/// CPython.  Longer inputs use a stable merge sort, which agrees with CPython
/// for every consistent order.
pub(super) fn safe_sort<T>(
    interp: &mut Interpreter,
    items: Vec<T>,
    key: impl Fn(&T) -> &Value,
) -> Result<Vec<T>> {
    let mut items = items;
    let n = items.len();
    if n < 2 {
        return Ok(items);
    }
    if n < 64 {
        let run = count_run(interp, &items, &key)?;
        binary_sort(interp, &mut items, run, &key)?;
        return Ok(items);
    }
    merge_sort(interp, items, &key)
}

/// CPython 3.12 `count_run`: the length of the leading run, reversed in place
/// when it is strictly descending.
fn count_run<T>(
    interp: &mut Interpreter,
    items: &[T],
    key: &impl Fn(&T) -> &Value,
) -> Result<usize> {
    let n = items.len();
    let mut len = 2;
    let descending = safe_lt(interp, key(&items[1]), key(&items[0]))?;
    while len < n {
        let lt = safe_lt(interp, key(&items[len]), key(&items[len - 1]))?;
        if lt != descending {
            break;
        }
        len += 1;
    }
    if descending {
        // `reverse_sortslice` — done by the caller on the owned vector.
        Ok(len | REVERSED)
    } else {
        Ok(len)
    }
}

/// Flag bit `count_run` sets on a descending run.
const REVERSED: usize = 1 << (usize::BITS - 1);

/// CPython 3.12 `binarysort`: insert `items[start..]` into the sorted prefix.
fn binary_sort<T>(
    interp: &mut Interpreter,
    items: &mut [T],
    run: usize,
    key: &impl Fn(&T) -> &Value,
) -> Result<()> {
    let mut start = run & !REVERSED;
    if run & REVERSED != 0 {
        items[..start].reverse();
    }
    while start < items.len() {
        let mut lo = 0;
        let mut hi = start;
        while lo < hi {
            let mid = lo + ((hi - lo) >> 1);
            if safe_lt(interp, key(&items[start]), key(&items[mid]))? {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        items[lo..=start].rotate_right(1);
        start += 1;
    }
    Ok(())
}

/// A stable top-down merge sort over [`safe_lt`].
fn merge_sort<T>(
    interp: &mut Interpreter,
    mut items: Vec<T>,
    key: &impl Fn(&T) -> &Value,
) -> Result<Vec<T>> {
    if items.len() < 2 {
        return Ok(items);
    }
    let right = items.split_off(items.len() / 2);
    let left = merge_sort(interp, items, key)?;
    let right = merge_sort(interp, right, key)?;
    let mut merged = Vec::with_capacity(left.len() + right.len());
    let mut left = left.into_iter().peekable();
    let mut right = right.into_iter().peekable();
    while let (Some(l), Some(r)) = (left.peek(), right.peek()) {
        // Take from the right only when it is strictly smaller (stability).
        if safe_lt(interp, key(r), key(l))? {
            merged.extend(right.next());
        } else {
            merged.extend(left.next());
        }
    }
    merged.extend(left);
    merged.extend(right);
    Ok(merged)
}
