//! The pipe file objects of `Popen.stdin` / `Popen.stdout` / `Popen.stderr`
//! (`_io.BufferedWriter` / `_io.BufferedReader` and their text-mode
//! `_io.TextIOWrapper` view) and the background threads `communicate()`
//! drains and feeds them with.
//!
//! The drain and feed threads own their OS pipe ends and share only `Arc`ed
//! buffers, so `communicate()` waits on them with the GIL released.

use std::any::Any;
use std::cell::RefCell;
use std::io::{Read, Write};
use std::process::{ChildStderr, ChildStdin, ChildStdout};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Instant;

use indexmap::IndexMap;
use pyrust_core::{BuiltinState, BuiltinTypeOps, builtin_ops_is};

use crate::error::{PyError, Result};
use crate::interpreter::value_type_name_str;
use crate::value::{Value, ValueKind};

// ── Text / codec helpers ─────────────────────────────────────────────────────

/// `IOBase._checkClosed()` / `TextIOWrapper`'s closed-stream message.
const CLOSED: &str = "I/O operation on closed file.";
/// The raw `FileIO` check behind `readable()` / `writable()` / `seekable()`
/// / `isatty()` (no period).
const CLOSED_RAW: &str = "I/O operation on closed file";

/// The `ValueError` of an operation on a closed stream.
pub(super) fn closed_error(msg: &str) -> PyError {
    PyError::named("ValueError", msg.to_string())
}

/// The closed-stream message of a buffered operation (`read of closed
/// file`), or `TextIOWrapper`'s in text mode.
pub(super) fn closed_op_message(is_binary: bool, buffered: &'static str) -> &'static str {
    if is_binary { buffered } else { CLOSED }
}

fn normalise_encoding(enc: &str) -> String {
    enc.to_ascii_lowercase().replace('_', "-")
}

/// Validate `encoding` / `errors` the way `TextIOWrapper()` does (an unknown
/// encoding raises `LookupError`), returning the codec name to use and the
/// name `.encoding` reports.
pub(super) fn validate_encoding(enc: &str, errors: &str) -> Result<(String, String)> {
    let norm = normalise_encoding(enc);
    let (effective, shown) = if norm == "locale" {
        ("utf-8".to_string(), "utf-8".to_string())
    } else {
        (norm, enc.to_string())
    };
    // Probe with empty bytes so unknown encodings raise LookupError up front.
    let _ = pyrust_builtins::bytes::decode_bytes(b"", &effective, errors)?;
    Ok((effective, shown))
}

pub(super) fn decode_bytes_to_string(raw: &[u8], enc: &str, errors: &str) -> Result<String> {
    let val = pyrust_builtins::bytes::decode_bytes(raw, enc, errors)?;
    match val.kind() {
        ValueKind::Str(s) => Ok(s.to_string()),
        _ => Ok(String::new()),
    }
}

pub(super) fn encode_string_to_bytes(text: &str, enc: &str, errors: &str) -> Result<Vec<u8>> {
    let val = pyrust_builtins::string::encode_str_to_bytes(text, enc, errors)?;
    match val.kind() {
        ValueKind::Bytes(b) => Ok(b.as_slice().to_vec()),
        _ => Ok(Vec::new()),
    }
}

/// Translate universal newlines (`\r\n` and lone `\r`) into `\n`, tracking a
/// trailing `\r` across chunk boundaries via `pending_cr`.  The scan is
/// byte-wise (both characters are ASCII), so text holding lone surrogates is
/// copied through unchanged.
pub(super) fn normalize_universal_newlines(chunk: &str, pending_cr: &mut bool) -> String {
    let bytes = chunk.as_bytes();
    let mut out = String::with_capacity(chunk.len());
    let mut start = 0usize;
    let mut i = 0usize;
    if *pending_cr {
        *pending_cr = false;
        if bytes.first() == Some(&b'\n') {
            i = 1;
            start = 1;
        }
    }
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            out.push_str(&chunk[start..i]);
            out.push('\n');
            match bytes.get(i + 1) {
                Some(b'\n') => i += 1,
                Some(_) => {}
                None => *pending_cr = true,
            }
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&chunk[start..]);
    out
}

/// `data.replace("\r\n", "\n").replace("\r", "\n")`.
pub(super) fn translate_newlines(text: &str) -> String {
    let mut pending = false;
    normalize_universal_newlines(text, &mut pending)
}

pub(super) fn io_error_to_py(err: &std::io::Error) -> PyError {
    if err.kind() == std::io::ErrorKind::BrokenPipe {
        return super::support::os_error("BrokenPipeError", 32, "Broken pipe", None);
    }
    PyError::from_io_error(err, None)
}

// ── Pipe read stream (`Popen.stdout` / `Popen.stderr`) ───────────────────────

pub(super) enum ReadPipeHandle {
    Stdout(ChildStdout),
    Stderr(ChildStderr),
    Pipe(std::io::PipeReader),
}

impl Read for ReadPipeHandle {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Stdout(s) => s.read(buf),
            Self::Stderr(s) => s.read(buf),
            Self::Pipe(p) => p.read(buf),
        }
    }
}

pub(super) struct PipeReaderState {
    handle: Option<ReadPipeHandle>,
    raw_buf: Vec<u8>,
    raw_pos: usize,
    text_buf: String,
    text_pos: usize,
    pending_cr: bool,
    eof: bool,
    is_binary: bool,
    encoding: String,
    encoding_display: String,
    errors: String,
    closed: bool,
    /// The `communicate()` drain thread reading this pipe, once started.
    pub(super) drain: Option<Arc<Drain>>,
}

impl PipeReaderState {
    fn new(
        handle: ReadPipeHandle,
        is_binary: bool,
        encoding: String,
        encoding_display: String,
        errors: String,
    ) -> Self {
        Self {
            handle: Some(handle),
            raw_buf: Vec::new(),
            raw_pos: 0,
            text_buf: String::new(),
            text_pos: 0,
            pending_cr: false,
            eof: false,
            is_binary,
            encoding,
            encoding_display,
            errors,
            closed: false,
            drain: None,
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(super) fn is_binary(&self) -> bool {
        self.is_binary
    }

    /// The codec name and error handler of a text-mode pipe.
    pub(super) fn codec(&self) -> (String, String) {
        (self.encoding.clone(), self.errors.clone())
    }

    /// Mark the stream closed and drop its OS pipe end (`close()`).
    pub(super) fn close(&mut self) {
        self.handle = None;
        self.closed = true;
    }

    /// The OS pipe end for a drain thread, with the raw bytes read ahead but
    /// not consumed yet (decoded-ahead text stays in `text_buf`, see
    /// [`Self::take_pending_text`]).
    pub(super) fn take_for_drain(&mut self) -> (Vec<u8>, Option<ReadPipeHandle>) {
        let remaining = if self.raw_pos < self.raw_buf.len() {
            self.raw_buf[self.raw_pos..].to_vec()
        } else {
            Vec::new()
        };
        self.raw_buf.clear();
        self.raw_pos = 0;
        (remaining, self.handle.take())
    }

    /// Text decoded ahead of a reader that `communicate()` must return first.
    pub(super) fn take_pending_text(&mut self) -> String {
        let out = self.text_buf[self.text_pos..].to_string();
        self.text_buf.clear();
        self.text_pos = 0;
        out
    }

    /// The OS pipe end for a blocking `read()` run with the GIL released.
    pub(super) fn take_handle(&mut self) -> Option<ReadPipeHandle> {
        if self.eof {
            return None;
        }
        self.handle.take()
    }

    /// Install the bytes a blocking `read()` collected with the GIL released:
    /// the stream is at EOF afterwards.
    pub(super) fn finish_read(&mut self, data: Vec<u8>) {
        if self.raw_pos >= self.raw_buf.len() {
            self.raw_buf.clear();
            self.raw_pos = 0;
        }
        self.raw_buf.extend_from_slice(&data);
        self.handle = None;
        self.eof = true;
    }

    /// `read()` of everything buffered once the stream is at EOF.
    pub(super) fn read_all_value(&mut self) -> Result<Value> {
        if self.is_binary {
            Ok(Value::bytes(self.read_bytes_all()?))
        } else {
            Ok(Value::string(self.read_text_all()?))
        }
    }

    fn fill_raw_chunk(&mut self) -> Result<usize> {
        if self.eof {
            return Ok(0);
        }
        if self.raw_pos > 0 && self.raw_pos >= self.raw_buf.len() {
            self.raw_buf.clear();
            self.raw_pos = 0;
        }
        let Some(ref mut handle) = self.handle else {
            self.eof = true;
            return Ok(0);
        };
        let mut tmp = [0u8; 8192];
        loop {
            match handle.read(&mut tmp) {
                Ok(0) => {
                    self.eof = true;
                    return Ok(0);
                }
                Ok(n) => {
                    self.raw_buf.extend_from_slice(&tmp[..n]);
                    return Ok(n);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(io_error_to_py(&e)),
            }
        }
    }

    fn read_bytes_all(&mut self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        if self.raw_pos < self.raw_buf.len() {
            out.extend_from_slice(&self.raw_buf[self.raw_pos..]);
            self.raw_buf.clear();
            self.raw_pos = 0;
        }
        if let Some(ref mut handle) = self.handle {
            handle
                .read_to_end(&mut out)
                .map_err(|e| io_error_to_py(&e))?;
        }
        self.eof = true;
        Ok(out)
    }

    fn read_bytes_limit(&mut self, limit: usize) -> Result<Vec<u8>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(limit.min(8192));
        while out.len() < limit {
            let avail = self.raw_buf.len().saturating_sub(self.raw_pos);
            if avail > 0 {
                let take = avail.min(limit - out.len());
                out.extend_from_slice(&self.raw_buf[self.raw_pos..self.raw_pos + take]);
                self.raw_pos += take;
                if self.raw_pos >= self.raw_buf.len() {
                    self.raw_buf.clear();
                    self.raw_pos = 0;
                }
                continue;
            }
            if self.fill_raw_chunk()? == 0 {
                break;
            }
        }
        Ok(out)
    }

    fn readline_bytes(&mut self, limit: Option<usize>) -> Result<Vec<u8>> {
        if limit == Some(0) {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        loop {
            let slice = &self.raw_buf[self.raw_pos..];
            if !slice.is_empty() {
                let remaining_limit = limit.map(|l| l.saturating_sub(out.len()));
                let search_len = match remaining_limit {
                    Some(rem) => slice.len().min(rem),
                    None => slice.len(),
                };
                if let Some(nl_idx) = slice[..search_len].iter().position(|&b| b == b'\n') {
                    let take = nl_idx + 1;
                    out.extend_from_slice(&slice[..take]);
                    self.raw_pos += take;
                    if self.raw_pos >= self.raw_buf.len() {
                        self.raw_buf.clear();
                        self.raw_pos = 0;
                    }
                    return Ok(out);
                }
                out.extend_from_slice(&slice[..search_len]);
                self.raw_pos += search_len;
                if self.raw_pos >= self.raw_buf.len() {
                    self.raw_buf.clear();
                    self.raw_pos = 0;
                }
                if limit.is_some_and(|l| out.len() >= l) {
                    return Ok(out);
                }
            }
            if self.fill_raw_chunk()? == 0 {
                return Ok(out);
            }
        }
    }

    /// Decode available raw bytes into `self.text_buf`, leaving any trailing
    /// incomplete UTF-8 sequence in `self.raw_buf` until more bytes or EOF
    /// arrive.
    fn decode_raw_into_text(&mut self) -> Result<()> {
        if self.raw_pos >= self.raw_buf.len() {
            return Ok(());
        }
        let is_utf8 = matches!(self.encoding.as_str(), "utf-8" | "utf8" | "u8" | "utf");
        let slice = &self.raw_buf[self.raw_pos..];
        let decode_len = if is_utf8 && !self.eof {
            match std::str::from_utf8(slice) {
                Ok(_) => slice.len(),
                Err(err) => {
                    if err.error_len().is_none() {
                        // Incomplete multi-byte sequence at end of buffer; wait for more bytes.
                        err.valid_up_to()
                    } else {
                        // Genuine invalid byte sequence — let codec error handler process it.
                        slice.len()
                    }
                }
            }
        } else {
            slice.len()
        };
        if decode_len == 0 {
            return Ok(());
        }
        let decoded = decode_bytes_to_string(&slice[..decode_len], &self.encoding, &self.errors)?;
        self.raw_pos += decode_len;
        if self.raw_pos >= self.raw_buf.len() {
            self.raw_buf.clear();
            self.raw_pos = 0;
        }
        let normalized = normalize_universal_newlines(&decoded, &mut self.pending_cr);
        self.text_buf.push_str(&normalized);
        Ok(())
    }

    fn compact_text_buf(&mut self) {
        if self.text_pos >= self.text_buf.len() {
            self.text_buf.clear();
            self.text_pos = 0;
        } else if self.text_pos > 4096 {
            self.text_buf.drain(..self.text_pos);
            self.text_pos = 0;
        }
    }

    fn read_text_all(&mut self) -> Result<String> {
        let raw = self.read_bytes_all()?;
        if !raw.is_empty() {
            let decoded = decode_bytes_to_string(&raw, &self.encoding, &self.errors)?;
            let normalized = normalize_universal_newlines(&decoded, &mut self.pending_cr);
            self.text_buf.push_str(&normalized);
        }
        let out = self.text_buf[self.text_pos..].to_string();
        self.text_buf.clear();
        self.text_pos = 0;
        self.pending_cr = false;
        Ok(out)
    }

    /// Move up to `limit` characters of `text_buf` into `out`.
    fn take_text_chars(&mut self, out: &mut String, count: &mut usize, limit: usize) {
        if self.text_pos >= self.text_buf.len() {
            return;
        }
        let tail = &self.text_buf[self.text_pos..];
        let mut byte_adv = 0usize;
        for ch in tail.chars() {
            if *count >= limit {
                break;
            }
            out.push(ch);
            byte_adv += ch.len_utf8();
            *count += 1;
        }
        self.text_pos += byte_adv;
        self.compact_text_buf();
    }

    fn read_text_limit(&mut self, limit: usize) -> Result<String> {
        if limit == 0 {
            return Ok(String::new());
        }
        let mut out = String::new();
        let mut count = 0usize;
        while count < limit {
            self.decode_raw_into_text()?;
            self.take_text_chars(&mut out, &mut count, limit);
            if count >= limit {
                break;
            }
            if self.fill_raw_chunk()? == 0 {
                self.decode_raw_into_text()?;
                self.take_text_chars(&mut out, &mut count, limit);
                break;
            }
        }
        Ok(out)
    }

    /// Move characters of `text_buf` up to and including a newline (or
    /// `limit` characters) into `out`; `true` when the line is complete.
    fn take_text_line(
        &mut self,
        out: &mut String,
        count: &mut usize,
        limit: Option<usize>,
    ) -> bool {
        if self.text_pos >= self.text_buf.len() {
            return false;
        }
        let tail = &self.text_buf[self.text_pos..];
        let mut byte_adv = 0usize;
        let mut hit_nl = false;
        for ch in tail.chars() {
            if limit.is_some_and(|l| *count >= l) {
                break;
            }
            out.push(ch);
            byte_adv += ch.len_utf8();
            *count += 1;
            if ch == '\n' {
                hit_nl = true;
                break;
            }
        }
        self.text_pos += byte_adv;
        self.compact_text_buf();
        hit_nl || limit.is_some_and(|l| *count >= l)
    }

    fn readline_text(&mut self, limit: Option<usize>) -> Result<String> {
        if limit == Some(0) {
            return Ok(String::new());
        }
        let mut out = String::new();
        let mut count = 0usize;
        loop {
            self.decode_raw_into_text()?;
            if self.take_text_line(&mut out, &mut count, limit) {
                return Ok(out);
            }
            if self.fill_raw_chunk()? == 0 {
                self.decode_raw_into_text()?;
                self.take_text_line(&mut out, &mut count, limit);
                return Ok(out);
            }
        }
    }
}

struct PipeReaderOps;
const PIPE_READER_OPS: &PipeReaderOps = &PipeReaderOps;
const PIPE_READER_TYPE_NAME: &str = "_io.BufferedReader";

fn pipe_reader_has_method(name: &str) -> bool {
    matches!(
        name,
        "__enter__"
            | "__exit__"
            | "__iter__"
            | "__next__"
            | "close"
            | "flush"
            | "isatty"
            | "readable"
            | "writable"
            | "seekable"
            | "read"
            | "read1"
            | "readline"
            | "readlines"
    )
}

fn parse_optional_size(fn_name: &str, args: &[Value]) -> Result<Option<usize>> {
    match args.first().map(|v| v.kind()) {
        None | Some(ValueKind::None) => Ok(None),
        Some(ValueKind::Int(n)) if n < 0 => Ok(None),
        Some(ValueKind::Int(n)) => Ok(Some(n as usize)),
        Some(ValueKind::Bool(b)) => Ok(Some(usize::from(b))),
        Some(_) => Err(PyError::named(
            "TypeError",
            format!("{fn_name}() argument must be int or None"),
        )),
    }
}

fn reader_mut<'a>(
    borrow: &'a mut std::cell::RefMut<'_, Box<dyn Any>>,
) -> Result<&'a mut PipeReaderState> {
    borrow
        .downcast_mut::<PipeReaderState>()
        .ok_or_else(|| PyError::runtime("internal: bad pipe reader state".into()))
}

fn pipe_reader_readline_opt(state: &BuiltinState, limit: Option<usize>) -> Result<Option<Value>> {
    let mut borrow = state.borrow_mut();
    let s = reader_mut(&mut borrow)?;
    if s.closed {
        return Err(closed_error(closed_op_message(
            s.is_binary,
            "readline of closed file",
        )));
    }
    if s.is_binary {
        let line = s.readline_bytes(limit)?;
        if line.is_empty() {
            Ok(None)
        } else {
            Ok(Some(Value::bytes(line)))
        }
    } else {
        let line = s.readline_text(limit)?;
        if line.is_empty() {
            Ok(None)
        } else {
            Ok(Some(Value::string(line)))
        }
    }
}

/// Raise `ValueError(msg)` when the reader is closed.
fn reader_check_open(state: &BuiltinState, msg: &str) -> Result<()> {
    let mut borrow = state.borrow_mut();
    if reader_mut(&mut borrow)?.closed {
        return Err(closed_error(msg));
    }
    Ok(())
}

impl BuiltinTypeOps for PipeReaderOps {
    fn type_name(&self) -> &'static str {
        PIPE_READER_TYPE_NAME
    }

    fn repr(&self, state: &BuiltinState) -> String {
        let borrow = state.borrow();
        if let Some(s) = borrow.downcast_ref::<PipeReaderState>() {
            if s.is_binary {
                "<_io.BufferedReader name='<pipe>'>".to_string()
            } else {
                format!(
                    "<_io.TextIOWrapper name='<pipe>' mode='r' encoding='{}'>",
                    s.encoding_display
                )
            }
        } else {
            "<pipe reader>".to_string()
        }
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn is_iterable(&self) -> bool {
        true
    }

    fn is_iterator(&self) -> bool {
        true
    }

    fn iter_next(&self, state: &BuiltinState) -> Result<Option<Value>> {
        pipe_reader_readline_opt(state, None)
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<PipeReaderState>()?;
        match name {
            "closed" => Some(Value::bool_(s.closed)),
            "mode" => Some(Value::string(if s.is_binary { "rb" } else { "r" })),
            "encoding" if !s.is_binary => Some(Value::string(s.encoding_display.clone())),
            "errors" if !s.is_binary => Some(Value::string(s.errors.clone())),
            _ => None,
        }
    }

    fn has_method(&self, name: &str) -> bool {
        pipe_reader_has_method(name)
    }

    fn call_method(
        &self,
        state: &BuiltinState,
        name: &str,
        args: Vec<Value>,
        _kwargs: &IndexMap<String, Value>,
    ) -> Result<Value> {
        match name {
            "__enter__" | "__iter__" => {
                reader_check_open(state, CLOSED)?;
                Ok(Value::builtin_object_shared(
                    PIPE_READER_OPS,
                    Rc::clone(state),
                ))
            }
            "__exit__" | "close" => {
                let mut borrow = state.borrow_mut();
                reader_mut(&mut borrow)?.close();
                Ok(Value::none())
            }
            "__next__" => match pipe_reader_readline_opt(state, None)? {
                Some(line) => Ok(line),
                None => Err(PyError::named("StopIteration", String::new())),
            },
            "flush" => {
                reader_check_open(state, CLOSED)?;
                Ok(Value::none())
            }
            "readable" => {
                reader_check_open(state, CLOSED_RAW)?;
                Ok(Value::bool_(true))
            }
            "writable" | "seekable" | "isatty" => {
                reader_check_open(state, CLOSED_RAW)?;
                Ok(Value::bool_(false))
            }
            "read" | "read1" => {
                let limit = parse_optional_size(name, &args)?;
                let mut borrow = state.borrow_mut();
                let s = reader_mut(&mut borrow)?;
                if s.closed {
                    return Err(closed_error(closed_op_message(
                        s.is_binary,
                        "read of closed file",
                    )));
                }
                if s.is_binary {
                    let bytes = match limit {
                        None => s.read_bytes_all()?,
                        Some(n) => s.read_bytes_limit(n)?,
                    };
                    Ok(Value::bytes(bytes))
                } else {
                    let text = match limit {
                        None => s.read_text_all()?,
                        Some(n) => s.read_text_limit(n)?,
                    };
                    Ok(Value::string(text))
                }
            }
            "readline" => {
                let limit = parse_optional_size("readline", &args)?;
                let is_binary = {
                    let mut borrow = state.borrow_mut();
                    reader_mut(&mut borrow)?.is_binary
                };
                match pipe_reader_readline_opt(state, limit)? {
                    Some(v) => Ok(v),
                    None if is_binary => Ok(Value::bytes(Vec::new())),
                    None => Ok(Value::string(String::new())),
                }
            }
            "readlines" => {
                let hint = parse_optional_size("readlines", &args)?;
                reader_check_open(state, CLOSED)?;
                let mut lines = Vec::new();
                let mut total = 0usize;
                while let Some(line) = pipe_reader_readline_opt(state, None)? {
                    let len = match line.kind() {
                        ValueKind::Bytes(b) => b.len(),
                        ValueKind::Str(s) => s.chars().count(),
                        _ => 0,
                    };
                    lines.push(line);
                    total += len;
                    if let Some(h) = hint
                        && h > 0
                        && total >= h
                    {
                        break;
                    }
                }
                Ok(Value::list(lines))
            }
            _ => Err(PyError::named(
                "AttributeError",
                format!("'{PIPE_READER_TYPE_NAME}' object has no attribute '{name}'"),
            )),
        }
    }
}

// ── Pipe write stream (`Popen.stdin`) ────────────────────────────────────────

pub(super) struct PipeWriterState {
    handle: Option<ChildStdin>,
    is_binary: bool,
    encoding: String,
    encoding_display: String,
    errors: String,
    closed: bool,
}

impl PipeWriterState {
    pub(super) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(super) fn is_binary(&self) -> bool {
        self.is_binary
    }

    /// The codec name and error handler of a text-mode pipe.
    pub(super) fn codec(&self) -> (String, String) {
        (self.encoding.clone(), self.errors.clone())
    }

    /// Take the OS pipe end for a writer thread; the stream reads as closed.
    pub(super) fn take_handle(&mut self) -> Option<ChildStdin> {
        self.closed = true;
        self.handle.take()
    }
}

struct PipeWriterOps;
const PIPE_WRITER_OPS: &PipeWriterOps = &PipeWriterOps;
const PIPE_WRITER_TYPE_NAME: &str = "_io.BufferedWriter";

fn pipe_writer_has_method(name: &str) -> bool {
    matches!(
        name,
        "__enter__"
            | "__exit__"
            | "close"
            | "flush"
            | "isatty"
            | "readable"
            | "writable"
            | "seekable"
            | "write"
            | "writelines"
    )
}

/// The bytes of a bytes-like object (`bytes`, `bytearray`, `memoryview` and
/// their subclasses), `None` for anything else.
pub(super) fn bytes_like(val: &Value) -> Result<Option<Vec<u8>>> {
    let backing;
    let val = match val.kind() {
        ValueKind::PyInstance(_) => match crate::interpreter::builtin_data_backing(val) {
            Some(data) => {
                backing = data;
                &backing
            }
            None => val,
        },
        _ => val,
    };
    if let ValueKind::Bytes(b) = val.kind() {
        return Ok(Some(b.as_slice().to_vec()));
    }
    if let Some(data) = pyrust_builtins::bytearray::as_bytearray_snapshot(val) {
        return Ok(Some(data));
    }
    if pyrust_builtins::memoryview::is_memoryview(val) {
        return pyrust_builtins::memoryview::to_simple_buffer_bytes(val).map(Some);
    }
    Ok(None)
}

/// The bytes `write(val)` sends: `val` itself in binary mode, `val` encoded
/// (with `\n` written as `os.linesep`) in text mode, plus the count
/// `write()` returns.
pub(super) fn writer_payload(
    is_binary: bool,
    enc: &str,
    errors: &str,
    val: &Value,
) -> Result<(Vec<u8>, i64)> {
    if is_binary {
        let Some(data) = bytes_like(val)? else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "a bytes-like object is required, not '{}'",
                    value_type_name_str(val),
                ),
            ));
        };
        let len = data.len() as i64;
        Ok((data, len))
    } else {
        let text = match super::support::str_text(val) {
            Some(text) => text,
            None => {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "write() argument must be str, not {}",
                        value_type_name_str(val),
                    ),
                ));
            }
        };
        let char_len = if text.is_ascii() {
            text.len() as i64
        } else {
            text.chars().count() as i64
        };
        #[cfg(windows)]
        let wire_text = text.replace('\n', "\r\n");
        #[cfg(not(windows))]
        let wire_text = text;
        let encoded = encode_string_to_bytes(&wire_text, enc, errors)?;
        Ok((encoded, char_len))
    }
}

fn pipe_writer_write_one(s: &mut PipeWriterState, val: &Value) -> Result<i64> {
    let msg = closed_op_message(s.is_binary, "write to closed file");
    if s.closed {
        return Err(closed_error(msg));
    }
    let (data, written) = writer_payload(s.is_binary, &s.encoding, &s.errors, val)?;
    let Some(handle) = s.handle.as_mut() else {
        return Err(closed_error(msg));
    };
    handle.write_all(&data).map_err(|e| io_error_to_py(&e))?;
    Ok(written)
}

fn writer_mut<'a>(
    borrow: &'a mut std::cell::RefMut<'_, Box<dyn Any>>,
) -> Result<&'a mut PipeWriterState> {
    borrow
        .downcast_mut::<PipeWriterState>()
        .ok_or_else(|| PyError::runtime("internal: bad pipe writer state".into()))
}

/// Raise `ValueError(msg)` when the writer is closed.
fn writer_check_open(state: &BuiltinState, msg: &str) -> Result<()> {
    let mut borrow = state.borrow_mut();
    if writer_mut(&mut borrow)?.closed {
        return Err(closed_error(msg));
    }
    Ok(())
}

impl BuiltinTypeOps for PipeWriterOps {
    fn type_name(&self) -> &'static str {
        PIPE_WRITER_TYPE_NAME
    }

    fn repr(&self, state: &BuiltinState) -> String {
        let borrow = state.borrow();
        if let Some(s) = borrow.downcast_ref::<PipeWriterState>() {
            if s.is_binary {
                "<_io.BufferedWriter name='<pipe>'>".to_string()
            } else {
                format!(
                    "<_io.TextIOWrapper name='<pipe>' mode='w' encoding='{}'>",
                    s.encoding_display
                )
            }
        } else {
            "<pipe writer>".to_string()
        }
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        let borrow = state.borrow();
        let s = borrow.downcast_ref::<PipeWriterState>()?;
        match name {
            "closed" => Some(Value::bool_(s.closed)),
            "mode" => Some(Value::string(if s.is_binary { "wb" } else { "w" })),
            "encoding" if !s.is_binary => Some(Value::string(s.encoding_display.clone())),
            "errors" if !s.is_binary => Some(Value::string(s.errors.clone())),
            _ => None,
        }
    }

    fn has_method(&self, name: &str) -> bool {
        pipe_writer_has_method(name)
    }

    fn call_method(
        &self,
        state: &BuiltinState,
        name: &str,
        args: Vec<Value>,
        _kwargs: &IndexMap<String, Value>,
    ) -> Result<Value> {
        match name {
            "__enter__" => {
                writer_check_open(state, CLOSED)?;
                Ok(Value::builtin_object_shared(
                    PIPE_WRITER_OPS,
                    Rc::clone(state),
                ))
            }
            "__exit__" | "close" => {
                let mut borrow = state.borrow_mut();
                let s = writer_mut(&mut borrow)?;
                if !s.closed {
                    if let Some(mut handle) = s.handle.take() {
                        let _ = handle.flush();
                        drop(handle);
                    }
                    s.closed = true;
                }
                Ok(Value::none())
            }
            "flush" => {
                let mut borrow = state.borrow_mut();
                let s = writer_mut(&mut borrow)?;
                let msg = closed_op_message(s.is_binary, "flush of closed file");
                let handle = s.handle.as_mut().ok_or_else(|| closed_error(msg))?;
                handle.flush().map_err(|e| io_error_to_py(&e))?;
                Ok(Value::none())
            }
            "writable" => {
                writer_check_open(state, CLOSED_RAW)?;
                Ok(Value::bool_(true))
            }
            "readable" | "seekable" | "isatty" => {
                writer_check_open(state, CLOSED_RAW)?;
                Ok(Value::bool_(false))
            }
            "write" => {
                if args.len() != 1 {
                    return Err(PyError::named(
                        "TypeError",
                        format!("write() takes exactly one argument ({} given)", args.len()),
                    ));
                }
                let mut borrow = state.borrow_mut();
                let written = pipe_writer_write_one(writer_mut(&mut borrow)?, &args[0])?;
                Ok(Value::int(written))
            }
            "writelines" => {
                if args.len() != 1 {
                    return Err(PyError::named(
                        "TypeError",
                        format!(
                            "writelines() takes exactly one argument ({} given)",
                            args.len()
                        ),
                    ));
                }
                writer_check_open(state, CLOSED)?;
                let items: Vec<Value> = match args[0].kind() {
                    ValueKind::List(l) => l.to_vec(),
                    ValueKind::Tuple(t) => t.to_vec(),
                    _ => {
                        return Err(PyError::named(
                            "TypeError",
                            format!("'{}' object is not iterable", value_type_name_str(&args[0])),
                        ));
                    }
                };
                let mut borrow = state.borrow_mut();
                let s = writer_mut(&mut borrow)?;
                for item in &items {
                    pipe_writer_write_one(s, item)?;
                }
                Ok(Value::none())
            }
            _ => Err(PyError::named(
                "AttributeError",
                format!("'{PIPE_WRITER_TYPE_NAME}' object has no attribute '{name}'"),
            )),
        }
    }
}

// ── Construction and identification ──────────────────────────────────────────

/// The text-mode settings of a `Popen`'s pipes.
pub(super) struct PipeCodec {
    pub(super) is_binary: bool,
    pub(super) encoding: String,
    pub(super) encoding_display: String,
    pub(super) errors: String,
}

pub(super) fn new_reader(handle: ReadPipeHandle, codec: &PipeCodec) -> Value {
    let state: BuiltinState = Rc::new(RefCell::new(Box::new(PipeReaderState::new(
        handle,
        codec.is_binary,
        codec.encoding.clone(),
        codec.encoding_display.clone(),
        codec.errors.clone(),
    )) as Box<dyn Any>));
    Value::builtin_object_shared(PIPE_READER_OPS, state)
}

pub(super) fn new_writer(handle: ChildStdin, codec: &PipeCodec) -> Value {
    let state: BuiltinState = Rc::new(RefCell::new(Box::new(PipeWriterState {
        handle: Some(handle),
        is_binary: codec.is_binary,
        encoding: codec.encoding.clone(),
        encoding_display: codec.encoding_display.clone(),
        errors: codec.errors.clone(),
        closed: false,
    }) as Box<dyn Any>));
    Value::builtin_object_shared(PIPE_WRITER_OPS, state)
}

/// The state of a native pipe reader object, `None` for anything else.
pub(super) fn reader_state(value: &Value) -> Option<BuiltinState> {
    match value.kind() {
        ValueKind::BuiltinObject { ops, state } if builtin_ops_is::<PipeReaderOps>(ops) => {
            Some(Rc::clone(state))
        }
        _ => None,
    }
}

/// The state of a native pipe writer object, `None` for anything else.
pub(super) fn writer_state(value: &Value) -> Option<BuiltinState> {
    match value.kind() {
        ValueKind::BuiltinObject { ops, state } if builtin_ops_is::<PipeWriterOps>(ops) => {
            Some(Rc::clone(state))
        }
        _ => None,
    }
}

/// Run `f` on the reader state behind `state`.
pub(super) fn with_reader<R>(
    state: &BuiltinState,
    f: impl FnOnce(&mut PipeReaderState) -> Result<R>,
) -> Result<R> {
    let mut borrow = state.borrow_mut();
    f(reader_mut(&mut borrow)?)
}

/// Run `f` on the writer state behind `state`.
pub(super) fn with_writer<R>(
    state: &BuiltinState,
    f: impl FnOnce(&mut PipeWriterState) -> Result<R>,
) -> Result<R> {
    let mut borrow = state.borrow_mut();
    f(writer_mut(&mut borrow)?)
}

// ── Background threads for `communicate()` ───────────────────────────────────

/// Completion flag shared with a background thread.
struct Completion {
    done: Mutex<bool>,
    cond: Condvar,
}

impl Completion {
    fn new() -> Self {
        Self {
            done: Mutex::new(false),
            cond: Condvar::new(),
        }
    }

    fn finish(&self) {
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        self.cond.notify_all();
    }

    fn is_done(&self) -> bool {
        *self.done.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait until the thread finished or `deadline` passed; `true` when done.
    fn wait_until(&self, deadline: Option<Instant>) -> bool {
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if *done {
                return true;
            }
            match deadline {
                None => done = self.cond.wait(done).unwrap_or_else(|e| e.into_inner()),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return false;
                    }
                    done = self
                        .cond
                        .wait_timeout(done, deadline - now)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            }
        }
    }
}

/// A thread reading one pipe to EOF into a shared buffer.
pub(super) struct Drain {
    buf: Mutex<Vec<u8>>,
    completion: Completion,
}

impl Drain {
    pub(super) fn spawn(initial: Vec<u8>, mut handle: ReadPipeHandle) -> Arc<Drain> {
        let drain = Arc::new(Drain {
            buf: Mutex::new(initial),
            completion: Completion::new(),
        });
        let shared = Arc::clone(&drain);
        let spawned = thread::Builder::new()
            .name("subprocess-reader".to_string())
            .spawn(move || {
                let mut tmp = [0u8; 32768];
                loop {
                    match handle.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(n) => shared
                            .buf
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .extend_from_slice(&tmp[..n]),
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                drop(handle);
                shared.completion.finish();
            });
        if spawned.is_err() {
            drain.completion.finish();
        }
        drain
    }

    /// A drain of a pipe already read to EOF, holding `data`.
    pub(super) fn completed(data: Vec<u8>) -> Arc<Drain> {
        let drain = Arc::new(Drain {
            buf: Mutex::new(data),
            completion: Completion::new(),
        });
        drain.completion.finish();
        drain
    }

    pub(super) fn wait_until(&self, deadline: Option<Instant>) -> bool {
        self.completion.wait_until(deadline)
    }

    pub(super) fn is_done(&self) -> bool {
        self.completion.is_done()
    }

    pub(super) fn snapshot(&self) -> Vec<u8> {
        self.buf.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// A thread writing `communicate()`'s input to the child's stdin and then
/// closing it.
pub(super) struct Feed {
    completion: Completion,
}

impl Feed {
    pub(super) fn spawn(data: Vec<u8>, mut handle: ChildStdin) -> Arc<Feed> {
        let feed = Arc::new(Feed {
            completion: Completion::new(),
        });
        let shared = Arc::clone(&feed);
        let spawned = thread::Builder::new()
            .name("subprocess-writer".to_string())
            .spawn(move || {
                // communicate() ignores a broken pipe (and Windows' EINVAL)
                // when the child exits or closes its stdin early.
                let _ = handle.write_all(&data);
                let _ = handle.flush();
                drop(handle);
                shared.completion.finish();
            });
        if spawned.is_err() {
            feed.completion.finish();
        }
        feed
    }

    pub(super) fn wait_until(&self, deadline: Option<Instant>) -> bool {
        self.completion.wait_until(deadline)
    }
}
