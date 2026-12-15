"""CPython 3.12.3 parity tests for PyRust v15 Unit B6 (#4149):
lazy UserFunctionAnnotations, inline/pooled UserFunctionDefaults,
and TRAMPOLINE_VARKW_FLAG positional fast lane."""

import copy
import gc
import inspect
import sys
import types
import weakref


def section(name):
    print(f"=== {name} ===")


# 1. Lazy UserFunctionAnnotations: identity, mutation, reassignment, deletion
section("annotations_basic")


def make_ann(tag):
    def fn(a: int, b: str) -> tuple:
        return (tag, a, b)

    return fn


f1 = make_ann(1)
f2 = make_ann(2)
a1 = f1.__annotations__
print("identity:", a1 is f1.__annotations__, a1 == {"a": int, "b": str, "return": tuple})
print("key_order:", list(a1.keys()))
print("sibling_distinct:", f1.__annotations__ is not f2.__annotations__)

# In-place mutation isolation
f1.__annotations__["extra"] = 42
f1.__annotations__["a"] = float
print("mutated_f1:", f1.__annotations__)
print("untouched_f2:", f2.__annotations__)

# Reassignment to dict, {}, None, and invalid types
custom = {"k": 123}
f1.__annotations__ = custom
print("reassigned_is:", f1.__annotations__ is custom, f1.__annotations__)

f1.__annotations__ = {}
empty_assigned = f1.__annotations__
print("assigned_empty:", empty_assigned == {}, empty_assigned is f1.__annotations__)

f1.__annotations__ = None
after_none = f1.__annotations__
print(
    "assigned_none:",
    after_none == {},
    after_none is not empty_assigned,
    after_none is f1.__annotations__,
)

# Deletion resets to a fresh empty dict (lazily materialized on next read)
before_del = f2.__annotations__
del f2.__annotations__
after_del = f2.__annotations__
print(
    "after_del:",
    after_del == {},
    after_del is not before_del,
    after_del is f2.__annotations__,
)

# Reassigning / deleting BEFORE ever reading pending annotations
f3 = make_ann(3)
f3.__annotations__ = {"replaced": True}
print("replace_pending:", f3.__annotations__)

f4 = make_ann(4)
del f4.__annotations__
print("del_pending:", f4.__annotations__)

f5 = make_ann(5)
f5.__annotations__ = None
print("none_pending:", f5.__annotations__)

for bad in (42, [1, 2], "nope"):
    try:
        f5.__annotations__ = bad
        print("bad_unexpected_ok:", bad)
    except TypeError as exc:
        print("bad_typeerror:", type(exc).__name__)


# 2. Unannotated functions, staticmethod/classmethod, >4 annotations spill
section("annotations_shapes_and_descriptors")


def unann(x):
    return x


refs_unann_before = gc.get_referents(unann)
print(
    "unann_no_empty_dict_before:",
    any(isinstance(r, dict) and len(r) == 0 for r in refs_unann_before),
)
u_ann = unann.__annotations__
print("unann_val:", u_ann, u_ann is unann.__annotations__)
refs_unann_after = gc.get_referents(unann)
print("unann_dict_after:", any(r is u_ann for r in refs_unann_after))


def many_ann_loop():
    out = []
    for i in range(24):
        def g(a: i, b: i + 1, c: i + 2, d: i + 3, e: i + 4) -> i + 5:
            return a

        if i in (0, 7, 23):
            out.append((i, list(g.__annotations__.items())))
    return out


print("many_ann_spill:", many_ann_loop())


def wrapped_target(x: int) -> str:
    return str(x)


sm = staticmethod(wrapped_target)
cm = classmethod(wrapped_target)
print(
    "descriptors_share_annots:",
    sm.__annotations__ is wrapped_target.__annotations__,
    cm.__annotations__ is wrapped_target.__annotations__,
    sm.__annotations__ == {"x": int, "return": str},
)


# 3. Dynamic evaluation order (even when __annotations__ is never read) & future annotations
section("annotations_eval_order_and_future")

eval_log = []


def rec_ann(label, val):
    eval_log.append(label)
    return val


def make_side_effect_ann(read_it):
    def h(
        a: rec_ann("a", 1),
        b: rec_ann("b", 2),
        *args: rec_ann("args", 3),
        k: rec_ann("k", 4) = 0,
        **kw: rec_ann("kw", 5),
    ) -> rec_ann("ret", 6):
        return a

    return h.__annotations__ if read_it else None


_ = make_side_effect_ann(False)
print("eval_order_unread:", eval_log)
eval_log.clear()
res_read = make_side_effect_ann(True)
print("eval_order_read:", eval_log, list(res_read.items()))

ns_future = {}
exec(
    "from __future__ import annotations\n"
    "def fut(x: NotDefinedYet, y: list[int] = []) -> CustomRet:\n"
    "    return x\n",
    ns_future,
)
print("future_annots:", list(ns_future["fut"].__annotations__.items()))


# 4. GC referents, cyclic annotation collection, and finalizer re-entrancy
section("annotations_gc_and_finalizer")


def ann_for_gc(x: int, y: str) -> bytes:
    return b""


d_gc = ann_for_gc.__annotations__
print("gc_referents_has_dict:", any(r is d_gc for r in gc.get_referents(ann_for_gc)))


def make_cyclic_ann(materialize):
    class Node:
        pass

    def cyc(x: Node) -> Node:
        return x

    Node.fn = cyc
    if materialize:
        _ = cyc.__annotations__
    return weakref.ref(Node), weakref.ref(cyc)


wr_n1, wr_f1 = make_cyclic_ann(False)
wr_n2, wr_f2 = make_cyclic_ann(True)
gc.collect()
print(
    "cyclic_ann_collected:",
    wr_n1() is None,
    wr_f1() is None,
    wr_n2() is None,
    wr_f2() is None,
)

fin_hits = []


class ReentrantAnnFinalizer:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        # Create and drop another pending-annotated function during drop of a
        # pending-annotated function to stress TLS pool re-entrancy.
        def nested(x: int, y: str) -> int:
            return x

        fin_hits.append((self.tag, nested(1, "a")))


def trigger_reentrant_ann_drop():
    obj = ReentrantAnnFinalizer("ok")

    def holder(a: obj, b: int) -> str:
        return ""

    return None


trigger_reentrant_ann_drop()
gc.collect()
print("reentrant_ann_finalizer:", fin_hits)


# 5. Inline / pooled UserFunctionDefaults (0..6 defaults), overrides, inspect, copy, FunctionType
section("defaults_inline_pooled_and_spill")


def make_default_fns(seed):
    def d0(a):
        return a

    def d1(a, b=seed + 1):
        return (a, b)

    def d2(a, b=seed + 1, c=seed + 2):
        return (a, b, c)

    def d3(a, b=seed + 1, c=seed + 2, d=seed + 3):
        return (a, b, c, d)

    def d4(a, b=seed + 1, c=seed + 2, d=seed + 3, e=seed + 4):
        return (a, b, c, d, e)

    def d5(a, b=seed + 1, c=seed + 2, d=seed + 3, e=seed + 4, f=seed + 5):
        return (a, b, c, d, e, f)

    def dmix(a, b=seed + 1, *args, k1=seed + 10, k2=seed + 20, **kw):
        return (a, b, args, k1, k2, kw)

    return (d0, d1, d2, d3, d4, d5, dmix)


# Exercise loop creation/dropping across pool capacity (>16)
for i in range(25):
    fns = make_default_fns(i)

fns_a = make_default_fns(10)
fns_b = make_default_fns(100)
print("d0..d5_a:", [fn(0) for fn in fns_a[:6]])
print("d0..d5_b:", [fn(0) for fn in fns_b[:6]])
print("defaults_a:", [fn.__defaults__ for fn in fns_a[:6]])
print("dmix:", fns_a[6](1), fns_a[6].__defaults__, fns_a[6].__kwdefaults__)

# Override and delete __defaults__ / __kwdefaults__ with sibling isolation
fns_a[2].__defaults__ = (999,)
print("override_d2_a:", fns_a[2](1, 2), fns_a[2].__defaults__)
try:
    fns_a[2](1)
    print("override_d2_a_unexpected_ok")
except TypeError:
    print("override_d2_a_missing_b: TypeError")
print("sibling_d2_b_intact:", fns_b[2](1), fns_b[2].__defaults__)

fns_a[4].__defaults__ = None
print("cleared_d4_a:", fns_a[4].__defaults__)
try:
    fns_a[4](1)
except TypeError:
    print("cleared_d4_a_call: TypeError")
print("sibling_d4_b_intact:", fns_b[4](1))

fns_a[6].__kwdefaults__ = {"k1": 777, "k2": 888}
print("override_kwdefaults:", fns_a[6](1), fns_b[6](1))
del fns_a[6].__kwdefaults__
print("del_kwdefaults:", fns_a[6].__kwdefaults__, fns_b[6].__kwdefaults__)

# inspect.signature and copy.copy / copy.deepcopy
print("sig_d4:", str(inspect.signature(fns_b[4])))
print("sig_dmix:", str(inspect.signature(fns_b[6])))
print("copy_d4:", copy.copy(fns_b[4]) is fns_b[4], copy.deepcopy(fns_b[4]) is fns_b[4])


def annotated_with_defaults(a: int, b: str = "hi", c: float = 1.5) -> tuple:
    return (a, b, c)


print("sig_ann_def:", str(inspect.signature(annotated_with_defaults)))

# types.FunctionType strips compile-time defaults cleanly
rebuilt = types.FunctionType(fns_b[4].__code__, globals())
print("functype_defaults:", rebuilt.__defaults__, rebuilt.__kwdefaults__, rebuilt.__annotations__)
print("functype_call:", rebuilt(1, 2, 3, 4, 5))

# Cyclic default GC collection across inline (1, 2), pooled (3, 4), and spilled (5)
def make_default_cycle(n):
    box = []
    if n == 1:
        def fn(a=box):
            return a
    elif n == 2:
        def fn(a=1, b=box):
            return b
    elif n == 3:
        def fn(a=1, b=2, c=box):
            return c
    elif n == 4:
        def fn(a=1, b=2, c=3, d=box):
            return d
    else:
        def fn(a=1, b=2, c=3, d=4, e=box):
            return e
    box.append(fn)
    return weakref.ref(fn)


def_cycle_refs = [make_default_cycle(n) for n in (1, 2, 3, 4, 5)]
gc.collect()
print("default_cycles_collected:", [r() is None for r in def_cycle_refs])


# 6. TRAMPOLINE_VARKW_FLAG positional fast lane (*args, **kwargs and **kwargs-only)
section("trampoline_varkw_fast_lane")


def fvk(*a, **k):
    return (a, k)


def fvk2(x, y=10, *a, **k):
    return (x, y, a, k)


def fkw(x, y=10, **k):
    return (x, y, k)


def fkw0(**k):
    return k


print("fvk_0..5:", [fvk(*range(n)) for n in range(6)])
print(
    "fvk_direct:",
    fvk(),
    fvk(1),
    fvk(1, 2),
    fvk(1, 2, 3),
    fvk(1, 2, 3, 4),
    fvk(1, 2, 3, 4, 5),
)
print(
    "fvk2_direct:",
    fvk2(1),
    fvk2(1, 2),
    fvk2(1, 2, 3),
    fvk2(1, 2, 3, 4),
    fvk2(1, 2, 3, 4, 5),
)
print("fkw_direct:", fkw(1), fkw(1, 2), fkw0())

# Tuple identity and distinct fresh kwargs dict isolation
a0_1, k0_1 = fvk()
a0_2, k0_2 = fvk()
print("empty_tuple_singleton:", a0_1 is a0_2, k0_1 is not k0_2)
k0_1["leaked"] = True
a0_3, k0_3 = fvk()
print("kwargs_no_leak:", k0_3 == {}, k0_3 is not k0_1)

a1_1, k1_1 = fvk(10)
a1_2, k1_2 = fvk(10)
a2_1, k2_1 = fvk(10, 20)
a2_2, k2_2 = fvk(10, 20)
a4_1, k4_1 = fvk(1, 2, 3, 4)
a4_2, k4_2 = fvk(1, 2, 3, 4)
print(
    "nonempty_tuple_distinct:",
    a1_1 is not a1_2,
    a2_1 is not a2_2,
    a4_1 is not a4_2,
    k1_1 is not k1_2,
    k4_1 is not k4_2,
)

# Bound methods with *args, **kwargs and **kwargs-only
class Box:
    def __init__(self, v):
        self.v = v

    def m_vk(self, *a, **k):
        return (self.v, a, k)

    def m_vk_no_fixed(*a, **k):
        return (len(a), a[0].v, a[1:], k)

    def m_vk_def(self, x=7, *a, **k):
        return (self.v, x, a, k)

    def m_kw(self, x=7, **k):
        return (self.v, x, k)


b = Box(42)
print("bound_m_vk:", b.m_vk(), b.m_vk(1), b.m_vk(1, 2, 3))
print("bound_m_vk_nofixed:", b.m_vk_no_fixed(), b.m_vk_no_fixed(1), b.m_vk_no_fixed(1, 2, 3))
print("bound_m_vk_def:", b.m_vk_def(), b.m_vk_def(8), b.m_vk_def(8, 9, 10))
print("bound_m_kw:", b.m_kw(), b.m_kw(9))

# Keyword calls fall back cleanly
print("kw_calls:", fvk(1, 2, z=3), fvk2(1, z=9), fkw(1, y=20, extra=30), b.m_vk(1, p=2))

# Overridden __defaults__ on TRAMPOLINE_VARKW_FLAG callee
def fvk_ov(x, y=10, *a, **k):
    return (x, y, a, k)


fvk_ov.__defaults__ = (99,)
print("fvk_ov_omitted:", fvk_ov(1))
print("fvk_ov_supplied:", fvk_ov(1, 2, 3, 4))

# Error cases (missing required arg, too many positionals for **kwargs-only)
for label, call in [
    ("fvk2_missing", lambda: fvk2()),
    ("fkw_missing", lambda: fkw()),
    ("fkw_too_many", lambda: fkw(1, 2, 3)),
    ("fkw0_too_many", lambda: fkw0(1)),
]:
    try:
        call()
        print("err_unexpected_ok:", label)
    except TypeError:
        print("err_typeerror:", label)

# RecursionError inside TRAMPOLINE_VARKW_FLAG callee
def rec_vk(n, *a, **k):
    return rec_vk(n + 1, *a)


def rec_vk_pos(n, *a, **k):
    return rec_vk_pos(n + 1, 1, 2)


for label, fn in [("rec_vk", rec_vk), ("rec_vk_pos", rec_vk_pos)]:
    try:
        fn(0)
        print("rec_unexpected_ok:", label)
    except RecursionError:
        print("rec_ok:", label)

# sys.settrace and sys.setprofile observe calls to TRAMPOLINE_VARKW_FLAG callees
trace_events = []


def tracer(frame, event, arg):
    if event in ("call", "return") and frame.f_code.co_name in ("fvk", "fvk2", "fkw"):
        trace_events.append((event, frame.f_code.co_name))
    return tracer


sys.settrace(tracer)
try:
    _ = fvk(1, 2)
    _ = fvk2(1)
    _ = fkw(1)
finally:
    sys.settrace(None)
print("trace_events:", trace_events)

prof_events = []


def profiler(frame, event, arg):
    if event in ("call", "return") and frame.f_code.co_name in ("fvk", "fvk2", "fkw"):
        prof_events.append((event, frame.f_code.co_name))


sys.setprofile(profiler)
try:
    _ = fvk(1, 2)
    _ = fvk2(1)
    _ = fkw(1)
finally:
    sys.setprofile(None)
print("prof_events:", prof_events)
