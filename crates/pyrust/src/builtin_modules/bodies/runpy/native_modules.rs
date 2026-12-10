//! Native Rust execution of PyRust's built-in stdlib modules for `runpy`
//! (issue #3888).
//!
//! CPython's pure-Python stdlib modules (`json.tool`, `calendar`, `zipfile`,
//! `unittest`, `venv`, `ensurepip`, `base64`, `gzip`, etc.) live in `.py` files
//! so `runpy._get_module_details` can load a `types.CodeType` from them and
//! execute them via `exec(code, run_globals)`.  In PyRust those stdlib modules
//! are 100% native Rust with no `.py` files on disk, so this module bridges
//! `runpy` to them directly in Rust:
//!
//! - [`make_native_module_code`] constructs a real `types.CodeType` carrying
//!   a [`NativeModuleCode`] marker in `CodeState.exec_meta`.
//! - When `exec()` runs such a code object, [`exec_native_module_code`] loads
//!   the native module without polluting `sys.modules`, populates `run_globals`
//!   with its attributes, and — when `__name__ == "__main__"` (or for
//!   unconditional package `__main__` modules like `unittest.__main__` and
//!   `venv.__main__`) — dispatches directly to the module's native Rust CLI
//!   entrypoint.

use std::rc::Rc;

use pyrust_builtins::code::CodeBuild;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{PyKey, Value, ValueKind};

use super::support::{
    attr, call_kw, delitem, getitem, method, s, setitem, str_of, truthy, try_catch,
};

/// Opaque marker stored in `CodeState.exec_meta` for a code object that
/// executes a native stdlib module under `runpy`.
pub(crate) struct NativeModuleCode {
    pub(crate) module_name: String,
}

/// Package `__main__` submodules whose `-m` entrypoints are backed natively
/// in Rust even when not registered as standalone entries in
/// `pyrust_builtin_modules!`.
pub(crate) fn is_native_package_main_submodule(name: &str) -> bool {
    matches!(
        name,
        "zipfile.__main__"
            | "unittest.__main__"
            | "venv.__main__"
            | "ensurepip.__main__"
            | "sqlite3.__main__"
            | "asyncio.__main__"
    )
}

/// True for C built-in and C-extension modules that have no Python source or
/// code object in CPython 3.12 (`runpy.run_module("sys")` ->
/// `ImportError: No code object available for sys`).
pub(crate) fn is_c_builtin_without_code(interp: &mut Interpreter, name: &str) -> Result<bool> {
    if name == "ensurepip._uninstall" {
        return Ok(false);
    }
    if name.starts_with('_') {
        return Ok(true);
    }
    let sys = interp.load_module("sys")?;
    let builtin_names = attr(interp, &sys, "builtin_module_names")?;
    let in_builtins = interp.eval_in(builtin_names, s(name))?;
    if truthy(interp, &in_builtins)? {
        return Ok(true);
    }
    Ok(matches!(
        name,
        "array"
            | "atexit"
            | "binascii"
            | "cmath"
            | "fcntl"
            | "grp"
            | "itertools"
            | "math"
            | "mmap"
            | "msvcrt"
            | "nis"
            | "nt"
            | "ossaudiodev"
            | "posix"
            | "pwd"
            | "resource"
            | "select"
            | "spwd"
            | "syslog"
            | "termios"
            | "unicodedata"
            | "winreg"
            | "zlib"
    ))
}

/// The canonical source filename (`spec.origin` / `co_filename`) for a native
/// stdlib module when executed by `runpy`, matching CPython 3.12's basename so
/// `argparse`'s default `prog` (`os.path.basename(sys.argv[0])`) matches
/// CPython under `alter_sys=True` and `_run_module_as_main`.
pub(crate) fn native_module_origin(name: &str) -> String {
    match name {
        "zipfile.__main__" | "unittest.__main__" | "venv.__main__" | "ensurepip.__main__"
        | "sqlite3.__main__" | "asyncio.__main__" => "__main__.py".to_string(),
        "json.tool" => "tool.py".to_string(),
        "http.server" => "server.py".to_string(),
        "ensurepip._uninstall" => "_uninstall.py".to_string(),
        other => {
            let leaf = other.rsplit('.').next().unwrap_or(other);
            format!("{leaf}.py")
        }
    }
}

/// Construct a `types.CodeType` object backed by [`NativeModuleCode`].
pub(crate) fn make_native_module_code(module_name: &str, filename: &str) -> Value {
    CodeBuild {
        name: "<module>".to_string(),
        qualname: "<module>".to_string(),
        argcount: 0,
        posonlyargcount: 0,
        kwonlyargcount: 0,
        nlocals: 0,
        stacksize: 0,
        varnames: Vec::new(),
        flags: 0,
        filename: filename.to_string(),
        firstlineno: 1,
        consts: vec![Value::none()],
        names: Vec::new(),
        freevars: Vec::new(),
        cellvars: Vec::new(),
        code_bytes: Vec::new(),
        linetable: Vec::new(),
        exceptiontable: Vec::new(),
        lines: vec![(0, 2, Some(1))],
        positions: vec![(Some(1), Some(1), None, None)],
        raw_code: None,
        exec_meta: Some(Rc::new(NativeModuleCode {
            module_name: module_name.to_string(),
        })),
    }
    .build()
}

/// Backing native module to load for `module_name`.
fn backing_module_name(module_name: &str) -> &str {
    match module_name {
        "zipfile.__main__" => "zipfile",
        "unittest.__main__" => "unittest",
        "venv.__main__" => "venv",
        "ensurepip.__main__" => "ensurepip",
        other => other,
    }
}

/// Saved `sys.modules` / `module_cache` / parent-attribute state for a native
/// module temporarily loaded during `exec_native_module_code`.
struct ModuleStateGuard {
    name: String,
    should_restore: bool,
    prev_sys_mod: Option<Value>,
    prev_cache_mod: Option<Value>,
    parent_attr: Option<(Value, String, Option<Value>)>,
}

impl ModuleStateGuard {
    fn prepare(interp: &mut Interpreter, name: &str, target_ns: Option<&Value>) -> Result<Self> {
        let sys = interp.load_module("sys")?;
        let modules = attr(interp, &sys, "modules")?;
        let prev_sys_mod = modules
            .dict_with(|d| d.get(&PyKey::str_from(name)).cloned())
            .flatten();
        let prev_cache_mod = interp.cold.module_cache.borrow().get(name).cloned();

        // Check whether `sys.modules[name]` is a temporary module placed there
        // by `runpy._TempModule` (its `__dict__` is `target_ns`), or absent.
        let is_temp_shadow = match (&prev_sys_mod, target_ns) {
            (Some(mod_val), Some(ns)) => attr(interp, mod_val, "__dict__")
                .ok()
                .is_some_and(|d| d.is_identical_to(ns)),
            _ => false,
        };
        let should_restore = prev_sys_mod.is_none() || is_temp_shadow;
        if !should_restore {
            return Ok(Self {
                name: name.to_string(),
                should_restore: false,
                prev_sys_mod: None,
                prev_cache_mod: None,
                parent_attr: None,
            });
        }

        // Record any existing attribute on the parent package (e.g. `json.tool`)
        // so removing a transiently loaded submodule leaves the parent clean.
        let parent_attr = if let Some((parent_name, leaf)) = name.rsplit_once('.') {
            let parent_mod = modules
                .dict_with(|d| d.get(&PyKey::str_from(parent_name)).cloned())
                .flatten();
            parent_mod.map(|pm| {
                let prev = match pm.kind() {
                    ValueKind::PyModule(m) => m.borrow().get_attr_value(leaf),
                    _ => None,
                };
                (pm, leaf.to_string(), prev)
            })
        } else {
            None
        };

        // Temporarily clear any `_TempModule` shadow so `interp.load_module`
        // constructs and initializes the real native module.
        if is_temp_shadow {
            let _ = delitem(interp, &modules, &s(name));
            interp.cold.module_cache.borrow_mut().remove(name);
        }

        Ok(Self {
            name: name.to_string(),
            should_restore: true,
            prev_sys_mod,
            prev_cache_mod,
            parent_attr,
        })
    }

    fn restore(self, interp: &mut Interpreter) {
        if !self.should_restore {
            return;
        }
        if let Ok(sys) = interp.load_module("sys")
            && let Ok(modules) = attr(interp, &sys, "modules")
        {
            match self.prev_sys_mod {
                Some(prev) => {
                    let _ = setitem(interp, &modules, &s(&self.name), prev);
                }
                None => {
                    let _ = delitem(interp, &modules, &s(&self.name));
                }
            }
        }
        match self.prev_cache_mod {
            Some(prev) => {
                interp
                    .cold
                    .module_cache
                    .borrow_mut()
                    .insert(self.name, prev);
            }
            None => {
                interp.cold.module_cache.borrow_mut().remove(&self.name);
            }
        }
        if let Some((parent_mod, leaf, prev_attr)) = self.parent_attr
            && let ValueKind::PyModule(m) = parent_mod.kind()
        {
            match prev_attr {
                Some(val) => {
                    m.borrow_mut().insert_attr(leaf, val);
                }
                None => {
                    m.borrow_mut().remove_attr(&leaf);
                }
            }
        }
    }
}

/// Populate `target_ns` with the module's attributes, preserving runpy's own
/// execution dunders (`__name__`, `__file__`, `__cached__`, `__loader__`,
/// `__package__`, `__spec__`, `__builtins__`).
fn populate_namespace(
    interp: &mut Interpreter,
    module_name: &str,
    native_mod: &Value,
    target_ns: &Value,
) -> Result<()> {
    match module_name {
        "zipfile.__main__" => {
            let main_fn = attr(interp, native_mod, "main")?;
            setitem(interp, target_ns, &s("main"), main_fn)?;
            return Ok(());
        }
        "unittest.__main__" => {
            let sys = interp.load_module("sys")?;
            let main_fn = attr(interp, native_mod, "main")?;
            setitem(interp, target_ns, &s("__doc__"), s("Main entry point"))?;
            setitem(interp, target_ns, &s("sys"), sys)?;
            setitem(interp, target_ns, &s("__unittest"), Value::bool_(true))?;
            setitem(interp, target_ns, &s("main"), main_fn)?;
            return Ok(());
        }
        "venv.__main__" => {
            let sys = interp.load_module("sys")?;
            let main_fn = attr(interp, native_mod, "main")?;
            setitem(interp, target_ns, &s("sys"), sys)?;
            setitem(interp, target_ns, &s("main"), main_fn)?;
            return Ok(());
        }
        "ensurepip.__main__" => {
            let sys = interp.load_module("sys")?;
            setitem(interp, target_ns, &s("ensurepip"), native_mod.clone())?;
            setitem(interp, target_ns, &s("sys"), sys)?;
            return Ok(());
        }
        _ => {}
    }

    let mod_dict = attr(interp, native_mod, "__dict__")?;
    let items: Vec<(Value, Value)> = mod_dict
        .dict_with(|d| {
            d.iter()
                .filter_map(|(k, v)| match k {
                    PyKey::Str(key_val) => Some((key_val.clone(), v.clone())),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    for (key, value) in items {
        if let Some(key_str) = key.as_str() {
            if matches!(
                key_str,
                "__name__"
                    | "__file__"
                    | "__cached__"
                    | "__loader__"
                    | "__package__"
                    | "__spec__"
                    | "__builtins__"
            ) {
                continue;
            }
            if key_str == "__doc__" && value.is_none() {
                continue;
            }
        }
        setitem(interp, target_ns, &key, value)?;
    }
    Ok(())
}

/// Call `sys.exit(code)` on the active `sys` module.
fn call_sys_exit(interp: &mut Interpreter, code: Value) -> Result<()> {
    let sys = interp.load_module("sys")?;
    method(interp, &sys, "exit", &[code])?;
    Ok(())
}

/// Execute the native CLI entrypoint for `module_name` when running as
/// `__main__` (or unconditionally for `unittest.__main__` / `venv.__main__`).
fn run_native_cli_entrypoint(
    interp: &mut Interpreter,
    module_name: &str,
    native_mod: &Value,
    target_ns: Option<&Value>,
    is_main: bool,
) -> Result<()> {
    let unconditional = matches!(module_name, "unittest.__main__" | "venv.__main__");
    if !is_main && !unconditional {
        return Ok(());
    }

    match module_name {
        "timeit" => {
            let rc = method(interp, native_mod, "main", &[])?;
            call_sys_exit(interp, rc)
        }
        "dis" => {
            method(interp, native_mod, "main", &[])?;
            Ok(())
        }
        "site" => {
            method(interp, native_mod, "_script", &[])?;
            Ok(())
        }
        "pydoc" => {
            method(interp, native_mod, "cli", &[])?;
            Ok(())
        }
        "json.tool" => {
            let outcome = try_catch(interp, |interp| method(interp, native_mod, "main", &[]))?;
            match outcome {
                Ok(_) => Ok(()),
                Err(caught) => {
                    if caught.is("BrokenPipeError") {
                        return caught.handle(interp, |interp, exc| {
                            let errno =
                                attr(interp, exc, "errno").unwrap_or_else(|_| Value::int(1));
                            call_sys_exit(interp, errno)
                        });
                    }
                    Err(caught.reraise())
                }
            }
        }
        "venv.__main__" => {
            let outcome = try_catch(interp, |interp| method(interp, native_mod, "main", &[]))?;
            let rc = match outcome {
                Ok(_) => 0,
                Err(caught) => {
                    if caught.is("Exception") {
                        caught.handle(interp, |interp, exc| {
                            let msg = format!("Error: {}", str_of(interp, exc)?);
                            let sys = interp.load_module("sys")?;
                            let stderr = attr(interp, &sys, "stderr")?;
                            let print = Value::builtin_function("print");
                            call_kw(interp, print, &[Value::string(msg)], &[("file", stderr)])?;
                            Ok(1)
                        })?
                    } else {
                        return Err(caught.reraise());
                    }
                }
            };
            call_sys_exit(interp, Value::int(rc))
        }
        "ensurepip.__main__" | "ensurepip._uninstall" => {
            let rc = method(interp, native_mod, "_main", &[])?;
            call_sys_exit(interp, rc)
        }
        "calendar" => {
            let sys = interp.load_module("sys")?;
            let argv = attr(interp, &sys, "argv")?;
            method(interp, native_mod, "main", &[argv])?;
            Ok(())
        }
        "gzip" | "base64" | "zipfile.__main__" | "tarfile" | "ast" | "py_compile" | "quopri"
        | "tabnanny" | "zipapp" | "cProfile" | "profile" | "trace" | "pdb" | "uuid"
        | "tokenize" | "webbrowser" => {
            method(interp, native_mod, "main", &[])?;
            Ok(())
        }
        "inspect" | "sysconfig" | "mimetypes" | "pyclbr" => {
            method(interp, native_mod, "_main", &[])?;
            Ok(())
        }
        "platform" => {
            let cli = interp.load_module("_pyrust_cli")?;
            method(interp, &cli, "platform", &[])?;
            Ok(())
        }
        "symtable" => {
            let cli = interp.load_module("_pyrust_cli")?;
            method(interp, &cli, "symtable", &[])?;
            Ok(())
        }
        "modulefinder" => {
            let cli = interp.load_module("_pyrust_cli")?;
            method(interp, &cli, "modulefinder", &[])?;
            Ok(())
        }
        "pickletools" => {
            let cli = interp.load_module("_pyrust_cli")?;
            method(interp, &cli, "pickletools", &[])?;
            Ok(())
        }
        "encodings.rot_13" => {
            let sys = interp.load_module("sys")?;
            let stdin = attr(interp, &sys, "stdin")?;
            let stdout = attr(interp, &sys, "stdout")?;
            method(interp, native_mod, "rot13", &[stdin, stdout])?;
            Ok(())
        }
        "heapq" => {
            let cli = interp.load_module("_pyrust_cli")?;
            method(interp, &cli, "heapq", &[])?;
            Ok(())
        }
        "shlex" => {
            let cli = interp.load_module("_pyrust_cli")?;
            method(interp, &cli, "shlex", &[])?;
            Ok(())
        }
        "cgi" => {
            method(interp, native_mod, "test", &[])?;
            Ok(())
        }
        "wsgiref.simple_server" => {
            let cli = interp.load_module("_pyrust_cli")?;
            method(interp, &cli, "wsgiref_simple_server", &[])?;
            Ok(())
        }
        "compileall" => {
            let ok = method(interp, native_mod, "main", &[])?;
            let exit_code = if truthy(interp, &ok)? { 0 } else { 1 };
            call_sys_exit(interp, Value::int(exit_code))
        }
        "doctest" => {
            let rc = method(interp, native_mod, "_test", &[])?;
            call_sys_exit(interp, rc)
        }
        "http.server" => {
            let cli = interp.load_module("_pyrust_cli")?;
            method(interp, &cli, "http_server", &[])?;
            Ok(())
        }
        "code" => {
            let cli = interp.load_module("_pyrust_cli")?;
            method(interp, &cli, "code", &[])?;
            Ok(())
        }
        "filecmp" => {
            method(interp, native_mod, "demo", &[])?;
            Ok(())
        }
        "sqlite3.__main__" => {
            let sys = interp.load_module("sys")?;
            let argv = attr(interp, &sys, "argv")?;
            let rest = match argv.kind() {
                ValueKind::List(items) => Value::list(items.iter().skip(1).cloned().collect()),
                _ => Value::list(Vec::new()),
            };
            method(interp, native_mod, "main", &[rest])?;
            Ok(())
        }
        "asyncio.__main__" => {
            crate::builtin_modules::asyncio_main::run_main(interp, target_ns)?;
            Ok(())
        }
        "unittest.__main__" => {
            let sys = interp.load_module("sys")?;
            let argv = attr(interp, &sys, "argv")?;
            if let Ok(arg0) = getitem(interp, &argv, &Value::int(0))
                && arg0
                    .as_str()
                    .is_some_and(|text| text.ends_with("__main__.py"))
            {
                let exe = attr(interp, &sys, "executable")?;
                let os_path = interp.load_module("os.path")?;
                let basename = method(interp, &os_path, "basename", &[exe])?;
                let prog = format!("{} -m unittest", str_of(interp, &basename)?);
                setitem(interp, &argv, &Value::int(0), Value::string(prog))?;
            }
            let main_fn = attr(interp, native_mod, "main")?;
            call_kw(interp, main_fn, &[], &[("module", Value::none())])?;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Execute a [`NativeModuleCode`] object inside `exec(code, globals, locals)`.
pub(crate) fn exec_native_module_code(
    interp: &mut Interpreter,
    module_name: &str,
    globals: Option<&Value>,
    locals: Option<&Value>,
) -> Result<()> {
    let target_ns = locals.or(globals);
    let run_name = target_ns
        .and_then(|ns| getitem(interp, ns, &s("__name__")).ok())
        .or_else(|| globals.and_then(|g| getitem(interp, g, &s("__name__")).ok()));
    let is_main = run_name
        .as_ref()
        .and_then(Value::as_str)
        .is_some_and(|name| name == "__main__");

    let backing = backing_module_name(module_name);
    let guard = ModuleStateGuard::prepare(interp, backing, globals)?;
    let already_loaded = !guard.should_restore;
    let outcome = (|| -> Result<()> {
        let native_mod = if backing == "cgi" {
            crate::builtin_modules::cgi::load_for_runpy(interp)?
        } else {
            interp.load_module(backing)?
        };
        if module_name == "this" && already_loaded {
            crate::builtin_modules::this::prepare_module(interp);
        }
        if let Some(ns) = target_ns {
            populate_namespace(interp, module_name, &native_mod, ns)?;
        }
        run_native_cli_entrypoint(interp, module_name, &native_mod, target_ns, is_main)
    })();
    guard.restore(interp);
    outcome
}

/// Build a fresh `ModuleSpec(mod_name, loader, origin=origin, is_package=False)`
/// for a native stdlib module when `runpy` needs a filename-shaped `origin`
/// without mutating a cached module's `__spec__`.
pub(crate) fn build_native_run_spec(
    interp: &mut Interpreter,
    mod_name: &Value,
    loader: &Value,
    origin: &str,
) -> Result<Value> {
    let machinery = interp.load_module("importlib.machinery")?;
    let spec_cls = attr(interp, &machinery, "ModuleSpec")?;
    call_kw(
        interp,
        spec_cls,
        &[mod_name.clone(), loader.clone()],
        &[("origin", s(origin)), ("is_package", Value::bool_(false))],
    )
}

/// Return `true` when `loader` is `importlib.machinery.BuiltinImporter`.
pub(crate) fn is_builtin_importer(interp: &mut Interpreter, loader: &Value) -> Result<bool> {
    let machinery = interp.load_module("importlib.machinery")?;
    let builtin_importer = attr(interp, &machinery, "BuiltinImporter")?;
    Ok(loader.is_identical_to(&builtin_importer))
}
