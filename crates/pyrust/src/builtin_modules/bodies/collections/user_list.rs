//! `collections.UserList` — a port of the pure-Python class in CPython 3.12's
//! `Lib/collections/__init__.py`. The wrapped list lives in the ordinary
//! instance attribute `data`; every operation goes through the Python
//! protocol so subclasses behave as in CPython.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, value_class};
use crate::value::{Value, ValueKind};

use super::args::{Sig, bind};
use super::protocol::{
    binop, builtin_type, call, call_method, call_method_kw, contains, delitem, full_slice, getitem,
    inplace, instance_class, isinstance, len, new_like, repr, setitem,
};
use super::{CanonicalCollectionKind, is_canonical_collection_class_or_subclass};

fn data(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    super::protocol::instance_attr(interp, this, "data")
}

/// `isinstance(value, UserList)`.
fn is_user_list(value: &Value) -> bool {
    instance_class(value).is_some_and(|class| {
        is_canonical_collection_class_or_subclass(&class, CanonicalCollectionKind::UserList)
    })
}

/// `isinstance(other, type(self.data))`.
fn same_kind_as_data(interp: &mut Interpreter, other: &Value, data: &Value) -> Result<bool> {
    if matches!(data.kind(), ValueKind::List(_)) {
        return Ok(super::protocol::is_builtin_instance(other, "list"));
    }
    isinstance(interp, other, value_class(data))
}

/// `__init__(self, initlist=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::with_defaults("UserList.__init__", &["self", "initlist"], 1),
        args,
    )?;
    let this = bound.req(0);
    let initlist = bound.or_none(1);
    interp.assign_attr(this.clone(), "data", Value::list(Vec::new()))?;
    if initlist.is_none() {
        return Ok(Value::none());
    }
    if matches!(initlist.kind(), ValueKind::List(_)) {
        // self.data[:] = initlist
        let data = data(interp, &this)?;
        setitem(interp, &data, &full_slice(), &initlist)?;
    } else if is_user_list(&initlist) {
        // self.data[:] = initlist.data[:]
        let source = data(interp, &initlist)?;
        let copied = getitem(interp, &source, &full_slice())?;
        let data = data(interp, &this)?;
        setitem(interp, &data, &full_slice(), &copied)?;
    } else {
        let list = call(interp, builtin_type("list"), &[initlist])?;
        interp.assign_attr(this, "data", list)?;
    }
    Ok(Value::none())
}

/// `__repr__(self)`: `repr(self.data)`.
pub(super) fn user_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.__repr__", &["self"]), args)?;
    let this = bound.req(0);
    let data = data(interp, &this)?;
    Ok(Value::string(repr(interp, &data)?))
}

/// `self.__cast(other)`.
fn cast(interp: &mut Interpreter, other: Value) -> Result<Value> {
    if is_user_list(&other) {
        data(interp, &other)
    } else {
        Ok(other)
    }
}

/// `__lt__` / `__le__` / `__eq__` / `__gt__` / `__ge__`:
/// `self.data <op> self.__cast(other)`.
pub(super) fn compare(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    op: BinaryOp,
) -> Result<Value> {
    let mut bound = bind(&Sig::plain(qualname, &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let data = data(interp, &this)?;
    let other = cast(interp, other)?;
    binop(interp, &data, op, &other)
}

/// `__contains__(self, item)`: `item in self.data`.
pub(super) fn has(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::plain("UserList.__contains__", &["self", "item"]),
        args,
    )?;
    let this = bound.req(0);
    let item = bound.req(1);
    let data = data(interp, &this)?;
    Ok(Value::bool_(contains(interp, &data, &item)?))
}

/// `__len__(self)`: `len(self.data)`.
pub(super) fn length(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.__len__", &["self"]), args)?;
    let this = bound.req(0);
    let data = data(interp, &this)?;
    Ok(Value::int(len(interp, &data)?))
}

/// `__getitem__(self, i)`: slices wrap the result in `self.__class__`.
pub(super) fn get_item(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.__getitem__", &["self", "i"]), args)?;
    let this = bound.req(0);
    let index = bound.req(1);
    let data = data(interp, &this)?;
    let is_slice = pyrust_builtins::slice::is_slice(&index);
    let item = getitem(interp, &data, &index)?;
    if is_slice {
        new_like(interp, &this, &[item])
    } else {
        Ok(item)
    }
}

/// `__setitem__(self, i, item)`: `self.data[i] = item`.
pub(super) fn set_item(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::plain("UserList.__setitem__", &["self", "i", "item"]),
        args,
    )?;
    let this = bound.req(0);
    let index = bound.req(1);
    let item = bound.req(2);
    let data = data(interp, &this)?;
    setitem(interp, &data, &index, &item)?;
    Ok(Value::none())
}

/// `__delitem__(self, i)`: `del self.data[i]`.
pub(super) fn del_item(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.__delitem__", &["self", "i"]), args)?;
    let this = bound.req(0);
    let index = bound.req(1);
    let data = data(interp, &this)?;
    delitem(interp, &data, &index)?;
    Ok(Value::none())
}

/// `__add__(self, other)`.
pub(super) fn add(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.__add__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let data = data(interp, &this)?;
    let right = if is_user_list(&other) {
        self::data(interp, &other)?
    } else if same_kind_as_data(interp, &other, &data)? {
        other
    } else {
        call(interp, builtin_type("list"), &[other])?
    };
    let joined = binop(interp, &data, BinaryOp::Add, &right)?;
    new_like(interp, &this, &[joined])
}

/// `__radd__(self, other)`.
pub(super) fn radd(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.__radd__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let data = data(interp, &this)?;
    let left = if is_user_list(&other) {
        self::data(interp, &other)?
    } else if same_kind_as_data(interp, &other, &data)? {
        other
    } else {
        call(interp, builtin_type("list"), &[other])?
    };
    let joined = binop(interp, &left, BinaryOp::Add, &data)?;
    new_like(interp, &this, &[joined])
}

/// `__iadd__(self, other)`.
pub(super) fn iadd(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.__iadd__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let data = data(interp, &this)?;
    let right = if is_user_list(&other) {
        self::data(interp, &other)?
    } else if same_kind_as_data(interp, &other, &data)? {
        other
    } else {
        call(interp, builtin_type("list"), &[other])?
    };
    let updated = inplace(interp, &data, BinaryOp::Add, &right)?;
    interp.assign_attr(this.clone(), "data", updated)?;
    Ok(this)
}

/// `__mul__(self, n)` (also `__rmul__`).
pub(super) fn mul(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.__mul__", &["self", "n"]), args)?;
    let this = bound.req(0);
    let n = bound.req(1);
    let data = data(interp, &this)?;
    let repeated = binop(interp, &data, BinaryOp::Mul, &n)?;
    new_like(interp, &this, &[repeated])
}

/// `__imul__(self, n)`.
pub(super) fn imul(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.__imul__", &["self", "n"]), args)?;
    let this = bound.req(0);
    let n = bound.req(1);
    let data = data(interp, &this)?;
    let updated = inplace(interp, &data, BinaryOp::Mul, &n)?;
    interp.assign_attr(this.clone(), "data", updated)?;
    Ok(this)
}

/// `self.__dict__["data"][:]`.
pub(super) fn copy_list_data(interp: &mut Interpreter, data: &Value) -> Result<Value> {
    getitem(interp, data, &full_slice())
}

/// `self.data.<method>(*args)` returning `None` (`append`, `insert`,
/// `remove`, `clear`, `reverse`, ...).
pub(super) fn delegate_none(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    sig: &Sig<'static>,
    method: &str,
) -> Result<Value> {
    let mut bound = bind(sig, args)?;
    let this = bound.req(0);
    let mut call_args: Vec<Value> = (1..sig.params.len()).map(|i| bound.req(i)).collect();
    call_args.append(&mut bound.var_pos);
    let data = data(interp, &this)?;
    call_method(interp, &data, method, &call_args)?;
    Ok(Value::none())
}

/// `return self.data.<method>(*args)` (`count`, `index`).
pub(super) fn delegate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    sig: &Sig<'static>,
    method: &str,
) -> Result<Value> {
    let mut bound = bind(sig, args)?;
    let this = bound.req(0);
    let mut call_args: Vec<Value> = (1..sig.params.len()).map(|i| bound.req(i)).collect();
    call_args.append(&mut bound.var_pos);
    let data = data(interp, &this)?;
    call_method(interp, &data, method, &call_args)
}

/// `pop(self, i=-1)`: `return self.data.pop(i)`.
pub(super) fn pop(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::with_defaults("UserList.pop", &["self", "i"], 1), args)?;
    let this = bound.req(0);
    let index = bound.take(1).unwrap_or_else(|| Value::int(-1));
    let data = data(interp, &this)?;
    call_method(interp, &data, "pop", &[index])
}

/// `copy(self)`: `self.__class__(self)`.
pub(super) fn copy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.copy", &["self"]), args)?;
    let this = bound.req(0);
    new_like(interp, &this, std::slice::from_ref(&this))
}

const SORT: Sig<'static> = Sig {
    qualname: "UserList.sort",
    params: &["self"],
    posonly: 1,
    defaults: 0,
    var_pos: true,
    kwonly: &[],
    var_kw: true,
};

/// `sort(self, /, *args, **kwds)`.
pub(super) fn sort(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&SORT, args)?;
    let this = bound.req(0);
    let data = data(interp, &this)?;
    call_method_kw(interp, &data, "sort", &bound.var_pos, &bound.var_kw)?;
    Ok(Value::none())
}

/// `extend(self, other)`.
pub(super) fn extend(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserList.extend", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let source = if is_user_list(&other) {
        data(interp, &other)?
    } else {
        other
    };
    let data = data(interp, &this)?;
    call_method(interp, &data, "extend", &[source])?;
    Ok(Value::none())
}
