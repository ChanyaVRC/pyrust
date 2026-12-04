//! The header refolding algorithm shared by `EmailPolicy._fold` and
//! `BaseHeader.fold` (`email.headerregistry`).
//!
//! CPython folds a structured header through `email._header_value_parser`,
//! which PyRust does not port; the unstructured text of the header is folded
//! with `email.header.Header` instead: non-ASCII text is encoded as RFC 2047
//! words unless the policy is `utf8`, ASCII text wraps at the policy's
//! `max_line_length`.

use crate::builtin_modules::email_parseaddr::support::{code_points, is_blank};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{call, call_kw, module_attr, s, text_of, to_str, truthy};

/// `email.errors.HeaderParseError(message)` as a raised error.
fn header_parse_error(interp: &mut Interpreter, message: &str) -> PyError {
    let built = module_attr(interp, "email.errors", "HeaderParseError")
        .and_then(|class| call(interp, class, &[s(message)]));
    match built {
        Ok(instance) => PyError::raised(instance),
        Err(error) => error,
    }
}

/// A string value of `value` (`str(value)`) as owned text.
fn text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let value = to_str(interp, value)?;
    Ok(text_of(&value).map(|t| t.into_owned()).unwrap_or_default())
}

/// `len(text)` in code points.
fn cp_len(text: &str) -> usize {
    code_points(text).count()
}

/// `[ \t]+` and non-blank runs of `text`, in order (`re.split(r"([ \t]+)",
/// text)` without the empty strings).
pub(super) fn tokens(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_blank: Option<bool> = None;
    for (index, ch) in text.char_indices() {
        let blank = ch == ' ' || ch == '\t';
        match in_blank {
            Some(state) if state == blank => {}
            Some(_) => {
                out.push(&text[start..index]);
                start = index;
                in_blank = Some(blank);
            }
            None => in_blank = Some(blank),
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// `text.rstrip(" \t")`.
fn rstrip_blank(text: &str) -> &str {
    text.trim_end_matches([' ', '\t'])
}

/// `text.lstrip(" \t")`.
fn lstrip_blank(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
}

/// Wrap UTF-8 text at the blanks without encoding it.
pub(super) fn wrap_utf8(name: &str, unfolded: &str, maxlen: i64, linesep: &str) -> String {
    let prefix = format!("{name}: ");
    let mut lines: Vec<String> = Vec::new();
    let mut current = prefix.clone();
    for token in tokens(unfolded) {
        let too_long = (cp_len(&current) + cp_len(token)) as i64 > maxlen;
        if too_long && !is_blank(&current) && current != prefix {
            lines.push(rstrip_blank(&current).to_string());
            current = format!(" {}", lstrip_blank(token));
        } else {
            current.push_str(token);
        }
    }
    lines.push(current);
    let mut out = lines.join(linesep);
    out.push_str(linesep);
    out
}

/// Fold the header `name: value` according to `policy`'s `linesep`,
/// `max_line_length` and `utf8`.
pub(crate) fn fold_header_value(
    interp: &mut Interpreter,
    name: &Value,
    value: &Value,
    policy: &Value,
) -> Result<Value> {
    let name_text = text(interp, name)?;
    let value_text = text(interp, value)?;
    let linesep = interp.get_attr(policy, "linesep")?;
    let linesep_text = text(interp, &linesep)?;
    let max_line_length = interp.get_attr(policy, "max_line_length")?;
    let utf8 = interp.get_attr(policy, "utf8")?;
    let utf8 = truthy(interp, &utf8)?;
    let maxlen = if truthy(interp, &max_line_length)? {
        max_line_length.as_int().unwrap_or(i64::MAX)
    } else {
        i64::MAX
    };
    let maxlinelen = if max_line_length.is_none() {
        Value::int(0)
    } else {
        max_line_length
    };

    // Unfold any existing line breaks.
    let unfolded: String = value_text
        .chars()
        .filter(|ch| *ch != '\n' && *ch != '\r')
        .collect();
    let ascii = unfolded.is_ascii();

    let header_class = module_attr(interp, "email.header", "Header")?;
    let make_header = |interp: &mut Interpreter, charset: &str| -> Result<Value> {
        call_kw(
            interp,
            header_class.clone(),
            &[s(&unfolded)],
            &[
                ("charset", s(charset)),
                ("maxlinelen", maxlinelen.clone()),
                ("header_name", s(&name_text)),
            ],
        )
    };
    let encode = |interp: &mut Interpreter, header: &Value| -> Result<String> {
        let encode = interp.get_attr(header, "encode")?;
        let encoded = call_kw(interp, encode, &[], &[("linesep", linesep.clone())])?;
        text(interp, &encoded)
    };

    if !utf8 && !ascii && !unfolded.contains("=?") {
        // Encode the non-ASCII words of the header text as RFC 2047 words, as
        // `_refold_parse_tree` does for unstructured text.
        let refolded =
            super::refold::refold_unstructured(&name_text, &unfolded, maxlen, &linesep_text)
                .map_err(|message| header_parse_error(interp, &message))?;
        return Ok(s(&refolded));
    }
    if !utf8 && !ascii {
        // Text that already holds encoded words: left to `email.header`.
        let header = make_header(interp, "utf-8")?;
        let encoded = encode(interp, &header)?;
        return Ok(s(&format!("{name_text}: {encoded}{linesep_text}")));
    }

    // ASCII or UTF-8 passthrough with simple folding when exceeding maxlen.
    let full_first = format!("{name_text}: {unfolded}");
    if cp_len(&full_first) as i64 <= maxlen {
        return Ok(s(&format!("{full_first}{linesep_text}")));
    }

    let header = make_header(interp, if utf8 { "utf-8" } else { "us-ascii" })?;
    if utf8 && !ascii {
        // Keep UTF-8 unencoded, wrap at whitespace boundaries.
        return Ok(s(&wrap_utf8(&name_text, &unfolded, maxlen, &linesep_text)));
    }
    let encoded = encode(interp, &header)?;
    Ok(s(&format!("{name_text}: {encoded}{linesep_text}")))
}
