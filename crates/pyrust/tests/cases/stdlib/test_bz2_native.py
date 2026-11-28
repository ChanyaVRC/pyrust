# CPython 3.12.3 parity for the native `bz2` / `_bz2` port (issue #3499).

import _bz2
import array
import bz2
import hashlib
import io
import os
import pathlib
import pickle
import sys
import tempfile


def show(label, fn, *args, **kwargs):
    try:
        result = fn(*args, **kwargs)
    except Exception as exc:
        print(label, "!!", type(exc).__name__, exc)
    else:
        print(label, "->", repr(result)[:120])


def kind(label, fn, *args, **kwargs):
    # Only the exception type (platform-specific OSError messages).
    try:
        fn(*args, **kwargs)
    except Exception as exc:
        print(label, "!!", type(exc).__name__)
    else:
        print(label, "-> ok")


def digest(data):
    return hashlib.sha256(data).hexdigest()[:16]


def lcg_bytes(n, seed):
    out = bytearray()
    x = seed
    while len(out) < n:
        x = (x * 6364136223846793005 + 1442695040888963407) % (1 << 64)
        out.append(x >> 56)
    return bytes(out)


def text_bytes(n, seed):
    words = [b"alpha", b"beta", b"gamma", b"delta", b"epsilon", b"zeta", b"eta", b"\n"]
    out = bytearray()
    x = seed
    while len(out) < n:
        x = (x * 1103515245 + 12345) % (1 << 31)
        out += words[x % len(words)] + b" "
    return bytes(out[:n])


# ── 1. Module surface ────────────────────────────────────────────────────────
print("__all__:", bz2.__all__)
print("__author__:", bz2.__author__)
print("modes:", bz2._MODE_CLOSED, bz2._MODE_READ, bz2._MODE_WRITE)
print("shared classes:", bz2.BZ2Compressor is _bz2.BZ2Compressor, bz2.BZ2Decompressor is _bz2.BZ2Decompressor)
print("class reprs:", repr(bz2.BZ2Compressor), repr(bz2.BZ2Decompressor), repr(bz2.BZ2File))
print("modules:", bz2.BZ2Compressor.__module__, bz2.BZ2Decompressor.__module__, bz2.BZ2File.__module__)
print("_bz2 names:", sorted(n for n in dir(_bz2) if not n.startswith("__")))
print("bz2 names:", sorted(n for n in dir(bz2) if not n.startswith("__")))
print("imports:", bz2.io is io, bz2.os is os, bz2._builtin_open is open, bz2._compression.__name__)
print("BZ2File is BufferedIOBase:", issubclass(bz2.BZ2File, io.BufferedIOBase), issubclass(bz2.BZ2File, io.IOBase))
print("BZ2File base:", bz2.BZ2File.__bases__[0].__name__, bz2.BZ2File.__bases__[0].__module__)
print("module doc:", bz2.__doc__.splitlines()[0])
print("class docs:", bz2.BZ2File.__doc__.splitlines()[0], "|", bz2.BZ2Compressor.__doc__.splitlines()[0], "|", bz2.BZ2Decompressor.__doc__.splitlines()[0])
print("function docs:", bz2.open.__doc__.splitlines()[0], "|", bz2.compress.__doc__.splitlines()[0], "|", bz2.decompress.__doc__.splitlines()[0])
print("method docs:", bz2.BZ2File.read.__doc__.splitlines()[0], "|", bz2.BZ2File.seek.__doc__.splitlines()[0])

# ── 2. One-shot compress / decompress ───────────────────────────────────────
payloads = {
    "empty": b"",
    "one": b"x",
    "repetitive": b"abc" * 5000,
    "zeros": bytes(70000),
    "random": lcg_bytes(20000, 7),
    "text": text_bytes(30000, 3),
    "all-bytes": bytes(range(256)) * 40,
}
for level in range(1, 10):
    row = []
    for name, data in payloads.items():
        comp = bz2.compress(data, level)
        assert bz2.decompress(comp) == data, (level, name)
        row.append(digest(comp))
    print("level", level, " ".join(row))
print("default level == 9:", bz2.compress(b"hello") == bz2.compress(b"hello", 9) == bz2.compress(b"hello", compresslevel=9))
print("empty stream:", bz2.compress(b"").hex())
print("hello stream:", bz2.compress(b"hello world").hex())

big = text_bytes(260000, 11) + lcg_bytes(60000, 5)
for level in (1, 2, 9):
    comp = bz2.compress(big, level)
    print("big level", level, len(comp), digest(comp), bz2.decompress(comp) == big)

# Compressed by CPython 3.12.3 (level 3) and a three-stream concatenation.
CPY_SINGLE = bytes.fromhex(
    "425a6833314159265359a66a5ce2000044ff807fffffffff833810080040001a499c3020006877ea26000000000000003b"
    "ffd554c81a4c26262608c98004cd068c91082ff18720928b30d38f41149351559761969b71d79f821be3dc005fc1800600"
    "134f453b36eef2444472263990158909f39ce320233c1012121293cf4424a427c940989498f62ee48a70a1214cd4b9c4"
)
CPY_MULTI = bytes.fromhex(
    "425a6831314159265359729687dd0000041180000222039c0420003100302069934008949f73f177245385090729687dd0"
    "425a683917724538509000000000425a6835314159265359fc6445070000049180000222421c002000221a608430211782"
    "b10cbe2ee48a70a121f8c88a0e"
)
single = bz2.decompress(CPY_SINGLE)
print("cpython single:", single[:40], len(single), single == b"CPython 3.12.3 bz2 cross-check: " * 7 + bytes(range(40)))
print("cpython single recompress identical:", bz2.compress(single, 3) == CPY_SINGLE)
print("cpython multi:", bz2.decompress(CPY_MULTI))
print("cpython multi recompress identical:", bz2.compress(b"stream-one|", 1) + bz2.compress(b"", 9) + bz2.compress(b"stream-three", 5) == CPY_MULTI)

multi = bz2.compress(b"a") + bz2.compress(b"b") + bz2.compress(b"", 2) + bz2.compress(b"cdef" * 100, 4)
print("multi-stream:", digest(bz2.decompress(multi)), bz2.decompress(multi)[:8])
print("trailing garbage:", bz2.decompress(bz2.compress(b"data") + b"garbage!"))
print("trailing zeros:", bz2.decompress(bz2.compress(b"data") + bytes(10)))
show("trailing B", bz2.decompress, bz2.compress(b"data") + b"B")
show("trailing BZh9", bz2.decompress, bz2.compress(b"data") + b"BZh9")
show("decompress empty", bz2.decompress, b"")
show("decompress None", bz2.decompress, None)
show("decompress []", bz2.decompress, [])
show("decompress garbage", bz2.decompress, b"not bz2 at all")
show("decompress BZh only", bz2.decompress, b"BZh9")
hello = bz2.compress(b"hello world" * 50)
show("decompress truncated", bz2.decompress, hello[:-5])
show("decompress truncated half", bz2.decompress, hello[: len(hello) // 2])
corrupt = bytearray(hello)
corrupt[len(corrupt) // 2] ^= 0x55
show("decompress corrupt", bz2.decompress, bytes(corrupt))
show("decompress bad crc", bz2.decompress, hello[:-1] + bytes([hello[-1] ^ 1]))
show("decompress str", bz2.decompress, "abc")
show("compress str", bz2.compress, "abc")
show("compress int", bz2.compress, 5)
show("compress level 0", bz2.compress, b"x", 0)
show("compress level 10", bz2.compress, b"x", 10)
show("compress level float", bz2.compress, b"x", 1.5)
show("compress level str", bz2.compress, b"x", "9")
show("compress no args", bz2.compress)
show("compress kw", bz2.compress, data=b"kw", compresslevel=1)
show("compress bad kw", bz2.compress, b"x", level=1)
show("decompress 2 args", bz2.decompress, b"", b"")
print("bytes-like:", bz2.decompress(bytearray(bz2.compress(bytearray(b"ba")))), bz2.decompress(memoryview(bz2.compress(memoryview(b"mv")))))
print("array input:", bz2.decompress(bz2.compress(array.array("H", [1, 2, 3]))))

# ── 3. BZ2Compressor ─────────────────────────────────────────────────────────
c = bz2.BZ2Compressor(5)
parts = [c.compress(chunk) for chunk in [b"part one ", b"part two " * 4000, b"", bytearray(b"three"), memoryview(b"four")]]
print("compress parts:", [len(p) for p in parts])
tail = c.flush()
streamed = b"".join(parts) + tail
print("streamed == one-shot:", streamed == bz2.compress(b"part one " + b"part two " * 4000 + b"threefour", 5))
show("compress after flush", c.compress, b"x")
show("compress empty after flush", c.compress, b"")
show("flush again", c.flush)
big_c = bz2.BZ2Compressor(1)
big_parts = [big_c.compress(big[i : i + 50000]) for i in range(0, len(big), 50000)]
big_parts.append(big_c.flush())
print("big streaming sizes:", [len(p) for p in big_parts])
print("big streaming == one-shot:", b"".join(big_parts) == bz2.compress(big, 1))
show("C()", lambda: type(bz2.BZ2Compressor()).__name__)
show("C(0)", bz2.BZ2Compressor, 0)
show("C(10)", bz2.BZ2Compressor, 10)
show("C(-1)", bz2.BZ2Compressor, -1)
show("C(True)", lambda: type(bz2.BZ2Compressor(True)).__name__)
show("C(2.0)", bz2.BZ2Compressor, 2.0)
show("C('5')", bz2.BZ2Compressor, "5")
show("C(2**40)", bz2.BZ2Compressor, 2**40)
show("C(kw)", bz2.BZ2Compressor, compresslevel=5)
show("C(1, 2)", bz2.BZ2Compressor, 1, 2)
c2 = bz2.BZ2Compressor()
show("c.compress()", c2.compress)
show("c.compress(1, 2)", c2.compress, b"a", b"b")
show("c.compress(str)", c2.compress, "text")
show("c.compress(kw)", c2.compress, data=b"x")
show("c.flush(1)", c2.flush, 1)
show("pickle compressor", pickle.dumps, c2)


class Index:
    def __index__(self):
        return 3


c3 = bz2.BZ2Compressor(Index())
print("C(__index__) roundtrip:", bz2.decompress(c3.compress(b"idx") + c3.flush()))

# ── 4. BZ2Decompressor ───────────────────────────────────────────────────────
d = bz2.BZ2Decompressor()
print("fresh:", d.eof, d.needs_input, d.unused_data)
data = bz2.compress(b"Hello, BZip2 world! " * 500)
pieces = []
first = d.decompress(data + b"TRAILER", max_length=100)
pieces.append(first)
print("max_length=100:", len(first), d.eof, d.needs_input, d.unused_data)
steps = []
while not d.eof:
    chunk = d.decompress(b"", max_length=3000)
    pieces.append(chunk)
    steps.append((len(chunk), d.eof, d.needs_input))
print("drain steps:", steps)
print("drained:", b"".join(pieces) == b"Hello, BZip2 world! " * 500, d.unused_data)
show("after eof", d.decompress, b"")
show("after eof data", d.decompress, b"more")

d = bz2.BZ2Decompressor()
print("max_length=0:", d.decompress(data, 0), d.eof, d.needs_input, d.unused_data)
print("then all:", len(d.decompress(b"")), d.eof, d.needs_input)
d = bz2.BZ2Decompressor()
print("empty stream max_length=0:", d.decompress(bz2.compress(b""), 0), d.eof, d.needs_input)

# Byte-by-byte feed: the output chunk sizes are CPython's.
d = bz2.BZ2Decompressor()
sizes = []
out = bytearray()
for i in range(len(data)):
    chunk = d.decompress(data[i : i + 1])
    if chunk:
        sizes.append((i, len(chunk)))
    out += chunk
print("byte-by-byte:", sizes, bytes(out) == b"Hello, BZip2 world! " * 500, d.eof, d.needs_input)

big_comp = bz2.compress(big, 1)
d = bz2.BZ2Decompressor()
sizes = []
for i in range(0, len(big_comp), 4096):
    sizes.append(len(d.decompress(big_comp[i : i + 4096])))
print("big 4096-chunks:", sizes, d.eof)
d = bz2.BZ2Decompressor()
lengths = []
chunk = d.decompress(big_comp, 100000)
lengths.append((len(chunk), d.needs_input))
while not d.eof:
    chunk = d.decompress(b"", 100000)
    lengths.append((len(chunk), d.needs_input))
print("big max_length=100000:", lengths)
d = bz2.BZ2Decompressor()
print("unlimited one call:", len(d.decompress(big_comp)), d.eof, d.needs_input)

d = bz2.BZ2Decompressor()
first_stream = bz2.compress(b"first")
print("multi-stream decompressor:", d.decompress(first_stream + bz2.compress(b"second")), d.eof, digest(d.unused_data))
d = bz2.BZ2Decompressor()
print("split header:", d.decompress(first_stream[:2]), d.needs_input, d.decompress(first_stream[2:]), d.eof)
d = bz2.BZ2Decompressor()
show("corrupt stream", d.decompress, b"BZh9xxxxxxxxxxxxxxx")
d = bz2.BZ2Decompressor()
show("bad magic", d.decompress, b"XYZ")
d = bz2.BZ2Decompressor()
corrupt_body = bytearray(data)
corrupt_body[20] ^= 0xFF
show("corrupt body", d.decompress, bytes(corrupt_body))

show("D(1)", bz2.BZ2Decompressor, 1)
show("D(kw)", bz2.BZ2Decompressor, x=1)
d = bz2.BZ2Decompressor()
show("d.decompress()", d.decompress)
show("d.decompress(3 args)", d.decompress, b"", 1, 2)
show("d.decompress(str)", d.decompress, "abc")
show("d.decompress(max str)", d.decompress, b"", "x")
show("d.decompress(max float)", d.decompress, b"", 1.5)
show("d.decompress(bad kw)", d.decompress, b"", foo=1)
show("d.decompress(dup kw)", d.decompress, b"", data=b"")
show("d.decompress(kw)", d.decompress, data=b"", max_length=5)
show("d.decompress(max Index)", d.decompress, b"", Index())
show("set eof", setattr, d, "eof", True)
show("set needs_input", setattr, d, "needs_input", False)
show("set unused_data", setattr, d, "unused_data", b"")
print("attr types:", type(d.eof).__name__, type(d.needs_input).__name__, type(d.unused_data).__name__)
show("pickle decompressor", pickle.dumps, d)

# ── 5. BZ2File over BytesIO ──────────────────────────────────────────────────
lines = [b"line %d %s\n" % (i, b"x" * (i % 13)) for i in range(400)]
raw = io.BytesIO()
with bz2.BZ2File(raw, "wb", compresslevel=6) as f:
    print("w props:", f.readable(), f.writable(), f.seekable(), f.closed, f.tell(), f.isatty(), f.flush())
    print("write:", f.write(b"".join(lines[:200])), f.tell())
    print("writelines:", f.writelines(lines[200:]), f.tell())
    print("write bytearray/memoryview/array:", f.write(bytearray(b"")), f.write(memoryview(b"")), f.write(array.array("B")))
    show("w read", f.read)
    show("w read1", f.read1)
    show("w readline", f.readline)
    show("w peek", f.peek)
    show("w seek", f.seek, 0)
    show("w write str", f.write, "text")
    show("w write int", f.write, 1)
    show("w truncate", f.truncate)
    show("w detach", f.detach)
    show("w fileno", f.fileno)
    show("w name", getattr, f, "name")
    show("w mode", getattr, f, "mode")
print("closed after with:", f.closed, raw.closed)
payload = b"".join(lines)
print("written ok:", bz2.decompress(raw.getvalue()) == payload, raw.getvalue() == bz2.compress(payload, 6))

raw.seek(0)
f = bz2.BZ2File(raw)
print("r props:", f.readable(), f.writable(), f.seekable(), f.closed, f.tell())
print("read(10):", f.read(10), f.tell())
print("peek:", len(f.peek()) > 0, f.peek()[:5], f.tell())
print("read1(7):", f.read1(7), f.tell())
print("read1():", len(f.read1()), f.tell())
print("readline:", f.readline(), f.tell())
print("readline(5):", f.readline(5), f.readline(0), f.readline(-1), f.tell())
buf = bytearray(16)
print("readinto:", f.readinto(buf), bytes(buf), f.tell())
mv = memoryview(bytearray(8))
print("readinto memoryview:", f.readinto(mv), mv.tobytes())
arr = array.array("H", [0, 0])
print("readinto array:", f.readinto(arr), arr.tobytes())
print("readinto1:", f.readinto1(bytearray(5)), f.tell())
print("seek(0):", f.seek(0), f.read(5))
print("seek cur:", f.seek(100, io.SEEK_CUR), f.read(5))
print("seek back:", f.seek(-50, 1), f.read(5))
print("seek end:", f.seek(-20, io.SEEK_END), f.read())
print("seek past end:", f.seek(10, 2), f.tell(), f.read(), f.read(10), f.read1(10), f.peek(), f.readline())
print("seek negative:", f.seek(-5), f.tell())
print("seek big:", f.seek(10**6), f.tell())
f.seek(0)
print("readlines(hint=30):", f.readlines(30))
print("readlines(hint=0) count:", len(f.readlines(0)))
f.seek(0)
print("readlines(-1) == lines:", f.readlines(-1) == lines)
f.seek(0)
print("iter == lines:", list(f) == lines)
f.seek(0)
print("next:", next(f), next(iter(f)))
f.seek(0)
print("read all:", f.read() == payload, f.read(), f.tell())
f.seek(0)
print("read(None):", len(f.read(None)))
f.seek(5)
print("read(0):", f.read(0), f.tell())
show("read(-2)", f.read, -2)
show("read('x')", f.read, "x")
show("read1(None)", f.read1, None)
show("readline(None)", f.readline, None)
show("readline(1.0)", f.readline, 1.0)
show("readline(Index)", f.readline, Index())
show("readlines(None)", f.readlines, None)
show("peek('x')", f.peek, "x")
show("seek('x')", f.seek, "x")
show("seek(1.5)", f.seek, 1.5)
show("seek whence 'x'", f.seek, 0, "x")
show("seek whence -1", f.seek, 0, -1)
show("seek whence 7", f.seek, 0, 7)
show("readinto bytes", f.readinto, b"xx")
show("readinto int", f.readinto, 5)
show("r write", f.write, b"x")
show("r writelines", f.writelines, [b"x"])
show("r truncate", f.truncate)
print("r flush/isatty:", f.flush(), f.isatty())
f.close()
print("closed:", f.closed, raw.closed)
for name, args in [
    ("read", ()), ("read1", ()), ("readline", ()), ("readlines", ()), ("peek", ()), ("readinto", (bytearray(1),)),
    ("write", (b"x",)), ("writelines", ([b"x"],)), ("seek", (0,)), ("tell", ()), ("fileno", ()),
    ("seekable", ()), ("readable", ()), ("writable", ()), ("flush", ()), ("isatty", ()), ("__iter__", ()),
    ("__enter__", ()), ("__next__", ()), ("truncate", ()), ("close", ()),
]:
    show("closed." + name, getattr(f, name), *args)

# Multi-stream, empty stream, trailing garbage, truncation.
show("multi BZ2File", lambda: bz2.BZ2File(io.BytesIO(CPY_MULTI)).read())
show("multi readlines", lambda: bz2.BZ2File(io.BytesIO(bz2.compress(b"a\nb") + bz2.compress(b"c\nd\n"))).readlines())
show("empty file", lambda: bz2.BZ2File(io.BytesIO(b"")).read())
show("empty stream file", lambda: bz2.BZ2File(io.BytesIO(bz2.compress(b""))).read())
show("garbage after stream", lambda: bz2.BZ2File(io.BytesIO(bz2.compress(b"ok") + b"junk")).read())
show("garbage only", lambda: bz2.BZ2File(io.BytesIO(b"junk")).read())
show("truncated file", lambda: bz2.BZ2File(io.BytesIO(hello[:-5])).read())
show("truncated after stream", lambda: bz2.BZ2File(io.BytesIO(bz2.compress(b"ok") + b"BZh9")).read())
big_file = bz2.BZ2File(io.BytesIO(big_comp))
print("big read(100000) sizes:", [len(big_file.read(100000)) for _ in range(5)])
big_file.seek(123456)
print("big seek/read:", big_file.read(10) == big[123456:123466], big_file.tell())
big_file.seek(-1000, 2)
print("big seek end:", big_file.read() == big[-1000:], big_file.tell())
print("big read1 sizes:", [len(big_file.read1(50000)) for _ in range(2)])
big_file.close()


class NoSeek(io.RawIOBase):
    def __init__(self, data):
        self._data = io.BytesIO(data)

    def readable(self):
        return True

    def read(self, n=-1):
        return self._data.read(n)

    def seekable(self):
        return False


ns = bz2.BZ2File(NoSeek(bz2.compress(b"no seek data")))
print("non-seekable:", ns.seekable(), ns.read(3))
show("non-seekable seek", ns.seek, 0)
ns.close()


class ReadOnly:
    def __init__(self, data):
        self.data = data
        self.calls = []

    def read(self, n):
        self.calls.append(n)
        out, self.data = self.data[:n], self.data[n:]
        return out


ro = ReadOnly(big_comp)
rf = bz2.BZ2File(ro)
print("plain reader object:", len(rf.read()) == len(big), ro.calls[:3], len(ro.calls))
show("plain reader seekable", rf.seekable)
rf.close()


class Sink:
    def __init__(self):
        self.chunks = []

    def write(self, b):
        self.chunks.append(bytes(b))
        return len(b)


sink = Sink()
wf = bz2.BZ2File(sink, "w")
wf.write(b"abc")
wf.write(b"")
print("write calls before close:", [len(c) for c in sink.chunks])
wf.close()
print("write calls after close:", len(sink.chunks), bz2.decompress(b"".join(sink.chunks)))
wf.close()
print("double close ok:", wf.closed)


# A file collected while open is closed (and so flushed) by `IOBase.__del__`.
def write_and_drop(target):
    f = bz2.BZ2File(target, "w")
    f.write(b"dropped without close")


dropped = io.BytesIO()
write_and_drop(dropped)
print("collected writer flushed:", bz2.decompress(dropped.getvalue()))


def text_and_drop(target):
    f = bz2.open(target, "wt", encoding="utf-8")
    f.write("text dropped")


dropped = io.BytesIO()
text_and_drop(dropped)
print("collected text writer flushed:", bz2.decompress(dropped.getvalue()))


def raise_with_open_file():
    f = bz2.BZ2File(io.BytesIO(), "w")
    raise KeyError("boom")


try:
    raise_with_open_file()
except KeyError as exc:
    print("traceback kept:", type(exc).__name__, exc.__traceback__.tb_next.tb_frame.f_code.co_name)

# Constructor errors.
show("BZ2File()", bz2.BZ2File)
show("BZ2File(None)", bz2.BZ2File, None)
show("BZ2File(5)", bz2.BZ2File, 5)
show("BZ2File(obj)", bz2.BZ2File, object())
show("BZ2File mode 'z'", bz2.BZ2File, io.BytesIO(), "z")
show("BZ2File mode 'rt'", bz2.BZ2File, io.BytesIO(), "rt")
show("BZ2File mode 'r+'", bz2.BZ2File, io.BytesIO(), "r+")
show("BZ2File mode b'r'", bz2.BZ2File, io.BytesIO(), b"r")
show("BZ2File level 0", bz2.BZ2File, io.BytesIO(), "w", compresslevel=0)
show("BZ2File level 10 read", bz2.BZ2File, io.BytesIO(), "r", compresslevel=10)
show("BZ2File level float read", lambda: bz2.BZ2File(io.BytesIO(), "r", compresslevel=5.0).closed)
show("BZ2File level float write", bz2.BZ2File, io.BytesIO(), "w", compresslevel=5.0)
show("BZ2File level str", bz2.BZ2File, io.BytesIO(), "w", compresslevel="x")
show("BZ2File positional level", bz2.BZ2File, io.BytesIO(), "w", 5)
show("BZ2File bad kw", bz2.BZ2File, io.BytesIO(), foo=1)
show("BZ2File kw args", lambda: bz2.BZ2File(filename=io.BytesIO(), mode="w").writable())
for mode in ["", "r", "rb", "w", "wb", "x", "xb", "a", "ab"]:
    fobj = bz2.BZ2File(io.BytesIO(bz2.compress(b"m")) if mode in ("", "r", "rb") else io.BytesIO(), mode)
    print("mode", repr(mode), fobj.readable(), fobj.writable())
    fobj.close()

# ── 6. Files on disk ─────────────────────────────────────────────────────────
with tempfile.TemporaryDirectory(prefix="pyrust_bz2_native_") as tmp:
    p = os.path.join(tmp, "data.bz2")
    with bz2.BZ2File(p, "w") as f:
        f.write(b"first stream\n")
        print("disk fileno int:", isinstance(f.fileno(), int))
    with bz2.BZ2File(pathlib.Path(p), "a", compresslevel=1) as f:
        f.write(b"second stream\n")
    with bz2.BZ2File(os.fsencode(p), "rb") as f:
        print("bytes path read:", f.read())
    with bz2.BZ2File(pathlib.Path(p)) as f:
        print("PathLike lines:", list(f))
    with open(p, "rb") as fh:
        print("disk bytes == concat:", fh.read() == bz2.compress(b"first stream\n", 9) + bz2.compress(b"second stream\n", 1))
    kind("xb existing", bz2.BZ2File, p, "xb")
    px = os.path.join(tmp, "excl.bz2")
    with bz2.BZ2File(px, "x") as f:
        f.write(b"exclusive")
    print("x read:", bz2.BZ2File(px).read())
    kind("missing file", bz2.BZ2File, os.path.join(tmp, "missing.bz2"))
    with bz2.open(p, "rb") as f:
        print("open rb:", f.read())
    with bz2.open(p) as f:
        print("open default:", type(f).__name__, f.readline())

    # Text mode.
    pt = os.path.join(tmp, "text.bz2")
    with bz2.open(pt, "wt", encoding="utf-8") as f:
        print("wt:", repr(f), type(f).__name__, f.encoding, f.errors, f.newlines, f.line_buffering, f.write_through)
        print("wt write:", f.write("héllo テスト\n"), f.write("second line\nthird"), f.writelines(["\n", "fourth\n"]))
        print("wt props:", f.readable(), f.writable(), f.seekable(), f.closed, type(f.buffer).__name__)
        show("wt read", f.read)
        show("wt readline", f.readline)
        show("wt tell", f.tell)
        show("wt seek", f.seek, 0)
        show("wt write bytes", f.write, b"x")
        show("wt name", getattr, f, "name")
    print("wt closed:", f.closed)
    with bz2.open(pt, "at", encoding="utf-8", newline="\n") as f:
        f.write("appended\n")
    with open(pt, "rb") as fh:
        raw_bytes = bz2.decompress(fh.read())
    print("text bytes:", raw_bytes == ("héllo テスト\nsecond line\nthird\nfourth\n".replace("\n", os.linesep) + "appended\n").encode())
    with bz2.open(pt, "rt", encoding="utf-8") as f:
        print("rt:", repr(f), f.readable(), f.writable(), f.seekable(), f.newlines)
        print("rt lines:", list(f))
        print("rt newlines:", f.newlines)
    with bz2.open(pt, "rt", encoding="utf-8") as f:
        print("rt read(3):", f.read(3), f.tell())
        print("rt readline:", repr(f.readline()), f.tell())
        print("rt readline(4):", repr(f.readline(4)), repr(f.readline(0)))
        pos = f.tell()
        rest = f.read()
        print("rt rest:", repr(rest))
        print("rt seek back:", f.seek(pos) == pos, f.read() == rest)
        print("rt seek 0:", f.seek(0), repr(f.read(4)))
        show("rt seek cur 0", f.seek, 0, 1)
        show("rt seek cur 1", f.seek, 1, 1)
        show("rt seek end 0", lambda: (f.seek(0, 2), f.read()))
        show("rt seek end 1", f.seek, 1, 2)
        show("rt seek whence 3", f.seek, 0, 3)
        show("rt seek negative", f.seek, -1)
        show("rt write", f.write, "x")
        f.seek(0)
        print("rt readlines(10):", f.readlines(10))
        f.seek(0)
        next(f)
        show("rt tell during iteration", f.tell)
        print("rt drain:", len(list(f)), f.tell() > 0)
    pmb = os.path.join(tmp, "multibyte.bz2")
    with bz2.open(pmb, "wt", encoding="utf-8", newline="") as f:
        f.write("éèê" * 3000 + "\n" + "あい" * 5000)
    with bz2.open(pmb, "rt", encoding="utf-8", newline="") as f:
        a = f.read(5)
        cookie = f.tell()
        b = f.read(9000)
        print("multibyte cookie:", cookie, a, len(b))
        f.seek(cookie)
        print("multibyte replay:", f.read(9000) == b)
        f.read(4000)
        cookie2 = f.tell()
        c = f.read(10)
        f.seek(cookie2)
        print("multibyte cookie2:", cookie2, f.read(10) == c, repr(c[:3]))
    with bz2.open(os.path.join(tmp, "x.bz2"), "xt", encoding="utf-8") as f:
        f.write("exclusive text")
    with bz2.open(os.path.join(tmp, "x.bz2"), "rt", encoding="utf-8") as f:
        print("xt read:", f.read())
    kind("xt existing", bz2.open, os.path.join(tmp, "x.bz2"), "xt", encoding="utf-8")

# Newline handling through BytesIO.
for newline in [None, "", "\n", "\r", "\r\n"]:
    raw = io.BytesIO()
    with bz2.open(raw, "wt", encoding="utf-8", newline=newline) as f:
        f.write("a\nb\r\nc\rd\n")
    written = bz2.decompress(raw.getvalue())
    if newline is None:
        written = written.replace(os.linesep.encode(), b"<LS>")
    print("newline write", repr(newline), written)
    raw = io.BytesIO(bz2.compress(b"a\nb\r\nc\rd\r\ne"))
    with bz2.open(raw, "rt", encoding="utf-8", newline=newline) as f:
        print("newline read", repr(newline), f.readlines(), f.newlines)
    raw.seek(0)
    with bz2.open(raw, "rt", encoding="utf-8", newline=newline) as f:
        print("newline read()", repr(newline), repr(f.read()))

# Errors handlers, line buffering, encodings.
raw = io.BytesIO(bz2.compress(b"ok \xff\xfe bad"))
with bz2.open(raw, "rt", encoding="utf-8", errors="replace") as f:
    print("errors=replace:", repr(f.read()), f.errors)
raw.seek(0)
with bz2.open(raw, "rt", encoding="utf-8", errors="ignore") as f:
    print("errors=ignore:", repr(f.read()))
raw.seek(0)
with bz2.open(raw, "rt", encoding="utf-8") as f:
    show("errors=strict", f.read)
raw = io.BytesIO()
with bz2.open(raw, "wt", encoding="latin-1") as f:
    f.write("café")
    show("latin-1 unencodable", f.write, "テ")
print("latin-1 bytes:", bz2.decompress(raw.getvalue()))
raw = io.BytesIO()
with bz2.open(raw, "wt", encoding="utf-16") as f:
    f.write("bom")
# A non-seekable writer gets no BOM (textio.c's encodefunc fast path).
print("utf-16 bytes:", bz2.decompress(raw.getvalue()))
raw = io.BytesIO(bz2.compress("﻿bom".encode("utf-16-le")))
with bz2.open(raw, "rt", encoding="utf-16") as f:
    print("utf-16 read:", f.read())

# bz2.open argument validation.
show("open rtb", bz2.open, io.BytesIO(), "rtb")
show("open zt", bz2.open, io.BytesIO(), "zt")
show("open bad mode", bz2.open, io.BytesIO(), "q")
show("open mode bytes", bz2.open, io.BytesIO(), b"rb")
show("open enc bin", bz2.open, io.BytesIO(), "rb", encoding="utf-8")
show("open errors bin", bz2.open, io.BytesIO(), "wb", errors="strict")
show("open newline bin", bz2.open, io.BytesIO(), "ab", newline="\n")
show("open newline bad", bz2.open, io.BytesIO(), "wt", encoding="utf-8", newline="x")
show("open newline int", bz2.open, io.BytesIO(), "wt", encoding="utf-8", newline=5)
show("open encoding int", bz2.open, io.BytesIO(), "wt", encoding=5)
show("open errors int", bz2.open, io.BytesIO(), "wt", encoding="utf-8", errors=5)
show("open unknown encoding", bz2.open, io.BytesIO(), "wt", encoding="no-such-codec")
show("open rot13", bz2.open, io.BytesIO(), "wt", encoding="rot13")
show("open no args", bz2.open)
show("open bad kw", bz2.open, io.BytesIO(), foo=1)
show("open level", lambda: bz2.open(io.BytesIO(), "wb", 1).writable())
show("open level 0", bz2.open, io.BytesIO(), "wb", 0)
mem = io.BytesIO()
with bz2.open(mem, "w", 2) as f:
    f.write(b"level two")
print("open level 2 bytes:", mem.getvalue() == bz2.compress(b"level two", 2))
tw = bz2.open(io.BytesIO(), "wt", encoding="utf-8")
tw.close()
for name, args in [("write", ("x",)), ("read", ()), ("readline", ()), ("flush", ()), ("tell", ()), ("__iter__", ()), ("__enter__", ()), ("close", ())]:
    show("text closed." + name, getattr(tw, name), *args)
print("text closed:", tw.closed)
print("done")
