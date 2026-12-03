"""CPython 3.12.3 parity: opaque `types.*Type` objects are real classes, and
`types.UnionType` / `typing.Union` / `typing.Optional` / `TypeVar` behave like
CPython (issue #3753, milestones M53 and M40)."""

import collections.abc as abc
import copy
import functools
import pickle
import sys
import types
import typing
from typing import List, Optional, TypeVar, Union, get_args, get_origin


def show(label, fn):
    try:
        result = fn()
    except Exception as exc:  # noqa: BLE001 - the error text is the parity surface
        print(label, "!!", type(exc).__name__ + ":", exc)
    else:
        print(label, "->", repr(result))


# ── M53: the opaque runtime types are real `type` instances ──────────────────

OPAQUE = [
    "BuiltinFunctionType",
    "BuiltinMethodType",
    "MethodDescriptorType",
    "WrapperDescriptorType",
    "MethodWrapperType",
    "ClassMethodDescriptorType",
    "GetSetDescriptorType",
    "MemberDescriptorType",
    "GeneratorType",
    "CoroutineType",
    "AsyncGeneratorType",
    "CodeType",
    "CellType",
    "FrameType",
    "TracebackType",
    "UnionType",
]

for name in OPAQUE:
    T = getattr(types, name)
    print(
        name,
        isinstance(T, type),
        repr(T),
        T.__name__,
        T.__qualname__,
        T.__module__,
        issubclass(T, object),
        T.__mro__,
        T.__bases__,
        type(T) is type,
        T in object.__subclasses__(),
        callable(T),
        sep=" | ",
    )
    try:
        class Sub(T):
            pass
    except TypeError as exc:
        print("   subclass:", exc)
    try:
        types.new_class("Sub", (T,))
    except TypeError as exc:
        print("   new_class:", exc)
    try:
        setattr(T, "parity_attr", 1)
    except TypeError as exc:
        print("   setattr:", exc)

for name in [
    "BuiltinFunctionType",
    "MethodDescriptorType",
    "WrapperDescriptorType",
    "MethodWrapperType",
    "ClassMethodDescriptorType",
    "GetSetDescriptorType",
    "MemberDescriptorType",
    "GeneratorType",
    "CoroutineType",
    "AsyncGeneratorType",
    "FrameType",
    "UnionType",
]:
    T = getattr(types, name)
    show(name + "()", lambda: T())
    show(name + "(1, 2)", lambda: T(1, 2))

print(types.BuiltinMethodType is types.BuiltinFunctionType)
print(type([].append) is type(len))
print(type(len) is types.BuiltinFunctionType)
print(type(print) is types.BuiltinFunctionType, type("a".upper) is types.BuiltinMethodType)
print(type(str.upper) is types.MethodDescriptorType)
print(type(int.__add__) is types.WrapperDescriptorType)
print(type((1).__add__) is types.MethodWrapperType)
print(type(dict.__dict__["fromkeys"]) is types.ClassMethodDescriptorType)
print(type(type(len)) is type, type(types.UnionType) is type)
print(isinstance(len, types.BuiltinFunctionType), isinstance(len, type(len)))
print(isinstance([].append, types.BuiltinMethodType))
print(isinstance(len, (int, type(len))), isinstance(len, int | type(len)))
print(isinstance(str.upper, types.BuiltinFunctionType))
print(isinstance(lambda: 0, types.BuiltinFunctionType), isinstance(int, types.BuiltinFunctionType))
print(isinstance(len, types.BuiltinFunctionType | types.FunctionType))
print(isinstance(lambda: 0, types.BuiltinFunctionType | types.FunctionType))
print({types.GeneratorType: "g", types.BuiltinFunctionType: "b"}[type(len)])
print(types.BuiltinFunctionType | int, types.UnionType | None)
print(issubclass(type(len), abc.Callable), issubclass(types.MethodDescriptorType, abc.Callable))
print(issubclass(types.UnionType, abc.Hashable), isinstance(int | str, abc.Hashable))


def gen():
    yield 1


async def coro():
    return 1


async def agen():
    yield 1


g = gen()
c = coro()
a = agen()
print(type(g) is types.GeneratorType, isinstance(g, types.GeneratorType))
print(type(x for x in []) is types.GeneratorType)
print(isinstance(g, abc.Generator), isinstance(g, abc.Iterator))
print(issubclass(types.GeneratorType, abc.Generator))
print(type(c) is types.CoroutineType, isinstance(c, abc.Coroutine), isinstance(c, abc.Awaitable))
print(type(a) is types.AsyncGeneratorType, isinstance(a, abc.AsyncGenerator))
c.close()
print(types.GeneratorType.send(gen(), None), types.GeneratorType.__next__(gen()))
fresh = gen()
print(types.GeneratorType.__iter__(fresh) is fresh, hasattr(types.GeneratorType, "close"))

print(type(sys._getframe()) is types.FrameType, isinstance(sys._getframe(), types.FrameType))
print(type(gen.__code__) is types.CodeType, isinstance(gen.__code__, types.CodeType))
try:
    1 / 0
except ZeroDivisionError as exc:
    tb = exc.__traceback__
print(type(tb) is types.TracebackType, isinstance(tb, types.TracebackType))
show("TracebackType()", lambda: types.TracebackType())
show("TracebackType ok", lambda: types.TracebackType(None, sys._getframe(), 0, 5).tb_lineno)
show(
    "TracebackType kw",
    lambda: types.TracebackType(
        tb_next=None, tb_frame=sys._getframe(), tb_lasti=0, tb_lineno=7
    ).tb_lineno,
)
show("TracebackType next", lambda: types.TracebackType(3, sys._getframe(), 0, 5))
show("TracebackType frame", lambda: types.TracebackType(None, 3, 0, 5))
show("CodeType()", lambda: types.CodeType())
show("CodeType(1)", lambda: types.CodeType(1))


def outer():
    x = 1

    def inner():
        return x

    return inner


cell = outer().__closure__[0]
print(type(cell) is types.CellType, isinstance(cell, types.CellType))
show("CellType(5)", lambda: types.CellType(5).cell_contents)
show("CellType() empty", lambda: types.CellType().cell_contents)
show("CellType(1, 2)", lambda: types.CellType(1, 2))
show("CellType(x=1)", lambda: types.CellType(x=1))


@functools.singledispatch
def dispatch(value):
    return "base"


@dispatch.register
def _(value: types.GeneratorType):
    return "generator"


@dispatch.register
def _(value: types.BuiltinFunctionType):
    return "builtin"


print(dispatch(gen()), dispatch(len), dispatch(3))

# ── M53: types.UnionType instances ────────────────────────────────────────────

T1 = TypeVar("T1")
T2 = TypeVar("T2")
T3 = TypeVar("T3")
T4 = TypeVar("T4")
U = int | str

show("repr", lambda: U)
show("type", lambda: type(U))
show("isinstance UnionType", lambda: isinstance(U, types.UnionType))
show("__args__", lambda: U.__args__)
show("__parameters__", lambda: U.__parameters__)
show("__parameters__ T", lambda: (list[T1] | int).__parameters__)
show("__parameters__ two", lambda: (dict[T1, T2] | list[T1]).__parameters__)
show("__module__", lambda: U.__module__)
show("__doc__", lambda: types.UnionType.__doc__)
show("no __name__", lambda: getattr(U, "__name__", "<none>"))
show("getitem", lambda: (list[T1] | int)[str])
show("getitem method", lambda: (list[T1] | int).__getitem__(bytes))
show("getitem two", lambda: (dict[T1, T2] | None)[str, bytes])
show("getitem few", lambda: (dict[T1, T2] | None)[str])
show("getitem many", lambda: (list[T1] | int)[str, int])
show("getitem not generic", lambda: U[int])
show("UnionType[int]", lambda: types.UnionType[int])
show("flatten", lambda: ((int | str) | float).__args__)
show("dedup", lambda: (int | int) is int)
show("dedup args", lambda: (int | str | int).__args__)
show("dedup alias", lambda: list[int] | list[int])
show("keep aliases", lambda: list[int] | list[str])
show("none", lambda: (int | None).__args__)
show("none repr", lambda: int | None)
show("None | int", lambda: None | int)
show("eq order", lambda: (int | str) == (str | int))
show("ne", lambda: (int | str) != (int | float))
show("eq other", lambda: U == 3)
show("lt", lambda: U < U)
show("__eq__ 3", lambda: U.__eq__(3))
show("__eq__ U", lambda: U.__eq__(str | int))
show("__ne__ U", lambda: U.__ne__(str | int))
show("__eq__ Union", lambda: U.__eq__(Union[int, str]))
show("__ne__ Union", lambda: U.__ne__(Union[int, str]))
show("__hash__", lambda: U.__hash__() == hash(U))
show("hash order", lambda: hash(int | str) == hash(str | int))
show("hash alias member", lambda: hash(int | list[int]) == hash(list[int] | int))
show("__or__", lambda: U.__or__(float))
show("__ror__", lambda: U.__ror__(float))
show("__or__ 3", lambda: U.__or__(3))
show("__or__ None", lambda: U.__or__(None))
show("__or__()", lambda: U.__or__())
show("UnionType.__or__(3, int)", lambda: types.UnionType.__or__(3, int))
show("| 3", lambda: U | 3)
show("int | 3", lambda: int | 3)
show("isinstance", lambda: (isinstance(3, U), isinstance(3.0, U), issubclass(bool, U)))
show("__instancecheck__", lambda: U.__instancecheck__(3))
show("__subclasscheck__", lambda: U.__subclasscheck__(bool))
show("deepcopy", lambda: copy.deepcopy(U) == U)
show("copy", lambda: copy.copy(U) == U)
show("pickle", lambda: pickle.loads(pickle.dumps(U)) == U)
show("get_origin", lambda: get_origin(int | str))
show("get_origin is", lambda: get_origin(int | str) is types.UnionType)
show("get_args", lambda: get_args(int | str))
show("list[int] | int", lambda: type(list[int] | int))
show("U | list[int]", lambda: U | list[int])
show("U | None | None", lambda: (int | None) | None)

# ── M40: Union / Optional / UnionType interplay ─────────────────────────────

show("U == Union", lambda: (int | str) == Union[int, str])
show("Union == U", lambda: Union[int, str] == (int | str))
show("U == Union order", lambda: (str | int) == Union[int, str])
show("hash U Union", lambda: hash(int | str) == hash(Union[int, str]))
show("hash U Union order", lambda: hash(int | str) == hash(Union[str, int]))
show("dict lookup", lambda: {(int | str): 1}[Union[str, int]])
show("dict lookup Optional", lambda: {Optional[int]: "a"}[int | None])
show("set dedup", lambda: len({int | str, Union[str, int], str | int}))
show("in list", lambda: (int | str) in [Union[str, int]])
show("U == Optional", lambda: (int | None) == Optional[int])
show("hash U Optional", lambda: hash(int | None) == hash(Optional[int]))
show("U != Union", lambda: (int | str) != Union[int, float])
show("Union == U alias", lambda: Union[List[int], str] == (List[int] | str))
show("U == Union alias", lambda: (list[int] | str) == Union[list[int], str])
show("Union eq Literal", lambda: Union[int, str] == typing.Literal[1])
show("get_origin Union", lambda: get_origin(Union[int, str]))
show("get_origin Optional", lambda: get_origin(Optional[int]))
show("get_origin Union is", lambda: get_origin(Optional[int]) is Union)
show("get_args Optional", lambda: get_args(Optional[int]))
show("get_args Union", lambda: get_args(Union[int, str]))

show("type Optional", lambda: type(Optional[int]).__name__)
show("type Union", lambda: type(Union[int, str]))
show("type Union module", lambda: type(Union[int, str]).__module__)
show("type Union qualname", lambda: type(Union[int, str]).__qualname__)
show("type T | int", lambda: type(T1 | int))
show("type List | int", lambda: type(List[int] | int))
show("isinstance GenericAlias", lambda: isinstance(Union[int, str], types.GenericAlias))
show("isinstance _GenericAlias", lambda: isinstance(Optional[int], typing._GenericAlias))
show("isinstance _UnionGenericAlias", lambda: isinstance(Union[int, str], typing._UnionGenericAlias))
show("U not _UnionGenericAlias", lambda: isinstance(int | str, typing._UnionGenericAlias))
show("_UnionGenericAlias subclass", lambda: issubclass(typing._UnionGenericAlias, typing._GenericAlias))
show("Union __class__", lambda: Union[int, str].__class__)
show("Union repr", lambda: Union[int, str])
show("Optional repr", lambda: Optional[int])
show("Union None repr", lambda: Union[int, None])
show("Union None first repr", lambda: Union[None, int])
show("Union three none", lambda: Union[int, str, None])
show("Optional Union", lambda: Optional[Union[int, str]])
show("Union nested Optional", lambda: Union[int, Optional[str]])
show("Union __origin__", lambda: Union[int, str].__origin__)
show("Union __args__", lambda: Union[int, str].__args__)
show("Union __parameters__", lambda: Union[int, T1].__parameters__)
show("Union eq order", lambda: Union[int, str] == Union[str, int])
show("Union hash order", lambda: hash(Union[int, str]) == hash(Union[str, int]))
show("Union[int]", lambda: Union[int] is int)
show("Union[int, int]", lambda: Union[int, int] is int)
show("Union nested", lambda: Union[int, Union[str, float]].__args__)
show("Union nested U", lambda: Union[int, str | float].__args__)
show("Union nested U2", lambda: Union[int | str, float].__args__)
show("Union[()]", lambda: Union[()])
show("Union[3]", lambda: Union[3])
show("Union str", lambda: Union[int, "str"])
show("Optional[int, str]", lambda: Optional[int, str])
show("Optional[None]", lambda: Optional[None])
show("Union[None]", lambda: Union[None])
show("Union | float", lambda: Union[int, str] | float)
show("float | Union", lambda: float | Union[int, str])
show("Union | U", lambda: Union[int, str] | (bytes | float))
show("Union | None", lambda: Union[int, str] | None)
show("None | Union", lambda: None | Union[int, str])
show("U | Union", lambda: (int | str) | Union[complex, bytearray])
show("U | T", lambda: (int | str) | T1)
show("T | U", lambda: T1 | (int | str))
show("U | List", lambda: (int | str) | List[int])
show("List | int", lambda: List[int] | int)
show("int | List", lambda: int | List[int])
show("T | int", lambda: T1 | int)
show("int | T", lambda: int | T1)
show("T | T", lambda: T1 | T1)
show("T | None", lambda: T1 | None)
show("T | None getitem", lambda: (T2 | None)[int])
show("T | int getitem", lambda: (T3 | int)[str])
show("Union getitem", lambda: Union[int, T4][bytes])
show("Union getitem List", lambda: Union[List[T2], int][str])
show("Union getitem method", lambda: Union[float, T3].__getitem__(bytes))
show("Union getitem many", lambda: Union[int, T1][str, int])
show("Union not generic", lambda: Union[int, str][int])
show("Union copy_with", lambda: Union[int, str].copy_with((float, bytes)))
show("Union copy_with Optional", lambda: Union[int, str].copy_with((int, type(None))))
show("Union copy_with single", lambda: Union[int, str].copy_with((int,)))
show("Union copy_with type", lambda: type(Union[int, str].copy_with((int, str))).__name__)
show("Union __eq__ 3", lambda: Union[int, str].__eq__(3))
show("Union __eq__ U", lambda: Union[int, str].__eq__(int | str))
show("Union __hash__", lambda: Union[int, str].__hash__() == hash(Union[int, str]))
show("Union __or__ None", lambda: Union[int, str].__or__(None))
show("Union __ror__", lambda: Union[int, str].__ror__(bytes))
show("Union __reduce__", lambda: Union[int, str].__reduce__())
show("Optional __reduce__", lambda: Optional[int].__reduce__())
show("Union pickle", lambda: pickle.loads(pickle.dumps(Union[int, str])))
show("Optional pickle", lambda: pickle.loads(pickle.dumps(Optional[int])))
show("Union copy", lambda: copy.copy(Union[int, str]))
show("Union deepcopy", lambda: copy.deepcopy(Union[int, str]))
show("Union instancecheck", lambda: isinstance(1, Union[int, str]))
show("Union subclasscheck", lambda: issubclass(bool, Union[int, str]))
show("Union __instancecheck__", lambda: Union[int, str].__instancecheck__(3))
show("Union __instancecheck__ miss", lambda: Union[int, str].__instancecheck__(3.0))
show("Union __subclasscheck__", lambda: Union[int, str].__subclasscheck__(bool))
show("isinstance T | int", lambda: isinstance(1, T1 | int))
show("Union call", lambda: Union[int, str]())
show("Optional call", lambda: Optional[int]())
show("typing.Union()", lambda: typing.Union())
show("typing.Optional()", lambda: typing.Optional())
show("Union __mro_entries__", lambda: Union[int, str].__mro_entries__(()))
show("Union subclass", lambda: types.new_class("X", (Union[int, str],)))
show("Literal subclass", lambda: types.new_class("X", (typing.Literal[1],)))
show("Union _name", lambda: Union[int, str]._name)
show("Optional _name", lambda: Optional[int]._name)
show("Union[None, int] _name", lambda: Union[None, int]._name)
show("Union three _name", lambda: Union[int, str, None]._name)
show("Union __name__", lambda: Union[int, str].__name__)
show("Optional __name__", lambda: Optional[int].__name__)
show("Optional __qualname__", lambda: Optional[int].__qualname__)
show("Union __module__", lambda: Union[int, str].__module__)


def annotated(x: int | None, y: Optional[str]) -> list[int] | None:
    pass


show("get_type_hints", lambda: typing.get_type_hints(annotated))

# ── M40: TypeVar validation ──────────────────────────────────────────────────

show("TypeVar single constraint", lambda: TypeVar("T", int))
show("TypeVar bound + constraints", lambda: TypeVar("T", int, str, bound=object))
show("TypeVar bivariant", lambda: TypeVar("T", covariant=True, contravariant=True))
show("TypeVar infer + cov", lambda: TypeVar("T", covariant=True, infer_variance=True))
show("TypeVar infer + contra", lambda: TypeVar("T", contravariant=True, infer_variance=True))
show("TypeVar name int", lambda: TypeVar(3))
show("TypeVar name kw int", lambda: TypeVar(name=3))
show("TypeVar no name", lambda: TypeVar())
show("TypeVar unknown kw", lambda: TypeVar("T", foo=1))
show("TypeVar name twice", lambda: TypeVar("T", name="U"))
show("TypeVar kw name", lambda: TypeVar(name="T"))
show("TypeVar bound 3", lambda: TypeVar("T", bound=3).__bound__)
show("TypeVar bound None", lambda: TypeVar("T", bound=None).__bound__)
show("TypeVar bound str", lambda: TypeVar("T", bound="int").__bound__)
show("TypeVar bound Union", lambda: TypeVar("T", bound=Union[int, str]).__bound__)
show("TypeVar bound union", lambda: TypeVar("T", bound=int | str).__bound__)
show("TypeVar bound ClassVar", lambda: TypeVar("T", bound=typing.ClassVar[int]))
show("TypeVar bound Generic", lambda: TypeVar("T", bound=typing.Generic))
show("TypeVar bound tuple", lambda: TypeVar("T", bound=(int, str)))
show("TypeVar constraint 3", lambda: TypeVar("T", 3, int).__constraints__)
show("TypeVar constraints", lambda: TypeVar("T", int, str).__constraints__)
show("TypeVar constraints str", lambda: TypeVar("T", "int", "str").__constraints__)
show("TypeVar constraint Optional", lambda: TypeVar("T", Optional[int], str).__constraints__)
show("TypeVar constraint Final", lambda: TypeVar("T", typing.Final[int], str))
show("TypeVar bound no constraints", lambda: TypeVar("T", bound=int).__constraints__)
show("TypeVar covariant", lambda: TypeVar("T_co", covariant=True))
show("TypeVar contravariant", lambda: TypeVar("T_contra", contravariant=True))
show("TypeVar infer", lambda: TypeVar("T", infer_variance=True))
show("TypeVar covariant=1", lambda: TypeVar("T", covariant=1).__covariant__)
show("TypeVar module", lambda: TypeVar("T").__module__)
show("TypeVar subclass", lambda: type("X", (TypeVar,), {}))
show("TypeVar eq", lambda: TypeVar("T") == TypeVar("T"))
show("TypeVar | None", lambda: T1 | None)
