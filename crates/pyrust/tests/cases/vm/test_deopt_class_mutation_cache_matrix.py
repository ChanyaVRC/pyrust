# Parity fixture: class-mutation inline-cache invalidation matrix (#4257, T2).
#
# Pins attr/method inline caches, class-level metadata caches (`__call__`
# bits, construction plans, ClassObjAttr, SuperMethodCacheEntry) and native
# CallMethod caches against mid-loop class mutation.  Each section warms a
# cache in a hot loop, mutates the class graph part-way through, and prints a
# run-length-encoded trace so a stale cache shows up as a shifted transition.
# Covers Cls.m = / del / setattr / delattr on base and derived, __bases__
# reassignment (chain, diamond, invalid), inst.__class__ swap, metaclass
# __call__ reassignment, descriptor swaps, __slots__ vs __dict__ shadowing,
# __getattr__/__getattribute__/__setattr__/__delattr__ add/remove, and
# super() (zero-arg, 2-arg, classmethod) under all of them.
import math


def rle(tag, seq):
    out = []
    for v in seq:
        if out and out[-1][0] == v: out[-1][1] += 1
        else: out.append([v, 1])
    print(tag, out)


def E(e): return "E:" + type(e).__name__
def names(cls): return tuple(k.__name__ for k in cls.__mro__)


print("== 1 method mutation base+derived")
class B1:
    def m(self): return "B"
class D1(B1): pass
def p1(o):
    try: return o.m()
    except AttributeError: return "AE"
d1, b1, seq = D1(), B1(), []
for i in range(1200):
    if i == 100: B1.m = lambda self: "B2"
    elif i == 200: D1.m = lambda self: "D"
    elif i == 300: del D1.m
    elif i == 400: setattr(D1, "m", lambda self: "D2")
    elif i == 500: delattr(D1, "m")
    elif i == 600: del B1.m
    elif i == 700: setattr(B1, "m", lambda self: "B3")
    elif i == 800: delattr(B1, "m")
    elif i == 900: D1.m = lambda self: "D3"
    elif i == 1000: B1.m = lambda self: "B4"
    elif i == 1100: del D1.m
    seq.append(p1(d1) + "/" + p1(b1))
rle("1", seq); print("== 2 attribute kind swaps")
class K2:
    def v(self): return "fn"
class D2(K2): pass
def p2(o):
    try:
        r = o.v
        r = r() if callable(r) else r
    except Exception as e: r = E(e)
    try: c = type(D2.v).__name__
    except Exception as e: c = E(e)
    return (r, c)
o2, seq = D2(), []
for i in range(1000):
    if i == 100: K2.v = 7
    elif i == 200: K2.v = staticmethod(lambda: "static")
    elif i == 300: K2.v = classmethod(lambda cls: "cm:" + cls.__name__)
    elif i == 400: D2.v = lambda self: "dfn"
    elif i == 500: setattr(K2, "v", 9)
    elif i == 600: del D2.v
    elif i == 700: delattr(K2, "v")
    elif i == 800: setattr(D2, "v", staticmethod(lambda: "ds"))
    elif i == 900: del D2.v; K2.v = lambda self: "fn2"
    seq.append(p2(o2))
rle("2", seq); print("== 3 __bases__ chain")
class A3:
    tag = "a"
    def who(self): return "A"
class B3:
    tag = "b"
    def who(self): return "B"
    def only_b(self): return "onlyB"
class C3(A3): pass
class D3(C3): pass
def p3(o):
    try: ob = o.only_b()
    except AttributeError: ob = "-"
    return (o.who(), o.tag, ob, isinstance(o, A3), isinstance(o, B3), isinstance(o, C3),
            issubclass(D3, C3), issubclass(D3, A3), issubclass(C3, B3))
o3, seq = D3(), []
for i in range(1400):
    if i == 200: C3.__bases__ = (B3,); print(" mro", names(D3), D3.__bases__ == (C3,), C3.__base__.__name__)
    elif i == 400: D3.__bases__ = (A3, B3); print(" mro", names(D3), names(C3))
    elif i == 600: D3.__bases__ = (C3,); print(" mro", names(D3))
    elif i == 800: C3.__bases__ = (A3, B3); print(" mro", names(D3))
    elif i == 1000: C3.__bases__ = (B3, A3); print(" mro", names(D3))
    elif i == 1200: B3.tag = "b2"; del A3.who
    seq.append(p3(o3))
rle("3", seq); print("== 4 __bases__ diamond + super")
class R4:
    def m(self): return "R"
class L4(R4):
    def m(self): return "L>" + super().m()
class T4(R4):
    def m(self): return "T>" + super(T4, self).m()
class Bot4(L4, T4):
    def m(self): return "Bot>" + super().m()
o4, seq = Bot4(), []
for i in range(1200):
    if i == 200: Bot4.__bases__ = (T4, L4); print(" mro", names(Bot4))
    elif i == 400: Bot4.__bases__ = (L4,); print(" mro", names(Bot4))
    elif i == 500: del L4.m
    elif i == 600: L4.m = lambda self: "L2>" + super(L4, self).m()
    elif i == 700: Bot4.__bases__ = (T4, L4)
    elif i == 800: R4.m = lambda self: "R2"
    elif i == 900: Bot4.__bases__ = (L4, T4); print(" mro", names(Bot4))
    elif i == 1000: del Bot4.m
    seq.append((o4.m(), isinstance(o4, T4), issubclass(Bot4, L4)))
rle("4", seq); print("== 5 invalid __bases__")
class X5:
    def m(self): return "X"
class Y5(X5): pass
class Z5(Y5): pass
class Slotted5: __slots__ = ("a",)
class Meta5(type): pass
class WM5(metaclass=Meta5): pass
cases = [("empty", ()), ("list", [X5]), ("str", "abc"), ("int-item", (1,)), ("self-cycle", (Y5,)),
         ("sub-cycle", (Z5,)), ("slots", (Slotted5,)), ("int-base", (int,)), ("none", None)]
o5, seq = Z5(), []
for i in range(300):
    for name, v in cases + [("dup", (Y5, Y5)), ("del", 0), ("int-immut", 1), ("object-immut", 2)]:
        try:
            if name == "dup": Z5.__bases__ = v
            elif name == "del": del Y5.__bases__
            elif name == "int-immut": int.__bases__ = (object,)
            elif name == "object-immut": object.__bases__ = (int,)
            else: Y5.__bases__ = v
            r = "OK"
        except Exception as e: r = E(e)
        if i == 0: print(" ", name, r)
    seq.append((o5.m(), names(Z5), Y5.__bases__ == (X5,)))
    if i == 100: X5.m = lambda self: "X2"
    elif i == 200:
        Y5.__bases__ = (WM5,)
        print(" meta-base", names(Y5), type(Y5).__name__)
        Y5.__bases__ = (X5,)
rle("5", seq); print("== 6 __class__ swap")
class P6:
    k = "kp"
    def __init__(self): self.n = 1
    def m(self): return "P"
class Q6:
    k = "kq"
    def m(self): return "Q"
class R6(P6):
    def m(self): return "R>" + super().m()
class Sa6: __slots__ = ("z",)
class Sb6: __slots__ = ("z",)
class Sc6: __slots__ = ("y",)
def p6(o): return (o.m(), o.k, getattr(o, "n", None), type(o).__name__, o.__class__.__name__)
o6, other, seq = P6(), P6(), []
for i in range(1400):
    if i == 200: o6.__class__ = Q6
    elif i == 400: o6.__class__ = P6
    elif i == 500:
        try: o6.__class__ = Sa6
        except TypeError as e: print(" slots", e)
    elif i == 600:
        for bad in (5, int, "P6", None):
            try: o6.__class__ = bad
            except TypeError as e: print(" bad", e)
    elif i == 700: o6.__class__ = R6
    elif i == 800: P6.m = lambda self: "P2"
    elif i == 900: o6.__class__ = Q6; o6.m = lambda: "inst"
    elif i == 1000: del o6.m; o6.__class__ = P6
    elif i == 1100: Q6.k = "kq2"; o6.__class__ = Q6
    elif i == 1200:
        s = Sa6()
        s.z = 3
        s.__class__ = Sb6
        print(" slotswap", type(s).__name__, s.z)
        try: s.__class__ = Sc6
        except TypeError as e: print(" slots2", e)
    seq.append((p6(o6), p6(other)[0]))
rle("6", seq); print("== 7 construction mutation")
class C7:
    def __init__(self, v): self.v = v
class E7(C7): pass
def mk(cls, i):
    try:
        o = cls(5)
        return (type(o).__name__, getattr(o, "v", "-"), callable(o))
    except Exception as e: return E(e)
def inst_call(cls, i):
    try: return cls(5)(5)
    except Exception as e: return E(e)
def init_neg(self, v): self.v = -v
seq = []
for i in range(1500):
    if i == 100: C7.__init__ = init_neg
    elif i == 200: del C7.__init__
    elif i == 300: C7.__init__ = lambda self, v: 5
    elif i == 400: C7.__init__ = lambda self, v: None
    elif i == 500: C7.__new__ = staticmethod(lambda cls, v: object.__new__(cls))
    elif i == 600: C7.__new__ = staticmethod(lambda cls, v: "not-an-instance")
    elif i == 700:
        C7.__new__ = staticmethod(lambda cls, v: super(C7, cls).__new__(cls))
        C7.__init__ = init_neg
    elif i == 800: E7.__init__ = lambda self, v: setattr(self, "v", v + 1000)
    elif i == 900: del E7.__init__
    elif i == 1000: C7.__call__ = lambda self, x: x * 2
    elif i == 1100: E7.__call__ = lambda self, x: "e7"
    elif i == 1200: del C7.__call__
    elif i == 1300: del E7.__call__
    seq.append((mk(C7, i), mk(E7, i), inst_call(C7, i), inst_call(E7, i)))
rle("7", seq)
class N7:
    def __init__(self, v): self.v = v
N7.__new__ = staticmethod(lambda cls, v: object.__new__(cls))
del N7.__new__
try: print(" del-new", N7(1).v)
except Exception as e: print(" del-new", E(e), e)

print("== 8 metaclass __call__")
class M8(type): pass
class K8(metaclass=M8):
    def __init__(self, v): self.v = v
class K8b(K8): pass
class M8c(M8): pass
class K8c(metaclass=M8c):
    def __init__(self, v): self.v = v
class Plain8:
    def __init__(self, v): self.v = v
def mk8(cls, i):
    try:
        o = cls(5)
        return (type(o).__name__, getattr(o, "v", "-"), getattr(o, "tagged", 0))
    except Exception as e: return E(e)
def meta_tag(cls, *a, **k):
    o = type.__call__(cls, *a, **k)
    o.tagged = 1
    return o
seq = []
for i in range(1500):
    if i == 100: M8.__call__ = lambda cls, *a, **k: ("meta1", cls.__name__, a)
    elif i == 200: M8.__call__ = meta_tag
    elif i == 300: M8c.__call__ = lambda cls, *a, **k: "c-only"
    elif i == 400: del M8c.__call__
    elif i == 500: del M8.__call__
    elif i == 600: setattr(M8, "__call__", lambda cls, *a: type.__call__(cls, *a))
    elif i == 700: M8.__call__ = lambda cls, *a: None
    elif i == 800: delattr(M8, "__call__")
    elif i == 900: M8c.__call__ = meta_tag
    elif i == 1000: M8.__call__ = lambda cls, *a: "base-again"
    elif i == 1100: del M8c.__call__
    elif i == 1200: del M8.__call__
    seq.append((mk8(K8, i), mk8(K8b, i), mk8(K8c, i), mk8(Plain8, i)))
rle("8", seq); print("== 9 descriptor swaps")
log9 = []
class DD:
    def __get__(self, o, t=None): return "dd"
    def __set__(self, o, v): log9.append(v)
class ND:
    def __get__(self, o, t=None): return "nd"
class SubProp(property):
    def __get__(self, o, t=None): return "sub:" + str(super().__get__(o, t))
class Q9:
    v = property(lambda self: "prop")
class D9(Q9): pass
def p9(o):
    try: r = o.v
    except Exception as e: r = E(e)
    w = D9()
    try:
        w.v = 1
        s = "ok"
    except Exception as e: s = E(e)
    return (r, s, len(set(log9)))
o9, seq = D9(), []
for i in range(1500):
    if i == 100: Q9.v = "plain"
    elif i == 200: Q9.v = DD()
    elif i == 300: Q9.v = ND()
    elif i == 400: o9.__dict__["v"] = "inst"
    elif i == 500: Q9.v = property(lambda self: "prop2")
    elif i == 600: Q9.v = property(lambda self: "prop3", lambda self, x: log9.append(x))
    elif i == 700: Q9.v = SubProp(lambda self: "sp")
    elif i == 800: Q9.v = Q9.__dict__["v"].setter(lambda self, x: log9.append("sp"))
    elif i == 900: Q9.v = DD()
    elif i == 1000: del Q9.v
    elif i == 1100: del o9.__dict__["v"]
    elif i == 1200: D9.v = ND()
    elif i == 1300: Q9.v = 5
    elif i == 1400: del D9.v
    seq.append(p9(o9))
rle("9", seq); print("== 10 slots vs dict")
class S10:
    __slots__ = ("a", "__dict__")
    def __init__(self): self.a = 1
class T10: __slots__ = ("a",)
class U10(T10): pass
slot_a, tslot_a = S10.__dict__["a"], T10.__dict__["a"]
def p10(o):
    try: r = o.a
    except Exception as e: r = E(e)
    try:
        o.a = 100
        s = o.a
    except Exception as e: s = E(e)
    return (r, s)
s10, t10, u10 = S10(), T10(), U10()
t10.a = u10.a = 1
seq = []
for i in range(1400):
    if i == 100: S10.a = "cls"
    elif i == 300: del S10.a
    elif i == 400: S10.a = slot_a
    elif i == 500: s10.__dict__["a"] = "d"
    elif i == 600: S10.a = property(lambda self: "p")
    elif i == 700: S10.a = slot_a; del s10.__dict__["a"]
    elif i == 800: T10.a = "shadow"; U10.a = 5
    elif i == 900: del U10.a
    elif i == 1000: T10.a = tslot_a
    elif i == 1100: U10.a = "d2"
    elif i == 1200: del U10.a; del u10.__dict__["a"]
    seq.append((p10(s10), p10(t10), p10(u10)))
rle("10", seq); print("== 11 __getattr__/__getattribute__")
class M11(type): pass
class G11(metaclass=M11):
    def __init__(self): self.real = 1
    def meth(self): return "meth"
class H11(G11): pass
def gba_fallback(self, n):
    try: return object.__getattribute__(self, n)
    except AttributeError: raise AttributeError("fb " + n)
def p11(o):
    out = []
    for f in (lambda: o.real, lambda: o.missing, lambda: o.meth(), lambda: type(o).missing):
        try: out.append(f())
        except Exception as e: out.append(E(e))
    return tuple(out)
g11, h11, seq = G11(), H11(), []
for i in range(1500):
    if i == 100: G11.__getattr__ = lambda self, n: "ga:" + n
    elif i == 250: G11.__getattribute__ = lambda self, n: "gba:" + n
    elif i == 400: del G11.__getattribute__
    elif i == 550: del G11.__getattr__
    elif i == 650: G11.__getattribute__ = gba_fallback
    elif i == 800: G11.__getattr__ = lambda self, n: "ga2:" + n
    elif i == 900: H11.__getattr__ = lambda self, n: "h:" + n
    elif i == 1000: del G11.__getattribute__
    elif i == 1100: del H11.__getattr__
    elif i == 1200: M11.__getattr__ = lambda cls, n: "meta:" + n
    elif i == 1300: del G11.__getattr__
    elif i == 1400: del M11.__getattr__
    seq.append((p11(g11), p11(h11)))
rle("11", seq); print("== 12 __setattr__/__delattr__")
cnt12 = {"set": 0, "del": 0}
def set10(self, n, v):
    cnt12["set"] += 1
    object.__setattr__(self, n, v * 10)
def del_count(self, n):
    cnt12["del"] += 1
    object.__delattr__(self, n)
def frozen(self, n, v=None): raise AttributeError("frozen " + n)
class W12: pass
class V12(W12): pass
def p12(o):
    try:
        o.x = 3
        r = o.x
    except Exception as e: r = E(e)
    try:
        del o.x
        d = "del"
    except Exception as e: d = E(e)
    return (r, d)
w12, v12, seq = W12(), V12(), []
for i in range(1400):
    if i == 100: W12.__setattr__ = set10
    elif i == 200: W12.__delattr__ = del_count
    elif i == 300: del W12.__setattr__
    elif i == 400: W12.__setattr__ = frozen
    elif i == 500: del W12.__delattr__
    elif i == 600: V12.__setattr__ = set10
    elif i == 700: del W12.__setattr__
    elif i == 800: W12.__delattr__ = frozen
    elif i == 900: del V12.__setattr__
    elif i == 1000: W12.__setattr__ = set10; W12.__delattr__ = del_count
    elif i == 1100: del W12.__delattr__; del W12.__setattr__
    seq.append((p12(w12), p12(v12)))
rle("12", seq)
print(" counts", cnt12)

print("== 13 super() regular methods")
class S0:
    def m(self): return "S0"
class S1(S0):
    def m(self): return "S1>" + super().m()
class S2(S1):
    def m(self): return "S2>" + super(S2, self).m()
class S3(S2):
    def m(self): return "S3>" + super().m()
class Spare(S0):
    def m(self): return "Sp>" + super().m()
def p13(o):
    try: return o.m()
    except Exception as e: return E(e)
o13, o13b, seq = S3(), S2(), []
for i in range(1600):
    if i == 100: S0.m = lambda self: "S0b"
    elif i == 200: S1.m = lambda self: "S1b>" + super(S1, self).m()
    elif i == 300: del S1.m
    elif i == 400: S1.m = Spare.__dict__["m"]
    elif i == 500: S1.m = lambda self: "S1c>" + super(S1, self).m()
    elif i == 600: S3.__bases__ = (S0,)
    elif i == 700: S3.__bases__ = (S2,)
    elif i == 800: del S0.m
    elif i == 900: S0.m = lambda self: "S0c"
    elif i == 1000: S2.__bases__ = (S0,)
    elif i == 1100: S2.m = lambda self: "S2b"
    elif i == 1200: del S2.m
    elif i == 1300: S2.__bases__ = (S1,)
    elif i == 1400: setattr(S3, "m", lambda self: "S3b>" + super(S3, self).m())
    elif i == 1500: delattr(S3, "m")
    seq.append((p13(o13), p13(o13b)))
rle("13", seq); print("== 14 super() classmethod + attr")
class CA:
    tag = "ca"
    @classmethod
    def make(cls): return "CA:" + cls.__name__
class CB(CA):
    @classmethod
    def make(cls): return "CB>" + super().make()
class CC(CB):
    @classmethod
    def make(cls): return "CC>" + super().make()
    def inst(self): return super().tag + "|" + super().make()
    def inst2(self): return super(CC, self).tag + "|" + super(CC, self).make()
class CD:
    def inst(self): return "CD"
def p14(c):
    out = []
    for f in (lambda: CC.make(), lambda: c.make(), lambda: c.inst(), lambda: c.inst2()):
        try: out.append(f())
        except Exception as e: out.append(E(e))
    return tuple(out)
c14, seq = CC(), []
for i in range(1500):
    if i == 100: CA.make = classmethod(lambda cls: "CA2:" + cls.__name__)
    elif i == 200: del CB.make
    elif i == 300: CA.make = staticmethod(lambda: "static")
    elif i == 400: CB.make = classmethod(lambda cls: "CBb>" + super(CB, cls).make())
    elif i == 500: CA.tag = property(lambda self: "prop")
    elif i == 600: CC.__bases__ = (CA,)
    elif i == 700: CC.__bases__ = (CB,)
    elif i == 800: c14.__class__ = CD; print(" swap", p14(c14)[2:])
    elif i == 900: c14.__class__ = CC
    elif i == 1000: CA.tag = "plain"; CA.make = classmethod(lambda cls: "CA3:" + cls.__name__)
    elif i == 1100: del CC.make
    elif i == 1200: del CA.tag
    elif i == 1300: CA.tag = "ca2"; CC.make = classmethod(lambda cls: "CCb>" + super(CC, cls).make())
    seq.append(p14(c14))
rle("14", seq); print("== 15 native bases + module attrs")
class L15(list): pass
class D15(dict): pass
class I15(int): pass
def p15(d, n):
    l = L15()
    l.append(1)
    l.append(2)
    try: v = (d[0], d[2])
    except Exception as e: v = E(e)
    return (list(l), len(l), v, n + 4, repr(n), f"{n}", math.floor(2.5))
d15, n15, seq = D15({0: "z"}), I15(3), []
real_floor = math.floor
for i in range(1500):
    if i == 100: L15.append = lambda self, x: list.append(self, x * 2)
    elif i == 200: D15.__missing__ = lambda self, k: "miss%d" % k
    elif i == 300: I15.__add__ = lambda self, o: "add"
    elif i == 400: del L15.append
    elif i == 500: L15.__len__ = lambda self: 7
    elif i == 600: del D15.__missing__
    elif i == 700: del I15.__add__; I15.__repr__ = lambda self: "r15"
    elif i == 800: del L15.__len__; I15.__format__ = lambda self, spec: "f15"
    elif i == 900: math.floor = lambda x: "patched"
    elif i == 1000: del I15.__repr__; del I15.__format__; math.floor = real_floor
    elif i == 1100: del math.floor
    elif i == 1200: math.floor = real_floor; D15.__missing__ = lambda self, k: "again"
    elif i == 1300: I15.__radd__ = lambda self, o: "radd"; I15.__add__ = lambda self, o: "add2"
    try: seq.append(p15(d15, n15))
    except Exception as e: seq.append(E(e))
rle("15", seq)
print("done")
