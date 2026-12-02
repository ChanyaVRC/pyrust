//! The type-checking predicates of `Lib/inspect.py` (`ismodule` ...
//! `isabstract`, `markcoroutinefunction`).
//!
//! PyRust's builtin descriptor and callable types (`method_descriptor`,
//! `wrapper_descriptor`, `classmethod`, `function`, ...) do not expose
//! `__get__` / `__set__` on the type, so the descriptor predicates also
//! recognise those types by identity, and `isabstract` derives the
//! `TPFLAGS_IS_ABSTRACT` bit (PyRust classes have no `__flags__`) from the
//! class's own non-empty `__abstractmethods__`, which is what sets it in
//! CPython.

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

use super::support::{
    builtin, generation, getattr_opt, getattr_or, global, global_attr, hasattr, is, isinstance,
    isinstance_builtin, isinstance_types, issubclass, small_int, truthy, type_is_types, type_of,
    types_attr,
};

pub(super) const CO_OPTIMIZED: i64 = 0x0001;
pub(super) const CO_NEWLOCALS: i64 = 0x0002;
pub(super) const CO_VARARGS: i64 = 0x0004;
pub(super) const CO_VARKEYWORDS: i64 = 0x0008;
pub(super) const CO_NESTED: i64 = 0x0010;
pub(super) const CO_GENERATOR: i64 = 0x0020;
pub(super) const CO_NOFREE: i64 = 0x0040;
pub(super) const CO_COROUTINE: i64 = 0x0080;
pub(super) const CO_ITERABLE_COROUTINE: i64 = 0x0100;
pub(super) const CO_ASYNC_GENERATOR: i64 = 0x0200;
pub(super) const TPFLAGS_IS_ABSTRACT: i64 = 1 << 20;

/// `ismodule(object)`.
pub(super) fn ismodule(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    if matches!(object.kind(), ValueKind::PyModule(_)) {
        return Ok(true);
    }
    isinstance_types(interp, object, "ModuleType")
}

/// `isclass(object)`.
pub(super) fn isclass(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    if matches!(object.kind(), ValueKind::PyClass(_)) {
        return Ok(true);
    }
    isinstance_builtin(interp, object, "type")
}

/// `ismethod(object)`.
pub(super) fn ismethod(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    if matches!(
        object.kind(),
        ValueKind::BoundMethod { .. } | ValueKind::ClassBoundMethod { .. }
    ) {
        return Ok(true);
    }
    isinstance_types(interp, object, "MethodType")
}

/// `isfunction(object)`.
pub(super) fn isfunction(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    if matches!(object.kind(), ValueKind::UserFunction(_)) {
        return Ok(true);
    }
    isinstance_types(interp, object, "FunctionType")
}

/// `isclass(object) or ismethod(object) or isfunction(object)`.
fn class_method_or_function(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    Ok(isclass(interp, object)? || ismethod(interp, object)? || isfunction(interp, object)?)
}

/// `ismethoddescriptor(object)`.
pub(super) fn ismethoddescriptor(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    if class_method_or_function(interp, object)? {
        // mutual exclusion
        return Ok(false);
    }
    let tp = type_of(object);
    for name in [
        "MethodDescriptorType",
        "WrapperDescriptorType",
        "ClassMethodDescriptorType",
    ] {
        if is(&tp, &types_attr(interp, name)?) {
            return Ok(true);
        }
    }
    if isinstance_builtin(interp, object, "classmethod")?
        || isinstance_builtin(interp, object, "staticmethod")?
    {
        return Ok(true);
    }
    Ok(hasattr(interp, &tp, "__get__")? && !hasattr(interp, &tp, "__set__")?)
}

/// `isdatadescriptor(object)`.
pub(super) fn isdatadescriptor(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    if class_method_or_function(interp, object)? {
        // mutual exclusion
        return Ok(false);
    }
    if ismemberdescriptor(interp, object)? || isgetsetdescriptor(interp, object)? {
        return Ok(true);
    }
    let tp = type_of(object);
    Ok(hasattr(interp, &tp, "__set__")? || hasattr(interp, &tp, "__delete__")?)
}

/// `ismemberdescriptor(object)`.
pub(super) fn ismemberdescriptor(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    if pyrust_builtins::member_descriptor::is_member_descriptor(object) {
        return Ok(true);
    }
    Ok(isinstance_types(interp, object, "MemberDescriptorType")?
        || type_is_types(interp, object, "MemberDescriptorType")?)
}

/// `isgetsetdescriptor(object)`.
pub(super) fn isgetsetdescriptor(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    Ok(isinstance_types(interp, object, "GetSetDescriptorType")?
        || type_is_types(interp, object, "GetSetDescriptorType")?)
}

/// `functools._unwrap_partial(func)`.
pub(super) fn unwrap_partial(interp: &mut Interpreter, func: &Value) -> Result<Value> {
    let partial = global_attr(interp, "functools", "partial")?;
    let mut func = func.clone();
    while isinstance(interp, &func, &partial)? {
        func = interp.get_attr(&func, "func")?;
    }
    Ok(func)
}

/// `while ismethod(f): f = f.__func__` then `functools._unwrap_partial(f)`.
fn unwrap_methods_and_partials(interp: &mut Interpreter, f: &Value) -> Result<Value> {
    let mut f = f.clone();
    while ismethod(interp, &f)? {
        f = interp.get_attr(&f, "__func__")?;
    }
    unwrap_partial(interp, &f)
}

/// `_has_code_flag(f, flag)`.
pub(super) fn has_code_flag(interp: &mut Interpreter, f: &Value, flag: &Value) -> Result<bool> {
    let f = unwrap_methods_and_partials(interp, f)?;
    if !(isfunction(interp, &f)? || super::from_callable::signature_is_functionlike(interp, &f)?) {
        return Ok(false);
    }
    let code = interp.get_attr(&f, "__code__")?;
    let flags = interp.get_attr(&code, "co_flags")?;
    if let (Some(flags), Some(flag)) = (small_int(&flags), small_int(flag)) {
        return Ok(flags & flag != 0);
    }
    let masked = interp.eval_binary(flags, crate::ast::BinaryOp::BitAnd, flag.clone())?;
    truthy(interp, &masked)
}

/// `_has_code_flag(f, <flag constant>)`.
pub(super) fn has_code_flag_const(interp: &mut Interpreter, f: &Value, flag: i64) -> Result<bool> {
    has_code_flag(interp, f, &Value::int(flag))
}

/// `_has_coroutine_mark(f)`.
pub(super) fn has_coroutine_mark(interp: &mut Interpreter, f: &Value) -> Result<bool> {
    let f = unwrap_methods_and_partials(interp, f)?;
    let marker = generation()?.marker.clone();
    let mark = getattr_or(interp, &f, "_is_coroutine_marker", Value::none())?;
    Ok(is(&mark, &marker))
}

/// `markcoroutinefunction(func)`.
pub(super) fn markcoroutinefunction(interp: &mut Interpreter, func: &Value) -> Result<Value> {
    let func = match getattr_opt(interp, func, "__func__")? {
        Some(inner) => inner,
        None => func.clone(),
    };
    let marker = generation()?.marker.clone();
    interp.assign_attr(func.clone(), "_is_coroutine_marker", marker)?;
    Ok(func)
}

/// `iscoroutinefunction(obj)`.
pub(super) fn iscoroutinefunction(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    Ok(has_code_flag_const(interp, obj, CO_COROUTINE)? || has_coroutine_mark(interp, obj)?)
}

/// `isgenerator(object)`.
pub(super) fn isgenerator(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    isinstance_types(interp, object, "GeneratorType")
}

/// `iscoroutine(object)`.
pub(super) fn iscoroutine(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    isinstance_types(interp, object, "CoroutineType")
}

/// `isasyncgen(object)`.
pub(super) fn isasyncgen(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    isinstance_types(interp, object, "AsyncGeneratorType")
}

/// `isawaitable(object)`.
pub(super) fn isawaitable(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    if iscoroutine(interp, object)? {
        return Ok(true);
    }
    if isgenerator(interp, object)? {
        let code = interp.get_attr(object, "gi_code")?;
        let flags = interp.get_attr(&code, "co_flags")?;
        if small_int(&flags).is_some_and(|flags| flags & CO_ITERABLE_COROUTINE != 0) {
            return Ok(true);
        }
    }
    let collections = global("collections")?;
    let abc = interp.get_attr(&collections, "abc")?;
    let awaitable = interp.get_attr(&abc, "Awaitable")?;
    isinstance(interp, object, &awaitable)
}

/// `istraceback(object)`.
pub(super) fn istraceback(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    Ok(isinstance_types(interp, object, "TracebackType")?
        || type_is_types(interp, object, "TracebackType")?)
}

/// `isframe(object)`.
pub(super) fn isframe(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    Ok(isinstance_types(interp, object, "FrameType")?
        || type_is_types(interp, object, "FrameType")?)
}

/// `iscode(object)`.
pub(super) fn iscode(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    Ok(isinstance_types(interp, object, "CodeType")? || type_is_types(interp, object, "CodeType")?)
}

/// `isbuiltin(object)`.
pub(super) fn isbuiltin(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    type_is_types(interp, object, "BuiltinFunctionType")
}

/// `ismethodwrapper(object)`.
pub(super) fn ismethodwrapper(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    type_is_types(interp, object, "MethodWrapperType")
}

/// `isroutine(object)`.
pub(super) fn isroutine(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    Ok(isbuiltin(interp, object)?
        || isfunction(interp, object)?
        || ismethod(interp, object)?
        || ismethoddescriptor(interp, object)?
        || ismethodwrapper(interp, object)?)
}

/// The `__abstractmethods__` entry of the class's own `__dict__`.
fn own_abstractmethods(object: &Value) -> Option<Value> {
    match object.kind() {
        ValueKind::PyClass(class) => class.borrow().attrs.get("__abstractmethods__").cloned(),
        _ => None,
    }
}

/// `isabstract(object)`.
pub(super) fn isabstract(interp: &mut Interpreter, object: &Value) -> Result<bool> {
    if !isinstance_builtin(interp, object, "type")? {
        return Ok(false);
    }
    // `object.__flags__ & TPFLAGS_IS_ABSTRACT`: CPython sets the bit when a
    // non-empty `__abstractmethods__` is stored on the class itself.
    let own = own_abstractmethods(object);
    if let Some(own) = &own
        && truthy(interp, own)?
    {
        return Ok(true);
    }
    let abc = global("abc")?;
    let abc_meta = interp.get_attr(&abc, "ABCMeta")?;
    if !issubclass(interp, &type_of(object), &abc_meta)? {
        return Ok(false);
    }
    if own.is_some() {
        // It looks like ABCMeta.__new__ has finished running;
        // TPFLAGS_IS_ABSTRACT should have been accurate.
        return Ok(false);
    }
    // It looks like ABCMeta.__new__ has not finished running yet; we're
    // probably in __init_subclass__. We'll look for abstractmethods manually.
    let dict = interp.get_attr(object, "__dict__")?;
    let items = super::support::call_method(interp, &dict, "items", &[])?;
    for item in super::support::collect(interp, &items)? {
        let pair = super::support::collect(interp, &item)?;
        if let Some(value) = pair.get(1)
            && is_abstract_member(interp, value)?
        {
            return Ok(true);
        }
    }
    let bases = interp.get_attr(object, "__bases__")?;
    for base in super::support::collect(interp, &bases)? {
        let names = getattr_or(
            interp,
            &base,
            "__abstractmethods__",
            Value::tuple(Vec::new()),
        )?;
        for name in super::support::collect(interp, &names)? {
            let value = match name.as_str() {
                Some(name) => getattr_or(interp, object, name, Value::none())?,
                None => {
                    let getattr = builtin(interp, "getattr")?;
                    super::support::call(interp, getattr, &[object.clone(), name, Value::none()])?
                }
            };
            if is_abstract_member(interp, &value)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// `getattr(value, "__isabstractmethod__", False)` as a truth value.
fn is_abstract_member(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let flag = getattr_or(interp, value, "__isabstractmethod__", Value::bool_(false))?;
    truthy(interp, &flag)
}

/// `isinstance(value, (classmethod, staticmethod))` helpers used by
/// `classify_class_attrs`.
pub(super) fn is_staticmethod(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    isinstance_builtin(interp, value, "staticmethod")
}

pub(super) fn is_classmethod(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    isinstance_builtin(interp, value, "classmethod")
}

pub(super) fn is_property(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    isinstance_builtin(interp, value, "property")
}
