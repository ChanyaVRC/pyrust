//! Internal storage for `collections.deque`.
//!
//! `deque` itself is a Python class implemented by the `collections` module,
//! but its payload must not be a Python `list`: removing index zero from a
//! `Vec` makes `popleft()` linear.  Storage lives in a single GC-traced
//! [`InlineOpsCell`] attached to `PyInstance::attrs.native_state` via
//! `NativeStatePayload::InlineOps` (#4153), consolidating `items`, `maxlen`,
//! and the structural-mutation version in one allocation with zero `OpaqueSlot`,
//! zero `Box<dyn Any>`, and zero `native_slots` scans.

use std::cell::{Cell, Ref, RefMut};
use std::collections::VecDeque;
use std::rc::Rc;

use pyrust_core::{
    BuiltinState, BuiltinTypeOps, GcTraverse, GcVisitor, InlineNativeStateOps, InlineOpsCell,
    InlineOpsStateRc, Opaque, PyInstance, Value, ValueKind, builtin_ops_is,
};

pub const TYPE_NAME: &str = "_deque_storage";
pub const DEQUE_STORAGE_OPS: &DequeStorageOps = &DequeStorageOps;
/// Registry dispatch key for `collections.deque.__len__`.
pub const DEQUE_LEN_BUILTIN_NAME: &str = "collections.deque.__len__";
/// Registry dispatch key for `collections.deque.__init__`.
pub const DEQUE_INIT_BUILTIN_NAME: &str = "collections.deque.__init__";

/// Module-private static GC-traced inline ops table for `collections.deque`
/// (#4153). Keeping this table private guarantees every `InlineOpsCell` tagged
/// with `&DEQUE_INLINE_OPS` wraps a concrete `DequeStorageState`.
static DEQUE_INLINE_OPS: InlineNativeStateOps = InlineNativeStateOps {
    is_internal_storage: true,
    copy_storage: Some(deque_inline_copy_storage),
    loop_step: None,
    loop_step_next_name: None,
    loop_step_admits_class: None,
    gc_traverse: Some(deque_inline_gc_traverse),
    gc_clear: Some(deque_inline_gc_clear),
    recycle: None,
};

/// Shared backing buffer view backed directly by the consolidated
/// [`InlineOpsStateRc`] cell (`DequeStorageState`), avoiding a nested
/// `Rc<RefCell<VecDeque<Value>>>` allocation on `deque()` (#4153).
///
/// Wrapped in `Rc` as [`DequeData`] so existing iterator callers using
/// `Rc::clone` and `.borrow()`/`.borrow_mut()` stay source-compatible.
#[derive(Debug)]
pub struct DequeStorageView(InlineOpsStateRc);

impl DequeStorageView {
    #[inline]
    pub fn borrow(&self) -> Ref<'_, VecDeque<Value>> {
        debug_assert!(is_inline_ops(self.0.ops));
        // SAFETY: `DequeStorageView` is only constructed after verifying
        // `is_inline_storage`, which guarantees private `DEQUE_INLINE_OPS`
        // (only ever paired with `DequeStorageState`).
        Ref::map(
            unsafe { self.0.cell_unchecked::<DequeStorageState>() }.borrow(),
            |storage| &storage.items,
        )
    }

    #[inline]
    pub fn borrow_mut(&self) -> RefMut<'_, VecDeque<Value>> {
        debug_assert!(is_inline_ops(self.0.ops));
        // SAFETY: `DequeStorageView` is only constructed after verifying
        // `is_inline_storage`, which guarantees private `DEQUE_INLINE_OPS`
        // (only ever paired with `DequeStorageState`).
        RefMut::map(
            unsafe { self.0.cell_unchecked::<DequeStorageState>() }.borrow_mut(),
            |storage| &mut storage.items,
        )
    }
}

pub type DequeData = Rc<DequeStorageView>;

/// Shared structural-mutation counter observed by live deque iterators.
///
/// This is Rust-only state. Keeping it beside the opaque storage prevents
/// Python code from resizing or replacing the counter cell while an iterator
/// is reading it.
pub type DequeMutationState = Rc<Cell<i64>>;

pub struct DequeStorageState {
    items: VecDeque<Value>,
    /// Structural mutation version incremented in place on every mutation.
    version: i64,
    /// Lazily allocated shared cell mirrored for live iterators / guarded
    /// operations so `deque()` construction pays zero extra `Rc<Cell<i64>>`
    /// allocation (#4153).
    shared_mutation_state: Option<DequeMutationState>,
    maxlen: Option<usize>,
}

impl DequeStorageState {
    #[inline]
    fn bump_version(&mut self) {
        self.version = self.version.wrapping_add(1);
        if let Some(shared) = &self.shared_mutation_state {
            shared.set(self.version);
        }
    }
}

#[inline]
pub fn is_inline_ops(ops: &'static InlineNativeStateOps) -> bool {
    std::ptr::eq(ops, &DEQUE_INLINE_OPS)
}

#[inline]
pub fn is_inline_storage(cell: &InlineOpsStateRc) -> bool {
    is_inline_ops(cell.ops)
}

fn deque_inline_copy_storage(cell: &InlineOpsStateRc) -> Option<InlineOpsStateRc> {
    if !is_inline_ops(cell.ops) {
        return None;
    }
    // SAFETY: `is_inline_ops` verifies private `DEQUE_INLINE_OPS` (only ever
    // paired with `DequeStorageState`).
    let storage = unsafe { cell.cell_unchecked::<DequeStorageState>() }.borrow();
    let items: Vec<Value> = storage.items.iter().cloned().collect();
    let maxlen = storage.maxlen;
    drop(storage);
    Some(deque_inline_storage(items, maxlen))
}

fn deque_inline_gc_traverse(cell: &InlineOpsStateRc, visitor: &mut GcVisitor<'_>) -> GcTraverse {
    if !is_inline_ops(cell.ops) {
        return GcTraverse::Opaque;
    }
    // SAFETY: `is_inline_ops` verifies private `DEQUE_INLINE_OPS`.
    let Ok(storage) = unsafe { cell.cell_unchecked::<DequeStorageState>() }.try_borrow() else {
        return GcTraverse::Opaque;
    };
    for item in &storage.items {
        visitor.value(item);
    }
    GcTraverse::Complete
}

fn deque_inline_gc_clear(cell: &InlineOpsStateRc) {
    if !is_inline_ops(cell.ops) {
        return;
    }
    let detached = {
        // SAFETY: `is_inline_ops` verifies private `DEQUE_INLINE_OPS`.
        let Ok(mut storage) =
            unsafe { cell.cell_unchecked::<DequeStorageState>() }.try_borrow_mut()
        else {
            return;
        };
        storage.bump_version();
        std::mem::take(&mut storage.items)
    };
    drop(detached);
}

/// Construct a single-allocation GC-traced [`InlineOpsStateRc`] holding
/// consolidated `VecDeque` items and `maxlen` (#4153).
#[inline]
pub fn deque_inline_storage(items: Vec<Value>, maxlen: Option<usize>) -> InlineOpsStateRc {
    Rc::new(InlineOpsCell::new(
        &DEQUE_INLINE_OPS,
        DequeStorageState {
            items: VecDeque::from(items),
            version: 0,
            shared_mutation_state: None,
            maxlen,
        },
    ))
}

/// Return a [`DequeData`] handle over an inline deque storage cell.
#[inline]
pub fn inline_data(cell: &InlineOpsStateRc) -> Option<DequeData> {
    if !is_inline_storage(cell) {
        return None;
    }
    Some(Rc::new(DequeStorageView(Rc::clone(cell))))
}

/// Return the shared structural-mutation state for an inline deque storage
/// cell, lazily allocating the `Rc<Cell<i64>>` on first observation.
#[inline]
pub fn inline_mutation_state(cell: &InlineOpsStateRc) -> Option<DequeMutationState> {
    if !is_inline_storage(cell) {
        return None;
    }
    // SAFETY: `is_inline_storage` verifies private `DEQUE_INLINE_OPS`.
    let mut storage = unsafe { cell.cell_unchecked::<DequeStorageState>() }.borrow_mut();
    let version = storage.version;
    let shared = storage
        .shared_mutation_state
        .get_or_insert_with(|| Rc::new(Cell::new(version)));
    Some(Rc::clone(shared))
}

/// Bump the structural-mutation version on an inline deque storage cell.
#[inline]
pub fn bump_inline_mutation_state(cell: &InlineOpsStateRc) -> Option<()> {
    if !is_inline_storage(cell) {
        return None;
    }
    // SAFETY: `is_inline_storage` verifies private `DEQUE_INLINE_OPS`.
    let mut storage = unsafe { cell.cell_unchecked::<DequeStorageState>() }.borrow_mut();
    storage.bump_version();
    Some(())
}

/// Snapshot elements from an inline deque storage cell.
#[inline]
pub fn inline_snapshot(cell: &InlineOpsStateRc) -> Option<Vec<Value>> {
    if !is_inline_storage(cell) {
        return None;
    }
    // SAFETY: `is_inline_storage` verifies private `DEQUE_INLINE_OPS`.
    let storage = unsafe { cell.cell_unchecked::<DequeStorageState>() }.borrow();
    Some(storage.items.iter().cloned().collect())
}

/// Snapshot elements and `maxlen` from an inline deque storage cell (for
/// `copy.deepcopy`).
#[inline]
pub fn inline_snapshot_and_maxlen(cell: &InlineOpsStateRc) -> Option<(Vec<Value>, Option<usize>)> {
    if !is_inline_storage(cell) {
        return None;
    }
    // SAFETY: `is_inline_storage` verifies private `DEQUE_INLINE_OPS`.
    let storage = unsafe { cell.cell_unchecked::<DequeStorageState>() }.borrow();
    Some((storage.items.iter().cloned().collect(), storage.maxlen))
}

// ── Legacy BuiltinTypeOps carrier (kept for synthetic BuiltinObject callers) ─

pub struct DequeStorageOps;

impl BuiltinTypeOps for DequeStorageOps {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn repr(&self, _state: &BuiltinState) -> String {
        "<internal deque storage>".to_string()
    }

    fn truthy(&self, state: &BuiltinState) -> bool {
        state
            .borrow()
            .downcast_ref::<DequeStorageState>()
            .is_some_and(|storage| !storage.items.is_empty())
    }

    fn len(&self, state: &BuiltinState) -> Option<usize> {
        state
            .borrow()
            .downcast_ref::<DequeStorageState>()
            .map(|storage| storage.items.len())
    }

    fn copy_storage(&self, state: &BuiltinState) -> Option<Value> {
        let borrow = state.borrow();
        let storage = borrow.downcast_ref::<DequeStorageState>()?;
        let items: Vec<Value> = storage.items.iter().cloned().collect();
        let maxlen = storage.maxlen;
        drop(borrow);
        Some(deque_storage_with_maxlen(items, maxlen))
    }

    fn storage_elements(&self, state: &BuiltinState) -> Option<Vec<Value>> {
        let borrow = state.borrow();
        let storage = borrow.downcast_ref::<DequeStorageState>()?;
        Some(storage.items.iter().cloned().collect())
    }

    fn set_storage_elements(&self, state: &BuiltinState, elements: Vec<Value>) -> bool {
        let mut borrow = state.borrow_mut();
        match borrow.downcast_mut::<DequeStorageState>() {
            Some(storage) => {
                storage.items = VecDeque::from(elements);
                true
            }
            None => false,
        }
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
        let Some(storage) = borrow.downcast_ref::<DequeStorageState>() else {
            return GcTraverse::Opaque;
        };
        for item in &storage.items {
            visitor.value(item);
        }
        GcTraverse::Complete
    }

    fn gc_clear(&self, state: &BuiltinState) {
        let detached = {
            let Ok(mut borrow) = state.try_borrow_mut() else {
                return;
            };
            let Some(storage) = borrow.downcast_mut::<DequeStorageState>() else {
                return;
            };
            storage.bump_version();
            std::mem::take(&mut storage.items)
        };
        drop(detached);
    }
}

/// Construct opaque `BuiltinObject` `VecDeque` storage (legacy carrier for
/// synthetic unit tests). Production `collections.deque` instances use
/// [`deque_inline_storage`] via `NativeStatePayload::InlineOps`.
pub fn deque_storage(items: Vec<Value>) -> Value {
    deque_storage_with_maxlen(items, None)
}

pub fn deque_storage_with_maxlen(items: Vec<Value>, maxlen: Option<usize>) -> Value {
    let state = DequeStorageState {
        items: VecDeque::from(items),
        version: 0,
        shared_mutation_state: None,
        maxlen,
    };
    Value::builtin_object(DEQUE_STORAGE_OPS, Box::new(state))
}

#[inline]
pub fn maxlen(value: &Value) -> Option<usize> {
    with_storage_state(value, |storage| storage.maxlen).flatten()
}

pub fn is_storage(value: &Value) -> bool {
    let ValueKind::BuiltinObject { ops, .. } = value.kind() else {
        return false;
    };
    builtin_ops_is::<DequeStorageOps>(ops)
}

pub fn snapshot(value: &Value) -> Option<Vec<Value>> {
    with_storage_state(value, |storage| storage.items.iter().cloned().collect())
}

pub fn push_back_builtin(value: &Value, item: Value) -> bool {
    let Some(Opaque::BuiltinObject { state, .. }) = value.as_opaque() else {
        return false;
    };
    let mut borrow = state.borrow_mut();
    let Some(storage) = borrow.downcast_mut::<DequeStorageState>() else {
        return false;
    };
    storage.items.push_back(item);
    true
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

/// Direct `deque.append` / `deque.appendleft` on a `PyInstance` whose
/// `attrs.native_state` holds [`DEQUE_INLINE_OPS`] (#4153: 2 `RefCell` borrows
/// total, 0 `OpaqueSlot` derefs, 0 `Box<dyn Any>` derefs, 0 slot scans).
///
/// Returns `Ok(evicted)` on success; the caller must drop any evicted `Value`
/// after releasing its borrow of `inst` so finalizer/drop hooks never observe
/// an active `RefCell` borrow. Returns `Err(value)` when `native_state` is
/// missing or invalid so the caller can fall back to the general method body.
#[inline]
pub fn try_push_end(
    inst: &PyInstance,
    value: Value,
    left: bool,
) -> std::result::Result<Option<Value>, Value> {
    let Some(cell) = inst.attrs.native_state_inline_ops() else {
        return Err(value);
    };
    if !is_inline_ops(cell.ops) {
        return Err(value);
    }
    // SAFETY: `is_inline_ops(cell.ops)` verifies private `DEQUE_INLINE_OPS`,
    // which is only ever constructed with `DequeStorageState`.
    let Ok(mut storage) = unsafe { cell.cell_unchecked::<DequeStorageState>() }.try_borrow_mut()
    else {
        return Err(value);
    };
    // Single `maxlen` check: unbounded deques (`None`) skip eviction checks
    // cleanly without duplicating `VecDeque::push_{back,front}` codegen (#4243).
    let evicted = match storage.maxlen {
        None => None,
        Some(0) => {
            storage.bump_version();
            return Ok(Some(value));
        }
        Some(limit) => {
            if storage.items.len() >= limit {
                if left {
                    storage.items.pop_back()
                } else {
                    storage.items.pop_front()
                }
            } else {
                None
            }
        }
    };
    if left {
        storage.items.push_front(value);
    } else {
        storage.items.push_back(value);
    }
    storage.bump_version();
    Ok(evicted)
}

/// Direct `deque.pop` / `deque.popleft` on a `PyInstance` whose
/// `attrs.native_state` holds [`DEQUE_INLINE_OPS`] (#4153: 2 `RefCell` borrows
/// total, 0 `OpaqueSlot` derefs, 0 `Box<dyn Any>` derefs, 0 slot scans).
#[inline]
pub fn try_pop_end(inst: &PyInstance, left: bool) -> Option<std::result::Result<Value, ()>> {
    let cell = inst.attrs.native_state_inline_ops()?;
    if !is_inline_ops(cell.ops) {
        return None;
    }
    // SAFETY: `is_inline_ops(cell.ops)` verifies private `DEQUE_INLINE_OPS`,
    // which is only ever constructed with `DequeStorageState`.
    let mut storage = unsafe { cell.cell_unchecked::<DequeStorageState>() }
        .try_borrow_mut()
        .ok()?;
    let popped = if left {
        storage.items.pop_front()
    } else {
        storage.items.pop_back()
    };
    match popped {
        Some(value) => {
            storage.bump_version();
            Some(Ok(value))
        }
        None => Some(Err(())),
    }
}

/// Direct length read for a `PyInstance` whose `attrs.native_state` holds
/// [`DEQUE_INLINE_OPS`] (#4153: 2 `RefCell` borrows total, 0 `OpaqueSlot` /
/// `Box` / slot scans). Falls back to legacy `_items` slot only when absent.
#[inline]
pub fn try_instance_len(inst: &PyInstance) -> Option<usize> {
    if let Some(cell) = inst.attrs.native_state_inline_ops()
        && is_inline_ops(cell.ops)
    {
        // SAFETY: `is_inline_ops(cell.ops)` verifies private `DEQUE_INLINE_OPS`.
        return Some(
            unsafe { cell.cell_unchecked::<DequeStorageState>() }
                .borrow()
                .items
                .len(),
        );
    }
    try_instance_len_legacy_slot(inst)
}

#[cold]
#[inline(never)]
fn try_instance_len_legacy_slot(inst: &PyInstance) -> Option<usize> {
    let items_val = inst.attrs.get_slot("_items")?;
    with_storage_state(items_val, |storage| storage.items.len())
}

/// Read the consolidated `maxlen` bound directly from a `PyInstance`'s
/// `attrs.native_state` (#4153), returning `None` when unbounded or
/// uninitialized.
#[inline]
pub fn try_instance_maxlen(inst: &PyInstance) -> Option<usize> {
    if let Some(cell) = inst.attrs.native_state_inline_ops()
        && is_inline_ops(cell.ops)
    {
        // SAFETY: `is_inline_ops(cell.ops)` verifies private `DEQUE_INLINE_OPS`.
        return unsafe { cell.cell_unchecked::<DequeStorageState>() }
            .borrow()
            .maxlen;
    }
    decode_maxlen(inst.attrs.get_slot("maxlen"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_double_ended_storage() {
        let cell = deque_inline_storage(vec![Value::int(1), Value::int(2)], None);
        let alias = Rc::clone(&cell);
        let data = inline_data(&cell).expect("deque storage");
        let version = inline_mutation_state(&cell).expect("deque mutation state");
        assert_eq!(version.get(), 0);
        data.borrow_mut().push_front(Value::int(0));
        data.borrow_mut().push_back(Value::int(3));
        bump_inline_mutation_state(&cell).expect("bump mutation state");

        let values = inline_snapshot(&alias).expect("shared storage");
        assert_eq!(
            values.iter().map(Value::repr_raw).collect::<Vec<_>>(),
            ["0", "1", "2", "3"]
        );
        assert_eq!(
            inline_mutation_state(&alias)
                .expect("shared mutation state")
                .get(),
            1
        );
    }

    #[test]
    fn direct_push_pop_and_len_respect_maxlen_empty_and_mutation_state() {
        let make_deque = |items: Vec<Value>, limit: Option<usize>| {
            let class = Rc::new(std::cell::RefCell::new(pyrust_core::PyClass::new(
                "deque",
                "deque",
                None,
                indexmap::IndexMap::new(),
            )));
            let mut attrs = pyrust_core::InstanceAttrs::new();
            attrs.set_native_state_inline_ops(deque_inline_storage(items, limit));
            PyInstance { class, attrs }
        };

        // Unbounded append / appendleft / pop / popleft / len
        let inst = make_deque(vec![], None);
        let state = inline_mutation_state(inst.attrs.native_state_inline_ops().unwrap()).unwrap();
        assert_eq!(try_instance_len(&inst), Some(0));
        assert_eq!(try_instance_maxlen(&inst), None);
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
        let bounded = make_deque(vec![Value::int(1), Value::int(2)], Some(2));
        assert_eq!(try_instance_maxlen(&bounded), Some(2));
        let evicted = try_push_end(&bounded, Value::int(3), false).expect("push right");
        assert_eq!(evicted, Some(Value::int(1)));
        let evicted = try_push_end(&bounded, Value::int(0), true).expect("push left");
        assert_eq!(evicted, Some(Value::int(3)));
        assert_eq!(try_instance_len(&bounded), Some(2));
        assert_eq!(try_pop_end(&bounded, true), Some(Ok(Value::int(0))));
        assert_eq!(try_pop_end(&bounded, true), Some(Ok(Value::int(2))));

        // maxlen=0 keeps deque empty, returns pushed value to drop, bumps state
        let zero = make_deque(vec![], Some(0));
        assert_eq!(try_instance_maxlen(&zero), Some(0));
        let zero_state =
            inline_mutation_state(zero.attrs.native_state_inline_ops().unwrap()).unwrap();
        let dropped = try_push_end(&zero, Value::int(99), false).expect("maxlen=0 push");
        assert_eq!(dropped, Some(Value::int(99)));
        assert_eq!(try_instance_len(&zero), Some(0));
        assert_eq!(zero_state.get(), 1);

        // Missing `native_state` falls back cleanly
        let uninit = PyInstance {
            class: Rc::new(std::cell::RefCell::new(pyrust_core::PyClass::new(
                "deque",
                "deque",
                None,
                indexmap::IndexMap::new(),
            ))),
            attrs: pyrust_core::InstanceAttrs::new(),
        };
        assert_eq!(try_instance_len(&uninit), None);
        assert_eq!(try_instance_maxlen(&uninit), None);
        assert_eq!(try_pop_end(&uninit, false), None);
        assert_eq!(
            try_push_end(&uninit, Value::int(7), false),
            Err(Value::int(7))
        );
    }

    #[test]
    fn copy_storage_preserves_maxlen_and_resets_mutation_counter() {
        let orig = deque_inline_storage(vec![Value::int(1), Value::int(2)], Some(3));
        bump_inline_mutation_state(&orig);
        let copy_fn = orig.ops.copy_storage.expect("copy_storage hook");
        let copied = copy_fn(&orig).expect("copied");
        let (items, limit) = inline_snapshot_and_maxlen(&copied).expect("snapshot");
        assert_eq!(limit, Some(3));
        assert_eq!(items, vec![Value::int(1), Value::int(2)]);
        assert_eq!(inline_mutation_state(&copied).unwrap().get(), 0);
    }
}
