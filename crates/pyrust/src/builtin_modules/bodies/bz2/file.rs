//! `bz2.BZ2File`: `Lib/bz2.py`'s class, ported method by method, plus the
//! `io.IOBase` / `io.BufferedIOBase` defaults CPython's C base classes give
//! it (`__enter__`, `__iter__`, `flush`, `isatty`, `readinto1`, ...), which
//! this runtime's `io` base classes do not provide.
//!
//! The state the source keeps in `_fp`, `_closefp`, `_mode`, `_compressor`,
//! `_pos` and `_buffer` lives in an invisible native slot; the read side's
//! `BufferedReader(DecompressReader(...))` pair is [`Reader`].

use crate::ast::BinaryOp;
use crate::builtin_modules::_bz2::{CompressorState, buffer_arg, c_int_arg};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
use crate::error::{PyError, Result};
use crate::interpreter::{ConsumerIterator, ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

use super::reader::{BUFFER_SIZE, Reader};
use super::support::{
    call, closed_error, compare, getattr_opt, global, hasattr, index_of, int_i64, io_closed_error,
    is_int, method, optional_ssize, repr_of, ssize_of, str_text, swallow, truthy, type_error,
    unsupported, value_error,
};

const TP_NAME: &str = "BZ2File";

pub(super) const MODE_CLOSED: i64 = 0;
pub(super) const MODE_READ: i64 = 1;
pub(super) const MODE_WRITE: i64 = 3;

enum Mode {
    Closed,
    Read(Box<Reader>),
    Write {
        compressor: Option<CompressorState>,
        pos: i64,
    },
}

/// The instance state of a `BZ2File`.
pub(super) struct FileState {
    mode: Mode,
    fp: Value,
    closefp: bool,
}

impl FileState {
    fn closed() -> Self {
        Self {
            mode: Mode::Closed,
            fp: Value::none(),
            closefp: false,
        }
    }
}

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_INIT: Sig = Sig {
    qualname: "BZ2File.__init__",
    params: &["self", "filename", "mode"],
    defaults: 1,
    kwonly: &["compresslevel"],
    var_kw: false,
};
const SIG_CLOSE: Sig = sig("BZ2File.close", &["self"], 0);
const SIG_FILENO: Sig = sig("BZ2File.fileno", &["self"], 0);
const SIG_SEEKABLE: Sig = sig("BZ2File.seekable", &["self"], 0);
const SIG_READABLE: Sig = sig("BZ2File.readable", &["self"], 0);
const SIG_WRITABLE: Sig = sig("BZ2File.writable", &["self"], 0);
const SIG_PEEK: Sig = sig("BZ2File.peek", &["self", "n"], 1);
const SIG_READ: Sig = sig("BZ2File.read", &["self", "size"], 1);
const SIG_READ1: Sig = sig("BZ2File.read1", &["self", "size"], 1);
const SIG_READINTO: Sig = sig("BZ2File.readinto", &["self", "b"], 0);
const SIG_READLINE: Sig = sig("BZ2File.readline", &["self", "size"], 1);
const SIG_READLINES: Sig = sig("BZ2File.readlines", &["self", "size"], 1);
const SIG_WRITE: Sig = sig("BZ2File.write", &["self", "data"], 0);
const SIG_WRITELINES: Sig = sig("BZ2File.writelines", &["self", "seq"], 0);
const SIG_SEEK: Sig = sig("BZ2File.seek", &["self", "offset", "whence"], 1);
const SIG_TELL: Sig = sig("BZ2File.tell", &["self"], 0);

/// The receiver of a C-level (`io` base class) method.
fn receiver(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    args.first()
        .filter(|a| a.name.is_none())
        .map(|a| a.value.clone())
        .ok_or_else(|| type_error(format!("unbound method {name}() needs an argument")))
}

fn with_file<R>(this: &Value, f: impl FnOnce(&mut FileState) -> Result<R>) -> Result<R> {
    with_native_state_mut(this, TP_NAME, f)
}

fn mode_code(this: &Value) -> Result<i64> {
    with_file(this, |st| {
        Ok(match st.mode {
            Mode::Closed => MODE_CLOSED,
            Mode::Read(_) => MODE_READ,
            Mode::Write { .. } => MODE_WRITE,
        })
    })
}

pub(super) fn is_closed(this: &Value) -> Result<bool> {
    Ok(mode_code(this)? == MODE_CLOSED)
}

/// `_check_not_closed`.
fn check_not_closed(this: &Value) -> Result<i64> {
    let code = mode_code(this)?;
    if code == MODE_CLOSED {
        return Err(closed_error());
    }
    Ok(code)
}

/// `_check_can_read`.
fn check_can_read(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if check_not_closed(this)? != MODE_READ {
        return Err(unsupported(interp, "File not open for reading"));
    }
    Ok(())
}

/// `_check_can_write`.
fn check_can_write(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if check_not_closed(this)? != MODE_WRITE {
        return Err(unsupported(interp, "File not open for writing"));
    }
    Ok(())
}

fn with_reader<R>(
    interp: &mut Interpreter,
    this: &Value,
    f: impl FnOnce(&mut Interpreter, &mut Reader, &Value) -> Result<R>,
) -> Result<R> {
    with_file(this, |st| {
        let fp = st.fp.clone();
        match &mut st.mode {
            Mode::Read(reader) => f(interp, reader, &fp),
            _ => Err(PyError::runtime("BZ2File: not in read mode".into())),
        }
    })
}

/// `isinstance(filename, (str, bytes, os.PathLike))`.
fn is_path_like(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    match value.kind() {
        ValueKind::Str(_) | ValueKind::Bytes(_) => Ok(true),
        ValueKind::None | ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::Float(_) => Ok(false),
        ValueKind::PyInstance(instance) => {
            if crate::interpreter::builtin_data_backing(value)
                .is_some_and(|b| matches!(b.kind(), ValueKind::Str(_) | ValueKind::Bytes(_)))
            {
                return Ok(true);
            }
            let class = std::rc::Rc::clone(&instance.borrow().class);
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

/// `BZ2File.__init__(self, filename, mode="r", *, compresslevel=9)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_INIT, args)?;
    let this = b.take_or_none(0);
    let filename = b.take_or_none(1);
    let mode = b.take_or(2, || Value::string("r"));
    let compresslevel = b.take_or(3, || Value::int(9));

    set_native_state(&this, FileState::closed())?;
    // `IOBase.__del__` closes (and so flushes) a file that is collected
    // while still open; make sure the finalizer queue is running.
    interp.arm_finalizers();

    let in_range = match int_i64(&compresslevel) {
        Some(level) if is_int(&compresslevel) => (1..=9).contains(&level),
        _ => {
            compare(interp, &Value::int(1), BinaryOp::Le, &compresslevel)?
                && compare(interp, &compresslevel, BinaryOp::Le, &Value::int(9))?
        }
    };
    if !in_range {
        return Err(value_error("compresslevel must be between 1 and 9"));
    }

    let (open_mode, read) = match str_text(&mode).as_deref() {
        Some("" | "r" | "rb") => ("rb", true),
        Some("w" | "wb") => ("wb", false),
        Some("x" | "xb") => ("xb", false),
        Some("a" | "ab") => ("ab", false),
        _ => {
            let shown = repr_of(interp, &mode)?;
            return Err(value_error(format!("Invalid mode: {shown}")));
        }
    };
    let compressor = if read {
        None
    } else {
        let level = c_int_arg(interp, &compresslevel)?;
        Some(CompressorState::new(level)?)
    };

    let (fp, closefp) = if is_path_like(interp, &filename)? {
        let opener = global("_builtin_open")?;
        let fp = call(interp, opener, &[filename, Value::string(open_mode)])?;
        (fp, true)
    } else if hasattr(interp, &filename, "read")? || hasattr(interp, &filename, "write")? {
        (filename, false)
    } else {
        return Err(type_error(
            "filename must be a str, bytes, file or PathLike object",
        ));
    };

    let mode = if read {
        Mode::Read(Box::new(Reader::new()))
    } else {
        Mode::Write { compressor, pos: 0 }
    };
    with_file(&this, |st| {
        *st = FileState { mode, fp, closefp };
        Ok(())
    })?;
    Ok(Value::none())
}

/// `BZ2File.close()`.
fn close_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    // Detach everything first: the source's `finally` clauses leave the
    // object closed whatever the underlying calls raise.
    let (mode, fp, closefp) = with_file(this, |st| {
        let old = std::mem::replace(st, FileState::closed());
        Ok((old.mode, old.fp, old.closefp))
    })?;
    let first = match mode {
        Mode::Closed => return Ok(Value::none()),
        Mode::Read(_) => Ok(()),
        Mode::Write { compressor, .. } => match compressor {
            Some(mut compressor) => compressor
                .flush()
                .and_then(|tail| method(interp, &fp, "write", &[Value::bytes(tail)]).map(|_| ())),
            None => Ok(()),
        },
    };
    let second = if closefp {
        method(interp, &fp, "close", &[]).map(|_| ())
    } else {
        Ok(())
    };
    second?;
    first?;
    Ok(Value::none())
}

pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CLOSE, args)?;
    let this = b.take_or_none(0);
    close_impl(interp, &this)
}

pub(super) fn closed(this: &Value) -> Result<Value> {
    Ok(Value::bool_(is_closed(this)?))
}

pub(super) fn fileno(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FILENO, args)?;
    let this = b.take_or_none(0);
    check_not_closed(&this)?;
    let fp = with_file(&this, |st| Ok(st.fp.clone()))?;
    method(interp, &fp, "fileno", &[])
}

fn seekable_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    if check_not_closed(this)? != MODE_READ {
        return Ok(Value::bool_(false));
    }
    let fp = with_file(this, |st| Ok(st.fp.clone()))?;
    method(interp, &fp, "seekable", &[])
}

pub(super) fn seekable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SEEKABLE, args)?;
    let this = b.take_or_none(0);
    seekable_impl(interp, &this)
}

pub(super) fn readable(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READABLE, args)?;
    let this = b.take_or_none(0);
    Ok(Value::bool_(check_not_closed(&this)? == MODE_READ))
}

pub(super) fn writable(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WRITABLE, args)?;
    let this = b.take_or_none(0);
    Ok(Value::bool_(check_not_closed(&this)? == MODE_WRITE))
}

pub(super) fn peek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PEEK, args)?;
    let this = b.take_or_none(0);
    let n = b.take_or(1, || Value::int(0));
    check_can_read(interp, &this)?;
    // `BufferedReader.peek(size=0, /)` only converts its argument.
    ssize_of(interp, &n)?;
    let data = with_reader(interp, &this, |interp, reader, fp| reader.peek(interp, fp))?;
    Ok(Value::bytes(data))
}

pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READ, args)?;
    let this = b.take_or_none(0);
    let size = b.take_or(1, || Value::int(-1));
    check_can_read(interp, &this)?;
    let n = optional_ssize(interp, &size)?;
    if n < -1 {
        return Err(value_error("read length must be non-negative or -1"));
    }
    let data = with_reader(interp, &this, |interp, reader, fp| {
        reader.read(interp, fp, n)
    })?;
    Ok(Value::bytes(data))
}

fn read1_impl(interp: &mut Interpreter, this: &Value, size: &Value) -> Result<Vec<u8>> {
    check_can_read(interp, this)?;
    let negative = match int_i64(size) {
        Some(n) if is_int(size) => n < 0,
        _ => compare(interp, size, BinaryOp::Lt, &Value::int(0))?,
    };
    let n = if negative {
        BUFFER_SIZE
    } else {
        let n = ssize_of(interp, size)?;
        usize::try_from(n).unwrap_or(BUFFER_SIZE)
    };
    with_reader(interp, this, |interp, reader, fp| {
        reader.read1(interp, fp, n)
    })
}

pub(super) fn read1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READ1, args)?;
    let this = b.take_or_none(0);
    let size = b.take_or(1, || Value::int(-1));
    Ok(Value::bytes(read1_impl(interp, &this, &size)?))
}

/// A writable byte view of `target` (`Py_buffer` with `"w*"`), as a flat
/// `memoryview` of format `'B'`, plus its length.
fn writable_view(interp: &mut Interpreter, target: &Value, fname: &str) -> Result<(Value, usize)> {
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
fn fill_view(interp: &mut Interpreter, view: &Value, data: Vec<u8>) -> Result<()> {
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

pub(super) fn readinto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READINTO, args)?;
    let this = b.take_or_none(0);
    let target = b.take_or_none(1);
    check_can_read(interp, &this)?;
    let (view, len) = writable_view(interp, &target, "readinto")?;
    let data = with_reader(interp, &this, |interp, reader, fp| {
        reader.read(interp, fp, len as i64)
    })?;
    let n = data.len();
    fill_view(interp, &view, data)?;
    Ok(Value::int(n as i64))
}

/// The `size` argument of `readline` / `readlines`: an `int`, or an object
/// with `__index__`.
fn integer_argument(interp: &mut Interpreter, size: Value) -> Result<Value> {
    if is_int(&size) {
        return Ok(size);
    }
    if !hasattr(interp, &size, "__index__")? {
        return Err(type_error("Integer argument expected"));
    }
    method(interp, &size, "__index__", &[])
}

pub(super) fn readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READLINE, args)?;
    let this = b.take_or_none(0);
    let size = integer_argument(interp, b.take_or(1, || Value::int(-1)))?;
    check_can_read(interp, &this)?;
    let limit = optional_ssize(interp, &size)?;
    let line = with_reader(interp, &this, |interp, reader, fp| {
        reader.readline(interp, fp, limit)
    })?;
    Ok(Value::bytes(line))
}

pub(super) fn readlines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READLINES, args)?;
    let this = b.take_or_none(0);
    let size = integer_argument(interp, b.take_or(1, || Value::int(-1)))?;
    check_can_read(interp, &this)?;
    let hint = optional_ssize(interp, &size)?;
    let lines = with_reader(interp, &this, |interp, reader, fp| {
        let mut lines = Vec::new();
        let mut length = 0i64;
        loop {
            let line = reader.readline(interp, fp, -1)?;
            if line.is_empty() {
                break;
            }
            let line_length = line.len() as i64;
            lines.push(Value::bytes(line));
            if hint > 0 {
                if line_length > hint - length {
                    break;
                }
                length += line_length;
            }
        }
        Ok(lines)
    })?;
    Ok(Value::list(lines))
}

/// The bytes of `data` for `write`: `bytes` / `bytearray`, or any object
/// supporting the buffer protocol (`memoryview(data)`).
fn write_data(interp: &mut Interpreter, data: &Value) -> Result<Vec<u8>> {
    match buffer_arg(interp, data) {
        Ok(bytes) => Ok(bytes.into_owned()),
        Err(_) => Err(type_error(format!(
            "memoryview: a bytes-like object is required, not '{}'",
            value_type_name_str(data)
        ))),
    }
}

pub(super) fn write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WRITE, args)?;
    let this = b.take_or_none(0);
    let data = b.take_or_none(1);
    check_can_write(interp, &this)?;
    let bytes = write_data(interp, &data)?;
    let length = bytes.len() as i64;
    let (fp, compressed) = with_file(&this, |st| {
        let fp = st.fp.clone();
        match &mut st.mode {
            Mode::Write {
                compressor: Some(compressor),
                ..
            } => Ok((fp, compressor.compress(&bytes)?)),
            _ => Err(PyError::runtime("BZ2File: not in write mode".into())),
        }
    })?;
    method(interp, &fp, "write", &[Value::bytes(compressed)])?;
    with_file(&this, |st| {
        if let Mode::Write { pos, .. } = &mut st.mode {
            *pos += length;
        }
        Ok(())
    })?;
    Ok(Value::int(length))
}

/// `IOBase.writelines(lines)`, which `BZ2File.writelines` delegates to.
pub(super) fn writelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WRITELINES, args)?;
    let this = b.take_or_none(0);
    let seq = b.take_or_none(1);
    if is_closed(&this)? {
        return Err(io_closed_error());
    }
    let mut iter = ConsumerIterator::new(interp, &seq)?;
    let write = interp.get_attr(&this, "write")?;
    while let Some(line) = iter.next(interp)? {
        call(interp, write.clone(), &[line])?;
    }
    Ok(Value::none())
}

/// Whether `whence` is one `BufferedReader.seek` accepts (`SEEK_DATA` /
/// `SEEK_HOLE` exist on POSIX systems).
fn whence_supported(whence: i64) -> bool {
    (0..=2).contains(&whence) || (cfg!(unix) && (whence == 3 || whence == 4))
}

pub(super) fn seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SEEK, args)?;
    let this = b.take_or_none(0);
    let offset = b.take_or_none(1);
    let whence = b.take_or(2, || Value::int(0));
    // `_check_can_seek`.
    if check_not_closed(&this)? != MODE_READ {
        return Err(unsupported(
            interp,
            "Seeking is only supported on files open for reading",
        ));
    }
    let seekable = seekable_impl(interp, &this)?;
    if !truthy(interp, &seekable)? {
        return Err(unsupported(
            interp,
            "The underlying file object does not support seeking",
        ));
    }
    // `BufferedReader.seek(target, whence=0, /)`.
    let whence = c_int_arg(interp, &whence)?;
    if !whence_supported(whence) {
        return Err(value_error(format!("whence value {whence} unsupported")));
    }
    let target = index_of(interp, &offset)?;
    let target = int_i64(&target).ok_or_else(|| {
        value_error(format!(
            "cannot fit '{}' into an offset-sized integer",
            value_type_name_str(&target)
        ))
    })?;
    let pos = with_reader(interp, &this, |interp, reader, fp| {
        reader.seek(interp, fp, target, whence)
    })?;
    Ok(Value::int(pos))
}

pub(super) fn tell(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TELL, args)?;
    let this = b.take_or_none(0);
    check_not_closed(&this)?;
    with_file(&this, |st| {
        Ok(Value::int(match &st.mode {
            Mode::Read(reader) => reader.tell(),
            Mode::Write { pos, .. } => *pos,
            Mode::Closed => 0,
        }))
    })
}

// ── `io.IOBase` / `io.BufferedIOBase` defaults ──────────────────────────────

pub(super) fn enter(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__enter__")?;
    if is_closed(&this)? {
        return Err(io_closed_error());
    }
    Ok(this)
}

pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__exit__")?;
    method(interp, &this, "close", &[])
}

pub(super) fn iter(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__iter__")?;
    if is_closed(&this)? {
        return Err(io_closed_error());
    }
    Ok(this)
}

pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__next__")?;
    let line = method(interp, &this, "readline", &[])?;
    let empty = match line.kind() {
        ValueKind::Bytes(bytes) => bytes.is_empty(),
        _ => {
            let n = call(
                interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&line),
            )?;
            int_i64(&n).is_none_or(|n| n <= 0)
        }
    };
    if empty {
        return Err(PyError::named("StopIteration", String::new()));
    }
    Ok(line)
}

pub(super) fn flush(args: &[ExpandedCallArg]) -> Result<Value> {
    receiver(args, "flush")?;
    Ok(Value::none())
}

pub(super) fn isatty(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "isatty")?;
    if is_closed(&this)? {
        return Err(io_closed_error());
    }
    Ok(Value::bool_(false))
}

pub(super) fn truncate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    receiver(args, "truncate")?;
    Err(unsupported(interp, "truncate"))
}

pub(super) fn detach(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    receiver(args, "detach")?;
    Err(unsupported(interp, "detach"))
}

pub(super) fn readinto1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "readinto1")?;
    let Some(target) = args.get(1).map(|a| a.value.clone()) else {
        return Err(type_error(
            "readinto1() takes exactly one argument (0 given)",
        ));
    };
    let (view, len) = writable_view(interp, &target, "readinto1")?;
    let data = method(interp, &this, "read1", &[Value::int(len as i64)])?;
    let ValueKind::Bytes(bytes) = data.kind() else {
        return Err(type_error("read1() should return bytes"));
    };
    let bytes = bytes.as_slice().to_vec();
    if bytes.len() > len {
        return Err(value_error(format!(
            "read() returned too much data: {len} bytes requested, {} returned",
            bytes.len()
        )));
    }
    let n = bytes.len();
    fill_view(interp, &view, bytes)?;
    Ok(Value::int(n as i64))
}

/// `IOBase.__del__`: close a file that is still open, ignoring errors.
pub(super) fn del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__del__")?;
    if is_closed(&this).unwrap_or(true) {
        return Ok(Value::none());
    }
    swallow(|| method(interp, &this, "close", &[]));
    Ok(Value::none())
}
