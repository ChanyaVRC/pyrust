/// Opaque identity of one concrete Python `member_descriptor` storage cell.
///
/// The visible slot name is presentation metadata, not a physical key:
/// `class B(A): __slots__ = ("x",)` creates a second cell distinct from
/// `A.x`. Native exception fields use the separate name-keyed slot namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MemberSlotId(u64);

impl MemberSlotId {
    /// Allocate the identity for a newly-created member descriptor.
    pub fn fresh() -> Self {
        static NEXT_MEMBER_SLOT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_MEMBER_SLOT_ID.fetch_add(1, Ordering::Relaxed);
        assert_ne!(id, 0, "member slot identity space exhausted");
        Self(id)
    }
}

/// Per-instance attribute storage for `PyInstance`.
///
/// CPython shares the attribute-name layout across all instances of a class
/// (PEP 412 key-sharing dicts) and pyrust previously stored a full
/// `IndexMap<String, Value>` per instance — duplicating both the key strings
/// and the hash-table scaffolding in every object (#2012: ~3.15× CPython's
/// per-instance footprint).
///
/// This type replaces that with two contained wins:
///
/// 1. **Interned keys** — names are `Rc<str>` pulled from a per-thread interner
///    ([`intern_attr_key`]), so the bytes for each distinct name are allocated
///    once and shared across every instance, not duplicated per instance.
/// 2. **Compact linear storage** — a plain `Vec<(Rc<str>, Value)>` instead of a
///    hash map.  Instances almost always have a handful of attributes, for
///    which linear scan beats hashing and avoids the IndexMap `RawTable` +
///    capacity overhead entirely.  Insertion order is preserved natively, which
///    CPython requires for `__dict__` iteration.
///
/// **Hybrid index** (#2162): the linear scan in (2) becomes a cold-access cliff
/// for *wide* instances — once an instance carries more than [`INDEX_THRESHOLD`]
/// attributes, a `find()` over the `Vec` costs more than the IndexMap hash
/// lookup it replaced (measured crossover ~16 attrs; 50 attrs ~2.26× slower).
/// To keep the small-instance win while restoring O(1) cold access for wide
/// instances, a side `HashMap<Rc<str>, usize>` (FxHash, name → slot in
/// `entries`) is lazily built once `entries` grows past the threshold.  The
/// `Vec` remains the source of truth for storage and insertion order; the index
/// is a pure lookup accelerator that `get`/`contains_key`/`insert` consult when
/// present, kept in sync on insert and rebuilt on the (rare) shift-remove.
#[derive(Debug, Clone)]
pub struct InstanceAttrs {
    entries: Vec<(Rc<str>, Value)>,
    /// Lazily allocated uncommon storage. Keeping the wide-dict index and
    /// descriptor/native slots behind the same pointer preserves the compact
    /// footprint of plain instances.
    aux: Option<Box<InstanceAttrsAux>>,
    /// When set (issue #1981), the instance's `__dict__` was replaced wholesale
    /// by `obj.__dict__ = d`, and `d` itself is the live backing store.  All
    /// attribute reads/writes route through this real `dict` Value, so
    /// `obj.__dict__ is d` holds and mutations alias both ways (and non-str
    /// keys round-trip). `entries` retains the previous inline backing, while
    /// `aux.native_slots` and `aux.member_slots` remain independent storage. An
    /// `instance_dict` proxy obtained before replacement remains attached to
    /// `entries` just as a real CPython dict does. `Value::unset()` (the
    /// common case) means no replacement; the sentinel instead of an
    /// `Option` keeps room for `gc` inside the 48-byte footprint (U14b).
    dict_ref: Value,
    /// GC registry back-link of the owning `RefCell<PyInstance>` payload
    /// (U14b). Kept here rather than in `PyInstance` so its many struct
    /// literals stay unchanged; untracked when the storage drops.
    pub(crate) gc: GcLink,
    /// Bitflags for CPython-parity lazy `__dict__` materialisation & tracking
    /// (#4057). Occupies 1 byte of the 4-byte tail padding after `gc`, keeping
    /// `size_of::<InstanceAttrs>()` at 48 bytes.
    dict_gc_flags: Cell<u8>,
}

/// Bit 0 of `InstanceAttrs::dict_gc_flags`: an `instance_dict` proxy has been
/// exposed (`obj.__dict__` / `vars(obj)`), mirroring CPython 3.12 materialising
/// a split-table `PyDictObject` out of inline values.
const INSTANCE_DICT_EXPOSED_BIT: u8 = 1;
/// Bit 1 of `InstanceAttrs::dict_gc_flags`: the exposed `instance_dict` proxy
/// has held at least one GC-trackable value (CPython `MAINTAIN_TRACKING`).
const INSTANCE_DICT_TRACKED_BIT: u8 = 2;
/// Mask for the two `__dict__` exposure/tracking bits.
const INSTANCE_DICT_BITS: u8 = INSTANCE_DICT_EXPOSED_BIT | INSTANCE_DICT_TRACKED_BIT;
/// Bit 2 of `InstanceAttrs::dict_gc_flags`: PEP 442 — the instance's `__del__`
/// has run, or is queued to run, and must not run again (#3341, #4130).
/// Kept in the existing flags byte so `is_finalized` needs zero pointer chases,
/// `mark_finalized` needs zero heap allocation, and `InstanceAttrsAux` stays
/// exactly 112 bytes.
const INSTANCE_FINALIZED_BIT: u8 = 4;
/// Bits 3..=4 of `InstanceAttrs::dict_gc_flags`: exact native-slot shape tag
/// for standard exception pool recycling (#4212).
///
/// - `0` (`EXC_SLOT_SHAPE_NONE`): unknown / non-standard native slots (fall
///   back to slot-name checks on recycle).
/// - `1` (`EXC_SLOT_SHAPE_BASE`): `aux.native_slots` has length 2 with exact
///   keys `["args", "__traceback__"]`.
/// - `2` (`EXC_SLOT_SHAPE_STOP_ITER`): `aux.native_slots` has length 3 with
///   exact keys `["args", "__traceback__", "value"]`.
///
/// Any structural mutation to `native_slots` (pushing a new slot, removing a
/// slot, or GC clearing) clears these bits back to `EXC_SLOT_SHAPE_NONE`.
const EXC_SLOT_SHAPE_SHIFT: u8 = 3;
const EXC_SLOT_SHAPE_MASK: u8 = 0b11 << EXC_SLOT_SHAPE_SHIFT;
const EXC_SLOT_SHAPE_BASE: u8 = 1 << EXC_SLOT_SHAPE_SHIFT;
const EXC_SLOT_SHAPE_STOP_ITER: u8 = 2 << EXC_SLOT_SHAPE_SHIFT;

impl Default for InstanceAttrs {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

/// Loop-step hook operating directly on an [`InlineOpsCell`] payload (#4153).
pub type InlineNativeLoopStepFn = fn(&Rc<InlineOpsCell<dyn std::any::Any>>) -> NativeLoopStep;

/// Shared handle to an inline native-state cell paired with thin static hooks.
pub type InlineOpsStateRc = Rc<InlineOpsCell<dyn std::any::Any>>;

/// Thin static operations table for untraced inline native-state payloads
/// (`io.BytesIO`, `io.StringIO`) that still need copy or `for`-loop hooks
/// without wrapping state in a `BuiltinObject` `Value` / `OpaqueSlot` (#4153).
#[derive(Debug)]
pub struct InlineNativeStateOps {
    /// Whether `copy.copy` / `copy.deepcopy` should detach this payload via
    /// [`Self::copy_storage`] rather than sharing the `Rc`.
    pub is_internal_storage: bool,
    /// Produce an independent clone of the underlying state for `copy.copy` /
    /// `copy.deepcopy`.
    pub copy_storage: Option<fn(&InlineOpsStateRc) -> Option<InlineOpsStateRc>>,
    /// Direct `for`-loop step hook (mirroring [`BuiltinTypeOps::loop_step`]).
    pub loop_step: Option<InlineNativeLoopStepFn>,
    /// Registry name of the native `__next__` method reproduced by [`Self::loop_step`].
    pub loop_step_next_name: Option<&'static str>,
    /// Optional predicate restricting which classes [`Self::loop_step`] may
    /// stand in for (for example, exact-type-only `io.StringIO`, where
    /// subclasses must iterate through `self.readline()`). `None` admits any
    /// class whose `__next__` resolves to [`Self::loop_step_next_name`].
    pub loop_step_admits_class: Option<fn(&PyClass) -> bool>,
    /// Optional cyclic-GC traversal hook for traced inline payloads (e.g.
    /// `collections.deque`, #4153). `None` for untraced payloads (`BytesIO`,
    /// `StringIO`).
    pub gc_traverse: Option<fn(&InlineOpsStateRc, &mut GcVisitor<'_>) -> GcTraverse>,
    /// Optional cyclic-GC clear hook invoked after the owning `PyInstance`
    /// borrow is released so shared `InlineOpsStateRc` references (e.g. live
    /// iterators) cannot keep a cycle alive (#4153).
    pub gc_clear: Option<fn(&InlineOpsStateRc)>,
    /// Optional bounded-pool recycle hook invoked when a uniquely owned
    /// `InlineOpsStateRc` (`strong == 1, weak == 0`) is detached on instance
    /// drop or re-initialization (#4166).
    pub recycle: Option<fn(InlineOpsStateRc)>,
}

/// Single-allocation inline native-state cell with thin static ops (#4153).
///
/// Unsizes from `Rc<InlineOpsCell<T>>` to `Rc<InlineOpsCell<dyn Any>>` (16 B
/// fat pointer), keeping `size_of::<NativeStatePayload>() == 24` and
/// `size_of::<InstanceAttrsAux>() == 104` while avoiding both `Box<T>` and
/// `OpaqueSlot`.
pub struct InlineOpsCell<T: ?Sized> {
    pub ops: &'static InlineNativeStateOps,
    pub cell: RefCell<T>,
}

impl<T: ?Sized> InlineOpsCell<T> {
    #[inline]
    pub fn new(ops: &'static InlineNativeStateOps, value: T) -> Self
    where
        T: Sized,
    {
        Self {
            ops,
            cell: RefCell::new(value),
        }
    }
}

impl InlineOpsCell<dyn std::any::Any> {
    /// Borrow the underlying `RefCell<T>` directly without a dynamic
    /// `Any::type_id` virtual call (#4153).
    ///
    /// # Safety
    /// The caller must guarantee (for example via `std::ptr::eq` on `self.ops`
    /// against a module-private static [`InlineNativeStateOps`] only ever paired
    /// with `T`) that `self` was originally constructed as `InlineOpsCell<T>`
    /// before unsizing to `InlineOpsCell<dyn Any>`.
    #[inline(always)]
    pub unsafe fn cell_unchecked<T: 'static>(&self) -> &RefCell<T> {
        debug_assert!(
            self.cell.try_borrow().map_or(true, |b| b.is::<T>()),
            "InlineOpsCell::cell_unchecked called with mismatched type {}",
            std::any::type_name::<T>(),
        );
        // SAFETY: Caller guarantees `self` was constructed as `InlineOpsCell<T>`
        // and unsized to `InlineOpsCell<dyn Any>`. Casting the thin data pointer
        // to `*const InlineOpsCell<T>` recovers the exact concrete struct layout
        // with the same shared borrow lifetime as `&self`.
        unsafe { &(*(self as *const Self as *const InlineOpsCell<T>)).cell }
    }
}

impl std::fmt::Debug for InlineOpsCell<dyn std::any::Any> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineOpsCell")
            .field("ops", &self.ops)
            .finish_non_exhaustive()
    }
}

/// Typed Rust payload attached to a `PyInstance` via `#[native_state(T)]`
/// (#4105, #4130, #4153).
///
/// Untraced payloads use [`Self::Inline`] (`Rc<RefCell<dyn Any>>`) or
/// [`Self::InlineOps`] (`Rc<InlineOpsCell<dyn Any>>` carrying thin static
/// copy/loop-step hooks without an `OpaqueSlot` or inner `Box<dyn Any>`);
/// GC-traced and full `BuiltinTypeOps` payloads keep [`Self::Builtin`]
/// carrying a `BuiltinObject` `Value`.
#[derive(Debug, Clone, Default)]
pub enum NativeStatePayload {
    #[default]
    None,
    /// Untraced typed Rust payload stored directly without an `OpaqueSlot`.
    Inline(Rc<RefCell<dyn std::any::Any>>),
    /// Untraced typed Rust payload with thin static copy/loop-step hooks,
    /// stored in a single `Rc` without an `OpaqueSlot` or `Box<dyn Any>`.
    InlineOps(InlineOpsStateRc),
    /// GC-traced or provider-ops-backed payload carried in a `BuiltinObject` `Value`.
    Builtin(Value),
}

impl NativeStatePayload {
    #[inline]
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    #[inline]
    pub fn is_some(&self) -> bool {
        !self.is_none()
    }

    #[inline]
    pub fn as_inline(&self) -> Option<&Rc<RefCell<dyn std::any::Any>>> {
        match self {
            Self::Inline(rc) => Some(rc),
            _ => None,
        }
    }

    #[inline]
    pub fn as_inline_ops(&self) -> Option<&InlineOpsStateRc> {
        match self {
            Self::InlineOps(rc) => Some(rc),
            _ => None,
        }
    }

    #[inline]
    pub fn as_builtin(&self) -> Option<&Value> {
        match self {
            Self::Builtin(v) => Some(v),
            _ => None,
        }
    }

    #[inline]
    pub fn as_builtin_mut(&mut self) -> Option<&mut Value> {
        match self {
            Self::Builtin(v) => Some(v),
            _ => None,
        }
    }

    #[inline]
    pub fn into_builtin(self) -> Option<Value> {
        match self {
            Self::Builtin(v) => Some(v),
            _ => None,
        }
    }

    #[inline]
    pub fn take(&mut self) -> Self {
        std::mem::take(self)
    }

    /// Release this payload, routing a uniquely owned [`Self::InlineOps`] cell
    /// with a registered [`InlineNativeStateOps::recycle`] hook back to its
    /// owner's bounded pool instead of freeing it (#4166).
    #[inline]
    pub fn recycle_or_drop(self) {
        if let Self::InlineOps(rc) = self
            && Rc::strong_count(&rc) == 1
            && Rc::weak_count(&rc) == 0
            && let Some(recycle) = rc.ops.recycle
        {
            recycle(rc);
        }
    }
}

/// Uncommon per-instance state.
///
/// `index` accelerates wide visible dictionaries (boxed so small/slotted
/// instances pay only 8 B instead of a 48 B inline `HashMap`). `native_slots`
/// stores interpreter-owned named fields such as BaseException's C-style
/// members and opaque stdlib payloads (`_cursor`, `_items`, `_buf`).
/// `member_slots` stores Python `__slots__` cells by descriptor identity.
/// `builtin_data` stores the opaque backing value for built-in subclasses
/// (`list`, `dict`, `set`, `bytearray`, `int`, `str`, …) using `Value::unset()`
/// as its empty sentinel (8 B instead of 16 B). All are physically separate
/// from each other and from the Python-visible `__dict__` (#2968).
///
/// `native_state` holds the typed Rust payload of a `#[native_state(T)]`
/// class (#4105, #4130). It is declared directly after `native_slots` so drop
/// order, GC edge order and `gc.get_referents` order are unchanged from that
/// slot position, and it is never counted by `slot_len` nor reachable through
/// `get_slot`.
#[derive(Debug, Clone)]
pub(crate) struct InstanceAttrsAux {
    // Boxed intentionally: wide dicts (>16 attrs) are rare, while boxing keeps
    // `InstanceAttrsAux` at 112 B (2 cache lines) for all slotted / native-state
    // / exception instances (#4130).
    #[allow(clippy::box_collection)]
    index: Option<Box<HashMap<Rc<str>, usize, FxBuildHasher>>>,
    native_slots: Vec<(Rc<str>, Value)>,
    native_state: NativeStatePayload,
    member_slots: smallvec::SmallVec<[(MemberSlotId, Value); 2]>,
    builtin_data: Value,
}

impl Default for InstanceAttrsAux {
    #[inline]
    fn default() -> Self {
        Self {
            index: None,
            native_slots: Vec::new(),
            native_state: NativeStatePayload::None,
            member_slots: smallvec::SmallVec::new(),
            builtin_data: Value::unset(),
        }
    }
}

// `native_state` (#4105) lives behind the `aux` box, so plain instances keep
// their 48-byte footprint, `NativeStatePayload` stays 24 B (#4153), and
// `InstanceAttrsAux` stays <= 112 B (well inside the 128-byte allocator class /
// 2 cache lines, #4130).
const _: () = assert!(std::mem::size_of::<InstanceAttrs>() == 48);
const _: () = assert!(std::mem::size_of::<NativeStatePayload>() == 24);
const _: () = assert!(std::mem::size_of::<InstanceAttrsAux>() <= 112);

/// Number of emptied slot-storage blocks kept per thread for reuse.
const SPARE_SLOT_STORAGE_LIMIT: usize = 16;
/// A block whose slot vector grew past this many entries is freed instead of
/// parked, so an unusually wide instance cannot pin its buffer.
const SPARE_SLOT_STORAGE_MAX_SLOTS: usize = 8;
/// Number of emptied zero-slot aux blocks (used by `native_state` and
/// `__slots__` member-slot instances) kept per thread for reuse (#4130).
const SPARE_NATIVE_STATE_AUX_LIMIT: usize = 16;
/// Number of emptied small inline `entries` vectors kept per thread for reuse (#4130).
const SPARE_INLINE_ENTRIES_LIMIT: usize = 16;
/// Maximum capacity of a recycled inline `entries` vector so wide instances
/// cannot pin large buffers in the pool.
const SPARE_INLINE_ENTRIES_MAX_CAP: usize = 8;

/// Emptied inline attribute storage vector recycled via `SPARE_INLINE_ENTRIES`.
type InlineEntriesVec = Vec<(Rc<str>, Value)>;

// Thread-local justification:
// (a) Why `thread_local!`: the parked blocks and vectors are emptied scratch
//     memory (no `Value`, no key handle, no native payload) reused as an
//     allocator optimisation, so the pools need neither atomics nor a lock and
//     match `Value`'s thread-confined ownership model.
// (b) Multi-interpreter / multi-threaded impact: interpreters on one thread
//     share the bounded pools, which carry no Python-observable state; each
//     OS thread owns independent pools that are freed on exit.
thread_local! {
    /// Emptied [`InstanceAttrsAux`] blocks with `1..=8` `native_slots` capacity
    /// left behind by dropped slot-bearing instances (exceptions, streams),
    /// reused by [`InstanceAttrs::from_native_slots`] and
    /// [`InstanceAttrs::insert_slot`] (issue #3426, #4130).
    ///
    /// The boxes are the point: each parked entry is the very heap block an
    /// instance's `aux` pointer will own again, so the pool must hold boxes.
    #[allow(clippy::vec_box)]
    static SPARE_SLOT_STORAGE: RefCell<Vec<Box<InstanceAttrsAux>>> =
        const { RefCell::new(Vec::new()) };

    /// Emptied [`InstanceAttrsAux`] blocks with `native_slots.capacity() == 0`
    /// and unspilled `member_slots`, reused by
    /// [`InstanceAttrs::from_native_state_inline`], `set_native_state*`, and
    /// `insert_member_slot` (v14 A1, #4130).
    #[allow(clippy::vec_box)]
    static SPARE_NATIVE_STATE_AUX: RefCell<Vec<Box<InstanceAttrsAux>>> =
        const { RefCell::new(Vec::new()) };

    /// Emptied small inline attribute vectors (`1..=8` capacity), reused by
    /// [`InstanceAttrs::append_first_inline_keyed`] (v14 A1, #4130).
    static SPARE_INLINE_ENTRIES: RefCell<Vec<InlineEntriesVec>> =
        const { RefCell::new(Vec::new()) };
}

/// Take a parked, empty slot-storage block (`native_slots.capacity() in 1..=8`),
/// if this thread has one.
fn take_spare_slot_storage() -> Option<Box<InstanceAttrsAux>> {
    SPARE_SLOT_STORAGE
        .try_with(|pool| pool.try_borrow_mut().ok()?.pop())
        .ok()
        .flatten()
}

/// Take a parked, empty aux block (`native_slots.capacity() == 0`, unspilled
/// `member_slots`), if this thread has one.
#[inline]
fn take_spare_native_state_aux() -> Option<Box<InstanceAttrsAux>> {
    SPARE_NATIVE_STATE_AUX
        .try_with(|pool| pool.try_borrow_mut().ok()?.pop())
        .ok()
        .flatten()
}

/// Take a parked zero-slot aux block or allocate a fresh default one.
#[inline(never)]
fn take_spare_native_state_aux_or_default() -> Box<InstanceAttrsAux> {
    take_spare_native_state_aux().unwrap_or_default()
}

/// Take a parked, empty inline `entries` vector (`cap <= 8`), if this thread
/// has one.
#[inline]
fn take_spare_inline_entries() -> Option<Vec<(Rc<str>, Value)>> {
    SPARE_INLINE_ENTRIES
        .try_with(|pool| pool.try_borrow_mut().ok()?.pop())
        .ok()
        .flatten()
}

/// Park the aux storage of an instance that is being dropped.
///
/// Everything `aux` owns is released here in exact field order *before* any
/// TLS pool is touched, because dropping a slot/member/native-state value may
/// drop further instances (or queue `__del__` finalizers) and re-enter this
/// function.
///
/// - Blocks with `native_slots.capacity() in 1..=8` park into
///   `SPARE_SLOT_STORAGE` (reused by exceptions / native-slot instances).
/// - Blocks with `native_slots.capacity() == 0` and unspilled `member_slots`
///   park into `SPARE_NATIVE_STATE_AUX` (reused by `#[native_state]` and
///   `__slots__` instances, #4130).
#[inline(never)]
fn recycle_slot_storage(mut aux: Box<InstanceAttrsAux>) {
    if aux.index.is_some()
        || !aux.builtin_data.is_unset()
        || aux.member_slots.spilled()
        || aux.native_slots.capacity() > SPARE_SLOT_STORAGE_MAX_SLOTS
    {
        aux.native_state.take().recycle_or_drop();
        return;
    }
    let native_cap = aux.native_slots.capacity();
    aux.native_slots.clear();
    aux.native_state.take().recycle_or_drop();
    aux.member_slots.clear();
    if native_cap == 0 {
        let _ = SPARE_NATIVE_STATE_AUX.try_with(|pool| {
            if let Ok(mut pool) = pool.try_borrow_mut()
                && pool.len() < SPARE_NATIVE_STATE_AUX_LIMIT
            {
                pool.push(aux);
            }
        });
    } else {
        let _ = SPARE_SLOT_STORAGE.try_with(|pool| {
            if let Ok(mut pool) = pool.try_borrow_mut()
                && pool.len() < SPARE_SLOT_STORAGE_LIMIT
            {
                pool.push(aux);
            }
        });
    }
}

/// Park an emptied small inline `entries` vector (`cap <= 8`) for reuse.
///
/// Clears all `(Rc<str>, Value)` entries *before* touching `SPARE_INLINE_ENTRIES`
/// so re-entrant drops or `__del__` queueing cannot contend on the TLS `RefCell`.
#[inline(never)]
fn recycle_inline_entries(mut entries: Vec<(Rc<str>, Value)>) {
    entries.clear();
    let _ = SPARE_INLINE_ENTRIES.try_with(|pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < SPARE_INLINE_ENTRIES_LIMIT
        {
            pool.push(entries);
        }
    });
}

impl Drop for InstanceAttrs {
    fn drop(&mut self) {
        gc_untrack(&self.gc);
        if let Some(aux) = self.aux.take() {
            recycle_slot_storage(aux);
        }
        let cap = self.entries.capacity();
        if cap > 0 && cap <= SPARE_INLINE_ENTRIES_MAX_CAP {
            let entries = std::mem::take(&mut self.entries);
            recycle_inline_entries(entries);
        }
    }
}

/// Attribute count above which [`InstanceAttrs`] builds a hash index for
/// O(1) cold lookups.  At or below this, linear scan over the compact `Vec`
/// wins (the #2161 small-instance memory + speed gain); the measured crossover
/// versus the old IndexMap hash lookup is ~16 attributes.
const INDEX_THRESHOLD: usize = 16;

/// Target lane for recycling a uniquely owned `Rc<RefCell<PyInstance>>` (#4146).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstancePoolLane {
    /// `aux == None`, inline `entries` cleared (retaining `cap <= 8`).
    Plain,
    /// `aux` with pre-keyed `[("args", unset), ("__traceback__", None)]` and
    /// `native_slots.cap <= 8`.
    Exc,
    /// `aux` with pre-keyed `[("args", unset), ("__traceback__", None),
    /// ("value", None)]` and `native_slots.cap <= 8` (`StopIteration`, #4166).
    StopIter,
    /// `aux` with `native_slots.cap == 0`, unspilled empty `member_slots`, and
    /// `native_state == None`.
    Aux,
    /// Wide or special shape (wide index, spilled slots, `builtin_data`, etc.):
    /// drop instead of parking.
    Discard,
}

impl InstanceAttrs {
    /// Untrack from GC, reset all flags, drop all owned attribute/slot values,
    /// and classify this instance's storage shape into one of the bounded
    /// per-thread instance pools (#4146).
    ///
    /// Runs *before* any TLS pool `RefCell` is borrowed so re-entrant drops
    /// triggered by releasing attribute values cannot contend on the pools.
    pub(crate) fn reset_for_pool_recycle(&mut self) -> InstancePoolLane {
        gc_untrack(&self.gc);
        let flags = self.dict_gc_flags.get_mut();
        let exc_shape = *flags & EXC_SLOT_SHAPE_MASK;
        *flags = 0;
        if !self.dict_ref.is_unset() {
            let old_dict = std::mem::replace(&mut self.dict_ref, Value::unset());
            drop(old_dict);
        }
        if self.entries.capacity() <= SPARE_INLINE_ENTRIES_MAX_CAP {
            self.entries.clear();
        } else {
            let old_entries = std::mem::take(&mut self.entries);
            drop(old_entries);
        }
        let Some(aux) = self.aux.as_mut() else {
            return InstancePoolLane::Plain;
        };
        if aux.index.is_some()
            || !aux.builtin_data.is_unset()
            || aux.member_slots.spilled()
            || aux.native_slots.capacity() > SPARE_SLOT_STORAGE_MAX_SLOTS
        {
            return InstancePoolLane::Discard;
        }
        aux.native_state.take().recycle_or_drop();
        aux.member_slots.clear();
        match exc_shape {
            EXC_SLOT_SHAPE_BASE => {
                debug_assert_eq!(aux.native_slots.len(), 2);
                debug_assert_eq!(aux.native_slots[0].0.as_ref(), "args");
                debug_assert_eq!(aux.native_slots[1].0.as_ref(), "__traceback__");
                let old_args = std::mem::replace(&mut aux.native_slots[0].1, Value::unset());
                drop(old_args);
                if !aux.native_slots[1].1.is_none() {
                    let old_tb = std::mem::replace(&mut aux.native_slots[1].1, Value::none());
                    drop(old_tb);
                }
                return InstancePoolLane::Exc;
            }
            EXC_SLOT_SHAPE_STOP_ITER => {
                debug_assert_eq!(aux.native_slots.len(), 3);
                debug_assert_eq!(aux.native_slots[0].0.as_ref(), "args");
                debug_assert_eq!(aux.native_slots[1].0.as_ref(), "__traceback__");
                debug_assert_eq!(aux.native_slots[2].0.as_ref(), "value");
                let old_args = std::mem::replace(&mut aux.native_slots[0].1, Value::unset());
                drop(old_args);
                if !aux.native_slots[1].1.is_none() {
                    let old_tb = std::mem::replace(&mut aux.native_slots[1].1, Value::none());
                    drop(old_tb);
                }
                if !aux.native_slots[2].1.is_none() {
                    let old_val = std::mem::replace(&mut aux.native_slots[2].1, Value::none());
                    drop(old_val);
                }
                return InstancePoolLane::StopIter;
            }
            _ => {}
        }
        let native_cap = aux.native_slots.capacity();
        if native_cap == 0 {
            return InstancePoolLane::Aux;
        }
        if aux.native_slots.len() >= 2
            && aux.native_slots[0].0.as_ref() == "args"
            && aux.native_slots[1].0.as_ref() == "__traceback__"
        {
            if aux.native_slots.len() >= 3 && aux.native_slots[2].0.as_ref() == "value" {
                aux.native_slots.truncate(3);
                let old_args = std::mem::replace(&mut aux.native_slots[0].1, Value::unset());
                drop(old_args);
                if !aux.native_slots[1].1.is_none() {
                    let old_tb = std::mem::replace(&mut aux.native_slots[1].1, Value::none());
                    drop(old_tb);
                }
                if !aux.native_slots[2].1.is_none() {
                    let old_val = std::mem::replace(&mut aux.native_slots[2].1, Value::none());
                    drop(old_val);
                }
                return InstancePoolLane::StopIter;
            }
            aux.native_slots.truncate(2);
            let old_args = std::mem::replace(&mut aux.native_slots[0].1, Value::unset());
            drop(old_args);
            if !aux.native_slots[1].1.is_none() {
                let old_tb = std::mem::replace(&mut aux.native_slots[1].1, Value::none());
                drop(old_tb);
            }
            return InstancePoolLane::Exc;
        }
        InstancePoolLane::Discard
    }

    /// Construct storage with an empty pre-attached zero-slot `aux` block
    /// (miss path for `POOL_INSTANCE_AUX`, #4146).
    #[inline]
    pub(crate) fn with_empty_aux() -> Self {
        InstanceAttrs {
            entries: Vec::new(),
            aux: Some(take_spare_native_state_aux_or_default()),
            dict_ref: Value::unset(),
            gc: GcLink::new(),
            dict_gc_flags: Cell::new(0),
        }
    }

    /// Reinitialize a parked `POOL_INSTANCE_EXC` instance's pre-keyed
    /// `[("args", unset), ("__traceback__", None)]` slots in place without
    /// re-borrowing TLS slot keys (#4166).
    #[inline]
    pub(crate) fn init_recycled_exc_base_fast(&mut self, args_val: Value, min_slot_cap: usize) {
        let slots = &mut self
            .aux
            .as_mut()
            .expect("recycled POOL_INSTANCE_EXC entry owns aux")
            .native_slots;
        debug_assert_eq!(slots.len(), 2);
        debug_assert_eq!(slots[0].0.as_ref(), "args");
        debug_assert_eq!(slots[1].0.as_ref(), "__traceback__");
        debug_assert!(slots[0].1.is_unset());
        debug_assert!(slots[1].1.is_none());
        slots[0].1 = args_val;
        if min_slot_cap > 2 && min_slot_cap > slots.capacity() {
            slots.reserve(min_slot_cap - 2);
        }
        debug_assert_eq!(*self.dict_gc_flags.get_mut(), 0);
        *self.dict_gc_flags.get_mut() = EXC_SLOT_SHAPE_BASE;
    }

    /// Append a third native slot (e.g. `"value"`) to a recycled
    /// `POOL_INSTANCE_EXC` instance when `POOL_INSTANCE_STOP_ITER` missed (#4166).
    #[inline]
    pub(crate) fn push_recycled_exc_slot(&mut self, key: Rc<str>, val: Value) {
        let slots = &mut self
            .aux
            .as_mut()
            .expect("recycled POOL_INSTANCE_EXC entry owns aux")
            .native_slots;
        slots.push((key, val));
        let flags = self.dict_gc_flags.get_mut();
        if (*flags & EXC_SLOT_SHAPE_MASK) == EXC_SLOT_SHAPE_BASE
            && slots.len() == 3
            && slots[2].0.as_ref() == "value"
        {
            *flags = (*flags & !EXC_SLOT_SHAPE_MASK) | EXC_SLOT_SHAPE_STOP_ITER;
        } else {
            *flags &= !EXC_SLOT_SHAPE_MASK;
        }
    }

    /// Reinitialize a parked `POOL_INSTANCE_STOP_ITER` instance's pre-keyed
    /// `[("args", unset), ("__traceback__", None), ("value", None)]` slots in
    /// place without touching TLS slot keys or pushing `"value"` (#4166).
    #[inline]
    pub(crate) fn init_recycled_exc_stop_iter_fast(&mut self, args_val: Value, value_val: Value) {
        let slots = &mut self
            .aux
            .as_mut()
            .expect("recycled POOL_INSTANCE_STOP_ITER entry owns aux")
            .native_slots;
        debug_assert_eq!(slots.len(), 3);
        debug_assert_eq!(slots[0].0.as_ref(), "args");
        debug_assert_eq!(slots[1].0.as_ref(), "__traceback__");
        debug_assert_eq!(slots[2].0.as_ref(), "value");
        debug_assert!(slots[0].1.is_unset());
        debug_assert!(slots[1].1.is_none());
        debug_assert!(slots[2].1.is_none());
        slots[0].1 = args_val;
        if !value_val.is_none() {
            slots[2].1 = value_val;
        }
        debug_assert_eq!(*self.dict_gc_flags.get_mut(), 0);
        *self.dict_gc_flags.get_mut() = EXC_SLOT_SHAPE_STOP_ITER;
    }

    /// Reinitialize a parked `POOL_INSTANCE_EXC` instance's pre-keyed
    /// `[("args", unset), ("__traceback__", None)]` slots in place (#4146).
    #[inline]
    pub(crate) fn init_recycled_exc_base(
        &mut self,
        args_key: &Rc<str>,
        tb_key: &Rc<str>,
        args_val: Value,
        min_slot_cap: usize,
    ) {
        debug_assert_eq!(args_key.as_ref(), "args");
        debug_assert_eq!(tb_key.as_ref(), "__traceback__");
        let slots = &mut self
            .aux
            .as_mut()
            .expect("recycled POOL_INSTANCE_EXC entry owns aux")
            .native_slots;
        debug_assert_eq!(slots.len(), 2);
        debug_assert!(slots[0].1.is_unset());
        debug_assert!(slots[1].1.is_none());
        if !Rc::ptr_eq(&slots[0].0, args_key) {
            slots[0].0 = Rc::clone(args_key);
        }
        if !Rc::ptr_eq(&slots[1].0, tb_key) {
            slots[1].0 = Rc::clone(tb_key);
        }
        slots[0].1 = args_val;
        if min_slot_cap > slots.capacity() {
            slots.reserve(min_slot_cap - 2);
        }
        debug_assert_eq!(*self.dict_gc_flags.get_mut(), 0);
        *self.dict_gc_flags.get_mut() = EXC_SLOT_SHAPE_BASE;
    }

    /// Reinitialize a parked `POOL_INSTANCE_EXC` instance for `StopIteration`
    /// (`args`, `__traceback__`, `value`) in place (#4146).
    #[inline]
    pub(crate) fn init_recycled_exc_stop_iter(
        &mut self,
        args_key: &Rc<str>,
        tb_key: &Rc<str>,
        value_key: &Rc<str>,
        args_val: Value,
        value_val: Value,
    ) {
        debug_assert_eq!(value_key.as_ref(), "value");
        self.init_recycled_exc_base(args_key, tb_key, args_val, 3);
        self.aux
            .as_mut()
            .expect("recycled POOL_INSTANCE_EXC entry owns aux")
            .native_slots
            .push((Rc::clone(value_key), value_val));
        *self.dict_gc_flags.get_mut() = EXC_SLOT_SHAPE_STOP_ITER;
    }

    /// Reinitialize a parked `POOL_INSTANCE_AUX` instance with an inline
    /// untraced native-state payload (#4146).
    #[inline]
    pub(crate) fn init_recycled_aux_native_state_inline(
        &mut self,
        rc: Rc<RefCell<dyn std::any::Any>>,
    ) {
        let aux = self
            .aux
            .as_mut()
            .expect("recycled POOL_INSTANCE_AUX entry owns aux");
        debug_assert!(aux.native_state.is_none());
        aux.native_state = NativeStatePayload::Inline(rc);
    }

    pub fn new() -> Self {
        InstanceAttrs {
            entries: Vec::new(),
            aux: None,
            dict_ref: Value::unset(),
            gc: GcLink::new(),
            dict_gc_flags: Cell::new(0),
        }
    }

    pub fn with_capacity(cap: usize) -> Self {
        InstanceAttrs {
            entries: Vec::with_capacity(cap),
            aux: None,
            dict_ref: Value::unset(),
            gc: GcLink::new(),
            dict_gc_flags: Cell::new(0),
        }
    }

    /// Construct storage for an instance known to populate C-style slots.
    ///
    /// Plain instances use [`Self::new`] and never pay this allocation.
    pub fn with_slot_capacity(cap: usize) -> Self {
        InstanceAttrs {
            entries: Vec::new(),
            aux: Some(Box::new(InstanceAttrsAux {
                index: None,
                native_slots: Vec::with_capacity(cap),
                native_state: NativeStatePayload::None,
                member_slots: smallvec::SmallVec::new(),
                builtin_data: Value::unset(),
            })),
            dict_ref: Value::unset(),
            gc: GcLink::new(),
            dict_gc_flags: Cell::new(0),
        }
    }

    /// Construct storage directly with an inline untraced native-state payload,
    /// reusing a parked zero-slot [`InstanceAttrsAux`] block from
    /// `SPARE_NATIVE_STATE_AUX` (v14 A1, #4130).
    #[inline]
    pub fn from_native_state_inline(rc: Rc<RefCell<dyn std::any::Any>>) -> Self {
        let mut aux = take_spare_native_state_aux_or_default();
        aux.native_state = NativeStatePayload::Inline(rc);
        InstanceAttrs {
            entries: Vec::new(),
            aux: Some(aux),
            dict_ref: Value::unset(),
            gc: GcLink::new(),
            dict_gc_flags: Cell::new(0),
        }
    }

    /// Construct storage from C-style slots the caller has already keyed.
    ///
    /// Lets a hot constructor (a built-in exception, issue #3426) hand over
    /// its slots with shared key handles instead of looking each name up in
    /// the interner and scanning for an existing entry, and reuses the slot
    /// storage a dropped instance of the same shape left behind (see
    /// [`recycle_slot_storage`]).  The names must be distinct, exactly as
    /// repeated [`Self::insert_slot`] calls would leave them.  `capacity` is
    /// the number of slots the instance is expected to end up with.
    pub fn from_native_slots<const N: usize>(
        native_slots: [(Rc<str>, Value); N],
        capacity: usize,
    ) -> Self {
        debug_assert!(
            native_slots
                .iter()
                .enumerate()
                .all(|(index, (name, _))| native_slots[..index]
                    .iter()
                    .all(|(seen, _)| seen != name)),
            "native slot names must be distinct"
        );
        let mut aux = take_spare_slot_storage().unwrap_or_default();
        aux.native_slots.reserve(capacity.max(N));
        aux.native_slots.extend(native_slots);
        InstanceAttrs {
            entries: Vec::new(),
            aux: Some(aux),
            dict_ref: Value::unset(),
            gc: GcLink::new(),
            dict_gc_flags: Cell::new(0),
        }
    }

    /// Construct standard `BaseException`-layout slot storage tagged with
    /// `EXC_SLOT_SHAPE_BASE` so pool recycling skips string comparisons (#4212).
    #[inline]
    pub(crate) fn from_exc_base_slots(
        args_key: Rc<str>,
        tb_key: Rc<str>,
        args: Value,
        min_slot_cap: usize,
    ) -> Self {
        debug_assert_eq!(args_key.as_ref(), "args");
        debug_assert_eq!(tb_key.as_ref(), "__traceback__");
        let mut attrs =
            Self::from_native_slots([(args_key, args), (tb_key, Value::none())], min_slot_cap);
        *attrs.dict_gc_flags.get_mut() = EXC_SLOT_SHAPE_BASE;
        attrs
    }

    /// Construct standard `StopIteration`-layout slot storage tagged with
    /// `EXC_SLOT_SHAPE_STOP_ITER` so pool recycling skips string comparisons (#4212).
    #[inline]
    pub(crate) fn from_exc_stop_iter_slots(
        args_key: Rc<str>,
        tb_key: Rc<str>,
        value_key: Rc<str>,
        args: Value,
        value: Value,
    ) -> Self {
        debug_assert_eq!(args_key.as_ref(), "args");
        debug_assert_eq!(tb_key.as_ref(), "__traceback__");
        debug_assert_eq!(value_key.as_ref(), "value");
        let mut attrs = Self::from_native_slots(
            [
                (args_key, args),
                (tb_key, Value::none()),
                (value_key, value),
            ],
            3,
        );
        *attrs.dict_gc_flags.get_mut() = EXC_SLOT_SHAPE_STOP_ITER;
        attrs
    }

    /// True once an `instance_dict` proxy has been exposed for this instance's
    /// inline attributes (`obj.__dict__` / `vars(obj)`).
    #[inline]
    pub fn is_dict_exposed(&self) -> bool {
        (self.dict_gc_flags.get() & INSTANCE_DICT_EXPOSED_BIT) != 0
    }

    /// True when the exposed `instance_dict` proxy is GC-tracked (has held at
    /// least one GC-trackable value since exposure, matching CPython 3.12's
    /// `MAINTAIN_TRACKING` on split-table instance dicts).
    #[inline]
    pub fn is_dict_tracked(&self) -> bool {
        (self.dict_gc_flags.get() & INSTANCE_DICT_TRACKED_BIT) != 0
    }

    /// Mark this instance's inline `__dict__` as exposed (`obj.__dict__` /
    /// `vars(obj)`), latching `INSTANCE_DICT_TRACKED_BIT` if any current inline
    /// attribute value is GC-trackable.
    #[inline]
    pub fn mark_dict_exposed(&self) {
        let flags = self.dict_gc_flags.get();
        if (flags & INSTANCE_DICT_EXPOSED_BIT) == 0 {
            let tracked = if self.entries.iter().any(|(_, v)| value_gc_may_be_tracked(v)) {
                INSTANCE_DICT_TRACKED_BIT
            } else {
                0
            };
            self.dict_gc_flags
                .set(flags | INSTANCE_DICT_EXPOSED_BIT | tracked);
        }
    }

    /// Update the exposed `__dict__` tracking bit when storing a value into
    /// inline storage. Unexposed or already-tracked instances exit in one byte
    /// compare.
    #[inline(always)]
    fn note_inline_gc_value(&self, value: &Value) {
        let flags = self.dict_gc_flags.get();
        if (flags & INSTANCE_DICT_BITS) == INSTANCE_DICT_EXPOSED_BIT
            && value_gc_may_be_tracked(value)
        {
            self.dict_gc_flags.set(flags | INSTANCE_DICT_TRACKED_BIT);
        }
    }

    /// Visit every value stored in C-style native slots, the typed native
    /// state (when backed by a `BuiltinObject` `Value`), and Python `__slots__`
    /// member cells (independent of `__dict__`).
    pub fn for_each_slot_value(&self, mut f: impl FnMut(&Value)) {
        if let Some(aux) = self.aux.as_deref() {
            for (_, v) in &aux.native_slots {
                f(v);
            }
            if let NativeStatePayload::Builtin(v) = &aux.native_state {
                f(v);
            }
            for (_, v) in &aux.member_slots {
                f(v);
            }
        }
    }

    /// True iff this instance's `__dict__` was replaced wholesale (issue #1981),
    /// so attribute storage is a live external `dict` rather than `entries`.
    /// Hot-path callers (VM inline cache) consult this to skip the `entries`
    /// fast path for the rare dict-backed instance.
    #[inline]
    pub fn is_dict_backed(&self) -> bool {
        !self.dict_ref.is_unset()
    }

    /// Replace the instance `__dict__` with a live `dict` Value (issue #1981).
    /// The dict is stored by reference, so `obj.__dict__ is d` holds and later
    /// mutations alias both ways.
    ///
    /// `entries` is preserved as the backing of any previously returned
    /// `instance_dict` proxy. Descriptor/native slots live separately in
    /// `aux`, so neither old proxies nor the replacement dict can affect them.
    pub fn set_dict_ref(&mut self, dict: Value) {
        self.dict_ref = dict;
    }

    /// Read a C-style slot from storage physically independent of `__dict__`.
    ///
    /// A slot named `x` can therefore coexist with `obj.__dict__["x"]`.
    #[inline]
    pub fn get_slot(&self, name: &str) -> Option<&Value> {
        self.aux
            .as_ref()?
            .native_slots
            .iter()
            .find(|(key, _)| key.as_ref() == name)
            .map(|(_, value)| value)
    }

    /// Hinted variant of [`Self::get_slot`] for native exception slot read
    /// caches (#3915).  `key` is the interned attribute key
    /// ([`crate::intern_attr_key`]); the slot at `hint` is accepted only when
    /// its key is that same allocation.  Otherwise the slots are scanned by
    /// name, which also accepts non-interned keys, and `hint` is refreshed.
    /// Same result as `get_slot(key)`; the hint is a verified guess, never
    /// trusted.
    #[inline]
    pub fn get_slot_hinted(&self, key: &Rc<str>, hint: &std::cell::Cell<u16>) -> Option<&Value> {
        let slots = &self.aux.as_ref()?.native_slots;
        if let Some((k, v)) = slots.get(usize::from(hint.get()))
            && Rc::ptr_eq(k, key)
        {
            return Some(v);
        }
        Self::get_slot_hinted_slow(slots, key, hint)
    }

    #[inline(never)]
    fn get_slot_hinted_slow<'a>(
        slots: &'a [(Rc<str>, Value)],
        key: &Rc<str>,
        hint: &std::cell::Cell<u16>,
    ) -> Option<&'a Value> {
        let pos = slots
            .iter()
            .position(|(k, _)| Rc::ptr_eq(k, key) || k.as_ref() == key.as_ref())?;
        hint.set(u16::try_from(pos).unwrap_or(u16::MAX));
        Some(&slots[pos].1)
    }

    /// Mutable C-style slot lookup.
    #[inline]
    pub fn get_slot_mut(&mut self, name: &str) -> Option<&mut Value> {
        self.aux
            .as_mut()?
            .native_slots
            .iter_mut()
            .find(|(key, _)| key.as_ref() == name)
            .map(|(_, value)| value)
    }

    /// Write a C-style slot without touching the Python-visible mapping.
    pub fn insert_slot(&mut self, name: impl AsRef<str>, value: Value) -> Option<Value> {
        let name = name.as_ref();
        let aux = self
            .aux
            .get_or_insert_with(|| take_spare_slot_storage().unwrap_or_default());
        if let Some((_, old)) = aux
            .native_slots
            .iter_mut()
            .find(|(key, _)| key.as_ref() == name)
        {
            return Some(std::mem::replace(old, value));
        }
        *self.dict_gc_flags.get_mut() &= !EXC_SLOT_SHAPE_MASK;
        aux.native_slots.push((intern_attr_key(name), value));
        None
    }

    /// Remove a C-style slot without touching a same-named `__dict__` entry.
    pub fn shift_remove_slot(&mut self, name: &str) -> Option<Value> {
        let aux = self.aux.as_mut()?;
        let pos = aux
            .native_slots
            .iter()
            .position(|(key, _)| key.as_ref() == name)?;
        let removed = aux.native_slots.remove(pos).1;
        *self.dict_gc_flags.get_mut() &= !EXC_SLOT_SHAPE_MASK;
        self.drop_empty_aux();
        Some(removed)
    }

    /// Number of populated C-style slots. Slots are intentionally absent from
    /// `len()`/`iter()`, which expose only the Python-visible mapping. The
    /// typed native state ([`Self::native_state`]) is not a named slot and is
    /// not counted.
    #[inline]
    pub fn slot_len(&self) -> usize {
        self.aux.as_ref().map_or(0, |aux| aux.native_slots.len())
    }

    /// Snapshot all populated C-style native slots (physically separate from
    /// Python-visible `__dict__`). The typed native state is not included;
    /// read it with [`Self::native_state`].
    pub fn slots_snapshot(&self) -> Vec<(Rc<str>, Value)> {
        self.aux
            .as_ref()
            .map(|aux| aux.native_slots.clone())
            .unwrap_or_default()
    }

    /// Read the typed native-state payload (`Inline` or `Builtin`) of a
    /// `#[native_state(T)]` class instance (#4105, #4130).
    #[inline]
    pub fn native_state_payload(&self) -> Option<&NativeStatePayload> {
        let payload = &self.aux.as_deref()?.native_state;
        payload.is_some().then_some(payload)
    }

    /// True when this instance carries any typed native-state payload
    /// (`Inline` or `Builtin`).
    #[inline]
    pub fn has_native_state(&self) -> bool {
        self.aux
            .as_deref()
            .is_some_and(|aux| aux.native_state.is_some())
    }

    /// Read the inline untraced native-state `Rc<RefCell<dyn Any>>`, if present.
    #[inline]
    pub fn native_state_inline(&self) -> Option<&Rc<RefCell<dyn std::any::Any>>> {
        self.aux.as_deref()?.native_state.as_inline()
    }

    /// Read the thin-ops inline native-state [`InlineOpsStateRc`], if present (#4153).
    #[inline]
    pub fn native_state_inline_ops(&self) -> Option<&InlineOpsStateRc> {
        self.aux.as_deref()?.native_state.as_inline_ops()
    }

    /// Read the `BuiltinObject`-backed typed native-state `Value`, if present
    /// (`set_native_state_traced` / `set_native_state_with_ops`).
    #[inline]
    pub fn native_state(&self) -> Option<&Value> {
        self.aux.as_deref()?.native_state.as_builtin()
    }

    /// Mutable access to the `BuiltinObject`-backed typed native-state `Value`.
    #[inline]
    pub fn native_state_mut(&mut self) -> Option<&mut Value> {
        self.aux.as_deref_mut()?.native_state.as_builtin_mut()
    }

    /// Store or replace the typed native-state payload (`Inline`, `Builtin`, or
    /// `None`), returning the previous payload. Callers holding a
    /// `RefCell<PyInstance>` borrow should drop the returned payload only after
    /// releasing that borrow.
    #[inline]
    pub fn set_native_state_payload(&mut self, payload: NativeStatePayload) -> NativeStatePayload {
        if payload.is_none() {
            return self.take_native_state_payload();
        }
        let aux = self
            .aux
            .get_or_insert_with(take_spare_native_state_aux_or_default);
        std::mem::replace(&mut aux.native_state, payload)
    }

    /// Store or replace an inline untraced native-state payload, returning the
    /// previous payload.
    #[inline]
    pub fn set_native_state_inline(
        &mut self,
        rc: Rc<RefCell<dyn std::any::Any>>,
    ) -> NativeStatePayload {
        self.set_native_state_payload(NativeStatePayload::Inline(rc))
    }

    /// Store or replace a thin-ops inline native-state payload, returning the
    /// previous payload (#4153).
    #[inline]
    pub fn set_native_state_inline_ops(&mut self, rc: InlineOpsStateRc) -> NativeStatePayload {
        self.set_native_state_payload(NativeStatePayload::InlineOps(rc))
    }

    /// Store or replace a `BuiltinObject`-backed native-state payload,
    /// returning any previous `Builtin` value.
    #[inline]
    pub fn set_native_state(&mut self, value: Value) -> Option<Value> {
        self.set_native_state_payload(NativeStatePayload::Builtin(value))
            .into_builtin()
    }

    /// Remove the typed native-state payload (`Inline` or `Builtin`), if present.
    #[inline]
    pub fn take_native_state_payload(&mut self) -> NativeStatePayload {
        let Some(aux) = self.aux.as_mut() else {
            return NativeStatePayload::None;
        };
        let removed = aux.native_state.take();
        if removed.is_some() {
            self.drop_empty_aux();
        }
        removed
    }

    /// Remove the `BuiltinObject`-backed typed native-state payload, if present.
    #[inline]
    pub fn take_native_state(&mut self) -> Option<Value> {
        self.take_native_state_payload().into_builtin()
    }

    /// Read the opaque built-in subclass backing value (physically separate
    /// from Python-visible `__dict__` / `vars()` / `dir()`, issue #2968).
    #[inline]
    pub fn builtin_data(&self) -> Option<&Value> {
        let value = &self.aux.as_ref()?.builtin_data;
        (!value.is_unset()).then_some(value)
    }

    /// Store or replace the opaque built-in subclass backing value without
    /// touching the Python-visible attribute mapping (#2968).
    #[inline]
    pub fn set_builtin_data(&mut self, value: Value) -> Option<Value> {
        debug_assert!(!value.is_unset());
        let slot = &mut self
            .aux
            .get_or_insert_with(take_spare_native_state_aux_or_default)
            .builtin_data;
        let prev = std::mem::replace(slot, value);
        (!prev.is_unset()).then_some(prev)
    }

    /// Remove the opaque built-in subclass backing value, if present.
    #[inline]
    pub fn remove_builtin_data(&mut self) -> Option<Value> {
        let slot = &mut self.aux.as_mut()?.builtin_data;
        if slot.is_unset() {
            return None;
        }
        let removed = std::mem::replace(slot, Value::unset());
        self.drop_empty_aux();
        Some(removed)
    }

    /// Read one Python member-descriptor cell by its physical identity.
    #[inline(always)]
    pub fn get_member_slot(&self, id: MemberSlotId) -> Option<&Value> {
        self.aux
            .as_ref()?
            .member_slots
            .iter()
            .find(|(slot_id, _)| *slot_id == id)
            .map(|(_, value)| value)
    }

    /// Populate or replace one Python member-descriptor cell.
    pub fn insert_member_slot(&mut self, id: MemberSlotId, value: Value) -> Option<Value> {
        let aux = self
            .aux
            .get_or_insert_with(take_spare_native_state_aux_or_default);
        if let Some((_, old)) = aux
            .member_slots
            .iter_mut()
            .find(|(slot_id, _)| *slot_id == id)
        {
            return Some(std::mem::replace(old, value));
        }
        aux.member_slots.push((id, value));
        None
    }

    /// Remove one Python member-descriptor cell.
    pub fn shift_remove_member_slot(&mut self, id: MemberSlotId) -> Option<Value> {
        let aux = self.aux.as_mut()?;
        let pos = aux
            .member_slots
            .iter()
            .position(|(slot_id, _)| *slot_id == id)?;
        let removed = aux.member_slots.remove(pos).1;
        self.drop_empty_aux();
        Some(removed)
    }

    /// Remap locally-declared member cells during compatible `__class__`
    /// reassignment. Inherited descriptor identities are intentionally absent
    /// from `remaps` and remain unchanged.
    pub fn remap_member_slots(&mut self, remaps: &[(MemberSlotId, MemberSlotId)]) {
        let Some(aux) = self.aux.as_mut() else {
            return;
        };
        for (slot_id, _) in &mut aux.member_slots {
            if let Some((_, new_id)) = remaps.iter().find(|(old_id, _)| old_id == slot_id) {
                *slot_id = *new_id;
            }
        }
    }

    /// Number of populated Python member-descriptor cells.
    #[inline]
    pub fn member_slot_len(&self) -> usize {
        self.aux.as_ref().map_or(0, |aux| aux.member_slots.len())
    }

    /// The live backing `dict` Value, when `__dict__` was replaced (#1981).
    #[inline]
    pub fn dict_ref(&self) -> Option<&Value> {
        (!self.dict_ref.is_unset()).then_some(&self.dict_ref)
    }

    #[inline]
    pub fn len(&self) -> usize {
        if let Some(d) = self.dict_ref() {
            return d.dict_len().unwrap_or(0);
        }
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        if let Some(d) = self.dict_ref() {
            return d.dict_len().unwrap_or(0) == 0;
        }
        self.entries.is_empty()
    }

    /// Find the slot of `name`, consulting the hash index when one has been
    /// built (wide instance) and falling back to linear scan otherwise.
    #[inline]
    fn position(&self, name: &str) -> Option<usize> {
        if let Some(index) = self.aux.as_ref().and_then(|aux| aux.index.as_ref()) {
            index.get(name).copied()
        } else {
            self.entries.iter().position(|(k, _)| k.as_ref() == name)
        }
    }

    /// Build the side hash index from the current `entries`.  Called once an
    /// instance crosses [`INDEX_THRESHOLD`], and to refresh it after a
    /// shift-remove renumbers slots.
    fn build_index(&mut self) {
        let mut index = HashMap::with_capacity_and_hasher(self.entries.len(), FxBuildHasher);
        for (i, (k, _)) in self.entries.iter().enumerate() {
            index.insert(Rc::clone(k), i);
        }
        self.aux
            .get_or_insert_with(take_spare_native_state_aux_or_default)
            .index = Some(Box::new(index));
    }

    /// Whether `__del__` already ran (or is queued) for this instance (PEP 442).
    #[inline]
    pub fn is_finalized(&self) -> bool {
        (self.dict_gc_flags.get() & INSTANCE_FINALIZED_BIT) != 0
    }

    /// Record that `__del__` must not run (again) for this instance.
    #[inline]
    pub fn mark_finalized(&mut self) {
        *self.dict_gc_flags.get_mut() |= INSTANCE_FINALIZED_BIT;
    }

    /// Release the uncommon allocation after its final index/slot is removed.
    #[inline]
    fn drop_empty_aux(&mut self) {
        if self.aux.as_ref().is_some_and(|aux| {
            aux.index.is_none()
                && aux.native_slots.is_empty()
                && aux.native_state.is_none()
                && aux.member_slots.is_empty()
                && aux.builtin_data.is_unset()
        }) {
            self.aux = None;
        }
    }

    /// Look up a value by attribute name, returning a borrow.  Linear scan for
    /// small instances; O(1) hash lookup once the side index has been built
    /// (#2162). This intentionally does not follow `dict_ref`: borrowing into
    /// the external dict's `RefCell` cannot outlive a temporary `Ref`, and the
    /// preserved entries remain the backing of any proxy created before
    /// replacement. Dict-backed attribute callers use [`get_cloned`].
    #[inline]
    pub fn get(&self, name: &str) -> Option<&Value> {
        if let Some(index) = self.aux.as_ref().and_then(|aux| aux.index.as_ref()) {
            return index.get(name).map(|&i| &self.entries[i].1);
        }
        self.entries
            .iter()
            .find(|(k, _)| k.as_ref() == name)
            .map(|(_, v)| v)
    }

    /// Read from the preserved inline mapping without following a replacement
    /// `dict_ref`.
    ///
    /// [`Self::get`] has always had this raw-storage behaviour because it
    /// returns a borrow, but this explicit name documents the backing-identity
    /// boundary at pre-replacement `instance_dict` call sites.
    #[inline]
    pub fn inline_get(&self, name: &str) -> Option<&Value> {
        self.get(name)
    }

    /// Look up a value by attribute name, returning an owned clone.  Routes
    /// through the live `__dict__` when the instance is dict-backed (#1981);
    /// otherwise equivalent to `self.get(name).cloned()`.  Slow attribute-read
    /// paths use this so dict-backed instances resolve attributes correctly.
    #[inline]
    pub fn get_cloned(&self, name: &str) -> Option<Value> {
        if let Some(d) = self.dict_ref() {
            return d.dict_with(|m| m.get(&StrKey(name)).cloned()).flatten();
        }
        self.get(name).cloned()
    }

    /// Read a C-style slot as an owned value.
    ///
    /// Kept as the migration-safe name used by exception machinery. It never
    /// consults `dict_ref` or visible `entries`, so a same-named dict key cannot
    /// shadow the internal slot.
    #[inline]
    pub fn get_cloned_or_slot(&self, name: &str) -> Option<Value> {
        self.get_slot(name).cloned()
    }

    /// Mutable lookup by attribute name.  Lets a caller test-and-replace an
    /// existing visible value with a single key scan. Returns `None` for
    /// dict-backed instances because the external dict's `RefCell` borrow
    /// cannot be returned through this API.
    #[inline]
    pub fn get_mut(&mut self, name: &str) -> Option<&mut Value> {
        if self.is_dict_backed() {
            return None;
        }
        let pos = self.position(name)?;
        Some(&mut self.entries[pos].1)
    }

    #[inline]
    pub fn contains_key(&self, name: &str) -> bool {
        if let Some(d) = self.dict_ref() {
            return d
                .dict_with(|m| m.contains_key(&StrKey(name)))
                .unwrap_or(false);
        }
        self.inline_contains_key(name)
    }

    /// Test the preserved inline mapping without following a replacement
    /// `dict_ref`.
    ///
    /// This is the backing-identity boundary used by an `instance_dict` proxy
    /// obtained before `obj.__dict__` was replaced.
    #[inline]
    pub fn inline_contains_key(&self, name: &str) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        if let Some(index) = self.aux.as_ref().and_then(|aux| aux.index.as_ref()) {
            return index.contains_key(name);
        }
        self.entries.iter().any(|(k, _)| k.as_ref() == name)
    }

    /// Insert or overwrite `name`'s value, returning the previous value when
    /// the key already existed.  New keys are appended (insertion order
    /// preserved) and interned so the name bytes are shared across instances.
    /// Dict-backed instances (#1981) write straight into the live `__dict__`.
    pub fn insert(&mut self, name: impl AsRef<str>, value: Value) -> Option<Value> {
        let name = name.as_ref();
        if let Some(d) = self.dict_ref() {
            return d.dict_insert(PyKey::str_from(name), value).ok().flatten();
        }
        self.insert_inline(name, value)
    }

    /// Insert into the preserved inline mapping without following a replacement
    /// `dict_ref`.
    ///
    /// Slot descriptors and pre-replacement `instance_dict` proxies are the
    /// intentional callers. New instance attribute writes should use
    /// [`Self::insert`] so they target the live external dict when present.
    pub fn insert_inline(&mut self, name: impl AsRef<str>, value: Value) -> Option<Value> {
        let name = name.as_ref();
        self.note_inline_gc_value(&value);
        if let Some(pos) = self.position(name) {
            return Some(std::mem::replace(&mut self.entries[pos].1, value));
        }
        self.append_new_inline(name, value);
        None
    }

    /// Append a key known to be absent from `entries` (interning its name and
    /// keeping the wide-instance index in sync).
    fn append_new_inline(&mut self, name: &str, value: Value) {
        self.append_new_inline_keyed(intern_attr_key(name), value);
    }

    /// Append a key known to be absent from `entries`, using a caller-supplied
    /// interned `Rc<str>` key and keeping the wide-instance index in sync.
    fn append_new_inline_keyed(&mut self, key: Rc<str>, value: Value) {
        self.note_inline_gc_value(&value);
        let slot = self.entries.len();
        if slot == 0 && self.entries.capacity() == 0 {
            self.alloc_first_inline_entries(4);
        }
        if let Some(index) = self.aux.as_mut().and_then(|aux| aux.index.as_mut()) {
            index.insert(Rc::clone(&key), slot);
        }
        self.entries.push((key, value));
        // Crossing the threshold turns linear scan from the win into the cliff;
        // build the index now so subsequent cold lookups are O(1).
        if self.aux.as_ref().is_none_or(|aux| aux.index.is_none())
            && self.entries.len() > INDEX_THRESHOLD
        {
            self.build_index();
        }
    }

    /// Inline fast path for the first attribute store on an empty inline
    /// `InstanceAttrs`: reserves `max(4, reserve_cap)` once (reusing a parked
    /// `SPARE_INLINE_ENTRIES` buffer when available) and appends the
    /// pre-interned key with zero lookup or TLS interning (#3924, #4021, #4130).
    ///
    /// Callers must ensure `!self.is_dict_backed()` and `self.inline_len() == 0`.
    #[inline(always)]
    pub fn append_first_inline_keyed(&mut self, key: &Rc<str>, value: Value, reserve_cap: usize) {
        debug_assert!(!self.is_dict_backed());
        debug_assert!(self.entries.is_empty());
        debug_assert!(self.aux.as_ref().is_none_or(|aux| aux.index.is_none()));
        self.note_inline_gc_value(&value);
        let cap = reserve_cap.max(4);
        if self.entries.capacity() < cap {
            self.alloc_first_inline_entries(cap);
        }
        self.entries.push((Rc::clone(key), value));
    }

    #[inline(never)]
    fn alloc_first_inline_entries(&mut self, cap: usize) {
        if self.entries.capacity() == 0
            && cap <= SPARE_INLINE_ENTRIES_MAX_CAP
            && let Some(mut recycled) = take_spare_inline_entries()
        {
            if recycled.capacity() < cap {
                recycled.reserve(cap);
            }
            self.entries = recycled;
            return;
        }
        self.entries.reserve(cap);
    }

    /// Inline fast path for appending a pre-interned key at the predicted
    /// trailing index `hint == self.entries.len()` on a compact instance
    /// (`len < INDEX_THRESHOLD`, #3924).
    ///
    /// Because `key` is guaranteed to be the canonical thread-interned
    /// allocation, checking `Rc::ptr_eq` across `entries[..len]` is exact and
    /// avoids dereferencing key string bytes. If `key` already exists at an
    /// earlier index (e.g. a different insertion order on another instance), it
    /// overwrites in place and refreshes `hint`.
    #[inline(always)]
    fn append_at_hint_interned(
        &mut self,
        key: &Rc<str>,
        value: Value,
        hint: &std::cell::Cell<u16>,
    ) -> Option<Value> {
        debug_assert!(!self.is_dict_backed());
        debug_assert!(self.entries.len() < INDEX_THRESHOLD);
        debug_assert!(self.aux.as_ref().is_none_or(|aux| aux.index.is_none()));
        self.note_inline_gc_value(&value);
        for (pos, (k, slot)) in self.entries.iter_mut().enumerate() {
            if Rc::ptr_eq(k, key) {
                hint.set(pos as u16);
                return Some(std::mem::replace(slot, value));
            }
        }
        self.entries.push((Rc::clone(key), value));
        None
    }

    /// Hinted variant of [`Self::get`] for inline-cache hits (#3565).
    ///
    /// `hint` is the entry index where the owning cache site last found
    /// `name`. Instances of one class usually share their attribute layout, so
    /// the probe `entries[hint]` normally hits with one key compare instead of
    /// a scan. The hint is only a guess: it is verified against the key at that
    /// index (stale after `del`, a different insertion order, another instance
    /// of a subclass, ...), and a miss falls back to the regular lookup and
    /// re-records the position. Semantics are identical to [`Self::get`],
    /// except that a dict-backed instance (`obj.__dict__ = d`) always reports
    /// `None`: the preserved entries are stale there and the caller's slow path
    /// reads the live dict.
    #[inline]
    pub fn get_hinted(&self, name: &str, hint: &std::cell::Cell<u16>) -> Option<&Value> {
        if self.is_dict_backed() {
            return None;
        }
        if let Some((k, v)) = self.entries.get(usize::from(hint.get()))
            && k.as_ref() == name
        {
            return Some(v);
        }
        self.get_hinted_slow(name, hint)
    }

    #[inline(never)]
    fn get_hinted_slow(&self, name: &str, hint: &std::cell::Cell<u16>) -> Option<&Value> {
        let pos = self.position(name)?;
        hint.set(u16::try_from(pos).unwrap_or(u16::MAX));
        Some(&self.entries[pos].1)
    }

    /// Hinted variant of [`Self::get`] for monomorphic `InstanceAttr` cache
    /// hits (#4377) carrying the site's pre-interned `Rc<str>` key.
    ///
    /// Matches `entries[hint]` via single-pointer `Rc::ptr_eq(k, key)` when
    /// `key_interned` is true (with string-equality fallback when not interned
    /// or on hint mismatch), and returns `None` when `self.is_dict_backed()`.
    #[inline]
    pub fn get_hinted_keyed(
        &self,
        key: &Rc<str>,
        key_interned: bool,
        hint: &std::cell::Cell<u16>,
    ) -> Option<&Value> {
        if !self.is_dict_backed()
            && let Some((k, v)) = self.entries.get(usize::from(hint.get()))
            && (Rc::ptr_eq(k, key) || (!key_interned && k.as_ref() == key.as_ref()))
        {
            return Some(v);
        }
        self.get_hinted_keyed_slow(key, key_interned, hint)
    }

    #[inline(never)]
    fn get_hinted_keyed_slow(
        &self,
        key: &Rc<str>,
        key_interned: bool,
        hint: &std::cell::Cell<u16>,
    ) -> Option<&Value> {
        if self.is_dict_backed() {
            return None;
        }
        let pos = if let Some(index) = self.aux.as_ref().and_then(|aux| aux.index.as_ref()) {
            index.get(key.as_ref()).copied()?
        } else if key_interned {
            self.entries
                .iter()
                .position(|(k, _)| Rc::ptr_eq(k, key))
                .or_else(|| {
                    self.entries
                        .iter()
                        .position(|(k, _)| k.as_ref() == key.as_ref())
                })?
        } else {
            self.entries
                .iter()
                .position(|(k, _)| Rc::ptr_eq(k, key) || k.as_ref() == key.as_ref())?
        };
        hint.set(u16::try_from(pos).unwrap_or(u16::MAX));
        Some(&self.entries[pos].1)
    }

    /// Hinted variant of [`Self::insert`] for `SetInstanceAttr` cache hits
    /// (#3565); same contract and return value as `insert`, including routing
    /// through a replacement `__dict__` when one is installed.
    #[inline]
    pub fn insert_hinted(
        &mut self,
        name: &str,
        value: Value,
        hint: &std::cell::Cell<u16>,
    ) -> Option<Value> {
        if !self.is_dict_backed()
            && let Some((k, slot)) = self.entries.get_mut(usize::from(hint.get()))
            && k.as_ref() == name
        {
            let flags = self.dict_gc_flags.get();
            if (flags & INSTANCE_DICT_BITS) == INSTANCE_DICT_EXPOSED_BIT
                && value_gc_may_be_tracked(&value)
            {
                self.dict_gc_flags.set(flags | INSTANCE_DICT_TRACKED_BIT);
            }
            return Some(std::mem::replace(slot, value));
        }
        self.insert_hinted_slow(name, value, hint)
    }

    #[inline(never)]
    fn insert_hinted_slow(
        &mut self,
        name: &str,
        value: Value,
        hint: &std::cell::Cell<u16>,
    ) -> Option<Value> {
        if self.is_dict_backed() {
            return self.insert(name, value);
        }
        self.note_inline_gc_value(&value);
        if let Some(pos) = self.position(name) {
            hint.set(u16::try_from(pos).unwrap_or(u16::MAX));
            return Some(std::mem::replace(&mut self.entries[pos].1, value));
        }
        hint.set(u16::try_from(self.entries.len()).unwrap_or(u16::MAX));
        self.append_new_inline(name, value);
        None
    }

    /// Hinted variant of [`Self::insert`] for monomorphic `SetInstanceAttr`
    /// cache hits (#3924) carrying the site's pre-interned `Rc<str>` key and
    /// initial capacity reservation hint.
    ///
    /// Fast paths (when not dict-backed):
    /// 1. **Overwrite at `hint`**: `entries[hint]` matches `key` -> in-place
    ///    replace.
    /// 2. **First store on empty inline storage**: `entries.is_empty()` ->
    ///    reserves `max(4, reserve_hint)` once and pushes `(Rc::clone(key),
    ///    value)` with zero scan and no TLS `intern_attr_key` lookup.
    /// 3. **Fresh-instance append at `hint`**: `entries.len() == hint` and
    ///    `hint < INDEX_THRESHOLD` and `key_interned` -> pointer-only scan for
    ///    duplicate prevention followed by an inline push with no TLS lookup.
    ///
    /// Dict-backed instances (`obj.__dict__ = d`), alternating-order misses,
    /// non-interned keys, and wide instances (`len >= INDEX_THRESHOLD`) fall
    /// through to [`Self::insert_hinted_keyed_slow`].
    #[inline]
    pub fn insert_hinted_keyed(
        &mut self,
        key: &Rc<str>,
        key_interned: bool,
        value: Value,
        hint: &std::cell::Cell<u16>,
        reserve_hint: &std::cell::Cell<u16>,
    ) -> Option<Value> {
        if !self.is_dict_backed() {
            let hint_idx = usize::from(hint.get());
            let len = self.entries.len();
            if hint_idx < len {
                let (k, slot) = &mut self.entries[hint_idx];
                if Rc::ptr_eq(k, key) || (!key_interned && k.as_ref() == key.as_ref()) {
                    let flags = self.dict_gc_flags.get();
                    if (flags & INSTANCE_DICT_BITS) == INSTANCE_DICT_EXPOSED_BIT
                        && value_gc_may_be_tracked(&value)
                    {
                        self.dict_gc_flags.set(flags | INSTANCE_DICT_TRACKED_BIT);
                    }
                    return Some(std::mem::replace(slot, value));
                }
            } else if len == 0 {
                if hint_idx != 0 {
                    hint.set(0);
                }
                self.append_first_inline_keyed(key, value, usize::from(reserve_hint.get()));
                return None;
            } else if hint_idx == len && len < INDEX_THRESHOLD && key_interned {
                return self.append_at_hint_interned(key, value, hint);
            }
        }
        self.insert_hinted_keyed_slow(key, key_interned, value, hint, reserve_hint)
    }

    #[inline(never)]
    fn insert_hinted_keyed_slow(
        &mut self,
        key: &Rc<str>,
        key_interned: bool,
        value: Value,
        hint: &std::cell::Cell<u16>,
        reserve_hint: &std::cell::Cell<u16>,
    ) -> Option<Value> {
        if self.is_dict_backed() {
            return self.insert(key.as_ref(), value);
        }
        self.note_inline_gc_value(&value);
        let existing_pos = if let Some(index) = self.aux.as_ref().and_then(|aux| aux.index.as_ref())
        {
            index.get(key.as_ref()).copied()
        } else if key_interned {
            self.entries.iter().position(|(k, _)| Rc::ptr_eq(k, key))
        } else {
            self.entries
                .iter()
                .position(|(k, _)| Rc::ptr_eq(k, key) || k.as_ref() == key.as_ref())
        };
        if let Some(pos) = existing_pos {
            hint.set(u16::try_from(pos).unwrap_or(u16::MAX));
            let observed = self.entries.len().clamp(4, 64) as u16;
            if observed > reserve_hint.get() {
                reserve_hint.set(observed);
            }
            return Some(std::mem::replace(&mut self.entries[pos].1, value));
        }
        let slot = self.entries.len();
        hint.set(u16::try_from(slot).unwrap_or(u16::MAX));
        self.append_new_inline_keyed(Rc::clone(key), value);
        let observed = self.entries.len().clamp(4, 64) as u16;
        if observed > reserve_hint.get() {
            reserve_hint.set(observed);
        }
        None
    }

    /// Like [`Self::insert_hinted_keyed`] for `Insn::SetAttr`'s `SetInstanceAttr`
    /// fast path (#4377), skipping displaced-value return/drop when overwriting
    /// an immediate scalar (`!Value::bits_need_drop`).
    ///
    /// Returns [`Value::unset()`] (wrapped in [`std::mem::ManuallyDrop`]) when
    /// no destructor needs to run, or the displaced heap [`Value`] so the
    /// caller drops it after releasing `PyInstance` and `attr_cache` borrows.
    #[inline]
    pub fn set_attr_hinted_keyed(
        &mut self,
        key: &Rc<str>,
        key_interned: bool,
        value: Value,
        hint: &std::cell::Cell<u16>,
        reserve_hint: &std::cell::Cell<u16>,
    ) -> std::mem::ManuallyDrop<Value> {
        if !self.is_dict_backed() {
            let hint_idx = usize::from(hint.get());
            let len = self.entries.len();
            if hint_idx < len {
                let (k, slot) = &mut self.entries[hint_idx];
                if Rc::ptr_eq(k, key) || (!key_interned && k.as_ref() == key.as_ref()) {
                    let flags = self.dict_gc_flags.get();
                    if (flags & INSTANCE_DICT_BITS) == INSTANCE_DICT_EXPOSED_BIT
                        && value_gc_may_be_tracked(&value)
                    {
                        self.dict_gc_flags.set(flags | INSTANCE_DICT_TRACKED_BIT);
                    }
                    let old_bits = slot.0;
                    let new_bits = value.0;
                    std::mem::forget(value);
                    slot.0 = new_bits;
                    if Value::bits_need_drop(old_bits) {
                        return std::mem::ManuallyDrop::new(Value::from_bits(old_bits));
                    }
                    return std::mem::ManuallyDrop::new(Value::unset());
                }
            } else if len == 0 {
                if hint_idx != 0 {
                    hint.set(0);
                }
                self.append_first_inline_keyed(key, value, usize::from(reserve_hint.get()));
                return std::mem::ManuallyDrop::new(Value::unset());
            } else if hint_idx == len && len < INDEX_THRESHOLD && key_interned {
                return Value::take_displaced_if_needs_drop(
                    self.append_at_hint_interned(key, value, hint),
                );
            }
        }
        Value::take_displaced_if_needs_drop(self.insert_hinted_keyed_slow(
            key,
            key_interned,
            value,
            hint,
            reserve_hint,
        ))
    }

    /// Remove `name`, shifting later entries down to preserve insertion order
    /// (matching `IndexMap::shift_remove`).  Returns the removed value.
    /// Dict-backed instances (#1981) remove from the live `__dict__`.
    pub fn shift_remove(&mut self, name: &str) -> Option<Value> {
        if let Some(d) = self.dict_ref() {
            return d.dict_shift_remove(&PyKey::str_from(name)).ok().flatten();
        }
        self.shift_remove_inline(name)
    }

    /// Remove from the preserved inline mapping without following a
    /// replacement `dict_ref`.
    pub fn shift_remove_inline(&mut self, name: &str) -> Option<Value> {
        let pos = self.position(name)?;
        let removed = self.entries.remove(pos).1;
        // The shift renumbers every entry after `pos`, invalidating the index.
        // Removes are rare; rebuild while the instance is still wide, else drop
        // the index and fall back to linear scan once back at/under threshold.
        if self.aux.as_ref().is_some_and(|aux| aux.index.is_some()) {
            if self.entries.len() > INDEX_THRESHOLD {
                self.build_index();
            } else {
                if let Some(aux) = &mut self.aux {
                    aux.index = None;
                }
                self.drop_empty_aux();
            }
        }
        Some(removed)
    }

    pub fn clear(&mut self) {
        if let Some(d) = self.dict_ref() {
            let _ = d.dict_clear();
            return;
        }
        self.clear_inline();
    }

    /// Clear the preserved inline mapping without following a replacement
    /// `dict_ref`.
    pub fn clear_inline(&mut self) {
        self.entries.clear();
        if let Some(aux) = &mut self.aux {
            aux.index = None;
        }
        self.drop_empty_aux();
    }

    /// Detach all strong value edges (`entries`, `dict_ref`, `native_slots`,
    /// `native_state`, `member_slots`, `builtin_data`) for cyclic GC clearing
    /// while preserving `gc` and the PEP 442 `finalized` flag. Returned values
    /// must be dropped after releasing the `RefCell<PyInstance>` borrow.
    pub(crate) fn gc_clear_detached(&mut self) -> impl Sized + use<> {
        *self.dict_gc_flags.get_mut() &= !EXC_SLOT_SHAPE_MASK;
        let entries = std::mem::take(&mut self.entries);
        let dict_ref = std::mem::replace(&mut self.dict_ref, Value::unset());
        let (native_slots, native_state, member_slots, builtin_data) =
            if let Some(aux) = &mut self.aux {
                aux.index = None;
                (
                    std::mem::take(&mut aux.native_slots),
                    aux.native_state.take(),
                    std::mem::take(&mut aux.member_slots),
                    std::mem::replace(&mut aux.builtin_data, Value::unset()),
                )
            } else {
                (
                    Vec::new(),
                    NativeStatePayload::None,
                    smallvec::SmallVec::new(),
                    Value::unset(),
                )
            };
        self.drop_empty_aux();
        struct DetachedNativeState(NativeStatePayload);
        impl Drop for DetachedNativeState {
            fn drop(&mut self) {
                if let NativeStatePayload::InlineOps(cell) = &self.0
                    && let Some(clear) = cell.ops.gc_clear
                {
                    clear(cell);
                }
            }
        }
        (
            entries,
            dict_ref,
            native_slots,
            DetachedNativeState(native_state),
            member_slots,
            builtin_data,
        )
    }

    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (&Rc<str>, &Value)> {
        self.entries.iter().map(|(k, v)| (k, v))
    }

    #[inline]
    pub fn keys(&self) -> impl Iterator<Item = &Rc<str>> {
        self.entries.iter().map(|(k, _)| k)
    }

    /// Number of entries in the preserved inline mapping, without following a
    /// replacement `dict_ref`.
    #[inline]
    pub fn inline_len(&self) -> usize {
        self.entries.len()
    }

    /// True when the preserved inline mapping has no entries, without
    /// following a replacement `dict_ref`.
    #[inline]
    pub fn inline_is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Read an inline attribute entry by insertion-order index.
    ///
    /// This deliberately addresses only `entries`. A dict-backed instance
    /// exposes its real `dict` for new lookups, while a proxy created before
    /// replacement remains attached to these preserved entries. The accessor
    /// lets that proxy keep an independent live cursor without restarting a
    /// mapped iterator from index zero.
    #[inline]
    pub fn get_index(&self, index: usize) -> Option<(&Rc<str>, &Value)> {
        self.entries.get(index).map(|(key, value)| (key, value))
    }

    /// Return a preserved inline entry's insertion-order index without
    /// following a replacement `dict_ref`.
    ///
    /// Wide instances use the existing side index; compact instances retain
    /// their bounded linear lookup.
    #[inline]
    pub fn inline_index_of(&self, name: &str) -> Option<usize> {
        self.position(name)
    }

    /// Owned snapshot of `(name, value)` pairs for the string-keyed attributes,
    /// in insertion order. Routes through the live `__dict__` for dict-backed
    /// instances (#1981), where non-str keys are skipped (they are not
    /// attribute-accessible). Attribute-enumeration consumers use this to avoid
    /// the borrow-lifetime constraints of `iter`; a detached `instance_dict`
    /// proxy deliberately reads the inline accessors instead.
    pub fn items_snapshot(&self) -> Vec<(Rc<str>, Value)> {
        if let Some(d) = self.dict_ref() {
            return d
                .dict_with(|m| {
                    m.iter()
                        .filter_map(|(k, v)| match k {
                            PyKey::Str(s) => s.as_str().map(|s| (Rc::<str>::from(s), v.clone())),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        self.entries
            .iter()
            .map(|(k, v)| (Rc::clone(k), v.clone()))
            .collect()
    }
}

#[cfg(test)]
mod v22_u2_storage_tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::{InstanceAttrs, PyDict, Value, intern_attr_key};

    #[test]
    fn get_hinted_keyed_handles_interned_non_interned_wide_and_dict_backed() {
        let kx = intern_attr_key("x");
        let ky = intern_attr_key("y");
        let hint_x = Cell::new(0);
        let hint_y = Cell::new(0);

        // Interned ptr-eq hit and hint-mismatch refresh.
        let mut a = InstanceAttrs::new();
        a.append_first_inline_keyed(&kx, Value::int(11), 4);
        a.insert_inline("y", Value::int(22));
        assert_eq!(
            a.get_hinted_keyed(&kx, true, &hint_x)
                .and_then(Value::as_int),
            Some(11)
        );
        assert_eq!(hint_x.get(), 0);
        assert_eq!(
            a.get_hinted_keyed(&ky, true, &hint_y)
                .and_then(Value::as_int),
            Some(22)
        );
        assert_eq!(hint_y.get(), 1);

        // Reversed insertion order refreshes the hint via ptr-eq scan.
        let mut b = InstanceAttrs::new();
        b.append_first_inline_keyed(&ky, Value::int(200), 4);
        b.insert_inline("x", Value::int(100));
        assert_eq!(
            b.get_hinted_keyed(&kx, true, &hint_x)
                .and_then(Value::as_int),
            Some(100)
        );
        assert_eq!(hint_x.get(), 1);

        // Non-interned keys (`key_interned == false`) match by string equality on hit and miss.
        let non_int_a: Rc<str> = Rc::from("attr_non_interned_aaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let non_int_b: Rc<str> = Rc::from("attr_non_interned_aaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert!(!Rc::ptr_eq(&non_int_a, &non_int_b));
        let mut ni = InstanceAttrs::new();
        ni.insert_inline("pad", Value::int(0));
        ni.insert_inline(non_int_a.as_ref(), Value::int(77));
        let ni_hint = Cell::new(0);
        assert_eq!(
            ni.get_hinted_keyed(&non_int_b, false, &ni_hint)
                .and_then(Value::as_int),
            Some(77)
        );
        assert_eq!(ni_hint.get(), 1);
        assert_eq!(
            ni.get_hinted_keyed(&non_int_b, false, &ni_hint)
                .and_then(Value::as_int),
            Some(77)
        );

        // Synthetic non-interned key in storage queried with interned key hits `.or_else`.
        let synth_x: Rc<str> = Rc::from("x");
        assert!(!Rc::ptr_eq(&synth_x, &kx));
        let mut syn = InstanceAttrs::new();
        syn.append_first_inline_keyed(&synth_x, Value::int(55), 4);
        let syn_hint = Cell::new(0);
        assert_eq!(
            syn.get_hinted_keyed(&kx, true, &syn_hint)
                .and_then(Value::as_int),
            Some(55)
        );
        assert_eq!(syn_hint.get(), 0);

        // Wide (> 16 attrs) instance exercises `aux.index` lookup and hint update.
        let mut wide = InstanceAttrs::new();
        for i in 0..24 {
            wide.insert_inline(format!("w{i}"), Value::int(i));
        }
        let kw20 = intern_attr_key("w20");
        let wide_hint = Cell::new(0);
        assert_eq!(
            wide.get_hinted_keyed(&kw20, true, &wide_hint)
                .and_then(Value::as_int),
            Some(20)
        );
        assert_eq!(wide_hint.get(), 20);

        // Dict-backed instance (`obj.__dict__ = d`) always reports None even when inline has a hit.
        let mut backed = InstanceAttrs::new();
        backed.append_first_inline_keyed(&kx, Value::int(9), 4);
        let backed_hint = Cell::new(0);
        assert_eq!(
            backed
                .get_hinted_keyed(&kx, true, &backed_hint)
                .and_then(Value::as_int),
            Some(9)
        );
        backed.set_dict_ref(Value::dict(PyDict::default()));
        assert!(backed.get_hinted_keyed(&kx, true, &backed_hint).is_none());
    }

    #[test]
    fn set_attr_hinted_keyed_and_fast_replace_preserve_refcounts_and_gc_tracking() {
        let kx = intern_attr_key("x");
        let hint = Cell::new(0);
        let reserve = Cell::new(4);

        let mut attrs = InstanceAttrs::new();
        let d1 = attrs.set_attr_hinted_keyed(&kx, true, Value::int(1), &hint, &reserve);
        assert!(d1.is_unset());
        let d2 = attrs.set_attr_hinted_keyed(&kx, true, Value::int(2), &hint, &reserve);
        assert!(d2.is_unset());

        let lst = Value::list(vec![Value::int(9)]);
        assert_eq!(lst.refcount(), 1);
        let d3 = attrs.set_attr_hinted_keyed(&kx, true, lst.clone(), &hint, &reserve);
        assert!(d3.is_unset());
        assert_eq!(lst.refcount(), 2);

        // Overwriting a heap object returns the displaced value for deferred drop.
        let d4 = attrs.set_attr_hinted_keyed(&kx, true, Value::int(3), &hint, &reserve);
        assert!(!d4.is_unset());
        assert_eq!(lst.refcount(), 2);
        drop(std::mem::ManuallyDrop::into_inner(d4));
        assert_eq!(lst.refcount(), 1);

        // Exposed __dict__ stays untracked for immediates, then flips tracked on heap container.
        attrs.mark_dict_exposed();
        assert!(!attrs.is_dict_tracked());
        let d5 = attrs.set_attr_hinted_keyed(&kx, true, Value::int(4), &hint, &reserve);
        assert!(d5.is_unset());
        assert!(!attrs.is_dict_tracked());
        let d6 = attrs.set_attr_hinted_keyed(&kx, true, lst.clone(), &hint, &reserve);
        assert!(d6.is_unset());
        assert!(attrs.is_dict_tracked());
        assert_eq!(lst.refcount(), 2);
        drop(attrs);
        assert_eq!(lst.refcount(), 1);

        // `Value::assign_fast` and `Value::take_displaced_if_needs_drop`.
        let mut slot = Value::int(10);
        slot.assign_fast(Value::int(20));
        assert_eq!(slot.as_int(), Some(20));
        slot.assign_fast(lst.clone());
        assert_eq!(lst.refcount(), 2);
        slot.assign_fast(Value::bool_(true));
        assert!(slot.is_bool() && slot.as_bool());
        assert_eq!(lst.refcount(), 1);

        assert!(Value::take_displaced_if_needs_drop(None).is_unset());
        assert!(Value::take_displaced_if_needs_drop(Some(Value::int(5))).is_unset());
        let kept = Value::take_displaced_if_needs_drop(Some(lst.clone()));
        assert!(!kept.is_unset());
        assert_eq!(lst.refcount(), 2);
        drop(std::mem::ManuallyDrop::into_inner(kept));
        assert_eq!(lst.refcount(), 1);

        // Dict-backed instance (`obj.__dict__ = d`) routes writes to live dict.
        let mut backed_set = InstanceAttrs::new();
        backed_set.append_first_inline_keyed(&kx, Value::int(1), 4);
        let live_dict = Value::dict(PyDict::default());
        backed_set.set_dict_ref(live_dict);
        let ds = backed_set.set_attr_hinted_keyed(&kx, true, Value::int(99), &hint, &reserve);
        assert!(ds.is_unset());
        assert_eq!(backed_set.inline_get("x").and_then(Value::as_int), Some(1));
        assert_eq!(
            backed_set.get_cloned("x").as_ref().and_then(Value::as_int),
            Some(99)
        );
    }
}

impl Value {
    /// Overwrite `self` with `new_val`, skipping `Drop::drop` inline when the
    /// previous slot held an immediate or inline string (`!bits_need_drop`) and
    /// routing heap-owned values to `drop_bits_cold` (#4377).
    #[inline(always)]
    pub fn assign_fast(&mut self, new_val: Value) {
        let old = self.0;
        let new_bits = new_val.0;
        std::mem::forget(new_val);
        self.0 = new_bits;
        if Self::bits_need_drop(old) {
            drop_bits_cold(old);
        }
    }

    /// Convert an `Option<Value>` displaced from attribute/slot storage into a
    /// [`std::mem::ManuallyDrop<Value>`] carrying [`Value::unset()`] when no
    /// destructor work is needed (`None` or `!bits_need_drop`), keeping hot
    /// write paths free of `Option<Value>` drop glue (#4377).
    #[inline(always)]
    pub fn take_displaced_if_needs_drop(displaced: Option<Value>) -> std::mem::ManuallyDrop<Value> {
        if let Some(old) = displaced {
            let old_bits = old.0;
            std::mem::forget(old);
            if Self::bits_need_drop(old_bits) {
                return std::mem::ManuallyDrop::new(Value::from_bits(old_bits));
            }
        }
        std::mem::ManuallyDrop::new(Value::unset())
    }
}
