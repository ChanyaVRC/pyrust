use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_core::{
    Environment, FnColdMeta, InstanceAttrs, ParamBind, PyClass, PyInstance, PyModule, UserFunction,
    UserFunctionKind, UserFunctionParams, Value, next_fn_id,
};

use super::{
    AttrCacheEntry, BinOpCacheEntry, GlobalCacheEntry, KwCallCacheEntry, KwCallSimpleCache,
    SiteCache, SparsePcCache, is_attr_cache_site, is_call_builtin_cache_site,
};

fn make_cache_user_function() -> Rc<UserFunction> {
    Rc::new(UserFunction {
        id: next_fn_id(),
        kind: UserFunctionKind::Regular,
        cold_meta: Rc::new(FnColdMeta::empty("method", "C.method")),
        name_overrides: RefCell::new(None),
        module: RefCell::new(Value::unset()),
        doc: RefCell::new(Value::none()),
        attrs: RefCell::new(None),
        annotations: RefCell::new(pyrust_core::UserFunctionAnnotations::Empty),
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
        cold_meta: Rc::new(FnColdMeta::empty("x", "P.x")),
        name_overrides: RefCell::new(None),
        module: RefCell::new(Value::unset()),
        doc: RefCell::new(Value::none()),
        attrs: RefCell::new(None),
        annotations: RefCell::new(pyrust_core::UserFunctionAnnotations::Empty),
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
        gc: pyrust_core::GcLink::new(),
        precompiled_code: None,
        wrapped_func: None,
    }));
    let entry = AttrCacheEntry::PropertyGet(Box::new(super::PropertyGetCacheEntry {
        class_ptr: Rc::downgrade(&class),
        class_version: 2,
        epoch: 5,
        fget: pyrust_core::WeakValueCache::new(&fget).expect("function getter is cacheable"),
        inline_getter: super::InlinePropGetter::None,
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
            .position(|insn| {
                matches!(
                    insn,
                    crate::bytecode::Insn::LoadSuperMethod { .. }
                        | crate::bytecode::Insn::CallSuperMethod(_)
                )
            })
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
        .position(|insn| {
            matches!(
                insn,
                crate::bytecode::Insn::LoadSuperMethod { .. }
                    | crate::bytecode::Insn::CallSuperMethod(_)
            )
        })
        .expect("Child.f must contain a fused super call");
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
    assert_eq!(
        site.live_tramp_func_count(),
        1,
        "Child.f plain super method must populate SuperMethodCacheEntry::tramp_func"
    );

    let (_keepalive_d1, d1_code) = executed_method_code(&mut interp, "D1", "who");
    // SAFETY: `_keepalive_d1` keeps `D1.who`'s `FnCode` alive.
    let d1_code = unsafe { &*d1_code };
    let d1_pc = d1_code
        .insns
        .iter()
        .position(|insn| {
            matches!(
                insn,
                crate::bytecode::Insn::LoadSuperMethod { .. }
                    | crate::bytecode::Insn::CallSuperMethod(_)
            )
        })
        .expect("D1.who must contain a fused super call");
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
    assert_eq!(
        d1_site.live_tramp_func_count(),
        2,
        "factory super methods must populate SuperMethodCacheEntry::tramp_func"
    );
}

/// Issue #4246: fused `CallSuperMethod` caches `SuperMethodCacheEntry::tramp_func`,
/// serves warm hits directly without `LoadSuperMethod`, invalidates cleanly on
/// base-class method replacement and `__bases__` mutation, and keeps
/// `size_of::<SuperMethodSite>() <= 16`.
#[test]
fn super_method_tramp_func_hit_and_invalidation_4246() {
    use crate::bytecode::SuperMethodSite;

    assert!(
        std::mem::size_of::<SuperMethodSite>() <= 16,
        "SuperMethodSite must stay <= 16 bytes (got {} B)",
        std::mem::size_of::<SuperMethodSite>()
    );

    let mut interp = crate::interpreter::Interpreter::default();
    interp
        .exec_source(
            r#"
class GrandBase:
    def f(self, x):
        return x + 200

class Base1(GrandBase):
    def f(self, x):
        return x + 10

class Derived(Base1):
    def f(self, x):
        return super().f(x) + 1

d = Derived()
for _ in range(5):
    assert d.f(3) == 14
"#,
            None,
            None,
        )
        .expect("initial super tramp_func warmup must pass");

    let (_keepalive, code) = executed_method_code(&mut interp, "Derived", "f");
    // SAFETY: `_keepalive` keeps `Derived.f`'s `FnCode` alive.
    let code = unsafe { &*code };
    assert!(
        !code
            .insns
            .iter()
            .any(|insn| matches!(insn, crate::bytecode::Insn::LoadSuperMethod { .. })),
        "Derived.f must fuse LoadGlobal+LoadSuperMethod+Move+CallSuperMethod into 1 insn"
    );
    let pc = code
        .insns
        .iter()
        .position(|insn| matches!(insn, crate::bytecode::Insn::CallSuperMethod(_)))
        .expect("Derived.f must contain fused CallSuperMethod");
    let crate::bytecode::Insn::CallSuperMethod(desc_idx) = code.insns[pc] else {
        unreachable!()
    };
    let desc = code.descs[desc_idx as usize].as_call_super_method();
    assert!(desc.fused_super_name_idx.is_some());
    let site_before = code
        .super_method_cache
        .borrow()
        .get(pc)
        .cloned()
        .expect("Derived.f super site must be populated");
    assert_eq!(site_before.cached_pairs(), Some((1, 0)));
    assert_eq!(site_before.live_tramp_func_count(), 1);

    // Mutate Base1.f and then delete Base1.f (falling through to GrandBase.f):
    // class_epoch invalidates and refreshes tramp_func in place without adding extra ways.
    interp
        .exec_source(
            r#"
Base1.f = lambda self, x: x + 100
for _ in range(4):
    assert d.f(3) == 104

del Base1.f
for _ in range(4):
    assert d.f(3) == 204
"#,
            None,
            None,
        )
        .expect("super tramp_func invalidation script must pass");

    let site_after = code
        .super_method_cache
        .borrow()
        .get(pc)
        .cloned()
        .expect("Derived.f super site must stay populated after invalidation");
    assert_eq!(site_after.cached_pairs(), Some((1, 0)));
    assert_eq!(site_after.live_tramp_func_count(), 1);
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

/// Issue #4119 (v13 Z2, Phase 1): prove `ModuleMutationState` bumps or disables
/// (`cache_version() == None` / `u64::MAX`) on EVERY write path to a filesystem
/// module's namespace, including dead-environment `filesystem_module_globals`
/// (`__dict__` exposure after loader env drop) and `sys.modules["__main__"]`
/// (`attach_main_namespace`) live mutation coherence.
#[test]
fn filesystem_module_write_paths_bump_or_disable_mutation_state_4119() {
    use crate::bytecode::{Insn, ModuleCallTarget};

    // 1. Direct pyrust-core write paths: `prepare_namespace_module_write`
    // (`namespace_module_write_target`), `bump_filesystem_module_mutation`,
    // `binding_slots::overwrite_namespace_store_slot`, `expose_namespace_globals`,
    // and `attach_main_namespace`.
    {
        let root = Environment::new(None);
        let mut module = PyModule::new("fs_unit".to_string(), crate::value::ModuleAttrs::default());
        module.attach_filesystem_namespace(&root);
        let state = module.mutation_state();
        let v0 = state.cache_version().expect("fresh fs module is cacheable");

        assert!(root.borrow().prepare_namespace_module_write(0b11).is_some());
        let v1 = state.cache_version().expect("still cacheable after sync");
        assert!(v1 > v0, "namespace_module_write_target must bump version");

        root.borrow().bump_filesystem_module_mutation();
        let v2 = state.cache_version().expect("still cacheable after bump");
        assert!(v2 > v1, "bump_filesystem_module_mutation must bump version");

        root.borrow_mut()
            .namespace_values_mut()
            .insert("x", Value::int(1));
        let slot = root
            .borrow()
            .namespace_store_slot("x")
            .expect("fs module root binding has store slot");
        let mask = pyrust_core::namespace_name_interest_mask("x");
        let outcome = root
            .borrow_mut()
            .overwrite_namespace_store_slot(&slot, "x", mask, &Value::int(2))
            .expect("store slot overwrite must succeed");
        assert!(outcome.globals.is_some());
        let v3 = state
            .cache_version()
            .expect("still cacheable after store slot");
        assert!(
            v3 > v2,
            "binding_slots overwrite_namespace_store_slot must bump version"
        );

        let _exposed = root.borrow().expose_namespace_globals();
        assert!(
            state.cache_version().is_none(),
            "expose_namespace_globals must disable ModuleMutationState cache"
        );
    }

    // `attach_main_namespace` disables module attribute caching immediately so
    // `__main__` keeps fast-local register speed without serving stale cache hits.
    {
        let main_root = Environment::new(None);
        let mut main_mod =
            PyModule::new("__main__".to_string(), crate::value::ModuleAttrs::default());
        main_mod.attach_main_namespace(&main_root);
        assert!(
            main_mod.mutation_state_ref().cache_version().is_none(),
            "attach_main_namespace must disable ModuleMutationState cache"
        );
    }

    // 2. End-to-end real filesystem modules: assert exact `ModuleMutationState`
    // bumps/disables for every Python-level write path, including dead-env
    // `filesystem_module_globals` and `sys.modules["__main__"]`.
    let temp_dir = std::env::temp_dir().join(format!(
        "pyrust_z2_4119_audit_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&temp_dir).expect("create temp module dir");
    std::fs::write(
        temp_dir.join("fs_live_4119.py"),
        r#"
x = 10
if (walrus_val := 20):
    y = walrus_val + 1

def set_global_x(v):
    global x
    x = v

def del_global_x():
    global x
    del x

def expose_via_globals():
    return globals()
"#,
    )
    .expect("write fs_live_4119.py");
    std::fs::write(
        temp_dir.join("fs_data_only_4119.py"),
        "val = 42\nother = 7\n",
    )
    .expect("write fs_data_only_4119.py");
    std::fs::write(
        temp_dir.join("fs_vars_4119.py"),
        "a = 1\ndef f():\n    return a\n",
    )
    .expect("write fs_vars_4119.py");
    std::fs::write(
        temp_dir.join("fs_exec_4119.py"),
        "k = 1\ndef f():\n    return k\n",
    )
    .expect("write fs_exec_4119.py");
    std::fs::write(
        temp_dir.join("fs_reload_4119.py"),
        "ver = 1\ndef f():\n    return ver\n",
    )
    .expect("write fs_reload_4119.py");

    let dir_lit = temp_dir.to_string_lossy().replace('\\', "\\\\");
    let mut interp = crate::interpreter::Interpreter::default();
    let tokens = crate::lexer::Lexer::new(&format!(
        r#"
import sys
sys.path.insert(0, "{dir_lit}")
import fs_live_4119 as m_live
import fs_data_only_4119 as m_data
import fs_vars_4119 as m_vars
import fs_exec_4119 as m_exec
import fs_reload_4119 as m_reload

def read_data_val(m):
    return m.val

assert read_data_val(m_data) == 42
assert read_data_val(m_data) == 42

# Live `__main__` mutation coherence through `sys.modules["__main__"]`.
main_mod = sys.modules["__main__"]
main_x = 100
def read_main_x():
    return main_mod.main_x
def set_main_x_global(v):
    global main_x
    main_x = v

main_obs = [read_main_x(), read_main_x()]
main_x = 200
main_obs.append(read_main_x())
set_main_x_global(300)
main_obs.append(read_main_x())
globals()["main_x"] = 400
main_obs.append(read_main_x())
"#
    ))
    .unwrap()
    .into_tokens();
    let program = crate::parser::Parser::new(tokens).parse_program().unwrap();
    interp
        .exec_program(&program, false)
        .expect("setup script must succeed");

    let module_state = |interp: &crate::interpreter::Interpreter, name: &str| {
        let val = interp.lookup_name(name).unwrap().unwrap();
        let pyrust_core::ValueKind::PyModule(m) = val.kind() else {
            panic!("{name} must be a PyModule");
        };
        m.borrow().mutation_state()
    };

    // Verify `sys.modules["__main__"]` observed all live mutations and never
    // cached `ModuleAttr`.
    assert_eq!(
        interp.lookup_name("main_obs").unwrap().unwrap(),
        Value::list(vec![
            Value::int(100),
            Value::int(100),
            Value::int(200),
            Value::int(300),
            Value::int(400),
        ])
    );
    assert!(
        module_state(&interp, "main_mod").cache_version().is_none(),
        "__main__ module must have cache disabled"
    );

    // Helper to inspect first `GetAttr` cache entry of a function.
    let getattr_entry = |interp: &crate::interpreter::Interpreter, fn_name: &str| {
        let value = interp.lookup_name(fn_name).unwrap().unwrap();
        let pyrust_core::ValueKind::UserFunction(function) = value.kind() else {
            panic!("{fn_name} must be a UserFunction");
        };
        let code = function
            .precompiled_code
            .as_deref()
            .and_then(|c| c.downcast_ref::<crate::bytecode::FnCode>())
            .expect("FnCode");
        let pc = code
            .insns
            .iter()
            .position(|insn| matches!(insn, Insn::GetAttr(..)))
            .unwrap();
        code.attr_cache.borrow().get(pc).cloned()
    };
    assert!(
        !matches!(
            getattr_entry(&interp, "read_main_x"),
            Some(AttrCacheEntry::ModuleAttr(_))
        ),
        "read_main_x must never cache ModuleAttr on __main__"
    );

    // Dead-environment `filesystem_module_globals` test: `m_data` has no
    // functions, so its loader environment is already dropped.
    {
        let data_val = interp.lookup_name("m_data").unwrap().unwrap();
        let pyrust_core::ValueKind::PyModule(m_data) = data_val.kind() else {
            panic!("m_data must be a PyModule");
        };
        assert!(
            m_data
                .borrow()
                .filesystem_namespace()
                .expect("filesystem_namespace")
                .environment()
                .is_none(),
            "data-only module loader environment must be dropped"
        );
        let data_state = m_data.borrow().mutation_state();
        assert!(
            data_state.cache_version().is_some(),
            "unexposed data-only filesystem module must be cacheable"
        );
        assert!(matches!(
            getattr_entry(&interp, "read_data_val"),
            Some(AttrCacheEntry::ModuleAttr(ref e))
                if matches!(e.target, ModuleCallTarget::ReadOnly)
        ));

        // Reading `m_data.__dict__` must saturate `ModuleMutationState` so
        // direct dict writes invalidate the warmed `GetAttr` site.
        interp
            .exec_source(
                r#"
d = m_data.__dict__
d["val"] = 999
assert read_data_val(m_data) == 999
assert read_data_val(m_data) == 999
"#,
                None,
                None,
            )
            .expect("dead-env __dict__ write must be observed");
        assert!(
            data_state.cache_version().is_none(),
            "dead-env filesystem_module_globals must disable ModuleMutationState cache"
        );
        assert!(
            !matches!(
                getattr_entry(&interp, "read_data_val"),
                Some(AttrCacheEntry::ModuleAttr(_))
            ),
            "read_data_val must not hold ModuleAttr after dead-env __dict__ exposure"
        );
    }

    // Live filesystem module write paths: verify version bump / disable on every one.
    let live_state = module_state(&interp, "m_live");
    let v = live_state.cache_version().expect("m_live cacheable");
    assert!(v > 0, "module-level assignments & walrus bumped version");

    // `global x; x = ...` (first uncached StoreGlobal AND subsequent cached StoreGlobal).
    interp
        .exec_source("m_live.set_global_x(11)", None, None)
        .unwrap();
    let v_after_store1 = live_state.cache_version().unwrap();
    assert!(v_after_store1 > v, "uncached StoreGlobal must bump version");

    interp
        .exec_source("m_live.set_global_x(12)", None, None)
        .unwrap();
    let v_after_store2 = live_state.cache_version().unwrap();
    assert!(
        v_after_store2 > v_after_store1,
        "cached StoreGlobal fast path must bump version"
    );

    // `global x; del x`.
    interp
        .exec_source("m_live.del_global_x()", None, None)
        .unwrap();
    let v_after_del_global = live_state.cache_version().unwrap();
    assert!(
        v_after_del_global > v_after_store2,
        "global del x must bump version"
    );

    // `setattr(mod, k, v)` / `mod.x = ...`.
    interp
        .exec_source("setattr(m_live, 'x', 13)", None, None)
        .unwrap();
    let v_after_setattr = live_state.cache_version().unwrap();
    assert!(
        v_after_setattr > v_after_del_global,
        "setattr must bump version"
    );

    interp.exec_source("m_live.x = 14", None, None).unwrap();
    let v_after_assign = live_state.cache_version().unwrap();
    assert!(
        v_after_assign > v_after_setattr,
        "mod.x = ... must bump version"
    );

    // `delattr(mod, k)` / `del mod.x`.
    interp
        .exec_source("delattr(m_live, 'x')", None, None)
        .unwrap();
    let v_after_delattr = live_state.cache_version().unwrap();
    assert!(
        v_after_delattr > v_after_assign,
        "delattr must bump version"
    );

    interp
        .exec_source("m_live.x = 15\ndel m_live.x", None, None)
        .unwrap();
    let v_after_del = live_state.cache_version().unwrap();
    assert!(v_after_del > v_after_delattr, "del mod.x must bump version");

    // `globals()` exposure inside the module disables cache.
    interp
        .exec_source("g = m_live.expose_via_globals()\ng['x'] = 16", None, None)
        .unwrap();
    assert!(
        live_state.cache_version().is_none(),
        "globals() exposure must disable cache"
    );

    // `vars(mod).update(...)` disables cache.
    let vars_state = module_state(&interp, "m_vars");
    assert!(vars_state.cache_version().is_some());
    interp
        .exec_source(
            "vars(m_vars).update({'a': 99})\nassert m_vars.a == 99",
            None,
            None,
        )
        .unwrap();
    assert!(
        vars_state.cache_version().is_none(),
        "vars(mod) must disable cache"
    );

    // `exec(code, mod.__dict__)` disables cache.
    let exec_state = module_state(&interp, "m_exec");
    assert!(exec_state.cache_version().is_some());
    interp
        .exec_source(
            "exec('k = 77', m_exec.__dict__)\nassert m_exec.k == 77",
            None,
            None,
        )
        .unwrap();
    assert!(
        exec_state.cache_version().is_none(),
        "exec(..., mod.__dict__) must disable cache"
    );

    // `importlib.reload(mod)` disables cache and exposes reloaded bindings.
    let reload_state = module_state(&interp, "m_reload");
    assert!(reload_state.cache_version().is_some());
    std::fs::write(
        temp_dir.join("fs_reload_4119.py"),
        "ver = 2\ndef f():\n    return ver\n",
    )
    .expect("rewrite fs_reload_4119.py");
    interp
        .exec_source(
            "import importlib\nimportlib.invalidate_caches()\nimportlib.reload(m_reload)\nassert m_reload.ver == 2",
            None,
            None,
        )
        .unwrap();
    assert!(
        reload_state.cache_version().is_none(),
        "importlib.reload(mod) must disable cache"
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}

/// Issue #4119 (v13 Z2, Phases 2 & 3): verify `GetAttr` `ModuleAttr(ReadOnly)`
/// cache hits/invalidations/transitions on both native and filesystem modules,
/// and filesystem-module admission into `CallMethod` (`PlainClass`,
/// `UserFunction`, `Builtin`).
#[test]
fn module_attr_getattr_and_filesystem_call_method_cache_4119() {
    use crate::bytecode::{Insn, ModuleCallTarget};
    use crate::interpreter::CallBuiltinCacheEntry;

    assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);

    let temp_dir = std::env::temp_dir().join(format!(
        "pyrust_z2_4119_cache_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(temp_dir.join("pkg4119")).expect("create pkg4119");
    std::fs::write(temp_dir.join("pkg4119/__init__.py"), "TOP = 1\n").unwrap();
    std::fs::write(
        temp_dir.join("pkg4119/sub.py"),
        r#"
CONST = 42
def helper(x):
    return x + 1
class Foo:
    def __init__(self, x):
        self.x = x
builtin_len = len
"#,
    )
    .unwrap();
    std::fs::write(
        temp_dir.join("peer4119.py"),
        "CONST = 99\ndef helper(x):\n    return x * 2\n",
    )
    .unwrap();
    std::fs::write(
        temp_dir.join("pep562_4119.py"),
        "def __getattr__(name):\n    return 123\n",
    )
    .unwrap();

    let dir_lit = temp_dir.to_string_lossy().replace('\\', "\\\\");
    let mut interp = crate::interpreter::Interpreter::default();
    interp
        .exec_source(
            &format!(
                r#"
import datetime
import math
import sys
import types

sys.path.insert(0, "{dir_lit}")
import pkg4119
import pkg4119.sub as sub
import peer4119 as peer
import pep562_4119 as dyn_mod

def read_native_date():
    return datetime.date

def read_fs_const():
    return sub.CONST

def read_nested():
    return pkg4119.sub.CONST

def call_fs_helper(i):
    return sub.helper(i)

def call_fs_foo(i):
    return sub.Foo(i)

def call_fs_builtin(xs):
    return sub.builtin_len(xs)

def read_poly(m):
    return m.CONST

def read_dunder():
    return sub.__name__

def read_pep562():
    return dyn_mod.anything

class ModSub(types.ModuleType):
    pass

sub_inst = ModSub("sub_inst")
sub_inst.CONST = 5
live_mod = types.ModuleType("live_4119")
live_mod.CONST = 6

def read_sub_inst(m):
    return m.CONST

def read_live_mod(m):
    return m.CONST

for i in range(4):
    assert read_native_date() is datetime.date
    assert read_fs_const() == 42
    assert read_nested() == 42
    assert call_fs_helper(i) == i + 1
    assert call_fs_foo(i).x == i
    assert call_fs_builtin([1, 2, 3]) == 3
    assert read_dunder() == "pkg4119.sub"
    assert read_pep562() == 123
    assert read_sub_inst(sub_inst) == 5
    assert read_live_mod(live_mod) == 6

assert read_poly(sub) == 42
assert read_poly(peer) == 99
"#
            ),
            None,
            None,
        )
        .expect("z2 cache fixture must execute");

    let first_site_entry =
        |interp: &crate::interpreter::Interpreter, fn_name: &str, call_method: bool| {
            let value = interp.lookup_name(fn_name).unwrap().unwrap();
            let pyrust_core::ValueKind::UserFunction(function) = value.kind() else {
                panic!("{fn_name} must be a UserFunction");
            };
            let code = function
                .precompiled_code
                .as_deref()
                .and_then(|c| c.downcast_ref::<crate::bytecode::FnCode>())
                .expect("FnCode");
            let pc = code
                .insns
                .iter()
                .position(|insn| {
                    if call_method {
                        matches!(insn, Insn::CallMethod { .. })
                    } else {
                        matches!(insn, Insn::GetAttr(..))
                    }
                })
                .unwrap_or_else(|| panic!("{fn_name} missing expected instruction"));
            code.attr_cache.borrow().get(pc).cloned()
        };

    // Native & filesystem `GetAttr` sites cache `ModuleAttr(ReadOnly)`.
    assert!(matches!(
        first_site_entry(&interp, "read_native_date", false),
        Some(AttrCacheEntry::ModuleAttr(ref e)) if matches!(e.target, ModuleCallTarget::ReadOnly)
    ));
    assert!(matches!(
        first_site_entry(&interp, "read_fs_const", false),
        Some(AttrCacheEntry::ModuleAttr(ref e)) if matches!(e.target, ModuleCallTarget::ReadOnly)
    ));
    assert!(matches!(
        first_site_entry(&interp, "read_nested", false),
        Some(AttrCacheEntry::ModuleAttr(ref e)) if matches!(e.target, ModuleCallTarget::ReadOnly)
    ));

    // Filesystem `CallMethod` sites cache `UserFunction`, `PlainClass`, `Builtin`.
    assert!(matches!(
        first_site_entry(&interp, "call_fs_helper", true),
        Some(AttrCacheEntry::ModuleAttr(ref e)) if matches!(e.target, ModuleCallTarget::UserFunction)
    ));
    assert!(matches!(
        first_site_entry(&interp, "call_fs_foo", true),
        Some(AttrCacheEntry::ModuleAttr(ref e))
            if matches!(e.target, ModuleCallTarget::PlainClass(CallBuiltinCacheEntry::PlainClass(_)))
    ));
    assert!(matches!(
        first_site_entry(&interp, "call_fs_builtin", true),
        Some(AttrCacheEntry::ModuleAttr(ref e))
            if matches!(e.target, ModuleCallTarget::Builtin { is_builtin_fn: true, .. })
    ));

    // Polymorphic loop transitions to `Megamorphic` (never terminal `Uncacheable`).
    assert!(matches!(
        first_site_entry(&interp, "read_poly", false),
        Some(AttrCacheEntry::Megamorphic { .. })
    ));

    // Exclusions never enter `ModuleAttr`.
    for excluded in [
        "read_dunder",
        "read_pep562",
        "read_sub_inst",
        "read_live_mod",
    ] {
        assert!(
            !matches!(
                first_site_entry(&interp, excluded, false),
                Some(AttrCacheEntry::ModuleAttr(_))
            ),
            "{excluded} must never cache ModuleAttr"
        );
    }

    // `del sub.CONST` + read must raise `AttributeError` and reset slot to
    // `Empty` (never terminal `Uncacheable`); restoring `sub.CONST` refills it.
    interp
        .exec_source(
            r#"
del sub.CONST
try:
    read_fs_const()
    raise AssertionError("expected AttributeError")
except AttributeError:
    pass
"#,
            None,
            None,
        )
        .unwrap();
    assert!(
        matches!(
            first_site_entry(&interp, "read_fs_const", false),
            Some(AttrCacheEntry::Empty)
        ),
        "stale GetAttr ModuleAttr hit after del must reset to Empty"
    );
    interp
        .exec_source(
            r#"
sub.CONST = 777
assert read_fs_const() == 777
assert read_fs_const() == 777
"#,
            None,
            None,
        )
        .unwrap();
    assert!(matches!(
        first_site_entry(&interp, "read_fs_const", false),
        Some(AttrCacheEntry::ModuleAttr(ref e)) if matches!(e.target, ModuleCallTarget::ReadOnly)
    ));

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn inline_property_getter_and_class_obj_tramp_func_cache_4228() {
    use super::InlinePropGetter;
    use crate::bytecode::Insn;
    use crate::interpreter::Interpreter;

    let mut interp = Interpreter::default();
    interp
        .exec_source(
            r#"
class Boxed:
    def __init__(self, v):
        self._x = v
    @property
    def x(self):
        return self._x
    @property
    def nothing(self):
        return None
    @property
    def implicit_none(self):
        pass
    @property
    def computed(self):
        return self._x + 1

class Slotted:
    __slots__ = ("_x",)
    def __init__(self, v):
        self._x = v
    @property
    def x(self):
        return self._x

class Base:
    def f(self, v):
        return self._x + v

def read_boxed_x(o):
    return o.x
def read_boxed_none(o):
    return o.nothing
def read_boxed_pass(o):
    return o.implicit_none
def read_boxed_computed(o):
    return o.computed
def read_slotted_x(o):
    return o.x
def call_base_f(o, v):
    return Base.f(o, v)

b = Boxed(10)
s = Slotted(20)
for _ in range(3):
    assert read_boxed_x(b) == 10
    assert read_boxed_none(b) is None
    assert read_boxed_pass(b) is None
    assert read_boxed_computed(b) == 11
    assert read_slotted_x(s) == 20
    assert call_base_f(b, 5) == 15
"#,
            None,
            None,
        )
        .unwrap();

    let mut first_attr_entry = |fn_name: &str| -> Option<AttrCacheEntry> {
        let f = interp.eval_source(fn_name, None, None).unwrap();
        let pyrust_core::ValueKind::UserFunction(uf) = f.kind() else {
            panic!("{fn_name} should be a UserFunction");
        };
        let code = uf
            .precompiled_code
            .as_deref()
            .and_then(|c| c.downcast_ref::<crate::bytecode::FnCode>())
            .expect("precompiled FnCode");
        let pc = code
            .insns
            .iter()
            .position(|i| matches!(i, Insn::GetAttr(..) | Insn::CallMethod { .. }))
            .expect("expected GetAttr or CallMethod site");
        code.attr_cache.borrow().get(pc).cloned()
    };

    assert!(matches!(
        first_attr_entry("read_boxed_x"),
        Some(AttrCacheEntry::PropertyGet(ref e))
            if matches!(e.inline_getter, InlinePropGetter::SelfAttr { .. })
    ));
    assert!(matches!(
        first_attr_entry("read_slotted_x"),
        Some(AttrCacheEntry::PropertyGet(ref e))
            if matches!(e.inline_getter, InlinePropGetter::SelfAttr { .. })
    ));
    assert!(matches!(
        first_attr_entry("read_boxed_none"),
        Some(AttrCacheEntry::PropertyGet(ref e))
            if matches!(e.inline_getter, InlinePropGetter::ReturnNone)
    ));
    assert!(matches!(
        first_attr_entry("read_boxed_pass"),
        Some(AttrCacheEntry::PropertyGet(ref e))
            if matches!(e.inline_getter, InlinePropGetter::ReturnNone)
    ));
    assert!(matches!(
        first_attr_entry("read_boxed_computed"),
        Some(AttrCacheEntry::PropertyGet(ref e))
            if matches!(e.inline_getter, InlinePropGetter::None)
    ));
    assert!(matches!(
        first_attr_entry("call_base_f"),
        Some(AttrCacheEntry::ClassObjAttr(ref e))
            if e.tramp_func.as_ref().and_then(|w| w.upgrade()).is_some()
    ));
    assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);
}
