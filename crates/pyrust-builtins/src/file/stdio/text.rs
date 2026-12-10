//! The text layer of a standard stream: CPython 3.12.3's `TextIOWrapper`
//! (`Modules/_io/textio.c`) over the stream's buffered layer.
//!
//! Writes encode and hand the bytes straight to the process handle (the
//! previous native writers flushed after every `write()`, and so does this
//! layer).  Reads decode one stdin line at a time into `decoded`, CPython's
//! `decoded_chars`; mixing text and `.buffer` reads therefore loses at most
//! the rest of one line to the text layer, where CPython can lose a whole
//! 8 KiB chunk.

use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_core::{BuiltinState, PyError, Result, Value, ValueKind};

use super::host::{builtin_codec_name, is_ascii_compatible_codec};
use super::{
    StdioHost, StdioKind, StdioState, at_most_one, binary, char_count, char_offset, no_args,
    no_kwargs, one_arg, optional_ssize, os_io, ssize, str_value, type_error, type_name_of,
    unsupported, value_error,
};

const OWNER: &str = "TextIOWrapper";

/// The `newline` a standard stream starts with.
///
/// CPython's `create_stdio` uses `None` on Windows (universal newlines on
/// read, `\n` written as `\r\n`) and `"\n"` elsewhere (no translation).
const DEFAULT_NEWLINE: Option<&str> = if cfg!(windows) { None } else { Some("\n") };

/// `IncrementalNewlineDecoder.seennl` bits.
const SEEN_LF: u8 = 1;
const SEEN_CR: u8 = 2;
const SEEN_CRLF: u8 = 4;

/// The text-layer state (`textio` in `textio.c`).
pub(super) struct TextState {
    /// `encoding` as given (startup or `reconfigure`).
    encoding: String,
    /// The codec the stream encodes and decodes with (`CodecInfo.name` when
    /// known).
    codec: String,
    /// `codec` is UTF-8: text without lone surrogates is written as is.
    utf8: bool,
    /// `codec` maps ASCII `0x00..=0x7F` 1:1 in both directions.
    ascii_compat: bool,
    errors: String,
    /// `readnl`: `None` for `newline=None`, otherwise the newline string.
    newline: Option<&'static str>,
    readuniversal: bool,
    readtranslate: bool,
    writetranslate: bool,
    writenl: Option<&'static str>,
    /// `None` until set: the startup default is computed on first read.
    line_buffering: Option<bool>,
    write_through: bool,
    chunk_size: i64,
    detached: bool,
    /// The `.buffer` object, built on first use.
    buffer: Option<Value>,
    /// `decoded_chars`: decoded text not yet returned (`None` is `NULL`).
    decoded: Option<String>,
    /// `IncrementalNewlineDecoder.seennl` for universal-newline reads.
    seennl: u8,
    /// The instance `__dict__` (`mode` lives here, as in CPython).
    attrs: IndexMap<String, Value>,
}

impl TextState {
    pub(super) fn new(kind: StdioKind, encoding: &str, errors: &str, write_through: bool) -> Self {
        let mode = if kind.readable() { "r" } else { "w" };
        let mut attrs = IndexMap::new();
        attrs.insert("mode".to_string(), Value::string(mode));
        let mut state = Self {
            encoding: String::new(),
            codec: String::new(),
            utf8: true,
            ascii_compat: true,
            errors: errors.to_string(),
            newline: DEFAULT_NEWLINE,
            readuniversal: false,
            readtranslate: false,
            writetranslate: true,
            writenl: None,
            line_buffering: if write_through { Some(false) } else { None },
            write_through,
            chunk_size: 8192,
            detached: false,
            buffer: None,
            decoded: None,
            seennl: 0,
            attrs,
        };
        state.set_codec(encoding, encoding);
        state.set_newline(DEFAULT_NEWLINE);
        state
    }

    pub(super) fn encoding(&self) -> &str {
        &self.encoding
    }

    /// Use `encoding` as the reported encoding and `codec` (a codec name)
    /// for encoding and decoding.
    pub(super) fn set_codec(&mut self, encoding: &str, codec: &str) {
        self.encoding = encoding.to_string();
        self.codec = builtin_codec_name(codec).map_or_else(|| codec.to_string(), str::to_string);
        self.utf8 = self.codec == "utf-8";
        self.ascii_compat = is_ascii_compatible_codec(&self.codec);
    }

    /// `set_newline`.
    fn set_newline(&mut self, newline: Option<&'static str>) {
        self.newline = newline;
        self.readuniversal = matches!(newline, None | Some(""));
        self.readtranslate = newline.is_none();
        self.writetranslate = newline != Some("");
        self.writenl = match newline {
            Some(nl) if !self.readuniversal => (nl != "\n").then_some(nl),
            _ if cfg!(windows) => Some("\r\n"),
            _ => None,
        };
    }

    /// The newline written for `\n`, when writes translate it.
    fn write_newline(&self) -> Option<&'static str> {
        if self.writetranslate {
            self.writenl
        } else {
            None
        }
    }

    /// The byte end of the first complete line of `text`, if it has one.
    fn line_end(&self, text: &str) -> Option<usize> {
        let bytes = text.as_bytes();
        if self.readtranslate {
            return bytes.iter().position(|&b| b == b'\n').map(|at| at + 1);
        }
        if self.readuniversal {
            let at = bytes.iter().position(|&b| b == b'\r' || b == b'\n')?;
            if bytes[at] == b'\n' {
                return Some(at + 1);
            }
            // A `\r` ends a line unless `\n` follows; at the end of the text
            // the next chunk decides.
            return match bytes.get(at + 1) {
                Some(b'\n') => Some(at + 2),
                Some(_) => Some(at + 1),
                None => None,
            };
        }
        let nl = self.newline.unwrap_or("\n");
        text.find(nl).map(|at| at + nl.len())
    }

    /// Newline bookkeeping and translation of freshly decoded text
    /// (`IncrementalNewlineDecoder.decode`).
    fn absorb(&mut self, text: String) -> String {
        if !self.readuniversal {
            return text;
        }
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            match bytes[at] {
                b'\r' if bytes.get(at + 1) == Some(&b'\n') => {
                    self.seennl |= SEEN_CRLF;
                    at += 2;
                    continue;
                }
                b'\r' => self.seennl |= SEEN_CR,
                b'\n' => self.seennl |= SEEN_LF,
                _ => {}
            }
            at += 1;
        }
        if self.readtranslate && text.contains('\r') {
            return text.replace("\r\n", "\n").replace('\r', "\n");
        }
        text
    }

    /// The `newlines` attribute.
    fn newlines(&self) -> Value {
        if !self.readuniversal {
            return Value::none();
        }
        let names: Vec<&str> = [(SEEN_CR, "\r"), (SEEN_LF, "\n"), (SEEN_CRLF, "\r\n")]
            .iter()
            .filter(|(bit, _)| self.seennl & bit != 0)
            .map(|(_, name)| *name)
            .collect();
        match names.as_slice() {
            [] => Value::none(),
            [one] => Value::string(*one),
            many => Value::tuple(many.iter().map(|name| Value::string(*name)).collect()),
        }
    }

    /// Remove and return the first `end` bytes of `decoded`.
    fn take_decoded(&mut self, end: usize) -> String {
        let decoded = self.decoded.get_or_insert_with(String::new);
        let rest = decoded.split_off(end);
        std::mem::replace(decoded, rest)
    }
}

// ── State access ─────────────────────────────────────────────────────────────

fn with_state<R>(state: &BuiltinState, f: impl FnOnce(&StdioState) -> R) -> R {
    let borrow = state.borrow();
    f(borrow
        .downcast_ref::<StdioState>()
        .expect("stdio: bad text state"))
}

fn with_state_mut<R>(state: &BuiltinState, f: impl FnOnce(&mut StdioState) -> R) -> R {
    let mut borrow = state.borrow_mut();
    f(borrow
        .downcast_mut::<StdioState>()
        .expect("stdio: bad text state"))
}

fn detached_error() -> PyError {
    value_error("underlying buffer has been detached")
}

/// `CHECK_CLOSED` of the text layer.
fn closed_error() -> PyError {
    value_error("I/O operation on closed file.")
}

/// The raw layer's closed check (no final period).
fn raw_closed_error() -> PyError {
    value_error("I/O operation on closed file")
}

/// `CHECK_ATTACHED`.
fn check_attached(s: &StdioState) -> Result<()> {
    if s.text.detached {
        return Err(detached_error());
    }
    Ok(())
}

/// `CHECK_ATTACHED` and `CHECK_CLOSED`.
fn check_open(s: &StdioState) -> Result<()> {
    check_attached(s)?;
    if s.shared.closed.get() {
        return Err(closed_error());
    }
    Ok(())
}

/// The checks every read starts with.
fn check_readable(s: &StdioState) -> Result<()> {
    check_open(s)?;
    if !s.kind.readable() {
        return Err(unsupported("not readable"));
    }
    Ok(())
}

/// The `.buffer` object of `s`, built on first use.
fn buffer_of(s: &mut StdioState) -> Value {
    if let Some(buffer) = &s.text.buffer {
        return buffer.clone();
    }
    let buffer = binary::make_layer(Rc::clone(&s.shared), s.shared.has_buffer_layer());
    s.text.buffer = Some(buffer.clone());
    buffer
}

// ── Attributes ───────────────────────────────────────────────────────────────

pub(super) fn getattr(state: &BuiltinState, name: &str) -> Option<Value> {
    with_state_mut(state, |s| {
        Some(match name {
            "name" => Value::string(s.kind.name()),
            "encoding" => Value::string(&s.text.encoding),
            "errors" => Value::string(&s.text.errors),
            "line_buffering" => Value::bool_(line_buffering(s)),
            "write_through" => Value::bool_(s.text.write_through),
            "newlines" => s.text.newlines(),
            "closed" => Value::bool_(s.shared.closed.get()),
            "buffer" => {
                if s.text.detached {
                    Value::none()
                } else {
                    buffer_of(s)
                }
            }
            "_CHUNK_SIZE" => Value::int(s.text.chunk_size),
            _ => return s.text.attrs.get(name).cloned(),
        })
    })
}

/// `line_buffering`: CPython sets it for stderr and for a tty stdin/stdout
/// when stdio is buffered.
fn line_buffering(s: &mut StdioState) -> bool {
    if let Some(value) = s.text.line_buffering {
        return value;
    }
    let value = s.kind == StdioKind::Stderr || os_io::is_terminal(s.kind);
    s.text.line_buffering = Some(value);
    value
}

/// The read-only members (`readonly attribute`) and getsets without a
/// setter (`is not writable`).
fn readonly_error(name: &str) -> Option<PyError> {
    match name {
        "encoding" | "buffer" | "line_buffering" | "write_through" => Some(PyError::named(
            "AttributeError",
            "readonly attribute".to_string(),
        )),
        "errors" | "newlines" | "name" | "closed" => Some(PyError::named(
            "AttributeError",
            format!("attribute '{name}' of '_io.TextIOWrapper' objects is not writable"),
        )),
        _ => None,
    }
}

pub(super) fn setattr(
    state: &BuiltinState,
    name: &str,
    value: Value,
    host: &mut dyn StdioHost,
) -> Result<()> {
    if let Some(error) = readonly_error(name) {
        return Err(error);
    }
    if name == "_CHUNK_SIZE" {
        let size = ssize(host, &value)?;
        if size <= 0 {
            return Err(value_error("a strictly positive integer is required"));
        }
        with_state_mut(state, |s| s.text.chunk_size = size);
        return Ok(());
    }
    with_state_mut(state, |s| {
        s.text.attrs.insert(name.to_string(), value);
    });
    Ok(())
}

pub(super) fn delete_attr(state: &BuiltinState, name: &str) -> Result<()> {
    if let Some(error) = readonly_error(name) {
        return Err(error);
    }
    if name == "_CHUNK_SIZE" {
        return Err(PyError::named(
            "AttributeError",
            "cannot delete attribute".to_string(),
        ));
    }
    with_state_mut(state, |s| match s.text.attrs.shift_remove(name) {
        Some(_) => Ok(()),
        None => Err(PyError::attribute_error(
            format!("'_io.TextIOWrapper' object has no attribute '{name}'"),
            Some(name.to_string()),
            None,
        )),
    })
}

/// `textiowrapper_repr`.
pub(super) fn repr(state: &BuiltinState) -> String {
    with_state(state, |s| {
        let mut out = String::from("<_io.TextIOWrapper");
        if !s.text.detached {
            out.push_str(&format!(" name='{}'", s.kind.name()));
        }
        if let Some(mode) = s.text.attrs.get("mode") {
            out.push_str(&format!(" mode={}", mode.repr_raw()));
        }
        out.push_str(&format!(
            " encoding={}>",
            Value::string(&s.text.encoding).repr_raw()
        ));
        out
    })
}

pub(super) fn has_method(name: &str) -> bool {
    matches!(
        name,
        "write"
            | "writelines"
            | "flush"
            | "fileno"
            | "isatty"
            | "read"
            | "readline"
            | "readlines"
            | "readable"
            | "writable"
            | "seekable"
            | "reconfigure"
            | "close"
            | "detach"
            | "tell"
            | "seek"
            | "truncate"
            | "__enter__"
            | "__exit__"
            | "__iter__"
            | "__next__"
    )
}

// ── Writing ──────────────────────────────────────────────────────────────────

/// What a write needs from the state, read before any host call.
struct WritePlan {
    kind: StdioKind,
    codec: String,
    utf8: bool,
    ascii_compat: bool,
    errors: String,
    newline: Option<&'static str>,
    write_through: bool,
}

fn write_plan(state: &BuiltinState) -> Result<WritePlan> {
    with_state(state, |s| {
        check_open(s)?;
        if s.kind.readable() {
            return Err(unsupported("not writable"));
        }
        Ok(WritePlan {
            kind: s.kind,
            codec: s.text.codec.clone(),
            utf8: s.text.utf8,
            ascii_compat: s.text.ascii_compat,
            errors: s.text.errors.clone(),
            newline: s.text.write_newline(),
            write_through: s.text.write_through,
        })
    })
}

/// The codec an encoder for a non-seekable stream uses: `utf-16` and
/// `utf-32` write no BOM there and use the native byte order
/// (`encoding_start_of_stream` stays false).
fn stream_codec(codec: &str) -> &str {
    let little = cfg!(target_endian = "little");
    match codec {
        "utf-16" if little => "utf-16-le",
        "utf-16" => "utf-16-be",
        "utf-32" if little => "utf-32-le",
        "utf-32" => "utf-32-be",
        other => other,
    }
}

fn encode_piece(piece: &str, plan: &WritePlan, host: &mut dyn StdioHost) -> Result<Vec<u8>> {
    let translated;
    let text = match plan.newline {
        Some(nl) if piece.contains('\n') => {
            translated = piece.replace('\n', nl);
            translated.as_str()
        }
        _ => piece,
    };
    if (plan.utf8 && !pyrust_core::str_has_surrogates(text))
        || (plan.ascii_compat && text.is_ascii())
    {
        return Ok(text.as_bytes().to_vec());
    }
    host.encode(text, stream_codec(&plan.codec), &plan.errors)
}

/// Write `pieces` as consecutive `write()` calls, then flush when asked to
/// (or when the stream writes through).
pub(super) fn write_pieces(
    state: &BuiltinState,
    pieces: &[&str],
    flush: bool,
    host: &mut dyn StdioHost,
) -> Result<()> {
    // `print()`'s common case, UTF-8 with no newline translation, needs only
    // the handle: no codec state is copied out of the stream.
    let direct = with_state(state, |s| {
        check_open(s)?;
        if s.kind.readable() {
            return Err(unsupported("not writable"));
        }
        let direct = s.text.utf8 && s.text.write_newline().is_none();
        Ok(direct.then_some((s.kind, s.text.write_through)))
    })?;
    if let Some((kind, write_through)) = direct
        && !pieces
            .iter()
            .any(|piece| pyrust_core::str_has_surrogates(piece))
    {
        os_io::write_pieces(kind, pieces, flush || write_through, true);
        return Ok(());
    }
    let plan = write_plan(state)?;
    let flush = flush || plan.write_through;
    for piece in pieces {
        // An unencodable piece raises after the earlier pieces went out, as
        // CPython's pending buffer later flushes them.
        let encoded = encode_piece(piece, &plan, host)?;
        os_io::write_pieces(plan.kind, &[&encoded], false, false);
    }
    if flush {
        os_io::flush(plan.kind);
    }
    Ok(())
}

/// `write(text, /)`.
fn write(state: &BuiltinState, text: &Value, host: &mut dyn StdioHost) -> Result<Value> {
    let Some(text_value) = str_value(text) else {
        // CPython prints `None` (not `NoneType`) for a `None` argument.
        let shown = match text.kind() {
            ValueKind::None => "None".to_string(),
            _ => type_name_of(text),
        };
        return Err(type_error(format!(
            "write() argument must be str, not {shown}"
        )));
    };
    let piece = text_value.as_str().unwrap_or_default();
    write_pieces(state, &[piece], true, host)?;
    Ok(Value::int(char_count(piece) as i64))
}

/// `flush()`.
pub(super) fn flush(state: &BuiltinState) -> Result<()> {
    let kind = with_state(state, |s| {
        check_open(s)?;
        Ok::<_, PyError>(s.kind)
    })?;
    os_io::flush(kind);
    Ok(())
}

// ── Reading ──────────────────────────────────────────────────────────────────

/// What a read needs from the state, read before any host call.
struct ReadPlan {
    codec: String,
    utf8: bool,
    ascii_compat: bool,
    errors: String,
}

fn read_plan(state: &BuiltinState) -> Result<ReadPlan> {
    with_state(state, |s| {
        check_readable(s)?;
        Ok(ReadPlan {
            codec: s.text.codec.clone(),
            utf8: s.text.utf8,
            ascii_compat: s.text.ascii_compat,
            errors: s.text.errors.clone(),
        })
    })
}

fn decode(raw: &[u8], plan: &ReadPlan, host: &mut dyn StdioHost) -> Result<String> {
    if (plan.utf8 || (plan.ascii_compat && raw.is_ascii()))
        && let Ok(text) = std::str::from_utf8(raw)
    {
        return Ok(text.to_string());
    }
    host.decode(raw, &plan.codec, &plan.errors)
}

/// `textiowrapper_read_chunk`: decode one more stdin line into `decoded`.
/// Returns `false` at end of file.
fn read_chunk(state: &BuiltinState, plan: &ReadPlan, host: &mut dyn StdioHost) -> Result<bool> {
    let raw = os_io::read_line()?;
    if raw.is_empty() {
        return Ok(false);
    }
    let text = decode(&raw, plan, host)?;
    with_state_mut(state, |s| {
        let text = s.text.absorb(text);
        s.text
            .decoded
            .get_or_insert_with(String::new)
            .push_str(&text);
    });
    Ok(true)
}

/// `read(size=-1, /)`.
fn read(state: &BuiltinState, size: i64, host: &mut dyn StdioHost) -> Result<Value> {
    let plan = read_plan(state)?;
    if size < 0 {
        let raw = os_io::read_to_end()?;
        let text = decode(&raw, &plan, host)?;
        return Ok(with_state_mut(state, |s| {
            let text = s.text.absorb(text);
            let mut out = s.text.decoded.take().unwrap_or_default();
            out.push_str(&text);
            Value::string(out)
        }));
    }
    let wanted = size as usize;
    loop {
        let have = with_state(state, |s| s.text.decoded.as_deref().map_or(0, char_count));
        if have >= wanted || !read_chunk(state, &plan, host)? {
            break;
        }
    }
    Ok(with_state_mut(state, |s| match s.text.decoded.as_deref() {
        None => Value::string(""),
        Some(decoded) => {
            let end = char_offset(decoded, wanted);
            Value::string(s.text.take_decoded(end))
        }
    }))
}

/// `_textiowrapper_readline(limit)` as a Rust string.
fn readline(state: &BuiltinState, limit: i64, host: &mut dyn StdioHost) -> Result<String> {
    let plan = read_plan(state)?;
    loop {
        let has_text = with_state(state, |s| {
            s.text.decoded.as_deref().is_some_and(|d| !d.is_empty())
        });
        if has_text {
            let line = with_state_mut(state, |s| {
                let decoded = s.text.decoded.as_deref().unwrap_or("");
                let limit_end = (limit >= 0).then(|| char_offset(decoded, limit as usize));
                let end = match (s.text.line_end(decoded), limit_end) {
                    (Some(end), Some(cap)) => Some(end.min(cap)),
                    (Some(end), None) => Some(end),
                    // No line ending yet, but the length limit is reached.
                    (None, Some(cap))
                        if cap < decoded.len() || char_count(decoded) == limit as usize =>
                    {
                        Some(cap)
                    }
                    (None, _) => None,
                };
                end.map(|end| s.text.take_decoded(end))
            });
            if let Some(line) = line {
                return Ok(line);
            }
        }
        if !read_chunk(state, &plan, host)? {
            // End of file: the rest is the last line.
            return Ok(with_state_mut(state, |s| {
                s.text.decoded.take().unwrap_or_default()
            }));
        }
    }
}

pub(super) fn readline_value(
    state: &BuiltinState,
    limit: i64,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    readline(state, limit, host).map(Value::string)
}

/// `__next__`: the next line, or `None` (`StopIteration`) at end of file.
pub(super) fn next_line(state: &BuiltinState, host: &mut dyn StdioHost) -> Result<Option<Value>> {
    let line = readline(state, -1, host)?;
    if line.is_empty() {
        return Ok(None);
    }
    Ok(Some(Value::string(line)))
}

/// `IOBase.readlines(hint=-1, /)`.
fn readlines(state: &BuiltinState, hint: i64, host: &mut dyn StdioHost) -> Result<Value> {
    with_state(state, check_open)?;
    let mut lines = Vec::new();
    let mut total = 0usize;
    loop {
        let line = readline(state, -1, host)?;
        if line.is_empty() {
            break;
        }
        total += char_count(&line);
        lines.push(Value::string(line));
        if hint > 0 && total > hint as usize {
            break;
        }
    }
    Ok(Value::list(lines))
}

// ── reconfigure ──────────────────────────────────────────────────────────────

/// `validate_newline`, returning the static spelling.
fn static_newline(newline: &str) -> Result<&'static str> {
    match newline {
        "" => Ok(""),
        "\n" => Ok("\n"),
        "\r" => Ok("\r"),
        "\r\n" => Ok("\r\n"),
        other => Err(value_error(&format!("illegal newline value: {other}"))),
    }
}

/// `convert_optional_bool`: `None` keeps `current`, anything else goes
/// through `PyLong_AsLong`.
fn optional_bool(host: &mut dyn StdioHost, value: Option<&Value>, current: bool) -> Result<bool> {
    match value {
        None => Ok(current),
        Some(v) if v.is_none() => Ok(current),
        Some(v) => Ok(ssize(host, v)? != 0),
    }
}

/// `reconfigure(*, encoding=None, errors=None, newline=None,
/// line_buffering=None, write_through=None)`.
fn reconfigure(
    state: &BuiltinState,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    if !args.is_empty() {
        return Err(type_error(
            "reconfigure() takes no positional arguments".to_string(),
        ));
    }
    const NAMES: [&str; 5] = [
        "encoding",
        "errors",
        "newline",
        "line_buffering",
        "write_through",
    ];
    if let Some(name) = kwargs.keys().find(|name| !NAMES.contains(&name.as_str())) {
        return Err(type_error(format!(
            "'{name}' is an invalid keyword argument for reconfigure()"
        )));
    }
    // Argument Clinic's `str(accept={str, NoneType})` converters.
    let text_arg = |arg: &str| -> Result<Option<Value>> {
        match kwargs.get(arg) {
            None => Ok(None),
            Some(value) if value.is_none() => Ok(None),
            Some(value) => str_value(value).map(Some).ok_or_else(|| {
                type_error(format!(
                    "reconfigure() argument '{arg}' must be str or None, not {}",
                    type_name_of(value)
                ))
            }),
        }
    };
    let encoding = text_arg("encoding")?;
    let errors = text_arg("errors")?;
    let newline_text = text_arg("newline")?;
    let newline_given = kwargs.contains_key("newline");
    let encoding = encoding.as_ref().and_then(Value::as_str);
    let errors = errors.as_ref().and_then(Value::as_str);
    let changes_codec = encoding.is_some() || errors.is_some() || newline_given;
    let (current_lb, current_wt) = with_state_mut(state, |s| {
        // Check if something is in the read buffer.
        if s.text.decoded.is_some() && changes_codec {
            return Err(unsupported(
                "It is not possible to set the encoding or newline of stream after the first read",
            ));
        }
        Ok((line_buffering(s), s.text.write_through))
    })?;
    let newline = match (newline_given, newline_text.as_ref().and_then(Value::as_str)) {
        (false, _) => None,
        (true, Some(text)) => Some(Some(static_newline(text)?)),
        (true, None) => Some(None),
    };
    let line_buffering = optional_bool(host, kwargs.get("line_buffering"), current_lb)?;
    let write_through = optional_bool(host, kwargs.get("write_through"), current_wt)?;
    flush(state)?;
    if let Some(newline) = newline {
        with_state_mut(state, |s| s.text.set_newline(newline));
    }
    // `textiowrapper_change_encoding`.
    if changes_codec {
        let (current_encoding, current_errors) =
            with_state(state, |s| (s.text.encoding.clone(), s.text.errors.clone()));
        let (name, errors) = match encoding {
            None => (
                current_encoding,
                errors.map_or(current_errors, str::to_string),
            ),
            Some(name) => {
                let name = if name == "locale" {
                    host.locale_encoding()?
                } else {
                    name.to_string()
                };
                (name, errors.unwrap_or("strict").to_string())
            }
        };
        let codec = host.lookup_text_encoding(&name)?;
        with_state_mut(state, |s| {
            s.text.set_codec(&name, &codec);
            s.text.errors = errors;
        });
    }
    with_state_mut(state, |s| {
        s.text.line_buffering = Some(line_buffering);
        s.text.write_through = write_through;
    });
    Ok(Value::none())
}

// ── Other methods ────────────────────────────────────────────────────────────

/// `close()`: flush, then close the layers below.
fn close(state: &BuiltinState) -> Result<Value> {
    let closed = with_state(state, |s| {
        check_attached(s)?;
        Ok::<_, PyError>(s.shared.closed.get())
    })?;
    if closed {
        return Ok(Value::none());
    }
    let flushed = flush(state);
    with_state(state, |s| s.shared.closed.set(true));
    flushed?;
    Ok(Value::none())
}

/// `detach()`: hand out the buffer and leave this wrapper unusable.
fn detach(state: &BuiltinState) -> Result<Value> {
    with_state(state, check_attached)?;
    flush(state)?;
    Ok(with_state_mut(state, |s| {
        let buffer = buffer_of(s);
        s.text.buffer = None;
        s.text.detached = true;
        buffer
    }))
}

/// `fileno()` / `isatty()` / `readable()` / `writable()` / `seekable()`,
/// which CPython forwards to the buffer (and on to the raw `FileIO`).
fn forwarded_query(state: &BuiltinState, method: &str) -> Result<Value> {
    with_state(state, |s| {
        check_attached(s)?;
        let closed = s.shared.closed.get();
        // `BufferedWriter.readable()` and `BufferedReader.writable()` are
        // `IOBase`'s constant `False`, which never checks `closed`.
        match method {
            "readable" if !s.kind.readable() => return Ok(Value::bool_(false)),
            "writable" if s.kind.readable() => return Ok(Value::bool_(false)),
            _ => {}
        }
        if closed {
            return Err(raw_closed_error());
        }
        Ok(match method {
            "fileno" => Value::int(s.kind.fd()),
            "isatty" => Value::bool_(os_io::is_terminal(s.kind)),
            "readable" | "writable" => Value::bool_(true),
            _ => Value::bool_(false),
        })
    })
}

/// `tell()` / `seek()`: the standard streams are not seekable.
fn not_seekable(state: &BuiltinState) -> Result<Value> {
    with_state(state, check_open)?;
    Err(unsupported("underlying stream is not seekable"))
}

/// `truncate(pos=None, /)`: flush, then the buffer's `truncate`.
fn truncate(
    receiver_state: &BuiltinState,
    pos: Option<Value>,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    with_state(receiver_state, check_attached)?;
    flush(receiver_state)?;
    let buffer = with_state_mut(receiver_state, buffer_of);
    let args = pos.into_iter().collect();
    super::call_stdio_method(&buffer, "truncate", args, &IndexMap::new(), host)
}

/// IOBase's `writelines(lines, /)`: `write()` every item.
fn writelines(state: &BuiltinState, lines: &Value, host: &mut dyn StdioHost) -> Result<Value> {
    with_state(state, check_open)?;
    for line in host.iterate(lines)? {
        write(state, &line, host)?;
    }
    Ok(Value::none())
}

pub(super) fn call_method(
    receiver: &Value,
    state: &BuiltinState,
    method: &str,
    args: Vec<Value>,
    kwargs: &IndexMap<String, Value>,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    match method {
        "write" => {
            let text = one_arg(OWNER, method, args, kwargs)?;
            write(state, &text, host)
        }
        "writelines" => {
            no_kwargs("_IOBase", method, kwargs)?;
            let lines = one_arg("_IOBase", method, args, kwargs)?;
            writelines(state, &lines, host)
        }
        "flush" => {
            no_args(OWNER, method, &args, kwargs)?;
            flush(state)?;
            Ok(Value::none())
        }
        "read" => {
            let size = at_most_one(OWNER, method, args, kwargs)?;
            let size = optional_ssize(host, size.as_ref())?;
            read(state, size, host)
        }
        "readline" => {
            let size = at_most_one(OWNER, method, args, kwargs)?;
            let limit = match size {
                Some(value) => ssize(host, &value)?,
                None => -1,
            };
            readline_value(state, limit, host)
        }
        "readlines" => {
            let hint = at_most_one("_IOBase", method, args, kwargs)?;
            let hint = optional_ssize(host, hint.as_ref())?;
            readlines(state, hint, host)
        }
        "__next__" => {
            no_args(OWNER, method, &args, kwargs)?;
            next_line(state, host)?.ok_or_else(|| PyError::named("StopIteration", String::new()))
        }
        "__iter__" => {
            no_args("_IOBase", method, &args, kwargs)?;
            with_state(state, check_open)?;
            Ok(receiver.clone())
        }
        "__enter__" => {
            no_args("_IOBase", method, &args, kwargs)?;
            with_state(state, check_open)?;
            Ok(receiver.clone())
        }
        "__exit__" => {
            no_kwargs("_IOBase", method, kwargs)?;
            close(state)
        }
        "close" => {
            no_args(OWNER, method, &args, kwargs)?;
            close(state)
        }
        "detach" => {
            no_args(OWNER, method, &args, kwargs)?;
            detach(state)
        }
        "reconfigure" => reconfigure(state, &args, kwargs, host),
        "fileno" | "isatty" | "readable" | "writable" | "seekable" => {
            no_args(OWNER, method, &args, kwargs)?;
            forwarded_query(state, method)
        }
        "tell" => {
            no_args(OWNER, method, &args, kwargs)?;
            not_seekable(state)
        }
        "seek" => {
            no_kwargs(OWNER, method, kwargs)?;
            match args.len() {
                0 => Err(type_error(format!(
                    "seek expected at least 1 argument, got {}",
                    args.len()
                ))),
                1 | 2 => not_seekable(state),
                n => Err(type_error(format!(
                    "seek expected at most 2 arguments, got {n}"
                ))),
            }
        }
        "truncate" => {
            let pos = at_most_one(OWNER, method, args, kwargs)?;
            truncate(state, pos, host)
        }
        _ => Err(PyError::attribute_error(
            format!("'_io.TextIOWrapper' object has no attribute '{method}'"),
            Some(method.to_string()),
            Some(receiver.clone()),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(newline: Option<&'static str>) -> TextState {
        let mut state = TextState::new(StdioKind::Stdin, "utf-8", "strict", false);
        state.set_newline(newline);
        state
    }

    #[test]
    fn newline_modes_match_set_newline() {
        let lf = state(Some("\n"));
        assert!(!lf.readuniversal && !lf.readtranslate);
        assert_eq!(lf.write_newline(), None);
        let cr = state(Some("\r"));
        assert_eq!(cr.write_newline(), Some("\r"));
        let crlf = state(Some("\r\n"));
        assert_eq!(crlf.write_newline(), Some("\r\n"));
        let untranslated = state(Some(""));
        assert!(untranslated.readuniversal && !untranslated.readtranslate);
        assert_eq!(untranslated.write_newline(), None);
        let universal = state(None);
        assert!(universal.readuniversal && universal.readtranslate);
        let expected = if cfg!(windows) { Some("\r\n") } else { None };
        assert_eq!(universal.write_newline(), expected);
    }

    #[test]
    fn line_ends_follow_the_newline_mode() {
        assert_eq!(state(Some("\n")).line_end("a\rb\nc"), Some(4));
        assert_eq!(state(Some("\r")).line_end("a\rb\nc"), Some(2));
        assert_eq!(state(Some("\r\n")).line_end("a\nb\r\nc"), Some(5));
        assert_eq!(state(Some("")).line_end("a\r\nb"), Some(3));
        assert_eq!(state(Some("")).line_end("a\rb"), Some(2));
        assert_eq!(state(Some("")).line_end("a\r"), None);
        assert_eq!(state(None).line_end("ab"), None);
    }

    #[test]
    fn universal_reads_translate_and_record_newlines() {
        let mut universal = state(None);
        let text = universal.absorb("x1\r\nx2\ny3\rz".to_string());
        assert_eq!(text, "x1\nx2\ny3\nz");
        let newlines = universal.newlines();
        let ValueKind::Tuple(items) = newlines.kind() else {
            panic!("three newline kinds must form a tuple");
        };
        let names: Vec<String> = items
            .iter()
            .map(|item| item.as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(names, ["\r", "\n", "\r\n"]);

        let mut untranslated = state(Some(""));
        assert_eq!(untranslated.absorb("a\r\n".to_string()), "a\r\n");
        assert_eq!(
            untranslated.newlines().as_str().map(str::to_string),
            Some("\r\n".to_string())
        );
        let mut lf = state(Some("\n"));
        assert_eq!(lf.absorb("a\r\n".to_string()), "a\r\n");
        assert!(lf.newlines().is_none());
    }

    #[test]
    fn utf16_streams_skip_the_bom() {
        let expected = if cfg!(target_endian = "little") {
            "utf-16-le"
        } else {
            "utf-16-be"
        };
        assert_eq!(stream_codec("utf-16"), expected);
        assert_eq!(stream_codec("iso8859-1"), "iso8859-1");
    }
}
