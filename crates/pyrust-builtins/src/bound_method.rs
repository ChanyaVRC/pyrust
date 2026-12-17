//! Generic "built-in bound method" — relocated from `pyrust-core` Tier 1
//! (#300).  Produced by attribute access on a Tier 1 built-in value (str,
//! list, dict, tuple, set, complex, ...) when the attribute names one of the
//! type's methods.
//!
//! Lives here as a `BuiltinObject` carrying `(name, receiver)`.  Calling the
//! resulting Value is dispatched **by the interpreter** through
//! [`as_bound_method`] before the generic trait `call` path is reached.  The
//! trait `call` is intentionally not implemented — see the mutation-propagation
//! caveat below.
//!
//! # Mutation propagation (issue #305)
//!
//! All three mutable Tier 1 containers (`list`, `dict`, `set`) now share
//! their backing storage on `Value::clone`, so captured bound methods mutate
//! through to the original receiver — matching CPython.  `dict` always
//! worked (Rc-shared `Opaque::Dict`); list and set were brought into line in
//! #305 by routing their storage through `Rc<ListInner>` / `Rc<SetInner>`
//! (see `pyrust_core::ListInner` and `pyrust_core::SetInner`).
//!
//! As a side effect, simple aliasing (`b = a; b.append(x)`) also now
//! propagates for list and set, and `id(a) == id(b)` after the assignment.
//! The direct-call form `obj.method(args)` continues to work for all three
//! types via the `CallMethod` bytecode fast path, which is independent of
//! the bound-method capture path.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::AtomicU8;

use pyrust_core::{BuiltinState, BuiltinTypeOps, Value, ValueKind};

pub struct BoundMethodState {
    pub name: Rc<String>,
    pub receiver: Value,
    /// Per-captured-method `__module__` slot. CPython initializes built-in
    /// bound methods to None, permits arbitrary assignment, and resets the
    /// slot to None on deletion.
    pub module: Value,
    /// Optional explicit unbound builtin descriptor target (e.g.
    /// `object.__repr__` or `list.__len__` bound via `descr.__get__(obj)`).
    /// When `Some`, calling this bound method invokes that exact descriptor
    /// with `receiver` as `args[0]` rather than re-dispatching on `receiver`'s
    /// own type.
    pub target_descriptor: Option<&'static str>,
}

/// Non-ZST, interior-mutable singleton ops table for bound built-in methods.
///
/// The private `AtomicU8` field guarantees two invariants:
/// 1. No code outside this module can construct another `BoundMethodOps`.
/// 2. Because `AtomicU8` has interior mutability, rustc/LLVM cannot fold
///    `BOUND_METHOD_OPS_INSTANCE`'s address with any other static.
///
/// Consequently, pointer equality against `&BOUND_METHOD_OPS_INSTANCE`
/// ([`is_bound_method_ops`]) is a sound, zero-vtable identity test proving
/// the accompanying `BuiltinState` holds a `Box<BoundMethodState>`.
pub struct BoundMethodOps(#[allow(dead_code)] AtomicU8);

static BOUND_METHOD_OPS_INSTANCE: BoundMethodOps = BoundMethodOps(AtomicU8::new(0));
pub static BOUND_METHOD_OPS: &BoundMethodOps = &BOUND_METHOD_OPS_INSTANCE;
pub const TYPE_NAME: &str = "builtin_function_or_method";

/// Pointer-identity check proving `ops` is [`BOUND_METHOD_OPS`] without a
/// virtual `<dyn Any>::type_id()` call.
#[inline(always)]
pub fn is_bound_method_ops(ops: &dyn BuiltinTypeOps) -> bool {
    let matched = std::ptr::eq(
        ops as *const dyn BuiltinTypeOps as *const (),
        &BOUND_METHOD_OPS_INSTANCE as *const BoundMethodOps as *const (),
    );
    debug_assert_eq!(
        matched,
        pyrust_core::builtin_ops_is::<BoundMethodOps>(ops),
        "BoundMethodOps pointer identity must agree with TypeId",
    );
    matched
}

#[inline(always)]
fn has_bound_method_ops(ops: &dyn BuiltinTypeOps) -> bool {
    is_bound_method_ops(ops)
}

/// Borrow `&BoundMethodState` from a `BuiltinState` cell without a dynamic
/// `<dyn Any>::type_id()` virtual call.
///
/// Access remains strictly `RefCell`-checked (`state.borrow()`).
///
/// # Safety
/// The caller must guarantee (e.g. via [`is_bound_method_ops`] or a verified
/// weak `BoundMethodState` cache identity) that `state` holds a
/// `Box<BoundMethodState>`.
#[inline(always)]
pub unsafe fn with_bound_state_unchecked<R>(
    state: &RefCell<Box<dyn Any>>,
    f: impl FnOnce(&BoundMethodState) -> R,
) -> R {
    let borrow = state.borrow();
    debug_assert!(
        borrow.is::<BoundMethodState>(),
        "with_bound_state_unchecked called on non-BoundMethodState",
    );
    let raw: *const dyn Any = &**borrow;
    // SAFETY: Caller guarantees the concrete payload inside `Box<dyn Any>` is
    // `BoundMethodState` (verified by `debug_assert!` above). `borrow` keeps
    // the `RefCell` shared borrow guard alive for the entire call to `f`.
    let bound = unsafe { &*(raw as *const BoundMethodState) };
    f(bound)
}

impl BuiltinTypeOps for BoundMethodOps {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn repr(&self, state: &BuiltinState) -> String {
        let borrow = state.borrow();
        let s = borrow
            .downcast_ref::<BoundMethodState>()
            .expect("bound method state");
        let recv_type = pyrust_core::builtin_type_name(&s.receiver);
        // Issue #2397: a bound slot dunder (`[1].__len__`) presents as a CPython
        // `method-wrapper`, including its receiver's identity address.
        let is_wrapper = match s.target_descriptor {
            Some(desc) => pyrust_core::builtin_callable_presentation(desc).is_wrapper_descriptor(),
            None => pyrust_core::builtin_callable_presentation(&format!("{recv_type}.{}", s.name))
                .is_wrapper_descriptor(),
        };
        if is_wrapper {
            format!(
                "<method-wrapper '{}' of {} object at 0x{:x}>",
                s.name,
                recv_type,
                s.receiver.value_id().unwrap_or(0),
            )
        } else {
            // Issue #2422: a bound builtin method (`[1].append`) reports its
            // receiver's identity address, matching CPython's
            // `<built-in method append of list object at 0x...>` (the bound
            // method's `__self__` is the receiver, so `id(__self__)`).
            format!(
                "<built-in method {} of {} object at 0x{:x}>",
                s.name,
                recv_type,
                s.receiver.value_id().unwrap_or(0),
            )
        }
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    /// CPython compares captured built-in methods by `(function, self)`,
    /// rather than by the transient bound-method allocation. The Rust name is
    /// the stable function identity for Tier 1 methods; the receiver must use
    /// object identity, not Python value equality (`1` and `True` compare
    /// equal as values but are not the same receiver).
    fn eq(&self, state: &BuiltinState, other: &Value) -> bool {
        let borrow = state.borrow();
        let Some(method) = borrow.downcast_ref::<BoundMethodState>() else {
            return false;
        };
        let ValueKind::BuiltinObject {
            state: other_state, ..
        } = other.kind()
        else {
            return false;
        };
        let other_borrow = other_state.borrow();
        let Some(other_method) = other_borrow.downcast_ref::<BoundMethodState>() else {
            return false;
        };
        method.name == other_method.name
            && method.target_descriptor == other_method.target_descriptor
            && same_receiver_identity(&method.receiver, &other_method.receiver)
    }

    /// Built-in bound methods are hashable in CPython (`hash([].append)` works).
    /// Hash = FNV-1a of the method name XOR receiver identity (value_id), with
    /// the CPython -1 → -2 sentinel remap applied.
    fn hash(&self, state: &BuiltinState) -> Option<u64> {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<BoundMethodState>()?;
        // FNV-1a over the method name bytes.
        let mut name_hash: u64 = 14695981039346656037u64;
        for b in s.name.as_bytes() {
            name_hash ^= *b as u64;
            name_hash = name_hash.wrapping_mul(1099511628211u64);
        }
        // Receiver identity (stable per Python object; 0 for types without an id).
        let recv_id = s.receiver.value_id().unwrap_or(0) as u64;
        let h = name_hash ^ recv_id;
        // Remap the -1 sentinel (u64::MAX as i64 == -1) to -2 (u64::MAX - 1).
        Some(if h == u64::MAX { u64::MAX - 1 } else { h })
    }

    // `call` is intentionally *not* implemented.  Bound methods on mutable
    // Tier 1 containers (list, dict, set) require a mutable handle to the
    // receiver register that only the interpreter has — calling through this
    // trait path would silently clone the receiver and discard mutations.
    // The interpreter intercepts via `as_bound_method` before reaching the
    // default trait `call`, so this path returns the trait default's
    // `TypeError: '...' object is not callable` only if something bypasses
    // the interpreter's dispatch.
}

pub(crate) fn same_receiver_identity(left: &Value, right: &Value) -> bool {
    match (left.kind(), right.kind()) {
        (ValueKind::None, ValueKind::None)
        | (ValueKind::NotImplemented, ValueKind::NotImplemented)
        | (ValueKind::Ellipsis, ValueKind::Ellipsis) => true,
        (ValueKind::Bool(a), ValueKind::Bool(b)) => a == b,
        (ValueKind::Int(a), ValueKind::Int(b)) => a == b,
        (ValueKind::Float(a), ValueKind::Float(b)) => a.to_bits() == b.to_bits(),
        (ValueKind::Complex(ar, ai), ValueKind::Complex(br, bi)) => {
            ar.to_bits() == br.to_bits() && ai.to_bits() == bi.to_bits()
        }
        (ValueKind::PyInstance(a), ValueKind::PyInstance(b)) => Rc::ptr_eq(a, b),
        (ValueKind::PyClass(a), ValueKind::PyClass(b)) => Rc::ptr_eq(a, b),
        (ValueKind::UserFunction(a), ValueKind::UserFunction(b)) => Rc::ptr_eq(a, b),
        (ValueKind::BuiltinFunction(_), ValueKind::BuiltinFunction(_)) => {
            match (left.as_function_rc(), right.as_function_rc()) {
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            }
        }
        (ValueKind::Generator(a), ValueKind::Generator(b)) => Rc::ptr_eq(a, b),
        (ValueKind::Bytes(_), ValueKind::Bytes(_)) => left.is_identical_to(right),
        (ValueKind::PyModule(a), ValueKind::PyModule(b)) => Rc::ptr_eq(a, b),
        (ValueKind::Str(_), ValueKind::Str(_))
        | (ValueKind::BigInt(_), ValueKind::BigInt(_))
        | (ValueKind::List(_), ValueKind::List(_))
        | (ValueKind::Set(_), ValueKind::Set(_))
        | (ValueKind::Dict(_), ValueKind::Dict(_))
        | (ValueKind::Tuple(_), ValueKind::Tuple(_))
        | (ValueKind::BoundMethod { .. }, ValueKind::BoundMethod { .. })
        | (ValueKind::ClassBoundMethod { .. }, ValueKind::ClassBoundMethod { .. })
        | (ValueKind::SuperProxy { .. }, ValueKind::SuperProxy { .. })
        | (ValueKind::SuperProxyClass { .. }, ValueKind::SuperProxyClass { .. })
        | (ValueKind::SuperProxyUnbound { .. }, ValueKind::SuperProxyUnbound { .. })
        | (ValueKind::BuiltinObject { .. }, ValueKind::BuiltinObject { .. }) => {
            matches!(
                (left.value_id(), right.value_id()),
                (Some(a), Some(b)) if a == b
            )
        }
        _ => false,
    }
}

/// Construct a bound-method Value pointing at `receiver.name`.
pub fn bound_method(name: impl Into<String>, receiver: Value) -> Value {
    let state: Box<dyn Any> = Box::new(BoundMethodState {
        name: Rc::new(name.into()),
        receiver,
        module: Value::none(),
        target_descriptor: None,
    });
    Value::builtin_object(BOUND_METHOD_OPS, state)
}

/// Construct a bound-method Value produced by binding a specific unbound
/// builtin descriptor (`descr.__get__(receiver)`), preserving the exact
/// descriptor target on call and presentation (issue #2964).
pub fn bound_method_for_descriptor(
    name: impl Into<String>,
    receiver: Value,
    target_descriptor: &'static str,
) -> Value {
    let state: Box<dyn Any> = Box::new(BoundMethodState {
        name: Rc::new(name.into()),
        receiver,
        module: Value::none(),
        target_descriptor: Some(target_descriptor),
    });
    Value::builtin_object(BOUND_METHOD_OPS, state)
}

/// Return the explicit descriptor target bound into a `BoundMethodState`, if
/// this bound method came from `descriptor.__get__(receiver)`.
pub fn target_descriptor(value: &Value) -> Option<&'static str> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !has_bound_method_ops(ops) {
        return None;
    }
    // SAFETY: `has_bound_method_ops(ops)` proves `state` holds `BoundMethodState`.
    unsafe { with_bound_state_unchecked(state, |s| s.target_descriptor) }
}

/// Extract `(name, receiver)` from a bound-method Value, or None if it's
/// not a bound method.  The returned `receiver` is a `Value::clone` of the
/// captured Value.  After #305, `Value::clone` on list/dict/set shares
/// the backing storage with the original, so `as_*_mut` on the returned
/// receiver propagates mutations to the captured Value.
pub fn as_bound_method(value: &Value) -> Option<(Rc<String>, Value)> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !has_bound_method_ops(ops) {
        return None;
    }
    // SAFETY: `has_bound_method_ops(ops)` proves `state` holds `BoundMethodState`.
    Some(unsafe { with_bound_state_unchecked(state, |s| (Rc::clone(&s.name), s.receiver.clone())) })
}

/// Borrow `(name, receiver, target_descriptor)` from a bound-method `Value`
/// without cloning its `Rc<String>` or receiver `Value`.
#[inline]
pub fn with_bound_method<R>(
    value: &Value,
    f: impl FnOnce(&str, &Value, Option<&'static str>) -> R,
) -> Option<R> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !has_bound_method_ops(ops) {
        return None;
    }
    // SAFETY: `has_bound_method_ops(ops)` proves `state` holds `BoundMethodState`.
    Some(unsafe {
        with_bound_state_unchecked(state, |s| {
            f(s.name.as_str(), &s.receiver, s.target_descriptor)
        })
    })
}

/// Borrow the captured receiver of a value already proved to be a bound method
/// (e.g. a warm call-site cache hit) without cloning the receiver.
#[inline]
pub fn with_bound_receiver<R>(value: &Value, f: impl FnOnce(&Value) -> R) -> Option<R> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !has_bound_method_ops(ops) {
        return None;
    }
    // SAFETY: `has_bound_method_ops(ops)` proves `state` holds `BoundMethodState`.
    Some(unsafe { with_bound_state_unchecked(state, |s| f(&s.receiver)) })
}

/// Clone the captured receiver of a value already proved to be a bound method.
#[inline]
pub fn clone_bound_receiver(value: &Value) -> Option<Value> {
    with_bound_receiver(value, Value::clone)
}

/// Read the per-object `__module__` slot of a captured built-in method.
pub fn module_value(value: &Value) -> Option<Value> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !has_bound_method_ops(ops) {
        return None;
    }
    // SAFETY: `has_bound_method_ops(ops)` proves `state` holds `BoundMethodState`.
    Some(unsafe { with_bound_state_unchecked(state, |method| method.module.clone()) })
}

/// Assign the per-object `__module__` slot of a captured built-in method.
/// Returns false when `value` is another BuiltinObject category.
pub fn set_module(value: &Value, module: Value) -> bool {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return false;
    };
    if !has_bound_method_ops(ops) {
        return false;
    }
    let mut borrow = state.borrow_mut();
    let Some(method) = borrow.downcast_mut::<BoundMethodState>() else {
        return false;
    };
    method.module = module;
    true
}

/// Returns true if `value` is a bound-method built-in.  Mirrors what
/// CPython exposes as `isinstance(x, builtin_function_or_method)`.
pub fn is_bound_method(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::BuiltinObject { ops, .. } if has_bound_method_ops(ops))
}

/// Issue #2397: returns `true` if `value` is a bound builtin slot dunder
/// (`[1].__len__`), which CPython presents as a `method-wrapper` rather than
/// the generic `builtin_function_or_method`.  Drives `type(...).__name__`.
pub fn is_method_wrapper(value: &Value) -> bool {
    if let Some(desc) = target_descriptor(value) {
        return pyrust_core::builtin_callable_presentation(desc).is_wrapper_descriptor();
    }
    let Some((name, receiver)) = as_bound_method(value) else {
        return false;
    };
    let recv_type = pyrust_core::builtin_type_name(&receiver);
    pyrust_core::builtin_callable_presentation(&format!("{recv_type}.{name}"))
        .is_wrapper_descriptor()
}
