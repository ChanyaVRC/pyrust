//! Native stand-ins for the Python closures `Lib/unittest/mock.py` creates
//! at run time (`_get_method`'s `method`, the `patched` wrappers of `patch`
//! decorators, autospec's `checksig` / `funcopy`, the magic-method side
//! effects, `mock_open`'s helpers, and `patch` itself, which carries
//! `patch.object` / `patch.dict` / ... as function attributes).
//!
//! PyRust has no native closures, so each one is an instance of the hidden
//! class `function` holding a typed [`Closure`] in its native state.  Like a
//! Python function it has an instance `__dict__` (for `patchings`,
//! `__wrapped__`, autospec's `mock` / `return_value`, ...), `__name__` /
//! `__qualname__` / `__module__` / `__doc__`, and binds as a method through
//! `__get__` (to an instance of the hidden class `method`).

use std::cell::RefCell;
use std::rc::Rc;

use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    Sig, bare_instance, bind, call_kw, id_of, repr, split_args, state, str_of, to_str,
};

/// Shared state of the closures `mock_open` installs on a file handle.
pub(super) struct OpenState {
    /// `handle`.
    pub(super) handle: Value,
    /// `_state[0]`: the `io.StringIO` / `io.BytesIO` the data is read from.
    pub(super) stream: RefCell<Value>,
    /// `_state[1]`: the `_readline_side_effect()` generator.
    pub(super) readline: RefCell<Value>,
    /// The `read_data` argument (re-wrapped by `reset_data`).
    pub(super) read_data: Value,
}

/// What a native closure does when called.
#[derive(Clone)]
pub(super) enum Closure {
    /// `patch` itself.
    Patch,
    /// `patch.object`'s `getter = lambda: target`.
    Getter {
        target: Value,
    },
    /// `_get_method(name, func)`: `method(self, /, *args, **kw)`.
    Method {
        func: Value,
    },
    /// `lambda *args, **kw: original(self, *args, **kw)` (`__setattr__`).
    BoundOriginal {
        original: Value,
        this: Value,
    },
    /// `_get_eq(mock)` / `_get_ne` / `_get_iter` / `_get_async_iter`.
    Eq {
        mock: Value,
    },
    Ne {
        mock: Value,
    },
    Iter {
        mock: Value,
    },
    AsyncIter {
        mock: Value,
    },
    /// The `patched` wrapper of a `patch` decorator.
    Patched {
        patcher: Value,
        func: Value,
        is_async: bool,
    },
    /// The `_inner` wrapper of a `patch.dict` decorator.
    PatchDictInner {
        patcher: Value,
        func: Value,
        is_async: bool,
    },
    /// autospec's `checksig(self, /, *args, **kwargs)` (`has_self`) or
    /// `checksig(*args, **kwargs)`: `sig.bind(*args, **kwargs)`.
    CheckSig {
        sig: Value,
        has_self: bool,
    },
    /// autospec's `funcopy(*args, **kwargs)`.
    FuncCopy {
        checksig: Value,
        mock: Value,
    },
    /// `_setup_func`'s `assert_*` forwarders.
    MockDelegate {
        mock: Value,
        method: &'static str,
    },
    /// `_setup_func`'s `reset_mock()`.
    FuncCopyReset {
        funcopy: Value,
        mock: Value,
    },
    /// `_setup_async_mock`'s `partial(wrapper, attribute)`.
    AsyncAttr {
        mock: Value,
        attr: &'static str,
    },
    /// `mock_open`'s side effects and `reset_data`.
    OpenRead(Rc<OpenState>),
    OpenReadlines(Rc<OpenState>),
    OpenIter(Rc<OpenState>),
    OpenNext(Rc<OpenState>),
    OpenReset(Rc<OpenState>),
}

/// The function attributes CPython keeps in getset slots rather than in the
/// instance `__dict__` (`__name__`, `__qualname__`, `__module__`, ...).
pub(super) const META_NAMES: &[&str] = &[
    "__name__",
    "__qualname__",
    "__module__",
    "__doc__",
    "__annotations__",
    "__type_params__",
    "__defaults__",
    "__kwdefaults__",
];

/// The native state of a `function` instance.
pub(super) struct FnState {
    pub(super) closure: Closure,
    /// Values of [`META_NAMES`], in the same order.
    meta: RefCell<Vec<Value>>,
}

/// The native state of a bound `method` instance.
pub(super) struct BoundState {
    func: Value,
    this: Value,
}

/// A new native closure presented as `name` / `qualname`.
pub(super) fn make_function(closure: Closure, name: &str, qualname: &str) -> Result<Value> {
    let st = state()?;
    let function = bare_instance(&st.function_cls);
    let meta = vec![
        Value::string(name),
        Value::string(qualname),
        Value::string("unittest.mock"),
        Value::none(),
        super::support::new_dict(),
        Value::tuple(Vec::new()),
        Value::none(),
        Value::none(),
    ];
    set_native_state(
        &function,
        FnState {
            closure,
            meta: RefCell::new(meta),
        },
    )?;
    Ok(function)
}

/// `function.<name>` for one of [`META_NAMES`].
pub(super) fn get_meta(function: &Value, name: &str) -> Option<Value> {
    let index = META_NAMES.iter().position(|n| *n == name)?;
    try_with_native_state::<FnState, _>(function, |s| s.meta.borrow()[index].clone())
}

/// `function.<name> = value` for one of [`META_NAMES`].
pub(super) fn set_meta(function: &Value, name: &str, value: Value) -> Result<()> {
    let Some(index) = META_NAMES.iter().position(|n| *n == name) else {
        return Ok(());
    };
    if matches!(name, "__name__" | "__qualname__") && str_of(&value).is_none() {
        return Err(super::support::type_error(format!(
            "{name} must be set to a string object"
        )));
    }
    try_with_native_state::<FnState, _>(function, |s| s.meta.borrow_mut()[index] = value)
        .ok_or_else(|| PyError::runtime("unittest.mock: function has no state".into()))
}

/// The `function.<name>` getter of the hidden class.
pub(super) fn meta_getter(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    let function = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    Ok(get_meta(&function, name).unwrap_or_else(Value::none))
}

/// The `function.<name>` setter of the hidden class.
pub(super) fn meta_setter(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    let function = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let value = args
        .get(1)
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    set_meta(&function, name, value)?;
    Ok(Value::none())
}

/// The closure of a native `function`, if `value` is one.
pub(super) fn closure_of(value: &Value) -> Option<Closure> {
    try_with_native_state::<FnState, _>(value, |s| s.closure.clone())
}

/// Whether `value` is one of this module's native `function`s.
pub(super) fn is_native_function(value: &Value) -> bool {
    try_with_native_state::<FnState, _>(value, |_| ()).is_some()
}

/// The `(function, self)` of a bound native `method`, if `value` is one.
pub(super) fn bound_parts(value: &Value) -> Option<(Value, Value)> {
    try_with_native_state::<BoundState, _>(value, |s| (s.func.clone(), s.this.clone()))
}

fn expect_function(args: &[ExpandedCallArg], name: &str) -> Result<(Value, Closure)> {
    let Some(first) = args.first().filter(|a| a.name.is_none()) else {
        return Err(super::support::type_error(format!(
            "descriptor '{name}' of 'function' object needs an argument"
        )));
    };
    let closure = closure_of(&first.value)
        .ok_or_else(|| PyError::runtime("unittest.mock: function has no closure".into()))?;
    Ok((first.value.clone(), closure))
}

/// `function.__call__(self, *args, **kwargs)`.
pub(super) fn function_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (function, closure) = expect_function(args, "__call__")?;
    run(interp, &function, closure, &args[1..])
}

/// Run `closure` (the body of `function`) with the call arguments `args`.
pub(super) fn run(
    interp: &mut Interpreter,
    function: &Value,
    closure: Closure,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    match closure {
        Closure::Patch => super::patch::patch_fn(interp, args),
        Closure::Getter { target } => {
            const SIG: Sig = Sig::new("_patch_object.<locals>.<lambda>", &[]);
            bind(&SIG, args)?;
            Ok(target)
        }
        Closure::Method { func } => {
            let (pos, kw) = split_args(args);
            if pos.is_empty() {
                return Err(super::support::type_error(
                    "_get_method.<locals>.method() missing 1 required positional argument: 'self'",
                ));
            }
            call_kw(interp, &func, &pos, &kw)
        }
        Closure::BoundOriginal { original, this } => {
            let (pos, kw) = split_args(args);
            let mut all = Vec::with_capacity(pos.len() + 1);
            all.push(this);
            all.extend(pos);
            call_kw(interp, &original, &all, &kw)
        }
        Closure::Eq { mock } => super::magic::eq_side_effect(interp, &mock, args),
        Closure::Ne { mock } => super::magic::ne_side_effect(interp, &mock, args),
        Closure::Iter { mock } => super::magic::iter_side_effect(interp, &mock, args),
        Closure::AsyncIter { mock } => super::magic::aiter_side_effect(interp, &mock, args),
        Closure::Patched {
            patcher,
            func,
            is_async,
        } => super::patch::patched_call(interp, function, &patcher, &func, is_async, args),
        Closure::PatchDictInner {
            patcher,
            func,
            is_async,
        } => super::patch::patch_dict_inner_call(interp, &patcher, &func, is_async, args),
        Closure::CheckSig { sig, has_self } => {
            super::autospec::checksig_call(interp, &sig, has_self, args)
        }
        Closure::FuncCopy { checksig, mock } => {
            let (pos, kw) = split_args(args);
            call_kw(interp, &checksig, &pos, &kw)?;
            call_kw(interp, &mock, &pos, &kw)
        }
        Closure::MockDelegate { mock, method } => {
            let (pos, kw) = split_args(args);
            super::support::call_method(interp, &mock, method, &pos, &kw)
        }
        Closure::FuncCopyReset { funcopy, mock } => {
            super::autospec::funcopy_reset(interp, &funcopy, &mock, args)
        }
        Closure::AsyncAttr { mock, attr } => {
            let (pos, kw) = split_args(args);
            let inner = super::support::getattr(interp, &mock, "mock")?;
            super::support::call_method(interp, &inner, attr, &pos, &kw)
        }
        Closure::OpenRead(open) => super::mock_open::read_side_effect(interp, &open, args),
        Closure::OpenReadlines(open) => {
            super::mock_open::readlines_side_effect(interp, &open, args)
        }
        Closure::OpenIter(open) => super::mock_open::iter_side_effect(interp, &open, args),
        Closure::OpenNext(open) => super::mock_open::next_side_effect(interp, &open, args),
        Closure::OpenReset(open) => super::mock_open::reset_data(interp, &open, args),
    }
}

/// `function.__get__(self, obj, objtype=None)`: bind as a method.
pub(super) fn function_get(args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("function.__get__", &["self", "instance", "owner"])
        .posonly(3)
        .defaults(1);
    let b = bind(&SIG, args)?;
    let function = b.req(0);
    let obj = b.req(1);
    if obj.is_none() {
        return Ok(function);
    }
    let st = state()?;
    let method = bare_instance(&st.method_cls);
    set_native_state(
        &method,
        BoundState {
            func: function,
            this: obj,
        },
    )?;
    Ok(method)
}

/// `repr(function)`: `<function qualname at 0x...>`.
pub(super) fn function_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("function.__repr__", &["self"]).posonly(1);
    let b = bind(&SIG, args)?;
    let function = b.req(0);
    let qualname = match get_meta(&function, "__qualname__") {
        Some(q) => to_str(interp, &q)?,
        None => "function".to_string(),
    };
    let id = id_of(interp, &function)?;
    let addr = match id.kind() {
        crate::value::ValueKind::Int(n) => format!("0x{n:016X}"),
        _ => to_str(interp, &id)?,
    };
    Ok(Value::string(format!("<function {qualname} at {addr}>")))
}

fn expect_bound(args: &[ExpandedCallArg]) -> Result<(Value, Value)> {
    args.first()
        .and_then(|a| bound_parts(&a.value))
        .ok_or_else(|| PyError::runtime("unittest.mock: method has no binding".into()))
}

/// `method.__call__(self, *args, **kwargs)`: `func(obj, *args, **kwargs)`.
pub(super) fn method_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (func, this) = expect_bound(args)?;
    let mut call_args = Vec::with_capacity(args.len());
    call_args.push(ExpandedCallArg {
        name: None,
        value: this,
    });
    call_args.extend(args[1..].iter().cloned());
    match closure_of(&func) {
        Some(closure) => run(interp, &func, closure, &call_args),
        None => interp.call_function_expanded(func, &call_args),
    }
}

/// `method.__getattr__(self, name)`: attributes of the underlying function.
pub(super) fn method_getattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (func, _) = expect_bound(args)?;
    let name = args
        .get(1)
        .and_then(|a| str_of(&a.value))
        .unwrap_or_default();
    interp.get_attr(&func, &name)
}

/// `(method.__func__, method.__self__)`.
pub(super) fn method_part_pair(method: &Value) -> Result<(Value, Value)> {
    bound_parts(method)
        .ok_or_else(|| PyError::runtime("unittest.mock: method has no binding".into()))
}

/// `method.__func__` / `method.__self__`.
pub(super) fn method_part(args: &[ExpandedCallArg], want_self: bool) -> Result<Value> {
    let (func, this) = expect_bound(args)?;
    Ok(if want_self { this } else { func })
}

/// `method.__doc__`: the function's docstring.
pub(super) fn method_doc(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (func, _) = expect_bound(args)?;
    interp.get_attr(&func, "__doc__")
}

/// `repr(method)`: `<bound method qualname of repr(obj)>`.
pub(super) fn method_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (func, this) = expect_bound(args)?;
    let qualname = match get_meta(&func, "__qualname__") {
        Some(q) => to_str(interp, &q)?,
        None => "?".to_string(),
    };
    let target = repr(interp, &this)?;
    Ok(Value::string(format!(
        "<bound method {qualname} of {target}>"
    )))
}
