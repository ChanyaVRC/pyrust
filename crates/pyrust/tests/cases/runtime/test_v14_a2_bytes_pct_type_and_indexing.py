"""Adversarial CPython 3.12.3 parity fixture for #4131 (v14 Wave 1 Unit A2):
- bytes / bytearray % Z9 fast paths
- type(x) 1-arg BuiltinReg::fast vectorcall and zero-Vec r#type
- bytes and 1-D byte memoryview fast integer indexing
"""

import struct
import sys


def expect_err(fn, exc_type):
    try:
        fn()
    except exc_type as e:
        return f"{type(e).__name__}: {e}"
    raise AssertionError(f"expected {exc_type.__name__}")


# ── 1. bytes / bytearray % formatting ────────────────────────────────────────
I64_MAX = (1 << 63) - 1
I64_MIN = -(1 << 63)

for n in [
    0,
    -1,
    1,
    9,
    10,
    42,
    99,
    100,
    -7,
    -99,
    -100,
    I64_MAX,
    I64_MIN,
    1 << 100,
    -(1 << 100),
    True,
    False,
]:
    assert b"%d" % n == str(int(n)).encode()
    assert b"%i" % n == str(int(n)).encode()
    assert b"%u" % n == str(int(n)).encode()
    print("b-int:", n, b"%d" % n, b"%i" % n, b"%u" % n)


class IntSub(int):
    def __index__(self):
        return int(self) + 100

    def __int__(self):
        return int(self) + 200


class BytesObj:
    def __init__(self, payload):
        self.payload = payload
        self.calls = 0

    def __bytes__(self):
        self.calls += 1
        return self.payload


class BytesSub(bytes):
    pass


sub_i = IntSub(5)
print("intsub:", b"%d" % sub_i, b"%i" % sub_i, b"%u" % sub_i, b"%s=%d" % (b"k", sub_i))

assert b"%s" % b"abc" == b"abc"
assert b"%b" % b"abc" == b"abc"
assert type(b"%s" % b"abc") is bytes
assert type(b"%b" % b"abc") is bytes
assert b"%s" % bytearray(b"a") == b"a"
assert type(b"%s" % bytearray(b"a")) is bytes
assert b"%s" % BytesSub(b"sub") == b"sub"
assert type(b"%s" % BytesSub(b"sub")) is bytes

bo = BytesObj(b"hi")
assert b"%s-%s" % (b"pre", bo) == b"pre-hi"
assert bo.calls == 1, f"__bytes__ must run exactly once, got {bo.calls}"

ba_s = bytearray(b"%s") % b"a"
ba_b = bytearray(b"%b") % b"xy"
ba_d = bytearray(b"%d") % 7
ba_m = bytearray(b"%s=%d") % (b"k", 3)
assert type(ba_s) is bytearray and ba_s == bytearray(b"a")
assert type(ba_b) is bytearray and ba_b == bytearray(b"xy")
assert type(ba_d) is bytearray and ba_d == bytearray(b"7")
assert type(ba_m) is bytearray and ba_m == bytearray(b"k=3")
print("ba-pct:", ba_s, ba_b, ba_d, ba_m)

# Multi-specifier, %%, spill > 64 bytes, precision/width/flags, named keys
assert b"%s=%d" % (b"k", 3) == b"k=3"
assert b"100%% %d" % 5 == b"100% 5"
assert b"100%%" % () == b"100%"
assert b"plain" % () == b"plain"
long_b = b"abcdefghij" * 8
assert b"%s:%d:%b" % (long_b, -123456, b"end") == long_b + b":-123456:end"
assert b"%(a)d" % {b"a": 1} == b"1"
assert b"hello" % {b"a": 1} == b"hello"
assert b"%%(a)d" % {b"a": 1} == b"%(a)d"
assert b"%05d" % 42 == b"00042"
assert b"%-5d" % 42 == b"42   "
assert b"%5d" % 42 == b"   42"
assert b"%+d" % 42 == b"+42"
assert b"% d" % 42 == b" 42"
assert b"%.2s" % b"abcd" == b"ab"

# Exact error parity
print("err-str:", expect_err(lambda: b"%s" % "str", TypeError))
print("err-str-multi:", expect_err(lambda: b"%s=%s" % (b"ok", "bad"), TypeError))
print("err-excess:", expect_err(lambda: b"%d" % (1, 2), TypeError))
print("err-empty:", expect_err(lambda: b"%d" % (), TypeError))
print("err-short:", expect_err(lambda: b"%s=%d" % (b"k",), TypeError))
print("err-incomplete:", expect_err(lambda: b"%" % 1, ValueError))
print("err-incomplete2:", expect_err(lambda: b"abc%" % (), ValueError))
print("err-mapping:", expect_err(lambda: b"%(a)d" % 1, TypeError))


# ── 2. type(x) 1-arg vectorcall & expanded r#type parity ─────────────────────
class Sample:
    pass


def sample_fn():
    yield 1


g = sample_fn()
samples = [
    1,
    True,
    1.5,
    "hi",
    b"hi",
    bytearray(b"hi"),
    [1],
    (1,),
    {1: 2},
    {1},
    None,
    Sample(),
    Sample,
    sys,
    sample_fn,
    g,
    len,
    type,
]
for obj in samples:
    t1 = type(obj)
    t2 = type(*(obj,))  # exercises expanded r#type 1-arg path
    assert t1 is t2, f"mismatch for {obj!r}: {t1} vs {t2}"
print("type-samples:", [type(x).__name__ for x in samples])
print("type-map:", [t.__name__ for t in map(type, [1, "a", b"b", Sample()])])

# Arity and keyword errors
print("type-err-0:", expect_err(lambda: type(), TypeError))
print("type-err-2:", expect_err(lambda: type(1, 2), TypeError))
print("type-err-4:", expect_err(lambda: type(1, 2, 3, 4), TypeError))
print("type-err-kw0:", expect_err(lambda: type(object=1), TypeError))
print("type-err-kw1:", expect_err(lambda: type(1, foo=2), TypeError))
print("type-err-kw2:", expect_err(lambda: type(1, 2, foo=3), TypeError))

# 3-arg type(name, bases, ns, **kwds) forwarding kwargs to __init_subclass__
seen_kw = []


class Base:
    def __init_subclass__(cls, **kw):
        super().__init_subclass__()
        seen_kw.append((cls.__name__, kw))


Created = type("X", (Base,), {"val": 42}, kw=1)
assert Created.val == 42
assert seen_kw == [("X", {"kw": 1})]
print("type-3arg:", Created.__name__, seen_kw)

# sys.setprofile with type(x) (matches CPython 3.12.3 event stream and returns
# exact runtime class even when __class__ is a lying property)
class FakeClassProp:
    @property
    def __class__(self):
        return int


def get_type_helper(x):
    return type(x)


profile_events = []


def profiler(frame, event, arg):
    if event in ("call", "return"):
        profile_events.append((event, frame.f_code.co_name))
    elif event in ("c_call", "c_return"):
        name = getattr(arg, "__name__", repr(arg))
        if name != "setprofile":
            profile_events.append((event, name))


sys.setprofile(profiler)
try:
    res_p1 = get_type_helper(123)
    res_p2 = get_type_helper(FakeClassProp())
    res_len = len([1, 2])
finally:
    sys.setprofile(None)
assert res_p1 is int
assert res_p2 is FakeClassProp
assert FakeClassProp().__class__ is int
assert res_len == 2
print("type-profile:", profile_events)


# ── 3. bytes fast integer indexing ───────────────────────────────────────────
b = bytes(range(10, 20))
assert b[0] == 10
assert b[9] == 19
assert b[-1] == 19
assert b[-10] == 10
assert b[True] == 11
assert b[False] == 10


class IdxObj:
    def __init__(self, v):
        self.v = v

    def __index__(self):
        return self.v


assert b[IdxObj(3)] == 13
assert b[IdxObj(-2)] == 18
print("bytes-oor-hi:", expect_err(lambda: b[999], IndexError))
print("bytes-oor-lo:", expect_err(lambda: b[-999], IndexError))
print("bytes-empty-0:", expect_err(lambda: b""[0], IndexError))
print("bytes-empty-neg:", expect_err(lambda: b""[-1], IndexError))


class OverrideBytes(bytes):
    def __getitem__(self, idx):
        return ("override", idx, super().__getitem__(idx))


ob = OverrideBytes(b"abc")
assert ob[0] == ("override", 0, 97)
assert ob[-1] == ("override", -1, 99)
print("bytes-sub:", ob[0], ob[-1])


# ── 4. memoryview fast integer indexing ──────────────────────────────────────
mv = memoryview(bytes(range(100, 110)))
assert mv[0] == 100
assert mv[9] == 109
assert mv[-1] == 109
assert mv[-10] == 100
assert mv[True] == 101
assert mv[False] == 100
print("mv-oor-hi:", expect_err(lambda: mv[999], IndexError))
print("mv-oor-lo:", expect_err(lambda: mv[-999], IndexError))

empty_mv = memoryview(b"")
print("mv-empty-0:", expect_err(lambda: empty_mv[0], IndexError))
print("mv-empty-neg:", expect_err(lambda: empty_mv[-1], IndexError))

# Sliced (positive offset, stride == 1) and negative-strided views
mv_slice = mv[1:5]
assert mv_slice[0] == 101 and mv_slice[-1] == 104
print("mv-slice-oor:", expect_err(lambda: mv_slice[4], IndexError))

mv_rev = mv[::-1]
assert mv_rev[0] == 109 and mv_rev[-1] == 100 and mv_rev[2] == 107

mv_step2 = mv[::2]
assert mv_step2[0] == 100 and mv_step2[1] == 102 and mv_step2[-1] == 108

# Multi-dimensional view
mv_2d = memoryview(bytes(range(4))).cast("B", (2, 2))
print("mv-2d-scalar:", expect_err(lambda: mv_2d[0], NotImplementedError))
assert mv_2d[1, 0] == 2

# Non-'B' formats: 'i', 'd', 'c', 'b', and '@B'
mv_i = memoryview(struct.pack("@2i", -10, 20)).cast("i")
assert mv_i[0] == -10 and mv_i[-1] == 20

mv_d = memoryview(struct.pack("@2d", 1.5, -2.25)).cast("d")
assert mv_d[0] == 1.5 and mv_d[-1] == -2.25

mv_c = memoryview(b"xyz").cast("c")
assert mv_c[0] == b"x" and mv_c[-1] == b"z"

mv_signed = memoryview(bytes([0xFF, 0x05])).cast("b")
assert mv_signed[0] == -1 and mv_signed[1] == 5

mv_at_b = memoryview(bytes([7, 8, 9])).cast("@B")
assert mv_at_b[0] == 7 and mv_at_b[-1] == 9

# Mutable bytearray-backed memoryview mutated between reads
ba = bytearray(b"abcd")
mv_ba = memoryview(ba)
assert mv_ba[0] == ord("a") and mv_ba[-1] == ord("d")
ba[0] = ord("Z")
ba[3] = ord("Q")
assert mv_ba[0] == ord("Z") and mv_ba[-1] == ord("Q")
mv_ba[1] = ord("Y")
assert mv_ba[1] == ord("Y") and ba[1] == ord("Y")
mv_ba.release()
print("mv-released:", expect_err(lambda: mv_ba[0], ValueError))
print("ALL_OK")
