# Issue #3572: `BinOp` / `GetItem` sites on plain Python-class instances cache
# the forward dunder and run it on the call trampoline.  Every site below is
# executed often enough to warm its cache, then exercised against the CPython
# 3.12 rules the cache must keep: reflected-subclass priority, NotImplemented
# chaining (reflected dunder, same-type skip, TypeError), `__ne__` handling,
# class mutation / `__class__` reassignment invalidation, polymorphic sites,
# tracebacks and frames of a dunder raised in or inspected from, and the
# primitive operands that share a site.
log = []

class V:
    def __init__(self, x):
        self.x = x
    def __add__(self, o):
        log.append("V.add")
        if isinstance(o, V):
            return V(self.x + o.x)
        if isinstance(o, int):
            return V(self.x + o)
        return NotImplemented
    def __sub__(self, o):
        return NotImplemented
    def __eq__(self, o):
        log.append("V.eq")
        return isinstance(o, V) and self.x == o.x
    def __lt__(self, o):
        log.append("V.lt")
        if isinstance(o, V):
            return self.x < o.x
        return NotImplemented
    def __getitem__(self, i):
        return self.x * 10 + i
    def __repr__(self):
        return f"V({self.x})"

class W:
    def __init__(self, x):
        self.x = x
    def __radd__(self, o):
        log.append("W.radd")
        return ("radd", o.x, self.x)
    def __rsub__(self, o):
        log.append("W.rsub")
        return ("rsub", o.x, self.x)
    def __gt__(self, o):
        log.append("W.gt")
        return "W.gt"

class SubV(V):
    def __radd__(self, o):
        log.append("SubV.radd")
        return ("subv-radd", o.x, self.x)

def run(label, f):
    del log[:]
    try:
        r = f()
    except Exception as e:
        r = f"{type(e).__name__}: {e}"
    print(label, r, log)

a, b = V(1), V(2)
w = W(5)
s = SubV(7)

def loop(fn, n=20):
    out = None
    for _ in range(n):
        out = fn()
    return out

# warm + hit
run("add same", lambda: loop(lambda: a + b))
run("add int", lambda: loop(lambda: a + 3))
run("add W (NotImplemented -> radd)", lambda: loop(lambda: a + w, 3))
run("sub same (NotImplemented same type -> TypeError)", lambda: loop(lambda: a - b, 3))
run("sub W", lambda: loop(lambda: a - w, 3))
run("add str (NotImplemented -> TypeError)", lambda: loop(lambda: a + "x", 3))
run("eq identity", lambda: loop(lambda: a == a, 3))
run("ne derived", lambda: loop(lambda: a != a, 3))
run("eq other", lambda: loop(lambda: a == 1, 3))
run("lt", lambda: loop(lambda: a < b, 3))
run("lt W (NotImplemented -> reflected gt)", lambda: loop(lambda: a < w, 3))
run("lt int (TypeError)", lambda: loop(lambda: a < 1, 3))
run("getitem", lambda: loop(lambda: a[4], 3))

# subclass rhs with reflected method takes priority
def site_sub(x, y):
    return x + y
for _ in range(10):
    site_sub(a, b)
run("subclass priority", lambda: site_sub(a, s))
run("after subclass", lambda: site_sub(a, b))

# polymorphic sites
def site_poly(x, y):
    return x + y
for i in range(30):
    r = site_poly(a, b) if i % 2 else site_poly(a, 1)
print("poly", r)

# class mutation invalidation
def site_mut(x, y):
    return x + y
for _ in range(10):
    site_mut(a, b)
V.__add__ = lambda self, o: "patched"
run("patched", lambda: site_mut(a, b))
del V.__add__
run("deleted", lambda: site_mut(a, b))

class Base:
    def __mul__(self, o):
        return "base-mul"
class Derived(Base):
    pass
d = Derived()
def site_base(x, y):
    return x * y
for _ in range(10):
    site_base(d, 2)
Base.__mul__ = lambda self, o: "base-mul-2"
run("base patched", lambda: site_base(d, 2))

# __class__ reassignment
class P:
    def __add__(self, o):
        return "P"
class Q:
    def __add__(self, o):
        return "Q"
p = P()
def site_cls(x):
    return x + 1
for _ in range(10):
    site_cls(p)
p.__class__ = Q
run("class reassigned", lambda: site_cls(p))

# __ne__ user-defined returning NotImplemented then reflected
class N:
    def __ne__(self, o):
        log.append("N.ne")
        return NotImplemented
    def __eq__(self, o):
        log.append("N.eq")
        return True
class M:
    def __ne__(self, o):
        log.append("M.ne")
        return "M.ne"
n, m = N(), M()
run("ne NotImplemented -> reflected", lambda: loop(lambda: n != m, 3))
run("ne NotImplemented -> identity", lambda: loop(lambda: n != n, 3))

# exceptions inside dunder, tracebacks
class E:
    def __add__(self, o):
        raise ValueError("boom")
    def __getitem__(self, i):
        raise KeyError(i)
e = E()
run("raise in add", lambda: loop(lambda: e + 1, 3))
run("raise in getitem", lambda: loop(lambda: e[3], 3))
def tb_probe():
    try:
        return e + 1
    except ValueError as exc:
        tb = exc.__traceback__
        lines = []
        while tb is not None:
            lines.append((tb.tb_frame.f_code.co_name, tb.tb_lineno))
            tb = tb.tb_next
        return lines
for _ in range(5):
    r = tb_probe()
print("tb", r)

# getitem with slice object / slice syntax / tuple keys
class G:
    def __getitem__(self, k):
        return ("G", k)
g = G()
sl = slice(1, 2)
run("getitem slice obj", lambda: loop(lambda: g[sl], 3))
run("getitem tuple", lambda: loop(lambda: g[1, 2], 3))
run("getitem str", lambda: loop(lambda: g["k"], 3))
def site_gi(o, k):
    return o[k]
for _ in range(10):
    site_gi(g, 1)
run("getitem list on same site", lambda: site_gi([1, 2, 3], 1))
run("getitem dict on same site", lambda: site_gi({1: "one"}, 1))
run("getitem G again", lambda: site_gi(g, 5))

# default args, generators-as-dunder, staticmethod dunder
class D:
    def __add__(self, o, extra=100):
        return o + extra
    def __sub__(self, o):
        yield o
    __mul__ = staticmethod(lambda o: ("static", o))
dd = D()
run("default arg", lambda: loop(lambda: dd + 1, 3))
run("generator dunder", lambda: type(loop(lambda: dd - 1, 3)).__name__)
run("staticmethod dunder", lambda: loop(lambda: dd * 1, 3))

# dunder returning NotImplemented from both sides -> TypeError message
class X:
    def __add__(self, o):
        return NotImplemented
class Y:
    def __radd__(self, o):
        return NotImplemented
run("both NI", lambda: loop(lambda: X() + Y(), 3))

# recursion via dunder
class R:
    def __init__(self, n):
        self.n = n
    def __add__(self, o):
        if self.n == 0:
            return 0
        return R(self.n - 1) + o + 1 if False else (R(self.n - 1) + o) + 1
run("recursive dunder", lambda: R(50) + 0)

# dunder inside try (exc table) and comparisons in if
def in_try(x, y):
    try:
        return x + y
    except TypeError:
        return "caught"
for _ in range(5):
    r1 = in_try(a, b)
    r2 = in_try(a, "s")
print("in try", r1, r2)

def cmp_if(x, y):
    if x < y:
        return "lt"
    return "ge"
print("cmp if", [cmp_if(a, b) for _ in range(3)], cmp_if(b, a))

# int/float/str controls on same site after instance
class VV:
    def __add__(self, o):
        return "VV"
aa = VV()
def site_mixed(x, y):
    return x + y
for _ in range(10):
    site_mixed(aa, 1)
print("mixed", site_mixed(1, 2), site_mixed(1.5, 2), site_mixed("a", "b"), site_mixed([1], [2]))

# NotImplemented returned via a loop-bearing dunder (parked iter slots)
class L:
    def __add__(self, o):
        t = 0
        for k in range(3):
            t += k
        if o == "ni":
            return NotImplemented
        return t
class LR:
    def __radd__(self, o):
        return "LR.radd"
ll = L()
for k in range(5):
    r = [ll + 1, ll + LR() if False else None]
print("loop dunder", ll + 1)
def site_l(o):
    acc = []
    for k in range(3):
        acc.append(ll + o)
    return acc
print("loop dunder in loop", site_l(1))
run("loop dunder NI", lambda: loop(lambda: ll + "ni", 3))

# rhs instance of other class with __radd__ but lhs handles it
class K:
    def __add__(self, o):
        return "K.add"
kk = K()
run("lhs handles despite radd", lambda: loop(lambda: kk + w, 3))
# adding __radd__ to W-like class later (epoch bump)
class Z:
    pass
z = Z()
class KK:
    def __add__(self, o):
        return NotImplemented
k2 = KK()
def site_z(x, y):
    return x + y
for _ in range(10):
    try:
        site_z(k2, z)
    except TypeError:
        pass
Z.__radd__ = lambda self, o: "Z.radd late"
run("late radd", lambda: site_z(k2, z))

# The caller frame seen from inside a cached dunder.
import sys

class FrameProbe:
    def __add__(self, o):
        caller = sys._getframe(1)
        return (caller.f_code.co_name, caller.f_lineno - FIRST_LINE)

    def __getitem__(self, k):
        caller = sys._getframe(1)
        return (caller.f_code.co_name, caller.f_lineno - FIRST_LINE, k)

FIRST_LINE = sys._getframe().f_lineno
fp = FrameProbe()
one = 1

def frame_site():
    return fp + one, fp[2]

for _ in range(10):
    r = frame_site()
print("frames", r)

# Unbounded recursion through a cached dunder still raises RecursionError.
class Inf:
    def __add__(self, o):
        return self + o

inf = Inf()
for _ in range(3):
    try:
        inf + 1
    except RecursionError:
        print("recursion error")

# Augmented assignment without `__iadd__` falls back to `__add__`.
class Acc:
    def __init__(self, n):
        self.n = n

    def __add__(self, o):
        return Acc(self.n + o)

acc = Acc(0)
for step in range(12):
    acc += step
print("augmented", acc.n)

# Chained comparisons and comparisons used as conditions.
class Ord:
    def __init__(self, v):
        self.v = v

    def __lt__(self, o):
        return self.v < o.v

    def __le__(self, o):
        return self.v <= o.v

lo, mid, hi = Ord(1), Ord(2), Ord(3)
print("chained", [lo < mid < hi for _ in range(10)][-1], hi <= mid < lo)
count = 0
for _ in range(10):
    if lo < hi:
        count += 1
    while hi <= lo:
        break
print("conditions", count)

# A dunder that mutates its own class mid-loop is picked up immediately.
class SelfPatch:
    def __add__(self, o):
        SelfPatch.__add__ = lambda self, o: "second"
        return "first"

sp = SelfPatch()
print("self patch", [sp + 1 for _ in range(4)])
print("done")
