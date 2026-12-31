//! Thread-local fixed-size slab pools for NaN-boxed `Value` payloads.
//!
//! # Ownership & Thread Confinement
//!
//! [`Value`](crate::Value) is deliberately `!Send + !Sync`: its bit payloads
//! point into non-atomic `Rc`/`RefCell`/`Cell` allocations and the thread-local
//! free lists owned by this module. Keeping the free lists in `thread_local!`
//! storage matches `Value`'s thread-confined ownership model and keeps hot
//! slab allocation/deallocation completely free of atomics and locks.
//!
//! # Layout & Alignment Invariants
//!
//! Every pooled block stores an intrusive `*mut u8` next-pointer in its first
//! machine word while parked on a free list. Both pooled layouts (`POOL_B` for
//! 32-byte string-slice headers and `POOL_OPAQUE` for `OpaqueSlot` slabs) must
//! therefore satisfy `size >= size_of::<*mut u8>()` and
//! `align >= align_of::<*mut u8>()` (and `align >= 8` so returned addresses
//! preserve the NaN-box low-bit invariants).
//!
//! # TLS Drop-Order Safety
//!
//! Rust destroys `thread_local!` keys in reverse initialization order at thread
//! exit. When `POOL_B` or `POOL_OPAQUE` drops, [`drain_free_list`] clears the
//! free-list head/length *before* releasing blocks so no later destructor can
//! observe freed pointers. Conversely, if an older TLS key retains a `Value`
//! that drops *after* these pool keys are already destroyed, [`pool_b_alloc`],
//! [`pool_b_dealloc`], [`pool_opaque_alloc`], and [`pool_opaque_dealloc`] use
//! [`std::thread::LocalKey::try_with`] and fall back to direct global
//! allocation/deallocation instead of panicking on a destroyed `LocalKey`.
//!
//! # Multi-Interpreter / Multi-Threaded Impact
//!
//! - **Same thread, multiple interpreters**: Interpreters running on the same
//!   OS thread transparently share these bounded free lists. Because pooled
//!   blocks are uninitialized raw memory recycled purely as an allocator
//!   optimization, sharing carries no Python-observable state across
//!   interpreters.
//! - **Multiple threads**: Each OS thread owns an independent bounded pool
//!   (`POOL_B_CAP` / `POOL_OPAQUE_CAP` blocks max) that drains cleanly on
//!   thread exit with zero cross-thread contention.

use std::alloc::{Layout, alloc, dealloc};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::environment::{EnvRef, Environment};
use crate::gc_registry::gc_untrack;
use crate::object_model::{
    FnColdMeta, InstancePoolLane, ListInner, Opaque, ParamBind, PyClass, PyDict, PyInstance, PySet,
    STR_SLICE_LAYOUT_SIZE, SetInner, UserFunction, UserFunctionAnnotations, UserFunctionKind,
    UserFunctionParam, UserFunctionParams, Value, opaque_layout,
};

pub(crate) type FreeListState = (*mut u8, usize);

/// Bounded capacity (in 32-byte blocks) of the per-thread string-slice pool.
pub(crate) const POOL_B_CAP: usize = 64;

/// Bounded number of empty dict bodies parked per thread (#3589).
pub(crate) const POOL_DICT_CAP: usize = 32;

/// Bounded number of empty `Rc<ListInner>` shells parked per thread (#4146).
pub(crate) const POOL_LIST_CAP: usize = 16;

/// Maximum `Vec<Value>` buffer capacity retained inside a parked `ListInner`
/// so huge lists never pin memory in `POOL_LIST` (#4146).
pub(crate) const POOL_LIST_MAX_CAP: usize = 8;

/// Bounded number of empty `Rc<SetInner>` shells parked per thread (#4206).
pub(crate) const POOL_SET_CAP: usize = 32;

/// Maximum `IndexSet` capacity retained inside a parked `SetInner` so huge
/// sets never pin memory in `POOL_SET` (#4206).
pub(crate) const POOL_SET_MAX_CAP: usize = 128;

/// Bounded number of empty `Rc<Vec<u8>>` shells parked per thread (#4166).
pub(crate) const POOL_BYTES_CAP: usize = 32;

/// Maximum `Vec<u8>` buffer capacity retained inside a parked `POOL_BYTES`
/// entry so large byte buffers never pin memory in the pool (#4166).
pub(crate) const POOL_BYTES_MAX_CAP: usize = 128;

/// Bounded capacity per lane for the `Rc<RefCell<PyInstance>>` pools
/// (`POOL_INSTANCE_PLAIN`, `POOL_INSTANCE_EXC`, `POOL_INSTANCE_STOP_ITER`,
/// `POOL_INSTANCE_AUX`, #4146, #4166).
pub(crate) const POOL_INSTANCE_CAP: usize = 16;

/// Bounded number of reset `Rc<UserFunction>` shells parked per thread (#4208).
pub(crate) const POOL_USER_FUNCTION_CAP: usize = 16;

/// Immortal dummy shared handles swapped into parked `UserFunction` shells so
/// `POOL_USER_FUNCTION` never pins module globals, `FnColdMeta`, parameter
/// descriptors, or `param_binds` (#4208).
struct DummyPoolFn {
    cold_meta: Rc<FnColdMeta>,
    param_meta: Rc<[UserFunctionParam]>,
    param_binds: Rc<Vec<ParamBind>>,
    env: EnvRef,
}

impl DummyPoolFn {
    fn new() -> Self {
        Self {
            cold_meta: Rc::new(FnColdMeta::empty("", "")),
            param_meta: Rc::from([]),
            param_binds: Rc::new(Vec::new()),
            env: Environment::new(None),
        }
    }
}

/// Compile-time exhaustiveness guard for [`pool_user_function_recycle`] and
/// `Value::user_function_regular_pooled` (#4208): adding or renaming any field
/// on [`UserFunction`] stops compiling here until both pool reset and reuse
/// paths are updated.
#[allow(dead_code)]
fn user_function_pool_fields_guard(func: UserFunction) {
    let UserFunction {
        id: _,
        kind: _,
        cold_meta: _,
        name_overrides: _,
        module: _,
        doc: _,
        attrs: _,
        annotations: _,
        defaults_override: _,
        params: _,
        param_binds: _,
        memo_positional_parameter_count: _,
        trampoline_arity: _,
        self_bind: _,
        env: _,
        closure_cells: _,
        is_memo_pure: _,
        iterable_coroutine: _,
        code_rebound: _,
        gc: _,
        precompiled_code: _,
        wrapped_func: _,
    } = func;
}

/// Bounded capacity (in `OpaqueSlot` slabs) of the per-thread opaque-value pool (#281).
pub(crate) const POOL_OPAQUE_CAP: usize = 128;

#[inline(always)]
fn pool_b_layout() -> Layout {
    const {
        assert!(
            STR_SLICE_LAYOUT_SIZE >= std::mem::size_of::<*mut u8>(),
            "POOL_B blocks must be large enough to hold an intrusive next-pointer"
        );
        assert!(
            8 >= std::mem::align_of::<*mut u8>(),
            "POOL_B alignment must satisfy intrusive next-pointer alignment"
        );
    }
    Layout::from_size_align(STR_SLICE_LAYOUT_SIZE, 8).expect("valid string-slice pool layout")
}

/// Allocate a fresh NaN-box payload and apply Rust's standard allocation-error
/// policy before any caller can dereference the returned pointer.
#[inline(always)]
pub(crate) unsafe fn alloc_or_handle(layout: Layout) -> *mut u8 {
    let ptr = unsafe { alloc(layout) };
    if ptr.is_null() {
        std::alloc::handle_alloc_error(layout);
    }
    ptr
}

/// Test-only accounting keyed by the thread whose TLS pool was drained.
///
/// A process-wide before/after counter cannot attribute a drain to one test:
/// libtest may terminate another worker inside that measurement window.  Keep
/// the production pool path free of synchronization while making the teardown
/// assertion deterministic under parallel tests.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct ThreadExitDrainCounts {
    pub(crate) pool_b: usize,
    pub(crate) pool_opaque: usize,
}

#[cfg(test)]
static THREAD_EXIT_DRAIN_COUNTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<std::thread::ThreadId, ThreadExitDrainCounts>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
fn record_thread_exit_drains(update: impl FnOnce(&mut ThreadExitDrainCounts)) {
    let mut drains = THREAD_EXIT_DRAIN_COUNTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    update(drains.entry(std::thread::current().id()).or_default());
}

#[cfg(test)]
pub(crate) fn take_thread_exit_drains(thread_id: std::thread::ThreadId) -> ThreadExitDrainCounts {
    THREAD_EXIT_DRAIN_COUNTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&thread_id)
        .unwrap_or_default()
}

/// Deallocate every block currently retained by one thread-local free list.
///
/// The state is cleared before deallocation so a later destructor cannot
/// observe pointers that have already been released.
pub(crate) unsafe fn drain_free_list(state: &Cell<FreeListState>, layout: Layout) -> usize {
    let (mut head, expected_len) = state.replace((std::ptr::null_mut(), 0));
    let mut drained = 0;
    while !head.is_null() {
        let next = unsafe { *(head as *const *mut u8) };
        unsafe { dealloc(head, layout) };
        head = next;
        drained += 1;
    }
    debug_assert_eq!(
        drained, expected_len,
        "free-list length disagrees with linked blocks"
    );
    drained
}

struct PoolB(Cell<FreeListState>);

impl PoolB {
    const fn new() -> Self {
        Self(Cell::new((std::ptr::null_mut(), 0)))
    }
}

impl Drop for PoolB {
    fn drop(&mut self) {
        let _drained = unsafe { drain_free_list(&self.0, pool_b_layout()) };
        #[cfg(test)]
        record_thread_exit_drains(|counts| counts.pool_b += _drained);
    }
}

struct PoolOpaque(Cell<FreeListState>);

impl PoolOpaque {
    const fn new() -> Self {
        Self(Cell::new((std::ptr::null_mut(), 0)))
    }
}

impl Drop for PoolOpaque {
    fn drop(&mut self) {
        let _drained = unsafe { drain_free_list(&self.0, opaque_layout()) };
        #[cfg(test)]
        record_thread_exit_drains(|counts| counts.pool_opaque += _drained);
    }
}

// Thread-local justification:
// (a) Why `thread_local!`: `Value` is `!Send + !Sync`, and these fixed-size
//     intrusive LIFO free lists sit on the allocation/drop hot path where
//     locks or atomic CAS loops would erase the pooling win.
// (b) Multi-interpreter / multi-threaded impact: Multiple interpreters on one
//     thread safely share recycled raw memory (no semantic state leaks); each
//     OS thread owns independent bounded pools that drain cleanly on exit.
thread_local! {
    /// Free list of 32-byte Layout-B string-slice headers. Each free slot
    /// stores a `*mut u8` to the next free slot in its first 8 bytes.
    static POOL_B: PoolB = const { PoolB::new() };

    /// Free list of `OpaqueSlot` slabs (#281), recycled once the final aliased
    /// `Value` drops.
    static POOL_OPAQUE: PoolOpaque = const { PoolOpaque::new() };

    /// Empty, uniquely owned `Rc<RefCell<PyDict>>` bodies (with their small
    /// entry storage) recycled from dropped dicts (#3589).
    static POOL_DICT: RefCell<Vec<Rc<RefCell<PyDict>>>> = const { RefCell::new(Vec::new()) };

    /// Empty, uniquely owned `Rc<ListInner>` shells (retaining cleared `Vec`
    /// buffers with `cap <= 8`) recycled from dropped lists (#4146).
    static POOL_LIST: RefCell<Vec<Rc<ListInner>>> = const { RefCell::new(Vec::new()) };

    /// Empty, uniquely owned `Rc<SetInner>` shells (retaining cleared `IndexSet`
    /// storage with `cap <= 128`) recycled from dropped sets (#4206).
    static POOL_SET: RefCell<Vec<Rc<SetInner>>> = const { RefCell::new(Vec::new()) };

    /// Empty, uniquely owned `Rc<Vec<u8>>` shells (retaining cleared `Vec<u8>`
    /// buffers with `2 <= cap <= 128`) recycled from dropped `bytes` (#4166).
    static POOL_BYTES: RefCell<Vec<Rc<Vec<u8>>>> = const { RefCell::new(Vec::new()) };

    /// Immortal untracked dummy `PyClass` swapped into `PyInstance::class`
    /// while an instance is parked in `POOL_INSTANCE_*`, so dynamically created
    /// user classes are never pinned by the pool (#4146).
    static DUMMY_POOL_CLASS: Rc<RefCell<PyClass>> = Rc::new(RefCell::new(PyClass::default()));

    /// Bounded plain `PyInstance` pool (`aux == None`, `entries.cap <= 8`, #4146).
    static POOL_INSTANCE_PLAIN: RefCell<Vec<Rc<RefCell<PyInstance>>>> =
        const { RefCell::new(Vec::new()) };

    /// Bounded exception `PyInstance` pool (`aux` pre-keyed with
    /// `[("args", unset), ("__traceback__", None)]`, `native_slots.cap <= 8`, #4146).
    static POOL_INSTANCE_EXC: RefCell<Vec<Rc<RefCell<PyInstance>>>> =
        const { RefCell::new(Vec::new()) };

    /// Bounded `StopIteration`-layout `PyInstance` pool (`aux` pre-keyed with
    /// `[("args", unset), ("__traceback__", None), ("value", None)]`,
    /// `native_slots.cap <= 8`, #4166).
    static POOL_INSTANCE_STOP_ITER: RefCell<Vec<Rc<RefCell<PyInstance>>>> =
        const { RefCell::new(Vec::new()) };

    /// Bounded aux `PyInstance` pool (`aux` with `native_slots.cap == 0`,
    /// unspilled `member_slots`, `native_state == None`, #4146).
    static POOL_INSTANCE_AUX: RefCell<Vec<Rc<RefCell<PyInstance>>>> =
        const { RefCell::new(Vec::new()) };

    /// Immortal untracked dummy handles swapped into parked `UserFunction`
    /// shells so no module globals or compiled metadata are ever pinned in
    /// `POOL_USER_FUNCTION` (#4208). Declared before `POOL_USER_FUNCTION` for
    /// reverse-order TLS teardown safety.
    static DUMMY_POOL_FN: DummyPoolFn = DummyPoolFn::new();

    /// Bounded pool of reset, GC-untracked `Rc<UserFunction>` shells (#4208).
    static POOL_USER_FUNCTION: RefCell<Vec<Rc<UserFunction>>> =
        const { RefCell::new(Vec::new()) };

    /// Test-only counter of `pool_opaque_alloc` calls on the current thread so
    /// tests can assert zero slab allocations across repeated cache hits.
    #[cfg(test)]
    static POOL_OPAQUE_ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
}

#[inline(always)]
pub(crate) unsafe fn pool_b_alloc() -> *mut u8 {
    let layout = pool_b_layout();
    POOL_B
        .try_with(|c| {
            let (head, len) = c.0.get();
            if len > 0 {
                let next = unsafe { *(head as *const *mut u8) };
                c.0.set((next, len - 1));
                head
            } else {
                unsafe { alloc_or_handle(layout) }
            }
        })
        // A destructor from another TLS key may allocate after this pool has
        // already been destroyed. It cannot re-enter the free list, but a
        // matched direct allocation remains valid for the rest of that drop.
        .unwrap_or_else(|_| unsafe { alloc_or_handle(layout) })
}

#[inline(always)]
pub(crate) unsafe fn pool_b_dealloc(ptr: *mut u8) {
    let layout = pool_b_layout();
    if POOL_B
        .try_with(|c| {
            let (head, len) = c.0.get();
            // In debug builds catch double-free: a block already in the pool has its first
            // 8 bytes overwritten with the next-pointer, so it cannot equal any live
            // allocation's first word.  Check ptr != head as a lightweight guard; a full
            // traversal is too expensive for a hot path.
            debug_assert!(
                ptr != head || head.is_null(),
                "pool_b_dealloc: double-free detected (ptr == head)"
            );
            if len < POOL_B_CAP {
                unsafe { *(ptr as *mut *mut u8) = head };
                c.0.set((ptr, len + 1));
            } else {
                unsafe { dealloc(ptr, layout) };
            }
        })
        .is_err()
    {
        // TLS keys are destroyed in reverse initialization order. A value kept
        // by an older key can therefore outlive this pool and must bypass it.
        unsafe { dealloc(ptr, layout) };
    }
}

#[inline(always)]
pub(crate) unsafe fn pool_opaque_alloc() -> *mut u8 {
    #[cfg(test)]
    let _ = POOL_OPAQUE_ALLOC_COUNT.try_with(|c| c.set(c.get().wrapping_add(1)));
    let layout = opaque_layout();
    POOL_OPAQUE
        .try_with(|c| {
            let (head, len) = c.0.get();
            if len > 0 {
                let next = unsafe { *(head as *const *mut u8) };
                c.0.set((next, len - 1));
                head
            } else {
                unsafe { alloc_or_handle(layout) }
            }
        })
        .unwrap_or_else(|_| unsafe { alloc_or_handle(layout) })
}

#[inline(always)]
pub(crate) unsafe fn pool_opaque_dealloc(ptr: *mut u8) {
    let layout = opaque_layout();
    if POOL_OPAQUE
        .try_with(|c| {
            let (head, len) = c.0.get();
            if len < POOL_OPAQUE_CAP {
                unsafe { *(ptr as *mut *mut u8) = head };
                c.0.set((ptr, len + 1));
            } else {
                unsafe { dealloc(ptr, layout) };
            }
        })
        .is_err()
    {
        unsafe { dealloc(ptr, layout) };
    }
}

/// Park a dropped dict's body for reuse. The caller guarantees `body` is the
/// only strong reference and that no `Weak` to it exists. Entries are dropped
/// here, with no pool borrow held, so a re-entrant drop can recycle freely.
#[cold]
#[inline(never)]
fn pool_dict_recycle_with_trash(body: Rc<RefCell<PyDict>>) {
    let Some(_trash) = trash_enter() else {
        trash_defer(Trash::Opaque(Opaque::Dict(body)));
        return;
    };
    pool_dict_recycle_unguarded(body);
}

pub(crate) fn pool_dict_recycle(mut body: Rc<RefCell<PyDict>>) {
    if let Some(cell) = Rc::get_mut(&mut body)
        && cell.get_mut().has_drop_children()
    {
        pool_dict_recycle_with_trash(body);
        return;
    }
    pool_dict_recycle_unguarded(body);
}

#[inline(always)]
fn pool_dict_recycle_unguarded(body: Rc<RefCell<PyDict>>) {
    let reusable = match body.try_borrow_mut() {
        Ok(mut dict) => {
            // A parked body is no Python object: leave the GC registry now
            // (U14b). `Value::dict_presized_with` tracks it again once reused.
            gc_untrack(&dict.gc);
            dict.reset_for_recycle()
        }
        Err(_) => false,
    };
    if !reusable {
        return;
    }
    // A destroyed TLS key simply drops `body` (the closure never runs).
    let _ = POOL_DICT.try_with(move |pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < POOL_DICT_CAP
        {
            pool.push(body);
        }
    });
}

/// Pop a recycled empty dict body, if any.
#[inline]
pub(crate) fn pool_dict_take() -> Option<Rc<RefCell<PyDict>>> {
    POOL_DICT
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
}

// ── Trashcan: bounded native recursion when dropping nested containers ───────
//
// Releasing a container releases its elements, which releases theirs, so a
// 200,000-deep `x = [x]` chain would recurse 200,000 native frames and
// overflow a worker thread's stack (#4325).  Like CPython's
// `Py_TRASHCAN_BEGIN`, container teardown counts its nesting depth; past
// `TRASH_LIMIT` the payload is parked in a per-thread queue instead, and the
// outermost teardown drains the queue iteratively.  A shallow drop pays one
// `Cell<u32>` increment/decrement plus a `Cell<bool>` test.

/// Nested container teardowns allowed on the native stack before deferring.
const TRASH_LIMIT: u32 = 48;

struct TrashState {
    depth: Cell<u32>,
    pending: Cell<bool>,
}

/// A dying container's payload, parked until the outermost teardown drains it.
#[allow(dead_code)] // fields are only held to be dropped by `trash_drain`
pub(crate) enum Trash {
    Values(Vec<Value>),
    Opaque(Opaque),
    Set(PySet),
}

thread_local! {
    static TRASH: TrashState = const {
        TrashState { depth: Cell::new(0), pending: Cell::new(false) }
    };
    static TRASH_QUEUE: RefCell<Vec<Trash>> = const { RefCell::new(Vec::new()) };
}

/// Marks one container teardown on the native stack; the outermost scope
/// drains whatever nested teardowns deferred.
pub(crate) struct TrashScope(*const TrashState);

impl Drop for TrashScope {
    #[inline]
    fn drop(&mut self) {
        if self.0.is_null() {
            return;
        }
        // SAFETY: `self.0` points to this thread's `const` `TRASH` TLS slot
        // (`TrashState` has no `Drop` destructor, and `TrashScope` is `!Send`
        // and strictly stack-scoped to the current thread).
        let t = unsafe { &*self.0 };
        let depth = t.depth.get() - 1;
        t.depth.set(depth);
        if depth == 0 && t.pending.get() {
            trash_drain(t);
        }
    }
}

/// Enter a container teardown.  `None` means the stack is already
/// `TRASH_LIMIT` teardowns deep: the caller must hand its payload to
/// [`trash_defer`] instead of dropping it.
#[inline]
pub(crate) fn trash_enter() -> Option<TrashScope> {
    TRASH
        .try_with(|t| {
            let depth = t.depth.get();
            if depth >= TRASH_LIMIT {
                return None;
            }
            t.depth.set(depth + 1);
            Some(TrashScope(std::ptr::from_ref(t)))
        })
        // A destroyed TLS key (thread exit) has nothing deep left to defer.
        .unwrap_or_else(|_| Some(TrashScope(std::ptr::null())))
}

/// Park `item` for the outermost [`TrashScope`] to drop.
#[cold]
#[inline(never)]
pub(crate) fn trash_defer(item: Trash) {
    let _ = TRASH_QUEUE.try_with(|q| q.borrow_mut().push(item));
    let _ = TRASH.try_with(|t| t.pending.set(true));
}

/// Drop every deferred payload iteratively.  Depth stays at 1 meanwhile, so
/// teardowns triggered by these drops neither re-enter the drain nor lose the
/// bounded-depth guarantee.
#[cold]
#[inline(never)]
fn trash_drain(t: &TrashState) {
    t.depth.set(1);
    // The queue borrow ends before the item drops (its drop may defer more).
    while let Some(item) = TRASH_QUEUE
        .try_with(|q| q.borrow_mut().pop())
        .ok()
        .flatten()
    {
        drop(item);
    }
    t.pending.set(false);
    t.depth.set(0);
}

/// Drop `items`' elements under the trashcan.
#[inline]
pub(crate) fn trash_clear(items: &mut Vec<Value>) {
    if !items.iter().any(Value::needs_drop) {
        // Still clear scalar-only vecs so pooled `Vec<Value>` never retains stale elements.
        items.clear();
        return;
    }
    match trash_enter() {
        Some(_scope) => items.clear(),
        None => trash_defer(Trash::Values(std::mem::take(items))),
    }
}

/// Drop a frozenset key's elements under the trashcan.
#[inline]
pub(crate) fn trash_set(set: PySet) {
    match trash_enter() {
        Some(_scope) => drop(set),
        None => trash_defer(Trash::Set(set)),
    }
}

/// Park an already-emptied, GC-untracked `Rc<ListInner>` in `POOL_LIST`.
///
/// Kept `#[inline(never)]` so the TLS `try_with` closure and borrow guard stay
/// off [`pool_list_recycle`]'s recursive drop stack frame (preserving X15
/// nested-list drop depth, #4146).
#[inline(never)]
fn pool_list_park(rc: Rc<ListInner>) {
    let _ = POOL_LIST.try_with(move |pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < POOL_LIST_CAP
        {
            pool.push(rc);
        }
    });
}

/// Recycle a uniquely owned dropped list's `Rc<ListInner>` (#4146).
///
/// Untracks from GC and drops all elements *before* touching `POOL_LIST` so
/// re-entrant drops (e.g. an element's `__del__` allocating or dropping lists)
/// cannot contend on the TLS `RefCell`. Buffers with `capacity() <= 8` are
/// retained; larger buffers are replaced with `Vec::new()` so huge lists never
/// pin memory in the pool.
#[inline(never)]
pub(crate) fn pool_list_recycle(mut rc: Rc<ListInner>) {
    let inner = Rc::get_mut(&mut rc).expect("recycled list is uniquely owned");
    gc_untrack(&inner.gc);
    let items = inner.items.get_mut();
    if items.capacity() <= POOL_LIST_MAX_CAP {
        trash_clear(items);
    } else {
        let mut old = std::mem::take(items);
        trash_clear(&mut old);
    }
    pool_list_park(rc);
}

/// Pop a recycled empty `Rc<ListInner>` shell, if any (#4146).
#[inline]
pub(crate) fn pool_list_take() -> Option<Rc<ListInner>> {
    POOL_LIST
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
}

/// Park an already-emptied, GC-untracked `Rc<SetInner>` in `POOL_SET`.
///
/// Kept `#[inline(never)]` so the TLS `try_with` closure and borrow guard stay
/// off [`pool_set_recycle`]'s drop frame (preserving X15 drop depth, #4206).
#[inline(never)]
fn pool_set_park(rc: Rc<SetInner>) {
    let _ = POOL_SET.try_with(move |pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < POOL_SET_CAP
        {
            pool.push(rc);
        }
    });
}

/// Recycle a uniquely owned dropped set's `Rc<SetInner>` (#4206).
///
/// Untracks from GC, clears any stale mutation-state memo, and drops all
/// entries *before* touching `POOL_SET` so re-entrant drops (e.g. a
/// `PyKey::Object`'s `__del__`) cannot contend on the TLS `RefCell`. Retains
/// `IndexSet` storage when `capacity() <= POOL_SET_MAX_CAP`; drops larger
/// tables so oversized sets never pin memory in the pool.
#[cold]
#[inline(never)]
fn pool_set_recycle_with_trash(rc: Rc<SetInner>) {
    let Some(_trash) = trash_enter() else {
        trash_defer(Trash::Opaque(Opaque::Set(rc)));
        return;
    };
    pool_set_recycle_unguarded(rc);
}

#[inline(never)]
pub(crate) fn pool_set_recycle(mut rc: Rc<SetInner>) {
    if let Some(inner) = Rc::get_mut(&mut rc)
        && inner.items.get_mut().has_drop_children()
    {
        pool_set_recycle_with_trash(rc);
        return;
    }
    pool_set_recycle_unguarded(rc);
}

#[inline(always)]
fn pool_set_recycle_unguarded(mut rc: Rc<SetInner>) {
    let Some(inner) = Rc::get_mut(&mut rc) else {
        return;
    };
    gc_untrack(&inner.gc);
    inner.mutation_state_memo.clear();
    inner.items.get_mut().reset_for_recycle(POOL_SET_MAX_CAP);
    pool_set_park(rc);
}

/// Pop a recycled empty `Rc<SetInner>` shell, if any (#4206).
#[inline]
pub(crate) fn pool_set_take() -> Option<Rc<SetInner>> {
    POOL_SET
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
}

/// Recycle a uniquely owned dropped `bytes` payload's `Rc<Vec<u8>>` (#4166).
///
/// Only retains buffers with `2 <= capacity() <= POOL_BYTES_MAX_CAP` (0- and
/// 1-byte values use immortal singletons and large buffers must never pin
/// memory). Kept `#[inline(never)]` so `recycle_opaque_body` and `Drop for
/// Value` stay off any recursive drop frame (preserving X15 drop depth).
#[inline(never)]
pub(crate) fn pool_bytes_recycle(mut rc: Rc<Vec<u8>>) {
    let Some(vec) = Rc::get_mut(&mut rc) else {
        return;
    };
    let cap = vec.capacity();
    if !(2..=POOL_BYTES_MAX_CAP).contains(&cap) {
        return;
    }
    vec.clear();
    let _ = POOL_BYTES.try_with(move |pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < POOL_BYTES_CAP
        {
            pool.push(rc);
        }
    });
}

/// Pop a recycled empty `Rc<Vec<u8>>` shell (`2 <= cap <= 128`), if any (#4166).
#[inline]
pub(crate) fn pool_bytes_take() -> Option<Rc<Vec<u8>>> {
    POOL_BYTES
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
}

/// Recycle a uniquely owned, non-finalizable dropped `Rc<RefCell<PyInstance>>`
/// into its matching bounded lane (`POOL_INSTANCE_PLAIN`, `POOL_INSTANCE_EXC`,
/// or `POOL_INSTANCE_AUX`, #4146).
///
/// Swaps `inst.class` with the thread-local immortal dummy class and drops the
/// old class and all attribute/slot values *before* touching any TLS pool
/// `RefCell`, guaranteeing zero user-class retention and full re-entrancy
/// safety.
#[cold]
#[inline(never)]
fn pool_instance_recycle_with_trash(body: Rc<RefCell<PyInstance>>) {
    let Some(_trash) = trash_enter() else {
        trash_defer(Trash::Opaque(Opaque::PyInstance(body)));
        return;
    };
    pool_instance_recycle_unguarded(body);
}

#[inline(never)]
pub(crate) fn pool_instance_recycle(mut body: Rc<RefCell<PyInstance>>) {
    if let Some(cell) = Rc::get_mut(&mut body)
        && cell.get_mut().has_trash_children()
    {
        pool_instance_recycle_with_trash(body);
        return;
    }
    pool_instance_recycle_unguarded(body);
}

#[inline(always)]
fn pool_instance_recycle_unguarded(mut body: Rc<RefCell<PyInstance>>) {
    let Ok(dummy_class) = DUMMY_POOL_CLASS.try_with(Rc::clone) else {
        return;
    };
    let (old_class, lane) = {
        let Some(cell) = Rc::get_mut(&mut body) else {
            return;
        };
        let inst = cell.get_mut();
        let old_class = std::mem::replace(&mut inst.class, dummy_class);
        let lane = inst.attrs.reset_for_pool_recycle();
        (old_class, lane)
    };
    // Drop the user class *before* borrowing any TLS pool so class teardown
    // (or a dynamically created class's weakref callbacks / attr drops) can
    // never contend with the pool or keep user classes pinned.
    drop(old_class);
    let target = match lane {
        InstancePoolLane::Plain => &POOL_INSTANCE_PLAIN,
        InstancePoolLane::Exc => &POOL_INSTANCE_EXC,
        InstancePoolLane::StopIter => &POOL_INSTANCE_STOP_ITER,
        InstancePoolLane::Aux => &POOL_INSTANCE_AUX,
        InstancePoolLane::Discard => return,
    };
    let _ = target.try_with(move |pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < POOL_INSTANCE_CAP
        {
            pool.push(body);
        }
    });
}

/// Pop a recycled plain `PyInstance` shell (`aux == None`), if any (#4146).
#[inline]
pub(crate) fn pool_instance_take_plain() -> Option<Rc<RefCell<PyInstance>>> {
    POOL_INSTANCE_PLAIN
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
}

/// Pop a recycled exception `PyInstance` shell (pre-keyed `args`/`__traceback__`),
/// if any (#4146).
#[inline]
pub(crate) fn pool_instance_take_exc() -> Option<Rc<RefCell<PyInstance>>> {
    POOL_INSTANCE_EXC
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
}

/// Pop a recycled `StopIteration`-layout `PyInstance` shell (pre-keyed
/// `args`/`__traceback__`/`value`), if any (#4166).
#[inline]
pub(crate) fn pool_instance_take_stop_iter() -> Option<Rc<RefCell<PyInstance>>> {
    POOL_INSTANCE_STOP_ITER
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
}

/// Pop a recycled aux `PyInstance` shell (`native_slots.cap == 0`, unspilled
/// `member_slots`, `native_state == None`), if any (#4146).
#[inline]
pub(crate) fn pool_instance_take_aux() -> Option<Rc<RefCell<PyInstance>>> {
    POOL_INSTANCE_AUX
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
}

/// Park an already-reset, GC-untracked `Rc<UserFunction>` in
/// `POOL_USER_FUNCTION`.
///
/// Kept `#[inline(never)]` so the TLS `try_with` closure and borrow guard stay
/// off [`pool_user_function_recycle`]'s drop frame (preserving X15 drop depth,
/// #4208).
#[inline(never)]
fn pool_user_function_park(rc: Rc<UserFunction>) {
    let _ = POOL_USER_FUNCTION.try_with(move |pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < POOL_USER_FUNCTION_CAP
        {
            pool.push(rc);
        }
    });
}

/// Recycle a uniquely owned dropped `Rc<UserFunction>` shell (#4208).
///
/// Untracks from GC, swaps `cold_meta`/`params.meta`/`param_binds`/`env` to
/// immortal thread-local dummies, resets every mutable/optional field, and
/// drops all previous payloads *before* borrowing `POOL_USER_FUNCTION` so
/// re-entrant drops cannot contend on the TLS pool `RefCell` and no user
/// globals, compiled `FnCode`, defaults, closures, or overrides are ever pinned.
#[inline(never)]
pub(crate) fn pool_user_function_recycle(mut rc: Rc<UserFunction>) {
    // Skip recycling during thread teardown (when `ACTIVE_TLS` has already been
    // cleared by `HotTlsOwner::drop`), so lazy `DUMMY_POOL_FN` init can never
    // reach `Environment::new(None)` -> `active_tls()` after `HOME_TLS` is gone.
    if crate::gil_tls::peek_active_tls().is_none() {
        return;
    }
    let Ok((dummy_cold_meta, dummy_param_meta, dummy_param_binds, dummy_env)) = DUMMY_POOL_FN
        .try_with(|d| {
            (
                Rc::clone(&d.cold_meta),
                Rc::clone(&d.param_meta),
                Rc::clone(&d.param_binds),
                Rc::clone(&d.env),
            )
        })
    else {
        return;
    };
    let Some(func) = Rc::get_mut(&mut rc) else {
        return;
    };
    // Untrack from cyclic GC before dropping inner payloads or parking so a
    // parked shell never appears in `gc.get_objects()` or a collection pass.
    gc_untrack(&func.gc);
    func.id = 0;
    func.kind = UserFunctionKind::Regular;
    let old_cold_meta = std::mem::replace(&mut func.cold_meta, dummy_cold_meta);
    let old_name_overrides = func.name_overrides.get_mut().take();
    let old_module = std::mem::replace(func.module.get_mut(), Value::none());
    let old_doc = std::mem::replace(func.doc.get_mut(), Value::none());
    let old_attrs = func.attrs.get_mut().take();
    let old_annotations =
        std::mem::replace(func.annotations.get_mut(), UserFunctionAnnotations::Empty);
    let old_defaults_override = func.defaults_override.get_mut().take();
    let old_params = std::mem::replace(
        &mut func.params,
        UserFunctionParams::from_meta(dummy_param_meta),
    );
    let old_param_binds = std::mem::replace(&mut func.param_binds, dummy_param_binds);
    func.memo_positional_parameter_count = 0;
    *func.trampoline_arity.get_mut() = UserFunction::TRAMPOLINE_INELIGIBLE;
    func.self_bind = None;
    let old_env = std::mem::replace(&mut func.env, dummy_env);
    let old_closure_cells = std::mem::take(&mut func.closure_cells);
    *func.is_memo_pure.get_mut() = false;
    *func.iterable_coroutine.get_mut() = false;
    *func.code_rebound.get_mut() = false;
    let old_precompiled_code = func.precompiled_code.take();
    let old_wrapped_func = func.wrapped_func.take();

    // Drop every replaced payload before touching `POOL_USER_FUNCTION`.
    drop((
        old_cold_meta,
        old_name_overrides,
        old_module,
        old_doc,
        old_attrs,
        old_annotations,
        old_defaults_override,
        old_params,
        old_param_binds,
        old_env,
        old_closure_cells,
        old_precompiled_code,
        old_wrapped_func,
    ));

    pool_user_function_park(rc);
}

/// Pop a recycled empty `Rc<UserFunction>` shell, if any (#4208).
#[inline]
pub(crate) fn pool_user_function_take() -> Option<Rc<UserFunction>> {
    POOL_USER_FUNCTION
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
}

#[cfg(test)]
pub(crate) fn pool_list_len() -> usize {
    POOL_LIST.with(|pool| pool.borrow().len())
}

#[cfg(test)]
pub(crate) fn pool_set_len() -> usize {
    POOL_SET.with(|pool| pool.borrow().len())
}

#[cfg(test)]
pub(crate) fn pool_bytes_len() -> usize {
    POOL_BYTES.with(|pool| pool.borrow().len())
}

#[cfg(test)]
pub(crate) fn pool_instance_plain_len() -> usize {
    POOL_INSTANCE_PLAIN.with(|pool| pool.borrow().len())
}

#[cfg(test)]
pub(crate) fn pool_instance_exc_len() -> usize {
    POOL_INSTANCE_EXC.with(|pool| pool.borrow().len())
}

#[cfg(test)]
pub(crate) fn pool_instance_stop_iter_len() -> usize {
    POOL_INSTANCE_STOP_ITER.with(|pool| pool.borrow().len())
}

#[cfg(test)]
pub(crate) fn pool_instance_aux_len() -> usize {
    POOL_INSTANCE_AUX.with(|pool| pool.borrow().len())
}

#[cfg(test)]
pub(crate) fn pool_user_function_len() -> usize {
    POOL_USER_FUNCTION.with(|pool| pool.borrow().len())
}

#[cfg(test)]
pub(crate) fn pool_b_len() -> usize {
    POOL_B.with(|pool| pool.0.get().1)
}

#[cfg(test)]
pub(crate) fn pool_opaque_len() -> usize {
    POOL_OPAQUE.with(|pool| pool.0.get().1)
}

#[cfg(test)]
pub(crate) fn pool_dict_len() -> usize {
    POOL_DICT.with(|pool| pool.borrow().len())
}

#[cfg(test)]
pub(crate) fn pool_opaque_alloc_count() -> usize {
    POOL_OPAQUE_ALLOC_COUNT.with(Cell::get)
}

#[cfg(test)]
mod tests {
    use super::{
        POOL_B_CAP, POOL_OPAQUE_CAP, drain_free_list, pool_b_alloc, pool_b_dealloc, pool_b_layout,
        pool_b_len, pool_opaque_alloc, pool_opaque_dealloc, pool_opaque_len,
    };
    use crate::object_model::opaque_layout;
    use std::cell::Cell;

    #[test]
    fn pool_layouts_satisfy_intrusive_next_pointer_and_nanbox_alignment() {
        let ptr_size = std::mem::size_of::<*mut u8>();
        let ptr_align = std::mem::align_of::<*mut u8>();
        for layout in [pool_b_layout(), opaque_layout()] {
            assert!(layout.size() >= ptr_size);
            assert!(layout.align() >= ptr_align);
            assert!(layout.align() >= 8);
        }
    }

    #[test]
    fn pool_b_recycles_lifo_and_enforces_capacity_bound() {
        std::thread::spawn(|| {
            assert_eq!(pool_b_len(), 0);
            let p1 = unsafe { pool_b_alloc() };
            let p2 = unsafe { pool_b_alloc() };
            assert_eq!((p1 as usize) % 8, 0);
            assert_eq!((p2 as usize) % 8, 0);

            unsafe { pool_b_dealloc(p1) };
            unsafe { pool_b_dealloc(p2) };
            assert_eq!(pool_b_len(), 2);

            // LIFO pop returns p2 then p1.
            let r1 = unsafe { pool_b_alloc() };
            let r2 = unsafe { pool_b_alloc() };
            assert_eq!(r1, p2);
            assert_eq!(r2, p1);
            assert_eq!(pool_b_len(), 0);
            unsafe {
                pool_b_dealloc(r1);
                pool_b_dealloc(r2);
            }

            // Capacity cap: returning more than POOL_B_CAP blocks frees overflow directly.
            let extra = POOL_B_CAP + 4;
            let ptrs: Vec<*mut u8> = (0..extra).map(|_| unsafe { pool_b_alloc() }).collect();
            assert_eq!(pool_b_len(), 0);
            for ptr in ptrs {
                unsafe { pool_b_dealloc(ptr) };
            }
            assert_eq!(pool_b_len(), POOL_B_CAP);
        })
        .join()
        .expect("pool_b invariant test thread");
    }

    #[test]
    fn pool_opaque_recycles_lifo_and_enforces_capacity_bound() {
        std::thread::spawn(|| {
            assert_eq!(pool_opaque_len(), 0);
            let p1 = unsafe { pool_opaque_alloc() };
            let p2 = unsafe { pool_opaque_alloc() };
            assert_eq!((p1 as usize) % 8, 0);
            assert_eq!((p2 as usize) % 8, 0);

            unsafe { pool_opaque_dealloc(p1) };
            unsafe { pool_opaque_dealloc(p2) };
            assert_eq!(pool_opaque_len(), 2);

            let r1 = unsafe { pool_opaque_alloc() };
            let r2 = unsafe { pool_opaque_alloc() };
            assert_eq!(r1, p2);
            assert_eq!(r2, p1);
            assert_eq!(pool_opaque_len(), 0);
            unsafe {
                pool_opaque_dealloc(r1);
                pool_opaque_dealloc(r2);
            }

            let extra = POOL_OPAQUE_CAP + 4;
            let ptrs: Vec<*mut u8> = (0..extra).map(|_| unsafe { pool_opaque_alloc() }).collect();
            assert_eq!(pool_opaque_len(), 0);
            for ptr in ptrs {
                unsafe { pool_opaque_dealloc(ptr) };
            }
            assert_eq!(pool_opaque_len(), POOL_OPAQUE_CAP);
        })
        .join()
        .expect("pool_opaque invariant test thread");
    }

    #[test]
    fn drain_free_list_handles_empty_state() {
        let empty = Cell::new((std::ptr::null_mut(), 0));
        assert_eq!(unsafe { drain_free_list(&empty, pool_b_layout()) }, 0);
        assert_eq!(empty.get(), (std::ptr::null_mut(), 0));
    }
    fn small_dict(unicode_only: bool, keys: &[&str]) -> crate::Value {
        crate::Value::dict_presized_with::<()>(keys.len(), unicode_only, |dict| {
            for (i, key) in keys.iter().enumerate() {
                dict.insert(
                    crate::PyKey::Str(crate::Value::string(key)),
                    crate::Value::int(i as i64),
                );
            }
            Ok(())
        })
        .expect("infallible fill")
    }

    #[test]
    fn dict_body_recycles_and_reinitialises_like_a_fresh_dict() {
        std::thread::spawn(|| {
            assert_eq!(super::pool_dict_len(), 0);
            let d = small_dict(true, &["a", "b"]);
            let alias = d.clone();
            drop(d);
            // A live alias keeps the body out of the pool.
            assert_eq!(super::pool_dict_len(), 0);
            drop(alias);
            assert_eq!(super::pool_dict_len(), 1);

            let reused = crate::Value::dict_presized_with::<()>(0, true, |_| Ok(()))
                .expect("infallible fill");
            assert_eq!(super::pool_dict_len(), 0);
            reused
                .dict_with(|dict| {
                    assert!(dict.is_empty());
                    assert_eq!(dict.structural_version(), 0);
                    assert!(!dict.may_have_object_key());
                    assert!(!dict.has_python_hash_index());
                })
                .expect("dict");
        })
        .join()
        .expect("dict recycle test thread");
    }

    #[test]
    fn dict_pool_is_bounded_and_skips_large_bodies() {
        std::thread::spawn(|| {
            let dicts: Vec<crate::Value> = (0..super::POOL_DICT_CAP + 4)
                .map(|_| small_dict(true, &["a"]))
                .collect();
            drop(dicts);
            assert_eq!(super::pool_dict_len(), super::POOL_DICT_CAP);

            // Drain, then a dict that outgrew the retention limit is freed.
            while super::pool_dict_take().is_some() {}
            let big = crate::Value::dict_presized_with::<()>(64, true, |_| Ok(()))
                .expect("infallible fill");
            drop(big);
            assert_eq!(super::pool_dict_len(), 0);
        })
        .join()
        .expect("dict pool bound test thread");
    }

    #[test]
    fn list_pool_recycles_small_buffers_and_bounds_capacity_and_gc() {
        std::thread::spawn(|| {
            assert_eq!(super::pool_list_len(), 0);
            let elem = crate::Value::list(Vec::new());
            assert_eq!(super::pool_list_len(), 0);
            let outer = crate::Value::list_build_with(4, |v| v.push(elem.clone()));
            let alias = outer.clone();
            drop(outer);
            // Live alias prevents parking.
            assert_eq!(super::pool_list_len(), 0);
            drop(alias);
            // Outer is parked, elem is still alive so strong_count == 1.
            assert_eq!(super::pool_list_len(), 1);
            assert_eq!(elem.refcount(), 1);

            // Parked list must not appear in GC tracked set.
            let tracked_before = crate::gc_tracked_count();
            let reused = crate::Value::list_empty();
            assert_eq!(super::pool_list_len(), 0);
            assert_eq!(crate::gc_tracked_count(), tracked_before + 1);
            // Retained buffer capacity (4) survives `list_empty()`.
            let retained_cap = reused.list_with(|v| v.capacity()).unwrap();
            assert!((4..=super::POOL_LIST_MAX_CAP).contains(&retained_cap));
            drop(reused);
            assert_eq!(crate::gc_tracked_count(), tracked_before);
            assert_eq!(super::pool_list_len(), 1);

            // Large list drops its oversized Vec buffer while still parking the shell.
            let _ = super::pool_list_take();
            let big = crate::Value::list_build_with(64, |v| v.push(crate::Value::int(1)));
            drop(big);
            assert_eq!(super::pool_list_len(), 1);
            let after_big = crate::Value::list_empty();
            assert_eq!(after_big.list_with(|v| v.capacity()).unwrap(), 0);
            drop(after_big);

            // Pool capacity cap is strictly enforced.
            while super::pool_list_take().is_some() {}
            let lists: Vec<crate::Value> = (0..super::POOL_LIST_CAP + 4)
                .map(|_| crate::Value::list_empty())
                .collect();
            drop(lists);
            assert_eq!(super::pool_list_len(), super::POOL_LIST_CAP);
            drop(elem);
        })
        .join()
        .expect("list pool test thread");
    }

    #[test]
    fn instance_pools_recycle_all_three_lanes_without_retaining_classes() {
        use std::cell::RefCell;
        use std::rc::Rc;

        std::thread::spawn(|| {
            assert_eq!(super::pool_instance_plain_len(), 0);
            assert_eq!(super::pool_instance_exc_len(), 0);
            assert_eq!(super::pool_instance_aux_len(), 0);

            // 1. Plain lane: swaps out user class (zero class retention),
            // resets dict_gc_flags / finalized bit / dict_ref, retains small entries.
            let local_cls = Rc::new(RefCell::new(crate::PyClass::new(
                "Local",
                "Local",
                None,
                indexmap::IndexMap::new(),
            )));
            let payload = crate::Value::list_empty();
            let (inst, _) = crate::Value::py_instance_plain_tracked(Rc::clone(&local_cls));
            assert_eq!(Rc::strong_count(&local_cls), 2);
            {
                let rc = inst.as_py_instance_rc().unwrap();
                let mut b = rc.borrow_mut();
                b.attrs.insert("x", payload.clone());
                b.attrs.mark_dict_exposed();
                b.attrs.mark_finalized();
            }
            let tracked_while_alive = crate::gc_tracked_count();
            drop(inst);
            assert_eq!(super::pool_instance_plain_len(), 1);
            assert_eq!(
                Rc::strong_count(&local_cls),
                1,
                "parked instance must never retain user class"
            );
            assert_eq!(payload.refcount(), 1);
            assert_eq!(crate::gc_tracked_count(), tracked_while_alive - 1);

            let (reused, _) = crate::Value::py_instance_plain_tracked(Rc::clone(&local_cls));
            assert_eq!(super::pool_instance_plain_len(), 0);
            {
                let rc = reused.as_py_instance_rc().unwrap();
                let b = rc.borrow();
                assert!(b.attrs.is_empty());
                assert!(!b.attrs.is_finalized());
                assert!(!b.attrs.is_dict_exposed());
                assert!(!b.attrs.is_dict_tracked());
                assert!(!b.attrs.is_dict_backed());
            }
            // Weakref (`Rc::weak_count > 0`) vetoes recycling cleanly.
            let weak = Rc::downgrade(reused.as_py_instance_rc().unwrap());
            drop(reused);
            assert_eq!(super::pool_instance_plain_len(), 0);
            assert!(weak.upgrade().is_none());

            // 2. Exception lane: pre-keyed args / __traceback__ reused in place.
            let args_key = crate::intern_attr_key("args");
            let tb_key = crate::intern_attr_key("__traceback__");
            let (exc, _) = crate::Value::py_instance_exc_base_tracked(
                Rc::clone(&local_cls),
                &args_key,
                &tb_key,
                crate::Value::tuple_from_slice(&[crate::Value::int(7)]),
                2,
            );
            drop(exc);
            assert_eq!(super::pool_instance_exc_len(), 1);
            assert_eq!(Rc::strong_count(&local_cls), 1);

            let (exc2, _) = crate::Value::py_instance_exc_base_tracked(
                Rc::clone(&local_cls),
                &args_key,
                &tb_key,
                crate::Value::tuple_from_slice(&[crate::Value::int(9)]),
                2,
            );
            assert_eq!(super::pool_instance_exc_len(), 0);
            {
                let rc = exc2.as_py_instance_rc().unwrap();
                let b = rc.borrow();
                assert_eq!(b.attrs.slot_len(), 2);
                assert!(b.attrs.get_slot("__traceback__").unwrap().is_none());
            }
            drop(exc2);

            // 3. Aux lane: inline native state and __slots__ instances.
            let state: Rc<RefCell<dyn std::any::Any>> = Rc::new(RefCell::new(123_u64));
            let dt = crate::Value::py_instance_native_state_inline(
                Rc::clone(&local_cls),
                Rc::clone(&state),
            );
            assert_eq!(Rc::strong_count(&state), 2);
            drop(dt);
            assert_eq!(super::pool_instance_aux_len(), 1);
            assert_eq!(Rc::strong_count(&state), 1);
            assert_eq!(Rc::strong_count(&local_cls), 1);

            let (slotted, _) = crate::Value::py_instance_aux_tracked(Rc::clone(&local_cls));
            assert_eq!(super::pool_instance_aux_len(), 0);
            drop(slotted);
            assert_eq!(super::pool_instance_aux_len(), 1);

            // 4. StopIteration lane: pre-keyed args / __traceback__ / value reused in place.
            assert_eq!(super::pool_instance_stop_iter_len(), 0);
            let (si, _) = crate::Value::py_instance_exc_stop_iter_pooled(
                Rc::clone(&local_cls),
                crate::Value::empty_tuple(),
                crate::Value::int(42),
            );
            drop(si);
            assert_eq!(super::pool_instance_stop_iter_len(), 1);
            assert_eq!(Rc::strong_count(&local_cls), 1);

            let (si2, _) = crate::Value::py_instance_exc_stop_iter_pooled(
                Rc::clone(&local_cls),
                crate::Value::empty_tuple(),
                crate::Value::none(),
            );
            assert_eq!(super::pool_instance_stop_iter_len(), 0);
            {
                let rc = si2.as_py_instance_rc().unwrap();
                let b = rc.borrow();
                assert_eq!(b.attrs.slot_len(), 3);
                assert!(b.attrs.get_slot("__traceback__").unwrap().is_none());
                assert!(b.attrs.get_slot("value").unwrap().is_none());
            }
            drop(si2);
            assert_eq!(super::pool_instance_stop_iter_len(), 1);
            drop(payload);
        })
        .join()
        .expect("instance 4-lane pool test thread");
    }

    #[test]
    fn bytes_pool_recycles_short_buffers_and_preserves_singletons_and_vetoes() {
        std::thread::spawn(|| {
            assert_eq!(super::pool_bytes_len(), 0);

            // 0-byte and 1-byte singletons share identity and never enter POOL_BYTES.
            let e1 = crate::Value::bytes_from_slice(b"");
            let e2 = crate::Value::bytes(Vec::new());
            assert!(e1.is_identical_to(&e2));
            drop(e1);
            drop(e2);
            assert_eq!(super::pool_bytes_len(), 0);

            let a1 = crate::Value::bytes_from_slice(b"a");
            let a2 = crate::Value::bytes(vec![b'a']);
            let ff1 = crate::Value::bytes_from_slice(&[0xff]);
            let ff2 = crate::Value::bytes(vec![0xff]);
            assert!(a1.is_identical_to(&a2));
            assert!(ff1.is_identical_to(&ff2));
            assert!(!a1.is_identical_to(&ff1));
            drop((a1, a2, ff1, ff2));
            assert_eq!(super::pool_bytes_len(), 0);

            // Inline SmallBytes (2..=31 B) live directly inside OpaqueSlot and
            // never touch POOL_BYTES, while preserving identity and weak caches.
            let small = crate::Value::bytes_from_slice(b"hello world\n");
            let small_alias = small.clone();
            let small_id = small.object_id();
            let small_weak =
                crate::WeakValueCache::new(&small).expect("SmallBytes is opaque-cacheable");
            drop(small);
            assert_eq!(super::pool_bytes_len(), 0);
            assert_eq!(small_alias.object_id(), small_id);
            assert!(small_weak.upgrade().is_some());
            drop(small_alias);
            assert_eq!(super::pool_bytes_len(), 0);
            assert!(small_weak.upgrade().is_none());

            // Heap short bytes (32..=128 B) recycle when uniquely owned, vetoed by alias or weak slot.
            let b = crate::Value::bytes_from_slice(&[b'h'; 40]);
            let alias = b.clone();
            let orig_id = b.object_id();
            drop(b);
            assert_eq!(super::pool_bytes_len(), 0);
            assert_eq!(alias.object_id(), orig_id);
            drop(alias);
            assert_eq!(super::pool_bytes_len(), 1);

            let reused = crate::Value::bytes_from_slice(&[b'r'; 48]);
            assert_eq!(super::pool_bytes_len(), 0);
            let crate::ValueKind::Bytes(rc) = reused.kind() else {
                panic!("expected bytes");
            };
            assert_eq!(rc.as_slice(), &[b'r'; 48]);
            let weak = crate::WeakValueCache::new(&reused).expect("bytes is opaque-cacheable");
            drop(reused);
            // Live WeakOpaqueSlot (`slot.weak > 1`) vetoes recycling cleanly.
            assert_eq!(super::pool_bytes_len(), 0);
            assert!(weak.upgrade().is_none());

            // Oversized bytes (> 128 B) are never parked in POOL_BYTES.
            let big = crate::Value::bytes_from_slice(&[b'x'; 256]);
            drop(big);
            assert_eq!(super::pool_bytes_len(), 0);

            // Pool capacity bound is strictly enforced.
            let batch: Vec<crate::Value> = (0..super::POOL_BYTES_CAP + 6)
                .map(|i| {
                    let mut buf = [b'a'; 40];
                    buf[0] = i as u8;
                    crate::Value::bytes_from_slice(&buf)
                })
                .collect();
            drop(batch);
            assert_eq!(super::pool_bytes_len(), super::POOL_BYTES_CAP);
        })
        .join()
        .expect("bytes pool test thread");
    }

    #[test]
    fn set_pool_recycles_bounds_capacity_and_tracks_gc_lazily() {
        std::thread::spawn(|| {
            assert_eq!(super::pool_set_len(), 0);
            let tracked_before = crate::gc_tracked_count();

            // Pure-primitive set is NOT linked into the GC tracked set.
            let s = crate::Value::set_empty();
            s.set_add(crate::PyKey::Int(1)).unwrap();
            s.set_add(crate::PyKey::str_from("alpha")).unwrap();
            assert_eq!(crate::gc_tracked_count(), tracked_before);

            let alias = s.clone();
            drop(s);
            assert_eq!(super::pool_set_len(), 0);
            drop(alias);
            assert_eq!(super::pool_set_len(), 1);

            // Reused set gets a fresh obj_id and empty entries.
            let reused = crate::Value::set_empty();
            assert_eq!(super::pool_set_len(), 0);
            assert_eq!(crate::gc_tracked_count(), tracked_before);
            assert_eq!(reused.set_with(|items| items.len()), Some(0));

            // Inserting a PyKey::Object lazily tracks the set in GC.
            let payload = crate::Value::list_empty();
            let tracked_with_payload = crate::gc_tracked_count();
            reused
                .set_add(crate::PyKey::Object {
                    hash: 123,
                    value: payload.clone(),
                })
                .unwrap();
            assert_eq!(crate::gc_tracked_count(), tracked_with_payload + 1);
            drop(reused);
            // Recycling untracks from GC and drops the element cleanly.
            assert_eq!(crate::gc_tracked_count(), tracked_with_payload);
            assert_eq!(payload.refcount(), 1);
            assert_eq!(super::pool_set_len(), 1);

            // Pool capacity bound is strictly enforced.
            while super::pool_set_take().is_some() {}
            let batch: Vec<crate::Value> = (0..super::POOL_SET_CAP + 4)
                .map(|_| crate::Value::set_empty())
                .collect();
            drop(batch);
            assert_eq!(super::pool_set_len(), super::POOL_SET_CAP);
            drop(payload);
        })
        .join()
        .expect("set pool test thread");
    }

    #[test]
    fn string_ascii_byte_and_str_key_hashes_are_bit_and_hash_consistent() {
        use std::hash::{BuildHasher, Hash};

        for b in 0u8..128 {
            let fast = crate::Value::string_ascii_byte(b);
            let buf = [b];
            let s = std::str::from_utf8(&buf).unwrap();
            let slow = crate::Value::string(s);
            assert_eq!(fast.as_str(), Some(s));
            assert!(fast.is_identical_to(&slow));
            assert_eq!(
                crate::PyKeyHasher.hash_one(crate::PyKey::Str(fast.clone())),
                crate::PyKeyHasher.hash_one(crate::PyKey::Str(slow.clone()))
            );
        }

        let samples = [
            "",
            "a",
            "ab",
            "abc",
            "abcd",
            "alpha",
            "beta",
            "gamma",
            "delta",
            "abcdef",
            "longer_heap_string_key",
            "é",
            "あ",
            "🎉",
            "あいう",
        ];
        for s in samples {
            let val = crate::Value::string(s);
            let pykey = crate::PyKey::Str(val.clone());
            let vref = crate::ValueKeyRef::try_new(&val).expect("str is pure key");
            let skey = crate::StrKey(s);

            let h_pykey = crate::PyKeyHasher.hash_one(&pykey);
            let h_vref = crate::PyKeyHasher.hash_one(vref);
            let h_skey = crate::PyKeyHasher.hash_one(&skey);
            let h_fn = crate::PyKeyHasher::hash_str(s);
            assert_eq!(h_pykey, h_vref, "PyKey::Str vs ValueKeyRef for {s:?}");
            assert_eq!(h_pykey, h_skey, "PyKey::Str vs StrKey for {s:?}");
            assert_eq!(h_pykey, h_fn, "PyKey::Str vs hash_str for {s:?}");

            assert!(indexmap::Equivalent::equivalent(&vref, &pykey));
            assert!(indexmap::Equivalent::equivalent(&skey, &pykey));

            // Also verify with std DefaultHasher so non-FxHasher consumers agree.
            let mut h1 = std::collections::hash_map::DefaultHasher::new();
            let mut h2 = std::collections::hash_map::DefaultHasher::new();
            let mut h3 = std::collections::hash_map::DefaultHasher::new();
            pykey.hash(&mut h1);
            vref.hash(&mut h2);
            skey.hash(&mut h3);
            assert_eq!(
                std::hash::Hasher::finish(&h1),
                std::hash::Hasher::finish(&h2)
            );
            assert_eq!(
                std::hash::Hasher::finish(&h1),
                std::hash::Hasher::finish(&h3)
            );
        }
    }

    #[test]
    fn user_function_pool_recycles_resets_all_fields_and_respects_vetoes_and_gc() {
        use std::rc::Rc;

        std::thread::spawn(|| {
            assert_eq!(super::pool_user_function_len(), 0);
            let tracked_before = crate::gc_tracked_count();

            let user_env = crate::Environment::new(None);
            let cold_meta = Rc::new(crate::FnColdMeta::empty("f", "outer.<locals>.f"));
            let param_binds = Rc::new(vec![crate::ParamBind::Reg(0)]);
            let code_payload: Rc<dyn std::any::Any> = Rc::new(999_u64);
            let default_obj = crate::Value::list_empty();
            let doc_obj = crate::Value::string("docstring");
            let mod_obj = crate::Value::string("my_mod");
            let builtins_obj = crate::Value::dict_empty_pooled();
            let cells: smallvec::SmallVec<[crate::CellSlot; 2]> = smallvec::smallvec![
                crate::CellSlot::new(crate::Value::int(1)),
                crate::CellSlot::new(crate::Value::int(2)),
                crate::CellSlot::new(crate::Value::int(3)),
            ];
            let tracked_with_aux = crate::gc_tracked_count();

            let f1 = crate::Value::user_function_regular_pooled(
                Rc::clone(&cold_meta),
                mod_obj.clone(),
                doc_obj.clone(),
                crate::UserFunctionAnnotations::Materialized(crate::Value::dict_empty_pooled()),
                crate::UserFunctionParams::with_meta_and_defaults(
                    Rc::from([]),
                    crate::UserFunctionDefaults::from_slice(std::slice::from_ref(&default_obj)),
                ),
                Rc::clone(&param_binds),
                1,
                1,
                Some(0),
                Rc::clone(&user_env),
                cells,
                true,
                Some(Rc::clone(&code_payload)),
                Some(builtins_obj.clone()),
            );
            assert_eq!(crate::gc_tracked_count(), tracked_with_aux + 1);
            let f1_id = {
                let crate::ValueKind::UserFunction(rc) = f1.kind() else {
                    panic!("expected UserFunction");
                };
                rc.set_user_name("mutated".to_string());
                rc.set_user_qualname("mutated_q".to_string());
                rc.set_defaults_override(crate::Value::tuple_from_slice(&[crate::Value::int(42)]));
                rc.set_kwdefaults_override(crate::Value::dict_empty_pooled());
                *rc.attrs.borrow_mut() = Some(Rc::new(std::cell::RefCell::new(
                    crate::Value::dict_empty_pooled(),
                )));
                rc.iterable_coroutine.set(true);
                rc.code_rebound.set(true);
                rc.id
            };

            // Live alias prevents parking.
            let alias = f1.clone();
            drop(f1);
            assert_eq!(super::pool_user_function_len(), 0);
            drop(alias);

            // Parked: untracked from GC, zero retention of env/code/cold_meta/defaults/builtins.
            assert_eq!(super::pool_user_function_len(), 1);
            assert_eq!(crate::gc_tracked_count(), tracked_with_aux);
            assert_eq!(Rc::strong_count(&user_env), 1);
            assert_eq!(Rc::strong_count(&cold_meta), 1);
            assert_eq!(Rc::strong_count(&param_binds), 1);
            assert_eq!(Rc::strong_count(&code_payload), 1);
            assert_eq!(default_obj.refcount(), 1);
            assert_eq!(builtins_obj.refcount(), 1);

            // Reuse pops from pool, assigns a fresh monotonic fn id, and leaves zero stale state.
            let f2 = crate::Value::user_function_regular_pooled(
                Rc::clone(&cold_meta),
                crate::Value::string("__main__"),
                crate::Value::none(),
                crate::UserFunctionAnnotations::Empty,
                crate::UserFunctionParams::empty(),
                Rc::clone(&param_binds),
                0,
                crate::UserFunction::TRAMPOLINE_INELIGIBLE,
                None,
                Rc::clone(&user_env),
                smallvec::SmallVec::new(),
                false,
                None,
                None,
            );
            assert_eq!(super::pool_user_function_len(), 0);
            assert_eq!(crate::gc_tracked_count(), tracked_with_aux + 1);
            let f2_rc = {
                let crate::ValueKind::UserFunction(rc) = f2.kind() else {
                    panic!("expected UserFunction");
                };
                assert!(rc.id > f1_id, "recycled function must get a fresh fn id");
                assert_eq!(rc.effective_name(), "f");
                assert_eq!(rc.effective_qualname(), "outer.<locals>.f");
                assert!(rc.name_overrides.borrow().is_none());
                assert!(rc.attrs.borrow().is_none());
                assert!(rc.defaults_override.borrow().is_none());
                assert!(matches!(
                    *rc.annotations.borrow(),
                    crate::UserFunctionAnnotations::Empty
                ));
                assert!(rc.params.defaults.is_empty());
                assert!(rc.closure_cells.is_empty());
                assert!(!rc.closure_cells.spilled());
                assert!(!rc.is_memo_pure.get());
                assert!(!rc.iterable_coroutine.get());
                assert!(!rc.code_rebound.get());
                assert!(rc.precompiled_code.is_none());
                assert!(rc.wrapped_func.is_none());
                assert!(rc.builtins_override().is_none());
                Rc::clone(rc)
            };

            // Live `Weak<UserFunction>` vetoes recycling cleanly.
            let weak = Rc::downgrade(&f2_rc);
            drop(f2_rc);
            drop(f2);
            assert_eq!(super::pool_user_function_len(), 0);
            assert!(weak.upgrade().is_none());

            // Live `WeakOpaqueSlot` (`WeakValueCache`) vetoes recycling cleanly.
            let f3 = crate::Value::user_function_regular_pooled(
                Rc::clone(&cold_meta),
                crate::Value::none(),
                crate::Value::none(),
                crate::UserFunctionAnnotations::Empty,
                crate::UserFunctionParams::empty(),
                Rc::clone(&param_binds),
                0,
                crate::UserFunction::TRAMPOLINE_INELIGIBLE,
                None,
                Rc::clone(&user_env),
                smallvec::SmallVec::new(),
                false,
                None,
                None,
            );
            let weak_slot = crate::WeakValueCache::new(&f3).expect("function is opaque-cacheable");
            drop(f3);
            assert_eq!(super::pool_user_function_len(), 0);
            assert!(weak_slot.upgrade().is_none());

            // Pool capacity bound is strictly enforced.
            let batch: Vec<crate::Value> = (0..super::POOL_USER_FUNCTION_CAP + 4)
                .map(|_| {
                    crate::Value::user_function_regular_pooled(
                        Rc::clone(&cold_meta),
                        crate::Value::none(),
                        crate::Value::none(),
                        crate::UserFunctionAnnotations::Empty,
                        crate::UserFunctionParams::empty(),
                        Rc::clone(&param_binds),
                        0,
                        crate::UserFunction::TRAMPOLINE_INELIGIBLE,
                        None,
                        Rc::clone(&user_env),
                        smallvec::SmallVec::new(),
                        false,
                        None,
                        None,
                    )
                })
                .collect();
            drop(batch);
            assert_eq!(
                super::pool_user_function_len(),
                super::POOL_USER_FUNCTION_CAP
            );
            drop((default_obj, doc_obj, mod_obj, builtins_obj));
            assert_eq!(crate::gc_tracked_count(), tracked_before);
        })
        .join()
        .expect("user_function pool test thread");
    }

    #[test]
    fn user_function_dropped_during_tls_teardown_does_not_reinit_home_tls() {
        use std::cell::RefCell;
        use std::rc::Rc;

        crate::gil_local! {
            static TEARDOWN_FN_HOLDER: RefCell<Option<crate::Value>> = const { RefCell::new(None) };
        }

        // Spawn a fresh thread where `DUMMY_POOL_FN` is never initialized before
        // `HotTlsOwner::drop` tears down `TEARDOWN_FN_HOLDER`.
        std::thread::spawn(|| {
            let user_env = crate::Environment::new(None);
            let cold_meta = Rc::new(crate::FnColdMeta::empty("teardown", "teardown"));
            let param_binds = Rc::new(Vec::new());
            let f = crate::Value::user_function_regular_pooled(
                cold_meta,
                crate::Value::none(),
                crate::Value::none(),
                crate::UserFunctionAnnotations::Empty,
                crate::UserFunctionParams::empty(),
                param_binds,
                0,
                crate::UserFunction::TRAMPOLINE_INELIGIBLE,
                None,
                user_env,
                smallvec::SmallVec::new(),
                false,
                None,
                None,
            );
            TEARDOWN_FN_HOLDER.with(|slot| {
                *slot.borrow_mut() = Some(f);
            });
        })
        .join()
        .expect("thread teardown dropping UserFunction must not panic");
    }

    #[test]
    fn bound_method_from_value_shares_receiver_slot_and_preserves_refcount_weakref_and_finalizer() {
        use std::cell::RefCell;
        use std::rc::Rc;

        std::thread::spawn(|| {
            let mut cls_attrs = indexmap::IndexMap::new();
            cls_attrs.insert("__del__".to_string(), crate::Value::none());
            let cls = Rc::new(RefCell::new(crate::PyClass::new(
                "FinalizableMethodOwner",
                "FinalizableMethodOwner",
                None,
                cls_attrs,
            )));
            crate::arm_finalizers();

            let func = crate::UserFunction::new_regular_pooled(
                Rc::new(crate::FnColdMeta::empty("m", "FinalizableMethodOwner.m")),
                crate::Value::none(),
                crate::Value::none(),
                crate::UserFunctionAnnotations::Empty,
                crate::UserFunctionParams::empty(),
                Rc::new(Vec::new()),
                0,
                crate::UserFunction::TRAMPOLINE_INELIGIBLE,
                None,
                crate::Environment::new(None),
                smallvec::SmallVec::new(),
                false,
                None,
                None,
            );

            let (inst, _) = crate::Value::py_instance_plain_tracked(Rc::clone(&cls));
            assert_eq!(inst.refcount(), 1);
            let (weak_inst, _addr) =
                crate::WeakTarget::downgrade_value(&inst).expect("instance supports weakref");

            // `bound_method_from_value` allocates only 1 OpaqueSlot (for BoundMethod itself),
            // cloning `inst`'s slot directly without allocating a second receiver slot.
            let allocs_before = super::pool_opaque_alloc_count();
            let bm = crate::Value::bound_method_from_value(Rc::clone(&func), inst.clone());
            assert_eq!(super::pool_opaque_alloc_count(), allocs_before + 1);
            assert_eq!(inst.refcount(), 2);

            {
                let (bm_fn, bm_recv) = bm.bound_method_parts().expect("bound method parts");
                assert!(Rc::ptr_eq(bm_fn, &func));
                assert!(bm_recv.is_identical_to(&inst));
                let allocs_clone_before = super::pool_opaque_alloc_count();
                let cloned_self = bm_recv.clone();
                assert_eq!(super::pool_opaque_alloc_count(), allocs_clone_before);
                assert_eq!(inst.refcount(), 3);
                drop(cloned_self);
            }
            assert_eq!(inst.refcount(), 2);

            // `ValueKind::BoundMethod` continues exposing the exact same `Rc<RefCell<PyInstance>>`.
            if let crate::ValueKind::BoundMethod { function, receiver } = bm.kind() {
                assert!(Rc::ptr_eq(function, &func));
                assert!(Rc::ptr_eq(receiver, inst.as_py_instance_rc().unwrap()));
            } else {
                panic!("expected ValueKind::BoundMethod");
            }

            // Dropping `bm` while `inst` is still alive must NOT queue a finalizer.
            let bm2 = crate::Value::bound_method_from_value(Rc::clone(&func), inst.clone());
            assert_eq!(inst.refcount(), 3);
            drop(bm2);
            assert_eq!(inst.refcount(), 2);
            assert!(!crate::has_pending_finalizers());
            assert!(weak_inst.upgrade().is_some());

            // Dropping `inst` leaves `bm` as the sole strong owner; weakref stays alive.
            drop(inst);
            assert!(!crate::has_pending_finalizers());
            assert!(weak_inst.upgrade().is_some());

            // Dropping `bm` releases the last reference to the instance and queues `__del__`.
            drop(bm);
            assert!(crate::has_pending_finalizers());
            let pending = crate::take_pending_finalizers();
            assert_eq!(pending.len(), 1);
            assert!(weak_inst.upgrade().is_some());
            drop(pending);
            assert!(weak_inst.upgrade().is_none());
        })
        .join()
        .expect("bound_method_from_value lifecycle test thread");
    }

    #[test]
    fn exception_pool_recycle_tracks_standard_shapes_and_falls_back_on_custom_slots() {
        use std::cell::RefCell;
        use std::rc::Rc;

        std::thread::spawn(|| {
            let cls = Rc::new(RefCell::new(crate::PyClass::new(
                "Exc",
                "Exc",
                None,
                indexmap::IndexMap::new(),
            )));

            // 1. Standard BaseException shape recycles repeatedly via fast path.
            let (e1, _) = crate::Value::py_instance_exc_base_pooled(
                Rc::clone(&cls),
                crate::Value::empty_tuple(),
                2,
            );
            drop(e1);
            assert_eq!(super::pool_instance_exc_len(), 1);

            let (e2, _) = crate::Value::py_instance_exc_base_pooled(
                Rc::clone(&cls),
                crate::Value::tuple_from_slice(&[crate::Value::int(1)]),
                2,
            );
            assert_eq!(super::pool_instance_exc_len(), 0);
            // Adding inline attrs leaves native_slots shape intact and clears on recycle.
            e2.as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .insert("custom", crate::Value::int(99));
            drop(e2);
            assert_eq!(super::pool_instance_exc_len(), 1);

            // 2. Adding a custom native slot clears shape tag and falls back to truncating to 2 slots.
            let (e3, _) = crate::Value::py_instance_exc_base_pooled(
                Rc::clone(&cls),
                crate::Value::empty_tuple(),
                2,
            );
            assert_eq!(super::pool_instance_exc_len(), 0);
            e3.as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .insert_slot("__notes__", crate::Value::list_empty());
            drop(e3);
            assert_eq!(super::pool_instance_exc_len(), 1);

            let (e4, _) = crate::Value::py_instance_exc_base_pooled(
                Rc::clone(&cls),
                crate::Value::empty_tuple(),
                2,
            );
            {
                let rc = e4.as_py_instance_rc().unwrap();
                let inst = rc.borrow();
                assert_eq!(inst.attrs.slot_len(), 2);
                assert!(inst.attrs.get_slot("__notes__").is_none());
            }
            // Removing a core slot clears shape tag and discards instead of corrupting POOL_INSTANCE_EXC.
            e4.as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .shift_remove_slot("__traceback__");
            drop(e4);
            assert_eq!(super::pool_instance_exc_len(), 0);

            // 3. StopIteration shape recycles cleanly both directly and with extra slots.
            let (s1, _) = crate::Value::py_instance_exc_stop_iter_pooled(
                Rc::clone(&cls),
                crate::Value::empty_tuple(),
                crate::Value::int(7),
            );
            drop(s1);
            assert_eq!(super::pool_instance_stop_iter_len(), 1);

            let (s2, _) = crate::Value::py_instance_exc_stop_iter_pooled(
                Rc::clone(&cls),
                crate::Value::empty_tuple(),
                crate::Value::none(),
            );
            assert_eq!(super::pool_instance_stop_iter_len(), 0);
            s2.as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .insert_slot("__cause__", crate::Value::none());
            drop(s2);
            assert_eq!(super::pool_instance_stop_iter_len(), 1);

            let (s3, _) = crate::Value::py_instance_exc_stop_iter_pooled(
                Rc::clone(&cls),
                crate::Value::empty_tuple(),
                crate::Value::int(11),
            );
            {
                let rc = s3.as_py_instance_rc().unwrap();
                let inst = rc.borrow();
                assert_eq!(inst.attrs.slot_len(), 3);
                assert!(inst.attrs.get_slot("__cause__").is_none());
                assert_eq!(
                    inst.attrs
                        .get_slot("value")
                        .and_then(crate::Value::as_inline_int),
                    Some(11)
                );
            }
            drop(s3);
            assert_eq!(super::pool_instance_stop_iter_len(), 1);
        })
        .join()
        .expect("exception shape recycle test thread");
    }

    #[test]
    fn trash_clear_empties_scalar_vec_synchronously_at_trash_limit_and_defers_drop_items() {
        std::thread::spawn(|| {
            let _guards: Vec<_> = (0..super::TRASH_LIMIT)
                .map(|_| super::trash_enter().expect("below trash limit"))
                .collect();

            // Scalar-only list must clear and recycle synchronously even at TRASH_LIMIT,
            // retaining its small buffer and never exposing stale elements on reuse.
            let scalars = crate::Value::list_build_with(4, |v| {
                v.push(crate::Value::int(10));
                v.push(crate::Value::bool_(true));
                v.push(crate::Value::none());
                v.push(crate::Value::string("hi")); // SSO inline string
            });
            drop(scalars);
            assert_eq!(
                super::pool_list_len(),
                1,
                "scalar list should park in pool without waiting for trash drain"
            );
            let reused = crate::Value::list_empty();
            assert_eq!(super::pool_list_len(), 0);
            assert_eq!(reused.list_with(|v| v.len()).unwrap(), 0);
            let cap = reused.list_with(|v| v.capacity()).unwrap();
            assert!(
                (4..=super::POOL_LIST_MAX_CAP).contains(&cap),
                "expected retained scalar buffer cap in 4..={}, got {cap}",
                super::POOL_LIST_MAX_CAP
            );
            drop(reused);
            assert_eq!(super::pool_list_len(), 1);

            // List containing a drop-needing child MUST still defer at TRASH_LIMIT.
            let child = crate::Value::list_empty();
            let outer = crate::Value::list(vec![child.clone()]);
            assert_eq!(child.refcount(), 2);
            drop(outer);
            assert_eq!(
                child.refcount(),
                2,
                "container holding drop-needing child must defer teardown at TRASH_LIMIT"
            );
            drop(_guards);
            assert_eq!(child.refcount(), 1);
        })
        .join()
        .expect("trash_clear scalar/drop test thread");
    }

    #[test]
    fn leaf_and_scalar_opaques_skip_trash_at_limit_while_recursive_opaques_defer() {
        use std::cell::RefCell;
        use std::rc::Rc;

        static UNTRACED_OPS: crate::InlineNativeStateOps = crate::InlineNativeStateOps {
            is_internal_storage: false,
            copy_storage: None,
            loop_step: None,
            loop_step_next_name: None,
            loop_step_admits_class: None,
            gc_traverse: None,
            gc_clear: None,
            recycle: None,
        };
        fn dummy_gc_traverse(
            _cell: &crate::InlineOpsStateRc,
            _visitor: &mut crate::GcVisitor<'_>,
        ) -> crate::GcTraverse {
            crate::GcTraverse::Complete
        }
        static TRACED_OPS: crate::InlineNativeStateOps = crate::InlineNativeStateOps {
            is_internal_storage: false,
            copy_storage: None,
            loop_step: None,
            loop_step_next_name: None,
            loop_step_admits_class: None,
            gc_traverse: Some(dummy_gc_traverse),
            gc_clear: None,
            recycle: None,
        };

        std::thread::spawn(|| {
            let trash_q_len = || super::TRASH_QUEUE.with(|q| q.borrow().len());
            let cls = Rc::new(RefCell::new(crate::PyClass::new(
                "SharedLeaf",
                "SharedLeaf",
                None,
                indexmap::IndexMap::new(),
            )));
            let args_key = crate::intern_attr_key("args");
            let tb_key = crate::intern_attr_key("__traceback__");

            let guards: Vec<_> = (0..super::TRASH_LIMIT)
                .map(|_| super::trash_enter().expect("below trash limit"))
                .collect();
            assert_eq!(trash_q_len(), 0);

            // Leaf / no-drop opaques must recycle or drop synchronously at TRASH_LIMIT.
            let b = crate::Value::bytes_from_slice(&[b'a'; 40]);
            drop(b);
            assert_eq!(super::pool_bytes_len(), 1, "Bytes must skip trash_enter");
            assert_eq!(trash_q_len(), 0);

            let big = num_bigint::BigInt::from(1u128 << 100);
            let bi = crate::Value::bigint(big.clone());
            drop(bi);
            assert_eq!(trash_q_len(), 0, "PyBigInt must skip trash_enter");

            let br = crate::Value::range_big(big.clone(), big + 10, num_bigint::BigInt::from(1));
            drop(br);
            assert_eq!(trash_q_len(), 0, "BigRange must skip trash_enter");

            let t1 = crate::Value::tuple_from_slice(&[crate::Value::int(1)]);
            let t2 = crate::Value::tuple_from_slice(&[crate::Value::int(1), crate::Value::none()]);
            let t3 = crate::Value::tuple_from_slice(&[
                crate::Value::int(1),
                crate::Value::bool_(true),
                crate::Value::string("ab"),
            ]);
            drop((t1, t2, t3));
            assert_eq!(
                trash_q_len(),
                0,
                "scalar SmallTuple1/2/3 must skip trash_enter"
            );

            let d_scalar = crate::Value::dict_from_inline_int_pairs(&[
                crate::Value::int(1),
                crate::Value::int(2),
            ]);
            drop(d_scalar);
            assert_eq!(
                super::pool_dict_len(),
                1,
                "scalar Dict must skip trash_enter"
            );
            assert_eq!(trash_q_len(), 0);

            let s_scalar = crate::Value::set_empty();
            s_scalar.set_add(crate::PyKey::Int(1)).unwrap();
            s_scalar.set_add(crate::PyKey::str_from("ab")).unwrap();
            drop(s_scalar);
            assert_eq!(super::pool_set_len(), 1, "scalar Set must skip trash_enter");
            assert_eq!(trash_q_len(), 0);

            let (inst_plain, _) = crate::Value::py_instance_plain_tracked(Rc::clone(&cls));
            inst_plain
                .as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .insert("x", crate::Value::int(1));
            drop(inst_plain);
            assert_eq!(
                super::pool_instance_plain_len(),
                1,
                "plain scalar PyInstance must skip trash_enter"
            );
            assert_eq!(trash_q_len(), 0);

            let (exc_scalar, _) = crate::Value::py_instance_exc_base_tracked(
                Rc::clone(&cls),
                &args_key,
                &tb_key,
                crate::Value::tuple_from_slice(&[crate::Value::int(7)]),
                2,
            );
            drop(exc_scalar);
            assert_eq!(
                super::pool_instance_exc_len(),
                1,
                "scalar-tuple exception PyInstance must skip trash_enter"
            );
            assert_eq!(trash_q_len(), 0);

            let (inst_untraced, _) = crate::Value::py_instance_aux_tracked(Rc::clone(&cls));
            let untraced_cell: crate::InlineOpsStateRc =
                Rc::new(crate::InlineOpsCell::new(&UNTRACED_OPS, 42_u64));
            inst_untraced
                .as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .set_native_state_inline_ops(untraced_cell);
            drop(inst_untraced);
            assert_eq!(
                super::pool_instance_aux_len(),
                1,
                "untraced InlineOps PyInstance must skip trash_enter"
            );
            assert_eq!(trash_q_len(), 0);

            // Drain pools so deferral assertions below start cleanly.
            while super::pool_dict_take().is_some() {}
            while super::pool_set_take().is_some() {}
            while super::pool_instance_take_plain().is_some() {}
            while super::pool_instance_take_exc().is_some() {}
            while super::pool_instance_take_aux().is_some() {}
            // Recursive / drop-needing opaques MUST still defer at TRASH_LIMIT.
            let child = crate::Value::list_empty();

            let tuples = [
                (
                    "SmallTuple1",
                    crate::Value::tuple_from_slice(std::slice::from_ref(&child)),
                ),
                (
                    "SmallTuple2[0]",
                    crate::Value::tuple_from_slice(&[child.clone(), crate::Value::int(1)]),
                ),
                (
                    "SmallTuple2[1]",
                    crate::Value::tuple_from_slice(&[crate::Value::int(1), child.clone()]),
                ),
                (
                    "SmallTuple3[0]",
                    crate::Value::tuple_from_slice(&[
                        child.clone(),
                        crate::Value::int(1),
                        crate::Value::int(2),
                    ]),
                ),
                (
                    "SmallTuple3[1]",
                    crate::Value::tuple_from_slice(&[
                        crate::Value::int(1),
                        child.clone(),
                        crate::Value::int(2),
                    ]),
                ),
                (
                    "SmallTuple3[2]",
                    crate::Value::tuple_from_slice(&[
                        crate::Value::int(1),
                        crate::Value::int(2),
                        child.clone(),
                    ]),
                ),
            ];
            for (label, tup) in tuples {
                let before = child.refcount();
                drop(tup);
                assert_eq!(
                    child.refcount(),
                    before,
                    "{label} must defer at TRASH_LIMIT"
                );
            }

            let d_val =
                crate::Value::dict_from_inline_int_pairs(&[crate::Value::int(1), child.clone()]);
            let before = child.refcount();
            drop(d_val);
            assert_eq!(child.refcount(), before, "Dict value must defer");

            let d_obj_key = crate::Value::dict(crate::PyDict::default());
            d_obj_key
                .dict_insert(
                    crate::PyKey::Object {
                        hash: 1,
                        value: child.clone(),
                    },
                    crate::Value::int(1),
                )
                .unwrap();
            let before = child.refcount();
            drop(d_obj_key);
            assert_eq!(child.refcount(), before, "Dict Object key must defer");

            let d_heap_str_key = crate::Value::dict(crate::PyDict::default());
            d_heap_str_key
                .dict_insert(
                    crate::PyKey::Str(crate::Value::string("longer_heap_string_key")),
                    crate::Value::int(1),
                )
                .unwrap();
            let q_before = trash_q_len();
            drop(d_heap_str_key);
            assert_eq!(trash_q_len(), q_before + 1, "Dict heap str key must defer");

            let s_obj_key = crate::Value::set_empty();
            s_obj_key
                .set_add(crate::PyKey::Object {
                    hash: 1,
                    value: child.clone(),
                })
                .unwrap();
            let before = child.refcount();
            drop(s_obj_key);
            assert_eq!(child.refcount(), before, "Set Object key must defer");

            let s_heap_str = crate::Value::set_empty();
            s_heap_str
                .set_add(crate::PyKey::Str(crate::Value::string(
                    "longer_heap_string_key",
                )))
                .unwrap();
            let q_before = trash_q_len();
            drop(s_heap_str);
            assert_eq!(trash_q_len(), q_before + 1, "Set heap str key must defer");

            let (inst_entry, _) = crate::Value::py_instance_plain_tracked(Rc::clone(&cls));
            inst_entry
                .as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .insert("x", child.clone());
            let before = child.refcount();
            drop(inst_entry);
            assert_eq!(child.refcount(), before, "PyInstance entry must defer");

            let (inst_dict_ref, _) = crate::Value::py_instance_plain_tracked(Rc::clone(&cls));
            inst_dict_ref
                .as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .set_dict_ref(child.clone());
            let before = child.refcount();
            drop(inst_dict_ref);
            assert_eq!(child.refcount(), before, "PyInstance dict_ref must defer");

            let (inst_bdata, _) = crate::Value::py_instance_aux_tracked(Rc::clone(&cls));
            inst_bdata
                .as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .set_builtin_data(child.clone());
            let before = child.refcount();
            drop(inst_bdata);
            assert_eq!(
                child.refcount(),
                before,
                "PyInstance builtin_data must defer"
            );

            let (inst_member, _) = crate::Value::py_instance_aux_tracked(Rc::clone(&cls));
            inst_member
                .as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .insert_member_slot(crate::MemberSlotId::fresh(), child.clone());
            let before = child.refcount();
            drop(inst_member);
            assert_eq!(
                child.refcount(),
                before,
                "PyInstance member_slot must defer"
            );

            let (inst_exc_child, _) = crate::Value::py_instance_exc_base_tracked(
                Rc::clone(&cls),
                &args_key,
                &tb_key,
                crate::Value::tuple_from_slice(std::slice::from_ref(&child)),
                2,
            );
            let before = child.refcount();
            drop(inst_exc_child);
            assert_eq!(
                super::pool_instance_exc_len(),
                0,
                "PyInstance with drop-needing native_slots must defer before recycling"
            );
            assert_eq!(
                child.refcount(),
                before,
                "PyInstance native_slots must defer"
            );

            let (inst_builtin_state, _) = crate::Value::py_instance_aux_tracked(Rc::clone(&cls));
            inst_builtin_state
                .as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .set_native_state(child.clone());
            let before = child.refcount();
            drop(inst_builtin_state);
            assert_eq!(
                child.refcount(),
                before,
                "PyInstance Builtin native_state must defer"
            );

            let inline_state: Rc<RefCell<dyn std::any::Any>> = Rc::new(RefCell::new(7_u64));
            let (inst_inline_state, _) = crate::Value::py_instance_aux_tracked(Rc::clone(&cls));
            inst_inline_state
                .as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .set_native_state_inline(Rc::clone(&inline_state));
            drop(inst_inline_state);
            assert_eq!(
                Rc::strong_count(&inline_state),
                2,
                "PyInstance Inline native_state must defer"
            );

            let traced_cell: crate::InlineOpsStateRc =
                Rc::new(crate::InlineOpsCell::new(&TRACED_OPS, 9_u64));
            let (inst_traced, _) = crate::Value::py_instance_aux_tracked(Rc::clone(&cls));
            inst_traced
                .as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .set_native_state_inline_ops(Rc::clone(&traced_cell));
            drop(inst_traced);
            assert_eq!(
                Rc::strong_count(&traced_cell),
                2,
                "PyInstance traced InlineOps must defer"
            );

            let mut sole_attrs = indexmap::IndexMap::new();
            sole_attrs.insert("hold".to_string(), child.clone());
            let sole_cls = Rc::new(RefCell::new(crate::PyClass::new(
                "Sole", "Sole", None, sole_attrs,
            )));
            let (inst_sole_cls, _) = crate::Value::py_instance_plain_tracked(sole_cls);
            let before = child.refcount();
            drop(inst_sole_cls);
            assert_eq!(
                child.refcount(),
                before,
                "PyInstance with sole-owned class must defer"
            );

            // Releasing the trash guards drains all deferred payloads cleanly.
            drop(guards);
            assert_eq!(trash_q_len(), 0);
            assert_eq!(child.refcount(), 1);
            assert_eq!(Rc::strong_count(&inline_state), 1);
            assert_eq!(Rc::strong_count(&traced_cell), 1);

            // Below TRASH_LIMIT, containers with drop children must still
            // recycle through `*_recycle_with_trash -> *_recycle_unguarded`.
            while super::pool_dict_take().is_some() {}
            while super::pool_set_take().is_some() {}
            while super::pool_instance_take_plain().is_some() {}
            while super::pool_instance_take_exc().is_some() {}

            let d_recycle =
                crate::Value::dict_from_inline_int_pairs(&[crate::Value::int(1), child.clone()]);
            drop(d_recycle);
            assert_eq!(super::pool_dict_len(), 1);

            let s_recycle = crate::Value::set_empty();
            s_recycle
                .set_add(crate::PyKey::Object {
                    hash: 1,
                    value: child.clone(),
                })
                .unwrap();
            drop(s_recycle);
            assert_eq!(super::pool_set_len(), 1);

            let (plain_recycle, _) = crate::Value::py_instance_plain_tracked(Rc::clone(&cls));
            plain_recycle
                .as_py_instance_rc()
                .unwrap()
                .borrow_mut()
                .attrs
                .insert("x", child.clone());
            drop(plain_recycle);
            assert_eq!(super::pool_instance_plain_len(), 1);

            let (exc_recycle, _) = crate::Value::py_instance_exc_base_tracked(
                Rc::clone(&cls),
                &args_key,
                &tb_key,
                crate::Value::tuple_from_slice(std::slice::from_ref(&child)),
                2,
            );
            drop(exc_recycle);
            assert_eq!(super::pool_instance_exc_len(), 1);
            assert_eq!(child.refcount(), 1);
        })
        .join()
        .expect("leaf/recursive opaque trash test thread");
    }

    #[test]
    fn deep_nested_1_tuple_and_exception_chain_drop_on_512k_stack() {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let cls = std::rc::Rc::new(std::cell::RefCell::new(crate::PyClass::new(
                    "Chain",
                    "Chain",
                    None,
                    indexmap::IndexMap::new(),
                )));
                let args_key = crate::intern_attr_key("args");
                let tb_key = crate::intern_attr_key("__traceback__");
                let mut t1 = crate::Value::none();
                let mut exc = crate::Value::py_instance_exc_base_tracked(
                    std::rc::Rc::clone(&cls),
                    &args_key,
                    &tb_key,
                    crate::Value::tuple_from_slice(&[crate::Value::int(0)]),
                    2,
                )
                .0;
                let mut inst = crate::Value::none();
                for _ in 0..100_000 {
                    t1 = crate::Value::tuple_from_slice(&[t1]);
                    exc = crate::Value::py_instance_exc_base_tracked(
                        std::rc::Rc::clone(&cls),
                        &args_key,
                        &tb_key,
                        crate::Value::tuple_from_slice(&[exc]),
                        2,
                    )
                    .0;
                    let (next_inst, _) =
                        crate::Value::py_instance_plain_tracked(std::rc::Rc::clone(&cls));
                    next_inst
                        .as_py_instance_rc()
                        .unwrap()
                        .borrow_mut()
                        .attrs
                        .insert("nxt", inst);
                    inst = next_inst;
                }
                drop(t1);
                drop(exc);
                drop(inst);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
