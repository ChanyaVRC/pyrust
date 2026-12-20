//! `io.StringIO` method entry points (argument validation + delegation to
//! `string_buffer`).

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, PlainClassPlan};
use crate::value::{PyBigInt, PyClass, PyInstance, PyToPrimitive, Value, ValueKind};

use super::open_helpers::{
    closed_error, expect_self, is_closed, open_self, open_self_dot, parse_optional_size,
    parse_seek_args, parse_truncate_arg, require_no_args, require_one_arg, user_at_most_one,
};
use super::string_buffer::{self, Newline};

/// The text of a `str` (or `str` subclass) value.
fn str_text(value: &Value) -> Option<String> {
    match value.kind() {
        ValueKind::Str(text) => Some(text.to_string()),
        _ => crate::interpreter::builtin_data_backing(value)
            .and_then(|backing| backing.as_str().map(str::to_owned)),
    }
}

/// `initial_value`: `str` or `None` (an empty buffer).
fn parse_initial(value: &Value) -> Result<String> {
    if value.is_none() {
        return Ok(String::new());
    }
    str_text(value).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "initial_value must be str or None, not {}",
                pyrust_core::builtin_type_name(value)
            ),
        )
    })
}

/// `newline`: `None` or one of `""`, `"\n"`, `"\r"`, `"\r\n"`.
fn parse_newline(value: &Value) -> Result<Newline> {
    if value.is_none() {
        return Ok(Newline::Universal);
    }
    let Some(text) = str_text(value) else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "newline must be str or None, not {}",
                pyrust_core::builtin_type_name(value)
            ),
        ));
    };
    Newline::from_text(&text).ok_or_else(|| {
        PyError::named(
            "ValueError",
            format!("illegal newline value: {}", Value::string(text).repr_raw()),
        )
    })
}

/// Bind `StringIO(initial_value='', newline='\n')` (C-style errors).
fn parse_init_args(user: &[ExpandedCallArg]) -> Result<(String, Newline)> {
    const NAMES: [&str; 2] = ["initial_value", "newline"];
    if user.len() > NAMES.len() {
        return Err(PyError::named(
            "TypeError",
            format!(
                "StringIO() takes at most 2 arguments ({} given)",
                user.len()
            ),
        ));
    }
    let mut slots: [Option<&Value>; 2] = [None, None];
    for (positional, arg) in user.iter().filter(|a| a.name.is_none()).enumerate() {
        slots[positional] = Some(&arg.value);
    }
    for arg in user.iter().filter(|a| a.name.is_some()) {
        let name = arg.name.as_deref().unwrap_or_default();
        let Some(index) = NAMES.iter().position(|n| *n == name) else {
            return Err(PyError::named(
                "TypeError",
                format!("'{name}' is an invalid keyword argument for StringIO()"),
            ));
        };
        if slots[index].is_some() {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "argument for StringIO() given by name ('{name}') and position ({})",
                    index + 1
                ),
            ));
        }
        slots[index] = Some(&arg.value);
    }
    let newline = match slots[1] {
        Some(value) => parse_newline(value)?,
        None => Newline::Lf,
    };
    let initial = match slots[0] {
        Some(value) => parse_initial(value)?,
        None => String::new(),
    };
    Ok((initial, newline))
}

static STRINGIO_FAST_METHODS_INSTALLED: std::sync::Once = std::sync::Once::new();

pub(super) fn register_fast_init() {
    crate::interpreter::install_native_init_fast("io.StringIO.__init__", init_fast);
    STRINGIO_FAST_METHODS_INSTALLED.call_once(|| {
        use crate::interpreter::DirectNativeMethod;
        DirectNativeMethod::install_fast_method("io.StringIO.readline", readline_fast);
        DirectNativeMethod::install_fast_method("io.StringIO.write", write_fast);
        DirectNativeMethod::install_fast_method("io.StringIO.getvalue", getvalue_fast);
        DirectNativeMethod::install_fast_method("io.StringIO.seek", seek_fast);
        DirectNativeMethod::install_fast_method("io.StringIO.tell", tell_fast);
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
            string_buffer::seek_set_open_fast(inst, offset)
        }
        [pos, whence] => {
            let (Some(offset), Some(w)) = (pos.as_inline_int(), whence.as_inline_int()) else {
                return Ok(None);
            };
            string_buffer::seek_open_fast(inst, offset, w)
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
    Ok(string_buffer::tell_open_fast(inst).map(Value::int))
}

fn readline_fast(_interp: &mut Interpreter, this: &Value, args: &[Value]) -> Result<Option<Value>> {
    let ValueKind::PyInstance(inst) = this.kind() else {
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
    string_buffer::read_line(inst, size_limit, "io.StringIO.readline").map(Some)
}

fn write_fast(_interp: &mut Interpreter, this: &Value, args: &[Value]) -> Result<Option<Value>> {
    let (ValueKind::PyInstance(inst), [arg]) = (this.kind(), args) else {
        return Ok(None);
    };
    let ValueKind::Str(s) = arg.kind() else {
        return Ok(None);
    };
    let n_written = string_buffer::write(inst, s)?;
    Ok(Some(Value::int(n_written as i64)))
}

fn getvalue_fast(_interp: &mut Interpreter, this: &Value, args: &[Value]) -> Result<Option<Value>> {
    if !args.is_empty() {
        return Ok(None);
    }
    let ValueKind::PyInstance(inst) = this.kind() else {
        return Ok(None);
    };
    string_buffer::getvalue(inst).map(Some)
}

fn init_fast(
    interp: &mut Interpreter,
    class: &Rc<RefCell<PyClass>>,
    plan: &PlainClassPlan,
    args: &[Value],
) -> Result<Option<Value>> {
    let initial: &str = match args {
        [] => "",
        [arg] => match arg.kind() {
            ValueKind::Str(s) => s,
            ValueKind::None => "",
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let instance = interp.allocate_plain_aux_instance(class, plan);
    if let ValueKind::PyInstance(inst) = instance.kind() {
        string_buffer::initialize(inst, initial, Newline::Lf)?;
    }
    Ok(Some(instance))
}

pub(super) fn init(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    match &args[1..] {
        [] => string_buffer::initialize(&inst, "", Newline::Lf)?,
        [arg] if arg.name.is_none() => match arg.value.kind() {
            ValueKind::Str(s) => string_buffer::initialize(&inst, s, Newline::Lf)?,
            ValueKind::None => string_buffer::initialize(&inst, "", Newline::Lf)?,
            _ => {
                let (initial, newline) = parse_init_args(&args[1..])?;
                string_buffer::initialize(&inst, &initial, newline)?;
            }
        },
        user => {
            let (initial, newline) = parse_init_args(user)?;
            string_buffer::initialize(&inst, &initial, newline)?;
        }
    }
    Ok(Value::none())
}

pub(super) fn read(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    if args.len() == 1 {
        let inst = expect_self(args, fn_name)?;
        return string_buffer::read(&inst, None, fn_name);
    }
    let inst = open_self(args, fn_name)?;
    let user = user_at_most_one(args, fn_name)?;
    let size = parse_optional_size(user, fn_name)?;
    string_buffer::read(&inst, size, fn_name)
}

pub(super) fn readline(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    if args.len() == 1 {
        let inst = expect_self(args, fn_name)?;
        return string_buffer::read_line(&inst, None, fn_name);
    }
    let inst = open_self(args, fn_name)?;
    let user = user_at_most_one(args, fn_name)?;
    let size_limit = parse_optional_size(user, fn_name)?;
    string_buffer::read_line(&inst, size_limit, fn_name)
}

/// `readlines(hint=-1)`: `None` or `hint <= 0` reads everything. A non-integer
/// hint reports CPython's `_Py_convert_optional_to_ssize_t` wording.
fn parse_hint(user: &[ExpandedCallArg]) -> Result<i64> {
    let Some(arg) = user.first() else {
        return Ok(0);
    };
    match arg.value.kind() {
        ValueKind::None => Ok(0),
        ValueKind::Int(n) => Ok(n),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        ValueKind::BigInt(_) => Err(PyError::named(
            "OverflowError",
            "cannot fit 'int' into an index-sized integer".to_string(),
        )),
        _ => Err(PyError::named(
            "TypeError",
            format!(
                "argument should be integer or None, not '{}'",
                pyrust_core::builtin_type_name(&arg.value)
            ),
        )),
    }
}

/// CPython's StringIO.readlines closed-file error carries the trailing period.
pub(super) fn readlines(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = open_self_dot(args, fn_name)?;
    let user = user_at_most_one(args, fn_name)?;
    let hint = parse_hint(user)?;
    Ok(Value::list(string_buffer::read_lines(
        &inst, hint, fn_name,
    )?))
}

pub(super) fn write(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    if args.len() == 2
        && let ValueKind::Str(s) = args[1].value.kind()
    {
        let inst = expect_self(args, fn_name)?;
        let n_written = string_buffer::write(&inst, s)?;
        return Ok(Value::int(n_written as i64));
    }
    let inst = open_self(args, fn_name)?;
    require_one_arg(args, fn_name)?;
    let n_written = match args[1].value.kind() {
        ValueKind::Str(s) => string_buffer::write(&inst, s)?,
        _ => {
            return Err(PyError::named(
                "TypeError",
                format!("{fn_name}() argument must be str"),
            ));
        }
    };
    Ok(Value::int(n_written as i64))
}

pub(super) fn getvalue(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    if args.len() == 1 {
        let inst = expect_self(args, fn_name)?;
        return string_buffer::getvalue(&inst);
    }
    let inst = open_self(args, fn_name)?;
    require_no_args(args, fn_name)?;
    string_buffer::getvalue(&inst)
}

pub(super) fn seek(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    if args.iter().skip(1).any(|arg| arg.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "StringIO.seek() takes no keyword arguments".to_string(),
        ));
    }
    let (offset, whence) = parse_seek_args(args, fn_name)?;
    Ok(Value::int(string_buffer::seek(
        &inst, offset, whence, fn_name,
    )?))
}

pub(super) fn truncate(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = open_self(args, fn_name)?;
    let size = parse_truncate_arg(&inst, args, fn_name)?;
    let new_len = string_buffer::truncate(&inst, size, fn_name)?;
    Ok(Value::int(new_len))
}

pub(super) fn writelines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = open_self_dot(args, fn_name)?;
    require_one_arg(args, fn_name)?;
    // CPython's writelines delegates each element to `write` as it iterates, so
    // a non-str element mid-iterable leaves the already written prefix in the
    // buffer (it is NOT atomic).
    let items = interp.collect_iterable(&args[1].value)?;
    for item in &items {
        match item.kind() {
            ValueKind::Str(s) => {
                string_buffer::write(&inst, s)?;
            }
            _ => {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "string argument expected, got '{}'",
                        pyrust_core::builtin_type_name(item)
                    ),
                ));
            }
        }
    }
    Ok(Value::none())
}

/// CPython's `StringIO.flush()` does NOT raise on a closed stream.
pub(super) fn flush(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let _ = expect_self(args, fn_name)?;
    Ok(Value::none())
}

/// CPython's `StringIO.__next__` closed-file error omits the trailing period.
///
/// Only the exact type reads its buffer directly (`stringio_iternext`); a
/// subclass is iterated through `self.readline()` so an overriding
/// `readline` is honoured.
pub(super) fn next(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    if !is_exact_stringio(&inst) {
        let line =
            crate::builtin_modules::bz2::support::method(interp, &args[0].value, "readline", &[])?;
        let Some(text) = str_text(&line) else {
            return Err(PyError::named(
                "OSError",
                format!(
                    "readline() should have returned a str object, not '{}'",
                    crate::interpreter::error_type_name_str(&line)
                ),
            ));
        };
        if text.is_empty() {
            return Err(PyError::named("StopIteration", String::new()));
        }
        return Ok(line);
    }
    match string_buffer::next_line(&inst, fn_name)? {
        Some(line) => Ok(line),
        None => Err(PyError::named("StopIteration", String::new())),
    }
}

/// `Py_IS_TYPE(self, &PyStringIO_Type)`: the class built for `io.StringIO`
/// itself rather than a user subclass.
pub(crate) fn is_exact_stringio(inst: &Rc<RefCell<PyInstance>>) -> bool {
    inst.try_borrow().is_ok_and(|inst| {
        inst.class
            .try_borrow()
            .is_ok_and(|class| class.error_name == Some("_io.StringIO"))
    })
}

// ── Attributes ───────────────────────────────────────────────────────────────

fn uninitialized() -> PyError {
    PyError::named(
        "ValueError",
        "I/O operation on uninitialized object".to_string(),
    )
}

/// Resolve `self` for a getset that CPython guards with
/// `CHECK_INITIALIZED` + `CHECK_CLOSED`.
fn open_initialized(args: &[ExpandedCallArg], fn_name: &str) -> Result<Rc<RefCell<PyInstance>>> {
    let inst = expect_self(args, fn_name)?;
    if !string_buffer::is_initialized(&inst) {
        return Err(uninitialized());
    }
    if is_closed(&inst) {
        return Err(closed_error());
    }
    Ok(inst)
}

/// `StringIO.newlines`: the line endings seen so far (`None`, a `str`, or a
/// tuple in `('\r', '\n', '\r\n')` order); always `None` unless the stream
/// was created with `newline=None` or `newline=''`.
pub(super) fn get_newlines(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = open_initialized(args, fn_name)?;
    string_buffer::newlines(&inst)
}

/// `StringIO.line_buffering`: always `False`.
pub(super) fn get_line_buffering(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    open_initialized(args, fn_name)?;
    Ok(Value::bool_(false))
}

/// `StringIO.encoding` / `StringIO.errors` (inherited from `_TextIOBase`):
/// always `None`, even on a closed stream.
pub(super) fn get_none_attribute(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let _ = expect_self(args, fn_name)?;
    Ok(Value::none())
}

/// Assignment to a read-only getset of `owner`.
pub(super) fn not_writable(attribute: &str, owner: &str) -> Result<Value> {
    Err(PyError::named(
        "AttributeError",
        format!("attribute '{attribute}' of '{owner}' objects is not writable"),
    ))
}

// ── Pickling ─────────────────────────────────────────────────────────────────

/// `StringIO.__getstate__`: `(value, newline, position, instance_dict_or_None)`.
pub(super) fn getstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = open_initialized(args, fn_name)?;
    require_no_args(args, fn_name)?;
    let value = string_buffer::getvalue(&inst)?;
    let position = super::get_pos(&inst);
    let this = Value::py_instance(Rc::clone(&inst));
    let dict = interp.get_attr(&this, "__dict__")?;
    let len = crate::builtin_modules::asyncio_rt::call_method(interp, &dict, "__len__", &[])?;
    let dict = if matches!(len.kind(), ValueKind::Int(0)) {
        Value::none()
    } else {
        crate::builtin_modules::asyncio_rt::call_method(interp, &dict, "copy", &[])?
    };
    Ok(Value::tuple(vec![
        value,
        string_buffer::newline_state(&inst)?,
        Value::int(position),
        dict,
    ]))
}

/// `StringIO.__setstate__(state)`: the inverse of [`getstate`].
pub(super) fn setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    // Unlike `__getstate__`, only the closed check applies: unpickling calls
    // this on an object that `__new__` created without running `__init__`.
    let inst = open_self(args, fn_name)?;
    require_one_arg(args, fn_name)?;
    let state = &args[1].value;
    let items = match state.kind() {
        ValueKind::Tuple(items) if items.len() >= 4 => items.to_vec(),
        _ => {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "_io.StringIO.__setstate__ argument should be 4-tuple, got {}",
                    pyrust_core::builtin_type_name(state)
                ),
            ));
        }
    };
    // `__init__(initvalue, newline)` validates the first two items first.
    let newline = parse_newline(&items[1])?;
    let initial = parse_initial(&items[0])?;
    string_buffer::restore(&inst, &initial, newline)?;

    let position = match items[2].kind() {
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
                    "third item of state must be an integer, got {}",
                    pyrust_core::builtin_type_name(&items[2])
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
    super::set_pos(&inst, position);

    let extra = &items[3];
    if !extra.is_none() {
        if !extra.is_dict() {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "fourth item of state should be a dict, got a {}",
                    pyrust_core::builtin_type_name(extra)
                ),
            ));
        }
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

/// `StringIO.__reduce_ex__(protocol)`: `object.__reduce_ex__` from protocol 2
/// on (the state travels through `__getstate__` / `__setstate__`); the
/// `copyreg._reduce_ex` fallback of protocols 0 and 1 rejects this static C
/// type.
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
        let name = name.as_str().unwrap_or("StringIO");
        return Err(PyError::named(
            "TypeError",
            format!("cannot pickle '{name}' object"),
        ));
    }
    interp.eval_object_reduce(&this, i32::try_from(protocol).ok())
}
