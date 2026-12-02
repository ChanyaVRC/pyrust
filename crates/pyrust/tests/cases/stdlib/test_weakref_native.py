# Parity fixture for the native `weakref` port (issue #3663): `ref`,
# `KeyedRef`, `proxy`, `WeakMethod`, `WeakSet`, `WeakValueDictionary`,
# `WeakKeyDictionary`, `finalize`, `_weakref` / `_weakrefset`, `__all__` and
# docstrings. Object addresses and set orders are never printed.
import collections.abc
import copy
import gc
import operator
import weakref
import _weakref
import _weakrefset


class Obj:
    def __init__(self, name):
        self.name = name

    def method(self, x):
        return f"{self.name}:{x}"

    @classmethod
    def cmethod(cls, x):
        return f"{cls.__name__}:{x}"

    def __repr__(self):
        return f"Obj({self.name!r})"


class EqObj:
    def __init__(self, key):
        self.key = key

    def __eq__(self, other):
        return isinstance(other, EqObj) and self.key == other.key

    def __hash__(self):
        return hash(self.key)


class Num:
    def __init__(self, v):
        self.v = v

    def __add__(self, o):
        return ("add", self.v, o)

    def __radd__(self, o):
        return ("radd", self.v, o)

    def __sub__(self, o):
        return ("sub", self.v, o)

    def __rsub__(self, o):
        return ("rsub", self.v, o)

    def __mul__(self, o):
        return ("mul", self.v, o)

    def __matmul__(self, o):
        return ("matmul", self.v, o)

    def __truediv__(self, o):
        return ("truediv", self.v, o)

    def __floordiv__(self, o):
        return ("floordiv", self.v, o)

    def __mod__(self, o):
        return ("mod", self.v, o)

    def __divmod__(self, o):
        return ("divmod", self.v, o)

    def __pow__(self, o, m=None):
        return ("pow", self.v, o, m)

    def __lshift__(self, o):
        return ("lshift", self.v, o)

    def __rshift__(self, o):
        return ("rshift", self.v, o)

    def __and__(self, o):
        return ("and", self.v, o)

    def __or__(self, o):
        return ("or", self.v, o)

    def __xor__(self, o):
        return ("xor", self.v, o)

    def __iadd__(self, o):
        self.v += o
        return self

    def __neg__(self):
        return ("neg", self.v)

    def __pos__(self):
        return ("pos", self.v)

    def __abs__(self):
        return ("abs", self.v)

    def __invert__(self):
        return ("invert", self.v)

    def __int__(self):
        return int(self.v)

    def __float__(self):
        return float(self.v)

    def __index__(self):
        return int(self.v)

    def __lt__(self, o):
        return self.v < o

    def __eq__(self, o):
        return isinstance(o, Num) and self.v == o.v

    __hash__ = None


class Seq(list):
    pass


def section(title):
    print(f"--- {title} ---")


def err(fn, *args, **kwargs):
    try:
        result = fn(*args, **kwargs)
    except Exception as exc:  # noqa: BLE001
        return f"{type(exc).__name__}: {exc}"
    return f"ok: {result!r}"


# ── module surface ─────────────────────────────────────────────────────────
section("module")
print(weakref.__all__)
print(repr(weakref.__doc__))
print(sorted(n for n in dir(weakref) if not n.startswith("__")))
print(weakref.ref is weakref.ReferenceType, weakref.ProxyTypes)
print(weakref._remove_dead_weakref is _weakref._remove_dead_weakref)
print(sorted(n for n in vars(_weakref) if not n.startswith("__")))
print(repr(_weakref.__doc__))
print(sorted(n for n in vars(_weakrefset) if not n.startswith("__")), _weakrefset.__all__)
print(_weakrefset.WeakSet is weakref.WeakSet, _weakrefset._IterationGuard is weakref._IterationGuard)
for cls in (
    weakref.ref,
    weakref.ProxyType,
    weakref.CallableProxyType,
    weakref.KeyedRef,
    weakref.WeakMethod,
    weakref.WeakSet,
    weakref.WeakValueDictionary,
    weakref.WeakKeyDictionary,
    weakref.finalize,
    weakref.finalize._Info,
    weakref._IterationGuard,
):
    print(cls.__module__, cls.__qualname__, cls.__name__, repr(cls.__doc__))
print([c.__name__ for c in weakref.WeakValueDictionary.__mro__])
print([c.__name__ for c in weakref.WeakKeyDictionary.__mro__])
print([c.__name__ for c in weakref.WeakMethod.__mro__], [c.__name__ for c in weakref.KeyedRef.__mro__])
print([c.__name__ for c in weakref.CallableProxyType.__mro__])
print(weakref.KeyedRef.__slots__, weakref.WeakMethod.__slots__)
print(weakref.finalize.__slots__, weakref.finalize._Info.__slots__)
print(repr(weakref.getweakrefcount.__doc__))
print(repr(weakref.getweakrefs.__doc__))
print(repr(weakref.proxy.__doc__))
print(repr(weakref._remove_dead_weakref.__doc__))
print(repr(weakref.WeakValueDictionary.valuerefs.__doc__))
print(repr(weakref.WeakValueDictionary.itervaluerefs.__doc__))
print(repr(weakref.WeakKeyDictionary.keyrefs.__doc__))
print(repr(weakref.finalize.__call__.__doc__))
print(repr(weakref.finalize.detach.__doc__))
print(repr(weakref.finalize.peek.__doc__))
print(repr(weakref.finalize.alive.__doc__), repr(weakref.finalize.atexit.__doc__))
print(weakref.WeakValueDictionary.__iter__ is weakref.WeakValueDictionary.keys)
print(weakref.WeakKeyDictionary.__copy__ is weakref.WeakKeyDictionary.copy)
print(weakref.WeakMethod.__hash__ is weakref.ref.__hash__)
print(weakref.WeakSet.__hash__, weakref.ProxyType.__hash__, weakref.CallableProxyType.__hash__)
print(hasattr(weakref.WeakKeyDictionary, "iterkeyrefs"), hasattr(weakref.WeakKeyDictionary, "clear"))
print(err(type, "P", (weakref.ProxyType,), {}))
print(err(weakref.ProxyType))
print(err(weakref.CallableProxyType))

# ── ref ────────────────────────────────────────────────────────────────────
section("ref")
a = Obj("a")
r = weakref.ref(a)
print(r() is a, r.__callback__, weakref.ref(a) is r, weakref.getweakrefcount(a))
print(repr(r).startswith("<weakref at "), "; to 'Obj' at " in repr(r))
print(repr(weakref.ref(Obj)).endswith(" (Obj)>"), repr(weakref.ref(Obj.method)).endswith(" (method)>"))
log = []
rc = weakref.ref(a, lambda wr: log.append(("cb", wr is rc, wr() is None)))
print(rc is not r, callable(rc.__callback__), weakref.getweakrefcount(a))
print(len(weakref.getweakrefs(a)), all(w() is a for w in weakref.getweakrefs(a)))
del a
gc.collect()
print(r(), rc(), log, rc.__callback__, weakref.getweakrefcount(r))
print(repr(r).startswith("<weakref at "), repr(r).endswith("; dead>"))
for value in (1, "text", [1], {1: 2}, (1,), None, 2.5, b"x", object()):
    print(err(weakref.ref, value))
print(err(weakref.ref))
print(err(weakref.ref, Obj("x"), None, 3))
print(err(weakref.ref, Obj("x"), callback=None))
print(err(r, 1))
print(err(r.__call__, x=1))
print(err(setattr, r, "x", 1))
print(err(weakref.ref, r))
print(r == 1, r.__eq__(1), r.__lt__(r), err(operator.lt, r, r))

# Hash and equality, alive and dead.
e1, e2, e3 = EqObj(1), EqObj(1), EqObj(2)
r1, r2, r3 = weakref.ref(e1), weakref.ref(e2), weakref.ref(e3)
print(r1 == r2, r1 != r2, r1 == r3, hash(r1) == hash(1), hash(r1) == hash(r2))
h = hash(r1)
del e1
gc.collect()
print(hash(r1) == h, r1 == r2, r1 != r2, r1 == r1, r1 != r1)
e4 = EqObj(4)
r4 = weakref.ref(e4)
del e4
gc.collect()
print(err(hash, r4))
print(err(hash, weakref.ref(EqObj.__init__)) == "ok: " + repr(hash(EqObj.__init__)))


class Unhashable:
    __hash__ = None


uh = Unhashable()
print(err(hash, weakref.ref(uh)))


# Subclassing ref.
class MyRef(weakref.ref):
    def __init__(self, ob, callback=None, **annotations):
        super().__init__(ob, callback)
        self.__dict__.update(annotations)


b = Obj("b")
mr = MyRef(b, None, tag="T", n=3)
print(type(mr).__name__, mr() is b, mr.tag, mr.n, mr is not weakref.ref(b), isinstance(mr, weakref.ref))
print(sorted(vars(mr).items()), weakref.getweakrefcount(b))
mr.extra = 1
del b
gc.collect()
print(mr(), mr.tag, mr.extra)


class SlotRef(weakref.ref):
    __slots__ = ("label",)


c = Obj("c")
sr = SlotRef(c)
sr.label = "L"
print(sr.label, err(setattr, sr, "other", 1).split(":")[0])
print(weakref.ref[int], weakref.ref.__class_getitem__(str))

# KeyedRef.
k_obj = Obj("k")
key_log = []
kr = weakref.KeyedRef(k_obj, lambda wr: key_log.append(wr.key), "the-key")
print(kr.key, kr() is k_obj, kr.__callback__ is not None, isinstance(kr, weakref.ref))
kr.key = "changed"
print(kr.key, err(setattr, kr, "other", 1), err(weakref.ref, kr))
print(err(weakref.KeyedRef, k_obj, None))
print(err(weakref.KeyedRef, k_obj, None, "k", "extra"))
del k_obj
gc.collect()
print(key_log, kr())

# ── proxy ──────────────────────────────────────────────────────────────────
section("proxy")
o = Obj("p")
p = weakref.proxy(o)
print(type(p) is weakref.ProxyType, weakref.proxy(o) is p, p.name, p.method(1))
print(p.__class__, isinstance(p, Obj), isinstance(p, weakref.ProxyType), repr(p.__repr__()))
print(repr(p).startswith("<weakproxy at "), " to Obj at " in repr(p), str(p))
p.name = "renamed"
print(o.name, err(getattr, p, "missing").split(":")[0])
del p.name
print(hasattr(o, "name"), err(hash, p))
o.name = "p"
print(weakref.getweakrefcount(o), len(weakref.getweakrefs(o)))
cb_log = []
pc = weakref.proxy(o, lambda prx: cb_log.append(type(prx).__name__))
print(pc is not p, weakref.getweakrefcount(o))
print(err(weakref.proxy))
print(err(weakref.proxy, o, None, 1))
print(err(weakref.proxy, o, callback=None))
print(err(weakref.proxy, 1))

n = Num(7)
pn = weakref.proxy(n)
print(pn + 1, 1 + pn, pn - 2, 2 - pn, pn * 3, pn @ 4, pn / 5, pn // 6, pn % 7)
print(divmod(pn, 8), pn ** 2, pow(pn, 2, 9), pn << 1, pn >> 1, pn & 1, pn | 1, pn ^ 1)
print(-pn, +pn, abs(pn), ~pn, int(pn), float(pn), operator.index(pn), [10, 20, 30, 40, 50, 60, 70, 80][pn])
print(pn < 10, pn == Num(7), pn != Num(7), pn == pn, bool(pn))
pn2 = pn
pn2 += 3
print(type(pn2).__name__, n.v, pn2 is n)

seq = Seq([3, 1, 2])
ps = weakref.proxy(seq)
print(len(ps), ps[0], 3 in ps, sorted(ps), list(reversed(ps)), bool(ps))
ps[0] = 9
del ps[1]
print(seq, ps + [5], [0] + ps, ps * 2, ps == [9, 2], ps != [9, 2], ps < [10])
ps2 = ps
ps2 += [7]
print(type(ps2).__name__, seq, ps2 is seq)
print(err(next, ps))
gen_holder = (x for x in [4, 5])
pg = weakref.proxy(gen_holder)
print(next(pg), list(pg))


class Caller:
    def __call__(self, *args, **kwargs):
        return ("called", args, sorted(kwargs.items()))


caller = Caller()
pcall = weakref.proxy(caller)
print(type(pcall) is weakref.CallableProxyType, pcall(1, 2, k=3))
print(callable(pcall), callable(p))
fn_proxy = weakref.proxy(Obj.method)
print(type(fn_proxy).__name__, fn_proxy(Obj("f"), 2))

del o
gc.collect()
print(cb_log)
print(repr(p).startswith("<weakproxy at "), " to NoneType at " in repr(p))
for op in (
    lambda: p.name,
    lambda: len(p),
    lambda: str(p),
    lambda: p + 1,
    lambda: 1 + p,
    lambda: p == 1,
    lambda: bool(p),
    lambda: setattr(p, "x", 1),
):
    print(err(op))
del caller
gc.collect()
print(err(pcall))

# ── WeakMethod ─────────────────────────────────────────────────────────────
section("WeakMethod")
m_obj = Obj("m")
wm_log = []
wm = weakref.WeakMethod(m_obj.method, lambda w: wm_log.append(w is wm))
print(wm()(5), wm() == m_obj.method, isinstance(wm, weakref.ref), type(wm).__name__)
print(wm._alive, wm._meth_type, type(wm._func_ref).__name__, wm._func_ref() is Obj.method)
print(weakref.getweakrefcount(wm), weakref.getweakrefcount(m_obj))
wm2 = weakref.WeakMethod(m_obj.method)
wm_other = weakref.WeakMethod(Obj("o").method)
print(wm == wm2, wm != wm2, hash(wm) == hash(wm2), wm == wm_other, wm == m_obj.method)
wm3 = weakref.WeakMethod(Obj.cmethod)
print(wm3()(1), wm3._meth_type)
print(err(weakref.WeakMethod, lambda: None))
print(err(weakref.WeakMethod))
print(err(weakref.WeakMethod, m_obj.method, callback=print))
print(err(weakref.WeakMethod, m_obj.method, None, None))
del m_obj
gc.collect()
print(wm(), wm_log, wm._alive, wm == wm2, wm == wm, wm != wm2, hash(wm) == hash(wm2))


def spare(self):
    return "spare"


class Holder:
    pass


Holder.spare = spare
holder = Holder()
func_log = []
wmf = weakref.WeakMethod(holder.spare, lambda w: func_log.append("func-died"))
del Holder.spare, spare
gc.collect()
print(wmf(), func_log, wmf._alive)
del holder
gc.collect()
print(func_log)

# ── WeakSet ────────────────────────────────────────────────────────────────
section("WeakSet")


def names(objs):
    return sorted(x.name for x in objs)


pool = {name: Obj(name) for name in "abcdef"}
A = weakref.WeakSet([pool["a"], pool["b"], pool["c"]])
B = weakref.WeakSet([pool["b"], pool["c"], pool["d"]])
print(len(A), pool["a"] in A, pool["d"] in A, 1 in A, "x" in A, [] in A)
print(names(A | B), names(A & B), names(A - B), names(A ^ B))
print(names(A.union([pool["e"]])), names(A.intersection([pool["a"], pool["e"]])))
print(names(A.difference([pool["a"]])), names(A.symmetric_difference([pool["a"], pool["f"]])))
print(A.issubset(A | B), A <= B, A < (A | B), A >= A, A > A, B.issuperset([pool["d"]]))
print(A.isdisjoint([pool["e"]]), A.isdisjoint(B), A == weakref.WeakSet([pool["a"], pool["b"], pool["c"]]))
print(A == {pool["a"], pool["b"], pool["c"]}, A != B, A.__eq__(set()))
C = A.copy()
C.add(pool["f"])
C.discard(pool["a"])
C.discard(pool["e"])
print(names(C), type(C) is weakref.WeakSet, names(A))
C.remove(pool["b"])
print(names(C), err(C.remove, pool["b"]).split(":")[0], err(C.remove, 1), err(C.discard, 1))
C |= [pool["a"]]
C &= [pool["a"], pool["c"], pool["f"]]
C -= [pool["c"]]
C ^= [pool["d"], pool["f"]]
print(names(C))
C.update([pool["e"]])
C.intersection_update([pool["a"], pool["d"], pool["e"]])
C.difference_update([pool["a"]])
C.symmetric_difference_update([pool["b"], pool["d"]])
print(names(C))
C -= C
print(len(C), C.difference_update(C), err(C.pop))
D = weakref.WeakSet([pool["a"]])
D ^= D
print(len(D))
D.update([pool["a"], pool["b"]])
popped = D.pop()
print(popped.name in "ab", len(D))
D.clear()
print(len(D), repr(D), repr(weakref.WeakSet([pool["a"]])).startswith("{<weakref at "))
print(weakref.WeakSet[int], isinstance(A, collections.abc.MutableSet), issubclass(weakref.WeakSet, collections.abc.Set))
red = A.__reduce__()
print(red[0] is weakref.WeakSet, names(red[1][0]), sorted(red[2]))
print(sorted(vars(A)), type(A.data).__name__, type(A._iterating).__name__)
print(type(iter(A)).__name__, err(hash, A))

# Death removes members; iteration defers removals to `_pending_removals`.
items = [Obj(f"i{i}") for i in range(5)]
ws = weakref.WeakSet(items)
it = iter(ws)
first = next(it)
print(len(ws._iterating), len(ws._pending_removals))
items.clear()
gc.collect()
print(len(ws), len(ws.data), len(ws._pending_removals))
print([x.name for x in it], len(ws._iterating), len(ws.data), len(ws._pending_removals))
print(first.name.startswith("i"), len(ws))
del first
gc.collect()
print(len(ws), list(ws))

# A generator dropped mid-iteration releases its guard.
items = [Obj(f"j{i}") for i in range(3)]
ws2 = weakref.WeakSet(items)
it2 = iter(ws2)
next(it2)
print(len(ws2._iterating))
del it2
gc.collect()
print(len(ws2._iterating))
items.pop()
gc.collect()
print(len(ws2), len(ws2.data), len(ws2._pending_removals))
it3 = iter(ws2)
print(len(ws2._iterating))
it3.close()
it4 = iter(ws2)
next(it4)
it4.close()
print(len(ws2._iterating), list(it4), err(next, it4))

# An explicit `_IterationGuard`.
items = [Obj("g1"), Obj("g2")]
ws3 = weakref.WeakSet(items)
with weakref._IterationGuard(ws3) as guard:
    print(type(guard).__name__, guard in ws3._iterating, guard.weakcontainer() is ws3)
    items.pop()
    gc.collect()
    print(len(ws3._pending_removals), len(ws3.data), len(ws3))
print(len(ws3._pending_removals), len(ws3.data), len(ws3._iterating))


# Subclasses dispatch through `self`.
class LoggingWeakSet(weakref.WeakSet):
    added = []

    def add(self, item):
        LoggingWeakSet.added.append(item.name)
        super().add(item)


lws = LoggingWeakSet([pool["a"], pool["b"]])
lws2 = lws.copy()
print(type(lws2).__name__, names(lws2), sorted(LoggingWeakSet.added), type(lws | A).__name__)

# ── WeakValueDictionary ────────────────────────────────────────────────────
section("WeakValueDictionary")
vals = {k: Obj(k) for k in "abcd"}
wvd = weakref.WeakValueDictionary({"a": vals["a"]}, b=vals["b"])
wvd["c"] = vals["c"]
print(len(wvd), wvd["a"] is vals["a"], "b" in wvd, "z" in wvd, wvd.get("z"), wvd.get("z", 0))
print(sorted(wvd), sorted(wvd.keys()), names(wvd.values()), sorted((k, v.name) for k, v in wvd.items()))
print(sorted(r.key for r in wvd.valuerefs()), all(type(r) is weakref.KeyedRef for r in wvd.itervaluerefs()))
print(type(wvd.keys()).__name__, type(wvd.itervaluerefs()).__name__, repr(wvd).startswith("<WeakValueDictionary at "))
print(err(wvd.__getitem__, "z"), err(operator.setitem, wvd, "n", 1))
print(wvd.setdefault("a", vals["d"]) is vals["a"], wvd.setdefault("d", vals["d"]) is vals["d"], len(wvd))
print(wvd.pop("d") is vals["d"], wvd.pop("d", "dflt"), err(wvd.pop, "d"), err(wvd.pop))
del wvd["c"]
print(sorted(wvd), err(operator.delitem, wvd, "c"))
k, v = wvd.popitem()
print(k in "ab", v is vals[k], len(wvd))
wvd.update([("c", vals["c"])], d=vals["d"])
wvd.update({"a": vals["a"]})
wvd.update()
print(sorted(wvd))
merged = wvd | {"b": vals["b"]}
print(type(merged).__name__, sorted(merged), merged is not wvd)
rmerged = {"x": vals["a"]} | wvd
print(type(rmerged).__name__, sorted(rmerged))
wvd |= {"b": vals["b"]}
print(sorted(wvd), wvd.__or__(1), wvd.__ror__(1))
cp = wvd.copy()
cp2 = copy.copy(wvd)
dc = copy.deepcopy(wvd)
print(type(cp).__name__, sorted(cp), sorted(cp2), sorted(dc), dc["a"] is vals["a"])
print(wvd == {k: vals[k] for k in wvd}, wvd != {}, isinstance(wvd, collections.abc.MutableMapping))
print(weakref.WeakValueDictionary[str, object])
print(sorted(vars(wvd)), weakref.getweakrefcount(wvd))

# Automatic removal on death, and while iterating.
del vals["c"]
gc.collect()
print(sorted(wvd), len(wvd), "c" in wvd, wvd.get("c", "gone"))
keys_it = wvd.keys()
first_key = next(keys_it)
print(len(wvd._iterating))
for name in [k for k in list(vals) if k != first_key]:
    del vals[name]
gc.collect()
print(len(wvd._pending_removals) > 0, len(wvd._iterating))
print(sorted(keys_it), len(wvd._iterating), len(wvd._pending_removals), sorted(wvd))

# A key re-assigned after its value died keeps the new value.
fresh = {k: Obj(k) for k in "xy"}
wvd2 = weakref.WeakValueDictionary(fresh)
gen = wvd2.items()
next(gen)
old = fresh.pop("x")
del old
gc.collect()
replacement = Obj("x2")
wvd2["x"] = replacement
print(len(wvd2._pending_removals), sorted((k, v.name) for k, v in wvd2.items()))
del gen
gc.collect()
print(sorted((k, v.name) for k, v in wvd2.items()), len(wvd2))

# `_remove_dead_weakref`.
d = {"live": weakref.ref(Obj), "dead": r}
weakref._remove_dead_weakref(d, "live")
weakref._remove_dead_weakref(d, "dead")
weakref._remove_dead_weakref(d, "missing")
print(sorted(d), err(weakref._remove_dead_weakref, [], 1), err(weakref._remove_dead_weakref, {1: 2}, 1))

# ── WeakKeyDictionary ──────────────────────────────────────────────────────
section("WeakKeyDictionary")
ks = {k: Obj(k) for k in "abcd"}
wkd = weakref.WeakKeyDictionary({ks["a"]: 1})
wkd[ks["b"]] = 2
wkd.update([(ks["c"], 3)])
print(len(wkd), wkd[ks["a"]], ks["b"] in wkd, ks["d"] in wkd, 1 in wkd, wkd.get(ks["d"]), wkd.get(ks["d"], 0))
print(names(wkd), names(wkd.keys()), sorted(wkd.values()), sorted((k.name, v) for k, v in wkd.items()))
print(sorted(r().name for r in wkd.keyrefs()), all(type(r) is weakref.ref for r in wkd.keyrefs()))
print(type(wkd.items()).__name__, repr(wkd).startswith("<WeakKeyDictionary at "))
print(err(wkd.__getitem__, ks["d"]).split(":")[0], err(wkd.get, 1), err(operator.setitem, wkd, 1, 1))
print(err(wkd.update, x=1))
print(wkd.setdefault(ks["a"], 9), wkd.setdefault(ks["d"], 4), len(wkd))
print(wkd.pop(ks["d"]), wkd.pop(ks["d"], "dflt"), err(wkd.pop, ks["d"]).split(":")[0])
del wkd[ks["c"]]
print(names(wkd), err(operator.delitem, wkd, ks["c"]).split(":")[0])
k, v = wkd.popitem()
print(k.name in "ab", v in (1, 2), len(wkd))
wkd.update({ks["c"]: 3})
wkd[ks["a"]] = 1
merged = wkd | {ks["d"]: 4}
rmerged = {ks["b"]: 20} | wkd
print(type(merged).__name__, names(merged), type(rmerged).__name__, names(rmerged))
wkd |= {ks["b"]: 2}
print(sorted((k.name, v) for k, v in wkd.items()))
cp = wkd.copy()
dc = copy.deepcopy(weakref.WeakKeyDictionary({ks["a"]: [1, 2]}))
print(type(cp).__name__, names(cp), names(copy.copy(wkd)), dc[ks["a"]])
print(weakref.WeakKeyDictionary[object, int], isinstance(wkd, collections.abc.MutableMapping))
print(sorted(vars(wkd)), wkd._dirty_len)
eq_a, eq_b = EqObj("k"), EqObj("k")
wkd_eq = weakref.WeakKeyDictionary()
wkd_eq[eq_a] = "first"
print(wkd_eq[eq_b], eq_b in wkd_eq, len(wkd_eq))
wkd_eq[eq_b] = "second"
print(len(wkd_eq), wkd_eq[eq_a])

# Removal on key death, and while iterating.
del ks["c"]
gc.collect()
print(names(wkd), len(wkd))
items_it = wkd.items()
first_item = next(items_it)
for name in [k for k in list(ks) if k != first_item[0].name]:
    del ks[name]
gc.collect()
print(len(wkd._pending_removals) > 0, len(wkd))
print([(k.name, v) for k, v in items_it], len(wkd._iterating), len(wkd._pending_removals), len(wkd))
del first_item
gc.collect()
print(len(wkd), list(wkd.keys()))
wkd.clear()
print(len(wkd))

# `_dirty_len` / `_scrub_removals`.
objs = [Obj("s1"), Obj("s2")]
wkd3 = weakref.WeakKeyDictionary({o: i for i, o in enumerate(objs)})
with weakref._IterationGuard(wkd3):
    victim = objs.pop()
    del wkd3[victim]
    del victim
    gc.collect()
    print(wkd3._dirty_len, len(wkd3._pending_removals), len(wkd3), wkd3._dirty_len)
print(len(wkd3), len(wkd3.data))

# ── finalize ───────────────────────────────────────────────────────────────
section("finalize")
fin_log = []


def record(*args, **kwargs):
    fin_log.append((args, sorted(kwargs.items())))
    return ("result", args)


target = Obj("t")
f1 = weakref.finalize(target, record, "auto", key=1)
print(f1.alive, f1.atexit, weakref.finalize._registered_with_atexit, weakref.finalize._dirty)
print(f1.peek()[0] is target, f1.peek()[1] is record, f1.peek()[2:], weakref.getweakrefcount(target))
print(repr(f1).startswith("<finalize object at "), "; for 'Obj' at " in repr(f1))
info = weakref.finalize._registry[f1]
print(type(info).__name__, info.func is record, info.args, info.kwargs, info.atexit, isinstance(info.index, int))
print(isinstance(info.weakref, weakref.ref), info.weakref() is target, info.weakref.__callback__ is f1)
print(err(setattr, f1, "x", 1), err(weakref.ref, f1))
print(err(weakref.finalize, 1, record))
print(err(weakref.finalize, target))
del target
gc.collect()
print(fin_log, f1.alive, f1.atexit, f1.peek(), f1.detach(), f1(), repr(f1).endswith("; dead>"))

target2 = Obj("t2")
f2 = weakref.finalize(target2, record, "manual")
print(f2(), f2(), f2.alive)
del target2
gc.collect()
print(len(fin_log))

target3 = Obj("t3")
f3 = weakref.finalize(target3, record, "detached")
f3.atexit = 0
print(f3.atexit, weakref.finalize._registry[f3].atexit)
det = f3.detach()
print(det[0] is target3, det[1] is record, det[2:], f3.alive, f3.detach(), f3.atexit)
f3.atexit = True
print(f3.atexit)
del target3, det
gc.collect()
print(len(fin_log))

target4 = Obj("t4")
weakref.finalize(target4, record, "anonymous")
del target4
gc.collect()
print(fin_log[-1])

idx = [weakref.finalize._registry[f].index for f in list(weakref.finalize._registry)]
print(idx == sorted(idx))
print(err(weakref.finalize._Info().__getattribute__, "func"))

# Finalizers still alive at exit run newest first; `atexit = False` ones do
# not run; `_exitfunc` was registered once.
keep = [Obj(f"exit{i}") for i in range(3)]
exit_finalizers = [weakref.finalize(o, print, "at exit:", o.name) for o in keep]
skipped = Obj("skipped")
fs = weakref.finalize(skipped, print, "must not run")
fs.atexit = False
selected = weakref.finalize._select_for_exit()
print([f.peek()[0].name for f in selected if f.peek()][-3:])
print("main done")
