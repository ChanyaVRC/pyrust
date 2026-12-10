/// Whether a class-level `__getattribute__` value replaces `object`'s default.
///
/// A Python `def __getattribute__` is a `UserFunction`.  A native module class
/// (`pyrust_module!`) registers its override as a `module.Class.method`
/// builtin (two dots or more), whereas the builtin types' own slot wrappers
/// are `type.method` (`object.__getattribute__`, `list_iterator.__getattribute__`).
///
/// `super.__getattribute__` is the one built-in slot that is not generic
/// attribute access: a Python subclass of `super` (issue #3816) must resolve
/// names through the proxied MRO first, so it counts as an override.
pub(crate) fn is_custom_getattribute(value: &Value) -> bool {
    match value.kind() {
        ValueKind::UserFunction(_) => true,
        ValueKind::BuiltinFunction(name) => {
            name.matches('.').count() >= 2 || name == "super.__getattribute__"
        }
        _ => false,
    }
}

/// One question cached in `PyClass::descriptor_slots_cache`: does a special
/// method resolve along the class's MRO (issue #3816)?
#[derive(Clone, Copy)]
pub(crate) enum ClassSlotQuestion {
    /// `__get__` resolves.
    Get = 1,
    /// `__set__` resolves.
    Set = 1 << 1,
    /// `__delete__` resolves.
    Delete = 1 << 2,
    /// `__getattribute__` resolves to an override ([`is_custom_getattribute`]).
    CustomGetattribute = 1 << 3,
}

/// Answer `question` for `class`, cached on the class.
///
/// Descriptor classification and the custom-`__getattribute__` gate run on
/// every slow-path attribute read, and each answer is an MRO walk that hashes
/// the name once per class.  The answers are kept in
/// `PyClass::descriptor_slots_cache` under the class's `(mutation_version,
/// class epoch)` stamp, like the `__del__` gate: every class attribute write
/// bumps the written class's version and the global epoch, so a matching stamp
/// proves no class along the MRO changed.  Each question is filled lazily (the
/// high nibble marks answered questions), so a stale stamp costs exactly the
/// one walk the uncached check did.
#[inline]
pub(crate) fn class_slot_answer(class: &Rc<RefCell<PyClass>>, question: ClassSlotQuestion) -> bool {
    let flag = question as u8;
    let (known, stamp) = {
        let borrowed = class.borrow();
        let version = borrowed.mutation_version.get();
        let known = match borrowed.descriptor_slots_cache.get() {
            Some((cached_version, cached_epoch, bits))
                if pyrust_core::class_cache_stamp_matches(
                    version,
                    cached_version,
                    cached_epoch,
                ) =>
            {
                if bits & (flag << 4) != 0 {
                    return bits & flag != 0;
                }
                bits
            }
            _ => 0,
        };
        (known, pyrust_core::class_cache_stamp(version))
    };
    class_slot_answer_slow(class, question, known, stamp)
}

#[cold]
#[inline(never)]
fn class_slot_answer_slow(
    class: &Rc<RefCell<PyClass>>,
    question: ClassSlotQuestion,
    known: u8,
    stamp: Option<(u64, u64)>,
) -> bool {
    // The walk runs no Python code, so `stamp` is still the one the answer is
    // derived under.
    let answer = match question {
        ClassSlotQuestion::Get => lookup_class_attr(class, "__get__").is_some(),
        ClassSlotQuestion::Set => lookup_class_attr(class, "__set__").is_some(),
        ClassSlotQuestion::Delete => lookup_class_attr(class, "__delete__").is_some(),
        ClassSlotQuestion::CustomGetattribute => lookup_class_attr(class, "__getattribute__")
            .is_some_and(|value| is_custom_getattribute(&value)),
    };
    if let Some((version, epoch)) = stamp {
        let flag = question as u8;
        let bits = known | (flag << 4) | if answer { flag } else { 0 };
        class
            .borrow()
            .descriptor_slots_cache
            .set(Some((version, epoch, bits)));
    }
    answer
}

/// Whether `class`'s `__getattribute__` replaces `object`'s default, cached
/// on the class ([`class_slot_answer`]).
#[inline]
pub(crate) fn class_has_custom_getattribute(class: &Rc<RefCell<PyClass>>) -> bool {
    class_slot_answer(class, ClassSlotQuestion::CustomGetattribute)
}

/// The native methods a descriptor type's class dictionary binds after
/// `__new__`, in CPython 3.12's `vars(type)` order (issue #3816).
const fn descriptor_type_methods(kind: BuiltinTypeClass) -> &'static [&'static str] {
    match kind {
        BuiltinTypeClass::Property => &[
            "__getattribute__",
            "__get__",
            "__set__",
            "__delete__",
            "__init__",
            "getter",
            "setter",
            "deleter",
            "__set_name__",
        ],
        BuiltinTypeClass::StaticMethod => &["__repr__", "__call__", "__get__", "__init__"],
        BuiltinTypeClass::ClassMethod => &["__repr__", "__get__", "__init__"],
        BuiltinTypeClass::Super => &["__repr__", "__getattribute__", "__get__", "__init__"],
        _ => &[],
    }
}

/// Append a descriptor type's member / getset fields and `__doc__` to its
/// class dictionary (issue #3816).  The field descriptors are what a Python
/// subclass instance resolves `fget`, `__func__`, `__thisclass__`, … through;
/// each reads the instance's native backing.
fn install_descriptor_type_fields(kind: BuiltinTypeClass, class: &Rc<RefCell<PyClass>>) {
    use pyrust_builtins::native_field_descriptor::{NativeFieldKind, native_field_descriptor};
    let owner_name = kind.class_name();
    let member = |attr: &'static str, doc: Option<&'static str>| {
        native_field_descriptor(NativeFieldKind::Member, attr, owner_name, class, doc)
    };
    let getset = |attr: &'static str| {
        native_field_descriptor(NativeFieldKind::Getset, attr, owner_name, class, None)
    };
    let mut fields: Vec<(&'static str, Value)> = Vec::with_capacity(6);
    match kind {
        BuiltinTypeClass::Property => {
            for attr in ["fget", "fset", "fdel", "__doc__"] {
                fields.push((attr, member(attr, None)));
            }
            fields.push(("__isabstractmethod__", getset("__isabstractmethod__")));
        }
        BuiltinTypeClass::StaticMethod | BuiltinTypeClass::ClassMethod => {
            for attr in ["__func__", "__wrapped__"] {
                fields.push((attr, member(attr, None)));
            }
            fields.push(("__isabstractmethod__", getset("__isabstractmethod__")));
            fields.push(("__dict__", getset("__dict__")));
        }
        BuiltinTypeClass::Super => {
            fields.push((
                "__thisclass__",
                member("__thisclass__", Some("the class invoking super()")),
            ));
            fields.push((
                "__self__",
                member(
                    "__self__",
                    Some("the instance invoking super(); may be None"),
                ),
            ));
            fields.push((
                "__self_class__",
                member(
                    "__self_class__",
                    Some("the type of the instance invoking super(); may be None"),
                ),
            ));
        }
        _ => {}
    }
    // `property.__doc__` is a member of the instance layout; the other three
    // types store their docstring in the class dictionary itself.
    if kind != BuiltinTypeClass::Property
        && let Some(doc) = builtin_class_doc(owner_name)
    {
        fields.push(("__doc__", Value::string(doc)));
    }
    let mut borrowed = class.borrow_mut();
    for (name, value) in fields {
        borrowed.attrs.insert(name.to_string(), value);
    }
}

pub(crate) fn lookup_class_attr(class: &Rc<RefCell<PyClass>>, name: &str) -> Option<Value> {
    // Borrow the class to read its own attrs and recurse into the base chain by
    // reference, cloning out only the matched `Value`.  Distinct classes are
    // distinct `RefCell`s, so recursing under the current borrow never
    // conflicts. Avoiding the previous per-node `base`/`extra_bases`
    // `Rc`+`Vec` clones removes the dominant allocation churn on the
    // exception-construction path, where this is called twice per `raise` (for
    // `__new__` and `__init__`).
    let borrowed = class.borrow();
    if let Some(v) = borrowed.attrs.get(name) {
        return Some(v.clone());
    }
    let has_explicit_base = borrowed.base.is_some();
    // Issue #2075: when a class participates in *multiple* inheritance, plain
    // depth-first recursion ("primary base's full ancestry, then the extra
    // bases") is NOT C3: in a diamond `D(B, C)` it descends `D → B → A` and
    // returns `A`'s attribute before ever considering the sibling `C` that
    // overrides it.  CPython resolves attributes by scanning the C3 `__mro__`
    // left-to-right and returning the first class whose *own* dict defines the
    // name.  Switch to that order here whenever this class has extra bases.
    //
    // The fast single-inheritance path below (no `extra_bases`) is left exactly
    // as before: for a linear chain depth-first recursion already equals C3, so
    // ordinary classes and the hot exception-construction path pay nothing.
    if !borrowed.extra_bases.is_empty() {
        // Drop the borrow before computing the MRO (which borrows each class).
        drop(borrowed);
        for cls in c3_linearize_classes(class) {
            if let Some(v) = cls.borrow().attrs.get(name) {
                return Some(v.clone());
            }
        }
        return None;
    }
    if let Some(base) = &borrowed.base
        && let Some(v) = lookup_class_attr(base, name)
    {
        return Some(v);
    }
    // Issue #1378: every class implicitly has `object` as its ultimate ancestor
    // (CPython's invariant).  When the MRO chain terminates (no explicit primary
    // base) and the class is not itself `object`, fall through to the object
    // singleton's attrs.  This mirrors class_is_subclass_of (which returns true
    // for any class when expected is object) and class_mro_items (which appends
    // object at the end of every MRO).
    //
    // Without this fallback, built-in exception classes whose base chain ends at
    // BaseException (base==None) never reached object's attrs — so
    // `hasattr(Exception, '__init_subclass__')` was False.
    //
    // Issue #1537: primitive class singletons (int, str, list, …) now set their
    // `base` to the `object` singleton explicitly, so `has_explicit_base` is
    // true for them and this fallback branch is skipped for them.  The
    // `is_primitive_class` guard is retained as a safety net for any class that
    // might lack an explicit base but still should not fall through to object.
    if !has_explicit_base && !is_primitive_class(class) {
        let obj = object_class_singleton();
        if !Rc::ptr_eq(class, &obj) {
            return lookup_class_attr(&obj, name);
        }
    }
    None
}

/// Return the class whose own attribute dictionary supplies the first MRO
/// definition of `name`.
///
/// This is the provenance counterpart of [`lookup_class_attr`].  Consumers
/// that must distinguish an inherited slot from an explicit assignment of the
/// same descriptor value must inspect the defining class, not parse a
/// `BuiltinFunction`'s presentation/dispatch name.
///
/// Linear inheritance stays allocation-free.  Multiple inheritance follows
/// the same canonical C3 order as [`lookup_class_attr`], including the
/// implicit `object` fallback for classes without an explicit base.
pub(crate) fn lookup_class_attr_owner(
    class: &Rc<RefCell<PyClass>>,
    name: &str,
) -> Option<Rc<RefCell<PyClass>>> {
    let borrowed = class.borrow();
    if borrowed.attrs.contains_key(name) {
        return Some(Rc::clone(class));
    }
    let has_explicit_base = borrowed.base.is_some();
    if !borrowed.extra_bases.is_empty() {
        drop(borrowed);
        return c3_linearize_classes(class)
            .into_iter()
            .find(|owner| owner.borrow().attrs.contains_key(name));
    }
    if let Some(base) = &borrowed.base
        && let Some(owner) = lookup_class_attr_owner(base, name)
    {
        return Some(owner);
    }
    if !has_explicit_base && !is_primitive_class(class) {
        let object = object_class_singleton();
        if !Rc::ptr_eq(class, &object) {
            drop(borrowed);
            return lookup_class_attr_owner(&object, name);
        }
    }
    None
}

/// C3 linearization of `class`, returning the MRO as a `Vec` of class pointers
/// (the same order as `__mro__` / `class_mro_items`), with the `object`
/// singleton appended last.  Unlike `class_mro_items`, this returns class
/// pointers (no `Value` wrapping) and is infallible: it is only ever called on
/// classes that were successfully created (so a consistent linearization was
/// already verified at class-creation time).  Used by `lookup_class_attr` to
/// scan multiple-inheritance bases in C3 order (issue #2075).
///
/// Runs the identical C3 algorithm as `class_mro_items` (which `__mro__` and
/// `mro()` use), so the two always agree on order.  They are kept separate
/// because `class_mro_items` is fallible — it reports a `TypeError` for an
/// inconsistent linearization at class-creation time — whereas this variant is
/// only reached after a class already exists and so never needs to fail.
pub(crate) fn c3_linearize_classes(class: &Rc<RefCell<PyClass>>) -> Vec<Rc<RefCell<PyClass>>> {
    fn linearize(
        c: &Rc<RefCell<PyClass>>,
        obj: &Rc<RefCell<PyClass>>,
        obj_ptr: *const RefCell<PyClass>,
    ) -> Vec<Rc<RefCell<PyClass>>> {
        if Rc::as_ptr(c) == obj_ptr {
            return vec![Rc::clone(obj)];
        }
        let (base, extra_bases) = {
            let b = c.borrow();
            (b.base.clone(), b.extra_bases.clone())
        };
        let mut all_bases: Vec<Rc<RefCell<PyClass>>> = Vec::new();
        if let Some(b) = base {
            all_bases.push(b);
        }
        all_bases.extend(extra_bases);
        if all_bases.is_empty() {
            return vec![Rc::clone(c), Rc::clone(obj)];
        }
        let mut lists: Vec<Vec<Rc<RefCell<PyClass>>>> = all_bases
            .iter()
            .map(|b| linearize(b, obj, obj_ptr))
            .collect();
        lists.push(all_bases);

        let mut result = vec![Rc::clone(c)];
        loop {
            lists.retain(|l| !l.is_empty());
            if lists.is_empty() {
                break;
            }
            let mut chosen: Option<Rc<RefCell<PyClass>>> = None;
            'outer: for list in &lists {
                let head_ptr = Rc::as_ptr(&list[0]);
                for other in &lists {
                    for tail in other.iter().skip(1) {
                        if Rc::as_ptr(tail) == head_ptr {
                            continue 'outer;
                        }
                    }
                }
                chosen = Some(Rc::clone(&list[0]));
                break;
            }
            // No consistent head: fall back to the first remaining head so the
            // scan still terminates.  This cannot happen for a validly-created
            // class (the MRO was checked at creation), but we never panic.
            let chosen = chosen.unwrap_or_else(|| Rc::clone(&lists[0][0]));
            let chosen_ptr = Rc::as_ptr(&chosen);
            result.push(chosen);
            for list in &mut lists {
                if !list.is_empty() && Rc::as_ptr(&list[0]) == chosen_ptr {
                    list.remove(0);
                }
            }
        }
        result
    }

    let obj = object_class_singleton();
    let obj_ptr = Rc::as_ptr(&obj);
    let mro = linearize(class, &obj, obj_ptr);
    debug_assert!(
        mro.last().is_some_and(|c| Rc::as_ptr(c) == obj_ptr),
        "C3 linearization must always place `object` last"
    );
    mro
}

// Thread-local justification:
// (a) Why `thread_local!`: Stores `!Send` `Rc<RefCell<PyClass>>` singletons
//     for `object`, primitive types, and weak `itertools.chain` class
//     generations used across MRO and type-dispatch hot paths.
// (b) Multi-interpreter / multi-threaded impact: Multiple interpreters on one
//     thread share the immutable built-in type objects (and track the latest
//     weak `itertools.chain` import generation); separate threads build
//     independent type singletons with zero synchronization.
pyrust_core::gil_local! {
    static OBJECT_CLASS: Rc<RefCell<PyClass>> = {
        // Issue #1047: object.__init_subclass__ is a no-op classmethod in
        // CPython.  Register the builtin sentinel so that
        // `super().__init_subclass__(**kwargs)` inside user __init_subclass__
        // methods finds it when the MRO walk reaches `object`.
        //
        // Issue #1256: also register the common object dunders so that
        // `hasattr(object, '__str__')` returns True and `super().__str__()`
        // in user classes resolves via MRO to the registered handler.
        let mut attrs: IndexMap<String, Value> = IndexMap::new();
        for dunder in &[
            "__init_subclass__",
            "__subclasshook__",
            "__getattribute__",
            "__setattr__",
            "__delattr__",
            "__str__",
            "__repr__",
            "__eq__",
            "__ne__",
            "__hash__",
            "__init__",
            "__new__",
            "__lt__",
            "__le__",
            "__gt__",
            "__ge__",
            "__format__",
            // Issue #2151: object-protocol methods every object inherits.
            // `obj.__sizeof__()` / `obj.__dir__()` / `obj.__reduce__()` /
            // `obj.__reduce_ex__(p)` resolve here for all values whose class
            // chains to `object`.
            "__sizeof__",
            "__dir__",
            "__reduce__",
            "__reduce_ex__",
            "__getstate__",
        ] {
            if matches!(*dunder, "__init_subclass__" | "__subclasshook__") {
                continue;
            }
            let qualified = registered_builtin_method_name("object", dunder);
            let function = Value::builtin_function(qualified);
            attrs.insert((*dunder).to_string(), function);
        }
        let mut class = PyClass::new("object", "object", None, attrs);
        class.canonical_tag = Some(pyrust_core::CanonicalClassTag::Object);
        let class = Rc::new(RefCell::new(class));
        for (name, qualified) in [
            ("__init_subclass__", "object.__init_subclass__"),
            ("__subclasshook__", "object.__subclasshook__"),
        ] {
            let descriptor = pyrust_builtins::classmethod::native_class_method_descriptor(
                Value::builtin_function(qualified),
                &class,
                name,
            );
            class
                .borrow_mut()
                .attrs
                .insert(name.to_string(), descriptor);
        }
        class
    };

    /// Per-primitive `PyClass` singletons.  Issue #462 — `int`, `str`,
    /// `list`, … are now real `PyClass` values, not `BuiltinFunction(name)`
    /// sentinels.  `type(x)` returns the matching entry here; the names
    /// resolve to these classes via `resolve_builtin`; and `isinstance`
    /// works through the standard `class_is_subclass_of` walk.
    ///
    /// Each class's `__init__` is the existing `BuiltinFunction("<name>")`
    /// constructor (so `int("42")` etc. keep their established behaviour);
    /// the call-site dispatch in `call_class_expanded` recognises primitive
    /// classes and returns the constructor's `Value` directly instead of
    /// wrapping it in a `PyInstance`.
    ///
    /// `bool` chains its `base` to `int`, matching CPython's
    /// `bool.__bases__ == (int,)`.  Storage-variant constraints prevent
    /// subclassing primitives in pyrust today; the migration is purely
    /// metadata + dispatch routing.
    static PRIMITIVE_CLASSES: PrimitiveClasses = build_primitive_classes();

    /// Per-thread metaclass singleton for `type`.  In CPython, `type` is
    /// both a callable and a class — `type(int)` returns `<class 'type'>`,
    /// and `isinstance(int, type)` is True.  Mirrors the `OBJECT_CLASS`
    /// pattern (issue #1312).
    ///
    /// Issue #1537: `type.__bases__ == (object,)` in CPython.  Setting the
    /// explicit base lets `lookup_class_attr` walk to `object` so that
    /// `hasattr(type, '__init_subclass__')` returns True.
    static TYPE_CLASS: Rc<RefCell<PyClass>> = {
        let obj = OBJECT_CLASS.with(Rc::clone);
        // Issue #1385: register type.__new__ and type.__init__ so that
        // `super().__new__(mcs, name, bases, namespace)` and
        // `super().__init__(name, bases, namespace)` inside custom metaclass
        // methods resolve to these builtins instead of falling through to
        // object.__new__ / object.__init__ which reject the extra arguments.
        let mut attrs: IndexMap<String, Value> = IndexMap::with_capacity(34);
        for (method, descriptor) in [
            ("__new__", "type.__new__"),
            ("__repr__", "type.__repr__"),
            ("__call__", "type.__call__"),
            ("__getattribute__", "type.__getattribute__"),
            ("__setattr__", "type.__setattr__"),
            ("__delattr__", "type.__delattr__"),
            ("__init__", "type.__init__"),
            ("__or__", "type.__or__"),
            ("__ror__", "type.__ror__"),
            ("mro", "type.mro"),
            ("__subclasses__", "type.__subclasses__"),
            ("__prepare__", "type.__prepare__"),
            ("__instancecheck__", "type.__instancecheck__"),
            ("__subclasscheck__", "type.__subclasscheck__"),
            ("__dir__", "type.__dir__"),
            ("__sizeof__", "type.__sizeof__"),
        ] {
            attrs.insert(method.to_string(), Value::builtin_function(descriptor));
        }
        // PEP 585: `type` is subscriptable (`type[int]` → `types.GenericAlias`)
        // in CPython 3.9+.  Unlike `list`/`dict`/…, CPython does NOT expose a
        // `__class_getitem__` attribute on `type` (`hasattr(type,
        // '__class_getitem__')` is False and `type.__class_getitem__(int)`
        // raises AttributeError), so no sentinel is registered here.  The
        // `type[int]` subscript is handled directly in `eval_index` by
        // pointer-identity matching the `type` singleton.
        let cls = Rc::new(RefCell::new(PyClass::new(
            "type",
            "type",
            Some(Rc::clone(&obj)),
            attrs,
        )));
        let prepare = pyrust_builtins::classmethod::native_class_method_descriptor(
            Value::builtin_function("type.__prepare__"),
            &cls,
            "__prepare__",
        );
        {
            use pyrust_builtins::native_field_descriptor::{
                NativeFieldDomain, NativeFieldKind, native_field_descriptor_in_domain,
            };
            let members: Vec<(&'static str, Value)> = [
                "__basicsize__",
                "__itemsize__",
                "__flags__",
                "__weakrefoffset__",
                "__base__",
                "__dictoffset__",
            ]
            .into_iter()
            .map(|attr| {
                (
                    attr,
                    native_field_descriptor_in_domain(
                        NativeFieldKind::Member,
                        NativeFieldDomain::Type,
                        attr,
                        "type",
                        &cls,
                        None,
                    ),
                )
            })
            .collect();
            let getsets: Vec<(&'static str, Value)> = [
                "__name__",
                "__qualname__",
                "__bases__",
                "__mro__",
                "__module__",
                "__abstractmethods__",
                "__dict__",
                "__doc__",
                "__text_signature__",
                "__annotations__",
                "__type_params__",
            ]
            .into_iter()
            .map(|attr| {
                (
                    attr,
                    native_field_descriptor_in_domain(
                        NativeFieldKind::Getset,
                        NativeFieldDomain::Type,
                        attr,
                        "type",
                        &cls,
                        None,
                    ),
                )
            })
            .collect();
            let mut borrowed = cls.borrow_mut();
            borrowed.attrs.insert("__prepare__".to_string(), prepare);
            for (attr, descriptor) in members.into_iter().chain(getsets) {
                borrowed.attrs.insert(attr.to_string(), descriptor);
            }
        }
        obj.borrow().subclasses.borrow_mut().push(Rc::downgrade(&cls));
        cls
    };

    /// Per-thread `PyClass` singleton for the `method` type.  In CPython,
    /// `type(instance.method)` returns `<class 'method'>` — a proper class
    /// whose metatype is `type`, so `type(type(c.m)) is type` holds.
    /// Initialized lazily so startup and primitive calls do not allocate it.
    /// Issue #1528 / #3881.
    static METHOD_TYPE: std::cell::OnceCell<Rc<RefCell<PyClass>>> =
        const { std::cell::OnceCell::new() };

    /// Per-thread `PyClass` singleton for the `function` type.  In CPython,
    /// `type(lambda: None)` returns `<class 'function'>` — a proper class
    /// whose metatype is `type`, so `type(type(lambda: None)) is type` holds.
    /// Initialized lazily so startup and primitive calls do not allocate it.
    /// Issue #1528 / #3881.
    static FUNCTION_TYPE: std::cell::OnceCell<Rc<RefCell<PyClass>>> =
        const { std::cell::OnceCell::new() };

    /// Per-thread `PyClass` singleton for the `module` type (`types.ModuleType`
    /// / `type(sys)` — issue #2970).  Constructible via `types.ModuleType(name,
    /// doc=None)` and subclassable (`class Sub(types.ModuleType): ...`).
    /// Initialized lazily so startup and primitive calls do not allocate it.
    static MODULE_TYPE: std::cell::OnceCell<Rc<RefCell<PyClass>>> =
        const { std::cell::OnceCell::new() };

    /// Per-thread `PyClass` singleton for the `range` type.  In CPython,
    /// `range` is a proper class (`type(range(5)) is range`), not a builtin
    /// function.  This singleton lets `type(range(5))` return a real `PyClass`
    /// and enables `issubclass(range, Sequence)` via `extra_bases` registration
    /// in `register_abc_extra_bases`.  Issues #1793, #1800.
    static RANGE_CLASS: Rc<RefCell<PyClass>> = {
        let obj = OBJECT_CLASS.with(Rc::clone);
        // Issue #2399: expose `range`'s slot dunders as type-level attributes,
        // mirroring the SLOT_ATTR registration `build_primitive_classes` does for
        // the other primitives.  `range` is built in its own thread-local (not the
        // primitive-class loop), so the registration is inlined here.  Each name
        // becomes a `BuiltinFunction("range.<dunder>")` sentinel that resolves via
        // `get_attr_class`'s MRO lookup and dispatches through
        // `dispatch_builtin_protocol_dunder` (the `<type>.<method>` call arm).
        let mut attrs: IndexMap<String, Value> = IndexMap::new();
        for (dunder, flags) in builtin_methods::slot_dunder_table("range") {
            if flags & builtin_methods::SLOT_ATTR == 0 {
                continue;
            }
            let qualified = registered_builtin_method_name("range", dunder);
            attrs.insert(dunder.to_string(), Value::builtin_function(qualified));
        }
        for method in ["__reduce__", "count", "index"] {
            let qualified = registered_builtin_method_name("range", method);
            attrs.insert(method.to_string(), Value::builtin_function(qualified));
        }
        let cls = Rc::new(RefCell::new(PyClass::new(
            "range",
            "range",
            Some(Rc::clone(&obj)),
            attrs,
        )));
        {
            use pyrust_builtins::native_field_descriptor::{
                NativeFieldDomain, NativeFieldKind, native_field_descriptor_in_domain,
            };
            let fields: Vec<(&'static str, Value)> = ["start", "stop", "step"]
                .into_iter()
                .map(|attr| {
                    (
                        attr,
                        native_field_descriptor_in_domain(
                            NativeFieldKind::Member,
                            NativeFieldDomain::Range,
                            attr,
                            "range",
                            &cls,
                            None,
                        ),
                    )
                })
                .collect();
            let mut borrowed = cls.borrow_mut();
            for (attr, descriptor) in fields {
                borrowed.attrs.insert(attr.to_string(), descriptor);
            }
        }
        obj.borrow().subclasses.borrow_mut().push(Rc::downgrade(&cls));
        cls
    };

    /// Per-thread `PyClass` singletons for the remaining `builtins` types that
    /// pyrust used to model as `BuiltinFunction(name)` class-tokens: `zip`,
    /// `map`, `filter`, `enumerate`, `slice`, `reversed` (issue #3000).  Same
    /// shape as [`RANGE_CLASS`]: a real class based on `object`, so
    /// `type(zip(...))` reprs as `<class 'zip'>`, `issubclass(type(z), object)`
    /// is True and `type(z).__mro__` resolves.  Indexed by
    /// [`BuiltinTypeClass`]; the constructor for each is wired into
    /// `PRIMITIVE_CLASS_DISPATCH` below so `zip(a, b)` still reaches the
    /// existing registry entry instead of allocating a `PyInstance`.
    static BUILTIN_TYPE_CLASSES: [Rc<RefCell<PyClass>>; BuiltinTypeClass::ALL.len()] = {
        let obj = OBJECT_CLASS.with(Rc::clone);
        BuiltinTypeClass::ALL.map(|kind| {
            let name = kind.class_name();
            let mut attrs = IndexMap::new();
            // CPython permits heap subclasses of these five iterator types.
            // Their inherited allocator keeps the subclass class identity on a
            // PyInstance while delegating state/arity policy to the existing
            // exact built-in constructor; __iter__/__next__ then operate on
            // that retained backing. `slice` deliberately remains
            // non-subclassable, but still exposes its native `__new__` slot.
            let qualified = registered_builtin_method_name(name, "__new__");
            attrs.insert("__new__".to_string(), Value::builtin_function(qualified));
            if kind.is_descriptor_type() {
                // Issue #3816: CPython's slot wrappers and methods, in the
                // order `vars(type)` lists them.  The member / getset fields
                // need the finished class as their `__objclass__` and are
                // appended below.
                for method in descriptor_type_methods(kind) {
                    let qualified = registered_builtin_method_name(name, method);
                    attrs.insert(method.to_string(), Value::builtin_function(qualified));
                }
            } else if kind == BuiltinTypeClass::MemoryView {
                for (dunder, flags) in builtin_methods::slot_dunder_table("memoryview") {
                    if flags & builtin_methods::SLOT_ATTR == 0 {
                        continue;
                    }
                    let qualified = registered_builtin_method_name("memoryview", dunder);
                    attrs.insert(dunder.to_string(), Value::builtin_function(qualified));
                }
                for method in [
                    "__buffer__",
                    "__release_buffer__",
                    "release",
                    "tobytes",
                    "hex",
                    "tolist",
                    "cast",
                    "toreadonly",
                    "__enter__",
                    "__exit__",
                ] {
                    let qualified = registered_builtin_method_name(name, method);
                    attrs.insert(method.to_string(), Value::builtin_function(qualified));
                }
            } else if kind == BuiltinTypeClass::Slice {
                for (dunder, flags) in builtin_methods::slot_dunder_table("slice") {
                    if flags & builtin_methods::SLOT_ATTR == 0 {
                        continue;
                    }
                    let qualified = registered_builtin_method_name("slice", dunder);
                    attrs.insert(dunder.to_string(), Value::builtin_function(qualified));
                }
                for method in ["indices", "__reduce__"] {
                    let qualified = registered_builtin_method_name("slice", method);
                    attrs.insert(method.to_string(), Value::builtin_function(qualified));
                }
            } else {
                for method in ["__iter__", "__next__"] {
                    let qualified = registered_builtin_method_name(name, method);
                    attrs.insert(method.to_string(), Value::builtin_function(qualified));
                }
                if kind == BuiltinTypeClass::Reversed {
                    for method in [
                        "__getattribute__",
                        "__length_hint__",
                        "__reduce__",
                        "__setstate__",
                    ] {
                        let qualified = registered_builtin_method_name(name, method);
                        attrs.insert(method.to_string(), Value::builtin_function(qualified));
                    }
                } else if matches!(
                    kind,
                    BuiltinTypeClass::Enumerate
                        | BuiltinTypeClass::Map
                        | BuiltinTypeClass::Filter
                        | BuiltinTypeClass::Zip
                ) {
                    // Issue #3754: CPython reduces these through their own
                    // `__reduce__` (and `zip` also takes `__setstate__`), so a
                    // Python subclass pickles as itself.
                    let methods: &[&str] = if kind == BuiltinTypeClass::Zip {
                        &["__reduce__", "__setstate__"]
                    } else {
                        &["__reduce__"]
                    };
                    for method in methods {
                        let qualified = registered_builtin_method_name(name, method);
                        attrs.insert(method.to_string(), Value::builtin_function(qualified));
                    }
                }
            }
            let mut class = PyClass::new(name, name, Some(Rc::clone(&obj)), attrs);
            class.builtin_type_tag = Some(kind.tag());
            class.non_subclassable_name = kind.non_subclassable_name();
            let cls = Rc::new(RefCell::new(class));
            if kind == BuiltinTypeClass::Enumerate {
                install_native_class_getitem(&cls);
            }
            if kind.is_descriptor_type() {
                install_descriptor_type_fields(kind, &cls);
            } else if kind == BuiltinTypeClass::MemoryView {
                use pyrust_builtins::native_field_descriptor::native_field_descriptor_in_domain;
                let fields: Vec<(&'static str, Value)> = pyrust_builtins::memoryview::NATIVE_FIELDS
                    .iter()
                    .map(|field| {
                        (
                            field.attr_name,
                            native_field_descriptor_in_domain(
                                field.kind,
                                field.domain,
                                field.attr_name,
                                "memoryview",
                                &cls,
                                field.doc,
                            ),
                        )
                    })
                    .collect();
                let mut borrowed = cls.borrow_mut();
                for (attr, descriptor) in fields {
                    borrowed.attrs.insert(attr.to_string(), descriptor);
                }
            } else if kind == BuiltinTypeClass::Slice {
                use pyrust_builtins::native_field_descriptor::{
                    NativeFieldDomain, NativeFieldKind, native_field_descriptor_in_domain,
                };
                let fields: Vec<(&'static str, Value)> = ["start", "stop", "step"]
                    .into_iter()
                    .map(|attr| {
                        (
                            attr,
                            native_field_descriptor_in_domain(
                                NativeFieldKind::Member,
                                NativeFieldDomain::Slice,
                                attr,
                                "slice",
                                &cls,
                                None,
                            ),
                        )
                    })
                    .collect();
                let mut borrowed = cls.borrow_mut();
                for (attr, descriptor) in fields {
                    borrowed.attrs.insert(attr.to_string(), descriptor);
                }
            }
            obj.borrow().subclasses.borrow_mut().push(Rc::downgrade(&cls));
            cls
        })
    };

    /// Concrete iterator class for `bytearray`. Built-in to `builtins` and
    /// registered in `PRIMITIVE_CLASS_DISPATCH`.
    static BYTEARRAY_ITERATOR_CLASS: Rc<RefCell<PyClass>> =
        build_native_iterator_class(NativeIteratorClass::Bytearray);

    /// Lazy concrete iterator classes for `collections.deque`
    /// (`_deque_iterator`, `_deque_reverse_iterator`). Kept out of
    /// `PRIMITIVE_CLASS_DISPATCH` eager bootstrap so importing nothing from
    /// `collections` allocates neither class nor registers them in
    /// `object.__subclasses__()`.
    static DEQUE_ITERATOR_CLASSES: std::cell::OnceCell<[Rc<RefCell<PyClass>>; 2]> =
        const { std::cell::OnceCell::new() };

    /// Per-thread class singletons for the plain dictionary views (`dict_keys`,
    /// `dict_items`, `dict_values`). They are real built-in classes, but
    /// deliberately have no `builtins` binding and no public constructor.
    static DICT_VIEW_CLASSES: [Rc<RefCell<PyClass>>; 3] = {
        let obj = OBJECT_CLASS.with(Rc::clone);
        let keys = build_dict_view_class(DictViewClass::Keys, Rc::clone(&obj));
        let items = build_dict_view_class(DictViewClass::Items, Rc::clone(&obj));
        let values = build_dict_view_class(DictViewClass::Values, obj);
        [keys, items, values]
    };

    /// Lazy per-thread class singletons for `collections.OrderedDict` views
    /// (`odict_keys`, `odict_items`, `odict_values`). Kept out of
    /// `PRIMITIVE_CLASS_DISPATCH` eager bootstrap until an `OrderedDict` view
    /// or `odict_*` class is actually accessed.
    static ODICT_VIEW_CLASSES: std::cell::OnceCell<[Rc<RefCell<PyClass>>; 3]> =
        const { std::cell::OnceCell::new() };

    /// Per-thread `PyClass` singleton for the `types.GenericAlias` type — the
    /// type of `list[int]`, `dict[str, int]`, etc. (PEP 585).  In CPython 3.12
    /// `type(list[int])` is `<class 'types.GenericAlias'>`, with
    /// `__name__ == "GenericAlias"`, `__qualname__ == "GenericAlias"`, and
    /// `__module__ == "types"`.  Issue #2733: previously `type(list[int])`
    /// returned a `BuiltinFunction("types.GenericAlias")` sentinel, so the repr
    /// read `<built-in function types.GenericAlias>` and `__module__` raised
    /// `AttributeError`.  `__module__` is stored as a dict attribute so the
    /// PyClass repr in `pyrust-core` renders the `types.` qualifier.
    static GENERIC_ALIAS_CLASS: Rc<RefCell<PyClass>> = {
        let obj = OBJECT_CLASS.with(Rc::clone);
        let mut attrs: IndexMap<String, Value> = IndexMap::new();
        attrs.insert("__module__".to_string(), Value::string("types"));
        // Issue #2733: `type(list[int]).__doc__` is the GenericAlias docstring
        // in CPython 3.12 (not the origin's docstring and not AttributeError).
        // The singleton is not in `env.rs::is_builtin_class`, so without an
        // explicit `__doc__` attr the class attribute lookup misses and raises
        // AttributeError; store it on the class to match CPython.
        attrs.insert(
            "__doc__".to_string(),
            Value::string(
                "Represent a PEP 585 generic type\n\nE.g. for t = list[int], \
                 t.__origin__ is list and t.__args__ is (int,).",
            ),
        );
        for (method, descriptor) in [
            ("__new__", "types.GenericAlias.__new__"),
            ("__repr__", "types.GenericAlias.__repr__"),
            ("__hash__", "types.GenericAlias.__hash__"),
            ("__call__", "types.GenericAlias.__call__"),
            ("__getattribute__", "types.GenericAlias.__getattribute__"),
            ("__lt__", "types.GenericAlias.__lt__"),
            ("__le__", "types.GenericAlias.__le__"),
            ("__eq__", "types.GenericAlias.__eq__"),
            ("__ne__", "types.GenericAlias.__ne__"),
            ("__gt__", "types.GenericAlias.__gt__"),
            ("__ge__", "types.GenericAlias.__ge__"),
            ("__iter__", "types.GenericAlias.__iter__"),
            ("__or__", "types.GenericAlias.__or__"),
            ("__ror__", "types.GenericAlias.__ror__"),
            ("__getitem__", "types.GenericAlias.__getitem__"),
            ("__mro_entries__", "types.GenericAlias.__mro_entries__"),
            ("__instancecheck__", "types.GenericAlias.__instancecheck__"),
            ("__subclasscheck__", "types.GenericAlias.__subclasscheck__"),
            ("__reduce__", "types.GenericAlias.__reduce__"),
            ("__dir__", "types.GenericAlias.__dir__"),
        ] {
            attrs.insert(method.to_string(), Value::builtin_function(descriptor));
        }
        let mut class = PyClass::new(
            "GenericAlias",
            "GenericAlias",
            Some(Rc::clone(&obj)),
            attrs,
        );
        class.canonical_tag = Some(pyrust_core::CanonicalClassTag::GenericAlias);
        let cls = Rc::new(RefCell::new(class));
        {
            use pyrust_builtins::native_field_descriptor::native_field_descriptor_in_domain;
            let fields: Vec<(&'static str, Value)> = pyrust_builtins::generic_alias::NATIVE_FIELDS
                .iter()
                .map(|field| {
                    (
                        field.attr_name,
                        native_field_descriptor_in_domain(
                            field.kind,
                            field.domain,
                            field.attr_name,
                            pyrust_builtins::generic_alias::TYPE_NAME,
                            &cls,
                            field.doc,
                        ),
                    )
                })
                .collect();
            let mut borrowed = cls.borrow_mut();
            for (attr, descriptor) in fields {
                borrowed.attrs.insert(attr.to_string(), descriptor);
            }
        }
        obj.borrow().subclasses.borrow_mut().push(Rc::downgrade(&cls));
        cls
    };

    /// O(1) dispatch table for primitive classes (#462 perf): maps the
    /// `Rc<RefCell<PyClass>>` identity (by raw pointer) to the registry's
    /// `BuiltinDispatchFn` for the corresponding constructor.  Populated
    /// once per thread alongside `PRIMITIVE_CLASSES`; lazy classes
    /// (`module`, `odict_*`, `_deque_*`) insert themselves into this table
    /// only when materialized (or are picked up via non-initializing `.get()`
    /// if materialized before this table).
    ///
    /// Hot path: `call_function_expanded`'s `ValueKind::PyClass(class)`
    /// arm looks up `Rc::as_ptr(class)` here; on hit it dispatches
    /// directly to the registry fn, skipping `call_class_expanded`'s
    /// PyInstance allocation + `lookup_class_attr("__init__")` walk +
    /// recursive `call_function_expanded` step.  The lookup is one
    /// `HashMap::get` + a fn pointer call.
    ///
    /// Hashed with `pyrust_core::PyHasher` rather than the stdlib default: the key is a
    /// raw pointer to an interpreter-owned singleton, so SipHash's
    /// DoS-resistance buys nothing while costing more than the probe it
    /// guards.  Under the default hasher this lookup measured ~12 ns, which
    /// showed up as a 1.1-1.3x regression on constructor-heavy loops the
    /// moment #3000 moved `zip` / `map` / `filter` / `enumerate` / `slice` /
    /// `reversed` onto this table.
    static PRIMITIVE_CLASS_DISPATCH: std::cell::OnceCell<
        std::cell::RefCell<
            std::collections::HashMap<
                *const std::cell::RefCell<PyClass>,
                crate::builtin_registry::BuiltinDispatchFn,
                pyrust_core::PyHasher,
            >,
        >,
    > = const { std::cell::OnceCell::new() };

    /// The newest imported `itertools.chain` class generation.
    ///
    /// Iterator states snapshot an Rc at construction. Re-importing
    /// `itertools` therefore updates the factory generation without changing
    /// the type of any already-created iterator. The registry itself is weak:
    /// it must not keep an otherwise-unreachable module generation alive.
    static ITERTOOLS_CHAIN_CLASS: RefCell<Option<std::rc::Weak<RefCell<PyClass>>>> =
        const { RefCell::new(None) };
}

type PrimitiveClassDispatchMap = std::collections::HashMap<
    *const std::cell::RefCell<PyClass>,
    crate::builtin_registry::BuiltinDispatchFn,
    pyrust_core::PyHasher,
>;

#[cold]
#[inline(never)]
fn build_method_type() -> Rc<RefCell<PyClass>> {
    let obj = OBJECT_CLASS.with(Rc::clone);
    let mut attrs: IndexMap<String, Value> = IndexMap::with_capacity(18);
    for (method, descriptor) in [
        ("__new__", "method.__new__"),
        ("__repr__", "method.__repr__"),
        ("__hash__", "method.__hash__"),
        ("__call__", "method.__call__"),
        ("__getattribute__", "method.__getattribute__"),
        ("__setattr__", "method.__setattr__"),
        ("__delattr__", "method.__delattr__"),
        ("__lt__", "method.__lt__"),
        ("__le__", "method.__le__"),
        ("__eq__", "method.__eq__"),
        ("__ne__", "method.__ne__"),
        ("__gt__", "method.__gt__"),
        ("__ge__", "method.__ge__"),
        ("__reduce__", "method.__reduce__"),
    ] {
        attrs.insert(method.to_string(), Value::builtin_function(descriptor));
    }
    let mut class = PyClass::new("method", "method", Some(Rc::clone(&obj)), attrs);
    class.non_subclassable_name = Some("method");
    let cls = Rc::new(RefCell::new(class));
    {
        use pyrust_builtins::native_field_descriptor::{
            NativeFieldDomain, NativeFieldKind, native_field_descriptor_in_domain,
        };
        let fields = [
            (
                "__func__",
                native_field_descriptor_in_domain(
                    NativeFieldKind::Member,
                    NativeFieldDomain::Method,
                    "__func__",
                    "method",
                    &cls,
                    Some("the function (or other callable) implementing a method"),
                ),
            ),
            (
                "__self__",
                native_field_descriptor_in_domain(
                    NativeFieldKind::Member,
                    NativeFieldDomain::Method,
                    "__self__",
                    "method",
                    &cls,
                    Some("the instance to which a method is bound"),
                ),
            ),
            (
                "__doc__",
                native_field_descriptor_in_domain(
                    NativeFieldKind::Getset,
                    NativeFieldDomain::Method,
                    "__doc__",
                    "method",
                    &cls,
                    None,
                ),
            ),
        ];
        let mut borrowed = cls.borrow_mut();
        for (attr, descriptor) in fields {
            borrowed.attrs.insert(attr.to_string(), descriptor);
        }
    }
    obj.borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&cls));
    register_lazy_class_dispatch(
        &cls,
        method_type_ctor as crate::builtin_registry::BuiltinDispatchFn,
    );
    cls
}

#[cold]
#[inline(never)]
fn build_function_type() -> Rc<RefCell<PyClass>> {
    let obj = OBJECT_CLASS.with(Rc::clone);
    let mut attrs: IndexMap<String, Value> = IndexMap::with_capacity(18);
    for (method, descriptor) in [
        ("__new__", "function.__new__"),
        ("__repr__", "function.__repr__"),
        ("__call__", "function.__call__"),
        ("__get__", "function.__get__"),
    ] {
        attrs.insert(method.to_string(), Value::builtin_function(descriptor));
    }
    let mut class = PyClass::new("function", "function", Some(Rc::clone(&obj)), attrs);
    class.non_subclassable_name = Some("function");
    let cls = Rc::new(RefCell::new(class));
    {
        use pyrust_builtins::native_field_descriptor::{
            NativeFieldDomain, NativeFieldKind, native_field_descriptor_in_domain,
        };
        let members: Vec<(&'static str, Value)> = [
            "__doc__",
            "__globals__",
            "__module__",
            "__closure__",
            "__builtins__",
        ]
        .into_iter()
        .map(|attr| {
            (
                attr,
                native_field_descriptor_in_domain(
                    NativeFieldKind::Member,
                    NativeFieldDomain::Function,
                    attr,
                    "function",
                    &cls,
                    None,
                ),
            )
        })
        .collect();
        let getsets: Vec<(&'static str, Value)> = [
            "__code__",
            "__defaults__",
            "__kwdefaults__",
            "__annotations__",
            "__type_params__",
            "__dict__",
            "__name__",
            "__qualname__",
        ]
        .into_iter()
        .map(|attr| {
            (
                attr,
                native_field_descriptor_in_domain(
                    NativeFieldKind::Getset,
                    NativeFieldDomain::Function,
                    attr,
                    "function",
                    &cls,
                    None,
                ),
            )
        })
        .collect();
        let mut borrowed = cls.borrow_mut();
        for (attr, descriptor) in members.into_iter().chain(getsets) {
            borrowed.attrs.insert(attr.to_string(), descriptor);
        }
    }
    obj.borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&cls));
    register_lazy_class_dispatch(
        &cls,
        function_type_ctor as crate::builtin_registry::BuiltinDispatchFn,
    );
    cls
}

#[cold]
#[inline(never)]
fn build_module_type() -> Rc<RefCell<PyClass>> {
    let obj = OBJECT_CLASS.with(Rc::clone);
    let mut attrs: IndexMap<String, Value> = IndexMap::new();
    attrs.insert(
        "__init__".to_string(),
        Value::builtin_function("module.__init__"),
    );
    attrs.insert(
        "__repr__".to_string(),
        Value::builtin_function("module.__repr__"),
    );
    attrs.insert(
        "__dir__".to_string(),
        Value::builtin_function("module.__dir__"),
    );
    attrs.insert(
        "__doc__".to_string(),
        Value::string(
            "Create a module object.\n\nThe name must be a string; the optional doc argument can have any type.",
        ),
    );
    let cls = Rc::new(RefCell::new(PyClass::new(
        "module",
        "module",
        Some(Rc::clone(&obj)),
        attrs,
    )));
    {
        use pyrust_builtins::native_field_descriptor::{
            NativeFieldDomain, NativeFieldKind, native_field_descriptor_in_domain,
        };
        let dict_desc = native_field_descriptor_in_domain(
            NativeFieldKind::Member,
            NativeFieldDomain::Module,
            "__dict__",
            "module",
            &cls,
            None,
        );
        let annotations_desc = native_field_descriptor_in_domain(
            NativeFieldKind::Getset,
            NativeFieldDomain::Module,
            "__annotations__",
            "module",
            &cls,
            None,
        );
        let mut borrowed = cls.borrow_mut();
        borrowed.attrs.insert("__dict__".to_string(), dict_desc);
        borrowed
            .attrs
            .insert("__annotations__".to_string(), annotations_desc);
    }
    obj.borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&cls));
    register_lazy_class_dispatch(
        &cls,
        module_ctor as crate::builtin_registry::BuiltinDispatchFn,
    );
    cls
}

#[cold]
#[inline(never)]
fn build_native_iterator_class(kind: NativeIteratorClass) -> Rc<RefCell<PyClass>> {
    let obj = OBJECT_CLASS.with(Rc::clone);
    // CPython's class dictionary order: `__new__`, the slot wrappers, the
    // `tp_methods`, then `__doc__` and (for a dotted `tp_name`) `__module__`.
    let mut attrs = IndexMap::new();
    if matches!(
        kind,
        NativeIteratorClass::Deque | NativeIteratorClass::DequeReverse
    ) {
        let qualified = registered_builtin_method_name(kind.full_type_name(), "__new__");
        attrs.insert("__new__".to_string(), Value::builtin_function(qualified));
    }
    for method in kind.class_methods() {
        let qualified = registered_builtin_method_name(kind.full_type_name(), method);
        attrs.insert(method.to_string(), Value::builtin_function(qualified));
    }
    attrs.insert("__doc__".to_string(), Value::none());
    if kind.module() != "builtins" {
        attrs.insert("__module__".to_string(), Value::string(kind.module()));
    }
    let mut class = PyClass::new(
        kind.class_name(),
        kind.class_name(),
        Some(Rc::clone(&obj)),
        attrs,
    );
    // The refusal names the full `tp_name` (`collections._deque_iterator`).
    class.non_subclassable_name = Some(kind.full_type_name());
    let class = Rc::new(RefCell::new(class));
    obj.borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&class));
    class
}

#[cold]
#[inline(never)]
fn build_deque_iterator_classes() -> [Rc<RefCell<PyClass>>; 2] {
    let forward = build_native_iterator_class(NativeIteratorClass::Deque);
    let reverse = build_native_iterator_class(NativeIteratorClass::DequeReverse);
    register_lazy_class_dispatch(
        &forward,
        deque_iterator_ctor as crate::builtin_registry::BuiltinDispatchFn,
    );
    register_lazy_class_dispatch(
        &reverse,
        deque_reverse_iterator_ctor as crate::builtin_registry::BuiltinDispatchFn,
    );
    [forward, reverse]
}

#[cold]
#[inline(never)]
fn build_dict_view_class(kind: DictViewClass, base: Rc<RefCell<PyClass>>) -> Rc<RefCell<PyClass>> {
    let name = kind.class_name();
    let mut attrs = IndexMap::new();
    if kind.is_ordered() {
        for method in ["__iter__", "__reversed__"] {
            let qualified = registered_builtin_method_name(name, method);
            attrs.insert(method.to_string(), Value::builtin_function(qualified));
        }
    } else {
        for (dunder, flags) in builtin_methods::slot_dunder_table(name) {
            if flags & builtin_methods::SLOT_ATTR == 0 {
                continue;
            }
            let qualified = registered_builtin_method_name(name, dunder);
            attrs.insert(dunder.to_string(), Value::builtin_function(qualified));
        }
        if kind.is_set_like() {
            let qualified = registered_builtin_method_name(name, "isdisjoint");
            attrs.insert("isdisjoint".to_string(), Value::builtin_function(qualified));
            attrs.insert("__hash__".to_string(), Value::none());
        }
    }
    attrs.insert("__doc__".to_string(), Value::none());

    let mut class = PyClass::new(name, name, Some(Rc::clone(&base)), attrs);
    class.non_subclassable_name = Some(name);
    let class = Rc::new(RefCell::new(class));
    base.borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&class));
    if !kind.is_ordered() {
        let mapping = pyrust_builtins::numeric_attrs_descriptor::dict_view_mapping_descriptor(
            &class,
            kind.view_kind(),
        );
        class
            .borrow_mut()
            .attrs
            .insert("mapping".to_string(), mapping);
    }
    class
}

#[cold]
#[inline(never)]
fn build_odict_view_classes() -> [Rc<RefCell<PyClass>>; 3] {
    let [keys, items, values] = DICT_VIEW_CLASSES.with(|classes| {
        [
            Rc::clone(&classes[0]),
            Rc::clone(&classes[1]),
            Rc::clone(&classes[2]),
        ]
    });
    let ordered_keys = build_dict_view_class(DictViewClass::OrderedKeys, keys);
    let ordered_items = build_dict_view_class(DictViewClass::OrderedItems, items);
    let ordered_values = build_dict_view_class(DictViewClass::OrderedValues, values);
    register_lazy_class_dispatch(
        &ordered_keys,
        odict_keys_ctor as crate::builtin_registry::BuiltinDispatchFn,
    );
    register_lazy_class_dispatch(
        &ordered_items,
        odict_items_ctor as crate::builtin_registry::BuiltinDispatchFn,
    );
    register_lazy_class_dispatch(
        &ordered_values,
        odict_values_ctor as crate::builtin_registry::BuiltinDispatchFn,
    );
    [ordered_keys, ordered_items, ordered_values]
}

fn register_lazy_class_dispatch(
    class: &Rc<RefCell<PyClass>>,
    dispatch: crate::builtin_registry::BuiltinDispatchFn,
) {
    // Only update `PRIMITIVE_CLASS_DISPATCH` if it was already built; if not,
    // `build_primitive_class_dispatch` will pick up this already-initialized
    // `OnceCell` when it runs.
    PRIMITIVE_CLASS_DISPATCH.with(|cell| {
        if let Some(map) = cell.get() {
            map.borrow_mut().insert(Rc::as_ptr(class), dispatch);
        }
    });
}

#[cold]
#[inline(never)]
fn build_primitive_class_dispatch() -> std::cell::RefCell<PrimitiveClassDispatchMap> {
    let cell = std::cell::RefCell::new(std::collections::HashMap::with_capacity_and_hasher(
        32,
        pyrust_core::PyHasher::default(),
    ));
    PRIMITIVE_CLASSES.with(|c| {
        let mut m = cell.borrow_mut();
        for (class, name) in [
            (&c.bool_class, "bool"),
            (&c.bytearray_class, "bytearray"),
            (&c.bytes_class, "bytes"),
            (&c.complex_class, "complex"),
            (&c.dict_class, "dict"),
            (&c.float_class, "float"),
            (&c.frozenset_class, "frozenset"),
            (&c.int_class, "int"),
            (&c.list_class, "list"),
            (&c.set_class, "set"),
            (&c.str_class, "str"),
            (&c.tuple_class, "tuple"),
        ] {
            if let Some(dispatch) = crate::builtin_registry::lookup(name) {
                m.insert(Rc::as_ptr(class), dispatch);
            }
        }
        // Issue #1451: NoneType, NotImplementedType, and ellipsis were
        // added to PrimitiveClasses by #1403 but not registered here,
        // causing calls like `type(None)()` to fall through to
        // `call_class_expanded` which allocated a bogus PyInstance.
        // CPython 3.12: zero-arg call returns the singleton; any
        // arguments raise TypeError "<TypeName> takes no arguments".
        m.insert(
            Rc::as_ptr(&c.none_class),
            none_ctor as crate::builtin_registry::BuiltinDispatchFn,
        );
        m.insert(
            Rc::as_ptr(&c.notimplemented_class),
            notimplemented_ctor as crate::builtin_registry::BuiltinDispatchFn,
        );
        m.insert(
            Rc::as_ptr(&c.ellipsis_class),
            ellipsis_ctor as crate::builtin_registry::BuiltinDispatchFn,
        );
    });
    // `type` metaclass: every `PyClass` value is an instance of `type`
    // in CPython.  Register the TYPE_CLASS singleton here so that
    // calling `type(x)` dispatches to the existing "type" registry entry
    // without going through `call_class_expanded` (issue #1312).
    TYPE_CLASS.with(|t| {
        if let Some(dispatch) = crate::builtin_registry::lookup("type") {
            cell.borrow_mut().insert(Rc::as_ptr(t), dispatch);
        }
    });
    // Issues #1793, #1800: `range` is a proper class in CPython, so
    // `range(1, 10)` is a constructor call on the range class.  Register
    // it so `call_function_expanded`'s PyClass arm dispatches to the
    // existing "range" registry fn instead of falling through to
    // `call_class_expanded` which would allocate a bogus PyInstance.
    RANGE_CLASS.with(|r| {
        if let Some(dispatch) = crate::builtin_registry::lookup("range") {
            cell.borrow_mut().insert(Rc::as_ptr(r), dispatch);
        }
    });
    // Issue #3000: `zip` / `map` / `filter` / `enumerate` / `slice` /
    // `reversed` are classes too, so `zip(a, b)` is a constructor call.
    // Register each singleton against its existing registry entry, exactly
    // as `range` above, so the call never reaches `call_class_expanded`.
    BUILTIN_TYPE_CLASSES.with(|classes| {
        for (kind, class) in BuiltinTypeClass::ALL.iter().zip(classes) {
            if let Some(dispatch) = crate::builtin_registry::lookup(kind.class_name()) {
                cell.borrow_mut().insert(Rc::as_ptr(class), dispatch);
            }
        }
    });
    DICT_VIEW_CLASSES.with(|classes| {
        for (kind, class) in DictViewClass::PLAIN.iter().zip(classes) {
            let dispatch: crate::builtin_registry::BuiltinDispatchFn = match kind {
                DictViewClass::Keys => dict_keys_ctor,
                DictViewClass::Items => dict_items_ctor,
                DictViewClass::Values => dict_values_ctor,
                _ => unreachable!("plain dict view classes only"),
            };
            cell.borrow_mut().insert(Rc::as_ptr(class), dispatch);
        }
    });
    BYTEARRAY_ITERATOR_CLASS.with(|class| {
        cell.borrow_mut().insert(
            Rc::as_ptr(class),
            bytearray_iterator_ctor as crate::builtin_registry::BuiltinDispatchFn,
        );
    });
    // Pick up any lazy singletons that were already materialized before the
    // first primitive constructor call, without initializing un-used ones.
    // M35 (#3763): `types.FunctionType(code, globals, ...)` and
    // `types.MethodType(function, instance)` construct real objects.
    FUNCTION_TYPE.with(|f| {
        if let Some(class) = f.get() {
            cell.borrow_mut().insert(
                Rc::as_ptr(class),
                function_type_ctor as crate::builtin_registry::BuiltinDispatchFn,
            );
        }
    });
    METHOD_TYPE.with(|m| {
        if let Some(class) = m.get() {
            cell.borrow_mut().insert(
                Rc::as_ptr(class),
                method_type_ctor as crate::builtin_registry::BuiltinDispatchFn,
            );
        }
    });
    MODULE_TYPE.with(|m| {
        if let Some(module) = m.get() {
            cell.borrow_mut().insert(
                Rc::as_ptr(module),
                module_ctor as crate::builtin_registry::BuiltinDispatchFn,
            );
        }
    });
    ODICT_VIEW_CLASSES.with(|odict| {
        if let Some(classes) = odict.get() {
            for (kind, class) in DictViewClass::ORDERED.iter().zip(classes) {
                let dispatch: crate::builtin_registry::BuiltinDispatchFn = match kind {
                    DictViewClass::OrderedKeys => odict_keys_ctor,
                    DictViewClass::OrderedItems => odict_items_ctor,
                    DictViewClass::OrderedValues => odict_values_ctor,
                    _ => unreachable!("ordered dict view classes only"),
                };
                cell.borrow_mut().insert(Rc::as_ptr(class), dispatch);
            }
        }
    });
    // Issue #3753: opaque runtime type classes (`builtin_function_or_method`,
    // `generator`, `types.UnionType`, …) built before this table.
    for_each_materialized_opaque_type(|class, dispatch| {
        cell.borrow_mut().insert(Rc::as_ptr(class), dispatch);
    });
    // Issue #3852: `builtins` iterator types built before this table.
    for_each_materialized_builtin_iterator_type(|class, dispatch| {
        cell.borrow_mut().insert(Rc::as_ptr(class), dispatch);
    });
    DEQUE_ITERATOR_CLASSES.with(|deque| {
        if let Some(classes) = deque.get() {
            for (kind, class) in NativeIteratorClass::DEQUE.iter().zip(classes) {
                let dispatch: crate::builtin_registry::BuiltinDispatchFn = match kind {
                    NativeIteratorClass::Deque => deque_iterator_ctor,
                    NativeIteratorClass::DequeReverse => deque_reverse_iterator_ctor,
                    _ => unreachable!("deque iterator classes only"),
                };
                cell.borrow_mut().insert(Rc::as_ptr(class), dispatch);
            }
        }
    });
    cell
}

#[cfg(test)]
pub(crate) fn lazy_class_singletons_initialized() -> (bool, bool, bool) {
    (
        ODICT_VIEW_CLASSES.with(|cell| cell.get().is_some()),
        DEQUE_ITERATOR_CLASSES.with(|cell| cell.get().is_some()),
        MODULE_TYPE.with(|cell| cell.get().is_some()),
    )
}

/// Record the newest imported `itertools.chain` class generation.
pub(crate) fn set_itertools_chain_class(class: Rc<RefCell<PyClass>>) {
    ITERTOOLS_CHAIN_CLASS.with(|c| {
        *c.borrow_mut() = Some(Rc::downgrade(&class));
    });
}

/// The newest `itertools.chain` class, if the module has been imported.
pub(crate) fn itertools_chain_class() -> Option<Rc<RefCell<PyClass>>> {
    ITERTOOLS_CHAIN_CLASS.with(|c| c.borrow().as_ref().and_then(std::rc::Weak::upgrade))
}
