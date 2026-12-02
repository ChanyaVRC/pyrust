//! `weakref.WeakValueDictionary` and `weakref.WeakKeyDictionary`
//! (`Lib/weakref.py`). Both are `collections.abc.MutableMapping`
//! subclasses keeping their state in the instance attributes CPython uses
//! (`data`, `_remove`, `_pending_removals`, `_iterating`, `_dirty_len`).

use super::args::{Sig, bind};
use super::iteration::{
    Container, IterKind, call_ref, data_items, generator, new_remover, remove_dead_weakref,
    run_deferred_exits, with_guard,
};
use super::reference::{make_keyed_ref, make_ref};
use super::support::{
    address, attr, builtin, call, call_kw, call_method, class_of, classes, contains, delitem,
    getitem, hasattr, isinstance, len, list_pop, new_like, raise_new, set_attr, setitem, truthy,
    try_except,
};
use super::weakset::{commit_if_pending, ref_or_none};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PySet, Value};

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        posonly: 0,
        defaults,
        var_pos: false,
        var_kw: false,
    }
}

fn this_only(qualname: &'static str, args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(bind(&sig(qualname, &["self"], 0), args)?.req(0))
}

fn self_and(
    qualname: &'static str,
    name: &'static [&'static str],
    args: &[ExpandedCallArg],
) -> Result<(Value, Value)> {
    let mut bound = bind(&sig(qualname, name, 0), args)?;
    Ok((bound.req(0), bound.req(1)))
}

/// `"<%s at %#x>" % (self.__class__.__name__, id(self))`.
fn mapping_repr(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let class = class_of(interp, this)?;
    let name = interp.get_attr(&class, "__name__")?;
    let name = call(interp, builtin("str"), &[name])?;
    Ok(Value::string(format!(
        "<{} at {}>",
        name.as_str().unwrap_or_default(),
        address(this)
    )))
}

/// `isinstance(other, _collections_abc.Mapping)`.
fn is_mapping(interp: &mut Interpreter, other: &Value) -> Result<bool> {
    let abc = interp.load_module("_collections_abc")?;
    let mapping = interp.get_attr(&abc, "Mapping")?;
    isinstance(interp, other, mapping)
}

/// `copy.deepcopy(value, memo)`.
fn deepcopy(interp: &mut Interpreter, value: &Value, memo: &Value) -> Result<Value> {
    let module = interp.load_module("copy")?;
    let deepcopy = interp.get_attr(&module, "deepcopy")?;
    call(interp, deepcopy, &[value.clone(), memo.clone()])
}

/// The `(key, value)` pairs of `other.items()`.
fn mapping_items(interp: &mut Interpreter, other: &Value) -> Result<Vec<(Value, Value)>> {
    data_items(interp, other)
}

/// `__ior__`: `self.update(other); return self`.
pub(super) fn ior(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
) -> Result<Value> {
    let (this, other) = self_and(qualname, &["self", "other"], args)?;
    call_method(interp, &this, "update", &[other])?;
    Ok(this)
}

/// `__or__`: `c = self.copy(); c.update(other); return c` for a mapping.
pub(super) fn or(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
) -> Result<Value> {
    let (this, other) = self_and(qualname, &["self", "other"], args)?;
    if !is_mapping(interp, &other)? {
        return Ok(Value::not_implemented());
    }
    let copy = call_method(interp, &this, "copy", &[])?;
    call_method(interp, &copy, "update", &[other])?;
    Ok(copy)
}

/// `__ror__`: `c = self.__class__(); c.update(other); c.update(self)`.
pub(super) fn ror(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
) -> Result<Value> {
    let (this, other) = self_and(qualname, &["self", "other"], args)?;
    if !is_mapping(interp, &other)? {
        return Ok(Value::not_implemented());
    }
    let copy = new_like(interp, &this, &[])?;
    call_method(interp, &copy, "update", &[other])?;
    call_method(interp, &copy, "update", &[this])?;
    Ok(copy)
}

// ===========================================================================
// WeakValueDictionary
// ===========================================================================

const VALUE_INIT: Sig = Sig {
    qualname: "WeakValueDictionary.__init__",
    params: &["self", "other"],
    posonly: 2,
    defaults: 1,
    var_pos: false,
    var_kw: true,
};

const VALUE_UPDATE: Sig = Sig {
    qualname: "WeakValueDictionary.update",
    params: &["self", "other"],
    posonly: 2,
    defaults: 1,
    var_pos: false,
    var_kw: true,
};

/// `WeakValueDictionary.__init__(self, other=(), /, **kw)`.
pub(super) fn value_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    run_deferred_exits(interp);
    let mut bound = bind(&VALUE_INIT, args)?;
    let this = bound.req(0);
    let other = bound.opt(1).unwrap_or_else(|| Value::tuple(Vec::new()));
    let kwargs = std::mem::take(&mut bound.var_kw);
    let remove = new_remover(interp, &this, Container::ValueDict)?;
    set_attr(interp, &this, "_remove", remove)?;
    set_attr(interp, &this, "_pending_removals", Value::list(Vec::new()))?;
    set_attr(interp, &this, "_iterating", Value::set(PySet::default()))?;
    set_attr(interp, &this, "data", Value::dict(PyDict::default()))?;
    let update = interp.get_attr(&this, "update")?;
    call_kw(interp, update, &[other], &kwargs)?;
    Ok(Value::none())
}

/// `WeakValueDictionary._commit_removals(self)`.
pub(super) fn value_commit_removals(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = this_only("WeakValueDictionary._commit_removals", args)?;
    let pending = attr(interp, &this, "_pending_removals")?;
    let data = attr(interp, &this, "data")?;
    while let Some(key) = list_pop(interp, &pending)? {
        remove_dead_weakref(interp, &data, &key)?;
    }
    Ok(Value::none())
}

/// `WeakValueDictionary.__getitem__(self, key)`.
pub(super) fn value_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, key) = self_and("WeakValueDictionary.__getitem__", &["self", "key"], args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    let wr = getitem(interp, &data, &key)?;
    let obj = call_ref(interp, &wr)?;
    if obj.is_none() {
        return Err(raise_new(interp, "KeyError", &[key]));
    }
    Ok(obj)
}

/// `WeakValueDictionary.__delitem__(self, key)`.
pub(super) fn value_delitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, key) = self_and("WeakValueDictionary.__delitem__", &["self", "key"], args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    delitem(interp, &data, &key)?;
    Ok(Value::none())
}

/// `WeakValueDictionary.__len__(self)`.
pub(super) fn value_len(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("WeakValueDictionary.__len__", args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    len(interp, &data).map(Value::int)
}

/// `WeakValueDictionary.__contains__(self, key)`.
pub(super) fn value_contains(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, key) = self_and("WeakValueDictionary.__contains__", &["self", "key"], args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    let found = try_except("KeyError", || getitem(interp, &data, &key))?;
    let Ok(wr) = found else {
        return Ok(Value::bool_(false));
    };
    let obj = call_ref(interp, &wr)?;
    Ok(Value::bool_(!obj.is_none()))
}

/// `WeakValueDictionary.__repr__(self)`.
pub(super) fn value_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("WeakValueDictionary.__repr__", args)?;
    mapping_repr(interp, &this)
}

/// `self.data[key] = KeyedRef(value, self._remove, key)`.
fn value_store(
    interp: &mut Interpreter,
    this: &Value,
    data: &Value,
    key: &Value,
    value: &Value,
) -> Result<()> {
    let remove = attr(interp, this, "_remove")?;
    let wr = make_keyed_ref(interp, value, &remove, key)?;
    setitem(interp, data, key, &wr)
}

/// `WeakValueDictionary.__setitem__(self, key, value)`.
pub(super) fn value_setitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &sig(
            "WeakValueDictionary.__setitem__",
            &["self", "key", "value"],
            0,
        ),
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let value = bound.req(2);
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    value_store(interp, &this, &data, &key, &value)?;
    Ok(Value::none())
}

/// `WeakValueDictionary.copy(self)`.
pub(super) fn value_copy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("WeakValueDictionary.copy", args)?;
    commit_if_pending(interp, &this)?;
    let class = classes()?.value_dict.clone();
    let new = call(interp, Value::py_class(class), &[])?;
    with_guard(interp, &this, |interp| {
        let data = attr(interp, &this, "data")?;
        for (key, wr) in data_items(interp, &data)? {
            let obj = call_ref(interp, &wr)?;
            if !obj.is_none() {
                setitem(interp, &new, &key, &obj)?;
            }
        }
        Ok(())
    })?;
    Ok(new)
}

/// `WeakValueDictionary.__deepcopy__(self, memo)`.
pub(super) fn value_deepcopy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, memo) = self_and("WeakValueDictionary.__deepcopy__", &["self", "memo"], args)?;
    commit_if_pending(interp, &this)?;
    let new = new_like(interp, &this, &[])?;
    with_guard(interp, &this, |interp| {
        let data = attr(interp, &this, "data")?;
        for (key, wr) in data_items(interp, &data)? {
            let obj = call_ref(interp, &wr)?;
            if !obj.is_none() {
                let key = deepcopy(interp, &key, &memo)?;
                setitem(interp, &new, &key, &obj)?;
            }
        }
        Ok(())
    })?;
    Ok(new)
}

/// `WeakValueDictionary.get(self, key, default=None)`.
pub(super) fn value_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &sig("WeakValueDictionary.get", &["self", "key", "default"], 1),
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let default = bound.or_none(2);
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    let found = try_except("KeyError", || getitem(interp, &data, &key))?;
    let Ok(wr) = found else {
        return Ok(default);
    };
    let obj = call_ref(interp, &wr)?;
    Ok(if obj.is_none() { default } else { obj })
}

/// One of the generator methods (`keys`, `items`, `values`, `itervaluerefs`).
pub(super) fn value_iter(
    args: &[ExpandedCallArg],
    qualname: &'static str,
    kind: IterKind,
) -> Result<Value> {
    let this = this_only(qualname, args)?;
    Ok(generator(kind, this))
}

/// `WeakValueDictionary.popitem(self)`.
pub(super) fn value_popitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("WeakValueDictionary.popitem", args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    loop {
        let item = call_method(interp, &data, "popitem", &[])?;
        let Some([key, wr]) = item.as_tuple() else {
            return Err(super::support::type_error("cannot unpack non-pair"));
        };
        let (key, wr) = (key.clone(), wr.clone());
        let obj = call_ref(interp, &wr)?;
        if !obj.is_none() {
            return Ok(Value::tuple(vec![key, obj]));
        }
    }
}

/// `WeakValueDictionary.pop(self, key, *args)`.
pub(super) fn value_pop(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig {
            qualname: "WeakValueDictionary.pop",
            params: &["self", "key"],
            posonly: 0,
            defaults: 0,
            var_pos: true,
            var_kw: false,
        },
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let rest = std::mem::take(&mut bound.var_pos);
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    let popped = try_except("KeyError", || {
        let wr = call_method(interp, &data, "pop", std::slice::from_ref(&key))?;
        call(interp, wr, &[])
    })?;
    let obj = popped.unwrap_or_else(|_| Value::none());
    if obj.is_none() {
        if let Some(default) = rest.into_iter().next() {
            return Ok(default);
        }
        return Err(raise_new(interp, "KeyError", &[key]));
    }
    Ok(obj)
}

/// `WeakValueDictionary.setdefault(self, key, default=None)`.
pub(super) fn value_setdefault(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(
        &sig(
            "WeakValueDictionary.setdefault",
            &["self", "key", "default"],
            1,
        ),
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let default = bound.or_none(2);
    run_deferred_exits(interp);
    let data = attr(interp, &this, "data")?;
    let found = try_except("KeyError", || {
        let wr = getitem(interp, &data, &key)?;
        call(interp, wr, &[])
    })?;
    let obj = found.unwrap_or_else(|_| Value::none());
    if obj.is_none() {
        commit_if_pending(interp, &this)?;
        let data = attr(interp, &this, "data")?;
        value_store(interp, &this, &data, &key, &default)?;
        return Ok(default);
    }
    Ok(obj)
}

/// `WeakValueDictionary.update(self, other=None, /, **kwargs)`.
pub(super) fn value_update(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&VALUE_UPDATE, args)?;
    let this = bound.req(0);
    let other = bound.or_none(1);
    let kwargs = std::mem::take(&mut bound.var_kw);
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    if !other.is_none() {
        let other = if hasattr(interp, &other, "items")? {
            other
        } else {
            call(interp, builtin("dict"), &[other])?
        };
        for (key, value) in mapping_items(interp, &other)? {
            value_store(interp, &this, &data, &key, &value)?;
        }
    }
    for (key, value) in kwargs {
        value_store(interp, &this, &data, &Value::string(&key), &value)?;
    }
    Ok(Value::none())
}

/// `WeakValueDictionary.valuerefs(self)`.
pub(super) fn value_valuerefs(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("WeakValueDictionary.valuerefs", args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    let values = call_method(interp, &data, "values", &[])?;
    call(interp, builtin("list"), &[values])
}

// ===========================================================================
// WeakKeyDictionary
// ===========================================================================

const KEY_INIT: Sig = sig("WeakKeyDictionary.__init__", &["self", "dict"], 1);

const KEY_UPDATE: Sig = Sig {
    qualname: "WeakKeyDictionary.update",
    params: &["self", "dict"],
    posonly: 2,
    defaults: 1,
    var_pos: false,
    var_kw: true,
};

/// `WeakKeyDictionary.__init__(self, dict=None)`.
pub(super) fn key_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    run_deferred_exits(interp);
    let mut bound = bind(&KEY_INIT, args)?;
    let this = bound.req(0);
    let initial = bound.or_none(1);
    set_attr(interp, &this, "data", Value::dict(PyDict::default()))?;
    let remove = new_remover(interp, &this, Container::KeyDict)?;
    set_attr(interp, &this, "_remove", remove)?;
    set_attr(interp, &this, "_pending_removals", Value::list(Vec::new()))?;
    set_attr(interp, &this, "_iterating", Value::set(PySet::default()))?;
    set_attr(interp, &this, "_dirty_len", Value::bool_(false))?;
    if !initial.is_none() {
        call_method(interp, &this, "update", &[initial])?;
    }
    Ok(Value::none())
}

/// `WeakKeyDictionary._commit_removals(self)`.
pub(super) fn key_commit_removals(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = this_only("WeakKeyDictionary._commit_removals", args)?;
    let pending = attr(interp, &this, "_pending_removals")?;
    let data = attr(interp, &this, "data")?;
    while let Some(key) = list_pop(interp, &pending)? {
        let _ = try_except("KeyError", || delitem(interp, &data, &key))?;
    }
    Ok(Value::none())
}

/// `WeakKeyDictionary._scrub_removals(self)`.
pub(super) fn key_scrub_removals(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = this_only("WeakKeyDictionary._scrub_removals", args)?;
    let data = attr(interp, &this, "data")?;
    let pending = attr(interp, &this, "_pending_removals")?;
    let mut kept = Vec::new();
    for key in super::support::collect(interp, &pending)? {
        if contains(interp, &data, &key)? {
            kept.push(key);
        }
    }
    set_attr(interp, &this, "_pending_removals", Value::list(kept))?;
    set_attr(interp, &this, "_dirty_len", Value::bool_(false))?;
    Ok(Value::none())
}

fn set_dirty(interp: &mut Interpreter, this: &Value) -> Result<()> {
    set_attr(interp, this, "_dirty_len", Value::bool_(true))
}

/// `WeakKeyDictionary.__delitem__(self, key)`.
pub(super) fn key_delitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, key) = self_and("WeakKeyDictionary.__delitem__", &["self", "key"], args)?;
    run_deferred_exits(interp);
    set_dirty(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    let wr = make_ref(interp, &key, &Value::none())?;
    delitem(interp, &data, &wr)?;
    Ok(Value::none())
}

/// `WeakKeyDictionary.__getitem__(self, key)`.
pub(super) fn key_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, key) = self_and("WeakKeyDictionary.__getitem__", &["self", "key"], args)?;
    run_deferred_exits(interp);
    let data = attr(interp, &this, "data")?;
    let wr = make_ref(interp, &key, &Value::none())?;
    getitem(interp, &data, &wr)
}

/// `WeakKeyDictionary.__len__(self)`.
pub(super) fn key_len(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("WeakKeyDictionary.__len__", args)?;
    run_deferred_exits(interp);
    let dirty = attr(interp, &this, "_dirty_len")?;
    if truthy(interp, &dirty)? {
        let pending = attr(interp, &this, "_pending_removals")?;
        if truthy(interp, &pending)? {
            call_method(interp, &this, "_scrub_removals", &[])?;
        }
    }
    let data = attr(interp, &this, "data")?;
    let pending = attr(interp, &this, "_pending_removals")?;
    Ok(Value::int(len(interp, &data)? - len(interp, &pending)?))
}

/// `WeakKeyDictionary.__repr__(self)`.
pub(super) fn key_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("WeakKeyDictionary.__repr__", args)?;
    mapping_repr(interp, &this)
}

/// `self.data[ref(key, self._remove)] = value`.
fn key_store(
    interp: &mut Interpreter,
    this: &Value,
    data: &Value,
    key: &Value,
    value: &Value,
) -> Result<()> {
    let remove = attr(interp, this, "_remove")?;
    let wr = make_ref(interp, key, &remove)?;
    setitem(interp, data, &wr, value)
}

/// `WeakKeyDictionary.__setitem__(self, key, value)`.
pub(super) fn key_setitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &sig(
            "WeakKeyDictionary.__setitem__",
            &["self", "key", "value"],
            0,
        ),
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let value = bound.req(2);
    run_deferred_exits(interp);
    let data = attr(interp, &this, "data")?;
    key_store(interp, &this, &data, &key, &value)?;
    Ok(Value::none())
}

/// `WeakKeyDictionary.copy(self)`.
pub(super) fn key_copy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("WeakKeyDictionary.copy", args)?;
    run_deferred_exits(interp);
    let class = classes()?.key_dict.clone();
    let new = call(interp, Value::py_class(class), &[])?;
    with_guard(interp, &this, |interp| {
        let data = attr(interp, &this, "data")?;
        for (wr, value) in data_items(interp, &data)? {
            let obj = call_ref(interp, &wr)?;
            if !obj.is_none() {
                setitem(interp, &new, &obj, &value)?;
            }
        }
        Ok(())
    })?;
    Ok(new)
}

/// `WeakKeyDictionary.__deepcopy__(self, memo)`.
pub(super) fn key_deepcopy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, memo) = self_and("WeakKeyDictionary.__deepcopy__", &["self", "memo"], args)?;
    run_deferred_exits(interp);
    let new = new_like(interp, &this, &[])?;
    with_guard(interp, &this, |interp| {
        let data = attr(interp, &this, "data")?;
        for (wr, value) in data_items(interp, &data)? {
            let obj = call_ref(interp, &wr)?;
            if !obj.is_none() {
                let value = deepcopy(interp, &value, &memo)?;
                setitem(interp, &new, &obj, &value)?;
            }
        }
        Ok(())
    })?;
    Ok(new)
}

/// `WeakKeyDictionary.get(self, key, default=None)`.
pub(super) fn key_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &sig("WeakKeyDictionary.get", &["self", "key", "default"], 1),
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let default = bound.or_none(2);
    run_deferred_exits(interp);
    let data = attr(interp, &this, "data")?;
    let wr = make_ref(interp, &key, &Value::none())?;
    call_method(interp, &data, "get", &[wr, default])
}

/// `WeakKeyDictionary.__contains__(self, key)`.
pub(super) fn key_contains(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, key) = self_and("WeakKeyDictionary.__contains__", &["self", "key"], args)?;
    run_deferred_exits(interp);
    let Some(wr) = ref_or_none(interp, &key)? else {
        return Ok(Value::bool_(false));
    };
    let data = attr(interp, &this, "data")?;
    contains(interp, &data, &wr).map(Value::bool_)
}

/// `WeakKeyDictionary.keyrefs(self)`.
pub(super) fn key_keyrefs(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("WeakKeyDictionary.keyrefs", args)?;
    run_deferred_exits(interp);
    let data = attr(interp, &this, "data")?;
    call(interp, builtin("list"), &[data])
}

/// `WeakKeyDictionary.popitem(self)`.
pub(super) fn key_popitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("WeakKeyDictionary.popitem", args)?;
    run_deferred_exits(interp);
    set_dirty(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    loop {
        let item = call_method(interp, &data, "popitem", &[])?;
        let Some([wr, value]) = item.as_tuple() else {
            return Err(super::support::type_error("cannot unpack non-pair"));
        };
        let (wr, value) = (wr.clone(), value.clone());
        let obj = call_ref(interp, &wr)?;
        if !obj.is_none() {
            return Ok(Value::tuple(vec![obj, value]));
        }
    }
}

/// `WeakKeyDictionary.pop(self, key, *args)`.
pub(super) fn key_pop(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig {
            qualname: "WeakKeyDictionary.pop",
            params: &["self", "key"],
            posonly: 0,
            defaults: 0,
            var_pos: true,
            var_kw: false,
        },
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let rest = std::mem::take(&mut bound.var_pos);
    run_deferred_exits(interp);
    set_dirty(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    let wr = make_ref(interp, &key, &Value::none())?;
    let mut call_args = vec![wr];
    call_args.extend(rest);
    call_method(interp, &data, "pop", &call_args)
}

/// `WeakKeyDictionary.setdefault(self, key, default=None)`.
pub(super) fn key_setdefault(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &sig(
            "WeakKeyDictionary.setdefault",
            &["self", "key", "default"],
            1,
        ),
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let default = bound.or_none(2);
    run_deferred_exits(interp);
    let remove = attr(interp, &this, "_remove")?;
    let wr = make_ref(interp, &key, &remove)?;
    let data = attr(interp, &this, "data")?;
    call_method(interp, &data, "setdefault", &[wr, default])
}

/// `WeakKeyDictionary.update(self, dict=None, /, **kwargs)`.
pub(super) fn key_update(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&KEY_UPDATE, args)?;
    let this = bound.req(0);
    let other = bound.or_none(1);
    let kwargs = std::mem::take(&mut bound.var_kw);
    run_deferred_exits(interp);
    let data = attr(interp, &this, "data")?;
    if !other.is_none() {
        let other = if hasattr(interp, &other, "items")? {
            other
        } else {
            call(interp, builtin("dict"), &[other])?
        };
        for (key, value) in mapping_items(interp, &other)? {
            key_store(interp, &this, &data, &key, &value)?;
        }
    }
    if !kwargs.is_empty() {
        let mut dict = PyDict::default();
        for (name, value) in kwargs {
            dict.insert(crate::value::PyKey::str_from(&name), value);
        }
        call_method(interp, &this, "update", &[Value::dict(dict)])?;
    }
    Ok(Value::none())
}

/// One of the generator methods (`keys`, `items`, `values`).
pub(super) fn key_iter(
    args: &[ExpandedCallArg],
    qualname: &'static str,
    kind: IterKind,
) -> Result<Value> {
    let this = this_only(qualname, args)?;
    Ok(generator(kind, this))
}
