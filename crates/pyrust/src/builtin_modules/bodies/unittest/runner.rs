//! Native Rust implementation of `unittest.runner` (`_WritelnDecorator`,
//! `TextTestResult`, `TextTestRunner`).

use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

use super::signals::register_result;
use super::support::{
    call, call_kw, getattr_bool, getattr_opt, getattr_or, hasattr, isinstance, issubclass, method,
    py_gt, py_len, repr_of, setattr_val, str_of, super_of, truthy, try_catch, with_cm, with_state,
};

// ---------------------------------------------------------------------------
// _WritelnDecorator
// ---------------------------------------------------------------------------

pub(super) fn writeln_init(
    interp: &mut Interpreter,
    self_val: &Value,
    stream: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "stream", stream)?;
    Ok(Value::none())
}

pub(super) fn writeln_getattr(
    interp: &mut Interpreter,
    self_val: &Value,
    attr: Value,
) -> Result<Value> {
    let attr_s = str_of(interp, &attr)?;
    if attr_s == "stream" || attr_s == "__getstate__" {
        return Err(PyError::attribute_error(
            attr_s.clone(),
            Some(attr_s),
            Some(self_val.clone()),
        ));
    }
    let stream = interp.get_attr(self_val, "stream")?;
    interp.get_attr(&stream, &attr_s)
}

pub(super) fn writeln_writeln(
    interp: &mut Interpreter,
    self_val: &Value,
    arg: Value,
) -> Result<Value> {
    if truthy(interp, &arg)? {
        let _ = method(interp, self_val, "write", &[arg])?;
    }
    let _ = method(interp, self_val, "write", &[Value::string("\n")])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// TextTestResult
// ---------------------------------------------------------------------------

pub(super) fn text_result_init(
    interp: &mut Interpreter,
    self_val: &Value,
    stream: Value,
    descriptions: Value,
    verbosity: Value,
    durations: Value,
) -> Result<Value> {
    let ttr_cls = with_state(|s| Rc::clone(&s.text_test_result_cls))?;
    let sup = super_of(interp, &ttr_cls, self_val)?;
    let _ = method(
        interp,
        &sup,
        "__init__",
        &[stream.clone(), descriptions.clone(), verbosity.clone()],
    )?;
    setattr_val(interp, self_val, "stream", stream)?;
    let show_all = py_gt(interp, &verbosity, &Value::int(1))?;
    let dots = super::support::py_eq(interp, &verbosity, &Value::int(1))?;
    setattr_val(interp, self_val, "showAll", Value::bool_(show_all))?;
    setattr_val(interp, self_val, "dots", Value::bool_(dots))?;
    setattr_val(interp, self_val, "descriptions", descriptions)?;
    setattr_val(interp, self_val, "_newline", Value::bool_(true))?;
    setattr_val(interp, self_val, "durations", durations)?;
    Ok(Value::none())
}

pub(super) fn text_result_get_description(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
) -> Result<Value> {
    let doc_first_line = method(interp, &test, "shortDescription", &[])?;
    let descs = getattr_bool(interp, self_val, "descriptions", false)?;
    let test_str = str_of(interp, &test)?;
    if descs && truthy(interp, &doc_first_line)? {
        let doc_s = str_of(interp, &doc_first_line)?;
        Ok(Value::string(format!("{test_str}\n{doc_s}")))
    } else {
        Ok(Value::string(test_str))
    }
}

pub(super) fn text_result_start_test(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
) -> Result<Value> {
    let ttr_cls = with_state(|s| Rc::clone(&s.text_test_result_cls))?;
    let sup = super_of(interp, &ttr_cls, self_val)?;
    let _ = method(interp, &sup, "startTest", std::slice::from_ref(&test))?;
    if getattr_bool(interp, self_val, "showAll", false)? {
        let stream = interp.get_attr(self_val, "stream")?;
        let desc = method(interp, self_val, "getDescription", &[test])?;
        let _ = method(interp, &stream, "write", &[desc])?;
        let _ = method(interp, &stream, "write", &[Value::string(" ... ")])?;
        let _ = method(interp, &stream, "flush", &[])?;
        setattr_val(interp, self_val, "_newline", Value::bool_(false))?;
    }
    Ok(Value::none())
}

pub(super) fn text_result_write_status(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    status: Value,
) -> Result<Value> {
    let subtest_cls = with_state(|s| Value::py_class(Rc::clone(&s.subtest_cls)))?;
    let is_subtest = isinstance(interp, &test, &subtest_cls)?;
    let newline = getattr_bool(interp, self_val, "_newline", true)?;
    let stream = interp.get_attr(self_val, "stream")?;
    if is_subtest || newline {
        if !newline {
            let _ = method(interp, &stream, "writeln", &[])?;
        }
        if is_subtest {
            let _ = method(interp, &stream, "write", &[Value::string("  ")])?;
        }
        let desc = method(interp, self_val, "getDescription", &[test])?;
        let _ = method(interp, &stream, "write", &[desc])?;
        let _ = method(interp, &stream, "write", &[Value::string(" ... ")])?;
    }
    let _ = method(interp, &stream, "writeln", &[status])?;
    let _ = method(interp, &stream, "flush", &[])?;
    setattr_val(interp, self_val, "_newline", Value::bool_(true))?;
    Ok(Value::none())
}

pub(super) fn text_result_add_subtest(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    subtest: Value,
    err: Value,
) -> Result<Value> {
    if !err.is_none() {
        let parts = interp.collect_iterable(&err)?;
        let exc_type = parts.first().cloned().unwrap_or_else(Value::none);
        let fail_exc = interp.get_attr(&subtest, "failureException")?;
        let is_fail = issubclass(interp, &exc_type, &fail_exc)?;
        if getattr_bool(interp, self_val, "showAll", false)? {
            let status = if is_fail { "FAIL" } else { "ERROR" };
            let _ = method(
                interp,
                self_val,
                "_write_status",
                &[subtest.clone(), Value::string(status)],
            )?;
        } else if getattr_bool(interp, self_val, "dots", false)? {
            let stream = interp.get_attr(self_val, "stream")?;
            let ch = if is_fail { "F" } else { "E" };
            let _ = method(interp, &stream, "write", &[Value::string(ch)])?;
            let _ = method(interp, &stream, "flush", &[])?;
        }
    }
    let ttr_cls = with_state(|s| Rc::clone(&s.text_test_result_cls))?;
    let sup = super_of(interp, &ttr_cls, self_val)?;
    method(interp, &sup, "addSubTest", &[test, subtest, err])
}

pub(super) fn text_result_add_success(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
) -> Result<Value> {
    let ttr_cls = with_state(|s| Rc::clone(&s.text_test_result_cls))?;
    let sup = super_of(interp, &ttr_cls, self_val)?;
    let _ = method(interp, &sup, "addSuccess", std::slice::from_ref(&test))?;
    if getattr_bool(interp, self_val, "showAll", false)? {
        let _ = method(
            interp,
            self_val,
            "_write_status",
            &[test, Value::string("ok")],
        )?;
    } else if getattr_bool(interp, self_val, "dots", false)? {
        let stream = interp.get_attr(self_val, "stream")?;
        let _ = method(interp, &stream, "write", &[Value::string(".")])?;
        let _ = method(interp, &stream, "flush", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn text_result_add_error(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    err: Value,
) -> Result<Value> {
    let ttr_cls = with_state(|s| Rc::clone(&s.text_test_result_cls))?;
    let sup = super_of(interp, &ttr_cls, self_val)?;
    let _ = method(interp, &sup, "addError", &[test.clone(), err])?;
    if getattr_bool(interp, self_val, "showAll", false)? {
        let _ = method(
            interp,
            self_val,
            "_write_status",
            &[test, Value::string("ERROR")],
        )?;
    } else if getattr_bool(interp, self_val, "dots", false)? {
        let stream = interp.get_attr(self_val, "stream")?;
        let _ = method(interp, &stream, "write", &[Value::string("E")])?;
        let _ = method(interp, &stream, "flush", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn text_result_add_failure(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    err: Value,
) -> Result<Value> {
    let ttr_cls = with_state(|s| Rc::clone(&s.text_test_result_cls))?;
    let sup = super_of(interp, &ttr_cls, self_val)?;
    let _ = method(interp, &sup, "addFailure", &[test.clone(), err])?;
    if getattr_bool(interp, self_val, "showAll", false)? {
        let _ = method(
            interp,
            self_val,
            "_write_status",
            &[test, Value::string("FAIL")],
        )?;
    } else if getattr_bool(interp, self_val, "dots", false)? {
        let stream = interp.get_attr(self_val, "stream")?;
        let _ = method(interp, &stream, "write", &[Value::string("F")])?;
        let _ = method(interp, &stream, "flush", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn text_result_add_skip(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    reason: Value,
) -> Result<Value> {
    let ttr_cls = with_state(|s| Rc::clone(&s.text_test_result_cls))?;
    let sup = super_of(interp, &ttr_cls, self_val)?;
    let _ = method(interp, &sup, "addSkip", &[test.clone(), reason.clone()])?;
    if getattr_bool(interp, self_val, "showAll", false)? {
        let r = repr_of(interp, &reason)?;
        let _ = method(
            interp,
            self_val,
            "_write_status",
            &[test, Value::string(format!("skipped {r}"))],
        )?;
    } else if getattr_bool(interp, self_val, "dots", false)? {
        let stream = interp.get_attr(self_val, "stream")?;
        let _ = method(interp, &stream, "write", &[Value::string("s")])?;
        let _ = method(interp, &stream, "flush", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn text_result_add_expected_failure(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    err: Value,
) -> Result<Value> {
    let ttr_cls = with_state(|s| Rc::clone(&s.text_test_result_cls))?;
    let sup = super_of(interp, &ttr_cls, self_val)?;
    let _ = method(interp, &sup, "addExpectedFailure", &[test, err])?;
    if getattr_bool(interp, self_val, "showAll", false)? {
        let stream = interp.get_attr(self_val, "stream")?;
        let _ = method(
            interp,
            &stream,
            "writeln",
            &[Value::string("expected failure")],
        )?;
        let _ = method(interp, &stream, "flush", &[])?;
    } else if getattr_bool(interp, self_val, "dots", false)? {
        let stream = interp.get_attr(self_val, "stream")?;
        let _ = method(interp, &stream, "write", &[Value::string("x")])?;
        let _ = method(interp, &stream, "flush", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn text_result_add_unexpected_success(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
) -> Result<Value> {
    let ttr_cls = with_state(|s| Rc::clone(&s.text_test_result_cls))?;
    let sup = super_of(interp, &ttr_cls, self_val)?;
    let _ = method(interp, &sup, "addUnexpectedSuccess", &[test])?;
    if getattr_bool(interp, self_val, "showAll", false)? {
        let stream = interp.get_attr(self_val, "stream")?;
        let _ = method(
            interp,
            &stream,
            "writeln",
            &[Value::string("unexpected success")],
        )?;
        let _ = method(interp, &stream, "flush", &[])?;
    } else if getattr_bool(interp, self_val, "dots", false)? {
        let stream = interp.get_attr(self_val, "stream")?;
        let _ = method(interp, &stream, "write", &[Value::string("u")])?;
        let _ = method(interp, &stream, "flush", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn text_result_print_errors(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let stream = interp.get_attr(self_val, "stream")?;
    if getattr_bool(interp, self_val, "dots", false)?
        || getattr_bool(interp, self_val, "showAll", false)?
    {
        let _ = method(interp, &stream, "writeln", &[])?;
        let _ = method(interp, &stream, "flush", &[])?;
    }
    let errors = interp.get_attr(self_val, "errors")?;
    let failures = interp.get_attr(self_val, "failures")?;
    let _ = method(
        interp,
        self_val,
        "printErrorList",
        &[Value::string("ERROR"), errors],
    )?;
    let _ = method(
        interp,
        self_val,
        "printErrorList",
        &[Value::string("FAIL"), failures],
    )?;
    let unexpected = getattr_or(
        interp,
        self_val,
        "unexpectedSuccesses",
        Value::tuple(Vec::new()),
    )?;
    if truthy(interp, &unexpected)? {
        let sep1 = interp.get_attr(self_val, "separator1")?;
        let _ = method(interp, &stream, "writeln", &[sep1])?;
        for test in interp.collect_iterable(&unexpected)? {
            let desc_val = method(interp, self_val, "getDescription", &[test])?;
            let desc = str_of(interp, &desc_val)?;
            let _ = method(
                interp,
                &stream,
                "writeln",
                &[Value::string(format!("UNEXPECTED SUCCESS: {desc}"))],
            )?;
        }
        let _ = method(interp, &stream, "flush", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn text_result_print_error_list(
    interp: &mut Interpreter,
    self_val: &Value,
    flavour: Value,
    errors: Value,
) -> Result<Value> {
    let flavour_s = str_of(interp, &flavour)?;
    let stream = interp.get_attr(self_val, "stream")?;
    let sep1 = interp.get_attr(self_val, "separator1")?;
    let sep2 = interp.get_attr(self_val, "separator2")?;
    for pair in interp.collect_iterable(&errors)? {
        let parts = interp.collect_iterable(&pair)?;
        if parts.len() != 2 {
            continue;
        }
        let test = parts[0].clone();
        let err = str_of(interp, &parts[1])?;
        let desc_val = method(interp, self_val, "getDescription", &[test])?;
        let desc = str_of(interp, &desc_val)?;
        let _ = method(interp, &stream, "writeln", std::slice::from_ref(&sep1))?;
        let _ = method(
            interp,
            &stream,
            "writeln",
            &[Value::string(format!("{flavour_s}: {desc}"))],
        )?;
        let _ = method(interp, &stream, "writeln", std::slice::from_ref(&sep2))?;
        let _ = method(interp, &stream, "writeln", &[Value::string(err)])?;
        let _ = method(interp, &stream, "flush", &[])?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// TextTestRunner
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn text_runner_init(
    interp: &mut Interpreter,
    self_val: &Value,
    stream_arg: Value,
    descriptions: Value,
    verbosity: Value,
    failfast: Value,
    buffer: Value,
    resultclass: Value,
    warnings: Value,
    tb_locals: Value,
    durations: Value,
) -> Result<Value> {
    let stream = if stream_arg.is_none() {
        let sys_mod = interp.load_module("sys")?;
        interp.get_attr(&sys_mod, "stderr")?
    } else {
        stream_arg
    };
    let dec_cls = with_state(|s| Value::py_class(Rc::clone(&s.writeln_decorator_cls)))?;
    let decorated = call(interp, dec_cls, &[stream])?;
    setattr_val(interp, self_val, "stream", decorated)?;
    setattr_val(interp, self_val, "descriptions", descriptions)?;
    setattr_val(interp, self_val, "verbosity", verbosity)?;
    setattr_val(interp, self_val, "failfast", failfast)?;
    setattr_val(interp, self_val, "buffer", buffer)?;
    setattr_val(interp, self_val, "tb_locals", tb_locals)?;
    setattr_val(interp, self_val, "durations", durations)?;
    setattr_val(interp, self_val, "warnings", warnings)?;
    if !resultclass.is_none() {
        setattr_val(interp, self_val, "resultclass", resultclass)?;
    }
    Ok(Value::none())
}

pub(super) fn text_runner_make_result(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let resultclass = interp.get_attr(self_val, "resultclass")?;
    let stream = interp.get_attr(self_val, "stream")?;
    let descriptions = interp.get_attr(self_val, "descriptions")?;
    let verbosity = interp.get_attr(self_val, "verbosity")?;
    let durations = interp.get_attr(self_val, "durations")?;
    match try_catch(interp, |interp| {
        call_kw(
            interp,
            resultclass.clone(),
            &[stream.clone(), descriptions.clone(), verbosity.clone()],
            &[("durations", durations)],
        )
    })? {
        Ok(res) => Ok(res),
        Err(caught) if caught.is_builtin("TypeError") => {
            caught.leave();
            call(interp, resultclass, &[stream, descriptions, verbosity])
        }
        Err(caught) => Err(caught.reraise()),
    }
}

pub(super) fn text_runner_print_durations(
    interp: &mut Interpreter,
    self_val: &Value,
    result: Value,
) -> Result<Value> {
    let collected = interp.get_attr(&result, "collectedDurations")?;
    if !truthy(interp, &collected)? {
        return Ok(Value::none());
    }
    let mut items: Vec<(String, f64)> = Vec::new();
    for pair in interp.collect_iterable(&collected)? {
        let parts = interp.collect_iterable(&pair)?;
        if parts.len() == 2 {
            let t = str_of(interp, &parts[0])?;
            let elapsed = match parts[1].kind() {
                ValueKind::Float(f) => f,
                ValueKind::Int(i) => i as f64,
                _ => 0.0,
            };
            items.push((t, elapsed));
        }
    }
    items.sort_by(|a, b| b.1.total_cmp(&a.1));
    let durations_val = interp.get_attr(self_val, "durations")?;
    if let ValueKind::Int(n) = durations_val.kind()
        && n > 0
    {
        items.truncate(n as usize);
    }
    let stream = interp.get_attr(self_val, "stream")?;
    let _ = method(
        interp,
        &stream,
        "writeln",
        &[Value::string("Slowest test durations")],
    )?;
    if hasattr(interp, &result, "separator2")? {
        let sep2 = interp.get_attr(&result, "separator2")?;
        let _ = method(interp, &stream, "writeln", &[sep2])?;
    }
    let verbosity = interp.get_attr(self_val, "verbosity")?;
    let v_lt_2 = super::support::py_lt(interp, &verbosity, &Value::int(2))?;
    let mut hidden = false;
    for (test_s, elapsed) in items {
        if v_lt_2 && elapsed < 0.001 {
            hidden = true;
            continue;
        }
        let dur_s = format!("{elapsed:.3}s");
        let line = format!("{dur_s:<10} {test_s}");
        let _ = method(interp, &stream, "writeln", &[Value::string(line)])?;
    }
    if hidden {
        let _ = method(
            interp,
            &stream,
            "writeln",
            &[Value::string(
                "\n(durations < 0.001s were hidden; use -v to show these durations)",
            )],
        )?;
    } else {
        let _ = method(interp, &stream, "writeln", &[Value::string("")])?;
    }
    Ok(Value::none())
}

pub(super) fn text_runner_run(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
) -> Result<Value> {
    let result = method(interp, self_val, "_makeResult", &[])?;
    let _ = register_result(interp, result.clone())?;
    let failfast = interp.get_attr(self_val, "failfast")?;
    let buffer = interp.get_attr(self_val, "buffer")?;
    let tb_locals = interp.get_attr(self_val, "tb_locals")?;
    setattr_val(interp, &result, "failfast", failfast)?;
    setattr_val(interp, &result, "buffer", buffer)?;
    setattr_val(interp, &result, "tb_locals", tb_locals)?;

    let warnings_mod = interp.load_module("warnings")?;
    let catch_cm = method(interp, &warnings_mod, "catch_warnings", &[])?;
    let runner_warnings = interp.get_attr(self_val, "warnings")?;

    let time_mod = interp.load_module("time")?;
    let perf_counter = interp.get_attr(&time_mod, "perf_counter")?;
    let mut time_taken: f64 = 0.0;

    let _ = with_cm(interp, &catch_cm, |interp, _| {
        if truthy(interp, &runner_warnings)? {
            let _ = method(
                interp,
                &warnings_mod,
                "simplefilter",
                std::slice::from_ref(&runner_warnings),
            )?;
        }
        let start_time = call(interp, perf_counter.clone(), &[])?;
        if let Some(start_run) = getattr_opt(interp, &result, "startTestRun")?
            && !start_run.is_none()
        {
            let _ = call(interp, start_run, &[])?;
        }
        let run_res = call(interp, test, std::slice::from_ref(&result));
        let stop_res = if let Some(stop_run) = getattr_opt(interp, &result, "stopTestRun")?
            && !stop_run.is_none()
        {
            call(interp, stop_run, &[])
        } else {
            Ok(Value::none())
        };
        run_res?;
        stop_res?;
        let stop_time = call(interp, perf_counter, &[])?;
        let elapsed_val = interp.eval_binary(stop_time, crate::ast::BinaryOp::Sub, start_time)?;
        time_taken = match elapsed_val.kind() {
            ValueKind::Float(f) => f,
            ValueKind::Int(i) => i as f64,
            _ => 0.0,
        };
        Ok(())
    })?;

    let _ = method(interp, &result, "printErrors", &[])?;
    let durations = interp.get_attr(self_val, "durations")?;
    if !durations.is_none() {
        let _ = method(
            interp,
            self_val,
            "_printDurations",
            std::slice::from_ref(&result),
        )?;
    }

    let stream = interp.get_attr(self_val, "stream")?;
    if hasattr(interp, &result, "separator2")? {
        let sep2 = interp.get_attr(&result, "separator2")?;
        let _ = method(interp, &stream, "writeln", &[sep2])?;
    }

    let run_val = interp.get_attr(&result, "testsRun")?;
    let run_count = match run_val.kind() {
        ValueKind::Int(n) => n,
        _ => 0,
    };
    let plural = if run_count != 1 { "s" } else { "" };
    let _ = method(
        interp,
        &stream,
        "writeln",
        &[Value::string(format!(
            "Ran {run_count} test{plural} in {time_taken:.3}s"
        ))],
    )?;
    let _ = method(interp, &stream, "writeln", &[])?;

    let mut expected_fails = 0usize;
    let mut unexpected_successes = 0usize;
    let mut skipped = 0usize;
    if let (Some(ef), Some(us), Some(sk)) = (
        getattr_opt(interp, &result, "expectedFailures")?,
        getattr_opt(interp, &result, "unexpectedSuccesses")?,
        getattr_opt(interp, &result, "skipped")?,
    ) {
        expected_fails = py_len(interp, &ef)?;
        unexpected_successes = py_len(interp, &us)?;
        skipped = py_len(interp, &sk)?;
    }

    let mut infos = Vec::new();
    let was_ok_val = method(interp, &result, "wasSuccessful", &[])?;
    let successful = truthy(interp, &was_ok_val)?;
    if !successful {
        let _ = method(interp, &stream, "write", &[Value::string("FAILED")])?;
        let failures_val = interp.get_attr(&result, "failures")?;
        let errors_val = interp.get_attr(&result, "errors")?;
        let failed = py_len(interp, &failures_val)?;
        let errored = py_len(interp, &errors_val)?;
        if failed > 0 {
            infos.push(format!("failures={failed}"));
        }
        if errored > 0 {
            infos.push(format!("errors={errored}"));
        }
    } else if run_count == 0 && skipped == 0 {
        let _ = method(interp, &stream, "write", &[Value::string("NO TESTS RAN")])?;
    } else {
        let _ = method(interp, &stream, "write", &[Value::string("OK")])?;
    }

    if skipped > 0 {
        infos.push(format!("skipped={skipped}"));
    }
    if expected_fails > 0 {
        infos.push(format!("expected failures={expected_fails}"));
    }
    if unexpected_successes > 0 {
        infos.push(format!("unexpected successes={unexpected_successes}"));
    }

    if !infos.is_empty() {
        let _ = method(
            interp,
            &stream,
            "writeln",
            &[Value::string(format!(" ({})", infos.join(", ")))],
        )?;
    } else {
        let _ = method(interp, &stream, "write", &[Value::string("\n")])?;
    }
    let _ = method(interp, &stream, "flush", &[])?;
    Ok(result)
}
