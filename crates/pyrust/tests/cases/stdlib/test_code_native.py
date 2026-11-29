"""CPython 3.12 parity tests for the native `code` module (issue #3516)."""

import codeop
import code
import io
import sys
import traceback


class Capture(code.InteractiveInterpreter):
    def __init__(self, locals=None):
        super().__init__(locals)
        self.out = []

    def write(self, data):
        self.out.append(data)

    def text(self):
        return "".join(self.out)


class CaptureConsole(code.InteractiveConsole):
    def __init__(self, locals=None, filename="<console>", inputs=()):
        super().__init__(locals, filename)
        self.out = []
        self.prompts = []
        self.inputs = list(inputs)

    def write(self, data):
        self.out.append(data)

    def raw_input(self, prompt=""):
        self.prompts.append(prompt)
        if not self.inputs:
            raise EOFError
        item = self.inputs.pop(0)
        if isinstance(item, BaseException):
            raise item
        return item

    def text(self):
        return "".join(self.out)


def norm(text):
    """Syntax-error output with the parser's own wording (message, caret) dropped."""
    out = []
    for line in text.splitlines():
        if line.startswith("SyntaxError: "):
            out.append("SyntaxError: ...")
        elif line.startswith("  File ") or line.startswith("Traceback"):
            out.append(line)
    return "\n".join(out) + "\n"


# --- module surface ---------------------------------------------------------
print("__all__:", code.__all__)
print("compile_command is codeop's:", code.compile_command is codeop.compile_command)
print("CommandCompiler is codeop's:", code.CommandCompiler is codeop.CommandCompiler)
print("module attrs:", code.sys is sys, code.traceback is traceback)
print("module doc:", repr(code.__doc__))
for cls in (code.InteractiveInterpreter, code.InteractiveConsole):
    print(cls.__name__, cls.__module__, cls.__qualname__)
    print("  doc:", cls.__doc__.splitlines()[0])
print("bases:", code.InteractiveConsole.__bases__[0] is code.InteractiveInterpreter)
for name in ("runsource", "runcode", "showsyntaxerror", "showtraceback", "write"):
    fn = getattr(code.InteractiveInterpreter, name)
    print(name, fn.__name__, (fn.__doc__ or "").splitlines()[0])
for name in ("resetbuffer", "interact", "push", "raw_input"):
    fn = getattr(code.InteractiveConsole, name)
    print(name, fn.__name__, (fn.__doc__ or "").splitlines()[0])
print("interact doc:", code.interact.__doc__.splitlines()[0])

# --- InteractiveInterpreter: locals ----------------------------------------
ii = code.InteractiveInterpreter()
print("default locals:", ii.locals)
print("compile is CommandCompiler:", type(ii.compile) is codeop.CommandCompiler)
shared = {"k": 1}
print("custom locals identity:", code.InteractiveInterpreter(shared).locals is shared)
print("locals=None keyword:", code.InteractiveInterpreter(locals=None).locals["__name__"])
print("two defaults differ:", code.InteractiveInterpreter().locals is not ii.locals)
console = code.InteractiveConsole()
print("console defaults:", console.filename, console.buffer, console.locals["__name__"])
print("console filename kw:", code.InteractiveConsole(filename="<x>").filename)

# --- runsource: complete / incomplete / error -------------------------------
it = Capture({"base": 10})
print("assign:", it.runsource("x = base + 5"), it.locals["x"])
print("incomplete def:", it.runsource("def mul(a, b):"))
print("incomplete paren:", it.runsource("y = ("))
print("complete def:", it.runsource("def mul(a, b):\n    return a * b\n"))
print("call:", it.runsource("r = mul(6, 7)"), it.locals["r"])
print("blank:", it.runsource(""))
print("comment only:", it.runsource("# just a comment"))
print("exec symbol:", it.runsource("z = 1\nw = 2\n", "<input>", "exec"), it.locals["z"], it.locals["w"])
print("eval symbol:", it.runsource("1 + 1", "<input>", "eval"))
print("__builtins__ installed:", "__builtins__" in it.locals)
print("no output so far:", repr(it.text()))

# expression statements go through sys.displayhook
saved_stdout = sys.stdout
sys.stdout = captured = io.StringIO()
try:
    it.runsource("1 + 2")
    it.runsource("print('hi')")
finally:
    sys.stdout = saved_stdout
print("displayhook:", repr(captured.getvalue()))

# --- syntax errors ----------------------------------------------------------
it = Capture()
print("syntax error:", it.runsource("x = = 1", filename="<bad>"))
print(norm(it.text()), end="")
print("last_type:", sys.last_type is SyntaxError, type(sys.last_value).__name__)
print("last_exc is last_value:", sys.last_exc is sys.last_value)
print("last_traceback is None:", sys.last_traceback is None)

it = Capture()
print("syntax error 2:", it.runsource("def f(:\n  pass", filename="<other>"))
print(norm(it.text()), end="")

it = Capture()
print("overflow/value error:", it.runsource("x = 0x", "<lit>"))
print(norm(it.text()), end="")

# showsyntaxerror stuffs the filename into a (msg, (file, line, off, text)) error
it = Capture()
try:
    raise SyntaxError("custom msg", ("old.py", 4, 3, "a = = b\n"))
except SyntaxError:
    it.showsyntaxerror("stuffed.py")
print(it.text(), end="")
print("last_value filename:", sys.last_value.filename, sys.last_exc is sys.last_value)

it = Capture()
try:
    raise SyntaxError("custom msg", ("old.py", 4, 3, "a = = b\n"))
except SyntaxError:
    it.showsyntaxerror()
print(it.text(), end="")
print("last_value filename (no stuffing):", sys.last_value.filename)

it = Capture()
try:
    raise SyntaxError("odd args")
except SyntaxError:
    it.showsyntaxerror("ignored.py")
print(it.text(), end="")

it = Capture()
try:
    raise SyntaxError("six", ("old.py", 1, 2, "x\n", 1, 2))
except SyntaxError:
    it.showsyntaxerror("six.py")
print(it.text(), end="")

# only a plain SyntaxError is rewritten, not a subclass
class MySyntaxError(SyntaxError):
    pass

it = Capture()
try:
    raise MySyntaxError("sub", ("old.py", 1, 2, "x\n"))
except SyntaxError:
    it.showsyntaxerror("new.py")
print(it.text(), end="")

# non-syntax exception handed to showsyntaxerror
it = Capture()
try:
    raise KeyError("k")
except KeyError:
    it.showsyntaxerror("ignored")
print(it.text(), end="")
print("last_type KeyError:", sys.last_type is KeyError)

# --- runtime errors / showtraceback ------------------------------------------
it = Capture()
print("zero division:", it.runsource("1 / 0", filename="<divzero>"))
print(it.text(), end="")
print("last_type:", sys.last_type is ZeroDivisionError, sys.last_exc is sys.last_value)
print("last_traceback:", type(sys.last_traceback).__name__)

it = Capture()
it.runsource("def boom(n):\n    return 1 // n\n", "<defs>")
it.runsource("def outer():\n    return boom(0)\n", "<defs>")
print("nested:", it.runsource("outer()", "<call>"))
print(it.text(), end="")

it = Capture()
it.runsource("try:\n    raise KeyError('inner')\nexcept KeyError:\n    raise RuntimeError('outer')\n", "<chain>")
chain = it.text()
print("chained:", "During handling of the above exception" in chain, chain.splitlines()[-1])

it = Capture()
it.runsource("name_not_defined", "<nameerr>")
print(it.text(), end="")

# SystemExit propagates; other BaseExceptions are shown
it = Capture()
try:
    it.runsource("raise SystemExit(7)")
    print("SystemExit NOT raised")
except SystemExit as exc:
    print("SystemExit:", exc.code, repr(it.text()))
try:
    it.runcode(compile("import sys; sys.exit('bye')", "<c>", "exec"))
except SystemExit as exc:
    print("SystemExit from runcode:", exc.code)
it = Capture()
print("KeyboardInterrupt shown:", it.runsource("raise KeyboardInterrupt", "<ki>"))
print(it.text(), end="")
it = Capture()
it.runsource("raise GeneratorExit", "<ge>")
print(it.text(), end="")

# runcode directly
it = Capture({"v": 5})
it.runcode(compile("v += 1", "<rc>", "exec"))
print("runcode:", it.locals["v"], repr(it.text()))
it.runcode(compile("1/0", "<rc>", "exec"))
print(it.text(), end="")

# showtraceback outside of an exception handler
it = Capture()
try:
    it.showtraceback()
except AttributeError as exc:
    print("showtraceback outside handler:", type(exc).__name__)

# showtraceback from a user handler: the first frame is stripped
def fail():
    raise ValueError("from user code")

it = Capture()
try:
    fail()
except ValueError:
    it.showtraceback()
print([line.strip() for line in it.text().splitlines() if not line.lstrip().startswith("File ")])
print("last_type:", sys.last_type is ValueError)

# --- sys.excepthook ----------------------------------------------------------
calls = []

def hook(typ, value, tb):
    calls.append((typ.__name__, str(value), tb is not None))

saved_hook = sys.excepthook
try:
    sys.excepthook = hook
    it = Capture()
    it.runsource("raise ValueError('boom')")
    print("hook (runtime):", calls, repr(it.text()))
    del calls[:]
    it.runsource("x = = 1")
    print("hook (syntax):", [(c[0], c[2]) for c in calls], repr(it.text()))
finally:
    sys.excepthook = saved_hook

# --- write ------------------------------------------------------------------
saved_stderr = sys.stderr
sys.stderr = buf = io.StringIO()
try:
    code.InteractiveInterpreter().write("to stderr\n")
    code.InteractiveInterpreter().runsource("1/0", "<err>")
    code.InteractiveInterpreter().runsource("x = =", "<err>")
finally:
    sys.stderr = saved_stderr
print("base write:", norm(buf.getvalue().replace("\r\n", "\n")), end="")

# --- InteractiveConsole: push / resetbuffer ----------------------------------
ns = {}
con = CaptureConsole(ns, filename="<myconsole>")
print("push def:", con.push("def fact(n):"), con.buffer)
print("push if:", con.push("    if n <= 1:"))
print("push ret:", con.push("        return 1"))
print("push ret2:", con.push("    return n * fact(n - 1)"))
print("buffer:", con.buffer)
print("push blank:", con.push(""), con.buffer)
print("push call:", con.push("answer = fact(5)"), ns["answer"])
print("push open:", con.push("x = (1 +"), con.buffer)
print("push close:", con.push("2)"), con.buffer, ns["x"])
con.push("if True:")
con.push("    pass")
con.resetbuffer()
print("resetbuffer:", con.buffer)
print("push syntax error:", con.push("def"), con.buffer)
print("push runtime error:", con.push("1/0"), con.buffer)
print(norm(con.text()), end="")
print("push two statements:", con.push("a = 1; b = 2"), ns["a"], ns["b"])
print("push embedded newline:", con.push("c = 3\n"), ns["c"])
print("filename in traceback:", end=" ")
con.out.clear()
con.push("undefined_name")
print('File "<myconsole>"' in con.text())

# from __future__ persists across push() through CommandCompiler
ns = {}
con = CaptureConsole(ns)
print("future:", con.push("from __future__ import annotations"))
print(con.push("def greet(x: Ghost) -> Other:"), con.push("    return x"), con.push(""))
print("annotations:", ns["greet"].__annotations__, ns["greet"](7))

# --- interact ----------------------------------------------------------------
had = {n: hasattr(sys, n) for n in ("ps1", "ps2")}
saved = {n: getattr(sys, n, None) for n in ("ps1", "ps2")}
try:
    for n in ("ps1", "ps2"):
        if had[n]:
            delattr(sys, n)
    ns = {}
    c = CaptureConsole(
        ns,
        inputs=[
            "a = 21",
            "def dbl(v):",
            "    return v * 2",
            "",
            "b = dbl(a)",
            "pending = (",
            KeyboardInterrupt(),
            "c = b + 1",
            "1/0",
        ],
    )
    c.interact(banner="HI", exitmsg="BYE")
    print("ps defaults:", repr(sys.ps1), repr(sys.ps2))
    print("locals:", ns["a"], ns["b"], ns["c"], c.buffer)
    print("prompts:", c.prompts)
    print("output:", repr(c.text().split("Traceback")[0]), "Traceback" in c.text())

    # banner / exitmsg variants
    for kwargs in (
        dict(banner="", exitmsg=""),
        dict(banner="B"),
        dict(exitmsg="E"),
        dict(banner=123, exitmsg=456),
        dict(banner=None, exitmsg=None),
        dict(banner="", exitmsg="E"),
    ):
        c = CaptureConsole({})
        c.interact(**kwargs)
        out = c.text()
        if kwargs.get("banner") is None:
            lines = out.split("\n")
            print(kwargs, "->", lines[0].startswith("Python "), lines[1:])
        else:
            print(kwargs, "->", repr(out))
    c = CaptureConsole({})
    c.interact()
    out = c.text()
    print("default banner:", out.startswith("Python " + sys.version + " on " + sys.platform + "\n"))
    print("default banner tail:", repr(out[out.index("Type "):]))
    print("subclass name in banner:", end=" ")
    c = type("Fancy", (CaptureConsole,), {})({})
    c.interact()
    print("(Fancy)" in c.text(), c.text().endswith("now exiting Fancy...\n"))

    # prompts follow sys.ps1 / sys.ps2 and a custom ps2
    sys.ps1, sys.ps2 = "P1> ", "P2> "
    c = CaptureConsole({}, inputs=["if 1:", "    pass", "", "x=1"])
    c.interact(banner="", exitmsg="")
    print("custom prompts:", c.prompts)

    # a KeyboardInterrupt raised by push() itself is recovered too
    class Interrupting(CaptureConsole):
        n = 0

        def push(self, line):
            self.n += 1
            if self.n == 2:
                raise KeyboardInterrupt
            return super().push(line)

    c = Interrupting({}, inputs=["a=1", "b=2", "c=3"])
    c.interact(banner="", exitmsg="")
    print("push interrupt:", repr(c.text()), c.prompts)

    # exceptions other than EOFError / KeyboardInterrupt from raw_input propagate
    class Failing(CaptureConsole):
        def raw_input(self, prompt=""):
            raise RuntimeError("no input")

    try:
        Failing({}).interact(banner="", exitmsg="")
    except RuntimeError as exc:
        print("raw_input error:", exc)

    # SystemExit from user code leaves interact()
    c = CaptureConsole({}, inputs=["raise SystemExit(3)", "never = 1"])
    try:
        c.interact(banner="", exitmsg="")
    except SystemExit as exc:
        print("SystemExit leaves interact:", exc.code, c.prompts)

    # module-level interact()
    lines = iter(["z = 99", "w = z + 1"])

    def reader(prompt):
        try:
            return next(lines)
        except StopIteration:
            raise EOFError

    ns = {}
    sys.stderr = err = io.StringIO()
    try:
        code.interact(banner="B", readfunc=reader, local=ns, exitmsg="E")
    finally:
        sys.stderr = saved_stderr
    print("code.interact:", ns["z"], ns["w"], repr(err.getvalue()))

    lines = iter([])
    sys.stderr = err = io.StringIO()
    try:
        code.interact(banner="", readfunc=reader, local={}, exitmsg="")
    finally:
        sys.stderr = saved_stderr
    print("code.interact empty:", repr(err.getvalue()))

    # keyword-only call style
    lines = iter(["q = 5"])
    ns = {}
    sys.stderr = err = io.StringIO()
    try:
        code.interact(readfunc=reader, local=ns, banner="K", exitmsg="X")
    finally:
        sys.stderr = saved_stderr
    print("code.interact kwargs:", ns["q"], repr(err.getvalue()))
finally:
    sys.stderr = saved_stderr
    for n in ("ps1", "ps2"):
        if had[n]:
            setattr(sys, n, saved[n])
        elif hasattr(sys, n):
            delattr(sys, n)

# raw_input uses the builtin input()
saved_stdin = sys.stdin
sys.stdin = io.StringIO("typed line\n")
try:
    got = code.InteractiveConsole().raw_input("")
finally:
    sys.stdin = saved_stdin
print("raw_input:", repr(got))
sys.stdin = io.StringIO("")
try:
    code.InteractiveConsole().raw_input()
except EOFError as exc:
    print("raw_input EOF:", type(exc).__name__)
finally:
    sys.stdin = saved_stdin

# --- subclass hooks ------------------------------------------------------------
class Hooked(code.InteractiveConsole):
    def __init__(self, *args, **kwargs):
        self.log = []
        super().__init__(*args, **kwargs)

    def write(self, data):
        self.log.append(("write", data))

    def runcode(self, codeobj):
        self.log.append(("runcode", type(codeobj).__name__))
        super().runcode(codeobj)

    def showsyntaxerror(self, filename=None):
        self.log.append(("showsyntaxerror", filename))
        super().showsyntaxerror(filename)

    def showtraceback(self):
        self.log.append(("showtraceback",))
        super().showtraceback()

    def resetbuffer(self):
        self.log.append(("resetbuffer",))
        super().resetbuffer()

    def runsource(self, source, filename="<input>", symbol="single"):
        self.log.append(("runsource", source, filename, symbol))
        return super().runsource(source, filename, symbol)

h = Hooked({}, "<hooked>")
h.push("a = 1")
h.push("1/0")
h.push("x = =")
h.push("def f():")
h.push("    pass")
h.push("")
for entry in h.log:
    if entry[0] == "write":
        print("write:", (entry[1].splitlines()[-1] if entry[1].strip() else repr(entry[1])).split(":")[0])
    else:
        print(entry)

# compile attribute replaced per instance
class Never:
    def __call__(self, source, filename, symbol):
        return None

n = Capture()
n.compile = Never()
print("custom compile (incomplete):", n.runsource("x = 1"))

class Boom:
    def __call__(self, source, filename, symbol):
        raise OverflowError("too big")

n.compile = Boom()
print("custom compile (overflow):", n.runsource("x"), repr(n.text()))

class Bad:
    def __call__(self, source, filename, symbol):
        raise TypeError("not caught")

n.compile = Bad()
try:
    n.runsource("x")
except TypeError as exc:
    print("other compile errors propagate:", exc)

# runcode with a non-code object: the error is reported, not raised
it = Capture()
it.runcode(object())
print(it.text().splitlines()[-1].split(":")[0])

# locals that are not a dict are an exec() error, shown as a traceback
it = Capture(locals=[])
it.runsource("x = 1")
print(it.text().splitlines()[-1].split(":")[0])

# --- argument binding ----------------------------------------------------------
for label, thunk in (
    ("runsource()", lambda: code.InteractiveInterpreter().runsource()),
    ("runcode()", lambda: code.InteractiveInterpreter().runcode()),
    ("push()", lambda: code.InteractiveConsole().push()),
    ("write()", lambda: code.InteractiveInterpreter().write()),
    ("runsource bad kw", lambda: code.InteractiveInterpreter().runsource("x", bogus=1)),
    ("too many", lambda: code.InteractiveInterpreter().showtraceback(1)),
    ("InteractiveConsole too many", lambda: code.InteractiveConsole({}, "f", 3)),
    ("interact too many", lambda: code.interact(1, 2, 3, 4, 5)),
):
    try:
        thunk()
    except TypeError as exc:
        print(label, "->", exc)

print("code native parity ok")
