//! Codec registry (`register`, `unregister`, `lookup`, `encode`, `decode`),
//! lookup shortcuts (`getencoder`, `getdecoder`, `getincrementalencoder`,
//! `getincrementaldecoder`, `getreader`, `getwriter`), lazy generators
//! (`iterencode`, `iterdecode`), file wrappers (`open`, `EncodedFile`), and
//! `post_load_init` built-in codec table construction.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, ProviderGenOp, ProviderIterator, value_type_name_str};
use crate::value::{PyClass, PyModule, Value, ValueKind};

use super::support::{
    CjkSupport, ClassRc, SingleByteSupport, StatelessCodecKind, as_pair, as_quad, call_method,
    call_pos, call_with_kw, extract_str, is_callable, lookup_error_exc, normalize_encoding,
    set_attr, staticmethod_wrap, type_error, with_state, with_state_mut,
};

// ── Registry API ─────────────────────────────────────────────────────────────

pub(super) fn register_impl(interp: &mut Interpreter, search_function: Value) -> Result<Value> {
    if !is_callable(interp, &search_function)? {
        return Err(type_error("argument must be callable"));
    }
    with_state_mut(|st| {
        st.search_path.push(search_function);
    });
    Ok(Value::none())
}

pub(super) fn unregister_impl(interp: &mut Interpreter, search_function: Value) -> Result<Value> {
    let snapshot: Vec<Value> = with_state(|st| st.search_path.clone());
    let mut found_idx = None;
    for (idx, item) in snapshot.iter().enumerate() {
        if item.is_identical_to(&search_function)
            || interp.values_richcompare_eq(item, &search_function)?
        {
            found_idx = Some(idx);
            break;
        }
    }
    if let Some(idx) = found_idx {
        with_state_mut(|st| {
            if idx < st.search_path.len() {
                st.search_path.remove(idx);
            }
            st.search_cache.clear();
        });
    }
    Ok(Value::none())
}

pub(super) fn builtin_search_function_impl(
    interp: &mut Interpreter,
    encoding: &Value,
) -> Result<Value> {
    let enc_str = extract_str(encoding).unwrap_or_default();
    if let Some(info) = with_state(|st| st.builtin_codecs.get(&enc_str).cloned()) {
        return Ok(info);
    }
    if let Some(idx) = super::single_byte::find(&enc_str) {
        return super::single_byte::codec_info_for(interp, idx);
    }
    if let Some(idx) = super::cjk::find(&enc_str) {
        return super::cjk::codec_info_for(interp, idx);
    }
    let should_load = with_state_mut(|st| {
        if !st.encodings_loaded {
            st.encodings_loaded = true;
            true
        } else {
            false
        }
    });
    if should_load {
        let enc_mod = interp.load_module("encodings")?;
        let search_fn = interp.get_attr(&enc_mod, "search_function")?;
        return call_pos(interp, search_fn, std::slice::from_ref(encoding));
    }
    Ok(Value::none())
}

pub(super) fn lookup_impl(interp: &mut Interpreter, encoding: &Value) -> Result<Value> {
    let enc_str = extract_str(encoding).ok_or_else(|| {
        type_error(format!(
            "lookup() argument must be str, not {}",
            value_type_name_str(encoding)
        ))
    })?;
    let norm = normalize_encoding(&enc_str);
    if let Some(cached) = with_state(|st| st.search_cache.get(&norm).cloned()) {
        return Ok(cached);
    }
    let path_snapshot: Vec<Value> = with_state(|st| st.search_path.clone());

    for func in path_snapshot {
        let result = call_pos(interp, func, &[Value::string(&norm)])?;
        if result.is_none() {
            continue;
        }
        if as_quad(&result).is_none() {
            return Err(type_error("codec search functions must return 4-tuples"));
        }
        with_state_mut(|st| {
            st.search_cache.insert(norm.clone(), result.clone());
        });
        return Ok(result);
    }
    Err(lookup_error_exc(format!("unknown encoding: {enc_str}")))
}

pub(super) fn encode_impl(
    interp: &mut Interpreter,
    obj: Value,
    encoding: Value,
    errors: Value,
) -> Result<Value> {
    let info = lookup_impl(interp, &encoding)?;
    let encoder = if let Some([enc, _, _, _]) = as_quad(&info) {
        enc
    } else {
        interp.get_attr(&info, "encode")?
    };
    let res = call_pos(interp, encoder, &[obj, errors])?;
    let Some((encoded, _)) = as_pair(&res) else {
        return Err(type_error("encoder must return a tuple (object, integer)"));
    };
    Ok(encoded)
}

pub(super) fn decode_impl(
    interp: &mut Interpreter,
    obj: Value,
    encoding: Value,
    errors: Value,
) -> Result<Value> {
    let info = lookup_impl(interp, &encoding)?;
    let decoder = if let Some([_, dec, _, _]) = as_quad(&info) {
        dec
    } else {
        interp.get_attr(&info, "decode")?
    };
    let res = call_pos(interp, decoder, &[obj, errors])?;
    let Some((decoded, _)) = as_pair(&res) else {
        return Err(type_error("decoder must return a tuple (object,integer)"));
    };
    Ok(decoded)
}

pub(super) fn getencoder_impl(interp: &mut Interpreter, encoding: &Value) -> Result<Value> {
    let info = lookup_impl(interp, encoding)?;
    interp.get_attr(&info, "encode")
}

pub(super) fn getdecoder_impl(interp: &mut Interpreter, encoding: &Value) -> Result<Value> {
    let info = lookup_impl(interp, encoding)?;
    interp.get_attr(&info, "decode")
}

pub(super) fn getincrementalencoder_impl(
    interp: &mut Interpreter,
    encoding: &Value,
) -> Result<Value> {
    let info = lookup_impl(interp, encoding)?;
    let enc = interp.get_attr(&info, "incrementalencoder")?;
    if enc.is_none() {
        let name = extract_str(encoding).unwrap_or_default();
        return Err(lookup_error_exc(name));
    }
    Ok(enc)
}

pub(super) fn getincrementaldecoder_impl(
    interp: &mut Interpreter,
    encoding: &Value,
) -> Result<Value> {
    let info = lookup_impl(interp, encoding)?;
    let dec = interp.get_attr(&info, "incrementaldecoder")?;
    if dec.is_none() {
        let name = extract_str(encoding).unwrap_or_default();
        return Err(lookup_error_exc(name));
    }
    Ok(dec)
}

pub(super) fn getreader_impl(interp: &mut Interpreter, encoding: &Value) -> Result<Value> {
    let info = lookup_impl(interp, encoding)?;
    interp.get_attr(&info, "streamreader")
}

pub(super) fn getwriter_impl(interp: &mut Interpreter, encoding: &Value) -> Result<Value> {
    let info = lookup_impl(interp, encoding)?;
    interp.get_attr(&info, "streamwriter")
}

// ── Lazy generators: iterencode & iterdecode ─────────────────────────────────

enum IterCodecPhase {
    Fresh {
        iterable: Value,
        encoding: Value,
        errors: Value,
        kwargs: Vec<(String, Value)>,
    },
    Running {
        iter_obj: Value,
        codec_inst: Value,
    },
    Done,
}

struct IterCodecState {
    is_encode: bool,
    phase: IterCodecPhase,
}

fn advance_iter_codec(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let (is_encode, fresh_args) = {
        let mut guard = state_rc.borrow_mut();
        let st = guard
            .downcast_mut::<IterCodecState>()
            .ok_or_else(|| PyError::runtime("codecs: corrupted iter state".into()))?;
        match &mut st.phase {
            IterCodecPhase::Done => return Ok(None),
            IterCodecPhase::Fresh { .. } => {
                let old = std::mem::replace(&mut st.phase, IterCodecPhase::Done);
                (st.is_encode, Some(old))
            }
            IterCodecPhase::Running { .. } => (st.is_encode, None),
        }
    };

    if let Some(IterCodecPhase::Fresh {
        iterable,
        encoding,
        errors,
        kwargs,
    }) = fresh_args
    {
        let factory = if is_encode {
            getincrementalencoder_impl(interp, &encoding)?
        } else {
            getincrementaldecoder_impl(interp, &encoding)?
        };
        let codec_inst = call_with_kw(interp, factory, &[errors], &kwargs)?;
        let iter_obj = call_pos(interp, Value::builtin_function("iter"), &[iterable])?;
        if let Some(st) = state_rc.borrow_mut().downcast_mut::<IterCodecState>() {
            st.phase = IterCodecPhase::Running {
                iter_obj,
                codec_inst,
            };
        }
    }

    let (iter_obj, codec_inst) = {
        let guard = state_rc.borrow();
        let st = guard
            .downcast_ref::<IterCodecState>()
            .ok_or_else(|| PyError::runtime("codecs: corrupted iter state".into()))?;
        match &st.phase {
            IterCodecPhase::Running {
                iter_obj,
                codec_inst,
            } => (iter_obj.clone(), codec_inst.clone()),
            _ => return Ok(None),
        }
    };

    let method_name = if is_encode { "encode" } else { "decode" };
    loop {
        match interp.try_call_next(&iter_obj) {
            Ok(Some(item)) => {
                let output = match call_method(interp, &codec_inst, method_name, &[item]) {
                    Ok(v) => v,
                    Err(e) => {
                        if let Some(st) = state_rc.borrow_mut().downcast_mut::<IterCodecState>() {
                            st.phase = IterCodecPhase::Done;
                        }
                        return Err(e);
                    }
                };
                if interp.truthy_value(&output)? {
                    return Ok(Some(output));
                }
            }
            Ok(None) => {
                if let Some(st) = state_rc.borrow_mut().downcast_mut::<IterCodecState>() {
                    st.phase = IterCodecPhase::Done;
                }
                let final_input = if is_encode {
                    Value::string("")
                } else {
                    Value::bytes(Vec::new())
                };
                let output = call_method(
                    interp,
                    &codec_inst,
                    method_name,
                    &[final_input, Value::bool_(true)],
                )?;
                if interp.truthy_value(&output)? {
                    return Ok(Some(output));
                }
                return Ok(None);
            }
            Err(e) => {
                if let Some(st) = state_rc.borrow_mut().downcast_mut::<IterCodecState>() {
                    st.phase = IterCodecPhase::Done;
                }
                return Err(e);
            }
        }
    }
}

fn iter_codec_gen_op(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
    op: ProviderGenOp,
) -> Result<Option<Value>> {
    match op {
        ProviderGenOp::Send(val) => {
            let is_fresh = state_rc
                .borrow()
                .downcast_ref::<IterCodecState>()
                .is_some_and(|st| matches!(st.phase, IterCodecPhase::Fresh { .. }));
            if is_fresh && !val.is_none() {
                return Err(type_error(
                    "can't send non-None value to a just-started generator",
                ));
            }
            advance_iter_codec(interp, state_rc)
        }
        ProviderGenOp::Throw(err) => {
            if let Some(st) = state_rc.borrow_mut().downcast_mut::<IterCodecState>() {
                st.phase = IterCodecPhase::Done;
            }
            Err(err)
        }
        ProviderGenOp::Close => {
            if let Some(st) = state_rc.borrow_mut().downcast_mut::<IterCodecState>() {
                st.phase = IterCodecPhase::Done;
            }
            Ok(None)
        }
    }
}

pub(super) fn make_iter_codec(
    is_encode: bool,
    iterable: Value,
    encoding: Value,
    errors: Value,
    kwargs: Vec<(String, Value)>,
) -> Value {
    let state = IterCodecState {
        is_encode,
        phase: IterCodecPhase::Fresh {
            iterable,
            encoding,
            errors,
            kwargs,
        },
    };
    Value::generator(Box::new(
        ProviderIterator::new(
            Box::new(state),
            advance_iter_codec,
            "generator",
            "generator",
            None,
        )
        .with_generator_protocol(iter_codec_gen_op),
    ))
}

// ── File wrappers: open & EncodedFile ────────────────────────────────────────

pub(super) fn open_impl(
    interp: &mut Interpreter,
    filename: Value,
    mode: Value,
    encoding: Value,
    errors: Value,
    buffering: Value,
) -> Result<Value> {
    let mode_val = if !encoding.is_none() {
        let mode_str = extract_str(&mode).ok_or_else(|| {
            type_error(format!(
                "open() argument 'mode' must be str, not {}",
                value_type_name_str(&mode)
            ))
        })?;
        if mode_str.contains('b') {
            mode
        } else {
            Value::string(format!("{mode_str}b"))
        }
    } else {
        mode
    };
    let file = call_pos(
        interp,
        Value::builtin_function("open"),
        &[filename, mode_val, buffering],
    )?;
    if encoding.is_none() {
        return Ok(file);
    }
    let res = (|| -> Result<Value> {
        let info = lookup_impl(interp, &encoding)?;
        let sr = interp.get_attr(&info, "streamreader")?;
        let sw = interp.get_attr(&info, "streamwriter")?;
        let srw_cls = with_state(|st| st.stream_reader_writer_class.clone())
            .ok_or_else(|| PyError::runtime("codecs: StreamReaderWriter not initialised".into()))?;
        let srw = call_pos(
            interp,
            Value::py_class(srw_cls),
            &[file.clone(), sr, sw, errors],
        )?;
        set_attr(interp, &srw, "encoding", encoding)?;
        Ok(srw)
    })();
    match res {
        Ok(srw) => Ok(srw),
        Err(err) => {
            let _ = call_method(interp, &file, "close", &[]);
            Err(err)
        }
    }
}

pub(super) fn encoded_file_impl(
    interp: &mut Interpreter,
    file: Value,
    data_encoding: Value,
    file_encoding: Value,
    errors: Value,
) -> Result<Value> {
    let file_encoding = if file_encoding.is_none() {
        data_encoding.clone()
    } else {
        file_encoding
    };
    let data_info = lookup_impl(interp, &data_encoding)?;
    let file_info = lookup_impl(interp, &file_encoding)?;
    let data_encode = interp.get_attr(&data_info, "encode")?;
    let data_decode = interp.get_attr(&data_info, "decode")?;
    let file_sr = interp.get_attr(&file_info, "streamreader")?;
    let file_sw = interp.get_attr(&file_info, "streamwriter")?;
    let recoder_cls = with_state(|st| st.stream_recoder_class.clone())
        .ok_or_else(|| PyError::runtime("codecs: StreamRecoder not initialised".into()))?;
    let sr = call_pos(
        interp,
        Value::py_class(recoder_cls),
        &[file, data_encode, data_decode, file_sr, file_sw, errors],
    )?;
    set_attr(interp, &sr, "data_encoding", data_encoding)?;
    set_attr(interp, &sr, "file_encoding", file_encoding)?;
    Ok(sr)
}

// ── Dynamic class builders & post_load_init ──────────────────────────────────

pub(super) fn make_subclass(
    name: &str,
    base: &ClassRc,
    extra_attrs: Vec<(&str, Value)>,
) -> ClassRc {
    let mut attrs = IndexMap::new();
    attrs.insert("__module__".to_string(), Value::string("codecs"));
    attrs.insert("__qualname__".to_string(), Value::string(name));
    for (k, v) in extra_attrs {
        attrs.insert(k.to_string(), v);
    }
    let cls = Rc::new(RefCell::new(PyClass::new(name, name, None, attrs)));
    link_class_bases(&cls, vec![Rc::clone(base)]);
    cls
}

fn get_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    let val = module
        .borrow()
        .get_attr_value(name)
        .ok_or_else(|| PyError::runtime(format!("codecs: missing class {name}")))?;
    if let ValueKind::PyClass(rc) = val.kind() {
        Ok(Rc::clone(rc))
    } else {
        Err(PyError::runtime(format!("codecs: {name} is not a class")))
    }
}

fn take_hidden(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow_mut()
        .attrs
        .shift_remove(name)
        .ok_or_else(|| PyError::runtime(format!("codecs: missing hidden attr {name}")))
}

fn get_public(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .get_attr_value(name)
        .ok_or_else(|| PyError::runtime(format!("codecs: missing attr {name}")))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_codec_info(
    interp: &mut Interpreter,
    ci_cls: &ClassRc,
    name: &str,
    encode: Value,
    decode: Value,
    inc_enc: Value,
    inc_dec: Value,
    sr: Value,
    sw: Value,
    is_text: bool,
) -> Result<Value> {
    let mut kw = vec![
        ("name".to_string(), Value::string(name)),
        ("encode".to_string(), encode),
        ("decode".to_string(), decode),
        ("incrementalencoder".to_string(), inc_enc),
        ("incrementaldecoder".to_string(), inc_dec),
        ("streamreader".to_string(), sr),
        ("streamwriter".to_string(), sw),
    ];
    if !is_text {
        kw.push(("_is_text_encoding".to_string(), Value::bool_(false)));
    }
    call_with_kw(interp, Value::py_class(Rc::clone(ci_cls)), &[], &kw)
}

fn register_builtin_aliases(
    map: &mut std::collections::HashMap<String, Value>,
    info: Value,
    aliases: &[&str],
) {
    for alias in aliases {
        map.insert(normalize_encoding(alias), info.clone());
    }
}

/// Wire up built-in error handlers, built-in codecs, class references, and
/// hide internal helper functions/classes from `codecs.__dict__`.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Public classes
    let ci_cls = get_class(module, "CodecInfo")?;
    let buf_inc_dec_base = get_class(module, "BufferedIncrementalDecoder")?;
    let sw_base = get_class(module, "StreamWriter")?;
    let sr_base = get_class(module, "StreamReader")?;
    let srw_cls = get_class(module, "StreamReaderWriter")?;
    let recoder_cls = get_class(module, "StreamRecoder")?;

    // Wire `StreamReader.charbuffertype = str` (builtin type `str`)
    if let Some(str_cls) = crate::interpreter::primitive_class_by_name("str") {
        sr_base
            .borrow_mut()
            .attrs
            .insert("charbuffertype".to_string(), Value::py_class(str_cls));
    }
    let bytes_cls_val = crate::interpreter::primitive_class_by_name("bytes")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);

    // Public low-level functions
    let utf_8_encode = get_public(module, "utf_8_encode")?;
    let utf_8_decode = get_public(module, "utf_8_decode")?;
    let utf_16_encode = get_public(module, "utf_16_encode")?;
    let utf_16_le_encode = get_public(module, "utf_16_le_encode")?;
    let utf_16_le_decode = get_public(module, "utf_16_le_decode")?;
    let utf_16_be_encode = get_public(module, "utf_16_be_encode")?;
    let utf_16_be_decode = get_public(module, "utf_16_be_decode")?;
    let utf_32_encode = get_public(module, "utf_32_encode")?;
    let utf_32_le_encode = get_public(module, "utf_32_le_encode")?;
    let utf_32_le_decode = get_public(module, "utf_32_le_decode")?;
    let utf_32_be_encode = get_public(module, "utf_32_be_encode")?;
    let utf_32_be_decode = get_public(module, "utf_32_be_decode")?;
    let ascii_encode = get_public(module, "ascii_encode")?;
    let ascii_decode = get_public(module, "ascii_decode")?;
    let latin_1_encode = get_public(module, "latin_1_encode")?;
    let latin_1_decode = get_public(module, "latin_1_decode")?;
    let unicode_escape_encode = get_public(module, "unicode_escape_encode")?;
    let unicode_escape_decode = get_public(module, "unicode_escape_decode")?;
    let raw_unicode_escape_encode = get_public(module, "raw_unicode_escape_encode")?;
    let raw_unicode_escape_decode = get_public(module, "raw_unicode_escape_decode")?;
    let utf_7_encode = get_public(module, "utf_7_encode")?;
    let utf_7_decode = get_public(module, "utf_7_decode")?;
    #[cfg(windows)]
    let mbcs_encode = get_public(module, "mbcs_encode")?;
    #[cfg(windows)]
    let mbcs_decode = get_public(module, "mbcs_decode")?;
    #[cfg(windows)]
    let oem_encode = get_public(module, "oem_encode")?;
    #[cfg(windows)]
    let oem_decode = get_public(module, "oem_decode")?;

    // Public error handlers
    let strict_err = get_public(module, "strict_errors")?;
    let ignore_err = get_public(module, "ignore_errors")?;
    let replace_err = get_public(module, "replace_errors")?;
    let xmlcharref_err = get_public(module, "xmlcharrefreplace_errors")?;
    let backslash_err = get_public(module, "backslashreplace_errors")?;
    let namereplace_err = get_public(module, "namereplace_errors")?;

    // Hidden internal helpers (removed from `codecs.__dict__` so `dir(codecs)` stays clean)
    let surrogateescape_err = take_hidden(module, "_surrogateescape_errors")?;
    let surrogatepass_err = take_hidden(module, "_surrogatepass_errors")?;
    let builtin_search_fn = take_hidden(module, "_builtin_search_function")?;
    let stateless_enc_base = match take_hidden(module, "_StatelessIncEncoder")?.kind() {
        ValueKind::PyClass(rc) => Rc::clone(rc),
        _ => {
            return Err(PyError::runtime(
                "codecs: _StatelessIncEncoder not a class".into(),
            ));
        }
    };
    let stateless_dec_base = match take_hidden(module, "_StatelessIncDecoder")?.kind() {
        ValueKind::PyClass(rc) => Rc::clone(rc),
        _ => {
            return Err(PyError::runtime(
                "codecs: _StatelessIncDecoder not a class".into(),
            ));
        }
    };

    let single_byte_codec_cls = match take_hidden(module, "_SingleByteCodec")?.kind() {
        ValueKind::PyClass(rc) => Rc::clone(rc),
        _ => {
            return Err(PyError::runtime(
                "codecs: _SingleByteCodec not a class".into(),
            ));
        }
    };
    let single_byte_support = SingleByteSupport {
        codec_class: single_byte_codec_cls,
        stateless_enc_base: Rc::clone(&stateless_enc_base),
        stateless_dec_base: Rc::clone(&stateless_dec_base),
        sr_base: Rc::clone(&sr_base),
        sw_base: Rc::clone(&sw_base),
    };

    let hidden_class = |module: &Rc<RefCell<PyModule>>, name: &str| -> Result<ClassRc> {
        match take_hidden(module, name)?.kind() {
            ValueKind::PyClass(rc) => Ok(Rc::clone(rc)),
            _ => Err(PyError::runtime(format!("codecs: {name} not a class"))),
        }
    };
    let cjk_support = CjkSupport {
        codec_class: hidden_class(module, "_CjkCodec")?,
        stateless_enc_base: Rc::clone(&stateless_enc_base),
        inc_dec_base: hidden_class(module, "_CjkIncDecoder")?,
        sr_base: hidden_class(module, "_CjkStreamReader")?,
        sw_base: Rc::clone(&sw_base),
    };

    let utf_8_decode_final = take_hidden(module, "_utf_8_decode_final")?;
    let utf_8_sig_encode = take_hidden(module, "_utf_8_sig_encode")?;
    let utf_8_sig_decode = take_hidden(module, "_utf_8_sig_decode")?;
    let utf_16_decode_final = take_hidden(module, "_utf_16_decode_final")?;
    let utf_16_le_decode_final = take_hidden(module, "_utf_16_le_decode_final")?;
    let utf_16_be_decode_final = take_hidden(module, "_utf_16_be_decode_final")?;
    let utf_32_decode_final = take_hidden(module, "_utf_32_decode_final")?;
    let utf_32_le_decode_final = take_hidden(module, "_utf_32_le_decode_final")?;
    let utf_32_be_decode_final = take_hidden(module, "_utf_32_be_decode_final")?;
    let utf_7_decode_final = take_hidden(module, "_utf_7_decode_final")?;
    #[cfg(windows)]
    let mbcs_decode_final = take_hidden(module, "_mbcs_decode_final")?;
    #[cfg(windows)]
    let oem_decode_final = take_hidden(module, "_oem_decode_final")?;
    let cp1252_encode = take_hidden(module, "_cp1252_encode")?;
    let cp1252_decode = take_hidden(module, "_cp1252_decode")?;
    let rot13_encode = take_hidden(module, "_rot13_encode")?;
    let rot13_decode = take_hidden(module, "_rot13_decode")?;
    let hex_encode = take_hidden(module, "_hex_encode")?;
    let hex_decode = take_hidden(module, "_hex_decode")?;
    let base64_encode = take_hidden(module, "_base64_encode")?;
    let base64_decode = take_hidden(module, "_base64_decode")?;
    let zlib_encode = take_hidden(module, "_zlib_encode")?;
    let zlib_decode = take_hidden(module, "_zlib_decode")?;
    let bz2_encode = take_hidden(module, "_bz2_encode")?;
    let bz2_decode = take_hidden(module, "_bz2_decode")?;
    let quopri_encode = take_hidden(module, "_quopri_encode")?;
    let quopri_decode = take_hidden(module, "_quopri_decode")?;
    let uu_encode = take_hidden(module, "_uu_encode")?;
    let uu_decode = take_hidden(module, "_uu_decode")?;

    // Hidden stateful classes
    let utf8_sig_inc_enc = take_hidden(module, "_Utf8SigIncEncoder")?;
    let utf8_sig_inc_dec = take_hidden(module, "_Utf8SigIncDecoder")?;
    let utf8_sig_sw = take_hidden(module, "_Utf8SigStreamWriter")?;
    let utf8_sig_sr = take_hidden(module, "_Utf8SigStreamReader")?;
    let utf16_inc_enc = take_hidden(module, "_Utf16IncEncoder")?;
    let utf16_inc_dec = take_hidden(module, "_Utf16IncDecoder")?;
    let utf16_sw = take_hidden(module, "_Utf16StreamWriter")?;
    let utf16_sr = take_hidden(module, "_Utf16StreamReader")?;
    let utf32_inc_enc = take_hidden(module, "_Utf32IncEncoder")?;
    let utf32_inc_dec = take_hidden(module, "_Utf32IncDecoder")?;
    let utf32_sw = take_hidden(module, "_Utf32StreamWriter")?;
    let utf32_sr = take_hidden(module, "_Utf32StreamReader")?;
    let zlib_inc_enc = take_hidden(module, "_ZlibIncEncoder")?;
    let zlib_inc_dec = take_hidden(module, "_ZlibIncDecoder")?;
    let bz2_inc_enc = take_hidden(module, "_Bz2IncEncoder")?;
    let bz2_inc_dec = take_hidden(module, "_Bz2IncDecoder")?;

    // Helper closures to construct stateless codec classes cleanly
    let mut stateless_enc_map = std::collections::HashMap::new();
    let mut stateless_dec_map = std::collections::HashMap::new();

    let mut mk_stateless_enc = |cls_name: &str, kind: StatelessCodecKind| -> Value {
        let cls = make_subclass(cls_name, &stateless_enc_base, Vec::new());
        stateless_enc_map.insert(Rc::as_ptr(&cls) as usize, kind);
        Value::py_class(cls)
    };
    let mut mk_stateless_dec = |cls_name: &str, kind: StatelessCodecKind| -> Value {
        let cls = make_subclass(cls_name, &stateless_dec_base, Vec::new());
        stateless_dec_map.insert(Rc::as_ptr(&cls) as usize, kind);
        Value::py_class(cls)
    };
    let mk_buf_dec = |interp: &mut Interpreter, cls_name: &str, fn_val: Value| -> Result<Value> {
        let sm = staticmethod_wrap(interp, fn_val)?;
        let cls = make_subclass(cls_name, &buf_inc_dec_base, vec![("_buffer_decode", sm)]);
        Ok(Value::py_class(cls))
    };
    let mk_sw =
        |interp: &mut Interpreter, cls_name: &str, fn_val: Value, binary: bool| -> Result<Value> {
            let sm = staticmethod_wrap(interp, fn_val)?;
            let mut attrs = vec![("encode", sm)];
            if binary {
                attrs.push(("charbuffertype", bytes_cls_val.clone()));
            }
            let cls = make_subclass(cls_name, &sw_base, attrs);
            Ok(Value::py_class(cls))
        };
    let mk_sr =
        |interp: &mut Interpreter, cls_name: &str, fn_val: Value, binary: bool| -> Result<Value> {
            let sm = staticmethod_wrap(interp, fn_val)?;
            let mut attrs = vec![("decode", sm)];
            if binary {
                attrs.push(("charbuffertype", bytes_cls_val.clone()));
            }
            let cls = make_subclass(cls_name, &sr_base, attrs);
            Ok(Value::py_class(cls))
        };

    // Build all built-in CodecInfo objects
    let mut builtins_map = std::collections::HashMap::new();

    // UTF-8
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Utf8);
        let id = mk_buf_dec(interp, "IncrementalDecoder", utf_8_decode.clone())?;
        let sr = mk_sr(interp, "StreamReader", utf_8_decode.clone(), false)?;
        let sw = mk_sw(interp, "StreamWriter", utf_8_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "utf-8",
            utf_8_encode.clone(),
            utf_8_decode_final,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &[
                "utf-8",
                "utf_8",
                "utf8",
                "u8",
                "utf",
                "utf8_ucs2",
                "utf8_ucs4",
                "cp65001",
            ],
        );
    }

    // UTF-8-SIG
    {
        let info = build_codec_info(
            interp,
            &ci_cls,
            "utf-8-sig",
            utf_8_sig_encode,
            utf_8_sig_decode,
            utf8_sig_inc_enc,
            utf8_sig_inc_dec,
            utf8_sig_sr,
            utf8_sig_sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &["utf-8-sig", "utf_8_sig", "utf8_sig"],
        );
    }

    // UTF-16
    {
        let info = build_codec_info(
            interp,
            &ci_cls,
            "utf-16",
            utf_16_encode,
            utf_16_decode_final,
            utf16_inc_enc,
            utf16_inc_dec,
            utf16_sr,
            utf16_sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &["utf-16", "utf_16", "utf16", "u16"],
        );
    }

    // UTF-16-LE
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Utf16Le);
        let id = mk_buf_dec(interp, "IncrementalDecoder", utf_16_le_decode.clone())?;
        let sr = mk_sr(interp, "StreamReader", utf_16_le_decode.clone(), false)?;
        let sw = mk_sw(interp, "StreamWriter", utf_16_le_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "utf-16-le",
            utf_16_le_encode.clone(),
            utf_16_le_decode_final,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &["utf-16-le", "utf_16_le", "utf16le", "utf_16le"],
        );
    }

    // UTF-16-BE
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Utf16Be);
        let id = mk_buf_dec(interp, "IncrementalDecoder", utf_16_be_decode.clone())?;
        let sr = mk_sr(interp, "StreamReader", utf_16_be_decode.clone(), false)?;
        let sw = mk_sw(interp, "StreamWriter", utf_16_be_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "utf-16-be",
            utf_16_be_encode.clone(),
            utf_16_be_decode_final,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &["utf-16-be", "utf_16_be", "utf16be", "utf_16be"],
        );
    }

    // UTF-32
    {
        let info = build_codec_info(
            interp,
            &ci_cls,
            "utf-32",
            utf_32_encode,
            utf_32_decode_final,
            utf32_inc_enc,
            utf32_inc_dec,
            utf32_sr,
            utf32_sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &["utf-32", "utf_32", "utf32", "u32"],
        );
    }

    // UTF-32-LE
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Utf32Le);
        let id = mk_buf_dec(interp, "IncrementalDecoder", utf_32_le_decode.clone())?;
        let sr = mk_sr(interp, "StreamReader", utf_32_le_decode.clone(), false)?;
        let sw = mk_sw(interp, "StreamWriter", utf_32_le_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "utf-32-le",
            utf_32_le_encode.clone(),
            utf_32_le_decode_final,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &["utf-32-le", "utf_32_le", "utf32le", "utf_32le"],
        );
    }

    // UTF-32-BE
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Utf32Be);
        let id = mk_buf_dec(interp, "IncrementalDecoder", utf_32_be_decode.clone())?;
        let sr = mk_sr(interp, "StreamReader", utf_32_be_decode.clone(), false)?;
        let sw = mk_sw(interp, "StreamWriter", utf_32_be_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "utf-32-be",
            utf_32_be_encode.clone(),
            utf_32_be_decode_final,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &["utf-32-be", "utf_32_be", "utf32be", "utf_32be"],
        );
    }

    // ASCII
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Ascii);
        let id = mk_stateless_dec("IncrementalDecoder", StatelessCodecKind::Ascii);
        let sr = mk_sr(interp, "StreamReader", ascii_decode.clone(), false)?;
        let sw = mk_sw(interp, "StreamWriter", ascii_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "ascii",
            ascii_encode,
            ascii_decode,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &[
                "ascii",
                "us-ascii",
                "646",
                "us",
                "iso646-us",
                "ansi_x3.4_1968",
                "csascii",
            ],
        );
    }

    // Latin-1 / ISO-8859-1
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Latin1);
        let id = mk_stateless_dec("IncrementalDecoder", StatelessCodecKind::Latin1);
        let sr = mk_sr(interp, "StreamReader", latin_1_decode.clone(), false)?;
        let sw = mk_sw(interp, "StreamWriter", latin_1_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "iso8859-1",
            latin_1_encode,
            latin_1_decode,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &[
                "iso8859-1",
                "iso-8859-1",
                "latin-1",
                "latin1",
                "latin",
                "l1",
                "cp819",
                "8859",
            ],
        );
    }

    // CP1252
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Cp1252);
        let id = mk_stateless_dec("IncrementalDecoder", StatelessCodecKind::Cp1252);
        let sr = mk_sr(interp, "StreamReader", cp1252_decode.clone(), false)?;
        let sw = mk_sw(interp, "StreamWriter", cp1252_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "cp1252",
            cp1252_encode,
            cp1252_decode,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(&mut builtins_map, info, &["cp1252", "windows-1252", "1252"]);
    }

    // unicode-escape
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::UnicodeEscape);
        let id = mk_stateless_dec("IncrementalDecoder", StatelessCodecKind::UnicodeEscape);
        let sr = mk_sr(interp, "StreamReader", unicode_escape_decode.clone(), false)?;
        let sw = mk_sw(interp, "StreamWriter", unicode_escape_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "unicode-escape",
            unicode_escape_encode,
            unicode_escape_decode,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &["unicode-escape", "unicode_escape"],
        );
    }

    // raw-unicode-escape
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::RawUnicodeEscape);
        let id = mk_stateless_dec("IncrementalDecoder", StatelessCodecKind::RawUnicodeEscape);
        let sr = mk_sr(
            interp,
            "StreamReader",
            raw_unicode_escape_decode.clone(),
            false,
        )?;
        let sw = mk_sw(
            interp,
            "StreamWriter",
            raw_unicode_escape_encode.clone(),
            false,
        )?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "raw-unicode-escape",
            raw_unicode_escape_encode,
            raw_unicode_escape_decode,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &["raw-unicode-escape", "raw_unicode_escape"],
        );
    }

    // UTF-7
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Utf7);
        let id = mk_buf_dec(interp, "IncrementalDecoder", utf_7_decode.clone())?;
        let sr = mk_sr(interp, "StreamReader", utf_7_decode, false)?;
        let sw = mk_sw(interp, "StreamWriter", utf_7_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "utf-7",
            utf_7_encode,
            utf_7_decode_final,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(&mut builtins_map, info, &["utf-7", "utf_7", "utf7", "u7"]);
    }

    // rot-13
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Rot13);
        let id = mk_stateless_dec("IncrementalDecoder", StatelessCodecKind::Rot13);
        let sr = mk_sr(interp, "StreamReader", rot13_decode.clone(), false)?;
        let sw = mk_sw(interp, "StreamWriter", rot13_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "rot-13",
            rot13_encode,
            rot13_decode,
            ie,
            id,
            sr,
            sw,
            false,
        )?;
        register_builtin_aliases(&mut builtins_map, info, &["rot-13", "rot_13", "rot13"]);
    }

    // hex
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Hex);
        let id = mk_stateless_dec("IncrementalDecoder", StatelessCodecKind::Hex);
        let sr = mk_sr(interp, "StreamReader", hex_decode.clone(), true)?;
        let sw = mk_sw(interp, "StreamWriter", hex_encode.clone(), true)?;
        let info = build_codec_info(
            interp, &ci_cls, "hex", hex_encode, hex_decode, ie, id, sr, sw, false,
        )?;
        register_builtin_aliases(&mut builtins_map, info, &["hex", "hex-codec", "hex_codec"]);
    }

    // base64
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Base64);
        let id = mk_stateless_dec("IncrementalDecoder", StatelessCodecKind::Base64);
        let sr = mk_sr(interp, "StreamReader", base64_decode.clone(), true)?;
        let sw = mk_sw(interp, "StreamWriter", base64_encode.clone(), true)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "base64",
            base64_encode,
            base64_decode,
            ie,
            id,
            sr,
            sw,
            false,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &[
                "base64",
                "base-64",
                "base_64",
                "base64-codec",
                "base64_codec",
            ],
        );
    }

    // zlib
    {
        let sr = mk_sr(interp, "StreamReader", zlib_decode.clone(), true)?;
        let sw = mk_sw(interp, "StreamWriter", zlib_encode.clone(), true)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "zlib",
            zlib_encode,
            zlib_decode,
            zlib_inc_enc,
            zlib_inc_dec,
            sr,
            sw,
            false,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &["zlib", "zlib-codec", "zlib_codec", "zip"],
        );
    }

    // bz2
    {
        let sr = mk_sr(interp, "StreamReader", bz2_decode.clone(), true)?;
        let sw = mk_sw(interp, "StreamWriter", bz2_encode.clone(), true)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "bz2",
            bz2_encode,
            bz2_decode,
            bz2_inc_enc,
            bz2_inc_dec,
            sr,
            sw,
            false,
        )?;
        register_builtin_aliases(&mut builtins_map, info, &["bz2", "bz2-codec", "bz2_codec"]);
    }

    // quopri
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Quopri);
        let id = mk_stateless_dec("IncrementalDecoder", StatelessCodecKind::Quopri);
        let sr = mk_sr(interp, "StreamReader", quopri_decode.clone(), true)?;
        let sw = mk_sw(interp, "StreamWriter", quopri_encode.clone(), true)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "quopri",
            quopri_encode,
            quopri_decode,
            ie,
            id,
            sr,
            sw,
            false,
        )?;
        register_builtin_aliases(
            &mut builtins_map,
            info,
            &[
                "quopri",
                "quopri-codec",
                "quopri_codec",
                "quoted-printable",
                "quoted_printable",
                "quotedprintable",
            ],
        );
    }

    // uu
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Uu);
        let id = mk_stateless_dec("IncrementalDecoder", StatelessCodecKind::Uu);
        let sr = mk_sr(interp, "StreamReader", uu_decode.clone(), true)?;
        let sw = mk_sw(interp, "StreamWriter", uu_encode.clone(), true)?;
        let info = build_codec_info(
            interp, &ci_cls, "uu", uu_encode, uu_decode, ie, id, sr, sw, false,
        )?;
        register_builtin_aliases(&mut builtins_map, info, &["uu", "uu-codec", "uu_codec"]);
    }

    // Windows MBCS (CP_ACP) and OEM (CP_OEMCP)
    #[cfg(windows)]
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Mbcs);
        let id = mk_buf_dec(interp, "IncrementalDecoder", mbcs_decode.clone())?;
        let sr = mk_sr(interp, "StreamReader", mbcs_decode, false)?;
        let sw = mk_sw(interp, "StreamWriter", mbcs_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "mbcs",
            mbcs_encode,
            mbcs_decode_final,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(&mut builtins_map, info, &["mbcs", "ansi", "dbcs"]);
    }
    #[cfg(windows)]
    {
        let ie = mk_stateless_enc("IncrementalEncoder", StatelessCodecKind::Oem);
        let id = mk_buf_dec(interp, "IncrementalDecoder", oem_decode.clone())?;
        let sr = mk_sr(interp, "StreamReader", oem_decode, false)?;
        let sw = mk_sw(interp, "StreamWriter", oem_encode.clone(), false)?;
        let info = build_codec_info(
            interp,
            &ci_cls,
            "oem",
            oem_encode,
            oem_decode_final,
            ie,
            id,
            sr,
            sw,
            true,
        )?;
        register_builtin_aliases(&mut builtins_map, info, &["oem"]);
    }

    // Populate per-interpreter `gil_local!` state
    with_state_mut(|st| {
        if st.error_registry.is_empty() {
            st.error_registry.insert("strict".to_string(), strict_err);
            st.error_registry.insert("ignore".to_string(), ignore_err);
            st.error_registry.insert("replace".to_string(), replace_err);
            st.error_registry
                .insert("xmlcharrefreplace".to_string(), xmlcharref_err);
            st.error_registry
                .insert("backslashreplace".to_string(), backslash_err);
            st.error_registry
                .insert("namereplace".to_string(), namereplace_err);
            st.error_registry
                .insert("surrogateescape".to_string(), surrogateescape_err);
            st.error_registry
                .insert("surrogatepass".to_string(), surrogatepass_err);
        }
        st.codec_info_class = Some(ci_cls);
        st.stream_reader_writer_class = Some(srw_cls);
        st.stream_recoder_class = Some(recoder_cls);
        st.stateless_inc_encoders.extend(stateless_enc_map);
        st.stateless_inc_decoders.extend(stateless_dec_map);
        st.utf_8_decode_fn = Some(utf_8_decode);
        st.utf_8_encode_fn = Some(utf_8_encode);
        st.utf_16_le_encode_fn = Some(utf_16_le_encode);
        st.utf_16_be_encode_fn = Some(utf_16_be_encode);
        st.utf_16_le_decode_fn = Some(utf_16_le_decode);
        st.utf_16_be_decode_fn = Some(utf_16_be_decode);
        st.utf_32_le_encode_fn = Some(utf_32_le_encode);
        st.utf_32_be_encode_fn = Some(utf_32_be_encode);
        st.utf_32_le_decode_fn = Some(utf_32_le_decode);
        st.utf_32_be_decode_fn = Some(utf_32_be_decode);
        st.builtin_codecs = builtins_map;
        st.single_byte = Some(single_byte_support);
        st.cjk = Some(cjk_support);
        if st.search_path.is_empty() {
            st.search_path.push(builtin_search_fn);
        }
    });

    Ok(())
}
