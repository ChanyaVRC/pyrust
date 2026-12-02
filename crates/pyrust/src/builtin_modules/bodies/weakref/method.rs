//! `weakref.WeakMethod`: a `ref` subclass that weakly references a bound
//! method's `__self__` and `__func__` separately (`Lib/weakref.py`).
//!
//! The closure `_cb` of CPython's `WeakMethod.__new__` is an instance of a
//! hidden native class holding the same captured state: a weak reference to
//! the `WeakMethod` itself and the user's callback.

use std::cell::RefCell;
use std::rc::Rc;

use super::args::{Sig, bind, exact_positional, receiver};
use super::reference::{
    ExtraSlots, deref, make_ref, new_class_arg, new_reference, ref_richcompare, slot_get, slot_set,
    with_ref,
};
use super::support::{
    builtin, call, classes, instance_class, is_subclass, new_instance, pos, truthy, try_except,
    type_error,
};
use crate::ast::BinaryOp;
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

/// The captured variables of `WeakMethod.__new__`'s `_cb` closure.
pub(super) struct MethodCallbackState {
    /// `self_wr`: a weak reference to the `WeakMethod`, bound after it exists.
    self_wr: RefCell<Option<Value>>,
    /// `callback`: the user's callback, or `None`.
    callback: Value,
}

const NEW: Sig = Sig {
    qualname: "WeakMethod.__new__",
    params: &["cls", "meth", "callback"],
    posonly: 0,
    defaults: 1,
    var_pos: false,
    var_kw: false,
};

/// `WeakMethod.__new__(cls, meth, callback=None)`.
pub(super) fn new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&NEW, args)?;
    let class = bound.req(0);
    let meth = bound.req(1);
    let callback = bound.or_none(2);
    let parts = try_except("AttributeError", || {
        let obj = interp.get_attr(&meth, "__self__")?;
        let func = interp.get_attr(&meth, "__func__")?;
        Ok((obj, func))
    })?;
    let (obj, func) = match parts {
        Ok(parts) => parts,
        Err(_) => {
            let kind = call(interp, builtin("type"), std::slice::from_ref(&meth))?;
            let shown = call(interp, builtin("str"), &[kind])?;
            return Err(type_error(format!(
                "argument should be a bound method, not {}",
                shown.as_str().unwrap_or_default()
            )));
        }
    };
    let classes = classes()?;
    let (class, _) = new_class_arg(&[pos(class)], &classes.reference, "weakref.ReferenceType")?;
    let cb = new_instance(&classes.method_callback);
    set_native_state(
        &cb,
        MethodCallbackState {
            self_wr: RefCell::new(None),
            callback,
        },
    )?;
    let this = new_reference(interp, &class, &obj, &cb)?;
    let func_ref = make_ref(interp, &func, &cb)?;
    let native = matches!(
        meth.kind(),
        ValueKind::BoundMethod { .. } | ValueKind::ClassBoundMethod { .. }
    );
    let meth_type = call(interp, builtin("type"), &[meth])?;
    slot_set(&this, |s| {
        s.func_ref = Some(func_ref);
        s.meth_type = Some(meth_type.clone());
        s.method_alive = Some(Value::bool_(true));
        s.native_method_type = native.then_some(meth_type);
    })?;
    let self_wr = make_ref(interp, &this, &Value::none())?;
    try_with_native_state::<MethodCallbackState, _>(&cb, |state| {
        *state.self_wr.borrow_mut() = Some(self_wr);
    });
    Ok(this)
}

/// `_cb(arg)`: mark the `WeakMethod` dead and run the user's callback once.
pub(super) fn callback_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "__call__")?;
    exact_positional(rest, 1, "_cb")?;
    let Some((self_wr, callback)) = try_with_native_state::<MethodCallbackState, _>(this, |s| {
        (s.self_wr.borrow().clone(), s.callback.clone())
    }) else {
        return Err(type_error("WeakMethod callback is not initialised"));
    };
    let method = self_wr.map(|wr| deref(&wr)).unwrap_or_else(Value::none);
    if method.is_none() {
        return Err(PyError::named(
            "AttributeError",
            "'NoneType' object has no attribute '_alive'".to_string(),
        ));
    }
    let alive = slot_get(&method, "_alive", |s| s.method_alive.clone())?;
    if truthy(interp, &alive)? {
        slot_set(&method, |s| s.method_alive = Some(Value::bool_(false)))?;
        if !callback.is_none() {
            call(interp, callback, &[method])?;
        }
    }
    Ok(Value::none())
}

/// Rebuild the bound method `meth_type(func, obj)`.
fn bind_method(
    interp: &mut Interpreter,
    meth_type: &Value,
    native: bool,
    func: Value,
    obj: Value,
) -> Result<Value> {
    if native {
        match (func.kind(), obj.kind()) {
            (ValueKind::UserFunction(f), ValueKind::PyInstance(inst)) => {
                return Ok(Value::bound_method(Rc::clone(f), Rc::clone(inst)));
            }
            (ValueKind::UserFunction(f), ValueKind::PyClass(cls)) => {
                return Ok(Value::class_bound_method(Rc::clone(f), Rc::clone(cls)));
            }
            _ => {}
        }
        let get = interp.get_attr(&func, "__get__")?;
        return call(interp, get, &[obj]);
    }
    call(interp, meth_type.clone(), &[func, obj])
}

/// `WeakMethod.__call__(self)`.
pub(super) fn call_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "__call__")?;
    if let Some(arg) = rest.first() {
        let _ = arg;
        return Err(type_error(format!(
            "WeakMethod.__call__() takes 1 positional argument but {} were given",
            rest.len() + 1
        )));
    }
    let obj = deref(this);
    let func_ref = slot_get(this, "_func_ref", |s| s.func_ref.clone())?;
    let func = deref(&func_ref);
    if obj.is_none() || func.is_none() {
        return Ok(Value::none());
    }
    let (meth_type, native) = with_ref(this, |s| {
        let slots = s.slots.borrow();
        let meth_type = slots.meth_type.clone();
        let native = match (&meth_type, &slots.native_method_type) {
            (Some(current), Some(original)) => current.is_identical_to(original),
            _ => false,
        };
        (meth_type, native)
    })
    .unwrap_or((None, false));
    let Some(meth_type) = meth_type else {
        return Err(PyError::named(
            "AttributeError",
            "'WeakMethod' object has no attribute '_meth_type'".to_string(),
        ));
    };
    bind_method(interp, &meth_type, native, func, obj)
}

fn is_weak_method(value: &Value) -> Result<bool> {
    let base = classes()?.weak_method.clone();
    Ok(instance_class(value).is_some_and(|class| is_subclass(&class, &base)))
}

fn method_alive(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let alive = slot_get(value, "_alive", |s| s.method_alive.clone())?;
    truthy(interp, &alive)
}

/// `WeakMethod.__eq__` / `__ne__`.
pub(super) fn richcompare(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op: BinaryOp,
) -> Result<Value> {
    let (this, rest) = receiver(args, "__eq__")?;
    let values = exact_positional(rest, 1, "__eq__")?;
    let other = &values[0];
    if !is_weak_method(other)? {
        return Ok(Value::not_implemented());
    }
    let eq = op == BinaryOp::Eq;
    if !method_alive(interp, this)? || !method_alive(interp, other)? {
        let same = this.is_identical_to(other);
        return Ok(Value::bool_(if eq { same } else { !same }));
    }
    let pair = [pos(this.clone()), pos(other.clone())];
    let first = ref_richcompare(interp, &pair, op)?;
    // `ref.__eq__(...) and ...` / `ref.__ne__(...) or ...`.
    if truthy(interp, &first)? != eq {
        return Ok(first);
    }
    let a = slot_get(this, "_func_ref", |s| s.func_ref.clone())?;
    let b = slot_get(other, "_func_ref", |s| s.func_ref.clone())?;
    super::support::binop(interp, &a, op, &b)
}

/// Getter for one of `WeakMethod`'s slots.
pub(super) fn get_slot(
    args: &[ExpandedCallArg],
    name: &'static str,
    read: fn(&ExtraSlots) -> Option<Value>,
) -> Result<Value> {
    let (this, _) = receiver(args, name)?;
    slot_get(this, name, read)
}

/// Setter for one of `WeakMethod`'s slots.
pub(super) fn set_slot(
    args: &[ExpandedCallArg],
    name: &'static str,
    write: fn(&mut ExtraSlots, Value),
) -> Result<Value> {
    let (this, rest) = receiver(args, name)?;
    let value = rest
        .first()
        .map(|a| a.value.clone())
        .ok_or_else(|| type_error(format!("{name}: missing value")))?;
    slot_set(this, |s| write(s, value))?;
    Ok(Value::none())
}
