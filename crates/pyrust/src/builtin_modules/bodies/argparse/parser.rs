//! `ArgumentParser` implementation.

use std::collections::BTreeMap;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, values_are_identical};
use crate::value::{PyDict, PyKey, Value};

use super::support::{
    ONE_OR_MORE, OPTIONAL, PARSER, REMAINDER, UNRECOGNIZED_ARGS_ATTR, ZERO_OR_MORE, attr_str, call,
    call_expanded, call_kw, compare, delattr, dict_from_pairs, format_mapping, format_percent,
    get_action_name, getattr_opt, gettext, gettext_val, hasattr, int_i64, is_callable,
    is_str_value, is_suppress, iter_to_vec, method, method_kw, ngettext, py_len,
    raise_argument_error, repr_of, str_text, super_method_kw, suppress_val, truthy, try_except,
    try_except_class, try_except_names, type_error, value_error, warn_default, with_state,
};

fn vec_contains_action(interp: &mut Interpreter, list: &[Value], target: &Value) -> Result<bool> {
    for item in list {
        if values_are_identical(item, target) || compare(interp, item, BinaryOp::Eq, target)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn find_conflicts_entry<'a>(
    interp: &mut Interpreter,
    conflicts: &'a mut Vec<(Value, Vec<Value>)>,
    action: &Value,
) -> Result<&'a mut Vec<Value>> {
    let mut found_idx = None;
    for (i, (k, _)) in conflicts.iter().enumerate() {
        if values_are_identical(k, action) || compare(interp, k, BinaryOp::Eq, action)? {
            found_idx = Some(i);
            break;
        }
    }
    if let Some(idx) = found_idx {
        Ok(&mut conflicts[idx].1)
    } else {
        conflicts.push((action.clone(), Vec::new()));
        Ok(&mut conflicts.last_mut().expect("just pushed").1)
    }
}

fn get_conflicts<'a>(
    interp: &mut Interpreter,
    conflicts: &'a [(Value, Vec<Value>)],
    action: &Value,
) -> Result<Option<&'a [Value]>> {
    for (k, v) in conflicts {
        if values_are_identical(k, action) || compare(interp, k, BinaryOp::Eq, action)? {
            return Ok(Some(v.as_slice()));
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// __init__ & _get_kwargs
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn parser_init(
    interp: &mut Interpreter,
    self_val: &Value,
    prog: Value,
    usage: Value,
    description: Value,
    epilog: Value,
    parents: Value,
    formatter_class: Value,
    prefix_chars: Value,
    fromfile_prefix_chars: Value,
    argument_default: Value,
    conflict_handler: Value,
    add_help: Value,
    allow_abbrev: Value,
    exit_on_error: Value,
) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.argument_parser_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("description", description),
            ("prefix_chars", prefix_chars.clone()),
            ("argument_default", argument_default),
            ("conflict_handler", conflict_handler),
        ],
    )?;

    let prog = if prog.is_none() {
        let sys = interp.load_module("sys")?;
        let argv = interp.get_attr(&sys, "argv")?;
        let argv_vec = iter_to_vec(interp, &argv)?;
        if let Some(first) = argv_vec.first() {
            let os = interp.load_module("os")?;
            let os_path = interp.get_attr(&os, "path")?;
            method(interp, &os_path, "basename", std::slice::from_ref(first))?
        } else {
            Value::string("")
        }
    } else {
        prog
    };

    interp.assign_attr(self_val.clone(), "prog", prog)?;
    interp.assign_attr(self_val.clone(), "usage", usage)?;
    interp.assign_attr(self_val.clone(), "epilog", epilog)?;
    interp.assign_attr(self_val.clone(), "formatter_class", formatter_class)?;
    interp.assign_attr(
        self_val.clone(),
        "fromfile_prefix_chars",
        fromfile_prefix_chars,
    )?;
    interp.assign_attr(self_val.clone(), "add_help", add_help.clone())?;
    interp.assign_attr(self_val.clone(), "allow_abbrev", allow_abbrev)?;
    interp.assign_attr(self_val.clone(), "exit_on_error", exit_on_error)?;

    let pos_title = gettext(interp, "positional arguments")?;
    let opt_title = gettext(interp, "options")?;
    let positionals = method(
        interp,
        self_val,
        "add_argument_group",
        &[Value::string(pos_title)],
    )?;
    let optionals = method(
        interp,
        self_val,
        "add_argument_group",
        &[Value::string(opt_title)],
    )?;
    interp.assign_attr(self_val.clone(), "_positionals", positionals)?;
    interp.assign_attr(self_val.clone(), "_optionals", optionals)?;
    interp.assign_attr(self_val.clone(), "_subparsers", Value::none())?;

    let identity_fn = with_state(|s| s.identity_fn.clone())?;
    method(
        interp,
        self_val,
        "register",
        &[Value::string("type"), Value::none(), identity_fn],
    )?;

    let prefix_str = str_text(interp, &prefix_chars)?;
    let default_prefix = if prefix_str.contains('-') {
        "-".to_string()
    } else {
        prefix_str
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_default()
    };

    if truthy(interp, &add_help)? {
        let short_h = format!("{default_prefix}h");
        let long_h = format!("{default_prefix}{default_prefix}help");
        let help_msg = gettext(interp, "show this help message and exit")?;
        method_kw(
            interp,
            self_val,
            "add_argument",
            &[Value::string(short_h), Value::string(long_h)],
            &[
                ("action", Value::string("help")),
                ("default", suppress_val()?),
                ("help", Value::string(help_msg)),
            ],
        )?;
    }

    for parent in iter_to_vec(interp, &parents)? {
        method(
            interp,
            self_val,
            "_add_container_actions",
            std::slice::from_ref(&parent),
        )?;
        if let Some(defaults) = getattr_opt(interp, &parent, "_defaults")? {
            let self_defaults = interp.get_attr(self_val, "_defaults")?;
            method(interp, &self_defaults, "update", &[defaults])?;
        }
    }

    Ok(Value::none())
}

pub(super) fn parser_get_kwargs(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    const NAMES: &[&str] = &[
        "prog",
        "usage",
        "description",
        "formatter_class",
        "conflict_handler",
        "add_help",
    ];
    let mut out = Vec::with_capacity(NAMES.len());
    for name in NAMES {
        let val = interp.get_attr(self_val, name)?;
        out.push(Value::tuple(vec![Value::string(*name), val]));
    }
    Ok(Value::list(out))
}

// ---------------------------------------------------------------------------
// Subparsers & action management
// ---------------------------------------------------------------------------

pub(super) fn parser_add_subparsers(
    interp: &mut Interpreter,
    self_val: &Value,
    mut kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let existing = interp.get_attr(self_val, "_subparsers")?;
    if !existing.is_none() {
        let msg = gettext(interp, "cannot have multiple subparser arguments")?;
        method(interp, self_val, "error", &[Value::string(msg)])?;
    }

    if !kwargs.contains_key("parser_class") {
        let ty = call(
            interp,
            Value::builtin_function("type"),
            std::slice::from_ref(self_val),
        )?;
        kwargs.insert("parser_class".to_string(), ty);
    }

    let subparsers_grp = if kwargs.contains_key("title") || kwargs.contains_key("description") {
        let raw_title = kwargs
            .shift_remove("title")
            .unwrap_or_else(|| Value::string("subcommands"));
        let raw_desc = kwargs
            .shift_remove("description")
            .unwrap_or_else(Value::none);
        let title = gettext_val(interp, &raw_title)?;
        let desc = gettext_val(interp, &raw_desc)?;
        method(interp, self_val, "add_argument_group", &[title, desc])?
    } else {
        interp.get_attr(self_val, "_positionals")?
    };
    interp.assign_attr(self_val.clone(), "_subparsers", subparsers_grp.clone())?;

    if kwargs.get("prog").is_none_or(Value::is_none) {
        let formatter = method(interp, self_val, "_get_formatter", &[])?;
        let positionals = method(interp, self_val, "_get_positional_actions", &[])?;
        let groups = interp.get_attr(self_val, "_mutually_exclusive_groups")?;
        let usage = interp.get_attr(self_val, "usage")?;
        method(
            interp,
            &formatter,
            "add_usage",
            &[usage, positionals, groups, Value::string("")],
        )?;
        let formatted = method(interp, &formatter, "format_help", &[])?;
        let stripped = method(interp, &formatted, "strip", &[])?;
        kwargs.insert("prog".to_string(), stripped);
    }

    let mut kw_dict = PyDict::default();
    for (k, v) in kwargs {
        kw_dict.insert(PyKey::str_from(&k), v);
    }
    let kw_dict_val = Value::dict(kw_dict);
    let parsers_class = method(
        interp,
        self_val,
        "_pop_action_class",
        &[kw_dict_val.clone(), Value::string("parsers")],
    )?;

    let items_val = method(interp, &kw_dict_val, "items", &[])?;
    let mut kw_pairs: Vec<(String, Value)> =
        vec![("option_strings".to_string(), Value::list(Vec::new()))];
    for entry in iter_to_vec(interp, &items_val)? {
        let pair = iter_to_vec(interp, &entry)?;
        if pair.len() == 2 {
            kw_pairs.push((str_text(interp, &pair[0])?, pair[1].clone()));
        }
    }

    let action = call_expanded(interp, parsers_class, &[], &kw_pairs)?;
    method(
        interp,
        &subparsers_grp,
        "_add_action",
        std::slice::from_ref(&action),
    )?;
    Ok(action)
}

pub(super) fn parser_add_action(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let opt_strings = interp.get_attr(&action, "option_strings")?;
    if truthy(interp, &opt_strings)? {
        let optionals = interp.get_attr(self_val, "_optionals")?;
        method(
            interp,
            &optionals,
            "_add_action",
            std::slice::from_ref(&action),
        )?;
    } else {
        let positionals = interp.get_attr(self_val, "_positionals")?;
        method(
            interp,
            &positionals,
            "_add_action",
            std::slice::from_ref(&action),
        )?;
    }
    Ok(action)
}

pub(super) fn parser_get_optional_actions(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let actions = interp.get_attr(self_val, "_actions")?;
    let mut out = Vec::new();
    for action in iter_to_vec(interp, &actions)? {
        let opt_strings = interp.get_attr(&action, "option_strings")?;
        if truthy(interp, &opt_strings)? {
            out.push(action);
        }
    }
    Ok(Value::list(out))
}

pub(super) fn parser_get_positional_actions(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let actions = interp.get_attr(self_val, "_actions")?;
    let mut out = Vec::new();
    for action in iter_to_vec(interp, &actions)? {
        let opt_strings = interp.get_attr(&action, "option_strings")?;
        if !truthy(interp, &opt_strings)? {
            out.push(action);
        }
    }
    Ok(Value::list(out))
}

// ---------------------------------------------------------------------------
// Command line argument parsing
// ---------------------------------------------------------------------------

pub(super) fn parser_parse_args(
    interp: &mut Interpreter,
    self_val: &Value,
    args: Value,
    namespace: Value,
) -> Result<Value> {
    let res = method(interp, self_val, "parse_known_args", &[args, namespace])?;
    let pair = iter_to_vec(interp, &res)?;
    if pair.len() != 2 {
        return Err(value_error("parse_known_args did not return a 2-tuple"));
    }
    let parsed = pair[0].clone();
    let argv = &pair[1];
    if truthy(interp, argv)? {
        let joined = method(
            interp,
            &Value::string(" "),
            "join",
            std::slice::from_ref(argv),
        )?;
        let tpl = gettext(interp, "unrecognized arguments: %s")?;
        let msg = format_percent(interp, &tpl, joined)?;
        method(interp, self_val, "error", &[Value::string(msg)])?;
    }
    Ok(parsed)
}

pub(super) fn parser_parse_known_args(
    interp: &mut Interpreter,
    self_val: &Value,
    args: Value,
    namespace: Value,
) -> Result<Value> {
    let args_list = if args.is_none() {
        let sys = interp.load_module("sys")?;
        let sys_argv = interp.get_attr(&sys, "argv")?;
        let v = iter_to_vec(interp, &sys_argv)?;
        if v.len() > 1 {
            Value::list(v[1..].to_vec())
        } else {
            Value::list(Vec::new())
        }
    } else {
        Value::list(iter_to_vec(interp, &args)?)
    };

    let namespace = if namespace.is_none() {
        let ns_cls = with_state(|s| Rc::clone(&s.namespace_class))?;
        call(interp, Value::py_class(ns_cls), &[])?
    } else {
        namespace
    };

    let actions = interp.get_attr(self_val, "_actions")?;
    for action in iter_to_vec(interp, &actions)? {
        let dest = interp.get_attr(&action, "dest")?;
        if !is_suppress(&dest)? {
            let dest_s = str_text(interp, &dest)?;
            if !hasattr(interp, &namespace, &dest_s)? {
                let default = interp.get_attr(&action, "default")?;
                if !is_suppress(&default)? {
                    interp.assign_attr(namespace.clone(), &dest_s, default)?;
                }
            }
        }
    }

    let defaults = interp.get_attr(self_val, "_defaults")?;
    let def_items = method(interp, &defaults, "items", &[])?;
    for entry in iter_to_vec(interp, &def_items)? {
        let pair = iter_to_vec(interp, &entry)?;
        if pair.len() == 2 {
            let dest_s = str_text(interp, &pair[0])?;
            if !hasattr(interp, &namespace, &dest_s)? {
                interp.assign_attr(namespace.clone(), &dest_s, pair[1].clone())?;
            }
        }
    }

    let exit_on_error = interp.get_attr(self_val, "exit_on_error")?;
    let parsed_pair = if truthy(interp, &exit_on_error)? {
        let arg_err_cls = with_state(|s| Rc::clone(&s.argument_error_class))?;
        match try_except_class(interp, &arg_err_cls, |interp| {
            method(
                interp,
                self_val,
                "_parse_known_args",
                &[args_list.clone(), namespace.clone()],
            )
        })? {
            Ok(v) => v,
            Err(err) => {
                let exc = interp.materialize_pyerror(err)?;
                let msg = str_text(interp, &exc)?;
                method(interp, self_val, "error", &[Value::string(msg)])?;
                Value::tuple(vec![namespace, args_list])
            }
        }
    } else {
        method(
            interp,
            self_val,
            "_parse_known_args",
            &[args_list, namespace],
        )?
    };

    let pair = iter_to_vec(interp, &parsed_pair)?;
    if pair.len() != 2 {
        return Err(value_error("_parse_known_args did not return a 2-tuple"));
    }
    let ns = pair[0].clone();
    let extra = pair[1].clone();

    if hasattr(interp, &ns, UNRECOGNIZED_ARGS_ATTR)? {
        let unrec = interp.get_attr(&ns, UNRECOGNIZED_ARGS_ATTR)?;
        method(interp, &extra, "extend", &[unrec])?;
        delattr(interp, &ns, UNRECOGNIZED_ARGS_ATTR)?;
    }

    Ok(Value::tuple(vec![ns, extra]))
}

pub(super) fn parser_parse_known_args_impl(
    interp: &mut Interpreter,
    self_val: &Value,
    arg_strings_val: Value,
    namespace: Value,
) -> Result<Value> {
    let fromfile = interp.get_attr(self_val, "fromfile_prefix_chars")?;
    let arg_strings_val = if !fromfile.is_none() {
        method(
            interp,
            self_val,
            "_read_args_from_files",
            &[arg_strings_val],
        )?
    } else {
        arg_strings_val
    };
    let arg_strings = iter_to_vec(interp, &arg_strings_val)?;

    // map all mutually exclusive arguments to the other arguments they can't occur with
    let mut action_conflicts: Vec<(Value, Vec<Value>)> = Vec::new();
    let mutex_groups_val = interp.get_attr(self_val, "_mutually_exclusive_groups")?;
    let mutex_groups = iter_to_vec(interp, &mutex_groups_val)?;
    for mutex_group in &mutex_groups {
        let ga_val = interp.get_attr(mutex_group, "_group_actions")?;
        let group_actions = iter_to_vec(interp, &ga_val)?;
        for (i, mutex_action) in group_actions.iter().enumerate() {
            let entry = find_conflicts_entry(interp, &mut action_conflicts, mutex_action)?;
            for (j, other) in group_actions.iter().enumerate() {
                if i != j {
                    entry.push(other.clone());
                }
            }
        }
    }

    // find all option indices and build arg_strings_pattern
    let mut option_string_indices: BTreeMap<usize, Value> = BTreeMap::new();
    let mut arg_strings_pattern = String::with_capacity(arg_strings.len());
    let mut idx = 0usize;
    while idx < arg_strings.len() {
        let arg_string = &arg_strings[idx];
        if compare(interp, arg_string, BinaryOp::Eq, &Value::string("--"))? {
            arg_strings_pattern.push('-');
            idx += 1;
            while idx < arg_strings.len() {
                arg_strings_pattern.push('A');
                idx += 1;
            }
        } else {
            let option_tuple = method(
                interp,
                self_val,
                "_parse_optional",
                std::slice::from_ref(arg_string),
            )?;
            if option_tuple.is_none() {
                arg_strings_pattern.push('A');
            } else {
                option_string_indices.insert(idx, option_tuple);
                arg_strings_pattern.push('O');
            }
            idx += 1;
        }
    }

    let mut seen_actions: Vec<Value> = Vec::new();
    let mut seen_non_default_actions: Vec<Value> = Vec::new();

    // Helper: take_action
    let take_action = |interp: &mut Interpreter,
                       seen_actions: &mut Vec<Value>,
                       seen_non_default_actions: &mut Vec<Value>,
                       action: Value,
                       argument_strings: Vec<Value>,
                       option_string: Value|
     -> Result<()> {
        if !vec_contains_action(interp, seen_actions, &action)? {
            seen_actions.push(action.clone());
        }
        let argument_values = method(
            interp,
            self_val,
            "_get_values",
            &[action.clone(), Value::list(argument_strings)],
        )?;

        let action_default = interp.get_attr(&action, "default")?;
        if !values_are_identical(&argument_values, &action_default) {
            if !vec_contains_action(interp, seen_non_default_actions, &action)? {
                seen_non_default_actions.push(action.clone());
            }
            if let Some(conflicts) = get_conflicts(interp, &action_conflicts, &action)? {
                for conflict_action in conflicts {
                    if vec_contains_action(interp, seen_non_default_actions, conflict_action)? {
                        let tpl = gettext(interp, "not allowed with argument %s")?;
                        let action_name = get_action_name(interp, conflict_action)?;
                        let msg = format_percent(interp, &tpl, action_name)?;
                        return Err(raise_argument_error(interp, action, &msg));
                    }
                }
            }
        }

        if !is_suppress(&argument_values)? {
            call(
                interp,
                action,
                &[
                    self_val.clone(),
                    namespace.clone(),
                    argument_values,
                    option_string,
                ],
            )?;
        }
        Ok(())
    };

    let mut positionals = {
        let pos_val = method(interp, self_val, "_get_positional_actions", &[])?;
        iter_to_vec(interp, &pos_val)?
    };
    let mut extras: Vec<Value> = Vec::new();

    // Helper: consume_positionals
    let consume_positionals = |interp: &mut Interpreter,
                               positionals: &mut Vec<Value>,
                               seen_actions: &mut Vec<Value>,
                               seen_non_default_actions: &mut Vec<Value>,
                               mut start_index: usize|
     -> Result<usize> {
        let selected_pattern = &arg_strings_pattern[start_index.min(arg_strings_pattern.len())..];
        let arg_counts_val = method(
            interp,
            self_val,
            "_match_arguments_partial",
            &[
                Value::list(positionals.clone()),
                Value::string(selected_pattern),
            ],
        )?;
        let arg_counts_list = iter_to_vec(interp, &arg_counts_val)?;
        let matched = arg_counts_list.len();
        for (action, count_val) in positionals.iter().zip(arg_counts_list.iter()) {
            let count = int_i64(count_val).unwrap_or(0).max(0) as usize;
            let end = (start_index + count).min(arg_strings.len());
            let slice = arg_strings[start_index..end].to_vec();
            start_index += count;
            take_action(
                interp,
                seen_actions,
                seen_non_default_actions,
                action.clone(),
                slice,
                Value::none(),
            )?;
        }
        positionals.drain(..matched.min(positionals.len()));
        Ok(start_index)
    };

    // Helper: consume_optional
    let consume_optional = |interp: &mut Interpreter,
                            extras: &mut Vec<Value>,
                            seen_actions: &mut Vec<Value>,
                            seen_non_default_actions: &mut Vec<Value>,
                            start_index: usize|
     -> Result<usize> {
        let option_tuple = option_string_indices
            .get(&start_index)
            .cloned()
            .ok_or_else(|| PyError::named("KeyError", start_index.to_string()))?;
        let parts = iter_to_vec(interp, &option_tuple)?;
        if parts.len() != 4 {
            return Err(value_error("expected 4-tuple from _parse_optional"));
        }
        let mut action = parts[0].clone();
        let mut option_string = parts[1].clone();
        let mut sep = parts[2].clone();
        let mut explicit_arg = parts[3].clone();

        let match_argument = interp.get_attr(self_val, "_match_argument")?;
        let mut action_tuples: Vec<(Value, Vec<Value>, Value)> = Vec::new();
        let stop: usize;

        loop {
            if action.is_none() {
                extras.push(arg_strings[start_index].clone());
                return Ok(start_index + 1);
            }

            if !explicit_arg.is_none() {
                let arg_count_val = call(
                    interp,
                    match_argument.clone(),
                    &[action.clone(), Value::string("A")],
                )?;
                let arg_count = int_i64(&arg_count_val).unwrap_or(0);

                let chars = attr_str(interp, self_val, "prefix_chars")?;
                let opt_s = str_text(interp, &option_string)?;
                let exp_s = str_text(interp, &explicit_arg)?;
                let second_char = opt_s.chars().nth(1);
                let second_not_prefix = second_char.is_some_and(|c| !chars.contains(c));

                if arg_count == 0 && second_not_prefix && !exp_s.is_empty() {
                    let exp_first_is_prefix =
                        exp_s.chars().next().is_some_and(|c| chars.contains(c));
                    if truthy(interp, &sep)? || exp_first_is_prefix {
                        let tpl = gettext(interp, "ignored explicit argument %r")?;
                        let msg = format_percent(interp, &tpl, explicit_arg)?;
                        return Err(raise_argument_error(interp, action, &msg));
                    }
                    action_tuples.push((action.clone(), Vec::new(), option_string.clone()));
                    let prefix_char = opt_s.chars().next().unwrap_or('-');
                    let mut exp_chars = exp_s.chars();
                    let next_opt_char = exp_chars.next().unwrap_or_default();
                    let rest_exp: String = exp_chars.collect();
                    let next_opt_str = format!("{prefix_char}{next_opt_char}");
                    option_string = Value::string(next_opt_str.clone());

                    let optionals_map = interp.get_attr(self_val, "_option_string_actions")?;
                    let exists = interp.eval_binary(
                        option_string.clone(),
                        BinaryOp::In,
                        optionals_map.clone(),
                    )?;
                    if truthy(interp, &exists)? {
                        action = interp.eval_index(&optionals_map, option_string.clone())?;
                        if rest_exp.is_empty() {
                            sep = Value::none();
                            explicit_arg = Value::none();
                        } else if let Some(after_eq) = rest_exp.strip_prefix('=') {
                            sep = Value::string("=");
                            explicit_arg = Value::string(after_eq);
                        } else {
                            sep = Value::string("");
                            explicit_arg = Value::string(rest_exp);
                        }
                    } else {
                        extras.push(Value::string(format!("{prefix_char}{exp_s}")));
                        stop = start_index + 1;
                        break;
                    }
                } else if arg_count == 1 {
                    stop = start_index + 1;
                    action_tuples.push((action, vec![explicit_arg], option_string));
                    break;
                } else {
                    let tpl = gettext(interp, "ignored explicit argument %r")?;
                    let msg = format_percent(interp, &tpl, explicit_arg)?;
                    return Err(raise_argument_error(interp, action, &msg));
                }
            } else {
                let start = start_index + 1;
                let selected_patterns =
                    &arg_strings_pattern[start.min(arg_strings_pattern.len())..];
                let arg_count_val = call(
                    interp,
                    match_argument.clone(),
                    &[action.clone(), Value::string(selected_patterns)],
                )?;
                let arg_count = int_i64(&arg_count_val).unwrap_or(0).max(0) as usize;
                stop = start + arg_count;
                let args_slice = arg_strings[start..stop.min(arg_strings.len())].to_vec();
                action_tuples.push((action, args_slice, option_string));
                break;
            }
        }

        if action_tuples.is_empty() {
            return Err(PyError::named("AssertionError", String::new()));
        }
        for (act, act_args, opt_str) in action_tuples {
            take_action(
                interp,
                seen_actions,
                seen_non_default_actions,
                act,
                act_args,
                opt_str,
            )?;
        }
        Ok(stop)
    };

    // Main alternating loop
    let mut start_index: usize = 0;
    let max_option_string_index: isize = option_string_indices
        .keys()
        .next_back()
        .map(|&k| k as isize)
        .unwrap_or(-1);

    while (start_index as isize) <= max_option_string_index {
        let next_option_string_index = *option_string_indices
            .range(start_index..)
            .next()
            .expect("start_index <= max_option_string_index")
            .0;

        if start_index != next_option_string_index {
            let positionals_end_index = consume_positionals(
                interp,
                &mut positionals,
                &mut seen_actions,
                &mut seen_non_default_actions,
                start_index,
            )?;
            if positionals_end_index > start_index {
                start_index = positionals_end_index;
                continue;
            } else {
                start_index = positionals_end_index;
            }
        }

        if !option_string_indices.contains_key(&start_index) {
            extras.extend(
                arg_strings[start_index..next_option_string_index]
                    .iter()
                    .cloned(),
            );
            start_index = next_option_string_index;
        }

        start_index = consume_optional(
            interp,
            &mut extras,
            &mut seen_actions,
            &mut seen_non_default_actions,
            start_index,
        )?;
    }

    let stop_index = consume_positionals(
        interp,
        &mut positionals,
        &mut seen_actions,
        &mut seen_non_default_actions,
        start_index,
    )?;

    if stop_index < arg_strings.len() {
        extras.extend(arg_strings[stop_index..].iter().cloned());
    }

    // Check required actions & convert string defaults for unseen actions
    let mut required_actions: Vec<String> = Vec::new();
    let all_actions = interp.get_attr(self_val, "_actions")?;
    for action in iter_to_vec(interp, &all_actions)? {
        if !vec_contains_action(interp, &seen_actions, &action)? {
            let req = interp.get_attr(&action, "required")?;
            if truthy(interp, &req)? {
                let name = get_action_name(interp, &action)?;
                required_actions.push(str_text(interp, &name)?);
            } else {
                let default = interp.get_attr(&action, "default")?;
                if !default.is_none() && is_str_value(interp, &default)? {
                    let dest = attr_str(interp, &action, "dest")?;
                    if let Some(ns_val) = getattr_opt(interp, &namespace, &dest)?
                        && values_are_identical(&default, &ns_val)
                    {
                        let converted = method(interp, self_val, "_get_value", &[action, default])?;
                        interp.assign_attr(namespace.clone(), &dest, converted)?;
                    }
                }
            }
        }
    }

    if !required_actions.is_empty() {
        let tpl = gettext(interp, "the following arguments are required: %s")?;
        let msg = format_percent(interp, &tpl, Value::string(required_actions.join(", ")))?;
        method(interp, self_val, "error", &[Value::string(msg)])?;
    }

    // Check required mutually exclusive groups
    for group in &mutex_groups {
        let req = interp.get_attr(group, "required")?;
        if truthy(interp, &req)? {
            let ga_val = interp.get_attr(group, "_group_actions")?;
            let ga = iter_to_vec(interp, &ga_val)?;
            let mut any_seen = false;
            for action in &ga {
                if vec_contains_action(interp, &seen_non_default_actions, action)? {
                    any_seen = true;
                    break;
                }
            }
            if !any_seen {
                let mut names = Vec::new();
                for action in &ga {
                    let help = interp.get_attr(action, "help")?;
                    if !is_suppress(&help)? {
                        let name = get_action_name(interp, action)?;
                        names.push(str_text(interp, &name)?);
                    }
                }
                let tpl = gettext(interp, "one of the arguments %s is required")?;
                let msg = format_percent(interp, &tpl, Value::string(names.join(" ")))?;
                method(interp, self_val, "error", &[Value::string(msg)])?;
            }
        }
    }

    Ok(Value::tuple(vec![namespace, Value::list(extras)]))
}

// ---------------------------------------------------------------------------
// File reading & pattern matching helpers
// ---------------------------------------------------------------------------

pub(super) fn parser_read_args_from_files(
    interp: &mut Interpreter,
    self_val: &Value,
    arg_strings: Value,
) -> Result<Value> {
    let fromfile_chars = attr_str(interp, self_val, "fromfile_prefix_chars")?;
    let mut new_arg_strings: Vec<Value> = Vec::new();

    for arg_val in iter_to_vec(interp, &arg_strings)? {
        let arg_s = str_text(interp, &arg_val)?;
        let first_char = arg_s.chars().next();
        if first_char.is_none_or(|c| !fromfile_chars.contains(c)) {
            new_arg_strings.push(arg_val);
            continue;
        }
        let path: String = arg_s.chars().skip(1).collect();
        let sys = interp.load_module("sys")?;
        let encoding = method(interp, &sys, "getfilesystemencoding", &[])?;
        let errors = method(interp, &sys, "getfilesystemencodeerrors", &[])?;

        match try_except(interp, "OSError", |interp| {
            let args_file = call_kw(
                interp,
                Value::builtin_function("open"),
                &[Value::string(path)],
                &[("encoding", encoding), ("errors", errors)],
            )?;
            let read_res = (|| -> Result<Value> {
                let content = method(interp, &args_file, "read", &[])?;
                let lines = method(interp, &content, "splitlines", &[])?;
                let mut file_args = Vec::new();
                for line in iter_to_vec(interp, &lines)? {
                    let converted = method(interp, self_val, "convert_arg_line_to_args", &[line])?;
                    file_args.extend(iter_to_vec(interp, &converted)?);
                }
                method(
                    interp,
                    self_val,
                    "_read_args_from_files",
                    &[Value::list(file_args)],
                )
            })();
            let close_res = method(interp, &args_file, "close", &[]);
            match read_res {
                Ok(v) => {
                    close_res?;
                    Ok(v)
                }
                Err(e) => Err(e),
            }
        })? {
            Ok(expanded) => new_arg_strings.extend(iter_to_vec(interp, &expanded)?),
            Err(err) => {
                let exc = interp.materialize_pyerror(err)?;
                let msg = str_text(interp, &exc)?;
                method(interp, self_val, "error", &[Value::string(msg)])?;
            }
        }
    }

    Ok(Value::list(new_arg_strings))
}

pub(super) fn parser_convert_arg_line_to_args(arg_line: Value) -> Value {
    Value::list(vec![arg_line])
}

pub(super) fn parser_match_argument(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
    arg_strings_pattern: Value,
) -> Result<Value> {
    let nargs_pattern = method(
        interp,
        self_val,
        "_get_nargs_pattern",
        std::slice::from_ref(&action),
    )?;
    let re_mod = interp.load_module("re")?;
    let m = method(
        interp,
        &re_mod,
        "match",
        &[nargs_pattern, arg_strings_pattern],
    )?;

    if m.is_none() {
        let nargs = interp.get_attr(&action, "nargs")?;
        let msg = if nargs.is_none() {
            gettext(interp, "expected one argument")?
        } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(OPTIONAL))? {
            gettext(interp, "expected at most one argument")?
        } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(ONE_OR_MORE))? {
            gettext(interp, "expected at least one argument")?
        } else {
            let tpl = ngettext(
                interp,
                "expected %s argument",
                "expected %s arguments",
                nargs.clone(),
            )?;
            format_percent(interp, &tpl, nargs)?
        };
        return Err(raise_argument_error(interp, action, &msg));
    }

    let g1 = method(interp, &m, "group", &[Value::int(1)])?;
    Ok(Value::int(py_len(interp, &g1)? as i64))
}

pub(super) fn parser_match_arguments_partial(
    interp: &mut Interpreter,
    self_val: &Value,
    actions: Value,
    arg_strings_pattern: Value,
) -> Result<Value> {
    let actions_vec = iter_to_vec(interp, &actions)?;
    let re_mod = interp.load_module("re")?;
    let mut result = Vec::new();

    for i in (1..=actions_vec.len()).rev() {
        let mut pattern = String::new();
        for action in &actions_vec[..i] {
            let p = method(
                interp,
                self_val,
                "_get_nargs_pattern",
                std::slice::from_ref(action),
            )?;
            pattern.push_str(&str_text(interp, &p)?);
        }
        let m = method(
            interp,
            &re_mod,
            "match",
            &[Value::string(pattern), arg_strings_pattern.clone()],
        )?;
        if !m.is_none() {
            let groups = method(interp, &m, "groups", &[])?;
            for g in iter_to_vec(interp, &groups)? {
                result.push(Value::int(py_len(interp, &g)? as i64));
            }
            break;
        }
    }

    Ok(Value::list(result))
}

pub(super) fn parser_parse_optional(
    interp: &mut Interpreter,
    self_val: &Value,
    arg_string: Value,
) -> Result<Value> {
    let arg_s = str_text(interp, &arg_string)?;
    if arg_s.is_empty() {
        return Ok(Value::none());
    }

    let prefix_chars = attr_str(interp, self_val, "prefix_chars")?;
    let first_char = arg_s.chars().next().unwrap_or_default();
    if !prefix_chars.contains(first_char) {
        return Ok(Value::none());
    }

    let opt_map = interp.get_attr(self_val, "_option_string_actions")?;
    let exact = interp.eval_binary(arg_string.clone(), BinaryOp::In, opt_map.clone())?;
    if truthy(interp, &exact)? {
        let action = interp.eval_index(&opt_map, arg_string.clone())?;
        return Ok(Value::tuple(vec![
            action,
            arg_string,
            Value::none(),
            Value::none(),
        ]));
    }

    if arg_s.chars().count() == 1 {
        return Ok(Value::none());
    }

    if let Some((before_eq, after_eq)) = arg_s.split_once('=') {
        let opt_val = Value::string(before_eq);
        let in_map = interp.eval_binary(opt_val.clone(), BinaryOp::In, opt_map.clone())?;
        if truthy(interp, &in_map)? {
            let action = interp.eval_index(&opt_map, opt_val.clone())?;
            return Ok(Value::tuple(vec![
                action,
                opt_val,
                Value::string("="),
                Value::string(after_eq),
            ]));
        }
    }

    let option_tuples_val = method(
        interp,
        self_val,
        "_get_option_tuples",
        std::slice::from_ref(&arg_string),
    )?;
    let option_tuples = iter_to_vec(interp, &option_tuples_val)?;

    if option_tuples.len() > 1 {
        let mut matched_opts = Vec::with_capacity(option_tuples.len());
        for tup in &option_tuples {
            let parts = iter_to_vec(interp, tup)?;
            if parts.len() >= 2 {
                matched_opts.push(str_text(interp, &parts[1])?);
            }
        }
        let tpl = gettext(
            interp,
            "ambiguous option: %(option)s could match %(matches)s",
        )?;
        let msg = format_mapping(
            interp,
            &tpl,
            dict_from_pairs(&[
                ("option", arg_string.clone()),
                ("matches", Value::string(matched_opts.join(", "))),
            ]),
        )?;
        method(interp, self_val, "error", &[Value::string(msg)])?;
    } else if option_tuples.len() == 1 {
        return Ok(option_tuples.into_iter().next().expect("len == 1"));
    }

    let neg_matcher = interp.get_attr(self_val, "_negative_number_matcher")?;
    let neg_match = method(
        interp,
        &neg_matcher,
        "match",
        std::slice::from_ref(&arg_string),
    )?;
    if truthy(interp, &neg_match)? {
        let has_neg = interp.get_attr(self_val, "_has_negative_number_optionals")?;
        if !truthy(interp, &has_neg)? {
            return Ok(Value::none());
        }
    }

    if arg_s.contains(' ') {
        return Ok(Value::none());
    }

    Ok(Value::tuple(vec![
        Value::none(),
        arg_string,
        Value::none(),
        Value::none(),
    ]))
}

pub(super) fn parser_get_option_tuples(
    interp: &mut Interpreter,
    self_val: &Value,
    option_string: Value,
) -> Result<Value> {
    let mut result: Vec<Value> = Vec::new();
    let chars = attr_str(interp, self_val, "prefix_chars")?;
    let opt_s = str_text(interp, &option_string)?;
    let mut opt_chars = opt_s.chars();
    let c0 = opt_chars.next();
    let c1 = opt_chars.next();

    let c0_in = c0.is_some_and(|c| chars.contains(c));
    let c1_in = c1.is_some_and(|c| chars.contains(c));

    let opt_map = interp.get_attr(self_val, "_option_string_actions")?;

    if c0_in && c1_in {
        let allow_abbrev = interp.get_attr(self_val, "allow_abbrev")?;
        if truthy(interp, &allow_abbrev)? {
            let (option_prefix, sep, explicit_arg) = match opt_s.split_once('=') {
                Some((p, a)) => (p, Value::string("="), Value::string(a)),
                None => (opt_s.as_str(), Value::none(), Value::none()),
            };
            for key in iter_to_vec(interp, &opt_map)? {
                let key_s = str_text(interp, &key)?;
                if key_s.starts_with(option_prefix) {
                    let action = interp.eval_index(&opt_map, key.clone())?;
                    result.push(Value::tuple(vec![
                        action,
                        key,
                        sep.clone(),
                        explicit_arg.clone(),
                    ]));
                }
            }
        }
    } else if c0_in && !c1_in {
        let option_prefix = opt_s.as_str();
        let short_option_prefix: String = opt_s.chars().take(2).collect();
        let short_explicit_arg: String = opt_s.chars().skip(2).collect();

        for key in iter_to_vec(interp, &opt_map)? {
            let key_s = str_text(interp, &key)?;
            if key_s == short_option_prefix {
                let action = interp.eval_index(&opt_map, key.clone())?;
                result.push(Value::tuple(vec![
                    action,
                    key,
                    Value::string(""),
                    Value::string(short_explicit_arg.clone()),
                ]));
            } else if key_s.starts_with(option_prefix) {
                let action = interp.eval_index(&opt_map, key.clone())?;
                result.push(Value::tuple(vec![
                    action,
                    key,
                    Value::none(),
                    Value::none(),
                ]));
            }
        }
    } else {
        let tpl = gettext(interp, "unexpected option string: %s")?;
        let msg = format_percent(interp, &tpl, option_string)?;
        method(interp, self_val, "error", &[Value::string(msg)])?;
    }

    Ok(Value::list(result))
}

pub(super) fn parser_get_nargs_pattern(interp: &mut Interpreter, action: Value) -> Result<Value> {
    let nargs = interp.get_attr(&action, "nargs")?;
    let mut pattern = if nargs.is_none() {
        "(-*A-*)".to_string()
    } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(OPTIONAL))? {
        "(-*A?-*)".to_string()
    } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(ZERO_OR_MORE))? {
        "(-*[A-]*)".to_string()
    } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(ONE_OR_MORE))? {
        "(-*A[A-]*)".to_string()
    } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(REMAINDER))? {
        "([-AO]*)".to_string()
    } else if compare(interp, &nargs, BinaryOp::Eq, &Value::string(PARSER))? {
        "(-*A[-AO]*)".to_string()
    } else if compare(interp, &nargs, BinaryOp::Eq, &suppress_val()?)? {
        "(-*-*)".to_string()
    } else {
        let n = int_i64(&nargs).unwrap_or(0).max(0) as usize;
        let inner = vec!["A"; n].join("-*");
        format!("(-*{inner}-*)")
    };

    let opt_strings = interp.get_attr(&action, "option_strings")?;
    if truthy(interp, &opt_strings)? {
        pattern = pattern.replace("-*", "").replace('-', "");
    }

    Ok(Value::string(pattern))
}

// ---------------------------------------------------------------------------
// Intermixed parsing
// ---------------------------------------------------------------------------

pub(super) fn parser_parse_intermixed_args(
    interp: &mut Interpreter,
    self_val: &Value,
    args: Value,
    namespace: Value,
) -> Result<Value> {
    let res = method(
        interp,
        self_val,
        "parse_known_intermixed_args",
        &[args, namespace],
    )?;
    let pair = iter_to_vec(interp, &res)?;
    if pair.len() != 2 {
        return Err(value_error(
            "parse_known_intermixed_args did not return a 2-tuple",
        ));
    }
    let parsed = pair[0].clone();
    let argv = &pair[1];
    if truthy(interp, argv)? {
        let joined = method(
            interp,
            &Value::string(" "),
            "join",
            std::slice::from_ref(argv),
        )?;
        let tpl = gettext(interp, "unrecognized arguments: %s")?;
        let msg = format_percent(interp, &tpl, joined)?;
        method(interp, self_val, "error", &[Value::string(msg)])?;
    }
    Ok(parsed)
}

pub(super) fn parser_parse_known_intermixed_args(
    interp: &mut Interpreter,
    self_val: &Value,
    args: Value,
    namespace: Value,
) -> Result<Value> {
    let pos_val = method(interp, self_val, "_get_positional_actions", &[])?;
    let positionals = iter_to_vec(interp, &pos_val)?;
    for action in &positionals {
        let nargs = interp.get_attr(action, "nargs")?;
        if compare(interp, &nargs, BinaryOp::Eq, &Value::string(PARSER))?
            || compare(interp, &nargs, BinaryOp::Eq, &Value::string(REMAINDER))?
        {
            let msg = format_percent(
                interp,
                "parse_intermixed_args: positional arg with nargs=%s",
                nargs,
            )?;
            return Err(type_error(msg));
        }
    }

    let mg_val = interp.get_attr(self_val, "_mutually_exclusive_groups")?;
    let mutex_groups = iter_to_vec(interp, &mg_val)?;
    for group in &mutex_groups {
        let ga_val = interp.get_attr(group, "_group_actions")?;
        let ga = iter_to_vec(interp, &ga_val)?;
        for action in &ga {
            if vec_contains_action(interp, &positionals, action)? {
                return Err(type_error(
                    "parse_intermixed_args: positional in mutuallyExclusiveGroup",
                ));
            }
        }
    }

    let save_usage = interp.get_attr(self_val, "usage")?;
    let outer_res: Result<Value> = (|| {
        // Phase 1: deactivate positionals and parse optionals
        let mut saved_pos: Vec<(Value, Value, Value)> = Vec::with_capacity(positionals.len());
        let phase1_res: Result<(Value, Value)> = (|| {
            if interp.get_attr(self_val, "usage")?.is_none() {
                let u = method(interp, self_val, "format_usage", &[])?;
                let u_s = str_text(interp, &u)?;
                let sliced: String = u_s.chars().skip(7).collect();
                interp.assign_attr(self_val.clone(), "usage", Value::string(sliced))?;
            }
            let sup = suppress_val()?;
            for action in &positionals {
                let orig_nargs = interp.get_attr(action, "nargs")?;
                let orig_default = interp.get_attr(action, "default")?;
                interp.assign_attr(action.clone(), "save_nargs", orig_nargs.clone())?;
                interp.assign_attr(action.clone(), "nargs", sup.clone())?;
                interp.assign_attr(action.clone(), "save_default", orig_default.clone())?;
                interp.assign_attr(action.clone(), "default", sup.clone())?;
                saved_pos.push((action.clone(), orig_nargs, orig_default));
            }
            let res = method(interp, self_val, "parse_known_args", &[args, namespace])?;
            let pair = iter_to_vec(interp, &res)?;
            if pair.len() != 2 {
                return Err(value_error("parse_known_args did not return a 2-tuple"));
            }
            let ns = pair[0].clone();
            let remaining_args = pair[1].clone();

            for action in &positionals {
                let dest = attr_str(interp, action, "dest")?;
                if let Some(val) = getattr_opt(interp, &ns, &dest)?
                    && compare(interp, &val, BinaryOp::Eq, &Value::list(Vec::new()))?
                {
                    let msg = format_percent(
                        interp,
                        "Do not expect %s in %s",
                        Value::tuple(vec![Value::string(dest.clone()), ns.clone()]),
                    )?;
                    warn_default(interp, &msg)?;
                    delattr(interp, &ns, &dest)?;
                }
            }
            Ok((ns, remaining_args))
        })();

        // Finally (phase 1): restore nargs and default
        for (action, orig_nargs, orig_default) in saved_pos {
            let _ = interp.assign_attr(action.clone(), "nargs", orig_nargs);
            let _ = interp.assign_attr(action, "default", orig_default);
        }

        let (ns, remaining_args) = phase1_res?;

        // Phase 2: relax required on optionals/mutex groups and parse positionals
        let opts_val = method(interp, self_val, "_get_optional_actions", &[])?;
        let optionals = iter_to_vec(interp, &opts_val)?;
        let mut saved_opts: Vec<(Value, Value)> = Vec::with_capacity(optionals.len());
        let mut saved_groups: Vec<(Value, Value)> = Vec::with_capacity(mutex_groups.len());

        let phase2_res: Result<Value> = (|| {
            for action in &optionals {
                let orig_req = interp.get_attr(action, "required")?;
                interp.assign_attr(action.clone(), "save_required", orig_req.clone())?;
                interp.assign_attr(action.clone(), "required", Value::bool_(false))?;
                saved_opts.push((action.clone(), orig_req));
            }
            for group in &mutex_groups {
                let orig_req = interp.get_attr(group, "required")?;
                interp.assign_attr(group.clone(), "save_required", orig_req.clone())?;
                interp.assign_attr(group.clone(), "required", Value::bool_(false))?;
                saved_groups.push((group.clone(), orig_req));
            }
            method(interp, self_val, "parse_known_args", &[remaining_args, ns])
        })();

        // Finally (phase 2): restore required
        for (action, orig_req) in saved_opts {
            let _ = interp.assign_attr(action, "required", orig_req);
        }
        for (group, orig_req) in saved_groups {
            let _ = interp.assign_attr(group, "required", orig_req);
        }

        phase2_res
    })();

    // Outer finally: restore usage
    let _ = interp.assign_attr(self_val.clone(), "usage", save_usage);
    outer_res
}

// ---------------------------------------------------------------------------
// Value conversion
// ---------------------------------------------------------------------------

pub(super) fn parser_get_values(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
    arg_strings: Value,
) -> Result<Value> {
    let opt_strings = interp.get_attr(&action, "option_strings")?;
    let nargs = interp.get_attr(&action, "nargs")?;
    let is_opt_action = truthy(interp, &opt_strings)?;
    let is_parser = compare(interp, &nargs, BinaryOp::Eq, &Value::string(PARSER))?;
    let is_remainder = compare(interp, &nargs, BinaryOp::Eq, &Value::string(REMAINDER))?;

    if !is_opt_action && !is_parser && !is_remainder {
        let _ = try_except(interp, "ValueError", |interp| {
            method(interp, &arg_strings, "remove", &[Value::string("--")])
        })?;
    }

    let args_vec = iter_to_vec(interp, &arg_strings)?;
    let is_optional = compare(interp, &nargs, BinaryOp::Eq, &Value::string(OPTIONAL))?;
    let is_zero_or_more = compare(interp, &nargs, BinaryOp::Eq, &Value::string(ZERO_OR_MORE))?;

    if args_vec.is_empty() && is_optional {
        let mut value = if is_opt_action {
            interp.get_attr(&action, "const")?
        } else {
            interp.get_attr(&action, "default")?
        };
        if is_str_value(interp, &value)? {
            value = method(interp, self_val, "_get_value", &[action.clone(), value])?;
            method(interp, self_val, "_check_value", &[action, value.clone()])?;
        }
        Ok(value)
    } else if args_vec.is_empty() && is_zero_or_more && !is_opt_action {
        let default = interp.get_attr(&action, "default")?;
        if !default.is_none() {
            method(interp, self_val, "_check_value", &[action, default.clone()])?;
            Ok(default)
        } else {
            Ok(arg_strings)
        }
    } else if args_vec.len() == 1 && (nargs.is_none() || is_optional) {
        let arg_string = args_vec.into_iter().next().expect("len == 1");
        let value = method(
            interp,
            self_val,
            "_get_value",
            &[action.clone(), arg_string],
        )?;
        method(interp, self_val, "_check_value", &[action, value.clone()])?;
        Ok(value)
    } else if is_remainder {
        let mut out = Vec::with_capacity(args_vec.len());
        for v in args_vec {
            out.push(method(
                interp,
                self_val,
                "_get_value",
                &[action.clone(), v],
            )?);
        }
        Ok(Value::list(out))
    } else if is_parser {
        let mut out = Vec::with_capacity(args_vec.len());
        for v in args_vec {
            out.push(method(
                interp,
                self_val,
                "_get_value",
                &[action.clone(), v],
            )?);
        }
        if !out.is_empty() {
            method(interp, self_val, "_check_value", &[action, out[0].clone()])?;
        }
        Ok(Value::list(out))
    } else if compare(interp, &nargs, BinaryOp::Eq, &suppress_val()?)? {
        suppress_val()
    } else {
        let mut out = Vec::with_capacity(args_vec.len());
        for v in args_vec {
            out.push(method(
                interp,
                self_val,
                "_get_value",
                &[action.clone(), v],
            )?);
        }
        for v in &out {
            method(
                interp,
                self_val,
                "_check_value",
                &[action.clone(), v.clone()],
            )?;
        }
        Ok(Value::list(out))
    }
}

pub(super) fn parser_get_value(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
    arg_string: Value,
) -> Result<Value> {
    let action_type = interp.get_attr(&action, "type")?;
    let type_func = method(
        interp,
        self_val,
        "_registry_get",
        &[
            Value::string("type"),
            action_type.clone(),
            action_type.clone(),
        ],
    )?;
    if !is_callable(interp, &type_func)? {
        let tpl = gettext(interp, "%r is not callable")?;
        let msg = format_percent(interp, &tpl, type_func)?;
        return Err(raise_argument_error(interp, action, &msg));
    }

    let arg_type_err_cls = with_state(|s| Rc::clone(&s.argument_type_error_class))?;
    match try_except_class(interp, &arg_type_err_cls, |interp| {
        try_except_names(interp, &["TypeError", "ValueError"], |interp| {
            call(interp, type_func, std::slice::from_ref(&arg_string))
        })
    })? {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(_type_or_value_err)) => {
            let name = match getattr_opt(interp, &action_type, "__name__")? {
                Some(n) => n,
                None => Value::string(repr_of(interp, &action_type)?),
            };
            let tpl = gettext(interp, "invalid %(type)s value: %(value)r")?;
            let msg = format_mapping(
                interp,
                &tpl,
                dict_from_pairs(&[("type", name), ("value", arg_string)]),
            )?;
            Err(raise_argument_error(interp, action, &msg))
        }
        Err(arg_type_err) => {
            let exc = interp.materialize_pyerror(arg_type_err)?;
            let msg = str_text(interp, &exc)?;
            Err(raise_argument_error(interp, action, &msg))
        }
    }
}

pub(super) fn parser_check_value(
    interp: &mut Interpreter,
    action: Value,
    value: Value,
) -> Result<Value> {
    let choices = interp.get_attr(&action, "choices")?;
    if !choices.is_none() {
        let in_choices = interp.eval_binary(value.clone(), BinaryOp::In, choices.clone())?;
        if !truthy(interp, &in_choices)? {
            let mut choice_reprs = Vec::new();
            for c in iter_to_vec(interp, &choices)? {
                choice_reprs.push(repr_of(interp, &c)?);
            }
            let tpl = gettext(
                interp,
                "invalid choice: %(value)r (choose from %(choices)s)",
            )?;
            let msg = format_mapping(
                interp,
                &tpl,
                dict_from_pairs(&[
                    ("value", value),
                    ("choices", Value::string(choice_reprs.join(", "))),
                ]),
            )?;
            return Err(raise_argument_error(interp, action, &msg));
        }
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Help formatting & printing & exiting
// ---------------------------------------------------------------------------

pub(super) fn parser_format_usage(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let formatter = method(interp, self_val, "_get_formatter", &[])?;
    let usage = interp.get_attr(self_val, "usage")?;
    let actions = interp.get_attr(self_val, "_actions")?;
    let groups = interp.get_attr(self_val, "_mutually_exclusive_groups")?;
    method(interp, &formatter, "add_usage", &[usage, actions, groups])?;
    method(interp, &formatter, "format_help", &[])
}

pub(super) fn parser_format_help(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let formatter = method(interp, self_val, "_get_formatter", &[])?;

    let usage = interp.get_attr(self_val, "usage")?;
    let actions = interp.get_attr(self_val, "_actions")?;
    let groups = interp.get_attr(self_val, "_mutually_exclusive_groups")?;
    method(interp, &formatter, "add_usage", &[usage, actions, groups])?;

    let desc = interp.get_attr(self_val, "description")?;
    method(interp, &formatter, "add_text", &[desc])?;

    let action_groups = interp.get_attr(self_val, "_action_groups")?;
    for group in iter_to_vec(interp, &action_groups)? {
        let title = interp.get_attr(&group, "title")?;
        let gdesc = interp.get_attr(&group, "description")?;
        let gactions = interp.get_attr(&group, "_group_actions")?;
        method(interp, &formatter, "start_section", &[title])?;
        method(interp, &formatter, "add_text", &[gdesc])?;
        method(interp, &formatter, "add_arguments", &[gactions])?;
        method(interp, &formatter, "end_section", &[])?;
    }

    let epilog = interp.get_attr(self_val, "epilog")?;
    method(interp, &formatter, "add_text", &[epilog])?;

    method(interp, &formatter, "format_help", &[])
}

pub(super) fn parser_get_formatter(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "formatter_class")?;
    let prog = interp.get_attr(self_val, "prog")?;
    call_kw(interp, cls, &[], &[("prog", prog)])
}

pub(super) fn parser_print_usage(
    interp: &mut Interpreter,
    self_val: &Value,
    file: Value,
) -> Result<Value> {
    let file = if file.is_none() {
        let sys = interp.load_module("sys")?;
        interp.get_attr(&sys, "stdout")?
    } else {
        file
    };
    let msg = method(interp, self_val, "format_usage", &[])?;
    method(interp, self_val, "_print_message", &[msg, file])?;
    Ok(Value::none())
}

pub(super) fn parser_print_help(
    interp: &mut Interpreter,
    self_val: &Value,
    file: Value,
) -> Result<Value> {
    let file = if file.is_none() {
        let sys = interp.load_module("sys")?;
        interp.get_attr(&sys, "stdout")?
    } else {
        file
    };
    let msg = method(interp, self_val, "format_help", &[])?;
    method(interp, self_val, "_print_message", &[msg, file])?;
    Ok(Value::none())
}

pub(super) fn parser_print_message(
    interp: &mut Interpreter,
    message: Value,
    file: Value,
) -> Result<Value> {
    if truthy(interp, &message)? {
        let file = if truthy(interp, &file)? {
            file
        } else {
            let sys = interp.load_module("sys")?;
            interp.get_attr(&sys, "stderr")?
        };
        let _ = try_except_names(interp, &["AttributeError", "OSError"], |interp| {
            method(interp, &file, "write", &[message])
        })?;
    }
    Ok(Value::none())
}

pub(super) fn parser_exit(
    interp: &mut Interpreter,
    self_val: &Value,
    status: Value,
    message: Value,
) -> Result<Value> {
    if truthy(interp, &message)? {
        let sys = interp.load_module("sys")?;
        let stderr = interp.get_attr(&sys, "stderr")?;
        method(interp, self_val, "_print_message", &[message, stderr])?;
    }
    let sys = interp.load_module("sys")?;
    method(interp, &sys, "exit", &[status])
}

pub(super) fn parser_error(
    interp: &mut Interpreter,
    self_val: &Value,
    message: Value,
) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    let stderr = interp.get_attr(&sys, "stderr")?;
    method(interp, self_val, "print_usage", &[stderr])?;
    let prog = interp.get_attr(self_val, "prog")?;
    let tpl = gettext(interp, "%(prog)s: error: %(message)s\n")?;
    let formatted = format_mapping(
        interp,
        &tpl,
        dict_from_pairs(&[("prog", prog), ("message", message)]),
    )?;
    method(
        interp,
        self_val,
        "exit",
        &[Value::int(2), Value::string(formatted)],
    )
}
