//! Interpreter plumbing shared by the native `bz2` port: the per-interpreter
//! module state, call helpers, CPython's argument conversions for the
//! `io` C methods `Lib/bz2.py` delegates to, and the `io` exceptions.
//!
//! The `pub(crate)` helpers are not `bz2`-specific: the native `gzip` port
//! (`bodies/gzip/`) wraps a file object the same way and shares them.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str};
use crate::value::{PyClass, PyModule, PyToPrimitive, Value, ValueKind};

pub(crate) type ClassRc = Rc<RefCell<PyClass>>;

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// What the native functions of the most recently imported `bz2` module
/// share: its namespace (the source's module globals) and the hidden
/// `TextIOWrapper` class `bz2.open` wraps text-mode files in.
pub(super) struct State {
    pub(super) module: Rc<RefCell<PyModule>>,
    pub(super) text_wrapper: ClassRc,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own; `bz2.open` reads
//     `BZ2File` and `BZ2File()` reads `_builtin_open` from the module
//     namespace at call time (as the source does), and `bz2.open` needs the
//     hidden text wrapper class, which is not reachable from the module.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) fn install_state(state: State) {
    STATE.with(|slot| *slot.borrow_mut() = Some(state));
}

/// A global of the `bz2` module, read at call time like the source does.
pub(super) fn global(name: &str) -> Result<Value> {
    STATE
        .with(|slot| {
            slot.borrow()
                .as_ref()
                .and_then(|state| state.module.borrow().get_attr_value(name))
        })
        .ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

pub(super) fn text_wrapper_class() -> Result<ClassRc> {
    STATE
        .with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|state| Rc::clone(&state.text_wrapper))
        })
        .ok_or_else(|| PyError::runtime("bz2: module state is not initialised".into()))
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub(crate) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(crate) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

/// `ValueError("I/O operation on closed file")` (`_compression.BaseStream`).
pub(crate) fn closed_error() -> PyError {
    value_error("I/O operation on closed file")
}

/// `ValueError("I/O operation on closed file.")` (the C `io` classes).
pub(crate) fn io_closed_error() -> PyError {
    value_error("I/O operation on closed file.")
}

/// `raise io.UnsupportedOperation(msg)`.
pub(crate) fn unsupported(interp: &mut Interpreter, msg: &str) -> PyError {
    match lookup_exc_class("io.UnsupportedOperation") {
        Some(class) => match call(interp, Value::py_class(class), &[Value::string(msg)]) {
            Ok(exc) => PyError::raised(exc),
            Err(err) => err,
        },
        None => PyError::named("OSError", msg.to_string()),
    }
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

pub(crate) fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    expanded.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some((*name).to_string()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &expanded)
}

pub(crate) fn call(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    call_kw(interp, callee, pos, &[])
}

/// `target.name(*pos)`.
pub(crate) fn method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call(interp, callee, pos)
}

/// `getattr(obj, name)`, or `None` when the lookup raises `AttributeError`.
pub(crate) fn getattr_opt(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
) -> Result<Option<Value>> {
    match try_except(interp, "AttributeError", |interp| {
        interp.get_attr(obj, name)
    })? {
        Ok(value) => Ok(Some(value)),
        Err(_) => Ok(None),
    }
}

/// `try: f() except <builtin exception name>:` — `Ok(Err(error))` when the
/// raised exception matches.  A handled exception's captured traceback
/// frames are dropped, as leaving an `except` clause does.
pub(crate) fn try_except<T>(
    interp: &mut Interpreter,
    name: &str,
    f: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, PyError>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match f(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    if !is_exception(interp, &error, name) {
        return Err(error);
    }
    pyrust_core::reset_captured_error_frames();
    for frame in saved.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
    Ok(Err(error))
}

/// `hasattr(obj, name)`.
pub(crate) fn hasattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    Ok(getattr_opt(interp, obj, name)?.is_some())
}

/// Run `f`, discarding any error it raises (a finalizer's `close()`, a probe
/// call): the traceback frames the error captured are dropped and the frames
/// captured before the call are restored, so an exception that is already
/// propagating keeps its traceback.
pub(crate) fn swallow<T>(f: impl FnOnce() -> Result<T>) -> Option<T> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    match f() {
        Ok(value) => Some(value),
        Err(_) => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().flatten().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            None
        }
    }
}

/// Whether `err` is an instance of the builtin exception class `name`.
pub(crate) fn is_exception(interp: &mut Interpreter, err: &PyError, name: &str) -> bool {
    let Some(class) = lookup_exc_class(name) else {
        return false;
    };
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return false;
    };
    let ValueKind::PyInstance(instance) = exc.kind() else {
        return false;
    };
    let exc_class = Rc::clone(&instance.borrow().class);
    crate::interpreter::class_is_subclass_of(&exc_class, &class)
}

pub(crate) fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    interp.truthy_value(value)
}

/// `a < b` / `a <= b` through the full comparison protocol.
pub(crate) fn compare(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<bool> {
    let result = interp.eval_binary(a.clone(), op, b.clone())?;
    truthy(interp, &result)
}

/// `repr(value)`.
pub(crate) fn repr_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    crate::interpreter::render_value_repr(interp, value)
}

/// The text of an exact `str` or a `str` subclass instance.
pub(crate) fn str_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    crate::interpreter::builtin_data_backing(value)
        .and_then(|backing| backing.as_str().map(str::to_string))
}

/// Whether `value` is an `int` (or subclass) instance.
pub(crate) fn is_int(value: &Value) -> bool {
    match value.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => true,
        _ => crate::interpreter::builtin_data_backing(value).is_some_and(|backing| {
            matches!(
                backing.kind(),
                ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
            )
        }),
    }
}

/// An `int` value as `i64`, `None` when it does not fit.
pub(crate) fn int_i64(value: &Value) -> Option<i64> {
    let backing;
    let value = match value.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => value,
        _ => {
            backing = crate::interpreter::builtin_data_backing(value)?;
            &backing
        }
    };
    match value.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        ValueKind::BigInt(n) => n.to_i64(),
        _ => None,
    }
}

/// `PyNumber_Index(value)` (`TypeError` for non-integers).
pub(crate) fn index_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            value_type_name_str(v)
        ))
    })
}

/// `PyNumber_AsSsize_t(PyNumber_Index(value), PyExc_OverflowError)`.
pub(crate) fn ssize_of(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let index = index_of(interp, value)?;
    int_i64(&index).ok_or_else(|| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t",
        )
    })
}

/// `_Py_convert_optional_to_ssize_t`: `None` is `-1`, integers go through
/// `__index__`, anything else is a `TypeError`.
pub(crate) fn optional_ssize(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    if value.is_none() {
        return Ok(-1);
    }
    let has_index = is_int(value)
        || match value.kind() {
            ValueKind::PyInstance(instance) => {
                let class = Rc::clone(&instance.borrow().class);
                crate::interpreter::lookup_class_attr(&class, "__index__").is_some()
            }
            _ => false,
        };
    if !has_index {
        return Err(type_error(format!(
            "argument should be integer or None, not '{}'",
            value_type_name_str(value)
        )));
    }
    ssize_of(interp, value)
}

/// The bytes of a bytes-like `value` (`None` reads as `b""`), for the
/// results of `fp.read()` and friends.
pub(crate) fn read_result(interp: &mut Interpreter, value: &Value) -> Result<Vec<u8>> {
    if value.is_none() {
        return Ok(Vec::new());
    }
    if let ValueKind::Bytes(bytes) = value.kind() {
        return Ok(bytes.as_slice().to_vec());
    }
    crate::builtin_modules::_bz2::buffer_arg(interp, value).map(|b| b.into_owned())
}

/// `isinstance(filename, (str, bytes, os.PathLike))`.
pub(crate) fn is_path_like(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    match value.kind() {
        ValueKind::Str(_) | ValueKind::Bytes(_) => Ok(true),
        ValueKind::None | ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::Float(_) => Ok(false),
        ValueKind::PyInstance(instance) => {
            if crate::interpreter::builtin_data_backing(value)
                .is_some_and(|b| matches!(b.kind(), ValueKind::Str(_) | ValueKind::Bytes(_)))
            {
                return Ok(true);
            }
            let class = Rc::clone(&instance.borrow().class);
            Ok(crate::interpreter::lookup_class_attr(&class, "__fspath__").is_some())
        }
        _ => {
            let ty = call(
                interp,
                Value::builtin_function("type"),
                std::slice::from_ref(value),
            )?;
            hasattr(interp, &ty, "__fspath__")
        }
    }
}

/// A writable byte view of `target` (`Py_buffer` with `"w*"`), as a flat
/// `memoryview` of format `'B'`, plus its length.
pub(crate) fn writable_view(
    interp: &mut Interpreter,
    target: &Value,
    fname: &str,
) -> Result<(Value, usize)> {
    let not_writable = || {
        type_error(format!(
            "{fname}() argument must be read-write bytes-like object, not {}",
            value_type_name_str(target)
        ))
    };
    if matches!(
        target.kind(),
        ValueKind::Bytes(_)
            | ValueKind::Str(_)
            | ValueKind::None
            | ValueKind::Int(_)
            | ValueKind::Bool(_)
            | ValueKind::Float(_)
    ) {
        return Err(not_writable());
    }
    let Some(view) = swallow(|| {
        call(
            interp,
            Value::builtin_function("memoryview"),
            std::slice::from_ref(target),
        )
    }) else {
        return Err(not_writable());
    };
    let readonly = interp.get_attr(&view, "readonly")?;
    if truthy(interp, &readonly)? {
        return Err(not_writable());
    }
    let flat = method(interp, &view, "cast", &[Value::string("B")])?;
    let len = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(&flat),
    )?;
    let len = int_i64(&len)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    Ok((flat, len))
}

/// `view[:len(data)] = data`.
pub(crate) fn fill_view(interp: &mut Interpreter, view: &Value, data: Vec<u8>) -> Result<()> {
    let n = data.len() as i64;
    let slice = call(
        interp,
        Value::builtin_function("slice"),
        &[Value::int(0), Value::int(n)],
    )?;
    crate::builtin_modules::operator::setitem_value(
        interp,
        view.clone(),
        slice,
        Value::bytes(data),
    )?;
    if let Some(release) = getattr_opt(interp, view, "release")? {
        call(interp, release, &[])?;
    }
    Ok(())
}

/// Whether `whence` is one `BufferedReader.seek` accepts (`SEEK_DATA` /
/// `SEEK_HOLE` exist on POSIX systems).
pub(crate) fn whence_supported(whence: i64) -> bool {
    (0..=2).contains(&whence) || (cfg!(unix) && (whence == 3 || whence == 4))
}
