//! `fields`, `is_dataclass`, `asdict` / `astuple` (with `_asdict_inner` /
//! `_astuple_inner`) and `replace`.

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{self, bind};
use super::support::{
    builtin, call, call_kw, call_method, generation, hasattr, isinstance_builtin, setitem, str_of,
    try_except, type_error, type_of, value_error,
};

/// The `Field` objects of the real fields of a dataclass or instance
/// (`fields(class_or_instance)`).
pub(super) fn fields_of(interp: &mut Interpreter, obj: &Value) -> Result<Vec<Value>> {
    let found = try_except(interp, "AttributeError", |interp| {
        interp.get_attr(obj, "__dataclass_fields__")
    })?;
    let Ok(fields) = found else {
        return Err(type_error(
            "must be called with a dataclass type or instance",
        ));
    };
    let generation = generation()?;
    let values = match fields.as_dict() {
        Some(dict) => dict.values().cloned().collect(),
        None => {
            let values = call_method(interp, &fields, "values", &[])?;
            interp.collect_iterable(&values)?
        }
    };
    let mut result = Vec::with_capacity(values.len());
    for field in values {
        let kind = interp.get_attr(&field, "_field_type")?;
        if kind.is_identical_to(&generation.field_marker) {
            result.push(field);
        }
    }
    Ok(result)
}

/// `fields(class_or_instance)`.
pub(super) fn fields(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::FIELDS, args)?;
    let obj = bound.or_none(0);
    Ok(Value::tuple(fields_of(interp, &obj)?))
}

/// `_is_dataclass_instance(obj)`: `hasattr(type(obj), _FIELDS)`.
pub(super) fn is_dataclass_instance(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    let cls = type_of(obj);
    hasattr(interp, &cls, "__dataclass_fields__")
}

pub(super) fn is_dataclass_instance_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::IS_DATACLASS_INSTANCE, args)?;
    let obj = bound.or_none(0);
    Ok(Value::bool_(is_dataclass_instance(interp, &obj)?))
}

/// `is_dataclass(obj)`.
pub(super) fn is_dataclass(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::IS_DATACLASS, args)?;
    let obj = bound.or_none(0);
    let cls = if isinstance_builtin(interp, &obj, "type")? {
        obj
    } else {
        type_of(&obj)
    };
    Ok(Value::bool_(hasattr(interp, &cls, "__dataclass_fields__")?))
}

/// `type(obj) in _ATOMIC_TYPES`.
fn is_atomic(value: &Value) -> bool {
    match value.kind() {
        ValueKind::None
        | ValueKind::Bool(_)
        | ValueKind::Int(_)
        | ValueKind::BigInt(_)
        | ValueKind::Float(_)
        | ValueKind::Str(_)
        | ValueKind::Complex(..)
        | ValueKind::Bytes(_)
        | ValueKind::Ellipsis
        | ValueKind::NotImplemented
        | ValueKind::Range { .. }
        | ValueKind::BigRange { .. }
        | ValueKind::UserFunction(_)
        | ValueKind::BuiltinFunction(_)
        | ValueKind::PyClass(_) => true,
        ValueKind::BuiltinObject { ops, .. } => matches!(ops.type_name(), "property" | "code"),
        _ => false,
    }
}

/// Which of `asdict` / `astuple` is recursing.
#[derive(Clone, Copy)]
enum Mode {
    Dict,
    Tuple,
}

/// `_asdict_inner(obj, dict_factory)` / `_astuple_inner(obj, tuple_factory)`.
fn inner(interp: &mut Interpreter, obj: &Value, factory: &Value, mode: Mode) -> Result<Value> {
    if is_atomic(obj) {
        return Ok(obj.clone());
    }
    let _frame = interp.enter_native_frame()?;
    if is_dataclass_instance(interp, obj)? {
        let fields = fields_of(interp, obj)?;
        return match mode {
            Mode::Dict => {
                let dict_class = builtin(interp, "dict")?;
                if factory.is_identical_to(&dict_class) {
                    // fast path for the common case
                    let result = super::support::new_dict();
                    for field in &fields {
                        let name = interp.get_attr(field, "name")?;
                        let attr = str_of(interp, &name)?;
                        let value = interp.get_attr(obj, &attr)?;
                        let value = inner(interp, &value, factory, mode)?;
                        setitem(interp, &result, name, value)?;
                    }
                    Ok(result)
                } else {
                    let mut result = Vec::with_capacity(fields.len());
                    for field in &fields {
                        let name = interp.get_attr(field, "name")?;
                        let attr = str_of(interp, &name)?;
                        let value = interp.get_attr(obj, &attr)?;
                        let value = inner(interp, &value, factory, mode)?;
                        result.push(Value::tuple(vec![name, value]));
                    }
                    call(interp, factory.clone(), &[Value::list(result)])
                }
            }
            Mode::Tuple => {
                let mut result = Vec::with_capacity(fields.len());
                for field in &fields {
                    let name = interp.get_attr(field, "name")?;
                    let attr = str_of(interp, &name)?;
                    let value = interp.get_attr(obj, &attr)?;
                    result.push(inner(interp, &value, factory, mode)?);
                }
                call(interp, factory.clone(), &[Value::list(result)])
            }
        };
    }
    // Exact `list` / `tuple` / `dict`: rebuilt directly (the borrow of the
    // container ends before any element is converted).
    enum Exact {
        List(Vec<Value>),
        Tuple(Vec<Value>),
        Dict,
    }
    let exact = match obj.kind() {
        ValueKind::List(items) => Some(Exact::List(items.to_vec())),
        ValueKind::Tuple(items) => Some(Exact::Tuple(items.to_vec())),
        ValueKind::Dict(_) => Some(Exact::Dict),
        _ => None,
    };
    match exact {
        Some(Exact::List(items)) => {
            let mut result = Vec::with_capacity(items.len());
            for item in &items {
                result.push(inner(interp, item, factory, mode)?);
            }
            return Ok(Value::list(result));
        }
        Some(Exact::Tuple(items)) => {
            let mut result = Vec::with_capacity(items.len());
            for item in &items {
                result.push(inner(interp, item, factory, mode)?);
            }
            return Ok(Value::tuple(result));
        }
        Some(Exact::Dict) => {
            let pairs = dict_items(interp, obj)?;
            let result = super::support::new_dict();
            for (key, value) in pairs {
                let key = inner(interp, &key, factory, mode)?;
                let value = inner(interp, &value, factory, mode)?;
                interp.dict_set_value(&result, key, value)?;
            }
            return Ok(result);
        }
        None => {}
    }
    let is_tuple = isinstance_builtin(interp, obj, "tuple")?;
    if is_tuple && hasattr(interp, obj, "_fields")? {
        // obj is a namedtuple: recurse into it, but the returned object is
        // another namedtuple of the same type.
        let mut result = Vec::new();
        for item in interp.collect_iterable(obj)? {
            result.push(inner(interp, &item, factory, mode)?);
        }
        return call(interp, type_of(obj), &result);
    }
    if is_tuple || isinstance_builtin(interp, obj, "list")? {
        let mut result = Vec::new();
        for item in interp.collect_iterable(obj)? {
            result.push(inner(interp, &item, factory, mode)?);
        }
        return call(interp, type_of(obj), &[Value::list(result)]);
    }
    if isinstance_builtin(interp, obj, "dict")? {
        let obj_type = type_of(obj);
        if hasattr(interp, &obj_type, "default_factory")? {
            // obj is a defaultdict, which has a different constructor from
            // dict as it requires the default_factory as its first arg.
            let default_factory = interp.get_attr(obj, "default_factory")?;
            let result = call(interp, obj_type, &[default_factory])?;
            for (key, value) in dict_items(interp, obj)? {
                let key = inner(interp, &key, factory, mode)?;
                let value = inner(interp, &value, factory, mode)?;
                setitem(interp, &result, key, value)?;
            }
            return Ok(result);
        }
        let mut pairs = Vec::new();
        for (key, value) in dict_items(interp, obj)? {
            let key = inner(interp, &key, factory, mode)?;
            let value = inner(interp, &value, factory, mode)?;
            pairs.push(Value::tuple(vec![key, value]));
        }
        return call(interp, obj_type, &[Value::list(pairs)]);
    }
    let copy = interp.load_module("copy")?;
    call_method(interp, &copy, "deepcopy", std::slice::from_ref(obj))
}

/// `obj.items()` as pairs.
fn dict_items(interp: &mut Interpreter, obj: &Value) -> Result<Vec<(Value, Value)>> {
    let items = call_method(interp, obj, "items", &[])?;
    let mut pairs = Vec::new();
    for item in interp.collect_iterable(&items)? {
        let pair = interp.collect_iterable(&item)?;
        if let [key, value] = pair.as_slice() {
            pairs.push((key.clone(), value.clone()));
        }
    }
    Ok(pairs)
}

/// `asdict(obj, *, dict_factory=dict)`.
pub(super) fn asdict(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::ASDICT, args)?;
    let obj = bound.or_none(0);
    let factory = match bound.take(1) {
        Some(factory) => factory,
        None => builtin(interp, "dict")?,
    };
    if !is_dataclass_instance(interp, &obj)? {
        return Err(type_error(
            "asdict() should be called on dataclass instances",
        ));
    }
    inner(interp, &obj, &factory, Mode::Dict)
}

/// `astuple(obj, *, tuple_factory=tuple)`.
pub(super) fn astuple(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::ASTUPLE, args)?;
    let obj = bound.or_none(0);
    let factory = match bound.take(1) {
        Some(factory) => factory,
        None => builtin(interp, "tuple")?,
    };
    if !is_dataclass_instance(interp, &obj)? {
        return Err(type_error(
            "astuple() should be called on dataclass instances",
        ));
    }
    inner(interp, &obj, &factory, Mode::Tuple)
}

/// `_asdict_inner(obj, dict_factory)`.
pub(super) fn asdict_inner(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::ASDICT_INNER, args)?;
    let obj = bound.or_none(0);
    let factory = bound.or_none(1);
    inner(interp, &obj, &factory, Mode::Dict)
}

/// `_astuple_inner(obj, tuple_factory)`.
pub(super) fn astuple_inner(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::ASTUPLE_INNER, args)?;
    let obj = bound.or_none(0);
    let factory = bound.or_none(1);
    inner(interp, &obj, &factory, Mode::Tuple)
}

/// `replace(obj, /, **changes)`.
pub(super) fn replace(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::REPLACE, args)?;
    let obj = bound.or_none(0);
    let mut changes = std::mem::take(&mut bound.var_kw);
    if !is_dataclass_instance(interp, &obj)? {
        return Err(type_error(
            "replace() should be called on dataclass instances",
        ));
    }
    let generation = generation()?;
    let all_fields = interp.get_attr(&obj, "__dataclass_fields__")?;
    let values = match all_fields.as_dict() {
        Some(dict) => dict.values().cloned().collect(),
        None => {
            let values = call_method(interp, &all_fields, "values", &[])?;
            interp.collect_iterable(&values)?
        }
    };
    for field in values {
        let kind = interp.get_attr(&field, "_field_type")?;
        // Only consider normal fields or InitVars.
        if kind.is_identical_to(&generation.classvar_marker) {
            continue;
        }
        let name = interp.get_attr(&field, "name")?;
        let name = str_of(interp, &name)?;
        let init = interp.get_attr(&field, "init")?;
        let in_changes = changes.iter().any(|(key, _)| *key == name);
        if !super::support::truthy(interp, &init)? {
            // Error if this field is specified in changes.
            if in_changes {
                return Err(value_error(format!(
                    "field {name} is declared with init=False, it cannot be specified with replace()"
                )));
            }
            continue;
        }
        if !in_changes {
            let default = interp.get_attr(&field, "default")?;
            if kind.is_identical_to(&generation.initvar_marker) && generation.is_missing(&default) {
                return Err(value_error(format!(
                    "InitVar {} must be specified with replace()",
                    Value::string(&name).repr_raw()
                )));
            }
            let value = interp.get_attr(&obj, &name)?;
            changes.push((name, value));
        }
    }
    // Create the new object, which calls __init__() and __post_init__() (if
    // defined), using all of the init fields we've added and/or left in
    // 'changes'.
    let class = interp.get_attr(&obj, "__class__")?;
    let keywords: Vec<(&str, Value)> = changes
        .iter()
        .map(|(name, value)| (name.as_str(), value.clone()))
        .collect();
    call_kw(interp, class, &[], &keywords)
}
