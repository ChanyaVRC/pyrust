//! `pickle.PickleBuffer` (CPython's `Objects/picklebufobject.c`): a wrapper
//! around an object exporting the buffer protocol, which protocol 5 may
//! serialize out-of-band.
//!
//! The wrapper keeps the exporter itself (an inner `PickleBuffer` is
//! unwrapped to its exporter, as `PyObject_GetBuffer` re-exports the same
//! view) and whether the view is read-only; `release()` drops it.

use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{Clinic, bind, no_args, one_arg};
use super::support::{call, call_method, type_error, value_error};

/// The native state of one `PickleBuffer`.
pub(crate) struct BufferState {
    /// The exporting object; `None` once released.
    base: Option<Value>,
    /// Whether the exported view is read-only.
    readonly: bool,
}

fn released() -> PyError {
    value_error("operation forbidden on released PickleBuffer object")
}

/// The exporter and read-only flag of a `PickleBuffer` value, `None` when
/// `value` is not one.  A released buffer yields `Some(Err(..))`.
pub(crate) fn buffer_parts(value: &Value) -> Option<Result<(Value, bool)>> {
    try_with_native_state::<BufferState, _>(value, |state| match &state.base {
        Some(base) => Ok((base.clone(), state.readonly)),
        None => Err(released()),
    })
}

/// Whether `value` is a `PickleBuffer`.
pub(crate) fn is_pickle_buffer(value: &Value) -> bool {
    try_with_native_state::<BufferState, _>(value, |_| ()).is_some()
}

/// `memoryview(obj)`.
pub(crate) fn memoryview(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    call(
        interp,
        &Value::builtin_function("memoryview"),
        std::slice::from_ref(obj),
    )
}

/// The contiguous bytes of a buffer exporter (zero-copy for `bytes`).
pub(crate) fn exporter_bytes(
    interp: &mut Interpreter,
    base: &Value,
) -> Result<std::rc::Rc<Vec<u8>>> {
    if let ValueKind::Bytes(data) = base.kind() {
        return Ok(std::rc::Rc::clone(data));
    }
    if let Some(data) = pyrust_builtins::bytearray::as_bytearray_snapshot(base) {
        return Ok(std::rc::Rc::new(data));
    }
    let view = memoryview(interp, base)?;
    let data = call_method(interp, &view, "tobytes", &[])?;
    match data.kind() {
        ValueKind::Bytes(data) => Ok(std::rc::Rc::clone(data)),
        _ => Err(type_error("memoryview.tobytes() did not return bytes")),
    }
}

/// Whether the buffer of `base` is contiguous.
pub(crate) fn exporter_is_contiguous(interp: &mut Interpreter, base: &Value) -> Result<bool> {
    if matches!(base.kind(), ValueKind::Bytes(_))
        || pyrust_builtins::bytearray::as_bytearray_rc(base).is_some()
    {
        return Ok(true);
    }
    let view = memoryview(interp, base)?;
    let contiguous = interp.get_attr(&view, "contiguous")?;
    interp.truthy_value(&contiguous)
}

/// `PickleBuffer.__init__(self, buffer, /)`.
pub(crate) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "PickleBuffer",
        params: &["buffer"],
        posonly: 1,
        minpos: 1,
        maxpos: 1,
    };
    let Some((this, rest)) = args.split_first() else {
        return Err(type_error(
            "descriptor '__init__' of 'pickle.PickleBuffer' object needs an argument",
        ));
    };
    let mut slots = bind(&SIG, rest)?;
    let buffer = slots[0].take().unwrap_or_else(Value::none);
    let (base, readonly) = match buffer_parts(&buffer) {
        Some(parts) => parts?,
        None => {
            let readonly = exporter_readonly(interp, &buffer)?;
            (buffer, readonly)
        }
    };
    set_native_state(
        &this.value,
        BufferState {
            base: Some(base),
            readonly,
        },
    )?;
    Ok(Value::none())
}

/// Acquire a view of `obj` (`PyObject_GetBuffer`) and report whether it is
/// read-only.
fn exporter_readonly(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    match obj.kind() {
        ValueKind::Bytes(_) => return Ok(true),
        _ if pyrust_builtins::bytearray::as_bytearray_rc(obj).is_some() => return Ok(false),
        _ => {}
    }
    let view = match crate::builtin_modules::bz2::support::try_except(interp, "TypeError", |i| {
        memoryview(i, obj)
    })? {
        Ok(view) => view,
        Err(_) => {
            return Err(type_error(format!(
                "a bytes-like object is required, not '{}'",
                crate::interpreter::value_type_name_str(obj)
            )));
        }
    };
    let readonly = interp.get_attr(&view, "readonly")?;
    interp.truthy_value(&readonly)
}

/// `PickleBuffer.raw()`: a 1-D byte `memoryview` of the buffer.
pub(crate) fn raw(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = no_args(args, "PickleBuffer.raw")?;
    let (base, _) = buffer_parts(this).ok_or_else(|| receiver_error("raw", this))??;
    if !exporter_is_contiguous(interp, &base)? {
        return Err(PyError::named(
            "BufferError",
            "cannot extract raw buffer from non-contiguous buffer",
        ));
    }
    let view = memoryview(interp, &base)?;
    let format = interp.get_attr(&view, "format")?;
    let ndim = interp.get_attr(&view, "ndim")?;
    if format.as_str() == Some("B") && ndim.as_int() == Some(1) {
        return Ok(view);
    }
    call_method(interp, &view, "cast", &[Value::string("B")])
}

/// `PickleBuffer.release()`.
pub(crate) fn release(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = no_args(args, "PickleBuffer.release")?;
    if !is_pickle_buffer(this) {
        return Err(receiver_error("release", this));
    }
    crate::builtin_modules::macros::native_state::with_native_state_mut(
        this,
        "pickle.PickleBuffer",
        |state: &mut BufferState| {
            state.base = None;
            Ok(())
        },
    )?;
    Ok(Value::none())
}

/// `PickleBuffer.__buffer__(flags)`: the buffer protocol export.
pub(crate) fn buffer(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _flags) = one_arg(args, "PickleBuffer.__buffer__")?;
    let (base, _) = buffer_parts(this).ok_or_else(|| receiver_error("__buffer__", this))??;
    memoryview(interp, &base)
}

/// `PickleBuffer.__release_buffer__(view)`.
pub(crate) fn release_buffer(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (_this, view) = one_arg(args, "PickleBuffer.__release_buffer__")?;
    if crate::builtin_modules::bz2::support::hasattr(interp, view, "release")? {
        call_method(interp, view, "release", &[])?;
    }
    Ok(Value::none())
}

/// `PickleBuffer.__reduce_ex__` / `__reduce__`: the C type has no pickle
/// support of its own (`cannot pickle 'pickle.PickleBuffer' object`).
pub(crate) fn reduce(args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = args;
    Err(type_error("cannot pickle 'pickle.PickleBuffer' object"))
}

fn receiver_error(name: &str, this: &Value) -> PyError {
    type_error(format!(
        "descriptor '{name}' for 'pickle.PickleBuffer' objects doesn't apply to a '{}' object",
        crate::interpreter::value_type_name_str(this)
    ))
}
