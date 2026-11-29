//! The read side of `BZ2File`: CPython wraps the compressed file in
//! `io.BufferedReader(_compression.DecompressReader(fp, BZ2Decompressor,
//! trailing_error=OSError))`.  [`Reader`] is both layers in one: the raw
//! `read` / `seek` of `Lib/_compression.py` (multi-stream decompression,
//! trailing-garbage tolerance, emulated seeking) under the buffering of
//! `Modules/_io/bufferedio.c` (8 KiB buffer, the same raw read sizes), so
//! `read`, `read1`, `peek`, `readline` and `seek` return what CPython does
//! and pull the compressed file in the same `fp.read(8192)` steps.
//!
//! The reader is generic over the decompressor ([`StreamDecompressor`]):
//! the native `lzma` port reads its files through it too.

use crate::builtin_modules::_bz2::{DecompressError, DecompressorState};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{method, read_result, value_error};

/// `io.DEFAULT_BUFFER_SIZE`, also `_compression.BUFFER_SIZE` and the
/// `BufferedReader` buffer size.
pub(crate) const BUFFER_SIZE: usize = 8192;

/// The decompressor API `_compression.DecompressReader` drives.
pub(crate) trait StreamDecompressor: Sized {
    type Error: Into<PyError>;

    /// `decomp_factory(**decomp_args)`: a fresh decompressor for the next
    /// stream or a rewind.
    fn restart(&self) -> Result<Self>;
    fn at_eof(&self) -> bool;
    fn wants_input(&self) -> bool;
    fn unused(&self) -> &[u8];
    fn decompress_chunk(
        &mut self,
        data: &[u8],
        max_length: i64,
    ) -> std::result::Result<Vec<u8>, Self::Error>;
    /// Whether `error` is the reader's `trailing_error`: invalid data after
    /// a complete stream, which ends the file instead of failing the read.
    fn is_trailing_error(error: &Self::Error) -> bool;
}

impl StreamDecompressor for DecompressorState {
    type Error = DecompressError;

    fn restart(&self) -> Result<Self> {
        Ok(Self::new())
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
        self.try_decompress(data, max_length)
    }

    fn is_trailing_error(error: &DecompressError) -> bool {
        matches!(error, DecompressError::Invalid)
    }
}

pub(crate) struct Reader<D> {
    // `DecompressReader`
    decomp: D,
    eof: bool,
    pos: i64,
    size: i64,
    // `BufferedReader`: `buf[buf_pos..]` is the read-ahead.
    buf: Vec<u8>,
    buf_pos: usize,
}

impl<D: StreamDecompressor> Reader<D> {
    pub(crate) fn new(decomp: D) -> Self {
        Self {
            decomp,
            eof: false,
            pos: 0,
            size: -1,
            buf: Vec::with_capacity(BUFFER_SIZE),
            buf_pos: 0,
        }
    }

    // ── DecompressReader ────────────────────────────────────────────────────

    /// `fp.read(BUFFER_SIZE)`.
    fn read_block(interp: &mut Interpreter, fp: &Value) -> Result<Vec<u8>> {
        let block = method(interp, fp, "read", &[Value::int(BUFFER_SIZE as i64)])?;
        read_result(interp, &block)
    }

    /// `DecompressReader.read(size)` for `size > 0`.
    fn raw_read(&mut self, interp: &mut Interpreter, fp: &Value, size: usize) -> Result<Vec<u8>> {
        if size == 0 || self.eof {
            return Ok(Vec::new());
        }
        let max_length = i64::try_from(size).unwrap_or(i64::MAX);
        let mut data = Vec::new();
        // Depending on the input data, our call to the decompressor may not
        // return any data. In this case, try again after reading another block.
        loop {
            if self.decomp.at_eof() {
                let rawblock = if self.decomp.unused().is_empty() {
                    Self::read_block(interp, fp)?
                } else {
                    self.decomp.unused().to_vec()
                };
                if rawblock.is_empty() {
                    break;
                }
                // Continue to next stream.
                self.decomp = self.decomp.restart()?;
                match self.decomp.decompress_chunk(&rawblock, max_length) {
                    Ok(out) => data = out,
                    // Trailing data isn't a valid compressed stream; ignore it.
                    Err(err) if D::is_trailing_error(&err) => break,
                    Err(err) => return Err(err.into()),
                }
            } else {
                let rawblock = if self.decomp.wants_input() {
                    let block = Self::read_block(interp, fp)?;
                    if block.is_empty() {
                        return Err(PyError::named(
                            "EOFError",
                            "Compressed file ended before the end-of-stream marker was reached",
                        ));
                    }
                    block
                } else {
                    Vec::new()
                };
                data = self
                    .decomp
                    .decompress_chunk(&rawblock, max_length)
                    .map_err(Into::into)?;
            }
            if !data.is_empty() {
                break;
            }
        }
        if data.is_empty() {
            self.eof = true;
            self.size = self.pos;
            return Ok(Vec::new());
        }
        self.pos += data.len() as i64;
        Ok(data)
    }

    /// `DecompressReader._rewind`.
    fn rewind(&mut self, interp: &mut Interpreter, fp: &Value) -> Result<()> {
        method(interp, fp, "seek", &[Value::int(0)])?;
        self.eof = false;
        self.pos = 0;
        self.decomp = self.decomp.restart()?;
        Ok(())
    }

    /// `DecompressReader.seek(offset, whence)`.
    fn raw_seek(
        &mut self,
        interp: &mut Interpreter,
        fp: &Value,
        offset: i64,
        whence: i64,
    ) -> Result<i64> {
        // Recalculate offset as an absolute file position.
        let mut offset = match whence {
            0 => offset,
            1 => self.pos.saturating_add(offset),
            2 => {
                // Seeking relative to EOF - we need to know the file's size.
                if self.size < 0 {
                    while !self.raw_read(interp, fp, BUFFER_SIZE)?.is_empty() {}
                }
                self.size.saturating_add(offset)
            }
            _ => {
                return Err(value_error(format!("Invalid value for whence: {whence}")));
            }
        };
        // Make it so that offset is the number of bytes to skip forward.
        if offset < self.pos {
            self.rewind(interp, fp)?;
        } else {
            offset -= self.pos;
        }
        // Read and discard data until we reach the desired position.
        while offset > 0 {
            let step = usize::try_from(offset)
                .unwrap_or(usize::MAX)
                .min(BUFFER_SIZE);
            let data = self.raw_read(interp, fp, step)?;
            if data.is_empty() {
                break;
            }
            offset -= data.len() as i64;
        }
        Ok(self.pos)
    }

    // ── BufferedReader ──────────────────────────────────────────────────────

    fn readahead(&self) -> usize {
        self.buf.len() - self.buf_pos
    }

    fn reset_buf(&mut self) {
        self.buf.clear();
        self.buf_pos = 0;
    }

    /// `_bufferedreader_fill_buffer`: append one raw read to the buffer.
    fn fill_buffer(&mut self, interp: &mut Interpreter, fp: &Value) -> Result<usize> {
        let want = BUFFER_SIZE - self.buf.len();
        let data = self.raw_read(interp, fp, want)?;
        self.buf.extend_from_slice(&data);
        Ok(data.len())
    }

    fn take(&mut self, n: usize) -> Vec<u8> {
        let out = self.buf[self.buf_pos..self.buf_pos + n].to_vec();
        self.buf_pos += n;
        out
    }

    /// `BufferedReader.read(n)`; `n < 0` reads to EOF.
    pub(crate) fn read(&mut self, interp: &mut Interpreter, fp: &Value, n: i64) -> Result<Vec<u8>> {
        let Ok(n) = usize::try_from(n) else {
            return self.read_all(interp, fp);
        };
        let avail = self.readahead();
        if n <= avail {
            return Ok(self.take(n));
        }
        let mut out = Vec::with_capacity(n.min(1 << 20));
        out.extend_from_slice(&self.buf[self.buf_pos..]);
        let mut remaining = n - avail;
        self.reset_buf();
        while remaining > 0 {
            // We want to read a whole block at the end into buffer.
            let r = remaining - remaining % BUFFER_SIZE;
            if r == 0 {
                break;
            }
            let data = self.raw_read(interp, fp, r)?;
            if data.is_empty() {
                // EOF occurred.
                return Ok(out);
            }
            remaining -= data.len();
            out.extend_from_slice(&data);
        }
        while remaining > 0 && self.buf.len() < BUFFER_SIZE {
            let r = self.fill_buffer(interp, fp)?;
            if r == 0 {
                return Ok(out);
            }
            let step = remaining.min(r);
            out.extend_from_slice(&self.buf[self.buf_pos..self.buf_pos + step]);
            self.buf_pos += step;
            remaining -= step;
        }
        Ok(out)
    }

    /// `_bufferedreader_read_all` over `DecompressReader.readall`, which
    /// reads `sys.maxsize` bytes at a time.
    fn read_all(&mut self, interp: &mut Interpreter, fp: &Value) -> Result<Vec<u8>> {
        let mut out = self.buf[self.buf_pos..].to_vec();
        self.reset_buf();
        loop {
            let chunk = self.raw_read(interp, fp, usize::MAX)?;
            if chunk.is_empty() {
                return Ok(out);
            }
            out.extend_from_slice(&chunk);
        }
    }

    /// `BufferedReader.read1(n)` (`n >= 0`).
    pub(crate) fn read1(
        &mut self,
        interp: &mut Interpreter,
        fp: &Value,
        n: usize,
    ) -> Result<Vec<u8>> {
        if n == 0 {
            return Ok(Vec::new());
        }
        // Return up to n bytes.  If at least one byte is buffered, we only
        // return buffered bytes.  Otherwise, we do one raw read.
        let avail = self.readahead();
        if avail > 0 {
            return Ok(self.take(n.min(avail)));
        }
        self.reset_buf();
        self.raw_read(interp, fp, n)
    }

    /// `BufferedReader.peek()`.
    pub(crate) fn peek(&mut self, interp: &mut Interpreter, fp: &Value) -> Result<Vec<u8>> {
        if self.readahead() > 0 {
            return Ok(self.buf[self.buf_pos..].to_vec());
        }
        self.reset_buf();
        self.fill_buffer(interp, fp)?;
        Ok(self.buf.clone())
    }

    /// `_buffered_readline(limit)`; `limit < 0` means no limit.
    pub(crate) fn readline(
        &mut self,
        interp: &mut Interpreter,
        fp: &Value,
        limit: i64,
    ) -> Result<Vec<u8>> {
        let mut limit = limit;
        let mut n = self.readahead();
        if let Ok(lim) = usize::try_from(limit) {
            n = n.min(lim);
        }
        let start = self.buf_pos;
        if let Some(i) = self.buf[start..start + n].iter().position(|&b| b == b'\n') {
            return Ok(self.take(i + 1));
        }
        if n as i64 == limit {
            return Ok(self.take(n));
        }
        let mut line = self.take(n);
        if limit >= 0 {
            limit -= n as i64;
        }
        loop {
            self.reset_buf();
            let mut n = self.fill_buffer(interp, fp)?;
            if n == 0 {
                break;
            }
            if let Ok(lim) = usize::try_from(limit) {
                n = n.min(lim);
            }
            if let Some(i) = self.buf[..n].iter().position(|&b| b == b'\n') {
                line.extend_from_slice(&self.buf[..=i]);
                self.buf_pos = i + 1;
                return Ok(line);
            }
            line.extend_from_slice(&self.buf[..n]);
            if n as i64 == limit {
                self.buf_pos = n;
                break;
            }
            if limit >= 0 {
                limit -= n as i64;
            }
        }
        Ok(line)
    }

    /// `BufferedReader.tell()`.
    pub(crate) fn tell(&self) -> i64 {
        (self.pos - self.readahead() as i64).max(0)
    }

    /// `BufferedReader.seek(target, whence)` for a valid `whence`.
    pub(crate) fn seek(
        &mut self,
        interp: &mut Interpreter,
        fp: &Value,
        target: i64,
        whence: i64,
    ) -> Result<i64> {
        let avail = self.readahead() as i64;
        if (whence == 0 || whence == 1) && avail > 0 {
            // Check if seeking leaves us inside the current buffer.
            let current = self.pos;
            let offset = if whence == 0 {
                target - (current - avail)
            } else {
                target
            };
            if offset >= -(self.buf_pos as i64) && offset <= avail {
                self.buf_pos = (self.buf_pos as i64 + offset) as usize;
                return Ok(current - avail + offset);
            }
        }
        // Fallback: invoke raw seek() method and clear buffer.
        let target = if whence == 1 { target - avail } else { target };
        let n = self.raw_seek(interp, fp, target, whence)?;
        self.reset_buf();
        Ok(n)
    }
}
