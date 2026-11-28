// Post-import wiring of the native `collections` module: the
// `_collections_abc` bases of `ChainMap` / `UserDict` / `UserList` /
// `UserString`, public class tagging, the CPython class-body aliases
// (`__rmul__ = __mul__`, `maketrans = str.maketrans`, ...), and the module
// namespace (`__all__`, `__doc__`, the private import aliases). There is no
// Python-source injection.

/// Public container classes tagged after module construction and the immutable
/// registry sentinel used for each class's PEP 585 adapter. The
/// `_collections_abc`-based classes inherit `Iterable.__class_getitem__`.
const COLLECTION_CLASS_GETITEM_DISPATCH: [(&str, &str); 4] = [
    ("Counter", "Counter.__class_getitem__"),
    ("defaultdict", "defaultdict.__class_getitem__"),
    ("deque", "deque.__class_getitem__"),
    ("OrderedDict", "OrderedDict.__class_getitem__"),
];

/// The `_collections_abc` base of each pure-Python `collections` class.
const ABC_BASES: [(&str, &str); 4] = [
    ("ChainMap", "MutableMapping"),
    ("UserDict", "MutableMapping"),
    ("UserList", "MutableSequence"),
    ("UserString", "Sequence"),
];

/// `collections.__all__`.
const DUNDER_ALL: [&str; 9] = [
    "ChainMap",
    "Counter",
    "OrderedDict",
    "UserDict",
    "UserList",
    "UserString",
    "defaultdict",
    "deque",
    "namedtuple",
];

/// Module attributes in CPython's namespace order (the private aliases of
/// `Lib/collections/__init__.py` that this port provides included).
const MODULE_ORDER: [&str; 18] = [
    "__all__",
    "_collections_abc",
    "_sys",
    "_chain",
    "_repeat",
    "_starmap",
    "deque",
    "_deque_iterator",
    "defaultdict",
    "OrderedDict",
    "_tuplegetter",
    "namedtuple",
    "_count_elements",
    "Counter",
    "ChainMap",
    "UserDict",
    "UserList",
    "UserString",
];

#[cfg(test)]
mod ownership_tests {
    use super::*;

    fn test_class(name: &str, base: Option<Rc<RefCell<PyClass>>>) -> Rc<RefCell<PyClass>> {
        Rc::new(RefCell::new(PyClass {
            name: name.to_string(),
            qualname: name.to_string(),
            base,
            ..PyClass::default()
        }))
    }

    #[test]
    fn class_getitem_dispatch_names_are_static_and_complete() {
        assert_eq!(
            COLLECTION_CLASS_GETITEM_DISPATCH,
            [
                ("Counter", "Counter.__class_getitem__"),
                ("defaultdict", "defaultdict.__class_getitem__"),
                ("deque", "deque.__class_getitem__"),
                ("OrderedDict", "OrderedDict.__class_getitem__"),
            ]
        );

        let owner = include_str!("../collections.rs");
        let setup = include_str!("module_setup.rs");
        let forbidden = concat!("Box", "::leak");
        assert!(
            !owner.contains(forbidden) && !setup.contains(forbidden),
            "re-importable collections generations must not leak dispatch names"
        );
    }

    #[test]
    fn collections_has_no_python_source() {
        let owner = include_str!("../collections.rs");
        let setup = include_str!("module_setup.rs");
        for source in [owner, setup] {
            assert!(!source.contains(concat!("include_", "str!(\"../collections_py")));
            assert!(!source.contains(concat!("exec_", "source(")));
        }
    }

    #[test]
    fn retained_counter_resolves_base_from_its_own_generation() {
        let old_counter = test_class("old Counter", None);
        register_canonical_collection_class(CanonicalCollectionKind::Counter, &old_counter);

        let new_counter = test_class("new Counter", None);
        register_canonical_collection_class(CanonicalCollectionKind::Counter, &new_counter);

        let old_counter_subclass = test_class("old Counter child", Some(Rc::clone(&old_counter)));
        assert!(
            Rc::ptr_eq(
                &canonical_collection_base_for_receiver(
                    &old_counter,
                    CanonicalCollectionKind::Counter,
                )
                .unwrap(),
                &old_counter,
            )
        );
        assert!(Rc::ptr_eq(
            &canonical_collection_base_for_receiver(
                &old_counter_subclass,
                CanonicalCollectionKind::Counter,
            )
            .unwrap(),
            &old_counter,
        ));
        assert!(
            Rc::ptr_eq(
                &canonical_collection_base_for_receiver(
                    &new_counter,
                    CanonicalCollectionKind::Counter,
                )
                .unwrap(),
                &new_counter,
            )
        );
    }
}

/// `_collections_abc.<name>` (the canonical ABC).
fn abc_class(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = interp.load_module("_collections_abc")?;
    interp.get_attr(&module, name)
}

fn class_attr(
    module: &Rc<RefCell<crate::value::PyModule>>,
    name: &str,
) -> Option<Rc<RefCell<PyClass>>> {
    match module
        .borrow()
        .get_attr_value(name)
        .as_ref()
        .map(Value::kind)
    {
        Some(ValueKind::PyClass(class)) => Some(Rc::clone(class)),
        _ => None,
    }
}

/// Finish a freshly imported `collections` module.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<crate::value::PyModule>>,
) -> Result<()> {
    let itertools = interp.load_module("itertools")?;
    let chain = interp.get_attr(&itertools, "chain")?;
    let repeat = interp.get_attr(&itertools, "repeat")?;
    let starmap = interp.get_attr(&itertools, "starmap")?;
    let chain_class = match chain.kind() {
        ValueKind::PyClass(class) => Some(Rc::clone(class)),
        _ => None,
    };
    let abc_module = interp.load_module("_collections_abc")?;
    let sys_module = interp.load_module("sys")?;
    let abc = interp.load_module("abc")?;
    let abc_meta = interp.get_attr(&abc, "ABCMeta")?;
    let ValueKind::PyClass(abc_meta) = abc_meta.kind() else {
        return Err(PyError::runtime(
            "collections: abc.ABCMeta is not a class".to_string(),
        ));
    };
    let abc_meta = Rc::clone(abc_meta);

    for (name, base) in ABC_BASES {
        let base = abc_class(interp, base)?;
        let (Some(class), ValueKind::PyClass(base)) = (class_attr(module, name), base.kind())
        else {
            return Err(PyError::runtime(format!(
                "collections: cannot wire {name} to its collections.abc base"
            )));
        };
        crate::builtin_modules::macros::link_class_bases(&class, vec![Rc::clone(base)]);
        let mut class = class.borrow_mut();
        class.metatype = Some(Rc::clone(&abc_meta));
        class.attrs.insert(
            "__abstractmethods__".to_string(),
            pyrust_builtins::frozenset::frozenset(crate::value::PySet::default()),
        );
        class.attrs.insert(
            "_abc_impl".to_string(),
            crate::builtin_modules::abc::new_abc_impl(),
        );
        class.bump_mutation_version();
    }

    let str_class = Value::py_class(
        crate::interpreter::primitive_class_by_name("str").ok_or_else(|| {
            PyError::runtime("collections: str class is not initialized".to_string())
        })?,
    );
    let maketrans = interp.get_attr(&str_class, "maketrans")?;
    for (name, doc) in [
        ("OrderedDict", Some(docs::ORDERED_DICT)),
        ("ChainMap", Some(docs::CHAIN_MAP)),
        ("UserDict", None),
        ("UserList", Some(docs::USER_LIST)),
        ("UserString", None),
        ("Counter", Some(docs::COUNTER)),
        ("deque", Some(docs::DEQUE)),
        ("defaultdict", Some(docs::DEFAULTDICT)),
    ] {
        let Some(class) = class_attr(module, name) else {
            continue;
        };
        let mut class = class.borrow_mut();
        class.attrs.insert(
            "__doc__".to_string(),
            doc.map_or_else(Value::none, Value::string),
        );
        // The CPython class bodies' aliases: `__rmul__ = __mul__`,
        // `__copy__ = copy`, `maketrans = str.maketrans`, and the implicit
        // `__hash__ = None` of a class defining `__eq__` only.
        let aliases: &[(&str, &str)] = match name {
            "ChainMap" => &[("__copy__", "copy")],
            "UserList" | "UserString" => &[("__rmul__", "__mul__")],
            _ => &[],
        };
        for (alias, target) in aliases {
            if let Some(value) = class.attrs.get(*target).cloned() {
                class.attrs.insert((*alias).to_string(), value);
            }
        }
        match name {
            "UserList" | "OrderedDict" | "Counter" => {
                class.attrs.insert("__hash__".to_string(), Value::none());
            }
            "UserString" => {
                class
                    .attrs
                    .insert("maketrans".to_string(), maketrans.clone());
            }
            _ => {}
        }
        class.bump_mutation_version();
    }

    tag_public_classes(module, chain_class.as_ref());
    for (name, kind) in [
        ("UserDict", CanonicalCollectionKind::UserDict),
        ("UserList", CanonicalCollectionKind::UserList),
        ("UserString", CanonicalCollectionKind::UserString),
    ] {
        if let Some(class) = class_attr(module, name) {
            register_canonical_collection_class(kind, &class);
        }
    }
    if let Some(getter) = class_attr(module, "_tuplegetter") {
        {
            let mut getter = getter.borrow_mut();
            getter.slots = Some(indexmap::IndexSet::new());
            // CPython's type lacks `Py_TPFLAGS_BASETYPE`.
            getter.non_subclassable_name = Some("collections._tuplegetter");
            getter.error_name = Some("collections._tuplegetter");
        }
        namedtuple::register_tuplegetter_class(&getter);
    }
    // `_collections_abc.MutableSequence.register(deque)`.
    if let Some(deque) = class_attr(module, "deque") {
        super::collections_abc::register_virtual_mutable_sequence(interp, &deque)?;
    }

    let mut module = module.borrow_mut();
    // Drop the native helpers (`_deque_iterator.__new__`, `_namedtuple.*`,
    // ...) the registration macro publishes; they stay reachable through the
    // builtin registry.
    let helpers: Vec<String> = module
        .attrs
        .keys()
        .filter(|name| {
            name.contains('.')
                || matches!(
                    name.as_str(),
                    "_counter_fromkeys" | "_counter_repeat_entry" | "_deque_readonly_maxlen"
                )
        })
        .cloned()
        .collect();
    for name in helpers {
        module.attrs.shift_remove(&name);
    }
    module
        .attrs
        .insert("__doc__".to_string(), Value::string(docs::MODULE));
    module.attrs.insert(
        "__all__".to_string(),
        Value::list(DUNDER_ALL.iter().map(|name| Value::string(*name)).collect()),
    );
    module
        .attrs
        .insert("_collections_abc".to_string(), abc_module);
    module.attrs.insert("_sys".to_string(), sys_module);
    module.attrs.insert("_chain".to_string(), chain);
    module.attrs.insert("_repeat".to_string(), repeat);
    module.attrs.insert("_starmap".to_string(), starmap);
    module.attrs.insert(
        "_count_elements".to_string(),
        Value::builtin_function("_collections._count_elements"),
    );
    for name in MODULE_ORDER {
        if let Some(value) = module.attrs.shift_remove(name) {
            module.attrs.insert(name.to_string(), value);
        }
    }
    Ok(())
}

/// Tag each public `collections` class with `__module__ = "collections"`,
/// PEP 585 `__class_getitem__`, canonical identities, and native descriptors.
fn tag_public_classes(
    module: &Rc<RefCell<crate::value::PyModule>>,
    chain_class: Option<&Rc<RefCell<PyClass>>>,
) {
    for (cls_name, class_getitem_dispatch) in COLLECTION_CLASS_GETITEM_DISPATCH {
        let Some(cls_rc) = class_attr(module, cls_name) else {
            continue;
        };
        {
            let mut class = cls_rc.borrow_mut();
            class
                .attrs
                .insert("__module__".to_string(), Value::string("collections"));
            class.attrs.insert(
                "__class_getitem__".to_string(),
                Value::builtin_function(class_getitem_dispatch),
            );
            class.error_name = match cls_name {
                "OrderedDict" => Some("collections.OrderedDict"),
                "defaultdict" => Some("collections.defaultdict"),
                "deque" => Some("collections.deque"),
                _ => None,
            };
        }
        match cls_name {
            "OrderedDict" => pyrust_builtins::ordered_mapping::register_class(&cls_rc),
            "Counter" => {
                let fromkeys = pyrust_builtins::classmethod::native_class_method_descriptor(
                    Value::builtin_function("collections._counter_fromkeys"),
                    &cls_rc,
                    "fromkeys",
                );
                cls_rc
                    .borrow_mut()
                    .attrs
                    .insert("fromkeys".to_string(), fromkeys);
                register_canonical_collection_class(CanonicalCollectionKind::Counter, &cls_rc);
                if let Some(chain) = chain_class {
                    register_counter_chain_class(&cls_rc, chain);
                }
            }
            "deque" => {
                {
                    let mut class = cls_rc.borrow_mut();
                    class.slots = Some(indexmap::IndexSet::new());
                    class.attrs.insert(
                        "maxlen".to_string(),
                        pyrust_builtins::property::property(
                            Value::builtin_function("collections.deque._get_maxlen"),
                            Value::builtin_function("collections._deque_readonly_maxlen"),
                            Value::builtin_function("collections._deque_readonly_maxlen"),
                        ),
                    );
                }
                register_canonical_collection_class(CanonicalCollectionKind::Deque, &cls_rc);
            }
            "defaultdict" => {
                {
                    let mut class = cls_rc.borrow_mut();
                    class.slots = Some(indexmap::IndexSet::new());
                    class.attrs.insert(
                        "default_factory".to_string(),
                        pyrust_builtins::property::property(
                            Value::builtin_function("collections.defaultdict._get_default_factory"),
                            Value::builtin_function("collections.defaultdict._set_default_factory"),
                            Value::builtin_function("collections.defaultdict._del_default_factory"),
                        ),
                    );
                }
                register_canonical_collection_class(CanonicalCollectionKind::DefaultDict, &cls_rc);
            }
            _ => {}
        }
        cls_rc.borrow().bump_mutation_version();
    }
}

fn native_deque_iterator_new(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    kind: NativeIteratorClass,
) -> Result<Value> {
    let class = args
        .first()
        .filter(|arg| arg.name.is_none())
        .and_then(|arg| match arg.value.kind() {
            ValueKind::PyClass(class) => Some(class),
            _ => None,
        });
    if class.and_then(NativeIteratorClass::from_class) != Some(kind) {
        return Err(pyrust_core::type_err!("invalid native iterator class"));
    }
    deque_iterator_constructor(
        interp,
        args.get(1..).unwrap_or_default(),
        kind == NativeIteratorClass::DequeReverse,
    )
}
