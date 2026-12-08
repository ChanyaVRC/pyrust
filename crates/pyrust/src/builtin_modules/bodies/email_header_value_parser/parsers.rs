//! Recursive-descent header parsers (`get_*` and `parse_*`) for
//! `email._header_value_parser`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::builtin_modules::email_parseaddr::support::{code_points, split_whitespace};
use crate::error::{PyError, PyErrorKind, Result};
use crate::interpreter::Interpreter;
use crate::value::{PyClass, Value, ValueKind};

use super::support::{
    add_defect, call_method, call_pos, drop_first_cp, extend_defects, first_cp,
    get_ptext_to_endchars, hvp_attr, is_atom_end_cp, is_attribute_end_cp, is_cfws_leader_cp,
    is_error_instance, is_extended_attribute_end_cp, is_phrase_end_cp, is_special_cp,
    is_token_end_cp, is_wsp_cp, list_append, list_extend, list_items, list_prepend_one,
    list_replace_all, make_terminal, make_token, make_token_with_items, py_repr, py_str,
    raise_header_parse_error, raise_invalid_ew_error, split_first_wsp, take_while_cp,
    token_type_of, trim_start_py, validate_xtext,
};

fn is_hexdigit_cp(cp: u32) -> bool {
    cp < 0x80 && (cp as u8).is_ascii_hexdigit()
}

fn is_ascii_digit_cp(cp: u32) -> bool {
    cp < 0x80 && (cp as u8).is_ascii_digit()
}

fn first_cp_slice(s: &str) -> &str {
    match pyrust_core::cesu8_next_codepoint(s, 0) {
        Some((_, end)) => &s[..end],
        None => "",
    }
}

fn py_strip_lower(interp: &mut Interpreter, val: &Value) -> Result<Value> {
    let stripped = call_method(interp, val, "strip", &[])?;
    call_method(interp, &stripped, "lower", &[])
}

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

fn error_is_class(err: &PyError, target: &str) -> bool {
    if err.class_name_is(target) {
        return true;
    }
    match err.kind() {
        PyErrorKind::Raised(exc) => match exc.kind() {
            ValueKind::PyInstance(inst) => class_chain_has_name(&inst.borrow().class, target),
            ValueKind::PyClass(cls) => class_chain_has_name(cls, target),
            _ => false,
        },
        PyErrorKind::Class(cls, _) => class_chain_has_name(cls, target),
        _ => false,
    }
}

fn is_header_parse_err(err: &PyError) -> bool {
    error_is_class(err, "HeaderParseError")
}

fn is_invalid_ew_err(err: &PyError) -> bool {
    error_is_class(err, "_InvalidEwError")
}

pub(super) fn get_fws_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let newvalue = trim_start_py(value);
    let ws = &value[..value.len() - newvalue.len()];
    let fws = make_terminal(interp, "WhiteSpaceTerminal", ws, "fws")?;
    Ok((fws, newvalue.to_string()))
}

pub(super) fn get_encoded_word_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let ew = make_token(interp, "EncodedWord")?;
    if !value.starts_with("=?") {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected encoded word but found {value}"),
        ));
    }
    let after_prefix = &value[2..];
    let Some((tok_part, rem_part)) = after_prefix.split_once("?=") else {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected encoded word but found {value}"),
        ));
    };
    let mut tok = tok_part.to_string();
    let mut remstr = rem_part.to_string();

    let starts_two_hex = {
        let mut cps = code_points(&remstr);
        matches!(
            (cps.next(), cps.next()),
            (Some((_, _, c0)), Some((_, _, c1))) if is_hexdigit_cp(c0) && is_hexdigit_cp(c1)
        )
    };
    if starts_two_hex && tok.matches('?').count() < 2 {
        if let Some((rest, after)) = remstr.split_once("?=") {
            tok.push_str("?=");
            tok.push_str(rest);
            remstr = after.to_string();
        } else {
            tok.push_str("?=");
            tok.push_str(&remstr);
            remstr = String::new();
        }
    }

    if split_whitespace(&tok).len() > 1 {
        add_defect(
            interp,
            &ew,
            "InvalidHeaderDefect",
            Some("whitespace inside encoded word"),
        )?;
    }

    interp.assign_attr(ew.clone(), "cte", Value::string(value))?;
    let ew_str = format!("=?{tok}?=");
    let ew_mod = interp.load_module("email._encoded_words")?;
    let decode_fn = interp.get_attr(&ew_mod, "decode")?;
    let decoded_tuple = match call_pos(interp, decode_fn, &[Value::string(&ew_str)]) {
        Ok(v) => v,
        Err(e) if e.class_name_is("ValueError") || e.class_name_is("KeyError") => {
            return Err(raise_invalid_ew_error(
                interp,
                &format!("encoded word format invalid: '{value}'"),
            ));
        }
        Err(e) => return Err(e),
    };
    let dec_items = list_items(interp, &decoded_tuple)?;
    let mut text = py_str(interp, &dec_items[0])?;
    let charset = dec_items[1].clone();
    let lang = dec_items[2].clone();
    let defects = dec_items[3].clone();

    interp.assign_attr(ew.clone(), "charset", charset)?;
    interp.assign_attr(ew.clone(), "lang", lang)?;
    extend_defects(interp, &ew, defects)?;

    while !text.is_empty() {
        if first_cp(&text).is_some_and(is_wsp_cp) {
            let (token, rest) = get_fws_impl(interp, &text)?;
            list_append(interp, &ew, token)?;
            text = rest;
            continue;
        }
        let (chars, rest) = split_first_wsp(&text);
        let vtext = make_terminal(interp, "ValueTerminal", chars, "vtext")?;
        validate_xtext(interp, &vtext)?;
        list_append(interp, &ew, vtext)?;
        text = rest.to_string();
    }

    if !remstr.is_empty() && first_cp(&remstr).is_some_and(|c| !is_wsp_cp(c)) {
        add_defect(
            interp,
            &ew,
            "InvalidHeaderDefect",
            Some("missing trailing whitespace after encoded-word"),
        )?;
    }
    Ok((ew, remstr))
}

fn rfc2047_search(interp: &mut Interpreter, tok: &str) -> Result<bool> {
    let matcher = hvp_attr(interp, "rfc2047_matcher")?;
    let res = call_method(interp, &matcher, "search", &[Value::string(tok)])?;
    interp.truthy_value(&res)
}

pub(super) fn get_unstructured_impl(interp: &mut Interpreter, value: &str) -> Result<Value> {
    let unstructured = make_token(interp, "UnstructuredTokenList")?;
    let mut val = value.to_string();
    while !val.is_empty() {
        if first_cp(&val).is_some_and(is_wsp_cp) {
            let (token, rest) = get_fws_impl(interp, &val)?;
            list_append(interp, &unstructured, token)?;
            val = rest;
            continue;
        }
        let mut valid_ew = true;
        if val.starts_with("=?") {
            match get_encoded_word_impl(interp, &val) {
                Ok((token, rest)) => {
                    val = rest;
                    let items = list_items(interp, &unstructured)?;
                    let mut have_ws = true;
                    if !items.is_empty()
                        && token_type_of(interp, items.last().unwrap())?.as_deref() != Some("fws")
                    {
                        add_defect(
                            interp,
                            &unstructured,
                            "InvalidHeaderDefect",
                            Some("missing whitespace before encoded word"),
                        )?;
                        have_ws = false;
                    }
                    if have_ws
                        && items.len() > 1
                        && token_type_of(interp, &items[items.len() - 2])?.as_deref()
                            == Some("encoded-word")
                    {
                        let last_str = py_str(interp, items.last().unwrap())?;
                        let ewws = make_terminal(interp, "EWWhiteSpaceTerminal", &last_str, "fws")?;
                        call_method(
                            interp,
                            &unstructured,
                            "__setitem__",
                            &[Value::int(-1), ewws],
                        )?;
                    }
                    list_append(interp, &unstructured, token)?;
                    continue;
                }
                Err(e) if is_invalid_ew_err(&e) => {
                    valid_ew = false;
                }
                Err(e) if is_header_parse_err(&e) => {}
                Err(e) => return Err(e),
            }
        }
        let (tok_part, rem_part) = split_first_wsp(&val);
        let (tok_str, next_val) = if valid_ew && rfc2047_search(interp, tok_part)? {
            if let Some(pos) = val.find("=?") {
                (val[..pos].to_string(), val[pos..].to_string())
            } else {
                (tok_part.to_string(), rem_part.to_string())
            }
        } else {
            (tok_part.to_string(), rem_part.to_string())
        };
        let vtext = make_terminal(interp, "ValueTerminal", &tok_str, "vtext")?;
        validate_xtext(interp, &vtext)?;
        list_append(interp, &unstructured, vtext)?;
        val = next_val;
    }
    Ok(unstructured)
}

pub(super) fn get_qp_ctext_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let (ptext_s, rest, _) = get_ptext_to_endchars(value, "()");
    let ptext = make_terminal(interp, "WhiteSpaceTerminal", &ptext_s, "ptext")?;
    validate_xtext(interp, &ptext)?;
    Ok((ptext, rest))
}

pub(super) fn get_qcontent_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let (ptext_s, rest, _) = get_ptext_to_endchars(value, "\"");
    let ptext = make_terminal(interp, "ValueTerminal", &ptext_s, "ptext")?;
    validate_xtext(interp, &ptext)?;
    Ok((ptext, rest))
}

pub(super) fn get_atext_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let (atext_s, rest) = take_while_cp(value, |c| !is_atom_end_cp(c));
    if atext_s.is_empty() {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected atext but found '{value}'"),
        ));
    }
    let atext = make_terminal(interp, "ValueTerminal", atext_s, "atext")?;
    validate_xtext(interp, &atext)?;
    Ok((atext, rest.to_string()))
}

pub(super) fn get_bare_quoted_string_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let Some(c0) = first_cp(value) else {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    };
    if c0 != b'"' as u32 {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected '\"' but found '{value}'"),
        ));
    }
    let bqs = make_token(interp, "BareQuotedString")?;
    let mut val = value[1..].to_string();
    if val.starts_with('"') {
        let (token, rest) = get_qcontent_impl(interp, &val)?;
        list_append(interp, &bqs, token)?;
        val = rest;
    }
    while !val.is_empty() && !val.starts_with('"') {
        let token = if first_cp(&val).is_some_and(is_wsp_cp) {
            let (t, rest) = get_fws_impl(interp, &val)?;
            val = rest;
            t
        } else if val.starts_with("=?") {
            let mut valid_ew = false;
            let t = match get_encoded_word_impl(interp, &val) {
                Ok((t, rest)) => {
                    val = rest;
                    add_defect(
                        interp,
                        &bqs,
                        "InvalidHeaderDefect",
                        Some("encoded word inside quoted string"),
                    )?;
                    valid_ew = true;
                    t
                }
                Err(e) if is_header_parse_err(&e) => {
                    let (t, rest) = get_qcontent_impl(interp, &val)?;
                    val = rest;
                    t
                }
                Err(e) => return Err(e),
            };
            if valid_ew {
                let items = list_items(interp, &bqs)?;
                if items.len() > 1
                    && token_type_of(interp, items.last().unwrap())?.as_deref() == Some("fws")
                    && token_type_of(interp, &items[items.len() - 2])?.as_deref()
                        == Some("encoded-word")
                {
                    let last_str = py_str(interp, items.last().unwrap())?;
                    let ewws = make_terminal(interp, "EWWhiteSpaceTerminal", &last_str, "fws")?;
                    call_method(interp, &bqs, "__setitem__", &[Value::int(-1), ewws])?;
                }
            }
            t
        } else {
            let (t, rest) = get_qcontent_impl(interp, &val)?;
            val = rest;
            t
        };
        list_append(interp, &bqs, token)?;
    }
    if val.is_empty() {
        add_defect(
            interp,
            &bqs,
            "InvalidHeaderDefect",
            Some("end of header inside quoted string"),
        )?;
        return Ok((bqs, val));
    }
    Ok((bqs, val[1..].to_string()))
}

pub(super) fn get_comment_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    if !value.is_empty() && !value.starts_with('(') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected '(' but found '{value}'"),
        ));
    }
    let comment = make_token(interp, "Comment")?;
    let mut val = if value.is_empty() {
        String::new()
    } else {
        value[1..].to_string()
    };
    while !val.is_empty() && !val.starts_with(')') {
        let token = if first_cp(&val).is_some_and(is_wsp_cp) {
            let (t, rest) = get_fws_impl(interp, &val)?;
            val = rest;
            t
        } else if val.starts_with('(') {
            let (t, rest) = get_comment_impl(interp, &val)?;
            val = rest;
            t
        } else {
            let (t, rest) = get_qp_ctext_impl(interp, &val)?;
            val = rest;
            t
        };
        list_append(interp, &comment, token)?;
    }
    if val.is_empty() {
        add_defect(
            interp,
            &comment,
            "InvalidHeaderDefect",
            Some("end of header inside comment"),
        )?;
        return Ok((comment, val));
    }
    Ok((comment, val[1..].to_string()))
}

pub(super) fn get_cfws_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let cfws = make_token(interp, "CFWSList")?;
    let mut val = value.to_string();
    while let Some(c) = first_cp(&val) {
        if !is_cfws_leader_cp(c) {
            break;
        }
        let (token, rest) = if is_wsp_cp(c) {
            get_fws_impl(interp, &val)?
        } else {
            get_comment_impl(interp, &val)?
        };
        list_append(interp, &cfws, token)?;
        val = rest;
    }
    Ok((cfws, val))
}

pub(super) fn get_quoted_string_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let qs = make_token(interp, "QuotedString")?;
    let mut val = value.to_string();
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &qs, token)?;
        val = rest;
    }
    let (token, rest) = get_bare_quoted_string_impl(interp, &val)?;
    list_append(interp, &qs, token)?;
    val = rest;
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &qs, token)?;
        val = rest;
    }
    Ok((qs, val))
}

pub(super) fn get_atom_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let atom = make_token(interp, "Atom")?;
    let mut val = value.to_string();
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &atom, token)?;
        val = rest;
    }
    if first_cp(&val).is_some_and(is_atom_end_cp) {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected atom but found '{val}'"),
        ));
    }
    let (token, rest) = if val.starts_with("=?") {
        match get_encoded_word_impl(interp, &val) {
            Ok(pair) => pair,
            Err(e) if is_header_parse_err(&e) => get_atext_impl(interp, &val)?,
            Err(e) => return Err(e),
        }
    } else {
        get_atext_impl(interp, &val)?
    };
    list_append(interp, &atom, token)?;
    val = rest;
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &atom, token)?;
        val = rest;
    }
    Ok((atom, val))
}

pub(super) fn get_dot_atom_text_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let dat = make_token(interp, "DotAtomText")?;
    if value.is_empty() || first_cp(value).is_some_and(is_atom_end_cp) {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected atom at a start of dot-atom-text but found '{value}'"),
        ));
    }
    let dot = hvp_attr(interp, "DOT")?;
    let mut val = value.to_string();
    let mut ended_with_dot = false;
    while !val.is_empty() && !first_cp(&val).is_some_and(is_atom_end_cp) {
        let (token, rest) = get_atext_impl(interp, &val)?;
        list_append(interp, &dat, token)?;
        val = rest;
        ended_with_dot = false;
        if val.starts_with('.') {
            list_append(interp, &dat, dot.clone())?;
            val = val[1..].to_string();
            ended_with_dot = true;
        }
    }
    if ended_with_dot {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected atom at end of dot-atom-text but found '.{val}'"),
        ));
    }
    Ok((dat, val))
}

pub(super) fn get_dot_atom_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let Some(c0) = first_cp(value) else {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    };
    let da = make_token(interp, "DotAtom")?;
    let mut val = value.to_string();
    if is_cfws_leader_cp(c0) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &da, token)?;
        val = rest;
    }
    let (token, rest) = if val.starts_with("=?") {
        match get_encoded_word_impl(interp, &val) {
            Ok(pair) => pair,
            Err(e) if is_header_parse_err(&e) => get_dot_atom_text_impl(interp, &val)?,
            Err(e) => return Err(e),
        }
    } else {
        get_dot_atom_text_impl(interp, &val)?
    };
    list_append(interp, &da, token)?;
    val = rest;
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &da, token)?;
        val = rest;
    }
    Ok((da, val))
}

pub(super) fn get_word_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let Some(c0) = first_cp(value) else {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    };
    let mut val = value.to_string();
    let leader = if is_cfws_leader_cp(c0) {
        let (l, rest) = get_cfws_impl(interp, &val)?;
        val = rest;
        Some(l)
    } else {
        None
    };
    if val.is_empty() {
        return Err(raise_header_parse_error(
            interp,
            "Expected 'atom' or 'quoted-string' but found nothing.",
        ));
    }
    let ch = first_cp(&val).unwrap();
    let (token, rest) = if ch == b'"' as u32 {
        get_quoted_string_impl(interp, &val)?
    } else if is_special_cp(ch) {
        return Err(raise_header_parse_error(
            interp,
            &format!("Expected 'atom' or 'quoted-string' but found '{val}'"),
        ));
    } else {
        get_atom_impl(interp, &val)?
    };
    if let Some(l) = leader {
        list_prepend_one(interp, &token, l)?;
    }
    Ok((token, rest))
}

pub(super) fn get_phrase_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let phrase = make_token(interp, "Phrase")?;
    let mut val = value.to_string();
    if !val.is_empty() {
        match get_word_impl(interp, &val) {
            Ok((token, rest)) => {
                list_append(interp, &phrase, token)?;
                val = rest;
            }
            Err(e) if is_header_parse_err(&e) => {
                add_defect(
                    interp,
                    &phrase,
                    "InvalidHeaderDefect",
                    Some("phrase does not start with word"),
                )?;
            }
            Err(e) => return Err(e),
        }
    } else {
        // CPython calls get_word("") -> IndexError; keep exact behavior if empty
        let _ = get_word_impl(interp, &val)?;
    }

    let dot = hvp_attr(interp, "DOT")?;
    while let Some(c) = first_cp(&val) {
        if is_phrase_end_cp(c) {
            break;
        }
        if c == b'.' as u32 {
            list_append(interp, &phrase, dot.clone())?;
            add_defect(
                interp,
                &phrase,
                "ObsoleteHeaderDefect",
                Some("period in 'phrase'"),
            )?;
            val = val[1..].to_string();
        } else {
            let token = match get_word_impl(interp, &val) {
                Ok((t, rest)) => {
                    val = rest;
                    t
                }
                Err(e) if is_header_parse_err(&e) => {
                    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
                        let (t, rest) = get_cfws_impl(interp, &val)?;
                        val = rest;
                        add_defect(
                            interp,
                            &phrase,
                            "ObsoleteHeaderDefect",
                            Some("comment found without atom"),
                        )?;
                        t
                    } else {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            };
            list_append(interp, &phrase, token)?;
        }
    }
    Ok((phrase, val))
}

pub(super) fn get_local_part_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let Some(c0) = first_cp(value) else {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    };
    let local_part = make_token(interp, "LocalPart")?;
    let mut val = value.to_string();
    let leader = if is_cfws_leader_cp(c0) {
        let (l, rest) = get_cfws_impl(interp, &val)?;
        val = rest;
        Some(l)
    } else {
        None
    };
    if val.is_empty() {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected local-part but found '{val}'"),
        ));
    }
    let token = match get_dot_atom_impl(interp, &val) {
        Ok((t, rest)) => {
            val = rest;
            t
        }
        Err(e) if is_header_parse_err(&e) => match get_word_impl(interp, &val) {
            Ok((t, rest)) => {
                val = rest;
                t
            }
            Err(e2) if is_header_parse_err(&e2) => {
                let ch = first_cp(&val).unwrap();
                if ch != b'\\' as u32 && is_phrase_end_cp(ch) {
                    return Err(e2);
                }
                make_token(interp, "TokenList")?
            }
            Err(e2) => return Err(e2),
        },
        Err(e) => return Err(e),
    };
    if let Some(l) = leader {
        list_prepend_one(interp, &token, l)?;
    }
    list_append(interp, &local_part, token)?;
    if let Some(ch) = first_cp(&val)
        && (ch == b'\\' as u32 || !is_phrase_end_cp(ch))
    {
        let lp_str = py_str(interp, &local_part)?;
        let combined = format!("{lp_str}{val}");
        let (obs_lp, rest) = get_obs_local_part_impl(interp, &combined)?;
        val = rest;
        if token_type_of(interp, &obs_lp)?.as_deref() == Some("invalid-obs-local-part") {
            add_defect(
                interp,
                &local_part,
                "InvalidHeaderDefect",
                Some("local-part is not dot-atom, quoted-string, or obs-local-part"),
            )?;
        } else {
            add_defect(
                interp,
                &local_part,
                "ObsoleteHeaderDefect",
                Some("local-part is not a dot-atom (contains CFWS)"),
            )?;
        }
        call_method(interp, &local_part, "__setitem__", &[Value::int(0), obs_lp])?;
    }
    let lp_val = interp.get_attr(&local_part, "value")?;
    if let Err(e) = call_method(interp, &lp_val, "encode", &[Value::string("ascii")]) {
        if e.class_name_is("UnicodeEncodeError") {
            add_defect(
                interp,
                &local_part,
                "NonASCIILocalPartDefect",
                Some("local-part contains non-ASCII characters)"),
            )?;
        } else {
            return Err(e);
        }
    }
    Ok((local_part, val))
}

pub(super) fn get_obs_local_part_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let obs_lp = make_token(interp, "ObsLocalPart")?;
    let dot = hvp_attr(interp, "DOT")?;
    let mut val = value.to_string();
    let mut last_non_ws_was_dot = false;
    while let Some(c) = first_cp(&val) {
        if c != b'\\' as u32 && is_phrase_end_cp(c) {
            break;
        }
        if c == b'.' as u32 {
            if last_non_ws_was_dot {
                add_defect(
                    interp,
                    &obs_lp,
                    "InvalidHeaderDefect",
                    Some("invalid repeated '.'"),
                )?;
            }
            list_append(interp, &obs_lp, dot.clone())?;
            last_non_ws_was_dot = true;
            val = val[1..].to_string();
            continue;
        } else if c == b'\\' as u32 {
            let term = make_terminal(interp, "ValueTerminal", "\\", "misplaced-special")?;
            list_append(interp, &obs_lp, term)?;
            val = val[1..].to_string();
            add_defect(
                interp,
                &obs_lp,
                "InvalidHeaderDefect",
                Some("'\\' character outside of quoted-string/ccontent"),
            )?;
            last_non_ws_was_dot = false;
            continue;
        }
        let items = list_items(interp, &obs_lp)?;
        if !items.is_empty()
            && token_type_of(interp, items.last().unwrap())?.as_deref() != Some("dot")
        {
            add_defect(
                interp,
                &obs_lp,
                "InvalidHeaderDefect",
                Some("missing '.' between words"),
            )?;
        }
        let token = match get_word_impl(interp, &val) {
            Ok((t, rest)) => {
                val = rest;
                last_non_ws_was_dot = false;
                t
            }
            Err(e) if is_header_parse_err(&e) => {
                if !first_cp(&val).is_some_and(is_cfws_leader_cp) {
                    return Err(e);
                }
                let (t, rest) = get_cfws_impl(interp, &val)?;
                val = rest;
                t
            }
            Err(e) => return Err(e),
        };
        list_append(interp, &obs_lp, token)?;
    }

    let items = list_items(interp, &obs_lp)?;
    if !items.is_empty() {
        let tt0 = token_type_of(interp, &items[0])?;
        if tt0.as_deref() == Some("dot")
            || (tt0.as_deref() == Some("cfws")
                && items.len() > 1
                && token_type_of(interp, &items[1])?.as_deref() == Some("dot"))
        {
            add_defect(
                interp,
                &obs_lp,
                "InvalidHeaderDefect",
                Some("Invalid leading '.' in local part"),
            )?;
        }
        let tt_last = token_type_of(interp, items.last().unwrap())?;
        if tt_last.as_deref() == Some("dot")
            || (tt_last.as_deref() == Some("cfws")
                && items.len() > 1
                && token_type_of(interp, &items[items.len() - 2])?.as_deref() == Some("dot"))
        {
            add_defect(
                interp,
                &obs_lp,
                "InvalidHeaderDefect",
                Some("Invalid trailing '.' in local part"),
            )?;
        }
    }
    let defects = interp.get_attr(&obs_lp, "defects")?;
    if interp.truthy_value(&defects)? {
        interp.assign_attr(
            obs_lp.clone(),
            "token_type",
            Value::string("invalid-obs-local-part"),
        )?;
    }
    Ok((obs_lp, val))
}

pub(super) fn get_dtext_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let (ptext_s, rest, had_qp) = get_ptext_to_endchars(value, "[]");
    let ptext = make_terminal(interp, "ValueTerminal", &ptext_s, "ptext")?;
    if had_qp {
        add_defect(
            interp,
            &ptext,
            "ObsoleteHeaderDefect",
            Some("quoted printable found in domain-literal"),
        )?;
    }
    validate_xtext(interp, &ptext)?;
    Ok((ptext, rest))
}

pub(super) fn check_for_early_dl_end_impl(
    interp: &mut Interpreter,
    value: &str,
    domain_literal: &Value,
) -> Result<bool> {
    if !value.is_empty() {
        return Ok(false);
    }
    // Note: CPython 3.12.3 appends the defect directly to `domain_literal` (matching line 1554).
    let defect = crate::builtin_modules::email_errors::make_defect(
        interp,
        "InvalidHeaderDefect",
        Some(Value::string("end of input inside domain-literal")),
    )?;
    list_append(interp, domain_literal, defect)?;
    let end_term = make_terminal(interp, "ValueTerminal", "]", "domain-literal-end")?;
    list_append(interp, domain_literal, end_term)?;
    Ok(true)
}

pub(super) fn get_domain_literal_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let Some(c0) = first_cp(value) else {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    };
    let dl = make_token(interp, "DomainLiteral")?;
    let mut val = value.to_string();
    if is_cfws_leader_cp(c0) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &dl, token)?;
        val = rest;
    }
    if val.is_empty() {
        return Err(raise_header_parse_error(interp, "expected domain-literal"));
    }
    if !val.starts_with('[') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected '[' at start of domain-literal but found '{val}'"),
        ));
    }
    val = val[1..].to_string();
    if check_for_early_dl_end_impl(interp, &val, &dl)? {
        return Ok((dl, val));
    }
    let start_term = make_terminal(interp, "ValueTerminal", "[", "domain-literal-start")?;
    list_append(interp, &dl, start_term)?;
    if first_cp(&val).is_some_and(is_wsp_cp) {
        let (token, rest) = get_fws_impl(interp, &val)?;
        list_append(interp, &dl, token)?;
        val = rest;
    }
    let (token, rest) = get_dtext_impl(interp, &val)?;
    list_append(interp, &dl, token)?;
    val = rest;
    if check_for_early_dl_end_impl(interp, &val, &dl)? {
        return Ok((dl, val));
    }
    if first_cp(&val).is_some_and(is_wsp_cp) {
        let (token, rest) = get_fws_impl(interp, &val)?;
        list_append(interp, &dl, token)?;
        val = rest;
    }
    if check_for_early_dl_end_impl(interp, &val, &dl)? {
        return Ok((dl, val));
    }
    if !val.starts_with(']') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected ']' at end of domain-literal but found '{val}'"),
        ));
    }
    let end_term = make_terminal(interp, "ValueTerminal", "]", "domain-literal-end")?;
    list_append(interp, &dl, end_term)?;
    val = val[1..].to_string();
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &dl, token)?;
        val = rest;
    }
    Ok((dl, val))
}

pub(super) fn get_domain_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let Some(c0) = first_cp(value) else {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    };
    let domain = make_token(interp, "Domain")?;
    let mut val = value.to_string();
    let leader = if is_cfws_leader_cp(c0) {
        let (l, rest) = get_cfws_impl(interp, &val)?;
        val = rest;
        Some(l)
    } else {
        None
    };
    if val.is_empty() {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected domain but found '{val}'"),
        ));
    }
    if val.starts_with('[') {
        let (token, rest) = get_domain_literal_impl(interp, &val)?;
        if let Some(l) = leader {
            list_prepend_one(interp, &token, l)?;
        }
        list_append(interp, &domain, token)?;
        return Ok((domain, rest));
    }
    let (token, rest) = match get_dot_atom_impl(interp, &val) {
        Ok(pair) => pair,
        Err(e) if is_header_parse_err(&e) => get_atom_impl(interp, &val)?,
        Err(e) => return Err(e),
    };
    val = rest;
    if val.starts_with('@') {
        return Err(raise_header_parse_error(interp, "Invalid Domain"));
    }
    if let Some(l) = leader {
        list_prepend_one(interp, &token, l)?;
    }
    list_append(interp, &domain, token)?;
    if val.starts_with('.') {
        add_defect(
            interp,
            &domain,
            "ObsoleteHeaderDefect",
            Some("domain is not a dot-atom (contains CFWS)"),
        )?;
        let items = list_items(interp, &domain)?;
        if !items.is_empty() && token_type_of(interp, &items[0])?.as_deref() == Some("dot-atom") {
            let sub = list_items(interp, &items[0])?;
            list_replace_all(interp, &domain, sub)?;
        }
        let dot = hvp_attr(interp, "DOT")?;
        while val.starts_with('.') {
            list_append(interp, &domain, dot.clone())?;
            let (t, rest) = get_atom_impl(interp, &val[1..])?;
            list_append(interp, &domain, t)?;
            val = rest;
        }
    }
    Ok((domain, val))
}

pub(super) fn get_addr_spec_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let addr_spec = make_token(interp, "AddrSpec")?;
    let (token, rest) = get_local_part_impl(interp, value)?;
    list_append(interp, &addr_spec, token)?;
    let val = rest;
    if !val.starts_with('@') {
        add_defect(
            interp,
            &addr_spec,
            "InvalidHeaderDefect",
            Some("addr-spec local part with no domain"),
        )?;
        return Ok((addr_spec, val));
    }
    let at_term = make_terminal(interp, "ValueTerminal", "@", "address-at-symbol")?;
    list_append(interp, &addr_spec, at_term)?;
    let (dom_tok, rest2) = get_domain_impl(interp, &val[1..])?;
    list_append(interp, &addr_spec, dom_tok)?;
    Ok((addr_spec, rest2))
}

pub(super) fn get_obs_route_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let obs_route = make_token(interp, "ObsRoute")?;
    let list_sep = hvp_attr(interp, "ListSeparator")?;
    let route_marker = hvp_attr(interp, "RouteComponentMarker")?;
    let mut val = value.to_string();

    while let Some(c) = first_cp(&val) {
        if is_cfws_leader_cp(c) {
            let (token, rest) = get_cfws_impl(interp, &val)?;
            list_append(interp, &obs_route, token)?;
            val = rest;
        } else if c == b',' as u32 {
            list_append(interp, &obs_route, list_sep.clone())?;
            val = val[1..].to_string();
        } else {
            break;
        }
    }
    if !val.starts_with('@') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected obs-route domain but found '{val}'"),
        ));
    }
    list_append(interp, &obs_route, route_marker.clone())?;
    let (token, rest) = get_domain_impl(interp, &val[1..])?;
    list_append(interp, &obs_route, token)?;
    val = rest;

    while val.starts_with(',') {
        list_append(interp, &obs_route, list_sep.clone())?;
        val = val[1..].to_string();
        if val.is_empty() {
            break;
        }
        if first_cp(&val).is_some_and(is_cfws_leader_cp) {
            let (token, rest) = get_cfws_impl(interp, &val)?;
            list_append(interp, &obs_route, token)?;
            val = rest;
        }
        if val.starts_with('@') {
            list_append(interp, &obs_route, route_marker.clone())?;
            let (token, rest) = get_domain_impl(interp, &val[1..])?;
            list_append(interp, &obs_route, token)?;
            val = rest;
        }
    }

    if val.is_empty() {
        return Err(raise_header_parse_error(
            interp,
            "end of header while parsing obs-route",
        ));
    }
    if !val.starts_with(':') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected ':' marking end of obs-route but found '{val}'"),
        ));
    }
    let end_term = make_terminal(interp, "ValueTerminal", ":", "end-of-obs-route-marker")?;
    list_append(interp, &obs_route, end_term)?;
    Ok((obs_route, val[1..].to_string()))
}

pub(super) fn get_angle_addr_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let Some(c0) = first_cp(value) else {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    };
    let angle_addr = make_token(interp, "AngleAddr")?;
    let mut val = value.to_string();
    if is_cfws_leader_cp(c0) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &angle_addr, token)?;
        val = rest;
    }
    if !val.starts_with('<') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected angle-addr but found '{val}'"),
        ));
    }
    let start_term = make_terminal(interp, "ValueTerminal", "<", "angle-addr-start")?;
    list_append(interp, &angle_addr, start_term)?;
    val = val[1..].to_string();
    if val.is_empty() {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    }
    if let Some(rest) = val.strip_prefix('>') {
        let end_term = make_terminal(interp, "ValueTerminal", ">", "angle-addr-end")?;
        list_append(interp, &angle_addr, end_term)?;
        add_defect(
            interp,
            &angle_addr,
            "InvalidHeaderDefect",
            Some("null addr-spec in angle-addr"),
        )?;
        return Ok((angle_addr, rest.to_string()));
    }
    let token = match get_addr_spec_impl(interp, &val) {
        Ok((t, rest)) => {
            val = rest;
            t
        }
        Err(e) if is_header_parse_err(&e) => {
            let (route_tok, rest) = match get_obs_route_impl(interp, &val) {
                Ok(pair) => pair,
                Err(e2) if is_header_parse_err(&e2) => {
                    return Err(raise_header_parse_error(
                        interp,
                        &format!("expected addr-spec or obs-route but found '{val}'"),
                    ));
                }
                Err(e2) => return Err(e2),
            };
            add_defect(
                interp,
                &angle_addr,
                "ObsoleteHeaderDefect",
                Some("obsolete route specification in angle-addr"),
            )?;
            list_append(interp, &angle_addr, route_tok)?;
            let (t, rest2) = get_addr_spec_impl(interp, &rest)?;
            val = rest2;
            t
        }
        Err(e) => return Err(e),
    };
    list_append(interp, &angle_addr, token)?;
    if val.starts_with('>') {
        val = val[1..].to_string();
    } else {
        add_defect(
            interp,
            &angle_addr,
            "InvalidHeaderDefect",
            Some("missing trailing '>' on angle-addr"),
        )?;
    }
    let end_term = make_terminal(interp, "ValueTerminal", ">", "angle-addr-end")?;
    list_append(interp, &angle_addr, end_term)?;
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &angle_addr, token)?;
        val = rest;
    }
    Ok((angle_addr, val))
}

pub(super) fn get_display_name_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let display_name = make_token(interp, "DisplayName")?;
    let (token, rest) = get_phrase_impl(interp, value)?;
    let items = list_items(interp, &token)?;
    list_extend(interp, &display_name, Value::list(items))?;
    let tok_defects = interp.get_attr(&token, "defects")?;
    let defects_copy = Value::list(list_items(interp, &tok_defects)?);
    interp.assign_attr(display_name.clone(), "defects", defects_copy)?;
    Ok((display_name, rest))
}

pub(super) fn get_name_addr_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let Some(c0) = first_cp(value) else {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    };
    let name_addr = make_token(interp, "NameAddr")?;
    let mut val = value.to_string();
    let mut leader = None;
    if is_cfws_leader_cp(c0) {
        let (l, rest) = get_cfws_impl(interp, &val)?;
        val = rest;
        if val.is_empty() {
            let l_str = py_str(interp, &l)?;
            return Err(raise_header_parse_error(
                interp,
                &format!("expected name-addr but found '{l_str}'"),
            ));
        }
        leader = Some(l);
    }
    if !val.starts_with('<') {
        if first_cp(&val).is_some_and(is_phrase_end_cp) {
            return Err(raise_header_parse_error(
                interp,
                &format!("expected name-addr but found '{val}'"),
            ));
        }
        let (token, rest) = get_display_name_impl(interp, &val)?;
        val = rest;
        if val.is_empty() {
            let t_str = py_str(interp, &token)?;
            return Err(raise_header_parse_error(
                interp,
                &format!("expected name-addr but found '{t_str}'"),
            ));
        }
        if let Some(l) = leader.take() {
            let first = call_method(interp, &token, "__getitem__", &[Value::int(0)])?;
            list_prepend_one(interp, &first, l)?;
        }
        list_append(interp, &name_addr, token)?;
    }
    let (token, rest) = get_angle_addr_impl(interp, &val)?;
    if let Some(l) = leader {
        list_prepend_one(interp, &token, l)?;
    }
    list_append(interp, &name_addr, token)?;
    Ok((name_addr, rest))
}

pub(super) fn get_mailbox_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let mailbox = make_token(interp, "Mailbox")?;
    let (token, rest) = match get_name_addr_impl(interp, value) {
        Ok(pair) => pair,
        Err(e) if is_header_parse_err(&e) => match get_addr_spec_impl(interp, value) {
            Ok(pair) => pair,
            Err(e2) if is_header_parse_err(&e2) => {
                return Err(raise_header_parse_error(
                    interp,
                    &format!("expected mailbox but found '{value}'"),
                ));
            }
            Err(e2) => return Err(e2),
        },
        Err(e) => return Err(e),
    };
    let all_defects = interp.get_attr(&token, "all_defects")?;
    for d in &list_items(interp, &all_defects)? {
        if is_error_instance(interp, d, "InvalidHeaderDefect")? {
            interp.assign_attr(
                mailbox.clone(),
                "token_type",
                Value::string("invalid-mailbox"),
            )?;
            break;
        }
    }
    list_append(interp, &mailbox, token)?;
    Ok((mailbox, rest))
}

pub(super) fn get_invalid_mailbox_impl(
    interp: &mut Interpreter,
    value: &str,
    endchars: &str,
) -> Result<(Value, String)> {
    let invalid_mb = make_token(interp, "InvalidMailbox")?;
    let mut val = value.to_string();
    while let Some(c) = first_cp(&val) {
        if (c < 0x80 && endchars.as_bytes().contains(&(c as u8)))
            || (c >= 0x80 && code_points(endchars).any(|(_, _, ecp)| ecp == c))
        {
            break;
        }
        if is_phrase_end_cp(c) {
            let term = make_terminal(
                interp,
                "ValueTerminal",
                first_cp_slice(&val),
                "misplaced-special",
            )?;
            list_append(interp, &invalid_mb, term)?;
            val = drop_first_cp(&val).to_string();
        } else {
            let (token, rest) = get_phrase_impl(interp, &val)?;
            list_append(interp, &invalid_mb, token)?;
            val = rest;
        }
    }
    Ok((invalid_mb, val))
}

pub(super) fn get_mailbox_list_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let mailbox_list = make_token(interp, "MailboxList")?;
    let list_sep = hvp_attr(interp, "ListSeparator")?;
    let mut val = value.to_string();
    while !val.is_empty() && !val.starts_with(';') {
        match get_mailbox_impl(interp, &val) {
            Ok((token, rest)) => {
                list_append(interp, &mailbox_list, token)?;
                val = rest;
            }
            Err(e) if is_header_parse_err(&e) => {
                if first_cp(&val).is_some_and(is_cfws_leader_cp) {
                    let (leader, rest) = get_cfws_impl(interp, &val)?;
                    val = rest;
                    if val.is_empty() || val.starts_with(',') || val.starts_with(';') {
                        list_append(interp, &mailbox_list, leader)?;
                        add_defect(
                            interp,
                            &mailbox_list,
                            "ObsoleteHeaderDefect",
                            Some("empty element in mailbox-list"),
                        )?;
                    } else {
                        let (token, rest2) = get_invalid_mailbox_impl(interp, &val, ",;")?;
                        val = rest2;
                        list_prepend_one(interp, &token, leader)?;
                        list_append(interp, &mailbox_list, token)?;
                        add_defect(
                            interp,
                            &mailbox_list,
                            "InvalidHeaderDefect",
                            Some("invalid mailbox in mailbox-list"),
                        )?;
                    }
                } else if val.starts_with(',') {
                    add_defect(
                        interp,
                        &mailbox_list,
                        "ObsoleteHeaderDefect",
                        Some("empty element in mailbox-list"),
                    )?;
                } else {
                    let (token, rest) = get_invalid_mailbox_impl(interp, &val, ",;")?;
                    val = rest;
                    list_append(interp, &mailbox_list, token)?;
                    add_defect(
                        interp,
                        &mailbox_list,
                        "InvalidHeaderDefect",
                        Some("invalid mailbox in mailbox-list"),
                    )?;
                }
            }
            Err(e) => return Err(e),
        }
        if !val.is_empty() && !val.starts_with(',') && !val.starts_with(';') {
            let mailbox = call_method(interp, &mailbox_list, "__getitem__", &[Value::int(-1)])?;
            interp.assign_attr(
                mailbox.clone(),
                "token_type",
                Value::string("invalid-mailbox"),
            )?;
            let (token, rest) = get_invalid_mailbox_impl(interp, &val, ",;")?;
            val = rest;
            list_extend(interp, &mailbox, token)?;
            add_defect(
                interp,
                &mailbox_list,
                "InvalidHeaderDefect",
                Some("invalid mailbox in mailbox-list"),
            )?;
        }
        if val.starts_with(',') {
            list_append(interp, &mailbox_list, list_sep.clone())?;
            val = val[1..].to_string();
        }
    }
    Ok((mailbox_list, val))
}

pub(super) fn get_group_list_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let group_list = make_token(interp, "GroupList")?;
    if value.is_empty() {
        add_defect(
            interp,
            &group_list,
            "InvalidHeaderDefect",
            Some("end of header before group-list"),
        )?;
        return Ok((group_list, String::new()));
    }
    let mut val = value.to_string();
    let mut leader = None;
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (l, rest) = get_cfws_impl(interp, &val)?;
        val = rest;
        if val.is_empty() {
            add_defect(
                interp,
                &group_list,
                "InvalidHeaderDefect",
                Some("end of header in group-list"),
            )?;
            list_append(interp, &group_list, l)?;
            return Ok((group_list, val));
        }
        if val.starts_with(';') {
            list_append(interp, &group_list, l)?;
            return Ok((group_list, val));
        }
        leader = Some(l);
    }
    let (token, rest) = get_mailbox_list_impl(interp, &val)?;
    val = rest;
    let all_mbs = interp.get_attr(&token, "all_mailboxes")?;
    if list_items(interp, &all_mbs)?.is_empty() {
        if let Some(l) = leader {
            list_append(interp, &group_list, l)?;
        }
        list_extend(interp, &group_list, token)?;
        add_defect(
            interp,
            &group_list,
            "ObsoleteHeaderDefect",
            Some("group-list with empty entries"),
        )?;
        return Ok((group_list, val));
    }
    if let Some(l) = leader {
        list_prepend_one(interp, &token, l)?;
    }
    list_append(interp, &group_list, token)?;
    Ok((group_list, val))
}

pub(super) fn get_group_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let group = make_token(interp, "Group")?;
    let (token, rest) = get_display_name_impl(interp, value)?;
    let mut val = rest;
    if !val.starts_with(':') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected ':' at end of group display name but found '{val}'"),
        ));
    }
    list_append(interp, &group, token)?;
    let colon = make_terminal(
        interp,
        "ValueTerminal",
        ":",
        "group-display-name-terminator",
    )?;
    list_append(interp, &group, colon)?;
    val = val[1..].to_string();
    if let Some(rest) = val.strip_prefix(';') {
        let semi = make_terminal(interp, "ValueTerminal", ";", "group-terminator")?;
        list_append(interp, &group, semi)?;
        return Ok((group, rest.to_string()));
    }
    let (gl_tok, rest) = get_group_list_impl(interp, &val)?;
    list_append(interp, &group, gl_tok)?;
    val = rest;
    if val.is_empty() {
        add_defect(
            interp,
            &group,
            "InvalidHeaderDefect",
            Some("end of header in group"),
        )?;
    } else if !val.starts_with(';') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected ';' at end of group but found {val}"),
        ));
    }
    let semi = make_terminal(interp, "ValueTerminal", ";", "group-terminator")?;
    list_append(interp, &group, semi)?;
    if !val.is_empty() {
        val = val[1..].to_string();
    }
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (cfws, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &group, cfws)?;
        val = rest;
    }
    Ok((group, val))
}

pub(super) fn get_address_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let address = make_token(interp, "Address")?;
    let (token, rest) = match get_group_impl(interp, value) {
        Ok(pair) => pair,
        Err(e) if is_header_parse_err(&e) => match get_mailbox_impl(interp, value) {
            Ok(pair) => pair,
            Err(e2) if is_header_parse_err(&e2) => {
                return Err(raise_header_parse_error(
                    interp,
                    &format!("expected address but found '{value}'"),
                ));
            }
            Err(e2) => return Err(e2),
        },
        Err(e) => return Err(e),
    };
    list_append(interp, &address, token)?;
    Ok((address, rest))
}

pub(super) fn get_address_list_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let address_list = make_token(interp, "AddressList")?;
    let list_sep = hvp_attr(interp, "ListSeparator")?;
    let mut val = value.to_string();
    while !val.is_empty() {
        match get_address_impl(interp, &val) {
            Ok((token, rest)) => {
                list_append(interp, &address_list, token)?;
                val = rest;
            }
            Err(e) if is_header_parse_err(&e) => {
                if first_cp(&val).is_some_and(is_cfws_leader_cp) {
                    let (leader, rest) = get_cfws_impl(interp, &val)?;
                    val = rest;
                    if val.is_empty() || val.starts_with(',') {
                        list_append(interp, &address_list, leader)?;
                        add_defect(
                            interp,
                            &address_list,
                            "ObsoleteHeaderDefect",
                            Some("address-list entry with no content"),
                        )?;
                    } else {
                        let (token, rest2) = get_invalid_mailbox_impl(interp, &val, ",")?;
                        val = rest2;
                        list_prepend_one(interp, &token, leader)?;
                        let addr = make_token_with_items(interp, "Address", vec![token])?;
                        list_append(interp, &address_list, addr)?;
                        add_defect(
                            interp,
                            &address_list,
                            "InvalidHeaderDefect",
                            Some("invalid address in address-list"),
                        )?;
                    }
                } else if val.starts_with(',') {
                    add_defect(
                        interp,
                        &address_list,
                        "ObsoleteHeaderDefect",
                        Some("empty element in address-list"),
                    )?;
                } else {
                    let (token, rest) = get_invalid_mailbox_impl(interp, &val, ",")?;
                    val = rest;
                    let addr = make_token_with_items(interp, "Address", vec![token])?;
                    list_append(interp, &address_list, addr)?;
                    add_defect(
                        interp,
                        &address_list,
                        "InvalidHeaderDefect",
                        Some("invalid address in address-list"),
                    )?;
                }
            }
            Err(e) => return Err(e),
        }
        if !val.is_empty() && !val.starts_with(',') {
            let last_addr = call_method(interp, &address_list, "__getitem__", &[Value::int(-1)])?;
            let mailbox = call_method(interp, &last_addr, "__getitem__", &[Value::int(0)])?;
            interp.assign_attr(
                mailbox.clone(),
                "token_type",
                Value::string("invalid-mailbox"),
            )?;
            let (token, rest) = get_invalid_mailbox_impl(interp, &val, ",")?;
            val = rest;
            list_extend(interp, &mailbox, token)?;
            add_defect(
                interp,
                &address_list,
                "InvalidHeaderDefect",
                Some("invalid address in address-list"),
            )?;
        }
        if !val.is_empty() {
            list_append(interp, &address_list, list_sep.clone())?;
            val = val[1..].to_string();
        }
    }
    Ok((address_list, val))
}

pub(super) fn get_no_fold_literal_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let nfl = make_token(interp, "NoFoldLiteral")?;
    if value.is_empty() {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected no-fold-literal but found '{value}'"),
        ));
    }
    if !value.starts_with('[') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected '[' at the start of no-fold-literal but found '{value}'"),
        ));
    }
    let start_term = make_terminal(interp, "ValueTerminal", "[", "no-fold-literal-start")?;
    list_append(interp, &nfl, start_term)?;
    let (token, rest) = get_dtext_impl(interp, &value[1..])?;
    list_append(interp, &nfl, token)?;
    if !rest.starts_with(']') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected ']' at the end of no-fold-literal but found '{rest}'"),
        ));
    }
    let end_term = make_terminal(interp, "ValueTerminal", "]", "no-fold-literal-end")?;
    list_append(interp, &nfl, end_term)?;
    Ok((nfl, rest[1..].to_string()))
}

pub(super) fn get_msg_id_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let msg_id = make_token(interp, "MsgID")?;
    let mut val = value.to_string();
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &msg_id, token)?;
        val = rest;
    }
    if !val.starts_with('<') {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected msg-id but found '{val}'"),
        ));
    }
    let start_term = make_terminal(interp, "ValueTerminal", "<", "msg-id-start")?;
    list_append(interp, &msg_id, start_term)?;
    val = val[1..].to_string();

    let left_tok = match get_dot_atom_text_impl(interp, &val) {
        Ok((t, rest)) => {
            val = rest;
            t
        }
        Err(e) if is_header_parse_err(&e) => match get_obs_local_part_impl(interp, &val) {
            Ok((t, rest)) => {
                val = rest;
                add_defect(
                    interp,
                    &msg_id,
                    "ObsoleteHeaderDefect",
                    Some("obsolete id-left in msg-id"),
                )?;
                t
            }
            Err(e2) if is_header_parse_err(&e2) => {
                return Err(raise_header_parse_error(
                    interp,
                    &format!("expected dot-atom-text or obs-id-left but found '{val}'"),
                ));
            }
            Err(e2) => return Err(e2),
        },
        Err(e) => return Err(e),
    };
    list_append(interp, &msg_id, left_tok)?;
    if !val.starts_with('@') {
        add_defect(
            interp,
            &msg_id,
            "InvalidHeaderDefect",
            Some("msg-id with no id-right"),
        )?;
        if val.starts_with('>') {
            let end_term = make_terminal(interp, "ValueTerminal", ">", "msg-id-end")?;
            list_append(interp, &msg_id, end_term)?;
            val = val[1..].to_string();
        }
        return Ok((msg_id, val));
    }
    let at_term = make_terminal(interp, "ValueTerminal", "@", "address-at-symbol")?;
    list_append(interp, &msg_id, at_term)?;
    val = val[1..].to_string();

    let right_tok = match get_dot_atom_text_impl(interp, &val) {
        Ok((t, rest)) => {
            val = rest;
            t
        }
        Err(e) if is_header_parse_err(&e) => match get_no_fold_literal_impl(interp, &val) {
            Ok((t, rest)) => {
                val = rest;
                t
            }
            Err(e2) if is_header_parse_err(&e2) => match get_domain_impl(interp, &val) {
                Ok((t, rest)) => {
                    val = rest;
                    add_defect(
                        interp,
                        &msg_id,
                        "ObsoleteHeaderDefect",
                        Some("obsolete id-right in msg-id"),
                    )?;
                    t
                }
                Err(e3) if is_header_parse_err(&e3) => {
                    return Err(raise_header_parse_error(
                        interp,
                        &format!(
                            "expected dot-atom-text, no-fold-literal or obs-id-right but found '{val}'"
                        ),
                    ));
                }
                Err(e3) => return Err(e3),
            },
            Err(e2) => return Err(e2),
        },
        Err(e) => return Err(e),
    };
    list_append(interp, &msg_id, right_tok)?;
    if val.starts_with('>') {
        val = val[1..].to_string();
    } else {
        add_defect(
            interp,
            &msg_id,
            "InvalidHeaderDefect",
            Some("missing trailing '>' on msg-id"),
        )?;
    }
    let end_term = make_terminal(interp, "ValueTerminal", ">", "msg-id-end")?;
    list_append(interp, &msg_id, end_term)?;
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (cfws, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &msg_id, cfws)?;
        val = rest;
    }
    Ok((msg_id, val))
}

pub(super) fn parse_message_id_impl(interp: &mut Interpreter, value: &str) -> Result<Value> {
    let message_id = make_token(interp, "MessageID")?;
    match get_msg_id_impl(interp, value) {
        Ok((token, rest)) => {
            list_append(interp, &message_id, token)?;
            if !rest.is_empty() {
                let r = py_repr(interp, &Value::string(&rest))?;
                add_defect(
                    interp,
                    &message_id,
                    "InvalidHeaderDefect",
                    Some(&format!("Unexpected {r}")),
                )?;
            }
            Ok(message_id)
        }
        Err(e) if is_header_parse_err(&e) => {
            let ex_repr = match e.kind() {
                crate::error::PyErrorKind::Raised(v) => py_repr(interp, v)?,
                _ => format!("HeaderParseError({e:?})"),
            };
            let tok = get_unstructured_impl(interp, value)?;
            let inv_cls = hvp_attr(interp, "InvalidMessageID")?;
            let inv = call_pos(interp, inv_cls, &[tok])?;
            add_defect(
                interp,
                &inv,
                "InvalidHeaderDefect",
                Some(&format!("Invalid msg-id: {ex_repr}")),
            )?;
            Ok(inv)
        }
        Err(e) => Err(e),
    }
}

pub(super) fn parse_mime_version_impl(interp: &mut Interpreter, value: &str) -> Result<Value> {
    let mv = make_token(interp, "MIMEVersion")?;
    if value.is_empty() {
        add_defect(
            interp,
            &mv,
            "HeaderMissingRequiredValue",
            Some("Missing MIME version number (eg: 1.0)"),
        )?;
        return Ok(mv);
    }
    let mut val = value.to_string();
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &mv, token)?;
        val = rest;
        if val.is_empty() {
            add_defect(
                interp,
                &mv,
                "HeaderMissingRequiredValue",
                Some("Expected MIME version number but found only CFWS"),
            )?;
        }
    }
    let (digits_s, rest) = take_while_cp(&val, |c| c != b'.' as u32 && !is_cfws_leader_cp(c));
    let digits = digits_s.to_string();
    val = rest.to_string();

    let mut has_major = false;
    if digits.is_empty() || !code_points(&digits).all(|(_, _, cp)| is_ascii_digit_cp(cp)) {
        let r = py_repr(interp, &Value::string(&digits))?;
        add_defect(
            interp,
            &mv,
            "InvalidHeaderDefect",
            Some(&format!("Expected MIME major version number but found {r}")),
        )?;
        let term = make_terminal(interp, "ValueTerminal", &digits, "xtext")?;
        list_append(interp, &mv, term)?;
    } else {
        let maj_val = call_pos(
            interp,
            Value::builtin_function("int"),
            &[Value::string(&digits)],
        )?;
        interp.assign_attr(mv.clone(), "major", maj_val)?;
        has_major = true;
        let term = make_terminal(interp, "ValueTerminal", &digits, "digits")?;
        list_append(interp, &mv, term)?;
    }
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &mv, token)?;
        val = rest;
    }
    if !val.starts_with('.') {
        if has_major {
            add_defect(
                interp,
                &mv,
                "InvalidHeaderDefect",
                Some("Incomplete MIME version; found only major number"),
            )?;
        }
        if !val.is_empty() {
            let term = make_terminal(interp, "ValueTerminal", &val, "xtext")?;
            list_append(interp, &mv, term)?;
        }
        return Ok(mv);
    }
    let sep = make_terminal(interp, "ValueTerminal", ".", "version-separator")?;
    list_append(interp, &mv, sep)?;
    val = val[1..].to_string();
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &mv, token)?;
        val = rest;
    }
    if val.is_empty() {
        if has_major {
            add_defect(
                interp,
                &mv,
                "InvalidHeaderDefect",
                Some("Incomplete MIME version; found only major number"),
            )?;
        }
        return Ok(mv);
    }
    let (digits2_s, rest2) = take_while_cp(&val, |c| !is_cfws_leader_cp(c));
    let digits2 = digits2_s.to_string();
    val = rest2.to_string();
    if digits2.is_empty() || !code_points(&digits2).all(|(_, _, cp)| is_ascii_digit_cp(cp)) {
        let r = py_repr(interp, &Value::string(&digits2))?;
        add_defect(
            interp,
            &mv,
            "InvalidHeaderDefect",
            Some(&format!("Expected MIME minor version number but found {r}")),
        )?;
        let term = make_terminal(interp, "ValueTerminal", &digits2, "xtext")?;
        list_append(interp, &mv, term)?;
    } else {
        let min_val = call_pos(
            interp,
            Value::builtin_function("int"),
            &[Value::string(&digits2)],
        )?;
        interp.assign_attr(mv.clone(), "minor", min_val)?;
        let term = make_terminal(interp, "ValueTerminal", &digits2, "digits")?;
        list_append(interp, &mv, term)?;
    }
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &mv, token)?;
        val = rest;
    }
    if !val.is_empty() {
        add_defect(
            interp,
            &mv,
            "InvalidHeaderDefect",
            Some("Excess non-CFWS text after MIME version"),
        )?;
        let term = make_terminal(interp, "ValueTerminal", &val, "xtext")?;
        list_append(interp, &mv, term)?;
    }
    Ok(mv)
}

pub(super) fn get_invalid_parameter_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let inv = make_token(interp, "InvalidParameter")?;
    let mut val = value.to_string();
    while let Some(c) = first_cp(&val) {
        if c == b';' as u32 {
            break;
        }
        if is_phrase_end_cp(c) {
            let term = make_terminal(
                interp,
                "ValueTerminal",
                first_cp_slice(&val),
                "misplaced-special",
            )?;
            list_append(interp, &inv, term)?;
            val = drop_first_cp(&val).to_string();
        } else {
            let (token, rest) = get_phrase_impl(interp, &val)?;
            list_append(interp, &inv, token)?;
            val = rest;
        }
    }
    Ok((inv, val))
}

pub(super) fn get_ttext_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let (ttext_s, rest) = take_while_cp(value, |c| !is_token_end_cp(c));
    if ttext_s.is_empty() {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected ttext but found '{value}'"),
        ));
    }
    let ttext = make_terminal(interp, "ValueTerminal", ttext_s, "ttext")?;
    validate_xtext(interp, &ttext)?;
    Ok((ttext, rest.to_string()))
}

pub(super) fn get_token_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let mtoken = make_token(interp, "Token")?;
    let mut val = value.to_string();
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &mtoken, token)?;
        val = rest;
    }
    if first_cp(&val).is_some_and(is_token_end_cp) {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected token but found '{val}'"),
        ));
    }
    let (token, rest) = get_ttext_impl(interp, &val)?;
    list_append(interp, &mtoken, token)?;
    val = rest;
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &mtoken, token)?;
        val = rest;
    }
    Ok((mtoken, val))
}

pub(super) fn get_attrtext_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let (at_s, rest) = take_while_cp(value, |c| !is_attribute_end_cp(c));
    if at_s.is_empty() {
        let r = py_repr(interp, &Value::string(value))?;
        return Err(raise_header_parse_error(
            interp,
            &format!("expected attrtext but found {r}"),
        ));
    }
    let attrtext = make_terminal(interp, "ValueTerminal", at_s, "attrtext")?;
    validate_xtext(interp, &attrtext)?;
    Ok((attrtext, rest.to_string()))
}

pub(super) fn get_attribute_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let attribute = make_token(interp, "Attribute")?;
    let mut val = value.to_string();
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &attribute, token)?;
        val = rest;
    }
    if first_cp(&val).is_some_and(is_attribute_end_cp) {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected token but found '{val}'"),
        ));
    }
    let (token, rest) = get_attrtext_impl(interp, &val)?;
    list_append(interp, &attribute, token)?;
    val = rest;
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &attribute, token)?;
        val = rest;
    }
    Ok((attribute, val))
}

pub(super) fn get_extended_attrtext_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let (at_s, rest) = take_while_cp(value, |c| !is_extended_attribute_end_cp(c));
    if at_s.is_empty() {
        let r = py_repr(interp, &Value::string(value))?;
        return Err(raise_header_parse_error(
            interp,
            &format!("expected extended attrtext but found {r}"),
        ));
    }
    let attrtext = make_terminal(interp, "ValueTerminal", at_s, "extended-attrtext")?;
    validate_xtext(interp, &attrtext)?;
    Ok((attrtext, rest.to_string()))
}

pub(super) fn get_extended_attribute_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<(Value, String)> {
    let attribute = make_token(interp, "Attribute")?;
    let mut val = value.to_string();
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &attribute, token)?;
        val = rest;
    }
    if first_cp(&val).is_some_and(is_extended_attribute_end_cp) {
        return Err(raise_header_parse_error(
            interp,
            &format!("expected token but found '{val}'"),
        ));
    }
    let (token, rest) = get_extended_attrtext_impl(interp, &val)?;
    list_append(interp, &attribute, token)?;
    val = rest;
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (token, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &attribute, token)?;
        val = rest;
    }
    Ok((attribute, val))
}

pub(super) fn get_section_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let section = make_token(interp, "Section")?;
    if !value.starts_with('*') {
        return Err(raise_header_parse_error(
            interp,
            &format!("Expected section but found {value}"),
        ));
    }
    let marker = make_terminal(interp, "ValueTerminal", "*", "section-marker")?;
    list_append(interp, &section, marker)?;
    let rest0 = &value[1..];
    if !first_cp(rest0).is_some_and(is_ascii_digit_cp) {
        return Err(raise_header_parse_error(
            interp,
            &format!("Expected section number but found {rest0}"),
        ));
    }
    let (digits_s, rest) = take_while_cp(rest0, is_ascii_digit_cp);
    if digits_s.starts_with('0') && digits_s != "0" {
        add_defect(
            interp,
            &section,
            "InvalidHeaderDefect",
            Some("section number has an invalid leading 0"),
        )?;
    }
    let num_val = call_pos(
        interp,
        Value::builtin_function("int"),
        &[Value::string(digits_s)],
    )?;
    interp.assign_attr(section.clone(), "number", num_val)?;
    let dterm = make_terminal(interp, "ValueTerminal", digits_s, "digits")?;
    list_append(interp, &section, dterm)?;
    Ok((section, rest.to_string()))
}

pub(super) fn get_value_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let v = make_token(interp, "Value")?;
    if value.is_empty() {
        return Err(raise_header_parse_error(
            interp,
            "Expected value but found end of string",
        ));
    }
    let mut val = value.to_string();
    let leader = if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (l, rest) = get_cfws_impl(interp, &val)?;
        val = rest;
        Some(l)
    } else {
        None
    };
    if val.is_empty() {
        let l_str = leader
            .as_ref()
            .map(|l| py_str(interp, l))
            .transpose()?
            .unwrap_or_default();
        return Err(raise_header_parse_error(
            interp,
            &format!("Expected value but found only {l_str}"),
        ));
    }
    let (token, rest) = if val.starts_with('"') {
        get_quoted_string_impl(interp, &val)?
    } else {
        get_extended_attribute_impl(interp, &val)?
    };
    if let Some(l) = leader {
        list_prepend_one(interp, &token, l)?;
    }
    list_append(interp, &v, token)?;
    Ok((v, rest))
}

pub(super) fn get_parameter_impl(interp: &mut Interpreter, value: &str) -> Result<(Value, String)> {
    let param = make_token(interp, "Parameter")?;
    let (token, rest) = get_attribute_impl(interp, value)?;
    let mut val = rest;
    list_append(interp, &param, token.clone())?;
    if val.is_empty() || val.starts_with(';') {
        let t_str = py_str(interp, &token)?;
        add_defect(
            interp,
            &param,
            "InvalidHeaderDefect",
            Some(&format!("Parameter contains name ({t_str}) but no value")),
        )?;
        return Ok((param, val));
    }
    let mut extended = false;
    if val.starts_with('*') {
        match get_section_impl(interp, &val) {
            Ok((sec, rest)) => {
                interp.assign_attr(param.clone(), "sectioned", Value::bool_(true))?;
                list_append(interp, &param, sec)?;
                val = rest;
            }
            Err(e) if is_header_parse_err(&e) => {}
            Err(e) => return Err(e),
        }
        if val.is_empty() {
            return Err(raise_header_parse_error(interp, "Incomplete parameter"));
        }
        if val.starts_with('*') {
            let star = make_terminal(interp, "ValueTerminal", "*", "extended-parameter-marker")?;
            list_append(interp, &param, star)?;
            val = val[1..].to_string();
            interp.assign_attr(param.clone(), "extended", Value::bool_(true))?;
            extended = true;
        }
    }
    if !val.starts_with('=') {
        return Err(raise_header_parse_error(
            interp,
            "Parameter not followed by '='",
        ));
    }
    let eq_term = make_terminal(interp, "ValueTerminal", "=", "parameter-separator")?;
    list_append(interp, &param, eq_term)?;
    val = val[1..].to_string();
    if first_cp(&val).is_some_and(is_cfws_leader_cp) {
        let (cfws, rest) = get_cfws_impl(interp, &val)?;
        list_append(interp, &param, cfws)?;
        val = rest;
    }

    let mut remainder: Option<String> = None;
    let mut appendto = param.clone();

    if extended && val.starts_with('"') {
        let (qstring, rem) = get_quoted_string_impl(interp, &val)?;
        let inner_val = interp.get_attr(&qstring, "stripped_value")?;
        let inner_str = if inner_val.is_none() {
            String::new()
        } else {
            py_str(interp, &inner_val)?
        };
        let sec_num = interp
            .get_attr(&param, "section_number")?
            .as_int()
            .unwrap_or(0);
        let mut semi_valid = false;
        if sec_num == 0 {
            if inner_str.starts_with('\'') {
                semi_valid = true;
            } else if let Ok((_, r)) = get_attrtext_impl(interp, &inner_str)
                && r.starts_with('\'')
            {
                semi_valid = true;
            }
        } else if let Ok((_, r)) = get_extended_attrtext_impl(interp, &inner_str)
            && r.is_empty()
        {
            semi_valid = true;
        }
        if semi_valid {
            add_defect(
                interp,
                &param,
                "InvalidHeaderDefect",
                Some("Quoted string value for extended parameter is invalid"),
            )?;
            list_append(interp, &param, qstring.clone())?;
            for t in list_items(interp, &qstring)? {
                if token_type_of(interp, &t)?.as_deref() == Some("bare-quoted-string") {
                    list_replace_all(interp, &t, Vec::new())?;
                    appendto = t;
                    break;
                }
            }
            val = inner_str;
            remainder = Some(rem);
        } else {
            add_defect(
                interp,
                &param,
                "InvalidHeaderDefect",
                Some(
                    "Parameter marked as extended but appears to have a quoted string value that is non-encoded",
                ),
            )?;
        }
    }

    let token_opt = if val.starts_with('\'') {
        None
    } else {
        let (t, rest) = get_value_impl(interp, &val)?;
        val = rest;
        Some(t)
    };

    let sec_num = interp
        .get_attr(&param, "section_number")?
        .as_int()
        .unwrap_or(0);
    if !extended || sec_num > 0 {
        if !val.starts_with('\'') {
            if let Some(t) = token_opt {
                list_append(interp, &appendto, t)?;
            }
            if let Some(rem) = remainder {
                val = rem;
            }
            return Ok((param, val));
        }
        add_defect(
            interp,
            &param,
            "InvalidHeaderDefect",
            Some(
                "Apparent initial-extended-value but attribute was not marked as extended or was not initial section",
            ),
        )?;
    }

    if val.is_empty() {
        add_defect(
            interp,
            &param,
            "InvalidHeaderDefect",
            Some("Missing required charset/lang delimiters"),
        )?;
        if let Some(t) = token_opt {
            list_append(interp, &appendto, t)?;
        }
        if remainder.is_none() {
            return Ok((param, val));
        }
    } else {
        if let Some(tok) = token_opt {
            let children = list_items(interp, &tok)?;
            let mut chosen = None;
            for t in children {
                let is_ext = token_type_of(interp, &t)?.as_deref() == Some("extended-attrtext");
                chosen = Some(t);
                if is_ext {
                    break;
                }
            }
            if let Some(t) = chosen {
                list_append(interp, &appendto, t.clone())?;
                let cs_val = interp.get_attr(&t, "value")?;
                interp.assign_attr(param.clone(), "charset", cs_val)?;
            }
        }
        if !val.starts_with('\'') {
            let r = py_repr(interp, &Value::string(&val))?;
            return Err(raise_header_parse_error(
                interp,
                &format!("Expected RFC2231 char/lang encoding delimiter, but found {r}"),
            ));
        }
        let d1 = make_terminal(interp, "ValueTerminal", "'", "RFC2231-delimiter")?;
        list_append(interp, &appendto, d1)?;
        val = val[1..].to_string();
        if !val.is_empty() && !val.starts_with('\'') {
            let (ltok, rest) = get_attrtext_impl(interp, &val)?;
            list_append(interp, &appendto, ltok.clone())?;
            let lval = interp.get_attr(&ltok, "value")?;
            interp.assign_attr(param.clone(), "lang", lval)?;
            val = rest;
            if !val.starts_with('\'') {
                return Err(raise_header_parse_error(
                    interp,
                    &format!("Expected RFC2231 char/lang encoding delimiter, but found {val}"),
                ));
            }
        }
        let d2 = make_terminal(interp, "ValueTerminal", "'", "RFC2231-delimiter")?;
        list_append(interp, &appendto, d2)?;
        if !val.is_empty() {
            val = val[1..].to_string();
        }
    }

    let final_tok = if remainder.is_some() {
        let v = make_token(interp, "Value")?;
        while !val.is_empty() {
            let t = if first_cp(&val).is_some_and(is_wsp_cp) {
                let (t, rest) = get_fws_impl(interp, &val)?;
                val = rest;
                t
            } else if val.starts_with('"') {
                val = val[1..].to_string();
                make_terminal(interp, "ValueTerminal", "\"", "DQUOTE")?
            } else {
                let (t, rest) = get_qcontent_impl(interp, &val)?;
                val = rest;
                t
            };
            list_append(interp, &v, t)?;
        }
        v
    } else {
        let (t, rest) = get_value_impl(interp, &val)?;
        val = rest;
        t
    };
    list_append(interp, &appendto, final_tok)?;
    if let Some(rem) = remainder {
        val = rem;
    }
    Ok((param, val))
}

pub(super) fn parse_mime_parameters_impl(interp: &mut Interpreter, value: &str) -> Result<Value> {
    let mp = make_token(interp, "MimeParameters")?;
    let mut val = value.to_string();
    while !val.is_empty() {
        match get_parameter_impl(interp, &val) {
            Ok((token, rest)) => {
                list_append(interp, &mp, token)?;
                val = rest;
            }
            Err(e) if is_header_parse_err(&e) => {
                let leader = if first_cp(&val).is_some_and(is_cfws_leader_cp) {
                    let (l, rest) = get_cfws_impl(interp, &val)?;
                    val = rest;
                    Some(l)
                } else {
                    None
                };
                if val.is_empty() {
                    if let Some(l) = leader {
                        list_append(interp, &mp, l)?;
                    }
                    return Ok(mp);
                }
                if val.starts_with(';') {
                    if let Some(l) = leader {
                        list_append(interp, &mp, l)?;
                    }
                    add_defect(
                        interp,
                        &mp,
                        "InvalidHeaderDefect",
                        Some("parameter entry with no content"),
                    )?;
                } else {
                    let (token, rest) = get_invalid_parameter_impl(interp, &val)?;
                    val = rest;
                    if let Some(l) = leader {
                        list_prepend_one(interp, &token, l)?;
                    }
                    list_append(interp, &mp, token.clone())?;
                    let tr = py_repr(interp, &token)?;
                    add_defect(
                        interp,
                        &mp,
                        "InvalidHeaderDefect",
                        Some(&format!("invalid parameter {tr}")),
                    )?;
                }
            }
            Err(e) => return Err(e),
        }
        if !val.is_empty() && !val.starts_with(';') {
            let param = call_method(interp, &mp, "__getitem__", &[Value::int(-1)])?;
            interp.assign_attr(
                param.clone(),
                "token_type",
                Value::string("invalid-parameter"),
            )?;
            let (token, rest) = get_invalid_parameter_impl(interp, &val)?;
            val = rest;
            list_extend(interp, &param, token.clone())?;
            let tr = py_repr(interp, &token)?;
            add_defect(
                interp,
                &mp,
                "InvalidHeaderDefect",
                Some(&format!("parameter with invalid trailing text {tr}")),
            )?;
        }
        if !val.is_empty() {
            let semi = make_terminal(interp, "ValueTerminal", ";", "parameter-separator")?;
            list_append(interp, &mp, semi)?;
            val = val[1..].to_string();
        }
    }
    Ok(mp)
}

pub(super) fn find_mime_parameters_impl(
    interp: &mut Interpreter,
    tokenlist: &Value,
    value: &str,
) -> Result<()> {
    let mut val = value.to_string();
    while let Some(c) = first_cp(&val) {
        if c == b';' as u32 {
            break;
        }
        if is_phrase_end_cp(c) {
            let term = make_terminal(
                interp,
                "ValueTerminal",
                first_cp_slice(&val),
                "misplaced-special",
            )?;
            list_append(interp, tokenlist, term)?;
            val = drop_first_cp(&val).to_string();
        } else {
            let (token, rest) = get_phrase_impl(interp, &val)?;
            list_append(interp, tokenlist, token)?;
            val = rest;
        }
    }
    if val.is_empty() {
        return Ok(());
    }
    let semi = make_terminal(interp, "ValueTerminal", ";", "parameter-separator")?;
    list_append(interp, tokenlist, semi)?;
    let params = parse_mime_parameters_impl(interp, &val[1..])?;
    list_append(interp, tokenlist, params)?;
    Ok(())
}

pub(super) fn parse_content_type_header_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<Value> {
    let ctype = make_token(interp, "ContentType")?;
    if value.is_empty() {
        add_defect(
            interp,
            &ctype,
            "HeaderMissingRequiredValue",
            Some("Missing content type specification"),
        )?;
        return Ok(ctype);
    }
    let (token, rest) = match get_token_impl(interp, value) {
        Ok(pair) => pair,
        Err(e) if is_header_parse_err(&e) => {
            let r = py_repr(interp, &Value::string(value))?;
            add_defect(
                interp,
                &ctype,
                "InvalidHeaderDefect",
                Some(&format!("Expected content maintype but found {r}")),
            )?;
            find_mime_parameters_impl(interp, &ctype, value)?;
            return Ok(ctype);
        }
        Err(e) => return Err(e),
    };
    list_append(interp, &ctype, token.clone())?;
    let mut val = rest;
    if !val.starts_with('/') {
        add_defect(
            interp,
            &ctype,
            "InvalidHeaderDefect",
            Some("Invalid content type"),
        )?;
        if !val.is_empty() {
            find_mime_parameters_impl(interp, &ctype, &val)?;
        }
        return Ok(ctype);
    }
    let mt_val = interp.get_attr(&token, "value")?;
    let mt = py_strip_lower(interp, &mt_val)?;
    interp.assign_attr(ctype.clone(), "maintype", mt)?;
    let slash = make_terminal(interp, "ValueTerminal", "/", "content-type-separator")?;
    list_append(interp, &ctype, slash)?;
    val = val[1..].to_string();
    let (st_tok, rest2) = match get_token_impl(interp, &val) {
        Ok(pair) => pair,
        Err(e) if is_header_parse_err(&e) => {
            let r = py_repr(interp, &Value::string(&val))?;
            add_defect(
                interp,
                &ctype,
                "InvalidHeaderDefect",
                Some(&format!("Expected content subtype but found {r}")),
            )?;
            find_mime_parameters_impl(interp, &ctype, &val)?;
            return Ok(ctype);
        }
        Err(e) => return Err(e),
    };
    list_append(interp, &ctype, st_tok.clone())?;
    let st_val = interp.get_attr(&st_tok, "value")?;
    let st = py_strip_lower(interp, &st_val)?;
    interp.assign_attr(ctype.clone(), "subtype", st)?;
    val = rest2;
    if val.is_empty() {
        return Ok(ctype);
    }
    if !val.starts_with(';') {
        let r = py_repr(interp, &Value::string(&val))?;
        add_defect(
            interp,
            &ctype,
            "InvalidHeaderDefect",
            Some(&format!(
                "Only parameters are valid after content type, but found {r}"
            )),
        )?;
        let _ = call_pos(
            interp,
            Value::builtin_function("delattr"),
            &[ctype.clone(), Value::string("maintype")],
        );
        let _ = call_pos(
            interp,
            Value::builtin_function("delattr"),
            &[ctype.clone(), Value::string("subtype")],
        );
        find_mime_parameters_impl(interp, &ctype, &val)?;
        return Ok(ctype);
    }
    let semi = make_terminal(interp, "ValueTerminal", ";", "parameter-separator")?;
    list_append(interp, &ctype, semi)?;
    let params = parse_mime_parameters_impl(interp, &val[1..])?;
    list_append(interp, &ctype, params)?;
    Ok(ctype)
}

pub(super) fn parse_content_disposition_header_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<Value> {
    let disp = make_token(interp, "ContentDisposition")?;
    if value.is_empty() {
        add_defect(
            interp,
            &disp,
            "HeaderMissingRequiredValue",
            Some("Missing content disposition"),
        )?;
        return Ok(disp);
    }
    let (token, rest) = match get_token_impl(interp, value) {
        Ok(pair) => pair,
        Err(e) if is_header_parse_err(&e) => {
            let r = py_repr(interp, &Value::string(value))?;
            add_defect(
                interp,
                &disp,
                "InvalidHeaderDefect",
                Some(&format!("Expected content disposition but found {r}")),
            )?;
            find_mime_parameters_impl(interp, &disp, value)?;
            return Ok(disp);
        }
        Err(e) => return Err(e),
    };
    list_append(interp, &disp, token.clone())?;
    let cd_val = interp.get_attr(&token, "value")?;
    let cd = py_strip_lower(interp, &cd_val)?;
    interp.assign_attr(disp.clone(), "content_disposition", cd)?;
    let val = rest;
    if val.is_empty() {
        return Ok(disp);
    }
    if !val.starts_with(';') {
        let r = py_repr(interp, &Value::string(&val))?;
        add_defect(
            interp,
            &disp,
            "InvalidHeaderDefect",
            Some(&format!(
                "Only parameters are valid after content disposition, but found {r}"
            )),
        )?;
        find_mime_parameters_impl(interp, &disp, &val)?;
        return Ok(disp);
    }
    let semi = make_terminal(interp, "ValueTerminal", ";", "parameter-separator")?;
    list_append(interp, &disp, semi)?;
    let params = parse_mime_parameters_impl(interp, &val[1..])?;
    list_append(interp, &disp, params)?;
    Ok(disp)
}

pub(super) fn parse_content_transfer_encoding_header_impl(
    interp: &mut Interpreter,
    value: &str,
) -> Result<Value> {
    let cte_hdr = make_token(interp, "ContentTransferEncoding")?;
    if value.is_empty() {
        add_defect(
            interp,
            &cte_hdr,
            "HeaderMissingRequiredValue",
            Some("Missing content transfer encoding"),
        )?;
        return Ok(cte_hdr);
    }
    let mut val = match get_token_impl(interp, value) {
        Ok((token, rest)) => {
            list_append(interp, &cte_hdr, token.clone())?;
            let cte_val = interp.get_attr(&token, "value")?;
            let cte = py_strip_lower(interp, &cte_val)?;
            interp.assign_attr(cte_hdr.clone(), "cte", cte)?;
            rest
        }
        Err(e) if is_header_parse_err(&e) => {
            let r = py_repr(interp, &Value::string(value))?;
            add_defect(
                interp,
                &cte_hdr,
                "InvalidHeaderDefect",
                Some(&format!("Expected content transfer encoding but found {r}")),
            )?;
            value.to_string()
        }
        Err(e) => return Err(e),
    };
    while let Some(c) = first_cp(&val) {
        add_defect(
            interp,
            &cte_hdr,
            "InvalidHeaderDefect",
            Some("Extra text after content transfer encoding"),
        )?;
        if is_phrase_end_cp(c) {
            let term = make_terminal(
                interp,
                "ValueTerminal",
                first_cp_slice(&val),
                "misplaced-special",
            )?;
            list_append(interp, &cte_hdr, term)?;
            val = drop_first_cp(&val).to_string();
        } else {
            let (token, rest) = get_phrase_impl(interp, &val)?;
            list_append(interp, &cte_hdr, token)?;
            val = rest;
        }
    }
    Ok(cte_hdr)
}
