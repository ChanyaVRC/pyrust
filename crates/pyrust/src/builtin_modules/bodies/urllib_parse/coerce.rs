//! The `str` / `bytes` argument coercion of `Lib/urllib/parse.py`:
//! `_noop`, `_encode_result`, `_decode_args` and `_coerce_args`, plus the
//! `str.encode` / `bytes.decode` calls the source makes.

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::results;
use super::support::{
    bind_args, bytes_like_of, generation, is_str, method, sig, text_of, truthy, type_error,
    var_positional,
};

/// `_implicit_encoding` / `_implicit_errors`.
pub(super) const IMPLICIT_ENCODING: &str = "ascii";
pub(super) const IMPLICIT_ERRORS: &str = "strict";

const NOOP: crate::builtin_modules::json::args::Sig = sig("_noop", &["obj"], 0);
const ENCODE_RESULT: crate::builtin_modules::json::args::Sig =
    sig("_encode_result", &["obj", "encoding", "errors"], 2);
const DECODE_ARGS: crate::builtin_modules::json::args::Sig =
    sig("_decode_args", &["args", "encoding", "errors"], 2);

/// `value.encode(encoding, errors)`, natively for an exact `str`.
pub(super) fn encode(
    interp: &mut Interpreter,
    value: &Value,
    encoding: &Value,
    errors: &Value,
) -> Result<Value> {
    if let (Some(text), Some(enc), Some(err)) = (value.as_str(), text_of(encoding), text_of(errors))
    {
        return pyrust_builtins::string::encode_str_to_bytes(text, &enc, &err);
    }
    method(interp, value, "encode", &[encoding.clone(), errors.clone()])
}

/// `text.encode(encoding, errors)` for Rust text.
pub(super) fn encode_text(text: &str, encoding: &str, errors: &str) -> Result<Value> {
    pyrust_builtins::string::encode_str_to_bytes(text, encoding, errors)
}

/// `value.decode(encoding, errors)`, natively for an exact `bytes`.
pub(super) fn decode(
    interp: &mut Interpreter,
    value: &Value,
    encoding: &Value,
    errors: &Value,
) -> Result<Value> {
    // Exact `bytes` / `bytearray` only: a subclass may override `decode`.
    let exact = !matches!(value.kind(), crate::value::ValueKind::PyInstance(_));
    if let (true, Some(data)) = (exact, bytes_like_of(value)) {
        let enc =
            text_of(encoding).ok_or_else(|| codec_arg_error("decode", "encoding", encoding))?;
        let err = text_of(errors).ok_or_else(|| codec_arg_error("decode", "errors", errors))?;
        return pyrust_builtins::bytes::decode_bytes(&data, &enc, &err);
    }
    method(interp, value, "decode", &[encoding.clone(), errors.clone()])
}

/// `TypeError: decode() argument 'encoding' must be str, not <type>`.
fn codec_arg_error(method: &str, param: &str, value: &Value) -> PyError {
    let shown = if value.is_none() {
        "None".to_string()
    } else {
        super::support::type_name(value)
    };
    type_error(format!(
        "{method}() argument '{param}' must be str, not {shown}"
    ))
}

/// `data.decode(encoding, errors)` for Rust bytes.
pub(super) fn decode_data(data: &[u8], encoding: &str, errors: &str) -> Result<Value> {
    pyrust_builtins::bytes::decode_bytes(data, encoding, errors)
}

/// The outcome of `_coerce_args(*args)`: the (possibly decoded) arguments
/// and whether the result must be encoded back (`_encode_result`).
pub(super) struct Coerced {
    pub(super) args: Vec<Value>,
    pub(super) encode_result: bool,
}

/// `_coerce_args(*args)`.
pub(super) fn coerce_args(interp: &mut Interpreter, args: &[Value]) -> Result<Coerced> {
    let Some(first) = args.first() else {
        return Err(PyError::named("IndexError", "tuple index out of range"));
    };
    let str_input = is_str(first);
    for arg in &args[1..] {
        if truthy(interp, arg)? && is_str(arg) != str_input {
            return Err(type_error("Cannot mix str and non-str arguments"));
        }
    }
    if str_input {
        return Ok(Coerced {
            args: args.to_vec(),
            encode_result: false,
        });
    }
    Ok(Coerced {
        args: decode_args(interp, args)?,
        encode_result: true,
    })
}

/// `_decode_args(args)` with the implicit encoding.
fn decode_args(interp: &mut Interpreter, args: &[Value]) -> Result<Vec<Value>> {
    let encoding = Value::string(IMPLICIT_ENCODING);
    let errors = Value::string(IMPLICIT_ERRORS);
    decode_args_with(interp, args, &encoding, &errors)
}

/// `tuple(x.decode(encoding, errors) if x else '' for x in args)`.
fn decode_args_with(
    interp: &mut Interpreter,
    args: &[Value],
    encoding: &Value,
    errors: &Value,
) -> Result<Vec<Value>> {
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        if truthy(interp, arg)? {
            out.push(decode(interp, arg, encoding, errors)?);
        } else {
            out.push(Value::string(""));
        }
    }
    Ok(out)
}

/// `_coerce_result(obj)`: `obj` itself, or `_encode_result(obj)`.
pub(super) fn coerce_result(
    interp: &mut Interpreter,
    encode_result: bool,
    obj: Value,
) -> Result<Value> {
    if !encode_result {
        return Ok(obj);
    }
    encode_result_value(
        interp,
        &obj,
        &Value::string(IMPLICIT_ENCODING),
        &Value::string(IMPLICIT_ERRORS),
    )
}

/// `_encode_result(obj, encoding, errors)`: `obj.encode(encoding, errors)`.
fn encode_result_value(
    interp: &mut Interpreter,
    obj: &Value,
    encoding: &Value,
    errors: &Value,
) -> Result<Value> {
    if obj.as_str().is_some() {
        return encode(interp, obj, encoding, errors);
    }
    if let Some(encoded) = results::encode_own(interp, obj, encoding, errors)? {
        return Ok(encoded);
    }
    method(interp, obj, "encode", &[encoding.clone(), errors.clone()])
}

// ---------------------------------------------------------------------------
// Python entry points
// ---------------------------------------------------------------------------

/// `_noop(obj)`.
pub(super) fn noop_entry(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&NOOP, args)?;
    Ok(b.take_or_none(0))
}

/// `_encode_result(obj, encoding='ascii', errors='strict')`.
pub(super) fn encode_result_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&ENCODE_RESULT, args)?;
    let obj = b.take_or_none(0);
    let encoding = b.take_or(1, || Value::string(IMPLICIT_ENCODING));
    let errors = b.take_or(2, || Value::string(IMPLICIT_ERRORS));
    encode_result_value(interp, &obj, &encoding, &errors)
}

/// `_decode_args(args, encoding='ascii', errors='strict')`.
pub(super) fn decode_args_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&DECODE_ARGS, args)?;
    let items = b.take_or_none(0);
    let encoding = b.take_or(1, || Value::string(IMPLICIT_ENCODING));
    let errors = b.take_or(2, || Value::string(IMPLICIT_ERRORS));
    let items = interp.collect_iterable(&items)?;
    Ok(Value::tuple(decode_args_with(
        interp, &items, &encoding, &errors,
    )?))
}

/// `_coerce_args(*args)`.
pub(super) fn coerce_args_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let args = var_positional("_coerce_args", args)?;
    let coerced = coerce_args(interp, &args)?;
    let module = generation()?.module.clone();
    let name = if coerced.encode_result {
        "_encode_result"
    } else {
        "_noop"
    };
    let helper = module.borrow().get_attr_value(name);
    let helper = helper
        .ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))?;
    let mut items = coerced.args;
    items.push(helper);
    Ok(Value::tuple(items))
}
