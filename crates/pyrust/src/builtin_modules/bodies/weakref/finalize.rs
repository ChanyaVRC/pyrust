//! `weakref.finalize` and its `_Info` record (`Lib/weakref.py`).
//!
//! The class-level bookkeeping of CPython's `finalize` (`_registry`,
//! `_index_iter`, `_dirty`, `_shutdown`, `_registered_with_atexit`) lives in
//! per-interpreter `gil_local!` state; `_registry` and `_index_iter` are the
//! same objects the class attributes show, and the three flags are mirrored
//! onto the class whenever they change.

use std::cell::RefCell;

use super::args::{Sig, bind, receiver};
use super::reference::make_ref;
use super::support::{
    address, builtin, call, call_kw, call_method, classes, isinstance, new_instance, next, repr,
    truthy, type_error,
};
use crate::builtin_modules::macros::native_state::set_native_state;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{PyDict, Value, ValueKind};

/// `finalize`'s class-level state.
struct FinalizeState {
    /// `_registry`: `{finalize: _Info}`.
    registry: Value,
    /// `_index_iter`: `itertools.count()`.
    index_iter: Value,
    dirty: bool,
    shutdown: bool,
    registered_with_atexit: bool,
}

// Thread-local justification:
// (a) Why `gil_local!`: `finalize`'s registry, creation counter and flags are
//     class-level interpreter state shared by every finalizer; they hold
//     `!Send` Python objects.
// (b) Multi-interpreter / multi-threaded impact: each interpreter's `weakref`
//     import installs its own state; threads of one interpreter share it
//     under the GIL, as CPython's class attributes are shared.
pyrust_core::gil_local! {
    static FINALIZE: RefCell<Option<FinalizeState>> = const { RefCell::new(None) };
}

/// Install the class-level state; returns `(_registry, _index_iter)` for the
/// class attributes.
pub(super) fn install(interp: &mut Interpreter) -> Result<(Value, Value)> {
    let itertools = interp.load_module("itertools")?;
    let count = interp.get_attr(&itertools, "count")?;
    let index_iter = call(interp, count, &[])?;
    let registry = Value::dict(PyDict::default());
    FINALIZE.with(|slot| {
        *slot.borrow_mut() = Some(FinalizeState {
            registry: registry.clone(),
            index_iter: index_iter.clone(),
            dirty: false,
            shutdown: false,
            registered_with_atexit: false,
        });
    });
    Ok((registry, index_iter))
}

fn with_state<R>(f: impl FnOnce(&mut FinalizeState) -> R) -> Result<R> {
    FINALIZE.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(f)
            .ok_or_else(|| PyError::runtime("weakref: finalize is not initialised".into()))
    })
}

fn registry() -> Result<Value> {
    with_state(|s| s.registry.clone())
}

/// Write `finalize.<name> = value` onto the class (the flags' mirror).
fn mirror(name: &str, value: bool) -> Result<()> {
    let class = classes()?.finalize.clone();
    let mut class = class.borrow_mut();
    class.attrs.insert(name.to_string(), Value::bool_(value));
    class.bump_mutation_version();
    Ok(())
}

fn set_dirty(value: bool) -> Result<()> {
    let changed = with_state(|s| std::mem::replace(&mut s.dirty, value) != value)?;
    if changed {
        mirror("_dirty", value)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// _Info
// ---------------------------------------------------------------------------

/// The `__slots__` of `finalize._Info`.
#[derive(Default)]
pub(super) struct InfoState {
    weakref: Option<Value>,
    func: Option<Value>,
    args: Option<Value>,
    kwargs: Option<Value>,
    atexit: Option<Value>,
    index: Option<Value>,
}

/// The `_Info` slot names, in declaration order.
#[derive(Clone, Copy)]
pub(super) enum InfoSlot {
    Weakref,
    Func,
    Args,
    Kwargs,
    Atexit,
    Index,
}

impl InfoSlot {
    fn name(self) -> &'static str {
        match self {
            InfoSlot::Weakref => "weakref",
            InfoSlot::Func => "func",
            InfoSlot::Args => "args",
            InfoSlot::Kwargs => "kwargs",
            InfoSlot::Atexit => "atexit",
            InfoSlot::Index => "index",
        }
    }

    fn cell(self, state: &mut InfoState) -> &mut Option<Value> {
        match self {
            InfoSlot::Weakref => &mut state.weakref,
            InfoSlot::Func => &mut state.func,
            InfoSlot::Args => &mut state.args,
            InfoSlot::Kwargs => &mut state.kwargs,
            InfoSlot::Atexit => &mut state.atexit,
            InfoSlot::Index => &mut state.index,
        }
    }
}

fn info_state_mut<R>(info: &Value, f: impl FnOnce(&mut InfoState) -> R) -> Option<R> {
    let ValueKind::PyInstance(_) = info.kind() else {
        return None;
    };
    crate::builtin_modules::macros::native_state::with_native_state_mut::<InfoState, R>(
        info,
        "_Info",
        |s| Ok(f(s)),
    )
    .ok()
}

/// `_Info.__new__(cls)`: an `_Info` with every slot unset.
pub(super) fn info_new(args: &[ExpandedCallArg]) -> Result<Value> {
    let Some(first) = args.first() else {
        return Err(type_error("_Info.__new__(): not enough arguments"));
    };
    let ValueKind::PyClass(class) = first.value.kind() else {
        return Err(type_error("_Info.__new__(X): X is not a type object"));
    };
    let info = new_instance(class);
    set_native_state(&info, InfoState::default())?;
    Ok(info)
}

/// Read slot `slot` of an `_Info`.
fn info_read(info: &Value, slot: InfoSlot) -> Result<Value> {
    info_state_mut(info, |s| slot.cell(s).clone())
        .flatten()
        .ok_or_else(|| {
            PyError::named(
                "AttributeError",
                format!("'_Info' object has no attribute '{}'", slot.name()),
            )
        })
}

/// Write slot `slot` of an `_Info`.
fn info_write(info: &Value, slot: InfoSlot, value: Value) -> Result<()> {
    info_state_mut(info, |s| *slot.cell(s) = Some(value))
        .ok_or_else(|| type_error("descriptor requires a '_Info' object"))
}

/// The `_Info` slot getter.
pub(super) fn info_get(args: &[ExpandedCallArg], slot: InfoSlot) -> Result<Value> {
    let (this, _) = receiver(args, slot.name())?;
    info_read(this, slot)
}

/// The `_Info` slot setter.
pub(super) fn info_set(args: &[ExpandedCallArg], slot: InfoSlot) -> Result<Value> {
    let (this, rest) = receiver(args, slot.name())?;
    let value = rest
        .first()
        .map(|a| a.value.clone())
        .ok_or_else(|| type_error("can't delete attribute"))?;
    info_write(this, slot, value)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// finalize
// ---------------------------------------------------------------------------

const INIT: Sig = Sig {
    qualname: "finalize.__init__",
    params: &["self", "obj", "func"],
    posonly: 3,
    defaults: 0,
    var_pos: true,
    var_kw: true,
};

/// `finalize.__init__(self, obj, func, /, *args, **kwargs)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&INIT, args)?;
    let this = bound.req(0);
    let obj = bound.req(1);
    let func = bound.req(2);
    let extra = std::mem::take(&mut bound.var_pos);
    let kwargs = std::mem::take(&mut bound.var_kw);
    if !with_state(|s| s.registered_with_atexit)? {
        let atexit = interp.load_module("atexit")?;
        let register = interp.get_attr(&atexit, "register")?;
        let exitfunc = interp.get_attr(&this, "_exitfunc")?;
        call(interp, register, &[exitfunc])?;
        with_state(|s| s.registered_with_atexit = true)?;
        mirror("_registered_with_atexit", true)?;
    }
    let info = call(interp, Value::py_class(classes()?.info.clone()), &[])?;
    let wr = make_ref(interp, &obj, &this)?;
    info_write(&info, InfoSlot::Weakref, wr)?;
    info_write(&info, InfoSlot::Func, func)?;
    info_write(&info, InfoSlot::Args, Value::tuple(extra))?;
    let kwargs = if kwargs.is_empty() {
        Value::none()
    } else {
        let mut dict = PyDict::default();
        for (name, value) in kwargs {
            dict.insert(crate::value::PyKey::str_from(&name), value);
        }
        Value::dict(dict)
    };
    info_write(&info, InfoSlot::Kwargs, kwargs)?;
    info_write(&info, InfoSlot::Atexit, Value::bool_(true))?;
    let index_iter = with_state(|s| s.index_iter.clone())?;
    let index = next(interp, &index_iter)?.unwrap_or_else(Value::none);
    info_write(&info, InfoSlot::Index, index)?;
    let registry = registry()?;
    super::support::setitem(interp, &registry, &this, &info)?;
    set_dirty(true)?;
    Ok(Value::none())
}

/// `self._registry.get(self)`.
fn registry_get(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let registry = registry()?;
    call_method(interp, &registry, "get", std::slice::from_ref(this))
}

/// `self._registry.pop(self, None)`.
fn registry_pop(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let registry = registry()?;
    call_method(interp, &registry, "pop", &[this.clone(), Value::none()])
}

/// `info and info.weakref()`.
fn info_referent(interp: &mut Interpreter, info: &Value) -> Result<Value> {
    if !truthy(interp, info)? {
        return Ok(info.clone());
    }
    let wr = info_read(info, InfoSlot::Weakref)?;
    super::iteration::call_ref(interp, &wr)
}

/// `(obj, info.func, info.args, info.kwargs or {})`.
fn info_tuple(interp: &mut Interpreter, obj: Value, info: &Value) -> Result<Value> {
    let kwargs = info_read(info, InfoSlot::Kwargs)?;
    let kwargs = if truthy(interp, &kwargs)? {
        kwargs
    } else {
        Value::dict(PyDict::default())
    };
    Ok(Value::tuple(vec![
        obj,
        info_read(info, InfoSlot::Func)?,
        info_read(info, InfoSlot::Args)?,
        kwargs,
    ]))
}

/// `finalize.__call__(self, _=None)`.
pub(super) fn call_finalizer(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(
        &Sig {
            qualname: "finalize.__call__",
            params: &["self", "_"],
            posonly: 0,
            defaults: 1,
            var_pos: false,
            var_kw: false,
        },
        args,
    )?
    .req(0);
    let info = registry_pop(interp, &this)?;
    if truthy(interp, &info)? && !with_state(|s| s.shutdown)? {
        let func = info_read(&info, InfoSlot::Func)?;
        let args = info_read(&info, InfoSlot::Args)?;
        let kwargs = info_read(&info, InfoSlot::Kwargs)?;
        let positional = args.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
        let keywords = keyword_pairs(interp, &kwargs)?;
        return call_kw(interp, func, &positional, &keywords);
    }
    Ok(Value::none())
}

/// The `(name, value)` pairs of a `**kwargs` dict (`None` means none).
fn keyword_pairs(interp: &mut Interpreter, kwargs: &Value) -> Result<Vec<(String, Value)>> {
    if kwargs.is_none() || !truthy(interp, kwargs)? {
        return Ok(Vec::new());
    }
    let items = super::iteration::data_items(interp, kwargs)?;
    items
        .into_iter()
        .map(|(key, value)| match key.as_str() {
            Some(name) => Ok((name.to_string(), value)),
            None => Err(type_error("keywords must be strings")),
        })
        .collect()
}

fn this_only(qualname: &'static str, args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(bind(
        &Sig {
            qualname,
            params: &["self"],
            posonly: 0,
            defaults: 0,
            var_pos: false,
            var_kw: false,
        },
        args,
    )?
    .req(0))
}

/// `finalize.detach(self)`.
pub(super) fn detach(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("finalize.detach", args)?;
    let info = registry_get(interp, &this)?;
    let obj = info_referent(interp, &info)?;
    if !obj.is_none() {
        let popped = registry_pop(interp, &this)?;
        if truthy(interp, &popped)? {
            return info_tuple(interp, obj, &info);
        }
    }
    Ok(Value::none())
}

/// `finalize.peek(self)`.
pub(super) fn peek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("finalize.peek", args)?;
    let info = registry_get(interp, &this)?;
    let obj = info_referent(interp, &info)?;
    if !obj.is_none() {
        return info_tuple(interp, obj, &info);
    }
    Ok(Value::none())
}

/// `finalize.alive` (getter).
pub(super) fn alive(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args, "alive")?;
    let registry = registry()?;
    super::support::contains(interp, &registry, this).map(Value::bool_)
}

/// `finalize.atexit` (getter): `bool(info) and info.atexit`.
pub(super) fn atexit_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args, "atexit")?;
    let info = registry_get(interp, this)?;
    if !truthy(interp, &info)? {
        return Ok(Value::bool_(false));
    }
    info_read(&info, InfoSlot::Atexit)
}

/// `finalize.atexit = value` (setter).
pub(super) fn atexit_set(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "atexit")?;
    let value = rest
        .first()
        .map(|a| a.value.clone())
        .ok_or_else(|| type_error("can't delete attribute"))?;
    let info = registry_get(interp, this)?;
    if truthy(interp, &info)? {
        let flag = truthy(interp, &value)?;
        info_write(&info, InfoSlot::Atexit, Value::bool_(flag))?;
    }
    Ok(Value::none())
}

/// `finalize.__repr__(self)`.
pub(super) fn represent(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_only("finalize.__repr__", args)?;
    let info = registry_get(interp, &this)?;
    let obj = info_referent(interp, &info)?;
    let kind = call(interp, builtin("type"), std::slice::from_ref(&this))?;
    let name = interp.get_attr(&kind, "__name__")?;
    let name = call(interp, builtin("str"), &[name])?;
    let name = name.as_str().unwrap_or_default().to_string();
    if obj.is_none() {
        return Ok(Value::string(format!(
            "<{name} object at {}; dead>",
            address(&this)
        )));
    }
    let obj_kind = call(interp, builtin("type"), std::slice::from_ref(&obj))?;
    let obj_name = interp.get_attr(&obj_kind, "__name__")?;
    let obj_name = repr(interp, &obj_name)?;
    Ok(Value::string(format!(
        "<{name} object at {}; for {obj_name} at {}>",
        address(&this),
        address(&obj)
    )))
}

/// `finalize._select_for_exit(cls)`: live finalizers marked for exit, oldest
/// first.
pub(super) fn select_for_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _cls = this_only("finalize._select_for_exit", args)?;
    let registry = registry()?;
    let mut selected: Vec<(Value, Value)> = Vec::new();
    for (f, info) in super::iteration::data_items(interp, &registry)? {
        let flag = info_read(&info, InfoSlot::Atexit)?;
        if truthy(interp, &flag)? {
            let index = info_read(&info, InfoSlot::Index)?;
            selected.push((index, f));
        }
    }
    // `L.sort(key=lambda item: item[1].index)` (a stable sort).
    let mut failure = None;
    selected.sort_by(|(a, _), (b, _)| match (a.as_int(), b.as_int()) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => {
            failure.get_or_insert_with(|| type_error("finalize index is not an int"));
            std::cmp::Ordering::Equal
        }
    });
    if let Some(err) = failure {
        return Err(err);
    }
    Ok(Value::list(selected.into_iter().map(|(_, f)| f).collect()))
}

/// Report an exception raised by a finalizer at exit through
/// `sys.excepthook(*sys.exc_info())`.
fn report_exit_error(interp: &mut Interpreter, err: PyError) -> Result<()> {
    let exc = interp.materialize_pyerror(err)?;
    let exception = lookup_exc_class("Exception")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("Exception class is missing".into()))?;
    if !isinstance(interp, &exc, exception)? {
        return Err(PyError::raised(exc));
    }
    let sys = interp.load_module("sys")?;
    let hook = interp.get_attr(&sys, "excepthook")?;
    let kind = call(interp, builtin("type"), std::slice::from_ref(&exc))?;
    let tb = interp.get_attr(&exc, "__traceback__")?;
    call(interp, hook, &[kind, exc, tb])?;
    Ok(())
}

/// `finalize._exitfunc(cls)`: run the finalizers whose `atexit` is true,
/// newest first, then refuse to run any more.
pub(super) fn exitfunc(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let cls = this_only("finalize._exitfunc", args)?;
    let mut reenable_gc = false;
    let result = (|| -> Result<()> {
        let registry = registry()?;
        if !truthy(interp, &registry)? {
            return Ok(());
        }
        let gc = interp.load_module("gc")?;
        let enabled = call_method(interp, &gc, "isenabled", &[])?;
        if truthy(interp, &enabled)? {
            reenable_gc = true;
            call_method(interp, &gc, "disable", &[])?;
        }
        let mut pending: Option<Value> = None;
        loop {
            if pending.is_none() || with_state(|s| s.dirty)? {
                pending = Some(call_method(interp, &cls, "_select_for_exit", &[])?);
                set_dirty(false)?;
            }
            let list = pending.clone().unwrap_or_else(Value::none);
            if !truthy(interp, &list)? {
                break;
            }
            let f = call_method(interp, &list, "pop", &[])?;
            if let Err(err) = call(interp, f, &[]) {
                report_exit_error(interp, err)?;
            }
        }
        Ok(())
    })();
    with_state(|s| s.shutdown = true)?;
    mirror("_shutdown", true)?;
    if reenable_gc {
        let gc = interp.load_module("gc")?;
        call_method(interp, &gc, "enable", &[])?;
    }
    result?;
    Ok(Value::none())
}
