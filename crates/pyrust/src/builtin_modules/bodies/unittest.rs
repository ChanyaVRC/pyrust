// `unittest` module — 100% native Rust port of CPython 3.12.3's `Lib/unittest/`
// package (issues #3153, #3704).
//
// Implements the full Python 3.12 unit testing framework (`TestCase`,
// `FunctionTestCase`, `IsolatedAsyncioTestCase`, `BaseTestSuite`, `TestSuite`,
// `TestLoader`, `defaultTestLoader`, `TestResult`, `TextTestResult`,
// `TextTestRunner`, `TestProgram` / `main`, `SkipTest`, `skip` / `skipIf` /
// `skipUnless`, `expectedFailure`, `subTest`, module/class/instance cleanups
// and context managers, `assertRaises*` / `assertWarns*` / `assertLogs` /
// `assertNoLogs`, full assertion suite with `difflib` diffs, signals, and
// `unittest.{util,signals,result,_log,case,suite,loader,runner,main,async_case}`
// submodules) with per-interpreter `gil_local!` state and zero Python-source
// injection.
//
// Reference: CPython 3.12.3 `Lib/unittest/`

#[path = "unittest/asserts.rs"]
mod asserts;
#[path = "unittest/async_case.rs"]
mod async_case;
#[path = "unittest/case.rs"]
mod case;
#[path = "unittest/docs.rs"]
mod docs;
#[path = "unittest/loader.rs"]
mod loader;
#[path = "unittest/log.rs"]
mod log;
#[path = "unittest/main.rs"]
mod main;
#[path = "unittest/result.rs"]
mod result;
#[path = "unittest/runner.rs"]
mod runner;
#[path = "unittest/signals.rs"]
mod signals;
#[path = "unittest/suite.rs"]
mod suite;
#[path = "unittest/support.rs"]
mod support;
#[path = "unittest/util.rs"]
mod util;

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use self::support::{
    ALL, State, call, class_of, exc_type_by_name, install_state, method, primitive_type,
    set_class_attr, set_class_base, set_class_doc, set_class_module, setattr_val, with_state,
    with_state_mut,
};
use crate::error::Result;
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBool, PyIndex, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{ModuleAttrs, PyModule, Value};

/// Return the CPython-compatible docstring for a native `unittest` callable.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn opt_val(v: OptValueRef<'_>, default: Value) -> Value {
    match v {
        OptionalArg::Provided(r) => r.0.clone(),
        OptionalArg::Omitted => default,
    }
}

/// The module docstring of each `unittest.*` submodule in CPython 3.12.3
/// (`async_case`, `signals` and `_log` have none).
fn submodule_doc(short_name: &str) -> Option<&'static str> {
    match short_name {
        "case" => Some("Test case implementation"),
        "loader" => Some("Loading unittests."),
        "main" => Some("Unittest main program"),
        "result" => Some("Test result object"),
        "runner" => Some("Running tests"),
        "suite" => Some("TestSuite"),
        "util" => Some("Various utility functions."),
        _ => None,
    }
}

fn make_submodule(
    interp: &mut Interpreter,
    short_name: &str,
    exports: Vec<(&str, Value)>,
) -> Result<Value> {
    let full_name = format!("unittest.{short_name}");
    let mut py_mod = PyModule::new(full_name.clone(), ModuleAttrs::default());
    if let Some(doc) = submodule_doc(short_name) {
        py_mod.insert_attr("__doc__".to_string(), Value::string(doc));
    }
    py_mod.insert_attr("__package__".to_string(), Value::string("unittest"));
    // `__spec__` / `__loader__` are the built-in spec every native module
    // gets, built on first observation (issues #3851, #4048).
    py_mod.set_pending_spec(true);
    if !matches!(short_name, "_log" | "async_case") {
        py_mod.insert_attr("__unittest".to_string(), Value::bool_(true));
    }
    for (k, v) in exports {
        py_mod.insert_attr(k.to_string(), v);
    }
    let mod_val = Value::py_module(Rc::new(RefCell::new(py_mod)));
    let sys_mod = interp.load_module("sys")?;
    let modules = interp.get_attr(&sys_mod, "modules")?;
    let _ = method(
        interp,
        &modules,
        "__setitem__",
        &[Value::string(&full_name), mod_val.clone()],
    )?;
    Ok(mod_val)
}

/// Wire class metadata (`__module__`, docstrings, bases, class constants),
/// build all `unittest.*` submodules in `sys.modules`, install per-interpreter
/// `gil_local!` state, and populate `unittest`'s public namespace.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // 1. Extract all classes created by `pyrust_module!`, removing internal ones
    //    from the top-level `unittest` module dict.
    let take_cls = |name: &str| -> Result<support::ClassRc> {
        let v = module.borrow_mut().attrs.shift_remove(name);
        class_of(v, name)
    };
    let get_cls = |name: &str| -> Result<support::ClassRc> {
        let v = module.borrow().get_attr_value(name);
        class_of(v, name)
    };

    let test_result_cls = get_cls("TestResult")?;
    let text_test_result_cls = get_cls("TextTestResult")?;
    let text_test_runner_cls = get_cls("TextTestRunner")?;
    let test_case_cls = get_cls("TestCase")?;
    let function_test_case_cls = get_cls("FunctionTestCase")?;
    let isolated_asyncio_test_case_cls = get_cls("IsolatedAsyncioTestCase")?;
    let base_test_suite_cls = get_cls("BaseTestSuite")?;
    let test_suite_cls = get_cls("TestSuite")?;
    let test_loader_cls = get_cls("TestLoader")?;
    let test_program_cls = get_cls("TestProgram")?;
    let skip_test_cls = get_cls("SkipTest")?;

    let should_stop_cls = take_cls("_ShouldStop")?;
    let unexpected_success_cls = take_cls("_UnexpectedSuccess")?;
    let outcome_cls = take_cls("_Outcome")?;
    let test_part_executor_cls = take_cls("_TestPartExecutor")?;
    let assert_raises_base_cls = take_cls("_AssertRaisesBaseContext")?;
    let assert_raises_cls = take_cls("_AssertRaisesContext")?;
    let assert_warns_cls = take_cls("_AssertWarnsContext")?;
    let assert_logs_cls = take_cls("_AssertLogsContext")?;
    let capturing_handler_cls = take_cls("_CapturingHandler")?;
    let base_ctx_cls = take_cls("_BaseTestCaseContext")?;
    let ordered_chain_map_cls = take_cls("_OrderedChainMap")?;
    let subtest_context_cls = take_cls("_SubTestContext")?;
    let subtest_cls = take_cls("_SubTest")?;
    let error_holder_cls = take_cls("_ErrorHolder")?;
    let debug_result_cls = take_cls("_DebugResult")?;
    let failed_test_cls = take_cls("_FailedTest")?;
    let failed_test_method_cls = take_cls("_FailedTestMethod")?;
    let writeln_decorator_cls = take_cls("_WritelnDecorator")?;
    let skip_decorator_cls = take_cls("_SkipDecorator")?;
    let skip_wrapper_cls = take_cls("_SkipWrapper")?;
    let failfast_wrapper_cls = take_cls("_FailfastWrapper")?;
    let remove_handler_wrapper_cls = take_cls("_RemoveHandlerWrapper")?;
    let interrupt_handler_cls = take_cls("_InterruptHandler")?;
    let bound_wrapper_cls = take_cls("_BoundWrapper")?;

    // Remove submodule-only helper functions from top-level `unittest` dict
    // (they remain registered in REGS and are exported on their submodules).
    let take_fn = |name: &str| -> Result<Value> {
        module
            .borrow_mut()
            .attrs
            .shift_remove(name)
            .ok_or_else(|| crate::error::PyError::runtime(format!("unittest: missing {name}")))
    };
    let fn_shorten = take_fn("_shorten")?;
    let fn_common_shorten_repr = take_fn("_common_shorten_repr")?;
    let fn_safe_repr = take_fn("safe_repr")?;
    let fn_strclass = take_fn("strclass")?;
    let fn_sorted_list_diff = take_fn("sorted_list_difference")?;
    let fn_unorderable_list_diff = take_fn("unorderable_list_difference")?;
    let fn_three_way_cmp = take_fn("three_way_cmp")?;
    let fn_count_diff_all = take_fn("_count_diff_all_purpose")?;
    let fn_count_diff_hash = take_fn("_count_diff_hashable")?;
    let fn_failfast = take_fn("failfast")?;
    let _fn_id = take_fn("_id")?;
    let _fn_sig_ign = take_fn("_sig_ign_noop")?;
    let _fn_skip_noop = take_fn("_skipped_test_noop")?;
    let _fn_conv_name = take_fn("_convert_name")?;
    let _fn_conv_names = take_fn("_convert_names")?;
    let _fn_conv_pat = take_fn("_convert_select_pattern")?;

    // 2. Wire exact CPython 3.12.3 `__module__` and docstrings on all classes.
    set_class_module(&test_result_cls, "unittest.result");
    set_class_doc(&test_result_cls, docs::TEST_RESULT_DOC);

    set_class_module(&text_test_result_cls, "unittest.runner");
    set_class_doc(&text_test_result_cls, docs::TEXT_TEST_RESULT_DOC);

    set_class_module(&text_test_runner_cls, "unittest.runner");
    set_class_doc(&text_test_runner_cls, docs::TEXT_TEST_RUNNER_DOC);

    set_class_module(&writeln_decorator_cls, "unittest.runner");
    set_class_doc(&writeln_decorator_cls, docs::WRITELN_DECORATOR_DOC);

    set_class_module(&test_case_cls, "unittest.case");
    set_class_doc(&test_case_cls, docs::TEST_CASE_DOC);

    set_class_module(&function_test_case_cls, "unittest.case");
    set_class_doc(&function_test_case_cls, docs::FUNCTION_TEST_CASE_DOC);

    set_class_module(&skip_test_cls, "unittest.case");
    set_class_doc(&skip_test_cls, docs::SKIP_TEST_DOC);

    set_class_module(&should_stop_cls, "unittest.case");
    set_class_doc(&should_stop_cls, docs::SHOULD_STOP_DOC);

    set_class_module(&unexpected_success_cls, "unittest.case");
    set_class_doc(&unexpected_success_cls, docs::UNEXPECTED_SUCCESS_DOC);

    set_class_module(&outcome_cls, "unittest.case");
    set_class_module(&test_part_executor_cls, "unittest.case");
    set_class_module(&base_ctx_cls, "unittest.case");
    set_class_module(&assert_raises_base_cls, "unittest.case");
    set_class_module(&assert_raises_cls, "unittest.case");
    set_class_doc(&assert_raises_cls, docs::ASSERT_RAISES_CONTEXT_DOC);
    set_class_module(&assert_warns_cls, "unittest.case");
    set_class_doc(&assert_warns_cls, docs::ASSERT_WARNS_CONTEXT_DOC);
    set_class_module(&ordered_chain_map_cls, "unittest.case");
    set_class_module(&subtest_context_cls, "unittest.case");
    set_class_module(&subtest_cls, "unittest.case");
    set_class_module(&skip_decorator_cls, "unittest.case");
    set_class_module(&skip_wrapper_cls, "unittest.case");

    set_class_module(&assert_logs_cls, "unittest._log");
    set_class_doc(&assert_logs_cls, docs::ASSERT_LOGS_CONTEXT_DOC);
    set_class_module(&capturing_handler_cls, "unittest._log");
    set_class_doc(&capturing_handler_cls, docs::CAPTURING_HANDLER_DOC);

    set_class_module(&isolated_asyncio_test_case_cls, "unittest.async_case");
    set_class_attr(&isolated_asyncio_test_case_cls, "__doc__", Value::none());

    set_class_module(&base_test_suite_cls, "unittest.suite");
    set_class_doc(&base_test_suite_cls, docs::BASE_TEST_SUITE_DOC);

    set_class_module(&test_suite_cls, "unittest.suite");
    set_class_doc(&test_suite_cls, docs::TEST_SUITE_DOC);

    set_class_module(&error_holder_cls, "unittest.suite");
    set_class_module(&debug_result_cls, "unittest.suite");

    set_class_module(&test_loader_cls, "unittest.loader");
    set_class_doc(&test_loader_cls, docs::TEST_LOADER_DOC);
    set_class_module(&failed_test_cls, "unittest.loader");
    set_class_module(&failed_test_method_cls, "unittest.loader");

    set_class_module(&test_program_cls, "unittest.main");
    set_class_doc(&test_program_cls, docs::TEST_PROGRAM_DOC);

    set_class_module(&interrupt_handler_cls, "unittest.signals");
    set_class_module(&remove_handler_wrapper_cls, "unittest.signals");
    set_class_module(&failfast_wrapper_cls, "unittest.result");

    // 3. Wire cross-module bases, class constants, and special descriptors.
    let assertion_error_cls = exc_type_by_name("AssertionError")?;
    let base_exc_cls = exc_type_by_name("BaseException")?;
    let warning_cls = exc_type_by_name("Warning")?;

    set_class_attr(&test_case_cls, "failureException", assertion_error_cls);
    for cls in [
        &test_case_cls,
        &function_test_case_cls,
        &isolated_asyncio_test_case_cls,
        &subtest_cls,
        &failed_test_cls,
    ] {
        set_class_attr(cls, "_classSetupFailed", Value::bool_(false));
        set_class_attr(cls, "_class_cleanups", Value::list(Vec::new()));
    }

    set_class_attr(&assert_raises_cls, "_base_type", base_exc_cls);
    let types_mod = interp.load_module("types")?;
    let generic_alias = interp.get_attr(&types_mod, "GenericAlias")?;
    let classmethod_ga = call(
        interp,
        Value::builtin_function("classmethod"),
        &[generic_alias],
    )?;
    set_class_attr(&assert_raises_cls, "__class_getitem__", classmethod_ga);

    set_class_attr(&assert_warns_cls, "_base_type", warning_cls);

    // _OrderedChainMap subclasses collections.ChainMap
    let collections_mod = interp.load_module("collections")?;
    let chain_map_cls = class_of(
        Some(interp.get_attr(&collections_mod, "ChainMap")?),
        "collections.ChainMap",
    )?;
    set_class_base(&ordered_chain_map_cls, &chain_map_cls);

    // TestLoader class attributes
    let static_cmp = call(
        interp,
        Value::builtin_function("staticmethod"),
        std::slice::from_ref(&fn_three_way_cmp),
    )?;
    set_class_attr(&test_loader_cls, "sortTestMethodsUsing", static_cmp);
    set_class_attr(
        &test_loader_cls,
        "suiteClass",
        Value::py_class(Rc::clone(&test_suite_cls)),
    );

    // TextTestRunner class attributes
    set_class_attr(
        &text_test_runner_cls,
        "resultclass",
        Value::py_class(Rc::clone(&text_test_result_cls)),
    );

    // 4. Construct namedtuples, compiled regexes, sentinels, and WeakKeyDictionary.
    let namedtuple_fn = interp.get_attr(&collections_mod, "namedtuple")?;
    let mismatch_cls = call(
        interp,
        namedtuple_fn.clone(),
        &[
            Value::string("Mismatch"),
            Value::string("actual expected value"),
        ],
    )?;
    let logging_watcher_cls = call(
        interp,
        namedtuple_fn,
        &[
            Value::string("_LoggingWatcher"),
            Value::list(vec![Value::string("records"), Value::string("output")]),
        ],
    )?;

    let re_mod = interp.load_module("re")?;
    let re_icase = interp.get_attr(&re_mod, "IGNORECASE")?;
    let valid_module_name = method(
        interp,
        &re_mod,
        "compile",
        &[Value::string(r"[_a-z]\w*\.py$"), re_icase],
    )?;

    let obj_ty = primitive_type("object")?;
    let subtest_msg_sentinel = call(interp, obj_ty, &[])?;

    let weakref_mod = interp.load_module("weakref")?;
    let wkd_cls = interp.get_attr(&weakref_mod, "WeakKeyDictionary")?;
    let registered_results = call(interp, wkd_cls, &[])?;

    // 5. Install initial state in `gil_local!` so `TestLoader()` can be constructed.
    let placeholder = Value::none();
    install_state(State {
        test_result_cls: Rc::clone(&test_result_cls),
        text_test_result_cls: Rc::clone(&text_test_result_cls),
        text_test_runner_cls: Rc::clone(&text_test_runner_cls),
        test_case_cls: Rc::clone(&test_case_cls),
        function_test_case_cls: Rc::clone(&function_test_case_cls),
        isolated_asyncio_test_case_cls: Rc::clone(&isolated_asyncio_test_case_cls),
        test_suite_cls: Rc::clone(&test_suite_cls),
        test_loader_cls: Rc::clone(&test_loader_cls),
        skip_test_cls: Rc::clone(&skip_test_cls),
        should_stop_cls: Rc::clone(&should_stop_cls),
        unexpected_success_cls: Rc::clone(&unexpected_success_cls),
        outcome_cls: Rc::clone(&outcome_cls),
        test_part_executor_cls: Rc::clone(&test_part_executor_cls),
        assert_raises_cls: Rc::clone(&assert_raises_cls),
        assert_warns_cls: Rc::clone(&assert_warns_cls),
        assert_logs_cls: Rc::clone(&assert_logs_cls),
        capturing_handler_cls: Rc::clone(&capturing_handler_cls),
        ordered_chain_map_cls: Rc::clone(&ordered_chain_map_cls),
        subtest_context_cls: Rc::clone(&subtest_context_cls),
        subtest_cls: Rc::clone(&subtest_cls),
        error_holder_cls: Rc::clone(&error_holder_cls),
        debug_result_cls: Rc::clone(&debug_result_cls),
        failed_test_cls: Rc::clone(&failed_test_cls),
        failed_test_method_cls: Rc::clone(&failed_test_method_cls),
        writeln_decorator_cls: Rc::clone(&writeln_decorator_cls),
        skip_decorator_cls: Rc::clone(&skip_decorator_cls),
        skip_wrapper_cls: Rc::clone(&skip_wrapper_cls),
        failfast_wrapper_cls: Rc::clone(&failfast_wrapper_cls),
        remove_handler_wrapper_cls: Rc::clone(&remove_handler_wrapper_cls),
        interrupt_handler_cls: Rc::clone(&interrupt_handler_cls),
        bound_wrapper_cls: Rc::clone(&bound_wrapper_cls),
        mismatch_cls: mismatch_cls.clone(),
        logging_watcher_cls: logging_watcher_cls.clone(),
        subtest_msg_sentinel,
        valid_module_name: valid_module_name.clone(),
        default_test_loader: placeholder.clone(),
        module_cleanups: Vec::new(),
        registered_results,
        interrupt_handler: None,
        capturing_handler_wired: false,
        sub_util: placeholder.clone(),
        sub_signals: placeholder.clone(),
        sub_result: placeholder.clone(),
        sub_log: placeholder.clone(),
        sub_case: placeholder.clone(),
        sub_suite: placeholder.clone(),
        sub_loader: placeholder.clone(),
        sub_runner: placeholder.clone(),
        sub_main: placeholder.clone(),
        sub_async_case: placeholder,
    });

    // 6. Instantiate `defaultTestLoader = TestLoader()`.
    let default_test_loader = call(interp, Value::py_class(Rc::clone(&test_loader_cls)), &[])?;
    with_state_mut(|s| {
        s.default_test_loader = default_test_loader.clone();
    })?;

    // Collect public module functions for re-export onto submodules.
    let get_pub = |name: &str| -> Result<Value> {
        module
            .borrow()
            .get_attr_value(name)
            .ok_or_else(|| crate::error::PyError::runtime(format!("unittest: missing {name}")))
    };
    let fn_install_handler = get_pub("installHandler")?;
    let fn_register_result = get_pub("registerResult")?;
    let fn_remove_result = get_pub("removeResult")?;
    let fn_remove_handler = get_pub("removeHandler")?;
    let fn_add_mod_cleanup = get_pub("addModuleCleanup")?;
    let fn_enter_mod_ctx = get_pub("enterModuleContext")?;
    let fn_do_mod_cleanups = get_pub("doModuleCleanups")?;
    let fn_skip = get_pub("skip")?;
    let fn_skip_if = get_pub("skipIf")?;
    let fn_skip_unless = get_pub("skipUnless")?;
    let fn_expected_failure = get_pub("expectedFailure")?;
    let fn_get_tc_names = get_pub("getTestCaseNames")?;
    let fn_make_suite = get_pub("makeSuite")?;
    let fn_find_test_cases = get_pub("findTestCases")?;

    // 7. Build and register all 10 `unittest.*` submodules in `sys.modules`.
    let sub_util = make_submodule(
        interp,
        "util",
        vec![
            ("_MAX_LENGTH", Value::int(util::MAX_LENGTH as i64)),
            ("_PLACEHOLDER_LEN", Value::int(util::PLACEHOLDER_LEN as i64)),
            ("_MIN_BEGIN_LEN", Value::int(util::MIN_BEGIN_LEN as i64)),
            ("_MIN_END_LEN", Value::int(util::MIN_END_LEN as i64)),
            ("_MIN_COMMON_LEN", Value::int(util::MIN_COMMON_LEN as i64)),
            ("_MIN_DIFF_LEN", Value::int(util::MIN_DIFF_LEN as i64)),
            ("_shorten", fn_shorten),
            ("_common_shorten_repr", fn_common_shorten_repr),
            ("safe_repr", fn_safe_repr),
            ("strclass", fn_strclass),
            ("sorted_list_difference", fn_sorted_list_diff),
            ("unorderable_list_difference", fn_unorderable_list_diff),
            ("three_way_cmp", fn_three_way_cmp),
            ("_Mismatch", mismatch_cls),
            ("_count_diff_all_purpose", fn_count_diff_all),
            ("_count_diff_hashable", fn_count_diff_hash),
        ],
    )?;

    let sub_signals = make_submodule(
        interp,
        "signals",
        vec![
            ("installHandler", fn_install_handler),
            ("registerResult", fn_register_result),
            ("removeResult", fn_remove_result),
            ("removeHandler", fn_remove_handler),
        ],
    )?;

    let sub_result = make_submodule(
        interp,
        "result",
        vec![
            ("failfast", fn_failfast),
            ("STDOUT_LINE", Value::string(result::STDOUT_LINE)),
            ("STDERR_LINE", Value::string(result::STDERR_LINE)),
            ("TestResult", Value::py_class(Rc::clone(&test_result_cls))),
            ("util", sub_util.clone()),
        ],
    )?;

    let sub_log = make_submodule(
        interp,
        "_log",
        vec![
            ("_LoggingWatcher", logging_watcher_cls),
            (
                "_CapturingHandler",
                Value::py_class(Rc::clone(&capturing_handler_cls)),
            ),
            (
                "_AssertLogsContext",
                Value::py_class(Rc::clone(&assert_logs_cls)),
            ),
        ],
    )?;

    let sub_case = make_submodule(
        interp,
        "case",
        vec![
            ("DIFF_OMITTED", Value::string(case::DIFF_OMITTED)),
            ("SkipTest", Value::py_class(Rc::clone(&skip_test_cls))),
            ("_ShouldStop", Value::py_class(Rc::clone(&should_stop_cls))),
            (
                "_UnexpectedSuccess",
                Value::py_class(Rc::clone(&unexpected_success_cls)),
            ),
            ("_Outcome", Value::py_class(Rc::clone(&outcome_cls))),
            ("addModuleCleanup", fn_add_mod_cleanup),
            ("enterModuleContext", fn_enter_mod_ctx),
            ("doModuleCleanups", fn_do_mod_cleanups),
            ("skip", fn_skip),
            ("skipIf", fn_skip_if),
            ("skipUnless", fn_skip_unless),
            ("expectedFailure", fn_expected_failure),
            (
                "_BaseTestCaseContext",
                Value::py_class(Rc::clone(&base_ctx_cls)),
            ),
            (
                "_AssertRaisesBaseContext",
                Value::py_class(Rc::clone(&assert_raises_base_cls)),
            ),
            (
                "_AssertRaisesContext",
                Value::py_class(Rc::clone(&assert_raises_cls)),
            ),
            (
                "_AssertWarnsContext",
                Value::py_class(Rc::clone(&assert_warns_cls)),
            ),
            (
                "_OrderedChainMap",
                Value::py_class(Rc::clone(&ordered_chain_map_cls)),
            ),
            ("TestCase", Value::py_class(Rc::clone(&test_case_cls))),
            (
                "FunctionTestCase",
                Value::py_class(Rc::clone(&function_test_case_cls)),
            ),
            ("_SubTest", Value::py_class(Rc::clone(&subtest_cls))),
            ("result", sub_result.clone()),
        ],
    )?;

    let sub_suite = make_submodule(
        interp,
        "suite",
        vec![
            (
                "BaseTestSuite",
                Value::py_class(Rc::clone(&base_test_suite_cls)),
            ),
            ("TestSuite", Value::py_class(Rc::clone(&test_suite_cls))),
            (
                "_ErrorHolder",
                Value::py_class(Rc::clone(&error_holder_cls)),
            ),
            (
                "_DebugResult",
                Value::py_class(Rc::clone(&debug_result_cls)),
            ),
            ("case", sub_case.clone()),
            ("util", sub_util.clone()),
        ],
    )?;

    let sub_loader = make_submodule(
        interp,
        "loader",
        vec![
            ("VALID_MODULE_NAME", valid_module_name),
            ("_FailedTest", Value::py_class(Rc::clone(&failed_test_cls))),
            ("TestLoader", Value::py_class(Rc::clone(&test_loader_cls))),
            ("defaultTestLoader", default_test_loader.clone()),
            ("getTestCaseNames", fn_get_tc_names),
            ("makeSuite", fn_make_suite),
            ("findTestCases", fn_find_test_cases),
            ("case", sub_case.clone()),
            ("suite", sub_suite.clone()),
            ("util", sub_util.clone()),
        ],
    )?;

    let sub_runner = make_submodule(
        interp,
        "runner",
        vec![
            (
                "_WritelnDecorator",
                Value::py_class(Rc::clone(&writeln_decorator_cls)),
            ),
            (
                "TextTestResult",
                Value::py_class(Rc::clone(&text_test_result_cls)),
            ),
            (
                "TextTestRunner",
                Value::py_class(Rc::clone(&text_test_runner_cls)),
            ),
            ("result", sub_result.clone()),
        ],
    )?;

    let sub_main = make_submodule(
        interp,
        "main",
        vec![
            ("_NO_TESTS_EXITCODE", Value::int(main::NO_TESTS_EXITCODE)),
            ("MAIN_EXAMPLES", Value::string(main::MAIN_EXAMPLES)),
            ("MODULE_EXAMPLES", Value::string(main::MODULE_EXAMPLES)),
            ("TestProgram", Value::py_class(Rc::clone(&test_program_cls))),
            ("main", Value::py_class(Rc::clone(&test_program_cls))),
            ("loader", sub_loader.clone()),
            ("runner", sub_runner.clone()),
        ],
    )?;

    let sub_async_case = make_submodule(
        interp,
        "async_case",
        vec![
            (
                "IsolatedAsyncioTestCase",
                Value::py_class(Rc::clone(&isolated_asyncio_test_case_cls)),
            ),
            ("TestCase", Value::py_class(Rc::clone(&test_case_cls))),
        ],
    )?;

    with_state_mut(|s| {
        s.sub_util = sub_util.clone();
        s.sub_signals = sub_signals.clone();
        s.sub_result = sub_result.clone();
        s.sub_log = sub_log.clone();
        s.sub_case = sub_case.clone();
        s.sub_suite = sub_suite.clone();
        s.sub_loader = sub_loader.clone();
        s.sub_runner = sub_runner.clone();
        s.sub_main = sub_main;
        s.sub_async_case = sub_async_case.clone();
    })?;

    // 8. Bind top-level aliases (`main`, `defaultTestLoader`) and submodules
    //    (all except `main`, which stays aliased to `TestProgram`).
    {
        let mut m = module.borrow_mut();
        m.attrs
            .insert("main".to_string(), Value::py_class(test_program_cls));
        m.attrs
            .insert("defaultTestLoader".to_string(), default_test_loader);
        m.attrs.insert("util".to_string(), sub_util);
        m.attrs.insert("signals".to_string(), sub_signals);
        m.attrs.insert("result".to_string(), sub_result);
        m.attrs.insert("case".to_string(), sub_case);
        m.attrs.insert("suite".to_string(), sub_suite);
        m.attrs.insert("loader".to_string(), sub_loader);
        m.attrs.insert("runner".to_string(), sub_runner);
        m.attrs.insert("async_case".to_string(), sub_async_case);
        m.attrs.insert("_log".to_string(), sub_log);
    }

    let _ = setattr_val;
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__package__" => Value::string("unittest"),
        "__path__" => Value::list(Vec::new()),
        "__unittest" => Value::bool_(true),
        "__all__" => Value::list(ALL.iter().map(|s| Value::string(*s)).collect()),
    }

    // -----------------------------------------------------------------------
    // Exceptions
    // -----------------------------------------------------------------------

    exception SkipTest;
    exception _ShouldStop;
    exception _UnexpectedSuccess;

    // -----------------------------------------------------------------------
    // unittest.util functions
    // -----------------------------------------------------------------------

    fn _shorten(s: PyStr<'_>, prefixlen: PyIndex, suffixlen: PyIndex) -> Result<Value> {
        let p = prefixlen.expect_i64(FN_NAME, "prefixlen")?;
        let sf = suffixlen.expect_i64(FN_NAME, "suffixlen")?;
        Ok(Value::string(util::py_shorten(&s.0, p, sf)))
    }

    fn _common_shorten_repr(#[varargs] args: &[Value]) -> Result<Value> {
        let out = util::common_shorten_repr_vec(_interp, args)?;
        Ok(Value::tuple(out.into_iter().map(Value::string).collect()))
    }

    fn safe_repr(obj: PyValue, #[default(false.into())] short: PyBool) -> Result<Value> {
        Ok(Value::string(util::safe_repr_str(_interp, &obj.0, short.0)?))
    }

    fn strclass(cls: PyValue) -> Result<Value> {
        Ok(Value::string(util::strclass_str(_interp, &cls.0)?))
    }

    fn sorted_list_difference(expected: PyValue, actual: PyValue) -> Result<Value> {
        util::sorted_list_difference(_interp, &expected.0, &actual.0)
    }

    fn unorderable_list_difference(expected: PyValue, actual: PyValue) -> Result<Value> {
        util::unorderable_list_difference(_interp, &expected.0, &actual.0)
    }

    fn three_way_cmp(x: PyValue, y: PyValue) -> Result<Value> {
        Ok(Value::int(util::three_way_cmp(_interp, &x.0, &y.0)?))
    }

    fn _count_diff_all_purpose(actual: PyValue, expected: PyValue) -> Result<Value> {
        Ok(Value::list(util::count_diff_all_purpose(_interp, &actual.0, &expected.0)?))
    }

    fn _count_diff_hashable(actual: PyValue, expected: PyValue) -> Result<Value> {
        Ok(Value::list(util::count_diff_hashable(_interp, &actual.0, &expected.0)?))
    }

    // -----------------------------------------------------------------------
    // unittest.signals
    // -----------------------------------------------------------------------

    fn _sig_ign_noop(_signum: PyValue, _frame: PyValue) -> Result<Value> {
        Ok(Value::none())
    }

    class _InterruptHandler {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, default_handler: PyValue) -> Result<Value> {
            signals::interrupt_handler_init(_interp, self_val.0, default_handler.0)
        }

        fn __call__(#[positional_only] self_val: PyValueRef<'_>, signum: PyValue, frame: PyValue) -> Result<Value> {
            signals::interrupt_handler_call(_interp, self_val.0, signum.0, frame.0)
        }
    }

    class _RemoveHandlerWrapper {
        fn __call__(args) -> Result<Value> {
            signals::remove_handler_wrapper_call(_interp, args)
        }

        fn __get__(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            #[default(OptionalArg::Omitted)] _objtype: OptValueRef<'_>,
        ) -> Result<Value> {
            signals::remove_handler_wrapper_get(_interp, self_val.0, &obj.0)
        }
    }

    fn registerResult(result: PyValue) -> Result<Value> {
        signals::register_result(_interp, result.0)
    }

    fn removeResult(result: PyValue) -> Result<Value> {
        signals::remove_result(_interp, result.0)
    }

    fn installHandler() -> Result<Value> {
        signals::install_handler(_interp)
    }

    fn removeHandler(#[default(OptionalArg::Omitted)] method: OptValueRef<'_>) -> Result<Value> {
        let m = match method {
            OptionalArg::Provided(r) => Some(r.0.clone()),
            OptionalArg::Omitted => None,
        };
        signals::remove_handler(_interp, m)
    }

    // -----------------------------------------------------------------------
    // unittest.result
    // -----------------------------------------------------------------------

    class _FailfastWrapper {
        fn __call__(args) -> Result<Value> {
            result::failfast_wrapper_call(_interp, args)
        }

        fn __get__(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            #[default(OptionalArg::Omitted)] _objtype: OptValueRef<'_>,
        ) -> Result<Value> {
            result::failfast_wrapper_get(_interp, self_val.0, &obj.0)
        }
    }

    fn failfast(method: PyValue) -> Result<Value> {
        result::failfast_decorator(_interp, method.0)
    }

    class TestResult {
        constants {
            "_previousTestClass" => Value::none(),
            "_testRunEntered" => Value::bool_(false),
            "_moduleSetUpFailed" => Value::bool_(false),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] _stream: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] _descriptions: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] _verbosity: OptValueRef<'_>,
        ) -> Result<Value> {
            result::test_result_init(_interp, self_val.0)
        }

        fn printErrors(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn startTest(#[positional_only] self_val: PyValueRef<'_>, _test: PyValue) -> Result<Value> {
            result::test_result_start_test(_interp, self_val.0)
        }

        fn _setupStdout(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            result::test_result_setup_stdout(_interp, self_val.0)
        }

        fn startTestRun(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn stopTest(#[positional_only] self_val: PyValueRef<'_>, _test: PyValue) -> Result<Value> {
            result::test_result_stop_test(_interp, self_val.0)
        }

        fn _restoreStdout(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            result::test_result_restore_stdout(_interp, self_val.0)
        }

        fn stopTestRun(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn addError(#[positional_only] self_val: PyValueRef<'_>, test: PyValue, err: PyValue) -> Result<Value> {
            result::test_result_add_error(_interp, self_val.0, test.0, err.0)
        }

        fn addFailure(#[positional_only] self_val: PyValueRef<'_>, test: PyValue, err: PyValue) -> Result<Value> {
            result::test_result_add_failure(_interp, self_val.0, test.0, err.0)
        }

        fn addSubTest(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            subtest: PyValue,
            err: PyValue,
        ) -> Result<Value> {
            result::test_result_add_subtest(_interp, self_val.0, test.0, subtest.0, err.0)
        }

        fn addSuccess(#[positional_only] _self: PyValueRef<'_>, _test: PyValue) -> Result<Value> {
            Ok(Value::none())
        }

        fn addSkip(#[positional_only] self_val: PyValueRef<'_>, test: PyValue, reason: PyValue) -> Result<Value> {
            result::test_result_add_skip(_interp, self_val.0, test.0, reason.0)
        }

        fn addExpectedFailure(#[positional_only] self_val: PyValueRef<'_>, test: PyValue, err: PyValue) -> Result<Value> {
            result::test_result_add_expected_failure(_interp, self_val.0, test.0, err.0)
        }

        fn addUnexpectedSuccess(#[positional_only] self_val: PyValueRef<'_>, test: PyValue) -> Result<Value> {
            result::test_result_add_unexpected_success(_interp, self_val.0, test.0)
        }

        fn addDuration(#[positional_only] self_val: PyValueRef<'_>, test: PyValue, elapsed: PyValue) -> Result<Value> {
            result::test_result_add_duration(_interp, self_val.0, test.0, elapsed.0)
        }

        fn wasSuccessful(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            result::test_result_was_successful(_interp, self_val.0)
        }

        fn stop(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            result::test_result_stop(_interp, self_val.0)
        }

        fn _exc_info_to_string(#[positional_only] self_val: PyValueRef<'_>, err: PyValue, test: PyValue) -> Result<Value> {
            result::test_result_exc_info_to_string(_interp, self_val.0, err.0, test.0)
        }

        fn _clean_tracebacks(
            #[positional_only] self_val: PyValueRef<'_>,
            exctype: PyValue,
            value: PyValue,
            tb: PyValue,
            test: PyValue,
        ) -> Result<Value> {
            result::test_result_clean_tracebacks(_interp, self_val.0, exctype.0, value.0, tb.0, test.0)
        }

        fn _is_relevant_tb_level(#[positional_only] _self: PyValueRef<'_>, tb: PyValue) -> Result<Value> {
            result::test_result_is_relevant_tb_level(_interp, &tb.0)
        }

        fn _remove_unittest_tb_frames(#[positional_only] self_val: PyValueRef<'_>, tb: PyValue) -> Result<Value> {
            result::test_result_remove_unittest_tb_frames(_interp, self_val.0, tb.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            result::test_result_repr(_interp, self_val.0)
        }
    }

    // -----------------------------------------------------------------------
    // unittest._log
    // -----------------------------------------------------------------------

    class _CapturingHandler {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            log::capturing_handler_init(_interp, self_val.0)
        }

        fn flush(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn emit(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            log::capturing_handler_emit(_interp, self_val.0, record.0)
        }
    }

    class _BaseTestCaseContext {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, test_case: PyValue) -> Result<Value> {
            case::base_ctx_init(_interp, self_val.0, test_case.0)
        }

        fn _raiseFailure(#[positional_only] self_val: PyValueRef<'_>, standardMsg: PyValue) -> Result<Value> {
            case::base_ctx_raise_failure(_interp, self_val.0, standardMsg.0)
        }
    }

    class _AssertLogsContext("_BaseTestCaseContext") {
        constants {
            "LOGGING_FORMAT" => Value::string(log::LOGGING_FORMAT),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            test_case: PyValue,
            logger_name: PyValue,
            level: PyValue,
            no_logs: PyValue,
        ) -> Result<Value> {
            log::assert_logs_init(_interp, self_val.0, test_case.0, logger_name.0, level.0, no_logs.0)
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            log::assert_logs_enter(_interp, self_val.0)
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            exc_type: PyValue,
            _exc_value: PyValue,
            _tb: PyValue,
        ) -> Result<Value> {
            log::assert_logs_exit(_interp, self_val.0, exc_type.0)
        }
    }

    // -----------------------------------------------------------------------
    // unittest.case
    // -----------------------------------------------------------------------

    fn _id(obj: PyValue) -> Result<Value> {
        Ok(obj.0)
    }

    fn addModuleCleanup(
        #[positional_only] function: PyValue,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: IndexMap<String, Value>,
    ) -> Result<Value> {
        case::add_module_cleanup(function.0, args, &kwargs)
    }

    fn enterModuleContext(cm: PyValue) -> Result<Value> {
        case::enter_module_context(_interp, cm.0)
    }

    fn doModuleCleanups() -> Result<Value> {
        case::do_module_cleanups(_interp)
    }

    class _SkipDecorator {
        fn __call__(#[positional_only] self_val: PyValueRef<'_>, test_item: PyValue) -> Result<Value> {
            case::skip_decorator_call(_interp, self_val.0, test_item.0)
        }
    }

    class _SkipWrapper {
        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            case::skip_wrapper_call(_interp, self_val.0)
        }

        fn __get__(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            #[default(OptionalArg::Omitted)] _objtype: OptValueRef<'_>,
        ) -> Result<Value> {
            case::skip_wrapper_get(_interp, self_val.0, &obj.0)
        }
    }

    class _BoundWrapper {
        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            support::bound_wrapper_call(_interp, self_val.0, args, &kwargs)
        }

        fn __getattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
        ) -> Result<Value> {
            support::bound_wrapper_getattr(_interp, self_val.0, name.0)
        }
    }

    fn skip(reason: PyValue) -> Result<Value> {
        case::skip_fn(_interp, reason.0)
    }

    fn skipIf(condition: PyValue, reason: PyValue) -> Result<Value> {
        case::skip_if_fn(_interp, condition.0, reason.0)
    }

    fn skipUnless(condition: PyValue, reason: PyValue) -> Result<Value> {
        case::skip_unless_fn(_interp, condition.0, reason.0)
    }

    fn expectedFailure(test_item: PyValue) -> Result<Value> {
        case::expected_failure_fn(_interp, test_item.0)
    }

    class _TestPartExecutor {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            outcome: PyValue,
            test_case: PyValue,
            #[default(OptionalArg::Omitted)] subTest: OptValueRef<'_>,
        ) -> Result<Value> {
            case::test_part_executor_init(
                _interp,
                self_val.0,
                outcome.0,
                test_case.0,
                opt_val(subTest, Value::bool_(false)),
            )
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::test_part_executor_enter(_interp, self_val.0)
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            exc_type: PyValue,
            exc_val: PyValue,
            exc_tb: PyValue,
        ) -> Result<Value> {
            case::test_part_executor_exit(_interp, self_val.0, exc_type.0, exc_val.0, exc_tb.0)
        }
    }

    class _Outcome {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] result: OptValueRef<'_>,
        ) -> Result<Value> {
            case::outcome_init(_interp, self_val.0, opt_val(result, Value::none()))
        }

        fn testPartExecutor(
            #[positional_only] self_val: PyValueRef<'_>,
            test_case: PyValue,
            #[default(OptionalArg::Omitted)] subTest: OptValueRef<'_>,
        ) -> Result<Value> {
            case::outcome_test_part_executor(
                _interp,
                self_val.0,
                test_case.0,
                opt_val(subTest, Value::bool_(false)),
            )
        }
    }

    class _AssertRaisesBaseContext("_BaseTestCaseContext") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            expected: PyValue,
            test_case: PyValue,
            #[default(OptionalArg::Omitted)] expected_regex: OptValueRef<'_>,
        ) -> Result<Value> {
            case::assert_raises_base_init(
                _interp,
                self_val.0,
                expected.0,
                test_case.0,
                opt_val(expected_regex, Value::none()),
            )
        }

        fn handle(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            args: PyValue,
            kwargs: PyValue,
        ) -> Result<Value> {
            case::assert_raises_base_handle(_interp, self_val.0, name.0, args.0, kwargs.0)
        }
    }

    class _AssertRaisesContext("_AssertRaisesBaseContext") {
        constants {
            "_base_type_str" => Value::string("an exception type or tuple of exception types"),
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            exc_type: PyValue,
            exc_value: PyValue,
            tb: PyValue,
        ) -> Result<Value> {
            case::assert_raises_exit(_interp, self_val.0, exc_type.0, exc_value.0, tb.0)
        }
    }

    class _AssertWarnsContext("_AssertRaisesBaseContext") {
        constants {
            "_base_type_str" => Value::string("a warning type or tuple of warning types"),
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::assert_warns_enter(_interp, self_val.0)
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            exc_type: PyValue,
            exc_value: PyValue,
            tb: PyValue,
        ) -> Result<Value> {
            case::assert_warns_exit(_interp, self_val.0, exc_type.0, exc_value.0, tb.0)
        }
    }

    class _OrderedChainMap {
        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::ordered_chain_map_iter(_interp, self_val.0)
        }
    }

    class TestCase {
        constants {
            "longMessage" => Value::bool_(true),
            "maxDiff" => Value::int(80 * 8),
            "_diffThreshold" => Value::int(1 << 16),
        }

        #[classmethod]
        fn __init_subclass__(args) -> Result<Value> {
            case::test_case_init_subclass(_interp, args)
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] methodName: OptValueRef<'_>,
        ) -> Result<Value> {
            case::test_case_init(
                _interp,
                self_val.0,
                opt_val(methodName, Value::string("runTest")),
            )
        }

        fn addTypeEqualityFunc(
            #[positional_only] self_val: PyValueRef<'_>,
            typeobj: PyValue,
            function: PyValue,
        ) -> Result<Value> {
            case::test_case_add_type_equality_func(_interp, self_val.0, typeobj.0, function.0)
        }

        fn addCleanup(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] function: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            case::test_case_add_cleanup(_interp, self_val.0, function.0, args, &kwargs)
        }

        fn enterContext(#[positional_only] self_val: PyValueRef<'_>, cm: PyValue) -> Result<Value> {
            case::test_case_enter_context(_interp, self_val.0, cm.0)
        }

        #[classmethod]
        fn addClassCleanup(
            #[positional_only] cls: PyValueRef<'_>,
            #[positional_only] function: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            case::test_case_add_class_cleanup(_interp, cls.0, function.0, args, &kwargs)
        }

        #[classmethod]
        fn enterClassContext(#[positional_only] cls: PyValueRef<'_>, cm: PyValue) -> Result<Value> {
            case::test_case_enter_class_context(_interp, cls.0, cm.0)
        }

        fn setUp(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn tearDown(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        #[classmethod]
        fn setUpClass(#[positional_only] _cls: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        #[classmethod]
        fn tearDownClass(#[positional_only] _cls: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn countTestCases(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::int(1))
        }

        fn defaultTestResult(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            case::test_case_default_test_result(_interp)
        }

        fn shortDescription(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::test_case_short_description(_interp, self_val.0)
        }

        fn id(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::test_case_id(_interp, self_val.0)
        }

        fn __eq__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            case::test_case_eq(_interp, self_val.0, other.0)
        }

        fn __hash__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::test_case_hash(_interp, self_val.0)
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::test_case_str(_interp, self_val.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::test_case_repr(_interp, self_val.0)
        }

        fn subTest(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
            #[varkwargs] params: IndexMap<String, Value>,
        ) -> Result<Value> {
            let m = match msg {
                OptionalArg::Provided(r) => Some(r.0.clone()),
                OptionalArg::Omitted => None,
            };
            case::test_case_subtest(_interp, self_val.0, m, &params)
        }

        fn _addExpectedFailure(
            #[positional_only] self_val: PyValueRef<'_>,
            result: PyValue,
            exc_info: PyValue,
        ) -> Result<Value> {
            case::test_case_add_expected_failure(_interp, self_val.0, result.0, exc_info.0)
        }

        fn _addUnexpectedSuccess(
            #[positional_only] self_val: PyValueRef<'_>,
            result: PyValue,
        ) -> Result<Value> {
            case::test_case_add_unexpected_success(_interp, self_val.0, result.0)
        }

        fn _addDuration(
            #[positional_only] self_val: PyValueRef<'_>,
            result: PyValue,
            elapsed: PyValue,
        ) -> Result<Value> {
            case::test_case_add_duration(_interp, self_val.0, result.0, elapsed.0)
        }

        fn _callSetUp(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            method(_interp, self_val.0, "setUp", &[])?;
            Ok(Value::none())
        }

        fn _callTestMethod(#[positional_only] _self: PyValueRef<'_>, method: PyValue) -> Result<Value> {
            case::test_case_call_test_method(_interp, method.0)
        }

        fn _callTearDown(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            method(_interp, self_val.0, "tearDown", &[])?;
            Ok(Value::none())
        }

        fn _callCleanup(
            #[positional_only] _self: PyValueRef<'_>,
            #[positional_only] function: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            case::test_case_call_cleanup(_interp, function.0, args, &kwargs)
        }

        fn run(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] result: OptValueRef<'_>,
        ) -> Result<Value> {
            case::test_case_run(_interp, self_val.0, opt_val(result, Value::none()))
        }

        fn doCleanups(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::test_case_do_cleanups(_interp, self_val.0)
        }

        #[classmethod]
        fn doClassCleanups(#[positional_only] cls: PyValueRef<'_>) -> Result<Value> {
            case::test_case_do_class_cleanups(_interp, cls.0)
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            support::method_expanded(_interp, self_val.0, "run", args, &kw)
        }

        fn debug(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::test_case_debug(_interp, self_val.0)
        }

        fn skipTest(#[positional_only] _self: PyValueRef<'_>, reason: PyValue) -> Result<Value> {
            let cls = with_state(|s| Value::py_class(Rc::clone(&s.skip_test_cls)))?;
            Err(support::raise_exc_cls(_interp, &cls, &[reason.0])?)
        }

        fn fail(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            Err(support::raise_failure(
                _interp,
                self_val.0,
                opt_val(msg, Value::none()),
            )?)
        }

        fn _formatMessage(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            standardMsg: PyValue,
        ) -> Result<Value> {
            case::test_case_format_message(_interp, self_val.0, msg.0, standardMsg.0)
        }

        fn _truncateMessage(
            #[positional_only] self_val: PyValueRef<'_>,
            message: PyValue,
            diff: PyValue,
        ) -> Result<Value> {
            case::test_case_truncate_message(_interp, self_val.0, message.0, diff.0)
        }

        fn _getAssertEqualityFunc(
            #[positional_only] self_val: PyValueRef<'_>,
            first: PyValue,
            second: PyValue,
        ) -> Result<Value> {
            case::test_case_get_assert_equality_func(_interp, self_val.0, first.0, second.0)
        }

        fn _baseAssertEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            first: PyValue,
            second: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            case::test_case_base_assert_equal(
                _interp,
                self_val.0,
                first.0,
                second.0,
                opt_val(msg, Value::none()),
            )
        }

        // ---- Assertions ----

        fn assertFalse(
            #[positional_only] self_val: PyValueRef<'_>,
            expr: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_false(_interp, self_val.0, expr.0, opt_val(msg, Value::none()))
        }

        fn assertTrue(
            #[positional_only] self_val: PyValueRef<'_>,
            expr: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_true(_interp, self_val.0, expr.0, opt_val(msg, Value::none()))
        }

        fn assertRaises(
            #[positional_only] self_val: PyValueRef<'_>,
            expected_exception: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            asserts::assert_raises(_interp, self_val.0, expected_exception.0, args, &kwargs)
        }

        fn assertRaisesRegex(
            #[positional_only] self_val: PyValueRef<'_>,
            expected_exception: PyValue,
            expected_regex: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            asserts::assert_raises_regex(
                _interp,
                self_val.0,
                expected_exception.0,
                expected_regex.0,
                args,
                &kwargs,
            )
        }

        fn assertWarns(
            #[positional_only] self_val: PyValueRef<'_>,
            expected_warning: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            asserts::assert_warns(_interp, self_val.0, expected_warning.0, args, &kwargs)
        }

        fn assertWarnsRegex(
            #[positional_only] self_val: PyValueRef<'_>,
            expected_warning: PyValue,
            expected_regex: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            asserts::assert_warns_regex(
                _interp,
                self_val.0,
                expected_warning.0,
                expected_regex.0,
                args,
                &kwargs,
            )
        }

        fn assertLogs(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] logger: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] level: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_logs(
                _interp,
                self_val.0,
                opt_val(logger, Value::none()),
                opt_val(level, Value::none()),
                false,
            )
        }

        fn assertNoLogs(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] logger: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] level: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_logs(
                _interp,
                self_val.0,
                opt_val(logger, Value::none()),
                opt_val(level, Value::none()),
                true,
            )
        }

        fn assertEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            first: PyValue,
            second: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_equal(
                _interp,
                self_val.0,
                first.0,
                second.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertNotEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            first: PyValue,
            second: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_not_equal(
                _interp,
                self_val.0,
                first.0,
                second.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertAlmostEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            first: PyValue,
            second: PyValue,
            #[default(OptionalArg::Omitted)] places: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] delta: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_almost_equal(
                _interp,
                self_val.0,
                first.0,
                second.0,
                opt_val(places, Value::none()),
                opt_val(msg, Value::none()),
                opt_val(delta, Value::none()),
            )
        }

        fn assertNotAlmostEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            first: PyValue,
            second: PyValue,
            #[default(OptionalArg::Omitted)] places: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] delta: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_not_almost_equal(
                _interp,
                self_val.0,
                first.0,
                second.0,
                opt_val(places, Value::none()),
                opt_val(msg, Value::none()),
                opt_val(delta, Value::none()),
            )
        }

        fn assertSequenceEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            seq1: PyValue,
            seq2: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] seq_type: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_sequence_equal(
                _interp,
                self_val.0,
                seq1.0,
                seq2.0,
                opt_val(msg, Value::none()),
                opt_val(seq_type, Value::none()),
            )
        }

        fn assertListEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            list1: PyValue,
            list2: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_list_equal(
                _interp,
                self_val.0,
                list1.0,
                list2.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertTupleEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            tuple1: PyValue,
            tuple2: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_tuple_equal(
                _interp,
                self_val.0,
                tuple1.0,
                tuple2.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertSetEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            set1: PyValue,
            set2: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_set_equal(
                _interp,
                self_val.0,
                set1.0,
                set2.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertIn(
            #[positional_only] self_val: PyValueRef<'_>,
            member: PyValue,
            container: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_in(
                _interp,
                self_val.0,
                member.0,
                container.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertNotIn(
            #[positional_only] self_val: PyValueRef<'_>,
            member: PyValue,
            container: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_not_in(
                _interp,
                self_val.0,
                member.0,
                container.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertIs(
            #[positional_only] self_val: PyValueRef<'_>,
            expr1: PyValue,
            expr2: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_is(
                _interp,
                self_val.0,
                expr1.0,
                expr2.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertIsNot(
            #[positional_only] self_val: PyValueRef<'_>,
            expr1: PyValue,
            expr2: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_is_not(
                _interp,
                self_val.0,
                expr1.0,
                expr2.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertDictEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            d1: PyValue,
            d2: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_dict_equal(
                _interp,
                self_val.0,
                d1.0,
                d2.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertCountEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            first: PyValue,
            second: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_count_equal(
                _interp,
                self_val.0,
                first.0,
                second.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertMultiLineEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            first: PyValue,
            second: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_multiline_equal(
                _interp,
                self_val.0,
                first.0,
                second.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertLess(
            #[positional_only] self_val: PyValueRef<'_>,
            a: PyValue,
            b: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_less(_interp, self_val.0, a.0, b.0, opt_val(msg, Value::none()))
        }

        fn assertLessEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            a: PyValue,
            b: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_less_equal(_interp, self_val.0, a.0, b.0, opt_val(msg, Value::none()))
        }

        fn assertGreater(
            #[positional_only] self_val: PyValueRef<'_>,
            a: PyValue,
            b: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_greater(_interp, self_val.0, a.0, b.0, opt_val(msg, Value::none()))
        }

        fn assertGreaterEqual(
            #[positional_only] self_val: PyValueRef<'_>,
            a: PyValue,
            b: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_greater_equal(
                _interp,
                self_val.0,
                a.0,
                b.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertIsNone(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_is_none(_interp, self_val.0, obj.0, opt_val(msg, Value::none()))
        }

        fn assertIsNotNone(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_is_not_none(_interp, self_val.0, obj.0, opt_val(msg, Value::none()))
        }

        fn assertIsInstance(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            cls: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_is_instance(
                _interp,
                self_val.0,
                obj.0,
                cls.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertNotIsInstance(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            cls: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_not_is_instance(
                _interp,
                self_val.0,
                obj.0,
                cls.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertRegex(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyValue,
            expected_regex: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_regex(
                _interp,
                self_val.0,
                text.0,
                expected_regex.0,
                opt_val(msg, Value::none()),
            )
        }

        fn assertNotRegex(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyValue,
            unexpected_regex: PyValue,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            asserts::assert_not_regex(
                _interp,
                self_val.0,
                text.0,
                unexpected_regex.0,
                opt_val(msg, Value::none()),
            )
        }
    }

    class FunctionTestCase("TestCase") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            testFunc: PyValue,
            #[default(OptionalArg::Omitted)] setUp: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] tearDown: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] description: OptValueRef<'_>,
        ) -> Result<Value> {
            case::function_test_case_init(
                _interp,
                self_val.0,
                testFunc.0,
                opt_val(setUp, Value::none()),
                opt_val(tearDown, Value::none()),
                opt_val(description, Value::none()),
            )
        }

        fn setUp(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::function_test_case_setup(_interp, self_val.0)
        }

        fn tearDown(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::function_test_case_teardown(_interp, self_val.0)
        }

        fn runTest(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::function_test_case_run_test(_interp, self_val.0)
        }

        fn id(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::function_test_case_id(_interp, self_val.0)
        }

        fn __eq__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            case::function_test_case_eq(_interp, self_val.0, other.0)
        }

        fn __hash__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::function_test_case_hash(_interp, self_val.0)
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::function_test_case_str(_interp, self_val.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::function_test_case_repr(_interp, self_val.0)
        }

        fn shortDescription(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::function_test_case_short_description(_interp, self_val.0)
        }
    }

    class _SubTestContext {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            test_case: PyValue,
            msg: PyValue,
            params: PyValue,
        ) -> Result<Value> {
            case::subtest_ctx_init(_interp, self_val.0, test_case.0, msg.0, params.0)
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::subtest_ctx_enter(_interp, self_val.0)
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            exc_type: PyValue,
            exc_val: PyValue,
            exc_tb: PyValue,
        ) -> Result<Value> {
            case::subtest_ctx_exit(_interp, self_val.0, exc_type.0, exc_val.0, exc_tb.0)
        }
    }

    class _SubTest("TestCase") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            test_case: PyValue,
            message: PyValue,
            params: PyValue,
        ) -> Result<Value> {
            case::subtest_init(_interp, self_val.0, test_case.0, message.0, params.0)
        }

        fn runTest(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Err(crate::error::PyError::named(
                "NotImplementedError",
                "subtests cannot be run directly".to_string(),
            ))
        }

        fn _subDescription(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::subtest_sub_description(_interp, self_val.0)
        }

        fn id(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::subtest_id(_interp, self_val.0)
        }

        fn shortDescription(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::subtest_short_description(_interp, self_val.0)
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            case::subtest_str(_interp, self_val.0)
        }
    }

    // -----------------------------------------------------------------------
    // unittest.async_case
    // -----------------------------------------------------------------------

    class IsolatedAsyncioTestCase("TestCase") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] methodName: OptValueRef<'_>,
        ) -> Result<Value> {
            async_case::isolated_init(
                _interp,
                self_val.0,
                opt_val(methodName, Value::string("runTest")),
            )
        }

        fn asyncSetUp(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            async_case::async_setup()
        }

        fn asyncTearDown(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            async_case::async_teardown()
        }

        fn addAsyncCleanup(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] func: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            async_case::add_async_cleanup(_interp, self_val.0, func.0, args, &kwargs)
        }

        fn enterAsyncContext(#[positional_only] self_val: PyValueRef<'_>, cm: PyValue) -> Result<Value> {
            async_case::enter_async_context(self_val.0.clone(), cm.0)
        }

        fn _callSetUp(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            async_case::call_setup(_interp, self_val.0)
        }

        fn _callTestMethod(#[positional_only] self_val: PyValueRef<'_>, method: PyValue) -> Result<Value> {
            async_case::call_test_method(_interp, self_val.0, method.0)
        }

        fn _callTearDown(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            async_case::call_teardown(_interp, self_val.0)
        }

        fn _callCleanup(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] function: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            async_case::call_cleanup(_interp, self_val.0, function.0, args, &kwargs)
        }

        fn _callAsync(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] func: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            async_case::call_async(_interp, self_val.0, func.0, args, &kwargs)
        }

        fn _callMaybeAsync(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] func: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            async_case::call_maybe_async(_interp, self_val.0, func.0, args, &kwargs)
        }

        fn _setupAsyncioRunner(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            async_case::setup_asyncio_runner(_interp, self_val.0)
        }

        fn _tearDownAsyncioRunner(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            async_case::teardown_asyncio_runner(_interp, self_val.0)
        }

        fn run(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] result: OptValueRef<'_>,
        ) -> Result<Value> {
            async_case::isolated_run(_interp, self_val.0, opt_val(result, Value::none()))
        }

        fn debug(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            async_case::isolated_debug(_interp, self_val.0)
        }

        fn __del__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            async_case::isolated_del(_interp, self_val.0)
        }
    }

    // -----------------------------------------------------------------------
    // unittest.suite
    // -----------------------------------------------------------------------

    class BaseTestSuite {
        constants {
            "_cleanup" => Value::bool_(true),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] tests: OptValueRef<'_>,
        ) -> Result<Value> {
            suite::base_suite_init(_interp, self_val.0, opt_val(tests, Value::tuple(Vec::new())))
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            suite::base_suite_repr(_interp, self_val.0)
        }

        fn __eq__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            suite::base_suite_eq(_interp, self_val.0, other.0)
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            suite::base_suite_iter(_interp, self_val.0)
        }

        fn countTestCases(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            suite::base_suite_count_test_cases(_interp, self_val.0)
        }

        fn addTest(#[positional_only] self_val: PyValueRef<'_>, test: PyValue) -> Result<Value> {
            suite::base_suite_add_test(_interp, self_val.0, test.0)
        }

        fn addTests(#[positional_only] self_val: PyValueRef<'_>, tests: PyValue) -> Result<Value> {
            suite::base_suite_add_tests(_interp, self_val.0, tests.0)
        }

        fn run(#[positional_only] self_val: PyValueRef<'_>, result: PyValue) -> Result<Value> {
            suite::base_suite_run(_interp, self_val.0, result.0)
        }

        fn _removeTestAtIndex(#[positional_only] self_val: PyValueRef<'_>, index: PyValue) -> Result<Value> {
            suite::base_suite_remove_test_at_index(_interp, self_val.0, index.0)
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwds: IndexMap<String, Value>,
        ) -> Result<Value> {
            let kw: Vec<(String, Value)> = kwds.into_iter().collect();
            support::method_expanded(_interp, self_val.0, "run", args, &kw)
        }

        fn debug(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            suite::base_suite_debug(_interp, self_val.0)
        }
    }

    class TestSuite("BaseTestSuite") {
        fn run(
            #[positional_only] self_val: PyValueRef<'_>,
            result: PyValue,
            #[default(false.into())] debug: PyBool,
        ) -> Result<Value> {
            suite::test_suite_run(_interp, self_val.0, result.0, debug.0)
        }

        fn debug(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            suite::test_suite_debug(_interp, self_val.0)
        }

        fn _handleClassSetUp(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            result: PyValue,
        ) -> Result<Value> {
            suite::test_suite_handle_class_setup(_interp, self_val.0, test.0, result.0)
        }

        fn _get_previous_module(#[positional_only] _self: PyValueRef<'_>, result: PyValue) -> Result<Value> {
            suite::test_suite_get_previous_module(_interp, &result.0)
        }

        fn _handleModuleFixture(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            result: PyValue,
        ) -> Result<Value> {
            suite::test_suite_handle_module_fixture(_interp, self_val.0, test.0, result.0)
        }

        fn _createClassOrModuleLevelException(
            #[positional_only] self_val: PyValueRef<'_>,
            result: PyValue,
            exc: PyValue,
            method_name: PyValue,
            parent: PyValue,
            #[default(OptionalArg::Omitted)] info: OptValueRef<'_>,
        ) -> Result<Value> {
            suite::test_suite_create_class_or_module_exc(
                _interp,
                self_val.0,
                result.0,
                exc.0,
                method_name.0,
                parent.0,
                opt_val(info, Value::none()),
            )
        }

        fn _addClassOrModuleLevelException(
            #[positional_only] _self: PyValueRef<'_>,
            result: PyValue,
            exception: PyValue,
            errorName: PyValue,
            #[default(OptionalArg::Omitted)] info: OptValueRef<'_>,
        ) -> Result<Value> {
            suite::test_suite_add_class_or_module_exc(
                _interp,
                result.0,
                exception.0,
                errorName.0,
                opt_val(info, Value::none()),
            )
        }

        fn _handleModuleTearDown(
            #[positional_only] self_val: PyValueRef<'_>,
            result: PyValue,
        ) -> Result<Value> {
            suite::test_suite_handle_module_teardown(_interp, self_val.0, result.0)
        }

        fn _tearDownPreviousClass(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            result: PyValue,
        ) -> Result<Value> {
            suite::test_suite_teardown_previous_class(_interp, self_val.0, test.0, result.0)
        }
    }

    class _ErrorHolder {
        constants {
            "failureException" => Value::none(),
        }

        fn __init__(#[positional_only] self_val: PyValueRef<'_>, description: PyValue) -> Result<Value> {
            suite::error_holder_init(_interp, self_val.0, description.0)
        }

        fn id(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "description")
        }

        fn shortDescription(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            suite::error_holder_repr(_interp, self_val.0)
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            method(_interp, self_val.0, "id", &[])
        }

        fn run(#[positional_only] _self: PyValueRef<'_>, _result: PyValue) -> Result<Value> {
            Ok(Value::none())
        }

        fn __call__(#[positional_only] self_val: PyValueRef<'_>, result: PyValue) -> Result<Value> {
            method(_interp, self_val.0, "run", &[result.0])
        }

        fn countTestCases(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::int(0))
        }
    }

    class _DebugResult {
        constants {
            "_previousTestClass" => Value::none(),
            "_moduleSetUpFailed" => Value::bool_(false),
            "shouldStop" => Value::bool_(false),
        }
    }

    // -----------------------------------------------------------------------
    // unittest.loader
    // -----------------------------------------------------------------------

    fn _skipped_test_noop(_self: PyValue) -> Result<Value> {
        Ok(Value::none())
    }

    class _FailedTestMethod {
        fn __call__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            loader::failed_test_method_call(_interp, self_val.0)
        }
    }

    class _FailedTest("TestCase") {
        constants {
            "_testMethodName" => Value::none(),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            method_name: PyValue,
            exception: PyValue,
        ) -> Result<Value> {
            loader::failed_test_init(_interp, self_val.0, method_name.0, exception.0)
        }

        fn __getattr__(#[positional_only] self_val: PyValueRef<'_>, name: PyValue) -> Result<Value> {
            loader::failed_test_getattr(_interp, self_val.0, name.0)
        }
    }

    class TestLoader {
        constants {
            "testMethodPrefix" => Value::string("test"),
            "testNamePatterns" => Value::none(),
            "_top_level_dir" => Value::none(),
        }

        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            loader::test_loader_init(_interp, self_val.0)
        }

        fn loadTestsFromTestCase(
            #[positional_only] self_val: PyValueRef<'_>,
            testCaseClass: PyValue,
        ) -> Result<Value> {
            loader::test_loader_load_from_test_case(_interp, self_val.0, testCaseClass.0)
        }

        fn loadTestsFromModule(
            #[positional_only] self_val: PyValueRef<'_>,
            module: PyValue,
            #[keyword_only] #[default(OptionalArg::Omitted)] pattern: OptValueRef<'_>,
        ) -> Result<Value> {
            loader::test_loader_load_from_module(
                _interp,
                self_val.0,
                module.0,
                opt_val(pattern, Value::none()),
            )
        }

        fn loadTestsFromName(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            #[default(OptionalArg::Omitted)] module: OptValueRef<'_>,
        ) -> Result<Value> {
            loader::test_loader_load_from_name(
                _interp,
                self_val.0,
                name.0,
                opt_val(module, Value::none()),
            )
        }

        fn loadTestsFromNames(
            #[positional_only] self_val: PyValueRef<'_>,
            names: PyValue,
            #[default(OptionalArg::Omitted)] module: OptValueRef<'_>,
        ) -> Result<Value> {
            loader::test_loader_load_from_names(
                _interp,
                self_val.0,
                names.0,
                opt_val(module, Value::none()),
            )
        }

        fn getTestCaseNames(
            #[positional_only] self_val: PyValueRef<'_>,
            testCaseClass: PyValue,
        ) -> Result<Value> {
            loader::test_loader_get_test_case_names(_interp, self_val.0, testCaseClass.0)
        }

        fn discover(
            #[positional_only] self_val: PyValueRef<'_>,
            start_dir: PyValue,
            #[default(OptionalArg::Omitted)] pattern: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] top_level_dir: OptValueRef<'_>,
        ) -> Result<Value> {
            loader::test_loader_discover(
                _interp,
                self_val.0,
                start_dir.0,
                opt_val(pattern, Value::string("test*.py")),
                opt_val(top_level_dir, Value::none()),
            )
        }

        fn _get_directory_containing_module(
            #[positional_only] _self: PyValueRef<'_>,
            module_name: PyValue,
        ) -> Result<Value> {
            loader::test_loader_get_dir_containing_module(_interp, module_name.0)
        }

        fn _get_name_from_path(
            #[positional_only] self_val: PyValueRef<'_>,
            path: PyValue,
        ) -> Result<Value> {
            loader::test_loader_get_name_from_path(_interp, self_val.0, path.0)
        }

        fn _get_module_from_name(
            #[positional_only] _self: PyValueRef<'_>,
            name: PyValue,
        ) -> Result<Value> {
            loader::test_loader_get_module_from_name(_interp, name.0)
        }

        fn _match_path(
            #[positional_only] _self: PyValueRef<'_>,
            path: PyValue,
            _full_path: PyValue,
            pattern: PyValue,
        ) -> Result<Value> {
            loader::test_loader_match_path(_interp, path.0, pattern.0)
        }

        fn _find_tests(
            #[positional_only] self_val: PyValueRef<'_>,
            start_dir: PyValue,
            pattern: PyValue,
        ) -> Result<Value> {
            loader::test_loader_find_tests(_interp, self_val.0, start_dir.0, pattern.0)
        }

        fn _find_test_path(
            #[positional_only] self_val: PyValueRef<'_>,
            full_path: PyValue,
            pattern: PyValue,
        ) -> Result<Value> {
            loader::test_loader_find_test_path(_interp, self_val.0, full_path.0, pattern.0)
        }
    }

    fn getTestCaseNames(
        testCaseClass: PyValue,
        prefix: PyValue,
        #[default(OptionalArg::Omitted)] sortUsing: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] testNamePatterns: OptValueRef<'_>,
    ) -> Result<Value> {
        let su = opt_val(sortUsing, Value::builtin_function("unittest.three_way_cmp"));
        loader::get_test_case_names_fn(
            _interp,
            testCaseClass.0,
            prefix.0,
            su,
            opt_val(testNamePatterns, Value::none()),
        )
    }

    fn makeSuite(
        testCaseClass: PyValue,
        #[default(OptionalArg::Omitted)] prefix: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] sortUsing: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] suiteClass: OptValueRef<'_>,
    ) -> Result<Value> {
        let su = opt_val(sortUsing, Value::builtin_function("unittest.three_way_cmp"));
        let sc = match suiteClass {
            OptionalArg::Provided(r) => r.0.clone(),
            OptionalArg::Omitted => with_state(|s| Value::py_class(Rc::clone(&s.test_suite_cls)))?,
        };
        loader::make_suite_fn(
            _interp,
            testCaseClass.0,
            opt_val(prefix, Value::string("test")),
            su,
            sc,
        )
    }

    fn findTestCases(
        module: PyValue,
        #[default(OptionalArg::Omitted)] prefix: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] sortUsing: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] suiteClass: OptValueRef<'_>,
    ) -> Result<Value> {
        let su = opt_val(sortUsing, Value::builtin_function("unittest.three_way_cmp"));
        let sc = match suiteClass {
            OptionalArg::Provided(r) => r.0.clone(),
            OptionalArg::Omitted => with_state(|s| Value::py_class(Rc::clone(&s.test_suite_cls)))?,
        };
        loader::find_test_cases_fn(
            _interp,
            module.0,
            opt_val(prefix, Value::string("test")),
            su,
            sc,
        )
    }

    // -----------------------------------------------------------------------
    // unittest.runner
    // -----------------------------------------------------------------------

    class _WritelnDecorator {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, stream: PyValue) -> Result<Value> {
            runner::writeln_init(_interp, self_val.0, stream.0)
        }

        fn __getattr__(#[positional_only] self_val: PyValueRef<'_>, attr: PyValue) -> Result<Value> {
            runner::writeln_getattr(_interp, self_val.0, attr.0)
        }

        fn writeln(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] arg: OptValueRef<'_>,
        ) -> Result<Value> {
            runner::writeln_writeln(_interp, self_val.0, opt_val(arg, Value::none()))
        }
    }

    class TextTestResult("TestResult") {
        constants {
            "separator1" => Value::string("======================================================================"),
            "separator2" => Value::string("----------------------------------------------------------------------"),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            stream: PyValue,
            descriptions: PyValue,
            verbosity: PyValue,
            #[keyword_only] #[default(OptionalArg::Omitted)] durations: OptValueRef<'_>,
        ) -> Result<Value> {
            runner::text_result_init(
                _interp,
                self_val.0,
                stream.0,
                descriptions.0,
                verbosity.0,
                opt_val(durations, Value::none()),
            )
        }

        fn getDescription(#[positional_only] self_val: PyValueRef<'_>, test: PyValue) -> Result<Value> {
            runner::text_result_get_description(_interp, self_val.0, test.0)
        }

        fn startTest(#[positional_only] self_val: PyValueRef<'_>, test: PyValue) -> Result<Value> {
            runner::text_result_start_test(_interp, self_val.0, test.0)
        }

        fn _write_status(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            status: PyValue,
        ) -> Result<Value> {
            runner::text_result_write_status(_interp, self_val.0, test.0, status.0)
        }

        fn addSubTest(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            subtest: PyValue,
            err: PyValue,
        ) -> Result<Value> {
            runner::text_result_add_subtest(_interp, self_val.0, test.0, subtest.0, err.0)
        }

        fn addSuccess(#[positional_only] self_val: PyValueRef<'_>, test: PyValue) -> Result<Value> {
            runner::text_result_add_success(_interp, self_val.0, test.0)
        }

        fn addError(#[positional_only] self_val: PyValueRef<'_>, test: PyValue, err: PyValue) -> Result<Value> {
            runner::text_result_add_error(_interp, self_val.0, test.0, err.0)
        }

        fn addFailure(#[positional_only] self_val: PyValueRef<'_>, test: PyValue, err: PyValue) -> Result<Value> {
            runner::text_result_add_failure(_interp, self_val.0, test.0, err.0)
        }

        fn addSkip(#[positional_only] self_val: PyValueRef<'_>, test: PyValue, reason: PyValue) -> Result<Value> {
            runner::text_result_add_skip(_interp, self_val.0, test.0, reason.0)
        }

        fn addExpectedFailure(
            #[positional_only] self_val: PyValueRef<'_>,
            test: PyValue,
            err: PyValue,
        ) -> Result<Value> {
            runner::text_result_add_expected_failure(_interp, self_val.0, test.0, err.0)
        }

        fn addUnexpectedSuccess(#[positional_only] self_val: PyValueRef<'_>, test: PyValue) -> Result<Value> {
            runner::text_result_add_unexpected_success(_interp, self_val.0, test.0)
        }

        fn printErrors(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            runner::text_result_print_errors(_interp, self_val.0)
        }

        fn printErrorList(
            #[positional_only] self_val: PyValueRef<'_>,
            flavour: PyValue,
            errors: PyValue,
        ) -> Result<Value> {
            runner::text_result_print_error_list(_interp, self_val.0, flavour.0, errors.0)
        }
    }

    class TextTestRunner {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] stream: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] descriptions: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] verbosity: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] failfast: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] buffer: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] resultclass: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] warnings: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] tb_locals: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] durations: OptValueRef<'_>,
        ) -> Result<Value> {
            runner::text_runner_init(
                _interp,
                self_val.0,
                opt_val(stream, Value::none()),
                opt_val(descriptions, Value::bool_(true)),
                opt_val(verbosity, Value::int(1)),
                opt_val(failfast, Value::bool_(false)),
                opt_val(buffer, Value::bool_(false)),
                opt_val(resultclass, Value::none()),
                opt_val(warnings, Value::none()),
                opt_val(tb_locals, Value::bool_(false)),
                opt_val(durations, Value::none()),
            )
        }

        fn _makeResult(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            runner::text_runner_make_result(_interp, self_val.0)
        }

        fn _printDurations(#[positional_only] self_val: PyValueRef<'_>, result: PyValue) -> Result<Value> {
            runner::text_runner_print_durations(_interp, self_val.0, result.0)
        }

        fn run(#[positional_only] self_val: PyValueRef<'_>, test: PyValue) -> Result<Value> {
            runner::text_runner_run(_interp, self_val.0, test.0)
        }
    }

    // -----------------------------------------------------------------------
    // unittest.main
    // -----------------------------------------------------------------------

    fn _convert_name(name: PyValue) -> Result<Value> {
        main::convert_name(_interp, name.0)
    }

    fn _convert_names(names: PyValue) -> Result<Value> {
        main::convert_names(_interp, names.0)
    }

    fn _convert_select_pattern(pattern: PyValue) -> Result<Value> {
        main::convert_select_pattern(_interp, pattern.0)
    }

    class TestProgram {
        constants {
            "module" => Value::none(),
            "verbosity" => Value::int(1),
            "failfast" => Value::none(),
            "catchbreak" => Value::none(),
            "buffer" => Value::none(),
            "progName" => Value::none(),
            "warnings" => Value::none(),
            "testNamePatterns" => Value::none(),
            "_discovery_parser" => Value::none(),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] module: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] defaultTest: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] argv: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] testRunner: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] testLoader: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] exit: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] verbosity: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] failfast: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] catchbreak: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] buffer: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] warnings: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] tb_locals: OptValueRef<'_>,
            #[keyword_only] #[default(OptionalArg::Omitted)] durations: OptValueRef<'_>,
        ) -> Result<Value> {
            let tl = match testLoader {
                OptionalArg::Provided(r) => Some(r.0.clone()),
                OptionalArg::Omitted => None,
            };
            main::test_program_init(
                _interp,
                self_val.0,
                opt_val(module, Value::string("__main__")),
                opt_val(defaultTest, Value::none()),
                opt_val(argv, Value::none()),
                opt_val(testRunner, Value::none()),
                tl,
                opt_val(exit, Value::bool_(true)),
                opt_val(verbosity, Value::int(1)),
                opt_val(failfast, Value::none()),
                opt_val(catchbreak, Value::none()),
                opt_val(buffer, Value::none()),
                opt_val(warnings, Value::none()),
                opt_val(tb_locals, Value::bool_(false)),
                opt_val(durations, Value::none()),
            )
        }

        fn usageExit(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] msg: OptValueRef<'_>,
        ) -> Result<Value> {
            main::test_program_usage_exit(_interp, self_val.0, opt_val(msg, Value::none()))
        }

        fn _print_help(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            main::test_program_print_help(_interp, self_val.0)
        }

        fn _initArgParsers(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            main::test_program_init_arg_parsers(_interp, self_val.0)
        }

        fn _getParentArgParser(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            main::test_program_get_parent_arg_parser(_interp, self_val.0)
        }

        fn _getMainArgParser(#[positional_only] self_val: PyValueRef<'_>, parent: PyValue) -> Result<Value> {
            main::test_program_get_main_arg_parser(_interp, self_val.0, parent.0)
        }

        fn _getDiscoveryArgParser(#[positional_only] self_val: PyValueRef<'_>, parent: PyValue) -> Result<Value> {
            main::test_program_get_discovery_arg_parser(_interp, self_val.0, parent.0)
        }

        fn parseArgs(#[positional_only] self_val: PyValueRef<'_>, argv: PyValue) -> Result<Value> {
            main::test_program_parse_args(_interp, self_val.0, argv.0)
        }

        fn createTests(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(false.into())] from_discovery: PyBool,
            #[default(OptionalArg::Omitted)] Loader: OptValueRef<'_>,
        ) -> Result<Value> {
            main::test_program_create_tests(
                _interp,
                self_val.0,
                from_discovery.0,
                opt_val(Loader, Value::none()),
            )
        }

        fn _do_discovery(
            #[positional_only] self_val: PyValueRef<'_>,
            argv: PyValue,
            #[default(OptionalArg::Omitted)] Loader: OptValueRef<'_>,
        ) -> Result<Value> {
            main::test_program_do_discovery(
                _interp,
                self_val.0,
                argv.0,
                opt_val(Loader, Value::none()),
            )
        }

        fn runTests(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            main::test_program_run_tests(_interp, self_val.0)
        }
    }
}
