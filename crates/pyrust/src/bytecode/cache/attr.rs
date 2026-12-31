//! Attribute read/write and method-binding cache protocol.

use crate::value::Value;

/// Per-call-site inline cache entry for `Insn::GetAttr` and `Insn::CallMethod`.
///
/// The cache is indexed by the instruction's position (`pc`) in `FnCode::insns`.
/// Instance entries check that the object is still a `PyInstance` of the same
/// class; native-classmethod entries instead check the `PyClass` target itself.
/// Both shapes validate the weak class identity, `PyClass::mutation_version`, and the global
/// `pyrust_core::class_epoch()`.  The epoch catches mutations to ancestors in
/// the MRO (e.g. `Base.method = new_fn` when a cached target inherits through
/// `Child(Base)`).
///
/// When all guards hold the cached unbound value is rebound to the current
/// instance instead of repeating the `lookup_class_attr` chain walk.
///
/// The value stored is the **unbound** class-attribute value (i.e. what
/// `lookup_class_attr` returns). `GetAttr` rebinds it on each hit; `CallMethod`
/// passes it to `invoke_class_method` which prepends the receiver. Storing the
/// unbound value is critical for correctness: a `BoundMethod` captures a
/// specific receiver and would be stale when the same call site is executed
/// for a different object. The value itself is weak/cache-safe: a method can
/// point back to the `FnCode` containing this cache, so retaining an ordinary
/// `Value` here would form `function -> code -> cache -> function`.
///
/// A site whose cached class is still alive but sees a different class first
/// tries a bounded 2-entry polymorphic shape (`PolyAttr` / `PolySetAttr`, for
/// instance-dict and `__slots__` reads/writes only); any other class mismatch,
/// or a third live class, deopts to `Megamorphic` (#3674).  A cached class that
/// has died (`Weak::strong_count() == 0`) can never be seen again, so its entry
/// is refilled for the new class instead.  `Megamorphic` is not permanent: it
/// takes the slow path for [`ATTR_CACHE_RESPECIALIZE_COOLDOWN`] misses and then
/// re-specializes from scratch once a short window of misses shows at most two
/// classes, like CPython 3.12's adaptive cooldown, so a
/// site that only changed phase (a class re-created by every call of a
/// factory function) recovers its fast path.
///
/// Each entry retains a `Weak<RefCell<PyClass>>`, rather than only the address
/// returned by `Rc::as_ptr`.  A call-site `FnCode` can outlive the class it
/// previously observed.  Keeping the weak allocation identity alive prevents
/// an allocator-reused address from making a different, newly-created class
/// look like the cached class (the ABA problem), without creating a
/// `FnCode -> class -> function -> FnCode` strong-reference cycle.
/// Boxed payload for [`AttrCacheEntry::ClassAttr`] so the enum stays at 32 bytes.
#[derive(Clone)]
pub struct ClassAttrCacheEntry {
    /// Weak allocation identity of the class observed at cache fill.
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    /// Value of `PyClass::mutation_version` when the cache was filled.
    pub class_version: u64,
    /// Value of `pyrust_core::class_epoch()` when the cache was filled.
    pub epoch: u64,
    /// The unbound class-attr value from `lookup_class_attr`.
    pub value: pyrust_core::WeakValueCache,
}

/// Boxed payload for [`AttrCacheEntry::NativeClassMethod`].
#[derive(Clone)]
pub struct NativeClassMethodCacheEntry {
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub class_version: u64,
    pub epoch: u64,
    pub plan: pyrust_builtins::classmethod::NativeClassMethodCachePlan,
}

/// Boxed payload for [`AttrCacheEntry::InstanceAttr`] (#4377).
///
/// Keeps the site's pre-interned attribute key and verified slot hint off the
/// inline [`AttrCacheEntry`] enum so the enum stays within its 32-byte budget.
#[derive(Clone)]
pub struct InstanceAttrCacheEntry {
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub class_version: u64,
    pub epoch: u64,
    /// Pre-interned attribute key (`pyrust_core::intern_attr_key`) for this site.
    pub key: std::rc::Rc<str>,
    /// Entry index where this site last found `key` in `InstanceAttrs` (#3565);
    /// a verified guess, never trusted.
    pub index_hint: std::cell::Cell<u16>,
    /// True when `key` is guaranteed to be the canonical thread-interned
    /// allocation from `pyrust_core::intern_attr_key`, allowing pointer-only
    /// comparisons against `InstanceAttrs::entries` keys.
    pub key_interned: bool,
}

/// Boxed payload for [`AttrCacheEntry::SetInstanceAttr`] (#3924).
///
/// Keeps the site's pre-interned attribute key, verified slot hint, and
/// observed initial attribute reservation count off the inline
/// [`AttrCacheEntry`] enum so the enum stays within its 32-byte budget.
#[derive(Clone)]
pub struct SetInstanceAttrCacheEntry {
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub class_version: u64,
    pub epoch: u64,
    /// Pre-interned attribute key (`pyrust_core::intern_attr_key`) for this site.
    pub key: std::rc::Rc<str>,
    /// Entry index where this site last found or appended `key` in
    /// `InstanceAttrs` (#3565); a verified guess, never trusted.
    pub index_hint: std::cell::Cell<u16>,
    /// Observed inline `InstanceAttrs` capacity reserved on a first push into
    /// an empty instance (`max(4, observed_attr_count)`).
    pub reserve_hint: std::cell::Cell<u16>,
    /// True when `key` is guaranteed to be the canonical thread-interned
    /// allocation from `pyrust_core::intern_attr_key`, allowing pointer-only
    /// comparisons against `InstanceAttrs::entries` keys.
    pub key_interned: bool,
}

/// Boxed payload for [`AttrCacheEntry::SlotAttr`] and
/// [`AttrCacheEntry::SetSlotAttr`].
#[derive(Clone)]
pub struct SlotAttrCacheEntry {
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub class_version: u64,
    pub epoch: u64,
    pub storage: SlotAttrStorage,
}

/// The physical slot storage a [`SlotAttrCacheEntry`] reads or writes.
#[derive(Clone)]
pub enum SlotAttrStorage {
    /// `__slots__` member cell, selected by its `member_descriptor`'s
    /// immutable identity (#2207, #3378).
    Member(pyrust_core::MemberSlotId),
    /// Built-in exception native field such as `BaseException.args`,
    /// `__traceback__` or `OSError.errno` (#3915).  Read entries only:
    /// `SetSlotAttr` never carries it.
    Native(NativeSlotRead),
}

/// What a cached native exception slot read returns while the instance has
/// no value stored for the slot (`ExceptionSlotPolicy::lookup_default`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeSlotUnset {
    /// No constant default (`args`, `characters_written`): take the slow path.
    Miss,
    /// The getter reports `None`.
    None,
    /// The getter reports `False` (`__suppress_context__`).
    False,
}

/// A cached read of one built-in exception native slot (#3915).
///
/// Exception fields live in the instance's name-keyed native slot storage,
/// physically separate from `__dict__`, and act as data descriptors.  A hit
/// reads the slot at `index_hint` when its key is the same interned
/// allocation as `key`, otherwise scans the slots by name and refreshes the
/// hint, exactly the value `get_attr_instance_raw` returns.
#[derive(Clone)]
pub struct NativeSlotRead {
    /// Interned attribute key (`pyrust_core::intern_attr_key`).
    pub key: std::rc::Rc<str>,
    /// Slot position where this site last found `key`; a verified guess,
    /// never trusted.
    pub index_hint: std::cell::Cell<u16>,
    /// Result when the slot is unset.
    pub unset: NativeSlotUnset,
    /// The slot can hold a deferred traceback placeholder (`__traceback__`),
    /// which only the slow path may materialise; such a value misses.
    pub may_defer_traceback: bool,
}

impl NativeSlotRead {
    /// `true` when `other` reads the same slot with the same unset result.
    pub(crate) fn same_slot(&self, other: &Self) -> bool {
        std::rc::Rc::ptr_eq(&self.key, &other.key)
            && self.unset == other.unset
            && self.may_defer_traceback == other.may_defer_traceback
    }
}

/// Compact, cycle-free inline fast-path shape for a plain Python `@property`
/// getter (#4228).
///
/// Stores only scalar indices/discriminants (never strong `Value` or
/// `Rc<FnCode>`) so [`PropertyGetCacheEntry`] preserves zero reference cycles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlinePropGetter {
    /// General getter: dispatch via the call trampoline / slow path.
    None,
    /// `[Insn::GetAttr(dst, 0, inner_name_idx), Insn::Return(dst)]` on a plain
    /// 1-arg function whose parameter `0` binds to register `0`.
    SelfAttr { inner_name_idx: u16 },
    /// `[Insn::ReturnNone]` on a plain 1-arg function.
    ReturnNone,
}

/// Boxed payload for [`AttrCacheEntry::PropertyGet`].
///
/// `fget` is a [`pyrust_core::WeakValueCache`] rather than an owning `Rc`: the
/// getter function can reference the very `FnCode` that owns this cache
/// (`function -> code -> cache -> function`), so a strong handle would form a
/// reference cycle.  The property object on the class keeps `fget` alive; a
/// failed upgrade is an ordinary cache miss.
#[derive(Clone)]
pub struct PropertyGetCacheEntry {
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub class_version: u64,
    pub epoch: u64,
    pub fget: pyrust_core::WeakValueCache,
    pub inline_getter: InlinePropGetter,
}

/// Boxed payload for [`AttrCacheEntry::NativePropertyGet`] (#4015).
///
/// Holds the registry dispatch entry that generic lookup ends in for a native
/// `#[getter]` property (`io.StringIO.closed`, `datetime.date.year`, …):
/// `call_builtin_function_value` runs the property's `fget` method descriptor
/// (`Cls.prop.__get__`, or a plain method such as `io.StringIO.closed`) on a
/// `PyInstance` receiver as exactly `dispatch([receiver])`.
///
/// Both object identities are weak.  `property` is the property object's
/// state cell and `fget` the `PropertyState::fget` slot allocation observed at
/// fill.  The class guards keep the property object itself in place, but
/// `property.__init__` replaces its accessors in place without a class
/// mutation, so a hit also requires the property to still hold that `fget`
/// slot.  A weak slot handle keeps the address reserved (no ABA) without
/// keeping the getter alive or adding a strong reference that the cycle
/// collector would see.
#[derive(Clone)]
pub struct NativePropertyGetCacheEntry {
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub class_version: u64,
    pub epoch: u64,
    pub dispatch: crate::builtin_registry::BuiltinDispatchFn,
    pub property: std::rc::Weak<std::cell::RefCell<Box<dyn std::any::Any>>>,
    pub fget: std::rc::Weak<Value>,
}

impl NativePropertyGetCacheEntry {
    /// The cached dispatch entry while the property still holds the `fget`
    /// slot observed at fill; `None` (a miss) once `property.__init__`
    /// replaced the accessors, the cycle collector cleared them, or the
    /// property is gone.
    #[inline(always)]
    pub(crate) fn current_dispatch(&self) -> Option<crate::builtin_registry::BuiltinDispatchFn> {
        let state = self.property.upgrade()?;
        let borrowed = state.try_borrow().ok()?;
        let property = borrowed.downcast_ref::<pyrust_builtins::property::PropertyState>()?;
        let current = property.partial_slot.is_none()
            && std::ptr::eq(std::rc::Rc::as_ptr(&property.fget), self.fget.as_ptr());
        current.then_some(self.dispatch)
    }
}

/// Boxed payload for [`AttrCacheEntry::TupleItem`].
#[derive(Clone)]
pub struct TupleItemCacheEntry {
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub class_version: u64,
    pub epoch: u64,
    /// The immutable index of the tuple item descriptor.
    pub index: usize,
}

/// Boxed payload for [`AttrCacheEntry::ClassObjAttr`] (#3568).
///
/// `metaclass_ptr` is the address of the receiver's `metatype` at fill time
/// (`0` for `None`).  It is only ever recorded for the built-in `type`
/// metaclass, whose singleton lives for the whole thread, so the address cannot
/// be recycled; the guard exists because `PyClass::metatype` can be reassigned
/// without bumping `mutation_version`.
#[derive(Clone)]
pub struct ClassObjAttrCacheEntry {
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub class_version: u64,
    pub epoch: u64,
    pub metaclass_ptr: usize,
    /// The value `Cls.name` resolves to (a plain value or a `Regular`
    /// `UserFunction`), cache-safe weak handle.
    pub value: pyrust_core::WeakValueCache,
    /// Direct inline immediate (`int` / `bool` / `None` / `float`) served on a
    /// `ClassObjAttr` read hit without `WeakValueCache::upgrade()`, or
    /// `Value::unset()` for heap / non-immediate values (#4377).
    pub inline_immediate: Value,
    /// Direct weak handle when `value` is a trampolinable `Regular`
    /// `UserFunction` with `self_bind.is_none()` (#4228), avoiding the
    /// `WeakValueCache -> WeakOpaqueSlot -> Opaque` indirection and per-call
    /// kind/`self_bind` checks on `Base.f(o, x)` calls.
    pub tramp_func: Option<std::rc::Weak<pyrust_core::UserFunction>>,
}

/// Pre-classified call dispatch target for a cached module attribute
/// (`module.Class(...)`, `module.func(...)`, #4107) or read-only `GetAttr`
/// entry (`module.attr`, #4119).
#[derive(Clone, Debug)]
pub(crate) enum ModuleCallTarget {
    /// Read-only `GetAttr` module attribute cache entry (#4119); never
    /// executed as a `CallMethod` dispatch target.
    ReadOnly,
    /// Ordinary Python function (`UserFunctionKind::Regular`).
    UserFunction,
    /// Registered built-in function or primitive class constructor with a
    /// pre-resolved registry dispatch (and optional vectorcall fast entry).
    Builtin {
        dispatch: crate::builtin_registry::BuiltinDispatchFn,
        fast: Option<(crate::builtin_registry::BuiltinFastDispatchFn, u8, u8)>,
        is_builtin_fn: bool,
    },
    /// Plain class construction plan (`datetime.date`, `io.BytesIO`, user
    /// class placed on a native module, ...), carried through the existing
    /// `CallBuiltinCacheEntry::PlainClass(Rc<PlainClassPlan>)` handle.
    PlainClass(crate::interpreter::CallBuiltinCacheEntry),
    /// Any other cacheable callable (metaclass `__call__`, callable instance,
    /// non-regular function, etc.): skip module lookup and run generic call.
    Generic,
}

/// Boxed payload for [`AttrCacheEntry::ModuleAttr`] (#4107, #4119).
///
/// Guards a native or filesystem `PyModule` receiver (no `live_namespace`, no
/// `deferred_init`) by its shared [`pyrust_core::ModuleMutationState`]
/// provider identity and cached version. Holds the resolved value/callee only
/// via [`pyrust_core::WeakValueCache`] so the cache never extends
/// module-attribute lifetimes or closes reference cycles.
#[derive(Clone)]
pub struct ModuleAttrCacheEntry {
    pub(crate) provider: pyrust_core::ModuleMutationState,
    pub(crate) version: u64,
    pub(crate) callee: pyrust_core::WeakValueCache,
    pub(crate) target: ModuleCallTarget,
}

/// Slow-path misses a `Megamorphic` attribute site takes before it watches
/// for a chance to re-specialize (#3674).  CPython 3.12 re-specializes a
/// deoptimized instruction after 53 misses; a refill here recomputes the
/// cache plan, so it is gated by [`ATTR_CACHE_RESPECIALIZE_WINDOW`] as well.
pub(crate) const ATTR_CACHE_RESPECIALIZE_COOLDOWN: u16 = 128;

/// Consecutive misses, after the cooldown, that must come from at most two
/// receiver classes before a `Megamorphic` site re-specializes.  A truly
/// megamorphic site fails this window with a few pointer compares instead of
/// recomputing (and immediately discarding) cache plans.
pub(crate) const ATTR_CACHE_RESPECIALIZE_WINDOW: u8 = 8;

/// Where a [`PolyAttrShape`] reads or writes the attribute.
#[derive(Clone)]
pub enum PolyAttrStorage {
    /// Instance `__dict__` entry, like `InstanceAttr` / `SetInstanceAttr`.
    /// The hint is a verified guess, never trusted (#3565).
    Dict(std::cell::Cell<u16>),
    /// `__slots__` member cell, like `SlotAttr` / `SetSlotAttr`.
    Slot(pyrust_core::MemberSlotId),
    /// Built-in exception native slot read, like a native `SlotAttr` (#3915).
    /// Read shapes only.
    Native(NativeSlotRead),
}

/// One receiver class of a polymorphic attribute site, guarded exactly like
/// the monomorphic entry it was built from: weak class identity (ABA guard),
/// `mutation_version`, and the global class epoch.
#[derive(Clone)]
pub struct PolyAttrShape {
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub class_version: u64,
    pub epoch: u64,
    pub storage: PolyAttrStorage,
}

impl PolyAttrShape {
    /// `true` when `other` caches the same resolution under the same stamp,
    /// so replacing `self` with it would change nothing.
    pub(crate) fn same_resolution(&self, other: &Self) -> bool {
        self.class_ptr.ptr_eq(&other.class_ptr)
            && self.class_version == other.class_version
            && self.epoch == other.epoch
            && match (&self.storage, &other.storage) {
                (PolyAttrStorage::Dict(_), PolyAttrStorage::Dict(_)) => true,
                (PolyAttrStorage::Slot(a), PolyAttrStorage::Slot(b)) => a == b,
                (PolyAttrStorage::Native(a), PolyAttrStorage::Native(b)) => a.same_slot(b),
                _ => false,
            }
    }
}

/// Boxed payload for [`AttrCacheEntry::PolyAttr`] / [`AttrCacheEntry::PolySetAttr`]:
/// two receiver classes with distinct class pointers (#3674).
#[derive(Clone)]
pub struct PolyAttrCacheEntry {
    pub shapes: [PolyAttrShape; 2],
}

impl PolyAttrCacheEntry {
    /// The shape cached for the class at `class`, if any.
    #[inline(always)]
    pub fn shape_for(
        &self,
        class: *const std::cell::RefCell<pyrust_core::PyClass>,
    ) -> Option<&PolyAttrShape> {
        let [a, b] = &self.shapes;
        if a.class_ptr.as_ptr() == class {
            Some(a)
        } else if b.class_ptr.as_ptr() == class {
            Some(b)
        } else {
            None
        }
    }
}

#[derive(Clone)]
pub enum AttrCacheEntry {
    /// No observation yet — slot is uninitialised.
    Empty,
    /// The observed resolution cannot be represented without retaining a
    /// potentially cyclic value or changing its Python identity. This site
    /// permanently takes the slow path instead of retrying cache fill on every
    /// execution or mislabelling a monomorphic site as megamorphic.
    Uncacheable,
    /// Monomorphic: one class seen.  Validated by pointer + version + epoch check.
    ClassAttr(Box<ClassAttrCacheEntry>),
    /// Monomorphic native-classmethod descriptor read on a `PyClass` target.
    ///
    /// Unlike `ClassAttr`, whose target is a `PyInstance` and whose cached
    /// value is rebound to that instance, this entry records an opaque,
    /// target-specific binding plan produced by the classmethod descriptor
    /// provider.  `GetAttr` asks the provider to materialise a fresh bound
    /// builtin on every hit; fused `CallMethod` consumes the direct-call
    /// payload without materialising an unobservable wrapper.
    ///
    /// The target class pointer, its mutation version, and the global class
    /// epoch guard class identity, direct monkeypatches, and inherited
    /// descriptor/MRO changes respectively.
    NativeClassMethod(Box<NativeClassMethodCacheEntry>),
    /// Monomorphic instance-attribute read cache (mirrors CPython's
    /// `LOAD_ATTR_INSTANCE_VALUE`).  Filled when a `GetAttr` site resolves to
    /// the instance `__dict__` with **no data descriptor** shadowing the name
    /// on the class MRO, no custom `__getattribute__`, and no numeric-tower /
    /// `__slots__` complications.  On a hit (same class pointer + version +
    /// epoch) the VM probes `inst.attrs.get(name)` directly, skipping the full
    /// `lookup_class_attr` MRO walk in `get_attr_instance_raw`.
    ///
    /// Correctness: the cached fact is "no data descriptor named `name` exists
    /// on this class's MRO".  That fact is invalidated by the existing
    /// `mutation_version` (this class mutated) + `class_epoch` (any ancestor
    /// mutated) guards.  The instance's class pointer is also part of the guard,
    /// so `__class__` reassignment (#1957/#2102) → different pointer → miss.
    /// If on a hit the name is *not* in the instance dict, the VM falls through
    /// to the slow path (the name may resolve to a method / non-data descriptor
    /// / `__getattr__`), so a missing attribute is always handled correctly.
    InstanceAttr { entry: Box<InstanceAttrCacheEntry> },
    /// Monomorphic `__slots__` slot read cache (issue #2207).  Filled when a
    /// `GetAttr` site resolves to a `member_descriptor` data descriptor (the
    /// data descriptor installed for each `__slots__` name, #2084).  The cache
    /// retains the descriptor's immutable `MemberSlotId`; a hit reads the
    /// physically separate slot backing with `get_member_slot(slot_id)`, exactly
    /// the storage selected by `member_descriptor.__get__`, while skipping the full
    /// `lookup_class_attr` + data-descriptor dispatch path that made slotted
    /// reads ~15× slower than plain instance reads.
    ///
    /// Correctness: the cached fact is "name `name` resolves to a slot
    /// member_descriptor on this class's MRO, and there is no custom
    /// `__getattribute__`".  Invalidated by the same `class_version` (this class
    /// mutated) + `epoch` (any ancestor mutated) + `class_ptr` (`__class__`
    /// reassignment) guards as `InstanceAttr`.  Crucially, an **unset** member
    /// slot is NOT served from the cache: the VM
    /// falls through to the slow path, which raises the correct
    /// `AttributeError: '<cls>' object has no attribute '<name>'` (and honours
    /// `__getattr__`), preserving the descriptor path's unset-slot semantics
    /// byte-for-byte.
    ///
    /// The same entry also caches built-in exception native slot reads
    /// (`e.args`, `e.__traceback__`, `e.errno`, #3915) through
    /// [`SlotAttrStorage::Native`]: the cached fact is "no class attribute in
    /// the MRO shadows the native field `name` and there is no custom
    /// `__getattribute__`", under the same guards.
    SlotAttr(Box<SlotAttrCacheEntry>),
    /// Monomorphic instance-attribute write cache (mirrors CPython's
    /// `STORE_ATTR_INSTANCE_VALUE`).  Filled when a `SetAttr` site resolves to a
    /// plain instance `__dict__` write: no `__setattr__` override, no `__set__`
    /// data descriptor on the MRO, not bare `object()`, not an exception slot,
    /// no `__slots__` restriction, and the name is not `__class__` / `__dict__`.
    /// On a hit the VM inserts straight into `inst.attrs`, skipping the
    /// `lookup_class_attr` MRO walk in `assign_attr_instance`.  Same invalidation
    /// as `InstanceAttr`.
    SetInstanceAttr {
        entry: Box<SetInstanceAttrCacheEntry>,
    },
    /// Monomorphic `__slots__` slot write cache (issue #3378).  Filled when a
    /// `SetAttr` site resolves to the class's own `member_descriptor` with the
    /// default `object.__setattr__` and no shadowing metaclass/data-descriptor
    /// complication.  A hit (same class pointer + version + epoch) stores
    /// straight into the member cell selected by the immutable `MemberSlotId`,
    /// exactly what `member_descriptor.__set__` does, skipping the
    /// `__setattr__` / MRO lookups and descriptor dispatch.  Reuses the boxed
    /// [`SlotAttrCacheEntry`] payload so the enum does not grow.
    SetSlotAttr(Box<SlotAttrCacheEntry>),
    /// Monomorphic plain-`@property` getter read cache (issue #3382).  Filled
    /// when a `GetAttr` site on a `PyInstance` resolves to an exact built-in
    /// `property` whose `fget` is a regular Python function, and the class
    /// has no custom `__getattribute__` / `__getattr__`.  `property` is a data
    /// descriptor, so it always wins over the instance `__dict__`; a hit (same
    /// class pointer + version + epoch) therefore skips the MRO walk and
    /// descriptor dispatch and calls the cached `fget` with the receiver.
    /// Replacing / deleting the property, or adding `__getattribute__` /
    /// `__getattr__`, bumps the class version / epoch and invalidates the entry.
    PropertyGet(Box<PropertyGetCacheEntry>),
    /// Monomorphic native `#[getter]` property read cache (#4015).  Filled
    /// when a `GetAttr` site on a `PyInstance` resolves to an exact built-in
    /// `property` whose `fget` is a registered method descriptor (`__get__` or
    /// non-dunder) with no canonical primitive owner, and the class has no
    /// custom `__getattribute__` / `__getattr__`.  A hit (same class pointer +
    /// version + epoch, the property still holding the observed `fget`, and no
    /// trace / profile / `sys.monitoring` hook armed) calls the registry
    /// dispatch entry with the receiver, exactly the call the slow path ends
    /// in, skipping the MRO walk, descriptor dispatch and registry lookup.
    NativePropertyGet(Box<NativePropertyGetCacheEntry>),
    /// Monomorphic tuple item descriptor read cache (the field accessors of a
    /// `namedtuple` class).  Filled when a `GetAttr` site on a `PyInstance`
    /// resolves to a registered tuple item descriptor
    /// (`pyrust_builtins::tuple_getter`), which is a data descriptor reading
    /// `instance[index]` from the tuple storage.  A hit (same class pointer +
    /// version + epoch) reads that storage directly; a non-tuple receiver or
    /// an out-of-range index falls through to the slow path, which raises.
    TupleItem(Box<TupleItemCacheEntry>),
    /// Monomorphic class-object attribute read (`Cls.name`, `Base.f(o, x)`,
    /// #3568).  Filled when the receiver is a `PyClass` whose metaclass is the
    /// built-in `type` and `name` resolves through the class MRO to a plain
    /// value or a `Regular` Python function (no `classmethod` / `staticmethod` /
    /// `property` / other descriptor, no virtual `type` attribute).  A hit (same
    /// class pointer + version + epoch + metaclass) returns the cached value,
    /// which is exactly what `get_attr_class` returns for such a name.
    ClassObjAttr(Box<ClassObjAttrCacheEntry>),
    /// Monomorphic module attribute read/call cache (`module.attr`, #4119;
    /// `module.Class(...)`, `module.func(...)`, #4107).  Filled on
    /// `Insn::GetAttr` and `Insn::CallMethod` sites when the receiver is a
    /// native or filesystem `PyModule` (no `deferred_init`, no
    /// `live_namespace`, `cache_version().is_some()`) and a non-dunder
    /// attribute stored directly on the module (excluding PEP 562
    /// `__getattr__` and synthesized dunders).  Guarded by
    /// `ModuleMutationState::same_provider` and `matches_cache_version`,
    /// reusing `PlainClassPlan` / `UserFunction` / registry dispatch for
    /// `CallMethod` and direct weak-value upgrades for `GetAttr`.
    ModuleAttr(Box<ModuleAttrCacheEntry>),
    /// Two-class instance-dict / `__slots__` read cache (#3674).  Built when an
    /// `InstanceAttr` / `SlotAttr` site sees a second, live class that also
    /// resolves to an instance-dict or slot read.  A hit selects the shape for
    /// the receiver's class pointer and applies the same guards and the same
    /// read as the monomorphic entry it mirrors.
    PolyAttr(Box<PolyAttrCacheEntry>),
    /// Two-class instance-dict / `__slots__` write cache, the `SetAttr`
    /// counterpart of [`Self::PolyAttr`] built from `SetInstanceAttr` /
    /// `SetSlotAttr` entries.
    PolySetAttr(Box<PolyAttrCacheEntry>),
    /// Too many classes (or an unsupported shape change) seen at this site.
    /// Every execution takes the slow path.  After `cooldown` further
    /// slow-path misses the site watches the next misses (`watched` counts
    /// them, `seen` holds up to two receiver class addresses, `0` = none);
    /// if [`ATTR_CACHE_RESPECIALIZE_WINDOW`] of them come from at most two
    /// classes it re-specializes from scratch, otherwise the cooldown restarts
    /// (#3674).  The addresses only steer this heuristic; no hit trusts them.
    Megamorphic {
        cooldown: std::cell::Cell<u16>,
        watched: std::cell::Cell<u8>,
        seen: [std::cell::Cell<usize>; 2],
    },
}

const _: () = assert!(std::mem::size_of::<AttrCacheEntry>() <= 32);

/// The receiver kind a monomorphic [`AttrCacheEntry`] was filled for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttrCacheReceiver {
    Instance,
    Class,
}

impl AttrCacheEntry {
    /// A fresh `Megamorphic` entry with a full re-specialization cooldown.
    #[inline]
    pub(crate) fn megamorphic() -> Self {
        Self::Megamorphic {
            cooldown: std::cell::Cell::new(ATTR_CACHE_RESPECIALIZE_COOLDOWN),
            watched: std::cell::Cell::new(0),
            seen: [std::cell::Cell::new(0), std::cell::Cell::new(0)],
        }
    }

    /// Called once per slow-path miss before any refill work.  Returns `true`
    /// when the site must stay as it is: `Uncacheable` always, `Megamorphic`
    /// until its cooldown has run out and a full re-specialization window has
    /// seen at most two receiver classes.  `receiver` yields a non-zero
    /// identity for the missing receiver's class and is only called while the
    /// window is open.  On `false` the cooldown is re-armed, so an
    /// unsuccessful refill waits another full cooldown.
    #[inline]
    pub(crate) fn tick_skip_refill(&self, receiver: impl FnOnce() -> usize) -> bool {
        let Self::Megamorphic {
            cooldown,
            watched,
            seen,
        } = self
        else {
            return matches!(self, Self::Uncacheable);
        };
        let left = cooldown.get();
        if left != 0 {
            cooldown.set(left - 1);
            return true;
        }
        let class = receiver();
        let count = watched.get();
        if count == 0 {
            seen[0].set(class);
            seen[1].set(0);
        } else if class != seen[0].get() && class != seen[1].get() {
            if seen[1].get() != 0 {
                // A third class inside the window: still megamorphic.
                watched.set(0);
                cooldown.set(ATTR_CACHE_RESPECIALIZE_COOLDOWN);
                return true;
            }
            seen[1].set(class);
        }
        if count + 1 < ATTR_CACHE_RESPECIALIZE_WINDOW {
            watched.set(count + 1);
            return true;
        }
        watched.set(0);
        cooldown.set(ATTR_CACHE_RESPECIALIZE_COOLDOWN);
        false
    }

    /// Weak class identity and receiver kind of a monomorphic entry.
    pub(crate) fn mono_class(
        &self,
    ) -> Option<(
        &std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
        AttrCacheReceiver,
    )> {
        use AttrCacheReceiver::{Class, Instance};
        Some(match self {
            Self::ClassAttr(entry) => (&entry.class_ptr, Instance),
            Self::InstanceAttr { entry } => (&entry.class_ptr, Instance),
            Self::SetInstanceAttr { entry } => (&entry.class_ptr, Instance),
            Self::SlotAttr(entry) | Self::SetSlotAttr(entry) => (&entry.class_ptr, Instance),
            Self::PropertyGet(entry) => (&entry.class_ptr, Instance),
            Self::NativePropertyGet(entry) => (&entry.class_ptr, Instance),
            Self::TupleItem(entry) => (&entry.class_ptr, Instance),
            Self::NativeClassMethod(entry) => (&entry.class_ptr, Class),
            Self::ClassObjAttr(entry) => (&entry.class_ptr, Class),
            Self::Empty
            | Self::Uncacheable
            | Self::ModuleAttr(_)
            | Self::PolyAttr(_)
            | Self::PolySetAttr(_)
            | Self::Megamorphic { .. } => return None,
        })
    }

    /// The polymorphic shape equivalent to this monomorphic instance-dict or
    /// slot entry (read entries for `write == false`, write entries for
    /// `write == true`); `None` for every other entry.
    pub(crate) fn poly_shape(&self, write: bool) -> Option<PolyAttrShape> {
        let (class_ptr, class_version, epoch, storage) = match (self, write) {
            (Self::InstanceAttr { entry }, false) => (
                &entry.class_ptr,
                entry.class_version,
                entry.epoch,
                PolyAttrStorage::Dict(entry.index_hint.clone()),
            ),
            (Self::SetInstanceAttr { entry }, true) => (
                &entry.class_ptr,
                entry.class_version,
                entry.epoch,
                PolyAttrStorage::Dict(entry.index_hint.clone()),
            ),
            (Self::SlotAttr(entry), false) | (Self::SetSlotAttr(entry), true) => (
                &entry.class_ptr,
                entry.class_version,
                entry.epoch,
                match (&entry.storage, write) {
                    (SlotAttrStorage::Member(slot_id), _) => PolyAttrStorage::Slot(*slot_id),
                    (SlotAttrStorage::Native(slot), false) => PolyAttrStorage::Native(slot.clone()),
                    (SlotAttrStorage::Native(_), true) => return None,
                },
            ),
            _ => return None,
        };
        Some(PolyAttrShape {
            class_ptr: class_ptr.clone(),
            class_version,
            epoch,
            storage,
        })
    }

    /// Two-class entry from two shapes of distinct classes.
    pub(crate) fn poly(write: bool, first: PolyAttrShape, second: PolyAttrShape) -> Self {
        let entry = Box::new(PolyAttrCacheEntry {
            shapes: [first, second],
        });
        if write {
            Self::PolySetAttr(entry)
        } else {
            Self::PolyAttr(entry)
        }
    }

    pub(crate) fn instance_attr(
        class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
        class_version: u64,
        epoch: u64,
        name: &str,
        initial_hint: u16,
    ) -> Self {
        let key = pyrust_core::intern_attr_key(name);
        let key_interned = std::rc::Rc::ptr_eq(&key, &pyrust_core::intern_attr_key(name));
        Self::InstanceAttr {
            entry: Box::new(InstanceAttrCacheEntry {
                class_ptr,
                class_version,
                epoch,
                key,
                index_hint: std::cell::Cell::new(initial_hint),
                key_interned,
            }),
        }
    }

    pub(crate) fn class_attr(
        class: &std::rc::Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        class_version: u64,
        epoch: u64,
        value: &Value,
    ) -> Self {
        let Some(value) = pyrust_core::WeakValueCache::new(value) else {
            return Self::Uncacheable;
        };
        Self::ClassAttr(Box::new(ClassAttrCacheEntry {
            class_ptr: std::rc::Rc::downgrade(class),
            class_version,
            epoch,
            value,
        }))
    }

    /// Native `#[getter]` property read entry (#4015) for instances of
    /// `class`, from the attribute domain's approved plan.
    pub(crate) fn native_property_get(
        class: &std::rc::Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        class_version: u64,
        epoch: u64,
        dispatch: crate::builtin_registry::BuiltinDispatchFn,
        property: std::rc::Weak<std::cell::RefCell<Box<dyn std::any::Any>>>,
        fget: std::rc::Weak<Value>,
    ) -> Self {
        Self::NativePropertyGet(Box::new(NativePropertyGetCacheEntry {
            class_ptr: std::rc::Rc::downgrade(class),
            class_version,
            epoch,
            dispatch,
            property,
            fget,
        }))
    }

    pub(crate) fn class_obj_attr(
        class: &std::rc::Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        class_version: u64,
        epoch: u64,
        value: &Value,
    ) -> Self {
        let Some(cached_value) = pyrust_core::WeakValueCache::new(value) else {
            return Self::Uncacheable;
        };
        let tramp_func = match value.kind() {
            pyrust_core::ValueKind::UserFunction(function)
                if matches!(function.kind, pyrust_core::UserFunctionKind::Regular)
                    && function.self_bind.is_none() =>
            {
                Some(std::rc::Rc::downgrade(function))
            }
            _ => None,
        };
        Self::ClassObjAttr(Box::new(ClassObjAttrCacheEntry {
            class_ptr: std::rc::Rc::downgrade(class),
            class_version,
            epoch,
            metaclass_ptr: class_metaclass_ptr(&class.borrow()),
            value: cached_value,
            inline_immediate: inline_immediate_class_obj_value(value),
            tramp_func,
        }))
    }

    /// Module attribute call/read entry (#4107, #4119), holding `callee` weakly.
    /// Returns `None` when `callee` cannot be represented without extending
    /// ownership or changing Python identity.
    pub(crate) fn module_attr(
        provider: pyrust_core::ModuleMutationState,
        version: u64,
        callee: &Value,
        target: ModuleCallTarget,
    ) -> Option<Self> {
        let callee = pyrust_core::WeakValueCache::new(callee)?;
        Some(Self::ModuleAttr(Box::new(ModuleAttrCacheEntry {
            provider,
            version,
            callee,
            target,
        })))
    }

    /// Module attribute read-only entry for `Insn::GetAttr` (#4119).
    pub(crate) fn module_attr_read(
        provider: pyrust_core::ModuleMutationState,
        version: u64,
        value: &Value,
    ) -> Option<Self> {
        Self::module_attr(provider, version, value, ModuleCallTarget::ReadOnly)
    }
}

/// Address identifying `class`'s metatype for [`ClassObjAttrCacheEntry`]
/// (`0` when it has none).
#[inline]
pub(crate) fn class_metaclass_ptr(class: &pyrust_core::PyClass) -> usize {
    class
        .metatype
        .as_ref()
        .map_or(0, |meta| std::rc::Rc::as_ptr(meta) as *const () as usize)
}

#[inline]
fn inline_immediate_class_obj_value(value: &Value) -> Value {
    if value.is_none() || value.is_bool() || value.as_inline_int().is_some() || value.is_float() {
        value.clone_inline_fast()
    } else {
        Value::unset()
    }
}

impl std::fmt::Debug for AttrCacheEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AttrCacheEntry::Empty => write!(f, "Empty"),
            AttrCacheEntry::Uncacheable => write!(f, "Uncacheable"),
            AttrCacheEntry::ClassAttr(entry) => {
                write!(
                    f,
                    "ClassAttr({:?}, v{}, e{})",
                    entry.class_ptr.as_ptr(),
                    entry.class_version,
                    entry.epoch
                )
            }
            AttrCacheEntry::InstanceAttr { entry } => {
                write!(
                    f,
                    "InstanceAttr({:?}, v{}, e{})",
                    entry.class_ptr.as_ptr(),
                    entry.class_version,
                    entry.epoch
                )
            }
            AttrCacheEntry::NativeClassMethod(entry) => {
                write!(
                    f,
                    "NativeClassMethod({:?}, v{}, e{})",
                    entry.class_ptr.as_ptr(),
                    entry.class_version,
                    entry.epoch
                )
            }
            AttrCacheEntry::SlotAttr(entry) => {
                write!(
                    f,
                    "SlotAttr({:?}, v{}, e{})",
                    entry.class_ptr.as_ptr(),
                    entry.class_version,
                    entry.epoch
                )
            }
            AttrCacheEntry::SetInstanceAttr { entry } => {
                write!(
                    f,
                    "SetInstanceAttr({:?}, v{}, e{})",
                    entry.class_ptr.as_ptr(),
                    entry.class_version,
                    entry.epoch
                )
            }
            AttrCacheEntry::SetSlotAttr(entry) => {
                write!(
                    f,
                    "SetSlotAttr({:?}, v{}, e{})",
                    entry.class_ptr.as_ptr(),
                    entry.class_version,
                    entry.epoch
                )
            }
            AttrCacheEntry::PropertyGet(entry) => {
                write!(
                    f,
                    "PropertyGet({:?}, v{}, e{})",
                    entry.class_ptr.as_ptr(),
                    entry.class_version,
                    entry.epoch
                )
            }
            AttrCacheEntry::NativePropertyGet(entry) => {
                write!(
                    f,
                    "NativePropertyGet({:?}, v{}, e{})",
                    entry.class_ptr.as_ptr(),
                    entry.class_version,
                    entry.epoch
                )
            }
            AttrCacheEntry::TupleItem(entry) => {
                write!(
                    f,
                    "TupleItem({:?}, v{}, e{}, [{}])",
                    entry.class_ptr.as_ptr(),
                    entry.class_version,
                    entry.epoch,
                    entry.index
                )
            }
            AttrCacheEntry::ClassObjAttr(entry) => {
                write!(
                    f,
                    "ClassObjAttr({:?}, v{}, e{})",
                    entry.class_ptr.as_ptr(),
                    entry.class_version,
                    entry.epoch
                )
            }
            AttrCacheEntry::ModuleAttr(entry) => {
                write!(f, "ModuleAttr(v{}, {:?})", entry.version, entry.target)
            }
            AttrCacheEntry::PolyAttr(entry) | AttrCacheEntry::PolySetAttr(entry) => {
                let kind = if matches!(self, AttrCacheEntry::PolyAttr(_)) {
                    "PolyAttr"
                } else {
                    "PolySetAttr"
                };
                let [a, b] = &entry.shapes;
                write!(
                    f,
                    "{kind}([{:?}, v{}, e{}], [{:?}, v{}, e{}])",
                    a.class_ptr.as_ptr(),
                    a.class_version,
                    a.epoch,
                    b.class_ptr.as_ptr(),
                    b.class_version,
                    b.epoch
                )
            }
            AttrCacheEntry::Megamorphic {
                cooldown, watched, ..
            } => {
                write!(
                    f,
                    "Megamorphic(cooldown {}, watched {})",
                    cooldown.get(),
                    watched.get()
                )
            }
        }
    }
}

#[cfg(test)]
mod v22_u2_attr_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use indexmap::IndexMap;
    use pyrust_core::{PyClass, Value};

    use super::AttrCacheEntry;

    #[test]
    fn class_obj_attr_inline_immediate_covers_scalars_and_excludes_heap_and_str() {
        let class = Rc::new(RefCell::new(PyClass::new("C", "C", None, IndexMap::new())));

        for val in [
            Value::none(),
            Value::bool_(false),
            Value::bool_(true),
            Value::int(0),
            Value::int(42),
            Value::int(-7),
            Value::int((1i64 << 47) - 1),
            Value::int(-(1i64 << 47)),
            Value::float(0.0),
            Value::float(-0.0),
            Value::float(3.5),
            Value::float(f64::INFINITY),
            Value::float(f64::NAN),
        ] {
            let entry = AttrCacheEntry::class_obj_attr(&class, 1, 2, &val);
            let AttrCacheEntry::ClassObjAttr(payload) = entry else {
                panic!("scalar class attribute must cache as ClassObjAttr");
            };
            assert!(!payload.inline_immediate.is_unset());
            assert_eq!(payload.inline_immediate.is_none(), val.is_none());
            assert_eq!(payload.inline_immediate.is_bool(), val.is_bool());
            assert_eq!(
                payload.inline_immediate.as_inline_int(),
                val.as_inline_int()
            );
            assert_eq!(payload.inline_immediate.is_float(), val.is_float());
            if val.is_float() {
                assert_eq!(
                    payload.inline_immediate.as_float_raw().to_bits(),
                    val.as_float_raw().to_bits()
                );
            }
        }

        // Non-immediate values stay in `WeakValueCache` with `inline_immediate == unset`.
        for non_imm in [
            Value::int(1i64 << 50),
            Value::list(vec![]),
            Value::string("hi"),
        ] {
            let entry = AttrCacheEntry::class_obj_attr(&class, 1, 2, &non_imm);
            let AttrCacheEntry::ClassObjAttr(payload) = entry else {
                panic!("non-immediate class attribute must cache as ClassObjAttr");
            };
            assert!(payload.inline_immediate.is_unset());
            assert!(payload.value.upgrade().is_some());
        }
    }
}
