# Comprehensive CPython 3.12.3 parity suite for native Rust `doctest` (issue #3706).
import doctest
import io
import linecache
import os
import sys
import tempfile
import types
import unittest

# ---------------------------------------------------------------------------
# 1. Constants, flags, __all__, __docformat__, TestResults, docstrings
# ---------------------------------------------------------------------------
print("all len:", len(doctest.__all__))
print("all exact:", doctest.__all__)
print("docformat:", repr(doctest.__docformat__))
print("mod doc ok:", isinstance(doctest.__doc__, str) and "Module doctest" in doctest.__doc__)
print("Example doc ok:", isinstance(doctest.Example.__doc__, str) and "source" in doctest.Example.__doc__)
print("DocTest doc ok:", isinstance(doctest.DocTest.__doc__, str) and "examples" in doctest.DocTest.__doc__)
print("Parser doc ok:", isinstance(doctest.DocTestParser.__doc__, str) and "parse" in doctest.DocTestParser.__doc__)
print("Finder doc ok:", isinstance(doctest.DocTestFinder.__doc__, str) and "extract" in doctest.DocTestFinder.__doc__)
print("Runner doc ok:", isinstance(doctest.DocTestRunner.__doc__, str) and "accumulate" in doctest.DocTestRunner.__doc__)
print("Checker doc ok:", isinstance(doctest.OutputChecker.__doc__, str) and "check_output" in doctest.OutputChecker.__doc__)
print("DebugRunner doc ok:", isinstance(doctest.DebugRunner.__doc__, str) and "UnexpectedException" in doctest.DebugRunner.__doc__)
print("testmod doc ok:", isinstance(doctest.testmod.__doc__, str) and "module" in doctest.testmod.__doc__)

tr = doctest.TestResults(1, 5)
f_cnt, a_cnt = tr
print("TestResults:", tr, tr.failed, tr.attempted, (f_cnt, a_cnt), tr == (1, 5), tr._fields)

# register_optionflag
f1 = doctest.register_optionflag("NATIVE_TEST_FLAG_A")
f2 = doctest.register_optionflag("NATIVE_TEST_FLAG_B")
print("reg flags:", f1 == doctest.register_optionflag("NATIVE_TEST_FLAG_A"), f2 == f1 * 2, doctest.OPTIONFLAGS_BY_NAME["NATIVE_TEST_FLAG_A"] == f1)

# ---------------------------------------------------------------------------
# 2. Example & DocTest data model (__eq__, __hash__, __repr__, __lt__)
# ---------------------------------------------------------------------------
e1 = doctest.Example("x = 1", "1", exc_msg=None, lineno=2, indent=4)
e2 = doctest.Example("x = 1\n", "1\n", exc_msg=None, lineno=2, indent=4)
e3 = doctest.Example("x = 2", "", exc_msg="ValueError: bad")
print("Example norm:", repr(e1.source), repr(e1.want), repr(e3.want), repr(e3.exc_msg))
print("Example eq/hash:", e1 == e2, e1 == e3, hash(e1) == hash(e2), e1 != "not an example")

orig_g = {"a": 1}
dt1 = doctest.DocTest([e1], orig_g, "mod.a", "mod.py", 10, ">>> x = 1\n1\n")
dt2 = doctest.DocTest([e2], {"a": 1}, "mod.a", "mod.py", 10, ">>> x = 1\n1\n")
dt3 = doctest.DocTest([], {}, "mod.b", "mod.py", None, "")
dt4 = doctest.DocTest([e1, e3], {}, "mod.c", "mod.py", 5, "")
orig_g["a"] = 999
print("DocTest globs copied:", dt1.globs["a"])
print("DocTest reprs:", repr(dt3), repr(dt1), repr(dt4))
print("DocTest eq/hash/lt:", dt1 == dt2, dt1 == dt3, hash(dt1) == hash(dt2), dt1 < dt3, dt3 < dt4)

try:
    doctest.DocTest(">>> 1", {}, "bad", "f.py", 0, "")
    print("DocTest str assert: UNEXPECTED")
except AssertionError as err:
    print("DocTest str assert:", str(err))

# ---------------------------------------------------------------------------
# 3. DocTestParser: continuations, directives, tracebacks, tabs, errors
# ---------------------------------------------------------------------------
parser = doctest.DocTestParser()

doc_complex = """
\tIntro with tab.

\t>>> def greet(n):
\t...     for i in range(n):
\t...         print("hi", i)
\t...
\t>>> greet(2)  # doctest: +ELLIPSIS, -NORMALIZE_WHITESPACE
\thi 0
\thi ...
\t>>> # comment-only example is ignored
\t>>> raise KeyError("boom")
\tTraceback (most recent call last):
\t  File "<stdin>", line 1, in <module>
\tKeyError: 'boom'
\t>>> raise ValueError("old")
\tTraceback (innermost last):
\t  File "x.py", line 1
\tValueError: old
"""
parsed = parser.parse(doc_complex, "complex_test")
examples = parser.get_examples(doc_complex, "complex_test")
print("complex parsed/examples:", len(parsed), len(examples))
for idx, ex in enumerate(examples):
    print(f"cx[{idx}]:", repr(ex.source), repr(ex.want), repr(ex.exc_msg), ex.lineno, ex.indent, sorted(ex.options.items()))

# Malformed prompt: lacks blank after >>>
try:
    parser.get_examples(">>>1 + 1\n2\n", "no_blank_ps1")
except ValueError as e:
    print("err no_blank_ps1:", str(e))

# Malformed continuation: lacks blank after ...
try:
    parser.get_examples(">>> if True:\n...pass\n", "no_blank_ps2")
except ValueError as e:
    print("err no_blank_ps2:", str(e))

# Inconsistent leading whitespace in continuation
try:
    parser.get_examples("    >>> if True:\n  ...     pass\n", "bad_ps2_indent")
except ValueError as e:
    print("err bad_ps2_indent:", str(e))

# Inconsistent leading whitespace in want
try:
    parser.get_examples("    >>> 1\n  1\n", "bad_want_indent")
except ValueError as e:
    print("err bad_want_indent:", str(e))

# Invalid option flag
try:
    parser.get_examples(">>> 1 # doctest: +BOGUS_FLAG\n1\n", "bad_opt")
except ValueError as e:
    print("err bad_opt:", str(e))

# Directive without +/- sign
try:
    parser.get_examples(">>> 1 # doctest: ELLIPSIS\n1\n", "bad_sign")
except ValueError as e:
    print("err bad_sign:", str(e))

# Directive on a comment-only line (no example)
try:
    parser.get_examples(">>> # doctest: +SKIP\n", "no_example_opt")
except ValueError as e:
    print("err no_example_opt:", str(e))

# String literal containing '# doctest:' followed by quote is NOT treated as directive
ex_str_lit = parser.get_examples(">>> '# doctest: +NOT_A_REAL_FLAG'\n'# doctest: +NOT_A_REAL_FLAG'\n")
print("str literal directive ignored:", len(ex_str_lit), ex_str_lit[0].options)

# Custom flag usable in directive
ex_custom = parser.get_examples(">>> 1 # doctest: +NATIVE_TEST_FLAG_A\n1\n")
print("custom flag parsed:", ex_custom[0].options == {f1: True})

# ---------------------------------------------------------------------------
# 4. OutputChecker: all flags, unicode folding, diffs, edge cases
# ---------------------------------------------------------------------------
checker = doctest.OutputChecker()
print("unicode ascii fold:", checker.check_output("\\xe9\n", "\u00e9\n", 0), checker.check_output("\\u1234\n", "\u1234\n", 0), checker.check_output("\\U0001f600\n", "\U0001f600\n", 0))
print("ellipsis subtle:", doctest._ellipsis_match("aa...aa", "aaa"), doctest._ellipsis_match("aa...aa", "aaaa"))
print("ellipsis + normws:", checker.check_output("a   ...   z\n", "a   b\nc   z\n", doctest.ELLIPSIS | doctest.NORMALIZE_WHITESPACE))
print("blankline ws-only line:", checker.check_output("x\n<BLANKLINE>\ny\n", "x\n   \ny\n", 0))
print("blankline disabled:", checker.check_output("x\n<BLANKLINE>\ny\n", "x\n   \ny\n", doctest.DONT_ACCEPT_BLANKLINE))
print("strip exc details:",
      repr(doctest._strip_exception_details("foo.bar.MyError: la di da\nmore")),
      repr(doctest._strip_exception_details("abc.def:\n")),
      repr(doctest._strip_exception_details("PlainError")))

# Output difference edge cases: want-only, got-only, nothing, blankline marker in got, short udiff fallback vs ndiff
print("diff want only:", repr(checker.output_difference(doctest.Example("f()", "abc"), "", 0)))
print("diff got only:", repr(checker.output_difference(doctest.Example("f()", ""), "abc\n", 0)))
print("diff neither:", repr(checker.output_difference(doctest.Example("f()", ""), "", 0)))
print("diff blankline got:", repr(checker.output_difference(doctest.Example("f()", "a\nb\n"), "a\n\nb\n", 0)))
print("diff short udiff fallback:", repr(checker.output_difference(doctest.Example("f()", "a\n"), "b\n", doctest.REPORT_UDIFF)))
print("diff short ndiff:", repr(checker.output_difference(doctest.Example("f()", "a\n"), "b\n", doctest.REPORT_NDIFF)))

# ---------------------------------------------------------------------------
# 5. DocTestFinder: properties, staticmethod, classmethod, nested class,
#    exclude_empty, recurse, module=False, __test__ errors
# ---------------------------------------------------------------------------
mod = types.ModuleType("finder_sample_mod")
mod.__doc__ = "Module doc.\n>>> 1 + 1\n2\n"
exec(
    '''
def plain_fn():
    """Plain function.
    >>> plain_fn()
    42
    """
    return 42

def empty_fn():
    pass

class Outer:
    """Outer class.
    >>> Outer.sm()
    'sm'
    """
    @staticmethod
    def sm():
        """Static method.
        >>> Outer.sm()
        'sm'
        """
        return 'sm'

    @classmethod
    def cm(cls):
        """Class method.
        >>> Outer.cm()
        'Outer'
        """
        return cls.__name__

    @property
    def prop(self):
        """Property doc.
        >>> Outer().prop
        99
        """
        return 99

    class Inner:
        """Inner class.
        >>> Outer.Inner.val
        7
        """
        val = 7
''',
    mod.__dict__,
)
mod.__test__ = {
    "str_test": ">>> plain_fn() + 1\n43\n",
    "fn_test": mod.plain_fn,
}

f_default = doctest.DocTestFinder()
print("finder default names:", [t.name for t in f_default.find(mod)])

f_inc_empty = doctest.DocTestFinder(exclude_empty=False)
print("finder include empty:", [t.name for t in f_inc_empty.find(mod)])

f_no_recurse = doctest.DocTestFinder(recurse=False)
print("finder no recurse:", [t.name for t in f_no_recurse.find(mod)])

# Verbose finder output
vbuf = io.StringIO()
old_stdout = sys.stdout
sys.stdout = vbuf
try:
    doctest.DocTestFinder(verbose=True, recurse=False).find(mod)
finally:
    sys.stdout = old_stdout
print("finder verbose:", repr(vbuf.getvalue()))

# Missing __name__ raises ValueError
try:
    f_default.find(object())
except ValueError as e:
    print("finder no __name__:", "name must be given" in str(e))

# Invalid __test__ key/value raises ValueError
bad_key_mod = types.ModuleType("bad_key_mod")
bad_key_mod.__test__ = {123: ">>> 1\n1\n"}
try:
    f_default.find(bad_key_mod)
except ValueError as e:
    print("finder bad __test__ key:", "__test__ keys must be strings" in str(e))

bad_val_mod = types.ModuleType("bad_val_mod")
bad_val_mod.__test__ = {"k": 123}
try:
    f_default.find(bad_val_mod)
except ValueError as e:
    print("finder bad __test__ val:", "__test__ values must be" in str(e))

# ---------------------------------------------------------------------------
# 6. DocTestRunner: directives, SyntaxError, linecache, verbose, summarize,
#    merge, subclassing
# ---------------------------------------------------------------------------
syntax_doc = """
>>> def bad(:  # doctest: +ELLIPSIS
...     pass
Traceback (most recent call last):
    ...
SyntaxError: ...
>>> 1 + 2  # doctest: +ELLIPSIS
3
>>> print("x   y")  # doctest: +NORMALIZE_WHITESPACE
x y
>>> print("x   y")  # doctest: -NORMALIZE_WHITESPACE
x   y
"""
syntax_dt = parser.get_doctest(syntax_doc, {}, "syntax_and_opts", "<str>", 0)
syn_out = []
syn_runner = doctest.DocTestRunner(optionflags=doctest.NORMALIZE_WHITESPACE)
syn_res = syn_runner.run(syntax_dt, out=syn_out.append)
print("syntax & opts:", syn_res, len(syn_out), syn_runner.optionflags == doctest.NORMALIZE_WHITESPACE)

# linecache integration inside running example
lc_dt = parser.get_doctest(
    ">>> import linecache\n"
    ">>> linecache.getlines('<doctest lc_test[1]>')\n"
    "[\"linecache.getlines('<doctest lc_test[1]>')\\n\"]\n",
    {},
    "lc_test",
    "<str>",
    0,
)
lc_out = []
lc_res = doctest.DocTestRunner().run(lc_dt, out=lc_out.append)
print("linecache patched:", lc_res, len(lc_out))

# Verbose run & verbose summarize (with passed, failed, and notests)
v_runner = doctest.DocTestRunner(verbose=True)
v_out = []
v_runner.run(parser.get_doctest(">>> 1 + 1\n2\n", {}, "item_pass", "f.py", 0), out=v_out.append)
v_runner.run(parser.get_doctest("No examples here.", {}, "item_empty", "f.py", 0), out=v_out.append)
v_runner.run(parser.get_doctest(">>> 1 + 1\n3\n", {}, "item_fail", "f.py", 0), out=v_out.append)
print("verbose run snippet ok:", "Trying:\n    1 + 1\nExpecting:\n    2\nok\n" in "".join(v_out))

sum_buf = io.StringIO()
old_stdout = sys.stdout
sys.stdout = sum_buf
try:
    sum_res = v_runner.summarize(verbose=True)
finally:
    sys.stdout = old_stdout
print("verbose summarize res:", sum_res)
print("verbose summarize out:\n" + sum_buf.getvalue(), end="")

# Subclassing DocTestParser, OutputChecker, DocTestRunner
class CustomChecker(doctest.OutputChecker):
    def check_output(self, want, got, optionflags):
        if want.strip() == "ANY":
            return True
        return super().check_output(want, got, optionflags)

class CustomRunner(doctest.DocTestRunner):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.events = []

    def report_start(self, out, test, example):
        self.events.append(("start", example.source.strip()))

    def report_success(self, out, test, example, got):
        self.events.append(("ok", got.strip()))

    def report_failure(self, out, test, example, got):
        self.events.append(("fail", got.strip()))

    def report_unexpected_exception(self, out, test, example, exc_info):
        self.events.append(("boom", exc_info[0].__name__))

sub_runner = CustomRunner(checker=CustomChecker(), verbose=False)
sub_dt = parser.get_doctest(">>> 123\nANY\n>>> 1\n2\n>>> 1/0\n0\n", {}, "sub_test", "<str>", 0)
sub_res = sub_runner.run(sub_dt)
print("subclass runner:", sub_res, sub_runner.events)

# DebugRunner preserves globals on failure and clears on pass
dbg = doctest.DebugRunner(verbose=False)
dt_dbg_fail = parser.get_doctest(">>> z = 42\n>>> z\n99\n", {}, "dbg_keep", "f.py", 0)
try:
    dbg.run(dt_dbg_fail)
except doctest.DocTestFailure as err:
    print("DebugRunner str:", str(err), "kept z:", dt_dbg_fail.globs.get("z"))

dt_dbg_ok = parser.get_doctest(">>> z = 42\n>>> z\n42\n", {}, "dbg_clear", "f.py", 0)
dbg_ok_res = dbg.run(dt_dbg_ok)
print("DebugRunner pass cleared:", dbg_ok_res, dt_dbg_ok.globs)

# ---------------------------------------------------------------------------
# 7. testmod, master, testfile, run_docstring_examples, testsource
# ---------------------------------------------------------------------------
doctest.master = None
tm1 = doctest.testmod(mod, report=False)
print("testmod mod:", tm1, doctest.master is not None, doctest.master.tries)

# testmod non-module TypeError
try:
    doctest.testmod(12345)
except TypeError as e:
    print("testmod TypeError:", str(e))

# testmod raise_on_error=True
fail_mod = types.ModuleType("fail_mod")
fail_mod.__doc__ = ">>> 1 + 1\n999\n"
try:
    doctest.testmod(fail_mod, raise_on_error=True, report=False)
except doctest.DocTestFailure as e:
    print("testmod raise_on_error:", e.test.name, repr(e.got))

# testsource found & not found
print("testsource Outer.sm:", repr(doctest.testsource(mod, "finder_sample_mod.Outer.sm")))
try:
    doctest.testsource(mod, "no.such.name")
except ValueError as e:
    print("testsource missing:", e.args)

# run_docstring_examples verbose=True
rde_buf = io.StringIO()
old_stdout = sys.stdout
sys.stdout = rde_buf
try:
    doctest.run_docstring_examples(mod.plain_fn, {"plain_fn": mod.plain_fn}, verbose=True, name="plain_fn")
finally:
    sys.stdout = old_stdout
print("rde verbose ok:", "Trying:\n    plain_fn()\nExpecting:\n    42\nok\n" in rde_buf.getvalue())

# testfile errors & extraglobs
try:
    doctest.testfile("x.txt", module_relative=False, package=mod)
except ValueError as e:
    print("testfile pkg error:", str(e))

with tempfile.TemporaryDirectory() as tmpdir:
    tf_path = os.path.join(tmpdir, "sample_extra.txt")
    with open(tf_path, "w", encoding="utf-8") as fp:
        fp.write("Hello\n>>> base + extra\n15\n")
    res_tf = doctest.testfile(
        tf_path,
        module_relative=False,
        globs={"base": 10},
        extraglobs={"extra": 5},
        report=False,
    )
    print("testfile extraglobs:", res_tf)

    # DocFileCase & DocFileSuite with setUp/tearDown
    hooks = []
    def my_setup(t):
        hooks.append(("setup", t.name))
        t.globs["base"] = 10
        t.globs["extra"] = 5

    def my_teardown(t):
        hooks.append(("teardown", t.name))

    dfs = doctest.DocFileSuite(tf_path, module_relative=False, setUp=my_setup, tearDown=my_teardown)
    dfs_out = io.StringIO()
    dfs_res = unittest.TextTestRunner(stream=dfs_out, verbosity=0).run(dfs)
    print("DocFileSuite hooks:", dfs_res.wasSuccessful(), dfs_res.testsRun, hooks)

    dfc = doctest.DocFileTest(tf_path, module_relative=False, globs={"base": 10, "extra": 5})
    print("DocFileCase id/short:", dfc.id(), dfc.shortDescription())

# ---------------------------------------------------------------------------
# 8. DocTestCase, SkipDocTestCase, DocTestSuite, set_unittest_reportflags
# ---------------------------------------------------------------------------
old_urf = doctest.set_unittest_reportflags(doctest.REPORT_NDIFF | doctest.REPORT_ONLY_FIRST_FAILURE)
print("urf set:", old_urf, doctest._unittest_reportflags == (doctest.REPORT_NDIFF | doctest.REPORT_ONLY_FIRST_FAILURE))
try:
    doctest.set_unittest_reportflags(doctest.ELLIPSIS)
except ValueError as e:
    print("urf bad flag:", e.args)
doctest.set_unittest_reportflags(old_urf)

case_pass = doctest.DocTestCase(parser.get_doctest(">>> 2 * 3\n6\n", {}, "pkg.mod.fn", "mod.py", 12))
case_pass2 = doctest.DocTestCase(parser.get_doctest(">>> 2 * 3\n6\n", {}, "pkg.mod.fn", "mod.py", 12))
print("DocTestCase meta:", case_pass.id(), repr(case_pass), str(case_pass), case_pass.shortDescription(), case_pass == case_pass2, hash(case_pass) == hash(case_pass2))

# DocTestCase failing format & debug()
case_fail = doctest.DocTestCase(parser.get_doctest(">>> 2 * 3\n7\n", {}, "pkg.mod.bad", "mod.py", 20))
fail_suite = unittest.TestSuite([case_fail])
fail_stream = io.StringIO()
fail_ures = unittest.TextTestRunner(stream=fail_stream, verbosity=0).run(fail_suite)
print("DocTestCase fail:", fail_ures.wasSuccessful(), len(fail_ures.failures), "Failed doctest test for pkg.mod.bad" in fail_ures.failures[0][1])

try:
    case_fail.debug()
except doctest.DocTestFailure as e:
    print("DocTestCase debug failure:", e.test.name, repr(e.got))

# SkipDocTestCase
skip_case = doctest.SkipDocTestCase(mod)
print("SkipDocTestCase str:", str(skip_case), skip_case.shortDescription())
skip_stream = io.StringIO()
skip_ures = unittest.TextTestRunner(stream=skip_stream, verbosity=0).run(unittest.TestSuite([skip_case]))
print("SkipDocTestCase run:", skip_ures.wasSuccessful(), len(skip_ures.skipped))

# _TestClass self-test (from doctest's own docstring examples!)
tc_tests = doctest.DocTestFinder().find(doctest._TestClass)
tc_runner = doctest.DocTestRunner(verbose=False)
for t in sorted(tc_tests, key=lambda x: x.name):
    print("_TestClass:", t.name, tc_runner.run(t))

# Imported builtins in a module are cleanly ignored by DocTestFinder
import math
mod_with_builtin = types.ModuleType("mod_with_builtin")
mod_with_builtin.sin = math.sin
mod_with_builtin.my_len = len
mod_with_builtin.__doc__ = ">>> 2 + 2\n4\n"
print("finder with imported builtins:", [t.name for t in doctest.DocTestFinder().find(mod_with_builtin)])

print("ALL NATIVE DOCTEST PARITY TESTS PASSED")
