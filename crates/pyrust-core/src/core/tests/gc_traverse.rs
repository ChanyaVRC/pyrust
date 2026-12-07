// ─────────────────────────────────────────────────────────────────────────────
// U14a GC traversal protocol & exactness property tests
// ─────────────────────────────────────────────────────────────────────────────

use std::any::Any;
use std::cell::OnceCell;
use std::collections::VecDeque;

use crate::environment::CellSlot;
use crate::gc_traverse::{GcEdgeSink, GcNodeKey, GcNodeKind, GcNodeRef, GcTraverse, GcVisitor};

/// Exact two-level graph collector sink for testing the refcount invariant:
/// every edge reported by `for_each_edge` maps to its exact target `GcNodeRef`.
struct ExactGraphSink {
    edges: Vec<GcNodeRef>,
}

impl ExactGraphSink {
    fn new() -> Self {
        Self { edges: Vec::new() }
    }
}

impl GcEdgeSink for ExactGraphSink {
    fn visit_value(&mut self, value: &Value) {
        if let Some(node) = gc_value_node(value) {
            self.edges.push(node);
        }
    }

    fn visit_dict(&mut self, rc: &Rc<RefCell<PyDict>>) {
        self.edges.push(GcNodeRef::Dict(Rc::as_ptr(rc)));
    }

    fn visit_set(&mut self, rc: &Rc<SetInner>) {
        self.edges.push(GcNodeRef::Set(Rc::as_ptr(rc)));
    }

    fn visit_instance(&mut self, rc: &Rc<RefCell<PyInstance>>) {
        self.edges.push(GcNodeRef::Instance(Rc::as_ptr(rc)));
    }

    fn visit_class(&mut self, rc: &Rc<RefCell<PyClass>>) {
        self.edges.push(GcNodeRef::Class(Rc::as_ptr(rc)));
    }

    fn visit_function(&mut self, rc: &Rc<UserFunction>) {
        self.edges.push(GcNodeRef::Function(Rc::as_ptr(rc)));
    }

    fn visit_generator(&mut self, rc: &Rc<GeneratorCell>) {
        self.edges.push(GcNodeRef::Generator(Rc::as_ptr(rc)));
    }

    fn visit_module(&mut self, rc: &Rc<RefCell<PyModule>>) {
        self.edges.push(GcNodeRef::Module(Rc::as_ptr(rc)));
    }

    fn visit_env(&mut self, rc: &crate::environment::EnvRef) {
        self.edges.push(GcNodeRef::Env(Rc::as_ptr(rc)));
    }

    fn visit_cell(&mut self, cell: &CellSlot) {
        self.edges.push(GcNodeRef::Cell(cell.as_ptr()));
    }

    fn visit_value_box(&mut self, rc: &Rc<RefCell<Value>>) {
        self.edges.push(GcNodeRef::ValueBox(Rc::as_ptr(rc)));
    }

    fn visit_once_value_box(&mut self, rc: &Rc<OnceCell<Value>>) {
        self.edges.push(GcNodeRef::OnceValueBox(Rc::as_ptr(rc)));
    }

    fn visit_frozenset_key(&mut self, rc: &Rc<FrozenSetKey>) {
        self.edges.push(GcNodeRef::FrozenSetKey(Rc::as_ptr(rc)));
    }

    fn visit_builtin_state(&mut self, ops: &'static dyn BuiltinTypeOps, rc: &BuiltinState) {
        self.edges.push(GcNodeRef::Builtin {
            ops,
            state: Rc::as_ptr(rc),
        });
    }
}

/// Traverse the full reachable graph from `roots` (a map of external test
/// handle counts per root node) and verify the exactness invariant:
/// for every visited node, `in_edges_from_graph + external_handles == strong_count`.
fn assert_graph_exactness(roots: &[(GcNodeRef, usize)]) {
    let mut external: HashMap<GcNodeKey, usize> = HashMap::new();
    let mut visited: HashMap<GcNodeKey, GcNodeRef> = HashMap::new();
    let mut queue: VecDeque<GcNodeRef> = VecDeque::new();

    for &(node, count) in roots {
        let key = node.key();
        *external.entry(key).or_insert(0) += count;
        if visited.insert(key, node).is_none() {
            queue.push_back(node);
        }
    }

    let mut in_edges: HashMap<GcNodeKey, usize> = HashMap::new();
    while let Some(node) = queue.pop_front() {
        let mut sink = ExactGraphSink::new();
        let mut visitor = GcVisitor::new(&mut sink);
        let outcome = unsafe { for_each_edge(node, &mut visitor) };
        assert_eq!(
            outcome,
            GcTraverse::Complete,
            "expected Complete traversal for {:?}",
            node.kind()
        );
        for target in sink.edges {
            let tkey = target.key();
            *in_edges.entry(tkey).or_insert(0) += 1;
            if visited.insert(tkey, target).is_none() {
                queue.push_back(target);
            }
        }
    }

    for (&key, &node) in &visited {
        let actual = unsafe { strong_count(node) };
        let internal = in_edges.get(&key).copied().unwrap_or(0);
        let ext = external.get(&key).copied().unwrap_or(0);
        assert_eq!(
            internal + ext,
            actual,
            "exactness mismatch for {:?} (0x{:x}): internal_edges={internal}, external={ext}, actual_strong_count={actual}",
            key.kind,
            key.addr
        );
    }
}

fn make_test_class(name: &str, base: Option<Rc<RefCell<PyClass>>>) -> Rc<RefCell<PyClass>> {
    Rc::new(RefCell::new(PyClass {
        name: name.to_string(),
        qualname: name.to_string(),
        base,
        ..PyClass::default()
    }))
}

fn make_test_function(
    name: &str,
    env: crate::environment::EnvRef,
    closure_cells: Vec<CellSlot>,
    default_val: Option<Value>,
) -> Rc<UserFunction> {
    let mut params = Vec::new();
    if let Some(def) = default_val {
        params.push(UserFunctionParam {
            name: crate::Symbol::intern("a"),
            default: Some(def),
            is_args: false,
            is_kwargs: false,
            is_keyword_only: false,
            is_positional_only: false,
        });
    }
    Rc::new(UserFunction {
        id: next_fn_id(),
        kind: UserFunctionKind::Regular,
        name: Rc::from(name),
        qualname: Rc::from(name),
        name_overrides: RefCell::new(None),
        module: RefCell::new(Value::unset()),
        doc: RefCell::new(Value::none()),
        attrs: RefCell::new(None),
        annotations: RefCell::new(Value::unset()),
        defaults_override: RefCell::new(None),
        params,
        param_binds: Rc::new(Vec::new()),
        memo_positional_parameter_count: 0,
        trampoline_arity: Cell::new(UserFunction::TRAMPOLINE_INELIGIBLE),
        self_bind: None,
        local_names: Rc::new(HashSet::new()),
        local_index: Rc::new(HashMap::new()),
        global_names: Rc::new(HashSet::new()),
        nonlocal_names: Rc::new(HashSet::new()),
        env,
        closure_cells: closure_cells.into_iter().collect(),
        is_memo_pure: Cell::new(false),
        iterable_coroutine: Cell::new(false),
        code_rebound: Cell::new(false),
        gc: crate::GcLink::new(),
        precompiled_code: None,
        wrapped_func: None,
    })
}

struct OpaqueTestBuiltinOps;
static OPAQUE_TEST_BUILTIN_OPS: OpaqueTestBuiltinOps = OpaqueTestBuiltinOps;

impl BuiltinTypeOps for OpaqueTestBuiltinOps {
    fn type_name(&self) -> &'static str {
        "_gc_test_opaque"
    }
}

struct TracedOnceBoxOps;
static TRACED_ONCE_BOX_OPS: TracedOnceBoxOps = TracedOnceBoxOps;

impl BuiltinTypeOps for TracedOnceBoxOps {
    fn type_name(&self) -> &'static str {
        "_gc_test_once_box"
    }

    fn gc_traverse(&self, state: &BuiltinState, visitor: &mut GcVisitor<'_>) -> GcTraverse {
        let Ok(borrow) = state.try_borrow() else {
            return GcTraverse::Opaque;
        };
        let Some(cell) = borrow.downcast_ref::<Rc<OnceCell<Value>>>() else {
            return GcTraverse::Opaque;
        };
        visitor.once_value_box(cell);
        GcTraverse::Complete
    }
}

struct TracedFrozenSetOps;
static TRACED_FROZENSET_OPS: TracedFrozenSetOps = TracedFrozenSetOps;

impl BuiltinTypeOps for TracedFrozenSetOps {
    fn type_name(&self) -> &'static str {
        "_gc_test_frozenset"
    }

    fn gc_traverse(&self, state: &BuiltinState, visitor: &mut GcVisitor<'_>) -> GcTraverse {
        let Ok(borrow) = state.try_borrow() else {
            return GcTraverse::Opaque;
        };
        let Some(fs) = borrow.downcast_ref::<Rc<FrozenSetKey>>() else {
            return GcTraverse::Opaque;
        };
        visitor.frozenset_key(fs);
        GcTraverse::Complete
    }
}

#[test]
fn gc_traverse_exactness_over_random_graphs() {
    // Deterministic LCG for reproducible random graph generation.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 32) as usize
        }
    }

    let mut rng = Rng(0x5EED_14A0_C0DE);

    for trial in 0..25 {
        let root_env = Environment::new(None);
        let child_env = Environment::new(Some(Rc::clone(&root_env)));

        let base_cls = make_test_class("Base", None);
        let sub_cls = make_test_class("Sub", Some(Rc::clone(&base_cls)));

        let cell_a = CellSlot::new_empty();
        let cell_b = CellSlot::new(Value::int(trial as i64));

        let func_rc = make_test_function(
            "fn_a",
            Rc::clone(&child_env),
            vec![cell_a.clone(), cell_b.clone()],
            Some(Value::list(vec![Value::int(1)])),
        );
        let inst_rc = Rc::new(RefCell::new(PyInstance {
            class: Rc::clone(&sub_cls),
            attrs: InstanceAttrs::new(),
        }));

        // Construct one of each container / pass-through shape.
        let list_val = Value::list(Vec::new());
        let dict_val = Value::dict(PyDict::default());
        let set_val = Value::set(PySet::default());
        let inst_val = Value::py_instance(Rc::clone(&inst_rc));
        let func_val = Value::user_function(Rc::clone(&func_rc));
        let bm_val = Value::bound_method(Rc::clone(&func_rc), Rc::clone(&inst_rc));
        let cbm_val = Value::class_bound_method(Rc::clone(&func_rc), Rc::clone(&sub_cls));
        let sup_val = Value::super_proxy(Rc::clone(&base_cls), Rc::clone(&inst_rc));
        let sup_cls_val = Value::super_proxy_class(Rc::clone(&base_cls), Rc::clone(&sub_cls));
        let sup_unb_val = Value::super_proxy_unbound(Rc::clone(&base_cls));

        // Cover empty, SmallTuple1/2/3, and heap TupleInner (4+ elements).
        let t0 = Value::tuple(vec![]);
        let t1 = Value::tuple(vec![inst_val.clone()]);
        let t2 = Value::tuple(vec![list_val.clone(), dict_val.clone()]);
        let t3 = Value::tuple(vec![func_val.clone(), bm_val.clone(), set_val.clone()]);
        let t4 = Value::tuple(vec![
            inst_val.clone(),
            list_val.clone(),
            cbm_val.clone(),
            sup_val.clone(),
        ]);

        // Shared FrozenSetKey across a BuiltinObject and a PyKey::FrozenSet in dict & set.
        let mut fs_set = PySet::default();
        fs_set.insert(PyKey::Object {
            hash: 101,
            value: inst_val.clone(),
        });
        let fs_key = Rc::new(FrozenSetKey::new(Rc::new(fs_set)));
        let fs_builtin = Value::builtin_object(&TRACED_FROZENSET_OPS, Box::new(Rc::clone(&fs_key)));

        // Shared OnceCell<Value> across two BuiltinObjects (models PendingCatchLocals).
        let shared_once = Rc::new(OnceCell::new());
        let _ = shared_once.set(dict_val.clone());
        let once_a = Value::builtin_object(&TRACED_ONCE_BOX_OPS, Box::new(Rc::clone(&shared_once)));
        let once_b = Value::builtin_object(&TRACED_ONCE_BOX_OPS, Box::new(Rc::clone(&shared_once)));

        // Populate instance inline attrs, native slots, member slots, builtin_data, and dict_ref.
        {
            let mut inst = inst_rc.borrow_mut();
            inst.attrs.insert("inline", list_val.clone());
            inst.attrs.insert_slot("__native__", bm_val.clone());
            inst.attrs
                .insert_member_slot(MemberSlotId::fresh(), t3.clone());
            inst.attrs.set_builtin_data(t2.clone());
            inst.attrs.set_dict_ref(dict_val.clone());
        }

        // Populate function attrs ValueBox, annotations, defaults_override, name_overrides.
        {
            let attrs_dict = Value::dict(PyDict::default());
            *func_rc.attrs.borrow_mut() = Some(Rc::new(RefCell::new(attrs_dict)));
            *func_rc.annotations.borrow_mut() = Value::dict(PyDict::default());
            func_rc.set_defaults_override(t1.clone());
            func_rc.set_kwdefaults_override(dict_val.clone());
            func_rc.set_type_params(t2.clone());
        }

        // Populate class attrs, name_attr, and construction_cache.
        {
            let mut cls = sub_cls.borrow_mut();
            cls.attrs.insert("method".to_string(), func_val.clone());
            cls.attrs.insert("proxy".to_string(), sup_cls_val.clone());
            cls.name_attr = Some(Value::string("Sub"));
            *cls.construction_cache.borrow_mut() = Some(Box::new(CachedConstructionPlan {
                new_val: Some(func_val.clone()),
                init_val: Some(bm_val.clone()),
                primitive_tag: None,
                class_version: 0,
                epoch: 0,
            }));
        }

        // Wire pool of values and add random edges (including cycles!).
        let pool: Vec<Value> = vec![
            list_val.clone(),
            dict_val.clone(),
            set_val.clone(),
            inst_val.clone(),
            func_val.clone(),
            bm_val.clone(),
            cbm_val.clone(),
            sup_val.clone(),
            sup_cls_val.clone(),
            sup_unb_val.clone(),
            t0.clone(),
            t1.clone(),
            t2.clone(),
            t3.clone(),
            t4.clone(),
            fs_builtin.clone(),
            once_a.clone(),
            once_b.clone(),
        ];

        // Random list elements (including self-cycle).
        list_val.list_with_mut(|items| {
            items.push(list_val.clone());
            for _ in 0..6 {
                let idx = rng.next() % pool.len();
                items.push(pool[idx].clone());
            }
        });

        // Mixed-key dict (triggers DictPythonHashIndex shadow table!) + random values.
        if let Some(dict_rc) = dict_val.get_dict_rc() {
            let mut d = dict_rc.borrow_mut();
            d.insert(
                PyKey::str_from("str_key"),
                pool[rng.next() % pool.len()].clone(),
            );
            d.insert(PyKey::Int(42), pool[rng.next() % pool.len()].clone());
            d.insert(
                PyKey::Object {
                    hash: 777,
                    value: inst_val.clone(),
                },
                pool[rng.next() % pool.len()].clone(),
            );
            d.insert(
                PyKey::Tuple(Box::new([
                    PyKey::Int(1),
                    PyKey::Object {
                        hash: 888,
                        value: func_val.clone(),
                    },
                ])),
                dict_val.clone(),
            );
            d.insert(
                PyKey::FrozenSet(Rc::clone(&fs_key)),
                pool[rng.next() % pool.len()].clone(),
            );
            // Force shadow hash index materialization on odd trials to test BOTH paths.
            if trial % 2 == 1 {
                let _ = d.python_hash_candidates(777);
            }
        }

        // Mixed-key set (triggers SetPythonHashIndex on odd trials!).
        if let Some(set_rc) = set_val.set_rc() {
            let mut s = set_rc.items.borrow_mut();
            s.insert(PyKey::Int(99));
            s.insert(PyKey::Object {
                hash: 99,
                value: inst_val.clone(),
            });
            s.insert(PyKey::FrozenSet(Rc::clone(&fs_key)));
            if trial % 2 == 1 {
                let _ = s.python_hash_candidates(99);
            }
        }

        // Wire closure cell cycle + env values.
        cell_a.set(pool[rng.next() % pool.len()].clone());
        root_env
            .borrow_mut()
            .namespace_values_mut()
            .insert("g", pool[rng.next() % pool.len()].clone());
        child_env.borrow_mut().bind_class_annotation_owner(&sub_cls);

        // Build exact root list matching every live local handle held in this scope.
        let mut roots: Vec<(GcNodeRef, usize)> = vec![
            (GcNodeRef::Env(Rc::as_ptr(&root_env)), 1),
            (GcNodeRef::Env(Rc::as_ptr(&child_env)), 1),
            (GcNodeRef::Class(Rc::as_ptr(&base_cls)), 1),
            (GcNodeRef::Class(Rc::as_ptr(&sub_cls)), 1),
            (GcNodeRef::Cell(cell_a.as_ptr()), 1),
            (GcNodeRef::Cell(cell_b.as_ptr()), 1),
            (GcNodeRef::Function(Rc::as_ptr(&func_rc)), 1),
            (GcNodeRef::Instance(Rc::as_ptr(&inst_rc)), 1),
            (GcNodeRef::FrozenSetKey(Rc::as_ptr(&fs_key)), 1),
            (GcNodeRef::OnceValueBox(Rc::as_ptr(&shared_once)), 1),
        ];
        // `Value::tuple(vec![])` shares the thread-local `EMPTY_TUPLE` singleton,
        // which owns one permanent external strong reference to its `TupleInner`.
        if let Some(node) = gc_value_node(&t0) {
            roots.push((node, 1));
        }
        for v in [
            &list_val,
            &dict_val,
            &set_val,
            &inst_val,
            &func_val,
            &bm_val,
            &cbm_val,
            &sup_val,
            &sup_cls_val,
            &sup_unb_val,
            &t0,
            &t1,
            &t2,
            &t3,
            &t4,
            &fs_builtin,
            &once_a,
            &once_b,
        ] {
            if let Some(node) = gc_value_node(v) {
                roots.push((node, 1));
            }
        }
        for v in &pool {
            if let Some(node) = gc_value_node(v) {
                roots.push((node, 1));
            }
        }

        assert_graph_exactness(&roots);

        // Break synthetic cycles cleanly before dropping this trial's locals.
        list_val.list_with_mut(Vec::clear);
        if let Some(dict_rc) = dict_val.get_dict_rc() {
            dict_rc.borrow_mut().clear();
        }
        if let Some(set_rc) = set_val.set_rc() {
            set_rc.items.borrow_mut().clear();
        }
        cell_a.take();
        cell_b.take();
        {
            let mut inst = inst_rc.borrow_mut();
            inst.attrs = InstanceAttrs::new();
        }
        {
            let mut cls = sub_cls.borrow_mut();
            cls.attrs.clear();
            *cls.construction_cache.borrow_mut() = None;
        }
        *func_rc.attrs.borrow_mut() = None;
        *func_rc.annotations.borrow_mut() = Value::unset();
        *func_rc.defaults_override.borrow_mut() = None;
        *func_rc.name_overrides.borrow_mut() = None;
        root_env.borrow_mut().namespace_values_mut().clear();
        child_env.borrow_mut().reset_for_reuse(None);
    }
}

#[test]
fn gc_traverse_immortal_slot_reports_opaque_and_u32_max_count() {
    let val = Value::dict(PyDict::default());
    let node = gc_value_node(&val).expect("dict value has opaque slot node");
    assert_eq!(node.kind(), GcNodeKind::Slot);
    let slot_ptr = match node {
        GcNodeRef::Slot(p) => p as *const OpaqueSlot,
        _ => unreachable!(),
    };

    // Simulate a saturated/immortal slot, verify GC treats it as Opaque with u32::MAX count,
    // then restore before drop so the test does not leak.
    unsafe {
        (*slot_ptr).strong.set(u32::MAX);
    }
    let count = unsafe { strong_count(node) };
    assert_eq!(count, u32::MAX as usize);

    let mut sink = ExactGraphSink::new();
    let mut visitor = GcVisitor::new(&mut sink);
    let outcome = unsafe { for_each_edge(node, &mut visitor) };
    assert_eq!(outcome, GcTraverse::Opaque);
    assert_eq!(
        sink.edges.len(),
        1,
        "immortal slot still reports its inner payload edge for reachability propagation"
    );
    assert_eq!(sink.edges[0].kind(), GcNodeKind::Dict);

    unsafe {
        (*slot_ptr).strong.set(1);
    }
}

#[test]
fn gc_traverse_unmigrated_builtin_defaults_to_opaque() {
    let payload: Box<dyn Any> = Box::new(42_i64);
    let val = Value::builtin_object(&OPAQUE_TEST_BUILTIN_OPS, payload);
    let slot_node = gc_value_node(&val).expect("builtin object has slot node");

    // Step 1: Slot itself is Complete and points to Builtin node.
    let mut slot_sink = ExactGraphSink::new();
    let mut slot_visitor = GcVisitor::new(&mut slot_sink);
    let slot_outcome = unsafe { for_each_edge(slot_node, &mut slot_visitor) };
    assert_eq!(slot_outcome, GcTraverse::Complete);
    assert_eq!(slot_sink.edges.len(), 1);
    let builtin_node = slot_sink.edges[0];
    assert_eq!(builtin_node.kind(), GcNodeKind::Builtin);

    // Step 2: Builtin node whose ops did not override `gc_traverse` returns `Opaque`.
    let mut builtin_sink = ExactGraphSink::new();
    let mut builtin_visitor = GcVisitor::new(&mut builtin_sink);
    let builtin_outcome = unsafe { for_each_edge(builtin_node, &mut builtin_visitor) };
    assert_eq!(builtin_outcome, GcTraverse::Opaque);
    assert!(builtin_sink.edges.is_empty());

    // Value-level traversal helper also reports Opaque.
    let mut direct_sink = ExactGraphSink::new();
    let mut direct_visitor = GcVisitor::new(&mut direct_sink);
    assert_eq!(
        gc_traverse_value_referents(&val, &mut direct_visitor),
        GcTraverse::Opaque
    );
}

#[test]
fn gc_traverse_borrowed_refcell_pins_as_opaque() {
    let list_val = Value::list(vec![Value::int(1)]);
    let node = gc_value_node(&list_val).expect("list node");

    list_val.list_with_mut(|_| {
        let mut sink = ExactGraphSink::new();
        let mut visitor = GcVisitor::new(&mut sink);
        let outcome = unsafe { for_each_edge(node, &mut visitor) };
        assert_eq!(outcome, GcTraverse::Opaque);
        assert!(sink.edges.is_empty());
    });
}
