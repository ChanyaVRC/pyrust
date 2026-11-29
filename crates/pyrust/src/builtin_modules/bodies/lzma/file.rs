//! `lzma.LZMAFile`: `Lib/lzma.py`'s class, ported method by method, plus the
//! `io.IOBase` / `io.BufferedIOBase` defaults CPython's C base classes give
//! it (`readlines`, `writelines`, `readinto`, `__enter__`, `__iter__`,
//! `flush`, `isatty`, ...), which this runtime's `io` base classes do not
//! provide.
//!
//! The state the source keeps in `_fp`, `_closefp`, `_mode`, `_compressor`,
//! `_pos` and `_buffer` lives in an invisible native slot; the read side's
//! `BufferedReader(DecompressReader(fp, LZMADecompressor, ...))` pair is the
//! `bz2` port's generic [`Reader`] over the native `_lzma` decompressor.

use crate::ast::BinaryOp;
use crate::builtin_modules::_bz2::buffer_arg;
use crate::builtin_modules::_lzma::{
    CompressorState, DecompressError, DecompressorState, new_compressor, new_decompressor,
};
use crate::builtin_modules::bz2::reader::{BUFFER_SIZE, Reader, StreamDecompressor};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
use crate::error::{PyError, Result};
use crate::interpreter::{ConsumerIterator, ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

use super::support::{
    call, closed_error, compare, fill_view, global, hasattr, index_of, int_i64, io_closed_error,
    is_int, is_path_like, method, optional_ssize, repr_of, ssize_of, str_text, swallow, truthy,
    type_error, unsupported, value_error, whence_supported, writable_view,
};

const TP_NAME: &str = "LZMAFile";

pub(super) const MODE_CLOSED: i64 = 0;
pub(super) const MODE_READ: i64 = 1;
pub(super) const MODE_WRITE: i64 = 3;

impl StreamDecompressor for DecompressorState {
    type Error = DecompressError;

    fn restart(&self) -> Result<Self> {
        DecompressorState::restart(self)
    }

    fn at_eof(&self) -> bool {
        self.eof()
    }

    fn wants_input(&self) -> bool {
        self.needs_input()
    }

    fn unused(&self) -> &[u8] {
        self.unused_data()
    }

    fn decompress_chunk(
        &mut self,
        data: &[u8],
        max_length: i64,
    ) -> std::result::Result<Vec<u8>, DecompressError> {
        self.decompress(data, max_length)
    }

    /// `trailing_error=LZMAError`.
    fn is_trailing_error(error: &DecompressError) -> bool {
        matches!(error, DecompressError::Lzma(_))
    }
}

type LzmaReader = Reader<DecompressorState>;

enum Mode {
    Closed,
    Read(Box<LzmaReader>),
    Write {
        compressor: Option<CompressorState>,
        pos: i64,
    },
}

/// The instance state of an `LZMAFile`.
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
    qualname: "LZMAFile.__init__",
    params: &["self", "filename", "mode"],
    defaults: 2,
    kwonly: &["format", "check", "preset", "filters"],
    var_kw: false,
};
const SIG_CLOSE: Sig = sig("LZMAFile.close", &["self"], 0);
const SIG_FILENO: Sig = sig("LZMAFile.fileno", &["self"], 0);
const SIG_SEEKABLE: Sig = sig("LZMAFile.seekable", &["self"], 0);
const SIG_READABLE: Sig = sig("LZMAFile.readable", &["self"], 0);
const SIG_WRITABLE: Sig = sig("LZMAFile.writable", &["self"], 0);
const SIG_PEEK: Sig = sig("LZMAFile.peek", &["self", "size"], 1);
const SIG_READ: Sig = sig("LZMAFile.read", &["self", "size"], 1);
const SIG_READ1: Sig = sig("LZMAFile.read1", &["self", "size"], 1);
const SIG_READLINE: Sig = sig("LZMAFile.readline", &["self", "size"], 1);
const SIG_WRITE: Sig = sig("LZMAFile.write", &["self", "data"], 0);
const SIG_SEEK: Sig = sig("LZMAFile.seek", &["self", "offset", "whence"], 1);
const SIG_TELL: Sig = sig("LZMAFile.tell", &["self"], 0);

/// The receiver of a C-level (`io` base class) method.
fn receiver(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    args.first()
        .filter(|a| a.name.is_none())
        .map(|a| a.value.clone())
        .ok_or_else(|| type_error(format!("unbound method {name}() needs an argument")))
}

/// The single optional positional argument of a C-level method.
fn optional_positional(args: &[ExpandedCallArg], name: &str, default: Value) -> Result<Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!("{name}() takes no keyword arguments")));
    }
    match args.len() {
        0 | 1 => Ok(default),
        2 => Ok(args[1].value.clone()),
        n => Err(type_error(format!(
            "{name} expected at most 1 argument, got {}",
            n - 1
        ))),
    }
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
    f: impl FnOnce(&mut Interpreter, &mut LzmaReader, &Value) -> Result<R>,
) -> Result<R> {
    with_file(this, |st| {
        let fp = st.fp.clone();
        match &mut st.mode {
            Mode::Read(reader) => f(interp, reader, &fp),
            _ => Err(PyError::runtime("LZMAFile: not in read mode".into())),
        }
    })
}

/// `value != -1` through the comparison protocol.
fn differs_from_minus_one(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if is_int(value) {
        return Ok(int_i64(value) != Some(-1));
    }
    compare(interp, value, BinaryOp::Ne, &Value::int(-1))
}

/// `LZMAFile.__init__(self, filename=None, mode="r", *, format=None,
/// check=-1, preset=None, filters=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_INIT, args)?;
    let this = b.take_or_none(0);
    let filename = b.take_or_none(1);
    let mode = b.take_or(2, || Value::string("r"));
    let format = b.take_or_none(3);
    let check = b.take_or(4, || Value::int(-1));
    let preset = b.take_or_none(5);
    let filters = b.take_or_none(6);

    set_native_state(&this, FileState::closed())?;
    // `IOBase.__del__` closes (and so flushes) a file that is collected
    // while still open; make sure the finalizer queue is running.
    interp.arm_finalizers();

    let mode_text = str_text(&mode);
    let (open_mode, compressor) = match mode_text.as_deref() {
        Some(text @ ("r" | "rb")) => {
            if differs_from_minus_one(interp, &check)? {
                return Err(value_error(
                    "Cannot specify an integrity check when opening a file for reading",
                ));
            }
            if !preset.is_none() {
                return Err(value_error(
                    "Cannot specify a preset compression level when opening a file for reading",
                ));
            }
            (text, None)
        }
        Some(text @ ("w" | "wb" | "a" | "ab" | "x" | "xb")) => {
            let format = if format.is_none() {
                Value::int(crate::builtin_modules::_lzma::FORMAT_XZ)
            } else {
                format.clone()
            };
            let compressor = new_compressor(
                interp,
                Some(&format),
                Some(&check),
                Some(&preset),
                Some(&filters),
            )?;
            (text, Some(compressor))
        }
        _ => {
            let shown = repr_of(interp, &mode)?;
            return Err(value_error(format!("Invalid mode: {shown}")));
        }
    };

    let (fp, closefp) = if is_path_like(interp, &filename)? {
        let open_mode = if open_mode.contains('b') {
            open_mode.to_string()
        } else {
            format!("{open_mode}b")
        };
        let builtins = global("builtins")?;
        let opener = interp.get_attr(&builtins, "open")?;
        let fp = call(interp, opener, &[filename, Value::string(open_mode)])?;
        (fp, true)
    } else if hasattr(interp, &filename, "read")? || hasattr(interp, &filename, "write")? {
        (filename, false)
    } else {
        return Err(type_error(
            "filename must be a str, bytes, file or PathLike object",
        ));
    };

    let mode = match compressor {
        Some(compressor) => Mode::Write {
            compressor: Some(compressor),
            pos: 0,
        },
        None => {
            // `DecompressReader(self._fp, LZMADecompressor,
            // trailing_error=LZMAError, format=format, filters=filters)`.
            let format = if format.is_none() {
                Value::int(crate::builtin_modules::_lzma::FORMAT_AUTO)
            } else {
                format
            };
            match new_decompressor(interp, Some(&format), None, Some(&filters)) {
                Ok(decomp) => Mode::Read(Box::new(Reader::new(decomp))),
                Err(err) => {
                    if closefp {
                        swallow(|| method(interp, &fp, "close", &[]));
                    }
                    return Err(err);
                }
            }
        }
    };
    with_file(&this, |st| {
        *st = FileState { mode, fp, closefp };
        Ok(())
    })?;
    Ok(Value::none())
}

/// `LZMAFile.close()`.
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
                .and_then(|tail| method(interp, &fp, "write", &[Value::bytes(tail)]).map(drop)),
            None => Ok(()),
        },
    };
    let second = if closefp {
        method(interp, &fp, "close", &[]).map(drop)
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

/// `self.readable() and self._buffer.seekable()`.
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
    let size = b.take_or(1, || Value::int(-1));
    check_can_read(interp, &this)?;
    // `BufferedReader.peek(size=0, /)` only converts its argument.
    ssize_of(interp, &size)?;
    let data = with_reader(interp, &this, |interp, reader, fp| reader.peek(interp, fp))?;
    Ok(Value::bytes(data))
}

fn read_impl(interp: &mut Interpreter, this: &Value, size: &Value) -> Result<Vec<u8>> {
    check_can_read(interp, this)?;
    let n = optional_ssize(interp, size)?;
    if n < -1 {
        return Err(value_error("read length must be non-negative or -1"));
    }
    with_reader(interp, this, |interp, reader, fp| {
        reader.read(interp, fp, n)
    })
}

pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READ, args)?;
    let this = b.take_or_none(0);
    let size = b.take_or(1, || Value::int(-1));
    Ok(Value::bytes(read_impl(interp, &this, &size)?))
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

fn readline_impl(interp: &mut Interpreter, this: &Value, size: &Value) -> Result<Vec<u8>> {
    check_can_read(interp, this)?;
    let limit = optional_ssize(interp, size)?;
    with_reader(interp, this, |interp, reader, fp| {
        reader.readline(interp, fp, limit)
    })
}

pub(super) fn readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READLINE, args)?;
    let this = b.take_or_none(0);
    let size = b.take_or(1, || Value::int(-1));
    Ok(Value::bytes(readline_impl(interp, &this, &size)?))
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
            _ => Err(PyError::runtime("LZMAFile: not in write mode".into())),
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
    let whence = crate::builtin_modules::_bz2::c_int_arg(interp, &whence)?;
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

/// `IOBase.readlines(hint=-1, /)`: iterate the file through `readline`.
pub(super) fn readlines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "readlines")?;
    let hint = optional_positional(args, "readlines", Value::int(-1))?;
    let hint = optional_ssize(interp, &hint)?;
    if is_closed(&this)? {
        return Err(io_closed_error());
    }
    let mut lines = Vec::new();
    let mut length = 0i64;
    loop {
        let line = readline_impl(interp, &this, &Value::int(-1))?;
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
    Ok(Value::list(lines))
}

/// `IOBase.writelines(lines, /)`.
pub(super) fn writelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "writelines")?;
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error("writelines() takes no keyword arguments"));
    }
    let Some(seq) = args.get(1).map(|a| a.value.clone()) else {
        return Err(type_error(
            "writelines() takes exactly one argument (0 given)",
        ));
    };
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

/// `_bufferediobase_readinto_generic`: `self.read(len(b))` (or `read1`)
/// copied into `b`.
fn readinto_generic(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
    reader: &str,
) -> Result<Value> {
    let this = receiver(args, name)?;
    let Some(target) = args.get(1).map(|a| a.value.clone()) else {
        return Err(type_error(format!(
            "{name}() takes exactly one argument (0 given)"
        )));
    };
    let (view, len) = writable_view(interp, &target, name)?;
    let data = method(interp, &this, reader, &[Value::int(len as i64)])?;
    let ValueKind::Bytes(bytes) = data.kind() else {
        return Err(type_error("read() should return bytes"));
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

pub(super) fn readinto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    readinto_generic(interp, args, "readinto", "read")
}

pub(super) fn readinto1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    readinto_generic(interp, args, "readinto1", "read1")
}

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

/// `IOBase.flush()`: `LZMAFile.close` never marks the `IOBase` part of the
/// object closed, so this never raises.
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

/// `IOBase.__del__`: close a file that is still open, ignoring errors.
pub(super) fn del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__del__")?;
    if is_closed(&this).unwrap_or(true) {
        return Ok(Value::none());
    }
    swallow(|| method(interp, &this, "close", &[]));
    Ok(Value::none())
}
