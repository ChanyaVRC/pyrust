//! `_AttributeHolder`, `ArgumentError`, `ArgumentTypeError`, `Action` and all
//! built-in action subclasses (`BooleanOptionalAction`, `_StoreAction`,
//! `_StoreConstAction`, `_StoreTrueAction`, `_StoreFalseAction`,
//! `_AppendAction`, `_AppendConstAction`, `_CountAction`, `_HelpAction`,
//! `_VersionAction`, `_SubParsersAction`, `_ExtendAction`), `FileType`, and
//! `Namespace`.

use std::rc::Rc;

use indexmap::IndexMap;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{PyDict, PyKey, Value};

use super::support::{
    OPTIONAL, PARSER, UNRECOGNIZED_ARGS_ATTR, attr_str, call, call_expanded, class_name_of,
    compare, copy_items, dict_from_pairs, format_mapping, format_percent, get_action_name,
    getattr_opt, gettext, is_deprecated_default, is_suppress, isinstance, iter_to_vec, method,
    raise_argument_error, raise_argument_type_error, repr_of, str_text, super_method_kw, truthy,
    try_except, value_error, warn_deprecated, with_state,
};

// ---------------------------------------------------------------------------
// _AttributeHolder
// ---------------------------------------------------------------------------

pub(super) fn attr_holder_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let type_name = class_name_of(interp, self_val)?;
    let mut arg_strings: Vec<String> = Vec::new();
    let mut star_args = PyDict::default();

    let args_val = method(interp, self_val, "_get_args", &[])?;
    for arg in iter_to_vec(interp, &args_val)? {
        arg_strings.push(repr_of(interp, &arg)?);
    }

    let kwargs_val = method(interp, self_val, "_get_kwargs", &[])?;
    for entry in iter_to_vec(interp, &kwargs_val)? {
        let pair = iter_to_vec(interp, &entry)?;
        if pair.len() != 2 {
            return Err(value_error("expected (name, value) pair from _get_kwargs"));
        }
        let name = str_text(interp, &pair[0])?;
        let is_ident = method(interp, &Value::string(name.clone()), "isidentifier", &[])?;
        if truthy(interp, &is_ident)? {
            let val_repr = repr_of(interp, &pair[1])?;
            arg_strings.push(format!("{name}={val_repr}"));
        } else {
            star_args.insert(PyKey::str_from(&name), pair[1].clone());
        }
    }

    if !star_args.is_empty() {
        let star_repr = repr_of(interp, &Value::dict(star_args))?;
        arg_strings.push(format!("**{star_repr}"));
    }

    Ok(Value::string(format!(
        "{type_name}({})",
        arg_strings.join(", ")
    )))
}

pub(super) fn attr_holder_get_kwargs(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let d = interp.get_attr(self_val, "__dict__")?;
    let items = method(interp, &d, "items", &[])?;
    call(interp, Value::builtin_function("list"), &[items])
}

pub(super) fn attr_holder_get_args() -> Value {
    Value::list(Vec::new())
}

// ---------------------------------------------------------------------------
// ArgumentError
// ---------------------------------------------------------------------------

pub(super) fn argument_error_init(
    interp: &mut Interpreter,
    self_val: &Value,
    argument: Value,
    message: Value,
) -> Result<Value> {
    let arg_name = get_action_name(interp, &argument)?;
    interp.assign_attr(self_val.clone(), "argument_name", arg_name)?;
    interp.assign_attr(self_val.clone(), "message", message)?;
    Ok(Value::none())
}

pub(super) fn argument_error_str(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let arg_name = interp.get_attr(self_val, "argument_name")?;
    let message = interp.get_attr(self_val, "message")?;
    let template = if arg_name.is_none() {
        "%(message)s".to_string()
    } else {
        gettext(interp, "argument %(argument_name)s: %(message)s")?
    };
    let formatted = format_mapping(
        interp,
        &template,
        dict_from_pairs(&[("message", message), ("argument_name", arg_name)]),
    )?;
    Ok(Value::string(formatted))
}

// ---------------------------------------------------------------------------
// Action
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    option_strings: Value,
    dest: Value,
    nargs: Value,
    const_val: Value,
    default: Value,
    type_val: Value,
    choices: Value,
    required: Value,
    help: Value,
    metavar: Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "option_strings", option_strings)?;
    interp.assign_attr(self_val.clone(), "dest", dest)?;
    interp.assign_attr(self_val.clone(), "nargs", nargs)?;
    interp.assign_attr(self_val.clone(), "const", const_val)?;
    interp.assign_attr(self_val.clone(), "default", default)?;
    interp.assign_attr(self_val.clone(), "type", type_val)?;
    interp.assign_attr(self_val.clone(), "choices", choices)?;
    interp.assign_attr(self_val.clone(), "required", required)?;
    interp.assign_attr(self_val.clone(), "help", help)?;
    interp.assign_attr(self_val.clone(), "metavar", metavar)?;
    Ok(Value::none())
}

pub(super) fn action_get_kwargs(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    const NAMES: &[&str] = &[
        "option_strings",
        "dest",
        "nargs",
        "const",
        "default",
        "type",
        "choices",
        "required",
        "help",
        "metavar",
    ];
    let mut out = Vec::with_capacity(NAMES.len());
    for name in NAMES {
        let val = interp.get_attr(self_val, name)?;
        out.push(Value::tuple(vec![Value::string(*name), val]));
    }
    Ok(Value::list(out))
}

pub(super) fn action_format_usage(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let opts = interp.get_attr(self_val, "option_strings")?;
    interp.eval_index(&opts, Value::int(0))
}

pub(super) fn action_call(interp: &mut Interpreter) -> Result<Value> {
    let msg = gettext(interp, ".__call__() not defined")?;
    Err(PyError::named("NotImplementedError", msg))
}

// ---------------------------------------------------------------------------
// BooleanOptionalAction
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn boolean_optional_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    option_strings: Value,
    dest: Value,
    default: Value,
    type_val: Value,
    choices: Value,
    required: Value,
    help: Value,
    metavar: Value,
) -> Result<Value> {
    let mut expanded_opts = Vec::new();
    for opt in iter_to_vec(interp, &option_strings)? {
        let opt_s = str_text(interp, &opt)?;
        expanded_opts.push(opt);
        if let Some(rest) = opt_s.strip_prefix("--") {
            expanded_opts.push(Value::string(format!("--no-{rest}")));
        }
    }

    let type_val = if !is_deprecated_default(&type_val)? {
        warn_deprecated(
            interp,
            "'type' is deprecated as of Python 3.12 and will be removed in Python 3.14.",
        )?;
        type_val
    } else {
        Value::none()
    };
    let choices = if !is_deprecated_default(&choices)? {
        warn_deprecated(
            interp,
            "'choices' is deprecated as of Python 3.12 and will be removed in Python 3.14.",
        )?;
        choices
    } else {
        Value::none()
    };
    let metavar = if !is_deprecated_default(&metavar)? {
        warn_deprecated(
            interp,
            "'metavar' is deprecated as of Python 3.12 and will be removed in Python 3.14.",
        )?;
        metavar
    } else {
        Value::none()
    };

    let cls = with_state(|s| Rc::clone(&s.boolean_optional_action_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", Value::list(expanded_opts)),
            ("dest", dest),
            ("nargs", Value::int(0)),
            ("default", default),
            ("type", type_val),
            ("choices", choices),
            ("required", required),
            ("help", help),
            ("metavar", metavar),
        ],
    )
}

pub(super) fn boolean_optional_action_call(
    interp: &mut Interpreter,
    self_val: &Value,
    namespace: Value,
    option_string: Value,
) -> Result<Value> {
    let opts = interp.get_attr(self_val, "option_strings")?;
    let contains = interp.eval_binary(option_string.clone(), BinaryOp::In, opts)?;
    if truthy(interp, &contains)? {
        let dest = attr_str(interp, self_val, "dest")?;
        let opt_s = str_text(interp, &option_string)?;
        let val = !opt_s.starts_with("--no-");
        interp.assign_attr(namespace, &dest, Value::bool_(val))?;
    }
    Ok(Value::none())
}

pub(super) fn boolean_optional_action_format_usage(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let opts = interp.get_attr(self_val, "option_strings")?;
    method(interp, &Value::string(" | "), "join", &[opts])
}

// ---------------------------------------------------------------------------
// _StoreAction
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn store_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    option_strings: Value,
    dest: Value,
    nargs: Value,
    const_val: Value,
    default: Value,
    type_val: Value,
    choices: Value,
    required: Value,
    help: Value,
    metavar: Value,
) -> Result<Value> {
    if compare(interp, &nargs, BinaryOp::Eq, &Value::int(0))? {
        return Err(value_error(
            "nargs for store actions must be != 0; if you have nothing to store, actions such as store true or store const may be more appropriate",
        ));
    }
    if !const_val.is_none() && !compare(interp, &nargs, BinaryOp::Eq, &Value::string(OPTIONAL))? {
        return Err(value_error(format!(
            "nargs must be '{OPTIONAL}' to supply const"
        )));
    }
    let cls = with_state(|s| Rc::clone(&s.store_action_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", option_strings),
            ("dest", dest),
            ("nargs", nargs),
            ("const", const_val),
            ("default", default),
            ("type", type_val),
            ("choices", choices),
            ("required", required),
            ("help", help),
            ("metavar", metavar),
        ],
    )
}

pub(super) fn store_action_call(
    interp: &mut Interpreter,
    self_val: &Value,
    namespace: Value,
    values: Value,
) -> Result<Value> {
    let dest = attr_str(interp, self_val, "dest")?;
    interp.assign_attr(namespace, &dest, values)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _StoreConstAction / _StoreTrueAction / _StoreFalseAction
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn store_const_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    option_strings: Value,
    dest: Value,
    const_val: Value,
    default: Value,
    required: Value,
    help: Value,
) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.store_const_action_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", option_strings),
            ("dest", dest),
            ("nargs", Value::int(0)),
            ("const", const_val),
            ("default", default),
            ("required", required),
            ("help", help),
        ],
    )
}

pub(super) fn store_const_action_call(
    interp: &mut Interpreter,
    self_val: &Value,
    namespace: Value,
) -> Result<Value> {
    let dest = attr_str(interp, self_val, "dest")?;
    let const_val = interp.get_attr(self_val, "const")?;
    interp.assign_attr(namespace, &dest, const_val)?;
    Ok(Value::none())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn store_bool_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    cls: Rc<std::cell::RefCell<crate::value::PyClass>>,
    const_bool: bool,
    option_strings: Value,
    dest: Value,
    default: Value,
    required: Value,
    help: Value,
) -> Result<Value> {
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", option_strings),
            ("dest", dest),
            ("const", Value::bool_(const_bool)),
            ("default", default),
            ("required", required),
            ("help", help),
        ],
    )
}

// ---------------------------------------------------------------------------
// _AppendAction / _AppendConstAction / _ExtendAction
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn append_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    option_strings: Value,
    dest: Value,
    nargs: Value,
    const_val: Value,
    default: Value,
    type_val: Value,
    choices: Value,
    required: Value,
    help: Value,
    metavar: Value,
) -> Result<Value> {
    if compare(interp, &nargs, BinaryOp::Eq, &Value::int(0))? {
        return Err(value_error(
            "nargs for append actions must be != 0; if arg strings are not supplying the value to append, the append const action may be more appropriate",
        ));
    }
    if !const_val.is_none() && !compare(interp, &nargs, BinaryOp::Eq, &Value::string(OPTIONAL))? {
        return Err(value_error(format!(
            "nargs must be '{OPTIONAL}' to supply const"
        )));
    }
    let cls = with_state(|s| Rc::clone(&s.append_action_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", option_strings),
            ("dest", dest),
            ("nargs", nargs),
            ("const", const_val),
            ("default", default),
            ("type", type_val),
            ("choices", choices),
            ("required", required),
            ("help", help),
            ("metavar", metavar),
        ],
    )
}

pub(super) fn append_action_call(
    interp: &mut Interpreter,
    self_val: &Value,
    namespace: Value,
    values: Value,
) -> Result<Value> {
    let dest = attr_str(interp, self_val, "dest")?;
    let existing = getattr_opt(interp, &namespace, &dest)?.unwrap_or_else(Value::none);
    let items = copy_items(interp, &existing)?;
    method(interp, &items, "append", &[values])?;
    interp.assign_attr(namespace, &dest, items)?;
    Ok(Value::none())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_const_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    option_strings: Value,
    dest: Value,
    const_val: Value,
    default: Value,
    required: Value,
    help: Value,
    metavar: Value,
) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.append_const_action_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", option_strings),
            ("dest", dest),
            ("nargs", Value::int(0)),
            ("const", const_val),
            ("default", default),
            ("required", required),
            ("help", help),
            ("metavar", metavar),
        ],
    )
}

pub(super) fn append_const_action_call(
    interp: &mut Interpreter,
    self_val: &Value,
    namespace: Value,
) -> Result<Value> {
    let dest = attr_str(interp, self_val, "dest")?;
    let existing = getattr_opt(interp, &namespace, &dest)?.unwrap_or_else(Value::none);
    let items = copy_items(interp, &existing)?;
    let const_val = interp.get_attr(self_val, "const")?;
    method(interp, &items, "append", &[const_val])?;
    interp.assign_attr(namespace, &dest, items)?;
    Ok(Value::none())
}

pub(super) fn extend_action_call(
    interp: &mut Interpreter,
    self_val: &Value,
    namespace: Value,
    values: Value,
) -> Result<Value> {
    let dest = attr_str(interp, self_val, "dest")?;
    let existing = getattr_opt(interp, &namespace, &dest)?.unwrap_or_else(Value::none);
    let items = copy_items(interp, &existing)?;
    method(interp, &items, "extend", &[values])?;
    interp.assign_attr(namespace, &dest, items)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _CountAction
// ---------------------------------------------------------------------------

pub(super) fn count_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    option_strings: Value,
    dest: Value,
    default: Value,
    required: Value,
    help: Value,
) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.count_action_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", option_strings),
            ("dest", dest),
            ("nargs", Value::int(0)),
            ("default", default),
            ("required", required),
            ("help", help),
        ],
    )
}

pub(super) fn count_action_call(
    interp: &mut Interpreter,
    self_val: &Value,
    namespace: Value,
) -> Result<Value> {
    let dest = attr_str(interp, self_val, "dest")?;
    let cur = getattr_opt(interp, &namespace, &dest)?.unwrap_or_else(Value::none);
    let count = if cur.is_none() { Value::int(0) } else { cur };
    let next_val = interp.eval_binary(count, BinaryOp::Add, Value::int(1))?;
    interp.assign_attr(namespace, &dest, next_val)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _HelpAction / _VersionAction
// ---------------------------------------------------------------------------

pub(super) fn help_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    option_strings: Value,
    dest: Value,
    default: Value,
    help: Value,
) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.help_action_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", option_strings),
            ("dest", dest),
            ("default", default),
            ("nargs", Value::int(0)),
            ("help", help),
        ],
    )
}

pub(super) fn help_action_call(interp: &mut Interpreter, parser: Value) -> Result<Value> {
    method(interp, &parser, "print_help", &[])?;
    method(interp, &parser, "exit", &[])?;
    Ok(Value::none())
}

pub(super) fn version_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    option_strings: Value,
    version: Value,
    dest: Value,
    default: Value,
    help: Value,
) -> Result<Value> {
    let help = if help.is_none() {
        Value::string(gettext(interp, "show program's version number and exit")?)
    } else {
        help
    };
    let cls = with_state(|s| Rc::clone(&s.version_action_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", option_strings),
            ("dest", dest),
            ("default", default),
            ("nargs", Value::int(0)),
            ("help", help),
        ],
    )?;
    interp.assign_attr(self_val.clone(), "version", version)?;
    Ok(Value::none())
}

pub(super) fn version_action_call(
    interp: &mut Interpreter,
    self_val: &Value,
    parser: Value,
) -> Result<Value> {
    let version = interp.get_attr(self_val, "version")?;
    let version = if version.is_none() {
        interp.get_attr(&parser, "version")?
    } else {
        version
    };
    let formatter = method(interp, &parser, "_get_formatter", &[])?;
    method(interp, &formatter, "add_text", &[version])?;
    let formatted = method(interp, &formatter, "format_help", &[])?;
    let sys = interp.load_module("sys")?;
    let stdout = interp.get_attr(&sys, "stdout")?;
    method(interp, &parser, "_print_message", &[formatted, stdout])?;
    method(interp, &parser, "exit", &[])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _SubParsersAction & _SubParsersAction._ChoicesPseudoAction
// ---------------------------------------------------------------------------

pub(super) fn choices_pseudo_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
    aliases: Value,
    help: Value,
) -> Result<Value> {
    let mut metavar = str_text(interp, &name)?;
    if truthy(interp, &aliases)? {
        let joined = method(interp, &Value::string(", "), "join", &[aliases])?;
        let joined_s = str_text(interp, &joined)?;
        metavar.push_str(&format!(" ({joined_s})"));
    }
    let cls = with_state(|s| Rc::clone(&s.choices_pseudo_action_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", Value::list(Vec::new())),
            ("dest", name),
            ("help", help),
            ("metavar", Value::string(metavar)),
        ],
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn sub_parsers_action_init(
    interp: &mut Interpreter,
    self_val: &Value,
    option_strings: Value,
    prog: Value,
    parser_class: Value,
    dest: Value,
    required: Value,
    help: Value,
    metavar: Value,
) -> Result<Value> {
    let name_parser_map = Value::dict(PyDict::default());
    interp.assign_attr(self_val.clone(), "_prog_prefix", prog)?;
    interp.assign_attr(self_val.clone(), "_parser_class", parser_class)?;
    interp.assign_attr(
        self_val.clone(),
        "_name_parser_map",
        name_parser_map.clone(),
    )?;
    interp.assign_attr(
        self_val.clone(),
        "_choices_actions",
        Value::list(Vec::new()),
    )?;

    let cls = with_state(|s| Rc::clone(&s.sub_parsers_action_class))?;
    super_method_kw(
        interp,
        cls,
        self_val,
        "__init__",
        &[],
        &[
            ("option_strings", option_strings),
            ("dest", dest),
            ("nargs", Value::string(PARSER)),
            ("choices", name_parser_map),
            ("required", required),
            ("help", help),
            ("metavar", metavar),
        ],
    )
}

pub(super) fn sub_parsers_add_parser(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
    mut kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    if kwargs.get("prog").is_none_or(Value::is_none) {
        let prefix = attr_str(interp, self_val, "_prog_prefix")?;
        let name_s = str_text(interp, &name)?;
        kwargs.insert(
            "prog".to_string(),
            Value::string(format!("{prefix} {name_s}")),
        );
    }

    let aliases_val = kwargs
        .shift_remove("aliases")
        .unwrap_or_else(|| Value::tuple(Vec::new()));
    let aliases = iter_to_vec(interp, &aliases_val)?;

    let name_map = interp.get_attr(self_val, "_name_parser_map")?;
    let name_exists = interp.eval_binary(name.clone(), BinaryOp::In, name_map.clone())?;
    if truthy(interp, &name_exists)? {
        let tpl = gettext(interp, "conflicting subparser: %s")?;
        let msg = format_percent(interp, &tpl, name)?;
        return Err(raise_argument_error(interp, self_val.clone(), &msg));
    }
    for alias in &aliases {
        let alias_exists = interp.eval_binary(alias.clone(), BinaryOp::In, name_map.clone())?;
        if truthy(interp, &alias_exists)? {
            let tpl = gettext(interp, "conflicting subparser alias: %s")?;
            let msg = format_percent(interp, &tpl, alias.clone())?;
            return Err(raise_argument_error(interp, self_val.clone(), &msg));
        }
    }

    if let Some(help) = kwargs.shift_remove("help") {
        let pseudo_cls = interp.get_attr(self_val, "_ChoicesPseudoAction")?;
        let choice_action = call(
            interp,
            pseudo_cls,
            &[name.clone(), aliases_val.clone(), help],
        )?;
        let choices_actions = interp.get_attr(self_val, "_choices_actions")?;
        method(interp, &choices_actions, "append", &[choice_action])?;
    }

    let parser_class = interp.get_attr(self_val, "_parser_class")?;
    let kw_pairs: Vec<(String, Value)> = kwargs.into_iter().collect();
    let parser = call_expanded(interp, parser_class, &[], &kw_pairs)?;

    method(interp, &name_map, "__setitem__", &[name, parser.clone()])?;
    for alias in aliases {
        method(interp, &name_map, "__setitem__", &[alias, parser.clone()])?;
    }

    Ok(parser)
}

pub(super) fn sub_parsers_get_subactions(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    interp.get_attr(self_val, "_choices_actions")
}

pub(super) fn sub_parsers_call(
    interp: &mut Interpreter,
    self_val: &Value,
    namespace: Value,
    values: Value,
) -> Result<Value> {
    let vals = iter_to_vec(interp, &values)?;
    if vals.is_empty() {
        return Err(PyError::named(
            "IndexError",
            "list index out of range".to_string(),
        ));
    }
    let parser_name = vals[0].clone();
    let arg_strings = Value::list(vals[1..].to_vec());

    let dest = interp.get_attr(self_val, "dest")?;
    if !is_suppress(&dest)? {
        let dest_s = str_text(interp, &dest)?;
        interp.assign_attr(namespace.clone(), &dest_s, parser_name.clone())?;
    }

    let name_map = interp.get_attr(self_val, "_name_parser_map")?;
    let parser = match try_except(interp, "KeyError", |interp| {
        interp.eval_index(&name_map, parser_name.clone())
    })? {
        Ok(p) => p,
        Err(_) => {
            let choices = method(interp, &Value::string(", "), "join", &[name_map])?;
            let tpl = gettext(
                interp,
                "unknown parser %(parser_name)r (choices: %(choices)s)",
            )?;
            let msg = format_mapping(
                interp,
                &tpl,
                dict_from_pairs(&[("parser_name", parser_name), ("choices", choices)]),
            )?;
            return Err(raise_argument_error(interp, self_val.clone(), &msg));
        }
    };

    let res = method(
        interp,
        &parser,
        "parse_known_args",
        &[arg_strings, Value::none()],
    )?;
    let pair = iter_to_vec(interp, &res)?;
    if pair.len() != 2 {
        return Err(value_error("parse_known_args did not return a 2-tuple"));
    }
    let subnamespace = &pair[0];
    let remaining_args = &pair[1];

    let sub_vars = call(
        interp,
        Value::builtin_function("vars"),
        std::slice::from_ref(subnamespace),
    )?;
    let items_val = method(interp, &sub_vars, "items", &[])?;
    for entry in iter_to_vec(interp, &items_val)? {
        let kv = iter_to_vec(interp, &entry)?;
        if kv.len() == 2 {
            let key = str_text(interp, &kv[0])?;
            interp.assign_attr(namespace.clone(), &key, kv[1].clone())?;
        }
    }

    if truthy(interp, remaining_args)? {
        let ns_vars = call(
            interp,
            Value::builtin_function("vars"),
            std::slice::from_ref(&namespace),
        )?;
        method(
            interp,
            &ns_vars,
            "setdefault",
            &[
                Value::string(UNRECOGNIZED_ARGS_ATTR),
                Value::list(Vec::new()),
            ],
        )?;
        let unrec = interp.get_attr(&namespace, UNRECOGNIZED_ARGS_ATTR)?;
        method(
            interp,
            &unrec,
            "extend",
            std::slice::from_ref(remaining_args),
        )?;
    }

    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// FileType
// ---------------------------------------------------------------------------

pub(super) fn file_type_init(
    interp: &mut Interpreter,
    self_val: &Value,
    mode: Value,
    bufsize: Value,
    encoding: Value,
    errors: Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "_mode", mode)?;
    interp.assign_attr(self_val.clone(), "_bufsize", bufsize)?;
    interp.assign_attr(self_val.clone(), "_encoding", encoding)?;
    interp.assign_attr(self_val.clone(), "_errors", errors)?;
    Ok(Value::none())
}

pub(super) fn file_type_call(
    interp: &mut Interpreter,
    self_val: &Value,
    string: Value,
) -> Result<Value> {
    let mode_val = interp.get_attr(self_val, "_mode")?;
    let mode = str_text(interp, &mode_val)?;
    let s = str_text(interp, &string)?;

    if s == "-" {
        let sys = interp.load_module("sys")?;
        if mode.contains('r') {
            let stdin = interp.get_attr(&sys, "stdin")?;
            return if mode.contains('b') {
                interp.get_attr(&stdin, "buffer")
            } else {
                Ok(stdin)
            };
        } else if mode.contains('w') || mode.contains('a') || mode.contains('x') {
            let stdout = interp.get_attr(&sys, "stdout")?;
            return if mode.contains('b') {
                interp.get_attr(&stdout, "buffer")
            } else {
                Ok(stdout)
            };
        } else {
            let tpl = gettext(interp, "argument \"-\" with mode %r")?;
            let msg = format_percent(interp, &tpl, mode_val)?;
            return Err(value_error(msg));
        }
    }

    let bufsize = interp.get_attr(self_val, "_bufsize")?;
    let encoding = interp.get_attr(self_val, "_encoding")?;
    let errors = interp.get_attr(self_val, "_errors")?;

    match try_except(interp, "OSError", |interp| {
        call(
            interp,
            Value::builtin_function("open"),
            &[string.clone(), mode_val, bufsize, encoding, errors],
        )
    })? {
        Ok(file) => Ok(file),
        Err(err) => {
            let exc = interp.materialize_pyerror(err)?;
            let tpl = gettext(interp, "can't open '%(filename)s': %(error)s")?;
            let msg = format_mapping(
                interp,
                &tpl,
                dict_from_pairs(&[("filename", string), ("error", exc)]),
            )?;
            Err(raise_argument_type_error(interp, &msg))
        }
    }
}

pub(super) fn file_type_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let mode = interp.get_attr(self_val, "_mode")?;
    let bufsize = interp.get_attr(self_val, "_bufsize")?;
    let encoding = interp.get_attr(self_val, "_encoding")?;
    let errors = interp.get_attr(self_val, "_errors")?;

    let mut parts = Vec::new();
    for arg in [mode, bufsize] {
        if !compare(interp, &arg, BinaryOp::Eq, &Value::int(-1))? {
            parts.push(repr_of(interp, &arg)?);
        }
    }
    for (kw, arg) in [("encoding", encoding), ("errors", errors)] {
        if !arg.is_none() {
            let r = repr_of(interp, &arg)?;
            parts.push(format!("{kw}={r}"));
        }
    }

    let cls_name = class_name_of(interp, self_val)?;
    Ok(Value::string(format!("{cls_name}({})", parts.join(", "))))
}

// ---------------------------------------------------------------------------
// Namespace
// ---------------------------------------------------------------------------

pub(super) fn namespace_init(
    interp: &mut Interpreter,
    self_val: &Value,
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    for (name, val) in kwargs {
        interp.assign_attr(self_val.clone(), &name, val)?;
    }
    Ok(Value::none())
}

pub(super) fn namespace_eq(
    interp: &mut Interpreter,
    self_val: &Value,
    other: Value,
) -> Result<Value> {
    let ns_cls = with_state(|s| Value::py_class(Rc::clone(&s.namespace_class)))?;
    if !isinstance(interp, &other, &ns_cls)? {
        return Ok(Value::not_implemented());
    }
    let self_vars = call(
        interp,
        Value::builtin_function("vars"),
        std::slice::from_ref(self_val),
    )?;
    let other_vars = call(interp, Value::builtin_function("vars"), &[other])?;
    interp.eval_binary(self_vars, BinaryOp::Eq, other_vars)
}

pub(super) fn namespace_contains(
    interp: &mut Interpreter,
    self_val: &Value,
    key: Value,
) -> Result<Value> {
    let d = interp.get_attr(self_val, "__dict__")?;
    interp.eval_binary(key, BinaryOp::In, d)
}
