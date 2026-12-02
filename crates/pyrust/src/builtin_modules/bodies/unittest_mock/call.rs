//! `_Call` (the `call` helper and the entries of every call list),
//! `_CallList`, `_AnyComparer`, `_ANY` and `_format_call_signature`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, builtin_data_backing, lookup_class_attr};
use crate::value::{InstanceAttrs, PyInstance, Value, ValueKind};

use super::support::{
    ClassRc, Sig, State, assertion, bare_attribute_error, bind, call, dict_get, eq, getattr_or,
    import_attr, len_of, ne, new_dict, repr, self_and_rest, state, str_of, to_str, to_vec, truthy,
    try_except, type_rc,
};

/// The attribute names of CPython 3.12's `tuple.__dict__`, which
/// `_Call.__getattribute__` hides so `call.count(...)` / `call.index(...)`
/// record calls instead of resolving the tuple methods.
const TUPLE_DICT: &[&str] = &[
    "__add__",
    "__class_getitem__",
    "__contains__",
    "__doc__",
    "__eq__",
    "__ge__",
    "__getattribute__",
    "__getitem__",
    "__getnewargs__",
    "__gt__",
    "__hash__",
    "__iter__",
    "__le__",
    "__len__",
    "__lt__",
    "__mul__",
    "__ne__",
    "__new__",
    "__repr__",
    "__rmul__",
    "count",
    "index",
];

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

fn instance_of(cls: &ClassRc, items: Vec<Value>, list: bool) -> (Value, Rc<RefCell<PyInstance>>) {
    let mut attrs = InstanceAttrs::new();
    attrs.set_builtin_data(if list {
        Value::list(items)
    } else {
        Value::tuple(items)
    });
    let inst = Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs,
    }));
    (Value::py_instance(Rc::clone(&inst)), inst)
}

/// `_Call.__init__` bookkeeping on a freshly built tuple.
fn init_call(inst: &Rc<RefCell<PyInstance>>, name: Value, parent: Value, from_kall: bool) {
    let mut inst = inst.borrow_mut();
    inst.attrs.insert("_mock_name", name);
    inst.attrs.insert("_mock_parent", parent);
    inst.attrs
        .insert("_mock_from_kall", Value::bool_(from_kall));
}

/// A `_Call` holding exactly `items`, initialised with `name` / `parent` /
/// `from_kall`.
pub(super) fn make_call(
    st: &State,
    items: Vec<Value>,
    name: Value,
    parent: Value,
    from_kall: bool,
) -> Value {
    let (value, inst) = instance_of(&st.call_cls, items, false);
    init_call(&inst, name, parent, from_kall);
    value
}

/// `_Call((args, kwargs), two=True)`.
pub(super) fn call_two(st: &State, args: &[Value], kwargs: &[(String, Value)]) -> Result<Value> {
    let kwargs = super::support::dict_from(kwargs)?;
    Ok(make_call(
        st,
        vec![Value::tuple(args.to_vec()), kwargs],
        Value::none(),
        Value::none(),
        true,
    ))
}

/// `_Call((name, args, kwargs))`.
pub(super) fn call_three(
    st: &State,
    name: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let kwargs = super::support::dict_from(kwargs)?;
    Ok(make_call(
        st,
        vec![name, Value::tuple(args.to_vec()), kwargs],
        Value::none(),
        Value::none(),
        true,
    ))
}

/// A `_CallList` holding `items`.
pub(super) fn new_call_list(st: &State, items: Vec<Value>) -> Value {
    instance_of(&st.call_list_cls, items, true).0
}

/// The items of a `tuple` (or `tuple` subclass such as `_Call`).
pub(super) fn tuple_items(value: &Value) -> Option<Vec<Value>> {
    if let Some(items) = value.as_tuple() {
        return Some(items.to_vec());
    }
    builtin_data_backing(value).and_then(|backing| backing.as_tuple().map(<[Value]>::to_vec))
}

/// The items of a `list` (or `list` subclass such as `_CallList`).
pub(super) fn list_items(value: &Value) -> Option<Vec<Value>> {
    if let Some(items) = value.as_list() {
        return Some(items.clone());
    }
    builtin_data_backing(value).and_then(|backing| backing.as_list().map(|l| l.clone()))
}

/// Whether `value` is a `str` instance.
fn is_str(value: &Value) -> bool {
    str_of(value).is_some()
}

// ---------------------------------------------------------------------------
// _format_call_signature
// ---------------------------------------------------------------------------

/// `_format_call_signature(name, args, kwargs)`.
pub(super) fn format_call_signature(
    interp: &mut Interpreter,
    name: &str,
    args: &Value,
    kwargs: &Value,
) -> Result<String> {
    let mut parts = Vec::new();
    for arg in to_vec(interp, args)? {
        parts.push(repr(interp, &arg)?);
    }
    let args_string = parts.join(", ");
    let mut kw_parts = Vec::new();
    for (key, value) in super::support::dict_pairs(interp, kwargs)? {
        let key = to_str(interp, &key)?;
        let value = repr(interp, &value)?;
        kw_parts.push(format!("{key}={value}"));
    }
    let kwargs_string = kw_parts.join(", ");
    let mut formatted = String::new();
    if !args_string.is_empty() {
        formatted = args_string;
    }
    if !kwargs_string.is_empty() {
        if !formatted.is_empty() {
            formatted.push_str(", ");
        }
        formatted.push_str(&kwargs_string);
    }
    Ok(format!("{name}({formatted})"))
}

/// `_format_call_signature(name, args, kwargs)` as a module function.
pub(super) fn format_call_signature_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_format_call_signature", &["name", "args", "kwargs"]);
    let b = bind(&SIG, args)?;
    let name = to_str(interp, &b.req(0))?;
    Ok(Value::string(&format_call_signature(
        interp,
        &name,
        &b.req(1),
        &b.req(2),
    )?))
}

// ---------------------------------------------------------------------------
// _Call
// ---------------------------------------------------------------------------

/// Split a `_Call.__new__` `value` into `(name, args, kwargs)`.
fn parse_value(
    interp: &mut Interpreter,
    value: &Value,
    mut name: Value,
) -> Result<(Value, Value, Value)> {
    let mut args = Value::tuple(Vec::new());
    let mut kwargs = new_dict();
    let items = to_vec(interp, value)?;
    match items.len() {
        3 => {
            name = items[0].clone();
            args = items[1].clone();
            kwargs = items[2].clone();
        }
        2 => {
            let (first, second) = (items[0].clone(), items[1].clone());
            if is_str(&first) {
                name = first;
                if tuple_items(&second).is_some() {
                    args = second;
                } else {
                    kwargs = second;
                }
            } else {
                args = first;
                kwargs = second;
            }
        }
        1 => {
            let only = items[0].clone();
            if is_str(&only) {
                name = only;
            } else if tuple_items(&only).is_some() {
                args = only;
            } else {
                kwargs = only;
            }
        }
        _ => {}
    }
    Ok((name, args, kwargs))
}

const CALL_NEW_SIG: Sig = Sig::new(
    "_Call.__new__",
    &["cls", "value", "name", "parent", "two", "from_kall"],
)
.defaults(5);

/// `_Call.__new__(cls, value=(), name='', parent=None, two=False, from_kall=True)`.
pub(super) fn call_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let b = bind(&CALL_NEW_SIG, args)?;
    let cls = b.req(0);
    let ValueKind::PyClass(cls_rc) = cls.kind() else {
        return Err(super::support::type_error(
            "tuple.__new__(X): X is not a type object",
        ));
    };
    let cls_rc = Rc::clone(cls_rc);
    let value = b.or(1, || Value::tuple(Vec::new()));
    let name = b.or(2, || Value::string(""));
    let two = b.or(4, || Value::bool_(false));
    let (name, args, kwargs) = parse_value(interp, &value, name)?;
    let items = if truthy(interp, &two)? {
        vec![args, kwargs]
    } else {
        vec![name, args, kwargs]
    };
    Ok(instance_of(&cls_rc, items, false).0)
}

/// `_Call.__init__(self, value=(), name=None, parent=None, two=False, from_kall=True)`.
pub(super) fn call_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "_Call.__init__",
        &["self", "value", "name", "parent", "two", "from_kall"],
    )
    .defaults(5);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let from_kall = b.or(5, || Value::bool_(true));
    let _ = interp;
    if let Some(inst) = this.as_py_instance_rc() {
        let mut inst = inst.borrow_mut();
        inst.attrs.insert("_mock_name", b.or_none(2));
        inst.attrs.insert("_mock_parent", b.or_none(3));
        inst.attrs.insert("_mock_from_kall", from_kall);
    }
    Ok(Value::none())
}

/// The `(name, args, kwargs)` view of a `_Call` (name `''` for two-tuples).
fn self_parts(this: &Value) -> (Value, Value, Value, usize) {
    let items = tuple_items(this).unwrap_or_default();
    match items.len() {
        2 => (Value::string(""), items[0].clone(), items[1].clone(), 2),
        3 => (items[0].clone(), items[1].clone(), items[2].clone(), 3),
        n => (Value::string(""), Value::tuple(Vec::new()), new_dict(), n),
    }
}

/// `_Call.__eq__(self, other)`.
pub(super) fn call_eq_values(
    interp: &mut Interpreter,
    this: &Value,
    other: &Value,
) -> Result<Value> {
    let len_other = match try_except(interp, "TypeError", |interp| len_of(interp, other))? {
        Ok(n) => n,
        Err(_) => return Ok(Value::not_implemented()),
    };
    let (self_name, self_args, self_kwargs, _) = self_parts(this);

    let self_parent = dict_get(this, "_mock_parent").unwrap_or_else(Value::none);
    if truthy(interp, &self_parent)? {
        let other_parent = getattr_or(interp, other, "_mock_parent", Value::none())?;
        if truthy(interp, &other_parent)? {
            let this_parent = super::support::attr(interp, this, "_mock_parent")?;
            let other_parent = interp.get_attr(other, "_mock_parent")?;
            if ne(interp, &this_parent, &other_parent)? {
                return Ok(Value::bool_(false));
            }
        }
    }

    let mut other_name = Value::string("");
    let (other_args, other_kwargs);
    match len_other {
        0 => {
            other_args = Value::tuple(Vec::new());
            other_kwargs = new_dict();
        }
        3 => {
            let items = unpack(interp, other, 3)?;
            other_name = items[0].clone();
            other_args = items[1].clone();
            other_kwargs = items[2].clone();
        }
        1 => {
            let value = unpack(interp, other, 1)?.remove(0);
            if tuple_items(&value).is_some() {
                other_args = value;
                other_kwargs = new_dict();
            } else if is_str(&value) {
                other_name = value;
                other_args = Value::tuple(Vec::new());
                other_kwargs = new_dict();
            } else {
                other_args = Value::tuple(Vec::new());
                other_kwargs = value;
            }
        }
        2 => {
            let items = unpack(interp, other, 2)?;
            let (first, second) = (items[0].clone(), items[1].clone());
            if is_str(&first) {
                other_name = first;
                if tuple_items(&second).is_some() {
                    other_args = second;
                    other_kwargs = new_dict();
                } else {
                    other_args = Value::tuple(Vec::new());
                    other_kwargs = second;
                }
            } else {
                other_args = first;
                other_kwargs = second;
            }
        }
        _ => return Ok(Value::bool_(false)),
    }

    if truthy(interp, &self_name)? && ne(interp, &other_name, &self_name)? {
        return Ok(Value::bool_(false));
    }

    // this order is important for ANY to work!
    let left = Value::tuple(vec![other_args, other_kwargs]);
    let right = Value::tuple(vec![self_args, self_kwargs]);
    Ok(Value::bool_(eq(interp, &left, &right)?))
}

/// `a, b, ... = value` with CPython's unpacking errors.
fn unpack(interp: &mut Interpreter, value: &Value, n: usize) -> Result<Vec<Value>> {
    let items = to_vec(interp, value)?;
    if items.len() != n {
        return Err(super::support::value_error(if items.len() > n {
            format!("too many values to unpack (expected {n})")
        } else {
            format!(
                "not enough values to unpack (expected {n}, got {})",
                items.len()
            )
        }));
    }
    Ok(items)
}

pub(super) fn call_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_Call.__eq__", &["self", "other"]);
    let b = bind(&SIG, args)?;
    call_eq_values(interp, &b.req(0), &b.req(1))
}

/// `_Call.__ne__ = object.__ne__`: the inverse of `type(self).__eq__`.
pub(super) fn call_ne(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_Call.__ne__", &["self", "other"]).posonly(2);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let other = b.req(1);
    let result = match type_rc(&this).and_then(|cls| lookup_class_attr(&cls, "__eq__")) {
        Some(eq_fn) => call(interp, &eq_fn, &[this.clone(), other])?,
        None => call_eq_values(interp, &this, &other)?,
    };
    if result.is_not_implemented() {
        return Ok(result);
    }
    Ok(Value::bool_(!truthy(interp, &result)?))
}

fn call_mock_name(this: &Value) -> Value {
    dict_get(this, "_mock_name").unwrap_or_else(Value::none)
}

/// `_Call.__call__(self, /, *args, **kwargs)`.
pub(super) fn call_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("_Call.__call__", args)?;
    let st = state()?;
    let mock_name = call_mock_name(&this);
    let kwargs = super::support::dict_from(&kw)?;
    if mock_name.is_none() {
        return Ok(make_call(
            &st,
            vec![Value::string(""), Value::tuple(pos), kwargs],
            Value::string("()"),
            Value::none(),
            true,
        ));
    }
    let text = to_str(interp, &mock_name)?;
    Ok(make_call(
        &st,
        vec![mock_name, Value::tuple(pos), kwargs],
        Value::string(format!("{text}()")),
        this,
        true,
    ))
}

/// `_Call.__getattr__(self, attr)`.
pub(super) fn call_getattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_Call.__getattr__", &["self", "attr"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let attr = b.req(1);
    let st = state()?;
    let mock_name = call_mock_name(&this);
    let empty = || vec![Value::tuple(Vec::new()), new_dict()];
    if mock_name.is_none() {
        let mut items = vec![attr.clone()];
        items.extend(empty());
        return Ok(make_call(&st, items, attr, Value::none(), false));
    }
    let name = format!("{}.{}", to_str(interp, &mock_name)?, to_str(interp, &attr)?);
    let mut items = vec![Value::string(&name)];
    items.extend(empty());
    Ok(make_call(&st, items, Value::string(&name), this, false))
}

/// `_Call.__getattribute__(self, attr)`.
pub(super) fn call_getattribute(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_Call.__getattribute__", &["self", "attr"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let attr = str_of(&b.req(1)).unwrap_or_default();
    if TUPLE_DICT.contains(&attr.as_str()) {
        return Err(bare_attribute_error(interp)?);
    }
    match this.as_py_instance_rc() {
        Some(inst) => interp.get_attr_instance_raw(Rc::clone(inst), &attr),
        None => interp.get_attr(&this, &attr),
    }
}

/// `_Call._get_call_arguments(self)`.
fn call_arguments(this: &Value) -> (Value, Value) {
    let (_, args, kwargs, _) = self_parts(this);
    (args, kwargs)
}

pub(super) fn call_get_call_arguments(args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_Call._get_call_arguments", &["self"]);
    let b = bind(&SIG, args)?;
    let (a, k) = call_arguments(&b.req(0));
    Ok(Value::tuple(vec![a, k]))
}

/// `_Call.args` / `_Call.kwargs`.
pub(super) fn call_args_property(this: &Value, kwargs: bool) -> Value {
    let (a, k) = call_arguments(this);
    if kwargs { k } else { a }
}

/// `_Call.__repr__(self)`.
pub(super) fn call_repr_value(interp: &mut Interpreter, this: &Value) -> Result<String> {
    let from_kall = dict_get(this, "_mock_from_kall").unwrap_or_else(|| Value::bool_(true));
    if !truthy(interp, &from_kall)? {
        let mock_name = call_mock_name(this);
        let mut name = if truthy(interp, &mock_name)? {
            to_str(interp, &mock_name)?
        } else {
            "call".to_string()
        };
        if name.starts_with("()") {
            name = format!("call{name}");
        }
        return Ok(name);
    }
    let (name_val, args, kwargs, len) = self_parts(this);
    let name = if len == 2 || !truthy(interp, &name_val)? {
        "call".to_string()
    } else {
        let text = to_str(interp, &name_val)?;
        if !text.starts_with("()") {
            format!("call.{text}")
        } else {
            format!("call{text}")
        }
    };
    format_call_signature(interp, &name, &args, &kwargs)
}

pub(super) fn call_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_Call.__repr__", &["self"]);
    let b = bind(&SIG, args)?;
    Ok(Value::string(&call_repr_value(interp, &b.req(0))?))
}

/// `_Call.call_list(self)`.
pub(super) fn call_call_list(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_Call.call_list", &["self"]);
    let b = bind(&SIG, args)?;
    let st = state()?;
    let mut vals = Vec::new();
    let mut thing = b.req(0);
    while !thing.is_none() {
        let from_kall = super::support::attr(interp, &thing, "_mock_from_kall")?;
        if truthy(interp, &from_kall)? {
            vals.push(thing.clone());
        }
        thing = super::support::attr(interp, &thing, "_mock_parent")?;
    }
    vals.reverse();
    Ok(new_call_list(&st, vals))
}

// ---------------------------------------------------------------------------
// _CallList / _AnyComparer
// ---------------------------------------------------------------------------

/// `_CallList.__contains__(self, value)`.
pub(super) fn call_list_contains(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_CallList.__contains__", &["self", "value"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let value = b.req(1);
    let items = list_items(&this).unwrap_or_default();
    let Some(wanted) = list_items(&value) else {
        let backing = Value::list(items);
        return Ok(Value::bool_(super::support::contains(
            interp, &value, &backing,
        )?));
    };
    let len_value = wanted.len();
    let len_self = items.len();
    if len_value > len_self {
        return Ok(Value::bool_(false));
    }
    for i in 0..=(len_self - len_value) {
        let sub_list = Value::list(items[i..i + len_value].to_vec());
        if eq(interp, &sub_list, &value)? {
            return Ok(Value::bool_(true));
        }
    }
    Ok(Value::bool_(false))
}

/// `pprint.pformat(list(self))`.
pub(super) fn call_list_repr_value(interp: &mut Interpreter, this: &Value) -> Result<String> {
    let items = list_items(this).unwrap_or_default();
    let pformat = import_attr(interp, "pprint", "pformat")?;
    let text = call(interp, &pformat, &[Value::list(items)])?;
    to_str(interp, &text)
}

pub(super) fn call_list_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_CallList.__repr__", &["self"]);
    let b = bind(&SIG, args)?;
    Ok(Value::string(&call_list_repr_value(interp, &b.req(0))?))
}

/// `_AnyComparer.__contains__(self, item)` on a plain list of calls.
pub(super) fn any_comparer_contains_items(
    interp: &mut Interpreter,
    calls: &[Value],
    item: &Value,
) -> Result<bool> {
    let item_parts = to_vec(interp, item)?;
    for one in calls {
        let call_parts = to_vec(interp, one)?;
        if item_parts.len() != call_parts.len() {
            return Err(assertion(""));
        }
        let mut results = Vec::with_capacity(item_parts.len());
        for (expected, actual) in item_parts.iter().zip(call_parts.iter()) {
            results.push(eq(interp, expected, actual)?);
        }
        if results.into_iter().all(|r| r) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn any_comparer_contains(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_AnyComparer.__contains__", &["self", "item"]);
    let b = bind(&SIG, args)?;
    let calls = list_items(&b.req(0)).unwrap_or_default();
    Ok(Value::bool_(any_comparer_contains_items(
        interp,
        &calls,
        &b.req(1),
    )?))
}

// ---------------------------------------------------------------------------
// _ANY
// ---------------------------------------------------------------------------

pub(super) fn any_eq(args: &[ExpandedCallArg], equal: bool) -> Result<Value> {
    let sig = Sig::new(
        if equal { "_ANY.__eq__" } else { "_ANY.__ne__" },
        &["self", "other"],
    );
    bind(&sig, args)?;
    Ok(Value::bool_(equal))
}

pub(super) fn any_repr(args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_ANY.__repr__", &["self"]);
    bind(&SIG, args)?;
    Ok(Value::string("<ANY>"))
}
