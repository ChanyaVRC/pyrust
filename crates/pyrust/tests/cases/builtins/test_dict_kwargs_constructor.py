"""dict(**kwargs) keyword construction (#3636): the CallKw fast path for the
canonical builtin ``dict`` must match CPython, and every non-canonical callee
(subclass, shadowed name) must keep the general construction path."""


def show(label, value):
    print(label, value, type(value).__name__)


# --- pure keyword construction -------------------------------------------
show("kw2", dict(a=1, b=2))
show("kw4", dict(a=1, b=2, c=3, d=4))
show("kw-order", dict(z=1, a=2, m=3))
show("kw-mixed-values", dict(a=None, b=[1], c=(2,), d={"x": 1}, e="s"))
show("kw-keyword-like", dict(**{"a": 1}, b=2))
show("kw-class-name", dict(__class__=1, self=2, cls=3))
show("kw-nine", dict(a=1, b=2, c=3, d=4, e=5, f=6, g=7, h=8, i=9))

# --- fresh-dict independence --------------------------------------------
shared = [1]


def make(i):
    return dict(a=i, b=shared)


d1 = make(1)
d2 = make(2)
d1["a"] = 100
d1["extra"] = 0
print("indep", d1, d2, d1 is d2, d1["b"] is d2["b"])
for i in range(5):
    x = dict(a=i, b=i)
    y = dict(a=i, b=i)
    x["c"] = 1
    assert y == {"a": i, "b": i}, y
    assert x is not y
print("loop-indep ok")

# --- one positional + keywords ------------------------------------------
existing = {"a": 1, "z": 26}
merged = dict(existing, a=9)
show("pos-dict", merged)
print("pos-dict-source-untouched", existing)
merged["new"] = 1
print("pos-dict-independent", existing, merged)
show("pos-dict-add", dict(existing, b=2, c=3))
show("pos-empty-dict", dict({}, a=1))
show("pos-int-keys", dict({1: "x", 2: "y"}, a=1))
show("pos-iter", dict([("a", 1)], b=2))
show("pos-iter-override", dict([("a", 1), ("b", 2)], a=3))
show("pos-tuple-iter", dict((("k", 1),), v=2))
show("pos-generator", dict(((c, ord(c)) for c in "ab"), z=0))
show("pos-mapping-proxy", dict(type("T", (), {"q": 1}).__dict__.copy(), r=2).get("r"))

from collections import OrderedDict, defaultdict, Counter, UserDict

show("pos-ordereddict", dict(OrderedDict([("o", 1)]), a=2))
show("pos-defaultdict", dict(defaultdict(int, {"d": 1}), a=2))
show("pos-counter", dict(Counter("aab"), z=1))
show("pos-userdict", dict(UserDict({"u": 1}), a=2))


class Seq:
    def __iter__(self):
        yield ("s", 1)


show("pos-custom-iter", dict(Seq(), t=2))

# --- argument errors ------------------------------------------------------
for label, thunk in (
    ("two-pos", lambda: dict({}, {}, a=1)),
    ("int-pos", lambda: dict(5, a=1)),
    ("bad-element", lambda: dict([1], a=1)),
    ("bad-length", lambda: dict([("a", 1, 2)], b=1)),
    ("none-pos", lambda: dict(None, a=1)),
):
    try:
        thunk()
    except Exception as e:
        print("err", label, type(e).__name__)
    else:
        print("err", label, "no error")

# --- subclasses keep their own construction ------------------------------
class D(dict):
    pass


class DInit(dict):
    def __init__(self, *a, **kw):
        print("DInit.__init__", a, sorted(kw))
        super().__init__(*a, **kw)


d = D(a=1, b=2)
print("sub", d, type(d).__name__, isinstance(d, dict))
d = D({"x": 1}, a=2)
print("sub-pos", d, type(d).__name__)
d = DInit(a=1)
print("sub-init", d, type(d).__name__)
d = DInit({"x": 1}, a=1)
print("sub-init-pos", d, type(d).__name__)

# --- shadowed dict ---------------------------------------------------------
_real_dict = dict


def fake_dict(*args, **kwargs):
    return ("fake", args, tuple(sorted(kwargs.items())))


def call_global():
    return dict(a=1, b=2)


print("before-shadow", call_global())
dict = fake_dict
print("shadowed-global", call_global())
print("shadowed-local-pos", dict({"q": 1}, a=1))
del dict
print("restored", call_global())


def shadow_local():
    dict = lambda **kw: ("local", sorted(kw))
    return dict(a=1)


print("shadow-local", shadow_local())

import builtins

orig = builtins.dict
builtins.dict = fake_dict
try:
    print("builtins-patched", call_global())
finally:
    builtins.dict = orig
print("builtins-restored", call_global())

# --- aliases and indirection still see the builtin ----------------------
alias = _real_dict
show("alias", alias(a=1, b=2))
show("alias-pos", alias({"a": 1}, b=2))
show("type-call", type({})(a=1))
show("type-of-call", type(dict(a=1))(b=2))


# --- values keep identity and refcount semantics ----------------------------
class Marker:
    pass


m = Marker()
r = dict(a=m, b=m)
print("identity", r["a"] is m, r["b"] is m)

# --- keyword names are real str keys ---------------------------------------
r = dict(a=1)
(k,) = r
print("key-type", type(k).__name__, k == "a", hash(k) == hash("a"), "a" in r, r["a"])

# --- result is a usable, mutable dict --------------------------------------
r = dict(a=1, b=2)
r["c"] = 3
del r["a"]
r.update(d=4)
print("mutate", r, len(r), list(r), r.pop("b"), r)
print("eq-literal", dict(a=1, b=2) == {"a": 1, "b": 2}, dict(a=1) is not dict(a=1))
