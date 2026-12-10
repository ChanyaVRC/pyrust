//! The plain `def`s of `Lib/pkgutil.py`: `read_code`,
//! `iter_importer_modules`, `get_importer`, `get_loader`, `find_loader`,
//! `extend_path`, `get_data` and `resolve_name`.
//!
//! As in the source, the module globals (`sys`, `os`, `importlib`,
//! `warnings`, `ModuleType`, `get_importer`, `find_loader`, ...) are read at
//! call time and every operation goes through the Python protocols, so
//! patched globals, importers, loaders and `sys` attributes behave as in
//! CPython.

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    Sig, add, attr, attr_or_none, bind, call, call_global, contains, getattr_opt, getitem, global,
    hasattr, is_bytes_like, is_list, is_str, isinstance, method, new_exception, raise_from,
    relative_name_error, repr_of, s, set_attr, sig, starts_with_dot, str_of, str_text, truthy,
    try_catch, try_except, type_error, type_name, type_of, unpack, value_error, warn_deprecated,
    warn_deprecated_in_module,
};

const READ_CODE: Sig = sig("read_code", &["stream"], 0);
const ITER_IMPORTER_MODULES: Sig = sig("iter_importer_modules", &["importer", "prefix"], 1);
const GET_IMPORTER: Sig = sig("get_importer", &["path_item"], 0);
const GET_LOADER: Sig = sig("get_loader", &["module_or_name"], 0);
const FIND_LOADER: Sig = sig("find_loader", &["fullname"], 0);
const EXTEND_PATH: Sig = sig("extend_path", &["path", "name"], 0);
const GET_DATA: Sig = sig("get_data", &["package", "resource"], 0);
const RESOLVE_NAME: Sig = sig("resolve_name", &["name"], 0);

/// The line of `Lib/pkgutil.py` 3.12.3 where `get_loader` calls
/// `find_loader`, which the second deprecation warning points at.
const GET_LOADER_FIND_LOADER_LINE: i64 = 291;

/// `importlib.util`.
fn importlib_util(interp: &mut Interpreter) -> Result<Value> {
    let importlib = global("importlib")?;
    attr(interp, &importlib, "util")
}

/// `importlib.import_module(name)`.
fn import_module(interp: &mut Interpreter, name: &Value) -> Result<Value> {
    let importlib = global("importlib")?;
    method(
        interp,
        &importlib,
        "import_module",
        std::slice::from_ref(name),
    )
}

/// `sys.<name>`.
fn sys_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let sys = global("sys")?;
    attr(interp, &sys, name)
}

/// `os.path.<name>(*args)`.
fn os_path(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let os = global("os")?;
    let path = attr(interp, &os, "path")?;
    method(interp, &path, name, args)
}

// ---------------------------------------------------------------------------
// read_code
// ---------------------------------------------------------------------------

/// `read_code(stream)`: the code object of a `.pyc` stream, `None` when the
/// magic number does not match.
pub(super) fn read_code(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&READ_CODE, args)?;
    let stream = b.req(0);
    // import marshal
    let marshal = interp.load_module("marshal")?;
    let magic = method(interp, &stream, "read", &[Value::int(4)])?;
    let magic_number = {
        let util = importlib_util(interp)?;
        attr(interp, &util, "MAGIC_NUMBER")?
    };
    let differs = interp.eval_binary(magic, crate::ast::BinaryOp::Ne, magic_number)?;
    if truthy(interp, &differs)? {
        return Ok(Value::none());
    }
    method(interp, &stream, "read", &[Value::int(12)])?; // Skip rest of the header
    method(interp, &marshal, "load", &[stream])
}

// ---------------------------------------------------------------------------
// iter_importer_modules
// ---------------------------------------------------------------------------

/// The default implementation of the `simplegeneric` `iter_importer_modules`:
/// `importer.iter_modules(prefix)`, or `[]` without such a method.
pub(super) fn iter_importer_modules(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&ITER_IMPORTER_MODULES, args)?;
    let importer = b.req(0);
    let prefix = b.or(1, || s(""));
    if !hasattr(interp, &importer, "iter_modules")? {
        return Ok(Value::list(Vec::new()));
    }
    method(interp, &importer, "iter_modules", &[prefix])
}

// ---------------------------------------------------------------------------
// get_importer / get_loader / find_loader
// ---------------------------------------------------------------------------

pub(super) fn get_importer(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_IMPORTER, args)?;
    get_importer_impl(interp, b.req(0))
}

/// `get_importer(path_item)`.
pub(super) fn get_importer_impl(interp: &mut Interpreter, path_item: Value) -> Result<Value> {
    let os = global("os")?;
    let path_item = method(interp, &os, "fsdecode", &[path_item])?;
    let cache = sys_attr(interp, "path_importer_cache")?;
    // A native stdlib package's `__path__` entry names its CPython directory,
    // which need not exist, so `FileFinder`'s hook rejects it (and an import
    // probe may have cached `None` for it).  It gets the `FileFinder` CPython
    // has there, whose `_iter_file_finder_modules` lists the package's native
    // submodules (issue #4045).
    let native_dir = str_text(&path_item).is_some_and(|text| {
        crate::builtin_modules::native_packages::package_for_dir(interp, &text).is_some()
    });
    if let Ok(importer) = try_except(interp, "KeyError", |interp| {
        getitem(interp, &cache, &path_item)
    })? && !(native_dir && importer.is_none())
    {
        return Ok(importer);
    }
    let path_hooks = sys_attr(interp, "path_hooks")?;
    let hooks = super::support::PyIter::new(interp, &path_hooks)?;
    while let Some(path_hook) = hooks.next(interp)? {
        let found = try_except(interp, "ImportError", |interp| {
            let importer = call(interp, path_hook, std::slice::from_ref(&path_item))?;
            cache_importer(interp, &path_item, &importer)?;
            Ok(importer)
        })?;
        if let Ok(importer) = found {
            return Ok(importer);
        }
    }
    if native_dir {
        let importlib = global("importlib")?;
        let machinery = attr(interp, &importlib, "machinery")?;
        let file_finder = attr(interp, &machinery, "FileFinder")?;
        let importer = call(interp, file_finder, std::slice::from_ref(&path_item))?;
        method(
            interp,
            &cache,
            "__setitem__",
            &[path_item.clone(), importer.clone()],
        )?;
        return Ok(importer);
    }
    Ok(Value::none())
}

/// `sys.path_importer_cache.setdefault(path_item, importer)`.
fn cache_importer(interp: &mut Interpreter, path_item: &Value, importer: &Value) -> Result<()> {
    let cache = sys_attr(interp, "path_importer_cache")?;
    method(
        interp,
        &cache,
        "setdefault",
        &[path_item.clone(), importer.clone()],
    )?;
    Ok(())
}

pub(super) fn get_loader(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_LOADER, args)?;
    let mut module_or_name = b.req(0);
    warn_deprecated(interp, "pkgutil.get_loader")?;
    let modules = sys_attr(interp, "modules")?;
    if contains(interp, &modules, &module_or_name)? {
        let modules = sys_attr(interp, "modules")?;
        module_or_name = getitem(interp, &modules, &module_or_name)?;
        if module_or_name.is_none() {
            return Ok(Value::none());
        }
    }
    let module_type = global("ModuleType")?;
    let fullname = if isinstance(interp, &module_or_name, &module_type)? {
        let module = module_or_name;
        let loader = attr_or_none(interp, &module, "__loader__")?;
        if !loader.is_none() {
            return Ok(loader);
        }
        if attr_or_none(interp, &module, "__spec__")?.is_none() {
            return Ok(Value::none());
        }
        attr(interp, &module, "__name__")?
    } else {
        module_or_name
    };
    let args = [fullname.clone()];
    call_global(interp, "find_loader", &args, |interp| {
        find_loader_impl(interp, fullname, Caller::Module)
    })
}

/// Who called `find_loader`, which decides where its deprecation warning
/// points.
enum Caller {
    /// Python code: the calling line.
    User,
    /// `get_loader`, i.e. `pkgutil` itself.
    Module,
}

pub(super) fn find_loader(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&FIND_LOADER, args)?;
    find_loader_impl(interp, b.req(0), Caller::User)
}

/// `find_loader(fullname)`.
fn find_loader_impl(interp: &mut Interpreter, fullname: Value, caller: Caller) -> Result<Value> {
    match caller {
        Caller::User => warn_deprecated(interp, "pkgutil.find_loader")?,
        Caller::Module => {
            warn_deprecated_in_module(interp, "pkgutil.find_loader", GET_LOADER_FIND_LOADER_LINE)?
        }
    }
    if starts_with_dot(interp, &fullname)? {
        return Err(relative_name_error(interp, &fullname));
    }
    let found = try_catch(interp, |interp| {
        let util = importlib_util(interp)?;
        method(interp, &util, "find_spec", std::slice::from_ref(&fullname))
    })?;
    let spec = match found {
        Ok(spec) => spec,
        Err(caught) => {
            if !["ImportError", "AttributeError", "TypeError", "ValueError"]
                .iter()
                .any(|name| caught.is(name))
            {
                return Err(caught.reraise());
            }
            // This hack fixes an impedance mismatch between pkgutil and
            // importlib, where the latter raises other errors for cases where
            // pkgutil previously raised ImportError
            return caught.handle(interp, |interp, exc| {
                let fullname_repr = repr_of(interp, &fullname)?;
                let exc_type = str_of(interp, &type_of(exc))?;
                let exc_text = str_of(interp, exc)?;
                let msg = format!(
                    "Error while finding loader for {fullname_repr} ({exc_type}: {exc_text})"
                );
                let error = new_exception(interp, "ImportError", &[Value::string(msg)]);
                Err(raise_from(interp, error, exc))
            });
        }
    };
    if spec.is_none() {
        return Ok(Value::none());
    }
    attr(interp, &spec, "loader")
}

// ---------------------------------------------------------------------------
// extend_path
// ---------------------------------------------------------------------------

/// `extend_path(path, name)`.
pub(super) fn extend_path(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&EXTEND_PATH, args)?;
    let path = b.req(0);
    let name = b.req(1);
    if !is_list(&path) {
        // This could happen e.g. when this is called from inside a
        // frozen package.  Return the path unchanged in that case.
        return Ok(path);
    }
    let sname_pkg = add(interp, &name, &s(".pkg"))?;
    // Start with a copy of the existing path
    let slice = crate::interpreter::make_slice_value(None, None, None);
    let path = getitem(interp, &path, &slice)?;

    let parts = method(interp, &name, "rpartition", &[s(".")])?;
    let parts = unpack(interp, &parts, 3)?;
    let (parent_package, final_name) = (&parts[0], &parts[2]);
    let search_path = if truthy(interp, parent_package)? {
        let found = try_catch(interp, |interp| {
            let modules = sys_attr(interp, "modules")?;
            let parent = getitem(interp, &modules, parent_package)?;
            attr(interp, &parent, "__path__")
        })?;
        match found {
            Ok(search_path) => search_path,
            Err(caught) if caught.is("KeyError") || caught.is("AttributeError") => {
                // We can't do anything: find_loader() returns None when
                // passed a dotted name.
                caught.leave();
                return Ok(path);
            }
            Err(caught) => return Err(caught.reraise()),
        }
    } else {
        sys_attr(interp, "path")?
    };

    let dirs = super::support::PyIter::new(interp, &search_path)?;
    while let Some(dir) = dirs.next(interp)? {
        if !is_str(&dir) {
            continue;
        }
        let finder = call_global(
            interp,
            "get_importer",
            std::slice::from_ref(&dir),
            |interp| get_importer_impl(interp, dir.clone()),
        )?;
        if !finder.is_none() {
            let mut portions = Value::list(Vec::new());
            if hasattr(interp, &finder, "find_spec")? {
                let spec = method(
                    interp,
                    &finder,
                    "find_spec",
                    std::slice::from_ref(final_name),
                )?;
                if !spec.is_none() {
                    let locations = attr(interp, &spec, "submodule_search_locations")?;
                    if truthy(interp, &locations)? {
                        portions = locations;
                    }
                }
            // Is this finder PEP 420 compliant?
            } else if hasattr(interp, &finder, "find_loader")? {
                let found = method(
                    interp,
                    &finder,
                    "find_loader",
                    std::slice::from_ref(final_name),
                )?;
                let found = unpack(interp, &found, 2)?;
                portions = found[1].clone();
            }
            let portions = super::support::PyIter::new(interp, &portions)?;
            while let Some(portion) = portions.next(interp)? {
                // XXX This may still add duplicate entries to path on
                // case-insensitive filesystems
                if !contains(interp, &path, &portion)? {
                    method(interp, &path, "append", &[portion])?;
                }
            }
        }

        // XXX Is this the right thing for subpackages like zope.app?
        // It looks for a file named "zope.app.pkg"
        let pkgfile = os_path(interp, "join", &[dir.clone(), sname_pkg.clone()])?;
        let is_file = os_path(interp, "isfile", std::slice::from_ref(&pkgfile))?;
        if truthy(interp, &is_file)? {
            read_pkg_file(interp, &pkgfile, &path)?;
        }
    }
    Ok(path)
}

/// The `*.pkg` file part of `extend_path`: append every line of `pkgfile`
/// that is neither blank nor a comment to `path`.
fn read_pkg_file(interp: &mut Interpreter, pkgfile: &Value, path: &Value) -> Result<()> {
    let opened = try_catch(interp, |interp| {
        let open = super::support::builtin(interp, "open")?;
        call(interp, open, std::slice::from_ref(pkgfile))
    })?;
    let file = match opened {
        Ok(file) => file,
        Err(caught) if caught.is("OSError") => {
            return caught.handle(interp, |interp, msg| {
                let text = format!(
                    "Can't open {}: {}\n",
                    str_of(interp, pkgfile)?,
                    str_of(interp, msg)?
                );
                let stderr = sys_attr(interp, "stderr")?;
                method(interp, &stderr, "write", &[Value::string(text)])?;
                Ok(())
            });
        }
        Err(caught) => return Err(caught.reraise()),
    };
    crate::builtin_modules::threading::support::with_cm(interp, &file, |interp| {
        let lines = super::support::PyIter::new(interp, &file)?;
        while let Some(line) = lines.next(interp)? {
            let line = method(interp, &line, "rstrip", &[s("\n")])?;
            if !truthy(interp, &line)? || starts_with(interp, &line, "#")? {
                continue;
            }
            method(interp, path, "append", &[line])?; // Don't check for existence!
        }
        Ok(())
    })?;
    Ok(())
}

/// `text.startswith(prefix)`.
fn starts_with(interp: &mut Interpreter, text: &Value, prefix: &str) -> Result<bool> {
    if let Some(text) = text.as_str() {
        return Ok(text.starts_with(prefix));
    }
    let result = method(interp, text, "startswith", &[s(prefix)])?;
    truthy(interp, &result)
}

// ---------------------------------------------------------------------------
// get_data
// ---------------------------------------------------------------------------

/// `get_data(package, resource)`.
pub(super) fn get_data(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_DATA, args)?;
    let package = b.req(0);
    let resource = b.req(1);
    let spec = {
        let util = importlib_util(interp)?;
        method(interp, &util, "find_spec", std::slice::from_ref(&package))?
    };
    if spec.is_none() {
        return Ok(Value::none());
    }
    let loader = attr(interp, &spec, "loader")?;
    if loader.is_none() || !hasattr(interp, &loader, "get_data")? {
        return Ok(Value::none());
    }
    // XXX needs test
    let modules = sys_attr(interp, "modules")?;
    let mut module = method(interp, &modules, "get", std::slice::from_ref(&package))?;
    if !truthy(interp, &module)? {
        module = load_spec(interp, &spec)?;
    }
    if module.is_none() || !hasattr(interp, &module, "__file__")? {
        return Ok(Value::none());
    }

    // Modify the resource name to be compatible with the loader.get_data
    // signature - an os.path format "filename" starting with the dirname of
    // the package's __file__
    let parts = method(interp, &resource, "split", &[s("/")])?;
    let file = attr(interp, &module, "__file__")?;
    let dirname = os_path(interp, "dirname", &[file])?;
    method(interp, &parts, "insert", &[Value::int(0), dirname])?;
    let parts = interp.collect_iterable(&parts)?;
    let resource_name = os_path(interp, "join", &parts)?;
    method(interp, &loader, "get_data", &[resource_name])
}

/// `importlib._bootstrap._load(spec)`: a new module object, loaded by the
/// spec's loader and registered in `sys.modules` (`_load_unlocked`).
fn load_spec(interp: &mut Interpreter, spec: &Value) -> Result<Value> {
    let name = attr(interp, spec, "name")?;
    let loader = attr(interp, spec, "loader")?;
    if !loader.is_none() && !hasattr(interp, &loader, "exec_module")? {
        return load_backward_compatible(interp, spec, &name, &loader);
    }
    let module = {
        let util = importlib_util(interp)?;
        method(
            interp,
            &util,
            "module_from_spec",
            std::slice::from_ref(spec),
        )?
    };
    // This must be done before putting the module in sys.modules
    // (otherwise an optimization shortcut in import.c becomes
    // wrong).
    set_attr(interp, spec, "_initializing", Value::bool_(true))?;
    let loaded = load_into_sys_modules(interp, spec, &name, &loader, &module);
    let reset = set_attr(interp, spec, "_initializing", Value::bool_(false));
    let module = loaded?;
    reset?;
    Ok(module)
}

/// The `try` body of `_load_unlocked` once `spec._initializing` is set.
fn load_into_sys_modules(
    interp: &mut Interpreter,
    spec: &Value,
    name: &Value,
    loader: &Value,
    module: &Value,
) -> Result<Value> {
    let modules = sys_attr(interp, "modules")?;
    method(
        interp,
        &modules,
        "__setitem__",
        &[name.clone(), module.clone()],
    )?;
    let executed = try_catch(interp, |interp| {
        if loader.is_none() {
            if attr(interp, spec, "submodule_search_locations")?.is_none() {
                return Err(new_exception(interp, "ImportError", &[s("missing loader")]));
            }
            // A namespace package so do nothing.
            Ok(())
        } else {
            method(interp, loader, "exec_module", std::slice::from_ref(module))?;
            Ok(())
        }
    })?;
    if let Err(caught) = executed {
        let modules = sys_attr(interp, "modules")?;
        let _ = try_except(interp, "KeyError", |interp| {
            method(interp, &modules, "__delitem__", std::slice::from_ref(name))
        })?;
        return Err(caught.reraise());
    }
    // Move the module to the end of sys.modules.
    move_to_end(interp, name)
}

/// `module = sys.modules.pop(name); sys.modules[name] = module`.
fn move_to_end(interp: &mut Interpreter, name: &Value) -> Result<Value> {
    let modules = sys_attr(interp, "modules")?;
    let module = method(interp, &modules, "pop", std::slice::from_ref(name))?;
    let modules = sys_attr(interp, "modules")?;
    method(
        interp,
        &modules,
        "__setitem__",
        &[name.clone(), module.clone()],
    )?;
    Ok(module)
}

/// `_load_backward_compatible(spec)` for a loader without `exec_module`.
fn load_backward_compatible(
    interp: &mut Interpreter,
    spec: &Value,
    name: &Value,
    loader: &Value,
) -> Result<Value> {
    // _object_name(spec.loader)
    let qualname = match getattr_opt(interp, loader, "__qualname__")? {
        Some(qualname) => qualname,
        None => attr(interp, &type_of(loader), "__qualname__")?,
    };
    let loader_name = str_of(interp, &qualname)?;
    let warnings = global("warnings")?;
    let category = crate::interpreter::lookup_exc_class("ImportWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    method(
        interp,
        &warnings,
        "warn",
        &[
            Value::string(format!(
                "{loader_name}.exec_module() not found; falling back to load_module()"
            )),
            category,
        ],
    )?;
    let loaded = try_catch(interp, |interp| {
        method(interp, loader, "load_module", std::slice::from_ref(name))
    })?;
    if let Err(caught) = loaded {
        let modules = sys_attr(interp, "modules")?;
        if contains(interp, &modules, name)? {
            move_to_end(interp, name)?;
        }
        return Err(caught.reraise());
    }
    let module = move_to_end(interp, name)?;
    if attr_or_none(interp, &module, "__loader__")?.is_none() {
        let _ = try_except(interp, "AttributeError", |interp| {
            set_attr(interp, &module, "__loader__", loader.clone())
        })?;
    }
    if attr_or_none(interp, &module, "__package__")?.is_none() {
        let _ = try_except(interp, "AttributeError", |interp| {
            // Since module.__path__ may not line up with
            // spec.submodule_search_paths, we can't necessarily rely
            // on spec.parent here.
            let module_name = attr(interp, &module, "__name__")?;
            set_attr(interp, &module, "__package__", module_name)?;
            if !hasattr(interp, &module, "__path__")? {
                let spec_name = attr(interp, spec, "name")?;
                let parts = method(interp, &spec_name, "rpartition", &[s(".")])?;
                let parent = getitem(interp, &parts, &Value::int(0))?;
                set_attr(interp, &module, "__package__", parent)?;
            }
            Ok(())
        })?;
    }
    if attr_or_none(interp, &module, "__spec__")?.is_none() {
        let _ = try_except(interp, "AttributeError", |interp| {
            set_attr(interp, &module, "__spec__", spec.clone())
        })?;
    }
    Ok(module)
}

// ---------------------------------------------------------------------------
// resolve_name
// ---------------------------------------------------------------------------

/// The code point that starts at byte `i` of `text` and its byte length, or
/// `None` for a CESU-8 surrogate (never a word character).
fn code_point_at(bytes: &[u8], i: usize) -> (Option<char>, usize) {
    let lead = bytes[i];
    let len = match lead {
        0x00..=0x7f => return (Some(char::from(lead)), 1),
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    };
    let len = len.min(bytes.len() - i);
    let mut cp = u32::from(lead) & (0x7f >> len);
    for &byte in &bytes[i + 1..i + len] {
        cp = (cp << 6) | (u32::from(byte) & 0x3f);
    }
    (char::from_u32(cp), len)
}

/// `(?!\d)(\w+)` over all of `word`: Unicode word characters, the first of
/// which is not a decimal digit.
fn is_word(word: &str) -> bool {
    let bytes = word.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        let (c, len) = code_point_at(bytes, i);
        let Some(c) = c else {
            return false;
        };
        if i == 0 && pyrust_builtins::string::is_python_decimal(c) {
            return false;
        }
        if c != '_' && !pyrust_builtins::string::is_python_alnum(c) {
            return false;
        }
        i += len;
    }
    true
}

/// `(?!\d)(\w+)(\.(?!\d)(\w+))*` over all of `text`.
fn is_dotted_words(text: &str) -> bool {
    // Every separator is ASCII, so the parts are cut on character
    // boundaries (never inside a CESU-8 surrogate).
    text.split('.').all(is_word)
}

/// `_NAME_PATTERN.match(name)` with
/// `^(?P<pkg>W(\.W)*)(?P<cln>:(?P<obj>W(\.W)*)?)?$`: `(pkg, obj)` where `obj`
/// is `Some` (possibly empty) when the colon is present.
fn match_name(text: &str) -> Option<(&str, Option<&str>)> {
    // `$` also matches just before a newline that ends the string.
    let body = text.strip_suffix('\n').unwrap_or(text);
    let (pkg, obj) = match body.split_once(':') {
        Some((pkg, obj)) => (pkg, Some(obj)),
        None => (body, None),
    };
    if !is_dotted_words(pkg) {
        return None;
    }
    if let Some(obj) = obj
        && !obj.is_empty()
        && !is_dotted_words(obj)
    {
        return None;
    }
    Some((pkg, obj))
}

/// What `resolve_name` matched: the module to import and the attribute path
/// below it, or the dotted name whose package boundary must be searched.
enum NameForm {
    Colon { pkg: Value, obj: Vec<Value> },
    Dotted(Vec<Value>),
}

/// `_NAME_PATTERN.match(name)` through a pattern the user bound to the
/// module global (CPython compiles its own on first use).
fn match_with_pattern(
    interp: &mut Interpreter,
    pattern: &Value,
    name: &Value,
) -> Result<Option<NameForm>> {
    let m = method(interp, pattern, "match", std::slice::from_ref(name))?;
    if m.is_none() {
        return Ok(None);
    }
    let gd = method(interp, &m, "groupdict", &[])?;
    let cln = method(interp, &gd, "get", &[s("cln")])?;
    if truthy(interp, &cln)? {
        let pkg = getitem(interp, &gd, &s("pkg"))?;
        let obj = method(interp, &gd, "get", &[s("obj")])?;
        let obj = if truthy(interp, &obj)? {
            let parts = method(interp, &obj, "split", &[s(".")])?;
            interp.collect_iterable(&parts)?
        } else {
            Vec::new()
        };
        return Ok(Some(NameForm::Colon { pkg, obj }));
    }
    let parts = method(interp, name, "split", &[s(".")])?;
    Ok(Some(NameForm::Dotted(interp.collect_iterable(&parts)?)))
}

fn split_dots(text: &str) -> Vec<Value> {
    text.split('.').map(Value::string).collect()
}

/// `resolve_name(name)`.
pub(super) fn resolve_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&RESOLVE_NAME, args)?;
    let name = b.req(0);
    let pattern = global("_NAME_PATTERN")?;
    let form = if !pattern.is_none() {
        match_with_pattern(interp, &pattern, &name)?
    } else {
        let Some(text) = str_text(&name) else {
            return Err(type_error(if is_bytes_like(&name) {
                "cannot use a string pattern on a bytes-like object".to_string()
            } else {
                format!(
                    "expected string or bytes-like object, got '{}'",
                    type_name(&name)
                )
            }));
        };
        match_name(&text).map(|(pkg, obj)| match obj {
            Some(obj) => NameForm::Colon {
                pkg: Value::string(pkg),
                obj: if obj.is_empty() {
                    Vec::new()
                } else {
                    split_dots(obj)
                },
            },
            None => NameForm::Dotted(split_dots(&text)),
        })
    };
    let Some(form) = form else {
        let repr = repr_of(interp, &name)?;
        return Err(value_error(format!("invalid format: {repr}")));
    };
    let (module, parts) = match form {
        // there is a colon - a one-step import is all that's needed
        NameForm::Colon { pkg, obj } => (import_module(interp, &pkg)?, obj),
        // no colon - have to iterate to find the package boundary
        NameForm::Dotted(mut parts) => {
            let mut modname = parts.remove(0);
            // first part *must* be a module/package.
            let mut module = import_module(interp, &modname)?;
            while let Some(p) = parts.first() {
                let candidate = add(interp, &modname, &s("."))?;
                let candidate = add(interp, &candidate, p)?;
                match try_except(interp, "ImportError", |interp| {
                    import_module(interp, &candidate)
                })? {
                    Ok(imported) => {
                        module = imported;
                        parts.remove(0);
                        modname = candidate;
                    }
                    Err(_) => break,
                }
            }
            (module, parts)
        }
    };
    // if we reach this point, mod is the module, already imported, and
    // parts is the list of parts in the object hierarchy to be traversed, or
    // an empty list if just the module is wanted.
    let mut result = module;
    for part in parts {
        let getattr = super::support::builtin(interp, "getattr")?;
        result = call(interp, getattr, &[result, part])?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::match_name;

    #[test]
    fn name_pattern_matches_cpython() {
        assert_eq!(match_name("os"), Some(("os", None)));
        assert_eq!(match_name("os.path"), Some(("os.path", None)));
        assert_eq!(match_name("os.path:"), Some(("os.path", Some(""))));
        assert_eq!(match_name("a.b:c.d"), Some(("a.b", Some("c.d"))));
        assert_eq!(match_name("os\n"), Some(("os", None)));
        assert_eq!(match_name("_x1.é"), Some(("_x1.é", None)));
        for bad in [
            "", ".a", "a.", "a..b", "1a", "a.1b", "a:b:c", "a:.b", "a:1", "a-b", "a\n\n", "\n",
            "a b", "a:\nb",
        ] {
            assert_eq!(match_name(bad), None, "{bad:?}");
        }
    }
}
