// Attribute cache semantic policy.
// Semantic policy queried by attribute inline caches. The fast-path domain
// owns cache state and hit execution; this module owns whether a Python
// attribute resolution may be represented by that cache.

enum DescriptorCacheKind {
    Plain,
    Dynamic,
    Slot(pyrust_core::MemberSlotId),
}

fn descriptor_cache_kind(value: &Value) -> DescriptorCacheKind {
    if let Some(info) = pyrust_builtins::member_descriptor::as_member_descriptor_full(value) {
        DescriptorCacheKind::Slot(info.slot_id)
    } else if pyrust_builtins::property::with_property(value, |_| ()).is_some()
        || pyrust_builtins::classmethod::as_class_method_any(value).is_some()
        || pyrust_builtins::classmethod::as_static_method_any(value).is_some()
    {
        DescriptorCacheKind::Dynamic
    } else {
        DescriptorCacheKind::Plain
    }
}

/// Return the `fget` of `class_attr` (`class.<name>`) when it is an exact
/// built-in `property` (not a partial `.setter`/`.getter` accessor) whose getter
/// is a regular Python function and the class defines no `__getattr__`.
fn plain_property_getter(class: &Rc<RefCell<PyClass>>, class_attr: &Value) -> Option<Value> {
    let fget = pyrust_builtins::property::with_property(class_attr, |state| {
        state
            .partial_slot
            .is_none()
            .then(|| Value::clone(&state.fget))
    })??;
    let is_plain_function = matches!(
        fget.kind(),
        ValueKind::UserFunction(function) if matches!(function.kind, UserFunctionKind::Regular)
    );
    if !is_plain_function || lookup_class_attr(class, "__getattr__").is_some() {
        return None;
    }
    Some(fget)
}

/// Classify `class_attr` (`class.<name>`, an MRO entry) as a native
/// `#[getter]` property for the `GetAttr` inline cache (#4015).
///
/// `pyrust_module!` installs each `#[getter]` as an exact built-in `property`
/// whose `fget` is the method descriptor `Cls.prop.__get__`; `io` also wraps
/// the plain `StringIO.closed` / `BytesIO.closed` methods in a `property`.
/// Generic lookup reads either through `get_attr_instance_raw` ->
/// `call_descriptor_get` -> `call_function_expanded` ->
/// `call_builtin_function_value`, which for a `PyInstance` receiver ends in
/// exactly `dispatch([receiver])`, bracketed by `c_call` / `c_return` events
/// while a profiler is set (the hit declines whenever a frame-event hook is
/// armed).  Admitted only when:
///
/// * the property is full (not a `.setter` / `.getter` / `.deleter` partial);
/// * `fget` is a registered method descriptor with no canonical primitive
///   owner whose Python name is `__get__` or not a dunder at all.  That
///   leaves out `call_builtin_function_value`'s `object.*` native-iterator
///   arity adapter, its protocol-dunder adapter, and descriptor-type methods.
///   `DirectNativeMethod::resolve` cannot be reused: it rejects every dunder,
///   `__get__` included, and the names `invoke_class_method` routes to an
///   interpreter adapter, because a `CallMethod` goes through that routing,
///   which a property read never reaches;
/// * the class has no `__getattr__`: an `AttributeError` raised by the getter
///   must fall back to it.  A custom `__getattribute__` was rejected by the
///   caller;
/// * the name is not `__doc__`: `get_attr` turns an `AttributeError` from that
///   read into the class docstring fallback.
///
/// Adding `__getattr__` / `__getattribute__`, or replacing / deleting the
/// property anywhere along the MRO, bumps `mutation_version` / the class
/// epoch; an in-place `property.__init__` is caught by the entry's `fget` slot
/// check.
fn native_property_getter_plan(
    class: &Rc<RefCell<PyClass>>,
    name: &str,
    class_attr: &Value,
) -> Option<ReadAttributeCachePlan> {
    if name == "__doc__" {
        return None;
    }
    let (fget_slot, fget) = pyrust_builtins::property::with_property(class_attr, |state| {
        state
            .partial_slot
            .is_none()
            .then(|| (Rc::downgrade(&state.fget), Value::clone(&state.fget)))
    })??;
    let property = match class_attr.kind() {
        ValueKind::BuiltinObject { state, .. } => Rc::downgrade(state),
        _ => return None,
    };
    let fget_name: &'static str = match fget.kind() {
        ValueKind::BuiltinFunction(fget_name) => fget_name,
        _ => return None,
    };
    let registration = crate::builtin_registry::lookup_registration(fget_name)?;
    let metadata = registration.metadata;
    let python_name = metadata.python_name();
    if metadata.kind != crate::builtin_registry::BuiltinCallableKind::MethodDescriptor
        || metadata.descriptor_owner_tag().is_some()
        || (python_name.starts_with("__") && python_name != "__get__")
        || fget_name.starts_with("object.")
        || is_descriptor_type_registry_name(fget_name)
        || lookup_class_attr(class, "__getattr__").is_some()
    {
        return None;
    }
    Some(ReadAttributeCachePlan::NativeProperty {
        dispatch: registration.dispatch,
        property,
        fget: fget_slot,
    })
}

/// Resolution shape that a `GetAttr` inline cache may safely retain.
pub(crate) enum ReadAttributeCachePlan {
    Uncacheable,
    Instance,
    Slot(pyrust_core::MemberSlotId),
    Class(Value),
    NativeClassMethod(pyrust_builtins::classmethod::NativeClassMethodCachePlan),
    /// Exact built-in `property` with a plain Python-function getter (`fget`),
    /// issue #3382.
    Property(Value),
    /// Exact built-in `property` whose `fget` is a native getter method
    /// descriptor (#4015): a hit runs `dispatch([receiver])` while the
    /// property still holds the `fget` slot observed here.
    NativeProperty {
        /// Registry dispatch entry of the property's native `fget`.
        dispatch: crate::builtin_registry::BuiltinDispatchFn,
        /// The property object's state cell.
        property: std::rc::Weak<RefCell<Box<dyn std::any::Any>>>,
        /// The property's `fget` slot allocation at classification time.
        fget: std::rc::Weak<Value>,
    },
    /// Registered tuple item descriptor reading `instance[index]`.
    TupleItem(usize),
    /// `Cls.name` on a plain-`type` class resolving to a plain value or a
    /// `Regular` Python function, returned by `get_attr_class` unchanged
    /// (#3568).
    ClassObj(Value),
    /// Built-in exception native field (`e.args`, `e.__traceback__`,
    /// `e.errno`, …) that no class attribute shadows (#3915).
    NativeSlot {
        /// Interned native slot key (`info.attr_name` for a materialized
        /// `NativeFieldDomain::Exception` descriptor, or `name` for an
        /// unmaterialized fallback policy).
        key: Rc<str>,
        /// Result while the instance stores no value for the slot.
        unset: crate::bytecode::NativeSlotUnset,
        /// The slot can hold a deferred traceback placeholder, which a hit
        /// must leave to the slow path to materialise.
        may_defer_traceback: bool,
    },
    /// Direct non-dunder attribute read on a native or filesystem `PyModule`
    /// (#4119), guarded by `ModuleMutationState`.
    ModuleAttr {
        provider: pyrust_core::ModuleMutationState,
        version: u64,
        value: Value,
    },
}

/// Resolution shape that a `CallMethod` inline cache may safely retain.
pub(crate) enum ReadMethodCachePlan {
    Uncacheable,
    Class(Value),
    NativeClassMethod(pyrust_builtins::classmethod::NativeClassMethodCachePlan),
    /// `Base.f(o, x)`: a `Regular` Python function reached through a class
    /// object (#3568).
    ClassObjFunction(Value),
}

/// Names `get_attr_class` resolves through virtual `type` attributes, numeric
/// tower descriptors, primitive-owned slot sentinels or fallbacks instead of
/// returning the raw MRO entry.  A class-object cache never serves them.
fn is_virtual_class_attr_name(name: &str) -> bool {
    matches!(
        name,
        "__class__"
            | "__name__"
            | "__qualname__"
            | "__dict__"
            | "__bases__"
            | "__base__"
            | "__mro__"
            | "mro"
            | "__subclasses__"
            | "__annotations__"
            | "__module__"
            | "__doc__"
            | "__hash__"
            | "__repr__"
            | "__str__"
            | "__format__"
            | "__eq__"
            | "__ne__"
            | "__lt__"
            | "__le__"
            | "__gt__"
            | "__ge__"
            | "__call__"
            | "__getattr__"
            | "__getattribute__"
            | "real"
            | "imag"
            | "numerator"
            | "denominator"
            | "conjugate"
    )
}

/// Classify `Cls.name` for the class-object inline cache (#3568).
///
/// Admitted only when `get_attr_class` is the identity on the MRO entry
/// `value`: the metaclass is the built-in `type` (no metaclass `__getattr__`
/// / `__getattribute__` / shadowing data descriptor), the class is an ordinary
/// Python-level class (not a primitive, exception or `OrderedDict` descendant,
/// whose attributes have builtin adapters), and `value` is a `Regular` Python
/// function or a plain value.  Everything that goes through the descriptor
/// protocol on class access (`classmethod`, `staticmethod`, `property`,
/// `cached_property`, `__slots__` members, user `__get__` objects, namedtuple
/// fields) stays on the generic path.
fn class_obj_cache_value(class: &Rc<RefCell<PyClass>>, name: &str, value: Value) -> Option<Value> {
    if is_virtual_class_attr_name(name) {
        return None;
    }
    {
        let borrowed = class.borrow();
        let plain_metaclass = borrowed
            .metatype
            .as_ref()
            .is_none_or(|meta| Rc::ptr_eq(meta, &type_class_singleton()));
        if !plain_metaclass
            || borrowed.canonical_tag.is_some()
            || borrowed.builtin_exception_name.is_some()
        {
            return None;
        }
    }
    if crate::interpreter::is_primitive_class(class)
        || pyrust_builtins::ordered_mapping::owner(class).is_some()
    {
        return None;
    }
    match value.kind() {
        ValueKind::UserFunction(function) if matches!(function.kind, UserFunctionKind::Regular) => {
        }
        ValueKind::UserFunction(_) | ValueKind::BuiltinFunction(_) => return None,
        _ => {}
    }
    if !matches!(descriptor_cache_kind(&value), DescriptorCacheKind::Plain)
        || is_data_descriptor(&value)
        || is_non_data_descriptor(&value)
        || pyrust_builtins::tuple_getter::index_of(&value).is_some()
        || pyrust_builtins::member_descriptor::export_member_descriptor(&value).is_some()
    {
        return None;
    }
    Some(value)
}

/// Classify the result of a completed generic attribute lookup for cache fill.
///
/// This keeps every semantic exclusion in the attribute domain: dynamic
/// descriptors, custom `__getattribute__`, lazy TypeVar fields, deferred
/// tracebacks, and numeric-tower descriptors must always take the regular
/// lookup path. The cache implementation only translates this typed plan into
/// its bytecode-local state.
pub(crate) fn read_attribute_cache_plan(target: &Value, name: &str) -> ReadAttributeCachePlan {
    if matches!(name, "__class__" | "__dict__" | "__new__") {
        return ReadAttributeCachePlan::Uncacheable;
    }

    if let ValueKind::PyClass(class) = target.kind() {
        // A data descriptor on the metaclass wins over the class MRO.  Native
        // classmethod plans are admitted only after the same precedence check
        // as `get_attr_class`, so metaclass monkeypatches cannot be bypassed.
        if metaclass_dunder(class, name).is_some_and(|value| is_data_descriptor(&value)) {
            return ReadAttributeCachePlan::Uncacheable;
        }
        let Some(descriptor) = lookup_class_attr(class, name) else {
            return ReadAttributeCachePlan::Uncacheable;
        };
        if let Some(plan) =
            pyrust_builtins::classmethod::native_class_method_cache_plan(&descriptor, class)
        {
            return ReadAttributeCachePlan::NativeClassMethod(plan);
        }
        return class_obj_cache_value(class, name, descriptor).map_or(
            ReadAttributeCachePlan::Uncacheable,
            ReadAttributeCachePlan::ClassObj,
        );
    }

    if let ValueKind::PyModule(module) = target.kind() {
        // Exclude all dunders (`__spec__`, `__loader__`, `__dict__`,
        // `__annotations__`, `__getattr__`, synthesized module dunders).
        // `spec_pending` on freshly imported native modules is only observed
        // by `__spec__` / `__loader__` / `__dict__` (all dunders), so
        // non-dunder lookups never trigger spec materialization.
        if name.starts_with("__") && name.ends_with("__") {
            return ReadAttributeCachePlan::Uncacheable;
        }
        let borrowed = module.borrow();
        if borrowed.has_deferred_init() || borrowed.live_namespace().is_some() {
            return ReadAttributeCachePlan::Uncacheable;
        }
        let Some(version) = borrowed.mutation_state_ref().cache_version() else {
            return ReadAttributeCachePlan::Uncacheable;
        };
        // Require a live stored/lazy attribute directly in the module's
        // authoritative namespace, excluding PEP 562 `__getattr__`, deletion
        // tombstones, and `types.ModuleType` inherited attributes.
        let Some(value) = borrowed
            .get_attr_value(name)
            .filter(|value| !value.is_unset())
        else {
            return ReadAttributeCachePlan::Uncacheable;
        };
        let provider = borrowed.mutation_state();
        drop(borrowed);
        return ReadAttributeCachePlan::ModuleAttr {
            provider,
            version,
            value,
        };
    }

    let Some(instance) = target.as_py_instance_rc() else {
        return ReadAttributeCachePlan::Uncacheable;
    };
    let instance = instance.borrow();

    if matches!(name, "__bound__" | "__constraints__") && is_typevar_class(&instance.class) {
        return ReadAttributeCachePlan::Uncacheable;
    }
    if matches!(name, "__value__" | "__parameters__") && is_type_alias_class(&instance.class) {
        return ReadAttributeCachePlan::Uncacheable;
    }

    if class_has_custom_getattribute(&instance.class) {
        return ReadAttributeCachePlan::Uncacheable;
    }

    // The class attribute is resolved once for every check below; computing a
    // plan runs no Python code.
    let class_attr = lookup_class_attr(&instance.class, name);

    // Built-in exception native fields (`e.args`, `e.__traceback__`, `e.errno`,
    // …) are exposed either through a class-level `NativeFieldDomain::Exception`
    // descriptor (installed on `BaseException`, `OSError`, `SyntaxError`, …) or
    // through `active_exception_slot_policy` when no class attribute shadows the
    // name (#3915).  In both cases they have data-descriptor precedence over a
    // same-named `__dict__` key, read the instance's name-keyed native slot
    // storage, and fall back to `policy.lookup_default`.  Adding or removing a
    // shadowing attribute on the class or any ancestor bumps `class_version` /
    // `epoch` and invalidates the entry.
    let exception_slot = match class_attr.as_ref() {
        Some(desc) => pyrust_builtins::native_field_descriptor::as_native_field_descriptor(desc)
            .filter(|info| {
                info.domain
                    == pyrust_builtins::native_field_descriptor::NativeFieldDomain::Exception
                    && class_is_builtin_exception_subclass(&instance.class, info.owner_name)
            })
            .and_then(|info| {
                exception_slot_policy(&instance.class, info.attr_name)
                    .map(|policy| (info.attr_name, policy))
            }),
        None => exception_slot_policy(&instance.class, name).map(|policy| (name, policy)),
    };
    if let Some((slot_name, policy)) = exception_slot {
        use crate::bytecode::NativeSlotUnset;
        let unset = match policy.lookup_default(slot_name) {
            Ok(value) if value.is_none() => NativeSlotUnset::None,
            Ok(value) if matches!(value.kind(), ValueKind::Bool(false)) => NativeSlotUnset::False,
            _ => NativeSlotUnset::Miss,
        };
        return ReadAttributeCachePlan::NativeSlot {
            key: pyrust_core::intern_attr_key(slot_name),
            unset,
            may_defer_traceback: policy.materializes_deferred_traceback(),
        };
    }

    // Member cells are not reported by `contains_key()` (which intentionally
    // describes only `__dict__`). Resolve the descriptor first because a
    // visible name is not a physical slot identity.
    if let Some(class_attr) = class_attr.as_ref()
        && let DescriptorCacheKind::Slot(slot_id) = descriptor_cache_kind(class_attr)
        && instance.attrs.get_member_slot(slot_id).is_some()
    {
        return ReadAttributeCachePlan::Slot(slot_id);
    }

    // A tuple item descriptor is a data descriptor (it wins over the instance
    // `__dict__`) whose read never runs Python code.
    if let Some(class_attr) = class_attr.as_ref()
        && let Some(index) = pyrust_builtins::tuple_getter::index_of(class_attr)
    {
        return ReadAttributeCachePlan::TupleItem(index);
    }

    // `property` is a data descriptor, so it wins over the instance `__dict__`
    // and a hit never needs to probe `inst.attrs`.  Only an exact built-in
    // property with a regular Python-function getter or a native getter
    // method descriptor is admitted, and only on classes without a
    // `__getattr__` hook (an `AttributeError` raised by `fget` would otherwise
    // have to fall back to it).
    if !matches!(
        name,
        "real" | "imag" | "numerator" | "denominator" | "__traceback__"
    ) && let Some(class_attr) = class_attr.as_ref()
    {
        if let Some(fget) = plain_property_getter(&instance.class, class_attr) {
            return ReadAttributeCachePlan::Property(fget);
        }
        if let Some(plan) = native_property_getter_plan(&instance.class, name, class_attr) {
            return plan;
        }
    }

    if instance.attrs.contains_key(name) {
        if matches!(
            name,
            "real" | "imag" | "numerator" | "denominator" | "__traceback__"
        ) {
            return ReadAttributeCachePlan::Uncacheable;
        }
        let Some(class_attr) = class_attr else {
            return ReadAttributeCachePlan::Instance;
        };
        return match descriptor_cache_kind(&class_attr) {
            DescriptorCacheKind::Slot(slot_id) => ReadAttributeCachePlan::Slot(slot_id),
            DescriptorCacheKind::Dynamic => ReadAttributeCachePlan::Uncacheable,
            DescriptorCacheKind::Plain if is_data_descriptor(&class_attr) => {
                ReadAttributeCachePlan::Uncacheable
            }
            DescriptorCacheKind::Plain => ReadAttributeCachePlan::Instance,
        };
    }

    let Some(class_attr) = class_attr else {
        return ReadAttributeCachePlan::Uncacheable;
    };
    match descriptor_cache_kind(&class_attr) {
        DescriptorCacheKind::Plain
            if !is_data_descriptor(&class_attr) && !descriptor_defines_get(&class_attr, false) =>
        {
            ReadAttributeCachePlan::Class(class_attr)
        }
        DescriptorCacheKind::Plain
            if matches!(
                class_attr.kind(),
                ValueKind::UserFunction(_) | ValueKind::BuiltinFunction(_)
            ) =>
        {
            ReadAttributeCachePlan::Class(class_attr)
        }
        _ => ReadAttributeCachePlan::Uncacheable,
    }
}

/// Classify a completed method lookup for cache fill.
///
/// Instance method calls may retain only a regular Python function or builtin
/// function reached through the class, with no instance shadow and no custom
/// `__getattribute__`.  On a class target, only the explicit native
/// classmethod plan above is cacheable; ordinary Python descriptor binding
/// continues through generic lookup.
pub(crate) fn read_method_cache_plan(target: &Value, name: &str) -> ReadMethodCachePlan {
    match read_attribute_cache_plan(target, name) {
        ReadAttributeCachePlan::NativeClassMethod(plan) => {
            ReadMethodCachePlan::NativeClassMethod(plan)
        }
        ReadAttributeCachePlan::Class(value)
            if matches!(
                value.kind(),
                ValueKind::UserFunction(function)
                    if matches!(function.kind, UserFunctionKind::Regular)
            ) || matches!(value.kind(), ValueKind::BuiltinFunction(_)) =>
        {
            ReadMethodCachePlan::Class(value)
        }
        ReadAttributeCachePlan::ClassObj(value)
            if matches!(
                value.kind(),
                ValueKind::UserFunction(function)
                    if matches!(function.kind, UserFunctionKind::Regular)
            ) =>
        {
            ReadMethodCachePlan::ClassObjFunction(value)
        }
        _ => ReadMethodCachePlan::Uncacheable,
    }
}

/// Write-cache shape that a completed `SetAttr` may retain.
pub(crate) enum WriteAttributeCachePlan {
    Uncacheable,
    /// Plain instance `__dict__` write (`SetInstanceAttr`).
    Instance(Rc<RefCell<PyClass>>),
    /// `__slots__` `member_descriptor` write (`SetSlotAttr`, issue #3378).
    Slot(Rc<RefCell<PyClass>>, pyrust_core::MemberSlotId),
}

/// Classify a *successfully completed* `SetAttr` for write-cache fill.
///
/// Both shapes require the default `object.__setattr__`.  The slot shape
/// additionally requires that the name resolves, through the class MRO, to a
/// `member_descriptor` whose owner is an ancestor of the instance class: a
/// hit then performs exactly `member_descriptor.__set__` (the receiver check
/// was satisfied by the slow path that preceded the fill; the class pointer,
/// mutation version, and epoch guards keep it true).  `__class__`,
/// `__dict__` and `__weakref__` keep their dedicated validation and are never
/// cached, nor are built-in exception native fields.
pub(crate) fn write_attribute_cache_plan(target: &Value, name: &str) -> WriteAttributeCachePlan {
    if matches!(name, "__class__" | "__dict__" | "__weakref__") {
        return WriteAttributeCachePlan::Uncacheable;
    }
    let Some(instance) = target.as_py_instance_rc() else {
        return WriteAttributeCachePlan::Uncacheable;
    };
    let class = Rc::clone(&instance.borrow().class);
    instance_write_attribute_plan(class, name, false)
}

/// Classify a write of `name` on an instance whose class is exactly `class`,
/// as [`write_attribute_cache_plan`] does for a completed `SetAttr`.
///
/// `via_object_setattr` classifies `object.__setattr__(instance, name, v)`
/// instead of `instance.name = v`: the class's own `__setattr__` is then not
/// consulted (a frozen `@dataclass` `__init__`, issue #3566).  The answer is
/// valid while the class `mutation_version` and the global class epoch
/// stamped by the caller are unchanged.  An `Instance` plan is exactly an
/// instance-`__dict__` insert and a `Slot` plan exactly
/// `member_descriptor.__set__`.
pub(crate) fn instance_write_attribute_plan(
    class: Rc<RefCell<PyClass>>,
    name: &str,
    via_object_setattr: bool,
) -> WriteAttributeCachePlan {
    if matches!(name, "__class__" | "__dict__" | "__weakref__") {
        return WriteAttributeCachePlan::Uncacheable;
    }
    let uses_default_setattr = via_object_setattr
        || lookup_class_attr(&class, "__setattr__").is_none_or(|value| {
            crate::interpreter::value_is_canonical_slot(
                &value,
                crate::interpreter::CanonicalSlot::ObjectSetAttr,
            )
        });
    if !uses_default_setattr {
        return WriteAttributeCachePlan::Uncacheable;
    }
    let class_attr = lookup_class_attr(&class, name);
    if let Some(info) = class_attr
        .as_ref()
        .and_then(pyrust_builtins::member_descriptor::as_member_descriptor_full)
    {
        let owner_applies = info
            .owner
            .as_ref()
            .is_some_and(|owner| class_is_subclass_of(&class, owner));
        return if owner_applies && class.borrow().canonical_tag.is_none() {
            WriteAttributeCachePlan::Slot(class, info.slot_id)
        } else {
            WriteAttributeCachePlan::Uncacheable
        };
    }
    let has_data_descriptor = class_attr.is_some_and(|value| is_data_descriptor(&value));
    let has_slots = class.borrow().slots.is_some();
    let is_object_singleton = Rc::ptr_eq(&class, &object_class_singleton());
    // A built-in exception native field (`args`, `__traceback__`, `errno`,
    // …) is written through its slot policy (tuple coercion, type checks,
    // `__cause__` side effects), so it always takes the slow path.  Any other
    // name on an exception instance is a plain `__dict__` write (#3915).
    let is_exception_slot = active_exception_slot_policy(&class, name).is_some();

    if !has_data_descriptor && !has_slots && !is_object_singleton && !is_exception_slot {
        WriteAttributeCachePlan::Instance(class)
    } else {
        WriteAttributeCachePlan::Uncacheable
    }
}
