thread_local! {
    // Initialize this holder before either free-list key in the regression
    // test below. TLS destructors run in reverse initialization order, so
    // both pools are already gone when these retained Values are dropped.
    static THREAD_EXIT_HELD_POOL_VALUES: RefCell<Option<(Value, Value)>> =
        const { RefCell::new(None) };
}

#[test]
fn range_len_is_exact_across_the_full_i64_domain() {
    assert_eq!(range_len(i64::MIN, i64::MAX, 1), i128::from(u64::MAX));
    assert_eq!(range_len(i64::MAX, i64::MIN, -1), i128::from(u64::MAX));
    assert_eq!(range_len(i64::MAX, i64::MIN, i64::MIN), 2);
    assert_eq!(range_len(i64::MIN, i64::MAX, i64::MAX), 3);
}

#[test]
fn class_value_type_name_uses_its_custom_metaclass() {
    let plain = Rc::new(RefCell::new(PyClass::new(
        "Plain",
        "Plain",
        None,
        IndexMap::new(),
    )));
    assert_eq!(builtin_type_name(&Value::py_class(plain)), "type");

    let metaclass = Rc::new(RefCell::new(PyClass::new(
        "RuntimeMeta",
        "RuntimeMeta",
        None,
        IndexMap::new(),
    )));
    let mut custom = PyClass::new("Custom", "Custom", None, IndexMap::new());
    custom.metatype = Some(Rc::clone(&metaclass));
    let custom = Value::py_class(Rc::new(RefCell::new(custom)));
    assert_eq!(builtin_type_name(&custom), "RuntimeMeta");

    metaclass.borrow_mut().name = "RenamedMeta".to_string();
    assert_eq!(builtin_type_name(&custom), "RenamedMeta");
}

struct DiagnosticNameOps;

impl BuiltinTypeOps for DiagnosticNameOps {
    fn type_name(&self) -> &'static str {
        "native"
    }

    fn display_error_name(&self) -> &'static str {
        "module.native"
    }
}

static DIAGNOSTIC_NAME_OPS: DiagnosticNameOps = DiagnosticNameOps;

fn plain_instance(class: Rc<RefCell<PyClass>>) -> Value {
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs: InstanceAttrs::new(),
    })))
}

#[test]
fn error_type_name_is_exact_metadata_not_visible_or_inherited() {
    let mut native = PyClass::new("Native", "Native", None, IndexMap::new());
    native.error_name = Some("module.Native");
    let native = Rc::new(RefCell::new(native));
    let exact = plain_instance(Rc::clone(&native));
    assert_eq!(builtin_type_name(&exact), "Native");
    assert_eq!(error_type_name(&exact), "module.Native");

    let subclass = plain_instance(Rc::new(RefCell::new(PyClass::new(
        "Child",
        "Child",
        Some(native),
        IndexMap::new(),
    ))));
    assert_eq!(builtin_type_name(&subclass), "Child");
    assert_eq!(error_type_name(&subclass), "Child");

    let lookalike = plain_instance(Rc::new(RefCell::new(PyClass::new(
        "Native",
        "Native",
        None,
        IndexMap::new(),
    ))));
    assert_eq!(error_type_name(&lookalike), "Native");
}

#[test]
fn builtin_object_error_name_does_not_change_visible_type_name() {
    let value = Value::builtin_object(&DIAGNOSTIC_NAME_OPS, Box::new(()));
    assert_eq!(builtin_type_name(&value), "native");
    assert_eq!(error_type_name(&value), "module.native");
}

#[test]
fn module_mutation_state_tracks_attribute_namespace_and_provider_identity() {
    let mut module = PyModule::new("provider".to_string(), ModuleAttrs::default());
    let state = module.mutation_state();
    assert_eq!(state.version(), 0);

    module.insert_attr("value".to_string(), Value::int(1));
    assert_eq!(state.version(), 1);
    module.insert_attr("value".to_string(), Value::int(2));
    assert_eq!(state.version(), 2);
    module.remove_attr("value");
    assert_eq!(state.version(), 3);
    module.remove_attr("missing");
    assert_eq!(state.version(), 3);

    let clone_state = module.clone().mutation_state();
    assert!(
        !state.same_provider(&clone_state),
        "a cloned PyModule struct is a distinct namespace provider"
    );
}

/// `vars(module)` is a Python dict, so the direct `attrs` storage backing a
/// built-in module must behave like one: insertion ordered, rebinding keeps
/// a name's position, deleting shifts rather than swaps, and re-inserting a
/// deleted name appends (issue #2918).
#[test]
fn module_attrs_preserve_insertion_order_like_a_dict() {
    let mut module = PyModule::new("ordered".to_string(), ModuleAttrs::default());
    for name in ["zebra", "alpha", "mike", "delta"] {
        module.insert_attr(name.to_string(), Value::int(1));
    }
    let names =
        |module: &PyModule| -> Vec<String> { module.attrs_snapshot().keys().cloned().collect() };
    assert_eq!(names(&module), ["zebra", "alpha", "mike", "delta"]);

    // Rebinding an existing name keeps its position.
    module.insert_attr("alpha".to_string(), Value::int(2));
    assert_eq!(names(&module), ["zebra", "alpha", "mike", "delta"]);

    // Deleting must not swap the last entry into the hole.
    module.remove_attr("alpha");
    assert_eq!(names(&module), ["zebra", "mike", "delta"]);

    // Re-inserting a removed name appends it, exactly like `dict`.
    module.insert_attr("alpha".to_string(), Value::int(3));
    assert_eq!(names(&module), ["zebra", "mike", "delta", "alpha"]);

    // Moving the namespace into a live dict preserves that order.
    module.attach_live_namespace();
    assert_eq!(names(&module), ["zebra", "mike", "delta", "alpha"]);
    module.remove_attr("mike");
    assert_eq!(names(&module), ["zebra", "delta", "alpha"]);
}

thread_local! {
    static LAZY_MODULE_RESOLUTIONS: Cell<usize> = const { Cell::new(0) };
}

fn resolve_lazy_module_fixture(name: &str) -> Option<Value> {
    let value = match name {
        "lazy_a" => Value::int(10),
        "lazy_b" => Value::int(20),
        _ => return None,
    };
    LAZY_MODULE_RESOLUTIONS.with(|count| count.set(count.get() + 1));
    Some(value)
}

/// Startup order of the fixture namespace: `first`, `lazy_a`, `second`, `lazy_b`.
fn visit_lazy_module_fixture(visit: LazyModuleSlotVisitor<'_>) {
    visit("first", false);
    visit("lazy_a", true);
    visit("second", false);
    visit("lazy_b", true);
}

fn lazy_module_fixture() -> PyModule {
    let mut attrs = ModuleAttrs::default();
    attrs.insert("first".to_string(), Value::int(1));
    attrs.insert("second".to_string(), Value::int(2));
    PyModule::with_lazy_attrs(
        "lazy".to_string(),
        attrs,
        LazyModuleAttrSource {
            resolve: resolve_lazy_module_fixture,
            visit_slots: visit_lazy_module_fixture,
            per_module: false,
        },
    )
}

fn module_attr_names(module: &PyModule) -> Vec<String> {
    module.attrs_snapshot().keys().cloned().collect()
}

/// Issue #3294: a deferred attribute is resolved per read and never stored,
/// so reading it neither allocates the other deferred slots nor invalidates
/// caches keyed on the provider version.
#[test]
fn lazy_module_attr_reads_resolve_on_demand_without_mutating_the_namespace() {
    let module = lazy_module_fixture();
    let state = module.mutation_state();
    let resolved_before = LAZY_MODULE_RESOLUTIONS.with(Cell::get);
    assert!(module.has_pending_lazy_attrs());

    assert_eq!(module.get_attr_value("first"), Some(Value::int(1)));
    assert_eq!(module.get_attr_value("missing"), None);
    assert_eq!(LAZY_MODULE_RESOLUTIONS.with(Cell::get), resolved_before);

    assert_eq!(module.get_attr_value("lazy_b"), Some(Value::int(20)));
    assert_eq!(LAZY_MODULE_RESOLUTIONS.with(Cell::get), resolved_before + 1);
    assert!(module.has_pending_lazy_attrs());
    assert!(!module.attrs.contains_key("lazy_b"));
    assert_eq!(state.version(), 0);
}

/// Deferred slots keep their startup position no matter which were read
/// first or what was rebound, deleted, or added beforehand (issue #2918).
#[test]
fn lazy_module_attrs_materialize_in_startup_order_after_earlier_mutations() {
    let mut module = lazy_module_fixture();
    assert_eq!(module.get_attr_value("lazy_b"), Some(Value::int(20)));
    assert_eq!(
        module_attr_names(&module),
        ["first", "lazy_a", "second", "lazy_b"]
    );

    // Writes that do not name a deferred slot leave it pending.
    module.insert_attr("added".to_string(), Value::int(3));
    module.insert_attr("second".to_string(), Value::int(22));
    assert_eq!(module.remove_attr("first"), Some(Value::int(1)));
    module.insert_attr("first".to_string(), Value::int(11));
    assert!(module.has_pending_lazy_attrs());

    // A rebound startup name keeps its slot, a deleted-then-rebound one is
    // appended, and later additions follow every startup slot.
    let expected = ["lazy_a", "second", "lazy_b", "added", "first"];
    assert_eq!(module_attr_names(&module), expected);
    assert!(module.has_pending_lazy_attrs());

    module.attach_live_namespace_with_dunders();
    assert!(!module.has_pending_lazy_attrs());
    let listed = module_attr_names(&module);
    assert_eq!(
        listed[..5],
        [
            "__name__",
            "__doc__",
            "__package__",
            "__loader__",
            "__spec__"
        ]
    );
    assert_eq!(listed[5..], expected);
    assert_eq!(module.get_attr_value("second"), Some(Value::int(22)));
    assert_eq!(module.get_attr_value("lazy_a"), Some(Value::int(10)));
}

#[test]
fn rebinding_a_lazy_module_attr_wins_over_the_deferred_value() {
    let mut module = lazy_module_fixture();
    let state = module.mutation_state();

    let previous = module.insert_attr("lazy_a".to_string(), Value::int(99));
    assert_eq!(previous, Some(Value::int(10)));
    assert!(
        state.version() > 0,
        "rebinding must invalidate provider caches"
    );
    assert!(!module.has_pending_lazy_attrs());
    assert_eq!(module.get_attr_value("lazy_a"), Some(Value::int(99)));
    assert_eq!(module.get_attr_value("lazy_b"), Some(Value::int(20)));
    assert_eq!(
        module_attr_names(&module),
        ["first", "lazy_a", "second", "lazy_b"]
    );
}

#[test]
fn deleting_a_lazy_module_attr_never_rematerializes_it() {
    let mut module = lazy_module_fixture();
    let state = module.mutation_state();

    assert_eq!(module.remove_attr("lazy_a"), Some(Value::int(10)));
    assert!(
        state.version() > 0,
        "deletion must invalidate provider caches"
    );
    assert_eq!(module.get_attr_value("lazy_a"), None);
    assert_eq!(module.remove_attr("lazy_a"), None);
    assert_eq!(module_attr_names(&module), ["first", "second", "lazy_b"]);
    let namespace = module.attach_live_namespace_with_dunders();
    assert_eq!(
        namespace.dict_with(|dict| dict.contains_key(&StrKey("lazy_a"))),
        Some(false)
    );

    // Re-binding after deletion is an ordinary append of the new value.
    module.insert_attr("lazy_a".to_string(), Value::int(7));
    assert_eq!(module.get_attr_value("lazy_a"), Some(Value::int(7)));
    assert_eq!(
        module_attr_names(&module).last().map(String::as_str),
        Some("lazy_a")
    );
}

/// Deferred state belongs to one module object: mutating one provider must
/// not leak into another built from the same source.
#[test]
fn lazy_module_attr_state_is_per_module_instance() {
    let mut deleted = lazy_module_fixture();
    let untouched = lazy_module_fixture();

    deleted.remove_attr("lazy_a");
    assert_eq!(deleted.get_attr_value("lazy_a"), None);
    assert!(untouched.has_pending_lazy_attrs());
    assert_eq!(untouched.get_attr_value("lazy_a"), Some(Value::int(10)));
    assert_eq!(
        module_attr_names(&untouched),
        ["first", "lazy_a", "second", "lazy_b"]
    );

    // A struct clone is a distinct, fully materialized namespace.
    let clone = untouched.clone();
    assert!(!clone.has_pending_lazy_attrs());
    assert_eq!(
        module_attr_names(&clone),
        ["first", "lazy_a", "second", "lazy_b"]
    );
}

/// Modules without deferred attributes pay one nullable pointer for the
/// backing, nothing more.
#[test]
fn lazy_module_attr_backing_costs_ordinary_modules_one_pointer() {
    assert_eq!(
        std::mem::size_of::<Option<Box<LazyModuleAttrs>>>(),
        std::mem::size_of::<usize>()
    );
    let module = PyModule::new("plain".to_string(), ModuleAttrs::default());
    assert!(!module.has_pending_lazy_attrs());
}

#[test]
fn live_module_namespace_shares_alias_mutations_and_collection_generation() {
    let mut attrs = ModuleAttrs::default();
    attrs.insert("initial".to_string(), Value::int(1));
    let mut module = PyModule::new("native".to_string(), attrs);
    module.attach_live_namespace();

    let namespace = module.live_namespace().expect("live namespace");
    let state = namespace.dict_iteration_mutation_state().unwrap();
    let before_alias_write = state.version();
    namespace
        .dict_insert(PyKey::str_from("from_alias"), Value::int(2))
        .unwrap();
    assert_eq!(
        state.version(),
        before_alias_write.wrapping_add(1),
        "direct __dict__ writes must invalidate namespace consumers"
    );
    assert_eq!(module.get_attr_value("from_alias"), Some(Value::int(2)));

    module.insert_attr("from_attribute".to_string(), Value::int(3));
    assert_eq!(
        namespace
            .dict_with(|dict| dict.get(&PyKey::str_from("from_attribute")).cloned())
            .flatten(),
        Some(Value::int(3))
    );
    assert!(module.attrs.is_empty(), "the live dict is authoritative");
}

fn exposed_native_module_fixture() -> (PyModule, Value, ModuleMutationState) {
    let mut attrs = ModuleAttrs::default();
    attrs.insert("len".to_string(), Value::int(1));
    attrs.insert("abs".to_string(), Value::int(2));
    let mut module = PyModule::new("builtins".to_string(), attrs);
    let state = module.mutation_state();
    let namespace = module.attach_live_namespace_with_dunders();
    (module, namespace, state)
}

#[test]
fn exposing_a_native_module_namespace_keeps_its_caches_enabled() {
    let (mut module, namespace, state) = exposed_native_module_fixture();
    let exposed = state
        .cache_version()
        .expect("a read-only __dict__ alias must not saturate the module token (#3593)");
    assert_eq!(namespace.dict_with(PyDict::is_module_namespace), Some(true));
    // Module tracking is per dict: it never switches on the thread-wide gate
    // that every ordinary dict mutation tests.
    assert!(!crate::environment::namespace_alias_tracking_active());
    assert_eq!(crate::environment::live_module_namespace_alias_count(), 1);

    // Reads, and handing the same dict out again, advance nothing.
    let names = namespace.dict_with(|dict| dict.len()).unwrap();
    assert_eq!(names, 7);
    let again = module.attach_live_namespace_with_dunders();
    assert!(again.is_identical_to(&namespace));
    module.track_live_namespace_alias();
    assert_eq!(
        module
            .exposed_live_namespace()
            .map(|ns| ns.is_identical_to(&namespace)),
        Some(true)
    );
    assert_eq!(state.cache_version(), Some(exposed));
    assert_eq!(crate::environment::live_module_namespace_alias_count(), 1);

    // A copy of the namespace is an ordinary, untracked dict.
    let copy = Value::dict(namespace.dict_with(PyDict::clone).unwrap());
    assert_eq!(copy.dict_with(PyDict::is_module_namespace), Some(false));
    copy.dict_insert(PyKey::str_from("len"), Value::int(0))
        .unwrap();
    assert_eq!(state.cache_version(), Some(exposed));
}

#[test]
fn every_exposed_native_module_namespace_mutation_advances_its_token() {
    let (mut module, namespace, state) = exposed_native_module_fixture();
    let mut last = state.cache_version().unwrap();
    let mut expect_bump = |what: &str| {
        let now = state
            .cache_version()
            .unwrap_or_else(|| panic!("{what} must not saturate the module token"));
        assert!(now > last, "{what} must advance the module token");
        last = now;
    };

    namespace
        .dict_insert(PyKey::str_from("len"), Value::int(10))
        .unwrap();
    expect_bump("d['len'] = v");
    namespace
        .dict_insert(PyKey::str_from("fresh"), Value::int(11))
        .unwrap();
    expect_bump("inserting a new name");
    namespace
        .dict_insert(PyKey::Int(7), Value::int(12))
        .unwrap();
    expect_bump("inserting a non-string key");
    assert!(
        namespace
            .dict_replace_existing(&StrKey("abs"), true, Some("abs"), Value::int(13))
            .unwrap()
            .is_ok()
    );
    expect_bump("replacing a named entry in place");
    assert!(
        namespace
            .dict_replace_existing(&StrKey("abs"), true, None, Value::int(14))
            .unwrap()
            .is_ok()
    );
    expect_bump("an unreported (owner) in-place replacement");
    assert!(namespace.dict_store_pure_key(&Value::string("abs"), &Value::int(19)));
    expect_bump("the VM's single-borrow d['abs'] = v replacement");
    assert!(namespace.dict_store_pure_key(&Value::string("newer"), &Value::int(20)));
    expect_bump("the VM's single-borrow insertion of a new name");
    assert!(namespace.dict_store_pure_key(&Value::int(9), &Value::int(21)));
    expect_bump("the VM's single-borrow insertion of a non-string key");
    namespace
        .dict_shift_remove(&PyKey::str_from("fresh"))
        .unwrap();
    expect_bump("del d['fresh']");
    namespace.dict_shift_remove(&PyKey::Int(7)).unwrap();
    expect_bump("removing a non-string key");
    namespace
        .dict_extend(vec![(PyKey::str_from("len"), Value::int(15))])
        .unwrap();
    expect_bump("d.update(len=...)");
    namespace
        .dict_extend(vec![(PyKey::Int(8), Value::int(16))])
        .unwrap();
    expect_bump("d.update({8: ...})");
    namespace
        .dict_shift_remove_many(vec![PyKey::Int(8)])
        .unwrap();
    expect_bump("a batched removal (popitem/pop)");
    namespace.dict_move_index(0, 1).unwrap();
    expect_bump("reordering entries");
    namespace
        .dict_with_mut(|dict| dict.insert(PyKey::str_from("abs"), Value::int(17)))
        .unwrap();
    expect_bump("an opaque mutation");
    module.insert_attr("len".to_string(), Value::int(18));
    expect_bump("setattr(module, ...)");
    module.remove_attr("len");
    expect_bump("delattr(module, ...)");
    namespace.dict_clear().unwrap();
    expect_bump("d.clear()");

    // Mutations of unrelated dictionaries leave the module token alone.
    let other = Value::dict(PyDict::default());
    other
        .dict_insert(PyKey::str_from("len"), Value::int(1))
        .unwrap();
    other.dict_insert(PyKey::Int(1), Value::int(1)).unwrap();
    other.dict_clear().unwrap();
    assert_eq!(state.cache_version(), Some(last));
}

#[test]
fn a_dropped_native_module_namespace_stops_alias_tracking() {
    let (module, namespace, state) = exposed_native_module_fixture();
    assert_eq!(crate::environment::live_module_namespace_alias_count(), 1);
    drop(module);
    drop(namespace);
    assert_eq!(crate::environment::live_module_namespace_alias_count(), 0);

    // Registering another module prunes the dead entry; dicts created since
    // are never flagged and never advance the dropped module's token.
    let (_module, _namespace, _state) = exposed_native_module_fixture();
    let other = Value::dict(PyDict::default());
    let before = state.version();
    other.dict_insert(PyKey::Int(1), Value::int(1)).unwrap();
    assert_eq!(state.version(), before);
    assert_eq!(crate::environment::live_module_namespace_alias_count(), 1);
}

#[test]
fn filesystem_module_shares_root_globals_without_owning_environment_strongly() {
    let root = Environment::new(None);
    let mut module = PyModule::new("source_module".to_string(), ModuleAttrs::default());
    let module_state = module.mutation_state();
    module.attach_filesystem_namespace(&root);

    module.insert_attr("x".to_string(), Value::int(1));
    assert_eq!(
        root.borrow().namespace_values().get("x"),
        Some(&Value::int(1))
    );
    let namespace = module.filesystem_namespace().unwrap();
    assert_eq!(
        namespace
            .globals()
            .dict_with(|dict| dict.get(&PyKey::str_from("x")).cloned())
            .flatten(),
        Some(Value::int(1))
    );
    assert!(root.borrow().namespace_globals_require_mirroring());

    root.borrow().expose_namespace_globals();
    assert_eq!(
        module_state.cache_version(),
        None,
        "a Python-visible globals alias must disable module provider caches"
    );

    drop(root);
    assert!(
        namespace.environment().is_none(),
        "PyModule must not retain its loader environment strongly"
    );
    assert_eq!(module.get_attr_value("x"), Some(Value::int(1)));
}

#[test]
fn free_list_drain_releases_the_recorded_block_count() {
    for (layout, count) in [
        (
            std::alloc::Layout::from_size_align(STR_SLICE_LAYOUT_SIZE, 8).unwrap(),
            5,
        ),
        (opaque_layout(), 7),
    ] {
        let state = Cell::new((std::ptr::null_mut(), 0));
        for len in 0..count {
            let ptr = unsafe { alloc(layout) };
            assert!(!ptr.is_null());
            let (head, _) = state.get();
            unsafe { *(ptr as *mut *mut u8) = head };
            state.set((ptr, len + 1));
        }

        assert_eq!(unsafe { drain_free_list(&state, layout) }, count);
        assert_eq!(state.get(), (std::ptr::null_mut(), 0));
    }
}

#[test]
fn thread_exit_drains_both_value_free_lists() {
    let worker = std::thread::spawn(|| {
        let root = Value::string("abcdefghijklmnopqrstuvwxyz");
        let slices = (0..5).map(|_| root.string_slice(2, 12)).collect::<Vec<_>>();
        drop(slices);

        let opaque_values = (0..7)
            .map(|_| Value::dict(PyDict::default()))
            .collect::<Vec<_>>();
        drop(opaque_values);

        assert_eq!(pool_b_len(), 5);
        assert_eq!(pool_opaque_len(), 7);
    });
    let worker_id = worker.thread().id();
    worker.join().expect("pool exercise thread");

    let drains = take_thread_exit_drains(worker_id);
    assert_eq!(drains.pool_b, 5);
    assert_eq!(drains.pool_opaque, 7);
}

#[test]
fn thread_exit_values_outliving_free_list_keys_deallocate_directly() {
    std::thread::spawn(|| {
        THREAD_EXIT_HELD_POOL_VALUES.with(|held| {
            let root = Value::string("abcdefghijklmnopqrstuvwxyz");
            let slice = root.string_slice(2, 12);
            let opaque = Value::dict(PyDict::default());
            *held.borrow_mut() = Some((slice, opaque));
        });
        // The values intentionally remain in the older TLS key. At thread
        // exit POOL_OPAQUE and POOL_B are destroyed first; dropping this
        // holder must use the direct-deallocation fallback rather than
        // panic while re-entering an already-destroyed LocalKey.
    })
    .join()
    .expect("values retained past pool destruction must not abort thread exit");
}

#[test]
fn instance_attrs_slot_storage_preserves_plain_inline_footprint() {
    // U14b (#3874) re-encoded `dict_ref` from `Option<Value>` (16 B) to a
    // `Value` with an unset sentinel (8 B) and spent the freed space on the
    // 4-byte GC link, so instances keep their pre-U14b 48 B footprint.
    let fields = std::mem::size_of::<Vec<(Rc<str>, Value)>>()
        + std::mem::size_of::<Option<Box<()>>>()
        + std::mem::size_of::<Value>()
        + std::mem::size_of::<crate::GcLink>();
    let pre_gc_footprint = std::mem::size_of::<Vec<(Rc<str>, Value)>>()
        + std::mem::size_of::<Option<Box<()>>>()
        + std::mem::size_of::<Option<Value>>();
    assert_eq!(
        std::mem::size_of::<InstanceAttrs>(),
        fields.next_multiple_of(std::mem::align_of::<InstanceAttrs>())
    );
    assert_eq!(std::mem::size_of::<InstanceAttrs>(), pre_gc_footprint);
}

#[test]
fn instance_attrs_slot_and_visible_dict_keys_are_independent() {
    let mut attrs = InstanceAttrs::new();
    attrs.insert_slot("x", Value::int(1));
    attrs.insert_inline("x", Value::int(2));

    assert_eq!(attrs.get_slot("x").and_then(Value::as_int), Some(1));
    assert_eq!(attrs.inline_get("x").and_then(Value::as_int), Some(2));
    assert_eq!(attrs.len(), 1);
    assert_eq!(attrs.slot_len(), 1);

    assert_eq!(
        attrs.shift_remove_inline("x").and_then(|v| v.as_int()),
        Some(2)
    );
    assert_eq!(attrs.get_slot("x").and_then(Value::as_int), Some(1));
    assert_eq!(
        attrs.shift_remove_slot("x").and_then(|v| v.as_int()),
        Some(1)
    );
    assert_eq!(attrs.slot_len(), 0);
}

#[test]
fn instance_attrs_member_native_and_visible_namespaces_are_independent() {
    let first = MemberSlotId::fresh();
    let second = MemberSlotId::fresh();
    let remapped = MemberSlotId::fresh();
    let mut attrs = InstanceAttrs::new();
    attrs.insert_member_slot(first, Value::int(1));
    attrs.insert_member_slot(second, Value::int(2));
    attrs.insert_slot("x", Value::int(3));
    attrs.insert_inline("x", Value::int(4));

    assert_eq!(
        attrs.get_member_slot(first).and_then(Value::as_int),
        Some(1)
    );
    assert_eq!(
        attrs.get_member_slot(second).and_then(Value::as_int),
        Some(2)
    );
    assert_eq!(attrs.get_slot("x").and_then(Value::as_int), Some(3));
    assert_eq!(attrs.inline_get("x").and_then(Value::as_int), Some(4));

    attrs.remap_member_slots(&[(first, remapped)]);
    assert_eq!(
        attrs.get_member_slot(remapped).and_then(Value::as_int),
        Some(1)
    );
    assert_eq!(
        attrs.get_member_slot(second).and_then(Value::as_int),
        Some(2)
    );
    assert_eq!(attrs.get_slot("x").and_then(Value::as_int), Some(3));
    assert_eq!(attrs.inline_get("x").and_then(Value::as_int), Some(4));
}

#[test]
fn instance_attrs_native_state_is_a_typed_field_outside_named_slots() {
    // #4105: the typed native state lives behind `aux`, so the plain
    // footprint stays 48 B, and it is not a named slot.
    assert_eq!(std::mem::size_of::<InstanceAttrs>(), 48);

    let mut attrs = InstanceAttrs::new();
    assert!(attrs.native_state().is_none());
    assert!(attrs.take_native_state().is_none());

    let payload = Value::list(vec![]);
    assert!(attrs.set_native_state(payload.clone()).is_none());
    assert!(attrs.native_state().unwrap().is_identical_to(&payload));
    assert_eq!(attrs.slot_len(), 0, "native state is not a named slot");
    assert!(attrs.slots_snapshot().is_empty());
    assert!(attrs.get_slot("__pyrust_native_state__").is_none());
    assert!(attrs.is_empty(), "native state is not a visible attribute");

    // A same-named visible attribute and a same-named slot stay separate.
    attrs.insert_inline("__pyrust_native_state__", Value::int(1));
    attrs.insert_slot("__pyrust_native_state__", Value::int(2));
    assert_eq!(
        attrs
            .inline_get("__pyrust_native_state__")
            .and_then(Value::as_int),
        Some(1)
    );
    assert_eq!(
        attrs
            .get_slot("__pyrust_native_state__")
            .and_then(Value::as_int),
        Some(2)
    );
    assert!(attrs.native_state().unwrap().is_identical_to(&payload));
    attrs.shift_remove_inline("__pyrust_native_state__");
    attrs.shift_remove_slot("__pyrust_native_state__");

    // Replacing hands the previous payload back.
    let next = Value::list(vec![]);
    let replaced = attrs.set_native_state(next.clone()).unwrap();
    assert!(replaced.is_identical_to(&payload));
    drop(replaced);
    *attrs.native_state_mut().unwrap() = payload.clone();
    assert_eq!(next.refcount(), 1);
    assert!(attrs.native_state().unwrap().is_identical_to(&payload));

    // Removing the last named slot keeps the storage holding the state.
    attrs.insert_slot("x", Value::int(3));
    assert_eq!(
        attrs.shift_remove_slot("x").and_then(|v| v.as_int()),
        Some(3)
    );
    assert!(attrs.native_state().unwrap().is_identical_to(&payload));

    let taken = attrs.take_native_state().unwrap();
    assert!(taken.is_identical_to(&payload));
    assert!(attrs.native_state().is_none());
    drop(taken);
    drop(attrs);
    assert_eq!(payload.refcount(), 1);
}

#[test]
fn instance_attrs_native_state_is_visited_in_its_old_slot_position() {
    // The state used to be the last named slot; slot-value walks still see
    // it after the named slots and before `__slots__` member cells.
    let mut attrs = InstanceAttrs::new();
    attrs.insert_member_slot(MemberSlotId::fresh(), Value::int(3));
    attrs.set_native_state(Value::int(2));
    attrs.insert_slot("x", Value::int(1));
    let mut seen = Vec::new();
    attrs.for_each_slot_value(|v| seen.push(v.as_int()));
    assert_eq!(seen, [Some(1), Some(2), Some(3)]);
    assert_eq!(attrs.slot_len(), 1);
    assert_eq!(attrs.member_slot_len(), 1);
}

#[test]
fn instance_attrs_gc_clear_detaches_native_state() {
    let payload = Value::list(vec![]);
    let mut attrs = InstanceAttrs::new();
    attrs.set_native_state(payload.clone());
    attrs.mark_finalized();
    let detached = attrs.gc_clear_detached();
    assert!(attrs.native_state().is_none());
    assert!(attrs.is_finalized(), "gc clearing keeps the PEP 442 flag");
    assert_eq!(payload.refcount(), 2, "the detached edges own the state");
    drop(detached);
    assert_eq!(payload.refcount(), 1);
}

/// Helper: build a minimal `UserFunction` for kind-wrapping tests.
fn make_user_function() -> Rc<UserFunction> {
    Rc::new(UserFunction {
        id: next_fn_id(),
        kind: UserFunctionKind::Regular,
        cold_meta: Rc::new(FnColdMeta::empty("f", "f")),
        name_overrides: RefCell::new(None),
        module: RefCell::new(Value::unset()),
        doc: RefCell::new(Value::none()),
        attrs: RefCell::new(None),
        annotations: RefCell::new(crate::UserFunctionAnnotations::Empty),
        defaults_override: RefCell::new(None),
        params: UserFunctionParams::empty(),
        param_binds: Rc::new(Vec::new()),
        memo_positional_parameter_count: 0,
        trampoline_arity: std::cell::Cell::new(UserFunction::TRAMPOLINE_INELIGIBLE),
        self_bind: None,
        env: Environment::new(None),
        closure_cells: smallvec::SmallVec::new(),
        is_memo_pure: std::cell::Cell::new(false),
        iterable_coroutine: std::cell::Cell::new(false),
        code_rebound: std::cell::Cell::new(false),
        gc: crate::GcLink::new(),
        precompiled_code: None,
        wrapped_func: None,
    })
}

fn extract_user_function(v: &Value) -> Rc<UserFunction> {
    match v.kind() {
        ValueKind::UserFunction(f) => Rc::clone(f),
        _ => panic!("expected UserFunction value"),
    }
}

#[test]
fn with_function_kind_reuses_original_id() {
    // Regression: #303 — `@classmethod` / `@staticmethod` must reuse the
    // original `id` so they share `fn_cache` entries with the undecorated
    // form (and with each other), instead of allocating a fresh `id`
    // every time and doubling cache footprint.
    let original = make_user_function();
    let original_id = original.id;

    let cm = Value::class_method(Rc::clone(&original));
    let sm = Value::static_method(Rc::clone(&original));

    let cm_fn = extract_user_function(&cm);
    let sm_fn = extract_user_function(&sm);

    assert_eq!(cm_fn.id, original_id, "classmethod must reuse id");
    assert_eq!(sm_fn.id, original_id, "staticmethod must reuse id");
    assert_eq!(cm_fn.kind, UserFunctionKind::ClassMethod);
    assert_eq!(sm_fn.kind, UserFunctionKind::StaticMethod);
    assert_eq!(
        cm_fn.trampoline_arity.get(),
        UserFunction::TRAMPOLINE_INELIGIBLE,
        "classmethod wrapper must never be trampoline-eligible"
    );
    assert_eq!(
        sm_fn.trampoline_arity.get(),
        UserFunction::TRAMPOLINE_INELIGIBLE,
        "staticmethod wrapper must never be trampoline-eligible"
    );
}

#[test]
fn with_function_kind_idempotent_reuses_rc() {
    // When the requested kind already matches, return the same Rc — no
    // reallocation at all.
    let original = make_user_function();
    let wrapped = Value::with_function_kind(Rc::clone(&original), UserFunctionKind::Regular);
    let wrapped_fn = extract_user_function(&wrapped);
    assert!(
        Rc::ptr_eq(&original, &wrapped_fn),
        "kind-preserving wrap must reuse the original Rc"
    );
}

#[test]
fn builtin_function_cached_and_fresh_identity_are_distinct() {
    let cached_a = Value::builtin_function("__core_builtin_identity_test");
    let cached_b = Value::builtin_function("__core_builtin_identity_test");
    let fresh_a = Value::fresh_builtin_function("__core_builtin_identity_test");
    let fresh_b = Value::fresh_builtin_function("__core_builtin_identity_test");

    assert_eq!(cached_a, cached_b);
    assert_ne!(cached_a, fresh_a);
    assert_ne!(fresh_a, fresh_b);
    assert_eq!(cached_a.value_id(), cached_b.value_id());
    assert_ne!(cached_a.value_id(), fresh_a.value_id());
    assert_ne!(fresh_a.value_id(), fresh_b.value_id());

    let fresh_a_function = fresh_a.as_function_rc().expect("builtin function Rc");
    let fresh_b_function = fresh_b.as_function_rc().expect("builtin function Rc");
    *fresh_a_function.module.borrow_mut() = Value::string("changed");
    assert_eq!(
        fresh_a_function
            .module_value_with_default(Some("registry"))
            .as_str(),
        Some("changed")
    );
    assert_eq!(
        fresh_b_function
            .module_value_with_default(Some("registry"))
            .as_str(),
        Some("registry")
    );
}

fn repr_test_class(
    name: &str,
    tag: Option<CanonicalClassTag>,
    base: Option<Rc<RefCell<PyClass>>>,
    defines_repr: bool,
) -> Rc<RefCell<PyClass>> {
    let mut attrs = IndexMap::new();
    if defines_repr {
        attrs.insert(
            "__repr__".to_string(),
            Value::builtin_function("object.__repr__"),
        );
    }
    let mut class = PyClass::new(name, name, base, attrs);
    class.canonical_tag = tag;
    Rc::new(RefCell::new(class))
}

fn list_backed_instance(class: Rc<RefCell<PyClass>>) -> Rc<RefCell<PyInstance>> {
    let mut attrs = InstanceAttrs::new();
    attrs.set_builtin_data(Value::list(vec![Value::int(1), Value::int(2)]));
    Rc::new(RefCell::new(PyInstance { class, attrs }))
}

#[test]
fn backing_repr_reaches_renamed_canonical_base_by_tag() {
    let object = repr_test_class(
        "renamed-object",
        Some(CanonicalClassTag::Object),
        None,
        true,
    );
    let list = repr_test_class(
        "renamed-list",
        Some(CanonicalClassTag::List),
        Some(object),
        true,
    );
    let subclass = repr_test_class("ChangedList", None, Some(list), false);

    let backing = instance_backing_for_repr(&list_backed_instance(subclass));
    assert_eq!(backing.map(|value| value.repr_raw()), Some("[1, 2]".into()));
}

#[test]
fn backing_repr_does_not_trust_spoofed_builtin_or_object_names() {
    let object = repr_test_class("object", Some(CanonicalClassTag::Object), None, true);
    let list = repr_test_class("list", Some(CanonicalClassTag::List), Some(object), true);
    for spoofed_name in ["list", "object"] {
        let spoof = repr_test_class(spoofed_name, None, Some(Rc::clone(&list)), true);
        assert!(
            instance_backing_for_repr(&list_backed_instance(spoof)).is_none(),
            "untagged class named {spoofed_name} must not hide its repr override"
        );
    }
}

#[test]
fn one_element_tuple_is_stored_inline_and_behaves_like_any_tuple() {
    let item = Value::list(vec![Value::int(1)]);
    let tuple = Value::tuple(vec![item.clone()]);

    assert!(tuple.is_tuple());
    assert!(!tuple.is_heap_tuple(), "a 1-tuple needs no heap backing");
    let items = tuple.as_tuple().expect("a 1-tuple is a tuple");
    assert_eq!(items.len(), 1);
    assert!(items[0].is_identical_to(&item));
    assert!(matches!(tuple.kind(), ValueKind::Tuple(items) if items.len() == 1));

    // An alias shares identity; a separately built equal tuple does not.
    let alias = tuple.clone();
    assert!(alias.is_identical_to(&tuple));
    assert_eq!(alias.value_id(), tuple.value_id());
    let equal = Value::tuple_from_slice(std::slice::from_ref(&item));
    assert!(!equal.is_heap_tuple());
    assert_eq!(equal, tuple);
    assert!(!equal.is_identical_to(&tuple));
    assert_ne!(equal.value_id(), tuple.value_id());
    // An unhashable item makes the tuple unhashable; a hashable 1-tuple keys
    // like any equal tuple and unlike its bare item.
    assert!(tuple.to_key().is_none());
    let key = |value: Value| value.to_key().expect("an int tuple is hashable");
    assert_eq!(
        key(Value::tuple(vec![Value::int(7)])),
        key(Value::tuple_from_slice(&[Value::int(7)]))
    );
    assert_ne!(key(Value::tuple(vec![Value::int(7)])), key(Value::int(7)));

    // The neighbouring shapes keep their own representation.
    assert!(Value::tuple(vec![]).is_heap_tuple());
    assert!(!Value::tuple(vec![Value::int(1), Value::int(2)]).is_heap_tuple());
    assert!(Value::tuple(vec![Value::int(0); 4]).is_heap_tuple());

    drop((tuple, alias, equal));
    assert_eq!(item.refcount(), 1, "dropping the tuples releases the item");
}

#[test]
fn slot_storage_is_recycled_without_retaining_keys_or_values() {
    // A private thread keeps this test's pool separate from other tests.
    std::thread::spawn(|| {
        let payload = Value::list(vec![]);
        let args_key: Rc<str> = Rc::from("args");
        let traceback_key: Rc<str> = Rc::from("__traceback__");

        let attrs = InstanceAttrs::from_native_slots(
            [
                (Rc::clone(&args_key), payload.clone()),
                (Rc::clone(&traceback_key), Value::none()),
            ],
            2,
        );
        assert_eq!(attrs.slot_len(), 2);
        assert!(attrs.is_empty(), "slots are not visible attributes");
        assert!(attrs.get_slot("args").unwrap().is_identical_to(&payload));
        assert!(attrs.get_slot("__traceback__").unwrap().is_none());
        drop(attrs);

        // The parked storage is empty: it holds neither the value nor a key.
        assert_eq!(payload.refcount(), 1);
        assert_eq!(Rc::strong_count(&args_key), 1);
        assert_eq!(Rc::strong_count(&traceback_key), 1);

        // The next instance reuses it and sees only its own slots.
        let next = InstanceAttrs::from_native_slots([(Rc::clone(&args_key), Value::int(7))], 1);
        assert_eq!(next.slot_len(), 1);
        assert_eq!(next.get_slot("args").and_then(Value::as_int), Some(7));
        assert!(next.get_slot("__traceback__").is_none());
    })
    .join()
    .expect("slot storage recycling must not panic");
}

#[test]
fn recycled_slot_storage_never_carries_instance_state_over() {
    std::thread::spawn(|| {
        let key: Rc<str> = Rc::from("args");
        let fresh = || InstanceAttrs::from_native_slots([(Rc::clone(&key), Value::int(1))], 1);

        // A finalized instance: the flag must not leak into the next owner.
        let mut finalized = fresh();
        finalized.mark_finalized();
        drop(finalized);
        assert!(!fresh().is_finalized());

        // Storage that also holds a member cell or a built-in backing value
        // is a different shape and is simply freed.
        let backing = Value::list(vec![]);
        let mut other_shape = fresh();
        other_shape.insert_member_slot(MemberSlotId::fresh(), backing.clone());
        other_shape.set_builtin_data(backing.clone());
        drop(other_shape);
        assert_eq!(backing.refcount(), 1);
        let next = fresh();
        assert_eq!(next.member_slot_len(), 0);
        assert!(next.builtin_data().is_none());
        drop(next);

        // Slot-shaped storage that also holds typed native state (#4105) is
        // parked only after the state is released.
        let state = Value::list(vec![]);
        let mut with_state = fresh();
        with_state.set_native_state(state.clone());
        drop(with_state);
        assert_eq!(state.refcount(), 1);
        let next = fresh();
        assert!(next.native_state().is_none());
        assert_eq!(next.slot_len(), 1);

        // Many instances dropped at once stay within the pool's bound and
        // every later instance still starts clean.
        let batch: Vec<InstanceAttrs> = (0..64).map(|_| fresh()).collect();
        drop(batch);
        for _ in 0..64 {
            let attrs = fresh();
            assert_eq!(attrs.slot_len(), 1);
            assert_eq!(attrs.get_slot("args").and_then(Value::as_int), Some(1));
        }
    })
    .join()
    .expect("slot storage recycling must not panic");
}

#[test]
fn instance_attrs_hinted_access_matches_plain_access_for_any_hint() {
    // A hint is only a guess: whatever it holds, hinted reads and writes must
    // agree with `get` / `insert` (#3565).
    let hint = std::cell::Cell::new(0u16);
    for stale in [0u16, 1, 2, 7, u16::MAX] {
        let mut attrs = InstanceAttrs::new();
        attrs.insert("a", Value::int(1));
        attrs.insert("x", Value::int(2));
        attrs.insert("b", Value::int(3));

        hint.set(stale);
        assert_eq!(
            attrs.get_hinted("x", &hint).and_then(Value::as_int),
            Some(2)
        );
        assert_eq!(hint.get(), 1, "a miss re-records the real position");
        assert!(attrs.get_hinted("nope", &hint).is_none());
        assert_eq!(hint.get(), 1, "an absent name leaves the hint alone");

        hint.set(stale);
        let old = attrs.insert_hinted("x", Value::int(20), &hint);
        assert_eq!(old.and_then(|v| v.as_int()), Some(2));
        assert_eq!(attrs.len(), 3);
        assert_eq!(attrs.get("x").and_then(Value::as_int), Some(20));

        // Appending a new key records the slot it landed in.
        hint.set(stale);
        assert!(attrs.insert_hinted("y", Value::int(4), &hint).is_none());
        assert_eq!(hint.get(), 3);
        assert_eq!(
            attrs.get_hinted("y", &hint).and_then(Value::as_int),
            Some(4)
        );

        // Removing an earlier key shifts indices; the stale hint must not
        // return the wrong entry.
        attrs.shift_remove("a");
        assert_eq!(
            attrs.get_hinted("y", &hint).and_then(Value::as_int),
            Some(4)
        );
        assert_eq!(hint.get(), 2);
        assert!(attrs.get_hinted("a", &hint).is_none());
    }
}

#[test]
fn instance_attrs_hinted_access_survives_index_build_and_dict_replacement() {
    let hint = std::cell::Cell::new(0u16);
    let mut attrs = InstanceAttrs::new();
    for i in 0..40 {
        attrs.insert(format!("f{i}"), Value::int(i));
    }
    hint.set(3);
    assert_eq!(
        attrs.get_hinted("f30", &hint).and_then(Value::as_int),
        Some(30)
    );
    assert_eq!(hint.get(), 30);
    assert_eq!(
        attrs
            .insert_hinted("f30", Value::int(-1), &hint)
            .and_then(|v| v.as_int()),
        Some(30)
    );
    assert_eq!(attrs.get("f30").and_then(Value::as_int), Some(-1));
    assert_eq!(attrs.len(), 40);

    // New keys beyond the index threshold still land in the index.
    assert!(attrs.insert_hinted("late", Value::int(5), &hint).is_none());
    assert_eq!(attrs.get("late").and_then(Value::as_int), Some(5));
    assert_eq!(attrs.len(), 41);

    // With a replacement `__dict__`, hinted writes go to that dict and never
    // into the preserved inline storage.
    let mut small = InstanceAttrs::new();
    small.insert("x", Value::int(1));
    let live = Value::dict(PyDict::default());
    small.set_dict_ref(live.clone());
    hint.set(0);
    small.insert_hinted("x", Value::int(9), &hint);
    assert_eq!(small.inline_get("x").and_then(Value::as_int), Some(1));
    assert_eq!(small.get_cloned("x").and_then(|v| v.as_int()), Some(9));
    // The stale inline entry must not be served from a hinted read.
    assert!(small.get_hinted("x", &hint).is_none());
}

#[test]
fn instance_attrs_insert_hinted_keyed_fresh_append_and_edge_cases() {
    let key_x = crate::intern_attr_key("x");
    let key_y = crate::intern_attr_key("y");
    let key_z = crate::intern_attr_key("z");
    assert!(Rc::ptr_eq(&key_x, &crate::intern_attr_key("x")));

    let hint_x = std::cell::Cell::new(0u16);
    let hint_y = std::cell::Cell::new(1u16);
    let hint_z = std::cell::Cell::new(2u16);
    let reserve_9 = std::cell::Cell::new(9u16);

    // Fresh empty instance: first store appends at 0, subsequent stores append
    // at hint without duplicate keys, preserving insertion order.
    let mut attrs = InstanceAttrs::new();
    assert!(
        attrs
            .insert_hinted_keyed(&key_x, true, Value::int(1), &hint_x, &reserve_9)
            .is_none()
    );
    assert!(
        attrs
            .insert_hinted_keyed(&key_y, true, Value::int(2), &hint_y, &reserve_9)
            .is_none()
    );
    assert!(
        attrs
            .insert_hinted_keyed(&key_z, true, Value::int(3), &hint_z, &reserve_9)
            .is_none()
    );
    let order: Vec<&str> = attrs.keys().map(|k| k.as_ref()).collect();
    assert_eq!(order, vec!["x", "y", "z"]);

    // Overwrite hit at hint returns previous value and keeps order.
    let old = attrs.insert_hinted_keyed(&key_y, true, Value::int(20), &hint_y, &reserve_9);
    assert_eq!(old.and_then(|v| v.as_int()), Some(2));
    assert_eq!(attrs.get("y").and_then(Value::as_int), Some(20));

    // Critical soundness check: `len == hint` when `key_y` ALREADY exists at an
    // earlier index (different insertion order on another instance) must
    // overwrite in place instead of appending a duplicate key!
    let mut alt = InstanceAttrs::new();
    alt.insert("y", Value::int(10));
    assert_eq!(alt.len(), 1);
    hint_y.set(1);
    let prev = alt.insert_hinted_keyed(&key_y, true, Value::int(99), &hint_y, &reserve_9);
    assert_eq!(prev.and_then(|v| v.as_int()), Some(10));
    assert_eq!(alt.len(), 1);
    assert_eq!(alt.get("y").and_then(Value::as_int), Some(99));
    assert_eq!(hint_y.get(), 0);

    // Non-interned key (> 40 bytes) works for first store, append, and overwrite.
    let long_name = "a_very_long_attribute_name_exceeding_forty_bytes_limit";
    let long_key = crate::intern_attr_key(long_name);
    assert!(!Rc::ptr_eq(&long_key, &crate::intern_attr_key(long_name)));
    let long_hint = std::cell::Cell::new(0u16);
    let mut long_attrs = InstanceAttrs::new();
    assert!(
        long_attrs
            .insert_hinted_keyed(&long_key, false, Value::int(7), &long_hint, &reserve_9)
            .is_none()
    );
    // Overwrite via a distinct Rc<str> allocation with identical bytes.
    let long_key2 = crate::intern_attr_key(long_name);
    let prev_long =
        long_attrs.insert_hinted_keyed(&long_key2, false, Value::int(8), &long_hint, &reserve_9);
    assert_eq!(prev_long.and_then(|v| v.as_int()), Some(7));
    assert_eq!(long_attrs.len(), 1);
    assert_eq!(long_attrs.get(long_name).and_then(Value::as_int), Some(8));

    // Crossing INDEX_THRESHOLD (>16 attrs) builds and updates the side index.
    let mut wide = InstanceAttrs::new();
    for i in 0..24 {
        let k = crate::intern_attr_key(&format!("attr_{i}"));
        let h = std::cell::Cell::new(i as u16);
        let r = std::cell::Cell::new(4u16);
        assert!(
            wide.insert_hinted_keyed(&k, true, Value::int(i), &h, &r)
                .is_none()
        );
    }
    assert_eq!(wide.len(), 24);
    for i in 0..24 {
        assert_eq!(
            wide.get(&format!("attr_{i}")).and_then(Value::as_int),
            Some(i)
        );
    }

    // Dict-backed instance (`obj.__dict__ = d`) routes through the replacement dict.
    let mut dict_backed = InstanceAttrs::new();
    dict_backed.insert("x", Value::int(1));
    let live = Value::dict(PyDict::default());
    dict_backed.set_dict_ref(live);
    hint_x.set(0);
    dict_backed.insert_hinted_keyed(&key_x, true, Value::int(42), &hint_x, &reserve_9);
    assert_eq!(dict_backed.inline_get("x").and_then(Value::as_int), Some(1));
    assert_eq!(
        dict_backed.get_cloned("x").and_then(|v| v.as_int()),
        Some(42)
    );
}

#[test]
fn store_tuple_pair_reuses_unique_slot_and_preserves_aliases() {
    let payload_a = Value::list(vec![Value::int(1)]);
    let payload_b = Value::list(vec![Value::int(2)]);

    // Replacing a non-tuple value allocates a fresh SmallTuple2.
    let mut slot = Value::none();
    slot.store_tuple_pair(payload_a.clone(), payload_b.clone());
    assert_eq!(slot.as_tuple().map(|items| items.len()), Some(2));
    assert_eq!(payload_a.refcount(), 2);
    assert_eq!(payload_b.refcount(), 2);
    let first_id = slot.value_id();

    // When `slot` is the sole owner, `store_tuple_pair` reuses its slot in place
    // and drops the previous elements.
    slot.store_tuple_pair(Value::int(10), Value::int(20));
    assert_eq!(slot.value_id(), first_id);
    assert_eq!(payload_a.refcount(), 1);
    assert_eq!(payload_b.refcount(), 1);
    assert_eq!(
        slot.as_tuple()
            .map(|items| (items[0].as_int(), items[1].as_int())),
        Some((Some(10), Some(20)))
    );

    // When another handle aliases `slot`, `store_tuple_pair` allocates a fresh
    // tuple so the alias observes its original pair unchanged.
    let alias = slot.clone();
    slot.store_tuple_pair(Value::int(30), Value::int(40));
    assert_ne!(slot.value_id(), alias.value_id());
    assert_eq!(
        alias
            .as_tuple()
            .map(|items| (items[0].as_int(), items[1].as_int())),
        Some((Some(10), Some(20)))
    );
    assert_eq!(
        slot.as_tuple()
            .map(|items| (items[0].as_int(), items[1].as_int())),
        Some((Some(30), Some(40)))
    );
}

#[test]
fn is_identical_to_fast_paths_agree_with_object_id() {
    let nan = Value::float(f64::NAN);
    let big = Value::int(i64::MAX);
    let big_alias = big.clone();
    let samples = [
        Value::none(),
        Value::bool_(true),
        Value::bool_(false),
        Value::int(0),
        Value::int(1),
        Value::int(-1),
        Value::int(12345),
        Value::int(54321),
        big.clone(),
        Value::float(0.0),
        Value::float(-0.0),
        nan.clone(),
        Value::string("abc"),
        Value::list(vec![Value::int(1)]),
        Value::tuple(vec![Value::int(1), Value::int(2)]),
    ];
    for a in &samples {
        for b in &samples {
            assert_eq!(
                a.is_identical_to(b),
                a.object_id().as_int() == b.object_id().as_int(),
                "{a:?} vs {b:?}"
            );
        }
        assert!(a.is_identical_to(a));
        assert!(a.clone().is_identical_to(a));
    }
    // Inline ints with different bits are never identical; a NaN is identical
    // to itself and not to a separately created NaN-valued float of other bits.
    assert!(!Value::int(5).is_identical_to(&Value::int(6)));
    assert!(Value::int(5).is_identical_to(&Value::int(5)));
    assert!(nan.is_identical_to(&nan.clone()));
    assert!(big.is_identical_to(&big_alias));
    assert!(!Value::int(1).is_identical_to(&Value::bool_(true)));
}

#[test]
fn v14_a1_instance_attrs_aux_size_and_recycling() {
    use crate::NativeStatePayload;
    use std::any::Any;

    // Report exact sizes for verification and pin the 128-byte ceiling.
    assert_eq!(std::mem::size_of::<InstanceAttrs>(), 48);
    assert!(
        std::mem::size_of::<NativeStatePayload>() <= 24,
        "NativeStatePayload grew to {} B",
        std::mem::size_of::<NativeStatePayload>()
    );
    eprintln!(
        "v14_a1 sizes: InstanceAttrs={} NativeStatePayload={} InstanceAttrsAux={}",
        std::mem::size_of::<InstanceAttrs>(),
        std::mem::size_of::<NativeStatePayload>(),
        std::mem::size_of::<crate::object_model::InstanceAttrsAux>(),
    );

    // Private thread isolates TLS pools from concurrent tests.
    std::thread::spawn(|| {
        // 1. Inline native state construction & recycling via SPARE_NATIVE_STATE_AUX.
        let payload_rc: Rc<RefCell<dyn Any>> = Rc::new(RefCell::new(42_u64));
        let attrs = InstanceAttrs::from_native_state_inline(Rc::clone(&payload_rc));
        assert!(attrs.has_native_state());
        assert!(attrs.native_state().is_none());
        assert_eq!(
            attrs
                .native_state_inline()
                .unwrap()
                .borrow()
                .downcast_ref::<u64>(),
            Some(&42)
        );
        assert_eq!(Rc::strong_count(&payload_rc), 2);
        drop(attrs);
        assert_eq!(
            Rc::strong_count(&payload_rc),
            1,
            "parked SPARE_NATIVE_STATE_AUX must not retain inline native state"
        );

        // Next inline native-state instance reuses the parked block cleanly.
        let next_rc: Rc<RefCell<dyn Any>> = Rc::new(RefCell::new(99_u64));
        let next = InstanceAttrs::from_native_state_inline(Rc::clone(&next_rc));
        assert!(!next.is_finalized());
        assert_eq!(next.slot_len(), 0);
        assert_eq!(next.member_slot_len(), 0);
        assert!(next.builtin_data().is_none());
        assert_eq!(
            next.native_state_inline()
                .unwrap()
                .borrow()
                .downcast_ref::<u64>(),
            Some(&99)
        );
        drop(next);
        assert_eq!(Rc::strong_count(&next_rc), 1);

        // 2. Unspilled __slots__ member_slots recycle via SPARE_NATIVE_STATE_AUX
        // without retaining values or leaking into subsequent instances.
        let s1 = MemberSlotId::fresh();
        let s2 = MemberSlotId::fresh();
        let val = Value::list(vec![]);
        let mut slotted = InstanceAttrs::new();
        slotted.insert_member_slot(s1, val.clone());
        slotted.insert_member_slot(s2, Value::int(7));
        assert_eq!(slotted.member_slot_len(), 2);
        drop(slotted);
        assert_eq!(val.refcount(), 1);

        let mut slotted2 = InstanceAttrs::new();
        slotted2.insert_member_slot(s1, Value::int(11));
        assert_eq!(slotted2.member_slot_len(), 1);
        assert_eq!(
            slotted2.get_member_slot(s1).and_then(Value::as_int),
            Some(11)
        );
        assert!(slotted2.get_member_slot(s2).is_none());
        drop(slotted2);

        // 3. Small inline entries recycle via SPARE_INLINE_ENTRIES without
        // retaining keys or values.
        let key_a: Rc<str> = Rc::from("a");
        let key_b: Rc<str> = Rc::from("b");
        let item = Value::list(vec![]);
        let mut inline = InstanceAttrs::new();
        inline.append_first_inline_keyed(&key_a, item.clone(), 4);
        inline.insert_inline("b", Value::int(2));
        assert_eq!(inline.inline_len(), 2);
        drop(inline);
        assert_eq!(item.refcount(), 1);
        assert_eq!(Rc::strong_count(&key_a), 1);

        let mut inline2 = InstanceAttrs::new();
        inline2.append_first_inline_keyed(&key_b, Value::int(3), 4);
        assert_eq!(inline2.inline_len(), 1);
        assert!(inline2.get("a").is_none());
        assert_eq!(inline2.get("b").and_then(Value::as_int), Some(3));
        drop(inline2);

        // 4. Pool bounds hold under bulk drops.
        let batch: Vec<InstanceAttrs> = (0..64)
            .map(|i| {
                let mut a = InstanceAttrs::new();
                a.append_first_inline_keyed(&key_a, Value::int(i), 4);
                a.insert_member_slot(s1, Value::int(i));
                a
            })
            .collect();
        drop(batch);
    })
    .join()
    .expect("v14_a1 aux & entries recycling must not panic");
}

#[test]
fn user_function_cold_meta_shares_and_cows_without_sibling_leak() {
    let f1 = make_user_function();
    let mut f2 = (*f1).clone();
    assert!(Rc::ptr_eq(&f1.cold_meta, &f2.cold_meta));
    // Mutating through DerefMut triggers Rc::make_mut copy-on-write so f1 is untouched.
    f2.name = Rc::from("mutated");
    f2.qualname = Rc::from("mod.mutated");
    assert!(!Rc::ptr_eq(&f1.cold_meta, &f2.cold_meta));
    assert_eq!(f1.name.as_ref(), "f");
    assert_eq!(f1.qualname.as_ref(), "f");
    assert_eq!(f2.name.as_ref(), "mutated");
    assert_eq!(f2.qualname.as_ref(), "mod.mutated");
    eprintln!(
        "v14_a6 sizes: UserFunction={} FnColdMeta={} UserFunctionParams={}",
        std::mem::size_of::<UserFunction>(),
        std::mem::size_of::<FnColdMeta>(),
        std::mem::size_of::<UserFunctionParams>(),
    );
    // Grouping the 6 cold fields into Rc<FnColdMeta> + Rc<[UserFunctionParam]>
    // trims UserFunction well below the pre-#4134 layout.
    assert!(
        std::mem::size_of::<UserFunction>() <= 288,
        "UserFunction unexpectedly grew to {} bytes",
        std::mem::size_of::<UserFunction>()
    );
}

#[test]
fn user_function_lazy_annotations_and_compact_defaults_lifecycle() {
    use crate::{UserFunctionAnnotations, UserFunctionDefaults};

    let keys: Rc<[Value]> = Rc::from([
        Value::string("a"),
        Value::string("b"),
        Value::string("return"),
    ]);
    let sentinel = Value::list(Vec::new());
    let f = make_user_function();
    *f.annotations.borrow_mut() = UserFunctionAnnotations::pending_from_slice(
        Rc::clone(&keys),
        &[Value::int(1), sentinel.clone(), Value::int(3)],
    );
    assert!(matches!(
        *f.annotations.borrow(),
        UserFunctionAnnotations::Pending(_)
    ));
    // GC edge traversal visits pending values directly without materializing a dict.
    let mut visited_vals = 0usize;
    struct CountingSink<'a>(&'a mut usize);
    impl crate::GcEdgeSink for CountingSink<'_> {
        fn visit_value(&mut self, _v: &Value) {
            *self.0 += 1;
        }
        fn visit_key(&mut self, _k: &PyKey) {}
        fn visit_dict(&mut self, _rc: &Rc<RefCell<PyDict>>) {}
        fn visit_set(&mut self, _rc: &Rc<crate::SetInner>) {}
        fn visit_instance(&mut self, _rc: &Rc<RefCell<PyInstance>>) {}
        fn visit_class(&mut self, _rc: &Rc<RefCell<PyClass>>) {}
        fn visit_function(&mut self, _rc: &Rc<UserFunction>) {}
        fn visit_generator(&mut self, _rc: &Rc<crate::GeneratorCell>) {}
        fn visit_module(&mut self, _rc: &Rc<RefCell<crate::PyModule>>) {}
        fn visit_env(&mut self, _rc: &crate::EnvRef) {}
        fn visit_cell(&mut self, _cell: &crate::CellSlot) {}
        fn visit_value_box(&mut self, _rc: &Rc<RefCell<Value>>) {}
        fn visit_once_value_box(&mut self, _rc: &Rc<std::cell::OnceCell<Value>>) {}
        fn visit_frozenset_key(&mut self, _rc: &Rc<crate::FrozenSetKey>) {}
        fn visit_builtin_state(
            &mut self,
            _ops: &'static dyn crate::BuiltinTypeOps,
            _rc: &crate::BuiltinState,
        ) {
        }
    }
    let fn_val = Value::user_function(Rc::clone(&f));
    let mut sink = CountingSink(&mut visited_vals);
    let mut visitor = crate::GcVisitor::new(&mut sink);
    let _ = crate::gc_traverse_value_referents(&fn_val, &mut visitor);
    assert!(visited_vals >= 3);
    assert!(matches!(
        *f.annotations.borrow(),
        UserFunctionAnnotations::Pending(_)
    ));

    // Materialize lazily on demand (e.g. gc.get_referents or f.__annotations__).
    f.materialize_annotations_if_pending();
    assert!(matches!(
        *f.annotations.borrow(),
        UserFunctionAnnotations::Materialized(_)
    ));
    let dict = f.annotations_value();
    assert!(dict.is_identical_to(&f.annotations_value()));

    // Unannotated function stays Empty across materialize_annotations_if_pending.
    let empty_f = make_user_function();
    empty_f.materialize_annotations_if_pending();
    assert!(matches!(
        *empty_f.annotations.borrow(),
        UserFunctionAnnotations::Empty
    ));

    // Compact defaults: 0, 1, 2 inline; 3, 4 pooled; 5+ spilled.
    for n in 0..=6 {
        let vals: Vec<Value> = (0..n).map(|i| Value::int(i as i64)).collect();
        let defs = UserFunctionDefaults::from_slice(&vals);
        assert_eq!(defs.as_slice().len(), n);
        let cloned = defs.clone();
        assert_eq!(cloned.as_slice().len(), n);
    }
}
