//! `AsyncMockMixin` (await tracking, the coroutine-returning
//! `_execute_mock_call`, the `assert_awaited*` family), `_AsyncIterator`
//! and `_setup_async_mock`.

use crate::builtin_modules::contextlib::coroutine::{Flow, coroutine};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::call::{call_two, new_call_list};
use super::functions::{Closure, make_function};
use super::helpers::{callable, is_exception, iscoroutinefunction};
use super::support::{
    Sig, assertion, attr, bind, builtin, call_kw, call_kws, call_method, cls_value, dict_set,
    error_is, getattr, import_attr, is_default, method0, new_dict, raise_value, self_and_rest,
    setattr, state, to_str, truthy,
};

/// `CO_COROUTINE | CO_VARARGS | CO_VARKEYWORDS`.
const ASYNC_CODE_FLAGS: i64 = 0x80 + 0x04 + 0x08;
/// `CO_ITERABLE_COROUTINE`.
const ITERABLE_COROUTINE_FLAG: i64 = 0x100;

/// The `NonCallableMock(spec_set=_CODE_ATTRS)` installed as an `AsyncMock`'s
/// `__code__`.
fn async_code_mock(interp: &mut Interpreter) -> Result<Value> {
    let st = state()?;
    let code_type = import_attr(interp, "types", "CodeType")?;
    let ncm = cls_value(&st.non_callable_mock);
    let code_mock = if !st.code_sig.is_none() {
        let code_mock = call_kws(interp, &ncm, &[], &[("spec_set", st.code_attrs.clone())])?;
        dict_set(&code_mock, "_spec_class", code_type);
        dict_set(&code_mock, "_spec_signature", st.code_sig.clone());
        code_mock
    } else {
        call_kws(interp, &ncm, &[], &[("spec_set", code_type)])?
    };
    setattr(interp, &code_mock, "co_flags", Value::int(ASYNC_CODE_FLAGS))?;
    setattr(interp, &code_mock, "co_argcount", Value::int(0))?;
    setattr(
        interp,
        &code_mock,
        "co_varnames",
        Value::tuple(vec![Value::string("args"), Value::string("kwargs")]),
    )?;
    setattr(interp, &code_mock, "co_posonlyargcount", Value::int(0))?;
    setattr(interp, &code_mock, "co_kwonlyargcount", Value::int(0))?;
    Ok(code_mock)
}

/// `AsyncMockMixin.__init__(self, /, *args, **kwargs)`.
pub(super) fn async_mixin_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("AsyncMockMixin.__init__", args)?;
    let st = state()?;
    super::mock::super_init(interp, &st.async_mock_mixin, &this, &pos, &kw)?;
    // iscoroutinefunction() checks _is_coroutine property to say if an
    // object is a coroutine. Without this check it looks to see if it is a
    // function/method, which in this case it is not (since it is an
    // AsyncMock).
    // It is set through __dict__ because when spec_set is True, this
    // attribute is likely undefined.
    let marker = coroutine_marker(interp)?;
    dict_set(&this, "_is_coroutine", marker);
    dict_set(&this, "_mock_await_count", Value::int(0));
    dict_set(&this, "_mock_await_args", Value::none());
    dict_set(
        &this,
        "_mock_await_args_list",
        new_call_list(&st, Vec::new()),
    );
    let code_mock = async_code_mock(interp)?;
    dict_set(&this, "__code__", code_mock);
    dict_set(&this, "__name__", Value::string("AsyncMock"));
    dict_set(&this, "__defaults__", Value::tuple(Vec::new()));
    dict_set(&this, "__kwdefaults__", new_dict());
    dict_set(&this, "__annotations__", Value::none());
    Ok(Value::none())
}

/// `asyncio.coroutines._is_coroutine`.
fn coroutine_marker(interp: &mut Interpreter) -> Result<Value> {
    let coroutines = interp.load_module("asyncio.coroutines")?;
    getattr(interp, &coroutines, "_is_coroutine")
}

/// A bare `StopAsyncIteration()`.
fn stop_async_iteration(interp: &mut Interpreter) -> Result<PyError> {
    let exc = super::support::new_exception(interp, "StopAsyncIteration", &[])?;
    Ok(PyError::raised(exc))
}

/// `AsyncMockMixin._execute_mock_call(self, /, *args, **kwargs)`: returns a
/// coroutine (CPython's method is an `async def`).
pub(super) fn async_execute_mock_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("AsyncMockMixin._execute_mock_call", args)?;
    let _ = interp;
    coroutine(move |interp| execute_body(interp, this, pos, kw))
}

/// The body of `AsyncMockMixin._execute_mock_call` up to its first `await`.
fn execute_body(
    interp: &mut Interpreter,
    this: Value,
    pos: Vec<Value>,
    kw: Vec<(String, Value)>,
) -> Result<Flow> {
    let st = state()?;
    // This is nearly just like super(), except for special handling
    // of coroutines
    let call_ = call_two(&st, &pos, &kw)?;
    let count = getattr(interp, &this, "await_count")?;
    let count = interp.eval_binary(count, crate::ast::BinaryOp::Add, Value::int(1))?;
    setattr(interp, &this, "await_count", count)?;
    setattr(interp, &this, "await_args", call_.clone())?;
    let list = getattr(interp, &this, "await_args_list")?;
    method0(interp, &list, "append", &[call_])?;

    let effect = getattr(interp, &this, "side_effect")?;
    if !effect.is_none() {
        let result = if is_exception(&effect) {
            return Err(raise_value(interp, &effect)?);
        } else if !callable(interp, &effect)? {
            let result = match builtin(interp, "next", &[effect]) {
                Ok(result) => result,
                Err(error) if error_is(interp, &error, "StopIteration") => {
                    // It is impossible to propagate a StopIteration
                    // through coroutines because of PEP 479
                    return Err(stop_async_iteration(interp)?);
                }
                Err(error) => return Err(error),
            };
            if is_exception(&result) {
                return Err(raise_value(interp, &result)?);
            }
            result
        } else if iscoroutinefunction(interp, &effect)? {
            let awaitable = call_kw(interp, &effect, &pos, &kw)?;
            return Ok(Flow::Await(
                awaitable,
                Box::new(move |interp, result| {
                    let result = result?;
                    if !is_default(&result)? {
                        return Ok(Flow::Return(result));
                    }
                    after_effect(interp, this, pos, kw)
                }),
            ));
        } else {
            call_kw(interp, &effect, &pos, &kw)?
        };
        if !is_default(&result)? {
            return Ok(Flow::Return(result));
        }
    }
    after_effect(interp, this, pos, kw)
}

/// The tail of `_execute_mock_call` after the side effect fell through.
fn after_effect(
    interp: &mut Interpreter,
    this: Value,
    pos: Vec<Value>,
    kw: Vec<(String, Value)>,
) -> Result<Flow> {
    let ret = attr(interp, &this, "_mock_return_value")?;
    if !is_default(&ret)? {
        return Ok(Flow::Return(getattr(interp, &this, "return_value")?));
    }
    let wraps = attr(interp, &this, "_mock_wraps")?;
    if !wraps.is_none() {
        if iscoroutinefunction(interp, &wraps)? {
            let awaitable = call_kw(interp, &wraps, &pos, &kw)?;
            return Ok(Flow::Await(
                awaitable,
                Box::new(|_, result| result.map(Flow::Return)),
            ));
        }
        return Ok(Flow::Return(call_kw(interp, &wraps, &pos, &kw)?));
    }
    Ok(Flow::Return(getattr(interp, &this, "return_value")?))
}

fn name_or_mock(interp: &mut Interpreter, this: &Value) -> Result<String> {
    let name = attr(interp, this, "_mock_name")?;
    if truthy(interp, &name)? {
        to_str(interp, &name)
    } else {
        Ok("mock".to_string())
    }
}

fn await_count_text(interp: &mut Interpreter, this: &Value) -> Result<(Value, String)> {
    let count = getattr(interp, this, "await_count")?;
    let text = to_str(interp, &count)?;
    Ok((count, text))
}

/// `AsyncMockMixin.assert_awaited(self)`.
pub(super) fn assert_awaited(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("AsyncMockMixin.assert_awaited", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let (count, _) = await_count_text(interp, &this)?;
    if super::support::eq(interp, &count, &Value::int(0))? {
        let name = name_or_mock(interp, &this)?;
        return Err(assertion(format!("Expected {name} to have been awaited.")));
    }
    Ok(Value::none())
}

/// `AsyncMockMixin.assert_awaited_once(self)`.
pub(super) fn assert_awaited_once(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("AsyncMockMixin.assert_awaited_once", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    check_awaited_once(interp, &this)?;
    Ok(Value::none())
}

fn check_awaited_once(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let (count, text) = await_count_text(interp, this)?;
    if !super::support::eq(interp, &count, &Value::int(1))? {
        let name = name_or_mock(interp, this)?;
        return Err(assertion(format!(
            "Expected {name} to have been awaited once. Awaited {text} times."
        )));
    }
    Ok(())
}

/// `AsyncMockMixin.assert_awaited_with(self, /, *args, **kwargs)`.
pub(super) fn assert_awaited_with(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("AsyncMockMixin.assert_awaited_with", args)?;
    super::mock::assert_last_with(interp, &this, pos, kw, "await_args", "await")
}

/// `AsyncMockMixin.assert_awaited_once_with(self, /, *args, **kwargs)`.
pub(super) fn assert_awaited_once_with(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("AsyncMockMixin.assert_awaited_once_with", args)?;
    check_awaited_once(interp, &this)?;
    call_method(interp, &this, "assert_awaited_with", &pos, &kw)
}

/// `AsyncMockMixin.assert_any_await(self, /, *args, **kwargs)`.
pub(super) fn assert_any_await(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("AsyncMockMixin.assert_any_await", args)?;
    super::mock::assert_any(interp, &this, pos, kw, "await_args_list", "await")
}

/// `AsyncMockMixin.assert_has_awaits(self, calls, any_order=False)`.
pub(super) fn assert_has_awaits(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new(
        "AsyncMockMixin.assert_has_awaits",
        &["self", "calls", "any_order"],
    )
    .defaults(1);
    let b = bind(&SIG, args)?;
    super::mock::assert_has(
        interp,
        &b.req(0),
        &b.req(1),
        &b.or(2, || Value::bool_(false)),
        true,
    )
}

/// `AsyncMockMixin.assert_not_awaited(self)`.
pub(super) fn assert_not_awaited(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("AsyncMockMixin.assert_not_awaited", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let (count, text) = await_count_text(interp, &this)?;
    if !super::support::eq(interp, &count, &Value::int(0))? {
        let name = name_or_mock(interp, &this)?;
        return Err(assertion(format!(
            "Expected {name} to not have been awaited. Awaited {text} times."
        )));
    }
    Ok(Value::none())
}

/// `AsyncMockMixin.reset_mock(self, /, *args, **kwargs)`.
pub(super) fn async_reset_mock(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("AsyncMockMixin.reset_mock", args)?;
    let st = state()?;
    super::support::super_call(interp, &st.async_mock_mixin, &this, "reset_mock", &pos, &kw)?;
    setattr(interp, &this, "await_count", Value::int(0))?;
    setattr(interp, &this, "await_args", Value::none())?;
    setattr(
        interp,
        &this,
        "await_args_list",
        new_call_list(&st, Vec::new()),
    )?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _AsyncIterator
// ---------------------------------------------------------------------------

/// `_AsyncIterator(iterator)`.
pub(super) fn new_async_iterator(interp: &mut Interpreter, iterator: Value) -> Result<Value> {
    let st = state()?;
    super::support::call(interp, &cls_value(&st.async_iterator_cls), &[iterator])
}

/// `_AsyncIterator.__init__(self, iterator)`.
pub(super) fn async_iterator_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_AsyncIterator.__init__", &["self", "iterator"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    setattr(interp, &this, "iterator", b.req(1))?;
    let st = state()?;
    // CPython specs this with `CodeType` itself; PyRust's code objects do
    // not list every `co_*` attribute in `dir()`, so spec with CPython's
    // `dir(CodeType)` (`_CODE_ATTRS`) and report `CodeType` as the class.
    let code_type = import_attr(interp, "types", "CodeType")?;
    let code_mock = call_kws(
        interp,
        &cls_value(&st.non_callable_mock),
        &[],
        &[("spec_set", st.code_attrs.clone())],
    )?;
    dict_set(&code_mock, "_spec_class", code_type);
    setattr(
        interp,
        &code_mock,
        "co_flags",
        Value::int(ITERABLE_COROUTINE_FLAG),
    )?;
    dict_set(&this, "__code__", code_mock);
    Ok(Value::none())
}

/// `_AsyncIterator.__anext__(self)` (an `async def`).
pub(super) fn async_iterator_anext(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_AsyncIterator.__anext__", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let _ = interp;
    coroutine(move |interp| {
        let iterator = attr(interp, &this, "iterator")?;
        match builtin(interp, "next", &[iterator]) {
            Ok(value) => Ok(Flow::Return(value)),
            Err(error) if error_is(interp, &error, "StopIteration") => {
                Err(stop_async_iteration(interp)?)
            }
            Err(error) => Err(error),
        }
    })
}

// ---------------------------------------------------------------------------
// _setup_async_mock
// ---------------------------------------------------------------------------

const ASYNC_ASSERTS: &[&str] = &[
    "assert_awaited",
    "assert_awaited_once",
    "assert_awaited_with",
    "assert_awaited_once_with",
    "assert_any_await",
    "assert_has_awaits",
    "assert_not_awaited",
];

/// `_setup_async_mock(mock)` for an autospecced async function.
pub(super) fn setup_async_mock(interp: &mut Interpreter, mock: &Value) -> Result<()> {
    let st = state()?;
    let marker = coroutine_marker(interp)?;
    setattr(interp, mock, "_is_coroutine", marker)?;
    setattr(interp, mock, "await_count", Value::int(0))?;
    setattr(interp, mock, "await_args", Value::none())?;
    setattr(
        interp,
        mock,
        "await_args_list",
        new_call_list(&st, Vec::new()),
    )?;

    // Mock is not configured yet so the attributes are set
    // to a function and then the corresponding mock helper function
    // is called when the helper is accessed similar to _setup_func.
    for attribute in ASYNC_ASSERTS {
        let wrapper = make_function(
            Closure::AsyncAttr {
                mock: mock.clone(),
                attr: attribute,
            },
            "wrapper",
            "_setup_async_mock.<locals>.wrapper",
        )?;
        setattr(interp, mock, attribute, wrapper)?;
    }
    Ok(())
}

pub(super) fn setup_async_mock_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_setup_async_mock", &["mock"]);
    let mock = bind(&SIG, args)?.req(0);
    setup_async_mock(interp, &mock)?;
    Ok(Value::none())
}

/// `inspect.signature(partial(CodeType.__init__, None))`: `(*args, **kwargs)`.
pub(super) fn code_signature(interp: &mut Interpreter) -> Result<Value> {
    let parameter = import_attr(interp, "inspect", "Parameter")?;
    let signature = import_attr(interp, "inspect", "Signature")?;
    let var_pos = getattr(interp, &parameter, "VAR_POSITIONAL")?;
    let var_kw = getattr(interp, &parameter, "VAR_KEYWORD")?;
    let args = super::support::call(interp, &parameter, &[Value::string("args"), var_pos])?;
    let kwargs = super::support::call(interp, &parameter, &[Value::string("kwargs"), var_kw])?;
    super::support::call(interp, &signature, &[Value::list(vec![args, kwargs])])
}
