//! `collections.UserDict` — a port of the pure-Python class in CPython 3.12's
//! `Lib/collections/__init__.py`. The wrapped mapping lives in the ordinary
//! instance attribute `data` and every operation goes through the Python
//! protocol, so subclasses (`__missing__`, overridden `update`, ...) behave as
//! in CPython.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value, ValueKind};

use super::args::{Sig, bind};
use super::protocol::{
    binop, call, call_method, contains, delitem, getitem, inplace, instance_class,
    is_builtin_instance, iter, len, new_like, next, raise_new, repr, setitem, try_except_named,
};
use super::{
    CanonicalCollectionKind, is_canonical_collection_class,
    is_canonical_collection_class_or_subclass,
};

fn data(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    super::protocol::instance_attr(interp, this, "data")
}

/// `isinstance(value, UserDict)`.
fn is_user_dict(value: &Value) -> bool {
    instance_class(value).is_some_and(|class| {
        is_canonical_collection_class_or_subclass(&class, CanonicalCollectionKind::UserDict)
    })
}

const INIT: Sig<'static> = Sig {
    qualname: "UserDict.__init__",
    params: &["self", "dict"],
    posonly: 2,
    defaults: 1,
    var_pos: false,
    kwonly: &[],
    var_kw: true,
};

/// `__init__(self, dict=None, /, **kwargs)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&INIT, args)?;
    let this = bound.req(0);
    let initial = bound.or_none(1);
    let kwargs = std::mem::take(&mut bound.var_kw);
    interp.assign_attr(this.clone(), "data", Value::dict(PyDict::default()))?;
    if !initial.is_none() {
        call_method(interp, &this, "update", &[initial])?;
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

/// `__len__(self)`: `len(self.data)`.
pub(super) fn length(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserDict.__len__", &["self"]), args)?;
    let this = bound.req(0);
    let data = data(interp, &this)?;
    Ok(Value::int(len(interp, &data)?))
}

/// `__getitem__(self, key)`.
pub(super) fn get_item(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserDict.__getitem__", &["self", "key"]), args)?;
    let this = bound.req(0);
    let key = bound.req(1);
    let data = data(interp, &this)?;
    if contains(interp, &data, &key)? {
        return getitem(interp, &data, &key);
    }
    let class = super::protocol::class_of(interp, &this)?;
    if let Ok(missing) =
        try_except_named("AttributeError", || interp.get_attr(&class, "__missing__"))?
    {
        return call(interp, missing, &[this, key]);
    }
    Err(raise_new(interp, "KeyError", &[key]))
}

/// `__setitem__(self, key, item)`: `self.data[key] = item`.
pub(super) fn set_item(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::plain("UserDict.__setitem__", &["self", "key", "item"]),
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let item = bound.req(2);
    let data = data(interp, &this)?;
    setitem(interp, &data, &key, &item)?;
    Ok(Value::none())
}

/// `__delitem__(self, key)`: `del self.data[key]`.
pub(super) fn del_item(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserDict.__delitem__", &["self", "key"]), args)?;
    let this = bound.req(0);
    let key = bound.req(1);
    let data = data(interp, &this)?;
    delitem(interp, &data, &key)?;
    Ok(Value::none())
}

/// `__iter__(self)`: `iter(self.data)`.
pub(super) fn iterate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserDict.__iter__", &["self"]), args)?;
    let this = bound.req(0);
    let data = data(interp, &this)?;
    iter(interp, &data)
}

/// `__contains__(self, key)`: `key in self.data`.
pub(super) fn has(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserDict.__contains__", &["self", "key"]), args)?;
    let this = bound.req(0);
    let key = bound.req(1);
    let data = data(interp, &this)?;
    Ok(Value::bool_(contains(interp, &data, &key)?))
}

/// `get(self, key, default=None)`.
pub(super) fn get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::with_defaults("UserDict.get", &["self", "key", "default"], 1),
        args,
    )?;
    let this = bound.req(0);
    let key = bound.req(1);
    let default = bound.or_none(2);
    if contains(interp, &this, &key)? {
        return getitem(interp, &this, &key);
    }
    Ok(default)
}

/// `__repr__(self)`: `repr(self.data)`.
pub(super) fn user_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserDict.__repr__", &["self"]), args)?;
    let this = bound.req(0);
    let data = data(interp, &this)?;
    Ok(Value::string(repr(interp, &data)?))
}

/// `__or__(self, other)`.
pub(super) fn or(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserDict.__or__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let right = if is_user_dict(&other) {
        data(interp, &other)?
    } else if is_builtin_instance(&other, "dict") {
        other
    } else {
        return Ok(Value::not_implemented());
    };
    let left = data(interp, &this)?;
    let merged = binop(interp, &left, BinaryOp::BitOr, &right)?;
    new_like(interp, &this, &[merged])
}

/// `__ror__(self, other)`.
pub(super) fn ror(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserDict.__ror__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let left = if is_user_dict(&other) {
        data(interp, &other)?
    } else if is_builtin_instance(&other, "dict") {
        other
    } else {
        return Ok(Value::not_implemented());
    };
    let right = data(interp, &this)?;
    let merged = binop(interp, &left, BinaryOp::BitOr, &right)?;
    new_like(interp, &this, &[merged])
}

/// `__ior__(self, other)`.
pub(super) fn ior(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserDict.__ior__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let other = if is_user_dict(&other) {
        data(interp, &other)?
    } else {
        other
    };
    let current = data(interp, &this)?;
    let updated = inplace(interp, &current, BinaryOp::BitOr, &other)?;
    interp.assign_attr(this.clone(), "data", updated)?;
    Ok(this)
}

/// `__copy__(self)`: a new instance sharing every attribute but a copied
/// `data`.
pub(super) fn dunder_copy(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    copy_data: fn(&mut Interpreter, &Value) -> Result<Value>,
) -> Result<Value> {
    let mut bound = bind(&Sig::plain(qualname, &["self"]), args)?;
    let this = bound.req(0);
    let class = super::protocol::class_of(interp, &this)?;
    let new = interp.get_attr(&class, "__new__")?;
    let inst = call(interp, new, std::slice::from_ref(&class))?;
    let inst_dict = interp.get_attr(&inst, "__dict__")?;
    let self_dict = interp.get_attr(&this, "__dict__")?;
    // `inst.__dict__.update(self.__dict__)`; the instance namespace view
    // only accepts a real dict, so pass its snapshot.
    let snapshot = call_method(interp, &self_dict, "copy", &[])?;
    call_method(interp, &inst_dict, "update", &[snapshot])?;
    let current = getitem(interp, &self_dict, &Value::string("data"))?;
    let copied = copy_data(interp, &current)?;
    setitem(interp, &inst_dict, &Value::string("data"), &copied)?;
    Ok(inst)
}

/// `self.__dict__["data"].copy()`.
pub(super) fn copy_dict_data(interp: &mut Interpreter, data: &Value) -> Result<Value> {
    call_method(interp, data, "copy", &[])
}

/// `copy(self)`.
pub(super) fn copy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserDict.copy", &["self"]), args)?;
    let this = bound.req(0);
    // if self.__class__ is UserDict: return UserDict(self.data.copy())
    let class_value = super::protocol::class_of(interp, &this)?;
    let exact = matches!(
        class_value.kind(),
        ValueKind::PyClass(class)
            if is_canonical_collection_class(class, CanonicalCollectionKind::UserDict)
    );
    if exact {
        let current = data(interp, &this)?;
        let copied = call_method(interp, &current, "copy", &[])?;
        return call(interp, class_value, &[copied]);
    }
    let copy_module = interp.load_module("copy")?;
    let current = data(interp, &this)?;
    interp.assign_attr(this.clone(), "data", Value::dict(PyDict::default()))?;
    let copied = call_method(interp, &copy_module, "copy", std::slice::from_ref(&this));
    interp.assign_attr(this.clone(), "data", current)?;
    let copied = copied?;
    call_method(interp, &copied, "update", std::slice::from_ref(&this))?;
    Ok(copied)
}

/// `fromkeys(cls, iterable, value=None)` (classmethod).
pub(super) fn fromkeys(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::with_defaults("UserDict.fromkeys", &["cls", "iterable", "value"], 1),
        args,
    )?;
    let cls = bound.req(0);
    let iterable = bound.req(1);
    let value = bound.or_none(2);
    let result = call(interp, cls, &[])?;
    let iterator = iter(interp, &iterable)?;
    while let Some(key) = next(interp, &iterator)? {
        setitem(interp, &result, &key, &value)?;
    }
    Ok(result)
}
