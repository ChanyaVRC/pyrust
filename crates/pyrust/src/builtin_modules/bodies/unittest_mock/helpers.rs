//! Module-level helper predicates of `Lib/unittest/mock.py`
//! (`_is_instance_mock`, `_is_exception`, `_callable`, `_try_iter`,
//! `_check_and_set_parent`, `_is_async_obj`, ...), shared by every class.

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, class_is_subclass_of, lookup_exc_class};
use crate::value::{Value, ValueKind};

use super::support::{
    Sig, State, attr, bind, builtin, call, dict_get, getattr, getattr_opt, import_attr, is_type,
    isinstance, setattr, state, str_of, truthy, type_is_subclass, type_rc,
};

/// `_is_instance_mock(obj)`: `issubclass(type(obj), NonCallableMock)`.
pub(super) fn is_instance_mock(st: &State, obj: &Value) -> bool {
    type_is_subclass(obj, &st.non_callable_mock)
}

/// `_is_exception(obj)`.
pub(super) fn is_exception(obj: &Value) -> bool {
    let Some(base) = lookup_exc_class("BaseException") else {
        return false;
    };
    match obj.kind() {
        ValueKind::PyClass(cls) => class_is_subclass_of(cls, &base),
        ValueKind::PyInstance(_) => {
            type_rc(obj).is_some_and(|cls| class_is_subclass_of(&cls, &base))
        }
        _ => false,
    }
}

/// `_is_list(obj)`: `type(obj) in (list, tuple)`.
pub(super) fn is_list(obj: &Value) -> bool {
    matches!(obj.kind(), ValueKind::List(_) | ValueKind::Tuple(_))
}

/// `_is_magic(name)`: `'__%s__' % name[2:-2] == name`.
pub(super) fn is_magic(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    let inner: String = if chars.len() >= 4 {
        chars[2..chars.len() - 2].iter().collect()
    } else {
        String::new()
    };
    format!("__{inner}__") == name
}

/// `isinstance(obj, FunctionTypes)` (Python functions and bound methods),
/// counting this module's native function stand-ins as functions.
pub(super) fn is_function_type(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    let _ = interp;
    if super::functions::is_native_function(obj) || super::functions::bound_parts(obj).is_some() {
        return Ok(true);
    }
    Ok(match obj.kind() {
        ValueKind::UserFunction(f) => matches!(f.kind, crate::value::UserFunctionKind::Regular),
        ValueKind::BoundMethod { .. } | ValueKind::ClassBoundMethod { .. } => true,
        _ => false,
    })
}

/// `_extract_mock(obj)`.
pub(super) fn extract_mock(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    if is_function_type(interp, obj)?
        && let Some(inner) = getattr_opt(interp, obj, "mock")?
    {
        return Ok(inner);
    }
    Ok(obj.clone())
}

/// `_callable(obj)`.
pub(super) fn callable(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    if is_type(obj) {
        return Ok(true);
    }
    let wrappers = [
        import_attr(interp, "builtins", "staticmethod")?,
        import_attr(interp, "builtins", "classmethod")?,
        import_attr(interp, "types", "MethodType")?,
    ];
    let mut wrapped = false;
    for cls in &wrappers {
        if isinstance(interp, obj, cls)? {
            wrapped = true;
            break;
        }
    }
    if wrapped {
        let func = getattr(interp, obj, "__func__")?;
        return callable(interp, &func);
    }
    Ok(getattr_opt(interp, obj, "__call__")?.is_some_and(|v| !v.is_none()))
}

/// `_instance_callable(obj)`: whether instances of a class are callable.
pub(super) fn instance_callable(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    let ValueKind::PyClass(cls) = obj.kind() else {
        return Ok(getattr_opt(interp, obj, "__call__")?.is_some_and(|v| !v.is_none()));
    };
    let mut chain = vec![Value::py_class(std::rc::Rc::clone(cls))];
    let mro = getattr(interp, obj, "__mro__")?;
    chain.extend(super::support::to_vec(interp, &mro)?);
    for base in chain {
        let dict = getattr(interp, &base, "__dict__")?;
        let found = super::support::method0(interp, &dict, "get", &[Value::string("__call__")])?;
        if !found.is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `_try_iter(obj)`.
pub(super) fn try_iter(interp: &mut Interpreter, obj: Value) -> Result<Value> {
    if obj.is_none() || is_exception(&obj) || callable(interp, &obj)? {
        return Ok(obj);
    }
    match super::support::try_except(interp, "TypeError", |interp| {
        builtin(interp, "iter", std::slice::from_ref(&obj))
    })? {
        Ok(it) => Ok(it),
        Err(_) => Ok(obj),
    }
}

/// `_check_and_set_parent(parent, value, name, new_name)`.
pub(super) fn check_and_set_parent(
    interp: &mut Interpreter,
    parent: &Value,
    value: &Value,
    name: Option<&str>,
    new_name: Option<&str>,
) -> Result<bool> {
    let st = state()?;
    let value = extract_mock(interp, value)?;
    if !is_instance_mock(&st, &value) {
        return Ok(false);
    }
    let mock_name = attr(interp, &value, "_mock_name")?;
    let named = truthy(interp, &mock_name)? || {
        let new = attr(interp, &value, "_mock_new_name")?;
        truthy(interp, &new)?
    };
    if named
        || !attr(interp, &value, "_mock_parent")?.is_none()
        || !attr(interp, &value, "_mock_new_parent")?.is_none()
    {
        return Ok(false);
    }

    let mut current = parent.clone();
    while !current.is_none() {
        // setting a mock (value) as a child or return value of itself
        // should not modify the mock
        if current.is_identical_to(&value) {
            return Ok(false);
        }
        current = attr(interp, &current, "_mock_new_parent")?;
    }

    if let Some(new_name) = new_name.filter(|n| !n.is_empty()) {
        setattr(interp, &value, "_mock_new_parent", parent.clone())?;
        setattr(interp, &value, "_mock_new_name", Value::string(new_name))?;
    }
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        setattr(interp, &value, "_mock_parent", parent.clone())?;
        setattr(interp, &value, "_mock_name", Value::string(name))?;
    }
    Ok(true)
}

/// `asyncio.iscoroutinefunction(obj)` (mock.py's `iscoroutinefunction`).
pub(super) fn iscoroutinefunction(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    let f = super::support::global("iscoroutinefunction")?;
    let r = call(interp, &f, std::slice::from_ref(obj))?;
    truthy(interp, &r)
}

/// `_is_async_obj(obj)`.
pub(super) fn is_async_obj(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    let st = state()?;
    if is_instance_mock(&st, obj) && !type_is_subclass(obj, &st.async_mock) {
        // `isinstance(obj, AsyncMock)` honours a spec'd `__class__`.
        let async_mock = super::support::cls_value(&st.async_mock);
        if !isinstance(interp, obj, &async_mock)? {
            return Ok(false);
        }
    }
    let mut obj = obj.clone();
    if let Some(func) = getattr_opt(interp, &obj, "__func__")? {
        obj = func;
    }
    if iscoroutinefunction(interp, &obj)? {
        return Ok(true);
    }
    let isawaitable = import_attr(interp, "inspect", "isawaitable")?;
    let r = call(interp, &isawaitable, &[obj])?;
    truthy(interp, &r)
}

/// `_is_async_func(func)`.
pub(super) fn is_async_func(interp: &mut Interpreter, func: &Value) -> Result<bool> {
    let code = getattr_opt(interp, func, "__code__")?.unwrap_or_else(Value::none);
    if truthy(interp, &code)? {
        iscoroutinefunction(interp, func)
    } else {
        Ok(false)
    }
}

// ---------------------------------------------------------------------------
// Module-level function wrappers
// ---------------------------------------------------------------------------

fn one_arg(name: &'static str, param: &'static str, args: &[ExpandedCallArg]) -> Result<Value> {
    let sig = Sig::new(name, if param == "obj" { &["obj"] } else { &["func"] });
    Ok(bind(&sig, args)?.req(0))
}

pub(super) fn is_instance_mock_fn(args: &[ExpandedCallArg]) -> Result<Value> {
    let obj = one_arg("_is_instance_mock", "obj", args)?;
    Ok(Value::bool_(is_instance_mock(&*state()?, &obj)))
}

pub(super) fn is_exception_fn(args: &[ExpandedCallArg]) -> Result<Value> {
    let obj = one_arg("_is_exception", "obj", args)?;
    Ok(Value::bool_(is_exception(&obj)))
}

pub(super) fn is_list_fn(args: &[ExpandedCallArg]) -> Result<Value> {
    let obj = one_arg("_is_list", "obj", args)?;
    Ok(Value::bool_(is_list(&obj)))
}

pub(super) fn is_magic_fn(args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_is_magic", &["name"]);
    let name = bind(&SIG, args)?.req(0);
    Ok(Value::bool_(is_magic(&str_of(&name).unwrap_or_default())))
}

pub(super) fn extract_mock_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let obj = one_arg("_extract_mock", "obj", args)?;
    extract_mock(interp, &obj)
}

pub(super) fn callable_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let obj = one_arg("_callable", "obj", args)?;
    Ok(Value::bool_(callable(interp, &obj)?))
}

pub(super) fn instance_callable_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let obj = one_arg("_instance_callable", "obj", args)?;
    Ok(Value::bool_(instance_callable(interp, &obj)?))
}

pub(super) fn try_iter_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let obj = one_arg("_try_iter", "obj", args)?;
    try_iter(interp, obj)
}

pub(super) fn is_async_obj_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let obj = one_arg("_is_async_obj", "obj", args)?;
    Ok(Value::bool_(is_async_obj(interp, &obj)?))
}

pub(super) fn is_async_func_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let func = one_arg("_is_async_func", "func", args)?;
    Ok(Value::bool_(is_async_func(interp, &func)?))
}

pub(super) fn check_and_set_parent_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "_check_and_set_parent",
        &["parent", "value", "name", "new_name"],
    );
    let b = bind(&SIG, args)?;
    let name = str_of(&b.req(2));
    let new_name = str_of(&b.req(3));
    let parent = b.req(0);
    let value = b.req(1);
    let _ = dict_get(&value, "_mock_name");
    Ok(Value::bool_(check_and_set_parent(
        interp,
        &parent,
        &value,
        name.as_deref(),
        new_name.as_deref(),
    )?))
}
