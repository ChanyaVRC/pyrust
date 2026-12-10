# CPython 3.12.3 parity tests for tuple-free snapshot compare in generated
# `@dataclass.__eq__` (X6, #4063).
import gc
from dataclasses import dataclass, field


def attempt(label, fn, *args, **kwargs):
    try:
        res = fn(*args, **kwargs)
    except Exception as exc:
        print(label, "ERR", type(exc).__name__, exc)
    else:
        print(label, "OK", res)


# 1. Basic scalar equality, inequality, unbound __eq__, bound __eq__, == and !=
@dataclass
class Point:
    x: int
    y: str
    z: float = 0.0


p1 = Point(1, "hello", 2.5)
p2 = Point(1, "hello", 2.5)
p3 = Point(1, "world", 2.5)
p4 = Point(1, "hello", 2.5)
# Warm up fast path across multiple calls
for _ in range(5):
    assert p1 == p2
    assert p1 != p3
    assert Point.__eq__(p1, p2) is True
    assert Point.__eq__(p1, p3) is False
print(
    "basic:",
    p1 == p2,
    p1 != p2,
    p1 == p3,
    p1 != p3,
    Point.__eq__(p1, p2),
    Point.__eq__(p1, p3),
    p1.__eq__(p2),
    p1.__eq__(p3),
    Point.__eq__(p1, 42),
    Point.__eq__(p1, None),
    Point.__eq__(p1, (1, "hello", 2.5)),
    p1 == 42,
    p1 != 42,
    p1 == p1,
    Point.__eq__(p1, p1),
)

# Different numeric types with equal values (int/bool/float)
@dataclass
class NumBox:
    a: object
    b: object


print(
    "numeric_cross:",
    NumBox(1, 0.0) == NumBox(True, -0.0),
    NumBox(1, 2) == NumBox(1.0, 2.0),
    NumBox(1, 10**40) == NumBox(1, 10**40),
    NumBox(1, 10**40) == NumBox(1, 10**40 + 1),
)


# 2. NaN fields: identity short-circuit vs distinct NaN objects
@dataclass
class FloatBox:
    a: float
    b: int = 1


nan_shared = float("nan")
fb_self = FloatBox(nan_shared, 1)
fb_share = FloatBox(nan_shared, 1)
fb_distinct = FloatBox(float("nan"), 1)
print(
    "nan_eq:",
    fb_self == fb_self,
    FloatBox.__eq__(fb_self, fb_self),
    fb_self == fb_share,
    FloatBox.__eq__(fb_self, fb_share),
    fb_self == fb_distinct,
    FloatBox.__eq__(fb_self, fb_distinct),
    fb_self != fb_distinct,
)

# Complex NaN shared vs distinct
cnan = complex(float("nan"), 0.0)
print(
    "complex_nan:",
    NumBox(cnan, 1) == NumBox(cnan, 1),
    NumBox(complex(float("nan"), 0.0), 1) == NumBox(complex(float("nan"), 0.0), 1),
)


# 3. compare=False fields ignored (plain and non-plain/deleted)
@dataclass
class IgnoredField:
    x: int
    secret: int = field(default=0, compare=False)


ig1 = IgnoredField(10, 1)
ig2 = IgnoredField(10, 999)
ig3 = IgnoredField(20, 1)
print("compare_false_basic:", ig1 == ig2, ig1 == ig3, IgnoredField.__eq__(ig1, ig2))
del ig2.secret
print("compare_false_deleted:", ig1 == ig2)


@dataclass
class IgnoredProperty:
    x: int
    tag: int = field(default=1, init=False, compare=False)


prop_hits = []


def _get_tag(self):
    prop_hits.append("tag")
    return 123


IgnoredProperty.tag = property(_get_tag)
ip1 = IgnoredProperty(5)
ip2 = IgnoredProperty(5)
print("compare_false_prop:", ip1 == ip2, prop_hits)


# 4. Subclass vs base instance
@dataclass
class BaseDC:
    x: int
    y: int


@dataclass
class SubDC(BaseDC):
    z: int = 0


class PlainSub(BaseDC):
    pass


base_obj = BaseDC(1, 2)
sub_obj = SubDC(1, 2, 0)
psub1 = PlainSub(1, 2)
psub2 = PlainSub(1, 2)
psub3 = PlainSub(1, 3)
print(
    "subclass_vs_base:",
    BaseDC.__eq__(base_obj, sub_obj),
    SubDC.__eq__(sub_obj, base_obj),
    base_obj == sub_obj,
    sub_obj == base_obj,
    base_obj != sub_obj,
    BaseDC.__eq__(base_obj, psub1),
    PlainSub.__eq__(psub1, base_obj),
    base_obj == psub1,
    psub1 == psub2,
    psub1 == psub3,
)


# 5. Field __eq__ returning non-bool (truthy, falsy, __bool__ raising) & reflexive False
class TruthyRes:
    def __bool__(self):
        return True


class FalsyRes:
    def __bool__(self):
        return False


class BoomBool:
    def __bool__(self):
        raise ValueError("bool exploded")


class NonBoolEq:
    def __init__(self, mode):
        self.mode = mode

    def __eq__(self, other):
        if self.mode == "truthy":
            return TruthyRes()
        if self.mode == "falsy":
            return FalsyRes()
        if self.mode == "boom":
            return BoomBool()
        if self.mode == "never":
            return False
        return NotImplemented


@dataclass
class Box2:
    a: object
    b: object


print("nonbool_truthy:", Box2(NonBoolEq("truthy"), 1) == Box2(NonBoolEq("truthy"), 1))
print("nonbool_falsy:", Box2(NonBoolEq("falsy"), 1) == Box2(NonBoolEq("falsy"), 1))
attempt("nonbool_boom", lambda: Box2(NonBoolEq("boom"), 1) == Box2(NonBoolEq("boom"), 1))
# Same object with __eq__ returning False still compares True inside tuple equality!
never_obj = NonBoolEq("never")
print(
    "identity_short_circuit_custom_eq:",
    Box2(never_obj, 1) == Box2(never_obj, 1),
    Box2(NonBoolEq("never"), 1) == Box2(NonBoolEq("never"), 1),
)
# Short-circuit: earlier unequal scalar skips later raising __eq__
print(
    "short_circuit_before_boom:",
    Box2(1, NonBoolEq("boom")) == Box2(2, NonBoolEq("boom")),
)
# Earlier raising __eq__ runs BEFORE later unequal scalar
attempt(
    "boom_before_unequal_scalar",
    lambda: Box2(NonBoolEq("boom"), 1) == Box2(NonBoolEq("boom"), 2),
)


# 6. Field __eq__ mutating other.f2 and self.f2 during comparison (snapshot-before-compare!)
class MutatingEq:
    def __init__(self, tag, target=None, new_val=None):
        self.tag = tag
        self.target = target
        self.new_val = new_val

    def __eq__(self, other):
        if self.target is not None:
            self.target.f2 = self.new_val
        return True


@dataclass
class SnapshotDC:
    f1: object
    f2: int
    f3: int = 10


s_other = SnapshotDC(MutatingEq("rhs"), 42, 10)
s_self = SnapshotDC(MutatingEq("lhs", target=s_other, new_val=999), 42, 10)
res_snap = s_self == s_other
print("snapshot_mutate_other:", res_snap, s_other.f2)

# Mutate self.f2 as well
s_other2 = SnapshotDC(MutatingEq("rhs2"), 42, 10)
s_self2 = SnapshotDC(MutatingEq("lhs2"), 42, 10)
s_self2.f1.target = s_self2
s_self2.f1.new_val = -1
res_snap2 = s_self2 == s_other2
print("snapshot_mutate_self:", res_snap2, s_self2.f2)

# Also verify snapshot order on slots=True dataclass
@dataclass(slots=True)
class SlottedSnapshot:
    f1: object
    f2: int


ss_other = SlottedSnapshot(MutatingEq("srhs"), 77)
ss_self = SlottedSnapshot(MutatingEq("slhs", target=ss_other, new_val=888), 77)
print("slotted_snapshot_mutate:", ss_self == ss_other, ss_other.f2)


# 7. Custom __getattribute__ (non-plain fallback)
ga_log = []


@dataclass
class CustomGA:
    x: int
    y: int

    def __getattribute__(self, name):
        ga_log.append(name)
        return object.__getattribute__(self, name)


cga1 = CustomGA(1, 2)
cga2 = CustomGA(1, 2)
ga_log.clear()
print("custom_getattribute:", cga1 == cga2, ga_log)


# 8. Property / descriptor shadowing a field on class (non-plain fallback)
desc_reads = []


class ReadDesc:
    def __init__(self, key):
        self.key = key

    def __get__(self, obj, objtype=None):
        if obj is None:
            return 0
        desc_reads.append(self.key)
        return obj.__dict__[self.key]

    def __set__(self, obj, val):
        obj.__dict__[self.key] = val


@dataclass
class DescDC:
    x: int = ReadDesc("x")
    y: int = 2


dd1 = DescDC(3, 4)
dd2 = DescDC(3, 4)
desc_reads.clear()
print("desc_shadow:", dd1 == dd2, desc_reads)


# 9. Dynamic class mutation after warm-up (guard invalidation + ABA recreation)
@dataclass
class MutTarget:
    x: int
    y: int


mt1 = MutTarget(1, 2)
mt2 = MutTarget(1, 2)
# Warm up fast path
for _ in range(5):
    assert mt1 == mt2
print("mut_before:", mt1 == mt2)

# Attach property shadowing x after warm-up
mut_prop_calls = []


def _mut_x(self):
    mut_prop_calls.append(self.__dict__["x"])
    return self.__dict__["x"] * 10


MutTarget.x = property(_mut_x)
print("mut_after_prop:", mt1 == mt2, mut_prop_calls)
del MutTarget.x
print("mut_after_del_prop:", mt1 == mt2)

# Attach custom __getattribute__ after warm-up
mut_ga_calls = []


def _mut_ga(self, name):
    mut_ga_calls.append(name)
    return object.__getattribute__(self, name)


MutTarget.__getattribute__ = _mut_ga
print("mut_after_ga:", mt1 == mt2, mut_ga_calls)
del MutTarget.__getattribute__
print("mut_after_del_ga:", mt1 == mt2)

# Replace __eq__ after warm-up (invalidates EQ_SPEC_CACHE)
saved_eq = MutTarget.__eq__
MutTarget.__eq__ = lambda self, other: "custom_eq"
print("mut_after_replace_eq:", mt1 == mt2)
MutTarget.__eq__ = saved_eq
print("mut_after_restore_eq:", mt1 == mt2)

# Recreate classes in a loop with GC (ABA safety stress test)
aba_results = []
for i in range(40):

    @dataclass
    class TempDC:
        a: int
        b: int

    t1 = TempDC(i, i + 1)
    t2 = TempDC(i, i + 1)
    t3 = TempDC(i, i + 2)
    aba_results.append((t1 == t2, t1 == t3))
    del TempDC, t1, t2, t3
    if i % 10 == 9:
        gc.collect()
print("aba_loop_ok:", all(r == (True, False) for r in aba_results), len(aba_results))


# Custom __class__ property spoofing (like unittest.mock.Mock(spec=DC))
class SpoofPoint:
    def __init__(self, x, y, z):
        self.x = x
        self.y = y
        self.z = z

    @property
    def __class__(self):
        return Point


spoof_eq = SpoofPoint(1, "hello", 2.5)
spoof_ne = SpoofPoint(9, "hello", 2.5)
print("spoof_class:", p1 == spoof_eq, p1 == spoof_ne, Point.__eq__(p1, spoof_eq))


# 10. Deleted field attribute & __getattr__ & class default
@dataclass
class DelDC:
    x: int
    y: int


da = DelDC(1, 2)
db = DelDC(1, 2)
# Warm up first
assert da == db
del da.x
attempt("del_self_x", lambda: da == db)
attempt("del_self_x_same_obj", lambda: da == da)

# Unequal field 0 MUST still raise AttributeError if field 1 is deleted on other!
da2 = DelDC(1, 2)
db2 = DelDC(99, 2)
del db2.y
attempt("del_other_y_after_unequal_x", lambda: da2 == db2)

# Both missing different fields: self's missing attribute raises first
da3 = DelDC(1, 2)
db3 = DelDC(1, 2)
del da3.y
del db3.x
attempt("del_both_order", lambda: da3 == db3)


@dataclass
class WithGetAttr:
    x: int
    y: int

    def __getattr__(self, name):
        return 777


wga1 = WithGetAttr(1, 2)
wga2 = WithGetAttr(1, 777)
assert wga1 == WithGetAttr(1, 2)
del wga1.y
print("del_with_getattr:", wga1 == wga2, wga1 == WithGetAttr(1, 2))


@dataclass
class WithClassDefault:
    x: int
    y: int = field(init=False, default=50)


wcd1 = WithClassDefault(1)
wcd2 = WithClassDefault(1)
wcd3 = WithClassDefault(2)
print("class_default_init_false:", wcd1 == wcd2, wcd1 == wcd3)


# 11. eq=False dataclass
@dataclass(eq=False)
class NoEq:
    x: int


ne1 = NoEq(1)
ne2 = NoEq(1)
print("eq_false:", ne1 == ne1, ne1 == ne2, ne1 != ne2)


# 12. Arity & keyword argument diagnostics
def attempt_type(label, fn, *args, **kwargs):
    try:
        res = fn(*args, **kwargs)
    except Exception as exc:
        print(label, "ERR", type(exc).__name__)
    else:
        print(label, "OK", res)


attempt_type("arity_0", Point.__eq__)
attempt("arity_1", Point.__eq__, p1)
attempt("arity_3", Point.__eq__, p1, p2, p3)
attempt("kw_other_ok", Point.__eq__, p1, other=p2)
attempt("kw_bad", Point.__eq__, p1, bad=p2)
attempt("kw_dup_self", Point.__eq__, p1, p2, self=p1)


# 13. frozen=True, slots=True, frozen+slots, mixed inheritance
@dataclass(frozen=True)
class FrozenDC:
    x: int
    y: str
    z: int = field(default=0, compare=False)


f1 = FrozenDC(1, "a", 10)
f2 = FrozenDC(1, "a", 20)
f3 = FrozenDC(1, "b", 10)
for _ in range(5):
    assert f1 == f2
    assert f1 != f3
print("frozen:", f1 == f2, f1 == f3, FrozenDC.__eq__(f1, f2), f1 == f1)


@dataclass(slots=True)
class SlotsDC:
    x: int
    y: str
    ignored: int = field(default=0, compare=False)


sl1 = SlotsDC(1, "a", 10)
sl2 = SlotsDC(1, "a", 99)
sl3 = SlotsDC(2, "a", 10)
for _ in range(5):
    assert sl1 == sl2
    assert sl1 != sl3
print("slots:", sl1 == sl2, sl1 == sl3, SlotsDC.__eq__(sl1, sl2), sl1 == sl1)

# Deleted slot on slots=True
sl_del = SlotsDC(1, "a", 10)
del sl_del.y
attempt("slots_del_self", lambda: sl_del == sl2)
attempt("slots_del_other_after_unequal", lambda: sl3 == sl_del)
del sl2.ignored
print("slots_del_ignored:", sl1 == sl2)


@dataclass(frozen=True, slots=True)
class FrozenSlotsDC:
    a: int
    b: int


fs1 = FrozenSlotsDC(3, 4)
fs2 = FrozenSlotsDC(3, 4)
fs3 = FrozenSlotsDC(3, 5)
print("frozen_slots:", fs1 == fs2, fs1 == fs3, FrozenSlotsDC.__eq__(fs1, fs2))


# Mixed inheritance: slotted child of dict parent & dict child of slotted parent
@dataclass
class DictParent:
    a: int


@dataclass(slots=True)
class SlottedChild(DictParent):
    b: int


@dataclass(slots=True)
class SlottedParent:
    a: int


@dataclass
class DictChild(SlottedParent):
    b: int


sc1, sc2, sc3 = SlottedChild(1, 2), SlottedChild(1, 2), SlottedChild(1, 3)
dc1, dc2, dc3 = DictChild(1, 2), DictChild(1, 2), DictChild(1, 3)
print("mixed_inherit:", sc1 == sc2, sc1 == sc3, dc1 == dc2, dc1 == dc3)


# 14. Self-referential & mutually recursive dataclasses
@dataclass
class RecNode:
    val: int
    nxt: object = None


rn1 = RecNode(1)
rn1.nxt = rn1
rn2 = RecNode(1)
rn2.nxt = rn2
print("rec_self_eq_self:", rn1 == rn1)
try:
    rn1 == rn2
except RecursionError:
    print("rec_distinct_cycle: RecursionError")

mr1 = RecNode(1)
mr2 = RecNode(1)
mr1.nxt = mr2
mr2.nxt = mr1
try:
    mr1 == mr2
except RecursionError:
    print("rec_mutual_cycle: RecursionError")


# 15. Empty dataclass & >8 fields dataclass (SmallVec spill beyond 8)
@dataclass
class EmptyDC:
    pass


e1 = EmptyDC()
e2 = EmptyDC()
print("empty_dc:", e1 == e2, e1 == e1, EmptyDC.__eq__(e1, e2), EmptyDC.__eq__(e1, 1))


@dataclass
class ManyFields:
    f0: object
    f1: object
    f2: object
    f3: object
    f4: object
    f5: object
    f6: object
    f7: object
    f8: object
    f9: object
    f10: object
    f11: object


mf1 = ManyFields(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11)
mf2 = ManyFields(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11)
mf3 = ManyFields(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 99)
print("many_scalar:", mf1 == mf2, mf1 == mf3, ManyFields.__eq__(mf1, mf2))

# >8 fields with non-scalar custom objects exercising SmallVec spill
mf_obj1 = ManyFields(
    NonBoolEq("truthy"), 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, NonBoolEq("truthy")
)
mf_obj2 = ManyFields(
    NonBoolEq("truthy"), 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, NonBoolEq("truthy")
)
mf_obj3 = ManyFields(
    NonBoolEq("truthy"), 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, NonBoolEq("falsy")
)
print("many_nonscalar_spill:", mf_obj1 == mf_obj2, mf_obj3 == mf_obj1)


# 16. Dict-backed instance & reordered __dict__ keys (hint miss + live dict)
@dataclass
class DictBackedDC:
    x: int
    y: int


db_a = DictBackedDC(1, 2)
db_b = DictBackedDC(1, 2)
# Warm up inline hints
assert db_a == db_b
# Replace __dict__ on db_a
ext = {"y": 2, "x": 1}
db_a.__dict__ = ext
print("dict_backed_eq:", db_a == db_b)
ext["x"] = 99
print("dict_backed_live_mut:", db_a == db_b)

# Different inline attribute insertion order (forces hint miss & re-hint)
ro1 = DictBackedDC(1, 2)
ro2 = DictBackedDC.__new__(DictBackedDC)
ro2.y = 2
ro2.x = 1
print("reordered_inline:", ro1 == ro2, ro2 == ro1)


# 17. Ordering methods remain untouched and consistent
@dataclass(order=True)
class OrderedDC:
    x: int
    y: int


o1, o2, o3 = OrderedDC(1, 2), OrderedDC(1, 2), OrderedDC(1, 3)
print("ordered:", o1 == o2, o1 < o3, o1 <= o2, o3 > o1, o2 >= o1)
