# io.StringIO newline translation / newlines / encoding / errors /
# line_buffering, StringIO pickling state, BytesIO.readlines(hint) and
# BytesIO.readinto1 — byte-identical with CPython 3.12.3 (issue #3771).

import array
import copy
import io
import pickle


def show(label, fn):
    try:
        print(label, repr(fn()))
    except BaseException as e:
        print(label, type(e).__name__, e)


NEWLINES = (None, "", "\n", "\r", "\r\n")
SAMPLE = "a\r\nb\rc\n"

# ── the issue reproducer ─────────────────────────────────────────────────────
print(io.StringIO(SAMPLE, newline=None).read().encode())
print(io.StringIO(SAMPLE, newline="").readlines())
print(io.StringIO(SAMPLE, newline="\r").readlines())
print(io.StringIO(SAMPLE, newline="\n").readlines())
print(io.StringIO(SAMPLE, newline="\r\n").readlines())
s = io.StringIO(newline="\r\n")
s.write("a\nb")
print(repr(s.getvalue()))
print(repr(io.StringIO("a\nb", newline="\r\n").getvalue()))

# ── every newline mode: translation, splitting, newlines, write() result ─────
for nl in NEWLINES:
    s = io.StringIO(SAMPLE, newline=nl)
    print(repr(nl), repr(s.getvalue()), repr(s.newlines), s.tell())
    print(s.readlines(), repr(s.newlines), s.tell())
    s = io.StringIO(newline=nl)
    print(s.write("a\nb\r\nc\rd"), repr(s.getvalue()), repr(s.newlines), s.tell())
    s.seek(0)
    print(repr(s.read()), repr(s.newlines))
    s = io.StringIO(SAMPLE, newline=nl)
    print(list(s))
    s.seek(0)
    print([s.readline(size) for size in (3, 3, 3, 3, 3, 3)])
    s.seek(0)
    print([s.readline(), s.readline(None), s.readline(-1), s.readline(0), s.readline(2)])
    s = io.StringIO("ab\r\ncd\ref\ngh", newline=nl)
    print(repr(s.getvalue()))
    out = []
    while True:
        line = s.readline(3)
        if not line:
            break
        out.append(line)
    print(out)

# a CR written separately from a following LF is two line endings
s = io.StringIO(newline=None)
s.write("a\r")
s.write("\nb")
print(repr(s.getvalue()), repr(s.newlines))
s = io.StringIO(newline="")
s.write("a\r")
s.write("\nb")
print(repr(s.getvalue()), repr(s.newlines))

# newlines accumulates across writes, in CPython's canonical order
s = io.StringIO(newline="")
for chunk in ("x", "x\n", "x\r\n", "x\r"):
    s.write(chunk)
    print(repr(s.newlines))
s.truncate(0)
s.seek(0)
print(repr(s.getvalue()), repr(s.newlines))
s = io.StringIO("a\r\nb", newline="")
print(repr(s.newlines))
s.__init__("x", newline=None)
print(repr(s.newlines), repr(s.getvalue()), s.tell())
s.__init__()
print(repr(s.newlines), repr(s.getvalue()))

# write() in the middle / past the end uses the translated text
s = io.StringIO("abcdef", newline="\r\n")
s.seek(2)
print(s.write("X\nY"), repr(s.getvalue()), s.tell())
s = io.StringIO(newline="\r\n")
s.writelines(["a\n", "b\n"])
print(repr(s.getvalue()), s.tell())
s = io.StringIO(newline="\r\n")
s.write("a\nb\n")
print(s.truncate(3), repr(s.getvalue()), s.tell())
s = io.StringIO("abc\n", newline="\r")
print(repr(s.getvalue()), s.tell(), s.seek(0, 2))

# ── argument validation ──────────────────────────────────────────────────────
show("newline x", lambda: io.StringIO(newline="x"))
show("newline nn", lambda: io.StringIO(newline="\n\n"))
show("newline int", lambda: io.StringIO(newline=1))
show("newline bytes", lambda: io.StringIO(newline=b"\n"))
show("initial int", lambda: io.StringIO(1))
show("initial bytes", lambda: io.StringIO(b"x"))
show("initial kw", lambda: io.StringIO(initial_value="ab", newline="\r").getvalue())
show("kw reorder", lambda: io.StringIO(newline="\r", initial_value="a\n").getvalue())
show("too many", lambda: io.StringIO("a", "\n", 3))
show("bad kw", lambda: io.StringIO(foo=1))
show("dup", lambda: io.StringIO("a", initial_value="b"))
show("none none", lambda: io.StringIO(None, None).newlines)
show("nul newline", lambda: io.StringIO("a\r\nb", newline="\0\n").readlines())

# ── encoding / errors / line_buffering / newlines attributes ─────────────────
s = io.StringIO("x")
print(s.encoding, s.errors, s.line_buffering, s.newlines)
for attr in ("encoding", "errors", "line_buffering", "newlines", "name", "buffer"):
    show("get " + attr, lambda: getattr(s, attr))
for attr in ("encoding", "errors", "line_buffering", "newlines"):
    show("set " + attr, lambda: setattr(s, attr, 1))
s.close()
for attr in ("encoding", "errors", "line_buffering", "newlines", "closed"):
    show("closed " + attr, lambda: getattr(s, attr))
print(isinstance(io.StringIO("x").line_buffering, bool))

# ── readline(size) / readlines(hint) argument handling ───────────────────────
for nl in NEWLINES:
    s = io.StringIO("ab\r\ncd\ref\ngh", newline=nl)
    for hint in (3, 0, -5, None, 1, True, 100):
        s.seek(0)
        print(repr(nl), hint, s.readlines(hint), s.tell())
    s.seek(0)
    print(s.readlines(1), s.readlines(7), s.tell())
show("hint str", lambda: io.StringIO("a\nb").readlines("x"))
show("hint float", lambda: io.StringIO("a\nb").readlines(1.5))
show("size str", lambda: io.StringIO("a\nb").readline("x"))
show("size bool", lambda: io.StringIO("a\nb").readline(True))
show("closed readlines", lambda: (lambda c: (c.close(), c.readlines(1)))(io.StringIO("a")))

# ── __getstate__ / __setstate__ / pickle / copy ──────────────────────────────
for nl in NEWLINES:
    s = io.StringIO(SAMPLE, newline=nl)
    s.read(2)
    s.extra = [1, 2]
    print(repr(nl), repr(s.__getstate__()))
    for proto in range(2, pickle.HIGHEST_PROTOCOL + 1):
        t = pickle.loads(pickle.dumps(s, proto))
        print(
            proto,
            repr(t.getvalue()),
            t.tell(),
            repr(t.newlines),
            t.extra,
            repr(t.readline()),
            t.write("x\ny"),
            repr(t.getvalue()),
        )
    for dup in (copy.copy, copy.deepcopy):
        t = dup(s)
        print(repr(t.getvalue()), t.tell(), repr(t.newlines), t.extra)
for proto in (0, 1):
    show("pickle %d" % proto, lambda: pickle.dumps(io.StringIO("a"), proto))
print(repr(io.StringIO("x").__getstate__()))
s = io.StringIO("a\r\nb\rc", newline="")
s.seek(0, 2)
print(repr(s.__getstate__()))

s = io.StringIO()
show("setstate", lambda: s.__setstate__(("abc", "\r", 1, {"x": 2})))
print(repr(s.getvalue()), s.tell(), s.x, repr(s.newlines))
s.write("\n")
print(repr(s.getvalue()))
for state in (
    ("abc", "x", 1, None),
    ("abc", None, 1, None),
    ("abc", "", -1, None),
    ("abc", "", "x", None),
    ("abc", "", 1, 5),
    ("abc", "", 1),
    1,
    (1, "", 1, None),
    ("abc", 1, 1, None),
    ("a\r\nb", None, 1, None),
    ("a\r\nb", "", 1, None),
    ("a\nb", "\r\n", 1, None),
    ("abc", None, 5, {}),
    ("abc", "\n", 0, None, "extra"),
):
    show("setstate " + repr(state), lambda: s.__setstate__(state))
    show("  value", lambda: (s.getvalue(), s.tell(), s.newlines))
s = io.StringIO()
s.close()
show("closed setstate", lambda: s.__setstate__(("a", None, 0, None)))
show("closed getstate", lambda: s.__getstate__())


class Sub(io.StringIO):
    pass


s = Sub("a\nb", newline="\r\n")
s.extra = [1]
t = copy.deepcopy(s)
print(type(t).__name__, repr(t.getvalue()), t.extra, t.tell())


class NoInit(io.StringIO):
    def __init__(self):
        pass


u = NoInit()
show("uninit getvalue", lambda: u.getvalue())
show("uninit write", lambda: u.write("a"))
show("uninit newlines", lambda: u.newlines)
show("uninit line_buffering", lambda: u.line_buffering)
show("uninit encoding", lambda: u.encoding)
show("uninit getstate", lambda: u.__getstate__())

# ── BytesIO.readlines(hint) ──────────────────────────────────────────────────
for hint in (1, 2, 3, 4, 5, 6, 0, -1, None, True, 100):
    show("readlines %r" % (hint,), lambda: io.BytesIO(b"a\nb\nc").readlines(hint))
show("readlines str", lambda: io.BytesIO(b"a\nb\nc").readlines("x"))
show("readlines float", lambda: io.BytesIO(b"a\nb\nc").readlines(1.5))
show("readlines two", lambda: io.BytesIO(b"a\nb\nc").readlines(1, 2))
show("readlines kw", lambda: io.BytesIO(b"a\nb\nc").readlines(hint=2))
b = io.BytesIO(b"a\nb\nc")
b.readline()
show("readlines after readline", lambda: (b.readlines(1), b.tell()))
b = io.BytesIO(b"a\nb\nc")
show("readlines resume", lambda: (b.readlines(3), b.tell(), b.readlines(), b.tell()))
show("readlines crlf", lambda: io.BytesIO(b"a\r\nb\rc\n\n\nd").readlines(4))
b = io.BytesIO(b"abc")
b.seek(10)
show("readlines past eof", lambda: (b.readlines(1), b.tell()))
b = io.BytesIO(b"a\nb\nc")
b.close()
show("readlines closed", lambda: b.readlines(1))

# ── BytesIO.readinto1 / read1 ────────────────────────────────────────────────
buf = bytearray(2)
show("readinto1", lambda: (io.BytesIO(b"abc").readinto1(buf), buf))
show("readinto1 short", lambda: (io.BytesIO(b"a").readinto1(buf), buf))
b = io.BytesIO(b"abc")
b.seek(3)
show("readinto1 eof", lambda: (b.readinto1(buf), b.tell()))
b = io.BytesIO(b"abc")
b.seek(9)
show("readinto1 past eof", lambda: (b.readinto1(buf), b.tell()))
b = io.BytesIO(b"abcdef")
show("readinto1 twice", lambda: (b.readinto1(buf), bytes(buf), b.readinto1(buf), bytes(buf), b.tell()))
mv = memoryview(bytearray(b"xxxxxx"))
show("readinto1 sliced mv", lambda: (io.BytesIO(b"abc").readinto1(mv[1:3]), bytes(mv)))
show("readinto1 readonly mv", lambda: io.BytesIO(b"abc").readinto1(memoryview(b"xx")))
show("readinto1 bytes", lambda: io.BytesIO(b"abc").readinto1(b"xx"))
show("readinto1 empty", lambda: io.BytesIO(b"abc").readinto1(bytearray(0)))
show("readinto1 str", lambda: io.BytesIO(b"abc").readinto1("s"))
show("readinto1 None", lambda: io.BytesIO(b"abc").readinto1(None))
show("readinto1 noargs", lambda: io.BytesIO(b"abc").readinto1())
show("readinto1 two", lambda: io.BytesIO(b"abc").readinto1(buf, 1))
show("readinto1 kw", lambda: io.BytesIO(b"abc").readinto1(b=buf))
a = array.array("i", [0, 0])
show("readinto1 array i", lambda: (io.BytesIO(b"abcdefghij").readinto1(a), a))
a = array.array("b", [0, 0])
show("readinto1 array b", lambda: (io.BytesIO(b"abcdefghij").readinto1(a), a))
mv = memoryview(bytearray(8)).cast("I")
show("readinto1 cast mv", lambda: (io.BytesIO(b"abcdefghij").readinto1(mv), bytes(mv)))
mv = memoryview(bytearray(8))[::2]
show("readinto1 strided mv", lambda: io.BytesIO(b"abcdefghij").readinto1(mv))
b = io.BytesIO(b"abc")
b.close()
show("readinto1 closed", lambda: b.readinto1(bytearray(1)))
show("readinto closed", lambda: b.readinto(bytearray(1)))
show("read1 closed", lambda: b.read1())
show("readinto bytes", lambda: io.BytesIO(b"abc").readinto(b"xx"))
show("readinto str", lambda: io.BytesIO(b"abc").readinto("s"))

b = io.BytesIO(b"a\nb\nc")
show("read1", lambda: (b.read1(), b.tell()))
b = io.BytesIO(b"a\nb\nc")
show("read1 sizes", lambda: (b.read1(2), b.read1(-1), b.read1(None), b.tell()))
show("read1 str", lambda: io.BytesIO(b"a").read1("x"))
show("read1 True", lambda: io.BytesIO(b"ab").read1(True))
