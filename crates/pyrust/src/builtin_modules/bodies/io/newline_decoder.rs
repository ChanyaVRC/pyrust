//! `io.IncrementalNewlineDecoder`: CPython 3.12.3's `nldecoder_object`
//! (`Modules/_io/textio.c`), plus the newline bookkeeping it shares with
//! `TextIOWrapper`'s native decoders ([`NewlineState`]).

use crate::builtin_modules::bz2::support::{int_i64, method, str_text, type_error};
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, error_type_name_str};
use crate::value::{Value, ValueKind};

use super::classes::{self, IoClass};
use super::iobase::no_args;

const SEEN_CR: u8 = 1;
const SEEN_LF: u8 = 2;
const SEEN_CRLF: u8 = 4;

/// The universal-newline state of a decoder: whether `\r` / `\r\n` are
/// translated, a held-back trailing `\r`, and the newline kinds seen.
#[derive(Clone, Default)]
pub(crate) struct NewlineState {
    pub(crate) translate: bool,
    pub(crate) pendingcr: bool,
    pub(crate) seennl: u8,
}

impl NewlineState {
    pub(crate) fn new(translate: bool) -> Self {
        Self {
            translate,
            pendingcr: false,
            seennl: 0,
        }
    }

    /// The post-processing of `_PyIncrementalNewlineDecoder_decode`.
    pub(crate) fn apply(&mut self, mut output: String, final_: bool) -> String {
        if self.pendingcr && (final_ || !output.is_empty()) {
            output.insert(0, '\r');
            self.pendingcr = false;
        }
        // Retain the last \r even when not translating data: then readline()
        // is sure to get \r\n in one pass.
        if !final_ && output.ends_with('\r') {
            output.pop();
            self.pendingcr = true;
        }
        let bytes = output.as_bytes();
        if memchr::memchr(b'\r', bytes).is_none() {
            if self.seennl & SEEN_LF == 0 && memchr::memchr(b'\n', bytes).is_some() {
                self.seennl |= SEEN_LF;
            }
            return output;
        }
        let mut seen = 0u8;
        if !self.translate {
            let mut i = 0;
            while i < bytes.len() {
                match bytes[i] {
                    b'\n' => seen |= SEEN_LF,
                    b'\r' => {
                        if bytes.get(i + 1) == Some(&b'\n') {
                            seen |= SEEN_CRLF;
                            i += 1;
                        } else {
                            seen |= SEEN_CR;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            self.seennl |= seen;
            return output;
        }
        let mut translated = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\n' => {
                    seen |= SEEN_LF;
                    translated.push(b'\n');
                }
                b'\r' => {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        seen |= SEEN_CRLF;
                        i += 1;
                    } else {
                        seen |= SEEN_CR;
                    }
                    translated.push(b'\n');
                }
                other => translated.push(other),
            }
            i += 1;
        }
        self.seennl |= seen;
        // SAFETY: only ASCII bytes were replaced by ASCII bytes, so the
        // byte sequence keeps the encoding of `output`.
        unsafe { String::from_utf8_unchecked(translated) }
    }

    pub(crate) fn reset(&mut self) {
        self.seennl = 0;
        self.pendingcr = false;
    }

    /// The `newlines` getter.
    pub(crate) fn newlines(&self) -> Value {
        let s = Value::string;
        match self.seennl {
            SEEN_CR => s("\r"),
            SEEN_LF => s("\n"),
            SEEN_CRLF => s("\r\n"),
            3 => Value::tuple(vec![s("\r"), s("\n")]),
            5 => Value::tuple(vec![s("\r"), s("\r\n")]),
            6 => Value::tuple(vec![s("\n"), s("\r\n")]),
            7 => Value::tuple(vec![s("\r"), s("\n"), s("\r\n")]),
            _ => Value::none(),
        }
    }
}

/// The native state of an `IncrementalNewlineDecoder`.
struct NlDecoder {
    decoder: Value,
    #[allow(dead_code)]
    errors: Value,
    nl: NewlineState,
}

fn receiver(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    classes::receiver(args, IoClass::IncrementalNewlineDecoder, name)
}

/// `CHECK_INITIALIZED_DECODER`.
fn state<R>(this: &Value, f: impl FnOnce(&NlDecoder) -> R) -> Result<R> {
    try_with_native_state(this, f).ok_or_else(|| {
        PyError::named(
            "ValueError",
            "IncrementalNewlineDecoder.__init__() not called".to_string(),
        )
    })
}

fn update(this: &Value, f: impl FnOnce(&mut NlDecoder)) -> Result<()> {
    crate::builtin_modules::macros::native_state::with_native_state_mut(
        this,
        IoClass::IncrementalNewlineDecoder.tp_name(),
        |st: &mut NlDecoder| {
            f(st);
            Ok(())
        },
    )
}

/// `__init__(decoder, translate, errors='strict')`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__init__")?;
    let mut slots = crate::builtin_modules::json::args::parse_c(
        "IncrementalNewlineDecoder",
        &["decoder", "translate", "errors"],
        2,
        &args[1..],
    )?;
    let decoder = slots[0].take().unwrap_or_else(Value::none);
    let translate = match slots[1].take() {
        Some(value) => interp.truthy_value(&value)?,
        None => false,
    };
    let errors = slots[2].take().unwrap_or_else(|| Value::string("strict"));
    set_native_state(
        &this,
        NlDecoder {
            decoder,
            errors,
            nl: NewlineState::new(translate),
        },
    )?;
    Ok(Value::none())
}

/// `decode(input, final=False)`.
pub(super) fn decode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "decode")?;
    let mut slots =
        crate::builtin_modules::json::args::parse_c("decode", &["input", "final"], 1, &args[1..])?;
    let input = slots[0].take().unwrap_or_else(Value::none);
    let final_ = match slots[1].take() {
        Some(value) => interp.truthy_value(&value)?,
        None => false,
    };
    let decoder = state(&this, |st| st.decoder.clone())?;
    let output = if decoder.is_none() {
        input
    } else {
        method(interp, &decoder, "decode", &[input, Value::bool_(final_)])?
    };
    let Some(text) = str_text(&output) else {
        return Err(type_error(format!(
            "decoder should return a string result, not '{}'",
            error_type_name_str(&output)
        )));
    };
    let mut result = String::new();
    update(&this, |st| result = st.nl.apply(text, final_))?;
    Ok(Value::string(&result))
}

/// `(buffer, flag)` of a decoder state tuple, parsed as `"OK"` would.
fn parse_state(state: &Value, message: &str) -> Result<(Value, i64)> {
    let ValueKind::Tuple(items) = state.kind() else {
        return Err(type_error(message));
    };
    if items.len() != 2 {
        return Err(type_error(message));
    }
    let flag = match items[1].kind() {
        ValueKind::Bool(b) => i64::from(b),
        _ => int_i64(&items[1]).ok_or_else(|| type_error(message))?,
    };
    Ok((items[0].clone(), flag))
}

/// `getstate()`.
pub(super) fn getstate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "getstate")?;
    no_args(args, "IncrementalNewlineDecoder.getstate")?;
    let (decoder, pendingcr) = state(&this, |st| (st.decoder.clone(), st.nl.pendingcr))?;
    let (buffer, mut flag) = if decoder.is_none() {
        (Value::bytes(Vec::new()), 0)
    } else {
        let state = method(interp, &decoder, "getstate", &[])?;
        if !matches!(state.kind(), ValueKind::Tuple(_)) {
            return Err(type_error("illegal decoder state"));
        }
        let (buffer, flag) = parse_state(&state, "illegal decoder state")?;
        (buffer, flag << 1)
    };
    if pendingcr {
        flag |= 1;
    }
    Ok(Value::tuple(vec![buffer, Value::int(flag)]))
}

/// `setstate(state, /)`.
pub(super) fn setstate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "setstate")?;
    let state_arg = super::iobase::one_arg(args, "IncrementalNewlineDecoder.setstate")?;
    let decoder = state(&this, |st| st.decoder.clone())?;
    if !matches!(state_arg.kind(), ValueKind::Tuple(_)) {
        return Err(type_error("state argument must be a tuple"));
    }
    let (buffer, flag) = parse_state(&state_arg, "setstate(): illegal state argument")?;
    update(&this, |st| st.nl.pendingcr = flag & 1 != 0)?;
    if decoder.is_none() {
        return Ok(Value::none());
    }
    method(
        interp,
        &decoder,
        "setstate",
        &[Value::tuple(vec![buffer, Value::int(flag >> 1)])],
    )
}

/// `reset()`.
pub(super) fn reset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "reset")?;
    no_args(args, "IncrementalNewlineDecoder.reset")?;
    let decoder = state(&this, |st| st.decoder.clone())?;
    update(&this, |st| st.nl.reset())?;
    if decoder.is_none() {
        return Ok(Value::none());
    }
    method(interp, &decoder, "reset", &[])
}

/// The `newlines` getter.
pub(super) fn newlines(this: &Value) -> Result<Value> {
    state(this, |st| st.nl.newlines())
}
