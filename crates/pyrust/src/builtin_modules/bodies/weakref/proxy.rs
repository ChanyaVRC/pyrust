//! `weakref.proxy`, `ProxyType` and `CallableProxyType`: every slot forwards
//! to the referent (`Objects/weakrefobject.c`'s `proxy_*` functions). A proxy
//! operand is unwrapped (`UNWRAP`) where CPython unwraps it, and a dead proxy
//! raises `ReferenceError`.

use std::rc::Rc;

use super::args::{exact_positional, no_keywords, receiver, unpack_tuple};
use super::reference::{RefKind, cannot_weakref, create, is_weakrefable, with_ref};
use super::support::{
    address, binop, builtin, call, call_kw, classes, inplace, len, reference_error, tp_name,
    truthy, type_error,
};
use crate::ast::{BinaryOp, UnaryOp};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_class_attr};
use crate::value::{Value, ValueKind};

/// `UNWRAP(o)`: a proxy's referent (`ReferenceError` once it has died), any
/// other object unchanged.
pub(super) fn unwrap(value: &Value) -> Result<Value> {
    match with_ref(value, |s| (s.kind, s.referent())) {
        Some((RefKind::Proxy, Some(obj))) => Ok(obj),
        Some((RefKind::Proxy, None)) => Err(reference_error()),
        _ => Ok(value.clone()),
    }
}

/// `callable(obj)`.
pub(super) fn is_callable(value: &Value) -> bool {
    match value.kind() {
        ValueKind::UserFunction(_)
        | ValueKind::BuiltinFunction(_)
        | ValueKind::BoundMethod { .. }
        | ValueKind::ClassBoundMethod { .. }
        | ValueKind::PyClass(_) => true,
        ValueKind::BuiltinObject { .. } => crate::interpreter::is_builtin_callable_adapter(value),
        ValueKind::PyInstance(inst) => {
            let class = Rc::clone(&inst.borrow().class);
            lookup_class_attr(&class, "__call__").is_some()
        }
        _ => false,
    }
}

/// `_weakref.proxy(object, callback=None, /)`.
pub(super) fn proxy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    no_keywords("_weakref.proxy", args)?;
    let values = unpack_tuple("proxy", args, 1, 2)?;
    let obj = &values[0];
    let callback = values.get(1).cloned().unwrap_or_else(Value::none);
    if !is_weakrefable(obj) {
        return Err(cannot_weakref(obj));
    }
    if callback.is_none()
        && let Some(addr) = pyrust_core::weakref_target_addr(obj)
        && let Some(existing) = pyrust_core::find_existing_plain_ref(addr, 2)
    {
        return Ok(existing);
    }
    let classes = classes()?;
    let class = if is_callable(obj) {
        Rc::clone(&classes.callable_proxy)
    } else {
        Rc::clone(&classes.proxy)
    };
    let dedup = if callback.is_none() { 2 } else { 0 };
    create(interp, &class, obj, &callback, RefKind::Proxy, dedup)
}

/// `ProxyType.__new__`: proxies are only made by `weakref.proxy()`.
pub(super) fn proxy_new(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    let _ = args;
    Err(type_error(format!("cannot create '{name}' instances")))
}

/// The receiver of a proxy slot and its live referent.
fn target(args: &[ExpandedCallArg], name: &str) -> Result<(Value, Vec<Value>)> {
    let (this, rest) = receiver(args, name)?;
    let obj = unwrap(this)?;
    let rest = rest.iter().map(|a| a.value.clone()).collect();
    Ok((obj, rest))
}

/// The binary and in-place operator slots.
#[derive(Clone, Copy)]
pub(super) enum Bin {
    Op(BinaryOp),
    Reflected(BinaryOp),
    InPlace(BinaryOp),
    Divmod,
    RDivmod,
}

/// `__add__` & co: `generic(UNWRAP(x), UNWRAP(y))`.
pub(super) fn binary(interp: &mut Interpreter, args: &[ExpandedCallArg], op: Bin) -> Result<Value> {
    let (this, rest) = receiver(args, "__add__")?;
    let values = exact_positional(rest, 1, "__add__")?;
    let x = unwrap(this)?;
    let y = unwrap(&values[0])?;
    match op {
        Bin::Op(op) => binop(interp, &x, op, &y),
        Bin::Reflected(op) => binop(interp, &y, op, &x),
        Bin::InPlace(op) => inplace(interp, &x, op, &y),
        Bin::Divmod => call(interp, builtin("divmod"), &[x, y]),
        Bin::RDivmod => call(interp, builtin("divmod"), &[y, x]),
    }
}

/// `__pow__` / `__rpow__` / `__ipow__`: `pow(UNWRAP(x), UNWRAP(y), UNWRAP(z))`.
pub(super) fn power(interp: &mut Interpreter, args: &[ExpandedCallArg], kind: u8) -> Result<Value> {
    let (this, rest) = receiver(args, "__pow__")?;
    no_keywords("__pow__", rest)?;
    if rest.is_empty() || rest.len() > 2 {
        return Err(type_error(format!(
            "expected 1 or 2 arguments, got {}",
            rest.len()
        )));
    }
    let x = unwrap(this)?;
    let y = unwrap(&rest[0].value)?;
    let z = match rest.get(1) {
        Some(arg) => unwrap(&arg.value)?,
        None => Value::none(),
    };
    match kind {
        // `__rpow__`: `nb_power(other, self, mod)`.
        1 => call(interp, builtin("pow"), &[y, x, z]),
        // `__ipow__`.
        2 if z.is_none() => inplace(interp, &x, BinaryOp::Pow, &y),
        _ => call(interp, builtin("pow"), &[x, y, z]),
    }
}

/// The unary slots.
#[derive(Clone, Copy)]
pub(super) enum Unary {
    Op(UnaryOp),
    Abs,
    Int,
    Float,
    Index,
    Bool,
}

/// `__neg__` & co: `generic(UNWRAP(x))`.
pub(super) fn unary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: Unary,
) -> Result<Value> {
    let (this, rest) = receiver(args, "__neg__")?;
    exact_positional(rest, 0, "__neg__")?;
    let x = unwrap(this)?;
    match op {
        Unary::Op(op) => interp.eval_unary(x, op),
        Unary::Abs => call(interp, builtin("abs"), &[x]),
        Unary::Int => call(interp, builtin("int"), &[x]),
        Unary::Float => call(interp, builtin("float"), &[x]),
        Unary::Index => interp.try_value_to_index(&x)?.ok_or_else(|| {
            type_error(format!(
                "'{}' object cannot be interpreted as an integer",
                tp_name(&x)
            ))
        }),
        Unary::Bool => Ok(Value::bool_(truthy(interp, &x)?)),
    }
}

/// `__lt__` & co: `PyObject_RichCompare(UNWRAP(x), UNWRAP(y), op)`.
pub(super) fn compare(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: BinaryOp,
) -> Result<Value> {
    let (this, rest) = receiver(args, "__eq__")?;
    let values = exact_positional(rest, 1, "__eq__")?;
    let x = unwrap(this)?;
    let y = unwrap(&values[0])?;
    binop(interp, &x, op, &y)
}

/// `__getattribute__(self, name)`.
pub(super) fn getattribute(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, rest) = target(args, "__getattribute__")?;
    let [name] = rest.as_slice() else {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            rest.len()
        )));
    };
    let Some(name) = name.as_str() else {
        return Err(type_error(format!(
            "attribute name must be string, not '{}'",
            pyrust_core::error_type_name(name)
        )));
    };
    interp.get_attr(&obj, name)
}

/// `__setattr__(self, name, value)`.
pub(super) fn setattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, rest) = target(args, "__setattr__")?;
    let [name, value] = rest.as_slice() else {
        return Err(type_error(format!(
            "expected 2 arguments, got {}",
            rest.len()
        )));
    };
    call(
        interp,
        Value::builtin_function("setattr"),
        &[obj, name.clone(), value.clone()],
    )?;
    Ok(Value::none())
}

/// `__delattr__(self, name)`.
pub(super) fn delattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, rest) = target(args, "__delattr__")?;
    let [name] = rest.as_slice() else {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            rest.len()
        )));
    };
    call(
        interp,
        Value::builtin_function("delattr"),
        &[obj, name.clone()],
    )?;
    Ok(Value::none())
}

/// `__repr__`: `<weakproxy at %p to %s at %p>`.
pub(super) fn repr(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args, "__repr__")?;
    let obj = with_ref(this, |s| s.referent())
        .flatten()
        .unwrap_or_else(Value::none);
    Ok(Value::string(format!(
        "<weakproxy at {} to {} at {}>",
        address(this),
        tp_name(&obj),
        address(&obj)
    )))
}

/// `__str__`: `str(UNWRAP(x))`.
pub(super) fn str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, _) = target(args, "__str__")?;
    call(interp, builtin("str"), &[obj])
}

/// `__bytes__` / `__reversed__`: `UNWRAP(x).__bytes__()`.
pub(super) fn call_special(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &'static str,
) -> Result<Value> {
    let (obj, rest) = target(args, name)?;
    if !rest.is_empty() {
        return Err(type_error(format!(
            "{name}() takes no arguments ({} given)",
            rest.len()
        )));
    }
    let method = interp.get_attr(&obj, name)?;
    call(interp, method, &[])
}

/// `__len__`.
pub(super) fn length(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, _) = target(args, "__len__")?;
    len(interp, &obj).map(Value::int)
}

/// `__getitem__(self, key)` (the key is not unwrapped).
pub(super) fn getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, rest) = target(args, "__getitem__")?;
    let [key] = rest.as_slice() else {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            rest.len()
        )));
    };
    super::support::getitem(interp, &obj, key)
}

/// `__setitem__(self, key, value)`.
pub(super) fn setitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, rest) = target(args, "__setitem__")?;
    let [key, value] = rest.as_slice() else {
        return Err(type_error(format!(
            "expected 2 arguments, got {}",
            rest.len()
        )));
    };
    super::support::setitem(interp, &obj, key, value)?;
    Ok(Value::none())
}

/// `__delitem__(self, key)`.
pub(super) fn delitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, rest) = target(args, "__delitem__")?;
    let [key] = rest.as_slice() else {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            rest.len()
        )));
    };
    super::support::delitem(interp, &obj, key)?;
    Ok(Value::none())
}

/// `__contains__(self, item)` (the item is not unwrapped).
pub(super) fn contains(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, rest) = target(args, "__contains__")?;
    let [item] = rest.as_slice() else {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            rest.len()
        )));
    };
    super::support::contains(interp, &obj, item).map(Value::bool_)
}

/// `__iter__`.
pub(super) fn iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, _) = target(args, "__iter__")?;
    super::support::iter(interp, &obj)
}

/// `__next__`: the referent must itself be an iterator.
pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (obj, _) = target(args, "__next__")?;
    let is_iterator = match obj.kind() {
        ValueKind::Generator(_) => true,
        ValueKind::PyInstance(inst) => {
            let class = Rc::clone(&inst.borrow().class);
            lookup_class_attr(&class, "__next__").is_some()
        }
        _ => super::support::getattr_opt(interp, &obj, "__next__")?.is_some(),
    };
    if !is_iterator {
        return Err(type_error(format!(
            "Weakref proxy referenced a non-iterator '{}' object",
            tp_name(&obj)
        )));
    }
    interp.call_next(&obj, None)
}

/// `CallableProxyType.__call__(self, *args, **kwargs)`.
pub(super) fn call_target(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "__call__")?;
    let obj = unwrap(this)?;
    let positional: Vec<Value> = rest
        .iter()
        .filter(|a| a.name.is_none())
        .map(|a| a.value.clone())
        .collect();
    let keywords: Vec<(String, Value)> = rest
        .iter()
        .filter_map(|a| a.name.clone().map(|n| (n, a.value.clone())))
        .collect();
    call_kw(interp, obj, &positional, &keywords)
}
