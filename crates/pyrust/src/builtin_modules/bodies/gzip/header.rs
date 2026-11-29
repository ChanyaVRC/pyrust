//! RFC 1952 member headers: `Lib/gzip.py`'s `_read_exact` and
//! `_read_gzip_header` over any byte source, plus the sources they run on —
//! `_PaddedFile` (the reader's view of the compressed file), a file object's
//! own `read` (the module-level helpers), and an in-memory buffer
//! (`gzip.decompress`'s `io.BytesIO(data)`).

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{bad_gzip_file, method, read_result, repr_of, truncated_error};

pub(super) const FHCRC: u8 = 2;
pub(super) const FEXTRA: u8 = 4;
pub(super) const FNAME: u8 = 8;
pub(super) const FCOMMENT: u8 = 16;

/// Something `_read_gzip_header` can call `read(n)` on.
pub(super) trait ByteSource {
    fn read(&mut self, interp: &mut Interpreter, n: usize) -> Result<Vec<u8>>;
}

/// `fp.read(n)` on a Python file object.
pub(super) fn file_read(interp: &mut Interpreter, fp: &Value, n: usize) -> Result<Vec<u8>> {
    let data = method(interp, fp, "read", &[Value::int(n as i64)])?;
    read_result(interp, &data)
}

/// A Python file object.
pub(super) struct PyFile<'a>(pub(super) &'a Value);

impl ByteSource for PyFile<'_> {
    fn read(&mut self, interp: &mut Interpreter, n: usize) -> Result<Vec<u8>> {
        file_read(interp, self.0, n)
    }
}

/// `io.BytesIO(data)` for `gzip.decompress`: reads past the end are short.
pub(super) struct Slice<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Slice<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// `fp.tell()`.
    pub(super) fn tell(&self) -> usize {
        self.pos
    }
}

impl ByteSource for Slice<'_> {
    fn read(&mut self, _interp: &mut Interpreter, n: usize) -> Result<Vec<u8>> {
        let end = self.pos.saturating_add(n).min(self.data.len());
        let out = self.data[self.pos..end].to_vec();
        self.pos = end;
        Ok(out)
    }
}

/// `_PaddedFile`: a read-only file object that prepends a string to the
/// contents of an actual file (the unused tail of a decompressed member).
pub(super) struct PaddedFile {
    pub(super) file: Value,
    buffer: Vec<u8>,
    /// `_read`; `None` once the buffer is exhausted (reads go to `file`).
    read: Option<usize>,
}

impl PaddedFile {
    pub(super) fn new(file: Value) -> Self {
        Self {
            file,
            buffer: Vec::new(),
            read: Some(0),
        }
    }

    pub(super) fn prepend(&mut self, prepend: &[u8]) {
        match self.read {
            None => self.buffer = prepend.to_vec(),
            Some(read) => {
                // Assume data was read since the last prepend() call.
                self.read = Some(read.saturating_sub(prepend.len()));
                return;
            }
        }
        self.read = Some(0);
    }

    pub(super) fn seek(&mut self, interp: &mut Interpreter, off: i64) -> Result<Value> {
        self.read = None;
        self.buffer.clear();
        method(interp, &self.file, "seek", &[Value::int(off)])
    }
}

impl ByteSource for PaddedFile {
    fn read(&mut self, interp: &mut Interpreter, size: usize) -> Result<Vec<u8>> {
        let Some(read) = self.read else {
            return file_read(interp, &self.file, size);
        };
        let length = self.buffer.len();
        if read + size <= length {
            self.read = Some(read + size);
            return Ok(self.buffer[read..read + size].to_vec());
        }
        self.read = None;
        let mut out = self.buffer[read.min(length)..].to_vec();
        out.extend(file_read(interp, &self.file, size - (length - read))?);
        Ok(out)
    }
}

/// `_read_exact(fp, n)`: read exactly `n` bytes, as `fp` may return short
/// reads.
pub(super) fn read_exact(
    interp: &mut Interpreter,
    fp: &mut impl ByteSource,
    n: usize,
) -> Result<Vec<u8>> {
    let mut data = fp.read(interp, n)?;
    while data.len() < n {
        let b = fp.read(interp, n - data.len())?;
        if b.is_empty() {
            return Err(truncated_error());
        }
        data.extend(b);
    }
    Ok(data)
}

/// Read and discard a NUL-terminated header string (`FNAME` / `FCOMMENT`).
fn skip_string(interp: &mut Interpreter, fp: &mut impl ByteSource) -> Result<()> {
    loop {
        let s = fp.read(interp, 1)?;
        if s.is_empty() || s == b"\0" {
            return Ok(());
        }
    }
}

/// `_read_gzip_header(fp)`: read a gzip header from `fp` and progress to the
/// end of the header.  Returns the last mtime if a header was present, `None`
/// at the end of the file.
pub(super) fn read_gzip_header(
    interp: &mut Interpreter,
    fp: &mut impl ByteSource,
) -> Result<Option<u32>> {
    let magic = fp.read(interp, 2)?;
    if magic.is_empty() {
        return Ok(None);
    }
    if magic != b"\x1f\x8b" {
        let shown = repr_of(interp, &Value::bytes(magic))?;
        return Err(bad_gzip_file(
            interp,
            format!("Not a gzipped file ({shown})"),
        ));
    }

    let fixed = read_exact(interp, fp, 8)?;
    let (method, flag) = (fixed[0], fixed[1]);
    let last_mtime = u32::from_le_bytes([fixed[2], fixed[3], fixed[4], fixed[5]]);
    if method != 8 {
        return Err(bad_gzip_file(interp, "Unknown compression method"));
    }

    if flag & FEXTRA != 0 {
        // Read & discard the extra field, if present.
        let extra_len = read_exact(interp, fp, 2)?;
        let extra_len = u16::from_le_bytes([extra_len[0], extra_len[1]]);
        read_exact(interp, fp, usize::from(extra_len))?;
    }
    if flag & FNAME != 0 {
        // Read and discard a null-terminated string containing the filename.
        skip_string(interp, fp)?;
    }
    if flag & FCOMMENT != 0 {
        // Read and discard a null-terminated string containing a comment.
        skip_string(interp, fp)?;
    }
    if flag & FHCRC != 0 {
        // Read & discard the 16-bit header CRC.
        read_exact(interp, fp, 2)?;
    }
    Ok(Some(last_mtime))
}
