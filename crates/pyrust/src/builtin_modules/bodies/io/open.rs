//! `io.open()` (also `builtins.open()`) and `io.text_encoding()`: CPython
//! 3.12.3's `_io_open_impl` / `_io_text_encoding_impl`
//! (`Modules/_io/_iomodule.c`), plus the small helpers the concrete classes
//! share (`PyOS_FSPath`, the `Py_ReprEnter` guard of their reprs).

use crate::builtin_modules::_pickle::support::lookup_attr;
use crate::builtin_modules::bz2::support::{is_int, method, type_error};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, error_type_name_str};
use crate::value::{Value, ValueKind};

use super::buffered;
use super::classes::{self, IoClass};
use super::file_io;
use super::text_io::{self, TextArgs};

/// The arguments of `open()` after argument-clinic conversion.
pub(crate) struct OpenArgs<'a> {
    pub(crate) file: Value,
    pub(crate) mode: &'a str,
    pub(crate) buffering: i64,
    pub(crate) encoding: Option<&'a str>,
    pub(crate) errors: Option<&'a str>,
    pub(crate) newline: Option<&'a str>,
    pub(crate) closefd: bool,
    pub(crate) opener: Value,
}

/// `PyNumber_Check(value)`: an `int` / `float` / `complex`, or an object
/// whose type defines `__index__`, `__int__` or `__float__`.
fn is_number(value: &Value) -> bool {
    match value.kind() {
        ValueKind::Int(_)
        | ValueKind::Bool(_)
        | ValueKind::BigInt(_)
        | ValueKind::Float(_)
        | ValueKind::Complex(..) => true,
        ValueKind::PyInstance(instance) => {
            if is_int(value) {
                return true;
            }
            let Ok(instance) = instance.try_borrow() else {
                return false;
            };
            ["__index__", "__int__", "__float__"]
                .iter()
                .any(|name| crate::interpreter::lookup_class_attr(&instance.class, name).is_some())
        }
        _ => false,
    }
}

fn is_str_or_bytes(value: &Value) -> bool {
    match value.kind() {
        ValueKind::Str(_) | ValueKind::Bytes(_) => true,
        _ => crate::interpreter::builtin_data_backing(value)
            .is_some_and(|b| matches!(b.kind(), ValueKind::Str(_) | ValueKind::Bytes(_))),
    }
}

/// `PyOS_FSPath(value)`.
pub(super) fn fspath(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if is_str_or_bytes(value) {
        return Ok(value.clone());
    }
    let Some(func) = lookup_attr(interp, value, "__fspath__")? else {
        return Err(type_error(format!(
            "expected str, bytes or os.PathLike object, not {}",
            error_type_name_str(value)
        )));
    };
    let path = crate::builtin_modules::bz2::support::call(interp, func, &[])?;
    if !is_str_or_bytes(&path) {
        return Err(type_error(format!(
            "expected {}.__fspath__() to return str or bytes, not {}",
            error_type_name_str(value),
            error_type_name_str(&path)
        )));
    }
    Ok(path)
}

/// `Py_ReprEnter(this)` around `f`; a reentrant call raises
/// `RuntimeError("reentrant call inside <tp_name>.__repr__")`.
pub(super) fn with_repr_guard(
    interp: &mut Interpreter,
    this: &Value,
    tp_name: &str,
    f: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<Value> {
    let id = this
        .value_id()
        .or_else(|| this.object_id().as_int())
        .unwrap_or(0);
    let Some(_guard) = pyrust_core::enter_repr_cycle_guard(id) else {
        return Err(PyError::named(
            "RuntimeError",
            format!("reentrant call inside {tp_name}.__repr__"),
        ));
    };
    f(interp)
}

/// `repr(name)` under `this`'s repr guard (the buffered classes' repr).
pub(super) fn repr_guarded(
    interp: &mut Interpreter,
    this: &Value,
    tp_name: &str,
    name: &Value,
) -> Result<String> {
    let shown = with_repr_guard(interp, this, tp_name, |interp| {
        crate::builtin_modules::bz2::support::repr_of(interp, name).map(Value::string)
    })?;
    Ok(crate::builtin_modules::bz2::support::str_text(&shown).unwrap_or_default())
}

/// `PyErr_WarnEx(category, message, stacklevel)`: `warnings.warn(...)` on
/// behalf of the native function's caller.
fn warn(interp: &mut Interpreter, category: &str, message: &str, stacklevel: Value) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let category = crate::interpreter::lookup_exc_class(category)
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    method(
        interp,
        &warnings,
        "warn",
        &[Value::string(message), category, stacklevel],
    )?;
    Ok(())
}

/// The `EncodingWarning` an omitted `encoding` raises under
/// `-X warn_default_encoding` (`_io.text_encoding`, `TextIOWrapper()`).
pub(super) fn warn_default_encoding(interp: &mut Interpreter, stacklevel: Value) -> Result<()> {
    if interp.cold.runtime_config.warn_default_encoding == 0 {
        return Ok(());
    }
    warn(
        interp,
        "EncodingWarning",
        "'encoding' argument not specified",
        stacklevel,
    )
}

/// The flags of a decoded `open()` mode string.
#[derive(Default)]
struct Mode {
    creating: bool,
    reading: bool,
    writing: bool,
    appending: bool,
    updating: bool,
    text: bool,
    binary: bool,
}

fn decode_mode(mode: &str) -> Result<Mode> {
    let invalid = || PyError::named("ValueError", format!("invalid mode: '{mode}'"));
    let bytes = mode.as_bytes();
    let mut flags = Mode::default();
    for (i, &c) in bytes.iter().enumerate() {
        let slot = match c {
            b'x' => &mut flags.creating,
            b'r' => &mut flags.reading,
            b'w' => &mut flags.writing,
            b'a' => &mut flags.appending,
            b'+' => &mut flags.updating,
            b't' => &mut flags.text,
            b'b' => &mut flags.binary,
            _ => return Err(invalid()),
        };
        *slot = true;
        // c must not be duplicated.
        if bytes[i + 1..].contains(&c) {
            return Err(invalid());
        }
    }
    Ok(flags)
}

/// `_io_open_impl`.
pub(crate) fn open(interp: &mut Interpreter, args: OpenArgs<'_>) -> Result<Value> {
    open_impl(interp, args).map_err(|(error, _)| error)
}

/// `open(fd, ...)` for a descriptor the caller hands over: it is closed
/// whatever fails (once the raw `FileIO` exists, closing it closes `fd`).
pub(crate) fn open_owned_fd(
    interp: &mut Interpreter,
    fd: i64,
    args: OpenArgs<'_>,
) -> Result<Value> {
    let args = OpenArgs {
        file: Value::int(fd),
        closefd: true,
        ..args
    };
    open_impl(interp, args).map_err(|(error, raw_created)| {
        if !raw_created {
            let _ = crate::builtin_modules::os::close_fd_raw(fd);
        }
        error
    })
}

/// [`open`], also telling on failure whether the raw `FileIO` was created.
fn open_impl(
    interp: &mut Interpreter,
    args: OpenArgs<'_>,
) -> std::result::Result<Value, (PyError, bool)> {
    let OpenArgs {
        file,
        mode,
        buffering,
        encoding,
        errors,
        newline,
        closefd,
        opener,
    } = args;
    let (path_or_fd, flags, rawmode) =
        validate(interp, &file, mode, buffering, encoding, errors, newline)
            .map_err(|error| (error, false))?;

    // Create the Raw file stream.
    let raw = (|| -> Result<Value> {
        let file_io_class = classes::class(interp, IoClass::FileIO)?;
        let raw = classes::bare_instance(interp, &file_io_class);
        let raw_args: Vec<ExpandedCallArg> = [
            raw.clone(),
            path_or_fd,
            Value::string(&rawmode),
            Value::bool_(closefd),
            opener,
        ]
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
        file_io::init(interp, &raw_args)?;
        Ok(raw)
    })()
    .map_err(|error| (error, false))?;

    wrap(
        interp, &raw, &flags, mode, buffering, encoding, errors, newline,
    )
    .map_err(|error| {
        // The buffer (when built) closed the raw stream along with itself;
        // closing the raw stream again is a no-op.
        (close_on_error(interp, &raw, error), true)
    })
}

/// The checks `_io_open_impl` makes before it creates the raw stream:
/// `(path_or_fd, mode flags, rawmode)`.
fn validate(
    interp: &mut Interpreter,
    file: &Value,
    mode: &str,
    buffering: i64,
    encoding: Option<&str>,
    errors: Option<&str>,
    newline: Option<&str>,
) -> Result<(Value, Mode, String)> {
    let path_or_fd = if is_number(file) {
        file.clone()
    } else {
        let path = fspath(interp, file)?;
        if !is_str_or_bytes(&path) {
            let shown = crate::builtin_modules::bz2::support::repr_of(interp, file)?;
            return Err(type_error(format!("invalid file: {shown}")));
        }
        path
    };

    let flags = decode_mode(mode)?;
    let mut rawmode = String::with_capacity(5);
    for (on, c) in [
        (flags.creating, 'x'),
        (flags.reading, 'r'),
        (flags.writing, 'w'),
        (flags.appending, 'a'),
        (flags.updating, '+'),
    ] {
        if on {
            rawmode.push(c);
        }
    }

    // Parameters validation.
    let value_error = |message: &str| Err(PyError::named("ValueError", message.to_string()));
    if flags.text && flags.binary {
        return value_error("can't have text and binary mode at once");
    }
    let kinds = [
        flags.creating,
        flags.reading,
        flags.writing,
        flags.appending,
    ];
    if kinds.iter().filter(|on| **on).count() > 1 {
        return value_error("must have exactly one of create/read/write/append mode");
    }
    if flags.binary && encoding.is_some() {
        return value_error("binary mode doesn't take an encoding argument");
    }
    if flags.binary && errors.is_some() {
        return value_error("binary mode doesn't take an errors argument");
    }
    if flags.binary && newline.is_some() {
        return value_error("binary mode doesn't take a newline argument");
    }
    if flags.binary && buffering == 1 {
        warn(
            interp,
            "RuntimeWarning",
            "line buffering (buffering=1) isn't supported in binary mode, the default buffer size will be used",
            Value::int(1),
        )?;
    }
    Ok((path_or_fd, flags, rawmode))
}

/// The layers `_io_open_impl` puts over the raw stream.
#[allow(clippy::too_many_arguments)]
fn wrap(
    interp: &mut Interpreter,
    raw: &Value,
    flags: &Mode,
    mode: &str,
    mut buffering: i64,
    encoding: Option<&str>,
    errors: Option<&str>,
    newline: Option<&str>,
) -> Result<Value> {
    let value_error = |message: &str| Err(PyError::named("ValueError", message.to_string()));
    // Buffering.
    let mut isatty = false;
    if buffering < 0 {
        isatty = file_io::with_file(raw, |st| st.isatty())?;
    }
    let line_buffering = buffering == 1 || isatty;
    if line_buffering {
        buffering = -1;
    }
    if buffering < 0 {
        buffering = file_io::with_file(raw, |st| Ok(st.blksize))?;
    }
    if buffering < 0 {
        return value_error("invalid buffering size");
    }

    // If not buffering, return the raw file object.
    if buffering == 0 {
        if !flags.binary {
            return value_error("can't have unbuffered text I/O");
        }
        return Ok(raw.clone());
    }

    // Wrap into a buffered file.
    let class = if flags.updating {
        IoClass::BufferedRandom
    } else if flags.creating || flags.writing || flags.appending {
        IoClass::BufferedWriter
    } else if flags.reading {
        IoClass::BufferedReader
    } else {
        return Err(PyError::named(
            "ValueError",
            format!("unknown mode: '{mode}'"),
        ));
    };
    let buffer = buffered::create(interp, class, raw.clone(), buffering)?;

    // If binary, return the buffered file.
    if flags.binary {
        return Ok(buffer);
    }

    // Wrap into a TextIOWrapper.
    let wrapper = match text_io::create(
        interp,
        buffer.clone(),
        TextArgs {
            encoding: encoding.map(str::to_string),
            errors: errors.map(Value::string),
            newline: newline.map(str::to_string),
            line_buffering,
            write_through: false,
        },
    ) {
        Ok(wrapper) => wrapper,
        Err(error) => return Err(close_on_error(interp, &buffer, error)),
    };
    if let Err(error) = interp.assign_attr(wrapper.clone(), "mode", Value::string(mode)) {
        return Err(close_on_error(interp, &wrapper, error));
    }
    Ok(wrapper)
}

/// The `error:` path of `_io_open_impl`: `result.close()`, its own error
/// chained onto the pending one.
fn close_on_error(interp: &mut Interpreter, result: &Value, error: PyError) -> PyError {
    match method(interp, result, "close", &[]) {
        Ok(_) => error,
        Err(close_error) => buffered::chain(interp, error, close_error),
    }
}

/// A native `write(self, data)` method body.
pub(crate) type NativeWrite = fn(&mut Interpreter, &[ExpandedCallArg]) -> Result<Value>;

/// `target.name()` for the argument-less queries the wrappers forward to
/// their raw stream or buffer (`readable`, `writable`, `seekable`, `fileno`,
/// `isatty`). On an exact, unmodified `FileIO` / `Buffered*` with no
/// instance attribute shadowing `name`, the native method runs directly. The
/// result is the same as the method call, minus the bound-method round trip.
/// Anything else is looked up and called.
pub(super) fn call_forwarded(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = target.kind()
        && instance
            .try_borrow()
            .is_ok_and(|instance| !instance.attrs.contains_key(name))
        && let Some(kind) = classes::exact_unmodified_kind(target)
    {
        let args = [ExpandedCallArg {
            name: None,
            value: target.clone(),
        }];
        match kind {
            IoClass::FileIO => {
                let native: Option<NativeWrite> = match name {
                    "readable" => Some(file_io::readable),
                    "writable" => Some(file_io::writable),
                    "seekable" => Some(file_io::seekable),
                    "fileno" => Some(file_io::fileno),
                    "isatty" => Some(file_io::isatty),
                    _ => None,
                };
                if let Some(native) = native {
                    return native(interp, &args);
                }
            }
            // Only the names each class defines itself: a reader inherits
            // `IOBase.writable` and a writer `IOBase.readable`.
            IoClass::BufferedReader
                if matches!(name, "seekable" | "readable" | "fileno" | "isatty") =>
            {
                return buffered::forward(interp, &args, name);
            }
            IoClass::BufferedWriter
                if matches!(name, "seekable" | "writable" | "fileno" | "isatty") =>
            {
                return buffered::forward(interp, &args, name);
            }
            IoClass::BufferedRandom
                if matches!(
                    name,
                    "seekable" | "readable" | "writable" | "fileno" | "isatty"
                ) =>
            {
                return buffered::forward(interp, &args, name);
            }
            _ => {}
        }
    }
    method(interp, target, name, &[])
}

/// `file.write` when it certainly resolves to the native method of an exact,
/// unmodified `TextIOWrapper` / `BufferedWriter` / `BufferedRandom` (no
/// instance attribute shadows it): `print()` and `writelines()` call it
/// without building a bound method per call.
pub(crate) fn native_write(file: &Value) -> Option<NativeWrite> {
    let ValueKind::PyInstance(instance) = file.kind() else {
        return None;
    };
    if instance.try_borrow().ok()?.attrs.contains_key("write") {
        return None;
    }
    if classes::is_exact_unmodified(file, IoClass::TextIOWrapper) {
        return Some(text_io::write);
    }
    if classes::is_exact_unmodified(file, IoClass::BufferedWriter)
        || classes::is_exact_unmodified(file, IoClass::BufferedRandom)
    {
        return Some(buffered::write);
    }
    None
}

/// `io.text_encoding(encoding, stacklevel=2, /)`.
pub(super) fn text_encoding(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|arg| arg.name.is_some()) {
        return Err(type_error("_io.text_encoding() takes no keyword arguments"));
    }
    match args.len() {
        0 => {
            return Err(type_error(
                "text_encoding expected at least 1 argument, got 0",
            ));
        }
        1 | 2 => {}
        n => {
            return Err(type_error(format!(
                "text_encoding expected at most 2 arguments, got {n}"
            )));
        }
    }
    let stacklevel = match args.get(1) {
        Some(stacklevel) => Value::int(super::iobase::c_int(interp, &stacklevel.value)?),
        None => Value::int(2),
    };
    let encoding = &args[0].value;
    if !encoding.is_none() {
        return Ok(encoding.clone());
    }
    warn_default_encoding(interp, stacklevel)?;
    Ok(Value::string(if utf8_mode(interp) {
        "utf-8"
    } else {
        "locale"
    }))
}

/// The UTF-8 mode (`sys.flags.utf8_mode`) the runtime was started in.
pub(crate) fn utf8_mode(interp: &Interpreter) -> bool {
    interp.cold.runtime_config.utf8_mode != 0
}
