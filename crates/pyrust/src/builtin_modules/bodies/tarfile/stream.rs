//! Streaming and member-extraction I/O classes (`_LowLevelFile`, `_Stream`,
//! `_StreamProxy`, `_FileInFile`, `ExFileObject`) matching CPython 3.12.3
//! `Lib/tarfile.py`.

use std::rc::Rc;

use crate::builtin_modules::bz2::support::{fill_view, writable_view};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::native_state::{
    set_native_state, with_native_state, with_native_state_mut,
};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::support::{
    BLOCKSIZE, builtin_exc_class, bytes_vec, call, call_kw, encode_str, fspath_to_str, getattr_opt,
    global, hasattr, int_i64, io_closed_error, method, optional_ssize, os_path_call,
    raise_mod_exc_msg, repr_of, ssize_of, str_text, swallow, truthy, try_except_classes,
    type_error, value_error,
};

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

// ---------------------------------------------------------------------------
// _LowLevelFile
// ---------------------------------------------------------------------------

const SIG_LLF_INIT: Sig = sig("_LowLevelFile.__init__", &["self", "name", "mode"], 0);
const SIG_LLF_CLOSE: Sig = sig("_LowLevelFile.close", &["self"], 0);
const SIG_LLF_READ: Sig = sig("_LowLevelFile.read", &["self", "size"], 0);
const SIG_LLF_WRITE: Sig = sig("_LowLevelFile.write", &["self", "s"], 0);

pub(super) fn llf_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_LLF_INIT, args)?;
    let this = b.take_or_none(0);
    let name = b.take_or_none(1);
    let mode_val = b.take_or_none(2);
    let mode_str = str_text(&mode_val).unwrap_or_default();

    let os = interp.load_module("os")?;
    let mut flags: i64 = match mode_str.as_str() {
        "r" => int_i64(&interp.get_attr(&os, "O_RDONLY")?).unwrap_or(0),
        "w" => {
            let w = int_i64(&interp.get_attr(&os, "O_WRONLY")?).unwrap_or(1);
            let c = int_i64(&interp.get_attr(&os, "O_CREAT")?).unwrap_or(0);
            let t = int_i64(&interp.get_attr(&os, "O_TRUNC")?).unwrap_or(0);
            w | c | t
        }
        _ => return Err(value_error("mode must be 'r' or 'w'")),
    };
    if let Some(ob) = getattr_opt(interp, &os, "O_BINARY")?
        && let Some(b_flag) = int_i64(&ob)
    {
        flags |= b_flag;
    }
    let fd = method(
        interp,
        &os,
        "open",
        &[name, Value::int(flags), Value::int(0o666)],
    )?;
    interp.assign_attr(this, "fd", fd)?;
    Ok(Value::none())
}

pub(super) fn llf_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_LLF_CLOSE, args)?;
    let this = b.take_or_none(0);
    let fd = interp.get_attr(&this, "fd")?;
    let os = interp.load_module("os")?;
    method(interp, &os, "close", &[fd])?;
    Ok(Value::none())
}

pub(super) fn llf_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_LLF_READ, args)?;
    let this = b.take_or_none(0);
    let size = b.take_or_none(1);
    let fd = interp.get_attr(&this, "fd")?;
    let os = interp.load_module("os")?;
    method(interp, &os, "read", &[fd, size])
}

pub(super) fn llf_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_LLF_WRITE, args)?;
    let this = b.take_or_none(0);
    let s = b.take_or_none(1);
    let fd = interp.get_attr(&this, "fd")?;
    let os = interp.load_module("os")?;
    method(interp, &os, "write", &[fd, s])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _StreamProxy
// ---------------------------------------------------------------------------

const SIG_SP_INIT: Sig = sig("_StreamProxy.__init__", &["self", "fileobj"], 0);
const SIG_SP_READ: Sig = sig("_StreamProxy.read", &["self", "size"], 0);
const SIG_SP_GETCOMPTYPE: Sig = sig("_StreamProxy.getcomptype", &["self"], 0);
const SIG_SP_CLOSE: Sig = sig("_StreamProxy.close", &["self"], 0);

pub(super) fn sp_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SP_INIT, args)?;
    let this = b.take_or_none(0);
    let fileobj = b.take_or_none(1);
    let buf = method(interp, &fileobj, "read", &[Value::int(BLOCKSIZE as i64)])?;
    interp.assign_attr(this.clone(), "fileobj", fileobj)?;
    interp.assign_attr(this.clone(), "buf", buf)?;
    interp.assign_attr(this, "_first_read", Value::bool_(true))?;
    Ok(Value::none())
}

pub(super) fn sp_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SP_READ, args)?;
    let this = b.take_or_none(0);
    let size = b.take_or_none(1);
    let first = interp.get_attr(&this, "_first_read")?;
    if truthy(interp, &first)? {
        interp.assign_attr(this.clone(), "_first_read", Value::bool_(false))?;
        return interp.get_attr(&this, "buf");
    }
    let fileobj = interp.get_attr(&this, "fileobj")?;
    method(interp, &fileobj, "read", &[size])
}

pub(super) fn sp_getcomptype(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SP_GETCOMPTYPE, args)?;
    let this = b.take_or_none(0);
    let buf_val = interp.get_attr(&this, "buf")?;
    let buf = bytes_vec(interp, &buf_val)?;
    let comptype = if buf.starts_with(b"\x1f\x8b\x08") {
        "gz"
    } else if buf.len() >= 10 && &buf[0..3] == b"BZh" && &buf[4..10] == b"1AY&SY" {
        "bz2"
    } else if buf.starts_with(b"\x5d\x00\x00\x80") || buf.starts_with(b"\xfd7zXZ") {
        "xz"
    } else {
        "tar"
    };
    Ok(Value::string(comptype))
}

pub(super) fn sp_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_SP_CLOSE, args)?;
    let this = b.take_or_none(0);
    let fileobj = interp.get_attr(&this, "fileobj")?;
    method(interp, &fileobj, "close", &[])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _Stream
// ---------------------------------------------------------------------------

const STREAM_TP_NAME: &str = "_Stream";

struct StreamNativeState {
    mode: String,
    comptype: String,
    fileobj: Value,
    extfileobj: bool,
    bufsize: usize,
    buf: Vec<u8>,
    dbuf: Vec<u8>,
    pos: i64,
    closed: bool,
    crc: u32,
    cmp: Option<Value>,
    exc_class: Option<Rc<std::cell::RefCell<crate::value::PyClass>>>,
}

const SIG_STREAM_INIT: Sig = sig(
    "_Stream.__init__",
    &[
        "self",
        "name",
        "mode",
        "comptype",
        "fileobj",
        "bufsize",
        "compresslevel",
    ],
    0,
);
const SIG_STREAM_WRITE: Sig = sig("_Stream.write", &["self", "s"], 0);
const SIG_STREAM_CLOSE: Sig = sig("_Stream.close", &["self"], 0);
const SIG_STREAM_TELL: Sig = sig("_Stream.tell", &["self"], 0);
const SIG_STREAM_SEEK: Sig = sig("_Stream.seek", &["self", "pos"], 1);
const SIG_STREAM_READ: Sig = sig("_Stream.read", &["self", "size"], 0);
const SIG_STREAM_SEEKABLE: Sig = sig("_Stream.seekable", &["self"], 0);
const SIG_STREAM_DEL: Sig = sig("_Stream.__del__", &["self"], 0);

fn stream_raw_read(
    interp: &mut Interpreter,
    st: &mut StreamNativeState,
    size: usize,
) -> Result<Vec<u8>> {
    while st.buf.len() < size {
        let chunk_val = method(
            interp,
            &st.fileobj,
            "read",
            &[Value::int(st.bufsize as i64)],
        )?;
        let chunk = bytes_vec(interp, &chunk_val)?;
        if chunk.is_empty() {
            break;
        }
        st.buf.extend_from_slice(&chunk);
    }
    let take = size.min(st.buf.len());
    let out = st.buf[..take].to_vec();
    st.buf.drain(..take);
    Ok(out)
}

fn stream_raw_write(
    interp: &mut Interpreter,
    st: &mut StreamNativeState,
    data: &[u8],
) -> Result<()> {
    st.buf.extend_from_slice(data);
    while st.buf.len() > st.bufsize {
        let chunk = st.buf[..st.bufsize].to_vec();
        st.buf.drain(..st.bufsize);
        method(interp, &st.fileobj, "write", &[Value::bytes(chunk)])?;
    }
    Ok(())
}

fn stream_init_write_gz(
    interp: &mut Interpreter,
    st: &mut StreamNativeState,
    name: &str,
    compresslevel: i64,
) -> Result<()> {
    let zlib = interp.load_module("zlib")?;
    let deflated = interp.get_attr(&zlib, "DEFLATED")?;
    let max_wbits = int_i64(&interp.get_attr(&zlib, "MAX_WBITS")?).unwrap_or(15);
    let def_mem_level = interp.get_attr(&zlib, "DEF_MEM_LEVEL")?;
    let cmp = method(
        interp,
        &zlib,
        "compressobj",
        &[
            Value::int(compresslevel),
            deflated,
            Value::int(-max_wbits),
            def_mem_level,
            Value::int(0),
        ],
    )?;
    st.cmp = Some(cmp);

    let time_mod = interp.load_module("time")?;
    let now_val = method(interp, &time_mod, "time", &[])?;
    let ts = match now_val.kind() {
        ValueKind::Float(f) => f as u32,
        ValueKind::Int(i) => i as u32,
        _ => 0,
    };
    let mut header = Vec::with_capacity(10);
    header.extend_from_slice(b"\x1f\x8b\x08\x08");
    header.extend_from_slice(&ts.to_le_bytes());
    header.extend_from_slice(b"\x02\xff");
    stream_raw_write(interp, st, &header)?;

    let mut fname = name.to_string();
    if fname.ends_with(".gz") {
        fname.truncate(fname.len() - 3);
    }
    let base_val = os_path_call(interp, "basename", &[Value::string(fname)])?;
    let mut encoded = encode_str(interp, &base_val, "iso-8859-1", "replace")?;
    encoded.push(0);
    stream_raw_write(interp, st, &encoded)?;
    Ok(())
}

fn stream_init_read_gz(interp: &mut Interpreter, st: &mut StreamNativeState) -> Result<()> {
    let zlib = interp.load_module("zlib")?;
    let max_wbits = int_i64(&interp.get_attr(&zlib, "MAX_WBITS")?).unwrap_or(15);
    let cmp = method(interp, &zlib, "decompressobj", &[Value::int(-max_wbits)])?;
    st.cmp = Some(cmp);
    st.dbuf.clear();

    let magic = stream_raw_read(interp, st, 2)?;
    if magic != b"\x1f\x8b" {
        return Err(raise_mod_exc_msg(interp, "ReadError", "not a gzip file"));
    }
    let cm = stream_raw_read(interp, st, 1)?;
    if cm != b"\x08" {
        return Err(raise_mod_exc_msg(
            interp,
            "CompressionError",
            "unsupported compression method",
        ));
    }
    let flag_b = stream_raw_read(interp, st, 1)?;
    if flag_b.is_empty() {
        return Err(raise_mod_exc_msg(interp, "ReadError", "not a gzip file"));
    }
    let flag = flag_b[0];
    let _ = stream_raw_read(interp, st, 6)?;

    if (flag & 4) != 0 {
        let xl = stream_raw_read(interp, st, 2)?;
        if xl.len() == 2 {
            let xlen = usize::from(xl[0]) + 256 * usize::from(xl[1]);
            let _ = stream_raw_read(interp, st, xlen)?;
        }
    }
    if (flag & 8) != 0 {
        loop {
            let s = stream_raw_read(interp, st, 1)?;
            if s.is_empty() || s[0] == 0 {
                break;
            }
        }
    }
    if (flag & 16) != 0 {
        loop {
            let s = stream_raw_read(interp, st, 1)?;
            if s.is_empty() || s[0] == 0 {
                break;
            }
        }
    }
    if (flag & 2) != 0 {
        let _ = stream_raw_read(interp, st, 2)?;
    }
    Ok(())
}

pub(super) fn stream_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STREAM_INIT, args)?;
    let this = b.take_or_none(0);
    let name_val = b.take_or_none(1);
    let mode_val = b.take_or_none(2);
    let comptype_val = b.take_or_none(3);
    let mut fileobj = b.take_or_none(4);
    let bufsize_val = b.take_or_none(5);
    let compresslevel_val = b.take_or_none(6);

    let mode = str_text(&mode_val).unwrap_or_default();
    let mut comptype = str_text(&comptype_val).unwrap_or_default();
    let bufsize = int_i64(&bufsize_val).unwrap_or(10240).max(1) as usize;
    let compresslevel = int_i64(&compresslevel_val).unwrap_or(9);

    let mut extfileobj = true;
    if fileobj.is_none() {
        let llf_cls = global("_LowLevelFile")?;
        fileobj = call(interp, llf_cls, &[name_val.clone(), mode_val.clone()])?;
        extfileobj = false;
    }

    if comptype == "*" {
        let proxy_cls = global("_StreamProxy")?;
        fileobj = call(interp, proxy_cls, &[fileobj])?;
        let ct_val = method(interp, &fileobj, "getcomptype", &[])?;
        comptype = str_text(&ct_val).unwrap_or_else(|| "tar".to_string());
    }

    let name_str = if name_val.is_none() {
        String::new()
    } else {
        fspath_to_str(interp, &name_val).unwrap_or_default()
    };

    let mut st = StreamNativeState {
        mode: mode.clone(),
        comptype: comptype.clone(),
        fileobj: fileobj.clone(),
        extfileobj,
        bufsize,
        buf: Vec::new(),
        dbuf: Vec::new(),
        pos: 0,
        closed: false,
        crc: 0,
        cmp: None,
        exc_class: None,
    };

    let init_res: Result<()> = (|| {
        match comptype.as_str() {
            "gz" => {
                let zlib = interp.load_module("zlib")?;
                if mode == "r" {
                    if let ValueKind::PyClass(cls) = interp.get_attr(&zlib, "error")?.kind() {
                        st.exc_class = Some(Rc::clone(cls));
                    }
                    stream_init_read_gz(interp, &mut st)?;
                } else {
                    stream_init_write_gz(interp, &mut st, &name_str, compresslevel)?;
                }
            }
            "bz2" => {
                let bz2 = interp.load_module("bz2")?;
                if mode == "r" {
                    let cls = interp.get_attr(&bz2, "BZ2Decompressor")?;
                    st.cmp = Some(call(interp, cls, &[])?);
                    st.exc_class = Some(builtin_exc_class("OSError")?);
                } else {
                    let cls = interp.get_attr(&bz2, "BZ2Compressor")?;
                    st.cmp = Some(call(interp, cls, &[Value::int(compresslevel)])?);
                }
            }
            "xz" => {
                let lzma = interp.load_module("lzma")?;
                if mode == "r" {
                    let cls = interp.get_attr(&lzma, "LZMADecompressor")?;
                    st.cmp = Some(call(interp, cls, &[])?);
                    if let ValueKind::PyClass(cls) = interp.get_attr(&lzma, "LZMAError")?.kind() {
                        st.exc_class = Some(Rc::clone(cls));
                    }
                } else {
                    let cls = interp.get_attr(&lzma, "LZMACompressor")?;
                    st.cmp = Some(call(interp, cls, &[])?);
                }
            }
            "tar" => {}
            other => {
                return Err(raise_mod_exc_msg(
                    interp,
                    "CompressionError",
                    format!("unknown compression type {other:?}"),
                ));
            }
        }
        Ok(())
    })();

    if let Err(err) = init_res {
        if !st.extfileobj {
            swallow(|| method(interp, &st.fileobj, "close", &[]));
        }
        st.closed = true;
        interp.assign_attr(this.clone(), "closed", Value::bool_(true))?;
        set_native_state(&this, st)?;
        return Err(err);
    }

    interp.assign_attr(this.clone(), "name", Value::string(name_str))?;
    interp.assign_attr(this.clone(), "mode", Value::string(mode))?;
    interp.assign_attr(this.clone(), "comptype", Value::string(comptype))?;
    interp.assign_attr(this.clone(), "fileobj", fileobj)?;
    interp.assign_attr(this.clone(), "bufsize", Value::int(bufsize as i64))?;
    interp.assign_attr(this.clone(), "pos", Value::int(0))?;
    interp.assign_attr(this.clone(), "closed", Value::bool_(false))?;
    set_native_state(&this, st)?;
    Ok(Value::none())
}

pub(super) fn stream_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STREAM_WRITE, args)?;
    let this = b.take_or_none(0);
    let s_val = b.take_or_none(1);
    let raw = bytes_vec(interp, &s_val)?;

    with_native_state_mut(&this, STREAM_TP_NAME, |st: &mut StreamNativeState| {
        if st.comptype == "gz" {
            st.crc = crate::builtin_modules::zlib::crc32_bytes(&raw, st.crc);
        }
        st.pos += raw.len() as i64;
        let to_write = if st.comptype != "tar" {
            let cmp = st.cmp.clone().unwrap();
            let comp_val = method(interp, &cmp, "compress", &[Value::bytes(raw)])?;
            bytes_vec(interp, &comp_val)?
        } else {
            raw
        };
        stream_raw_write(interp, st, &to_write)?;
        Ok(())
    })?;
    Ok(Value::none())
}

fn stream_close_inner(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let already = with_native_state(this, STREAM_TP_NAME, |st: &StreamNativeState| Ok(st.closed))?;
    if already {
        return Ok(());
    }
    let res = with_native_state_mut(this, STREAM_TP_NAME, |st: &mut StreamNativeState| {
        st.closed = true;
        let flush_res: Result<()> = (|| {
            if st.mode == "w"
                && st.comptype != "tar"
                && let Some(cmp) = st.cmp.clone()
            {
                let flushed = method(interp, &cmp, "flush", &[])?;
                st.buf.extend_from_slice(&bytes_vec(interp, &flushed)?);
            }
            if st.mode == "w" && !st.buf.is_empty() {
                let remaining = std::mem::take(&mut st.buf);
                method(interp, &st.fileobj, "write", &[Value::bytes(remaining)])?;
                if st.comptype == "gz" {
                    method(
                        interp,
                        &st.fileobj,
                        "write",
                        &[Value::bytes(st.crc.to_le_bytes().to_vec())],
                    )?;
                    let isize_u32 = (st.pos as u64 & 0xffff_ffff) as u32;
                    method(
                        interp,
                        &st.fileobj,
                        "write",
                        &[Value::bytes(isize_u32.to_le_bytes().to_vec())],
                    )?;
                }
            }
            Ok(())
        })();
        let close_res = if !st.extfileobj {
            method(interp, &st.fileobj, "close", &[]).map(|_| ())
        } else {
            Ok(())
        };
        flush_res?;
        close_res
    });
    interp.assign_attr(this.clone(), "closed", Value::bool_(true))?;
    res
}

pub(super) fn stream_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STREAM_CLOSE, args)?;
    let this = b.take_or_none(0);
    stream_close_inner(interp, &this)?;
    Ok(Value::none())
}

pub(super) fn stream_del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STREAM_DEL, args)?;
    let this = b.take_or_none(0);
    swallow(|| stream_close_inner(interp, &this));
    Ok(Value::none())
}

pub(super) fn stream_tell(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STREAM_TELL, args)?;
    let this = b.take_or_none(0);
    let pos = with_native_state(&this, STREAM_TP_NAME, |st: &StreamNativeState| Ok(st.pos))?;
    Ok(Value::int(pos))
}

fn stream_read_inner(
    interp: &mut Interpreter,
    st: &mut StreamNativeState,
    size: usize,
) -> Result<Vec<u8>> {
    if st.comptype == "tar" {
        let out = stream_raw_read(interp, st, size)?;
        st.pos += out.len() as i64;
        return Ok(out);
    }
    let cmp = st.cmp.clone().unwrap();
    let exc_classes: Vec<_> = st.exc_class.clone().into_iter().collect();
    while st.dbuf.len() < size {
        let chunk = if !st.buf.is_empty() {
            std::mem::take(&mut st.buf)
        } else {
            let chunk_val = method(
                interp,
                &st.fileobj,
                "read",
                &[Value::int(st.bufsize as i64)],
            )?;
            let data = bytes_vec(interp, &chunk_val)?;
            if data.is_empty() {
                break;
            }
            data
        };
        let dec_res = try_except_classes(interp, &exc_classes, |interp| {
            method(interp, &cmp, "decompress", &[Value::bytes(chunk)])
        })?;
        let dec_val = match dec_res {
            Ok(v) => v,
            Err(_) => {
                return Err(raise_mod_exc_msg(
                    interp,
                    "ReadError",
                    "invalid compressed data",
                ));
            }
        };
        let dec = bytes_vec(interp, &dec_val)?;
        st.dbuf.extend_from_slice(&dec);
    }
    let take = size.min(st.dbuf.len());
    let out = st.dbuf[..take].to_vec();
    st.dbuf.drain(..take);
    st.pos += out.len() as i64;
    Ok(out)
}

pub(super) fn stream_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STREAM_READ, args)?;
    let this = b.take_or_none(0);
    let size_val = b.take_or_none(1);
    let size = ssize_of(interp, &size_val)?;
    if size < 0 {
        return Err(value_error("size must be non-negative"));
    }
    let out = with_native_state_mut(&this, STREAM_TP_NAME, |st: &mut StreamNativeState| {
        stream_read_inner(interp, st, size as usize)
    })?;
    Ok(Value::bytes(out))
}

pub(super) fn stream_seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_STREAM_SEEK, args)?;
    let this = b.take_or_none(0);
    let pos_val = b.take_or(1, || Value::int(0));
    let target = int_i64(&pos_val).ok_or_else(|| type_error("seek position must be int"))?;
    let new_pos = with_native_state_mut(&this, STREAM_TP_NAME, |st: &mut StreamNativeState| {
        if target < st.pos {
            return Err(raise_mod_exc_msg(
                interp,
                "StreamError",
                "seeking backwards is not allowed",
            ));
        }
        let mut remaining = (target - st.pos) as usize;
        let bsize = st.bufsize;
        while remaining > 0 {
            let chunk = remaining.min(bsize);
            let got = stream_read_inner(interp, st, chunk)?;
            if got.is_empty() {
                break;
            }
            remaining -= got.len();
        }
        Ok(st.pos)
    })?;
    Ok(Value::int(new_pos))
}

pub(super) fn stream_seekable(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_STREAM_SEEKABLE, args)?;
    let _this = b.take_or_none(0);
    Ok(Value::bool_(false))
}

// ---------------------------------------------------------------------------
// _FileInFile
// ---------------------------------------------------------------------------

const FILEINFILE_TP_NAME: &str = "_FileInFile";

#[derive(Clone)]
struct MapEntry {
    has_data: bool,
    start: i64,
    stop: i64,
    real_offset: i64,
}

struct FileInFileState {
    fileobj: Value,
    size: i64,
    position: i64,
    closed: bool,
    map: Vec<MapEntry>,
    map_index: usize,
}

const SIG_FIF_INIT: Sig = sig(
    "_FileInFile.__init__",
    &["self", "fileobj", "offset", "size", "name", "blockinfo"],
    1,
);
const SIG_FIF_NOARG: Sig = sig("_FileInFile.method", &["self"], 0);
const SIG_FIF_SEEK: Sig = sig("_FileInFile.seek", &["self", "position", "whence"], 1);
const SIG_FIF_READ: Sig = sig("_FileInFile.read", &["self", "size"], 1);
const SIG_FIF_READINTO: Sig = sig("_FileInFile.readinto", &["self", "b"], 0);

fn build_fif_state(
    interp: &mut Interpreter,
    fileobj: Value,
    offset: i64,
    size: i64,
    blockinfo: &Value,
) -> Result<FileInFileState> {
    let mut blocks: Vec<(i64, i64)> = Vec::new();
    if blockinfo.is_none() {
        blocks.push((0, size));
    } else {
        let mut iter = crate::interpreter::ConsumerIterator::new(interp, blockinfo)?;
        while let Some(item) = iter.next(interp)? {
            let mut inner = crate::interpreter::ConsumerIterator::new(interp, &item)?;
            let off = inner.next(interp)?.and_then(|v| int_i64(&v)).unwrap_or(0);
            let sz = inner.next(interp)?.and_then(|v| int_i64(&v)).unwrap_or(0);
            blocks.push((off, sz));
        }
    }

    let mut map = Vec::new();
    let mut lastpos: i64 = 0;
    let mut realpos: i64 = offset;
    for (boff, bsize) in blocks {
        if boff > lastpos {
            map.push(MapEntry {
                has_data: false,
                start: lastpos,
                stop: boff,
                real_offset: 0,
            });
        }
        map.push(MapEntry {
            has_data: true,
            start: boff,
            stop: boff + bsize,
            real_offset: realpos,
        });
        realpos += bsize;
        lastpos = boff + bsize;
    }
    if lastpos < size {
        map.push(MapEntry {
            has_data: false,
            start: lastpos,
            stop: size,
            real_offset: 0,
        });
    }
    Ok(FileInFileState {
        fileobj,
        size,
        position: 0,
        closed: false,
        map,
        map_index: 0,
    })
}

fn fif_read_bytes(
    interp: &mut Interpreter,
    st: &mut FileInFileState,
    req_size: Option<i64>,
) -> Result<Vec<u8>> {
    let remaining = (st.size - st.position).max(0);
    let mut size = match req_size {
        None => remaining,
        Some(n) if n < 0 => remaining,
        Some(n) => n.min(remaining),
    };
    let mut buf = Vec::with_capacity(size.min(65536) as usize);
    while size > 0 {
        if st.map.is_empty() {
            break;
        }
        let mut found = false;
        for _ in 0..st.map.len() {
            let entry = &st.map[st.map_index];
            if entry.start <= st.position && st.position < entry.stop {
                found = true;
                break;
            }
            st.map_index += 1;
            if st.map_index == st.map.len() {
                st.map_index = 0;
            }
        }
        if !found {
            break;
        }
        let entry = st.map[st.map_index].clone();
        let length = size.min(entry.stop - st.position);
        if entry.has_data {
            let seek_pos = entry.real_offset + (st.position - entry.start);
            method(interp, &st.fileobj, "seek", &[Value::int(seek_pos)])?;
            let chunk_val = method(interp, &st.fileobj, "read", &[Value::int(length)])?;
            let chunk = bytes_vec(interp, &chunk_val)?;
            if chunk.len() as i64 != length {
                return Err(raise_mod_exc_msg(
                    interp,
                    "ReadError",
                    "unexpected end of data",
                ));
            }
            buf.extend_from_slice(&chunk);
        } else {
            buf.resize(buf.len() + length as usize, 0);
        }
        size -= length;
        st.position += length;
    }
    Ok(buf)
}

fn fif_seek_pos(st: &mut FileInFileState, position: i64, whence: i64) -> Result<i64> {
    match whence {
        0 => {
            st.position = position.clamp(0, st.size);
        }
        1 => {
            st.position = (st.position + position).clamp(0, st.size);
        }
        2 => {
            st.position = (st.size + position).clamp(0, st.size);
        }
        _ => return Err(value_error("Invalid argument")),
    }
    Ok(st.position)
}

pub(super) fn fif_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIF_INIT, args)?;
    let this = b.take_or_none(0);
    let fileobj = b.take_or_none(1);
    let offset = int_i64(&b.take_or_none(2)).unwrap_or(0);
    let size = int_i64(&b.take_or_none(3)).unwrap_or(0);
    let name = b.take_or_none(4);
    let blockinfo = b.take_or_none(5);

    let st = build_fif_state(interp, fileobj.clone(), offset, size, &blockinfo)?;
    interp.assign_attr(this.clone(), "fileobj", fileobj)?;
    interp.assign_attr(this.clone(), "offset", Value::int(offset))?;
    interp.assign_attr(this.clone(), "size", Value::int(size))?;
    interp.assign_attr(this.clone(), "position", Value::int(0))?;
    interp.assign_attr(this.clone(), "name", name)?;
    interp.assign_attr(this.clone(), "closed", Value::bool_(false))?;
    set_native_state(&this, st)?;
    Ok(Value::none())
}

pub(super) fn fif_flush(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIF_NOARG, args)?;
    let _this = b.take_or_none(0);
    Ok(Value::none())
}

pub(super) fn fif_readable(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIF_NOARG, args)?;
    let _this = b.take_or_none(0);
    Ok(Value::bool_(true))
}

pub(super) fn fif_writable(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIF_NOARG, args)?;
    let _this = b.take_or_none(0);
    Ok(Value::bool_(false))
}

pub(super) fn fif_seekable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIF_NOARG, args)?;
    let this = b.take_or_none(0);
    let fileobj = with_native_state(&this, FILEINFILE_TP_NAME, |st: &FileInFileState| {
        Ok(st.fileobj.clone())
    })?;
    if hasattr(interp, &fileobj, "seekable")? {
        method(interp, &fileobj, "seekable", &[])
    } else {
        Ok(Value::bool_(false))
    }
}

pub(super) fn fif_tell(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIF_NOARG, args)?;
    let this = b.take_or_none(0);
    let pos = with_native_state(&this, FILEINFILE_TP_NAME, |st: &FileInFileState| {
        Ok(st.position)
    })?;
    Ok(Value::int(pos))
}

pub(super) fn fif_seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIF_SEEK, args)?;
    let this = b.take_or_none(0);
    let position = ssize_of(interp, &b.take_or_none(1))?;
    let whence = int_i64(&b.take_or(2, || Value::int(0))).unwrap_or(-1);
    let pos = with_native_state_mut(&this, FILEINFILE_TP_NAME, |st: &mut FileInFileState| {
        fif_seek_pos(st, position, whence)
    })?;
    interp.assign_attr(this, "position", Value::int(pos))?;
    Ok(Value::int(pos))
}

pub(super) fn fif_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIF_READ, args)?;
    let this = b.take_or_none(0);
    let size_val = b.take_or_none(1);
    let req = if size_val.is_none() {
        None
    } else {
        Some(ssize_of(interp, &size_val)?)
    };
    let (data, pos) =
        with_native_state_mut(&this, FILEINFILE_TP_NAME, |st: &mut FileInFileState| {
            let data = fif_read_bytes(interp, st, req)?;
            Ok((data, st.position))
        })?;
    interp.assign_attr(this, "position", Value::int(pos))?;
    Ok(Value::bytes(data))
}

pub(super) fn fif_readinto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIF_READINTO, args)?;
    let this = b.take_or_none(0);
    let target = b.take_or_none(1);
    let (view, cap) = writable_view(interp, &target, "readinto")?;
    let (data, pos) =
        with_native_state_mut(&this, FILEINFILE_TP_NAME, |st: &mut FileInFileState| {
            let data = fif_read_bytes(interp, st, Some(cap as i64))?;
            Ok((data, st.position))
        })?;
    interp.assign_attr(this, "position", Value::int(pos))?;
    let n = data.len() as i64;
    fill_view(interp, &view, data)?;
    Ok(Value::int(n))
}

pub(super) fn fif_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FIF_NOARG, args)?;
    let this = b.take_or_none(0);
    with_native_state_mut(&this, FILEINFILE_TP_NAME, |st: &mut FileInFileState| {
        st.closed = true;
        Ok(())
    })?;
    interp.assign_attr(this, "closed", Value::bool_(true))?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// ExFileObject (BufferedReader-compatible reader over _FileInFile)
// ---------------------------------------------------------------------------

const EXFILE_TP_NAME: &str = "ExFileObject";
const EXFILE_BUF_SIZE: usize = 8192;

struct ExFileState {
    raw: FileInFileState,
    raw_obj: Value,
    buf: Vec<u8>,
    buf_pos: usize,
    closed: bool,
}

impl ExFileState {
    fn logical_pos(&self) -> i64 {
        self.raw.position - (self.buf.len() - self.buf_pos) as i64
    }

    fn clear_buf(&mut self) {
        self.buf.clear();
        self.buf_pos = 0;
    }

    fn fill_buf(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.buf_pos < self.buf.len() {
            return Ok(());
        }
        self.buf = fif_read_bytes(interp, &mut self.raw, Some(EXFILE_BUF_SIZE as i64))?;
        self.buf_pos = 0;
        Ok(())
    }

    fn read_n(&mut self, interp: &mut Interpreter, size: i64) -> Result<Vec<u8>> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let buffered = self.buf.len() - self.buf_pos;
        if size < 0 {
            if buffered > 0 {
                out.extend_from_slice(&self.buf[self.buf_pos..]);
                self.clear_buf();
            }
            let rest = fif_read_bytes(interp, &mut self.raw, None)?;
            out.extend_from_slice(&rest);
            return Ok(out);
        }
        let want = size as usize;
        if buffered >= want {
            out.extend_from_slice(&self.buf[self.buf_pos..self.buf_pos + want]);
            self.buf_pos += want;
            return Ok(out);
        }
        if buffered > 0 {
            out.extend_from_slice(&self.buf[self.buf_pos..]);
            self.clear_buf();
        }
        let rem = want - out.len();
        if rem >= EXFILE_BUF_SIZE {
            let direct = fif_read_bytes(interp, &mut self.raw, Some(rem as i64))?;
            out.extend_from_slice(&direct);
        } else {
            self.fill_buf(interp)?;
            let take = rem.min(self.buf.len() - self.buf_pos);
            out.extend_from_slice(&self.buf[self.buf_pos..self.buf_pos + take]);
            self.buf_pos += take;
        }
        Ok(out)
    }

    fn read1_n(&mut self, interp: &mut Interpreter, size: i64) -> Result<Vec<u8>> {
        if size == 0 {
            return Ok(Vec::new());
        }
        if self.buf_pos == self.buf.len() {
            self.fill_buf(interp)?;
        }
        let avail = self.buf.len() - self.buf_pos;
        let take = if size < 0 {
            avail
        } else {
            avail.min(size as usize)
        };
        let out = self.buf[self.buf_pos..self.buf_pos + take].to_vec();
        self.buf_pos += take;
        Ok(out)
    }

    fn readline_n(&mut self, interp: &mut Interpreter, limit: i64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let max_len = if limit < 0 {
            None
        } else {
            Some(limit as usize)
        };
        if max_len == Some(0) {
            return Ok(out);
        }
        loop {
            if self.buf_pos == self.buf.len() {
                self.fill_buf(interp)?;
                if self.buf.is_empty() {
                    break;
                }
            }
            let slice = &self.buf[self.buf_pos..];
            let rem_limit = max_len.map(|m| m.saturating_sub(out.len()));
            let scan = match rem_limit {
                Some(r) => &slice[..slice.len().min(r)],
                None => slice,
            };
            if let Some(nl) = scan.iter().position(|&b| b == b'\n') {
                out.extend_from_slice(&scan[..=nl]);
                self.buf_pos += nl + 1;
                break;
            }
            out.extend_from_slice(scan);
            self.buf_pos += scan.len();
            if let Some(m) = max_len
                && out.len() >= m
            {
                break;
            }
        }
        Ok(out)
    }
}

const SIG_EX_INIT: Sig = sig("ExFileObject.__init__", &["self", "tarfile", "tarinfo"], 0);
const SIG_EX_NOARG: Sig = sig("ExFileObject.method", &["self"], 0);
const SIG_EX_READ: Sig = sig("ExFileObject.read", &["self", "size"], 1);
const SIG_EX_READ1: Sig = sig("ExFileObject.read1", &["self", "size"], 1);
const SIG_EX_PEEK: Sig = sig("ExFileObject.peek", &["self", "size"], 1);
const SIG_EX_READLINE: Sig = sig("ExFileObject.readline", &["self", "size"], 1);
const SIG_EX_READLINES: Sig = sig("ExFileObject.readlines", &["self", "hint"], 1);
const SIG_EX_READINTO: Sig = sig("ExFileObject.readinto", &["self", "b"], 0);
const SIG_EX_SEEK: Sig = sig("ExFileObject.seek", &["self", "offset", "whence"], 1);
const SIG_EX_EXIT: Sig = sig(
    "ExFileObject.__exit__",
    &["self", "exc_type", "exc_val", "exc_tb"],
    0,
);

pub(super) fn exfile_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_INIT, args)?;
    let this = b.take_or_none(0);
    let tarfile = b.take_or_none(1);
    let tarinfo = b.take_or_none(2);

    let fileobj = interp.get_attr(&tarfile, "fileobj")?;
    let offset_data = int_i64(&interp.get_attr(&tarinfo, "offset_data")?).unwrap_or(0);
    let size = int_i64(&interp.get_attr(&tarinfo, "size")?).unwrap_or(0);
    let name = interp.get_attr(&tarinfo, "name")?;
    let sparse = getattr_opt(interp, &tarinfo, "sparse")?.unwrap_or_else(Value::none);

    let raw = build_fif_state(interp, fileobj.clone(), offset_data, size, &sparse)?;
    let tf_mod = interp.load_module("tarfile")?;
    let fif_cls = interp.get_attr(&tf_mod, "_FileInFile")?;
    let raw_obj = call(
        interp,
        fif_cls,
        &[
            fileobj,
            Value::int(offset_data),
            Value::int(size),
            name,
            sparse,
        ],
    )?;
    set_native_state(
        &this,
        ExFileState {
            raw,
            raw_obj,
            buf: Vec::new(),
            buf_pos: 0,
            closed: false,
        },
    )?;
    Ok(Value::none())
}

pub(super) fn exfile_raw(this: &Value) -> Result<Value> {
    with_native_state(this, EXFILE_TP_NAME, |st: &ExFileState| {
        Ok(st.raw_obj.clone())
    })
}

pub(super) fn exfile_name(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let raw_obj = exfile_raw(this)?;
    interp.get_attr(&raw_obj, "name")
}

pub(super) fn exfile_mode(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let raw_obj = exfile_raw(this)?;
    interp.get_attr(&raw_obj, "mode")
}

pub(super) fn exfile_closed(this: &Value) -> Result<Value> {
    let closed = with_native_state(this, EXFILE_TP_NAME, |st: &ExFileState| Ok(st.closed))?;
    Ok(Value::bool_(closed))
}

pub(super) fn exfile_close(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_NOARG, args)?;
    let this = b.take_or_none(0);
    with_native_state_mut(&this, EXFILE_TP_NAME, |st: &mut ExFileState| {
        st.closed = true;
        st.raw.closed = true;
        st.clear_buf();
        Ok(())
    })?;
    Ok(Value::none())
}

pub(super) fn exfile_flush(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_NOARG, args)?;
    let this = b.take_or_none(0);
    with_native_state(&this, EXFILE_TP_NAME, |st: &ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        Ok(())
    })?;
    Ok(Value::none())
}

pub(super) fn exfile_readable(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_EX_NOARG, args)?;
    let this = b.take_or_none(0);
    with_native_state(&this, EXFILE_TP_NAME, |st: &ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        Ok(())
    })?;
    Ok(Value::bool_(true))
}

pub(super) fn exfile_writable(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_EX_NOARG, args)?;
    let this = b.take_or_none(0);
    with_native_state(&this, EXFILE_TP_NAME, |st: &ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        Ok(())
    })?;
    Ok(Value::bool_(false))
}

pub(super) fn exfile_seekable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_NOARG, args)?;
    let this = b.take_or_none(0);
    let fileobj = with_native_state(&this, EXFILE_TP_NAME, |st: &ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        Ok(st.raw.fileobj.clone())
    })?;
    if hasattr(interp, &fileobj, "seekable")? {
        method(interp, &fileobj, "seekable", &[])
    } else {
        Ok(Value::bool_(false))
    }
}

pub(super) fn exfile_tell(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_NOARG, args)?;
    let this = b.take_or_none(0);
    let pos = with_native_state(&this, EXFILE_TP_NAME, |st: &ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        Ok(st.logical_pos())
    })?;
    Ok(Value::int(pos))
}

pub(super) fn exfile_seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_SEEK, args)?;
    let this = b.take_or_none(0);
    let offset = ssize_of(interp, &b.take_or_none(1))?;
    let whence = int_i64(&b.take_or(2, || Value::int(0))).unwrap_or(-1);
    let pos = with_native_state_mut(&this, EXFILE_TP_NAME, |st: &mut ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        let logical = st.logical_pos();
        st.clear_buf();
        st.raw.position = logical;
        fif_seek_pos(&mut st.raw, offset, whence)
    })?;
    Ok(Value::int(pos))
}

pub(super) fn exfile_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_READ, args)?;
    let this = b.take_or_none(0);
    let size = optional_ssize(interp, &b.take_or(1, || Value::int(-1)))?;
    let data = with_native_state_mut(&this, EXFILE_TP_NAME, |st: &mut ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        st.read_n(interp, size)
    })?;
    Ok(Value::bytes(data))
}

pub(super) fn exfile_read1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_READ1, args)?;
    let this = b.take_or_none(0);
    let size = optional_ssize(interp, &b.take_or(1, || Value::int(-1)))?;
    let data = with_native_state_mut(&this, EXFILE_TP_NAME, |st: &mut ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        st.read1_n(interp, size)
    })?;
    Ok(Value::bytes(data))
}

pub(super) fn exfile_peek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_PEEK, args)?;
    let this = b.take_or_none(0);
    let _size = ssize_of(interp, &b.take_or(1, || Value::int(0)))?;
    let data = with_native_state_mut(&this, EXFILE_TP_NAME, |st: &mut ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        if st.buf_pos == st.buf.len() {
            st.fill_buf(interp)?;
        }
        Ok(st.buf[st.buf_pos..].to_vec())
    })?;
    Ok(Value::bytes(data))
}

pub(super) fn exfile_readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_READLINE, args)?;
    let this = b.take_or_none(0);
    let limit = optional_ssize(interp, &b.take_or(1, || Value::int(-1)))?;
    let line = with_native_state_mut(&this, EXFILE_TP_NAME, |st: &mut ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        st.readline_n(interp, limit)
    })?;
    Ok(Value::bytes(line))
}

pub(super) fn exfile_readlines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_EX_READLINES, args)?;
    let this = b.take_or_none(0);
    let hint = optional_ssize(interp, &b.take_or(1, || Value::int(-1)))?;
    let mut lines = Vec::new();
    let mut total: i64 = 0;
    loop {
        let line = with_native_state_mut(&this, EXFILE_TP_NAME, |st: &mut ExFileState| {
            if st.closed {
                return Err(io_closed_error());
            }
            st.readline_n(interp, -1)
        })?;
        if line.is_empty() {
            break;
        }
        total += line.len() as i64;
        lines.push(Value::bytes(line));
        if hint > 0 && total >= hint {
            break;
        }
    }
    Ok(Value::list(lines))
}

pub(super) fn exfile_readinto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_READINTO, args)?;
    let this = b.take_or_none(0);
    let target = b.take_or_none(1);
    let (view, cap) = writable_view(interp, &target, "readinto")?;
    let data = with_native_state_mut(&this, EXFILE_TP_NAME, |st: &mut ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        st.read_n(interp, cap as i64)
    })?;
    let n = data.len() as i64;
    fill_view(interp, &view, data)?;
    Ok(Value::int(n))
}

pub(super) fn exfile_readinto1(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_EX_READINTO, args)?;
    let this = b.take_or_none(0);
    let target = b.take_or_none(1);
    let (view, cap) = writable_view(interp, &target, "readinto1")?;
    let data = with_native_state_mut(&this, EXFILE_TP_NAME, |st: &mut ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        st.read1_n(interp, cap as i64)
    })?;
    let n = data.len() as i64;
    fill_view(interp, &view, data)?;
    Ok(Value::int(n))
}

pub(super) fn exfile_enter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_NOARG, args)?;
    let this = b.take_or_none(0);
    with_native_state(&this, EXFILE_TP_NAME, |st: &ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        Ok(())
    })?;
    Ok(this)
}

pub(super) fn exfile_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_EXIT, args)?;
    let this = b.take_or_none(0);
    method(interp, &this, "close", &[])?;
    Ok(Value::none())
}

pub(super) fn exfile_iter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_NOARG, args)?;
    let this = b.take_or_none(0);
    with_native_state(&this, EXFILE_TP_NAME, |st: &ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        Ok(())
    })?;
    Ok(this)
}

pub(super) fn exfile_next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_NOARG, args)?;
    let this = b.take_or_none(0);
    let line = with_native_state_mut(&this, EXFILE_TP_NAME, |st: &mut ExFileState| {
        if st.closed {
            return Err(io_closed_error());
        }
        st.readline_n(interp, -1)
    })?;
    if line.is_empty() {
        return Err(crate::error::PyError::named("StopIteration", String::new()));
    }
    Ok(Value::bytes(line))
}

pub(super) fn exfile_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_EX_NOARG, args)?;
    let this = b.take_or_none(0);
    let name = getattr_opt(interp, &this, "name")?.unwrap_or_else(Value::none);
    let name_repr = repr_of(interp, &name)?;
    Ok(Value::string(format!("<ExFileObject name={name_repr}>")))
}

/// Silence unused import warnings for `call_kw` if not used here.
#[allow(dead_code)]
fn _keep_imports() {
    let _ = call_kw;
}
