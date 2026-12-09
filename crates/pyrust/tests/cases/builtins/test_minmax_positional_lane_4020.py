# min(a, b, ...) / max(a, b, ...) positional lane (#4020): exact comparison
# call order and operands, first-extreme tie rule, IEEE NaN / signed-zero
# behaviour, bool / int / float subclass safety, reflected comparisons,
# exception propagation and the keyword / error paths.
import math

nan = float("nan")
inf = float("inf")


def fmt(v):
    if isinstance(v, float):
        return "float:%r:sign%d" % (v, int(math.copysign(1.0, v)))
    return "%s:%r" % (type(v).__name__, v)


# --- comparison-call logging --------------------------------------------
LOG = []


class Rec:
    def __init__(self, name):
        self.name = name

    def __lt__(self, other):
        LOG.append(("lt", self.name, getattr(other, "name", other)))
        return self.name < getattr(other, "name", other)

    def __gt__(self, other):
        LOG.append(("gt", self.name, getattr(other, "name", other)))
        return self.name > getattr(other, "name", other)

    def __repr__(self):
        return "Rec(%r)" % self.name


for n in (2, 3, 5, 8, 9):
    names = [chr(ord("a") + (i * 7) % 26) for i in range(n)]
    for fn in (min, max):
        LOG.clear()
        r = fn(*[Rec(x) for x in names])
        print(n, fn.__name__, r, LOG)
    # ascending / descending inputs exercise both take and keep branches
    for fn in (min, max):
        LOG.clear()
        r = fn(*[Rec(chr(ord("a") + i)) for i in range(n)])
        print(n, fn.__name__, "asc", r, LOG)
        LOG.clear()
        r = fn(*[Rec(chr(ord("a") + i)) for i in range(n - 1, -1, -1)])
        print(n, fn.__name__, "desc", r, LOG)

# --- NaN and signed-zero matrix ----------------------------------------
cases = [
    (nan, 1.0),
    (1.0, nan),
    (nan, nan),
    (-0.0, 0.0),
    (0.0, -0.0),
    (1, 1.0),
    (1.0, 1),
    (True, 1),
    (1, True),
    (False, 0),
    (0, False),
    (nan, 1),
    (1, nan),
    (2**70, 1),
    (1, 2**70),
    (2**47, 2**47 - 1),
    (-(2**47), -(2**47) - 1),
    (inf, -inf),
    (-inf, inf),
]
for a, b in cases:
    for fn in (min, max):
        r = fn(a, b)
        print(fn.__name__, fmt(a), fmt(b), "->", fmt(r), r is a, r is b)

# three / five operand NaN and zero placement
for xs in [
    (1.0, nan, 2.0),
    (nan, 1.0, 2.0),
    (2.0, 1.0, nan),
    (0.0, -0.0, 0.0),
    (-0.0, 0.0, -0.0),
    (1, 2.5, 2, 3.5, 0.5),
    (5, 4, 3, 2, 1),
    (1, 2, 3, 4, 5),
    (1.5, 0.5, 2.5, -1.5, 0.0),
    (1, True, 1.0),
    (True, 1, 1.0),
]:
    for fn in (min, max):
        r = fn(*xs)
        print(fn.__name__, [fmt(x) for x in xs], "->", fmt(r))

# --- tie identity --------------------------------------------------------
class Eq:
    def __init__(self, v):
        self.v = v

    def __lt__(self, o):
        return self.v < o.v

    def __gt__(self, o):
        return self.v > o.v


a, b, c = Eq(1), Eq(1), Eq(1)
for fn in (min, max):
    print(fn.__name__, "tie", fn(a, b) is a, fn(b, a) is b, fn(a, b, c) is a, fn(c, b, a) is c)
s1, s2 = "x" * 3, "".join(["x", "x", "x"])
print(min(s1, s2) is s1, max(s1, s2) is s1)
f1 = 2.5
f2 = float("2.5")
print(min(f1, f2) is f1, max(f1, f2) is f1, min(f2, f1) is f2, max(f2, f1) is f2)
big1 = 2**80
big2 = 2**80 + 0
print(min(big1, big2) is big1, max(big1, big2) is big1)
t1, t2 = (1, 2), (1, 2)
print(min(t1, t2) is t1, max(t1, t2) is t1)

# --- int / float subclass overrides must be honoured --------------------
SUB = []


class MyInt(int):
    def __lt__(self, o):
        SUB.append(("lt", int(self), int(o)))
        return int.__gt__(self, o)  # deliberately inverted

    def __gt__(self, o):
        SUB.append(("gt", int(self), int(o)))
        return int.__lt__(self, o)  # deliberately inverted


class MyFloat(float):
    def __lt__(self, o):
        SUB.append(("flt", float(self), float(o)))
        return float.__gt__(self, o)

    def __gt__(self, o):
        SUB.append(("fgt", float(self), float(o)))
        return float.__lt__(self, o)


for fn in (min, max):
    for args in [
        (MyInt(1), 2),
        (1, MyInt(2)),
        (MyInt(1), MyInt(2), 3),
        (3, 2, MyInt(1)),
        (MyFloat(1.0), 2.0),
        (1.0, MyFloat(2.0)),
        (MyFloat(1.0), 2.0, 3.0),
        (1, 2, MyInt(3), 4, 5),
    ]:
        SUB.clear()
        r = fn(*args)
        print(fn.__name__, [fmt(x) for x in args], "->", fmt(r), SUB)


class MyBool(int):  # not a real bool subclass (impossible), plain int subclass
    pass


print(fmt(max(MyBool(3), 2)), fmt(min(MyBool(3), 2)))

# --- reflected comparisons and NotImplemented ----------------------------
RL = []


class OnlyLt:
    def __init__(self, v):
        self.v = v

    def __lt__(self, o):
        RL.append(("OnlyLt.lt", self.v, getattr(o, "v", o)))
        if isinstance(o, (OnlyLt, int)):
            return self.v < getattr(o, "v", o)
        return NotImplemented


class OnlyGt:
    def __init__(self, v):
        self.v = v

    def __gt__(self, o):
        RL.append(("OnlyGt.gt", self.v, getattr(o, "v", o)))
        if isinstance(o, (OnlyGt, int)):
            return self.v > getattr(o, "v", o)
        return NotImplemented


for fn in (min, max):
    RL.clear()
    try:
        r = fn(OnlyLt(1), OnlyLt(2), OnlyLt(0))
        print(fn.__name__, "OnlyLt", r.v, RL)
    except TypeError as e:
        print(fn.__name__, "OnlyLt TypeError", e, RL)
    RL.clear()
    try:
        r = fn(OnlyGt(1), OnlyGt(2), OnlyGt(0))
        print(fn.__name__, "OnlyGt", r.v, RL)
    except TypeError as e:
        print(fn.__name__, "OnlyGt TypeError", e, RL)
    RL.clear()
    try:
        r = fn(OnlyLt(1), 5, OnlyLt(2))
        print(fn.__name__, "OnlyLt/int", getattr(r, "v", r), RL)
    except TypeError as e:
        print(fn.__name__, "OnlyLt/int TypeError", e, RL)
    RL.clear()
    try:
        r = fn(OnlyGt(1), OnlyLt(2))
        print(fn.__name__, "mixed", getattr(r, "v", r), RL)
    except TypeError as e:
        print(fn.__name__, "mixed TypeError", e, RL)

# --- exceptions from 2nd, 3rd and later comparisons ----------------------
class Boom(Exception):
    pass


class Bomb:
    def __init__(self, v, explode_at=None):
        self.v = v
        self.explode_at = explode_at

    def _cmp(self, o, tag):
        EX.append((tag, self.v, o.v))
        if self.explode_at is not None and self.v == self.explode_at:
            raise Boom("boom at %r" % self.v)
        return (self.v < o.v) if tag == "lt" else (self.v > o.v)

    def __lt__(self, o):
        return self._cmp(o, "lt")

    def __gt__(self, o):
        return self._cmp(o, "gt")


EX = []
for fn in (min, max):
    for explode_at in (2, 3, 4, 7):
        EX.clear()
        vals = [Bomb(i + 1, explode_at) for i in range(8)]
        try:
            r = fn(*vals)
            print(fn.__name__, explode_at, "ok", r.v, EX)
        except Boom as e:
            print(fn.__name__, explode_at, "Boom", e, EX)

for fn in (min, max):
    for args in [
        (1, "a"),
        ("a", 1),
        (1, 2, "a"),
        (1, 2, 3, None),
        (1.0, 2.0, [1]),
        (1, 2.5, 3, {}),
        (None, None),
        (1, 2, 3, 4, 5, 6, 7, 8, "z"),
    ]:
        try:
            r = fn(*args)
            print(fn.__name__, "ok", r)
        except TypeError as e:
            print(fn.__name__, "TypeError", e)

# --- keyword paths --------------------------------------------------------
print(min(3, 1, 2, key=lambda x: -x), max(3, 1, 2, key=lambda x: -x))
print(min(3, 1, key=None), max(3, 1, key=None))
print(min([3, 1, 2], key=lambda x: -x), max([3, 1, 2], key=lambda x: -x))
print(min([], default=7), max([], default=8), min([2, 1], default=7), max([2, 1], default=8))
print(min(1, 2, 3, key=lambda x: x % 2), max(1, 2, 3, key=lambda x: x % 2))
for fn in (min, max):
    for call in [
        lambda: fn(),
        lambda: fn(key=len),
        lambda: fn(1),
        lambda: fn(1.5),
        lambda: fn(None),
        lambda: fn([]),
        lambda: fn(()),
        lambda: fn(1, 2, default=0),
        lambda: fn(1, 2, 3, default=0),
        lambda: fn(1, 2, bogus=1),
        lambda: fn([1], bogus=1),
        lambda: fn(1, key=len),
        lambda: fn(1, 2, key=3),
        lambda: fn([], key=len),
    ]:
        try:
            print(fn.__name__, "ok", call())
        except Exception as e:
            print(fn.__name__, type(e).__name__, e)

# --- key function side effects and order ---------------------------------
KEYLOG = []


def key(x):
    KEYLOG.append(x)
    return -x


print(min(4, 2, 9, key=key), KEYLOG)
KEYLOG.clear()
print(max(4, 2, 9, key=key), KEYLOG)

# --- 1-arg iterable lane stays untouched ----------------------------------
print(min([3, 1, 2]), max([3, 1, 2]), min((1.5, 0.5)), max((1.5, 0.5)))
print(min(iter([4, 5, 6])), max(x for x in (1, 9, 3)))
print(min("hello"), max("hello"), min({3: 1, 1: 2}), max(range(5)))

# --- more than 8 positionals and nested containers ------------------------
print(min(*range(20, 0, -1)), max(*range(20)))
print(min(*[float(i) for i in range(10)]), max(*[float(i) for i in range(10)]))
print(max((1, 2), (1, 3), (0, 9)), min([1, 2], [1, 3], [0, 9]))
print(max("b", "a", "c", "abc"), min("b", "a", "c", "abc"))
print(max(1, 2.0, True, 2), fmt(max(1, 2.0, True, 2)), fmt(min(2.0, 2, 3, 2.0)))
