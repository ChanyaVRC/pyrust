"""CPython 3.12.3 parity suite for PyRust v17 Wave 1 Unit D2 (#4201):
- io.StringIO / io.BytesIO register-window fast lanes (readline, write, getvalue)
- io.BytesIO copy-on-write Borrowed backing (write, truncate, getbuffer, close, getvalue)
- re.Match MatchData pooling & non-ASCII uregs + weakrefs + re.Pattern fast lanes
- Module-scope SSA active_locals invalidation across straight-line, branching, loops, try/except, and global sync
"""

import copy
import gc
import io
import re
import weakref

# ---------------------------------------------------------------------------
# 1. io.BytesIO COW (Borrowed backing) & fast methods
# ---------------------------------------------------------------------------
orig = b"line1\nline2\nline3\n"
bio = io.BytesIO(orig)
assert bio.getvalue() == orig
assert bio.readline() == b"line1\n"
assert bio.readline(3) == b"lin"
assert bio.readline(-1) == b"e2\n"
assert bio.readline(None) == b"line3\n"
assert bio.readline() == b""
assert bio.getvalue() == orig

# COW on write: original bytes must remain completely untouched
bio2 = io.BytesIO(orig)
bio2.seek(0)
assert bio2.write(b"LINE1") == 5
assert bio2.getvalue() == b"LINE1\nline2\nline3\n"
assert orig == b"line1\nline2\nline3\n"

# Empty write does not corrupt buffer or cursor past EOF
bio_empty_w = io.BytesIO(orig)
bio_empty_w.seek(100)
assert bio_empty_w.write(b"") == 0
assert bio_empty_w.tell() == 100
assert bio_empty_w.getvalue() == orig

# COW on truncate (both shrink and no-op past EOF)
bio3 = io.BytesIO(orig)
assert bio3.truncate(100) == 100
assert bio3.getvalue() == orig
assert bio3.truncate(6) == 6
assert bio3.getvalue() == b"line1\n"
assert orig == b"line1\nline2\nline3\n"

# COW on getbuffer(): mutating view must not mutate original bytes, and exports guard close/write/truncate
bio4 = io.BytesIO(orig)
mv = bio4.getbuffer()
mv[0] = ord("X")
assert bio4.getvalue() == b"Xine1\nline2\nline3\n"
assert orig == b"line1\nline2\nline3\n"

for action in (
    lambda: bio4.write(b"more"),
    lambda: bio4.truncate(1),
    lambda: bio4.close(),
):
    try:
        action()
    except BufferError as e:
        assert "Existing exports" in str(e)
    else:
        raise AssertionError("expected BufferError with active memoryview export")

mv.release()
bio4.close()
assert bio4.closed

# Closed BytesIO errors on fast-lane methods
for bad_call in (
    lambda: bio4.readline(),
    lambda: bio4.readline(5),
    lambda: bio4.readline(None),
    lambda: bio4.write(b"x"),
    lambda: bio4.getvalue(),
):
    try:
        bad_call()
    except ValueError as e:
        assert str(e) == "I/O operation on closed file."
    else:
        raise AssertionError("expected ValueError on closed BytesIO")

for bad_call in (
    lambda: bio4.readline("bad"),
    lambda: bio4.readline(1, 2),
    lambda: bio4.write("bad"),
    lambda: bio4.getvalue(1),
):
    try:
        bad_call()
    except (ValueError, TypeError):
        pass
    else:
        raise AssertionError("expected ValueError or TypeError on closed BytesIO with invalid args")

# Mutable bytearray / memoryview passed to BytesIO MUST copy eagerly, NOT borrow
ba = bytearray(b"abcdef")
bio_ba = io.BytesIO(ba)
ba[0] = ord("Z")
assert bio_ba.getvalue() == b"abcdef"

mv_src = memoryview(ba)
bio_mv = io.BytesIO(mv_src)
ba[1] = ord("Y")
assert bio_mv.getvalue() == b"Zbcdef"
mv_src.release()

# copy.copy on Borrowed BytesIO stays independent after write
bio_c1 = io.BytesIO(b"hello world")
bio_c2 = copy.copy(bio_c1)
bio_c2.write(b"HELLO")
assert bio_c1.getvalue() == b"hello world"
assert bio_c2.getvalue() == b"HELLO world"

# Bound method fast lane for BytesIO
bio_bm = io.BytesIO(b"a\nb\nc\n")
rl = bio_bm.readline
wr = bio_bm.write
gv = bio_bm.getvalue
assert [rl(), rl(), rl(), rl()] == [b"a\n", b"b\n", b"c\n", b""]
assert wr(b"d\n") == 2
assert gv() == b"a\nb\nc\nd\n"

# ---------------------------------------------------------------------------
# 2. io.StringIO fast methods, bound methods, subclasses, edge cases
# ---------------------------------------------------------------------------
sio = io.StringIO("alpha\nbeta\ngamma\n")
srl = sio.readline
swr = sio.write
sgv = sio.getvalue
assert srl() == "alpha\n"
assert srl(2) == "be"
assert srl(True) == "t"
assert srl(False) == ""
assert srl(-5) == "a\n"
assert srl(None) == "gamma\n"
assert srl() == ""
assert swr("delta\n") == 6
assert sgv() == "alpha\nbeta\ngamma\ndelta\n"

# Non-ASCII StringIO readline with size limits
sio_u = io.StringIO("こんにちは\n世界🚀!\n")
assert sio_u.readline(3) == "こんに"
assert sio_u.readline() == "ちは\n"
assert sio_u.readline(3) == "世界🚀"
assert sio_u.readline() == "!\n"

# Closed StringIO errors (note: CPython StringIO omits trailing period)
sio.close()
for bad_call in (
    lambda: sio.readline(),
    lambda: sio.readline(3),
    lambda: sio.readline(None),
    lambda: sio.write("x"),
    lambda: sio.getvalue(),
):
    try:
        bad_call()
    except ValueError as e:
        assert str(e) == "I/O operation on closed file"
    else:
        raise AssertionError("expected ValueError on closed StringIO")

for bad_call in (
    lambda: sio.readline("bad"),
    lambda: sio.write(123),
    lambda: sio.getvalue(1),
):
    try:
        bad_call()
    except (ValueError, TypeError):
        pass
    else:
        raise AssertionError("expected ValueError or TypeError on closed StringIO with invalid args")


# Subclass overrides must bypass native fast lanes
class CustomStringIO(io.StringIO):
    def readline(self, size=-1):
        return "CUSTOM:" + super().readline(size)

    def write(self, s):
        return super().write(s.upper())

    def getvalue(self):
        return "[" + super().getvalue() + "]"


cs = CustomStringIO("hi\nthere\n")
assert cs.readline() == "CUSTOM:hi\n"
assert cs.write("ok") == 2
assert cs.getvalue() == "[hi\nOKere\n]"


class CustomBytesIO(io.BytesIO):
    def readline(self, size=-1):
        return b"C:" + super().readline(size)


cb = CustomBytesIO(b"one\ntwo\n")
assert cb.readline() == b"C:one\n"

# Wrong argument types on open streams
open_sio = io.StringIO("abc")
for fn in (lambda: open_sio.readline("x"), lambda: open_sio.write(123), lambda: open_sio.getvalue(1)):
    try:
        fn()
    except TypeError:
        pass
    else:
        raise AssertionError("expected TypeError on open StringIO")

open_bio = io.BytesIO(b"abc")
for fn in (lambda: open_bio.readline("x"), lambda: open_bio.write("str"), lambda: open_bio.getvalue(1)):
    try:
        fn()
    except TypeError:
        pass
    else:
        raise AssertionError("expected TypeError on open BytesIO")

# ---------------------------------------------------------------------------
# 3. re.Match MatchData pooling, non-ASCII uregs, weakrefs, Pattern fast lanes
# ---------------------------------------------------------------------------
# Non-ASCII BMP + supplementary plane (4-byte UTF-8) codepoint offsets
wide_text = "😀αβγ こんにちは世界 12345 🚀end"
p_wide = re.compile(r"(?P<jp>[ぁ-んァ-ヶ一-龥]+)\s+(?P<num>\d+)\s+(?P<tail>🚀\w+)")

# Exercise pool churn across ASCII and non-ASCII matches
for i in range(64):
    m = p_wide.search(wide_text)
    assert m is not None
    assert m.span() == (5, 23)
    assert m.start() == 5 and m.end() == 23
    assert m.group(0) == "こんにちは世界 12345 🚀end"
    assert m.group(1) == "こんにちは世界"
    assert m.group("num") == "12345"
    assert m.group(3) == "🚀end"
    assert m.span(1) == (5, 12)
    assert m.span(2) == (13, 18)
    assert m.span(3) == (19, 23)
    assert m.groups() == ("こんにちは世界", "12345", "🚀end")
    assert m.groupdict() == {"jp": "こんにちは世界", "num": "12345", "tail": "🚀end"}
    assert m.lastindex == 3
    assert m.lastgroup == "tail"
    assert m.regs == ((5, 23), (5, 12), (13, 18), (19, 23))

# Live matches retained in a list must NOT alias recycled MatchData
kept = []
p_word = re.compile(r"(\w+)")
for s in ["α1", "β2", "γ3", "δ4", "ε5", "ascii6", "🚀_7", "漢字8"] * 5:
    m = p_word.search(s)
    assert m is not None
    kept.append((s, m))

# Churn pool heavily after keeping `kept`
for _ in range(50):
    _tmp = p_word.search("zzzz9999")
    assert _tmp is not None and _tmp.group(0) == "zzzz9999"

for expected_s, m in kept:
    if expected_s.startswith("🚀"):
        assert m.group(0) == "_7"
        assert m.span() == (1, 3)
    else:
        assert m.group(0) == expected_s
        assert m.span() == (0, len(expected_s))

# Many-group (> 4 inline SmallVec, and > 32 pool cap) regexes on non-ASCII
p_6 = re.compile(r"(a)|(b)|(c)|(d)|(e)|(\w+)")
toks = [(m.lastindex, m.group(0), m.span()) for m in p_6.finditer("a こんにちは b 🚀 c")]
assert toks == [
    (1, "a", (0, 1)),
    (6, "こんにちは", (2, 7)),
    (2, "b", (8, 9)),
    (3, "c", (12, 13)),
]

p_40 = re.compile("".join(f"({c})" for c in "abcdefghij" * 4))
m40 = p_40.fullmatch("abcdefghij" * 4)
assert m40 is not None
assert m40.group(40) == "j"
assert m40.span(40) == (39, 40)

# Pattern.search / match / fullmatch with pos / endpos & bytes & errors
p_pos = re.compile(r"世界")
assert p_pos.search(wide_text, 5, 12).span() == (10, 12)
assert p_pos.search(wide_text, 11, 12) is None
assert p_pos.match(wide_text, 10).group(0) == "世界"
assert p_pos.fullmatch(wide_text, 10, 12).group(0) == "世界"

p_bytes = re.compile(rb"(\d+)")
mb = p_bytes.search(b"abc123def")
assert mb.group(1) == b"123" and mb.span() == (3, 6)
assert p_bytes.search(bytearray(b"xy99z")).group(1) == b"99"

try:
    p_pos.search(b"bytes-on-str-pattern")
except TypeError:
    pass
else:
    raise AssertionError("expected TypeError for bytes on str pattern")

# Weakref & lifetime safety: CPython forbids weakrefs on re.Match, allows them on StringIO/BytesIO
m_wr_target = p_wide.search(wide_text)
try:
    weakref.ref(m_wr_target)
except TypeError:
    pass
else:
    raise AssertionError("expected TypeError for weakref.ref(re.Match)")
del m_wr_target

wr_bio_obj = io.BytesIO(b"weakref-cow\n")
wr_bio = weakref.ref(wr_bio_obj)
assert wr_bio() is wr_bio_obj
assert wr_bio().readline() == b"weakref-cow\n"
del wr_bio_obj
gc.collect()
assert wr_bio() is None

wr_sio_obj = io.StringIO("weakref-sio\n")
wr_sio = weakref.ref(wr_sio_obj)
assert wr_sio() is wr_sio_obj
assert wr_sio().readline() == "weakref-sio\n"
del wr_sio_obj
gc.collect()
assert wr_sio() is None

# ---------------------------------------------------------------------------
# 4. Module-scope SSA active_locals invalidation (compile + exec)
# ---------------------------------------------------------------------------
# Straight-line 500 module globals
ns = {}
src_straight = "\n".join(f"x_{i} = {i}" for i in range(500)) + "\nout = x_0 + x_250 + x_499\n"
exec(compile(src_straight, "<straight_500>", "exec"), ns)
assert ns["out"] == 749

# Branching + dominated siblings + nested loops + try/except + global sync
ns2 = {}
src_ctrl = """
a = 10
b = 20
def mutate_a(v):
    global a
    a = v
    return a

if a == 10:
    if b == 20:
        x = mutate_a(99)
        y = a + b
    else:
        y = -1
    z = a + y
else:
    z = -2

total = 0
for i in range(5):
    for j in range(3):
        try:
            if j == 1:
                raise KeyError("k")
            total += mutate_a(a + i + j)
        except KeyError:
            total += a
"""
exec(compile(src_ctrl, "<ctrl>", "exec"), ns2)
assert ns2["a"] == 129
assert ns2["y"] == 119
assert ns2["z"] == 218
assert ns2["total"] == 1655

print("v17 D2 io/re/mir-ssa parity OK")
