# Comprehensive CPython 3.12.3 parity tests for native Rust `unittest` (issue #3704).
import asyncio
import io
import logging
import os
import re
import sys
import tempfile
import types
import unittest
import unittest._log
import unittest.async_case
import unittest.case
import unittest.loader
import unittest.main
import unittest.mock
import unittest.result
import unittest.runner
import unittest.signals
import unittest.suite
import unittest.util
import warnings


def normalize_runner_output(text):
    text = re.sub(r"in \d+\.\d{3}s", "in X.XXXs", text)
    text = re.sub(r"\d+\.\d{3}s ", "X.XXXs ", text)
    return text


def capture_fail(fn):
    try:
        fn()
    except AssertionError as e:
        return str(e)
    return "<NO FAILURE>"


# ---------------------------------------------------------------------------
# 1. Submodule exports, __all__, __unittest__, docstrings
# ---------------------------------------------------------------------------
print("unittest __all__:", sorted(unittest.__all__))
print(
    "submodules __unittest:",
    getattr(unittest.case, "__unittest", False),
    getattr(unittest.suite, "__unittest", False),
    getattr(unittest.loader, "__unittest", False),
    getattr(unittest.result, "__unittest", False),
    getattr(unittest.runner, "__unittest", False),
    getattr(unittest.main, "__unittest", False),
    getattr(unittest.signals, "__unittest", False),
    getattr(unittest.async_case, "__unittest", False),
    getattr(unittest.util, "__unittest", False),
    getattr(unittest._log, "__unittest", False),
)
print(
    "docstrings non-empty:",
    bool(unittest.TestCase.__doc__),
    bool(unittest.TestSuite.__doc__),
    bool(unittest.TestLoader.__doc__),
    bool(unittest.TestResult.__doc__),
    bool(unittest.TextTestResult.__doc__),
    bool(unittest.TextTestRunner.__doc__),
    bool(unittest.FunctionTestCase.__doc__),
    bool(unittest.IsolatedAsyncioTestCase.__doc__),
    bool(unittest.TestCase.assertEqual.__doc__),
    bool(unittest.TestCase.assertLogs.__doc__),
    bool(unittest.TestCase.assertNoLogs.__doc__),
)
print(
    "util exports:",
    unittest.util.strclass(unittest.TestCase),
    unittest.util._shorten("hello world", 3, 4),
    unittest.util._common_shorten_repr("abc", "def"),
)
print(
    "count_diff_hashable:",
    unittest.util._count_diff_hashable([1, 1, 2], [1, 2, 2]),
)
print(
    "count_diff_all_purpose:",
    unittest.util._count_diff_all_purpose([{"a": 1}, {"a": 1}], [{"a": 1}]),
)

# ---------------------------------------------------------------------------
# 2. assertLogs & assertNoLogs
# ---------------------------------------------------------------------------
tc = unittest.TestCase()
logger_name = "pyrust_unittest_native_test_logger"
log = logging.getLogger(logger_name)
log.setLevel(logging.NOTSET)

# Basic assertLogs with logger name
with tc.assertLogs(logger_name, level="INFO") as cm:
    log.debug("ignored debug")
    log.info("hello %s", "world")
    log.warning("careful")
print("assertLogs records:", len(cm.records), [r.levelname for r in cm.records])
print("assertLogs output:", cm.output)

# assertLogs with Logger object and numeric level
with tc.assertLogs(log, level=logging.DEBUG) as cm_dbg:
    log.debug("dbg msg")
print("assertLogs debug:", cm_dbg.output)

# assertLogs with root logger (default logger=None)
with tc.assertLogs(level="WARNING") as cm_root:
    logging.getLogger().warning("root warn")
print("assertLogs root:", cm_root.output)

# assertLogs failure when nothing logged
def fail_assert_logs():
    with tc.assertLogs(logger_name, level="ERROR"):
        log.warning("not high enough")


print("assertLogs fail:", capture_fail(fail_assert_logs))

# assertLogs does not swallow exceptions inside with-block
try:
    with tc.assertLogs(logger_name, level="INFO"):
        raise KeyError("inner boom")
except KeyError as e:
    print("assertLogs propagates exc:", e.args[0])

# assertNoLogs passing
with tc.assertNoLogs(logger_name, level="WARNING"):
    log.info("info is fine under WARNING threshold")
print("assertNoLogs pass ok")

# assertNoLogs failing
def fail_assert_no_logs():
    with tc.assertNoLogs(logger_name, level="INFO"):
        log.info("unexpected info")


print("assertNoLogs fail:", capture_fail(fail_assert_no_logs))

# Verify logger level and handlers restored after assertLogs/assertNoLogs
orig_level = log.level
orig_handlers = list(log.handlers)
with tc.assertLogs(log, level="DEBUG"):
    log.debug("check restore")
print("logger restored:", log.level == orig_level, log.handlers == orig_handlers)


# ---------------------------------------------------------------------------
# 3. Extra assertion edge cases & diff formatting
# ---------------------------------------------------------------------------
# assertSequenceEqual with seq_type, non-sequence, length diffs
print("seq type fail:", capture_fail(lambda: tc.assertSequenceEqual([1, 2], (1, 2), seq_type=list)))
print("seq not list:", capture_fail(lambda: tc.assertListEqual((1, 2), [1, 2])))
print("seq not tuple:", capture_fail(lambda: tc.assertTupleEqual([1, 2], (1, 2))))
print("dict not dict:", capture_fail(lambda: tc.assertDictEqual([("a", 1)], {"a": 1})))
print("set not set:", capture_fail(lambda: tc.assertSetEqual([1, 2], {1, 2})))
print("multiline not str:", capture_fail(lambda: tc.assertMultiLineEqual(b"a", "a")))

# assertAlmostEqual / assertNotAlmostEqual edge cases
tc.assertAlmostEqual(1.0, 1.0)
tc.assertAlmostEqual(float("inf"), float("inf"))
print("almost nan:", capture_fail(lambda: tc.assertAlmostEqual(float("nan"), float("nan"))))
print("notalmost equal:", capture_fail(lambda: tc.assertNotAlmostEqual(1.0, 1.0)))
print("almost complex:", capture_fail(lambda: tc.assertAlmostEqual(1 + 2j, 1 + 3j, places=2)))

# assertEqual dispatching via _type_equality_funcs
print("eq list diff:", "Lists differ:" in capture_fail(lambda: tc.assertEqual([1, 2], [1, 3])))
print("eq tuple diff:", "Tuples differ:" in capture_fail(lambda: tc.assertEqual((1, 2), (1, 3))))
print("eq dict diff:", "- {'a': 1}" in capture_fail(lambda: tc.assertEqual({"a": 1}, {"a": 2})))
print("eq set diff:", "Items in the first set" in capture_fail(lambda: tc.assertEqual({1}, {2})))
print("eq str multiline diff:", "- a\n+ b" in capture_fail(lambda: tc.assertEqual("a\n", "b\n")))

# assertRaisesRegex / assertWarnsRegex with compiled pattern and callable form
tc.assertRaisesRegex(ValueError, re.compile(r"num=\d+"), lambda: (_ for _ in ()).throw(ValueError("num=7")))
tc.assertWarnsRegex(UserWarning, re.compile(r"W\d+"), lambda: warnings.warn("code W42", UserWarning))
print("compiled regex raises/warns ok")


# ---------------------------------------------------------------------------
# 4. Python subclassing & self.<method> dispatch
# ---------------------------------------------------------------------------
dispatch_log = []


class CustomTestCase(unittest.TestCase):
    def _formatMessage(self, msg, standardMsg):
        dispatch_log.append("_formatMessage")
        return f"[CUSTOM] {standardMsg}" + (f" :: {msg}" if msg else "")

    def fail(self, msg=None):
        dispatch_log.append("fail")
        super().fail(msg)

    def defaultTestResult(self):
        dispatch_log.append("defaultTestResult")
        return super().defaultTestResult()

    def shortDescription(self):
        dispatch_log.append("shortDescription")
        return "custom-short-desc"

    def test_ok(self):
        self.assertEqual(1, 1)

    def test_fail(self):
        self.assertEqual(1, 2, "oops")


res_custom_tc = CustomTestCase("test_fail").run()
print(
    "CustomTestCase dispatch:",
    dispatch_log,
    len(res_custom_tc.failures),
    "[CUSTOM] 1 != 2 :: oops" in res_custom_tc.failures[0][1],
)
print("CustomTestCase shortDescription:", CustomTestCase("test_ok").shortDescription())


class CustomResult(unittest.TestResult):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.events = []

    def startTestRun(self):
        self.events.append("startTestRun")
        super().startTestRun()

    def stopTestRun(self):
        self.events.append("stopTestRun")
        super().stopTestRun()

    def startTest(self, test):
        self.events.append(f"start:{test._testMethodName}")
        super().startTest(test)

    def addSuccess(self, test):
        self.events.append(f"ok:{test._testMethodName}")
        super().addSuccess(test)

    @unittest.result.failfast
    def addCustomFail(self, test):
        self.events.append(f"customfail:{test._testMethodName}")

    def stopTest(self, test):
        self.events.append(f"stop:{test._testMethodName}")
        super().stopTest(test)


class CustomRunner(unittest.TextTestRunner):
    def _makeResult(self):
        r = CustomResult()
        r.failfast = self.failfast
        return r


class SimplePair(unittest.TestCase):
    def test_a(self):
        self.assertTrue(True)

    def test_b(self):
        self.assertTrue(True)


buf_cr = io.StringIO()
cr_res = CustomRunner(stream=buf_cr, verbosity=0).run(
    unittest.defaultTestLoader.loadTestsFromTestCase(SimplePair)
)
print("CustomRunner/Result events:", cr_res.events, cr_res.wasSuccessful())

# Verify @unittest.result.failfast descriptor works on custom method
cr_ff = CustomResult()
cr_ff.failfast = True
cr_ff.addCustomFail(SimplePair("test_a"))
print("failfast decorator on custom method:", cr_ff.shouldStop, cr_ff.events)


# Custom TestLoader subclass overriding getTestCaseNames and suiteClass
class ReverseLoader(unittest.TestLoader):
    def getTestCaseNames(self, testCaseClass):
        names = super().getTestCaseNames(testCaseClass)
        return list(reversed(names))


rev_suite = ReverseLoader().loadTestsFromTestCase(SimplePair)
print("ReverseLoader order:", [t._testMethodName for t in rev_suite])

# sortTestMethodsUsing = None preserves class definition/dir order without sorting
unsorted_loader = unittest.TestLoader()
unsorted_loader.sortTestMethodsUsing = None
print("sortTestMethodsUsing=None count:", len(unsorted_loader.getTestCaseNames(SimplePair)))

# Custom comparator for sortTestMethodsUsing
rev_cmp_loader = unittest.TestLoader()
rev_cmp_loader.sortTestMethodsUsing = lambda a, b: (a < b) - (a > b)
print("custom sortTestMethodsUsing:", rev_cmp_loader.getTestCaseNames(SimplePair))

# Module-level legacy helpers: getTestCaseNames, makeSuite, findTestCases
with warnings.catch_warnings():
    warnings.simplefilter("ignore", DeprecationWarning)
    print("module getTestCaseNames:", unittest.getTestCaseNames(SimplePair, "test"))
    ms = unittest.makeSuite(SimplePair)
    print("module makeSuite:", ms.countTestCases())
    m_find = types.ModuleType("_find_cases_mod")
    m_find.SimplePair = SimplePair
    ft = unittest.findTestCases(m_find)
    print("module findTestCases:", ft.countTestCases())


# ---------------------------------------------------------------------------
# 5. BaseTestSuite, TestSuite equality/iter/debug, FunctionTestCase equality
# ---------------------------------------------------------------------------
b1 = unittest.BaseTestSuite([SimplePair("test_a")])
b2 = unittest.BaseTestSuite([SimplePair("test_a")])
b3 = unittest.BaseTestSuite([SimplePair("test_b")])
print("BaseTestSuite eq:", b1 == b2, b1 == b3, b1.countTestCases(), list(t._testMethodName for t in b1))

s1 = unittest.TestSuite([SimplePair("test_a"), SimplePair("test_b")])
s2 = unittest.TestSuite([SimplePair("test_a"), SimplePair("test_b")])
print("TestSuite eq:", s1 == s2, s1 == b1, s1.countTestCases())

def fn_one():
    pass

def fn_two():
    pass

ftc1 = unittest.FunctionTestCase(fn_one, description="desc1")
ftc2 = unittest.FunctionTestCase(fn_one, description="desc1")
ftc3 = unittest.FunctionTestCase(fn_two, description="desc2")
print(
    "FunctionTestCase eq/hash/desc:",
    ftc1 == ftc2,
    ftc1 == ftc3,
    hash(ftc1) == hash(ftc2),
    ftc1.shortDescription(),
    ftc3.shortDescription(),
)


# ---------------------------------------------------------------------------
# 6. IsolatedAsyncioTestCase edge cases (skip, expectedFailure, errors, cleanup)
# ---------------------------------------------------------------------------
async_edge_events = []


class AsyncEdgeTest(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        async_edge_events.append(f"asyncSetUp:{self._testMethodName}")
        self.addAsyncCleanup(self._clean, self._testMethodName)

    async def _clean(self, name):
        async_edge_events.append(f"clean:{name}")

    async def asyncTearDown(self):
        async_edge_events.append(f"asyncTearDown:{self._testMethodName}")

    @unittest.skip("skip async method")
    async def test_1_skip(self):
        async_edge_events.append("should_not_run")

    @unittest.expectedFailure
    async def test_2_ef(self):
        await asyncio.sleep(0)
        self.assertEqual(1, 2)

    @unittest.expectedFailure
    async def test_3_us(self):
        await asyncio.sleep(0)
        self.assertEqual(1, 1)

    async def test_4_runtime_skip(self):
        await asyncio.sleep(0)
        self.skipTest("runtime async skip")

    async def test_5_subtest(self):
        for i in range(3):
            with self.subTest(i=i):
                await asyncio.sleep(0)
                self.assertNotEqual(i, 1)


res_ae = unittest.TestResult()
unittest.defaultTestLoader.loadTestsFromTestCase(AsyncEdgeTest).run(res_ae)
print("async edge events:", async_edge_events)
print(
    "async edge counts:",
    res_ae.testsRun,
    len(res_ae.skipped),
    [r for _, r in res_ae.skipped],
    len(res_ae.expectedFailures),
    len(res_ae.unexpectedSuccesses),
    len(res_ae.failures),
    res_ae.wasSuccessful(),
)


# ---------------------------------------------------------------------------
# 7. TestLoader.discover() with real filesystem package + load_tests
# ---------------------------------------------------------------------------
with tempfile.TemporaryDirectory() as tmpdir:
    pkg_dir = os.path.join(tmpdir, "sample_pkg")
    os.makedirs(pkg_dir)
    with open(os.path.join(pkg_dir, "__init__.py"), "w", encoding="utf-8") as f:
        f.write("")
    with open(os.path.join(pkg_dir, "test_math_sample.py"), "w", encoding="utf-8") as f:
        f.write(
            "import unittest\n"
            "class MathSampleTest(unittest.TestCase):\n"
            "    def test_add(self):\n"
            "        self.assertEqual(1 + 2, 3)\n"
            "    def test_mul(self):\n"
            "        self.assertEqual(2 * 3, 6)\n"
        )
    with open(os.path.join(pkg_dir, "helper_ignored.py"), "w", encoding="utf-8") as f:
        f.write("VALUE = 42\n")

    disc_loader = unittest.TestLoader()
    disc_suite = disc_loader.discover(start_dir=tmpdir, pattern="test_*.py")
    disc_res = unittest.TestResult()
    disc_suite.run(disc_res)
    print(
        "discover count/ok:",
        disc_suite.countTestCases(),
        disc_res.testsRun,
        len(disc_loader.errors),
        disc_res.wasSuccessful(),
    )

    # Clean up sys.path and sys.modules entries added by discover
    abs_tmp = os.path.abspath(tmpdir)
    while abs_tmp in sys.path:
        sys.path.remove(abs_tmp)
    for mod_name in list(sys.modules):
        if mod_name == "sample_pkg" or mod_name.startswith("sample_pkg."):
            del sys.modules[mod_name]


# ---------------------------------------------------------------------------
# 8. TextTestRunner durations & tb_locals & verbosity=0/1/2
# ---------------------------------------------------------------------------
class LocalVarFailTest(unittest.TestCase):
    def test_locals(self):
        secret_local = 12345
        self.assertEqual(secret_local, 99999)


buf_loc = io.StringIO()
res_loc = unittest.TextTestRunner(
    stream=buf_loc, verbosity=1, tb_locals=True, durations=5
).run(unittest.defaultTestLoader.loadTestsFromTestCase(LocalVarFailTest))
out_loc = normalize_runner_output(buf_loc.getvalue())
print("tb_locals captured:", "secret_local = 12345" in out_loc)
print("durations header present:", "Slowest test durations" in out_loc)
print("durations recorded:", len(res_loc.collectedDurations))


# ---------------------------------------------------------------------------
# 9. unittest.mock interop with native TestCase
# ---------------------------------------------------------------------------
class MockInteropTest(unittest.TestCase):
    def test_magic_mock(self):
        m = unittest.mock.MagicMock(return_value=42)
        self.assertEqual(m(1, a=2), 42)
        m.assert_called_once_with(1, a=2)

    def test_patch_context(self):
        target = types.SimpleNamespace(val=10)
        with unittest.mock.patch.object(target, "val", 99):
            self.assertEqual(target.val, 99)
        self.assertEqual(target.val, 10)


res_mock = unittest.TestResult()
unittest.defaultTestLoader.loadTestsFromTestCase(MockInteropTest).run(res_mock)
print("mock interop:", res_mock.testsRun, res_mock.wasSuccessful())


# ---------------------------------------------------------------------------
# 10. Module cleanups & enterModuleContext & removeHandler on method
# ---------------------------------------------------------------------------
mod_events = []


class ModCM:
    def __enter__(self):
        mod_events.append("mod_cm_enter")
        return "mod_res"

    def __exit__(self, *exc):
        mod_events.append("mod_cm_exit")
        return False


val_mc = unittest.enterModuleContext(ModCM())
unittest.addModuleCleanup(mod_events.append, "mod_cleanup_1")
unittest.doModuleCleanups()
print("module cleanups:", val_mc, mod_events)


class HandlerHolder:
    @unittest.removeHandler
    def compute(self, x):
        return x * 2


print("removeHandler method:", HandlerHolder().compute(21))

# ---------------------------------------------------------------------------
# 11. setUpModule skip / error, TextTestResult verbose outcomes, main discover
# ---------------------------------------------------------------------------
mod_skip = types.ModuleType("_mod_setup_skip_native")
sys.modules[mod_skip.__name__] = mod_skip


def _setup_mod_skip():
    raise unittest.SkipTest("module skipped in setUpModule")


mod_skip.setUpModule = _setup_mod_skip


class InSkippedMod(unittest.TestCase):
    __module__ = mod_skip.__name__

    def test_never(self):
        self.fail("should not run")


res_ms = unittest.TestResult()
unittest.TestSuite([InSkippedMod("test_never")]).run(res_ms)
print("setUpModule skip:", res_ms.testsRun, len(res_ms.skipped), res_ms.skipped[0][1], res_ms.wasSuccessful())
del sys.modules[mod_skip.__name__]


class VerboseOutcomes(unittest.TestCase):
    @unittest.expectedFailure
    def test_1_ef(self):
        self.assertEqual(1, 2)

    @unittest.expectedFailure
    def test_2_us(self):
        self.assertEqual(1, 1)

    def test_3_sub(self):
        with self.subTest(k="v"):
            self.assertEqual(1, 2)


buf_vo = io.StringIO()
res_vo = unittest.TextTestRunner(stream=buf_vo, verbosity=2).run(
    unittest.defaultTestLoader.loadTestsFromTestCase(VerboseOutcomes)
)
vo_lines = normalize_runner_output(buf_vo.getvalue()).splitlines()
print("verbose ef line:", any("expected failure" in l for l in vo_lines))
print("verbose us line:", any("unexpected success" in l for l in vo_lines))
print("verbose subtest header:", any("FAIL: test_3_sub" in l and "(k='v')" in l for l in vo_lines))
print("verbose summary line:", vo_lines[-1])

with tempfile.TemporaryDirectory() as tmpdir2:
    with open(os.path.join(tmpdir2, "test_cli_disc.py"), "w", encoding="utf-8") as f:
        f.write(
            "import unittest\n"
            "class CliDiscTest(unittest.TestCase):\n"
            "    def test_ok(self):\n"
            "        self.assertEqual(3, 3)\n"
        )
    buf_disc = io.StringIO()
    prog_disc = unittest.main(
        module=None,
        argv=["prog", "discover", "-s", tmpdir2, "-p", "test_*.py"],
        testRunner=unittest.TextTestRunner(stream=buf_disc, verbosity=1),
        exit=False,
    )
    print(
        "main discover:",
        prog_disc.result.testsRun,
        prog_disc.result.wasSuccessful(),
        normalize_runner_output(buf_disc.getvalue()).splitlines()[-1],
    )
    abs_tmp2 = os.path.abspath(tmpdir2)
    while abs_tmp2 in sys.path:
        sys.path.remove(abs_tmp2)
    sys.modules.pop("test_cli_disc", None)

print("unittest_native ok")
