# Issue #3501: `enum` implemented 100% natively in Rust.  Exercises the whole
# CPython 3.12.3 `Lib/enum.py` surface — module namespace, `EnumType` class
# creation (`_EnumDict`, `auto`, `member` / `nonmember`, `_ignore_`,
# `_order_`, `_missing_`, aliases, unhashable values), the functional API,
# `IntEnum` / `StrEnum` / `ReprEnum`, `Flag` / `IntFlag` with every
# `FlagBoundary`, the decorators (`unique`, `verify`, `global_enum`,
# `_simple_enum`), containment, copy / pickle identity, the error paths, and
# interop with the stdlib enums — compared against CPython 3.12.3.
import copy
import enum
import pickle
import types
import warnings
from enum import (
    CONFORM,
    CONTINUOUS,
    EJECT,
    KEEP,
    NAMED_FLAGS,
    STRICT,
    UNIQUE,
    Enum,
    EnumCheck,
    EnumMeta,
    EnumType,
    Flag,
    FlagBoundary,
    IntEnum,
    IntFlag,
    ReprEnum,
    StrEnum,
    auto,
    global_enum,
    member,
    nonmember,
    unique,
    verify,
)


def show(label, func):
    """Print `label` and the result of `func()`, or the exception it raised."""
    try:
        result = func()
    except Exception as exc:  # noqa: BLE001 - parity probe
        print(label, "->", type(exc).__name__, exc)
    else:
        print(label, "->", result)


# ── module surface ───────────────────────────────────────────────────────────
print(enum.__all__)
print(sorted(name for name in vars(enum) if not name.startswith("__")))
print(EnumMeta is EnumType, type(Enum) is EnumType, type(Flag) is EnumType)
print(issubclass(enum.property, types.DynamicClassAttribute))
print(STRICT is FlagBoundary.STRICT, KEEP is FlagBoundary.KEEP, EJECT, CONFORM)
print(repr(STRICT), str(KEEP), FlagBoundary("eject") is EJECT)
print(list(EnumCheck), UNIQUE.value, CONTINUOUS is EnumCheck.CONTINUOUS)
print(repr(enum._not_given), repr(enum._auto_null), repr(auto()), repr(auto(7)))
print([c.__name__ for c in enum._stdlib_enums])
print(IntEnum.__mro__)
print(IntFlag.__mro__)
print(StrEnum.__mro__)
print(Enum.__doc__.strip().splitlines()[0], "|", Flag.__doc__.strip())
print(EnumType.__doc__.strip(), "|", EnumCheck.__doc__.strip())
print(enum._is_dunder("__x__"), enum._is_dunder("__x"), enum._is_sunder("_x_"))
print(enum._is_sunder("__x__"), enum._is_private("Color", "_Color__x"))
print(enum._is_private("Color", "_Color__x__"), enum._is_single_bit(8), enum._is_single_bit(6))
print(enum._high_bit(1), enum._high_bit(0), enum._high_bit(255))
print(enum._is_descriptor(property(lambda s: 1)), enum._is_descriptor(3))
print(repr(enum._dedent("    a\n    b\n  c")))


# ── basic Enum ───────────────────────────────────────────────────────────────
class Color(Enum):
    RED = 1
    GREEN = 2
    BLUE = 3
    CRIMSON = 1  # alias

    def describe(self):
        return f"{self.name}={self.value}"

    @classmethod
    def first(cls):
        return next(iter(cls))

    @staticmethod
    def helper(x):
        return x * 10

    @property
    def lower(self):
        return self.name.lower()

    _private_cache = {}


print(list(Color), len(Color), Color._member_names_)
print(Color.CRIMSON is Color.RED, Color["CRIMSON"], Color(1), Color(Color.BLUE))
print(Color.RED.describe(), Color.first(), Color.helper(4), Color.BLUE.lower)
print(type(Color.__dict__["describe"]).__name__, type(Color.__dict__["lower"]).__name__)
print(Color._private_cache, "_private_cache" in Color._member_map_)
print(dict(Color.__members__))
print(type(Color.__members__).__name__, list(Color.__members__.items())[-1])
print(Color.RED.name, Color.RED.value, Color.RED._name_, Color.RED._value_)
print(Color.RED._sort_order_, Color.BLUE._sort_order_, Color.CRIMSON._sort_order_)
print(Color.RED.__objclass__ is Color, Color._member_type_, Color._value_repr_)
print(Color._use_args_, Color._new_member_ is object.__new__, Color._unhashable_values_)
print(sorted(Color._value2member_map_.items()))
print(repr(Color), str(Color), bool(Color), bool(Color.RED))
print(repr(Color.RED), str(Color.RED), format(Color.RED), f"{Color.GREEN:>10}|")
print(hash(Color.RED) == hash("RED"), Color.RED == Color.RED, Color.RED != Color.BLUE)
print(Color.RED == 1, Color.RED < Color.BLUE if False else "no ordering")
show("order", lambda: Color.RED < Color.BLUE)
print(Color.RED.__reduce_ex__(2), Color.__new__(Color, 2))
print(list(reversed(Color)), [m.name for m in Color.__members__.values()])
print(Color.__signature__(), Enum.__signature__())
print(dir(Color))
print(dir(Color.RED))
print(type(iter(Color)).__name__, type(reversed(Color)).__name__)
show("Color(4)", lambda: Color(4))
show("Color['NOPE']", lambda: Color["NOPE"])
show("Color.name", lambda: Color.name)
show("Color.RED.nope", lambda: Color.RED.nope)
show("Color.RED.name assignment", lambda: setattr(Color.RED, "name", "x"))
show("del Color.RED.value", lambda: delattr(Color.RED, "value"))


# ── containment ──────────────────────────────────────────────────────────────
class Box(Enum):
    LIST = [1, 2]
    DICT = {"k": 1}
    NUM = 3


print(Color.RED in Color, 1 in Color, 4 in Color, "RED" in Color, Box.NUM in Color)
print(3 in Box, Box.LIST in Box, Box._unhashable_values_)
print(Box([1, 2]) is Box.LIST, Box({"k": 1}), Box(3))
show("[1, 2] in Box", lambda: [1, 2] in Box)
show("{} in Color", lambda: {} in Color)
show("Box([9])", lambda: Box([9]))


# ── auto / _generate_next_value_ ─────────────────────────────────────────────
class Auto(Enum):
    A = auto()
    B = auto()
    C = 10
    D = auto()
    E = (auto(), "tag")


print([(m.name, m.value) for m in Auto])


class Custom(Enum):
    def _generate_next_value_(name, start, count, last_values):
        return f"{name}-{start}-{count}-{len(last_values)}"

    X = auto()
    Y = auto()


print([m.value for m in Custom], type(Custom.__dict__["_generate_next_value_"]).__name__)


class Lower(StrEnum):
    ALPHA = auto()
    BETA = auto()
    GAMMA = "explicit"


print([m.value for m in Lower], Lower.ALPHA == "alpha", Lower("beta"))


class Bits(Flag):
    A = auto()
    B = auto()
    C = auto()
    D = auto()


print([m.value for m in Bits])


with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")

    class Mixed(Enum):
        A = "x"
        B = auto()


print(Mixed.B.value, [(w.category.__name__, str(w.message).splitlines()[0]) for w in caught])


# ── member / nonmember / descriptors / sunders ───────────────────────────────
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")

    class Wrapped(Enum):
        A = 1
        f = member(lambda: "called")
        g = nonmember(lambda: "plain")
        h = nonmember(5)
        _ignore_ = ["tmp", "i"]
        tmp = 99
        for i in range(3):
            pass

        @property
        def doubled(self):
            return self.value * 2

        class Inner:
            pass


print([m.name for m in Wrapped], Wrapped.f.value(), Wrapped.g(), Wrapped.h)
print(hasattr(Wrapped, "tmp"), hasattr(Wrapped, "i"), Wrapped.A.doubled)
print(repr(Wrapped.Inner), Wrapped.Inner.value)
print([(w.category.__name__, str(w.message)) for w in caught])


class Ignored(Enum):
    _ignore_ = "skip, other"
    skip = 1
    other = 2
    KEEP_ME = 3


print(list(Ignored), "skip" in Ignored.__dict__)


class Missing(Enum):
    LOW = 1
    HIGH = 10

    @classmethod
    def _missing_(cls, value):
        if isinstance(value, int):
            return cls.HIGH if value > 5 else cls.LOW
        return None


print(Missing(3), Missing(7), Missing(10))
show("Missing('x')", lambda: Missing("x"))


class BadMissing(Enum):
    A = 1

    @classmethod
    def _missing_(cls, value):
        return "not a member"


show("BadMissing(2)", lambda: BadMissing(2))


class RaisingMissing(Enum):
    A = 1

    @classmethod
    def _missing_(cls, value):
        raise KeyError(value)


try:
    RaisingMissing(5)
except KeyError as exc:
    print("KeyError", exc, type(exc.__context__).__name__, exc.__context__)


class Ordered(Enum):
    _order_ = "A B C"
    A = 1
    B = 2
    C = 3
    ALIAS = 1


print(list(Ordered), "_order_" in Ordered.__dict__)


# ── tuple values / __new__ / __init__ ────────────────────────────────────────
class Planet(Enum):
    MERCURY = (3.303e23, 2.4397e6)
    EARTH = (5.976e24, 6.37814e6)

    def __init__(self, mass, radius):
        self.mass = mass
        self.radius = radius

    @property
    def gravity(self):
        return round(6.673e-11 * self.mass / (self.radius * self.radius), 2)


print(Planet.EARTH.value, Planet.EARTH.mass, Planet.EARTH.gravity)
print(Planet((5.976e24, 6.37814e6)) is Planet.EARTH)


class Coord(bytes, Enum):
    def __new__(cls, value, label):
        obj = bytes.__new__(cls, [value])
        obj._value_ = value
        obj.label = label
        return obj

    PX = (0, "P.X")
    PY = (1, "P.Y")


print(Coord.PX, Coord.PY.label, Coord(1) is Coord.PY, Coord.PX.value)
print(Coord._use_args_, Coord._member_type_, "__new_member__" in Coord.__dict__)


class Point(tuple, Enum):
    ORIGIN = (0, 0)
    UNIT = (1, 1)


print(Point.ORIGIN, Point.UNIT.value, Point.UNIT[0], Point((1, 1)) is Point.UNIT)


class Weekday(int, Enum):
    MON = 1
    TUE = 2


print(Weekday.MON + 1, repr(Weekday.TUE), str(Weekday.TUE), format(Weekday.MON, ">8"))
show("format(Weekday.MON, '03d')", lambda: format(Weekday.MON, "03d"))
print(Weekday._member_type_, Weekday.__format__ is Enum.__format__)


# ── IntEnum / StrEnum / ReprEnum ─────────────────────────────────────────────
class Status(IntEnum):
    OK = 200
    MOVED = 301
    NOT_FOUND = 404


print(Status.OK, repr(Status.OK), str(Status.OK), f"{Status.OK}", f"{Status.OK:x}")
print(Status.OK + 1, Status.OK == 200, Status(404), Status.OK < Status.MOVED)
print(sorted([Status.NOT_FOUND, Status.OK]), int(Status.MOVED), hash(Status.OK) == hash(200))
print({200: "ok"}[Status.OK], Status.OK.real, Status.NOT_FOUND.bit_length())
print(IntEnum.__str__ is int.__repr__, IntEnum.__format__ is int.__format__)
print(Status.__dict__.get("__str__"), "__repr__" in IntEnum.__dict__)


class Shade(StrEnum):
    LIGHT = "light"
    DARK = "dark"


print(Shade.LIGHT, repr(Shade.DARK), Shade.LIGHT.upper(), Shade.DARK + "!", len(Shade.LIGHT))
print(f"{Shade.LIGHT:>8}|", "%s" % Shade.DARK, Shade("dark") is Shade.DARK)
show("StrEnum int", lambda: StrEnum("Bad", {"A": 1}))
show("StrEnum 3 args", lambda: StrEnum("Ok", {"A": ("ab", "utf-8", "strict")}).A)


class Num(float, ReprEnum):
    PI = 3.14


print(Num.PI, repr(Num.PI), str(Num.PI), f"{Num.PI:.1f}")


# ── functional API ───────────────────────────────────────────────────────────
Animal = Enum("Animal", "ANT BEE CAT")
print(list(Animal), Animal.__module__, Animal.__qualname__)
Animal2 = Enum("Animal2", "ant, bee cat", start=10)
print([(m.name, m.value) for m in Animal2])
Animal3 = Enum("Animal3", ["X", "Y"])
print(list(Animal3))
Animal4 = Enum("Animal4", [("X", 5), ("Y", 7)], module="zoo", qualname="Outer.Animal4")
print(list(Animal4), Animal4.__module__, Animal4.__qualname__)
Animal5 = Enum("Animal5", {"Z": "z", "W": "w"})
print(list(Animal5))
Typed = Enum("Typed", "A B", type=int)
print(Typed.A + 1, Typed.__mro__[1].__name__, repr(Typed.B))
FlagF = Flag("FlagF", "R W X")
print([(m.name, m.value) for m in FlagF], FlagF.R | FlagF.X)
IntFlagF = IntFlag("IntFlagF", "P Q", boundary=STRICT)
print(list(IntFlagF), IntFlagF._boundary_)
Empty = Enum("Empty", ())
print(list(Empty), len(Empty))
Lowered = StrEnum("Lowered", "ONE TWO")
print(list(Lowered))
show("Enum('NoNames')", lambda: Enum("NoNames"))
print(Color(2, ) if False else Enum._create_.__name__ if hasattr(Enum._create_, "__name__") else "")


# ── Flag / IntFlag ───────────────────────────────────────────────────────────
class Perm(Flag):
    R = 4
    W = 2
    X = 1
    RWX = 7
    NONE = 0


rw = Perm.R | Perm.W
print(list(Perm), Perm._member_names_, Perm._flag_mask_, Perm._singles_mask_, Perm._all_bits_)
print(repr(rw), str(rw), rw.name, rw.value, len(rw), list(rw), bool(rw), bool(Perm.NONE))
print(Perm.R in rw, Perm.X in rw, Perm.NONE in rw, rw in Perm.RWX)
print(repr(rw & Perm.R), repr(rw ^ Perm.RWX), repr(~Perm.R), repr(~Perm.RWX), repr(~Perm.NONE))
print(Perm(6) is rw, Perm(7) is Perm.RWX, repr(Perm(0)), Perm["RWX"])
print(Perm.RWX.name, list(Perm.RWX), len(Perm.RWX), [m.name for m in Perm.R | Perm.X])
print(type(iter(rw)).__name__, (~Perm.R)._inverted_ if False else "inv", Perm.R._inverted_)
print(dir(Perm.R))
show("Perm(8)", lambda: Perm(8))
show("Perm(-1)", lambda: Perm(-1))
show("Perm('x')", lambda: Perm("x"))
show("Perm.R | 1", lambda: Perm.R | 1)
show("1 in Perm.R", lambda: 1 in Perm.R)
show("Perm.R in Color", lambda: Perm.R in Color)


class Unordered(Flag):
    C = 4
    A = 1
    B = 2


print(list(Unordered), list(Unordered.C | Unordered.A), "_iter_member_" in Unordered.__dict__)
print("_iter_member_" in Perm.__dict__, Unordered.C._sort_order_, Unordered.B._sort_order_)


class FS(Flag, boundary=STRICT):
    A = 1
    B = 2


class FC(Flag, boundary=CONFORM):
    A = 1
    B = 2


class FE(Flag, boundary=EJECT):
    A = 1
    B = 2


class FK(Flag, boundary=KEEP):
    A = 1
    B = 2


for cls in (FS, FC, FE, FK):
    print(cls.__name__, cls._boundary_)
    for value in (3, 4, 7, -1, -2, 0):
        show(f"  {cls.__name__}({value})", lambda: repr(cls(value)))
    show(f"  ~{cls.__name__}.A", lambda: repr(~cls.A))


class Wide(Flag):
    A = 1
    C = 4


show("Wide(2)", lambda: Wide(2))
show("Wide(5)", lambda: repr(Wide(5)))


class Option(IntFlag):
    READ = 1
    WRITE = 2
    EXEC = 4


opt = Option.READ | Option.WRITE
print(opt, repr(opt), str(opt), int(opt), opt == 3, opt + 1, f"{opt:b}", f"{opt}")
print(repr(Option.READ | 8), repr(Option(9)), repr(~Option.READ), repr(Option(-1)))
print(repr(2 | Option.READ), repr(Option.READ & 3), repr(5 ^ Option.EXEC), Option.READ in opt)
print(repr(Option(0)), Option(0).name, bool(Option(0)), list(Option(7)), len(Option(7)))
print(Option.__or__ is Flag.__or__, Option.__ror__ is Flag.__or__, Option._boundary_)
print(Option.__str__ is int.__repr__, Option.__repr__ is Flag.__repr__)
print(dir(Option.READ) == sorted(dir(Option.READ)), "bit_length" in dir(Option))
print(hash(Option.READ) == hash("READ"), Option.READ.__hash__ is Enum.__hash__)


# ── show_flag_values / bin ───────────────────────────────────────────────────
print(enum.show_flag_values(13), enum.show_flag_values(0), enum.show_flag_values(Perm.RWX))
show("show_flag_values(-1)", lambda: enum.show_flag_values(-1))
for value in (0, 1, 5, 10, -1, -11, 255, -256):
    print(value, enum.bin(value), enum.bin(value, 8), enum.bin(value, 2))
print(list(enum._iter_bits_lsb(22)), type(enum._iter_bits_lsb(1)).__name__)


# ── unique / verify ──────────────────────────────────────────────────────────
@unique
class Single(Enum):
    A = 1
    B = 2


print(list(Single))
show("unique aliases", lambda: unique(Color))


@verify(UNIQUE, CONTINUOUS)
class Seq(IntEnum):
    A = 1
    B = 2
    C = 3


print(list(Seq))
show("verify UNIQUE", lambda: verify(UNIQUE)(Color))
show("verify CONTINUOUS enum", lambda: verify(CONTINUOUS)(Enum("Gap", [("A", 1), ("B", 4), ("C", 7)])))
show("verify CONTINUOUS flag", lambda: verify(CONTINUOUS)(Flag("FGap", [("A", 1), ("B", 8)])))
show("verify CONTINUOUS ok flag", lambda: list(verify(CONTINUOUS)(Flag("FOk", [("A", 1), ("B", 2)]))))
show("verify NAMED_FLAGS", lambda: verify(NAMED_FLAGS)(Flag("NF", [("A", 1), ("B", 2), ("ABC", 7)])))
show(
    "verify NAMED_FLAGS 2",
    lambda: verify(NAMED_FLAGS)(Flag("NF2", [("A", 1), ("X", 9), ("Y", 17)])),
)
show("verify non-enum", lambda: verify(UNIQUE)(int))
show("verify ok", lambda: verify(NAMED_FLAGS, UNIQUE)(Perm))


# ── global_enum / _simple_enum ───────────────────────────────────────────────
@global_enum
class Region(Enum):
    NORTH = 1
    SOUTH = 2


print(repr(NORTH), str(SOUTH), Region.NORTH is NORTH, repr(Region.SOUTH))


@global_enum
class GFlag(Flag):
    GA = 1
    GB = 2
    GC = 4


print(repr(GA), repr(GA | GB), str(GA | GC), repr(GFlag(0)), str(GFlag(0)))


@global_enum
class GInt(IntEnum):
    GI = 1


print(repr(GI), str(GI))


@enum._simple_enum(IntEnum)
class Simple:
    "simple doc"
    ONE = 1
    TWO = 2
    UNO = 1

    def double(self):
        return self * 2


print(list(Simple), Simple.UNO is Simple.ONE, Simple.TWO.double(), Simple.__doc__)
print(type(Simple.__dict__["ONE"]).__name__, Simple.ONE._sort_order_, Simple._member_names_)


class CheckedSimple(IntEnum):
    "simple doc"
    ONE = 1
    TWO = 2
    UNO = 1

    def double(self):
        return self * 2


show("_test_simple_enum", lambda: enum._test_simple_enum(CheckedSimple, Simple))


@enum._simple_enum(Flag, boundary=KEEP)
class SimpleFlag:
    A = 1
    B = 2
    AB = 3


print(list(SimpleFlag), SimpleFlag._boundary_, repr(SimpleFlag(7)), SimpleFlag._flag_mask_)


# ── errors in class creation ─────────────────────────────────────────────────
def define(source):
    namespace = {
        "Enum": Enum,
        "Flag": Flag,
        "IntEnum": IntEnum,
        "ReprEnum": ReprEnum,
        "auto": auto,
        "nonmember": nonmember,
        "Color": Color,
    }
    preset = set(namespace) | {"__builtins__"}
    try:
        exec(source, namespace)
    except Exception as exc:  # noqa: BLE001 - parity probe
        print(type(exc).__name__, exc)
    else:
        print("defined", [k for k in namespace if k not in preset])


define("class D(Color):\n    X = 9")
define("class D(Enum):\n    A = 1\n    A = 2")
define("class D(Enum):\n    A = 1\n    def A(self): pass")
define("class D(Enum):\n    A = nonmember(3)\n    A = 1")
define("class D(Enum):\n    _bogus_ = 1")
define("class D(Enum):\n    mro = 1")
define("class D(Enum):\n    _order_ = 'B A'\n    A = 1\n    B = 2")
define("class D(Enum):\n    A = auto()\n    def _generate_next_value_(*a): return 1")
define("class D(Enum):\n    A = 1\n    _ignore_ = 'A'")
define("class D(int, str, Enum):\n    A = 1")
define("class D(Enum, int):\n    A = 1")
define("class D(ReprEnum):\n    A = 1")
define("class D(Enum):\n    A = 1\n    del A\n    A = 2")
define("class Base(Enum):\n    def hello(self): return 1\nclass D(Base):\n    A = 1")

show("reassign member", lambda: setattr(Color, "RED", 5))
show("delete member", lambda: delattr(Color, "RED"))
Color.extra_attr = "ok"
print(Color.extra_attr)
del Color.extra_attr
print(hasattr(Color, "extra_attr"))
show("delete missing", lambda: delattr(Color, "nothing_here"))
show("_EnumDict update", lambda: (lambda d: (d.update({"A": 1}, B=2), dict(d), list(d._member_names))[1:])(
    (lambda d: (setattr(d, "_cls_name", "T"), setattr(d, "_generate_next_value", None), d)[2])(enum._EnumDict())
))
show("EnumType with plain dict", lambda: EnumType("P", (Enum,), {}))


# ── copy / deepcopy / pickle identity ────────────────────────────────────────
samples = [Color.RED, Color.CRIMSON, Status.OK, Shade.DARK, Perm.R, rw, Perm(0), opt, Option(9), Seq.B]
print([copy.copy(m) is m for m in samples])
print([copy.deepcopy(m) is m for m in samples])
for proto in range(pickle.HIGHEST_PROTOCOL + 1):
    print(proto, [pickle.loads(pickle.dumps(m, proto)) is m for m in samples])
print(pickle.loads(pickle.dumps(Color)) is Color)
print(Color.RED.__reduce_ex__(4), Perm.R.__reduce_ex__(4), Shade.DARK.__reduce_ex__(4))


class ByName(Enum):
    __reduce_ex__ = enum.pickle_by_enum_name
    ONE = 1


print(ByName.ONE.__reduce_ex__(4), pickle.loads(pickle.dumps(ByName.ONE)) is ByName.ONE)
Unpicklable = Enum("Unpicklable", "A", module=None)
print(Unpicklable.__module__)


# ── subclassing / __init_subclass__ ──────────────────────────────────────────
class Registry(Enum):
    def __init_subclass__(cls, **kwargs):
        super().__init_subclass__(**kwargs)
        print("init_subclass", cls.__name__, list(cls))


class Registered(Registry):
    A = 1
    B = 2


class Labelled(Enum):
    def __init__(self, value):
        self.label = f"<{value}>"


class LabelledChild(Labelled):
    X = 1


print(LabelledChild.X.label, LabelledChild.X.value)


# ── stdlib interop ───────────────────────────────────────────────────────────
import http
import re
import signal
import socket

print(repr(http.HTTPStatus.OK), http.HTTPStatus(404).phrase, http.HTTPStatus.OK.is_success)
print(isinstance(http.HTTPStatus.OK, IntEnum), http.HTTPStatus.OK == 200, str(http.HTTPStatus.OK))
print(repr(http.HTTPMethod.GET), isinstance(http.HTTPMethod.GET, StrEnum))
print(repr(signal.Signals.SIGINT), isinstance(signal.SIGINT, IntEnum), int(signal.SIGINT))
print(signal.Signals(2) is signal.SIGINT, signal.Signals["SIGTERM"].value, type(signal.SIGINT).__name__)
print(repr(socket.AF_INET), socket.AddressFamily.AF_INET.value == socket.AF_INET, socket.AF_INET.name)
print(isinstance(socket.SOCK_STREAM, IntEnum), isinstance(socket.AI_PASSIVE, IntFlag))
print(int(re.IGNORECASE | re.MULTILINE), bool(re.I & re.I), re.compile("a", re.I).match("A") is not None)
