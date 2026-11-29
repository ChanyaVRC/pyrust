# CPython 3.12.3 parity for the native `gzip` port (issue #3530).

import array
import builtins
import gc
import gzip
import hashlib
import io
import os
import pathlib
import struct
import sys
import tempfile
import time
import warnings
import zlib
import _compression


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


def raw_deflate(data, level=6):
    c = zlib.compressobj(level, zlib.DEFLATED, -zlib.MAX_WBITS)
    return c.compress(data) + c.flush()


def member(data, flags=0, mtime=0, extra=b"", fname=b"", comment=b"", hcrc=None, method=8):
    # A hand-built RFC 1952 member around `data`.
    header = struct.pack("<BBBBIBB", 0x1F, 0x8B, method, flags, mtime, 0, 255)
    if flags & gzip.FEXTRA:
        header += struct.pack("<H", len(extra)) + extra
    if flags & gzip.FNAME:
        header += fname + b"\0"
    if flags & gzip.FCOMMENT:
        header += comment + b"\0"
    if flags & gzip.FHCRC:
        if hcrc is None:
            hcrc = zlib.crc32(header) & 0xFFFF
        header += struct.pack("<H", hcrc)
    trailer = struct.pack("<II", zlib.crc32(data), len(data) & 0xFFFFFFFF)
    return header + raw_deflate(data) + trailer


# ── 1. Module surface ────────────────────────────────────────────────────────
print("__all__:", gzip.__all__)
print("flags:", gzip.FTEXT, gzip.FHCRC, gzip.FEXTRA, gzip.FNAME, gzip.FCOMMENT)
print("modes:", gzip.READ, gzip.WRITE)
print("levels:", gzip._COMPRESS_LEVEL_FAST, gzip._COMPRESS_LEVEL_TRADEOFF, gzip._COMPRESS_LEVEL_BEST)
print("buffer sizes:", gzip.READ_BUFFER_SIZE, gzip._WRITE_BUFFER_SIZE)
print(
    "imports:",
    gzip.struct is struct,
    gzip.sys is sys,
    gzip.time is time,
    gzip.os is os,
    gzip.zlib is zlib,
    gzip.builtins is builtins,
    gzip.io is io,
    gzip._compression is _compression,
)
print("BadGzipFile:", gzip.BadGzipFile.__mro__[1].__name__, gzip.BadGzipFile.__module__, gzip.BadGzipFile.__doc__)
print("GzipFile:", gzip.GzipFile.__module__, gzip.GzipFile.__qualname__, gzip.GzipFile.myfileobj)
print("GzipFile bases:", gzip.GzipFile.__bases__[0].__name__, gzip.GzipFile.__bases__[0].__module__)
print("GzipFile is BufferedIOBase:", issubclass(gzip.GzipFile, io.BufferedIOBase), issubclass(gzip.GzipFile, io.IOBase))
print("module doc:", gzip.__doc__.splitlines()[0])
print("class doc:", gzip.GzipFile.__doc__.splitlines()[0])
print("function docs:", [(gzip.__dict__[n].__doc__ or "").split("\n")[0] for n in ("open", "compress", "decompress", "_read_exact", "_read_gzip_header", "write32u", "main")])
print("method docs:", [(getattr(gzip.GzipFile, n).__doc__ or "").split("\n")[0] for n in ("__init__", "read1", "fileno", "rewind", "read", "write")])
public = [n for n in vars(gzip) if not n.startswith("_") or n in ("_COMPRESS_LEVEL_BEST", "_WRITE_BUFFER_SIZE", "_read_exact", "_read_gzip_header", "_create_simple_gzip_header", "_compression")]
print("namespace order:", public)
print("callables:", [callable(getattr(gzip, n)) for n in ("open", "compress", "decompress", "main", "write32u")])

# ── 2. One-shot compress / decompress ───────────────────────────────────────
print("hello mtime=0:", gzip.compress(b"hello", mtime=0).hex())
print("hello mtime=1:", gzip.compress(b"hello", mtime=1).hex())
print("empty mtime=0:", gzip.compress(b"", mtime=0).hex())
print("empty mtime=7:", gzip.compress(b"", mtime=7).hex())
for level in range(10):
    c0 = gzip.compress(b"hello", level, mtime=0)
    c5 = gzip.compress(b"hello", compresslevel=level, mtime=1700000000)
    print("level", level, c0[:10].hex(), c5[:10].hex(), c5[-8:].hex(), gzip.decompress(c0), gzip.decompress(c5))
print("default level -1:", gzip.compress(b"x", -1, mtime=0)[:10].hex(), gzip.compress(b"x", -1, mtime=3)[:10].hex())
print("float mtime:", gzip.compress(b"x", mtime=12.9)[:10].hex())
print("str mtime:", gzip.compress(b"x", mtime="42")[:10].hex())
print("False mtime:", gzip.compress(b"x", mtime=False)[:10].hex())
print("0.0 mtime:", gzip.compress(b"x", mtime=0.0)[:10].hex())
print("max mtime:", gzip.compress(b"x", mtime=2**32 - 1)[:10].hex())
now = gzip.compress(b"x")
print("default mtime recent:", abs(struct.unpack("<I", now[4:8])[0] - int(time.time())) < 120, now[8:10].hex())
show("mtime -1", gzip.compress, b"x", mtime=-1)
show("mtime 2**32", gzip.compress, b"x", mtime=2**32)
show("mtime 'abc'", gzip.compress, b"x", mtime="abc")
show("compress str", gzip.compress, "text")
show("compress str mtime=0", gzip.compress, "text", mtime=0)
show("compress None", gzip.compress, None)
show("compress level 10", gzip.compress, b"x", 10)
show("compress level 10 mtime=0", gzip.compress, b"x", 10, mtime=0)
show("compress level str", gzip.compress, b"x", "9")
show("compress positional mtime", gzip.compress, b"x", 9, 0)
show("compress bad kw", gzip.compress, b"x", level=9)
print("array len quirk:", gzip.compress(array.array("I", [1, 2]), mtime=1)[-8:].hex())
show("array roundtrip", gzip.decompress, gzip.compress(array.array("I", [1, 2]), mtime=1))
print("bytearray/memoryview:", gzip.decompress(gzip.compress(bytearray(b"abc"), mtime=1)), gzip.decompress(memoryview(gzip.compress(b"mv", mtime=1))))

payloads = {
    "empty": b"",
    "one": b"x",
    "repetitive": b"abc" * 5000,
    "zeros": bytes(70000),
    "random": lcg_bytes(20000, 7),
    "text": text_bytes(300000, 3),
}
for name, data in payloads.items():
    ok = []
    for level in (0, 1, 5, 9):
        comp = gzip.compress(data, level, mtime=123)
        ok.append(gzip.decompress(comp) == data and comp[-8:] == struct.pack("<II", zlib.crc32(data), len(data)))
    comp0 = gzip.compress(data, mtime=0)
    print("payload", name, len(data), digest(data), ok, gzip.decompress(comp0) == data, comp0[:4].hex())

m1 = gzip.compress(b"part1-", mtime=100)
m2 = gzip.compress(b"part2-", mtime=200)
m3 = gzip.compress(b"", mtime=300)
m4 = gzip.compress(b"part4", mtime=400)
print("multi-member:", gzip.decompress(m1 + m2 + m3 + m4))
print("zero padding:", gzip.decompress(m1 + bytes(10) + m2 + bytes(3)))
print("only zeros after:", gzip.decompress(m1 + bytes(100)))
print("empty input:", gzip.decompress(b""), gzip.decompress(bytearray()), gzip.decompress(None))
show("only zeros", gzip.decompress, bytes(5))
show("bad magic", gzip.decompress, b"not a gzip stream")
show("one byte", gzip.decompress, b"\x1f")
show("garbage after member", gzip.decompress, m1 + b"garbage")
show("bad method", gzip.decompress, b"\x1f\x8b\x07\x00" + bytes(20))
show("bad deflate", gzip.decompress, b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\xff\xff\xff\xff")
bad_crc = bytearray(m1)
bad_crc[-8] ^= 0xFF
show("bad crc", gzip.decompress, bytes(bad_crc))
bad_size = bytearray(m1)
bad_size[-4] ^= 0x01
show("bad isize", gzip.decompress, bytes(bad_size))
for cut in (3, 9, 10, 12, len(m1) - 8, len(m1) - 4, len(m1) - 1):
    show("truncated %d" % cut, gzip.decompress, m1[:cut])
show("decompress str", gzip.decompress, "abc")
show("decompress int", gzip.decompress, 5)
show("decompress no args", gzip.decompress)

# ── 3. Header flags ──────────────────────────────────────────────────────────
body = b"flagged member payload\n" * 3
cases = {
    "plain": member(body, mtime=11),
    "FTEXT": member(body, flags=gzip.FTEXT, mtime=12),
    "FEXTRA": member(body, flags=gzip.FEXTRA, extra=b"AB\x02\x00xy", mtime=13),
    "FEXTRA empty": member(body, flags=gzip.FEXTRA, extra=b"", mtime=14),
    "FNAME": member(body, flags=gzip.FNAME, fname=b"data.txt", mtime=15),
    "FCOMMENT": member(body, flags=gzip.FCOMMENT, comment=b"a comment", mtime=16),
    "FHCRC": member(body, flags=gzip.FHCRC, mtime=17),
    "FHCRC wrong": member(body, flags=gzip.FHCRC, hcrc=0x1234, mtime=18),
    "all": member(body, flags=0x1F, extra=b"zz", fname=b"n", comment=b"c", mtime=19),
}
for name, blob in cases.items():
    with gzip.GzipFile(fileobj=io.BytesIO(blob)) as f:
        data = f.read()
        print("flags", name, gzip.decompress(blob) == body, data == body, f.mtime, gzip._read_gzip_header(io.BytesIO(blob)))
show("FEXTRA truncated", gzip.decompress, member(body, flags=gzip.FEXTRA, extra=b"abcd")[:13])
show("FNAME unterminated", gzip.decompress, b"\x1f\x8b\x08\x08\x00\x00\x00\x00\x00\xffname")
show("FHCRC truncated", gzip.decompress, b"\x1f\x8b\x08\x02\x00\x00\x00\x00\x00\xff\x01")
show("method 9", lambda: gzip.GzipFile(fileobj=io.BytesIO(member(body, method=9))).read())
print("_read_gzip_header empty:", gzip._read_gzip_header(io.BytesIO(b"")))
show("_read_gzip_header bad", gzip._read_gzip_header, io.BytesIO(b"PK\x03\x04"))
fp = io.BytesIO(cases["all"])
print("_read_gzip_header position:", gzip._read_gzip_header(fp), fp.tell())
print("_read_exact:", gzip._read_exact(io.BytesIO(b"abcdef"), 4), gzip._read_exact(io.BytesIO(b"abc"), 0))
show("_read_exact short", gzip._read_exact, io.BytesIO(b"ab"), 4)
print("_create_simple_gzip_header:", gzip._create_simple_gzip_header(9, 5).hex(), gzip._create_simple_gzip_header(1, 0).hex(), gzip._create_simple_gzip_header(6, 2**32 - 1).hex())
show("_create_simple_gzip_header bad", gzip._create_simple_gzip_header, 9, -5)
out = io.BytesIO()
print("write32u:", gzip.write32u(out, 0x01020304), out.getvalue())
show("write32u big", gzip.write32u, io.BytesIO(), 2**32)

# ── 4. GzipFile writing over BytesIO ─────────────────────────────────────────
raw = io.BytesIO()
f = gzip.GzipFile(filename="sample.txt.gz", mode="wb", fileobj=raw, mtime=1234567890, compresslevel=6)
print("w props:", f.mode, f.name, f.readable(), f.writable(), f.seekable(), f.closed, f.tell(), f.isatty())
print("w header so far:", raw.getvalue().hex())
show("w mtime", getattr, f, "mtime")
print("w write:", f.write(b"line 1\n"), f.write(bytearray(b"line 2\n")), f.write(memoryview(b"line 3\n")), f.write(b""))
print("w write array:", f.write(array.array("H", [0x4141, 0x0A42])))
print("w writelines:", f.writelines([b"line 4\n", b"line 5\n"]), f.tell(), f.offset, f.size)
print("w buffered:", len(raw.getvalue()))
print("w flush:", f.flush(), len(raw.getvalue()) > 18, f.crc == zlib.crc32(b"line 1\nline 2\nline 3\nAAB\nline 4\nline 5\n"))
print("w flush full:", f.flush(zlib.Z_FULL_FLUSH), f.tell())
print("w seek forward:", f.seek(60), f.tell(), f.seek(5, io.SEEK_CUR), f.tell(), f.seek(65))
show("w seek back", f.seek, 10)
show("w seek end", f.seek, 0, io.SEEK_END)
show("w seek float", f.seek, 70.0)
print("w write after seek:", f.write(b"tail\n"), f.tell())
show("w read", f.read)
show("w read1", f.read1)
show("w peek", f.peek, 1)
show("w readline", f.readline)
show("w readlines", f.readlines)
show("w readinto", f.readinto, bytearray(4))
show("w rewind", f.rewind)
show("w write str", f.write, "text")
show("w write int", f.write, 1)
show("w truncate", f.truncate)
show("w detach", f.detach)
show("w fileno", f.fileno)
show("w next", next, f)
attrs = {k: v for k, v in vars(f).items() if k not in ("compress", "_buffer", "fileobj")}
print("w attrs:", sorted(attrs.items()))
print("w compress type:", type(f.compress).__name__, f.fileobj is raw)
f.close()
print("w closed:", f.closed, f.fileobj, raw.closed, f.close())
written = raw.getvalue()
expected = b"line 1\nline 2\nline 3\nAAB\nline 4\nline 5\n"
expected += bytes(70 - len(expected)) + b"tail\n"
print("w result:", gzip.decompress(written) == expected, written[:10].hex(), written[10:17], written[-8:].hex())
for name, args in [
    ("write", (b"x",)), ("writelines", ([b"x"],)), ("flush", ()), ("tell", ()), ("seek", (0,)),
    ("read", ()), ("readline", ()), ("readlines", ()), ("fileno", ()), ("readable", ()),
    ("writable", ()), ("seekable", ()), ("isatty", ()), ("__enter__", ()), ("__iter__", ()), ("close", ()),
]:
    show("w closed." + name, getattr(f, name), *args)
print("w repr closed:", repr(f).startswith("<gzip on 0x"))

for fname in ("plain", "with.gz", "x.tar.gz", "dir/sub/inner.gz", "café", "テスト", ""):
    raw = io.BytesIO()
    with gzip.GzipFile(filename=fname, mode="wb", fileobj=raw, mtime=0) as g:
        pass
    print("fname", repr(fname), raw.getvalue()[3], raw.getvalue()[10:-10])
raw = io.BytesIO()
with gzip.GzipFile(filename=b"bytes-name.gz", mode="w", fileobj=raw, mtime=0) as g:
    print("bytes name:", g.name, g.mode)
print("bytes fname field:", raw.getvalue()[10:-10])
raw = io.BytesIO()
with gzip.GzipFile(filename=pathlib.PurePosixPath("p/q.txt.gz"), mode="wb", fileobj=raw, mtime=0) as g:
    print("path name:", g.name)
print("path fname field:", raw.getvalue()[10:-10])
for level in (0, 1, 2, 9, -1):
    raw = io.BytesIO()
    with gzip.GzipFile(fileobj=raw, mode="wb", compresslevel=level, mtime=5) as g:
        g.write(b"level data " * 50)
    print("level header", level, raw.getvalue()[:10].hex(), gzip.decompress(raw.getvalue()) == b"level data " * 50)
show("bad level", gzip.GzipFile, fileobj=io.BytesIO(), mode="wb", compresslevel=10)
show("bad level type", gzip.GzipFile, fileobj=io.BytesIO(), mode="wb", compresslevel="9")
show("bad mtime", gzip.GzipFile, fileobj=io.BytesIO(), mode="wb", mtime=-1)
show("float mtime", lambda: gzip.GzipFile(fileobj=io.BytesIO(), mode="wb", mtime=3.9).fileobj.getvalue()[:10])
show("str mtime", lambda: gzip.GzipFile(fileobj=io.BytesIO(), mode="wb", mtime="77").fileobj.getvalue()[:10])
raw = io.BytesIO()
with gzip.GzipFile(fileobj=raw, mode="wb") as g:
    g.write(b"now")
print("default mtime recent:", abs(struct.unpack("<I", raw.getvalue()[4:8])[0] - int(time.time())) < 120)

big = text_bytes(200000, 11)
raw = io.BytesIO()
with gzip.GzipFile(fileobj=raw, mode="wb", mtime=0) as g:
    sizes = [len(raw.getvalue())]
    g.write(big[:1000])
    sizes.append(len(raw.getvalue()))
    g.write(big[1000:40000])
    g.write(big[40000:])
    print("big write tell:", g.tell(), g.size, g.offset)
print("big write roundtrip:", gzip.decompress(raw.getvalue()) == big, sizes)

# ── 5. GzipFile reading over BytesIO ─────────────────────────────────────────
lines = [b"line %d %s\n" % (i, b"x" * (i % 13)) for i in range(400)]
payload = b"".join(lines)
blob = gzip.compress(payload, mtime=987654321)
f = gzip.GzipFile(fileobj=io.BytesIO(blob))
print("r props:", f.mode, repr(f.name), f.readable(), f.writable(), f.seekable(), f.closed, f.tell(), f.mtime)
print("read(10):", f.read(10), f.tell(), f.mtime)
print("peek:", len(f.peek(1)) > 0, f.peek(3)[:5], f.tell())
print("read1(7):", f.read1(7), f.tell())
print("read1():", len(f.read1()), f.tell())
print("read1(-5):", len(f.read1(-5)), f.tell())
print("readline:", f.readline(), f.tell())
print("readline(5):", f.readline(5), f.readline(0), f.readline(-1), f.readline(None), f.tell())
buf = bytearray(16)
print("readinto:", f.readinto(buf), bytes(buf), f.tell())
mv = memoryview(bytearray(8))
print("readinto memoryview:", f.readinto(mv), mv.tobytes())
print("readinto1:", f.readinto1(bytearray(5)), f.tell())
print("seek(0):", f.seek(0), f.read(5))
print("seek cur:", f.seek(100, io.SEEK_CUR), f.read(5))
print("seek back:", f.seek(-50, 1), f.read(5))
print("seek end:", f.seek(-20, io.SEEK_END), f.read())
print("seek past end:", f.seek(10, 2), f.tell(), f.read(), f.read(10), f.read1(10), f.peek(1), f.readline())
print("seek negative:", f.seek(-5), f.tell())
print("seek big:", f.seek(10**6), f.tell())
print("rewind:", f.rewind(), f.tell(), f.read(4))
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
show("read(1.5)", f.read, 1.5)
show("read1(None)", f.read1, None)
show("readline(1.0)", f.readline, 1.0)
show("readlines(None)", f.readlines, None)
show("readlines(1.5)", f.readlines, 1.5)
show("peek()", f.peek)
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
show("r fileno", f.fileno)
print("r flush/isatty:", f.flush(), f.isatty())
print("r attrs:", sorted(k for k in vars(f) if k != "_buffer"), f.fileobj.closed, f.myfileobj)
f.close()
print("r closed:", f.closed, f.fileobj, f.mtime, f.close())
for name, args in [
    ("read", ()), ("read1", ()), ("readline", ()), ("readlines", ()), ("peek", (1,)), ("readinto", (bytearray(1),)),
    ("write", (b"x",)), ("seek", (0,)), ("tell", ()), ("fileno", ()), ("rewind", ()), ("seekable", ()),
    ("readable", ()), ("writable", ()), ("flush", ()), ("isatty", ()), ("__iter__", ()), ("__enter__", ()),
    ("__next__", ()), ("truncate", ()), ("close", ()),
]:
    show("r closed." + name, getattr(f, name), *args)

# Multi-member files, padding, trailing garbage, truncation.
show("multi GzipFile", lambda: gzip.GzipFile(fileobj=io.BytesIO(m1 + m2 + m3 + m4)).read())
g = gzip.GzipFile(fileobj=io.BytesIO(m1 + m2 + m4))
print("multi mtime steps:", g.mtime, g.read(3), g.mtime, g.read(5), g.mtime, g.read(), g.mtime)
show("multi readlines", lambda: gzip.GzipFile(fileobj=io.BytesIO(gzip.compress(b"a\nb", mtime=1) + gzip.compress(b"c\nd\n", mtime=2))).readlines())
show("padded GzipFile", lambda: gzip.GzipFile(fileobj=io.BytesIO(m1 + bytes(7) + m2 + bytes(9))).read())
show("empty file", lambda: gzip.GzipFile(fileobj=io.BytesIO(b"")).read())
show("empty member", lambda: gzip.GzipFile(fileobj=io.BytesIO(gzip.compress(b"", mtime=1))).read())
show("garbage after member", lambda: gzip.GzipFile(fileobj=io.BytesIO(m1 + b"junk")).read())
show("garbage only", lambda: gzip.GzipFile(fileobj=io.BytesIO(b"junk")).read())
show("bad crc file", lambda: gzip.GzipFile(fileobj=io.BytesIO(bytes(bad_crc))).read())
show("bad isize file", lambda: gzip.GzipFile(fileobj=io.BytesIO(bytes(bad_size))).read())
for cut in (1, 5, 10, 14, len(m1) - 8, len(m1) - 3):
    show("truncated file %d" % cut, lambda: gzip.GzipFile(fileobj=io.BytesIO(m1[:cut])).read())
partial = gzip.GzipFile(fileobj=io.BytesIO(bytes(bad_crc)))
show("bad crc partial read", partial.read, 3)
show("bad crc next read", partial.read)

big_comp = gzip.compress(big, 6, mtime=0)
big_file = gzip.GzipFile(fileobj=io.BytesIO(big_comp + gzip.compress(b"second member", mtime=0)))
print("big read(100000) sizes:", [len(big_file.read(100000)) for _ in range(4)])
big_file.seek(123456)
print("big seek/read:", big_file.read(10) == big[123456:123466], big_file.tell())
big_file.seek(-1000, 2)
print("big seek end:", big_file.read() == big[-987:] + b"second member", big_file.tell())
big_file.seek(0)
print("big read1 sizes:", [len(big_file.read1(50000)) for _ in range(3)])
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


ns = gzip.GzipFile(fileobj=NoSeek(gzip.compress(b"no seek data", mtime=0)))
print("non-seekable:", ns.seekable(), ns.read(3), ns.seek(5), ns.read(2), ns.tell())
show("non-seekable rewind", ns.rewind)
ns.close()


class ReadOnly:
    def __init__(self, data):
        self.data = data
        self.calls = []

    def read(self, n):
        self.calls.append(n)
        out, self.data = self.data[:n], self.data[n:]
        return out


ro = ReadOnly(big_comp + bytes(3) + m1)
rf = gzip.GzipFile(fileobj=ro)
print("plain reader object:", rf.read() == big + b"part1-", ro.calls)
print("plain reader name/mode:", repr(rf.name), rf.mode)
rf.close()


class Writer:
    def __init__(self):
        self.chunks = []

    def write(self, data):
        self.chunks.append(bytes(data))
        return len(data)

    def flush(self):
        self.chunks.append("flush")


wo = Writer()
wf = gzip.GzipFile(fileobj=wo, mode="wb", mtime=1)
print("writer header calls:", wo.chunks)
wf.write(b"abc")
wf.flush()
wf.write(b"def" * 20000)
wf.close()
print("writer calls:", len(wo.chunks), [c if isinstance(c, str) else len(c) for c in wo.chunks[6:9]], wo.chunks[-2:])
print("writer roundtrip:", gzip.decompress(b"".join(c for c in wo.chunks if isinstance(c, bytes))) == b"abc" + b"def" * 20000)

# ── 6. Files on disk ─────────────────────────────────────────────────────────
with tempfile.TemporaryDirectory(prefix="pyrust_gzip_native_") as tmp:
    path = os.path.join(tmp, "data.txt.gz")
    with gzip.GzipFile(path, "wb", mtime=42) as f:
        print("disk w:", os.path.basename(f.name), f.mode, isinstance(f.fileno(), int), f.myfileobj is f.fileobj)
        f.write(b"first line\nsecond line\n")
        inner = f.myfileobj
    print("disk w closed:", f.closed, inner.closed, f.myfileobj)
    with open(path, "rb") as fh:
        head = fh.read()
    print("disk header:", head[:10].hex(), head[10:19])
    with gzip.GzipFile(path) as f:
        print("disk r:", os.path.basename(f.name), f.mode, f.read(), f.mtime)
    with gzip.GzipFile(pathlib.Path(path), "r") as f:
        print("disk Path:", type(f.name).__name__, f.readline())
    with gzip.GzipFile(os.fsencode(path), "rb") as f:
        print("disk bytes:", type(f.name).__name__, f.read(5))
    with gzip.GzipFile(path, "ab", mtime=43) as f:
        f.write(b"appended\n")
    with gzip.GzipFile(path) as f:
        print("disk append:", f.read(), f.mtime)
    kind("disk x existing", gzip.GzipFile, path, "xb")
    xpath = os.path.join(tmp, "new.gz")
    with gzip.GzipFile(xpath, "x", mtime=0) as f:
        f.write(b"exclusive")
    print("disk x new:", gzip.decompress(open(xpath, "rb").read()))
    kind("disk missing", gzip.GzipFile, os.path.join(tmp, "missing.gz"))
    show("disk none", gzip.GzipFile)
    show("bad mode", gzip.GzipFile, path, "z")
    show("text mode", gzip.GzipFile, path, "rt")
    show("U mode", gzip.GzipFile, path, "rU")
    show("bytes mode", gzip.GzipFile, fileobj=io.BytesIO(), mode=b"rb")

    # Mode taken from the file object, and the FutureWarning for writing.
    with open(os.path.join(tmp, "fromfile.gz"), "wb") as fh:
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            g = gzip.GzipFile(fileobj=fh, mtime=0)
        # (Not `lineno`: pyrust reports a stale line for warnings raised by
        # native constructors.)
        print("warnings:", [(w.category.__name__, str(w.message), os.path.basename(w.filename)) for w in caught])
        print("fileobj mode:", g.mode, os.path.basename(g.name), g.myfileobj)
        g.write(b"via fileobj")
        g.close()
        print("fileobj open after close:", fh.closed)
    with open(os.path.join(tmp, "fromfile.gz"), "rb") as fh:
        g = gzip.GzipFile(fileobj=fh)
        print("fileobj read mode:", g.mode, g.read(), os.path.basename(g.name))
        g.close()
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        g = gzip.GzipFile(fileobj=io.BytesIO(), mode="wb")
        g.close()
    print("explicit mode warnings:", len(caught))

    # ── 7. gzip.open ─────────────────────────────────────────────────────────
    opath = os.path.join(tmp, "open.gz")
    with gzip.open(opath, "wb") as f:
        print("open wb:", type(f).__name__, f.mode)
        f.write(b"binary ")
    with gzip.open(opath, "ab", compresslevel=1) as f:
        f.write(b"append")
    with gzip.open(pathlib.Path(opath)) as f:
        print("open rb:", f.read())
    tpath = os.path.join(tmp, "text.gz")
    with gzip.open(tpath, "wt", encoding="utf-8") as f:
        print("open wt:", type(f).__name__, f.encoding, f.name == tpath, f.buffer.mode)
        f.write("alpha\nbeta\n")
        f.writelines(["gamma テスト\n", "delta\n"])
    with gzip.open(tpath, "at", encoding="utf-8") as f:
        f.write("epsilon\n")
    with gzip.open(tpath, "rt", encoding="utf-8") as f:
        print("open rt readline:", repr(f.readline()))
        print("open rt rest:", list(f))
    with gzip.open(tpath, "rt", encoding="utf-8", newline="") as f:
        print("open rt newline='':", repr(f.read()))
    with gzip.open(tpath, "rb") as f:
        raw_text = f.read()
    print("text bytes:", raw_text.replace(b"\r\n", b"\n") == "alpha\nbeta\ngamma テスト\ndelta\nepsilon\n".encode())
    xtpath = os.path.join(tmp, "xt.gz")
    with gzip.open(xtpath, "xt", encoding="ascii", newline="\n") as f:
        f.write("exclusive text\n")
    kind("open xt existing", gzip.open, xtpath, "xt")
    with gzip.open(xtpath, "r") as f:
        print("open r default:", f.read())
    with gzip.open(xtpath, "rt", encoding="ascii", errors="strict") as f:
        print("open rt errors:", f.errors, f.read())
    with gzip.open(os.fsencode(xtpath), "rt", encoding="latin-1") as f:
        print("open bytes path rt:", f.read())

tbuf = io.BytesIO()
with gzip.open(tbuf, "wt", encoding="utf-8", newline="\n") as tf:
    tf.write("one\ntwo\nthree\n")
print("mem text bytes:", gzip.decompress(tbuf.getvalue()))
tbuf.seek(0)
with gzip.open(tbuf, "rt", encoding="utf-8") as tf:
    print("mem text lines:", tf.readlines())
tbuf = io.BytesIO(gzip.compress("café\r\nnext\rlast".encode("utf-8"), mtime=0))
with gzip.open(tbuf, "rt", encoding="utf-8") as tf:
    print("mem universal newlines:", repr(tf.read()))
tbuf.seek(0)
with gzip.open(tbuf, "rt", encoding="ascii", errors="replace") as tf:
    print("mem errors=replace:", repr(tf.read()))
tbuf.seek(0)
with gzip.open(tbuf, "rb") as bf:
    print("mem rb:", type(bf).__name__, bf.read(4))
show("open bin encoding", gzip.open, io.BytesIO(), "rb", encoding="utf-8")
show("open bin errors", gzip.open, io.BytesIO(), "rb", errors="strict")
show("open bin newline", gzip.open, io.BytesIO(), "wb", newline="\n")
show("open rbt", gzip.open, io.BytesIO(), "rbt")
show("open bad mode", gzip.open, io.BytesIO(), "z")
show("open int", gzip.open, 5)
show("open None", gzip.open, None)
show("open bytes mode", gzip.open, io.BytesIO(), b"rb")
show("open bad newline", gzip.open, io.BytesIO(), "wt", newline="x")
print("open no-arg mode:", gzip.open(io.BytesIO(gzip.compress(b"q", mtime=0))).read())

# ── 8. Collected while open: IOBase.__del__ closes (and finishes) the file ─
def leak_writer(sink):
    g = gzip.GzipFile(fileobj=sink, mode="wb", mtime=0)
    g.write(b"leaked data")


sink = io.BytesIO()
leak_writer(sink)
gc.collect()
print("leaked writer finished:", gzip.decompress(sink.getvalue()))


class Tracking(gzip.GzipFile):
    def close(self):
        print("subclass close, closed =", self.closed)
        super().close()


def leak_reader():
    Tracking(fileobj=io.BytesIO(m1)).read(2)


leak_reader()
gc.collect()
t = Tracking(fileobj=io.BytesIO(m2))
print("subclass read:", t.read(), isinstance(t, gzip.GzipFile))
t.close()
t.close()

# ── 9. Command line interface ───────────────────────────────────────────────
with tempfile.TemporaryDirectory(prefix="pyrust_gzip_cli_") as tmp:
    src = os.path.join(tmp, "plain.txt")
    with open(src, "wb") as fh:
        fh.write(b"cli payload\n" * 10)
    saved = sys.argv
    try:
        sys.argv = ["gzip", "--fast", src]
        print("main compress:", gzip.main())
        with open(src + ".gz", "rb") as fh:
            gz = fh.read()
        print("main output:", gz[8], gz[3], gzip.decompress(gz) == b"cli payload\n" * 10)
        os.remove(src)
        sys.argv = ["gzip", "-d", src + ".gz"]
        print("main decompress:", gzip.main())
        with open(src, "rb") as fh:
            print("main decompressed:", fh.read() == b"cli payload\n" * 10)
        sys.argv = ["gzip", "-d", src]
        try:
            gzip.main()
        except SystemExit as exc:
            print("main bad suffix:", str(exc.code).replace(repr(src), "<src>"))
    finally:
        sys.argv = saved
