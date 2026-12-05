# Parity & invalidation regression tests for issue #3820:
# zero-dispatch `isinstance` fast path with CPython 3.12 `Py_IS_TYPE` order
# and per-class `(mutation_version, class_epoch)` plan stamps.

import abc
import sys
import typing
from typing import Protocol, runtime_checkable


# 1. CPython 3.12 `Py_IS_TYPE(inst, cls)` wins BEFORE `__instancecheck__`
false_hook_calls = []


class FalseMeta(type):
    def __instancecheck__(cls, inst):
        false_hook_calls.append((cls.__name__, type(inst).__name__))
        return False


class ExactWins(metaclass=FalseMeta):
    pass


class SubOfExactWins(ExactWins):
    pass


ew = ExactWins()
sew = SubOfExactWins()
for _ in range(5):
    assert isinstance(ew, ExactWins) is True
    assert isinstance(ew, (int, ExactWins)) is True
print("exact_wins:", isinstance(ew, ExactWins), "calls_before_sub:", false_hook_calls)
print("sub_calls_hook:", isinstance(sew, ExactWins), "calls_after_sub:", false_hook_calls)


# 2. Post-warmup metaclass `__instancecheck__` addition, replacement, and deletion
class MutableMetaBase(type):
    pass


class MutableMeta(MutableMetaBase):
    pass


class Target(metaclass=MutableMeta):
    pass


class SubTarget(Target):
    pass


class Unrelated:
    pass


st = SubTarget()
u = Unrelated()

# Warm up `Target` as a stamped plain target (both hit and miss)
for _ in range(10):
    assert isinstance(st, Target) is True
    assert isinstance(u, Target) is False
    assert isinstance(42, Target) is False
print("meta_warmup:", isinstance(st, Target), isinstance(u, Target), isinstance(42, Target))

# Add `__instancecheck__` to metaclass after warmup -> stamp must invalidate
MutableMeta.__instancecheck__ = lambda cls, inst: inst == 42 or isinstance(inst, Unrelated)
print("meta_added:", isinstance(st, Target), isinstance(u, Target), isinstance(42, Target))
# Exact instance still wins even after `__instancecheck__` returns False for it
t = Target()
print("meta_added_exact:", isinstance(t, Target))

# Delete `__instancecheck__` -> reverts to normal plain MRO behavior
del MutableMeta.__instancecheck__
for _ in range(5):
    assert isinstance(st, Target) is True
    assert isinstance(u, Target) is False
    assert isinstance(42, Target) is False
print("meta_deleted:", isinstance(st, Target), isinstance(u, Target), isinstance(42, Target))

# Add `__instancecheck__` to metaclass *base* after warmup -> epoch invalidates
MutableMetaBase.__instancecheck__ = lambda cls, inst: inst == "magic"
print("meta_base_added:", isinstance("magic", Target), isinstance(st, Target))
del MutableMetaBase.__instancecheck__
print("meta_base_deleted:", isinstance("magic", Target), isinstance(st, Target))


# 3. `__class__` assignment on an instance (`obj.__class__ = NewType`)
class Alpha:
    pass


class Beta:
    pass


class Gamma(Beta):
    pass


x = Alpha()
# Warm up both Alpha and Beta as plain targets and Alpha as plain receiver
for _ in range(10):
    assert isinstance(x, Alpha) is True
    assert isinstance(x, Beta) is False
    assert isinstance(x, (Beta, int)) is False
print("retype_before:", isinstance(x, Alpha), isinstance(x, Beta), isinstance(x, Gamma))

x.__class__ = Gamma
for _ in range(10):
    assert isinstance(x, Alpha) is False
    assert isinstance(x, Beta) is True
    assert isinstance(x, Gamma) is True
print("retype_after_gamma:", isinstance(x, Alpha), isinstance(x, Beta), isinstance(x, Gamma))

x.__class__ = Alpha
print("retype_back_alpha:", isinstance(x, Alpha), isinstance(x, Beta))


# 4. Post-warmup `__getattribute__` mutation and `@property __class__` on receiver
class PlainRecvBase:
    pass


class PlainRecv(PlainRecvBase):
    pass


pr = PlainRecv()
for _ in range(10):
    assert isinstance(pr, Beta) is False
print("recv_before:", isinstance(pr, Beta))


def fake_class_ga(self, name):
    if name == "__class__":
        return Gamma
    return object.__getattribute__(self, name)


PlainRecvBase.__getattribute__ = fake_class_ga
print("recv_ga_added:", isinstance(pr, Beta), isinstance(pr, Gamma), isinstance(pr, PlainRecv))
del PlainRecvBase.__getattribute__
print("recv_ga_deleted:", isinstance(pr, Beta), isinstance(pr, PlainRecv))


class PropClassRecv:
    @property
    def __class__(self):
        return Gamma


pcr = PropClassRecv()
for _ in range(5):
    assert isinstance(pcr, PropClassRecv) is True
    assert isinstance(pcr, Beta) is True
    assert isinstance(pcr, Gamma) is True
    assert isinstance(pcr, Alpha) is False
print("recv_prop_class:", isinstance(pcr, Beta), isinstance(pcr, Alpha))


# 5. `typing.Protocol` (runtime_checkable, non-runtime_checkable, concrete subclass)
class NonRuntimeProto(Protocol):
    def ping(self) -> int:
        ...


@runtime_checkable
class RunnableProto(Protocol):
    def run(self) -> int:
        ...


class ConcreteRunner(RunnableProto):
    def run(self) -> int:
        return 1


class DuckRunner:
    def run(self) -> int:
        return 2


class NotRunner:
    pass


cr = ConcreteRunner()
dr = DuckRunner()
nr = NotRunner()

for _ in range(5):
    assert isinstance(cr, RunnableProto) is True
    assert isinstance(dr, RunnableProto) is True
    assert isinstance(nr, RunnableProto) is False
    assert isinstance(cr, ConcreteRunner) is True
    assert isinstance(dr, ConcreteRunner) is False
print(
    "protocol_runtime:",
    isinstance(cr, RunnableProto),
    isinstance(dr, RunnableProto),
    isinstance(nr, RunnableProto),
)

try:
    isinstance(dr, NonRuntimeProto)
except TypeError as exc:
    print("protocol_non_runtime_err:", type(exc).__name__)

# Exact `object.__new__(NonRuntimeProto)` still matches via Py_IS_TYPE
nrp_inst = object.__new__(NonRuntimeProto)
print("protocol_non_runtime_exact:", isinstance(nrp_inst, NonRuntimeProto))


# 6. `typing.List` / `typing.Dict` / `typing.Tuple` legacy aliases
for _ in range(5):
    assert isinstance([1, 2], typing.List) is True
    assert isinstance((1, 2), typing.List) is False
    assert isinstance({"a": 1}, typing.Dict) is True
    assert isinstance((1, 2), typing.Tuple) is True
    assert isinstance(int, typing.Type) is True
    assert isinstance([1], (typing.Dict, typing.List)) is True
print(
    "typing_aliases:",
    isinstance([], typing.List),
    isinstance((), typing.List),
    isinstance({}, typing.Dict),
    isinstance([], (typing.Dict, typing.List)),
)


# 7. `ABC.register` (virtual subclass registration after warmup)
class MyABC(abc.ABC):
    pass


class VirtualMember:
    pass


vm = VirtualMember()
abc_inst = MyABC()

for _ in range(10):
    assert isinstance(vm, MyABC) is False
    assert isinstance(abc_inst, MyABC) is True
print("abc_before_register:", isinstance(vm, MyABC), isinstance(abc_inst, MyABC))

MyABC.register(VirtualMember)
for _ in range(10):
    assert isinstance(vm, MyABC) is True
    assert isinstance(42, MyABC) is False
print("abc_after_register:", isinstance(vm, MyABC), isinstance(42, MyABC))


# 8. `sys.setprofile` must still receive `c_call` / `c_return` for `isinstance`
profile_events = []


def profiler(frame, event, arg):
    if event in ("c_call", "c_return") and getattr(arg, "__name__", None) == "isinstance":
        profile_events.append(event)


def run_profiled_checks():
    a = isinstance(1, int)
    b = isinstance(ew, ExactWins)
    c = isinstance(st, Target)
    d = isinstance(u, Target)
    e = isinstance(1, (str, int))
    return (a, b, c, d, e)


# Warm up before enabling profiler
run_profiled_checks()
sys.setprofile(profiler)
try:
    prof_res = run_profiled_checks()
finally:
    sys.setprofile(None)

print("profile_res:", prof_res)
print("profile_event_count:", len(profile_events), "events:", profile_events)

# After clearing profiler, no further events fire and fast path still works
count_after_disable = len(profile_events)
assert run_profiled_checks() == prof_res
assert len(profile_events) == count_after_disable
print("profile_disabled_ok:", len(profile_events) == count_after_disable)


# 9. Tuple, union, subclass-of-tuple, and error precedence
class TupleSub(tuple):
    pass


ts = TupleSub((str, int))
print("tuple_sub:", isinstance(1, ts), isinstance(1.5, ts))
print("tuple_short_circuit:", isinstance(1, (int, 123)))
print("union_pipe:", isinstance(1, str | int), isinstance(1.5, str | int))
print("typing_union:", isinstance(1, typing.Union[str, int]))
print("object_and_type:", isinstance(1, object), isinstance(int, type), isinstance(1, type))

for bad_arg in (123, (str, 123)):
    try:
        isinstance(1, bad_arg)
    except TypeError as exc:
        print("bad_classinfo:", type(exc).__name__, str(exc))

try:
    isinstance(1)
except TypeError as exc:
    print("bad_arity:", type(exc).__name__, str(exc))
