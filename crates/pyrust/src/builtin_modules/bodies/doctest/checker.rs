//! `OutputChecker` for the native Rust `doctest` module.

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{
    BLANKLINE_MARKER, DONT_ACCEPT_BLANKLINE, DONT_ACCEPT_TRUE_FOR_1, ELLIPSIS,
    NORMALIZE_WHITESPACE, REPORT_CDIFF, REPORT_NDIFF, REPORT_UDIFF, assertion_error, call_kw,
    ellipsis_match, expect_str, indent_str, method, py_int_val, truthy,
};

/// Convert `s` to an ASCII string with backslash-escaped non-ASCII code points,
/// matching `str(s.encode('ASCII', 'backslashreplace'), 'ASCII')`.
pub(super) fn to_ascii_str(s: &str) -> String {
    if s.is_ascii() {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let cp = ch as u32;
            if cp <= 0xFF {
                out.push_str(&format!("\\x{cp:02x}"));
            } else if cp <= 0xFFFF {
                out.push_str(&format!("\\u{cp:04x}"));
            } else {
                out.push_str(&format!("\\U{cp:08x}"));
            }
        }
    }
    out
}

/// Replace lines matching `(?m)^<BLANKLINE>\s*?$` with an empty line.
fn strip_blankline_markers(want: &str) -> String {
    if !want.contains(BLANKLINE_MARKER) {
        return want.to_owned();
    }
    let mut out = String::with_capacity(want.len());
    for (idx, line) in want.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if let Some(rest) = line.strip_prefix(BLANKLINE_MARKER)
            && rest.chars().all(char::is_whitespace)
        {
            // Replace with empty line
        } else {
            out.push_str(line);
        }
    }
    out
}

/// Replace lines matching `(?m)^[^\S\n]+$` with an empty line.
fn strip_whitespace_only_lines(got: &str) -> String {
    let mut out = String::with_capacity(got.len());
    for (idx, line) in got.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if !line.is_empty() && line.chars().all(char::is_whitespace) {
            // Replace whitespace-only line with empty line
        } else {
            out.push_str(line);
        }
    }
    out
}

/// Replace `(?m)^[ ]*(?=\n)` with `BLANKLINE_MARKER` in `got`.
fn insert_blankline_markers(got: &str) -> String {
    let mut out = String::with_capacity(got.len() + 16);
    let mut start = 0;
    for (idx, ch) in got.char_indices() {
        if ch == '\n' {
            let line = &got[start..idx];
            if line.bytes().all(|b| b == b' ') {
                out.push_str(BLANKLINE_MARKER);
            } else {
                out.push_str(line);
            }
            out.push('\n');
            start = idx + 1;
        }
    }
    if start < got.len() {
        out.push_str(&got[start..]);
    }
    out
}

fn splitlines_keepends(s: &str) -> Vec<Value> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut start = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            lines.push(Value::string(&s[start..=i]));
            i += 1;
            start = i;
        } else if bytes[i] == b'\r' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                lines.push(Value::string(&s[start..=i + 1]));
                i += 2;
                start = i;
            } else {
                lines.push(Value::string(&s[start..=i]));
                i += 1;
                start = i;
            }
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        lines.push(Value::string(&s[start..]));
    }
    lines
}

pub(super) fn checker_to_ascii(interp: &mut Interpreter, s: Value) -> Result<Value> {
    let text = expect_str(interp, &s)?;
    Ok(Value::string(to_ascii_str(&text)))
}

pub(super) fn checker_check_output(
    interp: &mut Interpreter,
    self_val: &Value,
    want: Value,
    got: Value,
    optionflags: Value,
) -> Result<Value> {
    let flags = py_int_val(interp, &optionflags)?;
    let got_ascii = method(interp, self_val, "_toAscii", &[got])?;
    let want_ascii = method(interp, self_val, "_toAscii", &[want])?;
    let mut got_s = expect_str(interp, &got_ascii)?;
    let mut want_s = expect_str(interp, &want_ascii)?;

    if got_s == want_s {
        return Ok(Value::bool_(true));
    }

    if (flags & DONT_ACCEPT_TRUE_FOR_1) == 0 {
        if (got_s.as_str(), want_s.as_str()) == ("True\n", "1\n") {
            return Ok(Value::bool_(true));
        }
        if (got_s.as_str(), want_s.as_str()) == ("False\n", "0\n") {
            return Ok(Value::bool_(true));
        }
    }

    if (flags & DONT_ACCEPT_BLANKLINE) == 0 {
        want_s = strip_blankline_markers(&want_s);
        got_s = strip_whitespace_only_lines(&got_s);
        if got_s == want_s {
            return Ok(Value::bool_(true));
        }
    }

    if (flags & NORMALIZE_WHITESPACE) != 0 {
        got_s = got_s.split_whitespace().collect::<Vec<_>>().join(" ");
        want_s = want_s.split_whitespace().collect::<Vec<_>>().join(" ");
        if got_s == want_s {
            return Ok(Value::bool_(true));
        }
    }

    if (flags & ELLIPSIS) != 0 && ellipsis_match(&want_s, &got_s) {
        return Ok(Value::bool_(true));
    }

    Ok(Value::bool_(false))
}

pub(super) fn checker_do_a_fancy_diff(
    interp: &mut Interpreter,
    want: Value,
    got: Value,
    optionflags: Value,
) -> Result<Value> {
    let flags = py_int_val(interp, &optionflags)?;
    if (flags & (REPORT_UDIFF | REPORT_CDIFF | REPORT_NDIFF)) == 0 {
        return Ok(Value::bool_(false));
    }
    if (flags & REPORT_NDIFF) != 0 {
        return Ok(Value::bool_(true));
    }
    let want_s = expect_str(interp, &want)?;
    let got_s = expect_str(interp, &got)?;
    Ok(Value::bool_(
        want_s.matches('\n').count() > 2 && got_s.matches('\n').count() > 2,
    ))
}

pub(super) fn checker_output_difference(
    interp: &mut Interpreter,
    self_val: &Value,
    example: Value,
    got: Value,
    optionflags: Value,
) -> Result<Value> {
    let flags = py_int_val(interp, &optionflags)?;
    let want_val = interp.get_attr(&example, "want")?;
    let want_s = expect_str(interp, &want_val)?;
    let mut got_s = expect_str(interp, &got)?;

    if (flags & DONT_ACCEPT_BLANKLINE) == 0 {
        got_s = insert_blankline_markers(&got_s);
    }

    let fancy = method(
        interp,
        self_val,
        "_do_a_fancy_diff",
        &[Value::string(&want_s), Value::string(&got_s), optionflags],
    )?;
    if truthy(interp, &fancy)? {
        let want_lines = Value::list(splitlines_keepends(&want_s));
        let got_lines = Value::list(splitlines_keepends(&got_s));
        let difflib_mod = interp.load_module("difflib")?;
        let (diff_items, kind) = if (flags & REPORT_UDIFF) != 0 {
            let udiff_fn = interp.get_attr(&difflib_mod, "unified_diff")?;
            let diff_iter = call_kw(
                interp,
                udiff_fn,
                &[want_lines, got_lines],
                &[("n", Value::int(2))],
            )?;
            let all = interp.collect_iterable(&diff_iter)?;
            let tail = if all.len() >= 2 {
                all[2..].to_vec()
            } else {
                Vec::new()
            };
            (tail, "unified diff with -expected +actual")
        } else if (flags & REPORT_CDIFF) != 0 {
            let cdiff_fn = interp.get_attr(&difflib_mod, "context_diff")?;
            let diff_iter = call_kw(
                interp,
                cdiff_fn,
                &[want_lines, got_lines],
                &[("n", Value::int(2))],
            )?;
            let all = interp.collect_iterable(&diff_iter)?;
            let tail = if all.len() >= 2 {
                all[2..].to_vec()
            } else {
                Vec::new()
            };
            (tail, "context diff with expected followed by actual")
        } else if (flags & REPORT_NDIFF) != 0 {
            let differ_cls = interp.get_attr(&difflib_mod, "Differ")?;
            let charjunk = interp.get_attr(&difflib_mod, "IS_CHARACTER_JUNK")?;
            let engine = call_kw(interp, differ_cls, &[], &[("charjunk", charjunk)])?;
            let diff_iter = method(interp, &engine, "compare", &[want_lines, got_lines])?;
            let all = interp.collect_iterable(&diff_iter)?;
            (all, "ndiff with -expected +actual")
        } else {
            return Err(assertion_error(interp, "Bad diff option")?);
        };

        let mut joined = String::new();
        for item in diff_items {
            joined.push_str(&expect_str(interp, &item)?);
        }
        return Ok(Value::string(format!(
            "Differences ({kind}):\n{}",
            indent_str(&joined, 4)
        )));
    }

    let formatted = match (!want_s.is_empty(), !got_s.is_empty()) {
        (true, true) => format!(
            "Expected:\n{}Got:\n{}",
            indent_str(&want_s, 4),
            indent_str(&got_s, 4)
        ),
        (true, false) => format!("Expected:\n{}Got nothing\n", indent_str(&want_s, 4)),
        (false, true) => format!("Expected nothing\nGot:\n{}", indent_str(&got_s, 4)),
        (false, false) => "Expected nothing\nGot nothing\n".to_string(),
    };
    Ok(Value::string(formatted))
}
