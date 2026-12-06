# Parity & invalidation tests for issue #3916:
# zero-dispatch `issubclass` fast path with per-class plan stamps.

import abc
import sys
import typing
from typing import Protocol, runtime_checkable


# 1. Plain single inheritance, diamond inheritance, self, object, and primitives
class Root:
    pass


class Left(Root):
    pass


class Right(Root):
    pass


class Diamond(Left, Right):
    pass


class Unrelated:
    pass


class MyInt(int):
    pass


for _ in range(10):
    assert issubclass(Diamond, Diamond) is True
    assert issubclass(Diamond, Left) is True
    assert issubclass(Diamond, Right) is True
    assert issubclass(Diamond, Root) is True
    assert issubclass(Diamond, object) is True
    assert issubclass(Diamond, Unrelated) is False
    assert issubclass(Root, Diamond) is False
    assert issubclass(bool, int) is True
    assert issubclass(int, bool) is False
    assert issubclass(MyInt, int) is True
    assert issubclass(MyInt, object) is True
    assert issubclass(int, object) is True
    assert issubclass(int, type) is False
    assert issubclass(type, type) is True
print(
    "plain:",
    issubclass(Diamond, Root),
    issubclass(Diamond, Right),
    issubclass(Diamond, object),
    issubclass(Diamond, Unrelated),
    issubclass(bool, int),
    issubclass(MyInt, int),
)


# 2. ABC `register()` after first call
class MyABC(abc.ABC):
    pass


class VirtualSub:
    pass


for _ in range(5):
    assert issubclass(VirtualSub, MyABC) is False
print("abc_before_register:", issubclass(VirtualSub, MyABC))

MyABC.register(VirtualSub)
for _ in range(5):
    assert issubclass(VirtualSub, MyABC) is True
print("abc_after_register:", issubclass(VirtualSub, MyABC))


# 3. Metaclass `__subclasscheck__`: self-check MUST still invoke hook (CPython 3.12)
hook_calls = []


class RejectMeta(type):
    def __subclasscheck__(cls, sub):
        hook_calls.append((cls.__name__, getattr(sub, "__name__", repr(sub))))
        return False


class RejectSelf(metaclass=RejectMeta):
    pass


for _ in range(3):
    assert issubclass(RejectSelf, RejectSelf) is False
print("reject_self:", issubclass(RejectSelf, RejectSelf), "calls:", len(hook_calls))


# 4. Metaclass `__subclasscheck__` installed, replaced, and deleted mid-loop
class MetaBase(type):
    pass


class MutableMeta(MetaBase):
    pass


class Target(metaclass=MutableMeta):
    pass


class SubTarget(Target):
    pass


for _ in range(10):
    assert issubclass(SubTarget, Target) is True
    assert issubclass(Target, Target) is True
    assert issubclass(Unrelated, Target) is False
print(
    "meta_warmup:",
    issubclass(SubTarget, Target),
    issubclass(Target, Target),
    issubclass(Unrelated, Target),
)

MutableMeta.__subclasscheck__ = lambda cls, sub: sub is Unrelated
for _ in range(5):
    assert issubclass(SubTarget, Target) is False
    assert issubclass(Target, Target) is False
    assert issubclass(Unrelated, Target) is True
print(
    "meta_installed:",
    issubclass(SubTarget, Target),
    issubclass(Target, Target),
    issubclass(Unrelated, Target),
)

del MutableMeta.__subclasscheck__
for _ in range(5):
    assert issubclass(SubTarget, Target) is True
    assert issubclass(Target, Target) is True
    assert issubclass(Unrelated, Target) is False
print(
    "meta_deleted:",
    issubclass(SubTarget, Target),
    issubclass(Target, Target),
    issubclass(Unrelated, Target),
)

# Metaclass *base* mutation mid-loop invalidates via class epoch
MetaBase.__subclasscheck__ = lambda cls, sub: sub is Unrelated
print("meta_base_installed:", issubclass(Unrelated, Target), issubclass(SubTarget, Target))
del MetaBase.__subclasscheck__
print("meta_base_deleted:", issubclass(Unrelated, Target), issubclass(SubTarget, Target))


# 5. Dynamic class creation (`type(...)`) and hierarchy checks after warmup
class BaseA:
    pass


class BaseB:
    pass


DynA = type("DynA", (BaseA,), {})
DynB = type("DynB", (BaseB,), {})
DynBoth = type("DynBoth", (BaseA, BaseB), {})

for _ in range(10):
    assert issubclass(DynA, BaseA) is True
    assert issubclass(DynA, BaseB) is False
    assert issubclass(DynB, BaseA) is False
    assert issubclass(DynB, BaseB) is True
    assert issubclass(DynBoth, BaseA) is True
    assert issubclass(DynBoth, BaseB) is True
print(
    "dynamic_classes:",
    issubclass(DynA, BaseA),
    issubclass(DynA, BaseB),
    issubclass(DynB, BaseA),
    issubclass(DynB, BaseB),
    issubclass(DynBoth, BaseA),
    issubclass(DynBoth, BaseB),
)


# 6. `typing.Protocol`: runtime_checkable, non-runtime_checkable, and data-member
class NonRuntimeProto(Protocol):
    def foo(self): ...


for candidate in (NonRuntimeProto, Unrelated):
    try:
        issubclass(candidate, NonRuntimeProto)
        print("non_rt_proto: NO ERROR")
    except TypeError as e:
        print("non_rt_proto:", type(e).__name__, str(e))


@runtime_checkable
class Runnable(Protocol):
    def run(self): ...


class Runner:
    def run(self):
        return 1


for _ in range(5):
    assert issubclass(Runner, Runnable) is True
    assert issubclass(Unrelated, Runnable) is False
print("rt_proto:", issubclass(Runner, Runnable), issubclass(Unrelated, Runnable))


@runtime_checkable
class DataProto(Protocol):
    x: int


for candidate in (DataProto, Unrelated):
    try:
        issubclass(candidate, DataProto)
        print("data_proto: NO ERROR")
    except TypeError as e:
        print("data_proto:", type(e).__name__, str(e))


# 7. Union (`int | str`), `typing.Union`, tuples, and legacy `typing.List`
for _ in range(5):
    assert issubclass(bool, int | str) is True
    assert issubclass(float, int | str) is False
    assert issubclass(str, typing.Union[int, str]) is True
    assert issubclass(Diamond, (Unrelated, (Right,))) is True
    assert issubclass(list, typing.List) is True
print(
    "unions_tuples_legacy:",
    issubclass(bool, int | str),
    issubclass(float, int | str),
    issubclass(str, typing.Union[int, str]),
    issubclass(Diamond, (Unrelated, (Right,))),
    issubclass(list, typing.List),
)


# 8. Non-class arg0 without and with `__subclasscheck__` hook (#2525 order)
for target in (Root, object, int):
    try:
        issubclass(5, target)
        print("non_class_arg0: NO ERROR")
    except TypeError as e:
        print("non_class_arg0:", type(e).__name__, str(e))


class AcceptNonClassMeta(type):
    def __subclasscheck__(cls, sub):
        return sub == 5


class AcceptNonClass(metaclass=AcceptNonClassMeta):
    pass


class HookInstance:
    def __subclasscheck__(self, sub):
        return sub == 5


hi = HookInstance()
print(
    "non_class_with_hook:",
    issubclass(5, AcceptNonClass),
    issubclass(6, AcceptNonClass),
    issubclass(5, hi),
    issubclass(6, hi),
)


# 9. Interleaved `isinstance` and `issubclass` on the same class (shared plan bits)
d_inst = Diamond()
for _ in range(5):
    assert isinstance(d_inst, Root) is True
    assert issubclass(Diamond, Root) is True
    assert isinstance(d_inst, Unrelated) is False
    assert issubclass(Diamond, Unrelated) is False
print(
    "shared_stamp:",
    isinstance(d_inst, Root),
    issubclass(Diamond, Root),
    isinstance(d_inst, Unrelated),
    issubclass(Diamond, Unrelated),
)


# 10. `sys.setprofile` preserves `c_call` / `c_return` events for `issubclass`
prof_events = []


def profiler(frame, event, arg):
    if event in ("c_call", "c_return") and getattr(arg, "__name__", None) == "issubclass":
        prof_events.append((event, arg.__name__))


sys.setprofile(profiler)
try:
    r1 = issubclass(Diamond, Root)
    r2 = issubclass(bool, int)
finally:
    sys.setprofile(None)
print("profile_events:", r1, r2, prof_events)


# 11. Rebinding `issubclass` in local scope bypasses fast path
def test_rebind():
    issubclass = lambda a, b: "rebound"
    return issubclass(Diamond, Root)


print("rebind:", test_rebind())
