// `importlib` package module — 100% native Rust port of CPython 3.12.3's
// `Lib/importlib/__init__.py` (issues #3189, #3505); there is no Python-source
// injection.
//
// Public API (`__all__`): `__import__`, `import_module`, `invalidate_caches`
// and `reload`.  The submodules (`machinery`, `util`, `abc`, `resources`,
// `readers`, `simple`, `metadata`) are native modules loaded on explicit
// import, exactly like CPython's package.
//
// - `import_module` mirrors `name.startswith('.')` + `_bootstrap._gcd_import`
//   (`_sanity_check`, `_resolve_name`, `_find_and_load`) and returns the
//   target module, not the top-level package.
// - `invalidate_caches` calls `finder.invalidate_caches()` on every
//   `sys.meta_path` entry that defines it.
// - `reload` re-finds the spec through `_find_spec` and re-executes the module
//   in place through `_bootstrap._exec`, so references to the module object
//   see the new attributes.  A re-entrant `reload()` of a module that is
//   already being reloaded returns the in-progress module (`_RELOADING`).
//
// PyRust specifics:
// - `__import__` applies `_bootstrap._sanity_check` and then delegates to the
//   runtime's import statement (CPython's `_bootstrap.__import__` is the same
//   algorithm written in Python).
// - `sys.meta_path` holds CPython's `[BuiltinImporter, FrozenImporter,
//   PathFinder]` (issue #4048); when every finder misses, `_find_spec` falls
//   back to the built-in module table and `importlib.machinery.PathFinder`.
// - A native built-in module whose parent is not a package (no `__path__`)
//   reloads with `path=None` instead of raising `AttributeError`.
//
// Reference: <https://docs.python.org/3.12/library/importlib.html>

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::importlib_util::{
    self as util, call, call_method, from_none, get_attr_opt, has_attr, in_sys_modules, repr_of, s,
    str_of, sys_attr, sys_modules_get, type_error,
};
use crate::builtin_modules::json::args::{self, Sig};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

const SIG_DUNDER_IMPORT: Sig = Sig {
    qualname: "__import__",
    params: &["name", "globals", "locals", "fromlist", "level"],
    defaults: 4,
    kwonly: &[],
    var_kw: false,
};
const SIG_IMPORT_MODULE: Sig = Sig {
    qualname: "import_module",
    params: &["name", "package"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};
const SIG_INVALIDATE_CACHES: Sig = Sig {
    qualname: "invalidate_caches",
    params: &[],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const SIG_RELOAD: Sig = Sig {
    qualname: "reload",
    params: &["module"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

// Per-interpreter state (`gil_local!`): `importlib._RELOADING`, the modules
// whose `reload()` is currently running, keyed by module name.
//
// (a) Why not a module attribute: CPython exposes the dict, but nothing reads
//     it back and an in-flight `reload()` must not be disturbed by Python code
//     rebinding or clearing it.
// (b) Entries only live for the duration of one `reload()` call: the entry is
//     always removed before `reload()` returns, on success and on error.
pyrust_core::gil_local! {
    static RELOADING: RefCell<IndexMap<String, Value>> = RefCell::new(IndexMap::new());
}

/// `import_module(name, package=None)`.
fn import_module_impl(interp: &mut Interpreter, name: &Value, package: &Value) -> Result<Value> {
    // `if name.startswith('.'):` — a non-`str` goes through the attribute
    // protocol, so it raises CPython's `AttributeError`.
    let dotted = match name.as_str() {
        Some(text) => text.starts_with('.'),
        None => {
            let result = call_method(interp, name, "startswith", &[s(".")])?;
            interp.truthy_value(&result)?
        }
    };
    let mut level = 0usize;
    if dotted {
        if !interp.truthy_value(package)? {
            let repr = repr_of(interp, name)?;
            return Err(type_error(format!(
                "the 'package' argument is required to perform a relative import for {repr}"
            )));
        }
        level = name
            .as_str()
            .map_or(0, |text| text.chars().take_while(|c| *c == '.').count());
    }

    // `_bootstrap._gcd_import(name[level:], package, level)`: `_sanity_check`.
    let Some(text) = name.as_str() else {
        let class = interp.get_attr(name, "__class__")?;
        let class = repr_of(interp, &class)?;
        return Err(type_error(format!("module name must be str, not {class}")));
    };
    let relative = &text[level..];
    let fullname = if level > 0 {
        if package.as_str().is_none() {
            return Err(type_error("__package__ not set to a string"));
        }
        let resolved = util::resolve_name_level(interp, &s(relative), package, level)?;
        str_of(interp, &resolved)?
    } else if relative.is_empty() {
        return Err(PyError::named(
            "ValueError",
            "Empty module name".to_string(),
        ));
    } else {
        relative.to_string()
    };
    // `_find_and_load(name, _gcd_import)`.
    interp.load_module(&fullname)
}

/// `__import__(name, globals, locals, fromlist, level)`: `_bootstrap`'s
/// argument checks (`_sanity_check`), then the runtime's import statement.
fn import_dunder_impl(
    interp: &mut Interpreter,
    name: &Value,
    globals: &Value,
    locals: &Value,
    fromlist: &Value,
    level: &Value,
) -> Result<Value> {
    let Some(text) = name.as_str() else {
        let class = interp.get_attr(name, "__class__")?;
        let class = repr_of(interp, &class)?;
        return Err(type_error(format!("module name must be str, not {class}")));
    };
    if let Some(level) = level.as_int() {
        if level < 0 {
            return Err(PyError::named(
                "ValueError",
                "level must be >= 0".to_string(),
            ));
        }
        if level == 0 && text.is_empty() {
            return Err(PyError::named(
                "ValueError",
                "Empty module name".to_string(),
            ));
        }
    }
    let import = Value::builtin_function("__import__");
    let values = [
        name.clone(),
        globals.clone(),
        locals.clone(),
        fromlist.clone(),
        level.clone(),
    ];
    let expanded: Vec<ExpandedCallArg> = values
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(import, &expanded)
}

/// `invalidate_caches()`.
fn invalidate_caches_impl(interp: &mut Interpreter) -> Result<()> {
    let meta_path = sys_attr(interp, "meta_path")?;
    let path_finder =
        crate::builtin_modules::importlib_machinery::bootstrap_attr(interp, "PathFinder")?;
    let mut invalidated_path_finder = false;
    for finder in interp.collect_iterable(&meta_path)? {
        if finder.is_identical_to(&path_finder) {
            invalidated_path_finder = true;
        }
        if has_attr(interp, &finder, "invalidate_caches")? {
            call_method(interp, &finder, "invalidate_caches", &[])?;
        }
    }
    if !invalidated_path_finder {
        call_method(interp, &path_finder, "invalidate_caches", &[])?;
    }
    Ok(())
}

/// Mirror CPython 3.12.3's `Lib/importlib/__init__.py` bootstrap aliasing:
/// bind `_bootstrap = _frozen_importlib` (`__name__ = 'importlib._bootstrap'`,
/// `__package__ = 'importlib'`) and `_bootstrap_external =
/// _frozen_importlib_external` (`__name__ = 'importlib._bootstrap_external'`,
/// `__package__ = 'importlib'`) and register both aliases in `sys.modules`.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let bootstrap = interp.load_module("_frozen_importlib")?;
    if let ValueKind::PyModule(m) = bootstrap.kind() {
        let mut borrowed = m.borrow_mut();
        borrowed.insert_attr(
            "__name__".to_string(),
            Value::string("importlib._bootstrap"),
        );
        borrowed.insert_attr("__package__".to_string(), Value::string("importlib"));
    }
    interp.register_module_alias("importlib._bootstrap", &bootstrap)?;
    module
        .borrow_mut()
        .insert_attr("_bootstrap".to_string(), bootstrap);

    let bootstrap_external = interp.load_module("_frozen_importlib_external")?;
    if let ValueKind::PyModule(m) = bootstrap_external.kind() {
        let mut borrowed = m.borrow_mut();
        borrowed.insert_attr(
            "__name__".to_string(),
            Value::string("importlib._bootstrap_external"),
        );
        borrowed.insert_attr("__package__".to_string(), Value::string("importlib"));
    }
    interp.register_module_alias("importlib._bootstrap_external", &bootstrap_external)?;
    if let Ok(pack) = interp.get_attr(&bootstrap_external, "_pack_uint32") {
        module
            .borrow_mut()
            .insert_attr("_pack_uint32".to_string(), pack);
    }
    if let Ok(unpack) = interp.get_attr(&bootstrap_external, "_unpack_uint32") {
        module
            .borrow_mut()
            .insert_attr("_unpack_uint32".to_string(), unpack);
    }
    module
        .borrow_mut()
        .insert_attr("_bootstrap_external".to_string(), bootstrap_external);
    Ok(())
}

/// `reload(module)`.
fn reload_impl(interp: &mut Interpreter, module: &Value) -> Result<Value> {
    // `name = module.__spec__.name`, falling back to `module.__name__`.
    let from_spec = match get_attr_opt(interp, module, "__spec__")? {
        Some(spec) => get_attr_opt(interp, &spec, "name")?,
        None => None,
    };
    let name = match from_spec {
        Some(name) => name,
        None => match get_attr_opt(interp, module, "__name__")? {
            Some(name) => name,
            None => return Err(type_error("reload() argument must be a module")),
        },
    };

    // `if sys.modules.get(name) is not module:`
    let modules = sys_attr(interp, "modules")?;
    let current = call_method(interp, &modules, "get", std::slice::from_ref(&name))?;
    if !current.is_identical_to(module) {
        let text = str_of(interp, &name)?;
        return Err(PyError::import_error(
            "ImportError",
            format!("module {text} not in sys.modules"),
            Some(text),
        ));
    }
    let Some(name_text) = name.as_str().map(str::to_string) else {
        // `name.rpartition('.')` below: the receiver's own error.
        call_method(interp, &name, "rpartition", &[s(".")])?;
        return Err(type_error("reload() argument must be a module"));
    };

    // `if name in _RELOADING: return _RELOADING[name]`
    if let Some(active) = RELOADING.with(|map| map.borrow().get(&name_text).cloned()) {
        return Ok(active);
    }
    RELOADING.with(|map| {
        map.borrow_mut().insert(name_text.clone(), module.clone());
    });
    let result = reload_locked(interp, module, &name, &name_text);
    RELOADING.with(|map| {
        map.borrow_mut().shift_remove(&name_text);
    });
    result
}

/// The body of `reload()`'s `try:` block.
fn reload_locked(
    interp: &mut Interpreter,
    module: &Value,
    name: &Value,
    name_text: &str,
) -> Result<Value> {
    let parent_name = name_text.rsplit_once('.').map_or("", |(parent, _)| parent);
    let pkgpath = if parent_name.is_empty() {
        Value::none()
    } else {
        let parent_key = s(parent_name);
        if !in_sys_modules(interp, &parent_key)? {
            let repr = repr_of(interp, &parent_key)?;
            let error = PyError::import_error(
                "ImportError",
                format!("parent {repr} not in sys.modules"),
                Some(parent_name.to_string()),
            );
            return Err(from_none(interp, error));
        }
        let parent = sys_modules_get(interp, &parent_key)?;
        match get_attr_opt(interp, &parent, "__path__")? {
            Some(path) => path,
            // A native built-in module needs no parent package path.
            None if crate::builtin_modules::is_builtin_module(name_text) => Value::none(),
            None => interp.get_attr(&parent, "__path__")?,
        }
    };

    // `spec = module.__spec__ = _bootstrap._find_spec(name, pkgpath, target)`
    let spec = util::find_spec_private_impl(interp, name, &pkgpath, module)?;
    interp.assign_attr(module.clone(), "__spec__", spec.clone())?;
    if spec.is_none() {
        let repr = repr_of(interp, name)?;
        return Err(PyError::import_error(
            "ModuleNotFoundError",
            format!("spec not found for the module {repr}"),
            Some(name_text.to_string()),
        ));
    }
    exec_spec(interp, &spec, module)?;
    // The module may have replaced itself in `sys.modules`.
    sys_modules_get(interp, name)
}

/// `_bootstrap._exec(spec, module)`.
fn exec_spec(interp: &mut Interpreter, spec: &Value, module: &Value) -> Result<()> {
    let name = interp.get_attr(spec, "name")?;
    let modules = sys_attr(interp, "modules")?;
    let current = call_method(interp, &modules, "get", std::slice::from_ref(&name))?;
    if !current.is_identical_to(module) {
        let repr = repr_of(interp, &name)?;
        let text = str_of(interp, &name)?;
        return Err(PyError::import_error(
            "ImportError",
            format!("module {repr} not in sys.modules"),
            Some(text),
        ));
    }
    let executed = exec_spec_body(interp, spec, module, &name);
    // `finally:` update the order of insertion into `sys.modules` for module
    // clean-up at shutdown.
    let moved = call_method(interp, &modules, "pop", std::slice::from_ref(&name))?;
    call_method(interp, &modules, "__setitem__", &[name, moved])?;
    executed
}

fn exec_spec_body(
    interp: &mut Interpreter,
    spec: &Value,
    module: &Value,
    name: &Value,
) -> Result<()> {
    let loader = interp.get_attr(spec, "loader")?;
    if loader.is_none() {
        let locations = interp.get_attr(spec, "submodule_search_locations")?;
        if locations.is_none() {
            let text = str_of(interp, name)?;
            return Err(PyError::import_error(
                "ImportError",
                "missing loader",
                Some(text),
            ));
        }
        // Namespace package.
        return util::init_module_attrs_impl(interp, spec, module, true);
    }
    util::init_module_attrs_impl(interp, spec, module, true)?;
    if has_attr(interp, &loader, "exec_module")? {
        call_method(interp, &loader, "exec_module", std::slice::from_ref(module))?;
        return Ok(());
    }
    // `_warnings.warn(msg, ImportWarning)` then `spec.loader.load_module(name)`.
    let object_name = match get_attr_opt(interp, &loader, "__qualname__")? {
        Some(qualname) => str_of(interp, &qualname)?,
        None => {
            let class = interp.get_attr(&loader, "__class__")?;
            let qualname = interp.get_attr(&class, "__qualname__")?;
            str_of(interp, &qualname)?
        }
    };
    let message = format!("{object_name}.exec_module() not found; falling back to load_module()");
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let builtins = interp.load_module("builtins")?;
    let category = interp.get_attr(&builtins, "ImportWarning")?;
    call(interp, &warn, &[s(&message), category])?;
    call_method(interp, &loader, "load_module", std::slice::from_ref(name))?;
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string("A pure Python implementation of import."),
        "__all__" => Value::list(vec![
            Value::string("__import__"),
            Value::string("import_module"),
            Value::string("invalidate_caches"),
            Value::string("reload"),
        ]),
    }

    /// Import a module.
    ///
    /// The 'globals' argument is used to infer where the import is occurring from
    /// to handle relative imports. The 'locals' argument is ignored. The
    /// 'fromlist' argument specifies what should exist as attributes on the module
    /// being imported (e.g. ``from module import <fromlist>``).  The 'level'
    /// argument represents the package location to import from in a relative
    /// import (e.g. ``from ..pkg import mod`` would have a 'level' of 2).
    #[py_name = "__import__"]
    fn import_dunder(args) -> Result<Value> {
        let mut b = args::bind(&SIG_DUNDER_IMPORT, args)?;
        let name = b.take_or_none(0);
        let globals = b.take_or_none(1);
        let locals = b.take_or_none(2);
        let fromlist = b.take_or(3, || Value::tuple(Vec::new()));
        let level = b.take_or(4, || Value::int(0));
        import_dunder_impl(_interp, &name, &globals, &locals, &fromlist, &level)
    }

    /// Call the invalidate_caches() method on all meta path finders stored in
    /// sys.meta_path (where implemented).
    fn invalidate_caches(args) -> Result<Value> {
        args::bind(&SIG_INVALIDATE_CACHES, args)?;
        invalidate_caches_impl(_interp)?;
        Ok(Value::none())
    }

    /// Import a module.
    ///
    /// The 'package' argument is required when performing a relative import. It
    /// specifies the package to use as the anchor point from which to resolve the
    /// relative import to an absolute import.
    fn import_module(args) -> Result<Value> {
        let mut b = args::bind(&SIG_IMPORT_MODULE, args)?;
        let name = b.take_or_none(0);
        let package = b.take_or_none(1);
        import_module_impl(_interp, &name, &package)
    }

    /// Reload the module and return it.
    ///
    /// The module must have been successfully imported before.
    fn reload(args) -> Result<Value> {
        let mut b = args::bind(&SIG_RELOAD, args)?;
        let module = b.take_or_none(0);
        reload_impl(_interp, &module)
    }
}
