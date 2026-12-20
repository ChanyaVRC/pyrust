# Parity fixture (T17, #4259): weakref.finalize (alive/peek/detach/call-once/
# order/atexit flag/argument forwarding/unraisable routing) and the
# WeakValueDictionary / WeakKeyDictionary / WeakSet lifecycle after explicit
# gc.collect().
#
# Everything is deterministic: explicit gc.collect(), sorted/boolean/length
# output, and no addresses.  The tail of the file registers exit-time
# finalizers whose output is produced after the last statement.
import atexit
import gc
import sys
import weakref

gc.disable()


class Thing:
    def __init__(self, name):
        self.name = name

    def __repr__(self):
        return "Thing(%s)" % self.name

    def __lt__(self, other):
        return self.name < other.name


class Hashable(Thing):
    def __hash__(self):
        return hash(self.name)

    def __eq__(self, other):
        return isinstance(other, Hashable) and self.name == other.name


def section(title):
    print("== " + title + " ==")


log = []


def record(*args, **kwargs):
    log.append((args, sorted(kwargs.items())))
    return ("record-result", len(log))


# 1. basic finalize lifecycle
section("finalize: alive / call / call-once")
obj = Thing("f1")
fin = weakref.finalize(obj, record, "a", 2, key="v")
print("alive:", fin.alive, "atexit:", fin.atexit)
print("call result:", fin())
print("log after call:", log)
print("alive after call:", fin.alive)
print("second call result:", fin())
print("log unchanged:", len(log))
print("peek after call:", fin.peek(), "detach after call:", fin.detach())

# 3. peek
section("finalize: peek")
obj = Thing("f3")
fin = weakref.finalize(obj, record, 1, 2, x=3)
peeked = fin.peek()
print("peek len:", len(peeked))
print("peek obj is obj:", peeked[0] is obj)
print("peek func is record:", peeked[1] is record)
print("peek args/kwargs:", peeked[2], peeked[3])
print("peek does not detach:", fin.alive)
del peeked
del obj
print("peek after death:", fin.peek(), fin.alive)

# 4. detach
section("finalize: detach")
del log[:]
obj = Thing("f4")
fin = weakref.finalize(obj, record, "never")
detached = fin.detach()
print("detach tuple:", detached[0] is obj, detached[1] is record, detached[2], detached[3])
print("alive after detach:", fin.alive)
print("second detach:", fin.detach())
del detached
del obj
print("log after referent death:", log)
print("call after detach:", fin(), log)

# 5. argument forwarding
section("finalize: arguments and kwargs forwarding")
del log[:]
obj = Thing("f5")
fin = weakref.finalize(obj, record, "p1", [1, 2], {"k": "v"}, z=1, a=2, func="kw-func")
print("result:", fin())
print("log:", log)
try:
    weakref.finalize(object(), record)
except TypeError as e:
    print("non-weakrefable:", type(e).__name__)

# 6. atexit flag
section("finalize: atexit flag")
obj = Thing("f6")
fin = weakref.finalize(obj, record, "x")
print("default:", fin.atexit)
fin.atexit = False
print("after False:", fin.atexit)
fin.atexit = True
print("after True:", fin.atexit)
fin.atexit = 0
print("coerced to bool:", fin.atexit)
fin.atexit = True
del obj

# 7. LIFO order for several finalizers on one object
section("finalize: callback order for one referent")
order = []
obj = Thing("f7")
fins = [weakref.finalize(obj, order.append, i) for i in range(5)]
del obj
print("refcount death order:", order)

order = []
a = Thing("f7-cycle")
a.self = a
fins = [weakref.finalize(a, order.append, i) for i in range(5)]
del a
print("alive before collect:", all(f.alive for f in fins), "order:", order)
gc.collect()
print("after collect order:", order, "alive:", [f.alive for f in fins])

# 9. unraisable routing
section("finalize: exception routed to sys.unraisablehook")
reports = []
old_hook = sys.unraisablehook


def hook(unraisable):
    reports.append(
        (
            type(unraisable.exc_value).__name__,
            str(unraisable.exc_value),
            type(unraisable.object).__name__,
            unraisable.exc_traceback is not None,
            unraisable.err_msg,
        )
    )


def boom(msg):
    raise ValueError(msg)


sys.unraisablehook = hook
try:
    obj = Thing("f9")
    weakref.finalize(obj, boom, "from-referent-death")
    survivor = []
    weakref.finalize(obj, survivor.append, "survivor-ran")
    del obj
    print("survivor ran:", survivor)

    obj = Thing("f9b")
    fin = weakref.finalize(obj, boom, "from-explicit-call")
    try:
        fin()
    except ValueError as e:
        print("explicit call raises:", e)
    print("alive after raising call:", fin.alive)
    del obj
finally:
    sys.unraisablehook = old_hook
for r in reports:
    print("report:", r)
print("report count:", len(reports))

# 11. WeakValueDictionary basics
section("WeakValueDictionary: lifecycle")
wvd = weakref.WeakValueDictionary()
v1, v2, v3 = Thing("v1"), Thing("v2"), Thing("v3")
wvd["a"] = v1
wvd["b"] = v2
wvd["c"] = v3
print("len:", len(wvd), "keys:", sorted(wvd.keys()))
print("lookup:", wvd["a"] is v1, wvd.get("zz"), "b" in wvd, "zz" in wvd)
print("items:", sorted((k, v.name) for k, v in wvd.items()))
print("values:", sorted(v.name for v in wvd.values()))
del v1
print("after del v1 (refcount):", sorted(wvd.keys()))
cyc = Thing("vcyc")
cyc.me = cyc
wvd["cyc"] = cyc
del cyc
print("cycle member alive before collect:", "cyc" in wvd)
gc.collect()
print("cycle member gone after collect:", "cyc" not in wvd, sorted(wvd.keys()))
try:
    wvd["a"]
except KeyError as e:
    print("KeyError:", e)
print("len after:", len(wvd))

# 12. WeakValueDictionary methods
section("WeakValueDictionary: methods")
refs = weakref.WeakValueDictionary()
x, y, z = Thing("x"), Thing("y"), Thing("z")
refs.update({"x": x, "y": y})
refs.update(z=z)
print("update:", sorted(refs))
print("setdefault existing:", refs.setdefault("x", y) is x)
w = Thing("w")
print("setdefault new:", refs.setdefault("w", w) is w, sorted(refs))
print("pop:", refs.pop("w") is w, refs.pop("w", "dflt"))
try:
    refs.pop("w")
except KeyError as e:
    print("pop missing:", type(e).__name__)
print("valuerefs:", sorted(r().name for r in refs.valuerefs()))
print("itervaluerefs:", sorted(r().name for r in refs.itervaluerefs()))
print("valuerefs are weakref.ref:", all(isinstance(r, weakref.ref) for r in refs.valuerefs()))
k, val = refs.popitem()
print("popitem returns pair of live value:", k in ("x", "y", "z"), isinstance(val, Thing), len(refs))
refs[k] = val
copy = refs.copy()
print("copy equal keys:", sorted(copy) == sorted(refs), copy is not refs)
merged = refs | {"extra": w}
print("or operator:", sorted(merged), type(merged).__name__)
refs |= {"w2": w}
print("ior operator:", sorted(refs))
rev = {"left": x} | refs
print("ror operator:", sorted(rev), type(rev).__name__)
del copy, merged, rev
del w
print("after del w:", sorted(refs))
try:
    refs["bad"] = 3
except TypeError as e:
    print("non-weakrefable value:", type(e).__name__)
refs.clear()
print("cleared:", len(refs))

# 14. WeakKeyDictionary basics
section("WeakKeyDictionary: lifecycle")
wkd = weakref.WeakKeyDictionary()
k1, k2, k3 = Hashable("k1"), Hashable("k2"), Hashable("k3")
wkd[k1] = 1
wkd[k2] = 2
wkd[k3] = 3
print("len:", len(wkd), "lookup:", wkd[k1], wkd.get(k2), k3 in wkd)
print("equal key lookup:", wkd[Hashable("k1")], Hashable("zz") in wkd)
print("items:", sorted((k.name, v) for k, v in wkd.items()))
print("keyrefs:", sorted(r().name for r in wkd.keyrefs()))
print("keyrefs are weakref.ref:", all(isinstance(r, weakref.ref) for r in wkd.keyrefs()))
del k1
print("after del k1:", sorted(k.name for k in wkd))
cyc = Hashable("kcyc")
cyc.me = cyc
wkd[cyc] = "cyc"
del cyc
print("cycle key still present before collect:", len(wkd))
gc.collect()
print("cycle key gone after collect:", len(wkd), sorted(k.name for k in wkd))

# 15. WeakKeyDictionary methods
section("WeakKeyDictionary: methods")
d = weakref.WeakKeyDictionary()
a, b, c = Hashable("a"), Hashable("b"), Hashable("c")
d.update({a: 1, b: 2})
d.update([(c, 3)])
print("update:", sorted((k.name, v) for k, v in d.items()))
print("setdefault existing:", d.setdefault(a, 99), "new:", d.setdefault(Hashable("new-ephemeral"), 7))
print("len after ephemeral setdefault key:", len(d))
print("pop:", d.pop(a), d.pop(a, "gone"), len(d))
try:
    d.pop(a)
except KeyError as e:
    print("pop missing:", type(e).__name__)
pk, pv = d.popitem()
print("popitem:", pk.name in ("b", "c"), pv in (2, 3), len(d))
d[pk] = pv
other = d | {a: 100}
print("or operator:", sorted((k.name, v) for k, v in other.items()), type(other).__name__)
d |= {a: 5}
print("ior operator:", sorted((k.name, v) for k, v in d.items()))
cp = d.copy()
print("copy:", sorted(k.name for k in cp), cp is not d)
del other, cp
del a
print("after del a:", sorted(k.name for k in d))
try:
    d[3] = 1
except TypeError as e:
    print("non-weakrefable key:", type(e).__name__)
d.clear()
print("cleared:", len(d))

# 18. WeakSet operations
section("WeakSet: set operations")
p, q, r = Hashable("p"), Hashable("q"), Hashable("r")
left = weakref.WeakSet([p, q])
right = weakref.WeakSet([q, r])


def names(ws_):
    return sorted(m.name for m in ws_)


print("union |:", names(left | right), type(left | right).__name__)
print("intersection &:", names(left & right))
print("difference -:", names(left - right))
print("symmetric ^:", names(left ^ right))
print("method forms:", names(left.union(right)), names(left.intersection(right)), names(left.difference(right)), names(left.symmetric_difference(right)))
print("comparisons:", left <= left, left < right, left == weakref.WeakSet([q, p]), weakref.WeakSet([q]) < left)
print("isdisjoint:", left.isdisjoint(right), left.isdisjoint(weakref.WeakSet([r])))
print("issubset/issuperset:", weakref.WeakSet([q]).issubset(left), left.issuperset([p]))
left |= right
print("ior:", names(left))
left &= weakref.WeakSet([p, q])
print("iand:", names(left))
left -= weakref.WeakSet([p])
print("isub:", names(left))
left ^= weakref.WeakSet([q, r])
print("ixor:", names(left))
left.update([p])
print("update:", names(left))
cp = left.copy()
print("copy:", names(cp), cp is not left)
left.discard(p)
left.discard(Hashable("absent"))
print("discard:", names(left))
left.remove(r)
try:
    left.remove(r)
except KeyError as e:
    print("remove missing: KeyError")
print("after remove:", names(left))
left.update([p, q])
popped = left.pop()
print("pop:", popped.name in ("p", "q"), len(left))
left.pop()
try:
    left.pop()
except KeyError:
    print("pop empty: KeyError")
del popped
left.add(p)
left.clear()
print("clear:", len(left))
del cp
del q
print("after del q (cp gone):", names(right))
print("ior with non-iterable:", end=" ")
try:
    right |= 5
except TypeError:
    print("TypeError")

# 20. exit-time finalizers (output appears after the last statement)
section("exit: atexit-flag finalizers run LIFO at exit")
exit_obj = [Thing("exit1"), Thing("exit2"), Thing("exit3"), Thing("exit4")]
f_a = weakref.finalize(exit_obj[0], print, "exit finalizer 1 (runs last)")
f_b = weakref.finalize(exit_obj[1], print, "exit finalizer 2 (atexit=False, skipped)")
f_b.atexit = False
f_c = weakref.finalize(exit_obj[2], print, "exit finalizer 3")
f_d = weakref.finalize(exit_obj[3], print, "exit finalizer 4 (detached, skipped)")
f_d.detach()
atexit.register(print, "atexit handler registered after finalize machinery")
print("registered; exit now")
