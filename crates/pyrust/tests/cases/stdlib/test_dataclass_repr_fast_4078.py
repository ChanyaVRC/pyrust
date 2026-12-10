# CPython 3.12.3 parity tests for the plain-read fast lane of generated
# `@dataclass.__repr__` (X7, #4078).
import gc
from dataclasses import dataclass, field


def attempt(label, fn, *args, **kwargs):
    try:
        res = fn(*args, **kwargs)
    except Exception as exc:
        print(label, "ERR", type(exc).__name__, exc)
    else:
        print(label, "OK", res)


# 1. Basic warm-up: bound, unbound, wrapped, and repr() agree.
@dataclass
class Point:
    x: int
    y: str
    z: float = 0.0


p = Point(1, "hi", 2.5)
for _ in range(6):
    assert repr(p) == "Point(x=1, y='hi', z=2.5)"
    assert Point.__repr__(p) == repr(p)
    assert p.__repr__() == repr(p)
    assert Point.__repr__.__wrapped__(p) == repr(p)
print("basic:", repr(p), str(p), f"{p}", [p])
print("wrapped:", Point.__repr__.__wrapped__(p))
print("name:", Point.__repr__.__qualname__, Point.__repr__.__wrapped__.__qualname__)

# 2. Self-referential and mutually recursive dataclasses.


@dataclass
class Node:
    name: str
    child: object = None


a = Node("a")
for _ in range(3):
    print("node plain:", repr(a))
a.child = a
for _ in range(3):
    print("node self:", repr(a))
b = Node("b", a)
a.child = b
for _ in range(3):
    print("node cycle a:", repr(a))
    print("node cycle b:", repr(b))
a.child = [a, (b, {"k": a})]
print("node container cycle:", repr(a))
# Direct wrapped call has no recursion guard of its own.
a.child = None
print("node wrapped:", Node.__repr__.__wrapped__(a))


@dataclass
class Left:
    other: object = None


@dataclass
class Right:
    other: object = None


left = Left()
right = Right(left)
left.other = right
for _ in range(3):
    print("mutual:", repr(left), repr(right))

# 3. repr=False fields are omitted, including when deleted.


@dataclass
class Hidden:
    shown: int
    secret: int = field(default=42, repr=False)
    tail: int = 7


h = Hidden(1, 2, 3)
for _ in range(3):
    print("hidden:", repr(h))
del h.secret
for _ in range(3):
    print("hidden deleted secret:", repr(h))
del h.tail
attempt("hidden deleted tail:", repr, h)
attempt("hidden deleted tail again:", repr, h)
h.tail = 9
print("hidden restored:", repr(h))

# 4. A field value whose __repr__ raises: propagates, guard is released.


class Boom:
    armed = True

    def __repr__(self):
        if Boom.armed:
            raise ValueError("boom in repr")
        return "Boom()"


@dataclass
class Holder:
    first: int
    item: object
    last: int = 3


holder = Holder(1, Boom())
for _ in range(3):
    attempt("holder boom:", repr, holder)
Boom.armed = False
for _ in range(3):
    print("holder recovered:", repr(holder))
Boom.armed = True
attempt("holder boom wrapped:", Holder.__repr__.__wrapped__, holder)
Boom.armed = False
print("holder after wrapped:", repr(holder))


# 5. Nested class __qualname__ and reassigned __qualname__.
class Outer:
    @dataclass
    class Inner:
        v: int = 1

        @dataclass
        class Deep:
            w: int = 2


for _ in range(3):
    print("nested:", repr(Outer.Inner()), repr(Outer.Inner.Deep()))


def make():
    @dataclass
    class Local:
        q: int = 5

    return Local


Local = make()
print("local:", repr(Local()), Local.__qualname__)


@dataclass
class Renamable:
    r: int = 1


rn = Renamable()
for _ in range(3):
    print("rename before:", repr(rn))
Renamable.__qualname__ = "Renamed"
for _ in range(3):
    print("rename after:", repr(rn))
Renamable.__qualname__ = "A.B.C"
print("rename dotted:", repr(rn))
Renamable.__name__ = "NewName"
print("rename name only:", repr(rn), Renamable.__qualname__)
attempt("rename non-str:", setattr, Renamable, "__qualname__", 5)
print("rename after failed:", repr(rn))

# 6. Metaclass-created dataclasses (the class is not a plain `type` instance).


class PlainMeta(type):
    pass


@dataclass
class Meta2(metaclass=PlainMeta):
    m: int = 2


for _ in range(3):
    print("plain metaclass:", repr(Meta2()))



# 7. Deleted field attribute, custom __getattr__.


@dataclass
class Gone:
    a: int
    b: int = 2


g = Gone(1)
for _ in range(3):
    print("gone ok:", repr(g))
del g.b
for _ in range(3):
    attempt("gone deleted b:", repr, g)
del g.a
attempt("gone deleted a:", repr, g)
attempt("gone deleted a wrapped:", Gone.__repr__.__wrapped__, g)
g.a = 10
g.b = 20
print("gone restored:", repr(g))


@dataclass
class Dyn:
    a: int
    b: int = 2

    def __getattr__(self, name):
        return f"<dyn {name}>"


d = Dyn(1)
for _ in range(3):
    print("dyn:", repr(d))
del d.b
print("dyn deleted b:", repr(d))
del d.a
print("dyn deleted a:", repr(d))

# 8. Custom __getattribute__ and shadowing properties.


@dataclass
class Spy:
    a: int
    b: int = 2

    log = []

    def __getattribute__(self, name):
        if not name.startswith("__") or name == "__class__":
            Spy.log.append(name)
        return object.__getattribute__(self, name)


spy = Spy(1)
Spy.log.clear()
print("spy:", repr(spy), Spy.log)


@dataclass
class Late:
    a: int
    b: int = 2


late = Late(1)
for _ in range(5):
    print("late plain:", repr(late))
Late.a = property(lambda self: "prop-a")
for _ in range(3):
    print("late property:", repr(late))
del Late.a
print("late property removed:", repr(late))


@dataclass
class LateGetattribute:
    a: int
    b: int = 2


lg = LateGetattribute(1)
for _ in range(5):
    print("late getattribute plain:", repr(lg))


def noisy(self, name):
    if name == "a":
        return "via-getattribute"
    return object.__getattribute__(self, name)


LateGetattribute.__getattribute__ = noisy
for _ in range(3):
    print("late getattribute:", repr(lg))
del LateGetattribute.__getattribute__
print("late getattribute removed:", repr(lg))


@dataclass
class BaseDesc:
    a: int
    b: int = 2


@dataclass
class SubDesc(BaseDesc):
    c: int = 3


sd = SubDesc(1)
for _ in range(5):
    print("subdesc plain:", repr(sd))
BaseDesc.b = property(lambda self: "base-prop-b")
for _ in range(3):
    print("subdesc after base property:", repr(sd))


class DataDescriptor:
    def __get__(self, obj, owner=None):
        return "dd-get"

    def __set__(self, obj, value):
        pass


@dataclass
class WithDesc:
    a: int = 1
    b: int = 2


wd = WithDesc()
for _ in range(4):
    print("withdesc plain:", repr(wd))
WithDesc.b = DataDescriptor()
for _ in range(3):
    print("withdesc data descriptor:", repr(wd))


@dataclass
class ClassDefault:
    a: int = 1
    b: str = "x"


cd = ClassDefault()
del cd.a
print("class default after delete:", repr(cd))


# 9. __slots__ / frozen / mixed inheritance / empty / wide dataclasses.
@dataclass(slots=True)
class Slotted:
    x: int
    y: str = "s"
    z: float = 1.5


sl = Slotted(1)
for _ in range(5):
    print("slots:", repr(sl), Slotted.__repr__(sl))
del sl.y
for _ in range(3):
    attempt("slots deleted y:", repr, sl)
sl.y = "back"
print("slots restored:", repr(sl))


@dataclass(frozen=True)
class Frozen:
    x: int
    y: str = "f"


fr = Frozen(1)
for _ in range(5):
    print("frozen:", repr(fr))
object.__delattr__(fr, "y")
attempt("frozen deleted y:", repr, fr)
object.__setattr__(fr, "y", "z")
print("frozen restored:", repr(fr))


@dataclass(frozen=True, slots=True)
class FrozenSlots:
    x: int
    y: int = 2


fs = FrozenSlots(1)
for _ in range(4):
    print("frozen slots:", repr(fs))


@dataclass
class Empty:
    pass


for _ in range(5):
    print("empty:", repr(Empty()), Empty.__repr__(Empty()))


@dataclass(slots=True)
class EmptySlots:
    pass


print("empty slots:", repr(EmptySlots()))


@dataclass
class Wide:
    a0: int = 0
    a1: int = 1
    a2: int = 2
    a3: int = 3
    a4: int = 4
    a5: int = 5
    a6: int = 6
    a7: int = 7
    a8: int = 8
    a9: int = 9


w = Wide()
for _ in range(3):
    print("wide:", repr(w))
del w.a5
attempt("wide deleted a5:", repr, w)
w.a5 = 55
print("wide restored:", repr(w))


@dataclass
class Parent:
    a: int = 1
    b: int = 2


@dataclass
class Child(Parent):
    c: int = 3


@dataclass(slots=True)
class SlotChild(Parent):
    d: int = 4


@dataclass
class DictChildOfSlots(Slotted):
    extra: int = 9


@dataclass(slots=True)
class SlotGrand(Slotted):
    more: int = 8


class PlainSub(Parent):
    pass


for _ in range(4):
    print("inherit:", repr(Parent()), repr(Child()), repr(SlotChild()), repr(PlainSub()))
    print("inherit slots:", repr(DictChildOfSlots(1)), repr(SlotGrand(1)))
    print("inherit unbound:", Child.__repr__(Child()), Parent.__repr__(PlainSub()))
dcs = DictChildOfSlots(1)
del dcs.y
attempt("inherit slot deleted:", repr, dcs)
dcs.y = "restored"
dcs.__dict__["extra"] = 77
print("inherit dict write:", repr(dcs))
sg = SlotGrand(1)
del sg.more
attempt("inherit slot grand deleted:", repr, sg)
pc = PlainSub()
pc.a = "changed"
print("plain subclass:", repr(pc))


# repr=False on a subclass keeps the parent's generated __repr__ (a different
# spec than the subclass's generated __eq__).
@dataclass(repr=False)
class QuietChild(Parent):
    extra: int = 5


qc = QuietChild()
for _ in range(4):
    print("quiet child:", repr(qc), qc == QuietChild(), qc == qc)


# 10. Subclass overriding __repr__ and direct __wrapped__ call.
@dataclass
class Overridden(Parent):
    def __repr__(self):
        return "custom:" + Parent.__repr__(self)


for _ in range(3):
    print("overridden:", repr(Overridden()), Overridden.__repr__(Overridden()))


@dataclass(repr=False)
class OverriddenInner(Parent):
    def __repr__(self):
        return f"inner<{self.a}>"


print("overridden inner:", repr(OverriddenInner()))


@dataclass
class UserRepr:
    a: int = 1

    def __repr__(self):
        return "user-repr"


print("user repr kept:", repr(UserRepr()), UserRepr.__repr__ is not None)

wrapped = Parent.__repr__.__wrapped__
for _ in range(3):
    print("wrapped direct:", wrapped(Parent()), Child.__repr__.__wrapped__(Child()), wrapped(Parent(7, 8)))
attempt("wrapped two:", wrapped, Parent(), 1)

# 11. Arity / keyword diagnostics of the generated wrapper.
pa = Parent()
attempt("extra pos:", Parent.__repr__, pa, 1)
attempt("extra kw:", lambda: Parent.__repr__(pa, extra=1))
attempt("kw and pos:", lambda: Parent.__repr__(pa, self=pa))
attempt("bound extra:", pa.__repr__, 1)
attempt("bound kw:", lambda: pa.__repr__(x=1))
for _ in range(3):
    attempt("after errors:", Parent.__repr__, pa)

# 12. __class__ spoofing, object.__setattr__, dict-backed instances.


@dataclass
class Spoof:
    a: int = 1

    @property
    def __class__(self):
        return Parent


sp = Spoof()
for _ in range(3):
    attempt("spoof class:", repr, sp)


@dataclass
class Swap1:
    a: int = 1


@dataclass
class Swap2:
    a: int = 2
    b: int = 3


sw = Swap1()
for _ in range(4):
    print("swap before:", repr(sw))
attempt("swap class assign:", setattr, sw, "__class__", Swap2)
attempt("swap class assign repr:", repr, sw)
sw.b = 30
print("swap after:", repr(sw), type(sw).__name__)
sw2 = Swap2()
sw2.__class__ = Swap1
print("swap back:", repr(sw2))

db = Parent()
for _ in range(3):
    print("dict before:", repr(db))
db.__dict__["a"] = "from-dict"
print("dict write:", repr(db))
db.__dict__.clear()
attempt("dict cleared:", repr, db)
db.__dict__.update(a=5, b=6)
print("dict update:", repr(db))
db.__dict__ = {"a": "new-dict"}
attempt("dict replaced:", repr, db)
db.__dict__["b"] = "replaced-b"
print("dict replaced restored:", repr(db))

# __class__ read on a plain instance keeps identity.
print("class identity:", pa.__class__ is Parent, type(pa) is Parent)

# 13. Field repr mutating the object / class during repr.


class Mutator:
    target = None
    mode = None

    def __repr__(self):
        t = Mutator.target
        if Mutator.mode == "delete":
            del t.later
        elif Mutator.mode == "class-prop":
            type(t).later = property(lambda s: "mutated-prop")
        elif Mutator.mode == "rename":
            type(t).__qualname__ = "Mutated"
        elif Mutator.mode == "set":
            t.later = "mutated-later"
        return "Mutator()"


@dataclass
class Mutated:
    first: object
    later: int = 1


for mode in ("none", "set", "delete", "class-prop", "rename"):

    @dataclass
    class Mutated:
        first: object
        later: int = 1

    mu = Mutated(Mutator())
    for _ in range(3):
        print("warm", mode, repr(mu))
    Mutator.target = mu
    Mutator.mode = mode
    attempt("mutator " + mode + ":", repr, mu)
    Mutator.mode = None
    attempt("mutator " + mode + " after:", repr, mu)


# 14. Threads-free reentrancy: repr of an object inside another's repr.
@dataclass
class Wrapper:
    inner: object


@dataclass
class Leaf:
    v: int = 1


chain = Wrapper(Wrapper(Wrapper(Leaf())))
for _ in range(3):
    print("chain:", repr(chain))

# 15. Many instances / many classes / repr in containers and f-strings.
items = [Point(i, str(i), i / 2) for i in range(5)]
print("list:", items)
print("dict:", {i: it for i, it in enumerate(items[:2])})
print("fstring:", f"{items[0]!r} {items[1]!s}")
print("format:", format(items[2], ""))
print("str.join:", ", ".join(map(repr, items[:3])))

classes = []
for i in range(20):

    @dataclass
    class Gen:
        n: int = i

    classes.append(Gen)
for _ in range(2):
    print("gens:", [repr(c()) for c in classes[:4]])
del classes
gc.collect()

# 16. Subclass defined after warm-up, __bases__ reassignment, class deletion.


@dataclass
class Early:
    a: int = 1


early = Early()
for _ in range(5):
    repr(early)


@dataclass
class Alt:
    a: int = 100
    z: int = 200


print("after subclass:", repr(early), repr(Alt()))

# 17. Unusual field values and nested reprs.
print("odd values:", repr(Point(None, "it's", float("inf"))))
print("odd nan:", repr(Point(-0, "", float("nan"))))
print("odd big:", repr(Point(10**30, "\n\te", 1e-7)))
print("odd bytes:", repr(Holder(b"x", (1, [2, {3: 4}]))))
print("odd tuple:", repr(Holder(Point(1, "a"), Point(2, "b"))))

# 18. Interleaved classes sharing one spec path (stamp thrash) stay correct.
for _ in range(6):
    print("interleave:", repr(Parent()), repr(Child()), repr(PlainSub()), repr(Parent(3, 4)))

# 19. Unhashable / weird receiver ids: id-based guard keeps instances apart.
n1 = Node("x")
n2 = Node("y", n1)
n1.child = n2
print("ids:", repr(n1), repr(n2), repr(Node("z", n1)))
print("done")
