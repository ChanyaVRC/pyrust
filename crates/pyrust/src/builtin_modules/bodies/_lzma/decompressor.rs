//! `LZMADecompressor`'s core: the `decompress` / `decompress_buf` loops of
//! `Modules/_lzmamodule.c` (unconsumed-input buffer, `_BlocksOutputBuffer`
//! growth bounded by `max_length`, and the `needs_input` / `eof` /
//! `unused_data` / `check` bookkeeping) over the sans-I/O `lzma-rust2`
//! decoders.  `FORMAT_AUTO` picks the decoder from the first byte the way
//! `lzma_auto_decoder` does, and `.lzma` headers are checked byte by byte
//! as `lzma_alone_decoder` reads them (strictly when auto-detected), so
//! malformed input fails with liblzma's error at the same call.

use std::borrow::Cow;
use std::io;

use lzma_rust2::{Action, CheckType, Lzma2Stream, LzmaStream, Status, XzStream};

use crate::builtin_modules::bz2::support::value_error;
use crate::error::{PyError, Result};

use super::filters::{DICT_SIZE_MIN, Filter, check_raw_chain};
use super::{
    CHECK_CRC32, CHECK_CRC64, CHECK_NONE, CHECK_SHA256, CHECK_UNKNOWN, FORMAT_ALONE, FORMAT_AUTO,
    FORMAT_RAW, FORMAT_XZ, LzmaRet, lzma_error,
};

/// `_BlocksOutputBuffer`'s first block sizes (`pycore_blocks_output_buffer.h`).
const BLOCK_SIZES: [usize; 8] = [
    32 * 1024,
    64 * 1024,
    256 * 1024,
    1024 * 1024,
    4 * 1024 * 1024,
    8 * 1024 * 1024,
    16 * 1024 * 1024,
    32 * 1024 * 1024,
];

/// The arguments of `LZMADecompressor(format, memlimit, filters)` after
/// conversion, kept so that a multi-stream reader can start the next
/// stream's decompressor (`decomp_factory(**decomp_args)`).
#[derive(Clone, Debug)]
pub(crate) struct DecoderConfig {
    pub(crate) format: i64,
    pub(crate) memlimit: Option<u64>,
    pub(crate) filters: Option<Vec<Filter>>,
}

/// A failed `decompress`: `Lzma` is an `LZMAError` (the `trailing_error` of
/// `_compression.DecompressReader`), `Other` anything else.
pub(crate) enum DecompressError {
    Lzma(PyError),
    Other(PyError),
}

impl From<DecompressError> for PyError {
    fn from(error: DecompressError) -> Self {
        match error {
            DecompressError::Lzma(err) | DecompressError::Other(err) => err,
        }
    }
}

enum Engine {
    /// `FORMAT_AUTO` before its first byte.
    Auto,
    Xz(Box<XzStream>),
    /// `.lzma`: `header` holds the header bytes checked so far; `picky` is
    /// the auto decoder's stricter header check.
    Alone {
        stream: Box<LzmaStream>,
        header: Vec<u8>,
        picky: bool,
    },
    RawLzma1(Box<LzmaStream>),
    RawLzma2(Box<Lzma2Stream>),
}

/// `LZMADecompressor` state, mirroring the C object's fields.
pub(crate) struct DecompressorState {
    config: DecoderConfig,
    engine: Engine,
    mem_limit_kb: u32,
    /// Unconsumed input carried between calls (`input_buffer`).
    input: Vec<u8>,
    check: i64,
    eof: bool,
    needs_input: bool,
    unused_data: Vec<u8>,
    /// liblzma's `ISEQ_ERROR`: a fatal error leaves the stream unusable.
    failed: bool,
}

fn check_id(check: CheckType) -> i64 {
    match check {
        CheckType::None => CHECK_NONE,
        CheckType::Crc32 => CHECK_CRC32,
        CheckType::Crc64 => CHECK_CRC64,
        CheckType::Sha256 => CHECK_SHA256,
    }
}

/// The `lzma_ret` liblzma reports for what `lzma-rust2` rejected.
fn classify(error: &io::Error) -> LzmaRet {
    if error.kind() == io::ErrorKind::OutOfMemory {
        return LzmaRet::MemlimitError;
    }
    if error.to_string().contains("magic bytes") {
        // The stream header's magic (the footer's is a data error).
        LzmaRet::FormatError
    } else if error.kind() == io::ErrorKind::Unsupported {
        LzmaRet::OptionsError
    } else {
        LzmaRet::DataError
    }
}

/// `lzma_alone_decoder`'s header checks for the header bytes read so far.
fn check_alone_header(header: &[u8], picky: bool) -> std::result::Result<(), LzmaRet> {
    if let Some(&props) = header.first() {
        // `lzma_lzma_lclppb_decode`.
        if props > (4 * 5 + 4) * 9 + 8 {
            return Err(LzmaRet::FormatError);
        }
        let pb = props / (9 * 5);
        let rest = props - pb * 9 * 5;
        let lp = rest / 9;
        let lc = rest - lp * 9;
        if lc + lp > 4 {
            return Err(LzmaRet::FormatError);
        }
    }
    if !picky {
        return Ok(());
    }
    if header.len() >= 5 {
        // Only `2^n`, `2^n + 2^(n-1)` and `UINT32_MAX` dictionary sizes.
        let dict_size = u32::from_le_bytes([header[1], header[2], header[3], header[4]]);
        if dict_size != u32::MAX {
            let mut d = dict_size.wrapping_sub(1);
            d |= d >> 2;
            d |= d >> 3;
            d |= d >> 4;
            d |= d >> 8;
            d |= d >> 16;
            if d.wrapping_add(1) != dict_size {
                return Err(LzmaRet::FormatError);
            }
        }
    }
    if header.len() >= 13 {
        // A known uncompressed size must be below 256 GiB.
        let mut size = [0u8; 8];
        size.copy_from_slice(&header[5..13]);
        let size = u64::from_le_bytes(size);
        if size != u64::MAX && size >= 1 << 38 {
            return Err(LzmaRet::FormatError);
        }
    }
    Ok(())
}

fn alone_engine(mem_limit_kb: u32, picky: bool) -> Engine {
    Engine::Alone {
        stream: Box::new(LzmaStream::new_mem_limit(mem_limit_kb, None)),
        header: Vec::with_capacity(13),
        picky,
    }
}

impl DecompressorState {
    /// `_lzma_LZMADecompressor_impl`'s decoder set-up (argument checks done
    /// by the caller).
    pub(crate) fn new(config: DecoderConfig) -> Result<Self> {
        // liblzma counts bytes, `lzma-rust2` KiB (`u32::MAX`: no limit).
        let mem_limit_kb = match config.memlimit {
            None => u32::MAX,
            Some(bytes) => u32::try_from(bytes / 1024).unwrap_or(u32::MAX),
        };
        let (engine, check) = match config.format {
            FORMAT_AUTO => (Engine::Auto, CHECK_UNKNOWN),
            FORMAT_XZ => (
                Engine::Xz(Box::new(XzStream::new_mem_limit(false, mem_limit_kb))),
                CHECK_UNKNOWN,
            ),
            FORMAT_ALONE => (alone_engine(mem_limit_kb, false), CHECK_NONE),
            FORMAT_RAW => {
                let chain = config.filters.as_deref().unwrap_or_default();
                check_raw_chain(chain, false).map_err(|code| lzma_error(code.message()))?;
                (raw_engine(chain)?, CHECK_NONE)
            }
            format => return Err(value_error(format!("Invalid container format: {format}"))),
        };
        Ok(Self {
            config,
            engine,
            mem_limit_kb,
            input: Vec::new(),
            check,
            eof: false,
            needs_input: true,
            unused_data: Vec::new(),
            failed: false,
        })
    }

    /// A fresh decompressor with the same arguments.
    pub(crate) fn restart(&self) -> Result<Self> {
        Self::new(self.config.clone())
    }

    pub(crate) fn check(&self) -> i64 {
        self.check
    }

    pub(crate) fn eof(&self) -> bool {
        self.eof
    }

    pub(crate) fn needs_input(&self) -> bool {
        self.needs_input
    }

    pub(crate) fn unused_data(&self) -> &[u8] {
        &self.unused_data
    }

    /// `LZMADecompressor.decompress(data, max_length)`.
    pub(crate) fn decompress(
        &mut self,
        data: &[u8],
        max_length: i64,
    ) -> std::result::Result<Vec<u8>, DecompressError> {
        if self.eof {
            return Err(DecompressError::Other(PyError::named(
                "EOFError",
                "Already at end of stream",
            )));
        }
        // Prepend unconsumed input if necessary.
        let pending = std::mem::take(&mut self.input);
        let input: Cow<'_, [u8]> = if pending.is_empty() {
            Cow::Borrowed(data)
        } else {
            let mut joined = pending;
            joined.extend_from_slice(data);
            Cow::Owned(joined)
        };
        // On error the buffered input is dropped (`lzs->next_in = NULL`).
        let (out, pos, unused) = self.decompress_buf(&input, max_length)?;
        if self.eof {
            self.needs_input = false;
            let mut rest = unused;
            rest.extend_from_slice(&input[pos..]);
            if !rest.is_empty() {
                self.unused_data = rest;
            }
        } else if pos == input.len() {
            // Output buffer full with no input left: maybe the decoder still
            // holds output, so try again on the next call.
            let avail_out_zero = usize::try_from(max_length).is_ok_and(|n| out.len() == n);
            self.needs_input = !avail_out_zero;
        } else {
            self.needs_input = false;
            self.input = input[pos..].to_vec();
        }
        Ok(out)
    }

    /// `decompress_buf`: returns the output, how much of `input` was
    /// consumed and, at the end of the stream, the input the decoder took in
    /// beyond it.
    fn decompress_buf(
        &mut self,
        input: &[u8],
        max_length: i64,
    ) -> std::result::Result<(Vec<u8>, usize, Vec<u8>), DecompressError> {
        if self.failed {
            return Err(DecompressError::Lzma(lzma_error(
                LzmaRet::ProgError.message(),
            )));
        }
        let limit = usize::try_from(max_length).ok();
        let first = limit.map_or(BLOCK_SIZES[0], |n| n.min(BLOCK_SIZES[0]));
        let mut out = vec![0u8; first];
        let mut blocks = 1usize;
        let mut filled = 0usize;
        let mut pos = 0usize;
        loop {
            let (consumed, produced, end) = match self.step(&input[pos..], &mut out[filled..]) {
                Ok(step) => step,
                Err(code) => {
                    if code != LzmaRet::MemlimitError {
                        self.failed = true;
                    }
                    return Err(DecompressError::Lzma(lzma_error(code.message())));
                }
            };
            pos += consumed;
            filled += produced;
            if end {
                self.eof = true;
                break;
            } else if filled == out.len() {
                if limit == Some(filled) {
                    break;
                }
                let mut block = BLOCK_SIZES[blocks.min(BLOCK_SIZES.len() - 1)];
                if let Some(limit) = limit {
                    block = block.min(limit - filled);
                }
                blocks += 1;
                out.try_reserve_exact(block)
                    .map_err(|_| DecompressError::Other(PyError::named("MemoryError", "")))?;
                out.resize(filled + block, 0);
            } else if pos == input.len() || (consumed == 0 && produced == 0) {
                break;
            }
        }
        out.truncate(filled);
        let unused = if self.eof {
            match &self.engine {
                Engine::Alone { stream, .. } | Engine::RawLzma1(stream) => {
                    stream.unused_input().to_vec()
                }
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        Ok((out, pos, unused))
    }

    /// One `lzma_code(LZMA_RUN)` call: `(consumed, produced, stream end)`.
    fn step(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> std::result::Result<(usize, usize, bool), LzmaRet> {
        if matches!(self.engine, Engine::Auto) {
            let Some(&first) = input.first() else {
                return Ok((0, 0, false));
            };
            // `.xz` starts with 0xFD, which cannot start a `.lzma` file.
            self.engine = if first == 0xFD {
                Engine::Xz(Box::new(XzStream::new_mem_limit(false, self.mem_limit_kb)))
            } else {
                // `LZMA_TELL_NO_CHECK`: the `.lzma` format has no check.
                self.check = CHECK_NONE;
                alone_engine(self.mem_limit_kb, true)
            };
        }
        // Check the header bytes this call hands over before the decoder sees
        // them; record only those it actually takes.
        let mut header_take = 0;
        if let Engine::Alone { header, picky, .. } = &self.engine
            && header.len() < 13
            && !input.is_empty()
        {
            header_take = (13 - header.len()).min(input.len());
            let mut prospective = header.clone();
            prospective.extend_from_slice(&input[..header_take]);
            check_alone_header(&prospective, *picky)?;
        }
        let result = match &mut self.engine {
            Engine::Auto => return Ok((0, 0, false)),
            Engine::Xz(stream) => {
                let result = stream.process(input, output, Action::Run);
                if let Some(check) = stream.check_type() {
                    self.check = check_id(check);
                }
                result
            }
            Engine::Alone { stream, .. } | Engine::RawLzma1(stream) => {
                stream.process(input, output, Action::Run)
            }
            Engine::RawLzma2(stream) => stream.process(input, output, Action::Run),
        };
        let result = result.map_err(|error| classify(&error))?;
        if header_take > 0
            && let Engine::Alone { header, .. } = &mut self.engine
        {
            header.extend_from_slice(&input[..header_take.min(result.bytes_consumed)]);
        }
        Ok((
            result.bytes_consumed,
            result.bytes_produced,
            result.status == Status::StreamEnd,
        ))
    }
}

/// `lzma_raw_decoder` for a chain [`check_raw_chain`] accepted.
fn raw_engine(chain: &[Filter]) -> Result<Engine> {
    let options_error = || lzma_error(LzmaRet::OptionsError.message());
    let Some((last, pre)) = chain.split_last() else {
        return Err(lzma_error(LzmaRet::ProgError.message()));
    };
    // The streaming decoders run at most one pre-filter.
    if pre.len() > 1 {
        return Err(options_error());
    }
    let pre: Vec<_> = pre.iter().filter_map(Filter::pre_filter_config).collect();
    Ok(match last {
        Filter::Lzma1(opts) => {
            let mut stream = LzmaStream::new(
                u64::MAX,
                opts.lc,
                opts.lp,
                opts.pb,
                opts.dict_size.max(DICT_SIZE_MIN),
                None,
            )
            .map_err(|_| lzma_error(LzmaRet::ProgError.message()))?;
            stream.set_filters(&pre).map_err(|_| options_error())?;
            Engine::RawLzma1(Box::new(stream))
        }
        Filter::Lzma2(opts) => {
            let mut stream = Lzma2Stream::new(opts.dict_size.max(DICT_SIZE_MIN));
            stream.set_filters(&pre).map_err(|_| options_error())?;
            Engine::RawLzma2(Box::new(stream))
        }
        _ => return Err(options_error()),
    })
}
