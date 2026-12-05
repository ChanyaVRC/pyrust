//! CPython `gcmodule`-style trial-deletion cyclic garbage collector (U14c).
//!
//! Runs only at explicit safepoints (`gc.collect(generation)` in U14c;
//! automatic `VM_HOOK_GC` safepoints in U14e) with `&mut Interpreter` and no
//! interpreter-internal `RefCell` borrows held.
//!
//! # Algorithm (steps 0–8)
//!
//! 0. **Guard & merge.** Re-entrant collections return `0` immediately via
//!    [`GcCollectingGuard`]. Younger generations `0..generation` are merged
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
//!    If any edge would underflow `gc_refs < 0`, the clear phase aborts cleanly
//!    (fail-safe leak rather than corrupting live objects).
//! 3. **`move_unreachable`.** BFS from every node with `gc_refs > 0` across the
//!    recorded internal edges to mark all externally reachable nodes. Promote
//!    all collected generations to `(generation + 1).min(2)` and reset `count0`
//!    now, before any clear or drop runs.
//! 4. **Safety vetoes.** Apply the active-register veto (`root_values` and
//!    `veto_nodes`). Build a union-find over unreachable-internal edges and
//!    block any connected component containing a PEP 442-sensitive node
//!    (unfinalized `__del__` instance, suspended generator needing
//!    finalization, or referent with a live weakref callback) until U14d.
//! 5. **`Hold`.** Materialize owning strong handles for every unblocked
//!    unreachable node so clearing one node cannot free another prematurely.
//! 6. **`Clear` (`tp_clear`).** Under `DEBUG_SAVEALL`, save Python-visible
//!    unreachable values for `gc.garbage` without clearing; otherwise break
//!    cycles via `clear_node` through each kind's canonical mutation API.
//! 7. **`Release`.** Drop `hold`, letting normal Rust `Rc::drop` free the
//!    broken cycles and queue collateral weakref/finalizer hooks.
//! 8. **Report.** Return the count of Python-visible objects collected (or
//!    saved under `DEBUG_SAVEALL`), excluding internal helper nodes.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use rustc_hash::FxBuildHasher;

use crate::environment::{CellSlot, EnvRef};
use crate::gc_registry::{
    GC_GENERATIONS, GcCollectingGuard, gc_enter_collecting, gc_merge_and_snapshot_candidates,
    gc_promote_survivors, gc_registry_poisoned,
};
use crate::gc_traverse::{GcEdgeSink, GcNodeKey, GcNodeRef, GcTraverse, GcVisitor};
use crate::object_model::{
    BuiltinState, BuiltinTypeOps, FrozenSetKey, GcHeldNode, GeneratorCell, PyClass, PyDict,
    PyInstance, PyModule, SetInner, UserFunction, Value, clear_node, for_each_edge,
    gc_node_ref_from_kind, gc_value_node, gc_value_payload_node, has_live_weakref_callbacks,
    hold_node, is_node_borrow_pinned, is_node_tracked, node_is_python_visible,
    node_needs_finalization, node_weakref_target_addr, strong_count,
    target_has_live_weakref_callback,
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
    /// release-mode safety veto and debug-mode cross-check.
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
    /// Number of uncollectable objects (`0` in U14c).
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

/// Disjoint-set (union-find) over node indices `0..n` with path halving.
struct UnionFind {
    parent: Vec<u32>,
}

impl UnionFind {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len as u32).collect(),
        }
    }

    #[inline]
    fn find(&mut self, mut x: u32) -> u32 {
        while self.parent[x as usize] != x {
            let grand = self.parent[self.parent[x as usize] as usize];
            self.parent[x as usize] = grand;
            x = grand;
        }
        x
    }

    #[inline]
    fn union(&mut self, a: u32, b: u32) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent[rb as usize] = ra;
        }
    }
}

/// Decide whether an unindexed target node discovered during `subtract_refs`
/// should be pulled into the candidate graph (pass-through) or ignored
/// (barrier).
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

        // Untracked mutable kinds become pass-through only in full (gen 2)
        // collections.
        GcNodeRef::Env(_) | GcNodeRef::Class(_) => full_collection,

        // Trackable kinds not already in `index`:
        // - If tracked (`GcLink != 0`), they belong to an older or permanent
        //   generation and are always barriers.
        // - If untracked (`GcLink == 0`, e.g., natively constructed exception
        //   instances or untracked iterators), they become pass-through in
        //   full collections and barriers in young collections.
        GcNodeRef::List(_)
        | GcNodeRef::Dict(_)
        | GcNodeRef::Set(_)
        | GcNodeRef::Instance(_)
        | GcNodeRef::Function(_)
        | GcNodeRef::Generator(_) => {
            if !full_collection {
                return false;
            }
            unsafe { !is_node_tracked(node) }
        }
    }
}

/// Edge sink for step 2 (`subtract_refs`): decrements `gc_refs` for each
/// internal edge, pulls pass-through targets into the worklist, records
/// internal edges for steps 3 and 4, and flags underflow.
struct SubtractSink<'a> {
    nodes: &'a mut Vec<NodeState>,
    index: &'a mut HashMap<GcNodeKey, u32, FxBuildHasher>,
    edges: &'a mut Vec<u32>,
    full_collection: bool,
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
        if !unsafe { is_pass_through(target, self.full_collection) } {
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

/// Run a cyclic garbage collection pass, acquiring the per-registry
/// re-entrancy guard automatically.
///
/// If a collection is already in progress on this interpreter group, returns
/// immediately with `reentered: true` and `collected: 0`.
pub fn gc_collect(options: GcCollectOptions<'_>) -> GcCollectReport {
    let Some(guard) = gc_enter_collecting() else {
        return GcCollectReport {
            reentered: true,
            ..Default::default()
        };
    };
    gc_collect_in_guard(&guard, options)
}

/// Run a cyclic garbage collection pass while the caller already holds
/// [`GcCollectingGuard`] (used by `gc.collect()` so the re-entrancy guard spans
/// `"start"`/`"stop"` callbacks and post-collection finalizer/weakref drains).
pub fn gc_collect_in_guard(
    _guard: &GcCollectingGuard,
    options: GcCollectOptions<'_>,
) -> GcCollectReport {
    let generation = options.generation.min(GC_GENERATIONS - 1);
    let full_collection = generation == GC_GENERATIONS - 1;

    // Step 0: Guard against a poisoned registry, validate links in debug
    // builds, and merge generations `0..generation` into `generation`.
    if gc_registry_poisoned() {
        gc_promote_survivors(generation);
        return GcCollectReport::default();
    }
    #[cfg(debug_assertions)]
    debug_assert_eq!(
        crate::gc_registry::gc_invalid_link_count(),
        0,
        "gc registry entry does not round-trip to its payload link"
    );

    let candidates = gc_merge_and_snapshot_candidates(generation);
    if candidates.is_empty() {
        gc_promote_survivors(generation);
        return GcCollectReport::default();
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
            return GcCollectReport {
                aborted_underflow: true,
                ..Default::default()
            };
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

    // Step 2: `subtract_refs` — iterative worklist over `nodes` (which grows as
    // pass-through nodes are discovered). Only one `RefCell` borrow is open at
    // a time.
    let mut edges: Vec<u32> = Vec::with_capacity(nodes.len() * 2);
    let mut aborted_underflow = false;
    let mut i = 0usize;
    while i < nodes.len() {
        if aborted_underflow {
            break;
        }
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
                nodes: &mut nodes,
                index: &mut index,
                edges: &mut edges,
                full_collection,
                aborted_underflow: &mut aborted_underflow,
            };
            let mut visitor = GcVisitor::new(&mut sink);
            // SAFETY: every registered candidate and discovered pass-through
            // allocation stays live through steps 1–4 because no values are
            // mutated or dropped until step 6.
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

    // Fail-safe underflow guard: abort the clear phase cleanly and leave every
    // object untouched rather than risking corrupting a live container.
    if aborted_underflow {
        gc_promote_survivors(generation);
        return GcCollectReport {
            aborted_underflow: true,
            ..Default::default()
        };
    }

    // Step 3: `move_unreachable` — seed reachability from every node with
    // external references (`gc_refs > 0`) and propagate over recorded edges.
    let mut queue: VecDeque<u32> = VecDeque::new();
    for (idx, state) in nodes.iter_mut().enumerate() {
        if state.gc_refs > 0 {
            state.reachable = true;
            queue.push_back(idx as u32);
        }
    }
    propagate_reachable(&mut nodes, &edges, &mut queue);

    // Step 4a: Active-register safety veto (and debug-build cross-check).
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

    // Promote surviving generations now, before any clearing or drops can
    // reuse registry slab entries.
    gc_promote_survivors(generation);

    // Fast exit if everything is reachable.
    if nodes.iter().all(|state| state.reachable) {
        return GcCollectReport::default();
    }

    // Step 4b: Union-find blocking of PEP 442-sensitive unreachable components
    // (unblocked in U14d once PEP 442 ordering is implemented).
    let mut uf = UnionFind::new(nodes.len());
    for (src, state) in nodes.iter().enumerate() {
        if state.reachable {
            continue;
        }
        for &dst in &edges[state.edge_start as usize..state.edge_end as usize] {
            if !nodes[dst as usize].reachable {
                uf.union(src as u32, dst);
            }
        }
    }

    let check_weakref_cbs = has_live_weakref_callbacks();
    let mut blocked_roots = vec![false; nodes.len()];
    for (idx, state) in nodes.iter().enumerate() {
        if state.reachable {
            continue;
        }
        let node = state.node;
        let sensitive = unsafe { node_needs_finalization(node) }
            || (check_weakref_cbs
                && unsafe { node_weakref_target_addr(node) }
                    .is_some_and(target_has_live_weakref_callback));
        if sensitive {
            let root = uf.find(idx as u32) as usize;
            blocked_roots[root] = true;
        }
    }

    let mut unblocked: Vec<u32> = Vec::new();
    for (idx, state) in nodes.iter().enumerate() {
        if !state.reachable && !blocked_roots[uf.find(idx as u32) as usize] {
            unblocked.push(idx as u32);
        }
    }
    if unblocked.is_empty() {
        return GcCollectReport::default();
    }

    // Step 5: `Hold` — materialize strong owners for every unblocked
    // unreachable node so clearing earlier nodes cannot free later nodes.
    let mut hold: Vec<GcHeldNode> = Vec::with_capacity(unblocked.len());
    let mut saved: Vec<Value> = Vec::new();
    let mut collected: usize = 0;

    for &idx in &unblocked {
        let node = nodes[idx as usize].node;
        // SAFETY: all allocations in `unblocked` are still live (nothing has
        // been mutated or dropped yet).
        let held = unsafe { hold_node(node) };
        if unsafe { node_is_python_visible(node) } {
            collected += 1;
            if options.save_all
                && let Some(val) = held.clone_value()
            {
                saved.push(val);
            }
        }
        hold.push(held);
    }

    // Step 6: `Clear` (`tp_clear`) — unless `DEBUG_SAVEALL` is active, break
    // outgoing strong edges through each kind's canonical mutation API.
    if !options.save_all {
        for &idx in &unblocked {
            // SAFETY: `hold` keeps every allocation in `unblocked` alive for
            // the entire loop.
            unsafe { clear_node(nodes[idx as usize].node) };
        }
    }

    // Step 7: `Release` — drop strong holds so normal Rust `Rc::drop` frees
    // the broken cycles and queues any collateral weakref / finalizer hooks.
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

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet};
    use std::rc::{Rc, Weak};

    use indexmap::IndexMap;

    use crate::environment::{CellSlot, Environment};
    use crate::gc_collect::{GcCollectOptions, gc_collect};
    use crate::gc_registry::{GcLink, gc_enter_collecting, gc_track, gc_tracked_count};
    use crate::gc_traverse::{GcNodeRef, GcTraverse, GcVisitor};
    use crate::object_model::{
        BuiltinState, BuiltinTypeOps, InstanceAttrs, ListInner, PyClass, PyDict, PyInstance, PyKey,
        UserFunction, UserFunctionKind, Value, WeakTarget, arm_finalizers, disarm_finalizers,
        gc_value_node, register_weakref,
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
            trampoline_arity: UserFunction::TRAMPOLINE_INELIGIBLE,
            self_bind: None,
            local_names: Rc::new(HashSet::new()),
            local_index: Rc::new(HashMap::new()),
            global_names: Rc::new(HashSet::new()),
            nonlocal_names: Rc::new(HashSet::new()),
            env: Environment::new(None),
            closure_cells,
            is_memo_pure: false,
            iterable_coroutine: Cell::new(false),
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

    #[test]
    fn gc_collect_blocks_del_and_weakref_callback_components_in_u14c() {
        on_fresh_registry(|| {
            // 1. Instance with `__del__` in a cycle is blocked in U14c.
            let mut attrs = IndexMap::new();
            attrs.insert("__del__".to_string(), Value::none());
            let del_cls = Rc::new(RefCell::new(PyClass::new(
                "DelNode", "DelNode", None, attrs,
            )));
            arm_finalizers();

            let del_inst = tracked_instance(&del_cls);
            let weak_del = Rc::downgrade(&del_inst);
            let peer_list = Value::list(vec![Value::py_instance(Rc::clone(&del_inst))]);
            let weak_peer = list_weak(&peer_list);
            del_inst.borrow_mut().attrs.insert("l", peer_list);
            drop(del_inst);

            let report = gc_collect(GcCollectOptions::default());
            assert_eq!(report.collected, 0);
            assert!(
                weak_del.upgrade().is_some(),
                "__del__ cycle blocked in U14c"
            );
            assert!(
                weak_peer.upgrade().is_some(),
                "peer in __del__ component also blocked"
            );

            // 2. Instance with a live weakref callback is blocked in U14c.
            let plain_cls = plain_class();
            let cb_inst = tracked_instance(&plain_cls);
            let weak_cb = Rc::downgrade(&cb_inst);
            let cb_val = Value::py_instance(Rc::clone(&cb_inst));
            let (_wt, target_addr) = WeakTarget::downgrade_value(&cb_val).expect("weakrefable");
            let dummy_wrapper = tracked_instance(&plain_cls);
            let alive = Rc::new(Cell::new(true));
            let callback = Rc::new(RefCell::new(Some(Value::int(1))));
            let handle_id = register_weakref(
                target_addr,
                0,
                Rc::downgrade(&dummy_wrapper),
                Rc::clone(&alive),
                Rc::clone(&callback),
            );
            cb_inst.borrow_mut().attrs.insert("me", cb_val);
            drop(cb_inst);

            let report2 = gc_collect(GcCollectOptions::default());
            assert_eq!(report2.collected, 0);
            assert!(
                weak_cb.upgrade().is_some(),
                "weakref-callback cycle blocked in U14c"
            );

            // Cleanup.
            crate::unregister_weakref(target_addr, handle_id);
            if let Some(rc) = weak_cb.upgrade() {
                rc.borrow_mut().attrs.clear();
            }
            if let Some(rc) = weak_del.upgrade() {
                rc.borrow_mut().attrs.clear();
            }
            if let Some(rc) = weak_peer.upgrade() {
                rc.items.borrow_mut().clear();
            }
            drop(dummy_wrapper);
            disarm_finalizers();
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
