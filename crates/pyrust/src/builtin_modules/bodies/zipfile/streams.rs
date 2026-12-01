//! Streaming archive member I/O: `ZipExtFile` (readable, seekable, decrypting,
//! CRC-verifying) and `_ZipWriteFile` (writable, streaming-compressing).

use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::native_state::{
    set_native_state, with_native_state, with_native_state_mut,
};
use crate::builtin_modules::zlib::crc32_bytes;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::compress::{ZipCompressor, ZipDecompressor};
use super::crypto::ZipDecrypter;
use super::support::{
    DD_SIGNATURE, MASK_USE_DATA_DESCRIPTOR, ZIP_STORED, ZIP64_LIMIT, bad_zip_file, bytes_like,
    call, compressor_name, fill_view, get_attr_i64, get_attr_str, global_class, int_i64,
    io_closed_error, large_zip_file, method, repr_of, runtime_error, set_attr, type_error,
    u64_to_value, value_error, writable_view,
};
use super::zipinfo::file_header_bytes;

const EXT_TP: &str = "ZipExtFile";
const WF_TP: &str = "_ZipWriteFile";

const CHUNK_SIZE: usize = 32 * 1024;
const DEFAULT_READ1_SIZE: usize = 8192;

// ===========================================================================
// ZipExtFile
// ===========================================================================

pub(super) struct ZipExtFileState {
    raw_data: Vec<u8>,
    raw_pos: usize,
    pwd: Option<Vec<u8>>,
    decrypter: Option<ZipDecrypter>,
    compress_type: i64,
    decompressor: ZipDecompressor,
    buf: Vec<u8>,
    buf_pos: usize,
    eof: bool,
    running_crc: u32,
    expected_crc: Option<u32>,
    pos: usize,
    closed: bool,
    filename: String,
    mode: String,
}

impl ZipExtFileState {
    pub(super) fn create(
        interp: &mut Interpreter,
        raw_data: Vec<u8>,
        zinfo: &Value,
        mode: String,
        pwd: Option<Vec<u8>>,
    ) -> Result<Self> {
        let compress_type = get_attr_i64(interp, zinfo, "compress_type")?;
        let filename = get_attr_str(interp, zinfo, "filename")?;
        let orig_filename =
            get_attr_str(interp, zinfo, "orig_filename").unwrap_or_else(|_| filename.clone());
        let flag_bits = get_attr_i64(interp, zinfo, "flag_bits")? as u16;
        let expected_crc = interp
            .get_attr(zinfo, "CRC")
            .ok()
            .and_then(|v| int_i64(&v).map(|n| n as u32));
        let raw_time = interp
            .get_attr(zinfo, "_raw_time")
            .ok()
            .and_then(|v| int_i64(&v))
            .unwrap_or(0) as u16;

        let decompressor = ZipDecompressor::new(compress_type)?;
        let mut raw_pos = 0usize;
        let mut decrypter = None;

        if let Some(ref pwd_bytes) = pwd {
            if raw_data.len() < 12 {
                return Err(bad_zip_file(
                    interp,
                    format!("Truncated encrypted data for {filename:?}"),
                ));
            }
            let check_byte = if flag_bits & MASK_USE_DATA_DESCRIPTOR != 0 {
                ((raw_time >> 8) & 0xFF) as u8
            } else {
                ((expected_crc.unwrap_or(0) >> 24) & 0xFF) as u8
            };
            let mut dec = ZipDecrypter::new(pwd_bytes);
            let hdr = dec.decrypt(&raw_data[..12]);
            if hdr[11] != check_byte {
                return Err(runtime_error(format!(
                    "Bad password for file {orig_filename:?}"
                )));
            }
            raw_pos = 12;
            decrypter = Some(dec);
        }

        Ok(Self {
            raw_data,
            raw_pos,
            pwd,
            decrypter,
            compress_type,
            decompressor,
            buf: Vec::new(),
            buf_pos: 0,
            eof: false,
            running_crc: 0,
            expected_crc,
            pos: 0,
            closed: false,
            filename,
            mode,
        })
    }

    fn buffered_len(&self) -> usize {
        self.buf.len().saturating_sub(self.buf_pos)
    }

    fn compact_buf(&mut self) {
        if self.buf_pos >= self.buf.len() {
            self.buf.clear();
            self.buf_pos = 0;
        } else if self.buf_pos >= 4096 {
            self.buf.drain(..self.buf_pos);
            self.buf_pos = 0;
        }
    }

    fn check_crc(&self, interp: &mut Interpreter) -> Result<()> {
        if let Some(exp) = self.expected_crc
            && self.running_crc != exp
        {
            return Err(bad_zip_file(
                interp,
                format!("Bad CRC-32 for file {:?}", self.filename),
            ));
        }
        Ok(())
    }

    fn take_raw_chunk(&mut self, max_bytes: usize) -> Vec<u8> {
        let avail = self.raw_data.len().saturating_sub(self.raw_pos);
        let n = avail.min(max_bytes);
        if n == 0 {
            return Vec::new();
        }
        let slice = &self.raw_data[self.raw_pos..self.raw_pos + n];
        self.raw_pos += n;
        if let Some(ref mut dec) = self.decrypter {
            dec.decrypt(slice)
        } else {
            slice.to_vec()
        }
    }

    fn pump(&mut self, interp: &mut Interpreter, target_buffered: Option<usize>) -> Result<()> {
        if self.eof {
            return Ok(());
        }
        if matches!(self.decompressor, ZipDecompressor::Stored) {
            let chunk = match target_buffered {
                None => {
                    let rem = self.raw_data.len().saturating_sub(self.raw_pos);
                    self.take_raw_chunk(rem)
                }
                Some(want) => {
                    let need = want.saturating_sub(self.buffered_len());
                    self.take_raw_chunk(need)
                }
            };
            if !chunk.is_empty() {
                self.running_crc = crc32_bytes(&chunk, self.running_crc);
                self.buf.extend_from_slice(&chunk);
            }
            if self.raw_pos >= self.raw_data.len() {
                self.eof = true;
                self.check_crc(interp)?;
            }
            return Ok(());
        }

        // Compressed streams (DEFLATED, BZIP2, LZMA)
        while !self.eof {
            if let Some(want) = target_buffered
                && self.buffered_len() >= want
            {
                break;
            }
            let at_raw_eof = self.raw_pos >= self.raw_data.len();
            let chunk = if self.decompressor.needs_input() && !at_raw_eof {
                self.take_raw_chunk(CHUNK_SIZE)
            } else {
                Vec::new()
            };

            let max_len = match target_buffered {
                None => 0,
                Some(want) => want.saturating_sub(self.buffered_len()).max(1),
            };
            let data = self.decompressor.decompress(interp, &chunk, max_len)?;
            if !data.is_empty() {
                self.running_crc = crc32_bytes(&data, self.running_crc);
                self.buf.extend_from_slice(&data);
            }
            if self.decompressor.eof() {
                self.eof = true;
                self.check_crc(interp)?;
                break;
            }
            if data.is_empty() && at_raw_eof && self.decompressor.needs_input() {
                return Err(bad_zip_file(
                    interp,
                    format!("Truncated compressed stream for file {:?}", self.filename),
                ));
            }
        }
        Ok(())
    }

    fn read_bytes(&mut self, interp: &mut Interpreter, n: Option<usize>) -> Result<Vec<u8>> {
        if self.closed {
            return Err(value_error("read from closed file."));
        }
        match n {
            Some(0) => Ok(Vec::new()),
            None => {
                self.pump(interp, None)?;
                let out = self.buf[self.buf_pos..].to_vec();
                self.buf.clear();
                self.buf_pos = 0;
                self.pos += out.len();
                Ok(out)
            }
            Some(want) => {
                self.pump(interp, Some(want))?;
                let take = want.min(self.buffered_len());
                let out = self.buf[self.buf_pos..self.buf_pos + take].to_vec();
                self.buf_pos += take;
                self.pos += take;
                self.compact_buf();
                Ok(out)
            }
        }
    }

    fn rewind(&mut self) -> Result<()> {
        self.raw_pos = 0;
        self.decompressor = ZipDecompressor::new(self.compress_type)?;
        if let Some(ref pwd_bytes) = self.pwd {
            let mut dec = ZipDecrypter::new(pwd_bytes);
            let _ = dec.decrypt(&self.raw_data[..12]);
            self.decrypter = Some(dec);
            self.raw_pos = 12;
        }
        self.buf.clear();
        self.buf_pos = 0;
        self.eof = false;
        self.running_crc = 0;
        self.pos = 0;
        Ok(())
    }
}

pub(super) fn make_zip_ext_file(
    interp: &mut Interpreter,
    raw_data: Vec<u8>,
    zinfo: &Value,
    mode: String,
    pwd: Option<Vec<u8>>,
) -> Result<Value> {
    let cls = global_class("ZipExtFile")?;
    let state = ZipExtFileState::create(interp, raw_data, zinfo, mode, pwd)?;
    let inst = call(interp, Value::py_class(cls), &[])?;
    set_native_state(&inst, state)?;
    Ok(inst)
}

const SIG_EXT_READ: Sig = Sig {
    qualname: "ZipExtFile.read",
    params: &["self", "n"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_EXT_READ1: Sig = Sig {
    qualname: "ZipExtFile.read1",
    params: &["self", "n"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_EXT_READINTO: Sig = Sig {
    qualname: "ZipExtFile.readinto",
    params: &["self", "b"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_EXT_PEEK: Sig = Sig {
    qualname: "ZipExtFile.peek",
    params: &["self", "n"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_EXT_READLINE: Sig = Sig {
    qualname: "ZipExtFile.readline",
    params: &["self", "limit"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_EXT_READLINES: Sig = Sig {
    qualname: "ZipExtFile.readlines",
    params: &["self", "hint"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_EXT_SEEK: Sig = Sig {
    qualname: "ZipExtFile.seek",
    params: &["self", "offset", "whence"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_EXT_NOARG: Sig = Sig {
    qualname: "ZipExtFile",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_EXT_EXIT: Sig = Sig {
    qualname: "ZipExtFile.__exit__",
    params: &["self", "type", "value", "traceback"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn ext_name(self_val: &Value) -> Result<Value> {
    with_native_state(self_val, EXT_TP, |s: &ZipExtFileState| {
        Ok(Value::string(s.filename.clone()))
    })
}

pub(super) fn ext_mode(self_val: &Value) -> Result<Value> {
    with_native_state(self_val, EXT_TP, |s: &ZipExtFileState| {
        Ok(Value::string(s.mode.clone()))
    })
}

pub(super) fn ext_closed(self_val: &Value) -> Result<Value> {
    with_native_state(self_val, EXT_TP, |s: &ZipExtFileState| {
        Ok(Value::bool_(s.closed))
    })
}

pub(super) fn ext_readable(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, EXT_TP, |s: &ZipExtFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(Value::bool_(true))
    })
}

pub(super) fn ext_writable(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, EXT_TP, |s: &ZipExtFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(Value::bool_(false))
    })
}

pub(super) fn ext_seekable(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, EXT_TP, |s: &ZipExtFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(Value::bool_(true))
    })
}

pub(super) fn ext_flush(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, EXT_TP, |s: &ZipExtFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(Value::none())
    })
}

pub(super) fn ext_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_READ, args)?;
    let self_val = b.take_or_none(0);
    let n_val = b.take_or(1, || Value::int(-1));
    let n_opt = if n_val.is_none() {
        None
    } else {
        let n = int_i64(&n_val).ok_or_else(|| type_error("read() size must be an integer"))?;
        if n < 0 { None } else { Some(n as usize) }
    };
    let out = with_native_state_mut(&self_val, EXT_TP, |s: &mut ZipExtFileState| {
        s.read_bytes(interp, n_opt)
    })?;
    Ok(Value::bytes(out))
}

pub(super) fn ext_read1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_READ1, args)?;
    let self_val = b.take_or_none(0);
    let n_val = b.take_or(1, || Value::int(-1));
    let n = if n_val.is_none() {
        DEFAULT_READ1_SIZE
    } else {
        let v = int_i64(&n_val).ok_or_else(|| type_error("read1() size must be an integer"))?;
        if v < 0 {
            DEFAULT_READ1_SIZE
        } else {
            v as usize
        }
    };
    let out = with_native_state_mut(&self_val, EXT_TP, |s: &mut ZipExtFileState| {
        s.read_bytes(interp, Some(n))
    })?;
    Ok(Value::bytes(out))
}

pub(super) fn ext_readinto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_READINTO, args)?;
    let self_val = b.take_or_none(0);
    let target = b.take_or_none(1);
    let (view, cap) = writable_view(interp, &target, "readinto")?;
    let data = with_native_state_mut(&self_val, EXT_TP, |s: &mut ZipExtFileState| {
        s.read_bytes(interp, Some(cap))
    })?;
    let n = data.len() as i64;
    fill_view(interp, &view, data)?;
    Ok(Value::int(n))
}

pub(super) fn ext_peek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_PEEK, args)?;
    let self_val = b.take_or_none(0);
    let n_val = b.take_or(1, || Value::int(1));
    let n = int_i64(&n_val)
        .ok_or_else(|| type_error("peek() size must be an integer"))?
        .max(1) as usize;
    let out = with_native_state_mut(&self_val, EXT_TP, |s: &mut ZipExtFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        if s.buffered_len() < n && !s.eof {
            s.pump(interp, Some(n))?;
        }
        let end = (s.buf_pos + 512).min(s.buf.len());
        Ok(s.buf[s.buf_pos..end].to_vec())
    })?;
    Ok(Value::bytes(out))
}

fn read_line_impl(
    interp: &mut Interpreter,
    s: &mut ZipExtFileState,
    limit: i64,
) -> Result<Vec<u8>> {
    if s.closed {
        return Err(io_closed_error());
    }
    if limit == 0 {
        return Ok(Vec::new());
    }
    let lim = if limit < 0 {
        None
    } else {
        Some(limit as usize)
    };
    let mut out = Vec::new();
    loop {
        if s.buffered_len() == 0 {
            if s.eof {
                break;
            }
            s.pump(interp, Some(4096))?;
            if s.buffered_len() == 0 {
                break;
            }
        }
        let slice = &s.buf[s.buf_pos..];
        if let Some(nl_rel) = slice.iter().position(|&b| b == b'\n') {
            let mut take = nl_rel + 1;
            if let Some(max) = lim {
                take = take.min(max.saturating_sub(out.len()));
            }
            out.extend_from_slice(&slice[..take]);
            s.buf_pos += take;
            s.pos += take;
            s.compact_buf();
            break;
        }
        if let Some(max) = lim
            && out.len() + slice.len() >= max
        {
            let take = max - out.len();
            out.extend_from_slice(&slice[..take]);
            s.buf_pos += take;
            s.pos += take;
            s.compact_buf();
            break;
        }
        let take = slice.len();
        out.extend_from_slice(slice);
        s.buf.clear();
        s.buf_pos = 0;
        s.pos += take;
    }
    Ok(out)
}

pub(super) fn ext_readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_READLINE, args)?;
    let self_val = b.take_or_none(0);
    let limit_val = b.take_or(1, || Value::int(-1));
    let limit = if limit_val.is_none() {
        -1
    } else {
        int_i64(&limit_val).ok_or_else(|| type_error("readline() limit must be an integer"))?
    };
    let line = with_native_state_mut(&self_val, EXT_TP, |s: &mut ZipExtFileState| {
        read_line_impl(interp, s, limit)
    })?;
    Ok(Value::bytes(line))
}

pub(super) fn ext_readlines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_READLINES, args)?;
    let self_val = b.take_or_none(0);
    let hint_val = b.take_or(1, || Value::int(-1));
    let hint = if hint_val.is_none() {
        -1
    } else {
        int_i64(&hint_val).ok_or_else(|| type_error("readlines() hint must be an integer"))?
    };
    let lines = with_native_state_mut(&self_val, EXT_TP, |s: &mut ZipExtFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        let mut lines = Vec::new();
        let mut total = 0usize;
        loop {
            let line = read_line_impl(interp, s, -1)?;
            if line.is_empty() {
                break;
            }
            total += line.len();
            lines.push(Value::bytes(line));
            if hint > 0 && total >= hint as usize {
                break;
            }
        }
        Ok(lines)
    })?;
    Ok(Value::list(lines))
}

pub(super) fn ext_tell(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, EXT_TP, |s: &ZipExtFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(Value::int(s.pos as i64))
    })
}

pub(super) fn ext_seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_SEEK, args)?;
    let self_val = b.take_or_none(0);
    let offset_val = b.take_or_none(1);
    let whence_val = b.take_or(2, || Value::int(0));
    let offset = int_i64(&offset_val).ok_or_else(|| type_error("seek() offset must be an int"))?;
    let whence = int_i64(&whence_val).ok_or_else(|| type_error("seek() whence must be an int"))?;

    let new_pos = with_native_state_mut(&self_val, EXT_TP, |s: &mut ZipExtFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        let target: i64 = match whence {
            0 => offset,
            1 => (s.pos as i64) + offset,
            2 => {
                while !s.read_bytes(interp, Some(CHUNK_SIZE))?.is_empty() {}
                (s.pos as i64) + offset
            }
            _ => {
                return Err(value_error(
                    "whence must be os.SEEK_SET (0), os.SEEK_CUR (1), or os.SEEK_END (2)",
                ));
            }
        };
        let target = target.max(0) as usize;
        if target < s.pos {
            s.rewind()?;
        }
        let mut skip = target.saturating_sub(s.pos);
        while skip > 0 {
            let chunk = s.read_bytes(interp, Some(skip.min(CHUNK_SIZE)))?;
            if chunk.is_empty() {
                break;
            }
            skip -= chunk.len();
        }
        Ok(s.pos)
    })?;
    Ok(Value::int(new_pos as i64))
}

pub(super) fn ext_iter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_NOARG, args)?;
    Ok(b.take_or_none(0))
}

pub(super) fn ext_next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let line = with_native_state_mut(&self_val, EXT_TP, |s: &mut ZipExtFileState| {
        read_line_impl(interp, s, -1)
    })?;
    if line.is_empty() {
        return Err(crate::error::PyError::named("StopIteration", String::new()));
    }
    Ok(Value::bytes(line))
}

pub(super) fn ext_close(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state_mut(&self_val, EXT_TP, |s: &mut ZipExtFileState| {
        s.closed = true;
        s.buf.clear();
        Ok(())
    })?;
    Ok(Value::none())
}

pub(super) fn ext_enter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, EXT_TP, |s: &ZipExtFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(())
    })?;
    Ok(self_val)
}

pub(super) fn ext_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_EXIT, args)?;
    let self_val = b.take_or_none(0);
    method(interp, &self_val, "close", &[])?;
    Ok(Value::bool_(false))
}

pub(super) fn ext_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EXT_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let cls = interp.get_attr(&self_val, "__class__")?;
    let mod_name = get_attr_str(interp, &cls, "__module__")?;
    let qual_name = get_attr_str(interp, &cls, "__qualname__")?;
    let (closed, name, mode, ct) = with_native_state(&self_val, EXT_TP, |s: &ZipExtFileState| {
        Ok((
            s.closed,
            s.filename.clone(),
            s.mode.clone(),
            s.compress_type,
        ))
    })?;
    let mut out = format!("<{mod_name}.{qual_name}");
    if !closed {
        let name_r = repr_of(interp, &Value::string(name))?;
        let mode_r = repr_of(interp, &Value::string(mode))?;
        out.push_str(&format!(" name={name_r} mode={mode_r}"));
        if ct != ZIP_STORED {
            match compressor_name(ct) {
                Some(cn) => out.push_str(&format!(" compress_type={cn}")),
                None => out.push_str(&format!(" compress_type={ct}")),
            }
        }
    } else {
        out.push_str(" [closed]");
    }
    out.push('>');
    Ok(Value::string(out))
}

// ===========================================================================
// _ZipWriteFile
// ===========================================================================

pub(super) struct ZipWriteFileState {
    zf: Value,
    zinfo: Value,
    compressor: ZipCompressor,
    zip64: bool,
    crc: u32,
    file_size: u64,
    compress_size: u64,
    closed: bool,
    filename: String,
}

pub(super) fn make_zip_write_file(
    interp: &mut Interpreter,
    zf: Value,
    zinfo: Value,
    zip64: bool,
) -> Result<Value> {
    let compress_type = get_attr_i64(interp, &zinfo, "compress_type")?;
    let compresslevel = interp
        .get_attr(&zinfo, "_compresslevel")
        .ok()
        .and_then(|v| if v.is_none() { None } else { int_i64(&v) });
    let filename = get_attr_str(interp, &zinfo, "filename")?;
    let compressor = ZipCompressor::new(compress_type, compresslevel)?;

    let cls = global_class("_ZipWriteFile")?;
    let inst = call(interp, Value::py_class(cls), &[])?;
    set_native_state(
        &inst,
        ZipWriteFileState {
            zf,
            zinfo,
            compressor,
            zip64,
            crc: 0,
            file_size: 0,
            compress_size: 0,
            closed: false,
            filename,
        },
    )?;
    Ok(inst)
}

const SIG_WF_NOARG: Sig = Sig {
    qualname: "_ZipWriteFile",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_WF_WRITE: Sig = Sig {
    qualname: "_ZipWriteFile.write",
    params: &["self", "data"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_WF_WRITELINES: Sig = Sig {
    qualname: "_ZipWriteFile.writelines",
    params: &["self", "lines"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_WF_EXIT: Sig = Sig {
    qualname: "_ZipWriteFile.__exit__",
    params: &["self", "type", "value", "traceback"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn wf_name(self_val: &Value) -> Result<Value> {
    with_native_state(self_val, WF_TP, |s: &ZipWriteFileState| {
        Ok(Value::string(s.filename.clone()))
    })
}

pub(super) fn wf_closed(self_val: &Value) -> Result<Value> {
    with_native_state(self_val, WF_TP, |s: &ZipWriteFileState| {
        Ok(Value::bool_(s.closed))
    })
}

pub(super) fn wf_readable(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, WF_TP, |s: &ZipWriteFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(Value::bool_(false))
    })
}

pub(super) fn wf_writable(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, WF_TP, |s: &ZipWriteFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(Value::bool_(true))
    })
}

pub(super) fn wf_seekable(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, WF_TP, |s: &ZipWriteFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(Value::bool_(false))
    })
}

pub(super) fn wf_flush(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, WF_TP, |s: &ZipWriteFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(Value::none())
    })
}

pub(super) fn wf_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WF_WRITE, args)?;
    let self_val = b.take_or_none(0);
    let data_val = b.take_or_none(1);
    let raw = bytes_like(interp, &data_val)?;
    let nbytes = raw.len();

    let (zf, compressed) = with_native_state_mut(&self_val, WF_TP, |s: &mut ZipWriteFileState| {
        if s.closed {
            return Err(value_error("write to closed file."));
        }
        s.crc = crc32_bytes(&raw, s.crc);
        s.file_size += nbytes as u64;
        let compressed = s.compressor.compress(&raw)?;
        s.compress_size += compressed.len() as u64;
        Ok((s.zf.clone(), compressed))
    })?;

    if !compressed.is_empty() {
        let fp = interp.get_attr(&zf, "fp")?;
        method(interp, &fp, "write", &[Value::bytes(compressed)])?;
    }
    Ok(Value::int(nbytes as i64))
}

pub(super) fn wf_writelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WF_WRITELINES, args)?;
    let self_val = b.take_or_none(0);
    let lines = b.take_or_none(1);
    let items = interp.collect_iterable(&lines)?;
    for line in items {
        method(interp, &self_val, "write", &[line])?;
    }
    Ok(Value::none())
}

pub(super) fn wf_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WF_NOARG, args)?;
    let self_val = b.take_or_none(0);

    let step = with_native_state_mut(&self_val, WF_TP, |s: &mut ZipWriteFileState| {
        if s.closed {
            return Ok(None);
        }
        s.closed = true;
        let tail = s.compressor.flush()?;
        s.compress_size += tail.len() as u64;
        Ok(Some((
            s.zf.clone(),
            s.zinfo.clone(),
            s.zip64,
            s.crc,
            s.file_size,
            s.compress_size,
            tail,
        )))
    })?;

    let Some((zf, zinfo, zip64, crc, file_size, compress_size, tail)) = step else {
        return Ok(Value::none());
    };

    let finish_res: Result<()> = (|| {
        let fp = interp.get_attr(&zf, "fp")?;
        if !tail.is_empty() {
            method(interp, &fp, "write", &[Value::bytes(tail)])?;
        }
        set_attr(interp, &zinfo, "CRC", Value::int(i64::from(crc)))?;
        set_attr(interp, &zinfo, "file_size", u64_to_value(file_size))?;
        set_attr(interp, &zinfo, "compress_size", u64_to_value(compress_size))?;

        if !zip64 {
            if file_size > ZIP64_LIMIT as u64 {
                return Err(large_zip_file(
                    interp,
                    "File size too large, try using force_zip64",
                ));
            }
            if compress_size > ZIP64_LIMIT as u64 {
                return Err(large_zip_file(
                    interp,
                    "Compressed size too large, try using force_zip64",
                ));
            }
        }

        let flag_bits = get_attr_i64(interp, &zinfo, "flag_bits")? as u16;
        if flag_bits & MASK_USE_DATA_DESCRIPTOR != 0 {
            let mut dd = Vec::with_capacity(24);
            dd.extend_from_slice(&DD_SIGNATURE.to_le_bytes());
            dd.extend_from_slice(&crc.to_le_bytes());
            if zip64 {
                dd.extend_from_slice(&compress_size.to_le_bytes());
                dd.extend_from_slice(&file_size.to_le_bytes());
            } else {
                dd.extend_from_slice(&(compress_size as u32).to_le_bytes());
                dd.extend_from_slice(&(file_size as u32).to_le_bytes());
            }
            method(interp, &fp, "write", &[Value::bytes(dd)])?;
            let pos = method(interp, &fp, "tell", &[])?;
            set_attr(interp, &zf, "start_dir", pos)?;
        } else {
            let end_pos = method(interp, &fp, "tell", &[])?;
            set_attr(interp, &zf, "start_dir", end_pos.clone())?;
            let header_offset = interp.get_attr(&zinfo, "header_offset")?;
            method(interp, &fp, "seek", &[header_offset])?;
            let hdr = file_header_bytes(interp, &zinfo, Some(zip64))?;
            method(interp, &fp, "write", &[Value::bytes(hdr)])?;
            method(interp, &fp, "seek", &[end_pos])?;
        }

        let filelist = interp.get_attr(&zf, "filelist")?;
        method(interp, &filelist, "append", std::slice::from_ref(&zinfo))?;
        let name_to_info = interp.get_attr(&zf, "NameToInfo")?;
        let fname = interp.get_attr(&zinfo, "filename")?;
        method(interp, &name_to_info, "__setitem__", &[fname, zinfo])?;
        Ok(())
    })();

    let _ = set_attr(interp, &zf, "_writing", Value::bool_(false));
    finish_res?;
    Ok(Value::none())
}

pub(super) fn wf_enter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    with_native_state(&self_val, WF_TP, |s: &ZipWriteFileState| {
        if s.closed {
            return Err(io_closed_error());
        }
        Ok(())
    })?;
    Ok(self_val)
}

pub(super) fn wf_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WF_EXIT, args)?;
    let self_val = b.take_or_none(0);
    method(interp, &self_val, "close", &[])?;
    Ok(Value::bool_(false))
}
