//! The functions and classes of `Lib/email/header.py`.
//!
//! As in the source, the module-level names the code reads (`ecre`,
//! `_embedded_header`, `Header`, `Charset`, `USASCII`, `UTF8`, `_charset`,
//! `HeaderParseError`, `BSPACE`, ...) are read from the module namespace at
//! call time, so patched globals behave as in CPython.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::getattr_opt;
use crate::builtin_modules::email_parseaddr::support::{
    Sig, bind, binop, call, call_builtin, concat, join, length, list, method, module_attr, s, sig,
    test, text_of, to_str, truthy, try_except, tuple, type_name,
};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

use super::formatter::{Accumulator, Formatter, cp_len};

// ---------------------------------------------------------------------------
// Module state
// ---------------------------------------------------------------------------

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `ecre`, `_embedded_header`, `Header`, `Charset`, `USASCII`, `UTF8`,
//     `_charset`, `HeaderParseError`, `BSPACE`, `MAXLINELEN` through its
//     module namespace at call time.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds the module only, no user data.
pyrust_core::gil_local! {
    static MODULE: RefCell<Option<Rc<RefCell<PyModule>>>> = const { RefCell::new(None) };
}

/// Remember the module whose globals the functions read.
pub(super) fn install(module: &Rc<RefCell<PyModule>>) {
    MODULE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(module)));
}

/// A global of the `email.header` module, read when the source reads it.
fn global(name: &str) -> Result<Value> {
    let module = MODULE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("email.header: module is not initialised".into()))?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `<global module>.<name>`.
fn global_attr(interp: &mut Interpreter, module: &str, name: &str) -> Result<Value> {
    let module = global(module)?;
    interp.get_attr(&module, name)
}

// ---------------------------------------------------------------------------
// Signatures
// ---------------------------------------------------------------------------

const DECODE_HEADER: Sig = sig("decode_header", &["header"], 0);
const MAKE_HEADER: Sig = sig(
    "make_header",
    &[
        "decoded_seq",
        "maxlinelen",
        "header_name",
        "continuation_ws",
    ],
    3,
);
const HEADER_INIT: Sig = sig(
    "Header.__init__",
    &[
        "self",
        "s",
        "charset",
        "maxlinelen",
        "header_name",
        "continuation_ws",
        "errors",
    ],
    6,
);
const HEADER_STR: Sig = sig("Header.__str__", &["self"], 0);
const HEADER_EQ: Sig = sig("Header.__eq__", &["self", "other"], 0);
const HEADER_APPEND: Sig = sig("Header.append", &["self", "s", "charset", "errors"], 2);
const HEADER_NONCTEXT: Sig = sig("Header._nonctext", &["self", "s"], 0);
const HEADER_ENCODE: Sig = sig(
    "Header.encode",
    &["self", "splitchars", "maxlinelen", "linesep"],
    3,
);
const HEADER_NORMALIZE: Sig = sig("Header._normalize", &["self"], 0);
const VF_INIT: Sig = sig(
    "_ValueFormatter.__init__",
    &[
        "self",
        "headerlen",
        "maxlen",
        "continuation_ws",
        "splitchars",
    ],
    0,
);
const VF_STR: Sig = sig("_ValueFormatter._str", &["self", "linesep"], 0);
const VF_DUNDER_STR: Sig = sig("_ValueFormatter.__str__", &["self"], 0);
const VF_NEWLINE: Sig = sig("_ValueFormatter.newline", &["self"], 0);
const VF_ADD_TRANSITION: Sig = sig("_ValueFormatter.add_transition", &["self"], 0);
const VF_FEED: Sig = sig(
    "_ValueFormatter.feed",
    &["self", "fws", "string", "charset"],
    0,
);
const VF_MAXLENGTHS: Sig = sig("_ValueFormatter._maxlengths", &["self"], 0);
const VF_ASCII_SPLIT: Sig = sig(
    "_ValueFormatter._ascii_split",
    &["self", "fws", "string", "splitchars"],
    0,
);
const VF_APPEND_CHUNK: Sig = sig(
    "_ValueFormatter._append_chunk",
    &["self", "fws", "string"],
    0,
);
const ACC_INIT: Sig = sig("_Accumulator.__init__", &["self", "initial_size"], 1);
const ACC_PUSH: Sig = sig("_Accumulator.push", &["self", "fws", "string"], 0);
const ACC_POP_FROM: Sig = sig("_Accumulator.pop_from", &["self", "i"], 1);
const ACC_POP: Sig = sig("_Accumulator.pop", &["self"], 0);
const ACC_LEN: Sig = sig("_Accumulator.__len__", &["self"], 0);
const ACC_STR: Sig = sig("_Accumulator.__str__", &["self"], 0);
const ACC_RESET: Sig = sig("_Accumulator.reset", &["self", "startval"], 1);
const ACC_IS_ONLYWS: Sig = sig("_Accumulator.is_onlyws", &["self"], 0);
const ACC_PART_COUNT: Sig = sig("_Accumulator.part_count", &["self"], 0);

/// `__text_signature__` of each callable, as `inspect.signature` reports the
/// source's `def`.
pub(super) fn text_signature(name: &str) -> Option<&'static str> {
    Some(match name {
        "decode_header" => "(header)",
        "make_header" => "(decoded_seq, maxlinelen=None, header_name=None, continuation_ws=' ')",
        "Header.__init__" => {
            "(self, s=None, charset=None, maxlinelen=None, header_name=None, continuation_ws=' ', errors='strict')"
        }
        "Header.__str__" => "(self)",
        "Header.__eq__" => "(self, other)",
        "Header.append" => "(self, s, charset=None, errors='strict')",
        "Header._nonctext" => "(self, s)",
        "Header.encode" => "(self, splitchars=';, \\t', maxlinelen=None, linesep='\\n')",
        "Header._normalize" => "(self)",
        "_ValueFormatter.__init__" => "(self, headerlen, maxlen, continuation_ws, splitchars)",
        "_ValueFormatter._str" => "(self, linesep)",
        "_ValueFormatter.__str__" => "(self)",
        "_ValueFormatter.newline" => "(self)",
        "_ValueFormatter.add_transition" => "(self)",
        "_ValueFormatter.feed" => "(self, fws, string, charset)",
        "_ValueFormatter._maxlengths" => "(self)",
        "_ValueFormatter._ascii_split" => "(self, fws, string, splitchars)",
        "_ValueFormatter._append_chunk" => "(self, fws, string)",
        "_Accumulator.__init__" => "(self, initial_size=0)",
        "_Accumulator.push" => "(self, fws, string)",
        "_Accumulator.pop_from" => "(self, i=0)",
        "_Accumulator.pop" => "(self)",
        "_Accumulator.__len__" => "(self)",
        "_Accumulator.__str__" => "(self)",
        "_Accumulator.reset" => "(self, startval=None)",
        "_Accumulator.is_onlyws" => "(self)",
        "_Accumulator.part_count" => "(self)",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// The code point `cp` is not a ctext character of RFC 822: whitespace, `(`,
/// `)` or `\`.
fn nonctext_cp(cp: u32) -> bool {
    pyrust_builtins::string::is_python_space_cp(cp) || matches!(cp, 0x28 | 0x29 | 0x5c)
}

/// `bool(text) and nonctext(text[0])`.
fn starts_nonctext(text: &str) -> bool {
    pyrust_core::cesu8_next_codepoint(text, 0).is_some_and(|(cp, _)| nonctext_cp(cp))
}

/// `bool(text) and nonctext(text[-1])`.
fn ends_nonctext(text: &str) -> bool {
    pyrust_core::cesu8_prev_codepoint(text, text.len()).is_some_and(|(cp, _)| nonctext_cp(cp))
}

/// `value in (None, 'us-ascii')`.
fn in_none_or_ascii(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if value.is_none() {
        return Ok(true);
    }
    if test(interp, &Value::none(), BinaryOp::Eq, value)? {
        return Ok(true);
    }
    test(interp, &s("us-ascii"), BinaryOp::Eq, value)
}

/// `[a, b] = value` for a chunk pair.
fn pair(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value)> {
    let mut parts = interp.unpack_exact_values(value, 2)?.into_iter();
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => Ok((a, b)),
        _ => Err(PyError::runtime("email.header: unpacking failed".into())),
    }
}

/// The text of a header string; a non-`str` is the `TypeError` the source's
/// string operations on it would raise.
fn text(value: &Value) -> Result<String> {
    text_of(value).map(|t| t.into_owned()).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!("expected str instance, {} found", type_name(value)),
        )
    })
}

/// `isinstance(value, Charset)`.
fn is_charset(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let class = global("Charset")?;
    let result = call_builtin(interp, "isinstance", &[value.clone(), class])?;
    truthy(interp, &result)
}

/// An `int` argument as `i64` (`maxlinelen`, `headerlen`, ...).
fn int_arg(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    if let Some(n) = value.as_int() {
        return Ok(n);
    }
    let index = module_attr(interp, "operator", "index")?;
    let n = call(interp, index, std::slice::from_ref(value))?;
    Ok(n.as_int().unwrap_or(i64::MAX))
}

/// `text.lstrip()`.
fn lstrip(text: &str) -> &str {
    let start = super::super::email_parseaddr::support::code_points(text)
        .find(|&(_, _, cp)| !pyrust_builtins::string::is_python_space_cp(cp))
        .map_or(text.len(), |(start, _, _)| start);
    &text[start..]
}

/// Raise `HeaderParseError(message)`.
fn header_parse_error(interp: &mut Interpreter, message: &str) -> PyError {
    let build = global("HeaderParseError").and_then(|class| call(interp, class, &[s(message)]));
    match build {
        Ok(instance) => PyError::raised(instance),
        Err(error) => error,
    }
}

/// `try: f() except binascii.Error:`: `Ok(Err(error))` when it is raised.
fn try_binascii_error(
    interp: &mut Interpreter,
    f: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<std::result::Result<Value, PyError>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match f(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    let class = global_attr(interp, "binascii", "Error")?;
    let exception = interp.materialize_pyerror(error.clone())?;
    let matches = call_builtin(interp, "isinstance", &[exception, class])?;
    if !truthy(interp, &matches)? {
        return Err(error);
    }
    pyrust_core::reset_captured_error_frames();
    for frame in saved.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
    Ok(Err(error))
}

// ---------------------------------------------------------------------------
// decode_header / make_header
// ---------------------------------------------------------------------------

/// An RFC 2047 "word": `(string, encoding, charset)`.
struct Word {
    string: Value,
    encoding: Option<Value>,
    charset: Option<Value>,
}

/// `str(value)` for a charset or `None`: whether two charsets are equal.
fn same_charset(a: &Option<Value>, b: &Option<Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => text_of(x) == text_of(y),
        _ => false,
    }
}

/// `decode_header(header)`.
pub(super) fn decode_header(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let header = bind(&DECODE_HEADER, args)?.req(0);
    // If it is a Header object, we can just return the encoded chunks.
    if let Some(chunks) = getattr_opt(interp, &header, "_chunks")? {
        let encode = global_attr(interp, "_charset", "_encode")?;
        let mut out = Vec::new();
        for chunk in interp.collect_iterable(&chunks)? {
            let (string, charset) = pair(interp, &chunk)?;
            let name = to_str(interp, &charset)?;
            let word = call(interp, encode.clone(), &[string, name.clone()])?;
            out.push(tuple(vec![word, name]));
        }
        return Ok(list(out));
    }
    // If no encoding, just return the header with no charset.
    let ecre = global("ecre")?;
    let found = method(interp, &ecre, "search", std::slice::from_ref(&header))?;
    if !truthy(interp, &found)? {
        return Ok(list(vec![tuple(vec![header, Value::none()])]));
    }
    // First step is to parse all the encoded parts into triplets of the form
    // (encoded_string, encoding, charset).  For unencoded strings, the last
    // two parts will be None.
    let mut words: Vec<Word> = Vec::new();
    let lines = method(interp, &header, "splitlines", &[])?;
    for line in interp.collect_iterable(&lines)? {
        let split = method(interp, &ecre, "split", &[line])?;
        let mut parts = interp.collect_iterable(&split)?.into_iter();
        let mut first = true;
        while let Some(mut unencoded) = parts.next() {
            if first {
                unencoded = method(interp, &unencoded, "lstrip", &[])?;
                first = false;
            }
            if truthy(interp, &unencoded)? {
                words.push(Word {
                    string: unencoded,
                    encoding: None,
                    charset: None,
                });
            }
            if let Some(charset) = parts.next() {
                let charset = method(interp, &charset, "lower", &[])?;
                let (Some(encoding), Some(encoded)) = (parts.next(), parts.next()) else {
                    return Err(PyError::named(
                        "IndexError",
                        "pop from empty list".to_string(),
                    ));
                };
                let encoding = method(interp, &encoding, "lower", &[])?;
                words.push(Word {
                    string: encoded,
                    encoding: Some(encoding),
                    charset: Some(charset),
                });
            }
        }
    }
    // Now loop over words and remove words that consist of whitespace
    // between two encoded strings.
    let mut droplist = Vec::new();
    for n in 0..words.len() {
        if n > 1 && words[n].encoding.is_some() && words[n - 2].encoding.is_some() {
            let space = method(interp, &words[n - 1].string, "isspace", &[])?;
            if truthy(interp, &space)? {
                droplist.push(n - 1);
            }
        }
    }
    for d in droplist.into_iter().rev() {
        words.remove(d);
    }

    // The next step is to decode each encoded word by applying the reverse
    // base64 or quopri transformation.  decoded_words is now a list of the
    // form (decoded_word, charset).
    let mut decoded_words: Vec<(Value, Option<Value>)> = Vec::new();
    for word in words {
        let Word {
            string,
            encoding,
            charset,
        } = word;
        let Some(encoding) = encoding else {
            // This is an unencoded word.
            decoded_words.push((string, charset));
            continue;
        };
        match text_of(&encoding).as_deref() {
            Some("q") => {
                let decode = module_attr(interp, "email.quoprimime", "header_decode")?;
                let decoded = call(interp, decode, &[string])?;
                decoded_words.push((decoded, charset));
            }
            Some("b") => {
                // Postel's law: add missing padding.
                let paderr = length(interp, &string)? % 4;
                let string = if paderr != 0 {
                    concat(interp, &string, &s(&"==="[..(4 - paderr) as usize]))?
                } else {
                    string
                };
                let decode = module_attr(interp, "email.base64mime", "decode")?;
                match try_binascii_error(interp, |interp| call(interp, decode, &[string]))? {
                    Ok(word) => decoded_words.push((word, charset)),
                    Err(_) => return Err(header_parse_error(interp, "Base64 decoding error")),
                }
            }
            _ => {
                let shown = text_of(&encoding)
                    .map(|t| t.into_owned())
                    .unwrap_or_default();
                return Err(PyError::named(
                    "AssertionError",
                    format!("Unexpected encoding: {shown}"),
                ));
            }
        }
    }
    // Now convert all words to bytes and collapse consecutive runs of
    // similarly encoded words.
    let bspace = global("BSPACE")?;
    let mut collapsed = Vec::new();
    let mut last: Option<(Value, Option<Value>)> = None;
    for (word, charset) in decoded_words {
        let word = if text_of(&word).is_some() {
            call_builtin(interp, "bytes", &[word, s("raw-unicode-escape")])?
        } else {
            word
        };
        let Some((last_word, last_charset)) = last.take() else {
            last = Some((word, charset));
            continue;
        };
        if !same_charset(&charset, &last_charset) {
            collapsed.push(tuple(vec![
                last_word,
                last_charset.unwrap_or_else(Value::none),
            ]));
            last = Some((word, charset));
        } else if last_charset.is_none() {
            let spaced = binop(interp, &bspace, BinaryOp::Add, &word)?;
            let merged = binop(interp, &last_word, BinaryOp::Add, &spaced)?;
            last = Some((merged, last_charset));
        } else {
            let merged = binop(interp, &last_word, BinaryOp::Add, &word)?;
            last = Some((merged, last_charset));
        }
    }
    let (last_word, last_charset) = last.unwrap_or((Value::none(), None));
    collapsed.push(tuple(vec![
        last_word,
        last_charset.unwrap_or_else(Value::none),
    ]));
    Ok(list(collapsed))
}

/// `make_header(decoded_seq, maxlinelen=None, header_name=None,
/// continuation_ws=' ')`.
pub(super) fn make_header(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&MAKE_HEADER, args)?;
    let decoded_seq = b.req(0);
    let maxlinelen = b.or_none(1);
    let header_name = b.or_none(2);
    let continuation_ws = b.or(3, || s(" "));
    let class = global("Header")?;
    let h = crate::builtin_modules::bz2::support::call_kw(
        interp,
        class,
        &[],
        &[
            ("maxlinelen", maxlinelen),
            ("header_name", header_name),
            ("continuation_ws", continuation_ws),
        ],
    )?;
    let iterator = super::super::email_parseaddr::support::iterate(interp, &decoded_seq)?;
    while let Some(item) = super::super::email_parseaddr::support::next_item(interp, &iterator)? {
        let (string, mut charset) = pair(interp, &item)?;
        // None means us-ascii but we can simply pass it on to h.append()
        if !charset.is_none() && !is_charset(interp, &charset)? {
            let class = global("Charset")?;
            charset = call(interp, class, &[charset])?;
        }
        method(interp, &h, "append", &[string, charset])?;
    }
    Ok(h)
}

// ---------------------------------------------------------------------------
// Header
// ---------------------------------------------------------------------------

/// `Header.__init__`.
pub(super) fn header_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HEADER_INIT, args)?;
    let this = b.req(0);
    let string = b.or_none(1);
    let mut charset = b.or_none(2);
    let mut maxlinelen = b.or_none(3);
    let header_name = b.or_none(4);
    let continuation_ws = b.or(5, || s(" "));
    let errors = b.or(6, || s("strict"));
    if charset.is_none() {
        charset = global("USASCII")?;
    } else if !is_charset(interp, &charset)? {
        let class = global("Charset")?;
        charset = call(interp, class, &[charset])?;
    }
    interp.assign_attr(this.clone(), "_charset", charset.clone())?;
    interp.assign_attr(this.clone(), "_continuation_ws", continuation_ws)?;
    interp.assign_attr(this.clone(), "_chunks", list(Vec::new()))?;
    if !string.is_none() {
        method(interp, &this, "append", &[string, charset, errors])?;
    }
    if maxlinelen.is_none() {
        maxlinelen = global("MAXLINELEN")?;
    }
    interp.assign_attr(this.clone(), "_maxlinelen", maxlinelen)?;
    let headerlen = if header_name.is_none() {
        Value::int(0)
    } else {
        // Take the separating colon and space into account.
        Value::int(length(interp, &header_name)? + 2)
    };
    interp.assign_attr(this, "_headerlen", headerlen)?;
    Ok(Value::none())
}

/// `Header.__str__`: the string value of the header.
pub(super) fn header_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&HEADER_STR, args)?.req(0);
    method(interp, &this, "_normalize", &[])?;
    let chunks = interp.get_attr(&this, "_chunks")?;
    let unknown8bit = global_attr(interp, "_charset", "UNKNOWN8BIT")?;
    let mut uchunks: Vec<String> = Vec::new();
    let mut lastcs = Value::none();
    let mut lastspace = false;
    for chunk in interp.collect_iterable(&chunks)? {
        let (string, charset) = pair(interp, &chunk)?;
        // We must preserve spaces between encoded and non-encoded word
        // boundaries, which means for us we need to add a space when we go
        // from a charset to None/us-ascii, or from None/us-ascii to a
        // charset.  Only do this for the second and subsequent chunks.
        // Don't add a space if the None/us-ascii string already has a space
        // (trailing or leading depending on transition).
        let mut nextcs = charset;
        let mut string = string;
        if test(interp, &nextcs, BinaryOp::Eq, &unknown8bit)? {
            let original = method(
                interp,
                &string,
                "encode",
                &[s("ascii"), s("surrogateescape")],
            )?;
            string = method(interp, &original, "decode", &[s("ascii"), s("replace")])?;
        }
        let string = text(&string)?;
        if !uchunks.is_empty() {
            let hasspace = starts_nonctext(&string);
            if !in_none_or_ascii(interp, &lastcs)? {
                if in_none_or_ascii(interp, &nextcs)? && !hasspace {
                    uchunks.push(" ".to_string());
                    nextcs = Value::none();
                }
            } else if !in_none_or_ascii(interp, &nextcs)? && !lastspace {
                uchunks.push(" ".to_string());
            }
        }
        lastspace = ends_nonctext(&string);
        lastcs = nextcs;
        uchunks.push(string);
    }
    Ok(Value::string(uchunks.concat()))
}

/// `Header.__eq__`: `other == str(self)`.
pub(super) fn header_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HEADER_EQ, args)?;
    let this = b.req(0);
    let other = b.req(1);
    // other may be a Header or a string.  Both are fine so coerce ourselves
    // to a unicode (of the unencoded header value), swap the args and do
    // another comparison.
    let value = to_str(interp, &this)?;
    binop(interp, &other, BinaryOp::Eq, &value)
}

/// `Header.append(s, charset=None, errors='strict')`.
pub(super) fn header_append(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HEADER_APPEND, args)?;
    let this = b.req(0);
    let mut string = b.req(1);
    let mut charset = b.or_none(2);
    let errors = b.or(3, || s("strict"));
    if charset.is_none() {
        charset = interp.get_attr(&this, "_charset")?;
    } else if !is_charset(interp, &charset)? {
        let class = global("Charset")?;
        charset = call(interp, class, &[charset])?;
    }
    let unknown8bit = global_attr(interp, "_charset", "UNKNOWN8BIT")?;
    if text_of(&string).is_none() {
        let mut input_charset = interp.get_attr(&charset, "input_codec")?;
        if !truthy(interp, &input_charset)? {
            input_charset = s("us-ascii");
        }
        if test(interp, &input_charset, BinaryOp::Eq, &unknown8bit)? {
            string = method(
                interp,
                &string,
                "decode",
                &[s("us-ascii"), s("surrogateescape")],
            )?;
        } else {
            string = method(interp, &string, "decode", &[input_charset, errors.clone()])?;
        }
    }
    // Ensure that the bytes we're storing can be decoded to the output
    // character set, otherwise an early error is raised.
    let mut output_charset = interp.get_attr(&charset, "output_codec")?;
    if !truthy(interp, &output_charset)? {
        output_charset = s("us-ascii");
    }
    if test(interp, &output_charset, BinaryOp::Ne, &unknown8bit)? {
        let attempt = try_except(interp, "UnicodeEncodeError", |interp| {
            method(interp, &string, "encode", &[output_charset.clone(), errors])
        })?;
        if let Err(error) = attempt {
            if test(interp, &output_charset, BinaryOp::Ne, &s("us-ascii"))? {
                return Err(error);
            }
            charset = global("UTF8")?;
        }
    }
    let chunks = interp.get_attr(&this, "_chunks")?;
    super::super::email_parseaddr::support::append(interp, &chunks, tuple(vec![string, charset]))?;
    Ok(Value::none())
}

/// `Header._nonctext(s)`: True if string s is not a ctext character of
/// RFC822.
pub(super) fn header_nonctext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HEADER_NONCTEXT, args)?;
    let _this = b.req(0);
    let string = b.req(1);
    let space = method(interp, &string, "isspace", &[])?;
    if truthy(interp, &space)? {
        return Ok(space);
    }
    for candidate in ["(", ")", "\\"] {
        if test(interp, &string, BinaryOp::Eq, &s(candidate))? {
            return Ok(Value::bool_(true));
        }
    }
    Ok(Value::bool_(false))
}

/// `Header._normalize()`: collapse all runs of identical charsets into a
/// single string.
pub(super) fn header_normalize(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&HEADER_NORMALIZE, args)?.req(0);
    let old = interp.get_attr(&this, "_chunks")?;
    let mut chunks = Vec::new();
    let mut last_charset = Value::none();
    let mut last_chunk: Vec<Value> = Vec::new();
    for chunk in interp.collect_iterable(&old)? {
        let (string, charset) = pair(interp, &chunk)?;
        if test(interp, &charset, BinaryOp::Eq, &last_charset)? {
            last_chunk.push(string);
        } else {
            if !last_charset.is_none() {
                let joined = join(interp, " ", &last_chunk)?;
                chunks.push(tuple(vec![joined, last_charset]));
            }
            last_chunk = vec![string];
            last_charset = charset;
        }
    }
    if !last_chunk.is_empty() {
        let joined = join(interp, " ", &last_chunk)?;
        chunks.push(tuple(vec![joined, last_charset]));
    }
    interp.assign_attr(this, "_chunks", list(chunks))?;
    Ok(Value::none())
}

/// `_ValueFormatter(headerlen, maxlen, continuation_ws, splitchars)`.
///
/// `maxlen` and `splitchars` that are not an `int` / `str` only raise when
/// the folding actually measures or splits a line, as in the source.
fn make_formatter(
    interp: &mut Interpreter,
    headerlen: &Value,
    maxlen: &Value,
    continuation_ws: &Value,
    splitchars: &Value,
) -> Result<Formatter> {
    let headerlen = int_arg(interp, headerlen)?;
    let (maxlen_n, bad_maxlen) = if crate::builtin_modules::bz2::support::is_int(maxlen) {
        (int_arg(interp, maxlen)?, None)
    } else {
        (0, Some(type_name(maxlen).into_owned()))
    };
    // `len(continuation_ws)`: raises the source's error for a non-string.
    length(interp, continuation_ws)?;
    let mut formatter = Formatter::new(headerlen, maxlen_n, text(continuation_ws)?, String::new());
    formatter.bad_maxlen = bad_maxlen;
    match text_of(splitchars) {
        Some(chars) => formatter.splitchars = chars.into_owned(),
        None => formatter.bad_splitchars = Some(type_name(splitchars).into_owned()),
    }
    Ok(formatter)
}

/// `Header.encode(splitchars=';, \t', maxlinelen=None, linesep='\n')`.
pub(super) fn header_encode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HEADER_ENCODE, args)?;
    let this = b.req(0);
    let splitchars = b.or(1, || s(";, \t"));
    let mut maxlinelen = b.or_none(2);
    let linesep = b.or(3, || s("\n"));
    method(interp, &this, "_normalize", &[])?;
    if maxlinelen.is_none() {
        maxlinelen = interp.get_attr(&this, "_maxlinelen")?;
    }
    // A maxlinelen of 0 means don't wrap.  For all practical purposes,
    // choosing a huge number here accomplishes that and makes the
    // _ValueFormatter algorithm much simpler.
    if test(interp, &maxlinelen, BinaryOp::Eq, &Value::int(0))? {
        maxlinelen = Value::int(1_000_000);
    }
    let headerlen = interp.get_attr(&this, "_headerlen")?;
    let continuation_ws = interp.get_attr(&this, "_continuation_ws")?;
    let mut formatter = make_formatter(
        interp,
        &headerlen,
        &maxlinelen,
        &continuation_ws,
        &splitchars,
    )?;
    let continuation_ws = formatter.continuation_ws.clone();
    let chunks = interp.get_attr(&this, "_chunks")?;
    let chunks = interp.collect_iterable(&chunks)?;
    let mut lastcs = Value::none();
    let mut started = false;
    let mut lastspace = false;
    for chunk in &chunks {
        let (string_value, charset) = pair(interp, chunk)?;
        let string = text(&string_value)?;
        if started {
            let hasspace = starts_nonctext(&string);
            if !in_none_or_ascii(interp, &lastcs)? {
                if !hasspace || !in_none_or_ascii(interp, &charset)? {
                    formatter.add_transition();
                }
            } else if !in_none_or_ascii(interp, &charset)? && !lastspace {
                formatter.add_transition();
            }
        }
        started = true;
        lastspace = ends_nonctext(&string);
        lastcs = charset.clone();
        let split = method(interp, &string_value, "splitlines", &[])?;
        let lines = interp.collect_iterable(&split)?;
        match lines.first() {
            Some(first) => formatter.feed(interp, "", &text(first)?, &charset)?,
            None => formatter.feed(interp, "", "", &charset)?,
        }
        for line in lines.iter().skip(1) {
            let line = text(line)?;
            formatter.newline();
            let header_encoding = interp.get_attr(&charset, "header_encoding")?;
            let sline = lstrip(&line);
            if !header_encoding.is_none() {
                formatter.feed(interp, &continuation_ws, &format!(" {sline}"), &charset)?;
            } else {
                let fws_len = cp_len(&line) - cp_len(sline);
                let fws = pyrust_core::str_codepoint_prefix(&line, fws_len as usize);
                formatter.feed(interp, fws, sline, &charset)?;
            }
        }
        if lines.len() > 1 {
            formatter.newline();
        }
    }
    if !chunks.is_empty() {
        formatter.add_transition();
    }
    let value = formatter_text(interp, &mut formatter, &linesep)?;
    let embedded = global("_embedded_header")?;
    let found = method(interp, &embedded, "search", std::slice::from_ref(&value))?;
    if truthy(interp, &found)? {
        let shown = call_builtin(interp, "repr", std::slice::from_ref(&value))?;
        let shown = text_of(&shown).map(|t| t.into_owned()).unwrap_or_default();
        return Err(header_parse_error(
            interp,
            &format!("header value appears to contain an embedded header: {shown}"),
        ));
    }
    Ok(value)
}

/// `formatter._str(linesep)` for an arbitrary `linesep`.
fn formatter_text(
    interp: &mut Interpreter,
    formatter: &mut Formatter,
    linesep: &Value,
) -> Result<Value> {
    if let Some(sep) = text_of(linesep) {
        return Ok(Value::string(formatter.text(&sep)));
    }
    formatter.newline();
    let lines = formatter.lines.iter().map(|l| s(l)).collect();
    method(interp, linesep, "join", &[list(lines)])
}

// ---------------------------------------------------------------------------
// _ValueFormatter
// ---------------------------------------------------------------------------

/// Native state of a `_ValueFormatter` instance.
pub(super) struct FormatterState(Formatter);

/// Native state of an `_Accumulator` instance.
pub(super) struct AccumulatorState(Accumulator);

const VF_NAME: &str = "_ValueFormatter";
const ACC_NAME: &str = "_Accumulator";

/// Run `f` on the formatter state of `this` (taken out of the instance while
/// `f` runs, since folding calls back into the interpreter).
fn with_formatter<R>(
    interp: &mut Interpreter,
    this: &Value,
    f: impl FnOnce(&mut Interpreter, &mut Formatter) -> Result<R>,
) -> Result<R> {
    // Swap the state out so no instance borrow is held across `f`.
    let mut taken = with_native_state_mut::<FormatterState, _>(this, VF_NAME, |state| {
        Ok(std::mem::replace(
            &mut state.0,
            Formatter::new(0, 0, String::new(), String::new()),
        ))
    })?;
    let result = f(interp, &mut taken);
    with_native_state_mut::<FormatterState, _>(this, VF_NAME, |state| {
        state.0 = taken;
        Ok(())
    })?;
    result
}

pub(super) fn vf_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&VF_INIT, args)?;
    let this = b.req(0);
    let headerlen = b.req(1);
    let maxlen = b.req(2);
    let continuation_ws = b.req(3);
    let splitchars = b.req(4);
    let formatter = make_formatter(interp, &headerlen, &maxlen, &continuation_ws, &splitchars)?;
    set_native_state(&this, FormatterState(formatter))?;
    Ok(Value::none())
}

pub(super) fn vf_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&VF_STR, args)?;
    let this = b.req(0);
    let linesep = b.req(1);
    with_formatter(interp, &this, |interp, fm| {
        formatter_text(interp, fm, &linesep)
    })
}

pub(super) fn vf_dunder_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&VF_DUNDER_STR, args)?.req(0);
    with_formatter(interp, &this, |interp, fm| {
        formatter_text(interp, fm, &s("\n"))
    })
}

pub(super) fn vf_newline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&VF_NEWLINE, args)?.req(0);
    with_formatter(interp, &this, |_, fm| {
        fm.newline();
        Ok(Value::none())
    })
}

pub(super) fn vf_add_transition(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&VF_ADD_TRANSITION, args)?.req(0);
    with_formatter(interp, &this, |_, fm| {
        fm.add_transition();
        Ok(Value::none())
    })
}

pub(super) fn vf_feed(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&VF_FEED, args)?;
    let this = b.req(0);
    let fws = text(&b.req(1))?;
    let string = text(&b.req(2))?;
    let charset = b.req(3);
    with_formatter(interp, &this, |interp, fm| {
        fm.feed(interp, &fws, &string, &charset)?;
        Ok(Value::none())
    })
}

pub(super) fn vf_maxlengths(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&VF_MAXLENGTHS, args)?.req(0);
    with_formatter(interp, &this, |interp, fm| fm.maxlengths(interp))
}

pub(super) fn vf_ascii_split(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&VF_ASCII_SPLIT, args)?;
    let this = b.req(0);
    let fws = text(&b.req(1))?;
    let string = text(&b.req(2))?;
    let _splitchars = b.req(3);
    with_formatter(interp, &this, |_, fm| {
        fm.ascii_split(&fws, &string)?;
        Ok(Value::none())
    })
}

pub(super) fn vf_append_chunk(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&VF_APPEND_CHUNK, args)?;
    let this = b.req(0);
    let fws = text(&b.req(1))?;
    let string = text(&b.req(2))?;
    with_formatter(interp, &this, |_, fm| {
        fm.append_chunk(fws, string)?;
        Ok(Value::none())
    })
}

// ---------------------------------------------------------------------------
// _Accumulator
// ---------------------------------------------------------------------------

fn with_acc<R>(this: &Value, f: impl FnOnce(&mut Accumulator) -> Result<R>) -> Result<R> {
    with_native_state_mut::<AccumulatorState, _>(this, ACC_NAME, |state| f(&mut state.0))
}

fn acc_pair(interp: &mut Interpreter, value: &Value) -> Result<(String, String)> {
    let (fws, part) = pair(interp, value)?;
    Ok((text(&fws)?, text(&part)?))
}

pub(super) fn acc_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ACC_INIT, args)?;
    let this = b.req(0);
    let initial_size = b.or(1, || Value::int(0));
    let size = int_arg(interp, &initial_size)?;
    set_native_state(&this, AccumulatorState(Accumulator::new(size)))?;
    Ok(Value::none())
}

pub(super) fn acc_push(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ACC_PUSH, args)?;
    let this = b.req(0);
    let fws = text(&b.req(1))?;
    let string = text(&b.req(2))?;
    with_acc(&this, |acc| {
        acc.push(fws, string);
        Ok(Value::none())
    })
}

pub(super) fn acc_pop_from(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ACC_POP_FROM, args)?;
    let this = b.req(0);
    let i = b.or(1, || Value::int(0));
    let i = int_arg(interp, &i)?;
    with_acc(&this, |acc| {
        let count = acc.part_count() as i64;
        let start = if i < 0 {
            (count + i).max(0)
        } else {
            i.min(count)
        };
        let popped = acc.pop_from(start as usize);
        Ok(list(
            popped
                .into_iter()
                .map(|(fws, part)| tuple(vec![s(&fws), s(&part)]))
                .collect(),
        ))
    })
}

pub(super) fn acc_pop(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&ACC_POP, args)?.req(0);
    with_acc(&this, |acc| {
        let (fws, part) = acc.pop();
        Ok(tuple(vec![s(&fws), s(&part)]))
    })
}

pub(super) fn acc_len(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&ACC_LEN, args)?.req(0);
    with_acc(&this, |acc| Ok(Value::int(acc.len())))
}

pub(super) fn acc_str(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&ACC_STR, args)?.req(0);
    with_acc(&this, |acc| Ok(Value::string(acc.text())))
}

pub(super) fn acc_reset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ACC_RESET, args)?;
    let this = b.req(0);
    let startval = b.or_none(1);
    let start = if startval.is_none() {
        None
    } else {
        let mut parts = Vec::new();
        for item in interp.collect_iterable(&startval)? {
            parts.push(acc_pair(interp, &item)?);
        }
        Some(parts)
    };
    with_acc(&this, |acc| {
        acc.reset(start);
        Ok(Value::none())
    })
}

pub(super) fn acc_is_onlyws(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&ACC_IS_ONLYWS, args)?.req(0);
    with_acc(&this, |acc| Ok(Value::bool_(acc.is_onlyws())))
}

pub(super) fn acc_part_count(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&ACC_PART_COUNT, args)?.req(0);
    with_acc(&this, |acc| Ok(Value::int(acc.part_count() as i64)))
}
