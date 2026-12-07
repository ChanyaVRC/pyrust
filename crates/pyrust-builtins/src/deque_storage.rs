//! Internal storage for `collections.deque`.
//!
//! `deque` itself is a Python class implemented by the `collections` module,
//! but its payload must not be a Python `list`: removing index zero from a
//! `Vec` makes `popleft()` linear.  This opaque built-in object keeps the
//! storage responsibility in `pyrust-builtins` and gives the module body a
//! small, typed `VecDeque` API.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use pyrust_core::{
    BuiltinState, BuiltinTypeOps, Opaque, PyInstance, Value, ValueKind, builtin_ops_is,
    intern_attr_key,
};

pub const TYPE_NAME: &str = "_deque_storage";
pub const DEQUE_STORAGE_OPS: &DequeStorageOps = &DequeStorageOps;
/// Registry dispatch key for `collections.deque.__len__`.
pub const DEQUE_LEN_BUILTIN_NAME: &str = "collections.deque.__len__";

/// Shared backing buffer.  Cloning the `Rc` preserves Python object identity
/// while allowing native iterators to keep the storage alive independently of
/// the instance attribute that owns it.
pub type DequeData = Rc<RefCell<VecDeque<Value>>>;

/// Shared structural-mutation counter observed by live deque iterators.
///
/// This is Rust-only state. Keeping it beside the opaque storage prevents
/// Python code from resizing or replacing the counter cell while an iterator
/// is reading it.
pub type DequeMutationState = Rc<Cell<i64>>;

// Thread-local justification:
// (a) Why `gil_local!`: holds the `!Send` interned `Rc<str>` key handle for
//     the `maxlen` native slot so constructing deque storage clones the shared
//     key without probing the attribute-key interner on every `deque()`.
// (b) Multi-interpreter / multi-threaded impact: Python threads in one GIL
//     group share the same interned attribute-key table; independent
//     interpreters on separate OS threads own their own handle.
pyrust_core::gil_local! {
    static MAXLEN_SLOT_KEY: Rc<str> = intern_attr_key("maxlen");
}

pub struct DequeStorageState {
    data: DequeData,
    mutation_state: DequeMutationState,
    /// Shared interned key and self-healing slot index hint for `maxlen`
    /// (#3921), eliminating a linear string scan of `native_slots` on every
    /// `append` / `appendleft`.
    maxlen_key: Rc<str>,
    maxlen_hint: Cell<u16>,
}

pub struct DequeStorageOps;

impl BuiltinTypeOps for DequeStorageOps {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn repr(&self, _state: &BuiltinState) -> String {
        "<internal deque storage>".to_string()
    }

    fn truthy(&self, state: &BuiltinState) -> bool {
        storage_data(state).is_some_and(|data| !data.borrow().is_empty())
    }

    fn len(&self, state: &BuiltinState) -> Option<usize> {
        storage_data(state).map(|data| data.borrow().len())
    }

    /// A fresh buffer holding the same elements — and a fresh mutation
    /// counter, so a deque copied mid-iteration does not inherit the
    /// original's structural-mutation stamps.
    fn copy_storage(&self, state: &BuiltinState) -> Option<Value> {
        let data = storage_data(state)?;
        let items: Vec<Value> = data.borrow().iter().cloned().collect();
        Some(deque_storage(items))
    }

    fn storage_elements(&self, state: &BuiltinState) -> Option<Vec<Value>> {
        let data = storage_data(state)?;
        let items = data.borrow().iter().cloned().collect();
        Some(items)
    }

    fn set_storage_elements(&self, state: &BuiltinState, elements: Vec<Value>) -> bool {
        match storage_data(state) {
            Some(data) => {
                *data.borrow_mut() = VecDeque::from(elements);
                true
            }
            None => false,
        }
    }

    fn is_internal_storage(&self) -> bool {
        true
    }
}

fn storage_data(state: &BuiltinState) -> Option<DequeData> {
    let borrow = state.borrow();
    borrow
        .downcast_ref::<DequeStorageState>()
        .map(|storage| Rc::clone(&storage.data))
}

fn storage_mutation_state(state: &BuiltinState) -> Option<DequeMutationState> {
    let borrow = state.borrow();
    borrow
        .downcast_ref::<DequeStorageState>()
        .map(|storage| Rc::clone(&storage.mutation_state))
}

/// Construct opaque, shared `VecDeque` storage from items in logical order.
pub fn deque_storage(items: Vec<Value>) -> Value {
    let state = DequeStorageState {
        data: Rc::new(RefCell::new(VecDeque::from(items))),
        mutation_state: Rc::new(Cell::new(0)),
        maxlen_key: MAXLEN_SLOT_KEY.with(Rc::clone),
        // Canonical deque layout inserts `_items` at 0 and `maxlen` at 1;
        // `get_slot_hinted` verifies key identity and refreshes on mismatch.
        maxlen_hint: Cell::new(1),
    };
    Value::builtin_object(DEQUE_STORAGE_OPS, Box::new(state))
}

/// Return the shared buffer when `value` is internal deque storage.
pub fn data(value: &Value) -> Option<DequeData> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !builtin_ops_is::<DequeStorageOps>(ops) {
        return None;
    }
    storage_data(state)
}

/// Return the shared structural-mutation state for internal deque storage.
pub fn mutation_state(value: &Value) -> Option<DequeMutationState> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    if !builtin_ops_is::<DequeStorageOps>(ops) {
        return None;
    }
    storage_mutation_state(state)
}

#[inline]
fn with_storage_state<R>(value: &Value, f: impl FnOnce(&DequeStorageState) -> R) -> Option<R> {
    let Opaque::BuiltinObject { state, .. } = value.as_opaque()? else {
        return None;
    };
    let borrow = state.borrow();
    let storage = borrow.downcast_ref::<DequeStorageState>()?;
    Some(f(storage))
}

#[inline]
fn decode_maxlen(value: Option<&Value>) -> Option<usize> {
    let value = value?;
    if value.is_none() {
        return None;
    }
    if let Some(n) = value.as_inline_int() {
        return (n >= 0).then_some(n as usize);
    }
    match value.kind() {
        ValueKind::Int(n) if n >= 0 => Some(n as usize),
        ValueKind::Bool(b) => Some(b as usize),
        _ => None,
    }
}

/// Whether `value` is the native `collections.deque.__len__` descriptor.
#[inline]
pub fn is_len_builtin(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::BuiltinFunction(DEQUE_LEN_BUILTIN_NAME)
    )
}

/// Bump the structural-mutation state, wrapping after `i64::MAX`.
pub fn bump_mutation_state(value: &Value) -> Option<()> {
    with_storage_state(value, |storage| {
        storage
            .mutation_state
            .set(storage.mutation_state.get().wrapping_add(1));
    })
}

pub fn is_storage(value: &Value) -> bool {
    with_storage_state(value, |_| ()).is_some()
}

pub fn snapshot(value: &Value) -> Option<Vec<Value>> {
    with_storage_state(value, |storage| {
        storage.data.borrow().iter().cloned().collect()
    })
}

/// Direct single-borrow `deque.append` / `deque.appendleft` on a `PyInstance`
/// whose `_items` native slot holds valid [`DequeStorageState`].
///
/// Returns `Ok(evicted)` on success; the caller must drop any evicted `Value`
/// after releasing its borrow of `inst` so finalizer/drop hooks never observe
/// an active `RefCell` borrow. Returns `Err(value)` when `_items` is missing
/// or overwritten so the caller can fall back to the general method body
/// (which lazily initializes storage or raises the canonical `TypeError`).
#[inline]
pub fn try_push_end(
    inst: &PyInstance,
    value: Value,
    left: bool,
) -> std::result::Result<Option<Value>, Value> {
    let Some(items_val) = inst.attrs.get_slot("_items") else {
        return Err(value);
    };
    let Some(Opaque::BuiltinObject { state, .. }) = items_val.as_opaque() else {
        return Err(value);
    };
    let borrow = state.borrow();
    let Some(storage) = borrow.downcast_ref::<DequeStorageState>() else {
        return Err(value);
    };
    let maxlen = decode_maxlen(
        inst.attrs
            .get_slot_hinted(&storage.maxlen_key, &storage.maxlen_hint),
    );
    if maxlen == Some(0) {
        storage
            .mutation_state
            .set(storage.mutation_state.get().wrapping_add(1));
        return Ok(Some(value));
    }
    let evicted = {
        let mut data = storage.data.borrow_mut();
        let evicted = if let Some(limit) = maxlen
            && data.len() >= limit
        {
            if left {
                data.pop_back()
            } else {
                data.pop_front()
            }
        } else {
            None
        };
        if left {
            data.push_front(value);
        } else {
            data.push_back(value);
        }
        evicted
    };
    storage
        .mutation_state
        .set(storage.mutation_state.get().wrapping_add(1));
    Ok(evicted)
}

/// Direct single-borrow `deque.pop` / `deque.popleft` on a `PyInstance` whose
/// `_items` native slot holds valid [`DequeStorageState`].
///
/// Returns:
/// - `Some(Ok(value))` when an element was popped (and mutation state bumped);
/// - `Some(Err(()))` when the deque is empty (mutation state unchanged; caller
///   raises `IndexError: pop from an empty deque`);
/// - `None` when `_items` is missing or overwritten (caller falls back to the
///   general method body).
#[inline]
pub fn try_pop_end(inst: &PyInstance, left: bool) -> Option<std::result::Result<Value, ()>> {
    let items_val = inst.attrs.get_slot("_items")?;
    with_storage_state(items_val, |storage| {
        let popped = {
            let mut data = storage.data.borrow_mut();
            if left {
                data.pop_front()
            } else {
                data.pop_back()
            }
        };
        match popped {
            Some(value) => {
                storage
                    .mutation_state
                    .set(storage.mutation_state.get().wrapping_add(1));
                Ok(value)
            }
            None => Err(()),
        }
    })
}

/// Direct single-borrow length read for a `PyInstance` whose `_items` native
/// slot holds valid [`DequeStorageState`]. Returns `None` when `_items` is
/// missing or overwritten so the caller can fall back to `deque.__len__`.
#[inline]
pub fn try_instance_len(inst: &PyInstance) -> Option<usize> {
    let items_val = inst.attrs.get_slot("_items")?;
    with_storage_state(items_val, |storage| storage.data.borrow().len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_double_ended_storage() {
        let value = deque_storage(vec![Value::int(1), Value::int(2)]);
        let alias = value.clone();
        let data = data(&value).expect("deque storage");
        let version = mutation_state(&value).expect("deque mutation state");
        assert_eq!(version.get(), 0);
        data.borrow_mut().push_front(Value::int(0));
        data.borrow_mut().push_back(Value::int(3));
        bump_mutation_state(&value).expect("bump mutation state");

        let values = snapshot(&alias).expect("shared storage");
        assert_eq!(
            values.iter().map(Value::repr_raw).collect::<Vec<_>>(),
            ["0", "1", "2", "3"]
        );
        assert_eq!(
            mutation_state(&alias).expect("shared mutation state").get(),
            1
        );
    }

    #[test]
    fn direct_push_pop_and_len_respect_maxlen_empty_and_mutation_state() {
        let make_deque = |items: Vec<Value>, maxlen: Value| {
            let class = Rc::new(RefCell::new(pyrust_core::PyClass::new(
                "deque",
                "deque",
                None,
                indexmap::IndexMap::new(),
            )));
            let mut attrs = pyrust_core::InstanceAttrs::new();
            attrs.insert_slot("_items", deque_storage(items));
            attrs.insert_slot("maxlen", maxlen);
            PyInstance { class, attrs }
        };

        // Unbounded append / appendleft / pop / popleft / len
        let inst = make_deque(vec![], Value::none());
        let state = mutation_state(inst.attrs.get_slot("_items").unwrap()).unwrap();
        assert_eq!(try_instance_len(&inst), Some(0));
        assert_eq!(try_pop_end(&inst, false), Some(Err(())));
        assert_eq!(try_pop_end(&inst, true), Some(Err(())));
        assert_eq!(state.get(), 0, "empty pop must not bump mutation state");

        assert!(try_push_end(&inst, Value::int(10), false).is_ok());
        assert!(try_push_end(&inst, Value::int(20), false).is_ok());
        assert!(try_push_end(&inst, Value::int(5), true).is_ok());
        assert_eq!(try_instance_len(&inst), Some(3));
        assert_eq!(state.get(), 3);
        assert_eq!(try_pop_end(&inst, true), Some(Ok(Value::int(5))));
        assert_eq!(try_pop_end(&inst, false), Some(Ok(Value::int(20))));
        assert_eq!(try_instance_len(&inst), Some(1));
        assert_eq!(state.get(), 5);

        // Bounded maxlen=2 eviction from both ends
        let bounded = make_deque(vec![Value::int(1), Value::int(2)], Value::int(2));
        let evicted = try_push_end(&bounded, Value::int(3), false).expect("push right");
        assert_eq!(evicted, Some(Value::int(1)));
        let evicted = try_push_end(&bounded, Value::int(0), true).expect("push left");
        assert_eq!(evicted, Some(Value::int(3)));
        assert_eq!(try_instance_len(&bounded), Some(2));
        assert_eq!(try_pop_end(&bounded, true), Some(Ok(Value::int(0))));
        assert_eq!(try_pop_end(&bounded, true), Some(Ok(Value::int(2))));

        // maxlen=0 keeps deque empty, returns pushed value to drop, bumps state
        let zero = make_deque(vec![], Value::int(0));
        let zero_state = mutation_state(zero.attrs.get_slot("_items").unwrap()).unwrap();
        let dropped = try_push_end(&zero, Value::int(99), false).expect("maxlen=0 push");
        assert_eq!(dropped, Some(Value::int(99)));
        assert_eq!(try_instance_len(&zero), Some(0));
        assert_eq!(zero_state.get(), 1);

        // Missing or overwritten `_items` falls back cleanly
        let uninit = PyInstance {
            class: Rc::new(RefCell::new(pyrust_core::PyClass::new(
                "deque",
                "deque",
                None,
                indexmap::IndexMap::new(),
            ))),
            attrs: pyrust_core::InstanceAttrs::new(),
        };
        assert_eq!(try_instance_len(&uninit), None);
        assert_eq!(try_pop_end(&uninit, false), None);
        assert_eq!(
            try_push_end(&uninit, Value::int(7), false),
            Err(Value::int(7))
        );
    }

    #[test]
    fn maxlen_slot_hint_adapts_to_non_default_slot_order_and_missing_maxlen() {
        let class = Rc::new(RefCell::new(pyrust_core::PyClass::new(
            "SubDeque",
            "SubDeque",
            None,
            indexmap::IndexMap::new(),
        )));

        // Reversed slot order: `maxlen` at 0, `_items` at 1 (default hint is 1).
        let mut attrs = pyrust_core::InstanceAttrs::new();
        attrs.insert_slot("maxlen", Value::int(2));
        attrs.insert_slot(
            "_items",
            deque_storage(vec![Value::int(10), Value::int(20)]),
        );
        let reversed = PyInstance {
            class: Rc::clone(&class),
            attrs,
        };
        assert_eq!(
            try_push_end(&reversed, Value::int(30), false),
            Ok(Some(Value::int(10)))
        );
        assert_eq!(
            try_push_end(&reversed, Value::int(40), false),
            Ok(Some(Value::int(20)))
        );
        assert_eq!(try_pop_end(&reversed, true), Some(Ok(Value::int(30))));

        // Shifted slot order with extra prefix slot and bool maxlen (`True` == 1).
        let mut shifted_attrs = pyrust_core::InstanceAttrs::new();
        shifted_attrs.insert_slot("_extra", Value::int(999));
        shifted_attrs.insert_slot("_items", deque_storage(vec![]));
        shifted_attrs.insert_slot("maxlen", Value::bool_(true));
        let shifted = PyInstance {
            class: Rc::clone(&class),
            attrs: shifted_attrs,
        };
        assert_eq!(try_push_end(&shifted, Value::int(1), false), Ok(None));
        assert_eq!(
            try_push_end(&shifted, Value::int(2), false),
            Ok(Some(Value::int(1)))
        );
        assert_eq!(try_instance_len(&shifted), Some(1));

        // Missing `maxlen` slot behaves as unbounded.
        let mut no_maxlen_attrs = pyrust_core::InstanceAttrs::new();
        no_maxlen_attrs.insert_slot("_items", deque_storage(vec![]));
        let no_maxlen = PyInstance {
            class,
            attrs: no_maxlen_attrs,
        };
        assert_eq!(try_push_end(&no_maxlen, Value::int(1), false), Ok(None));
        assert_eq!(try_push_end(&no_maxlen, Value::int(2), false), Ok(None));
        assert_eq!(try_instance_len(&no_maxlen), Some(2));
    }
}
