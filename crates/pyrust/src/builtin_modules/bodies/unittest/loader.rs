//! Native Rust implementation of `unittest.loader` (`TestLoader`, `_FailedTest`,
//! `defaultTestLoader`, `getTestCaseNames`, `makeSuite`, `findTestCases`).

use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::case::apply_skip_decorator;
use super::support::{
    call, call_kw, exc_type_by_name, getattr_opt, hasattr, is_callable, is_type_obj, isinstance,
    issubclass, make_bare_instance, method, method_kw, py_contains, py_eq, raise_exc_cls_from_none,
    repr_of, setattr_val, str_of, super_of, truthy, try_catch, type_error, warn_msg, with_state,
};

// ---------------------------------------------------------------------------
// _FailedTest & helpers
// ---------------------------------------------------------------------------

pub(super) fn failed_test_init(
    interp: &mut Interpreter,
    self_val: &Value,
    method_name: Value,
    exception: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "_exception", exception)?;
    let ft_cls = with_state(|s| Rc::clone(&s.failed_test_cls))?;
    let sup = super_of(interp, &ft_cls, self_val)?;
    let _ = method(interp, &sup, "__init__", &[method_name])?;
    Ok(Value::none())
}

pub(super) fn failed_test_getattr(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
) -> Result<Value> {
    let tm = interp.get_attr(self_val, "_testMethodName")?;
    if !py_eq(interp, &name, &tm)? {
        let name_s = str_of(interp, &name)?;
        return Err(PyError::attribute_error(
            format!("'_FailedTest' object has no attribute '{name_s}'"),
            Some(name_s),
            Some(self_val.clone()),
        ));
    }
    let exc = interp.get_attr(self_val, "_exception")?;
    let m_cls = with_state(|s| Rc::clone(&s.failed_test_method_cls))?;
    let m = make_bare_instance(&m_cls);
    setattr_val(interp, &m, "_exception", exc)?;
    Ok(m)
}

pub(super) fn failed_test_method_call(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let exc = interp.get_attr(self_val, "_exception")?;
    Err(PyError::raised(exc))
}

fn format_exc_str(interp: &mut Interpreter) -> Result<String> {
    let tb_mod = interp.load_module("traceback")?;
    let s = method(interp, &tb_mod, "format_exc", &[])?;
    str_of(interp, &s)
}

fn make_failed_test(
    interp: &mut Interpreter,
    methodname: &str,
    exception: Value,
    suite_class: &Value,
    message: String,
) -> Result<(Value, String)> {
    let ft_cls = with_state(|s| Value::py_class(Rc::clone(&s.failed_test_cls)))?;
    let test = call(interp, ft_cls, &[Value::string(methodname), exception])?;
    let suite = call(interp, suite_class.clone(), &[Value::tuple(vec![test])])?;
    Ok((suite, message))
}

fn make_failed_import_test(
    interp: &mut Interpreter,
    name: &str,
    suite_class: &Value,
) -> Result<(Value, String)> {
    let tb = format_exc_str(interp)?;
    let message = format!("Failed to import test module: {name}\n{tb}");
    let imp_err_cls = exc_type_by_name("ImportError")?;
    let exc = call(interp, imp_err_cls, &[Value::string(&message)])?;
    make_failed_test(interp, name, exc, suite_class, message)
}

fn make_failed_load_tests(
    interp: &mut Interpreter,
    name: &str,
    exception: Value,
    suite_class: &Value,
) -> Result<(Value, String)> {
    let tb = format_exc_str(interp)?;
    let message = format!("Failed to call load_tests:\n{tb}");
    make_failed_test(interp, name, exception, suite_class, message)
}

fn make_skipped_test(
    interp: &mut Interpreter,
    methodname: &str,
    exception: &Value,
    suite_class: &Value,
) -> Result<Value> {
    let reason = Value::string(str_of(interp, exception)?);
    let noop = Value::builtin_function("unittest._skipped_test_noop");
    let skipped = apply_skip_decorator(interp, reason, noop)?;
    let attrs = Value::dict(crate::value::PyDict::default());
    attrs.dict_insert(crate::value::PyKey::str_from(methodname), skipped)?;
    let tc_cls = with_state(|s| Value::py_class(Rc::clone(&s.test_case_cls)))?;
    let test_cls = call(
        interp,
        Value::builtin_function("type"),
        &[
            Value::string("ModuleSkipped"),
            Value::tuple(vec![tc_cls]),
            attrs,
        ],
    )?;
    let inst = call(interp, test_cls, &[Value::string(methodname)])?;
    call(interp, suite_class.clone(), &[Value::tuple(vec![inst])])
}

fn splitext_root(interp: &mut Interpreter, path: &str) -> Result<String> {
    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let split_val = method(interp, &os_path, "splitext", &[Value::string(path)])?;
    let parts = interp.collect_iterable(&split_val)?;
    str_of(interp, &parts[0])
}

// ---------------------------------------------------------------------------
// TestLoader
// ---------------------------------------------------------------------------

pub(super) fn test_loader_init(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    setattr_val(interp, self_val, "errors", Value::list(Vec::new()))?;
    setattr_val(
        interp,
        self_val,
        "_loading_packages",
        Value::set(crate::value::PySet::default()),
    )?;
    Ok(Value::none())
}

pub(super) fn test_loader_load_from_test_case(
    interp: &mut Interpreter,
    self_val: &Value,
    test_case_class: Value,
) -> Result<Value> {
    let ts_cls = with_state(|s| Value::py_class(Rc::clone(&s.test_suite_cls)))?;
    if issubclass(interp, &test_case_class, &ts_cls)? {
        return Err(type_error(
            "Test cases should not be derived from TestSuite. Maybe you meant to derive from TestCase?",
        ));
    }
    let tc_cls = with_state(|s| Value::py_class(Rc::clone(&s.test_case_cls)))?;
    let ftc_cls = with_state(|s| Value::py_class(Rc::clone(&s.function_test_case_cls)))?;

    let test_case_names =
        if test_case_class.is_identical_to(&tc_cls) || test_case_class.is_identical_to(&ftc_cls) {
            Vec::new()
        } else {
            let names_val = method(
                interp,
                self_val,
                "getTestCaseNames",
                std::slice::from_ref(&test_case_class),
            )?;
            let mut names = interp.collect_iterable(&names_val)?;
            if names.is_empty() && hasattr(interp, &test_case_class, "runTest")? {
                names.push(Value::string("runTest"));
            }
            names
        };

    let mut cases = Vec::with_capacity(test_case_names.len());
    for name in test_case_names {
        cases.push(call(interp, test_case_class.clone(), &[name])?);
    }
    let suite_cls = interp.get_attr(self_val, "suiteClass")?;
    call(interp, suite_cls, &[Value::list(cases)])
}

pub(super) fn test_loader_load_from_module(
    interp: &mut Interpreter,
    self_val: &Value,
    module: Value,
    pattern: Value,
) -> Result<Value> {
    let tc_cls = with_state(|s| Value::py_class(Rc::clone(&s.test_case_cls)))?;
    let ftc_cls = with_state(|s| Value::py_class(Rc::clone(&s.function_test_case_cls)))?;
    let dir_val = call(
        interp,
        Value::builtin_function("dir"),
        std::slice::from_ref(&module),
    )?;
    let dir_names = interp.collect_iterable(&dir_val)?;
    let mut tests = Vec::new();
    for name_val in dir_names {
        let name_s = str_of(interp, &name_val)?;
        let obj = interp.get_attr(&module, &name_s)?;
        if is_type_obj(&obj)
            && issubclass(interp, &obj, &tc_cls)?
            && !obj.is_identical_to(&tc_cls)
            && !obj.is_identical_to(&ftc_cls)
        {
            tests.push(method(interp, self_val, "loadTestsFromTestCase", &[obj])?);
        }
    }
    let load_tests = getattr_opt(interp, &module, "load_tests")?;
    let suite_cls = interp.get_attr(self_val, "suiteClass")?;
    let tests_suite = call(interp, suite_cls.clone(), &[Value::list(tests)])?;
    if let Some(lt_fn) = load_tests
        && !lt_fn.is_none()
    {
        match try_catch(interp, |interp| {
            call(
                interp,
                lt_fn,
                &[self_val.clone(), tests_suite.clone(), pattern],
            )
        })? {
            Ok(custom_suite) => return Ok(custom_suite),
            Err(caught) if caught.is_exception() => {
                let mod_name_val = interp.get_attr(&module, "__name__")?;
                let mod_name = str_of(interp, &mod_name_val)?;
                return caught.handle(interp, |interp, exc, _info| {
                    let (err_case, err_msg) =
                        make_failed_load_tests(interp, &mod_name, exc.clone(), &suite_cls)?;
                    let errors = interp.get_attr(self_val, "errors")?;
                    let _ = method(interp, &errors, "append", &[Value::string(err_msg)])?;
                    Ok(err_case)
                });
            }
            Err(caught) => return Err(caught.reraise()),
        }
    }
    Ok(tests_suite)
}

pub(super) fn test_loader_load_from_name(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
    module_arg: Value,
) -> Result<Value> {
    let name_s = str_of(interp, &name)?;
    let mut parts: Vec<String> = name_s.split('.').map(str::to_string).collect();
    let suite_cls = interp.get_attr(self_val, "suiteClass")?;
    let mut error_case: Option<Value> = None;
    let mut error_message: Option<String> = None;

    let module = if module_arg.is_none() {
        let mut parts_copy = parts.clone();
        let mut loaded: Option<Value> = None;
        while !parts_copy.is_empty() {
            let mod_name = parts_copy.join(".");
            match try_catch(interp, |interp| {
                call(
                    interp,
                    Value::builtin_function("__import__"),
                    &[Value::string(&mod_name)],
                )
            })? {
                Ok(m) => {
                    loaded = Some(m);
                    break;
                }
                Err(caught) if caught.is_builtin("ImportError") => {
                    let next_attr = parts_copy.pop().unwrap_or_default();
                    let (ec, em) = caught.handle(interp, |interp, _exc, _info| {
                        make_failed_import_test(interp, &next_attr, &suite_cls)
                    })?;
                    if parts_copy.is_empty() {
                        let errors = interp.get_attr(self_val, "errors")?;
                        let _ = method(interp, &errors, "append", &[Value::string(em)])?;
                        return Ok(ec);
                    }
                    error_case = Some(ec);
                    error_message = Some(em);
                }
                Err(caught) => return Err(caught.reraise()),
            }
        }
        parts = if parts.len() > 1 {
            parts[1..].to_vec()
        } else {
            Vec::new()
        };
        loaded.unwrap_or_else(Value::none)
    } else {
        module_arg
    };

    let mut obj = module;
    let mut parent = Value::none();
    for part in &parts {
        match try_catch(interp, |interp| interp.get_attr(&obj, part))? {
            Ok(next) => {
                parent = obj;
                obj = next;
            }
            Err(caught) if caught.is_builtin("AttributeError") => {
                let has_path = getattr_opt(interp, &obj, "__path__")?.is_some_and(|v| !v.is_none());
                if has_path && let Some(ec) = error_case {
                    caught.leave();
                    let errors = interp.get_attr(self_val, "errors")?;
                    let _ = method(
                        interp,
                        &errors,
                        "append",
                        &[Value::string(error_message.unwrap_or_default())],
                    )?;
                    return Ok(ec);
                }
                return caught.handle(interp, |interp, exc, _info| {
                    let tb = format_exc_str(interp)?;
                    let msg = format!("Failed to access attribute:\n{tb}");
                    let (ec, em) = make_failed_test(interp, part, exc.clone(), &suite_cls, msg)?;
                    let errors = interp.get_attr(self_val, "errors")?;
                    let _ = method(interp, &errors, "append", &[Value::string(em)])?;
                    Ok(ec)
                });
            }
            Err(caught) => return Err(caught.reraise()),
        }
    }

    let types_mod = interp.load_module("types")?;
    let mod_type = interp.get_attr(&types_mod, "ModuleType")?;
    let func_type = interp.get_attr(&types_mod, "FunctionType")?;
    let tc_cls = with_state(|s| Value::py_class(Rc::clone(&s.test_case_cls)))?;
    let ftc_cls = with_state(|s| Value::py_class(Rc::clone(&s.function_test_case_cls)))?;
    let ts_cls = with_state(|s| Value::py_class(Rc::clone(&s.test_suite_cls)))?;
    let skip_wrap_cls = with_state(|s| Value::py_class(Rc::clone(&s.skip_wrapper_cls)))?;

    if isinstance(interp, &obj, &mod_type)? {
        return method(interp, self_val, "loadTestsFromModule", &[obj]);
    }
    if is_type_obj(&obj)
        && issubclass(interp, &obj, &tc_cls)?
        && !obj.is_identical_to(&tc_cls)
        && !obj.is_identical_to(&ftc_cls)
    {
        return method(interp, self_val, "loadTestsFromTestCase", &[obj]);
    }
    if (isinstance(interp, &obj, &func_type)? || isinstance(interp, &obj, &skip_wrap_cls)?)
        && is_type_obj(&parent)
        && issubclass(interp, &parent, &tc_cls)?
        && let Some(last) = parts.last()
    {
        let inst = call(interp, parent, &[Value::string(last)])?;
        let bound = interp.get_attr(&inst, last)?;
        if !isinstance(interp, &bound, &func_type)? {
            return call(interp, suite_cls, &[Value::list(vec![inst])]);
        }
    }
    if isinstance(interp, &obj, &ts_cls)? {
        return Ok(obj);
    }
    if is_callable(interp, &obj)? {
        let test = call(interp, obj.clone(), &[])?;
        if isinstance(interp, &test, &ts_cls)? {
            return Ok(test);
        }
        if isinstance(interp, &test, &tc_cls)? {
            return call(interp, suite_cls, &[Value::list(vec![test])]);
        }
        let os = str_of(interp, &obj)?;
        let ts = str_of(interp, &test)?;
        return Err(type_error(format!(
            "calling {os} returned {ts}, not a test"
        )));
    }
    let os = str_of(interp, &obj)?;
    Err(type_error(format!(
        "don't know how to make test from: {os}"
    )))
}

pub(super) fn test_loader_load_from_names(
    interp: &mut Interpreter,
    self_val: &Value,
    names: Value,
    module: Value,
) -> Result<Value> {
    let mut suites = Vec::new();
    for name in interp.collect_iterable(&names)? {
        suites.push(method(
            interp,
            self_val,
            "loadTestsFromName",
            &[name, module.clone()],
        )?);
    }
    let suite_cls = interp.get_attr(self_val, "suiteClass")?;
    call(interp, suite_cls, &[Value::list(suites)])
}

pub(super) fn test_loader_get_test_case_names(
    interp: &mut Interpreter,
    self_val: &Value,
    test_case_class: Value,
) -> Result<Value> {
    let prefix_val = interp.get_attr(self_val, "testMethodPrefix")?;
    let prefix = str_of(interp, &prefix_val)?;
    let patterns_val = interp.get_attr(self_val, "testNamePatterns")?;
    let patterns = if patterns_val.is_none() {
        None
    } else {
        Some(interp.collect_iterable(&patterns_val)?)
    };

    let cls_mod_val = interp.get_attr(&test_case_class, "__module__")?;
    let cls_qual_val = interp.get_attr(&test_case_class, "__qualname__")?;
    let cls_mod = str_of(interp, &cls_mod_val)?;
    let cls_qual = str_of(interp, &cls_qual_val)?;
    let fnmatch_mod = if patterns.is_some() {
        Some(interp.load_module("fnmatch")?)
    } else {
        None
    };

    let dir_val = call(
        interp,
        Value::builtin_function("dir"),
        std::slice::from_ref(&test_case_class),
    )?;
    let dir_names = interp.collect_iterable(&dir_val)?;
    let mut test_fn_names = Vec::new();
    for attr_val in dir_names {
        let attr_name = str_of(interp, &attr_val)?;
        if !attr_name.starts_with(&prefix) {
            continue;
        }
        let test_func = interp.get_attr(&test_case_class, &attr_name)?;
        if !is_callable(interp, &test_func)? {
            continue;
        }
        if let (Some(pats), Some(fm)) = (&patterns, &fnmatch_mod) {
            let full_name = Value::string(format!("{cls_mod}.{cls_qual}.{attr_name}"));
            let mut matched = false;
            for pat in pats {
                let m = method(interp, fm, "fnmatchcase", &[full_name.clone(), pat.clone()])?;
                if truthy(interp, &m)? {
                    matched = true;
                    break;
                }
            }
            if !matched {
                continue;
            }
        }
        test_fn_names.push(attr_val);
    }

    let list_val = Value::list(test_fn_names);
    let sort_using = interp.get_attr(self_val, "sortTestMethodsUsing")?;
    if truthy(interp, &sort_using)? {
        let functools_mod = interp.load_module("functools")?;
        let key_fn = method(interp, &functools_mod, "cmp_to_key", &[sort_using])?;
        let _ = method_kw(interp, &list_val, "sort", &[], &[("key", key_fn)])?;
    }
    Ok(list_val)
}

pub(super) fn test_loader_discover(
    interp: &mut Interpreter,
    self_val: &Value,
    start_dir_arg: Value,
    pattern: Value,
    top_level_dir_arg: Value,
) -> Result<Value> {
    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let sys_mod = interp.load_module("sys")?;
    let sys_path = interp.get_attr(&sys_mod, "path")?;

    let original_top_level_dir = interp.get_attr(self_val, "_top_level_dir")?;
    let mut set_implicit_top = false;
    let top_level_raw = if top_level_dir_arg.is_none() && !original_top_level_dir.is_none() {
        original_top_level_dir.clone()
    } else if top_level_dir_arg.is_none() {
        set_implicit_top = true;
        start_dir_arg.clone()
    } else {
        top_level_dir_arg
    };

    let top_level_dir = method(interp, &os_path, "abspath", &[top_level_raw])?;
    if !py_contains(interp, &top_level_dir, &sys_path)? {
        let _ = method(
            interp,
            &sys_path,
            "insert",
            &[Value::int(0), top_level_dir.clone()],
        )?;
    }
    setattr_val(interp, self_val, "_top_level_dir", top_level_dir.clone())?;

    let mut is_not_importable = false;
    let start_abs = method(
        interp,
        &os_path,
        "abspath",
        std::slice::from_ref(&start_dir_arg),
    )?;
    let is_dir_val = method(interp, &os_path, "isdir", std::slice::from_ref(&start_abs))?;
    let start_dir = if truthy(interp, &is_dir_val)? {
        if !py_eq(interp, &start_abs, &top_level_dir)? {
            let init_py = method(
                interp,
                &os_path,
                "join",
                &[start_abs.clone(), Value::string("__init__.py")],
            )?;
            let is_f = method(interp, &os_path, "isfile", &[init_py])?;
            is_not_importable = !truthy(interp, &is_f)?;
        }
        start_abs
    } else {
        let start_s = str_of(interp, &start_dir_arg)?;
        match try_catch(interp, |interp| {
            call(
                interp,
                Value::builtin_function("__import__"),
                &[Value::string(&start_s)],
            )
        })? {
            Ok(_) => {
                let modules = interp.get_attr(&sys_mod, "modules")?;
                let the_module = interp.eval_index(&modules, Value::string(&start_s))?;
                let top_part = start_s.split('.').next().unwrap_or(&start_s).to_string();
                let mod_file = match getattr_opt(interp, &the_module, "__file__")? {
                    Some(f) if !f.is_none() => f,
                    _ => {
                        let mname = interp.get_attr(&the_module, "__name__")?;
                        let builtins = interp.get_attr(&sys_mod, "builtin_module_names")?;
                        let type_err = exc_type_by_name("TypeError")?;
                        let msg = if py_contains(interp, &mname, &builtins)? {
                            "Can not use builtin modules as dotted module names".to_string()
                        } else {
                            let mr = repr_of(interp, &the_module)?;
                            format!("don't know how to discover from {mr}")
                        };
                        return Err(raise_exc_cls_from_none(
                            interp,
                            &type_err,
                            &[Value::string(msg)],
                        )?);
                    }
                };
                let dirname = method(interp, &os_path, "dirname", &[mod_file])?;
                let resolved_start = method(interp, &os_path, "abspath", &[dirname])?;
                if set_implicit_top {
                    let top_dir = method(
                        interp,
                        self_val,
                        "_get_directory_containing_module",
                        &[Value::string(top_part)],
                    )?;
                    setattr_val(interp, self_val, "_top_level_dir", top_dir)?;
                    let _ = method(interp, &sys_path, "remove", &[top_level_dir])?;
                }
                resolved_start
            }
            Err(caught) if caught.is_builtin("ImportError") => {
                caught.leave();
                is_not_importable = true;
                start_dir_arg
            }
            Err(caught) => return Err(caught.reraise()),
        }
    };

    if is_not_importable {
        setattr_val(interp, self_val, "_top_level_dir", original_top_level_dir)?;
        let sr = repr_of(interp, &start_dir)?;
        return Err(PyError::import_error(
            "ImportError",
            format!("Start directory is not importable: {sr}"),
            None,
        ));
    }

    let find_res = (|| -> Result<Vec<Value>> {
        let iter_val = method(interp, self_val, "_find_tests", &[start_dir, pattern])?;
        interp.collect_iterable(&iter_val)
    })();
    let _ = setattr_val(interp, self_val, "_top_level_dir", original_top_level_dir);
    let tests = find_res?;
    let suite_cls = interp.get_attr(self_val, "suiteClass")?;
    call(interp, suite_cls, &[Value::list(tests)])
}

pub(super) fn test_loader_get_dir_containing_module(
    interp: &mut Interpreter,
    module_name: Value,
) -> Result<Value> {
    let sys_mod = interp.load_module("sys")?;
    let modules = interp.get_attr(&sys_mod, "modules")?;
    let module = interp.eval_index(&modules, module_name)?;
    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let mfile = interp.get_attr(&module, "__file__")?;
    let full_path = method(interp, &os_path, "abspath", &[mfile])?;
    let base_val = method(
        interp,
        &os_path,
        "basename",
        std::slice::from_ref(&full_path),
    )?;
    let base = str_of(interp, &base_val)?;
    let parent = method(interp, &os_path, "dirname", &[full_path])?;
    if base.to_lowercase().starts_with("__init__.py") {
        method(interp, &os_path, "dirname", &[parent])
    } else {
        Ok(parent)
    }
}

pub(super) fn test_loader_get_name_from_path(
    interp: &mut Interpreter,
    self_val: &Value,
    path: Value,
) -> Result<Value> {
    let top_level_dir = interp.get_attr(self_val, "_top_level_dir")?;
    if py_eq(interp, &path, &top_level_dir)? {
        return Ok(Value::string("."));
    }
    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let norm_val = method(interp, &os_path, "normpath", &[path])?;
    let norm = str_of(interp, &norm_val)?;
    let no_ext = splitext_root(interp, &norm)?;
    let relpath_val = method(
        interp,
        &os_path,
        "relpath",
        &[Value::string(no_ext), top_level_dir],
    )?;
    let is_abs_val = method(
        interp,
        &os_path,
        "isabs",
        std::slice::from_ref(&relpath_val),
    )?;
    if truthy(interp, &is_abs_val)? {
        return Err(PyError::named(
            "AssertionError",
            "Path must be within the project".to_string(),
        ));
    }
    let rel = str_of(interp, &relpath_val)?;
    if rel.starts_with("..") {
        return Err(PyError::named(
            "AssertionError",
            "Path must be within the project".to_string(),
        ));
    }
    let sep_val = interp.get_attr(&os_path, "sep")?;
    let sep = str_of(interp, &sep_val)?;
    Ok(Value::string(rel.replace(&sep, ".")))
}

pub(super) fn test_loader_get_module_from_name(
    interp: &mut Interpreter,
    name: Value,
) -> Result<Value> {
    let _ = call(
        interp,
        Value::builtin_function("__import__"),
        std::slice::from_ref(&name),
    )?;
    let sys_mod = interp.load_module("sys")?;
    let modules = interp.get_attr(&sys_mod, "modules")?;
    interp.eval_index(&modules, name)
}

pub(super) fn test_loader_match_path(
    interp: &mut Interpreter,
    path: Value,
    pattern: Value,
) -> Result<Value> {
    let fnmatch_mod = interp.load_module("fnmatch")?;
    method(interp, &fnmatch_mod, "fnmatch", &[path, pattern])
}

pub(super) fn test_loader_find_tests(
    interp: &mut Interpreter,
    self_val: &Value,
    start_dir: Value,
    pattern: Value,
) -> Result<Value> {
    let mut found = Vec::new();
    let loading_pkgs = interp.get_attr(self_val, "_loading_packages")?;
    let name = method(
        interp,
        self_val,
        "_get_name_from_path",
        std::slice::from_ref(&start_dir),
    )?;
    let name_s = str_of(interp, &name)?;
    if name_s != "." && !py_contains(interp, &name, &loading_pkgs)? {
        let pair = method(
            interp,
            self_val,
            "_find_test_path",
            &[start_dir.clone(), pattern.clone()],
        )?;
        let parts = interp.collect_iterable(&pair)?;
        let tests = parts.first().cloned().unwrap_or_else(Value::none);
        let should_recurse = parts
            .get(1)
            .map(|v| truthy(interp, v))
            .transpose()?
            .unwrap_or(false);
        if !tests.is_none() {
            found.push(tests);
        }
        if !should_recurse {
            return Ok(Value::list(found));
        }
    }

    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let raw_paths = method(interp, &os_mod, "listdir", std::slice::from_ref(&start_dir))?;
    let sorted_paths = call(interp, Value::builtin_function("sorted"), &[raw_paths])?;
    for path in interp.collect_iterable(&sorted_paths)? {
        let full_path = method(interp, &os_path, "join", &[start_dir.clone(), path])?;
        let pair = method(
            interp,
            self_val,
            "_find_test_path",
            &[full_path.clone(), pattern.clone()],
        )?;
        let parts = interp.collect_iterable(&pair)?;
        let tests = parts.first().cloned().unwrap_or_else(Value::none);
        let should_recurse = parts
            .get(1)
            .map(|v| truthy(interp, v))
            .transpose()?
            .unwrap_or(false);
        if !tests.is_none() {
            found.push(tests);
        }
        if should_recurse {
            let pkg_name = method(
                interp,
                self_val,
                "_get_name_from_path",
                std::slice::from_ref(&full_path),
            )?;
            let _ = method(
                interp,
                &loading_pkgs,
                "add",
                std::slice::from_ref(&pkg_name),
            )?;
            let sub_res = method(
                interp,
                self_val,
                "_find_tests",
                &[full_path, pattern.clone()],
            );
            let _ = method(interp, &loading_pkgs, "discard", &[pkg_name]);
            for item in interp.collect_iterable(&sub_res?)? {
                found.push(item);
            }
        }
    }
    Ok(Value::list(found))
}

pub(super) fn test_loader_find_test_path(
    interp: &mut Interpreter,
    self_val: &Value,
    full_path: Value,
    pattern: Value,
) -> Result<Value> {
    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let basename = method(
        interp,
        &os_path,
        "basename",
        std::slice::from_ref(&full_path),
    )?;
    let suite_cls = interp.get_attr(self_val, "suiteClass")?;

    let is_file_val = method(interp, &os_path, "isfile", std::slice::from_ref(&full_path))?;
    let is_dir_val = if truthy(interp, &is_file_val)? {
        Value::bool_(false)
    } else {
        method(interp, &os_path, "isdir", std::slice::from_ref(&full_path))?
    };

    if truthy(interp, &is_file_val)? {
        let valid_re = with_state(|s| s.valid_module_name.clone())?;
        let matched_mod = method(interp, &valid_re, "match", std::slice::from_ref(&basename))?;
        if !truthy(interp, &matched_mod)? {
            return Ok(Value::tuple(vec![Value::none(), Value::bool_(false)]));
        }
        let matched_pat = method(
            interp,
            self_val,
            "_match_path",
            &[basename, full_path.clone(), pattern.clone()],
        )?;
        if !truthy(interp, &matched_pat)? {
            return Ok(Value::tuple(vec![Value::none(), Value::bool_(false)]));
        }
        let name = method(
            interp,
            self_val,
            "_get_name_from_path",
            std::slice::from_ref(&full_path),
        )?;
        let name_s = str_of(interp, &name)?;
        let skip_cls = with_state(|s| Rc::clone(&s.skip_test_cls))?;
        match try_catch(interp, |interp| {
            method(interp, self_val, "_get_module_from_name", &[name])
        })? {
            Ok(module) => {
                let raw_mod_file = getattr_opt(interp, &module, "__file__")?
                    .filter(|v| !v.is_none())
                    .unwrap_or_else(|| full_path.clone());
                let mod_file = method(interp, &os_path, "abspath", &[raw_mod_file])?;
                let rp_val = method(interp, &os_path, "realpath", &[mod_file])?;
                let fp_val = method(
                    interp,
                    &os_path,
                    "realpath",
                    std::slice::from_ref(&full_path),
                )?;
                let rp_s = str_of(interp, &rp_val)?;
                let fp_s = str_of(interp, &fp_val)?;
                let realpath = splitext_root(interp, &rp_s)?;
                let fullpath_noext = splitext_root(interp, &fp_s)?;
                if realpath.to_lowercase() != fullpath_noext.to_lowercase() {
                    let md_val = method(interp, &os_path, "dirname", &[Value::string(&realpath)])?;
                    let module_dir = str_of(interp, &md_val)?;
                    let base_val = method(
                        interp,
                        &os_path,
                        "basename",
                        std::slice::from_ref(&full_path),
                    )?;
                    let base_s = str_of(interp, &base_val)?;
                    let mod_name = splitext_root(interp, &base_s)?;
                    let ed_val = method(interp, &os_path, "dirname", &[full_path])?;
                    let expected_dir = str_of(interp, &ed_val)?;
                    let msg = format!(
                        "{} module incorrectly imported from {}. Expected {}. Is this module globally installed?",
                        repr_of(interp, &Value::string(mod_name))?,
                        repr_of(interp, &Value::string(module_dir))?,
                        repr_of(interp, &Value::string(expected_dir))?,
                    );
                    return Err(PyError::import_error("ImportError", msg, None));
                }
                let loaded = method_kw(
                    interp,
                    self_val,
                    "loadTestsFromModule",
                    &[module],
                    &[("pattern", pattern)],
                )?;
                Ok(Value::tuple(vec![loaded, Value::bool_(false)]))
            }
            Err(caught) if caught.is_class(&skip_cls) => {
                let exc = caught.exc.clone();
                caught.leave();
                let skipped = make_skipped_test(interp, &name_s, &exc, &suite_cls)?;
                Ok(Value::tuple(vec![skipped, Value::bool_(false)]))
            }
            Err(caught) => caught.handle(interp, |interp, _exc, _info| {
                let (ec, em) = make_failed_import_test(interp, &name_s, &suite_cls)?;
                let errors = interp.get_attr(self_val, "errors")?;
                let _ = method(interp, &errors, "append", &[Value::string(em)])?;
                Ok(Value::tuple(vec![ec, Value::bool_(false)]))
            }),
        }
    } else if truthy(interp, &is_dir_val)? {
        let init_py = method(
            interp,
            &os_path,
            "join",
            &[full_path.clone(), Value::string("__init__.py")],
        )?;
        let has_init = method(interp, &os_path, "isfile", &[init_py])?;
        if !truthy(interp, &has_init)? {
            return Ok(Value::tuple(vec![Value::none(), Value::bool_(false)]));
        }
        let name = method(interp, self_val, "_get_name_from_path", &[full_path])?;
        let name_s = str_of(interp, &name)?;
        let skip_cls = with_state(|s| Rc::clone(&s.skip_test_cls))?;
        match try_catch(interp, |interp| {
            method(
                interp,
                self_val,
                "_get_module_from_name",
                std::slice::from_ref(&name),
            )
        })? {
            Ok(package) => {
                let load_tests = getattr_opt(interp, &package, "load_tests")?;
                let loading_pkgs = interp.get_attr(self_val, "_loading_packages")?;
                let _ = method(interp, &loading_pkgs, "add", std::slice::from_ref(&name))?;
                let res = method_kw(
                    interp,
                    self_val,
                    "loadTestsFromModule",
                    &[package],
                    &[("pattern", pattern)],
                );
                let _ = method(interp, &loading_pkgs, "discard", &[name]);
                let tests = res?;
                let recurse = load_tests.is_none_or(|v| v.is_none());
                Ok(Value::tuple(vec![tests, Value::bool_(recurse)]))
            }
            Err(caught) if caught.is_class(&skip_cls) => {
                let exc = caught.exc.clone();
                caught.leave();
                let skipped = make_skipped_test(interp, &name_s, &exc, &suite_cls)?;
                Ok(Value::tuple(vec![skipped, Value::bool_(false)]))
            }
            Err(caught) => caught.handle(interp, |interp, _exc, _info| {
                let (ec, em) = make_failed_import_test(interp, &name_s, &suite_cls)?;
                let errors = interp.get_attr(self_val, "errors")?;
                let _ = method(interp, &errors, "append", &[Value::string(em)])?;
                Ok(Value::tuple(vec![ec, Value::bool_(false)]))
            }),
        }
    } else {
        Ok(Value::tuple(vec![Value::none(), Value::bool_(false)]))
    }
}

// ---------------------------------------------------------------------------
// Deprecated module-level loader helpers
// ---------------------------------------------------------------------------

fn make_loader(
    interp: &mut Interpreter,
    prefix: Value,
    sort_using: Value,
    suite_class: Option<Value>,
    test_name_patterns: Option<Value>,
) -> Result<Value> {
    let loader_cls = with_state(|s| Value::py_class(Rc::clone(&s.test_loader_cls)))?;
    let loader = call(interp, loader_cls, &[])?;
    setattr_val(interp, &loader, "sortTestMethodsUsing", sort_using)?;
    setattr_val(interp, &loader, "testMethodPrefix", prefix)?;
    if let Some(pats) = test_name_patterns {
        setattr_val(interp, &loader, "testNamePatterns", pats)?;
    }
    if let Some(sc) = suite_class
        && truthy(interp, &sc)?
    {
        setattr_val(interp, &loader, "suiteClass", sc)?;
    }
    Ok(loader)
}

pub(super) fn get_test_case_names_fn(
    interp: &mut Interpreter,
    test_case_class: Value,
    prefix: Value,
    sort_using: Value,
    test_name_patterns: Value,
) -> Result<Value> {
    warn_msg(
        interp,
        "unittest.getTestCaseNames() is deprecated and will be removed in Python 3.13. Please use unittest.TestLoader.getTestCaseNames() instead.",
        "DeprecationWarning",
        2,
    )?;
    let loader = make_loader(interp, prefix, sort_using, None, Some(test_name_patterns))?;
    method(interp, &loader, "getTestCaseNames", &[test_case_class])
}

pub(super) fn make_suite_fn(
    interp: &mut Interpreter,
    test_case_class: Value,
    prefix: Value,
    sort_using: Value,
    suite_class: Value,
) -> Result<Value> {
    warn_msg(
        interp,
        "unittest.makeSuite() is deprecated and will be removed in Python 3.13. Please use unittest.TestLoader.loadTestsFromTestCase() instead.",
        "DeprecationWarning",
        2,
    )?;
    let loader = make_loader(interp, prefix, sort_using, Some(suite_class), None)?;
    method(interp, &loader, "loadTestsFromTestCase", &[test_case_class])
}

pub(super) fn find_test_cases_fn(
    interp: &mut Interpreter,
    module: Value,
    prefix: Value,
    sort_using: Value,
    suite_class: Value,
) -> Result<Value> {
    warn_msg(
        interp,
        "unittest.findTestCases() is deprecated and will be removed in Python 3.13. Please use unittest.TestLoader.loadTestsFromModule() instead.",
        "DeprecationWarning",
        2,
    )?;
    let loader = make_loader(interp, prefix, sort_using, Some(suite_class), None)?;
    method(interp, &loader, "loadTestsFromModule", &[module])
}

#[allow(dead_code)]
fn _keep_call_kw() {
    let _ = call_kw;
}
