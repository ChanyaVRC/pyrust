//! `_ActionsContainer`, `_ArgumentGroup`, and `_MutuallyExclusiveGroup`.

use std::rc::Rc;

use indexmap::IndexMap;

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{Interpreter, values_are_identical};
use crate::value::{PyDict, PyKey, Value};

use super::support::{
    OPTIONAL, ZERO_OR_MORE, call, call_expanded, compare, dict_from_pairs, format_mapping,
    format_percent, getattr_opt, gettext, hasattr, is_callable, iter_to_vec, method,
    method_expanded, method_kw, ngettext, raise_argument_error, repr_of, str_text,
    super_method_expanded, super_method_kw, truthy, try_except, type_error, value_error,
    warn_deprecated, with_state,
};

// ---------------------------------------------------------------------------
// _ActionsContainer
// ---------------------------------------------------------------------------

pub(super) fn container_init(
    interp: &mut Interpreter,
    self_val: &Value,
    description: Value,
    prefix_chars: Value,
    argument_default: Value,
    conflict_handler: Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "description", description)?;
    interp.assign_attr(self_val.clone(), "argument_default", argument_default)?;
    interp.assign_attr(self_val.clone(), "prefix_chars", prefix_chars)?;
    interp.assign_attr(self_val.clone(), "conflict_handler", conflict_handler)?;
    interp.assign_attr(
        self_val.clone(),
        "_registries",
        Value::dict(PyDict::default()),
    )?;

    let (
        store_cls,
        store_const_cls,
        store_true_cls,
        store_false_cls,
        append_cls,
        append_const_cls,
        count_cls,
        help_cls,
        version_cls,
        subparsers_cls,
        extend_cls,
        neg_matcher,
    ) = with_state(|s| {
        (
            Value::py_class(Rc::clone(&s.store_action_class)),
            Value::py_class(Rc::clone(&s.store_const_action_class)),
            Value::py_class(Rc::clone(&s.store_true_action_class)),
            Value::py_class(Rc::clone(&s.store_false_action_class)),
            Value::py_class(Rc::clone(&s.append_action_class)),
            Value::py_class(Rc::clone(&s.append_const_action_class)),
            Value::py_class(Rc::clone(&s.count_action_class)),
            Value::py_class(Rc::clone(&s.help_action_class)),
            Value::py_class(Rc::clone(&s.version_action_class)),
            Value::py_class(Rc::clone(&s.sub_parsers_action_class)),
            Value::py_class(Rc::clone(&s.extend_action_class)),
            s.negative_number_matcher.clone(),
        )
    })?;

    let action_reg = Value::string("action");
    let registrations: Vec<(Value, Value)> = vec![
        (Value::none(), store_cls.clone()),
        (Value::string("store"), store_cls),
        (Value::string("store_const"), store_const_cls),
        (Value::string("store_true"), store_true_cls),
        (Value::string("store_false"), store_false_cls),
        (Value::string("append"), append_cls),
        (Value::string("append_const"), append_const_cls),
        (Value::string("count"), count_cls),
        (Value::string("help"), help_cls),
        (Value::string("version"), version_cls),
        (Value::string("parsers"), subparsers_cls),
        (Value::string("extend"), extend_cls),
    ];
    for (name, cls) in registrations {
        method(
            interp,
            self_val,
            "register",
            &[action_reg.clone(), name, cls],
        )?;
    }

    // Validate conflict_handler immediately
    method(interp, self_val, "_get_handler", &[])?;

    interp.assign_attr(self_val.clone(), "_actions", Value::list(Vec::new()))?;
    interp.assign_attr(
        self_val.clone(),
        "_option_string_actions",
        Value::dict(PyDict::default()),
    )?;
    interp.assign_attr(self_val.clone(), "_action_groups", Value::list(Vec::new()))?;
    interp.assign_attr(
        self_val.clone(),
        "_mutually_exclusive_groups",
        Value::list(Vec::new()),
    )?;
    interp.assign_attr(
        self_val.clone(),
        "_defaults",
        Value::dict(PyDict::default()),
    )?;
    interp.assign_attr(self_val.clone(), "_negative_number_matcher", neg_matcher)?;
    interp.assign_attr(
        self_val.clone(),
        "_has_negative_number_optionals",
        Value::list(Vec::new()),
    )?;

    Ok(Value::none())
}

pub(super) fn container_register(
    interp: &mut Interpreter,
    self_val: &Value,
    registry_name: Value,
    value: Value,
    object: Value,
) -> Result<Value> {
    let registries = interp.get_attr(self_val, "_registries")?;
    let registry = method(
        interp,
        &registries,
        "setdefault",
        &[registry_name, Value::dict(PyDict::default())],
    )?;
    method(interp, &registry, "__setitem__", &[value, object])?;
    Ok(Value::none())
}

pub(super) fn container_registry_get(
    interp: &mut Interpreter,
    self_val: &Value,
    registry_name: Value,
    value: Value,
    default: Value,
) -> Result<Value> {
    let registries = interp.get_attr(self_val, "_registries")?;
    let registry = interp.eval_index(&registries, registry_name)?;
    method(interp, &registry, "get", &[value, default])
}

pub(super) fn container_set_defaults(
    interp: &mut Interpreter,
    self_val: &Value,
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let defaults = interp.get_attr(self_val, "_defaults")?;
    let mut kw_dict = PyDict::default();
    for (k, v) in &kwargs {
        kw_dict.insert(PyKey::str_from(k), v.clone());
    }
    method(interp, &defaults, "update", &[Value::dict(kw_dict)])?;

    let actions_val = interp.get_attr(self_val, "_actions")?;
    for action in iter_to_vec(interp, &actions_val)? {
        let dest = interp.get_attr(&action, "dest")?;
        if let Some(dest_str) = dest.as_str()
            && let Some(new_default) = kwargs.get(dest_str)
        {
            interp.assign_attr(action, "default", new_default.clone())?;
        }
    }
    Ok(Value::none())
}

pub(super) fn container_get_default(
    interp: &mut Interpreter,
    self_val: &Value,
    dest: Value,
) -> Result<Value> {
    let actions_val = interp.get_attr(self_val, "_actions")?;
    for action in iter_to_vec(interp, &actions_val)? {
        let act_dest = interp.get_attr(&action, "dest")?;
        if compare(interp, &act_dest, BinaryOp::Eq, &dest)? {
            let act_def = interp.get_attr(&action, "default")?;
            if !act_def.is_none() {
                return Ok(act_def);
            }
        }
    }
    let defaults = interp.get_attr(self_val, "_defaults")?;
    method(interp, &defaults, "get", &[dest, Value::none()])
}

fn py_dict_to_kw_pairs(interp: &mut Interpreter, dict_val: &Value) -> Result<Vec<(String, Value)>> {
    let items_val = method(interp, dict_val, "items", &[])?;
    let items = iter_to_vec(interp, &items_val)?;
    let mut out = Vec::with_capacity(items.len());
    for entry in items {
        let pair = iter_to_vec(interp, &entry)?;
        if pair.len() == 2 {
            out.push((str_text(interp, &pair[0])?, pair[1].clone()));
        }
    }
    Ok(out)
}

pub(super) fn container_add_argument(
    interp: &mut Interpreter,
    self_val: &Value,
    args: &[Value],
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let chars = interp.get_attr(self_val, "prefix_chars")?;
    let is_positional = if args.is_empty() {
        true
    } else if args.len() == 1 {
        let first_char = interp.eval_index(&args[0], Value::int(0))?;
        let in_chars = interp.eval_binary(first_char, BinaryOp::In, chars)?;
        !truthy(interp, &in_chars)?
    } else {
        false
    };

    let kw_pairs: Vec<(String, Value)> =
        kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();

    let kwargs_dict = if is_positional {
        if !args.is_empty() && kwargs.contains_key("dest") {
            return Err(value_error("dest supplied twice for positional argument"));
        }
        method_expanded(interp, self_val, "_get_positional_kwargs", args, &kw_pairs)?
    } else {
        method_expanded(interp, self_val, "_get_optional_kwargs", args, &kw_pairs)?
    };

    // if no default was supplied, use the parser-level default
    let has_default =
        interp.eval_binary(Value::string("default"), BinaryOp::In, kwargs_dict.clone())?;
    if !truthy(interp, &has_default)? {
        let dest = interp.eval_index(&kwargs_dict, Value::string("dest"))?;
        let defaults = interp.get_attr(self_val, "_defaults")?;
        let in_defaults = interp.eval_binary(dest.clone(), BinaryOp::In, defaults.clone())?;
        if truthy(interp, &in_defaults)? {
            let val = interp.eval_index(&defaults, dest)?;
            method(
                interp,
                &kwargs_dict,
                "__setitem__",
                &[Value::string("default"), val],
            )?;
        } else {
            let arg_def = interp.get_attr(self_val, "argument_default")?;
            if !arg_def.is_none() {
                method(
                    interp,
                    &kwargs_dict,
                    "__setitem__",
                    &[Value::string("default"), arg_def],
                )?;
            }
        }
    }

    // create the action object
    let action_class = method(
        interp,
        self_val,
        "_pop_action_class",
        std::slice::from_ref(&kwargs_dict),
    )?;
    if !is_callable(interp, &action_class)? {
        let msg = format_percent(
            interp,
            "unknown action \"%s\"",
            Value::tuple(vec![action_class]),
        )?;
        return Err(value_error(msg));
    }

    let action_kw = py_dict_to_kw_pairs(interp, &kwargs_dict)?;
    let action = call_expanded(interp, action_class, &[], &action_kw)?;

    // raise an error if the action type is not callable
    let action_type = interp.get_attr(&action, "type")?;
    let type_func = method(
        interp,
        self_val,
        "_registry_get",
        &[Value::string("type"), action_type.clone(), action_type],
    )?;
    if !is_callable(interp, &type_func)? {
        let r = repr_of(interp, &type_func)?;
        return Err(value_error(format!("{r} is not callable")));
    }

    let file_type_cls = with_state(|s| Value::py_class(Rc::clone(&s.file_type_class)))?;
    if values_are_identical(&type_func, &file_type_cls) {
        let r = repr_of(interp, &type_func)?;
        return Err(value_error(format!(
            "{r} is a FileType class object, instance of it must be passed"
        )));
    }

    // raise an error if the metavar does not match the type
    if hasattr(interp, self_val, "_get_formatter")? {
        let formatter = method(interp, self_val, "_get_formatter", &[])?;
        match try_except(interp, "TypeError", |interp| {
            method(
                interp,
                &formatter,
                "_format_args",
                &[action.clone(), Value::none()],
            )
        })? {
            Ok(_) => {}
            Err(_) => {
                return Err(value_error("length of metavar tuple does not match nargs"));
            }
        }
    }

    method(interp, self_val, "_add_action", &[action])
}

pub(super) fn container_add_argument_group(
    interp: &mut Interpreter,
    self_val: &Value,
    args: &[Value],
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let cls = with_state(|s| Value::py_class(Rc::clone(&s.argument_group_class)))?;
    let mut pos = Vec::with_capacity(1 + args.len());
    pos.push(self_val.clone());
    pos.extend_from_slice(args);
    let kw_pairs: Vec<(String, Value)> = kwargs.into_iter().collect();
    let group = call_expanded(interp, cls, &pos, &kw_pairs)?;
    let groups = interp.get_attr(self_val, "_action_groups")?;
    method(interp, &groups, "append", std::slice::from_ref(&group))?;
    Ok(group)
}

pub(super) fn container_add_mutually_exclusive_group(
    interp: &mut Interpreter,
    self_val: &Value,
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let cls = with_state(|s| Value::py_class(Rc::clone(&s.mutually_exclusive_group_class)))?;
    let kw_pairs: Vec<(String, Value)> = kwargs.into_iter().collect();
    let group = call_expanded(interp, cls, std::slice::from_ref(self_val), &kw_pairs)?;
    let groups = interp.get_attr(self_val, "_mutually_exclusive_groups")?;
    method(interp, &groups, "append", std::slice::from_ref(&group))?;
    Ok(group)
}

pub(super) fn container_add_action(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    method(
        interp,
        self_val,
        "_check_conflict",
        std::slice::from_ref(&action),
    )?;

    let actions = interp.get_attr(self_val, "_actions")?;
    method(interp, &actions, "append", std::slice::from_ref(&action))?;
    interp.assign_attr(action.clone(), "container", self_val.clone())?;

    let opt_strings_val = interp.get_attr(&action, "option_strings")?;
    let opt_strings = iter_to_vec(interp, &opt_strings_val)?;
    let opt_map = interp.get_attr(self_val, "_option_string_actions")?;
    for opt in &opt_strings {
        method(
            interp,
            &opt_map,
            "__setitem__",
            &[opt.clone(), action.clone()],
        )?;
    }

    let neg_matcher = interp.get_attr(self_val, "_negative_number_matcher")?;
    let has_neg = interp.get_attr(self_val, "_has_negative_number_optionals")?;
    for opt in &opt_strings {
        let m = method(interp, &neg_matcher, "match", std::slice::from_ref(opt))?;
        if truthy(interp, &m)? && !truthy(interp, &has_neg)? {
            method(interp, &has_neg, "append", &[Value::bool_(true)])?;
        }
    }

    Ok(action)
}

pub(super) fn container_remove_action(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let actions = interp.get_attr(self_val, "_actions")?;
    method(interp, &actions, "remove", &[action])?;
    Ok(Value::none())
}

pub(super) fn container_add_container_actions(
    interp: &mut Interpreter,
    self_val: &Value,
    container: Value,
) -> Result<Value> {
    let title_group_map = Value::dict(PyDict::default());
    let self_groups = interp.get_attr(self_val, "_action_groups")?;
    for group in iter_to_vec(interp, &self_groups)? {
        let title = interp.get_attr(&group, "title")?;
        let exists = interp.eval_binary(title.clone(), BinaryOp::In, title_group_map.clone())?;
        if truthy(interp, &exists)? {
            let tpl = gettext(interp, "cannot merge actions - two groups are named %r")?;
            let msg = format_percent(interp, &tpl, title)?;
            return Err(value_error(msg));
        }
        method(interp, &title_group_map, "__setitem__", &[title, group])?;
    }

    let group_map = Value::dict(PyDict::default());
    let container_groups = interp.get_attr(&container, "_action_groups")?;
    for group in iter_to_vec(interp, &container_groups)? {
        let title = interp.get_attr(&group, "title")?;
        let exists = interp.eval_binary(title.clone(), BinaryOp::In, title_group_map.clone())?;
        if !truthy(interp, &exists)? {
            let desc = interp.get_attr(&group, "description")?;
            let ch = interp.get_attr(&group, "conflict_handler")?;
            let new_grp = method_kw(
                interp,
                self_val,
                "add_argument_group",
                &[],
                &[
                    ("title", title.clone()),
                    ("description", desc),
                    ("conflict_handler", ch),
                ],
            )?;
            method(
                interp,
                &title_group_map,
                "__setitem__",
                &[title.clone(), new_grp],
            )?;
        }
        let target_grp = interp.eval_index(&title_group_map, title)?;
        let ga = interp.get_attr(&group, "_group_actions")?;
        for action in iter_to_vec(interp, &ga)? {
            method(
                interp,
                &group_map,
                "__setitem__",
                &[action, target_grp.clone()],
            )?;
        }
    }

    let container_mx = interp.get_attr(&container, "_mutually_exclusive_groups")?;
    for group in iter_to_vec(interp, &container_mx)? {
        let req = interp.get_attr(&group, "required")?;
        let mutex_group = method_kw(
            interp,
            self_val,
            "add_mutually_exclusive_group",
            &[],
            &[("required", req)],
        )?;
        let ga = interp.get_attr(&group, "_group_actions")?;
        for action in iter_to_vec(interp, &ga)? {
            method(
                interp,
                &group_map,
                "__setitem__",
                &[action, mutex_group.clone()],
            )?;
        }
    }

    let container_actions = interp.get_attr(&container, "_actions")?;
    for action in iter_to_vec(interp, &container_actions)? {
        let target = method(
            interp,
            &group_map,
            "get",
            &[action.clone(), self_val.clone()],
        )?;
        method(interp, &target, "_add_action", &[action])?;
    }

    Ok(Value::none())
}

pub(super) fn container_get_positional_kwargs(
    interp: &mut Interpreter,
    dest: Value,
    mut kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    if kwargs.contains_key("required") {
        let msg = gettext(interp, "'required' is an invalid argument for positionals")?;
        return Err(type_error(msg));
    }

    let nargs = kwargs.get("nargs").cloned().unwrap_or_else(Value::none);
    let is_opt = compare(interp, &nargs, BinaryOp::Eq, &Value::string(OPTIONAL))?;
    let is_zero_or_more = compare(interp, &nargs, BinaryOp::Eq, &Value::string(ZERO_OR_MORE))?;
    if !is_opt && !is_zero_or_more {
        kwargs.insert("required".to_string(), Value::bool_(true));
    }
    if is_zero_or_more && !kwargs.contains_key("default") {
        kwargs.insert("required".to_string(), Value::bool_(true));
    }

    let mut out = PyDict::default();
    for (k, v) in kwargs {
        out.insert(PyKey::str_from(&k), v);
    }
    out.insert(PyKey::str_from("dest"), dest);
    out.insert(PyKey::str_from("option_strings"), Value::list(Vec::new()));
    Ok(Value::dict(out))
}

pub(super) fn container_get_optional_kwargs(
    interp: &mut Interpreter,
    self_val: &Value,
    args: &[Value],
    mut kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let prefix_chars_val = interp.get_attr(self_val, "prefix_chars")?;
    let prefix_chars = str_text(interp, &prefix_chars_val)?;

    let mut option_strings = Vec::with_capacity(args.len());
    let mut long_option_strings = Vec::new();
    let mut last_opt = Value::none();

    for opt_val in args {
        last_opt = opt_val.clone();
        let first_char = interp.eval_index(opt_val, Value::int(0))?;
        let in_chars = interp.eval_binary(first_char, BinaryOp::In, prefix_chars_val.clone())?;
        if !truthy(interp, &in_chars)? {
            let tpl = gettext(
                interp,
                "invalid option string %(option)r: must start with a character %(prefix_chars)r",
            )?;
            let msg = format_mapping(
                interp,
                &tpl,
                dict_from_pairs(&[
                    ("option", opt_val.clone()),
                    ("prefix_chars", prefix_chars_val),
                ]),
            )?;
            return Err(value_error(msg));
        }

        option_strings.push(opt_val.clone());
        let opt_s = str_text(interp, opt_val)?;
        let mut chars_it = opt_s.chars();
        let _first = chars_it.next();
        if let Some(second) = chars_it.next()
            && prefix_chars.contains(second)
        {
            long_option_strings.push(opt_val.clone());
        }
    }

    let dest_opt = kwargs.shift_remove("dest");
    let dest = match dest_opt {
        Some(v) if !v.is_none() => v,
        _ => {
            let dest_opt_str = if !long_option_strings.is_empty() {
                long_option_strings[0].clone()
            } else {
                option_strings[0].clone()
            };
            let stripped = method(
                interp,
                &dest_opt_str,
                "lstrip",
                std::slice::from_ref(&prefix_chars_val),
            )?;
            if !truthy(interp, &stripped)? {
                let tpl = gettext(interp, "dest= is required for options like %r")?;
                let msg = format_percent(interp, &tpl, last_opt)?;
                return Err(value_error(msg));
            }
            method(
                interp,
                &stripped,
                "replace",
                &[Value::string("-"), Value::string("_")],
            )?
        }
    };

    let mut out = PyDict::default();
    for (k, v) in kwargs {
        out.insert(PyKey::str_from(&k), v);
    }
    out.insert(PyKey::str_from("dest"), dest);
    out.insert(
        PyKey::str_from("option_strings"),
        Value::list(option_strings),
    );
    Ok(Value::dict(out))
}

pub(super) fn container_pop_action_class(
    interp: &mut Interpreter,
    self_val: &Value,
    kwargs: Value,
    default: Value,
) -> Result<Value> {
    let action = method(interp, &kwargs, "pop", &[Value::string("action"), default])?;
    method(
        interp,
        self_val,
        "_registry_get",
        &[Value::string("action"), action.clone(), action],
    )
}

pub(super) fn container_get_handler(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let ch = interp.get_attr(self_val, "conflict_handler")?;
    let handler_func_name = format_percent(interp, "_handle_conflict_%s", ch.clone())?;
    match getattr_opt(interp, self_val, &handler_func_name)? {
        Some(handler) => Ok(handler),
        None => {
            let tpl = gettext(interp, "invalid conflict_resolution value: %r")?;
            let msg = format_percent(interp, &tpl, ch)?;
            Err(value_error(msg))
        }
    }
}

pub(super) fn container_check_conflict(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let opt_strings_val = interp.get_attr(&action, "option_strings")?;
    let opt_map = interp.get_attr(self_val, "_option_string_actions")?;
    let mut confl_optionals = Vec::new();

    for opt in iter_to_vec(interp, &opt_strings_val)? {
        let exists = interp.eval_binary(opt.clone(), BinaryOp::In, opt_map.clone())?;
        if truthy(interp, &exists)? {
            let confl_optional = interp.eval_index(&opt_map, opt.clone())?;
            confl_optionals.push(Value::tuple(vec![opt, confl_optional]));
        }
    }

    if !confl_optionals.is_empty() {
        let conflict_handler = method(interp, self_val, "_get_handler", &[])?;
        call(
            interp,
            conflict_handler,
            &[action, Value::list(confl_optionals)],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn container_handle_conflict_error(
    interp: &mut Interpreter,
    action: Value,
    conflicting_actions: Value,
) -> Result<Value> {
    let conflicts = iter_to_vec(interp, &conflicting_actions)?;
    let n = conflicts.len() as i64;
    let tpl = ngettext(
        interp,
        "conflicting option string: %s",
        "conflicting option strings: %s",
        Value::int(n),
    )?;
    let mut opt_strs = Vec::with_capacity(conflicts.len());
    for entry in conflicts {
        let pair = iter_to_vec(interp, &entry)?;
        if !pair.is_empty() {
            opt_strs.push(str_text(interp, &pair[0])?);
        }
    }
    let conflict_string = opt_strs.join(", ");
    let msg = format_percent(interp, &tpl, Value::string(conflict_string))?;
    Err(raise_argument_error(interp, action, &msg))
}

pub(super) fn container_handle_conflict_resolve(
    interp: &mut Interpreter,
    self_val: &Value,
    conflicting_actions: Value,
) -> Result<Value> {
    let opt_map = interp.get_attr(self_val, "_option_string_actions")?;
    for entry in iter_to_vec(interp, &conflicting_actions)? {
        let pair = iter_to_vec(interp, &entry)?;
        if pair.len() != 2 {
            continue;
        }
        let option_string = &pair[0];
        let act = &pair[1];
        let act_opts = interp.get_attr(act, "option_strings")?;
        method(
            interp,
            &act_opts,
            "remove",
            std::slice::from_ref(option_string),
        )?;
        method(
            interp,
            &opt_map,
            "pop",
            &[option_string.clone(), Value::none()],
        )?;
        if !truthy(interp, &act_opts)? {
            let act_container = interp.get_attr(act, "container")?;
            method(
                interp,
                &act_container,
                "_remove_action",
                std::slice::from_ref(act),
            )?;
        }
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _ArgumentGroup
// ---------------------------------------------------------------------------

pub(super) fn argument_group_init(
    interp: &mut Interpreter,
    self_val: &Value,
    container: Value,
    title: Value,
    description: Value,
    mut kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    if !kwargs.contains_key("conflict_handler") {
        let v = interp.get_attr(&container, "conflict_handler")?;
        kwargs.insert("conflict_handler".to_string(), v);
    }
    if !kwargs.contains_key("prefix_chars") {
        let v = interp.get_attr(&container, "prefix_chars")?;
        kwargs.insert("prefix_chars".to_string(), v);
    }
    if !kwargs.contains_key("argument_default") {
        let v = interp.get_attr(&container, "argument_default")?;
        kwargs.insert("argument_default".to_string(), v);
    }

    let mut kw_pairs: Vec<(String, Value)> = vec![("description".to_string(), description)];
    kw_pairs.extend(kwargs);

    let cls = with_state(|s| Rc::clone(&s.argument_group_class))?;
    super_method_expanded(interp, cls, self_val, "__init__", &[], &kw_pairs)?;

    interp.assign_attr(self_val.clone(), "title", title)?;
    interp.assign_attr(self_val.clone(), "_group_actions", Value::list(Vec::new()))?;

    for shared_attr in [
        "_registries",
        "_actions",
        "_option_string_actions",
        "_defaults",
        "_has_negative_number_optionals",
        "_mutually_exclusive_groups",
    ] {
        let val = interp.get_attr(&container, shared_attr)?;
        interp.assign_attr(self_val.clone(), shared_attr, val)?;
    }

    Ok(Value::none())
}

pub(super) fn argument_group_add_action(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.argument_group_class))?;
    let action = super_method_kw(interp, cls, self_val, "_add_action", &[action], &[])?;
    let ga = interp.get_attr(self_val, "_group_actions")?;
    method(interp, &ga, "append", std::slice::from_ref(&action))?;
    Ok(action)
}

pub(super) fn argument_group_remove_action(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.argument_group_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "_remove_action",
        std::slice::from_ref(&action),
        &[],
    )?;
    let ga = interp.get_attr(self_val, "_group_actions")?;
    method(interp, &ga, "remove", &[action])?;
    Ok(Value::none())
}

pub(super) fn argument_group_add_argument_group(
    interp: &mut Interpreter,
    self_val: &Value,
    args: &[Value],
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    warn_deprecated(interp, "Nesting argument groups is deprecated.")?;
    let cls = with_state(|s| Rc::clone(&s.argument_group_class))?;
    let kw_pairs: Vec<(String, Value)> = kwargs.into_iter().collect();
    super_method_expanded(interp, cls, self_val, "add_argument_group", args, &kw_pairs)
}

// ---------------------------------------------------------------------------
// _MutuallyExclusiveGroup
// ---------------------------------------------------------------------------

pub(super) fn mutex_group_init(
    interp: &mut Interpreter,
    self_val: &Value,
    container: Value,
    required: Value,
) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.mutually_exclusive_group_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        std::slice::from_ref(&container),
        &[],
    )?;
    interp.assign_attr(self_val.clone(), "required", required)?;
    interp.assign_attr(self_val.clone(), "_container", container)?;
    Ok(Value::none())
}

pub(super) fn mutex_group_add_action(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let req = interp.get_attr(&action, "required")?;
    if truthy(interp, &req)? {
        let msg = gettext(interp, "mutually exclusive arguments must be optional")?;
        return Err(value_error(msg));
    }
    let container = interp.get_attr(self_val, "_container")?;
    let action = method(interp, &container, "_add_action", &[action])?;
    let ga = interp.get_attr(self_val, "_group_actions")?;
    method(interp, &ga, "append", std::slice::from_ref(&action))?;
    Ok(action)
}

pub(super) fn mutex_group_remove_action(
    interp: &mut Interpreter,
    self_val: &Value,
    action: Value,
) -> Result<Value> {
    let container = interp.get_attr(self_val, "_container")?;
    method(
        interp,
        &container,
        "_remove_action",
        std::slice::from_ref(&action),
    )?;
    let ga = interp.get_attr(self_val, "_group_actions")?;
    method(interp, &ga, "remove", &[action])?;
    Ok(Value::none())
}

pub(super) fn mutex_group_add_mutex_group(
    interp: &mut Interpreter,
    self_val: &Value,
    args: &[Value],
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    warn_deprecated(interp, "Nesting mutually exclusive groups is deprecated.")?;
    let cls = with_state(|s| Rc::clone(&s.mutually_exclusive_group_class))?;
    let kw_pairs: Vec<(String, Value)> = kwargs.into_iter().collect();
    super_method_expanded(
        interp,
        cls,
        self_val,
        "add_mutually_exclusive_group",
        args,
        &kw_pairs,
    )
}
