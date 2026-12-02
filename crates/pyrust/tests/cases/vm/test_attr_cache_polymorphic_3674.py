# Parity fixture for #3674: GetAttr / SetAttr inline caches grow to two
# classes, refill when the cached class died, and re-specialize after a
# megamorphic cooldown instead of deoptimizing forever.  Every case checks the
# observable result after the cache shape changed, so a stale or wrong-class
# hit shows up as a wrong value or a missing descriptor / hook call.


def load(o):
    return o.x


def store(o, v):
    o.x = v


# 1. Alternating two classes (dict + dict), load and store.
class Leaf:
    def __init__(self, x):
        self.x = x


class Node:
    def __init__(self, x):
        self.y = -1
        self.x = x


objs = [Leaf(1) if i % 2 else Node(2) for i in range(400)]
total = 0
for i, o in enumerate(objs):
    store(o, i)
for o in objs:
    total += load(o)
print("alternate", total, objs[0].x, objs[1].x, objs[1].__dict__)


# 2. Dict class and __slots__ class alternating at one site.
class Slotted:
    __slots__ = ("x", "z")


s = Slotted()
d = Leaf(0)
for i in range(300):
    store(s if i % 2 else d, i)
print("slot-mix", s.x, d.x, load(s), load(d))

# An unset slot still raises the descriptor's AttributeError.
u = Slotted()
for i in range(10):
    load(d)
    try:
        load(u)
    except AttributeError as e:
        err = str(e)
print("unset-slot", err)

# A missing dict attribute still raises with the right message.
class Empty:
    pass


e = Empty()
for i in range(10):
    load(d)
    try:
        load(e)
    except AttributeError as exc:
        err = str(exc)
print("missing", err)


# 3. Mutating one class of a polymorphic site: a data descriptor added to the
# class wins over the instance dict, on both read and write.
class P1:
    pass


class P2:
    pass


p1, p2 = P1(), P2()
for i in range(50):
    store(p1, i)
    store(p2, i * 2)
    load(p1)
    load(p2)
log = []


def _get(self):
    log.append("get")
    return "prop"


def _set(self, v):
    log.append(("set", v))


P2.x = property(_get, _set)
for i in range(3):
    store(p1, 100 + i)
    store(p2, 200 + i)
    r = (load(p1), load(p2))
print("descriptor", r, log, p2.__dict__)


# 4. A base-class mutation (global epoch) invalidates both shapes.
class Base:
    pass


class C1(Base):
    pass


class C2(Base):
    pass


c1, c2 = C1(), C2()
for i in range(50):
    store(c1, 1)
    store(c2, 2)
    load(c1)
    load(c2)
Base.x = property(lambda self: "base-prop")
print("base-mutation", load(c1), load(c2))


# 5. __setattr__ / __getattr__ / __getattribute__ added after the site went
# polymorphic must run.
class H1:
    pass


class H2:
    pass


h1, h2 = H1(), H2()
for i in range(50):
    store(h1, i)
    store(h2, i)
    load(h1)
    load(h2)
calls = []


def _setattr(self, name, value):
    calls.append((name, value))
    object.__setattr__(self, name, value * 10)


def _getattribute(self, name):
    calls.append(("ga", name))
    return object.__getattribute__(self, name)


H1.__setattr__ = _setattr
H2.__getattribute__ = _getattribute
store(h1, 7)
store(h2, 8)
print("hooks", load(h1), load(h2), calls)


# 6. __class__ reassignment between the two cached classes.
class K1:
    pass


class K2:
    @property
    def x(self):
        return "k2-prop"


class K3:
    pass


k = K1()
k.x = "dict"
k3 = K3()
k3.x = "k3"
for i in range(20):
    load(k)
    load(k3)
k.__class__ = K2
print("class-assign", load(k), load(k3))
k.__class__ = K3
print("class-assign-back", load(k), load(k3))


# 7. Megamorphic site (four classes), then a long monomorphic phase.
class M1:
    pass


class M2:
    pass


class M3:
    pass


class M4:
    pass


ms = []
for cls in (M1, M2, M3, M4):
    m = cls()
    m.x = cls.__name__
    ms.append(m)
seen = []
for i in range(400):
    seen.append(load(ms[i % 4]))
print("megamorphic", seen[:8], len(seen))
acc = 0
m1 = ms[0]
for i in range(1000):
    store(m1, i)
    acc += load(m1)
print("respecialized", acc, m1.x)
M1.x = property(lambda self: "m1-prop")
print("respecialized-mutation", load(m1))


# 8. A local class re-created by every call (methods make it cyclic, so it
# outlives the call), plus one with no methods (freed immediately).
def factory(n, with_methods):
    if with_methods:
        class Local:
            def __init__(self):
                self.x = 0

            def bump(self):
                self.x += 1
                return self.x
    else:
        class Local:
            pass
    o = Local()
    o.x = 0
    s = 0
    for i in range(n):
        o.x = i
        s += o.x
    return s, type(o).__name__


results = set()
for i in range(300):
    results.add(factory(20, i % 3 == 0))
print("factory", sorted(results))


# 9. A class that dies while cached: a new class at the same site.
def fresh_class_value(v):
    class Tmp:
        pass
    t = Tmp()
    store(t, v)
    return load(t)


print("dead-class", [fresh_class_value(i) for i in range(5)])
