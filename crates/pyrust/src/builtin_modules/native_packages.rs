//! Package locations of the native stdlib packages (issue #4045).
//!
//! CPython 3.12.3 loads `json`, `email`, `xml.etree`, ... from `Lib/`, so each
//! package's `__path__` (shared with `__spec__.submodule_search_locations`)
//! holds its directory under `sys._stdlib_dir`.  PyRust compiles those
//! packages in, and gives them the location CPython's `FrozenImporter` gives a
//! frozen stdlib package: `[os.path.join(sys._stdlib_dir, *name.split('.'))]`.
//!
//! The directory does not have to exist.  `pkgutil` (`get_importer`,
//! `_iter_file_finder_modules`) and `importlib.resources.files` map such an
//! entry back to its package with [`package_for_dir`] and list the registered
//! native submodules with [`submodules`], so `pkgutil.iter_modules(json.__path__)`
//! and `importlib.resources.files('json')` work as on CPython.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::OnceLock;

use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value};

/// The CPython module-object slots that lead a module's namespace; CPython's
/// `_init_module_attrs` binds `__path__` right after them.
const HEAD_SLOTS: [&str; 5] = [
    "__name__",
    "__doc__",
    "__package__",
    "__loader__",
    "__spec__",
];

/// `sys._stdlib_dir` of this interpreter, as `prepare_sys_module` binds it: the
/// configured base prefix (`--prefix` / `pyvenv.cfg`) or the executable's.
pub(crate) fn stdlib_dir(interp: &Interpreter) -> Option<String> {
    let cfg = &interp.cold.runtime_config;
    if let Some(base) = cfg
        .prefix_override
        .as_deref()
        .or(cfg.venv_base_prefix.as_deref())
    {
        return super::sys::stdlib_dir_for_prefix(base);
    }
    static DEFAULT: OnceLock<Option<String>> = OnceLock::new();
    DEFAULT
        .get_or_init(|| super::sys::stdlib_dir_for_prefix(&super::sys::default_sys_prefix()))
        .clone()
}

/// The directory of the native package `name` under `sys._stdlib_dir`.
pub(crate) fn package_dir(interp: &Interpreter, name: &str) -> Option<String> {
    let root = stdlib_dir(interp)?;
    let sep = std::path::MAIN_SEPARATOR_STR;
    Some(format!("{root}{sep}{}", name.replace('.', sep)))
}

fn is_sep(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// The native package whose [`package_dir`] is `path`, if any.
pub(crate) fn package_for_dir(interp: &Interpreter, path: &str) -> Option<String> {
    let root = stdlib_dir(interp)?;
    let head = path.get(..root.len())?;
    // Windows paths compare case-insensitively.
    let same_root = if cfg!(windows) {
        head.eq_ignore_ascii_case(&root)
    } else {
        head == root
    };
    if !same_root {
        return None;
    }
    let rest = path[root.len()..]
        .strip_prefix(is_sep)?
        .trim_end_matches(is_sep);
    if rest.is_empty() {
        return None;
    }
    let mut name = String::with_capacity(rest.len());
    for part in rest.split(is_sep) {
        if part.is_empty() || part.contains('.') {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(part);
    }
    super::is_builtin_package(&name).then_some(name)
}

/// The registered native submodules of `package`, as `(name, ispkg)` pairs
/// sorted by name like `pkgutil`'s sorted directory listing.
pub(crate) fn submodules(package: &str) -> Vec<(String, bool)> {
    let prefix = format!("{package}.");
    let mut children: BTreeMap<String, bool> = BTreeMap::new();
    for table in super::MODULE_REG_TABLES {
        for module in *table {
            let Some(rest) = module.name.strip_prefix(prefix.as_str()) else {
                continue;
            };
            match rest.split_once('.') {
                Some((child, _)) if !child.is_empty() => {
                    children.insert(child.to_string(), true);
                }
                None if !rest.is_empty() => {
                    children.entry(rest.to_string()).or_insert(false);
                }
                _ => {}
            }
        }
    }
    children
        .into_iter()
        .map(|(child, ispkg)| {
            let ispkg = ispkg || super::is_builtin_package(&format!("{package}.{child}"));
            (child, ispkg)
        })
        .collect()
}

/// Bind `__path__` on the freshly imported native package `name`:
/// `[package_dir(name)]` (or `[]` without a `sys._stdlib_dir`), right after the
/// module-object head slots as CPython's `_init_module_attrs` places it.  A
/// body that already binds a non-empty `__path__` keeps it; one that binds the
/// `[]` placeholder gets the location filled in.
pub(crate) fn bind_package_path(interp: &Interpreter, name: &str, module: &Rc<RefCell<PyModule>>) {
    let locations = || {
        Value::list(
            package_dir(interp, name)
                .map(Value::string)
                .into_iter()
                .collect(),
        )
    };
    let mut module = module.borrow_mut();
    match module.get_attr_value("__path__") {
        Some(path) => {
            if !path.is_unset() && path.list_len() == Some(0) {
                module.insert_attr("__path__".to_string(), locations());
            }
        }
        None if module.live_namespace().is_none()
            && module.filesystem_namespace().is_none()
            && !module.has_pending_lazy_attrs() =>
        {
            // Compact storage seeds the head slots before its own entries
            // when the namespace is first exposed, so the leading position
            // among the stored entries lands right after `__spec__`.
            let index = module
                .attrs
                .keys()
                .take_while(|key| HEAD_SLOTS.contains(&key.as_str()))
                .count();
            module
                .attrs
                .shift_insert(index, "__path__".to_string(), locations());
        }
        None => {
            module.insert_attr("__path__".to_string(), locations());
        }
    }
}
