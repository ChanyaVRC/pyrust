// `configparser` module — 100% native Rust port of CPython 3.12.3's
// `Lib/configparser.py` (issues #3185, #3540); no Python source is injected.
//
// The public surface is the source's: the `Error` hierarchy, the
// `Interpolation` classes, `RawConfigParser`, `ConfigParser`,
// `SectionProxy`, `ConverterMapping`, `DEFAULTSECT`,
// `MAX_INTERPOLATION_DEPTH`, `_UNSET`, `_default_dict` and the imported
// names (`MutableMapping`, `_ChainMap`, `functools`, `io`, ...), in the
// source's namespace and class-dictionary order.
//
// The port keeps the source's late-bound structure:
// - the parser state is the instance attributes the source uses
//   (`_sections`, `_defaults`, `_proxies`, `_interpolation`, `_optcre`, ...),
//   read and written where the source does;
// - every `self.<method>(...)` / `parser.<method>(...)` goes back through
//   the object (`configparser/dispatch.rs`), running the native method
//   directly only while no subclass or instance attribute shadows it, so
//   `cp.optionxform = str`, overridden `_read`, custom interpolations and
//   the like behave as in CPython;
// - the class-attribute regular expressions are still compiled, but the
//   parser matches the module's own patterns with native scanners that
//   reproduce `re`'s spans (`configparser/scan.rs`);
// - module globals (exception classes, `SectionProxy`, `_UNSET`, ...) are
//   read when the source reads them.
//
// Layout of `bodies/configparser/`: `parser` (RawConfigParser /
// ConfigParser), `read` (`_read`, `_join_multiline_values`),
// `interpolation`, `proxy` (SectionProxy, ConverterMapping), `errors`,
// `scan`, `dispatch`, `args` (CPython argument binding), `support`
// (interpreter plumbing and per-interpreter state), `docs` (CPython's
// docstrings).
//
// Reference: <https://docs.python.org/3.12/library/configparser.html>

#[path = "configparser/args.rs"]
mod args;
#[path = "configparser/dispatch.rs"]
mod dispatch;
#[path = "configparser/docs.rs"]
mod docs;
#[path = "configparser/errors.rs"]
mod errors;
#[path = "configparser/interpolation.rs"]
mod interpolation;
#[path = "configparser/parser.rs"]
mod parser;
#[path = "configparser/proxy.rs"]
mod proxy;
#[path = "configparser/read.rs"]
mod read;
#[path = "configparser/scan.rs"]
mod scan;
#[path = "configparser/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyDict, PyKey, PyModule, PySet, Value, ValueKind};

/// `configparser.__all__` (a tuple in CPython 3.12).
const ALL: [&str; 20] = [
    "NoSectionError",
    "DuplicateOptionError",
    "DuplicateSectionError",
    "NoOptionError",
    "InterpolationError",
    "InterpolationDepthError",
    "InterpolationMissingOptionError",
    "InterpolationSyntaxError",
    "ParsingError",
    "MissingSectionHeaderError",
    "ConfigParser",
    "RawConfigParser",
    "Interpolation",
    "BasicInterpolation",
    "ExtendedInterpolation",
    "LegacyInterpolation",
    "SectionProxy",
    "ConverterMapping",
    "DEFAULTSECT",
    "MAX_INTERPOLATION_DEPTH",
];

/// The module namespace after the import-system dunders, in CPython's order.
const NAMESPACE_ORDER: &[&str] = &[
    "MutableMapping",
    "_ChainMap",
    "functools",
    "io",
    "itertools",
    "os",
    "re",
    "sys",
    "warnings",
    "__all__",
    "_default_dict",
    "DEFAULTSECT",
    "MAX_INTERPOLATION_DEPTH",
    "Error",
    "NoSectionError",
    "DuplicateSectionError",
    "DuplicateOptionError",
    "NoOptionError",
    "InterpolationError",
    "InterpolationMissingOptionError",
    "InterpolationSyntaxError",
    "InterpolationDepthError",
    "ParsingError",
    "MissingSectionHeaderError",
    "_UNSET",
    "Interpolation",
    "BasicInterpolation",
    "ExtendedInterpolation",
    "LegacyInterpolation",
    "RawConfigParser",
    "ConfigParser",
    "SectionProxy",
    "ConverterMapping",
];

/// Every class of the module, in definition order.
const CLASSES: &[&str] = &[
    "Error",
    "NoSectionError",
    "DuplicateSectionError",
    "DuplicateOptionError",
    "NoOptionError",
    "InterpolationError",
    "InterpolationMissingOptionError",
    "InterpolationSyntaxError",
    "InterpolationDepthError",
    "ParsingError",
    "MissingSectionHeaderError",
    "Interpolation",
    "BasicInterpolation",
    "ExtendedInterpolation",
    "LegacyInterpolation",
    "RawConfigParser",
    "ConfigParser",
    "SectionProxy",
    "ConverterMapping",
];

/// The class-dictionary order of each class (after `__module__` and
/// `__doc__`).
const CLASS_ORDERS: &[(&str, &[&str])] = &[
    ("Error", &["__init__", "__repr__", "__str__"]),
    (
        "Interpolation",
        &["before_get", "before_set", "before_read", "before_write"],
    ),
    (
        "BasicInterpolation",
        &["_KEYCRE", "before_get", "before_set", "_interpolate_some"],
    ),
    (
        "ExtendedInterpolation",
        &["_KEYCRE", "before_get", "before_set", "_interpolate_some"],
    ),
    (
        "LegacyInterpolation",
        &[
            "_KEYCRE",
            "__init__",
            "before_get",
            "before_set",
            "_interpolation_replace",
        ],
    ),
    (
        "RawConfigParser",
        &[
            "_SECT_TMPL",
            "_OPT_TMPL",
            "_OPT_NV_TMPL",
            "_DEFAULT_INTERPOLATION",
            "SECTCRE",
            "OPTCRE",
            "OPTCRE_NV",
            "NONSPACECRE",
            "BOOLEAN_STATES",
            "__init__",
            "defaults",
            "sections",
            "add_section",
            "has_section",
            "options",
            "read",
            "read_file",
            "read_string",
            "read_dict",
            "get",
            "_get",
            "_get_conv",
            "getint",
            "getfloat",
            "getboolean",
            "items",
            "popitem",
            "optionxform",
            "has_option",
            "set",
            "write",
            "_write_section",
            "remove_option",
            "remove_section",
            "__getitem__",
            "__setitem__",
            "__delitem__",
            "__contains__",
            "__len__",
            "__iter__",
            "_read",
            "_join_multiline_values",
            "_read_defaults",
            "_handle_error",
            "_unify_values",
            "_convert_to_boolean",
            "_validate_value_types",
            "converters",
            "__abstractmethods__",
            "_abc_impl",
        ],
    ),
    (
        "ConfigParser",
        &[
            "_DEFAULT_INTERPOLATION",
            "set",
            "add_section",
            "_read_defaults",
            "__abstractmethods__",
            "_abc_impl",
        ],
    ),
    (
        "SectionProxy",
        &[
            "__init__",
            "__repr__",
            "__getitem__",
            "__setitem__",
            "__delitem__",
            "__contains__",
            "__len__",
            "__iter__",
            "_options",
            "parser",
            "name",
            "get",
            "__abstractmethods__",
            "_abc_impl",
        ],
    ),
    (
        "ConverterMapping",
        &[
            "GETTERCRE",
            "__init__",
            "__getitem__",
            "__setitem__",
            "__delitem__",
            "__iter__",
            "__len__",
            "__abstractmethods__",
            "_abc_impl",
        ],
    ),
];

/// `RawConfigParser._SECT_TMPL`.
const SECT_TMPL: &str = r"
        \[                                 # [
        (?P<header>.+)                     # very permissive!
        \]                                 # ]
        ";

/// `RawConfigParser._OPT_TMPL`.
const OPT_TMPL: &str = r"
        (?P<option>.*?)                    # very permissive!
        \s*(?P<vi>{delim})\s*              # any number of space/tab,
                                           # followed by any of the
                                           # allowed delimiters,
                                           # followed by any space/tab
        (?P<value>.*)$                     # everything up to eol
        ";

/// `RawConfigParser._OPT_NV_TMPL`.
const OPT_NV_TMPL: &str = r"
        (?P<option>.*?)                    # very permissive!
        \s*(?:                             # any number of space/tab,
        (?P<vi>{delim})\s*                 # optionally followed by
                                           # any of the allowed
                                           # delimiters, followed by any
                                           # space/tab
        (?P<value>.*))?$                   # everything up to eol
        ";

/// The docstring of a native `configparser` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// `RawConfigParser.BOOLEAN_STATES`.
fn boolean_states() -> Value {
    let mut d = PyDict::default();
    for (k, v) in [
        ("1", true),
        ("yes", true),
        ("true", true),
        ("on", true),
        ("0", false),
        ("no", false),
        ("false", false),
        ("off", false),
    ] {
        d.insert(PyKey::str_from(k), Value::bool_(v));
    }
    Value::dict(d)
}

fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Rc<RefCell<PyClass>>> {
    let value = module.borrow().get_attr_value(name);
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "configparser: {name} is not a class"
        ))),
    }
}

/// Move `order`'s names, in that order, behind every other entry.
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

/// Move `names`, in that order, in front of every other entry.
fn to_front<S: std::hash::BuildHasher>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    names: &[&str],
) {
    for (at, name) in names.iter().enumerate() {
        if let Some(index) = attrs.get_index_of(*name) {
            attrs.move_index(index, at);
        }
    }
}

/// `re.compile(pattern[, re.VERBOSE])`.
fn compile(interp: &mut Interpreter, re: &Value, pattern: &str, verbose: bool) -> Result<Value> {
    let compile = interp.get_attr(re, "compile")?;
    let mut pos = vec![Value::string(pattern)];
    if verbose {
        pos.push(interp.get_attr(re, "VERBOSE")?);
    }
    support::call(interp, compile, &pos)
}

/// Bind what `Lib/configparser.py` gets from its imports and module-level
/// statements, derive the mapping classes from `collections.abc.MutableMapping`,
/// put the namespaces in CPython's order and record the module state.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // from collections.abc import MutableMapping
    // from collections import ChainMap as _ChainMap
    // import functools, io, itertools, os, re, sys, warnings
    let collections_abc = interp.load_module("collections.abc")?;
    let mutable_mapping = interp.get_attr(&collections_abc, "MutableMapping")?;
    let collections = interp.load_module("collections")?;
    let chain_map = interp.get_attr(&collections, "ChainMap")?;
    let mut imports = vec![
        ("MutableMapping", mutable_mapping.clone()),
        ("_ChainMap", chain_map.clone()),
    ];
    for name in [
        "functools",
        "io",
        "itertools",
        "os",
        "re",
        "sys",
        "warnings",
    ] {
        imports.push((name, interp.load_module(name)?));
    }
    let io = imports[3].1.clone();
    let re = imports[6].1.clone();
    let string_io = interp.get_attr(&io, "StringIO")?;
    let builtins = interp.load_module("builtins")?;
    let dict_type = interp.get_attr(&builtins, "dict")?;
    let object_type = interp.get_attr(&builtins, "object")?;
    let unset = support::call(interp, object_type, &[])?;

    let classes: Vec<Rc<RefCell<PyClass>>> = CLASSES
        .iter()
        .map(|name| class_of(module, name))
        .collect::<Result<_>>()?;
    let class = |name: &str| -> Rc<RefCell<PyClass>> {
        let at = CLASSES
            .iter()
            .position(|c| *c == name)
            .expect("known class");
        Rc::clone(&classes[at])
    };

    // The compiled class attributes.
    let sectcre = compile(interp, &re, SECT_TMPL, true)?;
    let opt_pattern = OPT_TMPL.replacen("{delim}", "=|:", 1);
    let optcre = compile(interp, &re, &opt_pattern, true)?;
    let opt_nv_pattern = OPT_NV_TMPL.replacen("{delim}", "=|:", 1);
    let optcre_nv = compile(interp, &re, &opt_nv_pattern, true)?;
    let nonspacecre = compile(interp, &re, r"\S", false)?;
    let basic_keycre = compile(interp, &re, r"%\(([^)]+)\)s", false)?;
    let extended_keycre = compile(interp, &re, r"\$\{([^}]+)\}", false)?;
    let legacy_keycre = compile(interp, &re, r"%\(([^)]*)\)s|.", false)?;
    let gettercre = compile(interp, &re, r"^get(?P<name>.+)$", false)?;

    // class RawConfigParser(MutableMapping) etc.: ABCs over the native
    // `MutableMapping`.
    let (ValueKind::PyClass(mapping_class), Ok(abc)) =
        (mutable_mapping.kind(), interp.load_module("abc"))
    else {
        return Err(PyError::runtime(
            "configparser: collections.abc.MutableMapping is not a class".into(),
        ));
    };
    let mapping_class = Rc::clone(mapping_class);
    let abc_meta = interp.get_attr(&abc, "ABCMeta")?;
    let ValueKind::PyClass(abc_meta) = abc_meta.kind() else {
        return Err(PyError::runtime(
            "configparser: abc.ABCMeta is not a class".into(),
        ));
    };
    let abc_meta = Rc::clone(abc_meta);
    for name in ["RawConfigParser", "SectionProxy", "ConverterMapping"] {
        crate::builtin_modules::macros::link_class_bases(
            &class(name),
            vec![Rc::clone(&mapping_class)],
        );
    }
    for name in [
        "RawConfigParser",
        "ConfigParser",
        "SectionProxy",
        "ConverterMapping",
    ] {
        let cls = class(name);
        let mut cls = cls.borrow_mut();
        cls.metatype = Some(Rc::clone(&abc_meta));
        cls.attrs.insert(
            "__abstractmethods__".to_string(),
            pyrust_builtins::frozenset::frozenset(PySet::default()),
        );
        cls.attrs.insert(
            "_abc_impl".to_string(),
            crate::builtin_modules::abc::new_abc_impl(),
        );
    }

    {
        let raw = class("RawConfigParser");
        let mut raw = raw.borrow_mut();
        for (name, value) in [
            ("SECTCRE", sectcre.clone()),
            ("OPTCRE", optcre.clone()),
            ("OPTCRE_NV", optcre_nv.clone()),
            ("NONSPACECRE", nonspacecre.clone()),
        ] {
            raw.attrs.insert(name.to_string(), value);
        }
    }
    for (name, value) in [
        ("BasicInterpolation", basic_keycre.clone()),
        ("ExtendedInterpolation", extended_keycre.clone()),
        ("LegacyInterpolation", legacy_keycre),
    ] {
        class(name)
            .borrow_mut()
            .attrs
            .insert("_KEYCRE".to_string(), value);
    }
    class("ConverterMapping")
        .borrow_mut()
        .attrs
        .insert("GETTERCRE".to_string(), gettercre.clone());

    // __str__ = __repr__
    {
        let error = class("Error");
        let mut error = error.borrow_mut();
        if let Some(repr) = error.attrs.get("__repr__").cloned() {
            error.attrs.insert("__str__".to_string(), repr);
        }
    }

    // Class creation calls `__set_name__` on the `@property` objects, which
    // names them in their error messages.
    for (owner, name) in [
        ("RawConfigParser", "converters"),
        ("SectionProxy", "parser"),
        ("SectionProxy", "name"),
    ] {
        let owner = class(owner);
        let prop = owner.borrow().attrs.get(name).cloned();
        if let Some(prop) = prop {
            support::call_method(
                interp,
                &prop,
                "__set_name__",
                &[Value::py_class(owner), Value::string(name)],
            )?;
        }
    }

    // _DEFAULT_INTERPOLATION = Interpolation() / BasicInterpolation()
    let plain = support::call(interp, Value::py_class(class("Interpolation")), &[])?;
    let basic = support::call(interp, Value::py_class(class("BasicInterpolation")), &[])?;
    class("RawConfigParser")
        .borrow_mut()
        .attrs
        .insert("_DEFAULT_INTERPOLATION".to_string(), plain);
    class("ConfigParser")
        .borrow_mut()
        .attrs
        .insert("_DEFAULT_INTERPOLATION".to_string(), basic);

    for cls in &classes {
        let mut cls = cls.borrow_mut();
        let name = cls.name.clone();
        if let Some((_, order)) = CLASS_ORDERS.iter().find(|(n, _)| *n == name) {
            reorder(&mut cls.attrs, order);
        }
        to_front(&mut cls.attrs, &["__module__", "__doc__"]);
        cls.bump_mutation_version();
    }

    let opt_tmpl = class("RawConfigParser")
        .borrow()
        .attrs
        .get("_OPT_TMPL")
        .cloned()
        .unwrap_or_else(Value::none);
    let opt_nv_tmpl = class("RawConfigParser")
        .borrow()
        .attrs
        .get("_OPT_NV_TMPL")
        .cloned()
        .unwrap_or_else(Value::none);

    {
        let mut m = module.borrow_mut();
        for (name, value) in imports {
            m.insert_attr(name.to_string(), value);
        }
        m.insert_attr(
            "__all__".to_string(),
            Value::tuple(ALL.iter().map(Value::string).collect()),
        );
        m.insert_attr("_default_dict".to_string(), dict_type.clone());
        m.insert_attr("_UNSET".to_string(), unset.clone());
        reorder(&mut m.attrs, NAMESPACE_ORDER);
    }

    let int_type = interp.get_attr(&builtins, "int")?;
    let float_type = interp.get_attr(&builtins, "float")?;
    let list_type = interp.get_attr(&builtins, "list")?;
    let defaultsect = module
        .borrow()
        .get_attr_value("DEFAULTSECT")
        .unwrap_or_else(|| Value::string("DEFAULT"));
    support::register_generation(support::Generation {
        module: Rc::clone(module),
        classes,
        unset,
        defaultsect,
        default_delimiters: Value::tuple(vec![Value::string("="), Value::string(":")]),
        default_comment_prefixes: Value::tuple(vec![Value::string("#"), Value::string(";")]),
        sectcre,
        optcre,
        optcre_nv,
        nonspacecre,
        basic_keycre,
        extended_keycre,
        gettercre,
        opt_tmpl,
        opt_nv_tmpl,
        chain_map,
        string_io,
        int_type,
        float_type,
        dict_type,
        list_type,
    });
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "DEFAULTSECT" => Value::string("DEFAULT"),
        "MAX_INTERPOLATION_DEPTH" => Value::int(10),
    }

    // --- exceptions ----------------------------------------------------------

    class Error("Exception") {
        constants {
            "__doc__" => Value::string(docs::ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::error_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            errors::error_repr(_interp, args)
        }
    }

    class NoSectionError("Error") {
        constants {
            "__doc__" => Value::string(docs::NO_SECTION_ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::no_section_init(_interp, args)
        }
    }

    class DuplicateSectionError("Error") {
        constants {
            "__doc__" => Value::string(docs::DUPLICATE_SECTION_ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::duplicate_section_init(_interp, args)
        }
    }

    class DuplicateOptionError("Error") {
        constants {
            "__doc__" => Value::string(docs::DUPLICATE_OPTION_ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::duplicate_option_init(_interp, args)
        }
    }

    class NoOptionError("Error") {
        constants {
            "__doc__" => Value::string(docs::NO_OPTION_ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::no_option_init(_interp, args)
        }
    }

    class InterpolationError("Error") {
        constants {
            "__doc__" => Value::string(docs::INTERPOLATION_ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::interpolation_error_init(_interp, args)
        }
    }

    class InterpolationMissingOptionError("InterpolationError") {
        constants {
            "__doc__" => Value::string(docs::INTERPOLATION_MISSING_OPTION_ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::interpolation_missing_init(_interp, args)
        }
    }

    class InterpolationSyntaxError("InterpolationError") {
        constants {
            "__doc__" => Value::string(docs::INTERPOLATION_SYNTAX_ERROR_DOC),
        }
    }

    class InterpolationDepthError("InterpolationError") {
        constants {
            "__doc__" => Value::string(docs::INTERPOLATION_DEPTH_ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::interpolation_depth_init(_interp, args)
        }
    }

    class ParsingError("Error") {
        constants {
            "__doc__" => Value::string(docs::PARSING_ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::parsing_error_init(_interp, args)
        }

        fn append(args) -> Result<Value> {
            errors::parsing_error_append(_interp, args)
        }
    }

    class MissingSectionHeaderError("ParsingError") {
        constants {
            "__doc__" => Value::string(docs::MISSING_SECTION_HEADER_ERROR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            errors::missing_section_header_init(_interp, args)
        }
    }

    // --- interpolation -------------------------------------------------------

    class Interpolation {
        constants {
            "__doc__" => Value::string(docs::INTERPOLATION_DOC),
        }

        fn before_get(args) -> Result<Value> {
            interpolation::i_before_get(_interp, args)
        }

        fn before_set(args) -> Result<Value> {
            interpolation::passthrough(_interp, args, &args::I_BEFORE_SET)
        }

        fn before_read(args) -> Result<Value> {
            interpolation::passthrough(_interp, args, &args::I_BEFORE_READ)
        }

        fn before_write(args) -> Result<Value> {
            interpolation::passthrough(_interp, args, &args::I_BEFORE_WRITE)
        }
    }

    class BasicInterpolation("Interpolation") {
        constants {
            "__doc__" => Value::string(docs::BASIC_INTERPOLATION_DOC),
        }

        fn before_get(args) -> Result<Value> {
            interpolation::bi_before_get(_interp, args)
        }

        fn before_set(args) -> Result<Value> {
            interpolation::bi_before_set(_interp, args)
        }

        fn _interpolate_some(args) -> Result<Value> {
            interpolation::bi_interpolate_some(_interp, args)
        }
    }

    class ExtendedInterpolation("Interpolation") {
        constants {
            "__doc__" => Value::string(docs::EXTENDED_INTERPOLATION_DOC),
        }

        fn before_get(args) -> Result<Value> {
            interpolation::ei_before_get(_interp, args)
        }

        fn before_set(args) -> Result<Value> {
            interpolation::ei_before_set(_interp, args)
        }

        fn _interpolate_some(args) -> Result<Value> {
            interpolation::ei_interpolate_some(_interp, args)
        }
    }

    class LegacyInterpolation("Interpolation") {
        constants {
            "__doc__" => Value::string(docs::LEGACY_INTERPOLATION_DOC),
        }

        fn __init__(args) -> Result<Value> {
            interpolation::li_init(_interp, args)
        }

        fn before_get(args) -> Result<Value> {
            interpolation::li_before_get(_interp, args)
        }

        fn before_set(args) -> Result<Value> {
            interpolation::passthrough(_interp, args, &args::LI_BEFORE_SET)
        }

        #[staticmethod]
        fn _interpolation_replace(args) -> Result<Value> {
            interpolation::li_replace(_interp, args)
        }
    }

    // --- parsers -------------------------------------------------------------

    class RawConfigParser {
        constants {
            "__doc__" => Value::string(docs::RAW_CONFIG_PARSER_DOC),
            "_SECT_TMPL" => Value::string(SECT_TMPL),
            "_OPT_TMPL" => Value::string(OPT_TMPL),
            "_OPT_NV_TMPL" => Value::string(OPT_NV_TMPL),
            "BOOLEAN_STATES" => boolean_states(),
        }

        fn __init__(args) -> Result<Value> {
            parser::init(_interp, args)
        }

        fn defaults(args) -> Result<Value> {
            parser::defaults(_interp, args)
        }

        fn sections(args) -> Result<Value> {
            parser::sections(_interp, args)
        }

        fn add_section(args) -> Result<Value> {
            parser::add_section(_interp, args)
        }

        fn has_section(args) -> Result<Value> {
            parser::has_section(_interp, args)
        }

        fn options(args) -> Result<Value> {
            parser::options(_interp, args)
        }

        fn read(args) -> Result<Value> {
            parser::read_files(_interp, args)
        }

        fn read_file(args) -> Result<Value> {
            parser::read_file(_interp, args)
        }

        fn read_string(args) -> Result<Value> {
            parser::read_string(_interp, args)
        }

        fn read_dict(args) -> Result<Value> {
            parser::read_dict(_interp, args)
        }

        fn get(args) -> Result<Value> {
            parser::get_entry(_interp, args)
        }

        fn _get(args) -> Result<Value> {
            parser::get_private(_interp, args)
        }

        fn _get_conv(args) -> Result<Value> {
            parser::get_conv(_interp, args)
        }

        fn getint(args) -> Result<Value> {
            parser::getint(_interp, args)
        }

        fn getfloat(args) -> Result<Value> {
            parser::getfloat(_interp, args)
        }

        fn getboolean(args) -> Result<Value> {
            parser::getboolean(_interp, args)
        }

        fn items(args) -> Result<Value> {
            parser::items(_interp, args)
        }

        fn popitem(args) -> Result<Value> {
            parser::popitem(_interp, args)
        }

        fn optionxform(args) -> Result<Value> {
            parser::optionxform_entry(_interp, args)
        }

        fn has_option(args) -> Result<Value> {
            parser::has_option(_interp, args)
        }

        fn set(args) -> Result<Value> {
            parser::set(_interp, args)
        }

        fn write(args) -> Result<Value> {
            parser::write(_interp, args)
        }

        fn _write_section(args) -> Result<Value> {
            parser::write_section(_interp, args)
        }

        fn remove_option(args) -> Result<Value> {
            parser::remove_option(_interp, args)
        }

        fn remove_section(args) -> Result<Value> {
            parser::remove_section(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            parser::getitem_entry(_interp, args)
        }

        fn __setitem__(args) -> Result<Value> {
            parser::setitem_entry(_interp, args)
        }

        fn __delitem__(args) -> Result<Value> {
            parser::delitem_entry(_interp, args)
        }

        fn __contains__(args) -> Result<Value> {
            parser::contains_entry(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            parser::len_entry(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            parser::iter_entry(_interp, args)
        }

        fn _read(args) -> Result<Value> {
            read_entry(_interp, args)
        }

        fn _join_multiline_values(args) -> Result<Value> {
            join_entry(_interp, args)
        }

        fn _read_defaults(args) -> Result<Value> {
            parser::read_defaults(_interp, args)
        }

        fn _handle_error(args) -> Result<Value> {
            parser::handle_error(_interp, args)
        }

        fn _unify_values(args) -> Result<Value> {
            parser::unify_values(_interp, args)
        }

        fn _convert_to_boolean(args) -> Result<Value> {
            parser::convert_to_boolean(_interp, args)
        }

        fn _validate_value_types(args) -> Result<Value> {
            parser::validate_value_types(_interp, args)
        }

        #[getter("converters")]
        fn converters(args) -> Result<Value> {
            parser::converters(_interp, args)
        }
    }

    class ConfigParser("RawConfigParser") {
        constants {
            "__doc__" => Value::string(docs::CONFIG_PARSER_DOC),
        }

        fn set(args) -> Result<Value> {
            parser::cp_set(_interp, args)
        }

        fn add_section(args) -> Result<Value> {
            parser::cp_add_section(_interp, args)
        }

        fn _read_defaults(args) -> Result<Value> {
            parser::cp_read_defaults(_interp, args)
        }
    }

    class SectionProxy {
        constants {
            "__doc__" => Value::string(docs::SECTION_PROXY_DOC),
        }

        fn __init__(args) -> Result<Value> {
            proxy::sp_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            proxy::sp_repr(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            proxy::sp_getitem(_interp, args)
        }

        fn __setitem__(args) -> Result<Value> {
            proxy::sp_setitem(_interp, args)
        }

        fn __delitem__(args) -> Result<Value> {
            proxy::sp_delitem(_interp, args)
        }

        fn __contains__(args) -> Result<Value> {
            proxy::sp_contains(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            proxy::sp_len(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            proxy::sp_iter(_interp, args)
        }

        fn _options(args) -> Result<Value> {
            proxy::sp_options(_interp, args)
        }

        #[getter("parser")]
        fn parser(args) -> Result<Value> {
            proxy::sp_parser(_interp, args)
        }

        #[getter("name")]
        fn name(args) -> Result<Value> {
            proxy::sp_name(_interp, args)
        }

        fn get(args) -> Result<Value> {
            proxy::sp_get(_interp, args)
        }
    }

    class ConverterMapping {
        constants {
            "__doc__" => Value::string(docs::CONVERTER_MAPPING_DOC),
        }

        fn __init__(args) -> Result<Value> {
            proxy::cm_init(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            proxy::cm_getitem(_interp, args)
        }

        fn __setitem__(args) -> Result<Value> {
            proxy::cm_setitem(_interp, args)
        }

        fn __delitem__(args) -> Result<Value> {
            proxy::cm_delitem(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            proxy::cm_iter(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            proxy::cm_len(_interp, args)
        }
    }
}

/// `RawConfigParser._read(self, fp, fpname)` called from Python.
fn read_entry(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&args::RCP_READ_PRIVATE, a)?;
    let this = b.or_none(0);
    let fp = b.or_none(1);
    let fpname = b.or_none(2);
    read::read_impl(interp, &this, read::Lines::Python(fp), &fpname)?;
    Ok(Value::none())
}

/// `RawConfigParser._join_multiline_values(self)` called from Python.
fn join_entry(interp: &mut Interpreter, a: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&args::RCP_JOIN, a)?;
    let this = b.or_none(0);
    read::join_impl(interp, &this)?;
    Ok(Value::none())
}
