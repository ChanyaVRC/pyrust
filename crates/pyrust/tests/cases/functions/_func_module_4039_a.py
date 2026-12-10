# Helper module for test_func_type_module_4039.py (#4039): every kind of
# function / class defined in an imported module must report this module's
# `__name__` as `__module__`.
import collections
import dataclasses
import enum
import typing


def g(x):
    return x + 1


lam = lambda: 0  # noqa: E731


def outer():
    def inner():
        return 1

    return inner


def make_closures():
    return [lambda i=i: i for i in range(2)]


def gen():
    yield 1


async def coro():
    return 1


async def agen():
    yield 1


def generic_fn[T](x: T) -> T:
    return x


def kw(a):
    return a


class C:
    def m(self):
        return 1

    @classmethod
    def cm(cls):
        return cls

    @staticmethod
    def sm():
        return 2

    @property
    def prop(self):
        return 3

    class Nested:
        def nm(self):
            return 4


def make_local_class():
    class Local:
        def lm(self):
            return 5

    return Local


D = type("D", (), {})
E = type("E", (C,), {"__module__": "custom_4039"})
DMeth = type("DMeth", (), {"meth": lambda self: 6})


def make_dyn():
    return type("Dyn", (), {})


class NoModule:
    del __module__


NT = collections.namedtuple("NT", "x y")


class TNT(typing.NamedTuple):
    x: int


class Color(enum.Enum):
    RED = 1


FColor = enum.Enum("FColor", "A B")


@dataclasses.dataclass
class DC:
    x: int = 0
