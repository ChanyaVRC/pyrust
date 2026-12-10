//! The text layer of `bz2.open(..., "rt" / "wt" / "xt" / "at")`.
//!
//! CPython returns `io.TextIOWrapper(BZ2File(...), encoding, errors,
//! newline)`; this runtime's `io` has no `TextIOWrapper`, so the module
//! carries a hidden native class reporting itself as `_io.TextIOWrapper`.
//! It ports `Modules/_io/textio.c` over any binary buffer object: chunked
//! decoding through the codec's incremental decoder wrapped in
//! `IncrementalNewlineDecoder` semantics, `readline` with all newline modes,
//! the pending-bytes write buffer, `line_buffering` / `write_through`, and the
//! opaque `tell()` cookies with `seek()` replay.

use num_bigint::BigInt;
use num_traits::{ToPrimitive, Zero};

use crate::builtin_modules::json::args::parse_c;
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
use crate::error::{PyError, Result};
use crate::interpreter::{ConsumerIterator, ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

use super::support::{
    call, getattr_opt, hasattr, index_of, int_i64, io_closed_error, method, optional_ssize,
    read_result, repr_of, str_text, swallow, truthy, type_error, unsupported, value_error,
};

const TP_NAME: &str = "_io.TextIOWrapper";
const CHUNK_SIZE: usize = 8192;

const SEEN_CR: u8 = 1;
const SEEN_LF: u8 = 2;
const SEEN_CRLF: u8 = 4;

const CR: u32 = b'\r' as u32;
const LF: u32 = b'\n' as u32;

/// Reassemble decoded Python codepoints (which may include CESU-8 lone
/// surrogates from `surrogateescape`) into PyRust's `String` representation.
fn codepoints_to_string(codepoints: &[u32]) -> String {
    let mut out = String::with_capacity(codepoints.len());
    for &cp in codepoints {
        if (0xD800..=0xDFFF).contains(&cp) {
            out.push_str(&pyrust_core::cesu8_encode_codepoint(cp));
        } else if let Some(ch) = char::from_u32(cp) {
            out.push(ch);
        }
    }
    out
}

/// `IncrementalNewlineDecoder` around the codec's incremental decoder (or the
/// bare codec decoder when `newline` is not universal).
struct Decoder {
    inner: Value,
    universal: Option<NewlineState>,
}

struct NewlineState {
    translate: bool,
    pendingcr: bool,
    seennl: u8,
}

impl Decoder {
    fn decode(&mut self, interp: &mut Interpreter, input: &[u8], final_: bool) -> Result<Vec<u32>> {
        let output = method(
            interp,
            &self.inner,
            "decode",
            &[Value::bytes(input.to_vec()), Value::bool_(final_)],
        )?;
        let Some(text) = str_text(&output) else {
            return Err(type_error(format!(
                "decoder should return a string result, not '{}'",
                value_type_name_str(&output)
            )));
        };
        let mut chars: Vec<u32> = pyrust_core::cesu8_codepoints(&text).collect();
        let Some(nl) = &mut self.universal else {
            return Ok(chars);
        };
        if nl.pendingcr && (final_ || !chars.is_empty()) {
            chars.insert(0, CR);
            nl.pendingcr = false;
        }
        // Retain last \r even when not translating data: then readline() is
        // sure to get \r\n in one pass.
        if !final_ && chars.last() == Some(&CR) {
            chars.pop();
            nl.pendingcr = true;
        }
        let mut seen = 0u8;
        let mut out = Vec::with_capacity(chars.len());
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == CR {
                if chars.get(i + 1) == Some(&LF) {
                    seen |= SEEN_CRLF;
                    i += 1;
                    if nl.translate {
                        out.push(LF);
                    } else {
                        out.push(CR);
                        out.push(LF);
                    }
                } else {
                    seen |= SEEN_CR;
                    out.push(if nl.translate { LF } else { CR });
                }
            } else {
                if c == LF {
                    seen |= SEEN_LF;
                }
                out.push(c);
            }
            i += 1;
        }
        nl.seennl |= seen;
        Ok(out)
    }

    fn getstate(&self, interp: &mut Interpreter) -> Result<(Vec<u8>, i64)> {
        let state = method(interp, &self.inner, "getstate", &[])?;
        let items = match state.kind() {
            ValueKind::Tuple(items) if items.len() == 2 => items.to_vec(),
            _ => return Err(type_error("illegal decoder state")),
        };
        let ValueKind::Bytes(buffer) = items[0].kind() else {
            return Err(type_error(format!(
                "illegal decoder state: the first item should be a bytes object, not '{}'",
                value_type_name_str(&items[0])
            )));
        };
        let buffer = buffer.as_slice().to_vec();
        let mut flag = int_i64(&items[1]).ok_or_else(|| type_error("illegal decoder state"))?;
        if let Some(nl) = &self.universal {
            flag <<= 1;
            if nl.pendingcr {
                flag |= 1;
            }
        }
        Ok((buffer, flag))
    }

    fn setstate(&mut self, interp: &mut Interpreter, buffer: &[u8], flag: i64) -> Result<()> {
        let flag = match &mut self.universal {
            Some(nl) => {
                nl.pendingcr = flag & 1 != 0;
                flag >> 1
            }
            None => flag,
        };
        let state = Value::tuple(vec![Value::bytes(buffer.to_vec()), Value::int(flag)]);
        method(interp, &self.inner, "setstate", &[state])?;
        Ok(())
    }

    fn reset(&mut self, interp: &mut Interpreter) -> Result<()> {
        if let Some(nl) = &mut self.universal {
            nl.seennl = 0;
            nl.pendingcr = false;
        }
        method(interp, &self.inner, "reset", &[])?;
        Ok(())
    }

    fn newlines(&self) -> Value {
        let Some(nl) = &self.universal else {
            return Value::none();
        };
        let s = |t: &str| Value::string(t);
        match nl.seennl {
            SEEN_CR => s("\r"),
            SEEN_LF => s("\n"),
            SEEN_CRLF => s("\r\n"),
            x if x == SEEN_CR | SEEN_LF => Value::tuple(vec![s("\r"), s("\n")]),
            x if x == SEEN_CR | SEEN_CRLF => Value::tuple(vec![s("\r"), s("\r\n")]),
            x if x == SEEN_LF | SEEN_CRLF => Value::tuple(vec![s("\n"), s("\r\n")]),
            x if x == SEEN_CR | SEEN_LF | SEEN_CRLF => {
                Value::tuple(vec![s("\r"), s("\n"), s("\r\n")])
            }
            _ => Value::none(),
        }
    }
}

/// A `tell()` cookie (`cookie_type` in `textio.c`).
#[derive(Default)]
struct Cookie {
    start_pos: i64,
    dec_flags: i64,
    bytes_to_feed: i64,
    chars_to_skip: i64,
    need_eof: bool,
}

impl Cookie {
    /// `textiowrapper_build_cookie`: the little-endian struct as an int.
    fn build(&self) -> Value {
        let mut bytes = Vec::with_capacity(21);
        bytes.extend_from_slice(&self.start_pos.to_le_bytes());
        bytes.extend_from_slice(&(self.dec_flags as i32).to_le_bytes());
        bytes.extend_from_slice(&(self.bytes_to_feed as i32).to_le_bytes());
        bytes.extend_from_slice(&(self.chars_to_skip as i32).to_le_bytes());
        bytes.push(u8::from(self.need_eof));
        let n = BigInt::from_bytes_le(num_bigint::Sign::Plus, &bytes);
        match n.to_i64() {
            Some(small) => Value::int(small),
            None => Value::bigint(n),
        }
    }

    /// `textiowrapper_parse_cookie`.
    fn parse(value: &Value) -> Result<Self> {
        let n: BigInt = match value.kind() {
            ValueKind::Int(n) => BigInt::from(n),
            ValueKind::Bool(b) => BigInt::from(u8::from(b)),
            ValueKind::BigInt(n) => n.clone(),
            _ => return Err(type_error("an integer is required")),
        };
        let (sign, mut bytes) = n.to_bytes_le();
        if sign == num_bigint::Sign::Minus && !n.is_zero() || bytes.len() > 21 {
            return Err(PyError::named("OverflowError", "int too big to convert"));
        }
        bytes.resize(21, 0);
        let i32_at = |at: usize| {
            i64::from(i32::from_le_bytes([
                bytes[at],
                bytes[at + 1],
                bytes[at + 2],
                bytes[at + 3],
            ]))
        };
        let mut start = [0u8; 8];
        start.copy_from_slice(&bytes[..8]);
        Ok(Self {
            start_pos: i64::from_le_bytes(start),
            dec_flags: i32_at(8),
            bytes_to_feed: i32_at(12),
            chars_to_skip: i32_at(16),
            need_eof: bytes[20] != 0,
        })
    }
}

/// The C `encodefunc` fast paths `textio.c` picks by codec name.
#[derive(Clone, Copy)]
enum EncodeFunc {
    /// `ascii` / `latin-1` / `utf-8`: ASCII text is written as is.
    AsciiCompatible,
    /// `utf-16` / `utf-32`: a BOM only at the start of a seekable stream,
    /// otherwise the native-order (little-endian) codec.
    Bom(&'static str),
    /// The fixed-order UTF-16/32 codecs.
    Plain,
}

pub(super) struct TextState {
    buffer: Option<Value>,
    encoding: Value,
    errors: Value,
    readuniversal: bool,
    readtranslate: bool,
    readnl: Option<Vec<u32>>,
    writetranslate: bool,
    writenl: Option<String>,
    line_buffering: bool,
    write_through: bool,
    decoder: Option<Decoder>,
    encoder: Option<Value>,
    encodefunc: Option<EncodeFunc>,
    encoding_start_of_stream: bool,
    decoded: Vec<u32>,
    decoded_used: usize,
    snapshot: Option<(i64, Vec<u8>)>,
    seekable: bool,
    telling: bool,
    has_read1: bool,
    b2cratio: f64,
    pending: Vec<u8>,
}

fn with_text<R>(this: &Value, f: impl FnOnce(&mut TextState) -> Result<R>) -> Result<R> {
    with_native_state_mut(this, TP_NAME, f)
}

fn receiver(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    args.first()
        .filter(|a| a.name.is_none())
        .map(|a| a.value.clone())
        .ok_or_else(|| {
            type_error(format!(
                "unbound method TextIOWrapper.{name}() needs an argument"
            ))
        })
}

/// The single optional positional argument of a C method, keywords refused.
fn one_optional(args: &[ExpandedCallArg], name: &str) -> Result<Option<Value>> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!("{name}() takes no keyword arguments")));
    }
    if args.len() > 2 {
        return Err(type_error(format!(
            "{name} expected at most 1 argument, got {}",
            args.len() - 1
        )));
    }
    Ok(args.get(1).map(|a| a.value.clone()))
}

fn optional_str_arg(value: Option<Value>, arg: &str) -> Result<Option<String>> {
    match value {
        None => Ok(None),
        Some(v) if v.is_none() => Ok(None),
        Some(v) => str_text(&v).map(Some).ok_or_else(|| {
            type_error(format!(
                "TextIOWrapper() argument '{arg}' must be str or None, not {}",
                value_type_name_str(&v)
            ))
        }),
    }
}

/// The encoding `TextIOWrapper` uses for `None` (`utf-8` in UTF-8 mode, else
/// `locale.getencoding()`) and `"locale"` (always `locale.getencoding()`).
fn default_text_encoding(interp: &mut Interpreter, explicit_locale: bool) -> Result<Value> {
    if !explicit_locale {
        let sys = interp.load_module("sys")?;
        let flags = interp.get_attr(&sys, "flags")?;
        if let Some(utf8) = getattr_opt(interp, &flags, "utf8_mode")?
            && truthy(interp, &utf8)?
        {
            return Ok(Value::string("utf-8"));
        }
    }
    let locale = interp.load_module("locale")?;
    method(interp, &locale, "getencoding", &[])
}

/// `TextIOWrapper.__init__(buffer, encoding=None, errors=None, newline=None,
/// line_buffering=False, write_through=False)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__init__")?;
    let mut slots = parse_c(
        "TextIOWrapper",
        &[
            "buffer",
            "encoding",
            "errors",
            "newline",
            "line_buffering",
            "write_through",
        ],
        1,
        &args[1..],
    )?;
    let buffer = slots[0].take().unwrap_or_else(Value::none);
    let encoding = optional_str_arg(slots[1].take(), "encoding")?;
    let errors = slots[2].take().filter(|v| !v.is_none());
    let newline = optional_str_arg(slots[3].take(), "newline")?;
    let line_buffering = match slots[4].take() {
        Some(v) => truthy(interp, &v)?,
        None => false,
    };
    let write_through = match slots[5].take() {
        Some(v) => truthy(interp, &v)?,
        None => false,
    };

    let errors = match errors {
        None => Value::string("strict"),
        Some(v) if str_text(&v).is_some() => v,
        Some(v) => {
            return Err(type_error(format!(
                "TextIOWrapper() argument 'errors' must be str or None, not {}",
                value_type_name_str(&v)
            )));
        }
    };
    if let Some(nl) = &newline
        && !matches!(nl.as_str(), "" | "\n" | "\r" | "\r\n")
    {
        return Err(value_error(format!("illegal newline value: {nl}")));
    }

    let encoding = match encoding.as_deref() {
        None => default_text_encoding(interp, false)?,
        Some("locale") => default_text_encoding(interp, true)?,
        Some(name) => Value::string(name),
    };
    let codecs = interp.load_module("codecs")?;
    let info = method(interp, &codecs, "lookup", std::slice::from_ref(&encoding))?;
    if let Some(is_text) = getattr_opt(interp, &info, "_is_text_encoding")?
        && !truthy(interp, &is_text)?
    {
        let name = str_text(&encoding).unwrap_or_default();
        return Err(PyError::named(
            "LookupError",
            format!(
                "'{name}' is not a text encoding; use codecs.open() to handle arbitrary codecs"
            ),
        ));
    }
    let codec_name = match getattr_opt(interp, &info, "name")? {
        Some(name) => str_text(&name).unwrap_or_default(),
        None => String::new(),
    };

    let readuniversal = newline.as_deref().is_none_or(str::is_empty);
    let readtranslate = newline.is_none();
    let writetranslate = newline.as_deref() != Some("");
    let writenl = if !readuniversal {
        newline.clone().filter(|nl| nl != "\n")
    } else if cfg!(windows) {
        Some("\r\n".to_string())
    } else {
        None
    };

    let readable = method(interp, &buffer, "readable", &[])?;
    let decoder = if truthy(interp, &readable)? {
        let factory = interp.get_attr(&info, "incrementaldecoder")?;
        let inner = call(interp, factory, std::slice::from_ref(&errors))?;
        Some(Decoder {
            inner,
            universal: readuniversal.then_some(NewlineState {
                translate: readtranslate,
                pendingcr: false,
                seennl: 0,
            }),
        })
    } else {
        None
    };
    let writable = method(interp, &buffer, "writable", &[])?;
    let encoder = if truthy(interp, &writable)? {
        let factory = interp.get_attr(&info, "incrementalencoder")?;
        Some(call(interp, factory, std::slice::from_ref(&errors))?)
    } else {
        None
    };
    let seekable = method(interp, &buffer, "seekable", &[])?;
    let seekable = truthy(interp, &seekable)?;
    let has_read1 = hasattr(interp, &buffer, "read1")?;

    // `_textiowrapper_fix_encoder_state`.
    let mut encoding_start_of_stream = false;
    if seekable && let Some(encoder) = &encoder {
        encoding_start_of_stream = true;
        let cookie = method(interp, &buffer, "tell", &[])?;
        if int_i64(&cookie) != Some(0) {
            encoding_start_of_stream = false;
            method(interp, encoder, "setstate", &[Value::int(0)])?;
        }
    }
    let encodefunc = match codec_name.as_str() {
        "ascii" | "iso8859-1" | "latin-1" | "utf-8" => Some(EncodeFunc::AsciiCompatible),
        "utf-16" => Some(EncodeFunc::Bom("utf-16-le")),
        "utf-32" => Some(EncodeFunc::Bom("utf-32-le")),
        "utf-16-be" | "utf-16-le" | "utf-32-be" | "utf-32-le" => Some(EncodeFunc::Plain),
        _ => None,
    };

    let state = TextState {
        buffer: Some(buffer),
        encoding,
        errors,
        readuniversal,
        readtranslate,
        readnl: newline.map(|nl| pyrust_core::cesu8_codepoints(&nl).collect()),
        writetranslate,
        writenl,
        line_buffering,
        write_through,
        decoder,
        encoder,
        encodefunc,
        encoding_start_of_stream,
        decoded: Vec::new(),
        decoded_used: 0,
        snapshot: None,
        seekable,
        telling: seekable,
        has_read1,
        b2cratio: 0.0,
        pending: Vec::new(),
    };
    set_native_state(&this, state)?;
    // `IOBase.__del__` flushes and closes a wrapper collected while open.
    interp.arm_finalizers();
    Ok(Value::none())
}

impl TextState {
    /// `CHECK_ATTACHED`.
    fn buffer(&self) -> Result<Value> {
        self.buffer
            .clone()
            .ok_or_else(|| value_error("underlying buffer has been detached"))
    }

    /// `CHECK_ATTACHED` + `CHECK_CLOSED`.
    fn open_buffer(&self, interp: &mut Interpreter) -> Result<Value> {
        let buffer = self.buffer()?;
        let closed = interp.get_attr(&buffer, "closed")?;
        if truthy(interp, &closed)? {
            return Err(io_closed_error());
        }
        Ok(buffer)
    }

    fn set_decoded(&mut self, chars: Vec<u32>) {
        self.decoded = chars;
        self.decoded_used = 0;
    }

    /// `textiowrapper_get_decoded_chars(n)`; `None` takes everything.
    fn get_decoded(&mut self, n: Option<usize>) -> Vec<u32> {
        let avail = self.decoded.len() - self.decoded_used;
        let n = n.map_or(avail, |n| n.min(avail));
        let out = self.decoded[self.decoded_used..self.decoded_used + n].to_vec();
        self.decoded_used += n;
        out
    }

    /// `_textiowrapper_writeflush`.
    fn writeflush(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let pending = std::mem::take(&mut self.pending);
        let buffer = self.buffer()?;
        method(interp, &buffer, "write", &[Value::bytes(pending)])?;
        Ok(())
    }

    /// `textiowrapper_read_chunk(size_hint)`.
    fn read_chunk(&mut self, interp: &mut Interpreter, size_hint: usize) -> Result<bool> {
        if self.decoder.is_none() {
            return Err(unsupported(interp, "not readable"));
        }
        let before = if self.telling {
            let decoder = self.decoder.as_ref().expect("checked above");
            Some(decoder.getstate(interp)?)
        } else {
            None
        };
        let size_hint = if size_hint > 0 {
            (self.b2cratio.max(1.0) * size_hint as f64) as usize
        } else {
            0
        };
        let chunk = CHUNK_SIZE.max(size_hint) as i64;
        let buffer = self.buffer()?;
        let name = if self.has_read1 { "read1" } else { "read" };
        let input = method(interp, &buffer, name, &[Value::int(chunk)])?;
        let input = match input.kind() {
            ValueKind::Bytes(bytes) => bytes.as_slice().to_vec(),
            _ => match crate::builtin_modules::_bz2::buffer_arg(interp, &input) {
                Ok(bytes) => bytes.into_owned(),
                Err(_) => {
                    return Err(type_error(format!(
                        "underlying {name}() should have returned a bytes-like object, not '{}'",
                        value_type_name_str(&input)
                    )));
                }
            },
        };
        let mut eof = input.is_empty();
        let decoder = self.decoder.as_mut().expect("checked above");
        let decoded = decoder.decode(interp, &input, eof)?;
        let nchars = decoded.len();
        self.set_decoded(decoded);
        self.b2cratio = if nchars > 0 {
            input.len() as f64 / nchars as f64
        } else {
            0.0
        };
        if nchars > 0 {
            eof = false;
        }
        if let Some((mut dec_buffer, dec_flags)) = before {
            // At the snapshot point, len(dec_buffer) bytes before the read,
            // the next input to be decoded is dec_buffer + input_chunk.
            dec_buffer.extend_from_slice(&input);
            self.snapshot = Some((dec_flags, dec_buffer));
        }
        Ok(!eof)
    }

    fn read(&mut self, interp: &mut Interpreter, n: i64) -> Result<String> {
        let buffer = self.open_buffer(interp)?;
        if self.decoder.is_none() {
            return Err(unsupported(interp, "not readable"));
        }
        self.writeflush(interp)?;
        if n < 0 {
            // Read everything.
            let data = method(interp, &buffer, "read", &[])?;
            let data = read_result(interp, &data)?;
            let decoder = self.decoder.as_mut().expect("checked above");
            let decoded = decoder.decode(interp, &data, true)?;
            let mut result = self.get_decoded(None);
            result.extend(decoded);
            self.set_decoded(Vec::new());
            self.snapshot = None;
            return Ok(codepoints_to_string(&result));
        }
        let n = n as usize;
        let mut result = self.get_decoded(Some(n));
        let mut remaining = n - result.len();
        // Keep reading chunks until we have n characters to return.
        while remaining > 0 {
            if !self.read_chunk(interp, remaining)? {
                break;
            }
            let more = self.get_decoded(Some(remaining));
            remaining -= more.len();
            result.extend(more);
        }
        Ok(codepoints_to_string(&result))
    }

    /// `_PyIO_find_line_ending`: `(Some(end), _)` when a line ending is
    /// found, else `(None, consumed)`.
    fn find_line_ending(&self, chars: &[u32]) -> (Option<usize>, usize) {
        let len = chars.len();
        if self.readtranslate {
            // Newlines are already translated, only search for \n.
            return match chars.iter().position(|&c| c == LF) {
                Some(pos) => (Some(pos + 1), 0),
                None => (None, len),
            };
        }
        if self.readuniversal {
            // Universal newline search. Find any of \r, \r\n, \n.
            for (i, &c) in chars.iter().enumerate() {
                if c == LF {
                    return (Some(i + 1), 0);
                }
                if c == CR {
                    return if chars.get(i + 1) == Some(&LF) {
                        (Some(i + 2), 0)
                    } else {
                        (Some(i + 1), 0)
                    };
                }
            }
            return (None, len);
        }
        let nl = self.readnl.as_deref().unwrap_or(&[LF]);
        if nl.len() == 1 {
            return match chars.iter().position(|&c| c == nl[0]) {
                Some(pos) => (Some(pos + 1), 0),
                None => (None, len),
            };
        }
        if let Some(pos) = chars.windows(nl.len()).position(|w| w == nl) {
            return (Some(pos + nl.len()), 0);
        }
        let e = len.saturating_sub(nl.len() - 1);
        match chars[e..].iter().position(|&c| c == nl[0]) {
            Some(pos) => (None, e + pos),
            None => (None, len),
        }
    }

    /// `_textiowrapper_readline(limit)`.
    fn readline(&mut self, interp: &mut Interpreter, limit: i64) -> Result<String> {
        self.open_buffer(interp)?;
        self.writeflush(interp)?;
        let limit = usize::try_from(limit).ok();
        let mut chunks: Vec<u32> = Vec::new();
        let mut chunked = 0usize;
        let mut remaining: Option<Vec<u32>> = None;
        let mut found: Option<(Vec<u32>, usize, usize, usize)> = None;
        loop {
            // First, get some data if necessary.
            let mut res = true;
            while self.decoded.is_empty() {
                res = self.read_chunk(interp, 0)?;
                if !res {
                    break;
                }
            }
            if !res {
                // End of file.
                self.set_decoded(Vec::new());
                self.snapshot = None;
                break;
            }
            let (line, start, offset_to_buffer) = match remaining.take() {
                None => (self.decoded.clone(), self.decoded_used, 0),
                Some(rem) => {
                    let offset = rem.len();
                    let mut line = rem;
                    line.extend_from_slice(&self.decoded);
                    (line, 0, offset)
                }
            };
            let (ending, consumed) = self.find_line_ending(&line[start..]);
            if let Some(end) = ending {
                let mut endpos = end + start;
                if let Some(limit) = limit
                    && (endpos - start) + chunked >= limit
                {
                    endpos = start + limit - chunked;
                }
                found = Some((line, start, endpos, offset_to_buffer));
                break;
            }
            // We can put aside up to `endpos`.
            let mut endpos = consumed + start;
            if let Some(limit) = limit
                && (endpos - start) + chunked >= limit
            {
                // Didn't find line ending, but reached length limit.
                endpos = start + limit - chunked;
                found = Some((line, start, endpos, offset_to_buffer));
                break;
            }
            if endpos > start {
                // No line ending seen yet - put aside current data.
                chunks.extend_from_slice(&line[start..endpos]);
                chunked += endpos - start;
            }
            // There may be some remaining bytes we'll have to prepend to the
            // next chunk of data.
            if endpos < line.len() {
                remaining = Some(line[endpos..].to_vec());
            }
            // We have consumed the buffer.
            self.set_decoded(Vec::new());
        }
        let mut result = chunks;
        if let Some(rem) = remaining {
            result.extend(rem);
        }
        if let Some((line, start, endpos, offset_to_buffer)) = found {
            // Our line ends in the current buffer.
            self.decoded_used = endpos.saturating_sub(offset_to_buffer);
            result.extend_from_slice(&line[start..endpos]);
        }
        Ok(codepoints_to_string(&result))
    }

    fn write(&mut self, interp: &mut Interpreter, text: &str) -> Result<i64> {
        self.open_buffer(interp)?;
        let Some(encoder) = self.encoder.clone() else {
            return Err(unsupported(interp, "not writable"));
        };
        let textlen = pyrust_core::cesu8_codepoints(text).count() as i64;
        let haslf = ((self.writetranslate && self.writenl.is_some()) || self.line_buffering)
            && text.as_bytes().contains(&b'\n');
        let translated;
        let text = match &self.writenl {
            Some(nl) if haslf && self.writetranslate => {
                translated = text.replace("\n", nl);
                translated.as_str()
            }
            _ => text,
        };
        let text_needflush = self.write_through;
        let needflush = self.line_buffering && (haslf || text.as_bytes().contains(&b'\r'));
        let encoded = match self.encodefunc {
            Some(EncodeFunc::AsciiCompatible) if text.is_ascii() && text.len() <= CHUNK_SIZE => {
                Value::bytes(text.as_bytes().to_vec())
            }
            Some(EncodeFunc::Bom(native)) if !self.encoding_start_of_stream => {
                // Skip the BOM and use native byte ordering.
                method(
                    interp,
                    &Value::string(text),
                    "encode",
                    &[Value::string(native), self.errors.clone()],
                )?
            }
            _ => method(interp, &encoder, "encode", &[Value::string(text)])?,
        };
        if self.encodefunc.is_some() {
            self.encoding_start_of_stream = false;
        }
        let bytes = match encoded.kind() {
            ValueKind::Bytes(bytes) => bytes.as_slice().to_vec(),
            _ => {
                return Err(type_error(format!(
                    "encoder should return a bytes object, not '{}'",
                    value_type_name_str(&encoded)
                )));
            }
        };
        if self.pending.len() + bytes.len() > CHUNK_SIZE {
            // Prevent to concatenate more than chunk_size data.
            self.writeflush(interp)?;
        }
        self.pending.extend_from_slice(&bytes);
        if self.pending.len() >= CHUNK_SIZE || needflush || text_needflush {
            self.writeflush(interp)?;
        }
        if needflush {
            let buffer = self.buffer()?;
            method(interp, &buffer, "flush", &[])?;
        }
        self.set_decoded(Vec::new());
        self.snapshot = None;
        if let Some(decoder) = &mut self.decoder {
            decoder.reset(interp)?;
        }
        Ok(textlen)
    }

    fn flush(&mut self, interp: &mut Interpreter) -> Result<Value> {
        let buffer = self.open_buffer(interp)?;
        self.telling = self.seekable;
        self.writeflush(interp)?;
        method(interp, &buffer, "flush", &[])
    }

    /// `_textiowrapper_decoder_setstate`.
    fn decoder_setstate(&mut self, interp: &mut Interpreter, cookie: &Cookie) -> Result<()> {
        let Some(decoder) = &mut self.decoder else {
            return Ok(());
        };
        if cookie.start_pos == 0 && cookie.dec_flags == 0 {
            decoder.reset(interp)
        } else {
            decoder.setstate(interp, b"", cookie.dec_flags)
        }
    }

    /// `_textiowrapper_encoder_reset(start_of_stream)`.
    fn encoder_reset(&mut self, interp: &mut Interpreter, start_of_stream: bool) -> Result<()> {
        let Some(encoder) = self.encoder.clone() else {
            return Ok(());
        };
        if start_of_stream {
            method(interp, &encoder, "reset", &[])?;
        } else {
            method(interp, &encoder, "setstate", &[Value::int(0)])?;
        }
        self.encoding_start_of_stream = start_of_stream;
        Ok(())
    }

    fn tell(&mut self, interp: &mut Interpreter) -> Result<Value> {
        let buffer = self.open_buffer(interp)?;
        if !self.seekable {
            return Err(unsupported(interp, "underlying stream is not seekable"));
        }
        if !self.telling {
            return Err(PyError::named(
                "OSError",
                "telling position disabled by next() call",
            ));
        }
        self.writeflush(interp)?;
        self.flush(interp)?;
        let posobj = method(interp, &buffer, "tell", &[])?;
        let (Some(_), Some((dec_flags, next_input))) = (&self.decoder, self.snapshot.clone())
        else {
            return Ok(posobj);
        };
        let mut cookie = Cookie {
            start_pos: int_i64(&posobj).unwrap_or(0) - next_input.len() as i64,
            dec_flags,
            ..Cookie::default()
        };
        // How many decoded characters have been used up since the snapshot?
        if self.decoded_used == 0 {
            // We haven't moved from the snapshot point.
            return Ok(cookie.build());
        }
        let mut chars_to_skip = self.decoded_used as i64;
        let saved_state = self
            .decoder
            .as_ref()
            .expect("checked above")
            .getstate(interp)?;
        let result = self.reconstruct(interp, &mut cookie, &mut chars_to_skip, &next_input);
        let restore = self.decoder.as_mut().expect("checked above").setstate(
            interp,
            &saved_state.0,
            saved_state.1,
        );
        result?;
        restore?;
        // The returned cookie corresponds to the last safe start point.
        cookie.chars_to_skip = chars_to_skip;
        Ok(cookie.build())
    }

    /// The decoder walk of `_io_TextIOWrapper_tell_impl`.
    fn reconstruct(
        &mut self,
        interp: &mut Interpreter,
        cookie: &mut Cookie,
        chars_to_skip: &mut i64,
        next_input: &[u8],
    ) -> Result<()> {
        // Fast search for an acceptable start point, close to our current pos.
        let mut skip_bytes = (self.b2cratio * *chars_to_skip as f64) as i64;
        let mut skip_back = 1i64;
        while skip_bytes > 0 {
            // Decode up to temptative start point.
            self.decoder_setstate(interp, cookie)?;
            let end = (skip_bytes as usize).min(next_input.len());
            let decoder = self.decoder.as_mut().expect("tell checked the decoder");
            let n = decoder.decode(interp, &next_input[..end], false)?.len() as i64;
            if n <= *chars_to_skip {
                let (dec_buffer, dec_flags) = decoder.getstate(interp)?;
                if dec_buffer.is_empty() {
                    // Before pos and no bytes buffered in decoder => OK.
                    cookie.dec_flags = dec_flags;
                    *chars_to_skip -= n;
                    break;
                }
                // Skip back by buffered amount and reset heuristic.
                skip_bytes -= dec_buffer.len() as i64;
                skip_back = 1;
            } else {
                // We're too far ahead, skip back a bit.
                skip_bytes -= skip_back;
                skip_back *= 2;
            }
        }
        if skip_bytes <= 0 {
            skip_bytes = 0;
            self.decoder_setstate(interp, cookie)?;
        }
        // Note our initial start point.
        cookie.start_pos += skip_bytes;
        if *chars_to_skip == 0 {
            return Ok(());
        }
        // Feed the decoder one byte at a time, noting the nearest safe start
        // point before the current location.
        let mut chars_decoded = 0i64;
        let mut index = skip_bytes as usize;
        let decoder = self.decoder.as_mut().expect("tell checked the decoder");
        while index < next_input.len() {
            let n = decoder
                .decode(interp, &next_input[index..=index], false)?
                .len() as i64;
            chars_decoded += n;
            cookie.bytes_to_feed += 1;
            let (dec_buffer, dec_flags) = decoder.getstate(interp)?;
            if dec_buffer.is_empty() && chars_decoded <= *chars_to_skip {
                // Decoder buffer is empty, so this is a safe start point.
                cookie.start_pos += cookie.bytes_to_feed;
                *chars_to_skip -= chars_decoded;
                cookie.dec_flags = dec_flags;
                cookie.bytes_to_feed = 0;
                chars_decoded = 0;
            }
            if chars_decoded >= *chars_to_skip {
                break;
            }
            index += 1;
        }
        if index == next_input.len() {
            // We didn't get enough decoded data; signal EOF to get more.
            chars_decoded += decoder.decode(interp, b"", true)?.len() as i64;
            cookie.need_eof = true;
            if chars_decoded < *chars_to_skip {
                return Err(PyError::named(
                    "OSError",
                    "can't reconstruct logical file position",
                ));
            }
        }
        Ok(())
    }

    fn seek(&mut self, interp: &mut Interpreter, cookie_obj: Value, whence: i64) -> Result<Value> {
        let buffer = self.open_buffer(interp)?;
        if !self.seekable {
            return Err(unsupported(interp, "underlying stream is not seekable"));
        }
        let mut cookie_obj = cookie_obj;
        let is_zero = |interp: &mut Interpreter, v: &Value| -> Result<bool> {
            let eq = interp.eval_binary(v.clone(), crate::ast::BinaryOp::Eq, Value::int(0))?;
            truthy(interp, &eq)
        };
        match whence {
            1 => {
                if !is_zero(interp, &cookie_obj)? {
                    return Err(unsupported(interp, "can't do nonzero cur-relative seeks"));
                }
                // Seeking to the current position should attempt to sync the
                // underlying buffer with the current position.
                cookie_obj = self.tell(interp)?;
            }
            2 => {
                if !is_zero(interp, &cookie_obj)? {
                    return Err(unsupported(interp, "can't do nonzero end-relative seeks"));
                }
                self.flush(interp)?;
                self.set_decoded(Vec::new());
                self.snapshot = None;
                if let Some(decoder) = &mut self.decoder {
                    decoder.reset(interp)?;
                }
                let res = method(interp, &buffer, "seek", &[Value::int(0), Value::int(2)])?;
                if self.encoder.is_some() {
                    // If seek() == 0, we are at the start of stream.
                    let start = is_zero(interp, &res)?;
                    self.encoder_reset(interp, start)?;
                }
                return Ok(res);
            }
            0 => {}
            _ => {
                return Err(value_error(format!(
                    "invalid whence ({whence}, should be 0, 1 or 2)"
                )));
            }
        }
        let negative = {
            let lt =
                interp.eval_binary(cookie_obj.clone(), crate::ast::BinaryOp::Lt, Value::int(0))?;
            truthy(interp, &lt)?
        };
        if negative {
            let shown = repr_of(interp, &cookie_obj)?;
            return Err(value_error(format!("negative seek position {shown}")));
        }
        self.flush(interp)?;
        // The strategy of seek() is to go back to the safe start point and
        // replay the effect of read(chars_to_skip) from there.
        let cookie_index = index_of(interp, &cookie_obj)?;
        let cookie = Cookie::parse(&cookie_index)?;
        // Seek back to the safe start point.
        method(interp, &buffer, "seek", &[Value::int(cookie.start_pos)])?;
        self.set_decoded(Vec::new());
        self.snapshot = None;
        // Restore the decoder to its state from the safe start point.
        self.decoder_setstate(interp, &cookie)?;
        if cookie.chars_to_skip != 0 {
            // Just like _read_chunk, feed the decoder and save a snapshot.
            let input = method(interp, &buffer, "read", &[Value::int(cookie.bytes_to_feed)])?;
            let ValueKind::Bytes(input) = input.kind() else {
                return Err(type_error(format!(
                    "underlying read() should have returned a bytes object, not '{}'",
                    value_type_name_str(&input)
                )));
            };
            let input = input.as_slice().to_vec();
            self.snapshot = Some((cookie.dec_flags, input.clone()));
            let decoder = self
                .decoder
                .as_mut()
                .ok_or_else(|| unsupported(interp, "not readable"))?;
            let decoded = decoder.decode(interp, &input, cookie.need_eof)?;
            self.set_decoded(decoded);
            // Skip chars_to_skip of the decoded characters.
            if (self.decoded.len() as i64) < cookie.chars_to_skip {
                return Err(PyError::named(
                    "OSError",
                    "can't restore logical file position",
                ));
            }
            self.decoded_used = cookie.chars_to_skip as usize;
        } else {
            self.snapshot = Some((cookie.dec_flags, Vec::new()));
        }
        // Finally, reset the encoder (merely useful for proper BOM handling).
        self.encoder_reset(interp, cookie.start_pos == 0 && cookie.dec_flags == 0)?;
        Ok(cookie_obj)
    }
}

// ── Methods ──────────────────────────────────────────────────────────────────

pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "read")?;
    let n = match one_optional(args, "read")? {
        Some(v) => optional_ssize(interp, &v)?,
        None => -1,
    };
    let text = with_text(&this, |st| st.read(interp, n))?;
    Ok(Value::string(&text))
}

pub(super) fn readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "readline")?;
    let size = match one_optional(args, "readline")? {
        Some(v) => super::support::ssize_of(interp, &v)?,
        None => -1,
    };
    let line = with_text(&this, |st| st.readline(interp, size))?;
    Ok(Value::string(&line))
}

pub(super) fn write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "write")?;
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(
            "TextIOWrapper.write() takes no keyword arguments",
        ));
    }
    if args.len() != 2 {
        return Err(type_error(format!(
            "TextIOWrapper.write() takes exactly one argument ({} given)",
            args.len() - 1
        )));
    }
    let Some(text) = str_text(&args[1].value) else {
        return Err(type_error(format!(
            "write() argument must be str, not {}",
            value_type_name_str(&args[1].value)
        )));
    };
    let n = with_text(&this, |st| st.write(interp, &text))?;
    Ok(Value::int(n))
}

pub(super) fn flush(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "flush")?;
    with_text(&this, |st| st.flush(interp))
}

pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "close")?;
    let buffer = with_text(&this, |st| st.buffer())?;
    let closed = interp.get_attr(&buffer, "closed")?;
    if truthy(interp, &closed)? {
        return Ok(Value::none());
    }
    let flushed = with_text(&this, |st| st.flush(interp));
    let closed = method(interp, &buffer, "close", &[]);
    flushed?;
    closed
}

pub(super) fn closed(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let buffer = with_text(this, |st| st.buffer())?;
    interp.get_attr(&buffer, "closed")
}

/// A method forwarded to the buffer after `CHECK_ATTACHED`.
pub(super) fn forward(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
) -> Result<Value> {
    let this = receiver(args, name)?;
    let buffer = with_text(&this, |st| st.buffer())?;
    method(interp, &buffer, name, &[])
}

pub(super) fn tell(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "tell")?;
    with_text(&this, |st| st.tell(interp))
}

pub(super) fn seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "seek")?;
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error("seek() takes no keyword arguments"));
    }
    let rest: Vec<Value> = args[1..].iter().map(|a| a.value.clone()).collect();
    if rest.is_empty() || rest.len() > 2 {
        return Err(type_error(format!(
            "seek expected at least 1 argument, got {}",
            rest.len()
        )));
    }
    let whence = match rest.get(1) {
        Some(v) => crate::builtin_modules::_bz2::c_int_arg(interp, v)?,
        None => 0,
    };
    let cookie = rest[0].clone();
    with_text(&this, |st| st.seek(interp, cookie, whence))
}

pub(super) fn truncate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "truncate")?;
    let pos = one_optional(args, "truncate")?.unwrap_or_else(Value::none);
    let buffer = with_text(&this, |st| {
        st.buffer()?;
        st.flush(interp)?;
        st.buffer()
    })?;
    method(interp, &buffer, "truncate", &[pos])
}

pub(super) fn detach(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "detach")?;
    with_text(&this, |st| {
        st.buffer()?;
        st.flush(interp)?;
        Ok(st.buffer.take().unwrap_or_else(Value::none))
    })
}

pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__next__")?;
    let line = with_text(&this, |st| {
        st.buffer()?;
        st.telling = false;
        let line = st.readline(interp, -1);
        if !matches!(&line, Ok(text) if !text.is_empty()) {
            // Reached EOF (or failed).
            st.snapshot = None;
            st.telling = st.seekable;
        }
        line
    })?;
    if line.is_empty() {
        return Err(PyError::named("StopIteration", String::new()));
    }
    Ok(Value::string(&line))
}

fn check_closed_attr(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let closed = interp.get_attr(this, "closed")?;
    if truthy(interp, &closed)? {
        return Err(io_closed_error());
    }
    Ok(())
}

pub(super) fn iter_self(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__iter__")?;
    check_closed_attr(interp, &this)?;
    Ok(this)
}

pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__exit__")?;
    method(interp, &this, "close", &[])
}

/// `IOBase.readlines(hint=-1)`.
pub(super) fn readlines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "readlines")?;
    let hint = match one_optional(args, "readlines")? {
        Some(v) => optional_ssize(interp, &v)?,
        None => -1,
    };
    let mut lines = Vec::new();
    let mut length = 0i64;
    let mut iter = ConsumerIterator::new(interp, &this)?;
    while let Some(line) = iter.next(interp)? {
        let line_length =
            str_text(&line).map_or(0, |s| pyrust_core::cesu8_codepoints(&s).count() as i64);
        lines.push(line);
        if hint > 0 {
            if line_length > hint - length {
                break;
            }
            length += line_length;
        }
    }
    Ok(Value::list(lines))
}

/// `IOBase.writelines(lines)`.
pub(super) fn writelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "writelines")?;
    let Some(lines) = args.get(1).map(|a| a.value.clone()) else {
        return Err(type_error(
            "writelines() takes exactly one argument (0 given)",
        ));
    };
    check_closed_attr(interp, &this)?;
    let mut iter = ConsumerIterator::new(interp, &lines)?;
    let write = interp.get_attr(&this, "write")?;
    while let Some(line) = iter.next(interp)? {
        call(interp, write.clone(), &[line])?;
    }
    Ok(Value::none())
}

pub(super) fn del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__del__")?;
    let Ok(buffer) = with_text(&this, |st| st.buffer()) else {
        return Ok(Value::none());
    };
    let closed = swallow(|| {
        let closed = interp.get_attr(&buffer, "closed")?;
        truthy(interp, &closed)
    });
    if closed == Some(false) {
        swallow(|| method(interp, &this, "close", &[]));
    }
    Ok(Value::none())
}

pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__repr__")?;
    let mut out = String::from("<_io.TextIOWrapper");
    if let Some(name) = getattr_opt(interp, &this, "name")? {
        out.push_str(&format!(" name={}", repr_of(interp, &name)?));
    }
    if let Some(mode) = getattr_opt(interp, &this, "mode")? {
        out.push_str(&format!(" mode={}", repr_of(interp, &mode)?));
    }
    let encoding = with_text(&this, |st| Ok(st.encoding.clone()))?;
    out.push_str(&format!(" encoding={}>", repr_of(interp, &encoding)?));
    Ok(Value::string(&out))
}

pub(super) fn name(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let buffer = with_text(this, |st| st.buffer())?;
    interp.get_attr(&buffer, "name")
}

pub(super) fn encoding(this: &Value) -> Result<Value> {
    with_text(this, |st| Ok(st.encoding.clone()))
}

pub(super) fn errors(this: &Value) -> Result<Value> {
    with_text(this, |st| Ok(st.errors.clone()))
}

pub(super) fn newlines(this: &Value) -> Result<Value> {
    with_text(this, |st| {
        Ok(st
            .decoder
            .as_ref()
            .map_or_else(Value::none, Decoder::newlines))
    })
}

pub(super) fn buffer(this: &Value) -> Result<Value> {
    with_text(this, |st| Ok(st.buffer.clone().unwrap_or_else(Value::none)))
}

pub(super) fn line_buffering(this: &Value) -> Result<Value> {
    with_text(this, |st| Ok(Value::bool_(st.line_buffering)))
}

pub(super) fn write_through(this: &Value) -> Result<Value> {
    with_text(this, |st| Ok(Value::bool_(st.write_through)))
}
