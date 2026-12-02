//! `DocTestRunner`, `DebugRunner`, `DocTestFailure`, and `UnexpectedException`
//! for the native Rust `doctest` module.

use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, lookup_exc_class};
use crate::value::{PyDict, Value};

use super::support::{
    FAIL_FAST, IGNORE_EXCEPTION_DETAIL, REPORT_ONLY_FIRST_FAILURE, SKIP, assertion_error, call,
    call_truthy, exception_traceback, expect_str, extract_future_flags, getattr_expect_str,
    getattr_int, getattr_opt, getattr_str, getattr_truthy, indent_str, issubclass,
    make_test_results, method, method_kw, py_contains, py_eq, py_int_val, py_len, py_print,
    raise_exc_cls, set_class_attr, setattr_val, str_of, strip_exception_details, truthy, try_catch,
    with_state,
};

pub(super) const LINECACHE_FILENAME_PATTERN: &str =
    r#"<doctest (?P<name>.+)\[(?P<examplenum>\d+)\]>$"#;

pub(super) fn install_runner_attrs(
    interp: &mut Interpreter,
    runner_cls: &super::support::ClassRc,
) -> Result<()> {
    set_class_attr(runner_cls, "DIVIDER", Value::string("*".repeat(70)));
    let re_mod = interp.load_module("re")?;
    let lc_re = method(
        interp,
        &re_mod,
        "compile",
        &[Value::string(LINECACHE_FILENAME_PATTERN)],
    )?;
    set_class_attr(runner_cls, "_DocTestRunner__LINECACHE_FILENAME_RE", lc_re);
    Ok(())
}

// ---------------------------------------------------------------------------
// DocTestFailure & UnexpectedException
// ---------------------------------------------------------------------------

pub(super) fn doctest_failure_init(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    example: Value,
    got: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "test", test)?;
    setattr_val(interp, self_val, "example", example)?;
    setattr_val(interp, self_val, "got", got)?;
    Ok(Value::none())
}

pub(super) fn doctest_failure_str(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let test = interp.get_attr(self_val, "test")?;
    Ok(Value::string(str_of(interp, &test)?))
}

pub(super) fn unexpected_exc_init(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    example: Value,
    exc_info: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "test", test)?;
    setattr_val(interp, self_val, "example", example)?;
    setattr_val(interp, self_val, "exc_info", exc_info)?;
    Ok(Value::none())
}

pub(super) fn unexpected_exc_str(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let test = interp.get_attr(self_val, "test")?;
    Ok(Value::string(str_of(interp, &test)?))
}

// ---------------------------------------------------------------------------
// DocTestRunner
// ---------------------------------------------------------------------------

pub(super) fn runner_init(
    interp: &mut Interpreter,
    self_val: &Value,
    checker: Value,
    verbose: Value,
    optionflags: Value,
) -> Result<Value> {
    let checker_val = if truthy(interp, &checker)? {
        checker
    } else {
        let checker_cls = with_state(|s| Value::py_class(Rc::clone(&s.checker_cls)))?;
        call(interp, checker_cls, &[])?
    };

    let verbose_val = if verbose.is_none() {
        let sys_mod = interp.load_module("sys")?;
        let argv = interp.get_attr(&sys_mod, "argv")?;
        Value::bool_(py_contains(interp, &Value::string("-v"), &argv)?)
    } else {
        verbose
    };

    let spoof_cls = with_state(|s| Value::py_class(Rc::clone(&s.spoof_out_cls)))?;
    let fakeout = call(interp, spoof_cls, &[])?;

    setattr_val(interp, self_val, "_checker", checker_val)?;
    setattr_val(interp, self_val, "_verbose", verbose_val)?;
    setattr_val(interp, self_val, "optionflags", optionflags.clone())?;
    setattr_val(interp, self_val, "original_optionflags", optionflags)?;
    setattr_val(interp, self_val, "tries", Value::int(0))?;
    setattr_val(interp, self_val, "failures", Value::int(0))?;
    setattr_val(interp, self_val, "_name2ft", Value::dict(PyDict::default()))?;
    setattr_val(interp, self_val, "_fakeout", fakeout)?;
    Ok(Value::none())
}

pub(super) fn runner_report_start(
    interp: &mut Interpreter,
    self_val: &Value,
    out: Value,
    _test: Value,
    example: Value,
) -> Result<Value> {
    let verbose = interp.get_attr(self_val, "_verbose")?;
    if truthy(interp, &verbose)? {
        let source = getattr_expect_str(interp, &example, "source")?;
        let want = getattr_expect_str(interp, &example, "want")?;
        let msg = if !want.is_empty() {
            format!(
                "Trying:\n{}Expecting:\n{}",
                indent_str(&source, 4),
                indent_str(&want, 4)
            )
        } else {
            format!("Trying:\n{}Expecting nothing\n", indent_str(&source, 4))
        };
        call(interp, out, &[Value::string(msg)])?;
    }
    Ok(Value::none())
}

pub(super) fn runner_report_success(
    interp: &mut Interpreter,
    self_val: &Value,
    out: Value,
    _test: Value,
    _example: Value,
    _got: Value,
) -> Result<Value> {
    let verbose = interp.get_attr(self_val, "_verbose")?;
    if truthy(interp, &verbose)? {
        call(interp, out, &[Value::string("ok\n")])?;
    }
    Ok(Value::none())
}

pub(super) fn runner_report_failure(
    interp: &mut Interpreter,
    self_val: &Value,
    out: Value,
    test: Value,
    example: Value,
    got: Value,
) -> Result<Value> {
    let header_val = method(
        interp,
        self_val,
        "_failure_header",
        &[test, example.clone()],
    )?;
    let header = expect_str(interp, &header_val)?;
    let checker = interp.get_attr(self_val, "_checker")?;
    let optflags = interp.get_attr(self_val, "optionflags")?;
    let diff_val = method(
        interp,
        &checker,
        "output_difference",
        &[example, got, optflags],
    )?;
    let diff = expect_str(interp, &diff_val)?;
    call(interp, out, &[Value::string(format!("{header}{diff}"))])?;
    Ok(Value::none())
}

pub(super) fn runner_report_unexpected_exception(
    interp: &mut Interpreter,
    self_val: &Value,
    out: Value,
    test: Value,
    example: Value,
    exc_info: Value,
) -> Result<Value> {
    let header_val = method(interp, self_val, "_failure_header", &[test, example])?;
    let header = expect_str(interp, &header_val)?;
    let tb = exception_traceback(interp, &exc_info)?;
    let msg = format!("{header}Exception raised:\n{}", indent_str(&tb, 4));
    call(interp, out, &[Value::string(msg)])?;
    Ok(Value::none())
}

pub(super) fn runner_failure_header(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    example: Value,
) -> Result<Value> {
    let divider = getattr_str(interp, self_val, "DIVIDER")?;
    let filename = interp.get_attr(&test, "filename")?;
    let test_name = getattr_str(interp, &test, "name")?;
    let ex_lineno = interp.get_attr(&example, "lineno")?;

    let mut lines = vec![divider];
    if truthy(interp, &filename)? {
        let filename_s = str_of(interp, &filename)?;
        let test_lineno = interp.get_attr(&test, "lineno")?;
        let lineno_s = if !test_lineno.is_none() && !ex_lineno.is_none() {
            let l = py_int_val(interp, &test_lineno)? + py_int_val(interp, &ex_lineno)? + 1;
            l.to_string()
        } else {
            "?".to_string()
        };
        lines.push(format!(
            "File \"{filename_s}\", line {lineno_s}, in {test_name}"
        ));
    } else {
        let l = py_int_val(interp, &ex_lineno)? + 1;
        lines.push(format!("Line {l}, in {test_name}"));
    }
    lines.push("Failed example:".to_string());
    let source = getattr_expect_str(interp, &example, "source")?;
    lines.push(indent_str(&source, 4));
    Ok(Value::string(lines.join("\n")))
}

pub(super) fn runner_private_run(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    compileflags: Value,
    out: Value,
) -> Result<Value> {
    let mut failures: i64 = 0;
    let mut tries: i64 = 0;

    let original_optionflags = getattr_int(interp, self_val, "optionflags")?;
    let checker = interp.get_attr(self_val, "_checker")?;
    let check_fn = interp.get_attr(&checker, "check_output")?;

    let examples_val = interp.get_attr(&test, "examples")?;
    let examples = interp.collect_iterable(&examples_val)?;
    let test_name = getattr_str(interp, &test, "name")?;

    let syntax_error_cls = lookup_exc_class("SyntaxError")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("doctest: missing SyntaxError class".into()))?;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Outcome {
        Success,
        Failure,
        Boom,
    }

    for (examplenum, example) in examples.into_iter().enumerate() {
        let cur_flags_before = getattr_int(interp, self_val, "optionflags")?;
        let quiet = (cur_flags_before & REPORT_ONLY_FIRST_FAILURE) != 0 && failures > 0;

        // Merge in the example's options.
        let mut optflags = original_optionflags;
        let ex_options = interp.get_attr(&example, "options")?;
        if truthy(interp, &ex_options)? {
            let items_val = method(interp, &ex_options, "items", &[])?;
            let items = interp.collect_iterable(&items_val)?;
            for pair in items {
                let kv = interp.collect_iterable(&pair)?;
                let flag = py_int_val(interp, &kv[0])?;
                if truthy(interp, &kv[1])? {
                    optflags |= flag;
                } else {
                    optflags &= !flag;
                }
            }
        }
        setattr_val(interp, self_val, "optionflags", Value::int(optflags))?;

        if (optflags & SKIP) != 0 {
            continue;
        }

        tries += 1;
        if !quiet {
            method(
                interp,
                self_val,
                "report_start",
                &[out.clone(), test.clone(), example.clone()],
            )?;
        }

        let filename = format!("<doctest {test_name}[{examplenum}]>");
        let source = interp.get_attr(&example, "source")?;
        let test_globs = interp.get_attr(&test, "globs")?;

        let exec_res = try_catch(interp, |interp| {
            let code = call(
                interp,
                Value::builtin_function("compile"),
                &[
                    source,
                    Value::string(&filename),
                    Value::string("single"),
                    compileflags.clone(),
                    Value::bool_(true),
                ],
            )?;
            call(interp, Value::builtin_function("exec"), &[code, test_globs])?;
            let debugger = interp.get_attr(self_val, "debugger")?;
            method(interp, &debugger, "set_continue", &[])?;
            Ok(())
        })?;

        let exception: Option<Value> = match exec_res {
            Ok(()) => None,
            Err(caught) => {
                if caught.is_builtin("KeyboardInterrupt") {
                    return Err(caught.reraise());
                }
                let exc_info = caught.exc_info(interp);
                caught.leave();
                let debugger = interp.get_attr(self_val, "debugger")?;
                method(interp, &debugger, "set_continue", &[])?;
                Some(exc_info)
            }
        };

        let fakeout = interp.get_attr(self_val, "_fakeout")?;
        let got_val = method(interp, &fakeout, "getvalue", &[])?;
        let mut got = expect_str(interp, &got_val)?;
        method(interp, &fakeout, "truncate", &[Value::int(0)])?;

        let mut outcome = Outcome::Failure;
        let cur_optflags = getattr_int(interp, self_val, "optionflags")?;

        if let Some(ref exc_info) = exception {
            let exc_parts = interp.collect_iterable(exc_info)?;
            let exc_type = exc_parts[0].clone();
            let exc_val = exc_parts[1].clone();

            let tb_mod = interp.load_module("traceback")?;
            let formatted_val = method(
                interp,
                &tb_mod,
                "format_exception_only",
                &[exc_type.clone(), exc_val],
            )?;
            let mut formatted_lines: Vec<String> = interp
                .collect_iterable(&formatted_val)?
                .into_iter()
                .map(|v| expect_str(interp, &v))
                .collect::<Result<Vec<_>>>()?;

            if issubclass(interp, &exc_type, &syntax_error_cls)? {
                let qualname = getattr_str(interp, &exc_type, "__qualname__")?;
                let module_name = getattr_str(interp, &exc_type, "__module__")?;
                let prefix1 = format!("{qualname}:");
                let prefix2 = format!("{module_name}.{qualname}:");
                if let Some(idx) = formatted_lines
                    .iter()
                    .position(|line| line.starts_with(&prefix1) || line.starts_with(&prefix2))
                {
                    formatted_lines.drain(..idx);
                }
            }

            let exc_msg = formatted_lines.join("");
            if !quiet {
                got.push_str(&exception_traceback(interp, exc_info)?);
            }

            let ex_exc_msg = interp.get_attr(&example, "exc_msg")?;
            if ex_exc_msg.is_none() {
                outcome = Outcome::Boom;
            } else {
                let matched = call_truthy(
                    interp,
                    check_fn.clone(),
                    &[
                        ex_exc_msg.clone(),
                        Value::string(&exc_msg),
                        Value::int(cur_optflags),
                    ],
                )?;
                if matched {
                    outcome = Outcome::Success;
                } else if (cur_optflags & IGNORE_EXCEPTION_DETAIL) != 0 {
                    let want_em_s = expect_str(interp, &ex_exc_msg)?;
                    let stripped_want = strip_exception_details(&want_em_s);
                    let stripped_got = strip_exception_details(&exc_msg);
                    let matched_stripped = call_truthy(
                        interp,
                        check_fn.clone(),
                        &[
                            Value::string(stripped_want),
                            Value::string(stripped_got),
                            Value::int(cur_optflags),
                        ],
                    )?;
                    if matched_stripped {
                        outcome = Outcome::Success;
                    }
                }
            }
        } else {
            let want = interp.get_attr(&example, "want")?;
            let matched = call_truthy(
                interp,
                check_fn.clone(),
                &[want, Value::string(&got), Value::int(cur_optflags)],
            )?;
            if matched {
                outcome = Outcome::Success;
            }
        }

        match outcome {
            Outcome::Success => {
                if !quiet {
                    method(
                        interp,
                        self_val,
                        "report_success",
                        &[out.clone(), test.clone(), example, Value::string(got)],
                    )?;
                }
            }
            Outcome::Failure => {
                if !quiet {
                    method(
                        interp,
                        self_val,
                        "report_failure",
                        &[out.clone(), test.clone(), example, Value::string(got)],
                    )?;
                }
                failures += 1;
            }
            Outcome::Boom => {
                if !quiet {
                    let exc_info = exception.unwrap_or_else(Value::none);
                    method(
                        interp,
                        self_val,
                        "report_unexpected_exception",
                        &[out.clone(), test.clone(), example, exc_info],
                    )?;
                }
                failures += 1;
            }
        }

        let after_flags = getattr_int(interp, self_val, "optionflags")?;
        if failures > 0 && (after_flags & FAIL_FAST) != 0 {
            break;
        }
    }

    setattr_val(
        interp,
        self_val,
        "optionflags",
        Value::int(original_optionflags),
    )?;
    method(
        interp,
        self_val,
        "_DocTestRunner__record_outcome",
        &[test, Value::int(failures), Value::int(tries)],
    )?;
    make_test_results(interp, failures, tries)
}

pub(super) fn runner_record_outcome(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    f: Value,
    t: Value,
) -> Result<Value> {
    let f_i = py_int_val(interp, &f)?;
    let t_i = py_int_val(interp, &t)?;
    let name2ft = interp.get_attr(self_val, "_name2ft")?;
    let test_name = interp.get_attr(&test, "name")?;
    let prev = method(
        interp,
        &name2ft,
        "get",
        &[
            test_name.clone(),
            Value::tuple(vec![Value::int(0), Value::int(0)]),
        ],
    )?;
    let prev_parts = interp.collect_iterable(&prev)?;
    let f2 = py_int_val(interp, &prev_parts[0])?;
    let t2 = py_int_val(interp, &prev_parts[1])?;
    method(
        interp,
        &name2ft,
        "__setitem__",
        &[
            test_name,
            Value::tuple(vec![Value::int(f_i + f2), Value::int(t_i + t2)]),
        ],
    )?;
    let cur_failures = getattr_int(interp, self_val, "failures")?;
    let cur_tries = getattr_int(interp, self_val, "tries")?;
    setattr_val(interp, self_val, "failures", Value::int(cur_failures + f_i))?;
    setattr_val(interp, self_val, "tries", Value::int(cur_tries + t_i))?;
    Ok(Value::none())
}

pub(super) fn runner_patched_linecache_getlines(
    interp: &mut Interpreter,
    self_val: &Value,
    filename: Value,
    module_globals: Value,
) -> Result<Value> {
    let lc_re = interp.get_attr(self_val, "_DocTestRunner__LINECACHE_FILENAME_RE")?;
    let m = method(interp, &lc_re, "match", std::slice::from_ref(&filename))?;
    if truthy(interp, &m)? {
        let name_g = method(interp, &m, "group", &[Value::string("name")])?;
        let test = interp.get_attr(self_val, "test")?;
        let test_name = interp.get_attr(&test, "name")?;
        if py_eq(interp, &name_g, &test_name)? {
            let exnum_g = method(interp, &m, "group", &[Value::string("examplenum")])?;
            let exnum = py_int_val(interp, &exnum_g)?;
            let examples = interp.get_attr(&test, "examples")?;
            let example = method(interp, &examples, "__getitem__", &[Value::int(exnum)])?;
            let source = interp.get_attr(&example, "source")?;
            return method_kw(
                interp,
                &source,
                "splitlines",
                &[],
                &[("keepends", Value::bool_(true))],
            );
        }
    }
    let orig = interp.get_attr(self_val, "save_linecache_getlines")?;
    call(interp, orig, &[filename, module_globals])
}

pub(super) fn runner_run(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    compileflags: Value,
    out: Value,
    clear_globs: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "test", test.clone())?;

    let compileflags_val = if compileflags.is_none() {
        let globs = interp.get_attr(&test, "globs")?;
        Value::int(extract_future_flags(interp, &globs)?)
    } else {
        compileflags
    };

    let sys_mod = interp.load_module("sys")?;
    let save_stdout = interp.get_attr(&sys_mod, "stdout")?;

    let out_fn = if out.is_none() {
        let encoding = getattr_opt(interp, &save_stdout, "encoding")?.unwrap_or_else(Value::none);
        let is_utf8_or_none = if encoding.is_none() {
            true
        } else {
            expect_str(interp, &encoding)
                .map(|e| e.eq_ignore_ascii_case("utf-8"))
                .unwrap_or(false)
        };
        if is_utf8_or_none {
            interp.get_attr(&save_stdout, "write")?
        } else {
            let ew_cls = with_state(|s| Value::py_class(Rc::clone(&s.encoding_writer_cls)))?;
            call(interp, ew_cls, &[save_stdout.clone(), encoding])?
        }
    } else {
        out
    };

    let fakeout = interp.get_attr(self_val, "_fakeout")?;
    setattr_val(interp, &sys_mod, "stdout", fakeout)?;

    let save_trace = method(interp, &sys_mod, "gettrace", &[])?;
    let pdb_mod = interp.load_module("pdb")?;
    let save_set_trace = interp.get_attr(&pdb_mod, "set_trace")?;

    let rpdb_cls = with_state(|s| Value::py_class(Rc::clone(&s.redirecting_pdb_cls)))?;
    let debugger = call(interp, rpdb_cls, std::slice::from_ref(&save_stdout))?;
    method(interp, &debugger, "reset", &[])?;
    let dbg_set_trace = interp.get_attr(&debugger, "set_trace")?;
    setattr_val(interp, self_val, "debugger", debugger)?;
    setattr_val(interp, &pdb_mod, "set_trace", dbg_set_trace)?;

    let linecache_mod = interp.load_module("linecache")?;
    let save_lc_getlines = interp.get_attr(&linecache_mod, "getlines")?;
    setattr_val(
        interp,
        self_val,
        "save_linecache_getlines",
        save_lc_getlines.clone(),
    )?;
    let patched_getlines =
        interp.get_attr(self_val, "_DocTestRunner__patched_linecache_getlines")?;
    setattr_val(interp, &linecache_mod, "getlines", patched_getlines)?;

    let save_displayhook = interp.get_attr(&sys_mod, "displayhook")?;
    let orig_displayhook = interp.get_attr(&sys_mod, "__displayhook__")?;
    setattr_val(interp, &sys_mod, "displayhook", orig_displayhook)?;

    let run_res = method(
        interp,
        self_val,
        "_DocTestRunner__run",
        &[test.clone(), compileflags_val, out_fn],
    );

    // `finally:` cleanup always runs.
    let _ = setattr_val(interp, &sys_mod, "stdout", save_stdout);
    let _ = setattr_val(interp, &pdb_mod, "set_trace", save_set_trace);
    let _ = method(interp, &sys_mod, "settrace", &[save_trace]);
    let _ = setattr_val(interp, &linecache_mod, "getlines", save_lc_getlines);
    let _ = setattr_val(interp, &sys_mod, "displayhook", save_displayhook);
    if truthy(interp, &clear_globs).unwrap_or(false) {
        if let Ok(globs) = interp.get_attr(&test, "globs") {
            let _ = method(interp, &globs, "clear", &[]);
        }
        if let Ok(builtins_mod) = interp.load_module("builtins") {
            let _ = setattr_val(interp, &builtins_mod, "_", Value::none());
        }
    }

    run_res
}

pub(super) fn runner_summarize(
    interp: &mut Interpreter,
    self_val: &Value,
    verbose: Value,
) -> Result<Value> {
    let verbose_flag = if verbose.is_none() {
        getattr_truthy(interp, self_val, "_verbose")?
    } else {
        truthy(interp, &verbose)?
    };

    let name2ft = interp.get_attr(self_val, "_name2ft")?;
    let items_val = method(interp, &name2ft, "items", &[])?;
    let items = interp.collect_iterable(&items_val)?;
    let total_items = py_len(interp, &name2ft)? as i64;

    let mut notests: Vec<String> = Vec::new();
    let mut passed: Vec<(String, i64)> = Vec::new();
    let mut failed: Vec<(String, i64, i64)> = Vec::new();
    let mut totalt: i64 = 0;
    let mut totalf: i64 = 0;

    for pair in items {
        let kv = interp.collect_iterable(&pair)?;
        let name = str_of(interp, &kv[0])?;
        let ft = interp.collect_iterable(&kv[1])?;
        let f = py_int_val(interp, &ft[0])?;
        let t = py_int_val(interp, &ft[1])?;
        if f > t {
            return Err(assertion_error(interp, "failures exceed tries")?);
        }
        totalt += t;
        totalf += f;
        if t == 0 {
            notests.push(name);
        } else if f == 0 {
            passed.push((name, t));
        } else {
            failed.push((name, f, t));
        }
    }

    if verbose_flag {
        if !notests.is_empty() {
            py_print(
                interp,
                &[
                    Value::int(notests.len() as i64),
                    Value::string("items had no tests:"),
                ],
            )?;
            notests.sort();
            for thing in &notests {
                py_print(interp, &[Value::string("   "), Value::string(thing)])?;
            }
        }
        if !passed.is_empty() {
            py_print(
                interp,
                &[
                    Value::int(passed.len() as i64),
                    Value::string("items passed all tests:"),
                ],
            )?;
            passed.sort();
            for (thing, count) in &passed {
                py_print(
                    interp,
                    &[Value::string(format!(" {count:3} tests in {thing}"))],
                )?;
            }
        }
    }

    if !failed.is_empty() {
        let divider = interp.get_attr(self_val, "DIVIDER")?;
        py_print(interp, &[divider])?;
        py_print(
            interp,
            &[
                Value::int(failed.len() as i64),
                Value::string("items had failures:"),
            ],
        )?;
        failed.sort();
        for (thing, f, t) in &failed {
            py_print(
                interp,
                &[Value::string(format!(" {f:3} of {t:3} in {thing}"))],
            )?;
        }
    }

    if verbose_flag {
        py_print(
            interp,
            &[
                Value::int(totalt),
                Value::string("tests in"),
                Value::int(total_items),
                Value::string("items."),
            ],
        )?;
        py_print(
            interp,
            &[
                Value::int(totalt - totalf),
                Value::string("passed and"),
                Value::int(totalf),
                Value::string("failed."),
            ],
        )?;
    }

    if totalf != 0 {
        py_print(
            interp,
            &[
                Value::string("***Test Failed***"),
                Value::int(totalf),
                Value::string("failures."),
            ],
        )?;
    } else if verbose_flag {
        py_print(interp, &[Value::string("Test passed.")])?;
    }

    make_test_results(interp, totalf, totalt)
}

pub(super) fn runner_merge(
    interp: &mut Interpreter,
    self_val: &Value,
    other: Value,
) -> Result<Value> {
    let d = interp.get_attr(self_val, "_name2ft")?;
    let other_d = interp.get_attr(&other, "_name2ft")?;
    let items_val = method(interp, &other_d, "items", &[])?;
    let items = interp.collect_iterable(&items_val)?;

    for pair in items {
        let kv = interp.collect_iterable(&pair)?;
        let name = kv[0].clone();
        let ft = interp.collect_iterable(&kv[1])?;
        let mut f = py_int_val(interp, &ft[0])?;
        let mut t = py_int_val(interp, &ft[1])?;
        if py_contains(interp, &name, &d)? {
            let prev = method(interp, &d, "__getitem__", std::slice::from_ref(&name))?;
            let prev_ft = interp.collect_iterable(&prev)?;
            f += py_int_val(interp, &prev_ft[0])?;
            t += py_int_val(interp, &prev_ft[1])?;
        }
        method(
            interp,
            &d,
            "__setitem__",
            &[name, Value::tuple(vec![Value::int(f), Value::int(t)])],
        )?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// DebugRunner
// ---------------------------------------------------------------------------

pub(super) fn debug_runner_run(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    compileflags: Value,
    out: Value,
    clear_globs: Value,
) -> Result<Value> {
    let r = runner_run(
        interp,
        self_val,
        test.clone(),
        compileflags,
        out,
        Value::bool_(false),
    )?;
    if truthy(interp, &clear_globs)? {
        let globs = interp.get_attr(&test, "globs")?;
        method(interp, &globs, "clear", &[])?;
    }
    Ok(r)
}

pub(super) fn debug_runner_report_unexpected_exception(
    interp: &mut Interpreter,
    test: Value,
    example: Value,
    exc_info: Value,
) -> Result<Value> {
    let cls = with_state(|s| Value::py_class(Rc::clone(&s.unexpected_exc_cls)))?;
    Err(raise_exc_cls(interp, &cls, &[test, example, exc_info])?)
}

pub(super) fn debug_runner_report_failure(
    interp: &mut Interpreter,
    test: Value,
    example: Value,
    got: Value,
) -> Result<Value> {
    let cls = with_state(|s| Value::py_class(Rc::clone(&s.failure_cls)))?;
    Err(raise_exc_cls(interp, &cls, &[test, example, got])?)
}
