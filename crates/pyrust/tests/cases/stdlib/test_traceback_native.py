# Parity fixture for the native `traceback` port (issue #3547): CPython
# 3.12.3 `Lib/traceback.py` semantics for FrameSummary, StackSummary,
# TracebackException, the module functions, exception groups, SyntaxError
# carets, notes, "Did you mean" suggestions, the lazy generators, the `def`
# argument errors and the module / class layout.
#
# Output is platform-stable: the fixture path is replaced by `<fixture>`,
# formatted tracebacks are printed with repr() (so the harness does not strip
# their `File` lines), and PEP 657 caret-only lines are dropped (PyRust
# tracebacks carry no column positions; explicit FrameSummary columns are
# compared in full).  Nothing is written to the real stderr.
import io
import linecache
import sys
import traceback
import types

FIXTURE = __file__


def norm(text):
    return text.replace(FIXTURE, "<fixture>")


def is_caret(line):
    body = line.strip(" |")
    return bool(body) and set(body) <= set("^~")


def show(label, text):
    print(f"--- {label}")
    for line in norm(text).splitlines():
        if not is_caret(line):
            print("   ", repr(line))


def show_lines(label, lines):
    show(label, "".join(lines))


def attempt(label, fn):
    try:
        result = fn()
    except BaseException as exc:
        print(label, "!!", type(exc).__name__, norm(str(exc)))
        return None
    if isinstance(result, (str, list, tuple)):
        print(label, "->", norm(repr(result)))
    else:
        print(label, "->", type(result).__name__)
    return result


class Capture:
    """Swap sys.stderr for a StringIO while the block runs."""

    def __enter__(self):
        self.saved = sys.stderr
        sys.stderr = self.buf = io.StringIO()
        return self.buf

    def __exit__(self, *exc):
        sys.stderr = self.saved
        return False


# No exception is being handled yet: `sys.exception()` is None.  (Checked
# before any handler re-raises, which leaves a stale handled exception
# behind in PyRust.)
OUTSIDE_FORMAT_EXC = repr(traceback.format_exc())
with Capture() as _err:
    traceback.print_exc()
OUTSIDE_PRINT_EXC = repr(_err.getvalue())


# ── 1. module layout ──────────────────────────────────────────────────────────
print("== layout ==")
print("__all__:", traceback.__all__)
print("namespace:", [k for k in vars(traceback) if not k.startswith("__")])
for cls_name in ("FrameSummary", "StackSummary", "TracebackException",
                 "_ExceptionPrintContext", "_Sentinel"):
    cls = getattr(traceback, cls_name)
    print(cls_name, [k for k in vars(cls) if k not in ("__dict__", "__weakref__")])
print("mro:", [c.__name__ for c in traceback.StackSummary.__mro__])
print("hash:", traceback.FrameSummary.__hash__, traceback.TracebackException.__hash__)
print("slots:", traceback.FrameSummary.__slots__)
print("module doc:", traceback.__doc__)
for name in ("format_exc", "print_exc", "walk_tb", "extract_stack", "clear_frames"):
    print("doc", name, repr(getattr(traceback, name).__doc__))
print("doc FrameSummary:", traceback.FrameSummary.__doc__.splitlines()[0])
print("doc StackSummary:", traceback.StackSummary.__doc__)
print("doc TracebackException:", traceback.TracebackException.__doc__.splitlines()[0])
print("doc format:", traceback.StackSummary.format.__doc__.splitlines()[0])
print("doc te.format:", traceback.TracebackException.format.__doc__.splitlines()[0])
print("constants:", traceback._RECURSIVE_CUTOFF, traceback._WIDE_CHAR_SPECIFIERS,
      traceback._MAX_CANDIDATE_ITEMS, traceback._MAX_STRING_SIZE,
      traceback._MOVE_COST, traceback._CASE_COST)
print("messages:", repr(traceback._cause_message), repr(traceback._context_message))
print("modules:", traceback.sys is sys, traceback.linecache is linecache,
      traceback.collections.__name__, traceback.itertools.__name__,
      traceback.textwrap.__name__, traceback.suppress.__name__)
print("sentinel:", repr(traceback._sentinel), type(traceback._sentinel).__name__)
print("anchors:", traceback._Anchors._fields, traceback._Anchors._field_defaults,
      traceback._Anchors(1, 2))


# ── 2. FrameSummary ───────────────────────────────────────────────────────────
print("== FrameSummary ==")
fs = traceback.FrameSummary("demo.py", 12, "fn", line="   x = 1 + 2  \n",
                            locals={"x": 3, "s": "hi"})
print(repr(fs), fs.filename, fs.lineno, fs.name, repr(fs.line), fs.locals)
print("raw:", repr(fs._line), repr(fs._original_line), fs.end_lineno, fs.colno, fs.end_colno)
print("tuple:", len(fs), fs[0], fs[1], fs[2], fs[3], fs[-1], fs[1:3], list(fs))
filename, lineno, name, line = fs
print("unpacked:", filename, lineno, name, line)
print("eq tuple:", fs == ("demo.py", 12, "fn", "x = 1 + 2"), fs == ("demo.py", 12, "fn", "x"))
print("eq fs:", fs == traceback.FrameSummary("demo.py", 12, "fn", locals={"x": 3, "s": "hi"}),
      fs == traceback.FrameSummary("demo.py", 12, "fn"),
      fs != traceback.FrameSummary("demo.py", 13, "fn", locals={"x": 3, "s": "hi"}))
print("eq other:", fs == 5, fs != "x", fs.__eq__(5))
attempt("getitem 4", lambda: fs[4])
attempt("getitem str", lambda: fs["a"])
attempt("hash", lambda: hash(fs))
attempt("no dict", lambda: fs.__dict__)
attempt("set unknown", lambda: setattr(fs, "other", 1))
fs.lineno = 99
print("mutated repr:", repr(fs))


class BadRepr:
    def __repr__(self):
        raise RuntimeError("no repr")


print("locals reprs:", traceback.FrameSummary("f", 1, "n", locals={"a": BadRepr(), "b": [1, (2,)]}).locals)
print("empty locals:", traceback.FrameSummary("f", 1, "n", locals={}).locals)
print("lineno None:", traceback.FrameSummary("f", None, "n").line)
print("lineno 0:", repr(traceback.FrameSummary("f", 0, "n").line))
print("missing file:", repr(traceback.FrameSummary("no_such_file_tbnative.py", 3, "n").line))

# The line is looked up lazily from linecache (this file).
LOOKUP_LINE = sys._getframe().f_lineno
lazy = traceback.FrameSummary(FIXTURE, LOOKUP_LINE, "<module>", lookup_line=False)
print("lazy before:", lazy._line)
print("lazy line:", lazy.line)
print("lazy after:", repr(lazy._line))


class FakeLinecache:
    @staticmethod
    def getline(filename, lineno):
        return f"  fake {filename}:{lineno}  \n"


traceback.linecache = FakeLinecache
try:
    print("patched linecache:", repr(traceback.FrameSummary("zz.py", 7, "n").line))
finally:
    traceback.linecache = linecache


class MyFrameSummary(traceback.FrameSummary):
    @property
    def line(self):
        return "always this"


mine = MyFrameSummary("m.py", 1, "m")
print("subclass:", repr(mine), mine.line, list(mine), mine == ("m.py", 1, "m", "always this"))


# ── 3. StackSummary ───────────────────────────────────────────────────────────
print("== StackSummary ==")
ss = traceback.StackSummary.from_list([
    ("a.py", 10, "outer", "middle()"),
    traceback.FrameSummary("b.py", 20, "middle", line="inner()", locals={"k": [1, 2], "a": "z"}),
    ["c.py", 30, "inner", None],
])
print("type:", type(ss).__name__, len(ss), [f.name for f in ss])
show_lines("from_list format", ss.format())
attempt("from_list bad", lambda: traceback.StackSummary.from_list([("a.py", 1)]))
attempt("from_list int", lambda: traceback.StackSummary.from_list([5]))

for n in (3, 4, 5, 10):
    folded = traceback.StackSummary.from_list([("r.py", 5, "rec", "rec()")] * n).format()
    print("fold", n, len(folded), repr(folded[-1]))
mixed = traceback.StackSummary.from_list(
    [("r.py", 5, "rec", "rec()")] * 6 + [("r.py", 9, "other", "x")] + [("r.py", 5, "rec", "rec()")] * 4
).format()
show_lines("fold mixed", mixed)


class SkippingSummary(traceback.StackSummary):
    def format_frame_summary(self, frame_summary):
        if frame_summary.name == "skip":
            return None
        return f"<{frame_summary.name}:{frame_summary.lineno}>\n"


skipping = SkippingSummary.from_list([("s.py", 1, "keep", None), ("s.py", 2, "skip", None)])
print("from_list on subclass:", type(skipping).__name__)
skipping = SkippingSummary()
skipping.extend(traceback.StackSummary.from_list([("s.py", 1, "keep", None), ("s.py", 2, "skip", None),
                                                  ("s.py", 3, "last", None)]))
print("subclass format:", skipping.format())

carets = [
    traceback.FrameSummary("c.py", 1, "binop", line="x = a + b\n", colno=4, end_colno=9, end_lineno=1),
    traceback.FrameSummary("c.py", 2, "pow", line="    y = (a) ** (b)\n", colno=8, end_colno=18, end_lineno=2),
    traceback.FrameSummary("c.py", 3, "sub", line="y = data[1]\n", colno=4, end_colno=11, end_lineno=3),
    traceback.FrameSummary("c.py", 4, "call", line="foo(bar)\n", colno=0, end_colno=8, end_lineno=4),
    traceback.FrameSummary("c.py", 5, "part", line="z = foo(bar) + 1\n", colno=4, end_colno=12, end_lineno=5),
    traceback.FrameSummary("c.py", 6, "multi", line="  foo(a,\n", colno=2, end_colno=9, end_lineno=7),
    traceback.FrameSummary("c.py", 8, "multi2", line="q = foo(a,\n", colno=4, end_colno=99, end_lineno=9),
    traceback.FrameSummary("c.py", 10, "wide", line="s = '漢字' + x\n", colno=4,
                           end_colno=len("s = '漢字' + x".encode()), end_lineno=10),
    traceback.FrameSummary("c.py", 11, "nocol", line="w = 1 / 0\n", colno=None, end_colno=3, end_lineno=11),
]
for summary in carets:
    print("caret", summary.name, traceback.StackSummary.from_list([summary]).format())


def tb_inner(val):
    local_inner = val * 2
    raise ValueError(f"boom {local_inner}")


def tb_middle(val):
    return tb_inner(val + 1)


def tb_outer(val):
    return tb_middle(val + 10)


def catch(fn, *args):
    try:
        fn(*args)
    except BaseException as exc:
        return exc
    raise AssertionError("no exception")


boom = catch(tb_outer, 5)
tb = boom.__traceback__
print("walk_tb:", type(traceback.walk_tb(tb)).__name__,
      [(f.f_code.co_name, n) for f, n in traceback.walk_tb(tb)])
full = list(traceback._walk_tb_with_full_positions(tb))
print("full positions:", [(f.f_code.co_name, pos[0]) for f, pos in full])
extracted = traceback.extract_tb(tb)
print("extract_tb:", type(extracted).__name__, [(f.name, f.lineno, f.line) for f in extracted])
print("extract_tb limits:", [f.name for f in traceback.extract_tb(tb, limit=2)],
      [f.name for f in traceback.extract_tb(tb, limit=-2)],
      len(traceback.extract_tb(tb, limit=0)), [f.name for f in traceback.extract_tb(tb, limit=True)])
sys.tracebacklimit = 2
print("tracebacklimit 2:", [f.name for f in traceback.extract_tb(tb)])
sys.tracebacklimit = -5
print("tracebacklimit -5:", len(traceback.extract_tb(tb)))
del sys.tracebacklimit
attempt("limit float", lambda: traceback.extract_tb(tb, limit=1.5))
attempt("limit str", lambda: traceback.extract_tb(tb, limit="x"))
show_lines("format_tb", traceback.format_tb(tb))
print("format_tb == format_list:", traceback.format_tb(tb) == traceback.format_list(extracted))
buf = io.StringIO()
traceback.print_tb(tb, limit=-1, file=buf)
show("print_tb limit=-1", buf.getvalue())
buf = io.StringIO()
traceback.print_list(extracted, file=buf)
print("print_list == format:", buf.getvalue() == "".join(extracted.format()))

with_locals = traceback.StackSummary.extract(traceback.walk_tb(tb), capture_locals=True)
print("capture_locals:", [f.locals for f in with_locals][1:])
show_lines("capture_locals format", with_locals.format()[1:])
no_lines = traceback.StackSummary.extract(traceback.walk_tb(tb), lookup_lines=False)
print("lookup_lines=False:", [f._line for f in no_lines], [f.line for f in no_lines])
limited = traceback.StackSummary.extract(traceback.walk_tb(tb), limit=1)
print("extract limit:", [f.name for f in limited])
sub_extract = SkippingSummary.extract(traceback.walk_tb(tb))
print("subclass extract:", type(sub_extract).__name__, sub_extract.format())


class FrameIter:
    """A user iterator: its StopIteration is handled by the native loop."""

    def __init__(self):
        self.n = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.n += 1
        if self.n > 2:
            raise StopIteration
        return ("it.py", self.n, "f", "x")


print("user iterator:", traceback.format_list(FrameIter()))
print("no leaked frames:", [f.name for f in traceback.extract_tb(catch(tb_inner, 0).__traceback__)])
attempt("extract bad item", lambda: traceback.StackSummary.extract([(1, 2, 3)]))
attempt("extract bad frame", lambda: traceback.StackSummary.extract([(5, 1)]))
attempt("extended bad positions", lambda: traceback.StackSummary._extract_from_extended_frame_gen(
    [(sys._getframe(), (1, 2))]))


# ── 4. stacks ─────────────────────────────────────────────────────────────────
print("== stacks ==")


def stack_names(stack):
    return [(f.name, f.lineno) for f in stack]


def s3():
    walked_direct = []
    for frame, lineno in traceback.walk_stack(None):
        walked_direct.append(frame.f_code.co_name)
    via_extract = traceback.StackSummary.extract(traceback.walk_stack(None))
    explicit = [frame.f_code.co_name for frame, _ in traceback.walk_stack(sys._getframe())]
    print("walk_stack direct:", walked_direct)
    print("walk_stack via extract:", [f.name for f in via_extract])
    print("walk_stack explicit:", explicit)
    print("extract_stack:", stack_names(traceback.extract_stack()))
    print("extract_stack limit:", stack_names(traceback.extract_stack(limit=2)))
    print("extract_stack f:", stack_names(traceback.extract_stack(sys._getframe(1), limit=-1)))
    show_lines("format_stack", traceback.format_stack(limit=2))
    buf = io.StringIO()
    traceback.print_stack(limit=1, file=buf)
    show("print_stack", buf.getvalue())
    with Capture() as err:
        traceback.print_stack(sys._getframe(1), limit=1)
    show("print_stack stderr", err.getvalue())


def s2():
    s3()


def s1():
    s2()


s1()
gen = traceback.walk_stack(sys._getframe())
print("walk_stack lazy:", type(gen).__name__, next(gen)[0].f_code.co_name)
gen.close()
print("closed:", list(gen))


# ── 5. chained exceptions ─────────────────────────────────────────────────────
print("== chaining ==")
try:
    try:
        raise ValueError("root cause")
    except ValueError as e1:
        raise RuntimeError("wrapper") from e1
except RuntimeError as exc:
    chained_cause = exc
show_lines("cause", traceback.format_exception(chained_cause))
print("3-arg == 1-arg:", traceback.format_exception(
    type(chained_cause), chained_cause, chained_cause.__traceback__) == traceback.format_exception(chained_cause))
show_lines("cause chain=False", traceback.format_exception(chained_cause, chain=False))
show_lines("cause limit=0", traceback.format_exception(chained_cause, limit=0))

try:
    try:
        raise KeyError("orig")
    except KeyError:
        raise RuntimeError("during handling")
except RuntimeError as exc:
    chained_context = exc
show_lines("context", traceback.format_exception(chained_context))

try:
    try:
        raise KeyError("hidden")
    except KeyError:
        raise RuntimeError("clean") from None
except RuntimeError as exc:
    suppressed = exc
show_lines("suppressed", traceback.format_exception(suppressed))
te_full = traceback.TracebackException.from_exception(suppressed)
te_compact = traceback.TracebackException.from_exception(suppressed, compact=True)
print("compact context:", te_full.__context__ is None, te_compact.__context__ is None,
      te_full.__suppress_context__)
show_lines("suppressed non-compact format", te_full.format())

both = RuntimeError("both")
both.__cause__ = ValueError("the cause")
both.__context__ = KeyError("the context")
te_both = traceback.TracebackException(type(both), both, None)
te_both_compact = traceback.TracebackException(type(both), both, None, compact=True)
print("both:", te_both.__context__ is not None, te_both_compact.__context__ is None)
show_lines("both", te_both.format())

cyc_a = ValueError("a")
cyc_b = RuntimeError("b")
cyc_a.__context__ = cyc_b
cyc_b.__context__ = cyc_a
show_lines("cycle", traceback.format_exception(cyc_a))
self_cause = ValueError("self")
self_cause.__cause__ = self_cause
show_lines("self cause", traceback.format_exception(self_cause))

deep = ValueError("level 0")
for i in range(1, 6):
    nxt = ValueError(f"level {i}")
    nxt.__context__ = deep
    deep = nxt
print("deep chain:", "".join(traceback.format_exception(deep)).count("During handling"))


# ── 6. format_exception / print_exception forms ──────────────────────────────
print("== forms ==")
attempt("format_exception None", lambda: traceback.format_exception(None))
attempt("format_exception value only", lambda: traceback.format_exception(ValueError, ValueError("x")))
attempt("format_exception tb only", lambda: traceback.format_exception(ValueError, tb=None))
attempt("format_exception 3-arg None", lambda: traceback.format_exception(None, None, None))
attempt("format_exception int", lambda: traceback.format_exception(123))
attempt("format_exception exc instance", lambda: traceback.format_exception(ValueError("v"), None, None))
attempt("format_exception mismatched", lambda: traceback.format_exception(KeyError, ValueError("v"), None))
buf = io.StringIO()
traceback.print_exception(chained_cause, file=buf, chain=False, limit=1)
show("print_exception", buf.getvalue())
buf = io.StringIO()
traceback.print_exception(type(boom), boom, boom.__traceback__, -1, buf)
show("print_exception positional", buf.getvalue())
with Capture() as err:
    traceback.print_exception(boom)
show("print_exception stderr", err.getvalue())


class Recorder:
    def __init__(self):
        self.calls = []

    def write(self, text):
        self.calls.append(text)


rec = Recorder()
traceback.print_exception(ValueError("rec"), file=rec)
print("print_exception writes:", rec.calls)
rec = Recorder()
traceback.print_list([("a.py", 1, "f", "pass")], file=rec)
print("print_list writes:", rec.calls)


# ── 7. format_exception_only ──────────────────────────────────────────────────
print("== exception only ==")
print("1-arg:", traceback.format_exception_only(ValueError("bad")))
print("empty:", traceback.format_exception_only(ValueError()))
print("2-arg:", traceback.format_exception_only(ValueError, ValueError("bad")))
print("2-arg mismatch:", traceback.format_exception_only(KeyError, ValueError("bad")))
print("None:", traceback.format_exception_only(None))
print("None None:", traceback.format_exception_only(None, None))
attempt("not an exception", lambda: traceback.format_exception_only(int, 5))
print("value None:", traceback.format_exception_only(ValueError, None))
print("keyerror:", traceback.format_exception_only(KeyError("k")))
print("multi-arg:", traceback.format_exception_only(ValueError(1, "two")))


class Custom(Exception):
    pass


class Outer:
    class Inner(Exception):
        pass


class Moduled(Exception):
    __module__ = "pkg.mod"


class BadModule(Exception):
    pass


BadModule.__module__ = 5


class FailingStr(Exception):
    def __str__(self):
        raise RuntimeError("cannot str")


class InterruptStr(Exception):
    def __str__(self):
        raise KeyboardInterrupt


print("custom:", traceback.format_exception_only(Custom("hello")))
print("qualname:", traceback.format_exception_only(Outer.Inner("nested")))
print("module:", traceback.format_exception_only(Moduled("m")))
print("bad module:", traceback.format_exception_only(BadModule("b")))
print("failing str:", traceback.format_exception_only(FailingStr()))
print("interrupt str:", traceback.format_exception_only(InterruptStr()))
print("builtin module path:", traceback.format_exception_only(io.UnsupportedOperation("u")))

syntax_cases = [
    ("plain", SyntaxError("invalid syntax", ("sample.py", 4, 9, "    x = !\n"))),
    ("span", SyntaxError("bad span", ("sample.py", 2, 5, "    abcd\n", 2, 9))),
    ("end 0", SyntaxError("end zero", ("s.py", 1, 3, "abcdef\n", 1, 0))),
    ("end -1", SyntaxError("end minus", ("s.py", 1, 3, "abcdef\n", 1, -1))),
    ("same end", SyntaxError("same", ("s.py", 1, 3, "abcdef\n", 1, 3))),
    ("tabs", SyntaxError("tabs", ("s.py", 1, 5, "\tab\tcd\n", 1, 7))),
    ("formfeed", SyntaxError("ff", ("s.py", 1, 4, " \f x\n"))),
    ("offset 0", SyntaxError("zero", ("s.py", 1, 0, "abc\n"))),
    ("offset past", SyntaxError("past", ("s.py", 1, 9, "abc\n"))),
    ("no text", SyntaxError("no text", ("s.py", 3, 1, None))),
    ("no offset", SyntaxError("no offset", ("s.py", 3, None, "abc\n"))),
    ("no lineno", SyntaxError("oops", ("onlyfile.py", None, None, None))),
    ("no filename", SyntaxError("anon", (None, 5, 1, "x\n"))),
    ("empty filename", SyntaxError("anon", ("", 5, 1, "x\n"))),
    ("no msg", SyntaxError(None, ("s.py", 1, 1, "x\n"))),
    ("bare", SyntaxError()),
    ("msg only", SyntaxError("just a message")),
    ("indentation", IndentationError("unexpected indent", ("i.py", 2, 5, "    pass\n"))),
    ("tab error", TabError("inconsistent", ("t.py", 3, 2, "\tpass\n"))),
    ("crlf text", SyntaxError("crlf", ("s.py", 1, 2, "ab\r\n"))),
    ("multi-line text", SyntaxError("ml", ("s.py", 1, 2, "ab\ncd\n"))),
]
for label, exc in syntax_cases:
    print("syntax", label, traceback.format_exception_only(exc))


class CustomSyntax(SyntaxError):
    pass


print("syntax subclass:", traceback.format_exception_only(CustomSyntax("sub", ("x.py", 1, 1, "z\n"))))
weird = SyntaxError("weird", ("w.py", 1, 1, "abc\n"))
weird.text = 5
weird_lines = traceback.TracebackException.from_exception(weird).format_exception_only()
print("syntax weird first:", next(weird_lines))
attempt("syntax weird rest", lambda: list(weird_lines))
weird.text = "abc\n"
weird.offset = "1"
attempt("syntax weird offset", lambda: traceback.format_exception_only(weird))

ne = KeyError("missing")
ne.add_note("first note")
ne.add_note("line one\nline two")
ne.__notes__.append(42)
print("notes:", traceback.format_exception_only(ne))
tuple_notes = ValueError("t")
tuple_notes.__notes__ = ("a", "b")
print("tuple notes:", traceback.format_exception_only(tuple_notes))
str_notes = ValueError("s")
str_notes.__notes__ = "not a list"
print("str notes:", traceback.format_exception_only(str_notes))
bytes_notes = ValueError("b")
bytes_notes.__notes__ = b"raw"
print("bytes notes:", traceback.format_exception_only(bytes_notes))
int_notes = ValueError("i")
int_notes.__notes__ = 7
print("int notes:", traceback.format_exception_only(int_notes))
bad_note = ValueError("bn")
bad_note.__notes__ = [FailingStr()]
print("failing note:", traceback.format_exception_only(bad_note))


class NotesProperty(Exception):
    @property
    def __notes__(self):
        raise RuntimeError("no notes here")


print("notes property:", traceback.format_exception_only(NotesProperty("np")))


class NotesAttr(Exception):
    @property
    def __notes__(self):
        raise AttributeError("no notes attr")


print("notes attribute error:", traceback.format_exception_only(NotesAttr("na")))
syntax_note = SyntaxError("with note", ("n.py", 1, 1, "q\n"))
syntax_note.add_note("syntax note")
print("syntax note:", traceback.format_exception_only(syntax_note))


# ── 8. format_exc / print_exc / print_last ───────────────────────────────────
print("== current exception ==")
print("format_exc outside (start):", OUTSIDE_FORMAT_EXC, OUTSIDE_PRINT_EXC)
try:
    tb_outer(1)
except ValueError:
    show("format_exc inside", traceback.format_exc())
    show("format_exc limit", traceback.format_exc(limit=1))
    buf = io.StringIO()
    traceback.print_exc(limit=-1, file=buf)
    show("print_exc file", buf.getvalue())
    try:
        raise KeyError("nested")
    except KeyError:
        show("format_exc nested", traceback.format_exc())
        show("format_exc nested no chain", traceback.format_exc(chain=False))

for name in ("last_exc", "last_type", "last_value", "last_traceback"):
    if hasattr(sys, name):
        delattr(sys, name)
attempt("print_last none", lambda: traceback.print_last())
sys.last_exc = boom
with Capture() as err:
    traceback.print_last()
print("print_last (3.12.3 positional arguments):", repr(err.getvalue()))
attempt("print_last file", lambda: traceback.print_last(file=io.StringIO()))
del sys.last_exc
sys.last_type, sys.last_value, sys.last_traceback = type(boom), boom, boom.__traceback__
with Capture() as err:
    traceback.print_last(limit=1)
print("print_last legacy:", repr(norm(err.getvalue()).splitlines()[0]))
del sys.last_type, sys.last_value, sys.last_traceback


# ── 9. TracebackException ─────────────────────────────────────────────────────
print("== TracebackException ==")
try:
    raise TypeError("bad type")
except TypeError as exc:
    exc.add_note("extra context")
    te1 = traceback.TracebackException.from_exception(exc)
    te2 = traceback.TracebackException(type(exc), exc, exc.__traceback__)
    te3 = traceback.TracebackException.from_exception(exc, limit=0)
print("vars:", list(vars(te1)))
print("attrs:", te1.exc_type.__name__, str(te1), te1._str, te1.__notes__,
      te1.__suppress_context__, te1.__cause__, te1.__context__, te1.exceptions,
      te1.max_group_width, te1.max_group_depth, type(te1.stack).__name__, len(te1.stack))
print("eq:", te1 == te2, te1 == te3, te1 != te3, te1 == 5, te1.__eq__(5))
attempt("hash te", lambda: hash(te1))
gen = te1.format()
print("format is lazy:", type(gen).__name__, repr(norm(next(gen))))
show_lines("format rest", list(gen))
only = te1.format_exception_only()
print("format_exception_only:", type(only).__name__, list(only))
buf = io.StringIO()
te1.print(file=buf)
print("print == format:", buf.getvalue() == "".join(te1.format()))
with Capture() as err:
    te1.print(chain=False)
print("print stderr:", err.getvalue() == "".join(te1.format(chain=False)))
gen = te1.format()
next(gen)
gen.close()
print("closed format:", list(gen))
gen = te1.format()
next(gen)
attempt("throw format", lambda: gen.throw(ValueError("thrown")))
print("after throw:", list(gen))
attempt("send fresh", lambda: te1.format().send(1))

te_syntax = traceback.TracebackException.from_exception(
    SyntaxError("msg", ("f.py", 3, 2, "abc\n", 4, 5)))
print("syntax attrs:", te_syntax.filename, repr(te_syntax.lineno), repr(te_syntax.end_lineno),
      repr(te_syntax.text), te_syntax.offset, te_syntax.end_offset, te_syntax.msg)
print("syntax vars:", list(vars(te_syntax)))
print("none te:", list(traceback.TracebackException(None, None, None).format()))
te_locals = traceback.TracebackException.from_exception(boom, capture_locals=True)
print("te capture_locals:", [f.locals for f in te_locals.stack][1:])
te_nolines = traceback.TracebackException.from_exception(boom, lookup_lines=False)
print("te lookup_lines=False:", [f._line for f in te_nolines.stack])
print("te limit:", [f.name for f in traceback.TracebackException.from_exception(boom, limit=-1).stack])
seen = set()
te_seen = traceback.TracebackException(type(chained_cause), chained_cause, None, _seen=seen)
print("explicit _seen:", len(seen), hasattr(te_seen, "__cause__"), hasattr(te_seen, "exceptions"))


class LineOnly(traceback.TracebackException):
    def format_exception_only(self):
        yield f"custom only for {self.exc_type.__name__}\n"


show_lines("subclass override", LineOnly.from_exception(chained_cause).format())
print("subclass from_exception:", type(LineOnly.from_exception(boom)).__name__,
      type(LineOnly.from_exception(chained_cause).__cause__).__name__)


class MyContext(traceback._ExceptionPrintContext):
    def emit(self, text_gen, margin_char=None):
        for line in super().emit(text_gen, margin_char):
            yield "> " + line


show_lines("custom _ctx", te1.format(_ctx=MyContext()))
ctx = traceback._ExceptionPrintContext()
print("ctx:", ctx.seen, ctx.exception_group_depth, ctx.need_close, repr(ctx.indent()))
ctx.exception_group_depth = 2
print("ctx emit:", list(ctx.emit("a\nb\n")), list(ctx.emit(["x\n", "y"], "+")),
      list(ctx.emit("")), repr(ctx.indent()))
print("ctx emit depth 0:", list(traceback._ExceptionPrintContext().emit("a\n\nb")))


# ── 10. suggestions ───────────────────────────────────────────────────────────
print("== suggestions ==")


def name_error_local():
    counter_value = 1
    return counter_valeu  # noqa: F821


def name_error_stdlib():
    return fractions.Fraction(1)  # noqa: F821


def name_error_far():
    return zzzzqqqq_not_anywhere  # noqa: F821


class Holder:
    def __init__(self):
        self.alpha_beta = 1

    def method(self):
        return alpha_beta  # noqa: F821


for label, fn in [("local", name_error_local), ("stdlib", name_error_stdlib),
                  ("far", name_error_far), ("self attr", Holder().method)]:
    exc = catch(fn)
    print("NameError", label, traceback.format_exception_only(exc))
    print("   te str:", str(traceback.TracebackException.from_exception(exc)))

holder = Holder()
attr_exc = catch(lambda: holder.alpha_btea)
print("AttributeError:", traceback.format_exception_only(attr_exc))
attr_exc = catch(lambda: holder.completely_unrelated_name)
print("AttributeError far:", traceback.format_exception_only(attr_exc))

fake_module = types.ModuleType("tbnative_fake_mod")
fake_module.target_function = 1
sys.modules["tbnative_fake_mod"] = fake_module
import_exc = ImportError("cannot import name 'target_functoin'", name="tbnative_fake_mod")
import_exc.name_from = "target_functoin"
print("ImportError:", traceback.format_exception_only(import_exc))
missing_mod = ImportError("x", name="tbnative_no_such_module")
missing_mod.name_from = "thing"
print("ImportError missing module:", traceback.format_exception_only(missing_mod))
del sys.modules["tbnative_fake_mod"]
print("NameError no tb:", traceback.format_exception_only(NameError("n", name="counter_valeu")))
long_name = NameError("long", name="x" * 41)
print("NameError long:", traceback.format_exception_only(long_name))
print("compute:", traceback._compute_suggestion_error(attr_exc, None, "alpha_btea"),
      traceback._compute_suggestion_error(attr_exc, None, None),
      traceback._compute_suggestion_error(attr_exc, None, 5))
attempt("compute assert", lambda: traceback._compute_suggestion_error(ValueError(), None, "x"))
print("levenshtein:", traceback._levenshtein_distance("kitten", "sitting", 100),
      traceback._levenshtein_distance("abc", "abc", 1),
      traceback._levenshtein_distance("abc", "ABC", 100),
      traceback._levenshtein_distance("", "abcd", 100),
      traceback._levenshtein_distance("a" * 45, "b" * 45, 3),
      traceback._levenshtein_distance("ab", "abcdefgh", 3),
      traceback._levenshtein_distance(["x", "y"], ["x", "z"], 10))
print("substitution:", traceback._substitution_cost("a", "A"), traceback._substitution_cost("a", "a"),
      traceback._substitution_cost("a", "b"))


# ── 11. exception groups ──────────────────────────────────────────────────────
print("== groups ==")
flat = ExceptionGroup("top", [ValueError("v1"), TypeError("t2")])
show_lines("flat", traceback.format_exception(flat))
print("flat only:", traceback.format_exception_only(flat))
nested = ExceptionGroup("outer", [KeyError("k"), ExceptionGroup("inner", [RuntimeError("r1"), ValueError("r2")])])
show_lines("nested", traceback.format_exception(nested))
try:
    try:
        raise ValueError("inside")
    except ValueError as inside:
        raise ExceptionGroup("raised group", [inside, TypeError("plain")])
except ExceptionGroup as exc:
    raised_group = exc
show_lines("raised", traceback.format_exception(raised_group))
show_lines("raised no chain", traceback.format_exception(raised_group, chain=False))
caused = RuntimeError("member")
caused.__cause__ = KeyError("member cause")
caused_group = BaseExceptionGroup("with causes", [caused, KeyboardInterrupt()])
show_lines("member causes", traceback.format_exception(caused_group))
wide = ExceptionGroup("wide", [ValueError(str(i)) for i in range(5)])
show_lines("width 2", traceback.TracebackException.from_exception(wide, max_group_width=2).format())
show_lines("width 4", traceback.TracebackException.from_exception(wide, max_group_width=4).format())
deep_group = ExceptionGroup("d1", [ExceptionGroup("d2", [ExceptionGroup("d3", [ValueError("leaf")])])])
show_lines("depth 1", traceback.TracebackException.from_exception(deep_group, max_group_depth=1).format())
show_lines("depth 0", traceback.TracebackException.from_exception(deep_group, max_group_depth=0).format())
noted_group = ExceptionGroup("noted", [ValueError("n")])
noted_group.add_note("group note")
show_lines("group note", traceback.format_exception(noted_group))
te_group = traceback.TracebackException.from_exception(nested)
print("group attrs:", len(te_group.exceptions), type(te_group.exceptions[1]).__name__,
      len(te_group.exceptions[1].exceptions), te_group.exceptions[0].exceptions)
in_context = RuntimeError("after group")
in_context.__context__ = flat
show_lines("group as context", traceback.format_exception(in_context))
group_ctx = ExceptionGroup("g", [ValueError("x")])
group_ctx.__context__ = KeyError("before group")
show_lines("group with context", traceback.format_exception(group_ctx))


# ── 12. recursion folding in a real traceback ────────────────────────────────
print("== recursion ==")


def recurse(n):
    if n == 0:
        raise ValueError("bottom")
    return recurse(n - 1)


rec_exc = catch(recurse, 30)
rec_lines = traceback.format_exception(rec_exc)
show_lines("recursion", rec_lines)
print("recursion frames:", len(traceback.extract_tb(rec_exc.__traceback__)))


# ── 13. clear_frames ──────────────────────────────────────────────────────────
print("== clear_frames ==")


def clear_inner():
    secret = "clear_me"
    raise RuntimeError(secret)


cleared = catch(clear_inner)
print("before:", sorted(cleared.__traceback__.tb_next.tb_frame.f_locals))
traceback.clear_frames(cleared.__traceback__)
print("after:", sorted(cleared.__traceback__.tb_next.tb_frame.f_locals))
try:
    raise ValueError("running")
except ValueError as exc:
    traceback.clear_frames(exc.__traceback__)
    print("running frame kept:", "exc" in sys._getframe().f_locals)
attempt("clear_frames None", lambda: traceback.clear_frames(None))
attempt("clear_frames int", lambda: traceback.clear_frames(5))


# ── 14. private helpers ───────────────────────────────────────────────────────
print("== helpers ==")
print("byte offsets:", [traceback._byte_offset_to_character_offset("aé€b", n) for n in range(-2, 9)])
print("display width:", traceback._display_width("a漢b字", 3), traceback._display_width("abc", 2),
      traceback._display_width("abc", "x"), traceback._display_width("ａｂ", -1))
print("anchors:", traceback._extract_caret_anchors_from_line_segment("a + b"),
      traceback._extract_caret_anchors_from_line_segment("a[1]"),
      traceback._extract_caret_anchors_from_line_segment("x [ 1 ] "),
      traceback._extract_caret_anchors_from_line_segment("(a) ** (b)"),
      traceback._extract_caret_anchors_from_line_segment("a  +  b"),
      traceback._extract_caret_anchors_from_line_segment("a+b"),
      traceback._extract_caret_anchors_from_line_segment("f(x)"),
      traceback._extract_caret_anchors_from_line_segment("a +"),
      traceback._extract_caret_anchors_from_line_segment("x\ny"))
print("code position:", traceback._get_code_position(None, -1))
print("parse value tb:", traceback._parse_value_tb(None, traceback._sentinel, traceback._sentinel))
attempt("parse value tb mismatch", lambda: traceback._parse_value_tb(1, traceback._sentinel, None))
attempt("parse value tb int", lambda: traceback._parse_value_tb(1, traceback._sentinel, traceback._sentinel))
print("safe string:", traceback._safe_string(5, "x"), traceback._safe_string(BadRepr(), "x", repr),
      traceback._safe_string(FailingStr(), "y"), traceback._safe_string(1, "z", lambda v: 1 / 0))
print("final line:", traceback._format_final_exc_line("X", None), traceback._format_final_exc_line("X", ""),
      traceback._format_final_exc_line(None, 3), traceback._format_final_exc_line("E", "v"))


# ── 15. argument errors ───────────────────────────────────────────────────────
print("== argument errors ==")
attempt("format_exception kw", lambda: traceback.format_exception(exc=ValueError()))
attempt("format_exception none", lambda: traceback.format_exception())
attempt("format_exception many", lambda: traceback.format_exception(1, 2, 3, 4, 5, 6))
attempt("format_exception both kw", lambda: traceback.format_exception(ValueError(), bogus=1, exc=2))
attempt("format_exception_only kw", lambda: traceback.format_exception_only(exc=ValueError()))
attempt("format_exception_only show_group", lambda: traceback.format_exception_only(ValueError(), show_group=True))
attempt("print_exception dup", lambda: traceback.print_exception(ValueError(), None, None, limit=1, file=None, value=2))
attempt("FrameSummary none", lambda: traceback.FrameSummary())
attempt("FrameSummary pos", lambda: traceback.FrameSummary("a", 1, "n", True))
attempt("FrameSummary kw", lambda: traceback.FrameSummary("a", 1, "n", bogus=1))
attempt("FrameSummary dup", lambda: traceback.FrameSummary("a", 1, "n", filename="b"))
attempt("extract none", lambda: traceback.StackSummary.extract())
attempt("extract pos", lambda: traceback.StackSummary.extract([], 1))
attempt("TracebackException none", lambda: traceback.TracebackException())
attempt("TracebackException one", lambda: traceback.TracebackException(ValueError))
attempt("TracebackException kw", lambda: traceback.TracebackException(ValueError, None, None, bogus=1))
attempt("from_exception none", lambda: traceback.TracebackException.from_exception())
attempt("from_exception bad kw", lambda: traceback.TracebackException.from_exception(ValueError(), bogus=1))
attempt("format pos", lambda: te1.format(True))
attempt("format kw", lambda: te1.format(x=1))
attempt("format_exception_only pos", lambda: te1.format_exception_only(1))
attempt("print pos", lambda: te1.print(1))
attempt("walk_tb none", lambda: traceback.walk_tb())
attempt("walk_stack many", lambda: traceback.walk_stack(1, 2))
attempt("format_exc many", lambda: traceback.format_exc(1, 2, 3))
attempt("print_list file kw only", lambda: traceback.print_list([], file=None, extra=1))
attempt("walk_tb int", lambda: list(traceback.walk_tb(5)))
attempt("extract_tb int", lambda: traceback.extract_tb(5))
print("extract_tb None:", traceback.extract_tb(None), traceback.format_tb(None))
print("done")
