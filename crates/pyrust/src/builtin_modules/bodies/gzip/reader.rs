//! The read side of `GzipFile`: CPython wraps the compressed file in
//! `io.BufferedReader(_GzipReader(fileobj))`, where `_GzipReader` is a
//! `_compression.DecompressReader` over `_PaddedFile(fileobj)` and
//! `zlib._ZlibDecompressor(wbits=-15)`.  [`Reader`] is both layers in one:
//! the raw `read` / `seek` of `Lib/gzip.py` and `Lib/_compression.py`
//! (member headers, CRC-32 / ISIZE trailers, zero padding between members,
//! emulated seeking) under the buffering of `Modules/_io/bufferedio.c`
//! (8 KiB buffer, the same raw read sizes), so `read`, `read1`, `peek`,
//! `readline` and `seek` return what CPython does and pull the compressed
//! file in the same `fileobj.read(...)` steps.

use crate::builtin_modules::zlib::{ZlibDecompressor, crc32_bytes};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::header::{ByteSource, PaddedFile, read_exact, read_gzip_header};
use super::support::{bad_gzip_file, truncated_error, value_error, zlib_error};

/// `io.DEFAULT_BUFFER_SIZE`: the `BufferedReader` buffer size and the chunk
/// `RawIOBase.readall` / `DecompressReader.seek` read in.
pub(super) const BUFFER_SIZE: usize = 8192;

/// `gzip.READ_BUFFER_SIZE`: how much compressed data `_GzipReader.read`
/// pulls from the file at a time.
pub(super) const READ_BUFFER_SIZE: usize = 128 * 1024;

/// `-zlib.MAX_WBITS`: a raw deflate stream.
const RAW_WBITS: i32 = -15;

fn new_decompressor() -> Result<ZlibDecompressor> {
    ZlibDecompressor::new(RAW_WBITS).map_err(|msg| PyError::runtime(msg.to_string()))
}

pub(super) struct Reader {
    // `_GzipReader` / `DecompressReader`
    fp: PaddedFile,
    decompressor: ZlibDecompressor,
    pos: i64,
    size: i64,
    new_member: bool,
    last_mtime: Option<u32>,
    crc: u32,
    stream_size: u64,
    // `BufferedReader`: `buf[buf_pos..]` is the read-ahead.
    buf: Vec<u8>,
    buf_pos: usize,
    closed: bool,
}

impl Reader {
    pub(super) fn new(fileobj: Value) -> Result<Self> {
        Ok(Self {
            fp: PaddedFile::new(fileobj),
            decompressor: new_decompressor()?,
            pos: 0,
            size: -1,
            new_member: true,
            last_mtime: None,
            crc: 0,
            stream_size: 0,
            buf: Vec::with_capacity(BUFFER_SIZE),
            buf_pos: 0,
            closed: false,
        })
    }

    /// `_GzipReader._last_mtime`.
    pub(super) fn last_mtime(&self) -> Option<u32> {
        self.last_mtime
    }

    /// `BufferedReader.close()`: closes the raw `_GzipReader`.
    pub(super) fn close(&mut self) {
        self.closed = true;
    }

    // ── _GzipReader ─────────────────────────────────────────────────────────

    /// `_GzipReader.read(size)` for `size > 0`.
    fn raw_read(&mut self, interp: &mut Interpreter, size: usize) -> Result<Vec<u8>> {
        if size == 0 {
            return Ok(Vec::new());
        }
        // For certain input data, a single call to decompress() may not
        // return any data. In this case, retry until we get some data or
        // reach EOF.
        let uncompress = loop {
            if self.decompressor.eof() {
                // Ending case: we've come to the end of a member in the file,
                // so finish up this member, and read a new gzip header.
                // Check the CRC and file size, and set the flag so we read
                // a new member.
                self.read_eof(interp)?;
                self.new_member = true;
                self.decompressor = new_decompressor()?;
            }

            if self.new_member {
                // If the _new_member flag is set, we have to jump to the next
                // member, if there is one.
                self.crc = 0;
                self.stream_size = 0;
                match read_gzip_header(interp, &mut self.fp)? {
                    Some(mtime) => self.last_mtime = Some(mtime),
                    None => {
                        self.size = self.pos;
                        return Ok(Vec::new());
                    }
                }
                self.new_member = false;
            }

            // Read a chunk of data from the file.
            let (uncompress, input_ended) = if self.decompressor.needs_input() {
                let buf = self.fp.read(interp, READ_BUFFER_SIZE)?;
                let out = self
                    .decompressor
                    .decompress(&buf, size)
                    .map_err(|msg| zlib_error(interp, msg))?;
                (out, buf.is_empty())
            } else {
                let out = self
                    .decompressor
                    .decompress(&[], size)
                    .map_err(|msg| zlib_error(interp, msg))?;
                (out, false)
            };

            if !self.decompressor.unused_data().is_empty() {
                // Prepend the already read bytes to the fileobj so they can
                // be seen by _read_eof() and _read_gzip_header().
                self.fp.prepend(self.decompressor.unused_data());
            }

            if !uncompress.is_empty() {
                break uncompress;
            }
            if input_ended {
                return Err(truncated_error());
            }
        };

        self.crc = crc32_bytes(&uncompress, self.crc);
        self.stream_size = self.stream_size.wrapping_add(uncompress.len() as u64);
        self.pos += uncompress.len() as i64;
        Ok(uncompress)
    }

    /// `_GzipReader._read_eof()`.
    fn read_eof(&mut self, interp: &mut Interpreter) -> Result<()> {
        // We've read to the end of the file.  We check that the computed CRC
        // and size of the uncompressed data matches the stored values.  Note
        // that the size stored is the true file size mod 2**32.
        let trailer = read_exact(interp, &mut self.fp, 8)?;
        let crc32 = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
        let isize = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
        if crc32 != self.crc {
            return Err(bad_gzip_file(
                interp,
                format!("CRC check failed {crc32:#x} != {:#x}", self.crc),
            ));
        }
        if u64::from(isize) != self.stream_size & 0xffff_ffff {
            return Err(bad_gzip_file(interp, "Incorrect length of data produced"));
        }

        // Gzip files can be padded with zeroes and still have archives.
        // Consume all zero bytes and set the file position to the first
        // non-zero byte. See http://www.gzip.org/#faq8
        let c = loop {
            let c = self.fp.read(interp, 1)?;
            if c != b"\0" {
                break c;
            }
        };
        if !c.is_empty() {
            self.fp.prepend(&c);
        }
        Ok(())
    }

    /// `_GzipReader._rewind()`.
    fn rewind(&mut self, interp: &mut Interpreter) -> Result<()> {
        self.fp.seek(interp, 0)?;
        self.pos = 0;
        self.decompressor = new_decompressor()?;
        self.new_member = true;
        Ok(())
    }

    /// `DecompressReader.seek(offset, whence)`.
    fn raw_seek(&mut self, interp: &mut Interpreter, offset: i64, whence: i64) -> Result<i64> {
        // Recalculate offset as an absolute file position.
        let mut offset = match whence {
            0 => offset,
            1 => self.pos.saturating_add(offset),
            2 => {
                // Seeking relative to EOF - we need to know the file's size.
                if self.size < 0 {
                    while !self.raw_read(interp, BUFFER_SIZE)?.is_empty() {}
                }
                self.size.saturating_add(offset)
            }
            _ => {
                return Err(value_error(format!("Invalid value for whence: {whence}")));
            }
        };
        // Make it so that offset is the number of bytes to skip forward.
        if offset < self.pos {
            self.rewind(interp)?;
        } else {
            offset -= self.pos;
        }
        // Read and discard data until we reach the desired position.
        while offset > 0 {
            let step = usize::try_from(offset)
                .unwrap_or(usize::MAX)
                .min(BUFFER_SIZE);
            let data = self.raw_read(interp, step)?;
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

    /// `CHECK_CLOSED(self, msg)`: a closed buffer with read-ahead left still
    /// serves it.
    fn check_closed(&self, msg: &str) -> Result<()> {
        if self.closed && self.readahead() == 0 {
            return Err(value_error(msg));
        }
        Ok(())
    }

    /// `_bufferedreader_fill_buffer`: append one raw read to the buffer.
    fn fill_buffer(&mut self, interp: &mut Interpreter) -> Result<usize> {
        let want = BUFFER_SIZE - self.buf.len();
        let data = self.raw_read(interp, want)?;
        self.buf.extend_from_slice(&data);
        Ok(data.len())
    }

    fn take(&mut self, n: usize) -> Vec<u8> {
        let out = self.buf[self.buf_pos..self.buf_pos + n].to_vec();
        self.buf_pos += n;
        out
    }

    /// `BufferedReader.read(n)`; `n < 0` reads to EOF.
    pub(super) fn read(&mut self, interp: &mut Interpreter, n: i64) -> Result<Vec<u8>> {
        self.check_closed("read of closed file")?;
        let Ok(n) = usize::try_from(n) else {
            return self.read_all(interp);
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
            let data = self.raw_read(interp, r)?;
            if data.is_empty() {
                // EOF occurred.
                return Ok(out);
            }
            remaining -= data.len();
            out.extend_from_slice(&data);
        }
        while remaining > 0 && self.buf.len() < BUFFER_SIZE {
            let r = self.fill_buffer(interp)?;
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

    /// `_bufferedreader_read_all` over `RawIOBase.readall`.
    fn read_all(&mut self, interp: &mut Interpreter) -> Result<Vec<u8>> {
        let mut out = self.buf[self.buf_pos..].to_vec();
        self.reset_buf();
        loop {
            let chunk = self.raw_read(interp, BUFFER_SIZE)?;
            if chunk.is_empty() {
                return Ok(out);
            }
            out.extend_from_slice(&chunk);
        }
    }

    /// `BufferedReader.read1(n)` (`n >= 0`).
    pub(super) fn read1(&mut self, interp: &mut Interpreter, n: usize) -> Result<Vec<u8>> {
        self.check_closed("read of closed file")?;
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
        self.raw_read(interp, n)
    }

    /// `BufferedReader.peek()`.
    pub(super) fn peek(&mut self, interp: &mut Interpreter) -> Result<Vec<u8>> {
        self.check_closed("peek of closed file")?;
        if self.readahead() > 0 {
            return Ok(self.buf[self.buf_pos..].to_vec());
        }
        self.reset_buf();
        self.fill_buffer(interp)?;
        Ok(self.buf.clone())
    }

    /// `_buffered_readline(limit)`; `limit < 0` means no limit.
    pub(super) fn readline(&mut self, interp: &mut Interpreter, limit: i64) -> Result<Vec<u8>> {
        self.check_closed("readline of closed file")?;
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
            let mut n = self.fill_buffer(interp)?;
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

    /// `BufferedReader.seek(target, whence)` for a valid `whence`.
    pub(super) fn seek(
        &mut self,
        interp: &mut Interpreter,
        target: i64,
        whence: i64,
    ) -> Result<i64> {
        self.check_closed("seek of closed file")?;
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
        let n = self.raw_seek(interp, target, whence)?;
        self.reset_buf();
        Ok(n)
    }
}
