//! Type-parameter substitution for `types.GenericAlias` subscription
//! (`list[S][int]`, `typing.List[S][int]`, `Callable[[S], T][int, str]`).
//!
//! This follows CPython 3.12's `_Py_subs_parameters` (`Objects/genericaliasobject.c`)
//! together with the `__typing_prepare_subst__` / `__typing_subst__` hooks of
//! `TypeVar`, `ParamSpec` and `TypeVarTuple` (`typing._typevar_subst`,
//! `_paramspec_prepare_subst`, `_typevartuple_prepare_subst`, ...).

use crate::error::Result;
use crate::interpreter::{
    Interpreter, is_paramspec_class, is_typevar_class, is_typevartuple_class, render_value_repr,
};
use crate::value::{Value, ValueKind};

use super::generation::{self, NativeClass};
use super::support::{getattr_opt, tuple_items, type_error};
use super::{forms, hints, special_aliases};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParamKind {
    TypeVar,
    ParamSpec,
    TypeVarTuple,
}

fn param_kind(value: &Value) -> Option<ParamKind> {
    let ValueKind::PyInstance(instance) = value.kind() else {
        return None;
    };
    let class = std::rc::Rc::clone(&instance.borrow().class);
    if is_typevar_class(&class) {
        Some(ParamKind::TypeVar)
    } else if is_paramspec_class(&class) {
        Some(ParamKind::ParamSpec)
    } else if is_typevartuple_class(&class) {
        Some(ParamKind::TypeVarTuple)
    } else {
        None
    }
}

fn index_of(values: &[Value], needle: &Value) -> Option<usize> {
    values.iter().position(|value| value == needle)
}

fn is_ellipsis(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::Ellipsis)
}

fn is_unpacked_alias(value: &Value) -> bool {
    generation::is_native_instance(NativeClass::UnpackGenericAlias, value)
}

/// `getattr(arg, '__typing_unpacked_tuple_args__', None)` as a vector.
fn unpacked_tuple_args(value: &Value) -> Option<Vec<Value>> {
    if !is_unpacked_alias(value) {
        return None;
    }
    match forms::unpacked_tuple_args(value).kind() {
        ValueKind::Tuple(items) => Some(items.to_vec()),
        _ => None,
    }
}

/// `_unpack_args(item)`: splice `*tuple[int, str]` into the argument list.
fn unpack_args(item: Value) -> Vec<Value> {
    let raw = match item.kind() {
        ValueKind::Tuple(items) => items.to_vec(),
        _ => vec![item.clone()],
    };
    let mut out = Vec::with_capacity(raw.len());
    for arg in raw {
        if matches!(arg.kind(), ValueKind::PyClass(_)) {
            out.push(arg);
            continue;
        }
        match unpacked_tuple_args(&arg) {
            Some(sub) if !sub.last().is_some_and(is_ellipsis) => out.extend(sub),
            _ => out.push(arg),
        }
    }
    out
}

/// `_paramspec_prepare_subst(self, alias, args)`.
fn paramspec_prepare(
    interp: &mut Interpreter,
    alias: &Value,
    param: &Value,
    params: &[Value],
    mut args: Vec<Value>,
) -> Result<Vec<Value>> {
    let index = index_of(params, param).unwrap_or(0);
    if index >= args.len() {
        let rendered = render_value_repr(interp, alias)?;
        return Err(type_error(format!("Too few arguments for {rendered}")));
    }
    if params.len() == 1 && !hints::is_param_expr(&args[0]) {
        return Ok(vec![Value::tuple(args)]);
    }
    let list_items = match args[index].kind() {
        ValueKind::List(items) => Some(items.to_vec()),
        _ => None,
    };
    if let Some(items) = list_items {
        args[index] = Value::tuple(items);
    }
    Ok(args)
}

/// `_typevartuple_prepare_subst(self, alias, args)`.
fn typevartuple_prepare(
    interp: &mut Interpreter,
    alias: &Value,
    param: &Value,
    params: &[Value],
    args: Vec<Value>,
) -> Result<Vec<Value>> {
    let tvt_index = index_of(params, param).unwrap_or(0);
    if params[tvt_index + 1..]
        .iter()
        .any(|later| param_kind(later) == Some(ParamKind::TypeVarTuple))
    {
        let rendered = render_value_repr(interp, alias)?;
        return Err(type_error(format!(
            "More than one TypeVarTuple parameter in {rendered}"
        )));
    }
    let alen = args.len() as i64;
    let plen = params.len() as i64;
    let tvt_index = tvt_index as i64;
    let mut left = tvt_index;
    let mut right = plen - tvt_index - 1;
    let mut var_tuple_index: Option<i64> = None;
    let mut fillarg: Option<Value> = None;
    for (k, arg) in args.iter().enumerate() {
        if matches!(arg.kind(), ValueKind::PyClass(_)) {
            continue;
        }
        if let Some(sub) = unpacked_tuple_args(arg)
            && sub.len() == 2
            && is_ellipsis(&sub[1])
        {
            if var_tuple_index.is_some() {
                return Err(type_error(
                    "More than one unpacked arbitrary-length tuple argument",
                ));
            }
            var_tuple_index = Some(k as i64);
            fillarg = Some(sub[0].clone());
        }
    }
    if let Some(var) = var_tuple_index {
        left = left.min(var);
        right = right.min(alen - var - 1);
    } else if left + right > alen {
        let rendered = render_value_repr(interp, alias)?;
        return Err(type_error(format!(
            "Too few arguments for {rendered}; actual {alen}, expected at least {}",
            plen - 1
        )));
    }
    let fill = fillarg.unwrap_or_else(Value::none);
    let mut out: Vec<Value> = Vec::new();
    out.extend_from_slice(&args[..left as usize]);
    for _ in 0..(tvt_index - left).max(0) {
        out.push(fill.clone());
    }
    out.push(Value::tuple(
        args[left as usize..(alen - right) as usize].to_vec(),
    ));
    for _ in 0..(plen - right - left - tvt_index - 1).max(0) {
        out.push(fill.clone());
    }
    out.extend_from_slice(&args[(alen - right) as usize..]);
    Ok(out)
}

/// `typing._paramspec_subst(self, arg)`.
fn paramspec_subst(interp: &mut Interpreter, arg: &Value) -> Result<Value> {
    let items = match arg.kind() {
        ValueKind::List(items) => Some(items.to_vec()),
        ValueKind::Tuple(items) => Some(items.to_vec()),
        _ => None,
    };
    if let Some(items) = items {
        let mut checked = Vec::with_capacity(items.len());
        for item in items {
            checked.push(special_aliases::type_check(
                interp,
                item,
                "Expected a type.",
            )?);
        }
        return Ok(Value::tuple(checked));
    }
    if !hints::is_param_expr(arg) {
        let rendered = interp.render_value_as_str(arg)?;
        return Err(type_error(format!(
            "Expected a list of types, an ellipsis, ParamSpec, or Concatenate. Got {rendered}"
        )));
    }
    Ok(arg.clone())
}

/// `typing._typevar_subst(self, arg)`.
fn typevar_subst(interp: &mut Interpreter, arg: &Value) -> Result<Value> {
    let checked = special_aliases::type_check(
        interp,
        arg.clone(),
        "Parameters to generic types must be types.",
    )?;
    if is_unpacked_alias(&checked) {
        let rendered = interp.render_value_as_str(&checked)?;
        return Err(type_error(format!(
            "{rendered} is not valid as type argument"
        )));
    }
    Ok(checked)
}

/// `__typing_subst__` of the type parameter `param`.
fn typing_subst(interp: &mut Interpreter, kind: ParamKind, arg: &Value) -> Result<Value> {
    match kind {
        ParamKind::TypeVar => typevar_subst(interp, arg),
        ParamKind::ParamSpec => paramspec_subst(interp, arg),
        ParamKind::TypeVarTuple => Err(type_error(
            "Substitution of bare TypeVarTuple is not supported",
        )),
    }
}

/// `subs_tvars(obj, params, argitems)`: re-subscript `obj` by the replacements
/// of its own `__parameters__`.
fn subs_tvars(
    interp: &mut Interpreter,
    obj: &Value,
    params: &[Value],
    argitems: &[Value],
) -> Result<Value> {
    if !matches!(
        obj.kind(),
        ValueKind::PyInstance(_) | ValueKind::BuiltinObject { .. }
    ) {
        return Ok(obj.clone());
    }
    let Some(sub_params) = getattr_opt(interp, obj, "__parameters__")? else {
        return Ok(obj.clone());
    };
    let ValueKind::Tuple(sub_params) = sub_params.kind() else {
        return Ok(obj.clone());
    };
    if sub_params.is_empty() {
        return Ok(obj.clone());
    }
    let sub_params = sub_params.to_vec();
    let mut sub_args = Vec::with_capacity(sub_params.len());
    for sub_param in sub_params {
        if let Some(index) = index_of(params, &sub_param) {
            let replacement = &argitems[index];
            if param_kind(&params[index]) == Some(ParamKind::TypeVarTuple)
                && let ValueKind::Tuple(items) = replacement.kind()
            {
                sub_args.extend(items.iter().cloned());
                continue;
            }
            sub_args.push(replacement.clone());
        } else {
            sub_args.push(sub_param);
        }
    }
    interp.eval_index(obj, Value::tuple(sub_args))
}

fn subst_args(
    interp: &mut Interpreter,
    args: &[Value],
    params: &[Value],
    argitems: &[Value],
) -> Result<Vec<Value>> {
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        if matches!(arg.kind(), ValueKind::PyClass(_)) {
            out.push(arg.clone());
            continue;
        }
        // `Callable[[T], R]` keeps its parameter list as a `list` argument.
        let list_items = match arg.kind() {
            ValueKind::List(items) => Some(items.to_vec()),
            _ => None,
        };
        if let Some(items) = list_items {
            out.push(Value::list(subst_args(interp, &items, params, argitems)?));
            continue;
        }
        let unpack = generation::is_native_instance(NativeClass::UnpackGenericAlias, arg)
            && forms::is_unpacked_typevartuple(arg).truthy_raw();
        let replaced = match param_kind(arg) {
            Some(kind) => match index_of(params, arg) {
                Some(index) => typing_subst(interp, kind, &argitems[index])?,
                None => arg.clone(),
            },
            None => subs_tvars(interp, arg, params, argitems)?,
        };
        if unpack {
            out.extend(tuple_items(&replaced));
        } else {
            out.push(replaced);
        }
    }
    Ok(out)
}

/// `types.GenericAlias.__getitem__` (`ga_getitem`): substitute `item` for the
/// alias's type parameters.
pub(crate) fn generic_alias_getitem(
    interp: &mut Interpreter,
    target: &Value,
    item: Value,
) -> Result<Value> {
    let Some((origin, args)) = pyrust_builtins::generic_alias::as_generic_alias_origin_args(target)
    else {
        return Err(crate::error::PyError::runtime(
            "internal: generic_alias_getitem on a non-alias".to_string(),
        ));
    };
    let parameters = tuple_items(&pyrust_builtins::generic_alias::collect_parameters(&args));
    if parameters.is_empty() {
        let rendered = render_value_repr(interp, target)?;
        return Err(type_error(format!("{rendered} is not a generic class")));
    }
    let mut items = unpack_args(item);
    for param in &parameters {
        items = match param_kind(param) {
            Some(ParamKind::ParamSpec) => {
                paramspec_prepare(interp, target, param, &parameters, items)?
            }
            Some(ParamKind::TypeVarTuple) => {
                typevartuple_prepare(interp, target, param, &parameters, items)?
            }
            _ => items,
        };
    }
    if items.len() != parameters.len() {
        let rendered = render_value_repr(interp, target)?;
        let quantity = if items.len() > parameters.len() {
            "many"
        } else {
            "few"
        };
        return Err(type_error(format!(
            "Too {quantity} arguments for {rendered}; actual {}, expected {}",
            items.len(),
            parameters.len()
        )));
    }
    let old_args = tuple_items(&args);
    let mut new_args = subst_args(interp, &old_args, &parameters, &items)?;
    if pyrust_builtins::generic_alias::is_callable_generic_alias(target) {
        // `collections.abc._CallableGenericAlias.__getitem__`: a parameter
        // list substituted for `P` is flattened in front of the result.
        let leading = match new_args.first().map(Value::kind) {
            Some(ValueKind::Tuple(items)) => Some(items.to_vec()),
            Some(ValueKind::List(items)) => Some(items.to_vec()),
            _ => None,
        };
        if new_args.len() == 2
            && let Some(params) = leading
        {
            let result = new_args.pop().expect("two arguments");
            new_args = params;
            new_args.push(result);
        }
        return Ok(pyrust_builtins::generic_alias::callable_generic_alias(
            origin,
            Value::tuple(new_args),
        ));
    }
    // `typing.Callable[P, R][[int], str]` keeps a `list` parameter list.
    let leading_tuple = match new_args.first().map(Value::kind) {
        Some(ValueKind::Tuple(items)) => Some(items.to_vec()),
        _ => None,
    };
    if special_aliases::is_typing_callable_form(&origin)
        && let Some(items) = leading_tuple
    {
        new_args[0] = Value::list(items);
    }
    Ok(pyrust_builtins::generic_alias::generic_alias(
        origin,
        Value::tuple(new_args),
    ))
}
