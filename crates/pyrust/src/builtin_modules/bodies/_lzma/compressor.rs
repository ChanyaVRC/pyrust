//! `LZMACompressor`'s core: `Compressor_new` (argument checks in CPython's
//! order, then the `.xz` / `.lzma` / raw encoder set-up with liblzma's
//! option checks) over the `lzma-rust2` writers, which push their output
//! into a shared buffer that `compress()` / `flush()` drain.

use std::cell::RefCell;
use std::io::{self, Write as _};
use std::rc::Rc;

use lzma_rust2::filter::bcj::BcjWriter;
use lzma_rust2::filter::delta::DeltaWriter;
use lzma_rust2::{
    CheckType, FilterType, Lzma2Options, Lzma2Writer, LzmaWriter, XzOptions, XzWriter,
};

use crate::builtin_modules::bz2::support::value_error;
use crate::error::Result;

use super::filters::{Filter, LzmaOpts, PRESET_DEFAULT, check_block_chain, check_raw_chain};
use super::{
    CHECK_CRC32, CHECK_CRC64, CHECK_ID_MAX, CHECK_NONE, CHECK_SHA256, FORMAT_ALONE, FORMAT_RAW,
    FORMAT_XZ, LzmaRet, lzma_error,
};

/// The writers' sink: everything they emit, until the next drain.
#[derive(Clone, Default)]
struct SharedBuf(Rc<RefCell<Vec<u8>>>);

impl SharedBuf {
    fn drain(&self) -> Vec<u8> {
        std::mem::take(&mut *self.0.borrow_mut())
    }
}

impl io::Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A raw filter chain: the LZMA1/LZMA2 encoder under its pre-filters.
enum RawWriter {
    Lzma1(Box<LzmaWriter<SharedBuf>>),
    Lzma2(Box<Lzma2Writer<SharedBuf>>),
    Delta(Box<DeltaWriter<Box<RawWriter>>>),
    Bcj(Box<BcjWriter<Box<RawWriter>>>),
}

impl io::Write for RawWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Lzma1(w) => w.write(buf),
            Self::Lzma2(w) => w.write(buf),
            Self::Delta(w) => w.write(buf),
            Self::Bcj(w) => w.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Lzma1(w) => w.flush(),
            Self::Lzma2(w) => w.flush(),
            Self::Delta(w) => w.flush(),
            Self::Bcj(w) => w.flush(),
        }
    }
}

impl RawWriter {
    fn finish(self) -> io::Result<()> {
        match self {
            Self::Lzma1(w) => w.finish().map(drop),
            Self::Lzma2(w) => w.finish().map(drop),
            Self::Delta(w) => w.into_inner().finish(),
            Self::Bcj(w) => w.finish()?.finish(),
        }
    }

    /// Build a chain [`check_raw_chain`] accepted.
    fn build(sink: SharedBuf, chain: &[Filter]) -> io::Result<Self> {
        let (last, pre) = chain
            .split_last()
            .ok_or_else(|| io::Error::other("empty filter chain"))?;
        let mut writer = match last {
            Filter::Lzma1(opts) => Self::Lzma1(Box::new(LzmaWriter::new_no_header(
                sink,
                &opts.to_encoder_options(),
                true,
            )?)),
            Filter::Lzma2(opts) => Self::Lzma2(Box::new(Lzma2Writer::new(
                sink,
                Lzma2Options {
                    lzma_options: opts.to_encoder_options(),
                    chunk_size: None,
                },
            ))),
            _ => return Err(io::Error::other("no LZMA filter at the end of the chain")),
        };
        for filter in pre.iter().rev() {
            let config = filter
                .pre_filter_config()
                .ok_or_else(|| io::Error::other("LZMA filter before the end of the chain"))?;
            let inner = Box::new(writer);
            let prop = config.property as usize;
            writer = match config.filter_type {
                FilterType::Delta => Self::Delta(Box::new(DeltaWriter::new(inner, prop))),
                FilterType::BcjX86 => Self::Bcj(Box::new(BcjWriter::new_x86(inner, prop))),
                FilterType::BcjPpc => Self::Bcj(Box::new(BcjWriter::new_ppc(inner, prop))),
                FilterType::BcjIa64 => Self::Bcj(Box::new(BcjWriter::new_ia64(inner, prop))),
                FilterType::BcjArm => Self::Bcj(Box::new(BcjWriter::new_arm(inner, prop))),
                FilterType::BcjArmThumb => {
                    Self::Bcj(Box::new(BcjWriter::new_arm_thumb(inner, prop)))
                }
                _ => Self::Bcj(Box::new(BcjWriter::new_sparc(inner, prop))),
            };
        }
        Ok(writer)
    }
}

enum Encoder {
    Xz(Box<XzWriter<SharedBuf>>),
    Alone(Box<LzmaWriter<SharedBuf>>),
    Raw(Box<RawWriter>),
}

/// `LZMACompressor` state.
pub(crate) struct CompressorState {
    /// `None` once flushed.
    encoder: Option<Encoder>,
    sink: SharedBuf,
    /// The `.xz` stream header goes out on the first `compress()` call, as
    /// liblzma writes it on its first `lzma_code()`.
    started: bool,
}

/// An encoder failure: liblzma has no failure modes past initialisation
/// other than memory errors, which `lzma-rust2` reports as I/O errors.
fn encoder_error(_error: io::Error) -> crate::error::PyError {
    ret(LzmaRet::ProgError)
}

fn ret(code: LzmaRet) -> crate::error::PyError {
    lzma_error(code.message())
}

fn check_type(check: i64) -> Option<CheckType> {
    Some(match check {
        CHECK_NONE => CheckType::None,
        CHECK_CRC32 => CheckType::Crc32,
        CHECK_CRC64 => CheckType::Crc64,
        CHECK_SHA256 => CheckType::Sha256,
        _ => return None,
    })
}

impl CompressorState {
    /// `Compressor_new` after argument parsing: `preset` already went
    /// through `uint32_converter`, `filters` through
    /// `parse_filter_chain_spec` (both `None` when not given).
    pub(crate) fn new(
        format: i64,
        check: i64,
        preset: Option<u32>,
        filters: Option<Vec<Filter>>,
    ) -> Result<Self> {
        let sink = SharedBuf::default();
        let encoder = match format {
            FORMAT_XZ => {
                let check = if check == -1 { CHECK_CRC64 } else { check };
                // `lzma_easy_encoder` / `lzma_stream_encoder`.
                let (opts, pre) = match filters {
                    None => {
                        let opts = LzmaOpts::from_preset(preset.unwrap_or(PRESET_DEFAULT))
                            .ok_or_else(|| ret(LzmaRet::OptionsError))?;
                        (opts, Vec::new())
                    }
                    Some(chain) => {
                        if !(0..=CHECK_ID_MAX).contains(&check) {
                            return Err(ret(LzmaRet::ProgError));
                        }
                        check_block_chain(&chain).map_err(ret)?;
                        if check_type(check).is_none() {
                            return Err(ret(LzmaRet::UnsupportedCheck));
                        }
                        check_raw_chain(&chain, true).map_err(ret)?;
                        let Some((Filter::Lzma2(opts), pre)) = chain.split_last() else {
                            return Err(ret(LzmaRet::OptionsError));
                        };
                        let pre: Vec<_> =
                            pre.iter().filter_map(Filter::pre_filter_config).collect();
                        (opts.clone(), pre)
                    }
                };
                if !(0..=CHECK_ID_MAX).contains(&check) {
                    return Err(ret(LzmaRet::ProgError));
                }
                let check_type = check_type(check).ok_or_else(|| ret(LzmaRet::UnsupportedCheck))?;
                check_raw_chain(&[Filter::Lzma2(opts.clone())], true).map_err(ret)?;
                let writer = XzWriter::new(
                    sink.clone(),
                    XzOptions {
                        lzma_options: opts.to_encoder_options(),
                        check_type,
                        block_size: None,
                        filters: pre,
                    },
                )
                .map_err(encoder_error)?;
                Encoder::Xz(Box::new(writer))
            }
            FORMAT_ALONE => {
                let opts = match filters {
                    None => {
                        let preset = preset.unwrap_or(PRESET_DEFAULT);
                        LzmaOpts::from_preset(preset).ok_or_else(|| {
                            lzma_error(format!("Invalid compression preset: {preset}"))
                        })?
                    }
                    Some(chain) => match chain.as_slice() {
                        [Filter::Lzma1(opts)] => opts.clone(),
                        _ => {
                            return Err(value_error(
                                "Invalid filter chain for FORMAT_ALONE - must be a single LZMA1 filter",
                            ));
                        }
                    },
                };
                // `lzma_alone_encoder`.
                if !opts.lclppb_valid() || opts.dict_size < super::filters::DICT_SIZE_MIN {
                    return Err(ret(LzmaRet::OptionsError));
                }
                let mut header_opts = opts.clone();
                header_opts.dict_size = opts.alone_dict_size();
                check_raw_chain(&[Filter::Lzma1(header_opts.clone())], true).map_err(ret)?;
                let writer = LzmaWriter::new_use_header(
                    sink.clone(),
                    &header_opts.to_encoder_options(),
                    None,
                )
                .map_err(encoder_error)?;
                Encoder::Alone(Box::new(writer))
            }
            FORMAT_RAW => {
                let Some(chain) = filters else {
                    return Err(value_error("Must specify filters for FORMAT_RAW"));
                };
                check_raw_chain(&chain, true).map_err(ret)?;
                let writer = RawWriter::build(sink.clone(), &chain).map_err(encoder_error)?;
                Encoder::Raw(Box::new(writer))
            }
            _ => return Err(value_error(format!("Invalid container format: {format}"))),
        };
        Ok(Self {
            encoder: Some(encoder),
            sink,
            started: false,
        })
    }

    /// `LZMACompressor.compress(data)`.
    pub(crate) fn compress(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let Some(encoder) = self.encoder.as_mut() else {
            return Err(value_error("Compressor has been flushed"));
        };
        let first = !std::mem::replace(&mut self.started, true);
        let written = match encoder {
            // An empty write still emits the stream header.
            Encoder::Xz(w) if first && data.is_empty() => w.write(data).map(drop),
            Encoder::Xz(w) => w.write_all(data),
            Encoder::Alone(w) => w.write_all(data),
            Encoder::Raw(w) => w.write_all(data),
        };
        written.map_err(encoder_error)?;
        Ok(self.sink.drain())
    }

    /// `LZMACompressor.flush()`.
    pub(crate) fn flush(&mut self) -> Result<Vec<u8>> {
        let Some(encoder) = self.encoder.take() else {
            return Err(value_error("Repeated call to flush()"));
        };
        let finished = match encoder {
            Encoder::Xz(w) => w.finish().map(drop),
            Encoder::Alone(w) => w.finish().map(drop),
            Encoder::Raw(w) => w.finish(),
        };
        finished.map_err(encoder_error)?;
        Ok(self.sink.drain())
    }
}
