"""Adversarial CPython 3.12.3 parity fixture for #4123 (v13 Z9):
exec_binop_cold_state `%` dispatch and printf_string trims.
"""

from collections.abc import Mapping
from dataclasses import dataclass
from decimal import Decimal


def expect_err(fn, exc_type):
    try:
        fn()
    except exc_type as e:
        return f"{type(e).__name__}: {e}"
    raise AssertionError(f"expected {exc_type.__name__}")


# 1. Integer conversions across boundaries, bools, BigInts, subclasses, floats, Decimal
I64_MAX = (1 << 63) - 1
I64_MIN = -(1 << 63)

for n in [
    0,
    -0,
    1,
    -1,
    9,
    10,
    99,
    100,
    -9,
    -10,
    -99,
    -100,
    123456,
    -123456,
    I64_MAX,
    I64_MIN,
    I64_MAX + 1,
    I64_MIN - 1,
    10**30,
    -(10**30),
    True,
    False,
]:
    print("int:", n, "%d" % n, "%i" % n, "%u" % n, "%x" % n, "%X" % n, "%o" % n)
    print("int-tup:", "%s-%d" % ("k", n), "%d-%s" % (n, "k"))


class IntSub(int):
    def __index__(self):
        return int(self) + 100

    def __int__(self):
        return int(self) + 200


sub_i = IntSub(7)
print("intsub:", "%d" % sub_i, "%i" % sub_i, "%u" % sub_i, "%x" % sub_i, "%X" % sub_i, "%o" % sub_i)
print("intsub-tup:", "%s-%d" % ("sub", sub_i))


class CustomInt:
    def __init__(self, v):
        self.v = v

    def __int__(self):
        return self.v


class CustomIndex:
    def __init__(self, v):
        self.v = v

    def __index__(self):
        return self.v


ci = CustomInt(-42)
cx = CustomIndex(255)
print("custom-int:", "%d" % ci, "%i" % ci, "%u" % ci)
print("custom-idx:", "%d" % cx, "%x" % cx, "%X" % cx, "%o" % cx)
print("decimal:", "%d" % Decimal("12.9"), "%d" % Decimal("-12.9"), "%.2f" % Decimal("3.25"))

# Floats (truncation toward zero, -0.0, formatting)
for fl in [3.9, -3.9, 0.0, -0.0, 1234.5678]:
    print("float:", "%d" % fl, "%i" % fl, "%u" % fl, "%f" % fl, "%.2f" % fl)

# 2. %s, %r, %a, %c, %%
print("conv:", "%s" % "abc", "%s" % "", "%s" % "longer-than-five-bytes")
print("conv-ra:", "%r" % "hi\n", "%a" % "caf\u00e9", "%c" % 65, "%c" % "Z", "100%% done")
print("utf8:", "\u65e5\u672c\u8a9e:%s-%d" % ("\u6771\u4eac", 2026))
# Long output (> 64 bytes) to exercise SmallVec heap spill
long_s = "abcdefghij" * 8
print("long:", "%s-%d-%s" % (long_s, I64_MIN, "tail"))

# 3. Width / precision / flags / dynamic * width & precision
print(
    "flags:",
    "|%5d|" % 42,
    "|%-5d|" % 42,
    "|%05d|" % 42,
    "|%05d|" % -42,
    "|%+d|" % 42,
    "|%+d|" % -42,
    "|% d|" % 42,
    "|% d|" % -42,
    "|%#x|" % 255,
    "|%#X|" % 255,
    "|%#o|" % 255,
    "|%*d|" % (6, 42),
    "|%*d|" % (-6, 42),
    "|%.*f|" % (3, 3.14159),
    "|%10.2f|" % 3.14159,
    "|%.3s|" % "abcdef",
)

# 4. Named mappings: dict, dict subclass, custom Mapping, and escaped %%(not_named)s
d = {"name": 42, "a": "hello", "b": -7, "long": "x" * 70}
print("named-dict:", "%(name)d" % d, "%(a)s-%(b)d" % d, "%(long)s-%(b)d" % d)


class DefaultDictSub(dict):
    def __missing__(self, key):
        return f"missing:{key}"


ds = DefaultDictSub({"a": "ok"})
print("named-dictsub:", "%(a)s-%(nope)s" % ds)


class CustomMapping(Mapping):
    def __init__(self, data):
        self._data = data

    def __getitem__(self, key):
        return self._data[key]

    def __iter__(self):
        return iter(self._data)

    def __len__(self):
        return len(self._data)


cm = CustomMapping({"a": "cm", "b": 99})
print("named-custom:", "%(a)s-%(b)d" % cm)

# Escaped %%(not_named)s — critical for has_named_key fast skip
print("esc1:", "%%(not_named)s" % {"not_named": 1})
print("esc2:", "%%(not_named)s" % ())
print("esc3:", "%%(not_named)s %s" % {"not_named": 1})
print("esc4:", "%%%(a)s" % {"a": "hi"})
print("esc5:", "%%%%(a)s" % {"a": "hi"})
print("esc6:", "%%(not_named)s" % cm)
print("esc7:", "%s (literal)" % {"a": 1})
print("esc-err1:", expect_err(lambda: "%%(not_named)s" % 123, TypeError))
print("esc-err2:", expect_err(lambda: "%%(not_named)s" % (1,), TypeError))
print("esc-err3:", expect_err(lambda: "%(a)s" % 123, TypeError))
print("esc-err4:", expect_err(lambda: "%(missing)s" % {"a": 1}, KeyError))

# 5. Tuple vs non-tuple RHS, tuple subclass, exact TypeError wording
class MyTuple(tuple):
    pass


print("tup-sub:", "%s-%d" % MyTuple(("mt", 5)), "%d" % MyTuple((11,)))
print("non-tup:", "%s" % [1, 2], "%s" % {"k": 1})
print("err-extra:", expect_err(lambda: "%d" % (1, 2), TypeError))
print("err-short:", expect_err(lambda: "%d-%d" % (1,), TypeError))
print("err-empty:", expect_err(lambda: "%d" % (), TypeError))
print("err-sub-extra:", expect_err(lambda: "%d" % MyTuple((1, 2)), TypeError))
print("err-sub-short:", expect_err(lambda: "%d-%d" % MyTuple((1,)), TypeError))

# 6. bytes & bytearray % formatting
for n in [0, -1, 42, I64_MAX, I64_MIN]:
    print("bytes:", b"%d" % n, b"%s-%d" % (b"a", n))
print("bytes-named:", b"%(a)s-%(b)d" % {b"a": b"xy", b"b": 7})
print("bytearray:", bytearray(b"%s-%d") % (b"ba", 3))

# 7. Register aliasing (dst == lhs / dst == rhs) & unset local error
def test_alias_and_unset():
    s = "%s-%d"
    s = s % ("alias", 7)
    r = 99
    r = "%d" % r
    print("alias:", s, r)
    try:
        _ = "%d" % unset_local  # noqa: F821
        assert False
    except UnboundLocalError as e:
        print("unset:", type(e).__name__)
    unset_local = 1  # noqa: F841


test_alias_and_unset()

# 8. PyInstance custom __mod__ / __rmod__, str subclass overriding __mod__,
#    and @dataclass(order=True) == / != / < (X8 native comparison cache parity)
class ModBox:
    def __init__(self, v):
        self.v = v

    def __mod__(self, other):
        return f"ModBox({self.v}%{other})"

    def __rmod__(self, other):
        return f"RModBox({other}%{self.v})"


class PlainStrSub(str):
    pass


class CustomStrSub(str):
    def __mod__(self, other):
        return f"CustomStr({str(self)}|{other})"


class NotImplStrSub(str):
    def __mod__(self, other):
        return NotImplemented


# Loop multiple times to exercise both cold fill and warm user_dunder_cache hits
for i in range(5):
    assert ModBox(10) % i == f"ModBox(10%{i})"
    assert i % ModBox(10) == f"RModBox({i}%10)"
    assert PlainStrSub("%d") % i == str(i)
    assert CustomStrSub("%d") % i == f"CustomStr(%d|{i})"
    assert NotImplStrSub("%d") % ModBox(i) == f"RModBox(%d%{i})"
print("strsub-ni-err:", expect_err(lambda: NotImplStrSub("%d") % 5, TypeError))

# str % RMod must NOT call RMod.__rmod__
assert "%s" % ModBox(7) != "RModBox(%s%7)"
assert PlainStrSub("%s") % ModBox(7) != "RModBox(%s%7)"
print("dunder-mod ok")


@dataclass(order=True)
class Point:
    x: int
    y: int


p1 = Point(1, 2)
p2 = Point(1, 2)
p3 = Point(1, 3)
p4 = Point(2, 0)
eq_hits = 0
lt_hits = 0
for _ in range(10):
    if p1 == p2:
        eq_hits += 1
    if not (p1 == p3):
        eq_hits += 1
    if p1 != p3:
        eq_hits += 1
    if p1 < p3 and p3 < p4 and not (p4 < p1) and not (p1 < p2):
        lt_hits += 1
print("dc:", eq_hits, lt_hits, p1 == (1, 2), p1 != (1, 2))
