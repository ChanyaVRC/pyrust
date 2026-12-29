//! `PyEval_SaveThread` / `PyEval_RestoreThread`, `PyGILState_*` and
//! `PyInterpreterState_*`.
//!
//! Between save and restore the thread has no interpreter (`lend::entry`
//! refuses every other C-API call), so an extension cannot race on reference
//! counts it no longer owns.
#![cfg(feature = "capi")]

use std::ffi::{c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;

use super::errors::set_named;
use super::lend::{entry, fatal, is_active, restore_thread, save_thread};

const PY_GILSTATE_LOCKED: c_int = 0;
const PY_GILSTATE_UNLOCKED: c_int = 1;

/// Addresses handed out as the opaque `PyThreadState *` / `PyInterpreterState *`:
/// extensions only pass them back.
static TOKENS: [u8; 2] = [0; 2];

fn thread_token() -> *mut c_void {
    (&raw const TOKENS[0]).cast_mut().cast()
}

fn interpreter_token() -> *mut c_void {
    (&raw const TOKENS[1]).cast_mut().cast()
}

/// Panic-safe body of the entries that must run while the GIL is released
/// (so they cannot use `lend::entry`): a panic here is fatal.
fn unlocked<R>(f: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(f))
        .unwrap_or_else(|_| fatal("internal error in the PyRust C-API"))
}

pub(super) extern "C" fn eval_save_thread() -> *mut c_void {
    entry(null_mut(), || {
        if !save_thread() {
            fatal("PyEval_SaveThread: the GIL is not held by a PyRust thread");
        }
        thread_token()
    })
}

pub(super) extern "C" fn eval_restore_thread(_state: *mut c_void) {
    unlocked(|| {
        if !restore_thread() {
            fatal("PyEval_RestoreThread called without a matching PyEval_SaveThread");
        }
    })
}

/// shortcut: only a thread PyRust runs Python on can ensure the GIL (inside a
/// call, or after `PyEval_SaveThread`); an OS thread an extension started has
/// no interpreter to attach, so it is fatal. Upgrade when an extension needs it.
pub(super) extern "C" fn gilstate_ensure() -> c_int {
    unlocked(|| {
        if is_active() {
            PY_GILSTATE_LOCKED
        } else if restore_thread() {
            PY_GILSTATE_UNLOCKED
        } else {
            fatal("PyGILState_Ensure called from a thread PyRust does not run Python on")
        }
    })
}

pub(super) extern "C" fn gilstate_release(state: c_int) {
    unlocked(|| {
        if state == PY_GILSTATE_UNLOCKED && !save_thread() {
            fatal("PyGILState_Release without a matching PyGILState_Ensure");
        }
    })
}

pub(super) extern "C" fn interpreter_state_get() -> *mut c_void {
    entry(null_mut(), interpreter_token)
}

/// PyRust has only the main interpreter, whose id is `0`.
pub(super) extern "C" fn interpreter_state_get_id(interp: *mut c_void) -> i64 {
    entry(-1, || {
        if interp == interpreter_token() {
            return 0;
        }
        set_named("RuntimeError", "no interpreter provided");
        -1
    })
}
