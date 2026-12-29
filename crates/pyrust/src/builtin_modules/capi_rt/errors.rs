//! The C-API's "current exception" (`PyErr_*`) and its mapping to [`PyError`].
//!
//! State is the unnormalized `(type, value)` pair CPython keeps: an exception
//! class and whatever the extension passed as its value. It is turned into an
//! exception instance only when the error leaves C (`take_pyerror`).
#![cfg(feature = "capi")]

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char, c_int};

use super::bridge::{Head, decref, from_c, to_c};
use super::lend::{entry, entry_interp};
use crate::builtin_modules::bz2::support::call;
use crate::error::PyError;
use crate::interpreter::{Interpreter, value_class};
use crate::value::{Value, ValueKind};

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
    entry((), || {
        let taken = PENDING.with(|p| p.borrow_mut().take());
        clear();
        let (t, v) = match taken {
            Some(Pending { ty, value }) => (to_c(&ty), to_c(&value)),
            None => (std::ptr::null_mut(), std::ptr::null_mut()),
        };
        // SAFETY: out-pointers are valid when non-null (C contract).
        unsafe {
            for (slot, ptr) in [(ty, t), (value, v), (tb, std::ptr::null_mut())] {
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
