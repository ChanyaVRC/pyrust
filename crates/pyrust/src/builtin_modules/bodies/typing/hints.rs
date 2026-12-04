//! CPython 3.12.3 `get_origin`, `get_args`, `get_type_hints`, `_eval_type`
//! and `_strip_annotations`, over PyRust's alias representations: the
//! `_GenericAlias` family instances, the `types.GenericAlias` values that
//! carry `Union` / `ClassVar` / `Final` / `Literal` / legacy `List[...]`
//! aliases, and PEP 604 `types.UnionType` values.

use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{self, bind};
use super::generation::{self, NativeClass};
use super::support::{
    call_method, getattr_opt, global, new_dict, none_type, own_attr, repr_of, tuple_items,
    type_error,
};
use super::{forms, forward_ref, special_aliases};

/// `collections.abc.Callable`.
fn abc_callable(interp: &mut Interpreter) -> Result<Value> {
    let abc = interp.load_module("collections.abc")?;
    interp.get_attr(&abc, "Callable")
}

fn is_paramspec_component(value: &Value) -> bool {
    let ValueKind::PyInstance(instance) = value.kind() else {
        return false;
    };
    let class = Rc::clone(&instance.borrow().class);
    Rc::ptr_eq(
        &class,
        &crate::interpreter::paramspec_args_class_singleton(),
    ) || Rc::ptr_eq(
        &class,
        &crate::interpreter::paramspec_kwargs_class_singleton(),
    )
}

/// A `_GenericAlias` family / `_SpecialGenericAlias` instance.
fn is_typing_alias_instance(value: &Value) -> bool {
    special_aliases::is_generic_alias_value(value) || special_aliases::is_special_alias_value(value)
}

/// Normalise a PyRust `types.GenericAlias` origin to CPython's observable one.
fn normalise_origin(interp: &mut Interpreter, origin: Value) -> Result<Value> {
    let ValueKind::PyClass(class) = origin.kind() else {
        return Ok(origin);
    };
    let class = Rc::clone(class);
    if super::generation::is_special_form_class(&class) {
        let name = class.borrow().name.clone();
        return match name.as_str() {
            // The native special-form aliases carry the sentinel class as
            // their `__origin__`; `Optional[X]` is a `Union`.
            "Optional" | "Union" => match generation::paired_special_form_class(&origin, "Union") {
                Some(union) => Ok(Value::py_class(union)),
                None => Ok(origin),
            },
            "Callable" => abc_callable(interp),
            _ => Ok(origin),
        };
    }
    // `List[int].__origin__` is the alias class; CPython reports `list`.
    if let Some(builtin) = super::aliases::legacy_alias_delegate(&class) {
        return Ok(builtin);
    }
    Ok(origin)
}

/// `get_origin(tp)`.
pub(super) fn get_origin(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::GET_ORIGIN, args)?;
    let tp = bound.or_none(0);
    origin_of(interp, &tp)
}

pub(super) fn origin_of(interp: &mut Interpreter, tp: &Value) -> Result<Value> {
    if generation::is_native_instance(NativeClass::AnnotatedAlias, tp) {
        // The `Annotated` of the module generation that built `tp`.
        let class = tp
            .as_py_instance_rc()
            .map(|instance| Rc::clone(&instance.borrow().class));
        if let Some(annotated) =
            class.and_then(|class| generation::paired_native_class(&class, NativeClass::Annotated))
        {
            return Ok(Value::py_class(annotated));
        }
        return global("Annotated");
    }
    if is_typing_alias_instance(tp) || is_paramspec_component(tp) {
        return Ok(own_attr(tp, "__origin__").unwrap_or_else(Value::none));
    }
    if let Some(origin) = pyrust_builtins::generic_alias::as_generic_alias_origin(tp) {
        return normalise_origin(interp, origin);
    }
    if let ValueKind::PyClass(class) = tp.kind() {
        if Rc::ptr_eq(class, &generation::stable_generic_class()) {
            return Ok(tp.clone());
        }
        // Bare `typing.List` & co are `_SpecialGenericAlias`es in CPython.
        if let Some(builtin) = super::aliases::legacy_alias_delegate(class) {
            return Ok(builtin);
        }
    }
    if pyrust_builtins::union_type::is_union_type(tp) {
        let types = interp.load_module("types")?;
        return interp.get_attr(&types, "UnionType");
    }
    Ok(Value::none())
}

/// CPython's `_is_param_expr(arg)`.
pub(super) fn is_param_expr(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::Ellipsis | ValueKind::Tuple(_) | ValueKind::List(_)
    ) || matches!(value.kind(), ValueKind::PyInstance(instance)
        if crate::interpreter::is_paramspec_class(&instance.borrow().class))
        || generation::is_native_instance(NativeClass::ConcatenateGenericAlias, value)
}

/// `get_args(tp)`.
pub(super) fn get_args(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::GET_ARGS, args)?;
    let tp = bound.or_none(0);
    args_of(interp, &tp)
}

pub(super) fn args_of(interp: &mut Interpreter, tp: &Value) -> Result<Value> {
    if generation::is_native_instance(NativeClass::AnnotatedAlias, tp) {
        let mut items = vec![own_attr(tp, "__origin__").unwrap_or_else(Value::none)];
        if let Some(metadata) = own_attr(tp, "__metadata__") {
            items.extend(tuple_items(&metadata));
        }
        return Ok(Value::tuple(items));
    }
    if special_aliases::is_generic_alias_value(tp) {
        return Ok(own_attr(tp, "__args__").unwrap_or_else(|| Value::tuple(vec![])));
    }
    if let Some((origin, alias_args)) =
        pyrust_builtins::generic_alias::as_generic_alias_origin_args(tp)
    {
        let items = tuple_items(&alias_args);
        // `collections.abc.Callable[[A, B], R]` flattens its parameters;
        // `_should_unflatten_callable_args` restores the list.
        let callable = abc_callable(interp)?;
        if origin.is_identical_to(&callable)
            && !(items.len() == 2 && is_param_expr(&items[0]))
            && !items.is_empty()
        {
            let (last, params) = items.split_last().expect("non-empty");
            return Ok(Value::tuple(vec![
                Value::list(params.to_vec()),
                last.clone(),
            ]));
        }
        return Ok(Value::tuple(items));
    }
    if let Some(union_args) = pyrust_builtins::union_type::union_type_args(tp) {
        return Ok(union_args);
    }
    Ok(Value::tuple(vec![]))
}

// ── _eval_type ───────────────────────────────────────────────────────────────

fn same_items(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.is_identical_to(y))
}

/// `_eval_type(t, globalns, localns, recursive_guard)`.
pub(super) fn eval_type(
    interp: &mut Interpreter,
    t: Value,
    globalns: &Value,
    localns: &Value,
    recursive_guard: &Value,
) -> Result<Value> {
    if forward_ref::is_forward_ref(&t) {
        return call_method(
            interp,
            &t,
            "_evaluate",
            &[globalns.clone(), localns.clone(), recursive_guard.clone()],
        );
    }
    let recurse = |interp: &mut Interpreter, items: &[Value]| -> Result<Vec<Value>> {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(eval_type(
                interp,
                item.clone(),
                globalns,
                localns,
                recursive_guard,
            )?);
        }
        Ok(out)
    };
    if special_aliases::is_generic_alias_value(&t) {
        let old = tuple_items(&own_attr(&t, "__args__").unwrap_or_else(|| Value::tuple(vec![])));
        let new = recurse(interp, &old)?;
        if same_items(&old, &new) {
            return Ok(t);
        }
        let instance = t
            .as_py_instance_rc()
            .map(Rc::clone)
            .expect("alias instance");
        return special_aliases::copy_with(interp, &instance, new);
    }
    if pyrust_builtins::generic_alias::is_typing_literal_alias(&t) {
        // `Literal` members are values, never forward references.
        return Ok(t);
    }
    if let Some((origin, alias_args)) =
        pyrust_builtins::generic_alias::as_generic_alias_origin_args(&t)
    {
        // `list['int']` and friends: strings are forward references.
        let mut converted = Vec::new();
        let mut changed = false;
        for arg in tuple_items(&alias_args) {
            match arg.kind() {
                ValueKind::Str(_) => {
                    converted.push(forward_ref::make(interp, arg.clone(), &[])?);
                    changed = true;
                }
                ValueKind::List(items) => {
                    let items = items.to_vec();
                    let evaluated = recurse(interp, &items)?;
                    if !same_items(&items, &evaluated) {
                        changed = true;
                    }
                    converted.push(Value::list(evaluated));
                }
                _ => converted.push(arg.clone()),
            }
        }
        let evaluated = recurse(interp, &converted)?;
        if !changed && same_items(&converted, &evaluated) {
            return Ok(t);
        }
        if pyrust_builtins::generic_alias::as_typing_union_args(&t).is_some() {
            return special_aliases::union_of(interp, Value::tuple(evaluated));
        }
        return Ok(pyrust_builtins::generic_alias::generic_alias(
            origin,
            Value::tuple(evaluated),
        ));
    }
    if let Some(union_args) = pyrust_builtins::union_type::union_type_args(&t) {
        let old = tuple_items(&union_args);
        let new = recurse(interp, &old)?;
        if same_items(&old, &new) {
            return Ok(t);
        }
        return reduce_or(interp, new);
    }
    Ok(t)
}

/// `functools.reduce(operator.or_, args)`.
fn reduce_or(interp: &mut Interpreter, args: Vec<Value>) -> Result<Value> {
    let mut iter = args.into_iter();
    let mut acc = iter.next().unwrap_or_else(Value::none);
    for item in iter {
        acc = interp.eval_binary(acc, BinaryOp::BitOr, item)?;
    }
    Ok(acc)
}

// ── _strip_annotations ───────────────────────────────────────────────────────

pub(super) fn strip_annotations(interp: &mut Interpreter, t: Value) -> Result<Value> {
    if generation::is_native_instance(NativeClass::AnnotatedAlias, &t) {
        let origin = own_attr(&t, "__origin__").unwrap_or_else(Value::none);
        return strip_annotations(interp, origin);
    }
    let origin = if special_aliases::is_generic_alias_value(&t) {
        own_attr(&t, "__origin__")
    } else {
        pyrust_builtins::generic_alias::as_generic_alias_origin(&t)
    };
    if let Some(origin) = &origin
        && (forms::is_special_form_named(origin, "Required")
            || forms::is_special_form_named(origin, "NotRequired"))
    {
        let first = args_of(interp, &t)?;
        let first = tuple_items(&first)
            .into_iter()
            .next()
            .unwrap_or_else(Value::none);
        return strip_annotations(interp, first);
    }
    let strip_all = |interp: &mut Interpreter, items: &[Value]| -> Result<Vec<Value>> {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(strip_annotations(interp, item.clone())?);
        }
        Ok(out)
    };
    if special_aliases::is_generic_alias_value(&t) {
        let old = tuple_items(&own_attr(&t, "__args__").unwrap_or_else(|| Value::tuple(vec![])));
        let new = strip_all(interp, &old)?;
        if same_items(&old, &new) {
            return Ok(t);
        }
        let instance = t
            .as_py_instance_rc()
            .map(Rc::clone)
            .expect("alias instance");
        return special_aliases::copy_with(interp, &instance, new);
    }
    if pyrust_builtins::generic_alias::is_typing_literal_alias(&t) {
        return Ok(t);
    }
    if let Some((origin, alias_args)) =
        pyrust_builtins::generic_alias::as_generic_alias_origin_args(&t)
    {
        let old = tuple_items(&alias_args);
        let new = strip_all(interp, &old)?;
        if same_items(&old, &new) {
            return Ok(t);
        }
        if pyrust_builtins::generic_alias::as_typing_union_args(&t).is_some() {
            return special_aliases::union_of(interp, Value::tuple(new));
        }
        return Ok(pyrust_builtins::generic_alias::generic_alias(
            origin,
            Value::tuple(new),
        ));
    }
    if let Some(union_args) = pyrust_builtins::union_type::union_type_args(&t) {
        let old = tuple_items(&union_args);
        let new = strip_all(interp, &old)?;
        if same_items(&old, &new) {
            return Ok(t);
        }
        return reduce_or(interp, new);
    }
    Ok(t)
}

// ── get_type_hints ───────────────────────────────────────────────────────────

/// `dict.get(key, default)` on any mapping.
fn mapping_get(
    interp: &mut Interpreter,
    mapping: &Value,
    key: &str,
    default: Value,
) -> Result<Value> {
    call_method(interp, mapping, "get", &[Value::string(key), default])
}

/// The `(name, value)` pairs of an annotations mapping, in order.
fn annotation_items(interp: &mut Interpreter, ann: &Value) -> Result<Vec<(Value, Value)>> {
    let items = call_method(interp, ann, "items", &[])?;
    let mut pairs = Vec::new();
    for item in interp.collect_iterable(&items)? {
        if let [name, value] = tuple_items(&item).as_slice() {
            pairs.push((name.clone(), value.clone()));
        }
    }
    Ok(pairs)
}

/// `getattr(module, '__dict__', None)`, or a fresh empty dict when absent.
fn module_globals_or_empty(interp: &mut Interpreter, module: &Value) -> Result<Value> {
    Ok(getattr_opt(interp, module, "__dict__")?.unwrap_or_else(new_dict))
}

fn finish_hints(
    interp: &mut Interpreter,
    hints: Vec<(Value, Value)>,
    include_extras: bool,
) -> Result<Value> {
    let dict = new_dict();
    for (name, value) in hints {
        let value = if include_extras {
            value
        } else {
            strip_annotations(interp, value)?
        };
        crate::builtin_modules::operator::setitem_value(interp, dict.clone(), name, value)?;
    }
    Ok(dict)
}

/// Whether `obj` is one of `_allowed_types` (functions, methods, modules,
/// builtin functions and the slot-wrapper types).
fn is_allowed_type(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    if matches!(
        obj.kind(),
        ValueKind::UserFunction(_)
            | ValueKind::BuiltinFunction(_)
            | ValueKind::BoundMethod { .. }
            | ValueKind::ClassBoundMethod { .. }
            | ValueKind::PyModule(_)
    ) {
        return Ok(true);
    }
    let types = interp.load_module("types")?;
    for name in [
        "FunctionType",
        "BuiltinFunctionType",
        "MethodType",
        "ModuleType",
        "WrapperDescriptorType",
        "MethodWrapperType",
        "MethodDescriptorType",
    ] {
        let Some(class) = getattr_opt(interp, &types, name)? else {
            continue;
        };
        if !matches!(class.kind(), ValueKind::PyClass(_)) {
            continue;
        }
        if super::support::isinstance(interp, obj, &class)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn frozenset_empty() -> Value {
    pyrust_builtins::frozenset::frozenset(crate::value::PySet::default())
}

/// `get_type_hints(obj, globalns=None, localns=None, include_extras=False)`.
pub(super) fn get_type_hints(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::GET_TYPE_HINTS, args)?;
    let obj = bound.or_none(0);
    let mut globalns = bound.or_none(1);
    let mut localns = bound.or_none(2);
    let include_extras = bound.or(3, || Value::bool_(false));
    let include_extras = interp.truthy_value(&include_extras)?;
    let guard = frozenset_empty();

    if let Some(flag) = getattr_opt(interp, &obj, "__no_type_check__")?
        && interp.truthy_value(&flag)?
    {
        return Ok(new_dict());
    }
    // Classes require a special treatment.
    if matches!(obj.kind(), ValueKind::PyClass(_)) {
        let mro = interp.get_attr(&obj, "__mro__")?;
        let mut bases = interp.collect_iterable(&mro)?;
        bases.reverse();
        let sys = interp.load_module("sys")?;
        let modules = interp.get_attr(&sys, "modules")?;
        let mut hints: Vec<(Value, Value)> = Vec::new();
        let builtins_module = crate::interpreter::cached_builtins_module();
        for base in bases {
            // Reading `builtins.__dict__` hands out a live alias and
            // permanently disables the builtin `LoadGlobal` cache (#3561).
            // Every class MRO ends in `object`, whose module is `builtins`, so
            // defer that one read until an annotation actually needs it.
            let mut deferred_builtins_globals = false;
            let mut base_globals = if globalns.is_none() {
                let module_name = interp.get_attr(&base, "__module__")?;
                let module = call_method(interp, &modules, "get", &[module_name, Value::none()])?;
                if module.is_identical_to(&builtins_module) {
                    deferred_builtins_globals = true;
                    Value::none()
                } else {
                    module_globals_or_empty(interp, &module)?
                }
            } else {
                globalns.clone()
            };
            let base_dict = interp.get_attr(&base, "__dict__")?;
            let mut ann = mapping_get(interp, &base_dict, "__annotations__", new_dict())?;
            if super::support::isinstance_types(interp, &ann, "GetSetDescriptorType")
                .unwrap_or(false)
            {
                ann = new_dict();
            }
            let mut base_locals = if localns.is_none() {
                let vars =
                    super::support::call_builtin(interp, "vars", std::slice::from_ref(&base))?;
                super::support::call_builtin(interp, "dict", &[vars])?
            } else {
                localns.clone()
            };
            let items = annotation_items(interp, &ann)?;
            if deferred_builtins_globals {
                base_globals = if items.is_empty() {
                    // Never passed to `eval`, so the exact dict is unobservable.
                    new_dict()
                } else {
                    module_globals_or_empty(interp, &builtins_module)?
                };
            }
            if localns.is_none() && globalns.is_none() {
                // Before Python 3.10 `get_type_hints` only evaluated the
                // class globals; the namespaces are swapped so `eval()` looks
                // into the globals first.
                std::mem::swap(&mut base_globals, &mut base_locals);
            }
            for (name, value) in items {
                let value = if value.is_none() {
                    none_type()
                } else if value.as_str().is_some() {
                    forward_ref::make(
                        interp,
                        value,
                        &[
                            ("is_argument", Value::bool_(false)),
                            ("is_class", Value::bool_(true)),
                        ],
                    )?
                } else {
                    value
                };
                let value = eval_type(interp, value, &base_globals, &base_locals, &guard)?;
                if let Some(existing) = hints.iter_mut().find(|(key, _)| key == &name) {
                    existing.1 = value;
                } else {
                    hints.push((name, value));
                }
            }
        }
        return finish_hints(interp, hints, include_extras);
    }

    let is_module = matches!(obj.kind(), ValueKind::PyModule(_));
    if globalns.is_none() {
        if is_module {
            globalns = interp.get_attr(&obj, "__dict__")?;
        } else {
            let mut nsobj = obj.clone();
            // Find globalns for the unwrapped object.
            while let Some(wrapped) = getattr_opt(interp, &nsobj, "__wrapped__")? {
                nsobj = wrapped;
            }
            globalns = getattr_opt(interp, &nsobj, "__globals__")?.unwrap_or_else(new_dict);
        }
        if localns.is_none() {
            localns = globalns.clone();
        }
    } else if localns.is_none() {
        localns = globalns.clone();
    }
    let ann = getattr_opt(interp, &obj, "__annotations__")?.unwrap_or_else(Value::none);
    if ann.is_none() {
        if is_allowed_type(interp, &obj)? {
            return Ok(new_dict());
        }
        let rendered = repr_of(interp, &obj)?;
        return Err(type_error(format!(
            "{rendered} is not a module, class, method, or function."
        )));
    }
    let mut hints = Vec::new();
    for (name, value) in annotation_items(interp, &ann)? {
        let value = if value.is_none() {
            none_type()
        } else if value.as_str().is_some() {
            // Class-level forward refs were handled above, this must be
            // either a module-level annotation or a function argument.
            forward_ref::make(
                interp,
                value,
                &[
                    ("is_argument", Value::bool_(!is_module)),
                    ("is_class", Value::bool_(false)),
                ],
            )?
        } else {
            value
        };
        let value = eval_type(interp, value, &globalns, &localns, &guard)?;
        hints.push((name, value));
    }
    finish_hints(interp, hints, include_extras)
}
