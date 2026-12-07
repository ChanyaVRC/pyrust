//! Side-slab generational tracking registry for the cyclic garbage collector
//! (U14b).
//!
//! CPython threads every GC-tracked object onto one of four doubly-linked
//! generation lists through a `PyGC_Head` prefix. PyRust keeps those lists
//! **out of line**: a per-interpreter-group slab of fixed-size [`GcEntry`]
//! records (inline in [`HotTlsState`](crate::HotTlsState)), and one immutable
//! 4-byte [`GcLink`] back-link inside each tracked container payload.
//!
//! # Invariants
//!
//! - **One entry per tracked payload.** A tracked payload's link holds the
//!   slab index of its entry; the entry records the payload's `Rc` address
//!   and the link's byte offset inside it, so `entry.addr + entry.link_off`
//!   is the address of the link that owns the entry. Untracking checks that
//!   round trip, so a link that moved (or belongs to another registry) never
//!   unlinks someone else's entry.
//! - **Untrack before free.** Every trackable payload untracks from its own
//!   `Drop` (or when it is parked for reuse), before any of its fields are
//!   released. No Python code can run between a payload's last strong
//!   reference going away and its untrack, so every entry observed by Python
//!   (`gc.get_objects`) points at a live allocation.
//! - **No strong or weak references.** The registry holds only addresses, so
//!   `Rc::get_mut` (`Value::dict_presized_with`) and the dict-body recycle
//!   (`Rc::weak_count == 0`, #3589) keep working, and memory is freed at once.
//! - **Moves re-point.** A tracked body moved out of its payload
//!   (`mem::take(&mut *rc.borrow_mut())`, instance revival) carries its link
//!   with it; tracking the payload it moves into re-points the existing entry
//!   in place. `ownership_tests.rs` keeps the set of such move sites closed.
//! - **Fail-safe on corruption.** A link whose entry does not point back at it
//!   poisons the registry: `gc.get_objects()` then stops materializing entries
//!   (debug builds also assert).
//! - **Untracks from outside the GIL are routed, not lost.** A worker thread's
//!   OS thread-locals can still hold objects of its interpreter group when the
//!   thread exits, and they are freed there after the GIL is released, when
//!   the thread's active state is its own home state (or none). Such an
//!   untrack does not round-trip in the active registry; it is queued in the
//!   [`GcRemoteInbox`] of the group the thread last held the GIL of, and that
//!   registry unlinks the entry before it next walks its generations.
//!
//! Lists are circular through four sentinel entries (slab indices `0..4`:
//! generations 0, 1, 2 and the permanent generation used by `gc.freeze()`),
//! so link index `0` doubles as the "untracked" marker.

use std::cell::{Cell, RefCell, UnsafeCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::gil_tls::{HotTlsState, PendingHookWork, peek_active_tls, try_active_tls};

/// Link value of an untracked payload (slab index 0 is the gen-0 sentinel).
const UNTRACKED: u32 = 0;

/// Link value of a live Python dict already accounted for in `count0` at
/// allocation time, but not linked into a generation list because every key
/// and value inserted so far is atomic (CPython `MAINTAIN_TRACKING` parity,
/// #3922). Slab index 1 is the gen-1 sentinel, so no tracked entry uses it.
const COUNTED_UNTRACKED: u32 = 1;

/// Link value of an uncounted (`PyDict` before `Value::dict` /
/// `dict_presized_with`) dict that has received a non-atomic entry and must be
/// linked into generation 0 (with a `count0` increment) once wrapped. Slab
/// index 2 is the gen-2 sentinel.
const UNTRACKED_NEEDS_TRACK: u32 = 2;

/// Link value of a live, already-counted dict that has received its first
/// non-atomic entry during a `RefCell` mutation borrow and must be linked into
/// generation 0 (without double-counting `count0`) as soon as the borrow ends.
/// Slab index 3 is the permanent-generation sentinel.
const COUNTED_NEEDS_TRACK: u32 = 3;

/// Bit 0 distinguishes already-counted untracked states (`1`, `3`) from
/// uncounted ones (`0`, `2`).
const COUNTED_BIT: u32 = 1;

/// Bit 1 marks pending lazy tracking (`2`, `3`).
const NEEDS_TRACK_BIT: u32 = 2;

/// Number of collectable generations (`gc.collect(0..=2)`).
pub const GC_GENERATIONS: usize = 3;

/// Index of the permanent generation (`gc.freeze()`), after the three
/// collectable generations.
pub const GC_PERMANENT_GENERATION: usize = 3;

/// Sentinel heads: generations 0, 1, 2 and permanent.
const SENTINELS: usize = 4;

/// `GcEntry::kind` of a free slab entry.
const FREE_KIND: u8 = u8::MAX;

/// CPython 3.12's default `gc.get_threshold()[0]`.
const DEFAULT_THRESHOLD0: i64 = 700;

/// The young count above which an allocation makes an automatic collection
/// due: CPython's `_PyObject_GC_Link` schedules one when
/// `count > threshold && enabled && threshold != 0`. `u32::MAX` can never be
/// exceeded, so it encodes "off"; a negative threshold is exceeded by every
/// allocation, as in CPython.
const fn automatic_trigger(enabled: bool, threshold0: i64) -> u32 {
    if !enabled || threshold0 == 0 {
        u32::MAX
    } else if threshold0 < 0 {
        0
    } else if threshold0 >= u32::MAX as i64 {
        u32::MAX
    } else {
        threshold0 as u32
    }
}

/// Back-link stored inside a trackable container payload.
///
/// `0` means untracked. The link is written when the payload is tracked and
/// cleared when it is untracked; it is never shared between payloads:
/// cloning a payload produces an untracked link, because the clone is a new
/// object.
#[repr(transparent)]
pub struct GcLink(Cell<u32>);

impl GcLink {
    /// An untracked link.
    #[inline(always)]
    pub const fn new() -> Self {
        GcLink(Cell::new(UNTRACKED))
    }

    /// An uncounted link already armed for GC tracking on wrap (`PyDict::clone`
    /// of a non-empty tracked dict).
    #[inline(always)]
    pub(crate) const fn new_pending_track() -> Self {
        GcLink(Cell::new(UNTRACKED_NEEDS_TRACK))
    }

    /// Whether the owning payload is registered in a generation list.
    #[inline(always)]
    pub fn is_tracked(&self) -> bool {
        self.0.get() >= SENTINELS as u32
    }

    /// Whether inserting a non-atomic key or value must arm lazy tracking
    /// (true only in states `UNTRACKED` and `COUNTED_UNTRACKED`).
    #[inline(always)]
    pub(crate) fn needs_atomic_check(&self) -> bool {
        self.0.get() <= COUNTED_UNTRACKED
    }

    /// Arm lazy tracking while preserving whether this dict was already
    /// counted in `count0` (`0 -> 2`, `1 -> 3`).
    #[inline(always)]
    pub(crate) fn mark_needs_track(&self) {
        let current = self.0.get();
        if current <= COUNTED_UNTRACKED {
            self.0.set(current | NEEDS_TRACK_BIT);
        }
    }

    /// Clear a pending-track arm (e.g., `PyDict::clear` before the borrow ends)
    /// without untracking an already-tracked dict or losing the counted bit.
    #[inline(always)]
    pub(crate) fn clear_pending_track(&self) {
        let current = self.0.get();
        if current < SENTINELS as u32 {
            self.0.set(current & !NEEDS_TRACK_BIT);
        }
    }

    /// Whether the owning dict was armed for lazy tracking (`2` or `3`).
    #[inline(always)]
    pub(crate) fn is_pending_track(&self) -> bool {
        let cur = self.0.get();
        cur == UNTRACKED_NEEDS_TRACK || cur == COUNTED_NEEDS_TRACK
    }

    /// Whether the owning dict is an uncounted dict armed for tracking (`2`).
    #[inline(always)]
    pub(crate) fn is_untracked_pending_track(&self) -> bool {
        self.0.get() == UNTRACKED_NEEDS_TRACK
    }

    /// Reset `UNTRACKED_NEEDS_TRACK (2)` back to `UNTRACKED (0)` right before
    /// calling `gc_track` so fresh non-atomic dict construction stays on the
    /// hot fresh-track path.
    #[inline(always)]
    pub(crate) fn clear_pending_to_untracked(&self) {
        debug_assert_eq!(self.0.get(), UNTRACKED_NEEDS_TRACK);
        self.0.set(UNTRACKED);
    }
}

impl Default for GcLink {
    #[inline(always)]
    fn default() -> Self {
        GcLink::new()
    }
}

impl Clone for GcLink {
    /// A cloned payload is a distinct object: it starts untracked.
    #[inline(always)]
    fn clone(&self) -> Self {
        GcLink::new()
    }
}

impl std::fmt::Debug for GcLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_tracked() {
            f.write_str("GcLink(tracked)")
        } else {
            f.write_str("GcLink(untracked)")
        }
    }
}

/// A [`GcLink`] that untracks its payload when the link itself is dropped.
///
/// For payload structs that cannot implement `Drop` (U14d): `PyClass` is
/// built with struct-update syntax (`..PyClass::new(..)`), which a `Drop`
/// type forbids. Declared as the struct's first field, the link is dropped
/// (and its entry unlinked) before any other field is released, so the
/// registry never names a payload that is being torn down. Replacing a whole
/// body in place (`*rc.borrow_mut() = new_body`) drops the old link at its
/// own address, which simply untracks the payload.
#[derive(Default, Clone, Debug)]
#[repr(transparent)]
pub struct GcOwnedLink(GcLink);

impl std::ops::Deref for GcOwnedLink {
    type Target = GcLink;

    #[inline(always)]
    fn deref(&self) -> &GcLink {
        &self.0
    }
}

impl Drop for GcOwnedLink {
    #[inline]
    fn drop(&mut self) {
        gc_untrack(&self.0);
    }
}

/// Kind of payload an entry points at, used to materialize a `Value`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum GcKind {
    List = 0,
    Dict = 1,
    Set = 2,
    Instance = 3,
    Function = 4,
    Generator = 5,
    /// Dynamically created classes (`class` statement, 3-argument `type()`;
    /// U14d). The link lives in `PyClass::gc`.
    Class = 6,
}

impl GcKind {
    #[inline]
    fn from_u8(raw: u8) -> Option<Self> {
        Some(match raw {
            0 => GcKind::List,
            1 => GcKind::Dict,
            2 => GcKind::Set,
            3 => GcKind::Instance,
            4 => GcKind::Function,
            5 => GcKind::Generator,
            6 => GcKind::Class,
            _ => return None,
        })
    }
}

/// A container payload type that carries a [`GcLink`].
///
/// Implemented for the `Rc` payloads of `list` ([`ListInner`](crate::ListInner)),
/// `dict` (`RefCell<PyDict>`), `set` ([`SetInner`](crate::SetInner)), instances
/// (`RefCell<PyInstance>`, link inside `InstanceAttrs`), user functions,
/// generator frames and classes (`RefCell<PyClass>`, link in `PyClass::gc`).
pub trait GcTracked {
    const KIND: GcKind;

    /// The payload's link, or `None` if it cannot be reached right now (a
    /// `RefCell` payload that is mutably borrowed is simply not tracked).
    fn gc_link(&self) -> Option<&GcLink>;
}

/// One slab record: 24 bytes.
#[derive(Clone, Copy)]
#[repr(C)]
struct GcEntry {
    /// `Rc::as_ptr` of the tracked payload; `0` for sentinels and free entries.
    addr: usize,
    prev: u32,
    /// Next entry in the generation list, or the next free entry.
    next: u32,
    /// Byte offset of the payload's [`GcLink`] from `addr`.
    link_off: u16,
    /// `GcKind as u8`, or [`FREE_KIND`].
    kind: u8,
    /// Generation index (`0..=3`).
    generation: u8,
}

const _: () = assert!(std::mem::size_of::<GcEntry>() == 24);

impl GcEntry {
    const fn sentinel(index: u32) -> Self {
        GcEntry {
            addr: 0,
            prev: index,
            next: index,
            link_off: 0,
            kind: FREE_KIND,
            generation: index as u8,
        }
    }

    const fn free(next: u32) -> Self {
        GcEntry {
            addr: 0,
            prev: 0,
            next,
            link_off: 0,
            kind: FREE_KIND,
            generation: 0,
        }
    }
}

/// Untracks a registry received from threads that did not hold its GIL, as
/// `(slab index, link address)` pairs. Shared (`Arc`) with every worker thread
/// that ran under the registry's GIL, so a worker can queue into it from its
/// thread-local destructors without touching the slab.
pub(crate) struct GcRemoteInbox {
    /// Set when `queue` may be non-empty; read without the lock.
    pending: AtomicBool,
    queue: Mutex<RemoteQueue>,
}

struct RemoteQueue {
    /// Cleared when the owning registry is torn down: nothing will drain the
    /// queue any more, so late arrivals are dropped instead of accumulating.
    open: bool,
    untracks: Vec<(u32, usize)>,
}

impl GcRemoteInbox {
    fn new() -> Self {
        GcRemoteInbox {
            pending: AtomicBool::new(false),
            queue: Mutex::new(RemoteQueue {
                open: true,
                untracks: Vec::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RemoteQueue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, index: u32, link_addr: usize) {
        let mut queue = self.lock();
        if queue.open {
            queue.untracks.push((index, link_addr));
            self.pending.store(true, Ordering::Release);
        }
    }

    fn take(&self) -> Vec<(u32, usize)> {
        if !self.pending.load(Ordering::Acquire) {
            return Vec::new();
        }
        let mut queue = self.lock();
        self.pending.store(false, Ordering::Release);
        std::mem::take(&mut queue.untracks)
    }

    fn close(&self) {
        let mut queue = self.lock();
        queue.open = false;
        queue.untracks = Vec::new();
        self.pending.store(false, Ordering::Release);
    }
}

thread_local! {
    /// The inbox of the interpreter group whose GIL this OS thread last held
    /// (set by `GilTlsGuard::enter`); `None` on threads that never entered
    /// one. Lets an untrack that runs after the thread released the GIL
    /// reach the registry that tracked the object.
    static GIL_GROUP_INBOX: RefCell<Option<Arc<GcRemoteInbox>>> = const { RefCell::new(None) };
}

/// Remember that this OS thread now runs under `registry`'s GIL.
#[inline]
pub(crate) fn note_gil_group(registry: &GcRegistryHot) {
    let _ = GIL_GROUP_INBOX.try_with(|group| {
        if let Ok(mut group) = group.try_borrow_mut()
            && !group
                .as_ref()
                .is_some_and(|inbox| Arc::ptr_eq(inbox, &registry.inbox))
        {
            *group = Some(Arc::clone(&registry.inbox));
        }
    });
}

/// Queue an untrack that does not belong to `active` (the registry active on
/// this thread, if any) for the GIL group this thread last ran under.
/// Returns `false` when there is no such group, or when it is `active`
/// itself, i.e. the link is simply corrupt.
#[cold]
#[inline(never)]
fn route_to_gil_group(active: Option<&GcRegistryHot>, index: u32, link_addr: usize) -> bool {
    GIL_GROUP_INBOX
        .try_with(|group| {
            let Ok(group) = group.try_borrow() else {
                return false;
            };
            let Some(inbox) = group.as_ref() else {
                return false;
            };
            if active.is_some_and(|registry| Arc::ptr_eq(inbox, &registry.inbox)) {
                return false;
            }
            inbox.push(index, link_addr);
            true
        })
        .unwrap_or(false)
}

/// The per-interpreter-group registry, inline in `HotTlsState`.
pub struct GcRegistryHot {
    /// Sentinels at `0..SENTINELS`, then live and free entries. Only touched
    /// by the GIL holder; no reference into it escapes a registry method and
    /// no registry method calls out to code that could re-enter it.
    slab: UnsafeCell<Vec<GcEntry>>,
    /// Head of the free list threaded through `GcEntry::next` (0 = empty).
    free_head: Cell<u32>,
    /// CPython's `generations[0].count`: tracked allocations minus
    /// deallocations (floored at zero) since the last collection.
    count0: Cell<u32>,
    /// Automatic-collection trigger (U14e): an allocation that leaves
    /// `count0 > trigger0` makes a collection due. Folds `gc.isenabled()` and
    /// `threshold0 == 0` into one compare: `u32::MAX` (never exceeded) while
    /// automatic collection is off. Next to `count0`, which `track` has just
    /// written, so the check costs one load from a line already in cache.
    trigger0: Cell<u32>,
    /// Mirror of `gc.set_threshold`'s first value.
    threshold0: Cell<i64>,
    /// Mirror of `gc.isenabled()`.
    enabled: Cell<bool>,
    /// CPython's `long_lived_pending`: objects that survived a generation-1
    /// collection (and moved to generation 2) since the last full collection.
    long_lived_pending: Cell<usize>,
    /// CPython's `long_lived_total`: survivors of the last full collection.
    long_lived_total: Cell<usize>,
    /// Set once a link failed to round-trip to its entry: entries may then
    /// be stale, so they are no longer materialized as `Value`s.
    poisoned: Cell<bool>,
    /// Re-entrancy guard: set while a collection is running so nested
    /// `gc.collect()` calls from callbacks or finalizers return `0` (CPython 3.12).
    collecting: Cell<bool>,
    /// Untracks queued by threads that did not hold this registry's GIL.
    inbox: Arc<GcRemoteInbox>,
}

impl GcRegistryHot {
    pub(crate) fn new() -> Self {
        let mut slab = Vec::with_capacity(64);
        for index in 0..SENTINELS as u32 {
            slab.push(GcEntry::sentinel(index));
        }
        GcRegistryHot {
            slab: UnsafeCell::new(slab),
            free_head: Cell::new(UNTRACKED),
            count0: Cell::new(0),
            trigger0: Cell::new(automatic_trigger(true, DEFAULT_THRESHOLD0)),
            threshold0: Cell::new(DEFAULT_THRESHOLD0),
            enabled: Cell::new(true),
            long_lived_pending: Cell::new(0),
            long_lived_total: Cell::new(0),
            poisoned: Cell::new(false),
            collecting: Cell::new(false),
            inbox: Arc::new(GcRemoteInbox::new()),
        }
    }

    /// The owning `HotTlsState` is being torn down: stop accepting remote
    /// untracks, since nothing will drain them.
    pub(crate) fn retire(&self) {
        self.inbox.close();
    }

    /// Unlink the entries other threads untracked from outside the GIL.
    /// Called before anything walks the generation lists, so no walk ever
    /// reaches a payload that was freed elsewhere.
    #[inline]
    fn drain_remote_untracks(&self) {
        if self.inbox.pending.load(Ordering::Acquire) {
            self.drain_remote_untracks_cold();
        }
    }

    #[cold]
    #[inline(never)]
    fn drain_remote_untracks_cold(&self) {
        for (index, link_addr) in self.inbox.take() {
            // SAFETY: GIL-confined; no other slab reference is live.
            let slab = unsafe { self.slab() };
            // Only an entry that still names that link is unlinked; anything
            // else (a link of another registry) is ignored.
            let owned = (index as usize) >= SENTINELS
                && slab.get(index as usize).is_some_and(|entry| {
                    entry.addr != 0 && entry.addr.wrapping_add(entry.link_off as usize) == link_addr
                });
            if owned {
                self.unlink(index);
            }
        }
    }

    /// # Safety
    /// The caller must not hold another reference into the slab and must not
    /// call anything that re-enters the registry while using the result.
    #[allow(clippy::mut_from_ref)]
    #[inline(always)]
    unsafe fn slab(&self) -> &mut Vec<GcEntry> {
        unsafe { &mut *self.slab.get() }
    }

    #[inline(always)]
    fn note_alloc(&self) -> bool {
        let count0 = self.count0.get().wrapping_add(1);
        self.count0.set(count0);
        count0 > self.trigger0.get()
    }

    #[inline(always)]
    fn note_dealloc(&self) {
        // CPython's `PyObject_GC_Del`: any deallocation decrements the young
        // count while it is positive, whatever the object's generation.
        self.count0.set(self.count0.get().saturating_sub(1));
    }

    #[cold]
    #[inline(never)]
    fn slab_push_free_cold(slab: &mut Vec<GcEntry>) -> Option<u32> {
        let index = u32::try_from(slab.len()).ok()?;
        slab.push(GcEntry::free(UNTRACKED));
        Some(index)
    }

    /// Allocate a slab slot and append it to the tail of generation 0 without
    /// touching `count0`. Returns `false` only if the slab has exhausted `u32`.
    #[inline(always)]
    fn link_entry(&self, link: &GcLink, addr: usize, link_off: u16, kind: GcKind) -> bool {
        // SAFETY: GIL-confined; no other slab reference is live.
        let slab = unsafe { self.slab() };
        let free = self.free_head.get();
        let index = if free != UNTRACKED {
            debug_assert!((free as usize) >= SENTINELS && (free as usize) < slab.len());
            // SAFETY: every entry on the free list is a valid slab index and
            // `slab` never shrinks.
            let next_free = unsafe { slab.get_unchecked(free as usize).next };
            self.free_head.set(next_free);
            free
        } else {
            let Some(index) = Self::slab_push_free_cold(slab) else {
                return false;
            };
            index
        };
        debug_assert!((index as usize) < slab.len());
        // SAFETY: sentinel 0 is always present (`slab.len() >= SENTINELS`),
        // `tail` is always a valid sentinel/live index, and `slab` never shrinks.
        let tail = unsafe { slab.get_unchecked(0).prev };
        debug_assert!((tail as usize) < slab.len());
        unsafe {
            *slab.get_unchecked_mut(index as usize) = GcEntry {
                addr,
                prev: tail,
                next: 0,
                link_off,
                kind: kind as u8,
                generation: 0,
            };
            slab.get_unchecked_mut(tail as usize).next = index;
            slab.get_unchecked_mut(0).prev = index;
        }
        link.0.set(index);
        true
    }

    /// Link a new entry at the tail of generation 0. Returns whether the
    /// young count now exceeds the automatic-collection trigger (U14e).
    #[inline]
    fn track(&self, link: &GcLink, addr: usize, link_off: u16, kind: GcKind) -> bool {
        let current = link.0.get();
        if current != UNTRACKED {
            return self.track_non_fresh(link, current, addr, link_off, kind);
        }
        if !self.link_entry(link, addr, link_off, kind) {
            return false;
        }
        self.note_alloc()
    }

    /// Non-fresh `track`: either lazy tracking of an already-counted dict
    /// (`COUNTED_UNTRACKED` / `COUNTED_NEEDS_TRACK`, which skips bumping
    /// `count0` again), an armed uncounted dict (`UNTRACKED_NEEDS_TRACK`), or
    /// re-pointing a moved tracked body (`current >= SENTINELS`).
    #[cold]
    #[inline(never)]
    fn track_non_fresh(
        &self,
        link: &GcLink,
        current: u32,
        addr: usize,
        link_off: u16,
        kind: GcKind,
    ) -> bool {
        if current >= SENTINELS as u32 {
            self.retrack(link, current, addr, link_off, kind);
            return false;
        }
        if !self.link_entry(link, addr, link_off, kind) {
            return false;
        }
        if (current & COUNTED_BIT) == 0 {
            self.note_alloc()
        } else {
            false
        }
    }

    /// `link` already names an entry: the tracked body was moved into a new
    /// payload (dict body `mem::take`, instance revival). Re-point the entry
    /// to the new location, keeping its generation and list position.
    #[cold]
    #[inline(never)]
    fn retrack(&self, link: &GcLink, index: u32, addr: usize, link_off: u16, kind: GcKind) {
        // SAFETY: GIL-confined; no other slab reference is live.
        let slab = unsafe { self.slab() };
        let link_addr = link as *const GcLink as usize;
        match slab.get_mut(index as usize) {
            Some(entry) if index as usize >= SENTINELS && entry.kind == kind as u8 => {
                if entry.addr.wrapping_add(entry.link_off as usize) != link_addr {
                    entry.addr = addr;
                    entry.link_off = link_off;
                }
            }
            _ => {
                // The link names no entry of this registry: it came from
                // another interpreter group, which the GIL model forbids.
                self.poison("a tracked link was moved across registries");
                link.0.set(UNTRACKED);
                let _ = self.track(link, addr, link_off, kind);
            }
        }
    }

    #[inline]
    fn untrack(&self, link: &GcLink, index: u32) {
        // SAFETY: GIL-confined; no other slab reference is live.
        let slab = unsafe { self.slab() };
        let link_addr = link as *const GcLink as usize;
        // Sentinels and free entries have `addr == 0`, so they never match.
        let owned = slab.get(index as usize).is_some_and(|entry| {
            entry.addr != 0 && entry.addr.wrapping_add(entry.link_off as usize) == link_addr
        });
        if owned {
            self.unlink(index);
        } else {
            self.untrack_unowned(index, link_addr);
        }
    }

    /// Remove live entry `index` from its generation list and free it.
    #[inline]
    fn unlink(&self, index: u32) {
        // SAFETY: GIL-confined; no other slab reference is live. Callers verify
        // `index` names a live entry (`>= SENTINELS && < slab.len()`), and its
        // `prev`/`next` neighbors in the circular sentinel list are valid slab
        // indices (`slab` never shrinks).
        let slab = unsafe { self.slab() };
        debug_assert!((index as usize) >= SENTINELS && (index as usize) < slab.len());
        let (prev, next) = unsafe {
            let entry = slab.get_unchecked(index as usize);
            (entry.prev, entry.next)
        };
        debug_assert!((prev as usize) < slab.len() && (next as usize) < slab.len());
        unsafe {
            slab.get_unchecked_mut(prev as usize).next = next;
            slab.get_unchecked_mut(next as usize).prev = prev;
            *slab.get_unchecked_mut(index as usize) = GcEntry::free(self.free_head.get());
        }
        self.free_head.set(index);
        self.note_dealloc();
    }

    /// The link names no entry of this registry: either the object belongs
    /// to the GIL group this thread ran under and is freed after the thread
    /// released the GIL (routed to that registry), or the link is corrupt.
    #[cold]
    #[inline(never)]
    fn untrack_unowned(&self, index: u32, link_addr: usize) {
        if !route_to_gil_group(Some(self), index, link_addr) {
            self.poison("a tracking link does not round-trip to its entry");
        }
    }

    #[cold]
    #[inline(never)]
    fn poison(&self, reason: &str) {
        self.poisoned.set(true);
        debug_assert!(false, "gc registry invariant violated: {reason}");
    }

    /// Move every entry of generation `from` to the tail of `to`.
    fn merge(&self, from: usize, to: usize) {
        if from == to {
            return;
        }
        // SAFETY: GIL-confined; no other slab reference is live.
        let slab = unsafe { self.slab() };
        let first = slab[from].next;
        if first as usize == from {
            return;
        }
        let last = slab[from].prev;
        let mut cursor = first;
        while cursor as usize != from {
            let entry = &mut slab[cursor as usize];
            entry.generation = to as u8;
            cursor = entry.next;
        }
        let to_tail = slab[to].prev;
        slab[to_tail as usize].next = first;
        slab[first as usize].prev = to_tail;
        slab[last as usize].next = to as u32;
        slab[to].prev = last;
        slab[from].next = from as u32;
        slab[from].prev = from as u32;
    }

    fn generation_len(&self, generation: usize) -> usize {
        // SAFETY: GIL-confined; no other slab reference is live.
        let slab = unsafe { self.slab() };
        let mut len = 0;
        let mut cursor = slab[generation].next;
        while cursor as usize != generation {
            len += 1;
            cursor = slab[cursor as usize].next;
        }
        len
    }

    fn generation_payloads(&self, generation: usize, out: &mut Vec<(GcKind, usize)>) {
        // SAFETY: GIL-confined; no other slab reference is live.
        let slab = unsafe { self.slab() };
        let mut cursor = slab[generation].next;
        while cursor as usize != generation {
            let entry = slab[cursor as usize];
            if let Some(kind) = GcKind::from_u8(entry.kind) {
                out.push((kind, entry.addr));
            }
            cursor = entry.next;
        }
    }

    fn live_entries(&self) -> usize {
        (0..=GC_PERMANENT_GENERATION)
            .map(|generation| self.generation_len(generation))
            .sum()
    }

    /// Generation of the entry `link` names, if it round-trips.
    #[cfg(test)]
    fn generation_of(&self, link: &GcLink) -> Option<usize> {
        let index = link.0.get();
        if index < SENTINELS as u32 {
            return None;
        }
        // SAFETY: GIL-confined; no other slab reference is live.
        let slab = unsafe { self.slab() };
        let entry = slab.get(index as usize)?;
        let link_addr = link as *const GcLink as usize;
        (entry.addr != 0 && entry.addr.wrapping_add(entry.link_off as usize) == link_addr)
            .then_some(entry.generation as usize)
    }
}

// ── Payload-side API ──────────────────────────────────────────────────────────

/// Register a freshly constructed payload at the tail of generation 0.
///
/// A link that is already tracked (a body moved into a new payload) has its
/// entry re-pointed instead. Skipped silently during thread teardown.
///
/// When the young count passes the automatic-collection threshold, the
/// collection is marked due in the pending-hook-work word, which the VM
/// polls at its safepoints and allocation instructions (U14e).
#[inline]
pub fn gc_track<T: GcTracked>(rc: &Rc<T>) {
    gc_track_returns_pending(rc);
}

/// [`gc_track`], returning whether an automatic collection is now due, for
/// allocation sites that hold the interpreter and can arm its VM hook at once
/// (instance construction, U14e).
#[inline]
pub fn gc_track_returns_pending<T: GcTracked>(rc: &Rc<T>) -> bool {
    let Some(link) = (**rc).gc_link() else {
        return false;
    };
    let addr = Rc::as_ptr(rc) as usize;
    let link_addr = link as *const GcLink as usize;
    let Ok(link_off) = u16::try_from(link_addr.wrapping_sub(addr)) else {
        return false;
    };
    let Some(tls) = try_active_tls() else {
        return false;
    };
    if tls.gc_registry.track(link, addr, link_off, T::KIND) {
        return mark_collection_due(tls);
    }
    false
}

/// The young generation passed its threshold: mark an automatic collection
/// due, unless one is running (CPython's `!gcstate->collecting` condition;
/// allocations made by its callbacks and finalizers are looked at again by
/// the first allocation after it).
#[cold]
#[inline(never)]
fn mark_collection_due(tls: &HotTlsState) -> bool {
    if tls.gc_registry.collecting.get() {
        return false;
    }
    tls.pending_hook_work.raise(PendingHookWork::GC);
    true
}

/// Account for an allocation of a live, currently-untracked dict (CPython
/// `MAINTAIN_TRACKING` parity, #3922): increments `count0` and arms automatic
/// collection if `threshold0` is exceeded, without touching the generation
/// slab. A no-op if `link` was already counted (e.g. a moved atomic dict body)
/// or during thread teardown.
#[inline]
pub(crate) fn gc_note_untracked_alloc(link: &GcLink) {
    if link.0.get() != UNTRACKED {
        return;
    }
    let Some(tls) = try_active_tls() else {
        return;
    };
    link.0.set(COUNTED_UNTRACKED);
    if tls.gc_registry.note_alloc() {
        mark_collection_due(tls);
    }
}

/// Unregister the payload owning `link`. Called from the payload's `Drop`
/// and before a payload is parked for reuse; a no-op for uncounted untracked
/// links, and a `count0`-only decrement for counted untracked dicts.
#[inline]
pub(crate) fn gc_untrack(link: &GcLink) {
    let index = link.0.get();
    if index < SENTINELS as u32 {
        if index != UNTRACKED {
            link.0.set(UNTRACKED);
            if (index & COUNTED_BIT) != 0
                && let Some(tls) = peek_active_tls()
            {
                tls.gc_registry.note_dealloc();
            }
        }
        return;
    }
    link.0.set(UNTRACKED);
    match peek_active_tls() {
        Some(tls) => tls.gc_registry.untrack(link, index),
        None => untrack_without_registry(link, index),
    }
}

/// No state is active: either this thread's own registry is already torn
/// down (nothing left to unlink), or this is a worker freeing an object of
/// its GIL group after releasing the GIL (routed to that group).
#[cold]
#[inline(never)]
fn untrack_without_registry(link: &GcLink, index: u32) {
    route_to_gil_group(None, index, link as *const GcLink as usize);
}

/// The active registry, with remote untracks applied: the entry point of
/// every collector-side operation that walks or reorders the generations.
fn collector_registry() -> Option<&'static GcRegistryHot> {
    let registry = &try_active_tls()?.gc_registry;
    registry.drain_remote_untracks();
    Some(registry)
}

/// Generation (`0..=3`) of the payload owning `link`, if it is tracked here.
#[cfg(test)]
pub(crate) fn gc_link_generation(link: &GcLink) -> Option<usize> {
    let tls = try_active_tls()?;
    tls.gc_registry.generation_of(link)
}

// ── Collector-side API (cold; called from the `gc` module) ───────────────────

/// `gc.get_count()[0]`.
pub fn gc_young_count() -> u32 {
    collector_registry().map_or(0, |registry| registry.count0.get())
}

/// Mirror `gc.set_threshold(threshold0, ...)` into the hot registry.
pub fn gc_set_threshold0(threshold0: i64) {
    if let Some(tls) = try_active_tls() {
        tls.gc_registry.threshold0.set(threshold0);
        update_automatic_trigger(tls);
    }
}

/// The mirrored first threshold, clamped to `0..=u32::MAX`.
pub fn gc_threshold0() -> u32 {
    try_active_tls().map_or(DEFAULT_THRESHOLD0 as u32, |tls| {
        tls.gc_registry
            .threshold0
            .get()
            .clamp(0, i64::from(u32::MAX)) as u32
    })
}

/// Mirror `gc.enable()` / `gc.disable()` into the hot registry (U14e).
pub fn gc_set_enabled(enabled: bool) {
    if let Some(tls) = try_active_tls() {
        tls.gc_registry.enabled.set(enabled);
        update_automatic_trigger(tls);
    }
}

/// Recompute the allocation trigger from the mirrored `gc` settings. A
/// collection marked due under settings that no longer allow one is
/// withdrawn; one newly allowed is marked by the next allocation, as in
/// CPython.
fn update_automatic_trigger(tls: &HotTlsState) {
    let registry = &tls.gc_registry;
    let trigger = automatic_trigger(registry.enabled.get(), registry.threshold0.get());
    registry.trigger0.set(trigger);
    if trigger == u32::MAX {
        tls.pending_hook_work.take(PendingHookWork::GC);
    }
}

/// Whether an automatic collection is due (U14e).
#[inline]
pub fn gc_collection_pending() -> bool {
    peek_active_tls().is_some_and(|tls| tls.pending_hook_work.has(PendingHookWork::GC))
}

/// Withdraw the due automatic collection, returning whether one was due.
/// The interpreter takes it right before running the collection, so the
/// flag is never left set by a collection that fails or nests.
pub fn gc_take_collection_pending() -> bool {
    peek_active_tls().is_some_and(|tls| tls.pending_hook_work.take(PendingHookWork::GC))
}

/// CPython's gen-2 guard in `gc_collect_generations`: a full collection is
/// skipped while fewer than a quarter of the long-lived objects are new
/// since the last one (`long_lived_pending < long_lived_total / 4`), so
/// programs with large live heaps do not rescan them over and over.
pub fn gc_full_collection_allowed() -> bool {
    collector_registry().is_none_or(|registry| {
        registry.long_lived_pending.get() >= registry.long_lived_total.get() / 4
    })
}

/// Bookkeeping of a collection of `generation` that freed nothing: every
/// survivor of generations `0..=generation` moves to the next older
/// generation, as in CPython, and the young count is reset.
pub fn gc_promote_survivors(generation: usize) {
    promote_survivors(generation, None);
}

/// [`gc_promote_survivors`] for a real collection, with the number of
/// tracked objects it found reachable: CPython's `gc_collect_main` adds the
/// survivors of a generation-1 collection to `long_lived_pending`, and a full
/// collection restarts the gen-2 guard from its survivors.
pub(crate) fn gc_promote_collected(generation: usize, survivors: usize) {
    promote_survivors(generation, Some(survivors));
}

fn promote_survivors(generation: usize, survivors: Option<usize>) {
    let Some(registry) = collector_registry() else {
        return;
    };
    let target = (generation + 1).min(GC_GENERATIONS - 1);
    for younger in (0..=generation.min(GC_GENERATIONS - 1)).rev() {
        registry.merge(younger, target);
    }
    registry.count0.set(0);
    if let Some(survivors) = survivors {
        if generation >= GC_GENERATIONS - 1 {
            registry.long_lived_pending.set(0);
            registry.long_lived_total.set(survivors);
        } else if generation == GC_GENERATIONS - 2 {
            registry
                .long_lived_pending
                .set(registry.long_lived_pending.get().saturating_add(survivors));
        }
    }
    // The young count no longer exceeds any threshold.
    if let Some(tls) = try_active_tls() {
        tls.pending_hook_work.take(PendingHookWork::GC);
    }
}

/// `gc.freeze()`: move every tracked object to the permanent generation and
/// reset the young count.
pub fn gc_freeze() {
    let Some(registry) = collector_registry() else {
        return;
    };
    for generation in 0..GC_GENERATIONS {
        registry.merge(generation, GC_PERMANENT_GENERATION);
    }
    registry.count0.set(0);
    if let Some(tls) = try_active_tls() {
        tls.pending_hook_work.take(PendingHookWork::GC);
    }
}

/// `gc.unfreeze()`: move the permanent generation back into the oldest one.
pub fn gc_unfreeze() {
    if let Some(registry) = collector_registry() {
        registry.merge(GC_PERMANENT_GENERATION, GC_GENERATIONS - 1);
    }
}

/// Number of tracked objects in `generation` (`0..=3`; 3 is permanent).
pub fn gc_generation_len(generation: usize) -> usize {
    if generation > GC_PERMANENT_GENERATION {
        return 0;
    }
    collector_registry().map_or(0, |registry| registry.generation_len(generation))
}

/// `gc.get_freeze_count()`.
pub fn gc_freeze_count() -> usize {
    gc_generation_len(GC_PERMANENT_GENERATION)
}

/// Total number of tracked objects across all generations.
pub fn gc_tracked_count() -> usize {
    collector_registry().map_or(0, GcRegistryHot::live_entries)
}

/// Whether a corrupted link was observed; entries are then not trusted.
pub fn gc_registry_poisoned() -> bool {
    try_active_tls().is_some_and(|tls| tls.gc_registry.poisoned.get())
}

/// Snapshot `(kind, payload address)` of every entry in `generation`.
pub(crate) fn gc_generation_payloads(generation: usize) -> Vec<(GcKind, usize)> {
    let mut out = Vec::new();
    if generation > GC_PERMANENT_GENERATION {
        return out;
    }
    if let Some(registry) = collector_registry() {
        registry.generation_payloads(generation, &mut out);
    }
    out
}

/// RAII guard for the per-registry `collecting` re-entrancy flag.
///
/// While held, nested [`gc_enter_collecting`] calls return `None` so re-entrant
/// `gc.collect()` invocations from callbacks or finalizers return `0` without
/// touching the registry (matching CPython 3.12).
pub struct GcCollectingGuard {
    _not_send: std::marker::PhantomData<Rc<()>>,
}

impl Drop for GcCollectingGuard {
    fn drop(&mut self) {
        if let Some(tls) = try_active_tls() {
            tls.gc_registry.collecting.set(false);
        }
    }
}

/// Enter a GC collection on the active registry, or return `None` if a
/// collection is already in progress on this interpreter group.
pub fn gc_enter_collecting() -> Option<GcCollectingGuard> {
    let tls = try_active_tls()?;
    if tls.gc_registry.collecting.get() {
        return None;
    }
    tls.gc_registry.collecting.set(true);
    Some(GcCollectingGuard {
        _not_send: std::marker::PhantomData,
    })
}

/// Merge generations `0..generation` into `generation` (as CPython does at the
/// start of `gc_collect_main`) and snapshot every live entry in `generation`.
/// Returns an empty list if the registry is unavailable or poisoned.
pub(crate) fn gc_merge_and_snapshot_candidates(generation: usize) -> Vec<(GcKind, usize)> {
    let target_gen = generation.min(GC_GENERATIONS - 1);
    let Some(registry) = collector_registry() else {
        return Vec::new();
    };
    if registry.poisoned.get() {
        return Vec::new();
    }
    for younger in (0..target_gen).rev() {
        registry.merge(younger, target_gen);
    }
    let mut out = Vec::new();
    registry.generation_payloads(target_gen, &mut out);
    out
}

/// Check that every live entry's link points back at it; returns the number
/// of entries that do not. Reads each payload's link through its recorded
/// address, so it is only meaningful while the registry is not poisoned
/// (a stale entry would point at freed memory).
#[cfg_attr(not(any(test, debug_assertions)), allow(dead_code))]
pub(crate) fn gc_invalid_link_count() -> usize {
    gc_invalid_link_count_upto(GC_PERMANENT_GENERATION)
}

/// [`gc_invalid_link_count`] over generations `0..=max_generation` only: a
/// young collection checks what it is about to scan, so the debug-build
/// check stays proportional to the collection (automatic collections run
/// every few hundred allocations, U14e).
#[cfg_attr(not(any(test, debug_assertions)), allow(dead_code))]
pub(crate) fn gc_invalid_link_count_upto(max_generation: usize) -> usize {
    let Some(registry) = collector_registry() else {
        return 0;
    };
    // SAFETY: GIL-confined; the slab is only read here.
    let slab = unsafe { registry.slab() };
    let mut invalid = 0;
    for generation in 0..=max_generation.min(GC_PERMANENT_GENERATION) {
        let mut cursor = slab[generation].next;
        while cursor as usize != generation {
            let entry = slab[cursor as usize];
            let link = entry.addr.wrapping_add(entry.link_off as usize) as *const GcLink;
            // SAFETY: a registered payload stays allocated until its `Drop`
            // untracks it, so its link is readable.
            let stored = unsafe { (*link).0.get() };
            if stored != cursor || entry.generation as usize != generation {
                invalid += 1;
            }
            cursor = entry.next;
        }
    }
    invalid
}
