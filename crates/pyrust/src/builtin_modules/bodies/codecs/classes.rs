//! Native implementations of CPython 3.12.3 `codecs` classes:
//! `CodecInfo`, `Codec`, `IncrementalEncoder`, `BufferedIncrementalEncoder`,
//! `IncrementalDecoder`, `BufferedIncrementalDecoder`, `StreamWriter`,
//! `StreamReader`, `StreamReaderWriter`, `StreamRecoder`, plus the stateful
//! and stateless built-in codec helpers.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{InstanceAttrs, PyInstance, Value, ValueKind};

use super::cjk::cjk_encode_impl;
use super::lowlevel::{
    BOM_UTF8_BYTES, ascii_decode_impl, ascii_encode_impl, base64_decode_impl, base64_encode_impl,
    cp1252_decode_impl, cp1252_encode_impl, hex_decode_impl, hex_encode_impl, latin_1_decode_impl,
    latin_1_encode_impl, quopri_decode_impl, quopri_encode_impl, raw_unicode_escape_decode_impl,
    raw_unicode_escape_encode_impl, rot13_encode_impl, unicode_escape_decode_impl,
    unicode_escape_encode_impl, utf_7_encode_impl, utf_8_decode_impl, utf_8_encode_impl,
    utf_8_sig_encode_impl, utf_16_encode_impl, utf_16_ex_decode_raw, utf_32_encode_impl,
    utf_32_ex_decode_raw, uu_decode_impl, uu_encode_impl,
};
use super::single_byte::{single_byte_decode_impl, single_byte_encode_impl};
use super::support::{
    StatelessCodecKind, as_pair, call_method, call_method_kw, call_pos, check_errors_arg, del_attr,
    extract_bytes_like, extract_int, extract_str, find_stateless_codec_kind, is_big_endian_host,
    py_len, set_attr, type_error, value_error, with_state,
};

fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
    kwonly: &'static [&'static str],
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly,
        var_kw: false,
    }
}

fn slice_from(interp: &mut Interpreter, seq: &Value, start: usize) -> Result<Value> {
    let sl = call_pos(
        interp,
        Value::builtin_function("slice"),
        &[Value::int(start as i64), Value::none()],
    )?;
    call_method(interp, seq, "__getitem__", &[sl])
}

fn slice_to(interp: &mut Interpreter, seq: &Value, end: usize) -> Result<Value> {
    let sl = call_pos(
        interp,
        Value::builtin_function("slice"),
        &[Value::none(), Value::int(end as i64)],
    )?;
    call_method(interp, seq, "__getitem__", &[sl])
}

fn unpack_pair(interp: &mut Interpreter, val: &Value) -> Result<(Value, Value)> {
    if let Some(pair) = as_pair(val) {
        return Ok(pair);
    }
    let items = interp.collect_iterable(val)?;
    if items.len() == 2 {
        Ok((items[0].clone(), items[1].clone()))
    } else {
        Err(value_error(format!(
            "need 2 values to unpack, got {}",
            items.len()
        )))
    }
}

fn reduce_ex_unserializable(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let name_val = interp.get_attr(&cls, "__name__")?;
    let name = extract_str(&name_val).unwrap_or_else(|| value_type_name_str(self_val).into_owned());
    Err(type_error(format!("can't serialize {name}")))
}

fn delegate_getattr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
) -> Result<Value> {
    let s = sig(qualname, &["self", "name", "getattr"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let name = b.take(1).unwrap();
    let getattr_fn = b.take_or(2, || Value::builtin_function("getattr"));
    let stream = interp.get_attr(&self_val, "stream")?;
    call_pos(interp, getattr_fn, &[stream, name])
}

// ── CodecInfo ────────────────────────────────────────────────────────────────

pub(super) fn codec_info_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let _ = interp;
    let s = sig(
        "CodecInfo.__new__",
        &[
            "cls",
            "encode",
            "decode",
            "streamreader",
            "streamwriter",
            "incrementalencoder",
            "incrementaldecoder",
            "name",
        ],
        5,
        &["_is_text_encoding"],
    );
    let mut b = bind(&s, args)?;
    let cls_val = b.take(0).unwrap();
    let ValueKind::PyClass(cls_rc) = cls_val.kind() else {
        return Err(type_error("CodecInfo.__new__(X): X is not a type object"));
    };
    let cls_rc = Rc::clone(cls_rc);
    let encode = b.take(1).unwrap();
    let decode = b.take(2).unwrap();
    let streamreader = b.take_or_none(3);
    let streamwriter = b.take_or_none(4);
    let incrementalencoder = b.take_or_none(5);
    let incrementaldecoder = b.take_or_none(6);
    let name = b.take_or_none(7);
    let is_text = b.take(8);

    let mut attrs = InstanceAttrs::new();
    attrs.set_builtin_data(Value::tuple(vec![
        encode.clone(),
        decode.clone(),
        streamreader.clone(),
        streamwriter.clone(),
    ]));
    attrs.insert("name", name);
    attrs.insert("encode", encode);
    attrs.insert("decode", decode);
    attrs.insert("incrementalencoder", incrementalencoder);
    attrs.insert("incrementaldecoder", incrementaldecoder);
    attrs.insert("streamwriter", streamwriter);
    attrs.insert("streamreader", streamreader);
    if let Some(flag) = is_text
        && !flag.is_none()
    {
        attrs.insert("_is_text_encoding", flag);
    }
    Ok(Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls_rc,
        attrs,
    }))))
}

pub(super) fn codec_info_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("CodecInfo.__repr__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let cls = interp.get_attr(&self_val, "__class__")?;
    let module = interp
        .get_attr(&cls, "__module__")
        .ok()
        .and_then(|v| extract_str(&v))
        .unwrap_or_else(|| "codecs".to_string());
    let qualname = interp
        .get_attr(&cls, "__qualname__")
        .ok()
        .and_then(|v| extract_str(&v))
        .unwrap_or_else(|| "CodecInfo".to_string());
    let name_val = interp.get_attr(&self_val, "name")?;
    let name_str_val = call_pos(interp, Value::builtin_function("str"), &[name_val])?;
    let name_str = extract_str(&name_str_val).unwrap_or_default();
    let id_val = call_pos(interp, Value::builtin_function("id"), &[self_val])?;
    let id_int = extract_int(&id_val).unwrap_or(0) as u64;
    Ok(Value::string(format!(
        "<{module}.{qualname} object for encoding {name_str} at {id_int:#x}>"
    )))
}

// ── Codec ────────────────────────────────────────────────────────────────────

pub(super) fn codec_encode(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("Codec.encode", &["self", "input", "errors"], 1, &[]);
    let _ = bind(&s, args)?;
    Err(PyError::named("NotImplementedError", String::new()))
}

pub(super) fn codec_decode(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("Codec.decode", &["self", "input", "errors"], 1, &[]);
    let _ = bind(&s, args)?;
    Err(PyError::named("NotImplementedError", String::new()))
}

// ── IncrementalEncoder & BufferedIncrementalEncoder ──────────────────────────

pub(super) fn inc_encoder_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.__init__", &["self", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors = b.take_or(1, || Value::string("strict"));
    set_attr(interp, &self_val, "errors", errors)?;
    set_attr(interp, &self_val, "buffer", Value::string(""))?;
    Ok(Value::none())
}

pub(super) fn inc_encoder_encode(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "IncrementalEncoder.encode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let _ = bind(&s, args)?;
    Err(PyError::named("NotImplementedError", String::new()))
}

pub(super) fn inc_encoder_reset(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.reset", &["self"], 0, &[]);
    let _ = bind(&s, args)?;
    Ok(Value::none())
}

pub(super) fn inc_encoder_getstate(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.getstate", &["self"], 0, &[]);
    let _ = bind(&s, args)?;
    Ok(Value::int(0))
}

pub(super) fn inc_encoder_setstate(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.setstate", &["self", "state"], 0, &[]);
    let _ = bind(&s, args)?;
    Ok(Value::none())
}

pub(super) fn buf_inc_encoder_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "BufferedIncrementalEncoder.__init__",
        &["self", "errors"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors = b.take_or(1, || Value::string("strict"));
    set_attr(interp, &self_val, "errors", errors)?;
    set_attr(interp, &self_val, "buffer", Value::string(""))?;
    Ok(Value::none())
}

pub(super) fn buf_inc_encoder_buffer_encode(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "BufferedIncrementalEncoder._buffer_encode",
        &["self", "input", "errors", "final"],
        0,
        &[],
    );
    let _ = bind(&s, args)?;
    Err(PyError::named("NotImplementedError", String::new()))
}

pub(super) fn buf_inc_encoder_encode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "BufferedIncrementalEncoder.encode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let final_val = b.take_or(2, || Value::bool_(false));

    let buf = interp.get_attr(&self_val, "buffer")?;
    let data = interp.eval_binary(buf, BinaryOp::Add, input)?;
    let errors = interp.get_attr(&self_val, "errors")?;
    let res = call_method(
        interp,
        &self_val,
        "_buffer_encode",
        &[data.clone(), errors, final_val],
    )?;
    let (result, consumed_val) = unpack_pair(interp, &res)?;
    let consumed = extract_int(&consumed_val)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| type_error("consumed length must be non-negative int"))?;
    let rest = slice_from(interp, &data, consumed)?;
    set_attr(interp, &self_val, "buffer", rest)?;
    Ok(result)
}

pub(super) fn buf_inc_encoder_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("BufferedIncrementalEncoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    set_attr(interp, &self_val, "buffer", Value::string(""))?;
    Ok(Value::none())
}

pub(super) fn buf_inc_encoder_getstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("BufferedIncrementalEncoder.getstate", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let buf = interp.get_attr(&self_val, "buffer")?;
    if interp.truthy_value(&buf)? {
        Ok(buf)
    } else {
        Ok(Value::int(0))
    }
}

pub(super) fn buf_inc_encoder_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "BufferedIncrementalEncoder.setstate",
        &["self", "state"],
        0,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let state = b.take(1).unwrap();
    let new_buf = if interp.truthy_value(&state)? {
        state
    } else {
        Value::string("")
    };
    set_attr(interp, &self_val, "buffer", new_buf)?;
    Ok(Value::none())
}

// ── IncrementalDecoder & BufferedIncrementalDecoder ──────────────────────────

pub(super) fn inc_decoder_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.__init__", &["self", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors = b.take_or(1, || Value::string("strict"));
    set_attr(interp, &self_val, "errors", errors)?;
    Ok(Value::none())
}

pub(super) fn inc_decoder_decode(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "IncrementalDecoder.decode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let _ = bind(&s, args)?;
    Err(PyError::named("NotImplementedError", String::new()))
}

pub(super) fn inc_decoder_reset(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.reset", &["self"], 0, &[]);
    let _ = bind(&s, args)?;
    Ok(Value::none())
}

pub(super) fn inc_decoder_getstate(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.getstate", &["self"], 0, &[]);
    let _ = bind(&s, args)?;
    Ok(Value::tuple(vec![Value::bytes(Vec::new()), Value::int(0)]))
}

pub(super) fn inc_decoder_setstate(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.setstate", &["self", "state"], 0, &[]);
    let _ = bind(&s, args)?;
    Ok(Value::none())
}

pub(super) fn buf_inc_decoder_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "BufferedIncrementalDecoder.__init__",
        &["self", "errors"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors = b.take_or(1, || Value::string("strict"));
    set_attr(interp, &self_val, "errors", errors)?;
    set_attr(interp, &self_val, "buffer", Value::bytes(Vec::new()))?;
    Ok(Value::none())
}

pub(super) fn buf_inc_decoder_buffer_decode(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "BufferedIncrementalDecoder._buffer_decode",
        &["self", "input", "errors", "final"],
        0,
        &[],
    );
    let _ = bind(&s, args)?;
    Err(PyError::named("NotImplementedError", String::new()))
}

pub(super) fn buf_inc_decoder_decode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "BufferedIncrementalDecoder.decode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let final_val = b.take_or(2, || Value::bool_(false));

    let buf = interp.get_attr(&self_val, "buffer")?;
    let input_bytes = Value::bytes(extract_bytes_like(interp, &input)?);
    let data = interp.eval_binary(buf, BinaryOp::Add, input_bytes)?;
    let errors = interp.get_attr(&self_val, "errors")?;
    let res = call_method(
        interp,
        &self_val,
        "_buffer_decode",
        &[data.clone(), errors, final_val],
    )?;
    let (result, consumed_val) = unpack_pair(interp, &res)?;
    let consumed = extract_int(&consumed_val)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| type_error("consumed length must be non-negative int"))?;
    let rest = slice_from(interp, &data, consumed)?;
    set_attr(interp, &self_val, "buffer", rest)?;
    Ok(result)
}

pub(super) fn buf_inc_decoder_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("BufferedIncrementalDecoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    set_attr(interp, &self_val, "buffer", Value::bytes(Vec::new()))?;
    Ok(Value::none())
}

pub(super) fn buf_inc_decoder_getstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("BufferedIncrementalDecoder.getstate", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let buf = interp.get_attr(&self_val, "buffer")?;
    Ok(Value::tuple(vec![buf, Value::int(0)]))
}

pub(super) fn buf_inc_decoder_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "BufferedIncrementalDecoder.setstate",
        &["self", "state"],
        0,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let state = b.take(1).unwrap();
    let buf = call_method(interp, &state, "__getitem__", &[Value::int(0)])?;
    set_attr(interp, &self_val, "buffer", buf)?;
    Ok(Value::none())
}

// ── StreamWriter ─────────────────────────────────────────────────────────────

pub(super) fn stream_writer_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "StreamWriter.__init__",
        &["self", "stream", "errors"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let stream = b.take(1).unwrap();
    let errors = b.take_or(2, || Value::string("strict"));
    set_attr(interp, &self_val, "stream", stream)?;
    set_attr(interp, &self_val, "errors", errors)?;
    Ok(Value::none())
}

pub(super) fn stream_writer_write(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamWriter.write", &["self", "object"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let object = b.take(1).unwrap();
    let errors = interp.get_attr(&self_val, "errors")?;
    let res = call_method(interp, &self_val, "encode", &[object, errors])?;
    let (data, _consumed) = unpack_pair(interp, &res)?;
    let stream = interp.get_attr(&self_val, "stream")?;
    call_method(interp, &stream, "write", &[data])?;
    Ok(Value::none())
}

pub(super) fn stream_writer_writelines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamWriter.writelines", &["self", "list"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let list_arg = b.take(1).unwrap();
    let joined = call_method(interp, &Value::string(""), "join", &[list_arg])?;
    call_method(interp, &self_val, "write", &[joined])?;
    Ok(Value::none())
}

pub(super) fn stream_writer_reset(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamWriter.reset", &["self"], 0, &[]);
    let _ = bind(&s, args)?;
    Ok(Value::none())
}

pub(super) fn stream_writer_seek(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamWriter.seek", &["self", "offset", "whence"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let offset = b.take(1).unwrap();
    let whence = b.take_or(2, || Value::int(0));
    let stream = interp.get_attr(&self_val, "stream")?;
    call_method(interp, &stream, "seek", &[offset.clone(), whence.clone()])?;
    if extract_int(&whence) == Some(0) && extract_int(&offset) == Some(0) {
        call_method(interp, &self_val, "reset", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn stream_writer_getattr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    delegate_getattr(interp, args, "StreamWriter.__getattr__")
}

pub(super) fn stream_writer_enter(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamWriter.__enter__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    Ok(b.take(0).unwrap())
}

pub(super) fn stream_writer_exit(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "StreamWriter.__exit__",
        &["self", "type", "value", "tb"],
        0,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let stream = interp.get_attr(&self_val, "stream")?;
    call_method(interp, &stream, "close", &[])?;
    Ok(Value::none())
}

pub(super) fn stream_writer_reduce_ex(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamWriter.__reduce_ex__", &["self", "proto"], 0, &[]);
    let mut b = bind(&s, args)?;
    reduce_ex_unserializable(interp, &b.take(0).unwrap())
}

// ── StreamReader ─────────────────────────────────────────────────────────────

pub(super) fn stream_reader_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "StreamReader.__init__",
        &["self", "stream", "errors"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let stream = b.take(1).unwrap();
    let errors = b.take_or(2, || Value::string("strict"));
    let charbuffertype = interp.get_attr(&self_val, "charbuffertype")?;
    let empty_charbuf = call_pos(interp, charbuffertype, &[])?;
    set_attr(interp, &self_val, "stream", stream)?;
    set_attr(interp, &self_val, "errors", errors)?;
    set_attr(interp, &self_val, "bytebuffer", Value::bytes(Vec::new()))?;
    set_attr(
        interp,
        &self_val,
        "_empty_charbuffer",
        empty_charbuf.clone(),
    )?;
    set_attr(interp, &self_val, "charbuffer", empty_charbuf)?;
    set_attr(interp, &self_val, "linebuffer", Value::none())?;
    Ok(Value::none())
}

pub(super) fn stream_reader_decode(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamReader.decode", &["self", "input", "errors"], 1, &[]);
    let _ = bind(&s, args)?;
    Err(PyError::named("NotImplementedError", String::new()))
}

fn extract_unicode_decode_err_start(interp: &mut Interpreter, err: &PyError) -> Option<usize> {
    match err.kind() {
        pyrust_core::PyErrorKind::UnicodeDecodeError { start, .. } => Some(*start),
        pyrust_core::PyErrorKind::Raised(exc) => interp
            .get_attr(exc, "start")
            .ok()
            .and_then(|v| extract_int(&v))
            .and_then(|n| usize::try_from(n).ok()),
        _ => None,
    }
}

pub(super) fn stream_reader_read(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "StreamReader.read",
        &["self", "size", "chars", "firstline"],
        3,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let size_val = b.take_or(1, || Value::int(-1));
    let chars_val = b.take_or(2, || Value::int(-1));
    let firstline_val = b.take_or(3, || Value::bool_(false));

    let size = extract_int(&size_val).ok_or_else(|| type_error("size must be int"))?;
    let mut chars = extract_int(&chars_val).ok_or_else(|| type_error("chars must be int"))?;
    let firstline = interp.truthy_value(&firstline_val)?;

    let linebuffer = interp.get_attr(&self_val, "linebuffer")?;
    if interp.truthy_value(&linebuffer)? {
        let empty = interp.get_attr(&self_val, "_empty_charbuffer")?;
        let joined = call_method(interp, &empty, "join", &[linebuffer])?;
        set_attr(interp, &self_val, "charbuffer", joined)?;
        set_attr(interp, &self_val, "linebuffer", Value::none())?;
    }

    if chars < 0 {
        chars = size;
    }

    loop {
        if chars >= 0 {
            let charbuf = interp.get_attr(&self_val, "charbuffer")?;
            if py_len(interp, &charbuf)? >= chars as usize {
                break;
            }
        }
        let stream = interp.get_attr(&self_val, "stream")?;
        let newdata = if size < 0 {
            call_method(interp, &stream, "read", &[])?
        } else {
            call_method(interp, &stream, "read", &[Value::int(size)])?
        };
        let bytebuffer = interp.get_attr(&self_val, "bytebuffer")?;
        let data = interp.eval_binary(bytebuffer, BinaryOp::Add, newdata.clone())?;
        if !interp.truthy_value(&data)? {
            break;
        }
        let errors = interp.get_attr(&self_val, "errors")?;
        let (newchars, decodedbytes_val) =
            match call_method(interp, &self_val, "decode", &[data.clone(), errors.clone()]) {
                Ok(res) => unpack_pair(interp, &res)?,
                Err(err) if firstline && err.class_name_is("UnicodeDecodeError") => {
                    let Some(err_start) = extract_unicode_decode_err_start(interp, &err) else {
                        return Err(err);
                    };
                    let prefix = slice_to(interp, &data, err_start)?;
                    let sub_res = call_method(interp, &self_val, "decode", &[prefix, errors])?;
                    let (sub_chars, sub_bytes) = unpack_pair(interp, &sub_res)?;
                    let lines = call_method_kw(
                        interp,
                        &sub_chars,
                        "splitlines",
                        &[],
                        &[("keepends", Value::bool_(true))],
                    )?;
                    if py_len(interp, &lines)? <= 1 {
                        return Err(err);
                    }
                    (sub_chars, sub_bytes)
                }
                Err(err) => return Err(err),
            };
        let decodedbytes = extract_int(&decodedbytes_val)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| type_error("decodedbytes must be non-negative int"))?;
        let rem_bytes = slice_from(interp, &data, decodedbytes)?;
        set_attr(interp, &self_val, "bytebuffer", rem_bytes)?;
        let charbuf = interp.get_attr(&self_val, "charbuffer")?;
        let combined = interp.eval_binary(charbuf, BinaryOp::Add, newchars)?;
        set_attr(interp, &self_val, "charbuffer", combined)?;
        if !interp.truthy_value(&newdata)? {
            break;
        }
    }

    let charbuf = interp.get_attr(&self_val, "charbuffer")?;
    if chars < 0 {
        let empty = interp.get_attr(&self_val, "_empty_charbuffer")?;
        set_attr(interp, &self_val, "charbuffer", empty)?;
        Ok(charbuf)
    } else {
        let c = chars as usize;
        let result = slice_to(interp, &charbuf, c)?;
        let rest = slice_from(interp, &charbuf, c)?;
        set_attr(interp, &self_val, "charbuffer", rest)?;
        Ok(result)
    }
}

pub(super) fn stream_reader_readline(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "StreamReader.readline",
        &["self", "size", "keepends"],
        2,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let size_val = b.take_or_none(1);
    let keepends_val = b.take_or(2, || Value::bool_(true));
    let keepends = interp.truthy_value(&keepends_val)?;

    let linebuffer = interp.get_attr(&self_val, "linebuffer")?;
    if interp.truthy_value(&linebuffer)? {
        let mut line = call_method(interp, &linebuffer, "__getitem__", &[Value::int(0)])?;
        call_method(interp, &linebuffer, "__delitem__", &[Value::int(0)])?;
        if py_len(interp, &linebuffer)? == 1 {
            let last = call_method(interp, &linebuffer, "__getitem__", &[Value::int(0)])?;
            set_attr(interp, &self_val, "charbuffer", last)?;
            set_attr(interp, &self_val, "linebuffer", Value::none())?;
        }
        if !keepends {
            let parts = call_method_kw(
                interp,
                &line,
                "splitlines",
                &[],
                &[("keepends", Value::bool_(false))],
            )?;
            line = call_method(interp, &parts, "__getitem__", &[Value::int(0)])?;
        }
        return Ok(line);
    }

    let size_is_none = size_val.is_none();
    let mut readsize: i64 = if !size_is_none && interp.truthy_value(&size_val)? {
        extract_int(&size_val).ok_or_else(|| type_error("size must be int or None"))?
    } else {
        72
    };
    let mut line = interp.get_attr(&self_val, "_empty_charbuffer")?;

    loop {
        let mut data = call_method_kw(
            interp,
            &self_val,
            "read",
            &[Value::int(readsize)],
            &[("firstline", Value::bool_(true))],
        )?;
        if interp.truthy_value(&data)? {
            let ends_cr = if let Some(st) = extract_str(&data) {
                st.ends_with('\r')
            } else if let ValueKind::Bytes(rc) = data.kind() {
                rc.ends_with(b"\r")
            } else {
                false
            };
            if ends_cr {
                let extra = call_method_kw(
                    interp,
                    &self_val,
                    "read",
                    &[],
                    &[("size", Value::int(1)), ("chars", Value::int(1))],
                )?;
                data = interp.eval_binary(data, BinaryOp::Add, extra)?;
            }
        }

        line = interp.eval_binary(line, BinaryOp::Add, data.clone())?;
        let lines = call_method_kw(
            interp,
            &line,
            "splitlines",
            &[],
            &[("keepends", Value::bool_(true))],
        )?;
        let lines_len = py_len(interp, &lines)?;
        if lines_len > 0 {
            if lines_len > 1 {
                line = call_method(interp, &lines, "__getitem__", &[Value::int(0)])?;
                call_method(interp, &lines, "__delitem__", &[Value::int(0)])?;
                let charbuf = interp.get_attr(&self_val, "charbuffer")?;
                if py_len(interp, &lines)? > 1 {
                    let last = call_method(interp, &lines, "__getitem__", &[Value::int(-1)])?;
                    let updated = interp.eval_binary(last, BinaryOp::Add, charbuf)?;
                    call_method(interp, &lines, "__setitem__", &[Value::int(-1), updated])?;
                    set_attr(interp, &self_val, "linebuffer", lines)?;
                    set_attr(interp, &self_val, "charbuffer", Value::none())?;
                } else {
                    let first = call_method(interp, &lines, "__getitem__", &[Value::int(0)])?;
                    let updated = interp.eval_binary(first, BinaryOp::Add, charbuf)?;
                    set_attr(interp, &self_val, "charbuffer", updated)?;
                }
                if !keepends {
                    let parts = call_method_kw(
                        interp,
                        &line,
                        "splitlines",
                        &[],
                        &[("keepends", Value::bool_(false))],
                    )?;
                    line = call_method(interp, &parts, "__getitem__", &[Value::int(0)])?;
                }
                break;
            }
            let line0withend = call_method(interp, &lines, "__getitem__", &[Value::int(0)])?;
            let noend_parts = call_method_kw(
                interp,
                &line0withend,
                "splitlines",
                &[],
                &[("keepends", Value::bool_(false))],
            )?;
            let line0withoutend =
                call_method(interp, &noend_parts, "__getitem__", &[Value::int(0)])?;
            let eq = interp.values_richcompare_eq(&line0withend, &line0withoutend)?;
            if !eq {
                let empty = interp.get_attr(&self_val, "_empty_charbuffer")?;
                let rest_lines = slice_from(interp, &lines, 1)?;
                let joined_rest = call_method(interp, &empty, "join", &[rest_lines])?;
                let charbuf = interp.get_attr(&self_val, "charbuffer")?;
                let new_charbuf = interp.eval_binary(joined_rest, BinaryOp::Add, charbuf)?;
                set_attr(interp, &self_val, "charbuffer", new_charbuf)?;
                line = if keepends {
                    line0withend
                } else {
                    line0withoutend
                };
                break;
            }
        }
        if !interp.truthy_value(&data)? || !size_is_none {
            if interp.truthy_value(&line)? && !keepends {
                let parts = call_method_kw(
                    interp,
                    &line,
                    "splitlines",
                    &[],
                    &[("keepends", Value::bool_(false))],
                )?;
                line = call_method(interp, &parts, "__getitem__", &[Value::int(0)])?;
            }
            break;
        }
        if readsize < 8000 {
            readsize *= 2;
        }
    }
    Ok(line)
}

pub(super) fn stream_reader_readlines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "StreamReader.readlines",
        &["self", "sizehint", "keepends"],
        2,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let _sizehint = b.take_or_none(1);
    let keepends = b.take_or(2, || Value::bool_(true));
    let data = call_method(interp, &self_val, "read", &[])?;
    call_method(interp, &data, "splitlines", &[keepends])
}

pub(super) fn stream_reader_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamReader.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let empty = interp.get_attr(&self_val, "_empty_charbuffer")?;
    set_attr(interp, &self_val, "bytebuffer", Value::bytes(Vec::new()))?;
    set_attr(interp, &self_val, "charbuffer", empty)?;
    set_attr(interp, &self_val, "linebuffer", Value::none())?;
    Ok(Value::none())
}

pub(super) fn stream_reader_seek(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamReader.seek", &["self", "offset", "whence"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let offset = b.take(1).unwrap();
    let whence = b.take_or(2, || Value::int(0));
    let stream = interp.get_attr(&self_val, "stream")?;
    call_method(interp, &stream, "seek", &[offset, whence])?;
    call_method(interp, &self_val, "reset", &[])?;
    Ok(Value::none())
}

pub(super) fn stream_reader_next(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamReader.__next__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let line = call_method(interp, &self_val, "readline", &[])?;
    if interp.truthy_value(&line)? {
        Ok(line)
    } else {
        Err(PyError::named("StopIteration", String::new()))
    }
}

pub(super) fn stream_reader_iter(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamReader.__iter__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    Ok(b.take(0).unwrap())
}

pub(super) fn stream_reader_getattr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    delegate_getattr(interp, args, "StreamReader.__getattr__")
}

pub(super) fn stream_reader_enter(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamReader.__enter__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    Ok(b.take(0).unwrap())
}

pub(super) fn stream_reader_exit(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "StreamReader.__exit__",
        &["self", "type", "value", "tb"],
        0,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let stream = interp.get_attr(&self_val, "stream")?;
    call_method(interp, &stream, "close", &[])?;
    Ok(Value::none())
}

pub(super) fn stream_reader_reduce_ex(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamReader.__reduce_ex__", &["self", "proto"], 0, &[]);
    let mut b = bind(&s, args)?;
    reduce_ex_unserializable(interp, &b.take(0).unwrap())
}

// ── StreamReaderWriter ───────────────────────────────────────────────────────

pub(super) fn srw_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig(
        "StreamReaderWriter.__init__",
        &["self", "stream", "Reader", "Writer", "errors"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let stream = b.take(1).unwrap();
    let reader_cls = b.take(2).unwrap();
    let writer_cls = b.take(3).unwrap();
    let errors = b.take_or(4, || Value::string("strict"));
    let reader = call_pos(interp, reader_cls, &[stream.clone(), errors.clone()])?;
    let writer = call_pos(interp, writer_cls, &[stream.clone(), errors.clone()])?;
    set_attr(interp, &self_val, "stream", stream)?;
    set_attr(interp, &self_val, "reader", reader)?;
    set_attr(interp, &self_val, "writer", writer)?;
    set_attr(interp, &self_val, "errors", errors)?;
    Ok(Value::none())
}

pub(super) fn srw_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamReaderWriter.read", &["self", "size"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let size = b.take_or(1, || Value::int(-1));
    let reader = interp.get_attr(&self_val, "reader")?;
    call_method(interp, &reader, "read", &[size])
}

pub(super) fn srw_readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamReaderWriter.readline", &["self", "size"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let size = b.take_or_none(1);
    let reader = interp.get_attr(&self_val, "reader")?;
    call_method(interp, &reader, "readline", &[size])
}

pub(super) fn srw_readlines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig(
        "StreamReaderWriter.readlines",
        &["self", "sizehint"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let sizehint = b.take_or_none(1);
    let reader = interp.get_attr(&self_val, "reader")?;
    call_method(interp, &reader, "readlines", &[sizehint])
}

pub(super) fn srw_next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamReaderWriter.__next__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let reader = interp.get_attr(&self_val, "reader")?;
    call_pos(interp, Value::builtin_function("next"), &[reader])
}

pub(super) fn srw_iter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamReaderWriter.__iter__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    Ok(b.take(0).unwrap())
}

pub(super) fn srw_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamReaderWriter.write", &["self", "data"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let data = b.take(1).unwrap();
    let writer = interp.get_attr(&self_val, "writer")?;
    call_method(interp, &writer, "write", &[data])
}

pub(super) fn srw_writelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamReaderWriter.writelines", &["self", "list"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let list_arg = b.take(1).unwrap();
    let writer = interp.get_attr(&self_val, "writer")?;
    call_method(interp, &writer, "writelines", &[list_arg])
}

pub(super) fn srw_reset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamReaderWriter.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let reader = interp.get_attr(&self_val, "reader")?;
    let writer = interp.get_attr(&self_val, "writer")?;
    call_method(interp, &reader, "reset", &[])?;
    call_method(interp, &writer, "reset", &[])?;
    Ok(Value::none())
}

pub(super) fn srw_seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig(
        "StreamReaderWriter.seek",
        &["self", "offset", "whence"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let offset = b.take(1).unwrap();
    let whence = b.take_or(2, || Value::int(0));
    let stream = interp.get_attr(&self_val, "stream")?;
    call_method(interp, &stream, "seek", &[offset.clone(), whence.clone()])?;
    let reader = interp.get_attr(&self_val, "reader")?;
    call_method(interp, &reader, "reset", &[])?;
    if extract_int(&whence) == Some(0) && extract_int(&offset) == Some(0) {
        let writer = interp.get_attr(&self_val, "writer")?;
        call_method(interp, &writer, "reset", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn srw_getattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    delegate_getattr(interp, args, "StreamReaderWriter.__getattr__")
}

pub(super) fn srw_enter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamReaderWriter.__enter__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    Ok(b.take(0).unwrap())
}

pub(super) fn srw_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig(
        "StreamReaderWriter.__exit__",
        &["self", "type", "value", "tb"],
        0,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let stream = interp.get_attr(&self_val, "stream")?;
    call_method(interp, &stream, "close", &[])?;
    Ok(Value::none())
}

pub(super) fn srw_reduce_ex(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig(
        "StreamReaderWriter.__reduce_ex__",
        &["self", "proto"],
        0,
        &[],
    );
    let mut b = bind(&s, args)?;
    reduce_ex_unserializable(interp, &b.take(0).unwrap())
}

// ── StreamRecoder ────────────────────────────────────────────────────────────

pub(super) fn recoder_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig(
        "StreamRecoder.__init__",
        &[
            "self", "stream", "encode", "decode", "Reader", "Writer", "errors",
        ],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let stream = b.take(1).unwrap();
    let encode = b.take(2).unwrap();
    let decode = b.take(3).unwrap();
    let reader_cls = b.take(4).unwrap();
    let writer_cls = b.take(5).unwrap();
    let errors = b.take_or(6, || Value::string("strict"));
    let reader = call_pos(interp, reader_cls, &[stream.clone(), errors.clone()])?;
    let writer = call_pos(interp, writer_cls, &[stream.clone(), errors.clone()])?;
    set_attr(interp, &self_val, "stream", stream)?;
    set_attr(interp, &self_val, "encode", encode)?;
    set_attr(interp, &self_val, "decode", decode)?;
    set_attr(interp, &self_val, "reader", reader)?;
    set_attr(interp, &self_val, "writer", writer)?;
    set_attr(interp, &self_val, "errors", errors)?;
    Ok(Value::none())
}

pub(super) fn recoder_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamRecoder.read", &["self", "size"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let size = b.take_or(1, || Value::int(-1));
    let reader = interp.get_attr(&self_val, "reader")?;
    let data = call_method(interp, &reader, "read", &[size])?;
    let errors = interp.get_attr(&self_val, "errors")?;
    let res = call_method(interp, &self_val, "encode", &[data, errors])?;
    let (encoded, _) = unpack_pair(interp, &res)?;
    Ok(encoded)
}

pub(super) fn recoder_readline(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamRecoder.readline", &["self", "size"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let size = b.take_or_none(1);
    let reader = interp.get_attr(&self_val, "reader")?;
    let data = if size.is_none() {
        call_method(interp, &reader, "readline", &[])?
    } else {
        call_method(interp, &reader, "readline", &[size])?
    };
    let errors = interp.get_attr(&self_val, "errors")?;
    let res = call_method(interp, &self_val, "encode", &[data, errors])?;
    let (encoded, _) = unpack_pair(interp, &res)?;
    Ok(encoded)
}

pub(super) fn recoder_readlines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamRecoder.readlines", &["self", "sizehint"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let _sizehint = b.take_or_none(1);
    let reader = interp.get_attr(&self_val, "reader")?;
    let data = call_method(interp, &reader, "read", &[])?;
    let errors = interp.get_attr(&self_val, "errors")?;
    let res = call_method(interp, &self_val, "encode", &[data, errors])?;
    let (encoded, _) = unpack_pair(interp, &res)?;
    call_method_kw(
        interp,
        &encoded,
        "splitlines",
        &[],
        &[("keepends", Value::bool_(true))],
    )
}

pub(super) fn recoder_next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamRecoder.__next__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let reader = interp.get_attr(&self_val, "reader")?;
    let data = call_pos(interp, Value::builtin_function("next"), &[reader])?;
    let errors = interp.get_attr(&self_val, "errors")?;
    let res = call_method(interp, &self_val, "encode", &[data, errors])?;
    let (encoded, _) = unpack_pair(interp, &res)?;
    Ok(encoded)
}

pub(super) fn recoder_iter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamRecoder.__iter__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    Ok(b.take(0).unwrap())
}

pub(super) fn recoder_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamRecoder.write", &["self", "data"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let data = b.take(1).unwrap();
    let errors = interp.get_attr(&self_val, "errors")?;
    let res = call_method(interp, &self_val, "decode", &[data, errors])?;
    let (decoded, _) = unpack_pair(interp, &res)?;
    let writer = interp.get_attr(&self_val, "writer")?;
    call_method(interp, &writer, "write", &[decoded])
}

pub(super) fn recoder_writelines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamRecoder.writelines", &["self", "list"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let list_arg = b.take(1).unwrap();
    let joined = call_method(interp, &Value::bytes(Vec::new()), "join", &[list_arg])?;
    let errors = interp.get_attr(&self_val, "errors")?;
    let res = call_method(interp, &self_val, "decode", &[joined, errors])?;
    let (decoded, _) = unpack_pair(interp, &res)?;
    let writer = interp.get_attr(&self_val, "writer")?;
    call_method(interp, &writer, "write", &[decoded])
}

pub(super) fn recoder_reset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamRecoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let reader = interp.get_attr(&self_val, "reader")?;
    let writer = interp.get_attr(&self_val, "writer")?;
    call_method(interp, &reader, "reset", &[])?;
    call_method(interp, &writer, "reset", &[])?;
    Ok(Value::none())
}

pub(super) fn recoder_seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamRecoder.seek", &["self", "offset", "whence"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let offset = b.take(1).unwrap();
    let whence = b.take_or(2, || Value::int(0));
    let reader = interp.get_attr(&self_val, "reader")?;
    call_method(interp, &reader, "seek", &[offset.clone(), whence.clone()])?;
    let writer = interp.get_attr(&self_val, "writer")?;
    call_method(interp, &writer, "seek", &[offset, whence])?;
    Ok(Value::none())
}

pub(super) fn recoder_getattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    delegate_getattr(interp, args, "StreamRecoder.__getattr__")
}

pub(super) fn recoder_enter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamRecoder.__enter__", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    Ok(b.take(0).unwrap())
}

pub(super) fn recoder_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig(
        "StreamRecoder.__exit__",
        &["self", "type", "value", "tb"],
        0,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let stream = interp.get_attr(&self_val, "stream")?;
    call_method(interp, &stream, "close", &[])?;
    Ok(Value::none())
}

pub(super) fn recoder_reduce_ex(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamRecoder.__reduce_ex__", &["self", "proto"], 0, &[]);
    let mut b = bind(&s, args)?;
    reduce_ex_unserializable(interp, &b.take(0).unwrap())
}

// ── Generic Stateless Built-in IncrementalEncoder / IncrementalDecoder ───────

pub(super) fn stateless_inc_encode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "IncrementalEncoder.encode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors_val = interp.get_attr(&self_val, "errors")?;
    let errors = check_errors_arg(Some(errors_val))?;
    let kind = find_stateless_codec_kind(&self_val, true)
        .ok_or_else(|| PyError::named("NotImplementedError", String::new()))?;
    let pair = match kind {
        StatelessCodecKind::Utf8 => utf_8_encode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Utf16Le => {
            utf_16_encode_impl(interp, &input, &errors, -1, "utf-16-le", "utf_16_le_encode")?
        }
        StatelessCodecKind::Utf16Be => {
            utf_16_encode_impl(interp, &input, &errors, 1, "utf-16-be", "utf_16_be_encode")?
        }
        StatelessCodecKind::Utf32Le => {
            utf_32_encode_impl(interp, &input, &errors, -1, "utf-32-le", "utf_32_le_encode")?
        }
        StatelessCodecKind::Utf32Be => {
            utf_32_encode_impl(interp, &input, &errors, 1, "utf-32-be", "utf_32_be_encode")?
        }
        StatelessCodecKind::Ascii => ascii_encode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Latin1 => latin_1_encode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Cp1252 => cp1252_encode_impl(interp, &input, &errors)?,
        StatelessCodecKind::SingleByte(idx) => {
            single_byte_encode_impl(interp, &input, &errors, usize::from(idx))?
        }
        StatelessCodecKind::Cjk(idx) => cjk_encode_impl(interp, &input, &errors, usize::from(idx))?,
        StatelessCodecKind::UnicodeEscape => unicode_escape_encode_impl(&input)?,
        StatelessCodecKind::RawUnicodeEscape => raw_unicode_escape_encode_impl(&input)?,
        StatelessCodecKind::Utf7 => utf_7_encode_impl(&input)?,
        StatelessCodecKind::Rot13 => rot13_encode_impl(&input, &errors)?,
        StatelessCodecKind::Hex => hex_encode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Base64 => base64_encode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Quopri => quopri_encode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Uu => uu_encode_impl(interp, &input, &errors, "<data>", 0o666)?,
        #[cfg(windows)]
        StatelessCodecKind::Mbcs => super::win_codepage::mbcs_encode_impl(interp, &input, &errors)?,
        #[cfg(windows)]
        StatelessCodecKind::Oem => super::win_codepage::oem_encode_impl(interp, &input, &errors)?,
    };
    let (out, _) = unpack_pair(interp, &pair)?;
    Ok(out)
}

pub(super) fn stateless_inc_decode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "IncrementalDecoder.decode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors_val = interp.get_attr(&self_val, "errors")?;
    let errors = check_errors_arg(Some(errors_val))?;
    let kind = find_stateless_codec_kind(&self_val, false)
        .ok_or_else(|| PyError::named("NotImplementedError", String::new()))?;
    let pair = match kind {
        StatelessCodecKind::Ascii => ascii_decode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Latin1 => latin_1_decode_impl(interp, &input)?,
        StatelessCodecKind::Cp1252 => cp1252_decode_impl(interp, &input, &errors)?,
        StatelessCodecKind::SingleByte(idx) => {
            single_byte_decode_impl(interp, &input, &errors, usize::from(idx))?
        }
        StatelessCodecKind::UnicodeEscape => unicode_escape_decode_impl(interp, &input, &errors)?,
        StatelessCodecKind::RawUnicodeEscape => {
            raw_unicode_escape_decode_impl(interp, &input, &errors)?
        }
        StatelessCodecKind::Rot13 => rot13_encode_impl(&input, &errors)?,
        StatelessCodecKind::Hex => hex_decode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Base64 => base64_decode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Quopri => quopri_decode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Uu => uu_decode_impl(interp, &input, &errors)?,
        StatelessCodecKind::Cjk(_)
        | StatelessCodecKind::Utf8
        | StatelessCodecKind::Utf16Le
        | StatelessCodecKind::Utf16Be
        | StatelessCodecKind::Utf32Le
        | StatelessCodecKind::Utf32Be
        | StatelessCodecKind::Utf7 => {
            return Err(PyError::named("NotImplementedError", String::new()));
        }
        #[cfg(windows)]
        StatelessCodecKind::Mbcs | StatelessCodecKind::Oem => {
            return Err(PyError::named("NotImplementedError", String::new()));
        }
    };
    let (out, _) = unpack_pair(interp, &pair)?;
    Ok(out)
}

// ── UTF-8-SIG stateful classes ───────────────────────────────────────────────

pub(super) fn utf8_sig_inc_enc_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.__init__", &["self", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors = b.take_or(1, || Value::string("strict"));
    set_attr(interp, &self_val, "errors", errors)?;
    set_attr(interp, &self_val, "buffer", Value::string(""))?;
    set_attr(interp, &self_val, "first", Value::int(1))?;
    Ok(Value::none())
}

pub(super) fn utf8_sig_inc_enc_encode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "IncrementalEncoder.encode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors_val = interp.get_attr(&self_val, "errors")?;
    let errors = check_errors_arg(Some(errors_val))?;
    let first = interp.get_attr(&self_val, "first")?;
    let encoded_pair = utf_8_encode_impl(interp, &input, &errors)?;
    let (encoded, _) = unpack_pair(interp, &encoded_pair)?;
    if interp.truthy_value(&first)? {
        set_attr(interp, &self_val, "first", Value::int(0))?;
        let ValueKind::Bytes(rc) = encoded.kind() else {
            unreachable!()
        };
        let mut out = Vec::with_capacity(BOM_UTF8_BYTES.len() + rc.len());
        out.extend_from_slice(BOM_UTF8_BYTES);
        out.extend_from_slice(rc.as_slice());
        Ok(Value::bytes(out))
    } else {
        Ok(encoded)
    }
}

pub(super) fn utf8_sig_inc_enc_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    set_attr(interp, &self_val, "first", Value::int(1))?;
    Ok(Value::none())
}

pub(super) fn utf8_sig_inc_enc_getstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.getstate", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    interp.get_attr(&b.take(0).unwrap(), "first")
}

pub(super) fn utf8_sig_inc_enc_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.setstate", &["self", "state"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let state = b.take(1).unwrap();
    set_attr(interp, &self_val, "first", state)?;
    Ok(Value::none())
}

pub(super) fn utf8_sig_inc_dec_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.__init__", &["self", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors = b.take_or(1, || Value::string("strict"));
    set_attr(interp, &self_val, "errors", errors)?;
    set_attr(interp, &self_val, "buffer", Value::bytes(Vec::new()))?;
    set_attr(interp, &self_val, "first", Value::int(1))?;
    Ok(Value::none())
}

pub(super) fn utf8_sig_inc_dec_buffer_decode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "IncrementalDecoder._buffer_decode",
        &["self", "input", "errors", "final"],
        0,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors_val = b.take(2).unwrap();
    let final_val = b.take(3).unwrap();
    let errors = check_errors_arg(Some(errors_val))?;
    let final_flag = interp.truthy_value(&final_val)?;
    let raw = extract_bytes_like(interp, &input)?;
    let first = interp.get_attr(&self_val, "first")?;
    if interp.truthy_value(&first)? {
        if raw.len() < 3 {
            if BOM_UTF8_BYTES.starts_with(&raw) {
                if !final_flag {
                    return Ok(Value::tuple(vec![Value::string(""), Value::int(0)]));
                }
            } else {
                set_attr(interp, &self_val, "first", Value::int(0))?;
            }
        } else {
            set_attr(interp, &self_val, "first", Value::int(0))?;
            if raw.starts_with(BOM_UTF8_BYTES) {
                let res = utf_8_decode_impl(
                    interp,
                    &Value::bytes(raw[3..].to_vec()),
                    &errors,
                    final_flag,
                )?;
                let (text, consumed_val) = unpack_pair(interp, &res)?;
                let consumed = extract_int(&consumed_val).unwrap_or(0);
                return Ok(Value::tuple(vec![text, Value::int(consumed + 3)]));
            }
        }
    }
    utf_8_decode_impl(interp, &Value::bytes(raw), &errors, final_flag)
}

pub(super) fn utf8_sig_inc_dec_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    set_attr(interp, &self_val, "buffer", Value::bytes(Vec::new()))?;
    set_attr(interp, &self_val, "first", Value::int(1))?;
    Ok(Value::none())
}

pub(super) fn utf8_sig_inc_dec_getstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.getstate", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let buf = interp.get_attr(&self_val, "buffer")?;
    let first = interp.get_attr(&self_val, "first")?;
    Ok(Value::tuple(vec![buf, first]))
}

pub(super) fn utf8_sig_inc_dec_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.setstate", &["self", "state"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let state = b.take(1).unwrap();
    let (buf, first) = unpack_pair(interp, &state)?;
    set_attr(interp, &self_val, "buffer", buf)?;
    set_attr(interp, &self_val, "first", first)?;
    Ok(Value::none())
}

pub(super) fn utf8_sig_sw_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamWriter.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let _ = del_attr(interp, &self_val, "encode");
    Ok(Value::none())
}

pub(super) fn utf8_sig_sw_encode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamWriter.encode", &["self", "input", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors = check_errors_arg(b.take(2))?;
    if let Some(u8_enc) = with_state(|st| st.utf_8_encode_fn.clone()) {
        set_attr(interp, &self_val, "encode", u8_enc)?;
    }
    utf_8_sig_encode_impl(interp, &input, &errors)
}

pub(super) fn utf8_sig_sr_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamReader.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let empty = interp.get_attr(&self_val, "_empty_charbuffer")?;
    set_attr(interp, &self_val, "bytebuffer", Value::bytes(Vec::new()))?;
    set_attr(interp, &self_val, "charbuffer", empty)?;
    set_attr(interp, &self_val, "linebuffer", Value::none())?;
    let _ = del_attr(interp, &self_val, "decode");
    Ok(Value::none())
}

pub(super) fn utf8_sig_sr_decode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("StreamReader.decode", &["self", "input", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors = check_errors_arg(b.take(2))?;
    let raw = extract_bytes_like(interp, &input)?;
    if raw.len() < 3 && BOM_UTF8_BYTES.starts_with(&raw) {
        return Ok(Value::tuple(vec![Value::string(""), Value::int(0)]));
    }
    if let Some(u8_dec) = with_state(|st| st.utf_8_decode_fn.clone()) {
        set_attr(interp, &self_val, "decode", u8_dec)?;
    }
    if raw.starts_with(BOM_UTF8_BYTES) {
        let res = utf_8_decode_impl(interp, &Value::bytes(raw[3..].to_vec()), &errors, false)?;
        let (text, consumed_val) = unpack_pair(interp, &res)?;
        let consumed = extract_int(&consumed_val).unwrap_or(0);
        return Ok(Value::tuple(vec![text, Value::int(consumed + 3)]));
    }
    utf_8_decode_impl(interp, &Value::bytes(raw), &errors, false)
}

// ── UTF-16 & UTF-32 stateful classes ─────────────────────────────────────────

fn utf_n_native_enc_fn(is_32: bool) -> Option<Value> {
    let be = is_big_endian_host();
    with_state(|st| match (is_32, be) {
        (false, false) => st.utf_16_le_encode_fn.clone(),
        (false, true) => st.utf_16_be_encode_fn.clone(),
        (true, false) => st.utf_32_le_encode_fn.clone(),
        (true, true) => st.utf_32_be_encode_fn.clone(),
    })
}

fn utf_n_dec_fn(is_32: bool, big_endian: bool) -> Option<Value> {
    with_state(|st| match (is_32, big_endian) {
        (false, false) => st.utf_16_le_decode_fn.clone(),
        (false, true) => st.utf_16_be_decode_fn.clone(),
        (true, false) => st.utf_32_le_decode_fn.clone(),
        (true, true) => st.utf_32_be_decode_fn.clone(),
    })
}

pub(super) fn utf_n_inc_enc_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.__init__", &["self", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors = b.take_or(1, || Value::string("strict"));
    set_attr(interp, &self_val, "errors", errors)?;
    set_attr(interp, &self_val, "buffer", Value::string(""))?;
    set_attr(interp, &self_val, "encoder", Value::none())?;
    Ok(Value::none())
}

pub(super) fn utf_n_inc_enc_encode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    is_32: bool,
) -> Result<Value> {
    let s = sig(
        "IncrementalEncoder.encode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors_val = interp.get_attr(&self_val, "errors")?;
    let encoder = interp.get_attr(&self_val, "encoder")?;
    if encoder.is_none() {
        let errors = check_errors_arg(Some(errors_val))?;
        let pair = if is_32 {
            utf_32_encode_impl(interp, &input, &errors, 0, "utf-32", "utf_32_encode")?
        } else {
            utf_16_encode_impl(interp, &input, &errors, 0, "utf-16", "utf_16_encode")?
        };
        if let Some(enc_fn) = utf_n_native_enc_fn(is_32) {
            set_attr(interp, &self_val, "encoder", enc_fn)?;
        }
        let (out, _) = unpack_pair(interp, &pair)?;
        Ok(out)
    } else {
        let pair = call_pos(interp, encoder, &[input, errors_val])?;
        let (out, _) = unpack_pair(interp, &pair)?;
        Ok(out)
    }
}

pub(super) fn utf_n_inc_enc_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    set_attr(interp, &b.take(0).unwrap(), "encoder", Value::none())?;
    Ok(Value::none())
}

pub(super) fn utf_n_inc_enc_getstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.getstate", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let encoder = interp.get_attr(&b.take(0).unwrap(), "encoder")?;
    Ok(Value::int(if encoder.is_none() { 2 } else { 0 }))
}

pub(super) fn utf_n_inc_enc_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    is_32: bool,
) -> Result<Value> {
    let s = sig("IncrementalEncoder.setstate", &["self", "state"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let state = b.take(1).unwrap();
    if interp.truthy_value(&state)? {
        set_attr(interp, &self_val, "encoder", Value::none())?;
    } else if let Some(enc_fn) = utf_n_native_enc_fn(is_32) {
        set_attr(interp, &self_val, "encoder", enc_fn)?;
    }
    Ok(Value::none())
}

pub(super) fn utf_n_inc_dec_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.__init__", &["self", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors = b.take_or(1, || Value::string("strict"));
    set_attr(interp, &self_val, "errors", errors)?;
    set_attr(interp, &self_val, "buffer", Value::bytes(Vec::new()))?;
    set_attr(interp, &self_val, "decoder", Value::none())?;
    Ok(Value::none())
}

pub(super) fn utf_n_inc_dec_buffer_decode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    is_32: bool,
) -> Result<Value> {
    let s = sig(
        "IncrementalDecoder._buffer_decode",
        &["self", "input", "errors", "final"],
        0,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors_val = b.take(2).unwrap();
    let final_val = b.take(3).unwrap();
    let decoder = interp.get_attr(&self_val, "decoder")?;
    if decoder.is_none() {
        let errors = check_errors_arg(Some(errors_val))?;
        let final_flag = interp.truthy_value(&final_val)?;
        let raw = extract_bytes_like(interp, &input)?;
        let (text, consumed, byteorder) = if is_32 {
            utf_32_ex_decode_raw(interp, &raw, &errors, 0, final_flag)?
        } else {
            utf_16_ex_decode_raw(interp, &raw, &errors, 0, final_flag)?
        };
        if byteorder == -1 {
            if let Some(f) = utf_n_dec_fn(is_32, false) {
                set_attr(interp, &self_val, "decoder", f)?;
            }
        } else if byteorder == 1 {
            if let Some(f) = utf_n_dec_fn(is_32, true) {
                set_attr(interp, &self_val, "decoder", f)?;
            }
        } else if consumed >= if is_32 { 4 } else { 2 } {
            let label = if is_32 { "UTF-32" } else { "UTF-16" };
            return Err(PyError::named(
                "UnicodeError",
                format!("{label} stream does not start with BOM"),
            ));
        }
        Ok(Value::tuple(vec![
            Value::string(text),
            Value::int(consumed as i64),
        ]))
    } else {
        let self_errors = interp.get_attr(&self_val, "errors")?;
        call_pos(interp, decoder, &[input, self_errors, final_val])
    }
}

pub(super) fn utf_n_inc_dec_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    set_attr(interp, &self_val, "buffer", Value::bytes(Vec::new()))?;
    set_attr(interp, &self_val, "decoder", Value::none())?;
    Ok(Value::none())
}

pub(super) fn utf_n_inc_dec_getstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    is_32: bool,
) -> Result<Value> {
    let s = sig("IncrementalDecoder.getstate", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let buf = interp.get_attr(&self_val, "buffer")?;
    let decoder = interp.get_attr(&self_val, "decoder")?;
    if decoder.is_none() {
        return Ok(Value::tuple(vec![buf, Value::int(2)]));
    }
    let be_fn = utf_n_dec_fn(is_32, true);
    let is_be_dec = be_fn.is_some_and(|f| decoder.is_identical_to(&f));
    let addstate = i64::from(is_big_endian_host() != is_be_dec);
    Ok(Value::tuple(vec![buf, Value::int(addstate)]))
}

pub(super) fn utf_n_inc_dec_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    is_32: bool,
) -> Result<Value> {
    let s = sig("IncrementalDecoder.setstate", &["self", "state"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let state = b.take(1).unwrap();
    let (buf, add_val) = unpack_pair(interp, &state)?;
    set_attr(interp, &self_val, "buffer", buf)?;
    let add = extract_int(&add_val).unwrap_or(2);
    let host_be = is_big_endian_host();
    let dec = if add == 0 {
        utf_n_dec_fn(is_32, host_be).unwrap_or_else(Value::none)
    } else if add == 1 {
        utf_n_dec_fn(is_32, !host_be).unwrap_or_else(Value::none)
    } else {
        Value::none()
    };
    set_attr(interp, &self_val, "decoder", dec)?;
    Ok(Value::none())
}

pub(super) fn utf_n_sw_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig(
        "StreamWriter.__init__",
        &["self", "stream", "errors"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let stream = b.take(1).unwrap();
    let errors = b.take_or(2, || Value::string("strict"));
    set_attr(interp, &self_val, "stream", stream)?;
    set_attr(interp, &self_val, "errors", errors)?;
    set_attr(interp, &self_val, "encoder", Value::none())?;
    Ok(Value::none())
}

pub(super) fn utf_n_sw_reset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let s = sig("StreamWriter.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    set_attr(interp, &b.take(0).unwrap(), "encoder", Value::none())?;
    Ok(Value::none())
}

pub(super) fn utf_n_sw_encode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    is_32: bool,
) -> Result<Value> {
    let s = sig("StreamWriter.encode", &["self", "input", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors_val = b.take_or(2, || Value::string("strict"));
    let encoder = interp.get_attr(&self_val, "encoder")?;
    if encoder.is_none() {
        let errors = check_errors_arg(Some(errors_val))?;
        let res = if is_32 {
            utf_32_encode_impl(interp, &input, &errors, 0, "utf-32", "utf_32_encode")?
        } else {
            utf_16_encode_impl(interp, &input, &errors, 0, "utf-16", "utf_16_encode")?
        };
        if let Some(enc_fn) = utf_n_native_enc_fn(is_32) {
            set_attr(interp, &self_val, "encoder", enc_fn)?;
        }
        Ok(res)
    } else {
        call_pos(interp, encoder, &[input, errors_val])
    }
}

pub(super) fn utf_n_sr_reset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    utf8_sig_sr_reset(interp, args)
}

pub(super) fn utf_n_sr_decode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    is_32: bool,
) -> Result<Value> {
    let s = sig("StreamReader.decode", &["self", "input", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors = check_errors_arg(b.take(2))?;
    let raw = extract_bytes_like(interp, &input)?;
    let (text, consumed, byteorder) = if is_32 {
        utf_32_ex_decode_raw(interp, &raw, &errors, 0, false)?
    } else {
        utf_16_ex_decode_raw(interp, &raw, &errors, 0, false)?
    };
    if byteorder == -1 {
        if let Some(f) = utf_n_dec_fn(is_32, false) {
            set_attr(interp, &self_val, "decode", f)?;
        }
    } else if byteorder == 1 {
        if let Some(f) = utf_n_dec_fn(is_32, true) {
            set_attr(interp, &self_val, "decode", f)?;
        }
    } else if consumed >= if is_32 { 4 } else { 2 } {
        let label = if is_32 { "UTF-32" } else { "UTF-16" };
        return Err(PyError::named(
            "UnicodeError",
            format!("{label} stream does not start with BOM"),
        ));
    }
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int(consumed as i64),
    ]))
}

// ── Zlib & BZ2 stateful incremental classes ──────────────────────────────────

pub(super) fn zlib_inc_enc_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.__init__", &["self", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors_val = b.take_or(1, || Value::string("strict"));
    let errors = check_errors_arg(Some(errors_val.clone()))?;
    if errors != "strict" {
        return Err(value_error(format!(
            "unsupported error handling '{errors}'"
        )));
    }
    let zlib = interp.load_module("zlib")?;
    let compressobj_fn = interp.get_attr(&zlib, "compressobj")?;
    let comp = call_pos(interp, compressobj_fn, &[])?;
    set_attr(interp, &self_val, "errors", errors_val)?;
    set_attr(interp, &self_val, "buffer", Value::string(""))?;
    set_attr(interp, &self_val, "compressobj", comp)?;
    Ok(Value::none())
}

pub(super) fn zlib_inc_enc_encode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "IncrementalEncoder.encode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let final_val = b.take_or(2, || Value::bool_(false));
    let raw = Value::bytes(extract_bytes_like(interp, &input)?);
    let comp = interp.get_attr(&self_val, "compressobj")?;
    let c = call_method(interp, &comp, "compress", &[raw])?;
    if interp.truthy_value(&final_val)? {
        let f = call_method(interp, &comp, "flush", &[])?;
        interp.eval_binary(c, BinaryOp::Add, f)
    } else {
        Ok(c)
    }
}

pub(super) fn zlib_inc_enc_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let zlib = interp.load_module("zlib")?;
    let compressobj_fn = interp.get_attr(&zlib, "compressobj")?;
    let comp = call_pos(interp, compressobj_fn, &[])?;
    set_attr(interp, &self_val, "compressobj", comp)?;
    Ok(Value::none())
}

pub(super) fn zlib_inc_dec_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.__init__", &["self", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors_val = b.take_or(1, || Value::string("strict"));
    let errors = check_errors_arg(Some(errors_val.clone()))?;
    if errors != "strict" {
        return Err(value_error(format!(
            "unsupported error handling '{errors}'"
        )));
    }
    let zlib = interp.load_module("zlib")?;
    let decompressobj_fn = interp.get_attr(&zlib, "decompressobj")?;
    let decomp = call_pos(interp, decompressobj_fn, &[])?;
    set_attr(interp, &self_val, "errors", errors_val)?;
    set_attr(interp, &self_val, "decompressobj", decomp)?;
    Ok(Value::none())
}

pub(super) fn zlib_inc_dec_decode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "IncrementalDecoder.decode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let final_val = b.take_or(2, || Value::bool_(false));
    let raw = Value::bytes(extract_bytes_like(interp, &input)?);
    let decomp = interp.get_attr(&self_val, "decompressobj")?;
    let c = call_method(interp, &decomp, "decompress", &[raw])?;
    if interp.truthy_value(&final_val)? {
        let f = call_method(interp, &decomp, "flush", &[])?;
        interp.eval_binary(c, BinaryOp::Add, f)
    } else {
        Ok(c)
    }
}

pub(super) fn zlib_inc_dec_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let zlib = interp.load_module("zlib")?;
    let decompressobj_fn = interp.get_attr(&zlib, "decompressobj")?;
    let decomp = call_pos(interp, decompressobj_fn, &[])?;
    set_attr(interp, &self_val, "decompressobj", decomp)?;
    Ok(Value::none())
}

pub(super) fn bz2_inc_enc_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.__init__", &["self", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors_val = b.take_or(1, || Value::string("strict"));
    let errors = check_errors_arg(Some(errors_val.clone()))?;
    if errors != "strict" {
        return Err(value_error(format!(
            "unsupported error handling '{errors}'"
        )));
    }
    let bz2 = interp.load_module("bz2")?;
    let comp_cls = interp.get_attr(&bz2, "BZ2Compressor")?;
    let comp = call_pos(interp, comp_cls, &[])?;
    set_attr(interp, &self_val, "errors", errors_val)?;
    set_attr(interp, &self_val, "buffer", Value::string(""))?;
    set_attr(interp, &self_val, "compressobj", comp)?;
    Ok(Value::none())
}

pub(super) fn bz2_inc_enc_encode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    zlib_inc_enc_encode(interp, args)
}

pub(super) fn bz2_inc_enc_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalEncoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let bz2 = interp.load_module("bz2")?;
    let comp_cls = interp.get_attr(&bz2, "BZ2Compressor")?;
    let comp = call_pos(interp, comp_cls, &[])?;
    set_attr(interp, &self_val, "compressobj", comp)?;
    Ok(Value::none())
}

pub(super) fn bz2_inc_dec_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.__init__", &["self", "errors"], 1, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let errors_val = b.take_or(1, || Value::string("strict"));
    let errors = check_errors_arg(Some(errors_val.clone()))?;
    if errors != "strict" {
        return Err(value_error(format!(
            "unsupported error handling '{errors}'"
        )));
    }
    let bz2 = interp.load_module("bz2")?;
    let decomp_cls = interp.get_attr(&bz2, "BZ2Decompressor")?;
    let decomp = call_pos(interp, decomp_cls, &[])?;
    set_attr(interp, &self_val, "errors", errors_val)?;
    set_attr(interp, &self_val, "decompressobj", decomp)?;
    Ok(Value::none())
}

pub(super) fn bz2_inc_dec_decode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig(
        "IncrementalDecoder.decode",
        &["self", "input", "final"],
        1,
        &[],
    );
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let raw = Value::bytes(extract_bytes_like(interp, &input)?);
    let decomp = interp.get_attr(&self_val, "decompressobj")?;
    match call_method(interp, &decomp, "decompress", &[raw]) {
        Ok(v) => Ok(v),
        Err(e) if e.class_name_is("EOFError") => Ok(Value::bytes(Vec::new())),
        Err(e) => Err(e),
    }
}

pub(super) fn bz2_inc_dec_reset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let s = sig("IncrementalDecoder.reset", &["self"], 0, &[]);
    let mut b = bind(&s, args)?;
    let self_val = b.take(0).unwrap();
    let bz2 = interp.load_module("bz2")?;
    let decomp_cls = interp.get_attr(&bz2, "BZ2Decompressor")?;
    let decomp = call_pos(interp, decomp_cls, &[])?;
    set_attr(interp, &self_val, "decompressobj", decomp)?;
    Ok(Value::none())
}
