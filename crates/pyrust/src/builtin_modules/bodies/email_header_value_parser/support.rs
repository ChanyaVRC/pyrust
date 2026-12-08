//! Shared constants, character classifiers, token construction, and Python
//! interop helpers for `email._header_value_parser`.

use crate::builtin_modules::email_parseaddr::support::code_points;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyKey, PySet, Value};

pub(super) const WSP_STR: &str = " \t";
pub(super) const CFWS_LEADER_STR: &str = " \t(";
pub(super) const SPECIALS_STR: &str = r#"()<>@,:;.\"[]"#;
pub(super) const ATOM_ENDS_STR: &str = "()<>@,:;.\\\"[] \t";
pub(super) const DOT_ATOM_ENDS_STR: &str = "()<>@,:;\\\"[] \t";
pub(super) const PHRASE_ENDS_STR: &str = ")<>@,:;\\[]";
pub(super) const TSPECIALS_STR: &str = "()<>@,:;\\\"[]/?=";
pub(super) const TOKEN_ENDS_STR: &str = "()<>@,:;\\\"[]/?= \t";
pub(super) const ASPECIALS_STR: &str = "()<>@,:;\\\"[]/?=*'%";
pub(super) const ATTRIBUTE_ENDS_STR: &str = "()<>@,:;\\\"[]/?=*'% \t";
pub(super) const EXTENDED_ATTRIBUTE_ENDS_STR: &str = "()<>@,:;\\\"[]/?=*' \t";

#[inline]
pub(super) fn is_wsp_cp(cp: u32) -> bool {
    cp == b' ' as u32 || cp == b'\t' as u32
}

#[inline]
pub(super) fn is_cfws_leader_cp(cp: u32) -> bool {
    cp == b' ' as u32 || cp == b'\t' as u32 || cp == b'(' as u32
}

#[inline]
pub(super) fn is_special_cp(cp: u32) -> bool {
    cp < 0x80
        && matches!(
            cp as u8,
            b'(' | b')'
                | b'<'
                | b'>'
                | b'@'
                | b','
                | b':'
                | b';'
                | b'.'
                | b'\\'
                | b'"'
                | b'['
                | b']'
        )
}

#[inline]
pub(super) fn is_atom_end_cp(cp: u32) -> bool {
    is_special_cp(cp) || is_wsp_cp(cp)
}

#[inline]
pub(super) fn is_dot_atom_end_cp(cp: u32) -> bool {
    cp != b'.' as u32 && is_atom_end_cp(cp)
}

#[inline]
pub(super) fn is_phrase_end_cp(cp: u32) -> bool {
    is_special_cp(cp) && !matches!(cp as u8, b'.' | b'"' | b'(')
}

#[inline]
pub(super) fn is_tspecial_cp(cp: u32) -> bool {
    (is_special_cp(cp) && cp != b'.' as u32)
        || (cp < 0x80 && matches!(cp as u8, b'/' | b'?' | b'='))
}

#[inline]
pub(super) fn is_token_end_cp(cp: u32) -> bool {
    is_tspecial_cp(cp) || is_wsp_cp(cp)
}

#[inline]
pub(super) fn is_aspecial_cp(cp: u32) -> bool {
    is_tspecial_cp(cp) || (cp < 0x80 && matches!(cp as u8, b'*' | b'\'' | b'%'))
}

#[inline]
pub(super) fn is_attribute_end_cp(cp: u32) -> bool {
    is_aspecial_cp(cp) || is_wsp_cp(cp)
}

#[inline]
pub(super) fn is_extended_attribute_end_cp(cp: u32) -> bool {
    cp != b'%' as u32 && is_attribute_end_cp(cp)
}

pub(super) fn cp_len(s: &str) -> usize {
    code_points(s).count()
}

pub(super) fn cp_slice_from(s: &str, start_cp: usize) -> &str {
    match code_points(s).nth(start_cp) {
        Some((byte_idx, _, _)) => &s[byte_idx..],
        None => "",
    }
}

pub(super) fn cp_prefix(s: &str, count: usize) -> &str {
    match code_points(s).nth(count) {
        Some((byte_idx, _, _)) => &s[..byte_idx],
        None => s,
    }
}

pub(super) fn trim_start_py(s: &str) -> &str {
    for (start, _, cp) in code_points(s) {
        if !pyrust_builtins::string::is_python_space_cp(cp) {
            return &s[start..];
        }
    }
    ""
}

pub(super) fn trim_end_py(s: &str) -> &str {
    let mut end_non_ws = 0;
    for (_, end, cp) in code_points(s) {
        if !pyrust_builtins::string::is_python_space_cp(cp) {
            end_non_ws = end;
        }
    }
    &s[..end_non_ws]
}

pub(super) fn trim_py(s: &str) -> &str {
    trim_end_py(trim_start_py(s))
}

pub(super) fn make_char_set(chars: &str) -> Value {
    let mut set = PySet::default();
    for ch in chars.chars() {
        set.insert(PyKey::str_from(ch.to_string()));
    }
    Value::set(set)
}

/// Escape `\` and `"` inside quotes, preserving any CESU-8 lone surrogates verbatim.
pub(super) fn quote_string_rust(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let bytes = s.as_bytes();
    let mut last = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\\' || b == b'"' {
            out.push_str(&s[last..idx]);
            out.push('\\');
            out.push(b as char);
            last = idx + 1;
        }
    }
    out.push_str(&s[last..]);
    out.push('"');
    out
}

/// Escape `\`, `(`, `)` inside comments, preserving any CESU-8 lone surrogates verbatim.
pub(super) fn escape_comment_rust(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut last = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\\' || b == b'(' || b == b')' {
            out.push_str(&s[last..idx]);
            out.push('\\');
            out.push(b as char);
            last = idx + 1;
        }
    }
    out.push_str(&s[last..]);
    out
}

pub(super) fn call_kw(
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

pub(super) fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    call_kw(interp, callee, args, &[])
}

pub(super) fn call_method(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let m = interp.get_attr(obj, name)?;
    call_pos(interp, m, args)
}

pub(super) fn py_str(interp: &mut Interpreter, val: &Value) -> Result<String> {
    crate::builtin_modules::email_errors::py_str(interp, val)
}

/// Extract a Rust `String` from `val`, accepting both exact `str` and any `str` subclass
/// (such as `Terminal` or `email.headerregistry.BaseHeader`).
pub(super) fn expect_str(interp: &mut Interpreter, val: &Value) -> Result<String> {
    if let Some(s) = val.as_str() {
        return Ok(s.to_string());
    }
    let str_cls = Value::py_class(
        crate::interpreter::primitive_class_by_name("str")
            .ok_or_else(|| PyError::runtime("str class not found".to_string()))?,
    );
    let is_str = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[val.clone(), str_cls.clone()],
    )?;
    if interp.truthy_value(&is_str)? {
        return py_str(interp, val);
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "expected string or bytes-like object, got '{}'",
            crate::interpreter::value_type_name_str(val)
        ),
    ))
}

pub(super) fn py_repr(interp: &mut Interpreter, val: &Value) -> Result<String> {
    let r = call_pos(
        interp,
        Value::builtin_function("repr"),
        std::slice::from_ref(val),
    )?;
    Ok(r.as_str().unwrap_or("").to_string())
}

pub(super) fn hvp_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = interp.load_module("email._header_value_parser")?;
    interp.get_attr(&m, name)
}

pub(super) fn make_token(interp: &mut Interpreter, cls_name: &str) -> Result<Value> {
    let cls = hvp_attr(interp, cls_name)?;
    call_pos(interp, cls, &[])
}

pub(super) fn make_token_with_items(
    interp: &mut Interpreter,
    cls_name: &str,
    items: Vec<Value>,
) -> Result<Value> {
    let cls = hvp_attr(interp, cls_name)?;
    call_pos(interp, cls, &[Value::list(items)])
}

pub(super) fn make_terminal(
    interp: &mut Interpreter,
    cls_name: &str,
    text: &str,
    token_type: &str,
) -> Result<Value> {
    let cls = hvp_attr(interp, cls_name)?;
    call_pos(
        interp,
        cls,
        &[Value::string(text), Value::string(token_type)],
    )
}

pub(super) fn list_items(interp: &mut Interpreter, val: &Value) -> Result<Vec<Value>> {
    interp.collect_iterable(val)
}

pub(super) fn list_append(interp: &mut Interpreter, list_val: &Value, item: Value) -> Result<()> {
    call_method(interp, list_val, "append", &[item])?;
    Ok(())
}

pub(super) fn list_extend(interp: &mut Interpreter, list_val: &Value, other: Value) -> Result<()> {
    call_method(interp, list_val, "extend", &[other])?;
    Ok(())
}

pub(super) fn list_prepend_one(
    interp: &mut Interpreter,
    list_val: &Value,
    item: Value,
) -> Result<()> {
    call_method(interp, list_val, "insert", &[Value::int(0), item])?;
    Ok(())
}

pub(super) fn list_replace_all(
    interp: &mut Interpreter,
    list_val: &Value,
    items: Vec<Value>,
) -> Result<()> {
    call_method(interp, list_val, "clear", &[])?;
    if !items.is_empty() {
        call_method(interp, list_val, "extend", &[Value::list(items)])?;
    }
    Ok(())
}

pub(super) fn token_type_of(interp: &mut Interpreter, val: &Value) -> Result<Option<String>> {
    let tt = interp.get_attr(val, "token_type")?;
    if tt.is_none() {
        Ok(None)
    } else {
        Ok(tt.as_str().map(str::to_string))
    }
}

pub(super) fn add_defect(
    interp: &mut Interpreter,
    target: &Value,
    defect_name: &str,
    msg: Option<&str>,
) -> Result<()> {
    let defect = crate::builtin_modules::email_errors::make_defect(
        interp,
        defect_name,
        msg.map(Value::string),
    )?;
    add_defect_val(interp, target, defect)
}

pub(super) fn add_defect_val(
    interp: &mut Interpreter,
    target: &Value,
    defect: Value,
) -> Result<()> {
    let defects = interp.get_attr(target, "defects")?;
    list_append(interp, &defects, defect)
}

pub(super) fn extend_defects(
    interp: &mut Interpreter,
    target: &Value,
    defects_iter: Value,
) -> Result<()> {
    let defects = interp.get_attr(target, "defects")?;
    list_extend(interp, &defects, defects_iter)
}

pub(super) fn raise_header_parse_error(interp: &mut Interpreter, msg: &str) -> PyError {
    crate::builtin_modules::email_errors::raise_error(interp, "HeaderParseError", msg)
}

pub(super) fn raise_invalid_ew_error(interp: &mut Interpreter, msg: &str) -> PyError {
    if let Ok(cls) = hvp_attr(interp, "_InvalidEwError")
        && let Ok(inst) = call_pos(interp, cls, &[Value::string(msg)])
    {
        return PyError::raised(inst);
    }
    PyError::named("_InvalidEwError", msg.to_string())
}

pub(super) fn is_error_instance(
    interp: &mut Interpreter,
    obj: &Value,
    err_name: &str,
) -> Result<bool> {
    let err_mod = interp.load_module("email.errors")?;
    let cls = interp.get_attr(&err_mod, err_name)?;
    let res = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), cls],
    )?;
    interp.truthy_value(&res)
}

pub(super) fn is_token_list(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    let cls = hvp_attr(interp, "TokenList")?;
    let res = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), cls],
    )?;
    interp.truthy_value(&res)
}

pub(super) fn has_surrogates(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    let utils = interp.load_module("email.utils")?;
    let func = interp.get_attr(&utils, "_has_surrogates")?;
    let res = call_pos(interp, func, std::slice::from_ref(val))?;
    interp.truthy_value(&res)
}

/// If input token contains ASCII non-printables or surrogates, register defects.
pub(super) fn validate_xtext(interp: &mut Interpreter, xtext: &Value) -> Result<()> {
    let s = py_str(interp, xtext)?;
    let non_printables: Vec<Value> = code_points(&s)
        .filter(|&(_, _, cp)| cp <= 0x20 || cp == 0x7F)
        .map(|(start, end, _)| Value::string(&s[start..end]))
        .collect();
    if !non_printables.is_empty() {
        let defect = crate::builtin_modules::email_errors::make_defect(
            interp,
            "NonPrintableDefect",
            Some(Value::list(non_printables)),
        )?;
        add_defect_val(interp, xtext, defect)?;
    }
    if has_surrogates(interp, xtext)? {
        add_defect(
            interp,
            xtext,
            "UndecodableBytesDefect",
            Some("Non-ASCII characters found in header token"),
        )?;
    }
    Ok(())
}

/// Split `value` at the first run of `[ \t]+` matching `_wsp_splitter(value, 1)`.
/// Returns `(fragment, remainder_joined)`.
pub(super) fn split_first_wsp(value: &str) -> (&str, &str) {
    if let Some(pos) = value
        .as_bytes()
        .iter()
        .position(|&b| b == b' ' || b == b'\t')
    {
        (&value[..pos], &value[pos..])
    } else {
        (value, "")
    }
}

/// Scan printables/quoted-pairs until `endchars` and return `(ptext, remainder, had_qp)`.
pub(super) fn get_ptext_to_endchars(value: &str, endchars: &str) -> (String, String, bool) {
    let (fragment, remainder) = split_first_wsp(value);
    let mut vchars = String::with_capacity(fragment.len());
    let mut escape = false;
    let mut had_qp = false;
    let mut stop_byte = fragment.len();

    for (idx, end, cp) in code_points(fragment) {
        if cp == b'\\' as u32 {
            if escape {
                escape = false;
                had_qp = true;
            } else {
                escape = true;
                continue;
            }
        }
        if escape {
            escape = false;
        } else if (cp < 0x80 && endchars.as_bytes().contains(&(cp as u8)))
            || (cp >= 0x80 && code_points(endchars).any(|(_, _, ecp)| ecp == cp))
        {
            stop_byte = idx;
            break;
        }
        vchars.push_str(&fragment[idx..end]);
    }

    let mut rem = String::with_capacity((fragment.len() - stop_byte) + remainder.len());
    rem.push_str(&fragment[stop_byte..]);
    rem.push_str(remainder);
    (vchars, rem, had_qp)
}

/// First code point of `s`, if non-empty (CESU-8 / surrogate safe).
#[inline]
pub(super) fn first_cp(s: &str) -> Option<u32> {
    pyrust_core::cesu8_next_codepoint(s, 0).map(|(cp, _)| cp)
}

/// Slice after first code point of `s` (empty if `s` is empty; CESU-8 safe).
#[inline]
pub(super) fn drop_first_cp(s: &str) -> &str {
    match pyrust_core::cesu8_next_codepoint(s, 0) {
        Some((_, next)) => &s[next..],
        None => "",
    }
}

/// Slice up to the first code point failing `pred` (CESU-8 / surrogate safe).
pub(super) fn take_while_cp<F: Fn(u32) -> bool>(s: &str, pred: F) -> (&str, &str) {
    for (idx, _, cp) in code_points(s) {
        if !pred(cp) {
            return (&s[..idx], &s[idx..]);
        }
    }
    (s, "")
}
