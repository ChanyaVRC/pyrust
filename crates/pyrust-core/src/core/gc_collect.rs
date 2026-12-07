//! CPython `gcmodule`-style trial-deletion cyclic garbage collector (U14c),
//! with PEP 442 finalization of cyclic garbage (U14d).
//!
//! Runs only at explicit safepoints (`gc.collect(generation)`, the final
//! collection at interpreter exit; automatic `VM_HOOK_GC` safepoints in U14e)
//! with `&mut Interpreter` and no interpreter-internal `RefCell` borrows held.
//!
//! # Algorithm
//!
//! A collection is driven in three calls so the interpreter can run Python
//! code (weakref callbacks and finalizers) between them, exactly where
//! CPython's `gc_collect_main` does:
//!
//! [`gc_collect_begin`] — steps 0–5a, no Python code runs:
//!
//! 0. **Guard & merge.** The caller holds the per-registry
//!    [`GcCollectingGuard`], so nested collections (from callbacks or
//!    finalizers) return `0`. Younger generations `0..generation` are merged
//!    into `generation`; the permanent generation (`gc.freeze()`) is never
//!    collected.
//! 1. **`update_refs`.** Snapshot every registered candidate in `generation`
//!    and read its live strong count without cloning. Any node whose `RefCell`
//!    is currently mutably borrowed is marked `PINNED` (`gc_refs = +∞`).
//! 2. **`subtract_refs`.** Iteratively traverse each unpinned node via
//!    `for_each_edge`, decrementing targets in the candidate set and pulling
//!    in pass-through nodes (`Slot`, `Tuple`, `Cell`, `ValueBox`,
//!    `OnceValueBox`, `FrozenSetKey`, `Builtin`, plus untracked mutable kinds
//!    in full gen-2 collections). Older/permanent tracked nodes and `Module`s
//!    are barriers. Any `GcTraverse::Opaque` outcome pins the source node.
//!    If any edge would underflow `gc_refs < 0`, the collection aborts cleanly
//!    (fail-safe leak rather than corrupting live objects).
//! 3. **`move_unreachable`.** BFS from every node with `gc_refs > 0` across the
//!    recorded internal edges to mark all externally reachable nodes. Promote
//!    all collected generations to `(generation + 1).min(2)` and reset `count0`
//!    now, before any clear or drop runs.
//! 4. **Safety veto.** Apply the active-register veto (`root_values` and
//!    `veto_nodes`). Everything still unmarked is the unreachable set `U`.
//! 5. **`Hold`.** Take exactly one owning strong count of every node in `U`,
//!    so no member can be freed by Python code or by clearing until step 7.
//!
//!    5a. **`handle_weakrefs`.** Clear every weakref whose weakref object is
//!    itself in `U`, then every weakref to a member of `U`. A cleared weakref
//!    with a callback is queued for the interpreter's callback runner only if
//!    the weakref object is *not* garbage; garbage weakrefs drop their
//!    callback unseen (CPython 3.12.3). This happens before any finalizer.
//!
//! [`GcCollection::next_finalizer`] — step 5b (`finalize_garbage`): walks `U`
//! in collection order, marks each instance whose class defines `__del__`,
//! and each suspended generator whose `close()` would run code, as finalized
//! (once ever, PEP 442) and hands it to the interpreter.
//!
//! [`GcCollection::finish`] — steps 5c–8, no Python code runs:
//!
//!    5c. **`handle_resurrected_objects`.** Re-run `update_refs` /
//!    `subtract_refs` over `U` alone, discounting the hold. A member a
//!    finalizer made reachable again, and everything it reaches inside `U`,
//!    is resurrected: it stays alive (already promoted) and is never cleared.
//! 6. **`Clear` (`tp_clear`).** Under `DEBUG_SAVEALL`, save the Python-visible
//!    survivors of `U` for `gc.garbage` without clearing; otherwise break
//!    cycles via `clear_node` through each kind's canonical mutation API.
//! 7. **`Release`.** Drop the hold, letting normal Rust `Rc::drop` free the
//!    broken cycles and queue collateral weakref/finalizer hooks.
//! 8. **Report.** Return the count of Python-visible objects collected (or
//!    saved under `DEBUG_SAVEALL`), excluding internal helper nodes.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use rustc_hash::FxBuildHasher;

use crate::environment::{CellSlot, EnvRef};
use crate::gc_registry::{
    GC_GENERATIONS, GcCollectingGuard, gc_enter_collecting, gc_merge_and_snapshot_candidates,
    gc_promote_collected, gc_promote_survivors, gc_registry_poisoned,
};
use crate::gc_traverse::{GcEdgeSink, GcNodeKey, GcNodeRef, GcTraverse, GcVisitor};
use crate::object_model::{
    BuiltinState, BuiltinTypeOps, FrozenSetKey, GcHeldNode, GeneratorCell, PyClass, PyDict,
    PyInstance, PyModule, SetInner, UserFunction, Value, claim_node_finalizer, clear_node,
    clear_weakrefs_owned_by_garbage, for_each_edge, gc_node_ref_from_kind, gc_value_node,
    gc_value_payload_node, has_live_weakrefs, hold_node, is_node_borrow_pinned, is_node_tracked,
    node_is_python_visible, node_weakref_target_addr, queue_object_finalizer,
    queue_weakref_callbacks, strong_count, take_weakref_entries_for,
};

/// Sentinel `gc_refs` marking a node as externally reachable regardless of
/// incoming internal edges (borrowed `RefCell`, opaque traversal, immortal
/// slot, or saturated count).
const PINNED: i64 = i64::MAX;

/// Configuration for one cyclic garbage collection pass.
pub struct GcCollectOptions<'a> {
    /// Target generation (`0`, `1`, or `2`; clamped to `GC_GENERATIONS - 1`).
    pub generation: usize,
    /// When `true` (`gc.DEBUG_SAVEALL`), append Python-visible unreachable
    /// objects to [`GcCollectReport::saved`] instead of clearing them.
    pub save_all: bool,
    /// Active VM frame register slices (borrowed without cloning) for the
    /// release-mode safety veto and debug-mode cross-check. Only read by
    /// [`gc_collect_begin`], before any Python code runs.
    pub root_values: &'a [&'a [Value]],
    /// Explicit node keys to veto as externally reachable.
    pub veto_nodes: &'a [GcNodeKey],
}

impl Default for GcCollectOptions<'_> {
    fn default() -> Self {
        Self {
            generation: GC_GENERATIONS - 1,
            save_all: false,
            root_values: &[],
            veto_nodes: &[],
        }
    }
}

/// Outcome of one cyclic garbage collection pass.
#[derive(Debug, Default)]
pub struct GcCollectReport {
    /// Number of Python-visible objects collected (or saved under
    /// `DEBUG_SAVEALL`), excluding internal helper nodes.
    pub collected: usize,
    /// Number of uncollectable objects (always `0`: PEP 442 finalizers never
    /// make garbage uncollectable).
    pub uncollectable: usize,
    /// Python-visible unreachable objects saved when `save_all` is set.
    pub saved: Vec<Value>,
    /// `true` if a miscounted edge would have underflowed `gc_refs`, causing
    /// the clear phase to abort cleanly without mutating any object.
    pub aborted_underflow: bool,
    /// `true` if a collection was already running on this registry.
    pub reentered: bool,
}

struct NodeState {
    node: GcNodeRef,
    gc_refs: i64,
    reachable: bool,
    edge_start: u32,
    edge_end: u32,
}

/// Decide whether an unindexed target node discovered during the first
/// `subtract_refs` pass should be pulled into the candidate graph
/// (pass-through) or ignored (barrier).
///
/// # Safety
/// `node` must point to a live allocation reachable via a live strong edge.
#[inline]
unsafe fn is_pass_through(node: GcNodeRef, full_collection: bool) -> bool {
    match node {
        // Always pass-through: two-level handle slots, immutable helper
        // containers, closure cells, boxes, and built-ins (opaque built-ins
        // are pinned when their own `gc_traverse` returns `Opaque`).
        GcNodeRef::Slot(_)
        | GcNodeRef::Tuple(_)
        | GcNodeRef::Cell(_)
        | GcNodeRef::ValueBox(_)
        | GcNodeRef::OnceValueBox(_)
        | GcNodeRef::FrozenSetKey(_)
        | GcNodeRef::Builtin { .. } => true,

        // Modules are always barriers: never collected, edges not followed.
        GcNodeRef::Module(_) => false,

        // Scope namespaces are never tracked: pass-through only in full
        // (gen 2) collections.
        GcNodeRef::Env(_) => full_collection,

        // Trackable kinds not already in `index`:
        // - If tracked (`GcLink != 0`), they belong to an older or permanent
        //   generation and are always barriers.
        // - If untracked (`GcLink == 0`, e.g., natively constructed instances,
        //   built-in classes or untracked iterators), they become pass-through
        //   in full collections and barriers in young collections.
        GcNodeRef::List(_)
        | GcNodeRef::Dict(_)
        | GcNodeRef::Set(_)
        | GcNodeRef::Instance(_)
        | GcNodeRef::Class(_)
        | GcNodeRef::Function(_)
        | GcNodeRef::Generator(_) => {
            if !full_collection {
                return false;
            }
            unsafe { !is_node_tracked(node) }
        }
    }
}

/// Whether `node` is a pure handle slot: the `OpaqueSlot` wrapping an `Rc`
/// payload (instance, dict, class, ...) rather than an object of its own.
///
/// # Safety
/// `node` must point to a live allocation.
#[inline]
unsafe fn is_handle_slot(node: GcNodeRef) -> bool {
    matches!(node, GcNodeRef::Slot(_)) && !unsafe { node_is_python_visible(node) }
}

/// Which unindexed nodes `subtract_refs` pulls into the graph.
#[derive(Clone, Copy)]
enum PassThrough {
    /// First pass (step 2): pass-through kinds, plus untracked mutable kinds
    /// in full collections.
    Collect { full_collection: bool },
    /// Resurrection check (step 5c): only pure handle slots. A finalizer that
    /// stores `self` makes a fresh handle slot for the same object, which is
    /// an internal edge in CPython terms; every other new object (a tuple, a
    /// bound method, a closure cell) is new tracked memory outside the
    /// garbage, which CPython counts as an external reference.
    HandlesOnly,
}

/// Edge sink for `subtract_refs`: decrements `gc_refs` for each internal edge,
/// pulls pass-through targets into the worklist, records internal edges for
/// reachability propagation, and flags underflow.
struct SubtractSink<'a> {
    nodes: &'a mut Vec<NodeState>,
    index: &'a mut HashMap<GcNodeKey, u32, FxBuildHasher>,
    edges: &'a mut Vec<u32>,
    pass_through: PassThrough,
    aborted_underflow: &'a mut bool,
}

impl SubtractSink<'_> {
    #[inline]
    fn visit_target(&mut self, target: GcNodeRef) {
        if *self.aborted_underflow {
            return;
        }
        let key = target.key();
        if let Some(&dst_idx) = self.index.get(&key) {
            self.edges.push(dst_idx);
            let dst = &mut self.nodes[dst_idx as usize];
            if dst.gc_refs != PINNED {
                if dst.gc_refs <= 0 {
                    *self.aborted_underflow = true;
                    return;
                }
                dst.gc_refs -= 1;
            }
            return;
        }

        // Target is not yet in `index`: ignore barriers, pull in pass-throughs.
        let pull = match self.pass_through {
            PassThrough::Collect { full_collection } => unsafe {
                is_pass_through(target, full_collection)
            },
            PassThrough::HandlesOnly => unsafe { is_handle_slot(target) },
        };
        if !pull {
            return;
        }
        let count = unsafe { strong_count(target) };
        if count == 0 {
            *self.aborted_underflow = true;
            return;
        }
        let gc_refs = if unsafe { is_node_borrow_pinned(target) } || count >= PINNED as usize {
            PINNED
        } else {
            (count as i64) - 1
        };
        let Ok(dst_idx) = u32::try_from(self.nodes.len()) else {
            *self.aborted_underflow = true;
            return;
        };
        self.nodes.push(NodeState {
            node: target,
            gc_refs,
            reachable: false,
            edge_start: 0,
            edge_end: 0,
        });
        self.index.insert(key, dst_idx);
        self.edges.push(dst_idx);
    }
}

impl GcEdgeSink for SubtractSink<'_> {
    #[inline]
    fn visit_value(&mut self, value: &Value) {
        if let Some(node) = gc_value_node(value) {
            self.visit_target(node);
        }
    }

    #[inline]
    fn visit_dict(&mut self, rc: &Rc<RefCell<PyDict>>) {
        self.visit_target(GcNodeRef::Dict(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_set(&mut self, rc: &Rc<SetInner>) {
        self.visit_target(GcNodeRef::Set(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_instance(&mut self, rc: &Rc<RefCell<PyInstance>>) {
        self.visit_target(GcNodeRef::Instance(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_class(&mut self, rc: &Rc<RefCell<PyClass>>) {
        self.visit_target(GcNodeRef::Class(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_function(&mut self, rc: &Rc<UserFunction>) {
        self.visit_target(GcNodeRef::Function(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_generator(&mut self, rc: &Rc<GeneratorCell>) {
        self.visit_target(GcNodeRef::Generator(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_module(&mut self, rc: &Rc<RefCell<PyModule>>) {
        self.visit_target(GcNodeRef::Module(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_env(&mut self, rc: &EnvRef) {
        self.visit_target(GcNodeRef::Env(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_cell(&mut self, cell: &CellSlot) {
        self.visit_target(GcNodeRef::Cell(cell.as_ptr()));
    }

    #[inline]
    fn visit_value_box(&mut self, rc: &Rc<RefCell<Value>>) {
        self.visit_target(GcNodeRef::ValueBox(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_once_value_box(&mut self, rc: &Rc<OnceCell<Value>>) {
        self.visit_target(GcNodeRef::OnceValueBox(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_frozenset_key(&mut self, rc: &Rc<FrozenSetKey>) {
        self.visit_target(GcNodeRef::FrozenSetKey(Rc::as_ptr(rc)));
    }

    #[inline]
    fn visit_builtin_state(&mut self, ops: &'static dyn BuiltinTypeOps, rc: &BuiltinState) {
        self.visit_target(GcNodeRef::Builtin {
            ops,
            state: Rc::as_ptr(rc),
        });
    }
}

/// `subtract_refs`: an iterative worklist over `nodes` (which grows as
/// pass-through nodes are discovered), recording each node's internal edges.
/// Only one `RefCell` borrow is open at a time. Returns `true` if an edge
/// would have underflowed `gc_refs`.
///
/// # Safety
/// Every node in `nodes` (and every node reachable from them through a live
/// strong edge) must stay live for the duration of the call.
unsafe fn subtract_refs(
    nodes: &mut Vec<NodeState>,
    index: &mut HashMap<GcNodeKey, u32, FxBuildHasher>,
    edges: &mut Vec<u32>,
    pass_through: PassThrough,
) -> bool {
    let mut aborted_underflow = false;
    let mut i = 0usize;
    while i < nodes.len() && !aborted_underflow {
        if nodes[i].gc_refs == PINNED {
            let pos = edges.len() as u32;
            nodes[i].edge_start = pos;
            nodes[i].edge_end = pos;
            i += 1;
            continue;
        }
        let node = nodes[i].node;
        let edge_start = edges.len() as u32;
        let outcome = {
            let mut sink = SubtractSink {
                nodes,
                index,
                edges,
                pass_through,
                aborted_underflow: &mut aborted_underflow,
            };
            let mut visitor = GcVisitor::new(&mut sink);
            // SAFETY: guaranteed live by the caller.
            unsafe { for_each_edge(node, &mut visitor) }
        };
        let edge_end = edges.len() as u32;
        nodes[i].edge_start = edge_start;
        nodes[i].edge_end = edge_end;
        if outcome == GcTraverse::Opaque {
            nodes[i].gc_refs = PINNED;
        }
        i += 1;
    }
    aborted_underflow
}

/// Propagate `reachable = true` across recorded internal edges from `queue`.
fn propagate_reachable(nodes: &mut [NodeState], edges: &[u32], queue: &mut VecDeque<u32>) {
    while let Some(src) = queue.pop_front() {
        let start = nodes[src as usize].edge_start as usize;
        let end = nodes[src as usize].edge_end as usize;
        for &dst in &edges[start..end] {
            if !nodes[dst as usize].reachable {
                nodes[dst as usize].reachable = true;
                queue.push_back(dst);
            }
        }
    }
}

/// Mark every node with `gc_refs > 0` reachable, then everything it reaches.
fn mark_reachable(nodes: &mut [NodeState], edges: &[u32]) {
    let mut queue: VecDeque<u32> = VecDeque::new();
    for (idx, state) in nodes.iter_mut().enumerate() {
        if state.gc_refs > 0 {
            state.reachable = true;
            queue.push_back(idx as u32);
        }
    }
    propagate_reachable(nodes, edges, &mut queue);
}

/// An in-progress collection between [`gc_collect_begin`] and
/// [`GcCollection::finish`].
///
/// It owns one strong count of every unreachable node (the hold), so the
/// garbage stays allocated while the interpreter runs weakref callbacks and
/// finalizers. The caller keeps its [`GcCollectingGuard`] for the whole
/// lifetime of the collection. Dropping it without calling `finish` simply
/// releases the hold: nothing is cleared and the garbage is freed (or
/// resurrected) by reference counting alone.
pub struct GcCollection {
    /// The unreachable set `U`, in collection order.
    unreachable: Vec<GcNodeRef>,
    /// One strong owner per node of `unreachable`, index for index.
    hold: Vec<GcHeldNode>,
    save_all: bool,
    /// Next `unreachable` index for [`GcCollection::next_finalizer`].
    finalize_next: usize,
    aborted_underflow: bool,
}

impl GcCollection {
    fn nothing(aborted_underflow: bool) -> Self {
        Self {
            unreachable: Vec::new(),
            hold: Vec::new(),
            save_all: false,
            finalize_next: 0,
            aborted_underflow,
        }
    }

    /// Number of unreachable nodes (Python-visible or internal) found.
    pub fn unreachable_len(&self) -> usize {
        self.unreachable.len()
    }

    /// Step 5b (`finalize_garbage`): the next unreachable object whose PEP 442
    /// finalizer has not run yet, already marked finalized. The caller runs
    /// it (`__del__`, or closing a suspended generator) before asking for the
    /// next one, so a finalizer's side effects are seen by later checks.
    pub fn next_finalizer(&mut self) -> Option<Value> {
        while let Some(&node) = self.unreachable.get(self.finalize_next) {
            self.finalize_next += 1;
            // SAFETY: `hold` keeps every unreachable node alive.
            if let Some(object) = unsafe { claim_node_finalizer(node) } {
                return Some(object);
            }
        }
        None
    }

    /// Steps 5c–8: drop resurrected objects from the garbage, clear (or save)
    /// the rest, release the hold, and report.
    pub fn finish(self) -> GcCollectReport {
        let GcCollection {
            unreachable,
            hold,
            save_all,
            aborted_underflow,
            ..
        } = self;
        if unreachable.is_empty() {
            return GcCollectReport {
                aborted_underflow,
                ..Default::default()
            };
        }

        // Step 5c: `handle_resurrected_objects`.
        // SAFETY: `hold` keeps every unreachable node alive.
        let Some(still_unreachable) = (unsafe { find_still_unreachable(&unreachable) }) else {
            // A miscounted edge: keep everything (fail-safe leak).
            drop(hold);
            return GcCollectReport {
                aborted_underflow: true,
                ..Default::default()
            };
        };

        // Step 6: `Clear` (`tp_clear`), or `DEBUG_SAVEALL`.
        let mut collected = 0usize;
        let mut saved: Vec<Value> = Vec::new();
        for (i, &node) in unreachable.iter().enumerate() {
            // SAFETY: held.
            if still_unreachable[i] && unsafe { node_is_python_visible(node) } {
                collected += 1;
                if save_all && let Some(value) = hold[i].clone_value() {
                    saved.push(value);
                }
            }
        }
        if !save_all {
            for (i, &node) in unreachable.iter().enumerate() {
                if still_unreachable[i] {
                    // SAFETY: `hold` keeps every unreachable node alive for
                    // the entire loop.
                    unsafe { clear_node(node) };
                }
            }
        }

        // Step 7: `Release` — normal `Rc::drop` frees the broken cycles and
        // queues any collateral weakref / finalizer hooks.
        drop(hold);

        // Step 8: Report.
        GcCollectReport {
            collected,
            uncollectable: 0,
            saved,
            aborted_underflow: false,
            reentered: false,
        }
    }
}

/// Step 5c: re-run `update_refs` / `subtract_refs` over the unreachable set
/// alone, discounting the hold's one count per node. Returns, index for index,
/// whether each node is still garbage; `None` if an edge would underflow.
///
/// # Safety
/// Every node in `unreachable` must be held alive.
unsafe fn find_still_unreachable(unreachable: &[GcNodeRef]) -> Option<Vec<bool>> {
    let mut nodes: Vec<NodeState> = Vec::with_capacity(unreachable.len());
    let mut index: HashMap<GcNodeKey, u32, FxBuildHasher> =
        HashMap::with_capacity_and_hasher(unreachable.len() * 2, FxBuildHasher);
    for &node in unreachable {
        let gc_refs = if unsafe { is_node_borrow_pinned(node) } {
            PINNED
        } else {
            match unsafe { strong_count(node) } {
                // The hold owns one count; `0` cannot happen while held.
                0 => PINNED,
                count if count >= PINNED as usize => PINNED,
                count => count as i64 - 1,
            }
        };
        let idx = u32::try_from(nodes.len()).ok()?;
        nodes.push(NodeState {
            node,
            gc_refs,
            reachable: false,
            edge_start: 0,
            edge_end: 0,
        });
        index.insert(node.key(), idx);
    }
    let mut edges: Vec<u32> = Vec::with_capacity(nodes.len() * 2);
    // SAFETY: the unreachable nodes are held; discovered handle slots are
    // reached through live strong edges of held nodes.
    if unsafe { subtract_refs(&mut nodes, &mut index, &mut edges, PassThrough::HandlesOnly) } {
        return None;
    }
    mark_reachable(&mut nodes, &edges);
    Some(
        nodes[..unreachable.len()]
            .iter()
            .map(|state| !state.reachable)
            .collect(),
    )
}

/// Step 5a: CPython's `handle_weakrefs`, run before any finalizer.
///
/// Weakrefs whose weakref object is itself garbage are cleared first, whatever
/// their referent, and their callbacks are dropped unseen. Then every weakref
/// to a garbage object is cleared (`wr()` is `None` from now on, even if the
/// object is resurrected), and its callback is queued for the interpreter's
/// callback runner only if the weakref object outlives the garbage. Callbacks
/// run in collection order, most recent weakref first per object.
///
/// # Safety
/// Every node in `unreachable` must be held alive.
unsafe fn handle_weakrefs(unreachable: &[GcNodeRef]) {
    if !has_live_weakrefs() {
        return;
    }
    // Weakref objects are (native-state) instances.
    let garbage_instances: HashSet<usize, FxBuildHasher> = unreachable
        .iter()
        .filter_map(|node| match node {
            GcNodeRef::Instance(ptr) => Some(*ptr as usize),
            _ => None,
        })
        .collect();
    let mut dropped: Vec<Value> = clear_weakrefs_owned_by_garbage(&garbage_instances);
    let mut callbacks: Vec<(Value, Value)> = Vec::new();
    for &node in unreachable {
        if !has_live_weakrefs() {
            break;
        }
        // SAFETY: held.
        let Some(addr) = (unsafe { node_weakref_target_addr(node) }) else {
            continue;
        };
        for taken in take_weakref_entries_for(addr) {
            let Some(callback) = taken.callback else {
                continue;
            };
            match taken.wrapper.upgrade() {
                Some(wrapper) if !garbage_instances.contains(&(Rc::as_ptr(&wrapper) as usize)) => {
                    callbacks.push((Value::py_instance(wrapper), callback));
                }
                _ => dropped.push(callback),
            }
        }
    }
    queue_weakref_callbacks(callbacks);
    // Release unused callbacks outside every registry borrow.
    drop(dropped);
}

/// Run a standalone cyclic garbage collection pass, acquiring the
/// per-registry re-entrancy guard automatically.
///
/// If a collection is already in progress on this interpreter group, returns
/// immediately with `reentered: true` and `collected: 0`. See
/// [`gc_collect_in_guard`] for how finalizers are handled without an
/// interpreter.
pub fn gc_collect(options: GcCollectOptions<'_>) -> GcCollectReport {
    let Some(guard) = gc_enter_collecting() else {
        return GcCollectReport {
            reentered: true,
            ..Default::default()
        };
    };
    gc_collect_in_guard(&guard, options)
}

/// Run a standalone cyclic garbage collection pass while the caller already
/// holds [`GcCollectingGuard`].
///
/// There is no interpreter to call into here: weakref callbacks are left in
/// the pending-callback queue and finalizers in the pending-finalizer queue,
/// both of which the interpreter drains at its next safepoint. A queued
/// finalizer keeps its object (and whatever it reaches) alive, so it is
/// resurrected by this pass and freed by a later one once it has run.
pub fn gc_collect_in_guard(
    guard: &GcCollectingGuard,
    options: GcCollectOptions<'_>,
) -> GcCollectReport {
    let mut collection = gc_collect_begin(guard, options);
    while let Some(object) = collection.next_finalizer() {
        queue_object_finalizer(object);
    }
    collection.finish()
}

/// Steps 0–5a of a collection (see the module docs). The caller then drains
/// the queued weakref callbacks, runs every [`GcCollection::next_finalizer`],
/// and calls [`GcCollection::finish`], all while holding `_guard`.
pub fn gc_collect_begin(_guard: &GcCollectingGuard, options: GcCollectOptions<'_>) -> GcCollection {
    let generation = options.generation.min(GC_GENERATIONS - 1);
    let full_collection = generation == GC_GENERATIONS - 1;

    // Step 0: Guard against a poisoned registry, validate links in debug
    // builds, and merge generations `0..generation` into `generation`.
    if gc_registry_poisoned() {
        gc_promote_survivors(generation);
        return GcCollection::nothing(false);
    }
    #[cfg(debug_assertions)]
    debug_assert_eq!(
        crate::gc_registry::gc_invalid_link_count_upto(if full_collection {
            crate::gc_registry::GC_PERMANENT_GENERATION
        } else {
            generation
        }),
        0,
        "gc registry entry does not round-trip to its payload link"
    );

    let candidates = gc_merge_and_snapshot_candidates(generation);
    if candidates.is_empty() {
        gc_promote_collected(generation, 0);
        return GcCollection::nothing(false);
    }

    // Step 1: `update_refs` — seed candidate nodes and read live strong counts
    // without cloning. Any currently borrowed `RefCell` pins its node.
    let mut nodes: Vec<NodeState> = Vec::with_capacity(candidates.len());
    let mut index: HashMap<GcNodeKey, u32, FxBuildHasher> =
        HashMap::with_capacity_and_hasher(candidates.len() * 2, FxBuildHasher);

    for (kind, addr) in candidates {
        let node = gc_node_ref_from_kind(kind, addr);
        let key = node.key();
        if index.contains_key(&key) {
            continue;
        }
        let gc_refs = if unsafe { is_node_borrow_pinned(node) } {
            PINNED
        } else {
            let count = unsafe { strong_count(node) };
            if count == 0 || count >= PINNED as usize {
                PINNED
            } else {
                count as i64
            }
        };
        let Ok(idx) = u32::try_from(nodes.len()) else {
            gc_promote_survivors(generation);
            return GcCollection::nothing(true);
        };
        nodes.push(NodeState {
            node,
            gc_refs,
            reachable: false,
            edge_start: 0,
            edge_end: 0,
        });
        index.insert(key, idx);
    }
    // The registered candidates are `nodes[..registered]`; `subtract_refs`
    // appends the pass-through nodes it discovers after them.
    let registered = nodes.len();

    // Step 2: `subtract_refs`.
    let mut edges: Vec<u32> = Vec::with_capacity(nodes.len() * 2);
    // SAFETY: every registered candidate and discovered pass-through
    // allocation stays live through steps 1–4 because nothing is mutated or
    // dropped (and no Python code runs) until the hold is taken.
    let aborted_underflow = unsafe {
        subtract_refs(
            &mut nodes,
            &mut index,
            &mut edges,
            PassThrough::Collect { full_collection },
        )
    };

    // Fail-safe underflow guard: abort the clear phase cleanly and leave every
    // object untouched rather than risking corrupting a live container.
    if aborted_underflow {
        gc_promote_collected(generation, registered);
        return GcCollection::nothing(true);
    }

    // Step 3: `move_unreachable` — seed reachability from every node with
    // external references (`gc_refs > 0`) and propagate over recorded edges.
    mark_reachable(&mut nodes, &edges);

    // Step 4: Active-register safety veto (and debug-build cross-check).
    let mut queue: VecDeque<u32> = VecDeque::new();
    for slice in options.root_values {
        for value in *slice {
            for cand in [gc_value_node(value), gc_value_payload_node(value)]
                .into_iter()
                .flatten()
            {
                if let Some(&idx) = index.get(&cand.key()) {
                    debug_assert!(
                        nodes[idx as usize].reachable,
                        "active VM register references node marked unreachable: {:?}",
                        cand.key()
                    );
                    if !nodes[idx as usize].reachable {
                        nodes[idx as usize].reachable = true;
                        queue.push_back(idx);
                    }
                }
            }
        }
    }
    for &key in options.veto_nodes {
        if let Some(&idx) = index.get(&key)
            && !nodes[idx as usize].reachable
        {
            nodes[idx as usize].reachable = true;
            queue.push_back(idx);
        }
    }
    if !queue.is_empty() {
        propagate_reachable(&mut nodes, &edges, &mut queue);
    }

    // Promote surviving generations now, before any clearing, drops or Python
    // code can reuse registry slab entries. Unreachable members are promoted
    // too: CPython moves resurrected objects to the older generation, and the
    // rest is untracked when it is freed. Only the reachable ones count as
    // survivors for the gen-2 guard (CPython counts `young` after
    // `move_unreachable`).
    let survivors = nodes[..registered]
        .iter()
        .filter(|state| state.reachable)
        .count();
    gc_promote_collected(generation, survivors);

    let unreachable: Vec<GcNodeRef> = nodes
        .iter()
        .filter(|state| !state.reachable)
        .map(|state| state.node)
        .collect();
    if unreachable.is_empty() {
        return GcCollection::nothing(false);
    }

    // Step 5: `Hold` — one owning strong count per unreachable node.
    let hold: Vec<GcHeldNode> = unreachable
        .iter()
        // SAFETY: all unreachable allocations are still live (nothing has
        // been mutated or dropped yet).
        .map(|&node| unsafe { hold_node(node) })
        .collect();

    // Step 5a: `handle_weakrefs`.
    // SAFETY: `hold` keeps every unreachable node alive.
    unsafe { handle_weakrefs(&unreachable) };

    GcCollection {
        unreachable,
        hold,
        save_all: options.save_all,
        finalize_next: 0,
        aborted_underflow: false,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet};
    use std::rc::{Rc, Weak};

    use indexmap::IndexMap;

    use crate::environment::{CellSlot, Environment};
    use crate::gc_collect::{GcCollectOptions, gc_collect, gc_collect_begin};
    use crate::gc_registry::{GcLink, gc_enter_collecting, gc_track, gc_tracked_count};
    use crate::gc_traverse::{GcNodeRef, GcTraverse, GcVisitor};
    use crate::object_model::{
        BuiltinState, BuiltinTypeOps, InstanceAttrs, ListInner, PyClass, PyDict, PyInstance, PyKey,
        UserFunction, UserFunctionKind, Value, WeakTarget, arm_finalizers, disarm_finalizers,
        gc_value_node, has_live_weakref_callbacks, register_weakref, take_pending_finalizers,
        take_pending_weakref_callbacks,
    };

    fn list_rc(value: &Value) -> Rc<ListInner> {
        let Some(GcNodeRef::List(ptr)) = gc_value_node(value) else {
            panic!("expected list value");
        };
        unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        }
    }

    fn list_weak(value: &Value) -> Weak<ListInner> {
        let Some(GcNodeRef::List(ptr)) = gc_value_node(value) else {
            panic!("expected list value");
        };
        let rc = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(ptr) });
        Rc::downgrade(&rc)
    }

    fn list_len(value: &Value) -> usize {
        value.list_with(|items| items.len()).expect("list")
    }

    /// Run `body` on a fresh OS thread with a clean `HotTlsState` and empty GC
    /// registry so tests cannot interfere with each other.
    fn on_fresh_registry(body: impl FnOnce() + Send + 'static) {
        std::thread::spawn(body)
            .join()
            .expect("gc_collect test thread panicked");
    }

    fn plain_class() -> Rc<RefCell<PyClass>> {
        Rc::new(RefCell::new(PyClass::new(
            "Node",
            "Node",
            None,
            IndexMap::new(),
        )))
    }

    fn tracked_instance(class: &Rc<RefCell<PyClass>>) -> Rc<RefCell<PyInstance>> {
        let rc = Rc::new(RefCell::new(PyInstance {
            class: Rc::clone(class),
            attrs: InstanceAttrs::new(),
        }));
        gc_track(&rc);
        rc
    }

    fn tracked_function_with_cell(cell: CellSlot) -> Rc<UserFunction> {
        let mut closure_cells = smallvec::SmallVec::new();
        closure_cells.push(cell);
        let rc = Rc::new(UserFunction {
            id: crate::next_fn_id(),
            kind: UserFunctionKind::Regular,
            name: Rc::from("f"),
            qualname: Rc::from("f"),
            name_overrides: RefCell::new(None),
            module: RefCell::new(Value::unset()),
            doc: RefCell::new(Value::unset()),
            attrs: RefCell::new(None),
            annotations: RefCell::new(Value::unset()),
            defaults_override: RefCell::new(None),
            params: Vec::new(),
            param_binds: Rc::new(Vec::new()),
            memo_positional_parameter_count: 0,
            trampoline_arity: Cell::new(UserFunction::TRAMPOLINE_INELIGIBLE),
            self_bind: None,
            local_names: Rc::new(HashSet::new()),
            local_index: Rc::new(HashMap::new()),
            global_names: Rc::new(HashSet::new()),
            nonlocal_names: Rc::new(HashSet::new()),
            env: Environment::new(None),
            closure_cells,
            is_memo_pure: Cell::new(false),
            iterable_coroutine: Cell::new(false),
            code_rebound: Cell::new(false),
            gc: GcLink::new(),
            precompiled_code: None,
            wrapped_func: None,
        });
        gc_track(&rc);
        rc
    }

    #[test]
    fn gc_collect_breaks_list_self_cycle() {
        on_fresh_registry(|| {
            let list = Value::list(Vec::new());
            let weak = list_weak(&list);
            list.list_push(list.clone()).expect("push");
            drop(list);

            assert!(weak.upgrade().is_some(), "cycle leaks before collect");
            assert_eq!(gc_tracked_count(), 1);

            let report = gc_collect(GcCollectOptions::default());
            assert!(!report.aborted_underflow);
            assert!(!report.reentered);
            assert_eq!(report.collected, 1);
            assert!(weak.upgrade().is_none(), "cycle freed after collect");
            assert_eq!(gc_tracked_count(), 0);
        });
    }

    #[test]
    fn gc_collect_breaks_instance_pair_cycle() {
        on_fresh_registry(|| {
            let cls = plain_class();
            let a = tracked_instance(&cls);
            let b = tracked_instance(&cls);
            let weak_a = Rc::downgrade(&a);
            let weak_b = Rc::downgrade(&b);
            a.borrow_mut()
                .attrs
                .insert("other", Value::py_instance(Rc::clone(&b)));
            b.borrow_mut()
                .attrs
                .insert("other", Value::py_instance(Rc::clone(&a)));
            drop((a, b));

            assert!(weak_a.upgrade().is_some());
            assert!(weak_b.upgrade().is_some());

            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 2);
            assert!(weak_a.upgrade().is_none());
            assert!(weak_b.upgrade().is_none());
            assert_eq!(gc_tracked_count(), 0);
        });
    }

    #[test]
    fn gc_collect_breaks_dict_instance_cycle() {
        on_fresh_registry(|| {
            let cls = plain_class();
            let inst = tracked_instance(&cls);
            let dict = Value::dict(PyDict::default());
            let weak_inst = Rc::downgrade(&inst);
            let weak_dict = Rc::downgrade(dict.get_dict_rc().expect("dict"));

            dict.dict_insert(
                PyKey::str_from("inst"),
                Value::py_instance(Rc::clone(&inst)),
            )
            .expect("insert");
            inst.borrow_mut().attrs.insert("d", dict.clone());
            drop((inst, dict));

            assert!(weak_inst.upgrade().is_some());
            assert!(weak_dict.upgrade().is_some());

            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 2);
            assert!(weak_inst.upgrade().is_none());
            assert!(weak_dict.upgrade().is_none());
            assert_eq!(gc_tracked_count(), 0);
        });
    }

    #[test]
    fn gc_collect_breaks_tuple_in_list_cycle() {
        on_fresh_registry(|| {
            // 1-element inline SmallTuple1 in list.
            let l1 = Value::list(Vec::new());
            let w1 = list_weak(&l1);
            let small_tup = Value::tuple(vec![l1.clone()]);
            l1.list_push(small_tup).expect("push");
            drop(l1);

            // 4-element heap TupleInner in list.
            let l4 = Value::list(Vec::new());
            let w4 = list_weak(&l4);
            let heap_tup = Value::tuple(vec![
                Value::int(1),
                Value::int(2),
                Value::int(3),
                l4.clone(),
            ]);
            l4.list_push(heap_tup).expect("push");
            drop(l4);

            let report = gc_collect(GcCollectOptions::default());
            assert!(report.collected >= 4);
            assert!(w1.upgrade().is_none());
            assert!(w4.upgrade().is_none());
            assert_eq!(gc_tracked_count(), 0);
        });
    }

    #[test]
    fn gc_collect_breaks_function_cell_cycle() {
        on_fresh_registry(|| {
            let cell = CellSlot::new_empty();
            let func = tracked_function_with_cell(cell.clone());
            let weak_fn = Rc::downgrade(&func);
            cell.set(Value::user_function(Rc::clone(&func)));
            drop((cell, func));

            assert!(weak_fn.upgrade().is_some());
            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 1);
            assert!(weak_fn.upgrade().is_none());
            assert_eq!(gc_tracked_count(), 0);
        });
    }

    #[test]
    fn gc_collect_held_ref_pins_node() {
        on_fresh_registry(|| {
            // Case 1: held `RefMut` pins the node in step 1 (`gc_refs = PINNED`).
            let l1 = Value::list(Vec::new());
            let rc1 = list_rc(&l1);
            l1.list_push(l1.clone()).expect("push");
            drop(l1);
            let weak1 = Rc::downgrade(&rc1);

            {
                let _mut_borrow = rc1.items.borrow_mut();
                // Even with no extra external Value, `rc1` itself is held and
                // mutably borrowed, and even a second cyclic list linked only
                // through `rc1` stays pinned.
                let report = gc_collect(GcCollectOptions::default());
                assert_eq!(report.collected, 0);
            }

            // Case 2: held shared `Ref` prevents `clear_node` from panicking
            // and leaves the list intact until the borrow is released.
            let l2 = Value::list(Vec::new());
            let rc2 = list_rc(&l2);
            l2.list_push(l2.clone()).expect("push");
            let l2_raw = Rc::as_ptr(&rc2);
            drop((l2, rc2));
            let weak2 = {
                // SAFETY: `l2_raw` is alive (self-cycle); borrow its `RefCell`
                // without bumping `Rc::strong_count` to simulate an active
                // shared `Ref` borrow during collection.
                let inner = unsafe { &*l2_raw };
                let shared_ref = inner.items.borrow();
                assert_eq!(shared_ref.len(), 1);
                let _ = gc_collect(GcCollectOptions::default());
                assert_eq!(shared_ref.len(), 1, "shared Ref must not be cleared");
                let rc_tmp = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(l2_raw) });
                Rc::downgrade(&rc_tmp)
            };
            assert!(weak2.upgrade().is_some(), "cycle survived while Ref held");

            drop(rc1);
            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 2);
            assert!(weak1.upgrade().is_none());
            assert!(weak2.upgrade().is_none());
            assert_eq!(gc_tracked_count(), 0);
        });
    }

    #[test]
    fn gc_collect_external_clone_keeps_cycle_alive() {
        on_fresh_registry(|| {
            let list = Value::list(Vec::new());
            let weak = list_weak(&list);
            list.list_push(list.clone()).expect("push");

            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 0);
            assert!(weak.upgrade().is_some());
            assert_eq!(list_len(&list), 1);

            drop(list);
            let report2 = gc_collect(GcCollectOptions::default());
            assert_eq!(report2.collected, 1);
            assert!(weak.upgrade().is_none());
        });
    }

    struct OpaqueHolderOps;
    impl BuiltinTypeOps for OpaqueHolderOps {
        fn type_name(&self) -> &'static str {
            "test_opaque_holder"
        }
        // Uses default `gc_traverse` returning `GcTraverse::Opaque`.
    }

    #[test]
    fn gc_collect_opaque_builtin_edge_keeps_referent_alive() {
        on_fresh_registry(|| {
            let list = Value::list(Vec::new());
            let weak = list_weak(&list);
            let holder = Value::builtin_object(&OpaqueHolderOps, Box::new(list.clone()));
            list.list_push(holder).expect("push");
            drop(list);

            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 0);
            let kept = weak.upgrade().expect("opaque edge must keep cycle alive");
            // Clean up manually so thread exits cleanly.
            kept.items.borrow_mut().clear();
        });
    }

    #[test]
    fn gc_collect_slot_shared_with_external_register_keeps_payload_alive() {
        on_fresh_registry(|| {
            let dict = Value::dict(PyDict::default());
            let weak = Rc::downgrade(dict.get_dict_rc().expect("dict"));
            dict.dict_insert(PyKey::str_from("self"), dict.clone())
                .expect("insert");

            // External register shares the exact same `OpaqueSlot` as `dict["self"]`.
            let reg_window = [dict.clone()];
            let roots: &[&[Value]] = &[&reg_window];
            let report = gc_collect(GcCollectOptions {
                root_values: roots,
                ..Default::default()
            });
            assert_eq!(report.collected, 0);
            assert!(weak.upgrade().is_some());
            assert_eq!(dict.get_dict_rc().unwrap().borrow().len(), 1);

            // Also verify the explicit `veto_nodes` register veto API rescues a
            // node key from clearing even without an external strong count.
            let dict_key = gc_value_node(&dict).expect("slot node").key();
            drop((reg_window, dict));
            let report_vetoed = gc_collect(GcCollectOptions {
                veto_nodes: &[dict_key],
                ..Default::default()
            });
            assert_eq!(report_vetoed.collected, 0);
            assert!(
                weak.upgrade().is_some(),
                "veto_nodes must prevent clearing the vetoed slot's cycle"
            );

            // Without the veto, the cycle is collected cleanly.
            let report_freed = gc_collect(GcCollectOptions::default());
            assert_eq!(report_freed.collected, 1);
            assert!(weak.upgrade().is_none());
        });
    }

    struct BogusOverReportingOps;
    impl BuiltinTypeOps for BogusOverReportingOps {
        fn type_name(&self) -> &'static str {
            "test_bogus_over_reporting"
        }

        fn gc_traverse(&self, state: &BuiltinState, visitor: &mut GcVisitor<'_>) -> GcTraverse {
            let Ok(borrow) = state.try_borrow() else {
                return GcTraverse::Opaque;
            };
            let Some(val) = borrow.downcast_ref::<Value>() else {
                return GcTraverse::Opaque;
            };
            // Deliberately over-report: emit the single owned edge THREE times!
            visitor.value(val);
            visitor.value(val);
            visitor.value(val);
            GcTraverse::Complete
        }
    }

    #[test]
    fn gc_collect_underflow_guard_aborts_clear_on_over_reporting_traverse() {
        on_fresh_registry(|| {
            // `live_list` is externally reachable, referenced by the bogus
            // builtin inside a cycle. Over-reporting would drive its `gc_refs`
            // below 0; the underflow guard must abort cleanly without clearing
            // `live_list` or the cycle.
            let live_list = Value::list(vec![Value::int(42)]);
            let bogus = Value::builtin_object(&BogusOverReportingOps, Box::new(live_list.clone()));
            let cycle = Value::list(Vec::new());
            let weak_cycle = list_weak(&cycle);
            cycle.list_push(bogus).expect("push");
            cycle.list_push(cycle.clone()).expect("push");
            drop(cycle);

            let report = gc_collect(GcCollectOptions::default());
            assert!(report.aborted_underflow, "underflow guard must trip");
            assert_eq!(report.collected, 0);
            assert_eq!(
                list_len(&live_list),
                1,
                "live container must stay untouched when underflow aborts clear"
            );
            let kept = weak_cycle
                .upgrade()
                .expect("cycle must stay untouched when underflow aborts clear");
            kept.items.borrow_mut().clear();
        });
    }

    struct NestedCollectOnClearOps;
    impl BuiltinTypeOps for NestedCollectOnClearOps {
        fn type_name(&self) -> &'static str {
            "test_nested_collect_on_clear"
        }

        fn gc_traverse(&self, state: &BuiltinState, visitor: &mut GcVisitor<'_>) -> GcTraverse {
            let Ok(borrow) = state.try_borrow() else {
                return GcTraverse::Opaque;
            };
            let Some((val, _flag)) = borrow.downcast_ref::<(Value, Rc<Cell<bool>>)>() else {
                return GcTraverse::Opaque;
            };
            visitor.value(val);
            GcTraverse::Complete
        }

        fn gc_clear(&self, state: &BuiltinState) {
            let nested = gc_collect(GcCollectOptions::default());
            assert!(nested.reentered);
            assert_eq!(nested.collected, 0);
            let detached = {
                let Ok(mut borrow) = state.try_borrow_mut() else {
                    return;
                };
                let Some((val, flag)) = borrow.downcast_mut::<(Value, Rc<Cell<bool>>)>() else {
                    return;
                };
                flag.set(true);
                std::mem::replace(val, Value::none())
            };
            drop(detached);
        }
    }

    #[test]
    fn gc_collect_nested_collect_returns_zero() {
        on_fresh_registry(|| {
            // Direct guard re-entrancy check.
            {
                let _guard = gc_enter_collecting().expect("enter collecting");
                let nested = gc_collect(GcCollectOptions::default());
                assert!(nested.reentered);
                assert_eq!(nested.collected, 0);
            }

            // Re-entrant `gc_collect` called from inside a node's `gc_clear`.
            let clear_ran = Rc::new(Cell::new(false));
            let list = Value::list(Vec::new());
            let weak = list_weak(&list);
            let trigger = Value::builtin_object(
                &NestedCollectOnClearOps,
                Box::new((list.clone(), Rc::clone(&clear_ran))),
            );
            list.list_push(trigger).expect("push");
            drop(list);

            let report = gc_collect(GcCollectOptions::default());
            assert!(!report.reentered);
            assert!(clear_ran.get());
            assert!(report.collected >= 2);
            assert!(weak.upgrade().is_none());
        });
    }

    /// A class whose instances have a `__del__` finalizer (the attribute's
    /// value is irrelevant to the core collector), with finalizers armed.
    fn del_class() -> Rc<RefCell<PyClass>> {
        let mut attrs = IndexMap::new();
        attrs.insert("__del__".to_string(), Value::none());
        arm_finalizers();
        Rc::new(RefCell::new(PyClass::new(
            "DelNode", "DelNode", None, attrs,
        )))
    }

    fn instance_rc(value: &Value) -> Rc<RefCell<PyInstance>> {
        Rc::clone(value.as_py_instance_rc().expect("instance value"))
    }

    #[test]
    fn gc_collect_finalizes_cyclic_del_instance_exactly_once() {
        on_fresh_registry(|| {
            let cls = del_class();
            let inst = tracked_instance(&cls);
            let weak = Rc::downgrade(&inst);
            let peer = Value::list(vec![Value::py_instance(Rc::clone(&inst))]);
            let weak_peer = list_weak(&peer);
            inst.borrow_mut().attrs.insert("l", peer);
            drop(inst);

            let guard = gc_enter_collecting().expect("enter collecting");
            let mut collection = gc_collect_begin(&guard, GcCollectOptions::default());
            assert_eq!(
                collection.unreachable_len(),
                3,
                "instance, its handle slot, list"
            );
            let finalized = collection.next_finalizer().expect("__del__ is due");
            assert!(instance_rc(&finalized).borrow().attrs.is_finalized());
            assert!(
                collection.next_finalizer().is_none(),
                "one finalizer per object"
            );
            // `__del__` ran and did not keep `self`.
            drop(finalized);
            let report = collection.finish();
            drop(guard);
            assert!(!report.aborted_underflow);
            assert_eq!(report.collected, 2);
            assert!(weak.upgrade().is_none(), "finalized cycle is freed");
            assert!(weak_peer.upgrade().is_none());
            assert!(take_pending_finalizers().is_empty(), "no refcount re-queue");
            assert_eq!(gc_tracked_count(), 0);
            disarm_finalizers();
        });
    }

    #[test]
    fn gc_collect_resurrected_object_is_kept_and_never_refinalized() {
        on_fresh_registry(|| {
            let cls = del_class();
            let inst = tracked_instance(&cls);
            let weak = Rc::downgrade(&inst);
            let self_ref = Value::py_instance(Rc::clone(&inst));
            inst.borrow_mut().attrs.insert("me", self_ref);
            drop(inst);

            // `__del__` stores `self` somewhere reachable: a resurrection.
            let guard = gc_enter_collecting().expect("enter collecting");
            let mut collection = gc_collect_begin(&guard, GcCollectOptions::default());
            let resurrected = collection.next_finalizer().expect("__del__ is due");
            let report = collection.finish();
            drop(guard);
            assert_eq!(report.collected, 0, "a resurrected object is not garbage");
            let alive = weak.upgrade().expect("resurrected object survives");
            assert!(
                alive.borrow().attrs.get("me").is_some(),
                "a resurrected object is not cleared"
            );
            assert!(alive.borrow().attrs.is_finalized());
            drop(alive);

            // Unreachable again: collected without running `__del__` twice.
            drop(resurrected);
            let guard = gc_enter_collecting().expect("enter collecting");
            let mut collection = gc_collect_begin(&guard, GcCollectOptions::default());
            assert!(collection.next_finalizer().is_none(), "PEP 442: runs once");
            let report = collection.finish();
            drop(guard);
            assert_eq!(report.collected, 1);
            assert!(weak.upgrade().is_none());
            assert_eq!(gc_tracked_count(), 0);
            disarm_finalizers();
        });
    }

    #[test]
    fn gc_collect_standalone_queues_finalizers_and_resurrects_until_they_ran() {
        on_fresh_registry(|| {
            let cls = del_class();
            let inst = tracked_instance(&cls);
            let weak = Rc::downgrade(&inst);
            let self_ref = Value::py_instance(Rc::clone(&inst));
            inst.borrow_mut().attrs.insert("me", self_ref);
            drop(inst);

            // Without an interpreter the finalizer is queued, which keeps the
            // object alive (resurrected) until the queue is drained.
            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 0);
            let queued = take_pending_finalizers();
            assert_eq!(queued.len(), 1);
            assert!(weak.upgrade().is_some());
            drop(queued);

            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 1);
            assert!(take_pending_finalizers().is_empty());
            assert!(weak.upgrade().is_none());
            disarm_finalizers();
        });
    }

    /// Register a weakref (with a callback) to `target` whose weakref object is
    /// `wrapper`; returns the shared `alive` flag.
    fn register_callback_weakref(
        target: &Value,
        wrapper: &Rc<RefCell<PyInstance>>,
        callback: Value,
    ) -> Rc<Cell<bool>> {
        let (_target, target_addr) = WeakTarget::downgrade_value(target).expect("weakrefable");
        let alive = Rc::new(Cell::new(true));
        register_weakref(
            target_addr,
            0,
            Rc::downgrade(wrapper),
            Rc::clone(&alive),
            Rc::new(RefCell::new(Some(callback))),
        );
        alive
    }

    #[test]
    fn gc_collect_calls_back_reachable_weakrefs_to_garbage_most_recent_first() {
        on_fresh_registry(|| {
            let cls = plain_class();
            let inst = tracked_instance(&cls);
            let weak = Rc::downgrade(&inst);
            let value = Value::py_instance(Rc::clone(&inst));
            // Two reachable weakref objects with callbacks.
            let first_wrapper = tracked_instance(&cls);
            let second_wrapper = tracked_instance(&cls);
            let first_alive = register_callback_weakref(&value, &first_wrapper, Value::int(1));
            let second_alive = register_callback_weakref(&value, &second_wrapper, Value::int(2));
            inst.borrow_mut().attrs.insert("me", value);
            drop(inst);

            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 1);
            assert!(weak.upgrade().is_none());
            assert!(
                !first_alive.get() && !second_alive.get(),
                "weakrefs cleared"
            );
            let pending = take_pending_weakref_callbacks();
            let order: Vec<i64> = pending
                .iter()
                .map(|(_, cb)| cb.as_int().expect("int callback"))
                .collect();
            assert_eq!(order, vec![2, 1], "LIFO, as CPython walks the weakref list");
            assert!(
                pending[0]
                    .0
                    .as_py_instance_rc()
                    .is_some_and(|rc| Rc::ptr_eq(rc, &second_wrapper)),
                "the callback receives its weakref object"
            );
            assert!(!has_live_weakref_callbacks());
        });
    }

    #[test]
    fn gc_collect_drops_callbacks_of_weakrefs_that_are_garbage_themselves() {
        on_fresh_registry(|| {
            let cls = plain_class();
            let inst = tracked_instance(&cls);
            let weak = Rc::downgrade(&inst);
            let value = Value::py_instance(Rc::clone(&inst));
            // The weakref object lives in the cycle: `inst.r = ref(inst, cb)`.
            let wrapper = tracked_instance(&cls);
            let weak_wrapper = Rc::downgrade(&wrapper);
            let alive = register_callback_weakref(&value, &wrapper, Value::int(1));
            inst.borrow_mut()
                .attrs
                .insert("r", Value::py_instance(Rc::clone(&wrapper)));
            drop(wrapper);
            // A garbage weakref to a *live* object is cleared too, silently.
            let live_cls = plain_class();
            let live = Value::py_instance(tracked_instance(&live_cls));
            let live_wrapper = tracked_instance(&cls);
            let live_alive = register_callback_weakref(&live, &live_wrapper, Value::int(2));
            inst.borrow_mut()
                .attrs
                .insert("r2", Value::py_instance(Rc::clone(&live_wrapper)));
            drop(live_wrapper);
            inst.borrow_mut().attrs.insert("me", value);
            drop(inst);

            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 3);
            assert!(weak.upgrade().is_none());
            assert!(weak_wrapper.upgrade().is_none());
            assert!(!alive.get() && !live_alive.get());
            assert!(
                take_pending_weakref_callbacks().is_empty(),
                "a garbage weakref never calls back"
            );
            assert!(!has_live_weakref_callbacks());
            drop(live);
        });
    }

    #[test]
    fn gc_collect_frees_tracked_class_with_instance_of_itself() {
        on_fresh_registry(|| {
            // `class A: pass; A.inst = A()`: class -> attrs -> instance -> class.
            let cls = plain_class();
            gc_track(&cls);
            let weak_cls = Rc::downgrade(&cls);
            let inst = tracked_instance(&cls);
            cls.borrow_mut()
                .attrs
                .insert("inst".to_string(), Value::py_instance(inst));
            assert_eq!(gc_tracked_count(), 2);
            drop(cls);

            assert!(
                weak_cls.upgrade().is_some(),
                "class cycle leaks by refcount"
            );
            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 2);
            assert!(weak_cls.upgrade().is_none(), "class freed by the collector");
            assert_eq!(gc_tracked_count(), 0);
        });
    }

    #[test]
    fn gc_collect_save_all_returns_objects_without_clearing() {
        on_fresh_registry(|| {
            let list = Value::list(Vec::new());
            let weak = list_weak(&list);
            list.list_push(list.clone()).expect("push");
            drop(list);

            let report = gc_collect(GcCollectOptions {
                save_all: true,
                ..Default::default()
            });
            assert_eq!(report.collected, 1);
            assert_eq!(report.saved.len(), 1);
            assert!(weak.upgrade().is_some());
            assert_eq!(
                list_len(&report.saved[0]),
                1,
                "DEBUG_SAVEALL must not clear saved objects"
            );

            // Dropping `report.saved` makes the cycle unreachable again.
            drop(report);
            let report2 = gc_collect(GcCollectOptions::default());
            assert_eq!(report2.collected, 1);
            assert!(weak.upgrade().is_none());
        });
    }
}
