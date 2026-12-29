//! Closure-scoped lending of the running `&mut Interpreter` to C callbacks.
//!
//! (a) Why `thread_local!`: a C library invokes its callbacks synchronously on
//!     the OS thread that called into it, so "which interpreter is driving this
//!     call" is a per-OS-thread fact.
//! (b) Multi-interpreter / multi-threaded impact: each OS thread sees only the
//!     interpreter it is itself running; a callback that releases the GIL
//!     cannot observe another thread's pointer.

use std::cell::Cell;

use crate::interpreter::Interpreter;

thread_local! {
    static ACTIVE_INTERP: Cell<*mut Interpreter> = const { Cell::new(std::ptr::null_mut()) };
}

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
    f()
}

/// Panic-safe body of every `extern "C"` host vtable entry: a panic becomes a
/// pending `SystemError` and `fail` (the entry's error sentinel) is returned.
#[cfg(feature = "capi")]
pub(crate) fn entry<R>(fail: R, f: impl FnOnce() -> R) -> R {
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
