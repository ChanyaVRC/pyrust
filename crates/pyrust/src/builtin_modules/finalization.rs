use std::rc::Rc;

use crate::interpreter::{Interpreter, NativeIteratorClass};
use crate::value::ValueKind;

/// Apply native module-specific class wiring before a built-in module enters
/// the import cache. Exact module names and exported attributes belong here;
/// the generic importer only invokes this hook.
pub(crate) fn prepare_builtin_module(name: &str, interpreter: &mut Interpreter, module: &Value) {
    // A native stdlib package carries its CPython location on `__path__`,
    // which the spec built on first observation shares (issue #4045).
    if is_builtin_package(name)
        && let ValueKind::PyModule(package) = module.kind()
    {
        native_packages::bind_package_path(interpreter, name, package);
    }
    match name {
        "sys" => {
            interpreter.initialize_system_module(module);
            prepare_sys_module(interpreter, module);
        }
        "abc" => abc::prepare_module(module),
        "collections" => prepare_collections_module(module),
        "contextlib" => contextlib::prepare_module(interpreter, module),
        "functools" => prepare_functools_module(module),
        "itertools" => prepare_itertools_module(module),
        "io" => io::prepare_module(interpreter, module),
        "os" => os::prepare_module(interpreter, module),
        #[cfg(unix)]
        "posix" => posix::prepare_module(interpreter, module),
        "warnings" => prepare_warnings_module(interpreter, module),
        "reprlib" => reprlib::prepare_module(interpreter, module),
        "pickletools" => pickletools::prepare_module(interpreter, module),
        "getopt" => getopt::prepare_module(interpreter, module),
        "getpass" => getpass::prepare_module(module),
        "urllib.response" => urllib_response::prepare_module(interpreter, module),
        "urllib.error" => urllib_error::prepare_module(interpreter, module),
        "copy" => copy::prepare_module(interpreter, module),
        "hashlib" => hashlib::prepare_module(interpreter, module),
        "hmac" => hmac::prepare_module(interpreter, module),
        "fnmatch" => fnmatch::prepare_module(interpreter, module),
        "linecache" => linecache::prepare_module(interpreter, module),
        "sysconfig" => sysconfig::prepare_module(interpreter, module),
        "filecmp" => filecmp::prepare_module(interpreter, module),
        "fileinput" => fileinput::prepare_module(interpreter, module),
        "shutil" => shutil::prepare_module(interpreter, module),
        "tempfile" => tempfile::prepare_module(interpreter, module),
        "http.cookies" => http_cookies::prepare_module(interpreter, module),
        "cmd" => cmd::prepare_module(interpreter, module),
        "mimetypes" => mimetypes::prepare_module(interpreter, module),
        "timeit" => timeit::prepare_module(interpreter, module),
        "codeop" => codeop::prepare_module(interpreter, module),
        "code" => code::prepare_module(interpreter, module),
        "statistics" => statistics::prepare_module(interpreter, module),
        "netrc" => netrc::prepare_module(interpreter, module),
        "operator" => operator::prepare_module(interpreter, module),
        "optparse" => optparse::prepare_module(interpreter, module),
        "opcode" => opcode::prepare_module(interpreter, module),
        "this" => this::prepare_module(interpreter),
        "antigravity" => antigravity::prepare_module(interpreter),
        "pdb" => pdb::prepare_module(interpreter, module),
        "cProfile" => cprofile::prepare_module(interpreter, module),
        "profile" => profile::prepare_module(interpreter, module),
        "pstats" => pstats::prepare_module(interpreter, module),
        "pydoc" => pydoc::prepare_module(interpreter, module),
        "gc" => gc::prepare_module(interpreter, module),
        "dbm.dumb" => dbm_dumb::prepare_module(interpreter, module),
        #[cfg(unix)]
        "_gdbm" => _gdbm::prepare_module(interpreter, module),
        #[cfg(unix)]
        "_dbm" => _dbm::prepare_module(interpreter, module),
        "dbm" => dbm::prepare_module(interpreter, module),
        "struct" => struct_mod::prepare_module(interpreter, module),
        "binascii" => binascii::prepare_module(interpreter, module),
        "bisect" => bisect::prepare_module(interpreter, module),
        "unicodedata" => unicodedata::prepare_module(interpreter, module),
        "zlib" => zlib::prepare_module(interpreter, module),
        "shelve" => shelve::prepare_module(interpreter, module),
        "plistlib" => plistlib::prepare_module(interpreter, module),
        #[cfg(windows)]
        "nt" => nt::prepare_module(interpreter, module),
        #[cfg(windows)]
        "winreg" => winreg::prepare_module(interpreter, module),
        _ => {}
    }
}

/// Deferred half of `post_load_dispatch`: run (at most once) the
/// initialization step that hook left pending on a built-in module.
///
/// `observed` names the attribute Python code is about to read, rebind or
/// delete; the step then runs only if it affects that attribute.  `None`
/// runs it unconditionally (the import system needs its effect).
///
/// For `sys` the step publishes the import system the way CPython presents it
/// at startup: `zipimport` in `sys.modules`, `[zipimporter, FileFinder.path_hook]`
/// in `sys.path_hooks`, and any startup-probed default `FileFinder` / `None`
/// entries in `sys.path_importer_cache`.  Observing `path_importer_cache` alone
/// materializes those deferred cache entries without forcing `zipimport` to
/// load (issues #3293, #4013).
///
/// The marker is cleared before the full step runs: the step imports modules,
/// and a re-entrant observation must see the step as already taken rather than
/// recurse into it.
pub(crate) fn post_load_deferred(
    interpreter: &mut Interpreter,
    module: &Rc<std::cell::RefCell<crate::value::PyModule>>,
    observed: Option<&str>,
) -> crate::error::Result<()> {
    if !module.borrow().has_deferred_init() {
        return Ok(());
    }
    let is_sys = module.borrow().name == "sys";
    if !is_sys {
        return Ok(());
    }
    if observed == Some("path_importer_cache") {
        return interpreter.materialize_pending_default_finders();
    }
    // `sys.meta_path` alone only needs the meta-path finders, not `zipimport`.
    if observed == Some("meta_path") {
        return install_default_meta_path(interpreter, module);
    }
    if observed.is_some_and(|attribute| !matches!(attribute, "path_hooks" | "modules" | "__dict__"))
    {
        return Ok(());
    }
    module.borrow().set_deferred_init(false);
    interpreter.materialize_pending_default_finders()?;
    install_default_meta_path(interpreter, module)?;
    install_startup_path_hooks(interpreter, module)
}

/// Put CPython 3.12's startup meta-path finders,
/// `[BuiltinImporter, FrozenImporter, PathFinder]`, at the front of
/// `sys.meta_path` the first time it can be observed (issue #4048).
///
/// Runs at most once per interpreter.  The finders are recorded in the `sys`
/// runtime state so the import statement keeps resolving built-in and
/// path-based modules natively where they stand in `sys.meta_path`, while a
/// user finder placed before them (`insert(0, ...)`) is consulted first and
/// one placed after them (`append(...)`) only when they find nothing.
fn install_default_meta_path(
    interpreter: &mut Interpreter,
    sys_module: &Rc<std::cell::RefCell<crate::value::PyModule>>,
) -> crate::error::Result<()> {
    let already = interpreter
        .features()
        .sys_with(|state| state.default_meta_path_requested);
    if already {
        return Ok(());
    }
    interpreter.features().sys_mut().default_meta_path_requested = true;
    let bootstrap = interpreter.load_module("_frozen_importlib")?;
    let external = interpreter.load_module("_frozen_importlib_external")?;
    let finders = vec![
        interpreter.get_attr(&bootstrap, "BuiltinImporter")?,
        interpreter.get_attr(&bootstrap, "FrozenImporter")?,
        interpreter.get_attr(&external, "PathFinder")?,
    ];
    let meta_path = sys_module.borrow().get_attr_value("meta_path");
    if let Some(meta_path) = meta_path
        && matches!(meta_path.kind(), ValueKind::List(_))
    {
        for (index, finder) in finders.iter().enumerate() {
            meta_path.list_insert(index, finder.clone())?;
        }
    }
    interpreter.features().sys_mut().default_meta_path = finders;
    Ok(())
}

/// Import `zipimport`, `_frozen_importlib`, and `_frozen_importlib_external`,
/// and register `[zipimport.zipimporter, FileFinder.path_hook(...)]` on
/// `sys.path_hooks`, matching CPython 3.12's import-system bootstrap.
fn install_startup_path_hooks(
    interpreter: &mut Interpreter,
    sys_module: &Rc<std::cell::RefCell<crate::value::PyModule>>,
) -> crate::error::Result<()> {
    let _ = interpreter.load_module("_frozen_importlib")?;
    let _ = interpreter.load_module("_frozen_importlib_external")?;
    let zipimport_module = interpreter.load_module("zipimport")?;
    let file_finder_hook = importlib_machinery::default_file_finder_path_hook(interpreter)?;
    if let Ok(zipimporter_class) = interpreter.get_attr(&zipimport_module, "zipimporter")
        && let Some(path_hooks) = sys_module.borrow().get_attr_value("path_hooks")
        && matches!(path_hooks.kind(), ValueKind::List(_))
    {
        path_hooks.list_insert(0, zipimporter_class)?;
        path_hooks.list_insert(1, file_finder_hook)?;
    }
    Ok(())
}

fn prepare_sys_module(interpreter: &Interpreter, module: &Value) {
    let ValueKind::PyModule(sys_mod) = module.kind() else {
        return;
    };
    let cfg = &interpreter.cold.runtime_config;
    let mut sys_borrowed = sys_mod.borrow_mut();
    // `sys.flags` reflects this interpreter's configuration but is only built
    // when a script reads it (issue #3293).
    sys_borrowed.set_deferred_attr("flags", sys::deferred_flags(cfg));
    if let Some(base_prefix) = cfg
        .prefix_override
        .as_deref()
        .or(cfg.venv_base_prefix.as_deref())
    {
        sys_borrowed.insert_attr(
            "_stdlib_dir".to_string(),
            sys::stdlib_dir_for_prefix(base_prefix)
                .map(Value::string)
                .unwrap_or_else(Value::none),
        );
    }
}

fn prepare_collections_module(module: &Value) {
    let ValueKind::PyModule(module) = module.kind() else {
        return;
    };
    // CPython publishes the forward deque iterator class under its private
    // implementation name.  The reverse iterator class remains discoverable
    // only through `type(reversed(deque()))` and is not a module attribute.
    module.borrow_mut().insert_attr(
        "_deque_iterator".to_string(),
        Value::py_class(NativeIteratorClass::Deque.singleton()),
    );
    let Some(dictionary_class) = crate::interpreter::primitive_class_by_name("dict") else {
        return;
    };
    for class_name in ["Counter", "defaultdict", "OrderedDict"] {
        let class = module.borrow().attrs.get(class_name).cloned();
        let Some(ValueKind::PyClass(class)) = class.as_ref().map(Value::kind) else {
            continue;
        };
        if class.borrow().base.is_none() {
            class.borrow_mut().base = Some(Rc::clone(&dictionary_class));
            dictionary_class
                .borrow()
                .subclasses
                .borrow_mut()
                .push(Rc::downgrade(class));
        }
    }
}

fn prepare_functools_module(module: &Value) {
    functools::prepare_module_classes(module);
}

fn prepare_itertools_module(module: &Value) {
    itertools::prepare_module_classes(module);
    let ValueKind::PyModule(module) = module.kind() else {
        return;
    };
    let Some(chain) = module.borrow().attrs.get("chain").cloned() else {
        return;
    };
    let ValueKind::PyClass(chain_class) = chain.kind() else {
        return;
    };

    // Each import creates a fresh chain class. Publish that generation for
    // internal factories, then install the C-style classmethod descriptor so
    // `from_iterable` receives the exact owner (including old generations and
    // subclasses) instead of consulting a process-global display name.
    crate::interpreter::set_itertools_chain_class(Rc::clone(chain_class));
    let from_iterable = chain_class.borrow().attrs.get("from_iterable").cloned();
    if let Some(from_iterable) = from_iterable {
        let descriptor = pyrust_builtins::classmethod::native_class_method_descriptor(
            from_iterable,
            chain_class,
            "from_iterable",
        );
        chain_class
            .borrow_mut()
            .attrs
            .insert("from_iterable".to_string(), descriptor);
    }
}

fn prepare_warnings_module(interpreter: &Interpreter, module: &Value) {
    warnings::prepare_module(interpreter, module);
}
