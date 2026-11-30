// `dataclasses` module — 100% native Rust port of CPython 3.12.3's
// `Lib/dataclasses.py` (issues #2610, #3155, #3554); no Python source is
// injected.
//
// The public surface is the source's: the `@dataclass` decorator (bare or
// called with `init`, `repr`, `eq`, `order`, `unsafe_hash`, `frozen`,
// `match_args`, `kw_only`, `slots`, `weakref_slot`), `field()`, `Field`,
// `FrozenInstanceError`, `InitVar`, `KW_ONLY`, `MISSING`, `fields`,
// `asdict`, `astuple`, `make_dataclass`, `replace` and `is_dataclass`, plus
// the private helpers other code reaches for (`_FIELD`, `_FIELD_CLASSVAR`,
// `_FIELD_INITVAR`, `_FIELDS`, `_PARAMS`, `_DataclassParams`,
// `_HAS_DEFAULT_FACTORY`, `_process_class`, `_get_field`, `_is_classvar`,
// `_is_initvar`, `_is_kw_only`, `_add_slots`, `_asdict_inner`, ...), in the
// source's namespace order with its docstrings and `def` argument errors.
//
// `_process_class` follows the source step by step: inherited fields in
// reverse MRO order, `ClassVar` / `InitVar` / `KW_ONLY` detection for real
// and string (PEP 563) annotations, the frozen-inheritance and mutable-default
// checks, `_set_new_attribute`'s never-overwrite rule, the `__hash__` action
// table, the generated `__doc__` signature, `__match_args__`, `_add_slots`
// and `abc.update_abstractmethods`.  CPython generates the methods with
// `exec`; here each generated method is a fresh native function object bound
// to a snapshot of what the source's closure captured (`bodies/dataclasses/
// methods.rs` explains the dispatch).
//
// The generated functions carry CPython's `__name__`, `__qualname__`,
// `__module__`, `__doc__` (None), `__wrapped__` (the `__repr__` wrapper) and
// `__defaults__` / `__kwdefaults__` / `__annotations__` (`__init__`); their
// `__signature__` is a lazy factory, so `inspect.signature(C)`,
// `inspect.signature(C.__init__)` and bound methods report CPython's
// signatures (`inspect` treats a native callable carrying `__signature__`
// like a Python function).
//
// Deliberate differences: the generated methods are native functions
// (`type(C.__init__)` is not `types.FunctionType`, and they expose
// `__signature__`).  The module does not import `re`, `inspect` or
// `functools` at import time (`dataclasses.re` & co. are absent) and has no
// `exec`-codegen helpers (`_create_fn`, `_init_fn`, `_repr_fn`, ...);
// `inspect` is imported only to compute a class `__doc__` the native
// signature does not cover (a custom `__new__` or metaclass `__call__`) or
// when a signature is requested.
//
// Layout of `bodies/dataclasses/`: `args` (CPython `def` argument binding),
// `support` (module state, interpreter plumbing), `field` (`Field`,
// `field()`, `InitVar`, `_DataclassParams`, the sentinels and the recursive
// repr guard), `process` (`_process_class` and its helpers), `methods` (the
// generated methods), `convert` (`fields`, `asdict`, `astuple`, `replace`),
// `make` (`make_dataclass`), `docs` (CPython's docstrings), `tests` (Rust
// unit tests).
//
// Reference: <https://docs.python.org/3.12/library/dataclasses.html>

#[path = "dataclasses/args.rs"]
mod args;
#[path = "dataclasses/convert.rs"]
mod convert;
#[path = "dataclasses/docs.rs"]
mod docs;
#[path = "dataclasses/field.rs"]
mod field;
#[path = "dataclasses/make.rs"]
mod make;
#[path = "dataclasses/methods.rs"]
mod methods;
#[path = "dataclasses/process.rs"]
mod process;
#[path = "dataclasses/support.rs"]
mod support;
#[cfg(test)]
#[path = "dataclasses/tests.rs"]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyInstance, PyModule, PySet, Value, ValueKind};

use args::bind;
use process::Options;
use support::{ClassRc, Generation, call, install_state};

/// `__all__`.
const ALL: [&str; 13] = [
    "dataclass",
    "field",
    "Field",
    "FrozenInstanceError",
    "InitVar",
    "KW_ONLY",
    "MISSING",
    "fields",
    "asdict",
    "astuple",
    "make_dataclass",
    "replace",
    "is_dataclass",
];

/// The module namespace after the import-system dunders, in CPython's order
/// (the source's names this port provides).
const NAMESPACE_ORDER: &[&str] = &[
    "sys",
    "copy",
    "types",
    "keyword",
    "itertools",
    "abc",
    "_thread",
    "FunctionType",
    "GenericAlias",
    "__all__",
    "FrozenInstanceError",
    "_HAS_DEFAULT_FACTORY_CLASS",
    "_HAS_DEFAULT_FACTORY",
    "_MISSING_TYPE",
    "MISSING",
    "_KW_ONLY_TYPE",
    "KW_ONLY",
    "_EMPTY_METADATA",
    "_FIELD_BASE",
    "_FIELD",
    "_FIELD_CLASSVAR",
    "_FIELD_INITVAR",
    "_FIELDS",
    "_PARAMS",
    "_POST_INIT_NAME",
    "_ATOMIC_TYPES",
    "InitVar",
    "Field",
    "_DataclassParams",
    "field",
    "_is_classvar",
    "_is_initvar",
    "_is_kw_only",
    "_get_field",
    "_set_qualname",
    "_set_new_attribute",
    "_process_class",
    "_dataclass_getstate",
    "_dataclass_setstate",
    "_add_slots",
    "dataclass",
    "fields",
    "_is_dataclass_instance",
    "is_dataclass",
    "asdict",
    "_asdict_inner",
    "astuple",
    "_astuple_inner",
    "make_dataclass",
    "replace",
];

/// Class dictionary orders (after `__module__`), as in CPython.
const CLASS_ORDERS: &[(&str, &[&str])] = &[
    (
        "Field",
        &[
            "__slots__",
            "__init__",
            "__repr__",
            "__set_name__",
            "__class_getitem__",
            "_field_type",
            "compare",
            "default",
            "default_factory",
            "hash",
            "init",
            "kw_only",
            "metadata",
            "name",
            "repr",
            "type",
            "__doc__",
        ],
    ),
    (
        "InitVar",
        &[
            "__slots__",
            "__init__",
            "__repr__",
            "__class_getitem__",
            "type",
            "__doc__",
        ],
    ),
    (
        "_DataclassParams",
        &[
            "__slots__",
            "__init__",
            "__repr__",
            "eq",
            "frozen",
            "init",
            "kw_only",
            "match_args",
            "order",
            "repr",
            "slots",
            "unsafe_hash",
            "weakref_slot",
            "__doc__",
        ],
    ),
];

/// Registry-only callables and helper classes CPython's module does not
/// expose.
const HIDDEN: &[&str] = &["_DataclassDecorator", "_DataclassSignature"];

/// The docstring of a native `dataclasses` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("dataclasses.")?;
    Some(match name {
        "dataclass" => Some(docs::DATACLASS_DOC),
        "field" => Some(docs::FIELD_DOC),
        "fields" => Some(docs::FIELDS_DOC),
        "asdict" => Some(docs::ASDICT_DOC),
        "astuple" => Some(docs::ASTUPLE_DOC),
        "make_dataclass" => Some(docs::MAKE_DATACLASS_DOC),
        "replace" => Some(docs::REPLACE_DOC),
        "is_dataclass" => Some(docs::IS_DATACLASS_DOC),
        "_is_dataclass_instance" => Some(docs::IS_DATACLASS_INSTANCE_DOC),
        _ => None,
    })
}

fn str_list(items: &[&str]) -> Value {
    Value::list(items.iter().map(Value::string).collect())
}

fn module_value(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .get_attr_value(name)
        .ok_or_else(|| PyError::runtime(format!("dataclasses: missing member {name}")))
}

fn module_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    match module_value(module, name)?.kind() {
        ValueKind::PyClass(class) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "dataclasses: {name} is not a class"
        ))),
    }
}

/// A plain instance of `class` with the given instance attributes.
fn new_instance(class: &ClassRc, attrs: &[(&str, Value)]) -> Value {
    let mut instance_attrs = InstanceAttrs::new();
    for (name, value) in attrs {
        instance_attrs.insert(*name, value.clone());
    }
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs: instance_attrs,
    })))
}

/// `__slots__ = (...)`: no instance `__dict__`, a `member_descriptor` per
/// slot.
fn install_slots(class: &ClassRc, slots: &[&str]) {
    let descriptors: Vec<(&str, Value)> = slots
        .iter()
        .map(|slot| {
            (
                *slot,
                pyrust_builtins::member_descriptor::member_descriptor(slot, class),
            )
        })
        .collect();
    let mut class = class.borrow_mut();
    class.slots = Some(slots.iter().map(|slot| slot.to_string()).collect());
    for (slot, descriptor) in descriptors {
        class.attrs.insert(slot.to_string(), descriptor);
    }
    class.bump_mutation_version();
}

fn reorder<S: std::hash::BuildHasher>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    order: &[&str],
) {
    for name in order {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.insert((*name).to_string(), value);
        }
    }
}

/// `frozenset(_ATOMIC_TYPES)`.
fn atomic_types(interp: &mut Interpreter) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let types = interp.load_module("types")?;
    let mut items = Vec::new();
    for name in [
        "NoneType",
        "EllipsisType",
        "NotImplementedType",
        "CodeType",
        "BuiltinFunctionType",
        "FunctionType",
    ] {
        items.push(interp.get_attr(&types, name)?);
    }
    for name in [
        "bool", "int", "float", "str", "complex", "bytes", "type", "range", "property",
    ] {
        items.push(interp.get_attr(&builtins, name)?);
    }
    let set = Value::set(PySet::default());
    for item in items {
        support::call_method(interp, &set, "add", &[item])?;
    }
    let frozenset = support::builtin(interp, "frozenset")?;
    call(interp, frozenset, &[set])
}

/// Wire one fresh `dataclasses` module.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let field_class = module_class(module, "Field")?;
    let initvar_class = module_class(module, "InitVar")?;
    let params_class = module_class(module, "_DataclassParams")?;
    install_slots(&field_class, &field::FIELD_SLOTS);
    install_slots(&initvar_class, &["type"]);
    install_slots(&params_class, &field::PARAMS_SLOTS);

    let missing = new_instance(&module_class(module, "_MISSING_TYPE")?, &[]);
    let kw_only = new_instance(&module_class(module, "_KW_ONLY_TYPE")?, &[]);
    let has_default_factory =
        new_instance(&module_class(module, "_HAS_DEFAULT_FACTORY_CLASS")?, &[]);
    let field_base = module_class(module, "_FIELD_BASE")?;
    let field_marker = new_instance(&field_base, &[("name", Value::string("_FIELD"))]);
    let classvar_marker = new_instance(&field_base, &[("name", Value::string("_FIELD_CLASSVAR"))]);
    let initvar_marker = new_instance(&field_base, &[("name", Value::string("_FIELD_INITVAR"))]);
    let proxy = support::types_attr(interp, "MappingProxyType")?;
    let empty_metadata = call(interp, proxy, &[support::new_dict()])?;
    let atomic = atomic_types(interp)?;

    install_state(Generation {
        module: Rc::clone(module),
        missing: missing.clone(),
        has_default_factory: has_default_factory.clone(),
        field_marker: field_marker.clone(),
        classvar_marker: classvar_marker.clone(),
        initvar_marker: initvar_marker.clone(),
        empty_metadata: empty_metadata.clone(),
        field_class: Rc::clone(&field_class),
        initvar_class,
        params_class,
        frozen_error: module_class(module, "FrozenInstanceError")?,
        decorator_class: module_class(module, "_DataclassDecorator")?,
        signature_class: module_class(module, "_DataclassSignature")?,
    });
    // Class construction runs generated `__init__`s directly (issue #3566).
    methods::install_init_planner();

    let mut imports: Vec<(&str, Value)> = Vec::new();
    for name in [
        "sys",
        "copy",
        "types",
        "keyword",
        "itertools",
        "abc",
        "_thread",
    ] {
        if let Ok(value) = interp.load_module(name) {
            imports.push((name, value));
        }
    }
    let function_type = support::types_attr(interp, "FunctionType")?;
    let generic_alias = support::types_attr(interp, "GenericAlias")?;

    {
        // `class FrozenInstanceError(AttributeError): pass` has no docstring.
        let error = module_class(module, "FrozenInstanceError")?;
        let mut error = error.borrow_mut();
        error.attrs.insert("__doc__".to_string(), Value::none());
        error.bump_mutation_version();
    }
    for (name, order) in CLASS_ORDERS {
        let class = module_class(module, name)?;
        let mut class = class.borrow_mut();
        reorder(&mut class.attrs, order);
        class.bump_mutation_version();
    }

    {
        let mut m = module.borrow_mut();
        for (name, value) in imports {
            m.insert_attr(name.to_string(), value);
        }
        for (name, value) in [
            ("FunctionType", function_type),
            ("GenericAlias", generic_alias),
            ("__all__", str_list(&ALL)),
            ("_HAS_DEFAULT_FACTORY", has_default_factory),
            ("MISSING", missing),
            ("KW_ONLY", kw_only),
            ("_EMPTY_METADATA", empty_metadata),
            ("_FIELD", field_marker),
            ("_FIELD_CLASSVAR", classvar_marker),
            ("_FIELD_INITVAR", initvar_marker),
            ("_FIELDS", Value::string("__dataclass_fields__")),
            ("_PARAMS", Value::string("__dataclass_params__")),
            ("_POST_INIT_NAME", Value::string("__post_init__")),
            ("_ATOMIC_TYPES", atomic),
        ] {
            m.insert_attr(name.to_string(), value);
        }
        let hidden: Vec<String> = m
            .attrs_snapshot()
            .keys()
            .filter(|name| name.contains('.') || HIDDEN.contains(&name.as_str()))
            .cloned()
            .collect();
        for name in hidden {
            m.remove_attr(&name);
        }
        let mut namespace = m.attrs_snapshot();
        reorder(&mut namespace, NAMESPACE_ORDER);
        for (name, value) in namespace {
            m.remove_attr(&name);
            m.insert_attr(name, value);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The decorator
// ---------------------------------------------------------------------------

/// What `dataclass(...)`'s `wrap` closure captured.
struct DecoratorState {
    options: Options,
}

const DECORATOR_TYPE: &str = "dataclasses._DataclassDecorator";

/// `dataclass(cls=None, /, *, init=True, repr=True, eq=True, order=False,
/// unsafe_hash=False, frozen=False, match_args=True, kw_only=False,
/// slots=False, weakref_slot=False)`.
fn dataclass_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::DATACLASS, args)?;
    let cls = bound.or_none(0);
    let options = Options::with((1..=10).map(|i| bound.take(i)).collect());
    // See if we're being called as @dataclass or @dataclass().
    if cls.is_none() {
        // We're called with parens.
        let class = support::generation()?.decorator_class.clone();
        let wrap = new_instance(
            &class,
            &[
                ("__module__", Value::string("dataclasses")),
                ("__name__", Value::string("wrap")),
                ("__qualname__", Value::string("dataclass.<locals>.wrap")),
            ],
        );
        crate::builtin_modules::macros::native_state::set_native_state(
            &wrap,
            DecoratorState { options },
        )?;
        return Ok(wrap);
    }
    // We're called as @dataclass without parens.
    process::process_class(interp, cls, &options)
}

/// `wrap(cls)`.
fn decorator_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = args
        .first()
        .map(|arg| arg.value.clone())
        .unwrap_or_else(Value::none);
    let mut bound = bind(&args::WRAP, args.get(1..).unwrap_or_default())?;
    let cls = bound.or_none(0);
    let options = crate::builtin_modules::macros::native_state::with_native_state(
        &this,
        DECORATOR_TYPE,
        |state: &DecoratorState| Ok(state.options.clone()),
    )?;
    process::process_class(interp, cls, &options)
}

pyrust_module! {
    exception FrozenInstanceError(AttributeError);

    class _HAS_DEFAULT_FACTORY_CLASS {
        constants {
            "__doc__" => Value::none(),
        }

        fn __repr__(args) -> Result<Value> {
            field::has_default_factory_repr(_interp, args)
        }
    }

    class _MISSING_TYPE {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class _KW_ONLY_TYPE {
        constants {
            "__doc__" => Value::none(),
        }
    }

    class _FIELD_BASE {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            field::field_base_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            field::field_base_repr(_interp, args)
        }
    }

    class InitVar {
        constants {
            "__doc__" => Value::none(),
            "__slots__" => Value::tuple(vec![Value::string("type")]),
        }

        fn __init__(args) -> Result<Value> {
            field::initvar_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            field::initvar_repr(_interp, args)
        }

        #[classmethod]
        fn __class_getitem__(args) -> Result<Value> {
            field::initvar_class_getitem(_interp, args)
        }
    }

    class Field {
        constants {
            "__doc__" => Value::none(),
            "__slots__" => Value::tuple(
                field::FIELD_SLOTS.iter().map(Value::string).collect()
            ),
        }

        fn __init__(args) -> Result<Value> {
            field::field_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            field::field_repr(_interp, args)
        }

        fn __set_name__(args) -> Result<Value> {
            field::field_set_name(_interp, args)
        }

        #[classmethod]
        fn __class_getitem__(args) -> Result<Value> {
            let cls = args.first().map(|a| a.value.clone()).unwrap_or_else(Value::none);
            let item = args.get(1).map(|a| a.value.clone()).unwrap_or_else(Value::none);
            field::generic_alias(_interp, cls, item)
        }
    }

    class _DataclassParams {
        constants {
            "__doc__" => Value::none(),
            "__slots__" => Value::tuple(
                field::PARAMS_SLOTS.iter().map(Value::string).collect()
            ),
        }

        fn __init__(args) -> Result<Value> {
            field::params_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            field::params_repr(_interp, args)
        }
    }

    class _DataclassDecorator {
        fn __call__(args) -> Result<Value> {
            decorator_call(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            field::decorator_repr(_interp, args)
        }
    }

    class _DataclassSignature {
        fn __call__(args) -> Result<Value> {
            methods::signature_call(_interp, args)
        }
    }

    fn field(args) -> Result<Value> {
        field::field(_interp, args)
    }

    fn _is_classvar(args) -> Result<Value> {
        process::is_classvar_entry(_interp, args)
    }

    fn _is_initvar(args) -> Result<Value> {
        process::is_initvar_entry(_interp, args)
    }

    fn _is_kw_only(args) -> Result<Value> {
        process::is_kw_only_entry(_interp, args)
    }

    fn _get_field(args) -> Result<Value> {
        process::get_field_entry(_interp, args)
    }

    fn _set_qualname(args) -> Result<Value> {
        process::set_qualname_entry(_interp, args)
    }

    fn _set_new_attribute(args) -> Result<Value> {
        process::set_new_attribute_entry(_interp, args)
    }

    fn _process_class(args) -> Result<Value> {
        process::process_class_entry(_interp, args)
    }

    fn _dataclass_getstate(args) -> Result<Value> {
        methods::getstate(_interp, args)
    }

    fn _dataclass_setstate(args) -> Result<Value> {
        methods::setstate(_interp, args)
    }

    fn _add_slots(args) -> Result<Value> {
        process::add_slots_entry(_interp, args)
    }

    fn dataclass(args) -> Result<Value> {
        dataclass_entry(_interp, args)
    }

    fn fields(args) -> Result<Value> {
        convert::fields(_interp, args)
    }

    fn _is_dataclass_instance(args) -> Result<Value> {
        convert::is_dataclass_instance_entry(_interp, args)
    }

    fn is_dataclass(args) -> Result<Value> {
        convert::is_dataclass(_interp, args)
    }

    fn asdict(args) -> Result<Value> {
        convert::asdict(_interp, args)
    }

    fn _asdict_inner(args) -> Result<Value> {
        convert::asdict_inner(_interp, args)
    }

    fn astuple(args) -> Result<Value> {
        convert::astuple(_interp, args)
    }

    fn _astuple_inner(args) -> Result<Value> {
        convert::astuple_inner(_interp, args)
    }

    fn make_dataclass(args) -> Result<Value> {
        make::make_dataclass(_interp, args)
    }

    fn replace(args) -> Result<Value> {
        convert::replace(_interp, args)
    }

    // ── The generated methods (per-class copies, see `methods.rs`) ─────────

    #[py_name = "_dataclass_fn.__init__"]
    fn generated_init(args) -> Result<Value> {
        methods::init_method(_interp, args)
    }

    #[py_name = "_dataclass_fn.__repr__"]
    fn generated_repr(args) -> Result<Value> {
        methods::repr_method(_interp, args)
    }

    #[py_name = "_dataclass_fn._repr_inner"]
    fn generated_repr_inner(args) -> Result<Value> {
        methods::repr_inner_method(_interp, args)
    }

    #[py_name = "_dataclass_fn.__eq__"]
    fn generated_eq(args) -> Result<Value> {
        methods::compare_method(_interp, args, methods::Method::Eq)
    }

    #[py_name = "_dataclass_fn.__lt__"]
    fn generated_lt(args) -> Result<Value> {
        methods::compare_method(_interp, args, methods::Method::Lt)
    }

    #[py_name = "_dataclass_fn.__le__"]
    fn generated_le(args) -> Result<Value> {
        methods::compare_method(_interp, args, methods::Method::Le)
    }

    #[py_name = "_dataclass_fn.__gt__"]
    fn generated_gt(args) -> Result<Value> {
        methods::compare_method(_interp, args, methods::Method::Gt)
    }

    #[py_name = "_dataclass_fn.__ge__"]
    fn generated_ge(args) -> Result<Value> {
        methods::compare_method(_interp, args, methods::Method::Ge)
    }

    #[py_name = "_dataclass_fn.__hash__"]
    fn generated_hash(args) -> Result<Value> {
        methods::hash_method(_interp, args)
    }

    #[py_name = "_dataclass_fn.__setattr__"]
    fn generated_setattr(args) -> Result<Value> {
        methods::setattr_method(_interp, args)
    }

    #[py_name = "_dataclass_fn.__delattr__"]
    fn generated_delattr(args) -> Result<Value> {
        methods::delattr_method(_interp, args)
    }

    #[py_name = "_dataclass_fn._dataclass_getstate"]
    fn generated_getstate(args) -> Result<Value> {
        methods::getstate(_interp, args)
    }

    #[py_name = "_dataclass_fn._dataclass_setstate"]
    fn generated_setstate(args) -> Result<Value> {
        methods::setstate(_interp, args)
    }
}
