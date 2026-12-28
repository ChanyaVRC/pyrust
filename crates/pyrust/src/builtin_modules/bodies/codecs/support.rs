//! Per-interpreter `gil_local!` state, Python interop helpers, and Unicode
//! exception utilities for the native `codecs` module.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, instantiate_unicode_decode_error,
    instantiate_unicode_encode_error, lookup_exc_class, value_type_name_str,
};
use crate::value::{PyClass, Value, ValueKind};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

/// Built-in stateless codec identity for generic IncrementalEncoder/Decoder
/// dispatch without exposing private attributes on classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StatelessCodecKind {
    Utf8,
    Utf16Le,
    Utf16Be,
    Utf32Le,
    Utf32Be,
    Ascii,
    Latin1,
    Cp1252,
    /// Built-in single-byte charmap code page (index into `single_byte_tables::CODECS`).
    SingleByte(u8),
    UnicodeEscape,
    RawUnicodeEscape,
    Utf7,
    Rot13,
    Hex,
    Base64,
    Quopri,
    Uu,
    #[cfg(windows)]
    Mbcs,
    #[cfg(windows)]
    Oem,
}

/// Hidden classes needed to build single-byte `CodecInfo` objects lazily.
#[derive(Clone)]
pub(super) struct SingleByteSupport {
    pub(super) codec_class: ClassRc,
    pub(super) stateless_enc_base: ClassRc,
    pub(super) stateless_dec_base: ClassRc,
    pub(super) sr_base: ClassRc,
    pub(super) sw_base: ClassRc,
}

/// Per-interpreter codec registry, error handler table, lookup cache, and
/// cached class references.
pub(super) struct CodecsState {
    pub(super) error_registry: IndexMap<String, Value>,
    pub(super) search_path: Vec<Value>,
    pub(super) search_cache: HashMap<String, Value>,
    pub(super) builtin_codecs: HashMap<String, Value>,
    pub(super) encodings_loaded: bool,
    pub(super) codec_info_class: Option<ClassRc>,
    pub(super) stream_reader_writer_class: Option<ClassRc>,
    pub(super) stream_recoder_class: Option<ClassRc>,
    pub(super) stateless_inc_encoders: HashMap<usize, StatelessCodecKind>,
    pub(super) stateless_inc_decoders: HashMap<usize, StatelessCodecKind>,
    pub(super) utf_8_decode_fn: Option<Value>,
    pub(super) utf_8_encode_fn: Option<Value>,
    pub(super) utf_16_le_encode_fn: Option<Value>,
    pub(super) utf_16_be_encode_fn: Option<Value>,
    pub(super) utf_16_le_decode_fn: Option<Value>,
    pub(super) utf_16_be_decode_fn: Option<Value>,
    pub(super) utf_32_le_encode_fn: Option<Value>,
    pub(super) utf_32_be_encode_fn: Option<Value>,
    pub(super) utf_32_le_decode_fn: Option<Value>,
    pub(super) utf_32_be_decode_fn: Option<Value>,
    pub(super) single_byte: Option<SingleByteSupport>,
    pub(super) single_byte_infos: HashMap<usize, Value>,
    /// `encodings.<cjk codec>` classes, by `pyrust_builtins::cjk` index.
    pub(super) cjk_parts: HashMap<usize, super::cjk::CjkParts>,
    /// `codecs.lookup` results of the CJK codecs, by index.
    pub(super) cjk_infos: HashMap<usize, Value>,
}

impl Default for CodecsState {
    fn default() -> Self {
        Self {
            error_registry: IndexMap::new(),
            search_path: Vec::new(),
            search_cache: HashMap::new(),
            builtin_codecs: HashMap::new(),
            encodings_loaded: false,
            codec_info_class: None,
            stream_reader_writer_class: None,
            stream_recoder_class: None,
            stateless_inc_encoders: HashMap::new(),
            stateless_inc_decoders: HashMap::new(),
            utf_8_decode_fn: None,
            utf_8_encode_fn: None,
            utf_16_le_encode_fn: None,
            utf_16_be_encode_fn: None,
            utf_16_le_decode_fn: None,
            utf_16_be_decode_fn: None,
            utf_32_le_encode_fn: None,
            utf_32_be_encode_fn: None,
            utf_32_le_decode_fn: None,
            utf_32_be_decode_fn: None,
            single_byte: None,
            single_byte_infos: HashMap::new(),
            cjk_parts: HashMap::new(),
            cjk_infos: HashMap::new(),
        }
    }
}

// Per-interpreter state (`gil_local!`):
// (a) Why: CPython stores the codec search path, codec lookup cache, and
//     error-handler registry in `PyInterpreterState.codecs`. Built-in codecs
//     and native classes are `!Send` (`Rc`-backed) Python objects scoped to
//     one interpreter.
// (b) Multi-interpreter / multi-threaded impact: `gil_local!` isolates each
//     interpreter's codec & error-handler registries cleanly.
pyrust_core::gil_local! {
    static STATE: RefCell<CodecsState> = RefCell::new(CodecsState::default());
}

pub(super) fn with_state<R>(f: impl FnOnce(&CodecsState) -> R) -> R {
    STATE.with(|cell| f(&cell.borrow()))
}

pub(super) fn with_state_mut<R>(f: impl FnOnce(&mut CodecsState) -> R) -> R {
    STATE.with(|cell| f(&mut cell.borrow_mut()))
}

/// Normalize an encoding name matching CPython's `encodings.normalize_encoding`
/// and `_codecs` `normalizestring`.
pub(super) fn normalize_encoding(encoding: &str) -> String {
    let mut out = String::with_capacity(encoding.len());
    let mut punct = false;
    for ch in encoding.chars() {
        if ch.is_alphanumeric() || ch == '.' {
            if punct && !out.is_empty() {
                out.push('_');
            }
            if ch.is_ascii() {
                out.push(ch.to_ascii_lowercase());
            } else {
                out.push(ch);
            }
            punct = false;
        } else {
            punct = true;
        }
    }
    out
}

pub(super) fn is_big_endian_host() -> bool {
    cfg!(target_endian = "big")
}

/// Extract a `str` (or `str` subclass) value.
pub(super) fn extract_str(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        return Some(s.to_owned());
    }
    if let Some(backing) = builtin_data_backing(val)
        && let Some(s) = backing.as_str()
    {
        return Some(s.to_owned());
    }
    None
}

/// Require a `str` argument for a low-level encoder function.
pub(super) fn require_str(val: &Value, func_name: &str) -> Result<String> {
    extract_str(val).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "{func_name}() argument 1 must be str, not {}",
                value_type_name_str(val)
            ),
        )
    })
}

/// Extract bytes from any bytes-like object (`bytes`, `bytearray`, `memoryview`,
/// `array.array`, `bytes`/`bytearray` subclasses, PEP 688 `__buffer__`).
pub(super) fn extract_bytes_like(interp: &mut Interpreter, val: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(rc) = val.kind() {
        return Ok(rc.as_ref().clone());
    }
    if let Some(snap) = pyrust_builtins::bytearray::as_bytearray_snapshot(val) {
        return Ok(snap);
    }
    if pyrust_builtins::memoryview::is_memoryview(val) {
        return pyrust_builtins::memoryview::to_bytes_checked(val);
    }
    if let Some(snap) = crate::builtin_modules::array::buffer_snapshot(val) {
        return Ok(snap);
    }
    match PyBytesLike::try_from_value_with_interp(interp, val, "codecs", "input") {
        Ok(b) => Ok(b.into_vec()),
        Err(_) => Err(PyError::named(
            "TypeError",
            format!(
                "a bytes-like object is required, not '{}'",
                value_type_name_str(val)
            ),
        )),
    }
}

/// Arg-clinic `str(accept={str, buffer})`: a `str` is taken as its UTF-8 bytes.
pub(super) fn extract_str_or_bytes_like(interp: &mut Interpreter, val: &Value) -> Result<Vec<u8>> {
    match val.as_str() {
        Some(text) => Ok(text.as_bytes().to_vec()),
        None => extract_bytes_like(interp, val),
    }
}

/// Validate and normalize the `errors` argument (`None` -> `"strict"`).
pub(super) fn check_errors_arg(val: Option<Value>) -> Result<String> {
    match val {
        None => Ok("strict".to_string()),
        Some(v) if v.is_none() => Ok("strict".to_string()),
        Some(v) => extract_str(&v).ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!("errors must be a string, not {}", value_type_name_str(&v)),
            )
        }),
    }
}

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

pub(super) fn lookup_error_exc(msg: impl Into<String>) -> PyError {
    PyError::named("LookupError", msg.into())
}

pub(super) fn call_pos(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

pub(super) fn call_with_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (name, value) in kw {
        expanded.push(ExpandedCallArg {
            name: Some(name.clone()),
            value: value.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

pub(super) fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_pos(interp, callee, pos)
}

pub(super) fn call_method_kw(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

pub(super) fn set_attr(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    val: Value,
) -> Result<()> {
    call_pos(
        interp,
        Value::builtin_function("setattr"),
        &[target.clone(), Value::string(name), val],
    )?;
    Ok(())
}

pub(super) fn del_attr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<()> {
    call_pos(
        interp,
        Value::builtin_function("delattr"),
        &[target.clone(), Value::string(name)],
    )?;
    Ok(())
}

pub(super) fn is_callable(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    let r = call_pos(
        interp,
        Value::builtin_function("callable"),
        std::slice::from_ref(val),
    )?;
    interp.truthy_value(&r)
}

pub(super) fn isinstance(interp: &mut Interpreter, obj: &Value, classinfo: Value) -> Result<bool> {
    let r = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), classinfo],
    )?;
    interp.truthy_value(&r)
}

pub(super) fn isinstance_exc(
    interp: &mut Interpreter,
    obj: &Value,
    exc_name: &str,
) -> Result<bool> {
    let Some(cls) = lookup_exc_class(exc_name) else {
        return Ok(false);
    };
    isinstance(interp, obj, Value::py_class(cls))
}

pub(super) fn staticmethod_wrap(interp: &mut Interpreter, func: Value) -> Result<Value> {
    call_pos(interp, Value::builtin_function("staticmethod"), &[func])
}

pub(super) fn py_len(interp: &mut Interpreter, val: &Value) -> Result<usize> {
    let r = call_pos(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(val),
    )?;
    r.as_int()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| type_error("object has invalid length"))
}

pub(super) fn make_unicode_encode_error(
    encoding: &str,
    object: &str,
    start: usize,
    end: usize,
    reason: &str,
) -> Result<Value> {
    let class = lookup_exc_class("UnicodeEncodeError")
        .ok_or_else(|| PyError::runtime("UnicodeEncodeError missing".to_string()))?;
    Ok(instantiate_unicode_encode_error(
        class,
        encoding.to_string(),
        object.to_string(),
        start,
        end,
        reason.to_string(),
    ))
}

pub(super) fn make_unicode_decode_error(
    encoding: &str,
    object: &[u8],
    start: usize,
    end: usize,
    reason: &str,
) -> Result<Value> {
    let class = lookup_exc_class("UnicodeDecodeError")
        .ok_or_else(|| PyError::runtime("UnicodeDecodeError missing".to_string()))?;
    Ok(instantiate_unicode_decode_error(
        class,
        encoding.to_string(),
        object.to_vec(),
        start,
        end,
        reason.to_string(),
    ))
}

/// Extract `(start, end)` integer indices from a `UnicodeError` exception.
pub(super) fn extract_exc_span(interp: &mut Interpreter, exc: &Value) -> Result<(usize, usize)> {
    let start_val = interp.get_attr(exc, "start")?;
    let end_val = interp.get_attr(exc, "end")?;
    let start = start_val
        .as_int()
        .ok_or_else(|| type_error("exception start must be int"))?;
    let end = end_val
        .as_int()
        .ok_or_else(|| type_error("exception end must be int"))?;
    let start = if start < 0 { 0 } else { start as usize };
    let end = if end < 0 { 0 } else { end as usize };
    Ok((start, end))
}

/// Build a `str` from a slice of Unicode codepoints (including lone surrogates
/// in CESU-8 representation).
pub(super) fn codepoints_to_string(cps: &[u32]) -> String {
    let mut out = String::with_capacity(cps.len());
    for &cp in cps {
        if let Some(ch) = char::from_u32(cp) {
            out.push(ch);
        } else {
            out.push_str(&pyrust_core::cesu8_encode_codepoint(cp));
        }
    }
    out
}

/// Format a codepoint as `\xHH`, `\uHHHH`, or `\UHHHHHHHH`.
pub(super) fn escape_codepoint(cp: u32) -> String {
    if cp < 0x100 {
        format!("\\x{cp:02x}")
    } else if cp < 0x10000 {
        format!("\\u{cp:04x}")
    } else {
        format!("\\U{cp:08x}")
    }
}

/// Walk the MRO of `self_val`'s class to find a registered
/// `StatelessCodecKind`.
pub(super) fn find_stateless_codec_kind(
    self_val: &Value,
    is_encoder: bool,
) -> Option<StatelessCodecKind> {
    let ValueKind::PyInstance(inst) = self_val.kind() else {
        return None;
    };
    let start_cls = Rc::clone(&inst.borrow().class);
    with_state(|st| {
        let map = if is_encoder {
            &st.stateless_inc_encoders
        } else {
            &st.stateless_inc_decoders
        };
        let mut stack = vec![start_cls];
        while let Some(cls) = stack.pop() {
            let key = Rc::as_ptr(&cls) as usize;
            if let Some(&kind) = map.get(&key) {
                return Some(kind);
            }
            let borrowed = cls.borrow();
            for b in borrowed.extra_bases.iter().rev() {
                stack.push(Rc::clone(b));
            }
            if let Some(b) = &borrowed.base {
                stack.push(Rc::clone(b));
            }
        }
        None
    })
}

/// Extract an integer (including `bool` and `int` subclasses) as `i64`.
pub(super) fn extract_int(val: &Value) -> Option<i64> {
    if let Some(n) = val.as_int() {
        return Some(n);
    }
    if let ValueKind::Bool(b) = val.kind() {
        return Some(i64::from(b));
    }
    if let Some(backing) = builtin_data_backing(val) {
        if let Some(n) = backing.as_int() {
            return Some(n);
        }
        if let ValueKind::Bool(b) = backing.kind() {
            return Some(i64::from(b));
        }
    }
    None
}

/// Extract a 2-tuple `(first, second)` from a `Value` (tuple or tuple subclass).
pub(super) fn as_pair(val: &Value) -> Option<(Value, Value)> {
    if let Some(items) = val.as_tuple() {
        if items.len() == 2 {
            return Some((items[0].clone(), items[1].clone()));
        }
        return None;
    }
    if let Some(backing) = builtin_data_backing(val)
        && let Some(items) = backing.as_tuple()
        && items.len() == 2
    {
        return Some((items[0].clone(), items[1].clone()));
    }
    None
}

/// Extract a 4-tuple from a `Value` (tuple or tuple subclass like `CodecInfo`).
pub(super) fn as_quad(val: &Value) -> Option<[Value; 4]> {
    if let Some(items) = val.as_tuple() {
        if items.len() == 4 {
            return Some([
                items[0].clone(),
                items[1].clone(),
                items[2].clone(),
                items[3].clone(),
            ]);
        }
        return None;
    }
    if let Some(backing) = builtin_data_backing(val)
        && let Some(items) = backing.as_tuple()
        && items.len() == 4
    {
        return Some([
            items[0].clone(),
            items[1].clone(),
            items[2].clone(),
            items[3].clone(),
        ]);
    }
    None
}
