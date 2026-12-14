//! `io.BytesIO` method entry points (argument validation + delegation to
//! `bytes_buffer`).

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyInstance, Value, ValueKind};

use super::bytes_buffer;
use super::open_helpers::{
    closed_error_dot, expect_self, is_closed, open_self_dot, parse_optional_size, parse_seek_args,
    parse_truncate_arg, require_no_args, require_one_arg, user_at_most_one,
};

pub(super) fn init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let user = &args[1..];
    if user.len() > 1 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{fn_name}() takes at most 1 argument ({} given)",
                user.len()
            ),
        ));
    }
    let initial: Vec<u8> = match user.first() {
        Some(a) => match a.value.kind() {
            ValueKind::Bytes(bytes) => bytes.to_vec(),
            _ => match crate::interpreter::try_extract_buffer_bytes(interp, &a.value)? {
                Some(bytes) => bytes,
                None => {
                    return Err(PyError::named(
                        "TypeError",
                        format!(
                            "{fn_name}() initial_bytes must be a bytes-like object, not {}",
                            pyrust_core::builtin_type_name(&a.value)
                        ),
                    ));
                }
            },
        },
        None => Vec::new(),
    };
    bytes_buffer::initialize(&inst, initial);
    Ok(Value::none())
}

pub(super) fn read(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    if args.len() == 1 {
        let inst = expect_self(args, fn_name)?;
        return Ok(Value::bytes(bytes_buffer::read(&inst, None, fn_name)?));
    }
    let inst = open_self_dot(args, fn_name)?;
    let user = user_at_most_one(args, fn_name)?;
    let size = parse_optional_size(user, fn_name)?;
    Ok(Value::bytes(bytes_buffer::read(&inst, size, fn_name)?))
}

pub(super) fn readline(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    if args.len() == 1 {
        let inst = expect_self(args, fn_name)?;
        return Ok(Value::bytes(bytes_buffer::read_line(&inst, None, fn_name)?));
    }
    let inst = open_self_dot(args, fn_name)?;
    let user = user_at_most_one(args, fn_name)?;
    let size_limit = parse_optional_size(user, fn_name)?;
    Ok(Value::bytes(bytes_buffer::read_line(
        &inst, size_limit, fn_name,
    )?))
}

/// `BytesIO.readlines(hint=-1)`: `None` or `hint <= 0` reads everything.
/// CPython accepts only real ints here (no `__index__`).
fn parse_hint(args: &[ExpandedCallArg]) -> Result<i64> {
    if args.iter().skip(1).any(|arg| arg.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "BytesIO.readlines() takes no keyword arguments".to_string(),
        ));
    }
    let user = &args[1..];
    if user.len() > 1 {
        return Err(PyError::named(
            "TypeError",
            format!("readlines expected at most 1 argument, got {}", user.len()),
        ));
    }
    let Some(arg) = user.first() else {
        return Ok(0);
    };
    match arg.value.kind() {
        ValueKind::None => Ok(0),
        ValueKind::Int(n) => Ok(n),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        ValueKind::BigInt(_) => Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t".to_string(),
        )),
        _ => Err(PyError::named(
            "TypeError",
            format!(
                "integer argument expected, got '{}'",
                pyrust_core::builtin_type_name(&arg.value)
            ),
        )),
    }
}

pub(super) fn readlines(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = open_self_dot(args, fn_name)?;
    let hint = parse_hint(args)?;
    let lines = bytes_buffer::read_lines(&inst, hint, fn_name)?
        .into_iter()
        .map(Value::bytes)
        .collect();
    Ok(Value::list(lines))
}

pub(super) fn write(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    if args.len() == 2
        && let ValueKind::Bytes(bytes) = args[1].value.kind()
    {
        let inst = expect_self(args, fn_name)?;
        let n_written = bytes_buffer::write(&inst, bytes)?;
        return Ok(Value::int(n_written as i64));
    }
    let inst = open_self_dot(args, fn_name)?;
    require_one_arg(args, fn_name)?;
    let data: Vec<u8> = match crate::interpreter::try_extract_buffer_bytes(interp, &args[1].value)?
    {
        Some(bytes) => bytes,
        None => {
            return Err(PyError::named(
                "TypeError",
                format!("{fn_name}() argument must be bytes-like object"),
            ));
        }
    };
    let n_written = bytes_buffer::write(&inst, &data)?;
    Ok(Value::int(n_written as i64))
}

pub(super) fn getvalue(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    if args.len() == 1 {
        let inst = expect_self(args, fn_name)?;
        return Ok(Value::bytes(bytes_buffer::contents(&inst, fn_name)?));
    }
    let inst = open_self_dot(args, fn_name)?;
    require_no_args(args, fn_name)?;
    Ok(Value::bytes(bytes_buffer::contents(&inst, fn_name)?))
}

pub(super) fn getbuffer(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = open_self_dot(args, fn_name)?;
    require_no_args(args, fn_name)?;
    let (data, exports) = bytes_buffer::buffer_handle(&inst, fn_name)?;
    pyrust_builtins::memoryview::from_mutable_buffer(
        data,
        Some(exports),
        Value::py_instance(inst),
        "B",
        false,
    )
}

pub(super) fn close(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    require_no_args(args, fn_name)?;
    bytes_buffer::close(&inst)?;
    Ok(Value::none())
}

pub(super) fn exit(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    bytes_buffer::close(&inst)?;
    Ok(Value::bool_(false))
}

pub(super) fn seek(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = open_self_dot(args, fn_name)?;
    let (offset, whence) = parse_seek_args(args, fn_name)?;
    Ok(Value::int(bytes_buffer::seek(
        &inst, offset, whence, fn_name,
    )?))
}

pub(super) fn truncate(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = open_self_dot(args, fn_name)?;
    let size = parse_truncate_arg(&inst, args, fn_name)?;
    let new_len = bytes_buffer::truncate(&inst, size, fn_name)?;
    Ok(Value::int(new_len))
}

pub(super) fn writelines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = open_self_dot(args, fn_name)?;
    require_one_arg(args, fn_name)?;
    // CPython delegates each element to `write` as it iterates, so a non-bytes
    // element mid-iterable leaves the written prefix in the buffer.
    let items = interp.collect_iterable(&args[1].value)?;
    for item in &items {
        let bytes = crate::interpreter::extract_buffer_bytes(interp, item)?;
        bytes_buffer::write(&inst, &bytes)?;
    }
    Ok(Value::none())
}

pub(super) fn readinto(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    require_one_arg(args, fn_name)?;
    readinto_buffer(interp, &inst, &args[1].value, fn_name, "readinto")
}

/// `BytesIO.readinto1(buffer)`: inherited from `_BufferedIOBase`, which
/// validates the argument list and the buffer before `read1` rejects a closed
/// stream. A `BytesIO` has no underlying raw stream, so it behaves exactly
/// like `readinto`.
pub(super) fn readinto1(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    if args.iter().skip(1).any(|arg| arg.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "_BufferedIOBase.readinto1() takes no keyword arguments".to_string(),
        ));
    }
    if args.len() != 2 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "_BufferedIOBase.readinto1() takes exactly one argument ({} given)",
                args.len() - 1
            ),
        ));
    }
    readinto_buffer(interp, &inst, &args[1].value, fn_name, "readinto1")
}

fn readinto_buffer(
    interp: &mut Interpreter,
    inst: &Rc<RefCell<PyInstance>>,
    buffer: &Value,
    fn_name: &str,
    method: &str,
) -> Result<Value> {
    let target = crate::interpreter::acquire_writable_buffer(interp, buffer).map_err(|e| {
        // A read-only or non-contiguous `memoryview` is reported like any
        // other object that is not a writable contiguous buffer.
        let not_writable = (e.class_name_is("TypeError")
            && e.to_string().contains("read-write bytes-like object"))
            || pyrust_builtins::memoryview::is_memoryview(buffer)
                && (e.class_name_is("TypeError") || e.class_name_is("BufferError"));
        if not_writable {
            let type_name: std::borrow::Cow<'static, str> = if buffer.is_none() {
                "None".into()
            } else {
                pyrust_core::builtin_type_name(buffer)
            };
            PyError::named(
                "TypeError",
                format!(
                    "{method}() argument must be read-write bytes-like object, not {type_name}"
                ),
            )
        } else {
            e
        }
    })?;
    if is_closed(inst) {
        let _ = target.release(interp);
        return Err(closed_error_dot());
    }
    let read_res = bytes_buffer::read_into(inst, &target.data, target.offset, target.len, fn_name);
    let rel_res = target.release(interp);
    let n = read_res?;
    rel_res?;
    Ok(Value::int(n as i64))
}

/// Unlike `StringIO`, CPython's `BytesIO.flush()` DOES raise on a closed stream.
pub(super) fn flush(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let _ = open_self_dot(args, fn_name)?;
    Ok(Value::none())
}

pub(super) fn next(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    match bytes_buffer::next_line(&inst, fn_name)? {
        Some(line) => Ok(Value::bytes(line)),
        None => Err(PyError::named("StopIteration", String::new())),
    }
}
