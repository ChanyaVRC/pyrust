//! `coroutine_wrapper` — the iterator returned by `coroutine.__await__()` (issue #3870).

use std::any::Any;

use pyrust_core::{
    BuiltinState, BuiltinTypeOps, GcTraverse, GcVisitor, Value, ValueKind, builtin_ops_is,
};

pub struct CoroutineWrapperState {
    pub coro: Value,
}

pub struct CoroutineWrapperOps;
pub const COROUTINE_WRAPPER_OPS: &CoroutineWrapperOps = &CoroutineWrapperOps;
pub const TYPE_NAME: &str = "coroutine_wrapper";

impl BuiltinTypeOps for CoroutineWrapperOps {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn repr(&self, _state: &BuiltinState) -> String {
        "<coroutine_wrapper object>".to_string()
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn is_iterator(&self) -> bool {
        true
    }

    fn has_method(&self, name: &str) -> bool {
        matches!(name, "__iter__" | "__next__" | "send" | "throw" | "close")
    }

    fn gc_traverse(&self, state: &BuiltinState, visitor: &mut GcVisitor<'_>) -> GcTraverse {
        let Ok(borrow) = state.try_borrow() else {
            return GcTraverse::Opaque;
        };
        let Some(s) = borrow.downcast_ref::<CoroutineWrapperState>() else {
            return GcTraverse::Opaque;
        };
        visitor.value(&s.coro);
        GcTraverse::Complete
    }

    fn gc_clear(&self, state: &BuiltinState) {
        let detached = {
            let Ok(mut borrow) = state.try_borrow_mut() else {
                return;
            };
            let Some(s) = borrow.downcast_mut::<CoroutineWrapperState>() else {
                return;
            };
            std::mem::replace(&mut s.coro, Value::none())
        };
        drop(detached);
    }
}

/// Construct a `coroutine_wrapper` iterator around `coro`.
pub fn coroutine_wrapper(coro: Value) -> Value {
    let state: Box<dyn Any> = Box::new(CoroutineWrapperState { coro });
    Value::builtin_object(COROUTINE_WRAPPER_OPS, state)
}

/// Returns `true` if `ops` is `CoroutineWrapperOps`.
#[inline]
pub fn is_coroutine_wrapper_ops(ops: &dyn BuiltinTypeOps) -> bool {
    builtin_ops_is::<CoroutineWrapperOps>(ops)
}

/// Returns `true` if `value` is a `coroutine_wrapper` object.
#[inline]
pub fn is_coroutine_wrapper(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::BuiltinObject { ops, .. } if builtin_ops_is::<CoroutineWrapperOps>(ops)
    )
}

/// Extract the wrapped coroutine `Value` from a `coroutine_wrapper`.
pub fn inner_coroutine(value: &Value) -> Option<Value> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !builtin_ops_is::<CoroutineWrapperOps>(ops) {
        return None;
    }
    let borrow = state.borrow();
    borrow
        .downcast_ref::<CoroutineWrapperState>()
        .map(|s| s.coro.clone())
}
