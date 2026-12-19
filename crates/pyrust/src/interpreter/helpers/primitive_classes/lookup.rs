/// Returns the singleton `method` class.  In CPython, `type(instance.method)`
/// returns `<class 'method'>` and `type(type(c.m)) is type` holds because
/// `method` is a proper `PyClass` (not a `BuiltinFunction` sentinel).
/// Issue #1528.
pub(crate) fn method_type_singleton() -> Rc<RefCell<PyClass>> {
    METHOD_TYPE.with(|cell| Rc::clone(cell.get_or_init(build_method_type)))
}

/// Returns the singleton `function` class.  In CPython, `type(lambda: None)`
/// returns `<class 'function'>` and `type(type(lambda: None)) is type` holds.
/// Issue #1528.
pub(crate) fn function_type_singleton() -> Rc<RefCell<PyClass>> {
    FUNCTION_TYPE.with(|cell| Rc::clone(cell.get_or_init(build_function_type)))
}

/// Returns the singleton `module` class (`types.ModuleType` / `type(sys)` —
/// issue #2970).
pub(crate) fn module_type_singleton() -> Rc<RefCell<PyClass>> {
    MODULE_TYPE.with(|cell| Rc::clone(cell.get_or_init(build_module_type)))
}

/// Non-initializing check for whether `class` is the `module` singleton.
#[inline]
pub(crate) fn is_module_type_class(class: &Rc<RefCell<PyClass>>) -> bool {
    let ptr = Rc::as_ptr(class);
    MODULE_TYPE.with(|cell| cell.get().is_some_and(|module| ptr == Rc::as_ptr(module)))
}

/// Returns the singleton `range` class.  In CPython, `range` is a proper
/// type (`type(range(5)) is range`), not a builtin function.  This singleton
/// is registered in `PRIMITIVE_CLASS_DISPATCH` so that calling
/// `range(start, stop)` still dispatches to the existing registry fn, and
/// is linked into ABC `extra_bases` so `issubclass(range, Sequence)` works.
/// Issues #1793, #1800.
pub(crate) fn range_class_singleton() -> Rc<RefCell<PyClass>> {
    RANGE_CLASS.with(Rc::clone)
}

/// Returns the singleton `types.GenericAlias` class.  In CPython 3.12,
/// `type(list[int])` is `<class 'types.GenericAlias'>` — a proper class with
/// `__name__ == "GenericAlias"` and `__module__ == "types"`, so
/// `type(type(list[int])) is type` holds.  Issue #2733.
pub(crate) fn generic_alias_class_singleton() -> Rc<RefCell<PyClass>> {
    GENERIC_ALIAS_CLASS.with(Rc::clone)
}

/// Returns this thread's singleton for one of the `builtins` types that own no
/// primitive storage variant (`zip`, `map`, `filter`, `enumerate`, `slice`,
/// `reversed`), or `None` for any other name.  Issue #3000.
pub(crate) fn builtin_type_class_by_name(name: &str) -> Option<Rc<RefCell<PyClass>>> {
    BuiltinTypeClass::ALL
        .into_iter()
        .find(|kind| kind.class_name() == name)
        .map(BuiltinTypeClass::singleton)
}

/// Resolve one of the six hidden dictionary-view class names for descriptor
/// ownership. These classes intentionally remain absent from builtins lookup.
pub(crate) fn dict_view_class_by_name(name: &str) -> Option<Rc<RefCell<PyClass>>> {
    DictViewClass::from_class_name(name).map(DictViewClass::singleton)
}

/// True when `class` is an interpreter-owned `builtins` type singleton that
/// carries no [`CanonicalClassTag`](pyrust_core::CanonicalClassTag) — `range`
/// plus the [`BuiltinTypeClass`], dictionary-view, and hidden bytearray
/// iterator groups. Such a class
/// still has the built-in type metadata (`__module__ == "builtins"`, a
/// `__doc__` from [`builtin_class_doc`]) that `type` supplies virtually.
pub(crate) fn is_untagged_builtin_type_class(class: &Rc<RefCell<PyClass>>) -> bool {
    let ptr = Rc::as_ptr(class);
    RANGE_CLASS.with(|range| ptr == Rc::as_ptr(range))
        || is_module_type_class(class)
        || BUILTIN_TYPE_CLASSES.with(|classes| classes.iter().any(|entry| ptr == Rc::as_ptr(entry)))
        || DictViewClass::from_class(class).is_some()
        // `bytearray_iterator` and the #3852 iterator types; the deque
        // iterators carry an explicit `collections` `__module__`.
        || NativeIteratorClass::from_class(class).is_some_and(|kind| kind.module() == "builtins")
        || is_opaque_builtin_type_class(class)
}

/// Look up the per-primitive `PyClass` singleton for one of the migrated
/// primitive type names (`int`, `str`, `list`, …).  Returns `None` for any
/// other name — callers fall through to the legacy `BuiltinFunction(name)`
/// path.  See [`PRIMITIVE_CLASSES`].
pub(crate) fn primitive_class_by_name(name: &str) -> Option<Rc<RefCell<PyClass>>> {
    if name == "range" {
        return Some(RANGE_CLASS.with(Rc::clone));
    }
    if let Some(class) = builtin_type_class_by_name(name) {
        return Some(class);
    }
    PRIMITIVE_CLASSES.with(|c| {
        Some(Rc::clone(match name {
            "bool" => &c.bool_class,
            "bytearray" => &c.bytearray_class,
            "bytes" => &c.bytes_class,
            "complex" => &c.complex_class,
            "dict" => &c.dict_class,
            "ellipsis" => &c.ellipsis_class,
            "float" => &c.float_class,
            "frozenset" => &c.frozenset_class,
            "int" => &c.int_class,
            "list" => &c.list_class,
            "mappingproxy" => &c.mappingproxy_class,
            "NoneType" => &c.none_class,
            "NotImplementedType" => &c.notimplemented_class,
            "set" => &c.set_class,
            "str" => &c.str_class,
            "tuple" => &c.tuple_class,
            _ => return None,
        }))
    })
}

/// Resolve an immutable canonical class tag back to its interpreter-owned
/// class singleton.
///
/// Protocol code should prefer this typed direction over parsing
/// Python-visible class or builtin-function names. This also includes
/// `object`, which [`primitive_class_kind`] intentionally excludes.
pub(crate) fn canonical_class_by_tag(tag: pyrust_core::CanonicalClassTag) -> Rc<RefCell<PyClass>> {
    match tag {
        pyrust_core::CanonicalClassTag::Object => return object_class_singleton(),
        pyrust_core::CanonicalClassTag::GenericAlias => return generic_alias_class_singleton(),
        pyrust_core::CanonicalClassTag::TypeAliasType => return type_alias_class_singleton(),
        pyrust_core::CanonicalClassTag::TypeVar => return typevar_class_singleton(),
        pyrust_core::CanonicalClassTag::ParamSpec => return paramspec_class_singleton(),
        pyrust_core::CanonicalClassTag::ParamSpecArgs => return paramspec_args_class_singleton(),
        pyrust_core::CanonicalClassTag::ParamSpecKwargs => {
            return paramspec_kwargs_class_singleton();
        }
        pyrust_core::CanonicalClassTag::TypeVarTuple => return typevartuple_class_singleton(),
        _ => {}
    }
    PRIMITIVE_CLASSES.with(|classes| {
        Rc::clone(match tag {
            pyrust_core::CanonicalClassTag::Object
            | pyrust_core::CanonicalClassTag::GenericAlias
            | pyrust_core::CanonicalClassTag::TypeAliasType
            | pyrust_core::CanonicalClassTag::TypeVar
            | pyrust_core::CanonicalClassTag::ParamSpec
            | pyrust_core::CanonicalClassTag::ParamSpecArgs
            | pyrust_core::CanonicalClassTag::ParamSpecKwargs
            | pyrust_core::CanonicalClassTag::TypeVarTuple => unreachable!("handled above"),
            pyrust_core::CanonicalClassTag::Bool => &classes.bool_class,
            pyrust_core::CanonicalClassTag::Bytearray => &classes.bytearray_class,
            pyrust_core::CanonicalClassTag::Bytes => &classes.bytes_class,
            pyrust_core::CanonicalClassTag::Complex => &classes.complex_class,
            pyrust_core::CanonicalClassTag::Dict => &classes.dict_class,
            pyrust_core::CanonicalClassTag::Ellipsis => &classes.ellipsis_class,
            pyrust_core::CanonicalClassTag::Float => &classes.float_class,
            pyrust_core::CanonicalClassTag::Frozenset => &classes.frozenset_class,
            pyrust_core::CanonicalClassTag::Int => &classes.int_class,
            pyrust_core::CanonicalClassTag::List => &classes.list_class,
            pyrust_core::CanonicalClassTag::MappingProxy => &classes.mappingproxy_class,
            pyrust_core::CanonicalClassTag::NoneType => &classes.none_class,
            pyrust_core::CanonicalClassTag::NotImplementedType => &classes.notimplemented_class,
            pyrust_core::CanonicalClassTag::Set => &classes.set_class,
            pyrust_core::CanonicalClassTag::Str => &classes.str_class,
            pyrust_core::CanonicalClassTag::Tuple => &classes.tuple_class,
        })
    })
}

/// Slot index into [`PRIMITIVE_CLASS_VALUES`] matching the 16 eager
/// [`PRIMITIVE_CLASSES`] singletons.
#[derive(Clone, Copy)]
#[repr(usize)]
enum PrimitiveClassValueSlot {
    Bool = 0,
    Bytearray = 1,
    Bytes = 2,
    Complex = 3,
    Dict = 4,
    Ellipsis = 5,
    Float = 6,
    Frozenset = 7,
    Int = 8,
    List = 9,
    MappingProxy = 10,
    NoneType = 11,
    NotImplementedType = 12,
    Set = 13,
    Str = 14,
    Tuple = 15,
}

const PRIMITIVE_CLASS_VALUE_COUNT: usize = 16;

// Thread-local justification:
// (a) Why `gil_local!`: Holds `!Send` NaN-boxed `Value` wrappers for the
//     per-GIL-group primitive class singletons so `type(x)` returns a cheap
//     refcount clone without allocating or freeing an `OpaqueSlot` per call
//     (issue #3923).
// (b) Multi-interpreter / multi-threaded impact: `gil_local!` shares the exact
//     same cached class `Value`s across Python threads under one GIL (matching
//     `PRIMITIVE_CLASSES`), while isolating independent interpreters on
//     separate OS threads.
pyrust_core::gil_local! {
    /// Cached `Value` wrappers for the 16 eager [`PRIMITIVE_CLASSES`]
    /// singletons, built once per GIL group from the same `Rc<RefCell<PyClass>>`
    /// instances bound in `builtins`.
    static PRIMITIVE_CLASS_VALUES: [Value; PRIMITIVE_CLASS_VALUE_COUNT] =
        build_primitive_class_values();

    /// Cached `Value` wrapper for `RANGE_CLASS`, initialized lazily on the
    /// first `type(range(...))` lookup so `range` stays untouched when unused.
    static RANGE_CLASS_VALUE: Value = RANGE_CLASS.with(|c| Value::py_class(Rc::clone(c)));

    /// Cached `Value` wrapper for `BuiltinTypeClass::Slice`, initialized lazily
    /// on the first `type(slice(...))` lookup.
    static SLICE_CLASS_VALUE: Value = Value::py_class(BuiltinTypeClass::Slice.singleton());

    /// Cached `Value` wrappers for plain dictionary views (`dict_keys`,
    /// `dict_items`, `dict_values`), initialized lazily on first lookup.
    static DICT_VIEW_CLASS_VALUES: [Value; 3] = [
        Value::py_class(DictViewClass::Keys.singleton()),
        Value::py_class(DictViewClass::Items.singleton()),
        Value::py_class(DictViewClass::Values.singleton()),
    ];
}

#[cold]
#[inline(never)]
fn build_primitive_class_values() -> [Value; PRIMITIVE_CLASS_VALUE_COUNT] {
    PRIMITIVE_CLASSES.with(|c| {
        [
            Value::py_class(Rc::clone(&c.bool_class)),
            Value::py_class(Rc::clone(&c.bytearray_class)),
            Value::py_class(Rc::clone(&c.bytes_class)),
            Value::py_class(Rc::clone(&c.complex_class)),
            Value::py_class(Rc::clone(&c.dict_class)),
            Value::py_class(Rc::clone(&c.ellipsis_class)),
            Value::py_class(Rc::clone(&c.float_class)),
            Value::py_class(Rc::clone(&c.frozenset_class)),
            Value::py_class(Rc::clone(&c.int_class)),
            Value::py_class(Rc::clone(&c.list_class)),
            Value::py_class(Rc::clone(&c.mappingproxy_class)),
            Value::py_class(Rc::clone(&c.none_class)),
            Value::py_class(Rc::clone(&c.notimplemented_class)),
            Value::py_class(Rc::clone(&c.set_class)),
            Value::py_class(Rc::clone(&c.str_class)),
            Value::py_class(Rc::clone(&c.tuple_class)),
        ]
    })
}

fn primitive_class_value_slot(
    tag: pyrust_core::CanonicalClassTag,
) -> Option<PrimitiveClassValueSlot> {
    Some(match tag {
        pyrust_core::CanonicalClassTag::Bool => PrimitiveClassValueSlot::Bool,
        pyrust_core::CanonicalClassTag::Bytearray => PrimitiveClassValueSlot::Bytearray,
        pyrust_core::CanonicalClassTag::Bytes => PrimitiveClassValueSlot::Bytes,
        pyrust_core::CanonicalClassTag::Complex => PrimitiveClassValueSlot::Complex,
        pyrust_core::CanonicalClassTag::Dict => PrimitiveClassValueSlot::Dict,
        pyrust_core::CanonicalClassTag::Ellipsis => PrimitiveClassValueSlot::Ellipsis,
        pyrust_core::CanonicalClassTag::Float => PrimitiveClassValueSlot::Float,
        pyrust_core::CanonicalClassTag::Frozenset => PrimitiveClassValueSlot::Frozenset,
        pyrust_core::CanonicalClassTag::Int => PrimitiveClassValueSlot::Int,
        pyrust_core::CanonicalClassTag::List => PrimitiveClassValueSlot::List,
        pyrust_core::CanonicalClassTag::MappingProxy => PrimitiveClassValueSlot::MappingProxy,
        pyrust_core::CanonicalClassTag::NoneType => PrimitiveClassValueSlot::NoneType,
        pyrust_core::CanonicalClassTag::NotImplementedType => {
            PrimitiveClassValueSlot::NotImplementedType
        }
        pyrust_core::CanonicalClassTag::Set => PrimitiveClassValueSlot::Set,
        pyrust_core::CanonicalClassTag::Str => PrimitiveClassValueSlot::Str,
        pyrust_core::CanonicalClassTag::Tuple => PrimitiveClassValueSlot::Tuple,
        _ => return None,
    })
}

fn primitive_class_value_for_opaque(v: &Value) -> Option<Value> {
    // Reject user/subclass instances before consulting any primitive table so
    // `value_class` handles them via `instance.borrow().class` (respecting
    // subclasses and `__class__` reassignment) without caching a self-`Value`
    // on `PyClass`.
    if v.as_py_instance_rc().is_some() {
        return None;
    }
    let slot = if v.is_dict() {
        PrimitiveClassValueSlot::Dict
    } else if v.is_set() {
        PrimitiveClassValueSlot::Set
    } else if v.is_tuple() {
        PrimitiveClassValueSlot::Tuple
    } else if v.is_int() {
        PrimitiveClassValueSlot::Int
    } else {
        match v.kind() {
            ValueKind::Bytes(_) => PrimitiveClassValueSlot::Bytes,
            ValueKind::Complex(_, _) => PrimitiveClassValueSlot::Complex,
            ValueKind::NotImplemented => PrimitiveClassValueSlot::NotImplementedType,
            ValueKind::Ellipsis => PrimitiveClassValueSlot::Ellipsis,
            ValueKind::Range { .. } | ValueKind::BigRange { .. } => {
                return Some(RANGE_CLASS_VALUE.with(Value::clone));
            }
            ValueKind::BuiltinObject { ops, .. } => {
                if let Some(kind) = pyrust_builtins::dict_views::view_kind(v) {
                    if !pyrust_builtins::dict_views::is_ordered_view(v) {
                        let idx = match kind {
                            pyrust_builtins::dict_views::DictViewKind::Keys => 0,
                            pyrust_builtins::dict_views::DictViewKind::Items => 1,
                            pyrust_builtins::dict_views::DictViewKind::Values => 2,
                        };
                        return Some(DICT_VIEW_CLASS_VALUES.with(|vals| vals[idx].clone()));
                    }
                    // Keep `OrderedDict` view classes lazy (`ODICT_VIEW_CLASSES`).
                    return None;
                }
                if pyrust_builtins::slice::is_slice_ops(ops) {
                    return Some(SLICE_CLASS_VALUE.with(Value::clone));
                }
                primitive_class_value_slot(ops.canonical_class_tag()?)?
            }
            _ => return None,
        }
    };
    Some(PRIMITIVE_CLASS_VALUES.with(|values| values[slot as usize].clone()))
}

/// Return the canonical `gil_local!` cached `Value` wrapper for one of the 14
/// `builtins`-exposed primitive classes, or `None` for any other name.
///
/// Shares the exact `OpaqueSlot` backing `type(x)` (`PRIMITIVE_CLASS_VALUES`,
/// `RANGE_CLASS_VALUE`, `SLICE_CLASS_VALUE`) so `type(x) is cls` hits the
/// single-word `self.0 == other.0` fast path across threads under the GIL
/// without allocating a duplicate `OpaqueSlot` in `builtins` (issue #4250).
///
/// Internal-only types (`NoneType`, `mappingproxy`, `ellipsis`,
/// `NotImplementedType`) are intentionally excluded because they are NOT
/// exposed in `builtins`. `"range"` and `"slice"` touch only their own lazy
/// statics so Startup Diet remains unaffected.
pub(crate) fn primitive_class_value_by_name(name: &str) -> Option<Value> {
    let slot = match name {
        "range" => return Some(RANGE_CLASS_VALUE.with(Value::clone)),
        "slice" => return Some(SLICE_CLASS_VALUE.with(Value::clone)),
        "bool" => PrimitiveClassValueSlot::Bool,
        "bytearray" => PrimitiveClassValueSlot::Bytearray,
        "bytes" => PrimitiveClassValueSlot::Bytes,
        "complex" => PrimitiveClassValueSlot::Complex,
        "dict" => PrimitiveClassValueSlot::Dict,
        "float" => PrimitiveClassValueSlot::Float,
        "frozenset" => PrimitiveClassValueSlot::Frozenset,
        "int" => PrimitiveClassValueSlot::Int,
        "list" => PrimitiveClassValueSlot::List,
        "set" => PrimitiveClassValueSlot::Set,
        "str" => PrimitiveClassValueSlot::Str,
        "tuple" => PrimitiveClassValueSlot::Tuple,
        _ => return None,
    };
    Some(PRIMITIVE_CLASS_VALUES.with(|values| values[slot as usize].clone()))
}

/// Return a refcount-cloned TLS-cached class `Value` for primitive values,
/// avoiding per-call `OpaqueSlot` allocation on `type(x)` (issue #3923).
///
/// Returns `None` for user instances, classes, functions, lazy extension
/// types (such as `OrderedDict` views), and other non-primitive variants so
/// [`value_class`] falls back to its existing paths.
#[inline]
pub(crate) fn primitive_class_value_for(v: &Value) -> Option<Value> {
    let slot = if v.as_inline_int().is_some() {
        PrimitiveClassValueSlot::Int
    } else if v.is_str() {
        PrimitiveClassValueSlot::Str
    } else if v.is_bool() {
        PrimitiveClassValueSlot::Bool
    } else if v.is_none() {
        PrimitiveClassValueSlot::NoneType
    } else if v.is_float() {
        PrimitiveClassValueSlot::Float
    } else if v.is_list() {
        PrimitiveClassValueSlot::List
    } else if v.is_heap_tuple() {
        PrimitiveClassValueSlot::Tuple
    } else {
        return primitive_class_value_for_opaque(v);
    };
    Some(PRIMITIVE_CLASS_VALUES.with(|values| values[slot as usize].clone()))
}

/// Return the `PyClass` that `type(v)` should yield for primitive types.
/// Returns `None` for variants that aren't part of this migration (functions,
/// modules, instances, …) — the caller falls back to its existing per-variant
/// logic.
pub(crate) fn primitive_class_for_value(v: &Value) -> Option<Rc<RefCell<PyClass>>> {
    let tag = match v.kind() {
        ValueKind::Bool(_) => pyrust_core::CanonicalClassTag::Bool,
        ValueKind::Int(_) | ValueKind::BigInt(_) => pyrust_core::CanonicalClassTag::Int,
        ValueKind::Float(_) => pyrust_core::CanonicalClassTag::Float,
        ValueKind::Str(_) => pyrust_core::CanonicalClassTag::Str,
        ValueKind::List(_) => pyrust_core::CanonicalClassTag::List,
        ValueKind::Tuple(_) => pyrust_core::CanonicalClassTag::Tuple,
        ValueKind::Dict(_) => pyrust_core::CanonicalClassTag::Dict,
        ValueKind::Set(_) => pyrust_core::CanonicalClassTag::Set,
        ValueKind::Bytes(_) => pyrust_core::CanonicalClassTag::Bytes,
        ValueKind::Complex(_, _) => pyrust_core::CanonicalClassTag::Complex,
        ValueKind::None => pyrust_core::CanonicalClassTag::NoneType,
        ValueKind::NotImplemented => pyrust_core::CanonicalClassTag::NotImplementedType,
        ValueKind::Ellipsis => pyrust_core::CanonicalClassTag::Ellipsis,
        ValueKind::Range { .. } | ValueKind::BigRange { .. } => {
            return Some(RANGE_CLASS.with(Rc::clone));
        }
        ValueKind::BuiltinObject { ops, .. } => {
            if let Some(kind) = pyrust_builtins::dict_views::view_kind(v) {
                return Some(
                    DictViewClass::from_view(kind, pyrust_builtins::dict_views::is_ordered_view(v))
                        .singleton(),
                );
            }
            if pyrust_builtins::slice::is_slice_ops(ops) {
                return Some(BuiltinTypeClass::Slice.singleton());
            }
            ops.canonical_class_tag()?
        }
        _ => return None,
    };
    Some(canonical_class_by_tag(tag))
}

/// True iff `class` is one of the interpreter-owned built-in class singletons
/// routed through the native constructor dispatch table.
/// O(1) via the [`PRIMITIVE_CLASS_DISPATCH`] table.
pub(crate) fn is_primitive_class(class: &Rc<RefCell<PyClass>>) -> bool {
    primitive_class_dispatch(class).is_some()
}

#[cfg(test)]
mod primitive_class_value_tests {
    use super::{
        IndexMap, PyClass, PyInstance, Rc, RefCell, Value, ValueKind,
        lazy_class_singletons_initialized, primitive_class_for_value,
        primitive_class_value_by_name, primitive_class_value_for, value_class,
    };

    fn assert_cached_primitive_class(sample: &Value) {
        let expected = primitive_class_for_value(sample)
            .expect("primitive sample must have a primitive_class_for_value");
        let first = primitive_class_value_for(sample)
            .expect("primitive sample must hit primitive_class_value_for");
        let ValueKind::PyClass(first_rc) = first.kind() else {
            panic!("primitive_class_value_for must return ValueKind::PyClass");
        };
        assert!(
            Rc::ptr_eq(first_rc, &expected),
            "cached class Value must point to the exact primitive singleton"
        );

        let inner_rc_before = Rc::strong_count(first_rc);
        let total_rc_before = first.refcount();
        let second = value_class(sample);
        assert!(
            first.is_identical_to(&second),
            "value_class must preserve class identity"
        );
        // Reusing the cached OpaqueSlot increments `slot.strong` (observed via
        // `first.refcount()`) without creating a new `OpaqueSlot` (so the inner
        // `Rc<RefCell<PyClass>>` strong count stays flat).
        assert_eq!(
            Rc::strong_count(first_rc),
            inner_rc_before,
            "repeated type(x) on primitive must not allocate a fresh OpaqueSlot"
        );
        assert_eq!(
            first.refcount(),
            total_rc_before + 1,
            "repeated type(x) must clone the cached OpaqueSlot"
        );
        drop(second);
        assert_eq!(first.refcount(), total_rc_before);
    }

    #[test]
    fn primitive_class_value_for_caches_all_primitive_kinds_without_slot_alloc() {
        let mut dict = pyrust_core::PyDict::default();
        dict.insert(pyrust_core::PyKey::Int(1), Value::int(2));
        let dict_val = Value::dict(dict);
        let mut set_items = pyrust_core::PySet::default();
        set_items.insert(pyrust_core::PyKey::Int(1));
        let mut frozenset_items = pyrust_core::PySet::default();
        frozenset_items.insert(pyrust_core::PyKey::Int(1));
        let samples = [
            Value::bool_(true),
            Value::bool_(false),
            Value::int(42),
            Value::int(i64::MAX),
            Value::bigint(num_bigint::BigInt::from(1u8) << 128),
            Value::float(3.5),
            Value::string("hi"),
            Value::string("a longer heap-allocated string value for testing"),
            Value::list(vec![Value::int(1)]),
            Value::tuple(vec![]),
            Value::tuple(vec![Value::int(1), Value::int(2)]),
            Value::tuple(vec![
                Value::int(1),
                Value::int(2),
                Value::int(3),
                Value::int(4),
            ]),
            dict_val,
            Value::set(set_items),
            Value::bytes(b"abc".to_vec()),
            Value::complex(1.0, 2.0),
            Value::none(),
            Value::not_implemented(),
            Value::ellipsis(),
            Value::range(0, 10, 1),
            Value::range_big(
                num_bigint::BigInt::from(0),
                num_bigint::BigInt::from(1u8) << 80,
                num_bigint::BigInt::from(1),
            ),
            pyrust_builtins::bytearray::bytearray(b"xy".to_vec()),
            pyrust_builtins::frozenset::frozenset(frozenset_items),
            pyrust_builtins::slice::make_slice(Some(Value::int(0)), Some(Value::int(5)), None),
        ];

        for sample in &samples {
            assert_cached_primitive_class(sample);
        }

        // User instances and classes must not hit the primitive cache.
        let user_cls = Rc::new(RefCell::new(PyClass::new(
            "User",
            "User",
            None,
            IndexMap::new(),
        )));
        let user_inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
            class: Rc::clone(&user_cls),
            attrs: pyrust_core::InstanceAttrs::new(),
        })));
        assert!(primitive_class_value_for(&user_inst).is_none());
        assert!(primitive_class_value_for(&Value::py_class(Rc::clone(&user_cls))).is_none());
        let inst_cls = value_class(&user_inst);
        assert!(inst_cls.is_identical_to(&Value::py_class(user_cls)));
    }

    #[test]
    fn primitive_class_value_for_keeps_lazy_singletons_uninitialized() {
        std::thread::spawn(|| {
            assert_eq!(lazy_class_singletons_initialized(), (false, false, false));
            let cls = value_class(&Value::int(7));
            assert!(matches!(cls.kind(), ValueKind::PyClass(_)));
            assert_eq!(lazy_class_singletons_initialized(), (false, false, false));
        })
        .join()
        .expect("fresh thread must not panic");
    }

    #[test]
    fn primitive_class_value_by_name_shares_canonical_slots_for_14_builtins_only() {
        let mut dict = pyrust_core::PyDict::default();
        dict.insert(pyrust_core::PyKey::Int(1), Value::int(2));
        let mut set_items = pyrust_core::PySet::default();
        set_items.insert(pyrust_core::PyKey::Int(1));
        let mut frozenset_items = pyrust_core::PySet::default();
        frozenset_items.insert(pyrust_core::PyKey::Int(1));

        let cases: [(&str, Value); 14] = [
            ("bool", Value::bool_(true)),
            (
                "bytearray",
                pyrust_builtins::bytearray::bytearray(b"xy".to_vec()),
            ),
            ("bytes", Value::bytes(b"abc".to_vec())),
            ("complex", Value::complex(1.0, 2.0)),
            ("dict", Value::dict(dict)),
            ("float", Value::float(1.5)),
            (
                "frozenset",
                pyrust_builtins::frozenset::frozenset(frozenset_items),
            ),
            ("int", Value::int(42)),
            ("list", Value::list(vec![Value::int(1)])),
            ("range", Value::range(0, 5, 1)),
            ("set", Value::set(set_items)),
            (
                "slice",
                pyrust_builtins::slice::make_slice(Some(Value::int(0)), Some(Value::int(5)), None),
            ),
            ("str", Value::string("hi")),
            ("tuple", Value::tuple(vec![Value::int(1)])),
        ];

        for (name, sample) in &cases {
            let from_type =
                primitive_class_value_for(sample).expect("primitive sample must have cached class");
            let ValueKind::PyClass(rc) = from_type.kind() else {
                panic!("expected PyClass for {name}");
            };
            let inner_rc_before = Rc::strong_count(rc);
            let slot_rc_before = from_type.refcount();
            let from_name = primitive_class_value_by_name(name)
                .unwrap_or_else(|| panic!("expected Some for builtins primitive {name}"));
            assert!(
                from_type.is_identical_to(&from_name),
                "{name}: primitive_class_value_by_name must match type(x)"
            );
            assert_eq!(
                Rc::strong_count(rc),
                inner_rc_before,
                "{name}: must reuse the exact OpaqueSlot without cloning inner Rc"
            );
            assert_eq!(
                from_type.refcount(),
                slot_rc_before + 1,
                "{name}: must share the exact same OpaqueSlot refcount"
            );
            drop(from_name);
            assert_eq!(from_type.refcount(), slot_rc_before);
        }

        // Internal-only and non-primitive names must NEVER be exposed here.
        for excluded in [
            "NoneType",
            "mappingproxy",
            "ellipsis",
            "EllipsisType",
            "NotImplementedType",
            "type",
            "object",
            "zip",
            "map",
            "filter",
            "enumerate",
            "reversed",
            "memoryview",
            "property",
            "super",
            "unknown",
        ] {
            assert!(
                primitive_class_value_by_name(excluded).is_none(),
                "excluded name {excluded:?} must return None"
            );
        }

        // Touching `"int"` must leave lazy singletons untouched on a fresh thread.
        std::thread::spawn(|| {
            assert_eq!(lazy_class_singletons_initialized(), (false, false, false));
            assert!(primitive_class_value_by_name("int").is_some());
            assert_eq!(lazy_class_singletons_initialized(), (false, false, false));
        })
        .join()
        .expect("fresh thread must not panic");
    }
}
