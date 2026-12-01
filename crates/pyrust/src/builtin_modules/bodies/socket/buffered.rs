//! `_io.BufferedReader`, `_io.BufferedWriter` and `_io.BufferedRWPair`
//! (`Modules/_io/bufferedio.c`) over any raw stream, for `socket.makefile()`.
//!
//! This runtime's `io` has no buffered classes, so `socket` carries hidden
//! native ones reporting `_io` as their module.  They follow the C
//! algorithms for a non-seekable raw stream: `read(n)` loops until `n` bytes
//! or EOF (whole blocks straight from the raw stream, the tail through the
//! buffer), `read1()` / `peek()` do at most one raw read, `readline()` scans
//! the buffer before refilling it, and `write()` buffers until the buffer
//! would overflow.  The raw stream is called through its methods
//! (`readinto()`, `write()`, `close()`, ...), so `SocketIO` subclasses and
//! `ssl.SSLSocket` streams work unchanged.

use crate::builtin_modules::bz2::support::{
    call, fill_view, getattr_opt, int_i64, method, optional_ssize, read_result, repr_of, ssize_of,
    swallow, truthy, unsupported, whence_supported, writable_view,
};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
use crate::builtin_modules::threading::support::try_catch;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

use super::socket_io::iobase_readlines;

const DEFAULT_BUFFER_SIZE: i64 = 8192;

/// The buffered state of a reader or writer.
struct Buffered {
    /// `None` once detached.
    raw: Option<Value>,
    size: usize,
    writable: bool,
    /// Read-ahead: `rbuf[rpos..]`.
    rbuf: Vec<u8>,
    rpos: usize,
    /// Pending writes.
    wbuf: Vec<u8>,
}

impl Buffered {
    fn readahead(&self) -> usize {
        self.rbuf.len() - self.rpos
    }

    fn reset_read(&mut self) {
        self.rbuf.clear();
        self.rpos = 0;
    }

    fn take(&mut self, n: usize) -> Vec<u8> {
        let n = n.min(self.readahead());
        let out = self.rbuf[self.rpos..self.rpos + n].to_vec();
        self.rpos += n;
        out
    }
}

/// The two halves of a `BufferedRWPair`.
struct Pair {
    reader: Value,
    writer: Value,
}

const TP: &str = "_io.Buffered";

fn with<R>(this: &Value, f: impl FnOnce(&mut Buffered) -> Result<R>) -> Result<R> {
    with_native_state_mut(this, TP, f)
}

fn value_error(msg: &str) -> PyError {
    PyError::named("ValueError", msg.to_string())
}

fn receiver(args: &[ExpandedCallArg]) -> Result<(Value, &[ExpandedCallArg])> {
    match args.split_first() {
        Some((first, rest)) if first.name.is_none() => Ok((first.value.clone(), rest)),
        _ => Err(PyError::named(
            "TypeError",
            "descriptor needs an '_io._Buffered' object",
        )),
    }
}

/// Positional-only C arguments (`METH_FASTCALL` clinic signatures).
fn c_args(name: &str, args: &[ExpandedCallArg], max: usize) -> Result<(Value, Vec<Value>)> {
    let (this, rest) = receiver(args)?;
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            format!("{name}() takes no keyword arguments"),
        ));
    }
    if rest.len() > max {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{name} expected at most {max} argument{}, got {}",
                if max == 1 { "" } else { "s" },
                rest.len()
            ),
        ));
    }
    Ok((this, rest.iter().map(|a| a.value.clone()).collect()))
}

/// `CHECK_INITIALIZED`: the raw stream, unless detached.
fn raw_of(this: &Value) -> Result<Value> {
    with(this, |st| {
        st.raw
            .clone()
            .ok_or_else(|| value_error("raw stream has been detached"))
    })
}

/// `raw.closed`.
fn raw_closed(interp: &mut Interpreter, raw: &Value) -> Result<bool> {
    let closed = interp.get_attr(raw, "closed")?;
    truthy(interp, &closed)
}

/// `CHECK_CLOSED(self, msg)`: closed with nothing buffered to read.
fn check_closed(interp: &mut Interpreter, this: &Value, msg: &str) -> Result<Value> {
    let raw = raw_of(this)?;
    if raw_closed(interp, &raw)? && with(this, |st| Ok(st.readahead()))? == 0 {
        return Err(value_error(msg));
    }
    Ok(raw)
}

/// `_bufferedreader_raw_read`: `Ok(None)` when the raw stream would block.
fn raw_read(interp: &mut Interpreter, raw: &Value, len: usize) -> Result<Option<Vec<u8>>> {
    let buffer = call(
        interp,
        Value::builtin_function("bytearray"),
        &[Value::int(len as i64)],
    )?;
    let res = method(interp, raw, "readinto", std::slice::from_ref(&buffer))?;
    if res.is_none() {
        return Ok(None);
    }
    let n = crate::builtin_modules::bz2::support::index_of(interp, &res)
        .map_err(|_| value_error("readinto() should return an integer"))?;
    let n = int_i64(&n).unwrap_or(-1);
    if n < 0 || n as usize > len {
        return Err(PyError::named(
            "OSError",
            format!(
                "raw readinto() returned invalid length {n} (should have been between 0 and {len})"
            ),
        ));
    }
    let mut data = read_result(interp, &buffer)?;
    data.truncate(n as usize);
    Ok(Some(data))
}

/// `_bufferedreader_fill_buffer`: one raw read into the free buffer space.
fn fill(interp: &mut Interpreter, this: &Value, raw: &Value) -> Result<Option<usize>> {
    let want = with(this, |st| Ok(st.size.saturating_sub(st.rbuf.len())))?;
    let Some(data) = raw_read(interp, raw, want)? else {
        return Ok(None);
    };
    let n = data.len();
    with(this, |st| {
        st.rbuf.extend_from_slice(&data);
        Ok(())
    })?;
    Ok(Some(n))
}

/// Flush a writer's pending bytes before a read on the same object.
fn flush_if_writable(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if with(this, |st| Ok(st.writable && !st.wbuf.is_empty()))? {
        writer_flush(interp, this)?;
    }
    Ok(())
}

// ── Construction ─────────────────────────────────────────────────────────────

fn init_common(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fname: &str,
    readable: bool,
) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let mut slots =
        crate::builtin_modules::json::args::parse_c(fname, &["raw", "buffer_size"], 1, rest)?;
    let raw = slots[0].take().unwrap_or_else(Value::none);
    let size = match slots[1].take() {
        Some(v) => ssize_of(interp, &v)?,
        None => DEFAULT_BUFFER_SIZE,
    };
    let (query, msg) = if readable {
        ("readable", "File or stream is not readable.")
    } else {
        ("writable", "File or stream is not writable.")
    };
    let ok = method(interp, &raw, query, &[])?;
    if !matches!(ok.kind(), ValueKind::Bool(true)) {
        return Err(unsupported(interp, msg));
    }
    if size <= 0 {
        return Err(value_error("buffer size must be strictly positive"));
    }
    set_native_state(
        &this,
        Buffered {
            raw: Some(raw),
            size: size as usize,
            writable: !readable,
            rbuf: Vec::new(),
            rpos: 0,
            wbuf: Vec::new(),
        },
    )?;
    interp.arm_finalizers();
    Ok(Value::none())
}

/// `IOBase.__del__()`: a stream dropped while open is closed (a writer
/// flushes first).  Errors are swallowed.
pub(super) fn del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args)?;
    let Some(raw) = with(&this, |st| Ok(st.raw.clone())).ok().flatten() else {
        return Ok(Value::none());
    };
    if swallow(|| raw_closed(interp, &raw)) == Some(false) {
        swallow(|| method(interp, &this, "close", &[]));
    }
    Ok(Value::none())
}

/// `BufferedReader(raw, buffer_size=DEFAULT_BUFFER_SIZE)`.
pub(super) fn reader_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    init_common(interp, args, "BufferedReader", true)
}

/// `BufferedWriter(raw, buffer_size=DEFAULT_BUFFER_SIZE)`.
pub(super) fn writer_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    init_common(interp, args, "BufferedWriter", false)
}

// ── Reading ──────────────────────────────────────────────────────────────────

/// `read(size=-1)`.
pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("read", args, 1)?;
    let n = match rest.first() {
        Some(v) => optional_ssize(interp, v)?,
        None => -1,
    };
    if n < -1 {
        return Err(value_error("read length must be non-negative or -1"));
    }
    let raw = check_closed(interp, &this, "read of closed file")?;
    if n == -1 {
        return read_all(interp, &this, &raw);
    }
    let n = n as usize;
    let have = with(&this, |st| Ok(st.readahead()))?;
    if n <= have {
        return with(&this, |st| Ok(Value::bytes(st.take(n))));
    }
    let mut out = with(&this, |st| Ok(st.take(have)))?;
    flush_if_writable(interp, &this)?;
    with(&this, |st| {
        st.reset_read();
        Ok(())
    })?;
    let size = with(&this, |st| Ok(st.size))?;
    let mut remaining = n - out.len();
    // Whole blocks straight from the raw stream.
    while remaining > 0 {
        let r = size * (remaining / size);
        if r == 0 {
            break;
        }
        match raw_read(interp, &raw, r)? {
            None if out.is_empty() => return Ok(Value::none()),
            None => return Ok(Value::bytes(out)),
            Some(chunk) if chunk.is_empty() => return Ok(Value::bytes(out)),
            Some(chunk) => {
                remaining -= chunk.len();
                out.extend_from_slice(&chunk);
            }
        }
    }
    // The tail through the buffer; once the read is satisfied, no further
    // read is issued (it could block indefinitely on a socket, bpo-9550).
    while remaining > 0 && with(&this, |st| Ok(st.rbuf.len() < st.size))? {
        match fill(interp, &this, &raw)? {
            None if out.is_empty() => return Ok(Value::none()),
            None | Some(0) => return Ok(Value::bytes(out)),
            Some(_) => {
                let chunk = with(&this, |st| Ok(st.take(remaining)))?;
                remaining -= chunk.len();
                out.extend_from_slice(&chunk);
            }
        }
    }
    Ok(Value::bytes(out))
}

/// `_bufferedreader_read_all`.
fn read_all(interp: &mut Interpreter, this: &Value, raw: &Value) -> Result<Value> {
    let data = with(this, |st| {
        let have = st.readahead();
        Ok(st.take(have))
    })?;
    flush_if_writable(interp, this)?;
    with(this, |st| {
        st.reset_read();
        Ok(())
    })?;
    if let Some(readall) = getattr_opt(interp, raw, "readall")? {
        let tmp = call(interp, readall, &[])?;
        if !tmp.is_none() && !matches!(tmp.kind(), ValueKind::Bytes(_)) {
            return Err(PyError::named("TypeError", "readall() should return bytes"));
        }
        if data.is_empty() {
            return Ok(tmp);
        }
        let mut data = data;
        if let ValueKind::Bytes(more) = tmp.kind() {
            data.extend_from_slice(more.as_slice());
        }
        return Ok(Value::bytes(data));
    }
    let mut out = data;
    loop {
        let chunk = method(interp, raw, "read", &[])?;
        match chunk.kind() {
            ValueKind::Bytes(b) if !b.is_empty() => out.extend_from_slice(b.as_slice()),
            ValueKind::Bytes(_) => return Ok(Value::bytes(out)),
            ValueKind::None if out.is_empty() => return Ok(Value::none()),
            ValueKind::None => return Ok(Value::bytes(out)),
            _ => {
                return Err(PyError::named("TypeError", "read() should return bytes"));
            }
        }
    }
}

/// `read1(size=-1)`: buffered bytes if any, else at most one raw read.
pub(super) fn read1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("read1", args, 1)?;
    let mut n = match rest.first() {
        Some(v) => optional_ssize(interp, v)?,
        None => -1,
    };
    if n < 0 {
        n = with(&this, |st| Ok(st.size as i64))?;
    }
    let raw = check_closed(interp, &this, "read of closed file")?;
    if n == 0 {
        return Ok(Value::bytes(Vec::new()));
    }
    let have = with(&this, |st| Ok(st.readahead()))?;
    if have > 0 {
        return with(&this, |st| Ok(Value::bytes(st.take(n as usize))));
    }
    flush_if_writable(interp, &this)?;
    with(&this, |st| {
        st.reset_read();
        Ok(())
    })?;
    Ok(Value::bytes(
        raw_read(interp, &raw, n as usize)?.unwrap_or_default(),
    ))
}

/// `readinto(b)` / `readinto1(b)`.
pub(super) fn readinto(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    one: bool,
) -> Result<Value> {
    let fname = if one { "readinto1" } else { "readinto" };
    let (this, rest) = c_args(fname, args, 1)?;
    let Some(target) = rest.first() else {
        return Err(PyError::named(
            "TypeError",
            format!("{fname}() takes exactly one argument (0 given)"),
        ));
    };
    let (view, len) = writable_view(interp, target, fname)?;
    let raw = check_closed(interp, &this, "readinto of closed file")?;
    let mut out = with(&this, |st| Ok(st.take(len)))?;
    if out.len() == len {
        fill_view(interp, &view, out)?;
        return Ok(Value::int(len as i64));
    }
    flush_if_writable(interp, &this)?;
    with(&this, |st| {
        st.reset_read();
        Ok(())
    })?;
    let size = with(&this, |st| Ok(st.size))?;
    let mut blocked = false;
    while out.len() < len {
        let remaining = len - out.len();
        let got = if remaining > size {
            raw_read(interp, &raw, remaining)?
        } else if !(one && !out.is_empty()) {
            match fill(interp, &this, &raw)? {
                Some(n) if n > 0 => {
                    let chunk = with(&this, |st| Ok(st.take(remaining)))?;
                    out.extend_from_slice(&chunk);
                    continue;
                }
                Some(_) => Some(Vec::new()),
                None => None,
            }
        } else {
            Some(Vec::new())
        };
        match got {
            None => {
                blocked = out.is_empty();
                break;
            }
            Some(chunk) if chunk.is_empty() => break,
            Some(chunk) => {
                out.extend_from_slice(&chunk);
                if one {
                    break;
                }
            }
        }
    }
    if blocked {
        return Ok(Value::none());
    }
    let n = out.len();
    fill_view(interp, &view, out)?;
    Ok(Value::int(n as i64))
}

/// `_buffered_readline(self, limit)`.
fn buffered_readline(interp: &mut Interpreter, this: &Value, limit: i64) -> Result<Vec<u8>> {
    let raw = check_closed(interp, this, "readline of closed file")?;
    // First, try to find a line in the buffer.
    let found = with(this, |st| {
        let mut n = st.readahead();
        if limit >= 0 && n as i64 > limit {
            n = limit as usize;
        }
        let window = &st.rbuf[st.rpos..st.rpos + n];
        if let Some(i) = window.iter().position(|&b| b == b'\n') {
            return Ok(Some(st.take(i + 1)));
        }
        if limit >= 0 && n as i64 == limit {
            return Ok(Some(st.take(n)));
        }
        Ok(None)
    })?;
    if let Some(line) = found {
        return Ok(line);
    }
    // Now we try to get some more from the raw stream.
    let mut out = with(this, |st| {
        let n = st.readahead();
        Ok(st.take(n))
    })?;
    let mut limit = limit;
    if limit >= 0 {
        limit -= out.len() as i64;
    }
    flush_if_writable(interp, this)?;
    loop {
        with(this, |st| {
            st.reset_read();
            Ok(())
        })?;
        let n = match fill(interp, this, &raw)? {
            Some(n) if n > 0 => n,
            _ => break,
        };
        let n = if limit >= 0 && n as i64 > limit {
            limit as usize
        } else {
            n
        };
        let (chunk, done) = with(this, |st| {
            let window = &st.rbuf[..n];
            if let Some(i) = window.iter().position(|&b| b == b'\n') {
                return Ok((st.take(i + 1), true));
            }
            Ok((st.take(n), limit >= 0 && n as i64 == limit))
        })?;
        let chunk_len = chunk.len();
        out.extend_from_slice(&chunk);
        if done {
            break;
        }
        if limit >= 0 {
            limit -= chunk_len as i64;
        }
    }
    Ok(out)
}

/// `readline(size=-1)`.
pub(super) fn readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("readline", args, 1)?;
    let limit = match rest.first() {
        Some(v) => optional_ssize(interp, v)?,
        None => -1,
    };
    raw_of(&this)?;
    Ok(Value::bytes(buffered_readline(interp, &this, limit)?))
}

/// `readlines(hint=-1)` (`IOBase.readlines`).
pub(super) fn readlines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("readlines", args, 1)?;
    let hint = match rest.first() {
        Some(v) => optional_ssize(interp, v)?,
        None => -1,
    };
    iobase_readlines(interp, &this, hint)
}

/// `__next__()`.
pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("__next__", args, 0)?;
    raw_of(&this)?;
    let line = buffered_readline(interp, &this, -1)?;
    if line.is_empty() {
        return Err(PyError::named("StopIteration", ""));
    }
    Ok(Value::bytes(line))
}

/// `peek(size=0)`: the buffered bytes, refilling an empty buffer once.
pub(super) fn peek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("peek", args, 1)?;
    if let Some(v) = rest.first() {
        ssize_of(interp, v)?;
    }
    let raw = check_closed(interp, &this, "peek of closed file")?;
    flush_if_writable(interp, &this)?;
    let have = with(&this, |st| Ok(st.readahead()))?;
    if have > 0 {
        return with(&this, |st| Ok(Value::bytes(st.rbuf[st.rpos..].to_vec())));
    }
    with(&this, |st| {
        st.reset_read();
        Ok(())
    })?;
    fill(interp, &this, &raw)?;
    with(&this, |st| Ok(Value::bytes(st.rbuf.clone())))
}

// ── Writing ──────────────────────────────────────────────────────────────────

/// `_bufferedwriter_raw_write`: `Ok(None)` when the raw stream would block.
fn raw_write(interp: &mut Interpreter, raw: &Value, data: &[u8]) -> Result<Option<usize>> {
    let view = call(
        interp,
        Value::builtin_function("memoryview"),
        &[Value::bytes(data.to_vec())],
    )?;
    let res = method(interp, raw, "write", &[view])?;
    if res.is_none() {
        return Ok(None);
    }
    let n = crate::builtin_modules::bz2::support::index_of(interp, &res)
        .map_err(|_| value_error("write() should return an integer"))?;
    let n = int_i64(&n).unwrap_or(-1);
    if n < 0 || n as usize > data.len() {
        return Err(PyError::named(
            "OSError",
            format!(
                "raw write() returned invalid length {n} (should have been between 0 and {})",
                data.len()
            ),
        ));
    }
    Ok(Some(n as usize))
}

/// `BlockingIOError(EAGAIN, msg, written)`.
fn blocking_error(interp: &mut Interpreter, msg: &str, written: usize) -> PyError {
    let eagain = interp
        .load_module("errno")
        .and_then(|errno| interp.get_attr(&errno, "EAGAIN"))
        .unwrap_or_else(|_| Value::int(11));
    match crate::interpreter::lookup_exc_class("BlockingIOError") {
        Some(class) => match call(
            interp,
            Value::py_class(class),
            &[eagain, Value::string(msg), Value::int(written as i64)],
        ) {
            Ok(exc) => PyError::raised(exc),
            Err(err) => err,
        },
        None => PyError::named("BlockingIOError", msg.to_string()),
    }
}

/// `_bufferedwriter_flush_unlocked`.
fn writer_flush(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let raw = raw_of(this)?;
    loop {
        let pending = with(this, |st| Ok(st.wbuf.clone()))?;
        if pending.is_empty() {
            return Ok(());
        }
        match raw_write(interp, &raw, &pending)? {
            None => {
                return Err(blocking_error(
                    interp,
                    "write could not complete without blocking",
                    0,
                ));
            }
            Some(n) => with(this, |st| {
                st.wbuf.drain(..n);
                Ok(())
            })?,
        }
    }
}

/// `write(b)`.
pub(super) fn write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("write", args, 1)?;
    let Some(data) = rest.first() else {
        return Err(PyError::named(
            "TypeError",
            "write() takes exactly one argument (0 given)",
        ));
    };
    let data = crate::builtin_modules::_bz2::buffer_arg(interp, data)?.into_owned();
    let raw = raw_of(&this)?;
    if raw_closed(interp, &raw)? {
        return Err(value_error("write to closed file"));
    }
    let (size, buffered) = with(&this, |st| Ok((st.size, st.wbuf.len())))?;
    // Fast path: the data fits in the buffer.
    if data.len() <= size - buffered.min(size) {
        with(&this, |st| {
            st.wbuf.extend_from_slice(&data);
            Ok(())
        })?;
        return Ok(Value::int(data.len() as i64));
    }
    // First write the current buffer, then the data itself.
    writer_flush(interp, &this)?;
    let mut written = 0usize;
    while data.len() - written > size {
        match raw_write(interp, &raw, &data[written..])? {
            None => {
                return Err(blocking_error(
                    interp,
                    "write could not complete without blocking",
                    written,
                ));
            }
            Some(n) => written += n,
        }
    }
    with(&this, |st| {
        st.wbuf.extend_from_slice(&data[written..]);
        Ok(())
    })?;
    Ok(Value::int(data.len() as i64))
}

/// `writelines(lines)` (`IOBase.writelines`).
pub(super) fn writelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("writelines", args, 1)?;
    let Some(lines) = rest.first() else {
        return Err(PyError::named(
            "TypeError",
            "writelines() takes exactly one argument (0 given)",
        ));
    };
    let closed = interp.get_attr(&this, "closed")?;
    if truthy(interp, &closed)? {
        return Err(value_error("I/O operation on closed file."));
    }
    for line in interp.collect_iterable(lines)? {
        method(interp, &this, "write", &[line])?;
    }
    Ok(Value::none())
}

/// `flush()`: a writer writes its buffer out; a reader flushes its raw
/// stream.
pub(super) fn flush(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("flush", args, 0)?;
    let raw = raw_of(&this)?;
    if with(&this, |st| Ok(st.writable))? {
        if raw_closed(interp, &raw)? {
            return Err(value_error("flush of closed file"));
        }
        writer_flush(interp, &this)?;
        return Ok(Value::none());
    }
    method(interp, &raw, "flush", &[])
}

/// `write()` on a reader.
pub(super) fn unsupported_write(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    c_args("write", args, 1)?;
    Err(unsupported(interp, "write"))
}

/// `read()` and friends on a writer.
pub(super) fn unsupported_read(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
) -> Result<Value> {
    c_args(name, args, 1)?;
    Err(unsupported(interp, name))
}

// ── Common ───────────────────────────────────────────────────────────────────

/// `close()`: flush, then close the raw stream (the flush error, if any,
/// becomes the close error's context).
pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("close", args, 0)?;
    let raw = raw_of(&this)?;
    if raw_closed(interp, &raw)? {
        return Ok(Value::none());
    }
    let flushed = try_catch(interp, |i| method(i, &this, "flush", &[]))?;
    let closed = method(interp, &raw, "close", &[]);
    with(&this, |st| {
        st.reset_read();
        Ok(())
    })?;
    match flushed {
        Ok(_) => closed.map(|_| Value::none()),
        Err(caught) => match closed {
            Ok(_) => Err(caught.reraise()),
            Err(err) => {
                let first = caught.exc.clone();
                caught.leave();
                let exc = interp.materialize_pyerror(err)?;
                let _ = interp.assign_attr(exc.clone(), "__context__", first);
                Err(PyError::raised(exc))
            }
        },
    }
}

/// `detach()`: flush and hand the raw stream back.
pub(super) fn detach(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("detach", args, 0)?;
    raw_of(&this)?;
    method(interp, &this, "flush", &[])?;
    with(&this, |st| {
        st.reset_read();
        Ok(st.raw.take().unwrap_or_else(Value::none))
    })
}

/// `fileno()` / `isatty()` / `readable()` / `writable()` / `seekable()`:
/// the raw stream's answer.
pub(super) fn forward(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
) -> Result<Value> {
    let (this, _) = c_args(name, args, 0)?;
    let raw = raw_of(&this)?;
    method(interp, &raw, name, &[])
}

/// `tell()`: the raw position minus the read-ahead, plus the pending writes.
pub(super) fn tell(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("tell", args, 0)?;
    let raw = raw_of(&this)?;
    let pos = method(interp, &raw, "tell", &[])?;
    let pos = ssize_of(interp, &pos)?;
    if pos < 0 {
        return Err(PyError::named(
            "OSError",
            format!("Raw stream returned invalid position {pos}"),
        ));
    }
    let (ahead, pending) = with(&this, |st| Ok((st.readahead(), st.wbuf.len())))?;
    Ok(Value::int(pos - ahead as i64 + pending as i64))
}

/// `seek(target, whence=0)`: a non-seekable raw stream refuses.
pub(super) fn seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("seek", args, 2)?;
    let Some(target) = rest.first() else {
        return Err(PyError::named(
            "TypeError",
            "seek expected at least 1 argument, got 0",
        ));
    };
    if !crate::builtin_modules::bz2::support::is_int(target)
        && getattr_opt(interp, target, "__index__")?.is_none()
    {
        return Err(PyError::named(
            "TypeError",
            format!(
                "an integer is required (got type {})",
                value_type_name_str(target)
            ),
        ));
    }
    let whence = match rest.get(1) {
        Some(v) => ssize_of(interp, v)?,
        None => 0,
    };
    if !whence_supported(whence) {
        return Err(value_error(&format!("whence value {whence} unsupported")));
    }
    let raw = check_closed(interp, &this, "seek of closed file")?;
    let seekable = method(interp, &raw, "seekable", &[])?;
    if !truthy(interp, &seekable)? {
        return Err(unsupported(interp, "File or stream is not seekable."));
    }
    let pos = method(interp, &raw, "seek", &[target.clone(), Value::int(whence)])?;
    with(&this, |st| {
        st.reset_read();
        Ok(())
    })?;
    Ok(pos)
}

/// `truncate(pos=None)`.
pub(super) fn truncate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("truncate", args, 1)?;
    let raw = check_closed(interp, &this, "truncate of closed file")?;
    if !with(&this, |st| Ok(st.writable))? {
        return Err(unsupported(interp, "truncate"));
    }
    writer_flush(interp, &this)?;
    let pos = rest.into_iter().next().unwrap_or_else(Value::none);
    method(interp, &raw, "truncate", &[pos])
}

/// `__iter__()` / `__enter__()`: `self`, unless closed.
pub(super) fn iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("__iter__", args, 0)?;
    let closed = interp.get_attr(&this, "closed")?;
    if truthy(interp, &closed)? {
        return Err(value_error("I/O operation on closed file."));
    }
    Ok(this)
}

/// `__exit__(*args)`: `self.close()`.
pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args)?;
    method(interp, &this, "close", &[])
}

/// `__repr__()`: `<_io.BufferedReader name=3>`.
pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("__repr__", args, 0)?;
    let class = interp.get_attr(&this, "__class__")?;
    let module = interp.get_attr(&class, "__module__")?;
    let qualname = interp.get_attr(&class, "__qualname__")?;
    let tp_name = format!(
        "{}.{}",
        module.as_str().unwrap_or("_io"),
        qualname.as_str().unwrap_or("Buffered")
    );
    let name = match try_catch(interp, |i| i.get_attr(&this, "name"))? {
        Ok(name) => Some(name),
        Err(caught) if caught.is("ValueError") || caught.is("AttributeError") => {
            caught.leave();
            None
        }
        Err(caught) => return Err(caught.reraise()),
    };
    Ok(Value::string(match name {
        Some(name) => format!("<{tp_name} name={}>", repr_of(interp, &name)?),
        None => format!("<{tp_name}>"),
    }))
}

/// The `raw` member.
pub(super) fn raw(this: &Value) -> Result<Value> {
    raw_of(this)
}

/// `closed` / `name` / `mode`: the raw stream's attribute.
pub(super) fn raw_attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    let raw = raw_of(this)?;
    interp.get_attr(&raw, name)
}

// ── BufferedRWPair ───────────────────────────────────────────────────────────

fn with_pair<R>(this: &Value, f: impl FnOnce(&Pair) -> Result<R>) -> Result<R> {
    with_native_state_mut(this, "_io.BufferedRWPair", |st: &mut Pair| f(st))
}

/// `BufferedRWPair(reader, writer, buffer_size=DEFAULT_BUFFER_SIZE)`.
pub(super) fn rwpair_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            "BufferedRWPair() takes no keyword arguments",
        ));
    }
    if rest.len() < 2 || rest.len() > 3 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "BufferedRWPair expected {} arguments, got {}",
                if rest.len() < 2 {
                    "at least 2"
                } else {
                    "at most 3"
                },
                rest.len()
            ),
        ));
    }
    let reader_raw = rest[0].value.clone();
    let writer_raw = rest[1].value.clone();
    let size = match rest.get(2) {
        Some(v) => v.value.clone(),
        None => Value::int(DEFAULT_BUFFER_SIZE),
    };
    for (raw, query, msg) in [
        (&reader_raw, "readable", "File or stream is not readable."),
        (&writer_raw, "writable", "File or stream is not writable."),
    ] {
        let ok = method(interp, raw, query, &[])?;
        if !matches!(ok.kind(), ValueKind::Bool(true)) {
            return Err(unsupported(interp, msg));
        }
    }
    let (reader_cls, writer_cls, _) = super::buffered_classes()?;
    let reader = call(
        interp,
        Value::py_class(reader_cls),
        &[reader_raw, size.clone()],
    )?;
    let writer = call(interp, Value::py_class(writer_cls), &[writer_raw, size])?;
    set_native_state(&this, Pair { reader, writer })?;
    Ok(Value::none())
}

/// A `BufferedRWPair` method forwarded to its reader or writer.
pub(super) fn pair_forward(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    to_writer: bool,
    name: &str,
) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let target = with_pair(&this, |p| {
        Ok(if to_writer {
            p.writer.clone()
        } else {
            p.reader.clone()
        })
    })?;
    let callee = interp.get_attr(&target, name)?;
    interp.call_function_expanded(callee, rest)
}

/// `isatty()`: the writer's answer unless `False`, then the reader's.
pub(super) fn pair_isatty(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("isatty", args, 0)?;
    let (reader, writer) = with_pair(&this, |p| Ok((p.reader.clone(), p.writer.clone())))?;
    let ret = method(interp, &writer, "isatty", &[])?;
    if !matches!(ret.kind(), ValueKind::Bool(false)) {
        return Ok(ret);
    }
    method(interp, &reader, "isatty", &[])
}

/// `close()`: the writer, then the reader.
pub(super) fn pair_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("close", args, 0)?;
    let (reader, writer) = with_pair(&this, |p| Ok((p.reader.clone(), p.writer.clone())))?;
    let first = try_catch(interp, |i| method(i, &writer, "close", &[]))?;
    let second = method(interp, &reader, "close", &[]);
    match first {
        Ok(_) => second,
        Err(caught) => match second {
            Ok(_) => Err(caught.reraise()),
            Err(err) => {
                let first = caught.exc.clone();
                caught.leave();
                let exc = interp.materialize_pyerror(err)?;
                let _ = interp.assign_attr(exc.clone(), "__context__", first);
                Err(PyError::raised(exc))
            }
        },
    }
}

/// `IOBase.fileno()` on a pair: unsupported.
pub(super) fn pair_unsupported(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
) -> Result<Value> {
    c_args(name, args, 0)?;
    Err(unsupported(interp, name))
}

/// `IOBase.seekable()`: `False`.
pub(super) fn pair_seekable(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    c_args("seekable", args, 0)?;
    Ok(Value::bool_(false))
}

/// The `closed` property: the writer's.
pub(super) fn pair_closed(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let writer = with_pair(this, |p| Ok(p.writer.clone()))?;
    interp.get_attr(&writer, "closed")
}
