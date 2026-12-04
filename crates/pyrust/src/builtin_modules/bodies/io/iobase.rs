//! `io.IOBase`'s methods: CPython 3.12.3's `_io._IOBase` (`Modules/_io/iobase.c`).
//!
//! The state is CPython's: `close()` sets the instance attribute
//! `__IOBase_closed`, whose mere presence makes the `closed` property true.
//! Every other method reaches the stream through the attribute protocol
//! (`self.closed`, `self.read(...)`, `self.flush()`, ...), so subclasses that
//! override any of them behave as they do in CPython.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::builtin_modules::_pickle::support::lookup_attr;
use crate::builtin_modules::bz2::support::{
    call, int_i64, io_closed_error, is_exception, method, type_error, unsupported,
};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ConsumerIterator, ExpandedCallArg, Interpreter, class_is_subclass_of, error_type_name_str,
};
use crate::value::{PyClass, Value, ValueKind};

/// The instance attribute `close()` sets (`self.__IOBase_closed = True`).
pub(super) const CLOSED_ATTR: &str = "__IOBase_closed";

/// `errno.EINTR`, the same on every supported platform.
const EINTR: i64 = 4;

// ── Receivers ────────────────────────────────────────────────────────────────

/// The C base classes of the `io` hierarchy, for receiver checks and error
/// messages.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Base {
    Io,
    Raw,
    Buffered,
    Text,
}

impl Base {
    /// The C type's short name (`_IOBase`).
    pub(super) fn short(self) -> &'static str {
        match self {
            Base::Io => "_IOBase",
            Base::Raw => "_RawIOBase",
            Base::Buffered => "_BufferedIOBase",
            Base::Text => "_TextIOBase",
        }
    }

    /// The C type's `tp_name` (`_io._IOBase`).
    fn tp_name(self) -> &'static str {
        match self {
            Base::Io => "_io._IOBase",
            Base::Raw => "_io._RawIOBase",
            Base::Buffered => "_io._BufferedIOBase",
            Base::Text => "_io._TextIOBase",
        }
    }
}

type ClassRc = Rc<RefCell<PyClass>>;

pyrust_core::gil_local! {
    /// The classes each [`Base`] is published as, one entry per build of the
    /// `io` module.
    static BASE_CLASSES: RefCell<Vec<(Base, Weak<RefCell<PyClass>>)>> =
        const { RefCell::new(Vec::new()) };
}

/// Record `class` as the class implementing `base` (see `prepare_module`).
pub(super) fn register_base_class(base: Base, class: &ClassRc) {
    BASE_CLASSES.with(|classes| {
        let mut classes = classes.borrow_mut();
        classes.retain(|(_, weak)| weak.strong_count() > 0);
        classes.push((base, Rc::downgrade(class)));
    });
}

/// `isinstance(value, base)` against the registered classes.
fn is_instance_of(value: &Value, base: Base) -> bool {
    let ValueKind::PyInstance(instance) = value.kind() else {
        return false;
    };
    let Ok(instance) = instance.try_borrow() else {
        return true;
    };
    let class = Rc::clone(&instance.class);
    drop(instance);
    BASE_CLASSES.with(|classes| {
        let classes = classes.borrow();
        let mut registered = classes
            .iter()
            .filter(|(kind, _)| *kind == base)
            .filter_map(|(_, weak)| weak.upgrade())
            .peekable();
        // Before the module is finalized nothing is registered: accept.
        registered.peek().is_none() || registered.any(|base| class_is_subclass_of(&class, &base))
    })
}

/// How a C slot reports a missing or foreign receiver.
#[derive(Clone, Copy)]
pub(super) enum Slot {
    /// A `method_descriptor` (`IOBase.close`).
    Method,
    /// A `wrapper_descriptor` (`IOBase.__iter__`).
    Wrapper,
    /// A `getset_descriptor` (`IOBase.closed`).
    GetSet,
}

/// `self` of a call to `base.name`, checked as CPython's descriptors do.
pub(super) fn receiver(
    args: &[ExpandedCallArg],
    base: Base,
    slot: Slot,
    name: &str,
) -> Result<Value> {
    let Some(first) = args.first().filter(|arg| arg.name.is_none()) else {
        return Err(type_error(match slot {
            Slot::Wrapper => format!(
                "descriptor '{name}' of '{}' object needs an argument",
                base.tp_name()
            ),
            Slot::Method | Slot::GetSet => {
                format!("unbound method {}.{name}() needs an argument", base.short())
            }
        }));
    };
    if !is_instance_of(&first.value, base) {
        let received = error_type_name_str(&first.value);
        return Err(type_error(match slot {
            Slot::Wrapper => format!(
                "descriptor '{name}' requires a '{}' object but received a '{received}'",
                base.tp_name()
            ),
            Slot::Method | Slot::GetSet => format!(
                "descriptor '{name}' for '{}' objects doesn't apply to a '{received}' object",
                base.tp_name()
            ),
        }));
    }
    Ok(first.value.clone())
}

// ── Argument parsing (CPython's calling conventions) ─────────────────────────

fn reject_keywords(args: &[ExpandedCallArg], qualname: &str) -> Result<()> {
    if args.iter().skip(1).any(|arg| arg.name.is_some()) {
        return Err(type_error(format!(
            "{qualname}() takes no keyword arguments"
        )));
    }
    Ok(())
}

/// `METH_NOARGS`.
pub(super) fn no_args(args: &[ExpandedCallArg], qualname: &str) -> Result<()> {
    reject_keywords(args, qualname)?;
    let given = args.len().saturating_sub(1);
    if given != 0 {
        return Err(type_error(format!(
            "{qualname}() takes no arguments ({given} given)"
        )));
    }
    Ok(())
}

/// `METH_O`.
pub(super) fn one_arg(args: &[ExpandedCallArg], qualname: &str) -> Result<Value> {
    reject_keywords(args, qualname)?;
    let given = args.len().saturating_sub(1);
    if given != 1 {
        return Err(type_error(format!(
            "{qualname}() takes exactly one argument ({given} given)"
        )));
    }
    Ok(args[1].value.clone())
}

/// `METH_VARARGS`: any positional arguments, no keywords.
pub(super) fn var_args(args: &[ExpandedCallArg], qualname: &str) -> Result<()> {
    reject_keywords(args, qualname)
}

/// `METH_FASTCALL` with `_PyArg_CheckPositional(name, nargs, 0, max)`.
pub(super) fn fast_args(
    args: &[ExpandedCallArg],
    qualname: &str,
    name: &str,
    max: usize,
) -> Result<Vec<Value>> {
    reject_keywords(args, qualname)?;
    let given = args.len().saturating_sub(1);
    if given > max {
        return Err(type_error(format!(
            "{name} expected at most {max} argument{}, got {given}",
            if max == 1 { "" } else { "s" }
        )));
    }
    Ok(args[1..].iter().map(|arg| arg.value.clone()).collect())
}

/// Argument Clinic's `_PyArg_UnpackKeywords` for a method whose parameters
/// are all positional-only (`seek(offset, whence=0, /)`).
pub(super) fn clinic_args(
    args: &[ExpandedCallArg],
    name: &str,
    min: usize,
    max: usize,
) -> Result<Vec<Value>> {
    let rest = &args[1..];
    let nargs = rest.iter().filter(|arg| arg.name.is_none()).count();
    let keywords: Vec<&str> = rest.iter().filter_map(|arg| arg.name.as_deref()).collect();
    if max == 0 {
        if !rest.is_empty() {
            return Err(type_error(format!("{name}() takes no arguments")));
        }
        return Ok(Vec::new());
    }
    let total = nargs + keywords.len();
    if total > max {
        return Err(type_error(format!(
            "{name}() takes at most {max} {}argument{} ({total} given)",
            if nargs == 0 { "keyword " } else { "" },
            if max == 1 { "" } else { "s" }
        )));
    }
    if nargs < min {
        return Err(type_error(format!(
            "{name}() takes {} {min} positional argument{} ({nargs} given)",
            if min < max { "at least" } else { "exactly" },
            if min == 1 { "" } else { "s" }
        )));
    }
    if let Some(keyword) = keywords.first() {
        return Err(type_error(format!(
            "'{keyword}' is an invalid keyword argument for {name}()"
        )));
    }
    Ok(rest.iter().map(|arg| arg.value.clone()).collect())
}

/// An `int` converter argument (`_PyLong_AsInt`).
pub(super) fn c_int(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let index = interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            error_type_name_str(v)
        ))
    })?;
    int_i64(&index)
        .filter(|n| i32::try_from(*n).is_ok())
        .ok_or_else(|| {
            PyError::named(
                "OverflowError",
                "Python int too large to convert to C int".to_string(),
            )
        })
}

/// `PyNumber_AsSsize_t(value, exc)` on a value known to support `__index__`
/// (or rejected with `TypeError` when it does not).
pub(super) fn as_ssize(
    interp: &mut Interpreter,
    value: &Value,
    overflow: &'static str,
) -> Result<i64> {
    let index = interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            error_type_name_str(v)
        ))
    })?;
    int_i64(&index).ok_or_else(|| {
        PyError::named(
            overflow,
            format!(
                "cannot fit '{}' into an index-sized integer",
                error_type_name_str(&index)
            ),
        )
    })
}

/// `_Py_convert_optional_to_ssize_t`: `None` is `-1`.
pub(super) fn optional_size(interp: &mut Interpreter, value: Option<&Value>) -> Result<i64> {
    let Some(value) = value else {
        return Ok(-1);
    };
    if value.is_none() {
        return Ok(-1);
    }
    match interp.try_value_to_index(value)? {
        Some(index) => int_i64(&index).ok_or_else(|| {
            PyError::named(
                "OverflowError",
                format!(
                    "cannot fit '{}' into an index-sized integer",
                    error_type_name_str(&index)
                ),
            )
        }),
        None => Err(type_error(format!(
            "argument should be integer or None, not '{}'",
            error_type_name_str(value)
        ))),
    }
}

// ── Shared helpers ───────────────────────────────────────────────────────────

/// `_PyObject_LookupAttr(self, "__IOBase_closed")`: closed once the attribute
/// exists, whatever its value.
pub(super) fn iobase_is_closed(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    Ok(lookup_attr(interp, this, CLOSED_ATTR)?.is_some())
}

/// `iobase_check_closed`: `ValueError` when `self.closed` is true (a missing
/// `closed` attribute counts as open).
pub(super) fn check_closed(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if let Some(closed) = lookup_attr(interp, this, "closed")?
        && interp.truthy_value(&closed)?
    {
        return Err(io_closed_error());
    }
    Ok(())
}

/// The bytes of a `bytes` (or `bytes` subclass) instance: `PyBytes_Check`.
pub(super) fn bytes_of(value: &Value) -> Option<Vec<u8>> {
    if let ValueKind::Bytes(bytes) = value.kind() {
        return Some(bytes.as_slice().to_vec());
    }
    let backing = crate::interpreter::builtin_data_backing(value)?;
    match backing.kind() {
        ValueKind::Bytes(bytes) => Some(bytes.as_slice().to_vec()),
        _ => None,
    }
}

/// Run `f` again while it fails with an `OSError` whose `errno` is `EINTR`
/// (`_PyIO_trap_eintr`).
pub(super) fn retry_eintr(
    interp: &mut Interpreter,
    mut f: impl FnMut(&mut Interpreter) -> Result<Value>,
) -> Result<Value> {
    loop {
        let saved = (pyrust_core::captured_error_frames_len() > 0)
            .then(pyrust_core::clone_captured_error_frames);
        match f(interp) {
            Ok(value) => return Ok(value),
            Err(error) if is_eintr(interp, &error) => {
                pyrust_core::reset_captured_error_frames();
                for frame in saved.into_iter().flatten().rev() {
                    pyrust_core::record_traceback_frame(frame);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

fn is_eintr(interp: &mut Interpreter, error: &PyError) -> bool {
    if !is_exception(interp, error, "OSError") {
        return false;
    }
    let Ok(exception) = interp.materialize_pyerror(error.clone()) else {
        return false;
    };
    interp
        .get_attr(&exception, "errno")
        .is_ok_and(|errno| int_i64(&errno) == Some(EINTR))
}

/// `len(value)` (`PyObject_Size`).
fn size_of(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let len = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(value),
    )?;
    Ok(int_i64(&len).unwrap_or(i64::MAX))
}

// ── Methods ──────────────────────────────────────────────────────────────────

const IO: Base = Base::Io;

/// The `closed` getter.
pub(super) fn closed_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::GetSet, "closed")?;
    Ok(Value::bool_(iobase_is_closed(interp, &this)?))
}

/// Assigning or deleting a read-only getset.
pub(super) fn not_writable(base: Base, attribute: &str) -> Result<Value> {
    Err(PyError::named(
        "AttributeError",
        format!(
            "attribute '{attribute}' of '{}' objects is not writable",
            base.tp_name()
        ),
    ))
}

/// `seek(offset, whence=os.SEEK_SET, /)`: unsupported.
pub(super) fn seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    receiver(args, IO, Slot::Method, "seek")?;
    let values = clinic_args(args, "seek", 1, 2)?;
    for value in &values {
        c_int(interp, value)?;
    }
    Err(unsupported(interp, "seek"))
}

/// `tell()`: `self.seek(0, 1)`.
pub(super) fn tell(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, "tell")?;
    no_args(args, "_IOBase.tell")?;
    method(interp, &this, "seek", &[Value::int(0), Value::int(1)])
}

/// `truncate(size=None, /)`: unsupported.
pub(super) fn truncate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    receiver(args, IO, Slot::Method, "truncate")?;
    clinic_args(args, "truncate", 0, 1)?;
    Err(unsupported(interp, "truncate"))
}

/// `flush()`: `ValueError` once closed (by `__IOBase_closed`, not `closed`).
pub(super) fn flush(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, "flush")?;
    no_args(args, "_IOBase.flush")?;
    if iobase_is_closed(interp, &this)? {
        return Err(io_closed_error());
    }
    Ok(Value::none())
}

/// `close()`: flush, then mark closed even when `flush()` raised.
pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, "close")?;
    no_args(args, "_IOBase.close")?;
    if iobase_is_closed(interp, &this)? {
        return Ok(Value::none());
    }
    let flushed = method(interp, &this, "flush", &[]);
    let marked = interp.assign_attr(this, CLOSED_ATTR, Value::bool_(true));
    match (flushed, marked) {
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Ok(_), Ok(())) => Ok(Value::none()),
    }
}

/// `seekable()` / `readable()` / `writable()`: `False`, open or closed.
pub(super) fn always_false(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    receiver(args, IO, Slot::Method, name)?;
    no_args(args, &format!("_IOBase.{name}"))?;
    Ok(Value::bool_(false))
}

/// `_checkClosed()`.
pub(super) fn check_closed_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, "_checkClosed")?;
    no_args(args, "_IOBase._checkClosed")?;
    check_closed(interp, &this)?;
    Ok(Value::none())
}

/// `_checkSeekable()` / `_checkReadable()` / `_checkWritable()`: the probe's
/// result when it is `True` itself, else `UnsupportedOperation`.
pub(super) fn check_capability(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
    probe: &str,
    message: &str,
) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, name)?;
    no_args(args, &format!("_IOBase.{name}"))?;
    let result = method(interp, &this, probe, &[])?;
    if matches!(result.kind(), ValueKind::Bool(true)) {
        Ok(result)
    } else {
        Err(unsupported(interp, message))
    }
}

/// `fileno()`: unsupported, open or closed.
pub(super) fn fileno(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    receiver(args, IO, Slot::Method, "fileno")?;
    clinic_args(args, "fileno", 0, 0)?;
    Err(unsupported(interp, "fileno"))
}

/// `isatty()`.
pub(super) fn isatty(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, "isatty")?;
    no_args(args, "_IOBase.isatty")?;
    check_closed(interp, &this)?;
    Ok(Value::bool_(false))
}

/// `__enter__()`.
pub(super) fn enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, "__enter__")?;
    no_args(args, "_IOBase.__enter__")?;
    check_closed(interp, &this)?;
    Ok(this)
}

/// `__exit__(*args)`: whatever `self.close()` returns.
pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, "__exit__")?;
    var_args(args, "_IOBase.__exit__")?;
    method(interp, &this, "close", &[])
}

/// A `wrapper_descriptor` taking no arguments (`__iter__`, `__next__`).
fn wrapper_no_args(args: &[ExpandedCallArg], name: &str) -> Result<()> {
    if args.iter().skip(1).any(|arg| arg.name.is_some()) {
        return Err(type_error(format!(
            "wrapper {name}() takes no keyword arguments"
        )));
    }
    let given = args.len().saturating_sub(1);
    if given != 0 {
        return Err(type_error(format!("expected 0 arguments, got {given}")));
    }
    Ok(())
}

/// `__iter__()`.
pub(super) fn iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Wrapper, "__iter__")?;
    wrapper_no_args(args, "__iter__")?;
    check_closed(interp, &this)?;
    Ok(this)
}

/// `__next__()`: `self.readline()`, stopping at an empty line.
pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Wrapper, "__next__")?;
    wrapper_no_args(args, "__next__")?;
    let line = method(interp, &this, "readline", &[])?;
    if size_of(interp, &line)? <= 0 {
        return Err(PyError::named("StopIteration", String::new()));
    }
    Ok(line)
}

/// Whether `this` is an exact `io.BytesIO` / `io.StringIO` that the finalizer
/// queue is destroying. CPython's deallocators of those two types never run
/// the `IOBase` finalizer (only their subclasses' do), and closing an
/// in-memory stream that is going away has no visible effect, so the call is
/// skipped. An explicit `stream.__del__()` still closes the stream.
fn dying_exact_memory_stream(this: &Value) -> bool {
    let ValueKind::PyInstance(instance) = this.kind() else {
        return false;
    };
    let Ok(instance) = instance.try_borrow() else {
        return false;
    };
    instance.attrs.is_finalized()
        && instance
            .class
            .try_borrow()
            .is_ok_and(|class| matches!(class.error_name, Some("_io.BytesIO" | "_io.StringIO")))
}

/// `__del__()`: `iobase_finalize` — close a stream that is still open,
/// recording `self._finalizing = True` first and ignoring any error.
pub(super) fn del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Wrapper, "__del__")?;
    wrapper_no_args(args, "__del__")?;
    if dying_exact_memory_stream(&this) {
        return Ok(Value::none());
    }
    crate::builtin_modules::bz2::support::swallow(|| -> Result<()> {
        let closed = match lookup_attr(interp, &this, "closed") {
            Ok(Some(closed)) => interp.truthy_value(&closed),
            Ok(None) | Err(_) => return Ok(()),
        };
        if closed? {
            return Ok(());
        }
        let _ = crate::builtin_modules::bz2::support::swallow(|| {
            interp.assign_attr(this.clone(), "_finalizing", Value::bool_(true))
        });
        method(interp, &this, "close", &[]).map(|_| ())
    });
    Ok(Value::none())
}

/// `readline(size=-1, /)`: byte by byte through `self.read()`, peeking ahead
/// when the stream has a `peek()` method.
pub(super) fn readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, "readline")?;
    let values = fast_args(args, "_IOBase.readline", "readline", 1)?;
    let limit = optional_size(interp, values.first())?;
    let peek = lookup_attr(interp, &this, "peek")?;
    let mut buffer: Vec<u8> = Vec::new();
    while limit < 0 || (buffer.len() as i64) < limit {
        let mut readahead = 1i64;
        if let Some(peek) = &peek {
            let peeked = retry_eintr(interp, |interp| {
                call(interp, peek.clone(), &[Value::int(1)])
            })?;
            let Some(peeked_bytes) = bytes_of(&peeked) else {
                return Err(PyError::named(
                    "OSError",
                    format!(
                        "peek() should have returned a bytes object, not '{}'",
                        error_type_name_str(&peeked)
                    ),
                ));
            };
            if !peeked_bytes.is_empty() {
                let mut n = 0usize;
                while n < peeked_bytes.len() && (limit < 0 || (n as i64) < limit) {
                    n += 1;
                    if peeked_bytes[n - 1] == b'\n' {
                        break;
                    }
                }
                readahead = n as i64;
            }
        }
        let chunk = retry_eintr(interp, |interp| {
            method(interp, &this, "read", &[Value::int(readahead)])
        })?;
        let Some(chunk) = bytes_of(&chunk) else {
            return Err(PyError::named(
                "OSError",
                format!(
                    "read() should have returned a bytes object, not '{}'",
                    error_type_name_str(&chunk)
                ),
            ));
        };
        if chunk.is_empty() {
            break;
        }
        buffer.extend_from_slice(&chunk);
        if buffer.last() == Some(&b'\n') {
            break;
        }
    }
    Ok(Value::bytes(buffer))
}

/// `readlines(hint=-1, /)`: the lines of `iter(self)`, stopping once their
/// total size exceeds a positive `hint`.
pub(super) fn readlines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, "readlines")?;
    let values = fast_args(args, "_IOBase.readlines", "readlines", 1)?;
    let hint = optional_size(interp, values.first())?;
    let mut lines = Vec::new();
    let iterator = crate::interpreter::make_iterator(interp, &this)?;
    // `iter(self)` returned self: an exact file object's lines come from its
    // own `tp_iternext`, called directly as CPython's `list.extend` does.
    let native = if iterator.is_identical_to(&this) {
        NativeLines::of(&this)
    } else {
        None
    };
    let mut length = 0i64;
    loop {
        let line = match &native {
            Some(native) => native.next(interp, &this)?,
            None => interp.try_call_next(&iterator)?,
        };
        let Some(line) = line else {
            break;
        };
        lines.push(line.clone());
        if hint > 0 {
            let line_length = size_of(interp, &line)?;
            if line_length > hint - length {
                break;
            }
            length += line_length;
        }
    }
    Ok(Value::list(lines))
}

/// `writelines(lines, /)`: `self.write(line)` for each line.
pub(super) fn writelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, IO, Slot::Method, "writelines")?;
    let lines = one_arg(args, "_IOBase.writelines")?;
    check_closed(interp, &this)?;
    let mut iterator = ConsumerIterator::new(interp, &lines)?;
    let native_write = super::open::native_write(&this);
    while let Some(line) = iterator.next(interp)? {
        retry_eintr(interp, |interp| match native_write {
            Some(write) => write(
                interp,
                &[
                    ExpandedCallArg {
                        name: None,
                        value: this.clone(),
                    },
                    ExpandedCallArg {
                        name: None,
                        value: line.clone(),
                    },
                ],
            ),
            None => method(interp, &this, "write", std::slice::from_ref(&line)),
        })?;
    }
    Ok(Value::none())
}

/// The native `tp_iternext` of an exact, unmodified `TextIOWrapper` or
/// buffered reader, for loops that would otherwise call `__next__` through
/// the interpreter.
enum NativeLines {
    Text(Rc<super::text_io::TextShared>),
    Buffered(Rc<super::buffered::Shared>),
}

impl NativeLines {
    fn of(this: &Value) -> Option<Self> {
        if let Some(shared) = super::text_io::exact_line_source(this) {
            return Some(NativeLines::Text(shared));
        }
        super::buffered::exact_line_source(this).map(NativeLines::Buffered)
    }

    /// The next line, `None` at the end.
    fn next(&self, interp: &mut Interpreter, this: &Value) -> Result<Option<Value>> {
        match self {
            NativeLines::Text(shared) => super::text_io::exact_next_line(interp, this, shared),
            NativeLines::Buffered(shared) => super::buffered::exact_next_line(interp, this, shared),
        }
    }
}
