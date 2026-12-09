# Adversarial parity tests for #4029 (W14): 1-arg zero-dispatch hot arm for
# canonical `type(x)`.
import builtins
import sys
import types

# ---------------------------------------------------------------------------
# 1. Custom `__class__` property / descriptor and `__getattribute__` proxy:
#    `type(proxy)` MUST return the true class and NEVER invoke `__class__`.
# ---------------------------------------------------------------------------
side_effects = []


class ClassPropertyProxy:
    @property
    def __class__(self):
        side_effects.append("property:__class__")
        return int


class ClassDescriptor:
    def __get__(self, instance, owner=None):
        side_effects.append("descriptor:__class__")
        return str

    def __set__(self, instance, value):
        pass


class ClassDescriptorProxy:
    __class__ = ClassDescriptor()


class GetAttributeProxy:
    def __getattribute__(self, name):
        side_effects.append(("__getattribute__", name))
        if name == "__class__":
            return float
        return object.__getattribute__(self, name)


class RebindA:
    pass


class RebindB:
    pass


p_prop = ClassPropertyProxy()
p_desc = ClassDescriptorProxy()
p_ga = GetAttributeProxy()

for _ in range(10):
    assert type(p_prop) is ClassPropertyProxy
    assert type(p_desc) is ClassDescriptorProxy
    assert type(p_ga) is GetAttributeProxy

# Local alias `ty = type` must also bypass `__class__` descriptors.
ty_alias = type
for _ in range(10):
    assert ty_alias(p_prop) is ClassPropertyProxy
    assert ty_alias(p_desc) is ClassDescriptorProxy
    assert ty_alias(p_ga) is GetAttributeProxy

assert side_effects == [], f"type(proxy) must never invoke __class__: {side_effects}"
assert p_prop.__class__ is int
assert p_desc.__class__ is str
assert p_ga.__class__ is float
print("proxy_side_effects:", side_effects)

rebound = RebindA()
assert type(rebound) is RebindA
rebound.__class__ = RebindB
assert type(rebound) is RebindB
assert type(rebound) is not RebindA
print("rebind_ok:", type(rebound).__name__)


# ---------------------------------------------------------------------------
# 2. Shadowed `type` local/global variable and `type` subclasses:
#    MUST NOT hit canonical `type` fast arm (strict pointer identity!).
# ---------------------------------------------------------------------------
def local_shadow_fn(x):
    type = lambda v: ("local-fn", v)
    return type(x)


class FakeTypeNamedClass:
    def __init__(self, x):
        self.x = x


FakeTypeNamedClass.__name__ = "type"


def local_shadow_class(x):
    type = FakeTypeNamedClass
    return type(x)


assert local_shadow_fn(7) == ("local-fn", 7)
fake_inst = local_shadow_class(99)
assert builtins.type(fake_inst) is FakeTypeNamedClass and fake_inst.x == 99


class MyType(type):
    log = []

    def __new__(mcs, *args):
        MyType.log.append((mcs.__name__, len(args)))
        if len(args) == 1:
            return ("mytype-1arg", builtins.type(args[0]).__name__)
        return super().__new__(mcs, *args)


class PlainTypeSub(type):
    pass


class MetaOfMeta(type):
    def __call__(cls, arg):
        return ("meta-of-meta", cls.__name__, arg)


class CustomCallTypeSub(type, metaclass=MetaOfMeta):
    pass


def poly_call_one(fn, arg):
    return fn(arg)


# Warm up polymorphic call site with canonical `type` first.
for i in range(10):
    assert poly_call_one(type, i) is int

assert poly_call_one(MyType, 42) == ("mytype-1arg", "int")
assert poly_call_one(CustomCallTypeSub, "k") == ("meta-of-meta", "CustomCallTypeSub", "k")
assert poly_call_one(FakeTypeNamedClass, 5).x == 5
try:
    poly_call_one(PlainTypeSub, 1)
    raise AssertionError("PlainTypeSub(1) must raise TypeError")
except TypeError as exc:
    plain_sub_err = str(exc)

# Re-hit canonical `type` at the same polymorphic site after misses.
assert poly_call_one(type, "after") is str
assert poly_call_one(type(int), 3.5) is float

# Module-level global shadowing of `type`, restored in finally.
ns = {}
exec(
    """
def call_global_type(x):
    return type(x)
r1 = call_global_type(10)
type = lambda v: ("global-shadow", v)
r2 = call_global_type(10)
""",
    ns,
)
assert ns["r1"] is int
assert ns["r2"] == ("global-shadow", 10)
print("shadow_and_sub_ok:", MyType.log, plain_sub_err)


# ---------------------------------------------------------------------------
# 3. Opaque builtin types & singletons.
# ---------------------------------------------------------------------------
opaque_cases = [
    ("len", len, "builtin_function_or_method"),
    ("list_iter", iter([]), "list_iterator"),
    ("tuple_iter", iter(()), "tuple_iterator"),
    ("str_iter", iter("ab"), "str_ascii_iterator"),
    ("dict_keyiter", iter({}), "dict_keyiterator"),
    ("none", None, "NoneType"),
    ("not_implemented", NotImplemented, "NotImplementedType"),
    ("ellipsis", Ellipsis, "ellipsis"),
    ("type", type, "type"),
    ("object", object, "type"),
    ("slice", slice(1), "slice"),
    ("module", sys, "module"),
    ("func", lambda: 0, "function"),
    ("gen", (x for x in (1,)), "generator"),
]
opaque_summary = []
for label, obj, expected_name in opaque_cases:
    t = type(obj)
    t_local = ty_alias(obj)
    assert t is t_local, f"{label}: type(obj) is ty_alias(obj)"
    opaque_summary.append((label, t.__name__))

assert type(None) is types.NoneType
assert type(NotImplemented) is types.NotImplementedType
assert type(Ellipsis) is types.EllipsisType
assert type(type) is type
assert type(object) is type
assert type(slice(1)) is slice
assert type(len) is types.BuiltinFunctionType
assert type(sys) is types.ModuleType
print("opaque_ok:", opaque_summary)


# ---------------------------------------------------------------------------
# 4. `bool` and `int`/`float`/`str`/`list`/`dict` subclasses.
# ---------------------------------------------------------------------------
class MyInt(int):
    pass


class MyFloat(float):
    pass


class MyStr(str):
    pass


class MyList(list):
    pass


class MyDict(dict):
    pass


assert type(True) is bool
assert type(False) is bool
assert type(True) is not int
assert type(1) is int
assert type(1) is not bool

sub_pairs = [
    (MyInt(1), MyInt, int),
    (MyFloat(1.5), MyFloat, float),
    (MyStr("hi"), MyStr, str),
    (MyList([1, 2]), MyList, list),
    (MyDict({"a": 1}), MyDict, dict),
]
for inst, sub_cls, base_cls in sub_pairs:
    assert type(inst) is sub_cls
    assert type(inst) is not base_cls
    assert ty_alias(inst) is sub_cls
    assert isinstance(inst, base_cls)
print("subclasses_ok:", [type(inst).__name__ for inst, _, _ in sub_pairs])


# ---------------------------------------------------------------------------
# 5. 3-arg `type(name, bases, dict)`, wrong-arity / keyword `TypeError`
#    exact wording, and `UnboundLocalError` for unset local argument.
# ---------------------------------------------------------------------------
init_sub_calls = []


class TrackedBase:
    def __init_subclass__(cls, **kwargs):
        super().__init_subclass__()
        init_sub_calls.append((cls.__name__, sorted(kwargs.items())))


Dyn = type("Dyn", (object,), {"x": 1})
assert type(Dyn) is type
assert type(Dyn()) is Dyn
assert Dyn.x == 1

DynSub = type("DynSub", (TrackedBase,), {"y": 2}, tag="ok")
assert type(DynSub) is type
assert type(DynSub()) is DynSub
assert DynSub.y == 2
print("three_arg_ok:", Dyn.__name__, Dyn.x, DynSub.__name__, init_sub_calls)


def capture_err(fn):
    try:
        fn()
        return ("OK", "")
    except Exception as exc:
        return (type(exc).__name__, str(exc))


def warm_then_unset(flag):
    if flag:
        val = 123
    return type(val)


for _ in range(5):
    assert warm_then_unset(True) is int

arity_errors = [
    ("0arg", capture_err(lambda: type())),
    ("2arg", capture_err(lambda: type(1, 2))),
    ("4arg", capture_err(lambda: type(1, 2, 3, 4))),
    ("kw_only", capture_err(lambda: type(x=1))[0]),
    ("1arg_kw", capture_err(lambda: type(1, x=2))),
    ("unset_local", capture_err(lambda: warm_then_unset(False))[0]),
]
print("arity_errors:", arity_errors)


# ---------------------------------------------------------------------------
# 6. `sys.setprofile` event log equality (off and on) & `sys.monitoring`.
# ---------------------------------------------------------------------------
def profiled_target(x):
    t = type(x)
    n = len([1, 2])
    return (t, n)


# Warm up before enabling profiler.
for _ in range(10):
    assert profiled_target(1) == (int, 2)

prof_events = []


def profiler(frame, event, arg):
    if event in ("call", "return"):
        name = frame.f_code.co_name
        if name in ("profiled_target", "poly_call_one"):
            prof_events.append((event, name))
    elif event in ("c_call", "c_return", "c_exception"):
        name = getattr(arg, "__name__", str(arg))
        if name in ("len", "type"):
            prof_events.append((event, name))


sys.setprofile(profiler)
try:
    r_p1 = profiled_target(p_prop)
    r_p2 = poly_call_one(type, True)
    r_p3 = poly_call_one(len, "abc")
finally:
    sys.setprofile(None)

assert r_p1 == (ClassPropertyProxy, 2)
assert r_p2 is bool
assert r_p3 == 3
print("profile_events:", prof_events)

# Confirm zero-dispatch resumes cleanly after disabling profiler.
for _ in range(10):
    assert profiled_target("after_prof") == (str, 2)

# `sys.monitoring` CALL / C_RETURN parity when a tool is armed.
mon_events = []
TOOL = 3  # dedicated free monitoring tool slot


def mon_target(x):
    return type(x)


for _ in range(5):
    assert mon_target(1) is int

if hasattr(sys, "monitoring"):
    mon = sys.monitoring
    ev = mon.events
    mon.use_tool_id(TOOL, "test_type_4029")
    try:
        def on_call(code, offset, callable_obj, arg0):
            if code is mon_target.__code__:
                mon_events.append(("CALL", callable_obj is type, arg0))

        def on_c_return(code, offset, callable_obj, arg0):
            if code is mon_target.__code__:
                mon_events.append(("C_RETURN", callable_obj is type, arg0))

        mon.register_callback(TOOL, ev.CALL, on_call)
        mon.register_callback(TOOL, ev.C_RETURN, on_c_return)
        mon.set_local_events(TOOL, mon_target.__code__, ev.CALL)
        assert mon_target(77) is int
        assert mon_target(p_prop) is ClassPropertyProxy
    finally:
        mon.set_local_events(TOOL, mon_target.__code__, 0)
        mon.register_callback(TOOL, ev.CALL, None)
        mon.register_callback(TOOL, ev.C_RETURN, None)
        mon.free_tool_id(TOOL)

print("monitoring_events:", [(kind, is_t, type(arg).__name__) for kind, is_t, arg in mon_events])
