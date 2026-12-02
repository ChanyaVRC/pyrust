//! Native Rust implementation of `unittest.async_case` (`IsolatedAsyncioTestCase`).
//!
//! Uses `asyncio.Runner(debug=True)` and `contextvars.copy_context()` matching
//! CPython 3.12.3 `Lib/unittest/async_case.py` so every async test gets an
//! isolated event loop and shared `ContextVar` state across `setUp`,
//! `asyncSetUp`, the test method, `asyncTearDown`, `tearDown`, and cleanups.

use std::rc::Rc;

use indexmap::IndexMap;

use crate::builtin_modules::asyncio_rt;
use crate::builtin_modules::contextlib::coroutine::{self, Flow};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{
    call, call_expanded, call_kw, exc_type_by_name, getattr_opt, method, method_kw,
    raise_exc_cls_from_none, repr_of, setattr_val, str_of, super_of, truthy, type_of, warn_msg,
    with_state,
};

pub(super) fn isolated_init(
    interp: &mut Interpreter,
    self_val: &Value,
    method_name: Value,
) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.isolated_asyncio_test_case_cls))?;
    let sup = super_of(interp, &cls, self_val)?;
    let _ = method(interp, &sup, "__init__", &[method_name])?;
    setattr_val(interp, self_val, "_asyncioRunner", Value::none())?;
    let ctxvars = interp.load_module("contextvars")?;
    let ctx = method(interp, &ctxvars, "copy_context", &[])?;
    setattr_val(interp, self_val, "_asyncioTestContext", ctx)?;
    Ok(Value::none())
}

pub(super) fn async_setup() -> Result<Value> {
    coroutine::coroutine(|_| Ok(Flow::Return(Value::none())))
}

pub(super) fn async_teardown() -> Result<Value> {
    coroutine::coroutine(|_| Ok(Flow::Return(Value::none())))
}

pub(super) fn add_async_cleanup(
    interp: &mut Interpreter,
    self_val: &Value,
    func: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let mut call_pos = Vec::with_capacity(1 + args.len());
    call_pos.push(func);
    call_pos.extend(args.iter().cloned());
    let kw: Vec<(String, Value)> = kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    super::support::method_expanded(interp, self_val, "addCleanup", &call_pos, &kw)
}

pub(super) fn enter_async_context(self_val: Value, cm: Value) -> Result<Value> {
    coroutine::coroutine(move |interp| {
        let cls = type_of(&cm);
        let enter = getattr_opt(interp, &cls, "__aenter__")?;
        let exit = getattr_opt(interp, &cls, "__aexit__")?;
        let (Some(enter), Some(exit)) = (enter, exit) else {
            let mod_val = interp.get_attr(&cls, "__module__")?;
            let qual_val = interp.get_attr(&cls, "__qualname__")?;
            let mod_name = str_of(interp, &mod_val)?;
            let qual_name = str_of(interp, &qual_val)?;
            let msg = format!(
                "'{mod_name}.{qual_name}' object does not support the asynchronous context manager protocol"
            );
            let type_err = exc_type_by_name("TypeError")?;
            return Err(raise_exc_cls_from_none(
                interp,
                &type_err,
                &[Value::string(msg)],
            )?);
        };
        let entering = call(interp, enter, std::slice::from_ref(&cm))?;
        Ok(Flow::Await(
            entering,
            Box::new(move |interp, result| {
                let result = result?;
                let _ = method(
                    interp,
                    &self_val,
                    "addAsyncCleanup",
                    &[exit, cm, Value::none(), Value::none(), Value::none()],
                )?;
                Ok(Flow::Return(result))
            }),
        ))
    })
}

fn is_coro_function(interp: &mut Interpreter, func: &Value) -> Result<bool> {
    // Recognize our own native async methods on IsolatedAsyncioTestCase.
    match func.kind() {
        crate::value::ValueKind::BuiltinFunction(
            "unittest.IsolatedAsyncioTestCase.asyncSetUp"
            | "unittest.IsolatedAsyncioTestCase.asyncTearDown"
            | "unittest.IsolatedAsyncioTestCase.enterAsyncContext",
        ) => {
            return Ok(true);
        }
        crate::value::ValueKind::BuiltinObject { .. } => {
            if let Some(mname) = getattr_opt(interp, func, "__name__")?
                && let Some(ms) = mname.as_str()
                && matches!(ms, "asyncSetUp" | "asyncTearDown" | "enterAsyncContext")
                && let Some(owner) = getattr_opt(interp, func, "__self__")?
            {
                let iso_cls =
                    with_state(|s| Value::py_class(Rc::clone(&s.isolated_asyncio_test_case_cls)))?;
                if super::support::isinstance(interp, &owner, &iso_cls)? {
                    return Ok(true);
                }
            }
        }
        _ => {}
    }
    let inspect_mod = interp.load_module("inspect")?;
    let r = method(
        interp,
        &inspect_mod,
        "iscoroutinefunction",
        std::slice::from_ref(func),
    )?;
    truthy(interp, &r)
}

fn is_awaitable_value(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    if asyncio_rt::is_coroutine_obj(val) {
        return Ok(true);
    }
    let inspect_mod = interp.load_module("inspect")?;
    let r = method(
        interp,
        &inspect_mod,
        "isawaitable",
        std::slice::from_ref(val),
    )?;
    truthy(interp, &r)
}

pub(super) fn call_async(
    interp: &mut Interpreter,
    self_val: &Value,
    func: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let runner = interp.get_attr(self_val, "_asyncioRunner")?;
    if runner.is_none() {
        return Err(PyError::named(
            "AssertionError",
            "asyncio runner is not initialized".to_string(),
        ));
    }
    let ctx = interp.get_attr(self_val, "_asyncioTestContext")?;
    let kw: Vec<(String, Value)> = kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    if is_coro_function(interp, &func)? {
        let coro = call_expanded(interp, func, args, &kw)?;
        return method_kw(interp, &runner, "run", &[coro], &[("context", ctx)]);
    }
    let fr = repr_of(interp, &func)?;
    Err(PyError::named(
        "AssertionError",
        format!("{fr} is not an async function"),
    ))
}

pub(super) fn call_maybe_async(
    interp: &mut Interpreter,
    self_val: &Value,
    func: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let runner = interp.get_attr(self_val, "_asyncioRunner")?;
    if runner.is_none() {
        return Err(PyError::named(
            "AssertionError",
            "asyncio runner is not initialized".to_string(),
        ));
    }
    let ctx = interp.get_attr(self_val, "_asyncioTestContext")?;
    let kw: Vec<(String, Value)> = kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    if is_coro_function(interp, &func)? {
        let coro = call_expanded(interp, func, args, &kw)?;
        return method_kw(interp, &runner, "run", &[coro], &[("context", ctx)]);
    }
    let mut ctx_pos = Vec::with_capacity(1 + args.len());
    ctx_pos.push(func);
    ctx_pos.extend(args.iter().cloned());
    let res = super::support::method_expanded(interp, &ctx, "run", &ctx_pos, &kw)?;
    if is_awaitable_value(interp, &res)? {
        return method_kw(interp, &runner, "run", &[res], &[("context", ctx)]);
    }
    Ok(res)
}

pub(super) fn call_setup(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let runner = interp.get_attr(self_val, "_asyncioRunner")?;
    let _ = method(interp, &runner, "get_loop", &[])?;
    let ctx = interp.get_attr(self_val, "_asyncioTestContext")?;
    let setup_fn = interp.get_attr(self_val, "setUp")?;
    let _ = method(interp, &ctx, "run", &[setup_fn])?;
    let async_setup_fn = interp.get_attr(self_val, "asyncSetUp")?;
    let _ = method(interp, self_val, "_callAsync", &[async_setup_fn])?;
    Ok(Value::none())
}

pub(super) fn call_test_method(
    interp: &mut Interpreter,
    self_val: &Value,
    test_method: Value,
) -> Result<Value> {
    let ret = method(
        interp,
        self_val,
        "_callMaybeAsync",
        std::slice::from_ref(&test_method),
    )?;
    if !ret.is_none() {
        let ms = str_of(interp, &test_method)?;
        warn_msg(
            interp,
            &format!("It is deprecated to return a value that is not None from a test case ({ms})"),
            "DeprecationWarning",
            4,
        )?;
    }
    Ok(Value::none())
}

pub(super) fn call_teardown(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let async_td = interp.get_attr(self_val, "asyncTearDown")?;
    let _ = method(interp, self_val, "_callAsync", &[async_td])?;
    let ctx = interp.get_attr(self_val, "_asyncioTestContext")?;
    let td = interp.get_attr(self_val, "tearDown")?;
    let _ = method(interp, &ctx, "run", &[td])?;
    Ok(Value::none())
}

pub(super) fn call_cleanup(
    interp: &mut Interpreter,
    self_val: &Value,
    function: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let mut call_pos = Vec::with_capacity(1 + args.len());
    call_pos.push(function);
    call_pos.extend(args.iter().cloned());
    let kw: Vec<(String, Value)> = kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let _ = super::support::method_expanded(interp, self_val, "_callMaybeAsync", &call_pos, &kw)?;
    Ok(Value::none())
}

pub(super) fn setup_asyncio_runner(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cur = interp.get_attr(self_val, "_asyncioRunner")?;
    if !cur.is_none() {
        return Err(PyError::named(
            "AssertionError",
            "asyncio runner is already initialized".to_string(),
        ));
    }
    let asyncio_mod = interp.load_module("asyncio")?;
    let runner_cls = interp.get_attr(&asyncio_mod, "Runner")?;
    let runner = call_kw(interp, runner_cls, &[], &[("debug", Value::bool_(true))])?;
    setattr_val(interp, self_val, "_asyncioRunner", runner)?;
    Ok(Value::none())
}

pub(super) fn teardown_asyncio_runner(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let runner = interp.get_attr(self_val, "_asyncioRunner")?;
    if !runner.is_none() {
        let _ = method(interp, &runner, "close", &[])?;
        setattr_val(interp, self_val, "_asyncioRunner", Value::none())?;
    }
    Ok(Value::none())
}

pub(super) fn isolated_run(
    interp: &mut Interpreter,
    self_val: &Value,
    result_arg: Value,
) -> Result<Value> {
    let _ = method(interp, self_val, "_setupAsyncioRunner", &[])?;
    let cls = with_state(|s| Rc::clone(&s.isolated_asyncio_test_case_cls))?;
    let sup = super_of(interp, &cls, self_val)?;
    let run_res = method(interp, &sup, "run", &[result_arg]);
    let td_res = method(interp, self_val, "_tearDownAsyncioRunner", &[]);
    let val = run_res?;
    td_res?;
    Ok(val)
}

pub(super) fn isolated_debug(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let _ = method(interp, self_val, "_setupAsyncioRunner", &[])?;
    let cls = with_state(|s| Rc::clone(&s.isolated_asyncio_test_case_cls))?;
    let sup = super_of(interp, &cls, self_val)?;
    let dbg_res = method(interp, &sup, "debug", &[]);
    let td_res = method(interp, self_val, "_tearDownAsyncioRunner", &[]);
    dbg_res?;
    td_res?;
    Ok(Value::none())
}

pub(super) fn isolated_del(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    if let Some(runner) = getattr_opt(interp, self_val, "_asyncioRunner")?
        && !runner.is_none()
    {
        let _ = method(interp, self_val, "_tearDownAsyncioRunner", &[]);
    }
    Ok(Value::none())
}
