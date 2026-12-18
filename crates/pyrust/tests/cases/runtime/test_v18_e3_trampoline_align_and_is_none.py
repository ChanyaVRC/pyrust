"""CPython 3.12.3 parity tests for PyRust v18 Unit E3 (#4216):
- V18-W1: zero-alloc BoundMethod trampoline dispatch
- V18-W2: direct non-cold constructor return, uninit plain-class init arg binding,
          and non-cold loop-bearing method_loop_callee return
- call4_local: CallMemo disabled fast-path bypass
- is_none: BinOpConst Is / IsNot fast path
- V18-W4: direct IterState::InlineNativeStep dispatch (BytesIO / StringIO)
- property_read & bytesio_ctor hot trims
"""

import io
import sys
import warnings


# ---------------------------------------------------------------------------
# 1. V18-W1: BoundMethod dispatch (zero-alloc Value receiver clone)
# ---------------------------------------------------------------------------
class Counter:
    def __init__(self, base):
        self.base = base

    def zero(self):
        return self.base

    def add(self, x):
        self.base += x
        return self.base

    def with_defaults(self, a, b=10, c=100):
        return self.base + a + b + c

    def variadic(self, *args):
        return (self.base, args)

    def gen(self, n):
        for i in range(n):
            yield self.base + i

    def raise_err(self, msg):
        raise ValueError(msg)

    def rebind_self(self, x):
        orig = self.base
        self = x
        return (orig, self)

    def refcount_inside(self):
        return sys.getrefcount(self)


def test_bound_method_dispatch():
    c = Counter(5)
    z = c.zero
    a = c.add
    d = c.with_defaults
    v = c.variadic
    g = c.gen
    r = c.raise_err
    rb = c.rebind_self

    # Hot loop 0-arg and 1-arg bound calls
    s0 = 0
    for _ in range(50):
        s0 += z()
    assert s0 == 250

    s1 = 0
    for i in range(10):
        s1 += a(i)
    assert c.base == 50
    assert s1 == 215

    # Default args, variadic, generator, rebind self
    assert d(1) == 161
    assert d(1, 2) == 153
    assert d(1, 2, 3) == 56
    assert v(1, 2, 3) == (50, (1, 2, 3))
    assert list(g(3)) == [50, 51, 52]
    assert rb("replaced") == (50, "replaced")

    # Exception inside bound method caught in caller
    try:
        r("boom")
        assert False
    except ValueError as e:
        assert str(e) == "boom"

    # Wrong arity TypeError
    try:
        z(1)
        assert False
    except TypeError:
        pass

    # UnboundLocalError on argument register
    def unbound_arg_case():
        bm = Counter(1).add
        if False:
            missing = 1
        return bm(missing)

    try:
        unbound_arg_case()
        assert False
    except UnboundLocalError:
        pass

    # Recursive self_bind function attached as a method
    def rec_fn(self, n):
        if n <= 0:
            return self.base
        return 1 + rec_fn(self, n - 1)

    Counter.rec_fn = rec_fn
    bm_rec = Counter(7).rec_fn
    assert bm_rec(4) == 11

    # sys.getrefcount delta inside bound method call matches CPython
    rc_obj = Counter(1)
    rc_bm = rc_obj.refcount_inside
    rc_before = sys.getrefcount(rc_obj)
    rc_in = rc_bm()
    rc_after = sys.getrefcount(rc_obj)
    assert rc_after == rc_before
    assert rc_in - rc_before == 1

    # sys.settrace and sys.setprofile observe bound method calls
    trace_calls = []

    def tracer(frame, event, arg):
        if event == "call":
            trace_calls.append(frame.f_code.co_name)
        return tracer

    sys.settrace(tracer)
    try:
        res_traced = z()
    finally:
        sys.settrace(None)
    assert res_traced == 50
    assert "zero" in trace_calls

    prof_calls = []

    def profiler(frame, event, arg):
        if event == "call":
            prof_calls.append(frame.f_code.co_name)

    sys.setprofile(profiler)
    try:
        res_prof = z()
    finally:
        sys.setprofile(None)
    assert res_prof == 50
    assert "zero" in prof_calls


# ---------------------------------------------------------------------------
# 2. V18-W2: Constructor return, uninit plain-class init, method_loop_callee
# ---------------------------------------------------------------------------
class Pair:
    def __init__(self, x, y=10):
        self.x = x
        self.y = y


class RebindSelfInit:
    def __init__(self, v):
        self.v = v
        self = "ignored"


class LoopInit:
    def __init__(self, n):
        total = 0
        for i in range(n):
            total += i
        self.total = total


class BadReturnInit:
    def __init__(self, ret):
        self.ret = ret
        return ret


class FrameInspectInit:
    def __init__(self, x, bad=False):
        self.x = x
        f = sys._getframe()
        self.seen_x = f.f_locals["x"]
        if bad:
            return 123


class RaiseInit:
    def __init__(self, x):
        if x < 0:
            raise ValueError("neg")
        self.x = x


del_calls = []


class FinalizerTracked:
    def __init__(self, x):
        self.x = x

    def __del__(self):
        del_calls.append("del")


class LoopCalleeObj:
    def __init__(self, scale):
        self.scale = scale

    def sum_to(self, n):
        s = 0
        for i in range(n):
            s += i
        return s * self.scale

    def sum_with_frame(self, n):
        f = sys._getframe()
        s = 0
        for i in range(n):
            s += i
        return s + f.f_locals["n"]


class UserIter:
    def __init__(self, n):
        self.i = 0
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.i >= self.n:
            raise StopIteration
        v = self.i
        self.i += 1
        return v


class FixedCM:
    def __init__(self):
        self.entered = 0
        self.exited = 0

    def __enter__(self):
        self.entered += 1
        return self

    def __exit__(self, exc_type, exc_val, exc_tb):
        self.exited += 1
        return False


def test_constructors_and_loop_callees():
    # Plain constructor loop + default args
    acc = 0
    for i in range(50):
        p = Pair(i, i + 1)
        acc += p.x + p.y
    assert acc == sum(2 * i + 1 for i in range(50))

    p_def = Pair(3)
    assert (p_def.x, p_def.y) == (3, 10)

    # Rebinding self in __init__ still returns allocated instance
    r = RebindSelfInit(99)
    assert isinstance(r, RebindSelfInit)
    assert r.v == 99

    # Loop-bearing __init__ inside caller for-loop
    loop_totals = [LoopInit(i).total for i in range(6)]
    assert loop_totals == [0, 0, 1, 3, 6, 10]

    # Non-None __init__ return raises exact CPython TypeError
    for bad_val, type_name in [(42, "int"), ("abc", "str"), (False, "bool")]:
        try:
            BadReturnInit(bad_val)
            assert False
        except TypeError as e:
            assert str(e) == f"__init__() should return None, not '{type_name}'"

    # Constructor with materialized vm_frame_caches (sys._getframe)
    fi = FrameInspectInit(7)
    assert (fi.x, fi.seen_x) == (7, 7)
    try:
        FrameInspectInit(7, True)
        assert False
    except TypeError as e:
        assert str(e) == "__init__() should return None, not 'int'"

    # Exception raised inside __init__
    try:
        RaiseInit(-1)
        assert False
    except ValueError as e:
        assert str(e) == "neg"

    # UnboundLocalError in constructor arg must NOT construct/finalize instance
    del_calls.clear()

    def unbound_ctor_arg():
        if False:
            missing = 1
        return FinalizerTracked(missing)

    try:
        unbound_ctor_arg()
        assert False
    except UnboundLocalError:
        pass
    assert del_calls == []

    # Loop-bearing callee inside caller loops (range + UserIter to exercise iter_next_cache)
    lo = LoopCalleeObj(2)
    outer_sum = 0
    for k in range(10):
        outer_sum += lo.sum_to(k)
    assert outer_sum == sum(2 * (k * (k - 1) // 2) for k in range(10))

    user_iter_sum = 0
    for k in UserIter(6):
        user_iter_sum += lo.sum_to(k)
    assert user_iter_sum == sum(2 * (k * (k - 1) // 2) for k in range(6))

    frame_loop_sum = 0
    for k in range(5):
        frame_loop_sum += lo.sum_with_frame(k)
    assert frame_loop_sum == sum((k * (k - 1) // 2) + k for k in range(5))

    # Context manager loop
    cm = FixedCM()
    for _ in range(20):
        with cm:
            pass
    assert (cm.entered, cm.exited) == (20, 20)


# ---------------------------------------------------------------------------
# 3. call4_local: CallMemo disabled bypass
# ---------------------------------------------------------------------------
def add4(a, b, c, d):
    return a + b + c + d


def test_call_memo_disabled_bypass():
    # Exceed 128 misses with unique tuples to disable adaptive memoization
    # and run through the disabled CallMemo bypass path.
    total = 0
    for i in range(250):
        total += add4(i, i + 1, i + 2, i + 3)
    expected = sum(4 * i + 6 for i in range(250))
    assert total == expected

    # After adaptive disable, tracing must still observe calls
    seen = []

    def tracer(frame, event, arg):
        if event == "call":
            seen.append(frame.f_code.co_name)
        return tracer

    sys.settrace(tracer)
    try:
        v = add4(1, 2, 3, 4)
    finally:
        sys.settrace(None)
    assert v == 10
    assert "add4" in seen

    # Wrong arity after adaptive disable
    try:
        add4(1, 2, 3)
        assert False
    except TypeError:
        pass

    # Transient non-int arg must not break a high-hit-rate memoized function
    def pure2(x, y):
        return x + y

    assert pure2("a", "b") == "ab"
    s = 0
    for _ in range(50):
        s += pure2(3, 4)
    assert s == 350

    # Local-bound CallMemo site (mirrors call4_local probe)
    def run_local(n):
        f = add4
        acc = 0
        for i in range(n):
            acc += f(i, 1, 2, 3)
        return acc

    assert run_local(200) == sum(i + 6 for i in range(200))


# ---------------------------------------------------------------------------
# 4. is_none: BinOpConst Is / IsNot fast path
# ---------------------------------------------------------------------------
def check_is_none(x):
    a = x is None
    b = x is not None
    return (a, b)


def check_is_const_edge_cases():
    assert check_is_none(None) == (True, False)
    for v in (0, 1, -1, False, True, "", "None", 0.0, -0.0, float("nan"), [], (), {}):
        assert check_is_none(v) == (False, True)

    # bool vs int (use exec under suppressed SyntaxWarning to exercise
    # BinOpConst with int/float constants cleanly with zero stderr noise)
    t = True
    f = False
    assert (t is True) is True
    assert (f is False) is True
    assert (t is False) is False
    assert (f is True) is False
    assert (t is not False) is True
    assert (f is not True) is True

    ns = {}
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", SyntaxWarning)
        exec(
            "def check_lit(t, f, pz, nz):\n"
            "    assert (t is 1) is False\n"
            "    assert (t is not 1) is True\n"
            "    assert (f is 0) is False\n"
            "    assert (f is not 0) is True\n"
            "    assert (nz is 0.0) is False\n"
            "    assert (nz is not 0.0) is True\n"
            "    assert (pz is -0.0) is False\n"
            "    assert (pz is not -0.0) is True\n",
            ns,
        )
    ns["check_lit"](True, False, 0.0, -0.0)

    # float 0.0 vs -0.0 and NaN
    pos_zero = 0.0
    neg_zero = -0.0
    assert (pos_zero is pos_zero) is True
    assert (neg_zero is pos_zero) is False
    assert (neg_zero is neg_zero) is True

    nan = float("nan")
    nan2 = float("nan")
    assert (nan is nan) is True
    assert (nan is not nan) is False
    assert (nan is nan2) is False
    assert (nan is None) is False
    assert (nan is not None) is True

    # Result stored and used in expressions
    vals = [None, 1, None, 2, None]
    flags = [v is None for v in vals]
    assert flags == [True, False, True, False, True]
    assert sum(1 for v in vals if (v is not None)) == 2

    # UnboundLocalError preserved on BinOpConst Is / IsNot
    def unbound_is_none():
        if False:
            x = 1
        return x is None

    def unbound_is_not_none():
        if False:
            x = 1
        return x is not None

    for fn in (unbound_is_none, unbound_is_not_none):
        try:
            fn()
            assert False
        except UnboundLocalError:
            pass


# ---------------------------------------------------------------------------
# 5. V18-W4: Direct InlineNativeStep (io.BytesIO / io.StringIO)
# ---------------------------------------------------------------------------
class SubBytesIO(io.BytesIO):
    def __init__(self, data):
        super().__init__(data)
        self.steps = 0

    def __next__(self):
        self.steps += 1
        return super().__next__()


def test_inline_native_step():
    payload = b"alpha\nbeta\ngamma\nlast"
    bio = io.BytesIO(payload)
    lines = [line for line in bio]
    assert lines == [b"alpha\n", b"beta\n", b"gamma\n", b"last"]
    assert list(io.BytesIO(b"")) == []

    # Closed mid-loop raises ValueError
    bio2 = io.BytesIO(b"a\nb\nc\n")
    got = []
    try:
        for line in bio2:
            got.append(line)
            bio2.close()
        assert False
    except ValueError:
        pass
    assert got == [b"a\n"]

    # StringIO iteration
    sio = io.StringIO("one\ntwo\n\u3042\n")
    assert [line for line in sio] == ["one\n", "two\n", "\u3042\n"]
    assert list(io.StringIO("")) == []

    # Subclass overriding __next__ falls back cleanly
    sub = SubBytesIO(b"x\ny\n")
    assert [line for line in sub] == [b"x\n", b"y\n"]
    assert sub.steps == 3


# ---------------------------------------------------------------------------
# 6. property_read & bytesio_ctor hot trims
# ---------------------------------------------------------------------------
class PropNode:
    def __init__(self, v, nxt=None):
        self._v = v
        self._nxt = nxt

    @property
    def val(self):
        return self._v

    @property
    def nxt(self):
        return self._nxt

    @property
    def boom(self):
        raise RuntimeError("prop boom")


def test_property_read_and_bytesio_ctor():
    node = PropNode(42)
    total = 0
    for _ in range(50):
        total += node.val
    assert total == 2100

    # dst == obj aliasing (o = o.nxt)
    n3 = PropNode(3, None)
    n2 = PropNode(2, n3)
    n1 = PropNode(1, n2)
    cur = n1
    seen_vals = []
    while cur is not None:
        seen_vals.append(cur.val)
        cur = cur.nxt
    assert seen_vals == [1, 2, 3]

    # Exception in property getter
    try:
        _ = node.boom
        assert False
    except RuntimeError as e:
        assert str(e) == "prop boom"

    # Property getter under sys.settrace (triggers trampoline fallback)
    traced = []

    def tracer(frame, event, arg):
        if event == "call":
            traced.append(frame.f_code.co_name)
        return tracer

    sys.settrace(tracer)
    try:
        assert node.val == 42
    finally:
        sys.settrace(None)
    assert "val" in traced

    # io.BytesIO via module CallMethod AND via local/global Call
    data = b"hello world"
    b1 = io.BytesIO(data)
    assert b1.getvalue() == data
    assert io.BytesIO().getvalue() == b""

    BytesIO = io.BytesIO
    b2 = BytesIO(data)
    assert b2.getvalue() == data
    assert BytesIO().getvalue() == b""

    try:
        io.BytesIO("not bytes")
        assert False
    except TypeError:
        pass


test_bound_method_dispatch()
test_constructors_and_loop_callees()
test_call_memo_disabled_bypass()
check_is_const_edge_cases()
test_inline_native_step()
test_property_read_and_bytesio_ctor()
print("ALL_V18_E3_PARITY_OK")
