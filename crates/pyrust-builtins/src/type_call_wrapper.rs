//! `__call__` method-wrapper — produced when `__call__` is looked up on a
//! callable object that does not define its own Python-level `__call__`.
//!
//! Two cases share this wrapper:
//!
//! * **Classes** (issue #2096): every class is callable (to construct
//!   instances) via the metaclass slot `type.__call__`.  CPython surfaces this
//!   as `C.__call__ == <method-wrapper '__call__' of type object at 0x...>`.
//! * **Functions / builtins** (issue #2550): plain functions, lambdas, and
//!   builtin functions are callable, and CPython exposes `f.__call__ ==
//!   <method-wrapper '__call__' of function object at 0x...>` (and
//!   `... of builtin_function_or_method object ...` for builtins) so that
//!   `hasattr(f, '__call__')` is `True`.
//!
//! We model it with a `BuiltinObject` carrying the bound callable plus the
//! owner's type name (for the repr); the interpreter detects it in
//! `call_function_expanded` via [`as_type_call_wrapper`] and re-dispatches the
//! call onto the bound callable (so `C.__call__(...)` behaves exactly like
//! `C(...)`, and `f.__call__(...)` like `f(...)`).

use std::any::Any;

use pyrust_core::{BuiltinState, BuiltinTypeOps, Value, ValueKind, builtin_ops_is};

pub struct TypeCallWrapperState {
    /// The callable the wrapper is bound to (`C` in `C.__call__`, `f` in
    /// `f.__call__`).
    pub callable: Value,
    /// The type name of the owner object, used only in `repr`.  CPython reports
    /// `<method-wrapper '__call__' of <owner> object at 0x...>` — `type object`
    /// for a class, `function object` for a function,
    /// `builtin_function_or_method object` for a builtin.
    pub owner: &'static str,
}

pub struct TypeCallWrapperOps;
pub const TYPE_CALL_WRAPPER_OPS: &TypeCallWrapperOps = &TypeCallWrapperOps;
// Matches CPython's `type(C.__call__).__name__`.
pub const TYPE_NAME: &str = "method-wrapper";

impl BuiltinTypeOps for TypeCallWrapperOps {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn repr(&self, state: &BuiltinState) -> String {
        // CPython: `<method-wrapper '__call__' of <owner> object at 0x...>`.
        // The address is implementation-specific; report 0x0 (matching the
        // convention used by pyrust's other lightweight introspection
        // objects, e.g. the `code` object).
        let owner = state
            .borrow()
            .downcast_ref::<TypeCallWrapperState>()
            .map(|s| s.owner)
            .unwrap_or("type");
        format!("<method-wrapper '__call__' of {owner} object at 0x0>")
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<TypeCallWrapperState>()?;
        match name {
            "__name__" => Some(Value::string("__call__")),
            // CPython reports the wrapper's `__qualname__` as
            // `<owner-type>.__call__` (`function.__call__`,
            // `builtin_function_or_method.__call__`, `type.__call__` for a
            // class, `method-wrapper.__call__` for a nested wrapper) while
            // `__name__` stays the bare slot name.
            "__qualname__" => Some(Value::string(format!("{}.__call__", s.owner))),
            // `C.__call__.__self__` is the bound callable.
            "__self__" => Some(s.callable.clone()),
            "__objclass__" => Some(s.callable.clone()),
            "__doc__" => Some(Value::string(crate::builtin_doc::CALL_WRAPPER)),
            // Every `__call__` slot wrapper is `(self, /, *args, **kwargs)`.
            "__text_signature__" => Some(Value::string(crate::text_signature::CALL_WRAPPER)),
            _ => None,
        }
    }

    // `call` is not implemented — like `bound_method` / `super_bound_builtin`,
    // the interpreter intercepts via `as_type_call_wrapper` before the trait
    // default, because re-dispatching the call needs the interpreter handle.
}

/// Construct a `type.__call__` wrapper bound to `class` (issue #2096).
pub fn type_call_wrapper(class: Value) -> Value {
    call_wrapper(class, "type")
}

/// Construct a `__call__` wrapper bound to an arbitrary callable, reporting
/// `owner` in its repr (`"function"` / `"builtin_function_or_method"` for
/// issue #2550).
pub fn call_wrapper(callable: Value, owner: &'static str) -> Value {
    let state: Box<dyn Any> = Box::new(TypeCallWrapperState { callable, owner });
    Value::builtin_object(TYPE_CALL_WRAPPER_OPS, state)
}

/// Extract the bound callable from a `__call__` wrapper Value, or `None`.
pub fn as_type_call_wrapper(value: &Value) -> Option<Value> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !builtin_ops_is::<TypeCallWrapperOps>(ops) {
        return None;
    }
    let borrow = state.borrow();
    let s = borrow.downcast_ref::<TypeCallWrapperState>()?;
    Some(s.callable.clone())
}

/// Return whether `value` is this module's callable wrapper without borrowing
/// or cloning its state.
#[inline]
pub fn is_type_call_wrapper(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::BuiltinObject { ops, .. } if builtin_ops_is::<TypeCallWrapperOps>(ops)
    )
}

// ─── function.__get__ method-wrapper ─────────────────────────────────────────

/// `f.__get__` for a Python function: CPython's `func_descr_get` slot
/// surfaced as `<method-wrapper '__get__' of function object at 0x...>`.  The
/// interpreter intercepts calls via [`as_descr_get_wrapper`] and performs the
/// binding (`f.__get__(obj)` is the bound `method`, `f.__get__(None, owner)`
/// is `f`).
pub struct DescrGetWrapperState {
    /// The function the wrapper is bound to (`__self__`).
    pub function: Value,
}

pub struct DescrGetWrapperOps;
pub const DESCR_GET_WRAPPER_OPS: &DescrGetWrapperOps = &DescrGetWrapperOps;

fn descr_get_function(state: &BuiltinState) -> Option<Value> {
    let borrow = state.try_borrow().ok()?;
    borrow
        .downcast_ref::<DescrGetWrapperState>()
        .map(|s| s.function.clone())
}

impl BuiltinTypeOps for DescrGetWrapperOps {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn repr(&self, state: &BuiltinState) -> String {
        let id = descr_get_function(state)
            .and_then(|function| function.value_id())
            .unwrap_or(0);
        format!("<method-wrapper '__get__' of function object at 0x{id:x}>")
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    /// Method-wrappers compare equal when they wrap the same slot of the same
    /// object.
    fn eq(&self, state: &BuiltinState, other: &Value) -> bool {
        let ValueKind::BuiltinObject {
            ops,
            state: other_state,
        } = other.kind()
        else {
            return false;
        };
        if !builtin_ops_is::<DescrGetWrapperOps>(ops) {
            return false;
        }
        match (descr_get_function(state), descr_get_function(other_state)) {
            (Some(a), Some(b)) => a.value_id().is_some() && a.value_id() == b.value_id(),
            _ => false,
        }
    }

    fn hash(&self, state: &BuiltinState) -> Option<u64> {
        let id = descr_get_function(state)?.value_id().unwrap_or(0) as u64;
        Some(if id == u64::MAX { u64::MAX - 1 } else { id })
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        match name {
            "__name__" => Some(Value::string("__get__")),
            "__qualname__" => Some(Value::string("function.__get__")),
            "__self__" => descr_get_function(state),
            "__doc__" => Some(Value::string(
                "Return an attribute of instance, which is of type owner.",
            )),
            "__text_signature__" => Some(Value::string("($self, instance, owner=None, /)")),
            _ => None,
        }
    }
}

/// Construct `function.__get__` bound to `function`.
pub fn descr_get_wrapper(function: Value) -> Value {
    let state: Box<dyn Any> = Box::new(DescrGetWrapperState { function });
    Value::builtin_object(DESCR_GET_WRAPPER_OPS, state)
}

/// The function a `function.__get__` wrapper is bound to, or `None`.
pub fn as_descr_get_wrapper(value: &Value) -> Option<Value> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !builtin_ops_is::<DescrGetWrapperOps>(ops) {
        return None;
    }
    descr_get_function(state)
}
