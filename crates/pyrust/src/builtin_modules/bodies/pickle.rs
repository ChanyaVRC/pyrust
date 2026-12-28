// `pickle` module — 100% native Rust port of CPython 3.12.3's
// `Lib/pickle.py` (issues #3188, #3671); no Python source is injected.
//
// As in CPython, the module re-exports the accelerator: `Pickler`,
// `Unpickler`, `dump(s)`, `load(s)`, the exceptions and `PickleBuffer` come
// from the native `_pickle` module (`bodies/_pickle.rs`), and the
// pure-Python names (`_Pickler`, `_Unpickler`, `_dump`, ...) alias them.
// This file adds the module constants (every opcode, the protocol numbers,
// `format_version`, `compatible_formats`, `bytes_types`, `__all__`), the
// `copyreg` tables `pickle.py` imports, and the helper functions
// `encode_long`, `decode_long`, `whichmodule` and `_getattribute`.
//
// Reference: <https://docs.python.org/3.12/library/pickle.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::_pickle::opcodes::{DEFAULT_PROTOCOL, HIGHEST_PROTOCOL, NAMED};
use crate::builtin_modules::_pickle::pickler::{
    encode_long as encode_long_bytes, get_deep_attribute,
};
use crate::builtin_modules::_pickle::support::{call_kw, int_value, module_attr, repr, str_text};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

/// `pickle.__all__`: the public API, then every all-caps name (sorted, as
/// `dir()` lists them in `pickle.py`).
fn dunder_all() -> Value {
    let mut names: Vec<&str> = vec![
        "PickleError",
        "PicklingError",
        "UnpicklingError",
        "Pickler",
        "Unpickler",
        "dump",
        "dumps",
        "load",
        "loads",
        "PickleBuffer",
    ];
    let mut constants: Vec<&str> = NAMED.iter().map(|(name, _)| *name).collect();
    constants.extend(["DEFAULT_PROTOCOL", "HIGHEST_PROTOCOL"]);
    constants.sort_unstable();
    names.extend(constants);
    Value::list(names.into_iter().map(Value::string).collect())
}

fn sig(qualname: &'static str, params: &'static [&'static str]) -> Sig {
    Sig {
        qualname,
        params,
        defaults: 0,
        kwonly: &[],
        var_kw: false,
    }
}

/// `encode_long(x)`.
fn encode_long_impl(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&sig("encode_long", &["x"]), args)?;
    let x = bound.take_or_none(0);
    match int_value(&x) {
        Some(n) => Ok(Value::bytes(encode_long_bytes(&n))),
        None => Err(PyError::named(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'bit_length'",
                crate::interpreter::value_type_name_str(&x)
            ),
        )),
    }
}

/// `decode_long(data)`: `int.from_bytes(data, byteorder='little',
/// signed=True)`.
fn decode_long_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&sig("decode_long", &["data"]), args)?;
    let data = bound.take_or_none(0);
    if let ValueKind::Bytes(bytes) = data.kind() {
        return Ok(crate::builtin_modules::_pickle::support::int_from_bigint(
            num_bigint::BigInt::from_signed_bytes_le(bytes),
        ));
    }
    let int = module_attr(interp, "builtins", "int")?;
    let from_bytes = interp.get_attr(&int, "from_bytes")?;
    call_kw(
        interp,
        &from_bytes,
        &[data],
        &[
            ("byteorder".to_string(), Value::string("little")),
            ("signed".to_string(), Value::bool_(true)),
        ],
    )
}

/// `_getattribute(obj, name)`: `(attribute, parent)` along a dotted name.
fn getattribute_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&sig("_getattribute", &["obj", "name"]), args)?;
    let (obj, name) = (bound.take_or_none(0), bound.take_or_none(1));
    let (attr, parent) = getattribute(interp, &obj, &name)?;
    Ok(Value::tuple(vec![attr, parent]))
}

fn getattribute(interp: &mut Interpreter, obj: &Value, name: &Value) -> Result<(Value, Value)> {
    let Some(text) = str_text(name) else {
        return Err(PyError::named(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'split'",
                crate::interpreter::value_type_name_str(name)
            ),
        ));
    };
    let mut current = obj.clone();
    let mut parent = Value::none();
    for subpath in text.split('.') {
        if subpath == "<locals>" {
            let (name_repr, obj_repr) = (repr(interp, name)?, repr(interp, &current)?);
            return Err(PyError::named(
                "AttributeError",
                format!("Can't get local attribute {name_repr} on {obj_repr}"),
            ));
        }
        parent = current.clone();
        match crate::builtin_modules::_pickle::support::lookup_attr(interp, &current, subpath)? {
            Some(next) => current = next,
            None => {
                let (name_repr, obj_repr) = (repr(interp, name)?, repr(interp, &current)?);
                return Err(PyError::named(
                    "AttributeError",
                    format!("Can't get attribute {name_repr} on {obj_repr}"),
                ));
            }
        }
    }
    Ok((current, parent))
}

/// `whichmodule(obj, name)`.
fn whichmodule_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&sig("whichmodule", &["obj", "name"]), args)?;
    let (obj, name) = (bound.take_or_none(0), bound.take_or_none(1));
    if let Some(module_name) =
        crate::builtin_modules::_pickle::support::lookup_attr(interp, &obj, "__module__")?
        && !module_name.is_none()
    {
        return Ok(module_name);
    }
    // `_getattribute` raises `AttributeError` for a non-`str` name or a
    // `<locals>` path, which the loop swallows for every module.
    let dotted: Vec<String> = match str_text(&name) {
        Some(text) if !text.split('.').any(|part| part == "<locals>") => {
            text.split('.').map(str::to_string).collect()
        }
        _ => return Ok(Value::string("__main__")),
    };
    let modules = module_attr(interp, "sys", "modules")?;
    let entries = crate::builtin_modules::_pickle::support::dict_pairs(&modules);
    for (module_name, module) in entries {
        if matches!(module_name.as_str(), Some("__main__" | "__mp_main__")) || module.is_none() {
            continue;
        }
        let dotted = &dotted;
        if let Some((candidate, _)) = get_deep_attribute(interp, &module, dotted)?
            && candidate.is_identical_to(&obj)
        {
            return Ok(module_name);
        }
    }
    Ok(Value::string("__main__"))
}

/// The `__doc__` of a native `pickle` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    use crate::builtin_modules::_pickle::docs;
    let name = registry_key.strip_prefix("pickle.")?;
    Some(match name {
        "encode_long" => Some(docs::ENCODE_LONG_DOC),
        "decode_long" => Some(docs::DECODE_LONG_DOC),
        "whichmodule" => Some("Find the module an object belong to."),
        "_getattribute" => None,
        _ => return None,
    })
}

/// Fill in the module: re-export `_pickle`, add the constants and the
/// `copyreg` tables, and give `vars(pickle)` `pickle.py`'s order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let core = interp.load_module("_pickle")?;
    let core_attr = |interp: &mut Interpreter, name: &str| interp.get_attr(&core, name);
    let mut entries: Vec<(String, Value)> = Vec::new();
    for name in [
        "dispatch_table",
        "_extension_registry",
        "_inverted_registry",
        "_extension_cache",
    ] {
        entries.push((name.to_string(), module_attr(interp, "copyreg", name)?));
    }
    entries.push((
        "maxsize".to_string(),
        module_attr(interp, "sys", "maxsize")?,
    ));
    entries.push(("__all__".to_string(), dunder_all()));
    entries.push((
        "PickleBuffer".to_string(),
        core_attr(interp, "PickleBuffer")?,
    ));
    entries.push(("_HAVE_PICKLE_BUFFER".to_string(), Value::bool_(true)));
    let bytes_types = Value::tuple(vec![
        module_attr(interp, "builtins", "bytes")?,
        module_attr(interp, "builtins", "bytearray")?,
    ]);
    entries.push(("bytes_types".to_string(), bytes_types));
    entries.push(("format_version".to_string(), Value::string("4.0")));
    entries.push((
        "compatible_formats".to_string(),
        Value::list(
            ["1.0", "1.1", "1.2", "1.3", "2.0", "3.0", "4.0", "5.0"]
                .into_iter()
                .map(Value::string)
                .collect(),
        ),
    ));
    entries.push(("HIGHEST_PROTOCOL".to_string(), Value::int(HIGHEST_PROTOCOL)));
    entries.push(("DEFAULT_PROTOCOL".to_string(), Value::int(DEFAULT_PROTOCOL)));
    for name in ["PickleError", "PicklingError", "UnpicklingError"] {
        entries.push((name.to_string(), core_attr(interp, name)?));
    }
    for (name, op) in NAMED {
        entries.push(((*name).to_string(), Value::bytes(op.to_vec())));
    }
    entries.push((
        "_tuplesize2code".to_string(),
        Value::list(
            [b")".as_slice(), b"\x85", b"\x86", b"\x87"]
                .into_iter()
                .map(|op| Value::bytes(op.to_vec()))
                .collect(),
        ),
    ));
    let (pickler, unpickler) = (
        core_attr(interp, "Pickler")?,
        core_attr(interp, "Unpickler")?,
    );
    let (dump, dumps) = (core_attr(interp, "dump")?, core_attr(interp, "dumps")?);
    let (load, loads) = (core_attr(interp, "load")?, core_attr(interp, "loads")?);
    let mut m = module.borrow_mut();
    for name in ["_getattribute", "whichmodule", "encode_long", "decode_long"] {
        if let Some(value) = m.remove_attr(name) {
            entries.push((name.to_string(), value));
        }
    }
    for (name, value) in [
        ("_Pickler", pickler.clone()),
        ("_Unpickler", unpickler.clone()),
        ("_dump", dump.clone()),
        ("_dumps", dumps.clone()),
        ("_load", load.clone()),
        ("_loads", loads.clone()),
        ("Pickler", pickler),
        ("Unpickler", unpickler),
        ("dump", dump),
        ("dumps", dumps),
        ("load", load),
        ("loads", loads),
    ] {
        entries.push((name.to_string(), value));
    }
    for (name, value) in entries {
        m.remove_attr(&name);
        m.insert_attr(name, value);
    }
    Ok(())
}

/// `python -m pickle [-t] [-v] [pickle_file ...]`, run by the private
/// `_pyrust_cli` module.
pub(crate) fn run_main(interp: &mut Interpreter) -> Result<Value> {
    use crate::builtin_modules::bz2::support::{call, method};
    use crate::builtin_modules::cli_support::{Parser, field, flag, sys_attr, text};

    let parser = Parser::new(
        interp,
        &[("description", text("display contents of the pickle files"))],
    )?;
    parser.add(
        interp,
        &["pickle_file"],
        &[("nargs", text("*")), ("help", text("the pickle file"))],
    )?;
    parser.add(
        interp,
        &["-t", "--test"],
        &[
            ("action", text("store_true")),
            ("help", text("run self-test suite")),
        ],
    )?;
    parser.add(
        interp,
        &["-v"],
        &[
            ("action", text("store_true")),
            ("help", text("run verbosely; only affects self-test run")),
        ],
    )?;
    let args = parser.parse(interp, None)?;

    if flag(interp, &args, "test")? {
        // `pickle._test()`: `doctest.testmod()`, which reads `-v` from `sys.argv`.
        let doctest = interp.load_module("doctest")?;
        return method(interp, &doctest, "testmod", &[]);
    }
    let files = field(interp, &args, "pickle_file")?;
    let files = interp.collect_iterable(&files)?;
    if files.is_empty() {
        return parser.print_help(interp);
    }
    let pickle = interp.load_module("pickle")?;
    let load = interp.get_attr(&pickle, "load")?;
    let pprint = interp.load_module("pprint")?;
    for file in files {
        let obj = if file.as_str() == Some("-") {
            let stdin = sys_attr(interp, "stdin")?;
            let buffer = interp.get_attr(&stdin, "buffer")?;
            call(interp, load.clone(), &[buffer])?
        } else {
            let f = call(interp, Value::builtin_function("open"), &[file, text("rb")])?;
            let loaded = call(interp, load.clone(), std::slice::from_ref(&f));
            method(interp, &f, "close", &[])?;
            loaded?
        };
        method(interp, &pprint, "pprint", &[obj])?;
    }
    Ok(Value::none())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(crate::builtin_modules::_pickle::docs::PICKLE_MODULE_DOC),
    }

    fn _getattribute(args) -> Result<Value> {
        getattribute_impl(_interp, args)
    }

    fn whichmodule(args) -> Result<Value> {
        whichmodule_impl(_interp, args)
    }

    fn encode_long(args) -> Result<Value> {
        encode_long_impl(args)
    }

    fn decode_long(args) -> Result<Value> {
        decode_long_impl(_interp, args)
    }
}
