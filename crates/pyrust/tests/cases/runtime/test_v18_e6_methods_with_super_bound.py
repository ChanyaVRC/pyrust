# Parity regression suite for PyRust v18 Wave 3 Unit E6 (#4220):
#   1. method_cache.rs: resolve_special_method_cached empty-attrs short-circuit,
#      resolved_special_method, ClassObjAttr & ClassAttr guard ordering
#   2. binop_and_getattr.rs: Value::bound_method_from_value zero-alloc creation,
#      refcount/weakref/finalizer parity, property/slots/namedtuple guards
#   3. super_method.rs: sequential borrow consolidation on LoadSuperMethod and
#      resolved_super_method
#   4. direct_method_sites.rs: bound-container fast lanes (set.add inline-int,
#      list.append/pop, deque append/popleft, dict.get, bound __len__)

import collections
import decimal
import gc
import sys
import weakref


def err_name(fn):
    try:
        fn()
    except BaseException as exc:
        return type(exc).__name__
    return "NO_ERROR"


# ---------------------------------------------------------------------------
# 1. `with` / resolve_special_method_cached / ClassObjAttr / property_read
# ---------------------------------------------------------------------------

class EmptyCM:
    def __enter__(self):
        return 7

    def __exit__(self, exc_type, exc_val, exc_tb):
        return False


class SlottedCM:
    __slots__ = ()

    def __enter__(self):
        return 11

    def __exit__(self, exc_type, exc_val, exc_tb):
        return False


class AttrCM:
    def __init__(self, val, suppress=False):
        self.val = val
        self.suppress = suppress

    def __enter__(self):
        return self.val

    def __exit__(self, exc_type, exc_val, exc_tb):
        return self.suppress


def run_with_loop(cm, n=8):
    total = 0
    for _ in range(n):
        with cm as v:
            total += v
    return total


print("with_empty:", run_with_loop(EmptyCM()))
print("with_slotted:", run_with_loop(SlottedCM()))
print("with_attrs:", run_with_loop(AttrCM(5)))

# Class mutation invalidates cached __enter__ / __exit__ on hot site.
class MutableCM:
    def __enter__(self):
        return 1

    def __exit__(self, t, v, tb):
        return False


def run_mutable_with(cm):
    with cm as v:
        return v


mcm = MutableCM()
before_patch = [run_mutable_with(mcm) for _ in range(5)]
MutableCM.__enter__ = lambda self: 99
after_patch = [run_mutable_with(mcm) for _ in range(3)]
print("with_class_patch:", before_patch, after_patch)

# Inherited base mutation invalidates subclass site.
class BaseCM:
    def __enter__(self):
        return "base"

    def __exit__(self, t, v, tb):
        return False


class DerivedCM(BaseCM):
    pass


def run_derived_with(cm):
    with cm as v:
        return v


dcm = DerivedCM()
d_before = [run_derived_with(dcm) for _ in range(5)]
BaseCM.__enter__ = lambda self: "base_v2"
d_after = [run_derived_with(dcm) for _ in range(3)]
print("with_base_patch:", d_before, d_after)


# Descriptor __enter__ / __exit__ (property / custom descriptor).
class EnterDesc:
    def __get__(self, obj, objtype=None):
        return lambda: f"desc:{obj.tag}"


class DescCM:
    def __init__(self, tag):
        self.tag = tag

    __enter__ = EnterDesc()

    def __exit__(self, t, v, tb):
        return t is ValueError


def run_desc_with(cm, boom=False):
    with cm as v:
        if boom:
            raise ValueError("ignored")
        return v
    return "suppressed"


print("with_desc:", run_desc_with(DescCM("ok")), run_desc_with(DescCM("x"), boom=True))


# Explicit base calls (ClassObjAttr): polymorphism + class mutation + static/class methods.
class BaseCall:
    def f(self, x):
        return x + 1

    @staticmethod
    def sf(x):
        return x * 2

    @classmethod
    def cf(cls, x):
        return (cls.__name__, x)


class AltBaseCall:
    def f(self, x):
        return x + 100


def call_explicit(cls, obj, n=6):
    total = 0
    for i in range(n):
        total += cls.f(obj, i)
    return total


bo = BaseCall()
print("explicit_base_1:", call_explicit(BaseCall, bo))
print("explicit_base_poly:", call_explicit(AltBaseCall, bo))
BaseCall.f = lambda self, x: x + 10
print("explicit_base_mutated:", call_explicit(BaseCall, bo))
print("explicit_static_cls:", BaseCall.sf(6), BaseCall.cf(3))


# Property reads, slots, namedtuple TupleItem.
class PropHolder:
    __slots__ = ("_x",)

    def __init__(self, x):
        self._x = x

    @property
    def x(self):
        return self._x + 1


class PropSub(PropHolder):
    pass


def read_prop(obj, n=6):
    s = 0
    for _ in range(n):
        s += obj.x
    return s


ph = PropHolder(10)
ps = PropSub(20)
print("prop_read:", read_prop(ph), read_prop(ps))
PropHolder.x = property(lambda self: self._x + 100)
print("prop_mutated:", read_prop(ph), read_prop(ps))

Pt = collections.namedtuple("Pt", ["a", "b"])
pt = Pt(3, 4)
print("namedtuple_read:", [pt.a + pt.b for _ in range(5)])


# ---------------------------------------------------------------------------
# 2. Value::bound_method_from_value zero-alloc creation & lifecycle parity
# ---------------------------------------------------------------------------

class BoundTarget:
    def __init__(self, base):
        self.base = base

    def add(self, x):
        return self.base + x

    @classmethod
    def cls_m(cls, x):
        return (cls.__name__, x)

    @staticmethod
    def stat_m(x):
        return x * 3


class EmptyBoundTarget:
    def ping(self):
        return "pong"


def make_bound(obj):
    return obj.add


def make_empty_bound(obj):
    return obj.ping


def check_bm_refcount_deltas():
    obj = BoundTarget(10)
    empty_obj = EmptyBoundTarget()
    # Warm ClassAttr caches (both non-empty and empty attrs).
    for _ in range(6):
        _ = make_bound(obj)
        _ = make_empty_bound(empty_obj)

    # Exact sys.getrefcount delta parity before / during / after `m = obj.meth`.
    r0 = sys.getrefcount(obj)
    m1 = obj.add
    r1 = sys.getrefcount(obj)
    m2 = obj.add
    r2 = sys.getrefcount(obj)
    del m1
    r3 = sys.getrefcount(obj)
    del m2
    r4 = sys.getrefcount(obj)
    m3 = obj.add
    m4 = obj.add
    call_res = (m3(5), m4(7), m3 == m4, m3 is not m4, m3.__self__ is obj)

    er0 = sys.getrefcount(empty_obj)
    em1 = empty_obj.ping
    er1 = sys.getrefcount(empty_obj)
    del em1
    er2 = sys.getrefcount(empty_obj)
    em2 = empty_obj.ping
    em_res = (em2(), em2.__self__ is empty_obj)
    return (r1 - r0, r2 - r0, r3 - r0, r4 - r0), call_res, (er1 - er0, er2 - er0), em_res


for _ in range(3):
    bm_d, bm_call, ebm_d, ebm_res = check_bm_refcount_deltas()
print("bm_refcount_deltas:", bm_d, bm_call)
print("bm_empty_refcount_deltas:", ebm_d, ebm_res)

bt = BoundTarget(10)
ebt = EmptyBoundTarget()

# Self-aliasing register (`x = x.ping`).
def self_alias_bind(x):
    x = x.ping
    return x()


print("bm_self_alias:", [self_alias_bind(ebt) for _ in range(5)])

# Weakref & __del__ liveness while bound method is sole strong owner.
del_log = []


class FinalizableObj:
    def __init__(self, label):
        self.label = label

    def greet(self):
        return f"hi:{self.label}"

    def __del__(self):
        del_log.append(self.label)


def bind_greet(o):
    return o.greet


fo_warm = FinalizableObj("warm")
for _ in range(5):
    _ = bind_greet(fo_warm)
del fo_warm
gc.collect()
del_log.clear()

fo = FinalizableObj("live")
wr = weakref.ref(fo)
bm = bind_greet(fo)
del fo
gc.collect()
alive_with_bm = (wr() is not None, bm(), list(del_log))
del bm
gc.collect()
after_bm_drop = (wr() is None, list(del_log))
print("bm_finalizer:", alive_with_bm, after_bm_drop)

# Instance-dict shadow after ClassAttr warmup.
ebt_shadow = EmptyBoundTarget()
_ = [make_empty_bound(ebt_shadow) for _ in range(5)]
ebt_shadow.ping = lambda: "shadowed"
print("bm_shadow:", make_empty_bound(ebt_shadow)(), make_empty_bound(ebt)())

# ClassMethod & StaticMethod on warmed ClassAttr site.
print("bm_cls_stat:", [bt.cls_m(i) for i in range(3)], [bt.stat_m(i) for i in range(3)])


# ---------------------------------------------------------------------------
# 3. super() borrow consolidation & edge cases
# ---------------------------------------------------------------------------

class SA:
    def step(self, x):
        return x + 1

    @property
    def prop(self):
        return "SA.prop"

    @classmethod
    def cm(cls, x):
        return f"SA:{cls.__name__}:{x}"

    @staticmethod
    def sm(x):
        return x * 10


class SB(SA):
    def step(self, x):
        return super().step(x) + 2

    def read_prop(self):
        return super().prop

    def call_sm(self, x):
        return super().sm(x)

    @classmethod
    def cm(cls, x):
        return super().cm(x) + "+SB"

    def in_comp(self, xs):
        return [super().step(v) for v in xs]

    def in_closure(self):
        def inner(obj, v):
            return super().step(v)
        return inner

    def in_closure_bad(self):
        def inner(v):
            return super().step(v)
        return inner


class SC(SB):
    def step(self, x):
        return super().step(x) + 4


# Diamond MRO.
class DL(SA):
    def step(self, x):
        return super().step(x) + 10


class DR(SA):
    def step(self, x):
        return super().step(x) + 20


class DD(DL, DR):
    def step(self, x):
        return super().step(x) + 100


sb = SB()
sc = SC()
dd = DD()
print("super_hot:", [sb.step(i) for i in range(6)], [sc.step(i) for i in range(6)])
print("super_diamond:", [dd.step(i) for i in range(5)])
print("super_desc:", sb.read_prop(), sb.call_sm(3), SB.cm(7), SC.cm(7))
print(
    "super_comp_closure:",
    sb.in_comp([1, 2, 3]),
    sb.in_closure()(sb, 5),
    err_name(lambda: sb.in_closure_bad()(5)),
)

# Explicit 2-arg super(cls, obj).
print("super_2arg:", super(SC, sc).step(1), super(SB, sc).step(1))

# Base class mutation invalidates super cache.
SA.step = lambda self, x: x + 1000
print("super_mutated_base:", sb.step(1), sc.step(1), dd.step(1))

# Deleting an intermediate override invalidates super cache and falls through to grandparent.
class GrandBase:
    def tag(self):
        return "grand"


class MidBase(GrandBase):
    def tag(self):
        return "mid"


class LeafChild(MidBase):
    def tag(self):
        return super().tag() + "+leaf"


lc = LeafChild()
lc_before = [lc.tag() for _ in range(5)]
del MidBase.tag
lc_after = [lc.tag() for _ in range(3)]
print("super_del_mid:", lc_before, lc_after)

# Builtin base (Generic super site).
class SubList(list):
    def __init__(self, items):
        super().__init__(items)


print("super_builtin_base:", [SubList([i, i + 1]) for i in range(4)])

# Rebinding global `super` and restoring.
class RebindTest(SA):
    def run(self):
        return super().step(1)


rt = RebindTest()
rb_before = [rt.run() for _ in range(4)]
_orig_super = super


class FakeSuper:
    def step(self, x):
        return -999


super = lambda *a: FakeSuper()
rb_rebound = rt.run()
super = _orig_super
rb_restored = rt.run()
print("super_rebind:", rb_before[-1], rb_rebound, rb_restored)


# Error edge cases.
def bad_no_args():
    return super()


def bad_no_class(x):
    return super()


print(
    "super_errors:",
    err_name(bad_no_args),
    err_name(lambda: bad_no_class(1)),
    err_name(lambda: super(SC, sb)),
)


# ---------------------------------------------------------------------------
# 4. Bound-container fast lanes: set.add, list.append/pop, deque, dict.get, __len__
# ---------------------------------------------------------------------------

# 4a. set.add (direct and bound): inline int, str, big int, bool/int/float/Decimal parity.
s_int = set()
add_int = s_int.add
for i in range(260):
    add_int(i & 63)
    s_int.add(i & 63)
print("set_add_int_len:", len(s_int), 0 in s_int, 63 in s_int)

s_str = set()
add_str = s_str.add
for k in ["a", "bb", "long_heap_string_key_1", "long_heap_string_key_2", "a"]:
    add_str(k)
print("set_add_str:", len(s_str), sorted(s_str))

# Out-of-i48 ints (Opaque::PyInt64 and PyBigInt).
big1 = 1 << 60
big2 = -(1 << 60)
huge = 1 << 100
s_big = set()
add_big = s_big.add
for v in (1, big1, big2, huge, big1, huge):
    add_big(v)
print("set_add_big:", len(s_big), big1 in s_big, big2 in s_big, huge in s_big)

# Critical True == 1, False == 0, 1.0 == 1, Decimal(1) == 1 deduplication parity!
s_t1 = {1}
add_t1 = s_t1.add
add_t1(True)
s_t1.add(True)
elem_t1 = next(iter(s_t1))

s_t2 = {True}
add_t2 = s_t2.add
add_t2(1)
s_t2.add(1)
elem_t2 = next(iter(s_t2))

s_f1 = {0}
add_f1 = s_f1.add
add_f1(False)
elem_f1 = next(iter(s_f1))

s_f2 = {False}
add_f2 = s_f2.add
add_f2(0)
elem_f2 = next(iter(s_f2))

s_fl = {1.0}
add_fl = s_fl.add
add_fl(1)
elem_fl = next(iter(s_fl))

s_dec = {decimal.Decimal(1)}
add_dec = s_dec.add
add_dec(1)
s_dec.add(1)
elem_dec = next(iter(s_dec))

print(
    "set_bool_num_parity:",
    (len(s_t1), type(elem_t1).__name__, elem_t1),
    (len(s_t2), type(elem_t2).__name__, elem_t2),
    (len(s_f1), type(elem_f1).__name__, elem_f1),
    (len(s_f2), type(elem_f2).__name__, elem_f2),
    (len(s_fl), type(elem_fl).__name__, elem_fl),
    (len(s_dec), type(elem_dec).__name__, str(elem_dec)),
)

# Unhashable & arity errors.
print(
    "set_add_errors:",
    err_name(lambda: add_int([1])),
    err_name(lambda: s_int.add({})),
    err_name(lambda: add_int(1, 2)),
)

# 4b. list.append / list.pop (bound and polymorphic).
xs1 = []
xs2 = []
app1 = xs1.append
pop1 = xs1.pop
for i in range(10):
    app1(i)
    xs2.append(i)
popped = [pop1(), pop1()]
print("list_bound:", xs1, xs2[-3:], popped)


def call_bound_1(fn, val):
    return fn(val)


# Same call site with distinct bound list.append objects.
poly_a = []
poly_b = []
for i in range(4):
    call_bound_1(poly_a.append, i)
    call_bound_1(poly_b.append, i + 10)
print("list_bound_poly:", poly_a, poly_b)
empty_pop = [].pop
print("list_errors:", err_name(empty_pop), err_name(lambda: app1(1, 2)))

# 4c. deque append/appendleft/pop/popleft (unbounded + bounded maxlen + errors).
dq = collections.deque()
dq_ap = dq.append
dq_apl = dq.appendleft
dq_pop = dq.pop
dq_popl = dq.popleft
for i in range(6):
    dq_ap(i)
dq_apl(-1)
res_dq = (dq_popl(), dq_pop(), list(dq))
print("deque_bound:", res_dq)

evicted_log = []


class EvictTrack:
    def __init__(self, n):
        self.n = n

    def __del__(self):
        evicted_log.append(self.n)


bdq = collections.deque(maxlen=2)
bdq_ap = bdq.append
for i in range(5):
    bdq_ap(EvictTrack(i))
gc.collect()
print("deque_maxlen_evict:", [e.n for e in bdq], sorted(evicted_log))
del bdq_ap
del bdq
gc.collect()

empty_dq = collections.deque()
print(
    "deque_errors:",
    err_name(empty_dq.pop),
    err_name(empty_dq.popleft),
    err_name(lambda: empty_dq.pop()),
    err_name(lambda: empty_dq.popleft()),
    err_name(lambda: dq_ap()),
)

# 4d. dict.get (inline int, SSO/heap str, tuple-keyed dict, object-keyed dict, bool/1).
d_mix = {1: "one", "k": "short", "long_dict_key_value": "long", (1, 2): "tup"}
d_get = d_mix.get
print(
    "dict_get_mix:",
    d_get(1),
    d_get(True),
    d_get(1.0),
    d_get("k"),
    d_get("long_dict_key_value"),
    d_get((1, 2)),
    d_get("missing"),
    d_get("missing", "def"),
    d_mix.get(1),
    d_mix.get("missing", 42),
)

d_obj = {decimal.Decimal(1): "dec1"}
d_obj_get = d_obj.get
print("dict_get_obj:", d_obj_get(1), d_obj_get(2, "none"), d_obj.get(1))
print("dict_get_errors:", err_name(lambda: d_get([1])), err_name(lambda: d_get(1, 2, 3)))

# 4e. Bound __len__ across all 8 fast-lane container types.
len_fns = [
    [1, 2, 3].__len__,
    (1, 2).__len__,
    {"a": 1, "b": 2, "c": 3, "d": 4}.__len__,
    {1, 2}.__len__,
    "hello".__len__,
    b"abcd".__len__,
    range(10).__len__,
    collections.deque([1, 2, 3, 4, 5]).__len__,
]


def call_len_0(fn):
    return fn()


print("bound_lens:", [call_len_0(f) for f in len_fns])
print("bound_lens_direct:", [f() for f in len_fns])
print("bound_len_err:", err_name(lambda: len_fns[0](1)))
