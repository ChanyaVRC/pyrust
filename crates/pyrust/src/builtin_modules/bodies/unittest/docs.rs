//! Docstrings for the native Rust `unittest` package, its classes, and callables.

pub(super) const MODULE_DOC: &str = "\
Python unit testing framework, based on Erich Gamma's JUnit and Kent Beck's
Smalltalk testing framework (used with permission).

This module contains the core framework classes that form the basis of
specific test cases and suites (TestCase, TestSuite etc.), and also a
text-based utility class for running the tests and reporting the results
 (TextTestRunner).
";

// Class docstrings
pub(super) const SKIP_TEST_DOC: &str = "Raise this exception in a test to skip it.";
pub(super) const SHOULD_STOP_DOC: &str = "The test should stop.";
pub(super) const UNEXPECTED_SUCCESS_DOC: &str = "The test was supposed to fail, but it didn't!";
pub(super) const TEST_RESULT_DOC: &str = "Holder for test result information.";
pub(super) const TEST_CASE_DOC: &str = "A class whose instances are single test cases.";
pub(super) const FUNCTION_TEST_CASE_DOC: &str = "A test case that wraps a test function.";
pub(super) const BASE_TEST_SUITE_DOC: &str =
    "A simple test suite that doesn't provide class or module shared fixtures.";
pub(super) const TEST_SUITE_DOC: &str =
    "A test suite is a composite test consisting of a number of TestCases.";
pub(super) const TEST_LOADER_DOC: &str =
    "Responsible for loading tests and returning them wrapped in a TestSuite.";
pub(super) const WRITELN_DECORATOR_DOC: &str =
    "Used to decorate file-like objects with a handy 'writeln' method";
pub(super) const TEXT_TEST_RESULT_DOC: &str =
    "A test result class that can print formatted text results to a stream.";
pub(super) const TEXT_TEST_RUNNER_DOC: &str =
    "A test runner class that displays results in textual form.";
pub(super) const TEST_PROGRAM_DOC: &str = "A command-line program that runs a set of tests; this is primarily\n       for making test modules conveniently executable.\n    ";
pub(super) const ASSERT_RAISES_CONTEXT_DOC: &str =
    "A context manager used to implement TestCase.assertRaises* methods.";
pub(super) const ASSERT_WARNS_CONTEXT_DOC: &str =
    "A context manager used to implement TestCase.assertWarns* methods.";
pub(super) const ASSERT_LOGS_CONTEXT_DOC: &str =
    "A context manager for assertLogs() and assertNoLogs()";
pub(super) const CAPTURING_HANDLER_DOC: &str =
    "A logging handler capturing all (raw and formatted) logging output.";

/// Return the CPython-compatible docstring for a native `unittest` callable.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("unittest.")?;
    let doc = match name {
        // util
        "sorted_list_difference" => {
            "Finds elements in only one or the other of two, sorted input lists."
        }
        "unorderable_list_difference" => {
            "Same behavior as sorted_list_difference for lists of unorderable items."
        }
        "three_way_cmp" => "Return -1 if x < y, 0 if x == y and 1 if x > y",
        "_count_diff_all_purpose" => {
            "Returns list of (cnt_act, cnt_exp, elem) triples where counts differ."
        }
        "_count_diff_hashable" => {
            "Returns list of (cnt_act, cnt_exp, elem) triples where counts differ."
        }
        // case module functions
        "addModuleCleanup" => {
            "Same as addCleanup, except the cleanup items are called even if\n    setUpModule fails (unlike tearDownModule)."
        }
        "enterModuleContext" => "Same as enterContext, but module-wide.",
        "doModuleCleanups" => "Execute all module cleanup functions.",
        "skip" => "Unconditionally skip a test.",
        "skipIf" => "Skip a test if the condition is true.",
        "skipUnless" => "Skip a test unless the condition is true.",
        // TestResult
        "TestResult.printErrors" => "Called by TestRunner after test run",
        "TestResult.startTest" => "Called when the given test is about to be run",
        "TestResult.startTestRun" => "Called once before any tests are executed.",
        "TestResult.stopTest" => "Called when the given test has been run",
        "TestResult.stopTestRun" => "Called once after all tests are executed.",
        "TestResult.addError" => "Called when an error has occurred.",
        "TestResult.addFailure" => "Called when a failure has occurred.",
        "TestResult.addSubTest" => "Called at the end of a subtest.",
        "TestResult.addSuccess" => "Called when a test has completed successfully",
        "TestResult.addSkip" => "Called when a test is skipped.",
        "TestResult.addExpectedFailure" => "Called when an expected failure/error occurred.",
        "TestResult.addUnexpectedSuccess" => {
            "Called when a test was expected to fail, but succeeded."
        }
        "TestResult.addDuration" => {
            "Called when a test finished to run, regardless of its outcome."
        }
        "TestResult.wasSuccessful" => "Tells whether or not this result was a success.",
        "TestResult.stop" => "Indicates that the tests should be aborted.",
        "TestResult._exc_info_to_string" => {
            "Converts a sys.exc_info()-style tuple of values into a string."
        }
        // TestCase
        "TestCase.addTypeEqualityFunc" => {
            "Add a type specific assertEqual style function to compare a type."
        }
        "TestCase.addCleanup" => {
            "Add a function, with arguments, to be called when the test is\n        completed. Functions added are called on a LIFO basis and are\n        called after tearDown on test failure or success."
        }
        "TestCase.enterContext" => {
            "Enters the supplied context manager and schedules __exit__ cleanup."
        }
        "TestCase.addClassCleanup" => "Same as addCleanup, except class-wide.",
        "TestCase.enterClassContext" => "Same as enterContext, but class-wide.",
        "TestCase.setUp" => "Hook method for setting up the test fixture before exercising it.",
        "TestCase.tearDown" => "Hook method for deconstructing the test fixture after testing it.",
        "TestCase.setUpClass" => {
            "Hook method for setting up class fixture before running tests in the class."
        }
        "TestCase.tearDownClass" => {
            "Hook method for deconstructing the class fixture after running all tests in the class."
        }
        "TestCase.shortDescription" => "Returns a one-line description of the test, or None.",
        "TestCase.subTest" => "Return a context manager that runs the enclosed block as a subtest.",
        "TestCase.doCleanups" => "Execute all cleanup functions.",
        "TestCase.doClassCleanups" => "Execute all class cleanup functions.",
        "TestCase.debug" => "Run the test without collecting errors in a TestResult",
        "TestCase.skipTest" => "Skip this test.",
        "TestCase.fail" => "Fail immediately, with the given message.",
        "TestCase.assertFalse" => "Check that the expression is false.",
        "TestCase.assertTrue" => "Check that the expression is true.",
        "TestCase.assertEqual" => {
            "Fail if the two objects are unequal as determined by the '=='\n           operator."
        }
        "TestCase.assertNotEqual" => {
            "Fail if the two objects are equal as determined by the '!='\n           operator."
        }
        "TestCase.assertAlmostEqual" => {
            "Fail if the two objects are unequal as determined by their\n           difference rounded to the given number of decimal places\n           (default 7) and comparing to zero, or by comparing that the\n           difference between the two objects is more than the given\n           delta."
        }
        "TestCase.assertNotAlmostEqual" => {
            "Fail if the two objects are equal as determined by their\n           difference rounded to the given number of decimal places\n           (default 7) and comparing to zero, or by comparing that the\n           difference between the two objects is less than the given delta."
        }
        "TestCase.assertRaises" => {
            "Fail unless an exception of class expected_exception is raised\n           by the callable when invoked with specified positional and\n           keyword arguments."
        }
        "TestCase.assertRaisesRegex" => {
            "Asserts that the message in a raised exception matches a regex."
        }
        "TestCase.assertWarns" => {
            "Fail unless a warning of class warnClass is triggered\n           by the callable when invoked with specified positional and\n           keyword arguments."
        }
        "TestCase.assertWarnsRegex" => {
            "Asserts that the message in a triggered warning matches a regexp."
        }
        "TestCase.assertLogs" => {
            "Fail unless a log message of level *level* or higher is emitted\n        on *logger_name* or its children."
        }
        "TestCase.assertNoLogs" => {
            "Fail unless no log messages of level *level* or higher are emitted\n        on *logger_name* or its children."
        }
        "TestCase.assertSequenceEqual" => {
            "An equality assertion for ordered sequences (like lists and tuples)."
        }
        "TestCase.assertListEqual" => "A list-specific equality assertion.",
        "TestCase.assertTupleEqual" => "A tuple-specific equality assertion.",
        "TestCase.assertSetEqual" => "A set-specific equality assertion.",
        "TestCase.assertCountEqual" => {
            "Asserts that two iterables have the same elements, the same number of\n        times, without regard to order."
        }
        "TestCase.assertMultiLineEqual" => "Assert that two multi-line strings are equal.",
        "TestCase.assertIn" => {
            "Just like self.assertTrue(a in b), but with a nicer default message."
        }
        "TestCase.assertNotIn" => {
            "Just like self.assertTrue(a not in b), but with a nicer default message."
        }
        "TestCase.assertIs" => {
            "Just like self.assertTrue(a is b), but with a nicer default message."
        }
        "TestCase.assertIsNot" => {
            "Just like self.assertTrue(a is not b), but with a nicer default message."
        }
        "TestCase.assertIsNone" => {
            "Same as self.assertTrue(obj is None), with a nicer default message."
        }
        "TestCase.assertIsNotNone" => "Included for symmetry with assertIsNone.",
        "TestCase.assertIsInstance" => {
            "Same as self.assertTrue(isinstance(obj, cls)), with a nicer\n        default message."
        }
        "TestCase.assertNotIsInstance" => "Included for symmetry with assertIsInstance.",
        "TestCase.assertGreater" => {
            "Just like self.assertTrue(a > b), but with a nicer default message."
        }
        "TestCase.assertGreaterEqual" => {
            "Just like self.assertTrue(a >= b), but with a nicer default message."
        }
        "TestCase.assertLess" => {
            "Just like self.assertTrue(a < b), but with a nicer default message."
        }
        "TestCase.assertLessEqual" => {
            "Just like self.assertTrue(a <= b), but with a nicer default message."
        }
        "TestCase.assertRegex" => "Fail the test unless the text matches the regular expression.",
        "TestCase.assertNotRegex" => "Fail the test if the text matches the regular expression.",
        // IsolatedAsyncioTestCase
        "IsolatedAsyncioTestCase.enterAsyncContext" => {
            "Enters the supplied asynchronous context manager."
        }
        // TestLoader
        "TestLoader.loadTestsFromTestCase" => {
            "Return a suite of all test cases contained in testCaseClass"
        }
        "TestLoader.loadTestsFromModule" => {
            "Return a suite of all test cases contained in the given module"
        }
        "TestLoader.loadTestsFromName" => {
            "Return a suite of all test cases given a string specifier."
        }
        "TestLoader.loadTestsFromNames" => {
            "Return a suite of all test cases found using the given sequence\n        of string specifiers."
        }
        "TestLoader.getTestCaseNames" => {
            "Return a sorted sequence of method names found within testCaseClass."
        }
        "TestLoader.discover" => {
            "Find and return all test modules from the specified start directory."
        }
        // TextTestRunner
        "TextTestRunner.run" => "Run the given test case or test suite.",
        _ => return Some(None),
    };
    Some(Some(doc))
}
