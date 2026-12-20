// `gc` module — 100% native Rust implementation of Python 3.12's `gc`
// (garbage collector interface) module (issue #3246).
//
// Reference: <https://docs.python.org/3.12/library/gc.html>

use std::cell::{OnceCell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;

use pyrust_core::{
    BuiltinState, BuiltinTypeOps, CanonicalClassTag, CellSlot, EnvRef, FrozenSetKey, GcEdgeSink,
    GcVisitor, GeneratorCell, PyClass, PyInstance, PyModule, SetInner, UserFunction,
    gc_traverse_value_referents,
};
use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::native_state::is_any_native_state_ops;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, OptValueRef, OptionalArg, PyIndex, PyValue};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_suppresses_instance_dict, key_to_value,
    object_class_singleton, value_type_name_str,
};
use crate::value::{PyDict, PyKey, Value, ValueKind};

const DEBUG_STATS: i64 = 1;
const DEBUG_COLLECTABLE: i64 = 2;
const DEBUG_UNCOLLECTABLE: i64 = 4;
const DEBUG_SAVEALL: i64 = 32;
const DEBUG_LEAK: i64 = DEBUG_COLLECTABLE | DEBUG_UNCOLLECTABLE | DEBUG_SAVEALL;

/// Maximum number of live objects walked by `gc.get_objects()` /
/// `gc.get_referrers()` to guarantee bounded traversal time.
const MAX_GC_WALK_OBJECTS: usize = 50_000;

/// Bind the per-interpreter mutable `garbage` and `callbacks` lists onto a
/// freshly imported `gc` module instance.
pub(crate) fn prepare_module(interp: &Interpreter, module: &Value) {
    let ValueKind::PyModule(mod_rc) = module.kind() else {
        return;
    };
    let (garbage, callbacks) = {
        let state = interp.features().gc();
        (state.garbage.clone(), state.callbacks.clone())
    };
    let mut m = mod_rc.borrow_mut();
    m.insert_attr("garbage".to_string(), garbage);
    m.insert_attr("callbacks".to_string(), callbacks);
}

/// Return `true` when `value` matches CPython 3.12's `gc.is_tracked(obj)`.
fn is_tracked_value(value: &Value) -> bool {
    match value.kind() {
        ValueKind::None
        | ValueKind::Bool(_)
        | ValueKind::Int(_)
        | ValueKind::BigInt(_)
        | ValueKind::Float(_)
        | ValueKind::Str(_)
        | ValueKind::Bytes(_)
        | ValueKind::Complex(_, _)
        | ValueKind::Range { .. }
        | ValueKind::BigRange { .. }
        | ValueKind::NotImplemented
        | ValueKind::Ellipsis
        | ValueKind::BuiltinFunction(_) => false,
        ValueKind::Tuple(items) => !items.is_empty(),
        ValueKind::Dict(d) => d.is_gc_tracked(),
        ValueKind::List(_)
        | ValueKind::Set(_)
        | ValueKind::UserFunction(_)
        | ValueKind::PyClass(_)
        | ValueKind::PyModule(_)
        | ValueKind::BoundMethod { .. }
        | ValueKind::ClassBoundMethod { .. }
        | ValueKind::SuperProxy { .. }
        | ValueKind::SuperProxyClass { .. }
        | ValueKind::SuperProxyUnbound { .. }
        | ValueKind::Generator(_) => true,
        ValueKind::PyInstance(inst) => {
            let obj_cls = object_class_singleton();
            !Rc::ptr_eq(&inst.borrow().class, &obj_cls)
        }
        ValueKind::BuiltinObject { .. } => {
            if let Some(inst_rc) = pyrust_builtins::instance_dict::as_instance_rc(value) {
                return inst_rc
                    .try_borrow()
                    .is_ok_and(|inst| inst.attrs.is_dict_tracked());
            }
            pyrust_builtins::frozenset::as_items(value).is_some()
                || pyrust_builtins::frame::is_frame(value)
                || pyrust_builtins::code::is_code(value)
                || pyrust_builtins::cell::is_cell(value)
                || pyrust_builtins::traceback::is_traceback(value)
                || pyrust_builtins::property::property_partial_slot(value).is_some()
                || pyrust_builtins::mapping_proxy::is_mapping_proxy(value)
                || pyrust_builtins::classmethod::is_static_method_any(value)
                || pyrust_builtins::classmethod::is_class_method_any(value)
                || pyrust_builtins::classmethod::as_bound_method_any(value).is_some()
                || pyrust_builtins::classmethod::as_class_bound_any(value).is_some()
        }
    }
}

/// Sink that materialises Python-visible direct referents from [`GcVisitor`].
struct ReferentSink<'a> {
    out: &'a mut Vec<Value>,
    /// When the traversed root is itself a Python `cell` object, expand its
    /// `CellSlot` directly into `cell_contents` rather than re-wrapping the
    /// cell object.
    unwrap_cell_direct: bool,
}

impl GcEdgeSink for ReferentSink<'_> {
    fn include_internal_caches(&self) -> bool {
        false
    }

    fn visit_value(&mut self, value: &Value) {
        if value.is_unset() {
            return;
        }
        if let ValueKind::BuiltinObject { ops, state } = value.kind()
            && is_any_native_state_ops(ops)
        {
            let mut visitor = GcVisitor::new(self);
            let _ = ops.gc_traverse(state, &mut visitor);
            return;
        }
        self.out.push(value.clone());
    }

    fn visit_key(&mut self, key: &PyKey) {
        self.out.push(key_to_value(key.clone()));
    }

    fn visit_dict(&mut self, rc: &Rc<RefCell<PyDict>>) {
        self.out.push(Value::dict_shared(Rc::clone(rc)));
    }

    fn visit_set(&mut self, rc: &Rc<SetInner>) {
        self.out.push(Value::set_shared(Rc::clone(rc)));
    }

    fn visit_instance(&mut self, rc: &Rc<RefCell<PyInstance>>) {
        self.out.push(Value::py_instance(Rc::clone(rc)));
    }

    fn visit_class(&mut self, rc: &Rc<RefCell<PyClass>>) {
        self.out.push(Value::py_class(Rc::clone(rc)));
    }

    fn visit_function(&mut self, rc: &Rc<UserFunction>) {
        self.out.push(Value::user_function(Rc::clone(rc)));
    }

    fn visit_generator(&mut self, rc: &Rc<GeneratorCell>) {
        self.out.push(Value::generator_shared(Rc::clone(rc)));
    }

    fn visit_module(&mut self, rc: &Rc<RefCell<PyModule>>) {
        self.out.push(Value::py_module(Rc::clone(rc)));
    }

    fn visit_env(&mut self, rc: &EnvRef) {
        if let Ok(env) = rc.try_borrow()
            && let Some(globals) = env.namespace_explicit_globals()
        {
            self.visit_value(&globals);
        }
    }

    fn visit_cell(&mut self, cell: &CellSlot) {
        if self.unwrap_cell_direct {
            if let Some(val) = cell.get() {
                self.visit_value(&val);
            }
        } else {
            self.out.push(pyrust_builtins::cell::cell(cell.clone()));
        }
    }

    fn visit_value_box(&mut self, rc: &Rc<RefCell<Value>>) {
        if let Ok(val) = rc.try_borrow() {
            self.visit_value(&val);
        }
    }

    fn visit_once_value_box(&mut self, rc: &Rc<OnceCell<Value>>) {
        if let Some(val) = rc.get() {
            self.visit_value(val);
        }
    }

    fn visit_frozenset_key(&mut self, rc: &Rc<FrozenSetKey>) {
        for key in rc.items().iter() {
            self.visit_key(key);
        }
    }

    fn visit_builtin_state(&mut self, ops: &'static dyn BuiltinTypeOps, rc: &BuiltinState) {
        if is_any_native_state_ops(ops) {
            let mut visitor = GcVisitor::new(self);
            let _ = ops.gc_traverse(rc, &mut visitor);
        } else {
            self.out
                .push(Value::builtin_object_shared(ops, Rc::clone(rc)));
        }
    }
}

/// Return `true` if `class` inherits from any built-in C base other than
/// `object` (e.g. `list`, `dict`, `int`, `str`, `BaseException`). In CPython
/// 3.12 those subclasses lack `Py_TPFLAGS_INLINE_VALUES`, so their first
/// attribute store materialises an instance `__dict__` immediately.
fn class_has_non_object_builtin_base(class: &Rc<RefCell<PyClass>>) -> bool {
    let Ok(borrowed) = class.try_borrow() else {
        return false;
    };
    if let Some(tag) = borrowed.canonical_tag
        && tag != CanonicalClassTag::Object
    {
        return true;
    }
    if borrowed
        .base
        .as_ref()
        .is_some_and(class_has_non_object_builtin_base)
    {
        return true;
    }
    borrowed
        .extra_bases
        .iter()
        .any(class_has_non_object_builtin_base)
}

/// Collect the direct Python referents of `value` into `out` via [`GcVisitor`].
fn collect_direct_referents(value: &Value, out: &mut Vec<Value>) {
    if let ValueKind::PyModule(m) = value.kind() {
        // The live dict is handed to Python code here, so it must list
        // every attribute, including the still-deferred ones.
        let exposed = m
            .try_borrow_mut()
            .ok()
            .and_then(|mut module| module.exposed_live_namespace());
        let Ok(b) = m.try_borrow() else {
            return;
        };
        if let Some(live_dict) = exposed.or_else(|| b.live_namespace()) {
            out.push(live_dict);
        } else {
            // `attrs_snapshot` also yields deferred (not yet materialized)
            // attributes such as lazily-built `builtins` classes.
            for (_, v) in b.attrs_snapshot() {
                out.push(v);
            }
        }
        return;
    }

    // An `instance_dict` proxy models CPython's split-table instance `__dict__`
    // (`h.__dict__`). Its Python-level referents are the inline attribute
    // values (not the owning `PyInstance`, which owns the proxy).
    if let Some(inst_rc) = pyrust_builtins::instance_dict::as_instance_rc(value) {
        let Ok(inst) = inst_rc.try_borrow() else {
            return;
        };
        let mut sink = ReferentSink {
            out,
            unwrap_cell_direct: false,
        };
        for (_, v) in inst.attrs.iter() {
            sink.visit_value(v);
        }
        return;
    }

    // Match CPython 3.12's `instance -> instance.__dict__ -> values` graph
    // (#4057) without altering internal cyclic GC edge traversal:
    // - bare `object()` has no referents (`tp_traverse == NULL`)
    // - replaced `__dict__` (`obj.__dict__ = d`) reports `d`, not stale inline
    //   `entries`
    // - exposed `__dict__` (or a non-empty builtin-subclass dict) reports the
    //   instance's `__dict__` proxy rather than its attribute values directly
    // - unexposed plain-class instances (CPython PEP 659 inline values) and
    //   `__slots__`-only instances report inline/slot values directly
    // - C-style native slots and `__slots__` member slots are always direct
    //   referents of the instance; builtin subclass payloads (`list`, `dict`,
    //   `set`, `tuple`, ...) forward their elements directly.
    if let ValueKind::PyInstance(inst_rc) = value.kind() {
        let Ok(inst) = inst_rc.try_borrow() else {
            return;
        };
        if Rc::ptr_eq(&inst.class, &object_class_singleton()) {
            return;
        }
        let mut sink = ReferentSink {
            out,
            unwrap_cell_direct: false,
        };
        sink.visit_class(&inst.class);
        if let Some(d) = inst.attrs.dict_ref() {
            sink.visit_value(d);
        } else if !class_suppresses_instance_dict(&inst.class)
            && (inst.attrs.is_dict_exposed()
                || (!inst.attrs.inline_is_empty()
                    && (inst.attrs.builtin_data().is_some()
                        || class_has_non_object_builtin_base(&inst.class))))
        {
            inst.attrs.mark_dict_exposed();
            let proxy = pyrust_builtins::instance_dict::instance_dict(Rc::clone(inst_rc));
            sink.visit_value(&proxy);
        } else {
            for (_, v) in inst.attrs.iter() {
                sink.visit_value(v);
            }
        }
        inst.attrs.for_each_slot_value(|v| sink.visit_value(v));
        if let Some(bd) = inst.attrs.builtin_data() {
            let mut visitor = GcVisitor::new(&mut sink);
            let _ = gc_traverse_value_referents(bd, &mut visitor);
        }
        return;
    }

    if let ValueKind::UserFunction(func) = value.kind() {
        // Materialize pending lazy annotations into a live dict so
        // `gc.get_referents(f)` observes the dict referent instead of raw
        // internal pending values (#4149). Unannotated functions (`Empty`)
        // remain unmaterialized, matching CPython 3.12.3.
        func.materialize_annotations_if_pending();
    }

    let unwrap_cell_direct = pyrust_builtins::cell::is_cell(value);
    let mut sink = ReferentSink {
        out,
        unwrap_cell_direct,
    };
    let mut visitor = GcVisitor::new(&mut sink);
    let _ = gc_traverse_value_referents(value, &mut visitor);
}

/// Return `true` when `value` has already been finalized under PEP 442.
fn is_finalized_value(value: &Value) -> bool {
    match value.kind() {
        ValueKind::PyInstance(inst) => inst
            .try_borrow()
            .is_ok_and(|instance| instance.attrs.is_finalized()),
        ValueKind::Generator(cell) => cell
            .try_borrow()
            .ok()
            .and_then(|state| {
                state
                    .downcast_ref::<crate::interpreter::GeneratorFrame>()
                    .map(|frame| frame.finalized)
            })
            .unwrap_or(false),
        _ => false,
    }
}

/// Walk reachable live tracked objects from interpreter roots (module globals,
/// active VM frames, module cache, and `sys.modules`).
fn collect_live_tracked_objects(interp: &Interpreter) -> Vec<Value> {
    let mut visited: HashSet<i64> = HashSet::new();
    let mut queue: VecDeque<Value> = VecDeque::new();
    let mut tracked: Vec<Value> = Vec::new();

    let enqueue = |val: Value, visited: &mut HashSet<i64>, queue: &mut VecDeque<Value>| {
        if val.is_unset() {
            return;
        }
        if !is_tracked_value(&val) {
            return;
        }
        let oid = val.object_id().as_int().unwrap_or(0);
        if oid != 0 && visited.insert(oid) {
            queue.push_back(val);
        }
    };

    // 1. Active VM frame registers.
    for view in &interp.vm_frame_views {
        // SAFETY: active frame views on `vm_frame_views` point to live register slices.
        let regs = unsafe { std::slice::from_raw_parts(view.regs_ptr.as_ptr(), view.regs_len) };
        for v in regs {
            if !v.is_unset() {
                enqueue(v.clone(), &mut visited, &mut queue);
            }
        }
    }

    // 2. Interpreter environment chain.
    let mut env_cursor = Some(Rc::clone(&interp.env));
    while let Some(env_rc) = env_cursor {
        let env_ref = env_rc.borrow();
        if let Some(dict_val) = env_ref.namespace_explicit_globals() {
            enqueue(dict_val, &mut visited, &mut queue);
        }
        for v in env_ref.namespace_values().values() {
            enqueue(v.clone(), &mut visited, &mut queue);
        }
        env_cursor = env_ref.parent.as_ref().map(Rc::clone);
    }

    // 3. Cached modules.
    for m in interp.cold.module_cache.borrow().values() {
        enqueue(m.clone(), &mut visited, &mut queue);
    }

    let mut referents = Vec::new();
    while let Some(obj) = queue.pop_front() {
        if tracked.len() >= MAX_GC_WALK_OBJECTS {
            break;
        }
        referents.clear();
        collect_direct_referents(&obj, &mut referents);
        tracked.push(obj);
        for child in referents.drain(..) {
            if tracked.len() + queue.len() >= MAX_GC_WALK_OBJECTS {
                break;
            }
            enqueue(child, &mut visited, &mut queue);
        }
    }

    tracked
}

/// Every object CPython's `gc.get_objects()` would list: the GC registry's
/// generations 0–2 (U14b), plus objects reachable from the interpreter roots
/// that are not registered at all (natively built instances, classes,
/// modules, cells, ...). Registered objects found by the root walk are
/// skipped, so frozen objects stay hidden as in CPython and nothing is
/// listed twice.
fn collect_gc_universe(interp: &Interpreter) -> Vec<Value> {
    let walked = collect_live_tracked_objects(interp);
    let permanent: HashSet<usize> =
        pyrust_core::gc_generation_payload_addrs(pyrust_core::GC_PERMANENT_GENERATION)
            .into_iter()
            .collect();
    let mut registered: HashSet<usize> = permanent.clone();
    for generation in 0..pyrust_core::GC_GENERATIONS {
        registered.extend(pyrust_core::gc_generation_payload_addrs(generation));
    }
    let mut objects = Vec::new();
    for generation in 0..pyrust_core::GC_GENERATIONS {
        objects.extend(pyrust_core::gc_generation_values(generation));
    }
    let mut seen_instance_dicts: HashSet<usize> = HashSet::new();
    for value in walked {
        if pyrust_core::gc_value_payload_addr(&value).is_some_and(|addr| registered.contains(&addr))
        {
            continue;
        }
        if let Some(inst_rc) = pyrust_builtins::instance_dict::as_instance_rc(&value) {
            let addr = Rc::as_ptr(&inst_rc) as usize;
            if permanent.contains(&addr) || !seen_instance_dicts.insert(addr) {
                continue;
            }
        }
        objects.push(value);
    }
    // Include tracked `instance_dict` proxies owned by registered instances
    // that were not reached by the root walk (e.g. unreachable cycles before
    // `gc.collect()`).
    let mut extra_dicts = Vec::new();
    for obj in &objects {
        if let ValueKind::PyInstance(inst_rc) = obj.kind() {
            let addr = Rc::as_ptr(inst_rc) as usize;
            if !seen_instance_dicts.contains(&addr)
                && inst_rc.try_borrow().is_ok_and(|inst| {
                    inst.attrs.dict_ref().is_none()
                        && inst.attrs.is_dict_exposed()
                        && inst.attrs.is_dict_tracked()
                })
                && seen_instance_dicts.insert(addr)
            {
                extra_dicts.push(pyrust_builtins::instance_dict::instance_dict(Rc::clone(
                    inst_rc,
                )));
            }
        }
    }
    objects.extend(extra_dicts);
    objects
}

/// `_Py_convert_optional_to_ssize_t` for `gc.get_objects(generation)`, then
/// CPython 3.12's range checks; `None` (and its C default `-1`) mean "all".
fn get_objects_generation(interp: &mut Interpreter, generation: &Value) -> Result<Option<usize>> {
    if generation.is_none() {
        return Ok(None);
    }
    let Some(resolved) = interp.try_value_to_index(generation)? else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "argument should be integer or None, not '{}'",
                value_type_name_str(generation)
            ),
        ));
    };
    let index = PyIndex::try_from_value(&resolved, "get_objects", "generation")?;
    let Some(generation) = index.as_isize() else {
        return Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t",
        ));
    };
    match generation {
        -1 => Ok(None),
        g if g < 0 => Err(PyError::named(
            "ValueError",
            "generation parameter cannot be negative",
        )),
        g if g as usize >= pyrust_core::GC_GENERATIONS => Err(PyError::named(
            "ValueError",
            format!(
                "generation parameter must be less than the number of available generations ({})",
                pyrust_core::GC_GENERATIONS
            ),
        )),
        g => Ok(Some(g as usize)),
    }
}

fn current_callbacks_snapshot(interp: &mut Interpreter) -> Vec<Value> {
    let cb_list = interp
        .cold
        .module_cache
        .borrow()
        .get("gc")
        .and_then(|m| match m.kind() {
            ValueKind::PyModule(mod_rc) => mod_rc.borrow().get_attr_value("callbacks"),
            _ => None,
        })
        .unwrap_or_else(|| interp.features().gc().callbacks.clone());
    interp.collect_iterable(&cb_list).unwrap_or_default()
}

fn current_garbage_list(interp: &Interpreter) -> Value {
    interp
        .cold
        .module_cache
        .borrow()
        .get("gc")
        .and_then(|m| match m.kind() {
            ValueKind::PyModule(mod_rc) => mod_rc.borrow().get_attr_value("garbage"),
            _ => None,
        })
        .filter(|v| matches!(v.kind(), ValueKind::List(_)))
        .unwrap_or_else(|| interp.features().gc().garbage.clone())
}

/// Whether `gc.callbacks` currently holds anything to call.
pub(crate) fn has_gc_callbacks(interp: &mut Interpreter) -> bool {
    !current_callbacks_snapshot(interp).is_empty()
}

/// Whether automatic collection is enabled (`gc.isenabled()`).
pub(crate) fn gc_is_enabled(interp: &Interpreter) -> bool {
    interp.features().gc().enabled
}

/// Which callbacks a [`collect_cycles`] run makes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CollectCallbacks {
    /// `gc.collect()` and `PyGC_Collect()`: `gc.callbacks` see the `"start"`
    /// and `"stop"` phases (`gc_collect_with_callback`).
    Gc,
    /// `_PyGC_CollectNoFail`: no `gc.callbacks`; weakref callbacks run.
    WeakrefOnly,
    /// The last collection at exit, after `__main__`'s globals were rebound
    /// to `None`: CPython frees that namespace, with the weakref objects in
    /// it, as one garbage set, so none of their callbacks run. Queued weakref
    /// callbacks are dropped instead of called.
    Silent,
}

/// One full cyclic collection of `generation` the way CPython's
/// `gc_collect_main` runs it, shared by `gc.collect()` and the collections at
/// interpreter exit (U14d). Returns the number of objects collected, or `0`
/// for a nested call made while a collection is already running (from a
/// callback or finalizer).
pub(crate) fn collect_cycles(
    interp: &mut Interpreter,
    generation: i64,
    mode: CollectCallbacks,
) -> i64 {
    // Re-entrancy guard (CPython 3.12): nested collections from callbacks or
    // finalizers return `0` without running.
    let Some(guard) = pyrust_core::gc_enter_collecting() else {
        return 0;
    };

    let with_callbacks = mode == CollectCallbacks::Gc;
    invoke_gc_callbacks(interp, with_callbacks, "start", generation, 0, 0);
    let drain_weakref_callbacks = |interp: &mut Interpreter| {
        if !pyrust_core::has_pending_weakref_callbacks() {
            return;
        }
        if mode == CollectCallbacks::Silent {
            drop(pyrust_core::take_pending_weakref_callbacks());
        } else {
            interp.drain_pending_weakref_callbacks();
        }
    };

    // Drain already-queued weakref callbacks, finalizers, and deferred
    // iteration exits before inspecting the object graph (#3341, #3663).
    drain_weakref_callbacks(interp);
    if pyrust_core::has_pending_finalizers() {
        interp.run_pending_finalizers();
    }
    crate::builtin_modules::weakref::run_deferred_iteration_exits(interp);

    let save_all = (interp.features().gc().debug & DEBUG_SAVEALL) != 0;
    let mut collection = {
        let root_slices: Vec<&[Value]> = interp
            .vm_frame_views
            .iter()
            .map(|view| unsafe {
                // SAFETY: active frame views on `vm_frame_views` point to
                // live register slices; values are read without cloning, and
                // only inside `gc_collect_begin`, before any Python code runs.
                std::slice::from_raw_parts(view.regs_ptr.as_ptr(), view.regs_len)
            })
            .collect();
        pyrust_core::gc_collect_begin(
            &guard,
            pyrust_core::GcCollectOptions {
                generation: generation as usize,
                save_all,
                root_values: &root_slices,
                veto_nodes: &[],
            },
        )
    };

    // PEP 442 step 5a (`handle_weakrefs`): weakrefs to the garbage are
    // already cleared; call back the ones whose weakref object outlives it,
    // before any finalizer runs.
    drain_weakref_callbacks(interp);
    // Step 5b (`finalize_garbage`): `__del__` and suspended-generator
    // `finally` blocks, each at most once. A finalizer may resurrect its
    // object; `finish` then leaves it alive.
    while let Some(object) = collection.next_finalizer() {
        interp.run_finalizer(object);
    }
    let report = collection.finish();

    if !report.saved.is_empty() {
        let garbage_list = current_garbage_list(interp);
        let _ = garbage_list.list_extend(report.saved);
    }

    // Drain collateral weakref callbacks, finalizers, and deferred
    // iteration exits triggered by releasing broken cycles.
    drain_weakref_callbacks(interp);
    if pyrust_core::has_pending_finalizers() {
        interp.run_pending_finalizers();
    }
    crate::builtin_modules::weakref::run_deferred_iteration_exits(interp);
    drain_weakref_callbacks(interp);

    let collected = report.collected as i64;
    let uncollectable = report.uncollectable as i64;
    {
        let mut state = interp.features().gc_mut();
        let gen_idx = generation as usize;
        state.stats[gen_idx].0 += 1;
        state.stats[gen_idx].1 += collected;
        state.stats[gen_idx].2 += uncollectable;
        // CPython's `gc_collect_main` counter update; the young count was
        // reset by the registry during survivor promotion.
        match gen_idx {
            0 => state.older_counts.0 += 1,
            1 => {
                state.older_counts.0 = 0;
                state.older_counts.1 += 1;
            }
            _ => state.older_counts = (0, 0),
        }
    }

    invoke_gc_callbacks(
        interp,
        with_callbacks,
        "stop",
        generation,
        collected,
        uncollectable,
    );
    drop(guard);
    collected
}

/// An automatic collection (U14e), CPython 3.12's `_Py_RunGC` →
/// `gc_collect_generations`: collect the oldest generation whose count
/// exceeds its threshold, through the same path as `gc.collect(generation)`
/// (callbacks, stats, counts). A full collection is skipped while fewer than
/// a quarter of the long-lived objects are new since the last one; the next
/// younger generation is then considered instead. Returns the number of
/// objects collected.
pub(crate) fn collect_automatic(interp: &mut Interpreter) -> i64 {
    let (enabled, thresholds, (count1, count2)) = {
        let state = interp.features().gc();
        (state.enabled, state.thresholds, state.older_counts)
    };
    // Re-mirror this interpreter's settings: the hot registry is shared by
    // every interpreter of the thread's group, and a trigger that disagrees
    // with them would make each allocation re-request a collection that
    // never runs.
    pyrust_core::gc_set_enabled(enabled);
    pyrust_core::gc_set_threshold0(thresholds.0);
    if !enabled {
        return 0;
    }
    let counts = [i64::from(pyrust_core::gc_young_count()), count1, count2];
    let thresholds = [thresholds.0, thresholds.1, thresholds.2];
    for generation in (0..pyrust_core::GC_GENERATIONS).rev() {
        if counts[generation] <= thresholds[generation] {
            continue;
        }
        if generation == pyrust_core::GC_GENERATIONS - 1
            && !pyrust_core::gc_full_collection_allowed()
        {
            continue;
        }
        return collect_cycles(interp, generation as i64, CollectCallbacks::Gc);
    }
    0
}

fn invoke_gc_callbacks(
    interp: &mut Interpreter,
    enabled: bool,
    phase: &str,
    generation: i64,
    collected: i64,
    uncollectable: i64,
) {
    if !enabled || !has_gc_callbacks(interp) {
        return;
    }
    // CPython's `invoke_gc_callback` hands every callback of a phase the same
    // `phase` and `info` objects.
    let mut info = PyDict::default();
    info.insert(PyKey::str_from("generation"), Value::int(generation));
    info.insert(PyKey::str_from("collected"), Value::int(collected));
    info.insert(PyKey::str_from("uncollectable"), Value::int(uncollectable));
    let args = [
        ExpandedCallArg {
            name: None,
            value: Value::string(phase),
        },
        ExpandedCallArg {
            name: None,
            value: Value::dict(info),
        },
    ];
    // CPython walks the live `gc.callbacks` list by index for each phase, so a
    // callback that removes itself during "start" is absent at "stop", and one
    // that mutates the list shifts the positions still to be visited.
    let mut index = 0;
    while let Some(cb) = current_callbacks_snapshot(interp).get(index).cloned() {
        // A failing callback is reported with `PyErr_WriteUnraisable(cb)`.
        interp.call_reporting_unraisable(cb, &args);
        index += 1;
    }
}

pyrust_module! {
    constants {
        "DEBUG_STATS"         => Value::int(DEBUG_STATS),
        "DEBUG_COLLECTABLE"   => Value::int(DEBUG_COLLECTABLE),
        "DEBUG_UNCOLLECTABLE" => Value::int(DEBUG_UNCOLLECTABLE),
        "DEBUG_SAVEALL"       => Value::int(DEBUG_SAVEALL),
        "DEBUG_LEAK"          => Value::int(DEBUG_LEAK),
        // Replaced per-interpreter in `gc::prepare_module`.
        "garbage"             => Value::list(Vec::new()),
        "callbacks"           => Value::list(Vec::new()),
    }

    fn enable() -> Result<Value> {
        _interp.features().gc_mut().enabled = true;
        pyrust_core::gc_set_enabled(true);
        Ok(Value::none())
    }

    fn disable() -> Result<Value> {
        _interp.features().gc_mut().enabled = false;
        pyrust_core::gc_set_enabled(false);
        Ok(Value::none())
    }

    fn isenabled() -> Result<Value> {
        Ok(Value::bool_(_interp.features().gc().enabled))
    }

    fn collect(#[default(OptionalArg::Omitted)] generation: OptValueRef<'_>) -> Result<Value> {
        let generation_num = match generation.as_value() {
            None => 2i64,
            Some(v) => PyIndex::try_from_value_with_interp(_interp, v, "collect", "generation")?
                .expect_i64("collect", "generation")?,
        };
        if !(0..=2).contains(&generation_num) {
            return Err(PyError::named("ValueError", "invalid generation"));
        }
        Ok(Value::int(collect_cycles(
            _interp,
            generation_num,
            CollectCallbacks::Gc,
        )))
    }

    fn get_count() -> Result<Value> {
        let c0 = i64::from(pyrust_core::gc_young_count());
        let (c1, c2) = _interp.features().gc().older_counts;
        Ok(Value::tuple(vec![
            Value::int(c0),
            Value::int(c1),
            Value::int(c2),
        ]))
    }

    fn get_threshold() -> Result<Value> {
        let (t0, t1, t2) = _interp.features().gc().thresholds;
        Ok(Value::tuple(vec![
            Value::int(t0),
            Value::int(t1),
            Value::int(t2),
        ]))
    }

    fn set_threshold(
        #[positional_only] threshold0: PyIndex,
        #[positional_only] #[default(None)] threshold1: Option<PyIndex>,
        #[positional_only] #[default(None)] threshold2: Option<PyIndex>,
    ) -> Result<Value> {
        let t0 = threshold0.expect_i64("set_threshold", "threshold0")?;
        let t1 = match threshold1 {
            Some(v) => Some(v.expect_i64("set_threshold", "threshold1")?),
            None => None,
        };
        let t2 = match threshold2 {
            Some(v) => Some(v.expect_i64("set_threshold", "threshold2")?),
            None => None,
        };
        pyrust_core::gc_set_threshold0(t0);
        let mut state = _interp.features().gc_mut();
        state.thresholds.0 = t0;
        if let Some(v1) = t1 {
            state.thresholds.1 = v1;
        }
        if let Some(v2) = t2 {
            state.thresholds.2 = v2;
        }
        Ok(Value::none())
    }

    fn get_debug() -> Result<Value> {
        Ok(Value::int(_interp.features().gc().debug))
    }

    fn set_debug(#[positional_only] flags: PyIndex) -> Result<Value> {
        let f = flags.expect_i64("set_debug", "flags")?;
        _interp.features().gc_mut().debug = f;
        Ok(Value::none())
    }

    fn get_objects(#[default(OptionalArg::Omitted)] generation: OptValueRef<'_>) -> Result<Value> {
        let generation = match generation.as_value() {
            None => None,
            Some(v) => get_objects_generation(_interp, v)?,
        };
        _interp.emit_audit_event_with("gc.get_objects", |_| {
            Ok([Value::int(generation.map_or(-1, |g| g as i64))])
        })?;
        match generation {
            None => Ok(Value::list(collect_gc_universe(_interp))),
            Some(generation) => Ok(Value::list(pyrust_core::gc_generation_values(generation))),
        }
    }

    fn get_referents(#[varargs] objs: &[Value]) -> Result<Value> {
        _interp.emit_audit_event_with("gc.get_referents", |_| Ok([Value::tuple(objs.to_vec())]))?;
        let mut out = Vec::new();
        for obj in objs {
            collect_direct_referents(obj, &mut out);
        }
        Ok(Value::list(out))
    }

    fn get_referrers(#[varargs] objs: &[Value]) -> Result<Value> {
        _interp.emit_audit_event_with("gc.get_referrers", |_| Ok([Value::tuple(objs.to_vec())]))?;
        if objs.is_empty() {
            return Ok(Value::list(Vec::new()));
        }
        let universe = collect_gc_universe(_interp);
        let mut referrers = Vec::new();
        let mut refs = Vec::new();
        for candidate in universe {
            refs.clear();
            collect_direct_referents(&candidate, &mut refs);
            if refs
                .iter()
                .any(|r| objs.iter().any(|target| r.is_identical_to(target)))
            {
                referrers.push(candidate);
            }
        }
        Ok(Value::list(referrers))
    }

    fn get_stats() -> Result<Value> {
        let stats = _interp.features().gc().stats;
        let mut out = Vec::with_capacity(3);
        for (collections, collected, uncollectable) in stats {
            let mut d = PyDict::default();
            d.insert(PyKey::str_from("collections"), Value::int(collections));
            d.insert(PyKey::str_from("collected"), Value::int(collected));
            d.insert(PyKey::str_from("uncollectable"), Value::int(uncollectable));
            out.push(Value::dict(d));
        }
        Ok(Value::list(out))
    }

    fn is_tracked(#[positional_only] obj: PyValue) -> Result<Value> {
        Ok(Value::bool_(is_tracked_value(&obj.0)))
    }

    fn is_finalized(#[positional_only] obj: PyValue) -> Result<Value> {
        Ok(Value::bool_(is_finalized_value(&obj.0)))
    }

    fn freeze() -> Result<Value> {
        pyrust_core::gc_freeze();
        _interp.features().gc_mut().older_counts = (0, 0);
        Ok(Value::none())
    }

    fn unfreeze() -> Result<Value> {
        pyrust_core::gc_unfreeze();
        Ok(Value::none())
    }

    fn get_freeze_count() -> Result<Value> {
        Ok(Value::int(pyrust_core::gc_freeze_count() as i64))
    }
}
