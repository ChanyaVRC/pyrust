//! `unittest` integration for the native Rust `doctest` module:
//! `set_unittest_reportflags`, `DocTestCase`, `SkipDocTestCase`, `_DocTestSuite`,
//! `DocTestSuite`, `DocFileCase`, `DocFileTest`, and `DocFileSuite`.

use std::rc::Rc;

use indexmap::IndexMap;

use crate::error::Result;
use crate::interpreter::{Interpreter, lookup_exc_class};
use crate::value::Value;

use super::support::{
    REPORTING_FLAGS, call, call_expanded, call_kw, copy_dict_or_new, expect_str,
    get_unittest_reportflags, getattr_expect_str, getattr_int, getattr_str, is_same_type,
    load_testfile_internal, method, method_kw, normalize_module_native, py_contains, py_eq,
    py_hash, py_int_val, py_len, raise_exc_cls, set_unittest_reportflags_value, setattr_val,
    str_of, truthy, value_error, with_state,
};

// ---------------------------------------------------------------------------
// set_unittest_reportflags
// ---------------------------------------------------------------------------

pub(super) fn set_unittest_reportflags(interp: &mut Interpreter, flags: Value) -> Result<Value> {
    let flags_i = py_int_val(interp, &flags)?;
    if (flags_i & REPORTING_FLAGS) != flags_i {
        let ve_cls = lookup_exc_class("ValueError")
            .map(Value::py_class)
            .unwrap_or_else(Value::none);
        return Err(raise_exc_cls(
            interp,
            &ve_cls,
            &[Value::string("Only reporting flags allowed"), flags],
        )?);
    }
    let old = get_unittest_reportflags(interp)?;
    set_unittest_reportflags_value(interp, flags_i)?;
    Ok(Value::int(old))
}

// ---------------------------------------------------------------------------
// DocTestCase
// ---------------------------------------------------------------------------

pub(super) fn doctest_case_init(
    interp: &mut Interpreter,
    self_val: &Value,
    test: Value,
    optionflags: Value,
    set_up: Value,
    tear_down: Value,
    checker: Value,
) -> Result<Value> {
    let unittest_mod = interp.load_module("unittest")?;
    let tc_cls = interp.get_attr(&unittest_mod, "TestCase")?;
    let tc_init = interp.get_attr(&tc_cls, "__init__")?;
    call(interp, tc_init, std::slice::from_ref(self_val))?;

    setattr_val(interp, self_val, "_dt_optionflags", optionflags)?;
    setattr_val(interp, self_val, "_dt_checker", checker)?;
    setattr_val(interp, self_val, "_dt_test", test)?;
    setattr_val(interp, self_val, "_dt_setUp", set_up)?;
    setattr_val(interp, self_val, "_dt_tearDown", tear_down)?;
    Ok(Value::none())
}

pub(super) fn doctest_case_set_up(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let test = interp.get_attr(self_val, "_dt_test")?;
    let globs = interp.get_attr(&test, "globs")?;
    let globs_copy = method(interp, &globs, "copy", &[])?;
    setattr_val(interp, self_val, "_dt_globs", globs_copy)?;

    let set_up_fn = interp.get_attr(self_val, "_dt_setUp")?;
    if !set_up_fn.is_none() {
        call(interp, set_up_fn, &[test])?;
    }
    Ok(Value::none())
}

pub(super) fn doctest_case_tear_down(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let test = interp.get_attr(self_val, "_dt_test")?;
    let tear_down_fn = interp.get_attr(self_val, "_dt_tearDown")?;
    if !tear_down_fn.is_none() {
        call(interp, tear_down_fn, std::slice::from_ref(&test))?;
    }

    let globs = interp.get_attr(&test, "globs")?;
    let saved_globs = interp.get_attr(self_val, "_dt_globs")?;
    method(interp, &globs, "clear", &[])?;
    method(interp, &globs, "update", &[saved_globs])?;
    Ok(Value::none())
}

pub(super) fn doctest_case_run_test(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let test = interp.get_attr(self_val, "_dt_test")?;
    let sys_mod = interp.load_module("sys")?;
    let old_stdout = interp.get_attr(&sys_mod, "stdout")?;
    let io_mod = interp.load_module("io")?;
    let stringio_cls = interp.get_attr(&io_mod, "StringIO")?;
    let new_out = call(interp, stringio_cls, &[])?;

    let mut optionflags = getattr_int(interp, self_val, "_dt_optionflags")?;
    if (optionflags & REPORTING_FLAGS) == 0 {
        optionflags |= get_unittest_reportflags(interp)?;
    }

    let checker = interp.get_attr(self_val, "_dt_checker")?;
    let runner_cls = with_state(|s| Value::py_class(Rc::clone(&s.runner_cls)))?;
    let runner = call_kw(
        interp,
        runner_cls,
        &[],
        &[
            ("optionflags", Value::int(optionflags)),
            ("checker", checker),
            ("verbose", Value::bool_(false)),
        ],
    )?;

    let run_res = (|| -> Result<Value> {
        setattr_val(interp, &runner, "DIVIDER", Value::string("-".repeat(70)))?;
        let write_fn = interp.get_attr(&new_out, "write")?;
        method_kw(
            interp,
            &runner,
            "run",
            &[test],
            &[("out", write_fn), ("clear_globs", Value::bool_(false))],
        )
    })();

    let _ = setattr_val(interp, &sys_mod, "stdout", old_stdout);
    let results = run_res?;
    let parts = interp.collect_iterable(&results)?;
    let failures = py_int_val(interp, &parts[0])?;

    if failures != 0 {
        let err_text = method(interp, &new_out, "getvalue", &[])?;
        let formatted = method(interp, self_val, "format_failure", &[err_text])?;
        let failure_exc = interp.get_attr(self_val, "failureException")?;
        return Err(raise_exc_cls(interp, &failure_exc, &[formatted])?);
    }

    Ok(Value::none())
}

pub(super) fn doctest_case_format_failure(
    interp: &mut Interpreter,
    self_val: &Value,
    err: Value,
) -> Result<Value> {
    let test = interp.get_attr(self_val, "_dt_test")?;
    let lineno_val = interp.get_attr(&test, "lineno")?;
    let lineno_s = if lineno_val.is_none() {
        "unknown line number".to_string()
    } else {
        str_of(interp, &lineno_val)?
    };
    let name_s = getattr_str(interp, &test, "name")?;
    let filename_s = getattr_str(interp, &test, "filename")?;
    let lname = name_s.rsplit('.').next().unwrap_or(&name_s);
    let err_s = str_of(interp, &err)?;
    Ok(Value::string(format!(
        "Failed doctest test for {name_s}\n  File \"{filename_s}\", line {lineno_s}, in {lname}\n\n{err_s}"
    )))
}

pub(super) fn doctest_case_debug(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    method(interp, self_val, "setUp", &[])?;
    let optionflags = interp.get_attr(self_val, "_dt_optionflags")?;
    let checker = interp.get_attr(self_val, "_dt_checker")?;
    let dbg_cls = with_state(|s| Value::py_class(Rc::clone(&s.debug_runner_cls)))?;
    let runner = call_kw(
        interp,
        dbg_cls,
        &[],
        &[
            ("optionflags", optionflags),
            ("checker", checker),
            ("verbose", Value::bool_(false)),
        ],
    )?;
    let test = interp.get_attr(self_val, "_dt_test")?;
    method_kw(
        interp,
        &runner,
        "run",
        &[test],
        &[("clear_globs", Value::bool_(false))],
    )?;
    method(interp, self_val, "tearDown", &[])?;
    Ok(Value::none())
}

pub(super) fn doctest_case_id(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let test = interp.get_attr(self_val, "_dt_test")?;
    interp.get_attr(&test, "name")
}

pub(super) fn doctest_case_eq(
    interp: &mut Interpreter,
    self_val: &Value,
    other: &Value,
) -> Result<Value> {
    if !is_same_type(self_val, other) {
        return Ok(Value::not_implemented());
    }
    for attr in [
        "_dt_test",
        "_dt_optionflags",
        "_dt_setUp",
        "_dt_tearDown",
        "_dt_checker",
    ] {
        let a = interp.get_attr(self_val, attr)?;
        let b = interp.get_attr(other, attr)?;
        if !py_eq(interp, &a, &b)? {
            return Ok(Value::bool_(false));
        }
    }
    Ok(Value::bool_(true))
}

pub(super) fn doctest_case_hash(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let tup = Value::tuple(vec![
        interp.get_attr(self_val, "_dt_optionflags")?,
        interp.get_attr(self_val, "_dt_setUp")?,
        interp.get_attr(self_val, "_dt_tearDown")?,
        interp.get_attr(self_val, "_dt_checker")?,
    ]);
    py_hash(interp, &tup)
}

pub(super) fn doctest_case_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let test = interp.get_attr(self_val, "_dt_test")?;
    let name_s = getattr_str(interp, &test, "name")?;
    let parts: Vec<&str> = name_s.split('.').collect();
    let last = parts.last().copied().unwrap_or("");
    let prefix = if parts.len() > 1 {
        parts[..parts.len() - 1].join(".")
    } else {
        String::new()
    };
    Ok(Value::string(format!("{last} ({prefix})")))
}

pub(super) fn doctest_case_short_description(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let test = interp.get_attr(self_val, "_dt_test")?;
    let name_s = getattr_str(interp, &test, "name")?;
    Ok(Value::string(format!("Doctest: {name_s}")))
}

// ---------------------------------------------------------------------------
// SkipDocTestCase
// ---------------------------------------------------------------------------

pub(super) fn skip_case_init(
    interp: &mut Interpreter,
    self_val: &Value,
    module: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "module", module)?;
    doctest_case_init(
        interp,
        self_val,
        Value::none(),
        Value::int(0),
        Value::none(),
        Value::none(),
        Value::none(),
    )
}

pub(super) fn skip_case_set_up(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    method(
        interp,
        self_val,
        "skipTest",
        &[Value::string(
            "DocTestSuite will not work with -O2 and above",
        )],
    )
}

pub(super) fn skip_case_short_description(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let module = interp.get_attr(self_val, "module")?;
    let mod_name = getattr_str(interp, &module, "__name__")?;
    Ok(Value::string(format!("Skipping tests from {mod_name}")))
}

// ---------------------------------------------------------------------------
// DocTestSuite
// ---------------------------------------------------------------------------

pub(super) fn doc_test_suite(
    interp: &mut Interpreter,
    module: Value,
    globs: Value,
    extraglobs: Value,
    test_finder: Value,
    options: IndexMap<String, Value>,
) -> Result<Value> {
    let finder = if test_finder.is_none() {
        let finder_cls = with_state(|s| Value::py_class(Rc::clone(&s.finder_cls)))?;
        call(interp, finder_cls, &[])?
    } else {
        test_finder
    };

    let module_val = normalize_module_native(interp, &module, 0)?;
    let tests_val = method_kw(
        interp,
        &finder,
        "find",
        std::slice::from_ref(&module_val),
        &[("globs", globs), ("extraglobs", extraglobs)],
    )?;

    let suite_cls = with_state(|s| Value::py_class(Rc::clone(&s.doctest_suite_cls)))?;
    let sys_mod = interp.load_module("sys")?;
    let flags = interp.get_attr(&sys_mod, "flags")?;
    let optimize = getattr_int(interp, &flags, "optimize")?;

    if !truthy(interp, &tests_val)? && optimize >= 2 {
        let suite = call(interp, suite_cls, &[])?;
        let skip_cls = with_state(|s| Value::py_class(Rc::clone(&s.skip_testcase_cls)))?;
        let skip_case = call(interp, skip_cls, &[module_val])?;
        method(interp, &suite, "addTest", &[skip_case])?;
        return Ok(suite);
    }

    method(interp, &tests_val, "sort", &[])?;
    let suite = call(interp, suite_cls, &[])?;
    let case_cls = with_state(|s| Value::py_class(Rc::clone(&s.testcase_cls)))?;
    let kw_vec: Vec<(String, Value)> = options.into_iter().collect();

    let tests = interp.collect_iterable(&tests_val)?;
    for test in tests {
        let examples = interp.get_attr(&test, "examples")?;
        if py_len(interp, &examples)? == 0 {
            continue;
        }
        let filename = interp.get_attr(&test, "filename")?;
        if !truthy(interp, &filename)? {
            let mut mfile = getattr_expect_str(interp, &module_val, "__file__")?;
            if mfile.ends_with(".pyc") {
                mfile.pop();
            }
            setattr_val(interp, &test, "filename", Value::string(mfile))?;
        }
        let case = call_expanded(interp, case_cls.clone(), &[test], &kw_vec)?;
        method(interp, &suite, "addTest", &[case])?;
    }

    Ok(suite)
}

// ---------------------------------------------------------------------------
// DocFileCase, DocFileTest, DocFileSuite
// ---------------------------------------------------------------------------

pub(super) fn docfile_case_id(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let test = interp.get_attr(self_val, "_dt_test")?;
    let name_s = getattr_str(interp, &test, "name")?;
    Ok(Value::string(name_s.replace('.', "_")))
}

pub(super) fn docfile_case_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let test = interp.get_attr(self_val, "_dt_test")?;
    interp.get_attr(&test, "filename")
}

pub(super) fn docfile_case_format_failure(
    interp: &mut Interpreter,
    self_val: &Value,
    err: Value,
) -> Result<Value> {
    let test = interp.get_attr(self_val, "_dt_test")?;
    let name_s = getattr_str(interp, &test, "name")?;
    let filename_s = getattr_str(interp, &test, "filename")?;
    let err_s = str_of(interp, &err)?;
    Ok(Value::string(format!(
        "Failed doctest test for {name_s}\n  File \"{filename_s}\", line 0\n\n{err_s}"
    )))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn doc_file_test(
    interp: &mut Interpreter,
    path: Value,
    module_relative: Value,
    package: Value,
    globs: Value,
    parser: Option<Value>,
    encoding: Value,
    options: IndexMap<String, Value>,
) -> Result<Value> {
    let globs_val = copy_dict_or_new(interp, &globs)?;
    let mod_rel = truthy(interp, &module_relative)?;

    if truthy(interp, &package)? && !mod_rel {
        return Err(value_error(
            "Package may only be specified for module-relative paths.",
        ));
    }

    let path_s = expect_str(interp, &path)?;
    let enc_s = if truthy(interp, &encoding)? {
        expect_str(interp, &encoding)?
    } else {
        "utf-8".to_string()
    };

    let (doc, resolved_path) =
        load_testfile_internal(interp, &path_s, &package, mod_rel, &enc_s, 0)?;

    if !py_contains(interp, &Value::string("__file__"), &globs_val)? {
        method(
            interp,
            &globs_val,
            "__setitem__",
            &[Value::string("__file__"), Value::string(&resolved_path)],
        )?;
    }

    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let name = method(
        interp,
        &os_path,
        "basename",
        &[Value::string(&resolved_path)],
    )?;

    let parser_val = match parser {
        Some(p) => p,
        None => with_state(|s| s.default_parser.clone())?,
    };
    let test = method(
        interp,
        &parser_val,
        "get_doctest",
        &[
            Value::string(doc),
            globs_val,
            name,
            Value::string(&resolved_path),
            Value::int(0),
        ],
    )?;

    let case_cls = with_state(|s| Value::py_class(Rc::clone(&s.docfile_case_cls)))?;
    let kw_vec: Vec<(String, Value)> = options.into_iter().collect();
    call_expanded(interp, case_cls, &[test], &kw_vec)
}

pub(super) fn doc_file_suite(
    interp: &mut Interpreter,
    paths: &[Value],
    mut kw: IndexMap<String, Value>,
) -> Result<Value> {
    let suite_cls = with_state(|s| Value::py_class(Rc::clone(&s.doctest_suite_cls)))?;
    let suite = call(interp, suite_cls, &[])?;

    let mod_rel = match kw.get("module_relative") {
        Some(v) => truthy(interp, v)?,
        None => true,
    };
    if mod_rel {
        let pkg = kw.get("package").cloned().unwrap_or_else(Value::none);
        let norm_pkg = normalize_module_native(interp, &pkg, 0)?;
        kw.insert("package".to_string(), norm_pkg);
    }

    // Pull DocFileTest parameters from `kw` so we call `doc_file_test` cleanly.
    let module_relative = kw
        .shift_remove("module_relative")
        .unwrap_or_else(|| Value::bool_(true));
    let package = kw.shift_remove("package").unwrap_or_else(Value::none);
    let globs = kw.shift_remove("globs").unwrap_or_else(Value::none);
    let parser = kw.shift_remove("parser");
    let encoding = kw.shift_remove("encoding").unwrap_or_else(Value::none);

    for path in paths {
        let case = doc_file_test(
            interp,
            path.clone(),
            module_relative.clone(),
            package.clone(),
            globs.clone(),
            parser.clone(),
            encoding.clone(),
            kw.clone(),
        )?;
        method(interp, &suite, "addTest", &[case])?;
    }

    Ok(suite)
}
