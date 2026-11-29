//! Interpreter plumbing of the native `lzma` port: the per-interpreter module
//! state and the module globals the source reads at call time.  The generic
//! call / conversion helpers are the `bz2` port's (`bz2/support.rs`),
//! re-exported here.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value};

pub(super) use crate::builtin_modules::bz2::support::{
    ClassRc, call, call_kw, closed_error, compare, fill_view, hasattr, index_of, int_i64,
    io_closed_error, is_int, is_path_like, method, optional_ssize, repr_of, ssize_of, str_text,
    swallow, truthy, type_error, unsupported, value_error, whence_supported, writable_view,
};

/// What the native functions of the most recently imported `lzma` module
/// share: its namespace (the source's module globals) and, once text mode
/// is first used, the `_io.TextIOWrapper` class `lzma.open` wraps files in.
struct State {
    module: Rc<RefCell<PyModule>>,
    text_wrapper: Option<ClassRc>,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own; `lzma.open` reads
//     `LZMAFile` and `LZMAFile()` reads `builtins` from the module namespace
//     at call time (as the source does).  The text wrapper class is not
//     reachable from the module, so it is cached here.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) fn install_state(module: Rc<RefCell<PyModule>>) {
    STATE.with(|slot| {
        *slot.borrow_mut() = Some(State {
            module,
            text_wrapper: None,
        });
    });
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(f)
            .ok_or_else(|| PyError::runtime("lzma: module state is not initialised".into()))
    })
}

/// A global of the `lzma` module, read at call time like the source does.
pub(super) fn global(name: &str) -> Result<Value> {
    with_state(|state| state.module.borrow().get_attr_value(name))?
        .ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// The `_io.TextIOWrapper` class (the `bz2/text.rs` port of `textio.c`).
pub(super) fn text_wrapper_class(interp: &mut Interpreter) -> Result<ClassRc> {
    if let Some(class) = with_state(|state| state.text_wrapper.clone())? {
        return Ok(class);
    }
    let class = crate::builtin_modules::bz2::detached_text_io_wrapper_class(interp)?;
    with_state(|state| state.text_wrapper = Some(Rc::clone(&class)))?;
    Ok(class)
}
