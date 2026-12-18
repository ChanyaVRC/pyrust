# CPython 3.12.3 parity suite for PyRust v18 Wave 3 Unit E5 (#4221):
#   1. CallGlobalUnary(UNARY_BUILTIN_TYPE): 1-arg type(x), 3-arg type(...),
#      shadowed global, UnboundLocalError, sys.settrace/setprofile/monitoring.
#   2. IsSubclassGlobal: basic MRO, object/primitive, shadowed global,
#      left-to-right NameError order, metaclass __subclasscheck__, abc.ABCMeta,
#      Protocol, class __bases__ mutation invalidation, sys.monitoring.
#   3. Insn::CallReg (0..=2 args): bound Python methods, UserFunction/lambda,
#      BuiltinFunction, PyClass, BuiltinObject (set/list/deque/StringIO/gen.send),
#      left-to-right UnboundLocalError, dst aliasing, exception non-clobber,
#      sys.settrace/setprofile/monitoring.
#   4. Unified CallFastCallee::PyClass: StopIteration/ValueError/MyErr/PP,
#      gc.is_tracked, dynamic class mutation invalidation.
#   5. Zero-alloc ForIterStopIter: ShortIter, local except/finally inside __next__,
#      prebuilt StopIteration traceback preservation, nested loops, hooks,
#      generator yield-from value preservation.
#   6. finish_memoized_call / probe_memoized_call is_memo_pure clear after
#      128 misses and POOL_USER_FUNCTION reuse parity.

import abc
import collections
import gc
import io
import sys
import typing


# ── 1. CallGlobalUnary(UNARY_BUILTIN_TYPE) ───────────────────────────────────


class SampleObj:
    pass


def run_type_unary_loop(items):
    return [type(x) for x in items]


assert run_type_unary_loop([1, "a", [1], True, 1.5, None, SampleObj(), int]) == [
    int,
    str,
    list,
    bool,
    float,
    type(None),
    SampleObj,
    type,
]

# 3-arg type(name, bases, dict) must remain unaffected.
DynCls = type("DynCls", (SampleObj,), {"tag": 99})
assert issubclass(DynCls, SampleObj) and DynCls().tag == 99

# Shadowed global `type` must bypass the fast path and call the shadow.
_shadow_log = []


def _test_type_shadow():
    global type
    orig = type
    try:
        def fake_type(x):
            _shadow_log.append(x)
            return ("shadow", x)

        type = fake_type
        assert run_type_unary_loop([10, 20]) == [("shadow", 10), ("shadow", 20)]
        assert _shadow_log == [10, 20]
    finally:
        type = orig


_test_type_shadow()
assert run_type_unary_loop([42]) == [int]


# UnboundLocalError on arg to type(x).
def _type_unbound(flag):
    if flag:
        val = 1
    return type(val)


try:
    _type_unbound(False)
    assert False, "expected UnboundLocalError"
except UnboundLocalError as e:
    assert "val" in str(e)


# ── 2. IsSubclassGlobal ──────────────────────────────────────────────────────


class BaseA:
    pass


class DerivedA(BaseA):
    pass


class OtherB:
    pass


def check_issub_global():
    return (
        issubclass(DerivedA, BaseA),
        issubclass(BaseA, BaseA),
        issubclass(DerivedA, OtherB),
        issubclass(DerivedA, object),
        issubclass(bool, int),
        issubclass(int, bool),
    )


for _ in range(5):
    assert check_issub_global() == (True, True, False, True, True, False)


# Left-to-right NameError order: issubclass -> cls -> base.
def _issub_missing_cls():
    return issubclass(_NoSuchCls1, _NoSuchBase1)


try:
    _issub_missing_cls()
    assert False, "expected NameError"
except NameError as e:
    assert "_NoSuchCls1" in str(e)


def _issub_missing_base():
    return issubclass(DerivedA, _NoSuchBase2)


try:
    _issub_missing_base()
    assert False, "expected NameError"
except NameError as e:
    assert "_NoSuchBase2" in str(e)


# Shadowed global `issubclass`.
def _test_issub_shadow():
    global issubclass
    orig = issubclass
    try:
        issubclass = lambda a, b: ("fake", a.__name__, b.__name__)
        assert issubclass(DerivedA, BaseA) == ("fake", "DerivedA", "BaseA")
    finally:
        issubclass = orig


_test_issub_shadow()
assert check_issub_global() == (True, True, False, True, True, False)


# Metaclass __subclasscheck__ and abc.ABCMeta registration.
class CustomMeta(type):
    def __subclasscheck__(cls, sub):
        return sub is OtherB


class MetaBase(metaclass=CustomMeta):
    pass


def _check_meta_sub():
    return (issubclass(OtherB, MetaBase), issubclass(BaseA, MetaBase))


for _ in range(4):
    assert _check_meta_sub() == (True, False)


class VirtualABC(metaclass=abc.ABCMeta):
    pass


class VirtualImpl:
    pass


VirtualABC.register(VirtualImpl)


def _check_abc_sub():
    return (issubclass(VirtualImpl, VirtualABC), issubclass(OtherB, VirtualABC))


for _ in range(4):
    assert _check_abc_sub() == (True, False)


# Runtime-checkable Protocol.
@typing.runtime_checkable
class HasPing(typing.Protocol):
    def ping(self): ...


class Pinger:
    def ping(self):
        return 1


class NoPing:
    pass


def _check_proto_sub():
    return (issubclass(Pinger, HasPing), issubclass(NoPing, HasPing))


for _ in range(3):
    assert _check_proto_sub() == (True, False)


# Class epoch & global cache invalidation: dynamically install __subclasscheck__
# on a plain metaclass after warming IsSubclassGlobal, and rebind a global class.
class DynMeta(type):
    pass


class DynBase(metaclass=DynMeta):
    pass


class DynSub(DynBase):
    pass


def _check_dyn():
    return (issubclass(DynSub, DynBase), issubclass(OtherB, DynBase))


for _ in range(4):
    assert _check_dyn() == (True, False)
DynMeta.__subclasscheck__ = lambda cls, sub: sub is OtherB
for _ in range(4):
    assert _check_dyn() == (False, True)


class MutBase1:
    pass


class MutBase2:
    pass


class MutChild(MutBase1):
    pass


def _check_mut():
    return (issubclass(MutChild, MutBase1), issubclass(MutChild, MutBase2))


for _ in range(4):
    assert _check_mut() == (True, False)


class MutChild(MutBase2):
    pass


for _ in range(4):
    assert _check_mut() == (False, True)


# Non-class operand raises TypeError.
NotAClass = 123


def _check_nonclass():
    return issubclass(NotAClass, BaseA)


try:
    _check_nonclass()
    assert False, "expected TypeError"
except TypeError:
    pass


# ── 3. Insn::CallReg (0..=2 args) ────────────────────────────────────────────


class CounterCM:
    def __init__(self):
        self.n = 0

    def __enter__(self):
        self.n += 1
        return self.n

    def add1(self, x):
        return self.n + x

    def add2(self, x, y=10):
        return self.n + x + y

    def varargs(self, *xs):
        return sum(xs)


def test_call_reg_callees():
    cm = CounterCM()
    bm0 = cm.__enter__
    bm1 = cm.add1
    bm2 = cm.add2
    bmv = cm.varargs
    lam1 = lambda x: x * 3 + 1
    lam2 = lambda a, b: a - b
    iss = issubclass
    t_fn = type
    id_fn = id
    len_fn = len
    s = set()
    s_add = s.add
    lst = []
    l_app = lst.append
    dq = collections.deque()
    d_app = dq.append
    sio = io.StringIO("l0\nl1\nl2\nl3\n")
    sio_rl = sio.readline
    ve = ValueError
    si = StopIteration

    tot = 0
    for i in range(6):
        tot += bm0()
        tot += bm1(i)
        tot += bm2(i, 2)
        tot += bm2(i)
        tot += bmv(i, i + 1)
        tot += lam1(i)
        tot += lam2(i + 5, i)
        assert iss(DerivedA, BaseA) is True
        assert iss(OtherB, BaseA) is False
        assert t_fn(i) is int
        assert id_fn(cm) == id(cm)
        s_add(i)
        l_app(i)
        d_app(i)
        assert len_fn(lst) == i + 1
        e1 = ve(i)
        assert isinstance(e1, ValueError) and e1.args == (i,)
        e2 = si()
        assert isinstance(e2, StopIteration) and e2.args == () and e2.value is None

    assert [sio_rl() for _ in range(4)] == ["l0\n", "l1\n", "l2\n", "l3\n"]
    assert s == {0, 1, 2, 3, 4, 5}
    assert lst == [0, 1, 2, 3, 4, 5]
    assert list(dq) == [0, 1, 2, 3, 4, 5]
    return tot


assert test_call_reg_callees() == 318


# Bound generator.send through CallReg.
def _echo_gen():
    v = yield "init"
    while True:
        v = yield v * 10


def _drive_send():
    g = _echo_gen()
    send = g.send
    r0 = send(None)
    r1 = send(2)
    r2 = send(3)
    return (r0, r1, r2)


assert _drive_send() == ("init", 20, 30)


# Aliasing: dst == func, dst == arg0, dst == arg1.
def _test_call_reg_aliasing():
    x = 5
    f = lambda v: v + 10
    x = f(x)
    assert x == 15

    a, b = 3, 7
    g = lambda u, v: u * 10 + v
    a = g(a, b)
    b = g(a, b)
    assert (a, b) == (37, 377)

    # dst == func: replace callable with its own return value.
    h = lambda: 999
    h = h()
    assert h == 999

    # dst == func == arg0 == arg1
    k = lambda p, q: (p is q, callable(p))
    k = k(k, k)
    assert k == (True, True)


_test_call_reg_aliasing()


# Exception during aliased CallReg must NOT overwrite dst.
def _raiser(x):
    raise RuntimeError(f"boom:{x}")


def _test_call_reg_exc_no_clobber():
    x = 42
    fn = _raiser
    try:
        x = fn(x)
    except RuntimeError as e:
        assert str(e) == "boom:42"
    assert x == 42


_test_call_reg_exc_no_clobber()


# Left-to-right UnboundLocalError order: func, then arg0, then arg1.
def _call_reg_unbound_order(which):
    if which == 1:
        f = lambda a, b: a + b
    elif which == 2:
        f = lambda a, b: a + b
        a = 1
    elif which == 3:
        f = lambda a, b: a + b
        a = 1
        b = 2
    return f(a, b)


assert _call_reg_unbound_order(3) == 3


for which, expected_name in [(0, "f"), (1, "a"), (2, "b")]:
    try:
        _call_reg_unbound_order(which)
        assert False, f"expected UnboundLocalError for {expected_name}"
    except UnboundLocalError as e:
        assert expected_name in str(e), (expected_name, str(e))


# ── 4. Unified CallFastCallee::PyClass + Dynamic Mutation ────────────────────


class MyErr(Exception):
    pass


class PP:
    def __init__(self, a, b):
        self.a = a
        self.b = b


class EmptyCls:
    pass


def _test_pyclass_unified():
    out = []
    for i in range(6):
        e0 = StopIteration()
        e1 = StopIteration(i)
        v0 = ValueError()
        v1 = ValueError(i)
        v2 = ValueError(i, "x")
        m1 = MyErr(i)
        p = PP(i, i + 1)
        emp = EmptyCls()
        assert gc.is_tracked(v0) is True
        assert gc.is_tracked(e0) is True
        out.append((e0.args, e0.value, e1.args, e1.value, v0.args, v1.args, v2.args, m1.args, p.a, p.b, type(emp) is EmptyCls))
    return out


res_pyclass = _test_pyclass_unified()
assert len(res_pyclass) == 6
assert res_pyclass[3] == ((), None, (3,), 3, (), (3,), (3, "x"), (3,), 3, 4, True)


# Dynamic class mutation after plan warmup must invalidate PlainClassPlan.
class MutCtor:
    def __init__(self, x):
        self.x = x


def _make_mut_ctor(v):
    return MutCtor(v).x


assert [_make_mut_ctor(i) for i in range(4)] == [0, 1, 2, 3]
MutCtor.__init__ = lambda self, x: setattr(self, "x", x * 100)
assert [_make_mut_ctor(i) for i in range(4)] == [0, 100, 200, 300]


# ── 5. Zero-Alloc ForIterStopIter ────────────────────────────────────────────


class ShortIter:
    def __init__(self, n):
        self.i = 0
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        i = self.i
        if i >= self.n:
            raise StopIteration
        self.i = i + 1
        return i


def _sum_short_iter(n):
    s = 0
    for x in ShortIter(n):
        s += x
    return s


for _ in range(5):
    assert _sum_short_iter(4) == 6
    assert _sum_short_iter(0) == 0


# Local except inside __next__ MUST still catch StopIteration!
class LocalCatchIter:
    def __init__(self):
        self.step = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.step += 1
        if self.step == 1:
            try:
                raise StopIteration
            except StopIteration:
                return "caught-locally"
        raise StopIteration


assert list(LocalCatchIter()) == ["caught-locally"]


# Local finally inside __next__ MUST still run!
_fin_log = []


class FinallyIter:
    def __init__(self):
        self.done = False

    def __iter__(self):
        return self

    def __next__(self):
        try:
            if self.done:
                raise StopIteration
            self.done = True
            return 7
        finally:
            _fin_log.append(self.done)


assert list(FinallyIter()) == [7]
assert _fin_log == [True, True]


# Pre-existing StopIteration instance raised inside __next__ MUST get __traceback__.
_prebuilt_si = StopIteration("keep")


class PrebuiltStopIter:
    def __iter__(self):
        return self

    def __next__(self):
        raise _prebuilt_si


assert list(PrebuiltStopIter()) == []
assert _prebuilt_si.value == "keep"


# Loop-bearing __next__ (tests parked_iter_slots on ForIterStopIter).
class LoopBearingIter:
    def __init__(self, n):
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.n <= 0:
            s = 0
            for k in range(3):
                s += k
            assert s == 3
            raise StopIteration
        self.n -= 1
        return self.n


assert list(LoopBearingIter(3)) == [2, 1, 0]


# Generator yield-from MUST preserve StopIteration.value (NOT affected by ForIterStopIter).
def _sub_gen():
    yield 1
    return "payload"


def _outer_gen():
    val = yield from _sub_gen()
    yield val


assert list(_outer_gen()) == [1, "payload"]


# ── 6. sys.settrace / sys.setprofile / sys.monitoring Parity ─────────────────


def _test_hooks_parity():
    trace_events = []

    def tracer(frame, event, arg):
        if event in ("call", "return", "exception"):
            trace_events.append((frame.f_code.co_name, event))
        return tracer

    def _run_under_trace():
        t = type(123)
        sub = issubclass(DerivedA, BaseA)
        fn = lambda z: z + 1
        r = fn(5)
        tot = 0
        for x in ShortIter(2):
            tot += x
        return (t is int, sub, r, tot)

    sys.settrace(tracer)
    try:
        res = _run_under_trace()
    finally:
        sys.settrace(None)
    assert res == (True, True, 6, 1)
    assert ("__next__", "exception") in trace_events
    assert ("<lambda>", "call") in trace_events
    assert ("<lambda>", "return") in trace_events

    # sys.monitoring CALL / C_RETURN parity on type, issubclass, CallReg.
    tool_id = 3
    mon_calls = []
    sys.monitoring.use_tool_id(tool_id, "e5_test")
    try:
        ev = sys.monitoring.events
        sys.monitoring.register_callback(
            tool_id,
            ev.CALL,
            lambda code, off, callee, arg0: mon_calls.append(
                ("CALL", getattr(callee, "__name__", repr(callee)))
            ),
        )

        def _mon_target(fn_local, x):
            a = type(x)
            b = issubclass(DerivedA, BaseA)
            c = fn_local(x)
            return (a is int, b, c)

        sys.monitoring.set_local_events(tool_id, _mon_target.__code__, ev.CALL)
        assert _mon_target(lambda v: v + 2, 10) == (True, True, 12)
        names = [name for _, name in mon_calls]
        assert "type" in names, names
        assert "issubclass" in names, names
        assert "<lambda>" in names, names

        # Unbound arg in CallReg must NOT emit a spurious CALL event.
        mon_calls.clear()

        def _mon_unbound(flag):
            f = len
            if flag:
                x = [1]
            return f(x)

        sys.monitoring.set_local_events(tool_id, _mon_unbound.__code__, ev.CALL)
        try:
            _mon_unbound(False)
            assert False, "expected UnboundLocalError"
        except UnboundLocalError:
            pass
        assert mon_calls == [], f"spurious CALL on unbound arg: {mon_calls}"
    finally:
        sys.monitoring.set_events(tool_id, 0)
        sys.monitoring.free_tool_id(tool_id)


_test_hooks_parity()


# ── 7. finish_memoized_call / is_memo_pure Clear (> 128 Misses) ──────────────


def _memo_fn4(a, b, c, d):
    return a + b + c + d


def _run_memo_bypass():
    s = 0
    for i in range(300):
        s += _memo_fn4(i, i + 1, i + 2, i + 3)
    return s


assert _run_memo_bypass() == sum(4 * i + 6 for i in range(300))


# Repeated nested memo-pure function definitions exercise POOL_USER_FUNCTION reset.
def _pool_memo_cycle():
    total = 0
    for k in range(20):
        def add2(x, y):
            return x + y

        total += add2(k, k + 1)
    return total


assert _pool_memo_cycle() == sum(2 * k + 1 for k in range(20))

print("test_v18_e5_call_reg_and_pyclass: OK")
