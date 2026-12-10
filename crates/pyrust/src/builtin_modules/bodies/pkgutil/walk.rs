//! The generator `def`s of `Lib/pkgutil.py`: `walk_packages`,
//! `iter_modules`, `_iter_file_finder_modules`, `iter_zipimport_modules` and
//! `iter_importers`.
//!
//! Each call binds its arguments and returns a lazy native generator whose
//! body runs on the first `next()`, as for a Python generator function.  The
//! bodies read the module globals (`iter_modules`, `walk_packages`,
//! `iter_importers`, `get_importer`, `iter_importer_modules`, `ModuleInfo`,
//! `sys`, `os`, `zipimport`) when the source does, and `yield from` delegates
//! `throw()` / `close()` to the subiterator.

use std::collections::HashSet;

use crate::builtin_modules::native_packages;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::api::get_importer_impl;
use super::support::{
    GenBody, PyIter, Sig, add, attr, attr_or_none, bind, builtin, call, call_global, contains,
    drive, generator, getitem, global, is_str, method, new_dict, relative_name_error, s, sig,
    starts_with_dot, truthy, try_catch, type_error, unpack, value_error,
};

const WALK_PACKAGES: Sig = sig("walk_packages", &["path", "prefix", "onerror"], 3);
const ITER_MODULES: Sig = sig("iter_modules", &["path", "prefix"], 2);
const ITER_FILE_FINDER_MODULES: Sig = sig("_iter_file_finder_modules", &["importer", "prefix"], 1);
const ITER_ZIPIMPORT_MODULES: Sig = sig("iter_zipimport_modules", &["importer", "prefix"], 1);
const ITER_IMPORTERS: Sig = sig("iter_importers", &["fullname"], 1);

/// `seen.setdefault(key, ...)` membership in a private dict, with Python's
/// hashing: `true` when `key` was already there.
fn seen_before(interp: &mut Interpreter, seen: &Value, key: &Value) -> Result<bool> {
    if interp.dict_lookup_value(seen, key)?.is_some() {
        return Ok(true);
    }
    interp.dict_set_value(seen, key.clone(), Value::bool_(true))?;
    Ok(false)
}

// ---------------------------------------------------------------------------
// walk_packages
// ---------------------------------------------------------------------------

pub(super) fn walk_packages(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&WALK_PACKAGES, args)?;
    Ok(walk_packages_gen(
        b.or_none(0),
        b.or(1, || s("")),
        b.or_none(2),
    ))
}

/// The generator `walk_packages(path, prefix, onerror)` returns.
fn walk_packages_gen(path: Value, prefix: Value, onerror: Value) -> Value {
    generator(WalkPackages {
        path,
        prefix,
        onerror,
        seen: new_dict(),
        infos: None,
        pending: None,
        sub: None,
    })
}

struct WalkPackages {
    path: Value,
    prefix: Value,
    onerror: Value,
    /// The `m={}` default of the `seen` closure, one per call.
    seen: Value,
    /// `iter_modules(path, prefix)`, once started.
    infos: Option<PyIter>,
    /// The `info` just yielded, still to be descended into.
    pending: Option<Value>,
    /// The `yield from walk_packages(...)` in progress.
    sub: Option<PyIter>,
}

impl WalkPackages {
    /// The part of the loop body after `yield info`: import the package and
    /// return the `walk_packages(...)` generator for its new path items, or
    /// `None` when `info` is no package or its import failed.
    fn descend(&mut self, interp: &mut Interpreter, info: &Value) -> Result<Option<Value>> {
        let ispkg = attr(interp, info, "ispkg")?;
        if !truthy(interp, &ispkg)? {
            return Ok(None);
        }
        let imported = try_catch(interp, |interp| {
            let name = attr(interp, info, "name")?;
            let import = builtin(interp, "__import__")?;
            call(interp, import, &[name])
        })?;
        if let Err(caught) = imported {
            let is_import_error = caught.is("ImportError");
            if !is_import_error && !caught.is("Exception") {
                return Err(caught.reraise());
            }
            if self.onerror.is_none() {
                if is_import_error {
                    caught.leave();
                    return Ok(None);
                }
                return Err(caught.reraise());
            }
            let onerror = self.onerror.clone();
            caught.handle(interp, |interp, _| {
                let name = attr(interp, info, "name")?;
                call(interp, onerror, &[name])
            })?;
            return Ok(None);
        }
        let sys = global("sys")?;
        let modules = attr(interp, &sys, "modules")?;
        let name = attr(interp, info, "name")?;
        let module = getitem(interp, &modules, &name)?;
        let mut path = attr_or_none(interp, &module, "__path__")?;
        if !truthy(interp, &path)? {
            path = Value::list(Vec::new());
        }

        // don't traverse path items we've seen before
        let items = PyIter::new(interp, &path)?;
        let mut fresh = Vec::new();
        while let Some(item) = items.next(interp)? {
            if !seen_before(interp, &self.seen, &item)? {
                fresh.push(item);
            }
        }
        let name = attr(interp, info, "name")?;
        let prefix = add(interp, &name, &s("."))?;
        let fresh = Value::list(fresh);
        let onerror = self.onerror.clone();
        let args = [fresh.clone(), prefix.clone(), onerror.clone()];
        call_global(interp, "walk_packages", &args, |_| {
            Ok(walk_packages_gen(fresh, prefix, onerror))
        })
        .map(Some)
    }
}

impl GenBody for WalkPackages {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        loop {
            if self.sub.is_some() {
                if let Some(value) = drive(interp, &mut self.sub)? {
                    return Ok(Some(value));
                }
                continue;
            }
            if let Some(info) = self.pending.take() {
                if let Some(sub) = self.descend(interp, &info)? {
                    self.sub = Some(PyIter::new(interp, &sub)?);
                }
                continue;
            }
            if self.infos.is_none() {
                let args = [self.path.clone(), self.prefix.clone()];
                let (path, prefix) = (self.path.clone(), self.prefix.clone());
                let infos = call_global(interp, "iter_modules", &args, |_| {
                    Ok(iter_modules_gen(path, prefix))
                })?;
                self.infos = Some(PyIter::new(interp, &infos)?);
            }
            let Some(infos) = self.infos.as_ref() else {
                return Ok(None);
            };
            let Some(info) = infos.next(interp)? else {
                return Ok(None);
            };
            self.pending = Some(info.clone());
            return Ok(Some(info));
        }
    }

    fn delegate(&mut self) -> Option<&mut Option<PyIter>> {
        Some(&mut self.sub)
    }
}

// ---------------------------------------------------------------------------
// iter_modules
// ---------------------------------------------------------------------------

pub(super) fn iter_modules(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ITER_MODULES, args)?;
    Ok(iter_modules_gen(b.or_none(0), b.or(1, || s(""))))
}

/// The generator `iter_modules(path, prefix)` returns.
fn iter_modules_gen(path: Value, prefix: Value) -> Value {
    generator(IterModules {
        path: Some(path),
        prefix,
        importers: None,
        current: None,
        yielded: new_dict(),
    })
}

/// `iter_importers()` or `map(get_importer, path)`.
enum Importers {
    Iter(PyIter),
    Map { func: Value, items: PyIter },
}

impl Importers {
    fn next(&self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match self {
            Self::Iter(iter) => iter.next(interp),
            Self::Map { func, items } => {
                let Some(item) = items.next(interp)? else {
                    return Ok(None);
                };
                let importer = match func.kind() {
                    crate::value::ValueKind::BuiltinFunction("pkgutil.get_importer") => {
                        get_importer_impl(interp, item)?
                    }
                    _ => call(interp, func.clone(), &[item])?,
                };
                Ok(Some(importer))
            }
        }
    }
}

struct IterModules {
    /// The `path` argument until the body starts.
    path: Option<Value>,
    prefix: Value,
    importers: Option<Importers>,
    /// The importer being listed and its `iter_importer_modules(i, prefix)`.
    current: Option<(Value, PyIter)>,
    yielded: Value,
}

impl IterModules {
    fn start(&mut self, interp: &mut Interpreter, path: Value) -> Result<()> {
        let importers = if path.is_none() {
            let importers = call_global(interp, "iter_importers", &[], |_| {
                Ok(iter_importers_gen(s("")))
            })?;
            Importers::Iter(PyIter::new(interp, &importers)?)
        } else if is_str(&path) {
            return Err(value_error(
                "path must be None or list of paths to look for modules in",
            ));
        } else {
            let func = global("get_importer")?;
            Importers::Map {
                func,
                items: PyIter::new(interp, &path)?,
            }
        };
        self.importers = Some(importers);
        Ok(())
    }
}

impl GenBody for IterModules {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Some(path) = self.path.take() {
            self.start(interp, path)?;
        }
        loop {
            if let Some((importer, modules)) = self.current.as_ref() {
                let Some(item) = modules.next(interp)? else {
                    self.current = None;
                    continue;
                };
                let pair = unpack(interp, &item, 2)?;
                let [name, ispkg] = <[Value; 2]>::try_from(pair)
                    .map_err(|_| type_error("internal: unpack(2) length"))?;
                if contains(interp, &self.yielded, &name)? {
                    continue;
                }
                interp.dict_set_value(&self.yielded, name.clone(), Value::int(1))?;
                let module_info = global("ModuleInfo")?;
                let info = call(interp, module_info, &[importer.clone(), name, ispkg])?;
                return Ok(Some(info));
            }
            let Some(importers) = self.importers.as_ref() else {
                return Ok(None);
            };
            let Some(importer) = importers.next(interp)? else {
                return Ok(None);
            };
            let iter_importer_modules = global("iter_importer_modules")?;
            let modules = call(
                interp,
                iter_importer_modules,
                &[importer.clone(), self.prefix.clone()],
            )?;
            let modules = PyIter::new(interp, &modules)?;
            self.current = Some((importer, modules));
        }
    }
}

// ---------------------------------------------------------------------------
// _iter_file_finder_modules
// ---------------------------------------------------------------------------

/// `inspect.getmodulename(fn)` for a bare file name, with the suffixes of
/// `importlib.machinery.all_suffixes()` longest first.
fn getmodulename<'a>(fname: &'a str, suffixes: &[String]) -> Option<&'a str> {
    // `os.path.basename()` of a name `os.listdir()` returned is the name.
    suffixes
        .iter()
        .find(|suffix| fname.ends_with(suffix.as_str()))
        .map(|suffix| &fname[..fname.len() - suffix.len()])
}

/// `importlib.machinery.all_suffixes()`, sorted by `(-len(suffix), suffix)`.
fn module_suffixes(interp: &mut Interpreter) -> Result<Vec<String>> {
    let importlib = global("importlib")?;
    let machinery = attr(interp, &importlib, "machinery")?;
    let suffixes = method(interp, &machinery, "all_suffixes", &[])?;
    let mut suffixes: Vec<String> = interp
        .collect_iterable(&suffixes)?
        .iter()
        .filter_map(super::support::str_text)
        .collect();
    // `len()` in code points: count the bytes that start one (CESU-8 safe).
    let code_points = |text: &str| text.bytes().filter(|b| b & 0xc0 != 0x80).count();
    suffixes.sort_by(|a, b| {
        code_points(b)
            .cmp(&code_points(a))
            .then_with(|| a.as_bytes().cmp(b.as_bytes()))
    });
    Ok(suffixes)
}

pub(super) fn iter_file_finder_modules(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ITER_FILE_FINDER_MODULES, args)?;
    let importer = b.req(0);
    let prefix = b.or(1, || s(""));
    Ok(generator(FileFinderModules {
        importer: Some(importer),
        prefix,
        names: Vec::new(),
        index: 0,
    }))
}

struct FileFinderModules {
    /// The importer until the body starts.
    importer: Option<Value>,
    prefix: Value,
    /// `(modname, ispkg)` for every entry, computed when the body starts.
    names: Vec<(Value, bool)>,
    index: usize,
}

/// `os.listdir(path)`, `[]` when it raises `OSError` (ignore unreadable
/// directories like import does).
fn listdir(interp: &mut Interpreter, os: &Value, path: &Value) -> Result<Vec<Value>> {
    let listed = try_catch(interp, |interp| {
        method(interp, os, "listdir", std::slice::from_ref(path))
    })?;
    match listed {
        Ok(names) => interp.collect_iterable(&names),
        Err(caught) if caught.is("OSError") => {
            caught.leave();
            Ok(Vec::new())
        }
        Err(caught) => Err(caught.reraise()),
    }
}

/// The text of a file name `os.listdir()` returned, or the `TypeError`
/// `inspect.getmodulename()` raises for a `bytes` name.
fn file_name_text(name: &Value) -> Result<String> {
    super::support::str_text(name)
        .ok_or_else(|| type_error("endswith first arg must be bytes or a tuple of bytes, not str"))
}

impl FileFinderModules {
    /// The source's whole loop, run once when the body starts: the names it
    /// yields, in order.
    ///
    /// The directory of a native stdlib package (its `__path__` entry, issue
    /// #4045) also lists the package's registered native submodules, merged
    /// into the sorted listing, as CPython lists the package's `Lib/` files.
    fn scan(&mut self, interp: &mut Interpreter, importer: &Value) -> Result<()> {
        let importer_path = attr(interp, importer, "path")?;
        if importer_path.is_none() {
            return Ok(());
        }
        self.scan_directory(interp, &importer_path)?;
        let Some(package) = super::support::str_text(&importer_path)
            .and_then(|text| native_packages::package_for_dir(interp, &text))
        else {
            return Ok(());
        };
        let mut seen: HashSet<String> = self
            .names
            .iter()
            .filter_map(|(name, _)| super::support::str_text(name))
            .collect();
        for (child, ispkg) in native_packages::submodules(&package) {
            if seen.insert(child.clone()) {
                self.names.push((Value::string(child), ispkg));
            }
        }
        self.names
            .sort_by_cached_key(|(name, _)| super::support::str_text(name).unwrap_or_default());
        Ok(())
    }

    /// `os.listdir(importer.path)` turned into module names, as the source's
    /// loop does.
    fn scan_directory(&mut self, interp: &mut Interpreter, importer_path: &Value) -> Result<()> {
        let os = global("os")?;
        let os_path = attr(interp, &os, "path")?;
        let is_dir = method(
            interp,
            &os_path,
            "isdir",
            std::slice::from_ref(importer_path),
        )?;
        if !truthy(interp, &is_dir)? {
            return Ok(());
        }

        let yielded = new_dict();
        let mut filenames = listdir(interp, &os, importer_path)?;
        if filenames.is_empty() {
            return Ok(());
        }
        // handle packages before same-named modules
        let sorted = Value::list(std::mem::take(&mut filenames));
        method(interp, &sorted, "sort", &[])?;
        let filenames = interp.collect_iterable(&sorted)?;
        let suffixes = module_suffixes(interp)?;

        for name in filenames {
            let text = file_name_text(&name)?;
            let mut modname = getmodulename(&text, &suffixes).map(Value::string);
            if modname.as_ref().and_then(Value::as_str) == Some("__init__") {
                continue;
            }
            if let Some(modname) = &modname
                && contains(interp, &yielded, modname)?
            {
                continue;
            }

            let path = method(
                interp,
                &os_path,
                "join",
                &[importer_path.clone(), name.clone()],
            )?;
            let mut ispkg = false;

            // `not modname`: no module suffix, or a bare suffix (`.py`).
            if modname
                .as_ref()
                .is_none_or(|m| m.as_str().is_some_and(str::is_empty))
            {
                let is_dir = method(interp, &os_path, "isdir", std::slice::from_ref(&path))?;
                if truthy(interp, &is_dir)? && !text.contains('.') {
                    modname = Some(name.clone());
                    let dircontents = listdir(interp, &os, &path)?;
                    for entry in dircontents {
                        let entry = file_name_text(&entry)?;
                        if getmodulename(&entry, &suffixes) == Some("__init__") {
                            ispkg = true;
                            break;
                        }
                    }
                    if !ispkg {
                        continue; // not a package
                    }
                }
            }

            if let Some(modname) = modname
                && super::support::str_text(&modname)
                    .is_some_and(|m| !m.is_empty() && !m.contains('.'))
            {
                interp.dict_set_value(&yielded, modname.clone(), Value::int(1))?;
                self.names.push((modname, ispkg));
            }
        }
        Ok(())
    }
}

impl GenBody for FileFinderModules {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Some(importer) = self.importer.take() {
            self.scan(interp, &importer)?;
        }
        let Some((modname, ispkg)) = self.names.get(self.index).cloned() else {
            return Ok(None);
        };
        self.index += 1;
        let name = add(interp, &self.prefix, &modname)?;
        Ok(Some(Value::tuple(vec![name, Value::bool_(ispkg)])))
    }
}

// ---------------------------------------------------------------------------
// iter_zipimport_modules
// ---------------------------------------------------------------------------

pub(super) fn iter_zipimport_modules(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ITER_ZIPIMPORT_MODULES, args)?;
    let importer = b.req(0);
    let prefix = b.or(1, || s(""));
    Ok(generator(ZipModules {
        importer: Some(importer),
        prefix,
        names: Vec::new(),
        index: 0,
    }))
}

struct ZipModules {
    /// The importer until the body starts.
    importer: Option<Value>,
    prefix: Value,
    /// `(modname, ispkg)` in yield order, computed when the body starts.
    names: Vec<(String, bool)>,
    index: usize,
}

impl ZipModules {
    /// The directory of the importer's archive:
    /// `zipimport._zip_directory_cache[importer.archive]`, or the importer's
    /// own `_files` (the same table) where this runtime's `zipimport` keeps
    /// no module-level cache.
    fn directory(interp: &mut Interpreter, importer: &Value) -> Result<Value> {
        let zipimport = global("zipimport")?;
        if let Some(cache) =
            super::support::getattr_opt(interp, &zipimport, "_zip_directory_cache")?
        {
            let archive = attr(interp, importer, "archive")?;
            return getitem(interp, &cache, &archive);
        }
        attr(interp, importer, "_files")
    }

    fn scan(&mut self, interp: &mut Interpreter, importer: &Value) -> Result<()> {
        let directory = Self::directory(interp, importer)?;
        let sorted = builtin(interp, "sorted")?;
        let dirlist = call(interp, sorted, &[directory])?;
        let dirlist = interp.collect_iterable(&dirlist)?;
        let prefix = attr(interp, importer, "prefix")?;
        let prefix = super::support::str_text(&prefix).unwrap_or_default();
        let sep = std::path::MAIN_SEPARATOR_STR;
        let suffixes = module_suffixes(interp)?;
        let mut yielded: Vec<String> = Vec::new();
        for entry in dirlist {
            let Some(entry) = super::support::str_text(&entry) else {
                continue;
            };
            let Some(rest) = entry.strip_prefix(prefix.as_str()) else {
                continue;
            };
            let parts: Vec<&str> = rest.split(sep).collect();

            if parts.len() == 2 && parts[1].starts_with("__init__.py") {
                let package = parts[0].to_string();
                if !yielded.contains(&package) {
                    yielded.push(package.clone());
                    self.names.push((package, true));
                }
            }

            if parts.len() != 1 {
                continue;
            }

            let Some(modname) = getmodulename(parts[0], &suffixes) else {
                continue;
            };
            if modname == "__init__" {
                continue;
            }
            if !modname.is_empty()
                && !modname.contains('.')
                && !yielded.iter().any(|seen| seen == modname)
            {
                yielded.push(modname.to_string());
                self.names.push((modname.to_string(), false));
            }
        }
        Ok(())
    }
}

impl GenBody for ZipModules {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Some(importer) = self.importer.take() {
            self.scan(interp, &importer)?;
        }
        let Some((modname, ispkg)) = self.names.get(self.index).cloned() else {
            return Ok(None);
        };
        self.index += 1;
        let name = add(interp, &self.prefix, &Value::string(modname))?;
        Ok(Some(Value::tuple(vec![name, Value::bool_(ispkg)])))
    }
}

// ---------------------------------------------------------------------------
// iter_importers
// ---------------------------------------------------------------------------

pub(super) fn iter_importers(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ITER_IMPORTERS, args)?;
    Ok(iter_importers_gen(b.or(0, || s(""))))
}

/// The generator `iter_importers(fullname)` returns.
fn iter_importers_gen(fullname: Value) -> Value {
    generator(IterImporters {
        fullname: Some(fullname),
        meta_path: None,
        path: None,
    })
}

struct IterImporters {
    /// `fullname` until the body starts.
    fullname: Option<Value>,
    /// The `yield from sys.meta_path` in progress.
    meta_path: Option<PyIter>,
    /// `for item in path`, once reached.
    path: Option<PyIter>,
}

impl IterImporters {
    /// The body up to its first `yield`: `Some(true)` to delegate to
    /// `sys.meta_path` first, `Some(false)` to go straight to `path`.
    fn start(&mut self, interp: &mut Interpreter, fullname: &Value) -> Result<()> {
        if starts_with_dot(interp, fullname)? {
            return Err(relative_name_error(interp, fullname));
        }
        if contains(interp, fullname, &s("."))? {
            // Get the containing package's __path__
            let parts = method(interp, fullname, "rpartition", &[s(".")])?;
            let pkg_name = getitem(interp, &parts, &Value::int(0))?;
            let importlib = global("importlib")?;
            let pkg = method(interp, &importlib, "import_module", &[pkg_name])?;
            let path = attr_or_none(interp, &pkg, "__path__")?;
            if !path.is_none() {
                self.path = Some(PyIter::new(interp, &path)?);
            }
        } else {
            let sys = global("sys")?;
            let meta_path = attr(interp, &sys, "meta_path")?;
            self.meta_path = Some(PyIter::new(interp, &meta_path)?);
        }
        Ok(())
    }
}

impl GenBody for IterImporters {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Some(fullname) = self.fullname.take() {
            self.start(interp, &fullname)?;
            if self.meta_path.is_none() && self.path.is_none() {
                return Ok(None);
            }
        }
        if self.meta_path.is_some() {
            if let Some(finder) = drive(interp, &mut self.meta_path)? {
                return Ok(Some(finder));
            }
            let sys = global("sys")?;
            let path = attr(interp, &sys, "path")?;
            self.path = Some(PyIter::new(interp, &path)?);
        }
        let Some(path) = self.path.as_ref() else {
            return Ok(None);
        };
        let Some(item) = path.next(interp)? else {
            self.path = None;
            return Ok(None);
        };
        let args = [item.clone()];
        call_global(interp, "get_importer", &args, |interp| {
            get_importer_impl(interp, item)
        })
        .map(Some)
    }

    fn delegate(&mut self) -> Option<&mut Option<PyIter>> {
        Some(&mut self.meta_path)
    }
}
