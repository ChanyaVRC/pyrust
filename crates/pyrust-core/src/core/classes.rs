/// Cached, MRO-resolved construction facts for a single-inheritance class — the
/// values `instantiate_normal_instance` otherwise re-derives by walking the base
/// chain on *every* `Cls(...)` call (issue #2330).  Stored behind a `Box` on the
/// lazily-populated `PyClass::construction_cache`, so an un-constructed class
/// carries only a null pointer (`None`).
///
/// The interpreter owns the *meaning* of these fields; the core only provides
/// storage and the two validity stamps. `primitive_tag` records the immutable
/// identity of the primitive base, if any.
#[derive(Debug, Clone)]
pub struct CachedConstructionPlan {
    /// MRO-resolved `__new__`, or `None` if none found.
    pub new_val: Option<Value>,
    /// MRO-resolved `__init__`, or `None`.
    pub init_val: Option<Value>,
    /// Immutable identity of the primitive base, if one supplies storage.
    pub primitive_tag: Option<CanonicalClassTag>,
    /// `PyClass::mutation_version` captured when this plan was resolved.  A
    /// mismatch means *this* class was mutated since.
    pub class_version: u64,
    /// `class_epoch()` captured when resolved.  A mismatch means *some* class
    /// (possibly a base in the chain) was mutated since — invalidates the cache
    /// conservatively, mirroring how the attribute inline caches re-validate.
    pub epoch: u64,
}

/// Immutable identity tag for interpreter-owned classes whose semantics must
/// survive Python-visible `__name__` / `__qualname__` changes.
///
/// Ordinary user classes never receive a tag. The interpreter assigns one
/// only while constructing canonical runtime-owned class singletons.
/// Cross-crate protocol code can therefore distinguish a real runtime-owned
/// built-in class from a same-named user class without depending on mutable
/// presentation metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanonicalClassTag {
    Object,
    Bool,
    Bytearray,
    Bytes,
    Complex,
    Dict,
    Ellipsis,
    Float,
    Frozenset,
    GenericAlias,
    Int,
    List,
    MappingProxy,
    NoneType,
    NotImplementedType,
    ParamSpec,
    ParamSpecArgs,
    ParamSpecKwargs,
    Set,
    Str,
    Tuple,
    TypeAliasType,
    TypeVar,
    TypeVarTuple,
}

impl CanonicalClassTag {
    /// Map the fixed name used while constructing a primitive singleton to its
    /// internal identity tag.  This is intentionally a construction-time
    /// helper; protocol decisions read the tag and never compare visible names.
    pub fn from_primitive_name(name: &str) -> Option<Self> {
        Some(match name {
            "bool" => Self::Bool,
            "bytearray" => Self::Bytearray,
            "bytes" => Self::Bytes,
            "complex" => Self::Complex,
            "dict" => Self::Dict,
            "ellipsis" => Self::Ellipsis,
            "float" => Self::Float,
            "frozenset" => Self::Frozenset,
            "int" => Self::Int,
            "list" => Self::List,
            "mappingproxy" => Self::MappingProxy,
            "NoneType" => Self::NoneType,
            "NotImplementedType" => Self::NotImplementedType,
            "set" => Self::Set,
            "str" => Self::Str,
            "tuple" => Self::Tuple,
            _ => return None,
        })
    }

    pub const fn is_primitive(self) -> bool {
        matches!(
            self,
            Self::Bool
                | Self::Bytearray
                | Self::Bytes
                | Self::Complex
                | Self::Dict
                | Self::Ellipsis
                | Self::Float
                | Self::Frozenset
                | Self::Int
                | Self::List
                | Self::MappingProxy
                | Self::NoneType
                | Self::NotImplementedType
                | Self::Set
                | Self::Str
                | Self::Tuple
        )
    }

    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Object => "object",
            Self::Bool => "bool",
            Self::Bytearray => "bytearray",
            Self::Bytes => "bytes",
            Self::Complex => "complex",
            Self::Dict => "dict",
            Self::Ellipsis => "ellipsis",
            Self::Float => "float",
            Self::Frozenset => "frozenset",
            Self::GenericAlias => "GenericAlias",
            Self::Int => "int",
            Self::List => "list",
            Self::MappingProxy => "mappingproxy",
            Self::NoneType => "NoneType",
            Self::NotImplementedType => "NotImplementedType",
            Self::ParamSpec => "ParamSpec",
            Self::ParamSpecArgs => "ParamSpecArgs",
            Self::ParamSpecKwargs => "ParamSpecKwargs",
            Self::Set => "set",
            Self::Str => "str",
            Self::Tuple => "tuple",
            Self::TypeAliasType => "TypeAliasType",
            Self::TypeVar => "TypeVar",
            Self::TypeVarTuple => "TypeVarTuple",
        }
    }
}

/// Immutable identity for the real built-in class objects introduced by issue
/// #3000.  They do not own a primitive [`ValueKind`] tag, so this metadata is
/// intentionally separate from [`CanonicalClassTag`].  Ordinary user classes,
/// including same-named classes and subclasses of these types, never receive
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinTypeClassTag {
    Zip,
    Map,
    Filter,
    Enumerate,
    Slice,
    Reversed,
    MemoryView,
    /// Issue #3816: the descriptor types `property`, `staticmethod`,
    /// `classmethod` and `super`.  Exact instances keep their native
    /// representation; Python subclasses carry one as their backing.
    Property,
    StaticMethod,
    ClassMethod,
    Super,
}

#[derive(Debug, Clone)]
pub struct PyClass {
    /// Cyclic-GC tracking link (U14d). Declared first so it is dropped — and
    /// the class untracked — before any other field is released. A cloned
    /// class is a new object and starts untracked.
    pub gc: GcOwnedLink,
    pub name: String,
    /// The exact Python string object last assigned through `type.__name__`.
    ///
    /// `name` remains the owned text used by internal diagnostics and runtime
    /// identity.  This optional value preserves CPython's attribute identity
    /// for an explicit assignment, including a `str` subclass, without adding
    /// `__name__` to the class's Python-visible dictionary.
    pub name_attr: Option<Value>,
    /// Qualified name (e.g. `Outer.Inner` for nested classes).  Exposed as
    /// `C.__qualname__` via the attribute lookup fast-path in `get_attr`; NOT
    /// stored in `attrs` — CPython keeps `__qualname__` as a type-level
    /// descriptor on `type`, not as an entry in the class's own `__dict__`.
    pub qualname: String,
    /// First (primary) base class, or `None` if there is no explicit base.
    /// Kept as a dedicated `Option` so that the many existing single-inheritance
    /// paths (exception walks, `super()`, primitive-class chains) remain fast
    /// without iterating a `Vec`.
    pub base: Option<Rc<RefCell<PyClass>>>,
    /// Second through Nth bases for multiple inheritance.  Empty for classes
    /// with zero or one explicit base.  Combined with `base`, the full list of
    /// direct bases is `[base] ++ extra_bases` (in declaration order).
    pub extra_bases: Vec<Rc<RefCell<PyClass>>>,
    pub attrs: IndexMap<String, Value>,
    /// Bumped on every `assign_attr` / `delete_attr` on this class (but NOT
    /// its bases — a base mutation is separately detectable via the base's own
    /// counter).  Inline attribute caches store the version at fill time and
    /// re-validate on each hit; a mismatch triggers a slow-path re-fill.
    ///
    /// `u64::MAX` is a saturated sentinel. Class-dependent caches refuse to
    /// fill or hit once it is reached, preventing wraparound ABA after 2^64
    /// mutations. `Cell<u64>` avoids the `borrow_mut()` overhead on the hot
    /// re-validation path.
    pub mutation_version: Cell<u64>,
    pub subclasses: WeakrefNotifyingField<RefCell<Vec<Weak<RefCell<PyClass>>>>>,
    /// The metaclass (metatype) of this class.  `None` for classes whose
    /// metatype is the built-in `type` (the common case).  Set to `Some(mcs)`
    /// when the class is created via a custom metaclass (e.g.
    /// `class Foo(metaclass=Meta): pass`).  Used by `type(Foo)` to return the
    /// actual metaclass instead of always returning the `type` singleton
    /// (issue #1626).
    pub metatype: Option<Rc<RefCell<PyClass>>>,
    /// Slot names declared by `__slots__` in this class body (issue #1106).
    /// `None` means no `__slots__` was declared (instances have a full `__dict__`).
    /// `Some(set)` means only attributes whose names are in `set` may be stored
    /// on instances of this class (when no parent class adds a `__dict__` back).
    pub slots: Option<IndexSet<String>>,
    /// Lazily-populated cache of the MRO-resolved construction plan (`__new__` /
    /// `__init__` / primitive-base classification) used by
    /// `instantiate_normal_instance` (issue #2330).  `None` until the class is
    /// first constructed; re-resolved (cheap-path skipped) when `class_version`
    /// or `epoch` no longer match.  `Box`ed so a never-constructed class only
    /// pays a null pointer.  `RefCell` (not `Cell`) because `CachedConstructionPlan`
    /// is not `Copy` (it holds `Option<Value>`); the borrow is short-lived and
    /// never re-entrant.
    pub construction_cache: RefCell<Option<Box<CachedConstructionPlan>>>,
    /// Cached `(mutation_version, class_epoch, has_del)` stamp for the hot
    /// scope-exit `__del__` gate (issue #2987).  Avoids an MRO hash lookup on
    /// every instance drop when the class defines no `__del__`, while staying
    /// invalidated across any class or ancestor attribute mutation.
    pub del_slot_cache: Cell<Option<(u64, u64, bool)>>,
    /// Cached `(mutation_version, class_epoch, bits)` stamp for the
    /// descriptor-slot questions every slow-path attribute read asks about a
    /// class: whether `__get__` / `__set__` / `__delete__` resolve along its
    /// MRO and whether its `__getattribute__` is custom (issue #3816).  The
    /// bits are opaque here: the interpreter packs one answer bit plus one
    /// "known" bit per question and fills them lazily under the stamp.
    pub descriptor_slots_cache: Cell<Option<(u64, u64, u8)>>,
    /// Cached `(mutation_version, class_epoch, classification bits)` stamp for
    /// the interpreter's built-in-exception classification of this class
    /// (issue #3426).  The bits are opaque here: the interpreter derives them
    /// from the immutable exception tags and the `__new__` / `__init__`
    /// attributes along the base chain, so the stamp goes stale exactly when
    /// this class or any ancestor is mutated.
    pub exception_kinds_cache: Cell<Option<(u64, u64, u16)>>,
    /// Cached `(mutation_version, class_epoch, flags)` stamp for the
    /// zero-dispatch `isinstance` fast path (issue #3820).  The flag bits are
    /// opaque here: the interpreter packs target/receiver plainness answers
    /// and their "known" bits, invalidated automatically on any class or
    /// ancestor/metaclass mutation.
    pub isinstance_plan_cache: Cell<Option<(u64, u64, u8)>>,
    /// Issue #2335: mirrors CPython's sticky `tp_new == slot_tp_new` state.
    /// Set to `true` the first time `__new__` is assigned to or deleted from
    /// this class at runtime (via `cls.__new__ = ...` / `del cls.__new__`).
    /// CPython installs the generic `slot_tp_new` wrapper on the first such
    /// mutation and never reverts it, so even after the attribute resolves back
    /// to `object.__new__` through the MRO, `object.__new__` still rejects
    /// excess constructor args with "takes exactly one argument".  The flag is
    /// inherited by subclasses through the MRO walk in the excess-args check.
    pub new_slot_wrapped: Cell<bool>,
    /// Verbatim `repr()` override for internal pseudo-class singletons (the
    /// deprecated `typing.List`/`typing.Dict`/… aliases, mirroring CPython's
    /// `_SpecialGenericAlias` which reprs as `typing.List`, not
    /// `<class 'typing.List'>`).  `None` for every ordinary class.  This is a
    /// dedicated field rather than a `__dict__` attribute so a user class cannot
    /// hijack its own repr by defining `__pyrust_class_repr__` (issue #2608);
    /// only the typing module's init code sets it, on its own singletons.
    pub override_repr: Option<Box<str>>,
    /// Stable identity for a canonical interpreter-owned class.
    ///
    /// This tag is internal metadata and cannot be changed through Python
    /// `__name__` / `__qualname__` assignment. Primitive backing and
    /// `NoneType` and other exact-runtime-type decisions use it instead of
    /// mutable visible names. `None` denotes an ordinary user-defined class.
    pub canonical_tag: Option<CanonicalClassTag>,
    /// Stable identity for issue #3000's six non-primitive built-in type
    /// singletons.  Kept off Python-visible attrs so renaming or copying a
    /// native descriptor onto a user class cannot spoof the identity.
    pub builtin_type_tag: Option<BuiltinTypeClassTag>,
    /// Stable canonical name for a built-in exception class.
    ///
    /// This is internal type metadata, not Python-visible `__name__`.
    /// Exception protocol decisions must use this tag (and the tagged base
    /// chain), because `PyClass::name` is mutable and an unrelated user class
    /// can legitimately have the same visible name as a built-in exception.
    /// `None` for ordinary classes and user-defined exception subclasses.
    pub builtin_exception_name: Option<&'static str>,
    /// CPython's `tp_name` spelling for error messages emitted by an exact
    /// static stdlib type.  This is deliberately separate from the mutable
    /// Python-visible `name` / `qualname`: user subclasses and same-named
    /// classes keep their own bare names rather than inheriting this metadata.
    pub error_name: Option<&'static str>,
    /// Stable display name for built-in classes that cannot be used as a
    /// Python base class.  Owners set this when constructing a final runtime
    /// type; generic class creation consumes the metadata without branching
    /// on a module name or mutable `__name__`.
    pub non_subclassable_name: Option<&'static str>,
}

impl Default for PyClass {
    /// All-default `PyClass`: empty name/qualname, no bases, empty `attrs`,
    /// fresh mutation version, no subclasses, default (`type`) metatype, no
    /// `__slots__`.  Intended for struct-update construction
    /// (`PyClass { name, attrs, ..Default::default() }`) so that adding a new
    /// field only requires a default here, not an edit at every call site.
    fn default() -> Self {
        PyClass {
            gc: GcOwnedLink::default(),
            name: String::new(),
            name_attr: None,
            qualname: String::new(),
            base: None,
            extra_bases: Vec::new(),
            attrs: IndexMap::new(),
            mutation_version: Cell::new(0),
            subclasses: WeakrefNotifyingField(RefCell::new(Vec::new())),
            metatype: None,
            slots: None,
            construction_cache: RefCell::new(None),
            del_slot_cache: Cell::new(None),
            descriptor_slots_cache: Cell::new(None),
            exception_kinds_cache: Cell::new(None),
            isinstance_plan_cache: Cell::new(None),
            new_slot_wrapped: Cell::new(false),
            override_repr: None,
            canonical_tag: None,
            builtin_type_tag: None,
            builtin_exception_name: None,
            error_name: None,
            non_subclassable_name: None,
        }
    }
}

/// The text carried by a `str` *subclass* `__module__` entry, or `None` for any
/// value that CPython's `type_repr` would treat as an absent module.
///
/// Only reached once the exact-`str` case has been ruled out.  CPython's gate is
/// `PyUnicode_Check`, which accepts a subclass, and the `%U` that follows formats
/// the raw unicode payload — a subclass `__str__` / `__repr__` override never
/// participates.  So `C.__module__ = SubStr("m")` still reprs as `<class 'm.C'>`.
fn str_subclass_module_text(value: &Value) -> Option<Value> {
    // A `str` subclass instance keeps its text in `__builtin_data__`.  Gate on
    // the immutable canonical tag of the class chain, never on the presence of
    // that attribute alone: `__builtin_data__` is assignable from Python on any
    // instance, so trusting it would let an unrelated object spoof a module name.
    let ValueKind::PyInstance(instance) = value.kind() else {
        return None;
    };
    let borrowed = instance.borrow();
    if !class_chain_is_str(&borrowed.class) {
        return None;
    }
    let backing = borrowed.attrs.builtin_data()?;
    backing.is_str().then(|| backing.clone())
}

/// Whether `class` inherits from the canonical `str` class.
fn class_chain_is_str(class: &Rc<RefCell<PyClass>>) -> bool {
    let borrowed = class.borrow();
    borrowed.canonical_tag == Some(CanonicalClassTag::Str)
        || borrowed.base.as_ref().is_some_and(class_chain_is_str)
        || borrowed.extra_bases.iter().any(class_chain_is_str)
}

impl PyClass {
    /// Advance this class's direct-mutation version without permitting ABA.
    #[inline]
    pub fn bump_mutation_version(&self) {
        self.mutation_version
            .set(self.mutation_version.get().saturating_add(1));
    }

    /// The class name used by the default `type` / instance reprs, following
    /// CPython's shared rule (`typeobject.c::type_repr` and `object_repr`).
    ///
    /// The qualified `{module}.{qualname}` form is used only when `__module__`
    /// is present **and** is a string other than `"builtins"`; otherwise the
    /// bare `__name__` is used with no module prefix.  So `repr(object())` is
    /// `<object object at 0x...>`, and a class whose `__module__` was mutated
    /// to `"builtins"` / `None` / a non-string reprs as `<class 'Name'>`
    /// (issue #2927).  Note the asymmetry is CPython's: the qualified form
    /// spells the *qualname* (`Outer.Inner`), the bare form the *name*
    /// (`Inner`, CPython's `tp_name` for a heap type).
    pub fn repr_display_name(&self) -> String {
        let mut out = String::new();
        self.push_repr_display_name(&mut out);
        out
    }

    /// [`PyClass::repr_display_name`] appended to an existing buffer.
    ///
    /// Every caller wraps the name in a larger repr, so the rule writes straight
    /// into that buffer: materialising the name as its own `String` first costs a
    /// second allocation plus a copy, worth ~6% on a `repr(cls)`-saturated loop.
    pub fn push_repr_display_name(&self, out: &mut String) {
        let Some(raw) = self.attrs.get("__module__") else {
            out.push_str(&self.name);
            return;
        };
        // Common case: an exact `str`, borrowed in place with no clone.
        if let Some(module) = raw.as_str() {
            self.push_display_with_module(out, module);
            return;
        }
        // Rare case: a `str` subclass, whose text lives in the instance's backing
        // store and so has to outlive the borrow taken to reach it.
        match str_subclass_module_text(raw) {
            Some(module) => self.push_display_with_module(out, module.as_str().unwrap_or_default()),
            None => out.push_str(&self.name),
        }
    }

    /// Apply the qualifier rule for a `__module__` that is known to be a string.
    fn push_display_with_module(&self, out: &mut String, module: &str) {
        if module == "builtins" {
            out.push_str(&self.name);
        } else {
            out.push_str(module);
            out.push('.');
            out.push_str(&self.qualname);
        }
    }

    /// Construct a `PyClass` from the four commonly-varying fields, defaulting
    /// the rest (`extra_bases` empty, `metatype` `None`, `slots` `None`, fresh
    /// `mutation_version`, empty `subclasses`).  Sites that need a non-default
    /// `extra_bases` / `metatype` / `slots` use struct-update syntax on top of
    /// [`PyClass::default`] instead.
    pub fn new(
        name: impl Into<String>,
        qualname: impl Into<String>,
        base: Option<Rc<RefCell<PyClass>>>,
        attrs: IndexMap<String, Value>,
    ) -> Self {
        PyClass {
            name: name.into(),
            qualname: qualname.into(),
            base,
            attrs,
            ..PyClass::default()
        }
    }
}

#[cfg(test)]
mod cache_version_tests {
    use super::PyClass;

    #[test]
    fn class_mutation_version_saturates_instead_of_wrapping() {
        let class = PyClass::default();
        class.mutation_version.set(u64::MAX - 1);
        class.bump_mutation_version();
        assert_eq!(class.mutation_version.get(), u64::MAX);
        class.bump_mutation_version();
        assert_eq!(class.mutation_version.get(), u64::MAX);
        assert_eq!(crate::class_cache_stamp(class.mutation_version.get()), None);
    }
}

// Thread-local justification:
// (a) Why `thread_local!`: Stores `!Send` `Rc<str>` keys shared by
//     thread-confined `PyInstance` attribute maps without atomic refcounts or
//     mutex contention on instance construction.
// (b) Multi-interpreter / multi-threaded impact: Multiple interpreters on one
//     thread share bounded immutable string allocations (no observable semantic
//     bleed); each thread maintains its own capped table.
crate::gil_local! {
    /// Per-GIL-group interner for instance attribute-name keys.
    ///
    /// Every `PyInstance` stores its attribute names as `Rc<str>`.  Without
    /// interning, N instances of the same class would each heap-allocate the
    /// SAME key strings (`"x"`, `"y"`, …) — the dominant per-instance memory
    /// cost identified in #2012.  This table maps a name to a single shared
    /// `Rc<str>`, so the bytes for each distinct attribute name are allocated
    /// exactly once and refcount-shared across all instances.
    ///
    /// Bounded like the string intern table: only short names (identifiers,
    /// dunders) are interned, and the table is capped so pathological programs
    /// that synthesise unbounded distinct names don't grow it without limit.
    /// Names outside those bounds simply get a fresh (non-shared) `Rc<str>`,
    /// which is still correct — interning is a memory optimisation, not a
    /// semantic requirement.
    ///
    /// Keys are short program-chosen identifiers in a capped table, so the
    /// table uses the same fast non-cryptographic hasher as the per-instance
    /// attribute index instead of SipHash.
    static ATTR_KEY_INTERN: RefCell<HashMap<Box<str>, Rc<str>, FxBuildHasher>> =
        RefCell::new(HashMap::with_hasher(FxBuildHasher));
}

/// Maximum byte length of an attribute name eligible for key interning.
const ATTR_KEY_INTERN_MAX_BYTES: usize = 40;
/// Maximum number of distinct interned attribute names per thread.
const ATTR_KEY_INTERN_MAX_ENTRIES: usize = 4096;

/// Return a shared `Rc<str>` for attribute name `name`, reusing the cached
/// allocation when one exists.  Falls back to a fresh `Rc<str>` for names that
/// are too long or once the table is full (still correct, just not shared).
pub fn intern_attr_key(name: &str) -> Rc<str> {
    if name.len() > ATTR_KEY_INTERN_MAX_BYTES {
        return Rc::from(name);
    }
    ATTR_KEY_INTERN.with(|cache| {
        let mut map = cache.borrow_mut();
        if let Some(k) = map.get(name) {
            return Rc::clone(k);
        }
        let k: Rc<str> = Rc::from(name);
        if map.len() < ATTR_KEY_INTERN_MAX_ENTRIES {
            map.insert(name.into(), Rc::clone(&k));
        }
        k
    })
}
