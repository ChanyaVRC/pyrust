//! Top-level test, script, and debugging API for the native Rust `doctest` module:
//! `register_optionflag`, `testmod`, `testfile`, `run_docstring_examples`,
//! `script_from_examples`, `testsource`, `debug_src`, `debug_script`, `debug`, `_test`.

use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::{Interpreter, lookup_exc_class};
use crate::value::{PyDict, Value};

use super::support::{
    FAIL_FAST, call, call_kw, comment_line, copy_dict_or_new, expect_str, get_master,
    get_optionflags_dict, getattr_expect_str, getattr_int, getattr_truthy, isinstance,
    load_testfile_internal, make_test_results, method, method_kw, normalize_module_native,
    py_contains, py_eq, py_int_val, py_len, py_print, raise_exc_cls, repr_of, set_master, str_of,
    truthy, try_catch, type_error, value_error, with_state,
};

// ---------------------------------------------------------------------------
// register_optionflag
// ---------------------------------------------------------------------------

pub(super) fn register_optionflag(interp: &mut Interpreter, name: Value) -> Result<Value> {
    let opt_dict = get_optionflags_dict(interp)?;
    let count = py_len(interp, &opt_dict)?;
    let next_bit = 1i64.checked_shl(count as u32).unwrap_or(0);
    method(
        interp,
        &opt_dict,
        "setdefault",
        &[name, Value::int(next_bit)],
    )
}

// ---------------------------------------------------------------------------
// testmod
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn testmod(
    interp: &mut Interpreter,
    m: Value,
    name: Value,
    globs: Value,
    verbose: Value,
    report: Value,
    optionflags: Value,
    extraglobs: Value,
    raise_on_error: Value,
    exclude_empty: Value,
) -> Result<Value> {
    let mod_val = if m.is_none() {
        let sys_mod = interp.load_module("sys")?;
        let modules = interp.get_attr(&sys_mod, "modules")?;
        method(interp, &modules, "get", &[Value::string("__main__")])?
    } else {
        m
    };

    let inspect_mod = interp.load_module("inspect")?;
    let is_mod = method(
        interp,
        &inspect_mod,
        "ismodule",
        std::slice::from_ref(&mod_val),
    )?;
    if !truthy(interp, &is_mod)? {
        let r = repr_of(interp, &mod_val)?;
        return Err(type_error(format!("testmod: module required; {r}")));
    }

    let name_val = if name.is_none() {
        interp.get_attr(&mod_val, "__name__")?
    } else {
        name
    };

    let finder_cls = with_state(|s| Value::py_class(Rc::clone(&s.finder_cls)))?;
    let finder = call_kw(interp, finder_cls, &[], &[("exclude_empty", exclude_empty)])?;

    let runner_cls = if truthy(interp, &raise_on_error)? {
        with_state(|s| Value::py_class(Rc::clone(&s.debug_runner_cls)))?
    } else {
        with_state(|s| Value::py_class(Rc::clone(&s.runner_cls)))?
    };
    let runner = call_kw(
        interp,
        runner_cls,
        &[],
        &[("verbose", verbose), ("optionflags", optionflags)],
    )?;

    let tests_val = method_kw(
        interp,
        &finder,
        "find",
        &[mod_val, name_val],
        &[("globs", globs), ("extraglobs", extraglobs)],
    )?;
    let tests = interp.collect_iterable(&tests_val)?;
    for test in tests {
        method(interp, &runner, "run", &[test])?;
    }

    if truthy(interp, &report)? {
        method(interp, &runner, "summarize", &[])?;
    }

    let cur_master = get_master(interp)?;
    if cur_master.is_none() {
        set_master(interp, runner.clone())?;
    } else {
        method(interp, &cur_master, "merge", std::slice::from_ref(&runner))?;
    }

    let failures = getattr_int(interp, &runner, "failures")?;
    let tries = getattr_int(interp, &runner, "tries")?;
    make_test_results(interp, failures, tries)
}

// ---------------------------------------------------------------------------
// testfile
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn testfile(
    interp: &mut Interpreter,
    filename: Value,
    module_relative: Value,
    name: Value,
    package: Value,
    globs: Value,
    verbose: Value,
    report: Value,
    optionflags: Value,
    extraglobs: Value,
    raise_on_error: Value,
    parser: Option<Value>,
    encoding: Value,
) -> Result<Value> {
    let mod_rel = truthy(interp, &module_relative)?;
    if truthy(interp, &package)? && !mod_rel {
        return Err(value_error(
            "Package may only be specified for module-relative paths.",
        ));
    }

    let fname_s = expect_str(interp, &filename)?;
    let enc_s = if truthy(interp, &encoding)? {
        expect_str(interp, &encoding)?
    } else {
        "utf-8".to_string()
    };

    let (text, resolved_filename) =
        load_testfile_internal(interp, &fname_s, &package, mod_rel, &enc_s, 0)?;

    let name_val = if name.is_none() {
        let os_mod = interp.load_module("os")?;
        let os_path = interp.get_attr(&os_mod, "path")?;
        method(
            interp,
            &os_path,
            "basename",
            &[Value::string(&resolved_filename)],
        )?
    } else {
        name
    };

    let globs_val = copy_dict_or_new(interp, &globs)?;
    if !extraglobs.is_none() {
        method(interp, &globs_val, "update", &[extraglobs])?;
    }
    if !py_contains(interp, &Value::string("__name__"), &globs_val)? {
        method(
            interp,
            &globs_val,
            "__setitem__",
            &[Value::string("__name__"), Value::string("__main__")],
        )?;
    }

    let runner_cls = if truthy(interp, &raise_on_error)? {
        with_state(|s| Value::py_class(Rc::clone(&s.debug_runner_cls)))?
    } else {
        with_state(|s| Value::py_class(Rc::clone(&s.runner_cls)))?
    };
    let runner = call_kw(
        interp,
        runner_cls,
        &[],
        &[("verbose", verbose), ("optionflags", optionflags)],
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
            Value::string(text),
            globs_val,
            name_val,
            Value::string(&resolved_filename),
            Value::int(0),
        ],
    )?;
    method(interp, &runner, "run", &[test])?;

    if truthy(interp, &report)? {
        method(interp, &runner, "summarize", &[])?;
    }

    let cur_master = get_master(interp)?;
    if cur_master.is_none() {
        set_master(interp, runner.clone())?;
    } else {
        method(interp, &cur_master, "merge", std::slice::from_ref(&runner))?;
    }

    let failures = getattr_int(interp, &runner, "failures")?;
    let tries = getattr_int(interp, &runner, "tries")?;
    make_test_results(interp, failures, tries)
}

// ---------------------------------------------------------------------------
// run_docstring_examples
// ---------------------------------------------------------------------------

pub(super) fn run_docstring_examples(
    interp: &mut Interpreter,
    f: Value,
    globs: Value,
    verbose: Value,
    name: Value,
    compileflags: Value,
    optionflags: Value,
) -> Result<Value> {
    let finder_cls = with_state(|s| Value::py_class(Rc::clone(&s.finder_cls)))?;
    let finder = call_kw(
        interp,
        finder_cls,
        &[],
        &[
            ("verbose", verbose.clone()),
            ("recurse", Value::bool_(false)),
        ],
    )?;
    let runner_cls = with_state(|s| Value::py_class(Rc::clone(&s.runner_cls)))?;
    let runner = call_kw(
        interp,
        runner_cls,
        &[],
        &[("verbose", verbose), ("optionflags", optionflags)],
    )?;
    let tests_val = method_kw(interp, &finder, "find", &[f, name], &[("globs", globs)])?;
    let tests = interp.collect_iterable(&tests_val)?;
    for test in tests {
        method_kw(
            interp,
            &runner,
            "run",
            &[test],
            &[("compileflags", compileflags.clone())],
        )?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Debugging & script extraction support
// ---------------------------------------------------------------------------

pub(super) fn script_from_examples(interp: &mut Interpreter, s: Value) -> Result<Value> {
    let parser_cls = with_state(|st| Value::py_class(Rc::clone(&st.parser_cls)))?;
    let parser = call(interp, parser_cls, &[])?;
    let pieces_val = method(interp, &parser, "parse", &[s])?;
    let pieces = interp.collect_iterable(&pieces_val)?;
    let example_cls = with_state(|st| Value::py_class(Rc::clone(&st.example_cls)))?;

    let mut output: Vec<String> = Vec::new();
    for piece in pieces {
        if isinstance(interp, &piece, &example_cls)? {
            let source = getattr_expect_str(interp, &piece, "source")?;
            let stripped_src = source.strip_suffix('\n').unwrap_or(&source);
            output.push(stripped_src.to_owned());

            let want = getattr_expect_str(interp, &piece, "want")?;
            if !want.is_empty() {
                output.push("# Expected:".to_string());
                let want_lines: Vec<&str> = want.split('\n').collect();
                for line in &want_lines[..want_lines.len().saturating_sub(1)] {
                    output.push(format!("## {line}"));
                }
            }
        } else {
            let text = expect_str(interp, &piece)?;
            let text_lines: Vec<&str> = text.split('\n').collect();
            for line in &text_lines[..text_lines.len().saturating_sub(1)] {
                output.push(comment_line(line));
            }
        }
    }

    while output.last().is_some_and(|l| l == "#") {
        output.pop();
    }
    while output.first().is_some_and(|l| l == "#") {
        output.remove(0);
    }

    let mut joined = output.join("\n");
    joined.push('\n');
    Ok(Value::string(joined))
}

pub(super) fn testsource(interp: &mut Interpreter, module: Value, name: Value) -> Result<Value> {
    let mod_val = normalize_module_native(interp, &module, 0)?;
    let finder_cls = with_state(|s| Value::py_class(Rc::clone(&s.finder_cls)))?;
    let finder = call(interp, finder_cls, &[])?;
    let tests_val = method(interp, &finder, "find", &[mod_val])?;
    let tests = interp.collect_iterable(&tests_val)?;

    let mut found: Option<Value> = None;
    for t in tests {
        let tname = interp.get_attr(&t, "name")?;
        if py_eq(interp, &tname, &name)? {
            found = Some(t);
            break;
        }
    }
    let Some(test) = found else {
        let ve_cls = lookup_exc_class("ValueError")
            .map(Value::py_class)
            .unwrap_or_else(Value::none);
        return Err(raise_exc_cls(
            interp,
            &ve_cls,
            &[name, Value::string("not found in tests")],
        )?);
    };
    let docstring = interp.get_attr(&test, "docstring")?;
    script_from_examples(interp, docstring)
}

pub(super) fn debug_src(
    interp: &mut Interpreter,
    src: Value,
    pm: Value,
    globs: Value,
) -> Result<Value> {
    let testsrc = script_from_examples(interp, src)?;
    debug_script(interp, testsrc, pm, globs)
}

pub(super) fn debug_script(
    interp: &mut Interpreter,
    src: Value,
    pm: Value,
    globs: Value,
) -> Result<Value> {
    let pdb_mod = interp.load_module("pdb")?;
    let pdb_cls = interp.get_attr(&pdb_mod, "Pdb")?;

    let globs_val = if truthy(interp, &globs)? {
        method(interp, &globs, "copy", &[])?
    } else {
        Value::dict(PyDict::default())
    };

    if truthy(interp, &pm)? {
        match try_catch(interp, |interp| {
            call(
                interp,
                Value::builtin_function("exec"),
                &[src.clone(), globs_val.clone(), globs_val.clone()],
            )
        })? {
            Ok(_) => {}
            Err(caught) => {
                let exc_val = caught.exc.clone();
                let exc_tb = caught.traceback(interp);
                caught.leave();
                py_print(interp, &[exc_val])?;
                let p = call_kw(interp, pdb_cls, &[], &[("nosigint", Value::bool_(true))])?;
                method(interp, &p, "reset", &[])?;
                method(interp, &p, "interaction", &[Value::none(), exc_tb])?;
            }
        }
    } else {
        let p = call_kw(interp, pdb_cls, &[], &[("nosigint", Value::bool_(true))])?;
        let src_repr = repr_of(interp, &src)?;
        let cmd = format!("exec({src_repr})");
        method(
            interp,
            &p,
            "run",
            &[Value::string(cmd), globs_val.clone(), globs_val],
        )?;
    }

    Ok(Value::none())
}

pub(super) fn debug(
    interp: &mut Interpreter,
    module: Value,
    name: Value,
    pm: Value,
) -> Result<Value> {
    let mod_val = normalize_module_native(interp, &module, 0)?;
    let testsrc = testsource(interp, mod_val.clone(), name)?;
    let mod_dict = interp.get_attr(&mod_val, "__dict__")?;
    debug_script(interp, testsrc, pm, mod_dict)
}

// ---------------------------------------------------------------------------
// _test() CLI entrypoint
// ---------------------------------------------------------------------------

pub(super) fn cli_test(interp: &mut Interpreter) -> Result<Value> {
    let argparse_mod = interp.load_module("argparse")?;
    let ap_cls = interp.get_attr(&argparse_mod, "ArgumentParser")?;
    let parser = call_kw(
        interp,
        ap_cls,
        &[],
        &[("description", Value::string("doctest runner"))],
    )?;

    let opt_dict = get_optionflags_dict(interp)?;
    let opt_keys = method(interp, &opt_dict, "keys", &[])?;

    method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("-v"), Value::string("--verbose")],
        &[
            ("action", Value::string("store_true")),
            ("default", Value::bool_(false)),
            (
                "help",
                Value::string("print very verbose output for all tests"),
            ),
        ],
    )?;
    method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("-o"), Value::string("--option")],
        &[
            ("action", Value::string("append")),
            ("choices", opt_keys),
            ("default", Value::list(Vec::new())),
            (
                "help",
                Value::string(
                    "specify a doctest option flag to apply to the test run; may be specified more than once to apply multiple options",
                ),
            ),
        ],
    )?;
    method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("-f"), Value::string("--fail-fast")],
        &[
            ("action", Value::string("store_true")),
            (
                "help",
                Value::string(
                    "stop running tests after first failure (this is a shorthand for -o FAIL_FAST, and is in addition to any other -o options)",
                ),
            ),
        ],
    )?;
    method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("file")],
        &[
            ("nargs", Value::string("+")),
            ("help", Value::string("file containing the tests to run")),
        ],
    )?;

    let args = method(interp, &parser, "parse_args", &[])?;
    let testfiles_val = interp.get_attr(&args, "file")?;
    let testfiles = interp.collect_iterable(&testfiles_val)?;
    let verbose = interp.get_attr(&args, "verbose")?;
    let option_list_val = interp.get_attr(&args, "option")?;
    let option_list = interp.collect_iterable(&option_list_val)?;

    let mut options: i64 = 0;
    for opt in option_list {
        let flag = method(interp, &opt_dict, "__getitem__", &[opt])?;
        options |= py_int_val(interp, &flag)?;
    }
    if getattr_truthy(interp, &args, "fail_fast")? {
        options |= FAIL_FAST;
    }

    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let sys_mod = interp.load_module("sys")?;
    let sys_path = interp.get_attr(&sys_mod, "path")?;

    for file_val in testfiles {
        let fname = str_of(interp, &file_val)?;
        let res = if fname.ends_with(".py") {
            let split = method(interp, &os_path, "split", &[file_val])?;
            let parts = interp.collect_iterable(&split)?;
            let dirname = parts[0].clone();
            let base = expect_str(interp, &parts[1])?;
            let mod_name = &base[..base.len() - 3];
            method(interp, &sys_path, "insert", &[Value::int(0), dirname])?;
            let imported = call(
                interp,
                Value::builtin_function("__import__"),
                &[Value::string(mod_name)],
            );
            let _ = method(interp, &sys_path, "pop", &[Value::int(0)]);
            let m = imported?;
            testmod(
                interp,
                m,
                Value::none(),
                Value::none(),
                verbose.clone(),
                Value::bool_(true),
                Value::int(options),
                Value::none(),
                Value::bool_(false),
                Value::bool_(false),
            )?
        } else {
            testfile(
                interp,
                file_val,
                Value::bool_(false),
                Value::none(),
                Value::none(),
                Value::none(),
                verbose.clone(),
                Value::bool_(true),
                Value::int(options),
                Value::none(),
                Value::bool_(false),
                None,
                Value::none(),
            )?
        };
        let parts = interp.collect_iterable(&res)?;
        let failures = py_int_val(interp, &parts[0])?;
        if failures != 0 {
            return Ok(Value::int(1));
        }
    }

    Ok(Value::int(0))
}
