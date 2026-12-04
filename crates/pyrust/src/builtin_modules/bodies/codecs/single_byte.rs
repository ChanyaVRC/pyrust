//! Single-byte charmap codecs (`cp437`, `iso8859-2`, `koi8-r`, `cp037`, ...) as
//! seen through the `codecs` registry.
//!
//! CPython implements each of these in a generated `encodings.<codec>` module
//! whose `Codec` calls `codecs.charmap_encode` / `codecs.charmap_decode` with the
//! module's `decoding_table` / `encoding_table`.  Here the 256-entry decoding
//! tables (extracted from CPython 3.12.3, see `pyrust_builtins::single_byte`) are
//! compiled in and the `CodecInfo` objects are built on first lookup, so
//! `import codecs` pays nothing.  The functions below are the registry-aware
//! variants: they run any registered error handler, including custom ones.

use pyrust_builtins::single_byte::{CODECS, UNDEFINED, encode_cp, find_normalized};
use pyrust_core::cesu8_codepoints;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::errors::{invoke_decode_error, invoke_encode_error};
use super::registry::{build_codec_info, make_subclass};
use super::support::{
    ClassRc, SingleByteSupport, StatelessCodecKind, call_pos, check_errors_arg, extract_bytes_like,
    make_unicode_decode_error, make_unicode_encode_error, require_str, set_attr, staticmethod_wrap,
    with_state, with_state_mut,
};

/// Index of the code page named by an already normalized encoding name.
pub(super) fn find(normalized: &str) -> Option<usize> {
    find_normalized(normalized)
}

/// `codecs.charmap_encode(input, errors, encoding_table)` for a built-in code page.
pub(super) fn single_byte_encode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    idx: usize,
) -> Result<Value> {
    let s = require_str(input, "charmap_encode")?;
    if s.is_ascii() && pyrust_builtins::single_byte::is_ascii_compatible(idx) {
        let n = s.len();
        return Ok(Value::tuple(vec![
            Value::bytes(s.into_bytes()),
            Value::int(n as i64),
        ]));
    }
    let cps: Vec<u32> = cesu8_codepoints(&s).collect();
    let n = cps.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        if let Some(b) = encode_cp(idx, cps[i]) {
            out.push(b);
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < n && encode_cp(idx, cps[j]).is_none() {
            j += 1;
        }
        let exc = make_unicode_encode_error("charmap", &s, i, j, "character maps to <undefined>")?;
        let (rep, next_i) = invoke_encode_error(interp, errors, exc, n, |_, sub| {
            let mut sub_out = Vec::new();
            for sub_cp in cesu8_codepoints(sub) {
                match encode_cp(idx, sub_cp) {
                    Some(b) => sub_out.push(b),
                    // A replacement the code page cannot encode re-raises the
                    // original error for the whole run.
                    None => {
                        return Err(PyError::raised(make_unicode_encode_error(
                            "charmap",
                            &s,
                            i,
                            j,
                            "character maps to <undefined>",
                        )?));
                    }
                }
            }
            Ok(sub_out)
        })?;
        out.extend_from_slice(&rep);
        i = next_i;
    }
    Ok(Value::tuple(vec![Value::bytes(out), Value::int(n as i64)]))
}

/// `codecs.charmap_decode(input, errors, decoding_table)` for a built-in code page.
pub(super) fn single_byte_decode_impl(
    interp: &mut Interpreter,
    input: &Value,
    errors: &str,
    idx: usize,
) -> Result<Value> {
    let raw = extract_bytes_like(interp, input)?;
    let table = CODECS[idx].table;
    let n = raw.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        let cp = table[usize::from(raw[i])];
        if cp != UNDEFINED
            && let Some(ch) = char::from_u32(u32::from(cp))
        {
            out.push(ch);
            i += 1;
            continue;
        }
        let exc =
            make_unicode_decode_error("charmap", &raw, i, i + 1, "character maps to <undefined>")?;
        let (rep, next_i) = invoke_decode_error(interp, errors, exc, n)?;
        out.push_str(&rep);
        i = next_i;
    }
    Ok(Value::tuple(vec![Value::string(out), Value::int(n as i64)]))
}

// ── Python-visible bound methods ─────────────────────────────────────────────

pub(super) fn codec_index(interp: &mut Interpreter, self_val: &Value) -> Result<usize> {
    let v = interp.get_attr(self_val, "_index")?;
    Ok(usize::try_from(v.as_int().unwrap_or(0)).unwrap_or(0))
}

/// `_SingleByteCodec.encode(self, input, errors='strict')`.
pub(super) fn codec_encode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, input, errors) = bind_codec_args("encode", args)?;
    let idx = codec_index(interp, &self_val)?;
    let errors = check_errors_arg(errors)?;
    single_byte_encode_impl(interp, &input, &errors, idx)
}

/// `_SingleByteCodec.decode(self, input, errors='strict')`.
pub(super) fn codec_decode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, input, errors) = bind_codec_args("decode", args)?;
    let idx = codec_index(interp, &self_val)?;
    let errors = check_errors_arg(errors)?;
    single_byte_decode_impl(interp, &input, &errors, idx)
}

pub(super) fn bind_codec_args(
    name: &'static str,
    args: &[ExpandedCallArg],
) -> Result<(Value, Value, Option<Value>)> {
    use crate::builtin_modules::json::args::{Sig, bind};
    let sig = Sig {
        qualname: if name == "encode" {
            "Codec.encode"
        } else {
            "Codec.decode"
        },
        params: &["self", "input", "errors"],
        defaults: 1,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind(&sig, args)?;
    Ok((b.take(0).unwrap(), b.take(1).unwrap(), b.take(2)))
}

// ── Lazy `CodecInfo` construction ────────────────────────────────────────────

/// The shared `CodecInfo` for built-in single-byte code page `idx`.
pub(super) fn codec_info_for(interp: &mut Interpreter, idx: usize) -> Result<Value> {
    if let Some(info) = with_state(|st| st.single_byte_infos.get(&idx).cloned()) {
        return Ok(info);
    }
    let support: SingleByteSupport = with_state(|st| st.single_byte.clone()).ok_or_else(|| {
        crate::error::PyError::runtime("codecs: single-byte support missing".into())
    })?;
    let entry = &CODECS[idx];

    let codec_obj = call_pos(
        interp,
        Value::py_class(ClassRc::clone(&support.codec_class)),
        &[],
    )?;
    set_attr(interp, &codec_obj, "_index", Value::int(idx as i64))?;
    let encode = interp.get_attr(&codec_obj, "encode")?;
    let decode = interp.get_attr(&codec_obj, "decode")?;

    let kind = StatelessCodecKind::SingleByte(idx as u8);
    let inc_enc = make_subclass(
        "IncrementalEncoder",
        &support.stateless_enc_base,
        Vec::new(),
    );
    let inc_dec = make_subclass(
        "IncrementalDecoder",
        &support.stateless_dec_base,
        Vec::new(),
    );
    with_state_mut(|st| {
        st.stateless_inc_encoders
            .insert(std::rc::Rc::as_ptr(&inc_enc) as usize, kind);
        st.stateless_inc_decoders
            .insert(std::rc::Rc::as_ptr(&inc_dec) as usize, kind);
    });

    let dec_sm = staticmethod_wrap(interp, decode.clone())?;
    let sr = make_subclass("StreamReader", &support.sr_base, vec![("decode", dec_sm)]);
    let enc_sm = staticmethod_wrap(interp, encode.clone())?;
    let sw = make_subclass("StreamWriter", &support.sw_base, vec![("encode", enc_sm)]);

    let ci_cls = with_state(|st| st.codec_info_class.clone())
        .ok_or_else(|| crate::error::PyError::runtime("codecs: CodecInfo missing".into()))?;
    let info = build_codec_info(
        interp,
        &ci_cls,
        entry.name,
        encode,
        decode,
        Value::py_class(inc_enc),
        Value::py_class(inc_dec),
        Value::py_class(sr),
        Value::py_class(sw),
        true,
    )?;
    with_state_mut(|st| {
        st.single_byte_infos.insert(idx, info.clone());
    });
    Ok(info)
}
