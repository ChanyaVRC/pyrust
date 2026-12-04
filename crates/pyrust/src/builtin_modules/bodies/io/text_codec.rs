//! The decoder and encoder a `TextIOWrapper` works with.
//!
//! CPython builds them from `codecs.lookup(encoding)` and, for universal
//! newlines, wraps the decoder in an `IncrementalNewlineDecoder`.  The common
//! codecs (UTF-8, Latin-1, ASCII and the UTF-16/32 family for encoding) with a
//! built-in error handler run natively here, with the same incremental
//! semantics (`getstate()` is `(pending bytes, 0)`); every other codec or
//! error handler goes through the codec's Python objects.

use crate::builtin_modules::bz2::support::{call, int_i64, method, str_text, type_error};
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, error_type_name_str};
use crate::value::{Value, ValueKind};

use super::newline_decoder::NewlineState;

/// A codec the native decoder implements, by its `CodecInfo.name`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NativeCodec {
    Utf8,
    Latin1,
    Ascii,
    Utf16,
    Utf16Le,
    Utf16Be,
    Utf32,
    Utf32Le,
    Utf32Be,
}

impl NativeCodec {
    /// `codecs.lookup(name).name` for the spellings resolved without the
    /// codec registry.
    pub(super) fn lookup(encoding: &str) -> Option<Self> {
        let normalized: String = encoding
            .chars()
            .map(|c| match c {
                '-' | ' ' => '_',
                c => c.to_ascii_lowercase(),
            })
            .collect();
        Some(match normalized.as_str() {
            "utf_8" | "utf8" | "u8" | "utf" | "cp65001" => NativeCodec::Utf8,
            "latin_1" | "latin1" | "latin" | "l1" | "iso8859_1" | "iso_8859_1" | "8859"
            | "cp819" | "ibm819" | "iso_ir_100" | "csisolatin1" => NativeCodec::Latin1,
            "ascii" | "us_ascii" | "646" | "us" | "cp367" | "csascii" | "ibm367" | "iso646_us"
            | "iso_ir_6" | "ansi_x3.4_1968" | "ansi_x3_4_1968" => NativeCodec::Ascii,
            "utf_16" | "utf16" => NativeCodec::Utf16,
            "utf_16_le" | "utf_16le" => NativeCodec::Utf16Le,
            "utf_16_be" | "utf_16be" => NativeCodec::Utf16Be,
            "utf_32" | "utf32" => NativeCodec::Utf32,
            "utf_32_le" | "utf_32le" => NativeCodec::Utf32Le,
            "utf_32_be" | "utf_32be" => NativeCodec::Utf32Be,
            _ => return None,
        })
    }

    /// The codec's `CodecInfo.name`.
    pub(super) fn name(self) -> &'static str {
        match self {
            NativeCodec::Utf8 => "utf-8",
            NativeCodec::Latin1 => "iso8859-1",
            NativeCodec::Ascii => "ascii",
            NativeCodec::Utf16 => "utf-16",
            NativeCodec::Utf16Le => "utf-16-le",
            NativeCodec::Utf16Be => "utf-16-be",
            NativeCodec::Utf32 => "utf-32",
            NativeCodec::Utf32Le => "utf-32-le",
            NativeCodec::Utf32Be => "utf-32-be",
        }
    }

    /// Whether the native incremental decoder handles this codec.
    fn decodes(self) -> bool {
        matches!(
            self,
            NativeCodec::Utf8 | NativeCodec::Latin1 | NativeCodec::Ascii
        )
    }

    /// `is_asciicompat_encoding(encodefunc)`.
    pub(super) fn ascii_compatible(self) -> bool {
        matches!(
            self,
            NativeCodec::Utf8 | NativeCodec::Latin1 | NativeCodec::Ascii
        )
    }
}

/// The error handlers the native decoders implement.
fn native_decode_errors(errors: &str, codec: NativeCodec) -> bool {
    match errors {
        "strict" | "ignore" | "replace" | "backslashreplace" | "surrogateescape" => true,
        "surrogatepass" => codec == NativeCodec::Utf8,
        _ => false,
    }
}

/// The error handlers the native encoders implement.
fn native_encode_errors(errors: &str) -> bool {
    matches!(
        errors,
        "strict"
            | "ignore"
            | "replace"
            | "backslashreplace"
            | "xmlcharrefreplace"
            | "namereplace"
            | "surrogateescape"
            | "surrogatepass"
    )
}

/// The length of the trailing bytes of `data` that start a UTF-8 sequence
/// the next input may complete (what `utf_8_decode(data, errors, False)`
/// leaves unconsumed).
fn utf8_incomplete_tail(data: &[u8]) -> usize {
    let len = data.len();
    for back in 1..=3.min(len) {
        let lead = data[len - back];
        if lead & 0xC0 == 0x80 {
            continue;
        }
        let need = match lead {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return 0,
        };
        if back >= need {
            return 0;
        }
        // The continuation bytes present must be valid for this lead.
        let tail = &data[len - back..];
        if let Some(&second) = tail.get(1) {
            let ok = match lead {
                0xE0 => (0xA0..=0xBF).contains(&second),
                0xED => (0x80..=0x9F).contains(&second),
                0xF0 => (0x90..=0xBF).contains(&second),
                0xF4 => (0x80..=0x8F).contains(&second),
                _ => (0x80..=0xBF).contains(&second),
            };
            if !ok {
                return 0;
            }
        }
        if tail.len() > 2 && tail[2] & 0xC0 != 0x80 {
            return 0;
        }
        return back;
    }
    0
}

fn decoded_text(value: &Value) -> String {
    str_text(value).unwrap_or_default()
}

/// The codec decoder (before newline handling).
pub(super) enum InnerDecoder {
    Native {
        codec: NativeCodec,
        errors: String,
        /// UTF-8 bytes of an incomplete sequence (the decoder's buffer).
        pending: Vec<u8>,
    },
    Python(Value),
}

/// The decoder of a `TextIOWrapper`: the codec decoder plus the
/// `IncrementalNewlineDecoder` state when reading with universal newlines.
pub(super) struct TextDecoder {
    pub(super) inner: InnerDecoder,
    pub(super) universal: Option<NewlineState>,
}

impl TextDecoder {
    /// The decoder `codecs.lookup(encoding).incrementaldecoder(errors)`
    /// builds; `info` is the `CodecInfo` when the codec is not native.
    pub(super) fn new(
        interp: &mut Interpreter,
        native: Option<NativeCodec>,
        info: Option<&Value>,
        errors: &str,
        universal: Option<NewlineState>,
    ) -> Result<Self> {
        let inner = match native {
            Some(codec) if codec.decodes() && native_decode_errors(errors, codec) => {
                InnerDecoder::Native {
                    codec,
                    errors: errors.to_string(),
                    pending: Vec::new(),
                }
            }
            _ => {
                let info = match info {
                    Some(info) => info.clone(),
                    None => codec_info(interp, native.map_or("utf-8", NativeCodec::name))?,
                };
                let factory = interp.get_attr(&info, "incrementaldecoder")?;
                InnerDecoder::Python(call(interp, factory, &[Value::string(errors)])?)
            }
        };
        Ok(Self { inner, universal })
    }

    /// `_textiowrapper_decode(decoder, input, final)`.
    pub(super) fn decode(
        &mut self,
        interp: &mut Interpreter,
        input: &[u8],
        final_: bool,
    ) -> Result<String> {
        let text = match &mut self.inner {
            InnerDecoder::Native {
                codec,
                errors,
                pending,
            } => match codec {
                NativeCodec::Latin1 => input.iter().map(|&b| b as char).collect(),
                NativeCodec::Ascii => {
                    if input.is_ascii() {
                        // SAFETY: ASCII is valid UTF-8.
                        unsafe { String::from_utf8_unchecked(input.to_vec()) }
                    } else {
                        decoded_text(&pyrust_builtins::bytes::decode_bytes(
                            input, "ascii", errors,
                        )?)
                    }
                }
                _ => {
                    let mut data;
                    let joined: &[u8] = if pending.is_empty() {
                        input
                    } else {
                        data = std::mem::take(pending);
                        data.extend_from_slice(input);
                        &data
                    };
                    let keep = if final_ {
                        0
                    } else {
                        utf8_incomplete_tail(joined)
                    };
                    let body = &joined[..joined.len() - keep];
                    let text = match std::str::from_utf8(body) {
                        Ok(text) => text.to_string(),
                        Err(_) => decoded_text(&pyrust_builtins::bytes::decode_bytes(
                            body, "utf-8", errors,
                        )?),
                    };
                    *pending = joined[joined.len() - keep..].to_vec();
                    text
                }
            },
            InnerDecoder::Python(decoder) => {
                let output = method(
                    interp,
                    decoder,
                    "decode",
                    &[Value::bytes(input.to_vec()), Value::bool_(final_)],
                )?;
                match str_text(&output) {
                    Some(text) => text,
                    None => {
                        return Err(type_error(format!(
                            "decoder should return a string result, not '{}'",
                            error_type_name_str(&output)
                        )));
                    }
                }
            }
        };
        Ok(match &mut self.universal {
            Some(nl) => nl.apply(text, final_),
            None => text,
        })
    }

    /// `decoder.getstate()` as `(dec_buffer, dec_flags)`.
    pub(super) fn getstate(&self, interp: &mut Interpreter) -> Result<(Vec<u8>, i64)> {
        let (buffer, mut flag) = match &self.inner {
            InnerDecoder::Native { pending, .. } => (pending.clone(), 0),
            InnerDecoder::Python(decoder) => {
                let state = method(interp, decoder, "getstate", &[])?;
                let ValueKind::Tuple(items) = state.kind() else {
                    return Err(type_error("illegal decoder state"));
                };
                if items.len() != 2 {
                    return Err(type_error("illegal decoder state"));
                }
                let ValueKind::Bytes(buffer) = items[0].kind() else {
                    return Err(type_error(format!(
                        "illegal decoder state: the first item should be a bytes object, not '{}'",
                        error_type_name_str(&items[0])
                    )));
                };
                let flag = match items[1].kind() {
                    ValueKind::Bool(b) => i64::from(b),
                    _ => int_i64(&items[1]).ok_or_else(|| type_error("illegal decoder state"))?,
                };
                (buffer.as_slice().to_vec(), flag)
            }
        };
        if let Some(nl) = &self.universal {
            flag <<= 1;
            if nl.pendingcr {
                flag |= 1;
            }
        }
        Ok((buffer, flag))
    }

    /// `decoder.setstate((buffer, flag))`.
    pub(super) fn setstate(
        &mut self,
        interp: &mut Interpreter,
        buffer: &[u8],
        flag: i64,
    ) -> Result<()> {
        let flag = match &mut self.universal {
            Some(nl) => {
                nl.pendingcr = flag & 1 != 0;
                flag >> 1
            }
            None => flag,
        };
        match &mut self.inner {
            InnerDecoder::Native { pending, codec, .. } => {
                if *codec == NativeCodec::Utf8 {
                    *pending = buffer.to_vec();
                }
                Ok(())
            }
            InnerDecoder::Python(decoder) => {
                let state = Value::tuple(vec![Value::bytes(buffer.to_vec()), Value::int(flag)]);
                method(interp, decoder, "setstate", &[state])?;
                Ok(())
            }
        }
    }

    /// `decoder.reset()`.
    pub(super) fn reset(&mut self, interp: &mut Interpreter) -> Result<()> {
        if let Some(nl) = &mut self.universal {
            nl.reset();
        }
        match &mut self.inner {
            InnerDecoder::Native { pending, .. } => {
                pending.clear();
                Ok(())
            }
            InnerDecoder::Python(decoder) => {
                method(interp, decoder, "reset", &[])?;
                Ok(())
            }
        }
    }

    /// `decoder.newlines` (`None` without universal newlines).
    pub(super) fn newlines(&self) -> Value {
        self.universal
            .as_ref()
            .map_or_else(Value::none, NewlineState::newlines)
    }
}

/// The encoder of a `TextIOWrapper`.
pub(super) enum TextEncoder {
    /// A codec of CPython's `encodefuncs` table with a built-in error
    /// handler: encoded natively.
    Native { codec: NativeCodec, errors: String },
    /// `codec_info.incrementalencoder(errors)`, with the `encodefunc` codec
    /// (if any) that bypasses it.
    Python {
        encoder: Value,
        encodefunc: Option<NativeCodec>,
        errors: Value,
    },
}

impl TextEncoder {
    pub(super) fn new(
        interp: &mut Interpreter,
        native: Option<NativeCodec>,
        info: Option<&Value>,
        errors: &str,
    ) -> Result<Self> {
        if let Some(codec) = native
            && native_encode_errors(errors)
        {
            return Ok(TextEncoder::Native {
                codec,
                errors: errors.to_string(),
            });
        }
        let info = match info {
            Some(info) => info.clone(),
            None => codec_info(interp, native.map_or("utf-8", NativeCodec::name))?,
        };
        let factory = interp.get_attr(&info, "incrementalencoder")?;
        let encoder = call(interp, factory, &[Value::string(errors)])?;
        let encodefunc = match native {
            Some(codec) => Some(codec),
            None => match crate::builtin_modules::bz2::support::getattr_opt(interp, &info, "name")?
            {
                Some(name) => str_text(&name).and_then(|name| NativeCodec::lookup(&name)),
                None => None,
            },
        };
        Ok(TextEncoder::Python {
            encoder,
            encodefunc,
            errors: Value::string(errors),
        })
    }

    /// The `encodefunc` codec, if CPython has a C fast path for it.
    pub(super) fn encodefunc(&self) -> Option<NativeCodec> {
        match self {
            TextEncoder::Native { codec, .. } => Some(*codec),
            TextEncoder::Python { encodefunc, .. } => *encodefunc,
        }
    }

    /// Encode `text` (`encodefunc(self, text)` or `encoder.encode(text)`).
    pub(super) fn encode(
        &self,
        interp: &mut Interpreter,
        text: &str,
        start_of_stream: bool,
    ) -> Result<Vec<u8>> {
        let (codec, errors_text, errors_value) = match self {
            TextEncoder::Native { codec, errors } => (Some(*codec), errors.clone(), None),
            TextEncoder::Python {
                encoder,
                encodefunc,
                errors,
            } => match encodefunc {
                Some(codec) => (
                    Some(*codec),
                    str_text(errors).unwrap_or_default(),
                    Some(errors),
                ),
                None => {
                    let encoded = method(interp, encoder, "encode", &[Value::string(text)])?;
                    return match encoded.kind() {
                        ValueKind::Bytes(bytes) => Ok(bytes.as_slice().to_vec()),
                        _ => Err(type_error(format!(
                            "encoder should return a bytes object, not '{}'",
                            error_type_name_str(&encoded)
                        ))),
                    };
                }
            },
        };
        let codec = codec.expect("an encodefunc codec");
        // `utf16_encode` / `utf32_encode`: a BOM only at the start of the
        // stream, otherwise native (little-endian) byte order.
        let name = match codec {
            NativeCodec::Utf16 if !start_of_stream => "utf-16-le",
            NativeCodec::Utf32 if !start_of_stream => "utf-32-le",
            NativeCodec::Latin1 => "latin-1",
            other => other.name(),
        };
        let encoded = match errors_value {
            Some(errors) => method(
                interp,
                &Value::string(text),
                "encode",
                &[Value::string(name), errors.clone()],
            )?,
            None => pyrust_builtins::string::encode_str_to_bytes(text, name, &errors_text)?,
        };
        match encoded.kind() {
            ValueKind::Bytes(bytes) => Ok(bytes.as_slice().to_vec()),
            _ => Err(PyError::runtime("io: encoder returned no bytes".into())),
        }
    }

    /// `encoder.reset()`.
    pub(super) fn reset(&self, interp: &mut Interpreter) -> Result<()> {
        if let TextEncoder::Python { encoder, .. } = self {
            method(interp, encoder, "reset", &[])?;
        }
        Ok(())
    }

    /// `encoder.setstate(0)`.
    pub(super) fn setstate_zero(&self, interp: &mut Interpreter) -> Result<()> {
        if let TextEncoder::Python { encoder, .. } = self {
            method(interp, encoder, "setstate", &[Value::int(0)])?;
        }
        Ok(())
    }
}

/// `codecs.lookup(encoding)`.
fn codec_info(interp: &mut Interpreter, encoding: &str) -> Result<Value> {
    let codecs = interp.load_module("codecs")?;
    method(interp, &codecs, "lookup", &[Value::string(encoding)])
}

/// `_PyCodec_LookupTextEncoding(encoding, "codecs.open()")`: the native
/// codec, or the `CodecInfo` of any other text encoding.
pub(super) fn lookup_text_encoding(
    interp: &mut Interpreter,
    encoding: &str,
) -> Result<(Option<NativeCodec>, Option<Value>)> {
    if let Some(codec) = NativeCodec::lookup(encoding) {
        return Ok((Some(codec), None));
    }
    let info = codec_info(interp, encoding)?;
    if let Some(is_text) =
        crate::builtin_modules::bz2::support::getattr_opt(interp, &info, "_is_text_encoding")?
        && !interp.truthy_value(&is_text)?
    {
        return Err(PyError::named(
            "LookupError",
            format!(
                "'{encoding}' is not a text encoding; use codecs.open() to handle arbitrary codecs"
            ),
        ));
    }
    let native = match crate::builtin_modules::bz2::support::getattr_opt(interp, &info, "name")? {
        Some(name) => str_text(&name).and_then(|name| NativeCodec::lookup(&name)),
        None => None,
    };
    Ok((native, Some(info)))
}

/// The number of code points in `text` (UTF-8 or CESU-8).
pub(super) fn char_count(text: &[u8]) -> usize {
    text.iter().filter(|&&b| b & 0xC0 != 0x80).count()
}

/// The byte offset `n` code points after `start` in `text` (clamped).
pub(super) fn advance_chars(text: &[u8], start: usize, n: usize) -> usize {
    if n == 0 {
        return start;
    }
    let mut seen = 0usize;
    for (offset, &b) in text[start..].iter().enumerate() {
        if b & 0xC0 != 0x80 {
            if seen == n {
                return start + offset;
            }
            seen += 1;
        }
    }
    text.len()
}
