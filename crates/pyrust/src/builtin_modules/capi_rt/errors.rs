//! The C-API's "current exception" (`PyErr_*`) and its mapping to [`PyError`].
//!
//! State is the unnormalized `(type, value)` pair set by `PyErr_SetString` &
//! co: an exception class and whatever the extension passed as its value. It
//! is turned into an exception instance when the error leaves C
//! (`take_pyerror`) or is fetched (`PyErr_Fetch`, which like CPython 3.12
//! always returns a normalized instance).
#![cfg(feature = "capi")]

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char, c_int};

use super::bridge::{Head, decref, from_c, to_c};
use super::containers::{arg, run, typed};
use super::lend::{entry, entry_interp};
use crate::builtin_modules::asyncio_rt::{call_method, call_method_kw};
use crate::builtin_modules::bz2::support::call;
use crate::builtin_modules::email_parseaddr::support::call_builtin;
use crate::error::PyError;
use crate::interpreter::{Interpreter, value_class, value_type_name_str};
use crate::value::{PyDict, PyKey, Value, ValueKind};

struct Pending {
    ty: Value,
    value: Value,
}

// Thread-local justification:
// (a) Why `gil_local!`: the pending exception holds `!Send` `Value`s and is
//     read and written only while the GIL is held.
// (b) Isolation: independent interpreters on separate OS threads keep
//     separate pending exceptions.
pyrust_core::gil_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
    /// Owned reference behind the borrowed pointer `PyErr_Occurred` returned
    /// for a class that is not a `PyExc_*` variable (released on `PyErr_Clear`).
    static OCCURRED: Cell<usize> = const { Cell::new(0) };
}

/// One thread's "current exception", parked while it has no GIL.
pub(super) struct SavedState {
    pending: Option<Pending>,
    occurred: usize,
}

/// Takes this thread's pending exception out of the shared cells (CPython keeps
/// it per thread state) before `PyEval_SaveThread` lets another thread run.
pub(super) fn take_saved_state() -> SavedState {
    SavedState {
        pending: PENDING.with(|p| p.borrow_mut().take()),
        occurred: OCCURRED.with(|a| a.replace(0)),
    }
}

/// Puts back what [`take_saved_state`] took, once the GIL is held again.
pub(super) fn restore_saved_state(state: SavedState) {
    clear(); // whatever another thread left behind is not ours
    PENDING.with(|p| *p.borrow_mut() = state.pending);
    OCCURRED.with(|a| a.set(state.occurred));
}

pub(super) fn set(ty: Value, value: Value) {
    clear();
    PENDING.with(|p| *p.borrow_mut() = Some(Pending { ty, value }));
}

/// `PyErr_SetString(<builtin class>, message)` for the host's own failures.
pub(super) fn set_named(class: &str, message: impl Into<String>) {
    let ty = crate::interpreter::lookup_exc_class(class).map_or_else(Value::none, Value::py_class);
    set(ty, Value::string(message.into()));
}

pub(super) fn is_set() -> bool {
    PENDING.with(|p| p.borrow().is_some())
}

pub(super) fn clear() {
    PENDING.with(|p| *p.borrow_mut() = None);
    let anchor = OCCURRED.with(|a| a.replace(0));
    // SAFETY: `anchor` is the owned reference stored by `occurred`.
    unsafe { decref(anchor as *mut Head) };
}

/// Makes `err` (a Python exception raised while the host ran) the pending one.
pub(super) fn set_pyerror(interp: &mut Interpreter, err: PyError) {
    match interp.materialize_pyerror(err) {
        Ok(exc) => set(value_class(&exc), exc),
        Err(other) => set_named("SystemError", format!("unexpected control flow: {other}")),
    }
}

fn instantiate(interp: &mut Interpreter, ty: Value, value: Value) -> Result<Value, PyError> {
    let is_instance = call(
        interp,
        Value::builtin_function("isinstance"),
        &[value.clone(), ty.clone()],
    )?;
    if interp.truthy_value(&is_instance)? {
        return Ok(value);
    }
    let args = match value.kind() {
        ValueKind::None => Vec::new(),
        ValueKind::Tuple(items) => items.to_vec(),
        _ => vec![value.clone()],
    };
    call(interp, ty, &args)
}

/// Takes the pending exception as a raisable [`PyError`] (`SystemError` if none).
pub(super) fn take_pyerror(interp: &mut Interpreter) -> PyError {
    let Some(Pending { ty, value }) = PENDING.with(|p| p.borrow_mut().take()) else {
        return PyError::named("SystemError", "error return without exception set");
    };
    clear();
    match instantiate(interp, ty, value) {
        Ok(exc) => PyError::raised(exc),
        Err(e) => e,
    }
}

/// Whether `given` (a class or an instance) is, or derives from, `exc` (a
/// class or a tuple of classes).
fn matches(interp: &mut Interpreter, given: &Value, exc: &Value) -> bool {
    let class = if matches!(given.kind(), ValueKind::PyClass(_)) {
        given.clone()
    } else {
        value_class(given)
    };
    call(
        interp,
        Value::builtin_function("issubclass"),
        &[class, exc.clone()],
    )
    .and_then(|r| interp.truthy_value(&r))
    .unwrap_or(false)
}

fn arg_error(what: &str) {
    set_named("SystemError", format!("bad argument to {what}"));
}

/// # Safety
/// `msg` must be null or NUL-terminated.
unsafe fn lossy(msg: *const c_char) -> String {
    if msg.is_null() {
        return String::new();
    }
    // SAFETY: caller contract.
    unsafe { CStr::from_ptr(msg) }
        .to_string_lossy()
        .into_owned()
}

pub(super) extern "C" fn py_err_set_string(exc: *mut Head, msg: *const c_char) {
    entry((), || match from_c(exc) {
        // SAFETY: C passes a NUL-terminated message.
        Some(ty) => set(ty, Value::string(unsafe { lossy(msg) })),
        None => arg_error("PyErr_SetString"),
    });
}

pub(super) extern "C" fn py_err_set_object(exc: *mut Head, value: *mut Head) {
    entry((), || match from_c(exc) {
        Some(ty) => set(ty, from_c(value).unwrap_or_else(Value::none)),
        None => arg_error("PyErr_SetObject"),
    });
}

pub(super) extern "C" fn py_err_occurred() -> *mut Head {
    entry(std::ptr::null_mut(), || {
        let Some(ty) = PENDING.with(|p| p.borrow().as_ref().map(|e| e.ty.clone())) else {
            return std::ptr::null_mut();
        };
        // A published `PyExc_*` class keeps its (immortal) pointer, so
        // `PyErr_Occurred() == PyExc_X` works; other classes are anchored until
        // the next clear.
        let ptr = to_c(&ty);
        let old = OCCURRED.with(|a| a.replace(ptr as usize));
        // SAFETY: `old` is the previous owned anchor.
        unsafe { decref(old as *mut Head) };
        ptr
    })
}

pub(super) extern "C" fn py_err_clear() {
    entry((), clear);
}

pub(super) extern "C" fn py_err_exception_matches(exc: *mut Head) -> c_int {
    entry_interp(0, |interp| {
        let given = PENDING.with(|p| p.borrow().as_ref().map(|e| e.ty.clone()));
        match (given, from_c(exc)) {
            (Some(given), Some(exc)) => matches(interp, &given, &exc) as c_int,
            _ => 0,
        }
    })
}

pub(super) extern "C" fn py_err_given_exception_matches(given: *mut Head, exc: *mut Head) -> c_int {
    entry_interp(0, |interp| match (from_c(given), from_c(exc)) {
        (Some(given), Some(exc)) => matches(interp, &given, &exc) as c_int,
        _ => 0,
    })
}

pub(super) extern "C" fn py_err_fetch(
    ty: *mut *mut Head,
    value: *mut *mut Head,
    tb: *mut *mut Head,
) {
    entry_interp((), |interp| {
        let taken = PENDING.with(|p| p.borrow_mut().take());
        clear();
        let (t, v, trace) = match taken {
            Some(Pending { ty, value }) => match instantiate(interp, ty.clone(), value.clone()) {
                Ok(exc) => {
                    let trace = interp
                        .get_attr(&exc, "__traceback__")
                        .ok()
                        .filter(|t| !matches!(t.kind(), ValueKind::None));
                    (
                        to_c(&value_class(&exc)),
                        to_c(&exc),
                        trace.map_or(std::ptr::null_mut(), |t| to_c(&t)),
                    )
                }
                // The class cannot be instantiated from this value: hand back the
                // pair as set, as `PyErr_NormalizeException` would leave it.
                Err(_) => (to_c(&ty), to_c(&value), std::ptr::null_mut()),
            },
            None => (
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
        };
        // SAFETY: out-pointers are valid when non-null (C contract).
        unsafe {
            for (slot, ptr) in [(ty, t), (value, v), (tb, trace)] {
                if !slot.is_null() {
                    *slot = ptr;
                }
            }
        }
    });
}

/// Steals the three references (any may be null).
pub(super) extern "C" fn py_err_restore(ty: *mut Head, value: *mut Head, tb: *mut Head) {
    entry((), || {
        match (from_c(ty), from_c(value)) {
            (Some(t), v) => set(t, v.unwrap_or_else(Value::none)),
            (None, _) => clear(),
        }
        // SAFETY: the caller handed over one reference to each.
        unsafe {
            decref(ty);
            decref(value);
            decref(tb);
        }
    });
}

pub(super) extern "C" fn py_err_normalize_exception(
    ty: *mut *mut Head,
    value: *mut *mut Head,
    _tb: *mut *mut Head,
) {
    entry_interp((), |interp| {
        // SAFETY: C passes valid in/out pointers.
        let (t, v) = unsafe { (from_c(*ty), from_c(*value)) };
        let Some(t) = t else { return };
        match instantiate(interp, t, v.unwrap_or_else(Value::none)) {
            Ok(exc) => {
                let class = to_c(&value_class(&exc));
                let instance = to_c(&exc);
                // SAFETY: replaces the caller's owned references with new ones.
                unsafe {
                    decref(*ty);
                    decref(*value);
                    *ty = class;
                    *value = instance;
                }
            }
            Err(err) => set_pyerror(interp, err),
        }
    });
}

// ── PyErr_NewException / unraisable / warn / print ───────────────────────────

/// `PyErr_NewExceptionWithDoc`: `type(<name after the last dot>, bases,
/// {"__module__": ..., "__doc__": ..., **dict})`.
pub(super) extern "C" fn py_err_new_exception_with_doc(
    name: *const c_char,
    doc: *const c_char,
    base: *mut Head,
    dict: *mut Head,
) -> *mut Head {
    run(std::ptr::null_mut(), |interp| {
        // SAFETY: C passes a NUL-terminated `name`; `doc` is NULL or NUL-terminated.
        let name = unsafe { lossy(name) };
        let (module, class_name) = name.rsplit_once('.').ok_or_else(|| {
            PyError::named(
                "SystemError",
                "PyErr_NewException: name must be module.class",
            )
        })?;
        let base = if base.is_null() {
            crate::interpreter::lookup_exc_class("Exception").map(Value::py_class)
        } else {
            Some(arg(base)?)
        };
        let bases = match base {
            Some(b) if matches!(b.kind(), ValueKind::Tuple(_)) => b,
            Some(b) => Value::tuple(vec![b]),
            None => return Err(PyError::named("SystemError", "Exception is not defined")),
        };
        let mut namespace = if dict.is_null() {
            PyDict::default()
        } else {
            typed(dict, Value::is_dict)?
                .dict_with(PyDict::clone)
                .unwrap_or_default()
        };
        let module_key = PyKey::str_from("__module__");
        if !namespace.contains_key(&module_key) {
            namespace.insert(module_key, Value::string(module));
        }
        if !doc.is_null() {
            // SAFETY: as above.
            namespace.insert(
                PyKey::str_from("__doc__"),
                Value::string(unsafe { lossy(doc) }),
            );
        }
        let class = call_builtin(
            interp,
            "type",
            &[Value::string(class_name), bases, Value::dict(namespace)],
        )?;
        Ok(to_c(&class))
    })
}

/// Reports the pending exception through `sys.unraisablehook` and clears it.
pub(super) extern "C" fn py_err_write_unraisable(obj: *mut Head) {
    run((), |interp| {
        if !is_set() {
            return Ok(());
        }
        let err = take_pyerror(interp);
        let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
        interp.report_unraisable(err, &frames, None, from_c(obj).unwrap_or_else(Value::none));
        Ok(())
    });
}

/// `warnings.warn(message, category, stacklevel)`; -1 if the warning became an
/// exception.
pub(super) extern "C" fn py_err_warn_ex(
    category: *mut Head,
    message: *const c_char,
    stacklevel: isize,
) -> c_int {
    run(-1, |interp| {
        let category = if category.is_null() {
            crate::interpreter::lookup_exc_class("RuntimeWarning")
                .map_or_else(Value::none, Value::py_class)
        } else {
            arg(category)?
        };
        let warnings = interp.load_module("warnings")?;
        let warn = interp.get_attr(&warnings, "warn")?;
        // SAFETY: C passes a NUL-terminated message.
        let message = Value::string(unsafe { lossy(message) });
        call(
            interp,
            warn,
            &[message, category, Value::int(stacklevel as i64)],
        )?;
        Ok(0)
    })
}

/// `PyErr_PrintEx`: hands the pending exception to `sys.excepthook` and clears
/// it, also storing it in `sys.last_*` when `set_sys_last_vars` is non-zero.
// shortcut: a `SystemExit` is printed like any other exception instead of
// ending the process, and a failing `sys.excepthook` is ignored; upgrade when
// an extension relies on `PyErr_Print` to exit.
pub(super) extern "C" fn py_err_print_ex(set_sys_last_vars: c_int) {
    run((), |interp| {
        if !is_set() {
            return Ok(());
        }
        let err = take_pyerror(interp);
        let exc = interp.materialize_pyerror(err)?;
        let class = value_class(&exc);
        let traceback = interp.get_attr(&exc, "__traceback__")?;
        let sys = interp.load_module("sys")?;
        if set_sys_last_vars != 0 {
            for (name, value) in [
                ("last_type", class.clone()),
                ("last_value", exc.clone()),
                ("last_traceback", traceback.clone()),
            ] {
                interp.assign_attr(sys.clone(), name, value)?;
            }
        }
        let hook = interp.get_attr(&sys, "excepthook")?;
        let _ = call(interp, hook, &[class, exc, traceback]);
        Ok(())
    });
}

/// `PyTraceBack_Print`: the header and the entries of `tb`, written to `file`.
pub(super) extern "C" fn py_traceback_print(tb: *mut Head, file: *mut Head) -> c_int {
    run(-1, |interp| {
        let (tb, file) = (arg(tb)?, arg(file)?);
        if value_type_name_str(&tb) != "traceback" {
            return Err(PyError::named(
                "SystemError",
                "bad argument to internal function",
            ));
        }
        let header = Value::string("Traceback (most recent call last):\n");
        call_method(interp, &file, "write", &[header])?;
        let module = interp.load_module("traceback")?;
        call_method_kw(interp, &module, "print_tb", &[tb], &[("file", file)])?;
        Ok(0)
    })
}

// ── PyException_* ────────────────────────────────────────────────────────────

/// A new reference to `exc.<name>`, NULL (no error) when it is `None`.
fn exception_attr(exc: *mut Head, name: &str) -> *mut Head {
    run(std::ptr::null_mut(), |interp| {
        let value = interp.get_attr(&arg(exc)?, name)?;
        Ok(if value.is_none() {
            std::ptr::null_mut()
        } else {
            to_c(&value)
        })
    })
}

pub(super) extern "C" fn py_exception_get_cause(exc: *mut Head) -> *mut Head {
    exception_attr(exc, "__cause__")
}

pub(super) extern "C" fn py_exception_get_traceback(exc: *mut Head) -> *mut Head {
    exception_attr(exc, "__traceback__")
}

/// Steals the reference to `cause` (NULL clears the cause) and, as CPython
/// does, suppresses the implicit context.
pub(super) extern "C" fn py_exception_set_cause(exc: *mut Head, cause: *mut Head) {
    entry((), || {
        run((), |interp| {
            let exc = arg(exc)?;
            let cause = if cause.is_null() {
                Value::none()
            } else {
                arg(cause)?
            };
            interp.assign_attr(exc.clone(), "__cause__", cause)?;
            interp.assign_attr(exc, "__suppress_context__", Value::bool_(true))?;
            Ok(())
        });
        // SAFETY: the caller handed over one reference to `cause`.
        unsafe { decref(cause) };
    });
}

/// Does *not* steal `tb`; `None` clears the traceback.
pub(super) extern "C" fn py_exception_set_traceback(exc: *mut Head, tb: *mut Head) -> c_int {
    run(-1, |interp| {
        interp.assign_attr(arg(exc)?, "__traceback__", arg(tb)?)?;
        Ok(0)
    })
}
