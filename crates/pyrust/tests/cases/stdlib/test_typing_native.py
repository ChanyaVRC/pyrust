# Pins CPython 3.12.3's `typing` module, implemented 100% natively in Rust
# (issue #3553; formerly `typing_py.py`): special forms, Union / Optional /
# Literal / Annotated / Callable / Tuple, Generic, Protocol and
# @runtime_checkable, TypeVar / ParamSpec / TypeVarTuple, NamedTuple,
# TypedDict, NewType, ForwardRef, get_origin / get_args / get_type_hints, the
# overload registry, the decorators, and `|` union interop.
import collections.abc
import sys
import types
import typing
from typing import (
    Annotated, Any, AnyStr, Callable, ClassVar, Concatenate, Dict, Final,
    ForwardRef, FrozenSet, Generic, Iterable, List, Literal, LiteralString,
    Mapping, NamedTuple, Never, NewType, NoReturn, NotRequired, Optional,
    ParamSpec, Protocol, Required, Self, Set, Tuple, Type, TypeAlias,
    TypeGuard, TypeVar, TypeVarTuple, TypedDict, Union, Unpack, assert_never,
    assert_type, cast, clear_overloads, dataclass_transform, final,
    get_args, get_origin, get_overloads, get_type_hints, is_typeddict,
    no_type_check, no_type_check_decorator, overload, override, reveal_type,
    runtime_checkable,
)


def show(label, thunk):
    try:
        print(label, "->", repr(thunk()))
    except Exception as exc:  # noqa: BLE001 - the error text is the point
        print(label, "-> raises", type(exc).__name__, exc)


T = TypeVar("T")
K = TypeVar("K", bound=int)
P = ParamSpec("P")
Ts = TypeVarTuple("Ts")

print("== special forms ==")
FORMS = [Self, Never, NoReturn, LiteralString, TypeAlias, Concatenate,
         TypeGuard, Unpack, Required, NotRequired]
for form in FORMS:
    print(
        repr(form), type(form).__name__, form.__name__, form.__qualname__,
        form.__reduce__(), form.__doc__.strip().splitlines()[0],
    )
show("Self[int]", lambda: Self[int])
show("Never[int]", lambda: Never[int])
show("TypeAlias[int]", lambda: TypeAlias[int])
show("Self()", lambda: Self())
show("isinstance(1, Self)", lambda: isinstance(1, Self))
show("issubclass(int, Never)", lambda: issubclass(int, Never))
show("Self | int", lambda: Self | int)
show("int | Never", lambda: int | Never)
show("Self.missing", lambda: Self.missing)
show("Self == Self", lambda: Self == Self)
show("hash(Self) == hash(Self)", lambda: hash(Self) == hash(Self))


def subclass_form():
    class Bad(Self):
        pass


show("class Bad(Self)", subclass_form)
show("iter(Self)", lambda: iter(Self))

print("== Required / NotRequired / TypeGuard ==")
for alias in (Required[int], NotRequired[str], TypeGuard[list[int]], Required["Movie"]):
    print(repr(alias), type(alias).__name__, get_origin(alias), get_args(alias))
show("Required[int, str]", lambda: Required[int, str])
show("TypeGuard[int, str]", lambda: TypeGuard[int, str])
show("NotRequired[None]", lambda: NotRequired[None])
show("Required[Required]", lambda: Required[Required])
show("Required[ClassVar[int]]", lambda: Required[ClassVar[int]])
show("Required[Self]", lambda: Required[Self])
show("Required[int] == Required[int]", lambda: Required[int] == Required[int])
show("Required[int] == NotRequired[int]", lambda: Required[int] == NotRequired[int])
show("Required[int] | None", lambda: Required[int] | None)
show("Required[T][int]", lambda: Required[T][int])
show("Required[T].__parameters__", lambda: Required[T].__parameters__)

print("== Unpack / Concatenate ==")
show("Unpack[Ts]", lambda: Unpack[Ts])
show("Unpack[Ts] type", lambda: type(Unpack[Ts]).__name__)
show("Unpack[Ts] args", lambda: (get_origin(Unpack[Ts]), get_args(Unpack[Ts])))
show("Unpack[Ts] unpacked tvt", lambda: Unpack[Ts].__typing_is_unpacked_typevartuple__)
show("Unpack[Tuple[int, str]]", lambda: Unpack[Tuple[int, str]])
show("Unpack[Tuple[int, str]] tuple args",
     lambda: Unpack[Tuple[int, str]].__typing_unpacked_tuple_args__)
show("Unpack[tuple[int]] tuple args", lambda: Unpack[tuple[int]].__typing_unpacked_tuple_args__)
show("Unpack[int, str]", lambda: Unpack[int, str])
show("[*Ts]", lambda: [*Ts])
show("Concatenate[int, P]", lambda: Concatenate[int, P])
show("Concatenate[int, ...]", lambda: Concatenate[int, ...])
show("Concatenate type", lambda: type(Concatenate[int, P]).__name__)
show("Concatenate args", lambda: (get_origin(Concatenate[int, P]), get_args(Concatenate[int, P])))
show("Concatenate params", lambda: Concatenate[int, P].__parameters__)
show("Concatenate[int]", lambda: Concatenate[int])
show("Concatenate[()]", lambda: Concatenate[()])
show("Concatenate[(), P]", lambda: Concatenate[(), P])
show("Concatenate[int, P] == ", lambda: Concatenate[int, P] == Concatenate[int, P])
show("Callable[Concatenate[int, P], str]", lambda: Callable[Concatenate[int, P], str])

print("== Any ==")
show("Any", lambda: (Any, type(Any).__name__, Any.__module__, Any.__name__))
show("Any()", lambda: Any())
show("isinstance(1, Any)", lambda: isinstance(1, Any))
show("Any | int", lambda: Any | int)
show("int | Any", lambda: int | Any)
show("Union[int, Any]", lambda: Union[int, Any])
show("List[Any]", lambda: List[Any])
show("Any.__doc__", lambda: Any.__doc__.splitlines()[0])


class SubAny(Any):
    def __init__(self, value):
        self.value = value


sub = SubAny(5)
show("SubAny", lambda: (SubAny.__mro__, repr(SubAny), type(SubAny).__name__, sub.value))
show("isinstance(sub, SubAny)", lambda: isinstance(sub, SubAny))
show("isinstance(3, SubAny)", lambda: isinstance(3, SubAny))

print("== Union / Optional ==")
show("Union[int]", lambda: Union[int])
show("Union[int, int]", lambda: Union[int, int])
show("Union[int, str, int]", lambda: Union[int, str, int])
show("nested", lambda: Union[int, Union[str, float]])
show("flatten |", lambda: Union[int, str | bytes])
show("Optional[int]", lambda: Optional[int])
show("Optional[Optional[int]]", lambda: Optional[Optional[int]])
show("Optional[None]", lambda: Optional[None])
show("Union[None, int]", lambda: Union[None, int])
show("Union[int, None, str]", lambda: Union[int, None, str])
show("Union[int, 'str']", lambda: Union[int, "str"])
show("Optional['int']", lambda: Optional["int"])
show("Union eq", lambda: Union[int, str] == Union[str, int])
show("Union hash", lambda: hash(Union[int, str]) == hash(Union[str, int]))
show("Union[()]", lambda: Union[()])
show("Optional[int, str]", lambda: Optional[int, str])
show("Union[int, (str,)]", lambda: Union[int, (str,)])
show("Union[int, ClassVar[int]]", lambda: Union[int, ClassVar[int]])
show("Union[int, Union]", lambda: Union[int, Union])
show("get_args(Optional[int])", lambda: get_args(Optional[int]))
show("get_origin(Optional[int])", lambda: get_origin(Optional[int]) is Union)

print("== | interop ==")
show("Union[int, str] | float", lambda: Union[int, str] | float)
show("float | Union[int, str]", lambda: float | Union[int, str])
show("List[int] | None", lambda: List[int] | None)
show("None | List[int]", lambda: None | List[int])
show("Literal[1] | Literal[2]", lambda: Literal[1] | Literal[2])
show("Optional[int] | str", lambda: Optional[int] | str)
show("Iterable[int] | None", lambda: Iterable[int] | None)
show("int | Iterable[int]", lambda: int | Iterable[int])
show("typing.List | int", lambda: typing.List | int)
show("typing.Union | int", lambda: typing.Union | int)
show("ClassVar[int] | None", lambda: ClassVar[int] | None)
show("T | int", lambda: T | int)
show("int | T", lambda: int | T)
show("P | int", lambda: P | int)
show("ForwardRef('X') | int", lambda: ForwardRef("X") | int)
show("int | str", lambda: int | str)
show("get_args(int | str)", lambda: get_args(int | str))

print("== Literal ==")
show("Literal[1, 1, 2]", lambda: Literal[1, 1, 2])
show("Literal[1, True]", lambda: Literal[1, True])
show("Literal[Literal[1, 2], 3]", lambda: Literal[Literal[1, 2], 3])
show("Literal eq", lambda: Literal[1, 2] == Literal[2, 1])
show("Literal[1] != Literal[True]", lambda: Literal[1] != Literal[True])
show("Literal hash", lambda: hash(Literal[1, 2]) == hash(Literal[2, 1]))
show("Literal['a', None]", lambda: Literal["a", None])
show("get_args(Literal['a', 1])", lambda: get_args(Literal["a", 1]))
show("get_origin(Literal[1]) is Literal", lambda: get_origin(Literal[1]) is Literal)

print("== ClassVar / Final ==")
show("ClassVar[int]", lambda: ClassVar[int])
show("Final[int]", lambda: Final[int])
show("ClassVar[int, str]", lambda: ClassVar[int, str])
show("Final[int, str]", lambda: Final[int, str])
show("ClassVar[ClassVar[int]]", lambda: ClassVar[ClassVar[int]])
show("ClassVar[Final[int]]", lambda: ClassVar[Final[int]])
show("ClassVar['int']", lambda: ClassVar["int"])
show("get_origin(ClassVar[int]) is ClassVar", lambda: get_origin(ClassVar[int]) is ClassVar)

print("== Annotated ==")
show("Annotated", lambda: (repr(Annotated), type(Annotated).__name__, Annotated.__module__))
show("Annotated[int, 'x']", lambda: Annotated[int, "x"])
show("Annotated[int, str]", lambda: Annotated[int, str])
show("Annotated[List[int], 1, 2.5]", lambda: Annotated[List[int], 1, 2.5])
show("type(Annotated[int, 1])", lambda: type(Annotated[int, 1]).__name__)
show("isinstance _GenericAlias", lambda: isinstance(Annotated[int, 1], typing._GenericAlias))
show("Annotated[int]", lambda: Annotated[int])
show("Annotated[()]", lambda: Annotated[()])
show("Annotated()", lambda: Annotated())
show("Annotated nested", lambda: Annotated[Annotated[int, 1], 2])
show("Annotated name", lambda: (Annotated[int, 1].__name__, Annotated[int, 1].__qualname__))
show("Annotated args", lambda: (Annotated[int, 1].__args__, Annotated[int, 1].__metadata__))
show("Annotated origin", lambda: Annotated[int, 1].__origin__)
show("get_origin", lambda: get_origin(Annotated[int, 1]) is Annotated)
show("get_args", lambda: get_args(Annotated[int, 1, "x"]))
show("eq", lambda: (Annotated[int, 1] == Annotated[int, 1], Annotated[int, 1] == Annotated[int, 2]))
show("hash", lambda: hash(Annotated[int, 1]) == hash(Annotated[int, 1]))
show("Annotated | None", lambda: Annotated[int, 1] | None)
show("Optional[Annotated]", lambda: Optional[Annotated[int, 1]])
show("Union dedup", lambda: Union[Annotated[int, 1], Annotated[int, 2]])
show("Annotated[T, 1][int]", lambda: Annotated[T, 1][int])
show("Annotated[List[T], 1][str]", lambda: Annotated[List[T], 1][str])
show("Annotated[list, 1]()", lambda: Annotated[list, 1]())
show("Annotated[ClassVar[int], 1]", lambda: Annotated[ClassVar[int], 1])
show("Annotated reduce", lambda: Annotated[int, 1].__reduce__()[1])
show("Annotated copy_with", lambda: Annotated[int, 1].copy_with((str,)))


class FromAnnotated(Annotated[int, "meta"]):
    pass


show("FromAnnotated", lambda: FromAnnotated.__mro__)


def subclass_annotated():
    class Bad(Annotated):
        pass


show("class Bad(Annotated)", subclass_annotated)

print("== Callable / Tuple / legacy aliases ==")
show("Callable[[int, str], float]", lambda: Callable[[int, str], float])
show("Callable[..., float]", lambda: Callable[..., float])
show("Callable args", lambda: get_args(Callable[[int], str]))
show("Callable origin", lambda: get_origin(Callable[[int], str]))
show("abc.Callable args", lambda: get_args(collections.abc.Callable[[int, str], float]))
show("Tuple[()]", lambda: Tuple[()])
show("Tuple[int, ...]", lambda: Tuple[int, ...])
show("Tuple[int, str]", lambda: (Tuple[int, str], get_args(Tuple[int, str])))
show("Tuple args", lambda: get_args(Tuple[int, ...]))
show("List['int']", lambda: List["int"])
show("Dict[str, 'Node']", lambda: Dict[str, "Node"])
show("List[int, str]", lambda: List[int, str])
show("Dict[str]", lambda: Dict[str])
show("Set[()]", lambda: Set[()])
show("FrozenSet[int]", lambda: (FrozenSet[int], get_origin(FrozenSet[int])))
show("Type[int]", lambda: (Type[int], get_origin(Type[int]), get_args(Type[int])))
show("List[ClassVar[int]]", lambda: List[ClassVar[int]])
show("List[Union]", lambda: List[Union])
show("Tuple[int, (str,)]", lambda: Tuple[int, (str,)])
show("Iterable[int, str]", lambda: Iterable[int, str])
show("Mapping[str, T][int]", lambda: Mapping[str, T][int])

print("== Generic ==")


class Box(Generic[T]):
    pass


show("Box[int]", lambda: (Box[int], get_origin(Box[int]), get_args(Box[int])))
show("Box[int] copy_with", lambda: Box[int].copy_with((str,)))
show("Generic[T]", lambda: (Generic[T], get_origin(Generic[T]), get_args(Generic[T])))
show("get_origin(Generic)", lambda: get_origin(Generic))
show("Generic[int]", lambda: Generic[int])
show("Box.__parameters__", lambda: Box.__parameters__)

print("== Protocol ==")


@runtime_checkable
class HasLen(Protocol):
    def __len__(self) -> int: ...


class HasX(Protocol):
    x: int

    def meth(self): ...


@runtime_checkable
class HasData(Protocol):
    data: int


class Concrete(HasLen):
    def __len__(self):
        return 0


class Plain:
    def __len__(self):
        return 1


show("HasLen flags", lambda: (HasLen._is_protocol, HasLen._is_runtime_protocol))
show("HasLen attrs", lambda: sorted(HasLen.__protocol_attrs__))
show("HasX attrs", lambda: sorted(HasX.__protocol_attrs__))
show("HasX flags", lambda: (HasX._is_protocol, HasX._is_runtime_protocol))
show("Concrete flags", lambda: (Concrete._is_protocol, Concrete._is_runtime_protocol))
show("Protocol flags", lambda: (Protocol._is_protocol, Protocol._is_runtime_protocol))
show("HasData nc", lambda: sorted(HasData.__non_callable_proto_members__))
show("isinstance([], HasLen)", lambda: isinstance([], HasLen))
show("isinstance(1, HasLen)", lambda: isinstance(1, HasLen))
show("issubclass(Plain, HasLen)", lambda: issubclass(Plain, HasLen))
show("isinstance(Plain(), Concrete)", lambda: isinstance(Plain(), Concrete))
show("isinstance(Concrete(), Concrete)", lambda: isinstance(Concrete(), Concrete))
show("isinstance(1, HasX)", lambda: isinstance(1, HasX))
show("issubclass(int, HasData)", lambda: issubclass(int, HasData))
show("runtime_checkable(int)", lambda: runtime_checkable(int))
show("runtime_checkable(Concrete)", lambda: runtime_checkable(Concrete))
show("runtime_checkable(3)", lambda: runtime_checkable(3))

print("== TypeVar / ParamSpec / TypeVarTuple ==")
show("T", lambda: (T, T.__name__, T.__bound__, T.__constraints__, T.__covariant__,
                   T.__contravariant__, T.__infer_variance__, T.__module__))
show("K", lambda: (K, K.__bound__))
show("AnyStr", lambda: (AnyStr, AnyStr.__constraints__, AnyStr.__module__))
show("typing.T", lambda: (typing.T, typing.KT, typing.VT, typing.T_co, typing.V_co,
                          typing.VT_co, typing.T_contra, typing.CT_co))
show("typing.CT_co.__bound__", lambda: typing.CT_co.__bound__)
show("typing.T.__module__", lambda: typing.T.__module__)
show("bivariant", lambda: TypeVar("B", covariant=True, contravariant=True))
show("P", lambda: (P, P.args, P.kwargs, get_origin(P.args), get_origin(P.kwargs)))
show("Ts", lambda: (Ts, Ts.__name__))
show("Text", lambda: typing.Text is str)
show("TYPE_CHECKING", lambda: typing.TYPE_CHECKING)

print("== NamedTuple ==")


class Point(NamedTuple):
    """A point."""
    x: int
    y: "int" = 0

    def total(self):
        return self.x + self.y


class NoDoc(NamedTuple):
    a: int


show("Point", lambda: (Point, Point(1), Point(1, 2).total(), Point._fields))
show("Point attrs", lambda: (Point._field_defaults, Point.__annotations__, Point.__doc__))
show("Point module", lambda: (Point.__module__, Point.__qualname__, Point.__mro__))
show("NoDoc doc", lambda: NoDoc.__doc__)
P2 = NamedTuple("P2", [("a", int), ("b", str)])
show("P2", lambda: (P2, P2(1, "z"), P2.__annotations__, P2.__module__, P2._fields))
P3 = NamedTuple("P3", a=int, b=list)
show("P3", lambda: (P3(1, []), P3.__annotations__))
show("NamedTuple both", lambda: NamedTuple("X", [("a", int)], b=int))
show("NamedTuple bad type", lambda: NamedTuple("X", [("a", 3)]))
show("NamedTuple bad pair", lambda: NamedTuple("X", [("a",)]))


def non_default_after_default():
    class Bad(NamedTuple):
        x: int = 1
        y: int


def two_defaults():
    class Bad(NamedTuple):
        x: int = 1
        y: int = 2
        z: int


def prohibited():
    class Bad(NamedTuple):
        x: int
        _fields = ("x",)


show("non-default after default", non_default_after_default)
show("two defaults", two_defaults)
show("prohibited", prohibited)

print("== TypedDict ==")


class Movie(TypedDict):
    title: str
    year: NotRequired[int]


class Movie2(Movie, total=False):
    rating: Required[float]
    extra: str
    notes: Annotated[Required[str], "doc"]


class Forward(TypedDict):
    other: "int"


show("Movie", lambda: (sorted(Movie.__required_keys__), sorted(Movie.__optional_keys__), Movie.__total__))
show("Movie2", lambda: (sorted(Movie2.__required_keys__), sorted(Movie2.__optional_keys__),
                        Movie2.__total__))
show("Movie2 ann", lambda: Movie2.__annotations__)
show("Movie2 mro", lambda: Movie2.__mro__)
show("type(Movie)", lambda: type(Movie).__name__)
show("Movie()", lambda: Movie(title="x"))
show("Movie module", lambda: (Movie.__module__, Movie.__qualname__))
show("Forward ann", lambda: Forward.__annotations__)
TD = TypedDict("TD", {"a": int, "b": NotRequired[str]})
show("TD", lambda: (TD, sorted(TD.__required_keys__), sorted(TD.__optional_keys__), TD.__module__))
TD3 = TypedDict("TD3", {"a": int}, total=False)
show("TD3", lambda: (TD3.__total__, sorted(TD3.__optional_keys__)))
show("TypedDict both", lambda: TypedDict("X", {"a": int}, b=int))
show("TypedDict bad type", lambda: TypedDict("X", {"a": 3}))
show("isinstance({}, Movie)", lambda: isinstance({}, Movie))
show("issubclass(dict, Movie)", lambda: issubclass(dict, Movie))
show("is_typeddict", lambda: (is_typeddict(Movie), is_typeddict(TD), is_typeddict(dict),
                              is_typeddict(TypedDict), is_typeddict(1)))


def mixed_base():
    class Bad(Movie, int):
        pass


show("mixed base", mixed_base)
show("hints Movie2", lambda: get_type_hints(Movie2))
show("hints Movie2 extras", lambda: get_type_hints(Movie2, include_extras=True))

print("== NewType ==")
UserId = NewType("UserId", int)
Dotted = NewType("a.b.Dotted", str)
show("UserId", lambda: (UserId, UserId(5), type(UserId).__name__))
show("UserId attrs", lambda: (UserId.__name__, UserId.__qualname__, UserId.__module__,
                              UserId.__supertype__))
show("Dotted", lambda: (Dotted, Dotted.__name__, Dotted.__qualname__))
show("UserId reduce", lambda: UserId.__reduce__())
show("UserId | str", lambda: UserId | str)
show("str | UserId", lambda: str | UserId)
show("List[UserId]", lambda: List[UserId])
show("UserId()", lambda: UserId())
show("UserId(1, 2)", lambda: UserId(1, 2))
show("UserId(x=1)", lambda: UserId(x=1))
show("NewType('X')", lambda: NewType("X"))


def subclass_newtype():
    class Sub(UserId):
        pass


show("subclass NewType", subclass_newtype)

print("== ForwardRef ==")
fr = ForwardRef("int")
show("fr", lambda: (fr, fr.__forward_arg__, fr.__forward_evaluated__, fr.__forward_module__,
                    fr.__forward_is_argument__, fr.__forward_is_class__))
show("fr eq", lambda: (fr == ForwardRef("int"), fr == ForwardRef("str"), fr == "int"))
show("fr hash", lambda: hash(fr) == hash(ForwardRef("int")))
show("fr module", lambda: ForwardRef("int", module="m"))
show("fr module eq", lambda: ForwardRef("int", module="m") == ForwardRef("int"))
show("fr bad", lambda: ForwardRef(1))
show("fr syntax", lambda: ForwardRef("1 +"))
show("fr star", lambda: ForwardRef("*Ts").__forward_arg__)
show("fr eval", lambda: fr._evaluate(globals(), None, frozenset()))
show("fr evaluated", lambda: (fr.__forward_evaluated__, fr.__forward_value__))
show("fr eval kw", lambda: ForwardRef("List[int]")._evaluate(globals(), None, recursive_guard=frozenset()))
show("fr eval guard", lambda: ForwardRef("int")._evaluate(globals(), None, frozenset({"int"})))
show("fr eval nested", lambda: ForwardRef("Optional['int']")._evaluate(globals(), None, frozenset()))
show("fr eval error", lambda: ForwardRef("3")._evaluate(globals(), None, frozenset()))
show("fr |", lambda: (fr | int, int | fr))

print("== get_origin / get_args ==")
show("get_origin(int | str)", lambda: get_origin(int | str) is types.UnionType)
for tp in [int, List[int], list[int], Dict[str, int], Union[int, str], Optional[int],
           Callable[[int], str], Callable[..., str],
           collections.abc.Callable[[int], str], Literal[1, 2], ClassVar[int],
           Final[int], Tuple[int, ...], Tuple[()], Iterable[int], Iterable, List,
           Generic, Generic[T], Box[int], P.args, P.kwargs, Annotated[int, 1],
           Required[int], Unpack[Ts], Concatenate[int, P], Type[int], T, None]:
    print(repr(tp), "->", get_origin(tp), get_args(tp))

print("== get_type_hints ==")


class A:
    a: int
    b: "str"
    c: Annotated[int, "meta"]
    d: ClassVar[int] = 3
    e: "Optional[A]" = None


class B(A):
    a: str
    f: Optional["A"]
    g: "List[B]"


def fn(x: int, y: "str" = "s", z: None = None) -> "B":
    pass


def fn2(x: int = None, *args: "int", **kwargs: Annotated[str, 1]):
    pass


def bad(x: "undefined_name"):
    pass


@no_type_check
def unchecked(x: "undefined_name"):
    pass


show("hints A", lambda: get_type_hints(A))
show("hints B", lambda: get_type_hints(B))
show("hints A extras", lambda: get_type_hints(A, include_extras=True))
show("hints fn", lambda: get_type_hints(fn))
show("hints fn2", lambda: get_type_hints(fn2))
show("hints fn2 extras", lambda: get_type_hints(fn2, include_extras=True))
show("hints lambda", lambda: get_type_hints(lambda: 0))
show("hints len", lambda: get_type_hints(len))
fake_module = types.ModuleType("fake_module")
fake_module.__annotations__ = {"x": "int", "y": None, "z": "List[str]"}
fake_module.List = List
show("hints module", lambda: get_type_hints(fake_module))
show("hints empty module", lambda: get_type_hints(types.ModuleType("empty")))
show("hints None", lambda: get_type_hints(None))
show("hints 3", lambda: get_type_hints(3))
show("hints bad", lambda: get_type_hints(bad))
show("hints unchecked", lambda: get_type_hints(unchecked))
show("hints localns", lambda: get_type_hints(bad, localns={"undefined_name": float}))
show("hints globalns", lambda: get_type_hints(fn, {"B": int, "str": bytes}))
show("hints class localns", lambda: get_type_hints(B, localns={"A": int}))

print("== overload ==")


@overload
def ov(x: int) -> int: ...


@overload
def ov(x: str) -> str: ...


def ov(x):
    return x


class WithOverloads:
    @overload
    def m(self, x: int) -> int: ...

    @overload
    def m(self, x: str) -> str: ...

    def m(self, x):
        return x

    @overload
    @classmethod
    def c(cls, x: int) -> int: ...

    @classmethod
    def c(cls, x):
        return x


show("get_overloads(ov)", lambda: [f.__name__ for f in get_overloads(ov)])
show("ov(3)", lambda: ov(3))
show("methods", lambda: (len(get_overloads(WithOverloads.m)), len(get_overloads(WithOverloads.c))))
show("WithOverloads().m(2)", lambda: WithOverloads().m(2))


@overload
def only(x: int) -> int: ...


show("only(1)", lambda: only(1))
show("overload(3)", lambda: overload(3).__name__)
clear_overloads()
show("cleared", lambda: (get_overloads(ov), get_overloads(WithOverloads.m)))
show("get_overloads(len)", lambda: get_overloads(len))

print("== decorators ==")
show("cast", lambda: (cast(int, "x"), cast("int", 3)))
show("cast kw", lambda: cast(typ=int, val=4))
show("cast()", lambda: cast(int))
show("assert_type", lambda: assert_type(3, int))
show("assert_type kw", lambda: assert_type(val=3, typ=int))
show("assert_never", lambda: assert_never(3))
show("assert_never long", lambda: assert_never("x" * 200))
show("reveal_type", lambda: reveal_type([1]))


@final
class FinalClass:
    @final
    def done(self):
        pass


show("final", lambda: (FinalClass.__final__, FinalClass.done.__final__))
show("final(3)", lambda: final(3))
show("override", lambda: override(lambda: 1).__override__)
show("override(3)", lambda: override(3))


@no_type_check
def ntc(x: int) -> int:
    return x


@no_type_check
class NTC:
    def m(self):
        pass

    @classmethod
    def cm(cls):
        pass

    class Inner:
        def im(self):
            pass

    x = 1


show("no_type_check fn", lambda: ntc.__no_type_check__)
show("no_type_check cls", lambda: (NTC.__no_type_check__, NTC.m.__no_type_check__,
                                   NTC.cm.__func__.__no_type_check__,
                                   NTC.Inner.__no_type_check__,
                                   NTC.Inner.im.__no_type_check__))
show("no_type_check(int)", lambda: no_type_check(int))
show("no_type_check(3)", lambda: no_type_check(3))


def deco(f):
    """deco doc"""
    return f


ntcd = no_type_check_decorator(deco)
show("ntcd", lambda: (ntcd.__name__, ntcd.__doc__, ntcd.__wrapped__ is deco))
show("ntcd applied", lambda: ntcd(lambda: 1).__no_type_check__)


@dataclass_transform(eq_default=False, frozen_default=True, field_specifiers=(int,), foo=1)
def dt(cls):
    return cls


show("dataclass_transform", lambda: dt.__dataclass_transform__)
show("dataclass_transform defaults", lambda: dataclass_transform()(type("X", (), {})).__dataclass_transform__)
show("dataclass_transform positional", lambda: dataclass_transform(1))

print("== module ==")
show("__all__", lambda: (len(typing.__all__), sorted(typing.__all__)[:5]))
show("missing", lambda: [name for name in typing.__all__ if not hasattr(typing, name)])
show("__doc__", lambda: typing.__doc__.strip().splitlines()[0])
show("public helpers", lambda: [name for name in ("_GenericAlias", "_SpecialGenericAlias",
                                                  "_SpecialForm", "_AnnotatedAlias",
                                                  "_TypedDictMeta", "_overload_dummy")
                                if hasattr(typing, name)])
show("docs", lambda: [getattr(typing, name).__doc__.strip().splitlines()[0]
                      for name in ("NewType", "ForwardRef", "Annotated", "TypedDict",
                                   "NamedTuple")])
show("ByteString", lambda: (typing.ByteString, typing.Deque, typing.ContextManager))
show("private helpers hidden", lambda: [name for name in dir(typing)
                                        if "." in name or name.endswith("_cgi")
                                        or name.endswith("_functional")])

print("== re-import ==")
old_typing = typing
del sys.modules["typing"]
import typing as new_typing  # noqa: E402

show("fresh classes", lambda: (old_typing.ForwardRef is new_typing.ForwardRef,
                               old_typing.Self is new_typing.Self,
                               old_typing.Any is new_typing.Any,
                               old_typing.Generic is new_typing.Generic))
show("old Annotated", lambda: (old_typing.get_origin(old_typing.Annotated[int, 1]) is old_typing.Annotated,
                               type(old_typing.Annotated[int, 1]) is old_typing._AnnotatedAlias))
show("old Unpack", lambda: type(old_typing.Unpack[Ts]) is old_typing._UnpackGenericAlias)
show("old forms", lambda: (old_typing.Required[int], old_typing.Self | int))
