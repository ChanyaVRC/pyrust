# Parity fixture for #3923 (V10): TLS-cached primitive class Value returned by
# `type(x)` without per-call OpaqueSlot allocation.
import builtins
import collections
import threading
import types

# 1. Identity & id() parity across all primitive kinds and storage shapes.
primitive_cases = [
    ("bool_true", True, bool),
    ("bool_false", False, bool),
    ("int_inline", 42, int),
    ("int_zero", 0, int),
    ("int_i64", (1 << 60) + 7, int),
    ("int_bigint", (1 << 128) + 9, int),
    ("float_norm", 3.25, float),
    ("float_negzero", -0.0, float),
    ("float_nan", float("nan"), float),
    ("str_empty", "", str),
    ("str_sso", "hello", str),
    ("str_heap", "a much longer heap-allocated string value for type() identity", str),
    ("list_empty", [], list),
    ("list_nonempty", [1, 2, 3], list),
    ("tuple_0", (), tuple),
    ("tuple_1", (1,), tuple),
    ("tuple_2", (1, 2), tuple),
    ("tuple_3", (1, 2, 3), tuple),
    ("tuple_5", (1, 2, 3, 4, 5), tuple),
    ("dict_empty", {}, dict),
    ("dict_nonempty", {"a": 1}, dict),
    ("set_empty", set(), set),
    ("set_nonempty", {1, 2}, set),
    ("bytes", b"abc", bytes),
    ("bytearray", bytearray(b"xyz"), bytearray),
    ("frozenset", frozenset({1, 2}), frozenset),
    ("complex", 1 + 2j, complex),
    ("none", None, types.NoneType),
    ("not_implemented", NotImplemented, types.NotImplementedType),
    ("ellipsis", ..., types.EllipsisType),
    ("range_small", range(5), range),
    ("range_big", range(0, 1 << 80, 1), range),
    ("slice", slice(1, 5, 2), slice),
    ("mappingproxy", types.MappingProxyType({"k": 1}), types.MappingProxyType),
]

for label, val, expected in primitive_cases:
    t1 = type(val)
    t2 = type(val)
    assert t1 is expected, f"{label}: type(val) is expected"
    assert t2 is expected, f"{label}: second type(val) is expected"
    assert t1 is t2, f"{label}: repeated type(val) identity"
    assert id(t1) == id(expected), f"{label}: id(type(val)) == id(expected)"
    assert val.__class__ is expected, f"{label}: __class__ is expected"
    assert id(val.__class__) == id(expected), f"{label}: id(__class__)"

print("primitives_ok:", len(primitive_cases))

# 2. Dict views (plain + OrderedDict) retain exact distinct class identity.
d = {"a": 1}
od = collections.OrderedDict([("a", 1)])
assert type(d.keys()) is type({}.keys())
assert id(type(d.keys())) == id(type({}.keys()))
assert type(d.items()) is type({}.items())
assert type(d.values()) is type({}.values())
assert type(od.keys()) is not type(d.keys())
assert type(od.items()) is not type(d.items())
assert type(od.values()) is not type(d.values())
assert issubclass(type(od.keys()), type(d.keys()))
print("dict_views_ok:", type(d.keys()).__name__, type(od.keys()).__name__)

# 3. bool vs int distinction.
assert type(True) is bool
assert type(True) is not int
assert type(False) is bool
assert type(False) is not int
assert type(1) is int
assert type(1) is not bool
assert id(type(True)) == id(bool)
assert id(type(1)) == id(int)
assert id(type(True)) != id(int)
assert isinstance(True, int)
print("bool_int_ok:", type(True) is bool, type(True) is not int, type(1) is int)

# 4. Hot loop identity & polymorphic type(x) site.
hits = 0
for i in range(200):
    if type(i) is int:
        hits += 1
assert hits == 200

ty = type
I = int
local_hits = 0
for i in range(200):
    if ty(i) is I:
        local_hits += 1
assert local_hits == 200

poly = [1, True, "s", 2.5, None, [1], (1, 2), {"a": 1}, {1}, range(2), b"x"]
poly_expected = [int, bool, str, float, types.NoneType, list, tuple, dict, set, range, bytes]
for _ in range(20):
    for obj, exp in zip(poly, poly_expected):
        assert type(obj) is exp
        assert id(type(obj)) == id(exp)
print("loops_ok:", hits, local_hits)


# 5. Subclasses of built-in primitives return the subclass, not the primitive base.
class MyInt(int):
    pass


class MyStr(str):
    pass


class MyList(list):
    pass


class MyDict(dict):
    pass


class MyTuple(tuple):
    pass


sub_cases = [
    (MyInt(7), MyInt, int),
    (MyStr("hi"), MyStr, str),
    (MyList([1, 2]), MyList, list),
    (MyDict({"x": 1}), MyDict, dict),
    (MyTuple((1, 2)), MyTuple, tuple),
]
for inst, sub_cls, base_cls in sub_cases:
    assert type(inst) is sub_cls
    assert type(inst) is not base_cls
    assert id(type(inst)) == id(sub_cls)
    assert isinstance(inst, base_cls)
print("subclasses_ok:", [type(inst).__name__ for inst, _, _ in sub_cases])


# 6. User instances, __class__ reassignment, and __class__ property override.
class A:
    pass


class B:
    pass


a = A()
assert type(a) is A
assert id(type(a)) == id(A)
a.__class__ = B
assert type(a) is B
assert type(a) is not A
assert id(type(a)) == id(B)


class LyingClass:
    @property
    def __class__(self):
        return int


liar = LyingClass()
assert type(liar) is LyingClass
assert type(liar) is not int
assert liar.__class__ is int
print("instance_rebind_ok:", type(a).__name__, type(liar).__name__, liar.__class__.__name__)


# 7. Metaclasses and classes.
class Meta(type):
    pass


class WithMeta(metaclass=Meta):
    pass


assert type(int) is type
assert type(bool) is type
assert type(A) is type
assert type(MyInt) is type
assert type(type) is type
assert id(type(int)) == id(type)
assert type(WithMeta) is Meta
assert type(WithMeta) is not type
assert id(type(WithMeta)) == id(Meta)
assert type(Meta) is type
print("metaclass_ok:", type(WithMeta).__name__, type(Meta).__name__)

# 8. Rebinding builtins.int does not poison cached type(1).
orig_int = builtins.int
try:
    builtins.int = object
    assert type(1) is orig_int
    assert id(type(1)) == id(orig_int)
    assert type(1) is not object
finally:
    builtins.int = orig_int
print("builtins_rebind_ok:", type(1) is int)

# 9. Threading: worker thread observes the exact same primitive class identity.
thread_results = []


def worker():
    thread_results.append(
        (
            type(1) is int,
            id(type(1)) == id(int),
            type(True) is bool,
            type("abc") is str,
            type(range(3)) is range,
        )
    )


t = threading.Thread(target=worker)
t.start()
t.join()
assert thread_results == [(True, True, True, True, True)]
print("thread_ok:", thread_results[0])
