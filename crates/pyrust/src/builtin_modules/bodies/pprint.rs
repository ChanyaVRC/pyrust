// `pprint` module — 100% native Rust port of CPython 3.12.3's `Lib/pprint.py`
// (issues #2812, #3523); no Python source is injected.
//
// `Lib/pprint.py` is the `PrettyPrinter` class — `_format` decides between
// the one-line `repr` (`_repr` -> `format` -> `_safe_repr`) and one of the
// `_pprint_*` wrapping handlers it finds in the `_dispatch` table (keyed by
// `type(object).__repr__`) or the dataclass handler — plus the
// `pprint` / `pformat` / `pp` / `saferepr` / `isreadable` / `isrecursive`
// conveniences and the `_safe_key` helper that orders unorderable keys.
//
// The port mirrors it line by line and keeps its late-bound structure: every
// `self.<method>(...)` of the source goes back through `self` (running the
// native method directly while no subclass or instance attribute shadows it,
// see `pprint/dispatch.rs`), `_dispatch` is a real class-level dict that
// subclasses can read and extend, `context` is the Python dict the source
// passes around, the options are the instance attributes `__init__` sets, and
// the module globals (`PrettyPrinter`, `_StringIO`, `_dataclasses`, `_types`,
// `_sys`, `pprint`, `_safe_key`) are read when the source reads them.  The
// only shortcut is invisible: `pformat` accumulates text natively until
// Python code needs the stream, at which point it becomes the `_StringIO()`
// CPython creates up front.
//
// Reference: <https://docs.python.org/3.12/library/pprint.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

#[path = "pprint/dispatch.rs"]
mod dispatch;
#[path = "pprint/docs.rs"]
mod docs;
#[path = "pprint/printer.rs"]
mod printer;
#[path = "pprint/support.rs"]
mod support;

use dispatch::{METHODS, NativeId};
use printer::{At, Depth, native_handler};
use support::{
    Stream, call, call_kw, call_method, compare, global, int_arg, safe_lt_fallback, truthy,
    try_swallow, type_error, value_error,
};

// ---------------------------------------------------------------------------
// Signatures
// ---------------------------------------------------------------------------

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const OPTIONS: &[&str] = &["compact", "sort_dicts", "underscore_numbers"];

const SIG_PPRINT: Sig = Sig {
    qualname: "pprint",
    params: &["object", "stream", "indent", "width", "depth"],
    defaults: 4,
    kwonly: OPTIONS,
    var_kw: false,
};
const SIG_PFORMAT: Sig = Sig {
    qualname: "pformat",
    params: &["object", "indent", "width", "depth"],
    defaults: 3,
    kwonly: OPTIONS,
    var_kw: false,
};
const SIG_SAFEREPR: Sig = sig("saferepr", &["object"], 0);
const SIG_ISREADABLE: Sig = sig("isreadable", &["object"], 0);
const SIG_ISRECURSIVE: Sig = sig("isrecursive", &["object"], 0);
const SIG_SAFE_TUPLE: Sig = sig("_safe_tuple", &["t"], 0);
const SIG_RECURSION: Sig = sig("_recursion", &["object"], 0);
const SIG_WRAP_BYTES_REPR: Sig = sig("_wrap_bytes_repr", &["object", "width", "allowance"], 0);
const SIG_SAFE_KEY_INIT: Sig = sig("_safe_key.__init__", &["self", "obj"], 0);
const SIG_SAFE_KEY_LT: Sig = sig("_safe_key.__lt__", &["self", "other"], 0);

const SIG_INIT: Sig = Sig {
    qualname: "PrettyPrinter.__init__",
    params: &["self", "indent", "width", "depth", "stream"],
    defaults: 4,
    kwonly: OPTIONS,
    var_kw: false,
};
const SIG_PP_PPRINT: Sig = sig("PrettyPrinter.pprint", &["self", "object"], 0);
const SIG_PP_PFORMAT: Sig = sig("PrettyPrinter.pformat", &["self", "object"], 0);
const SIG_PP_ISRECURSIVE: Sig = sig("PrettyPrinter.isrecursive", &["self", "object"], 0);
const SIG_PP_ISREADABLE: Sig = sig("PrettyPrinter.isreadable", &["self", "object"], 0);
const SIG_REPR: Sig = sig(
    "PrettyPrinter._repr",
    &["self", "object", "context", "level"],
    0,
);
const SIG_FORMAT_METHOD: Sig = sig(
    "PrettyPrinter.format",
    &["self", "object", "context", "maxlevels", "level"],
    0,
);
const SIG_SAFE_REPR: Sig = sig(
    "PrettyPrinter._safe_repr",
    &["self", "object", "context", "maxlevels", "level"],
    0,
);

const HANDLER_PARAMS: &[&str] = &[
    "self",
    "object",
    "stream",
    "indent",
    "allowance",
    "context",
    "level",
];
const ITEMS_PARAMS: &[&str] = &[
    "self",
    "items",
    "stream",
    "indent",
    "allowance",
    "context",
    "level",
];

const fn handler_sig(qualname: &'static str) -> Sig {
    sig(qualname, HANDLER_PARAMS, 0)
}

const fn items_sig(qualname: &'static str) -> Sig {
    sig(qualname, ITEMS_PARAMS, 0)
}

const SIG_FORMAT: Sig = handler_sig("PrettyPrinter._format");
const SIG_PPRINT_DATACLASS: Sig = handler_sig("PrettyPrinter._pprint_dataclass");
const SIG_PPRINT_DICT: Sig = handler_sig("PrettyPrinter._pprint_dict");
const SIG_PPRINT_ORDERED_DICT: Sig = handler_sig("PrettyPrinter._pprint_ordered_dict");
const SIG_PPRINT_LIST: Sig = handler_sig("PrettyPrinter._pprint_list");
const SIG_PPRINT_TUPLE: Sig = handler_sig("PrettyPrinter._pprint_tuple");
const SIG_PPRINT_SET: Sig = handler_sig("PrettyPrinter._pprint_set");
const SIG_PPRINT_STR: Sig = handler_sig("PrettyPrinter._pprint_str");
const SIG_PPRINT_BYTES: Sig = handler_sig("PrettyPrinter._pprint_bytes");
const SIG_PPRINT_BYTEARRAY: Sig = handler_sig("PrettyPrinter._pprint_bytearray");
const SIG_PPRINT_MAPPINGPROXY: Sig = handler_sig("PrettyPrinter._pprint_mappingproxy");
const SIG_PPRINT_SIMPLENAMESPACE: Sig = handler_sig("PrettyPrinter._pprint_simplenamespace");
const SIG_PPRINT_DEFAULT_DICT: Sig = handler_sig("PrettyPrinter._pprint_default_dict");
const SIG_PPRINT_COUNTER: Sig = handler_sig("PrettyPrinter._pprint_counter");
const SIG_PPRINT_CHAIN_MAP: Sig = handler_sig("PrettyPrinter._pprint_chain_map");
const SIG_PPRINT_DEQUE: Sig = handler_sig("PrettyPrinter._pprint_deque");
const SIG_PPRINT_USER_DICT: Sig = handler_sig("PrettyPrinter._pprint_user_dict");
const SIG_PPRINT_USER_LIST: Sig = handler_sig("PrettyPrinter._pprint_user_list");
const SIG_PPRINT_USER_STRING: Sig = handler_sig("PrettyPrinter._pprint_user_string");
const SIG_FORMAT_DICT_ITEMS: Sig = items_sig("PrettyPrinter._format_dict_items");
const SIG_FORMAT_NAMESPACE_ITEMS: Sig = items_sig("PrettyPrinter._format_namespace_items");
const SIG_FORMAT_ITEMS: Sig = items_sig("PrettyPrinter._format_items");

/// `__all__`.
const ALL: &[&str] = &[
    "pprint",
    "pformat",
    "isreadable",
    "isrecursive",
    "saferepr",
    "PrettyPrinter",
    "pp",
];

fn all_list() -> Value {
    Value::list(ALL.iter().map(|name| Value::string(*name)).collect())
}

// ---------------------------------------------------------------------------
// Method entry points (Python arguments -> the native implementation)
// ---------------------------------------------------------------------------

/// The `(self, object, stream, indent, allowance, context, level)` arguments.
fn bind_handler(
    interp: &mut Interpreter,
    sig: &Sig,
    args: &[ExpandedCallArg],
) -> Result<(Value, Value, Stream, At, Value)> {
    let mut b = bind(sig, args)?;
    let this = b.take_or_none(0);
    let object = b.take_or_none(1);
    let stream = Stream::Py(b.take_or_none(2));
    let indent = int_arg(interp, &b.take_or_none(3))?;
    let allowance = int_arg(interp, &b.take_or_none(4))?;
    let context = b.take_or_none(5);
    let level = int_arg(interp, &b.take_or_none(6))?;
    Ok((
        this,
        object,
        stream,
        At {
            indent,
            allowance,
            level,
        },
        context,
    ))
}

/// A `_format`-shaped method called from Python.
fn handler_entry(
    interp: &mut Interpreter,
    sig: &Sig,
    id: NativeId,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, object, mut stream, at, context) = bind_handler(interp, sig, args)?;
    let Some(native) = native_handler(id) else {
        return Err(PyError::runtime(format!(
            "pprint: {} is not a handler",
            id.name()
        )));
    };
    native(interp, &this, &object, &mut stream, at, &context)?;
    Ok(Value::none())
}

/// Which `_format_*_items` method an items entry point runs.
#[derive(Clone, Copy)]
enum ItemsKind {
    Dict,
    Namespace,
    Plain,
}

/// `_format_dict_items` / `_format_namespace_items` / `_format_items` called
/// from Python.
fn items_entry(
    interp: &mut Interpreter,
    sig: &Sig,
    kind: ItemsKind,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, items, mut stream, at, context) = bind_handler(interp, sig, args)?;
    match kind {
        ItemsKind::Dict => {
            let pairs = printer::pairs_of(interp, &items)?;
            printer::format_dict_items(interp, &this, pairs, &mut stream, at, &context)?;
        }
        ItemsKind::Namespace => {
            let pairs = printer::pairs_of(interp, &items)?;
            printer::format_namespace_items(interp, &this, pairs, &mut stream, at, &context)?;
        }
        ItemsKind::Plain => {
            printer::format_items(interp, &this, &items, &mut stream, at, &context)?;
        }
    }
    Ok(Value::none())
}

/// The `(self, object, context, maxlevels, level)` arguments of `format` /
/// `_safe_repr`.
fn bind_format(
    interp: &mut Interpreter,
    sig: &Sig,
    args: &[ExpandedCallArg],
) -> Result<(Value, Value, Value, Value, i64)> {
    let mut b = bind(sig, args)?;
    let this = b.take_or_none(0);
    let object = b.take_or_none(1);
    let context = b.take_or_none(2);
    let maxlevels = b.take_or_none(3);
    let level = int_arg(interp, &b.take_or_none(4))?;
    Ok((this, object, context, maxlevels, level))
}

/// `PrettyPrinter.__init__`.
#[allow(clippy::too_many_arguments)]
fn printer_init(
    interp: &mut Interpreter,
    this: &Value,
    indent: Value,
    width: Value,
    depth: Value,
    stream: Value,
    compact: Value,
    sort_dicts: Value,
    underscore_numbers: Value,
) -> Result<()> {
    let _frame = interp.enter_native_frame()?;
    let indent = printer::to_int(interp, indent)?;
    let width = printer::to_int(interp, width)?;
    if compare(interp, &indent, crate::ast::BinaryOp::Lt, &Value::int(0))? {
        return Err(value_error("indent must be >= 0"));
    }
    if !depth.is_none() && compare(interp, &depth, crate::ast::BinaryOp::Le, &Value::int(0))? {
        return Err(value_error("depth must be > 0"));
    }
    if !truthy(interp, &width)? {
        return Err(value_error("width must be != 0"));
    }
    interp.assign_attr(this.clone(), "_depth", depth)?;
    interp.assign_attr(this.clone(), "_indent_per_level", indent)?;
    interp.assign_attr(this.clone(), "_width", width)?;
    let stream = if !stream.is_none() {
        stream
    } else {
        let sys = global(interp, "_sys")?;
        interp.get_attr(&sys, "stdout")?
    };
    interp.assign_attr(this.clone(), "_stream", stream)?;
    let compact = Value::bool_(truthy(interp, &compact)?);
    interp.assign_attr(this.clone(), "_compact", compact)?;
    interp.assign_attr(this.clone(), "_sort_dicts", sort_dicts)?;
    interp.assign_attr(this.clone(), "_underscore_numbers", underscore_numbers)?;
    Ok(())
}

/// `PrettyPrinter()._safe_repr(object, {}, None, 0)[index]` (`saferepr`,
/// `isreadable`, `isrecursive`).
fn safe_repr_item(interp: &mut Interpreter, object: Value, index: usize) -> Result<Value> {
    let _frame = interp.enter_native_frame()?;
    let class = global(interp, "PrettyPrinter")?;
    let printer = call(interp, class, &[])?;
    let context = support::new_context();
    let maxlevels = Value::none();
    let fmt = printer::call_safe_repr(
        interp,
        &printer,
        &object,
        &context,
        Depth {
            maxlevels: &maxlevels,
            level: 0,
        },
    )?;
    fmt.item(interp, index)
}

/// The keyword options shared by `pprint()` and `pformat()`.
fn option_kwargs(
    b: &mut crate::builtin_modules::json::args::Bound,
    first: usize,
) -> Vec<(String, Value)> {
    vec![
        (
            "compact".to_string(),
            b.take_or(first, || Value::bool_(false)),
        ),
        (
            "sort_dicts".to_string(),
            b.take_or(first + 1, || Value::bool_(true)),
        ),
        (
            "underscore_numbers".to_string(),
            b.take_or(first + 2, || Value::bool_(false)),
        ),
    ]
}

/// `pp(object, *args, sort_dicts=False, **kwargs)`.
fn pp_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = interp.enter_native_frame()?;
    let mut positional: Vec<Value> = Vec::new();
    let mut object_kw: Option<Value> = None;
    let mut sort_dicts: Option<Value> = None;
    let mut kwargs: Vec<(String, Value)> = Vec::new();
    for arg in args.iter().filter(|a| a.name.is_none()) {
        positional.push(arg.value.clone());
    }
    for arg in args {
        let Some(name) = &arg.name else { continue };
        match name.as_str() {
            "object" if !positional.is_empty() || object_kw.is_some() => {
                return Err(type_error("pp() got multiple values for argument 'object'"));
            }
            "object" => object_kw = Some(arg.value.clone()),
            "sort_dicts" => sort_dicts = Some(arg.value.clone()),
            _ => kwargs.push((name.clone(), arg.value.clone())),
        }
    }
    if positional.is_empty() {
        match object_kw {
            Some(object) => positional.push(object),
            None => {
                return Err(type_error(
                    "pp() missing 1 required positional argument: 'object'",
                ));
            }
        }
    }
    let mut kw = vec![(
        "sort_dicts".to_string(),
        sort_dicts.unwrap_or_else(|| Value::bool_(false)),
    )];
    kw.extend(kwargs);
    let pprint = global(interp, "pprint")?;
    call_kw(interp, pprint, &positional, &kw)?;
    Ok(Value::none())
}

/// `_safe_key.__lt__(self, other)`.
fn safe_key_lt(interp: &mut Interpreter, this: &Value, other: &Value) -> Result<Value> {
    let _frame = interp.enter_native_frame()?;
    let a = interp.get_attr(this, "obj")?;
    let b = interp.get_attr(other, "obj")?;
    let attempt = try_swallow(
        || interp.eval_binary(a.clone(), crate::ast::BinaryOp::Lt, b.clone()),
        |err| err.class_name_is("TypeError"),
    )?;
    match attempt {
        Ok(result) => Ok(result),
        Err(_) => Ok(Value::bool_(safe_lt_fallback(interp, &a, &b)?)),
    }
}

// ---------------------------------------------------------------------------
// Module setup
// ---------------------------------------------------------------------------

/// The docstring of a native `pprint` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn class_of(
    module: &Rc<RefCell<PyModule>>,
    name: &str,
) -> Result<Rc<RefCell<crate::value::PyClass>>> {
    match module.borrow().get_attr_value(name) {
        Some(value) => match value.kind() {
            ValueKind::PyClass(class) => Ok(Rc::clone(class)),
            _ => Err(PyError::runtime(format!("pprint: {name} is not a class"))),
        },
        None => Err(PyError::runtime(format!("pprint: {name} missing"))),
    }
}

/// Bind what `Lib/pprint.py` creates at import time beyond its `def`s and
/// `class`es: the imported modules, `_builtin_scalars`, the
/// `PrettyPrinter._dispatch` table and `_safe_key.__slots__`; and record the
/// native methods for `self.<method>` resolution.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let module_value = Value::py_module(Rc::clone(module));

    // import collections as _collections
    // import dataclasses as _dataclasses
    // import re
    // import sys as _sys
    // import types as _types
    // from io import StringIO as _StringIO
    let collections = interp.load_module("collections")?;
    let dataclasses = interp.load_module("dataclasses")?;
    let re = interp.load_module("re")?;
    let sys = interp.load_module("sys")?;
    let types = interp.load_module("types")?;
    let io = interp.load_module("io")?;
    let string_io = interp.get_attr(&io, "StringIO")?;
    for (name, value) in [
        ("_collections", collections.clone()),
        ("_dataclasses", dataclasses),
        ("re", re),
        ("_sys", sys),
        ("_types", types.clone()),
        ("_StringIO", string_io),
    ] {
        interp.assign_attr(module_value.clone(), name, value)?;
    }

    // _builtin_scalars = frozenset({str, bytes, bytearray, float, complex,
    //                               bool, type(None)})
    let mut scalars = Vec::new();
    for name in ["str", "bytes", "bytearray", "float", "complex", "bool"] {
        scalars.push(support::builtin(interp, name)?);
    }
    scalars.push(support::type_of(interp, &Value::none())?);
    let scalars = support::call_builtin(interp, "frozenset", &[Value::list(scalars)])?;
    interp.assign_attr(module_value.clone(), "_builtin_scalars", scalars)?;

    // The native methods of this generation, for `self.<method>` resolution.
    let class = class_of(module, "PrettyPrinter")?;
    let generation: Vec<Value> = {
        let class = class.borrow();
        METHODS
            .iter()
            .map(|(name, _)| class.attrs.get(*name).cloned().unwrap_or_else(Value::none))
            .collect()
    };
    dispatch::register(generation.clone());

    // PrettyPrinter._dispatch: `type.__repr__` -> handler, in source order.
    let mut owners: Vec<(Value, NativeId)> = Vec::new();
    for (name, id) in [
        ("dict", NativeId::PprintDict),
        ("list", NativeId::PprintList),
        ("tuple", NativeId::PprintTuple),
        ("set", NativeId::PprintSet),
        ("frozenset", NativeId::PprintSet),
        ("str", NativeId::PprintStr),
        ("bytes", NativeId::PprintBytes),
        ("bytearray", NativeId::PprintBytearray),
    ] {
        owners.push((support::builtin(interp, name)?, id));
    }
    let collection = |interp: &mut Interpreter, name: &str| interp.get_attr(&collections, name);
    // `OrderedDict` follows `dict`; the `types` and remaining `collections`
    // entries follow `bytearray`, as in the class body.
    let ordered_dict = collection(interp, "OrderedDict")?;
    owners.insert(1, (ordered_dict, NativeId::PprintOrderedDict));
    owners.push((
        interp.get_attr(&types, "MappingProxyType")?,
        NativeId::PprintMappingproxy,
    ));
    owners.push((
        interp.get_attr(&types, "SimpleNamespace")?,
        NativeId::PprintSimplenamespace,
    ));
    for (name, id) in [
        ("defaultdict", NativeId::PprintDefaultDict),
        ("Counter", NativeId::PprintCounter),
        ("ChainMap", NativeId::PprintChainMap),
        ("deque", NativeId::PprintDeque),
        ("UserDict", NativeId::PprintUserDict),
        ("UserList", NativeId::PprintUserList),
        ("UserString", NativeId::PprintUserString),
    ] {
        owners.push((collection(interp, name)?, id));
    }
    let table = support::new_context();
    for (owner, id) in owners {
        let key = interp.get_attr(&owner, "__repr__")?;
        crate::builtin_modules::operator::setitem_value(
            interp,
            table.clone(),
            key,
            generation[id as usize].clone(),
        )?;
    }
    class
        .borrow_mut()
        .attrs
        .insert("_dispatch".to_string(), table);

    class.borrow().bump_mutation_version();

    // class _safe_key: __slots__ = ['obj']
    let safe_key = class_of(module, "_safe_key")?;
    safe_key.borrow_mut().slots = Some(std::iter::once("obj".to_string()).collect());
    safe_key.borrow().bump_mutation_version();
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
    }

    fn pprint(args) -> Result<Value> {
        let _frame = _interp.enter_native_frame()?;
        let mut b = bind(&SIG_PPRINT, args)?;
        let object = b.take_or_none(0);
        let stream = b.take_or_none(1);
        let indent = b.take_or(2, || Value::int(1));
        let width = b.take_or(3, || Value::int(80));
        let depth = b.take_or_none(4);
        let mut kw = vec![
            ("stream".to_string(), stream),
            ("indent".to_string(), indent),
            ("width".to_string(), width),
            ("depth".to_string(), depth),
        ];
        kw.extend(option_kwargs(&mut b, 5));
        let class = global(_interp, "PrettyPrinter")?;
        let printer = call_kw(_interp, class, &[], &kw)?;
        call_method(_interp, &printer, "pprint", &[object])?;
        Ok(Value::none())
    }

    fn pformat(args) -> Result<Value> {
        let _frame = _interp.enter_native_frame()?;
        let mut b = bind(&SIG_PFORMAT, args)?;
        let object = b.take_or_none(0);
        let indent = b.take_or(1, || Value::int(1));
        let width = b.take_or(2, || Value::int(80));
        let depth = b.take_or_none(3);
        let mut kw = vec![
            ("indent".to_string(), indent),
            ("width".to_string(), width),
            ("depth".to_string(), depth),
        ];
        kw.extend(option_kwargs(&mut b, 4));
        let class = global(_interp, "PrettyPrinter")?;
        let printer = call_kw(_interp, class, &[], &kw)?;
        call_method(_interp, &printer, "pformat", &[object])
    }

    fn pp(args) -> Result<Value> {
        pp_impl(_interp, args)
    }

    fn saferepr(args) -> Result<Value> {
        let mut b = bind(&SIG_SAFEREPR, args)?;
        safe_repr_item(_interp, b.take_or_none(0), 0)
    }

    fn isreadable(args) -> Result<Value> {
        let mut b = bind(&SIG_ISREADABLE, args)?;
        safe_repr_item(_interp, b.take_or_none(0), 1)
    }

    fn isrecursive(args) -> Result<Value> {
        let mut b = bind(&SIG_ISRECURSIVE, args)?;
        safe_repr_item(_interp, b.take_or_none(0), 2)
    }

    class _safe_key {
        constants {
            "__doc__" => Value::string(docs::SAFE_KEY_DOC),
            "__slots__" => Value::list(vec![Value::string("obj")]),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_SAFE_KEY_INIT, args)?;
            let this = b.take_or_none(0);
            let obj = b.take_or_none(1);
            _interp.assign_attr(this, "obj", obj)?;
            Ok(Value::none())
        }

        fn __lt__(args) -> Result<Value> {
            let mut b = bind(&SIG_SAFE_KEY_LT, args)?;
            let this = b.take_or_none(0);
            let other = b.take_or_none(1);
            safe_key_lt(_interp, &this, &other)
        }
    }

    fn _safe_tuple(args) -> Result<Value> {
        let mut b = bind(&SIG_SAFE_TUPLE, args)?;
        let t = b.take_or_none(0);
        let first = crate::builtin_modules::operator::getitem_value(_interp, t.clone(), Value::int(0))?;
        let second = crate::builtin_modules::operator::getitem_value(_interp, t, Value::int(1))?;
        let safe_key = global(_interp, "_safe_key")?;
        let first = call(_interp, safe_key.clone(), &[first])?;
        let second = call(_interp, safe_key, &[second])?;
        Ok(Value::tuple(vec![first, second]))
    }

    class PrettyPrinter {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_INIT, args)?;
            let this = b.take_or_none(0);
            let indent = b.take_or(1, || Value::int(1));
            let width = b.take_or(2, || Value::int(80));
            let depth = b.take_or_none(3);
            let stream = b.take_or_none(4);
            let compact = b.take_or(5, || Value::bool_(false));
            let sort_dicts = b.take_or(6, || Value::bool_(true));
            let underscore_numbers = b.take_or(7, || Value::bool_(false));
            printer_init(
                _interp,
                &this,
                indent,
                width,
                depth,
                stream,
                compact,
                sort_dicts,
                underscore_numbers,
            )?;
            Ok(Value::none())
        }

        fn pprint(args) -> Result<Value> {
            let mut b = bind(&SIG_PP_PPRINT, args)?;
            let this = b.take_or_none(0);
            let object = b.take_or_none(1);
            printer::pprint_method(_interp, &this, &object)?;
            Ok(Value::none())
        }

        fn pformat(args) -> Result<Value> {
            let mut b = bind(&SIG_PP_PFORMAT, args)?;
            let this = b.take_or_none(0);
            let object = b.take_or_none(1);
            printer::pformat_method(_interp, &this, &object)
        }

        fn isrecursive(args) -> Result<Value> {
            let mut b = bind(&SIG_PP_ISRECURSIVE, args)?;
            let this = b.take_or_none(0);
            let object = b.take_or_none(1);
            printer::isrecursive_method(_interp, &this, &object)
        }

        fn isreadable(args) -> Result<Value> {
            let mut b = bind(&SIG_PP_ISREADABLE, args)?;
            let this = b.take_or_none(0);
            let object = b.take_or_none(1);
            printer::isreadable_method(_interp, &this, &object)
        }

        fn _format(args) -> Result<Value> {
            handler_entry(_interp, &SIG_FORMAT, NativeId::Format, args)
        }

        fn _pprint_dataclass(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_DATACLASS, NativeId::PprintDataclass, args)
        }

        fn _pprint_dict(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_DICT, NativeId::PprintDict, args)
        }

        fn _pprint_ordered_dict(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_ORDERED_DICT, NativeId::PprintOrderedDict, args)
        }

        fn _pprint_list(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_LIST, NativeId::PprintList, args)
        }

        fn _pprint_tuple(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_TUPLE, NativeId::PprintTuple, args)
        }

        fn _pprint_set(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_SET, NativeId::PprintSet, args)
        }

        fn _pprint_str(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_STR, NativeId::PprintStr, args)
        }

        fn _pprint_bytes(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_BYTES, NativeId::PprintBytes, args)
        }

        fn _pprint_bytearray(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_BYTEARRAY, NativeId::PprintBytearray, args)
        }

        fn _pprint_mappingproxy(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_MAPPINGPROXY, NativeId::PprintMappingproxy, args)
        }

        fn _pprint_simplenamespace(args) -> Result<Value> {
            handler_entry(
                _interp,
                &SIG_PPRINT_SIMPLENAMESPACE,
                NativeId::PprintSimplenamespace,
                args,
            )
        }

        fn _format_dict_items(args) -> Result<Value> {
            items_entry(_interp, &SIG_FORMAT_DICT_ITEMS, ItemsKind::Dict, args)
        }

        fn _format_namespace_items(args) -> Result<Value> {
            items_entry(_interp, &SIG_FORMAT_NAMESPACE_ITEMS, ItemsKind::Namespace, args)
        }

        fn _format_items(args) -> Result<Value> {
            items_entry(_interp, &SIG_FORMAT_ITEMS, ItemsKind::Plain, args)
        }

        fn _repr(args) -> Result<Value> {
            let mut b = bind(&SIG_REPR, args)?;
            let this = b.take_or_none(0);
            let object = b.take_or_none(1);
            let context = b.take_or_none(2);
            let level = int_arg(_interp, &b.take_or_none(3))?;
            printer::repr_(_interp, &this, &object, &context, level)
        }

        fn format(args) -> Result<Value> {
            let (this, object, context, maxlevels, level) =
                bind_format(_interp, &SIG_FORMAT_METHOD, args)?;
            let depth = Depth {
                maxlevels: &maxlevels,
                level,
            };
            Ok(printer::format_method(_interp, &this, &object, &context, depth)?.into_value())
        }

        fn _pprint_default_dict(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_DEFAULT_DICT, NativeId::PprintDefaultDict, args)
        }

        fn _pprint_counter(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_COUNTER, NativeId::PprintCounter, args)
        }

        fn _pprint_chain_map(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_CHAIN_MAP, NativeId::PprintChainMap, args)
        }

        fn _pprint_deque(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_DEQUE, NativeId::PprintDeque, args)
        }

        fn _pprint_user_dict(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_USER_DICT, NativeId::PprintUserDict, args)
        }

        fn _pprint_user_list(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_USER_LIST, NativeId::PprintUserList, args)
        }

        fn _pprint_user_string(args) -> Result<Value> {
            handler_entry(_interp, &SIG_PPRINT_USER_STRING, NativeId::PprintUserString, args)
        }

        fn _safe_repr(args) -> Result<Value> {
            let (this, object, context, maxlevels, level) =
                bind_format(_interp, &SIG_SAFE_REPR, args)?;
            let depth = Depth {
                maxlevels: &maxlevels,
                level,
            };
            Ok(printer::safe_repr(_interp, &this, &object, &context, depth)?.into_value())
        }
    }

    fn _recursion(args) -> Result<Value> {
        let mut b = bind(&SIG_RECURSION, args)?;
        let object = b.take_or_none(0);
        Ok(Value::string(support::recursion_text(_interp, &object)?))
    }

    fn _wrap_bytes_repr(args) -> Result<Value> {
        let mut b = bind(&SIG_WRAP_BYTES_REPR, args)?;
        let object = b.take_or_none(0);
        let width = int_arg(_interp, &b.take_or_none(1))?;
        let allowance = int_arg(_interp, &b.take_or_none(2))?;
        let data = printer::bytes_data(_interp, &object)?;
        let reprs: Vec<Value> = printer::wrap_bytes_repr(&data, width, allowance)
            .into_iter()
            .map(Value::string)
            .collect();
        support::call_builtin(_interp, "iter", &[Value::list(reprs)])
    }
}
