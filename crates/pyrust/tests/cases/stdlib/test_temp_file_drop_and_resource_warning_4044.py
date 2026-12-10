# Issue #4044: a dead temporary file object is finalized (flushed and closed)
# before the next statement runs, as CPython's reference counting does, and a
# file finalized while still open warns `ResourceWarning: unclosed file ...`
# with the file attached as `source` -- once per `open()`, never for a closed
# file, a `closefd=False` file or an in-memory stream.

import gc
import io
import os
import sys
import tempfile
import warnings
import weakref

tmpdir = tempfile.mkdtemp()


def path(name):
    return os.path.join(tmpdir, name)


# ── Part A: dead temporaries die before the next statement ────────────────

open(path("m4044.py"), "w").write("X = 2\n")
sys.path.insert(0, tmpdir)
import m4044

print("module-scope import:", m4044.X)

open(path("a.txt"), "w").write("hello")
print("module-scope read:", repr(open(path("a.txt")).read()))

open(path("b.bin"), "wb").write(b"\x00\x01")
print("binary read:", open(path("b.bin"), "rb").read())


def in_function():
    q = path("f.txt")
    open(q, "w").write("inner")
    first = open(q).read()
    open(q, "a").write("+more")
    return first, open(q).read()


print("function read:", in_function())

for i in range(3):
    q = path("loop%d.txt" % i)
    open(q, "w").write(str(i) * 3)
    print("loop read:", repr(open(q).read()))

if True:
    open(path("if.txt"), "w").write("if-body")
    print("if read:", open(path("if.txt")).read())

try:
    open(path("try.txt"), "w").write("try-body")
    print("try read:", open(path("try.txt")).read())
finally:
    pass

with open(path("with_outer.txt"), "w") as outer:
    open(path("with_inner.txt"), "w").write("with-body")
    print("with read:", open(path("with_inner.txt")).read())

exec("open(%r, 'w').write('exec-body')" % path("exec.txt"))
print("exec read:", open(path("exec.txt")).read())

ns = {}
exec(
    "def g(p):\n"
    "    open(p, 'w').write('exec-fn')\n"
    "    return open(p).read()\n",
    ns,
)
print("exec function read:", ns["g"](path("exec_fn.txt")))

events = []


class Noisy:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        events.append("del " + self.tag)

    def touch(self):
        return self.tag


Noisy("expr").touch()
events.append("next statement")
print("__del__ order:", events)


class Target:
    def me(self):
        return self


callbacks = []
ref = weakref.ref(Target().me(), lambda _: callbacks.append("callback"))
callbacks.append("next statement")
print("weakref order:", callbacks, ref() is None)


# ── Part B: ResourceWarning for files finalized while open ────────────────

open(path("plain.txt"), "w").close()
PLAIN = path("plain.txt")


def record(fn):
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        fn()
        gc.collect()
    return caught


def describe(name, fn):
    caught = record(fn)
    rows = []
    for w in caught:
        message = str(w.message)
        source = w.source
        rows.append(
            (
                w.category.__name__,
                message.split(" name=")[0],
                type(source).__name__ if source is not None else None,
                message == "unclosed file " + repr(source) if source is not None else False,
            )
        )
    print(name, len(caught), rows)


def text_read():
    open(PLAIN)


def text_write():
    open(PLAIN, "w")


def binary_read():
    open(PLAIN, "rb")


def binary_write():
    open(PLAIN, "wb")


def binary_random():
    open(PLAIN, "r+b")


def raw_unbuffered():
    open(PLAIN, "rb", buffering=0)


def file_io_direct():
    io.FileIO(PLAIN)


def closed_by_with():
    with open(PLAIN) as f:
        f.read()


def closed_explicitly():
    f = open(PLAIN)
    f.close()


def borrowed_descriptor():
    fd = os.open(PLAIN, os.O_RDONLY)
    try:
        open(fd, closefd=False)
        io.FileIO(fd, closefd=False)
    finally:
        os.close(fd)


def owned_descriptor():
    fd = os.open(PLAIN, os.O_RDONLY)
    open(fd)


def detached_then_closed():
    f = open(PLAIN)
    f.detach().close()


def memory_streams():
    io.StringIO("text")
    io.BytesIO(b"bytes")


def deleted_name():
    f = open(PLAIN)
    del f


for name, fn in [
    ("text_read", text_read),
    ("text_write", text_write),
    ("binary_read", binary_read),
    ("binary_write", binary_write),
    ("binary_random", binary_random),
    ("raw_unbuffered", raw_unbuffered),
    ("file_io_direct", file_io_direct),
    ("closed_by_with", closed_by_with),
    ("closed_explicitly", closed_explicitly),
    ("borrowed_descriptor", borrowed_descriptor),
    ("owned_descriptor", owned_descriptor),
    ("detached_then_closed", detached_then_closed),
    ("memory_streams", memory_streams),
    ("deleted_name", deleted_name),
]:
    describe(name, fn)

# The warning is raised at once, attributed to the running statement.
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    f = open(PLAIN)
    shown = repr(f)
    del f
    line = sys._getframe().f_lineno - 1
    print(
        "del warns at once:",
        len(caught),
        caught[0].category is ResourceWarning,
        str(caught[0].message) == "unclosed file " + shown,
        caught[0].filename == __file__,
        caught[0].lineno == line,
    )

# Default filters ignore ResourceWarning.
with warnings.catch_warnings(record=True) as caught:
    warnings.resetwarnings()
    warnings.filterwarnings("ignore", category=ResourceWarning)
    open(PLAIN)
    gc.collect()
    print("ignored by filter:", len(caught))

# The flushed temporary also warned (the open() above Part A ran unfiltered).
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    open(path("warned.txt"), "w").write("data")
    print("temporary warns before next statement:", len(caught), open(path("warned.txt")).read())

# A user close() override runs from the finalizer and still warns once.
log = []


class LoggingText(io.TextIOWrapper):
    def close(self):
        log.append("close")
        super().close()


with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    LoggingText(open(PLAIN, "rb"))
    gc.collect()
    print("subclass close:", log, len(caught), [w.category.__name__ for w in caught])

# `error` turns the warning into an unraisable exception on the raw file.
hooked = []
old_hook = sys.unraisablehook
sys.unraisablehook = lambda u: hooked.append((type(u.exc_value).__name__, type(u.object).__name__))
try:
    with warnings.catch_warnings():
        warnings.simplefilter("error", ResourceWarning)
        open(PLAIN)
        gc.collect()
finally:
    sys.unraisablehook = old_hook
print("error filter -> unraisable:", hooked)

import shutil

sys.path.remove(tmpdir)
shutil.rmtree(tmpdir)
print("done")
