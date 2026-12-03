"""CPython 3.12.3 parity for the pure-path surface of pathlib (issue #3772).

Covers PurePath.as_uri(), __bytes__(), is_reserved(), with_segments(), the
CPython 3.12 with_name() rule (a colon is allowed on Windows, ``..`` is
allowed everywhere) and the deprecated Path.__enter__/__exit__ protocol.
Only pure paths and ``Path('.')`` identity are used, so the output is the
same on every host platform.
"""

import pathlib
import warnings

P = pathlib.PurePosixPath
W = pathlib.PureWindowsPath


def show(label, func):
    try:
        print(label, "->", repr(func()))
    except BaseException as exc:
        print(label, "!!", type(exc).__name__, exc)


# ── as_uri ───────────────────────────────────────────────────────────────────
for text in [
    "/a b/é",
    "/",
    "relative",
    ".",
    "/a/b#c?d%e",
    "//a/b",
    "///a",
    "/a~b_c-d.e",
    "/a+b=c;d,e@f!g$h&i'j(k)l*m",
    "/a\\b",
    "/ü/ß/日本語",
]:
    show("posix as_uri %r" % text, lambda: P(text).as_uri())
for text in [
    "C:/a b/é",
    "c:/",
    "//server/share/a b",
    "//server/share",
    "C:relative",
    "/rooted-no-drive",
    "C:",
    "relative",
    "//?/C:/a",
    "//./C:/a",
    "//?/UNC/srv/sh/a",
    "C:/a/b#c",
    "C:/a:b",
    "//srv/sh/é",
    "C:/a%b",
    "\\\\srv\\sh\\x",
    "c:/A/b~",
]:
    show("win as_uri %r" % text, lambda: W(text).as_uri())
show("as_uri(1)", lambda: P("/a").as_uri(1))
show("as_uri(x=1)", lambda: P("/a").as_uri(x=1))

# ── __bytes__ ────────────────────────────────────────────────────────────────
for text in ["/a b/é", ".", ""]:
    show("posix bytes %r" % text, lambda: bytes(P(text)))
for text in ["C:/a/b", "é", ".", "a/b"]:
    show("win bytes %r" % text, lambda: bytes(W(text)))
show("__bytes__ present", lambda: "__bytes__" in vars(pathlib.PurePath))
show("bytes(Path)", lambda: bytes(pathlib.Path("x")))
show("__bytes__(1)", lambda: P("/a").__bytes__(1))

# ── is_reserved ──────────────────────────────────────────────────────────────
names = [
    "con", "CON", "con.txt", "con .txt", "prn", "aux", "nul", "com1", "com9",
    "lpt1", "lpt9", "com0", "com10", "conin$", "conout$", "foo", "a/con",
    "con/a", "a/con.txt", "com¹", "lpt²", "com³", "a/foo. ", "a/foo.",
    "CONIN$", "Conout$", "con.txt.bak", "nul.", "nul ", "con:stream", "con:",
    "a/con:x", "//server/share/con", "//server/share/", "C:/con", "C:con",
    "C:", "", ".", "/", "con ", "  con", "com1.", "lpt1.x.y", "AUX.a",
    "CONIN$.txt", "com¹.txt", "COM²", "COM³ ", "coM1 .x", "con.", "..",
    "a/..", "con/", "\\\\?\\con", "//?/C:/con", "//./con", "//./C:/nul",
    "//./nul", "nul/x", "x/nul/y", "x/nul/", "com1/nul", "c:/com1/x",
]
for text in names:
    show("win is_reserved %r" % text, lambda: W(text).is_reserved())
for text in ["con", "a/con", "nul", "COM1"]:
    show("posix is_reserved %r" % text, lambda: P(text).is_reserved())
show("Path.is_reserved", lambda: pathlib.Path("con").is_reserved() in (True, False))
show("is_reserved(1)", lambda: P("a").is_reserved(1))
show("is_reserved(x=1)", lambda: P("a").is_reserved(x=1))

# ── with_name / with_stem / with_suffix ─────────────────────────────────────
for base, name in [
    ("C:/a", "b:c"), ("C:/a", "a:b:c"), ("C:/a", "C:b"), ("C:/a", "a/b"),
    ("C:/a", "a\\b"), ("C:/a", ""), ("C:/a", "."), ("C:/a", ".."),
    ("C:/a", "c:"), ("C:/a", ":"), ("C:/a", ":b"), ("C:/a", "b:"),
    ("C:/a", "//srv/sh"), ("C:/a", "\\\\srv\\sh\\x"), ("C:/a", "..."),
    ("C:/a/b", " "), ("C:/", "x"), ("", "x"), ("C:/a", "é:"), ("C:/a", "1:b"),
    ("C:/a", "ab:c"), ("C:/a", "a:/b"), ("C:/a", "C:\\"),
    ("a", "b:c"), ("a", "C:b"), ("a", "C:"), ("a/b", "C:b"),
]:
    show("win with_name %r %r" % (base, name), lambda: str(W(base).with_name(name)))
for base, name in [
    ("/a", "b"), ("/a", "b:c"), ("/a", "a/b"), ("/a", "/b"), ("/a", ""),
    ("/a", "."), ("/a", ".."), ("/a", "a\\b"), ("/a", "//b"), ("/a", "b/"),
    ("/", "x"), ("", "x"), ("/a", "..."), ("a/b", ".."),
]:
    show("posix with_name %r %r" % (base, name), lambda: str(P(base).with_name(name)))
show("with_name('..').name", lambda: P("a/b").with_name("..").name)
show("with_name('..').parent", lambda: P("a/b").with_name("..").parent)
for base, name in [
    ("C:/a.txt", "b:c"), ("C:/a.txt", "C:b"), ("C:/a.txt", ""),
    ("C:/a", ""), ("C:/a.txt", "a/b"), ("C:/a/b.txt", ".."), ("a.txt", "C:b"),
]:
    show("win with_stem %r %r" % (base, name), lambda: str(W(base).with_stem(name)))
for base, name in [
    ("C:/a.txt", ".b:c"), ("C:/a.txt", ".b/c"), ("C:/a.txt", ".b\\c"),
    ("C:/a.txt", "."), ("C:/a.txt", "x"), ("C:b.txt", ".x"),
]:
    show("win with_suffix %r %r" % (base, name), lambda: str(W(base).with_suffix(name)))
for base, name in [("/a.txt", ".b/c"), ("/a.txt", ".b\\c")]:
    show("posix with_suffix %r %r" % (base, name), lambda: str(P(base).with_suffix(name)))

# A relative path whose first component reads as a drive keeps ``.\`` in str().
rel = W("a").with_name("C:b")
print(str(rel), repr(rel), rel.parts, rel.drive, rel.name)
print(str(W("a/b").with_name("C:b").parent), W("x/y").with_name("C:").parent)
print([str(p) for p in W("a/C:b/c").parents])
show("relative_to drive-like", lambda: repr(W("C:/a/C:b").relative_to("C:/a")))
show("relative_to colon", lambda: repr(W("C:/a/b:c").relative_to("C:/a")))

# UNC shares are anchored at the share root.
for text in ["//server/share", "//server/share/", "//server/share/a", "//?/UNC/srv/sh",
             "//?/UNC/srv/sh/a", "//?/C:", "//./C:", "//?/C:/", "//server", "//server/"]:
    unc = W(text)
    print(repr(text), str(unc), repr(unc.drive), repr(unc.root), unc.parts,
          unc.is_absolute(), str(unc.parent), unc == W(text + "/x").parent)

# parent of a nameless path is the path itself.
root = P("/")
print(root.parent is root, P(".").parent is not None, P("a").parent)

# ── with_segments ────────────────────────────────────────────────────────────
show("default with_segments()", lambda: P("/a").with_segments())
show("default with_segments(b, c)", lambda: P("/a").with_segments("b", "c"))
show("default with_segments(1)", lambda: P("/a").with_segments(1))
show("default with_segments(x=1)", lambda: P("/a").with_segments(x=1))
show("W with_segments", lambda: W("C:/a").with_segments("D:/", "b"))


class Tagged(pathlib.PurePosixPath):
    def __init__(self, *args, tag="default"):
        super().__init__(*args)
        self.tag = tag

    def with_segments(self, *pathsegments):
        return type(self)(*pathsegments, tag=self.tag)


p = Tagged("/a/b/c.txt", tag="x")
print(p.with_segments("c", "d").tag, p.parent.tag, (p / "c").tag, p.with_name("z").tag)
print(p.with_stem("s").tag, p.with_suffix(".md").tag, p.joinpath("q", "r").tag)
print(p.relative_to("/a").tag, p.relative_to("/a"), p.relative_to("/a/b/c.txt"))
print(p.relative_to("/a/b/d", walk_up=True), p.relative_to("/a/b/d", walk_up=True).tag)
print([q.tag for q in p.parents], [str(q) for q in p.parents])
print(p.parents[0].tag, p.parents[-1].tag, p.parent.parent.tag)
print(p.is_relative_to("/a"), p.is_relative_to("/z"))
print(type(p.parent).__name__, type(p / "x").__name__)
show("rtruediv tag", lambda: ("pre" / p).tag)
show("rtruediv str", lambda: str("/pre" / p))
show("truediv bad", lambda: p / 1)
show("rtruediv bad", lambda: 1 / p)
show("root parent", lambda: Tagged("/", tag="t").parent.tag)


class Recorder(pathlib.PurePosixPath):
    calls = []

    def with_segments(self, *pathsegments):
        Recorder.calls.append(tuple(str(s) for s in pathsegments))
        return super().with_segments(*pathsegments)


r = Recorder("/a/b.txt")
Recorder.calls.clear()
r.parent
r / "c"
r.joinpath("d", "e")
r.with_name("n")
r.with_stem("s")
r.with_suffix(".x")
print(Recorder.calls)
Recorder.calls.clear()
r.relative_to("/a")
print(("/a",) in Recorder.calls, Recorder.calls[-1])
Recorder.calls.clear()
"left" / r
print(Recorder.calls)
Recorder.calls.clear()
print(len(list(r.parents)), Recorder.calls)


class NoOverride(pathlib.PurePosixPath):
    pass


n = NoOverride("/a/b")
print(type(n.parent).__name__, type(n / "x").__name__, type(n.with_name("q")).__name__)


class InitOnly(pathlib.PurePosixPath):
    def __init__(self, *args):
        super().__init__(*args)
        self.marker = "init-ran"


io = InitOnly("/a/b")
print(io.parent.marker, (io / "c").marker, io.with_name("z").marker)

# Patching the base class hook is honoured too.
saved = pathlib.PurePath.with_segments
patched_calls = []


def patched(self, *segments):
    patched_calls.append(tuple(str(s) for s in segments))
    return saved(self, *segments)


try:
    pathlib.PurePath.with_segments = patched
    print(P("/a/b").parent, P("/a/b").joinpath("c"), P("/a") / "b")
finally:
    pathlib.PurePath.with_segments = saved
print(patched_calls)
print(P("/a/b").parent, P("/a/b").joinpath("c"), len(patched_calls))

# ── Path context manager ─────────────────────────────────────────────────────
print(hasattr(pathlib.PurePath("."), "__enter__"), hasattr(pathlib.PurePath("."), "__exit__"))
print(hasattr(pathlib.Path("."), "__enter__"), hasattr(pathlib.Path("."), "__exit__"))
print("__enter__" in vars(pathlib.Path), "__exit__" in vars(pathlib.Path))
q = pathlib.Path(".")
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    with q as entered:
        print("same object:", entered is q)
    print([(w.category.__name__, str(w.message)) for w in caught])
with warnings.catch_warnings():
    warnings.simplefilter("error")
    try:
        with q:
            print("not reached")
    except DeprecationWarning as exc:
        print("DeprecationWarning:", exc)
with warnings.catch_warnings():
    warnings.simplefilter("ignore")
    print(q.__exit__(None, None, None), q.__enter__() is q)
    try:
        with q:
            raise KeyError("k")
    except KeyError as exc:
        print("propagated", exc)
    show("__enter__(1)", lambda: q.__enter__(1))
    show("__exit__()", lambda: q.__exit__())
    show("__exit__(1)", lambda: q.__exit__(1))
    show("__exit__(1,2,3)", lambda: q.__exit__(1, 2, 3))
    show("__exit__(1,2,3,4)", lambda: q.__exit__(1, 2, 3, 4))
    show("pure with", lambda: P("/a").__enter__)
    try:
        with P("/a"):
            pass
    except TypeError as exc:
        print("TypeError:", exc)
