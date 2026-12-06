// `inspect` module — 100% native Rust port of CPython 3.12.3's
// `Lib/inspect.py` (issues #3152, #3696); no Python source is injected.
//
// The public surface is the source's: the `CO_*` / `TPFLAGS_IS_ABSTRACT` /
// `GEN_*` / `CORO_*` / `AGEN_*` constants, the type predicates (`ismodule`
// ... `isabstract`, `markcoroutinefunction`), member introspection
// (`getmembers`, `getmembers_static`, `classify_class_attrs`, `getmro`,
// `unwrap`, `getattr_static`), source and documentation extraction
// (`getdoc`, `cleandoc`, `getfile`, `getsourcefile`, `getabsfile`,
// `getmodule`, `findsource`, `getcomments`, `BlockFinder`, `getblock`,
// `getsourcelines`, `getsource`, `getclasstree`), argument helpers
// (`getargs`, `getfullargspec`, `getargvalues`, `formatannotation`,
// `formatargvalues`, `getcallargs`, `getclosurevars`, `get_annotations`),
// frame and generator inspection (`Traceback`, `FrameInfo`, `getframeinfo`,
// `getouterframes`, `getinnerframes`, `currentframe`, `stack`, `trace`,
// `get*state` / `get*locals`), PEP 362 (`Parameter`, `BoundArguments`,
// `Signature`, `signature` and the `_signature_*` helpers),
// `_ParameterKind` (an `IntEnum` with `description`) and `BufferFlags`
// (an `IntFlag`), with the source's private helpers, its named tuples, its
// docstrings, signatures (as `__text_signature__` where CPython's rendering
// is expressible), `def` argument errors and namespace order.
//
// As in the source, module globals (`Signature`, `Parameter`, `linecache`,
// `sys`, `types`, `functools`, `formatannotation`, ...) are read at call
// time and methods are called through the instance, so subclasses and
// patched globals behave as in CPython: `findsource` reads lines through
// `linecache.getlines` (doctest's patch included) and locates classes with
// `ast.parse`, `getblock` runs `BlockFinder` over the tokens of the lexer
// behind `tokenize.generate_tokens`, and `getclosurevars` resolves
// `co_names`.
//
// Deliberate differences, all PyRust runtime adaptations described where
// they apply: the descriptor predicates also recognise PyRust's builtin
// descriptor types by identity (they expose no `__get__` / `__set__` on the
// type); `isabstract` derives `TPFLAGS_IS_ABSTRACT` from the class's own
// `__abstractmethods__` (there is no `__flags__`); `getattr_static` treats
// the `None` PyRust stores for a class's default `__dict__` attribute as
// that descriptor; bound-method signatures do not need `types.MethodType`
// (which cannot bind an arbitrary receiver here); native callables carrying
// `__signature__` (generated `dataclasses` methods) count as user-defined;
// a still-executing frame's line and instruction are read live from the
// interpreter (PyRust frame objects keep their creation-time values), and
// positions PyRust cannot locate are unknown; `currentframe()` / `stack()`
// have no frame of their own, so `sys._getframe()` is their caller's;
// `formatannotationrelativeto` returns `functools.partial(formatannotation,
// base_module=...)` rather than a closure.  The private `_ClassFinder`
// visitor and the `_main` command-line entry point are not provided.
//
// Layout of `bodies/inspect/`: `args` (CPython `def` argument binding),
// `api` (the native `def` entry points), `support` (module state and
// interpreter plumbing), `predicates`, `members`, `source`, `callargs`,
// `frames`, `params` (`Parameter` / `BoundArguments` / `Signature`),
// `from_callable` (`_signature_from_callable` and its helpers), `docs`
// (CPython's docstrings), `tests` (Rust unit tests).
//
// Reference: <https://docs.python.org/3.12/library/inspect.html>

#[path = "inspect/api.rs"]
mod api;
#[path = "inspect/args.rs"]
mod args;
#[path = "inspect/callargs.rs"]
mod callargs;
#[path = "inspect/docs.rs"]
mod docs;
#[path = "inspect/frames.rs"]
mod frames;
#[path = "inspect/from_callable.rs"]
mod from_callable;
#[path = "inspect/members.rs"]
mod members;
#[path = "inspect/params.rs"]
mod params;
#[path = "inspect/predicates.rs"]
mod predicates;
#[path = "inspect/source.rs"]
mod source;
#[path = "inspect/support.rs"]
mod support;
#[cfg(test)]
#[path = "inspect/tests.rs"]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::interpreter::Interpreter;
use crate::interpreter::builtin_args::PyValueRef;
use crate::value::{PyModule, Value, ValueKind};

use support::{ClassRc, call, call_kw, str_list};

/// `__all__`.
const ALL: [&str; 104] = [
    "AGEN_CLOSED",
    "AGEN_CREATED",
    "AGEN_RUNNING",
    "AGEN_SUSPENDED",
    "ArgInfo",
    "Arguments",
    "Attribute",
    "BlockFinder",
    "BoundArguments",
    "BufferFlags",
    "CORO_CLOSED",
    "CORO_CREATED",
    "CORO_RUNNING",
    "CORO_SUSPENDED",
    "CO_ASYNC_GENERATOR",
    "CO_COROUTINE",
    "CO_GENERATOR",
    "CO_ITERABLE_COROUTINE",
    "CO_NESTED",
    "CO_NEWLOCALS",
    "CO_NOFREE",
    "CO_OPTIMIZED",
    "CO_VARARGS",
    "CO_VARKEYWORDS",
    "ClassFoundException",
    "ClosureVars",
    "EndOfBlock",
    "FrameInfo",
    "FullArgSpec",
    "GEN_CLOSED",
    "GEN_CREATED",
    "GEN_RUNNING",
    "GEN_SUSPENDED",
    "Parameter",
    "Signature",
    "TPFLAGS_IS_ABSTRACT",
    "Traceback",
    "classify_class_attrs",
    "cleandoc",
    "currentframe",
    "findsource",
    "formatannotation",
    "formatannotationrelativeto",
    "formatargvalues",
    "get_annotations",
    "getabsfile",
    "getargs",
    "getargvalues",
    "getasyncgenlocals",
    "getasyncgenstate",
    "getattr_static",
    "getblock",
    "getcallargs",
    "getclasstree",
    "getclosurevars",
    "getcomments",
    "getcoroutinelocals",
    "getcoroutinestate",
    "getdoc",
    "getfile",
    "getframeinfo",
    "getfullargspec",
    "getgeneratorlocals",
    "getgeneratorstate",
    "getinnerframes",
    "getlineno",
    "getmembers",
    "getmembers_static",
    "getmodule",
    "getmodulename",
    "getmro",
    "getouterframes",
    "getsource",
    "getsourcefile",
    "getsourcelines",
    "indentsize",
    "isabstract",
    "isasyncgen",
    "isasyncgenfunction",
    "isawaitable",
    "isbuiltin",
    "isclass",
    "iscode",
    "iscoroutine",
    "iscoroutinefunction",
    "isdatadescriptor",
    "isframe",
    "isfunction",
    "isgenerator",
    "isgeneratorfunction",
    "isgetsetdescriptor",
    "ismemberdescriptor",
    "ismethod",
    "ismethoddescriptor",
    "ismethodwrapper",
    "ismodule",
    "isroutine",
    "istraceback",
    "markcoroutinefunction",
    "signature",
    "stack",
    "trace",
    "unwrap",
    "walktree",
];

const AUTHOR: [&str; 2] = [
    "Ka-Ping Yee <ping@lfw.org>",
    "Yury Selivanov <yselivanov@sprymix.com>",
];

/// The module namespace after the import-system dunders, in CPython's order.
const NAMESPACE_ORDER: &[&str] = &[
    "__author__",
    "__all__",
    "abc",
    "ast",
    "dis",
    "collections",
    "enum",
    "importlib",
    "itertools",
    "linecache",
    "os",
    "re",
    "sys",
    "tokenize",
    "token",
    "types",
    "functools",
    "builtins",
    "iskeyword",
    "attrgetter",
    "namedtuple",
    "OrderedDict",
    "CO_OPTIMIZED",
    "CO_NEWLOCALS",
    "CO_VARARGS",
    "CO_VARKEYWORDS",
    "CO_NESTED",
    "CO_GENERATOR",
    "CO_NOFREE",
    "CO_COROUTINE",
    "CO_ITERABLE_COROUTINE",
    "CO_ASYNC_GENERATOR",
    "TPFLAGS_IS_ABSTRACT",
    "get_annotations",
    "ismodule",
    "isclass",
    "ismethod",
    "ismethoddescriptor",
    "isdatadescriptor",
    "ismemberdescriptor",
    "isgetsetdescriptor",
    "isfunction",
    "_has_code_flag",
    "isgeneratorfunction",
    "_is_coroutine_marker",
    "_has_coroutine_mark",
    "markcoroutinefunction",
    "iscoroutinefunction",
    "isasyncgenfunction",
    "isasyncgen",
    "isgenerator",
    "iscoroutine",
    "isawaitable",
    "istraceback",
    "isframe",
    "iscode",
    "isbuiltin",
    "ismethodwrapper",
    "isroutine",
    "isabstract",
    "_getmembers",
    "getmembers",
    "getmembers_static",
    "Attribute",
    "classify_class_attrs",
    "getmro",
    "unwrap",
    "indentsize",
    "_findclass",
    "_finddoc",
    "getdoc",
    "cleandoc",
    "getfile",
    "getmodulename",
    "getsourcefile",
    "getabsfile",
    "modulesbyfile",
    "_filesbymodname",
    "getmodule",
    "ClassFoundException",
    "findsource",
    "getcomments",
    "EndOfBlock",
    "BlockFinder",
    "getblock",
    "getsourcelines",
    "getsource",
    "walktree",
    "getclasstree",
    "Arguments",
    "getargs",
    "FullArgSpec",
    "getfullargspec",
    "ArgInfo",
    "getargvalues",
    "formatannotation",
    "formatannotationrelativeto",
    "formatargvalues",
    "_missing_arguments",
    "_too_many",
    "getcallargs",
    "ClosureVars",
    "getclosurevars",
    "_Traceback",
    "Traceback",
    "_get_code_position_from_tb",
    "_get_code_position",
    "getframeinfo",
    "getlineno",
    "_FrameInfo",
    "FrameInfo",
    "getouterframes",
    "getinnerframes",
    "currentframe",
    "stack",
    "trace",
    "_sentinel",
    "_static_getmro",
    "_get_dunder_dict_of_class",
    "_check_instance",
    "_check_class",
    "_shadowed_dict_from_mro_tuple",
    "_shadowed_dict",
    "getattr_static",
    "GEN_CREATED",
    "GEN_RUNNING",
    "GEN_SUSPENDED",
    "GEN_CLOSED",
    "getgeneratorstate",
    "getgeneratorlocals",
    "CORO_CREATED",
    "CORO_RUNNING",
    "CORO_SUSPENDED",
    "CORO_CLOSED",
    "getcoroutinestate",
    "getcoroutinelocals",
    "AGEN_CREATED",
    "AGEN_RUNNING",
    "AGEN_SUSPENDED",
    "AGEN_CLOSED",
    "getasyncgenstate",
    "getasyncgenlocals",
    "_NonUserDefinedCallables",
    "_signature_get_user_defined_method",
    "_signature_get_partial",
    "_signature_bound_method",
    "_signature_is_builtin",
    "_signature_is_functionlike",
    "_signature_strip_non_python_syntax",
    "_signature_fromstr",
    "_signature_from_builtin",
    "_signature_from_function",
    "_descriptor_get",
    "_signature_from_callable",
    "_void",
    "_empty",
    "_ParameterKind",
    "_POSITIONAL_ONLY",
    "_POSITIONAL_OR_KEYWORD",
    "_VAR_POSITIONAL",
    "_KEYWORD_ONLY",
    "_VAR_KEYWORD",
    "Parameter",
    "BoundArguments",
    "Signature",
    "signature",
    "BufferFlags",
];

/// The `__slots__` of the PEP 362 classes.
const PARAMETER_SLOTS: [&str; 4] = ["_name", "_kind", "_default", "_annotation"];
const BOUND_ARGUMENTS_SLOTS: [&str; 3] = ["arguments", "_signature", "__weakref__"];
const SIGNATURE_SLOTS: [&str; 2] = ["_return_annotation", "_parameters"];

/// The class-dictionary order of each class (the member descriptors are
/// added in sorted order after the class body, as `type()` does).
const CLASS_ORDERS: &[(&str, &[&str])] = &[
    ("_void", &["__module__", "__doc__"]),
    ("_empty", &["__module__", "__doc__"]),
    (
        "BlockFinder",
        &["__module__", "__doc__", "__init__", "tokeneater"],
    ),
    (
        "Traceback",
        &["__module__", "__new__", "__repr__", "__doc__"],
    ),
    (
        "FrameInfo",
        &["__module__", "__new__", "__repr__", "__doc__"],
    ),
    (
        "Parameter",
        &[
            "__module__",
            "__doc__",
            "__slots__",
            "POSITIONAL_ONLY",
            "POSITIONAL_OR_KEYWORD",
            "VAR_POSITIONAL",
            "KEYWORD_ONLY",
            "VAR_KEYWORD",
            "empty",
            "__init__",
            "__reduce__",
            "__setstate__",
            "name",
            "default",
            "annotation",
            "kind",
            "replace",
            "__str__",
            "__repr__",
            "__hash__",
            "__eq__",
            "_annotation",
            "_default",
            "_kind",
            "_name",
        ],
    ),
    (
        "BoundArguments",
        &[
            "__module__",
            "__doc__",
            "__slots__",
            "__init__",
            "signature",
            "args",
            "kwargs",
            "apply_defaults",
            "__eq__",
            "__setstate__",
            "__getstate__",
            "__repr__",
            "_signature",
            "arguments",
            "__hash__",
        ],
    ),
    (
        "Signature",
        &[
            "__module__",
            "__doc__",
            "__slots__",
            "_parameter_cls",
            "_bound_arguments_cls",
            "empty",
            "__init__",
            "from_callable",
            "parameters",
            "return_annotation",
            "replace",
            "_hash_basis",
            "__hash__",
            "__eq__",
            "_bind",
            "bind",
            "bind_partial",
            "__reduce__",
            "__setstate__",
            "__repr__",
            "__str__",
            "_parameters",
            "_return_annotation",
        ],
    ),
];

/// The docstring of a native `inspect` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// `__text_signature__` of the native callables (what `inspect.signature`
/// reports for the source's `def`s).
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    if name != "__text_signature__" {
        return None;
    }
    let function = registry_key.strip_prefix("inspect.")?;
    docs::text_signature(function).map(Value::string)
}

// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

crate::builtin_modules::macros::pyrust_int_enum! {
    pub(crate) _ParameterKind in "inspect" {
        POSITIONAL_ONLY = 0,
        POSITIONAL_OR_KEYWORD = 1,
        VAR_POSITIONAL = 2,
        KEYWORD_ONLY = 3,
        VAR_KEYWORD = 4,
    }
}

crate::builtin_modules::macros::pyrust_int_flag! {
    pub(crate) BufferFlags in "inspect" {
        SIMPLE = 0x0,
        WRITABLE = 0x1,
        FORMAT = 0x4,
        ND = 0x8,
        STRIDES = 0x10 | 0x8,
        C_CONTIGUOUS = 0x20 | 0x18,
        F_CONTIGUOUS = 0x40 | 0x18,
        ANY_CONTIGUOUS = 0x80 | 0x18,
        INDIRECT = 0x100 | 0x18,
        CONTIG = 0x8 | 0x1,
        CONTIG_RO = 0x8,
        STRIDED = 0x18 | 0x1,
        STRIDED_RO = 0x18,
        RECORDS = 0x18 | 0x1 | 0x4,
        RECORDS_RO = 0x18 | 0x4,
        FULL = 0x118 | 0x1 | 0x4,
        FULL_RO = 0x118 | 0x4,
        READ = 0x100,
        WRITE = 0x200,
    }
}

// ---------------------------------------------------------------------------
// Post-import wiring
// ---------------------------------------------------------------------------

fn module_value(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .get_attr_value(name)
        .ok_or_else(|| PyError::runtime(format!("inspect: {name} is missing")))
}

fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    class_rc(&module_value(module, name)?, name)
}

fn class_rc(value: &Value, name: &str) -> Result<ClassRc> {
    match value.kind() {
        ValueKind::PyClass(class) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("inspect: {name} is not a class"))),
    }
}

/// Move `order`'s names, in that order, ahead of every other entry.
fn reorder<S: std::hash::BuildHasher>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    order: &[&str],
) {
    for name in order.iter().rev() {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.shift_insert(0, (*name).to_string(), value);
        }
    }
}

/// Give `class` CPython's `__slots__`: the slot set and one member
/// descriptor per slot (sorted, as `type()` adds them).
fn install_slots(class: &ClassRc, slots: &[&str]) {
    let mut sorted: Vec<&str> = slots
        .iter()
        .copied()
        .filter(|slot| *slot != "__weakref__")
        .collect();
    sorted.sort_unstable();
    let descriptors: Vec<(&str, Value)> = sorted
        .iter()
        .map(|slot| {
            (
                *slot,
                pyrust_builtins::member_descriptor::member_descriptor(slot, class),
            )
        })
        .collect();
    let mut class = class.borrow_mut();
    class.slots = Some(slots.iter().map(|s| s.to_string()).collect());
    for (slot, descriptor) in descriptors {
        class.attrs.insert(slot.to_string(), descriptor);
    }
}

/// `namedtuple(typename, field_names)` in the `inspect` module.
fn namedtuple(
    interp: &mut Interpreter,
    factory: &Value,
    typename: &str,
    fields: &[&str],
) -> Result<Value> {
    call_kw(
        interp,
        factory.clone(),
        &[Value::string(typename), str_list(fields)],
        &[("module", Value::string("inspect"))],
    )
}

/// Bind what `Lib/inspect.py` gets from its imports and module-level
/// statements: the imported modules and names, the named tuples and the
/// `Traceback` / `FrameInfo` bases, the markers, `_ParameterKind` and
/// `BufferFlags`, the PEP 362 class constants and `__slots__`, and
/// CPython's namespace and class-dictionary order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // import abc, ast, dis, collections.abc, enum, importlib.machinery,
    // itertools, linecache, os, re, sys, tokenize, token, types, functools,
    // builtins
    let abc = interp.load_module("abc")?;
    let ast = interp.load_module("ast")?;
    let dis = interp.load_module("dis")?;
    interp.load_module("collections.abc")?;
    let collections = interp.load_module("collections")?;
    let enum_module = interp.load_module("enum")?;
    interp.load_module("importlib.machinery")?;
    let importlib = interp.load_module("importlib")?;
    let itertools = interp.load_module("itertools")?;
    let linecache = interp.load_module("linecache")?;
    let os = interp.load_module("os")?;
    let re = interp.load_module("re")?;
    let sys = interp.load_module("sys")?;
    let tokenize = interp.load_module("tokenize")?;
    let token = interp.load_module("token")?;
    let types = interp.load_module("types")?;
    let functools = interp.load_module("functools")?;
    let builtins = interp.load_module("builtins")?;
    // from keyword import iskeyword
    let keyword = interp.load_module("keyword")?;
    let iskeyword = interp.get_attr(&keyword, "iskeyword")?;
    // from operator import attrgetter
    let operator = interp.load_module("operator")?;
    let attrgetter = interp.get_attr(&operator, "attrgetter")?;
    // from collections import namedtuple, OrderedDict
    let namedtuple_factory = interp.get_attr(&collections, "namedtuple")?;
    let ordered_dict = interp.get_attr(&collections, "OrderedDict")?;

    let object_class = interp.get_attr(&builtins, "object")?;
    let sentinel = call(interp, object_class.clone(), &[])?;
    let marker = call(interp, object_class, &[])?;

    // The named tuples.
    let attribute = namedtuple(
        interp,
        &namedtuple_factory,
        "Attribute",
        &["name", "kind", "defining_class", "object"],
    )?;
    let arguments = namedtuple(
        interp,
        &namedtuple_factory,
        "Arguments",
        &["args", "varargs", "varkw"],
    )?;
    let full_arg_spec = namedtuple(
        interp,
        &namedtuple_factory,
        "FullArgSpec",
        &[
            "args",
            "varargs",
            "varkw",
            "defaults",
            "kwonlyargs",
            "kwonlydefaults",
            "annotations",
        ],
    )?;
    let arg_info = namedtuple(
        interp,
        &namedtuple_factory,
        "ArgInfo",
        &["args", "varargs", "keywords", "locals"],
    )?;
    let closure_vars = namedtuple(
        interp,
        &namedtuple_factory,
        "ClosureVars",
        &["nonlocals", "globals", "builtins", "unbound"],
    )?;
    let traceback_base = namedtuple(
        interp,
        &namedtuple_factory,
        "_Traceback",
        &["filename", "lineno", "function", "code_context", "index"],
    )?;
    let frame_info_base = namedtuple(
        interp,
        &namedtuple_factory,
        "_FrameInfo",
        &[
            "frame",
            "filename",
            "lineno",
            "function",
            "code_context",
            "index",
        ],
    )?;
    // class Traceback(_Traceback), class FrameInfo(_FrameInfo)
    link_class_bases(
        &class_of(module, "Traceback")?,
        vec![class_rc(&traceback_base, "_Traceback")?],
    );
    link_class_bases(
        &class_of(module, "FrameInfo")?,
        vec![class_rc(&frame_info_base, "_FrameInfo")?],
    );

    // class _ParameterKind(enum.IntEnum)
    let module_val = Value::py_module(Rc::clone(module));
    let kind_class = _ParameterKind::install(interp, &module_val)?;
    let mut kinds = Vec::with_capacity(5);
    for (index, (name, _)) in _ParameterKind::members().iter().enumerate() {
        let member = interp.get_attr(&kind_class, name)?;
        interp.assign_attr(
            member.clone(),
            "description",
            Value::string(params::DESCRIPTIONS[index]),
        )?;
        kinds.push(member);
    }
    let kind_str = Value::builtin_function("inspect._ParameterKind.__str__");
    interp.assign_attr(kind_class.clone(), "__str__", kind_str)?;
    let kinds: [Value; 5] = kinds
        .try_into()
        .map_err(|_| PyError::runtime("inspect: _ParameterKind members".into()))?;

    // class BufferFlags(enum.IntFlag)
    BufferFlags::install(interp, &module_val)?;

    let empty_class = module_value(module, "_empty")?;
    let void_class = module_value(module, "_void")?;
    let parameter = class_of(module, "Parameter")?;
    let bound_arguments = class_of(module, "BoundArguments")?;
    let signature = class_of(module, "Signature")?;
    {
        let mut class = parameter.borrow_mut();
        for (index, (name, _)) in _ParameterKind::members().iter().enumerate() {
            class
                .attrs
                .insert((*name).to_string(), kinds[index].clone());
        }
        class.attrs.insert("empty".to_string(), empty_class.clone());
    }
    {
        let mut class = signature.borrow_mut();
        class.attrs.insert(
            "_parameter_cls".to_string(),
            Value::py_class(Rc::clone(&parameter)),
        );
        class.attrs.insert(
            "_bound_arguments_cls".to_string(),
            Value::py_class(Rc::clone(&bound_arguments)),
        );
        class.attrs.insert("empty".to_string(), empty_class.clone());
    }
    install_slots(&parameter, &PARAMETER_SLOTS);
    install_slots(&bound_arguments, &BOUND_ARGUMENTS_SLOTS);
    install_slots(&signature, &SIGNATURE_SLOTS);
    for (name, order) in CLASS_ORDERS {
        let class = class_of(module, name)?;
        let mut class = class.borrow_mut();
        reorder(&mut class.attrs, order);
        class.bump_mutation_version();
    }

    // _NonUserDefinedCallables
    let mut non_user_defined = Vec::with_capacity(4);
    for name in [
        "WrapperDescriptorType",
        "MethodWrapperType",
        "ClassMethodDescriptorType",
        "BuiltinFunctionType",
    ] {
        non_user_defined.push(interp.get_attr(&types, name)?);
    }

    let end_of_block = class_of(module, "EndOfBlock")?;
    {
        let mut m = module.borrow_mut();
        m.attrs.shift_remove("_ParameterKind.__str__");
        for (name, value) in [
            ("abc", abc),
            ("ast", ast),
            ("dis", dis),
            ("collections", collections),
            ("enum", enum_module),
            ("importlib", importlib),
            ("itertools", itertools),
            ("linecache", linecache),
            ("os", os),
            ("re", re),
            ("sys", sys),
            ("tokenize", tokenize),
            ("token", token),
            ("types", types),
            ("functools", functools),
            ("builtins", builtins),
            ("iskeyword", iskeyword),
            ("attrgetter", attrgetter),
            ("namedtuple", namedtuple_factory),
            ("OrderedDict", ordered_dict),
            ("_is_coroutine_marker", marker.clone()),
            ("Attribute", attribute),
            ("Arguments", arguments),
            ("FullArgSpec", full_arg_spec),
            ("ArgInfo", arg_info),
            ("ClosureVars", closure_vars),
            ("_Traceback", traceback_base),
            ("_FrameInfo", frame_info_base),
            ("_sentinel", sentinel.clone()),
            ("_NonUserDefinedCallables", Value::tuple(non_user_defined)),
            ("_POSITIONAL_ONLY", kinds[0].clone()),
            ("_POSITIONAL_OR_KEYWORD", kinds[1].clone()),
            ("_VAR_POSITIONAL", kinds[2].clone()),
            ("_KEYWORD_ONLY", kinds[3].clone()),
            ("_VAR_KEYWORD", kinds[4].clone()),
        ] {
            m.insert_attr(name.to_string(), value);
        }
        let head: Vec<String> = m
            .attrs
            .keys()
            .filter(|name| {
                name.starts_with("__")
                    && name.ends_with("__")
                    && !matches!(name.as_str(), "__all__" | "__author__")
            })
            .cloned()
            .collect();
        let mut order: Vec<&str> = head.iter().map(String::as_str).collect();
        order.extend_from_slice(NAMESPACE_ORDER);
        reorder(&mut m.attrs, &order);
    }

    support::install_state(support::Generation {
        module: Rc::clone(module),
        empty: empty_class,
        void: void_class,
        sentinel,
        marker,
        kinds,
        end_of_block,
    });
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__author__" => Value::tuple(AUTHOR.iter().map(|s| Value::string(*s)).collect()),
        "__all__" => str_list(&ALL),
        "CO_OPTIMIZED" => Value::int(predicates::CO_OPTIMIZED),
        "CO_NEWLOCALS" => Value::int(predicates::CO_NEWLOCALS),
        "CO_VARARGS" => Value::int(predicates::CO_VARARGS),
        "CO_VARKEYWORDS" => Value::int(predicates::CO_VARKEYWORDS),
        "CO_NESTED" => Value::int(predicates::CO_NESTED),
        "CO_GENERATOR" => Value::int(predicates::CO_GENERATOR),
        "CO_NOFREE" => Value::int(predicates::CO_NOFREE),
        "CO_COROUTINE" => Value::int(predicates::CO_COROUTINE),
        "CO_ITERABLE_COROUTINE" => Value::int(predicates::CO_ITERABLE_COROUTINE),
        "CO_ASYNC_GENERATOR" => Value::int(predicates::CO_ASYNC_GENERATOR),
        "TPFLAGS_IS_ABSTRACT" => Value::int(predicates::TPFLAGS_IS_ABSTRACT),
        "modulesbyfile" => support::new_dict(),
        "_filesbymodname" => support::new_dict(),
        "GEN_CREATED" => Value::string("GEN_CREATED"),
        "GEN_RUNNING" => Value::string("GEN_RUNNING"),
        "GEN_SUSPENDED" => Value::string("GEN_SUSPENDED"),
        "GEN_CLOSED" => Value::string("GEN_CLOSED"),
        "CORO_CREATED" => Value::string("CORO_CREATED"),
        "CORO_RUNNING" => Value::string("CORO_RUNNING"),
        "CORO_SUSPENDED" => Value::string("CORO_SUSPENDED"),
        "CORO_CLOSED" => Value::string("CORO_CLOSED"),
        "AGEN_CREATED" => Value::string("AGEN_CREATED"),
        "AGEN_RUNNING" => Value::string("AGEN_RUNNING"),
        "AGEN_SUSPENDED" => Value::string("AGEN_SUSPENDED"),
        "AGEN_CLOSED" => Value::string("AGEN_CLOSED"),
    }

    fn get_annotations(args) -> Result<Value> {
        api::get_annotations(_interp, args)
    }

    fn ismodule(args) -> Result<Value> {
        api::ismodule(_interp, args)
    }

    fn isclass(args) -> Result<Value> {
        api::isclass(_interp, args)
    }

    fn ismethod(args) -> Result<Value> {
        api::ismethod(_interp, args)
    }

    fn ismethoddescriptor(args) -> Result<Value> {
        api::ismethoddescriptor(_interp, args)
    }

    fn isdatadescriptor(args) -> Result<Value> {
        api::isdatadescriptor(_interp, args)
    }

    fn ismemberdescriptor(args) -> Result<Value> {
        api::ismemberdescriptor(_interp, args)
    }

    fn isgetsetdescriptor(args) -> Result<Value> {
        api::isgetsetdescriptor(_interp, args)
    }

    fn isfunction(args) -> Result<Value> {
        api::isfunction(_interp, args)
    }

    fn _has_code_flag(args) -> Result<Value> {
        api::has_code_flag(_interp, args)
    }

    fn isgeneratorfunction(args) -> Result<Value> {
        api::isgeneratorfunction(_interp, args)
    }

    fn _has_coroutine_mark(args) -> Result<Value> {
        api::has_coroutine_mark(_interp, args)
    }

    fn markcoroutinefunction(args) -> Result<Value> {
        api::markcoroutinefunction(_interp, args)
    }

    fn iscoroutinefunction(args) -> Result<Value> {
        api::iscoroutinefunction(_interp, args)
    }

    fn isasyncgenfunction(args) -> Result<Value> {
        api::isasyncgenfunction(_interp, args)
    }

    fn isasyncgen(args) -> Result<Value> {
        api::isasyncgen(_interp, args)
    }

    fn isgenerator(args) -> Result<Value> {
        api::isgenerator(_interp, args)
    }

    fn iscoroutine(args) -> Result<Value> {
        api::iscoroutine(_interp, args)
    }

    fn isawaitable(args) -> Result<Value> {
        api::isawaitable(_interp, args)
    }

    fn istraceback(args) -> Result<Value> {
        api::istraceback(_interp, args)
    }

    fn isframe(args) -> Result<Value> {
        api::isframe(_interp, args)
    }

    fn iscode(args) -> Result<Value> {
        api::iscode(_interp, args)
    }

    fn isbuiltin(args) -> Result<Value> {
        api::isbuiltin(_interp, args)
    }

    fn ismethodwrapper(args) -> Result<Value> {
        api::ismethodwrapper(_interp, args)
    }

    fn isroutine(args) -> Result<Value> {
        api::isroutine(_interp, args)
    }

    fn isabstract(args) -> Result<Value> {
        api::isabstract(_interp, args)
    }

    fn _getmembers(args) -> Result<Value> {
        api::getmembers_private(_interp, args)
    }

    fn getmembers(args) -> Result<Value> {
        api::getmembers(_interp, args)
    }

    fn getmembers_static(args) -> Result<Value> {
        api::getmembers_static(_interp, args)
    }

    fn classify_class_attrs(args) -> Result<Value> {
        api::classify_class_attrs(_interp, args)
    }

    fn getmro(args) -> Result<Value> {
        api::getmro(_interp, args)
    }

    fn unwrap(args) -> Result<Value> {
        api::unwrap(_interp, args)
    }

    fn indentsize(args) -> Result<Value> {
        api::indentsize(_interp, args)
    }

    fn _findclass(args) -> Result<Value> {
        api::findclass(_interp, args)
    }

    fn _finddoc(args) -> Result<Value> {
        api::finddoc(_interp, args)
    }

    fn getdoc(args) -> Result<Value> {
        api::getdoc(_interp, args)
    }

    fn cleandoc(args) -> Result<Value> {
        api::cleandoc(_interp, args)
    }

    fn getfile(args) -> Result<Value> {
        api::getfile(_interp, args)
    }

    fn getmodulename(args) -> Result<Value> {
        api::getmodulename(_interp, args)
    }

    fn getsourcefile(args) -> Result<Value> {
        api::getsourcefile(_interp, args)
    }

    fn getabsfile(args) -> Result<Value> {
        api::getabsfile(_interp, args)
    }

    fn getmodule(args) -> Result<Value> {
        api::getmodule(_interp, args)
    }

    fn findsource(args) -> Result<Value> {
        api::findsource(_interp, args)
    }

    fn getcomments(args) -> Result<Value> {
        api::getcomments(_interp, args)
    }

    fn getblock(args) -> Result<Value> {
        api::getblock(_interp, args)
    }

    fn getsourcelines(args) -> Result<Value> {
        api::getsourcelines(_interp, args)
    }

    fn getsource(args) -> Result<Value> {
        api::getsource(_interp, args)
    }

    fn walktree(args) -> Result<Value> {
        api::walktree(_interp, args)
    }

    fn getclasstree(args) -> Result<Value> {
        api::getclasstree(_interp, args)
    }

    fn getargs(args) -> Result<Value> {
        api::getargs(_interp, args)
    }

    fn getfullargspec(args) -> Result<Value> {
        api::getfullargspec(_interp, args)
    }

    fn getargvalues(args) -> Result<Value> {
        api::getargvalues(_interp, args)
    }

    fn formatannotation(args) -> Result<Value> {
        api::formatannotation(_interp, args)
    }

    fn formatannotationrelativeto(args) -> Result<Value> {
        api::formatannotationrelativeto(_interp, args)
    }

    fn formatargvalues(args) -> Result<Value> {
        api::formatargvalues(_interp, args)
    }

    fn _missing_arguments(args) -> Result<Value> {
        api::missing_arguments(_interp, args)
    }

    fn _too_many(args) -> Result<Value> {
        api::too_many(_interp, args)
    }

    fn getcallargs(args) -> Result<Value> {
        api::getcallargs(_interp, args)
    }

    fn getclosurevars(args) -> Result<Value> {
        api::getclosurevars(_interp, args)
    }

    fn _get_code_position_from_tb(args) -> Result<Value> {
        api::get_code_position_from_tb(_interp, args)
    }

    fn _get_code_position(args) -> Result<Value> {
        api::get_code_position(_interp, args)
    }

    fn getframeinfo(args) -> Result<Value> {
        api::getframeinfo(_interp, args)
    }

    fn getlineno(args) -> Result<Value> {
        api::getlineno(_interp, args)
    }

    fn getouterframes(args) -> Result<Value> {
        api::getouterframes(_interp, args)
    }

    fn getinnerframes(args) -> Result<Value> {
        api::getinnerframes(_interp, args)
    }

    fn currentframe(args) -> Result<Value> {
        api::currentframe(_interp, args)
    }

    fn stack(args) -> Result<Value> {
        api::stack(_interp, args)
    }

    fn trace(args) -> Result<Value> {
        api::trace(_interp, args)
    }

    fn _static_getmro(args) -> Result<Value> {
        api::static_getmro(_interp, args)
    }

    fn _get_dunder_dict_of_class(args) -> Result<Value> {
        api::get_dunder_dict_of_class(_interp, args)
    }

    fn _check_instance(args) -> Result<Value> {
        api::check_instance(_interp, args)
    }

    fn _check_class(args) -> Result<Value> {
        api::check_class(_interp, args)
    }

    fn _shadowed_dict_from_mro_tuple(args) -> Result<Value> {
        api::shadowed_dict_from_mro_tuple(_interp, args)
    }

    fn _shadowed_dict(args) -> Result<Value> {
        api::shadowed_dict(_interp, args)
    }

    fn getattr_static(args) -> Result<Value> {
        api::getattr_static(_interp, args)
    }

    fn getgeneratorstate(args) -> Result<Value> {
        api::getgeneratorstate(_interp, args)
    }

    fn getgeneratorlocals(args) -> Result<Value> {
        api::getgeneratorlocals(_interp, args)
    }

    fn getcoroutinestate(args) -> Result<Value> {
        api::getcoroutinestate(_interp, args)
    }

    fn getcoroutinelocals(args) -> Result<Value> {
        api::getcoroutinelocals(_interp, args)
    }

    fn getasyncgenstate(args) -> Result<Value> {
        api::getasyncgenstate(_interp, args)
    }

    fn getasyncgenlocals(args) -> Result<Value> {
        api::getasyncgenlocals(_interp, args)
    }

    fn _signature_get_user_defined_method(args) -> Result<Value> {
        api::signature_get_user_defined_method(_interp, args)
    }

    fn _signature_get_partial(args) -> Result<Value> {
        api::signature_get_partial(_interp, args)
    }

    fn _signature_bound_method(args) -> Result<Value> {
        api::signature_bound_method(_interp, args)
    }

    fn _signature_is_builtin(args) -> Result<Value> {
        api::signature_is_builtin(_interp, args)
    }

    fn _signature_is_functionlike(args) -> Result<Value> {
        api::signature_is_functionlike(_interp, args)
    }

    fn _signature_strip_non_python_syntax(args) -> Result<Value> {
        api::signature_strip_non_python_syntax(_interp, args)
    }

    fn _signature_fromstr(args) -> Result<Value> {
        api::signature_fromstr(_interp, args)
    }

    fn _signature_from_builtin(args) -> Result<Value> {
        api::signature_from_builtin(_interp, args)
    }

    fn _signature_from_function(args) -> Result<Value> {
        api::signature_from_function(_interp, args)
    }

    fn _descriptor_get(args) -> Result<Value> {
        api::descriptor_get(_interp, args)
    }

    fn _signature_from_callable(args) -> Result<Value> {
        api::signature_from_callable(_interp, args)
    }

    fn signature(args) -> Result<Value> {
        api::signature(_interp, args)
    }

    fn _main(args) -> Result<Value> {
        api::main(_interp, args)
    }

    #[py_name = "_ParameterKind.__str__"]
    fn parameter_kind_str(args) -> Result<Value> {
        api::kind_str(_interp, args)
    }

    exception ClassFoundException;

    exception EndOfBlock;

    class BlockFinder {
        constants {
            "__doc__" => Value::string(docs::BLOCKFINDER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            api::blockfinder_init(_interp, args)
        }

        fn tokeneater(args) -> Result<Value> {
            api::blockfinder_tokeneater(_interp, args)
        }
    }

    class Traceback {
        constants {
            "__doc__" => Value::none(),
        }

        fn __new__(args) -> Result<Value> {
            api::traceback_new(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            api::traceback_repr(_interp, args)
        }
    }

    class FrameInfo {
        constants {
            "__doc__" => Value::none(),
        }

        fn __new__(args) -> Result<Value> {
            api::frameinfo_new(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            api::frameinfo_repr(_interp, args)
        }
    }

    class _void {
        constants {
            "__doc__" => Value::string(docs::VOID_DOC),
        }
    }

    class _empty {
        constants {
            "__doc__" => Value::string(docs::EMPTY_DOC),
        }
    }

    class Parameter {
        constants {
            "__doc__" => Value::string(docs::PARAMETER_DOC),
            "__slots__" => Value::tuple(PARAMETER_SLOTS.iter().map(|s| Value::string(*s)).collect()),
        }

        fn __init__(args) -> Result<Value> {
            api::parameter_init(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            api::parameter_reduce(_interp, args)
        }

        fn __setstate__(args) -> Result<Value> {
            api::parameter_setstate(_interp, args)
        }

        #[getter("name")]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_name")
        }

        #[getter("default")]
        fn default(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_default")
        }

        #[getter("annotation")]
        fn annotation(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_annotation")
        }

        #[getter("kind")]
        fn kind(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_kind")
        }

        fn replace(args) -> Result<Value> {
            api::parameter_replace(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            api::parameter_str(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            api::parameter_repr(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            api::parameter_hash(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            api::parameter_eq(_interp, args)
        }
    }

    class BoundArguments {
        constants {
            "__doc__" => Value::string(docs::BOUNDARGUMENTS_DOC),
            "__slots__" => Value::tuple(BOUND_ARGUMENTS_SLOTS.iter().map(|s| Value::string(*s)).collect()),
            "__hash__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            api::bound_init(_interp, args)
        }

        #[getter("signature")]
        fn signature(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_signature")
        }

        #[getter("args")]
        fn args(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            params::bound_args(_interp, self_val.0)
        }

        #[getter("kwargs")]
        fn kwargs(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            params::bound_kwargs(_interp, self_val.0)
        }

        fn apply_defaults(args) -> Result<Value> {
            api::bound_apply_defaults(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            api::bound_eq(_interp, args)
        }

        fn __setstate__(args) -> Result<Value> {
            api::bound_setstate(_interp, args)
        }

        fn __getstate__(args) -> Result<Value> {
            api::bound_getstate(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            api::bound_repr(_interp, args)
        }
    }

    class Signature {
        constants {
            "__doc__" => Value::string(docs::SIGNATURE_DOC),
            "__slots__" => Value::tuple(SIGNATURE_SLOTS.iter().map(|s| Value::string(*s)).collect()),
        }

        fn __init__(args) -> Result<Value> {
            api::signature_init(_interp, args)
        }

        #[classmethod]
        fn from_callable(args) -> Result<Value> {
            api::signature_classmethod_from_callable(_interp, args)
        }

        #[getter("parameters")]
        fn parameters(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_parameters")
        }

        #[getter("return_annotation")]
        fn return_annotation(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_return_annotation")
        }

        fn replace(args) -> Result<Value> {
            api::signature_replace(_interp, args)
        }

        fn _hash_basis(args) -> Result<Value> {
            api::signature_hash_basis(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            api::signature_hash(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            api::signature_eq(_interp, args)
        }

        fn _bind(args) -> Result<Value> {
            api::signature_bind_private(_interp, args)
        }

        fn bind(args) -> Result<Value> {
            api::signature_bind(_interp, args)
        }

        fn bind_partial(args) -> Result<Value> {
            api::signature_bind_partial(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            api::signature_reduce(_interp, args)
        }

        fn __setstate__(args) -> Result<Value> {
            api::signature_setstate(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            api::signature_repr(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            api::signature_str(_interp, args)
        }
    }
}
