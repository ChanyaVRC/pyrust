// `pkgutil` module — 100% native Rust port of CPython 3.12.3's
// `Lib/pkgutil.py` (issues #3229, #3596); no Python source is injected.
//
// The public surface is the source's: `ModuleInfo` (a real
// `collections.namedtuple`), `read_code`, `walk_packages`, `iter_modules`,
// the `simplegeneric` (`functools.singledispatch`) `iter_importer_modules`
// with its `FileFinder` (`_iter_file_finder_modules`) and
// `zipimport.zipimporter` (`iter_zipimport_modules`) implementations,
// `get_importer`, `iter_importers`, the deprecated `get_loader` /
// `find_loader`, `extend_path`, `get_data`, `resolve_name` (with the lazy
// `_NAME_PATTERN` global), and the source's imports (`namedtuple`,
// `simplegeneric`, `importlib`, `os`, `sys`, `ModuleType`, `warnings`,
// `zipimport`, `zipimporter`), in the source's namespace order.
//
// As in the source, the `def`s read the module globals at call time and go
// through the Python protocols (`sys.path_hooks`, `sys.path_importer_cache`,
// `os.listdir`, the importers' `find_spec` / `iter_modules`, ...), so patched
// globals and user importers behave as in CPython.  `walk_packages`,
// `iter_modules`, `iter_importers` and the `iter_importer_modules`
// implementations are lazy native generators.
//
// PyRust differences, kept to what the runtime needs:
// - `sys.path_hooks` has no `FileFinder` hook (the runtime importer reads
//   directories natively), so `get_importer` runs what that last hook would
//   once every entry rejected a path: directories get a cached `FileFinder`.
// - `resolve_name` matches `_NAME_PATTERN`'s regex natively instead of
//   compiling it with `re` on first use; `_NAME_PATTERN` stays `None` unless
//   the user binds a pattern, which is then used.
//
// Layout of `bodies/pkgutil/`: `api` (the plain `def`s), `walk` (the
// generators), `support` (module state and shared Python operations),
// `docs` (CPython's docstrings).
//
// Reference: <https://docs.python.org/3.12/library/pkgutil.html>

#[path = "pkgutil/api.rs"]
mod api;
#[path = "pkgutil/docs.rs"]
mod docs;
#[path = "pkgutil/support.rs"]
mod support;
#[path = "pkgutil/walk.rs"]
mod walk;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

use support::{call, call_kw, s};

/// `__all__`.
const ALL: [&str; 10] = [
    "get_importer",
    "iter_importers",
    "get_loader",
    "find_loader",
    "walk_packages",
    "iter_modules",
    "get_data",
    "read_code",
    "extend_path",
    "ModuleInfo",
];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 26] = [
    "__doc__",
    "namedtuple",
    "simplegeneric",
    "importlib",
    "os",
    "sys",
    "ModuleType",
    "warnings",
    "__all__",
    "ModuleInfo",
    "read_code",
    "walk_packages",
    "iter_modules",
    "iter_importer_modules",
    "_iter_file_finder_modules",
    "zipimport",
    "zipimporter",
    "iter_zipimport_modules",
    "get_importer",
    "iter_importers",
    "get_loader",
    "find_loader",
    "extend_path",
    "get_data",
    "_NAME_PATTERN",
    "resolve_name",
];

/// The docstring of a native `pkgutil` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn module_value(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .get_attr_value(name)
        .ok_or_else(|| crate::error::PyError::runtime(format!("pkgutil: native {name} is missing")))
}

/// Bind what `Lib/pkgutil.py` gets from its imports and module-level
/// statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    support::install(module);
    // from collections import namedtuple
    let collections = interp.load_module("collections")?;
    let namedtuple = interp.get_attr(&collections, "namedtuple")?;
    // from functools import singledispatch as simplegeneric
    let functools = interp.load_module("functools")?;
    let simplegeneric = interp.get_attr(&functools, "singledispatch")?;
    // import importlib, importlib.util, importlib.machinery, os, os.path, sys
    let importlib = interp.load_module("importlib")?;
    interp.load_module("importlib.util")?;
    let machinery = interp.load_module("importlib.machinery")?;
    let os = interp.load_module("os")?;
    interp.load_module("os.path")?;
    let sys = interp.load_module("sys")?;
    // from types import ModuleType
    let types = interp.load_module("types")?;
    let module_type = interp.get_attr(&types, "ModuleType")?;
    // import warnings
    let warnings = interp.load_module("warnings")?;

    // ModuleInfo = namedtuple('ModuleInfo', 'module_finder name ispkg')
    // ModuleInfo.__doc__ = 'A namedtuple with minimal info about a module.'
    let module_info = call_kw(
        interp,
        namedtuple.clone(),
        &[s("ModuleInfo"), s("module_finder name ispkg")],
        &[("module", s("pkgutil"))],
    )?;
    interp.assign_attr(module_info.clone(), "__doc__", s(docs::MODULE_INFO_DOC))?;

    // @simplegeneric
    // def iter_importer_modules(importer, prefix=''): ...
    let base = module_value(module, "iter_importer_modules")?;
    let iter_importer_modules = call(interp, simplegeneric.clone(), &[base])?;
    let register = interp.get_attr(&iter_importer_modules, "register")?;
    // iter_importer_modules.register(
    //     importlib.machinery.FileFinder, _iter_file_finder_modules)
    let file_finder = interp.get_attr(&machinery, "FileFinder")?;
    let file_finder_impl = module_value(module, "_iter_file_finder_modules")?;
    call(interp, register.clone(), &[file_finder, file_finder_impl])?;

    let mut bindings: Vec<(&str, Value)> = vec![
        ("__doc__", s(docs::MODULE_DOC)),
        ("namedtuple", namedtuple),
        ("simplegeneric", simplegeneric),
        ("importlib", importlib),
        ("os", os),
        ("sys", sys),
        ("ModuleType", module_type),
        ("warnings", warnings),
        (
            "__all__",
            Value::list(ALL.iter().map(|name| s(name)).collect()),
        ),
        ("ModuleInfo", module_info),
        ("iter_importer_modules", iter_importer_modules),
        ("_NAME_PATTERN", Value::none()),
    ];

    // try:
    //     import zipimport
    //     from zipimport import zipimporter
    //     ...
    //     iter_importer_modules.register(zipimporter, iter_zipimport_modules)
    // except ImportError:
    //     pass
    let zip_support = interp.load_module("zipimport").and_then(|zipimport| {
        let zipimporter = interp.get_attr(&zipimport, "zipimporter")?;
        Ok((zipimport, zipimporter))
    });
    match zip_support {
        Ok((zipimport, zipimporter)) => {
            let zip_impl = module_value(module, "iter_zipimport_modules")?;
            call(interp, register, &[zipimporter.clone(), zip_impl])?;
            bindings.push(("zipimport", zipimport));
            bindings.push(("zipimporter", zipimporter));
        }
        Err(_) => {
            module
                .borrow_mut()
                .attrs
                .shift_remove("iter_zipimport_modules");
        }
    }

    let mut m = module.borrow_mut();
    for (name, value) in bindings {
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
    fn read_code(args) -> Result<Value> {
        api::read_code(_interp, args)
    }

    fn walk_packages(args) -> Result<Value> {
        walk::walk_packages(args)
    }

    fn iter_modules(args) -> Result<Value> {
        walk::iter_modules(args)
    }

    fn iter_importer_modules(args) -> Result<Value> {
        api::iter_importer_modules(_interp, args)
    }

    fn _iter_file_finder_modules(args) -> Result<Value> {
        walk::iter_file_finder_modules(args)
    }

    fn iter_zipimport_modules(args) -> Result<Value> {
        walk::iter_zipimport_modules(args)
    }

    fn get_importer(args) -> Result<Value> {
        api::get_importer(_interp, args)
    }

    fn iter_importers(args) -> Result<Value> {
        walk::iter_importers(args)
    }

    fn get_loader(args) -> Result<Value> {
        api::get_loader(_interp, args)
    }

    fn find_loader(args) -> Result<Value> {
        api::find_loader(_interp, args)
    }

    fn extend_path(args) -> Result<Value> {
        api::extend_path(_interp, args)
    }

    fn get_data(args) -> Result<Value> {
        api::get_data(_interp, args)
    }

    fn resolve_name(args) -> Result<Value> {
        api::resolve_name(_interp, args)
    }
}
