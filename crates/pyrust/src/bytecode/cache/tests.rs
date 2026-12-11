use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_core::{
    Environment, InstanceAttrs, ParamBind, PyClass, PyInstance, PyModule, UserFunction,
    UserFunctionKind, Value, next_fn_id,
};

use super::{
    AttrCacheEntry, BinOpCacheEntry, GlobalCacheEntry, KwCallCacheEntry, KwCallSimpleCache,
    SiteCache, SparsePcCache, is_attr_cache_site, is_call_builtin_cache_site,
};

fn make_cache_user_function() -> Rc<UserFunction> {
    Rc::new(UserFunction {
        id: next_fn_id(),
        kind: UserFunctionKind::Regular,
        name: Rc::from("method"),
        qualname: Rc::from("C.method"),
        name_overrides: RefCell::new(None),
        module: RefCell::new(Value::unset()),
        doc: RefCell::new(Value::none()),
        attrs: RefCell::new(None),
        annotations: RefCell::new(Value::unset()),
        defaults_override: RefCell::new(None),
        params: Vec::new(),
        param_binds: Rc::new(Vec::new()),
        memo_positional_parameter_count: 0,
        trampoline_arity: std::cell::Cell::new(UserFunction::TRAMPOLINE_INELIGIBLE),
        self_bind: None,
        local_names: Rc::new(HashSet::new()),
        local_index: Rc::new(HashMap::new()),
        global_names: Rc::new(HashSet::new()),
        nonlocal_names: Rc::new(HashSet::new()),
        env: Environment::new(None),
        closure_cells: smallvec::SmallVec::new(),
        is_memo_pure: std::cell::Cell::new(false),
        iterable_coroutine: std::cell::Cell::new(false),
        code_rebound: std::cell::Cell::new(false),
        gc: pyrust_core::GcLink::new(),
        precompiled_code: None,
        wrapped_func: None,
    })
}

#[test]
fn global_cache_entries_guard_namespace_and_shared_module_mutation() {
    let first_namespace = Environment::new(None);
    let second_namespace = Environment::new(None);
    let first_identity = first_namespace.borrow().namespace_id();
    let second_identity = second_namespace.borrow().namespace_id();

    let global = GlobalCacheEntry::environment(first_identity, 7, &Value::string("first"));
    assert_eq!(
        global.lookup(first_identity, 7, 3),
        Some(Value::string("first"))
    );
    assert_eq!(global.lookup(second_identity, 7, 3), None);
    assert_eq!(global.lookup(first_identity, 8, 3), None);
    assert_eq!(
        global.lookup(first_identity, 7, 4),
        Some(Value::string("first")),
        "environment entries must ignore the unrelated structure generation"
    );
    let exhausted =
        GlobalCacheEntry::environment(first_identity, u64::MAX, &Value::string("stale"));
    assert_eq!(exhausted.namespace_id(), None);
    assert_eq!(
        exhausted.lookup(first_identity, u64::MAX, 3),
        None,
        "an exhausted generation must disable cache hits rather than alias an old one"
    );

    let provider = Rc::new(RefCell::new(PyModule::new(
        "builtins".to_string(),
        crate::value::ModuleAttrs::default(),
    )));
    let provider_state = provider.borrow().mutation_state();
    let builtin =
        GlobalCacheEntry::builtin_module(first_identity, 3, provider_state, &Value::int(11));
    assert_eq!(builtin.lookup(first_identity, 7, 3), Some(Value::int(11)));
    assert_eq!(builtin.lookup(second_identity, 7, 3), None);
    assert_eq!(builtin.lookup(first_identity, 7, 4), None);
    assert_eq!(
        builtin.lookup(first_identity, 8, 3),
        Some(Value::int(11)),
        "builtin entries must ignore the unrelated environment generation"
    );
    provider
        .borrow_mut()
        .insert_attr("len".to_string(), Value::int(12));
    assert_eq!(
        builtin.lookup(first_identity, 7, 3),
        None,
        "a mutation through another interpreter's shared module must invalidate"
    );
    let exhausted_builtin = GlobalCacheEntry::builtin_module(
        first_identity,
        u64::MAX,
        provider.borrow().mutation_state(),
        &Value::int(99),
    );
    assert_eq!(exhausted_builtin.namespace_id(), None);
    assert_eq!(
        exhausted_builtin.lookup(first_identity, 7, u64::MAX),
        None,
        "an exhausted structure generation must disable builtin cache hits"
    );
}

#[test]
fn script_fastlocal_cache_always_guards_mirror_epoch() {
    let local_index = Rc::new(HashMap::from([("value".to_string(), 4_u32)]));
    let inline = GlobalCacheEntry::script_fastlocal(
        17,
        23,
        5,
        Rc::downgrade(&local_index),
        4,
        &Value::int(9),
    );
    assert_eq!(
        inline.lookup_with_fastlocal(
            17,
            23,
            0,
            5,
            |_, _, _| panic!("inline values do not need a live-slot read"),
            |_, _| panic!("a register entry never reads a root slot"),
        ),
        Some(Value::int(9))
    );
    assert_eq!(
        inline.lookup_with_fastlocal(
            17,
            23,
            0,
            6,
            |_, _, _| panic!("a stale mirror epoch must reject before slot lookup"),
            |_, _| panic!("a register entry never reads a root slot"),
        ),
        None
    );

    let heap = Value::string("heap string fastlocal locator value");
    let locator =
        GlobalCacheEntry::script_fastlocal(17, 24, 7, Rc::downgrade(&local_index), 4, &heap);
    assert_eq!(
        locator.lookup_with_fastlocal(
            17,
            24,
            0,
            7,
            |epoch, layout, register| {
                assert_eq!(epoch, 7);
                assert!(std::rc::Weak::ptr_eq(layout, &Rc::downgrade(&local_index)));
                assert_eq!(register, 4);
                Some(heap.clone())
            },
            |_, _| panic!("a register entry never reads a root slot"),
        ),
        Some(heap)
    );
}

/// Issue #3423: a root-slot entry caches *where* a global lives, never its
/// value, so rebinding the name is observed by the next hit without any
/// generation advancing, while removing or re-inserting it is a miss.
#[test]
fn environment_slot_entries_read_the_live_binding_and_reject_a_replaced_key() {
    let root = Environment::new(None);
    let namespace_id = root.borrow().namespace_id();
    for name in ["first", "second", "counter"] {
        root.borrow_mut()
            .namespace_values_mut()
            .insert(name, Value::int(1));
    }
    let (index, key) = root
        .borrow()
        .namespace_root_binding_slot("counter", &Value::int(1))
        .expect("a bound name has a slot locator");
    assert_eq!(
        root.borrow()
            .namespace_root_binding_slot("counter", &Value::int(2)),
        None,
        "a value some other provider resolved must not be attributed to the slot"
    );
    let entry = GlobalCacheEntry::environment_slot(namespace_id, 3, index, key);
    let read = |environment_version, structure_version| {
        entry.lookup_with_fastlocal(
            namespace_id,
            environment_version,
            structure_version,
            0,
            |_, _, _| panic!("a root-slot entry never reads a register"),
            |index, key| root.borrow().namespace_root_slot_value(index, key),
        )
    };

    assert_eq!(read(7, 3), Some(Value::int(1)));
    // Rebinding keeps the slot and its key: the entry observes the new value
    // although no generation moved.
    root.borrow_mut()
        .namespace_values_mut()
        .insert("counter", Value::int(41));
    assert_eq!(read(7, 3), Some(Value::int(41)));
    assert_eq!(
        read(8, 3),
        Some(Value::int(41)),
        "root-slot entries must ignore the unrelated value generation"
    );
    assert_eq!(
        read(7, 4),
        None,
        "a structure change (a PEP 695 scope, a deletion) must reject the entry"
    );
    assert_eq!(
        entry.lookup_with_fastlocal(
            namespace_id + 1,
            7,
            3,
            0,
            |_, _, _| None,
            |_, _| panic!("another namespace must reject before the slot read"),
        ),
        None
    );

    // A lexical child reads the same root binding through its parent chain.
    let child = Environment::new(Some(Rc::clone(&root)));
    let (child_index, child_key) = child
        .borrow()
        .namespace_root_binding_slot("counter", &Value::int(41))
        .expect("a child resolves the root slot");
    assert_eq!(
        child
            .borrow()
            .namespace_root_slot_value(child_index, &child_key),
        Some(Value::int(41))
    );

    // `del counter; counter = 5` re-inserts under a fresh key, and deleting an
    // earlier name shifts every later slot: both are ordinary misses.
    root.borrow_mut().namespace_values_mut().remove("counter");
    assert_eq!(read(7, 3), None);
    root.borrow_mut()
        .namespace_values_mut()
        .insert("counter", Value::int(5));
    assert_eq!(read(7, 3), None, "a re-inserted binding has a new key");
    let (index, key) = root
        .borrow()
        .namespace_root_binding_slot("counter", &Value::int(5))
        .expect("the re-inserted name has a slot locator");
    let shifted = GlobalCacheEntry::environment_slot(namespace_id, 3, index, key);
    root.borrow_mut().namespace_values_mut().remove("first");
    assert_eq!(
        shifted.lookup_with_fastlocal(
            namespace_id,
            7,
            3,
            0,
            |_, _, _| None,
            |index, key| root.borrow().namespace_root_slot_value(index, key),
        ),
        None,
        "a shifted slot must never be read as the cached name"
    );

    assert!(matches!(
        GlobalCacheEntry::environment_slot(namespace_id, u64::MAX, 0, Rc::from("counter")),
        GlobalCacheEntry::Empty
    ));
    assert!(matches!(
        GlobalCacheEntry::environment_slot(u64::MAX, 3, 0, Rc::from("counter")),
        GlobalCacheEntry::Empty
    ));
}

#[test]
fn global_cache_preserves_live_identity_without_owning_instances() {
    let class = Rc::new(RefCell::new(PyClass::new("C", "C", None, IndexMap::new())));
    let instance = Rc::new(RefCell::new(PyInstance {
        class,
        attrs: InstanceAttrs::new(),
    }));
    let liveness = Rc::downgrade(&instance);
    let original = Value::py_instance(Rc::clone(&instance));
    let original_id = original.value_id();
    let entry = GlobalCacheEntry::environment(17, 23, &original);

    let hit = entry.lookup(17, 23, 0).expect("live weak cache hit");
    assert_eq!(
        hit.value_id(),
        original_id,
        "upgrading must preserve Python object identity"
    );

    drop(hit);
    drop(original);
    drop(instance);
    assert!(
        liveness.upgrade().is_none(),
        "the global cache must not keep the instance alive"
    );
    assert_eq!(
        entry.lookup(17, 23, 0),
        None,
        "a dead weak value is an ordinary cache miss"
    );
}

#[test]
fn method_cache_preserves_function_identity_without_owning_it() {
    let class = Rc::new(RefCell::new(PyClass::new("C", "C", None, IndexMap::new())));
    let function = make_cache_user_function();
    let liveness = Rc::downgrade(&function);
    let original = Value::user_function(Rc::clone(&function));
    let original_id = original.value_id();
    let entry = AttrCacheEntry::class_attr(&class, 0, 0, &original);
    let AttrCacheEntry::ClassAttr(cached) = &entry else {
        panic!("regular methods must be weak-cacheable");
    };
    let value = &cached.value;

    let hit = value.upgrade().expect("live method cache hit");
    assert_eq!(
        hit.value_id(),
        original_id,
        "method-cache upgrade must preserve function identity"
    );
    drop(hit);
    drop(original);
    drop(function);
    assert!(
        liveness.upgrade().is_none(),
        "the method cache must not close a function -> code -> cache cycle"
    );
    assert!(
        value.upgrade().is_none(),
        "a dropped method backing must turn into a safe cache miss"
    );

    let unsupported = Value::string("longer than the inline string capacity");
    assert!(matches!(
        AttrCacheEntry::class_attr(&class, 0, 0, &unsupported),
        AttrCacheEntry::Uncacheable
    ));
}

#[test]
fn cache_weak_identities_keep_dropped_allocations_reserved_against_aba() {
    let class = Rc::new(RefCell::new(PyClass::new(
        "Old",
        "Old",
        None,
        IndexMap::new(),
    )));
    let class_entry = AttrCacheEntry::InstanceAttr {
        class_ptr: Rc::downgrade(&class),
        class_version: 0,
        epoch: 0,
        index_hint: std::cell::Cell::new(0),
    };
    let old_class_ptr = Rc::as_ptr(&class);
    drop(class);
    let replacement_class = Rc::new(RefCell::new(PyClass::new(
        "New",
        "New",
        None,
        IndexMap::new(),
    )));
    let AttrCacheEntry::InstanceAttr { class_ptr, .. } = class_entry else {
        unreachable!()
    };
    assert!(class_ptr.upgrade().is_none());
    assert_eq!(class_ptr.as_ptr(), old_class_ptr);
    assert_ne!(class_ptr.as_ptr(), Rc::as_ptr(&replacement_class));

    let binds = Rc::new(vec![ParamBind::Reg(0)]);
    let kw_entry = KwCallCacheEntry::Simple(Box::new(KwCallSimpleCache {
        param_binds_ptr: Rc::downgrade(&binds),
        npos: 0,
        trampoline: false,
        slots: smallvec::SmallVec::new(),
        omitted: smallvec::SmallVec::new(),
    }));
    let old_binds_ptr = Rc::as_ptr(&binds);
    drop(binds);
    let replacement_binds = Rc::new(vec![ParamBind::Reg(1)]);
    let KwCallCacheEntry::Simple(cached_kw) = kw_entry else {
        unreachable!()
    };
    assert!(cached_kw.param_binds_ptr.upgrade().is_none());
    assert_eq!(cached_kw.param_binds_ptr.as_ptr(), old_binds_ptr);
    assert_ne!(
        cached_kw.param_binds_ptr.as_ptr(),
        Rc::as_ptr(&replacement_binds)
    );
}

#[test]
fn set_slot_attr_entry_keeps_weak_class_identity_and_stays_compact() {
    let class = Rc::new(RefCell::new(PyClass::new(
        "Slotted",
        "Slotted",
        None,
        IndexMap::new(),
    )));
    let slot_id = pyrust_core::MemberSlotId::fresh();
    let entry = AttrCacheEntry::SetSlotAttr(Box::new(super::SlotAttrCacheEntry {
        class_ptr: Rc::downgrade(&class),
        class_version: 3,
        epoch: 7,
        storage: super::SlotAttrStorage::Member(slot_id),
    }));
    assert!(format!("{entry:?}").starts_with("SetSlotAttr("));
    let AttrCacheEntry::SetSlotAttr(payload) = &entry else {
        unreachable!()
    };
    let old_ptr = Rc::as_ptr(&class);
    drop(class);
    // The weak allocation identity stays reserved after the class dies (ABA).
    assert!(payload.class_ptr.upgrade().is_none());
    assert_eq!(payload.class_ptr.as_ptr(), old_ptr);
    assert!(matches!(payload.storage, super::SlotAttrStorage::Member(id) if id == slot_id));
    assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);
}

/// #3915: native exception slot reads share the boxed `SlotAttr` payload
/// instead of adding an `AttrCacheEntry` variant, so the enum stays compact.
/// The read shape converts to a 2-class read shape, never to a write shape.
#[test]
fn native_slot_attr_entry_stays_compact_and_is_read_only() {
    let class = Rc::new(RefCell::new(PyClass::new("E", "E", None, IndexMap::new())));
    let native = super::NativeSlotRead {
        key: pyrust_core::intern_attr_key("args"),
        index_hint: std::cell::Cell::new(0),
        unset: super::NativeSlotUnset::Miss,
        may_defer_traceback: false,
    };
    let entry = AttrCacheEntry::SlotAttr(Box::new(super::SlotAttrCacheEntry {
        class_ptr: Rc::downgrade(&class),
        class_version: 1,
        epoch: 2,
        storage: super::SlotAttrStorage::Native(native.clone()),
    }));
    assert!(format!("{entry:?}").starts_with("SlotAttr("));
    let shape = entry
        .poly_shape(false)
        .expect("native read has a poly shape");
    assert!(
        matches!(&shape.storage, super::PolyAttrStorage::Native(slot) if slot.same_slot(&native))
    );
    assert!(shape.same_resolution(&entry.poly_shape(false).unwrap()));
    assert!(entry.poly_shape(true).is_none());
    // A different field or unset default is a different resolution.
    let other = super::NativeSlotRead {
        key: pyrust_core::intern_attr_key("__traceback__"),
        index_hint: std::cell::Cell::new(1),
        unset: super::NativeSlotUnset::None,
        may_defer_traceback: true,
    };
    assert!(!native.same_slot(&other));
    assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);
}

/// #3915: real built-in exception instances carry materialized
/// `NativeFieldDomain::Exception` class descriptors; `read_attribute_cache_plan`
/// must classify those reads as `ReadAttributeCachePlan::NativeSlot` while
/// rejecting shadowed/non-exception receivers, and `write_attribute_cache_plan`
/// must admit plain instance attributes while keeping native fields uncached.
#[test]
fn native_exception_slot_read_and_write_plans_classify_real_instances() {
    use crate::interpreter::{
        Interpreter, ReadAttributeCachePlan, WriteAttributeCachePlan, read_attribute_cache_plan,
        write_attribute_cache_plan,
    };
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    let src = "
class PropArgs(Exception):
    @property
    def args(self):
        return ('prop',)

class PlainArgs(Exception):
    args = 'plain'

class Aliased(Exception):
    alias = BaseException.args

class NonExc:
    bad = BaseException.args

ve = ValueError(1)
os_err = OSError(2, 'missing')
name_err = NameError('x', name='nm')
prop_err = PropArgs(1)
plain_err = PlainArgs(1)
aliased_err = Aliased(1)
non_exc = NonExc()
";
    let tokens = Lexer::new(src).unwrap().into_tokens();
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().unwrap();
    let mut interp = Interpreter::default();
    interp.exec_program(&program, false).unwrap();

    let get = |name: &str| {
        interp
            .lookup_name(name)
            .unwrap()
            .unwrap_or_else(|| panic!("missing global {name}"))
    };
    let ve = get("ve");
    let os_err = get("os_err");
    let name_err = get("name_err");
    let prop_err = get("prop_err");
    let plain_err = get("plain_err");
    let aliased_err = get("aliased_err");
    let non_exc = get("non_exc");

    assert!(matches!(
        read_attribute_cache_plan(&ve, "args"),
        ReadAttributeCachePlan::NativeSlot {
            ref key,
            unset: super::NativeSlotUnset::Miss,
            may_defer_traceback: false,
        } if key.as_ref() == "args"
    ));
    assert!(matches!(
        read_attribute_cache_plan(&ve, "__traceback__"),
        ReadAttributeCachePlan::NativeSlot {
            ref key,
            unset: super::NativeSlotUnset::None,
            may_defer_traceback: true,
        } if key.as_ref() == "__traceback__"
    ));
    assert!(matches!(
        read_attribute_cache_plan(&ve, "__cause__"),
        ReadAttributeCachePlan::NativeSlot {
            ref key,
            unset: super::NativeSlotUnset::None,
            may_defer_traceback: false,
        } if key.as_ref() == "__cause__"
    ));
    assert!(matches!(
        read_attribute_cache_plan(&ve, "__suppress_context__"),
        ReadAttributeCachePlan::NativeSlot {
            ref key,
            unset: super::NativeSlotUnset::False,
            may_defer_traceback: false,
        } if key.as_ref() == "__suppress_context__"
    ));
    assert!(matches!(
        read_attribute_cache_plan(&os_err, "errno"),
        ReadAttributeCachePlan::NativeSlot {
            ref key,
            unset: super::NativeSlotUnset::None,
            may_defer_traceback: false,
        } if key.as_ref() == "errno"
    ));
    assert!(matches!(
        read_attribute_cache_plan(&os_err, "characters_written"),
        ReadAttributeCachePlan::NativeSlot {
            ref key,
            unset: super::NativeSlotUnset::Miss,
            may_defer_traceback: false,
        } if key.as_ref() == "characters_written"
    ));
    assert!(matches!(
        read_attribute_cache_plan(&name_err, "name"),
        ReadAttributeCachePlan::NativeSlot {
            ref key,
            unset: super::NativeSlotUnset::None,
            may_defer_traceback: false,
        } if key.as_ref() == "name"
    ));
    assert!(matches!(
        read_attribute_cache_plan(&aliased_err, "alias"),
        ReadAttributeCachePlan::NativeSlot {
            ref key,
            unset: super::NativeSlotUnset::Miss,
            may_defer_traceback: false,
        } if key.as_ref() == "args"
    ));
    assert!(matches!(
        read_attribute_cache_plan(&prop_err, "args"),
        ReadAttributeCachePlan::Property(_)
    ));
    assert!(matches!(
        read_attribute_cache_plan(&plain_err, "args"),
        ReadAttributeCachePlan::Class(_)
    ));
    assert!(matches!(
        read_attribute_cache_plan(&non_exc, "bad"),
        ReadAttributeCachePlan::Uncacheable
    ));

    assert!(matches!(
        write_attribute_cache_plan(&ve, "code"),
        WriteAttributeCachePlan::Instance(_)
    ));
    assert!(matches!(
        write_attribute_cache_plan(&ve, "args"),
        WriteAttributeCachePlan::Uncacheable
    ));
    assert!(matches!(
        write_attribute_cache_plan(&ve, "__traceback__"),
        WriteAttributeCachePlan::Uncacheable
    ));
    assert!(matches!(
        write_attribute_cache_plan(&os_err, "errno"),
        WriteAttributeCachePlan::Uncacheable
    ));
}

#[test]
fn property_get_entry_holds_getter_weakly_and_stays_compact() {
    let class = Rc::new(RefCell::new(PyClass::new("P", "P", None, IndexMap::new())));
    let fget = Value::user_function(Rc::new(UserFunction {
        id: next_fn_id(),
        kind: UserFunctionKind::Regular,
        name: Rc::from("x"),
        qualname: Rc::from("P.x"),
        name_overrides: RefCell::new(None),
        module: RefCell::new(Value::unset()),
        doc: RefCell::new(Value::none()),
        attrs: RefCell::new(None),
        annotations: RefCell::new(Value::unset()),
        defaults_override: RefCell::new(None),
        params: Vec::new(),
        param_binds: Rc::new(Vec::new()),
        memo_positional_parameter_count: 0,
        trampoline_arity: std::cell::Cell::new(UserFunction::TRAMPOLINE_INELIGIBLE),
        self_bind: None,
        local_names: Rc::new(HashSet::new()),
        local_index: Rc::new(HashMap::new()),
        global_names: Rc::new(HashSet::new()),
        nonlocal_names: Rc::new(HashSet::new()),
        env: Environment::new(None),
        closure_cells: smallvec::SmallVec::new(),
        is_memo_pure: std::cell::Cell::new(false),
        iterable_coroutine: std::cell::Cell::new(false),
        code_rebound: std::cell::Cell::new(false),
        gc: pyrust_core::GcLink::new(),
        precompiled_code: None,
        wrapped_func: None,
    }));
    let entry = AttrCacheEntry::PropertyGet(Box::new(super::PropertyGetCacheEntry {
        class_ptr: Rc::downgrade(&class),
        class_version: 2,
        epoch: 5,
        fget: pyrust_core::WeakValueCache::new(&fget).expect("function getter is cacheable"),
    }));
    assert!(format!("{entry:?}").starts_with("PropertyGet("));
    let AttrCacheEntry::PropertyGet(payload) = &entry else {
        unreachable!()
    };
    assert!(payload.fget.upgrade_user_function().is_some());
    // The cache never owns the getter: once the property drops it, the entry
    // is an ordinary miss instead of keeping `function -> code -> cache` alive.
    drop(fget);
    assert!(payload.fget.upgrade_user_function().is_none());
    let old_ptr = Rc::as_ptr(&class);
    drop(class);
    assert!(payload.class_ptr.upgrade().is_none());
    assert_eq!(payload.class_ptr.as_ptr(), old_ptr);
    assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);
}

#[test]
fn class_obj_attr_entry_records_metaclass_and_stays_compact() {
    let class = Rc::new(RefCell::new(PyClass::new("C", "C", None, IndexMap::new())));
    let entry = AttrCacheEntry::class_obj_attr(&class, 3, 7, &Value::int(41));
    assert!(format!("{entry:?}").starts_with("ClassObjAttr("));
    let AttrCacheEntry::ClassObjAttr(payload) = &entry else {
        panic!("a scalar class attribute is cacheable");
    };
    assert_eq!(payload.class_version, 3);
    assert_eq!(payload.epoch, 7);
    // No explicit metatype records the null sentinel; assigning one changes
    // the guard value without touching `mutation_version`.
    assert_eq!(payload.metaclass_ptr, 0);
    assert_eq!(super::class_metaclass_ptr(&class.borrow()), 0);
    let meta = Rc::new(RefCell::new(PyClass::new("M", "M", None, IndexMap::new())));
    class.borrow_mut().metatype = Some(Rc::clone(&meta));
    assert_ne!(
        super::class_metaclass_ptr(&class.borrow()),
        payload.metaclass_ptr
    );
    assert_eq!(payload.value.upgrade().and_then(|v| v.as_int()), Some(41));
    let old_ptr = Rc::as_ptr(&class);
    drop(class);
    assert!(payload.class_ptr.upgrade().is_none());
    assert_eq!(payload.class_ptr.as_ptr(), old_ptr);
    assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);
}

#[test]
fn inline_cache_entry_sizes_stay_compact() {
    use std::mem::size_of;

    assert!(
        size_of::<KwCallCacheEntry>() <= 24,
        "KwCallCacheEntry grew to {} B (guard <= 24 B; keep heavy variants boxed)",
        size_of::<KwCallCacheEntry>()
    );
    assert!(
        size_of::<AttrCacheEntry>() <= 32,
        "AttrCacheEntry grew to {} B (guard <= 32 B; keep heavy variants boxed)",
        size_of::<AttrCacheEntry>()
    );
    assert!(
        size_of::<crate::interpreter::CallBuiltinCacheEntry>() <= 24,
        "CallBuiltinCacheEntry grew to {} B (guard <= 24 B; keep Cached payload boxed)",
        size_of::<crate::interpreter::CallBuiltinCacheEntry>()
    );
    assert!(
        size_of::<crate::bytecode::BuiltinMethodCacheEntry>() <= 16,
        "BuiltinMethodCacheEntry grew to {} B (guard <= 16 B; keep NativeMethod boxed)",
        size_of::<crate::bytecode::BuiltinMethodCacheEntry>()
    );
    assert!(
        size_of::<BinOpCacheEntry>() <= 4,
        "BinOpCacheEntry grew to {} B (guard <= 4 B)",
        size_of::<BinOpCacheEntry>()
    );
    assert!(
        size_of::<crate::bytecode::GlobalStoreCacheEntry>() <= 64,
        "GlobalStoreCacheEntry grew to {} B (guard <= 64 B; one entry per name slot)",
        size_of::<crate::bytecode::GlobalStoreCacheEntry>()
    );
}

#[test]
fn site_cache_and_sparse_pc_cache_allocate_zero_until_populated() {
    use crate::bytecode::Insn;

    let mut site_cache: SiteCache<AttrCacheEntry> = SiteCache::new();
    assert!(site_cache.is_empty());
    assert_eq!(site_cache.heap_bytes(), 0);
    assert!(site_cache.get(0).is_none());

    let insns = vec![
        Insn::LoadNone(0),
        Insn::GetAttr(1, 0, 0),
        Insn::LoadNone(2),
        Insn::SetAttr(0, 1, 2),
        Insn::Return(1),
    ];
    site_cache.set_or_init(
        &insns,
        1,
        is_attr_cache_site,
        || AttrCacheEntry::Empty,
        AttrCacheEntry::megamorphic(),
    );
    assert!(!site_cache.is_empty());
    assert!(site_cache.get(0).is_none());
    assert!(matches!(
        site_cache.get(1),
        Some(AttrCacheEntry::Megamorphic { .. })
    ));
    assert!(site_cache.get(2).is_none());
    assert!(matches!(site_cache.get(3), Some(AttrCacheEntry::Empty)));
    assert!(site_cache.get(4).is_none());
    // 5 bytes pc_to_slot + 2 * size_of::<AttrCacheEntry>() (vs 5 * 64 = 320 B before)
    assert_eq!(
        site_cache.heap_bytes(),
        insns.len() + 2 * std::mem::size_of::<AttrCacheEntry>()
    );

    let mut builtin_cache: SiteCache<crate::interpreter::CallBuiltinCacheEntry> = SiteCache::new();
    let call_insns = vec![Insn::LoadNone(0), Insn::Call(0, 0), Insn::Return(0)];
    assert_eq!(builtin_cache.heap_bytes(), 0);
    builtin_cache.set_or_init(
        &call_insns,
        1,
        is_call_builtin_cache_site,
        || crate::interpreter::CallBuiltinCacheEntry::Empty,
        crate::interpreter::CallBuiltinCacheEntry::Empty,
    );
    assert_eq!(
        builtin_cache.heap_bytes(),
        call_insns.len() + std::mem::size_of::<crate::interpreter::CallBuiltinCacheEntry>()
    );

    // A keyword construction site caches its class plan too (#3592).
    assert!(is_call_builtin_cache_site(&Insn::CallKw {
        func: 0,
        total: 1,
        nkw: 1,
        kwnames_idx: 0,
    }));

    let mut sparse: SparsePcCache<KwCallCacheEntry> = SparsePcCache::new();
    assert!(sparse.is_empty());
    assert_eq!(sparse.capacity(), 0);
    assert_eq!(sparse.heap_bytes(), 0);
    assert!(sparse.get(10).is_none());

    // Insert out of order across the linear-scan/binary-search boundary (> 8 entries).
    for pc in [50usize, 3, 25, 10, 99, 1, 40, 7, 18, 88] {
        sparse.insert(pc, KwCallCacheEntry::Fallback);
    }
    for pc in [1usize, 3, 7, 10, 18, 25, 40, 50, 88, 99] {
        assert!(matches!(sparse.get(pc), Some(KwCallCacheEntry::Fallback)));
    }
    assert!(sparse.get(2).is_none());
    assert!(sparse.get(100).is_none());
}

fn compile_test_script(src: &str) -> crate::bytecode::FnCode {
    let tokens = crate::lexer::Lexer::new(src).unwrap().into_tokens();
    let mut parser = crate::parser::Parser::new(tokens);
    let stmts = parser.parse_program().unwrap();
    let empty = HashSet::new();
    let names = crate::interpreter::collect_local_names(&[], &stmts, &empty, &empty);
    let local_index = Rc::new(
        (0u32..)
            .zip(names)
            .map(|(slot, name)| (name, slot))
            .collect(),
    );
    crate::compiler::compile_script_with_linenos(&stmts, local_index, false, &[], "<test>").unwrap()
}

#[test]
fn compiled_and_optimized_fncode_starts_with_zero_cache_and_handler_free_exc_table_ram() {
    let src = "\
def work(x, y):
    a = x + y
    return a * 2
work(1, 2)
";
    let raw = compile_test_script(src);
    let assert_zero_caches = |code: &crate::bytecode::FnCode, stage: &str| {
        assert!(
            code.attr_cache.borrow().is_empty(),
            "{stage}: attr_cache must start unallocated"
        );
        assert_eq!(
            code.global_cache.borrow().capacity(),
            0,
            "{stage}: global_cache must start unallocated"
        );
        assert_eq!(
            code.binop_cache.borrow().capacity(),
            0,
            "{stage}: binop_cache must start unallocated"
        );
        assert_eq!(
            code.kwcall_cache.borrow().capacity(),
            0,
            "{stage}: kwcall_cache must start unallocated"
        );
        assert_eq!(
            code.fmt_spec_cache.borrow().capacity(),
            0,
            "{stage}: fmt_spec_cache must start unallocated"
        );
        assert!(
            code.call_builtin_cache.borrow().is_empty(),
            "{stage}: call_builtin_cache must start unallocated"
        );
        assert!(
            code.builtin_method_cache.borrow().is_empty(),
            "{stage}: builtin_method_cache must start unallocated"
        );
        assert_eq!(
            code.super_method_cache.borrow().capacity(),
            0,
            "{stage}: super_method_cache must start unallocated"
        );
        assert_eq!(
            code.exc_table.capacity(),
            0,
            "{stage}: handler-free exc_table must allocate 0 bytes"
        );
        for proto in &code.fn_protos {
            assert!(proto.code.attr_cache.borrow().is_empty());
            assert_eq!(proto.code.global_cache.borrow().capacity(), 0);
            assert_eq!(proto.code.binop_cache.borrow().capacity(), 0);
            assert_eq!(proto.code.kwcall_cache.borrow().capacity(), 0);
            assert_eq!(proto.code.fmt_spec_cache.borrow().capacity(), 0);
            assert!(proto.code.call_builtin_cache.borrow().is_empty());
            assert!(proto.code.builtin_method_cache.borrow().is_empty());
            assert_eq!(proto.code.super_method_cache.borrow().capacity(), 0);
            assert_eq!(proto.code.exc_table.capacity(), 0);
        }
    };

    assert_zero_caches(&raw, "Compiler::finish");
    let mir_lowered = crate::mir::optimize_fncode_via_mir(raw.clone());
    assert_zero_caches(&mir_lowered, "lower_mir_to_fncode");
    let optimized = crate::optimizer::optimize(raw);
    assert_zero_caches(&optimized, "optimize_fn_code");
    assert!(!optimized.has_exc_handlers);
    assert!(!optimized.fn_protos[0].code.has_exc_handlers);
}

#[test]
fn sparse_inline_caches_preserve_hits_and_reentrancy_safety() {
    let src = r#"
class Node:
    def __init__(self, v):
        self.v = v

    def walk(self, depth, step=1):
        if depth <= 0:
            return f"{self.v:.1f}"
        # Re-entrantly exercises CallMethod, CallKw, GetAttr, SetAttr,
        # BinOp (float), FormatValueSpec, and builtin len() on the same FnCode.
        self.v = self.v + float(step)
        sub = self.walk(depth - 1, step=step)
        return f"{len(sub)}:{sub}"

class Slotted:
    __slots__ = ("x",)
    def __init__(self, x):
        self.x = x

def kw_target(a, b=2, c=3):
    return a + b + c

def run():
    n = Node(1.5)
    r1 = n.walk(4, step=2)
    s = Slotted(41)
    r2 = s.x + s.x - 41
    d = {"b": 20, "c": 30}
    r3 = kw_target(10, **d)
    r4 = kw_target(*(10, 20), **{"c": 30})
    return (r1, r2, r3, r4)

result = run()
assert result == ('9:7:5:3:9.5', 41, 60, 60), result
"#;
    let mut interp = crate::interpreter::Interpreter::default();
    let tokens = crate::lexer::Lexer::new(src).unwrap().into_tokens();
    let mut parser = crate::parser::Parser::new(tokens);
    let stmts = parser.parse_program().unwrap();
    interp
        .exec_program(&stmts, false)
        .expect("re-entrant inline caches must preserve exact results");
}

/// Execute `src` and return the named module-level function's compiled body.
fn executed_function_code(
    interp: &mut crate::interpreter::Interpreter,
    name: &str,
) -> (Value, *const crate::bytecode::FnCode) {
    let function = interp
        .lookup_name(name)
        .expect("lookup succeeds")
        .unwrap_or_else(|| panic!("{name} must be defined"));
    let pyrust_core::ValueKind::UserFunction(f) = function.kind() else {
        panic!("{name} must be a UserFunction");
    };
    let code: *const crate::bytecode::FnCode = f
        .precompiled_code
        .as_deref()
        .and_then(|any| any.downcast_ref::<crate::bytecode::FnCode>())
        .unwrap_or_else(|| panic!("{name} must have precompiled FnCode"));
    (function, code)
}

fn call_method_pc(code: &crate::bytecode::FnCode) -> usize {
    code.insns
        .iter()
        .position(|insn| matches!(insn, crate::bytecode::Insn::CallMethod { .. }))
        .expect("function body must contain a fused CallMethod site")
}

/// Issue #3379: each `CallMethod` site records the typed target for its
/// built-in receiver, demotes on a second receiver shape, and allocates
/// nothing for a site that never ran.
#[test]
fn builtin_method_cache_records_typed_targets_per_site() {
    use crate::bytecode::BuiltinMethodCacheEntry;

    let mut interp = crate::interpreter::Interpreter::default();
    interp
        .exec_source(
            r#"
from collections import deque

def on_list(o):
    return o.append(1)

def on_deque(o):
    return o.append(1)

def on_both(o):
    return o.append(1)

def on_user(o):
    return o.append(1)

def never_called(o):
    return o.append(1)

class User:
    def append(self, x):
        return x

for _ in range(4):
    on_list([])
    on_deque(deque())
    on_both([])
    on_both(deque())
    on_user(User())
"#,
            None,
            None,
        )
        .expect("cache probe script must execute");

    let entry_at = |name: &str, interp: &mut crate::interpreter::Interpreter| {
        let (_keepalive, code) = executed_function_code(interp, name);
        // SAFETY: `_keepalive` holds the function (and so its `FnCode`) alive
        // for the duration of this closure.
        let code = unsafe { &*code };
        let pc = call_method_pc(code);
        code.builtin_method_cache.borrow().get(pc).cloned()
    };

    assert!(matches!(
        entry_at("on_list", &mut interp),
        Some(BuiltinMethodCacheEntry::Container(_))
    ));
    assert!(matches!(
        entry_at("on_deque", &mut interp),
        Some(BuiltinMethodCacheEntry::NativeMethod(_))
    ));
    {
        let (_keepalive, deque_code) = executed_function_code(&mut interp, "on_deque");
        // SAFETY: `_keepalive` keeps the function's `FnCode` alive.
        let deque_code = unsafe { &*deque_code };
        assert!(
            deque_code.attr_cache.borrow().is_empty(),
            "native-method site claimed by builtin_method_cache must not populate attr_cache"
        );
    }
    assert!(matches!(
        entry_at("on_both", &mut interp),
        Some(BuiltinMethodCacheEntry::Megamorphic)
    ));
    assert!(
        !matches!(
            entry_at("on_user", &mut interp),
            Some(BuiltinMethodCacheEntry::Container(_) | BuiltinMethodCacheEntry::NativeMethod(_))
        ),
        "a Python-level method must never be cached as a built-in target"
    );
    let (_keepalive, cold) = executed_function_code(&mut interp, "never_called");
    // SAFETY: `_keepalive` keeps the function's `FnCode` alive.
    let cold = unsafe { &*cold };
    assert!(
        cold.builtin_method_cache.borrow().is_empty(),
        "an unexecuted function must pay 0 heap bytes for the cache"
    );
}

/// The compiled body of `class_name.method_name` after `interp` ran a script.
fn executed_method_code(
    interp: &mut crate::interpreter::Interpreter,
    class_name: &str,
    method_name: &str,
) -> (Value, *const crate::bytecode::FnCode) {
    let class = interp
        .lookup_name(class_name)
        .expect("lookup succeeds")
        .unwrap_or_else(|| panic!("{class_name} must be defined"));
    let pyrust_core::ValueKind::PyClass(class) = class.kind() else {
        panic!("{class_name} must be a class");
    };
    let function = class
        .borrow()
        .attrs
        .get(method_name)
        .cloned()
        .unwrap_or_else(|| panic!("{class_name}.{method_name} must be defined"));
    let pyrust_core::ValueKind::UserFunction(f) = function.kind() else {
        panic!("{class_name}.{method_name} must be a UserFunction");
    };
    let code: *const crate::bytecode::FnCode = f
        .precompiled_code
        .as_deref()
        .and_then(|any| any.downcast_ref::<crate::bytecode::FnCode>())
        .unwrap_or_else(|| panic!("{class_name}.{method_name} must have precompiled FnCode"));
    (function, code)
}

/// Issue #3424: each fused `super().name(...)` site caches the method it
/// resolved per `(receiver class, defining class)` pair, stays generic for a
/// target that is not a plain method, and allocates nothing until it runs.
#[test]
fn super_method_cache_records_resolutions_per_site() {
    use crate::bytecode::SuperMethodSite;

    let mut interp = crate::interpreter::Interpreter::default();
    interp
        .exec_source(
            r#"
class A:
    def f(self, x):
        return x

    @property
    def prop(self):
        return lambda: "prop"

    @classmethod
    def cm(cls):
        return cls.__name__


class B(A):
    def mono(self, x):
        return super().f(x)

    def poly(self, x):
        return super().f(x)

    def mega(self, x):
        return super().f(x)

    def to_property(self):
        return super().prop()

    def to_classmethod(self):
        return super().cm()

    def to_builtin(self):
        return super().__repr__()

    def mixed(self):
        return super().f(1)

    def patched(self):
        return super().f(1)

    def never(self):
        return super().f(0)


subclasses = [type(f"S{i}", (B,), {}) for i in range(10)]
b = B()
for _ in range(4):
    assert b.mono(1) == 1
    assert b.to_property() == "prop"
    assert b.to_classmethod() == "B"
    assert b.to_builtin().startswith("<")
    for cls in subclasses[:2]:
        assert cls().poly(2) == 2
    for cls in subclasses:
        assert cls().mega(3) == 3

# A class mutation invalidates the stamp: the same pair is resolved again and
# must replace its stale entry rather than take a second way.
assert b.patched() == 1
A.unrelated = 1
assert b.patched() == 1


class Mixin(A):
    f = property(lambda self: (lambda x: "mixin"))


class Leaf(B, Mixin):
    pass


# `mixed` runs for `B` (next in the MRO is `A.f`, a plain method) and for
# `Leaf` (next in the MRO is `Mixin.f`, a property).
assert b.mixed() == 1
assert Leaf().mixed() == "mixin"
assert b.mixed() == 1
"#,
            None,
            None,
        )
        .expect("super cache probe script must execute");

    let site_of = |method: &str, interp: &mut crate::interpreter::Interpreter| {
        let (_keepalive, code) = executed_method_code(interp, "B", method);
        // SAFETY: `_keepalive` holds the function (and so its `FnCode`) alive
        // for the duration of this closure.
        let code = unsafe { &*code };
        let pc = code
            .insns
            .iter()
            .position(|insn| matches!(insn, crate::bytecode::Insn::LoadSuperMethod { .. }))
            .expect("method body must contain a fused super call");
        code.super_method_cache.borrow().get(pc).cloned()
    };

    assert_eq!(
        site_of("mono", &mut interp)
            .as_ref()
            .and_then(SuperMethodSite::cached_pairs),
        Some((1, 0)),
        "one receiver class resolves to one cached plain method"
    );
    assert_eq!(
        site_of("poly", &mut interp)
            .as_ref()
            .and_then(SuperMethodSite::cached_pairs),
        Some((2, 0)),
        "each receiver class gets its own entry"
    );
    assert!(
        matches!(
            site_of("mega", &mut interp),
            Some(SuperMethodSite::Megamorphic)
        ),
        "more receiver classes than ways stops caching"
    );
    for method in ["to_property", "to_classmethod", "to_builtin"] {
        assert!(
            matches!(site_of(method, &mut interp), Some(SuperMethodSite::Generic)),
            "{method}: a target that is not a plain method keeps the site generic"
        );
    }
    assert_eq!(
        site_of("patched", &mut interp)
            .as_ref()
            .and_then(SuperMethodSite::cached_pairs),
        Some((1, 0)),
        "a class mutation re-resolves the same pair in place"
    );
    assert_eq!(
        site_of("mixed", &mut interp)
            .as_ref()
            .and_then(SuperMethodSite::cached_pairs),
        Some((1, 1)),
        "a later non-method resolution is remembered beside the method"
    );

    let (_keepalive, cold) = executed_method_code(&mut interp, "B", "never");
    // SAFETY: `_keepalive` keeps the function's `FnCode` alive.
    let cold = unsafe { &*cold };
    assert_eq!(
        cold.super_method_cache.borrow().capacity(),
        0,
        "an unexecuted site must pay 0 heap bytes for the cache"
    );
}

/// Issue #3925: `SuperMethodSite` stays pointer-sized (8 bytes) and caches the
/// per-site `__class__` memo keyed by `(env, namespace_id, structure_version)`
/// while keeping factory classes sharing `FnCode` isolated and explicit
/// `exec` namespaces uncached.
#[test]
fn super_method_site_class_memo_and_size_invariant() {
    use crate::bytecode::SuperMethodSite;

    assert!(
        std::mem::size_of::<SuperMethodSite>() <= 16,
        "SuperMethodSite must stay compact with a boxed payload (got {} bytes)",
        std::mem::size_of::<SuperMethodSite>()
    );

    let mut interp = crate::interpreter::Interpreter::default();
    interp
        .exec_source(
            r#"
class Base:
    def f(self, x):
        return x + 1

class Child(Base):
    def f(self, x):
        return super().f(x) * 2

c = Child()
assert c.f(3) == 8
assert c.f(4) == 10

# Trigger a root structure_version bump via globals() exposure + mutation, then
# run again to verify the memo re-validates cleanly.
globals()["_bump_v12"] = 1
assert c.f(5) == 12

# Factory-created classes sharing FnCode must resolve each class's own __class__.
def make_cls(tag):
    class P:
        def who(self):
            return tag
    class D(P):
        def who(self):
            return "D:" + super().who()
    return D

D1 = make_cls("one")
D2 = make_cls("two")
d1, d2 = D1(), D2()
for _ in range(4):
    assert d1.who() == "D:one"
    assert d2.who() == "D:two"
for _ in range(4):
    assert d1.who() == "D:one"

# Explicit exec namespace disables the __class__ memo.
ns = {}
exec("""
class EB:
    def g(self):
        return 7
class EC(EB):
    def g(self):
        return super().g() + 1
ec_res = EC().g()
""", ns)
assert ns["ec_res"] == 8
"#,
            None,
            None,
        )
        .expect("super __class__ memo test script must execute");

    let (_keepalive, code) = executed_method_code(&mut interp, "Child", "f");
    // SAFETY: `_keepalive` keeps the function's `FnCode` alive.
    let code = unsafe { &*code };
    let pc = code
        .insns
        .iter()
        .position(|insn| matches!(insn, crate::bytecode::Insn::LoadSuperMethod { .. }))
        .expect("Child.f must contain LoadSuperMethod");
    let site = code
        .super_method_cache
        .borrow()
        .get(pc)
        .cloned()
        .expect("Child.f super site must be populated");
    assert_eq!(site.cached_pairs(), Some((1, 0)));
    assert!(
        site.has_live_class_memo(),
        "normal class method site must populate its live __class__ memo"
    );

    let (_keepalive_d1, d1_code) = executed_method_code(&mut interp, "D1", "who");
    // SAFETY: `_keepalive_d1` keeps `D1.who`'s `FnCode` alive.
    let d1_code = unsafe { &*d1_code };
    let d1_pc = d1_code
        .insns
        .iter()
        .position(|insn| matches!(insn, crate::bytecode::Insn::LoadSuperMethod { .. }))
        .expect("D1.who must contain LoadSuperMethod");
    let d1_site = d1_code
        .super_method_cache
        .borrow()
        .get(d1_pc)
        .cloned()
        .expect("D1.who super site must be populated");
    assert_eq!(d1_site.cached_pairs(), Some((2, 0)));
    assert!(
        d1_site.has_live_class_memo(),
        "factory method site must refresh its live __class__ memo"
    );
}

/// Attribute-cache entry kind at the single `GetAttr` / `SetAttr` site of the
/// named module-level function (#3674).
fn attr_site_kind(interp: &mut crate::interpreter::Interpreter, name: &str) -> &'static str {
    let (_keepalive, code) = executed_function_code(interp, name);
    // SAFETY: `_keepalive` holds the function (and so its `FnCode`) alive
    // for the duration of this call.
    let code = unsafe { &*code };
    let pc = code
        .insns
        .iter()
        .position(|insn| {
            matches!(
                insn,
                crate::bytecode::Insn::GetAttr(..) | crate::bytecode::Insn::SetAttr(..)
            )
        })
        .expect("function body must contain an attribute site");
    match code.attr_cache.borrow().get(pc) {
        None | Some(AttrCacheEntry::Empty) => "empty",
        Some(AttrCacheEntry::InstanceAttr { .. }) => "instance",
        Some(AttrCacheEntry::SetInstanceAttr { .. }) => "set-instance",
        Some(AttrCacheEntry::PolyAttr(_)) => "poly",
        Some(AttrCacheEntry::PolySetAttr(_)) => "poly-set",
        Some(AttrCacheEntry::ClassAttr(_)) => "class",
        Some(AttrCacheEntry::PropertyGet(_)) => "property",
        Some(AttrCacheEntry::NativePropertyGet(_)) => "native-property",
        Some(AttrCacheEntry::Megamorphic { .. }) => "megamorphic",
        Some(other) => panic!("unexpected attr cache entry {other:?}"),
    }
}

/// Issue #4015: a `GetAttr` site reading a native getter property (a
/// `#[getter]` or `io`'s property-wrapped `closed` method) caches the
/// getter's registry dispatch; class mutation (override, delete) and an
/// in-place `property.__init__` invalidate it, and a class with `__getattr__`
/// never fills it.
#[test]
fn native_getter_sites_cache_registry_dispatch_and_invalidate() {
    let mut interp = crate::interpreter::Interpreter::default();
    interp
        .exec_source(
            r#"
import datetime
import io

class Sub(io.StringIO):
    pass

class Hooked(io.StringIO):
    def __getattr__(self, name):
        return "fallback:" + name

def read_year(d):
    return d.year
def read_closed(o):
    return o.closed
def read_hooked(o):
    return o.closed
def read_override(o):
    return o.closed
def read_deleted(o):
    return o.closed
def read_reinit(o):
    return o.closed

d = datetime.date(2024, 1, 2)
for _ in range(4):
    assert read_year(d) == 2024

s = io.StringIO()
for _ in range(4):
    assert read_closed(s) is False
s.close()
assert read_closed(s) is True

h = Hooked()
for _ in range(4):
    assert read_hooked(h) is False

sub = Sub()
for _ in range(4):
    assert read_override(sub) is False
Sub.closed = property(lambda self: "overridden")
for _ in range(4):
    assert read_override(sub) == "overridden"

for _ in range(4):
    assert read_deleted(sub) == "overridden"
del Sub.closed
for _ in range(4):
    assert read_deleted(sub) is False

r = io.StringIO()
for _ in range(4):
    assert read_reinit(r) is False
prop = vars(io.StringIO)["closed"]
original = prop.fget
property.__init__(prop, lambda self: "reinit")
try:
    reinit_seen = read_reinit(r)
finally:
    property.__init__(prop, original)
assert reinit_seen == "reinit", reinit_seen
for _ in range(4):
    assert read_reinit(r) is False
"#,
            None,
            None,
        )
        .expect("native getter cache probe script must execute");

    assert_eq!(
        attr_site_kind(&mut interp, "read_year"),
        "native-property",
        "a pyrust_module! #[getter] (`date.year.__get__`) caches its dispatch"
    );
    assert_eq!(
        attr_site_kind(&mut interp, "read_closed"),
        "native-property",
        "a plain native method wrapped in a property (`StringIO.closed`) caches"
    );
    assert_eq!(
        attr_site_kind(&mut interp, "read_hooked"),
        "empty",
        "a class with __getattr__ must never cache a native getter"
    );
    assert_eq!(
        attr_site_kind(&mut interp, "read_override"),
        "property",
        "overriding the native getter refills as a Python property"
    );
    assert_eq!(
        attr_site_kind(&mut interp, "read_deleted"),
        "native-property",
        "deleting the override refills the inherited native getter"
    );
    assert_eq!(
        attr_site_kind(&mut interp, "read_reinit"),
        "native-property"
    );
}

fn native_getter_stub(
    _interp: &mut crate::interpreter::Interpreter,
    _args: &[crate::interpreter::ExpandedCallArg],
) -> crate::error::Result<Value> {
    Ok(Value::none())
}

/// Issue #4015: the native getter payload is boxed (the enum stays within its
/// 32-byte budget), holds the class, the property and its `fget` slot only
/// weakly, and stops validating once `property.__init__` swaps the getter.
#[test]
fn native_property_get_entry_is_boxed_weak_and_tracks_fget_slot() {
    let class = Rc::new(RefCell::new(PyClass::new("N", "N", None, IndexMap::new())));
    let prop = pyrust_builtins::property::property(
        Value::builtin_function("len"),
        Value::none(),
        Value::none(),
    );
    let pyrust_core::ValueKind::BuiltinObject { state, .. } = prop.kind() else {
        panic!("a property is a builtin object");
    };
    let property = Rc::downgrade(state);
    let fget = pyrust_builtins::property::with_property(&prop, |s| Rc::downgrade(&s.fget))
        .expect("full property");
    let entry =
        AttrCacheEntry::native_property_get(&class, 2, 5, native_getter_stub, property, fget);
    assert!(format!("{entry:?}").starts_with("NativePropertyGet("));
    assert!(matches!(
        entry.mono_class(),
        Some((_, super::AttrCacheReceiver::Instance))
    ));
    let AttrCacheEntry::NativePropertyGet(payload) = &entry else {
        unreachable!()
    };
    assert_eq!((payload.class_version, payload.epoch), (2, 5));
    assert!(payload.current_dispatch().is_some());
    // The cache never owns the class, the property or the getter.
    assert_eq!(Rc::strong_count(&class), 1);
    assert_eq!(payload.fget.strong_count(), 1);

    // `property.__init__` replaces the accessors in place without any class
    // mutation: the old `fget` slot dies (its address stays reserved) and the
    // entry stops validating.
    assert!(pyrust_builtins::property::reinit_property(
        &prop,
        Value::builtin_function("len"),
        Value::none(),
        Value::none(),
        None,
    ));
    assert_eq!(payload.fget.strong_count(), 0);
    assert!(payload.current_dispatch().is_none());

    drop(prop);
    assert!(payload.property.upgrade().is_none());
    assert!(payload.current_dispatch().is_none());
    let old_ptr = Rc::as_ptr(&class);
    drop(class);
    assert!(payload.class_ptr.upgrade().is_none());
    assert_eq!(payload.class_ptr.as_ptr(), old_ptr);
    assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);
}

/// Issue #3674: a second live class grows instance-dict / slot sites to a
/// two-class entry (load and store); a third deopts to `Megamorphic`; a long
/// monomorphic phase afterwards re-specializes; and a dead cached class is
/// replaced instead of deoptimizing the site.
#[test]
fn attr_sites_go_polymorphic_respecialize_and_refill_dead_classes() {
    let mut interp = crate::interpreter::Interpreter::default();
    interp
        .exec_source(
            r#"
class A:
    pass
class B:
    pass
class C:
    pass
class S:
    __slots__ = ("x",)

def load2(o):
    return o.x
def load_slot_mix(o):
    return o.x
def load3(o):
    return o.x
def store2(o, v):
    o.x = v
def store3(o, v):
    o.x = v
def load_back(o):
    return o.x
def load_dead(o):
    return o.x
def store_dead(o, v):
    o.x = v

a, b, c, s = A(), B(), C(), S()
for o in (a, b, c, s):
    o.x = 1
for _ in range(3):
    for o in (a, b):
        store2(o, 2)
        assert load2(o) == 2
    for o in (a, s):
        assert load_slot_mix(o) in (1, 2)
    for o in (a, b, c):
        store3(o, 3)
        assert load3(o) == 3
for o in (a, b, c):
    load_back(o)
for _ in range(400):
    assert load_back(a) == 3

def make(v):
    class Gone:
        pass
    g = Gone()
    store_dead(g, v)
    return load_dead(g)
for v in range(4):
    assert make(v) == v
"#,
            None,
            None,
        )
        .expect("attr cache probe script must execute");

    assert_eq!(attr_site_kind(&mut interp, "load2"), "poly");
    assert_eq!(attr_site_kind(&mut interp, "load_slot_mix"), "poly");
    assert_eq!(attr_site_kind(&mut interp, "store2"), "poly-set");
    assert_eq!(attr_site_kind(&mut interp, "load3"), "megamorphic");
    assert_eq!(attr_site_kind(&mut interp, "store3"), "megamorphic");
    assert_eq!(
        attr_site_kind(&mut interp, "load_back"),
        "instance",
        "a megamorphic site must re-specialize after its cooldown"
    );
    assert_eq!(
        attr_site_kind(&mut interp, "load_dead"),
        "instance",
        "a dead cached class must be replaced, not deoptimized"
    );
    assert_eq!(attr_site_kind(&mut interp, "store_dead"), "set-instance");
}

/// Issue #3674: `Megamorphic` takes the slow path for exactly the cooldown,
/// then re-specializes only after a full window of misses from at most two
/// classes; a third class in the window restarts the cooldown without asking
/// for a (plan-computing) refill.
#[test]
fn megamorphic_attr_entry_cooldown_and_respecialization_window() {
    use super::attr::{ATTR_CACHE_RESPECIALIZE_COOLDOWN, ATTR_CACHE_RESPECIALIZE_WINDOW};
    let never = || -> usize { panic!("receiver identity is only read inside the window") };
    let entry = AttrCacheEntry::megamorphic();
    let cool_down = |entry: &AttrCacheEntry| {
        for _ in 0..ATTR_CACHE_RESPECIALIZE_COOLDOWN {
            assert!(entry.tick_skip_refill(never));
        }
    };

    // Two alternating classes fill the window: refill on its last miss.
    cool_down(&entry);
    for i in 0..ATTR_CACHE_RESPECIALIZE_WINDOW - 1 {
        assert!(entry.tick_skip_refill(|| 0x100 + usize::from(i % 2) * 0x10));
    }
    assert!(!entry.tick_skip_refill(|| 0x110), "window passed: refill");

    // A failed refill waits a full cooldown again; then a third class in
    // the window keeps the site megamorphic and restarts the cooldown.
    cool_down(&entry);
    assert!(entry.tick_skip_refill(|| 0x100));
    assert!(entry.tick_skip_refill(|| 0x110));
    assert!(
        entry.tick_skip_refill(|| 0x120),
        "third class: stay megamorphic"
    );
    cool_down(&entry);

    // A single class (a phase change) also passes the window.
    for _ in 0..ATTR_CACHE_RESPECIALIZE_WINDOW - 1 {
        assert!(entry.tick_skip_refill(|| 0x200));
    }
    assert!(!entry.tick_skip_refill(|| 0x200));

    assert!(AttrCacheEntry::Uncacheable.tick_skip_refill(never));
    assert!(!AttrCacheEntry::Empty.tick_skip_refill(never));
}

/// Issue #3674: the polymorphic payload is boxed, so the enum stays compact,
/// and each shape keeps a weak (ABA-safe, cycle-free) class identity.
#[test]
fn poly_attr_entry_is_boxed_and_holds_classes_weakly() {
    let first = Rc::new(RefCell::new(PyClass::new(
        "First",
        "First",
        None,
        IndexMap::new(),
    )));
    let second = Rc::new(RefCell::new(PyClass::new(
        "Second",
        "Second",
        None,
        IndexMap::new(),
    )));
    let mono = |class: &Rc<RefCell<PyClass>>| AttrCacheEntry::InstanceAttr {
        class_ptr: Rc::downgrade(class),
        class_version: 1,
        epoch: 2,
        index_hint: std::cell::Cell::new(0),
    };
    let entry = AttrCacheEntry::poly(
        false,
        mono(&first).poly_shape(false).unwrap(),
        mono(&second).poly_shape(false).unwrap(),
    );
    assert!(mono(&first).poly_shape(true).is_none());
    let AttrCacheEntry::PolyAttr(poly) = &entry else {
        panic!("expected PolyAttr, got {entry:?}");
    };
    assert!(poly.shape_for(Rc::as_ptr(&first)).is_some());
    assert!(poly.shape_for(Rc::as_ptr(&second)).is_some());
    assert_eq!(Rc::strong_count(&first), 1);
    let second_ptr = Rc::as_ptr(&second);
    drop(second);
    // The dead class's allocation stays reserved, so no new class can reuse
    // its address and hit the stale shape.
    assert_eq!(poly.shapes[1].class_ptr.strong_count(), 0);
    assert_eq!(poly.shapes[1].class_ptr.as_ptr(), second_ptr);
    assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);
}

/// Issue #3924: `SetInstanceAttr` carries a boxed payload with its pre-interned
/// key and reservation hint so `AttrCacheEntry` remains <= 32 bytes.
#[test]
fn set_instance_attr_entry_is_boxed_and_preserves_size_budget() {
    let class = Rc::new(RefCell::new(PyClass::new(
        "Point",
        "Point",
        None,
        IndexMap::new(),
    )));
    let key = pyrust_core::intern_attr_key("x");
    let entry = AttrCacheEntry::SetInstanceAttr {
        entry: Box::new(super::SetInstanceAttrCacheEntry {
            class_ptr: Rc::downgrade(&class),
            class_version: 3,
            epoch: 5,
            key: Rc::clone(&key),
            index_hint: std::cell::Cell::new(1),
            reserve_hint: std::cell::Cell::new(4),
            key_interned: true,
        }),
    };
    assert!(entry.poly_shape(false).is_none());
    let shape = entry.poly_shape(true).expect("SetInstanceAttr poly_shape");
    assert_eq!(shape.class_version, 3);
    assert_eq!(shape.epoch, 5);
    assert_eq!(Rc::strong_count(&class), 1);
    assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);
}

/// Issue #4107: native-module `CallMethod` inline cache entries are boxed so
/// `AttrCacheEntry` stays <= 32 B, retain the resolved callee weakly, classify
/// `PlainClass` / `Builtin` / `UserFunction` / `Generic` targets, reset to
/// `Empty` (never terminal `Uncacheable`) on mutation/deletion, and reject
/// `ModuleType` subclasses, `live_namespace` modules, PEP 562 `__getattr__`,
/// and dunders.
#[test]
fn module_attr_call_method_cache_lifecycle_and_size_budget() {
    use crate::bytecode::{Insn, ModuleCallTarget};
    use crate::interpreter::CallBuiltinCacheEntry;

    assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);

    // Weak callee identity: dropping the module attribute turns the entry into
    // a safe miss without creating a strong ownership cycle.
    let module = Rc::new(RefCell::new(PyModule::new(
        "native_mod".to_string(),
        crate::value::ModuleAttrs::default(),
    )));
    let func = make_cache_user_function();
    let liveness = Rc::downgrade(&func);
    let func_val = Value::user_function(Rc::clone(&func));
    let provider = module.borrow().mutation_state();
    let version = provider.cache_version().expect("fresh module is cacheable");
    let entry = AttrCacheEntry::module_attr(
        provider.clone(),
        version,
        &func_val,
        ModuleCallTarget::UserFunction,
    )
    .expect("user function is weak-cacheable");
    assert!(format!("{entry:?}").starts_with("ModuleAttr("));
    assert!(entry.mono_class().is_none());
    let AttrCacheEntry::ModuleAttr(payload) = &entry else {
        unreachable!()
    };
    assert!(payload.provider.same_provider(&provider));
    assert!(payload.provider.matches_cache_version(payload.version));
    assert!(payload.callee.upgrade_user_function().is_some());
    drop(func_val);
    drop(func);
    assert!(liveness.upgrade().is_none());
    assert!(payload.callee.upgrade_user_function().is_none());
    module
        .borrow_mut()
        .insert_attr("f".to_string(), Value::int(1));
    assert!(!payload.provider.matches_cache_version(payload.version));

    // Real interpreter sites: verify exact cache entry classification and
    // invalidation transitions across native modules vs ineligible receivers.
    let mut interp = crate::interpreter::Interpreter::default();
    interp
        .exec_source(
            r#"
import datetime
import io
import math
import types

def call_date(y, m, d):
    return datetime.date(y, m, d)

def call_bytesio():
    return io.BytesIO()

def call_sqrt(x):
    return math.sqrt(x)

def user_add(x, y):
    return x + y

math._user_add_4107 = user_add

def call_user_fn(x, y):
    return math._user_add_4107(x, y)

class Meta(type):
    def __call__(cls, x):
        return ("meta", x)

class MetaCls(metaclass=Meta):
    pass

math._meta_cls_4107 = MetaCls

def call_meta_cls(x):
    return math._meta_cls_4107(x)

def call_poly(mod):
    return mod._poly_4107()

math._poly_4107 = lambda: 1
io._poly_4107 = lambda: 2

class ModSub(types.ModuleType):
    pass

sub_mod = ModSub("sub")
sub_mod.f = lambda: 7

def call_mod_sub(m):
    return m.f()

live_mod = types.ModuleType("live")
live_mod.f = lambda: 9

def call_live_mod(m):
    return m.f()

math.__getattr__ = lambda name: (lambda: f"dyn:{name}")

def call_pep562():
    return math._pep562_dyn_4107()

for _ in range(3):
    assert call_date(2024, 5, 17).year == 2024
    assert call_bytesio().getvalue() == b""
    assert call_sqrt(4.0) == 2.0
    assert call_user_fn(2, 3) == 5
    assert call_meta_cls(9) == ("meta", 9)
    assert call_mod_sub(sub_mod) == 7
    assert call_live_mod(live_mod) == 9
    assert call_pep562() == "dyn:_pep562_dyn_4107"

assert call_poly(math) == 1
assert call_poly(io) == 2
"#,
            None,
            None,
        )
        .expect("module callmethod cache fixture must execute");

    let site_entry = |interp: &crate::interpreter::Interpreter, fn_name: &str| {
        let value = interp
            .lookup_name(fn_name)
            .unwrap()
            .unwrap_or_else(|| panic!("missing global {fn_name}"));
        let pyrust_core::ValueKind::UserFunction(function) = value.kind() else {
            panic!("{fn_name} must be a UserFunction");
        };
        let code = function
            .precompiled_code
            .as_deref()
            .and_then(|c| c.downcast_ref::<crate::bytecode::FnCode>())
            .expect("function must carry FnCode");
        let pc = code
            .insns
            .iter()
            .position(|insn| matches!(insn, Insn::CallMethod { .. }))
            .unwrap_or_else(|| panic!("{fn_name} must contain a CallMethod site"));
        code.attr_cache.borrow().get(pc).cloned()
    };

    assert!(matches!(
        site_entry(&interp, "call_date"),
        Some(AttrCacheEntry::ModuleAttr(ref e))
            if matches!(e.target, ModuleCallTarget::PlainClass(CallBuiltinCacheEntry::PlainClass(_)))
    ));
    assert!(matches!(
        site_entry(&interp, "call_bytesio"),
        Some(AttrCacheEntry::ModuleAttr(ref e))
            if matches!(e.target, ModuleCallTarget::PlainClass(CallBuiltinCacheEntry::PlainClass(_)))
    ));
    assert!(matches!(
        site_entry(&interp, "call_sqrt"),
        Some(AttrCacheEntry::ModuleAttr(ref e))
            if matches!(e.target, ModuleCallTarget::Builtin { is_builtin_fn: true, .. })
    ));
    assert!(matches!(
        site_entry(&interp, "call_user_fn"),
        Some(AttrCacheEntry::ModuleAttr(ref e))
            if matches!(e.target, ModuleCallTarget::UserFunction)
    ));
    assert!(matches!(
        site_entry(&interp, "call_meta_cls"),
        Some(AttrCacheEntry::ModuleAttr(ref e))
            if matches!(e.target, ModuleCallTarget::Generic)
    ));
    assert!(matches!(
        site_entry(&interp, "call_poly"),
        Some(AttrCacheEntry::Megamorphic { .. })
    ));
    assert!(
        !matches!(
            site_entry(&interp, "call_mod_sub"),
            Some(AttrCacheEntry::ModuleAttr(_))
        ),
        "ModuleType subclass must never enter the native-module lane"
    );
    assert!(
        !matches!(
            site_entry(&interp, "call_live_mod"),
            Some(AttrCacheEntry::ModuleAttr(_))
        ),
        "live_namespace ModuleType instance must stay out of Phase A lane"
    );
    assert!(
        matches!(
            site_entry(&interp, "call_pep562"),
            Some(AttrCacheEntry::Uncacheable)
        ),
        "PEP 562 __getattr__ must remain uncached"
    );

    // Deleting a cached attribute must reset to Empty (never terminal
    // Uncacheable) so restoring it refills the ModuleAttr cache cleanly.
    interp
        .exec_source(
            r#"
orig_date = datetime.date
del datetime.date
try:
    call_date(2024, 5, 17)
    raise AssertionError("expected AttributeError")
except AttributeError:
    pass
"#,
            None,
            None,
        )
        .expect("delete + call must raise AttributeError");
    assert!(
        matches!(
            site_entry(&interp, "call_date"),
            Some(AttrCacheEntry::Empty)
        ),
        "stale ModuleAttr hit after del must reset to Empty, not Uncacheable"
    );

    interp
        .exec_source(
            r#"
datetime.date = orig_date
assert call_date(2024, 5, 17).day == 17
assert call_date(2024, 5, 18).day == 18
"#,
            None,
            None,
        )
        .expect("restored datetime.date must refill");
    assert!(matches!(
        site_entry(&interp, "call_date"),
        Some(AttrCacheEntry::ModuleAttr(ref e))
            if matches!(e.target, ModuleCallTarget::PlainClass(CallBuiltinCacheEntry::PlainClass(_)))
    ));
}
