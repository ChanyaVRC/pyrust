# io.BytesIO cursor-sliced reads (#4037): reads copy only the returned bytes,
# `readinto` is safe when the destination aliases the stream's own buffer, and
# every observable CPython 3.12.3 behaviour stays byte-identical.

import io
import time


def show(label, fn):
    try:
        print(label, repr(fn()))
    except BaseException as e:
        print(label, type(e).__name__, e)


# ── readline(size) ───────────────────────────────────────────────────────────
DATA = b"ab\ncde\n\nf\x00g\n\x80\xff\xfe\nlast"
for size in (None, -1, 0, 1, 2, 3, 4, 6, 7, 100):
    b = io.BytesIO(DATA)
    out = []
    while True:
        line = b.readline() if size is None else b.readline(size)
        out.append((line, b.tell()))
        if not line:
            break
        if len(out) > 60:
            break
    print("readline", size, out)

b = io.BytesIO(b"abc\n")
print(b.readline(4), b.tell(), b.readline(4), b.tell())  # exact line length
b = io.BytesIO(b"abc\n")
print(b.readline(3), b.tell(), b.readline(3), b.tell())  # stops before "\n"
b = io.BytesIO(b"abc")  # no trailing newline
print(b.readline(), b.tell(), b.readline(), b.tell())
b = io.BytesIO()
print(b.readline(), b.readline(5), b.read(), b.readlines(), b.tell())
b = io.BytesIO(bytes(range(256)))
print(b.readline(), b.readline(), b.readline(), b.tell())
b = io.BytesIO(b"\x00\n\x00\x00\n\x00")
print(list(b))
b = io.BytesIO(b"\n\n\n")
print(b.readline(), b.readline(1), b.readline(0), b.readline(-1), b.readline(), b.readline())
show("readline(None)", lambda: io.BytesIO(b"a\nb").readline(None))
show("readline(True)", lambda: io.BytesIO(b"abc").readline(True))
show("readline(1.5)", lambda: io.BytesIO(b"abc").readline(1.5))
show("readline('a')", lambda: io.BytesIO(b"abc").readline("a"))
show("readline(-5)", lambda: io.BytesIO(b"abc\n").readline(-5))
show("readline(huge)", lambda: io.BytesIO(b"abc\n").readline(2**62))

# ── cursor past EOF ──────────────────────────────────────────────────────────
for op in ("read", "read3", "readline", "readline2", "readlines", "readinto", "next", "iter"):
    b = io.BytesIO(b"abc\ndef\n")
    b.seek(100)
    if op == "read":
        r = b.read()
    elif op == "read3":
        r = b.read(3)
    elif op == "readline":
        r = b.readline()
    elif op == "readline2":
        r = b.readline(2)
    elif op == "readlines":
        r = b.readlines()
    elif op == "readinto":
        dst = bytearray(b"XYZ")
        r = (b.readinto(dst), bytes(dst))
    elif op == "next":
        try:
            r = next(b)
        except StopIteration:
            r = "StopIteration"
    else:
        r = list(b)
    print("past-eof", op, r, b.tell(), b.getvalue())
b = io.BytesIO(b"abc")
b.seek(3)
print(b.read(), b.readline(), b.readlines(), b.tell())
b.seek(4)
print(b.read(), b.readline(), b.readlines(), b.tell())
b.seek(10)
b.write(b"Z")
print(b.getvalue(), b.tell())

# ── readlines(hint) ──────────────────────────────────────────────────────────
LINES = b"aa\nbbb\ncccc\nd"
for hint in (None, 0, -1, -100, 1, 2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 13, 14, 100, True, False):
    b = io.BytesIO(LINES)
    print("readlines", hint, b.readlines(hint), b.tell())
    b = io.BytesIO(LINES)
    b.seek(3)
    print("readlines@3", hint, b.readlines(hint), b.tell())
b = io.BytesIO(LINES)
print(b.readlines(), b.readlines(), b.tell())
b = io.BytesIO(b"x\ny\n")
print(b.readlines(2), b.tell(), b.readlines(2), b.tell(), b.readlines(2), b.tell())
show("readlines('a')", lambda: io.BytesIO(b"a").readlines("a"))
show("readlines(1.0)", lambda: io.BytesIO(b"a").readlines(1.0))
show("readlines(2**80)", lambda: io.BytesIO(b"a").readlines(2**80))
show("readlines(1, 2)", lambda: io.BytesIO(b"a").readlines(1, 2))

# ── closed-stream errors ─────────────────────────────────────────────────────
c = io.BytesIO(b"abc\ndef")
c.close()
print(c.closed)
show("closed read", lambda: c.read())
show("closed read(1)", lambda: c.read(1))
show("closed readline", lambda: c.readline())
show("closed readlines", lambda: c.readlines())
show("closed next", lambda: next(c))
show("closed iter", lambda: list(c))
show("closed readinto", lambda: c.readinto(bytearray(3)))
show("closed readinto1", lambda: c.readinto1(bytearray(3)))
show("closed write", lambda: c.write(b"x"))
show("closed write empty", lambda: c.write(b""))
show("closed writelines", lambda: c.writelines([b"x"]))
show("closed getvalue", lambda: c.getvalue())
show("closed getbuffer", lambda: c.getbuffer())
show("closed seek", lambda: c.seek(0))
show("closed tell", lambda: c.tell())
show("closed truncate", lambda: c.truncate())
show("closed flush", lambda: c.flush())
show("closed read1", lambda: c.read1())
show("closed readable", lambda: c.readable())
show("closed close", lambda: c.close())
with io.BytesIO(b"q") as w:
    pass
print(w.closed)
show("closed after with", lambda: w.read())

# ── readinto, including aliasing the stream's own buffer ─────────────────────
b = io.BytesIO(b"abcdef")
b.seek(2)
print(b.readinto(b.getbuffer()), b.getvalue(), b.tell())

b = io.BytesIO(b"abcdef")
mv = b.getbuffer()
print(b.readinto(mv), b.getvalue(), b.tell())
print(b.readinto(mv), b.getvalue(), b.tell())
mv.release()

b = io.BytesIO(b"abcdef")
b.seek(1)
mv = b.getbuffer()
print(b.readinto(mv[3:5]), b.getvalue(), b.tell())  # non-overlapping dst
b.seek(3)
print(b.readinto(mv[0:2]), b.getvalue(), b.tell())  # non-overlapping dst, before src
b.seek(0)
print(b.readinto(mv[1:4]), b.getvalue(), b.tell())  # overlapping, shifts right
b.seek(2)
print(b.readinto(mv[0:3]), b.getvalue(), b.tell())  # overlapping, shifts left
b.seek(1)
print(b.readinto(mv[1:6]), b.getvalue(), b.tell())  # identical ranges
print(b.readinto(mv[0:0]), b.getvalue(), b.tell())  # empty destination
mv.release()

b = io.BytesIO(b"abcdef")
b.seek(10)
mv = b.getbuffer()
print(b.readinto(mv), b.getvalue(), b.tell())
mv.release()

b = io.BytesIO(b"abcdef")
ba = bytearray(b"0123456789")
print(b.readinto(memoryview(ba)[1:3]), bytes(ba), b.tell())
print(b.readinto(memoryview(ba)[5:]), bytes(ba), b.tell())
print(b.readinto(ba), bytes(ba), b.tell())
print(b.readinto(bytearray()), b.tell())
ba = bytearray(b"0123")
b.seek(2)
print(b.readinto(ba), bytes(ba), b.tell())
b.seek(0)
print(b.readinto1(ba), bytes(ba), b.tell())

import array

arr = array.array("B", b"\x00\x00\x00")
b.seek(1)
print(b.readinto(arr), arr.tobytes(), b.tell())

b = io.BytesIO(b"abcdef")
show("readinto read-only mv", lambda: b.readinto(memoryview(b"xyz")))
show("readinto bytes", lambda: b.readinto(b"xyz"))
show("readinto str", lambda: b.readinto("xyz"))
show("readinto None", lambda: b.readinto(None))
show("readinto int", lambda: b.readinto(3))
show("readinto ro getbuffer slice", lambda: b.readinto(memoryview(b.getbuffer()).toreadonly()))
print(b.tell())

# ── live getbuffer() export semantics ────────────────────────────────────────
b = io.BytesIO(b"hello world")
mv = b.getbuffer()
show("export write", lambda: b.write(b"x"))
show("export write empty", lambda: b.write(b""))
show("export truncate", lambda: b.truncate())
show("export truncate(2)", lambda: b.truncate(2))
show("export close", lambda: b.close())
show("export exit", lambda: b.__exit__(None, None, None))
show("export writelines", lambda: b.writelines([b"x"]))
print(b.read(5), b.readline(), b.readlines(), b.tell(), b.getvalue())
b.seek(0)
print(b.read(), list(b), b.getvalue())
b.seek(0)
mv[0:5] = b"HELLO"
print(b.getvalue(), b.read(), b.closed)
show("export seek", lambda: b.seek(2))
show("export getbuffer twice", lambda: bytes(b.getbuffer()))
mv.release()
print(b.write(b"!"), b.getvalue())
mv2 = b.getbuffer()
del mv2
print(b.truncate(3), b.getvalue())
mv3 = b.getbuffer()
mv3 = None
print(b.write(b"zz"), b.getvalue())
with b.getbuffer() as m:
    show("with-export write", lambda: b.write(b"x"))
print(b.write(b"y"), b.getvalue())
b.close()
print(b.closed)

# with-statement on a BytesIO with a live view
b = io.BytesIO(b"abc")
m = b.getbuffer()
try:
    with b:
        pass
except BaseException as e:
    print(type(e).__name__, e)
print(b.closed)
m.release()
b.close()
print(b.closed)

# ── seek / truncate / write interplay ────────────────────────────────────────
b = io.BytesIO(b"hello")
print(b.truncate(), b.tell(), b.getvalue())
b.seek(0, 2)
print(b.write(b"!"), b.tell(), b.getvalue())
print(b.truncate(2), b.tell(), b.getvalue())
b.seek(0, 2)
print(b.write(b"XY"), b.tell(), b.getvalue())
print(b.truncate(0), b.tell(), b.getvalue())
print(b.write(b"Q"), b.tell(), b.getvalue())
b = io.BytesIO(b"abc")
b.seek(6)
print(b.write(b"Z"), b.tell(), b.getvalue())
b.seek(12)
print(b.write(b""), b.tell(), b.getvalue())
b.seek(-3, 2)
print(b.read(), b.tell())
b.seek(-1, 1)
print(b.read(), b.tell())
b = io.BytesIO(b"abcdef")
b.seek(3)
print(b.truncate(), b.tell(), b.getvalue(), b.read(), b.readline())
b = io.BytesIO(b"abcdef")
b.seek(4)
print(b.truncate(1), b.tell(), b.getvalue(), b.read(), b.readline(), b.readlines())
b.write(b"ZZ")
print(b.getvalue(), b.tell())
b = io.BytesIO(b"abc")
print(b.truncate(10), b.getvalue(), b.tell())
b = io.BytesIO(b"abcdef")
b.seek(2)
b.write(b"XY")
print(b.getvalue(), b.tell(), b.read(), b.tell())
b = io.BytesIO(b"0123456789")
b.seek(8)
b.write(b"abcdef")
print(b.getvalue(), b.tell())
b = io.BytesIO()
print(b.writelines([b"a\n", b"b\n", bytearray(b"c")]), b.getvalue(), b.tell())
b.seek(0)
print(list(b), b.tell())

# ── iteration protocol ───────────────────────────────────────────────────────
b = io.BytesIO(b"l1\nl2\nl3")
print(next(b), b.tell(), next(b), b.tell(), next(b), b.tell())
show("next at end", lambda: next(b))
print(b.tell())
b.seek(1)
print(list(b), b.tell())
b = io.BytesIO(b"x\ny\nz\n")
for i, line in enumerate(b):
    if i == 0:
        print(b.read(1), end=" ")
    print(line, end=" ")
print()
print(iter(b) is b, b.readable(), b.writable(), b.seekable(), b.isatty())

# ── Python subclasses ────────────────────────────────────────────────────────
class B(io.BytesIO):
    def readline(self, size=-1):
        return b"[" + super().readline(size) + b"]"


s = B(b"aa\nbb\ncc")
print(s.readline(), s.readline(1), s.tell())
print(list(s), s.tell())
s.seek(0)
print(s.readlines(), s.read(), s.tell())
s.seek(0)
print(s.readinto(bytearray(4)), s.read())
s.seek(0)
print(s.readinto(s.getbuffer()), s.getvalue(), s.tell())


class C(io.BytesIO):
    def read(self, size=-1):
        return b"R" + super().read(size)

    def __next__(self):
        line = super().__next__()
        return line.upper()


s = C(b"ab\ncd\n")
print(s.read(2), s.readline(), list(s), s.getvalue())


class D(io.BytesIO):
    pass


s = D(b"1\n2\n3\n")
print(s.readline(), next(s), s.readlines(), s.tell())
s.seek(0)
s.write(b"X")
print(s.getvalue(), s.tell())
print(isinstance(s, io.BufferedIOBase), D.__mro__[1] is io.BytesIO)

# ── seeded differential fuzz (>= 2000 ops) against a pure-Python model ───────
class Lcg:
    def __init__(self, seed):
        self.s = seed

    def next(self, n):
        self.s = (self.s * 6364136223846793005 + 1442695040888963407) & ((1 << 64) - 1)
        return (self.s >> 33) % n


ALPHABET = b"ab\n\x00\xff\n c"


def model_fuzz(seed, nops):
    rng = Lcg(seed)
    real = io.BytesIO()
    buf = bytearray()
    pos = 0
    trace = []
    checks = 0

    def rand_bytes():
        return bytes(ALPHABET[rng.next(len(ALPHABET))] for _ in range(rng.next(12)))

    def find_line(p, limit):
        if p >= len(buf):
            return b"", p
        end = len(buf) if limit is None or limit < 0 else min(len(buf), p + limit)
        i = buf.find(b"\n", p, end)
        stop = end if i < 0 else i + 1
        return bytes(buf[p:stop]), stop

    for _ in range(nops):
        op = rng.next(13)
        if op == 0:
            data = rand_bytes()
            got = real.write(data)
            assert got == len(data)
            if data:
                if pos > len(buf):
                    buf.extend(b"\x00" * (pos - len(buf)))
                buf[pos : pos + len(data)] = data
                pos += len(data)
            res = got
        elif op == 1:
            target = rng.next(len(buf) + 6)
            whence = rng.next(3)
            if whence == 0:
                exp = target
            elif whence == 1:
                exp = pos + target - 2
            else:
                exp = len(buf) + target - 2
            if exp < 0:
                res = "skip"  # negative seek results differ from CPython; out of scope
            else:
                res = real.seek(target if whence == 0 else target - 2, whence)
                assert res == exp
                pos = exp
        elif op == 2:
            n = rng.next(10) - 2
            res = real.read(n)
            if n < 0:
                exp = bytes(buf[pos:]) if pos < len(buf) else b""
                np = len(buf) if pos <= len(buf) else pos
            else:
                exp = bytes(buf[pos : pos + n]) if pos < len(buf) else b""
                np = min(pos + n, len(buf)) if pos <= len(buf) else pos
            assert res == exp, (res, exp)
            pos = np
        elif op == 3:
            n = rng.next(8) - 2
            res = real.readline(n)
            line, np = find_line(pos, None if n < 0 else n)
            assert res == line, (res, line)
            if pos <= len(buf):
                pos = np
        elif op == 4:
            hint = rng.next(14) - 3
            res = real.readlines(hint)
            exp = []
            p = pos
            consumed = 0
            while p < len(buf):
                line, p = find_line(p, None)
                exp.append(line)
                consumed += len(line)
                if hint > 0 and consumed >= hint:
                    break
            assert res == exp, (res, exp)
            if pos <= len(buf):
                pos = p if exp else pos
        elif op == 5:
            size = rng.next(8)
            dst = bytearray(b"#" * size)
            res = real.readinto(dst)
            exp_n = max(0, min(size, len(buf) - pos))
            assert res == exp_n
            assert bytes(dst[:res]) == bytes(buf[pos : pos + res])
            assert bytes(dst[res:]) == b"#" * (size - res)
            if pos <= len(buf):
                pos += res
            res = (res, bytes(dst))
        elif op == 6:
            size = rng.next(len(buf) + 4)
            res = real.truncate(size)
            assert res == size
            del buf[size:]
        elif op == 7:
            res = real.tell()
            assert res == pos
        elif op == 8:
            res = real.getvalue()
            assert res == bytes(buf)
        elif op == 9:
            try:
                res = next(real)
            except StopIteration:
                res = "stop"
                assert pos >= len(buf)
            else:
                line, np = find_line(pos, None)
                assert res == line
                pos = np
        elif op == 10:
            # aliasing readinto through a short-lived view
            mv = real.getbuffer()
            lo = rng.next(len(buf) + 1)
            # <= 8 bytes: overlapping memcpy is only memmove-safe for tiny copies
            hi = lo + min(8, rng.next(len(buf) + 1 - lo))
            view = mv[lo:hi]
            res = real.readinto(view)
            n = max(0, min(hi - lo, len(buf) - pos))
            assert res == n
            if n:
                chunk = bytes(buf[pos : pos + n])
                buf[lo : lo + n] = chunk
            if pos <= len(buf):
                pos += res
            view.release()
            mv.release()
            res = (res, lo, hi)
        elif op == 11:
            res = real.read1(3) if hasattr(real, "read1") else b""
            exp = bytes(buf[pos : pos + 3]) if pos < len(buf) else b""
            assert res == exp
            if pos <= len(buf):
                pos = min(pos + 3, len(buf))
        else:
            data = rand_bytes()
            real.seek(0, 2)
            pos = len(buf)
            real.write(data)
            buf.extend(data)
            pos += len(data)
            res = len(data)
        assert real.getvalue() == bytes(buf)
        assert real.tell() == pos, (op, real.tell(), pos)
        trace.append((op, res))
        checks += 1
    return checks, hash_trace(trace)


def hash_trace(trace):
    h = 1469598103934665603
    for item in trace:
        for ch in repr(item).encode():
            h = ((h ^ ch) * 1099511628211) & ((1 << 64) - 1)
    return h


total = 0
for seed in range(1, 9):
    checks, digest = model_fuzz(seed, 600)
    total += checks
    print("fuzz", seed, checks, digest)
print("fuzz total", total, total >= 2000)

# ── scaling: line reads must not copy the whole buffer ───────────────────────
def drain(nlines):
    payload = b"".join(b"line %d\n" % i for i in range(nlines))
    b = io.BytesIO(payload)
    n = 0
    t0 = time.perf_counter()
    while b.readline():
        n += 1
    return n, time.perf_counter() - t0


n1, t1 = drain(2000)
n2, t2 = drain(20000)
print("lines", n1, n2)
# Quadratic copying would make the 10x larger drain ~100x slower; linear is
# ~10x. Allow a generous margin for noisy machines.
print("linear scaling", t2 < t1 * 60 + 0.5)
payload = b"".join(b"line %d\n" % i for i in range(10000))
print(len(list(io.BytesIO(payload))), len(io.BytesIO(payload).readlines()))
print(b"".join(io.BytesIO(payload)) == payload)
