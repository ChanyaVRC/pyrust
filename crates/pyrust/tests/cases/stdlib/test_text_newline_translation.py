"""CPython 3.12.3 parity for text-mode newline translation (issue #3858).

Every line printed below is compared against CPython by the parity harness, so
the platform default (`os.linesep`: ``\\r\\n`` on Windows) is checked on each
platform without hard-coding it.  Covers `open()` and `io.TextIOWrapper` for
`newline` in (None, "", "\\n", "\\r", "\\r\\n") on write and read, `.newlines`,
`reconfigure`, binary files, and `io.StringIO`.
"""

import io
import os
import tempfile

NEWLINES = (None, "", "\n", "\r", "\r\n")
SAMPLE = "a\nb\r\nc\rd\n"
RAW_SAMPLE = b"a\nb\r\nc\rd\r\ne"

print("linesep", os.linesep.encode())

tmpdir = tempfile.mkdtemp()
path = os.path.join(tmpdir, "newline.txt")

# ── open(): write ────────────────────────────────────────────────────────────
for nl in NEWLINES:
    with open(path, "w", newline=nl) as f:
        n = f.write(SAMPLE)
        f.writelines(["x\n", "y\n"])
    with open(path, "rb") as f:
        print("open-w", repr(nl), n, f.read())

# Append mode translates the same way.
for nl in NEWLINES:
    with open(path, "wb") as f:
        f.write(b"head\n")
    with open(path, "a", newline=nl) as f:
        f.write("tail\n")
    with open(path, "rb") as f:
        print("open-a", repr(nl), f.read())

# ── open(): read ─────────────────────────────────────────────────────────────
with open(path, "wb") as f:
    f.write(RAW_SAMPLE)
for nl in NEWLINES:
    with open(path, "r", newline=nl) as f:
        print("open-r", repr(nl), repr(f.read()), f.newlines)
    with open(path, "r", newline=nl) as f:
        print("open-lines", repr(nl), f.readlines(), f.newlines)
    with open(path, "r", newline=nl) as f:
        print("open-iter", repr(nl), [line for line in f], f.newlines)
    with open(path, "r", newline=nl) as f:
        out = []
        while True:
            chunk = f.read(2)
            if not chunk:
                break
            out.append(chunk)
        print("open-chunks", repr(nl), out, f.newlines)

# ── Binary files never translate ─────────────────────────────────────────────
with open(path, "wb") as f:
    f.write(b"x\ny\r\nz\r")
with open(path, "rb") as f:
    print("binary", f.read())
with open(path, "r+b") as f:
    f.write(b"Q\n")
    f.seek(0)
    print("binary-rw", f.read())

# ── TextIOWrapper over BytesIO ───────────────────────────────────────────────
for nl in NEWLINES:
    buf = io.BytesIO()
    t = io.TextIOWrapper(buf, encoding="utf-8", newline=nl)
    t.write(SAMPLE)
    t.flush()
    print("wrap-w", repr(nl), buf.getvalue())
    t.detach()

    rbuf = io.BytesIO(RAW_SAMPLE)
    r = io.TextIOWrapper(rbuf, encoding="utf-8", newline=nl)
    print("wrap-r", repr(nl), repr(r.read()), r.newlines)
    r.detach()

    # Default `newline` is the one on a freshly built wrapper.
    d = io.TextIOWrapper(io.BytesIO(), encoding="utf-8")
    print("wrap-default", repr(d.newlines), d.line_buffering, d.write_through)

# `.newlines` accumulates across reads (CPython's `seennl`).
r = io.TextIOWrapper(io.BytesIO(b"a\nb\r\nc"), encoding="utf-8")
print("seen", r.newlines)
print("line", repr(r.readline()), r.newlines)
print("line", repr(r.readline()), r.newlines)
print("line", repr(r.readline()), r.newlines)
print("line", repr(r.readline()), r.newlines)

# A lone "\r" split across read chunks still translates once.
r = io.TextIOWrapper(io.BytesIO(b"a\r\nb\rc\r"), encoding="utf-8")
print("cr-chunks", [r.read(1) for _ in range(8)], r.newlines)

# ── reconfigure on a TextIOWrapper ───────────────────────────────────────────
for nl in NEWLINES:
    buf = io.BytesIO()
    t = io.TextIOWrapper(buf, encoding="utf-8")
    t.reconfigure(newline=nl)
    t.write("p\nq\r\n")
    t.flush()
    print("reconfigure", repr(nl), buf.getvalue())
    t.detach()

# ── io.StringIO: default newline is "\n" on every platform ───────────────────
s = io.StringIO()
s.write(SAMPLE)
print("stringio-w", repr(s.getvalue()), s.newlines)
s = io.StringIO(SAMPLE)
print("stringio-r", repr(s.read()), s.newlines)
for nl in NEWLINES:
    s = io.StringIO(newline=nl)
    s.write(SAMPLE)
    print("stringio", repr(nl), repr(s.getvalue()), s.newlines)
    s = io.StringIO(SAMPLE, newline=nl)
    print("stringio-init", repr(nl), repr(s.read()), s.newlines)

# ── bad newline values ───────────────────────────────────────────────────────
for bad in ("x", "\n\n", "\r\r"):
    try:
        open(path, "w", newline=bad)
    except ValueError as exc:
        print("bad-open", repr(bad), exc)
    try:
        io.TextIOWrapper(io.BytesIO(), newline=bad)
    except ValueError as exc:
        print("bad-wrap", repr(bad), exc)

os.remove(path)
os.rmdir(tmpdir)
