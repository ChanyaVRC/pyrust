//! Lazy `os.walk(top, topdown=True, onerror=None, followlinks=False)`.
//!
//! Mirrors CPython 3.12's explicit-stack generator: each step scans one
//! directory, and a top-down walk reads the yielded `dirs` list again on the
//! next step, so callers can prune or reorder it in place. A bottom-up walk
//! queues the `(top, dirs, nondirs)` tuple below the children it covers.
//!
//! shortcut: `top`, `topdown` and `followlinks` are evaluated when `os.walk()`
//! is called instead of on the first `next()`, and no `os.walk` audit event is
//! raised; upgrade if a caller depends on either.

use std::any::Any;
use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::builtin_modules::genericpath::ops::{
    bytes_to_path_buf, fspath_resolve, path_buf_to_bytes,
};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::OptValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter, ProviderIterator, value_type_name_str};
use crate::value::{Value, ValueKind};

/// One explicit-stack entry: a directory still to scan, or a bottom-up result
/// waiting for its subtree.
enum WalkItem {
    Dir(PathBuf),
    Ready(Value),
}

struct WalkState {
    stack: Vec<WalkItem>,
    /// Top-down: the directory just yielded and its (caller-mutable) `dirs`
    /// list, expanded into children on the next step.
    pending: Option<(PathBuf, Value)>,
    topdown: bool,
    followlinks: bool,
    onerror: Option<Value>,
    /// `top` was `bytes`: every yielded name is `bytes` too.
    bytes: bool,
    done: bool,
}

type StateRc = Rc<RefCell<Box<dyn Any>>>;

/// `__text_signature__` of `os.walk`, a Python `def` in CPython (what
/// `inspect.signature` reports).
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    (registry_key == "os.walk" && name == "__text_signature__")
        .then(|| Value::string("(top, topdown=True, onerror=None, followlinks=False)"))
}

pub(super) fn walk(
    interp: &mut Interpreter,
    top: &Value,
    topdown: OptValueRef<'_>,
    onerror: OptValueRef<'_>,
    followlinks: OptValueRef<'_>,
) -> Result<Value> {
    let mut flag = |value: OptValueRef<'_>, default: bool| match value.as_value() {
        Some(value) => interp.truthy_value(value),
        None => Ok(default),
    };
    let topdown = flag(topdown, true)?;
    let followlinks = flag(followlinks, false)?;
    let onerror = onerror.as_value().cloned();
    let top = fspath_resolve(interp, top)?;
    let state = WalkState {
        bytes: top.is_bytes(),
        stack: vec![WalkItem::Dir(top.to_path_buf()?)],
        pending: None,
        topdown,
        followlinks,
        onerror: onerror.filter(|value| !value.is_none()),
        done: false,
    };
    Ok(Value::generator(Box::new(ProviderIterator::new(
        Box::new(state),
        advance,
        "generator",
        "generator",
        None,
    ))))
}

fn with_state<R>(state_rc: &StateRc, f: impl FnOnce(&mut WalkState) -> R) -> Result<R> {
    let mut borrow = state_rc.borrow_mut();
    let state = borrow.downcast_mut::<WalkState>().ok_or_else(|| {
        PyError::runtime("internal: os.walk generator state corrupted".to_string())
    })?;
    Ok(f(state))
}

fn advance(interp: &mut Interpreter, state_rc: &StateRc) -> Result<Option<Value>> {
    if with_state(state_rc, |state| state.done)? {
        return Ok(None);
    }
    let result = step(interp, state_rc);
    if !matches!(result, Ok(Some(_))) {
        // A finished or failed generator stays exhausted, as in CPython.
        with_state(state_rc, |state| {
            state.done = true;
            state.stack.clear();
            state.pending = None;
        })?;
    }
    result
}

fn step(interp: &mut Interpreter, state_rc: &StateRc) -> Result<Option<Value>> {
    let (topdown, followlinks, bytes) = with_state(state_rc, |state| {
        (state.topdown, state.followlinks, state.bytes)
    })?;
    // Names stay `OsString` until yielded, so non-UTF-8 entries still open.
    let name_value = |name: &Path| {
        if bytes {
            Value::bytes(path_buf_to_bytes(name))
        } else {
            Value::string(name.to_string_lossy())
        }
    };
    loop {
        if let Some((parent, dirs)) = with_state(state_rc, |state| state.pending.take())? {
            let names = dir_names(interp, &dirs)?;
            let names: Vec<OsString> = names
                .into_iter()
                .filter(|name| followlinks || !is_symlink_path(&parent.join(name)))
                .collect();
            with_state(state_rc, |state| push_children(state, &parent, &names))?;
        }
        let Some(item) = with_state(state_rc, |state| state.stack.pop())? else {
            return Ok(None);
        };
        let top = match item {
            WalkItem::Ready(result) => return Ok(Some(result)),
            WalkItem::Dir(top) => top,
        };
        let scan = match scan_directory(&top, followlinks) {
            Ok(scan) => scan,
            Err(error) => {
                // An unreadable directory is skipped after reporting.
                let onerror = with_state(state_rc, |state| state.onerror.clone())?;
                if let Some(callback) = onerror {
                    let exception = interp.materialize_pyerror(error)?;
                    if bytes {
                        interp.assign_attr(
                            exception.clone(),
                            "filename",
                            Value::bytes(path_buf_to_bytes(&top)),
                        )?;
                    }
                    interp.call_function_expanded(
                        callback,
                        &[ExpandedCallArg {
                            name: None,
                            value: exception,
                        }],
                    )?;
                }
                continue;
            }
        };
        let dirs = Value::list(
            scan.dirs
                .iter()
                .map(|name| name_value(name.as_ref()))
                .collect(),
        );
        let nondirs = Value::list(
            scan.nondirs
                .iter()
                .map(|name| name_value(name.as_ref()))
                .collect(),
        );
        let result = Value::tuple(vec![name_value(&top), dirs.clone(), nondirs]);
        if topdown {
            with_state(state_rc, |state| state.pending = Some((top, dirs)))?;
            return Ok(Some(result));
        }
        with_state(state_rc, |state| {
            state.stack.push(WalkItem::Ready(result));
            push_children(state, &top, &scan.walk_into);
        })?;
    }
}

/// Snapshot the (possibly caller-mutated) `dirs` list as `join()` would take it.
fn dir_names(interp: &mut Interpreter, dirs: &Value) -> Result<Vec<OsString>> {
    let items = interp.collect_iterable(dirs)?;
    items
        .iter()
        .map(|item| match item.kind() {
            ValueKind::Str(name) => Ok(OsString::from(name)),
            ValueKind::Bytes(name) => Ok(bytes_to_path_buf(name)?.into_os_string()),
            _ => Err(PyError::named(
                "TypeError",
                format!(
                    "join() argument must be str, bytes, or os.PathLike object, not '{}'",
                    value_type_name_str(item)
                ),
            )),
        })
        .collect()
}

/// Push `parent/name` for each name so the first name is popped first
/// (`for dirname in reversed(dirs): stack.append(join(top, dirname))`).
fn push_children(state: &mut WalkState, parent: &Path, names: &[OsString]) {
    for name in names.iter().rev() {
        state.stack.push(WalkItem::Dir(parent.join(name)));
    }
}

struct Scan {
    dirs: Vec<OsString>,
    nondirs: Vec<OsString>,
    /// Bottom-up: the `dirs` to recurse into (symlinks only if `followlinks`).
    walk_into: Vec<OsString>,
}

/// `os.scandir(top)` split into directory and non-directory names; any
/// `OSError`, from opening or from reading an entry, abandons the directory.
fn scan_directory(top: &Path, followlinks: bool) -> std::result::Result<Scan, PyError> {
    let io_error =
        |error: std::io::Error| PyError::from_io_error(&error, Some(&top.to_string_lossy()));
    let mut scan = Scan {
        dirs: Vec::new(),
        nondirs: Vec::new(),
        walk_into: Vec::new(),
    };
    for entry in std::fs::read_dir(top).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name();
        // `DirEntry.is_dir()` follows symlinks; an `OSError` counts as `False`.
        let symlink = entry_is_symlink(&entry);
        let is_dir = if symlink {
            std::fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir())
        } else {
            entry.file_type().is_ok_and(|kind| kind.is_dir()) || entry_is_junction(&entry)
        };
        if is_dir {
            if followlinks || !symlink {
                scan.walk_into.push(name.clone());
            }
            scan.dirs.push(name);
        } else {
            scan.nondirs.push(name);
        }
    }
    Ok(scan)
}

/// `DirEntry.is_symlink()`: CPython's Windows `DirEntry` only treats
/// `IO_REPARSE_TAG_SYMLINK` as a link, not a junction.
fn entry_is_symlink(entry: &std::fs::DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_symlink()) && !entry_is_junction(entry)
}

fn entry_is_junction(entry: &std::fs::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        entry.file_type().is_ok_and(|kind| kind.is_symlink_dir())
            && crate::builtin_modules::ntpath::ops::path_is_junction(&entry.path())
    }
    #[cfg(not(windows))]
    {
        let _ = entry;
        false
    }
}

/// `os.path.islink(path)`.
fn is_symlink_path(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    if crate::builtin_modules::ntpath::ops::path_is_junction(path) {
        return false;
    }
    meta.file_type().is_symlink()
}
