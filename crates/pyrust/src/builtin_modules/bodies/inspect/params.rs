//! `_ParameterKind.__str__`, `Parameter`, `BoundArguments` and `Signature`
//! (PEP 362).
//!
//! The three classes have CPython's `__slots__`; every attribute is read
//! and written through the instance (`self._name`, `param.kind`,
//! `self.parameters`, ...), and the classes the source looks up at call
//! time (`Parameter` for `isinstance`, `cls._parameter_cls`,
//! `self._bound_arguments_cls`, `type(self)` in `replace`) are looked up
//! the same way, so subclasses behave as in CPython.

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, instantiate_exception, lookup_exc_class};
use crate::value::Value;

use super::callargs::{
    KEYWORD_ONLY, POSITIONAL_ONLY, POSITIONAL_OR_KEYWORD, VAR_KEYWORD, VAR_POSITIONAL, kind_index,
};
use super::support::{
    call, call_builtin, call_kw, call_method, collect, contains, empty, eq_value, generation,
    getitem, global, global_attr, is, isinstance, new_dict, raise_from_none, raise_in_except,
    repr_of, set_attr, setitem, str_of, text_of, truthy, try_except, type_error, type_name,
    type_of, value_error, void,
};

/// `_ParameterKind.<member>.description`, by value.
pub(super) const DESCRIPTIONS: [&str; 5] = [
    "positional-only",
    "positional or keyword",
    "variadic positional",
    "keyword-only",
    "variadic keyword",
];

/// The `_ParameterKind` member with value `index`.
fn kind_member(index: usize) -> Result<Value> {
    Ok(generation()?.kinds[index].clone())
}

/// `kind.description`.
fn kind_description(interp: &mut Interpreter, kind: &Value) -> Result<String> {
    if let Some(index) = generation()?.kinds.iter().position(|k| is(k, kind)) {
        return Ok(DESCRIPTIONS[index].to_string());
    }
    let description = interp.get_attr(kind, "description")?;
    str_of(interp, &description)
}

/// The `_ParameterKind` index of `param.kind`.
fn param_kind(interp: &mut Interpreter, param: &Value) -> Result<(Value, Option<usize>)> {
    let kind = interp.get_attr(param, "kind")?;
    let index = kind_index(interp, &kind)?;
    Ok((kind, index))
}

/// The truth of `a == b` (`and` chains keep the falsy object).
fn eq_object(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<(Value, bool)> {
    let result = eq_value(interp, a, b)?;
    let truth = truthy(interp, &result)?;
    Ok((result, truth))
}

/// `'{}'.format(value)`.
fn format_text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let formatted = call_builtin(interp, "format", std::slice::from_ref(value))?;
    str_of(interp, &formatted)
}

/// `TypeError(msg)` raised inside the `except` clause that caught a
/// `StopIteration`, `from None`.
fn type_error_from_none_in_stop(interp: &mut Interpreter, msg: String) -> PyError {
    let context = PyError::named("StopIteration", String::new());
    raise_from_none(interp, type_error(msg), Some(context))
}

/// `KeyError(key)`.
fn key_error(key: &Value) -> PyError {
    match lookup_exc_class("KeyError") {
        Some(class) => PyError::raised(instantiate_exception(class, vec![key.clone()])),
        None => PyError::named("KeyError", String::new()),
    }
}

// ---------------------------------------------------------------------------
// _ParameterKind
// ---------------------------------------------------------------------------

/// `_ParameterKind.__str__(self)`: `self.name`.
pub(super) fn kind_str(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    interp.get_attr(this, "name")
}

// ---------------------------------------------------------------------------
// Parameter
// ---------------------------------------------------------------------------

const KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

/// `keyword.iskeyword(name)` through the module global.
fn iskeyword(interp: &mut Interpreter, name: &Value) -> Result<bool> {
    if let Ok(iskeyword) = global("iskeyword") {
        let result = call(interp, iskeyword, std::slice::from_ref(name))?;
        return truthy(interp, &result);
    }
    Ok(name.as_str().is_some_and(|name| KEYWORDS.contains(&name)))
}

/// `_ParameterKind(kind)`, with the source's `ValueError`.
fn coerce_kind(interp: &mut Interpreter, kind: &Value) -> Result<(Value, usize)> {
    if let Some(index) = generation()?.kinds.iter().position(|k| is(k, kind)) {
        return Ok((kind.clone(), index));
    }
    let enum_class = global("_ParameterKind")?;
    match try_except(interp, "ValueError", |interp| {
        call(interp, enum_class, std::slice::from_ref(kind))
    })? {
        Ok(member) => {
            let index = kind_index(interp, &member)?.unwrap_or(POSITIONAL_OR_KEYWORD);
            Ok((member, index))
        }
        Err(err) => {
            let shown = repr_of(interp, kind)?;
            let error = value_error(format!("value {shown} is not a valid Parameter.kind"));
            Err(raise_in_except(interp, error, err))
        }
    }
}

/// `Parameter.__init__(self, name, kind, *, default=_empty,
/// annotation=_empty)`.
pub(super) fn parameter_init(
    interp: &mut Interpreter,
    this: &Value,
    name: Value,
    kind: &Value,
    default: Value,
    annotation: Value,
) -> Result<()> {
    let (kind, mut index) = coerce_kind(interp, kind)?;
    set_attr(interp, this, "_kind", kind.clone())?;
    let empty = empty()?;
    if !is(&default, &empty) && matches!(index, VAR_POSITIONAL | VAR_KEYWORD) {
        let description = kind_description(interp, &kind)?;
        return Err(value_error(format!(
            "{description} parameters cannot have default values"
        )));
    }
    set_attr(interp, this, "_default", default)?;
    set_attr(interp, this, "_annotation", annotation)?;

    if is(&name, &empty) {
        return Err(value_error("name is a required attribute for Parameter"));
    }
    let Some(text) = text_of(&name).filter(|_| isinstance_str(interp, &name)) else {
        return Err(type_error(format!(
            "name must be a str, not a {}",
            type_name(&name)
        )));
    };

    let mut name = name;
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return Err(PyError::named(
            "IndexError",
            "string index out of range".to_string(),
        ));
    };
    let rest: String = chars.collect();
    if first == '.' && !rest.is_empty() && rest.chars().all(is_py_digit) {
        // These are implicit arguments generated by comprehensions. In
        // order to provide a friendlier interface to users, we recast
        // their name as "implicitN" and treat them as positional-only.
        // See issue 19611.
        if index != POSITIONAL_OR_KEYWORD {
            let description = kind_description(interp, &kind)?;
            return Err(value_error(format!(
                "implicit arguments must be passed as positional or keyword arguments, not {description}"
            )));
        }
        index = POSITIONAL_ONLY;
        set_attr(interp, this, "_kind", kind_member(POSITIONAL_ONLY)?)?;
        name = Value::string(format!("implicit{rest}"));
    }

    // It's possible for C functions to have a positional-only parameter
    // where the name is a keyword, so for compatibility we'll allow it.
    let is_keyword = index != POSITIONAL_ONLY && iskeyword(interp, &name)?;
    let identifier = match name.as_str() {
        Some(text) => pyrust_builtins::string::is_python_identifier(text),
        None => {
            let result = call_method(interp, &name, "isidentifier", &[])?;
            truthy(interp, &result)?
        }
    };
    if is_keyword || !identifier {
        let shown = repr_of(interp, &name)?;
        return Err(value_error(format!(
            "{shown} is not a valid parameter name"
        )));
    }
    set_attr(interp, this, "_name", name)
}

/// `isinstance(name, str)` (a `str` subclass instance included).
fn isinstance_str(interp: &mut Interpreter, name: &Value) -> bool {
    name.as_str().is_some()
        || super::support::isinstance_builtin(interp, name, "str").unwrap_or(false)
}

/// `str.isdigit()` of one character.
fn is_py_digit(c: char) -> bool {
    c.is_ascii_digit() || (!c.is_ascii() && pyrust_builtins::string::is_python_digit(c))
}

/// `Parameter.__reduce__(self)`.
pub(super) fn parameter_reduce(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let name = interp.get_attr(this, "_name")?;
    let kind = interp.get_attr(this, "_kind")?;
    let default = interp.get_attr(this, "_default")?;
    let annotation = interp.get_attr(this, "_annotation")?;
    let state = new_dict();
    setitem(interp, &state, Value::string("_default"), default)?;
    setitem(interp, &state, Value::string("_annotation"), annotation)?;
    Ok(Value::tuple(vec![
        type_of(this),
        Value::tuple(vec![name, kind]),
        state,
    ]))
}

/// `Parameter.__setstate__(self, state)`.
pub(super) fn parameter_setstate(
    interp: &mut Interpreter,
    this: &Value,
    state: &Value,
) -> Result<()> {
    let default = getitem(interp, state, Value::string("_default"))?;
    set_attr(interp, this, "_default", default)?;
    let annotation = getitem(interp, state, Value::string("_annotation"))?;
    set_attr(interp, this, "_annotation", annotation)
}

/// `Parameter.replace(self, *, name=_void, kind=_void, annotation=_void,
/// default=_void)`.
pub(super) fn parameter_replace(
    interp: &mut Interpreter,
    this: &Value,
    name: Option<Value>,
    kind: Option<Value>,
    annotation: Option<Value>,
    default: Option<Value>,
) -> Result<Value> {
    let void = void()?;
    let pick = |interp: &mut Interpreter, given: Option<Value>, slot: &str| -> Result<Value> {
        match given {
            Some(value) if !is(&value, &void) => Ok(value),
            _ => interp.get_attr(this, slot),
        }
    };
    let name = pick(interp, name, "_name")?;
    let kind = pick(interp, kind, "_kind")?;
    let annotation = pick(interp, annotation, "_annotation")?;
    let default = pick(interp, default, "_default")?;
    call_kw(
        interp,
        type_of(this),
        &[name, kind],
        &[("default", default), ("annotation", annotation)],
    )
}

/// `Parameter.__str__(self)`.
pub(super) fn parameter_str(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let (_, kind) = param_kind(interp, this)?;
    let name = interp.get_attr(this, "_name")?;
    let mut formatted = format_text(interp, &name)?;
    let empty = empty()?;

    // Add annotation and default value
    let annotation = interp.get_attr(this, "_annotation")?;
    if !is(&annotation, &empty) {
        let formatannotation = global("formatannotation")?;
        let anno = call(interp, formatannotation, std::slice::from_ref(&annotation))?;
        formatted = format!("{formatted}: {}", format_text(interp, &anno)?);
    }

    let default = interp.get_attr(this, "_default")?;
    if !is(&default, &empty) {
        let shown = repr_of(interp, &default)?;
        if !is(&annotation, &empty) {
            formatted = format!("{formatted} = {shown}");
        } else {
            formatted = format!("{formatted}={shown}");
        }
    }

    match kind {
        Some(VAR_POSITIONAL) => formatted = format!("*{formatted}"),
        Some(VAR_KEYWORD) => formatted = format!("**{formatted}"),
        _ => {}
    }
    Ok(Value::string(formatted))
}

/// `self.__class__.__name__`.
fn class_name(interp: &mut Interpreter, this: &Value) -> Result<String> {
    let class = interp.get_attr(this, "__class__")?;
    let name = interp.get_attr(&class, "__name__")?;
    format_text(interp, &name)
}

/// `Parameter.__repr__(self)`.
pub(super) fn parameter_repr(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let name = class_name(interp, this)?;
    let text = format_text(interp, this)?;
    Ok(Value::string(format!("<{name} \"{text}\">")))
}

/// `Parameter.__hash__(self)`.
pub(super) fn parameter_hash(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let mut items = Vec::with_capacity(4);
    for slot in ["_name", "_kind", "_annotation", "_default"] {
        items.push(interp.get_attr(this, slot)?);
    }
    call_builtin(interp, "hash", &[Value::tuple(items)])
}

/// `Parameter.__eq__(self, other)`.
pub(super) fn parameter_eq(interp: &mut Interpreter, this: &Value, other: &Value) -> Result<Value> {
    if is(this, other) {
        return Ok(Value::bool_(true));
    }
    let parameter = global("Parameter")?;
    if !isinstance(interp, other, &parameter)? {
        return Ok(Value::not_implemented());
    }
    let mut last = Value::bool_(true);
    for slot in ["_name", "_kind", "_default", "_annotation"] {
        let mine = interp.get_attr(this, slot)?;
        let theirs = interp.get_attr(other, slot)?;
        let (result, truth) = eq_object(interp, &mine, &theirs)?;
        if !truth {
            return Ok(result);
        }
        last = result;
    }
    Ok(last)
}

// ---------------------------------------------------------------------------
// BoundArguments
// ---------------------------------------------------------------------------

/// `list(self._signature.parameters.items())` as `(name, param)` pairs.
fn signature_items(interp: &mut Interpreter, signature: &Value) -> Result<Vec<(Value, Value)>> {
    let parameters = interp.get_attr(signature, "parameters")?;
    let items = call_method(interp, &parameters, "items", &[])?;
    let mut pairs = Vec::new();
    for item in collect(interp, &items)? {
        let pair = collect(interp, &item)?;
        let [name, param] = <[Value; 2]>::try_from(pair)
            .map_err(|_| PyError::runtime("inspect: bad parameters item".into()))?;
        pairs.push((name, param));
    }
    Ok(pairs)
}

/// `self.arguments[name]`, `None` on `KeyError`.
fn argument(interp: &mut Interpreter, arguments: &Value, name: &Value) -> Result<Option<Value>> {
    match try_except(interp, "KeyError", |interp| {
        getitem(interp, arguments, name.clone())
    })? {
        Ok(value) => Ok(Some(value)),
        Err(_) => Ok(None),
    }
}

/// `BoundArguments.args`.
pub(super) fn bound_args(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let mut args = Vec::new();
    let signature = interp.get_attr(this, "_signature")?;
    for (param_name, param) in signature_items(interp, &signature)? {
        let (_, kind) = param_kind(interp, &param)?;
        if matches!(kind, Some(VAR_KEYWORD | KEYWORD_ONLY)) {
            break;
        }
        let arguments = interp.get_attr(this, "arguments")?;
        let Some(arg) = argument(interp, &arguments, &param_name)? else {
            // We're done here. Other arguments
            // will be mapped in 'BoundArguments.kwargs'
            break;
        };
        if kind == Some(VAR_POSITIONAL) {
            // *args
            args.extend(collect(interp, &arg)?);
        } else {
            // plain argument
            args.push(arg);
        }
    }
    Ok(Value::tuple(args))
}

/// `BoundArguments.kwargs`.
pub(super) fn bound_kwargs(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let kwargs = new_dict();
    let mut kwargs_started = false;
    let signature = interp.get_attr(this, "_signature")?;
    for (param_name, param) in signature_items(interp, &signature)? {
        let (_, kind) = param_kind(interp, &param)?;
        if !kwargs_started {
            if matches!(kind, Some(VAR_KEYWORD | KEYWORD_ONLY)) {
                kwargs_started = true;
            } else {
                let arguments = interp.get_attr(this, "arguments")?;
                if !contains(interp, &arguments, &param_name)? {
                    kwargs_started = true;
                    continue;
                }
            }
        }
        if !kwargs_started {
            continue;
        }
        let arguments = interp.get_attr(this, "arguments")?;
        if let Some(arg) = argument(interp, &arguments, &param_name)? {
            if kind == Some(VAR_KEYWORD) {
                // **kwargs
                call_method(interp, &kwargs, "update", &[arg])?;
            } else {
                // plain keyword argument
                setitem(interp, &kwargs, param_name, arg)?;
            }
        }
    }
    Ok(kwargs)
}

/// `BoundArguments.apply_defaults(self)`.
pub(super) fn bound_apply_defaults(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let arguments = interp.get_attr(this, "arguments")?;
    let mut new_arguments = Vec::new();
    let empty = empty()?;
    let signature = interp.get_attr(this, "_signature")?;
    for (name, param) in signature_items(interp, &signature)? {
        if let Some(value) = argument(interp, &arguments, &name)? {
            new_arguments.push(Value::tuple(vec![name, value]));
            continue;
        }
        let default = interp.get_attr(&param, "default")?;
        let (_, kind) = param_kind(interp, &param)?;
        let value = if !is(&default, &empty) {
            default
        } else if kind == Some(VAR_POSITIONAL) {
            Value::tuple(Vec::new())
        } else if kind == Some(VAR_KEYWORD) {
            new_dict()
        } else {
            // This BoundArguments was likely produced by
            // Signature.bind_partial().
            continue;
        };
        new_arguments.push(Value::tuple(vec![name, value]));
    }
    let arguments = call_builtin(interp, "dict", &[Value::list(new_arguments)])?;
    set_attr(interp, this, "arguments", arguments)
}

/// `BoundArguments.__eq__(self, other)`.
pub(super) fn bound_eq(interp: &mut Interpreter, this: &Value, other: &Value) -> Result<Value> {
    if is(this, other) {
        return Ok(Value::bool_(true));
    }
    let bound_arguments = global("BoundArguments")?;
    if !isinstance(interp, other, &bound_arguments)? {
        return Ok(Value::not_implemented());
    }
    let mine = interp.get_attr(this, "signature")?;
    let theirs = interp.get_attr(other, "signature")?;
    let (result, truth) = eq_object(interp, &mine, &theirs)?;
    if !truth {
        return Ok(result);
    }
    let mine = interp.get_attr(this, "arguments")?;
    let theirs = interp.get_attr(other, "arguments")?;
    eq_value(interp, &mine, &theirs)
}

/// `BoundArguments.__setstate__(self, state)`.
pub(super) fn bound_setstate(interp: &mut Interpreter, this: &Value, state: &Value) -> Result<()> {
    let signature = getitem(interp, state, Value::string("_signature"))?;
    set_attr(interp, this, "_signature", signature)?;
    let arguments = getitem(interp, state, Value::string("arguments"))?;
    set_attr(interp, this, "arguments", arguments)
}

/// `BoundArguments.__getstate__(self)`.
pub(super) fn bound_getstate(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let state = new_dict();
    let signature = interp.get_attr(this, "_signature")?;
    setitem(interp, &state, Value::string("_signature"), signature)?;
    let arguments = interp.get_attr(this, "arguments")?;
    setitem(interp, &state, Value::string("arguments"), arguments)?;
    Ok(state)
}

/// `BoundArguments.__repr__(self)`.
pub(super) fn bound_repr(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let mut args = Vec::new();
    let arguments = interp.get_attr(this, "arguments")?;
    let items = call_method(interp, &arguments, "items", &[])?;
    for item in collect(interp, &items)? {
        let pair = collect(interp, &item)?;
        let arg = format_text(interp, &pair[0])?;
        let value = repr_of(interp, &pair[1])?;
        args.push(format!("{arg}={value}"));
    }
    let name = class_name(interp, this)?;
    Ok(Value::string(format!("<{name} ({})>", args.join(", "))))
}

// ---------------------------------------------------------------------------
// Signature
// ---------------------------------------------------------------------------

/// `Signature.__init__(self, parameters=None, *, return_annotation=_empty,
/// __validate_parameters__=True)`.
pub(super) fn signature_init(
    interp: &mut Interpreter,
    this: &Value,
    parameters: &Value,
    return_annotation: Value,
    validate: bool,
) -> Result<()> {
    let ordered_dict = global("OrderedDict")?;
    let params = call(interp, ordered_dict, &[])?;
    if !parameters.is_none() {
        let empty = empty()?;
        if validate {
            let mut top_kind: (Value, usize) = (kind_member(POSITIONAL_ONLY)?, POSITIONAL_ONLY);
            let mut seen_default = false;
            for param in collect(interp, parameters)? {
                let kind = interp.get_attr(&param, "kind")?;
                let name = interp.get_attr(&param, "name")?;
                let index = kind_index(interp, &kind)?;

                let (lower, higher) = match index {
                    Some(index) => (index < top_kind.1, index > top_kind.1),
                    None => {
                        let lt =
                            interp.eval_binary(kind.clone(), BinaryOp::Lt, top_kind.0.clone())?;
                        let lt = truthy(interp, &lt)?;
                        let gt = if lt {
                            false
                        } else {
                            let gt = interp.eval_binary(
                                kind.clone(),
                                BinaryOp::Gt,
                                top_kind.0.clone(),
                            )?;
                            truthy(interp, &gt)?
                        };
                        (lt, gt)
                    }
                };
                if lower {
                    let top = kind_description(interp, &top_kind.0)?;
                    let this_kind = kind_description(interp, &kind)?;
                    return Err(value_error(format!(
                        "wrong parameter order: {top} parameter before {this_kind} parameter"
                    )));
                } else if higher {
                    top_kind = (kind.clone(), index.unwrap_or(top_kind.1));
                }

                if matches!(index, Some(POSITIONAL_ONLY | POSITIONAL_OR_KEYWORD)) {
                    let default = interp.get_attr(&param, "default")?;
                    if is(&default, &empty) {
                        if seen_default {
                            // No default for this parameter, but the
                            // previous parameter of had a default
                            return Err(value_error(
                                "non-default argument follows default argument",
                            ));
                        }
                    } else {
                        // There is a default for this parameter.
                        seen_default = true;
                    }
                }

                if contains(interp, &params, &name)? {
                    let shown = repr_of(interp, &name)?;
                    return Err(value_error(format!("duplicate parameter name: {shown}")));
                }
                setitem(interp, &params, name, param)?;
            }
        } else {
            for param in collect(interp, parameters)? {
                let name = interp.get_attr(&param, "name")?;
                setitem(interp, &params, name, param)?;
            }
        }
    }
    let mapping_proxy = global_attr(interp, "types", "MappingProxyType")?;
    let proxy = call(interp, mapping_proxy, &[params])?;
    set_attr(interp, this, "_parameters", proxy)?;
    set_attr(interp, this, "_return_annotation", return_annotation)
}

/// `Signature.replace(self, *, parameters=_void, return_annotation=_void)`.
pub(super) fn signature_replace(
    interp: &mut Interpreter,
    this: &Value,
    parameters: Option<Value>,
    return_annotation: Option<Value>,
) -> Result<Value> {
    let void = void()?;
    let parameters = match parameters {
        Some(value) if !is(&value, &void) => value,
        _ => {
            let params = interp.get_attr(this, "parameters")?;
            call_method(interp, &params, "values", &[])?
        }
    };
    let return_annotation = match return_annotation {
        Some(value) if !is(&value, &void) => value,
        _ => interp.get_attr(this, "_return_annotation")?,
    };
    call_kw(
        interp,
        type_of(this),
        &[parameters],
        &[("return_annotation", return_annotation)],
    )
}

/// `Signature._hash_basis(self)`.
pub(super) fn signature_hash_basis(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let parameters = interp.get_attr(this, "parameters")?;
    let values = call_method(interp, &parameters, "values", &[])?;
    let values = collect(interp, &values)?;
    let mut params = Vec::new();
    for param in &values {
        let (_, kind) = param_kind(interp, param)?;
        if kind != Some(KEYWORD_ONLY) {
            params.push(param.clone());
        }
    }
    let kwo_params = new_dict();
    for param in &values {
        let (_, kind) = param_kind(interp, param)?;
        if kind == Some(KEYWORD_ONLY) {
            let name = interp.get_attr(param, "name")?;
            setitem(interp, &kwo_params, name, param.clone())?;
        }
    }
    let return_annotation = interp.get_attr(this, "return_annotation")?;
    Ok(Value::tuple(vec![
        Value::tuple(params),
        kwo_params,
        return_annotation,
    ]))
}

/// `Signature.__hash__(self)`.
pub(super) fn signature_hash(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let basis = call_method(interp, this, "_hash_basis", &[])?;
    let parts = crate::builtin_modules::traceback::support::unpack(interp, &basis, 3)?;
    let kwo_values = call_method(interp, &parts[1], "values", &[])?;
    let kwo_params = call_builtin(interp, "frozenset", &[kwo_values])?;
    call_builtin(
        interp,
        "hash",
        &[Value::tuple(vec![
            parts[0].clone(),
            kwo_params,
            parts[2].clone(),
        ])],
    )
}

/// `Signature.__eq__(self, other)`.
pub(super) fn signature_eq(interp: &mut Interpreter, this: &Value, other: &Value) -> Result<Value> {
    if is(this, other) {
        return Ok(Value::bool_(true));
    }
    let signature = global("Signature")?;
    if !isinstance(interp, other, &signature)? {
        return Ok(Value::not_implemented());
    }
    let mine = call_method(interp, this, "_hash_basis", &[])?;
    let theirs = call_method(interp, other, "_hash_basis", &[])?;
    eq_value(interp, &mine, &theirs)
}

/// One parameter as `_bind` reads it.
struct BindParam {
    value: Value,
    name: Value,
    kind: Option<usize>,
}

fn bind_param(interp: &mut Interpreter, param: Value) -> Result<BindParam> {
    let (_, kind) = param_kind(interp, &param)?;
    let name = interp.get_attr(&param, "name")?;
    Ok(BindParam {
        value: param,
        name,
        kind,
    })
}

/// `Signature._bind(self, args, kwargs, *, partial=False)`.
pub(super) fn signature_bind(
    interp: &mut Interpreter,
    this: &Value,
    args: &Value,
    kwargs: &Value,
    partial: bool,
) -> Result<Value> {
    let arguments = new_dict();
    let empty = empty()?;

    let parameters = interp.get_attr(this, "parameters")?;
    let values = call_method(interp, &parameters, "values", &[])?;
    let parameters = collect(interp, &values)?;
    let mut parameters = parameters.into_iter();
    let mut parameters_ex: Option<BindParam> = None;
    let arg_vals = collect(interp, args)?;
    let mut arg_vals = arg_vals.into_iter();

    loop {
        // Let's iterate through the positional arguments and corresponding
        // parameters
        match arg_vals.next() {
            None => {
                // No more positional arguments
                let Some(param) = parameters.next() else {
                    // No more parameters. That's it. Just need to check that
                    // we have no `kwargs` after this while loop
                    break;
                };
                let param = bind_param(interp, param)?;
                if param.kind == Some(VAR_POSITIONAL) {
                    // That's OK, just empty *args.  Let's start parsing
                    // kwargs
                    break;
                } else if contains(interp, kwargs, &param.name)? {
                    if param.kind == Some(POSITIONAL_ONLY) {
                        let shown = repr_of(interp, &param.name)?;
                        return Err(type_error_from_none_in_stop(
                            interp,
                            format!(
                                "{shown} parameter is positional only, but was passed as a keyword"
                            ),
                        ));
                    }
                    parameters_ex = Some(param);
                    break;
                } else {
                    let default = interp.get_attr(&param.value, "default")?;
                    if param.kind == Some(VAR_KEYWORD) || !is(&default, &empty) {
                        // That's fine too - we have a default value for this
                        // parameter.  So, lets start parsing `kwargs`, starting
                        // with the current parameter
                        parameters_ex = Some(param);
                        break;
                    }
                    // No default, not VAR_KEYWORD, not VAR_POSITIONAL,
                    // not in `kwargs`
                    if partial {
                        parameters_ex = Some(param);
                        break;
                    }
                    let argtype = if param.kind == Some(KEYWORD_ONLY) {
                        " keyword-only"
                    } else {
                        ""
                    };
                    let shown = repr_of(interp, &param.name)?;
                    return Err(type_error_from_none_in_stop(
                        interp,
                        format!("missing a required{argtype} argument: {shown}"),
                    ));
                }
            }
            Some(arg_val) => {
                // We have a positional argument to process
                let Some(param) = parameters.next() else {
                    return Err(type_error_from_none_in_stop(
                        interp,
                        "too many positional arguments".to_string(),
                    ));
                };
                let param = bind_param(interp, param)?;
                if matches!(param.kind, Some(VAR_KEYWORD | KEYWORD_ONLY)) {
                    // Looks like we have no parameter for this positional
                    // argument
                    return Err(raise_from_none(
                        interp,
                        type_error("too many positional arguments"),
                        None,
                    ));
                }

                if param.kind == Some(VAR_POSITIONAL) {
                    // We have an '*args'-like argument, let's fill it with
                    // all positional arguments we have left and move on to
                    // the next phase
                    let mut values = vec![arg_val];
                    values.extend(arg_vals.by_ref());
                    setitem(interp, &arguments, param.name, Value::tuple(values))?;
                    break;
                }

                if param.kind != Some(POSITIONAL_ONLY) && contains(interp, kwargs, &param.name)? {
                    let shown = repr_of(interp, &param.name)?;
                    return Err(raise_from_none(
                        interp,
                        type_error(format!("multiple values for argument {shown}")),
                        None,
                    ));
                }

                setitem(interp, &arguments, param.name, arg_val)?;
            }
        }
    }

    // Now, we iterate through the remaining parameters to process
    // keyword arguments
    let mut kwargs_param: Option<Value> = None;
    let rest: Vec<BindParam> = {
        let mut rest = Vec::new();
        if let Some(param) = parameters_ex {
            rest.push(param);
        }
        for param in parameters {
            rest.push(bind_param(interp, param)?);
        }
        rest
    };
    for param in rest {
        if param.kind == Some(VAR_KEYWORD) {
            // Memorize that we have a '**kwargs'-like parameter
            kwargs_param = Some(param.value);
            continue;
        }

        if param.kind == Some(VAR_POSITIONAL) {
            // Named arguments don't refer to '*args'-like parameters.
            // We only arrive here if the positional arguments ended
            // before reaching the last parameter before *args.
            continue;
        }

        let param_name = param.name.clone();
        let popped = try_except(interp, "KeyError", |interp| {
            call_method(interp, kwargs, "pop", std::slice::from_ref(&param_name))
        })?;
        match popped {
            Err(_) => {
                // We have no value for this parameter.  It's fine though,
                // if it has a default value, or it is an '*args'-like
                // parameter, left alone by the processing of positional
                // arguments.
                let default = interp.get_attr(&param.value, "default")?;
                if !partial && param.kind != Some(VAR_POSITIONAL) && is(&default, &empty) {
                    let shown = repr_of(interp, &param_name)?;
                    return Err(raise_from_none(
                        interp,
                        type_error(format!("missing a required argument: {shown}")),
                        Some(key_error(&param_name)),
                    ));
                }
            }
            Ok(arg_val) => {
                if param.kind == Some(POSITIONAL_ONLY) {
                    // This should never happen in case of a properly built
                    // Signature object (but let's have this check here
                    // to ensure correct behaviour just in case)
                    let shown = repr_of(interp, &param.name)?;
                    return Err(type_error(format!(
                        "{shown} parameter is positional only, but was passed as a keyword"
                    )));
                }
                setitem(interp, &arguments, param_name, arg_val)?;
            }
        }
    }

    if truthy(interp, kwargs)? {
        match kwargs_param {
            Some(kwargs_param) => {
                // Process our '**kwargs'-like parameter
                let name = interp.get_attr(&kwargs_param, "name")?;
                setitem(interp, &arguments, name, kwargs.clone())?;
            }
            None => {
                let iter = call_builtin(interp, "iter", std::slice::from_ref(kwargs))?;
                let next = call_builtin(interp, "next", &[iter])?;
                let shown = repr_of(interp, &next)?;
                return Err(type_error(format!(
                    "got an unexpected keyword argument {shown}"
                )));
            }
        }
    }

    let bound_arguments_cls = interp.get_attr(this, "_bound_arguments_cls")?;
    call(interp, bound_arguments_cls, &[this.clone(), arguments])
}

/// `Signature.__reduce__(self)`.
pub(super) fn signature_reduce(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let parameters = interp.get_attr(this, "_parameters")?;
    let values = call_method(interp, &parameters, "values", &[])?;
    let values = collect(interp, &values)?;
    let state = new_dict();
    let return_annotation = interp.get_attr(this, "_return_annotation")?;
    setitem(
        interp,
        &state,
        Value::string("_return_annotation"),
        return_annotation,
    )?;
    Ok(Value::tuple(vec![
        type_of(this),
        Value::tuple(vec![Value::tuple(values)]),
        state,
    ]))
}

/// `Signature.__setstate__(self, state)`.
pub(super) fn signature_setstate(
    interp: &mut Interpreter,
    this: &Value,
    state: &Value,
) -> Result<()> {
    let return_annotation = getitem(interp, state, Value::string("_return_annotation"))?;
    set_attr(interp, this, "_return_annotation", return_annotation)
}

/// `Signature.__repr__(self)`.
pub(super) fn signature_repr(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let name = class_name(interp, this)?;
    let text = format_text(interp, this)?;
    Ok(Value::string(format!("<{name} {text}>")))
}

/// `Signature.__str__(self)`.
pub(super) fn signature_str(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let mut result: Vec<String> = Vec::new();
    let mut render_pos_only_separator = false;
    let mut render_kw_only_separator = true;
    let parameters = interp.get_attr(this, "parameters")?;
    let values = call_method(interp, &parameters, "values", &[])?;
    for param in collect(interp, &values)? {
        let formatted = str_of(interp, &param)?;
        let (_, kind) = param_kind(interp, &param)?;

        if kind == Some(POSITIONAL_ONLY) {
            render_pos_only_separator = true;
        } else if render_pos_only_separator {
            // It's not a positional-only parameter, and the flag
            // is set to 'True' (there were pos-only params before.)
            result.push("/".to_string());
            render_pos_only_separator = false;
        }

        if kind == Some(VAR_POSITIONAL) {
            // OK, we have an '*args'-like parameter, so we won't need
            // a '*' to separate keyword-only arguments
            render_kw_only_separator = false;
        } else if kind == Some(KEYWORD_ONLY) && render_kw_only_separator {
            // We have a keyword-only parameter to render and we haven't
            // rendered an '*args'-like parameter before, so add a '*'
            // separator to the parameters list ("foo(arg1, *, arg2)" case)
            result.push("*".to_string());
            // This condition should be only triggered once, so
            // reset the flag
            render_kw_only_separator = false;
        }

        result.push(formatted);
    }

    if render_pos_only_separator {
        // There were only positional-only parameters, hence the
        // flag was not reset to 'False'
        result.push("/".to_string());
    }

    let mut rendered = format!("({})", result.join(", "));

    let return_annotation = interp.get_attr(this, "return_annotation")?;
    if !is(&return_annotation, &empty()?) {
        let formatannotation = global("formatannotation")?;
        let anno = call(interp, formatannotation, &[return_annotation])?;
        rendered.push_str(&format!(" -> {}", format_text(interp, &anno)?));
    }
    Ok(Value::string(rendered))
}
