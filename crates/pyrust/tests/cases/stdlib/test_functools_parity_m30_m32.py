# functools parity (#3774): lru_cache negative maxsize (M30), singledispatch
# ABC / virtual-subclass dispatch via _compose_mro (M31), partial validation,
# flattening, __dict__, __reduce__ and __setstate__ (M32).
import copy
import functools as ft
import numbers
import pickle
from abc import ABC
from collections.abc import Iterable, Mapping, MutableSequence, Sequence, Sized


def show(label, fn):
    try:
        print(label, fn())
    except Exception as e:
        print(label, type(e).__name__, e)


# ---------------------------------------------------------------- M30 lru_cache
f = ft.lru_cache(maxsize=-1)(len)
print("neg1", f.cache_info(), f.cache_parameters())
print("neg1-calls", f([1, 2]), f([1, 2]), f.cache_info())
g = ft.lru_cache(maxsize=-100)(len)
print("neg100", g.cache_info(), g.cache_parameters())
print("neg-typed", ft.lru_cache(-5, typed=True)(len).cache_parameters())
print("neg-huge", ft.lru_cache(-(2**70))(len).cache_info())
print("zero", ft.lru_cache(0)(len).cache_parameters())
print("none", ft.lru_cache(maxsize=None)(len).cache_info())
print("default", ft.lru_cache()(len).cache_parameters())
print("bare", ft.lru_cache(len).cache_parameters())
print("bare-typed", ft.lru_cache(len, True).cache_parameters())
print("bare-typed-kw", ft.lru_cache(len, typed=True).cache_parameters())
print("true", ft.lru_cache(True)(len).cache_info())
print("cache", ft.cache(len).cache_parameters())


@ft.lru_cache(maxsize=-1)
def decorated(x):
    return x


print("decorated", decorated(1), decorated(1), decorated.cache_info())
decorated.cache_clear()
print("cleared", decorated.cache_info())
for bad in ("a", 1.5, [1], 2.0):
    show("bad-maxsize", lambda bad=bad: ft.lru_cache(maxsize=bad))
show("bare-nonbool-typed", lambda: ft.lru_cache(len, 1))
show("overflow", lambda: ft.lru_cache(2**70)(len))
show("too-many", lambda: ft.lru_cache(1, 2, 3))
show("dup", lambda: ft.lru_cache(1, maxsize=2))
show("unknown-kw", lambda: ft.lru_cache(foo=1))
show("noncallable", lambda: ft.lru_cache(maxsize=-1)(1))
show("cache-noncallable", lambda: ft.cache(1))

# ------------------------------------------------------- M31 singledispatch ABCs


@ft.singledispatch
def h(x):
    return "base"


h.register(Sequence, lambda x: "seq")
h.register(Mapping, lambda x: "map")
print("abc", h([1]), h("a"), h((1,)), h({"k": 1}), h(42))
print("registry", sorted(k.__name__ for k in h.registry))
print("dispatch", h.dispatch(list)([]), h.dispatch(dict)({}), h.dispatch(int)(1))


class MyABC(ABC):
    pass


h.register(MyABC, lambda x: "myabc")
print("virtual-before", h(1))
MyABC.register(int)
print("virtual-after", h(1), h(True))


@ft.singledispatch
def num(x):
    return "obj"


num.register(numbers.Number, lambda x: "number")
num.register(numbers.Integral, lambda x: "integral")
print("numbers", num(1), num(1.5), num(True), num(1j))


class A(ABC):
    pass


class B(ABC):
    pass


class C:
    pass


A.register(C)
B.register(C)


@ft.singledispatch
def amb(x):
    return "base"


amb.register(A, lambda x: "A")
amb.register(B, lambda x: "B")
show("ambiguous", lambda: amb(C()))
show("ambiguous-dispatch", lambda: amb.dispatch(C))
amb.register(C, lambda x: "C")
print("ambiguity-resolved", amb(C()))


class Base:
    pass


class L(Base):
    pass


class R(Base):
    pass


class D(L, R):
    pass


@ft.singledispatch
def d(x):
    return "o"


d.register(Base, lambda x: "Base")
d.register(R, lambda x: "R")
print("diamond", d(D()), d(L()), d(R()), d(Base()))


@ft.singledispatch
def it(x):
    return "o"


it.register(Iterable, lambda x: "iterable")
it.register(Sized, lambda x: "sized")
show("iter-sized", lambda: it([1]))
show("iter", lambda: it(iter([1])))
it.register(list, lambda x: "list")
print("concrete-wins", it([1]))

print("mro", [k.__name__ for k in ft._compose_mro(bool, [numbers.Number, numbers.Integral, int])])
print("c3", [k.__name__ for k in ft._c3_mro(D)])
show("c3-abcs", lambda: [k.__name__ for k in ft._c3_mro(list, abcs=[Sequence, MutableSequence])])
print("find", ft._find_impl(int, {object: "obj", numbers.Integral: "integral"}))
show("merge", lambda: ft._c3_merge([["a", "b"], ["b", "a"]]))


@ft.singledispatch
def an(x):
    return "o"


@an.register
def _(x: Sequence):
    return "seq"


@an.register
def _(x: int | str):
    return "int|str"


print("annotations", an([1]), an(1), an("a"), an(1.5))
show("register-int", lambda: an.register(1))
show("register-both", lambda: an.register(int, 5))
print("registry-size", len(an.registry))
show("no-args", lambda: an())


class SD:
    @ft.singledispatchmethod
    def m(self, x):
        return "base"

    @m.register
    def _(self, x: int):
        return "int"

    @m.register(Sequence)
    def _s(self, x):
        return "seq"


class SD2(SD):
    @SD.m.register(float)
    def _(self, x):
        return "float2"


print("method", SD().m(1), SD().m([1]), SD().m(2.5), SD().m("s"))
print("method-sub", SD2().m(2.5), SD2().m(1), SD().m(2.5))
show("method-noargs", lambda: SD().m())

# --------------------------------------------------------------- M32 partial
show("noncallable", lambda: ft.partial(1))
show("noargs", lambda: ft.partial())
show("func-kw", lambda: ft.partial(func=int))

p1 = ft.partial(int, base=2)
p2 = ft.partial(p1, "101")
print("flatten", p2.func is int, p2.args, p2.keywords, p2())
p3 = ft.partial(ft.partial(int, "1", base=2), "0", base=8)
print("flatten-override", p3.func, p3.args, p3.keywords)
print("keywords-copy", p1.keywords is not p2.keywords, p1.keywords)


class PS(ft.partial):
    pass


q = ft.partial(PS(int, base=2), "1")
print("sub-inner", type(q).__name__, q.func, q.args, q.keywords)
q = PS(ft.partial(int, base=2), "1")
print("sub-outer", type(q).__name__, q.func, q.args, q.keywords)


class Own(ft.partial):
    def __call__(self, *a, **k):
        return "own"


inner = Own(int)
print("own-call-no-flatten", ft.partial(inner).func is inner)
x = ft.partial(int)
x.tag = 1
print("dict-no-flatten", ft.partial(x).func is x)

print("dict-empty", ft.partial(int, base=2).__dict__)
p = ft.partial(int, base=2)
p.extra = 99
print("dict-user", p.__dict__, p.extra)
p.__dict__ = {"k": "v"}
print("dict-set", p.__dict__)
show("dict-bad", lambda: setattr(p, "__dict__", 3))
for name in ("func", "args", "keywords"):
    show("set-" + name, lambda name=name: setattr(p, name, 1))
    show("del-" + name, lambda name=name: delattr(p, name))

print("repr", repr(ft.partial(int, "1", base=2)))
print("repr-sub", repr(PS(int, "1", base=2)))
print("reduce", p.__reduce__())
print("reduce-empty", ft.partial(int).__reduce__())
print("reduce-args", ft.partial(int, 1).__reduce__())
for proto in range(6):
    r = pickle.loads(pickle.dumps(p, proto))
    print("pickle", proto, r.func is int, r.args, r.keywords, r.__dict__)
c = copy.copy(p)
print("copy", c.func, c.args, c.keywords, c.__dict__, c is p)
c = copy.deepcopy(p)
print("deepcopy", c.func, c.args, c.keywords, c.__dict__)
s = PS(int, "1")
s.z = 3
print("sub-reduce", s.__reduce__())
s2 = pickle.loads(pickle.dumps(s))
print("sub-pickle", type(s2).__name__, s2.func, s2.args, s2.keywords, s2.__dict__)
print("sub-copy", copy.copy(s).z, copy.deepcopy(s).z)

for state in [
    (int, (), None, None),
    (int, (1,), {}, {}),
    (int, [1], None, None),
    (1, (), None, None),
    (int, (), [], None),
    (int,),
    3,
    None,
    (int, (), None, None, 1),
    (int, (), {"a": 1}, {"x": 1}),
    (int, (), None, {}),
]:
    t = ft.partial(len, 5, z=1)
    try:
        t.__setstate__(state)
        print("setstate", state, t.func, t.args, t.keywords, t.__dict__)
    except Exception as e:
        print("setstate", state, type(e).__name__, e)
show("setstate-noargs", lambda: ft.partial(len).__setstate__())
show("setstate-two", lambda: ft.partial(len).__setstate__(1, 2))


class DK(dict):
    pass


t = ft.partial(len)
t.__setstate__((int, (), DK(a=1), None))
print("setstate-dictsub", type(t.keywords).__name__, t.keywords)
t = ft.partial(int, base=2)
t.__setstate__((int, (), {"base": 3}, {"a": 1}))
print("setstate-call", t.keywords, t.__dict__, t("12"))

print("call-override", ft.partial(dict, a=1)(a=2, b=3))
print("weak-identity", ft.partial(int).keywords is not None)
print("alias", ft.partial[int])
