# CPython 3.12.3 parity suite for PyRust v19 Wave 3 Unit F6 (#4233):
#   1. CallGlobalUnary(UNARY_BUILTIN_RANGE): 1-arg range(i) & constant range(1),
#      2/3-arg range untouched, bool/BigInt/boxed-i64/__index__/TypeError,
#      shadowed global & builtins.range, UnboundLocalError, sys.settrace /
#      sys.setprofile / sys.monitoring, dis.dis CALL_GLOBAL_UNARY (range).
#   2. CallReg CR1a audit parity: global 1-arg f1(i)/floop(i)/fbig(i)/g16(i)
#      alongside preserved CallReg targets (bm_call0, bound_call, issub_local,
#      set_add_local, type_call_local, ve_ctor_local, PP(i, i), fva/fvk,
#      @dataclass constructors).
#   3. pyrust-core fast empty-dict (**kwargs) POOL_DICT reuse & GC tracking.
#   4. Immediate SmallTuple2 & Range drop bypass (primitive, SSO str, and heap
#      finalizer __del__ preservation).
#   5. Pure-inline-int PySet::fill_primitive_prefix fast loop (int/bool/str/
#      None/float/Decimal/BigInt/complex/custom __hash__/__eq__/list mutation/
#      unhashable TypeError).

import builtins
import dataclasses
import decimal
import dis
import gc
import io
import sys


# ── 1. CallGlobalUnary(UNARY_BUILTIN_RANGE) ──────────────────────────────────


def make_ranges(stops):
    out = []
    for s in stops:
        out.append(range(s))
    return out


def floop(x):
    acc = x
    for _ in range(1):
        acc += 1
    return acc


class LoopCls:
    def mloop(self, x):
        acc = x
        for _ in range(1):
            acc += 1
        return acc


assert make_ranges([0, -5, 1, 5, 10]) == [
    range(0),
    range(-5),
    range(1),
    range(5),
    range(10),
]
assert [len(r) for r in make_ranges([0, -5, 1, 5, 1 << 40])] == [0, 0, 1, 5, 1 << 40]
assert [floop(i) for i in range(5)] == [1, 2, 3, 4, 5]
_lc = LoopCls()
assert [_lc.mloop(i) for i in range(5)] == [1, 2, 3, 4, 5]

# 2-arg and 3-arg range must keep exact semantics.
assert list(range(2, 6)) == [2, 3, 4, 5]
assert list(range(10, 0, -3)) == [10, 7, 4, 1]


# Fallback types: bool, BigInt, boxed 64-bit int, __index__, TypeError.
class GoodIndex:
    def __init__(self, n):
        self.n = n

    def __index__(self):
        return self.n


class BadIndex:
    def __index__(self):
        raise RuntimeError("boom-index")


def one_range(x):
    return range(x)


assert one_range(True) == range(1) and list(one_range(True)) == [0]
assert one_range(False) == range(0) and list(one_range(False)) == []
big = 10**30
r_big = one_range(big)
assert r_big.start == 0 and r_big.stop == big and r_big.step == 1 and r_big[big - 1] == big - 1
try:
    len(r_big)
    assert False, "expected OverflowError for len(range(10**30))"
except OverflowError:
    pass
boxed = 1 << 50
r_boxed = one_range(boxed)
assert r_boxed.start == 0 and r_boxed.stop == boxed and len(r_boxed) == boxed
assert list(one_range(GoodIndex(4))) == [0, 1, 2, 3]

try:
    one_range(BadIndex())
    assert False, "expected RuntimeError"
except RuntimeError as exc:
    assert str(exc) == "boom-index"

for bad_arg in ("bad", 1.5, None, [1]):
    try:
        one_range(bad_arg)
        assert False, f"expected TypeError for {bad_arg!r}"
    except TypeError:
        pass


# Shadowed global `range` (both variable arg and constant arg `range(1)`).
_range_shadow_log = []


def _test_range_global_shadow():
    global range
    try:
        def fake_range(stop):
            _range_shadow_log.append(stop)
            return [99, stop]

        range = fake_range
        assert one_range(7) == [99, 7]
        assert floop(10) == 12  # iterates over [99, 1] -> 2 iterations
        assert _range_shadow_log == [7, 1]
    finally:
        del range


_test_range_global_shadow()
assert list(one_range(3)) == [0, 1, 2]
assert floop(10) == 11


# Shadowed builtins.range (restored cleanly).
_bi_log = []


def _test_range_builtins_shadow():
    orig = builtins.range
    try:
        def custom_bi_range(stop):
            _bi_log.append(stop)
            return orig(stop + 1)

        builtins.range = custom_bi_range
        assert list(one_range(2)) == [0, 1, 2]
        assert _bi_log == [2]
    finally:
        builtins.range = orig


_test_range_builtins_shadow()
assert list(one_range(2)) == [0, 1]


# UnboundLocalError on arg to range(x).
def _range_unbound(flag):
    if flag:
        val = 3
    return range(val)


try:
    _range_unbound(False)
    assert False, "expected UnboundLocalError"
except UnboundLocalError as exc:
    assert "val" in str(exc)


# NameError when `range` is missing from globals & shadowed builtins.
_ns = {"__builtins__": {}}
exec("def f():\n    return range(1)\n", _ns)
try:
    _ns["f"]()
    assert False, "expected NameError"
except NameError as exc:
    assert "range" in str(exc)


# sys.setprofile / sys.settrace / sys.monitoring observability on range(x).
_prof_events = []


def _profiler(frame, event, arg):
    if frame.f_code.co_name == "one_range" and event in ("call", "return"):
        _prof_events.append(event)


sys.setprofile(_profiler)
try:
    assert list(one_range(3)) == [0, 1, 2]
finally:
    sys.setprofile(None)
assert _prof_events == ["call", "return"]

_trace_lines = []


def _tracer(frame, event, arg):
    if frame.f_code.co_name == "one_range" and event == "line":
        _trace_lines.append(event)
    return _tracer


sys.settrace(_tracer)
try:
    assert list(one_range(2)) == [0, 1]
finally:
    sys.settrace(None)
assert len(_trace_lines) >= 1

_mon_calls = []
_tool_id = 4
sys.monitoring.use_tool_id(_tool_id, "v19_f6_test")
try:
    def _on_py_start(code, offset):
        if code.co_name == "one_range":
            _mon_calls.append(code.co_name)

    sys.monitoring.register_callback(
        _tool_id, sys.monitoring.events.PY_START, _on_py_start
    )
    sys.monitoring.set_events(_tool_id, sys.monitoring.events.PY_START)
    assert list(one_range(4)) == [0, 1, 2, 3]
finally:
    sys.monitoring.set_events(_tool_id, 0)
    sys.monitoring.free_tool_id(_tool_id)
assert _mon_calls == ["one_range"]


# dis.dis & dis.get_instructions: verify clean disassembly and CALL_GLOBAL_UNARY (range) on PyRust.
def _abs_probe(x):
    return abs(x)


_buf = io.StringIO()
dis.dis(one_range, file=_buf)
dis.dis(floop, file=_buf)
assert len(_buf.getvalue()) > 0
_abs_ops = [ins.opname for ins in dis.get_instructions(_abs_probe)]
if "CALL_GLOBAL_UNARY" in _abs_ops:
    _r1_insns = list(dis.get_instructions(one_range))
    _fl_insns = list(dis.get_instructions(floop))
    assert any(
        ins.opname == "CALL_GLOBAL_UNARY"
        and ins.argval == "range"
        and "range(" in ins.argrepr
        for ins in _r1_insns
    ), f"expected CALL_GLOBAL_UNARY (range) in one_range: {_r1_insns}"
    assert any(
        ins.opname == "CALL_GLOBAL_UNARY"
        and ins.argval == "range"
        and "range(" in ins.argrepr
        for ins in _fl_insns
    ), f"expected CALL_GLOBAL_UNARY (range) in floop: {_fl_insns}"


# ── 2. CallReg CR1a Audit Parity ─────────────────────────────────────────────


def f1(x):
    return x + 1


def fbig(x):
    a = x + 1
    b = a + 1
    c = b + 1
    d = c + 1
    e = d + 1
    f = e + 1
    g = f + 1
    h = g + 1
    return h


def g16(x):
    v0 = x
    v1 = v0 + 1
    v2 = v1 + 1
    v3 = v2 + 1
    v4 = v3 + 1
    v5 = v4 + 1
    v6 = v5 + 1
    v7 = v6 + 1
    return v7


class PP:
    def __init__(self, x, y):
        self.x = x
        self.y = y


@dataclasses.dataclass
class DCDefault:
    x: int
    y: int = 10


@dataclasses.dataclass(frozen=True)
class DCFrozen:
    x: int
    y: int


@dataclasses.dataclass(slots=True)
class DCSlots:
    x: int
    y: int


def fva(*a):
    return a


def fvk(*a, **k):
    return a, k


def _run_call_shapes(n):
    acc = 0
    for i in range(n):
        acc += f1(i) + floop(i) + fbig(i) + g16(i)
        p = PP(i, i)
        d1 = DCDefault(i)
        d2 = DCFrozen(i, i)
        d3 = DCSlots(i, i)
        acc += p.x + d1.y + d2.y + d3.x
        t = fva(i, i)
        t2, kw = fvk(i, i)
        acc += t[0] + t2[1] + len(kw)
    return acc


assert _run_call_shapes(20) == sum(
    (i + 1) + (i + 1) + (i + 8) + (i + 7) + i + 10 + i + i + i + i
    for i in range(20)
)


# ── 3. Fast Empty-Dict (**kwargs) POOL_DICT Reuse & GC Tracking ──────────────


def _test_empty_kwargs_dict():
    for i in range(200):
        args, kw = fvk(i, i)
        assert args == (i, i)
        assert kw == {}
        assert not gc.is_tracked(kw)

    # Recycled empty kwargs dict transitions cleanly to Unicode -> General -> GC-tracked.
    _, kw1 = fvk(1, 2)
    assert not gc.is_tracked(kw1)
    kw1["alpha"] = 10
    kw1[2] = "beta"
    assert list(kw1.items()) == [("alpha", 10), (2, "beta")]
    assert not gc.is_tracked(kw1)
    kw1["self"] = kw1
    assert gc.is_tracked(kw1)
    kw1.clear()


_test_empty_kwargs_dict()


# ── 4. Immediate SmallTuple2 & Range Drop Bypass ─────────────────────────────

_del_events = []


class TrackedDrop:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        _del_events.append(self.tag)


def _test_smalltuple2_and_range_drop():
    # Primitive & inline SSO string SmallTuple2 + Range churn.
    for i in range(300):
        r = range(i)
        t_int = fva(i, i + 1)
        t_str = fva("ab", "cd")
        assert len(r) == i and t_int == (i, i + 1) and t_str == ("ab", "cd")

    # Heap element inside SmallTuple2 MUST still invoke __del__ on drop.
    t_left = fva(TrackedDrop("L"), 1)
    del t_left
    t_right = fva(2, TrackedDrop("R"))
    del t_right
    t_both = fva(TrackedDrop("B1"), TrackedDrop("B2"))
    del t_both
    gc.collect()
    assert sorted(_del_events) == ["B1", "B2", "L", "R"], _del_events


_test_smalltuple2_and_range_drop()


# ── 5. Pure-Inline-Int PySet::fill_primitive_prefix Fast Loop ────────────────


def _test_set_int_prefix():
    # Pure inline-int list & tuple (unique and duplicate).
    xs = list(range(1000))
    s_list = set(xs)
    assert len(s_list) == 1000 and 0 in s_list and 999 in s_list and -1 not in s_list

    s_dup = set([5, -3, 0, 5, -3, 1 << 40, 1 << 40, 42])
    assert s_dup == {-3, 0, 5, 42, 1 << 40}

    s_tup = set((10, 20, 10, 30))
    assert s_tup == {10, 20, 30}

    # int/bool collision preservation: first key wins.
    s_ib = set([1, True, 0, False, 2])
    assert len(s_ib) == 3
    by_val = {int(v): type(v) for v in s_ib}
    assert by_val == {0: int, 1: int, 2: int}

    s_bi = set([True, 1, False, 0])
    assert len(s_bi) == 2
    by_val_bi = {int(v): type(v) for v in s_bi}
    assert by_val_bi == {0: bool, 1: bool}

    # Mixed int prefix -> str / None / float / Decimal / BigInt / boxed i64 / complex.
    s_mix1 = set([1, 2, "hello", None, 3, "hello"])
    assert s_mix1 == {1, 2, 3, "hello", None}

    s_num = set([1, 2, 1.0, 2.5, decimal.Decimal("1"), 1 + 0j, 10**30, 1 << 50])
    assert len(s_num) == 5
    assert 1 in s_num and 2 in s_num and 2.5 in s_num and (10**30) in s_num and (1 << 50) in s_num
    assert type(next(v for v in s_num if v == 1)) is int

    # Custom __hash__ / __eq__ after an inline-int prefix, including list mutation!
    src = [1, 2, 3]
    mutated = []

    class MutatingKey:
        def __hash__(self):
            if not mutated:
                mutated.append(True)
                src.append(99)
            return hash(2)

        def __eq__(self, other):
            return other == 2

    src.append(MutatingKey())
    s_mut = set(src)
    assert mutated == [True]
    assert s_mut == {1, 2, 3, 99}

    # Unhashable element after inline-int prefix raises TypeError.
    try:
        set([1, 2, 3, [4]])
        assert False, "expected TypeError"
    except TypeError:
        pass


_test_set_int_prefix()
print("v19_f6_range_fusion_and_core_polish: ALL PASS")
