//! Module-generation state and synthetic `typing` class ownership.
//!
//! This module is deliberately interpreter-free. It owns the weak registries
//! that define which classes belong to one imported `typing` generation, while
//! callers provide the builders for alias-specific class shapes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use crate::value::{PyClass, Value};
use indexmap::IndexMap;

/// (method-short, registry-name) pairs for `_AnyMeta`, the metaclass of
/// `typing.Any` (a class since CPython 3.11, so it can be subclassed).
const ANY_META_METHODS: &[(&str, &str)] = &[
    ("__instancecheck__", "typing._AnyMeta.__instancecheck__"),
    ("__repr__", "typing._AnyMeta.__repr__"),
];

/// (method-short, registry-name) pairs for `typing.Any` itself.
const ANY_METHODS: &[(&str, &str)] = &[("__new__", "typing.Any.__new__")];

/// (method-short, registry-name) pairs for `_GenericAlias`.
///
/// The `_BaseGenericAlias.*` entries are shared with `_SpecialGenericAlias`,
/// mirroring CPython 3.12 where both inherit them from `_BaseGenericAlias`.
const GENERIC_ALIAS_METHODS: &[(&str, &str)] = &[
    ("__repr__", "typing._GenericAlias.__repr__"),
    ("__init__", "typing._GenericAlias.__init__"),
    ("__call__", "typing._BaseGenericAlias.__call__"),
    ("__mro_entries__", "typing._GenericAlias.__mro_entries__"),
    ("__getitem__", "typing._GenericAlias.__getitem__"),
    ("__eq__", "typing._GenericAlias.__eq__"),
    ("__hash__", "typing._GenericAlias.__hash__"),
    (
        "__instancecheck__",
        "typing._GenericAlias.__subclasscheck__",
    ),
    (
        "__subclasscheck__",
        "typing._GenericAlias.__subclasscheck__",
    ),
    ("__or__", "typing._BaseGenericAlias.__or__"),
    ("__ror__", "typing._BaseGenericAlias.__ror__"),
    ("__getattr__", "typing._BaseGenericAlias.__getattr__"),
    ("copy_with", "typing._GenericAlias.copy_with"),
];

/// (method-short, registry-name) pairs for `_SpecialGenericAlias`, the type
/// of bare `typing.Iterable`, `typing.Mapping`, `typing.Pattern`, ….
const SPECIAL_GENERIC_ALIAS_METHODS: &[(&str, &str)] = &[
    ("__init__", "typing._SpecialGenericAlias.__init__"),
    ("__repr__", "typing._SpecialGenericAlias.__repr__"),
    ("__getitem__", "typing._SpecialGenericAlias.__getitem__"),
    (
        "__mro_entries__",
        "typing._SpecialGenericAlias.__mro_entries__",
    ),
    (
        "__instancecheck__",
        "typing._SpecialGenericAlias.__instancecheck__",
    ),
    (
        "__subclasscheck__",
        "typing._SpecialGenericAlias.__subclasscheck__",
    ),
    ("__reduce__", "typing._SpecialGenericAlias.__reduce__"),
    ("__call__", "typing._BaseGenericAlias.__call__"),
    ("__or__", "typing._BaseGenericAlias.__or__"),
    ("__ror__", "typing._BaseGenericAlias.__ror__"),
    ("__getattr__", "typing._BaseGenericAlias.__getattr__"),
];

/// `_DeprecatedGenericAlias` (`typing.ByteString`) only overrides the
/// instance check so it can emit CPython's `DeprecationWarning`.
const DEPRECATED_GENERIC_ALIAS_METHODS: &[(&str, &str)] = &[(
    "__instancecheck__",
    "typing._DeprecatedGenericAlias.__instancecheck__",
)];

/// (method-short, registry-name) pairs for `_TypingAlias`.
const TYPING_ALIAS_METHODS: &[(&str, &str)] = &[
    ("__repr__", "typing._TypingAlias.__repr__"),
    ("__init__", "typing._TypingAlias.__init__"),
    ("__class_getitem__", "typing._TypingAlias.__class_getitem__"),
];

// `typing.Generic` is backed by `_typing` and remains identical across a
// `typing` re-import in CPython 3.12. Keep that one class thread-stable while
// every Python-owned class below is generation-local.
//
// Thread-local justification:
// (a) Why `thread_local!`: Holds `!Send` `Rc`/`Weak<RefCell<PyClass>>` and
//     `Weak<RefCell<PyInstance>>` entries for `typing.Generic` and weak
//     per-import `typing` module generations.
// (b) Multi-interpreter / multi-threaded impact: Weak generation records keep
//     re-imported `typing` modules isolated per import on a thread (while
//     sharing the immutable `Generic` base); separate threads are isolated.
pyrust_core::gil_local! {
    static STABLE_GENERIC_CLASS: Rc<RefCell<PyClass>> = {
        let mut attrs: IndexMap<String, Value> = IndexMap::new();
        attrs.insert(
            "__class_getitem__".to_string(),
            Value::builtin_function("typing._generic_cgi"),
        );
        attrs.insert("__module__".to_string(), Value::string("typing"));
        Rc::new(RefCell::new(PyClass::new("Generic", "Generic", None, attrs)))
    };

    static TYPING_GENERATIONS: RefCell<Vec<TypingGeneration>> =
        const { RefCell::new(Vec::new()) };
}

#[derive(Default)]
struct TypingGeneration {
    any_meta_class: Weak<RefCell<PyClass>>,
    any_class: Weak<RefCell<PyClass>>,
    typing_alias_class: Weak<RefCell<PyClass>>,
    generic_alias_class: Weak<RefCell<PyClass>>,
    special_generic_alias_class: Weak<RefCell<PyClass>>,
    deprecated_generic_alias_class: Weak<RefCell<PyClass>>,
    generic_class: Weak<RefCell<PyClass>>,
    protocol_class: Weak<RefCell<PyClass>>,
    namedtuple_marker_class: Weak<RefCell<PyClass>>,
    typeddict_marker_class: Weak<RefCell<PyClass>>,
    /// The macro-declared classes of this import, registered by
    /// `post_load_init` once `module()` has built them.
    native_classes: HashMap<NativeClass, Weak<RefCell<PyClass>>>,
    special_forms: HashMap<&'static str, Weak<RefCell<PyClass>>>,
    legacy_aliases: HashMap<&'static str, Weak<RefCell<PyClass>>>,
}

/// The natively declared `typing` classes the port recognises by identity.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum NativeClass {
    SpecialForm,
    ForwardRef,
    NewType,
    Annotated,
    AnnotatedAlias,
    UnpackGenericAlias,
    ConcatenateGenericAlias,
    TypedDictMeta,
}

impl TypingGeneration {
    fn has_live_owned_value(&self) -> bool {
        self.any_class.strong_count() > 0
            || self.any_meta_class.strong_count() > 0
            || self
                .native_classes
                .values()
                .any(|class| class.strong_count() > 0)
            || self.typing_alias_class.strong_count() > 0
            || self.generic_alias_class.strong_count() > 0
            || self.special_generic_alias_class.strong_count() > 0
            || self.deprecated_generic_alias_class.strong_count() > 0
            || self.protocol_class.strong_count() > 0
            || self.namedtuple_marker_class.strong_count() > 0
            || self.typeddict_marker_class.strong_count() > 0
            || self
                .special_forms
                .values()
                .any(|class| class.strong_count() > 0)
            || self
                .legacy_aliases
                .values()
                .any(|class| class.strong_count() > 0)
    }
}

pub(super) fn stable_generic_class() -> Rc<RefCell<PyClass>> {
    STABLE_GENERIC_CLASS.with(Rc::clone)
}

pub(super) fn start_typing_generation() {
    let generic = stable_generic_class();
    TYPING_GENERATIONS.with(|generations| {
        let mut generations = generations.borrow_mut();
        generations.retain(TypingGeneration::has_live_owned_value);
        generations.push(TypingGeneration {
            generic_class: Rc::downgrade(&generic),
            ..TypingGeneration::default()
        });
    });
}

fn ensure_typing_generation() {
    let empty = TYPING_GENERATIONS.with(|generations| generations.borrow().is_empty());
    if empty {
        start_typing_generation();
    }
}

fn current_generation_class(
    lookup: impl Fn(&TypingGeneration) -> Option<Rc<RefCell<PyClass>>>,
    store: impl FnOnce(&mut TypingGeneration, Weak<RefCell<PyClass>>),
    build: impl FnOnce() -> Rc<RefCell<PyClass>>,
) -> Rc<RefCell<PyClass>> {
    ensure_typing_generation();
    if let Some(class) =
        TYPING_GENERATIONS.with(|generations| generations.borrow().last().and_then(&lookup))
    {
        return class;
    }
    let class = build();
    TYPING_GENERATIONS.with(|generations| {
        let mut generations = generations.borrow_mut();
        let generation = generations
            .last_mut()
            .expect("typing generation was ensured before class construction");
        store(generation, Rc::downgrade(&class));
    });
    class
}

fn build_method_class(
    name: &'static str,
    methods: &'static [(&'static str, &'static str)],
) -> Rc<RefCell<PyClass>> {
    let mut attrs: IndexMap<String, Value> = IndexMap::new();
    for (method, reg_name) in methods {
        attrs.insert((*method).to_string(), Value::builtin_function(reg_name));
    }
    attrs.insert("__module__".to_string(), Value::string("typing"));
    Rc::new(RefCell::new(PyClass::new(name, name, None, attrs)))
}

fn build_any_meta_class() -> Rc<RefCell<PyClass>> {
    let type_class = crate::interpreter::type_class_singleton();
    let mut attrs: IndexMap<String, Value> = IndexMap::new();
    for (method, reg_name) in ANY_META_METHODS {
        attrs.insert((*method).to_string(), Value::builtin_function(reg_name));
    }
    attrs.insert("__module__".to_string(), Value::string("typing"));
    let class = Rc::new(RefCell::new(PyClass::new(
        "_AnyMeta",
        "_AnyMeta",
        Some(Rc::clone(&type_class)),
        attrs,
    )));
    type_class
        .borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&class));
    class
}

fn current_any_meta_class() -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.any_meta_class.upgrade(),
        |generation, class| generation.any_meta_class = class,
        build_any_meta_class,
    )
}

/// `class Any(metaclass=_AnyMeta)` of the current import.
pub(super) fn current_any_class() -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.any_class.upgrade(),
        |generation, class| generation.any_class = class,
        || {
            let meta = current_any_meta_class();
            let class = build_method_class("Any", ANY_METHODS);
            class.borrow_mut().metatype = Some(meta);
            class
        },
    )
}

/// True when `class` is bare `typing.Any` from any live import.
pub(super) fn is_any_class(class: &Rc<RefCell<PyClass>>) -> bool {
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().any(|generation| {
            generation
                .any_class
                .upgrade()
                .is_some_and(|any| Rc::ptr_eq(&any, class))
        })
    })
}

/// True when `value` is bare `typing.Any` from any live import.
pub(super) fn is_any_value(value: &Value) -> bool {
    match value.kind() {
        crate::value::ValueKind::PyClass(class) => is_any_class(class),
        _ => false,
    }
}

/// Record the macro-declared class `class` as this import's `kind`.
pub(super) fn register_native_class(kind: NativeClass, class: &Rc<RefCell<PyClass>>) {
    ensure_typing_generation();
    TYPING_GENERATIONS.with(|generations| {
        let mut generations = generations.borrow_mut();
        let generation = generations
            .last_mut()
            .expect("typing generation was ensured before class registration");
        generation.native_classes.insert(kind, Rc::downgrade(class));
    });
}

/// The `kind` class of the most recent import that registered one.
pub(super) fn current_native_class(kind: NativeClass) -> Option<Rc<RefCell<PyClass>>> {
    TYPING_GENERATIONS.with(|generations| {
        generations
            .borrow()
            .iter()
            .rev()
            .find_map(|generation| generation.native_classes.get(&kind).and_then(Weak::upgrade))
    })
}

/// The `kind` class of the import that owns `anchor` (one of its
/// macro-declared classes), else of the most recent import: an old
/// module's `Annotated[...]` / `Unpack[...]` build that module's aliases.
pub(super) fn paired_native_class(
    anchor: &Rc<RefCell<PyClass>>,
    kind: NativeClass,
) -> Option<Rc<RefCell<PyClass>>> {
    TYPING_GENERATIONS
        .with(|generations| {
            generations.borrow().iter().find_map(|generation| {
                let owns_anchor = generation
                    .native_classes
                    .values()
                    .filter_map(Weak::upgrade)
                    .any(|class| Rc::ptr_eq(&class, anchor));
                if owns_anchor {
                    generation.native_classes.get(&kind).and_then(Weak::upgrade)
                } else {
                    None
                }
            })
        })
        .or_else(|| current_native_class(kind))
}

/// True when `class` is (a subclass of) the `kind` class of any live import.
pub(super) fn is_native_class(kind: NativeClass, class: &Rc<RefCell<PyClass>>) -> bool {
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().any(|generation| {
            generation
                .native_classes
                .get(&kind)
                .and_then(Weak::upgrade)
                .is_some_and(|native| crate::interpreter::class_is_subclass_of(class, &native))
        })
    })
}

/// True when `class` IS the `kind` class of any live import.
pub(super) fn is_exact_native_class(kind: NativeClass, class: &Rc<RefCell<PyClass>>) -> bool {
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().any(|generation| {
            generation
                .native_classes
                .get(&kind)
                .and_then(Weak::upgrade)
                .is_some_and(|native| Rc::ptr_eq(class, &native))
        })
    })
}

/// `isinstance(value, <kind class>)` for any live import.
pub(super) fn is_native_instance(kind: NativeClass, value: &Value) -> bool {
    match value.kind() {
        crate::value::ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            is_native_class(kind, &class)
        }
        _ => false,
    }
}

pub(super) fn current_typing_alias_class() -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.typing_alias_class.upgrade(),
        |generation, class| generation.typing_alias_class = class,
        || build_method_class("_TypingAlias", TYPING_ALIAS_METHODS),
    )
}

pub(super) fn current_generic_alias_class() -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.generic_alias_class.upgrade(),
        |generation, class| generation.generic_alias_class = class,
        || build_method_class("_GenericAlias", GENERIC_ALIAS_METHODS),
    )
}

pub(super) fn current_special_generic_alias_class() -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.special_generic_alias_class.upgrade(),
        |generation, class| generation.special_generic_alias_class = class,
        || build_method_class("_SpecialGenericAlias", SPECIAL_GENERIC_ALIAS_METHODS),
    )
}

fn build_deprecated_generic_alias_class() -> Rc<RefCell<PyClass>> {
    let base = current_special_generic_alias_class();
    let mut attrs: IndexMap<String, Value> = IndexMap::new();
    for (method, reg_name) in DEPRECATED_GENERIC_ALIAS_METHODS {
        attrs.insert((*method).to_string(), Value::builtin_function(reg_name));
    }
    attrs.insert("__module__".to_string(), Value::string("typing"));
    let class = Rc::new(RefCell::new(PyClass::new(
        "_DeprecatedGenericAlias",
        "_DeprecatedGenericAlias",
        Some(Rc::clone(&base)),
        attrs,
    )));
    base.borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&class));
    class
}

pub(super) fn current_deprecated_generic_alias_class() -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.deprecated_generic_alias_class.upgrade(),
        |generation, class| generation.deprecated_generic_alias_class = class,
        build_deprecated_generic_alias_class,
    )
}

/// True when `class` is (a subclass of) `_SpecialGenericAlias` from any live
/// `typing` import, i.e. `isinstance(x, typing._SpecialGenericAlias)`.
pub(super) fn is_special_generic_alias_class(class: &Rc<RefCell<PyClass>>) -> bool {
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().any(|generation| {
            generation
                .special_generic_alias_class
                .upgrade()
                .is_some_and(|special| crate::interpreter::class_is_subclass_of(class, &special))
        })
    })
}

/// True when `class` is (a subclass of) `_DeprecatedGenericAlias` from any
/// live `typing` import.
pub(super) fn is_deprecated_generic_alias_class(class: &Rc<RefCell<PyClass>>) -> bool {
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().any(|generation| {
            generation
                .deprecated_generic_alias_class
                .upgrade()
                .is_some_and(|deprecated| {
                    crate::interpreter::class_is_subclass_of(class, &deprecated)
                })
        })
    })
}

/// True when `class` is (a subclass of) `_GenericAlias` from any live `typing`
/// import, i.e. `isinstance(x, typing._GenericAlias)`.
pub(super) fn is_generic_alias_class(class: &Rc<RefCell<PyClass>>) -> bool {
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().any(|generation| {
            generation
                .generic_alias_class
                .upgrade()
                .is_some_and(|alias| crate::interpreter::class_is_subclass_of(class, &alias))
        })
    })
}

/// True when `class` IS `_GenericAlias` (not a subclass) of any live import.
pub(super) fn is_generic_alias_class_exact(class: &Rc<RefCell<PyClass>>) -> bool {
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().any(|generation| {
            generation
                .generic_alias_class
                .upgrade()
                .is_some_and(|alias| Rc::ptr_eq(class, &alias))
        })
    })
}

pub(super) fn current_generic_class() -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.generic_class.upgrade(),
        |generation, class| generation.generic_class = class,
        stable_generic_class,
    )
}

fn build_protocol_class() -> Rc<RefCell<PyClass>> {
    let generic = current_generic_class();
    let mut attrs: IndexMap<String, Value> = IndexMap::new();
    attrs.insert(
        "__class_getitem__".to_string(),
        Value::builtin_function("typing._protocol_cgi"),
    );
    attrs.insert("__module__".to_string(), Value::string("typing"));
    attrs.insert("_is_protocol".to_string(), Value::bool_(true));
    attrs.insert("_is_runtime_protocol".to_string(), Value::bool_(false));
    let protocol = Rc::new(RefCell::new(PyClass::new(
        "Protocol",
        "Protocol",
        Some(Rc::clone(&generic)),
        attrs,
    )));
    generic
        .borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(&protocol));
    protocol
}

pub(super) fn current_protocol_class() -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.protocol_class.upgrade(),
        |generation, class| generation.protocol_class = class,
        build_protocol_class,
    )
}

fn build_typing_marker(
    name: &'static str,
    kind: pyrust_builtins::typing_marker::TypingMarkerKind,
) -> Rc<RefCell<PyClass>> {
    let class = build_method_class(name, &[]);
    pyrust_builtins::typing_marker::register(&class, kind);
    class
}

pub(super) fn current_namedtuple_marker_class() -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.namedtuple_marker_class.upgrade(),
        |generation, class| generation.namedtuple_marker_class = class,
        || {
            build_typing_marker(
                "NamedTuple",
                pyrust_builtins::typing_marker::TypingMarkerKind::NamedTuple,
            )
        },
    )
}

pub(super) fn current_typeddict_marker_class() -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.typeddict_marker_class.upgrade(),
        |generation, class| generation.typeddict_marker_class = class,
        || {
            build_typing_marker(
                "TypedDict",
                pyrust_builtins::typing_marker::TypingMarkerKind::TypedDict,
            )
        },
    )
}

pub(super) fn protocol_classes() -> Vec<Rc<RefCell<PyClass>>> {
    TYPING_GENERATIONS.with(|generations| {
        let mut generations = generations.borrow_mut();
        let classes = generations
            .iter()
            .filter_map(|generation| generation.protocol_class.upgrade())
            .collect();
        generations.retain(TypingGeneration::has_live_owned_value);
        classes
    })
}

/// True if `class` belongs to any live `typing.Protocol` generation.
pub(crate) fn is_protocol_subclass(class: &Rc<RefCell<PyClass>>) -> bool {
    protocol_classes()
        .iter()
        .any(|protocol| crate::interpreter::class_is_subclass_of(class, protocol))
}

/// True if `class` is a bare marker from any live Protocol generation.
pub(crate) fn is_protocol_marker_class(class: &Rc<RefCell<PyClass>>) -> bool {
    protocol_classes()
        .iter()
        .any(|protocol| Rc::ptr_eq(class, protocol))
}

pub(super) fn current_special_form_class(
    name: &'static str,
    build: impl FnOnce() -> Rc<RefCell<PyClass>>,
) -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.special_forms.get(name).and_then(Weak::upgrade),
        |generation, class| {
            generation.special_forms.insert(name, class);
        },
        build,
    )
}

/// True when `class` is a subscriptable special form from any live import.
pub(super) fn is_special_form_class(class: &Rc<RefCell<PyClass>>) -> bool {
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().any(|generation| {
            generation
                .special_forms
                .values()
                .filter_map(Weak::upgrade)
                .any(|registered| Rc::ptr_eq(&registered, class))
        })
    })
}

pub(super) fn paired_special_form_class(
    receiver: &Value,
    target: &str,
) -> Option<Rc<RefCell<PyClass>>> {
    let crate::value::ValueKind::PyClass(receiver_class) = receiver.kind() else {
        return None;
    };
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().find_map(|generation| {
            let owns_receiver = generation
                .special_forms
                .values()
                .filter_map(Weak::upgrade)
                .any(|class| Rc::ptr_eq(&class, receiver_class));
            if owns_receiver {
                generation.special_forms.get(target).and_then(Weak::upgrade)
            } else {
                None
            }
        })
    })
}

pub(super) fn is_union_class(value: &Value) -> bool {
    let crate::value::ValueKind::PyClass(class) = value.kind() else {
        return false;
    };
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().any(|generation| {
            generation
                .special_forms
                .get("Union")
                .and_then(Weak::upgrade)
                .is_some_and(|union| Rc::ptr_eq(class, &union))
        })
    })
}

pub(super) fn current_legacy_alias_class(
    name: &'static str,
    build: impl FnOnce() -> Rc<RefCell<PyClass>>,
) -> Rc<RefCell<PyClass>> {
    current_generation_class(
        |generation| generation.legacy_aliases.get(name).and_then(Weak::upgrade),
        |generation, class| {
            generation.legacy_aliases.insert(name, class);
        },
        build,
    )
}

pub(super) fn is_legacy_alias_class(class: &Rc<RefCell<PyClass>>) -> bool {
    TYPING_GENERATIONS.with(|generations| {
        generations.borrow().iter().any(|generation| {
            generation
                .legacy_aliases
                .values()
                .filter_map(Weak::upgrade)
                .any(|registered| Rc::ptr_eq(&registered, class))
        })
    })
}
