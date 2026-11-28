//! `collections.OrderedDict` — a port of CPython 3.12's C implementation
//! (`Objects/odictobject.c`).
//!
//! PyRust dicts are insertion ordered, so an `OrderedDict` is a `dict`
//! subclass whose backing dict already holds the linked-list order; only the
//! order-aware operations are re-implemented. `__init__` / `update` / `|` and
//! friends follow `mutablemapping_update`, which stores through
//! `self[key] = value` so subclass `__setitem__` overrides apply.

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::parse_c;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, coerce_subclass_backing, key_to_value};
use crate::value::{PyKey, Value, ValueKind};

use super::args::type_error;
use super::protocol::{
    call, call_method, getitem, instance_class, is_builtin_instance, iter, next, receiver, repr,
    setitem, try_except_named,
};

/// The receiver's backing dict. Instances are allocated by `dict.__new__`, so
/// a missing backing is the interpreter's usual catchable `RuntimeError`.
fn backing(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let this = receiver(args, fn_name)?;
    if let Some(backing) = coerce_subclass_backing(this, &[]).filter(Value::is_dict) {
        return Ok(backing);
    }
    let class_name = instance_class(this)
        .map(|class| class.borrow().name.clone())
        .unwrap_or_else(|| crate::interpreter::value_type_name_str(this).into_owned());
    Err(PyError::runtime(format!(
        "'{class_name}' object is missing internal builtin backing for '{fn_name}'"
    )))
}

/// The plain dict behind `value` when it is a `dict` or `dict` subclass.
fn dict_of(value: &Value) -> Option<Value> {
    if value.is_dict() {
        return Some(value.clone());
    }
    if !matches!(value.kind(), ValueKind::PyInstance(_)) {
        return None;
    }
    coerce_subclass_backing(value, &[]).filter(Value::is_dict)
}

/// `PyODict_Check(value)`.
fn is_ordered_dict(value: &Value) -> bool {
    instance_class(value)
        .is_some_and(|class| pyrust_builtins::ordered_mapping::owner(&class).is_some())
}

/// `key, value = pair` with `mutablemapping_add_pairs`'s messages.
fn unpack_pair(interp: &mut Interpreter, pair: &Value) -> Result<(Value, Value)> {
    let pair_iter = iter(interp, pair)?;
    let Some(key) = next(interp, &pair_iter)? else {
        return Err(PyError::named(
            "ValueError",
            "need more than 0 values to unpack",
        ));
    };
    let Some(value) = next(interp, &pair_iter)? else {
        return Err(PyError::named(
            "ValueError",
            "need more than 1 value to unpack",
        ));
    };
    if next(interp, &pair_iter)?.is_some() {
        return Err(PyError::named(
            "ValueError",
            "too many values to unpack (expected 2)",
        ));
    }
    Ok((key, value))
}

/// `mutablemapping_add_pairs(target, pairs)`.
fn add_pairs(interp: &mut Interpreter, target: &Value, pairs: &Value) -> Result<()> {
    let iterator = iter(interp, pairs)?;
    while let Some(pair) = next(interp, &iterator)? {
        let (key, value) = unpack_pair(interp, &pair)?;
        setitem(interp, target, &key, &value)?;
    }
    Ok(())
}

/// `getattr(obj, name)` mapping `AttributeError` to `None`.
fn lookup_attr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Option<Value>> {
    Ok(try_except_named("AttributeError", || interp.get_attr(obj, name))?.ok())
}

/// `mutablemapping_update_arg(target, arg)`.
pub(super) fn update_arg(interp: &mut Interpreter, target: &Value, arg: &Value) -> Result<()> {
    if arg.is_dict() {
        let items: Vec<(PyKey, Value)> = arg
            .dict_with(|dict| {
                dict.iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for (key, value) in items {
            setitem(interp, target, &key_to_value(key), &value)?;
        }
        return Ok(());
    }
    if let Some(keys) = lookup_attr(interp, arg, "keys")? {
        let keys = call(interp, keys, &[])?;
        let iterator = iter(interp, &keys)?;
        while let Some(key) = next(interp, &iterator)? {
            let value = getitem(interp, arg, &key)?;
            setitem(interp, target, &key, &value)?;
        }
        return Ok(());
    }
    if let Some(items) = lookup_attr(interp, arg, "items")? {
        let items = call(interp, items, &[])?;
        return add_pairs(interp, target, &items);
    }
    add_pairs(interp, target, arg)
}

/// `mutablemapping_update(self, *args, **kwargs)` after the arity check.
fn update_from(interp: &mut Interpreter, this: &Value, args: &[ExpandedCallArg]) -> Result<()> {
    if let Some(other) = args.iter().find(|arg| arg.name.is_none()) {
        update_arg(interp, this, &other.value)?;
    }
    for kwarg in args.iter().filter(|arg| arg.name.is_some()) {
        let key = Value::string(kwarg.name.as_deref().unwrap_or_default());
        setitem(interp, this, &key, &kwarg.value)?;
    }
    Ok(())
}

fn positional_count(args: &[ExpandedCallArg]) -> usize {
    args.iter().filter(|arg| arg.name.is_none()).count()
}

/// `OrderedDict.__init__(self, other=(), /, **kwds)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__init__")?.clone();
    // The constructor path: give a freshly allocated instance its storage.
    super::collection_backing(args, "__init__", "OrderedDict")?;
    let rest = &args[1..];
    let count = positional_count(rest);
    if count > 1 {
        return Err(type_error(format!(
            "expected at most 1 arguments, got {count}"
        )));
    }
    update_from(interp, &this, rest)?;
    Ok(Value::none())
}

/// `OrderedDict.update(self, other=(), /, **kwds)`.
pub(super) fn update(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "update")?.clone();
    let rest = &args[1..];
    let count = positional_count(rest);
    if count > 1 {
        return Err(type_error(format!(
            "update() takes at most 1 positional argument ({count} given)"
        )));
    }
    update_from(interp, &this, rest)?;
    Ok(Value::none())
}

/// `OrderedDict.popitem(self, /, last=True)`.
pub(super) fn popitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let slots = parse_c("popitem", &["last"], 0, &args[1..])?;
    let last = match &slots[0] {
        Some(flag) => interp.truthy_value(flag)?,
        None => true,
    };
    let backing = backing(args, "popitem")?;
    let removed = backing
        .dict_with_mut(|dict| {
            let len = dict.len();
            if len == 0 {
                return None;
            }
            dict.shift_remove_index(if last { len - 1 } else { 0 })
        })
        .flatten();
    match removed {
        Some((key, value)) => Ok(Value::tuple(vec![key_to_value(key), value])),
        None => Err(PyError::key_error(Value::string("dictionary is empty"))),
    }
}

/// `OrderedDict.move_to_end(self, /, key, last=True)`.
pub(super) fn move_to_end(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let slots = parse_c("move_to_end", &["key", "last"], 1, &args[1..])?;
    let key = slots[0].clone().unwrap_or_else(Value::none);
    let last = match &slots[1] {
        Some(flag) => interp.truthy_value(flag)?,
        None => true,
    };
    let backing = backing(args, "move_to_end")?;
    let Some((from, _)) = interp.dict_lookup_value(&backing, &key)? else {
        return Err(PyError::key_error(key));
    };
    let len = backing.dict_len().unwrap_or(0);
    let to = if last { len.saturating_sub(1) } else { 0 };
    backing.dict_move_index(from, to)?;
    Ok(Value::none())
}

/// `reversed(od)`: a live reverse iterator over the keys.
pub(super) fn reversed(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__reversed__")?.clone();
    let backing = backing(args, "__reversed__")?;
    let keys = Interpreter::dict_view_for_owner(&backing, "keys", true, this)?;
    call(interp, Value::builtin_function("reversed"), &[keys])
}

/// `OrderedDict.__eq__` / `__ne__` (`odict_richcompare`).
pub(super) fn richcompare(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: BinaryOp,
) -> Result<Value> {
    let fn_name = if op == BinaryOp::Eq {
        "__eq__"
    } else {
        "__ne__"
    };
    if args.len() != 2 || args.iter().any(|arg| arg.name.is_some()) {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            args.len().saturating_sub(1)
        )));
    }
    let this = backing(args, fn_name)?;
    let other = &args[1].value;
    let Some(other_dict) = dict_of(other) else {
        return Ok(Value::not_implemented());
    };
    let compared = interp.eval_binary(this.clone(), op, other_dict.clone())?;
    if !is_ordered_dict(other) {
        return Ok(compared);
    }
    let dicts_differ = if op == BinaryOp::Eq {
        !interp.truthy_value(&compared)?
    } else {
        interp.truthy_value(&compared)?
    };
    if dicts_differ {
        return Ok(compared);
    }
    // `_odict_keys_equal`: the same keys in the same order.
    let keys_of = |dict: &Value| -> Vec<PyKey> {
        dict.dict_with(|d| d.keys().cloned().collect())
            .unwrap_or_default()
    };
    let (left, right) = (keys_of(&this), keys_of(&other_dict));
    let mut equal = left.len() == right.len();
    if equal {
        for (a, b) in left.into_iter().zip(right) {
            if !interp.values_richcompare_eq(&key_to_value(a), &key_to_value(b))? {
                equal = false;
                break;
            }
        }
    }
    Ok(Value::bool_(equal == (op == BinaryOp::Eq)))
}

/// `repr(od)`: `'%s(%r)' % (type(od).__name__, dict(od))`, recursion-guarded.
pub(super) fn od_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__repr__")?.clone();
    let name = instance_class(&this)
        .map(|class| class.borrow().name.clone())
        .unwrap_or_else(|| "OrderedDict".to_string());
    let backing = backing(args, "__repr__")?;
    if backing.dict_len().unwrap_or(0) == 0 {
        return Ok(Value::string(format!("{name}()")));
    }
    let Some(_guard) = super::protocol::enter_repr(&this) else {
        return Ok(Value::string("..."));
    };
    let snapshot = Value::dict(backing.dict_with(Clone::clone).unwrap_or_default());
    Ok(Value::string(format!(
        "{name}({})",
        repr(interp, &snapshot)?
    )))
}

/// `OrderedDict.__reduce__(self)`.
pub(super) fn reduce(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__reduce__")?.clone();
    let state = call_method(interp, &this, "__getstate__", &[])?;
    let items = call_method(interp, &this, "items", &[])?;
    let items_iter = iter(interp, &items)?;
    let class = super::protocol::class_of(interp, &this)?;
    Ok(Value::tuple(vec![
        class,
        Value::tuple(Vec::new()),
        state,
        Value::none(),
        items_iter,
    ]))
}

/// `OrderedDict.copy(self)`: `type(self)()` filled key by key.
pub(super) fn copy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "copy")?.clone();
    if args.len() > 1 {
        return Err(type_error(format!(
            "OrderedDict.copy() takes no arguments ({} given)",
            args.len() - 1
        )));
    }
    let class = super::protocol::class_of(interp, &this)?;
    let result = call(interp, class, &[])?;
    let backing = backing(args, "copy")?;
    let keys: Vec<PyKey> = backing
        .dict_with(|d| d.keys().cloned().collect())
        .unwrap_or_default();
    let exact = instance_class(&this)
        .is_some_and(|class| pyrust_builtins::ordered_mapping::is_class(&class));
    for key in keys {
        let key = key_to_value(key);
        let value = if exact {
            match interp.dict_lookup_value(&backing, &key)? {
                Some((_, value)) => value,
                None => continue,
            }
        } else {
            getitem(interp, &this, &key)?
        };
        setitem(interp, &result, &key, &value)?;
    }
    Ok(result)
}

/// `OrderedDict.fromkeys(iterable, value=None)` (classmethod).
pub(super) fn fromkeys(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let cls = receiver(args, "fromkeys")?.clone();
    let slots = parse_c("fromkeys", &["iterable", "value"], 1, &args[1..])?;
    let iterable = slots[0].clone().unwrap_or_else(Value::none);
    let value = slots[1].clone().unwrap_or_else(Value::none);
    let result = call(interp, cls, &[])?;
    let iterator = iter(interp, &iterable)?;
    while let Some(key) = next(interp, &iterator)? {
        setitem(interp, &result, &key, &value)?;
    }
    Ok(result)
}

fn binary_operands(args: &[ExpandedCallArg]) -> Result<(Value, Value)> {
    if args.len() != 2 || args.iter().any(|arg| arg.name.is_some()) {
        return Err(type_error(format!(
            "expected 1 argument, got {}",
            args.len().saturating_sub(1)
        )));
    }
    Ok((args[0].value.clone(), args[1].value.clone()))
}

/// `od | other` (`odict_or` with `od` on the left).
pub(super) fn or(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = binary_operands(args)?;
    if !is_builtin_instance(&other, "dict") {
        return Ok(Value::not_implemented());
    }
    let class = super::protocol::class_of(interp, &this)?;
    let result = call(interp, class, std::slice::from_ref(&this))?;
    update_arg(interp, &result, &other)?;
    Ok(result)
}

/// `other | od` (`odict_or` with `od` on the right).
pub(super) fn ror(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = binary_operands(args)?;
    if !is_builtin_instance(&other, "dict") {
        return Ok(Value::not_implemented());
    }
    let class = super::protocol::class_of(interp, &this)?;
    let result = call(interp, class, std::slice::from_ref(&other))?;
    update_arg(interp, &result, &this)?;
    Ok(result)
}

/// `od |= other`.
pub(super) fn ior(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = binary_operands(args)?;
    update_arg(interp, &this, &other)?;
    Ok(this)
}
