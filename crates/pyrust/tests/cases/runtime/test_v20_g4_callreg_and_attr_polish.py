# CPython 3.12.3 parity suite for PyRust v20 Wave 2 Unit G4 (#4241):
#   1. CallReg 1-hop UserFunction dispatch: 0/1/2-arg, big-frame, global callee,
#      lambda, recursive self_bind, register aliasing (x = f(x), x = f(x, x),
#      f = f(f)), arity mismatch TypeError, default args & __defaults__ rebind,
#      unset local callee/arg UnboundLocalError (including left-to-right order
#      and unset arg with arity mismatch), try/except + RecursionError + exact
#      traceback line numbers, __code__ rebind, sys.settrace / sys.setprofile.
#   2. ClassAttr single-probe path: plain non-function class attrs (int, str,
#      None, bool, float, tuple, list, dict), mutation, deletion, instance
#      shadowing + unshadowing, base-class mutation, subclass override, data &
#      non-data descriptor override, regular / @classmethod / @staticmethod /
#      builtin class attrs, non-empty instance __dict__.
#   3. Outlined try_inline_property_self_attr & inline ReturnNone @property:
#      dict attr, __slots__ attr, polymorphic 2-class property, ReturnNone,
#      subclass inheritance, missing attr AttributeError, __code__ rebind,
#      sys._getframe(), sys.settrace / sys.setprofile.
#   4. Outlined BuiltinObject CallReg dispatch: io.BytesIO bound readinto/seek,
#      collections.deque bound append/popleft, bound generator send, plus
#      @dataclass default init, BoundMethod, and variadic UserFunction CallReg.

import collections
import dataclasses
import io
import sys
import traceback


# ── 1. CallReg 0/1/2-arg UserFunction calls ──────────────────────────────────


def f0():
    return 17


def f1(x):
    return x + 1


def f2(a, b):
    return a * 3 + b


def fbig(x):
    a = x + 1
    b = a + 2
    c = b + 3
    d = c + 4
    e = d + 5
    f = e + 6
    g = f + 7
    h = g + 8
    i = h + 9
    j = i + 10
    k = j + 11
    l = k + 12
    return a + b + c + d + e + f + g + h + i + j + k + l


def fg(x):
    return x * 2 + 1


def exercise_callreg_basic():
    fn0 = f0
    fn1 = f1
    fn2 = f2
    fnb = fbig
    lam1 = lambda v: v - 5
    lam2 = lambda a, b: (a, b)

    s0 = 0
    s1 = 0
    s2 = 0
    sb = 0
    sg = 0
    sl = 0
    for i in range(12):
        s0 += fn0()
        s1 += fn1(i)
        s2 += fn2(i, i + 1)
        sb += fnb(i)
        sg += fg(i)
        sl += lam1(i)
    assert s0 == 12 * 17
    assert s1 == sum(i + 1 for i in range(12))
    assert s2 == sum(i * 3 + i + 1 for i in range(12))
    assert sb == sum(fbig(i) for i in range(12))
    assert sg == sum(i * 2 + 1 for i in range(12))
    assert sl == sum(i - 5 for i in range(12))
    assert lam2(3, 4) == (3, 4)


exercise_callreg_basic()


# Register aliasing: x = f(x), x = f(x, x), f = f(f)
def exercise_callreg_aliasing():
    fn1 = f1
    fn2 = f2
    x = 5
    for _ in range(6):
        x = fn1(x)
    assert x == 11

    y = 2
    for _ in range(4):
        y = fn2(y, y)
    # 2 -> 8 -> 32 -> 128 -> 512
    assert y == 512

    def self_replace(v):
        return (v.__name__, 99)

    g = self_replace
    g = g(g)
    assert g == ("self_replace", 99)


exercise_callreg_aliasing()


# Recursive self-bound function via CallReg
def make_rec():
    def fact(n):
        if n <= 1:
            return 1
        return n * fact(n - 1)

    return fact


def exercise_recursive_callreg():
    rec = make_rec()
    assert rec(6) == 720
    assert rec(0) == 1


exercise_recursive_callreg()


# Default arguments and __defaults__ mutation
def with_defaults(a=10, b=20):
    return a * 100 + b


def exercise_defaults():
    fn = with_defaults
    assert fn() == 1020
    assert fn(3) == 320
    assert fn(3, 4) == 304

    with_defaults.__defaults__ = (7, 8)
    assert fn() == 708
    assert fn(2) == 208
    assert fn(2, 9) == 209
    with_defaults.__defaults__ = (10, 20)


exercise_defaults()


# Arity mismatches -> TypeError
def exercise_arity_errors():
    fn0 = f0
    fn1 = f1
    fn2 = f2
    bad_calls = [
        lambda: fn0(1),
        lambda: fn0(1, 2),
        lambda: fn1(),
        lambda: fn1(1, 2),
        lambda: fn2(),
        lambda: fn2(1),
    ]
    for c in bad_calls:
        try:
            c()
        except TypeError:
            pass
        else:
            raise AssertionError("expected TypeError")


exercise_arity_errors()


# Unset local callee and unset local arguments -> UnboundLocalError
def unset_callee():
    if False:
        fn = f0
    return fn()


def unset_arg0():
    fn = f1
    if False:
        x = 1
    return fn(x)


def unset_arg1():
    fn = f2
    a = 1
    if False:
        b = 2
    return fn(a, b)


def unset_both_args_left_to_right():
    fn = f2
    if False:
        first_missing = 1
        second_missing = 2
    return fn(first_missing, second_missing)


def unset_arg_with_arity_mismatch():
    fn = f0
    if False:
        missing_arg = 1
    return fn(missing_arg)


for bad_fn, expected_name in [
    (unset_callee, "fn"),
    (unset_arg0, "x"),
    (unset_arg1, "b"),
    (unset_both_args_left_to_right, "first_missing"),
    (unset_arg_with_arity_mismatch, "missing_arg"),
]:
    try:
        bad_fn()
    except UnboundLocalError as exc:
        assert expected_name in str(exc), (expected_name, str(exc))
    else:
        raise AssertionError(f"expected UnboundLocalError for {expected_name}")


# RecursionError (caught & uncaught) + traceback line accuracy
def boom(x):
    if x == 0:
        raise ValueError("zero-boom")
    return x


def exercise_try_and_traceback():
    fn = boom
    try:
        fn(0)
    except ValueError as exc:
        tb = traceback.extract_tb(exc.__traceback__)
        names = [frame.name for frame in tb]
        assert names == ["exercise_try_and_traceback", "boom"], names
    else:
        raise AssertionError("expected ValueError")

    def inf(n):
        return inf(n + 1)

    old_limit = sys.getrecursionlimit()
    sys.setrecursionlimit(80)
    try:
        try:
            inf(0)
        except RecursionError:
            pass
        else:
            raise AssertionError("expected RecursionError")
    finally:
        sys.setrecursionlimit(old_limit)


exercise_try_and_traceback()


# __code__ rebind on CallReg target
def rebind_a(x):
    return x + 10


def rebind_b(x):
    return x * 10


def exercise_code_rebind():
    fn = rebind_a
    assert [fn(i) for i in range(4)] == [10, 11, 12, 13]
    rebind_a.__code__ = rebind_b.__code__
    assert [fn(i) for i in range(4)] == [0, 10, 20, 30]


exercise_code_rebind()


# sys.settrace and sys.setprofile hook visibility for CallReg
def exercise_hooks():
    fn0 = f0
    fn1 = f1
    fn2 = f2

    trace_events = []

    def tracer(frame, event, arg):
        if frame.f_code.co_name in ("f0", "f1", "f2"):
            trace_events.append((event, frame.f_code.co_name, arg))
        return tracer

    sys.settrace(tracer)
    try:
        r0 = fn0()
        r1 = fn1(4)
        r2 = fn2(2, 5)
    finally:
        sys.settrace(None)
    assert (r0, r1, r2) == (17, 5, 11)
    assert ("call", "f0", None) in trace_events
    assert ("return", "f0", 17) in trace_events
    assert ("call", "f1", None) in trace_events
    assert ("return", "f1", 5) in trace_events
    assert ("call", "f2", None) in trace_events
    assert ("return", "f2", 11) in trace_events

    prof_events = []

    def profiler(frame, event, arg):
        if frame.f_code.co_name in ("f0", "f1", "f2"):
            prof_events.append((event, frame.f_code.co_name, arg))

    sys.setprofile(profiler)
    try:
        p0 = fn0()
        p1 = fn1(9)
        p2 = fn2(3, 1)
    finally:
        sys.setprofile(None)
    assert (p0, p1, p2) == (17, 10, 10)
    assert ("call", "f0", None) in prof_events
    assert ("return", "f0", 17) in prof_events
    assert ("call", "f1", None) in prof_events
    assert ("return", "f1", 10) in prof_events
    assert ("call", "f2", None) in prof_events
    assert ("return", "f2", 10) in prof_events


exercise_hooks()


# ── 2. ClassAttr single-probe & cache invalidation ───────────────────────────


class BaseAttr:
    k_int = 42
    k_sso = "hi"
    k_heap = "a_longer_heap_allocated_string_value_for_cache_test"
    k_none = None
    k_bool = True
    k_float = 3.25
    k_tuple = (1, 2, 3)
    k_list = [10, 20]
    k_dict = {"a": 1}

    def reg_method(self, x):
        return (self, x)

    @classmethod
    def cls_method(cls, x):
        return (cls.__name__, x)

    @staticmethod
    def static_method(x):
        return x * 2


class SubAttr(BaseAttr):
    pass


def read_k(obj):
    return obj.k_int


def exercise_class_attr():
    a = BaseAttr()
    b = BaseAttr()
    b.other = 999  # non-empty instance __dict__

    # Warm and hit ClassAttr cache for plain values
    for _ in range(6):
        assert read_k(a) == 42
        assert read_k(b) == 42
        assert a.k_sso == "hi"
        assert a.k_heap == "a_longer_heap_allocated_string_value_for_cache_test"
        assert a.k_none is None
        assert a.k_bool is True
        assert a.k_float == 3.25
        assert a.k_tuple == (1, 2, 3)
        assert a.k_list == [10, 20]
        assert a.k_dict == {"a": 1}

    # Method / classmethod / staticmethod binding via ClassAttr GetAttr
    for _ in range(4):
        rm = a.reg_method
        assert rm(5) == (a, 5)
        cm = a.cls_method
        assert cm(6) == ("BaseAttr", 6)
        sm = a.static_method
        assert sm(7) == 14

    # Instance shadow + unshadow
    a.k_int = 123
    assert read_k(a) == 123
    assert read_k(b) == 42
    del a.k_int
    assert read_k(a) == 42

    # Class mutation
    BaseAttr.k_int = 99
    assert read_k(a) == 99
    assert read_k(b) == 99

    # Subclass inherits + base mutation + subclass override
    s = SubAttr()
    for _ in range(4):
        assert s.k_int == 99
    BaseAttr.k_int = 77
    assert s.k_int == 77
    SubAttr.k_int = 88
    assert s.k_int == 88
    assert a.k_int == 77
    del SubAttr.k_int
    assert s.k_int == 77

    # Descriptor override on class after plain ClassAttr cache fill
    class DataDescr:
        def __get__(self, inst, owner=None):
            return 555

        def __set__(self, inst, val):
            pass

    class NonDataDescr:
        def __get__(self, inst, owner=None):
            return 444

    BaseAttr.k_int = NonDataDescr()
    assert read_k(a) == 444
    a.k_int = 333
    assert read_k(a) == 333  # instance dict wins over non-data descriptor
    BaseAttr.k_int = DataDescr()
    assert read_k(a) == 555  # data descriptor wins over instance dict
    del a.__dict__["k_int"]

    # Deletion -> AttributeError
    del BaseAttr.k_int
    try:
        read_k(a)
    except AttributeError:
        pass
    else:
        raise AssertionError("expected AttributeError after del BaseAttr.k_int")


exercise_class_attr()


# ── 3. @property inline self-attr (outlined) & ReturnNone ────────────────────


class PropDict:
    def __init__(self, x):
        self._x = x

    @property
    def x(self):
        return self._x

    @property
    def nothing(self):
        return None

    @property
    def caller_name(self):
        return sys._getframe(1).f_code.co_name


class PropSlot:
    __slots__ = ("_x",)

    def __init__(self, x):
        self._x = x

    @property
    def x(self):
        return self._x


class PropSub(PropDict):
    pass


class PropPolyA:
    def __init__(self, v):
        self._v = v


class PropPolyB:
    __slots__ = ("_v",)

    def __init__(self, v):
        self._v = v


def shared_get_v(self):
    return self._v


PropPolyA.v = property(shared_get_v)
PropPolyB.v = property(shared_get_v)


def read_prop_x(obj):
    return obj.x


def read_prop_none(obj):
    return obj.nothing


def exercise_properties():
    pd = PropDict(10)
    ps = PropSlot(20)
    sub = PropSub(30)

    # Warm both outer PropertyGet cache and inner fget attr_cache[0]
    for i in range(6):
        pd._x = i
        assert read_prop_x(pd) == i
        assert read_prop_none(pd) is None
        ps._x = i + 100
        assert ps.x == i + 100
        assert sub.x == 30

    # Polymorphic inner self-attr getter (Dict + Slot shapes)
    pa = PropPolyA(7)
    pb = PropPolyB(8)
    for _ in range(5):
        assert pa.v == 7
        assert pb.v == 8

    # Missing backing attribute raises AttributeError
    del pd._x
    try:
        read_prop_x(pd)
    except AttributeError:
        pass
    else:
        raise AssertionError("expected AttributeError for deleted _x")
    pd._x = 42
    assert read_prop_x(pd) == 42

    # sys._getframe() inside property sees caller frame
    assert pd.caller_name == "exercise_properties"

    # Rebinding fget.__code__ invalidates inline getter
    def alt_getter(self):
        return self._x + 1000

    PropDict.x.fget.__code__ = alt_getter.__code__
    assert read_prop_x(pd) == 1042

    # Trace/profile hooks observe property getter frames
    seen = []

    def prof(frame, event, arg):
        if frame.f_code.co_name in ("x", "nothing"):
            seen.append((event, frame.f_code.co_name))

    sys.setprofile(prof)
    try:
        assert ps.x == 105
        assert read_prop_none(pd) is None
    finally:
        sys.setprofile(None)
    assert ("call", "x") in seen
    assert ("return", "x") in seen
    assert ("call", "nothing") in seen
    assert ("return", "nothing") in seen


exercise_properties()


# ── 4. Outlined BuiltinObject & remaining CallReg targets ────────────────────


def exercise_builtin_objects_and_callreg_other():
    # io.BytesIO bound readinto / seek
    bio = io.BytesIO(b"abcdefghij" * 4)
    buf = bytearray(10)
    readinto = bio.readinto
    seek = bio.seek
    for _ in range(5):
        assert seek(0) == 0
        n = readinto(buf)
        assert n == 10
        assert bytes(buf) == b"abcdefghij"

    # Error cases on bound BytesIO methods
    try:
        readinto(123)
    except TypeError:
        pass
    else:
        raise AssertionError("expected TypeError for readinto(123)")
    bio.close()
    try:
        seek(0)
    except ValueError:
        pass
    else:
        raise AssertionError("expected ValueError on closed BytesIO")

    # collections.deque bound append / popleft
    dq = collections.deque()
    ap = dq.append
    pl = dq.popleft
    for i in range(10):
        ap(i)
    out = [pl() for _ in range(10)]
    assert out == list(range(10))
    try:
        pl()
    except IndexError:
        pass
    else:
        raise AssertionError("expected IndexError on empty deque.popleft()")

    # Bound generator send via CallReg (with aliasing v = send(v))
    def gen():
        x = yield 1
        y = yield x + 10
        return y * 2

    g = gen()
    send = g.send
    v = None
    v = send(v)
    assert v == 1
    v = send(v)
    assert v == 11
    try:
        send(v)
    except StopIteration as stop:
        assert stop.value == 22
    else:
        raise AssertionError("expected StopIteration")

    # @dataclass default init via CallReg
    @dataclasses.dataclass
    class Point:
        x: int = 1
        y: int = 2

    cls_p = Point
    pts = [cls_p(i, i + 1) for i in range(5)]
    assert [(p.x, p.y) for p in pts] == [(i, i + 1) for i in range(5)]
    assert cls_p() == Point(1, 2)

    # BoundMethod and variadic UserFunction via CallReg
    class Acc:
        def __init__(self, base):
            self.base = base

        def add(self, a, b):
            return self.base + a + b

    acc = Acc(100)
    bm = acc.add
    assert [bm(i, i * 2) for i in range(4)] == [100, 103, 106, 109]

    def var_fn(*args):
        return args

    vf = var_fn
    assert vf() == ()
    assert vf(1) == (1,)
    assert vf(1, 2) == (1, 2)


exercise_builtin_objects_and_callreg_other()

print("v20_g4_ok")
