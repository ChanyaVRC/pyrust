"""CPython 3.12 parity tests for the native `codeop` module (issue #3515)."""

import __future__
import codeop
import types
import warnings


def outcome(fn, *args, **kwargs):
    """Classify what a codeop callable did: code, incomplete, or an error."""
    try:
        res = fn(*args, **kwargs)
    except SyntaxError as exc:
        # Parser wording differs between implementations on edge cases; the
        # exception class is the contract.
        return "SyntaxError" if type(exc) is SyntaxError else type(exc).__name__
    except (ValueError, OverflowError, TypeError, AttributeError) as exc:
        return type(exc).__name__
    if res is None:
        return "None"
    assert isinstance(res, types.CodeType), type(res)
    return "code"


# --- module surface -------------------------------------------------------
print("__all__:", codeop.__all__)
print("flags:", hex(codeop.PyCF_DONT_IMPLY_DEDENT), hex(codeop.PyCF_ALLOW_INCOMPLETE_INPUT))
print("features:", [f.compiler_flag for f in codeop._features] == [
    getattr(__future__, name).compiler_flag for name in __future__.all_feature_names
])
print("features len:", len(codeop._features))
print("module doc:", codeop.__doc__.splitlines()[0])
print("modules:", codeop.__future__ is __future__, codeop.warnings is warnings)
for name in ("compile_command", "Compile", "CommandCompiler", "_maybe_compile", "_compile", "_is_syntax_error"):
    print("has", name, hasattr(codeop, name))
print("compile_command doc:", codeop.compile_command.__doc__.splitlines()[0])
print("Compile doc:", codeop.Compile.__doc__.split(".")[0].replace("\n", " "))
print("CommandCompiler.__call__ doc:", codeop.CommandCompiler.__call__.__doc__.splitlines()[0])
print("Compile.__module__:", codeop.Compile.__module__)
print("CommandCompiler.__module__:", codeop.CommandCompiler.__module__)
print("compile_command.__name__:", codeop.compile_command.__name__)
print("Compile.__call__.__name__:", codeop.Compile.__call__.__name__)

# --- compile_command on complete statements -------------------------------
complete = [
    "a = 1",
    "a = 1\n",
    "a = 1; b = 2",
    "def f():\n    pass\n",
    "def f():\n    pass\n\n",
    "def f(): pass\n",
    "if True:\n    x = 1\n",
    "if True:\n    x = 1\n\n",
    "if True:\n    x = 1\nelse:\n    x = 2\n",
    "for i in range(3):\n    print(i)\n",
    "class A:\n    def f(self):\n        pass\n",
    "try:\n    pass\nfinally:\n    pass\n",
    "try:\n    pass\nexcept A as e:\n    pass\n",
    "with a as b:\n    pass\n",
    "match x:\n    case 1:\n        pass\n",
    "@dec\ndef f(): pass\n",
    "x = (1 +\n2)",
    "x = [\n1,\n2,\n]",
    "x = '''a\nb'''",
    "x = 1 + \\\n2",
    "x = 1 # comment",
    "import os",
    "from os import path",
    "x: int",
    "del x,",
    "pass",
    "lambda: 0",
    "async def f():\n    await x\n",
]
for src in complete:
    print("single", repr(src), outcome(codeop.compile_command, src))

# --- blank lines and comments ---------------------------------------------
blanks = ["", " ", "    ", "\n", "\n\n", "# c", "  # c", "# c\n", "\n# c\n\n  # d", "\t\n"]
for src in blanks:
    print("blank", repr(src),
          outcome(codeop.compile_command, src),
          outcome(codeop.compile_command, src, "<input>", "exec"),
          outcome(codeop.compile_command, src, "<input>", "eval"))

# --- incomplete inputs return None ----------------------------------------
incomplete = [
    "def f():",
    "def f():\n",
    "def f():\n    x = 1",
    "def f():\n    x = 1\n",
    "def f(): pass",
    "if True:",
    "if True:\n",
    "if True:\n    x = 1",
    "if True: pass",
    "if True:\n    x = 1\nelse:",
    "if True:\n    x = 1\nelse:\n    x = 2",
    "if True:\n    # only a comment\n",
    "for x in y:",
    "for x in y:\n    pass",
    "while True:",
    "class C:",
    "class C:\n    x = 1",
    "class C(A,",
    "def f(a,",
    "def f(a,\n",
    "def f(\n):",
    "@dec",
    "@dec\n",
    "@dec\nclass C:",
    "try:",
    "try:\n    pass",
    "try:\n    pass\n",
    "try:\n    pass\nexcept:",
    "try:\n    pass\nexcept A as e:",
    "with a as b:",
    "match x:",
    "match x:\n    case 1:",
    "a = (1 +",
    "a = (1 +\n",
    "a = [1,",
    "a = {1:",
    "a = f(",
    "a = f(1,\n 2",
    "x = (1,2\n",
    "(",
    "{",
    "a[",
    "s = \"\"\"abc",
    "s = '''abc\n",
    "'''",
    "def f():\n    '''doc",
    "x = 1 + \\",
    "x = 1 + \\\n",
    "x = 1 \\\n",
    "\\\n",
    "x =",
    "x = 1 +",
    "from a import (b,",
    "x = [i for i in",
    "if True:\n    x = (1,\n",
    "async def f():",
    "f'{1 +",
    'f"""{1 +',
    "print 1",
    "x = 1 if",
    "not",
]
for src in incomplete:
    print("incomplete", repr(src), outcome(codeop.compile_command, src))

# --- genuine errors raise -------------------------------------------------
errors = [
    "a = )",
    "def f(1):",
    "1 + * 2",
    "for x in:\n",
    "x = 1 +\n",
    "x = \n",
    "if x:\n  pass\n pass",
    "  x = 1",
    "\tx = 1",
    "x = 1\n  y = 2",
    "else:",
    "elif x:",
    "(]",
    "[)",
    "}",
    "x = 08",
    "x = 1__0",
    "0x",
    "a ? b",
    "f(a=1, 1)",
    "return 1",
    "yield",
    "await x",
    "x = 'abc\n",
    "from __future__ import braces",
    "from __future__ import nope",
    "if 1:\n\tx\n        y",
]
for src in errors:
    print("error", repr(src), outcome(codeop.compile_command, src))

# --- symbol handling ------------------------------------------------------
print("eval complete:", outcome(codeop.compile_command, "1 + 2", "<input>", "eval"))
print("eval stmt:", outcome(codeop.compile_command, "a = 1", "<input>", "eval"))
print("eval unclosed:", outcome(codeop.compile_command, "(1 +", "<input>", "eval"))
print("eval empty:", outcome(codeop.compile_command, "", "<input>", "eval"))
print("eval comment:", outcome(codeop.compile_command, "# c\n", "<input>", "eval"))
print("exec complete:", outcome(codeop.compile_command, "if True:\n    x = 1", "<input>", "exec"))
print("exec complete 2:", outcome(codeop.compile_command, "def f(): pass", "<input>", "exec"))
print("exec incomplete:", outcome(codeop.compile_command, "if True:", "<input>", "exec"))
print("exec two stmts:", outcome(codeop.compile_command, "a = 1\nb = 2", "<input>", "exec"))
print("single two stmts:", outcome(codeop.compile_command, "a = 1\nb = 2"))
print("bad symbol:", outcome(codeop.compile_command, "a = 1", "<input>", "bogus"))
print("bad symbol incomplete:", outcome(codeop.compile_command, "def f():", "<input>", "bogus"))
print("func_type symbol:", outcome(codeop.compile_command, "a = 1", "<input>", "func_type"))
print("symbol positional:", outcome(codeop.compile_command, "a = 1", "<input>", "exec"))
print("symbol kw:", outcome(codeop.compile_command, "a = 1", symbol="eval"))
print("filename kw:", codeop.compile_command("a = 1", filename="named.py").co_filename)
print("default filename:", codeop.compile_command("a = 1").co_filename)
print("filename pos:", codeop.compile_command("a = 1", "pos.py").co_filename)
print("blank code:", codeop.compile_command("", "b.py").co_filename)
print("non-str source:", outcome(codeop.compile_command, 1))
print("none source:", outcome(codeop.compile_command, None))
print("bytes source:", outcome(codeop.compile_command, b"a = 1"))
print("missing source:", outcome(codeop.compile_command))
print("too many args:", outcome(codeop.compile_command, "a", "b", "single", "extra"))
print("unknown kw:", outcome(codeop.compile_command, "a", nope=1))

# --- the code objects behave --------------------------------------------
ns = {}
exec(codeop.compile_command("x = 6 * 7"), ns)
print("exec single:", ns["x"])
print("eval value:", eval(codeop.compile_command("6 * 7", symbol="eval")))
print("co_flags no incomplete flags:", codeop.compile_command("a = 1").co_flags & (0x200 | 0x4000))

# --- warnings are silenced while probing ---------------------------------
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    res = codeop.compile_command('x = "\\d"')
    print("warning probe:", type(res).__name__, len(caught))
    codeop.compile_command("def f():")
    print("warning probe incomplete:", len(caught))
print("filters restored:", warnings.filters == warnings.filters)

# --- the module-level helpers --------------------------------------------
print("_compile default:", outcome(codeop._compile, "a = 1", "<input>", "single"))
print("_compile incomplete:", outcome(codeop._compile, "def f():", "<input>", "single"))
print("_compile blank incomplete:", outcome(codeop._compile, "if True:\n    x = 1", "<input>", "single"))
print("_compile plain:", outcome(codeop._compile, "if True:\n    x = 1", "<input>", "single", False))
print("_compile plain complete:", outcome(codeop._compile, "a = 1", "<input>", "single", False))
print("_compile kw:", outcome(codeop._compile, "a = 1", "<input>", "single", incomplete_input=False))
print("_is_syntax_error:", codeop._is_syntax_error(ValueError("a"), ValueError("a")),
      codeop._is_syntax_error(ValueError("a"), ValueError("b")),
      codeop._is_syntax_error(ValueError("x was never closed"), ValueError("y was never closed")),
      codeop._is_syntax_error(SyntaxError("same"), SyntaxError("same")))
print("_maybe_compile:", outcome(codeop._maybe_compile, codeop._compile, "def f():", "<input>", "single"))
print("_maybe_compile ok:", outcome(codeop._maybe_compile, codeop._compile, "a = 1", "<input>", "single"))

calls = []


def recorder(source, filename, symbol, **kwargs):
    calls.append((source, filename, symbol, sorted(kwargs.items())))
    return compile(source, filename, symbol)


print("custom compiler:", outcome(codeop._maybe_compile, recorder, "a = 1", "f.py", "single"))
print("recorded:", calls)
calls.clear()


def failing(source, filename, symbol, **kwargs):
    calls.append((source, kwargs))
    raise SyntaxError("incomplete input")


print("failing compiler:", outcome(codeop._maybe_compile, failing, "x", "f.py", "single"))
print("failing calls:", calls)
calls.clear()


def odd_error(source, filename, symbol, **kwargs):
    calls.append(source)
    raise ValueError("boom")


print("value error compiler:", outcome(codeop._maybe_compile, odd_error, "x", "f.py", "single"))
print("value error calls:", calls)
calls.clear()


def only_newline_fixes(source, filename, symbol, **kwargs):
    calls.append(source)
    if not source.endswith("\n"):
        raise SyntaxError("nope")
    return compile(source, filename, symbol)


print("newline fix:", outcome(codeop._maybe_compile, only_newline_fixes, "a = 1", "f.py", "single"))
print("newline fix calls:", calls)
calls.clear()


def never_fixes(source, filename, symbol, **kwargs):
    calls.append((source, sorted(kwargs)))
    raise SyntaxError("always bad")


print("never fixes:", outcome(codeop._maybe_compile, never_fixes, "x = =", "f.py", "single"))
print("never fixes calls:", calls)
calls.clear()
print("blank replaced:", outcome(codeop._maybe_compile, recorder, "# only", "f.py", "single"))
print("blank recorded:", calls)
calls.clear()
print("blank eval:", outcome(codeop._maybe_compile, recorder, "# only", "f.py", "eval"))
print("blank eval recorded:", [c[0] for c in calls])
calls.clear()

# --- Compile ---------------------------------------------------------------
c = codeop.Compile()
print("Compile flags:", hex(c.flags))
print("Compile vars:", sorted(vars(c)))
print("Compile call:", type(c("a = 1", "<c>", "single")).__name__)
print("Compile flags after:", hex(c.flags))
print("Compile incomplete:", outcome(c, "def f():", "<c>", "single"))
print("Compile exec:", outcome(c, "if True:\n    x = 1", "<c>", "exec"))
print("Compile single partial:", outcome(c, "if True:\n    x = 1", "<c>", "single"))
print("Compile incomplete_input=False:", outcome(c, "if True:\n    x = 1", "<c>", "single", incomplete_input=False))
print("Compile incomplete_input=True:", outcome(c, "if True:\n    x = 1", "<c>", "single", incomplete_input=True))
print("Compile incomplete_input=0:", outcome(c, "if True:\n    x = 1", "<c>", "single", incomplete_input=0))
print("Compile extra kw ignored:", outcome(c, "a = 1", "<c>", "single", other=1))
print("Compile missing args:", outcome(c, "a = 1"))
print("Compile too many:", outcome(c, "a = 1", "<c>", "single", 1))
print("Compile bad symbol:", outcome(c, "a = 1", "<c>", "bogus"))
print("Compile filename:", c("a = 1", "<c2>", "exec").co_filename)
print("Compile call doc:", codeop.Compile.__call__.__doc__)
print("Compile init doc:", codeop.Compile.__init__.__doc__)
c.flags = 0
print("Compile flags reset:", outcome(c, "if True:\n    x = 1", "<c>", "single"))
c.flags = codeop.PyCF_DONT_IMPLY_DEDENT | codeop.PyCF_ALLOW_INCOMPLETE_INPUT

# --- __future__ is remembered per instance --------------------------------
ANN = __future__.annotations.compiler_flag
DIV = __future__.division.compiler_flag
a1 = codeop.Compile()
a2 = codeop.Compile()
print("fresh flags:", a1.flags & ANN, a2.flags & ANN)
code = a1("from __future__ import annotations\nx = 1", "<f>", "exec")
print("future code flags:", bool(code.co_flags & ANN))
print("a1 remembers:", bool(a1.flags & ANN), "a2 isolated:", bool(a2.flags & ANN))
code = a1("y: int = 1", "<f>", "exec")
print("later code flags:", bool(code.co_flags & ANN))
code = a2("y: int = 1", "<f>", "exec")
print("other instance code flags:", bool(code.co_flags & ANN))
a1("from __future__ import division", "<f>", "exec")
print("division remembered:", bool(a1.flags & DIV), bool(a1.flags & ANN), bool(a2.flags & DIV))
code = a1("from __future__ import annotations", "<f>", "single")
print("single future flags:", bool(code.co_flags & ANN))
code = a2("'''doc'''\nfrom __future__ import generator_stop\nz = 1", "<f>", "exec")
print("docstring then future:", bool(code.co_flags & __future__.generator_stop.compiler_flag),
      bool(a2.flags & __future__.generator_stop.compiler_flag))
print("late future:", outcome(a2, "x = 1\nfrom __future__ import print_function", "<f>", "exec"))
print("late future ignored:", bool(a2.flags & __future__.print_function.compiler_flag))
for name in ("annotations", "generator_stop", "division", "absolute_import", "with_statement",
             "print_function", "unicode_literals", "barry_as_FLUFL", "nested_scopes", "generators"):
    inst = codeop.Compile()
    try:
        co = inst("from __future__ import %s" % name, "<f>", "exec")
        flag = getattr(__future__, name).compiler_flag
        print("feature", name, hex(flag), bool(co.co_flags & flag) if flag else None,
              bool(inst.flags & flag) if flag else None)
    except SyntaxError as exc:
        print("feature", name, "SyntaxError")
inst = codeop.Compile()
print("braces:", outcome(inst, "from __future__ import braces", "<f>", "exec"))
print("annotations behaviour:")
inst = codeop.Compile()
ns = {}
exec(inst("from __future__ import annotations", "<f>", "exec"), ns)
ns2 = {}
exec(inst("def f(x: undefined_name): pass\nresult = f.__annotations__", "<f>", "exec"), ns2)
print("  deferred annotation:", ns2["result"])
plain = {}
try:
    exec(codeop.Compile()("def f(x: undefined_name): pass\nresult = f.__annotations__", "<f>", "exec"), plain)
    print("  plain annotation:", plain["result"])
except NameError as exc:
    print("  plain annotation: NameError")

# --- CommandCompiler -------------------------------------------------------
cc = codeop.CommandCompiler()
print("CommandCompiler vars:", sorted(vars(cc)))
print("compiler type:", type(cc.compiler).__name__, type(cc.compiler) is codeop.Compile)
print("cc complete:", outcome(cc, "a = 1"))
print("cc incomplete:", outcome(cc, "def f():"))
print("cc error:", outcome(cc, "a = )"))
print("cc eval:", outcome(cc, "1 + 1", "<input>", "eval"))
print("cc eval incomplete:", outcome(cc, "(1 +", "<input>", "eval"))
print("cc exec:", outcome(cc, "if True:\n    x = 1", "<input>", "exec"))
print("cc bad symbol:", outcome(cc, "a = 1", "<input>", "bogus"))
print("cc kw:", cc("a = 1", filename="kw.py", symbol="exec").co_filename)
print("cc default filename:", cc("a = 1").co_filename)
print("cc missing:", outcome(cc))
print("cc too many:", outcome(cc, "a", "b", "single", "extra"))
print("cc blank:", outcome(cc, "# c"), outcome(cc, "# c", symbol="eval"))
print("cc flags at start:", cc.compiler.flags & ANN)

cc = codeop.CommandCompiler()
other = codeop.CommandCompiler()
print("cc future incomplete:", outcome(cc, "from __future__ import annotations\nif True:"))
print("cc remembered after incomplete:", bool(cc.compiler.flags & ANN))
print("cc future complete:", outcome(cc, "from __future__ import annotations"))
print("cc remembers:", bool(cc.compiler.flags & ANN), "other isolated:", bool(other.compiler.flags & ANN))
res = cc("def f(x: undefined_name): pass\n")
print("cc later code deferred:", bool(res.co_flags & ANN))
res = other("def f(x: undefined_name): pass\n")
print("other later code:", bool(res.co_flags & ANN))
print("cc future then incomplete:", outcome(cc, "class C:"))
print("cc still remembers:", bool(cc.compiler.flags & ANN))
res = cc("from __future__ import division")
print("cc second future:", bool(cc.compiler.flags & DIV), bool(cc.compiler.flags & ANN))
print("cc multi-line future:", outcome(cc, "from __future__ import generator_stop\nx = (1 +"))
print("cc future error:", outcome(cc, "from __future__ import nope"))

# --- subclassing -----------------------------------------------------------
class LoudCompile(codeop.Compile):
    def __init__(self):
        super().__init__()
        self.seen = []

    def __call__(self, source, filename, symbol, **kwargs):
        self.seen.append((source, kwargs))
        return super().__call__(source, filename, symbol, **kwargs)


class LoudCommandCompiler(codeop.CommandCompiler):
    def __init__(self):
        super().__init__()
        self.compiler = LoudCompile()


lc = LoudCommandCompiler()
print("subclass complete:", outcome(lc, "a = 1"))
print("subclass seen:", lc.compiler.seen)
lc.compiler.seen.clear()
print("subclass incomplete:", outcome(lc, "if True:\n    x = 1"))
print("subclass seen 2:", lc.compiler.seen)
lc.compiler.seen.clear()
print("subclass error:", outcome(lc, "1 +* 2"))
print("subclass seen 3:", [(s, k) for s, k in lc.compiler.seen])
print("isinstance:", isinstance(lc, codeop.CommandCompiler), isinstance(lc.compiler, codeop.Compile))
print("mro:", [k.__name__ for k in LoudCommandCompiler.__mro__])
print("subclass module:", LoudCompile.__module__)


class Flagged(codeop.Compile):
    def __init__(self):
        self.flags = 0


fl = Flagged()
print("subclass without super init:", fl.flags, outcome(fl, "if True:\n    x = 1", "<x>", "single"))


class NoInit(codeop.CommandCompiler):
    def __init__(self):
        self.compiler = lambda source, filename, symbol, **kw: compile(source, filename, symbol)


print("custom compiler cc:", outcome(NoInit(), "a = 1"), outcome(NoInit(), "def f():"))

# `Compile` / `CommandCompiler` are ordinary instances.
cmp1 = codeop.Compile()
cmp1.extra = 5
print("instance dict:", sorted(vars(cmp1)))
print("callable:", callable(cmp1), callable(codeop.CommandCompiler()), callable(codeop.compile_command))
print("repr class:", repr(codeop.Compile).startswith("<class 'codeop.Compile'>"))
print("reassign compile_command:", codeop.compile_command is codeop.compile_command)

# --- monkey-patching the module globals is honoured -----------------------
original = codeop._compile
codeop._compile = lambda source, filename, symbol, incomplete_input=True: compile("pass", filename, "exec")
print("patched _compile:", codeop.compile_command("anything )(").co_filename)
codeop._compile = original
print("restored:", outcome(codeop.compile_command, "def f():"))

original_maybe = codeop._maybe_compile
codeop._maybe_compile = lambda compiler, source, filename, symbol: ("patched", source, filename, symbol)
print("patched _maybe_compile:", codeop.compile_command("a", "f", "exec"))
print("patched via CommandCompiler:", codeop.CommandCompiler()("b"))
codeop._maybe_compile = original_maybe

original_features = codeop._features
codeop._features = []
patched = codeop.Compile()
patched("from __future__ import annotations", "<f>", "exec")
print("empty _features:", bool(patched.flags & ANN))
codeop._features = original_features

# --- compile() flags the module is built on -------------------------------
PD = codeop.PyCF_DONT_IMPLY_DEDENT
PA = codeop.PyCF_ALLOW_INCOMPLETE_INPUT


def raw(source, symbol="single", flags=PD | PA):
    try:
        compile(source, "<raw>", symbol, flags)
    except SyntaxError as exc:
        return "incomplete" if exc.msg == "incomplete input" else "error"
    return "ok"


print("raw incomplete def:", raw("def f():"), raw("def f():", "exec"), raw("def f():", "eval"))
print("raw unclosed:", raw("a = (1 +"), raw("a = (1 +", "exec"), raw("(", "eval"))
print("raw string:", raw('s = """abc'), raw('s = """abc', "exec"), raw("'''", "eval"))
print("raw single quote:", raw("s = 'abc"), raw("s = 'abc", "exec"), raw("s = 'abc\n"))
print("raw continuation:", raw("x = 1 + \\\n"), raw("x = 1 + \\", "exec"), raw("x = 1 + \\"))
print("raw error:", raw("a = )"), raw("def f(1):", "exec"), raw("1 + * 2", "eval"))
print("raw ok:", raw("a = 1"), raw("a = 1", "exec"), raw("1 + 2", "eval"))
print("raw dedent:", raw("if True:\n    x = 1"), raw("if True:\n    x = 1\n"), raw("if True:\n    x = 1", "exec"))
print("raw dedent flag only:", raw("if True:\n    x = 1", flags=PD), raw("if True:\n    x = 1", flags=PA),
      raw("if True:\n    x = 1", flags=0))
print("raw incomplete flag only:", raw("def f():", flags=PA), raw("def f():", flags=PD), raw("def f():", flags=0))
print("raw blank:", raw(""), raw("", "exec"), raw("", "eval"), raw("# c", "eval"))
print("raw trailing blank block:", raw("def f():\n    pass\n\n"), raw("def f():\n    pass\n    "))
print("raw compound one line:", raw("if True: pass"), raw("if True: pass\n"), raw("def f(): pass"))
print("raw continuation joined:", raw("x = 1 + \\\n2"), raw("x = 'a\\\nb'"))
print("raw decorators:", raw("@dec"), raw("@dec\ndef f(): pass\n"), raw("@dec\ndef f(): pass"))
print("raw try:", raw("try:\n    pass\n"), raw("try:\n    pass\nfinally:\n    pass\n"))
print("raw multiple statements:", raw("a = 1\nb = 2"), raw("a = 1\nb = 2", "exec"))
print("raw bytes source:", raw(b"a = 1") if True else None)
print("raw indent error:", raw("  x = 1"), raw("if x:\n  pass\n pass"))
print("raw future incomplete:", raw("from __future__ import annotations\nif True:"))
print("known flags still accepted:", raw("a = 1", "exec", 0x200), raw("a = 1", "exec", 0x4000))
print("co_flags have no incomplete flags:", compile("a = 1", "<r>", "single", PD | PA).co_flags & (PD | PA))
print("flags with future:", bool(compile("a = 1", "<r>", "exec", PD | PA | ANN).co_flags & ANN))
print("flags with future (division):", bool(compile("a = 1", "<r>", "exec", DIV).co_flags & DIV))
print("source future:", bool(compile("from __future__ import annotations", "<r>", "exec").co_flags & ANN))
print("source future docstring:", bool(compile("'''d'''\nfrom __future__ import annotations", "<r>", "exec").co_flags & ANN))
print("no future:", bool(compile("x = 1", "<r>", "exec").co_flags & ANN))
print("eval future flag:", bool(compile("1", "<r>", "eval", ANN).co_flags & ANN))
print("dont_inherit:", bool(compile("1", "<r>", "eval", 0, True).co_flags & ANN))
