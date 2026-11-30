# CPython 3.12.3 parity for the native `dataclasses` port (issue #3554):
# every decorator option, field() / Field, MISSING, KW_ONLY, InitVar,
# ClassVar (real and string annotations), inheritance and frozen-inheritance
# errors, mutable defaults, ordering, hashing, recursive repr, slots /
# weakref_slot, __match_args__, fields / asdict / astuple / make_dataclass /
# replace / is_dataclass, the generated __doc__ and the module surface.
import abc
import copy
import dataclasses
import pickle
import pprint
import typing
import weakref
from collections import OrderedDict, defaultdict, namedtuple
from dataclasses import (
    KW_ONLY,
    MISSING,
    Field,
    FrozenInstanceError,
    InitVar,
    asdict,
    astuple,
    dataclass,
    field,
    fields,
    is_dataclass,
    make_dataclass,
    replace,
)
from typing import Any, ClassVar, Dict, List, Optional


def section(title):
    print(f"--- {title}")


def attempt(thunk):
    try:
        return thunk()
    except Exception as exc:  # noqa: BLE001 - the message is the assertion
        return f"{type(exc).__name__}: {exc}"


def raises(thunk):
    print(attempt(thunk))


def clean(text):
    """Replace object addresses (`at 0x...`) with a fixed marker."""
    out = []
    i = 0
    while True:
        j = text.find(" at 0x", i)
        if j < 0:
            out.append(text[i:])
            return "".join(out)
        out.append(text[i:j] + " at 0x?")
        k = j + len(" at 0x")
        while k < len(text) and text[k] in "0123456789abcdefABCDEF":
            k += 1
        i = k


# ---------------------------------------------------------------- module
section("module surface")
print(dataclasses.__all__)
for name in dataclasses.__all__:
    print(name, hasattr(dataclasses, name))
print(dataclasses.__doc__)
print(dataclasses._FIELDS, dataclasses._PARAMS, dataclasses._POST_INIT_NAME)
print(dataclasses._FIELD, dataclasses._FIELD_CLASSVAR, dataclasses._FIELD_INITVAR)
print(repr(dataclasses._HAS_DEFAULT_FACTORY), type(dataclasses._EMPTY_METADATA).__name__,
      len(dataclasses._EMPTY_METADATA))
print(type(MISSING).__name__, type(KW_ONLY).__name__, type(MISSING).__module__)
print(MISSING is dataclasses.MISSING, KW_ONLY is dataclasses.KW_ONLY)
print(sorted(t.__name__ for t in dataclasses._ATOMIC_TYPES))
print(FrozenInstanceError.__mro__[1:3], FrozenInstanceError.__module__, FrozenInstanceError.__doc__)
print(issubclass(FrozenInstanceError, AttributeError))
print(Field.__slots__)
print(InitVar.__slots__, dataclasses._DataclassParams.__slots__)
for cls in (Field, InitVar, dataclasses._DataclassParams, dataclasses._FIELD_BASE,
            dataclasses._MISSING_TYPE, dataclasses._KW_ONLY_TYPE,
            dataclasses._HAS_DEFAULT_FACTORY_CLASS):
    print(cls.__name__, cls.__module__, cls.__doc__)
for fn in (dataclass, field, fields, asdict, astuple, make_dataclass, replace, is_dataclass):
    print(fn.__name__, fn.__doc__.splitlines()[0])
print(dataclasses._is_dataclass_instance.__doc__)


# ---------------------------------------------------------------- basics
section("basic class")


@dataclass
class Point:
    x: int
    y: int = 0


p = Point(1, 2)
print(p, repr(p), p.x, p.y, Point(5))
print(Point(1, 2) == Point(1, 2), Point(1, 2) == Point(2, 1), Point(1, 2) != Point(1, 3))
print(Point(1, 2) == (1, 2), Point.__eq__(Point(1, 2), (1, 2)))
print(Point.__hash__, Point.__match_args__, Point.__doc__)
print(Point.__init__.__name__, Point.__init__.__qualname__)
print(Point.__init__.__defaults__, Point.__init__.__kwdefaults__)
print(Point.__init__.__annotations__)
print(Point.__repr__.__name__, Point.__repr__.__qualname__)
print(Point.__repr__.__wrapped__.__qualname__, Point.__eq__.__qualname__)
print(Point.__repr__.__wrapped__(p))
print(Point.__dataclass_params__)
print(type(Point.__dataclass_fields__).__name__, list(Point.__dataclass_fields__))
print(Point.y, "x" in Point.__dict__)
raises(lambda: Point())
raises(lambda: Point(1, 2, 3))
raises(lambda: Point(1, z=3))
raises(lambda: Point(1, x=3))
raises(lambda: Point(y=3))
raises(lambda: hash(p))


@dataclass()
class Empty:
    pass


print(Empty(), Empty() == Empty(), Empty.__match_args__, Empty.__doc__)
raises(lambda: Empty(1))


@dataclass
class Documented:
    """My own docstring."""

    a: int


print(Documented.__doc__)


@dataclass
class SelfField:
    self: int
    other: str = "o"


print(SelfField(1), SelfField(self=3), SelfField.__doc__)


# ---------------------------------------------------------------- __doc__ signature
section("doc signatures")


@dataclass
class Annotated:
    a: int
    b: List[int] = field(default_factory=list)
    c: Optional[str] = None
    d: "int" = 3
    e: Dict[str, List[int]] = field(default_factory=dict)
    f: Any = 1
    g: list[int] = field(default_factory=list)
    h: Point = None
    _: KW_ONLY
    k: typing.Union[int, str] = 5
    m: float = 0.5


print(Annotated.__doc__)
print(Annotated.__init__.__defaults__)
print(Annotated.__init__.__kwdefaults__)


@dataclass(init=False)
class NoInit:
    x: int


print(repr(NoInit.__doc__))


@dataclass
class CustomInit:
    x: int

    def __init__(self, a, b=2):
        self.x = a + b


print(CustomInit.__doc__, CustomInit(1), CustomInit(1, 5))


# ---------------------------------------------------------------- field()
section("field() and Field")
f = field(default=1, repr=False, metadata={"unit": "cm"})
print(type(f).__name__, f.default, f.default_factory is MISSING, f.init, f.repr, f.hash,
      f.compare, dict(f.metadata), f.kw_only is MISSING, f.name, f.type, f._field_type)
raises(lambda: field(default=1, default_factory=list))
raises(lambda: field(1))
raises(lambda: field(bogus=1))
raises(lambda: field(metadata=42))
raises(lambda: Field())
print(Field[int], Field[int].__origin__ is Field)
mp = field(metadata={"a": 1}).metadata
raises(lambda: mp.__setitem__("a", 2))


@dataclass
class WithFields:
    a: int
    b: list = field(default_factory=list, repr=False)
    c: int = field(default=3, compare=False)
    d: int = field(default=4, init=False)
    e: str = field(default="e", hash=True, metadata={"doc": "e field"})


w = WithFields(1)
print(w, w.b, w.c, w.d, w.e)
print(WithFields(1, [1], 9) == WithFields(1, [1], 10))
print(WithFields(1) == WithFields(2))
print("b" in WithFields.__dict__, WithFields.c, WithFields.d)
raises(lambda: WithFields(1, d=5))
for fl in fields(WithFields):
    print(clean(repr(fl)))
print([type(fl.metadata).__name__ for fl in fields(w)])


class Descriptor:
    def __set_name__(self, owner, name):
        print("set_name", owner.__name__, name)
        self.name = name

    def __get__(self, obj, objtype=None):
        if obj is None:
            return self
        return obj.__dict__.get("_" + self.name, 100)

    def __set__(self, obj, value):
        obj.__dict__["_" + self.name] = value


@dataclass
class UsesDescriptor:
    value: int = field(default=Descriptor())


ud = UsesDescriptor()
print(type(ud.value).__name__, UsesDescriptor(7).value, type(UsesDescriptor.__dict__["value"]).__name__)


# ---------------------------------------------------------------- mutable defaults
section("mutable defaults")
for default in ([], {}, set(), bytearray()):
    try:
        make_dataclass("M", [("x", object, default)])
        print("no error")
    except ValueError as exc:
        print("ValueError:", exc)


class Unhashable:
    __hash__ = None


raises(lambda: make_dataclass("M2", [("x", object, Unhashable())]))


class EqOnly:
    def __eq__(self, other):
        return True


raises(lambda: make_dataclass("M3", [("x", object, EqOnly())]))
print(make_dataclass("M4", [("x", tuple, ())])().x, make_dataclass("M5", [("x", frozenset, frozenset())])().x)

try:

    @dataclass
    class BadMutable:
        items: list = []

except ValueError as exc:
    print("ValueError:", exc)


# ---------------------------------------------------------------- default ordering
section("default ordering")
try:

    @dataclass
    class BadOrder:
        a: int = 1
        b: int

except TypeError as exc:
    print("TypeError:", exc)


@dataclass
class KwAfterDefault:
    a: int = 1
    b: int = field(kw_only=True)


print(KwAfterDefault(b=2), KwAfterDefault.__doc__)
raises(lambda: KwAfterDefault())
raises(lambda: KwAfterDefault(1, 2))


@dataclass
class InitFalseNoDefault:
    a: int = 1
    b: int = field(init=False)
    c: int = 3


ifn = InitFalseNoDefault()
print(ifn.a, ifn.c, hasattr(ifn, "b"))
raises(lambda: repr(ifn))


# ---------------------------------------------------------------- KW_ONLY
section("KW_ONLY / kw_only")


@dataclass
class KwOnlyMarker:
    a: int
    _: KW_ONLY
    b: int
    c: int = 3


print(KwOnlyMarker(1, b=2), KwOnlyMarker.__match_args__, KwOnlyMarker.__doc__)
raises(lambda: KwOnlyMarker(1, 2))
raises(lambda: KwOnlyMarker(1))
print([(fl.name, fl.kw_only) for fl in fields(KwOnlyMarker)])

try:

    @dataclass
    class TwoMarkers:
        a: int
        _: KW_ONLY
        b: int
        __: KW_ONLY

except TypeError as exc:
    print("TypeError:", exc)


@dataclass(kw_only=True)
class AllKwOnly:
    a: int
    b: int = 2
    c: int = field(kw_only=False, default=9)


print(AllKwOnly(a=1), AllKwOnly(5, a=1), AllKwOnly.__match_args__, AllKwOnly.__doc__)
raises(lambda: AllKwOnly(1, 2))
raises(lambda: AllKwOnly())


@dataclass(kw_only=1)
class TruthyKwOnly:
    a: int


print(fields(TruthyKwOnly)[0].kw_only, TruthyKwOnly.__dataclass_params__.kw_only)
print(TruthyKwOnly(a=1))


# ---------------------------------------------------------------- InitVar
section("InitVar")


@dataclass
class WithInitVar:
    x: int
    scale: InitVar[int] = 2
    offset: InitVar[int] = field(default=0)

    def __post_init__(self, scale, offset):
        print("post_init", scale, offset)
        self.x = self.x * scale + offset


wiv = WithInitVar(3)
print(wiv, WithInitVar(3, 4, 5), WithInitVar(1, offset=7))
print([fl.name for fl in fields(WithInitVar)], list(WithInitVar.__dataclass_fields__))
print(WithInitVar.__dataclass_fields__["scale"]._field_type, WithInitVar.scale, WithInitVar.offset)
print(WithInitVar.__match_args__, WithInitVar.__doc__)
print(repr(InitVar[int]), repr(InitVar[List[int]]), repr(InitVar("int")), InitVar[int].type)
print(type(InitVar[int]).__name__, InitVar(str).type)
raises(lambda: InitVar())
raises(lambda: InitVar[int].__dict__)


@dataclass
class BareInitVar:
    a: InitVar
    b: int = 1

    def __post_init__(self, a):
        self.got = a


print(BareInitVar(5).got, [fl.name for fl in fields(BareInitVar)])


@dataclass
class InitVarNoPost:
    a: int
    b: InitVar[int] = 3


print(InitVarNoPost(1, 2), "b" in vars(InitVarNoPost(1, 2)))

try:

    @dataclass
    class BadInitVarFactory:
        x: InitVar[list] = field(default_factory=list)

except TypeError as exc:
    print("TypeError:", exc)


# ---------------------------------------------------------------- ClassVar
section("ClassVar")


@dataclass
class WithClassVar:
    a: int
    count: ClassVar[int] = 0
    bare: ClassVar = "bare"
    qualified: typing.ClassVar[str] = "q"


print(WithClassVar(1), [fl.name for fl in fields(WithClassVar)], WithClassVar.count)
print(list(WithClassVar.__dataclass_fields__), WithClassVar.__match_args__)
print(WithClassVar.__dataclass_fields__["count"]._field_type,
      WithClassVar.__dataclass_fields__["bare"]._field_type)

try:

    @dataclass
    class BadClassVarFactory:
        x: ClassVar[list] = field(default_factory=list)

except TypeError as exc:
    print("TypeError:", exc)

try:

    @dataclass
    class BadClassVarKwOnly:
        x: ClassVar[int] = field(default=1, kw_only=True)

except TypeError as exc:
    print("TypeError:", exc)


@dataclass
class ClassVarMutable:
    cache: ClassVar[list] = []
    a: int = 0


print(ClassVarMutable.cache, ClassVarMutable())


# ---------------------------------------------------------------- string annotations
section("string annotations (PEP 563 style)")
dc = dataclasses


@dataclass
class StringAnnotations:
    a: "int"
    cv: "ClassVar[int]" = 1
    cv2: "typing.ClassVar[int]" = 2
    iv: "InitVar[int]" = 3
    iv2: "dataclasses.InitVar[int]" = 4
    iv3: "dc.InitVar[int]" = 5
    plain: "List[int]" = field(default_factory=list)
    spaced: "  ClassVar [ int ]" = 6

    def __post_init__(self, iv, iv2, iv3):
        self.ivs = (iv, iv2, iv3)


sa = StringAnnotations(10)
print(sa, sa.ivs, [fl.name for fl in fields(sa)])
print({name: fl._field_type for name, fl in StringAnnotations.__dataclass_fields__.items()})
print(StringAnnotations.__doc__)


@dataclass
class StringKwOnly:
    a: int
    _: "KW_ONLY"
    b: int = 1


@dataclass
class QualifiedStringKwOnly:
    a: int
    _: "dataclasses.KW_ONLY"
    b: int = 1


print(list(StringKwOnly.__dataclass_fields__), StringKwOnly(1, b=2))
print(list(QualifiedStringKwOnly.__dataclass_fields__), QualifiedStringKwOnly.__doc__)
try:

    @dataclass
    class TwoStringMarkers:
        a: int
        _: "KW_ONLY"
        b: int = 1
        __: "dataclasses.KW_ONLY" = None

except TypeError as exc:
    print("TypeError:", exc)

CV = ClassVar


@dataclass
class AliasedClassVar:
    a: "CV[int]" = 1
    b: "CV" = 2
    c: int = 3


print([fl.name for fl in fields(AliasedClassVar)])


# ---------------------------------------------------------------- inheritance
section("inheritance")


@dataclass
class Base:
    a: int
    b: str = "b"


@dataclass
class Derived(Base):
    c: float = 1.0
    b: str = "override"


d = Derived(1)
print(d, [fl.name for fl in fields(d)], Derived.__match_args__, Derived.__doc__)
print(Derived(1, "x", 2.0), Derived.__dataclass_fields__["b"].default)


class PlainMixin:
    mixin_attr = "m"


@dataclass
class ThroughPlain(PlainMixin, Base):
    d: int = 4


print(ThroughPlain(1), ThroughPlain.mixin_attr)


class NotADataclass(Base):
    extra: int = 5


@dataclass
class SkipsPlain(NotADataclass):
    e: int = 6


print(SkipsPlain(1), [fl.name for fl in fields(SkipsPlain)])


@dataclass
class TypeOverride(Base):
    a: str = "now a str"


print(TypeOverride(), fields(TypeOverride)[0].type)


@dataclass
class DefaultFromBase:
    x: int = 10


@dataclass
class InheritsDefault(DefaultFromBase):
    x: int


print(InheritsDefault(), InheritsDefault.__doc__)


@dataclass(frozen=True)
class FrozenBase:
    x: int


try:

    @dataclass
    class ThawedChild(FrozenBase):
        y: int

except TypeError as exc:
    print("TypeError:", exc)

try:

    @dataclass(frozen=True)
    class FrozenChild(Point):
        z: int = 0

except TypeError as exc:
    print("TypeError:", exc)


@dataclass(frozen=True)
class FrozenChild(FrozenBase):
    y: int = 0


print(FrozenChild(1, 2), hash(FrozenChild(1, 2)) == hash((1, 2)))


class PlainFrozenSub(FrozenBase):
    pass


pfs = PlainFrozenSub(3)
pfs.other = "ok"
print(pfs, pfs.other)
raises(lambda: setattr(pfs, "x", 9))


@dataclass
class InitFromBase(Base):
    c: int = 0

    def __post_init__(self):
        print("InitFromBase post_init", self)


InitFromBase(1)


class CallsSuperInit(Point):
    def __init__(self, v):
        super().__init__(v, v * 10)


print(CallsSuperInit(2))


@dataclass
class ReprChild(Point):
    z: int = 0

    def __repr__(self):
        return "ReprChild<" + super().__repr__() + ">"


print(ReprChild(1, 2, 3))


# ---------------------------------------------------------------- frozen
section("frozen")


@dataclass(frozen=True)
class Frozen:
    x: int
    y: list = field(default_factory=list)

    def __post_init__(self):
        object.__setattr__(self, "derived", self.x * 2)


fz = Frozen(1)
print(fz, fz.derived, hash(Frozen(1, ())) == hash((1, ())))
raises(lambda: setattr(fz, "x", 2))
raises(lambda: setattr(fz, "new", 2))
raises(lambda: delattr(fz, "x"))
raises(lambda: delattr(fz, "derived"))
print(isinstance(attempt(lambda: setattr(fz, "x", 2)), str))
try:
    fz.x = 5
except FrozenInstanceError as exc:
    print(type(exc).__name__, exc, isinstance(exc, AttributeError))
print(Frozen.__setattr__.__qualname__, Frozen.__delattr__.__qualname__)

try:

    @dataclass(frozen=True)
    class FrozenOwnSetattr:
        x: int

        def __setattr__(self, name, value):
            pass

except TypeError as exc:
    print("TypeError:", exc)


@dataclass(frozen=True)
class FrozenEmpty:
    pass


fe = FrozenEmpty()
raises(lambda: setattr(fe, "a", 1))


# ---------------------------------------------------------------- eq / order
section("eq and order")


@dataclass(order=True)
class Version:
    major: int
    minor: int = 0
    label: str = field(default="", compare=False)


versions = [Version(1, 2, "b"), Version(1, 0), Version(0, 9, "a"), Version(1, 2, "a")]
print(sorted(versions))
print(Version(1) < Version(1, 1), Version(2) <= Version(2), Version(3) > Version(2, 9),
      Version(1) >= Version(1, 1))
print(Version(1, 2, "x") == Version(1, 2, "y"))
print(Version.__lt__(Version(1), 1), Version(1).__ge__("x"))
raises(lambda: Version(1) < 1)
print(Version.__lt__.__qualname__, Version.__ge__.__name__)

try:

    @dataclass(order=True, eq=False)
    class OrderNoEq:
        x: int

except ValueError as exc:
    print("ValueError:", exc)

try:

    @dataclass(order=True)
    class OwnLt:
        x: int

        def __le__(self, other):
            return True

except TypeError as exc:
    print("TypeError:", exc)


@dataclass(eq=False)
class NoEq:
    x: int


print(NoEq(1) == NoEq(1), NoEq.__hash__ is object.__hash__, "__eq__" in NoEq.__dict__)


@dataclass
class OwnEq:
    x: int

    def __eq__(self, other):
        return "custom"


print(OwnEq(1) == OwnEq(2), OwnEq.__hash__)


class SubPoint(Point):
    pass


print(Point(1, 2) == SubPoint(1, 2), SubPoint(1, 2) == SubPoint(1, 2))


@dataclass
class NanHolder:
    v: float


nan = float("nan")
print(NanHolder(nan) == NanHolder(nan), NanHolder(nan) == NanHolder(float("nan")))


# ---------------------------------------------------------------- hash
section("hash")


@dataclass(unsafe_hash=True)
class UnsafeHash:
    a: int
    b: int = field(hash=False)
    c: int = field(compare=False, default=0)
    d: int = field(compare=False, hash=True, default=0)


print(hash(UnsafeHash(1, 2, 3, 4)) == hash((1, 4)), UnsafeHash.__hash__.__qualname__)


@dataclass(frozen=True, eq=False)
class FrozenNoEq:
    a: int


print(FrozenNoEq.__hash__ is object.__hash__)


@dataclass(eq=False, unsafe_hash=True)
class NoEqUnsafe:
    a: int


print(hash(NoEqUnsafe(5)) == hash((5,)))


@dataclass
class ExplicitHash:
    a: int

    def __hash__(self):
        return 42


print(hash(ExplicitHash(1)))

try:

    @dataclass(unsafe_hash=True)
    class ExplicitHashUnsafe:
        a: int

        def __hash__(self):
            return 42

except TypeError as exc:
    print("TypeError:", exc)


@dataclass(frozen=True)
class FrozenExplicitHash:
    a: int

    def __hash__(self):
        return 7


print(hash(FrozenExplicitHash(1)))


@dataclass
class EqAndNoneHash:
    a: int
    __hash__ = None


print(EqAndNoneHash.__hash__)


@dataclass(frozen=True)
class FrozenEqDefined:
    a: int

    def __eq__(self, other):
        return True


print(FrozenEqDefined.__hash__.__qualname__, hash(FrozenEqDefined(3)) == hash((3,)))


# ---------------------------------------------------------------- repr
section("recursive repr")


@dataclass
class Node:
    name: str
    children: list = field(default_factory=list)
    parent: "Node" = field(default=None, repr=False)


root = Node("root")
child = Node("child", parent=root)
root.children.append(child)
root.children.append(root)
print(root)
print(repr(child))


@dataclass
class Pair:
    left: object = None
    right: object = None


a_pair = Pair()
b_pair = Pair(a_pair)
a_pair.right = b_pair
print(a_pair, b_pair)


@dataclass(repr=False)
class NoRepr:
    x: int


print(repr(NoRepr(1)).startswith("<__main__.NoRepr object at"))


@dataclass
class OwnRepr:
    x: int

    def __repr__(self):
        return "own"


print(OwnRepr(1))


class QualnameHolder:
    @dataclass
    class Inner:
        v: int


print(QualnameHolder.Inner(1), QualnameHolder.Inner.__init__.__qualname__)


def make_local():
    @dataclass
    class Local:
        v: int

    return Local


Local = make_local()
print(Local(2), Local.__qualname__)


@dataclass
class FieldReprs:
    s: str = "q'uote"
    f: float = 1.5
    n: object = None


print(FieldReprs(), [FieldReprs()])


# ---------------------------------------------------------------- slots
section("slots")


@dataclass(slots=True)
class Slotted:
    x: int
    y: int = 5
    z: int = field(default=7, init=False)


s = Slotted(1)
print(s, Slotted.__slots__, hasattr(s, "__dict__"), s.z)
print(type(Slotted.__dict__["x"]).__name__, "y" in Slotted.__dict__)
raises(lambda: setattr(s, "nope", 1))
raises(lambda: weakref.ref(s))
print(Slotted.__qualname__, Slotted.__init__.__qualname__, is_dataclass(Slotted))


@dataclass(slots=True, weakref_slot=True)
class WeakSlotted:
    x: int


ws = WeakSlotted(1)
print(WeakSlotted.__slots__, weakref.ref(ws)() is ws)
raises(lambda: make_dataclass("Bad", ["a"], weakref_slot=True))

try:

    @dataclass(slots=True)
    class AlreadySlotted:
        __slots__ = ("x",)
        x: int

except TypeError as exc:
    print("TypeError:", exc)


@dataclass(slots=True)
class SlottedBase:
    a: int


@dataclass(slots=True)
class SlottedDerived(SlottedBase):
    b: int


print(SlottedDerived(1, 2), SlottedDerived.__slots__)


@dataclass(slots=True, frozen=True)
class FrozenSlotted:
    x: int
    y: int = 0


fs = FrozenSlotted(1, 2)
print(fs, hash(fs) == hash((1, 2)), fs.__getstate__())
raises(lambda: setattr(fs, "x", 3))
raises(lambda: setattr(fs, "other", 3))
fs2 = copy.copy(fs)
print(fs2, fs2 == fs, FrozenSlotted.__getstate__.__name__)
fs3 = FrozenSlotted.__new__(FrozenSlotted)
fs3.__setstate__([7, 8])
print(fs3)
print(pickle.loads(pickle.dumps(fs)) == fs)


@dataclass(slots=True)
class SlottedPost:
    a: int
    b: InitVar[int] = 1

    def __post_init__(self, b):
        self.a += b


print(SlottedPost(1, 2), SlottedPost.__slots__)


# ---------------------------------------------------------------- match_args
section("__match_args__")


@dataclass(match_args=False)
class NoMatchArgs:
    x: int


print(hasattr(NoMatchArgs, "__match_args__"))


@dataclass
class OwnMatchArgs:
    x: int
    y: int
    __match_args__ = ("y",)


print(OwnMatchArgs.__match_args__)

match Point(3, 4):
    case Point(x, y):
        print("matched", x, y)

match KwOnlyMarker(1, b=2):
    case KwOnlyMarker(a, b=bb):
        print("matched kw", a, bb)


# ---------------------------------------------------------------- fields / is_dataclass
section("fields / is_dataclass")
print([fl.name for fl in fields(Point)], [fl.name for fl in fields(Point(1))])
raises(lambda: fields(1))
raises(lambda: fields(object))
raises(lambda: fields())
print(is_dataclass(Point), is_dataclass(Point(1)), is_dataclass(1), is_dataclass(object))
print(is_dataclass(SubPoint), is_dataclass(SubPoint(1)), is_dataclass(Point.__dataclass_fields__))
print(dataclasses._is_dataclass_instance(Point), dataclasses._is_dataclass_instance(Point(1)))


# ---------------------------------------------------------------- asdict / astuple
section("asdict / astuple")
Coord = namedtuple("Coord", "lat lon")


@dataclass
class Inner:
    v: int
    tags: list = field(default_factory=list)


@dataclass
class Outer:
    inner: Inner
    items: list
    mapping: dict
    pair: tuple
    coord: Coord
    dd: defaultdict
    od: OrderedDict
    obj: object = None


inner = Inner(1, ["t"])
outer = Outer(
    inner,
    [Inner(2), 3],
    {"k": Inner(4), Inner(5).v: (Inner(6),)},
    (Inner(7), "x"),
    Coord(Inner(8), 9),
    defaultdict(list, {"a": [Inner(10)]}),
    OrderedDict(z=Inner(11)),
    {1, 2},
)
d = asdict(outer)
print(d)
print(type(d["coord"]).__name__, type(d["dd"]).__name__, d["dd"].default_factory, type(d["od"]).__name__)
d["inner"]["tags"].append("changed")
print(inner.tags, d["obj"] is outer.obj, d["obj"] == outer.obj)
t = astuple(outer)
print(t)
print(asdict(outer, dict_factory=OrderedDict)["inner"])
print(astuple(outer, tuple_factory=list)[0])
print(asdict(Point(1, 2), dict_factory=lambda pairs: sorted(pairs, reverse=True)))
raises(lambda: asdict(Point))
raises(lambda: asdict(1))
raises(lambda: astuple([1]))
raises(lambda: asdict(Point(1), {}))
print(asdict(WithInitVar(2)), astuple(WithClassVar(1)))
print(dataclasses._asdict_inner([Point(1), (2,)], dict))
print(dataclasses._astuple_inner({"k": Point(1)}, tuple))


class ListSub(list):
    pass


@dataclass
class HoldsListSub:
    v: ListSub


print(asdict(HoldsListSub(ListSub([Point(1)]))), type(asdict(HoldsListSub(ListSub([1])))["v"]).__name__)


# ---------------------------------------------------------------- replace
section("replace")
p1 = Point(1, 2)
p2 = replace(p1, y=5)
print(p2, p1, p2 is not p1)
print(replace(p1))
raises(lambda: replace(p1, z=3))
raises(lambda: replace(Point))
raises(lambda: replace(p1, 1))
print(replace(Frozen(1), x=3))
print(replace(WithFields(1), a=2))
raises(lambda: replace(WithFields(1), d=2))


@dataclass
class ReqInitVar:
    x: int
    delta: InitVar[int]

    def __post_init__(self, delta):
        self.x += delta


riv = ReqInitVar(1, 2)
print(riv, replace(riv, delta=10))
raises(lambda: replace(riv))
print(replace(WithInitVar(2), x=1))
print(replace(riv, obj=None) if False else "skip")
raises(lambda: replace(obj=riv))


# ---------------------------------------------------------------- make_dataclass
section("make_dataclass")
MD = make_dataclass(
    "MD",
    ["a", ("b", int), ("c", List[int], field(default_factory=list)), ["d", str, "dee"]],
    namespace={"double": lambda self: self.b * 2, "CONST": 1},
    order=True,
)
md = MD(1, 2)
print(md, md.double(), MD.CONST, MD.__module__, MD.__qualname__, MD.__doc__)
print(MD.__annotations__, MD(1, 2) < MD(1, 3))
print(make_dataclass("Mod", [], module="some.where").__module__)
print(make_dataclass("NoMod", [], module=None).__module__)
FrozenMD = make_dataclass("FrozenMD", [("w", int)], frozen=True, bases=(FrozenBase,))
print(FrozenMD(1, 2), FrozenMD.__mro__[1].__name__)
SlotMD = make_dataclass("SlotMD", [("x", int)], slots=True, kw_only=True)
print(SlotMD(x=3), SlotMD.__slots__)
raises(lambda: make_dataclass("Bad", [("1x", int)]))
raises(lambda: make_dataclass("Bad", [("class", int)]))
raises(lambda: make_dataclass("Bad", [("a", int), ("a", str)]))
raises(lambda: make_dataclass("Bad", [("a",)]))
raises(lambda: make_dataclass("Bad", [("a", int, None, 4)]))
raises(lambda: make_dataclass("Bad", [3]))
raises(lambda: make_dataclass("Bad", [(3, int)]))
raises(lambda: make_dataclass("Bad"))
raises(lambda: make_dataclass("Bad", [], bogus=1))
raises(lambda: make_dataclass("Bad", [], order=True, eq=False))


T = typing.TypeVar("T")
GenericMD = make_dataclass("GenericMD", [("value", T)], bases=(typing.Generic[T],))
print(GenericMD(1), GenericMD.__orig_bases__ if hasattr(GenericMD, "__orig_bases__") else None)


# ---------------------------------------------------------------- decorator forms
section("decorator forms")
wrap = dataclass(frozen=True)
print(wrap.__qualname__, wrap.__name__, callable(wrap))
Wrapped = wrap(type("Wrapped", (), {"__annotations__": {"v": int}}))
print(Wrapped(1), Wrapped.__dataclass_params__.frozen)
raises(lambda: wrap())
raises(lambda: dataclass(1, 2))
raises(lambda: dataclass(foo=1))
raises(lambda: dataclass(42))
print(dataclass(None) is not None)
Explicit = dataclasses._process_class(
    type("Explicit", (), {"__annotations__": {"q": int}}),
    True, True, True, False, False, False, True, False, False, False,
)
print(Explicit(1), Explicit.__dataclass_params__)


@dataclass(init=False, repr=False, eq=False)
class Minimal:
    a: int = 1


print("__init__" in Minimal.__dict__, "__repr__" in Minimal.__dict__,
      "__eq__" in Minimal.__dict__, Minimal.__match_args__)


# ---------------------------------------------------------------- abc / extras
section("abc and extras")


class AbstractBase(abc.ABC):
    @abc.abstractmethod
    def area(self):
        ...


@dataclass
class Square(AbstractBase):
    side: int

    def area(self):
        return self.side ** 2


print(Square(3).area(), Square.__abstractmethods__, Square.__doc__)


@dataclass
class StillAbstract(AbstractBase):
    side: int


print(sorted(StillAbstract.__abstractmethods__))
raises(lambda: StillAbstract(1))


try:

    @dataclass
    class FieldWithoutAnnotation:
        a: int
        b = field(default=1)

except TypeError as exc:
    print("TypeError:", exc)


@dataclass
class DefaultFactoryCalls:
    counter = [0]

    def bump():
        DefaultFactoryCalls.counter[0] += 1
        return DefaultFactoryCalls.counter[0]

    value: int = field(default_factory=bump)


print(DefaultFactoryCalls(), DefaultFactoryCalls(), DefaultFactoryCalls(99),
      DefaultFactoryCalls(dataclasses._HAS_DEFAULT_FACTORY))


@dataclass
class CustomSetattr:
    a: int

    def __setattr__(self, name, value):
        print("setattr", name, value)
        super().__setattr__(name, value)


print(CustomSetattr(1))


@dataclass
class WithProperty:
    _x: int = 0

    @property
    def x(self):
        return self._x


print(WithProperty(3).x)

pp = pprint.pformat(Outer(Inner(1), list(range(12)), {"a": 1}, (), Coord(1, 2), defaultdict(int), OrderedDict()), width=40)
print(pp)

print(copy.deepcopy(Point(1, [2])) == Point(1, [2]), copy.copy(p) == p)
print(pickle.loads(pickle.dumps(Point(3, 4))))


@dataclass
class Gen(typing.Generic[T]):
    value: T


print(Gen[int](5), Gen.__parameters__)


# ---------------------------------------------------------------- field reads
# The generated __eq__ / ordering / __hash__ read `self.<field>` through the
# full attribute protocol, also after the class (or a base) changes.
section("field reads after class changes")


@dataclass(unsafe_hash=True, order=True)
class RdPoint:
    x: int
    y: int = 0
    z: str = "s"


rd_a, rd_b = RdPoint(1, 2), RdPoint(1, 2)
print(rd_a == rd_b, rd_a < RdPoint(2), hash(rd_a) == hash((1, 2, "s")))


class RdLoud:
    def __get__(self, obj, objtype=None):
        return 99 if obj is not None else self

    def __set__(self, obj, value):
        obj.__dict__["y"] = value


RdPoint.y = RdLoud()
print(rd_a == RdPoint(1, 5), rd_a.y, hash(rd_a) == hash((1, 99, "s")))
del RdPoint.y
print(rd_a == rd_b, rd_a.y)


@dataclass(eq=False)
class RdProperty(RdPoint):
    @property
    def x(self):
        return -1


rd_q = RdProperty.__new__(RdProperty)
rd_q.__dict__.update(y=2, z="s")
print(RdPoint.__eq__(rd_q, rd_q), hash(rd_q) == hash((-1, 2, "s")))


@dataclass(eq=False)
class RdGetattribute(RdPoint):
    def __getattribute__(self, name):
        if name == "x":
            return 1000
        return object.__getattribute__(self, name)


rd_g1, rd_g2 = RdGetattribute(1), RdGetattribute(2)
print(rd_g1 == rd_g2, rd_g1 < rd_g2, hash(rd_g1) == hash((1000, 0, "s")))


@dataclass
class RdBase:
    pass


@dataclass(unsafe_hash=True)
class RdChild(RdBase):
    v: int


rd_c1, rd_c2, rd_c3 = RdChild(1), RdChild(1), RdChild(2)
print(rd_c1 == rd_c2, rd_c1 == rd_c3)
RdBase.v = property(lambda self: "from-base")
print(rd_c1 == rd_c3, rd_c1.v, hash(rd_c1) == hash(("from-base",)))
del RdBase.v
print(rd_c1 == rd_c3, hash(rd_c1) == hash((1,)))

rd_d = RdPoint(1)
del rd_d.y
raises(lambda: rd_d == RdPoint(1))


@dataclass
class RdOther:
    x: int
    y: int = 0
    z: str = "s"


rd_r = RdOther(1, 2)
print(rd_a == rd_r, rd_r == rd_a)
rd_r.__class__ = RdPoint
print(rd_a == rd_r, rd_r == rd_a)


@dataclass(unsafe_hash=True)
class RdError(Exception):
    code: int
    args: tuple = ()


print(RdError(1) == RdError(1), hash(RdError(1)) == hash((1, ())), RdError(1).args)


class RdFake:
    def __getattribute__(self, name):
        print("RdFake.__getattribute__", name)
        if name == "__class__":
            return RdPoint
        return object.__getattribute__(self, name)


raises(lambda: rd_a == RdFake())


@dataclass
class RdMutableDefault:
    x: int = 0


RdMutableDefault.x = [1]
print(RdMutableDefault(5) == RdMutableDefault(5), RdMutableDefault(5) == RdMutableDefault(6))


# ---------------------------------------------------------------- inspect
section("inspect.signature")
import inspect  # noqa: E402

for target in (Point, Point.__init__, Point(1).__init__, Point.__repr__, Point.__eq__,
               Point(1).__eq__, Annotated, Version.__lt__, Frozen.__setattr__,
               Frozen.__delattr__, UnsafeHash.__hash__, CustomInit, SubPoint,
               Point.__repr__.__wrapped__):
    print(attempt(lambda: str(inspect.signature(target))))
print(inspect.signature(Point).bind(1, y=2).arguments)
print(Point.__init__.__module__, Version.__lt__.__module__, QualnameHolder.Inner.__repr__.__module__)

print("done")
