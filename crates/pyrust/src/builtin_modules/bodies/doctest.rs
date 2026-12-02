// `doctest` module — 100% native Rust port of CPython 3.12.3's `Lib/doctest.py`
// (issues #3222, #3706).
//
// Implements the full Python 3.12 docstring interactive-example testing
// framework (`Example`, `DocTest`, `DocTestParser`, `DocTestFinder`,
// `DocTestRunner`, `OutputChecker`, `DebugRunner`, `DocTestFailure`,
// `UnexpectedException`, `TestResults`, `DocTestCase`, `SkipDocTestCase`,
// `DocFileCase`, `_DocTestSuite`, `DocTestSuite`, `DocFileTest`, `DocFileSuite`,
// `testmod`, `testfile`, `run_docstring_examples`, `script_from_examples`,
// `testsource`, `debug_src`, `debug_script`, `debug`, `register_optionflag`,
// `set_unittest_reportflags`, and all option flags / helpers) with
// per-interpreter `gil_local!` state and zero Python-source injection.
//
// Reference: CPython 3.12.3 `Lib/doctest.py`

#[path = "doctest/api.rs"]
mod api;
#[path = "doctest/checker.rs"]
mod checker;
#[path = "doctest/docs.rs"]
mod docs;
#[path = "doctest/finder.rs"]
mod finder;
#[path = "doctest/parser.rs"]
mod parser;
#[path = "doctest/runner.rs"]
mod runner;
#[path = "doctest/support.rs"]
mod support;
#[path = "doctest/unittest_bridge.rs"]
mod unittest_bridge;

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use self::support::{
    ALL, BLANKLINE_MARKER, COMPARISON_FLAGS, DONT_ACCEPT_BLANKLINE, DONT_ACCEPT_TRUE_FOR_1,
    ELLIPSIS, ELLIPSIS_MARKER, FAIL_FAST, IGNORE_EXCEPTION_DETAIL, NORMALIZE_WHITESPACE,
    REPORT_CDIFF, REPORT_NDIFF, REPORT_ONLY_FIRST_FAILURE, REPORT_UDIFF, REPORTING_FLAGS, SKIP,
    STANDARD_OPTION_FLAGS, State, build_doctest_dunder_test, call, call_kw, class_of, comment_line,
    ellipsis_match, exception_traceback, expect_str, extract_future_flags, indent_str,
    install_state, load_testfile_internal, module_relative_path, newline_convert,
    normalize_module_native, primitive_type, py_int_val, set_class_attr, set_class_base,
    set_class_doc, setattr_val, strip_exception_details, truthy,
};
use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, Value};

/// Return the CPython-compatible docstring for a native `doctest` callable.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn opt_val(v: OptValueRef<'_>, default: Value) -> Value {
    match v {
        OptionalArg::Provided(r) => r.0.clone(),
        OptionalArg::Omitted => default,
    }
}

/// Wire cross-module bases (`io.StringIO`, `pdb.Pdb`, `unittest.TestCase`,
/// `unittest.TestSuite`), compiled regexes, `TestResults` namedtuple,
/// docstrings, per-interpreter `gil_local!` state, and module attributes.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let take_cls = |name: &str| -> Result<support::ClassRc> {
        let v = module.borrow_mut().attrs.shift_remove(name);
        class_of(v, name)
    };
    let get_cls = |name: &str| -> Result<support::ClassRc> {
        let v = module.borrow().get_attr_value(name);
        class_of(v, name)
    };

    let spoof_out_cls = get_cls("_SpoofOut")?;
    let redirecting_pdb_cls = get_cls("_OutputRedirectingPdb")?;
    let encoding_writer_cls = take_cls("_EncodingWriter")?;
    let example_cls = get_cls("Example")?;
    let doctest_cls = get_cls("DocTest")?;
    let parser_cls = get_cls("DocTestParser")?;
    let finder_cls = get_cls("DocTestFinder")?;
    let runner_cls = get_cls("DocTestRunner")?;
    let checker_cls = get_cls("OutputChecker")?;
    let failure_cls = get_cls("DocTestFailure")?;
    let unexpected_exc_cls = get_cls("UnexpectedException")?;
    let debug_runner_cls = get_cls("DebugRunner")?;
    let testcase_cls = get_cls("DocTestCase")?;
    let skip_testcase_cls = get_cls("SkipDocTestCase")?;
    let doctest_suite_cls = get_cls("_DocTestSuite")?;
    let docfile_case_cls = get_cls("DocFileCase")?;
    let test_class_cls = get_cls("_TestClass")?;

    // 1. Wire cross-module bases.
    let io_mod = interp.load_module("io")?;
    let stringio_cls = class_of(Some(interp.get_attr(&io_mod, "StringIO")?), "io.StringIO")?;
    set_class_base(&spoof_out_cls, &stringio_cls);

    let pdb_mod = interp.load_module("pdb")?;
    let pdb_cls = class_of(Some(interp.get_attr(&pdb_mod, "Pdb")?), "pdb.Pdb")?;
    set_class_base(&redirecting_pdb_cls, &pdb_cls);

    let unittest_mod = interp.load_module("unittest")?;
    let unit_tc_cls = class_of(
        Some(interp.get_attr(&unittest_mod, "TestCase")?),
        "unittest.TestCase",
    )?;
    let unit_ts_cls = class_of(
        Some(interp.get_attr(&unittest_mod, "TestSuite")?),
        "unittest.TestSuite",
    )?;
    set_class_base(&testcase_cls, &unit_tc_cls);
    set_class_base(&doctest_suite_cls, &unit_ts_cls);

    // 2. Wire special `__str__` overrides on DocTestCase / SkipDocTestCase.
    let obj_cls = primitive_type("object")?;
    let obj_str = interp.get_attr(&obj_cls, "__str__")?;
    set_class_attr(&testcase_cls, "__str__", obj_str);
    let skip_short_desc = skip_testcase_cls
        .borrow()
        .attrs
        .get("shortDescription")
        .cloned()
        .unwrap_or_else(Value::none);
    set_class_attr(&skip_testcase_cls, "__str__", skip_short_desc);

    // 3. Wire class docstrings & regex/constant class attributes.
    set_class_doc(&redirecting_pdb_cls, docs::OUTPUT_REDIRECTING_PDB_DOC);
    set_class_doc(&example_cls, docs::EXAMPLE_DOC);
    set_class_doc(&doctest_cls, docs::DOCTEST_DOC);
    set_class_doc(&parser_cls, docs::DOCTEST_PARSER_DOC);
    set_class_doc(&finder_cls, docs::DOCTEST_FINDER_DOC);
    set_class_doc(&runner_cls, docs::DOCTEST_RUNNER_DOC);
    set_class_doc(&checker_cls, docs::OUTPUT_CHECKER_DOC);
    set_class_doc(&failure_cls, docs::DOCTEST_FAILURE_DOC);
    set_class_doc(&unexpected_exc_cls, docs::UNEXPECTED_EXCEPTION_DOC);
    set_class_doc(&debug_runner_cls, docs::DEBUG_RUNNER_DOC);
    set_class_doc(&test_class_cls, docs::TEST_CLASS_DOC);

    parser::install_parser_regexes(interp, &parser_cls)?;
    runner::install_runner_attrs(interp, &runner_cls)?;

    // 4. Construct `TestResults = namedtuple('TestResults', 'failed attempted')`
    //    and `OPTIONFLAGS_BY_NAME` live dict and default `DocTestParser()`.
    let collections_mod = interp.load_module("collections")?;
    let namedtuple_fn = interp.get_attr(&collections_mod, "namedtuple")?;
    let test_results_cls = call_kw(
        interp,
        namedtuple_fn,
        &[
            Value::string("TestResults"),
            Value::string("failed attempted"),
        ],
        &[("module", Value::string("doctest"))],
    )?;

    let optionflags_by_name = Value::dict(PyDict::default());
    for &(flag_name, flag_val) in STANDARD_OPTION_FLAGS {
        optionflags_by_name.dict_insert(PyKey::str_from(flag_name), Value::int(flag_val))?;
    }

    let default_parser = call(interp, Value::py_class(Rc::clone(&parser_cls)), &[])?;

    // 5. Install per-interpreter `gil_local!` state.
    install_state(State {
        example_cls: Rc::clone(&example_cls),
        doctest_cls: Rc::clone(&doctest_cls),
        parser_cls: Rc::clone(&parser_cls),
        finder_cls: Rc::clone(&finder_cls),
        runner_cls: Rc::clone(&runner_cls),
        checker_cls: Rc::clone(&checker_cls),
        failure_cls: Rc::clone(&failure_cls),
        unexpected_exc_cls: Rc::clone(&unexpected_exc_cls),
        debug_runner_cls: Rc::clone(&debug_runner_cls),
        spoof_out_cls: Rc::clone(&spoof_out_cls),
        redirecting_pdb_cls: Rc::clone(&redirecting_pdb_cls),
        encoding_writer_cls: Rc::clone(&encoding_writer_cls),
        testcase_cls: Rc::clone(&testcase_cls),
        skip_testcase_cls: Rc::clone(&skip_testcase_cls),
        docfile_case_cls: Rc::clone(&docfile_case_cls),
        doctest_suite_cls: Rc::clone(&doctest_suite_cls),
        test_results_cls: test_results_cls.clone(),
        default_parser,
        optionflags_by_name: optionflags_by_name.clone(),
        unittest_reportflags: 0,
        master: Value::none(),
    });

    // 6. Populate module attributes cleanly.
    let dunder_test = build_doctest_dunder_test(Value::py_class(Rc::clone(&test_class_cls)))?;
    let all_list = Value::list(ALL.iter().copied().map(Value::string).collect());

    let mut m = module.borrow_mut();
    m.attrs
        .insert("__doc__".to_string(), Value::string(docs::MODULE_DOC));
    m.attrs.insert(
        "__docformat__".to_string(),
        Value::string("reStructuredText en"),
    );
    m.attrs.insert("__all__".to_string(), all_list);
    m.attrs.insert("TestResults".to_string(), test_results_cls);
    m.attrs
        .insert("OPTIONFLAGS_BY_NAME".to_string(), optionflags_by_name);
    m.attrs.insert("master".to_string(), Value::none());
    m.attrs
        .insert("_unittest_reportflags".to_string(), Value::int(0));
    m.attrs.insert("__test__".to_string(), dunder_test);
    Ok(())
}

pyrust_module! {
    constants {
        "DONT_ACCEPT_TRUE_FOR_1" => Value::int(DONT_ACCEPT_TRUE_FOR_1),
        "DONT_ACCEPT_BLANKLINE" => Value::int(DONT_ACCEPT_BLANKLINE),
        "NORMALIZE_WHITESPACE" => Value::int(NORMALIZE_WHITESPACE),
        "ELLIPSIS" => Value::int(ELLIPSIS),
        "SKIP" => Value::int(SKIP),
        "IGNORE_EXCEPTION_DETAIL" => Value::int(IGNORE_EXCEPTION_DETAIL),
        "COMPARISON_FLAGS" => Value::int(COMPARISON_FLAGS),
        "REPORT_UDIFF" => Value::int(REPORT_UDIFF),
        "REPORT_CDIFF" => Value::int(REPORT_CDIFF),
        "REPORT_NDIFF" => Value::int(REPORT_NDIFF),
        "REPORT_ONLY_FIRST_FAILURE" => Value::int(REPORT_ONLY_FIRST_FAILURE),
        "FAIL_FAST" => Value::int(FAIL_FAST),
        "REPORTING_FLAGS" => Value::int(REPORTING_FLAGS),
        "BLANKLINE_MARKER" => Value::string(BLANKLINE_MARKER),
        "ELLIPSIS_MARKER" => Value::string(ELLIPSIS_MARKER),
    }

    // ── Option flags ─────────────────────────────────────────────────────────

    fn register_optionflag(name: PyValue) -> Result<Value> {
        api::register_optionflag(_interp, name.0)
    }

    // ── Section 1: Utility functions ─────────────────────────────────────────

    fn _extract_future_flags(globs: PyValue) -> Result<Value> {
        Ok(Value::int(extract_future_flags(_interp, &globs.0)?))
    }

    fn _normalize_module(
        module: PyValue,
        #[default(OptionalArg::Omitted)] depth: OptValueRef<'_>,
    ) -> Result<Value> {
        let depth_i = match depth {
            OptionalArg::Provided(r) => py_int_val(_interp, r.0)?,
            OptionalArg::Omitted => 2,
        };
        // Native `_normalize_module` has no Python frame of its own, so subtract 1.
        let adjusted = (depth_i - 1).max(0);
        normalize_module_native(_interp, &module.0, adjusted)
    }

    fn _newline_convert(data: PyValue) -> Result<Value> {
        newline_convert(_interp, &data.0)
    }

    fn _load_testfile(
        filename: PyValue,
        package: PyValue,
        module_relative: PyValue,
        encoding: PyValue,
    ) -> Result<Value> {
        let fname = expect_str(_interp, &filename.0)?;
        let mod_rel = truthy(_interp, &module_relative.0)?;
        let enc = expect_str(_interp, &encoding.0)?;
        // When called directly from Python, `_load_testfile` + `_normalize_module`
        // skip 2 native frames out of CPython's depth=3 -> native depth 1.
        let (text, path) = load_testfile_internal(_interp, &fname, &package.0, mod_rel, &enc, 1)?;
        Ok(Value::tuple(vec![Value::string(text), Value::string(path)]))
    }

    fn _indent(
        s: PyValue,
        #[default(OptionalArg::Omitted)] indent: OptValueRef<'_>,
    ) -> Result<Value> {
        let text = expect_str(_interp, &s.0)?;
        let n = match indent {
            OptionalArg::Provided(r) => py_int_val(_interp, r.0)?.max(0) as usize,
            OptionalArg::Omitted => 4,
        };
        Ok(Value::string(indent_str(&text, n)))
    }

    fn _exception_traceback(exc_info: PyValue) -> Result<Value> {
        Ok(Value::string(exception_traceback(_interp, &exc_info.0)?))
    }

    fn _ellipsis_match(want: PyValue, got: PyValue) -> Result<Value> {
        let w = expect_str(_interp, &want.0)?;
        let g = expect_str(_interp, &got.0)?;
        Ok(Value::bool_(ellipsis_match(&w, &g)))
    }

    fn _comment_line(line: PyValue) -> Result<Value> {
        let l = expect_str(_interp, &line.0)?;
        Ok(Value::string(comment_line(&l)))
    }

    fn _strip_exception_details(msg: PyValue) -> Result<Value> {
        let m = expect_str(_interp, &msg.0)?;
        Ok(Value::string(strip_exception_details(&m)))
    }

    fn _module_relative_path(module: PyValue, test_path: PyValue) -> Result<Value> {
        let tp = expect_str(_interp, &test_path.0)?;
        Ok(Value::string(module_relative_path(_interp, &module.0, &tp)?))
    }

    // ── Internal helper classes ──────────────────────────────────────────────

    class _SpoofOut {
        fn getvalue(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            support::spoof_out_getvalue(_interp, self_val.0)
        }

        fn truncate(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] size: OptValueRef<'_>,
        ) -> Result<Value> {
            support::spoof_out_truncate(_interp, self_val.0, opt_val(size, Value::none()))
        }
    }

    class _OutputRedirectingPdb {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            out: PyValue,
        ) -> Result<Value> {
            support::redirecting_pdb_init(_interp, self_val.0, out.0)
        }

        fn set_trace(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] frame: OptValueRef<'_>,
        ) -> Result<Value> {
            support::redirecting_pdb_set_trace(_interp, self_val.0, opt_val(frame, Value::none()))
        }

        fn set_continue(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            support::redirecting_pdb_set_continue(_interp, self_val.0)
        }

        fn trace_dispatch(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
        ) -> Result<Value> {
            support::redirecting_pdb_trace_dispatch(_interp, self_val.0, args)
        }
    }

    class _EncodingWriter {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            stream: PyValue,
            encoding: PyValue,
        ) -> Result<Value> {
            support::encoding_writer_init(_interp, self_val.0, stream.0, encoding.0)
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            s: PyValue,
        ) -> Result<Value> {
            support::encoding_writer_call(_interp, self_val.0, s.0)
        }
    }

    // ── Section 2: Example & DocTest ─────────────────────────────────────────

    class Example {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            source: PyValue,
            want: PyValue,
            #[default(OptionalArg::Omitted)] exc_msg: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] lineno: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] indent: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] options: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::example_init(
                _interp,
                self_val.0,
                source.0,
                want.0,
                opt_val(exc_msg, Value::none()),
                opt_val(lineno, Value::int(0)),
                opt_val(indent, Value::int(0)),
                opt_val(options, Value::none()),
            )
        }

        fn __eq__(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            parser::example_eq(_interp, self_val.0, &other.0)
        }

        fn __hash__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            parser::example_hash(_interp, self_val.0)
        }
    }

    class DocTest {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            examples: PyValue,
            globs: PyValue,
            name: PyValue,
            filename: PyValue,
            lineno: PyValue,
            docstring: PyValue,
        ) -> Result<Value> {
            parser::doctest_init(
                _interp,
                self_val.0,
                examples.0,
                globs.0,
                name.0,
                filename.0,
                lineno.0,
                docstring.0,
            )
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            parser::doctest_repr(_interp, self_val.0)
        }

        fn __eq__(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            parser::doctest_eq(_interp, self_val.0, &other.0)
        }

        fn __hash__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            parser::doctest_hash(_interp, self_val.0)
        }

        fn __lt__(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            parser::doctest_lt(_interp, self_val.0, &other.0)
        }
    }

    // ── Section 3: DocTestParser ─────────────────────────────────────────────

    class DocTestParser {
        fn parse(
            #[positional_only] self_val: PyValueRef<'_>,
            string: PyValue,
            #[default(OptionalArg::Omitted)] name: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::parser_parse(
                _interp,
                self_val.0,
                string.0,
                opt_val(name, Value::string("<string>")),
            )
        }

        fn get_doctest(
            #[positional_only] self_val: PyValueRef<'_>,
            string: PyValue,
            globs: PyValue,
            name: PyValue,
            filename: PyValue,
            lineno: PyValue,
        ) -> Result<Value> {
            parser::parser_get_doctest(
                _interp,
                self_val.0,
                string.0,
                globs.0,
                name.0,
                filename.0,
                lineno.0,
            )
        }

        fn get_examples(
            #[positional_only] self_val: PyValueRef<'_>,
            string: PyValue,
            #[default(OptionalArg::Omitted)] name: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::parser_get_examples(
                _interp,
                self_val.0,
                string.0,
                opt_val(name, Value::string("<string>")),
            )
        }

        fn _parse_example(
            #[positional_only] self_val: PyValueRef<'_>,
            m: PyValue,
            name: PyValue,
            lineno: PyValue,
        ) -> Result<Value> {
            parser::parser_parse_example(_interp, self_val.0, m.0, name.0, lineno.0)
        }

        fn _find_options(
            #[positional_only] self_val: PyValueRef<'_>,
            source: PyValue,
            name: PyValue,
            lineno: PyValue,
        ) -> Result<Value> {
            parser::parser_find_options(_interp, self_val.0, source.0, name.0, lineno.0)
        }

        fn _min_indent(
            #[positional_only] self_val: PyValueRef<'_>,
            s: PyValue,
        ) -> Result<Value> {
            parser::parser_min_indent(_interp, self_val.0, s.0)
        }

        fn _check_prompt_blank(
            #[positional_only] _self_val: PyValueRef<'_>,
            lines: PyValue,
            indent: PyValue,
            name: PyValue,
            lineno: PyValue,
        ) -> Result<Value> {
            parser::parser_check_prompt_blank(_interp, lines.0, indent.0, name.0, lineno.0)
        }

        fn _check_prefix(
            #[positional_only] _self_val: PyValueRef<'_>,
            lines: PyValue,
            prefix: PyValue,
            name: PyValue,
            lineno: PyValue,
        ) -> Result<Value> {
            parser::parser_check_prefix(_interp, lines.0, prefix.0, name.0, lineno.0)
        }
    }

    // ── Section 4: DocTestFinder ─────────────────────────────────────────────

    class DocTestFinder {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] verbose: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] parser: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] recurse: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] exclude_empty: OptValueRef<'_>,
        ) -> Result<Value> {
            let parser_opt = match parser {
                OptionalArg::Provided(r) => Some(r.0.clone()),
                OptionalArg::Omitted => None,
            };
            finder::finder_init(
                _interp,
                self_val.0,
                opt_val(verbose, Value::bool_(false)),
                parser_opt,
                opt_val(recurse, Value::bool_(true)),
                opt_val(exclude_empty, Value::bool_(true)),
            )
        }

        fn find(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            #[default(OptionalArg::Omitted)] name: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] module: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] globs: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extraglobs: OptValueRef<'_>,
        ) -> Result<Value> {
            finder::finder_find(
                _interp,
                self_val.0,
                obj.0,
                opt_val(name, Value::none()),
                opt_val(module, Value::none()),
                opt_val(globs, Value::none()),
                opt_val(extraglobs, Value::none()),
            )
        }

        fn _from_module(
            #[positional_only] _self_val: PyValueRef<'_>,
            module: PyValue,
            object: PyValue,
        ) -> Result<Value> {
            finder::finder_from_module(_interp, module.0, object.0)
        }

        fn _is_routine(
            #[positional_only] _self_val: PyValueRef<'_>,
            obj: PyValue,
        ) -> Result<Value> {
            finder::finder_is_routine(_interp, obj.0)
        }

        fn _find(
            #[positional_only] self_val: PyValueRef<'_>,
            tests: PyValue,
            obj: PyValue,
            name: PyValue,
            module: PyValue,
            source_lines: PyValue,
            globs: PyValue,
            seen: PyValue,
        ) -> Result<Value> {
            finder::finder_find_recursive(
                _interp,
                self_val.0,
                tests.0,
                obj.0,
                name.0,
                module.0,
                source_lines.0,
                globs.0,
                seen.0,
            )
        }

        fn _get_test(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            name: PyValue,
            module: PyValue,
            globs: PyValue,
            source_lines: PyValue,
        ) -> Result<Value> {
            finder::finder_get_test(
                _interp,
                self_val.0,
                obj.0,
                name.0,
                module.0,
                globs.0,
                source_lines.0,
            )
        }

        fn _find_lineno(
            #[positional_only] _self_val: PyValueRef<'_>,
            obj: PyValue,
            source_lines: PyValue,
        ) -> Result<Value> {
            finder::finder_find_lineno(_interp, obj.0, source_lines.0)
        }
    }

    // ── Section 5: DocTestRunner, OutputChecker, Exceptions, DebugRunner ─────

    class DocTestRunner {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] checker: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] verbose: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] optionflags: OptValueRef<'_>,
        ) -> Result<Value> {
            runner::runner_init(
                _interp,
                self_val.0,
                opt_val(checker, Value::none()),
                opt_val(verbose, Value::none()),
                opt_val(optionflags, Value::int(0)),
            )
        }

        fn report_start(
            #[positional_only] self_val: PyValueRef<'_>,
            out: PyValue,
            test: PyValue,
            example: PyValue,
        ) -> Result<Value> {
            runner::runner_report_start(_interp, self_val.0, out.0, test.0, example.0)
        }

        fn report_success(
            #[positional_only] self_val: PyValueRef<'_>,
            out: PyValue,
            test: PyValue,
            example: PyValue,
            got: PyValue,
        ) -> Result<Value> {
            runner::runner_report_success(_interp, self_val.0, out.0, test.0, example.0, got.0)
        }

        fn report_failure(
            #[positional_only] self_val: PyValueRef<'_>,
            out: PyValue,
            test: PyValue,
            example: PyValue,
            got: PyValue,
        ) -> Result<Value> {
            runner::runner_report_failure(_interp, self_val.0, out.0, test.0, example.0, got.0)
        }

        fn report_unexpected_exception(
            #[positional_only] self_val: PyValueRef<'_>,
            out: PyValue,
            test: PyValue,
            example: PyValue,
            exc_info: PyValue,
        ) -> Result<Value> {
            runner::runner_report_unexpected_exception(
                _interp, self_val.0, out.0, test.0, example.0, exc_info.0,
            )
        }

        fn _failure_header(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            example: PyValue,
        ) -> Result<Value> {
            runner::runner_failure_header(_interp, self_val.0, test.0, example.0)
        }

        #[py_name = "_DocTestRunner__run"]
        fn private_run(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            compileflags: PyValue,
            out: PyValue,
        ) -> Result<Value> {
            runner::runner_private_run(_interp, self_val.0, test.0, compileflags.0, out.0)
        }

        #[py_name = "_DocTestRunner__record_outcome"]
        fn private_record_outcome(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            f: PyValue,
            t: PyValue,
        ) -> Result<Value> {
            runner::runner_record_outcome(_interp, self_val.0, test.0, f.0, t.0)
        }

        #[py_name = "_DocTestRunner__patched_linecache_getlines"]
        fn private_patched_linecache_getlines(
            #[positional_only] self_val: PyValueRef<'_>,
            filename: PyValue,
            #[default(OptionalArg::Omitted)] module_globals: OptValueRef<'_>,
        ) -> Result<Value> {
            runner::runner_patched_linecache_getlines(
                _interp,
                self_val.0,
                filename.0,
                opt_val(module_globals, Value::none()),
            )
        }

        fn run(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            #[default(OptionalArg::Omitted)] compileflags: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] out: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] clear_globs: OptValueRef<'_>,
        ) -> Result<Value> {
            runner::runner_run(
                _interp,
                self_val.0,
                test.0,
                opt_val(compileflags, Value::none()),
                opt_val(out, Value::none()),
                opt_val(clear_globs, Value::bool_(true)),
            )
        }

        fn summarize(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] verbose: OptValueRef<'_>,
        ) -> Result<Value> {
            runner::runner_summarize(_interp, self_val.0, opt_val(verbose, Value::none()))
        }

        fn merge(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            runner::runner_merge(_interp, self_val.0, other.0)
        }
    }

    class OutputChecker {
        #[py_name = "_toAscii"]
        fn to_ascii(
            #[positional_only] _self_val: PyValueRef<'_>,
            s: PyValue,
        ) -> Result<Value> {
            checker::checker_to_ascii(_interp, s.0)
        }

        fn check_output(
            #[positional_only] self_val: PyValueRef<'_>,
            want: PyValue,
            got: PyValue,
            optionflags: PyValue,
        ) -> Result<Value> {
            checker::checker_check_output(_interp, self_val.0, want.0, got.0, optionflags.0)
        }

        fn _do_a_fancy_diff(
            #[positional_only] _self_val: PyValueRef<'_>,
            want: PyValue,
            got: PyValue,
            optionflags: PyValue,
        ) -> Result<Value> {
            checker::checker_do_a_fancy_diff(_interp, want.0, got.0, optionflags.0)
        }

        fn output_difference(
            #[positional_only] self_val: PyValueRef<'_>,
            example: PyValue,
            got: PyValue,
            optionflags: PyValue,
        ) -> Result<Value> {
            checker::checker_output_difference(_interp, self_val.0, example.0, got.0, optionflags.0)
        }
    }

    class DocTestFailure("Exception") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            example: PyValue,
            got: PyValue,
        ) -> Result<Value> {
            runner::doctest_failure_init(_interp, self_val.0, test.0, example.0, got.0)
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            runner::doctest_failure_str(_interp, self_val.0)
        }
    }

    class UnexpectedException("Exception") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            example: PyValue,
            exc_info: PyValue,
        ) -> Result<Value> {
            runner::unexpected_exc_init(_interp, self_val.0, test.0, example.0, exc_info.0)
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            runner::unexpected_exc_str(_interp, self_val.0)
        }
    }

    class DebugRunner("DocTestRunner") {
        fn run(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            #[default(OptionalArg::Omitted)] compileflags: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] out: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] clear_globs: OptValueRef<'_>,
        ) -> Result<Value> {
            runner::debug_runner_run(
                _interp,
                self_val.0,
                test.0,
                opt_val(compileflags, Value::none()),
                opt_val(out, Value::none()),
                opt_val(clear_globs, Value::bool_(true)),
            )
        }

        fn report_unexpected_exception(
            #[positional_only] _self_val: PyValueRef<'_>,
            _out: PyValue,
            test: PyValue,
            example: PyValue,
            exc_info: PyValue,
        ) -> Result<Value> {
            runner::debug_runner_report_unexpected_exception(_interp, test.0, example.0, exc_info.0)
        }

        fn report_failure(
            #[positional_only] _self_val: PyValueRef<'_>,
            _out: PyValue,
            test: PyValue,
            example: PyValue,
            got: PyValue,
        ) -> Result<Value> {
            runner::debug_runner_report_failure(_interp, test.0, example.0, got.0)
        }
    }

    // ── Section 6: Test functions ────────────────────────────────────────────

    fn testmod(
        #[default(OptionalArg::Omitted)] m: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] name: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] globs: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] verbose: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] report: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] optionflags: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] extraglobs: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] raise_on_error: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] exclude_empty: OptValueRef<'_>,
    ) -> Result<Value> {
        api::testmod(
            _interp,
            opt_val(m, Value::none()),
            opt_val(name, Value::none()),
            opt_val(globs, Value::none()),
            opt_val(verbose, Value::none()),
            opt_val(report, Value::bool_(true)),
            opt_val(optionflags, Value::int(0)),
            opt_val(extraglobs, Value::none()),
            opt_val(raise_on_error, Value::bool_(false)),
            opt_val(exclude_empty, Value::bool_(false)),
        )
    }

    fn testfile(
        filename: PyValue,
        #[default(OptionalArg::Omitted)] module_relative: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] name: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] package: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] globs: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] verbose: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] report: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] optionflags: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] extraglobs: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] raise_on_error: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] parser: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
    ) -> Result<Value> {
        let parser_opt = match parser {
            OptionalArg::Provided(r) => Some(r.0.clone()),
            OptionalArg::Omitted => None,
        };
        api::testfile(
            _interp,
            filename.0,
            opt_val(module_relative, Value::bool_(true)),
            opt_val(name, Value::none()),
            opt_val(package, Value::none()),
            opt_val(globs, Value::none()),
            opt_val(verbose, Value::none()),
            opt_val(report, Value::bool_(true)),
            opt_val(optionflags, Value::int(0)),
            opt_val(extraglobs, Value::none()),
            opt_val(raise_on_error, Value::bool_(false)),
            parser_opt,
            opt_val(encoding, Value::none()),
        )
    }

    fn run_docstring_examples(
        f: PyValue,
        globs: PyValue,
        #[default(OptionalArg::Omitted)] verbose: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] name: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] compileflags: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] optionflags: OptValueRef<'_>,
    ) -> Result<Value> {
        api::run_docstring_examples(
            _interp,
            f.0,
            globs.0,
            opt_val(verbose, Value::bool_(false)),
            opt_val(name, Value::string("NoName")),
            opt_val(compileflags, Value::none()),
            opt_val(optionflags, Value::int(0)),
        )
    }

    // ── Section 7: Unittest support ──────────────────────────────────────────

    fn set_unittest_reportflags(flags: PyValue) -> Result<Value> {
        unittest_bridge::set_unittest_reportflags(_interp, flags.0)
    }

    class DocTestCase {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            #[default(OptionalArg::Omitted)] optionflags: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] setUp: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] tearDown: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] checker: OptValueRef<'_>,
        ) -> Result<Value> {
            unittest_bridge::doctest_case_init(
                _interp,
                self_val.0,
                test.0,
                opt_val(optionflags, Value::int(0)),
                opt_val(setUp, Value::none()),
                opt_val(tearDown, Value::none()),
                opt_val(checker, Value::none()),
            )
        }

        fn setUp(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::doctest_case_set_up(_interp, self_val.0)
        }

        fn tearDown(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::doctest_case_tear_down(_interp, self_val.0)
        }

        fn runTest(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::doctest_case_run_test(_interp, self_val.0)
        }

        fn format_failure(
            #[positional_only] self_val: PyValueRef<'_>,
            err: PyValue,
        ) -> Result<Value> {
            unittest_bridge::doctest_case_format_failure(_interp, self_val.0, err.0)
        }

        fn debug(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::doctest_case_debug(_interp, self_val.0)
        }

        fn id(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::doctest_case_id(_interp, self_val.0)
        }

        fn __eq__(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            unittest_bridge::doctest_case_eq(_interp, self_val.0, &other.0)
        }

        fn __hash__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::doctest_case_hash(_interp, self_val.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::doctest_case_repr(_interp, self_val.0)
        }

        fn shortDescription(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::doctest_case_short_description(_interp, self_val.0)
        }
    }

    class SkipDocTestCase("DocTestCase") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            module: PyValue,
        ) -> Result<Value> {
            unittest_bridge::skip_case_init(_interp, self_val.0, module.0)
        }

        fn setUp(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::skip_case_set_up(_interp, self_val.0)
        }

        fn test_skip(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn shortDescription(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::skip_case_short_description(_interp, self_val.0)
        }
    }

    class _DocTestSuite {
        fn _removeTestAtIndex(
            #[positional_only] _self_val: PyValueRef<'_>,
            _index: PyValue,
        ) -> Result<Value> {
            Ok(Value::none())
        }
    }

    #[py_name = "DocTestSuite"]
    fn doc_test_suite(
        #[default(OptionalArg::Omitted)] module: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] globs: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] extraglobs: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] test_finder: OptValueRef<'_>,
        #[varkwargs] options: IndexMap<String, Value>,
    ) -> Result<Value> {
        unittest_bridge::doc_test_suite(
            _interp,
            opt_val(module, Value::none()),
            opt_val(globs, Value::none()),
            opt_val(extraglobs, Value::none()),
            opt_val(test_finder, Value::none()),
            options,
        )
    }

    class DocFileCase("DocTestCase") {
        fn id(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::docfile_case_id(_interp, self_val.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            unittest_bridge::docfile_case_repr(_interp, self_val.0)
        }

        fn format_failure(
            #[positional_only] self_val: PyValueRef<'_>,
            err: PyValue,
        ) -> Result<Value> {
            unittest_bridge::docfile_case_format_failure(_interp, self_val.0, err.0)
        }
    }

    #[py_name = "DocFileTest"]
    fn doc_file_test(
        path: PyValue,
        #[default(OptionalArg::Omitted)] module_relative: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] package: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] globs: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] parser: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
        #[varkwargs] options: IndexMap<String, Value>,
    ) -> Result<Value> {
        let parser_opt = match parser {
            OptionalArg::Provided(r) => Some(r.0.clone()),
            OptionalArg::Omitted => None,
        };
        unittest_bridge::doc_file_test(
            _interp,
            path.0,
            opt_val(module_relative, Value::bool_(true)),
            opt_val(package, Value::none()),
            opt_val(globs, Value::none()),
            parser_opt,
            opt_val(encoding, Value::none()),
            options,
        )
    }

    #[py_name = "DocFileSuite"]
    fn doc_file_suite(
        #[varargs] paths: &[Value],
        #[varkwargs] kw: IndexMap<String, Value>,
    ) -> Result<Value> {
        unittest_bridge::doc_file_suite(_interp, paths, kw)
    }

    // ── Section 8: Debugging support ─────────────────────────────────────────

    fn script_from_examples(s: PyValue) -> Result<Value> {
        api::script_from_examples(_interp, s.0)
    }

    fn testsource(module: PyValue, name: PyValue) -> Result<Value> {
        api::testsource(_interp, module.0, name.0)
    }

    fn debug_src(
        src: PyValue,
        #[default(OptionalArg::Omitted)] pm: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] globs: OptValueRef<'_>,
    ) -> Result<Value> {
        api::debug_src(
            _interp,
            src.0,
            opt_val(pm, Value::bool_(false)),
            opt_val(globs, Value::none()),
        )
    }

    fn debug_script(
        src: PyValue,
        #[default(OptionalArg::Omitted)] pm: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] globs: OptValueRef<'_>,
    ) -> Result<Value> {
        api::debug_script(
            _interp,
            src.0,
            opt_val(pm, Value::bool_(false)),
            opt_val(globs, Value::none()),
        )
    }

    fn debug(
        module: PyValue,
        name: PyValue,
        #[default(OptionalArg::Omitted)] pm: OptValueRef<'_>,
    ) -> Result<Value> {
        api::debug(_interp, module.0, name.0, opt_val(pm, Value::bool_(false)))
    }

    // ── Section 9: Example usage & CLI ───────────────────────────────────────

    class _TestClass {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            val: PyValue,
        ) -> Result<Value> {
            setattr_val(_interp, self_val.0, "val", val.0)?;
            Ok(Value::none())
        }

        fn square(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let val = _interp.get_attr(self_val.0, "val")?;
            let sq = _interp.eval_binary(val, BinaryOp::Pow, Value::int(2))?;
            setattr_val(_interp, self_val.0, "val", sq)?;
            Ok(self_val.0.clone())
        }

        fn get(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "val")
        }
    }

    fn _test() -> Result<Value> {
        api::cli_test(_interp)
    }
}
