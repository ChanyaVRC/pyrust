//! Interpreter plumbing of the native `gzip` port: the per-interpreter module
//! state, the module globals the source reads at call time, and the
//! exceptions it raises.  The generic call / conversion helpers are the
//! `bz2` port's (`bz2/support.rs`), re-exported here.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, lookup_exc_class};
use crate::value::{PyModule, Value};

pub(super) use crate::builtin_modules::bz2::support::{
    ClassRc, call, call_kw, closed_error, compare, fill_view, getattr_opt, hasattr, index_of,
    int_i64, io_closed_error, is_int, is_path_like, method, optional_ssize, read_result, repr_of,
    ssize_of, str_text, swallow, truthy, type_error, unsupported, value_error, whence_supported,
    writable_view,
};

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// What the native functions of the most recently imported `gzip` module
/// share: its namespace (the source's module globals) and, once text mode
/// is first used, the `_io.TextIOWrapper` class `gzip.open` wraps files in.
struct State {
    module: Rc<RefCell<PyModule>>,
    text_wrapper: Option<ClassRc>,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own; `gzip.open` reads
//     `GzipFile`, `GzipFile()` reads `builtins` / `os` / `zlib` / `struct`,
//     and the readers raise `BadGzipFile` from the module namespace at call
//     time (as the source does).  The text wrapper class is not reachable
//     from the module, so it is cached here.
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
            .ok_or_else(|| PyError::runtime("gzip: module state is not initialised".into()))
    })
}

/// A global of the `gzip` module, read at call time like the source does.
pub(super) fn global(name: &str) -> Result<Value> {
    with_state(|state| state.module.borrow().get_attr_value(name))?
        .ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `<module global>.<name>`, e.g. `zlib.compressobj`.
pub(super) fn global_attr(interp: &mut Interpreter, module: &str, name: &str) -> Result<Value> {
    let module = global(module)?;
    interp.get_attr(&module, name)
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

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// `raise <exception class>(*args)`.
fn raise_class(interp: &mut Interpreter, class: Value, args: &[Value]) -> PyError {
    match call(interp, class, args) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

/// `raise BadGzipFile(msg)` with the module's `BadGzipFile`.
pub(super) fn bad_gzip_file(interp: &mut Interpreter, msg: impl Into<String>) -> PyError {
    let msg = msg.into();
    match global("BadGzipFile") {
        Ok(class) => raise_class(interp, class, &[Value::string(msg)]),
        Err(err) => err,
    }
}

/// `raise EOFError("Compressed file ended before the end-of-stream marker
/// was reached")`.
pub(super) fn truncated_error() -> PyError {
    PyError::named(
        "EOFError",
        "Compressed file ended before the end-of-stream marker was reached",
    )
}

/// `import errno; raise OSError(errno.EBADF, msg)`.
pub(super) fn ebadf(interp: &mut Interpreter, msg: &str) -> PyError {
    let errno = match interp
        .load_module("errno")
        .and_then(|errno| interp.get_attr(&errno, "EBADF"))
    {
        Ok(errno) => errno,
        Err(err) => return err,
    };
    match lookup_exc_class("OSError") {
        Some(class) => raise_class(interp, Value::py_class(class), &[errno, Value::string(msg)]),
        None => PyError::named("OSError", msg.to_string()),
    }
}

/// A `zlib.error` for a message of the native inflater.
pub(super) fn zlib_error(interp: &mut Interpreter, msg: String) -> PyError {
    crate::builtin_modules::zlib::raise_zlib_error(interp, msg)
}

// ---------------------------------------------------------------------------
// struct
// ---------------------------------------------------------------------------

/// `struct.pack("<L", value)`: little-endian `u32`; anything else is
/// handed to `struct.pack` itself for its exact error.
pub(super) fn pack_u32(interp: &mut Interpreter, value: &Value) -> Result<Vec<u8>> {
    if let Some(n) = int_i64(value).filter(|_| is_int(value))
        && let Ok(n) = u32::try_from(n)
    {
        return Ok(n.to_le_bytes().to_vec());
    }
    let pack = global_attr(interp, "struct", "pack")?;
    let packed = call(interp, pack, &[Value::string("<L"), value.clone()])?;
    read_result(interp, &packed)
}
