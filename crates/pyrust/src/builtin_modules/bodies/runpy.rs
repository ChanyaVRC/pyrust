// `runpy` module — 100% native Rust port of CPython 3.12.3's `Lib/runpy.py`
// (issues #3229, #3597); no Python source is injected.
//
// The public surface is the source's: `run_module` and `run_path`
// (`__all__`), the private `_TempModule` and `_ModifiedArgv0` context
// managers, `_run_code`, `_run_module_code`, `_get_module_details`, `_Error`,
// `_run_module_as_main`, `_get_main_module_details` and `_get_code_from_file`,
// and the source's imports (`sys`, `importlib`, `io`, `os`, `ModuleType`), in
// the source's namespace order.
//
// As in the source, the `def`s read the module globals at call time and go
// through the Python protocols (`sys.modules`, `sys.argv`, `sys.path`,
// `importlib.util.find_spec`, the loaders' `get_code`, `pkgutil.get_importer`
// and `pkgutil.read_code`, `exec`), so patched globals, importers and loaders
// behave as in CPython.
//
// Layout of `bodies/runpy/`: `api` (the `def`s and class methods), `support`
// (module state and shared Python operations), `docs` (CPython's docstrings).
//
// Reference: <https://docs.python.org/3.12/library/runpy.html>

#[path = "runpy/api.rs"]
mod api;
#[path = "runpy/docs.rs"]
mod docs;
#[path = "runpy/native_modules.rs"]
pub(crate) mod native_modules;
#[path = "runpy/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, value_class};
use crate::value::{PyModule, Value, ValueKind};

/// `__all__`.
const ALL: [&str; 2] = ["run_module", "run_path"];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 18] = [
    "__doc__",
    "sys",
    "importlib",
    "io",
    "os",
    "__all__",
    "ModuleType",
    "_TempModule",
    "_ModifiedArgv0",
    "_run_code",
    "_run_module_code",
    "_get_module_details",
    "_Error",
    "_run_module_as_main",
    "run_module",
    "_get_main_module_details",
    "_get_code_from_file",
    "run_path",
];

/// The docstring of a native `runpy` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Bind what `Lib/runpy.py` gets from its imports and module-level
/// statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    support::install(module);
    // import sys
    let sys = interp.load_module("sys")?;
    // import importlib.machinery; import importlib.util
    let importlib = interp.load_module("importlib")?;
    interp.load_module("importlib.machinery")?;
    interp.load_module("importlib.util")?;
    // import io; import os
    let io = interp.load_module("io")?;
    let os = interp.load_module("os")?;
    // ModuleType = type(sys)
    let module_type = value_class(&sys);

    // `class _Error(Exception)` docstring.
    if let Some(error) = module.borrow().get_attr_value("_Error")
        && let ValueKind::PyClass(class) = error.kind()
    {
        class
            .borrow_mut()
            .attrs
            .insert("__doc__".to_string(), Value::string(docs::ERROR_DOC));
    }

    let mut m = module.borrow_mut();
    for (name, value) in [
        ("__doc__", Value::string(docs::MODULE_DOC)),
        ("sys", sys),
        ("importlib", importlib),
        ("io", io),
        ("os", os),
        (
            "__all__",
            Value::list(ALL.iter().map(|name| Value::string(*name)).collect()),
        ),
        ("ModuleType", module_type),
    ] {
        m.insert_attr(name.to_string(), value);
    }
    let attrs = &mut m.attrs;
    for name in MODULE_ORDER.iter().rev() {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.shift_insert(0, (*name).to_string(), value);
        }
    }
    Ok(())
}

pyrust_module! {
    class _TempModule {
        constants {
            "__doc__" => Value::string(docs::TEMP_MODULE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            api::temp_module_init(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            api::temp_module_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            api::temp_module_exit(_interp, args)
        }
    }

    class _ModifiedArgv0 {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            api::modified_argv0_init(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            api::modified_argv0_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            api::modified_argv0_exit(_interp, args)
        }
    }

    exception _Error;

    fn _run_code(args) -> Result<Value> {
        api::run_code(_interp, args)
    }

    fn _run_module_code(args) -> Result<Value> {
        api::run_module_code(_interp, args)
    }

    fn _get_module_details(args) -> Result<Value> {
        api::get_module_details(_interp, args)
    }

    fn _run_module_as_main(args) -> Result<Value> {
        api::run_module_as_main(_interp, args)
    }

    fn run_module(args) -> Result<Value> {
        api::run_module(_interp, args)
    }

    fn _get_main_module_details(args) -> Result<Value> {
        api::get_main_module_details(_interp, args)
    }

    fn _get_code_from_file(args) -> Result<Value> {
        api::get_code_from_file(_interp, args)
    }

    fn run_path(args) -> Result<Value> {
        api::run_path(_interp, args)
    }
}
