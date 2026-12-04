# Parity tests for the 1-argument `type(x)` vectorcall fast entry (issue #3821).
# Mirrors CPython's `CALL_NO_KW_TYPE_1`: exact `type` with 1 positional arg
# returns the object's true runtime type without `__class__` lookup, while
# 3-arg class creation, wrong arity, keyword args, `type` subclasses, and
# profiling preserve full CPython 3.12 semantics.

import sys


class Plain:
    def method(self):
        return 1


class CustomMeta(type):
    calls = []

    def __call__(cls, *args, **kwargs):
        CustomMeta.calls.append((cls.__name__, args, sorted(kwargs.items())))
        return ("custom-meta-call", cls.__name__, args)


class WithCustomMeta(metaclass=CustomMeta):
    pass


def sample_fn():
    return 0


def sample_gen():
    yield 1


def inspect_running_gen():
    holder = []

    def g():
        # Calling type(gen) from inside the running generator must work.
        yield type(holder[0]).__name__

    gen = g()
    holder.append(gen)
    return next(gen)


def warm_type_one_arg(items):
    return [type(x) for x in items]


mixed_values = [
    0,
    1,
    True,
    False,
    3.5,
    1 + 2j,
    "hello",
    b"bytes",
    bytearray(b"ba"),
    [1, 2],
    (1, 2),
    {"a": 1},
    {1, 2},
    frozenset([1]),
    None,
    NotImplemented,
    ...,
    range(3),
    slice(1, 5, 2),
    Plain(),
    Plain,
    WithCustomMeta,
    sample_fn,
    Plain().method,
    len,
    sys,
    sample_gen(),
    map(abs, [1]),
    zip([1], [2]),
    filter(None, [1]),
    enumerate([1]),
    reversed([1]),
    property(lambda self: 1),
    staticmethod(sample_fn),
    classmethod(sample_fn),
]

# Run multiple passes so the call site is warm on the 1-arg vectorcall entry.
first_pass = warm_type_one_arg(mixed_values)
second_pass = warm_type_one_arg(mixed_values)
assert first_pass == second_pass
print("mixed-names", [t.__name__ for t in second_pass])
print(
    "mixed-identities",
    second_pass[0] is int,
    second_pass[2] is bool,
    second_pass[14] is type(None),
    second_pass[19] is Plain,
    second_pass[20] is type,
    second_pass[21] is CustomMeta,
)
print("running-gen", inspect_running_gen())


# `type(x)` must return the actual runtime type and NEVER consult `__class__`
# descriptors or custom `__getattribute__`.
attr_log = []


class FakeClassProp:
    @property
    def __class__(self):
        attr_log.append("prop")
        return int


class FakeGetAttribute:
    def __getattribute__(self, name):
        attr_log.append(("getattribute", name))
        if name == "__class__":
            return str
        return object.__getattribute__(self, name)


class RebindA:
    pass


class RebindB:
    pass


def warm_get_type(x):
    return type(x)


for _ in range(5):
    assert warm_get_type(1) is int

fake_prop = FakeClassProp()
fake_ga = FakeGetAttribute()
t_prop = warm_get_type(fake_prop)
t_ga = warm_get_type(fake_ga)
print("no-dunder-class-lookup", t_prop is FakeClassProp, t_ga is FakeGetAttribute, attr_log)
print("dunder-class-still-works", fake_prop.__class__ is int, fake_ga.__class__ is str, attr_log)

rebind = RebindA()
t_before = warm_get_type(rebind)
rebind.__class__ = RebindB
t_after = warm_get_type(rebind)
print("rebind-class", t_before is RebindA, t_after is RebindB)


# 1-arg and 3-arg calls at the SAME function / call site, plus kwargs forwarding
# to `__init_subclass__`.
init_subclass_log = []


class HookBase:
    def __init_subclass__(cls, **kwargs):
        super().__init_subclass__()
        init_subclass_log.append((cls.__name__, sorted(kwargs.items())))


def same_site_varargs(fn, *args, **kwargs):
    return fn(*args, **kwargs)


for i in range(4):
    assert same_site_varargs(type, i) is int

Dyn1 = same_site_varargs(type, "Dyn1", (HookBase,), {"x": 10}, tag="alpha")
assert same_site_varargs(type, Dyn1()) is Dyn1
print("same-site-3arg", Dyn1.__name__, Dyn1.x, init_subclass_log)

# Direct positional 1-arg and 3-arg in the same loop / function.
def direct_mixed_arity():
    out = []
    for i in range(4):
        out.append(type(i).__name__)
    cls = type("DirectDyn", (HookBase,), {"v": 99})
    out.append(cls.__name__)
    out.append(type(cls()).__name__)
    out.append(type(cls).__name__)
    return out


print("direct-mixed", direct_mixed_arity())


# Arity errors, keyword errors, and UnboundLocalError after warm-up.
def error_name(thunk):
    try:
        thunk()
        return "ok"
    except Exception as exc:
        return type(exc).__name__


def warm_then_unbound(flag):
    if flag:
        val = 123
    return type(val)


for _ in range(4):
    assert warm_then_unbound(True) is int

print(
    "errors",
    error_name(lambda: type()),
    error_name(lambda: type(1, 2)),
    error_name(lambda: type(1, 2, 3, 4)),
    error_name(lambda: type(x=1)),
    error_name(lambda: type(1, x=2)),
    error_name(lambda: warm_then_unbound(False)),
)


# `type` subclasses and custom metaclass `__call__` MUST miss the exact-`type`
# vectorcall cache entry at the same call site.
sub_new_log = []


class CustomNewTypeSub(type):
    def __new__(mcs, *args):
        sub_new_log.append((mcs.__name__, len(args)))
        if len(args) == 1:
            return ("sub-new-1arg", type(args[0]).__name__)
        return super().__new__(mcs, *args)


class MetaMeta(type):
    def __call__(cls, arg):
        return ("meta-meta-call", cls.__name__, arg)


class CustomCallTypeSub(type, metaclass=MetaMeta):
    pass


class PlainTypeSub(type):
    pass


def call_one(fn, arg):
    return fn(arg)


# Warm with exact `type`.
for i in range(5):
    assert call_one(type, i) is int

t_alias = type
print("alias-hit", call_one(t_alias, "ok") is str)
print("custom-new-sub", call_one(CustomNewTypeSub, 7), sub_new_log)
print("custom-call-sub", call_one(CustomCallTypeSub, 7))
print("plain-type-sub-1arg", error_name(lambda: call_one(PlainTypeSub, 7)))
print("custom-meta-class", call_one(WithCustomMeta, 42))
# Re-warm with exact `type` again after polymorphic misses.
print("rewarm-type", call_one(type, [1, 2]) is list, CustomMeta.calls)


# `sys.setprofile` after warm-up must match CPython 3.12.
def profiled_worker(x):
    return type(x)


for i in range(5):
    assert profiled_worker(i) is int

prof_events = []


def profiler(frame, event, arg):
    if event in ("call", "return"):
        name = frame.f_code.co_name
        if name in ("profiled_worker", "call_one", "__init_subclass__"):
            prof_events.append((event, name))
    elif event in ("c_call", "c_return"):
        name = getattr(arg, "__name__", "")
        if name in ("len", "type"):
            prof_events.append((event, name))


sys.setprofile(profiler)
try:
    p1 = profiled_worker("abc")
    p2 = call_one(type, 3.14)
    p3 = call_one(len, [1, 2, 3])
    DynProf = type("DynProf", (HookBase,), {}, flag=True)
finally:
    sys.setprofile(None)

print("profiled", p1 is str, p2 is float, p3, DynProf.__name__, prof_events)
