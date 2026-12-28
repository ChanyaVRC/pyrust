//! CPython 3.12.3 `cast`, `assert_type`, `assert_never`, `reveal_type`,
//! `final`, `override`, `no_type_check`, `no_type_check_decorator`,
//! `dataclass_transform`, `is_typeddict` and the `@overload` registry.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyInstance, Value, ValueKind};

use super::args::{self, bind};
use super::generation::{self, NativeClass};
use super::support::{
    call_builtin, call_kw, getattr_opt, global, isinstance_types, new_dict, own_attr, repr_of,
    str_of, try_except, type_of,
};

pub(super) fn cast(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::CAST, args)?;
    Ok(bound.or_none(1))
}

pub(super) fn assert_type(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::ASSERT_TYPE, args)?;
    Ok(bound.or_none(0))
}

const ASSERT_NEVER_REPR_MAX_LENGTH: usize = 100;

pub(super) fn assert_never(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::ASSERT_NEVER, args)?;
    let arg = bound.or_none(0);
    let mut value = repr_of(interp, &arg)?;
    if value.chars().count() > ASSERT_NEVER_REPR_MAX_LENGTH {
        value = value.chars().take(ASSERT_NEVER_REPR_MAX_LENGTH).collect();
        value.push_str("...");
    }
    Err(PyError::named(
        "AssertionError",
        format!("Expected code to be unreachable, but got: {value}"),
    ))
}

/// `print(f"Runtime type is {type(obj).__name__!r}", file=sys.stderr)`.
pub(super) fn reveal_type(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::REVEAL_TYPE, args)?;
    let obj = bound.or_none(0);
    let name = interp.get_attr(&type_of(&obj), "__name__")?;
    let name = repr_of(interp, &name)?;
    let sys = interp.load_module("sys")?;
    let stderr = interp.get_attr(&sys, "stderr")?;
    let print = Value::builtin_function("print");
    call_kw(
        interp,
        print,
        &[Value::string(format!("Runtime type is {name}"))],
        &[("file", stderr)],
    )?;
    Ok(obj)
}

/// `obj.<name> = True`, ignoring `AttributeError` / `TypeError`.
fn try_mark(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<()> {
    let attempt = try_except(interp, "AttributeError", |interp| {
        try_except(interp, "TypeError", |interp| {
            interp.assign_attr(obj.clone(), name, Value::bool_(true))
        })
    })?;
    let _ = attempt;
    Ok(())
}

pub(super) fn final_(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::FINAL, args)?;
    let f = bound.or_none(0);
    try_mark(interp, &f, "__final__")?;
    Ok(f)
}

pub(super) fn override_(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::OVERRIDE, args)?;
    let method = bound.or_none(0);
    try_mark(interp, &method, "__override__")?;
    Ok(method)
}

// ── no_type_check ────────────────────────────────────────────────────────────

pub(super) fn no_type_check(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::NO_TYPE_CHECK, args)?;
    let arg = bound.or_none(0);
    no_type_check_value(interp, arg)
}

pub(super) fn no_type_check_value(interp: &mut Interpreter, arg: Value) -> Result<Value> {
    if matches!(arg.kind(), ValueKind::PyClass(_)) {
        let names = call_builtin(interp, "dir", std::slice::from_ref(&arg))?;
        let arg_qualname = interp.get_attr(&arg, "__qualname__")?;
        let arg_qualname = str_of(interp, &arg_qualname)?;
        let arg_module = getattr_opt(interp, &arg, "__module__")?.unwrap_or_else(Value::none);
        for key in interp.collect_iterable(&names)? {
            let key = key.as_str().map(str::to_owned).unwrap_or_default();
            let obj = interp.get_attr(&arg, &key)?;
            // We only modify objects that are defined in this type directly.
            let Some(qualname) = getattr_opt(interp, &obj, "__qualname__")? else {
                continue;
            };
            let name = match getattr_opt(interp, &obj, "__name__")? {
                Some(name) => str_of(interp, &name)?,
                None => continue,
            };
            let expected = format!("{arg_qualname}.{name}");
            if !interp.values_user_eq(&qualname, &Value::string(expected))? {
                continue;
            }
            let module = getattr_opt(interp, &obj, "__module__")?.unwrap_or_else(Value::none);
            if !interp.values_user_eq(&module, &arg_module)? {
                continue;
            }
            // Instance, class, and static methods:
            if isinstance_types(interp, &obj, "FunctionType")? {
                interp.assign_attr(obj.clone(), "__no_type_check__", Value::bool_(true))?;
            }
            if isinstance_types(interp, &obj, "MethodType")? {
                let func = interp.get_attr(&obj, "__func__")?;
                interp.assign_attr(func, "__no_type_check__", Value::bool_(true))?;
            }
            // Nested types:
            if matches!(obj.kind(), ValueKind::PyClass(_)) {
                no_type_check_value(interp, obj)?;
            }
        }
    }
    let attempt = try_except(interp, "TypeError", |interp| {
        interp.assign_attr(arg.clone(), "__no_type_check__", Value::bool_(true))
    })?;
    let _ = attempt;
    Ok(arg)
}

/// `no_type_check_decorator(decorator)`: a `functools.wraps(decorator)`
/// wrapper (a hidden `_NoTypeCheckDecorated` instance) whose result is passed
/// through `no_type_check`.
pub(super) fn no_type_check_decorator(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::NO_TYPE_CHECK_DECORATOR, args)?;
    let decorator = bound.or_none(0);
    let class = hidden_class("_NoTypeCheckDecorated")?;
    let mut attrs = InstanceAttrs::with_capacity(4);
    attrs.insert(
        "__qualname__",
        Value::string("no_type_check_decorator.<locals>.wrapped_decorator"),
    );
    attrs.insert("__name__", Value::string("wrapped_decorator"));
    let wrapper = Value::py_instance(Rc::new(RefCell::new(PyInstance { class, attrs })));
    let functools = interp.load_module("functools")?;
    let update_wrapper = interp.get_attr(&functools, "update_wrapper")?;
    super::support::call(interp, update_wrapper, &[wrapper.clone(), decorator])?;
    Ok(wrapper)
}

/// Split off `self` from an unbound `type(wrapper).__call__(...)`; the wrappers
/// are plain functions in CPython, hence its wording for a missing receiver.
fn split_receiver(args: &[ExpandedCallArg]) -> Result<(Value, &[ExpandedCallArg])> {
    let [this, rest @ ..] = args else {
        return Err(pyrust_core::descriptor_needs_arg!("__call__", "function"));
    };
    Ok((this.value.clone(), rest))
}

pub(super) fn no_type_check_decorated_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = split_receiver(args)?;
    let decorator = own_attr(&this, "__wrapped__").unwrap_or_else(Value::none);
    let func = interp.call_function_expanded(decorator, rest)?;
    no_type_check_value(interp, func)
}

/// `_tp_cache(func=None, /, *, typed=False)`: `func` behind a
/// `functools.lru_cache` that falls back to calling it directly when the
/// arguments are unhashable.
///
/// shortcut: CPython's module-level `_caches` / `_cleanups` registries are not
/// kept; add them if something needs to clear every `typing` cache.
pub(super) fn tp_cache(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::TP_CACHE, args)?;
    let func = bound.or_none(0);
    let typed = bound.or(1, || Value::bool_(false));
    let functools = interp.load_module("functools")?;
    if func.is_none() {
        let partial = interp.get_attr(&functools, "partial")?;
        let this = Value::builtin_function("typing._tp_cache");
        return call_kw(interp, partial, &[this], &[("typed", typed)]);
    }
    let lru_cache = interp.get_attr(&functools, "lru_cache")?;
    let decorator = call_kw(interp, lru_cache, &[], &[("typed", typed)])?;
    let cache = super::support::call(interp, decorator, std::slice::from_ref(&func))?;
    let mut attrs = InstanceAttrs::with_capacity(4);
    attrs.insert("_cache", cache);
    let class = hidden_class("_TpCacheWrapped")?;
    let wrapper = Value::py_instance(Rc::new(RefCell::new(PyInstance { class, attrs })));
    let update_wrapper = interp.get_attr(&functools, "update_wrapper")?;
    super::support::call(interp, update_wrapper, &[wrapper.clone(), func])?;
    Ok(wrapper)
}

/// The wrapper's `__call__`: the cached call, else the plain call after a
/// `TypeError` (CPython's `inner`).
pub(super) fn tp_cache_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = split_receiver(args)?;
    let cache = own_attr(&this, "_cache").unwrap_or_else(Value::none);
    let func = own_attr(&this, "__wrapped__").unwrap_or_else(Value::none);
    match try_except(interp, "TypeError", |interp| {
        interp.call_function_expanded(cache, rest)
    })? {
        Ok(value) => Ok(value),
        Err(_) => interp.call_function_expanded(func, rest),
    }
}

/// Bind like a plain function: instance access gives a bound method.
pub(super) fn tp_cache_get(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    match args {
        [this, obj] | [this, obj, _] if obj.value.is_none() => Ok(this.value.clone()),
        [this, obj] | [this, obj, _] => Ok(pyrust_builtins::classmethod::bound_method_any(
            this.value.clone(),
            obj.value.clone(),
        )),
        _ => Err(PyError::named(
            "TypeError",
            format!(
                "expected 2 to 3 arguments, got {}",
                args.len().saturating_sub(1)
            ),
        )),
    }
}

/// `<function qualname at 0x...>` for the hidden function-like classes.
pub(super) fn function_like_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let qualname = own_attr(&this, "__qualname__").unwrap_or_else(Value::none);
    let qualname = str_of(interp, &qualname)?;
    let id = call_builtin(interp, "id", std::slice::from_ref(&this))?;
    let id = id.as_int().unwrap_or_default();
    Ok(Value::string(format!("<function {qualname} at {id:#x}>")))
}

// ── dataclass_transform ──────────────────────────────────────────────────────

pub(super) fn dataclass_transform(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::DATACLASS_TRANSFORM, args)?;
    let eq_default = bound.or(0, || Value::bool_(true));
    let order_default = bound.or(1, || Value::bool_(false));
    let kw_only_default = bound.or(2, || Value::bool_(false));
    let frozen_default = bound.or(3, || Value::bool_(false));
    let field_specifiers = bound.or(4, || Value::tuple(vec![]));
    let kwargs = new_dict();
    for (name, value) in std::mem::take(&mut bound.var_kw) {
        crate::builtin_modules::operator::setitem_value(
            interp,
            kwargs.clone(),
            Value::string(name),
            value,
        )?;
    }
    let class = hidden_class("_DataclassTransformDecorator")?;
    let mut attrs = InstanceAttrs::with_capacity(8);
    attrs.insert(
        "__qualname__",
        Value::string("dataclass_transform.<locals>.decorator"),
    );
    attrs.insert("__name__", Value::string("decorator"));
    attrs.insert("__module__", Value::string("typing"));
    attrs.insert("eq_default", eq_default);
    attrs.insert("order_default", order_default);
    attrs.insert("kw_only_default", kw_only_default);
    attrs.insert("frozen_default", frozen_default);
    attrs.insert("field_specifiers", field_specifiers);
    attrs.insert("kwargs", kwargs);
    Ok(Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs,
    }))))
}

pub(super) fn dataclass_transform_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = split_receiver(args)?;
    let mut bound = bind(&args::DATACLASS_TRANSFORM_DECORATOR, rest)?;
    let cls_or_fn = bound.or_none(0);
    let record = new_dict();
    for key in [
        "eq_default",
        "order_default",
        "kw_only_default",
        "frozen_default",
        "field_specifiers",
        "kwargs",
    ] {
        super::support::dict_set(
            &record,
            key,
            own_attr(&this, key).unwrap_or_else(Value::none),
        )?;
    }
    interp.assign_attr(cls_or_fn.clone(), "__dataclass_transform__", record)?;
    Ok(cls_or_fn)
}

// ── Hidden helper classes ────────────────────────────────────────────────────

// Per-interpreter state (`gil_local!`):
// (a) Why: the function-like helper objects (`no_type_check_decorator`'s
//     wrapper, `dataclass_transform`'s decorator, the abstract `IO` methods)
//     are instances of classes CPython does not expose; they are removed
//     from the module namespace and kept reachable here.
// (b) Each interpreter (GIL context) has its own list; a re-import appends
//     the new generation's classes.  The list holds classes only.
pyrust_core::gil_local! {
    static HIDDEN_CLASSES: RefCell<Vec<(&'static str, super::support::ClassRc)>> =
        const { RefCell::new(Vec::new()) };
}

pub(super) fn register_hidden_class(name: &'static str, class: &super::support::ClassRc) {
    HIDDEN_CLASSES.with(|slot| {
        let mut classes = slot.borrow_mut();
        classes.retain(|(existing, _)| *existing != name);
        classes.push((name, Rc::clone(class)));
    });
}

pub(super) fn hidden_class(name: &str) -> Result<super::support::ClassRc> {
    HIDDEN_CLASSES
        .with(|slot| {
            slot.borrow()
                .iter()
                .rev()
                .find(|(existing, _)| *existing == name)
                .map(|(_, class)| Rc::clone(class))
        })
        .ok_or_else(|| PyError::runtime(format!("typing: {name} is not initialised")))
}

// ── @overload registry ───────────────────────────────────────────────────────

/// `{module: {qualname: {firstlineno: func}}}` in insertion order.
type OverloadRegistry = Vec<(Value, Vec<(Value, Vec<(Value, Value)>)>)>;

// Per-interpreter state (`gil_local!`):
// (a) Why: CPython's module-level `_overload_registry` maps `(module,
//     qualname, firstlineno)` to each `@overload`-decorated function so
//     `get_overloads()` can return them.
// (b) Each interpreter (GIL context) has its own registry, shared by every
//     `typing` import of that interpreter (CPython clears it only through
//     `clear_overloads()`).  It holds the decorated functions, as CPython's
//     does.
pyrust_core::gil_local! {
    static OVERLOADS: RefCell<OverloadRegistry> = const { RefCell::new(Vec::new()) };
}

/// The `(module, qualname, firstlineno)` registry key of `func`.
fn overload_key(interp: &mut Interpreter, func: &Value) -> Result<Option<(Value, Value, Value)>> {
    // classmethod and staticmethod
    let f = getattr_opt(interp, func, "__func__")?.unwrap_or_else(|| func.clone());
    let key = try_except(interp, "AttributeError", |interp| {
        let module = interp.get_attr(&f, "__module__")?;
        let qualname = interp.get_attr(&f, "__qualname__")?;
        let code = interp.get_attr(&f, "__code__")?;
        let line = interp.get_attr(&code, "co_firstlineno")?;
        Ok((module, qualname, line))
    })?;
    Ok(key.ok())
}

pub(super) fn overload(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::OVERLOAD, args)?;
    let func = bound.or_none(0);
    if let Some((module, qualname, line)) = overload_key(interp, &func)? {
        OVERLOADS.with(|slot| {
            let mut registry = slot.borrow_mut();
            let modules = match registry.iter().position(|(m, _)| m == &module) {
                Some(i) => &mut registry[i].1,
                None => {
                    registry.push((module, Vec::new()));
                    &mut registry.last_mut().expect("pushed").1
                }
            };
            let lines = match modules.iter().position(|(q, _)| q == &qualname) {
                Some(i) => &mut modules[i].1,
                None => {
                    modules.push((qualname, Vec::new()));
                    &mut modules.last_mut().expect("pushed").1
                }
            };
            match lines.iter_mut().find(|(l, _)| l == &line) {
                Some(entry) => entry.1 = func.clone(),
                None => lines.push((line, func.clone())),
            }
        });
    }
    global("_overload_dummy")
}

pub(super) fn overload_dummy(
    _interp: &mut Interpreter,
    _args: &[ExpandedCallArg],
) -> Result<Value> {
    Err(PyError::named(
        "NotImplementedError",
        "You should not call an overloaded function. \
         A series of @overload-decorated functions \
         outside a stub module should always be followed \
         by an implementation that is not @overload-ed."
            .to_string(),
    ))
}

pub(super) fn get_overloads(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::GET_OVERLOADS, args)?;
    let func = bound.or_none(0);
    // classmethod and staticmethod
    let f = getattr_opt(interp, &func, "__func__")?.unwrap_or(func);
    let module = interp.get_attr(&f, "__module__")?;
    let qualname = interp.get_attr(&f, "__qualname__")?;
    let found = OVERLOADS.with(|slot| {
        let registry = slot.borrow();
        registry
            .iter()
            .find(|(m, _)| m == &module)
            .and_then(|(_, qualnames)| qualnames.iter().find(|(q, _)| q == &qualname))
            .map(|(_, lines)| {
                lines
                    .iter()
                    .map(|(_, func)| func.clone())
                    .collect::<Vec<_>>()
            })
    });
    Ok(Value::list(found.unwrap_or_default()))
}

pub(super) fn clear_overloads(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&args::CLEAR_OVERLOADS, args)?;
    OVERLOADS.with(|slot| slot.borrow_mut().clear());
    Ok(Value::none())
}

// ── is_typeddict ─────────────────────────────────────────────────────────────

pub(super) fn is_typeddict(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::IS_TYPEDDICT, args)?;
    let tp = bound.or_none(0);
    Ok(Value::bool_(is_typeddict_value(&tp)))
}

/// `isinstance(tp, _TypedDictMeta)`.
pub(super) fn is_typeddict_value(tp: &Value) -> bool {
    match tp.kind() {
        ValueKind::PyClass(class) => {
            let meta = class.borrow().metatype.clone();
            meta.is_some_and(|meta| generation::is_native_class(NativeClass::TypedDictMeta, &meta))
        }
        _ => false,
    }
}
