//! The `_multibytecodec` driver of CPython 3.12.3
//! (`Modules/cjkcodecs/multibytecodec.c`), issues #3789 and #3912.
//!
//! `pyrust_builtins::cjk` holds the codecs themselves (`codec->encode`,
//! `codec->decode`, the init / reset hooks and the mapping tables).  This
//! module ports the interpreter-facing half of `multibytecodec.c`:
//!
//! * the encode / decode loops with their error callbacks
//!   (`multibytecodec_encerror` / `multibytecodec_decerror`, including the
//!   cached exception object and the `newpos` rules),
//! * `MultibyteCodec.encode` / `.decode`,
//! * the stateful `MultibyteIncrementalEncoder` / `MultibyteIncrementalDecoder`
//!   / `MultibyteStreamReader` / `MultibyteStreamWriter` contexts
//!   (`bodies/_multibytecodec.rs` defines the classes on top of these), and
//! * the classes of the generated `encodings.<codec>` modules, which the
//!   `codecs` registry shares, so `codecs.lookup(name).incrementalencoder` is
//!   `encodings.<name>.IncrementalEncoder`.

use std::cell::RefCell;
use std::rc::Rc;

use num_bigint::{BigInt, Sign};
use num_traits::ToPrimitive;
use pyrust_builtins::cjk::{
    self as engine, MBENC_FLUSH, MBENC_RESET, MbErr, REASON_ILLEGAL, REASON_INCOMPLETE, State,
};
use pyrust_core::{GcTraverse, GcVisitor, cesu8_codepoints};

use crate::builtin_modules::json::args::parse_c;
use crate::builtin_modules::macros::native_state::{
    NativeGcTraverse, set_native_state, set_native_state_traced, try_with_native_state,
    with_native_state, with_native_state_mut,
};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, builtin_data_backing, value_type_name_str};
use crate::value::{InstanceAttrs, PyClass, PyDict, PyInstance, PyKey, Value, ValueKind};

use super::errors::lookup_error_by_name;
use super::registry::build_codec_info;
use super::support::{
    as_pair, call_method, call_pos, codepoints_to_string, extract_bytes_like, extract_str,
    make_unicode_decode_error, make_unicode_encode_error, py_len, set_attr, type_error,
    value_error, with_state, with_state_mut,
};

/// `tp_name` of the `_multibytecodec` types.
pub(crate) const CODEC_TP: &str = "_multibytecodec.MultibyteCodec";
pub(crate) const ENCODER_TP: &str = "_multibytecodec.MultibyteIncrementalEncoder";
pub(crate) const DECODER_TP: &str = "_multibytecodec.MultibyteIncrementalDecoder";
pub(crate) const READER_TP: &str = "_multibytecodec.MultibyteStreamReader";
pub(crate) const WRITER_TP: &str = "_multibytecodec.MultibyteStreamWriter";

/// `MAXENCPENDING`: characters an encoder may hold back.
const MAXENCPENDING: usize = 2;
/// `MAXDECPENDING`: bytes a decoder may hold back.
const MAXDECPENDING: usize = 8;

const ENC_HANDLER_MSG: &str = "encoding error handler must return (str, int) tuple";
const DEC_HANDLER_MSG: &str = "decoding error handler must return (str, int) tuple";

/// Index of the codec named by an already normalized encoding name.
pub(super) fn find(normalized: &str) -> Option<usize> {
    engine::find_normalized(normalized)
}

// ── Error modes (`internal_error_callback`) ──────────────────────────────────

/// `ERROR_STRICT` / `ERROR_IGNORE` / `ERROR_REPLACE` or a handler name that
/// is looked up in the registry only when an error happens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ErrMode {
    Strict,
    Ignore,
    Replace,
    Custom(String),
}

impl ErrMode {
    /// `internal_error_callback(errors)`.
    fn from_name(name: Option<&str>) -> Self {
        match name {
            None | Some("strict") => Self::Strict,
            Some("ignore") => Self::Ignore,
            Some("replace") => Self::Replace,
            Some(other) => Self::Custom(other.to_string()),
        }
    }

    /// `codecctx_errors_get`.
    fn name(&self) -> &str {
        match self {
            Self::Strict => "strict",
            Self::Ignore => "ignore",
            Self::Replace => "replace",
            Self::Custom(name) => name,
        }
    }
}

fn internal_error() -> PyError {
    PyError::named("RuntimeError", "internal codec error")
}

fn unicode_error(msg: &str) -> PyError {
    PyError::named("UnicodeError", msg)
}

// ── Small value helpers ──────────────────────────────────────────────────────

/// `PyLong_Check(v)`: the value of an `int` (or `bool` / `int` subclass).
fn int_value(v: &Value) -> Option<BigInt> {
    match v.kind() {
        ValueKind::Int(n) => Some(BigInt::from(n)),
        ValueKind::Bool(b) => Some(BigInt::from(i64::from(b))),
        ValueKind::BigInt(b) => Some(b.clone()),
        _ => builtin_data_backing(v).and_then(|b| int_value(&b)),
    }
}

/// `PyBytes_Check(v)`: the contents of a `bytes` (or `bytes` subclass).
fn bytes_value(v: &Value) -> Option<Vec<u8>> {
    match v.kind() {
        ValueKind::Bytes(b) => Some(b.as_ref().clone()),
        _ => builtin_data_backing(v).and_then(|b| match b.kind() {
            ValueKind::Bytes(b) => Some(b.as_ref().clone()),
            _ => None,
        }),
    }
}

/// `PyTuple_Check(v)`: the items of a `tuple` (or `tuple` subclass).
fn tuple_items(v: &Value) -> Option<Vec<Value>> {
    if let Some(items) = v.as_tuple() {
        return Some(items.to_vec());
    }
    builtin_data_backing(v).and_then(|b| b.as_tuple().map(<[Value]>::to_vec))
}

/// `_PyLong_AsByteArray(v, buf, size, little_endian=1, is_signed=0)`.
fn as_byte_array(n: &BigInt, size: usize) -> Result<Vec<u8>> {
    if n.sign() == Sign::Minus {
        return Err(PyError::named(
            "OverflowError",
            "can't convert negative int to unsigned",
        ));
    }
    let mut bytes = n.to_bytes_le().1;
    if bytes.len() > size {
        return Err(PyError::named("OverflowError", "int too big to convert"));
    }
    bytes.resize(size, 0);
    Ok(bytes)
}

/// `str(input)` unless `input` already is a `str`.
fn text_of(interp: &mut Interpreter, input: &Value) -> Result<String> {
    match extract_str(input) {
        Some(s) => Ok(s),
        None => interp.render_value_as_str(input),
    }
}

/// The `self` of a native method call and the remaining arguments.
fn receiver<'a>(
    args: &'a [ExpandedCallArg],
    meth: &str,
    tp: &str,
) -> Result<(&'a Value, &'a [ExpandedCallArg])> {
    match args.split_first() {
        Some((first, rest)) if first.name.is_none() => Ok((&first.value, rest)),
        _ => Err(type_error(format!(
            "descriptor '{meth}' of '{tp}' object needs an argument"
        ))),
    }
}

/// Whether a class customises attribute lookup, i.e. its `tp_getattro` is
/// not `PyObject_GenericGetAttr` (`codecs.StreamReader` / `StreamWriter`
/// define `__getattr__`).
fn hooks_getattr(class: &PyClass) -> bool {
    if class.base.is_none() && class.name == "object" {
        return false;
    }
    class.attrs.contains_key("__getattr__")
        || class.attrs.contains_key("__getattribute__")
        || class
            .base
            .iter()
            .chain(&class.extra_bases)
            .any(|base| hooks_getattr(&base.borrow()))
}

/// The method name in arity errors, as CPython reports it for `obj.m(...)`.
/// The method-call fast path calls the method descriptor, whose
/// `_PyObject_FunctionStr` names the defining type.  When `type(obj)`
/// customises attribute lookup, the call goes through a bound builtin method
/// instead, which names `type(obj).__qualname__`.
fn method_str(this: &Value, tp: &str, meth: &str) -> String {
    let class = crate::interpreter::value_class(this);
    if let ValueKind::PyClass(class) = class.kind() {
        let class = class.borrow();
        if hooks_getattr(&class) {
            return format!("{}.{meth}()", class.qualname);
        }
    }
    let name = tp.rsplit('.').next().unwrap_or(tp);
    format!("{name}.{meth}()")
}

/// A `METH_NOARGS` method.
fn no_args(this: &Value, rest: &[ExpandedCallArg], tp: &str, meth: &str) -> Result<()> {
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "{} takes no keyword arguments",
            method_str(this, tp, meth)
        )));
    }
    if !rest.is_empty() {
        return Err(type_error(format!(
            "{} takes no arguments ({} given)",
            method_str(this, tp, meth),
            rest.len()
        )));
    }
    Ok(())
}

/// A `METH_O` method (clinic `(self, arg, /)`).
fn one_arg(this: &Value, rest: &[ExpandedCallArg], tp: &str, meth: &str) -> Result<Value> {
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "{} takes no keyword arguments",
            method_str(this, tp, meth)
        )));
    }
    if rest.len() != 1 {
        return Err(type_error(format!(
            "{} takes exactly one argument ({} given)",
            method_str(this, tp, meth),
            rest.len()
        )));
    }
    Ok(rest[0].value.clone())
}

/// A clinic method with `cls: defining_class` and no other parameters.
fn defining_class_no_args(rest: &[ExpandedCallArg], meth: &str) -> Result<()> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err(type_error(format!("{meth}() takes no arguments")))
    }
}

/// A clinic method `(cls: defining_class, arg, /)`, parsed by
/// `_PyArg_UnpackKeywords` with one positional-only parameter.
fn defining_class_one_arg(rest: &[ExpandedCallArg], meth: &str) -> Result<Value> {
    let nargs = rest.iter().filter(|a| a.name.is_none()).count();
    if nargs == 1 && rest.len() == 1 {
        return Ok(rest[0].value.clone());
    }
    if rest.len() > 1 {
        return Err(type_error(format!(
            "{meth}() takes at most 1 {}argument ({} given)",
            if nargs == 0 { "keyword " } else { "" },
            rest.len()
        )));
    }
    Err(type_error(format!(
        "{meth}() takes exactly 1 positional argument ({nargs} given)"
    )))
}

/// The clinic `str(accept={str, NoneType})` converter of `errors`.
fn errors_arg(fname: &str, value: Option<&Value>) -> Result<ErrMode> {
    let Some(value) = value.filter(|v| !v.is_none()) else {
        return Ok(ErrMode::Strict);
    };
    match extract_str(value) {
        Some(s) if s.contains('\0') => Err(value_error("embedded null character")),
        Some(s) => Ok(ErrMode::from_name(Some(&s))),
        None => Err(type_error(format!(
            "{fname}() argument 'errors' must be str or None, not {}",
            value_type_name_str(value)
        ))),
    }
}

/// The `PyArg_ParseTupleAndKeywords` `"s"` converter of `errors` in
/// `__new__` (`None` is rejected).
fn new_errors_arg(fname: &str, pos: usize, value: Option<&Value>) -> Result<ErrMode> {
    let Some(value) = value else {
        return Ok(ErrMode::Strict);
    };
    match extract_str(value) {
        Some(s) if s.contains('\0') => Err(value_error("embedded null character")),
        Some(s) => Ok(ErrMode::from_name(Some(&s))),
        None => Err(type_error(format!(
            "{fname}() argument {pos} must be str, not {}",
            if value.is_none() {
                "None".into()
            } else {
                value_type_name_str(value)
            }
        ))),
    }
}

/// `PyLong_AsSsize_t` of a `size` argument (`None` is `-1`).
fn size_arg(value: Option<&Value>) -> Result<i64> {
    let Some(value) = value.filter(|v| !v.is_none()) else {
        return Ok(-1);
    };
    let Some(n) = int_value(value) else {
        return Err(type_error("arg 1 must be an integer"));
    };
    n.to_i64().ok_or_else(|| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t",
        )
    })
}

/// The `newpos` handling of `multibytecodec_{en,de}cerror`.
fn resolve_newpos(pos: &BigInt, len: usize) -> Result<usize> {
    let len = len as i64;
    let newpos = match pos.to_i64() {
        Some(n) if n < 0 => n + len,
        Some(n) => n,
        // `PyLong_AsSsize_t` overflowed: `-1` with an error set.
        None => -1,
    };
    if newpos < 0 || newpos > len {
        return Err(PyError::named(
            "IndexError",
            format!("position {newpos} from error handler out of bounds"),
        ));
    }
    Ok(newpos as usize)
}

/// The cached `UnicodeError` of one encode / decode call: created on the
/// first error, later errors only update `start` / `end` / `reason`.
fn reuse_exc(
    interp: &mut Interpreter,
    cached: &mut Option<Value>,
    start: usize,
    end: usize,
    reason: &str,
    create: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    if let Some(exc) = cached {
        let exc = exc.clone();
        set_attr(interp, &exc, "start", Value::int(start as i64))?;
        set_attr(interp, &exc, "end", Value::int(end as i64))?;
        set_attr(interp, &exc, "reason", Value::string(reason))?;
        return Ok(exc);
    }
    let exc = create()?;
    *cached = Some(exc.clone());
    Ok(exc)
}

// ── Encoding (`multibytecodec_encode` / `multibytecodec_encerror`) ───────────

struct EncBuf<'a> {
    /// `inobj`: the text the exception object reports.
    text: &'a str,
    cps: &'a [u32],
    inpos: usize,
    out: Vec<u8>,
    /// The size of CPython's output `bytes` object (`outbuf_end`): HZ output
    /// depends on when it runs out of room (see `engine::encode_step`).
    cap: usize,
    excobj: Option<Value>,
}

impl EncBuf<'_> {
    /// `expand_encodebuffer(buf, esize)`.
    fn expand(&mut self, esize: isize) {
        let orgsize = self.cap as isize;
        let incsize = if esize < (orgsize >> 1) {
            (orgsize >> 1) | 1
        } else {
            esize
        };
        self.cap = (orgsize + incsize) as usize;
    }

    /// `REQUIRE_ENCODEBUFFER(buf, s)`.
    fn require(&mut self, s: isize) {
        if s < 1 || self.out.len() as isize + s > self.cap as isize {
            self.expand(s);
        }
    }
}

/// `multibytecodec_encode`: the bytes and the number of characters consumed.
fn mb_encode(
    interp: &mut Interpreter,
    idx: usize,
    state: &mut State,
    text: &str,
    cps: &[u32],
    errors: &ErrMode,
    flags: u8,
) -> Result<(Vec<u8>, usize)> {
    if cps.is_empty() && flags & MBENC_RESET == 0 {
        return Ok((Vec::new(), 0));
    }
    let cap = cps.len() * 2 + 16;
    let mut buf = EncBuf {
        text,
        cps,
        inpos: 0,
        out: Vec::with_capacity(cap),
        cap,
        excobj: None,
    };
    while buf.inpos < cps.len() {
        let cap = buf.cap;
        match engine::encode_step(idx, state, cps, &mut buf.inpos, &mut buf.out, flags, cap) {
            Ok(()) => break,
            Err(MbErr::TooFew) if flags & MBENC_FLUSH == 0 => break,
            Err(e) => {
                encerror(interp, idx, state, &mut buf, errors, e)?;
                if e == MbErr::TooFew {
                    break;
                }
            }
        }
    }
    if flags & MBENC_RESET != 0 {
        loop {
            let cap = buf.cap;
            match engine::encreset(idx, state, &mut buf.out, cap) {
                Ok(()) => break,
                Err(e) => encerror(interp, idx, state, &mut buf, errors, e)?,
            }
        }
    }
    Ok((buf.out, buf.inpos))
}

/// `multibytecodec_encerror`.
fn encerror(
    interp: &mut Interpreter,
    idx: usize,
    state: &mut State,
    buf: &mut EncBuf<'_>,
    errors: &ErrMode,
    e: MbErr,
) -> Result<()> {
    let (esize, reason) = match e {
        MbErr::Illegal(n) => (n, REASON_ILLEGAL),
        // `esize = buf->inpos`, as in CPython.
        MbErr::TooFew => (buf.inpos, REASON_INCOMPLETE),
        MbErr::TooSmall => {
            buf.require(-1);
            return Ok(()); // retry
        }
        MbErr::Internal => return Err(internal_error()),
    };
    match errors {
        ErrMode::Replace => {
            // Encode `'?'` with the codec, else write it raw.
            let mut rpos = 0;
            let r = loop {
                let cap = buf.cap;
                match engine::encode_step(idx, state, &[0x3F], &mut rpos, &mut buf.out, 0, cap) {
                    Err(MbErr::TooSmall) => buf.require(-1),
                    r => break r,
                }
            };
            if r.is_err() {
                buf.require(1);
                buf.out.push(b'?');
            }
            buf.inpos += esize;
            return Ok(());
        }
        ErrMode::Ignore => {
            buf.inpos += esize;
            return Ok(());
        }
        ErrMode::Strict | ErrMode::Custom(_) => {}
    }
    let start = buf.inpos;
    let end = start + esize;
    let text = buf.text;
    let exc = reuse_exc(interp, &mut buf.excobj, start, end, reason, || {
        make_unicode_encode_error(engine::name(idx), text, start, end, reason)
    })?;
    let ErrMode::Custom(handler_name) = errors else {
        return Err(PyError::raised(exc));
    };
    let handler = lookup_error_by_name(handler_name)?;
    let res = call_pos(interp, handler, &[exc])?;
    let bad = || type_error(ENC_HANDLER_MSG);
    let (rep, pos) = as_pair(&res).ok_or_else(bad)?;
    let rep_str = extract_str(&rep);
    let rep_bytes = if rep_str.is_none() {
        Some(bytes_value(&rep).ok_or_else(bad)?)
    } else {
        None
    };
    let newpos = int_value(&pos).ok_or_else(bad)?;
    let encoded = match (rep_str, rep_bytes) {
        (Some(s), _) => {
            // The replacement is encoded strictly, sharing the shift state.
            let cps: Vec<u32> = cesu8_codepoints(&s).collect();
            mb_encode(interp, idx, state, &s, &cps, &ErrMode::Strict, MBENC_FLUSH)?.0
        }
        (None, Some(b)) => b,
        (None, None) => return Err(bad()),
    };
    if !encoded.is_empty() {
        buf.require(encoded.len() as isize);
        buf.out.extend_from_slice(&encoded);
    }
    buf.inpos = resolve_newpos(&newpos, buf.cps.len())?;
    Ok(())
}

// ── Decoding (`decoder_feed_buffer` / `multibytecodec_decerror`) ─────────────

struct DecBuf<'a> {
    /// `inbuf_top .. inbuf_end`.
    data: &'a [u8],
    /// `inbuf - inbuf_top`.
    pos: usize,
    out: &'a mut String,
    excobj: &'a mut Option<Value>,
}

/// `multibytecodec_decerror`.
fn decerror(
    interp: &mut Interpreter,
    idx: usize,
    buf: &mut DecBuf<'_>,
    errors: &ErrMode,
    e: MbErr,
) -> Result<()> {
    let (esize, reason) = match e {
        MbErr::Illegal(n) => (n, REASON_ILLEGAL),
        MbErr::TooFew => (buf.data.len() - buf.pos, REASON_INCOMPLETE),
        MbErr::TooSmall | MbErr::Internal => return Err(internal_error()),
    };
    match errors {
        ErrMode::Replace => {
            buf.out.push('\u{FFFD}');
            buf.pos += esize;
            return Ok(());
        }
        ErrMode::Ignore => {
            buf.pos += esize;
            return Ok(());
        }
        ErrMode::Strict | ErrMode::Custom(_) => {}
    }
    let start = buf.pos;
    let end = start + esize;
    let data = buf.data;
    let exc = reuse_exc(interp, buf.excobj, start, end, reason, || {
        make_unicode_decode_error(engine::name(idx), data, start, end, reason)
    })?;
    let ErrMode::Custom(handler_name) = errors else {
        return Err(PyError::raised(exc));
    };
    let handler = lookup_error_by_name(handler_name)?;
    let res = call_pos(interp, handler, &[exc])?;
    let bad = || type_error(DEC_HANDLER_MSG);
    let (rep, pos) = as_pair(&res).ok_or_else(bad)?;
    let rep = extract_str(&rep).ok_or_else(bad)?;
    let newpos = int_value(&pos).ok_or_else(bad)?;
    buf.out.push_str(&rep);
    buf.pos = resolve_newpos(&newpos, buf.data.len())?;
    Ok(())
}

/// `decoder_feed_buffer`: decode until the input ends or ends early.
fn feed(
    interp: &mut Interpreter,
    idx: usize,
    state: &mut State,
    buf: &mut DecBuf<'_>,
    errors: &ErrMode,
) -> Result<()> {
    while buf.pos < buf.data.len() {
        match engine::decode_step(idx, state, buf.data, &mut buf.pos, buf.out) {
            Ok(()) | Err(MbErr::TooFew) => break,
            Err(e) => decerror(interp, idx, buf, errors, e)?,
        }
    }
    Ok(())
}

// ── `MultibyteCodec` ─────────────────────────────────────────────────────────

/// Native state of a `MultibyteCodec` object.
struct CodecObj {
    idx: usize,
}

/// A new `MultibyteCodec` object of `class` for codec `idx` (`_getcodec`).
pub(crate) fn new_codec_object(class: &Rc<RefCell<PyClass>>, idx: usize) -> Result<Value> {
    let codec = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&codec, CodecObj { idx })?;
    Ok(codec)
}

/// `MultibyteCodec_Check(codec)`: the codec index of a `MultibyteCodec`.
fn codec_index(codec: &Value) -> Option<usize> {
    try_with_native_state::<CodecObj, _>(codec, |c| c.idx)
}

/// `_codecs_<module>.getcodec(encoding, /)` (`cjkcodecs.h`).
pub(crate) fn getcodec(
    interp: &mut Interpreter,
    module: engine::Module,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    // METH_O errors name the function as `_PyObject_FunctionStr` does.
    let suffix = module.suffix();
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "_codecs_{suffix}.getcodec() takes no keyword arguments"
        )));
    }
    if args.len() != 1 {
        return Err(type_error(format!(
            "_codecs_{suffix}.getcodec() takes exactly one argument ({} given)",
            args.len()
        )));
    }
    let Some(name) = extract_str(&args[0].value) else {
        return Err(type_error("encoding name must be a string."));
    };
    // `strcmp` on the UTF-8 buffer stops at an embedded NUL.
    let name = name.split('\0').next().unwrap_or_default();
    let idx = engine::find_in_module(module, name)
        .ok_or_else(|| PyError::named("LookupError", "no such codec is supported."))?;
    crate::builtin_modules::_multibytecodec::new_codec(interp, idx)
}

fn codec_self(this: &Value, meth: &str) -> Result<usize> {
    codec_index(this).ok_or_else(|| {
        type_error(format!(
            "descriptor '{meth}' for '{CODEC_TP}' objects doesn't apply to a '{}' object",
            value_type_name_str(this)
        ))
    })
}

/// `MultibyteCodec.encode(input, errors=None)`.
pub(crate) fn codec_encode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "encode", CODEC_TP)?;
    let idx = codec_self(this, "encode")?;
    let slots = parse_c("encode", &["input", "errors"], 1, rest)?;
    let input = slots[0].clone().unwrap_or_else(Value::none);
    let errors = errors_arg("encode", slots[1].as_ref())?;
    let text = text_of(interp, &input)?;
    let cps: Vec<u32> = cesu8_codepoints(&text).collect();
    let mut state: State = [0; 8];
    engine::encinit(idx, &mut state);
    let (out, _) = mb_encode(
        interp,
        idx,
        &mut state,
        &text,
        &cps,
        &errors,
        MBENC_FLUSH | MBENC_RESET,
    )?;
    Ok(Value::tuple(vec![
        Value::bytes(out),
        Value::int(cps.len() as i64),
    ]))
}

/// `MultibyteCodec.decode(input, errors=None)`.
pub(crate) fn codec_decode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "decode", CODEC_TP)?;
    let idx = codec_self(this, "decode")?;
    let slots = parse_c("decode", &["input", "errors"], 1, rest)?;
    let data = extract_bytes_like(interp, slots[0].as_ref().unwrap_or(&Value::none()))?;
    let errors = errors_arg("decode", slots[1].as_ref())?;
    if data.is_empty() {
        return Ok(Value::tuple(vec![Value::string(""), Value::int(0)]));
    }
    let mut state: State = [0; 8];
    engine::decinit(idx, &mut state);
    let mut out = String::with_capacity(data.len());
    let mut excobj = None;
    let mut buf = DecBuf {
        data: &data,
        pos: 0,
        out: &mut out,
        excobj: &mut excobj,
    };
    while buf.pos < data.len() {
        match engine::decode_step(idx, &mut state, buf.data, &mut buf.pos, buf.out) {
            Ok(()) => break,
            Err(e) => decerror(interp, idx, &mut buf, &errors, e)?,
        }
    }
    Ok(Value::tuple(vec![
        Value::string(out),
        Value::int(data.len() as i64),
    ]))
}

// ── Stateful contexts ────────────────────────────────────────────────────────

/// Which `_multibytecodec` class a context belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CtxKind {
    Encoder,
    Decoder,
    Reader,
    Writer,
}

impl CtxKind {
    pub(crate) fn tp_name(self) -> &'static str {
        match self {
            Self::Encoder => ENCODER_TP,
            Self::Decoder => DECODER_TP,
            Self::Reader => READER_TP,
            Self::Writer => WRITER_TP,
        }
    }

    fn short_name(self) -> &'static str {
        match self {
            Self::Encoder => "IncrementalEncoder",
            Self::Decoder => "IncrementalDecoder",
            Self::Reader => "StreamReader",
            Self::Writer => "StreamWriter",
        }
    }

    fn is_stream(self) -> bool {
        matches!(self, Self::Reader | Self::Writer)
    }

    fn is_encoder(self) -> bool {
        matches!(self, Self::Encoder | Self::Writer)
    }
}

/// `MultibyteStatefulCodecContext` plus the encoder `pending` str, the
/// decoder `pending[MAXDECPENDING]` buffer and the stream object.
#[derive(Clone)]
struct Ctx {
    idx: usize,
    errors: ErrMode,
    state: State,
    enc_pending: Option<Vec<u32>>,
    dec_pending: Vec<u8>,
    stream: Option<Value>,
}

impl NativeGcTraverse for Ctx {
    fn gc_traverse(&self, v: &mut GcVisitor<'_>) -> GcTraverse {
        if let Some(stream) = &self.stream {
            v.value(stream);
        }
        GcTraverse::Complete
    }

    fn gc_clear(&mut self) {
        self.stream = None;
    }
}

/// Run `f` on a copy of the context of `this` and store back its codec state
/// and pending buffers (also when `f` fails, as CPython mutates in place).
/// The copy keeps error handlers free to call back into the object.
fn with_ctx<R>(
    interp: &mut Interpreter,
    this: &Value,
    tp: &str,
    f: impl FnOnce(&mut Interpreter, &mut Ctx) -> Result<R>,
) -> Result<R> {
    let mut ctx = with_native_state(this, tp, |c: &Ctx| Ok(c.clone()))?;
    let out = f(interp, &mut ctx);
    let stored = with_native_state_mut(this, tp, |c: &mut Ctx| {
        c.state = ctx.state;
        c.enc_pending = ctx.enc_pending.take();
        c.dec_pending = std::mem::take(&mut ctx.dec_pending);
        Ok(())
    });
    let out = out?;
    stored?;
    Ok(out)
}

/// `mbiencoder_new` / `mbidecoder_new` / `mbstreamreader_new` /
/// `mbstreamwriter_new` (`__new__(cls, [stream,] errors=None)`).
pub(crate) fn ctx_new(
    interp: &mut Interpreter,
    kind: CtxKind,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let Some((cls_arg, rest)) = args.split_first() else {
        return Err(type_error(format!(
            "{}.__new__(): not enough arguments",
            kind.short_name()
        )));
    };
    let ValueKind::PyClass(cls) = cls_arg.value.kind() else {
        return Err(type_error(format!(
            "{0}.__new__(X): X is not a type object ({1})",
            kind.short_name(),
            value_type_name_str(&cls_arg.value)
        )));
    };
    let fname = kind.short_name();
    let (stream, errors) = if kind.is_stream() {
        let slots = parse_c(fname, &["stream", "errors"], 1, rest)?;
        (
            slots[0].clone(),
            new_errors_arg(fname, 2, slots[1].as_ref())?,
        )
    } else {
        let slots = parse_c(fname, &["errors"], 0, rest)?;
        (None, new_errors_arg(fname, 1, slots[0].as_ref())?)
    };
    let class = Value::py_class(Rc::clone(cls));
    // The static base types never have a `codec`; CPython's error names them
    // by `tp_name` (`_multibytecodec.<Class>`).
    if cls.borrow().error_name == Some(kind.tp_name()) {
        return Err(PyError::attribute_error(
            format!("type object '{}' has no attribute 'codec'", kind.tp_name()),
            Some("codec".to_string()),
            Some(class),
        ));
    }
    let codec = interp.get_attr(&class, "codec")?;
    let idx = codec_index(&codec).ok_or_else(|| type_error("codec is unexpected type"))?;
    let mut state: State = [0; 8];
    if kind.is_encoder() {
        engine::encinit(idx, &mut state);
    } else {
        engine::decinit(idx, &mut state);
    }
    let instance = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs: InstanceAttrs::new(),
    })));
    set_native_state_traced(
        &instance,
        Ctx {
            idx,
            errors,
            state,
            enc_pending: None,
            dec_pending: Vec::new(),
            stream,
        },
    )?;
    Ok(instance)
}

/// The `errors` getter shared by the four classes.
pub(crate) fn ctx_errors_get(this: &Value, kind: CtxKind) -> Result<Value> {
    with_native_state(this, kind.tp_name(), |c: &Ctx| {
        Ok(Value::string(c.errors.name()))
    })
}

/// The `errors` setter shared by the four classes.
pub(crate) fn ctx_errors_set(this: &Value, kind: CtxKind, value: &Value) -> Result<()> {
    let Some(name) = extract_str(value) else {
        return Err(type_error("errors must be a string"));
    };
    let mode = ErrMode::from_name(Some(&name));
    with_native_state_mut(this, kind.tp_name(), |c: &mut Ctx| {
        c.errors = mode;
        Ok(())
    })
}

/// The read-only `stream` member of the stream classes.
pub(crate) fn ctx_stream_get(this: &Value, kind: CtxKind) -> Result<Value> {
    with_native_state(this, kind.tp_name(), |c: &Ctx| {
        Ok(c.stream.clone().unwrap_or_else(Value::none))
    })
}

/// `encoder_encode_stateful`.
fn encode_stateful(
    interp: &mut Interpreter,
    ctx: &mut Ctx,
    input: &Value,
    final_: bool,
) -> Result<Vec<u8>> {
    let text = text_of(interp, input)?;
    let origpending = ctx.enc_pending.take();
    let (inbuf, cps) = match &origpending {
        Some(pending) => {
            let mut cps = pending.clone();
            cps.extend(cesu8_codepoints(&text));
            (codepoints_to_string(&cps), cps)
        }
        None => {
            let cps: Vec<u32> = cesu8_codepoints(&text).collect();
            (text, cps)
        }
    };
    let flags = if final_ { MBENC_FLUSH | MBENC_RESET } else { 0 };
    let (out, inpos) = match mb_encode(
        interp,
        ctx.idx,
        &mut ctx.state,
        &inbuf,
        &cps,
        &ctx.errors,
        flags,
    ) {
        Ok(r) => r,
        Err(e) => {
            ctx.enc_pending = origpending;
            return Err(e);
        }
    };
    if inpos < cps.len() {
        if cps.len() - inpos > MAXENCPENDING {
            return Err(unicode_error("pending buffer overflow"));
        }
        ctx.enc_pending = Some(cps[inpos..].to_vec());
    }
    Ok(out)
}

/// `decoder_append_pending`.
fn append_pending(ctx: &mut Ctx, rest: &[u8]) -> Result<()> {
    if rest.len() + ctx.dec_pending.len() > MAXDECPENDING {
        return Err(unicode_error("pending buffer overflow"));
    }
    ctx.dec_pending.extend_from_slice(rest);
    Ok(())
}

// ── `MultibyteIncrementalEncoder` ───────────────────────────────────────────

/// `MultibyteIncrementalEncoder.encode(input, final=False)`.
pub(crate) fn encoder_encode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "encode", ENCODER_TP)?;
    let slots = parse_c("encode", &["input", "final"], 1, rest)?;
    let input = slots[0].clone().unwrap_or_else(Value::none);
    let final_ = match &slots[1] {
        Some(v) => interp.truthy_value(v)?,
        None => false,
    };
    with_ctx(interp, this, ENCODER_TP, |interp, ctx| {
        encode_stateful(interp, ctx, &input, final_).map(Value::bytes)
    })
}

/// `MultibyteIncrementalEncoder.getstate()`: an `int` of the bytes
/// `[len(pending utf-8), pending utf-8, state.c[8]]`, little-endian.
pub(crate) fn encoder_getstate(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "getstate", ENCODER_TP)?;
    no_args(this, rest, ENCODER_TP, "getstate")?;
    let (pending, state) = with_native_state(this, ENCODER_TP, |c: &Ctx| {
        Ok((c.enc_pending.clone(), c.state))
    })?;
    let mut bytes = Vec::with_capacity(1 + 4 * MAXENCPENDING + 8);
    match pending {
        Some(pending) => {
            let utf8 = codepoints_to_string(&pending);
            if utf8.len() > 4 * MAXENCPENDING {
                return Err(unicode_error("pending buffer too large"));
            }
            bytes.push(utf8.len() as u8);
            bytes.extend_from_slice(utf8.as_bytes());
        }
        None => bytes.push(0),
    }
    bytes.extend_from_slice(&state);
    Ok(Value::bigint(BigInt::from_bytes_le(Sign::Plus, &bytes)))
}

/// `MultibyteIncrementalEncoder.setstate(state)`.
pub(crate) fn encoder_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = receiver(args, "setstate", ENCODER_TP)?;
    let arg = one_arg(this, rest, ENCODER_TP, "setstate")?;
    let Some(n) = int_value(&arg) else {
        return Err(type_error(format!(
            "setstate() argument must be int, not {}",
            value_type_name_str(&arg)
        )));
    };
    let bytes = as_byte_array(&n, 1 + 4 * MAXENCPENDING + 8)?;
    let plen = usize::from(bytes[0]);
    if plen > 4 * MAXENCPENDING {
        return Err(unicode_error("pending buffer too large"));
    }
    // `PyUnicode_DecodeUTF8(..., "strict")`.
    let decoded = call_method(
        interp,
        &Value::bytes(bytes[1..1 + plen].to_vec()),
        "decode",
        &[Value::string("utf-8")],
    )?;
    let pending: Vec<u32> = cesu8_codepoints(&extract_str(&decoded).unwrap_or_default()).collect();
    let mut state: State = [0; 8];
    state.copy_from_slice(&bytes[1 + plen..1 + plen + 8]);
    with_native_state_mut(this, ENCODER_TP, |c: &mut Ctx| {
        c.enc_pending = Some(pending);
        c.state = state;
        Ok(())
    })?;
    Ok(Value::none())
}

/// `MultibyteIncrementalEncoder.reset()`.
pub(crate) fn encoder_reset(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "reset", ENCODER_TP)?;
    no_args(this, rest, ENCODER_TP, "reset")?;
    with_native_state_mut(this, ENCODER_TP, |c: &mut Ctx| {
        // The escape sequence `encreset` writes (into a 4-byte buffer) is
        // discarded.
        let mut sink = Vec::new();
        engine::encreset(c.idx, &mut c.state, &mut sink, 4).map_err(|_| internal_error())?;
        c.enc_pending = None;
        Ok(())
    })?;
    Ok(Value::none())
}

// ── `MultibyteIncrementalDecoder` ───────────────────────────────────────────

/// `MultibyteIncrementalDecoder.decode(input, final=False)`.
pub(crate) fn decoder_decode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "decode", DECODER_TP)?;
    let slots = parse_c("decode", &["input", "final"], 1, rest)?;
    let data = extract_bytes_like(interp, slots[0].as_ref().unwrap_or(&Value::none()))?;
    let final_ = match &slots[1] {
        Some(v) => interp.truthy_value(v)?,
        None => false,
    };
    with_ctx(interp, this, DECODER_TP, |interp, ctx| {
        let origpending = std::mem::take(&mut ctx.dec_pending);
        let wdata = if origpending.is_empty() {
            data
        } else {
            let mut w = origpending.clone();
            w.extend_from_slice(&data);
            w
        };
        let mut out = String::with_capacity(wdata.len());
        let mut excobj = None;
        let mut buf = DecBuf {
            data: &wdata,
            pos: 0,
            out: &mut out,
            excobj: &mut excobj,
        };
        // A failure here loses the pending bytes, as in CPython.
        feed(interp, ctx.idx, &mut ctx.state, &mut buf, &ctx.errors)?;
        if final_
            && buf.pos < wdata.len()
            && let Err(e) = decerror(interp, ctx.idx, &mut buf, &ctx.errors, MbErr::TooFew)
        {
            ctx.dec_pending = origpending;
            return Err(e);
        }
        let pos = buf.pos;
        if pos < wdata.len() {
            append_pending(ctx, &wdata[pos..])?;
        }
        Ok(Value::string(out))
    })
}

/// `MultibyteIncrementalDecoder.getstate()`: `(pending, int(state.c))`.
pub(crate) fn decoder_getstate(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "getstate", DECODER_TP)?;
    no_args(this, rest, DECODER_TP, "getstate")?;
    let (pending, state) = with_native_state(this, DECODER_TP, |c: &Ctx| {
        Ok((c.dec_pending.clone(), c.state))
    })?;
    Ok(Value::tuple(vec![
        Value::bytes(pending),
        Value::bigint(BigInt::from_bytes_le(Sign::Plus, &state)),
    ]))
}

/// `MultibyteIncrementalDecoder.setstate(state)`.
pub(crate) fn decoder_setstate(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "setstate", DECODER_TP)?;
    let arg = one_arg(this, rest, DECODER_TP, "setstate")?;
    let Some(items) = tuple_items(&arg) else {
        return Err(type_error(format!(
            "setstate() argument must be tuple, not {}",
            value_type_name_str(&arg)
        )));
    };
    let illegal = || type_error("setstate(): illegal state argument");
    if items.len() != 2 {
        return Err(illegal());
    }
    let buffer = bytes_value(&items[0]).ok_or_else(illegal)?;
    let n = int_value(&items[1]).ok_or_else(illegal)?;
    let statebytes = as_byte_array(&n, 8)?;
    if buffer.len() > MAXDECPENDING {
        return Err(unicode_error("pending buffer too large"));
    }
    with_native_state_mut(this, DECODER_TP, |c: &mut Ctx| {
        c.dec_pending = buffer;
        c.state.copy_from_slice(&statebytes);
        Ok(())
    })?;
    Ok(Value::none())
}

/// `MultibyteIncrementalDecoder.reset()` / `MultibyteStreamReader.reset()`.
pub(crate) fn decoder_reset(args: &[ExpandedCallArg], kind: CtxKind) -> Result<Value> {
    let (this, rest) = receiver(args, "reset", kind.tp_name())?;
    no_args(this, rest, kind.tp_name(), "reset")?;
    with_native_state_mut(this, kind.tp_name(), |c: &mut Ctx| {
        engine::decreset(c.idx, &mut c.state);
        c.dec_pending.clear();
        Ok(())
    })?;
    Ok(Value::none())
}

// ── `MultibyteStreamReader` ─────────────────────────────────────────────────

/// `mbstreamreader_iread`.
fn reader_iread(
    interp: &mut Interpreter,
    this: &Value,
    method: &str,
    mut sizehint: i64,
) -> Result<Value> {
    if sizehint == 0 {
        return Ok(Value::string(""));
    }
    let stream = ctx_stream_get(this, CtxKind::Reader)?;
    let mut out = String::new();
    // The exception object outlives the retries, as in CPython.
    let mut excobj: Option<Value> = None;
    loop {
        let cres = if sizehint < 0 {
            call_method(interp, &stream, method, &[])?
        } else {
            // `PyObject_CallMethod(stream, method, "i", sizehint)`.
            call_method(
                interp,
                &stream,
                method,
                &[Value::int(i64::from(sizehint as i32))],
            )?
        };
        let Some(chunk) = bytes_value(&cres) else {
            return Err(type_error(format!(
                "stream function returned a non-bytes object ({})",
                value_type_name_str(&cres)
            )));
        };
        let endoffile = chunk.is_empty();
        let rsize = with_ctx(interp, this, READER_TP, |interp, ctx| {
            let data = if ctx.dec_pending.is_empty() {
                chunk
            } else {
                let mut d = std::mem::take(&mut ctx.dec_pending);
                d.extend_from_slice(&chunk);
                d
            };
            let rsize = data.len();
            let mut buf = DecBuf {
                data: &data,
                pos: 0,
                out: &mut out,
                excobj: &mut excobj,
            };
            if rsize > 0 {
                feed(interp, ctx.idx, &mut ctx.state, &mut buf, &ctx.errors)?;
            }
            if (endoffile || sizehint < 0) && buf.pos < rsize {
                decerror(interp, ctx.idx, &mut buf, &ctx.errors, MbErr::TooFew)?;
            }
            let pos = buf.pos;
            if pos < rsize {
                append_pending(ctx, &data[pos..])?;
            }
            Ok(rsize)
        })?;
        if sizehint < 0 || !out.is_empty() || rsize == 0 {
            break;
        }
        sizehint = 1; // read one more byte and retry
    }
    Ok(Value::string(out))
}

/// The positional-only `sizeobj=None` argument of the reader methods.
fn reader_size(this: &Value, rest: &[ExpandedCallArg], meth: &str) -> Result<i64> {
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "{} takes no keyword arguments",
            method_str(this, READER_TP, meth)
        )));
    }
    if rest.len() > 1 {
        return Err(type_error(format!(
            "{meth} expected at most 1 argument, got {}",
            rest.len()
        )));
    }
    size_arg(rest.first().map(|a| &a.value))
}

/// `MultibyteStreamReader.read(sizeobj=None, /)`.
pub(crate) fn reader_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "read", READER_TP)?;
    let size = reader_size(this, rest, "read")?;
    reader_iread(interp, this, "read", size)
}

/// `MultibyteStreamReader.readline(sizeobj=None, /)`.
pub(crate) fn reader_readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "readline", READER_TP)?;
    let size = reader_size(this, rest, "readline")?;
    reader_iread(interp, this, "readline", size)
}

/// `MultibyteStreamReader.readlines(sizehintobj=None, /)`.
pub(crate) fn reader_readlines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = receiver(args, "readlines", READER_TP)?;
    let size = reader_size(this, rest, "readlines")?;
    let text = reader_iread(interp, this, "read", size)?;
    call_method(interp, &text, "splitlines", &[Value::bool_(true)])
}

// ── `MultibyteStreamWriter` ─────────────────────────────────────────────────

/// `mbstreamwriter_iwrite`.
fn writer_iwrite(interp: &mut Interpreter, this: &Value, strobj: &Value) -> Result<()> {
    let (bytes, stream) = with_ctx(interp, this, WRITER_TP, |interp, ctx| {
        let bytes = encode_stateful(interp, ctx, strobj, false)?;
        Ok((bytes, ctx.stream.clone().unwrap_or_else(Value::none)))
    })?;
    call_method(interp, &stream, "write", &[Value::bytes(bytes)])?;
    Ok(())
}

/// `MultibyteStreamWriter.write(strobj, /)`.
pub(crate) fn writer_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "write", WRITER_TP)?;
    let strobj = defining_class_one_arg(rest, "write")?;
    writer_iwrite(interp, this, &strobj)?;
    Ok(Value::none())
}

/// `PySequence_Check(v)`.
fn is_sequence(interp: &mut Interpreter, v: &Value) -> Result<bool> {
    match v.kind() {
        ValueKind::List(_) | ValueKind::Tuple(_) | ValueKind::Str(_) | ValueKind::Bytes(_) => {
            return Ok(true);
        }
        ValueKind::Dict(_) => return Ok(false),
        _ => {}
    }
    if builtin_data_backing(v).is_some_and(|b| matches!(b.kind(), ValueKind::Dict(_))) {
        return Ok(false);
    }
    let ty = call_pos(
        interp,
        Value::builtin_function("type"),
        std::slice::from_ref(v),
    )?;
    Ok(interp.get_attr(&ty, "__getitem__").is_ok())
}

/// `MultibyteStreamWriter.writelines(lines, /)`.
pub(crate) fn writer_writelines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = receiver(args, "writelines", WRITER_TP)?;
    let lines = defining_class_one_arg(rest, "writelines")?;
    if !is_sequence(interp, &lines)? {
        return Err(type_error("arg must be a sequence object"));
    }
    let mut i = 0;
    // The length is re-read every round: it can change within the loop.
    while i < py_len(interp, &lines)? {
        let item = call_method(interp, &lines, "__getitem__", &[Value::int(i as i64)])?;
        writer_iwrite(interp, this, &item)?;
        i += 1;
    }
    Ok(Value::none())
}

/// `MultibyteStreamWriter.reset()`: flush the pending characters.  Without
/// pending characters nothing is written, not even the return to the initial
/// shift state (CPython behaves the same way).
pub(crate) fn writer_reset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args, "reset", WRITER_TP)?;
    defining_class_no_args(rest, "reset")?;
    let flushed = with_ctx(interp, this, WRITER_TP, |interp, ctx| {
        let Some(pending) = ctx.enc_pending.take() else {
            return Ok(None);
        };
        let text = codepoints_to_string(&pending);
        let (bytes, _) = mb_encode(
            interp,
            ctx.idx,
            &mut ctx.state,
            &text,
            &pending,
            &ctx.errors,
            MBENC_FLUSH | MBENC_RESET,
        )?;
        Ok(Some((
            bytes,
            ctx.stream.clone().unwrap_or_else(Value::none),
        )))
    })?;
    if let Some((bytes, stream)) = flushed
        && !bytes.is_empty()
    {
        call_method(interp, &stream, "write", &[Value::bytes(bytes)])?;
    }
    Ok(Value::none())
}

// ── `encodings.<codec>` classes and `CodecInfo` ──────────────────────────────

/// The objects of a generated `encodings.<codec>` module.
#[derive(Clone)]
pub(crate) struct CjkParts {
    pub(crate) codec: Value,
    pub(crate) codec_class: Value,
    pub(crate) inc_enc: Value,
    pub(crate) inc_dec: Value,
    pub(crate) reader: Value,
    pub(crate) writer: Value,
}

/// `type(name, bases, {'__module__': module, '__qualname__': name, **attrs})`.
fn make_type(
    interp: &mut Interpreter,
    name: &str,
    module: &str,
    bases: Vec<Value>,
    attrs: Vec<(&str, Value)>,
) -> Result<Value> {
    let mut ns = PyDict::default();
    ns.insert(PyKey::str_from("__module__"), Value::string(module));
    ns.insert(PyKey::str_from("__qualname__"), Value::string(name));
    for (key, value) in attrs {
        ns.insert(PyKey::str_from(key), value);
    }
    call_pos(
        interp,
        Value::builtin_function("type"),
        &[Value::string(name), Value::tuple(bases), Value::dict(ns)],
    )
}

/// The classes of `encodings.<codec>` for codec `idx`, built once per
/// interpreter (`codecs.lookup` and the module share them):
///
/// ```python
/// codec = _codecs_xx.getcodec('<name>')
/// class Codec(codecs.Codec):
///     encode = codec.encode
///     decode = codec.decode
/// class IncrementalEncoder(mbc.MultibyteIncrementalEncoder, codecs.IncrementalEncoder):
///     codec = codec
/// class IncrementalDecoder(mbc.MultibyteIncrementalDecoder, codecs.IncrementalDecoder):
///     codec = codec
/// class StreamReader(Codec, mbc.MultibyteStreamReader, codecs.StreamReader):
///     codec = codec
/// class StreamWriter(Codec, mbc.MultibyteStreamWriter, codecs.StreamWriter):
///     codec = codec
/// ```
pub(crate) fn cjk_parts(interp: &mut Interpreter, idx: usize) -> Result<CjkParts> {
    if let Some(parts) = with_state(|st| st.cjk_parts.get(&idx).cloned()) {
        return Ok(parts);
    }
    let module = format!("encodings.{}", engine::name(idx));
    let mbc = interp.load_module("_multibytecodec")?;
    let codecs_mod = interp.load_module("codecs")?;
    let codec = crate::builtin_modules::_multibytecodec::new_codec(interp, idx)?;
    let mut get = |obj: &Value, name: &str| interp.get_attr(obj, name);
    let encode = get(&codec, "encode")?;
    let decode = get(&codec, "decode")?;
    let codecs_codec = get(&codecs_mod, "Codec")?;
    let codecs_ie = get(&codecs_mod, "IncrementalEncoder")?;
    let codecs_id = get(&codecs_mod, "IncrementalDecoder")?;
    let codecs_sr = get(&codecs_mod, "StreamReader")?;
    let codecs_sw = get(&codecs_mod, "StreamWriter")?;
    let mbc_ie = get(&mbc, "MultibyteIncrementalEncoder")?;
    let mbc_id = get(&mbc, "MultibyteIncrementalDecoder")?;
    let mbc_sr = get(&mbc, "MultibyteStreamReader")?;
    let mbc_sw = get(&mbc, "MultibyteStreamWriter")?;
    let codec_class = make_type(
        interp,
        "Codec",
        &module,
        vec![codecs_codec],
        vec![("encode", encode), ("decode", decode)],
    )?;
    let inc_enc = make_type(
        interp,
        "IncrementalEncoder",
        &module,
        vec![mbc_ie, codecs_ie],
        vec![("codec", codec.clone())],
    )?;
    let inc_dec = make_type(
        interp,
        "IncrementalDecoder",
        &module,
        vec![mbc_id, codecs_id],
        vec![("codec", codec.clone())],
    )?;
    let reader = make_type(
        interp,
        "StreamReader",
        &module,
        vec![codec_class.clone(), mbc_sr, codecs_sr],
        vec![("codec", codec.clone())],
    )?;
    let writer = make_type(
        interp,
        "StreamWriter",
        &module,
        vec![codec_class.clone(), mbc_sw, codecs_sw],
        vec![("codec", codec.clone())],
    )?;
    let parts = CjkParts {
        codec,
        codec_class,
        inc_enc,
        inc_dec,
        reader,
        writer,
    };
    with_state_mut(|st| {
        st.cjk_parts.insert(idx, parts.clone());
    });
    Ok(parts)
}

/// `encodings.<codec>.getregentry()`: a new `CodecInfo` for codec `idx`.
pub(crate) fn new_codec_info(interp: &mut Interpreter, idx: usize) -> Result<Value> {
    let parts = cjk_parts(interp, idx)?;
    let codec_a = call_pos(interp, parts.codec_class.clone(), &[])?;
    let encode = interp.get_attr(&codec_a, "encode")?;
    let codec_b = call_pos(interp, parts.codec_class.clone(), &[])?;
    let decode = interp.get_attr(&codec_b, "decode")?;
    let ci_cls = with_state(|st| st.codec_info_class.clone())
        .ok_or_else(|| PyError::runtime("codecs: CodecInfo missing".into()))?;
    build_codec_info(
        interp,
        &ci_cls,
        engine::name(idx),
        encode,
        decode,
        parts.inc_enc,
        parts.inc_dec,
        parts.reader,
        parts.writer,
        true,
    )
}

/// The `CodecInfo` `codecs.lookup` returns for codec `idx` (cached).
pub(super) fn codec_info_for(interp: &mut Interpreter, idx: usize) -> Result<Value> {
    if let Some(info) = with_state(|st| st.cjk_infos.get(&idx).cloned()) {
        return Ok(info);
    }
    let info = new_codec_info(interp, idx)?;
    with_state_mut(|st| {
        st.cjk_infos.insert(idx, info.clone());
    });
    Ok(info)
}
