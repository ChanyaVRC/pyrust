//! `collections.ChainMap` — a port of the pure-Python class in CPython 3.12's
//! `Lib/collections/__init__.py`. Every step goes through the Python protocol
//! (`self.maps`, `mapping[key]`, `self.__missing__`, ...) so subclasses and
//! arbitrary mappings behave as in CPython.

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value};

use super::args::{Sig, bind};
use super::protocol::{
    builtin_type, call, call_method, call_method_kw, class_name, contains, delitem, getitem, iter,
    len, new_like, next, raise_new, repr, setitem, try_except_named,
};

fn maps(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    super::protocol::instance_attr(interp, this, "maps")
}

/// `self.maps[0]`.
fn first_map(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let maps = maps(interp, this)?;
    getitem(interp, &maps, &Value::int(0))
}

/// The elements of `self.maps`.
fn map_list(interp: &mut Interpreter, this: &Value) -> Result<Vec<Value>> {
    let maps = maps(interp, this)?;
    interp.collect_iterable(&maps)
}

const INIT: Sig<'static> = Sig {
    qualname: "ChainMap.__init__",
    params: &["self"],
    posonly: 0,
    defaults: 0,
    var_pos: true,
    kwonly: &[],
    var_kw: false,
};

/// `__init__(self, *maps)`: `self.maps = list(maps) or [{}]`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&INIT, args)?;
    let this = bound.req(0);
    let maps = if bound.var_pos.is_empty() {
        vec![Value::dict(PyDict::default())]
    } else {
        std::mem::take(&mut bound.var_pos)
    };
    interp.assign_attr(this, "maps", Value::list(maps))?;
    Ok(Value::none())
}

/// `__missing__(self, key)`: `raise KeyError(key)`.
pub(super) fn missing(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__missing__", &["self", "key"]), args)?;
    let key = bound.req(1);
    Err(raise_new(interp, "KeyError", &[key]))
}

/// `__getitem__(self, key)`.
pub(super) fn get_item(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__getitem__", &["self", "key"]), args)?;
    let this = bound.req(0);
    let key = bound.req(1);
    for mapping in map_list(interp, &this)? {
        if let Ok(value) = try_except_named("KeyError", || getitem(interp, &mapping, &key))? {
            return Ok(value);
        }
    }
    call_method(interp, &this, "__missing__", &[key])
}

/// `get(self, key, default=None)`: `self[key] if key in self else default`.
pub(super) fn get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::with_defaults("ChainMap.get", &["self", "key", "default"], 1),
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let default = bound.or_none(2);
    if contains(interp, &this, &key)? {
        getitem(interp, &this, &key)
    } else {
        Ok(default)
    }
}

/// `__len__(self)`: `len(set().union(*self.maps))`.
pub(super) fn length(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__len__", &["self"]), args)?;
    let this = bound.req(0);
    let maps = map_list(interp, &this)?;
    let empty = call(interp, builtin_type("set"), &[])?;
    let union = call_method(interp, &empty, "union", &maps)?;
    Ok(Value::int(len(interp, &union)?))
}

/// The keys of every map, deduplicated, the last map's first.
fn merged_keys(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let merged = Value::dict(PyDict::default());
    for mapping in map_list(interp, this)?.into_iter().rev() {
        let iterator = iter(interp, &mapping)?;
        while let Some(key) = next(interp, &iterator)? {
            interp.dict_set_value(&merged, key, Value::none())?;
        }
    }
    Ok(merged)
}

/// `__iter__(self)`.
pub(super) fn iterate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__iter__", &["self"]), args)?;
    let this = bound.req(0);
    let merged = merged_keys(interp, &this)?;
    iter(interp, &merged)
}

/// `__contains__(self, key)`: `any(key in m for m in self.maps)`.
pub(super) fn has(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__contains__", &["self", "key"]), args)?;
    let this = bound.req(0);
    let key = bound.req(1);
    let maps = maps(interp, &this)?;
    let iterator = iter(interp, &maps)?;
    while let Some(mapping) = next(interp, &iterator)? {
        if contains(interp, &mapping, &key)? {
            return Ok(Value::bool_(true));
        }
    }
    Ok(Value::bool_(false))
}

/// `__bool__(self)`: `any(self.maps)`.
pub(super) fn truth(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__bool__", &["self"]), args)?;
    let this = bound.req(0);
    let maps = maps(interp, &this)?;
    let iterator = iter(interp, &maps)?;
    while let Some(mapping) = next(interp, &iterator)? {
        if interp.truthy_value(&mapping)? {
            return Ok(Value::bool_(true));
        }
    }
    Ok(Value::bool_(false))
}

/// `__repr__(self)` under `@_recursive_repr()`.
pub(super) fn chain_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__repr__", &["self"]), args)?;
    let this = bound.req(0);
    let Some(_guard) = super::protocol::enter_repr(&this) else {
        return Ok(Value::string("..."));
    };
    let name = class_name(interp, &this)?;
    let maps = maps(interp, &this)?;
    let iterator = iter(interp, &maps)?;
    let mut parts = Vec::new();
    while let Some(mapping) = next(interp, &iterator)? {
        parts.push(repr(interp, &mapping)?);
    }
    Ok(Value::string(format!("{name}({})", parts.join(", "))))
}

/// `fromkeys(cls, iterable, *args)` (classmethod).
pub(super) fn fromkeys(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let sig = Sig::var_args("ChainMap.fromkeys", &["cls", "iterable"]);
    let mut bound = bind(&sig, args)?;
    let cls = bound.req(0);
    let mut dict_args = vec![bound.req(1)];
    dict_args.append(&mut bound.var_pos);
    let fromkeys = interp.get_attr(&builtin_type("dict"), "fromkeys")?;
    let dict = call(interp, fromkeys, &dict_args)?;
    call(interp, cls, &[dict])
}

/// `copy(self)` / `__copy__(self)`.
pub(super) fn copy(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
) -> Result<Value> {
    let mut bound = bind(&Sig::plain(qualname, &["self"]), args)?;
    let this = bound.req(0);
    let maps = map_list(interp, &this)?;
    let Some(first) = maps.first() else {
        return Err(PyError::named("IndexError", "list index out of range"));
    };
    let mut new_maps = vec![call_method(interp, first, "copy", &[])?];
    new_maps.extend(maps.into_iter().skip(1));
    new_like(interp, &this, &new_maps)
}

const NEW_CHILD: Sig<'static> = Sig {
    qualname: "ChainMap.new_child",
    params: &["self", "m"],
    posonly: 0,
    defaults: 1,
    var_pos: false,
    kwonly: &[],
    var_kw: true,
};

/// `new_child(self, m=None, **kwargs)`.
pub(super) fn new_child(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&NEW_CHILD, args)?;
    let this = bound.req(0);
    let m = bound.or_none(1);
    let kwargs = std::mem::take(&mut bound.var_kw);
    let m = if m.is_none() {
        let mut dict = PyDict::default();
        for (name, value) in kwargs {
            dict.insert(crate::value::PyKey::str_from(&name), value);
        }
        Value::dict(dict)
    } else {
        if !kwargs.is_empty() {
            call_method_kw(interp, &m, "update", &[], &kwargs)?;
        }
        m
    };
    let mut new_maps = vec![m];
    new_maps.extend(map_list(interp, &this)?);
    new_like(interp, &this, &new_maps)
}

/// `parents` property: `self.__class__(*self.maps[1:])`.
pub(super) fn parents(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let maps = map_list(interp, this)?;
    let rest: Vec<Value> = maps.into_iter().skip(1).collect();
    new_like(interp, this, &rest)
}

/// `__setitem__(self, key, value)`: `self.maps[0][key] = value`.
pub(super) fn set_item(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::plain("ChainMap.__setitem__", &["self", "key", "value"]),
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let value = bound.req(2);
    let first = first_map(interp, &this)?;
    setitem(interp, &first, &key, &value)?;
    Ok(Value::none())
}

fn not_found_in_first(interp: &mut Interpreter, key: &Value) -> Result<PyError> {
    let message = format!("Key not found in the first mapping: {}", repr(interp, key)?);
    Ok(raise_new(interp, "KeyError", &[Value::string(message)]))
}

/// `__delitem__(self, key)`.
pub(super) fn del_item(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__delitem__", &["self", "key"]), args)?;
    let this = bound.req(0);
    let key = bound.req(1);
    let first = first_map(interp, &this)?;
    match try_except_named("KeyError", || delitem(interp, &first, &key))? {
        Ok(()) => Ok(Value::none()),
        Err(_) => Err(not_found_in_first(interp, &key)?),
    }
}

/// `popitem(self)`.
pub(super) fn popitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.popitem", &["self"]), args)?;
    let this = bound.req(0);
    let first = first_map(interp, &this)?;
    match try_except_named("KeyError", || call_method(interp, &first, "popitem", &[]))? {
        Ok(item) => Ok(item),
        Err(_) => Err(raise_new(
            interp,
            "KeyError",
            &[Value::string("No keys found in the first mapping.")],
        )),
    }
}

/// `pop(self, key, *args)`.
pub(super) fn pop(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::var_args("ChainMap.pop", &["self", "key"]), args)?;
    let this = bound.req(0);
    let key = bound.req(1);
    let mut pop_args = vec![key.clone()];
    pop_args.append(&mut bound.var_pos);
    let first = first_map(interp, &this)?;
    match try_except_named("KeyError", || call_method(interp, &first, "pop", &pop_args))? {
        Ok(value) => Ok(value),
        Err(_) => Err(not_found_in_first(interp, &key)?),
    }
}

/// `clear(self)`: `self.maps[0].clear()`.
pub(super) fn clear(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.clear", &["self"]), args)?;
    let this = bound.req(0);
    let first = first_map(interp, &this)?;
    call_method(interp, &first, "clear", &[])?;
    Ok(Value::none())
}

/// `__ior__(self, other)`: `self.maps[0].update(other)`.
pub(super) fn ior(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__ior__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let first = first_map(interp, &this)?;
    call_method(interp, &first, "update", &[other])?;
    Ok(this)
}

/// `__or__(self, other)`.
pub(super) fn or(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    mapping: Value,
) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__or__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    if !super::protocol::isinstance(interp, &other, mapping)? {
        return Ok(Value::not_implemented());
    }
    let result = call_method(interp, &this, "copy", &[])?;
    let first = first_map(interp, &result)?;
    call_method(interp, &first, "update", &[other])?;
    Ok(result)
}

/// `__ror__(self, other)`.
pub(super) fn ror(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    mapping: Value,
) -> Result<Value> {
    let mut bound = bind(&Sig::plain("ChainMap.__ror__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    if !super::protocol::isinstance(interp, &other, mapping)? {
        return Ok(Value::not_implemented());
    }
    let merged = call(interp, builtin_type("dict"), &[other])?;
    for child in map_list(interp, &this)?.into_iter().rev() {
        call_method(interp, &merged, "update", &[child])?;
    }
    new_like(interp, &this, &[merged])
}
