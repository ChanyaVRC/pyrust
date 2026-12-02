//! Native Rust implementation of `unittest.main` (`TestProgram` / `main`)
//! using native `argparse.ArgumentParser`, matching CPython 3.12.3
//! `Lib/unittest/main.py`.

use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::signals::install_handler;
use super::support::{
    call, call_kw, is_type_obj, isinstance, method, method_kw, primitive_type, py_len, setattr_val,
    str_of, truthy, try_catch, warn_msg, with_state,
};

pub(super) const NO_TESTS_EXITCODE: i64 = 5;

pub(super) const MAIN_EXAMPLES: &str = "\
Examples:
  %(prog)s test_module               - run tests from test_module
  %(prog)s module.TestClass          - run tests from module.TestClass
  %(prog)s module.Class.test_method  - run specified test method
  %(prog)s path/to/test_file.py      - run tests from test_file.py
";

pub(super) const MODULE_EXAMPLES: &str = "\
Examples:
  %(prog)s                           - run default set of tests
  %(prog)s MyTestSuite               - run suite 'MyTestSuite'
  %(prog)s MyTestCase.testSomething  - run MyTestCase.testSomething
  %(prog)s MyTestCase                - run all 'test*' test methods
                                       in MyTestCase
";

pub(super) fn convert_name(interp: &mut Interpreter, name: Value) -> Result<Value> {
    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let name_s = str_of(interp, &name)?;
    let is_f = method(interp, &os_path, "isfile", std::slice::from_ref(&name))?;
    if truthy(interp, &is_f)? && name_s.to_lowercase().ends_with(".py") {
        let mut effective = name_s;
        let is_a = method(interp, &os_path, "isabs", &[Value::string(&effective)])?;
        if truthy(interp, &is_a)? {
            let cwd = method(interp, &os_mod, "getcwd", &[])?;
            let rel_val = method(
                interp,
                &os_path,
                "relpath",
                &[Value::string(&effective), cwd],
            )?;
            let rel_s = str_of(interp, &rel_val)?;
            let pardir_val = interp.get_attr(&os_mod, "pardir")?;
            let pardir = str_of(interp, &pardir_val)?;
            let rel_is_abs = method(interp, &os_path, "isabs", std::slice::from_ref(&rel_val))?;
            if truthy(interp, &rel_is_abs)? || rel_s.starts_with(&pardir) {
                return Ok(Value::string(effective));
            }
            effective = rel_s;
        }
        let norm_val = method(interp, &os_path, "normpath", &[Value::string(effective)])?;
        let norm = str_of(interp, &norm_val)?;
        let stripped = norm.strip_suffix(".py").or_else(|| {
            if norm.len() >= 3 {
                Some(&norm[..norm.len() - 3])
            } else {
                None
            }
        });
        let dotted = stripped.unwrap_or(&norm).replace(['\\', '/'], ".");
        return Ok(Value::string(dotted));
    }
    Ok(name)
}

pub(super) fn convert_names(interp: &mut Interpreter, names: Value) -> Result<Value> {
    let mut out = Vec::new();
    for n in interp.collect_iterable(&names)? {
        out.push(convert_name(interp, n)?);
    }
    Ok(Value::list(out))
}

pub(super) fn convert_select_pattern(interp: &mut Interpreter, pattern: Value) -> Result<Value> {
    let pat_s = str_of(interp, &pattern)?;
    if !pat_s.contains('*') {
        Ok(Value::string(format!("*{pat_s}*")))
    } else {
        Ok(pattern)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn test_program_init(
    interp: &mut Interpreter,
    self_val: &Value,
    module_arg: Value,
    default_test: Value,
    argv_arg: Value,
    test_runner: Value,
    test_loader_arg: Option<Value>,
    exit: Value,
    verbosity: Value,
    failfast: Value,
    catchbreak: Value,
    buffer: Value,
    warnings_arg: Value,
    tb_locals: Value,
    durations: Value,
) -> Result<Value> {
    let str_ty = primitive_type("str")?;
    let resolved_module = if isinstance(interp, &module_arg, &str_ty)? {
        let mod_name = str_of(interp, &module_arg)?;
        let mut m = call(
            interp,
            Value::builtin_function("__import__"),
            &[Value::string(&mod_name)],
        )?;
        for part in mod_name.split('.').skip(1) {
            m = interp.get_attr(&m, part)?;
        }
        m
    } else {
        module_arg
    };
    setattr_val(interp, self_val, "module", resolved_module)?;

    let sys_mod = interp.load_module("sys")?;
    let argv = if argv_arg.is_none() {
        interp.get_attr(&sys_mod, "argv")?
    } else {
        argv_arg
    };

    setattr_val(interp, self_val, "exit", exit)?;
    setattr_val(interp, self_val, "failfast", failfast)?;
    setattr_val(interp, self_val, "catchbreak", catchbreak)?;
    setattr_val(interp, self_val, "verbosity", verbosity)?;
    setattr_val(interp, self_val, "buffer", buffer)?;
    setattr_val(interp, self_val, "tb_locals", tb_locals)?;
    setattr_val(interp, self_val, "durations", durations)?;

    let warnoptions = interp.get_attr(&sys_mod, "warnoptions")?;
    let warnings_val = if warnings_arg.is_none() && !truthy(interp, &warnoptions)? {
        Value::string("default")
    } else {
        warnings_arg
    };
    setattr_val(interp, self_val, "warnings", warnings_val)?;
    setattr_val(interp, self_val, "defaultTest", default_test)?;
    setattr_val(interp, self_val, "testRunner", test_runner)?;

    let test_loader = match test_loader_arg {
        Some(tl) => tl,
        None => with_state(|s| s.default_test_loader.clone())?,
    };
    setattr_val(interp, self_val, "testLoader", test_loader)?;

    let argv_items = interp.collect_iterable(&argv)?;
    let prog_name = if let Some(first) = argv_items.first() {
        let os_mod = interp.load_module("os")?;
        let os_path = interp.get_attr(&os_mod, "path")?;
        method(interp, &os_path, "basename", std::slice::from_ref(first))?
    } else {
        Value::string("")
    };
    setattr_val(interp, self_val, "progName", prog_name)?;

    let _ = method(interp, self_val, "parseArgs", &[argv])?;
    let _ = method(interp, self_val, "runTests", &[])?;
    Ok(Value::none())
}

pub(super) fn test_program_usage_exit(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
) -> Result<Value> {
    warn_msg(
        interp,
        "TestProgram.usageExit() is deprecated and will be removed in Python 3.13",
        "DeprecationWarning",
        2,
    )?;
    if truthy(interp, &msg)? {
        let _ = call(interp, Value::builtin_function("print"), &[msg])?;
    }
    let disc = interp.get_attr(self_val, "_discovery_parser")?;
    if disc.is_none() {
        let _ = method(interp, self_val, "_initArgParsers", &[])?;
    }
    let _ = method(interp, self_val, "_print_help", &[])?;
    let sys_mod = interp.load_module("sys")?;
    let _ = method(interp, &sys_mod, "exit", &[Value::int(2)])?;
    Ok(Value::none())
}

pub(super) fn test_program_print_help(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let main_parser = interp.get_attr(self_val, "_main_parser")?;
    let help_text = method(interp, &main_parser, "format_help", &[])?;
    let prog_val = interp.get_attr(self_val, "progName")?;
    let prog = str_of(interp, &prog_val)?;
    let _ = call(interp, Value::builtin_function("print"), &[help_text])?;
    let module = interp.get_attr(self_val, "module")?;
    if module.is_none() {
        let examples = MAIN_EXAMPLES.replace("%(prog)s", &prog);
        let _ = call(
            interp,
            Value::builtin_function("print"),
            &[Value::string(examples)],
        )?;
        let disc_parser = interp.get_attr(self_val, "_discovery_parser")?;
        let _ = method(interp, &disc_parser, "print_help", &[])?;
    } else {
        let examples = MODULE_EXAMPLES.replace("%(prog)s", &prog);
        let _ = call(
            interp,
            Value::builtin_function("print"),
            &[Value::string(examples)],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn test_program_init_arg_parsers(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let parent = method(interp, self_val, "_getParentArgParser", &[])?;
    let main_p = method(
        interp,
        self_val,
        "_getMainArgParser",
        std::slice::from_ref(&parent),
    )?;
    let disc_p = method(interp, self_val, "_getDiscoveryArgParser", &[parent])?;
    setattr_val(interp, self_val, "_main_parser", main_p)?;
    setattr_val(interp, self_val, "_discovery_parser", disc_p)?;
    Ok(Value::none())
}

pub(super) fn test_program_get_parent_arg_parser(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let argparse = interp.load_module("argparse")?;
    let ap_cls = interp.get_attr(&argparse, "ArgumentParser")?;
    let parser = call_kw(interp, ap_cls, &[], &[("add_help", Value::bool_(false))])?;

    let _ = method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("-v"), Value::string("--verbose")],
        &[
            ("dest", Value::string("verbosity")),
            ("action", Value::string("store_const")),
            ("const", Value::int(2)),
            ("help", Value::string("Verbose output")),
        ],
    )?;
    let _ = method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("-q"), Value::string("--quiet")],
        &[
            ("dest", Value::string("verbosity")),
            ("action", Value::string("store_const")),
            ("const", Value::int(0)),
            ("help", Value::string("Quiet output")),
        ],
    )?;
    let _ = method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("--locals")],
        &[
            ("dest", Value::string("tb_locals")),
            ("action", Value::string("store_true")),
            ("help", Value::string("Show local variables in tracebacks")),
        ],
    )?;
    let int_ty = primitive_type("int")?;
    let _ = method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("--durations")],
        &[
            ("dest", Value::string("durations")),
            ("type", int_ty),
            ("default", Value::none()),
            ("metavar", Value::string("N")),
            (
                "help",
                Value::string("Show the N slowest test cases (N=0 for all)"),
            ),
        ],
    )?;

    if interp.get_attr(self_val, "failfast")?.is_none() {
        let _ = method_kw(
            interp,
            &parser,
            "add_argument",
            &[Value::string("-f"), Value::string("--failfast")],
            &[
                ("dest", Value::string("failfast")),
                ("action", Value::string("store_true")),
                ("help", Value::string("Stop on first fail or error")),
            ],
        )?;
        setattr_val(interp, self_val, "failfast", Value::bool_(false))?;
    }
    if interp.get_attr(self_val, "catchbreak")?.is_none() {
        let _ = method_kw(
            interp,
            &parser,
            "add_argument",
            &[Value::string("-c"), Value::string("--catch")],
            &[
                ("dest", Value::string("catchbreak")),
                ("action", Value::string("store_true")),
                (
                    "help",
                    Value::string("Catch Ctrl-C and display results so far"),
                ),
            ],
        )?;
        setattr_val(interp, self_val, "catchbreak", Value::bool_(false))?;
    }
    if interp.get_attr(self_val, "buffer")?.is_none() {
        let _ = method_kw(
            interp,
            &parser,
            "add_argument",
            &[Value::string("-b"), Value::string("--buffer")],
            &[
                ("dest", Value::string("buffer")),
                ("action", Value::string("store_true")),
                (
                    "help",
                    Value::string("Buffer stdout and stderr during tests"),
                ),
            ],
        )?;
        setattr_val(interp, self_val, "buffer", Value::bool_(false))?;
    }
    if interp.get_attr(self_val, "testNamePatterns")?.is_none() {
        let conv_fn = Value::builtin_function("unittest._convert_select_pattern");
        let _ = method_kw(
            interp,
            &parser,
            "add_argument",
            &[Value::string("-k")],
            &[
                ("dest", Value::string("testNamePatterns")),
                ("action", Value::string("append")),
                ("type", conv_fn),
                (
                    "help",
                    Value::string("Only run tests which match the given substring"),
                ),
            ],
        )?;
        setattr_val(
            interp,
            self_val,
            "testNamePatterns",
            Value::list(Vec::new()),
        )?;
    }

    Ok(parser)
}

pub(super) fn test_program_get_main_arg_parser(
    interp: &mut Interpreter,
    self_val: &Value,
    parent: Value,
) -> Result<Value> {
    let argparse = interp.load_module("argparse")?;
    let ap_cls = interp.get_attr(&argparse, "ArgumentParser")?;
    let parser = call_kw(
        interp,
        ap_cls,
        &[],
        &[("parents", Value::list(vec![parent]))],
    )?;
    let prog = interp.get_attr(self_val, "progName")?;
    setattr_val(interp, &parser, "prog", prog)?;
    let print_help = interp.get_attr(self_val, "_print_help")?;
    setattr_val(interp, &parser, "print_help", print_help)?;
    let _ = method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("tests")],
        &[
            ("nargs", Value::string("*")),
            (
                "help",
                Value::string("a list of any number of test modules, classes and test methods."),
            ),
        ],
    )?;
    Ok(parser)
}

pub(super) fn test_program_get_discovery_arg_parser(
    interp: &mut Interpreter,
    self_val: &Value,
    parent: Value,
) -> Result<Value> {
    let argparse = interp.load_module("argparse")?;
    let ap_cls = interp.get_attr(&argparse, "ArgumentParser")?;
    let suppress = interp.get_attr(&argparse, "SUPPRESS")?;
    let parser = call_kw(
        interp,
        ap_cls,
        &[],
        &[("parents", Value::list(vec![parent]))],
    )?;
    let prog_val = interp.get_attr(self_val, "progName")?;
    let prog = str_of(interp, &prog_val)?;
    setattr_val(
        interp,
        &parser,
        "prog",
        Value::string(format!("{prog} discover")),
    )?;
    setattr_val(
        interp,
        &parser,
        "epilog",
        Value::string(
            "For test discovery all test modules must be importable from the top level directory of the project.",
        ),
    )?;
    let _ = method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("-s"), Value::string("--start-directory")],
        &[
            ("dest", Value::string("start")),
            (
                "help",
                Value::string("Directory to start discovery ('.' default)"),
            ),
        ],
    )?;
    let _ = method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("-p"), Value::string("--pattern")],
        &[
            ("dest", Value::string("pattern")),
            (
                "help",
                Value::string("Pattern to match tests ('test*.py' default)"),
            ),
        ],
    )?;
    let _ = method_kw(
        interp,
        &parser,
        "add_argument",
        &[Value::string("-t"), Value::string("--top-level-directory")],
        &[
            ("dest", Value::string("top")),
            (
                "help",
                Value::string("Top level directory of project (defaults to start directory)"),
            ),
        ],
    )?;
    for arg in ["start", "pattern", "top"] {
        let _ = method_kw(
            interp,
            &parser,
            "add_argument",
            &[Value::string(arg)],
            &[
                ("nargs", Value::string("?")),
                ("default", suppress.clone()),
                ("help", suppress.clone()),
            ],
        )?;
    }
    Ok(parser)
}

pub(super) fn test_program_parse_args(
    interp: &mut Interpreter,
    self_val: &Value,
    argv: Value,
) -> Result<Value> {
    let _ = method(interp, self_val, "_initArgParsers", &[])?;
    let argv_items = interp.collect_iterable(&argv)?;
    let raw_tail: Vec<Value> = if argv_items.len() > 1 {
        argv_items[1..].to_vec()
    } else {
        Vec::new()
    };

    let module = interp.get_attr(self_val, "module")?;
    let main_parser = interp.get_attr(self_val, "_main_parser")?;
    if module.is_none() {
        if let Some(first) = raw_tail.first()
            && str_of(interp, first)?.to_lowercase() == "discover"
        {
            let rest = Value::list(raw_tail[1..].to_vec());
            let _ = method(interp, self_val, "_do_discovery", &[rest])?;
            return Ok(Value::none());
        }
        let _ = method(
            interp,
            &main_parser,
            "parse_args",
            &[Value::list(raw_tail), self_val.clone()],
        )?;
        let tests = interp.get_attr(self_val, "tests")?;
        if !truthy(interp, &tests)? {
            let _ = method(
                interp,
                self_val,
                "_do_discovery",
                &[Value::list(Vec::new())],
            )?;
            return Ok(Value::none());
        }
    } else {
        let _ = method(
            interp,
            &main_parser,
            "parse_args",
            &[Value::list(raw_tail), self_val.clone()],
        )?;
    }

    let tests = interp.get_attr(self_val, "tests")?;
    let default_test = interp.get_attr(self_val, "defaultTest")?;
    let str_ty = primitive_type("str")?;
    let test_names = if truthy(interp, &tests)? {
        convert_names(interp, tests)?
    } else if default_test.is_none() {
        Value::none()
    } else if isinstance(interp, &default_test, &str_ty)? {
        Value::tuple(vec![default_test])
    } else {
        Value::list(interp.collect_iterable(&default_test)?)
    };
    setattr_val(interp, self_val, "testNames", test_names)?;
    let _ = method(interp, self_val, "createTests", &[])?;
    Ok(Value::none())
}

pub(super) fn test_program_create_tests(
    interp: &mut Interpreter,
    self_val: &Value,
    from_discovery: bool,
    loader_arg: Value,
) -> Result<Value> {
    let patterns = interp.get_attr(self_val, "testNamePatterns")?;
    let test_loader = interp.get_attr(self_val, "testLoader")?;
    if truthy(interp, &patterns)? {
        setattr_val(interp, &test_loader, "testNamePatterns", patterns)?;
    }
    let test = if from_discovery {
        let loader = if loader_arg.is_none() {
            test_loader
        } else {
            call(interp, loader_arg, &[])?
        };
        let start = interp.get_attr(self_val, "start")?;
        let pattern = interp.get_attr(self_val, "pattern")?;
        let top = interp.get_attr(self_val, "top")?;
        method(interp, &loader, "discover", &[start, pattern, top])?
    } else {
        let test_names = interp.get_attr(self_val, "testNames")?;
        let module = interp.get_attr(self_val, "module")?;
        if test_names.is_none() {
            method(interp, &test_loader, "loadTestsFromModule", &[module])?
        } else {
            method(
                interp,
                &test_loader,
                "loadTestsFromNames",
                &[test_names, module],
            )?
        }
    };
    setattr_val(interp, self_val, "test", test)?;
    Ok(Value::none())
}

pub(super) fn test_program_do_discovery(
    interp: &mut Interpreter,
    self_val: &Value,
    argv: Value,
    loader_arg: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "start", Value::string("."))?;
    setattr_val(interp, self_val, "pattern", Value::string("test*.py"))?;
    setattr_val(interp, self_val, "top", Value::none())?;
    if !argv.is_none() {
        let disc = interp.get_attr(self_val, "_discovery_parser")?;
        if disc.is_none() {
            let _ = method(interp, self_val, "_initArgParsers", &[])?;
        }
        let disc = interp.get_attr(self_val, "_discovery_parser")?;
        let _ = method(interp, &disc, "parse_args", &[argv, self_val.clone()])?;
    }
    let _ = method_kw(
        interp,
        self_val,
        "createTests",
        &[],
        &[
            ("from_discovery", Value::bool_(true)),
            ("Loader", loader_arg),
        ],
    )?;
    Ok(Value::none())
}

pub(super) fn test_program_run_tests(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let catchbreak_val = interp.get_attr(self_val, "catchbreak")?;
    if truthy(interp, &catchbreak_val)? {
        let _ = install_handler(interp)?;
    }
    let mut runner_attr = interp.get_attr(self_val, "testRunner")?;
    if runner_attr.is_none() {
        runner_attr = with_state(|s| Value::py_class(Rc::clone(&s.text_test_runner_cls)))?;
        setattr_val(interp, self_val, "testRunner", runner_attr.clone())?;
    }
    let test_runner = if is_type_obj(&runner_attr) {
        let verbosity = interp.get_attr(self_val, "verbosity")?;
        let failfast = interp.get_attr(self_val, "failfast")?;
        let buffer = interp.get_attr(self_val, "buffer")?;
        let warnings = interp.get_attr(self_val, "warnings")?;
        let tb_locals = interp.get_attr(self_val, "tb_locals")?;
        let durations = interp.get_attr(self_val, "durations")?;
        match try_catch(interp, |interp| {
            call_kw(
                interp,
                runner_attr.clone(),
                &[],
                &[
                    ("verbosity", verbosity.clone()),
                    ("failfast", failfast.clone()),
                    ("buffer", buffer.clone()),
                    ("warnings", warnings.clone()),
                    ("tb_locals", tb_locals),
                    ("durations", durations),
                ],
            )
        })? {
            Ok(r) => r,
            Err(caught) if caught.is_builtin("TypeError") => {
                caught.leave();
                match try_catch(interp, |interp| {
                    call_kw(
                        interp,
                        runner_attr.clone(),
                        &[],
                        &[
                            ("verbosity", verbosity),
                            ("failfast", failfast),
                            ("buffer", buffer),
                            ("warnings", warnings),
                        ],
                    )
                })? {
                    Ok(r) => r,
                    Err(caught2) if caught2.is_builtin("TypeError") => {
                        caught2.leave();
                        call(interp, runner_attr, &[])?
                    }
                    Err(caught2) => return Err(caught2.reraise()),
                }
            }
            Err(caught) => return Err(caught.reraise()),
        }
    } else {
        runner_attr
    };

    let test = interp.get_attr(self_val, "test")?;
    let result = method(interp, &test_runner, "run", &[test])?;
    setattr_val(interp, self_val, "result", result.clone())?;

    let exit_val = interp.get_attr(self_val, "exit")?;
    if truthy(interp, &exit_val)? {
        let sys_mod = interp.load_module("sys")?;
        let tests_run = interp.get_attr(&result, "testsRun")?;
        let skipped = interp.get_attr(&result, "skipped")?;
        let run_zero = super::support::py_eq(interp, &tests_run, &Value::int(0))?;
        let skip_zero = py_len(interp, &skipped)? == 0;
        let code = if run_zero && skip_zero {
            NO_TESTS_EXITCODE
        } else {
            let was_ok = method(interp, &result, "wasSuccessful", &[])?;
            if truthy(interp, &was_ok)? { 0 } else { 1 }
        };
        let _ = method(interp, &sys_mod, "exit", &[Value::int(code)])?;
    }
    Ok(Value::none())
}
