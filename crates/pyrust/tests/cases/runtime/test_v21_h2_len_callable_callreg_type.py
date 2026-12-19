# CPython 3.12.3 parity suite for PyRust Mini-v21 Unit H2 (#4249):
#   1. Split `try_direct_builtin_len` (inline list fast-path + nonlist helper)
#      and compact `CallGlobalUnary` tag dispatch
#   2. Cached `PyClass` `"__call__"` MRO presence in bits 6-7 of `isinstance_plan_cache`
#   3. 1-arg `CallReg` `PyClass` fast arm (`ty = type; ty(x)`, `s = str; s(x)`, `b = bool; b(x)`)

import builtins
import collections
import sys
import types


# ── 1. len() parity ──────────────────────────────────────────────────────────


def test_len_containers_and_subclasses():
    # Exact lists (hot inline TAG_LIST path)
    xs = []
    assert len(xs) == 0
    for i in range(1, 20):
        xs.append(i)
        assert len(xs) == i
    assert len([1, 2, 3]) == 3

    # List subclass is PyInstance (NOT TAG_LIST): inherited and overridden __len__
    class PlainListSub(list):
        pass

    class CustomLenList(list):
        def __len__(self):
            return super().__len__() * 10 + 7

    class BadLenList(list):
        def __len__(self):
            return -1

    pls = PlainListSub([1, 2, 3])
    assert len(pls) == 3
    cll = CustomLenList([1, 2, 3])
    assert len(cll) == 37
    try:
        len(BadLenList([1]))
        assert False, "expected ValueError"
    except ValueError:
        pass

    # Strings: empty, ASCII, multi-byte UTF-8, astral plane, lone surrogates, str subclass
    assert len("") == 0
    assert len("abcdef") == 6
    assert len("こんにちは") == 5
    assert len("a🚀b🎉") == 4
    assert len("\ud800\udfff") == 2

    class StrSub(str):
        def __len__(self):
            return 99

    assert len(StrSub("hi")) == 99

    # Tuples (0, 1, 2, 3, 4+ elements and subclass)
    assert len(()) == 0
    assert len((1,)) == 1
    assert len((1, 2)) == 2
    assert len((1, 2, 3)) == 3
    assert len((1, 2, 3, 4, 5)) == 5

    class TupleSub(tuple):
        def __len__(self):
            return 42

    assert len(TupleSub((1, 2))) == 42

    # Bytes, bytearray, dict (+ views), set, frozenset
    assert len(b"") == 0
    assert len(b"xyz") == 3
    assert len(bytearray(b"hello")) == 5
    d = {"a": 1, "b": 2}
    assert len(d) == 2
    assert len(d.keys()) == 2
    assert len(d.values()) == 2
    assert len(d.items()) == 2
    assert len({1, 2, 3}) == 3
    assert len(frozenset([1, 2, 3, 4])) == 4

    # Range: small, negative step, empty, and BigRange OverflowError
    assert len(range(0)) == 0
    assert len(range(10)) == 10
    assert len(range(10, 0, -2)) == 5
    assert len(range(5, 1, 1)) == 0
    big_r = range(0, 1 << 80)
    try:
        len(big_r)
        assert False, "expected OverflowError for huge range"
    except OverflowError:
        pass

    # collections.deque (exact + subclass override)
    dq = collections.deque([1, 2, 3, 4])
    assert len(dq) == 4
    dq.popleft()
    assert len(dq) == 3

    class DequeSub(collections.deque):
        def __len__(self):
            return 123

    assert len(DequeSub([1, 2])) == 123

    # MappingProxyType (dict proxy + class __dict__ proxy)
    mp = types.MappingProxyType(d)
    assert len(mp) == 2
    d["c"] = 3
    assert len(mp) == 3

    class ProxyHolder:
        x = 1

    assert len(ProxyHolder.__dict__) == len(dict(ProxyHolder.__dict__))

    # memoryview (live, sliced, and released)
    mv = memoryview(b"abcdef")
    assert len(mv) == 6
    assert len(mv[1:4]) == 3
    mv.release()
    try:
        len(mv)
        assert False, "expected ValueError on released memoryview"
    except ValueError:
        pass


def test_len_custom_errors_and_shadowing():
    class NegLen:
        def __len__(self):
            return -5

    class NonIntLen:
        def __len__(self):
            return "3"

    class OverflowLen:
        def __len__(self):
            return 1 << 100

    class RaisingLen:
        def __len__(self):
            raise RuntimeError("boom-len")

    for obj, exc_type in [
        (NegLen(), ValueError),
        (NonIntLen(), TypeError),
        (OverflowLen(), OverflowError),
        (RaisingLen(), RuntimeError),
        (42, TypeError),
        (None, TypeError),
    ]:
        try:
            len(obj)
            assert False, f"expected {exc_type.__name__} for {obj!r}"
        except exc_type:
            pass

    # Local shadowing of len
    def shadowed_local():
        len = lambda x: 777
        return len([1, 2, 3])

    assert shadowed_local() == 777

    # Indirect call via local variable (CallReg -> try_direct_unary_builtin_call)
    fn = len
    assert fn([1, 2, 3, 4]) == 4
    assert fn("hello") == 5
    assert fn((1, 2)) == 2


def test_len_global_shadow_and_profile():
    # Global shadow & restore
    global len
    orig = builtins.len
    try:
        len = lambda x: -999
        assert len([1, 2]) == -999
    finally:
        del len
    assert len([1, 2]) == 2
    assert len is orig

    # sys.setprofile must observe c_call/c_return even for len(list)
    events = []

    def prof(frame, event, arg):
        if event in ("c_call", "c_return"):
            events.append((event, getattr(arg, "__name__", None)))

    xs = [1, 2, 3]
    sys.setprofile(prof)
    try:
        n = len(xs)
    finally:
        sys.setprofile(None)
    assert n == 3
    assert ("c_call", "len") in events
    assert ("c_return", "len") in events


# ── 2. callable(inst) cached PyClass __call__ bits parity ────────────────────


def test_callable_instance_cache_and_mutations():
    class Plain:
        pass

    class CallableCls:
        def __call__(self, x):
            return x + 1

    p = Plain()
    c = CallableCls()

    # Warm the cache via hot loops (both CallGlobalUnary and indirect CallReg/builtins.callable)
    c_fn = callable
    for _ in range(10):
        assert callable(p) is False
        assert c_fn(p) is False
        assert builtins.callable(p) is False
        assert callable(c) is True
        assert c_fn(c) is True
        assert builtins.callable(c) is True

    # Instance attribute __call__ MUST NEVER make the instance callable
    p.__call__ = lambda: 42
    for _ in range(5):
        assert callable(p) is False
        assert c_fn(p) is False
        assert builtins.callable(p) is False

    # Dynamic C.__call__ = fn and del C.__call__ immediately invalidate cache
    Plain.__call__ = lambda self: 10
    assert callable(p) is True
    assert c_fn(p) is True
    assert builtins.callable(p) is True

    del Plain.__call__
    assert callable(p) is False
    assert c_fn(p) is False
    assert builtins.callable(p) is False

    # Setting C.__call__ = None still makes callable(inst) True in CPython 3.12
    Plain.__call__ = None
    assert callable(p) is True
    del Plain.__call__
    assert callable(p) is False

    # Base class mutation propagates to already-warmed subclass cache
    class Base:
        pass

    class Sub(Base):
        pass

    sub = Sub()
    assert callable(sub) is False
    assert isinstance(sub, Base) is True
    assert issubclass(Sub, Base) is True
    assert callable(sub) is False

    Base.__call__ = lambda self: 99
    assert callable(sub) is True
    assert isinstance(sub, Base) is True
    assert issubclass(Sub, Base) is True
    assert callable(sub) is True

    del Base.__call__
    assert callable(sub) is False

    # Multiple-inheritance / diamond MRO mutation immediately updates callable(inst)
    class MixinA:
        pass

    class MixinB:
        pass

    class Combined(MixinA, MixinB):
        pass

    comb = Combined()
    assert callable(comb) is False
    MixinB.__call__ = lambda self: 1
    assert callable(comb) is True
    del MixinB.__call__
    assert callable(comb) is False

    # o.__class__ reassignment immediately reflects the target class
    class SwapA:
        pass

    class SwapB:
        def __call__(self):
            return 2

    sw = SwapA()
    assert callable(sw) is False
    sw.__class__ = SwapB
    assert callable(sw) is True
    sw.__class__ = SwapA
    assert callable(sw) is False


def test_callable_profile_hook():
    class NoCall:
        pass

    o = NoCall()
    assert callable(o) is False  # warm cache first

    events = []

    def prof(frame, event, arg):
        if event in ("c_call", "c_return"):
            events.append((event, getattr(arg, "__name__", None)))

    sys.setprofile(prof)
    try:
        r = callable(o)
    finally:
        sys.setprofile(None)
    assert r is False
    assert ("c_call", "callable") in events
    assert ("c_return", "callable") in events


# ── 3. 1-arg CallReg PyClass fast arm parity ─────────────────────────────────


def test_call_reg_type_str_bool_parity():
    class IntSub(int):
        pass

    class StrSub(str):
        def __str__(self):
            return "custom-str-sub"

    class UserObj:
        def __str__(self):
            return "user-str"

        def __bool__(self):
            return False

    ty = type
    I = int
    S = str
    B = bool

    # Warm loop with local type / str / bool in CallReg
    samples = [
        (0, int),
        (1 << 80, int),
        (True, bool),
        (None, type(None)),
        (3.5, float),
        ("abc", str),
        ([1, 2], list),
        ((1, 2), tuple),
        ({"a": 1}, dict),
        ({1}, set),
        (b"xy", bytes),
        (range(3), range),
        (IntSub(5), IntSub),
        (UserObj(), UserObj),
        (UserObj, type),
        (len, type(len)),
    ]
    for _ in range(5):
        for val, expected in samples:
            assert ty(val) is expected

    # type_is_local semantics (bool and IntSub must NOT be `is int`)
    assert (ty(42) is I) is True
    assert (ty(True) is I) is False
    assert (ty(IntSub(1)) is I) is False
    assert (ty("x") is S) is True
    assert (ty(StrSub("x")) is S) is False

    # Local str(x) via CallReg: exact primitives fast path + subclass/custom fallback
    s_fn = str
    assert s_fn(0) == "0"
    assert s_fn(-123456) == "-123456"
    assert s_fn(1 << 80) == str(1 << 80)
    assert s_fn(True) == "True"
    assert s_fn(False) == "False"
    assert s_fn(None) == "None"
    assert s_fn("hello") == "hello"
    assert s_fn(StrSub("ignored")) == "custom-str-sub"
    assert s_fn(UserObj()) == "user-str"

    # Local bool(x) via CallReg: exact primitives + containers + custom __bool__
    b_fn = bool
    assert b_fn(0) is False
    assert b_fn(1) is True
    assert b_fn(False) is False
    assert b_fn(True) is True
    assert b_fn(None) is False
    assert b_fn(0.0) is False
    assert b_fn(1.5) is True
    assert b_fn("") is False
    assert b_fn("a") is True
    assert b_fn([]) is False
    assert b_fn([0]) is True
    assert b_fn(()) is False
    assert b_fn((0,)) is True
    assert b_fn({}) is False
    assert b_fn({"a": 1}) is True
    assert b_fn(set()) is False
    assert b_fn({0}) is True
    assert b_fn(UserObj()) is False


def test_call_reg_type_aliasing_and_edge_cases():
    # dst == func aliasing: ty = ty(x)
    ty = type
    ty = ty(123)
    assert ty is int

    # dst == arg0 aliasing: x = ty(x)
    ty = type
    x = "hello"
    x = ty(x)
    assert x is str

    # func == arg0 and dst == func == arg0 aliasing: ty(ty) and ty = ty(ty)
    ty = type
    assert ty(ty) is type
    ty = ty(ty)
    assert ty is type

    # Unbound local arg0 must raise UnboundLocalError (not leak sentinel or crash)
    def unbound_arg():
        ty = type
        if False:
            missing = 1
        return ty(missing)

    try:
        unbound_arg()
        assert False, "expected UnboundLocalError"
    except UnboundLocalError:
        pass

    # type subclass must NOT hit canonical type fast path
    class MyType(type):
        def __new__(mcls, arg):
            return ("mytype", arg)

    mt = MyType
    assert mt(123) == ("mytype", 123)

    # 3-arg type(name, bases, ns) via local ty
    ty = type
    Dyn = ty("Dyn", (), {"k": 99})
    assert Dyn.__name__ == "Dyn"
    assert Dyn.k == 99
    assert ty(Dyn()) is Dyn

    # 0-arg and 2-arg type() via local ty must raise TypeError
    for bad in (lambda: ty(), lambda: ty(1, 2)):
        try:
            bad()
            assert False, "expected TypeError"
        except TypeError:
            pass

    # Local 1-arg user class construction (must miss canonical type fast path cleanly)
    class Box:
        def __init__(self, v):
            self.v = v

    cls = Box
    b = cls(55)
    assert isinstance(b, Box) and b.v == 55


def test_call_reg_type_profile_and_trace():
    class ProfiledObj:
        def __str__(self):
            return "prof-str"

        def __bool__(self):
            return True

    prof_events = []

    def prof(frame, event, arg):
        if event in ("call", "return"):
            prof_events.append((event, frame.f_code.co_name))
        elif event in ("c_call", "c_return"):
            prof_events.append((event, getattr(arg, "__name__", None)))

    ty = type
    s_fn = str
    b_fn = bool
    obj = ProfiledObj()
    sys.setprofile(prof)
    try:
        t = ty(42)
        s1 = s_fn(123)
        s2 = s_fn(obj)
        b1 = b_fn(obj)
    finally:
        sys.setprofile(None)
    assert t is int
    assert s1 == "123"
    assert s2 == "prof-str"
    assert b1 is True
    assert ("c_call", "type") not in prof_events
    assert ("call", "__str__") in prof_events
    assert ("return", "__str__") in prof_events
    assert ("call", "__bool__") in prof_events
    assert ("return", "__bool__") in prof_events

    trace_lines = []

    def tracer(frame, event, arg):
        if event == "line":
            trace_lines.append(frame.f_lineno)
        return tracer

    def traced_fn():
        ty = type
        a = ty(1)
        b = ty("x")
        return a, b

    sys.settrace(tracer)
    try:
        res = traced_fn()
    finally:
        sys.settrace(None)
    assert res == (int, str)
    assert len(trace_lines) >= 3


test_len_containers_and_subclasses()
test_len_custom_errors_and_shadowing()
test_len_global_shadow_and_profile()
test_callable_instance_cache_and_mutations()
test_callable_profile_hook()
test_call_reg_type_str_bool_parity()
test_call_reg_type_aliasing_and_edge_cases()
test_call_reg_type_profile_and_trace()
print("ALL V21 H2 TESTS PASSED")
