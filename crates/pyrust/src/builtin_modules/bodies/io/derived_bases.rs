//! The methods `io.RawIOBase`, `io.BufferedIOBase` and `io.TextIOBase` add
//! to `io.IOBase`: CPython 3.12.3's `_io._RawIOBase` (`iobase.c`),
//! `_io._BufferedIOBase` (`bufferedio.c`) and `_io._TextIOBase` (`textio.c`).
//!
//! The defaults delegate through the attribute protocol: `RawIOBase.read()`
//! calls `self.readinto()` / `self.readall()`, `BufferedIOBase.readinto()`
//! calls `self.read()`, so a subclass implementing only the primitive gets the
//! rest for free.

use crate::builtin_modules::bz2::support::{method, type_error, unsupported};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, error_type_name_str};
use crate::value::Value;

use super::iobase::{
    Base, Slot, as_ssize, bytes_of, c_int, clinic_args, fast_args, no_args, one_arg, receiver,
    retry_eintr, var_args,
};

/// `DEFAULT_BUFFER_SIZE`, the chunk size of `RawIOBase.readall()`.
const DEFAULT_BUFFER_SIZE: i64 = 8192;

// ── RawIOBase ────────────────────────────────────────────────────────────────

const RAW: Base = Base::Raw;

/// `RawIOBase.read(size=-1, /)`: `self.readall()` for a negative size, else
/// one `self.readinto()` call into a fresh `bytearray(size)`.
pub(super) fn raw_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, RAW, Slot::Method, "read")?;
    let values = fast_args(args, "_RawIOBase.read", "read", 1)?;
    let size = match values.first() {
        Some(value) => crate::builtin_modules::bz2::support::ssize_of(interp, value)?,
        None => -1,
    };
    if size < 0 {
        return method(interp, &this, "readall", &[]);
    }
    let len = usize::try_from(size).unwrap_or(usize::MAX);
    let mut zeroed: Vec<u8> = Vec::new();
    zeroed
        .try_reserve_exact(len)
        .map_err(|_| PyError::named("MemoryError", String::new()))?;
    zeroed.resize(len, 0);
    let buffer = pyrust_builtins::bytearray::bytearray(zeroed);
    let result = method(interp, &this, "readinto", std::slice::from_ref(&buffer))?;
    if result.is_none() {
        return Ok(result);
    }
    let n = as_ssize(interp, &result, "ValueError")?;
    if n < 0 {
        return Err(PyError::named(
            "SystemError",
            "Negative size passed to PyBytes_FromStringAndSize".to_string(),
        ));
    }
    let data = pyrust_builtins::bytearray::as_bytearray_snapshot(&buffer).unwrap_or_default();
    let n = usize::try_from(n).unwrap_or(usize::MAX).min(data.len());
    Ok(Value::bytes(data[..n].to_vec()))
}

/// `RawIOBase.readall()`: `self.read(DEFAULT_BUFFER_SIZE)` until EOF.
pub(super) fn raw_readall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, RAW, Slot::Method, "readall")?;
    no_args(args, "_RawIOBase.readall")?;
    let mut data: Vec<u8> = Vec::new();
    let mut chunks = 0usize;
    loop {
        let chunk = retry_eintr(interp, |interp| {
            method(interp, &this, "read", &[Value::int(DEFAULT_BUFFER_SIZE)])
        })?;
        if chunk.is_none() {
            if chunks == 0 {
                return Ok(chunk);
            }
            break;
        }
        let Some(chunk) = bytes_of(&chunk) else {
            return Err(type_error("read() should return bytes"));
        };
        if chunk.is_empty() {
            break;
        }
        chunks += 1;
        data.extend_from_slice(&chunk);
    }
    Ok(Value::bytes(data))
}

/// `RawIOBase.readinto(*args)` / `RawIOBase.write(*args)`: abstract.
pub(super) fn raw_not_implemented(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    receiver(args, RAW, Slot::Method, name)?;
    var_args(args, &format!("_RawIOBase.{name}"))?;
    Err(PyError::named("NotImplementedError", String::new()))
}

// ── BufferedIOBase / TextIOBase ──────────────────────────────────────────────

/// `detach()`: unsupported.
pub(super) fn detach(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    base: Base,
) -> Result<Value> {
    receiver(args, base, Slot::Method, "detach")?;
    clinic_args(args, "detach", 0, 0)?;
    Err(unsupported(interp, "detach"))
}

/// `read(size=-1, /)` / `read1(size=-1, /)` / `readline(size=-1, /)` with an
/// unused C `int` size: unsupported.
pub(super) fn sized_unsupported(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    base: Base,
    name: &str,
) -> Result<Value> {
    receiver(args, base, Slot::Method, name)?;
    let values = clinic_args(args, name, 0, 1)?;
    if let Some(size) = values.first() {
        c_int(interp, size)?;
    }
    Err(unsupported(interp, name))
}

/// `BufferedIOBase.write(b, /)`: unsupported.
pub(super) fn buffered_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    receiver(args, Base::Buffered, Slot::Method, "write")?;
    clinic_args(args, "write", 1, 1)?;
    Err(unsupported(interp, "write"))
}

/// `TextIOBase.write(s, /)`: unsupported once `s` is a `str`.
pub(super) fn text_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    receiver(args, Base::Text, Slot::Method, "write")?;
    let values = clinic_args(args, "write", 1, 1)?;
    if crate::builtin_modules::bz2::support::str_text(&values[0]).is_none() {
        return Err(type_error(format!(
            "write() argument 1 must be str, not {}",
            bad_argument_type(&values[0])
        )));
    }
    Err(unsupported(interp, "write"))
}

/// `BufferedIOBase.readinto(buffer, /)` / `readinto1(buffer, /)`: one
/// `self.read(len)` / `self.read1(len)` call copied into the writable buffer.
pub(super) fn buffered_readinto(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    readinto1: bool,
) -> Result<Value> {
    let name = if readinto1 { "readinto1" } else { "readinto" };
    let this = receiver(args, Base::Buffered, Slot::Method, name)?;
    let buffer = one_arg(args, &format!("_BufferedIOBase.{name}"))?;
    let target = crate::interpreter::acquire_writable_buffer(interp, &buffer)
        .map_err(|error| rw_buffer_error(error, &buffer, name))?;
    let requested = target.len;
    let read_name = if readinto1 { "read1" } else { "read" };
    let data = method(
        interp,
        &this,
        read_name,
        &[Value::int(i64::try_from(requested).unwrap_or(i64::MAX))],
    );
    let copied = data.and_then(|data| {
        let Some(bytes) = bytes_of(&data) else {
            return Err(type_error("read() should return bytes"));
        };
        if bytes.len() > requested {
            return Err(PyError::named(
                "ValueError",
                format!(
                    "read() returned too much data: {requested} bytes requested, {} returned",
                    bytes.len()
                ),
            ));
        }
        let mut dst = target.data.borrow_mut();
        let start = target.offset.min(dst.len());
        let end = (target.offset + bytes.len()).min(dst.len());
        dst[start..end].copy_from_slice(&bytes[..end - start]);
        Ok(bytes.len())
    });
    let released = target.release(interp);
    let n = copied?;
    released?;
    Ok(Value::int(i64::try_from(n).unwrap_or(i64::MAX)))
}

/// CPython's `TypeError` for an argument that is not a writable contiguous
/// buffer (`Py_buffer(accept={rwbuffer})`).
fn rw_buffer_error(error: PyError, buffer: &Value, name: &str) -> PyError {
    let not_writable = (error.class_name_is("TypeError")
        && error.to_string().contains("read-write bytes-like object"))
        || pyrust_builtins::memoryview::is_memoryview(buffer)
            && (error.class_name_is("TypeError") || error.class_name_is("BufferError"));
    if not_writable {
        type_error(format!(
            "{name}() argument must be read-write bytes-like object, not {}",
            bad_argument_type(buffer)
        ))
    } else {
        error
    }
}

/// The type name `_PyArg_BadArgument` reports (`None` for `None`).
fn bad_argument_type(value: &Value) -> std::borrow::Cow<'static, str> {
    if value.is_none() {
        "None".into()
    } else {
        error_type_name_str(value)
    }
}

/// `TextIOBase.encoding` / `errors` / `newlines`: `None`.
pub(super) fn text_none_attribute(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    receiver(args, Base::Text, Slot::GetSet, name)?;
    Ok(Value::none())
}
