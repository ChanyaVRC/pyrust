//! `TemporaryDirectory`, its `_rmtree` / `onexc` error handler,
//! `_resetperms` and `_dont_follow_symlinks`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::builtin_modules::json::args::{self, Sig};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyInstance, Value};

use super::create::mkdtemp_values;
use super::support::{
    attr_is_true, call, call_kw, contains, equal, getattr_opt, global, is_exception,
    is_exception_value, method, method_kw, onexc_class, os_attr, os_path_call, receiver, repr_of,
    set_attr, sig, truthy, try_except, windows,
};

const SIG_INIT: Sig = sig(
    "TemporaryDirectory.__init__",
    &["self", "suffix", "prefix", "dir", "ignore_cleanup_errors"],
    4,
    &["delete"],
);
const SIG_RMTREE: Sig = sig(
    "TemporaryDirectory._rmtree",
    &["cls", "name", "ignore_errors", "repeated"],
    2,
    &[],
);
const SIG_CLEANUP_CLS: Sig = sig(
    "TemporaryDirectory._cleanup",
    &["cls", "name", "warn_message", "ignore_errors", "delete"],
    2,
    &[],
);
const SIG_REPR: Sig = sig("TemporaryDirectory.__repr__", &["self"], 0, &[]);
const SIG_ENTER: Sig = sig("TemporaryDirectory.__enter__", &["self"], 0, &[]);
const SIG_EXIT: Sig = sig(
    "TemporaryDirectory.__exit__",
    &["self", "exc", "value", "tb"],
    0,
    &[],
);
const SIG_CLEANUP: Sig = sig("TemporaryDirectory.cleanup", &["self"], 0, &[]);
const SIG_ONEXC: Sig = sig(
    "TemporaryDirectory._rmtree.<locals>.onexc",
    &["func", "path", "exc"],
    0,
    &[],
);
const SIG_RESETPERMS: Sig = sig("_resetperms", &["path"], 0, &[]);

/// `TemporaryDirectory.__init__(self, suffix=None, prefix=None, dir=None,
/// ignore_cleanup_errors=False, *, delete=True)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_INIT, args)?;
    let this = b.take_or_none(0);
    let suffix = b.take_or_none(1);
    let prefix = b.take_or_none(2);
    let dir = b.take_or_none(3);
    let ignore_cleanup_errors = b.take_or(4, || Value::bool_(false));
    let delete = b.take_or(5, || Value::bool_(true));

    let name = mkdtemp_values(interp, suffix, prefix, dir)?;
    set_attr(interp, &this, "name", name.clone())?;
    set_attr(
        interp,
        &this,
        "_ignore_cleanup_errors",
        ignore_cleanup_errors,
    )?;
    set_attr(interp, &this, "_delete", delete)?;

    let warn_message = format!("Implicitly cleaning up {}", repr_of(interp, &this)?);
    let cleanup = interp.get_attr(&this, "_cleanup")?;
    let ignore_errors = interp.get_attr(&this, "_ignore_cleanup_errors")?;
    let delete = interp.get_attr(&this, "_delete")?;
    // `_weakref` is imported on first use: `import weakref` is costly here,
    // and only `TemporaryDirectory` needs it.
    let weakref = interp.load_module("weakref")?;
    let finalizer = method_kw(
        interp,
        &weakref,
        "finalize",
        &[this.clone(), cleanup, name],
        &[
            ("warn_message", Value::string(warn_message)),
            ("ignore_errors", ignore_errors),
            ("delete", delete),
        ],
    )?;
    set_attr(interp, &this, "_finalizer", finalizer)?;
    Ok(Value::none())
}

/// The state of an `onexc` closure of `TemporaryDirectory._rmtree`.
pub(super) struct OnExc {
    cls: Value,
    name: Value,
    ignore_errors: Value,
    repeated: bool,
}

/// `TemporaryDirectory._rmtree(cls, name, ignore_errors=False,
/// repeated=False)` (a classmethod).
pub(super) fn rmtree(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_RMTREE, args)?;
    let cls = b.take_or_none(0);
    let name = b.take_or_none(1);
    let ignore_errors = b.take_or(2, || Value::bool_(false));
    let repeated = match b.take(3) {
        Some(value) => truthy(interp, &value)?,
        None => false,
    };
    let class = onexc_class()?;
    let onexc = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(
        &onexc,
        OnExc {
            cls,
            name: name.clone(),
            ignore_errors,
            repeated,
        },
    )?;
    let shutil = global("_shutil")?;
    method_kw(interp, &shutil, "rmtree", &[name], &[("onexc", onexc)])?;
    Ok(Value::none())
}

/// `cls._rmtree(path, ignore_errors=ignore_errors[, repeated=...])`.
fn rmtree_again(
    interp: &mut Interpreter,
    cls: &Value,
    path: &Value,
    ignore_errors: &Value,
    repeated: Option<bool>,
) -> Result<()> {
    let mut kw = vec![("ignore_errors", ignore_errors.clone())];
    if let Some(repeated) = repeated {
        kw.push(("repeated", Value::bool_(repeated)));
    }
    method_kw(interp, cls, "_rmtree", std::slice::from_ref(path), &kw).map(|_| ())
}

/// The body of the `onexc` handler inside its `try: ... except
/// FileNotFoundError: pass`.
fn reset_and_unlink(
    interp: &mut Interpreter,
    state: &OnExc,
    path: &Value,
    ignore_errors: bool,
) -> Result<()> {
    if !equal(interp, path, &state.name)? {
        let parent = os_path_call(interp, "dirname", std::slice::from_ref(path))?;
        resetperms(interp, &parent)?;
    }
    resetperms(interp, path)?;

    let unlink = os_attr(interp, "unlink")?;
    let unlinked = try_except(
        interp,
        &["IsADirectoryError", "PermissionError"],
        |interp| call(interp, unlink, std::slice::from_ref(path)),
    )?;
    let Err(err) = unlinked else {
        return Ok(());
    };
    if is_exception(interp, &err, "IsADirectoryError") {
        return rmtree_again(interp, &state.cls, path, &state.ignore_errors, None);
    }
    // The PermissionError handler was originally added for FreeBSD in
    // directories, but it seems that it is raised on Windows too.
    // bpo-43153: Calling _rmtree again may raise NotADirectoryError and mask
    // the PermissionError.  So we must re-raise the current PermissionError
    // if path is not a directory.
    let is_dir = os_path_call(interp, "isdir", std::slice::from_ref(path))?;
    let is_junction = os_path_call(interp, "isjunction", std::slice::from_ref(path))?;
    if !truthy(interp, &is_dir)? || truthy(interp, &is_junction)? {
        if ignore_errors {
            return Ok(());
        }
        return Err(err);
    }
    let repeated = equal(interp, path, &state.name)?;
    rmtree_again(
        interp,
        &state.cls,
        path,
        &state.ignore_errors,
        Some(repeated),
    )
}

/// `onexc(func, path, exc)` of `TemporaryDirectory._rmtree`.
pub(super) fn onexc_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "onexc")?;
    let this = this.clone();
    let mut b = args::bind(&SIG_ONEXC, rest)?;
    let _func = b.take_or_none(0);
    let path = b.take_or_none(1);
    let exc = b.take_or_none(2);
    let (cls, name, ignore_value, repeated) = with_native_state(&this, "onexc", |s: &OnExc| {
        Ok((
            s.cls.clone(),
            s.name.clone(),
            s.ignore_errors.clone(),
            s.repeated,
        ))
    })?;
    let state = OnExc {
        cls,
        name,
        ignore_errors: ignore_value,
        repeated,
    };
    let ignore_errors = truthy(interp, &state.ignore_errors)?;

    if is_exception_value(&exc, "PermissionError") {
        if state.repeated && equal(interp, &path, &state.name)? {
            if ignore_errors {
                return Ok(Value::none());
            }
            return Err(PyError::raised(exc));
        }
        try_except(interp, &["FileNotFoundError"], |interp| {
            reset_and_unlink(interp, &state, &path, ignore_errors)
        })?
        .ok();
    } else if is_exception_value(&exc, "FileNotFoundError") {
        // pass
    } else if !ignore_errors {
        return Err(PyError::raised(exc));
    }
    Ok(Value::none())
}

/// `TemporaryDirectory._cleanup(cls, name, warn_message, ignore_errors=False,
/// delete=True)` (a classmethod).
pub(super) fn cleanup_cls(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CLEANUP_CLS, args)?;
    let cls = b.take_or_none(0);
    let name = b.take_or_none(1);
    let warn_message = b.take_or_none(2);
    let ignore_errors = b.take_or(3, || Value::bool_(false));
    let delete = b.take_or(4, || Value::bool_(true));
    if truthy(interp, &delete)? {
        method_kw(
            interp,
            &cls,
            "_rmtree",
            &[name],
            &[("ignore_errors", ignore_errors)],
        )?;
        let warnings = global("_warnings")?;
        let category = crate::interpreter::lookup_exc_class("ResourceWarning")
            .map(Value::py_class)
            .unwrap_or_else(Value::none);
        method(interp, &warnings, "warn", &[warn_message, category])?;
    }
    Ok(Value::none())
}

/// `TemporaryDirectory.__repr__(self)`.
pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_REPR, args)?;
    let this = b.take_or_none(0);
    let class = interp.get_attr(&this, "__class__")?;
    let class_name = interp.get_attr(&class, "__name__")?;
    let class_name = super::support::path_display(&class_name);
    let name = interp.get_attr(&this, "name")?;
    Ok(Value::string(format!(
        "<{class_name} {}>",
        repr_of(interp, &name)?
    )))
}

/// `TemporaryDirectory.__enter__(self)`.
pub(super) fn enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_ENTER, args)?;
    let this = b.take_or_none(0);
    interp.get_attr(&this, "name")
}

/// `TemporaryDirectory.__exit__(self, exc, value, tb)`.
pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_EXIT, args)?;
    let this = b.take_or_none(0);
    if attr_is_true(interp, &this, "_delete")? {
        method(interp, &this, "cleanup", &[])?;
    }
    Ok(Value::none())
}

/// `TemporaryDirectory.cleanup(self)`.
pub(super) fn cleanup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CLEANUP, args)?;
    let this = b.take_or_none(0);
    let finalizer = interp.get_attr(&this, "_finalizer")?;
    let detached = method(interp, &finalizer, "detach", &[])?;
    let name = interp.get_attr(&this, "name")?;
    let run = truthy(interp, &detached)? || {
        let exists = os_path_call(interp, "exists", std::slice::from_ref(&name))?;
        truthy(interp, &exists)?
    };
    if run {
        let ignore_errors = interp.get_attr(&this, "_ignore_cleanup_errors")?;
        method_kw(
            interp,
            &this,
            "_rmtree",
            &[name],
            &[("ignore_errors", ignore_errors)],
        )?;
    }
    Ok(Value::none())
}

/// `_dont_follow_symlinks(func, path, *args)`: pass `follow_symlinks=False`,
/// unless not supported on this platform.
pub(super) fn dont_follow_symlinks(
    interp: &mut Interpreter,
    func: &Value,
    path: &Value,
    rest: &[Value],
) -> Result<()> {
    let supports = os_attr(interp, "supports_follow_symlinks")?;
    let mut pos = vec![path.clone()];
    pos.extend_from_slice(rest);
    if contains(interp, &supports, func)? {
        call_kw(
            interp,
            func.clone(),
            &pos,
            &[("follow_symlinks", Value::bool_(false))],
        )?;
        return Ok(());
    }
    let skip = !windows() && {
        let is_link = os_path_call(interp, "islink", std::slice::from_ref(path))?;
        truthy(interp, &is_link)?
    };
    if !skip {
        call(interp, func.clone(), &pos)?;
    }
    Ok(())
}

pub(super) fn dont_follow_symlinks_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    if args.iter().any(|arg| arg.name.is_some()) {
        let name = args
            .iter()
            .find_map(|arg| arg.name.clone())
            .unwrap_or_default();
        return Err(super::support::type_error(format!(
            "_dont_follow_symlinks() got an unexpected keyword argument '{name}'"
        )));
    }
    let values: Vec<Value> = args.iter().map(|arg| arg.value.clone()).collect();
    if values.len() < 2 {
        let missing = if values.is_empty() {
            "2 required positional arguments: 'func' and 'path'"
        } else {
            "1 required positional argument: 'path'"
        };
        return Err(super::support::type_error(format!(
            "_dont_follow_symlinks() missing {missing}"
        )));
    }
    dont_follow_symlinks(interp, &values[0], &values[1], &values[2..])?;
    Ok(Value::none())
}

/// `_resetperms(path)`.
pub(super) fn resetperms(interp: &mut Interpreter, path: &Value) -> Result<()> {
    let os = global("_os")?;
    if let Some(chflags) = getattr_opt(interp, &os, "chflags")? {
        dont_follow_symlinks(interp, &chflags, path, &[Value::int(0)])?;
    }
    let chmod = os_attr(interp, "chmod")?;
    dont_follow_symlinks(interp, &chmod, path, &[Value::int(0o700)])
}

pub(super) fn resetperms_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_RESETPERMS, args)?;
    let path = b.take_or_none(0);
    resetperms(interp, &path)?;
    Ok(Value::none())
}
