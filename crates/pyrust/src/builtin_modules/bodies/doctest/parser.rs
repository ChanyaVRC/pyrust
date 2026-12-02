//! `Example`, `DocTest`, and `DocTestParser` for the native Rust `doctest` module.

use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{PyDict, Value};

use super::support::{
    assertion_error, call, call_kw, expect_str, get_optionflags_dict, getattr_int, getattr_str,
    is_same_type, isinstance, method, primitive_type, py_contains, py_eq, py_hash, py_id,
    py_int_val, py_len, py_lt, repr_of, setattr_val, str_of, truthy, value_error, with_state,
};

// ---------------------------------------------------------------------------
// Regex source strings matching CPython 3.12.3 `DocTestParser`
// ---------------------------------------------------------------------------

pub(super) const EXAMPLE_RE_PATTERN: &str = r#"
        # Source consists of a PS1 line followed by zero or more PS2 lines.
        (?P<source>
            (?:^(?P<indent> [ ]*) >>>    .*)    # PS1 line
            (?:\n           [ ]*  \.\.\. .*)*)  # PS2 lines
        \n?
        # Want consists of any non-blank lines that do not start with PS1.
        (?P<want> (?:(?![ ]*$)    # Not a blank line
                     (?![ ]*>>>)  # Not a line starting with PS1
                     .+$\n?       # But any other line
                  )*)
        "#;

pub(super) const EXCEPTION_RE_PATTERN: &str = r#"
        # Grab the traceback header.  Different versions of Python have
        # said different things on the first traceback line.
        ^(?P<hdr> Traceback\ \(
            (?: most\ recent\ call\ last
            |   innermost\ last
            ) \) :
        )
        \s* $                # toss trailing whitespace on the header.
        (?P<stack> .*?)      # don't blink: absorb stuff until...
        ^ (?P<msg> \w+ .*)   #     a line *starts* with alphanum.
        "#;

pub(super) const IS_BLANK_OR_COMMENT_PATTERN: &str = r#"^[ ]*(#.*)?$"#;
pub(super) const OPTION_DIRECTIVE_PATTERN: &str = r#"#\s*doctest:\s*([^\n'"]*)$"#;
pub(super) const INDENT_PATTERN: &str = r#"^([ ]*)(?=\S)"#;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn char_byte_offsets(s: &str) -> Vec<usize> {
    let mut offsets: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    offsets.push(s.len());
    offsets
}

fn slice_chars(s: &str, start_char: usize) -> &str {
    match s.char_indices().nth(start_char) {
        Some((byte_idx, _)) => &s[byte_idx..],
        None => "",
    }
}

fn expand_tabs(s: &str, tabsize: usize) -> String {
    if !s.contains('\t') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut col = 0usize;
    for ch in s.chars() {
        match ch {
            '\t' => {
                if tabsize > 0 {
                    let spaces = tabsize - (col % tabsize);
                    for _ in 0..spaces {
                        out.push(' ');
                    }
                    col += spaces;
                }
            }
            '\n' | '\r' => {
                out.push(ch);
                col = 0;
            }
            _ => {
                out.push(ch);
                col += 1;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Example
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn example_init(
    interp: &mut Interpreter,
    self_val: &Value,
    source: Value,
    want: Value,
    exc_msg: Value,
    lineno: Value,
    indent: Value,
    options: Value,
) -> Result<Value> {
    let mut src = expect_str(interp, &source)?;
    if !src.ends_with('\n') {
        src.push('\n');
    }
    let mut w = expect_str(interp, &want)?;
    if !w.is_empty() && !w.ends_with('\n') {
        w.push('\n');
    }
    let exc_val = if exc_msg.is_none() {
        Value::none()
    } else {
        let mut em = expect_str(interp, &exc_msg)?;
        if !em.ends_with('\n') {
            em.push('\n');
        }
        Value::string(em)
    };
    let opts = if options.is_none() {
        Value::dict(PyDict::default())
    } else {
        options
    };
    setattr_val(interp, self_val, "source", Value::string(src))?;
    setattr_val(interp, self_val, "want", Value::string(w))?;
    setattr_val(interp, self_val, "lineno", lineno)?;
    setattr_val(interp, self_val, "indent", indent)?;
    setattr_val(interp, self_val, "options", opts)?;
    setattr_val(interp, self_val, "exc_msg", exc_val)?;
    Ok(Value::none())
}

pub(super) fn example_eq(
    interp: &mut Interpreter,
    self_val: &Value,
    other: &Value,
) -> Result<Value> {
    if !is_same_type(self_val, other) {
        return Ok(Value::not_implemented());
    }
    for attr in ["source", "want", "lineno", "indent", "options", "exc_msg"] {
        let a = interp.get_attr(self_val, attr)?;
        let b = interp.get_attr(other, attr)?;
        if !py_eq(interp, &a, &b)? {
            return Ok(Value::bool_(false));
        }
    }
    Ok(Value::bool_(true))
}

pub(super) fn example_hash(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let tup = Value::tuple(vec![
        interp.get_attr(self_val, "source")?,
        interp.get_attr(self_val, "want")?,
        interp.get_attr(self_val, "lineno")?,
        interp.get_attr(self_val, "indent")?,
        interp.get_attr(self_val, "exc_msg")?,
    ]);
    py_hash(interp, &tup)
}

// ---------------------------------------------------------------------------
// DocTest
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn doctest_init(
    interp: &mut Interpreter,
    self_val: &Value,
    examples: Value,
    globs: Value,
    name: Value,
    filename: Value,
    lineno: Value,
    docstring: Value,
) -> Result<Value> {
    let str_cls = primitive_type("str")?;
    if isinstance(interp, &examples, &str_cls)? {
        return Err(assertion_error(
            interp,
            "DocTest no longer accepts str; use DocTestParser instead",
        )?);
    }
    let globs_copy = method(interp, &globs, "copy", &[])?;
    setattr_val(interp, self_val, "examples", examples)?;
    setattr_val(interp, self_val, "docstring", docstring)?;
    setattr_val(interp, self_val, "globs", globs_copy)?;
    setattr_val(interp, self_val, "name", name)?;
    setattr_val(interp, self_val, "filename", filename)?;
    setattr_val(interp, self_val, "lineno", lineno)?;
    Ok(Value::none())
}

pub(super) fn doctest_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let examples_val = interp.get_attr(self_val, "examples")?;
    let count = py_len(interp, &examples_val)?;
    let examples_str = match count {
        0 => "no examples".to_string(),
        1 => "1 example".to_string(),
        n => format!("{n} examples"),
    };
    let cls = interp.get_attr(self_val, "__class__")?;
    let cls_name = getattr_str(interp, &cls, "__name__")?;
    let name = getattr_str(interp, self_val, "name")?;
    let filename = getattr_str(interp, self_val, "filename")?;
    let lineno = getattr_str(interp, self_val, "lineno")?;
    Ok(Value::string(format!(
        "<{cls_name} {name} from {filename}:{lineno} ({examples_str})>"
    )))
}

pub(super) fn doctest_eq(
    interp: &mut Interpreter,
    self_val: &Value,
    other: &Value,
) -> Result<Value> {
    if !is_same_type(self_val, other) {
        return Ok(Value::not_implemented());
    }
    for attr in [
        "examples",
        "docstring",
        "globs",
        "name",
        "filename",
        "lineno",
    ] {
        let a = interp.get_attr(self_val, attr)?;
        let b = interp.get_attr(other, attr)?;
        if !py_eq(interp, &a, &b)? {
            return Ok(Value::bool_(false));
        }
    }
    Ok(Value::bool_(true))
}

pub(super) fn doctest_hash(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let tup = Value::tuple(vec![
        interp.get_attr(self_val, "docstring")?,
        interp.get_attr(self_val, "name")?,
        interp.get_attr(self_val, "filename")?,
        interp.get_attr(self_val, "lineno")?,
    ]);
    py_hash(interp, &tup)
}

pub(super) fn doctest_lt(
    interp: &mut Interpreter,
    self_val: &Value,
    other: &Value,
) -> Result<Value> {
    let dt_cls = with_state(|s| Value::py_class(Rc::clone(&s.doctest_cls)))?;
    if !isinstance(interp, other, &dt_cls)? {
        return Ok(Value::not_implemented());
    }
    let self_lineno = interp.get_attr(self_val, "lineno")?;
    let self_lno = if self_lineno.is_none() {
        Value::int(-1)
    } else {
        self_lineno
    };
    let other_lineno = interp.get_attr(other, "lineno")?;
    let other_lno = if other_lineno.is_none() {
        Value::int(-1)
    } else {
        other_lineno
    };
    let lhs = Value::tuple(vec![
        interp.get_attr(self_val, "name")?,
        interp.get_attr(self_val, "filename")?,
        self_lno,
        py_id(interp, self_val)?,
    ]);
    let rhs = Value::tuple(vec![
        interp.get_attr(other, "name")?,
        interp.get_attr(other, "filename")?,
        other_lno,
        py_id(interp, other)?,
    ]);
    let res = py_lt(interp, &lhs, &rhs)?;
    Ok(Value::bool_(res))
}

// ---------------------------------------------------------------------------
// DocTestParser
// ---------------------------------------------------------------------------

pub(super) fn parser_parse(
    interp: &mut Interpreter,
    self_val: &Value,
    string: Value,
    name: Value,
) -> Result<Value> {
    let raw = expect_str(interp, &string)?;
    let mut s = expand_tabs(&raw, 8);
    let min_indent_val = method(interp, self_val, "_min_indent", &[Value::string(&s)])?;
    let min_indent = py_int_val(interp, &min_indent_val)?.max(0) as usize;
    if min_indent > 0 {
        let stripped: Vec<&str> = s.split('\n').map(|l| slice_chars(l, min_indent)).collect();
        s = stripped.join("\n");
    }

    let offsets = char_byte_offsets(&s);
    let mut output: Vec<Value> = Vec::new();
    let mut charno: usize = 0;
    let mut lineno: i64 = 0;

    let example_re = interp.get_attr(self_val, "_EXAMPLE_RE")?;
    let iter_val = method(interp, &example_re, "finditer", &[Value::string(&s)])?;
    let matches = interp.collect_iterable(&iter_val)?;
    let example_cls = with_state(|s| Value::py_class(Rc::clone(&s.example_cls)))?;

    for m in matches {
        let m_start_val = method(interp, &m, "start", &[])?;
        let m_end_val = method(interp, &m, "end", &[])?;
        let m_start = py_int_val(interp, &m_start_val)?.max(0) as usize;
        let m_end = py_int_val(interp, &m_end_val)?.max(0) as usize;

        let pre = &s[offsets[charno]..offsets[m_start]];
        output.push(Value::string(pre));
        lineno += pre.matches('\n').count() as i64;

        let parsed = method(
            interp,
            self_val,
            "_parse_example",
            &[m.clone(), name.clone(), Value::int(lineno)],
        )?;
        let parts = interp.collect_iterable(&parsed)?;
        if parts.len() != 4 {
            return Err(value_error("_parse_example must return a 4-tuple"));
        }
        let source = parts[0].clone();
        let options = parts[1].clone();
        let want = parts[2].clone();
        let exc_msg = parts[3].clone();

        let is_blank_fn = interp.get_attr(self_val, "_IS_BLANK_OR_COMMENT")?;
        let is_blank = call(interp, is_blank_fn, std::slice::from_ref(&source))?;
        if !truthy(interp, &is_blank)? {
            let indent_group = method(interp, &m, "group", &[Value::string("indent")])?;
            let indent_len = py_len(interp, &indent_group)?;
            let ex = call_kw(
                interp,
                example_cls.clone(),
                &[source, want, exc_msg],
                &[
                    ("lineno", Value::int(lineno)),
                    ("indent", Value::int((min_indent + indent_len) as i64)),
                    ("options", options),
                ],
            )?;
            output.push(ex);
        }

        let inside = &s[offsets[m_start]..offsets[m_end]];
        lineno += inside.matches('\n').count() as i64;
        charno = m_end;
    }

    output.push(Value::string(&s[offsets[charno]..]));
    Ok(Value::list(output))
}

pub(super) fn parser_get_doctest(
    interp: &mut Interpreter,
    self_val: &Value,
    string: Value,
    globs: Value,
    name: Value,
    filename: Value,
    lineno: Value,
) -> Result<Value> {
    let examples = method(
        interp,
        self_val,
        "get_examples",
        &[string.clone(), name.clone()],
    )?;
    let dt_cls = with_state(|s| Value::py_class(Rc::clone(&s.doctest_cls)))?;
    call(
        interp,
        dt_cls,
        &[examples, globs, name, filename, lineno, string],
    )
}

pub(super) fn parser_get_examples(
    interp: &mut Interpreter,
    self_val: &Value,
    string: Value,
    name: Value,
) -> Result<Value> {
    let pieces_val = method(interp, self_val, "parse", &[string, name])?;
    let pieces = interp.collect_iterable(&pieces_val)?;
    let example_cls = with_state(|s| Value::py_class(Rc::clone(&s.example_cls)))?;
    let mut examples = Vec::new();
    for piece in pieces {
        if isinstance(interp, &piece, &example_cls)? {
            examples.push(piece);
        }
    }
    Ok(Value::list(examples))
}

pub(super) fn parser_parse_example(
    interp: &mut Interpreter,
    self_val: &Value,
    m: Value,
    name: Value,
    lineno: Value,
) -> Result<Value> {
    let indent_val = method(interp, &m, "group", &[Value::string("indent")])?;
    let indent_str = expect_str(interp, &indent_val)?;
    let indent = indent_str.chars().count();
    let lineno_i = py_int_val(interp, &lineno)?;

    let source_raw_val = method(interp, &m, "group", &[Value::string("source")])?;
    let source_raw = expect_str(interp, &source_raw_val)?;
    let source_lines: Vec<String> = source_raw.split('\n').map(str::to_owned).collect();
    let source_lines_val = Value::list(source_lines.iter().map(Value::string).collect());

    method(
        interp,
        self_val,
        "_check_prompt_blank",
        &[
            source_lines_val,
            Value::int(indent as i64),
            name.clone(),
            Value::int(lineno_i),
        ],
    )?;

    let rest_source_lines = Value::list(source_lines.iter().skip(1).map(Value::string).collect());
    let mut dot_prefix = " ".repeat(indent);
    dot_prefix.push('.');
    method(
        interp,
        self_val,
        "_check_prefix",
        &[
            rest_source_lines,
            Value::string(&dot_prefix),
            name.clone(),
            Value::int(lineno_i),
        ],
    )?;

    let source: String = source_lines
        .iter()
        .map(|sl| slice_chars(sl, indent + 4))
        .collect::<Vec<_>>()
        .join("\n");

    let want_raw_val = method(interp, &m, "group", &[Value::string("want")])?;
    let want_raw = expect_str(interp, &want_raw_val)?;
    let mut want_lines: Vec<String> = want_raw.split('\n').map(str::to_owned).collect();
    if want_lines.len() > 1
        && want_lines
            .last()
            .is_some_and(|l| l.bytes().all(|b| b == b' '))
    {
        want_lines.pop();
    }
    let want_lines_val = Value::list(want_lines.iter().map(Value::string).collect());
    method(
        interp,
        self_val,
        "_check_prefix",
        &[
            want_lines_val,
            Value::string(" ".repeat(indent)),
            name.clone(),
            Value::int(lineno_i + source_lines.len() as i64),
        ],
    )?;
    let want: String = want_lines
        .iter()
        .map(|wl| slice_chars(wl, indent))
        .collect::<Vec<_>>()
        .join("\n");

    let exc_re = interp.get_attr(self_val, "_EXCEPTION_RE")?;
    let exc_match = method(interp, &exc_re, "match", &[Value::string(&want)])?;
    let exc_msg = if truthy(interp, &exc_match)? {
        method(interp, &exc_match, "group", &[Value::string("msg")])?
    } else {
        Value::none()
    };

    let options = method(
        interp,
        self_val,
        "_find_options",
        &[Value::string(&source), name, Value::int(lineno_i)],
    )?;

    Ok(Value::tuple(vec![
        Value::string(source),
        options,
        Value::string(want),
        exc_msg,
    ]))
}

pub(super) fn parser_find_options(
    interp: &mut Interpreter,
    self_val: &Value,
    source: Value,
    name: Value,
    lineno: Value,
) -> Result<Value> {
    let options = Value::dict(PyDict::default());
    let opt_re = interp.get_attr(self_val, "_OPTION_DIRECTIVE_RE")?;
    let iter_val = method(interp, &opt_re, "finditer", std::slice::from_ref(&source))?;
    let matches = interp.collect_iterable(&iter_val)?;
    let opt_by_name = get_optionflags_dict(interp)?;
    let lineno_i = py_int_val(interp, &lineno)?;
    let name_s = str_of(interp, &name)?;

    for m in matches {
        let g1_val = method(interp, &m, "group", &[Value::int(1)])?;
        let g1 = expect_str(interp, &g1_val)?;
        let replaced = g1.replace(',', " ");
        for option in replaced.split_whitespace() {
            let mut chars = option.chars();
            let first = chars.next();
            let rest = chars.as_str();
            let valid_sign = matches!(first, Some('+' | '-'));
            let rest_val = Value::string(rest);
            let known = valid_sign && py_contains(interp, &rest_val, &opt_by_name)?;
            if !known {
                let opt_repr = repr_of(interp, &Value::string(option))?;
                return Err(value_error(format!(
                    "line {} of the doctest for {name_s} has an invalid option: {opt_repr}",
                    lineno_i + 1
                )));
            }
            let flag = method(interp, &opt_by_name, "__getitem__", &[rest_val])?;
            let enabled = Value::bool_(first == Some('+'));
            method(interp, &options, "__setitem__", &[flag, enabled])?;
        }
    }

    if truthy(interp, &options)? {
        let is_blank_fn = interp.get_attr(self_val, "_IS_BLANK_OR_COMMENT")?;
        let is_blank = call(interp, is_blank_fn, std::slice::from_ref(&source))?;
        if truthy(interp, &is_blank)? {
            let src_repr = repr_of(interp, &source)?;
            return Err(value_error(format!(
                "line {lineno_i} of the doctest for {name_s} has an option directive on a line with no example: {src_repr}"
            )));
        }
    }

    Ok(options)
}

pub(super) fn parser_min_indent(
    interp: &mut Interpreter,
    self_val: &Value,
    s: Value,
) -> Result<Value> {
    let indent_re = interp.get_attr(self_val, "_INDENT_RE")?;
    let found_val = method(interp, &indent_re, "findall", &[s])?;
    let found = interp.collect_iterable(&found_val)?;
    let mut min_len: Option<usize> = None;
    for item in found {
        let l = py_len(interp, &item)?;
        min_len = Some(match min_len {
            Some(cur) => cur.min(l),
            None => l,
        });
    }
    Ok(Value::int(min_len.unwrap_or(0) as i64))
}

pub(super) fn parser_check_prompt_blank(
    interp: &mut Interpreter,
    lines: Value,
    indent: Value,
    name: Value,
    lineno: Value,
) -> Result<Value> {
    let indent_u = py_int_val(interp, &indent)?.max(0) as usize;
    let lineno_i = py_int_val(interp, &lineno)?;
    let name_s = str_of(interp, &name)?;
    let line_list = interp.collect_iterable(&lines)?;
    for (i, line_val) in line_list.iter().enumerate() {
        let line = expect_str(interp, line_val)?;
        let chars: Vec<char> = line.chars().collect();
        if chars.len() >= indent_u + 4 && chars[indent_u + 3] != ' ' {
            let prompt: String = chars[indent_u..indent_u + 3].iter().collect();
            let line_repr = repr_of(interp, line_val)?;
            return Err(value_error(format!(
                "line {} of the docstring for {name_s} lacks blank after {prompt}: {line_repr}",
                lineno_i + (i as i64) + 1
            )));
        }
    }
    Ok(Value::none())
}

pub(super) fn parser_check_prefix(
    interp: &mut Interpreter,
    lines: Value,
    prefix: Value,
    name: Value,
    lineno: Value,
) -> Result<Value> {
    let prefix_s = expect_str(interp, &prefix)?;
    let lineno_i = py_int_val(interp, &lineno)?;
    let name_s = str_of(interp, &name)?;
    let line_list = interp.collect_iterable(&lines)?;
    for (i, line_val) in line_list.iter().enumerate() {
        let line = expect_str(interp, line_val)?;
        if !line.is_empty() && !line.starts_with(&prefix_s) {
            let line_repr = repr_of(interp, line_val)?;
            return Err(value_error(format!(
                "line {} of the docstring for {name_s} has inconsistent leading whitespace: {line_repr}",
                lineno_i + (i as i64) + 1
            )));
        }
    }
    Ok(Value::none())
}

/// Helper to build the compiled regex attributes on `DocTestParser` during `post_load_init`.
pub(super) fn install_parser_regexes(
    interp: &mut Interpreter,
    parser_cls: &super::support::ClassRc,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    let multiline = getattr_int(interp, &re_mod, "MULTILINE")?;
    let verbose = getattr_int(interp, &re_mod, "VERBOSE")?;
    let dotall = getattr_int(interp, &re_mod, "DOTALL")?;

    let example_re = method(
        interp,
        &re_mod,
        "compile",
        &[
            Value::string(EXAMPLE_RE_PATTERN),
            Value::int(multiline | verbose),
        ],
    )?;
    let exception_re = method(
        interp,
        &re_mod,
        "compile",
        &[
            Value::string(EXCEPTION_RE_PATTERN),
            Value::int(verbose | multiline | dotall),
        ],
    )?;
    let blank_re = method(
        interp,
        &re_mod,
        "compile",
        &[Value::string(IS_BLANK_OR_COMMENT_PATTERN)],
    )?;
    let is_blank_match = interp.get_attr(&blank_re, "match")?;
    let option_directive_re = method(
        interp,
        &re_mod,
        "compile",
        &[
            Value::string(OPTION_DIRECTIVE_PATTERN),
            Value::int(multiline),
        ],
    )?;
    let indent_re = method(
        interp,
        &re_mod,
        "compile",
        &[Value::string(INDENT_PATTERN), Value::int(multiline)],
    )?;

    use super::support::set_class_attr;
    set_class_attr(parser_cls, "_EXAMPLE_RE", example_re);
    set_class_attr(parser_cls, "_EXCEPTION_RE", exception_re);
    set_class_attr(parser_cls, "_IS_BLANK_OR_COMMENT", is_blank_match);
    set_class_attr(parser_cls, "_OPTION_DIRECTIVE_RE", option_directive_re);
    set_class_attr(parser_cls, "_INDENT_RE", indent_re);
    Ok(())
}
