//! `gzip.GzipFile`: `Lib/gzip.py`'s class, ported method by method, plus the
//! `io.IOBase` / `io.BufferedIOBase` defaults CPython's C base classes give
//! it (`__enter__`, `__iter__`, `readlines`, `writelines`, `readinto`, ...),
//! which this runtime's `io` base classes do not provide.
//!
//! The attributes the source keeps on the instance (`mode`, `name`,
//! `fileobj`, `myfileobj` and, when writing, `crc`, `size`, `offset`,
//! `compress`, ...) stay instance attributes, read and updated where the
//! source does.  The `_buffer` objects live in an invisible native slot: the
//! read side's `BufferedReader(_GzipReader(...))` pair is [`Reader`], the
//! write side's `BufferedWriter(_WriteBufferStream(self))` is the pending
//! byte buffer of [`Mode::Write`].

use crate::ast::BinaryOp;
use crate::builtin_modules::_bz2::{buffer_arg, c_int_arg};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ConsumerIterator, ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str,
};
use crate::value::{Value, ValueKind};

use super::header::FNAME;
use super::reader::{BUFFER_SIZE, Reader};
use super::support::{
    call, closed_error, compare, ebadf, fill_view, getattr_opt, global_attr, hasattr, index_of,
    int_i64, io_closed_error, is_int, method, optional_ssize, pack_u32, repr_of, ssize_of,
    str_text, swallow, truthy, type_error, unsupported, value_error, whence_supported,
    writable_view,
};

const TP_NAME: &str = "GzipFile";

pub(super) const READ: i64 = 1;
pub(super) const WRITE: i64 = 2;

/// `gzip._WRITE_BUFFER_SIZE` (`4 * io.DEFAULT_BUFFER_SIZE`), the size of the
/// write side's `BufferedWriter`.
pub(super) const WRITE_BUFFER_SIZE: usize = 4 * BUFFER_SIZE;

/// `_COMPRESS_LEVEL_FAST` / `_COMPRESS_LEVEL_BEST`.
const COMPRESS_LEVEL_FAST: i64 = 1;
const COMPRESS_LEVEL_BEST: i64 = 9;

/// The `self._buffer` of a `GzipFile`.
enum Mode {
    /// `__init__` has not got as far as choosing a mode.
    Unset,
    Read(Box<Reader>),
    /// The `BufferedWriter`'s pending bytes.
    Write(Vec<u8>),
}

/// The instance state of a `GzipFile`.
pub(super) struct FileState {
    mode: Mode,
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

const SIG_INIT: Sig = sig(
    "GzipFile.__init__",
    &[
        "self",
        "filename",
        "mode",
        "compresslevel",
        "fileobj",
        "mtime",
    ],
    5,
);
const SIG_REPR: Sig = sig("GzipFile.__repr__", &["self"], 0);
const SIG_TELL: Sig = sig("GzipFile.tell", &["self"], 0);
const SIG_WRITE: Sig = sig("GzipFile.write", &["self", "data"], 0);
const SIG_READ: Sig = sig("GzipFile.read", &["self", "size"], 1);
const SIG_READ1: Sig = sig("GzipFile.read1", &["self", "size"], 1);
const SIG_PEEK: Sig = sig("GzipFile.peek", &["self", "n"], 0);
const SIG_CLOSE: Sig = sig("GzipFile.close", &["self"], 0);
const SIG_FLUSH: Sig = sig("GzipFile.flush", &["self", "zlib_mode"], 1);
const SIG_FILENO: Sig = sig("GzipFile.fileno", &["self"], 0);
const SIG_REWIND: Sig = sig("GzipFile.rewind", &["self"], 0);
const SIG_READABLE: Sig = sig("GzipFile.readable", &["self"], 0);
const SIG_WRITABLE: Sig = sig("GzipFile.writable", &["self"], 0);
const SIG_SEEKABLE: Sig = sig("GzipFile.seekable", &["self"], 0);
const SIG_SEEK: Sig = sig("GzipFile.seek", &["self", "offset", "whence"], 1);
const SIG_READLINE: Sig = sig("GzipFile.readline", &["self", "size"], 1);

fn with_file<R>(this: &Value, f: impl FnOnce(&mut FileState) -> Result<R>) -> Result<R> {
    with_native_state_mut(this, TP_NAME, f)
}

fn with_reader<R>(
    interp: &mut Interpreter,
    this: &Value,
    f: impl FnOnce(&mut Interpreter, &mut Reader) -> Result<R>,
) -> Result<R> {
    with_file(this, |st| match &mut st.mode {
        Mode::Read(reader) => f(interp, reader),
        _ => Err(PyError::runtime("GzipFile: not in read mode".into())),
    })
}

/// `self.mode == READ` / `self.mode == WRITE` from the native buffer.
fn mode_code(this: &Value) -> Result<i64> {
    with_file(this, |st| {
        Ok(match st.mode {
            Mode::Unset => 0,
            Mode::Read(_) => READ,
            Mode::Write(_) => WRITE,
        })
    })
}

/// `self.fileobj`.
fn fileobj(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    interp.get_attr(this, "fileobj")
}

/// The `closed` property: `self.fileobj is None`.
pub(super) fn is_closed(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    Ok(fileobj(interp, this)?.is_none())
}

/// `_compression.BaseStream._check_not_closed`.
fn check_not_closed(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if is_closed(interp, this)? {
        return Err(closed_error());
    }
    Ok(())
}

/// `iobase_check_closed`: the C `io` classes' closed check.
fn io_check_closed(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let closed = interp.get_attr(this, "closed")?;
    if truthy(interp, &closed)? {
        return Err(io_closed_error());
    }
    Ok(())
}

/// The receiver of a C-level (`io` base class) method.
fn receiver(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    args.first()
        .filter(|a| a.name.is_none())
        .map(|a| a.value.clone())
        .ok_or_else(|| type_error(format!("unbound method {name}() needs an argument")))
}

// ── mode strings ────────────────────────────────────────────────────────────

/// `needle in mode`.
fn mode_contains(interp: &mut Interpreter, mode: &Value, needle: &str) -> Result<bool> {
    if let Some(text) = str_text(mode) {
        return Ok(text.contains(needle));
    }
    let result = interp.eval_in(mode.clone(), Value::string(needle))?;
    truthy(interp, &result)
}

/// `mode.startswith(prefixes)`.
fn mode_startswith(interp: &mut Interpreter, mode: &Value, prefixes: &[&str]) -> Result<bool> {
    if let Some(text) = str_text(mode) {
        return Ok(prefixes.iter().any(|p| text.starts_with(p)));
    }
    let prefixes = Value::tuple(prefixes.iter().map(|p| Value::string(*p)).collect());
    let result = method(interp, mode, "startswith", &[prefixes])?;
    truthy(interp, &result)
}

fn invalid_mode(interp: &mut Interpreter, mode: &Value) -> PyError {
    match repr_of(interp, mode) {
        Ok(shown) => value_error(format!("Invalid mode: {shown}")),
        Err(err) => err,
    }
}

/// `isinstance(value, (str, bytes))`.
fn is_str_or_bytes(value: &Value) -> bool {
    let is = |v: &Value| matches!(v.kind(), ValueKind::Str(_) | ValueKind::Bytes(_));
    is(value) || crate::interpreter::builtin_data_backing(value).is_some_and(|b| is(&b))
}

// ── __init__ ────────────────────────────────────────────────────────────────

/// `GzipFile.__init__(self, filename=None, mode=None, compresslevel=9,
/// fileobj=None, mtime=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_INIT, args)?;
    let this = b.take_or_none(0);
    let filename = b.take_or_none(1);
    let mut mode = b.take_or_none(2);
    let compresslevel = b.take_or(3, || Value::int(COMPRESS_LEVEL_BEST));
    let mut fileobj = b.take_or_none(4);
    let mtime = b.take_or_none(5);

    set_native_state(&this, FileState { mode: Mode::Unset })?;
    // `IOBase.__del__` closes (and so flushes) a file that is collected
    // while still open; make sure the finalizer queue is running.
    interp.arm_finalizers();

    let has_mode = truthy(interp, &mode)?;
    if has_mode && (mode_contains(interp, &mode, "t")? || mode_contains(interp, &mode, "U")?) {
        return Err(invalid_mode(interp, &mode));
    }
    if has_mode && !mode_contains(interp, &mode, "b")? {
        mode = match str_text(&mode) {
            Some(text) => Value::string(text + "b"),
            None => interp.eval_binary(mode, BinaryOp::Add, Value::string("b"))?,
        };
    }
    if fileobj.is_none() {
        let open = global_attr(interp, "builtins", "open")?;
        let open_mode = if has_mode {
            mode.clone()
        } else {
            Value::string("rb")
        };
        fileobj = call(interp, open, &[filename.clone(), open_mode])?;
        interp.assign_attr(this.clone(), "myfileobj", fileobj.clone())?;
    }
    let filename = if filename.is_none() {
        let name = getattr_opt(interp, &fileobj, "name")?.unwrap_or_else(|| Value::string(""));
        if is_str_or_bytes(&name) {
            name
        } else {
            Value::string("")
        }
    } else {
        let fspath = global_attr(interp, "os", "fspath")?;
        call(interp, fspath, &[filename])?
    };
    let origmode_is_none = mode.is_none();
    if origmode_is_none {
        mode = getattr_opt(interp, &fileobj, "mode")?.unwrap_or_else(|| Value::string("rb"));
    }

    let write = if mode_startswith(interp, &mode, &["r"])? {
        interp.assign_attr(this.clone(), "mode", Value::int(READ))?;
        let reader = Reader::new(fileobj.clone())?;
        with_file(&this, |st| {
            st.mode = Mode::Read(Box::new(reader));
            Ok(())
        })?;
        interp.assign_attr(this.clone(), "name", filename)?;
        false
    } else if mode_startswith(interp, &mode, &["w", "a", "x"])? {
        if origmode_is_none {
            warn_future(interp)?;
        }
        interp.assign_attr(this.clone(), "mode", Value::int(WRITE))?;
        // `_init_write(filename)`.
        for (name, value) in [
            ("name", filename),
            ("crc", Value::int(0)),
            ("size", Value::int(0)),
            ("writebuf", Value::list(Vec::new())),
            ("bufsize", Value::int(0)),
            ("offset", Value::int(0)),
        ] {
            interp.assign_attr(this.clone(), name, value)?;
        }
        let compressobj = global_attr(interp, "zlib", "compressobj")?;
        // `zlib.compressobj(compresslevel, zlib.DEFLATED, -zlib.MAX_WBITS,
        // zlib.DEF_MEM_LEVEL, 0)`.
        let compress = call(
            interp,
            compressobj,
            &[
                compresslevel.clone(),
                Value::int(8),
                Value::int(-15),
                Value::int(8),
                Value::int(0),
            ],
        )?;
        interp.assign_attr(this.clone(), "compress", compress)?;
        interp.assign_attr(this.clone(), "_write_mtime", mtime)?;
        interp.assign_attr(
            this.clone(),
            "_buffer_size",
            Value::int(WRITE_BUFFER_SIZE as i64),
        )?;
        with_file(&this, |st| {
            st.mode = Mode::Write(Vec::with_capacity(WRITE_BUFFER_SIZE));
            Ok(())
        })?;
        true
    } else {
        return Err(invalid_mode(interp, &mode));
    };

    interp.assign_attr(this.clone(), "fileobj", fileobj)?;

    if write {
        write_gzip_header(interp, &this, &compresslevel)?;
    }
    Ok(Value::none())
}

/// `warnings.warn("GzipFile was opened for writing, ...", FutureWarning, 2)`.
/// The source's level 2 is the caller of `__init__`; a native `__init__`
/// has no frame of its own, so that caller is level 1 here.  (The VM only
/// publishes its current line for direct `warnings.warn` calls, so the
/// reported `lineno` of a warning raised from native code can be stale.)
fn warn_future(interp: &mut Interpreter) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = lookup_exc_class("FutureWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call(
        interp,
        warn,
        &[
            Value::string(
                "GzipFile was opened for writing, but this will change in future Python \
                 releases.  Specify the mode argument for opening it for writing.",
            ),
            category,
            Value::int(1),
        ],
    )?;
    Ok(())
}

/// The FNAME field: `os.path.basename(self.name)`, Latin-1 encoded (names
/// that cannot be are left out), minus a `.gz` suffix.
fn header_fname(interp: &mut Interpreter, this: &Value) -> Result<Vec<u8>> {
    let name = interp.get_attr(this, "name")?;
    let basename = global_attr(interp, "os", "path")?;
    let basename = method(interp, &basename, "basename", &[name])?;
    let mut fname = match basename.kind() {
        ValueKind::Bytes(bytes) => bytes.as_slice().to_vec(),
        _ => match str_text(&basename) {
            Some(text) => {
                // RFC 1952 requires the FNAME field to be Latin-1.
                if text.chars().all(|c| u32::from(c) <= 0xff) {
                    text.chars().map(|c| u32::from(c) as u8).collect()
                } else {
                    Vec::new()
                }
            }
            None => {
                let encoded = method(interp, &basename, "encode", &[Value::string("latin-1")])?;
                super::support::read_result(interp, &encoded)?
            }
        },
    };
    if fname.ends_with(b".gz") {
        fname.truncate(fname.len() - 3);
    }
    Ok(fname)
}

/// `GzipFile._write_gzip_header(compresslevel)`.
fn write_gzip_header(interp: &mut Interpreter, this: &Value, compresslevel: &Value) -> Result<()> {
    let fp = fileobj(interp, this)?;
    let write = |interp: &mut Interpreter, data: Vec<u8>| -> Result<()> {
        method(interp, &fp, "write", &[Value::bytes(data)]).map(|_| ())
    };
    write(interp, b"\x1f\x8b".to_vec())?; // magic header
    write(interp, b"\x08".to_vec())?; // compression method
    let fname = header_fname(interp, this)?;
    let flags = if fname.is_empty() { 0 } else { FNAME };
    write(interp, vec![flags])?;
    let mut mtime = interp.get_attr(this, "_write_mtime")?;
    if mtime.is_none() {
        let time = global_attr(interp, "time", "time")?;
        mtime = call(interp, time, &[])?;
    }
    let mtime = call(interp, Value::builtin_function("int"), &[mtime])?;
    let packed = pack_u32(interp, &mtime)?;
    write(interp, packed)?;
    let xfl = if compare(
        interp,
        compresslevel,
        BinaryOp::Eq,
        &Value::int(COMPRESS_LEVEL_BEST),
    )? {
        2
    } else if compare(
        interp,
        compresslevel,
        BinaryOp::Eq,
        &Value::int(COMPRESS_LEVEL_FAST),
    )? {
        4
    } else {
        0
    };
    write(interp, vec![xfl])?;
    write(interp, vec![0xff])?;
    if !fname.is_empty() {
        let mut field = fname;
        field.push(0);
        write(interp, field)?;
    }
    Ok(())
}

// ── properties and __repr__ ─────────────────────────────────────────────────

/// The `mtime` property: `self._buffer.raw._last_mtime`.
pub(super) fn mtime(this: &Value) -> Result<Value> {
    with_file(this, |st| match &st.mode {
        Mode::Read(reader) => Ok(reader
            .last_mtime()
            .map_or_else(Value::none, |m| Value::int(i64::from(m)))),
        Mode::Write(_) => Err(PyError::named(
            "AttributeError",
            "'_WriteBufferStream' object has no attribute '_last_mtime'",
        )),
        Mode::Unset => Err(PyError::named(
            "AttributeError",
            "'GzipFile' object has no attribute '_buffer'",
        )),
    })
}

pub(super) fn closed(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    Ok(Value::bool_(is_closed(interp, this)?))
}

/// `'<gzip ' + repr(self.fileobj)[1:-1] + ' ' + hex(id(self)) + '>'`.
pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_REPR, args)?;
    let this = b.take_or_none(0);
    let fp = fileobj(interp, &this)?;
    let s = repr_of(interp, &fp)?;
    let chars: Vec<char> = s.chars().collect();
    let inner: String = if chars.len() >= 2 {
        chars[1..chars.len() - 1].iter().collect()
    } else {
        String::new()
    };
    let id = call(interp, Value::builtin_function("id"), &[this])?;
    let hex = call(interp, Value::builtin_function("hex"), &[id])?;
    let hex = str_text(&hex).unwrap_or_default();
    Ok(Value::string(format!("<gzip {inner} {hex}>")))
}

// ── writing ─────────────────────────────────────────────────────────────────

/// `GzipFile._write_raw(data)`, which the `BufferedWriter` flushes into.
fn write_raw(interp: &mut Interpreter, this: &Value, data: Vec<u8>) -> Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let length = data.len() as i64;
    let fp = fileobj(interp, this)?;
    let write = interp.get_attr(&fp, "write")?;
    let compress = interp.get_attr(this, "compress")?;
    let data = Value::bytes(data);
    let compressed = method(interp, &compress, "compress", std::slice::from_ref(&data))?;
    call(interp, write, &[compressed])?;

    let size = interp.get_attr(this, "size")?;
    let size = add_int(interp, size, length)?;
    interp.assign_attr(this.clone(), "size", size)?;

    let crc = interp.get_attr(this, "crc")?;
    let crc = match int_i64(&crc).filter(|_| is_int(&crc)) {
        Some(value) => {
            let ValueKind::Bytes(bytes) = data.kind() else {
                unreachable!("write_raw data is bytes")
            };
            Value::int(i64::from(crate::builtin_modules::zlib::crc32_bytes(
                bytes.as_slice(),
                value as u32,
            )))
        }
        None => {
            let crc32 = global_attr(interp, "zlib", "crc32")?;
            call(interp, crc32, &[data, crc])?
        }
    };
    interp.assign_attr(this.clone(), "crc", crc)?;

    let offset = interp.get_attr(this, "offset")?;
    let offset = add_int(interp, offset, length)?;
    interp.assign_attr(this.clone(), "offset", offset)?;
    Ok(())
}

/// `value + n` (`+=` on the source's integer counters).
fn add_int(interp: &mut Interpreter, value: Value, n: i64) -> Result<Value> {
    if let Some(sum) = int_i64(&value)
        .filter(|_| matches!(value.kind(), ValueKind::Int(_)))
        .and_then(|v| v.checked_add(n))
    {
        return Ok(Value::int(sum));
    }
    interp.eval_binary(value, BinaryOp::Add, Value::int(n))
}

/// `self._buffer.flush()` on the write side.
fn flush_write_buffer(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let pending = with_file(this, |st| match &mut st.mode {
        Mode::Write(buf) => Ok(std::mem::take(buf)),
        _ => Ok(Vec::new()),
    })?;
    write_raw(interp, this, pending)
}

/// `BufferedWriter.write(data)` over `_write_raw`.
fn buffered_write(interp: &mut Interpreter, this: &Value, data: &[u8]) -> Result<()> {
    let fits = with_file(this, |st| match &mut st.mode {
        Mode::Write(buf) if buf.len() + data.len() <= WRITE_BUFFER_SIZE => {
            buf.extend_from_slice(data);
            Ok(true)
        }
        _ => Ok(false),
    })?;
    if fits {
        return Ok(());
    }
    // First write the current buffer, then the data itself (whole when it
    // does not fit in an empty buffer either).
    flush_write_buffer(interp, this)?;
    if data.len() > WRITE_BUFFER_SIZE {
        return write_raw(interp, this, data.to_vec());
    }
    with_file(this, |st| {
        if let Mode::Write(buf) = &mut st.mode {
            buf.extend_from_slice(data);
        }
        Ok(())
    })
}

pub(super) fn write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WRITE, args)?;
    let this = b.take_or_none(0);
    let data = b.take_or_none(1);
    check_not_closed(interp, &this)?;
    if mode_code(&this)? != WRITE {
        return Err(ebadf(interp, "write() on read-only GzipFile object"));
    }
    let bytes = buffer_arg(interp, &data)?;
    buffered_write(interp, &this, &bytes)?;
    Ok(Value::int(bytes.len() as i64))
}

pub(super) fn flush(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FLUSH, args)?;
    let this = b.take_or_none(0);
    let zlib_mode = b.take_or(1, || Value::int(2));
    check_not_closed(interp, &this)?;
    if mode_code(&this)? == WRITE {
        flush_write_buffer(interp, &this)?;
        // Ensure the compressor's buffer is flushed.
        let fp = fileobj(interp, &this)?;
        let write = interp.get_attr(&fp, "write")?;
        let compress = interp.get_attr(&this, "compress")?;
        let tail = method(interp, &compress, "flush", &[zlib_mode])?;
        call(interp, write, &[tail])?;
        let fp = fileobj(interp, &this)?;
        method(interp, &fp, "flush", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_CLOSE, args)?;
    let this = b.take_or_none(0);
    close_impl(interp, &this)
}

fn close_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let fp = fileobj(interp, this)?;
    if fp.is_none() {
        return Ok(Value::none());
    }
    let body = (|| -> Result<()> {
        match mode_code(this)? {
            WRITE => {
                flush_write_buffer(interp, this)?;
                let write = interp.get_attr(&fp, "write")?;
                let compress = interp.get_attr(this, "compress")?;
                let tail = method(interp, &compress, "flush", &[])?;
                call(interp, write, &[tail])?;
                let crc = interp.get_attr(this, "crc")?;
                let packed = pack_u32(interp, &crc)?;
                method(interp, &fp, "write", &[Value::bytes(packed)])?;
                // self.size may exceed 2 GiB, or even 4 GiB.
                let size = interp.get_attr(this, "size")?;
                let size = interp.eval_binary(size, BinaryOp::BitAnd, Value::int(0xffff_ffff))?;
                let packed = pack_u32(interp, &size)?;
                method(interp, &fp, "write", &[Value::bytes(packed)])?;
            }
            READ => with_reader(interp, this, |_, reader| {
                reader.close();
                Ok(())
            })?,
            _ => {}
        }
        Ok(())
    })();
    // `finally:`
    let cleanup = (|| -> Result<()> {
        interp.assign_attr(this.clone(), "fileobj", Value::none())?;
        let myfileobj = interp.get_attr(this, "myfileobj")?;
        if truthy(interp, &myfileobj)? {
            interp.assign_attr(this.clone(), "myfileobj", Value::none())?;
            method(interp, &myfileobj, "close", &[])?;
        }
        Ok(())
    })();
    cleanup?;
    body?;
    Ok(Value::none())
}

// ── reading ─────────────────────────────────────────────────────────────────

/// `_check_not_closed()` plus the `OSError(EBADF)` a write-only file raises.
fn check_can_read(interp: &mut Interpreter, this: &Value, what: &str) -> Result<()> {
    check_not_closed(interp, this)?;
    if mode_code(this)? != READ {
        return Err(ebadf(
            interp,
            &format!("{what}() on write-only GzipFile object"),
        ));
    }
    Ok(())
}

pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READ, args)?;
    let this = b.take_or_none(0);
    let size = b.take_or(1, || Value::int(-1));
    check_can_read(interp, &this, "read")?;
    // `BufferedReader.read(size=-1, /)`.
    let n = optional_ssize(interp, &size)?;
    if n < -1 {
        return Err(value_error("read length must be non-negative or -1"));
    }
    let data = with_reader(interp, &this, |interp, reader| reader.read(interp, n))?;
    Ok(Value::bytes(data))
}

pub(super) fn read1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READ1, args)?;
    let this = b.take_or_none(0);
    let size = b.take_or(1, || Value::int(-1));
    check_can_read(interp, &this, "read1")?;
    // `if size < 0: size = io.DEFAULT_BUFFER_SIZE`.
    let negative = match int_i64(&size) {
        Some(n) if is_int(&size) => n < 0,
        _ => compare(interp, &size, BinaryOp::Lt, &Value::int(0))?,
    };
    // `BufferedReader.read1(size=-1, /)`.
    let n = if negative {
        BUFFER_SIZE
    } else {
        let n = ssize_of(interp, &size)?;
        usize::try_from(n).unwrap_or(BUFFER_SIZE)
    };
    let data = with_reader(interp, &this, |interp, reader| reader.read1(interp, n))?;
    Ok(Value::bytes(data))
}

pub(super) fn peek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PEEK, args)?;
    let this = b.take_or_none(0);
    let n = b.take_or_none(1);
    check_can_read(interp, &this, "peek")?;
    // `BufferedReader.peek(size=0, /)` only converts its argument.
    ssize_of(interp, &n)?;
    let data = with_reader(interp, &this, |interp, reader| reader.peek(interp))?;
    Ok(Value::bytes(data))
}

/// `IOBase.readline` on the write side's `BufferedWriter`: it has no `peek`
/// or `read` of its own, so `_BufferedIOBase.read` refuses.
fn writer_readline(interp: &mut Interpreter, size: &Value) -> Result<Value> {
    optional_ssize(interp, size)?;
    Err(unsupported(interp, "read"))
}

pub(super) fn readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READLINE, args)?;
    let this = b.take_or_none(0);
    let size = b.take_or(1, || Value::int(-1));
    check_not_closed(interp, &this)?;
    if mode_code(&this)? != READ {
        return writer_readline(interp, &size);
    }
    // `BufferedReader.readline(size=-1, /)`.
    let limit = optional_ssize(interp, &size)?;
    let line = with_reader(interp, &this, |interp, reader| {
        reader.readline(interp, limit)
    })?;
    Ok(Value::bytes(line))
}

// ── positioning ─────────────────────────────────────────────────────────────

pub(super) fn tell(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_TELL, args)?;
    let this = b.take_or_none(0);
    check_not_closed(interp, &this)?;
    // `self._buffer.flush()`; a `BufferedReader` only flushes its raw stream.
    flush_write_buffer(interp, &this)?;
    // `super().tell()`: `IOBase.tell` is `self.seek(0, 1)`.
    method(interp, &this, "seek", &[Value::int(0), Value::int(1)])
}

pub(super) fn rewind(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_REWIND, args)?;
    let this = b.take_or_none(0);
    if mode_code(&this)? != READ {
        return Err(PyError::named("OSError", "Can't rewind in write mode"));
    }
    with_reader(interp, &this, |interp, reader| reader.seek(interp, 0, 0))?;
    Ok(Value::none())
}

pub(super) fn seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SEEK, args)?;
    let this = b.take_or_none(0);
    let offset = b.take_or_none(1);
    let whence = b.take_or(2, || Value::int(0));
    match mode_code(&this)? {
        WRITE => {
            check_not_closed(interp, &this)?;
            // Flush buffer to ensure validity of self.offset.
            flush_write_buffer(interp, &this)?;
            let mut offset = offset;
            if !compare(interp, &whence, BinaryOp::Eq, &Value::int(0))? {
                if compare(interp, &whence, BinaryOp::Eq, &Value::int(1))? {
                    let current = interp.get_attr(&this, "offset")?;
                    offset = interp.eval_binary(current, BinaryOp::Add, offset)?;
                } else {
                    return Err(value_error("Seek from end not supported"));
                }
            }
            let current = interp.get_attr(&this, "offset")?;
            if compare(interp, &offset, BinaryOp::Lt, &current)? {
                return Err(PyError::named("OSError", "Negative seek in write mode"));
            }
            let count = interp.eval_binary(offset, BinaryOp::Sub, current)?;
            let count = index_of(interp, &count)?;
            let count = int_i64(&count).unwrap_or(0).max(0) as u64;
            let chunk_size = WRITE_BUFFER_SIZE as u64;
            let write = interp.get_attr(&this, "write")?;
            if count >= chunk_size {
                let chunk = Value::bytes(vec![0u8; WRITE_BUFFER_SIZE]);
                for _ in 0..count / chunk_size {
                    call(interp, write.clone(), std::slice::from_ref(&chunk))?;
                }
            }
            let rest = Value::bytes(vec![0u8; (count % chunk_size) as usize]);
            call(interp, write, &[rest])?;
        }
        READ => {
            check_not_closed(interp, &this)?;
            return buffered_seek(interp, &this, &offset, &whence);
        }
        _ => {}
    }
    interp.get_attr(&this, "offset")
}

/// `BufferedReader.seek(target, whence=0, /)`.
fn buffered_seek(
    interp: &mut Interpreter,
    this: &Value,
    offset: &Value,
    whence: &Value,
) -> Result<Value> {
    let whence = c_int_arg(interp, whence)?;
    if !whence_supported(whence) {
        return Err(value_error(format!("whence value {whence} unsupported")));
    }
    let target = index_of(interp, offset)?;
    let target = int_i64(&target).ok_or_else(|| {
        value_error(format!(
            "cannot fit '{}' into an offset-sized integer",
            value_type_name_str(&target)
        ))
    })?;
    let pos = with_reader(interp, this, |interp, reader| {
        reader.seek(interp, target, whence)
    })?;
    Ok(Value::int(pos))
}

// ── simple queries ──────────────────────────────────────────────────────────

fn mode_attr_is(interp: &mut Interpreter, this: &Value, code: i64) -> Result<Value> {
    let mode = interp.get_attr(this, "mode")?;
    let result = interp.eval_binary(mode, BinaryOp::Eq, Value::int(code))?;
    Ok(result)
}

pub(super) fn readable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READABLE, args)?;
    let this = b.take_or_none(0);
    mode_attr_is(interp, &this, READ)
}

pub(super) fn writable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WRITABLE, args)?;
    let this = b.take_or_none(0);
    mode_attr_is(interp, &this, WRITE)
}

pub(super) fn seekable(args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&SIG_SEEKABLE, args)?;
    Ok(Value::bool_(true))
}

pub(super) fn fileno(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FILENO, args)?;
    let this = b.take_or_none(0);
    let fp = fileobj(interp, &this)?;
    method(interp, &fp, "fileno", &[])
}

// ── `io.IOBase` / `io.BufferedIOBase` defaults ──────────────────────────────

pub(super) fn enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__enter__")?;
    io_check_closed(interp, &this)?;
    Ok(this)
}

pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__exit__")?;
    method(interp, &this, "close", &[])
}

pub(super) fn iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__iter__")?;
    io_check_closed(interp, &this)?;
    Ok(this)
}

/// Whether `line` (a `readline()` result) is empty.
fn is_empty_line(interp: &mut Interpreter, line: &Value) -> Result<bool> {
    Ok(match line.kind() {
        ValueKind::Bytes(bytes) => bytes.is_empty(),
        _ => {
            let n = call(
                interp,
                Value::builtin_function("len"),
                std::slice::from_ref(line),
            )?;
            int_i64(&n).is_none_or(|n| n <= 0)
        }
    })
}

pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__next__")?;
    let line = method(interp, &this, "readline", &[])?;
    if is_empty_line(interp, &line)? {
        return Err(PyError::named("StopIteration", String::new()));
    }
    Ok(line)
}

/// `IOBase.readlines(hint=-1, /)`.
pub(super) fn readlines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "readlines")?;
    let hint = args
        .get(1)
        .map_or_else(|| Value::int(-1), |a| a.value.clone());
    let hint = optional_ssize(interp, &hint)?;
    io_check_closed(interp, &this)?;
    let readline = interp.get_attr(&this, "readline")?;
    let mut lines = Vec::new();
    let mut length = 0i64;
    loop {
        let line = call(interp, readline.clone(), &[])?;
        if is_empty_line(interp, &line)? {
            break;
        }
        let line_length = match line.kind() {
            ValueKind::Bytes(bytes) => bytes.len() as i64,
            _ => {
                let n = call(
                    interp,
                    Value::builtin_function("len"),
                    std::slice::from_ref(&line),
                )?;
                int_i64(&n).unwrap_or(0)
            }
        };
        lines.push(line);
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
    let Some(seq) = args.get(1).map(|a| a.value.clone()) else {
        return Err(type_error(
            "writelines() takes exactly one argument (0 given)",
        ));
    };
    io_check_closed(interp, &this)?;
    let mut iter = ConsumerIterator::new(interp, &seq)?;
    let write = interp.get_attr(&this, "write")?;
    while let Some(line) = iter.next(interp)? {
        call(interp, write.clone(), &[line])?;
    }
    Ok(Value::none())
}

/// `_bufferediobase_readinto_generic`: `self.read(len(b))` / `self.read1(...)`
/// copied into `b`.
fn readinto_generic(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
) -> Result<Value> {
    let this = receiver(args, name)?;
    let Some(target) = args.get(1).map(|a| a.value.clone()) else {
        return Err(type_error(format!(
            "{name}() takes exactly one argument (0 given)"
        )));
    };
    let (view, len) = writable_view(interp, &target, name)?;
    let read = if name == "readinto1" { "read1" } else { "read" };
    let data = method(interp, &this, read, &[Value::int(len as i64)])?;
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
    readinto_generic(interp, args, "readinto")
}

pub(super) fn readinto1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    readinto_generic(interp, args, "readinto1")
}

pub(super) fn isatty(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "isatty")?;
    io_check_closed(interp, &this)?;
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
    let open = swallow(|| {
        let closed = interp.get_attr(&this, "closed")?;
        truthy(interp, &closed)
    }) == Some(false);
    if open {
        swallow(|| method(interp, &this, "close", &[]));
    }
    Ok(Value::none())
}

/// Whether `value` has a `read` or `write` attribute (`gzip.open`'s
/// file-object test).
pub(super) fn is_file_object(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    Ok(hasattr(interp, value, "read")? || hasattr(interp, value, "write")?)
}
