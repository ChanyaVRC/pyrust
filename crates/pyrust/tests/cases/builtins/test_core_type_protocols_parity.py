# Issue #3764: core type/object protocol parity with CPython 3.12.3.
#   L1  NotImplemented == / != itself, hashing and container membership
#   L2  object.__new__(cls) "is not safe" layout guard (tp_new_wrapper)
#   L13 nonempty __slots__ on variable-size builtin subtypes
#   L14 isinstance/issubclass with a parameterized types.GenericAlias
#   L15 C3 MRO conflict message names the stuck sequence heads
import collections
import typing


def show(label, fn):
    try:
        print(label, "->", repr(fn()))
    except BaseException as e:
        print(label, "-> %s: %s" % (type(e).__name__, e))


# ---------------------------------------------------------------- L1
print("== L1: NotImplemented equality")
show("NI == NI", lambda: NotImplemented == NotImplemented)
show("NI != NI", lambda: NotImplemented != NotImplemented)
show("NI is NI", lambda: NotImplemented is NotImplemented)
show("NI == None", lambda: NotImplemented == None)
show("NI == 1", lambda: NotImplemented == 1)
show("NI == object()", lambda: NotImplemented == object())
show("NI == 'NotImplemented'", lambda: NotImplemented == "NotImplemented")
show("... == ...", lambda: ... == ...)
show("None == None", lambda: None == None)
show("... == NI", lambda: ... == NotImplemented)
show("... != ...", lambda: ... != ...)
show("NI < NI", lambda: NotImplemented < NotImplemented)


class Custom:
    def __eq__(self, other):
        return "custom-eq"

    def __ne__(self, other):
        return "custom-ne"


show("Custom() == NI", lambda: Custom() == NotImplemented)
show("NI == Custom()", lambda: NotImplemented == Custom())
show("Custom() != NI", lambda: Custom() != NotImplemented)
show("NI != Custom()", lambda: NotImplemented != Custom())


class Declines:
    def __eq__(self, other):
        return NotImplemented

    def __ne__(self, other):
        return NotImplemented


d = Declines()
show("Declines == Declines (same)", lambda: d == d)
show("Declines != Declines (same)", lambda: d != d)
show("Declines == Declines (other)", lambda: d == Declines())
show("Declines != Declines (other)", lambda: d != Declines())
show("NI == Declines()", lambda: NotImplemented == d)
show("Declines() == NI", lambda: d == NotImplemented)
show("NI != Declines()", lambda: NotImplemented != d)

print("== L1: hashing and containers")
show("dict lookup", lambda: {NotImplemented: 1}[NotImplemented])
show("in set", lambda: NotImplemented in {NotImplemented})
show("len(set)", lambda: len({NotImplemented, NotImplemented}))
show("hash equal", lambda: hash(NotImplemented) == hash(NotImplemented))
show("in list", lambda: NotImplemented in [1, NotImplemented])
show("in tuple", lambda: NotImplemented in (1, NotImplemented))
show("list.index", lambda: [1, NotImplemented].index(NotImplemented))
show("list.count", lambda: [NotImplemented, NotImplemented].count(NotImplemented))
show("list ==", lambda: [NotImplemented] == [NotImplemented])
show("tuple ==", lambda: (1, NotImplemented) == (1, NotImplemented))
show("dict ==", lambda: {1: NotImplemented} == {1: NotImplemented})
show("frozenset ==", lambda: frozenset([NotImplemented]) == frozenset([NotImplemented]))
show("Counter", lambda: collections.Counter([NotImplemented, NotImplemented])[NotImplemented])
show("dict.fromkeys", lambda: list(dict.fromkeys([NotImplemented, NotImplemented, 1])))
show("set difference", lambda: len({NotImplemented, 1} - {NotImplemented}))
show("dict key repr", lambda: {NotImplemented: ...})
show("dict key del", lambda: {NotImplemented: 1, ...: 2}.pop(NotImplemented))

# ---------------------------------------------------------------- L2
print("== L2: object.__new__ safety")
for name in ("int", "str", "bytes", "tuple", "float", "bool", "type", "frozenset"):
    cls = getattr(__import__("builtins"), name)
    show("object.__new__(%s)" % name, lambda: object.__new__(cls))


class MyInt(int):
    pass


class MyStr(str):
    pass


class MyTuple(tuple):
    pass


class MyType(type):
    pass


class NewInt(int):
    def __new__(cls, value):
        return super().__new__(cls, value)


class NewTuple(tuple):
    def __new__(cls, *items):
        return tuple.__new__(cls, items)


NT = collections.namedtuple("NT", "a b")

show("object.__new__(MyInt)", lambda: object.__new__(MyInt))
show("object.__new__(MyStr)", lambda: object.__new__(MyStr))
show("object.__new__(MyTuple)", lambda: object.__new__(MyTuple))
show("object.__new__(MyType)", lambda: object.__new__(MyType))
show("object.__new__(NewInt)", lambda: object.__new__(NewInt))
show("object.__new__(NewTuple)", lambda: object.__new__(NewTuple))
show("object.__new__(NT)", lambda: object.__new__(NT))
show("object.__new__(MyInt, 1)", lambda: object.__new__(MyInt, 1))
show("object.__new__(int, 1)", lambda: object.__new__(int, 1))


class Plain:
    pass


class Slotted:
    __slots__ = ("a",)


class WithInit:
    def __init__(self, x):
        self.x = x


class WithNew:
    def __new__(cls, *args):
        return object.__new__(cls)


class Child(Plain):
    pass


for cls in (object, Plain, Slotted, WithInit, WithNew, Child):
    show("object.__new__(%s)" % cls.__name__, lambda: type(object.__new__(cls)).__name__)

show("WithNew(1, 2)", lambda: type(WithNew(1, 2)).__name__)
show("object.__new__()", lambda: object.__new__())
show("object.__new__(123)", lambda: object.__new__(123))
show("object.__new__('abc')", lambda: object.__new__("abc"))
show("object.__new__(Plain, 1)", lambda: object.__new__(Plain, 1))
show("object.__new__(object, 1)", lambda: object.__new__(object, 1))
show("object.__new__(WithInit, 1)", lambda: type(object.__new__(WithInit, 1)).__name__)

# Subclass allocators still work through their own __new__.
show("MyInt(5)", lambda: MyInt(5))
show("NewInt(6)", lambda: NewInt(6))
show("NewTuple(1, 2)", lambda: NewTuple(1, 2))
show("NT(1, 2)", lambda: NT(1, 2))
show("int.__new__(MyInt, 7)", lambda: int.__new__(MyInt, 7))

# ---------------------------------------------------------------- L13
print("== L13: nonempty __slots__ on variable-size builtins")


def make(base, slots):
    return lambda: type("X", (base,), {"__slots__": slots}).__name__


for base in (int, bytes, tuple, type):
    for slots in (("a",), "a", ["a", "b"], ("__dict__",), ("__weakref__",), ()):
        show("type('X', (%s,), {'__slots__': %r})" % (base.__name__, slots), make(base, slots))

# Fixed-size builtins accept slots (str is fixed-size in CPython 3.12).
for base in (str, list, dict, float, set, frozenset, bytearray, complex, object, Exception):
    show("type('X', (%s,), slots=('a',))" % base.__name__, make(base, ("a",)))
    show("type('X', (%s,), slots=())" % base.__name__, make(base, ()))


def class_stmt(source):
    return lambda: exec(source, {})


show("class X(int): __slots__ = ('a',)", class_stmt("class X(int):\n    __slots__ = ('a',)\n"))
show("class X(tuple): __slots__ = ('a',)", class_stmt("class X(tuple):\n    __slots__ = ('a',)\n"))
show("class X(bytes): __slots__ = 'a', 'b'", class_stmt("class X(bytes):\n    __slots__ = 'a', 'b'\n"))
show("class X(int): __slots__ = ()", class_stmt("class X(int):\n    __slots__ = ()\n"))
show("class X(str): __slots__ = ('a',)", class_stmt("class X(str):\n    __slots__ = ('a',)\n"))
show(
    "A(int, slots=()) then B(A, slots=('a',))",
    class_stmt(
        "class A(int):\n    __slots__ = ()\nclass B(A):\n    __slots__ = ('a',)\n"
    ),
)
show(
    "A(int) then B(A, slots=('a',))",
    class_stmt("class A(int):\n    pass\nclass B(A):\n    __slots__ = ('a',)\n"),
)
show(
    "A(int) then B(A, slots=())",
    class_stmt("class A(int):\n    pass\nclass B(A):\n    __slots__ = ()\n"),
)
show(
    "namedtuple subclass with slots",
    class_stmt(
        "import collections\n"
        "NT = collections.namedtuple('NT', 'a b')\n"
        "class B(NT):\n    __slots__ = ('c',)\n"
    ),
)
show(
    "namedtuple subclass with empty slots",
    class_stmt(
        "import collections\n"
        "NT = collections.namedtuple('NT', 'a b')\n"
        "class B(NT):\n    __slots__ = ()\n"
    ),
)
show(
    "plain class with int mixin and slots",
    class_stmt("class P:\n    pass\nclass B(P, int):\n    __slots__ = ('a',)\n"),
)
show(
    "int mixin first and slots",
    class_stmt("class P:\n    pass\nclass B(int, P):\n    __slots__ = ('a',)\n"),
)
show(
    "slots conflict with class variable is still ValueError",
    class_stmt("class B:\n    __slots__ = ('a',)\n    a = 1\n"),
)


class Slotted2:
    __slots__ = ("a", "b")

    def __init__(self):
        self.a = 1
        self.b = 2


s = Slotted2()
show("Slotted2 instance", lambda: (s.a, s.b))
show("Slotted2 no dict", lambda: hasattr(s, "__dict__"))

# ---------------------------------------------------------------- L14
print("== L14: isinstance/issubclass with parameterized generics")
show("isinstance([], list[int])", lambda: isinstance([], list[int]))
show("issubclass(list, list[int])", lambda: issubclass(list, list[int]))
show("isinstance({}, dict[str, int])", lambda: isinstance({}, dict[str, int]))
show("issubclass(dict, dict[str, int])", lambda: issubclass(dict, dict[str, int]))
show("isinstance([], (int, list[int]))", lambda: isinstance([], (int, list[int])))
show("isinstance([], int | list[int])", lambda: isinstance([], int | list[int]))
show("issubclass(list, int | list[int])", lambda: issubclass(list, int | list[int]))
show("isinstance((), tuple[int, ...])", lambda: isinstance((), tuple[int, ...]))
show("isinstance(int, type[int])", lambda: isinstance(int, type[int]))
show("isinstance(1, list[int]) arg1 mismatch", lambda: isinstance(1, list[int]))
show("issubclass(int, list[int]) arg1 mismatch", lambda: issubclass(int, list[int]))
show("isinstance([], (list, list[int]))", lambda: isinstance([], (list, list[int])))
show("isinstance(1, (list, list[int]))", lambda: isinstance(1, (list, list[int])))
show("isinstance([], (int, (str, list[int])))", lambda: isinstance([], (int, (str, list[int]))))
show("typing.List[int]", lambda: isinstance([], typing.List[int]))
show("typing.List[int] issubclass", lambda: issubclass(list, typing.List[int]))
show("typing.Dict[str, int]", lambda: isinstance({}, typing.Dict[str, int]))
show("typing.List (bare alias)", lambda: isinstance([], typing.List))
show("typing.Union", lambda: isinstance(1, typing.Union[int, str]))
show("typing.Optional", lambda: isinstance(1, typing.Optional[int]))
show("typing.Literal[1]", lambda: isinstance(1, typing.Literal[1]))
show("isinstance([], 3)", lambda: isinstance([], 3))
show("isinstance([], [int])", lambda: isinstance([], [int]))
show("issubclass(list, 3)", lambda: issubclass(list, 3))
show("isinstance(list[int], list)", lambda: isinstance(list[int], list))

# ---------------------------------------------------------------- L15
print("== L15: C3 MRO conflict message")


def mro(source):
    def run():
        ns = {}
        exec(source, ns)
        return [c.__name__ for c in ns["Z"].__mro__]

    return run


show(
    "Z(X(A, B), Y(B, A))",
    mro("class A: pass\nclass B: pass\nclass X(A, B): pass\nclass Y(B, A): pass\nclass Z(X, Y): pass"),
)
show("Z(A, B, A)", mro("class A: pass\nclass B: pass\nclass Z(A, B, A): pass"))
show("Z(A, A)", mro("class A: pass\nclass Z(A, A): pass"))
show("Z(A, SubA)", mro("class A: pass\nclass SubA(A): pass\nclass Z(A, SubA): pass"))
show("Z(SubA, A)", mro("class A: pass\nclass SubA(A): pass\nclass Z(SubA, A): pass"))
show("Z(object, A)", mro("class A: pass\nclass Z(object, A): pass"))
show("Z(A, object)", mro("class A: pass\nclass Z(A, object): pass"))
show(
    "three-way",
    mro(
        "class A: pass\nclass B: pass\nclass C: pass\n"
        "class X(A, B, C): pass\nclass Y(C, B, A): pass\nclass Z(X, Y): pass"
    ),
)
show(
    "cyclic triple",
    mro(
        "class A: pass\nclass B: pass\nclass C: pass\n"
        "class X(A, B): pass\nclass Y(B, C): pass\nclass W(C, A): pass\nclass Z(X, Y, W): pass"
    ),
)
show(
    "two independent conflicts",
    mro(
        "class A: pass\nclass B: pass\nclass C: pass\nclass D: pass\n"
        "class X(A, B): pass\nclass Y(B, A): pass\nclass W(C, D): pass\nclass V(D, C): pass\n"
        "class Z(W, V, X, Y): pass"
    ),
)
show(
    "shared root",
    mro(
        "class O: pass\nclass A(O): pass\nclass B(O): pass\n"
        "class X(A, B): pass\nclass Y(B, A): pass\nclass Z(X, Y): pass"
    ),
)
show(
    "deep conflict through subclasses",
    mro(
        "class O: pass\nclass A(O): pass\nclass B(O): pass\n"
        "class X(A, B): pass\nclass Y(B, A): pass\nclass M(X): pass\nclass N(Y): pass\n"
        "class Z(M, N): pass"
    ),
)
show("Z(int, A(int))", mro("class A(int): pass\nclass Z(int, A): pass"))
show("Z(Exception, ValueError)", mro("class Z(Exception, ValueError): pass"))
show("consistent diamond", mro("class A: pass\nclass B(A): pass\nclass C(A): pass\nclass Z(B, C): pass"))
show("independent siblings", mro("class A: pass\nclass B: pass\nclass Z(A, B): pass"))
show(
    "local classes",
    mro(
        "def f():\n    class A: pass\n    class B: pass\n    class X(A, B): pass\n"
        "    class Y(B, A): pass\n    class Z(X, Y): pass\n    return Z\nZ = f()"
    ),
)

A = type("A", (), {})
B = type("B", (), {})
X = type("X", (A, B), {})
Y = type("Y", (B, A), {})
show("type() three-arg conflict", lambda: type("Z", (X, Y), {}))
show("type() duplicate bases", lambda: type("Z", (A, A), {}))
