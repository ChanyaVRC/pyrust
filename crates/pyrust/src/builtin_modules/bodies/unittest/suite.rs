//! Native Rust implementation of `unittest.suite` (`BaseTestSuite`, `TestSuite`,
//! `_ErrorHolder`, `_DebugResult`, `_isnotsuite`).

use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::case::do_module_cleanups;
use super::support::{
    call, getattr_bool, getattr_opt, getattr_or, hasattr, is_callable, is_type_obj, isinstance,
    issubclass, method, primitive_type, py_eq, repr_of, setattr_val, str_of, truthy, try_catch,
    type_error, with_state,
};
use super::util::strclass_str;

fn call_if_exists(interp: &mut Interpreter, parent: &Value, attr: &str) -> Result<()> {
    if let Some(func) = getattr_opt(interp, parent, attr)? {
        let _ = call(interp, func, &[])?;
    }
    Ok(())
}

/// `unittest.suite._isnotsuite(test)`.
pub(super) fn isnotsuite(interp: &mut Interpreter, test: &Value) -> Result<bool> {
    match try_catch(interp, |interp| {
        call(
            interp,
            Value::builtin_function("iter"),
            std::slice::from_ref(test),
        )
    })? {
        Ok(_) => Ok(false),
        Err(caught) if caught.is_builtin("TypeError") => {
            caught.leave();
            Ok(true)
        }
        Err(caught) => Err(caught.reraise()),
    }
}

// ---------------------------------------------------------------------------
// BaseTestSuite
// ---------------------------------------------------------------------------

pub(super) fn base_suite_init(
    interp: &mut Interpreter,
    self_val: &Value,
    tests: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "_tests", Value::list(Vec::new()))?;
    setattr_val(interp, self_val, "_removed_tests", Value::int(0))?;
    let _ = method(interp, self_val, "addTests", &[tests])?;
    Ok(Value::none())
}

pub(super) fn base_suite_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cls_str = strclass_str(interp, &cls)?;
    let items = Value::list(interp.collect_iterable(self_val)?);
    let items_str = str_of(interp, &items)?;
    Ok(Value::string(format!("<{cls_str} tests={items_str}>")))
}

pub(super) fn base_suite_eq(
    interp: &mut Interpreter,
    self_val: &Value,
    other: Value,
) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    if !isinstance(interp, &other, &cls)? {
        return Ok(Value::not_implemented());
    }
    let a = Value::list(interp.collect_iterable(self_val)?);
    let b = Value::list(interp.collect_iterable(&other)?);
    Ok(Value::bool_(py_eq(interp, &a, &b)?))
}

pub(super) fn base_suite_iter(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let tests = interp.get_attr(self_val, "_tests")?;
    call(interp, Value::builtin_function("iter"), &[tests])
}

pub(super) fn base_suite_count_test_cases(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let mut cases = interp.get_attr(self_val, "_removed_tests")?;
    for test in interp.collect_iterable(self_val)? {
        if truthy(interp, &test)? {
            let n = method(interp, &test, "countTestCases", &[])?;
            cases = interp.eval_binary(cases, crate::ast::BinaryOp::Add, n)?;
        }
    }
    Ok(cases)
}

pub(super) fn base_suite_add_test(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
) -> Result<Value> {
    if !is_callable(interp, &test)? {
        let r = repr_of(interp, &test)?;
        return Err(type_error(format!("{r} is not callable")));
    }
    if is_type_obj(&test) {
        let tc_cls = with_state(|s| Value::py_class(Rc::clone(&s.test_case_cls)))?;
        let ts_cls = with_state(|s| Value::py_class(Rc::clone(&s.test_suite_cls)))?;
        let pair = Value::tuple(vec![tc_cls, ts_cls]);
        if issubclass(interp, &test, &pair)? {
            return Err(type_error(
                "TestCases and TestSuites must be instantiated before passing them to addTest()",
            ));
        }
    }
    let tests = interp.get_attr(self_val, "_tests")?;
    let _ = method(interp, &tests, "append", &[test])?;
    Ok(Value::none())
}

pub(super) fn base_suite_add_tests(
    interp: &mut Interpreter,
    self_val: &Value,
    tests: Value,
) -> Result<Value> {
    let str_ty = primitive_type("str")?;
    if isinstance(interp, &tests, &str_ty)? {
        return Err(type_error(
            "tests must be an iterable of tests, not a string",
        ));
    }
    for test in interp.collect_iterable(&tests)? {
        let _ = method(interp, self_val, "addTest", &[test])?;
    }
    Ok(Value::none())
}

pub(super) fn base_suite_run(
    interp: &mut Interpreter,
    self_val: &Value,
    result: Value,
) -> Result<Value> {
    let tests = interp.collect_iterable(self_val)?;
    for (index, test) in tests.into_iter().enumerate() {
        if getattr_bool(interp, &result, "shouldStop", false)? {
            break;
        }
        let _ = call(interp, test, std::slice::from_ref(&result))?;
        if getattr_bool(interp, self_val, "_cleanup", true)? {
            let _ = method(
                interp,
                self_val,
                "_removeTestAtIndex",
                &[Value::int(index as i64)],
            )?;
        }
    }
    Ok(result)
}

pub(super) fn base_suite_remove_test_at_index(
    interp: &mut Interpreter,
    self_val: &Value,
    index: Value,
) -> Result<Value> {
    let tests = interp.get_attr(self_val, "_tests")?;
    let test = match try_catch(interp, |interp| interp.eval_index(&tests, index.clone()))? {
        Ok(t) => t,
        Err(caught) if caught.is_builtin("TypeError") => {
            caught.leave();
            return Ok(Value::none());
        }
        Err(caught) => return Err(caught.reraise()),
    };
    if hasattr(interp, &test, "countTestCases")? {
        let n = method(interp, &test, "countTestCases", &[])?;
        let cur = interp.get_attr(self_val, "_removed_tests")?;
        let updated = interp.eval_binary(cur, crate::ast::BinaryOp::Add, n)?;
        setattr_val(interp, self_val, "_removed_tests", updated)?;
    }
    let _ = method(interp, &tests, "__setitem__", &[index, Value::none()])?;
    Ok(Value::none())
}

pub(super) fn base_suite_debug(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    for test in interp.collect_iterable(self_val)? {
        let _ = method(interp, &test, "debug", &[])?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// TestSuite
// ---------------------------------------------------------------------------

pub(super) fn test_suite_run(
    interp: &mut Interpreter,
    self_val: &Value,
    result: Value,
    debug: bool,
) -> Result<Value> {
    let mut top_level = false;
    let entered = getattr_or(interp, &result, "_testRunEntered", Value::bool_(false))?;
    if entered.is_identical_to(&Value::bool_(false)) {
        setattr_val(interp, &result, "_testRunEntered", Value::bool_(true))?;
        top_level = true;
    }

    let tests = interp.collect_iterable(self_val)?;
    for (index, test) in tests.into_iter().enumerate() {
        if getattr_bool(interp, &result, "shouldStop", false)? {
            break;
        }
        if isnotsuite(interp, &test)? {
            let _ = method(
                interp,
                self_val,
                "_tearDownPreviousClass",
                &[test.clone(), result.clone()],
            )?;
            let _ = method(
                interp,
                self_val,
                "_handleModuleFixture",
                &[test.clone(), result.clone()],
            )?;
            let _ = method(
                interp,
                self_val,
                "_handleClassSetUp",
                &[test.clone(), result.clone()],
            )?;
            let test_cls = interp.get_attr(&test, "__class__")?;
            setattr_val(interp, &result, "_previousTestClass", test_cls.clone())?;

            if getattr_bool(interp, &test_cls, "_classSetupFailed", false)?
                || getattr_bool(interp, &result, "_moduleSetUpFailed", false)?
            {
                continue;
            }
        }

        if !debug {
            let _ = call(interp, test, std::slice::from_ref(&result))?;
        } else {
            let _ = method(interp, &test, "debug", &[])?;
        }

        if getattr_bool(interp, self_val, "_cleanup", true)? {
            let _ = method(
                interp,
                self_val,
                "_removeTestAtIndex",
                &[Value::int(index as i64)],
            )?;
        }
    }

    if top_level {
        let _ = method(
            interp,
            self_val,
            "_tearDownPreviousClass",
            &[Value::none(), result.clone()],
        )?;
        let _ = method(
            interp,
            self_val,
            "_handleModuleTearDown",
            std::slice::from_ref(&result),
        )?;
        setattr_val(interp, &result, "_testRunEntered", Value::bool_(false))?;
    }
    Ok(result)
}

pub(super) fn test_suite_debug(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let dbg_cls = with_state(|s| Value::py_class(Rc::clone(&s.debug_result_cls)))?;
    let dbg = call(interp, dbg_cls, &[])?;
    let _ = method(interp, self_val, "run", &[dbg, Value::bool_(true)])?;
    Ok(Value::none())
}

fn is_debug_result(interp: &mut Interpreter, result: &Value) -> Result<bool> {
    let dbg_cls = with_state(|s| Value::py_class(Rc::clone(&s.debug_result_cls)))?;
    isinstance(interp, result, &dbg_cls)
}

pub(super) fn test_suite_handle_class_setup(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    result: Value,
) -> Result<Value> {
    let prev_cls = getattr_or(interp, &result, "_previousTestClass", Value::none())?;
    let cur_cls = interp.get_attr(&test, "__class__")?;
    if py_eq(interp, &cur_cls, &prev_cls)? {
        return Ok(Value::none());
    }
    if getattr_bool(interp, &result, "_moduleSetUpFailed", false)? {
        return Ok(Value::none());
    }
    if getattr_bool(interp, &cur_cls, "__unittest_skip__", false)? {
        return Ok(Value::none());
    }

    let mut failed = false;
    let _ = try_catch(interp, |interp| {
        setattr_val(interp, &cur_cls, "_classSetupFailed", Value::bool_(false))
    });

    let set_up_class = getattr_opt(interp, &cur_cls, "setUpClass")?;
    let do_class_cleanups = getattr_opt(interp, &cur_cls, "doClassCleanups")?;
    if let Some(suc) = set_up_class
        && !suc.is_none()
    {
        call_if_exists(interp, &result, "_setupStdout")?;
        let body_res: Result<()> = (|| {
            let mut class_name_str = String::new();
            match try_catch(interp, |interp| call(interp, suc, &[]))? {
                Ok(_) => {}
                Err(caught) if caught.is_exception() => {
                    if is_debug_result(interp, &result)? {
                        return Err(caught.reraise());
                    }
                    failed = true;
                    let _ = try_catch(interp, |interp| {
                        setattr_val(interp, &cur_cls, "_classSetupFailed", Value::bool_(true))
                    });
                    class_name_str = strclass_str(interp, &cur_cls)?;
                    let cn = Value::string(&class_name_str);
                    caught.handle(interp, |interp, exc, _info| {
                        let _ = method(
                            interp,
                            self_val,
                            "_createClassOrModuleLevelException",
                            &[result.clone(), exc.clone(), Value::string("setUpClass"), cn],
                        )?;
                        Ok(())
                    })?;
                }
                Err(caught) => return Err(caught.reraise()),
            }
            if failed
                && let Some(dcc) = do_class_cleanups
                && !dcc.is_none()
            {
                let _ = call(interp, dcc, &[])?;
                let td_excs = interp.get_attr(&cur_cls, "tearDown_exceptions")?;
                for exc_info in interp.collect_iterable(&td_excs)? {
                    let parts = interp.collect_iterable(&exc_info)?;
                    let exc_val = parts.get(1).cloned().unwrap_or_else(Value::none);
                    let _ = super::support::method_kw(
                        interp,
                        self_val,
                        "_createClassOrModuleLevelException",
                        &[
                            result.clone(),
                            exc_val,
                            Value::string("setUpClass"),
                            Value::string(&class_name_str),
                        ],
                        &[("info", exc_info)],
                    )?;
                }
            }
            Ok(())
        })();
        let restore_res = call_if_exists(interp, &result, "_restoreStdout");
        body_res?;
        restore_res?;
    }
    Ok(Value::none())
}

pub(super) fn test_suite_get_previous_module(
    interp: &mut Interpreter,
    result: &Value,
) -> Result<Value> {
    let prev_cls = getattr_or(interp, result, "_previousTestClass", Value::none())?;
    if !prev_cls.is_none() {
        return interp.get_attr(&prev_cls, "__module__");
    }
    Ok(Value::none())
}

pub(super) fn test_suite_handle_module_fixture(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    result: Value,
) -> Result<Value> {
    let prev_mod = method(
        interp,
        self_val,
        "_get_previous_module",
        std::slice::from_ref(&result),
    )?;
    let test_cls = interp.get_attr(&test, "__class__")?;
    let cur_mod = interp.get_attr(&test_cls, "__module__")?;
    if py_eq(interp, &cur_mod, &prev_mod)? {
        return Ok(Value::none());
    }

    let _ = method(
        interp,
        self_val,
        "_handleModuleTearDown",
        std::slice::from_ref(&result),
    )?;
    setattr_val(interp, &result, "_moduleSetUpFailed", Value::bool_(false))?;

    let sys_mod = interp.load_module("sys")?;
    let modules = interp.get_attr(&sys_mod, "modules")?;
    let module = match try_catch(interp, |interp| {
        interp.eval_index(&modules, cur_mod.clone())
    })? {
        Ok(m) => m,
        Err(caught) if caught.is_builtin("KeyError") => {
            caught.leave();
            return Ok(Value::none());
        }
        Err(caught) => return Err(caught.reraise()),
    };

    if let Some(sum) = getattr_opt(interp, &module, "setUpModule")?
        && !sum.is_none()
    {
        call_if_exists(interp, &result, "_setupStdout")?;
        let body_res: Result<()> = (|| {
            match try_catch(interp, |interp| call(interp, sum, &[]))? {
                Ok(_) => {}
                Err(caught) if caught.is_exception() => {
                    if is_debug_result(interp, &result)? {
                        return Err(caught.reraise());
                    }
                    setattr_val(interp, &result, "_moduleSetUpFailed", Value::bool_(true))?;
                    caught.handle(interp, |interp, exc, _info| {
                        let _ = method(
                            interp,
                            self_val,
                            "_createClassOrModuleLevelException",
                            &[
                                result.clone(),
                                exc.clone(),
                                Value::string("setUpModule"),
                                cur_mod.clone(),
                            ],
                        )?;
                        Ok(())
                    })?;
                }
                Err(caught) => return Err(caught.reraise()),
            }
            if getattr_bool(interp, &result, "_moduleSetUpFailed", false)? {
                match try_catch(interp, do_module_cleanups)? {
                    Ok(_) => {}
                    Err(caught) if caught.is_exception() => {
                        caught.handle(interp, |interp, exc, _info| {
                            let _ = method(
                                interp,
                                self_val,
                                "_createClassOrModuleLevelException",
                                &[
                                    result.clone(),
                                    exc.clone(),
                                    Value::string("setUpModule"),
                                    cur_mod.clone(),
                                ],
                            )?;
                            Ok(())
                        })?;
                    }
                    Err(caught) => return Err(caught.reraise()),
                }
            }
            Ok(())
        })();
        let restore_res = call_if_exists(interp, &result, "_restoreStdout");
        body_res?;
        restore_res?;
    }
    Ok(Value::none())
}

pub(super) fn test_suite_create_class_or_module_exc(
    interp: &mut Interpreter,
    self_val: &Value,
    result: Value,
    exc: Value,
    method_name: Value,
    parent: Value,
    info: Value,
) -> Result<Value> {
    let mn = str_of(interp, &method_name)?;
    let p = str_of(interp, &parent)?;
    let error_name = Value::string(format!("{mn} ({p})"));
    method(
        interp,
        self_val,
        "_addClassOrModuleLevelException",
        &[result, exc, error_name, info],
    )
}

pub(super) fn test_suite_add_class_or_module_exc(
    interp: &mut Interpreter,
    result: Value,
    exception: Value,
    error_name: Value,
    info: Value,
) -> Result<Value> {
    let eh_cls = with_state(|s| Value::py_class(Rc::clone(&s.error_holder_cls)))?;
    let error = call(interp, eh_cls, &[error_name])?;
    let skip_cls = with_state(|s| Value::py_class(Rc::clone(&s.skip_test_cls)))?;
    let add_skip = getattr_opt(interp, &result, "addSkip")?;
    if let Some(add_skip_fn) = add_skip
        && !add_skip_fn.is_none()
        && isinstance(interp, &exception, &skip_cls)?
    {
        let reason = Value::string(str_of(interp, &exception)?);
        let _ = call(interp, add_skip_fn, &[error, reason])?;
    } else {
        let exc_info = if !truthy(interp, &info)? {
            let sys_mod = interp.load_module("sys")?;
            method(interp, &sys_mod, "exc_info", &[])?
        } else {
            info
        };
        let _ = method(interp, &result, "addError", &[error, exc_info])?;
    }
    Ok(Value::none())
}

pub(super) fn test_suite_handle_module_teardown(
    interp: &mut Interpreter,
    self_val: &Value,
    result: Value,
) -> Result<Value> {
    let prev_mod = method(
        interp,
        self_val,
        "_get_previous_module",
        std::slice::from_ref(&result),
    )?;
    if prev_mod.is_none() {
        return Ok(Value::none());
    }
    if getattr_bool(interp, &result, "_moduleSetUpFailed", false)? {
        return Ok(Value::none());
    }

    let sys_mod = interp.load_module("sys")?;
    let modules = interp.get_attr(&sys_mod, "modules")?;
    let module = match try_catch(interp, |interp| {
        interp.eval_index(&modules, prev_mod.clone())
    })? {
        Ok(m) => m,
        Err(caught) if caught.is_builtin("KeyError") => {
            caught.leave();
            return Ok(Value::none());
        }
        Err(caught) => return Err(caught.reraise()),
    };

    call_if_exists(interp, &result, "_setupStdout")?;
    let body_res: Result<()> = (|| {
        if let Some(tdm) = getattr_opt(interp, &module, "tearDownModule")?
            && !tdm.is_none()
        {
            match try_catch(interp, |interp| call(interp, tdm, &[]))? {
                Ok(_) => {}
                Err(caught) if caught.is_exception() => {
                    if is_debug_result(interp, &result)? {
                        return Err(caught.reraise());
                    }
                    caught.handle(interp, |interp, exc, _info| {
                        let _ = method(
                            interp,
                            self_val,
                            "_createClassOrModuleLevelException",
                            &[
                                result.clone(),
                                exc.clone(),
                                Value::string("tearDownModule"),
                                prev_mod.clone(),
                            ],
                        )?;
                        Ok(())
                    })?;
                }
                Err(caught) => return Err(caught.reraise()),
            }
        }
        match try_catch(interp, do_module_cleanups)? {
            Ok(_) => {}
            Err(caught) if caught.is_exception() => {
                if is_debug_result(interp, &result)? {
                    return Err(caught.reraise());
                }
                caught.handle(interp, |interp, exc, _info| {
                    let _ = method(
                        interp,
                        self_val,
                        "_createClassOrModuleLevelException",
                        &[
                            result.clone(),
                            exc.clone(),
                            Value::string("tearDownModule"),
                            prev_mod.clone(),
                        ],
                    )?;
                    Ok(())
                })?;
            }
            Err(caught) => return Err(caught.reraise()),
        }
        Ok(())
    })();
    let restore_res = call_if_exists(interp, &result, "_restoreStdout");
    body_res?;
    restore_res?;
    Ok(Value::none())
}

pub(super) fn test_suite_teardown_previous_class(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    result: Value,
) -> Result<Value> {
    let prev_cls = getattr_or(interp, &result, "_previousTestClass", Value::none())?;
    let cur_cls = interp.get_attr(&test, "__class__")?;
    if prev_cls.is_none() || py_eq(interp, &cur_cls, &prev_cls)? {
        return Ok(Value::none());
    }
    if getattr_bool(interp, &prev_cls, "_classSetupFailed", false)? {
        return Ok(Value::none());
    }
    if getattr_bool(interp, &result, "_moduleSetUpFailed", false)? {
        return Ok(Value::none());
    }
    if getattr_bool(interp, &prev_cls, "__unittest_skip__", false)? {
        return Ok(Value::none());
    }

    let tear_down_class = getattr_opt(interp, &prev_cls, "tearDownClass")?;
    let do_class_cleanups = getattr_opt(interp, &prev_cls, "doClassCleanups")?;
    let has_tdc = tear_down_class.as_ref().is_some_and(|v| !v.is_none());
    let has_dcc = do_class_cleanups.as_ref().is_some_and(|v| !v.is_none());
    if !has_tdc && !has_dcc {
        return Ok(Value::none());
    }

    call_if_exists(interp, &result, "_setupStdout")?;
    let body_res: Result<()> = (|| {
        if let Some(tdc) = tear_down_class
            && !tdc.is_none()
        {
            match try_catch(interp, |interp| call(interp, tdc, &[]))? {
                Ok(_) => {}
                Err(caught) if caught.is_exception() => {
                    if is_debug_result(interp, &result)? {
                        return Err(caught.reraise());
                    }
                    let class_name = Value::string(strclass_str(interp, &prev_cls)?);
                    caught.handle(interp, |interp, exc, _info| {
                        let _ = method(
                            interp,
                            self_val,
                            "_createClassOrModuleLevelException",
                            &[
                                result.clone(),
                                exc.clone(),
                                Value::string("tearDownClass"),
                                class_name,
                            ],
                        )?;
                        Ok(())
                    })?;
                }
                Err(caught) => return Err(caught.reraise()),
            }
        }
        if let Some(dcc) = do_class_cleanups
            && !dcc.is_none()
        {
            let _ = call(interp, dcc, &[])?;
            let td_excs = interp.get_attr(&prev_cls, "tearDown_exceptions")?;
            for exc_info in interp.collect_iterable(&td_excs)? {
                let parts = interp.collect_iterable(&exc_info)?;
                let exc_val = parts.get(1).cloned().unwrap_or_else(Value::none);
                if is_debug_result(interp, &result)? {
                    return Err(crate::error::PyError::raised(exc_val));
                }
                let class_name = Value::string(strclass_str(interp, &prev_cls)?);
                let _ = super::support::method_kw(
                    interp,
                    self_val,
                    "_createClassOrModuleLevelException",
                    &[
                        result.clone(),
                        exc_val,
                        Value::string("tearDownClass"),
                        class_name,
                    ],
                    &[("info", exc_info)],
                )?;
            }
        }
        Ok(())
    })();
    let restore_res = call_if_exists(interp, &result, "_restoreStdout");
    body_res?;
    restore_res?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _ErrorHolder
// ---------------------------------------------------------------------------

pub(super) fn error_holder_init(
    interp: &mut Interpreter,
    self_val: &Value,
    description: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "description", description)?;
    Ok(Value::none())
}

pub(super) fn error_holder_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let desc = interp.get_attr(self_val, "description")?;
    let r = repr_of(interp, &desc)?;
    Ok(Value::string(format!("<ErrorHolder description={r}>")))
}
