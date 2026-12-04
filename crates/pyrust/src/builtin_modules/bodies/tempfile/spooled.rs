//! `SpooledTemporaryFile`: a `BytesIO` / `TextIOWrapper(BytesIO())` that
//! rolls over to a real `TemporaryFile` past `max_size` or when a `fileno`
//! is needed.

use std::io::Write;

use crate::builtin_modules::json::args::{self, Sig};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, Value, ValueKind};

use super::support::{
    attr_is_true, call_kw, contains, getattr_opt, global, greater, hasattr, method, method_kw,
    receiver, set_attr, sig, text_wrapper_class, truthy, try_except, value_error, varargs,
};
use super::wrapper::text_encoding;

const SIG_INIT: Sig = sig(
    "SpooledTemporaryFile.__init__",
    &[
        "self",
        "max_size",
        "mode",
        "buffering",
        "encoding",
        "newline",
        "suffix",
        "prefix",
        "dir",
    ],
    8,
    &["errors"],
);
const SIG_SELF: [Sig; 14] = [
    sig("SpooledTemporaryFile.rollover", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.__enter__", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.__iter__", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.__del__", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.close", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.fileno", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.flush", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.isatty", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.readable", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.seekable", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.tell", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.writable", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.detach", &["self"], 0, &[]),
    sig("SpooledTemporaryFile.__next__", &["self"], 0, &[]),
];
const SIG_CHECK: Sig = sig("SpooledTemporaryFile._check", &["self", "file"], 0, &[]);
const SIG_EXIT: Sig = sig(
    "SpooledTemporaryFile.__exit__",
    &["self", "exc", "value", "tb"],
    0,
    &[],
);
const SIG_READINTO: Sig = sig("SpooledTemporaryFile.readinto", &["self", "b"], 0, &[]);
const SIG_READINTO1: Sig = sig("SpooledTemporaryFile.readinto1", &["self", "b"], 0, &[]);
const SIG_TRUNCATE: Sig = sig("SpooledTemporaryFile.truncate", &["self", "size"], 1, &[]);
const SIG_WRITE: Sig = sig("SpooledTemporaryFile.write", &["self", "s"], 0, &[]);
const SIG_WRITELINES: Sig = sig(
    "SpooledTemporaryFile.writelines",
    &["self", "iterable"],
    0,
    &[],
);

// Indexes into `SIG_SELF`.
pub(super) const M_ROLLOVER: usize = 0;
pub(super) const M_ENTER: usize = 1;
pub(super) const M_ITER: usize = 2;
pub(super) const M_DEL: usize = 3;
pub(super) const M_CLOSE: usize = 4;
pub(super) const M_FILENO: usize = 5;
pub(super) const M_FLUSH: usize = 6;
pub(super) const M_ISATTY: usize = 7;
pub(super) const M_READABLE: usize = 8;
pub(super) const M_SEEKABLE: usize = 9;
pub(super) const M_TELL: usize = 10;
pub(super) const M_WRITABLE: usize = 11;
pub(super) const M_DETACH: usize = 12;
pub(super) const M_NEXT: usize = 13;

/// Bind `def <method>(self)` and return `self`.
pub(super) fn bind_self(index: usize, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_SELF[index], args)?;
    Ok(b.take_or_none(0))
}

fn file_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    interp.get_attr(this, "_file")
}

/// `SpooledTemporaryFile.__init__(self, max_size=0, mode='w+b',
/// buffering=-1, encoding=None, newline=None, suffix=None, prefix=None,
/// dir=None, *, errors=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_INIT, args)?;
    let this = b.take_or_none(0);
    let max_size = b.take_or(1, || Value::int(0));
    let mode = b.take_or(2, || Value::string("w+b"));
    let buffering = b.take_or(3, || Value::int(-1));
    let mut encoding = b.take_or_none(4);
    let newline = b.take_or_none(5);
    let suffix = b.take_or_none(6);
    let prefix = b.take_or_none(7);
    let dir = b.take_or_none(8);
    let errors = b.take_or_none(9);

    // `__del__` closes (and warns about) a file collected while open.
    interp.arm_finalizers();

    let io = global("_io")?;
    let file = if contains(interp, &mode, &Value::string("b"))? {
        method(interp, &io, "BytesIO", &[])?
    } else {
        encoding = text_encoding(interp, encoding)?;
        let buffer = method(interp, &io, "BytesIO", &[])?;
        let wrapper = Value::py_class(text_wrapper_class(interp)?);
        call_kw(
            interp,
            wrapper,
            &[buffer],
            &[
                ("encoding", wrapper_encoding(&encoding)),
                ("errors", errors.clone()),
                ("newline", newline.clone()),
            ],
        )?
    };
    set_attr(interp, &this, "_file", file)?;
    set_attr(interp, &this, "_max_size", max_size)?;
    set_attr(interp, &this, "_rolled", Value::bool_(false))?;
    let temporary_file_args = Value::dict(PyDict::default());
    for (key, value) in [
        ("mode", mode),
        ("buffering", buffering),
        ("suffix", suffix),
        ("prefix", prefix),
        ("encoding", encoding),
        ("newline", newline),
        ("dir", dir),
        ("errors", errors),
    ] {
        temporary_file_args.dict_insert(PyKey::str_from(key), value)?;
    }
    set_attr(interp, &this, "_TemporaryFileArgs", temporary_file_args)?;
    Ok(Value::none())
}

/// The encoding the in-memory `TextIOWrapper` is built with.  `"locale"` is
/// what `open()` of this runtime resolves to `UTF-8`, so the in-memory file
/// and the file it rolls over to report the same encoding.
fn wrapper_encoding(encoding: &Value) -> Value {
    match encoding.as_str() {
        Some("locale") => Value::string("UTF-8"),
        _ => encoding.clone(),
    }
}

/// `SpooledTemporaryFile._check(self, file)`.
pub(super) fn check(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CHECK, args)?;
    let this = b.take_or_none(0);
    let file = b.take_or_none(1);
    if attr_is_true(interp, &this, "_rolled")? {
        return Ok(Value::none());
    }
    let max_size = interp.get_attr(&this, "_max_size")?;
    if truthy(interp, &max_size)? {
        let position = method(interp, &file, "tell", &[])?;
        if greater(interp, &position, &max_size)? {
            method(interp, &this, "rollover", &[])?;
        }
    }
    Ok(Value::none())
}

/// `SpooledTemporaryFile.rollover(self)`.
pub(super) fn rollover(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    if attr_is_true(interp, this, "_rolled")? {
        return Ok(Value::none());
    }
    let file = file_of(interp, this)?;
    let temporary_file_args = interp.get_attr(this, "_TemporaryFileArgs")?;
    let temporary_file = global("TemporaryFile")?;
    // `TemporaryFile(**self._TemporaryFileArgs)`.
    let items = method(interp, &temporary_file_args, "items", &[])?;
    let mut kwargs = Vec::new();
    for item in interp.collect_iterable(&items)? {
        let pair = interp.collect_iterable(&item)?;
        let [key, value] = <[Value; 2]>::try_from(pair)
            .map_err(|_| value_error("not enough values to unpack (expected 2)"))?;
        let key = key
            .as_str()
            .ok_or_else(|| PyError::named("TypeError", "keywords must be strings".to_string()))?
            .to_string();
        kwargs.push(ExpandedCallArg {
            name: Some(key),
            value,
        });
    }
    let newfile = interp.call_function_expanded(temporary_file, &kwargs)?;
    set_attr(interp, this, "_file", newfile.clone())?;
    interp.delete_attr(this.clone(), "_TemporaryFileArgs")?;

    let pos = method(interp, &file, "tell", &[])?;
    if let Some(buffer) = getattr_opt(interp, &newfile, "buffer")? {
        let raw = method(interp, &file, "detach", &[])?;
        let data = method(interp, &raw, "getvalue", &[])?;
        method(interp, &buffer, "write", &[data])?;
    } else if hasattr(interp, &file, "buffer")? {
        // This runtime's text files have no `buffer`: put the encoded bytes
        // of the in-memory `TextIOWrapper` straight into the new file's
        // descriptor, as `newfile.buffer.write(...)` does in CPython. (An
        // in-memory `BytesIO` has a `detach()` too, inherited from
        // `io.BufferedIOBase`, but no `buffer`.)
        let raw = method(interp, &file, "detach", &[])?;
        let data = method(interp, &raw, "getvalue", &[])?;
        method(interp, &newfile, "flush", &[])?;
        let fd = method(interp, &newfile, "fileno", &[])?;
        write_descriptor(&fd, &data)?;
    } else {
        let data = method(interp, &file, "getvalue", &[])?;
        method(interp, &newfile, "write", &[data])?;
    }
    method(interp, &newfile, "seek", &[pos, Value::int(0)])?;

    set_attr(interp, this, "_rolled", Value::bool_(true))?;
    Ok(Value::none())
}

/// Write `data` (bytes) to the descriptor `fd` of the `os` module's table.
fn write_descriptor(fd: &Value, data: &Value) -> Result<()> {
    let fd = fd.as_int().ok_or_else(|| {
        PyError::named("TypeError", "fileno() returned a non-integer".to_string())
    })?;
    let ValueKind::Bytes(bytes) = data.kind() else {
        return Err(PyError::named(
            "TypeError",
            "getvalue() returned a non-bytes".to_string(),
        ));
    };
    let mut file = crate::builtin_modules::os::clone_fd(fd)
        .map_err(|err| PyError::from_io_error(&err, None))?;
    file.write_all(bytes)
        .map_err(|err| PyError::from_io_error(&err, None))
}

pub(super) fn rollover_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind_self(M_ROLLOVER, args)?;
    rollover(interp, &this)
}

/// `SpooledTemporaryFile.__enter__(self)`.
pub(super) fn enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind_self(M_ENTER, args)?;
    let file = file_of(interp, &this)?;
    if attr_is_true(interp, &file, "closed")? {
        return Err(value_error("Cannot enter context with closed file"));
    }
    Ok(this)
}

/// `SpooledTemporaryFile.__exit__(self, exc, value, tb)`.
pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_EXIT, args)?;
    let this = b.take_or_none(0);
    let file = file_of(interp, &this)?;
    method(interp, &file, "close", &[])?;
    Ok(Value::none())
}

/// `SpooledTemporaryFile.__iter__(self)`: `self._file.__iter__()`.
pub(super) fn iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind_self(M_ITER, args)?;
    let file = file_of(interp, &this)?;
    method(interp, &file, "__iter__", &[])
}

/// `IOBase.__next__(self)`, which `SpooledTemporaryFile` inherits in
/// CPython; this runtime's `io.IOBase` has no methods.
pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind_self(M_NEXT, args)?;
    let line = method(interp, &this, "readline", &[])?;
    if truthy(interp, &line)? {
        Ok(line)
    } else {
        Err(PyError::named("StopIteration", String::new()))
    }
}

/// `SpooledTemporaryFile.__del__(self)`.
pub(super) fn del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind_self(M_DEL, args)?;
    if attr_is_true(interp, &this, "closed")? {
        return Ok(Value::none());
    }
    let shown = super::support::repr_of(interp, &this)?;
    let warnings = global("_warnings")?;
    let category = crate::interpreter::lookup_exc_class("ResourceWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    method_kw(
        interp,
        &warnings,
        "warn",
        &[Value::string(format!("Unclosed file {shown}")), category],
        &[("stacklevel", Value::int(2)), ("source", this.clone())],
    )?;
    method(interp, &this, "close", &[])?;
    Ok(Value::none())
}

/// A method that forwards to `self._file.<name>()` with no arguments.
pub(super) fn delegate0(
    interp: &mut Interpreter,
    index: usize,
    name: &str,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind_self(index, args)?;
    let file = file_of(interp, &this)?;
    method(interp, &file, name, &[])
}

/// `SpooledTemporaryFile.fileno(self)`.
pub(super) fn fileno(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind_self(M_FILENO, args)?;
    method(interp, &this, "rollover", &[])?;
    let file = file_of(interp, &this)?;
    method(interp, &file, "fileno", &[])
}

/// A property that reads `self._file.<name>` (`closed`, `encoding`,
/// `errors`, `newlines`).
pub(super) fn delegate_attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    let file = file_of(interp, this)?;
    interp.get_attr(&file, name)
}

/// `SpooledTemporaryFile.mode` (a property).
pub(super) fn mode(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let file = file_of(interp, this)?;
    match try_except(interp, &["AttributeError"], |interp| {
        interp.get_attr(&file, "mode")
    })? {
        Ok(mode) => Ok(mode),
        Err(_) => {
            let args = interp.get_attr(this, "_TemporaryFileArgs")?;
            crate::builtin_modules::operator::getitem_value(interp, args, Value::string("mode"))
        }
    }
}

/// `SpooledTemporaryFile.name` (a property).
pub(super) fn name(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let file = file_of(interp, this)?;
    Ok(getattr_opt(interp, &file, "name")?.unwrap_or_else(Value::none))
}

/// `def <name>(self, *args): return self._file.<name>(*args)`.
pub(super) fn delegate_varargs(
    interp: &mut Interpreter,
    qualname: &str,
    name: &str,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = receiver(args, qualname)?;
    let rest = varargs(qualname, rest)?;
    let file = file_of(interp, this)?;
    method(interp, &file, name, &rest)
}

/// `def readinto[1](self, b): return self._file.readinto[1](b)`.
pub(super) fn readinto(
    interp: &mut Interpreter,
    one: bool,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(if one { &SIG_READINTO1 } else { &SIG_READINTO }, args)?;
    let this = b.take_or_none(0);
    let target = b.take_or_none(1);
    let file = file_of(interp, &this)?;
    method(
        interp,
        &file,
        if one { "readinto1" } else { "readinto" },
        &[target],
    )
}

/// `SpooledTemporaryFile.truncate(self, size=None)`.
pub(super) fn truncate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_TRUNCATE, args)?;
    let this = b.take_or_none(0);
    let size = b.take_or_none(1);
    if size.is_none() {
        let file = file_of(interp, &this)?;
        return method(interp, &file, "truncate", &[]);
    }
    let max_size = interp.get_attr(&this, "_max_size")?;
    if greater(interp, &size, &max_size)? {
        method(interp, &this, "rollover", &[])?;
    }
    let file = file_of(interp, &this)?;
    method(interp, &file, "truncate", &[size])
}

/// `SpooledTemporaryFile.write(self, s)` / `writelines(self, iterable)`.
pub(super) fn write(
    interp: &mut Interpreter,
    lines: bool,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(if lines { &SIG_WRITELINES } else { &SIG_WRITE }, args)?;
    let this = b.take_or_none(0);
    let data = b.take_or_none(1);
    let file = file_of(interp, &this)?;
    let rv = method(
        interp,
        &file,
        if lines { "writelines" } else { "write" },
        &[data],
    )?;
    method(interp, &this, "_check", &[file])?;
    Ok(rv)
}
