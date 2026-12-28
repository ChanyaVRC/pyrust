//! `io.BufferedReader`, `io.BufferedWriter`, `io.BufferedRandom` and
//! `io.BufferedRWPair`: CPython 3.12.3's `Modules/_io/bufferedio.c`.
//!
//! The buffer bookkeeping (`pos`, `raw_pos`, `read_end`, `write_pos`,
//! `write_end`, `abs_pos`) is CPython's, so the raw stream sees the same
//! sequence of `readinto()` / `write()` / `seek()` / `tell()` calls.  When the
//! raw stream is an exact `io.FileIO` those calls go straight to its native
//! state; any other raw object is driven through its Python methods.
//!
//! CPython guards each object with a lock and reports a reentrant call from
//! the owning thread as `RuntimeError`.  Here the [`Core`] is moved out of its
//! cell for the duration of an operation, which is the same lock.

use std::cell::RefCell;
use std::rc::Rc;

use crate::builtin_modules::_pickle::support::lookup_attr;
use crate::builtin_modules::bz2::support::{
    call, int_i64, is_exception, method, repr_of, swallow, type_error, unsupported,
};
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, error_type_name_str};
use crate::value::{Value, ValueKind};

use super::classes::{self, IoClass};
use super::file_io;
use super::iobase::{as_ssize, bytes_of, c_int, clinic_args, no_args, optional_size, retry_eintr};

pub(crate) const DEFAULT_BUFFER_SIZE: i64 = 8192;

/// Which of the three buffered classes an object is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Reader,
    Writer,
    Random,
}

impl Kind {
    fn class(self) -> IoClass {
        match self {
            Kind::Reader => IoClass::BufferedReader,
            Kind::Writer => IoClass::BufferedWriter,
            Kind::Random => IoClass::BufferedRandom,
        }
    }
}

/// The native state of a buffered object: the raw stream (readable while an
/// operation holds the [`Core`]) and the lockable buffer state.
pub(crate) struct Shared {
    kind: Kind,
    /// `None` once detached.
    raw: RefCell<Option<Value>>,
    /// Whether `raw` is an exact `io.FileIO`.
    raw_fileio: bool,
    /// `None` while an operation holds it.
    core: RefCell<Option<Box<Core>>>,
}

struct Core {
    raw: Value,
    raw_fileio: bool,
    readable: bool,
    writable: bool,
    /// `None` once `close()` freed it.
    buffer: Option<Vec<u8>>,
    buffer_size: i64,
    buffer_mask: i64,
    pos: i64,
    raw_pos: i64,
    read_end: i64,
    write_pos: i64,
    write_end: i64,
    abs_pos: i64,
}

// ── Errors and small helpers ─────────────────────────────────────────────────

fn value_error(message: &str) -> PyError {
    PyError::named("ValueError", message.to_string())
}

fn os_error(message: String) -> PyError {
    PyError::named("OSError", message)
}

/// `raise error from cause`.
pub(super) fn raise_from(interp: &mut Interpreter, error: PyError, cause: PyError) -> PyError {
    let Ok(cause) = interp.materialize_pyerror(cause) else {
        return error;
    };
    let Ok(exception) = interp.materialize_pyerror(error) else {
        return PyError::runtime("io: could not build exception".into());
    };
    let _ = interp.assign_attr(exception.clone(), "__context__", cause.clone());
    let _ = interp.assign_attr(exception.clone(), "__cause__", cause);
    let _ = interp.assign_attr(
        exception.clone(),
        "__suppress_context__",
        Value::bool_(true),
    );
    PyError::raised(exception)
}

/// `_PyErr_ChainExceptions1(first)` with `second` raised afterwards: the
/// later error wins, carrying the first as its `__context__`.
pub(super) fn chain(interp: &mut Interpreter, first: PyError, second: PyError) -> PyError {
    let Ok(first) = interp.materialize_pyerror(first) else {
        return second;
    };
    let Ok(exception) = interp.materialize_pyerror(second) else {
        return PyError::runtime("io: could not build exception".into());
    };
    let _ = interp.assign_attr(exception.clone(), "__context__", first);
    PyError::raised(exception)
}

/// `_PyIOBase_check_readable(raw, Py_True)` and friends.
pub(super) fn check_capability(
    interp: &mut Interpreter,
    raw: &Value,
    probe: &str,
    message: &str,
) -> Result<()> {
    let result = super::open::call_forwarded(interp, raw, probe)?;
    if matches!(result.kind(), ValueKind::Bool(true)) {
        Ok(())
    } else {
        Err(unsupported(interp, message))
    }
}

/// A `Py_ssize_t` argument (`_PyNumber_Index` + `PyLong_AsSsize_t`).
pub(super) fn ssize_arg(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let index = interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            error_type_name_str(v)
        ))
    })?;
    int_i64(&index).ok_or_else(|| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t".to_string(),
        )
    })
}

/// A `Py_ssize_t(accept={int, NoneType})` argument: `None` is `-1`.
pub(super) fn optional_ssize_arg(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    optional_size(interp, Some(value))
}

/// `PyNumber_AsOff_t(value, PyExc_ValueError)`.
fn off_t(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    as_ssize(interp, value, "ValueError")
}

// ── State access ─────────────────────────────────────────────────────────────

fn shared_of(this: &Value) -> Option<Rc<Shared>> {
    try_with_native_state(this, |shared: &Rc<Shared>| Rc::clone(shared))
}

/// `CHECK_INITIALIZED`.
fn initialized(this: &Value) -> Result<Rc<Shared>> {
    let Some(shared) = shared_of(this) else {
        return Err(value_error("I/O operation on uninitialized object"));
    };
    if shared.raw.borrow().is_none() {
        return Err(value_error("raw stream has been detached"));
    }
    Ok(shared)
}

impl Shared {
    fn raw(&self) -> Result<Value> {
        self.raw
            .borrow()
            .clone()
            .ok_or_else(|| value_error("raw stream has been detached"))
    }
}

/// `ENTER_BUFFERED` / `LEAVE_BUFFERED` around `f`.
fn locked<R>(
    interp: &mut Interpreter,
    this: &Value,
    shared: &Shared,
    f: impl FnOnce(&mut Interpreter, &mut Core) -> Result<R>,
) -> Result<R> {
    let taken = shared.core.borrow_mut().take();
    let Some(mut core) = taken else {
        let shown = repr_of(interp, this)?;
        return Err(PyError::named(
            "RuntimeError",
            format!("reentrant call inside {shown}"),
        ));
    };
    let result = f(interp, &mut core);
    *shared.core.borrow_mut() = Some(core);
    result
}

// ── The buffer algorithm ─────────────────────────────────────────────────────

impl Core {
    fn valid_read(&self) -> bool {
        self.readable && self.read_end != -1
    }

    fn valid_write(&self) -> bool {
        self.writable && self.write_end != -1
    }

    /// `READAHEAD(self)`.
    fn readahead(&self) -> i64 {
        if self.valid_read() {
            self.read_end - self.pos
        } else {
            0
        }
    }

    /// `RAW_OFFSET(self)`.
    fn raw_offset(&self) -> i64 {
        if (self.valid_read() || self.valid_write()) && self.raw_pos >= 0 {
            self.raw_pos - self.pos
        } else {
            0
        }
    }

    fn adjust_position(&mut self, new_pos: i64) {
        self.pos = new_pos;
        if self.valid_read() && self.read_end < self.pos {
            self.read_end = self.pos;
        }
    }

    fn minus_last_block(&self, size: i64) -> i64 {
        if self.buffer_mask != 0 {
            size & !self.buffer_mask
        } else {
            self.buffer_size * (size / self.buffer_size)
        }
    }

    fn reset_read_buf(&mut self) {
        self.read_end = -1;
    }

    fn reset_write_buf(&mut self) {
        self.write_pos = 0;
        self.write_end = -1;
    }

    fn buffered_bytes(&self, start: i64, len: i64) -> Vec<u8> {
        match &self.buffer {
            Some(buffer) => buffer[start as usize..(start + len) as usize].to_vec(),
            None => Vec::new(),
        }
    }

    /// `IS_CLOSED(self)`.
    fn is_closed(&self, interp: &mut Interpreter) -> Result<bool> {
        if self.buffer.is_none() {
            return Ok(true);
        }
        raw_closed(interp, &self.raw, self.raw_fileio)
    }

    /// `CHECK_CLOSED(self, message)`.
    fn check_closed(&self, interp: &mut Interpreter, message: &str) -> Result<()> {
        if self.is_closed(interp)? && self.readahead() == 0 {
            return Err(value_error(message));
        }
        Ok(())
    }

    // ── Raw calls ────────────────────────────────────────────────────────────

    /// `_buffered_raw_tell`.
    fn raw_tell(&mut self, interp: &mut Interpreter) -> Result<i64> {
        let n = if self.raw_fileio {
            file_io::with_file(&self.raw, |st| st.tell())?
        } else {
            let result = method(interp, &self.raw, "tell", &[])?;
            off_t(interp, &result)?
        };
        if n < 0 {
            return Err(os_error(format!(
                "Raw stream returned invalid position {n}"
            )));
        }
        self.abs_pos = n;
        Ok(n)
    }

    /// `RAW_TELL(self)`.
    fn raw_tell_cached(&mut self, interp: &mut Interpreter) -> Result<i64> {
        if self.abs_pos != -1 {
            Ok(self.abs_pos)
        } else {
            self.raw_tell(interp)
        }
    }

    /// `_buffered_raw_seek`.
    fn raw_seek(&mut self, interp: &mut Interpreter, target: i64, whence: i64) -> Result<i64> {
        let n = if self.raw_fileio {
            file_io::with_file(&self.raw, |st| st.lseek(target, whence))?
        } else {
            let result = method(
                interp,
                &self.raw,
                "seek",
                &[Value::int(target), Value::int(whence)],
            )?;
            off_t(interp, &result)?
        };
        if n < 0 {
            return Err(os_error(format!(
                "Raw stream returned invalid position {n}"
            )));
        }
        self.abs_pos = n;
        Ok(n)
    }

    /// `_bufferedreader_raw_read`: `Ok(None)` when a non-blocking raw stream
    /// would have blocked (CPython's `-2`).
    fn raw_read(&mut self, interp: &mut Interpreter, out: &mut [u8]) -> Result<Option<usize>> {
        let n = if self.raw_fileio {
            Some(file_io::with_file(&self.raw, |st| st.read_into(out))?)
        } else {
            py_raw_readinto(interp, &self.raw, out)?
        };
        if let Some(n) = n
            && n > 0
            && self.abs_pos != -1
        {
            self.abs_pos += n as i64;
        }
        Ok(n)
    }

    /// `_bufferedreader_raw_read` into the internal buffer at `start`.
    fn raw_read_buffer(
        &mut self,
        interp: &mut Interpreter,
        start: i64,
        len: i64,
    ) -> Result<Option<usize>> {
        let mut buffer = self.buffer.take().unwrap_or_default();
        let result = self.raw_read(interp, &mut buffer[start as usize..(start + len) as usize]);
        self.buffer = Some(buffer);
        result
    }

    /// `_bufferedwriter_raw_write`.
    fn raw_write(&mut self, interp: &mut Interpreter, data: &[u8]) -> Result<Option<usize>> {
        let n = if self.raw_fileio {
            Some(file_io::with_file(&self.raw, |st| st.write_some(data))?)
        } else {
            py_raw_write(interp, &self.raw, data)?
        };
        if let Some(n) = n
            && n > 0
            && self.abs_pos != -1
        {
            self.abs_pos += n as i64;
        }
        Ok(n)
    }

    /// `_bufferedreader_fill_buffer`: `Ok(-2)` when it would block.
    fn fill_buffer(&mut self, interp: &mut Interpreter) -> Result<i64> {
        let start = if self.valid_read() { self.read_end } else { 0 };
        let len = self.buffer_size - start;
        let Some(n) = self.raw_read_buffer(interp, start, len)? else {
            return Ok(-2);
        };
        let n = n as i64;
        if n <= 0 {
            return Ok(n);
        }
        self.read_end = start + n;
        self.raw_pos = start + n;
        Ok(n)
    }

    // ── Writing ──────────────────────────────────────────────────────────────

    /// `_bufferedwriter_flush_unlocked`.
    fn flush_unlocked(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.valid_write() && self.write_pos != self.write_end {
            let rewind = self.raw_offset() + (self.pos - self.write_pos);
            if rewind != 0 {
                self.raw_seek(interp, -rewind, 1)?;
                self.raw_pos -= rewind;
            }
            while self.write_pos < self.write_end {
                let data = self.buffered_bytes(self.write_pos, self.write_end - self.write_pos);
                let Some(n) = self.raw_write(interp, &data)? else {
                    return Err(blocking_error(
                        interp,
                        "write could not complete without blocking",
                        0,
                    ));
                };
                self.write_pos += n as i64;
                self.raw_pos = self.write_pos;
            }
        }
        self.reset_write_buf();
        Ok(())
    }

    /// `buffered_flush_and_rewind_unlocked`.
    fn flush_and_rewind(&mut self, interp: &mut Interpreter) -> Result<()> {
        self.flush_unlocked(interp)?;
        if self.readable {
            let offset = self.raw_offset();
            let result = self.raw_seek(interp, -offset, 1);
            self.reset_read_buf();
            result?;
        }
        Ok(())
    }

    /// `_io_BufferedWriter_write_impl` after the lock is taken.
    fn write(&mut self, interp: &mut Interpreter, data: &[u8]) -> Result<i64> {
        if self.is_closed(interp)? {
            return Err(value_error("write to closed file"));
        }
        let len = data.len() as i64;
        // Fast path: the data to write can be fully buffered.
        if !self.valid_read() && !self.valid_write() {
            self.pos = 0;
            self.raw_pos = 0;
        }
        let avail = self.buffer_size - self.pos;
        if len <= avail {
            let pos = self.pos as usize;
            if let Some(buffer) = &mut self.buffer {
                buffer[pos..pos + data.len()].copy_from_slice(data);
            }
            if !self.valid_write() || self.write_pos > self.pos {
                self.write_pos = self.pos;
            }
            self.adjust_position(self.pos + len);
            if self.pos > self.write_end {
                self.write_end = self.pos;
            }
            return Ok(len);
        }
        // First write the current buffer.
        if let Err(error) = self.flush_unlocked(interp) {
            if !is_exception(interp, &error, "BlockingIOError") {
                return Err(error);
            }
            if self.readable {
                self.reset_read_buf();
            }
            // Make some place by shifting the buffer.
            let (write_pos, write_end) = (self.write_pos as usize, self.write_end as usize);
            if let Some(buffer) = &mut self.buffer {
                buffer.copy_within(write_pos..write_end, 0);
            }
            self.write_end -= self.write_pos;
            self.raw_pos -= self.write_pos;
            self.pos -= self.write_pos;
            self.write_pos = 0;
            let avail = self.buffer_size - self.write_end;
            let end = self.write_end as usize;
            if len <= avail {
                // Everything can be buffered.
                if let Some(buffer) = &mut self.buffer {
                    buffer[end..end + data.len()].copy_from_slice(data);
                }
                self.write_end += len;
                self.pos += len;
                return Ok(len);
            }
            // Buffer as much as possible.
            if let Some(buffer) = &mut self.buffer {
                buffer[end..end + avail as usize].copy_from_slice(&data[..avail as usize]);
            }
            self.write_end += avail;
            self.pos += avail;
            return Err(blocking_error(
                interp,
                "write could not complete without blocking",
                avail,
            ));
        }
        // Adjust the raw stream position if it is away from the logical
        // stream position (issue #6629).
        let offset = self.raw_offset();
        if offset != 0 {
            self.raw_seek(interp, -offset, 1)?;
            self.raw_pos -= offset;
        }
        // Then write buf itself. At this point the buffer has been emptied.
        let mut remaining = len;
        let mut written = 0i64;
        while remaining > self.buffer_size {
            match self.raw_write(interp, &data[written as usize..])? {
                Some(n) => {
                    written += n as i64;
                    remaining -= n as i64;
                }
                None => {
                    // Can't buffer everything, still buffer as much as possible.
                    let size = self.buffer_size as usize;
                    let start = written as usize;
                    if let Some(buffer) = &mut self.buffer {
                        buffer[..size].copy_from_slice(&data[start..start + size]);
                    }
                    self.raw_pos = 0;
                    self.adjust_position(self.buffer_size);
                    self.write_end = self.buffer_size;
                    written += self.buffer_size;
                    return Err(blocking_error(
                        interp,
                        "write could not complete without blocking",
                        written,
                    ));
                }
            }
        }
        if self.readable {
            self.reset_read_buf();
        }
        if remaining > 0 {
            let start = written as usize;
            if let Some(buffer) = &mut self.buffer {
                buffer[..remaining as usize].copy_from_slice(&data[start..]);
            }
            written += remaining;
        }
        self.write_pos = 0;
        self.write_end = remaining;
        self.adjust_position(remaining);
        self.raw_pos = 0;
        Ok(written)
    }

    // ── Reading ──────────────────────────────────────────────────────────────

    /// `_bufferedreader_read_fast`.
    fn read_fast(&mut self, n: i64) -> Option<Vec<u8>> {
        if n <= self.readahead() {
            let data = self.buffered_bytes(self.pos, n);
            self.pos += n;
            Some(data)
        } else {
            None
        }
    }

    /// `_bufferedreader_read_all`: `Ok(None)` when the raw stream would block
    /// with nothing read.
    fn read_all(&mut self, interp: &mut Interpreter) -> Result<Option<Vec<u8>>> {
        let mut current_size = self.readahead();
        let mut data = None;
        if current_size > 0 {
            data = Some(self.buffered_bytes(self.pos, current_size));
            self.pos += current_size;
        }
        if self.writable {
            self.flush_and_rewind(interp)?;
        }
        self.reset_read_buf();
        if self.raw_fileio {
            let rest = file_io::with_file(&self.raw, |st| st.read_all())?;
            if self.abs_pos != -1 {
                self.abs_pos += rest.len() as i64;
            }
            return Ok(Some(match data {
                Some(mut data) => {
                    data.extend_from_slice(&rest);
                    data
                }
                None => rest,
            }));
        }
        if let Some(readall) = lookup_attr(interp, &self.raw, "readall")? {
            let tmp = call(interp, readall, &[])?;
            if tmp.is_none() {
                return Ok(data);
            }
            let Some(tmp) = bytes_of(&tmp) else {
                return Err(type_error("readall() should return bytes"));
            };
            return Ok(Some(match data {
                Some(mut data) => {
                    data.extend_from_slice(&tmp);
                    data
                }
                None => tmp,
            }));
        }
        let mut chunks: Vec<u8> = data.clone().unwrap_or_default();
        loop {
            let chunk = method(interp, &self.raw, "read", &[])?;
            let bytes = if chunk.is_none() {
                None
            } else {
                Some(bytes_of(&chunk).ok_or_else(|| type_error("read() should return bytes"))?)
            };
            match bytes {
                None => {
                    return Ok(if current_size == 0 {
                        None
                    } else {
                        Some(chunks)
                    });
                }
                Some(bytes) if bytes.is_empty() => {
                    return Ok(Some(if current_size == 0 { bytes } else { chunks }));
                }
                Some(bytes) => {
                    current_size += bytes.len() as i64;
                    if self.abs_pos != -1 {
                        self.abs_pos += bytes.len() as i64;
                    }
                    chunks.extend_from_slice(&bytes);
                }
            }
        }
    }

    /// `_bufferedreader_read_generic`: `Ok(None)` when the raw stream would
    /// block with nothing read.
    fn read_generic(&mut self, interp: &mut Interpreter, n: i64) -> Result<Option<Vec<u8>>> {
        let current_size = self.readahead();
        if n <= current_size {
            return Ok(self.read_fast(n));
        }
        let mut out = pyrust_builtins::bytes::zeroed_bytes(n as usize)?;
        let mut remaining = n;
        let mut written = 0i64;
        if current_size > 0 {
            let pos = self.pos as usize;
            if let Some(buffer) = &self.buffer {
                out[..current_size as usize]
                    .copy_from_slice(&buffer[pos..pos + current_size as usize]);
            }
            remaining -= current_size;
            written += current_size;
            self.pos += current_size;
        }
        if self.writable {
            self.flush_and_rewind(interp)?;
        }
        self.reset_read_buf();
        while remaining > 0 {
            // We want to read a whole block at the end into buffer.
            let r = self.minus_last_block(remaining);
            if r == 0 {
                break;
            }
            let start = written as usize;
            let got = self.raw_read(interp, &mut out[start..start + r as usize])?;
            match got {
                Some(0) | None => {
                    if got.is_some() || written > 0 {
                        out.truncate(written as usize);
                        return Ok(Some(out));
                    }
                    return Ok(None);
                }
                Some(r) => {
                    remaining -= r as i64;
                    written += r as i64;
                }
            }
        }
        self.pos = 0;
        self.raw_pos = 0;
        self.read_end = 0;
        // When the read is satisfied, avoid issuing any additional reads
        // (issue #9550).
        while remaining > 0 && self.read_end < self.buffer_size {
            let r = self.fill_buffer(interp)?;
            if r == 0 || r == -2 {
                if r == 0 || written > 0 {
                    out.truncate(written as usize);
                    return Ok(Some(out));
                }
                return Ok(None);
            }
            let take = remaining.min(r);
            let (pos, start) = (self.pos as usize, written as usize);
            if let Some(buffer) = &self.buffer {
                out[start..start + take as usize]
                    .copy_from_slice(&buffer[pos..pos + take as usize]);
            }
            written += take;
            self.pos += take;
            remaining -= take;
        }
        Ok(Some(out))
    }

    /// `_bufferedreader_peek_unlocked`.
    fn peek_unlocked(&mut self, interp: &mut Interpreter) -> Result<Vec<u8>> {
        let have = self.readahead();
        if have > 0 {
            return Ok(self.buffered_bytes(self.pos, have));
        }
        self.reset_read_buf();
        let mut r = self.fill_buffer(interp)?;
        if r == -2 {
            r = 0;
        }
        self.pos = 0;
        Ok(self.buffered_bytes(0, r))
    }

    /// The part of `_buffered_readline` that needs the lock.
    fn readline_locked(
        &mut self,
        interp: &mut Interpreter,
        mut limit: i64,
        n: i64,
    ) -> Result<Vec<u8>> {
        let mut chunks = Vec::new();
        if n > 0 {
            chunks.extend_from_slice(&self.buffered_bytes(self.pos, n));
            self.pos += n;
            if limit >= 0 {
                limit -= n;
            }
        }
        if self.writable {
            self.flush_and_rewind(interp)?;
        }
        loop {
            self.reset_read_buf();
            let mut n = self.fill_buffer(interp)?;
            if n <= 0 {
                break;
            }
            if limit >= 0 && n > limit {
                n = limit;
            }
            let buffer = self.buffer.as_deref().unwrap_or_default();
            let window = &buffer[..n as usize];
            if let Some(at) = memchr::memchr(b'\n', window) {
                chunks.extend_from_slice(&window[..=at]);
                self.pos = at as i64 + 1;
                break;
            }
            chunks.extend_from_slice(window);
            if n == limit {
                self.pos = n;
                break;
            }
            if limit >= 0 {
                limit -= n;
            }
        }
        Ok(chunks)
    }

    /// `_buffered_readinto_generic` after the buffered prefix was copied.
    fn readinto_locked(
        &mut self,
        interp: &mut Interpreter,
        out: &mut [u8],
        mut written: i64,
        readinto1: bool,
    ) -> Result<Option<i64>> {
        if self.writable {
            self.flush_and_rewind(interp)?;
        }
        self.reset_read_buf();
        self.pos = 0;
        let len = out.len() as i64;
        let mut remaining = len - written;
        while remaining > 0 {
            let n: i64 = if remaining > self.buffer_size {
                let start = written as usize;
                match self.raw_read(interp, &mut out[start..start + remaining as usize])? {
                    Some(n) => n as i64,
                    None => -2,
                }
            } else if !(readinto1 && written > 0) {
                let filled = self.fill_buffer(interp)?;
                if filled > 0 {
                    let take = filled.min(remaining);
                    let (pos, start) = (self.pos as usize, written as usize);
                    if let Some(buffer) = &self.buffer {
                        out[start..start + take as usize]
                            .copy_from_slice(&buffer[pos..pos + take as usize]);
                    }
                    self.pos += take;
                    written += take;
                    remaining -= take;
                    continue;
                }
                filled
            } else {
                0
            };
            if n == 0 || (n == -2 && written > 0) {
                break;
            }
            if n < 0 {
                return Ok(None);
            }
            if readinto1 {
                written += n;
                break;
            }
            written += n;
            remaining -= n;
        }
        Ok(Some(written))
    }

    /// Exit / drop safety net: write pending bytes of a buffer over an exact
    /// `FileIO` without running Python code.
    fn flush_native_best_effort(&mut self) {
        if !self.raw_fileio || !self.valid_write() || self.write_pos >= self.write_end {
            return;
        }
        let rewind = self.raw_offset() + (self.pos - self.write_pos);
        let data = self.buffered_bytes(self.write_pos, self.write_end - self.write_pos);
        let _ = file_io::with_file(&self.raw, |st| {
            if st.is_closed() {
                return Ok(());
            }
            if rewind != 0 {
                st.lseek(-rewind, 1)?;
            }
            let mut offset = 0;
            while offset < data.len() {
                let n = st.write_some(&data[offset..])?;
                if n == 0 {
                    break;
                }
                offset += n;
            }
            Ok(())
        });
        self.raw_pos = self.write_end;
        self.reset_write_buf();
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.flush_native_best_effort();
    }
}

impl pyrust_builtins::file::ExitFlush for Shared {
    fn flush_at_exit(&self) {
        if let Ok(mut core) = self.core.try_borrow_mut()
            && let Some(core) = core.as_mut()
        {
            core.flush_native_best_effort();
        }
    }
}

/// Write `data` through the buffered object natively (exit / drop path of a
/// `TextIOWrapper`): the pending buffer first, then `data` itself.
pub(crate) fn write_native_best_effort(shared: &Shared, data: &[u8]) {
    let Ok(mut core) = shared.core.try_borrow_mut() else {
        return;
    };
    let Some(core) = core.as_mut() else {
        return;
    };
    if !core.raw_fileio || core.buffer.is_none() {
        return;
    }
    core.flush_native_best_effort();
    let offset = core.raw_offset();
    let _ = file_io::with_file(&core.raw, |st| {
        if st.is_closed() {
            return Ok(());
        }
        if offset != 0 {
            st.lseek(-offset, 1)?;
        }
        let mut at = 0;
        while at < data.len() {
            let n = st.write_some(&data[at..])?;
            if n == 0 {
                break;
            }
            at += n;
        }
        Ok(())
    });
    core.reset_read_buf();
    core.pos = 0;
    core.raw_pos = 0;
}

/// `raw.closed`, natively for an exact `FileIO`.
fn raw_closed(interp: &mut Interpreter, raw: &Value, fileio: bool) -> Result<bool> {
    if fileio && let Some(closed) = file_io::fast_closed(raw) {
        return Ok(closed);
    }
    let closed = interp.get_attr(raw, "closed")?;
    interp.truthy_value(&closed)
}

/// `BlockingIOError(errno, message, written)`.
fn blocking_error(interp: &mut Interpreter, message: &str, written: i64) -> PyError {
    let Some(class) = crate::interpreter::lookup_exc_class("BlockingIOError") else {
        return os_error(message.to_string());
    };
    match call(
        interp,
        Value::py_class(class),
        &[Value::int(0), Value::string(message), Value::int(written)],
    ) {
        Ok(exception) => PyError::raised(exception),
        Err(error) => error,
    }
}

fn memoryview_of(interp: &mut Interpreter, value: Value) -> Result<Value> {
    call(interp, Value::builtin_function("memoryview"), &[value])
}

/// `raw.readinto(memoryview)` for a raw stream implemented in Python.
fn py_raw_readinto(interp: &mut Interpreter, raw: &Value, out: &mut [u8]) -> Result<Option<usize>> {
    let len = out.len();
    let target = pyrust_builtins::bytearray::bytearray(vec![0u8; len]);
    let view = memoryview_of(interp, target.clone())?;
    let result = retry_eintr(interp, |interp| {
        method(interp, raw, "readinto", std::slice::from_ref(&view))
    });
    let _ = swallow(|| method(interp, &view, "release", &[]));
    let result = result?;
    if result.is_none() {
        return Ok(None);
    }
    let n = match as_ssize(interp, &result, "ValueError") {
        Ok(n) => n,
        Err(error) => {
            return Err(raise_from(
                interp,
                os_error("raw readinto() failed".to_string()),
                error,
            ));
        }
    };
    if n < 0 || n as usize > len {
        return Err(os_error(format!(
            "raw readinto() returned invalid length {n} (should have been between 0 and {len})"
        )));
    }
    let data = pyrust_builtins::bytearray::as_bytearray_snapshot(&target).unwrap_or_default();
    let n = n as usize;
    out[..n].copy_from_slice(&data[..n.min(data.len())]);
    Ok(Some(n))
}

/// `raw.write(memoryview)` for a raw stream implemented in Python.
fn py_raw_write(interp: &mut Interpreter, raw: &Value, data: &[u8]) -> Result<Option<usize>> {
    let len = data.len();
    let view = memoryview_of(interp, Value::bytes(data.to_vec()))?;
    let result = retry_eintr(interp, |interp| {
        method(interp, raw, "write", std::slice::from_ref(&view))
    });
    let _ = swallow(|| method(interp, &view, "release", &[]));
    let result = result?;
    if result.is_none() {
        return Ok(None);
    }
    let n = as_ssize(interp, &result, "ValueError").unwrap_or(-1);
    if n < 0 || n as usize > len {
        return Err(os_error(format!(
            "raw write() returned invalid length {n} (should have been between 0 and {len})"
        )));
    }
    Ok(Some(n as usize))
}

// ── Construction ─────────────────────────────────────────────────────────────

/// `_io_Buffered{Reader,Writer,Random}___init___impl`.
fn init(interp: &mut Interpreter, args: &[ExpandedCallArg], kind: Kind) -> Result<Value> {
    let this = classes::receiver(args, kind.class(), "__init__")?;
    let mut slots = crate::builtin_modules::json::args::parse_c(
        kind.class().name(),
        &["raw", "buffer_size"],
        1,
        &args[1..],
    )?;
    let raw = slots[0].take().unwrap_or_else(Value::none);
    let buffer_size = match slots[1].take() {
        Some(value) => ssize_arg(interp, &value)?,
        None => DEFAULT_BUFFER_SIZE,
    };
    let shared = build(interp, &this, raw, buffer_size, kind)?;
    let writable = shared.kind != Kind::Reader;
    set_native_state(&this, Rc::clone(&shared))?;
    if writable {
        let weak: std::rc::Weak<dyn pyrust_builtins::file::ExitFlush> = Rc::downgrade(&shared) as _;
        pyrust_builtins::file::register_exit_flush(weak);
    }
    interp.arm_finalizers();
    Ok(Value::none())
}

/// Validate `raw` and build the state of a new buffered object.
fn build(
    interp: &mut Interpreter,
    this: &Value,
    raw: Value,
    buffer_size: i64,
    kind: Kind,
) -> Result<Rc<Shared>> {
    match kind {
        Kind::Reader => {
            check_capability(interp, &raw, "readable", "File or stream is not readable.")?;
        }
        Kind::Writer => {
            check_capability(interp, &raw, "writable", "File or stream is not writable.")?;
        }
        Kind::Random => {
            check_capability(interp, &raw, "seekable", "File or stream is not seekable.")?;
            check_capability(interp, &raw, "readable", "File or stream is not readable.")?;
            check_capability(interp, &raw, "writable", "File or stream is not writable.")?;
        }
    }
    if buffer_size <= 0 {
        return Err(value_error("buffer size must be strictly positive"));
    }
    let raw_fileio = classes::is_exact(&raw, IoClass::FileIO);
    let mut n = buffer_size - 1;
    while n & 1 != 0 {
        n >>= 1;
    }
    let buffer_mask = if n == 0 { buffer_size - 1 } else { 0 };
    let mut core = Box::new(Core {
        raw: raw.clone(),
        raw_fileio,
        readable: kind != Kind::Writer,
        writable: kind != Kind::Reader,
        buffer: Some(pyrust_builtins::bytes::zeroed_bytes(buffer_size as usize)?),
        buffer_size,
        buffer_mask,
        pos: 0,
        raw_pos: 0,
        read_end: -1,
        write_pos: 0,
        write_end: -1,
        abs_pos: 0,
    });
    if core.raw_tell(interp).is_err() {
        // `PyErr_Clear()`: the position is unknown until the next tell.
        pyrust_core::reset_captured_error_frames();
    }
    match kind {
        Kind::Reader => core.reset_read_buf(),
        Kind::Writer => {
            core.reset_write_buf();
            core.pos = 0;
        }
        Kind::Random => {
            core.reset_write_buf();
            core.reset_read_buf();
            core.pos = 0;
        }
    }
    let _ = this;
    Ok(Rc::new(Shared {
        kind,
        raw: RefCell::new(Some(raw)),
        raw_fileio,
        core: RefCell::new(Some(core)),
    }))
}

/// A new exact `BufferedReader` / `BufferedWriter` / `BufferedRandom` over
/// `raw` (what `open()` creates), without going through `__init__`.
pub(crate) fn create(
    interp: &mut Interpreter,
    class: IoClass,
    raw: Value,
    buffer_size: i64,
) -> Result<Value> {
    let kind = match class {
        IoClass::BufferedReader => Kind::Reader,
        IoClass::BufferedWriter => Kind::Writer,
        _ => Kind::Random,
    };
    let class_rc = classes::class(interp, class)?;
    let this = classes::bare_instance(interp, &class_rc);
    let shared = build(interp, &this, raw, buffer_size, kind)?;
    if kind != Kind::Reader {
        let weak: std::rc::Weak<dyn pyrust_builtins::file::ExitFlush> = Rc::downgrade(&shared) as _;
        pyrust_builtins::file::register_exit_flush(weak);
    }
    set_native_state(&this, shared)?;
    interp.arm_finalizers();
    Ok(this)
}

/// Whether the buffered object is a `BufferedWriter` / `BufferedRandom`
/// (its `flush()` is the buffered one rather than `raw.flush()`).
pub(crate) fn is_writable_kind(shared: &Shared) -> bool {
    shared.kind != Kind::Reader
}

/// The shared state of `value` when it is an exact native buffered object
/// (the `TextIOWrapper` fast path).
pub(crate) fn exact_shared(value: &Value) -> Option<Rc<Shared>> {
    let shared = shared_of(value)?;
    classes::is_exact(value, shared.kind.class()).then_some(shared)
}

pub(super) fn reader_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    init(interp, args, Kind::Reader)
}

pub(super) fn writer_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    init(interp, args, Kind::Writer)
}

pub(super) fn random_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    init(interp, args, Kind::Random)
}

// ── Methods ──────────────────────────────────────────────────────────────────

/// The receiver of a method shared by the three classes: any of them.
fn this_of(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    let Some(first) = args.first().filter(|arg| arg.name.is_none()) else {
        return Err(type_error(format!(
            "unbound method _Buffered.{name}() needs an argument"
        )));
    };
    if classes::is_instance(&first.value, IoClass::BufferedReader)
        || classes::is_instance(&first.value, IoClass::BufferedWriter)
        || classes::is_instance(&first.value, IoClass::BufferedRandom)
    {
        return Ok(first.value.clone());
    }
    Err(type_error(format!(
        "descriptor '{name}' for '_io._Buffered' objects doesn't apply to a '{}' object",
        error_type_name_str(&first.value)
    )))
}

/// `read(size=-1, /)`.
pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "read")?;
    let values = clinic_args(args, "read", 0, 1)?;
    let n = match values.first() {
        Some(value) => optional_ssize_arg(interp, value)?,
        None => -1,
    };
    let shared = initialized(&this)?;
    if n < -1 {
        return Err(value_error("read length must be non-negative or -1"));
    }
    let result = locked(interp, &this, &shared, |interp, core| {
        core.check_closed(interp, "read of closed file")?;
        if n == -1 {
            core.read_all(interp)
        } else if let Some(data) = core.read_fast(n) {
            Ok(Some(data))
        } else {
            core.read_generic(interp, n)
        }
    })?;
    Ok(result.map_or_else(Value::none, Value::bytes))
}

/// `read1(size=-1, /)`.
pub(super) fn read1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "read1")?;
    let values = clinic_args(args, "read1", 0, 1)?;
    let n = match values.first() {
        Some(value) => ssize_arg(interp, value)?,
        None => -1,
    };
    let shared = initialized(&this)?;
    locked(interp, &this, &shared, |interp, core| {
        let n = if n < 0 { core.buffer_size } else { n };
        core.check_closed(interp, "read of closed file")?;
        if n == 0 {
            return Ok(Value::bytes(Vec::new()));
        }
        // Return up to n bytes.  If at least one byte is buffered, only
        // return buffered bytes; otherwise do one raw read.
        let have = core.readahead();
        if have > 0 {
            let data = core.read_fast(have.min(n)).unwrap_or_default();
            return Ok(Value::bytes(data));
        }
        if core.writable {
            core.flush_and_rewind(interp)?;
        }
        core.reset_read_buf();
        let mut out = pyrust_builtins::bytes::zeroed_bytes(n as usize)?;
        let r = core.raw_read(interp, &mut out)?.unwrap_or(0);
        out.truncate(r);
        Ok(Value::bytes(out))
    })
}

/// `peek(size=0, /)`.
pub(super) fn peek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "peek")?;
    let values = clinic_args(args, "peek", 0, 1)?;
    if let Some(value) = values.first() {
        ssize_arg(interp, value)?;
    }
    let shared = initialized(&this)?;
    locked(interp, &this, &shared, |interp, core| {
        core.check_closed(interp, "peek of closed file")?;
        if core.writable {
            core.flush_and_rewind(interp)?;
        }
        core.peek_unlocked(interp).map(Value::bytes)
    })
}

/// `readinto(buffer, /)` / `readinto1(buffer, /)`.
fn readinto_generic(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    readinto1: bool,
) -> Result<Value> {
    let name = if readinto1 { "readinto1" } else { "readinto" };
    let this = this_of(args, name)?;
    let values = clinic_args(args, name, 1, 1)?;
    let target = crate::interpreter::acquire_writable_buffer(interp, &values[0]).map_err(|_| {
        type_error(format!(
            "{name}() argument must be read-write bytes-like object, not {}",
            if values[0].is_none() {
                "None".into()
            } else {
                error_type_name_str(&values[0])
            }
        ))
    })?;
    let shared = match initialized(&this) {
        Ok(shared) => shared,
        Err(error) => {
            let _ = target.release(interp);
            return Err(error);
        }
    };
    let mut out = vec![0u8; target.len];
    let result = locked(interp, &this, &shared, |interp, core| {
        core.check_closed(interp, "readinto of closed file")?;
        let n = core.readahead();
        let mut written = 0i64;
        if n > 0 {
            let len = out.len() as i64;
            if n >= len {
                let data = core.buffered_bytes(core.pos, len);
                out.copy_from_slice(&data);
                core.pos += len;
                return Ok(Some(len));
            }
            let data = core.buffered_bytes(core.pos, n);
            out[..n as usize].copy_from_slice(&data);
            core.pos += n;
            written = n;
        }
        core.readinto_locked(interp, &mut out, written, readinto1)
    });
    let copied = match &result {
        Ok(Some(n)) => *n as usize,
        _ => 0,
    };
    {
        let mut data = target.data.borrow_mut();
        let start = target.offset.min(data.len());
        let end = (start + copied).min(data.len());
        data[start..end].copy_from_slice(&out[..end - start]);
    }
    target.release(interp)?;
    Ok(result?.map_or_else(Value::none, Value::int))
}

pub(super) fn readinto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    readinto_generic(interp, args, false)
}

pub(super) fn readinto1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    readinto_generic(interp, args, true)
}

/// `_buffered_readline(self, limit)`.
fn readline_impl(
    interp: &mut Interpreter,
    this: &Value,
    shared: &Shared,
    limit: i64,
) -> Result<Vec<u8>> {
    locked(interp, this, shared, |interp, core| {
        core.check_closed(interp, "readline of closed file")?;
        // First, try to find a line in the buffer.
        let mut n = core.readahead();
        if limit >= 0 && n > limit {
            n = limit;
        }
        if n > 0 || limit == 0 {
            let start = core.pos as usize;
            let buffer = core.buffer.as_deref().unwrap_or_default();
            let window = &buffer[start..start + n as usize];
            if let Some(at) = memchr::memchr(b'\n', window) {
                let line = window[..=at].to_vec();
                core.pos += at as i64 + 1;
                return Ok(line);
            }
            if n == limit {
                let line = window.to_vec();
                core.pos += n;
                return Ok(line);
            }
        }
        core.readline_locked(interp, limit, n)
    })
}

/// `readline(size=-1, /)`.
pub(super) fn readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, shared) = this_and_state(args, "readline")?;
    let values = clinic_args(args, "readline", 0, 1)?;
    let limit = match values.first() {
        Some(value) => optional_ssize_arg(interp, value)?,
        None => -1,
    };
    let shared = initialized_from(&this, shared)?;
    readline_impl(interp, &this, &shared, limit).map(Value::bytes)
}

/// [`this_of`] plus the receiver's state when it has one: a receiver holding
/// buffered state is one of the three classes (only their `__init__`
/// installs it), so the class test is skipped on the hot path.
fn this_and_state(args: &[ExpandedCallArg], name: &str) -> Result<(Value, Option<Rc<Shared>>)> {
    if let Some(first) = args.first().filter(|arg| arg.name.is_none())
        && let Some(shared) = shared_of(&first.value)
    {
        return Ok((first.value.clone(), Some(shared)));
    }
    Ok((this_of(args, name)?, None))
}

/// `CHECK_INITIALIZED` with the state [`this_and_state`] found.
fn initialized_from(this: &Value, shared: Option<Rc<Shared>>) -> Result<Rc<Shared>> {
    let Some(shared) = shared else {
        return initialized(this);
    };
    if shared.raw.borrow().is_none() {
        return Err(value_error("raw stream has been detached"));
    }
    Ok(shared)
}

/// `buffered_iternext` (BufferedReader / BufferedRandom).
pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, shared) = this_and_state(args, "__next__")?;
    if args.len() != 1 {
        return Err(type_error(format!(
            "expected 0 arguments, got {}",
            args.len() - 1
        )));
    }
    let shared = initialized_from(&this, shared)?;
    match next_line(interp, &this, &shared)? {
        Some(line) => Ok(line),
        None => Err(PyError::named("StopIteration", String::new())),
    }
}

/// `buffered_iternext` for a receiver whose state is known: the next line,
/// or `None` at the end of the stream.
fn next_line(interp: &mut Interpreter, this: &Value, shared: &Shared) -> Result<Option<Value>> {
    let exact = classes::is_exact(this, shared.kind.class());
    let line = if exact {
        readline_impl(interp, this, shared, -1)?
    } else {
        let line = method(interp, this, "readline", &[])?;
        let exact_len = match line.kind() {
            ValueKind::Bytes(bytes) => Some(bytes.len()),
            _ => None,
        };
        match exact_len {
            Some(0) => return Ok(None),
            Some(_) => return Ok(Some(line)),
            None => match bytes_of(&line) {
                Some(bytes) => bytes,
                None => {
                    return Err(os_error(format!(
                        "readline() should have returned a bytes object, not '{}'",
                        error_type_name_str(&line)
                    )));
                }
            },
        }
    };
    if line.is_empty() {
        return Ok(None);
    }
    Ok(Some(Value::bytes(line)))
}

/// The line iterator `IOBase.readlines()` may drive natively: an exact
/// buffered reader's `buffered_iternext` (its `__iter__` is `IOBase`'s, which
/// returns the object itself).
pub(super) fn exact_line_source(this: &Value) -> Option<Rc<Shared>> {
    let shared = shared_of(this)?;
    (shared.kind != Kind::Writer && classes::is_exact_unmodified(this, shared.kind.class()))
        .then_some(shared)
}

/// One step of [`exact_line_source`]'s iteration.
pub(super) fn exact_next_line(
    interp: &mut Interpreter,
    this: &Value,
    shared: &Shared,
) -> Result<Option<Value>> {
    if shared.raw.borrow().is_none() {
        return Err(value_error("raw stream has been detached"));
    }
    next_line(interp, this, shared)
}

/// `write(buffer, /)`.
pub(super) fn write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "write")?;
    let values = clinic_args(args, "write", 1, 1)?;
    let data = crate::builtin_modules::_bz2::buffer_arg(interp, &values[0])?.into_owned();
    let shared = initialized(&this)?;
    locked(interp, &this, &shared, |interp, core| {
        core.write(interp, &data)
    })
    .map(Value::int)
}

/// `write(data)` on a buffered object from Rust (the `TextIOWrapper` fast
/// path): exactly `write()` without the argument conversion.
pub(crate) fn write_bytes(
    interp: &mut Interpreter,
    this: &Value,
    shared: &Shared,
    data: &[u8],
) -> Result<i64> {
    if shared.raw.borrow().is_none() {
        return Err(value_error("raw stream has been detached"));
    }
    locked(interp, this, shared, |interp, core| {
        core.write(interp, data)
    })
}

/// `read1(size)` / `read(size)` from Rust (the `TextIOWrapper` fast path).
pub(crate) fn read_chunk(
    interp: &mut Interpreter,
    this: &Value,
    shared: &Shared,
    size: i64,
    read1: bool,
) -> Result<Vec<u8>> {
    if shared.raw.borrow().is_none() {
        return Err(value_error("raw stream has been detached"));
    }
    locked(interp, this, shared, |interp, core| {
        core.check_closed(interp, "read of closed file")?;
        if read1 {
            if size == 0 {
                return Ok(Vec::new());
            }
            let have = core.readahead();
            if have > 0 {
                return Ok(core.read_fast(have.min(size)).unwrap_or_default());
            }
            if core.writable {
                core.flush_and_rewind(interp)?;
            }
            core.reset_read_buf();
            let mut out = pyrust_builtins::bytes::zeroed_bytes(size as usize)?;
            let r = core.raw_read(interp, &mut out)?.unwrap_or(0);
            out.truncate(r);
            Ok(out)
        } else if size < 0 {
            Ok(core.read_all(interp)?.unwrap_or_default())
        } else if let Some(data) = core.read_fast(size) {
            Ok(data)
        } else {
            Ok(core.read_generic(interp, size)?.unwrap_or_default())
        }
    })
}

/// `flush()` (BufferedWriter / BufferedRandom).
pub(super) fn flush(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "flush")?;
    clinic_args(args, "flush", 0, 0)?;
    flush_impl(interp, &this)?;
    Ok(Value::none())
}

/// `_io__Buffered_flush_impl`, also the `TextIOWrapper` fast path.
pub(crate) fn flush_impl(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let shared = initialized(this)?;
    locked(interp, this, &shared, |interp, core| {
        core.check_closed(interp, "flush of closed file")?;
        core.flush_and_rewind(interp)
    })
}

/// `flush()` of `BufferedReader`: `raw.flush()`.
pub(super) fn simple_flush(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "flush")?;
    clinic_args(args, "flush", 0, 0)?;
    let shared = initialized(&this)?;
    let raw = shared.raw()?;
    method(interp, &raw, "flush", &[])
}

/// `tell()`.
pub(super) fn tell(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "tell")?;
    clinic_args(args, "tell", 0, 0)?;
    tell_impl(interp, &this).map(Value::int)
}

pub(crate) fn tell_impl(interp: &mut Interpreter, this: &Value) -> Result<i64> {
    let shared = initialized(this)?;
    locked(interp, this, &shared, |interp, core| {
        let pos = core.raw_tell(interp)? - core.raw_offset();
        Ok(pos.max(0))
    })
}

/// `seek(target, whence=0, /)`.
pub(super) fn seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "seek")?;
    let values = clinic_args(args, "seek", 1, 2)?;
    let whence = match values.get(1) {
        Some(value) => c_int(interp, value)?,
        None => 0,
    };
    seek_impl(interp, &this, &values[0], whence).map(Value::int)
}

pub(crate) fn seek_impl(
    interp: &mut Interpreter,
    this: &Value,
    targetobj: &Value,
    whence: i64,
) -> Result<i64> {
    let shared = initialized(this)?;
    if !(0..=2).contains(&whence) && !seek_hole_data(whence) {
        return Err(value_error(&format!("whence value {whence} unsupported")));
    }
    let raw = shared.raw()?;
    locked(interp, this, &shared, |interp, core| {
        core.check_closed(interp, "seek of closed file")?;
        if core.raw_fileio {
            if !file_io::with_file(&raw, |st| st.seekable())? {
                return Err(unsupported(interp, "File or stream is not seekable."));
            }
        } else {
            check_capability(interp, &raw, "seekable", "File or stream is not seekable.")?;
        }
        let mut target = off_t(interp, targetobj)?;
        // SEEK_SET and SEEK_CUR can stay inside the buffer.
        if (whence == 0 || whence == 1) && core.readable {
            let current = core.raw_tell_cached(interp)?;
            let avail = core.readahead();
            if avail > 0 {
                let offset = if whence == 0 {
                    target - (current - core.raw_offset())
                } else {
                    target
                };
                if offset >= -core.pos && offset <= avail {
                    core.pos += offset;
                    return Ok((current - avail + offset).max(0));
                }
            }
        }
        // Fallback: invoke raw seek() method and clear buffer.
        if core.writable {
            core.flush_unlocked(interp)?;
        }
        if whence == 1 {
            target -= core.raw_offset();
        }
        let n = core.raw_seek(interp, target, whence)?;
        core.raw_pos = -1;
        if core.readable {
            core.reset_read_buf();
        }
        Ok(n)
    })
}

/// `SEEK_HOLE` / `SEEK_DATA`, accepted where the platform defines them.
fn seek_hole_data(whence: i64) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        whence == 3 || whence == 4
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = whence;
        false
    }
}

/// `truncate(pos=None, /)`.
pub(super) fn truncate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "truncate")?;
    let values = clinic_args(args, "truncate", 0, 1)?;
    let pos = values.into_iter().next().unwrap_or_else(Value::none);
    truncate_impl(interp, &this, pos)
}

pub(crate) fn truncate_impl(interp: &mut Interpreter, this: &Value, pos: Value) -> Result<Value> {
    let shared = initialized(this)?;
    locked(interp, this, &shared, |interp, core| {
        core.check_closed(interp, "truncate of closed file")?;
        if !core.writable {
            return Err(unsupported(interp, "truncate"));
        }
        core.flush_and_rewind(interp)?;
        let raw = core.raw.clone();
        let result = method(interp, &raw, "truncate", &[pos])?;
        if core.raw_tell(interp).is_err() {
            pyrust_core::reset_captured_error_frames();
        }
        Ok(result)
    })
}

/// `close()`.
pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "close")?;
    clinic_args(args, "close", 0, 0)?;
    close_impl(interp, &this)
}

pub(crate) fn close_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let shared = initialized(this)?;
    let raw = shared.raw()?;
    let closed = locked(interp, this, &shared, |interp, core| {
        raw_closed(interp, &raw, core.raw_fileio)
    })?;
    if closed {
        return Ok(Value::none());
    }
    // A forgotten buffered file warns through its raw stream while it is
    // being finalized (`buffered_dealloc_warn`, issue #4044).
    if super::file_io::is_finalizing(interp, this) {
        let _ = forward_dealloc_warn(interp, &raw, this);
    }
    // flush() will most probably re-take the lock, so it runs unlocked.
    let flushed = method(interp, this, "flush", &[]);
    let closing = locked(interp, this, &shared, |interp, core| {
        let result = method(interp, &raw, "close", &[]);
        core.buffer = None;
        core.read_end = 0;
        core.pos = 0;
        result
    });
    match (flushed, closing) {
        (Ok(_), result) => result,
        (Err(error), Ok(_)) => Err(error),
        (Err(first), Err(second)) => Err(chain(interp, first, second)),
    }
}

/// `detach()`.
pub(super) fn detach(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "detach")?;
    clinic_args(args, "detach", 0, 0)?;
    detach_impl(interp, &this)
}

pub(crate) fn detach_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let shared = initialized(this)?;
    method(interp, this, "flush", &[])?;
    let raw = shared.raw.borrow_mut().take().unwrap_or_else(Value::none);
    if let Some(mut core) = shared.core.borrow_mut().take() {
        // Nothing is pending after the flush: forget the buffer silently.
        core.reset_write_buf();
    }
    Ok(raw)
}

/// A method forwarded to `raw` after `CHECK_INITIALIZED` (`seekable`,
/// `readable`, `writable`, `fileno`, `isatty`).
pub(super) fn forward(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
) -> Result<Value> {
    let this = this_of(args, name)?;
    clinic_args(args, name, 0, 0)?;
    let shared = initialized(&this)?;
    let raw = shared.raw()?;
    super::open::call_forwarded(interp, &raw, name)
}

/// `_dealloc_warn(source, /)`: forwarded to `raw._dealloc_warn`.
pub(super) fn dealloc_warn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "_dealloc_warn")?;
    let values = clinic_args(args, "_dealloc_warn", 1, 1)?;
    if let Some(shared) = shared_of(&this)
        && let Ok(raw) = shared.raw()
    {
        forward_dealloc_warn(interp, &raw, &values[0])?;
    }
    Ok(Value::none())
}

/// `raw._dealloc_warn(source)`, natively for an exact `FileIO`; a failing
/// call is dropped (`PyErr_Clear`).
fn forward_dealloc_warn(interp: &mut Interpreter, raw: &Value, source: &Value) -> Result<()> {
    if classes::is_exact(raw, IoClass::FileIO) {
        super::file_io::warn_unclosed(interp, raw, source);
        return Ok(());
    }
    if let Some(warn) = lookup_attr(interp, raw, "_dealloc_warn")? {
        let _ = swallow(|| call(interp, warn, std::slice::from_ref(source)));
    }
    Ok(())
}

/// `__sizeof__()`.
pub(super) fn sizeof(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let this = this_of(args, "__sizeof__")?;
    clinic_args(args, "__sizeof__", 0, 0)?;
    let buffer_size = shared_of(&this)
        .and_then(|shared| {
            shared
                .core
                .try_borrow()
                .ok()
                .and_then(|core| core.as_ref().map(|core| core.buffer_size))
        })
        .unwrap_or(0);
    // `sizeof(buffered)` on 64-bit builds.
    Ok(Value::int(184 + buffer_size))
}

/// `buffered_repr`.
pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = this_of(args, "__repr__")?;
    let tp_name = classes::tp_name_of(&this);
    let name = crate::builtin_modules::bz2::support::try_except(interp, "ValueError", |interp| {
        lookup_attr(interp, &this, "name")
    })?
    .unwrap_or_default();
    match name {
        None => Ok(Value::string(format!("<{tp_name}>"))),
        Some(name) => {
            let shown = super::open::repr_guarded(interp, &this, &tp_name, &name)?;
            Ok(Value::string(format!("<{tp_name} name={shown}>")))
        }
    }
}

/// The `raw` member.
pub(super) fn raw_get(this: &Value) -> Result<Value> {
    Ok(shared_of(this)
        .and_then(|shared| shared.raw.borrow().clone())
        .unwrap_or_else(Value::none))
}

/// The `closed` / `name` / `mode` getsets: `raw.<attribute>`.
pub(super) fn raw_attribute(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    let shared = initialized(this)?;
    let raw = shared.raw()?;
    if name == "closed"
        && shared.raw_fileio
        && let Some(closed) = file_io::fast_closed(&raw)
    {
        return Ok(Value::bool_(closed));
    }
    interp.get_attr(&raw, name)
}

/// Whether the buffered object `this` is closed, natively when possible.
pub(crate) fn closed_fast(interp: &mut Interpreter, this: &Value, shared: &Shared) -> Result<bool> {
    let raw = shared.raw()?;
    let _ = this;
    raw_closed(interp, &raw, shared.raw_fileio)
}

// ── BufferedRWPair ───────────────────────────────────────────────────────────

/// The native state of a `BufferedRWPair`.
struct Pair {
    reader: Value,
    writer: Value,
}

fn pair_receiver(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    classes::receiver(args, IoClass::BufferedRWPair, name)
}

/// `BufferedRWPair.__init__(reader, writer, buffer_size=DEFAULT_BUFFER_SIZE, /)`.
pub(super) fn pair_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = pair_receiver(args, "__init__")?;
    if args.iter().skip(1).any(|arg| arg.name.is_some()) {
        return Err(type_error("BufferedRWPair() takes no keyword arguments"));
    }
    let given = args.len() - 1;
    if !(2..=3).contains(&given) {
        return Err(type_error(if given < 2 {
            format!("BufferedRWPair expected at least 2 arguments, got {given}")
        } else {
            format!("BufferedRWPair expected at most 3 arguments, got {given}")
        }));
    }
    let reader = args[1].value.clone();
    let writer = args[2].value.clone();
    let buffer_size = match args.get(3) {
        Some(arg) => ssize_arg(interp, &arg.value)?,
        None => DEFAULT_BUFFER_SIZE,
    };
    check_capability(
        interp,
        &reader,
        "readable",
        "File or stream is not readable.",
    )?;
    check_capability(
        interp,
        &writer,
        "writable",
        "File or stream is not writable.",
    )?;
    let reader_class = classes::class(interp, IoClass::BufferedReader)?;
    let reader = call(
        interp,
        Value::py_class(reader_class),
        &[reader, Value::int(buffer_size)],
    )?;
    let writer_class = classes::class(interp, IoClass::BufferedWriter)?;
    let writer = call(
        interp,
        Value::py_class(writer_class),
        &[writer, Value::int(buffer_size)],
    )?;
    set_native_state(&this, Pair { reader, writer })?;
    interp.arm_finalizers();
    Ok(Value::none())
}

fn pair_parts(this: &Value) -> Result<(Value, Value)> {
    try_with_native_state(this, |pair: &Pair| {
        (pair.reader.clone(), pair.writer.clone())
    })
    .ok_or_else(|| value_error("I/O operation on uninitialized object"))
}

/// `_forward_call(self->reader | self->writer, name, args)`.
pub(super) fn pair_forward(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
    to_writer: bool,
    no_args_only: bool,
) -> Result<Value> {
    let this = pair_receiver(args, name)?;
    if no_args_only {
        no_args(args, &format!("BufferedRWPair.{name}"))?;
    } else if args.iter().skip(1).any(|arg| arg.name.is_some()) {
        return Err(type_error(format!(
            "BufferedRWPair.{name}() takes no keyword arguments"
        )));
    }
    let (reader, writer) = pair_parts(&this)?;
    let target = if to_writer { writer } else { reader };
    let positional: Vec<Value> = args[1..].iter().map(|arg| arg.value.clone()).collect();
    let callee = match interp.get_attr(&target, name) {
        Ok(callee) => callee,
        Err(_) => return Err(PyError::named("AttributeError", name.to_string())),
    };
    call(interp, callee, &positional)
}

/// `BufferedRWPair.close()`: the writer, then the reader.
pub(super) fn pair_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = pair_receiver(args, "close")?;
    no_args(args, "BufferedRWPair.close")?;
    let (reader, writer) = pair_parts(&this)?;
    let first = method(interp, &writer, "close", &[]);
    let second = method(interp, &reader, "close", &[]);
    match (first, second) {
        (Ok(_), result) => result,
        (Err(error), Ok(_)) => Err(error),
        (Err(first), Err(second)) => Err(chain(interp, first, second)),
    }
}

/// `BufferedRWPair.isatty()`: the writer's, else the reader's.
pub(super) fn pair_isatty(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = pair_receiver(args, "isatty")?;
    no_args(args, "BufferedRWPair.isatty")?;
    let (reader, writer) = pair_parts(&this)?;
    let result = super::open::call_forwarded(interp, &writer, "isatty")?;
    if !matches!(result.kind(), ValueKind::Bool(false)) {
        return Ok(result);
    }
    super::open::call_forwarded(interp, &reader, "isatty")
}

/// The `closed` getset: `self.writer.closed`.
pub(super) fn pair_closed(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let Some(writer) = try_with_native_state(this, |pair: &Pair| pair.writer.clone()) else {
        return Err(PyError::named(
            "RuntimeError",
            "the BufferedRWPair object is being garbage-collected".to_string(),
        ));
    };
    interp.get_attr(&writer, "closed")
}
