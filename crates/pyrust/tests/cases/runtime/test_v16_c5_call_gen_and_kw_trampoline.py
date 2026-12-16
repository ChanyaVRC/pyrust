# Adversarial CPython 3.12.3 parity suite for PyRust v16 Wave 3 Unit C5 (#4167):
#   1. Zero-TypeId precompiled_code borrow & cached CALL_DEPTH cell pointer
#   2. CallFastCallee::BoundMethod, zero-OpaqueSlot CallMethod, & owned
#      vm_tramp_try_method_owned across CallMethod / CallSuperMethod / CallSpecialForWith
#   3. Interpreter::parked_iter_slots (V16-W4) & empty iter_next_cache skip
#   4. GeneratorFrame::fast_resumable flag + single-downcast checkout &
#      streamlined user-iterator __next__ trampoline entry/return
#   5. Register-window NativeNewKwFastFn for datetime.timedelta (CallKw & CallMethodKw)

import datetime
from datetime import timedelta
import pprint
import sys


def expect_exc(fn, exc_type, substr=None):
    try:
        fn()
    except exc_type as e:
        if substr is not None:
            assert substr in str(e), f"expected {substr!r} in {str(e)!r}"
        return type(e).__name__, str(e)
    raise AssertionError(f"expected {exc_type.__name__} from {fn}")


# ── 1. f.__code__ rebinding & recursion limit across Python <-> native calls ─

def _orig_fn(x):
    return x + 1


def _replacement_fn(x):
    return x * 10


# Warm the trampoline before rebinding
assert [_orig_fn(i) for i in range(10)] == [i + 1 for i in range(10)]
_orig_fn.__code__ = _replacement_fn.__code__
assert [_orig_fn(i) for i in range(10)] == [i * 10 for i in range(10)]


class _RebindHost:
    def m(self, x):
        return x + 2


def _alt_method(self, x):
    return x * 3 + 7


rh = _RebindHost()
assert [rh.m(i) for i in range(8)] == [i + 2 for i in range(8)]
_RebindHost.m.__code__ = _alt_method.__code__
assert [rh.m(i) for i in range(8)] == [i * 3 + 7 for i in range(8)]

# RecursionError across Python <-> native (repr / pprint) and clean recovery
old_limit = sys.getrecursionlimit()
try:
    sys.setrecursionlimit(80)

    def _rec_py(n):
        if n <= 0:
            return 0
        return 1 + _rec_py(n - 1)

    assert _rec_py(20) == 20
    expect_exc(lambda: _rec_py(200), RecursionError)
    # Depth counter must be completely balanced after RecursionError unwind
    assert _rec_py(20) == 20

    # Python <-> native pprint/repr mutual recursion
    class _DeepNode:
        def __init__(self, depth):
            self.depth = depth

        def __repr__(self):
            if self.depth <= 0:
                return "leaf"
            return pprint.pformat([_DeepNode(self.depth - 1)])

    assert _DeepNode(2).__repr__() == "[[leaf]]"
    expect_exc(lambda: pprint.pformat(_DeepNode(120)), RecursionError)
    assert _DeepNode(2).__repr__() == "[[leaf]]"

    # Generator recursion limit & recovery
    def _rec_gen(n):
        if n <= 0:
            yield 0
        else:
            for v in _rec_gen(n - 1):
                yield v + 1

    assert list(_rec_gen(10)) == [10]
    expect_exc(lambda: list(_rec_gen(120)), RecursionError)
    assert list(_rec_gen(10)) == [10]
finally:
    sys.setrecursionlimit(old_limit)


# ── 2. sys.settrace / sys.setprofile / sys.monitoring parity ─────────────────

profile_events = []


def _prof(frame, event, arg):
    if event in ("call", "return"):
        profile_events.append((event, frame.f_code.co_name))


class _HookBox:
    def __init__(self, v):
        self.v = v

    def get(self):
        return self.v

    def __enter__(self):
        return self.v

    def __exit__(self, *args):
        return False


def _hook_gen():
    yield 1
    yield 2


hb = _HookBox(42)
bm_get = hb.get
sys.setprofile(_prof)
try:
    assert bm_get() == 42
    assert hb.get() == 42
    with hb as entered:
        assert entered == 42
    assert list(_hook_gen()) == [1, 2]
    assert timedelta(days=2, seconds=3) == timedelta(2, 3)
    assert datetime.timedelta(days=2, seconds=3) == timedelta(2, 3)
finally:
    sys.setprofile(None)

assert ("call", "get") in profile_events
assert ("return", "get") in profile_events
assert ("call", "__enter__") in profile_events
assert ("call", "__exit__") in profile_events
assert ("call", "_hook_gen") in profile_events

trace_lines = []


def _tracer(frame, event, arg):
    if event == "line" and frame.f_code.co_name == "_traced_target":
        trace_lines.append(frame.f_lineno)
    return _tracer


def _traced_target(x):
    y = x + 1
    return y * 2


sys.settrace(_tracer)
try:
    assert _traced_target(5) == 12
finally:
    sys.settrace(None)
assert len(trace_lines) >= 2

# sys.monitoring parity
if hasattr(sys, "monitoring"):
    mon = sys.monitoring
    tool_id = 3
    mon_calls = []
    mon.use_tool_id(tool_id, "c5_test")
    try:
        def _on_start(code, offset):
            mon_calls.append(code.co_name)

        mon.register_callback(tool_id, mon.events.PY_START, _on_start)
        mon.set_events(tool_id, mon.events.PY_START)
        assert bm_get() == 42
        assert list(_hook_gen()) == [1, 2]
        assert timedelta(days=1, seconds=5) == timedelta(1, 5)
    finally:
        mon.set_events(tool_id, 0)
        mon.register_callback(tool_id, mon.events.PY_START, None)
        mon.free_tool_id(tool_id)
    assert "get" in mon_calls
    assert "_hook_gen" in mon_calls


# ── 3. Bound methods (0..5 args, defaults, *args/**kwargs, wrong arity),
#       super().m(), and with __enter__/__exit__ ─────────────────────────────

class _Base:
    def __init__(self, base):
        self.base = base

    def m0(self):
        return self.base

    def m1(self, a):
        return self.base + a

    def m2(self, a, b):
        return self.base + a + b

    def m3(self, a, b, c=10):
        return self.base + a + b + c

    def m5(self, a, b, c, d, e):
        return self.base + a + b + c + d + e

    def m_var(self, a, *args, **kwargs):
        return (self.base, a, args, sorted(kwargs.items()))

    def m_star_only(self, *args):
        return (self.base, args)


class _Sub(_Base):
    def m1(self, a):
        return super().m1(a) * 2

    def m3(self, a, b, c=20):
        return super().m3(a, b, c) + 1


sub = _Sub(5)
b0 = sub.m0
b1 = sub.m1
b2 = sub.m2
b3 = sub.m3
b5 = sub.m5
bvar = sub.m_var
bstar = sub.m_star_only

for _ in range(15):
    assert b0() == 5
    assert b1(3) == 16
    assert b2(1, 2) == 8
    assert b3(1, 2) == 29
    assert b3(1, 2, 3) == 12
    assert b5(1, 2, 3, 4, 5) == 20
    assert bvar(1, 2, 3, k=9) == (5, 1, (2, 3), [("k", 9)])
    assert bvar(1, 2, 3) == (5, 1, (2, 3), [])
    assert bstar(7, 8, 9) == (5, (7, 8, 9))
    assert sub.m1(4) == 18
    assert sub.m3(1, 2) == 29

# Wrong arity TypeError on bound methods
expect_exc(lambda: b0(1), TypeError)
expect_exc(lambda: b1(), TypeError)
expect_exc(lambda: b1(1, 2), TypeError)
expect_exc(lambda: b2(1), TypeError)
expect_exc(lambda: b5(1, 2, 3, 4), TypeError)

# Reassigned __defaults__ on bound method
def _def_meth(self, x=1):
    return self.base + x


_Base.mdef = _def_meth
bdef = sub.mdef
assert bdef() == 6
_def_meth.__defaults__ = (100,)
assert bdef() == 105


# with context managers: suppressing & propagating, plain & *args __exit__
class _CM:
    def __init__(self, suppress):
        self.suppress = suppress
        self.log = []

    def __enter__(self):
        self.log.append("enter")
        return self

    def __exit__(self, exc_type, exc_val, exc_tb):
        self.log.append(("exit", exc_type.__name__ if exc_type else None))
        return self.suppress


class _StarCM:
    def __init__(self, suppress):
        self.suppress = suppress
        self.exits = 0

    def __enter__(self):
        return 99

    def __exit__(self, *args):
        self.exits += 1
        return self.suppress


for _ in range(15):
    cm_ok = _CM(False)
    with cm_ok as c:
        assert c is cm_ok
    assert cm_ok.log == ["enter", ("exit", None)]

    cm_sup = _CM(True)
    with cm_sup:
        raise ValueError("suppressed")
    assert cm_sup.log == ["enter", ("exit", "ValueError")]

    cm_prop = _CM(False)
    def _run_prop():
        with cm_prop:
            raise KeyError("boom")
    expect_exc(_run_prop, KeyError)
    assert cm_prop.log == ["enter", ("exit", "KeyError")]

    scm = _StarCM(True)
    with scm as v:
        assert v == 99
        raise RuntimeError("swallow")
    assert scm.exits == 1

    # Direct bound __enter__ / __exit__ calls
    enter_bm = cm_ok.__enter__
    exit_bm = cm_ok.__exit__
    assert enter_bm() is cm_ok
    assert exit_bm(None, None, None) is False


# ── 4. Nested for loops inside recursive callees & unwind (parked_iter_slots) ─

class _ShortIter:
    def __init__(self, n, fail_at=-1):
        self.i = 0
        self.n = n
        self.fail_at = fail_at

    def __iter__(self):
        return self

    def __next__(self):
        if self.i == self.fail_at:
            raise ValueError(f"fail@{self.i}")
        if self.i >= self.n:
            raise StopIteration
        v = self.i
        self.i += 1
        return v


def _loop_callee(depth, fail_depth=-1):
    total = 0
    for x in range(4):
        if depth > 0:
            total += _loop_callee(depth - 1, fail_depth)
        else:
            total += x
        if depth == fail_depth and x == 2:
            raise RuntimeError(f"unwind@{depth}:{x}")
    return total


assert _loop_callee(3) == 4 * 4 * 4 * 6
expect_exc(lambda: _loop_callee(3, fail_depth=1), RuntimeError, "unwind@1:2")
assert _loop_callee(3) == 4 * 4 * 4 * 6


# Caller with user iterator (populates iter_next_cache) calling loop-bearing
# callee (fast loop & user-iterator loop) + early return + mid-loop exception
def _inner_user_loop(n, fail_at=-1):
    acc = 0
    for y in _ShortIter(n, fail_at=fail_at):
        acc += y
        if fail_at == -2 and y == 1:
            return acc * 10
    return acc


def _outer_user_loop(fail_at=-1):
    res = []
    for x in _ShortIter(4):
        try:
            v = _inner_user_loop(4, fail_at=fail_at if x == 1 else -1)
        except ValueError as e:
            v = -len(str(e))
        res.append((x, v))
    return res


assert _outer_user_loop() == [(0, 6), (1, 6), (2, 6), (3, 6)]
assert _outer_user_loop(fail_at=2) == [(0, 6), (1, -6), (2, 6), (3, 6)]
assert _outer_user_loop(fail_at=-2) == [(0, 6), (1, 10), (2, 6), (3, 6)]


# ── 5. Generators: fast_resumable, send(1) at pc==0, gi_frame/sys._getframe,
#       yield from, throw/close, try/finally ─────────────────────────────────

def _gen_send():
    a = yield 10
    b = yield (a or 0) + 20
    return (b or 0) + 30


g0 = _gen_send()
expect_exc(lambda: g0.send(1), TypeError, "can't send non-None value to a just-started generator")
assert g0.send(None) == 10
assert g0.send(5) == 25
try:
    g0.send(7)
    raise AssertionError("expected StopIteration")
except StopIteration as e:
    assert e.value == 37


# Warm generator-for loop & next(g, default)
def _gen_range(n):
    for i in range(n):
        yield i * 2


total_gen = 0
for _ in range(10):
    for v in _gen_range(20):
        total_gen += v
assert total_gen == 10 * sum(i * 2 for i in range(20))

g_next = _gen_range(3)
assert next(g_next) == 0
assert next(g_next, -1) == 2
assert next(g_next, -1) == 4
assert next(g_next, -1) == -1
assert next(g_next, -2) == -2


# gi_frame / sys._getframe() materialization clears fast_resumable safely
def _gen_inspect():
    x = 1
    yield x
    x = 2
    f = sys._getframe()
    assert f.f_locals["x"] == 2
    yield x
    x = 3
    yield x


gi = _gen_inspect()
f0 = gi.gi_frame
assert f0 is not None
_ = f0.f_locals
assert next(gi) == 1
assert gi.gi_frame is f0 and f0.f_locals["x"] == 1
assert next(gi) == 2
assert gi.gi_frame is f0 and f0.f_locals["x"] == 2
assert next(gi) == 3
assert gi.gi_frame is f0 and f0.f_locals["x"] == 3
expect_exc(lambda: next(gi), StopIteration)
assert gi.gi_frame is None

# Materializing gi_frame mid-stream (while fast_resumable == 1) must clear
# fast_resumable so subsequent yields keep f_locals synchronized!
gi2 = _gen_inspect()
assert next(gi2) == 1
f2 = gi2.gi_frame
assert f2 is not None
_ = f2.f_locals
assert next(gi2) == 2
assert gi2.gi_frame is f2 and f2.f_locals["x"] == 2
assert next(gi2) == 3
assert gi2.gi_frame is f2 and f2.f_locals["x"] == 3
expect_exc(lambda: next(gi2), StopIteration)
assert gi2.gi_frame is None


# Transition between plain yield and yield from (both directions!)
def _sub_gen():
    r = yield "sub1"
    yield f"sub2:{r}"
    return "sub_done"


def _outer_yf():
    yield "before"
    res = yield from _sub_gen()
    yield f"after:{res}"
    yield "tail"


gyf = _outer_yf()
assert next(gyf) == "before"
assert next(gyf) == "sub1"
assert gyf.send("hi") == "sub2:hi"
assert next(gyf) == "after:sub_done"
assert next(gyf) == "tail"
expect_exc(lambda: next(gyf), StopIteration)

# throw() and close() and try/finally inside generators
finally_log = []


def _gen_try_finally():
    try:
        try:
            yield 1
            yield 2
        except ValueError as e:
            finally_log.append(("caught", str(e)))
            yield 99
    finally:
        finally_log.append("finally")


gtf = _gen_try_finally()
assert next(gtf) == 1
assert gtf.throw(ValueError("thrown")) == 99
gtf.close()
assert finally_log == [("caught", "thrown"), "finally"]
expect_exc(lambda: next(gtf), StopIteration)

# close() on unstarted generator & suspended fast_resumable generator
g_unstarted = _gen_range(5)
g_unstarted.close()
assert list(g_unstarted) == []

g_mid = _gen_range(5)
assert next(g_mid) == 0
assert next(g_mid) == 2
g_mid.close()
assert list(g_mid) == []


# ── 6. User iterators (__next__ with try/except, helper StopIteration, loops) ─

def _raise_stop():
    raise StopIteration


class _HelperStopIter:
    def __init__(self, n):
        self.i = 0
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.i >= self.n:
            _raise_stop()
        v = self.i
        self.i += 1
        return v


class _TryNextIter:
    def __init__(self, items):
        self.items = items
        self.idx = 0

    def __iter__(self):
        return self

    def __next__(self):
        try:
            v = self.items[self.idx]
        except IndexError:
            raise StopIteration
        self.idx += 1
        return v


class _LoopNextIter:
    def __init__(self, n):
        self.i = 0
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.i >= self.n:
            raise StopIteration
        s = 0
        for k in range(self.i + 1):
            s += k
        self.i += 1
        return s


for _ in range(10):
    assert list(_ShortIter(5)) == [0, 1, 2, 3, 4]
    assert [x for x in _ShortIter(5)] == [0, 1, 2, 3, 4]
    assert [x for x in _HelperStopIter(4)] == [0, 1, 2, 3]
    assert [x for x in _TryNextIter([10, 20, 30])] == [10, 20, 30]
    assert [x for x in _LoopNextIter(4)] == [0, 1, 3, 6]

# Non-StopIteration error out of user __next__ propagates cleanly
def _consume_failing():
    out = []
    for x in _ShortIter(5, fail_at=3):
        out.append(x)
    return out


expect_exc(_consume_failing, ValueError, "fail@3")


# ── 7. timedelta keyword construction (CallKw & CallMethodKw) ────────────────

# Warm loops hitting CallKw and CallMethodKw NativeNewKwFastFn
td_kw_list = [timedelta(days=3, seconds=45) for _ in range(25)]
assert all(t == timedelta(3, 45) and type(t) is timedelta for t in td_kw_list)

td_mod_kw_list = [datetime.timedelta(days=3, seconds=45) for _ in range(25)]
assert all(t == timedelta(3, 45) and type(t) is timedelta for t in td_mod_kw_list)

# Mixed positional + keyword & all 7 keywords
for _ in range(15):
    t1 = timedelta(1, seconds=2, microseconds=3, milliseconds=4, minutes=5, hours=6, weeks=1)
    assert t1 == timedelta(days=8, seconds=6 * 3600 + 5 * 60 + 2, microseconds=4003)
    t2 = datetime.timedelta(2, hours=1, minutes=30)
    assert t2 == timedelta(days=2, seconds=5400)
    t3 = timedelta(days=-2, seconds=3600, microseconds=-500)
    assert (t3.days, t3.seconds, t3.microseconds) == (-2, 3599, 999500)

# bool and float arguments
assert timedelta(days=True, seconds=False) == timedelta(days=1)
assert timedelta(days=1.5, seconds=0.5) == timedelta(days=1, seconds=43200, microseconds=500000)
assert datetime.timedelta(days=0.5) == timedelta(hours=12)

# Custom __index__ rejected by timedelta (CPython: timedelta requires int/float, not __index__)
class _Idx:
    def __index__(self):
        return 3


expect_exc(lambda: timedelta(days=_Idx()), TypeError)
expect_exc(lambda: datetime.timedelta(days=_Idx()), TypeError)

# Duplicate positional + keyword -> TypeError
expect_exc(lambda: timedelta(1, days=2), TypeError)
expect_exc(lambda: datetime.timedelta(1, 2, seconds=3), TypeError)

# Unknown keyword -> TypeError
expect_exc(lambda: timedelta(days=1, bogus=2), TypeError)
expect_exc(lambda: datetime.timedelta(bogus=2), TypeError)

# OverflowError
expect_exc(lambda: timedelta(days=10**10), OverflowError)
expect_exc(lambda: datetime.timedelta(days=10**10), OverflowError)


# Subclass parity: plain subclass preserves exact subclass type; custom __new__/__init__ respected
class MyTD(timedelta):
    pass


for _ in range(15):
    mt = MyTD(days=3, seconds=45)
    assert type(mt) is MyTD
    assert mt == timedelta(days=3, seconds=45)


class CustomInitTD(timedelta):
    def __init__(self, *args, **kwargs):
        self.note = (args, sorted(kwargs.items()))


ct = CustomInitTD(days=2, seconds=10)
assert type(ct) is CustomInitTD
assert ct == timedelta(days=2, seconds=10)
assert ct.note == ((), [("days", 2), ("seconds", 10)])


class CustomNewTD(timedelta):
    def __new__(cls, days=0, seconds=0):
        return super().__new__(cls, days=days + 1, seconds=seconds)


cnt = CustomNewTD(days=2, seconds=10)
assert type(cnt) is CustomNewTD
assert cnt == timedelta(days=3, seconds=10)

# Mutating MyTD.__init__ after warming invalidates the cached PlainClassPlan!
init_calls = []


def _late_init(self, **kwargs):
    init_calls.append(kwargs)


MyTD.__init__ = _late_init
mt_after = MyTD(days=4, seconds=5)
assert type(mt_after) is MyTD
assert mt_after == timedelta(days=4, seconds=5)
assert init_calls == [{"days": 4, "seconds": 5}]

print("test_v16_c5_call_gen_and_kw_trampoline: OK")
