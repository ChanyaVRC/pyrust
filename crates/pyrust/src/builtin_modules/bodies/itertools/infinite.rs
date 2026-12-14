// Infinite / repeating `itertools` iterators: `count`, `repeat`, and `cycle`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_core::{BuiltinState, BuiltinTypeOps, GcTraverse, GcVisitor, NativeLoopStep};

use super::helpers::{attr_bool, attr_cloned, expect_self, internal, make_iter, require_numeric};
use crate::builtin_modules::macros::native_state::{
    NATIVE_STATE_TYPE_NAME, set_native_state_with_ops,
};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, reject_keyword_args_expanded};
use crate::value::{PyBigInt, PyInstance, Value, ValueKind};

// ── `itertools.count` native state & `BuiltinTypeOps::loop_step` ─────────────

struct CountState {
    cur: Value,
    step: Value,
}

struct CountOps;

static COUNT_STATE_OPS: CountOps = CountOps;

impl BuiltinTypeOps for CountOps {
    fn type_name(&self) -> &'static str {
        NATIVE_STATE_TYPE_NAME
    }

    fn is_internal_storage(&self) -> bool {
        true
    }

    fn is_internal_gc_helper(&self) -> bool {
        true
    }

    fn gc_traverse(&self, state: &BuiltinState, visitor: &mut GcVisitor<'_>) -> GcTraverse {
        let Ok(borrow) = state.try_borrow() else {
            return GcTraverse::Opaque;
        };
        let Some(st) = borrow.downcast_ref::<CountState>() else {
            return GcTraverse::Opaque;
        };
        visitor.value(&st.cur);
        visitor.value(&st.step);
        GcTraverse::Complete
    }

    fn gc_clear(&self, state: &BuiltinState) {
        let removed = state.try_borrow_mut().ok().and_then(|mut borrow| {
            borrow.downcast_mut::<CountState>().map(|st| {
                (
                    std::mem::replace(&mut st.cur, Value::none()),
                    std::mem::replace(&mut st.step, Value::none()),
                )
            })
        });
        drop(removed);
    }

    fn copy_storage(&self, state: &BuiltinState) -> Option<Value> {
        let borrow = state.borrow();
        let st = borrow.downcast_ref::<CountState>()?;
        Some(Value::builtin_object(
            &COUNT_STATE_OPS,
            Box::new(CountState {
                cur: st.cur.clone(),
                step: st.step.clone(),
            }),
        ))
    }

    fn storage_elements(&self, state: &BuiltinState) -> Option<Vec<Value>> {
        let borrow = state.borrow();
        let st = borrow.downcast_ref::<CountState>()?;
        Some(vec![st.cur.clone(), st.step.clone()])
    }

    fn set_storage_elements(&self, state: &BuiltinState, elements: Vec<Value>) -> bool {
        if elements.len() != 2 {
            return false;
        }
        let mut iter = elements.into_iter();
        let cur = iter.next().unwrap();
        let step = iter.next().unwrap();
        let mut borrow = state.borrow_mut();
        let Some(st) = borrow.downcast_mut::<CountState>() else {
            return false;
        };
        st.cur = cur;
        st.step = step;
        true
    }

    fn loop_step(&self) -> Option<pyrust_core::NativeLoopStepFn> {
        Some(count_loop_step)
    }

    fn loop_step_next_name(&self) -> Option<&'static str> {
        Some(super::__pyfn_count____next___NAME)
    }
}

#[inline]
fn try_step_count_fast(st: &mut CountState) -> Option<Value> {
    enum FastNext {
        Int { out: Value, next: i64 },
        Float { out: Value, next: f64 },
    }
    let fast = match (st.cur.kind(), st.step.kind()) {
        (ValueKind::Int(cur), ValueKind::Int(step)) => cur.checked_add(step).map(|next| {
            FastNext::Int {
                out: st.cur.clone(),
                next,
            }
        }),
        (ValueKind::Float(cur), ValueKind::Float(step)) => Some(FastNext::Float {
            out: st.cur.clone(),
            next: cur + step,
        }),
        (ValueKind::Float(cur), ValueKind::Int(step)) => Some(FastNext::Float {
            out: st.cur.clone(),
            next: cur + (step as f64),
        }),
        (ValueKind::Int(cur), ValueKind::Float(step)) => Some(FastNext::Float {
            out: st.cur.clone(),
            next: (cur as f64) + step,
        }),
        _ => None,
    }?;
    match fast {
        FastNext::Int { out, next } => {
            st.cur.set_int(next);
            Some(out)
        }
        FastNext::Float { out, next } => {
            st.cur = Value::float(next);
            Some(out)
        }
    }
}

fn count_loop_step(state: &BuiltinState) -> NativeLoopStep {
    let Ok(mut borrow) = state.try_borrow_mut() else {
        return NativeLoopStep::Fallback;
    };
    let Some(st) = borrow.downcast_mut::<CountState>() else {
        return NativeLoopStep::Fallback;
    };
    match try_step_count_fast(st) {
        Some(out) => NativeLoopStep::Item(out),
        None => NativeLoopStep::Fallback,
    }
}

#[inline]
fn count_state_handle(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<BuiltinState> {
    let borrow = inst.borrow();
    let Some(ValueKind::BuiltinObject { ops, state }) =
        borrow.attrs.native_state().map(Value::kind)
    else {
        return Err(internal(fn_name));
    };
    if !pyrust_core::builtin_ops_is::<CountOps>(ops) {
        return Err(internal(fn_name));
    }
    Ok(Rc::clone(state))
}

/// CPython's `count_repr` / `count_reduce` omit `step` only when `step` is a
/// `PyLong` (`int`, `bool`, or `int` subclass) equal to `1`. A float `1.0` or
/// `Decimal(1)` is always shown.
fn is_pylong_one(step: &Value) -> bool {
    match step.kind() {
        ValueKind::Int(1) | ValueKind::Bool(true) => true,
        ValueKind::BigInt(n) => *n == PyBigInt::from(1),
        ValueKind::PyInstance(_) => {
            let Some(backing) = crate::interpreter::builtin_data_backing(step) else {
                return false;
            };
            match backing.kind() {
                ValueKind::Int(1) | ValueKind::Bool(true) => true,
                ValueKind::BigInt(n) => *n == PyBigInt::from(1),
                _ => false,
            }
        }
        _ => false,
    }
}

pub(super) fn count_init(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let user = &args[1..];
    reject_keyword_args_expanded("count", user)?;
    if user.len() > 2 {
        return Err(PyError::named(
            "TypeError",
            format!("count() takes at most 2 arguments ({} given)", user.len()),
        ));
    }
    let start = user
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(|| Value::int(0));
    let step = user
        .get(1)
        .map(|a| a.value.clone())
        .unwrap_or_else(|| Value::int(1));
    require_numeric(&start)?;
    require_numeric(&step)?;
    let this = Value::py_instance(inst);
    set_native_state_with_ops(&this, &COUNT_STATE_OPS, CountState { cur: start, step })?;
    Ok(Value::none())
}

pub(super) fn count_next(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let handle = count_state_handle(&inst, fn_name)?;
    let fallback = {
        let mut borrow = handle.try_borrow_mut().map_err(|_| internal(fn_name))?;
        let st = borrow
            .downcast_mut::<CountState>()
            .ok_or_else(|| internal(fn_name))?;
        if let Some(out) = try_step_count_fast(st) {
            return Ok(out);
        }
        (st.cur.clone(), st.step.clone())
    };
    let (cur, step) = fallback;
    let next = interp.eval_binary(cur.clone(), crate::ast::BinaryOp::Add, step)?;
    let mut borrow = handle.try_borrow_mut().map_err(|_| internal(fn_name))?;
    let st = borrow
        .downcast_mut::<CountState>()
        .ok_or_else(|| internal(fn_name))?;
    st.cur = next;
    Ok(cur)
}

pub(super) fn count_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let (cur, step) = {
        let handle = count_state_handle(&inst, fn_name)?;
        let borrow = handle.try_borrow().map_err(|_| internal(fn_name))?;
        let st = borrow
            .downcast_ref::<CountState>()
            .ok_or_else(|| internal(fn_name))?;
        (st.cur.clone(), st.step.clone())
    };
    let cur_repr = crate::interpreter::render_value_repr(interp, &cur)?;
    if is_pylong_one(&step) {
        Ok(Value::string(format!("count({cur_repr})")))
    } else {
        let step_repr = crate::interpreter::render_value_repr(interp, &step)?;
        Ok(Value::string(format!("count({cur_repr}, {step_repr})")))
    }
}

pub(super) fn count_reduce(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    if args.len() != 1 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "count.__reduce__() takes no arguments ({} given)",
                args.len() - 1
            ),
        ));
    }
    let class = Value::py_class(Rc::clone(&inst.borrow().class));
    let (cur, step) = {
        let handle = count_state_handle(&inst, fn_name)?;
        let borrow = handle.try_borrow().map_err(|_| internal(fn_name))?;
        let st = borrow
            .downcast_ref::<CountState>()
            .ok_or_else(|| internal(fn_name))?;
        (st.cur.clone(), st.step.clone())
    };
    let ctor_args = if is_pylong_one(&step) {
        Value::tuple(vec![cur])
    } else {
        Value::tuple(vec![cur, step])
    };
    Ok(Value::tuple(vec![class, ctor_args]))
}

// ── `itertools.repeat` native state & `BuiltinTypeOps::loop_step` ────────────

struct RepeatState {
    object: Value,
    remaining: Option<usize>,
}

struct RepeatOps;

static REPEAT_STATE_OPS: RepeatOps = RepeatOps;

impl BuiltinTypeOps for RepeatOps {
    fn type_name(&self) -> &'static str {
        NATIVE_STATE_TYPE_NAME
    }

    fn is_internal_storage(&self) -> bool {
        true
    }

    fn is_internal_gc_helper(&self) -> bool {
        true
    }

    fn gc_traverse(&self, state: &BuiltinState, visitor: &mut GcVisitor<'_>) -> GcTraverse {
        let Ok(borrow) = state.try_borrow() else {
            return GcTraverse::Opaque;
        };
        let Some(st) = borrow.downcast_ref::<RepeatState>() else {
            return GcTraverse::Opaque;
        };
        visitor.value(&st.object);
        GcTraverse::Complete
    }

    fn gc_clear(&self, state: &BuiltinState) {
        let removed = state.try_borrow_mut().ok().and_then(|mut borrow| {
            borrow
                .downcast_mut::<RepeatState>()
                .map(|st| std::mem::replace(&mut st.object, Value::none()))
        });
        drop(removed);
    }

    fn copy_storage(&self, state: &BuiltinState) -> Option<Value> {
        let borrow = state.borrow();
        let st = borrow.downcast_ref::<RepeatState>()?;
        Some(Value::builtin_object(
            &REPEAT_STATE_OPS,
            Box::new(RepeatState {
                object: st.object.clone(),
                remaining: st.remaining,
            }),
        ))
    }

    fn storage_elements(&self, state: &BuiltinState) -> Option<Vec<Value>> {
        let borrow = state.borrow();
        let st = borrow.downcast_ref::<RepeatState>()?;
        Some(vec![st.object.clone()])
    }

    fn set_storage_elements(&self, state: &BuiltinState, mut elements: Vec<Value>) -> bool {
        if elements.len() != 1 {
            return false;
        }
        let mut borrow = state.borrow_mut();
        let Some(st) = borrow.downcast_mut::<RepeatState>() else {
            return false;
        };
        st.object = elements.pop().unwrap();
        true
    }

    fn loop_step(&self) -> Option<pyrust_core::NativeLoopStepFn> {
        Some(repeat_loop_step)
    }

    fn loop_step_next_name(&self) -> Option<&'static str> {
        Some(super::__pyfn_repeat____next___NAME)
    }
}

fn repeat_loop_step(state: &BuiltinState) -> NativeLoopStep {
    let Ok(mut borrow) = state.try_borrow_mut() else {
        return NativeLoopStep::Fallback;
    };
    let Some(st) = borrow.downcast_mut::<RepeatState>() else {
        return NativeLoopStep::Fallback;
    };
    match st.remaining {
        None => NativeLoopStep::Item(st.object.clone()),
        Some(0) => NativeLoopStep::Exhausted,
        Some(n) => {
            st.remaining = Some(n - 1);
            NativeLoopStep::Item(st.object.clone())
        }
    }
}

#[inline]
fn with_repeat_state<R>(
    inst: &Rc<RefCell<PyInstance>>,
    fn_name: &str,
    f: impl FnOnce(&mut RepeatState) -> R,
) -> Result<R> {
    let borrow = inst.borrow();
    let Some(ValueKind::BuiltinObject { ops, state }) =
        borrow.attrs.native_state().map(Value::kind)
    else {
        return Err(internal(fn_name));
    };
    if !pyrust_core::builtin_ops_is::<RepeatOps>(ops) {
        return Err(internal(fn_name));
    }
    let mut guard = state.try_borrow_mut().map_err(|_| internal(fn_name))?;
    let st = guard
        .downcast_mut::<RepeatState>()
        .ok_or_else(|| internal(fn_name))?;
    Ok(f(st))
}

pub(super) fn repeat_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let user = &args[1..];
    reject_keyword_args_expanded("repeat", user)?;
    if user.is_empty() {
        return Err(PyError::named(
            "TypeError",
            "repeat() missing required argument 'object' (pos 1)".to_string(),
        ));
    }
    if user.len() > 2 {
        return Err(PyError::named(
            "TypeError",
            format!("repeat() takes at most 2 arguments ({} given)", user.len()),
        ));
    }
    let object = user[0].value.clone();
    let remaining: Option<usize> = match user.get(1) {
        None => None,
        Some(a) => {
            let t =
                interp.value_to_isize(&a.value, "Python int too large to convert to C ssize_t")?;
            // Negative or zero `times` yields nothing (CPython behaviour).
            Some(usize::try_from(t.max(0)).unwrap_or(0))
        }
    };
    let this = Value::py_instance(inst);
    set_native_state_with_ops(&this, &REPEAT_STATE_OPS, RepeatState { object, remaining })?;
    Ok(Value::none())
}

pub(super) fn repeat_next(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    with_repeat_state(&inst, fn_name, |st| match st.remaining {
        None => Ok(st.object.clone()),
        Some(0) => Err(PyError::named("StopIteration", String::new())),
        Some(n) => {
            st.remaining = Some(n - 1);
            Ok(st.object.clone())
        }
    })?
}

pub(super) fn repeat_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let (object, remaining) = with_repeat_state(&inst, fn_name, |st| {
        (st.object.clone(), st.remaining)
    })?;
    let obj_repr = crate::interpreter::render_value_repr(interp, &object)?;
    match remaining {
        Some(n) => Ok(Value::string(format!("repeat({obj_repr}, {n})"))),
        None => Ok(Value::string(format!("repeat({obj_repr})"))),
    }
}

/// `repeat.__length_hint__()`: the remaining count of a bounded repeat; an
/// unbounded `repeat(x)` has no length, so CPython raises the same
/// `TypeError` as `len()` of an unsized object (which `operator.length_hint`
/// then swallows into its default).
pub(super) fn repeat_length_hint(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    if args.len() != 1 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "repeat.__length_hint__() takes no arguments ({} given)",
                args.len() - 1
            ),
        ));
    }
    let remaining = with_repeat_state(&inst, fn_name, |st| st.remaining)?;
    match remaining {
        Some(n) => Ok(Value::int(n as i64)),
        None => Err(PyError::named(
            "TypeError",
            "len() of unsized object".to_string(),
        )),
    }
}

pub(super) fn repeat_reduce(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    if args.len() != 1 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "repeat.__reduce__() takes no arguments ({} given)",
                args.len() - 1
            ),
        ));
    }
    let class = Value::py_class(Rc::clone(&inst.borrow().class));
    let (object, remaining) = with_repeat_state(&inst, fn_name, |st| {
        (st.object.clone(), st.remaining)
    })?;
    let ctor_args = match remaining {
        Some(n) => Value::tuple(vec![object, Value::int(n as i64)]),
        None => Value::tuple(vec![object]),
    };
    Ok(Value::tuple(vec![class, ctor_args]))
}

// ── `itertools.cycle` ────────────────────────────────────────────────────────

pub(super) fn cycle_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let user = &args[1..];
    reject_keyword_args_expanded("cycle", user)?;
    if user.len() != 1 {
        return Err(PyError::named(
            "TypeError",
            format!("cycle expected 1 argument, got {}", user.len()),
        ));
    }
    let iter = make_iter(interp, &user[0].value)?;
    let mut a = inst.borrow_mut();
    a.attrs.insert("_iter", iter);
    a.attrs.insert("_cache", Value::list(Vec::new()));
    a.attrs.insert("_pos", Value::int(0));
    a.attrs.insert("_first_pass", Value::bool_(true));
    Ok(Value::none())
}

pub(super) fn cycle_next(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    if attr_bool(&inst, "_first_pass") {
        let iter = attr_cloned(&inst, "_iter", fn_name)?;
        match interp.try_call_next(&iter)? {
            Some(v) => {
                let cache = attr_cloned(&inst, "_cache", fn_name)?;
                cache.list_push(v.clone())?;
                return Ok(v);
            }
            None => {
                // First pass ended; release `_iter` (matching CPython's
                // `Py_CLEAR(lz->it)` so deepcopying a `cycle(gen)` after the
                // first pass succeeds) and walk `_cache`.
                let mut attrs = inst.borrow_mut();
                attrs.attrs.insert("_first_pass", Value::bool_(false));
                attrs.attrs.insert("_iter", Value::none());
            }
        }
    }
    let (item, cache_len, pos) = {
        let attrs = inst.borrow();
        let cache_val = attrs.attrs.get("_cache").ok_or_else(|| internal(fn_name))?;
        let pos = match attrs.attrs.get("_pos").map(|v| v.kind()) {
            Some(ValueKind::Int(n)) => n,
            _ => return Err(internal(fn_name)),
        };
        match cache_val.kind() {
            ValueKind::List(items) if !items.is_empty() => {
                let idx = (pos as usize) % items.len();
                (items[idx].clone(), items.len(), pos)
            }
            ValueKind::List(_) => {
                return Err(PyError::named("StopIteration", String::new()));
            }
            _ => return Err(internal(fn_name)),
        }
    };
    inst.borrow_mut()
        .attrs
        .insert("_pos", Value::int((pos + 1) % cache_len as i64));
    Ok(item)
}

#[cfg(test)]
mod loop_step_tests {
    use pyrust_core::BuiltinTypeOps;

    use super::{COUNT_STATE_OPS, REPEAT_STATE_OPS};
    use crate::interpreter::Interpreter;
    use crate::value::ValueKind;

    #[test]
    fn loop_step_names_the_wired_repeat_and_count_next() {
        let mut interp = Interpreter::default();
        let it_mod = interp.load_module("itertools").expect("itertools module");
        for (cls_name, ops) in [
            ("repeat", &REPEAT_STATE_OPS as &dyn BuiltinTypeOps),
            ("count", &COUNT_STATE_OPS as &dyn BuiltinTypeOps),
        ] {
            let cls_val = interp.get_attr(&it_mod, cls_name).expect(cls_name);
            let ValueKind::PyClass(class) = cls_val.kind() else {
                panic!("itertools.{cls_name} must be a class");
            };
            let next = crate::interpreter::lookup_class_attr(class, "__next__")
                .expect("__next__ on class");
            let ValueKind::BuiltinFunction(name) = next.kind() else {
                panic!("itertools.{cls_name}.__next__ must be a native method");
            };
            assert_eq!(Some(name), ops.loop_step_next_name());
            assert!(ops.loop_step().is_some());
        }
    }
}
