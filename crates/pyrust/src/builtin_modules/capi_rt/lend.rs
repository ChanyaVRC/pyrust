//! Closure-scoped lending of the running `&mut Interpreter` to C callbacks.
//!
//! (a) Why `thread_local!`: a C library invokes its callbacks synchronously on
//!     the OS thread that called into it, so "which interpreter is driving this
//!     call" is a per-OS-thread fact.
//! (b) Multi-interpreter / multi-threaded impact: each OS thread sees only the
//!     interpreter it is itself running; a callback that releases the GIL
//!     cannot observe another thread's pointer.

use std::cell::Cell;
#[cfg(feature = "capi")]
use std::cell::RefCell;

use crate::interpreter::Interpreter;
#[cfg(feature = "capi")]
use crate::interpreter::SavedGil;

thread_local! {
    static ACTIVE_INTERP: Cell<*mut Interpreter> = const { Cell::new(std::ptr::null_mut()) };
    /// One entry per `PyEval_SaveThread` of this thread that was not restored
    /// yet: the interpreter that was lent, the released GIL and the pending
    /// C-API exception (per thread in CPython, shared here while the GIL is held).
    #[cfg(feature = "capi")]
    static SAVED: RefCell<Vec<SavedFrame>> = const { RefCell::new(Vec::new()) };
}

#[cfg(feature = "capi")]
type SavedFrame = (
    *mut Interpreter,
    Option<SavedGil>,
    super::errors::SavedState,
);

/// Restores the previously lent pointer on drop, so unwinding out of `f` in
/// [`lend`] cannot leave a dangling pointer published.
struct Restore(*mut Interpreter);

impl Drop for Restore {
    fn drop(&mut self) {
        ACTIVE_INTERP.with(|c| c.set(self.0));
    }
}

/// Run `f` (a call into C that may call back into Python) with `interp`
/// reachable from those callbacks through [`with_active_interp`].
///
/// `f` cannot capture `interp` (it is mutably borrowed for the whole call), so
/// during `f` the only path to the interpreter is the lent pointer.
pub(crate) fn lend<R>(interp: &mut Interpreter, f: impl FnOnce() -> R) -> R {
    let prev = ACTIVE_INTERP.with(|c| c.replace(interp as *mut Interpreter));
    let _restore = Restore(prev);
    // C objects whose Rust wrapper died are released here, where C may run.
    #[cfg(feature = "capi")]
    super::heap::flush_pending();
    let result = f();
    #[cfg(feature = "capi")]
    super::heap::flush_pending();
    result
}

/// Whether this thread is between `PyEval_SaveThread` and `PyEval_RestoreThread`.
#[cfg(feature = "capi")]
fn gil_released() -> bool {
    SAVED.with(|s| !s.borrow().is_empty())
}

/// Prints a fatal diagnostic and aborts (CPython's `Py_FatalError`): the
/// caller broke a C-API contract that cannot be reported as an exception.
#[cfg(feature = "capi")]
pub(super) fn fatal(message: &str) -> ! {
    eprintln!("Fatal Python error: {message}");
    std::process::abort()
}

/// `PyEval_SaveThread`: releases the GIL and hides the interpreter from the
/// C-API until [`restore_thread`]. `false` outside a PyRust call.
#[cfg(feature = "capi")]
pub(super) fn save_thread() -> bool {
    let ptr = ACTIVE_INTERP.with(Cell::get);
    if ptr.is_null() {
        return false;
    }
    // Before the GIL goes: the pending exception is this thread's, not the next one's.
    let error = super::errors::take_saved_state();
    // SAFETY: as in `with_active_interp`: the `lend` frame owning the
    // `&mut Interpreter` is blocked in this C call on this thread.
    let saved = unsafe { (*ptr).save_gil() };
    ACTIVE_INTERP.with(|c| c.set(std::ptr::null_mut()));
    SAVED.with(|s| s.borrow_mut().push((ptr, saved, error)));
    true
}

/// `PyEval_RestoreThread`: re-acquires the GIL released by the latest
/// [`save_thread`] and lends its interpreter again. `false` if none is pending.
#[cfg(feature = "capi")]
pub(super) fn restore_thread() -> bool {
    let Some((ptr, saved, error)) = SAVED.with(|s| s.borrow_mut().pop()) else {
        return false;
    };
    let released = saved.is_some();
    drop(saved); // blocks until this thread owns the GIL again
    ACTIVE_INTERP.with(|c| c.set(ptr));
    super::errors::restore_saved_state(error);
    if released {
        with_active_interp(Interpreter::sync_vm_hooks_flags);
    }
    true
}

/// Whether the GIL is held by this thread inside a PyRust call.
#[cfg(feature = "capi")]
pub(super) fn is_active() -> bool {
    !ACTIVE_INTERP.with(Cell::get).is_null()
}

/// Panic-safe body of every `extern "C"` host vtable entry: a panic becomes a
/// pending `SystemError` and `fail` (the entry's error sentinel) is returned.
/// Calling one without the GIL (after `PyEval_SaveThread`) is fatal: it would
/// race on the interpreter's reference counts.
#[cfg(feature = "capi")]
pub(crate) fn entry<R>(fail: R, f: impl FnOnce() -> R) -> R {
    if gil_released() {
        fatal(
            "C-API function called without the GIL (between PyEval_SaveThread and PyEval_RestoreThread)",
        );
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| {
        super::errors::set_named("SystemError", "internal error in the PyRust C-API");
        fail
    })
}

/// [`entry`] for functions that need the interpreter lent to the running C call.
#[cfg(feature = "capi")]
pub(crate) fn entry_interp<R: Copy>(fail: R, f: impl FnOnce(&mut Interpreter) -> R) -> R {
    entry(fail, || {
        with_active_interp(f).unwrap_or_else(|| {
            super::errors::set_named("SystemError", "C-API call outside of a PyRust call");
            fail
        })
    })
}

/// Run `f` with the interpreter of the innermost enclosing [`lend`] scope on
/// this thread, or return `None` outside one.
pub(crate) fn with_active_interp<R>(f: impl FnOnce(&mut Interpreter) -> R) -> Option<R> {
    let ptr = ACTIVE_INTERP.with(Cell::get);
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `lend` published `ptr` from a live `&mut Interpreter` whose
    // borrow is held by the `lend` frame, which is blocked inside `f` (the C
    // call) on this thread, and `ptr` is cleared again before that borrow
    // ends. No other `&mut` to the interpreter is in use while the C code runs,
    // so this reborrow is the only live access.
    Some(f(unsafe { &mut *ptr }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active() -> *mut Interpreter {
        ACTIVE_INTERP.with(Cell::get)
    }

    #[test]
    fn unset_outside_lend() {
        assert!(with_active_interp(|_| ()).is_none());
    }

    #[test]
    fn nested_lend_restores_in_lifo_order() {
        let mut outer = Interpreter::default();
        let mut inner = Interpreter::default();
        let (outer_ptr, inner_ptr) = (&mut outer as *mut Interpreter, &mut inner as *mut _);
        lend(&mut outer, || {
            assert_eq!(active(), outer_ptr);
            lend(&mut inner, || assert_eq!(active(), inner_ptr));
            assert_eq!(active(), outer_ptr);
        });
        assert!(active().is_null());
    }

    /// A panic inside an `extern "C"` entry must neither unwind into C nor
    /// abort: it comes back as the error sentinel with a `SystemError` pending.
    #[cfg(feature = "capi")]
    #[test]
    fn entry_turns_a_panic_into_a_pending_system_error() {
        use crate::builtin_modules::capi_rt::errors;
        errors::clear();
        assert_eq!(entry(-7, || 3), 3);
        assert!(!errors::is_set());

        assert_eq!(entry(-7, || -> i32 { panic!("boom") }), -7);
        assert!(errors::is_set());
        let mut interp = Interpreter::default();
        let err = errors::take_pyerror(&mut interp);
        let exc = interp.materialize_pyerror(err).unwrap();
        assert_eq!(
            crate::interpreter::value_type_name_str(&exc).to_string(),
            "SystemError"
        );
        assert!(!errors::is_set());
    }

    /// Between save and restore the interpreter is invisible to the C-API.
    #[cfg(feature = "capi")]
    #[test]
    fn save_thread_hides_the_interpreter_until_restore() {
        assert!(!save_thread(), "nothing is lent outside `lend`");
        assert!(!restore_thread());
        let mut interp = Interpreter::default();
        let ptr = &mut interp as *mut Interpreter;
        lend(&mut interp, || {
            assert!(save_thread());
            assert!(gil_released() && active().is_null());
            assert!(with_active_interp(|_| ()).is_none());
            assert!(restore_thread());
            assert!(!gil_released() && active() == ptr);
            assert!(!restore_thread());
        });
    }

    #[test]
    fn restores_after_panic() {
        let mut interp = Interpreter::default();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lend(&mut interp, || panic!("boom"));
        }));
        assert!(caught.is_err());
        assert!(active().is_null());
    }
}
