//! `io.BytesIO` method entry points (argument validation + delegation to
//! `bytes_buffer`).

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, PlainClassPlan};
use crate::value::{PyBigInt, PyClass, PyInstance, PyToPrimitive, Value, ValueKind};

use super::bytes_buffer;
use super::open_helpers::{
    expect_self, open_self_dot, parse_optional_size, parse_seek_args, parse_truncate_arg,
    require_no_args, require_one_arg, user_at_most_one,
};

static BYTESIO_FAST_METHODS_INSTALLED: std::sync::Once = std::sync::Once::new();

pub(super) fn register_fast_init() {
    crate::interpreter::install_native_init_fast("io.BytesIO.__init__", init_fast);
    BYTESIO_FAST_METHODS_INSTALLED.call_once(|| {
        use crate::interpreter::DirectNativeMethod;
        DirectNativeMethod::install_fast_method("io.BytesIO.read", read_fast);
        DirectNativeMethod::install_fast_method("io.BytesIO.readline", readline_fast);
        DirectNativeMethod::install_fast_method("io.BytesIO.readlines", readlines_fast);
        DirectNativeMethod::install_fast_method("io.BytesIO.write", write_fast);
        DirectNativeMethod::install_fast_method("io.BytesIO.getvalue", getvalue_fast);
        DirectNativeMethod::install_fast_method("io.BytesIO.readinto", readinto_fast);
        DirectNativeMethod::install_fast_method("io.BytesIO.seek", seek_fast);
        DirectNativeMethod::install_fast_method("io.BytesIO.tell", tell_fast);
    });
}

fn seek_fast(_interp: &mut Interpreter, this: &Value, args: &[Value]) -> Result<Option<Value>> {
    let Some(inst) = this.as_py_instance_rc() else {
        return Ok(None);
    };
    let new_pos = match args {
        [pos] => {
            let Some(offset) = pos.as_inline_int() else {
                return Ok(None);
            };
            if offset < 0 {
                return Ok(None);
            }
            bytes_buffer::seek_set_open_fast(inst, offset)
        }
        [pos, whence] => {
            let (Some(offset), Some(w)) = (pos.as_inline_int(), whence.as_inline_int()) else {
                return Ok(None);
            };
            bytes_buffer::seek_open_fast(inst, offset, w)
        }
        _ => return Ok(None),
    };
    Ok(new_pos.map(Value::int))
}

fn tell_fast(_interp: &mut Interpreter, this: &Value, args: &[Value]) -> Result<Option<Value>> {
    if !args.is_empty() {
        return Ok(None);
    }
    let Some(inst) = this.as_py_instance_rc() else {
        return Ok(None);
    };
    Ok(bytes_buffer::tell_open_fast(inst).map(Value::int))
}

fn read_fast(_interp: &mut Interpreter, this: &Value, args: &[Value]) -> Result<Option<Value>> {
    let Some(inst) = this.as_py_instance_rc() else {
        return Ok(None);
    };
    let size = match args {
        [] => None,
        [arg] => match arg.kind() {
            ValueKind::None => None,
            ValueKind::Int(n) => usize::try_from(n).ok(),
            ValueKind::Bool(b) => Some(usize::from(b)),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    bytes_buffer::read(inst, size, "io.BytesIO.read").map(Some)
}

fn readlines_fast(
    _interp: &mut Interpreter,
    this: &Value,
    args: &[Value],
) -> Result<Option<Value>> {
    let Some(inst) = this.as_py_instance_rc() else {
        return Ok(None);
    };
    let hint = match args {
        [] => 0,
        [arg] => match arg.kind() {
            ValueKind::None => 0,
            ValueKind::Int(n) => n,
            ValueKind::Bool(b) => i64::from(b),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    bytes_buffer::read_lines(inst, hint, "io.BytesIO.readlines")
        .map(|lines| Some(Value::list(lines)))
}

fn readline_fast(_interp: &mut Interpreter, this: &Value, args: &[Value]) -> Result<Option<Value>> {
    let Some(inst) = this.as_py_instance_rc() else {
        return Ok(None);
    };
    let size_limit = match args {
        [] => None,
        [arg] => match arg.kind() {
            ValueKind::None => None,
            ValueKind::Int(n) if n < 0 => None,
            ValueKind::Int(n) => Some(usize::try_from(n).unwrap_or(usize::MAX)),
            ValueKind::Bool(b) => Some(usize::from(b)),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    bytes_buffer::read_line(inst, size_limit, "io.BytesIO.readline").map(Some)
}

fn write_fast(_interp: &mut Interpreter, this: &Value, args: &[Value]) -> Result<Option<Value>> {
    let (Some(inst), [arg]) = (this.as_py_instance_rc(), args) else {
        return Ok(None);
    };
    let Some(bytes) = arg.as_bytes() else {
        return Ok(None);
    };
    let n_written = bytes_buffer::write(inst, bytes)?;
    Ok(Some(Value::int(n_written as i64)))
}

fn getvalue_fast(_interp: &mut Interpreter, this: &Value, args: &[Value]) -> Result<Option<Value>> {
    if !args.is_empty() {
        return Ok(None);
    }
    let Some(inst) = this.as_py_instance_rc() else {
        return Ok(None);
    };
    bytes_buffer::contents(inst, "io.BytesIO.getvalue").map(Some)
}

fn readinto_fast(_interp: &mut Interpreter, this: &Value, args: &[Value]) -> Result<Option<Value>> {
    let (Some(inst), [arg]) = (this.as_py_instance_rc(), args) else {
        return Ok(None);
    };
    // Preserve CPython 3.12.3 error order: non-writable arguments raise
    // `TypeError` even on a closed `BytesIO`, while exact `bytearray` checks
    // closed state inside `read_into_slice_open` (`ValueError`).
    let Some(ba_rc) = pyrust_builtins::bytearray::as_bytearray_rc(arg) else {
        return Ok(None);
    };
    let Ok(mut dest) = ba_rc.try_borrow_mut() else {
        return Ok(None);
    };
    let n = bytes_buffer::read_into_slice_open(inst, dest.as_mut_slice(), "io.BytesIO.readinto")?;
    Ok(Some(Value::int(n as i64)))
}

fn init_fast(
    interp: &mut Interpreter,
    class: &Rc<RefCell<PyClass>>,
    plan: &PlainClassPlan,
    args: &[Value],
) -> Result<Option<Value>> {
    match args {
        [] => {
            let instance = interp.allocate_plain_aux_instance(class, plan);
            if let Some(inst) = instance.as_py_instance_rc() {
                bytes_buffer::attach_fresh_state(inst, bytes_buffer::alloc_empty_state());
            }
            Ok(Some(instance))
        }
        [arg] => {
            let Some(spec) = bytes_buffer::prepare_borrowed(arg) else {
                return Ok(None);
            };
            let instance = interp.allocate_plain_aux_instance(class, plan);
            if let Some(inst) = instance.as_py_instance_rc() {
                bytes_buffer::attach_fresh_borrowed(inst, arg.clone(), spec);
            }
            Ok(Some(instance))
        }
        _ => Ok(None),
    }
}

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
    match user.first() {
        Some(a) => {
            if let Some(spec) = bytes_buffer::prepare_borrowed(&a.value) {
                bytes_buffer::initialize_prepared_borrowed(&inst, a.value.clone(), spec);
            } else {
                match crate::interpreter::try_extract_buffer_bytes(interp, &a.value)? {
                    Some(bytes) => bytes_buffer::initialize(&inst, bytes),
                    None => {
                        return Err(PyError::named(
                            "TypeError",
                            format!(
                                "{fn_name}() initial_bytes must be a bytes-like object, not {}",
                                pyrust_core::builtin_type_name(&a.value)
                            ),
                        ));
                    }
                }
            }
        }
        None => bytes_buffer::attach_state(&inst, bytes_buffer::alloc_empty_state()),
    }
    Ok(Value::none())
}

pub(super) fn read(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    if args.len() == 1 {
        return bytes_buffer::read(&inst, None, fn_name);
    }
    if args.iter().skip(1).any(|arg| arg.name.is_some()) {
        let method = fn_name.rsplit('.').next().unwrap_or("read");
        return Err(PyError::named(
            "TypeError",
            format!("BytesIO.{method}() takes no keyword arguments"),
        ));
    }
    let user = &args[1..];
    if user.len() > 1 {
        let method = fn_name.rsplit('.').next().unwrap_or("read");
        return Err(PyError::named(
            "TypeError",
            format!("{method} expected at most 1 argument, got {}", user.len()),
        ));
    }
    let size = parse_optional_size(user, fn_name)?;
    bytes_buffer::read(&inst, size, fn_name)
}

pub(super) fn readline(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    if args.len() == 1 {
        let inst = expect_self(args, fn_name)?;
        return bytes_buffer::read_line(&inst, None, fn_name);
    }
    let inst = open_self_dot(args, fn_name)?;
    let user = user_at_most_one(args, fn_name)?;
    let size_limit = parse_optional_size(user, fn_name)?;
    bytes_buffer::read_line(&inst, size_limit, fn_name)
}

/// `BytesIO.readlines(hint=-1)`: `None` or `hint <= 0` reads everything.
/// CPython accepts only real ints here (no `__index__`).
fn parse_hint_value(value: &Value) -> Result<i64> {
    match value.kind() {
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
                pyrust_core::builtin_type_name(value)
            ),
        )),
    }
}

pub(super) fn readlines(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    if args.len() == 1 {
        let inst = expect_self(args, fn_name)?;
        return bytes_buffer::read_lines(&inst, 0, fn_name).map(Value::list);
    }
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
    let inst = open_self_dot(args, fn_name)?;
    let hint = parse_hint_value(&user[0].value)?;
    bytes_buffer::read_lines(&inst, hint, fn_name).map(Value::list)
}

pub(super) fn write(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    if args.len() == 2
        && let Some(bytes) = args[1].value.as_bytes()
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
        return bytes_buffer::contents(&inst, fn_name);
    }
    let inst = open_self_dot(args, fn_name)?;
    require_no_args(args, fn_name)?;
    bytes_buffer::contents(&inst, fn_name)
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
    let inst = expect_self(args, fn_name)?;
    if args.iter().skip(1).any(|arg| arg.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "BytesIO.seek() takes no keyword arguments".to_string(),
        ));
    }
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
    if args.iter().skip(1).any(|arg| arg.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "BytesIO.readinto() takes no keyword arguments".to_string(),
        ));
    }
    if args.len() != 2 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "BytesIO.readinto() takes exactly one argument ({} given)",
                args.len() - 1
            ),
        ));
    }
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
    if let Some(ba_rc) = pyrust_builtins::bytearray::as_bytearray_rc(buffer)
        && let Ok(mut dest) = ba_rc.try_borrow_mut()
    {
        let n = bytes_buffer::read_into_slice_open(inst, dest.as_mut_slice(), fn_name)?;
        return Ok(Value::int(n as i64));
    }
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
    let read_res =
        bytes_buffer::read_into_open(inst, &target.data, target.offset, target.len, fn_name);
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
        Some(line) => Ok(line),
        None => Err(PyError::named("StopIteration", String::new())),
    }
}

/// `BytesIO.__getstate__`: `(bytes_value, position, instance_dict_or_None)`.
pub(super) fn getstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = open_self_dot(args, fn_name)?;
    require_no_args(args, fn_name)?;
    let value = bytes_buffer::contents(&inst, fn_name)?;
    let position = super::get_pos(&inst);
    let this = Value::py_instance(Rc::clone(&inst));
    let dict = interp.get_attr(&this, "__dict__")?;
    let len = crate::builtin_modules::asyncio_rt::call_method(interp, &dict, "__len__", &[])?;
    let dict = if matches!(len.kind(), ValueKind::Int(0)) {
        Value::none()
    } else {
        crate::builtin_modules::asyncio_rt::call_method(interp, &dict, "copy", &[])?
    };
    Ok(Value::tuple(vec![value, Value::int(position), dict]))
}

/// `BytesIO.__setstate__(state)`: the inverse of [`getstate`].
pub(super) fn setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = open_self_dot(args, fn_name)?;
    require_one_arg(args, fn_name)?;
    bytes_buffer::check_resizable(&inst)?;
    let state = &args[1].value;
    let items = match state.kind() {
        ValueKind::Tuple(items) if items.len() == 3 => items.to_vec(),
        _ => {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "_io.BytesIO.__setstate__ argument should be 3-tuple, got {}",
                    pyrust_core::builtin_type_name(state)
                ),
            ));
        }
    };
    let initial = match items[0].kind() {
        ValueKind::Bytes(bytes) => bytes.to_vec(),
        _ => match crate::interpreter::try_extract_buffer_bytes(interp, &items[0])? {
            Some(bytes) => bytes,
            None => {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "first item of state must be a bytes-like object, not {}",
                        pyrust_core::builtin_type_name(&items[0])
                    ),
                ));
            }
        },
    };
    let position = match items[1].kind() {
        ValueKind::Int(n) => n,
        ValueKind::Bool(b) => i64::from(b),
        ValueKind::BigInt(n) => {
            if n < &PyBigInt::from(0) {
                return Err(PyError::named(
                    "ValueError",
                    "position value cannot be negative".to_string(),
                ));
            }
            n.to_i64().ok_or_else(|| {
                PyError::named(
                    "OverflowError",
                    "Python int too large to convert to C ssize_t".to_string(),
                )
            })?
        }
        _ => {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "second item of state must be an integer, got {}",
                    pyrust_core::builtin_type_name(&items[1])
                ),
            ));
        }
    };
    if position < 0 {
        return Err(PyError::named(
            "ValueError",
            "position value cannot be negative".to_string(),
        ));
    }
    let extra = &items[2];
    if !extra.is_none() && !extra.is_dict() {
        return Err(PyError::named(
            "TypeError",
            format!(
                "third item of state should be a dict, got a {}",
                pyrust_core::builtin_type_name(extra)
            ),
        ));
    }
    bytes_buffer::initialize(&inst, initial);
    super::set_pos(&inst, position);
    if !extra.is_none() {
        let this = Value::py_instance(Rc::clone(&inst));
        let dict = interp.get_attr(&this, "__dict__")?;
        crate::builtin_modules::asyncio_rt::call_method(
            interp,
            &dict,
            "update",
            std::slice::from_ref(extra),
        )?;
    }
    Ok(Value::none())
}

/// `BytesIO.__reduce_ex__(protocol)`: mirrors `StringIO.__reduce_ex__` (rejects
/// protocols < 2; delegates protocols >= 2 to `object.__reduce_ex__`).
pub(super) fn reduce_ex(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    require_one_arg(args, fn_name)?;
    let protocol = match args[1].value.kind() {
        ValueKind::Int(n) => n,
        ValueKind::Bool(b) => i64::from(b),
        _ => {
            return Err(PyError::named(
                "TypeError",
                "'protocol' must be an integer".to_string(),
            ));
        }
    };
    let this = Value::py_instance(inst);
    if protocol < 2 {
        let class = interp.get_attr(&this, "__class__")?;
        let name = interp.get_attr(&class, "__name__")?;
        let name = name.as_str().unwrap_or("BytesIO");
        return Err(PyError::named(
            "TypeError",
            format!("cannot pickle '{name}' object"),
        ));
    }
    interp.eval_object_reduce(&this, i32::try_from(protocol).ok())
}
