//! Native Rust implementation of `unittest.result`.

use std::collections::HashSet;
use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    call, call_kw, descriptor_get_method, getattr_bool, getattr_opt, getattr_or, hasattr,
    issubclass, make_bare_instance, method, py_contains, py_id, py_len, setattr_val, str_of,
    truthy, try_catch, type_error, type_of, update_wrapper_attrs, with_state,
};
use super::util::strclass_str;

pub(super) const STDOUT_LINE: &str = "\nStdout:\n%s";
pub(super) const STDERR_LINE: &str = "\nStderr:\n%s";

/// `unittest.result.failfast(method)` decorator.
pub(super) fn failfast_decorator(interp: &mut Interpreter, method_fn: Value) -> Result<Value> {
    let wrapper_cls = with_state(|s| Rc::clone(&s.failfast_wrapper_cls))?;
    let wrapper = make_bare_instance(&wrapper_cls);
    setattr_val(interp, &wrapper, "_method", method_fn.clone())?;
    update_wrapper_attrs(interp, &wrapper, &method_fn)?;
    Ok(wrapper)
}

/// `_FailfastWrapper.__call__(self, target, *args, **kw)`.
pub(super) fn failfast_wrapper_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = args
        .first()
        .map(|a| a.value.clone())
        .ok_or_else(|| type_error("missing wrapper self"))?;
    let wrapped = interp.get_attr(&self_val, "_method")?;
    if let Some(target_arg) = args.get(1)
        && target_arg.name.is_none()
        && getattr_bool(interp, &target_arg.value, "failfast", false)?
    {
        let _ = method(interp, &target_arg.value, "stop", &[])?;
    }
    interp.call_function_expanded(wrapped, &args[1..])
}

/// `_FailfastWrapper.__get__(self, obj, objtype=None)`.
pub(super) fn failfast_wrapper_get(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: &Value,
) -> Result<Value> {
    descriptor_get_method(interp, self_val, obj)
}

// ---------------------------------------------------------------------------
// TestResult methods
// ---------------------------------------------------------------------------

pub(super) fn test_result_init(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let sys_mod = interp.load_module("sys")?;
    let stdout = interp.get_attr(&sys_mod, "stdout")?;
    let stderr = interp.get_attr(&sys_mod, "stderr")?;

    setattr_val(interp, self_val, "failfast", Value::bool_(false))?;
    setattr_val(interp, self_val, "failures", Value::list(Vec::new()))?;
    setattr_val(interp, self_val, "errors", Value::list(Vec::new()))?;
    setattr_val(interp, self_val, "testsRun", Value::int(0))?;
    setattr_val(interp, self_val, "skipped", Value::list(Vec::new()))?;
    setattr_val(
        interp,
        self_val,
        "expectedFailures",
        Value::list(Vec::new()),
    )?;
    setattr_val(
        interp,
        self_val,
        "unexpectedSuccesses",
        Value::list(Vec::new()),
    )?;
    setattr_val(
        interp,
        self_val,
        "collectedDurations",
        Value::list(Vec::new()),
    )?;
    setattr_val(interp, self_val, "shouldStop", Value::bool_(false))?;
    setattr_val(interp, self_val, "buffer", Value::bool_(false))?;
    setattr_val(interp, self_val, "tb_locals", Value::bool_(false))?;
    setattr_val(interp, self_val, "_stdout_buffer", Value::none())?;
    setattr_val(interp, self_val, "_stderr_buffer", Value::none())?;
    setattr_val(interp, self_val, "_original_stdout", stdout)?;
    setattr_val(interp, self_val, "_original_stderr", stderr)?;
    setattr_val(interp, self_val, "_mirrorOutput", Value::bool_(false))?;
    Ok(Value::none())
}

pub(super) fn test_result_start_test(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cur = interp.get_attr(self_val, "testsRun")?;
    let next = interp.eval_binary(cur, crate::ast::BinaryOp::Add, Value::int(1))?;
    setattr_val(interp, self_val, "testsRun", next)?;
    setattr_val(interp, self_val, "_mirrorOutput", Value::bool_(false))?;
    let _ = method(interp, self_val, "_setupStdout", &[])?;
    Ok(Value::none())
}

pub(super) fn test_result_setup_stdout(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    if getattr_bool(interp, self_val, "buffer", false)? {
        let stderr_buf = interp.get_attr(self_val, "_stderr_buffer")?;
        let (stdout_buf, stderr_buf) = if stderr_buf.is_none() {
            let io_mod = interp.load_module("io")?;
            let string_io = interp.get_attr(&io_mod, "StringIO")?;
            let err_b = call(interp, string_io.clone(), &[])?;
            let out_b = call(interp, string_io, &[])?;
            setattr_val(interp, self_val, "_stderr_buffer", err_b.clone())?;
            setattr_val(interp, self_val, "_stdout_buffer", out_b.clone())?;
            (out_b, err_b)
        } else {
            let out_b = interp.get_attr(self_val, "_stdout_buffer")?;
            (out_b, stderr_buf)
        };
        let sys_mod = interp.load_module("sys")?;
        setattr_val(interp, &sys_mod, "stdout", stdout_buf)?;
        setattr_val(interp, &sys_mod, "stderr", stderr_buf)?;
    }
    Ok(Value::none())
}

pub(super) fn test_result_stop_test(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let _ = method(interp, self_val, "_restoreStdout", &[])?;
    setattr_val(interp, self_val, "_mirrorOutput", Value::bool_(false))?;
    Ok(Value::none())
}

pub(super) fn test_result_restore_stdout(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    if getattr_bool(interp, self_val, "buffer", false)? {
        let sys_mod = interp.load_module("sys")?;
        if getattr_bool(interp, self_val, "_mirrorOutput", false)? {
            let cur_stdout = interp.get_attr(&sys_mod, "stdout")?;
            let cur_stderr = interp.get_attr(&sys_mod, "stderr")?;
            let output_val = method(interp, &cur_stdout, "getvalue", &[])?;
            let error_val = method(interp, &cur_stderr, "getvalue", &[])?;
            let mut output = str_of(interp, &output_val)?;
            let mut error = str_of(interp, &error_val)?;
            if !output.is_empty() {
                if !output.ends_with('\n') {
                    output.push('\n');
                }
                let orig_out = interp.get_attr(self_val, "_original_stdout")?;
                let formatted = format!("\nStdout:\n{output}");
                let _ = method(interp, &orig_out, "write", &[Value::string(formatted)])?;
            }
            if !error.is_empty() {
                if !error.ends_with('\n') {
                    error.push('\n');
                }
                let orig_err = interp.get_attr(self_val, "_original_stderr")?;
                let formatted = format!("\nStderr:\n{error}");
                let _ = method(interp, &orig_err, "write", &[Value::string(formatted)])?;
            }
        }
        let orig_out = interp.get_attr(self_val, "_original_stdout")?;
        let orig_err = interp.get_attr(self_val, "_original_stderr")?;
        setattr_val(interp, &sys_mod, "stdout", orig_out)?;
        setattr_val(interp, &sys_mod, "stderr", orig_err)?;
        let out_buf = interp.get_attr(self_val, "_stdout_buffer")?;
        let err_buf = interp.get_attr(self_val, "_stderr_buffer")?;
        if !out_buf.is_none() {
            let _ = method(interp, &out_buf, "seek", &[Value::int(0)])?;
            let _ = method(interp, &out_buf, "truncate", &[])?;
        }
        if !err_buf.is_none() {
            let _ = method(interp, &err_buf, "seek", &[Value::int(0)])?;
            let _ = method(interp, &err_buf, "truncate", &[])?;
        }
    }
    Ok(Value::none())
}

pub(super) fn test_result_add_error(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    err: Value,
) -> Result<Value> {
    if getattr_bool(interp, self_val, "failfast", false)? {
        let _ = method(interp, self_val, "stop", &[])?;
    }
    let formatted = method(
        interp,
        self_val,
        "_exc_info_to_string",
        &[err, test.clone()],
    )?;
    let errors = interp.get_attr(self_val, "errors")?;
    let _ = method(
        interp,
        &errors,
        "append",
        &[Value::tuple(vec![test, formatted])],
    )?;
    setattr_val(interp, self_val, "_mirrorOutput", Value::bool_(true))?;
    Ok(Value::none())
}

pub(super) fn test_result_add_failure(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    err: Value,
) -> Result<Value> {
    if getattr_bool(interp, self_val, "failfast", false)? {
        let _ = method(interp, self_val, "stop", &[])?;
    }
    let formatted = method(
        interp,
        self_val,
        "_exc_info_to_string",
        &[err, test.clone()],
    )?;
    let failures = interp.get_attr(self_val, "failures")?;
    let _ = method(
        interp,
        &failures,
        "append",
        &[Value::tuple(vec![test, formatted])],
    )?;
    setattr_val(interp, self_val, "_mirrorOutput", Value::bool_(true))?;
    Ok(Value::none())
}

pub(super) fn test_result_add_subtest(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    subtest: Value,
    err: Value,
) -> Result<Value> {
    if !err.is_none() {
        if getattr_bool(interp, self_val, "failfast", false)? {
            let _ = method(interp, self_val, "stop", &[])?;
        }
        let err_items = interp.collect_iterable(&err)?;
        let exc_type = err_items.first().cloned().unwrap_or_else(Value::none);
        let failure_exc = interp.get_attr(&test, "failureException")?;
        let target_list = if issubclass(interp, &exc_type, &failure_exc)? {
            interp.get_attr(self_val, "failures")?
        } else {
            interp.get_attr(self_val, "errors")?
        };
        let formatted = method(interp, self_val, "_exc_info_to_string", &[err, test])?;
        let _ = method(
            interp,
            &target_list,
            "append",
            &[Value::tuple(vec![subtest, formatted])],
        )?;
        setattr_val(interp, self_val, "_mirrorOutput", Value::bool_(true))?;
    }
    Ok(Value::none())
}

pub(super) fn test_result_add_skip(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    reason: Value,
) -> Result<Value> {
    let skipped = interp.get_attr(self_val, "skipped")?;
    let _ = method(
        interp,
        &skipped,
        "append",
        &[Value::tuple(vec![test, reason])],
    )?;
    Ok(Value::none())
}

pub(super) fn test_result_add_expected_failure(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    err: Value,
) -> Result<Value> {
    let formatted = method(
        interp,
        self_val,
        "_exc_info_to_string",
        &[err, test.clone()],
    )?;
    let ef = interp.get_attr(self_val, "expectedFailures")?;
    let _ = method(
        interp,
        &ef,
        "append",
        &[Value::tuple(vec![test, formatted])],
    )?;
    Ok(Value::none())
}

pub(super) fn test_result_add_unexpected_success(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
) -> Result<Value> {
    if getattr_bool(interp, self_val, "failfast", false)? {
        let _ = method(interp, self_val, "stop", &[])?;
    }
    let us = interp.get_attr(self_val, "unexpectedSuccesses")?;
    let _ = method(interp, &us, "append", &[test])?;
    Ok(Value::none())
}

pub(super) fn test_result_add_duration(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    elapsed: Value,
) -> Result<Value> {
    if let Some(durations) = getattr_opt(interp, self_val, "collectedDurations")? {
        let test_str = str_of(interp, &test)?;
        let _ = method(
            interp,
            &durations,
            "append",
            &[Value::tuple(vec![Value::string(test_str), elapsed])],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn test_result_was_successful(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let failures = interp.get_attr(self_val, "failures")?;
    let errors = interp.get_attr(self_val, "errors")?;
    if py_len(interp, &failures)? != 0 || py_len(interp, &errors)? != 0 {
        return Ok(Value::bool_(false));
    }
    if hasattr(interp, self_val, "unexpectedSuccesses")? {
        let us = interp.get_attr(self_val, "unexpectedSuccesses")?;
        if py_len(interp, &us)? != 0 {
            return Ok(Value::bool_(false));
        }
    }
    Ok(Value::bool_(true))
}

pub(super) fn test_result_stop(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    setattr_val(interp, self_val, "shouldStop", Value::bool_(true))?;
    Ok(Value::none())
}

pub(super) fn test_result_exc_info_to_string(
    interp: &mut Interpreter,
    self_val: &Value,
    err: Value,
    test: Value,
) -> Result<Value> {
    let parts = interp.collect_iterable(&err)?;
    if parts.len() != 3 {
        return Err(value_error("exc_info must be a 3-tuple"));
    }
    let exctype = parts[0].clone();
    let value = parts[1].clone();
    let tb = parts[2].clone();

    let cleaned = method(
        interp,
        self_val,
        "_clean_tracebacks",
        &[exctype.clone(), value.clone(), tb, test],
    )?;
    let cleaned_parts = interp.collect_iterable(&cleaned)?;
    let clean_tb = cleaned_parts.first().cloned().unwrap_or_else(Value::none);
    let limit = cleaned_parts.get(1).cloned().unwrap_or_else(Value::none);

    let tb_locals = getattr_or(interp, self_val, "tb_locals", Value::bool_(false))?;
    let tb_mod = interp.load_module("traceback")?;
    let tb_exc_cls = interp.get_attr(&tb_mod, "TracebackException")?;
    let tb_e = call_kw(
        interp,
        tb_exc_cls,
        &[exctype, value, clean_tb],
        &[
            ("limit", limit),
            ("capture_locals", tb_locals),
            ("compact", Value::bool_(true)),
        ],
    )?;
    let fmt_iter = method(interp, &tb_e, "format", &[])?;
    let mut msg_lines = Vec::new();
    for line in interp.collect_iterable(&fmt_iter)? {
        msg_lines.push(str_of(interp, &line)?);
    }

    if getattr_bool(interp, self_val, "buffer", false)? {
        let sys_mod = interp.load_module("sys")?;
        let cur_out = interp.get_attr(&sys_mod, "stdout")?;
        let cur_err = interp.get_attr(&sys_mod, "stderr")?;
        if let Some(gv) = getattr_opt(interp, &cur_out, "getvalue")? {
            let out_val = call(interp, gv, &[])?;
            let mut output = str_of(interp, &out_val)?;
            if !output.is_empty() {
                if !output.ends_with('\n') {
                    output.push('\n');
                }
                msg_lines.push(format!("\nStdout:\n{output}"));
            }
        }
        if let Some(gv) = getattr_opt(interp, &cur_err, "getvalue")? {
            let err_val = call(interp, gv, &[])?;
            let mut error = str_of(interp, &err_val)?;
            if !error.is_empty() {
                if !error.ends_with('\n') {
                    error.push('\n');
                }
                msg_lines.push(format!("\nStderr:\n{error}"));
            }
        }
    }

    Ok(Value::string(msg_lines.concat()))
}

pub(super) fn test_result_clean_tracebacks(
    interp: &mut Interpreter,
    self_val: &Value,
    exctype: Value,
    value: Value,
    tb: Value,
    test: Value,
) -> Result<Value> {
    let mut ret = Value::none();
    let mut ret_limit = Value::none();
    let mut first = true;
    let mut excs = vec![(exctype, value.clone(), tb)];
    let mut seen: HashSet<i64> = HashSet::new();
    if let Ok(id_v) = py_id(interp, &value)
        && let crate::value::ValueKind::Int(id_int) = id_v.kind()
    {
        seen.insert(id_int);
    }
    let test_fail_exc = getattr_opt(interp, &test, "failureException")?;

    while let Some((et, val, mut cur_tb)) = excs.pop() {
        while truthy(interp, &cur_tb)? {
            let rel = method(
                interp,
                self_val,
                "_is_relevant_tb_level",
                std::slice::from_ref(&cur_tb),
            )?;
            if !truthy(interp, &rel)? {
                break;
            }
            cur_tb = getattr_or(interp, &cur_tb, "tb_next", Value::none())?;
        }

        let limit = if let Some(ref fexc) = test_fail_exc
            && et.is_identical_to(fexc)
        {
            method(
                interp,
                self_val,
                "_remove_unittest_tb_frames",
                std::slice::from_ref(&cur_tb),
            )?
        } else {
            Value::none()
        };

        if first {
            ret = cur_tb;
            ret_limit = limit;
            first = false;
        } else if !val.is_none() {
            let _ = try_catch(interp, |interp| {
                setattr_val(interp, &val, "__traceback__", cur_tb)
            });
        }

        if !val.is_none() {
            for attr in ["__cause__", "__context__"] {
                if let Some(c) = getattr_opt(interp, &val, attr)?
                    && !c.is_none()
                {
                    let cid = match py_id(interp, &c)?.kind() {
                        crate::value::ValueKind::Int(n) => n,
                        _ => 0,
                    };
                    if seen.insert(cid) {
                        let c_type = type_of(&c);
                        let c_tb = getattr_or(interp, &c, "__traceback__", Value::none())?;
                        excs.push((c_type, c, c_tb));
                    }
                }
            }
        }
    }

    Ok(Value::tuple(vec![ret, ret_limit]))
}

pub(super) fn test_result_is_relevant_tb_level(
    interp: &mut Interpreter,
    tb: &Value,
) -> Result<Value> {
    let Some(frame) = getattr_opt(interp, tb, "tb_frame")? else {
        return Ok(Value::bool_(false));
    };
    if frame.is_none() {
        return Ok(Value::bool_(false));
    }
    let Some(f_globals) = getattr_opt(interp, &frame, "f_globals")? else {
        return Ok(Value::bool_(false));
    };
    if f_globals.is_none() {
        return Ok(Value::bool_(false));
    }
    Ok(Value::bool_(py_contains(
        interp,
        &Value::string("__unittest"),
        &f_globals,
    )?))
}

pub(super) fn test_result_remove_unittest_tb_frames(
    interp: &mut Interpreter,
    self_val: &Value,
    mut tb: Value,
) -> Result<Value> {
    let mut prev: Option<Value> = None;
    let mut length: i64 = 0;
    while truthy(interp, &tb)? {
        let rel = method(
            interp,
            self_val,
            "_is_relevant_tb_level",
            std::slice::from_ref(&tb),
        )?;
        if truthy(interp, &rel)? {
            break;
        }
        prev = Some(tb.clone());
        length += 1;
        tb = getattr_or(interp, &tb, "tb_next", Value::none())?;
    }
    if let Some(prev_tb) = prev
        && truthy(interp, &tb)?
    {
        match try_catch(interp, |interp| {
            setattr_val(interp, &prev_tb, "tb_next", Value::none())
        })? {
            Ok(()) => {}
            Err(caught)
                if caught.is_builtin("AttributeError") || caught.is_builtin("TypeError") =>
            {
                caught.leave();
                return Ok(Value::int(length));
            }
            Err(caught) => return Err(caught.reraise()),
        }
    }
    Ok(Value::none())
}

pub(super) fn test_result_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cls_name = strclass_str(interp, &cls)?;
    let tests_run = interp.get_attr(self_val, "testsRun")?;
    let run_str = str_of(interp, &tests_run)?;
    let errors_val = interp.get_attr(self_val, "errors")?;
    let failures_val = interp.get_attr(self_val, "failures")?;
    let errors_len = py_len(interp, &errors_val)?;
    let failures_len = py_len(interp, &failures_val)?;
    Ok(Value::string(format!(
        "<{cls_name} run={run_str} errors={errors_len} failures={failures_len}>"
    )))
}

fn value_error(msg: &str) -> crate::error::PyError {
    super::support::value_error(msg)
}
