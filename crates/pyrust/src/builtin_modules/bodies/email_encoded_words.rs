// `email._encoded_words` module — 100% native-Rust Python 3.12.3 implementation (issue #3981).
//
// Routines for manipulating RFC 2047 / RFC 2231 encoded words:
// `decode_q`, `encode_q`, `decode_b`, `encode_b`, `len_q`, `len_b`,
// `decode`, `encode`, `_QByteMap`, `_q_byte_map`, `_q_byte_subber`,
// `_cte_decoders`, `_cte_encoders`, `_cte_encode_length`.
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/Lib/email/_encoded_words.py>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, PyErrorKind, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyDict, PyKey, PyModule, Value, ValueKind};

fn class_chain_has_name(cls: &Rc<RefCell<PyClass>>, target: &str) -> bool {
    let b = cls.borrow();
    if b.name == target || b.builtin_exception_name == Some(target) {
        return true;
    }
    if let Some(base) = &b.base
        && class_chain_has_name(base, target)
    {
        return true;
    }
    b.extra_bases
        .iter()
        .any(|eb| class_chain_has_name(eb, target))
}

fn is_binascii_error(err: &PyError) -> bool {
    if err.class_name_is("Error") {
        return true;
    }
    match err.kind() {
        PyErrorKind::Raised(exc) => match exc.kind() {
            ValueKind::PyInstance(inst) => class_chain_has_name(&inst.borrow().class, "Error"),
            ValueKind::PyClass(cls) => class_chain_has_name(cls, "Error"),
            _ => false,
        },
        PyErrorKind::Class(cls, _) => class_chain_has_name(cls, "Error"),
        _ => false,
    }
}

const MODULE_DOC: &str = " Routines for manipulating RFC2047 encoded words.\n\nThis is currently a package-private API, but will be considered for promotion\nto a public API if there is demand.\n\n";

const ALL: [&str; 8] = [
    "decode_q", "encode_q", "decode_b", "encode_b", "len_q", "len_b", "decode", "encode",
];

const SAFE_Q_BYTES: &[u8] = b"-!*+/abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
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

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    call_kw(interp, callee, args, &[])
}

fn call_method(interp: &mut Interpreter, obj: &Value, name: &str, args: &[Value]) -> Result<Value> {
    let m = interp.get_attr(obj, name)?;
    call_pos(interp, m, args)
}

fn py_repr_str(interp: &mut Interpreter, val: &Value) -> Result<String> {
    let r = call_pos(
        interp,
        Value::builtin_function("repr"),
        std::slice::from_ref(val),
    )?;
    Ok(r.as_str().unwrap_or("").to_string())
}

fn lookup_q_byte(interp: &mut Interpreter, qmap: &Value, byte_val: Value) -> Result<String> {
    let s_val = call_method(interp, qmap, "__getitem__", &[byte_val])?;
    s_val.as_str().map(str::to_string).ok_or_else(|| {
        PyError::named(
            "TypeError",
            "sequence item: expected str instance".to_string(),
        )
    })
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    let base64_mod = interp.load_module("base64")?;
    let binascii_mod = interp.load_module("binascii")?;
    let functools_mod = interp.load_module("functools")?;
    let string_mod = interp.load_module("string")?;
    let ascii_letters = interp.get_attr(&string_mod, "ascii_letters")?;
    let digits = interp.get_attr(&string_mod, "digits")?;
    let errors_mod = interp.load_module("email.errors")?;

    // Build `_q_byte_subber = functools.partial(re.compile(br'=([a-fA-F0-9]{2})').sub, _repl)`
    let compile_fn = interp.get_attr(&re_mod, "compile")?;
    let pat = call_pos(
        interp,
        compile_fn,
        &[Value::bytes(b"=([a-fA-F0-9]{2})".to_vec())],
    )?;
    let pat_sub = interp.get_attr(&pat, "sub")?;
    let partial_cls = interp.get_attr(&functools_mod, "partial")?;
    let repl_fn = module
        .borrow_mut()
        .attrs
        .shift_remove("_q_byte_subber_repl")
        .unwrap_or_else(|| Value::builtin_function("email._encoded_words._q_byte_subber_repl"));
    let q_byte_subber = call_pos(interp, partial_cls, &[pat_sub, repl_fn])?;

    // Instantiate `_q_byte_map = _QByteMap(); _q_byte_map[ord(' ')] = '_'`
    let qbm_cls = module
        .borrow()
        .attrs
        .get("_QByteMap")
        .cloned()
        .ok_or_else(|| PyError::runtime("_QByteMap missing".to_string()))?;
    let q_byte_map = call_pos(interp, qbm_cls, &[])?;
    call_method(
        interp,
        &q_byte_map,
        "__setitem__",
        &[Value::int(b' ' as i64), Value::string("_")],
    )?;

    let decode_q_fn = module.borrow().attrs.get("decode_q").cloned().unwrap();
    let decode_b_fn = module.borrow().attrs.get("decode_b").cloned().unwrap();
    let encode_q_fn = module.borrow().attrs.get("encode_q").cloned().unwrap();
    let encode_b_fn = module.borrow().attrs.get("encode_b").cloned().unwrap();
    let len_q_fn = module.borrow().attrs.get("len_q").cloned().unwrap();
    let len_b_fn = module.borrow().attrs.get("len_b").cloned().unwrap();

    let mut cte_decoders = PyDict::default();
    cte_decoders.insert(PyKey::str_from("q"), decode_q_fn);
    cte_decoders.insert(PyKey::str_from("b"), decode_b_fn);

    let mut cte_encoders = PyDict::default();
    cte_encoders.insert(PyKey::str_from("q"), encode_q_fn);
    cte_encoders.insert(PyKey::str_from("b"), encode_b_fn);

    let mut cte_encode_length = PyDict::default();
    cte_encode_length.insert(PyKey::str_from("q"), len_q_fn);
    cte_encode_length.insert(PyKey::str_from("b"), len_b_fn);

    let mut attrs = module.borrow_mut();
    attrs.insert_attr("re".to_string(), re_mod);
    attrs.insert_attr("base64".to_string(), base64_mod);
    attrs.insert_attr("binascii".to_string(), binascii_mod);
    attrs.insert_attr("functools".to_string(), functools_mod);
    attrs.insert_attr("ascii_letters".to_string(), ascii_letters);
    attrs.insert_attr("digits".to_string(), digits);
    attrs.insert_attr("errors".to_string(), errors_mod);
    attrs.insert_attr("_q_byte_subber".to_string(), q_byte_subber);
    attrs.insert_attr("_q_byte_map".to_string(), q_byte_map);
    attrs.insert_attr("_cte_decoders".to_string(), Value::dict(cte_decoders));
    attrs.insert_attr("_cte_encoders".to_string(), Value::dict(cte_encoders));
    attrs.insert_attr(
        "_cte_encode_length".to_string(),
        Value::dict(cte_encode_length),
    );
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(MODULE_DOC),
        "__package__" => Value::string("email"),
        "__all__" => Value::list(ALL.iter().map(|s| Value::string(*s)).collect()),
    }

    fn _q_byte_subber_repl(m: PyValue) -> Result<Value> {
        let g1 = call_method(_interp, &m.0, "group", &[Value::int(1)])?;
        let hex_str = call_method(_interp, &g1, "decode", &[])?;
        let bytes_cls = Value::py_class(
            crate::interpreter::primitive_class_by_name("bytes")
                .ok_or_else(|| PyError::runtime("bytes class not found".to_string()))?,
        );
        let fromhex = _interp.get_attr(&bytes_cls, "fromhex")?;
        call_pos(_interp, fromhex, &[hex_str])
    }

    class _QByteMap("dict") {
        constants {
            "safe" => Value::bytes(SAFE_Q_BYTES.to_vec()),
        }

        fn __missing__(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
        ) -> Result<Value> {
            let safe = _interp.get_attr(self_val.0, "safe")?;
            let in_safe = call_method(_interp, &safe, "__contains__", std::slice::from_ref(&key.0))?;
            let mapped = if _interp.truthy_value(&in_safe)? {
                call_pos(
                    _interp,
                    Value::builtin_function("chr"),
                    std::slice::from_ref(&key.0),
                )?
            } else {
                call_method(
                    _interp,
                    &Value::string("={:02X}"),
                    "format",
                    std::slice::from_ref(&key.0),
                )?
            };
            call_method(
                _interp,
                self_val.0,
                "__setitem__",
                &[key.0, mapped.clone()],
            )?;
            Ok(mapped)
        }
    }

    fn decode_q(encoded: PyValue) -> Result<Value> {
        let replaced = call_method(
            _interp,
            &encoded.0,
            "replace",
            &[Value::bytes(b"_".to_vec()), Value::bytes(b" ".to_vec())],
        )?;
        let ew_mod = _interp.load_module("email._encoded_words")?;
        let subber = _interp.get_attr(&ew_mod, "_q_byte_subber")?;
        let decoded = call_pos(_interp, subber, &[replaced])?;
        Ok(Value::tuple(vec![decoded, Value::list(Vec::new())]))
    }

    fn encode_q(bstring: PyValue) -> Result<Value> {
        let ew_mod = _interp.load_module("email._encoded_words")?;
        let qmap = _interp.get_attr(&ew_mod, "_q_byte_map")?;
        let items = _interp.collect_iterable(&bstring.0)?;
        let mut out = String::with_capacity(items.len());
        for item in items {
            out.push_str(&lookup_q_byte(_interp, &qmap, item)?);
        }
        Ok(Value::string(out))
    }

    fn len_q(bstring: PyValue) -> Result<Value> {
        let ew_mod = _interp.load_module("email._encoded_words")?;
        let qmap = _interp.get_attr(&ew_mod, "_q_byte_map")?;
        let items = _interp.collect_iterable(&bstring.0)?;
        let mut total: i64 = 0;
        for item in items {
            let mapped = lookup_q_byte(_interp, &qmap, item)?;
            total += crate::builtin_modules::email_parseaddr::support::code_points(&mapped).count()
                as i64;
        }
        Ok(Value::int(total))
    }

    fn decode_b(encoded: PyValue) -> Result<Value> {
        let len_v = call_pos(
            _interp,
            Value::builtin_function("len"),
            std::slice::from_ref(&encoded.0),
        )?;
        let len = len_v.as_int().unwrap_or(0) as usize;
        let pad_err = len % 4;
        let missing_padding = if pad_err != 0 {
            &b"==="[..4 - pad_err]
        } else {
            &b""[..]
        };

        let base64_mod = _interp.load_module("base64")?;
        let b64decode = _interp.get_attr(&base64_mod, "b64decode")?;

        let with_missing = if pad_err != 0 {
            call_method(
                _interp,
                &encoded.0,
                "__add__",
                &[Value::bytes(missing_padding.to_vec())],
            )?
        } else {
            encoded.0.clone()
        };

        match call_kw(
            _interp,
            b64decode.clone(),
            &[with_missing],
            &[("validate", Value::bool_(true))],
        ) {
            Ok(decoded) => {
                let defects = if pad_err != 0 {
                    vec![super::email_errors::make_defect(
                        _interp,
                        "InvalidBase64PaddingDefect",
                        None,
                    )?]
                } else {
                    Vec::new()
                };
                return Ok(Value::tuple(vec![decoded, Value::list(defects)]));
            }
            Err(e) if is_binascii_error(&e) => {}
            Err(e) => return Err(e),
        }

        match call_kw(
            _interp,
            b64decode.clone(),
            std::slice::from_ref(&encoded.0),
            &[("validate", Value::bool_(false))],
        ) {
            Ok(decoded) => {
                let defect = super::email_errors::make_defect(
                    _interp,
                    "InvalidBase64CharactersDefect",
                    None,
                )?;
                return Ok(Value::tuple(vec![decoded, Value::list(vec![defect])]));
            }
            Err(e) if is_binascii_error(&e) => {}
            Err(e) => return Err(e),
        }

        let with_two_eq = call_method(
            _interp,
            &encoded.0,
            "__add__",
            &[Value::bytes(b"==".to_vec())],
        )?;
        match call_kw(
            _interp,
            b64decode,
            &[with_two_eq],
            &[("validate", Value::bool_(false))],
        ) {
            Ok(decoded) => {
                let d1 = super::email_errors::make_defect(
                    _interp,
                    "InvalidBase64CharactersDefect",
                    None,
                )?;
                let d2 = super::email_errors::make_defect(
                    _interp,
                    "InvalidBase64PaddingDefect",
                    None,
                )?;
                return Ok(Value::tuple(vec![decoded, Value::list(vec![d1, d2])]));
            }
            Err(e) if is_binascii_error(&e) => {}
            Err(e) => return Err(e),
        }

        let d = super::email_errors::make_defect(_interp, "InvalidBase64LengthDefect", None)?;
        Ok(Value::tuple(vec![encoded.0, Value::list(vec![d])]))
    }

    fn encode_b(bstring: PyValue) -> Result<Value> {
        let base64_mod = _interp.load_module("base64")?;
        let b64encode = _interp.get_attr(&base64_mod, "b64encode")?;
        let enc = call_pos(_interp, b64encode, &[bstring.0])?;
        call_method(_interp, &enc, "decode", &[Value::string("ascii")])
    }

    fn len_b(bstring: PyValue) -> Result<Value> {
        let len_v = call_pos(_interp, Value::builtin_function("len"), &[bstring.0])?;
        let n = len_v.as_int().unwrap_or(0);
        let groups_of_3 = n / 3;
        let leftover = n % 3;
        Ok(Value::int(groups_of_3 * 4 + if leftover != 0 { 4 } else { 0 }))
    }

    fn decode(ew: PyValue) -> Result<Value> {
        let parts_val = call_method(_interp, &ew.0, "split", &[Value::string("?")])?;
        let parts = _interp.collect_iterable(&parts_val)?;
        if parts.len() < 5 {
            return Err(PyError::named(
                "ValueError",
                format!("not enough values to unpack (expected 5, got {})", parts.len()),
            ));
        }
        if parts.len() > 5 {
            return Err(PyError::named(
                "ValueError",
                format!("too many values to unpack (expected 5, got {})", parts.len()),
            ));
        }
        let charset_raw = parts[1].clone();
        let cte_raw = parts[2].clone();
        let cte_string = parts[3].clone();

        let part_res = call_method(_interp, &charset_raw, "partition", &[Value::string("*")])?;
        let part_items = _interp.collect_iterable(&part_res)?;
        let charset = part_items[0].clone();
        let lang = part_items[2].clone();
        let cte = call_method(_interp, &cte_raw, "lower", &[])?;

        let bstring = call_method(
            _interp,
            &cte_string,
            "encode",
            &[Value::string("ascii"), Value::string("surrogateescape")],
        )?;

        let ew_mod = _interp.load_module("email._encoded_words")?;
        let decoders = _interp.get_attr(&ew_mod, "_cte_decoders")?;
        let decoder = call_method(_interp, &decoders, "__getitem__", &[cte])?;
        let dec_res = call_pos(_interp, decoder, &[bstring])?;
        let dec_items = _interp.collect_iterable(&dec_res)?;
        let decoded_bytes = dec_items[0].clone();
        let defects = dec_items[1].clone();

        let string = match call_method(
            _interp,
            &decoded_bytes,
            "decode",
            std::slice::from_ref(&charset),
        ) {
            Ok(s) => s,
            Err(e) if e.class_name_is("UnicodeDecodeError") => {
                let cs_repr = py_repr_str(_interp, &charset)?;
                let defect = super::email_errors::make_defect(
                    _interp,
                    "UndecodableBytesDefect",
                    Some(Value::string(format!(
                        "Encoded word contains bytes not decodable using {cs_repr} charset"
                    ))),
                )?;
                call_method(_interp, &defects, "append", &[defect])?;
                call_method(
                    _interp,
                    &decoded_bytes,
                    "decode",
                    &[charset.clone(), Value::string("surrogateescape")],
                )?
            }
            Err(e)
                if e.class_name_is("LookupError")
                    || e.class_name_is("UnicodeEncodeError") =>
            {
                let s = call_method(
                    _interp,
                    &decoded_bytes,
                    "decode",
                    &[Value::string("ascii"), Value::string("surrogateescape")],
                )?;
                let cs_lower = call_method(_interp, &charset, "lower", &[])?;
                if cs_lower.as_str() != Some("unknown-8bit") {
                    let cs_repr = py_repr_str(_interp, &charset)?;
                    let defect = super::email_errors::make_defect(
                        _interp,
                        "CharsetError",
                        Some(Value::string(format!(
                            "Unknown charset {cs_repr} in encoded word; decoded as unknown bytes"
                        ))),
                    )?;
                    call_method(_interp, &defects, "append", &[defect])?;
                }
                s
            }
            Err(e) => return Err(e),
        };

        Ok(Value::tuple(vec![string, charset, lang, defects]))
    }

    fn encode(
        string: PyValue,
        #[default("utf-8".into())] charset: PyStr<'_>,
        #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
        #[default("".into())] lang: PyStr<'_>,
    ) -> Result<Value> {
        let cs_str = charset.0.as_ref();
        let bstring = if cs_str == "unknown-8bit" {
            call_method(
                _interp,
                &string.0,
                "encode",
                &[Value::string("ascii"), Value::string("surrogateescape")],
            )?
        } else {
            call_method(_interp, &string.0, "encode", &[Value::string(cs_str)])?
        };

        let ew_mod = _interp.load_module("email._encoded_words")?;
        let enc_val = match encoding.as_value() {
            Some(v) if !v.is_none() => v.clone(),
            _ => {
                let len_tbl = _interp.get_attr(&ew_mod, "_cte_encode_length")?;
                let q_fn = call_method(_interp, &len_tbl, "__getitem__", &[Value::string("q")])?;
                let b_fn = call_method(_interp, &len_tbl, "__getitem__", &[Value::string("b")])?;
                let qlen = call_pos(_interp, q_fn, std::slice::from_ref(&bstring))?
                    .as_int()
                    .unwrap_or(0);
                let blen = call_pos(_interp, b_fn, std::slice::from_ref(&bstring))?
                    .as_int()
                    .unwrap_or(0);
                Value::string(if qlen - blen < 5 { "q" } else { "b" })
            }
        };

        let encoders = _interp.get_attr(&ew_mod, "_cte_encoders")?;
        let enc_fn = call_method(
            _interp,
            &encoders,
            "__getitem__",
            std::slice::from_ref(&enc_val),
        )?;
        let encoded = call_pos(_interp, enc_fn, &[bstring])?;
        let enc_str = super::email_errors::py_str(_interp, &enc_val)?;
        let encoded_str = super::email_errors::py_str(_interp, &encoded)?;
        let lang_part = if lang.0.is_empty() {
            String::new()
        } else {
            format!("*{}", lang.0)
        };
        Ok(Value::string(format!(
            "=?{cs_str}{lang_part}?{enc_str}?{encoded_str}?="
        )))
    }
}
