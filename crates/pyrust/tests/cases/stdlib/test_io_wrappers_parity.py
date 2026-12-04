# Pins the native `io.FileIO`, `io.BufferedReader` / `BufferedWriter` /
# `BufferedRandom` / `BufferedRWPair`, `io.TextIOWrapper`,
# `io.IncrementalNewlineDecoder` and `io.text_encoding` (#3791, M3), and the
# object layering `open()` builds (CPython 3.12.3 `Modules/_io`).
import codecs
import io
import os
import pickle
import shutil
import tempfile

TMP = tempfile.mkdtemp(prefix="io_wrappers_parity_")
P = os.path.join(TMP, "data.bin")


def show(label, fn):
    try:
        result = fn()
    except Exception as e:  # noqa: BLE001 - the exception is the result
        print(label, "->", type(e).__name__, e)
    else:
        print(label, "=", repr(result))


def show_type(label, fn):
    # For OS errors whose text is platform / locale dependent.
    try:
        fn()
    except OSError as e:
        print(label, "->", "OSError subclass", isinstance(e, OSError))
    else:
        print(label, "= no error")


def write_bytes(data):
    with open(P, "wb") as f:
        f.write(data)


def read_bytes():
    with open(P, "rb") as f:
        return f.read()


def chain(f):
    names = [type(f).__name__]
    while True:
        inner = getattr(f, "buffer", None) or getattr(f, "raw", None)
        if inner is None:
            return names
        names.append(type(inner).__name__)
        f = inner


print("== open() return types")
write_bytes(b"seed\n")
for mode, kw in [
    ("r", {"encoding": "utf-8"}),
    ("rt", {"encoding": "utf-8"}),
    ("rb", {}),
    ("w", {"encoding": "utf-8"}),
    ("wb", {}),
    ("a", {"encoding": "utf-8"}),
    ("ab", {}),
    ("r+", {"encoding": "utf-8"}),
    ("r+b", {}),
    ("w+b", {}),
    ("a+b", {}),
    ("rb", {"buffering": 0}),
    ("wb", {"buffering": 0}),
    ("r+b", {"buffering": 0}),
    ("ab", {"buffering": 0}),
]:
    with open(P, mode, **kw) as f:
        modes = [getattr(f, "mode", None)]
        if hasattr(f, "buffer"):
            modes.append(f.buffer.mode)
        print(mode, kw, chain(f), modes)
os.remove(P)
for mode in ("x", "xb", "x+b"):
    with open(P, mode, **({} if "b" in mode else {"encoding": "utf-8"})) as f:
        print(mode, chain(f), f.mode)
    os.remove(P)
write_bytes(b"seed\n")
with open(P, "rb") as f:
    print(isinstance(f, io.BufferedIOBase), isinstance(f.raw, io.RawIOBase))
with open(P, encoding="utf-8") as f:
    print(isinstance(f, io.TextIOBase), isinstance(f, io.IOBase), f.name == P)
    print(f.buffer.name == P, f.buffer.raw.name == P, f.closed, f.buffer.closed)
print(f.closed, f.buffer.closed, f.buffer.raw.closed)
print(io.open is open, io.FileIO is __import__("_io").FileIO)

print("== open() argument validation")
show("rr", lambda: open(P, "rr"))
show("q", lambda: open(P, "q"))
show("rw", lambda: open(P, "rw"))
show("tb", lambda: open(P, "tb"))
show("binary encoding", lambda: open(P, "rb", encoding="utf-8"))
show("binary errors", lambda: open(P, "rb", errors="strict"))
show("binary newline", lambda: open(P, "rb", newline=""))
show("unbuffered text", lambda: open(P, "r", buffering=0, encoding="utf-8"))
show("mode type", lambda: open(P, 5))
show("buffering type", lambda: open(P, "r", "1"))
show("encoding type", lambda: open(P, "r", encoding=5))
show("bad newline", lambda: open(P, "r", encoding="utf-8", newline="x"))
show("bad file", lambda: open(None))
show("float file", lambda: open(3.5))
show("list file", lambda: open([]))
show("bad encoding", lambda: open(P, encoding="no-such-codec"))
show("non-text codec", lambda: open(P, encoding="hex"))
show("negative fd", lambda: open(-1))
show("closefd path", lambda: open(P, closefd=False))
show("opener str", lambda: open(P, "rb", opener=lambda path, flags: "x"))
show("opener negative", lambda: open(P, "rb", opener=lambda path, flags: -5))
seen = []


def opener(path, flags):
    seen.append(path == P)
    return os.open(path, flags)


with open(P, "rb", opener=opener) as f:
    print("opener", f.read(), seen, f.name == P)

print("== text_encoding")
print(io.text_encoding("latin-1"), io.text_encoding(5), io.text_encoding("x", 3))
print(io.text_encoding(None) in ("locale", "utf-8"))
show("no args", lambda: io.text_encoding())
show("too many", lambda: io.text_encoding(None, 2, 3))
show("keyword", lambda: io.text_encoding(encoding=None))
show("stacklevel type", lambda: io.text_encoding(None, "x"))

print("== FileIO")
write_bytes(b"0123456789")
f = io.FileIO(P)
print(f.mode, f.closefd, f.readable(), f.writable(), f.seekable(), f.name == P)
print(f.read(3), f.tell(), f.readall(), f.read(), f.tell())
print(f.seek(-2, 2), f.read(5), f.seek(1), f.seek(2, 1))
buf = bytearray(4)
print(f.readinto(buf), buf)
show("write on read", lambda: f.write(b"x"))
show("truncate on read", lambda: f.truncate())
show("pickle", lambda: pickle.dumps(f))
show("seek whence", lambda: f.seek(0, 7))
show("seek negative", lambda: f.seek(-1))
f.close()
f.close()
print(f.closed, repr(f))
show("closed read", lambda: f.read())
show("closed fileno", lambda: f.fileno())
show("closed seekable", lambda: f.seekable())
for mode in ("w", "wb", "a", "ab", "r+", "r+b", "w+", "a+b", "rb+"):
    with io.FileIO(P, mode) as g:
        print(mode, g.mode, g.readable(), g.writable())
write_bytes(b"abc")
with io.FileIO(P, "a") as g:
    print("append tell", g.tell(), g.write(b"de"), g.tell())
with io.FileIO(P, "r+") as g:
    print(g.read(1), g.write(b"Z"), g.truncate(), g.tell(), g.truncate(2), g.tell())
print(read_bytes())
show("bad mode", lambda: io.FileIO(P, "rw"))
show("bad mode char", lambda: io.FileIO(P, "z"))
show("no rwa", lambda: io.FileIO(P, "+"))
show("double plus", lambda: io.FileIO(P, "r++"))
show("closefd name", lambda: io.FileIO(P, closefd=False))
show("negative fd", lambda: io.FileIO(-3))
show("mode type", lambda: io.FileIO(P, 1))
show_type("exclusive", lambda: io.FileIO(P, "x").close())
fd = os.open(P, os.O_RDONLY)
g = io.FileIO(fd, closefd=False)
print(g.name == fd, g.closefd, g.read(), repr(g) == "<_io.FileIO name=%d mode='rb' closefd=False>" % fd)
g.close()
print(os.read(fd, 1) == b"", g.closed)
os.close(fd)
fd = os.open(P, os.O_RDONLY)
g = io.FileIO(fd)
g.close()
show_type("fd closed with FileIO", lambda: os.fstat(fd))
g = io.FileIO(P)
print(repr(g) == "<_io.FileIO name=%r mode='rb' closefd=True>" % P)
g.name = "renamed"
print(repr(g))
del g.name
print(repr(g).startswith("<_io.FileIO fd="))
show("closed set", lambda: setattr(g, "closed", True))
show("mode set", lambda: setattr(g, "mode", "w"))
g.close()
print(isinstance(g._blksize, int))

print("== BufferedReader")


class CountingRaw(io.RawIOBase):
    def __init__(self, data, step=3):
        self.data = data
        self.pos = 0
        self.step = step
        self.calls = []

    def readable(self):
        return True

    def readinto(self, b):
        self.calls.append(len(b))
        n = min(len(b), self.step, len(self.data) - self.pos)
        b[:n] = self.data[self.pos:self.pos + n]
        self.pos += n
        return n


raw = CountingRaw(b"hello world\nsecond line\nthird")
r = io.BufferedReader(raw, 4)
print(r.readline(), r.read(2), raw.calls)
print(r.peek(1)[:1], r.read1(3), r.read1(), r.readable(), r.seekable())
print(list(r), r.read(), r.read(), raw.calls[-3:])
show("tell unseekable", lambda: r.tell())
show("seek unseekable", lambda: r.seek(0))
show("write", lambda: r.write(b"x"))
show("bufsize 0", lambda: io.BufferedReader(io.BytesIO(), 0))
show("bufsize neg", lambda: io.BufferedReader(io.BytesIO(), -1))
show("not readable", lambda: io.BufferedReader(io.BufferedWriter(io.BytesIO())))
r = io.BufferedReader(io.BytesIO(b"abcdefghij"), 3)
b = bytearray(5)
print(r.readinto(b), b, r.readinto1(b), b, r.tell())
print(r.seek(1), r.read(2), r.seek(2, 1), r.read(1), r.seek(-1, 2), r.read())
print(r.read(-1), r.read(0), r.peek(), r.readline(0))
show("read -2", lambda: r.read(-2))
show("read float", lambda: r.read(1.5))
show("readline None", lambda: r.readline(None))
print(r.__sizeof__() - io.BufferedReader(io.BytesIO(), 3).__sizeof__())
r.close()
print(r.closed, r.raw.closed)
show("closed read", lambda: r.read())
show("closed peek", lambda: r.peek())
show("closed seek", lambda: r.seek(0))
show("closed readline", lambda: r.readline())
show("closed tell", lambda: r.tell())
show("pickle", lambda: pickle.dumps(io.BufferedReader(io.BytesIO())))
print(repr(io.BufferedReader(io.BytesIO())))
r = io.BufferedReader(io.BytesIO(b"xy"))
r.raw.name = "nm"
print(repr(r), r.name)
d = r.detach()
print(type(d).__name__, repr(r))
show("detached read", lambda: r.read())
show("detached raw", lambda: r.raw)
show("detached closed", lambda: r.closed)
show("uninitialized", lambda: io.BufferedReader.__new__(io.BufferedReader).read())
show("raw set", lambda: setattr(io.BufferedReader(io.BytesIO()), "raw", None))

print("== BufferedWriter")


class Sink(io.RawIOBase):
    def __init__(self):
        self.chunks = []

    def writable(self):
        return True

    def write(self, b):
        self.chunks.append(bytes(b))
        return len(b)


sink = Sink()
w = io.BufferedWriter(sink, 4)
print(w.write(b"ab"), sink.chunks, w.write(b"cdefgh"), sink.chunks)
print(w.write(b"i"), w.flush(), sink.chunks, w.writable(), w.readable())
show("read", lambda: w.read())
show("seek", lambda: w.seek(0))
show("not writable", lambda: io.BufferedWriter(CountingRaw(b"")))
w = io.BufferedWriter(io.BytesIO(), 8)
w.write(b"12345")
print(w.raw.getvalue(), w.tell())
w.write(memoryview(b"6789"))
w.write(bytearray(b"AB"))
print(w.raw.getvalue(), w.tell(), w.seek(0), w.write(b"z"), w.tell())
w.flush()
print(w.raw.getvalue(), w.truncate(3), w.raw.getvalue())
show("write str", lambda: w.write("x"))
show("next", lambda: next(w))
w.close()
show("closed write", lambda: w.write(b"x"))
show("closed flush", lambda: w.flush())
w = io.BufferedWriter(io.BytesIO())
w.write(b"pending")
raw = w.detach()
print(raw.getvalue())

print("== BufferedRandom")
write_bytes(b"0123456789")
with open(P, "r+b") as f:
    print(type(f).__name__, f.read(3), f.tell())
    print(f.write(b"AB"), f.tell(), f.read(2), f.tell())
    f.seek(0)
    print(f.read())
    print(f.seek(-3, 2), f.write(b"xyz!"), f.tell())
    f.seek(0)
    print(f.peek(2)[:2], f.read1(2), f.readline())
    print(f.truncate(5), f.tell())
    f.seek(0)
    print(f.read(), f.readable(), f.writable(), f.seekable())
print(read_bytes())
br = io.BufferedRandom(io.BytesIO(b"line1\nline2\n"), 4)
print(list(br), br.tell())
br.seek(0)
br.write(b"LINE")
br.seek(0)
print(br.readline(), br.raw.getvalue())
show("random on unseekable", lambda: io.BufferedRandom(CountingRaw(b"")))

print("== BufferedRWPair")
pair = io.BufferedRWPair(io.BytesIO(b"input data"), io.BytesIO(), 4)
print(pair.read(5), pair.peek(1)[:1], pair.read1(2), pair.readable(), pair.writable())
print(pair.write(b"out"), pair.flush(), pair.seekable(), pair.isatty(), pair.closed)
b = bytearray(3)
print(pair.readinto(b), b)
show("pair seek", lambda: pair.seek(0))
show("pair tell", lambda: pair.tell())
show("pair kw", lambda: io.BufferedRWPair(io.BytesIO(), writer=io.BytesIO()))
show("pair one", lambda: io.BufferedRWPair(io.BytesIO()))
show("pair unreadable", lambda: io.BufferedRWPair(Sink(), io.BytesIO()))
show("pair unwritable", lambda: io.BufferedRWPair(io.BytesIO(), CountingRaw(b"")))
pair.close()
print(pair.closed)
show("pair closed read", lambda: pair.read())

print("== TextIOWrapper reading, all newline modes")
src = "a\nb\r\nc\rd\r\n\re"
for newline in (None, "", "\n", "\r", "\r\n"):
    t = io.TextIOWrapper(io.BytesIO(src.encode("utf-8")), encoding="utf-8", newline=newline)
    print(repr(newline), [line for line in t], repr(t.newlines))
    t = io.TextIOWrapper(io.BytesIO(src.encode("utf-8")), encoding="utf-8", newline=newline)
    print(repr(newline), repr(t.read()), repr(t.newlines))
    t = io.TextIOWrapper(io.BytesIO(src.encode("utf-8")), encoding="utf-8", newline=newline)
    print(repr(newline), repr(t.readline(2)), repr(t.readline(-1)), repr(t.read(3)), t.readlines())

print("== TextIOWrapper writing, all newline modes")
for newline in (None, "", "\n", "\r", "\r\n"):
    b = io.BytesIO()
    t = io.TextIOWrapper(b, encoding="utf-8", newline=newline)
    print(repr(newline), t.write("x\ny\r\nz\r"))
    t.flush()
    data = b.getvalue()
    if newline is None:
        data = data.replace(os.linesep.encode(), b"<LINESEP>")
    print(repr(newline), data)

print("== TextIOWrapper over files")
with open(P, "w", encoding="utf-8", newline="\n") as f:
    print(f.write("héllo\nwörld\n"), f.tell(), f.encoding, f.errors)
    print(f.line_buffering, f.write_through, f.newlines, f.name == P)
print(read_bytes())
with open(P, "a", encoding="utf-8", newline="") as f:
    print(f.tell(), f.write("more\r\nlines\r"), f.tell())
print(read_bytes())
with open(P, encoding="utf-8") as f:
    print(repr(f.readline()), f.tell(), repr(f.read(3)))
    pos = f.tell()
    rest = f.read()
    f.seek(pos)
    print(repr(rest), f.read() == rest, f.newlines)
    show("cur-relative", lambda: f.seek(1, 1))
    show("end-relative", lambda: f.seek(-1, 2))
    show("bad whence", lambda: f.seek(0, 5))
    show("negative", lambda: f.seek(-3))
    print(f.seek(0, 2) == len(read_bytes()), f.seek(0, 1) == f.tell())
    show("write on read", lambda: f.write("x"))
show("closed read", lambda: f.read())
show("closed tell", lambda: f.tell())
show("closed fileno", lambda: f.buffer.raw.fileno())
print(f.closed)
with open(P, "w+", encoding="utf-8", newline="") as f:
    f.write("line1\r\nline2\rline3\n")
    f.seek(0)
    print(list(f), f.newlines)
    show("tell after next", lambda: f.tell())
    f.seek(0)
    print(repr(next(f)), repr(f.readline()))
    show("tell after next 2", lambda: f.tell())
    print(repr(f.read()))
with open(P, "w", encoding="utf-8", newline="\n", buffering=1) as f:
    print(f.line_buffering)
    f.write("no newline")
    print(read_bytes())
    f.write(" now\n")
    print(read_bytes())
with open(P, "w", encoding="utf-8") as f:
    f.reconfigure(write_through=True)
    f.write("wt")
    print(f.write_through, read_bytes())

print("== multi-byte text across chunk boundaries")
text = "aé€😀\n" * 40 + "tail"
for enc in ("utf-8", "utf-8-sig", "utf-16", "utf-16-le", "utf-16-be", "utf-32", "latin-1", "ascii", "cp1252"):
    try:
        data = text.encode(enc)
        body = text
    except UnicodeEncodeError:
        body = "abc\nxyz\n" * 30
        data = body.encode(enc)
    write_bytes(data)
    with open(P, encoding=enc, newline="") as f:
        f._CHUNK_SIZE = 5
        cookies, lines = [], []
        while True:
            cookie = f.tell()
            line = f.readline()
            if not line:
                break
            cookies.append(cookie)
            lines.append(line)
        ok = "".join(lines) == body
        for cookie, line in list(zip(cookies, lines))[::6]:
            f.seek(cookie)
            ok = ok and f.readline() == line
        f.seek(0)
        head = f.read(7)
        cookie = f.tell()
        rest = f.read()
        f.seek(cookie)
        ok = ok and f.read() == rest and head + rest == body
        f.seek(0)
        ok = ok and f.read(1) == body[0]
        print(enc, len(lines), ok, cookies[:3])
    with open(P, "w", encoding=enc, newline="") as f:
        for i in range(0, len(body), 17):
            f.write(body[i:i + 17])
    print(enc, "round trip", read_bytes() == data)

print("== reconfigure")
with open(P, "w+", encoding="utf-8", newline="\n") as f:
    f.write("x\n")
    f.reconfigure(line_buffering=True)
    print(f.line_buffering, f.write_through, read_bytes())
    f.reconfigure(encoding="latin-1", errors="replace")
    print(f.encoding, f.errors)
    f.write("é€\n")
    f.seek(0)
    print(repr(f.read(1)))
    show("after read", lambda: f.reconfigure(encoding="utf-8"))
    show("newline after read", lambda: f.reconfigure(newline=None))
    f.reconfigure(line_buffering=False, write_through=None)
    print(f.line_buffering)
    show("encoding type", lambda: f.reconfigure(encoding=5))
    show("errors type", lambda: f.reconfigure(errors=b"x"))
    show("newline type", lambda: f.reconfigure(newline=5))
    show("positional", lambda: f.reconfigure("utf-8"))
    show("unknown kw", lambda: f.reconfigure(bogus=1))
    show("line_buffering str", lambda: f.reconfigure(line_buffering="x"))
print(read_bytes())
t = io.TextIOWrapper(io.BytesIO(), encoding="ascii", newline="\r")
t.reconfigure(newline="\r\n", encoding="utf-16-le")
t.write("é\n")
t.flush()
print(t.encoding, t.buffer.getvalue())
t = io.TextIOWrapper(io.BytesIO(b"abc"), encoding="ascii")
print(t.read(), repr(t.reconfigure(encoding="latin-1")), t.encoding)

print("== detach and getters")
b = io.BytesIO(b"abc")
t = io.TextIOWrapper(b, encoding="ascii")
t.write("x")
print(t.detach() is b, b.getvalue())
show("detached read", lambda: t.read())
show("detached name", lambda: t.name)
show("detached closed", lambda: t.closed)
show("detached newlines", lambda: t.newlines)
show("detached chunk", lambda: t._CHUNK_SIZE)
show("detached fileno", lambda: t.fileno())
show("detached detach", lambda: t.detach())
print(repr(t), t.buffer, t.encoding, t.errors, t.line_buffering)
t = io.TextIOWrapper(io.BytesIO(), encoding="utf-8", errors="strict")
show("chunk 0", lambda: setattr(t, "_CHUNK_SIZE", 0))
show("chunk str", lambda: setattr(t, "_CHUNK_SIZE", "x"))
show("chunk del", lambda: delattr(t, "_CHUNK_SIZE"))
show("encoding set", lambda: setattr(t, "encoding", "x"))
show("buffer set", lambda: setattr(t, "buffer", None))
show("closed set", lambda: setattr(t, "closed", True))
show("name", lambda: t.name)
show("pickle", lambda: pickle.dumps(t))
print(repr(t))
t.mode = "w"
print(repr(t))
t.buffer.name = "nm"
print(repr(t))
show("uninitialized", lambda: io.TextIOWrapper.__new__(io.TextIOWrapper).read())
show("uninitialized repr", lambda: repr(io.TextIOWrapper.__new__(io.TextIOWrapper)))
u = io.TextIOWrapper.__new__(io.TextIOWrapper)
print(u.encoding, u.buffer, u.line_buffering)

print("== TextIOWrapper errors")
show("bad newline", lambda: io.TextIOWrapper(io.BytesIO(), newline="x"))
show("bad errors", lambda: io.TextIOWrapper(io.BytesIO(), errors=5))
show("bad encoding", lambda: io.TextIOWrapper(io.BytesIO(), encoding="hex"))
show("unknown encoding", lambda: io.TextIOWrapper(io.BytesIO(), encoding="nope"))
show("encoding type", lambda: io.TextIOWrapper(io.BytesIO(), encoding=5))
show("null encoding", lambda: io.TextIOWrapper(io.BytesIO(), encoding="utf\0-8"))
show("no buffer", lambda: io.TextIOWrapper())
show("write int", lambda: io.TextIOWrapper(io.BytesIO(), encoding="utf-8").write(5))
show("surrogate", lambda: io.TextIOWrapper(io.BytesIO(), encoding="utf-8").write("\udc80"))
te = io.TextIOWrapper(io.BytesIO(b"a\xffb"), encoding="utf-8", errors="replace")
print(repr(te.read()))
show("decode error", lambda: io.TextIOWrapper(io.BytesIO(b"a\xffb"), encoding="utf-8").read())
te = io.TextIOWrapper(io.BytesIO(b"a\xffb"), encoding="utf-8", errors="surrogateescape")
print(ascii(te.read()))
te = io.TextIOWrapper(io.BytesIO(), encoding="ascii", errors="backslashreplace")
te.write("é€")
te.flush()
print(te.buffer.getvalue())
show("read on writer", lambda: io.TextIOWrapper(io.BufferedWriter(io.BytesIO()), encoding="utf-8").read())
show("write on reader", lambda: io.TextIOWrapper(io.BufferedReader(io.BytesIO()), encoding="utf-8").write("x"))
show("tell unseekable", lambda: io.TextIOWrapper(io.BufferedReader(CountingRaw(b"ab")), encoding="utf-8").tell())

print("== TextIOWrapper over a custom raw stream and subclasses")
t = io.TextIOWrapper(io.BufferedReader(CountingRaw("ünïcödé\nzwei\n".encode("utf-8"), 2), 5), encoding="utf-8")
print(t.readlines(), t.seekable())


class Upper(io.TextIOWrapper):
    def readline(self, size=-1):
        return super().readline(size).upper()


u = Upper(io.BytesIO(b"x\ny\n"), encoding="utf-8")
print(list(u), repr(u))


class BadLine(io.TextIOWrapper):
    def readline(self, size=-1):
        return b"bytes"


show("bad readline", lambda: next(BadLine(io.BytesIO(b"x"), encoding="utf-8")))


class MyReader(io.BufferedReader):
    pass


m = MyReader(io.BytesIO(b"p\nq\n"))
print(list(m), repr(m))
t = io.TextIOWrapper(MyReader(io.BytesIO(b"r\ns\n")), encoding="utf-8")
print(list(t))

print("== IncrementalNewlineDecoder")
dec = io.IncrementalNewlineDecoder(None, translate=True)
print(repr(dec.decode("a\r")), repr(dec.decode("\nb")), repr(dec.newlines), dec.getstate())
print(repr(dec.decode("c\r", final=True)), repr(dec.newlines))
dec.reset()
print(repr(dec.newlines), dec.getstate())
dec = io.IncrementalNewlineDecoder(codecs.getincrementaldecoder("utf-8")(), translate=False)
print(repr(dec.decode(b"a\r")), repr(dec.decode(b"\n\xe2\x82")), dec.getstate())
print(repr(dec.decode(b"\xac\r", final=True)), repr(dec.newlines))
dec.setstate((b"", 1))
print(repr(dec.decode(b"x")), dec.getstate())
show("setstate type", lambda: dec.setstate(5))
show("setstate shape", lambda: dec.setstate((b"",)))
show("missing translate", lambda: io.IncrementalNewlineDecoder(None))
show("uninit", lambda: io.IncrementalNewlineDecoder.__new__(io.IncrementalNewlineDecoder).decode(b""))
show("non-str result", lambda: io.IncrementalNewlineDecoder(None, False).decode(b"x"))
dec = io.IncrementalNewlineDecoder(None, False)
print(repr(dec.decode("\r\n\n\r")), repr(dec.newlines))

print("== forwarded queries")
write_bytes(b"q\n")
QUERIES = ("readable", "writable", "seekable", "isatty")


def queries(obj):
    return [getattr(obj, name)() for name in QUERIES]


def text_over(buffer, fn):
    # Detached afterwards, so no wrapper closes `buffer` when it is freed.
    text = io.TextIOWrapper(buffer, encoding="ascii")
    try:
        return fn(text)
    finally:
        text.detach()


# A reader / writer over a read-write raw: the inherited `IOBase.writable` /
# `IOBase.readable` answer, not the raw stream.
rdr = io.BufferedReader(io.FileIO(P, "r+"))
wtr = io.BufferedWriter(io.FileIO(P, "r+"))
rnd = io.BufferedRandom(io.FileIO(P, "r+"))
print(queries(rdr), queries(wtr), queries(rnd))
print(text_over(rdr, queries), text_over(wtr, queries))
print(rdr.fileno() == rdr.raw.fileno(), wtr.fileno() == wtr.raw.fileno())
for f in (rdr, wtr, rnd):
    f.close()
# Instance attributes on the raw stream / buffer win over the class methods.
raw = io.FileIO(P, "r")
raw.isatty = lambda: "raw-isatty"
raw.seekable = lambda: False
br = io.BufferedReader(raw)
print(br.isatty(), br.seekable())
raw.readable = lambda: False
print(br.readable())
show("reader over unreadable raw", lambda: io.BufferedReader(raw))
raw.fileno = lambda: -7
print(br.fileno())
tw = io.TextIOWrapper(io.BufferedReader(io.FileIO(P, "r")), encoding="ascii")
tw.buffer.readable = lambda: "buffer-readable"
tw.buffer.isatty = lambda: "buffer-isatty"
print(tw.readable(), tw.isatty(), tw.seekable())
tw.close()
show("text over unseekable buffer", lambda: text_over(br, lambda t: t.tell()))
br.close()


class QuietRaw(io.FileIO):
    def isatty(self):
        return "subclass-isatty"

    def writable(self):
        return True


qb = io.BufferedReader(QuietRaw(P, "r"))
print(qb.isatty(), qb.writable(), text_over(qb, lambda t: t.isatty()))
qb.close()
closed_raw = io.FileIO(P, "r")
cb = io.BufferedReader(closed_raw)
closed_raw.close()
for name in QUERIES + ("fileno",):
    show("closed raw " + name, getattr(cb, name))

print("== class surface")
for cls in (io.FileIO, io.BufferedReader, io.BufferedWriter, io.BufferedRandom,
            io.BufferedRWPair, io.TextIOWrapper, io.IncrementalNewlineDecoder):
    print(cls.__name__, cls.__module__, cls.__qualname__)
print(issubclass(io.FileIO, io.RawIOBase), issubclass(io.TextIOWrapper, io.TextIOBase))
print(issubclass(io.BufferedRWPair, io.BufferedIOBase), issubclass(io.BufferedRandom, io.IOBase))
names = ["read1", "readinto1", "peek", "detach", "raw", "_finalizing"]
print([hasattr(io.BufferedReader, n) for n in names])
print([hasattr(io.BufferedWriter, n) for n in ["write", "flush", "readable", "read", "peek"]])
print([hasattr(io.TextIOWrapper, n) for n in ["reconfigure", "_CHUNK_SIZE", "buffer", "newlines"]])

shutil.rmtree(TMP)
print("done")
