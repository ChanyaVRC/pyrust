//! Header folding (`_refold_parse_tree`, `_fold_as_ew`, `_fold_mime_parameters`,
//! `_steal_trailing_WSP_if_exists`) for `email._header_value_parser`.

use crate::builtin_modules::email_parseaddr::support::code_points;
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::parsers::get_unstructured_impl;
use super::support::{
    call_kw, call_method, cp_len, cp_prefix, cp_slice_from, has_surrogates, is_error_instance,
    is_special_cp, list_items, py_str, quote_string_rust, raise_header_parse_error, token_type_of,
    trim_end_py,
};

fn char_len(s: &str) -> usize {
    cp_len(s)
}

fn char_slice_from(s: &str, start_char: usize) -> &str {
    cp_slice_from(s, start_char)
}

fn char_prefix(s: &str, count: usize) -> &str {
    cp_prefix(s, count)
}

pub(super) fn steal_trailing_wsp_vec(lines: &mut [String]) -> String {
    if let Some(last) = lines.last_mut()
        && let Some(&b) = last.as_bytes().last()
        && (b == b' ' || b == b'\t')
    {
        last.truncate(last.len() - 1);
        return (b as char).to_string();
    }
    String::new()
}

pub(super) fn steal_trailing_wsp_py(interp: &mut Interpreter, lines_val: &Value) -> Result<Value> {
    let items = list_items(interp, lines_val)?;
    if let Some(last) = items.last() {
        let s = py_str(interp, last)?;
        if let Some(&b) = s.as_bytes().last()
            && (b == b' ' || b == b'\t')
        {
            let trimmed = &s[..s.len() - 1];
            call_method(
                interp,
                lines_val,
                "__setitem__",
                &[Value::int(-1), Value::string(trimmed)],
            )?;
            return Ok(Value::string((b as char).to_string()));
        }
    }
    Ok(Value::string(""))
}

enum FoldPart {
    Token(Value),
    EndEwBlocked,
}

pub(super) fn refold_parse_tree(
    interp: &mut Interpreter,
    parse_tree: &Value,
    policy: &Value,
) -> Result<Value> {
    let max_ll = interp.get_attr(policy, "max_line_length")?;
    let maxlen: usize = if interp.truthy_value(&max_ll)? {
        max_ll
            .as_int()
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(usize::MAX)
    } else {
        usize::MAX
    };
    let utf8_val = interp.get_attr(policy, "utf8")?;
    let utf8 = interp.truthy_value(&utf8_val)?;
    let encoding = if utf8 { "utf-8" } else { "us-ascii" };
    let linesep_val = interp.get_attr(policy, "linesep")?;
    let linesep = py_str(interp, &linesep_val)?;

    let mut lines: Vec<String> = vec![String::new()];
    let mut last_ew: Option<usize> = None;
    let mut last_charset: Option<String> = None;
    let mut wrap_as_ew_blocked: usize = 0;
    let mut want_encoding = false;

    let mut parts: Vec<FoldPart> = list_items(interp, parse_tree)?
        .into_iter()
        .map(FoldPart::Token)
        .collect();

    while !parts.is_empty() {
        let part = match parts.remove(0) {
            FoldPart::EndEwBlocked => {
                wrap_as_ew_blocked = wrap_as_ew_blocked.saturating_sub(1);
                continue;
            }
            FoldPart::Token(t) => t,
        };
        let tstr = py_str(interp, &part)?;
        let part_tt = token_type_of(interp, &part)?;
        if part_tt.as_deref() == Some("ptext")
            && code_points(&tstr).any(|(_, _, cp)| is_special_cp(cp))
        {
            want_encoding = true;
        }
        let charset = match call_method(
            interp,
            &Value::string(&tstr),
            "encode",
            &[Value::string(encoding)],
        ) {
            Ok(_) => encoding.to_string(),
            Err(e) if e.class_name_is("UnicodeEncodeError") => {
                want_encoding = true;
                let all_defects = interp.get_attr(&part, "all_defects")?;
                let mut has_undecodable = false;
                for d in &list_items(interp, &all_defects)? {
                    if is_error_instance(interp, d, "UndecodableBytesDefect")? {
                        has_undecodable = true;
                        break;
                    }
                }
                if has_undecodable {
                    "unknown-8bit".to_string()
                } else {
                    "utf-8".to_string()
                }
            }
            Err(e) => return Err(e),
        };

        if part_tt.as_deref() == Some("mime-parameters") {
            fold_mime_parameters_vec(interp, &part, &mut lines, maxlen, encoding)?;
            continue;
        }

        let as_ew_val = interp.get_attr(&part, "as_ew_allowed")?;
        let as_ew_allowed = interp.truthy_value(&as_ew_val)?;
        let sb_val = interp.get_attr(&part, "syntactic_break")?;
        let syntactic_break = interp.truthy_value(&sb_val)?;
        let is_terminal = interp.get_attr(&part, "encode").is_ok();

        if want_encoding && wrap_as_ew_blocked == 0 {
            if !as_ew_allowed {
                want_encoding = false;
                last_ew = None;
                if syntactic_break {
                    let fold_fn = interp.get_attr(&part, "fold")?;
                    let folded_val = call_kw(interp, fold_fn, &[], &[("policy", policy.clone())])?;
                    let folded_str = py_str(interp, &folded_val)?;
                    let encoded_part = folded_str
                        .strip_suffix(&linesep)
                        .unwrap_or(&folded_str)
                        .to_string();
                    if !encoded_part.contains(&linesep) {
                        let cur_len = char_len(lines.last().unwrap());
                        if char_len(&encoded_part) > maxlen.saturating_sub(cur_len) {
                            let newline = steal_trailing_wsp_vec(&mut lines);
                            lines.push(newline);
                        }
                        lines.last_mut().unwrap().push_str(&encoded_part);
                        continue;
                    }
                }
            }
            if !is_terminal {
                let mut newparts: Vec<FoldPart> = list_items(interp, &part)?
                    .into_iter()
                    .map(FoldPart::Token)
                    .collect();
                newparts.append(&mut parts);
                parts = newparts;
            } else {
                if last_ew.is_some()
                    && last_charset.as_deref() != Some(charset.as_str())
                    && (last_charset.as_deref() == Some("unknown-8bit")
                        || (last_charset.as_deref() == Some("utf-8") && charset != "us-ascii"))
                {
                    last_ew = None;
                }
                let ew_comb_val = interp.get_attr(&part, "ew_combine_allowed")?;
                let ew_combine_allowed = interp.truthy_value(&ew_comb_val)?;
                last_ew = fold_as_ew_vec(
                    interp,
                    &tstr,
                    &mut lines,
                    maxlen,
                    last_ew,
                    ew_combine_allowed,
                    &charset,
                )?;
                last_charset = Some(charset);
            }
            want_encoding = false;
            continue;
        }

        let cur_len = char_len(lines.last().unwrap());
        let tstr_len = char_len(&tstr);
        if tstr_len <= maxlen.saturating_sub(cur_len) {
            lines.last_mut().unwrap().push_str(&tstr);
            continue;
        }

        if syntactic_break && tstr_len.saturating_add(1) <= maxlen {
            let newline = steal_trailing_wsp_vec(&mut lines);
            let starts_fws = if !newline.is_empty() {
                true
            } else {
                let sf = call_method(interp, &part, "startswith_fws", &[])?;
                interp.truthy_value(&sf)?
            };
            if starts_fws {
                lines.push(format!("{newline}{tstr}"));
                last_ew = None;
                continue;
            }
        }

        if !is_terminal {
            let mut newparts: Vec<FoldPart> = list_items(interp, &part)?
                .into_iter()
                .map(FoldPart::Token)
                .collect();
            if !as_ew_allowed {
                wrap_as_ew_blocked += 1;
                newparts.push(FoldPart::EndEwBlocked);
            }
            newparts.append(&mut parts);
            parts = newparts;
            continue;
        }

        if as_ew_allowed && wrap_as_ew_blocked == 0 {
            parts.insert(0, FoldPart::Token(part));
            want_encoding = true;
            continue;
        }

        let newline = steal_trailing_wsp_vec(&mut lines);
        let starts_fws = if !newline.is_empty() {
            true
        } else {
            let sf = call_method(interp, &part, "startswith_fws", &[])?;
            interp.truthy_value(&sf)?
        };
        if starts_fws {
            lines.push(format!("{newline}{tstr}"));
        } else {
            lines.last_mut().unwrap().push_str(&tstr);
        }
    }

    let mut out = lines.join(&linesep);
    out.push_str(&linesep);
    Ok(Value::string(out))
}

pub(super) fn fold_as_ew_vec(
    interp: &mut Interpreter,
    to_encode_in: &str,
    lines: &mut Vec<String>,
    maxlen: usize,
    last_ew: Option<usize>,
    ew_combine_allowed: bool,
    charset: &str,
) -> Result<Option<usize>> {
    let mut to_encode = to_encode_in.to_string();
    if let Some(le) = last_ew
        && ew_combine_allowed
    {
        let last = lines.last().cloned().unwrap_or_default();
        let prev_part = char_slice_from(&last, le);
        let combined = format!("{prev_part}{to_encode}");
        let unstruct = get_unstructured_impl(interp, &combined)?;
        to_encode = py_str(interp, &unstruct)?;
        *lines.last_mut().unwrap() = char_prefix(&last, le).to_string();
    }

    if let Some(&b0) = to_encode.as_bytes().first()
        && (b0 == b' ' || b0 == b'\t')
    {
        to_encode = to_encode[1..].to_string();
        if char_len(lines.last().unwrap()) == maxlen {
            let nl = steal_trailing_wsp_vec(lines);
            lines.push(nl);
        }
        lines.last_mut().unwrap().push(b0 as char);
    }

    let mut trailing_wsp = String::new();
    if let Some(&bl) = to_encode.as_bytes().last()
        && (bl == b' ' || bl == b'\t')
    {
        trailing_wsp.push(bl as char);
        to_encode.truncate(to_encode.len() - 1);
    }

    let mut new_last_ew = match last_ew {
        None => char_len(lines.last().unwrap()),
        Some(le) => le,
    };

    let encode_as = if charset == "us-ascii" {
        "utf-8"
    } else {
        charset
    };
    let chrome_len = char_len(encode_as) + 7;
    if chrome_len + 1 >= maxlen {
        return Err(raise_header_parse_error(
            interp,
            "max_line_length is too small to fit an encoded word",
        ));
    }

    let ew_mod = interp.load_module("email._encoded_words")?;
    let ew_encode = interp.get_attr(&ew_mod, "encode")?;

    while !to_encode.is_empty() {
        let cur_len = char_len(lines.last().unwrap());
        let remaining_space = maxlen.saturating_sub(cur_len);
        if remaining_space <= chrome_len {
            lines.push(" ".to_string());
            continue;
        }
        let text_space = remaining_space - chrome_len;
        let mut word_chars = text_space.min(char_len(&to_encode));
        let encoded_word = loop {
            let slice = char_prefix(&to_encode, word_chars);
            let ew_val = call_kw(
                interp,
                ew_encode.clone(),
                &[Value::string(slice)],
                &[("charset", Value::string(encode_as))],
            )?;
            let ew_str = py_str(interp, &ew_val)?;
            if char_len(&ew_str) <= remaining_space || word_chars == 0 {
                break ew_str;
            }
            word_chars -= 1;
        };
        lines.last_mut().unwrap().push_str(&encoded_word);
        to_encode = char_slice_from(&to_encode, word_chars).to_string();
        if !to_encode.is_empty() {
            lines.push(" ".to_string());
            new_last_ew = char_len(lines.last().unwrap());
        }
    }

    lines.last_mut().unwrap().push_str(&trailing_wsp);
    Ok(if ew_combine_allowed {
        Some(new_last_ew)
    } else {
        None
    })
}

pub(super) fn fold_as_ew_py(
    interp: &mut Interpreter,
    to_encode: &str,
    lines_val: &Value,
    maxlen: usize,
    last_ew: Option<usize>,
    ew_combine_allowed: bool,
    charset: &str,
) -> Result<Value> {
    let mut lines: Vec<String> = list_items(interp, lines_val)?
        .iter()
        .map(|v| py_str(interp, v))
        .collect::<Result<_>>()?;
    let res = fold_as_ew_vec(
        interp,
        to_encode,
        &mut lines,
        maxlen,
        last_ew,
        ew_combine_allowed,
        charset,
    )?;
    call_method(interp, lines_val, "clear", &[])?;
    let new_items: Vec<Value> = lines.into_iter().map(Value::string).collect();
    call_method(interp, lines_val, "extend", &[Value::list(new_items)])?;
    Ok(res
        .map(|n| Value::int(n as i64))
        .unwrap_or_else(Value::none))
}

pub(super) fn fold_mime_parameters_vec(
    interp: &mut Interpreter,
    part: &Value,
    lines: &mut Vec<String>,
    maxlen_in: usize,
    encoding: &str,
) -> Result<()> {
    let mut maxlen = maxlen_in;
    let params_iter = interp.get_attr(part, "params")?;
    let pairs = list_items(interp, &params_iter)?;
    let urllib_parse = interp.load_module("urllib.parse")?;
    let quote_fn = interp.get_attr(&urllib_parse, "quote")?;

    for pair in pairs {
        let kv = list_items(interp, &pair)?;
        if kv.len() < 2 {
            continue;
        }
        let name = py_str(interp, &kv[0])?;
        let mut value = py_str(interp, &kv[1])?;
        if !trim_end_py(lines.last().unwrap()).ends_with(';') {
            lines.last_mut().unwrap().push(';');
        }
        let mut charset = encoding.to_string();
        let mut error_handler = "strict";
        let encoding_required =
            match call_method(interp, &kv[1], "encode", &[Value::string(encoding)]) {
                Ok(_) => false,
                Err(e) if e.class_name_is("UnicodeEncodeError") => {
                    if has_surrogates(interp, &kv[1])? {
                        charset = "unknown-8bit".to_string();
                        error_handler = "surrogateescape";
                    } else {
                        charset = "utf-8".to_string();
                    }
                    true
                }
                Err(e) => return Err(e),
            };
        let tstr = if encoding_required {
            let enc_val = call_kw(
                interp,
                quote_fn.clone(),
                &[Value::string(&value)],
                &[
                    ("safe", Value::string("")),
                    ("errors", Value::string(error_handler)),
                ],
            )?;
            let enc_str = py_str(interp, &enc_val)?;
            format!("{name}*={charset}''{enc_str}")
        } else {
            format!("{name}={}", quote_string_rust(&value))
        };
        let cur_len = char_len(lines.last().unwrap());
        let tstr_len = char_len(&tstr);
        if cur_len.saturating_add(tstr_len).saturating_add(1) < maxlen {
            let last = lines.last_mut().unwrap();
            last.push(' ');
            last.push_str(&tstr);
            continue;
        } else if tstr_len.saturating_add(2) <= maxlen {
            lines.push(format!(" {tstr}"));
            continue;
        }

        let mut section: usize = 0;
        let mut extra_chrome = format!("{charset}''");
        while !value.is_empty() {
            let chrome_len =
                char_len(&name) + section.to_string().len() + 3 + char_len(&extra_chrome);
            if maxlen <= chrome_len + 3 {
                maxlen = 78;
            }
            let maxchars = maxlen - chrome_len - 2;
            let mut splitpoint = maxchars.min(char_len(&value));
            let mut encoded_value;
            loop {
                let partial = char_prefix(&value, splitpoint);
                let enc_val = call_kw(
                    interp,
                    quote_fn.clone(),
                    &[Value::string(partial)],
                    &[
                        ("safe", Value::string("")),
                        ("errors", Value::string(error_handler)),
                    ],
                )?;
                encoded_value = py_str(interp, &enc_val)?;
                if char_len(&encoded_value) <= maxchars || splitpoint <= 1 {
                    break;
                }
                splitpoint -= 1;
            }
            lines.push(format!(" {name}*{section}*={extra_chrome}{encoded_value}"));
            extra_chrome.clear();
            section += 1;
            value = char_slice_from(&value, splitpoint).to_string();
            if !value.is_empty() {
                lines.last_mut().unwrap().push(';');
            }
        }
    }
    Ok(())
}

pub(super) fn fold_mime_parameters_py(
    interp: &mut Interpreter,
    part: &Value,
    lines_val: &Value,
    maxlen: usize,
    encoding: &str,
) -> Result<Value> {
    let mut lines: Vec<String> = list_items(interp, lines_val)?
        .iter()
        .map(|v| py_str(interp, v))
        .collect::<Result<_>>()?;
    fold_mime_parameters_vec(interp, part, &mut lines, maxlen, encoding)?;
    call_method(interp, lines_val, "clear", &[])?;
    let new_items: Vec<Value> = lines.into_iter().map(Value::string).collect();
    call_method(interp, lines_val, "extend", &[Value::list(new_items)])?;
    Ok(Value::none())
}

pub(super) fn parse_maxlen_arg(v: &Value) -> Result<usize> {
    if let Some(n) = v.as_int() {
        Ok(usize::try_from(n).unwrap_or(0))
    } else {
        Err(PyError::named(
            "TypeError",
            "maxlen must be an int".to_string(),
        ))
    }
}
