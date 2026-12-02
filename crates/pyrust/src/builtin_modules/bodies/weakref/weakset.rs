//! `_weakrefset.WeakSet` (`Lib/_weakrefset.py`). The state lives in the
//! ordinary instance attributes CPython uses (`data`, `_remove`,
//! `_pending_removals`, `_iterating`), and methods dispatch through `self`
//! where the Python source does, so subclasses behave as in CPython.

use std::cell::RefCell;
use std::rc::Rc;

use super::args::{Sig, bind};
use super::iteration::{Container, IterKind, generator, new_remover, run_deferred_exits};
use super::reference::make_ref;
use super::support::{
    attr, binop, builtin, call, call_method, class_of, classes, contains, isinstance, iter, len,
    list_pop, new_like, next, raise_new, repr, set_attr, truthy, try_except,
};
use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, ProviderIterator, lookup_class_attr};
use crate::value::{PySet, Value, ValueKind};

const fn method(qualname: &'static str) -> Sig {
    Sig {
        qualname,
        params: &["self"],
        posonly: 0,
        defaults: 0,
        var_pos: false,
        var_kw: false,
    }
}

const fn method1(qualname: &'static str, arg: &'static [&'static str]) -> Sig {
    Sig {
        qualname,
        params: arg,
        posonly: 0,
        defaults: 0,
        var_pos: false,
        var_kw: false,
    }
}

const INIT: Sig = Sig {
    qualname: "WeakSet.__init__",
    params: &["self", "data"],
    posonly: 0,
    defaults: 1,
    var_pos: false,
    var_kw: false,
};

/// `self` and the one other argument of a `def m(self, <arg>)`.
fn self_and(sig: &Sig, args: &[ExpandedCallArg]) -> Result<(Value, Value)> {
    let mut bound = bind(sig, args)?;
    Ok((bound.req(0), bound.req(1)))
}

fn this_only(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(bind(sig, args)?.req(0))
}

/// `if self._pending_removals: self._commit_removals()`.
pub(super) fn commit_if_pending(interp: &mut Interpreter, this: &Value) -> Result<()> {
    run_deferred_exits(interp);
    let pending = attr(interp, this, "_pending_removals")?;
    let any = match pending.list_len() {
        Some(n) => n > 0,
        None => truthy(interp, &pending)?,
    };
    if any {
        call_method(interp, this, "_commit_removals", &[])?;
    }
    Ok(())
}

/// Whether `self.<name>` is the native method `base` defines (not
/// overridden by a subclass or an instance attribute).
pub(super) fn is_own_method(
    this: &Value,
    name: &str,
    base: &Rc<RefCell<crate::value::PyClass>>,
) -> bool {
    let ValueKind::PyInstance(inst) = this.kind() else {
        return false;
    };
    let (class, shadowed) = {
        let inst = inst.borrow();
        (Rc::clone(&inst.class), inst.attrs.get(name).is_some())
    };
    if shadowed {
        return false;
    }
    if Rc::ptr_eq(&class, base) {
        return true;
    }
    match (
        lookup_class_attr(&class, name),
        lookup_class_attr(base, name),
    ) {
        (Some(own), Some(native)) => own.is_identical_to(&native),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Lazy generator expressions
// ---------------------------------------------------------------------------

/// The generator expressions of `_weakrefset.py`.
enum LazyKind {
    /// `(ref(item[, callback]) for item in other)` / `map(ref, other)`.
    Refs(Value),
    /// `(item for item in other if item in container)`.
    FilterIn(Value),
    /// `(e for s in (self, other) for e in s)`: the iterables still to open.
    Chain(Vec<Value>),
}

struct Lazy {
    kind: LazyKind,
    /// The iterator being consumed (`None` until the first step).
    source: Option<Value>,
    /// The iterable to open first.
    first: Option<Value>,
}

type StateRc = Rc<RefCell<Box<dyn std::any::Any>>>;

fn lazy(kind: LazyKind, iterable: Value) -> Value {
    let state = Lazy {
        kind,
        source: None,
        first: Some(iterable),
    };
    Value::generator(Box::new(ProviderIterator::new(
        Box::new(state),
        lazy_advance,
        "generator",
        "generator",
        None,
    )))
}

fn lazy_advance(interp: &mut Interpreter, state_rc: &StateRc) -> Result<Option<Value>> {
    loop {
        let (source, first, kind_data) = {
            let state = state_rc.borrow();
            let Some(lazy) = state.downcast_ref::<Lazy>() else {
                return Ok(None);
            };
            let kind_data = match &lazy.kind {
                LazyKind::Refs(cb) => (0u8, cb.clone()),
                LazyKind::FilterIn(container) => (1u8, container.clone()),
                LazyKind::Chain(_) => (2u8, Value::none()),
            };
            (lazy.source.clone(), lazy.first.clone(), kind_data)
        };
        let source = match source {
            Some(source) => source,
            None => {
                let Some(iterable) = first else {
                    return Ok(None);
                };
                let source = iter(interp, &iterable)?;
                if let Some(lazy) = state_rc.borrow_mut().downcast_mut::<Lazy>() {
                    lazy.first = None;
                    lazy.source = Some(source.clone());
                }
                source
            }
        };
        let Some(item) = next(interp, &source)? else {
            // Chain: open the next iterable, if any.
            let more = {
                let mut state = state_rc.borrow_mut();
                let lazy = state.downcast_mut::<Lazy>();
                match lazy {
                    Some(Lazy {
                        kind: LazyKind::Chain(rest),
                        source,
                        first,
                    }) if !rest.is_empty() => {
                        *first = Some(rest.remove(0));
                        *source = None;
                        true
                    }
                    Some(lazy) => {
                        lazy.source = None;
                        lazy.first = None;
                        false
                    }
                    None => false,
                }
            };
            if more {
                continue;
            }
            return Ok(None);
        };
        match kind_data.0 {
            0 => return make_ref(interp, &item, &kind_data.1).map(Some),
            1 => {
                if contains(interp, &kind_data.1, &item)? {
                    return Ok(Some(item));
                }
            }
            _ => return Ok(Some(item)),
        }
    }
}

/// `(ref(item, callback) for item in other)`.
fn refs(other: &Value, callback: Value) -> Value {
    lazy(LazyKind::Refs(callback), other.clone())
}

// ---------------------------------------------------------------------------
// Methods
// ---------------------------------------------------------------------------

/// `WeakSet.__init__(self, data=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    run_deferred_exits(interp);
    let mut bound = bind(&INIT, args)?;
    let this = bound.req(0);
    let data = bound.or_none(1);
    set_attr(interp, &this, "data", Value::set(PySet::default()))?;
    let remove = new_remover(interp, &this, Container::Set)?;
    set_attr(interp, &this, "_remove", remove)?;
    set_attr(interp, &this, "_pending_removals", Value::list(Vec::new()))?;
    set_attr(interp, &this, "_iterating", Value::set(PySet::default()))?;
    if !data.is_none() {
        call_method(interp, &this, "update", &[data])?;
    }
    Ok(Value::none())
}

/// `WeakSet._commit_removals(self)`.
pub(super) fn commit_removals(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only(&method("WeakSet._commit_removals"), args)?;
    let pending = attr(interp, &this, "_pending_removals")?;
    let data = attr(interp, &this, "data")?;
    let discard = interp.get_attr(&data, "discard")?;
    while let Some(item) = list_pop(interp, &pending)? {
        call(interp, discard.clone(), &[item])?;
    }
    Ok(Value::none())
}

/// `WeakSet.__iter__(self)`.
pub(super) fn iterate(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only(&method("WeakSet.__iter__"), args)?;
    Ok(generator(IterKind::SetItems, this))
}

/// `WeakSet.__len__(self)`.
pub(super) fn length(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    run_deferred_exits(interp);
    let this = this_only(&method("WeakSet.__len__"), args)?;
    let data = attr(interp, &this, "data")?;
    let pending = attr(interp, &this, "_pending_removals")?;
    let n = len(interp, &data)? - len(interp, &pending)?;
    Ok(Value::int(n))
}

/// `try: wr = ref(item) except TypeError: return False`.
pub(super) fn ref_or_none(interp: &mut Interpreter, item: &Value) -> Result<Option<Value>> {
    match try_except("TypeError", || make_ref(interp, item, &Value::none()))? {
        Ok(wr) => Ok(Some(wr)),
        Err(_) => Ok(None),
    }
}

/// `WeakSet.__contains__(self, item)`.
pub(super) fn has(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    run_deferred_exits(interp);
    let (this, item) = self_and(&method1("WeakSet.__contains__", &["self", "item"]), args)?;
    let Some(wr) = ref_or_none(interp, &item)? else {
        return Ok(Value::bool_(false));
    };
    let data = attr(interp, &this, "data")?;
    contains(interp, &data, &wr).map(Value::bool_)
}

/// `WeakSet.__reduce__(self)`.
pub(super) fn reduce(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only(&method("WeakSet.__reduce__"), args)?;
    let class = class_of(interp, &this)?;
    let items = super::support::collect(interp, &this)?;
    let state = call_method(interp, &this, "__getstate__", &[])?;
    Ok(Value::tuple(vec![
        class,
        Value::tuple(vec![Value::list(items)]),
        state,
    ]))
}

/// `self.data.add(ref(item, self._remove))` after committing removals.
fn add_impl(interp: &mut Interpreter, this: &Value, item: &Value) -> Result<()> {
    commit_if_pending(interp, this)?;
    let remove = attr(interp, this, "_remove")?;
    let wr = make_ref(interp, item, &remove)?;
    let data = attr(interp, this, "data")?;
    if matches!(data.kind(), ValueKind::Set(_)) {
        return interp.set_insert_value(&data, wr);
    }
    call_method(interp, &data, "add", &[wr]).map(|_| ())
}

/// `WeakSet.add(self, item)`.
pub(super) fn add(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, item) = self_and(&method1("WeakSet.add", &["self", "item"]), args)?;
    add_impl(interp, &this, &item)?;
    Ok(Value::none())
}

/// `WeakSet.clear(self)`.
pub(super) fn clear(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only(&method("WeakSet.clear"), args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    call_method(interp, &data, "clear", &[])?;
    Ok(Value::none())
}

/// `WeakSet.copy(self)`: `self.__class__(self)`.
pub(super) fn copy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only(&method("WeakSet.copy"), args)?;
    new_like(interp, &this, std::slice::from_ref(&this))
}

/// `WeakSet.pop(self)`.
pub(super) fn pop(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only(&method("WeakSet.pop"), args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    loop {
        let popped = try_except("KeyError", || call_method(interp, &data, "pop", &[]))?;
        let Ok(itemref) = popped else {
            return Err(raise_new(
                interp,
                "KeyError",
                &[Value::string("pop from empty WeakSet")],
            ));
        };
        let item = super::iteration::call_ref(interp, &itemref)?;
        if !item.is_none() {
            return Ok(item);
        }
    }
}

/// `WeakSet.remove(self, item)`.
pub(super) fn remove(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, item) = self_and(&method1("WeakSet.remove", &["self", "item"]), args)?;
    commit_if_pending(interp, &this)?;
    let wr = make_ref(interp, &item, &Value::none())?;
    let data = attr(interp, &this, "data")?;
    call_method(interp, &data, "remove", &[wr])?;
    Ok(Value::none())
}

/// `WeakSet.discard(self, item)`.
pub(super) fn discard(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, item) = self_and(&method1("WeakSet.discard", &["self", "item"]), args)?;
    commit_if_pending(interp, &this)?;
    let wr = make_ref(interp, &item, &Value::none())?;
    let data = attr(interp, &this, "data")?;
    call_method(interp, &data, "discard", &[wr])?;
    Ok(Value::none())
}

/// `for element in other: self.add(element)` after committing removals.
fn update_impl(interp: &mut Interpreter, this: &Value, other: &Value) -> Result<()> {
    commit_if_pending(interp, this)?;
    let native = is_own_method(this, "add", &classes()?.weak_set);
    let add = if native {
        None
    } else {
        Some(interp.get_attr(this, "add")?)
    };
    let iterator = iter(interp, other)?;
    while let Some(element) = next(interp, &iterator)? {
        match &add {
            None => add_impl(interp, this, &element)?,
            Some(add) => {
                call(interp, add.clone(), &[element])?;
            }
        }
    }
    Ok(())
}

/// `WeakSet.update(self, other)`.
pub(super) fn update(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = self_and(&method1("WeakSet.update", &["self", "other"]), args)?;
    update_impl(interp, &this, &other)?;
    Ok(Value::none())
}

/// `WeakSet.__ior__(self, other)`.
pub(super) fn ior(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = self_and(&method1("WeakSet.__ior__", &["self", "other"]), args)?;
    call_method(interp, &this, "update", &[other])?;
    Ok(this)
}

/// `WeakSet.difference(self, other)`.
pub(super) fn difference(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = self_and(&method1("WeakSet.difference", &["self", "other"]), args)?;
    let newset = call_method(interp, &this, "copy", &[])?;
    call_method(interp, &newset, "difference_update", &[other])?;
    Ok(newset)
}

/// `WeakSet.difference_update(self, other)`.
pub(super) fn difference_update(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, other) = self_and(
        &method1("WeakSet.difference_update", &["self", "other"]),
        args,
    )?;
    call_method(interp, &this, "__isub__", &[other])?;
    Ok(Value::none())
}

/// `WeakSet.__isub__(self, other)`.
pub(super) fn isub(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = self_and(&method1("WeakSet.__isub__", &["self", "other"]), args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    if this.is_identical_to(&other) {
        call_method(interp, &data, "clear", &[])?;
    } else {
        let wrs = refs(&other, Value::none());
        call_method(interp, &data, "difference_update", &[wrs])?;
    }
    Ok(this)
}

/// `WeakSet.intersection(self, other)`.
pub(super) fn intersection(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = self_and(&method1("WeakSet.intersection", &["self", "other"]), args)?;
    let items = lazy(LazyKind::FilterIn(this.clone()), other);
    new_like(interp, &this, &[items])
}

/// `WeakSet.intersection_update(self, other)`.
pub(super) fn intersection_update(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, other) = self_and(
        &method1("WeakSet.intersection_update", &["self", "other"]),
        args,
    )?;
    call_method(interp, &this, "__iand__", &[other])?;
    Ok(Value::none())
}

/// `WeakSet.__iand__(self, other)`.
pub(super) fn iand(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = self_and(&method1("WeakSet.__iand__", &["self", "other"]), args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    let wrs = refs(&other, Value::none());
    call_method(interp, &data, "intersection_update", &[wrs])?;
    Ok(this)
}

/// `self.data.<name>(ref(item) for item in other)`.
fn data_query(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    name: &str,
) -> Result<Value> {
    let sig = Sig {
        qualname,
        params: &["self", "other"],
        posonly: 0,
        defaults: 0,
        var_pos: false,
        var_kw: false,
    };
    let (this, other) = self_and(&sig, args)?;
    run_deferred_exits(interp);
    let data = attr(interp, &this, "data")?;
    let wrs = refs(&other, Value::none());
    call_method(interp, &data, name, &[wrs])
}

/// `WeakSet.issubset(self, other)`.
pub(super) fn issubset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    data_query(interp, args, "WeakSet.issubset", "issubset")
}

/// `WeakSet.issuperset(self, other)`.
pub(super) fn issuperset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    data_query(interp, args, "WeakSet.issuperset", "issuperset")
}

/// `set(map(ref, other))`.
fn ref_set(interp: &mut Interpreter, other: &Value) -> Result<Value> {
    let wrs = refs(other, Value::none());
    call(interp, builtin("set"), &[wrs])
}

/// `WeakSet.__lt__` / `__gt__`: `self.data <op> set(map(ref, other))`.
pub(super) fn strict_compare(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: BinaryOp,
) -> Result<Value> {
    let qualname = if op == BinaryOp::Lt {
        "WeakSet.__lt__"
    } else {
        "WeakSet.__gt__"
    };
    let (this, other) = self_and(&method1(qualname, &["self", "other"]), args)?;
    run_deferred_exits(interp);
    let data = attr(interp, &this, "data")?;
    let wrs = ref_set(interp, &other)?;
    binop(interp, &data, op, &wrs)
}

/// `WeakSet.__eq__(self, other)`.
pub(super) fn eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = self_and(&method1("WeakSet.__eq__", &["self", "other"]), args)?;
    run_deferred_exits(interp);
    let class = class_of(interp, &this)?;
    if !isinstance(interp, &other, class)? {
        return Ok(Value::not_implemented());
    }
    let data = attr(interp, &this, "data")?;
    let wrs = ref_set(interp, &other)?;
    binop(interp, &data, BinaryOp::Eq, &wrs)
}

/// `WeakSet.symmetric_difference(self, other)`.
pub(super) fn symmetric_difference(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, other) = self_and(
        &method1("WeakSet.symmetric_difference", &["self", "other"]),
        args,
    )?;
    let newset = call_method(interp, &this, "copy", &[])?;
    call_method(interp, &newset, "symmetric_difference_update", &[other])?;
    Ok(newset)
}

/// `WeakSet.symmetric_difference_update(self, other)`.
pub(super) fn symmetric_difference_update(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, other) = self_and(
        &method1("WeakSet.symmetric_difference_update", &["self", "other"]),
        args,
    )?;
    call_method(interp, &this, "__ixor__", &[other])?;
    Ok(Value::none())
}

/// `WeakSet.__ixor__(self, other)`.
pub(super) fn ixor(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = self_and(&method1("WeakSet.__ixor__", &["self", "other"]), args)?;
    commit_if_pending(interp, &this)?;
    let data = attr(interp, &this, "data")?;
    if this.is_identical_to(&other) {
        call_method(interp, &data, "clear", &[])?;
    } else {
        let remove = attr(interp, &this, "_remove")?;
        let wrs = refs(&other, remove);
        call_method(interp, &data, "symmetric_difference_update", &[wrs])?;
    }
    Ok(this)
}

/// `WeakSet.union(self, other)`.
pub(super) fn union(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = self_and(&method1("WeakSet.union", &["self", "other"]), args)?;
    let items = lazy(LazyKind::Chain(vec![other]), this.clone());
    new_like(interp, &this, &[items])
}

/// `WeakSet.isdisjoint(self, other)`.
pub(super) fn isdisjoint(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, other) = self_and(&method1("WeakSet.isdisjoint", &["self", "other"]), args)?;
    let common = call_method(interp, &this, "intersection", &[other])?;
    Ok(Value::bool_(len(interp, &common)? == 0))
}

/// `WeakSet.__repr__(self)`: `repr(self.data)`.
pub(super) fn represent(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only(&method("WeakSet.__repr__"), args)?;
    let data = attr(interp, &this, "data")?;
    repr(interp, &data).map(Value::string)
}
