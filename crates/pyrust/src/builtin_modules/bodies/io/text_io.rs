//! `io.TextIOWrapper`: CPython 3.12.3's `textio` (`Modules/_io/textio.c`).
//!
//! The decoded characters are kept as one string with a byte cursor, the
//! `tell()` cookies are CPython's, and a wrapper over an exact native
//! buffered object (what `open()` builds) talks to it without method calls,
//! as CPython's C code does through its type checks.

use std::cell::{RefCell, RefMut};
use std::rc::Rc;

use num_bigint::BigInt;
use num_bigint::Sign;

use crate::builtin_modules::_pickle::support::lookup_attr;
use crate::builtin_modules::bz2::support::{
    call, int_i64, io_closed_error, method, str_text, swallow, try_except, type_error, unsupported,
};
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, error_type_name_str};
use crate::value::{Value, ValueKind};

use super::buffered::{self, Shared as BufferedShared};
use super::classes::{self, IoClass};
use super::file_io;
use super::iobase::{clinic_args, one_arg, retry_eintr};
use super::newline_decoder::NewlineState;
use super::text_codec::{
    NativeCodec, TextDecoder, TextEncoder, advance_chars, char_count, lookup_text_encoding,
};

const TP_NAME: &str = "_io.TextIOWrapper";

/// A `tell()` cookie (`cookie_type` in `textio.c`).
#[derive(Default, Clone)]
struct Cookie {
    start_pos: i64,
    dec_flags: i64,
    bytes_to_feed: i64,
    chars_to_skip: i64,
    need_eof: bool,
}

impl Cookie {
    /// `textiowrapper_build_cookie`: the little-endian struct as an
    /// unsigned int.
    fn build(&self) -> Value {
        let mut bytes = Vec::with_capacity(21);
        bytes.extend_from_slice(&self.start_pos.to_le_bytes());
        bytes.extend_from_slice(&(self.dec_flags as i32).to_le_bytes());
        bytes.extend_from_slice(&(self.bytes_to_feed as i32).to_le_bytes());
        bytes.extend_from_slice(&(self.chars_to_skip as i32).to_le_bytes());
        bytes.push(u8::from(self.need_eof));
        Value::bigint(BigInt::from_bytes_le(Sign::Plus, &bytes))
    }

    /// `textiowrapper_parse_cookie` of an `int` (`_PyLong_AsByteArray`,
    /// unsigned, 21 bytes).
    fn parse(value: &Value) -> Result<Self> {
        let n: BigInt = match value.kind() {
            ValueKind::Int(n) => BigInt::from(n),
            ValueKind::Bool(b) => BigInt::from(u8::from(b)),
            ValueKind::BigInt(n) => n.clone(),
            _ => return Err(type_error("an integer is required")),
        };
        let (sign, mut bytes) = n.to_bytes_le();
        if sign == Sign::Minus {
            return Err(PyError::named(
                "OverflowError",
                "can't convert negative int to unsigned".to_string(),
            ));
        }
        if bytes.len() > 21 {
            return Err(PyError::named(
                "OverflowError",
                "int too big to convert".to_string(),
            ));
        }
        bytes.resize(21, 0);
        let i32_at = |at: usize| {
            i64::from(i32::from_le_bytes([
                bytes[at],
                bytes[at + 1],
                bytes[at + 2],
                bytes[at + 3],
            ]))
        };
        let mut start = [0u8; 8];
        start.copy_from_slice(&bytes[..8]);
        Ok(Self {
            start_pos: i64::from_le_bytes(start),
            dec_flags: i32_at(8),
            bytes_to_feed: i32_at(12),
            chars_to_skip: i32_at(16),
            need_eof: bytes[20] != 0,
        })
    }
}

/// The state behind a `TextIOWrapper`.
pub(crate) struct TextCore {
    /// `None` once detached.
    buffer: Option<Value>,
    /// The buffer's native state when it is an exact buffered class.
    fast: Option<Rc<BufferedShared>>,
    /// The buffer's raw stream when it is an exact `FileIO` (CPython's
    /// `self->raw`, for the closed checks).
    raw: Option<Value>,
    encoding: Value,
    errors: Value,
    decoder: Option<TextDecoder>,
    encoder: Option<TextEncoder>,
    readuniversal: bool,
    readtranslate: bool,
    readnl: Option<String>,
    writetranslate: bool,
    writenl: Option<&'static str>,
    line_buffering: bool,
    write_through: bool,
    encoding_start_of_stream: bool,
    /// `decoded_chars` (`None` is CPython's `NULL`).
    decoded: Option<String>,
    /// Byte offset of `decoded_chars_used` in `decoded`.
    decoded_pos: usize,
    snapshot: Option<(i64, Vec<u8>)>,
    seekable: bool,
    telling: bool,
    has_read1: bool,
    b2cratio: f64,
    /// `pending_bytes`; `pending_some` tells an empty list from `NULL`.
    pending: Vec<u8>,
    pending_some: bool,
    chunk_size: i64,
}

/// The native state of a `TextIOWrapper`.
pub(crate) struct TextShared {
    /// `Py_IS_TYPE(self, TextIOWrapper)`.
    exact: bool,
    core: RefCell<Option<TextCore>>,
}

impl TextCore {
    /// Exit / drop safety net: hand pending bytes to a native buffer.
    fn flush_pending_native(&mut self) {
        if !self.pending.is_empty()
            && let Some(fast) = &self.fast
        {
            buffered::write_native_best_effort(fast, &self.pending);
            self.pending.clear();
            self.pending_some = false;
        }
    }
}

impl Drop for TextCore {
    fn drop(&mut self) {
        self.flush_pending_native();
    }
}

impl pyrust_builtins::file::ExitFlush for TextShared {
    fn flush_at_exit(&self) {
        if let Ok(mut core) = self.core.try_borrow_mut()
            && let Some(core) = core.as_mut()
        {
            core.flush_pending_native();
        }
    }
}

// ── State access ─────────────────────────────────────────────────────────────

fn receiver(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    classes::receiver(args, IoClass::TextIOWrapper, name)
}

fn uninitialized() -> PyError {
    PyError::named(
        "ValueError",
        "I/O operation on uninitialized object".to_string(),
    )
}

fn detached() -> PyError {
    PyError::named(
        "ValueError",
        "underlying buffer has been detached".to_string(),
    )
}

fn state_of(this: &Value) -> Option<Rc<TextShared>> {
    try_with_native_state(this, |shared: &Rc<TextShared>| Rc::clone(shared))
}

/// `CHECK_INITIALIZED`.
fn shared(this: &Value) -> Result<Rc<TextShared>> {
    initialized_from(state_of(this))
}

/// `CHECK_INITIALIZED` with the state [`receiver_and_state`] found.
fn initialized_from(shared: Option<Rc<TextShared>>) -> Result<Rc<TextShared>> {
    let shared = shared.ok_or_else(uninitialized)?;
    if shared.core.borrow().is_none() {
        return Err(uninitialized());
    }
    Ok(shared)
}

/// [`receiver`] plus the receiver's state when it has one: only
/// `TextIOWrapper.__init__` installs that state, so a receiver holding it is
/// an instance and the class test is skipped on the hot path.
fn receiver_and_state(
    args: &[ExpandedCallArg],
    name: &str,
) -> Result<(Value, Option<Rc<TextShared>>)> {
    if let Some(first) = args.first().filter(|arg| arg.name.is_none())
        && let Some(shared) = state_of(&first.value)
    {
        return Ok((first.value.clone(), Some(shared)));
    }
    Ok((receiver(args, name)?, None))
}

fn core(shared: &TextShared) -> Result<RefMut<'_, TextCore>> {
    let borrow = shared
        .core
        .try_borrow_mut()
        .map_err(|_| PyError::named("RuntimeError", format!("reentrant call inside {TP_NAME}")))?;
    RefMut::filter_map(borrow, Option::as_mut).map_err(|_| uninitialized())
}

/// `CHECK_ATTACHED`: the buffer.
fn attached(shared: &TextShared) -> Result<Value> {
    let core = core(shared)?;
    core.buffer.clone().ok_or_else(detached)
}

/// `CHECK_CLOSED` (after `CHECK_ATTACHED`).
fn check_closed(interp: &mut Interpreter, this: &Value, shared: &TextShared) -> Result<()> {
    if !shared.exact {
        return super::iobase::check_closed(interp, this);
    }
    let (buffer, fast) = {
        let core = core(shared)?;
        let Some(buffer) = &core.buffer else {
            return Err(detached());
        };
        // Over an exact `FileIO` the answer is native: no Python code runs,
        // so nothing can re-enter while the core is borrowed.
        if let Some(raw) = &core.raw {
            if file_io::fast_closed(raw).unwrap_or(true) {
                return Err(io_closed_error());
            }
            return Ok(());
        }
        (buffer.clone(), core.fast.clone())
    };
    let closed = if let Some(fast) = fast {
        buffered::closed_fast(interp, &buffer, &fast)?
    } else {
        let closed = interp.get_attr(&buffer, "closed")?;
        interp.truthy_value(&closed)?
    };
    if closed {
        return Err(io_closed_error());
    }
    Ok(())
}

// ── Buffer calls ─────────────────────────────────────────────────────────────

impl TextCore {
    fn buffer(&self) -> Result<Value> {
        self.buffer.clone().ok_or_else(detached)
    }

    /// `buffer.write(data)` (retried on `EINTR`).
    fn buffer_write(&self, interp: &mut Interpreter, data: Vec<u8>) -> Result<()> {
        let buffer = self.buffer()?;
        if let Some(fast) = &self.fast {
            buffered::write_bytes(interp, &buffer, fast, &data)?;
            return Ok(());
        }
        let data = Value::bytes(data);
        retry_eintr(interp, |interp| {
            method(interp, &buffer, "write", std::slice::from_ref(&data))
        })?;
        Ok(())
    }

    /// `buffer.flush()`.
    fn buffer_flush(&self, interp: &mut Interpreter) -> Result<Value> {
        let buffer = self.buffer()?;
        method(interp, &buffer, "flush", &[])
    }

    /// `buffer.read1(size)` / `buffer.read(size)` as bytes.
    fn buffer_read(&self, interp: &mut Interpreter, size: i64, read1: bool) -> Result<Vec<u8>> {
        let buffer = self.buffer()?;
        if let Some(fast) = &self.fast {
            return buffered::read_chunk(interp, &buffer, fast, size, read1);
        }
        let name = if read1 { "read1" } else { "read" };
        let args = if size < 0 && !read1 {
            Vec::new()
        } else {
            vec![Value::int(size)]
        };
        let input = method(interp, &buffer, name, &args)?;
        match input.kind() {
            ValueKind::Bytes(bytes) => Ok(bytes.as_slice().to_vec()),
            _ => match crate::builtin_modules::_bz2::buffer_arg(interp, &input) {
                Ok(bytes) => Ok(bytes.into_owned()),
                Err(_) => Err(type_error(format!(
                    "underlying {name}() should have returned a bytes-like object, not '{}'",
                    error_type_name_str(&input)
                ))),
            },
        }
    }

    /// `buffer.tell()`.
    fn buffer_tell(&self, interp: &mut Interpreter) -> Result<Value> {
        let buffer = self.buffer()?;
        if self.fast.is_some() {
            return buffered::tell_impl(interp, &buffer).map(Value::int);
        }
        method(interp, &buffer, "tell", &[])
    }

    /// `buffer.seek(pos[, whence])`.
    fn buffer_seek(
        &self,
        interp: &mut Interpreter,
        pos: i64,
        whence: Option<i64>,
    ) -> Result<Value> {
        let buffer = self.buffer()?;
        if self.fast.is_some() {
            return buffered::seek_impl(interp, &buffer, &Value::int(pos), whence.unwrap_or(0))
                .map(Value::int);
        }
        let mut args = vec![Value::int(pos)];
        if let Some(whence) = whence {
            args.push(Value::int(whence));
        }
        method(interp, &buffer, "seek", &args)
    }

    // ── Decoded characters ───────────────────────────────────────────────────

    fn set_decoded(&mut self, decoded: Option<String>) {
        self.decoded = decoded;
        self.decoded_pos = 0;
    }

    /// `textiowrapper_get_decoded_chars(n)`; a negative `n` takes all.
    fn get_decoded(&mut self, n: i64) -> String {
        let Some(decoded) = &self.decoded else {
            return String::new();
        };
        let bytes = decoded.as_bytes();
        let end = if n < 0 {
            bytes.len()
        } else {
            advance_chars(bytes, self.decoded_pos, n as usize)
        };
        let start = self.decoded_pos;
        self.decoded_pos = end;
        // SAFETY: both offsets are character boundaries of `decoded`.
        unsafe { String::from_utf8_unchecked(bytes[start..end].to_vec()) }
    }

    fn decoded_is_empty(&self) -> bool {
        self.decoded.as_ref().is_none_or(String::is_empty)
    }

    /// `_textiowrapper_writeflush`.
    fn writeflush(&mut self, interp: &mut Interpreter) -> Result<()> {
        if !self.pending_some {
            return Ok(());
        }
        let mut pending = std::mem::take(&mut self.pending);
        self.pending_some = false;
        if let Some(fast) = &self.fast {
            // The exact buffered object copies the data; keep the allocation
            // for the next writes.
            let buffer = self.buffer()?;
            buffered::write_bytes(interp, &buffer, fast, &pending)?;
            pending.clear();
            self.pending = pending;
            return Ok(());
        }
        self.buffer_write(interp, pending)
    }

    /// `textiowrapper_read_chunk(size_hint)`.
    fn read_chunk(&mut self, interp: &mut Interpreter, size_hint: i64) -> Result<bool> {
        if self.decoder.is_none() {
            return Err(unsupported(interp, "not readable"));
        }
        let before = if self.telling {
            Some(self.decoder.as_ref().expect("checked").getstate(interp)?)
        } else {
            None
        };
        let size_hint = if size_hint > 0 {
            (self.b2cratio.max(1.0) * size_hint as f64) as i64
        } else {
            size_hint
        };
        let chunk = self.chunk_size.max(size_hint);
        let input = self.buffer_read(interp, chunk, self.has_read1)?;
        let mut eof = input.is_empty();
        let decoded = self
            .decoder
            .as_mut()
            .expect("checked")
            .decode(interp, &input, eof)?;
        let nchars = char_count(decoded.as_bytes());
        self.set_decoded(Some(decoded));
        self.b2cratio = if nchars > 0 {
            input.len() as f64 / nchars as f64
        } else {
            0.0
        };
        if nchars > 0 {
            eof = false;
        }
        if let Some((mut dec_buffer, dec_flags)) = before {
            // At the snapshot point, len(dec_buffer) bytes before the read,
            // the next input to be decoded is dec_buffer + input_chunk.
            dec_buffer.extend_from_slice(&input);
            self.snapshot = Some((dec_flags, dec_buffer));
        }
        Ok(!eof)
    }

    /// `_io_TextIOWrapper_read_impl` after the checks.
    fn read(&mut self, interp: &mut Interpreter, n: i64) -> Result<String> {
        if self.decoder.is_none() {
            return Err(unsupported(interp, "not readable"));
        }
        self.writeflush(interp)?;
        if n < 0 {
            // Read everything.
            let data = self.buffer_read(interp, -1, false)?;
            let decoded = self
                .decoder
                .as_mut()
                .expect("checked")
                .decode(interp, &data, true)?;
            let mut result = self.get_decoded(-1);
            result.push_str(&decoded);
            self.set_decoded(None);
            self.snapshot = None;
            return Ok(result);
        }
        let mut result = self.get_decoded(n);
        let mut remaining = n - char_count(result.as_bytes()) as i64;
        // Keep reading chunks until we have n characters to return.
        while remaining > 0 {
            let more = match self.read_chunk(interp, remaining) {
                Ok(more) => more,
                Err(error) if is_eintr(interp, &error) => continue,
                Err(error) => return Err(error),
            };
            if !more {
                break;
            }
            let chunk = self.get_decoded(remaining);
            remaining -= char_count(chunk.as_bytes()) as i64;
            result.push_str(&chunk);
        }
        Ok(result)
    }

    /// `_PyIO_find_line_ending` over `text`: `Ok(end)` past the line ending,
    /// or `Err(consumed)` (the bytes that can be put aside).
    fn find_line_ending(&self, text: &[u8]) -> std::result::Result<usize, usize> {
        let len = text.len();
        if self.readtranslate {
            // Newlines are already translated, only search for \n.
            return memchr::memchr(b'\n', text).map(|at| at + 1).ok_or(len);
        }
        if self.readuniversal {
            // Universal newline search. Find any of \r, \r\n, \n.
            return match memchr::memchr2(b'\r', b'\n', text) {
                Some(at) if text[at] == b'\r' && text.get(at + 1) == Some(&b'\n') => Ok(at + 2),
                Some(at) => Ok(at + 1),
                None => Err(len),
            };
        }
        let nl = self.readnl.as_deref().unwrap_or("\n").as_bytes();
        if nl.len() == 1 {
            return memchr::memchr(nl[0], text).map(|at| at + 1).ok_or(len);
        }
        let e = len.saturating_sub(nl.len() - 1);
        let mut s = 0;
        while s < e {
            let Some(at) = memchr::memchr(nl[0], &text[s..]).map(|at| at + s) else {
                break;
            };
            if at >= e {
                break;
            }
            if text[at..].starts_with(nl) {
                return Ok(at + nl.len());
            }
            s = at + 1;
        }
        match memchr::memchr(nl[0], &text[e..]) {
            Some(at) => Err(e + at),
            None => Err(len),
        }
    }

    /// [`Self::readline`] as a `str`.  When the whole line is already decoded
    /// (the common case) it is copied once, straight out of the decoded
    /// characters; this is the first round of `_textiowrapper_readline`'s
    /// loop when its line ending is found.
    fn readline_value(&mut self, interp: &mut Interpreter, limit: i64) -> Result<Value> {
        if limit < 0
            && !self.pending_some
            && let Some(decoded) = &self.decoded
        {
            let start = self.decoded_pos;
            if let Ok(end) = self.find_line_ending(&decoded.as_bytes()[start..]) {
                let line = Value::string(&decoded[start..start + end]);
                self.decoded_pos = start + end;
                return Ok(line);
            }
        }
        let line = self.readline(interp, limit)?;
        Ok(Value::string(&line))
    }

    /// `_textiowrapper_readline(limit)` after `CHECK_CLOSED`.
    fn readline(&mut self, interp: &mut Interpreter, limit: i64) -> Result<String> {
        self.writeflush(interp)?;
        let mut chunks: Vec<u8> = Vec::new();
        let mut chunked = 0i64;
        let mut remaining: Option<Vec<u8>> = None;
        loop {
            // First, get some data if necessary.
            let mut res = true;
            while self.decoded_is_empty() {
                res = match self.read_chunk(interp, 0) {
                    Ok(res) => res,
                    Err(error) if is_eintr(interp, &error) => continue,
                    Err(error) => return Err(error),
                };
                if !res {
                    break;
                }
            }
            if !res {
                // End of file.
                self.set_decoded(None);
                self.snapshot = None;
                break;
            }
            let decoded = self.decoded.take().unwrap_or_default();
            let (line, start, offset_to_buffer): (std::borrow::Cow<'_, [u8]>, usize, usize) =
                match remaining.take() {
                    None => (decoded.as_bytes().into(), self.decoded_pos, 0),
                    Some(mut rem) => {
                        let offset = rem.len();
                        rem.extend_from_slice(decoded.as_bytes());
                        (rem.into(), 0, offset)
                    }
                };
            let found = self.find_line_ending(&line[start..]);
            let mut endpos = match found {
                Ok(end) => start + end,
                Err(consumed) => start + consumed,
            };
            let mut stop = found.is_ok();
            if limit >= 0 {
                let taken = char_count(&line[start..endpos]) as i64;
                if taken + chunked >= limit {
                    endpos = advance_chars(&line, start, (limit - chunked) as usize);
                    stop = true;
                }
            }
            if stop {
                // Our line ends in the current buffer.
                chunks.extend_from_slice(&line[start..endpos]);
                let used = endpos.saturating_sub(offset_to_buffer);
                drop(line);
                self.decoded = Some(decoded);
                self.decoded_pos = used;
                break;
            }
            if endpos > start {
                // No line ending seen yet - put aside current data.
                chunks.extend_from_slice(&line[start..endpos]);
                chunked += char_count(&line[start..endpos]) as i64;
            }
            // There may be some remaining bytes we'll have to prepend to the
            // next chunk of data.
            if endpos < line.len() {
                remaining = Some(line[endpos..].to_vec());
            }
            drop(line);
            // We have consumed the buffer.
            self.set_decoded(None);
        }
        if let Some(rem) = remaining {
            // CPython appends what was set aside before the remainder.
            let mut out = chunks;
            out.extend_from_slice(&rem);
            chunks = out;
        }
        // SAFETY: every slice was cut at character boundaries of strings.
        Ok(unsafe { String::from_utf8_unchecked(chunks) })
    }

    /// `_textiowrapper_decoder_setstate`.
    fn decoder_setstate(&mut self, interp: &mut Interpreter, cookie: &Cookie) -> Result<()> {
        let Some(decoder) = &mut self.decoder else {
            return Ok(());
        };
        if cookie.start_pos == 0 && cookie.dec_flags == 0 {
            decoder.reset(interp)
        } else {
            decoder.setstate(interp, b"", cookie.dec_flags)
        }
    }

    /// `_textiowrapper_encoder_reset(start_of_stream)`.
    fn encoder_reset(&mut self, interp: &mut Interpreter, start_of_stream: bool) -> Result<()> {
        let Some(encoder) = &self.encoder else {
            return Ok(());
        };
        if start_of_stream {
            encoder.reset(interp)?;
            self.encoding_start_of_stream = true;
        } else {
            encoder.setstate_zero(interp)?;
            self.encoding_start_of_stream = false;
        }
        Ok(())
    }

    /// `_textiowrapper_fix_encoder_state`.
    fn fix_encoder_state(&mut self, interp: &mut Interpreter) -> Result<()> {
        if !self.seekable || self.encoder.is_none() {
            return Ok(());
        }
        self.encoding_start_of_stream = true;
        let cookie = self.buffer_tell(interp)?;
        let at_start = match cookie.kind() {
            ValueKind::Int(n) => n == 0,
            ValueKind::Bool(b) => !b,
            _ => {
                let eq =
                    interp.eval_binary(cookie.clone(), crate::ast::BinaryOp::Eq, Value::int(0))?;
                interp.truthy_value(&eq)?
            }
        };
        if !at_start {
            self.encoding_start_of_stream = false;
            self.encoder
                .as_ref()
                .expect("checked")
                .setstate_zero(interp)?;
        }
        Ok(())
    }

    /// `set_newline(self, newline)`.
    fn set_newline(&mut self, newline: Option<&str>) {
        self.readnl = newline.map(str::to_string);
        self.readuniversal = newline.is_none_or(str::is_empty);
        self.readtranslate = newline.is_none();
        self.writetranslate = newline != Some("");
        self.writenl = if !self.readuniversal {
            match newline {
                Some("\r") => Some("\r"),
                Some("\r\n") => Some("\r\n"),
                _ => None,
            }
        } else if cfg!(windows) {
            Some("\r\n")
        } else {
            None
        };
    }

    /// `_textiowrapper_set_decoder` + `_textiowrapper_set_encoder`.
    fn set_codecs(
        &mut self,
        interp: &mut Interpreter,
        native: Option<NativeCodec>,
        info: Option<&Value>,
        errors: &str,
    ) -> Result<()> {
        let buffer = self.buffer()?;
        let readable = super::open::call_forwarded(interp, &buffer, "readable")?;
        if interp.truthy_value(&readable)? {
            let universal = self
                .readuniversal
                .then(|| NewlineState::new(self.readtranslate));
            self.decoder = Some(TextDecoder::new(interp, native, info, errors, universal)?);
        }
        let writable = super::open::call_forwarded(interp, &buffer, "writable")?;
        if interp.truthy_value(&writable)? {
            self.encoder = Some(TextEncoder::new(interp, native, info, errors)?);
        }
        Ok(())
    }
}

fn is_eintr(interp: &mut Interpreter, error: &PyError) -> bool {
    crate::builtin_modules::bz2::support::is_exception(interp, error, "InterruptedError")
}

// ── Construction ─────────────────────────────────────────────────────────────

/// The encoding `None` / `"locale"` stands for.
pub(crate) fn locale_encoding(interp: &mut Interpreter) -> Result<String> {
    let _ = interp;
    Ok(crate::builtin_modules::_locale::getencoding_str())
}

use super::open::utf8_mode;

/// The parsed arguments of `TextIOWrapper(...)`.
pub(crate) struct TextArgs {
    pub(crate) encoding: Option<String>,
    pub(crate) errors: Option<Value>,
    pub(crate) newline: Option<String>,
    pub(crate) line_buffering: bool,
    pub(crate) write_through: bool,
}

/// `str(accept={str, NoneType})` for `TextIOWrapper()`'s arguments.
fn optional_str(value: Option<Value>, arg: &str, owner: &str) -> Result<Option<String>> {
    match value {
        None => Ok(None),
        Some(v) if v.is_none() => Ok(None),
        Some(v) => {
            let text = str_text(&v).ok_or_else(|| {
                type_error(format!(
                    "{owner}() argument '{arg}' must be str or None, not {}",
                    error_type_name_str(&v)
                ))
            })?;
            if text.as_bytes().contains(&0) {
                return Err(PyError::named(
                    "ValueError",
                    "embedded null character".to_string(),
                ));
            }
            Ok(Some(text))
        }
    }
}

/// `validate_newline(newline)`.
fn validate_newline(newline: Option<&str>) -> Result<()> {
    if let Some(nl) = newline
        && !matches!(nl, "" | "\n" | "\r" | "\r\n")
    {
        return Err(PyError::named(
            "ValueError",
            format!("illegal newline value: {nl}"),
        ));
    }
    Ok(())
}

/// Build the state of a wrapper over `buffer` (`_io_TextIOWrapper___init___impl`).
fn build(interp: &mut Interpreter, buffer: Value, args: TextArgs) -> Result<TextCore> {
    if args.encoding.is_none() {
        super::open::warn_default_encoding(interp, Value::int(1))?;
    }
    let errors = match args.errors {
        None => Value::string("strict"),
        Some(v) if v.is_none() => Value::string("strict"),
        Some(v) => {
            let Some(text) = str_text(&v) else {
                return Err(type_error(format!(
                    "TextIOWrapper() argument 'errors' must be str or None, not {}",
                    error_type_name_str(&v)
                )));
            };
            if text.as_bytes().contains(&0) {
                return Err(PyError::named(
                    "ValueError",
                    "embedded null character".to_string(),
                ));
            }
            v
        }
    };
    let errors_text = str_text(&errors).unwrap_or_default();
    validate_newline(args.newline.as_deref())?;
    let encoding = match args.encoding {
        None if utf8_mode(interp) => "utf-8".to_string(),
        None => locale_encoding(interp)?,
        Some(name) if name == "locale" => locale_encoding(interp)?,
        Some(name) => name,
    };
    // Check we have been asked for a real text encoding.
    let (native, info) = lookup_text_encoding(interp, &encoding)?;
    let mut core = TextCore {
        buffer: Some(buffer.clone()),
        fast: None,
        raw: None,
        encoding: Value::string(&encoding),
        errors,
        decoder: None,
        encoder: None,
        readuniversal: true,
        readtranslate: true,
        readnl: None,
        writetranslate: true,
        writenl: None,
        line_buffering: args.line_buffering,
        write_through: args.write_through,
        encoding_start_of_stream: false,
        decoded: None,
        decoded_pos: 0,
        snapshot: None,
        seekable: false,
        telling: false,
        has_read1: false,
        b2cratio: 0.0,
        pending: Vec::new(),
        pending_some: false,
        chunk_size: 8192,
    };
    core.set_newline(args.newline.as_deref());
    core.set_codecs(interp, native, info.as_ref(), &errors_text)?;
    if let Some(fast) = buffered::exact_shared(&buffer) {
        // Cache the raw FileIO object to speed up 'closed' checks.
        let raw = buffered::raw_get(&buffer)?;
        if classes::is_exact(&raw, IoClass::FileIO) {
            core.raw = Some(raw);
        }
        core.fast = Some(fast);
    }
    let seekable = super::open::call_forwarded(interp, &buffer, "seekable")?;
    let seekable = interp.truthy_value(&seekable)?;
    core.seekable = seekable;
    core.telling = seekable;
    core.has_read1 = lookup_attr(interp, &buffer, "read1")?.is_some();
    core.encoding_start_of_stream = false;
    core.fix_encoder_state(interp)?;
    Ok(core)
}

fn install(interp: &mut Interpreter, this: &Value, core: TextCore, exact: bool) -> Result<()> {
    let writable = core.encoder.is_some();
    let shared = Rc::new(TextShared {
        exact,
        core: RefCell::new(Some(core)),
    });
    if writable {
        let weak: std::rc::Weak<dyn pyrust_builtins::file::ExitFlush> = Rc::downgrade(&shared) as _;
        pyrust_builtins::file::register_exit_flush(weak);
    }
    set_native_state(this, shared)?;
    interp.arm_finalizers();
    Ok(())
}

/// `TextIOWrapper.__init__(buffer, encoding=None, errors=None, newline=None,
/// line_buffering=False, write_through=False)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__init__")?;
    let mut slots = crate::builtin_modules::json::args::parse_c(
        "TextIOWrapper",
        &[
            "buffer",
            "encoding",
            "errors",
            "newline",
            "line_buffering",
            "write_through",
        ],
        1,
        &args[1..],
    )?;
    let buffer = slots[0].take().unwrap_or_else(Value::none);
    let encoding = optional_str(slots[1].take(), "encoding", "TextIOWrapper")?;
    let errors = slots[2].take();
    let newline = optional_str(slots[3].take(), "newline", "TextIOWrapper")?;
    let line_buffering = match slots[4].take() {
        Some(v) => interp.truthy_value(&v)?,
        None => false,
    };
    let write_through = match slots[5].take() {
        Some(v) => interp.truthy_value(&v)?,
        None => false,
    };
    // A re-initialized wrapper is uninitialized until this succeeds.
    if let Some(shared) = try_with_native_state(&this, |shared: &Rc<TextShared>| Rc::clone(shared))
        && let Ok(mut core) = shared.core.try_borrow_mut()
    {
        core.take();
    }
    let core = build(
        interp,
        buffer,
        TextArgs {
            encoding,
            errors,
            newline,
            line_buffering,
            write_through,
        },
    )?;
    let exact = classes::is_exact(&this, IoClass::TextIOWrapper);
    install(interp, &this, core, exact)?;
    Ok(Value::none())
}

/// A new exact `TextIOWrapper` over `buffer` (what `open()` creates).
pub(crate) fn create(interp: &mut Interpreter, buffer: Value, args: TextArgs) -> Result<Value> {
    let class = classes::class(interp, IoClass::TextIOWrapper)?;
    let this = classes::bare_instance(interp, &class);
    let core = build(interp, buffer, args)?;
    install(interp, &this, core, true)?;
    Ok(this)
}

// ── Methods ──────────────────────────────────────────────────────────────────

/// `write(text, /)`.
pub(super) fn write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, shared) = receiver_and_state(args, "write")?;
    let text_value = one_arg(args, "TextIOWrapper.write")?;
    let subclass_text;
    let text: &str = match text_value.as_str() {
        Some(text) => text,
        None => {
            let Some(text) = str_text(&text_value) else {
                return Err(type_error(format!(
                    "write() argument must be str, not {}",
                    error_type_name_str(&text_value)
                )));
            };
            subclass_text = text;
            &subclass_text
        }
    };
    let shared = initialized_from(shared)?;
    attached(&shared)?;
    check_closed(interp, &this, &shared)?;
    let mut core = core(&shared)?;
    if core.encoder.is_none() {
        return Err(unsupported(interp, "not writable"));
    }
    let textlen = char_count(text.as_bytes()) as i64;
    let bytes = text.as_bytes();
    let haslf = ((core.writetranslate && core.writenl.is_some()) || core.line_buffering)
        && memchr::memchr(b'\n', bytes).is_some();
    let translated;
    let text: &str = match core.writenl {
        Some(nl) if haslf && core.writetranslate => {
            translated = text.replace('\n', nl);
            &translated
        }
        _ => text,
    };
    let text_needflush = core.write_through;
    let needflush =
        core.line_buffering && (haslf || memchr::memchr(b'\r', text.as_bytes()).is_some());
    let encoder = core.encoder.as_ref().expect("checked");
    let encodefunc = encoder.encodefunc();
    // ASCII text over an ASCII-compatible codec is its own encoding.
    let encoded = match encodefunc {
        Some(codec)
            if codec.ascii_compatible()
                && text.is_ascii()
                && (text.len() as i64) <= core.chunk_size =>
        {
            None
        }
        _ => Some(encoder.encode(interp, text, core.encoding_start_of_stream)?),
    };
    let b: &[u8] = encoded.as_deref().unwrap_or(text.as_bytes());
    if encodefunc.is_some() {
        core.encoding_start_of_stream = false;
    }
    if !core.pending_some {
        core.pending.clear();
        core.pending.extend_from_slice(b);
        core.pending_some = true;
    } else if (core.pending.len() + b.len()) as i64 > core.chunk_size {
        // Prevent to concatenate more than chunk_size data.
        core.writeflush(interp)?;
        core.pending.clear();
        core.pending.extend_from_slice(b);
        core.pending_some = true;
    } else {
        core.pending.extend_from_slice(b);
    }
    if core.pending.len() as i64 >= core.chunk_size || needflush || text_needflush {
        core.writeflush(interp)?;
    }
    if needflush {
        core.buffer_flush(interp)?;
    }
    if core.snapshot.is_some() {
        core.set_decoded(None);
        core.snapshot = None;
    }
    if let Some(decoder) = &mut core.decoder {
        decoder.reset(interp)?;
    }
    Ok(Value::int(textlen))
}

/// `read(size=-1, /)`.
pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "read")?;
    let values = clinic_args(args, "read", 0, 1)?;
    let n = match values.first() {
        Some(value) => buffered::optional_ssize_arg(interp, value)?,
        None => -1,
    };
    let shared = shared(&this)?;
    attached(&shared)?;
    check_closed(interp, &this, &shared)?;
    let text = core(&shared)?.read(interp, n)?;
    Ok(Value::string(&text))
}

/// `readline(size=-1, /)`.
pub(super) fn readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, shared) = receiver_and_state(args, "readline")?;
    let values = clinic_args(args, "readline", 0, 1)?;
    let size = match values.first() {
        Some(value) => buffered::ssize_arg(interp, value)?,
        None => -1,
    };
    let shared = initialized_from(shared)?;
    attached(&shared)?;
    check_closed(interp, &this, &shared)?;
    core(&shared)?.readline_value(interp, size)
}

/// `textiowrapper_iternext`.
pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, shared) = receiver_and_state(args, "__next__")?;
    if args.len() != 1 {
        return Err(type_error(format!(
            "expected 0 arguments, got {}",
            args.len() - 1
        )));
    }
    let shared = initialized_from(shared)?;
    match next_line(interp, &this, &shared)? {
        Some(line) => Ok(line),
        None => Err(PyError::named("StopIteration", String::new())),
    }
}

/// `textiowrapper_iternext` after `CHECK_INITIALIZED`: the next line, or
/// `None` at the end of the stream.
fn next_line(interp: &mut Interpreter, this: &Value, shared: &TextShared) -> Result<Option<Value>> {
    {
        // CHECK_ATTACHED
        let mut core = core(shared)?;
        if core.buffer.is_none() {
            return Err(detached());
        }
        core.telling = false;
    }
    let line = if shared.exact {
        check_closed(interp, this, shared)?;
        core(shared)?.readline_value(interp, -1)?
    } else {
        let line = method(interp, this, "readline", &[])?;
        if str_is_empty(&line).is_none() {
            return Err(PyError::named(
                "OSError",
                format!(
                    "readline() should have returned a str object, not '{}'",
                    error_type_name_str(&line)
                ),
            ));
        }
        line
    };
    if str_is_empty(&line) == Some(true) {
        // Reached EOF or would have blocked.
        let mut core = core(shared)?;
        core.snapshot = None;
        core.telling = core.seekable;
        return Ok(None);
    }
    Ok(Some(line))
}

/// Whether the `str` (or `str` subclass instance) `line` is empty, without
/// copying it; `None` for anything else.
fn str_is_empty(line: &Value) -> Option<bool> {
    if let Some(text) = line.as_str() {
        return Some(text.is_empty());
    }
    crate::interpreter::builtin_data_backing(line)
        .and_then(|backing| backing.as_str().map(str::is_empty))
}

/// The line iterator `IOBase.readlines()` may drive natively: an exact
/// `TextIOWrapper`'s `textiowrapper_iternext` (its `__iter__` is `IOBase`'s,
/// which returns the object itself).
pub(super) fn exact_line_source(this: &Value) -> Option<Rc<TextShared>> {
    state_of(this)
        .filter(|shared| shared.exact && classes::is_exact_unmodified(this, IoClass::TextIOWrapper))
}

/// One step of [`exact_line_source`]'s iteration.
pub(super) fn exact_next_line(
    interp: &mut Interpreter,
    this: &Value,
    shared: &Rc<TextShared>,
) -> Result<Option<Value>> {
    let shared = initialized_from(Some(Rc::clone(shared)))?;
    next_line(interp, this, &shared)
}

/// `flush()`.
pub(super) fn flush(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "flush")?;
    clinic_args(args, "flush", 0, 0)?;
    let shared = shared(&this)?;
    attached(&shared)?;
    check_closed(interp, &this, &shared)?;
    let (buffer, fast) = {
        let mut core = core(&shared)?;
        core.telling = core.seekable;
        core.writeflush(interp)?;
        (core.buffer()?, core.fast.clone())
    };
    if let Some(fast) = fast
        && buffered::is_writable_kind(&fast)
    {
        buffered::flush_impl(interp, &buffer)?;
        return Ok(Value::none());
    }
    method(interp, &buffer, "flush", &[])
}

/// `close()`.
pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "close")?;
    clinic_args(args, "close", 0, 0)?;
    let shared = shared(&this)?;
    let buffer = attached(&shared)?;
    let closed = closed_value(interp, &shared, &buffer)?;
    if interp.truthy_value(&closed)? {
        return Ok(Value::none());
    }
    if let Some(finalizing) = lookup_attr(interp, &this, "_finalizing")?
        && interp.truthy_value(&finalizing)?
    {
        let _ = swallow(|| {
            method(
                interp,
                &buffer,
                "_dealloc_warn",
                std::slice::from_ref(&this),
            )
        });
    }
    let flushed = method(interp, &this, "flush", &[]);
    let closing = method(interp, &buffer, "close", &[]);
    match (flushed, closing) {
        (Ok(_), result) => result,
        (Err(error), Ok(_)) => Err(error),
        (Err(first), Err(second)) => Err(buffered::chain(interp, first, second)),
    }
}

/// `buffer.closed`, natively over an exact `FileIO` chain.
fn closed_value(interp: &mut Interpreter, shared: &TextShared, buffer: &Value) -> Result<Value> {
    let (fast, raw) = {
        let core = core(shared)?;
        (core.fast.clone(), core.raw.clone())
    };
    if let Some(raw) = raw
        && let Some(closed) = file_io::fast_closed(&raw)
    {
        return Ok(Value::bool_(closed));
    }
    if let Some(fast) = fast {
        return buffered::closed_fast(interp, buffer, &fast).map(Value::bool_);
    }
    interp.get_attr(buffer, "closed")
}

/// `detach()`.
pub(super) fn detach(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "detach")?;
    clinic_args(args, "detach", 0, 0)?;
    let shared = shared(&this)?;
    attached(&shared)?;
    method(interp, &this, "flush", &[])?;
    let mut core = core(&shared)?;
    core.fast = None;
    core.raw = None;
    Ok(core.buffer.take().unwrap_or_else(Value::none))
}

/// A method forwarded to the buffer after `CHECK_ATTACHED` (`fileno`,
/// `seekable`, `readable`, `writable`, `isatty`).
pub(super) fn forward(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
) -> Result<Value> {
    let this = receiver(args, name)?;
    clinic_args(args, name, 0, 0)?;
    let shared = shared(&this)?;
    let buffer = attached(&shared)?;
    super::open::call_forwarded(interp, &buffer, name)
}

/// `tell()`.
pub(super) fn tell(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "tell")?;
    clinic_args(args, "tell", 0, 0)?;
    tell_impl(interp, &this)
}

fn tell_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let shared = shared(this)?;
    attached(&shared)?;
    check_closed(interp, this, &shared)?;
    {
        let mut core = core(&shared)?;
        if !core.seekable {
            return Err(unsupported(interp, "underlying stream is not seekable"));
        }
        if !core.telling {
            return Err(PyError::named(
                "OSError",
                "telling position disabled by next() call".to_string(),
            ));
        }
        core.writeflush(interp)?;
    }
    method(interp, this, "flush", &[])?;
    let mut core = core(&shared)?;
    let posobj = core.buffer_tell(interp)?;
    let (true, Some((dec_flags, next_input))) = (core.decoder.is_some(), core.snapshot.clone())
    else {
        return Ok(posobj);
    };
    let start = int_i64(&posobj).ok_or_else(|| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C long".to_string(),
        )
    })?;
    let mut cookie = Cookie {
        start_pos: start - next_input.len() as i64,
        dec_flags,
        ..Cookie::default()
    };
    // How many decoded characters have been used up since the snapshot?
    let used = match &core.decoded {
        Some(decoded) => char_count(&decoded.as_bytes()[..core.decoded_pos]) as i64,
        None => 0,
    };
    if used == 0 {
        // We haven't moved from the snapshot point.
        return Ok(cookie.build());
    }
    let mut chars_to_skip = used;
    let saved = core.decoder.as_ref().expect("checked").getstate(interp)?;
    let result = reconstruct(
        interp,
        &mut core,
        &mut cookie,
        &mut chars_to_skip,
        &next_input,
    );
    let restore = core
        .decoder
        .as_mut()
        .expect("checked")
        .setstate(interp, &saved.0, saved.1);
    result?;
    restore?;
    // The returned cookie corresponds to the last safe start point.
    cookie.chars_to_skip = chars_to_skip;
    Ok(cookie.build())
}

/// The decoder walk of `_io_TextIOWrapper_tell_impl`.
fn reconstruct(
    interp: &mut Interpreter,
    core: &mut TextCore,
    cookie: &mut Cookie,
    chars_to_skip: &mut i64,
    next_input: &[u8],
) -> Result<()> {
    let decode = |core: &mut TextCore, interp: &mut Interpreter, input: &[u8]| -> Result<i64> {
        let decoder = core.decoder.as_mut().expect("tell checked the decoder");
        Ok(char_count(decoder.decode(interp, input, false)?.as_bytes()) as i64)
    };
    // Fast search for an acceptable start point, close to our current pos.
    let mut skip_bytes = (core.b2cratio * *chars_to_skip as f64) as i64;
    let mut skip_back = 1i64;
    while skip_bytes > 0 {
        // Decode up to temptative start point.
        core.decoder_setstate(interp, cookie)?;
        let end = (skip_bytes as usize).min(next_input.len());
        let n = decode(core, interp, &next_input[..end])?;
        if n <= *chars_to_skip {
            let (dec_buffer, dec_flags) =
                core.decoder.as_ref().expect("checked").getstate(interp)?;
            if dec_buffer.is_empty() {
                // Before pos and no bytes buffered in decoder => OK.
                cookie.dec_flags = dec_flags;
                *chars_to_skip -= n;
                break;
            }
            // Skip back by buffered amount and reset heuristic.
            skip_bytes -= dec_buffer.len() as i64;
            skip_back = 1;
        } else {
            // We're too far ahead, skip back a bit.
            skip_bytes -= skip_back;
            skip_back *= 2;
        }
    }
    if skip_bytes <= 0 {
        skip_bytes = 0;
        core.decoder_setstate(interp, cookie)?;
    }
    // Note our initial start point.
    cookie.start_pos += skip_bytes;
    cookie.chars_to_skip = *chars_to_skip;
    if *chars_to_skip == 0 {
        return Ok(());
    }
    // Feed the decoder one byte at a time, noting the nearest safe start
    // point before the current location.
    let mut chars_decoded = 0i64;
    let mut index = skip_bytes as usize;
    while index < next_input.len() {
        chars_decoded += decode(core, interp, &next_input[index..=index])?;
        cookie.bytes_to_feed += 1;
        let (dec_buffer, dec_flags) = core.decoder.as_ref().expect("checked").getstate(interp)?;
        if dec_buffer.is_empty() && chars_decoded <= *chars_to_skip {
            // Decoder buffer is empty, so this is a safe start point.
            cookie.start_pos += cookie.bytes_to_feed;
            *chars_to_skip -= chars_decoded;
            cookie.dec_flags = dec_flags;
            cookie.bytes_to_feed = 0;
            chars_decoded = 0;
        }
        if chars_decoded >= *chars_to_skip {
            break;
        }
        index += 1;
    }
    if index >= next_input.len() {
        // We didn't get enough decoded data; signal EOF to get more.
        let decoder = core.decoder.as_mut().expect("checked");
        chars_decoded += char_count(decoder.decode(interp, b"", true)?.as_bytes()) as i64;
        cookie.need_eof = true;
        if chars_decoded < *chars_to_skip {
            return Err(PyError::named(
                "OSError",
                "can't reconstruct logical file position".to_string(),
            ));
        }
    }
    Ok(())
}

/// `cookie == 0` (`PyObject_RichCompareBool(cookie, 0, Py_EQ)`).
fn is_zero(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    match value.kind() {
        ValueKind::Int(n) => Ok(n == 0),
        ValueKind::Bool(b) => Ok(!b),
        _ => {
            let eq = interp.eval_binary(value.clone(), crate::ast::BinaryOp::Eq, Value::int(0))?;
            interp.truthy_value(&eq)
        }
    }
}

/// `seek(cookie, whence=0, /)`.
pub(super) fn seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "seek")?;
    let values = clinic_args(args, "seek", 1, 2)?;
    let whence = match values.get(1) {
        Some(value) => super::iobase::c_int(interp, value)?,
        None => 0,
    };
    let shared = shared(&this)?;
    attached(&shared)?;
    check_closed(interp, &this, &shared)?;
    let mut cookie_obj = values[0].clone();
    if !core(&shared)?.seekable {
        return Err(unsupported(interp, "underlying stream is not seekable"));
    }
    match whence {
        1 => {
            if !is_zero(interp, &cookie_obj)? {
                return Err(unsupported(interp, "can't do nonzero cur-relative seeks"));
            }
            // Seeking to the current position should attempt to sync the
            // underlying buffer with the current position.
            cookie_obj = method(interp, &this, "tell", &[])?;
        }
        2 => {
            if !is_zero(interp, &cookie_obj)? {
                return Err(unsupported(interp, "can't do nonzero end-relative seeks"));
            }
            method(interp, &this, "flush", &[])?;
            let mut core = core(&shared)?;
            core.set_decoded(None);
            core.snapshot = None;
            if let Some(decoder) = &mut core.decoder {
                decoder.reset(interp)?;
            }
            let res = core.buffer_seek(interp, 0, Some(2))?;
            if core.encoder.is_some() {
                // If seek() == 0, we are at the start of stream.
                let start = is_zero(interp, &res)?;
                core.encoder_reset(interp, start)?;
            }
            return Ok(res);
        }
        0 => {}
        _ => {
            return Err(PyError::named(
                "ValueError",
                format!("invalid whence ({whence}, should be 0, 1 or 2)"),
            ));
        }
    }
    let negative = match cookie_obj.kind() {
        ValueKind::Int(n) => n < 0,
        ValueKind::Bool(_) => false,
        _ => {
            let lt =
                interp.eval_binary(cookie_obj.clone(), crate::ast::BinaryOp::Lt, Value::int(0))?;
            interp.truthy_value(&lt)?
        }
    };
    if negative {
        let shown = crate::builtin_modules::bz2::support::repr_of(interp, &cookie_obj)?;
        return Err(PyError::named(
            "ValueError",
            format!("negative seek position {shown}"),
        ));
    }
    method(interp, &this, "flush", &[])?;
    // The strategy of seek() is to go back to the safe start point and
    // replay the effect of read(chars_to_skip) from there.
    let cookie_int = match cookie_obj.kind() {
        ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Bool(_) => cookie_obj.clone(),
        _ => call(
            interp,
            Value::builtin_function("int"),
            std::slice::from_ref(&cookie_obj),
        )?,
    };
    let cookie = Cookie::parse(&cookie_int)?;
    let mut core = core(&shared)?;
    // Seek back to the safe start point.
    core.buffer_seek(interp, cookie.start_pos, None)?;
    core.set_decoded(None);
    core.snapshot = None;
    // Restore the decoder to its state from the safe start point.
    core.decoder_setstate(interp, &cookie)?;
    if cookie.chars_to_skip != 0 {
        // Just like _read_chunk, feed the decoder and save a snapshot.
        let input = if core.fast.is_some() {
            core.buffer_read(interp, cookie.bytes_to_feed, false)?
        } else {
            let buffer = core.buffer()?;
            let input = method(interp, &buffer, "read", &[Value::int(cookie.bytes_to_feed)])?;
            let ValueKind::Bytes(input) = input.kind() else {
                return Err(type_error(format!(
                    "underlying read() should have returned a bytes object, not '{}'",
                    error_type_name_str(&input)
                )));
            };
            input.as_slice().to_vec()
        };
        core.snapshot = Some((cookie.dec_flags, input.clone()));
        let Some(decoder) = core.decoder.as_mut() else {
            return Err(unsupported(interp, "not readable"));
        };
        let decoded = decoder.decode(interp, &input, cookie.need_eof)?;
        // Skip chars_to_skip of the decoded characters.
        if (char_count(decoded.as_bytes()) as i64) < cookie.chars_to_skip {
            return Err(PyError::named(
                "OSError",
                "can't restore logical file position".to_string(),
            ));
        }
        let pos = advance_chars(decoded.as_bytes(), 0, cookie.chars_to_skip as usize);
        core.set_decoded(Some(decoded));
        core.decoded_pos = pos;
    } else {
        core.snapshot = Some((cookie.dec_flags, Vec::new()));
    }
    // Finally, reset the encoder (merely useful for proper BOM handling).
    if core.encoder.is_some() {
        core.encoder_reset(interp, cookie.start_pos == 0 && cookie.dec_flags == 0)?;
    }
    Ok(cookie_obj)
}

/// `truncate(pos=None, /)`.
pub(super) fn truncate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "truncate")?;
    let values = clinic_args(args, "truncate", 0, 1)?;
    let pos = values.into_iter().next().unwrap_or_else(Value::none);
    let shared = shared(&this)?;
    let buffer = attached(&shared)?;
    method(interp, &this, "flush", &[])?;
    method(interp, &buffer, "truncate", &[pos])
}

/// `reconfigure(*, encoding=None, errors=None, newline=<unset>,
/// line_buffering=None, write_through=None)`.
pub(super) fn reconfigure(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "reconfigure")?;
    let names = [
        "encoding",
        "errors",
        "newline",
        "line_buffering",
        "write_through",
    ];
    if args[1..].iter().any(|arg| arg.name.is_none()) {
        return Err(type_error("reconfigure() takes no positional arguments"));
    }
    let mut slots: [Option<Value>; 5] = Default::default();
    for arg in &args[1..] {
        let name = arg.name.as_deref().unwrap_or_default();
        let Some(at) = names.iter().position(|n| *n == name) else {
            return Err(type_error(format!(
                "'{name}' is an invalid keyword argument for reconfigure()"
            )));
        };
        slots[at] = Some(arg.value.clone());
    }
    let [
        encoding,
        errors,
        newline_obj,
        line_buffering_obj,
        write_through_obj,
    ] = slots;
    let encoding = encoding.unwrap_or_else(Value::none);
    let errors = errors.unwrap_or_else(Value::none);
    for (value, arg) in [(&encoding, "encoding"), (&errors, "errors")] {
        if !value.is_none() && str_text(value).is_none() {
            return Err(type_error(format!(
                "reconfigure() argument '{arg}' must be str or None, not {}",
                error_type_name_str(value)
            )));
        }
    }
    if let Some(newline) = &newline_obj
        && !newline.is_none()
        && str_text(newline).is_none()
    {
        return Err(type_error(format!(
            "reconfigure() argument 'newline' must be str or None, not {}",
            error_type_name_str(newline)
        )));
    }
    let shared = shared(&this)?;
    // Check if something is in the read buffer.
    if core(&shared)?.decoded.is_some()
        && (!encoding.is_none() || !errors.is_none() || newline_obj.is_some())
    {
        return Err(unsupported(
            interp,
            "It is not possible to set the encoding or newline of stream after the first read",
        ));
    }
    let newline = match &newline_obj {
        Some(value) if !value.is_none() => {
            let text = str_text(value).unwrap_or_default();
            validate_newline(Some(&text))?;
            Some(text)
        }
        _ => None,
    };
    let (current_lb, current_wt) = {
        let core = core(&shared)?;
        (core.line_buffering, core.write_through)
    };
    // `convert_optional_bool`: `None` keeps the setting, else `PyLong_AsLong`.
    let line_buffering = match line_buffering_obj {
        Some(value) if !value.is_none() => buffered::ssize_arg(interp, &value)? != 0,
        _ => current_lb,
    };
    let write_through = match write_through_obj {
        Some(value) if !value.is_none() => buffered::ssize_arg(interp, &value)? != 0,
        _ => current_wt,
    };
    method(interp, &this, "flush", &[])?;
    let mut core = core(&shared)?;
    core.b2cratio = 0.0;
    if newline_obj.is_some() {
        core.set_newline(newline.as_deref());
    }
    // `textiowrapper_change_encoding`.
    if !encoding.is_none() || !errors.is_none() || newline_obj.is_some() {
        let (encoding, errors) = if encoding.is_none() {
            let errors = if errors.is_none() {
                core.errors.clone()
            } else {
                errors
            };
            (str_text(&core.encoding).unwrap_or_default(), errors)
        } else {
            let name = str_text(&encoding).unwrap_or_default();
            let name = if name == "locale" {
                locale_encoding(interp)?
            } else {
                name
            };
            let errors = if errors.is_none() {
                Value::string("strict")
            } else {
                errors
            };
            (name, errors)
        };
        let errors_text = str_text(&errors).unwrap_or_default();
        let (native, info) = lookup_text_encoding(interp, &encoding)?;
        core.set_codecs(interp, native, info.as_ref(), &errors_text)?;
        core.encoding = Value::string(&encoding);
        core.errors = errors;
        core.fix_encoder_state(interp)?;
    }
    core.line_buffering = line_buffering;
    core.write_through = write_through;
    Ok(Value::none())
}

/// `textiowrapper_repr`.
pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__repr__")?;
    let shared = shared(&this)?;
    let encoding = core(&shared)?.encoding.clone();
    // The prefix is literal in 3.12.3; only the reentrancy error names the
    // actual type.
    let tp_name = classes::tp_name_of(&this);
    super::open::with_repr_guard(interp, &this, &tp_name, |interp| {
        let mut out = String::from("<_io.TextIOWrapper");
        let name = try_except(interp, "ValueError", |interp| {
            lookup_attr(interp, &this, "name")
        })?
        .unwrap_or_default();
        if let Some(name) = name {
            let shown = crate::builtin_modules::bz2::support::repr_of(interp, &name)?;
            out.push_str(&format!(" name={shown}"));
        }
        if let Some(mode) = lookup_attr(interp, &this, "mode")? {
            let shown = crate::builtin_modules::bz2::support::repr_of(interp, &mode)?;
            out.push_str(&format!(" mode={shown}"));
        }
        let shown = crate::builtin_modules::bz2::support::repr_of(interp, &encoding)?;
        out.push_str(&format!(" encoding={shown}>"));
        Ok(Value::string(&out))
    })
}

// ── Getters ──────────────────────────────────────────────────────────────────

/// The `name` getset: `buffer.name`.
pub(super) fn name_get(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let shared = shared(this)?;
    let buffer = attached(&shared)?;
    interp.get_attr(&buffer, "name")
}

/// The `closed` getset: `buffer.closed`.
pub(super) fn closed_get(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let shared = shared(this)?;
    let buffer = attached(&shared)?;
    closed_value(interp, &shared, &buffer)
}

/// The `newlines` getset.
pub(super) fn newlines_get(this: &Value) -> Result<Value> {
    let shared = shared(this)?;
    attached(&shared)?;
    let core = core(&shared)?;
    Ok(core
        .decoder
        .as_ref()
        .map_or_else(Value::none, TextDecoder::newlines))
}

/// The `errors` getset.
pub(super) fn errors_get(this: &Value) -> Result<Value> {
    let shared = shared(this)?;
    Ok(core(&shared)?.errors.clone())
}

/// The `_CHUNK_SIZE` getset.
pub(super) fn chunk_size_get(this: &Value) -> Result<Value> {
    let shared = shared(this)?;
    attached(&shared)?;
    Ok(Value::int(core(&shared)?.chunk_size))
}

pub(super) fn chunk_size_set(
    interp: &mut Interpreter,
    this: &Value,
    value: Option<&Value>,
) -> Result<Value> {
    let shared = shared(this)?;
    attached(&shared)?;
    let Some(value) = value else {
        return Err(PyError::named(
            "AttributeError",
            "cannot delete attribute".to_string(),
        ));
    };
    let n = super::iobase::as_ssize(interp, value, "ValueError")?;
    if n <= 0 {
        return Err(PyError::named(
            "ValueError",
            "a strictly positive integer is required".to_string(),
        ));
    }
    core(&shared)?.chunk_size = n;
    Ok(Value::none())
}

/// A read-only member (`encoding`, `buffer`, `line_buffering`,
/// `write_through`); `None` / `False` before `__init__`.
pub(super) fn member_get(this: &Value, name: &str) -> Result<Value> {
    let Some(shared) = try_with_native_state(this, |shared: &Rc<TextShared>| Rc::clone(shared))
    else {
        return Ok(match name {
            "line_buffering" | "write_through" => Value::bool_(false),
            _ => Value::none(),
        });
    };
    let Ok(core) = shared.core.try_borrow() else {
        return Ok(Value::none());
    };
    let Some(core) = core.as_ref() else {
        return Ok(Value::none());
    };
    Ok(match name {
        "encoding" => core.encoding.clone(),
        "buffer" => core.buffer.clone().unwrap_or_else(Value::none),
        "line_buffering" => Value::bool_(core.line_buffering),
        _ => Value::bool_(core.write_through),
    })
}
