//! `post_load_init`: wire the macro-declared classes of a fresh `typing`
//! import into CPython 3.12.3's module namespace.

use std::cell::RefCell;
use std::rc::Rc;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value, ValueKind};

use super::generation::{self, NativeClass};
use super::support::{ClassRc, call_kw, install_module};

/// `__all__` (CPython 3.12.3 order).
const ALL: &[&str] = &[
    "Annotated",
    "Any",
    "Callable",
    "ClassVar",
    "Concatenate",
    "Final",
    "ForwardRef",
    "Generic",
    "Literal",
    "Optional",
    "ParamSpec",
    "Protocol",
    "Tuple",
    "Type",
    "TypeVar",
    "TypeVarTuple",
    "Union",
    "AbstractSet",
    "ByteString",
    "Container",
    "ContextManager",
    "Hashable",
    "ItemsView",
    "Iterable",
    "Iterator",
    "KeysView",
    "Mapping",
    "MappingView",
    "MutableMapping",
    "MutableSequence",
    "MutableSet",
    "Sequence",
    "Sized",
    "ValuesView",
    "Awaitable",
    "AsyncIterator",
    "AsyncIterable",
    "Coroutine",
    "Collection",
    "AsyncGenerator",
    "AsyncContextManager",
    "Reversible",
    "SupportsAbs",
    "SupportsBytes",
    "SupportsComplex",
    "SupportsFloat",
    "SupportsIndex",
    "SupportsInt",
    "SupportsRound",
    "ChainMap",
    "Counter",
    "Deque",
    "Dict",
    "DefaultDict",
    "List",
    "OrderedDict",
    "Set",
    "FrozenSet",
    "NamedTuple",
    "TypedDict",
    "Generator",
    "BinaryIO",
    "IO",
    "Match",
    "Pattern",
    "TextIO",
    "AnyStr",
    "assert_type",
    "assert_never",
    "cast",
    "clear_overloads",
    "dataclass_transform",
    "final",
    "get_args",
    "get_origin",
    "get_overloads",
    "get_type_hints",
    "is_typeddict",
    "LiteralString",
    "Never",
    "NewType",
    "no_type_check",
    "no_type_check_decorator",
    "NoReturn",
    "NotRequired",
    "overload",
    "override",
    "ParamSpecArgs",
    "ParamSpecKwargs",
    "Required",
    "reveal_type",
    "runtime_checkable",
    "Self",
    "Text",
    "TYPE_CHECKING",
    "TypeAlias",
    "TypeGuard",
    "TypeAliasType",
    "Unpack",
];

/// The `_SpecialGenericAlias` table: `(name, module, attribute, nparams,
/// explicit name)`, in CPython's order.
const SPECIAL_ALIASES: &[(&str, &str, &str, i64, bool)] = &[
    ("Hashable", "collections.abc", "Hashable", 0, false),
    ("Awaitable", "collections.abc", "Awaitable", 1, false),
    ("Coroutine", "collections.abc", "Coroutine", 3, false),
    (
        "AsyncIterable",
        "collections.abc",
        "AsyncIterable",
        1,
        false,
    ),
    (
        "AsyncIterator",
        "collections.abc",
        "AsyncIterator",
        1,
        false,
    ),
    ("Iterable", "collections.abc", "Iterable", 1, false),
    ("Iterator", "collections.abc", "Iterator", 1, false),
    ("Reversible", "collections.abc", "Reversible", 1, false),
    ("Sized", "collections.abc", "Sized", 0, false),
    ("Container", "collections.abc", "Container", 1, false),
    ("Collection", "collections.abc", "Collection", 1, false),
    ("AbstractSet", "collections.abc", "Set", 1, true),
    ("MutableSet", "collections.abc", "MutableSet", 1, false),
    ("Mapping", "collections.abc", "Mapping", 2, false),
    (
        "MutableMapping",
        "collections.abc",
        "MutableMapping",
        2,
        false,
    ),
    ("Sequence", "collections.abc", "Sequence", 1, false),
    (
        "MutableSequence",
        "collections.abc",
        "MutableSequence",
        1,
        false,
    ),
    ("Deque", "collections", "deque", 1, true),
    ("MappingView", "collections.abc", "MappingView", 1, false),
    ("KeysView", "collections.abc", "KeysView", 1, false),
    ("ItemsView", "collections.abc", "ItemsView", 2, false),
    ("ValuesView", "collections.abc", "ValuesView", 1, false),
    (
        "ContextManager",
        "contextlib",
        "AbstractContextManager",
        1,
        true,
    ),
    (
        "AsyncContextManager",
        "contextlib",
        "AbstractAsyncContextManager",
        1,
        true,
    ),
    ("DefaultDict", "collections", "defaultdict", 2, true),
    ("OrderedDict", "collections", "OrderedDict", 2, false),
    ("Counter", "collections", "Counter", 1, false),
    ("ChainMap", "collections", "ChainMap", 2, false),
    ("Generator", "collections.abc", "Generator", 3, false),
    (
        "AsyncGenerator",
        "collections.abc",
        "AsyncGenerator",
        2,
        false,
    ),
    ("Pattern", "re", "Pattern", 1, false),
    ("Match", "re", "Match", 1, false),
];

/// Names of macro-declared items that CPython's `typing` does not expose.
const HIDDEN: &[&str] = &[
    "_AbstractMethod",
    "_NoTypeCheckDecorated",
    "_TpCacheWrapped",
    "_DataclassTransformDecorator",
    "_newtype_dummy_init_subclass",
    "_annotated_cgi",
    // The runtime's `NamedTuple` / `TypedDict` adapter calls these by
    // registry name.
    "_namedtuple_functional",
    "_build_namedtuple_class",
    "_typeddict_functional",
    "_build_typeddict_class",
];

fn attr(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .get_attr_value(name)
        .ok_or_else(|| PyError::runtime(format!("typing: missing member {name}")))
}

fn class_attr(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    match attr(module, name)?.kind() {
        ValueKind::PyClass(class) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("typing: {name} is not a class"))),
    }
}

fn set(module: &Rc<RefCell<PyModule>>, name: &str, value: Value) {
    module.borrow_mut().insert_attr(name.to_string(), value);
}

fn set_class_attr(class: &ClassRc, name: &str, value: Value) {
    let mut borrow = class.borrow_mut();
    borrow.attrs.insert(name.to_string(), value);
    borrow.bump_mutation_version();
}

fn doc_value(name: &str) -> Value {
    super::docs::member(name).map_or_else(Value::none, Value::string)
}

/// A module-level `TypeVar(name, *constraints, **kw)` owned by `typing`.
fn typevar(
    interp: &mut Interpreter,
    typevar_class: &Value,
    name: &str,
    constraints: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut pos = vec![Value::string(name)];
    pos.extend_from_slice(constraints);
    let tv = call_kw(interp, typevar_class.clone(), &pos, kw)?;
    interp.assign_attr(tv.clone(), "__module__", Value::string("typing"))?;
    Ok(tv)
}

/// Wire one fresh `typing` module.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // `Generic` subclasses can only be created once `typing` is imported, so
    // installing CPython's `Generic.__init_subclass__` bookkeeping here
    // (before this module's own `class IO(Generic[AnyStr])`) covers every one.
    crate::interpreter::install_generic_subclass_hook(super::aliases::init_generic_subclass);
    crate::interpreter::install_typing_union_hook(super::special_aliases::typing_union_hook);
    install_module(module);

    // ── Native classes ──────────────────────────────────────────────────
    for (name, kind) in [
        ("_SpecialForm", NativeClass::SpecialForm),
        ("ForwardRef", NativeClass::ForwardRef),
        ("NewType", NativeClass::NewType),
        ("Annotated", NativeClass::Annotated),
        ("_AnnotatedAlias", NativeClass::AnnotatedAlias),
        ("_UnpackGenericAlias", NativeClass::UnpackGenericAlias),
        (
            "_ConcatenateGenericAlias",
            NativeClass::ConcatenateGenericAlias,
        ),
        ("_TypedDictMeta", NativeClass::TypedDictMeta),
    ] {
        generation::register_native_class(kind, &class_attr(module, name)?);
    }
    for name in [
        "_AbstractMethod",
        "_NoTypeCheckDecorated",
        "_TpCacheWrapped",
        "_DataclassTransformDecorator",
    ] {
        super::decorators::register_hidden_class(name, &class_attr(module, name)?);
    }
    let generic_alias = generation::current_generic_alias_class();
    for name in [
        "_AnnotatedAlias",
        "_UnpackGenericAlias",
        "_ConcatenateGenericAlias",
    ] {
        let class = class_attr(module, name)?;
        link_class_bases(&class, vec![Rc::clone(&generic_alias)]);
        // `_NotIterable`: `__iter__ = None`.
        if name == "_AnnotatedAlias" {
            set_class_attr(&class, "__iter__", Value::none());
            set_class_attr(&class, "__doc__", Value::none());
        }
    }
    // `type(Union[int, str])` is `_UnionGenericAlias`, a `_GenericAlias`
    // (and `_NotIterable`) subclass.
    let union_alias = class_attr(module, "_UnionGenericAlias")?;
    link_class_bases(&union_alias, vec![Rc::clone(&generic_alias)]);
    set_class_attr(&union_alias, "__iter__", Value::none());
    pyrust_builtins::generic_alias::register_union_alias_class(&union_alias);
    let typeddict_meta = class_attr(module, "_TypedDictMeta")?;
    link_class_bases(
        &typeddict_meta,
        vec![crate::interpreter::type_class_singleton()],
    );
    for (name, names) in super::structural::namedtuple_name_sets(interp)? {
        set(module, name, names);
    }
    let special_form = class_attr(module, "_SpecialForm")?;
    set_class_attr(&special_form, "__iter__", Value::none());
    let final_mixin = class_attr(module, "_Final")?;
    link_class_bases(&special_form, vec![Rc::clone(&final_mixin)]);
    set_class_attr(
        &final_mixin,
        "__slots__",
        Value::tuple(vec![Value::string("__weakref__")]),
    );
    set_class_attr(&final_mixin, "__doc__", doc_value("_Final"));
    let annotated = class_attr(module, "Annotated")?;
    set_class_attr(
        &annotated,
        "__class_getitem__",
        Value::builtin_function("typing._annotated_cgi"),
    );
    set_class_attr(&annotated, "__slots__", Value::tuple(vec![]));
    for (name, class) in [
        ("Annotated", Rc::clone(&annotated)),
        ("ForwardRef", class_attr(module, "ForwardRef")?),
        ("NewType", class_attr(module, "NewType")?),
        ("Any", generation::current_any_class()),
        ("Protocol", generation::current_protocol_class()),
        ("Generic", generation::stable_generic_class()),
        ("NamedTuple", generation::current_namedtuple_marker_class()),
        ("TypedDict", generation::current_typeddict_marker_class()),
    ] {
        set_class_attr(&class, "__doc__", doc_value(name));
    }

    // ── Runtime type-parameter classes ──────────────────────────────────
    // The macro-generated class only owns the `typing.TypeVar.__init__`
    // registry body.  Python-visible identity belongs to the runtime
    // singletons so PEP 695 parameters, manual construction, retained
    // factories, and a re-imported `typing` module all agree.
    let typevar_class = Value::py_class(crate::interpreter::typevar_class_singleton());
    set(module, "TypeVar", typevar_class.clone());
    set(
        module,
        "ParamSpec",
        Value::py_class(crate::interpreter::paramspec_class_singleton()),
    );
    set(
        module,
        "ParamSpecArgs",
        Value::py_class(crate::interpreter::paramspec_args_class_singleton()),
    );
    set(
        module,
        "ParamSpecKwargs",
        Value::py_class(crate::interpreter::paramspec_kwargs_class_singleton()),
    );
    set(
        module,
        "TypeVarTuple",
        Value::py_class(crate::interpreter::typevartuple_class_singleton()),
    );
    set(
        module,
        "TypeAliasType",
        Value::py_class(crate::interpreter::type_alias_class_singleton()),
    );

    // `class _AnyMeta(type)`, the metaclass of `Any`.
    if let Some(any_meta) = generation::current_any_class().borrow().metatype.clone() {
        set(module, "_AnyMeta", Value::py_class(any_meta));
    }

    // ── Special forms ───────────────────────────────────────────────────
    for name in super::forms::SPECIAL_FORMS {
        set(
            module,
            name,
            super::forms::make_special_form(&special_form, name),
        );
    }

    // ── Module-level type variables ─────────────────────────────────────
    let truthy = Value::bool_(true);
    for (name, kw) in [
        ("T", vec![]),
        ("KT", vec![]),
        ("VT", vec![]),
        ("T_co", vec![("covariant", truthy.clone())]),
        ("V_co", vec![("covariant", truthy.clone())]),
        ("VT_co", vec![("covariant", truthy.clone())]),
        ("T_contra", vec![("contravariant", truthy.clone())]),
        (
            "CT_co",
            vec![
                ("covariant", truthy.clone()),
                (
                    "bound",
                    Value::py_class(crate::interpreter::type_class_singleton()),
                ),
            ],
        ),
    ] {
        let tv = typevar(interp, &typevar_class, name, &[], &kw)?;
        set(module, name, tv);
    }
    let builtins = interp.load_module("builtins")?;
    let bytes = interp.get_attr(&builtins, "bytes")?;
    let str_class = interp.get_attr(&builtins, "str")?;
    let any_str = typevar(
        interp,
        &typevar_class,
        "AnyStr",
        &[bytes, str_class.clone()],
        &[],
    )?;
    set(module, "AnyStr", any_str);

    // ── Generic versions of the collections ABCs ────────────────────────
    let special_alias_class = Value::py_class(generation::current_special_generic_alias_class());
    for (name, source_module, source_attr, nparams, named) in SPECIAL_ALIASES {
        if *name == "Deque" {
            // `ByteString` precedes `Deque` in CPython's namespace.
            let abc = interp.load_module("collections.abc")?;
            let byte_string = interp.get_attr(&abc, "ByteString")?;
            let deprecated = Value::py_class(generation::current_deprecated_generic_alias_class());
            let alias = call_kw(
                interp,
                deprecated,
                &[byte_string, Value::int(0)],
                &[(
                    "removal_version",
                    Value::tuple(vec![Value::int(3), Value::int(14)]),
                )],
            )?;
            set(module, "ByteString", alias);
        }
        let source = interp.load_module(source_module)?;
        let origin = interp.get_attr(&source, source_attr)?;
        let kw: Vec<(&str, Value)> = if *named {
            vec![("name", Value::string(*name))]
        } else {
            Vec::new()
        };
        let alias = call_kw(
            interp,
            special_alias_class.clone(),
            &[origin, Value::int(*nparams)],
            &kw,
        )?;
        set(module, name, alias);
    }

    // Python-version-specific alias (Python 2: unicode; Python 3: str).
    set(module, "Text", str_class);

    // ── Protocols and IO classes ────────────────────────────────────────
    let abstract_method = class_attr(module, "_AbstractMethod")?;
    for (name, class) in super::protocols::build_module_classes(interp, &abstract_method)? {
        set(module, name, class);
    }

    install_pseudo_submodules(interp, module)?;

    set(
        module,
        "__all__",
        Value::list(ALL.iter().map(|name| Value::string(*name)).collect()),
    );
    set(module, "__doc__", Value::string(super::docs::MODULE));
    hide_internal_names(module);
    Ok(())
}

/// The deprecated `typing.io` / `typing.re` wrapper namespaces: classes of
/// the `_DeprecatedType` metaclass, also published in `sys.modules`.
fn install_pseudo_submodules(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let type_class = Value::py_class(crate::interpreter::type_class_singleton());
    let new_class = |interp: &mut Interpreter,
                     meta: Value,
                     name: &str,
                     bases: Vec<Value>,
                     entries: Vec<(&str, Value)>|
     -> Result<Value> {
        let ns = super::support::new_dict();
        super::support::dict_set(&ns, "__module__", Value::string("typing"))?;
        for (key, value) in entries {
            super::support::dict_set(&ns, key, value)?;
        }
        let class = super::support::call(
            interp,
            meta,
            &[Value::string(name), Value::tuple(bases), ns],
        )?;
        interp.assign_attr(class.clone(), "__module__", Value::string("typing"))?;
        Ok(class)
    };
    let deprecated_type = new_class(
        interp,
        type_class.clone(),
        "_DeprecatedType",
        vec![type_class],
        Vec::new(),
    )?;
    set(module, "_DeprecatedType", deprecated_type.clone());
    let sys = interp.load_module("sys")?;
    let modules = interp.get_attr(&sys, "modules")?;
    for (name, doc, members) in [
        (
            "io",
            "Wrapper namespace for IO generic classes.",
            &["IO", "TextIO", "BinaryIO"][..],
        ),
        (
            "re",
            "Wrapper namespace for re type aliases.",
            &["Pattern", "Match"][..],
        ),
    ] {
        let mut entries: Vec<(&str, Value)> = vec![
            ("__doc__", Value::string(doc)),
            (
                "__all__",
                Value::list(
                    members
                        .iter()
                        .map(|member| Value::string(*member))
                        .collect(),
                ),
            ),
        ];
        for member in members {
            entries.push((member, attr(module, member)?));
        }
        let namespace = new_class(interp, deprecated_type.clone(), name, Vec::new(), entries)?;
        let qualified = format!("typing.{name}");
        interp.assign_attr(namespace.clone(), "__name__", Value::string(&qualified))?;
        crate::builtin_modules::operator::setitem_value(
            interp,
            modules.clone(),
            Value::string(qualified),
            namespace.clone(),
        )?;
        set(module, name, namespace);
    }
    Ok(())
}

/// Drop the registry-only entries (`_GenericAlias.__repr__`, `_union_cgi`,
/// the hidden helper classes, ...) from the module namespace.
fn hide_internal_names(module: &Rc<RefCell<PyModule>>) {
    let names: Vec<String> = module
        .borrow()
        .attrs_snapshot()
        .keys()
        .filter(|name| {
            name.contains('.')
                || (name.starts_with('_') && name.ends_with("_cgi"))
                || HIDDEN.contains(&name.as_str())
        })
        .cloned()
        .collect();
    let mut borrow = module.borrow_mut();
    for name in names {
        borrow.remove_attr(&name);
    }
}
