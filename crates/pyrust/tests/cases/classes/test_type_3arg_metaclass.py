"""3-argument ``type(name, bases, ns)`` / ``type.__new__`` dispatch through the
most-derived base metaclass (CPython ``type_new`` + ``type_call``)."""

import abc
import enum
import typing


def attempt(label, fn):
    try:
        result = fn()
    except BaseException as exc:
        print(label, "->", type(exc).__name__ + ":", exc)
    else:
        print(label, "->", result)


class Meta(type):
    def __new__(mcls, name, bases, ns, **kw):
        print("Meta.__new__", mcls.__name__, name, sorted(kw))
        return super().__new__(mcls, name, bases, ns, **kw)

    def __init__(cls, name, bases, ns, **kw):
        print("Meta.__init__", cls.__name__, name, sorted(kw))
        super().__init__(name, bases, ns)


class Base(metaclass=Meta):
    def __init_subclass__(cls, **kw):
        print("init_subclass", cls.__name__, sorted(kw))


print("--- type() dispatches to Meta.__new__ and Meta.__init__")
Sub = type("Sub", (Base,), {"x": 1})
print(type(Sub) is Meta, Sub.x, Sub.__name__, Sub.__bases__ == (Base,))

print("--- keyword arguments reach __new__, __init__ and __init_subclass__")
Sub2 = type("Sub2", (Base,), {}, flag=1)
print(type(Sub2) is Meta)
Sub3 = Meta("Sub3", (Base,), {}, flag=2)
print(type(Sub3) is Meta)

print("--- direct type.__new__: winner dispatches only when it is not the metatype")
Sub4 = type.__new__(type, "Sub4", (Base,), {})
print(type(Sub4) is Meta)
Sub5 = type.__new__(Meta, "Sub5", (Base,), {})
print(type(Sub5) is Meta)
Sub6 = type.__new__(Meta, "Sub6", (), {})
print(type(Sub6) is Meta)

print("--- metaclass without __new__ or __init__")


class PlainMeta(type):
    pass


class PlainBase(metaclass=PlainMeta):
    pass


PlainSub = type("PlainSub", (PlainBase,), {})
print(type(PlainSub) is PlainMeta)


class InitOnlyMeta(type):
    def __init__(cls, name, bases, ns):
        print("InitOnlyMeta.__init__", name)
        super().__init__(name, bases, ns)


class InitOnlyBase(metaclass=InitOnlyMeta):
    pass


InitOnlySub = type("InitOnlySub", (InitOnlyBase,), {})
print(type(InitOnlySub) is InitOnlyMeta)

print("--- most derived metaclass among several bases")


class SubMeta(Meta):
    def __new__(mcls, name, bases, ns, **kw):
        print("SubMeta.__new__", name)
        return super().__new__(mcls, name, bases, ns, **kw)


class WithSubMeta(metaclass=SubMeta):
    pass


Derived = type("Derived", (Base, WithSubMeta), {})
print(type(Derived) is SubMeta)
Derived2 = type("Derived2", (WithSubMeta, Base), {})
print(type(Derived2) is SubMeta)
Derived3 = Meta("Derived3", (WithSubMeta,), {})
print(type(Derived3) is SubMeta)
Derived4 = type.__new__(Meta, "Derived4", (Base, WithSubMeta), {})
print(type(Derived4) is SubMeta)

print("--- metaclass conflicts")


class M1(type):
    pass


class M2(type):
    pass


class OnM1(metaclass=M1):
    pass


class OnM2(metaclass=M2):
    pass


attempt("conflict type()", lambda: type("C", (OnM1, OnM2), {}))
attempt("conflict type.__new__", lambda: type.__new__(type, "C", (OnM1, OnM2), {}))
attempt("conflict M1()", lambda: M1("C", (OnM2,), {}))
attempt("compatible M1()", lambda: type(M1("C", (OnM1,), {})) is M1)

print("--- argument validation")
attempt("name not str", lambda: type(1, (Base,), {}))
attempt("bases list", lambda: type("X", [Base], {}))
attempt("ns list", lambda: type("X", (Base,), []))
attempt("new name", lambda: type.__new__(type, 1, (), {}))
attempt("new bases", lambda: type.__new__(type, "X", [], {}))
attempt("new ns", lambda: type.__new__(type, "X", (), 1))
attempt("new count", lambda: type.__new__(type, "X", ()))
attempt("new cls not type", lambda: type.__new__(1, "X", (), {}))
attempt("new cls not subtype", lambda: type.__new__(int, "X", (), {}))
attempt("non-type base", lambda: type("X", (1,), {}))
attempt("object() base", lambda: type("X", (object(),), {}))


class MroEntries:
    def __mro_entries__(self, bases):
        return (object,)


attempt("mro entries", lambda: type("X", (MroEntries(),), {}))

print("--- ABCMeta bases")


class MyABC(abc.ABC):
    @abc.abstractmethod
    def run(self):
        ...


SubABC = type("SubABC", (MyABC,), {})
print(type(SubABC) is abc.ABCMeta)
attempt("abstract instantiation", lambda: SubABC())
ConcreteABC = type("ConcreteABC", (MyABC,), {"run": lambda self: "ran"})
print(type(ConcreteABC) is abc.ABCMeta, ConcreteABC().run())

print("--- Enum bases")


class Color(enum.Enum):
    RED = 1


attempt("enum subclass", lambda: type("X", (Color,), {}))
attempt("enum subclass with members", lambda: type("X", (Color,), {"BLUE": 2}))

print("--- Protocol and Generic bases")
T = typing.TypeVar("T")


class Proto(typing.Protocol):
    def meth(self) -> int:
        ...


ProtoSub = type("ProtoSub", (Proto,), {"meth": lambda self: 1})
print(type(ProtoSub) is type(Proto), ProtoSub().meth())
attempt("protocol instantiate", lambda: Proto())

attempt("generic alias base", lambda: type("Box", (typing.Generic[T],), {}))
attempt("plain generic base", lambda: type("Plain", (typing.Generic,), {}))
Parametrized = type("Parametrized", (Base,), {"__orig_bases__": (typing.Generic[T],)})
print(type(Parametrized) is Meta, Parametrized.__orig_bases__ == (typing.Generic[T],))
