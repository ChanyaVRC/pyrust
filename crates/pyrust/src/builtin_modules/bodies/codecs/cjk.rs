//! CJK multibyte codecs (`shift_jis`, `cp932`, `euc_jp`, `gbk`, `gb2312`,
//! `gb18030`, `big5`, `cp950`, `euc_kr`, `cp949`) as seen through the `codecs`
//! registry, issue #3789.
//!
//! CPython implements each of these in `_codecs_jp` / `_codecs_cn` /
//! `_codecs_tw` / `_codecs_kr` behind the `_multibytecodec` driver, and the
//! generated `encodings.<codec>` modules subclass its
//! `MultibyteIncrementalDecoder` / `MultibyteStreamReader`.  Here the mapping
//! tables are compiled in (see `pyrust_builtins::cjk`) and the `CodecInfo`
//! objects are built on first lookup, so `import codecs` pays nothing.  The
//! functions below are the registry-aware variants: they run any registered
//! error handler, including custom ones, with the exact error spans of
//! `multibytecodec.c` (one character per encode error, one byte per decode
//! error, the whole tail for a truncated sequence).

use pyrust_builtins::cjk::{
    REASON_ILLEGAL, REASON_INCOMPLETE, Step, decode_step, encode_char, name, push_cp,
};
use pyrust_core::cesu8_codepoints;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::errors::{invoke_decode_error, invoke_encode_error_msg};
use super::registry::{build_codec_info, make_subclass};
use super::single_byte::{bind_codec_args, codec_index};
use super::support::{
    CjkSupport, ClassRc, StatelessCodecKind, call_method, call_method_kw, call_pos,
    check_errors_arg, extract_bytes_like, extract_int, extract_str, make_unicode_decode_error,
    make_unicode_encode_error, set_attr, staticmethod_wrap, with_state, with_state_mut,
};
use crate::interpreter::value_type_name_str;

/// The `TypeError` text `multibytecodec.c` uses for an invalid encode-handler result.
const HANDLER_MSG: &str = "encoding error handler must return (str, int) tuple";

/// Index of the codec named by an already normalized encoding name.
pub(super) fn find(normalized: &str) -> Option<usize> {
    pyrust_builtins::cjk::find_normalized(normalized)
}

/// `Codec.encode` of CJK codec `idx`: `(bytes, len(input))`.
pub(super) fn cjk_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    idx: usize,
) -> Result<Value> {
    // `MultibyteCodec.encode` runs `str()` on anything that is not a `str`.
    let s = match extract_str(input) {
        Some(s) => s,
        None => interp.render_value_as_str(input)?,
    };
    if s.is_ascii() {
        let n = s.len();
        return Ok(Value::tuple(vec![
            Value::bytes(s.into_bytes()),
            Value::int(n as i64),
        ]));
    }
    let cps: Vec<u32> = cesu8_codepoints(&s).collect();
    let n = cps.len();
    let (bytes, _) = encode_cps(interp, &s, &cps, errors, idx)?;
    Ok(Value::tuple(vec![
        Value::bytes(bytes),
        Value::int(n as i64),
    ]))
}

fn encode_cps(
    interp: &mut Interpreter,
    s: &str,
    cps: &[u32],
    errors: &str,
    idx: usize,
) -> Result<(Vec<u8>, usize)> {
    let n = cps.len();
    let mut out = Vec::with_capacity(n * 2);
    let mut i = 0;
    while i < n {
        if encode_char(idx, cps[i], &mut out) {
            i += 1;
            continue;
        }
        let exc = make_unicode_encode_error(name(idx), s, i, i + 1, REASON_ILLEGAL)?;
        let (rep, next_i) =
            invoke_encode_error_msg(interp, errors, exc, n, Some(HANDLER_MSG), |_, sub| {
                // The replacement is encoded strictly with this codec; a character
                // it cannot encode raises on the replacement string.
                let mut sub_out = Vec::new();
                for (k, cp) in cesu8_codepoints(sub).enumerate() {
                    if !encode_char(idx, cp, &mut sub_out) {
                        return Err(PyError::raised(make_unicode_encode_error(
                            name(idx),
                            sub,
                            k,
                            k + 1,
                            REASON_ILLEGAL,
                        )?));
                    }
                }
                Ok(sub_out)
            })?;
        out.extend_from_slice(&rep);
        i = next_i;
    }
    Ok((out, n))
}

/// Decode `raw` with CJK codec `idx`.  Returns the text and the number of bytes
/// consumed; with `final == false` an incomplete tail is left unconsumed.
pub(super) fn cjk_decode_bytes(
    interp: &mut Interpreter,
    raw: &[u8],
    errors: &str,
    idx: usize,
    final_flag: bool,
) -> Result<(String, usize)> {
    let n = raw.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        let (start, end, reason) = match decode_step(idx, &raw[i..]) {
            Step::Char(cp, used) => {
                push_cp(&mut out, cp);
                i += used;
                continue;
            }
            Step::Illegal(used) => (i, i + used, REASON_ILLEGAL),
            Step::TooFew => {
                if !final_flag {
                    break;
                }
                (i, n, REASON_INCOMPLETE)
            }
        };
        let exc = make_unicode_decode_error(name(idx), raw, start, end, reason)?;
        let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
        out.push_str(&rep);
        i = next_i;
    }
    Ok((out, i))
}

/// `Codec.decode` of CJK codec `idx`: `(str, len(input))`.
pub(super) fn cjk_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    idx: usize,
    final_flag: bool,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let (text, consumed) = cjk_decode_bytes(interp, &raw, errors, idx, final_flag)?;
    let consumed = if final_flag { raw.len() } else { consumed };
    Ok(Value::tuple(vec![
        Value::string(text),
        Value::int(consumed as i64),
    ]))
}

// ── Python-visible bound methods ─────────────────────────────────────────────

/// `_CjkCodec.encode(self, input, errors='strict')`.
pub(super) fn codec_encode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, input, errors) = bind_codec_args("encode", args)?;
    let idx = codec_index(interp, &self_val)?;
    let errors = check_errors_arg(errors)?;
    cjk_encode_impl(interp, &input, &errors, idx)
}

/// `_CjkCodec.decode(self, input, errors='strict')`.
pub(super) fn codec_decode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, input, errors) = bind_codec_args("decode", args)?;
    let idx = codec_index(interp, &self_val)?;
    let errors = check_errors_arg(errors)?;
    cjk_decode_impl(interp, &input, &errors, idx, true)
}

/// `IncrementalDecoder._buffer_decode(self, input, errors, final=False)`.
pub(super) fn inc_buffer_decode(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    use crate::builtin_modules::json::args::{Sig, bind};
    let sig = Sig {
        qualname: "IncrementalDecoder._buffer_decode",
        params: &["self", "input", "errors", "final"],
        defaults: 1,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind(&sig, args)?;
    let self_val = b.take(0).unwrap();
    let input = b.take(1).unwrap();
    let errors = check_errors_arg(b.take(2))?;
    let final_flag = match b.take(3) {
        Some(v) => interp.truthy_value(&v)?,
        None => false,
    };
    let idx = codec_index(interp, &self_val)?;
    cjk_decode_impl(interp, &input, &errors, idx, final_flag)
}

// ── `MultibyteStreamReader` ─────────────────────────────────────────────────

fn size_arg(value: Option<Value>) -> Result<i64> {
    match value {
        None => Ok(-1),
        Some(v) if v.is_none() => Ok(-1),
        Some(v) => extract_int(&v)
            .ok_or_else(|| PyError::named("TypeError", "arg 1 must be an integer".to_string())),
    }
}

fn bind_reader_args(name: &'static str, args: &[ExpandedCallArg]) -> Result<(Value, i64)> {
    use crate::builtin_modules::json::args::{Sig, bind};
    let sig = Sig {
        qualname: name,
        params: &["self", "size"],
        defaults: 1,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind(&sig, args)?;
    let self_val = b.take(0).unwrap();
    Ok((self_val, size_arg(b.take(1))?))
}

/// `mbstreamreader_iread`: read from the stream, decode what is complete and
/// keep an incomplete trailing sequence (in `bytebuffer`) for the next call.
fn stream_iread(
    interp: &mut Interpreter,
    self_val: &Value,
    method: &str,
    mut sizehint: i64,
) -> Result<Value> {
    if sizehint == 0 {
        return Ok(Value::string(""));
    }
    let idx = codec_index(interp, self_val)?;
    let errors_val = interp.get_attr(self_val, "errors")?;
    let errors = check_errors_arg(Some(errors_val))?;
    let stream = interp.get_attr(self_val, "stream")?;
    let mut out = String::new();
    loop {
        let cres = if sizehint < 0 {
            call_method(interp, &stream, method, &[])?
        } else {
            call_method(interp, &stream, method, &[Value::int(sizehint)])?
        };
        let ValueKind::Bytes(chunk) = cres.kind() else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "stream function returned a non-bytes object ({})",
                    value_type_name_str(&cres)
                ),
            ));
        };
        let end_of_file = chunk.is_empty();
        let pending = interp.get_attr(self_val, "bytebuffer")?;
        let mut data = extract_bytes_like(interp, &pending)?;
        data.extend_from_slice(chunk);
        set_attr(interp, self_val, "bytebuffer", Value::bytes(Vec::new()))?;
        let rsize = data.len();
        let mut pos = 0;
        if rsize > 0 {
            let (text, consumed) = cjk_decode_bytes(interp, &data, &errors, idx, false)?;
            out.push_str(&text);
            pos = consumed;
        }
        if (end_of_file || sizehint < 0) && pos < rsize {
            let exc = make_unicode_decode_error(name(idx), &data, pos, rsize, REASON_INCOMPLETE)?;
            let (rep, next_i) = invoke_decode_error(interp, &errors, exc, rsize)?;
            out.push_str(&rep);
            pos = next_i;
        }
        if pos < rsize {
            set_attr(
                interp,
                self_val,
                "bytebuffer",
                Value::bytes(data[pos..].to_vec()),
            )?;
        }
        if sizehint < 0 || !out.is_empty() || rsize == 0 {
            break;
        }
        sizehint = 1; // read one more byte and retry
    }
    Ok(Value::string(out))
}

/// `MultibyteStreamReader.read(size=None)`.
pub(super) fn stream_reader_read(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, size) = bind_reader_args("StreamReader.read", args)?;
    stream_iread(interp, &self_val, "read", size)
}

/// `MultibyteStreamReader.readline(size=None)`.
pub(super) fn stream_reader_readline(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, size) = bind_reader_args("StreamReader.readline", args)?;
    stream_iread(interp, &self_val, "readline", size)
}

/// `MultibyteStreamReader.readlines(sizehint=None)`.
pub(super) fn stream_reader_readlines(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, size) = bind_reader_args("StreamReader.readlines", args)?;
    let text = stream_iread(interp, &self_val, "read", size)?;
    call_method_kw(
        interp,
        &text,
        "splitlines",
        &[],
        &[("keepends", Value::bool_(true))],
    )
}

// ── Lazy `CodecInfo` construction ────────────────────────────────────────────

/// The shared `CodecInfo` for built-in CJK codec `idx`.
pub(super) fn codec_info_for(interp: &mut Interpreter, idx: usize) -> Result<Value> {
    if let Some(info) = with_state(|st| st.cjk_infos.get(&idx).cloned()) {
        return Ok(info);
    }
    let support: CjkSupport = with_state(|st| st.cjk.clone())
        .ok_or_else(|| PyError::runtime("codecs: CJK support missing".into()))?;

    let codec_obj = call_pos(
        interp,
        Value::py_class(ClassRc::clone(&support.codec_class)),
        &[],
    )?;
    set_attr(interp, &codec_obj, "_index", Value::int(idx as i64))?;
    let encode = interp.get_attr(&codec_obj, "encode")?;
    let decode = interp.get_attr(&codec_obj, "decode")?;

    let kind = StatelessCodecKind::Cjk(idx as u8);
    let inc_enc = make_subclass(
        "IncrementalEncoder",
        &support.stateless_enc_base,
        Vec::new(),
    );
    with_state_mut(|st| {
        st.stateless_inc_encoders
            .insert(std::rc::Rc::as_ptr(&inc_enc) as usize, kind);
    });
    let index = Value::int(idx as i64);
    let inc_dec = make_subclass(
        "IncrementalDecoder",
        &support.inc_dec_base,
        vec![("_index", index.clone())],
    );
    let sr = make_subclass("StreamReader", &support.sr_base, vec![("_index", index)]);
    let enc_sm = staticmethod_wrap(interp, encode.clone())?;
    let sw = make_subclass("StreamWriter", &support.sw_base, vec![("encode", enc_sm)]);

    let ci_cls = with_state(|st| st.codec_info_class.clone())
        .ok_or_else(|| PyError::runtime("codecs: CodecInfo missing".into()))?;
    let info = build_codec_info(
        interp,
        &ci_cls,
        name(idx),
        encode,
        decode,
        Value::py_class(inc_enc),
        Value::py_class(inc_dec),
        Value::py_class(sr),
        Value::py_class(sw),
        true,
    )?;
    with_state_mut(|st| {
        st.cjk_infos.insert(idx, info.clone());
    });
    Ok(info)
}
