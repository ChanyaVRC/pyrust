"""CPython 3.12.3 parity suite for PyRust v20 Wave 3 Unit G6:
1-arg `CallMethod` copy-propagation, unbounded `deque` push fast path, and
direct 0/1-arg `deque`/`list`/`set` bound-method fast dispatch.
"""

from collections import deque
import sys


def assert_raises(exc_type, fn, *args, **kwargs):
    try:
        fn(*args, **kwargs)
    except exc_type as exc:
        return exc
    except BaseException as exc:
        raise AssertionError(
            f"expected {exc_type.__name__}, got {type(exc).__name__}: {exc}"
        ) from exc
    raise AssertionError(f"expected {exc_type.__name__}, but call succeeded")


def test_1arg_callmethod_aliasing_and_chains():
    class Acc:
        def __init__(self, base=0):
            self.base = base

        def step(self, x):
            return x + self.base

        def bump(self, x):
            return x * 2 + 1

        def pair(self, a, b):
            return (self.base, a, b)

        def triple(self, a, b, c):
            return (self.base, a, b, c)

    # `x = o.f(x)` (`dst == args_base`) across a hot loop
    def chain_loop(o, n):
        x = 1
        for i in range(n):
            x = o.step(x)
            x = o.bump(x)
        return x

    acc = Acc(3)
    assert chain_loop(acc, 5) == 249

    # `x = x.f(x)` (`dst == obj == args_base`)
    class Node:
        def __init__(self, val):
            self.val = val

        def merge(self, other):
            return Node(self.val + other.val)

    def self_merge(n):
        x = Node(1)
        for _ in range(n):
            x = x.merge(x)
        return x.val

    assert self_merge(6) == 64

    # `xs.append(xs)` (`obj == args_base`)
    def append_self():
        xs = [1]
        xs.append(xs)
        return xs

    cyclic = append_self()
    assert len(cyclic) == 2
    assert cyclic[0] == 1
    assert cyclic[1] is cyclic
    cyclic.clear()

    # 2-arg and 3-arg CallMethod must preserve exact argument order and values
    def multi_arg_calls(o, a, b, c):
        p1 = o.pair(a, b)
        p2 = o.pair(b, a)
        t1 = o.triple(a, b, c)
        t2 = o.triple(c, b, a)
        return (p1, p2, t1, t2)

    assert multi_arg_calls(Acc(10), "x", "y", "z") == (
        (10, "x", "y"),
        (10, "y", "x"),
        (10, "x", "y", "z"),
        (10, "z", "y", "x"),
    )

    # 1-arg CallMethod with unbound local argument raises UnboundLocalError
    def call_m_unbound(o):
        if False:
            unbound = 1
        return o.step(unbound)

    assert_raises(UnboundLocalError, call_m_unbound, acc)

    # 1-arg CallMethod with initialized local then deleted raises UnboundLocalError
    def call_m_deleted(o):
        v = 10
        del v
        return o.step(v)

    assert_raises(UnboundLocalError, call_m_deleted, acc)

    # Builtin 1-arg method with unbound local argument
    def list_append_unbound():
        xs = []
        if False:
            unbound = 1
        xs.append(unbound)

    assert_raises(UnboundLocalError, list_append_unbound)

    # Generator `.send(v)` via 1-arg CallMethod with aliasing `v = g.send(v)`
    def echo_gen():
        val = yield 0
        while True:
            val = yield val + 10

    def drive_gen():
        g = echo_gen()
        assert next(g) == 0
        v = 1
        for _ in range(5):
            v = g.send(v)
        g.close()
        return v

    assert drive_gen() == 51


def test_deque_unbounded_and_bounded_bound_and_method():
    # Unbounded deque (maxlen=None) via bound methods and direct methods
    d = deque()
    ap = d.append
    apl = d.appendleft
    pp = d.pop
    ppl = d.popleft

    for i in range(50):
        assert ap(i) is None
        assert pp() == i
        assert apl(i) is None
        assert ppl() == i
    assert len(d) == 0

    for i in range(10):
        d.append(i)
        d.appendleft(-i - 1)
    assert list(d) == [-10, -9, -8, -7, -6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9]
    assert pp() == 9
    assert ppl() == -10
    assert d.pop() == 8
    assert d.popleft() == -9
    d.clear()

    # Empty pop / popleft IndexError (both bound and method)
    for fn in (pp, ppl, d.pop, d.popleft):
        exc = assert_raises(IndexError, fn)
        assert str(exc) == "pop from an empty deque"

    # maxlen=0: stays empty on every push, still bumps mutation counter
    d0 = deque(maxlen=0)
    ap0 = d0.append
    apl0 = d0.appendleft
    for i in range(10):
        assert ap0(i) is None
        assert apl0(i) is None
        assert d0.append(i) is None
        assert d0.appendleft(i) is None
    assert len(d0) == 0
    assert list(d0) == []
    assert_raises(IndexError, d0.pop)
    assert_raises(IndexError, d0.popleft)

    # maxlen=1: every push evicts previous element
    d1 = deque(maxlen=1)
    ap1 = d1.append
    apl1 = d1.appendleft
    for i in range(10):
        ap1(i)
        assert list(d1) == [i]
    for i in range(10):
        apl1(i + 100)
        assert list(d1) == [i + 100]
    assert d1.pop() == 109
    assert len(d1) == 0

    # maxlen=3: eviction order from both ends
    d3 = deque(maxlen=3)
    ap3 = d3.append
    apl3 = d3.appendleft
    for i in range(6):
        ap3(i)
    assert list(d3) == [3, 4, 5]
    apl3(99)
    assert list(d3) == [99, 3, 4]
    d3.append(77)
    assert list(d3) == [3, 4, 77]
    d3.appendleft(88)
    assert list(d3) == [88, 3, 4]

    # Bounded eviction triggers `__del__` cleanly after releasing deque borrows
    dropped = []

    class Tracked:
        def __init__(self, tag, dq):
            self.tag = tag
            self.dq = dq

        def __del__(self):
            # Observing deque len inside __del__ proves no RefCell borrow is held!
            dropped.append((self.tag, len(self.dq)))

    dt = deque(maxlen=2)
    apt = dt.append
    apt(Tracked("a", dt))
    apt(Tracked("b", dt))
    apt(Tracked("c", dt))
    dt.appendleft(Tracked("d", dt))
    assert dropped == [("a", 2), ("c", 2)]
    dt.clear()

    # Iterator mutation detection (RuntimeError) for unbounded, bounded, and maxlen=0
    for limit in (None, 3):
        dm = deque([1, 2, 3], maxlen=limit)
        it = iter(dm)
        assert next(it) == 1
        ap_m = dm.append
        ap_m(4)
        exc = assert_raises(RuntimeError, next, it)
        assert "mutated during iteration" in str(exc)

        dm2 = deque([1, 2, 3], maxlen=limit)
        it2 = iter(dm2)
        assert next(it2) == 1
        pp_m = dm2.pop
        pp_m()
        exc2 = assert_raises(RuntimeError, next, it2)
        assert "mutated during iteration" in str(exc2)

    # Wrong arity & keyword args on bound deque methods (exercise direct CallReg too)
    def call_0(f):
        return f()

    def call_1(f, a):
        return f(a)

    def call_2(f, a, b):
        return f(a, b)

    assert_raises(TypeError, call_0, ap)
    assert_raises(TypeError, call_2, ap, 1, 2)
    assert_raises(TypeError, call_0, apl)
    assert_raises(TypeError, call_2, apl, 1, 2)
    assert_raises(TypeError, call_1, pp, 1)
    assert_raises(TypeError, pp, x=1)
    assert_raises(TypeError, call_1, ppl, 1)
    assert_raises(TypeError, ppl, x=1)


def test_list_set_dict_bound_dispatch_and_errors():
    # Warm bound list.append / list.pop / set.add / dict.get
    xs = []
    lap = xs.append
    lpp = xs.pop
    s = set()
    sadd = s.add
    d = {"a": 1, "b": 2}
    dget = d.get

    for i in range(20):
        assert lap(i) is None
        assert sadd(i) is None
        assert sadd(f"k{i}") is None
        assert dget("a") == 1
        assert dget("missing") is None
        assert dget("missing", -1) == -1
    assert len(xs) == 20
    assert lpp() == 19
    assert len(s) == 40

    # Polymorphic bound methods at the same call site (same type, different instances)
    def run_bound_1arg(fn, val):
        return fn(val)

    def run_bound_0arg(fn):
        return fn()

    l1, l2 = [], []
    dq1, dq2 = deque(), deque()
    s1, s2 = set(), set()
    for _ in range(4):
        assert run_bound_1arg(l1.append, 10) is None
        assert run_bound_1arg(l2.append, 20) is None
        assert run_bound_1arg(dq1.append, 30) is None
        assert run_bound_1arg(dq2.append, 40) is None
        assert run_bound_1arg(s1.add, 50) is None
        assert run_bound_1arg(s2.add, 60) is None
        assert run_bound_0arg(dq1.pop) == 30
        assert run_bound_0arg(dq2.pop) == 40
        assert run_bound_0arg(l1.pop) == 10
        assert run_bound_0arg(l2.pop) == 20
    assert s1 == {50}
    assert s2 == {60}

    # Bound set.add with unhashable argument raises TypeError (both CallReg and splat)
    assert_raises(TypeError, run_bound_1arg, sadd, [])
    assert_raises(TypeError, run_bound_1arg, sadd, {})

    # Wrong arity & keyword args on bound list.append / list.pop / set.add
    def call_2(f, a, b):
        return f(a, b)

    assert_raises((TypeError, RuntimeError), run_bound_0arg, lap)
    assert_raises(TypeError, call_2, lap, 1, 2)
    assert_raises(TypeError, lap, x=1)
    assert_raises(TypeError, call_2, lpp, 0, 1)
    assert_raises(TypeError, lpp, index=0)
    assert_raises((TypeError, RuntimeError), run_bound_0arg, sadd)
    assert_raises(TypeError, call_2, sadd, 1, 2)
    assert_raises(TypeError, sadd, x=1)

    # Empty list.pop() raises IndexError via direct CallReg
    empty_l = []
    empty_pop = empty_l.pop
    assert_raises(IndexError, run_bound_0arg, empty_pop)

    # Bound 1-arg call with unbound local argument raises UnboundLocalError
    def bound_call_unbound(fn):
        if False:
            unbound = 1
        return fn(unbound)

    assert_raises(UnboundLocalError, bound_call_unbound, lap)
    assert_raises(UnboundLocalError, bound_call_unbound, sadd)
    dq_u = deque()
    assert_raises(UnboundLocalError, bound_call_unbound, dq_u.append)


def test_sys_setprofile_hook_visibility():
    dq = deque()
    dap = dq.append
    dpp = dq.pop
    xs = []
    lap = xs.append
    s = set()
    sadd = s.add

    class Box:
        def inc(self, v):
            return v + 1

    box = Box()

    def run_all():
        dap(1)
        x = dpp()
        lap(x)
        sadd(x)
        return box.inc(x)

    # Warm all call sites before arming profiler
    for _ in range(5):
        assert run_all() == 2
    xs.clear()
    s.clear()

    prof_events = []

    def profiler(frame, event, arg):
        if event in ("call", "return"):
            prof_events.append((event, frame.f_code.co_name))

    sys.setprofile(profiler)
    try:
        res_prof = run_all()
    finally:
        sys.setprofile(None)

    assert res_prof == 2
    assert xs == [1]
    assert s == {1}
    assert len(dq) == 0
    assert ("call", "run_all") in prof_events
    assert ("return", "run_all") in prof_events
    assert ("call", "inc") in prof_events
    assert ("return", "inc") in prof_events

    xs.clear()
    s.clear()
    trace_events = []

    def tracer(frame, event, arg):
        if event in ("call", "return"):
            trace_events.append((event, frame.f_code.co_name))
        return tracer

    sys.settrace(tracer)
    try:
        res_trace = run_all()
    finally:
        sys.settrace(None)

    assert res_trace == 2
    assert xs == [1]
    assert s == {1}
    assert len(dq) == 0
    assert ("call", "run_all") in trace_events
    assert ("return", "run_all") in trace_events
    assert ("call", "inc") in trace_events
    assert ("return", "inc") in trace_events


test_1arg_callmethod_aliasing_and_chains()
test_deque_unbounded_and_bounded_bound_and_method()
test_list_set_dict_bound_dispatch_and_errors()
test_sys_setprofile_hook_visibility()
print("ALL_V20_G6_CALLMETHOD_COPYPROP_AND_DEQUE_PARITY_OK")
