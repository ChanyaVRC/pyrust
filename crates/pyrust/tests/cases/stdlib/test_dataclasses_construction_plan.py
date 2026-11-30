# `@dataclass` construction through a call site's cached construction plan
# (issue #3566).  Every helper below constructs at one call site in a loop,
# so the second and later calls take the planned path; the class is then
# changed between calls to check that the plan follows every change.
import inspect
import pickle
from dataclasses import FrozenInstanceError, InitVar, KW_ONLY, dataclass, field


def build(cls, *args, **kwargs):
    return cls(*args, **kwargs)


def build_two(cls, a, b):
    return cls(a, b)


def build_many(cls, count):
    return [cls(i, i + 1) for i in range(count)]


def attempt(label, func, *args, **kwargs):
    try:
        result = func(*args, **kwargs)
    except Exception as exc:
        print(label, "->", type(exc).__name__, exc)
    else:
        print(label, "->", result)


@dataclass
class Point:
    x: int
    y: int


points = build_many(Point, 3)
print(points)
print([vars(p) for p in points])


@dataclass(slots=True)
class Slotted:
    x: int
    y: int


slotted = build_many(Slotted, 3)
print(slotted, hasattr(slotted[0], "__dict__"))
attempt("slotted extra attr", setattr, slotted[0], "z", 1)


@dataclass(frozen=True)
class Frozen:
    x: int
    y: int


frozen = build_many(Frozen, 3)
print(frozen, vars(frozen[0]))
attempt("frozen assign", setattr, frozen[0], "x", 5)
print(hash(frozen[1]) == hash(Frozen(1, 2)))


@dataclass(frozen=True, slots=True)
class FrozenSlotted:
    x: int
    y: int


fs = build_many(FrozenSlotted, 2)
print(fs)
attempt("frozen slotted assign", setattr, fs[0], "y", 9)
print(pickle.loads(pickle.dumps(fs[1])) == fs[1])


@dataclass
class Defaults:
    x: int
    y: int = 7
    tags: list = field(default_factory=list)


d1 = [build(Defaults, i) for i in range(3)]
d1[0].tags.append("a")
print(d1, d1[0].tags is d1[1].tags)
print([build(Defaults, 1, 2), build(Defaults, 1, 2, ["t"])])


@dataclass
class WithPost:
    x: int
    scale: InitVar[int] = 2

    def __post_init__(self, scale):
        self.scaled = self.x * scale


print([vars(build(WithPost, i)) for i in range(3)])
print(vars(build(WithPost, 3, 10)))


def replacement_post_init(self, scale):
    self.replaced = scale


WithPost.__post_init__ = replacement_post_init
print([vars(build(WithPost, i)) for i in range(2)])
WithPost.__post_init__ = staticmethod(lambda scale: print("static post_init", scale))
print([vars(build(WithPost, i, 5)) for i in range(2)])


class PostInitBase:
    def __post_init__(self):
        self.from_base = True


@dataclass
class InheritsPost(PostInitBase):
    x: int


print([vars(build(InheritsPost, i)) for i in range(2)])


@dataclass
class PostCallable:
    x: int

    class __post_init__:
        def __init__(self, *args):
            print("callable class post_init", args)


print([vars(build(PostCallable, i)) for i in range(2)])


@dataclass(kw_only=True)
class KwOnly:
    x: int
    y: int = 0


print([build(KwOnly, x=i) for i in range(3)])
attempt("kw_only positional", build, KwOnly, 1)
attempt("kw_only missing", build, KwOnly)


@dataclass
class Mixed:
    a: int
    _: KW_ONLY
    b: int = 5
    c: int = field(default_factory=lambda: 9)


print([build(Mixed, i) for i in range(3)])
print(build(Mixed, 1, b=2, c=3))


# Argument diagnostics are the generated function's.
for label, args, kwargs in [
    ("too many", (1, 2, 3), {}),
    ("too few", (1,), {}),
    ("none", (), {}),
    ("unexpected kw", (1, 2), {"z": 3}),
    ("duplicate", (1,), {"x": 2}),
    ("self kw", (1, 2), {"self": 3}),
]:
    for _ in range(2):
        attempt(label, build, Point, *args, **kwargs)


# Inheritance: a plain subclass reuses the base's generated __init__, a
# dataclass subclass gets its own.
class PlainChild(Point):
    pass


@dataclass
class DataChild(Point):
    z: int = 0


print(build_many(PlainChild, 2), [type(p).__name__ for p in build_many(PlainChild, 1)])
print(build_many(DataChild, 2))


class OverridingChild(Point):
    def __init__(self, x, y):
        super().__init__(x * 10, y * 10)


print(build_many(OverridingChild, 2))


# Replacing __init__ after the call site planned the class.
@dataclass
class Replaced:
    x: int
    y: int


print(build_many(Replaced, 2))
original_init = Replaced.__init__


def custom_init(self, x, y):
    self.x = -x
    self.y = -y


Replaced.__init__ = custom_init
print(build_many(Replaced, 2))
Replaced.__init__ = original_init
print(build_many(Replaced, 2))


# A __setattr__ override added later must see every field assignment.
@dataclass
class Watched:
    x: int
    y: int


print(build_many(Watched, 2))
seen = []


def watching_setattr(self, name, value):
    seen.append(name)
    object.__setattr__(self, name, value)


Watched.__setattr__ = watching_setattr
print(build_many(Watched, 2), seen)
del Watched.__setattr__
print(build_many(Watched, 1), seen)


# A data descriptor installed under a field name receives the store.
@dataclass
class Described:
    x: int
    y: int


print(build_many(Described, 2))
stored = []


def store_y(self, value):
    stored.append(value)
    self.__dict__["_y"] = value


Described.y = property(lambda self: self.__dict__["_y"] * 100, store_y)
made = build_many(Described, 2)
print([m.y for m in made], stored, [sorted(vars(m)) for m in made])


# A default factory that changes the class between two field stores.
intercepted = []


def intercept_c(self, value):
    intercepted.append(value)
    self.__dict__["c_seen"] = value


def mutating_factory():
    if len(intercepted) == 0 and Mutates.armed:
        Mutates.c = property(lambda self: "via property", intercept_c)
    return "made"


@dataclass
class Mutates:
    a: int
    b: str = field(default_factory=mutating_factory)
    c: int = 3


Mutates.armed = False
for i in range(2):
    print(vars(build(Mutates, i)))
Mutates.armed = True
for i in range(2):
    m = build(Mutates, i)
    print(vars(m), m.c)
print(intercepted)


# Frozen subclasses and __post_init__ setting through object.__setattr__.
@dataclass(frozen=True)
class FrozenPost:
    x: int

    def __post_init__(self):
        object.__setattr__(self, "double", self.x * 2)


print([vars(build(FrozenPost, i)) for i in range(3)])


# __post_init__ errors propagate out of the construction.
@dataclass
class Failing:
    x: int

    def __post_init__(self):
        if self.x < 0:
            raise ValueError(f"negative: {self.x}")


for value in (1, -1, 2):
    attempt("post_init", build, Failing, value)


# Introspection and pickling are unaffected.
print(inspect.signature(Point.__init__))
print(inspect.signature(Defaults))
print(inspect.signature(Mixed.__init__))
print(pickle.loads(pickle.dumps(build(Point, 1, 2))))
print(pickle.loads(pickle.dumps(build(Slotted, 3, 4))))
print(pickle.loads(pickle.dumps(build(Frozen, 5, 6))))


# Explicit __init__ calls on an existing instance still re-initialise it.
p = build(Point, 1, 2)
p.__init__(8, 9)
print(p)
Point.__init__(p, y=4, x=3)
print(p)
