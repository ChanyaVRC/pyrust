//! Interpreter-facing `os.fspath` protocol dispatch, `os.PathLike` ABC hooks,
//! and post-load `os` module wiring (`PathLike` -> `abc.ABC`, `supports_*` sets).
//!
//! Path protocol lookup is kept separate from host I/O: it calls Python code
//! and validates the returned object, but never touches the filesystem.

use std::cell::RefCell;
use std::rc::Rc;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, reject_keyword_args_expanded, value_type_name_str,
};
use crate::value::{PyClass, PyKey, PyModule, PySet, Value, ValueKind};

pub(super) fn fspath(
    interpreter: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    reject_keyword_args_expanded(fn_name, args)?;
    if args.len() != 1 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{fn_name}() takes exactly 1 argument ({} given)",
                args.len()
            ),
        ));
    }

    let object = args[0].value.clone();
    if matches!(object.kind(), ValueKind::Str(_) | ValueKind::Bytes(_)) {
        return Ok(object);
    }

    if let Ok(method) = interpreter.get_attr(&object, "__fspath__") {
        let result = interpreter.call_function_expanded(method, &[])?;
        if matches!(result.kind(), ValueKind::Str(_) | ValueKind::Bytes(_)) {
            return Ok(result);
        }
        return Err(PyError::named(
            "TypeError",
            format!(
                "expected {}.__fspath__() to return str or bytes, not {}",
                value_type_name_str(&object),
                value_type_name_str(&result),
            ),
        ));
    }

    Err(PyError::named(
        "TypeError",
        format!(
            "expected str, bytes or os.PathLike object, not {}",
            value_type_name_str(&object),
        ),
    ))
}

/// CPython `os.PathLike.__subclasshook__(cls, subclass)`.
pub(super) fn pathlike_subclasshook(cls: &Value, subclass: &Value) -> Result<Value> {
    let ValueKind::PyClass(cls_rc) = cls.kind() else {
        return Ok(Value::not_implemented());
    };
    // Only apply structural check directly for `os.PathLike` itself (matching CPython).
    if cls_rc.borrow().name != "PathLike" {
        return Ok(Value::not_implemented());
    }
    let ValueKind::PyClass(sub_rc) = subclass.kind() else {
        return Ok(Value::not_implemented());
    };
    if let Some(attr) = crate::interpreter::lookup_class_attr(sub_rc, "__fspath__")
        && !attr.is_none()
    {
        return Ok(Value::bool_(true));
    }
    Ok(Value::not_implemented())
}

/// CPython `os.PathLike.__class_getitem__(cls, item)` -> `types.GenericAlias`.
pub(super) fn pathlike_class_getitem(cls: &Value, item: &Value) -> Result<Value> {
    let args = match item.kind() {
        ValueKind::Tuple(_) => item.clone(),
        _ => Value::tuple(vec![item.clone()]),
    };
    Ok(pyrust_builtins::generic_alias::generic_alias(
        cls.clone(),
        args,
    ))
}

/// Wire `os.PathLike` onto `abc.ABC` / `abc.ABCMeta` and populate the
/// `supports_fd` / `supports_follow_symlinks` sets using the module's actual
/// function values.
pub(super) fn prepare_os_module(interp: &mut Interpreter, module: &Value) {
    let ValueKind::PyModule(mod_rc) = module.kind() else {
        return;
    };

    // PEP 585: `os.DirEntry` (also mirrored by identity to `nt.DirEntry` /
    // `posix.DirEntry`) exposes C-level `Py_GenericAlias` `__class_getitem__`.
    if let Some(dir_entry_val) = mod_rc.borrow().attrs.get("DirEntry").cloned()
        && let ValueKind::PyClass(dir_entry_rc) = dir_entry_val.kind()
    {
        crate::interpreter::install_native_class_getitem(dir_entry_rc);
    }

    // 1. Wire `os.PathLike` to inherit from `abc.ABC` with metaclass `abc.ABCMeta`.
    if let Ok(abc_mod) = interp.load_module("abc") {
        let abc_meta = interp.get_attr(&abc_mod, "ABCMeta").ok();
        let abc_base = interp.get_attr(&abc_mod, "ABC").ok();
        let pathlike_val = mod_rc.borrow().attrs.get("PathLike").cloned();
        if let (
            Some(ValueKind::PyClass(meta_rc)),
            Some(ValueKind::PyClass(base_rc)),
            Some(ValueKind::PyClass(pl_rc)),
        ) = (
            abc_meta.as_ref().map(Value::kind),
            abc_base.as_ref().map(Value::kind),
            pathlike_val.as_ref().map(Value::kind),
        ) {
            {
                let mut pl = pl_rc.borrow_mut();
                pl.metatype = Some(Rc::clone(meta_rc));
                let mut abs_set = PySet::default();
                abs_set.insert(PyKey::str_from("__fspath__"));
                pl.attrs.insert(
                    "__abstractmethods__".to_string(),
                    pyrust_builtins::frozenset::frozenset(abs_set),
                );
                pl.attrs.insert(
                    "_abc_impl".to_string(),
                    crate::builtin_modules::abc::new_abc_impl(),
                );
            }
            link_class_bases(pl_rc, vec![Rc::clone(base_rc)]);
        }
    }

    // 2. `os._Environ` is a virtual `collections.abc.MutableMapping`. The
    // registration is lazy: `import os` must not load `collections.abc`.
    let environ = environ_class(&mod_rc.borrow());
    if let Some(class) = environ {
        mod_rc
            .borrow_mut()
            .insert_attr("_Environ".to_string(), Value::py_class(class.clone()));
        let _ = crate::builtin_modules::collections_abc::register_virtual_mutable_mapping_if_loaded(
            interp, &class,
        );
    }
}

/// The class of `os.environ`, which is also `os._Environ`.
pub(crate) fn environ_class(module: &PyModule) -> Option<Rc<RefCell<PyClass>>> {
    match module.attrs.get("environ").map(Value::kind) {
        Some(ValueKind::PyInstance(instance)) => Some(Rc::clone(&instance.borrow().class)),
        _ => None,
    }
}

/// Leading names of CPython 3.12.3 `os.__all__` (`Lib/os.py`).
const OS_ALL_HEAD: &[&str] = &[
    "altsep",
    "curdir",
    "pardir",
    "sep",
    "pathsep",
    "linesep",
    "defpath",
    "name",
    "path",
    "devnull",
    "SEEK_SET",
    "SEEK_CUR",
    "SEEK_END",
    "fsencode",
    "fsdecode",
    "get_exec_path",
    "fdopen",
    "extsep",
];

/// Trailing names appended after `_get_exports_list(posix|nt)` in CPython
/// 3.12.3 `Lib/os.py`, included when present on `os`.
const OS_ALL_TAIL: &[&str] = &[
    "makedirs",
    "removedirs",
    "renames",
    "walk",
    "fwalk",
    "execl",
    "execle",
    "execlp",
    "execlpe",
    "execvp",
    "execvpe",
    "getenv",
    "supports_bytes_environ",
    "environb",
    "getenvb",
    "spawnl",
    "spawnle",
    "spawnlp",
    "spawnlpe",
    "popen",
];

/// Public attributes defined on `os` that CPython 3.12.3 intentionally
/// excludes from `os.__all__`.
const OS_NOT_IN_ALL: &[&str] = &[
    "GenericAlias",
    "Mapping",
    "MutableMapping",
    "PathLike",
    "ScandirIterator",
    "abc",
    "add_dll_directory",
    "st",
    "supports_dir_fd",
    "supports_effective_ids",
    "supports_fd",
    "supports_follow_symlinks",
    "sys",
];

/// Build CPython 3.12.3's `os.__all__` filtered strictly to attributes that
/// actually exist on `mod_rc` so `from os import *` succeeds on every platform.
fn build_os_all(mod_rc: &Rc<RefCell<PyModule>>) -> Value {
    let borrowed = mod_rc.borrow();
    let has = |name: &str| borrowed.attrs.contains_key(name);
    let mut all: Vec<String> = Vec::with_capacity(borrowed.attrs.len());

    for &name in OS_ALL_HEAD {
        if has(name) {
            all.push(name.to_string());
        }
    }
    if has("_exit") {
        all.push("_exit".to_string());
    }

    let mut middle: Vec<String> = borrowed
        .attrs
        .keys()
        .filter(|name| {
            let s = name.as_str();
            !s.starts_with('_')
                && !OS_ALL_HEAD.contains(&s)
                && !OS_ALL_TAIL.contains(&s)
                && !OS_NOT_IN_ALL.contains(&s)
        })
        .cloned()
        .collect();
    middle.sort();
    all.extend(middle);

    for &name in OS_ALL_TAIL {
        if has(name) && !all.iter().any(|existing| existing == name) {
            all.push(name.to_string());
        }
    }

    Value::list(all.into_iter().map(Value::string).collect())
}

/// Bind `os.path` through the module cache (single construction), mirror POSIX
/// exports on Unix, and populate `os.supports_fd` / `os.supports_follow_symlinks`.
pub(super) fn post_load_os_module(
    interp: &mut Interpreter,
    mod_rc: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // 1a. Alias `os.path` to the platform path module (`ntpath` on Windows,
    // `posixpath` on POSIX) and publish it in `sys.modules["os.path"]`,
    // matching CPython 3.12's `Lib/os.py`.
    let platform_path_name = if cfg!(windows) { "ntpath" } else { "posixpath" };
    let os_path = interp.load_module(platform_path_name)?;
    interp.register_module_alias("os.path", &os_path)?;
    mod_rc.borrow_mut().insert_attr("path".to_string(), os_path);

    // 1b. On Unix, mirror POSIX-only exports and install `os.environb`.
    #[cfg(unix)]
    crate::builtin_modules::posix::install_posix_on_os(interp, mod_rc);

    // 2. Populate `os.supports_fd` and `os.supports_follow_symlinks`.
    let mut fd_set = PySet::default();
    let fd_names: &[&str] = if cfg!(unix) {
        &["stat", "truncate", "chown", "statvfs", "pathconf"]
    } else {
        &["stat", "truncate"]
    };
    for &fn_name in fd_names {
        if let Some(f) = mod_rc.borrow().attrs.get(fn_name).cloned()
            && let Ok(key) = interp.value_to_pykey(&f)
        {
            fd_set.insert(key);
        }
    }
    let mut follow_set = PySet::default();
    // CPython's `os.py` lists `chmod` only with `HAVE_LCHMOD`, deliberately
    // ignoring `fchmodat`: so macOS/BSD advertise it, Linux and Windows don't.
    let follow_names: &[&str] = if cfg!(any(target_os = "linux", target_os = "android")) {
        &["stat", "utime", "chown"]
    } else if cfg!(unix) {
        &["stat", "utime", "chmod", "chown"]
    } else {
        &["stat", "utime"]
    };
    for &fn_name in follow_names {
        if let Some(f) = mod_rc.borrow().attrs.get(fn_name).cloned()
            && let Ok(key) = interp.value_to_pykey(&f)
        {
            follow_set.insert(key);
        }
    }
    {
        let mut mod_mut = mod_rc.borrow_mut();
        mod_mut.insert_attr("supports_fd".to_string(), Value::set(fd_set));
        mod_mut.insert_attr(
            "supports_follow_symlinks".to_string(),
            Value::set(follow_set),
        );
    }

    // 3. Publish CPython 3.12.3 `os.__all__` filtered to attributes present on `os`.
    let os_all = build_os_all(mod_rc);
    mod_rc
        .borrow_mut()
        .insert_attr("__all__".to_string(), os_all);
    Ok(())
}
