//! Native compression & decompression engines for ZIP_STORED, ZIP_DEFLATED,
//! ZIP_BZIP2, and ZIP_LZMA, plus Python-visible `LZMACompressor`,
//! `LZMADecompressor`, `_check_compression`, `_get_compressor`, and
//! `_get_decompressor`.

use crate::builtin_modules::_bz2;
use crate::builtin_modules::_lzma::{
    self, CHECK_NONE, CompressorState as LzmaCompState, DecoderConfig,
    DecompressorState as LzmaDecompState, FORMAT_RAW,
    filters::{Filter, LzmaOpts, MF_BT4, MODE_NORMAL, PRESET_DEFAULT, encode_properties},
};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
use crate::builtin_modules::zlib::{RawDeflater, ZlibDecompressor};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    ZIP_BZIP2, ZIP_DEFLATED, ZIP_LZMA, ZIP_STORED, bad_zip_file, bytes_like, call, global, int_i64,
    not_implemented_error, set_attr, type_error, value_error,
};

// ---------------------------------------------------------------------------
// Native ZIP method 14 (LZMA) compressor & decompressor
// ---------------------------------------------------------------------------

pub(super) struct ZipLzmaCompressor {
    inner: Option<LzmaCompState>,
}

impl ZipLzmaCompressor {
    pub(super) fn new() -> Self {
        Self { inner: None }
    }

    fn init_inner(&mut self) -> Result<Vec<u8>> {
        let opts = LzmaOpts::from_preset(PRESET_DEFAULT)
            .ok_or_else(|| value_error("Invalid LZMA preset"))?;
        let filter = Filter::Lzma1(opts);
        let props = encode_properties(&filter).map_err(|ret| _lzma::lzma_error(ret.message()))?;
        let comp = LzmaCompState::new(FORMAT_RAW, CHECK_NONE, None, Some(vec![filter]))?;
        self.inner = Some(comp);
        let mut hdr = Vec::with_capacity(4 + props.len());
        hdr.push(9); // LZMA SDK major version
        hdr.push(4); // LZMA SDK minor version
        hdr.extend_from_slice(&(props.len() as u16).to_le_bytes());
        hdr.extend_from_slice(&props);
        Ok(hdr)
    }

    pub(super) fn compress(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        if let Some(c) = &mut self.inner {
            c.compress(data)
        } else {
            let mut out = self.init_inner()?;
            let c = self.inner.as_mut().expect("just initialised");
            out.extend_from_slice(&c.compress(data)?);
            Ok(out)
        }
    }

    pub(super) fn flush(&mut self) -> Result<Vec<u8>> {
        if let Some(c) = &mut self.inner {
            c.flush()
        } else {
            let mut out = self.init_inner()?;
            let c = self.inner.as_mut().expect("just initialised");
            out.extend_from_slice(&c.flush()?);
            Ok(out)
        }
    }
}

fn decode_lzma1_props(props: &[u8]) -> Result<Filter> {
    if props.len() != 5 {
        return Err(_lzma::lzma_error("Invalid or unsupported options"));
    }
    let byte = props[0];
    if byte > (4 * 5 + 4) * 9 + 8 {
        return Err(_lzma::lzma_error("Invalid or unsupported options"));
    }
    let pb = u32::from(byte / 45);
    let rest = byte - (pb as u8) * 45;
    let lp = u32::from(rest / 9);
    let lc = u32::from(rest - (lp as u8) * 9);
    if lc + lp > 4 {
        return Err(_lzma::lzma_error("Invalid or unsupported options"));
    }
    let dict_size = u32::from_le_bytes([props[1], props[2], props[3], props[4]]);
    Ok(Filter::Lzma1(LzmaOpts {
        dict_size,
        lc,
        lp,
        pb,
        mode: MODE_NORMAL,
        nice_len: 64,
        mf: MF_BT4,
        depth: 0,
    }))
}

pub(super) struct ZipLzmaDecompressor {
    inner: Option<LzmaDecompState>,
    unconsumed: Vec<u8>,
    pub(super) eof: bool,
    pub(super) needs_input: bool,
}

impl ZipLzmaDecompressor {
    pub(super) fn new() -> Self {
        Self {
            inner: None,
            unconsumed: Vec::new(),
            eof: false,
            needs_input: true,
        }
    }

    pub(super) fn decompress(&mut self, data: &[u8], max_length: i64) -> Result<Vec<u8>> {
        let mut feed: &[u8] = data;
        let owned_rest: Vec<u8>;
        if self.inner.is_none() {
            self.unconsumed.extend_from_slice(data);
            if self.unconsumed.len() <= 4 {
                self.needs_input = true;
                return Ok(Vec::new());
            }
            let psize = u16::from_le_bytes([self.unconsumed[2], self.unconsumed[3]]) as usize;
            if self.unconsumed.len() <= 4 + psize {
                self.needs_input = true;
                return Ok(Vec::new());
            }
            let filter = decode_lzma1_props(&self.unconsumed[4..4 + psize])?;
            let config = DecoderConfig {
                format: FORMAT_RAW,
                memlimit: None,
                filters: Some(vec![filter]),
            };
            let decomp = LzmaDecompState::new(config)?;
            self.inner = Some(decomp);
            owned_rest = self.unconsumed.split_off(4 + psize);
            self.unconsumed.clear();
            feed = &owned_rest;
        }
        let decomp = self.inner.as_mut().expect("initialised");
        let res = decomp.decompress(feed, max_length)?;
        self.eof = decomp.eof();
        self.needs_input = decomp.needs_input();
        Ok(res)
    }
}

// ---------------------------------------------------------------------------
// Unified native streaming engines for ZipExtFile & _ZipWriteFile
// ---------------------------------------------------------------------------

pub(super) enum ZipCompressor {
    Stored,
    Deflated(RawDeflater),
    Bzip2(_bz2::CompressorState),
    Lzma(ZipLzmaCompressor),
}

impl ZipCompressor {
    pub(super) fn new(compress_type: i64, compresslevel: Option<i64>) -> Result<Self> {
        match compress_type {
            ZIP_STORED => Ok(Self::Stored),
            ZIP_DEFLATED => {
                let level = match compresslevel {
                    None => -1_i32,
                    Some(lvl) => i32::try_from(lvl)
                        .map_err(|_| value_error("Invalid initialization option"))?,
                };
                let def = RawDeflater::new(level)
                    .map_err(|_| value_error("Invalid initialization option"))?;
                Ok(Self::Deflated(def))
            }
            ZIP_BZIP2 => {
                let level = compresslevel.unwrap_or(9);
                let comp = _bz2::CompressorState::new(level)?;
                Ok(Self::Bzip2(comp))
            }
            ZIP_LZMA => Ok(Self::Lzma(ZipLzmaCompressor::new())),
            _ => Err(not_implemented_error(
                "That compression method is not supported",
            )),
        }
    }

    pub(super) fn compress(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        match self {
            Self::Stored => Ok(data.to_vec()),
            Self::Deflated(d) => d.compress(data).map_err(value_error),
            Self::Bzip2(c) => c.compress(data),
            Self::Lzma(c) => c.compress(data),
        }
    }

    pub(super) fn flush(&mut self) -> Result<Vec<u8>> {
        match self {
            Self::Stored => Ok(Vec::new()),
            Self::Deflated(d) => d.flush().map_err(value_error),
            Self::Bzip2(c) => c.flush(),
            Self::Lzma(c) => c.flush(),
        }
    }
}

pub(super) enum ZipDecompressor {
    Stored,
    Deflated(Box<ZlibDecompressor>),
    Bzip2(_bz2::DecompressorState),
    Lzma(ZipLzmaDecompressor),
}

impl ZipDecompressor {
    pub(super) fn new(compress_type: i64) -> Result<Self> {
        match compress_type {
            ZIP_STORED => Ok(Self::Stored),
            ZIP_DEFLATED => {
                let inf = ZlibDecompressor::new(-15).map_err(value_error)?;
                Ok(Self::Deflated(Box::new(inf)))
            }
            ZIP_BZIP2 => Ok(Self::Bzip2(_bz2::DecompressorState::new())),
            ZIP_LZMA => Ok(Self::Lzma(ZipLzmaDecompressor::new())),
            _ => Err(not_implemented_error(
                "That compression method is not supported",
            )),
        }
    }

    pub(super) fn eof(&self) -> bool {
        match self {
            Self::Stored => false,
            Self::Deflated(d) => d.eof(),
            Self::Bzip2(d) => d.eof(),
            Self::Lzma(d) => d.eof,
        }
    }

    pub(super) fn needs_input(&self) -> bool {
        match self {
            Self::Stored => true,
            Self::Deflated(d) => d.needs_input(),
            Self::Bzip2(d) => d.needs_input(),
            Self::Lzma(d) => d.needs_input,
        }
    }

    pub(super) fn decompress(
        &mut self,
        interp: &mut Interpreter,
        data: &[u8],
        max_length: usize,
    ) -> Result<Vec<u8>> {
        match self {
            Self::Stored => Ok(data.to_vec()),
            Self::Deflated(d) => d
                .decompress(data, max_length)
                .map_err(|msg| bad_zip_file(interp, msg)),
            Self::Bzip2(d) => {
                let lim = if max_length == 0 {
                    -1
                } else {
                    max_length as i64
                };
                d.decompress(data, lim)
                    .map_err(|e| bad_zip_file(interp, e.to_string()))
            }
            Self::Lzma(d) => {
                let lim = if max_length == 0 {
                    -1
                } else {
                    max_length as i64
                };
                d.decompress(data, lim)
                    .map_err(|e| bad_zip_file(interp, e.to_string()))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Python-exposed functions & classes
// ---------------------------------------------------------------------------

pub(super) fn check_compression_i64(compression: i64) -> Result<()> {
    match compression {
        ZIP_STORED | ZIP_DEFLATED | ZIP_BZIP2 | ZIP_LZMA => Ok(()),
        _ => Err(not_implemented_error(
            "That compression method is not supported",
        )),
    }
}

const SIG_CHECK_COMPRESSION: Sig = Sig {
    qualname: "_check_compression",
    params: &["compression"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn check_compression_py(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_CHECK_COMPRESSION, args)?;
    let c = b.take_or_none(0);
    let code = int_i64(&c)
        .ok_or_else(|| not_implemented_error("That compression method is not supported"))?;
    check_compression_i64(code)?;
    Ok(Value::none())
}

const SIG_GET_COMPRESSOR: Sig = Sig {
    qualname: "_get_compressor",
    params: &["compress_type", "compresslevel"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn get_compressor_py(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_GET_COMPRESSOR, args)?;
    let ct_val = b.take_or_none(0);
    let level_val = b.take_or_none(1);
    let ct = int_i64(&ct_val).unwrap_or(-1);
    match ct {
        ZIP_DEFLATED => {
            let zlib = interp.load_module("zlib")?;
            let level = if level_val.is_none() {
                interp.get_attr(&zlib, "Z_DEFAULT_COMPRESSION")?
            } else {
                level_val
            };
            let deflated = interp.get_attr(&zlib, "DEFLATED")?;
            let compressobj = interp.get_attr(&zlib, "compressobj")?;
            call(interp, compressobj, &[level, deflated, Value::int(-15)])
        }
        ZIP_BZIP2 => {
            let bz2 = interp.load_module("bz2")?;
            let cls = interp.get_attr(&bz2, "BZ2Compressor")?;
            if level_val.is_none() {
                call(interp, cls, &[])
            } else {
                call(interp, cls, &[level_val])
            }
        }
        ZIP_LZMA => {
            let cls = global("LZMACompressor")?;
            call(interp, cls, &[])
        }
        _ => Ok(Value::none()),
    }
}

const SIG_GET_DECOMPRESSOR: Sig = Sig {
    qualname: "_get_decompressor",
    params: &["compress_type"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn get_decompressor_py(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_GET_DECOMPRESSOR, args)?;
    let ct_val = b.take_or_none(0);
    let ct = int_i64(&ct_val).unwrap_or(-1);
    check_compression_i64(ct)?;
    match ct {
        ZIP_STORED => Ok(Value::none()),
        ZIP_DEFLATED => {
            let zlib = interp.load_module("zlib")?;
            let decompressobj = interp.get_attr(&zlib, "decompressobj")?;
            call(interp, decompressobj, &[Value::int(-15)])
        }
        ZIP_BZIP2 => {
            let bz2 = interp.load_module("bz2")?;
            let cls = interp.get_attr(&bz2, "BZ2Decompressor")?;
            call(interp, cls, &[])
        }
        ZIP_LZMA => {
            let cls = global("LZMADecompressor")?;
            call(interp, cls, &[])
        }
        _ => unreachable!(),
    }
}

// ---------------------------------------------------------------------------
// Python-visible LZMACompressor / LZMADecompressor classes
// ---------------------------------------------------------------------------

const SIG_LZMA_COMP_INIT: Sig = Sig {
    qualname: "LZMACompressor.__init__",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_LZMA_COMP_COMPRESS: Sig = Sig {
    qualname: "LZMACompressor.compress",
    params: &["self", "data"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_LZMA_COMP_FLUSH: Sig = Sig {
    qualname: "LZMACompressor.flush",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn lzma_comp_init(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_LZMA_COMP_INIT, args)?;
    let self_val = b.take_or_none(0);
    set_native_state(&self_val, ZipLzmaCompressor::new())?;
    Ok(Value::none())
}

pub(super) fn lzma_comp_compress(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_LZMA_COMP_COMPRESS, args)?;
    let self_val = b.take_or_none(0);
    let data_val = b.take_or_none(1);
    let data = bytes_like(interp, &data_val)?;
    let out = with_native_state_mut(&self_val, "LZMACompressor", |c: &mut ZipLzmaCompressor| {
        c.compress(&data)
    })?;
    Ok(Value::bytes(out))
}

pub(super) fn lzma_comp_flush(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_LZMA_COMP_FLUSH, args)?;
    let self_val = b.take_or_none(0);
    let out = with_native_state_mut(&self_val, "LZMACompressor", |c: &mut ZipLzmaCompressor| {
        c.flush()
    })?;
    Ok(Value::bytes(out))
}

const SIG_LZMA_DECOMP_INIT: Sig = Sig {
    qualname: "LZMADecompressor.__init__",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_LZMA_DECOMP_DECOMPRESS: Sig = Sig {
    qualname: "LZMADecompressor.decompress",
    params: &["self", "data", "max_length"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn lzma_decomp_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_LZMA_DECOMP_INIT, args)?;
    let self_val = b.take_or_none(0);
    set_native_state(&self_val, ZipLzmaDecompressor::new())?;
    set_attr(interp, &self_val, "eof", Value::bool_(false))?;
    set_attr(interp, &self_val, "needs_input", Value::bool_(true))?;
    Ok(Value::none())
}

pub(super) fn lzma_decomp_decompress(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_LZMA_DECOMP_DECOMPRESS, args)?;
    let self_val = b.take_or_none(0);
    let data_val = b.take_or_none(1);
    let max_len_val = b.take_or(2, || Value::int(-1));
    let max_length =
        int_i64(&max_len_val).ok_or_else(|| type_error("max_length must be an integer"))?;
    let data = bytes_like(interp, &data_val)?;
    let (out, eof, needs_input) = with_native_state_mut(
        &self_val,
        "LZMADecompressor",
        |d: &mut ZipLzmaDecompressor| {
            let out = d.decompress(&data, max_length)?;
            Ok((out, d.eof, d.needs_input))
        },
    )?;
    set_attr(interp, &self_val, "eof", Value::bool_(eof))?;
    set_attr(interp, &self_val, "needs_input", Value::bool_(needs_input))?;
    Ok(Value::bytes(out))
}
