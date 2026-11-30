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
/// `Megamorphic` is set when two or more distinct class pointers are observed at
/// the same call site.  Once megamorphic the slot is never re-filled — the slow
/// path is cheaper than the overhead of re-checking on every execution.
///
/// Each entry retains a `Weak<RefCell<PyClass>>`, rather than only the address
/// returned by `Rc::as_ptr`.  A call-site `FnCode` can outlive the class it
/// previously observed.  Keeping the weak allocation identity alive prevents
/// an allocator-reused address from making a different, newly-created class
/// look like the cached class (the ABA problem), without creating a
/// `FnCode -> class -> function -> FnCode` strong-reference cycle.
/// Boxed payload for [`AttrCacheEntry::ClassAttr`] so the enum stays at 32 bytes
/// while keeping hot [`AttrCacheEntry::InstanceAttr`] and
/// [`AttrCacheEntry::SetInstanceAttr`] entries unboxed inline.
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

/// Boxed payload for [`AttrCacheEntry::SlotAttr`].
#[derive(Clone)]
pub struct SlotAttrCacheEntry {
    pub class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub class_version: u64,
    pub epoch: u64,
    pub slot_id: pyrust_core::MemberSlotId,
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
    InstanceAttr {
        class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
        class_version: u64,
        epoch: u64,
        /// Entry index where this site last found the name in
        /// `InstanceAttrs` (#3565); a verified guess, never trusted.
        index_hint: std::cell::Cell<u16>,
    },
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
        class_ptr: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
        class_version: u64,
        epoch: u64,
        /// Entry index where this site last found the name in
        /// `InstanceAttrs` (#3565); a verified guess, never trusted.
        index_hint: std::cell::Cell<u16>,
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
    /// More than one class seen at this site — disable caching.
    Megamorphic,
}

impl AttrCacheEntry {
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

    pub(crate) fn class_obj_attr(
        class: &std::rc::Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        class_version: u64,
        epoch: u64,
        value: &Value,
    ) -> Self {
        let Some(value) = pyrust_core::WeakValueCache::new(value) else {
            return Self::Uncacheable;
        };
        Self::ClassObjAttr(Box::new(ClassObjAttrCacheEntry {
            class_ptr: std::rc::Rc::downgrade(class),
            class_version,
            epoch,
            metaclass_ptr: class_metaclass_ptr(&class.borrow()),
            value,
        }))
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
            AttrCacheEntry::InstanceAttr {
                class_ptr,
                class_version,
                epoch,
                ..
            } => {
                write!(
                    f,
                    "InstanceAttr({:?}, v{class_version}, e{epoch})",
                    class_ptr.as_ptr()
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
            AttrCacheEntry::SetInstanceAttr {
                class_ptr,
                class_version,
                epoch,
                ..
            } => {
                write!(
                    f,
                    "SetInstanceAttr({:?}, v{class_version}, e{epoch})",
                    class_ptr.as_ptr()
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
            AttrCacheEntry::Megamorphic => write!(f, "Megamorphic"),
        }
    }
}
