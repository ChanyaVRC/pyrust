//! Help formatters: `HelpFormatter`, `HelpFormatter._Section`,
//! `RawDescriptionHelpFormatter`, `RawTextHelpFormatter`,
//! `ArgumentDefaultsHelpFormatter`, `MetavarTypeHelpFormatter`, and internal
//! helper callables/iterators (`_MetavarFormatter`, `_SubactionsIter`).

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, is_stop_iteration_error, values_are_identical};
use crate::value::{PyDict, PyKey, Value};

use super::support::{
    ONE_OR_MORE, OPTIONAL, PARSER, REMAINDER, ZERO_OR_MORE, call, compare, dict_from_pairs,
    format_mapping, format_percent, getattr_opt, gettext, hasattr, int_i64, is_suppress,
    is_tuple_value, iter_to_vec, method, method_kw, py_len, str_text, suppress_val, truthy,
    try_except, value_error, with_state,
};

// ---------------------------------------------------------------------------
// HelpFormatter._Section
// ---------------------------------------------------------------------------

pub(super) fn section_init(
    interp: &mut Interpreter,
    self_val: &Value,
    formatter: Value,
    parent: Value,
    heading: Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "formatter", formatter)?;
    interp.assign_attr(self_val.clone(), "parent", parent)?;
    interp.assign_attr(self_val.clone(), "heading", heading)?;
    interp.assign_attr(self_val.clone(), "items", Value::list(Vec::new()))?;
    Ok(Value::none())
}

pub(super) fn section_format_help(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let formatter = interp.get_attr(self_val, "formatter")?;
    let parent = interp.get_attr(self_val, "parent")?;
    if !parent.is_none() {
        method(interp, &formatter, "_indent", &[])?;
    }
    let join = interp.get_attr(&formatter, "_join_parts")?;
    let items_val = interp.get_attr(self_val, "items")?;
    let items = iter_to_vec(interp, &items_val)?;
    let mut rendered = Vec::with_capacity(items.len());
    for entry in items {
        let pair = iter_to_vec(interp, &entry)?;
        if pair.len() != 2 {
            return Err(value_error("expected (func, args) item in section"));
        }
        let args = iter_to_vec(interp, &pair[1])?;
        let part = call(interp, pair[0].clone(), &args)?;
        rendered.push(part);
    }
    let item_help = call(interp, join.clone(), &[Value::list(rendered)])?;
    if !parent.is_none() {
        method(interp, &formatter, "_dedent", &[])?;
    }

    if !truthy(interp, &item_help)? {
        return Ok(Value::string(""));
    }

    let heading_val = interp.get_attr(self_val, "heading")?;
    let heading = if !is_suppress(&heading_val)? && !heading_val.is_none() {
        let current_indent_val = interp.get_attr(&formatter, "_current_indent")?;
        let current_indent = int_i64(&current_indent_val).unwrap_or(0).max(0) as usize;
        let heading_tpl = gettext(interp, "%(heading)s:")?;
        let heading_text = format_mapping(
            interp,
            &heading_tpl,
            dict_from_pairs(&[("heading", heading_val)]),
        )?;
        Value::string(format!("{}{}\n", " ".repeat(current_indent), heading_text))
    } else {
        Value::string("")
    };

    call(
        interp,
        join,
        &[Value::list(vec![
            Value::string("\n"),
            heading,
            item_help,
            Value::string("\n"),
        ])],
    )
}

// ---------------------------------------------------------------------------
// _MetavarFormatter (callable returned by HelpFormatter._metavar_formatter)
// ---------------------------------------------------------------------------

pub(super) fn metavar_formatter_init(
    interp: &mut Interpreter,
    self_val: &Value,
    result: Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "_result", result)?;
    Ok(Value::none())
}

pub(super) fn metavar_formatter_call(
    interp: &mut Interpreter,
    self_val: &Value,
    tuple_size: Value,
) -> Result<Value> {
    let result = interp.get_attr(self_val, "_result")?;
    if is_tuple_value(interp, &result)? {
        return Ok(result);
    }
    interp.eval_binary(Value::tuple(vec![result]), BinaryOp::Mul, tuple_size)
}

// ---------------------------------------------------------------------------
// _SubactionsIter (iterator returned by HelpFormatter._iter_indented_subactions)
// ---------------------------------------------------------------------------

pub(super) struct SubactionsIterState {
    pub(super) formatter: Value,
    pub(super) action: Value,
    pub(super) inner: Option<Value>,
    pub(super) started: bool,
    pub(super) done: bool,
}

pub(super) fn subactions_iter_next(
    interp: &mut Interpreter,
    state: &mut SubactionsIterState,
) -> Result<Value> {
    if state.done {
        return Err(PyError::named("StopIteration", String::new()));
    }
    if !state.started {
        state.started = true;
        let Some(get_subactions) = getattr_opt(interp, &state.action, "_get_subactions")? else {
            state.done = true;
            return Err(PyError::named("StopIteration", String::new()));
        };
        method(interp, &state.formatter, "_indent", &[])?;
        let subactions = call(interp, get_subactions, &[])?;
        let inner = call(interp, Value::builtin_function("iter"), &[subactions])?;
        state.inner = Some(inner);
    }

    let Some(inner) = state.inner.clone() else {
        state.done = true;
        return Err(PyError::named("StopIteration", String::new()));
    };

    match call(interp, Value::builtin_function("next"), &[inner]) {
        Ok(item) => Ok(item),
        Err(err) if is_stop_iteration_error(&err) => {
            state.done = true;
            state.inner = None;
            method(interp, &state.formatter, "_dedent", &[])?;
            Err(PyError::named("StopIteration", String::new()))
        }
        Err(err) => {
            state.done = true;
            state.inner = None;
            Err(err)
        }
    }
}

// ---------------------------------------------------------------------------
// HelpFormatter
// ---------------------------------------------------------------------------

pub(super) fn help_formatter_init(
    interp: &mut Interpreter,
    self_val: &Value,
    prog: Value,
    indent_increment: Value,
    max_help_position: Value,
    width: Value,
) -> Result<Value> {
    let width_val = if width.is_none() {
        let shutil = interp.load_module("shutil")?;
        let term = method(interp, &shutil, "get_terminal_size", &[])?;
        let cols = interp.get_attr(&term, "columns")?;
        interp.eval_binary(cols, BinaryOp::Sub, Value::int(2))?
    } else {
        width
    };

    let width_minus_20 = interp.eval_binary(width_val.clone(), BinaryOp::Sub, Value::int(20))?;
    let indent_x2 = interp.eval_binary(indent_increment.clone(), BinaryOp::Mul, Value::int(2))?;
    let max_floor = if compare(interp, &width_minus_20, BinaryOp::Gt, &indent_x2)? {
        width_minus_20
    } else {
        indent_x2
    };
    let clamped_max_help = if compare(interp, &max_help_position, BinaryOp::Lt, &max_floor)? {
        max_help_position
    } else {
        max_floor
    };

    interp.assign_attr(self_val.clone(), "_prog", prog)?;
    interp.assign_attr(self_val.clone(), "_indent_increment", indent_increment)?;
    interp.assign_attr(self_val.clone(), "_max_help_position", clamped_max_help)?;
    interp.assign_attr(self_val.clone(), "_width", width_val)?;
    interp.assign_attr(self_val.clone(), "_current_indent", Value::int(0))?;
    interp.assign_attr(self_val.clone(), "_level", Value::int(0))?;
    interp.assign_attr(self_val.clone(), "_action_max_length", Value::int(0))?;

    let section_cls = interp.get_attr(self_val, "_Section")?;
    let root_section = call(interp, section_cls, &[self_val.clone(), Value::none()])?;
    interp.assign_attr(self_val.clone(), "_root_section", root_section.clone())?;
    interp.assign_attr(self_val.clone(), "_current_section", root_section)?;

    let (ws_matcher, lb_matcher) =
        with_state(|s| (s.whitespace_matcher.clone(), s.long_break_matcher.clone()))?;
    interp.assign_attr(self_val.clone(), "_whitespace_matcher", ws_matcher)?;
    interp.assign_attr(self_val.clone(), "_long_break_matcher", lb_matcher)?;

    Ok(Value::none())
}

pub(super) fn help_formatter_indent(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cur = interp.get_attr(self_val, "_current_indent")?;
    let inc = interp.get_attr(self_val, "_indent_increment")?;
    let new_indent = interp.eval_binary(cur, BinaryOp::Add, inc)?;
    interp.assign_attr(self_val.clone(), "_current_indent", new_indent)?;

    let lvl = interp.get_attr(self_val, "_level")?;
    let new_lvl = interp.eval_binary(lvl, BinaryOp::Add, Value::int(1))?;
    interp.assign_attr(self_val.clone(), "_level", new_lvl)?;
    Ok(Value::none())
}

pub(super) fn help_formatter_dedent(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cur = interp.get_attr(self_val, "_current_indent")?;
    let inc = interp.get_attr(self_val, "_indent_increment")?;
    let new_indent = interp.eval_binary(cur, BinaryOp::Sub, inc)?;
    interp.assign_attr(self_val.clone(), "_current_indent", new_indent.clone())?;

    if !compare(interp, &new_indent, BinaryOp::Ge, &Value::int(0))? {
        return Err(PyError::named(
            "AssertionError",
            "Indent decreased below 0.".to_string(),
        ));
    }

    let lvl = interp.get_attr(self_val, "_level")?;
    let new_lvl = interp.eval_binary(lvl, BinaryOp::Sub, Value::int(1))?;
    interp.assign_attr(self_val.clone(), "_level", new_lvl)?;
    Ok(Value::none())
}

pub(super) fn help_formatter_add_item(
    interp: &mut Interpreter,
    self_val: &Value,
    func: Value,
    args: Value,
) -> Result<Value> {
    let section = interp.get_attr(self_val, "_current_section")?;
    let items = interp.get_attr(&section, "items")?;
    method(interp, &items, "append", &[Value::tuple(vec![func, args])])?;
    Ok(Value::none())
}

pub(super) fn help_formatter_start_section(
    interp: &mut Interpreter,
    self_val: &Value,
    heading: Value,
) -> Result<Value> {
    method(interp, self_val, "_indent", &[])?;
    let section_cls = interp.get_attr(self_val, "_Section")?;
    let current = interp.get_attr(self_val, "_current_section")?;
    let section = call(interp, section_cls, &[self_val.clone(), current, heading])?;
    let fmt_help = interp.get_attr(&section, "format_help")?;
    method(
        interp,
        self_val,
        "_add_item",
        &[fmt_help, Value::list(Vec::new())],
    )?;
    interp.assign_attr(self_val.clone(), "_current_section", section)?;
    Ok(Value::none())
}

pub(super) fn help_formatter_end_section(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let current = interp.get_attr(self_val, "_current_section")?;
    let parent = interp.get_attr(&current, "parent")?;
    interp.assign_attr(self_val.clone(), "_current_section", parent)?;
    method(interp, self_val, "_dedent", &[])?;
    Ok(Value::none())
}

pub(super) fn help_formatter_add_text(
    interp: &mut Interpreter,
    self_val: &Value,
    text: Value,
) -> Result<Value> {
    if !is_suppress(&text)? && !text.is_none() {
        let fmt_text = interp.get_attr(self_val, "_format_text")?;
        method(
            interp,
            self_val,
            "_add_item",
            &[fmt_text, Value::list(vec![text])],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn help_formatter_add_usage(
    interp: &mut Interpreter,
    self_val: &Value,
    usage: Value,
    actions: Value,
    groups: Value,
    prefix: Value,
) -> Result<Value> {
    if !is_suppress(&usage)? {
        let args = Value::tuple(vec![usage, actions, groups, prefix]);
        let fmt_usage = interp.get_attr(self_val, "_format_usage")?;
        method(interp, self_val, "_add_item", &[fmt_usage, args])?;
    }
    Ok(Value::none())
}

pub(super) fn help_formatter_add_argument(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let help = interp.get_attr(&action, "help")?;
    if !is_suppress(&help)? {
        let get_invocation = interp.get_attr(self_val, "_format_action_invocation")?;
        let mut max_inv_len: i64 = {
            let inv = call(
                interp,
                get_invocation.clone(),
                std::slice::from_ref(&action),
            )?;
            py_len(interp, &inv)? as i64
        };

        let subactions = method(
            interp,
            self_val,
            "_iter_indented_subactions",
            std::slice::from_ref(&action),
        )?;
        let it = call(interp, Value::builtin_function("iter"), &[subactions])?;
        let next_fn = Value::builtin_function("next");
        loop {
            match call(interp, next_fn.clone(), std::slice::from_ref(&it)) {
                Ok(subaction) => {
                    let inv = call(interp, get_invocation.clone(), &[subaction])?;
                    let len = py_len(interp, &inv)? as i64;
                    if len > max_inv_len {
                        max_inv_len = len;
                    }
                }
                Err(err) if is_stop_iteration_error(&err) => break,
                Err(err) => return Err(err),
            }
        }

        let current_indent_val = interp.get_attr(self_val, "_current_indent")?;
        let current_indent = int_i64(&current_indent_val).unwrap_or(0);
        let action_length = max_inv_len + current_indent;
        let prev_max_val = interp.get_attr(self_val, "_action_max_length")?;
        let prev_max = int_i64(&prev_max_val).unwrap_or(0);
        interp.assign_attr(
            self_val.clone(),
            "_action_max_length",
            Value::int(prev_max.max(action_length)),
        )?;

        let fmt_action = interp.get_attr(self_val, "_format_action")?;
        method(
            interp,
            self_val,
            "_add_item",
            &[fmt_action, Value::list(vec![action])],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn help_formatter_add_arguments(
    interp: &mut Interpreter,
    self_val: &Value,
    actions: Value,
) -> Result<Value> {
    for action in iter_to_vec(interp, &actions)? {
        method(interp, self_val, "add_argument", &[action])?;
    }
    Ok(Value::none())
}

pub(super) fn help_formatter_format_help(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let root = interp.get_attr(self_val, "_root_section")?;
    let mut help = method(interp, &root, "format_help", &[])?;
    if truthy(interp, &help)? {
        let matcher = interp.get_attr(self_val, "_long_break_matcher")?;
        help = method(interp, &matcher, "sub", &[Value::string("\n\n"), help])?;
        let text = str_text(interp, &help)?;
        let stripped = text.trim_matches('\n');
        help = Value::string(format!("{stripped}\n"));
    }
    Ok(help)
}

pub(super) fn help_formatter_join_parts(
    interp: &mut Interpreter,
    part_strings: Value,
) -> Result<Value> {
    let items = iter_to_vec(interp, &part_strings)?;
    let mut out = String::new();
    for part in items {
        if truthy(interp, &part)? && !is_suppress(&part)? {
            out.push_str(&str_text(interp, &part)?);
        }
    }
    Ok(Value::string(out))
}

fn wrap_usage_lines(
    parts: &[String],
    indent: &str,
    prefix: Option<&str>,
    text_width: isize,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line: Vec<&str> = Vec::new();
    let indent_len = indent.chars().count() as isize;
    let mut line_len: isize = match prefix {
        Some(p) => p.chars().count() as isize - 1,
        None => indent_len - 1,
    };
    for part in parts {
        let part_len = part.chars().count() as isize;
        if line_len + 1 + part_len > text_width && !line.is_empty() {
            lines.push(format!("{indent}{}", line.join(" ")));
            line.clear();
            line_len = indent_len - 1;
        }
        line.push(part.as_str());
        line_len += part_len + 1;
    }
    if !line.is_empty() {
        lines.push(format!("{indent}{}", line.join(" ")));
    }
    if prefix.is_some() && !lines.is_empty() {
        let drop_chars = indent.chars().count();
        let first = lines[0].chars().skip(drop_chars).collect();
        lines[0] = first;
    }
    lines
}

pub(super) fn help_formatter_format_usage(
    interp: &mut Interpreter,
    self_val: &Value,
    usage: Value,
    actions: Value,
    groups: Value,
    prefix: Value,
) -> Result<Value> {
    let prefix_str = if prefix.is_none() {
        gettext(interp, "usage: ")?
    } else {
        str_text(interp, &prefix)?
    };
    let prog_val = interp.get_attr(self_val, "_prog")?;

    let actions_vec = iter_to_vec(interp, &actions)?;

    let usage_str = if !usage.is_none() {
        let u = str_text(interp, &usage)?;
        format_mapping(interp, &u, dict_from_pairs(&[("prog", prog_val)]))?
    } else if actions_vec.is_empty() {
        format_mapping(interp, "%(prog)s", dict_from_pairs(&[("prog", prog_val)]))?
    } else {
        let prog = format_mapping(interp, "%(prog)s", dict_from_pairs(&[("prog", prog_val)]))?;

        let mut optionals = Vec::new();
        let mut positionals = Vec::new();
        for action in &actions_vec {
            let opt_strings = interp.get_attr(action, "option_strings")?;
            if truthy(interp, &opt_strings)? {
                optionals.push(action.clone());
            } else {
                positionals.push(action.clone());
            }
        }

        let format_fn = interp.get_attr(self_val, "_format_actions_usage")?;
        let mut combined = Vec::with_capacity(optionals.len() + positionals.len());
        combined.extend(optionals.iter().cloned());
        combined.extend(positionals.iter().cloned());
        let action_usage_val = call(
            interp,
            format_fn.clone(),
            &[Value::list(combined), groups.clone()],
        )?;
        let action_usage = str_text(interp, &action_usage_val)?;

        let mut usage_str = if !prog.is_empty() && !action_usage.is_empty() {
            format!("{prog} {action_usage}")
        } else if !prog.is_empty() {
            prog.clone()
        } else {
            action_usage
        };

        let width_val = interp.get_attr(self_val, "_width")?;
        let cur_indent_val = interp.get_attr(self_val, "_current_indent")?;
        let text_width =
            (int_i64(&width_val).unwrap_or(78) - int_i64(&cur_indent_val).unwrap_or(0)) as isize;

        let prefix_len = prefix_str.chars().count() as isize;
        let usage_len = usage_str.chars().count() as isize;

        if prefix_len + usage_len > text_width {
            let part_regexp = r"\(.*?\)+(?=\s|$)|\[.*?\]+(?=\s|$)|\S+";
            let opt_usage_val = call(
                interp,
                format_fn.clone(),
                &[Value::list(optionals), groups.clone()],
            )?;
            let pos_usage_val = call(interp, format_fn, &[Value::list(positionals), groups])?;
            let opt_usage = str_text(interp, &opt_usage_val)?;
            let pos_usage = str_text(interp, &pos_usage_val)?;

            let re_mod = interp.load_module("re")?;
            let opt_parts_val = method(
                interp,
                &re_mod,
                "findall",
                &[Value::string(part_regexp), Value::string(opt_usage.clone())],
            )?;
            let pos_parts_val = method(
                interp,
                &re_mod,
                "findall",
                &[Value::string(part_regexp), Value::string(pos_usage.clone())],
            )?;
            let mut opt_parts = Vec::new();
            for p in iter_to_vec(interp, &opt_parts_val)? {
                opt_parts.push(str_text(interp, &p)?);
            }
            let mut pos_parts = Vec::new();
            for p in iter_to_vec(interp, &pos_parts_val)? {
                pos_parts.push(str_text(interp, &p)?);
            }
            if opt_parts.join(" ") != opt_usage || pos_parts.join(" ") != pos_usage {
                return Err(PyError::named("AssertionError", String::new()));
            }

            let prog_len = prog.chars().count() as isize;
            let lines = if ((prefix_len + prog_len) as f64) <= 0.75 * (text_width as f64) {
                let indent = " ".repeat((prefix_len + prog_len + 1).max(0) as usize);
                if !opt_parts.is_empty() {
                    let mut first = Vec::with_capacity(1 + opt_parts.len());
                    first.push(prog);
                    first.extend(opt_parts);
                    let mut lines =
                        wrap_usage_lines(&first, &indent, Some(&prefix_str), text_width);
                    lines.extend(wrap_usage_lines(&pos_parts, &indent, None, text_width));
                    lines
                } else if !pos_parts.is_empty() {
                    let mut first = Vec::with_capacity(1 + pos_parts.len());
                    first.push(prog);
                    first.extend(pos_parts);
                    wrap_usage_lines(&first, &indent, Some(&prefix_str), text_width)
                } else {
                    vec![prog]
                }
            } else {
                let indent = " ".repeat(prefix_len.max(0) as usize);
                let mut all_parts = Vec::with_capacity(opt_parts.len() + pos_parts.len());
                all_parts.extend(opt_parts.iter().cloned());
                all_parts.extend(pos_parts.iter().cloned());
                let mut lines = wrap_usage_lines(&all_parts, &indent, None, text_width);
                if lines.len() > 1 {
                    lines.clear();
                    lines.extend(wrap_usage_lines(&opt_parts, &indent, None, text_width));
                    lines.extend(wrap_usage_lines(&pos_parts, &indent, None, text_width));
                }
                let mut full = Vec::with_capacity(1 + lines.len());
                full.push(prog);
                full.extend(lines);
                full
            };
            usage_str = lines.join("\n");
        }
        usage_str
    };

    Ok(Value::string(format!("{prefix_str}{usage_str}\n\n")))
}

fn vec_contains_action(interp: &mut Interpreter, list: &[Value], target: &Value) -> Result<bool> {
    for item in list {
        if values_are_identical(item, target) || compare(interp, item, BinaryOp::Eq, target)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn find_action_index(
    interp: &mut Interpreter,
    actions: &[Value],
    target: &Value,
) -> Result<Option<usize>> {
    for (idx, item) in actions.iter().enumerate() {
        if values_are_identical(item, target) || compare(interp, item, BinaryOp::Eq, target)? {
            return Ok(Some(idx));
        }
    }
    Ok(None)
}

fn clean_usage_brackets(mut text: String) -> String {
    // Equivalent to CPython's:
    //   open = r'[\[(]'
    //   close = r'[\])]'
    //   text = _re.sub(r'(%s) ' % open, r'\1', text)
    //   text = _re.sub(r' (%s)' % close, r'\1', text)
    //   text = _re.sub(r'%s *%s' % (open, close), r'', text)
    //   text = text.strip()
    let mut step1 = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if (chars[i] == '[' || chars[i] == '(') && i + 1 < chars.len() && chars[i + 1] == ' ' {
            step1.push(chars[i]);
            i += 2;
        } else {
            step1.push(chars[i]);
            i += 1;
        }
    }

    let mut step2 = String::with_capacity(step1.len());
    let chars2: Vec<char> = step1.chars().collect();
    let mut i = 0;
    while i < chars2.len() {
        if chars2[i] == ' '
            && i + 1 < chars2.len()
            && (chars2[i + 1] == ']' || chars2[i + 1] == ')')
        {
            step2.push(chars2[i + 1]);
            i += 2;
        } else {
            step2.push(chars2[i]);
            i += 1;
        }
    }

    // Remove r'[\[(] *[\])]'
    let mut step3 = String::with_capacity(step2.len());
    let chars3: Vec<char> = step2.chars().collect();
    let mut i = 0;
    while i < chars3.len() {
        if chars3[i] == '[' || chars3[i] == '(' {
            let mut j = i + 1;
            while j < chars3.len() && chars3[j] == ' ' {
                j += 1;
            }
            if j < chars3.len() && (chars3[j] == ']' || chars3[j] == ')') {
                i = j + 1;
                continue;
            }
        }
        step3.push(chars3[i]);
        i += 1;
    }

    text = step3.trim().to_string();
    text
}

pub(super) fn help_formatter_format_actions_usage(
    interp: &mut Interpreter,
    self_val: &Value,
    actions: Value,
    groups: Value,
) -> Result<Value> {
    let actions_vec = iter_to_vec(interp, &actions)?;
    let groups_vec = iter_to_vec(interp, &groups)?;

    let mut group_actions: Vec<Value> = Vec::new();
    let mut inserts: BTreeMap<usize, String> = BTreeMap::new();

    for group in &groups_vec {
        let ga_val = interp.get_attr(group, "_group_actions")?;
        let ga = iter_to_vec(interp, &ga_val)?;
        if ga.is_empty() {
            let gs = str_text(interp, group)?;
            return Err(value_error(format!("empty group {gs}")));
        }

        let Some(start) = find_action_index(interp, &actions_vec, &ga[0])? else {
            continue;
        };
        let group_action_count = ga.len();
        let end = start + group_action_count;
        if end <= actions_vec.len() {
            let mut slice_matches = true;
            for (a, b) in actions_vec[start..end].iter().zip(ga.iter()) {
                if !values_are_identical(a, b) && !compare(interp, a, BinaryOp::Eq, b)? {
                    slice_matches = false;
                    break;
                }
            }
            if slice_matches {
                let mut suppressed_count = 0usize;
                for action in &ga {
                    if !vec_contains_action(interp, &group_actions, action)? {
                        group_actions.push(action.clone());
                    }
                    let help = interp.get_attr(action, "help")?;
                    if is_suppress(&help)? {
                        suppressed_count += 1;
                    }
                }
                let exposed_count = group_action_count - suppressed_count;
                if exposed_count == 0 {
                    continue;
                }
                let req = interp.get_attr(group, "required")?;
                if !truthy(interp, &req)? {
                    inserts
                        .entry(start)
                        .and_modify(|s| s.push_str(" ["))
                        .or_insert_with(|| "[".to_string());
                    inserts
                        .entry(end)
                        .and_modify(|s| s.push(']'))
                        .or_insert_with(|| "]".to_string());
                } else if exposed_count > 1 {
                    inserts
                        .entry(start)
                        .and_modify(|s| s.push_str(" ("))
                        .or_insert_with(|| "(".to_string());
                    inserts
                        .entry(end)
                        .and_modify(|s| s.push(')'))
                        .or_insert_with(|| ")".to_string());
                }
                for i in (start + 1)..end {
                    inserts.insert(i, "|".to_string());
                }
            }
        }
    }

    let mut parts: Vec<Option<String>> = Vec::with_capacity(actions_vec.len());
    for (i, action) in actions_vec.iter().enumerate() {
        let help = interp.get_attr(action, "help")?;
        if is_suppress(&help)? {
            parts.push(None);
            if inserts.get(&i).map(String::as_str) == Some("|") {
                inserts.remove(&i);
            } else if inserts.get(&(i + 1)).map(String::as_str) == Some("|") {
                inserts.remove(&(i + 1));
            }
            continue;
        }

        let opt_strings = interp.get_attr(action, "option_strings")?;
        if !truthy(interp, &opt_strings)? {
            let default = method(
                interp,
                self_val,
                "_get_default_metavar_for_positional",
                std::slice::from_ref(action),
            )?;
            let part_val = method(interp, self_val, "_format_args", &[action.clone(), default])?;
            let mut part = str_text(interp, &part_val)?;
            if vec_contains_action(interp, &group_actions, action)?
                && part.starts_with('[')
                && part.ends_with(']')
            {
                part = part[1..part.len() - 1].to_string();
            }
            parts.push(Some(part));
        } else {
            let opts = iter_to_vec(interp, &opt_strings)?;
            let option_string = str_text(interp, &opts[0])?;
            let nargs = interp.get_attr(action, "nargs")?;
            let mut part = if compare(interp, &nargs, BinaryOp::Eq, &Value::int(0))? {
                let u = method(interp, action, "format_usage", &[])?;
                str_text(interp, &u)?
            } else {
                let default = method(
                    interp,
                    self_val,
                    "_get_default_metavar_for_optional",
                    std::slice::from_ref(action),
                )?;
                let args_val =
                    method(interp, self_val, "_format_args", &[action.clone(), default])?;
                let args_string = str_text(interp, &args_val)?;
                format!("{option_string} {args_string}")
            };

            let req = interp.get_attr(action, "required")?;
            if !truthy(interp, &req)? && !vec_contains_action(interp, &group_actions, action)? {
                part = format!("[{part}]");
            }
            parts.push(Some(part));
        }
    }

    for (idx, ins) in inserts.into_iter().rev() {
        let pos = idx.min(parts.len());
        parts.insert(pos, Some(ins));
    }

    let joined = parts
        .into_iter()
        .flatten()
        .collect::<Vec<String>>()
        .join(" ");

    Ok(Value::string(clean_usage_brackets(joined)))
}

pub(super) fn help_formatter_format_text(
    interp: &mut Interpreter,
    self_val: &Value,
    text: Value,
) -> Result<Value> {
    let mut text_str = str_text(interp, &text)?;
    if text_str.contains("%(prog)") {
        let prog = interp.get_attr(self_val, "_prog")?;
        text_str = format_mapping(interp, &text_str, dict_from_pairs(&[("prog", prog)]))?;
    }
    let width_val = interp.get_attr(self_val, "_width")?;
    let cur_indent_val = interp.get_attr(self_val, "_current_indent")?;
    let width = int_i64(&width_val).unwrap_or(78);
    let cur_indent = int_i64(&cur_indent_val).unwrap_or(0);
    let text_width = (width - cur_indent).max(11);
    let indent = " ".repeat(cur_indent.max(0) as usize);
    let filled = method(
        interp,
        self_val,
        "_fill_text",
        &[
            Value::string(text_str),
            Value::int(text_width),
            Value::string(indent),
        ],
    )?;
    let filled_str = str_text(interp, &filled)?;
    Ok(Value::string(format!("{filled_str}\n\n")))
}

pub(super) fn help_formatter_format_action(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let action_max_len = int_i64(&interp.get_attr(self_val, "_action_max_length")?).unwrap_or(0);
    let max_help_pos = int_i64(&interp.get_attr(self_val, "_max_help_position")?).unwrap_or(24);
    let width = int_i64(&interp.get_attr(self_val, "_width")?).unwrap_or(78);
    let current_indent = int_i64(&interp.get_attr(self_val, "_current_indent")?).unwrap_or(0);

    let help_position = (action_max_len + 2).min(max_help_pos);
    let help_width = (width - help_position).max(11);
    let action_width = help_position - current_indent - 2;

    let action_header_val = method(
        interp,
        self_val,
        "_format_action_invocation",
        std::slice::from_ref(&action),
    )?;
    let raw_header = str_text(interp, &action_header_val)?;
    let header_chars = raw_header.chars().count() as i64;
    let indent_spaces = " ".repeat(current_indent.max(0) as usize);

    let help_attr = interp.get_attr(&action, "help")?;
    let has_help = truthy(interp, &help_attr)?;

    let (action_header, indent_first): (String, i64) = if !has_help {
        (format!("{indent_spaces}{raw_header}\n"), 0)
    } else if header_chars <= action_width {
        let pad = (action_width - header_chars).max(0) as usize;
        (
            format!("{indent_spaces}{raw_header}{}  ", " ".repeat(pad)),
            0,
        )
    } else {
        (format!("{indent_spaces}{raw_header}\n"), help_position)
    };

    let mut parts: Vec<Value> = vec![Value::string(action_header.clone())];

    let help_non_blank = if has_help {
        let stripped = method(interp, &help_attr, "strip", &[])?;
        truthy(interp, &stripped)?
    } else {
        false
    };

    if help_non_blank {
        let help_text = method(
            interp,
            self_val,
            "_expand_help",
            std::slice::from_ref(&action),
        )?;
        if truthy(interp, &help_text)? {
            let help_lines_val = method(
                interp,
                self_val,
                "_split_lines",
                &[help_text, Value::int(help_width)],
            )?;
            let help_lines = iter_to_vec(interp, &help_lines_val)?;
            if !help_lines.is_empty() {
                let first_line = str_text(interp, &help_lines[0])?;
                parts.push(Value::string(format!(
                    "{}{}\n",
                    " ".repeat(indent_first.max(0) as usize),
                    first_line
                )));
                let subsequent_indent = " ".repeat(help_position.max(0) as usize);
                for line_val in &help_lines[1..] {
                    let line = str_text(interp, line_val)?;
                    parts.push(Value::string(format!("{subsequent_indent}{line}\n")));
                }
            }
        }
    } else if !action_header.ends_with('\n') {
        parts.push(Value::string("\n"));
    }

    let subactions = method(
        interp,
        self_val,
        "_iter_indented_subactions",
        std::slice::from_ref(&action),
    )?;
    let it = call(interp, Value::builtin_function("iter"), &[subactions])?;
    let next_fn = Value::builtin_function("next");
    loop {
        match call(interp, next_fn.clone(), std::slice::from_ref(&it)) {
            Ok(subaction) => {
                let sub_help = method(interp, self_val, "_format_action", &[subaction])?;
                parts.push(sub_help);
            }
            Err(err) if is_stop_iteration_error(&err) => break,
            Err(err) => return Err(err),
        }
    }

    method(interp, self_val, "_join_parts", &[Value::list(parts)])
}

pub(super) fn help_formatter_format_action_invocation(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let opt_strings = interp.get_attr(&action, "option_strings")?;
    if !truthy(interp, &opt_strings)? {
        let default = method(
            interp,
            self_val,
            "_get_default_metavar_for_positional",
            std::slice::from_ref(&action),
        )?;
        let mv_fmt = method(interp, self_val, "_metavar_formatter", &[action, default])?;
        let tup = call(interp, mv_fmt, &[Value::int(1)])?;
        let items = iter_to_vec(interp, &tup)?;
        if items.len() != 1 {
            return Err(value_error(format!(
                "not enough values to unpack (expected 1, got {})",
                items.len()
            )));
        }
        Ok(items[0].clone())
    } else {
        let opts = iter_to_vec(interp, &opt_strings)?;
        let nargs = interp.get_attr(&action, "nargs")?;
        let mut parts = Vec::with_capacity(opts.len());
        if compare(interp, &nargs, BinaryOp::Eq, &Value::int(0))? {
            for opt in opts {
                parts.push(str_text(interp, &opt)?);
            }
        } else {
            let default = method(
                interp,
                self_val,
                "_get_default_metavar_for_optional",
                std::slice::from_ref(&action),
            )?;
            let args_val = method(interp, self_val, "_format_args", &[action, default])?;
            let args_string = str_text(interp, &args_val)?;
            for opt in opts {
                let opt_s = str_text(interp, &opt)?;
                parts.push(format!("{opt_s} {args_string}"));
            }
        }
        Ok(Value::string(parts.join(", ")))
    }
}

pub(super) fn help_formatter_metavar_formatter(
    interp: &mut Interpreter,
    action: Value,
    default_metavar: Value,
) -> Result<Value> {
    let metavar = interp.get_attr(&action, "metavar")?;
    let result = if !metavar.is_none() {
        metavar
    } else {
        let choices = interp.get_attr(&action, "choices")?;
        if !choices.is_none() {
            let items = iter_to_vec(interp, &choices)?;
            let mut choice_strs = Vec::with_capacity(items.len());
            for c in items {
                choice_strs.push(str_text(interp, &c)?);
            }
            Value::string(format!("{{{}}}", choice_strs.join(",")))
        } else {
            default_metavar
        }
    };

    let cls = with_state(|s| Rc::clone(&s.metavar_formatter_class))?;
    call(interp, Value::py_class(cls), &[result])
}

pub(super) fn help_formatter_format_args(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
    default_metavar: Value,
) -> Result<Value> {
    let get_metavar = method(
        interp,
        self_val,
        "_metavar_formatter",
        &[action.clone(), default_metavar],
    )?;
    let nargs = interp.get_attr(&action, "nargs")?;

    let result = if nargs.is_none() {
        let mv = call(interp, get_metavar, &[Value::int(1)])?;
        format_percent(interp, "%s", mv)?
    } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(OPTIONAL))? {
        let mv = call(interp, get_metavar, &[Value::int(1)])?;
        format_percent(interp, "[%s]", mv)?
    } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(ZERO_OR_MORE))? {
        let mv = call(interp, get_metavar, &[Value::int(1)])?;
        if py_len(interp, &mv)? == 2 {
            format_percent(interp, "[%s [%s ...]]", mv)?
        } else {
            format_percent(interp, "[%s ...]", mv)?
        }
    } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(ONE_OR_MORE))? {
        let mv = call(interp, get_metavar, &[Value::int(2)])?;
        format_percent(interp, "%s [%s ...]", mv)?
    } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(REMAINDER))? {
        "...".to_string()
    } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(PARSER))? {
        let mv = call(interp, get_metavar, &[Value::int(1)])?;
        format_percent(interp, "%s ...", mv)?
    } else if compare(interp, &nargs, BinaryOp::Eq, &suppress_val()?)? {
        String::new()
    } else {
        let range_res = try_except(interp, "TypeError", |interp| {
            call(
                interp,
                Value::builtin_function("range"),
                std::slice::from_ref(&nargs),
            )
        })?;
        let range_val = match range_res {
            Ok(v) => v,
            Err(_) => return Err(value_error("invalid nargs value")),
        };
        let count = py_len(interp, &range_val)?;
        let formats = vec!["%s"; count].join(" ");
        let mv = call(interp, get_metavar, &[nargs])?;
        format_percent(interp, &formats, mv)?
    };

    Ok(Value::string(result))
}

pub(super) fn help_formatter_expand_help(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let vars_dict = call(
        interp,
        Value::builtin_function("vars"),
        std::slice::from_ref(&action),
    )?;
    let items_val = method(interp, &vars_dict, "items", &[])?;
    let items = iter_to_vec(interp, &items_val)?;
    let mut params = PyDict::default();
    for entry in items {
        let pair = iter_to_vec(interp, &entry)?;
        if pair.len() == 2 {
            let key = str_text(interp, &pair[0])?;
            let val = pair[1].clone();
            if is_suppress(&val)? {
                continue;
            }
            let val = if hasattr(interp, &val, "__name__")? {
                interp.get_attr(&val, "__name__")?
            } else {
                val
            };
            params.insert(PyKey::str_from(&key), val);
        }
    }
    let prog = interp.get_attr(self_val, "_prog")?;
    if !is_suppress(&prog)? {
        let prog = if hasattr(interp, &prog, "__name__")? {
            interp.get_attr(&prog, "__name__")?
        } else {
            prog
        };
        params.insert(PyKey::str_from("prog"), prog);
    }

    if let Some(choices) = params.get(&PyKey::str_from("choices")).cloned()
        && !choices.is_none()
    {
        let items = iter_to_vec(interp, &choices)?;
        let mut choice_strs = Vec::with_capacity(items.len());
        for c in items {
            choice_strs.push(str_text(interp, &c)?);
        }
        params.insert(
            PyKey::str_from("choices"),
            Value::string(choice_strs.join(", ")),
        );
    }

    let help_str_val = method(interp, self_val, "_get_help_string", &[action])?;
    let help_str = str_text(interp, &help_str_val)?;
    let expanded = format_mapping(interp, &help_str, Value::dict(params))?;
    Ok(Value::string(expanded))
}

pub(super) fn help_formatter_iter_indented_subactions(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.subactions_iter_class))?;
    call(interp, Value::py_class(cls), &[self_val.clone(), action])
}

pub(super) fn help_formatter_split_lines(
    interp: &mut Interpreter,
    self_val: &Value,
    text: Value,
    width: Value,
) -> Result<Value> {
    let matcher = interp.get_attr(self_val, "_whitespace_matcher")?;
    let collapsed = method(interp, &matcher, "sub", &[Value::string(" "), text])?;
    let stripped = method(interp, &collapsed, "strip", &[])?;
    let textwrap = interp.load_module("textwrap")?;
    method(interp, &textwrap, "wrap", &[stripped, width])
}

pub(super) fn help_formatter_fill_text(
    interp: &mut Interpreter,
    self_val: &Value,
    text: Value,
    width: Value,
    indent: Value,
) -> Result<Value> {
    let matcher = interp.get_attr(self_val, "_whitespace_matcher")?;
    let collapsed = method(interp, &matcher, "sub", &[Value::string(" "), text])?;
    let stripped = method(interp, &collapsed, "strip", &[])?;
    let textwrap = interp.load_module("textwrap")?;
    method_kw(
        interp,
        &textwrap,
        "fill",
        &[stripped, width],
        &[
            ("initial_indent", indent.clone()),
            ("subsequent_indent", indent),
        ],
    )
}

pub(super) fn help_formatter_get_help_string(
    interp: &mut Interpreter,
    action: Value,
) -> Result<Value> {
    interp.get_attr(&action, "help")
}

pub(super) fn help_formatter_get_default_metavar_for_optional(
    interp: &mut Interpreter,
    action: Value,
) -> Result<Value> {
    let dest = interp.get_attr(&action, "dest")?;
    method(interp, &dest, "upper", &[])
}

pub(super) fn help_formatter_get_default_metavar_for_positional(
    interp: &mut Interpreter,
    action: Value,
) -> Result<Value> {
    interp.get_attr(&action, "dest")
}

// ---------------------------------------------------------------------------
// Subclass formatters
// ---------------------------------------------------------------------------

pub(super) fn raw_description_fill_text(
    interp: &mut Interpreter,
    text: Value,
    indent: Value,
) -> Result<Value> {
    let lines_val = method_kw(
        interp,
        &text,
        "splitlines",
        &[],
        &[("keepends", Value::bool_(true))],
    )?;
    let lines = iter_to_vec(interp, &lines_val)?;
    let indent_str = str_text(interp, &indent)?;
    let mut out = String::new();
    for line in lines {
        out.push_str(&indent_str);
        out.push_str(&str_text(interp, &line)?);
    }
    Ok(Value::string(out))
}

pub(super) fn raw_text_split_lines(interp: &mut Interpreter, text: Value) -> Result<Value> {
    method(interp, &text, "splitlines", &[])
}

pub(super) fn argument_defaults_get_help_string(
    interp: &mut Interpreter,
    action: Value,
) -> Result<Value> {
    let help_val = interp.get_attr(&action, "help")?;
    let mut help = if help_val.is_none() {
        String::new()
    } else {
        str_text(interp, &help_val)?
    };
    if !help.contains("%(default)") {
        let default = interp.get_attr(&action, "default")?;
        if !is_suppress(&default)? {
            let opt_strings = interp.get_attr(&action, "option_strings")?;
            let nargs = interp.get_attr(&action, "nargs")?;
            let is_defaulting_nargs =
                compare(interp, &nargs, BinaryOp::Eq, &Value::string(OPTIONAL))?
                    || compare(interp, &nargs, BinaryOp::Eq, &Value::string(ZERO_OR_MORE))?;
            if truthy(interp, &opt_strings)? || is_defaulting_nargs {
                let suffix = gettext(interp, " (default: %(default)s)")?;
                help.push_str(&suffix);
            }
        }
    }
    Ok(Value::string(help))
}

pub(super) fn metavar_type_get_default_metavar(
    interp: &mut Interpreter,
    action: Value,
) -> Result<Value> {
    let ty = interp.get_attr(&action, "type")?;
    interp.get_attr(&ty, "__name__")
}
