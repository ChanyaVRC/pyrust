"""CPython 3.12.3 parity tests for v14 Unit A7 (#4144):
trampoline uninit arena writes, field-wise TrampFrame/VmFrameView push/pop,
and positional *args trampoline with CPython tuple-identity parity."""

import sys
import traceback
import types


# ── 1. *args tuple identity parity (0, 1, 2, 3, 4, 8 args) ──────────────────

EMPTY = ()


def star_id(*a):
    return a


def test_star_tuple_identity():
    # Empty tuple singleton: f() is f() is ()
    t0a = star_id()
    t0b = star_id()
    assert t0a == EMPTY
    assert t0a is t0b
    assert t0a is EMPTY

    # Non-empty tuples: every call produces a distinct tuple object
    for args in [
        (1,),
        (1, 2),
        (1, 2, 3),
        (1, 2, 3, 4),
        (1, 2, 3, 4, 5, 6, 7, 8),
        ("alpha", [1, 2], {"k": "v"}),
    ]:
        if len(args) == 1:
            r1 = star_id(args[0])
            r2 = star_id(args[0])
        elif len(args) == 2:
            r1 = star_id(args[0], args[1])
            r2 = star_id(args[0], args[1])
        elif len(args) == 3:
            r1 = star_id(args[0], args[1], args[2])
            r2 = star_id(args[0], args[1], args[2])
        elif len(args) == 4:
            r1 = star_id(args[0], args[1], args[2], args[3])
            r2 = star_id(args[0], args[1], args[2], args[3])
        else:
            r1 = star_id(
                args[0], args[1], args[2], args[3],
                args[4], args[5], args[6], args[7],
            )
            r2 = star_id(
                args[0], args[1], args[2], args[3],
                args[4], args[5], args[6], args[7],
            )
        assert r1 == args
        assert r2 == args
        assert r1 is not r2, f"duplicate tuple identity for len={len(args)}"

    # Repeated calls in a tight loop keep identity semantics intact
    seen_ids = set()
    for i in range(10):
        t0 = star_id()
        assert t0 is EMPTY
        t1 = star_id(i)
        t2 = star_id(i, i + 1)
        t3 = star_id(i, i + 1, i + 2)
        t4 = star_id(i, i + 1, i + 2, i + 3)
        assert t1 == (i,)
        assert t2 == (i, i + 1)
        assert t3 == (i, i + 1, i + 2)
        assert t4 == (i, i + 1, i + 2, i + 3)
        assert t1 is not star_id(i)
        assert t2 is not star_id(i, i + 1)
        assert t3 is not star_id(i, i + 1, i + 2)
        assert t4 is not star_id(i, i + 1, i + 2, i + 3)
        seen_ids.add(id(t2))
    assert len(seen_ids) >= 2
    print("star_tuple_identity ok")


# ── 2. Fixed params + defaults + *rest + __defaults__ mutation/deletion ─────

def test_fixed_defaults_and_star():
    def f(a, b=10, *rest):
        return (a, b, rest)

    # 0 args -> TypeError
    try:
        f()
        assert False, "expected TypeError"
    except TypeError as e:
        assert "missing 1 required positional argument: 'a'" in str(e)

    assert f(1) == (1, 10, ())
    assert f(1)[2] is EMPTY
    assert f(1, 2) == (1, 2, ())
    assert f(1, 2)[2] is EMPTY
    assert f(1, 2, 3) == (1, 2, (3,))
    assert f(1, 2, 3)[2] is not f(1, 2, 3)[2]
    assert f(1, 2, 3, 4, 5) == (1, 2, (3, 4, 5))

    # Mutate __defaults__ -> (99,)
    f.__defaults__ = (99,)
    assert f(1) == (1, 99, ())
    assert f(1, 2) == (1, 2, ())
    assert f(1, 2, 3, 4) == (1, 2, (3, 4))

    # Expand __defaults__ -> (7, 8) so 0 args now succeeds
    f.__defaults__ = (7, 8)
    assert f() == (7, 8, ())
    assert f(5) == (5, 8, ())
    assert f(5, 6, 7) == (5, 6, (7,))

    # Clear __defaults__ = None -> 1 arg now raises TypeError
    f.__defaults__ = None
    assert f(1, 2) == (1, 2, ())
    assert f(1, 2, 3) == (1, 2, (3,))
    try:
        f(1)
        assert False, "expected TypeError after __defaults__ = None"
    except TypeError as e:
        assert "missing 1 required positional argument: 'b'" in str(e)

    # Restore then delete __defaults__
    f.__defaults__ = (42,)
    assert f(1) == (1, 42, ())
    del f.__defaults__
    try:
        f(1)
        assert False, "expected TypeError after del __defaults__"
    except TypeError as e:
        assert "missing 1 required positional argument: 'b'" in str(e)

    # Mutable default object identity preserved across trampoline calls
    def g(a, b=[], *rest):
        b.append(a)
        return (b, rest)

    r1, rest1 = g(1)
    r2, rest2 = g(2)
    assert r1 is r2
    assert r1 == [1, 2]
    assert rest1 is EMPTY and rest2 is EMPTY

    # Plain (non-varargs) function __defaults__ mutation parity
    def plain(a, b=10):
        return (a, b)

    assert plain(1) == (1, 10)
    plain.__defaults__ = (77,)
    assert plain(1) == (1, 77)
    plain.__defaults__ = None
    try:
        plain(1)
        assert False
    except TypeError:
        pass
    print("fixed_defaults_and_star ok")


# ── 3. Method *args, nfixed=0 methods, bound methods, with __exit__, props ──

class VarMethods:
    def __init__(self, tag):
        self.tag = tag

    def m(self, a, *rest):
        return (self.tag, a, rest)

    def m_def(self, a=5, *rest):
        return (self.tag, a, rest)

    def m_only_star(*args):
        return args

    def __add__(self, *args):
        return (self.tag, args)

    @property
    def prop_self_star(self, *args):
        return (self.tag, args)

    @property
    def prop_only_star(*args):
        return args


class VarCM:
    def __init__(self):
        self.events = []

    def __enter__(self):
        self.events.append("enter")
        return self

    def __exit__(self, *args):
        self.events.append(("exit", len(args), args[0]))
        return False


def test_method_varargs():
    c = VarMethods("vm")
    # Missing required arg `a`
    try:
        c.m()
        assert False
    except TypeError as e:
        assert "missing 1 required positional argument: 'a'" in str(e)

    assert c.m(1) == ("vm", 1, ())
    assert c.m(1)[2] is EMPTY
    assert c.m(1, 2) == ("vm", 1, (2,))
    assert c.m(1, 2, 3) == ("vm", 1, (2, 3))
    assert c.m(1, 2, 3, 4, 5) == ("vm", 1, (2, 3, 4, 5))
    assert c.m(1, 2)[2] is not c.m(1, 2)[2]

    # Bound method
    bm = c.m
    assert bm(1) == ("vm", 1, ())
    assert bm(1, 2, 3) == ("vm", 1, (2, 3))
    assert bm(1, 2, 3, 4, 5) == ("vm", 1, (2, 3, 4, 5))
    assert bm(1, 2)[2] is not bm(1, 2)[2]
    try:
        bm()
        assert False
    except TypeError:
        pass

    # Unbound class method call Base.m(c, ...)
    assert VarMethods.m(c, 1, 2, 3) == ("vm", 1, (2, 3))

    # Defaulted method + *rest
    assert c.m_def() == ("vm", 5, ())
    assert c.m_def(9) == ("vm", 9, ())
    assert c.m_def(9, 10, 11) == ("vm", 9, (10, 11))

    # nfixed == 0 method (self lands at args[0])
    t1 = c.m_only_star()
    t1b = c.m_only_star()
    assert t1 == (c,) and t1 is not t1b
    t2 = c.m_only_star(1)
    assert t2 == (c, 1) and t2 is not c.m_only_star(1)
    t3 = c.m_only_star(1, 2)
    assert t3 == (c, 1, 2) and t3 is not c.m_only_star(1, 2)
    t5 = c.m_only_star(1, 2, 3, 4)
    assert t5 == (c, 1, 2, 3, 4) and t5 is not c.m_only_star(1, 2, 3, 4)

    bm0 = c.m_only_star
    assert bm0() == (c,)
    assert bm0(1, 2, 3) == (c, 1, 2, 3)

    # Dunder + property with *args
    assert (c + 99) == ("vm", (99,))
    assert c.prop_self_star == ("vm", ())
    assert c.prop_self_star[1] is EMPTY
    assert c.prop_only_star == (c,)

    # Context manager with def __exit__(self, *args)
    cm = VarCM()
    for _ in range(5):
        with cm:
            pass
    try:
        with cm:
            raise ValueError("boom")
    except ValueError:
        pass
    assert cm.events[-2] == "enter"
    assert cm.events[-1] == ("exit", 3, ValueError)
    print("method_varargs ok")


# ── 4. Temp-window & caller-register safety (LICM, nested calls, live temps) ─

def add4(a, b, c, d):
    return a + b + c + d


def combine_heap(s, xs, t):
    return (len(s), len(xs), len(t), s)


def test_temp_window_and_caller_register_safety():
    # LICM-hoisted constant arguments across loop iterations (int, str, tuple)
    total = 0
    for i in range(20):
        total += add4(i, 1, 2, 3)
    assert total == sum(i + 6 for i in range(20))

    # LICM-hoisted heap constant arguments across loop iterations
    out = []
    for i in range(10):
        res = combine_heap("const_string_val", [i, i + 1], (10, 20, 30))
        out.append(res)
    assert out == [(16, 2, 3, "const_string_val")] * 10

    # LICM-hoisted constant arguments to *args function
    v_acc = []
    for i in range(10):
        v_acc.append(star_id(i, "hoisted", (1, 2)))
    assert v_acc == [(i, "hoisted", (1, 2)) for i in range(10)]

    # Nested calls with heap temporaries: g(f(x), f(y), h(x, y))
    def f_str(x):
        return f"val_{x}"

    def h_pair(x, y):
        return (x, y)

    def g_collect(a, b, c):
        return (a, b, c)

    for i in range(10):
        r = g_collect(f_str(i), f_str(i + 1), h_pair(i, i + 1))
        assert r == (f"val_{i}", f"val_{i + 1}", (i, i + 1))

    # Live caller temporaries across calls: a + f(b, c)
    def mul2(x, y):
        return x * y

    for i in range(10):
        lhs = (i + 3) * (i + 5)
        val = (i + 3) * (i + 5) + mul2(i + 1, i + 2) + lhs
        assert val == 2 * (i + 3) * (i + 5) + (i + 1) * (i + 2)

    # Live heap temp passed to call and reused immediately afterward
    for i in range(10):
        tmp = [i, i + 1, i + 2]
        n1 = len(star_id(tmp, tmp))
        assert n1 == 2 and tmp == [i, i + 1, i + 2]
        r2 = add4(len(tmp), tmp[0], tmp[1], tmp[2])
        assert r2 == 3 + i + (i + 1) + (i + 2)
    print("temp_window_safety ok")


# ── 5. Frame introspection, exceptions, loops, cross-module, recursion ──────

def test_frames_and_exceptions():
    def inspect_caller_plain(x, y):
        caller = sys._getframe(1)
        return (dict(caller.f_locals), dict(locals()))

    def inspect_caller_star(x, *rest):
        caller = sys._getframe(1)
        return (dict(caller.f_locals), dict(locals()))

    def caller_fn(a, b):
        local_heap = [a, b]
        snap1, sub1 = inspect_caller_plain(a + 1, b + 2)
        snap2, sub2 = inspect_caller_star(a, b, local_heap)
        return (a, b, local_heap, snap1, sub1, snap2, sub2)

    a, b, lh, s1, sub1, s2, sub2 = caller_fn(10, 20)
    assert (a, b, lh) == (10, 20, [10, 20])
    assert s1["a"] == 10 and s1["b"] == 20 and s1["local_heap"] == [10, 20]
    assert sub1["x"] == 11 and sub1["y"] == 22
    assert s2["a"] == 10 and s2["b"] == 20 and s2["local_heap"] == [10, 20]
    assert sub2["x"] == 10 and sub2["rest"] == (20, [10, 20])

    # Exceptions raised inside plain and *args callees keep caller locals + traceback intact
    def boom_plain(a, b):
        raise ValueError(f"plain:{a}:{b}")

    def boom_star(a, *rest):
        raise KeyError((a, rest))

    def catch_caller():
        keep_a = "still_here"
        keep_b = [1, 2, 3]
        msgs = []
        try:
            boom_plain(keep_a, keep_b)
        except ValueError as e:
            tb_names = [f.name for f in traceback.extract_tb(e.__traceback__)]
            msgs.append((str(e), tb_names, keep_a, list(keep_b)))
        try:
            boom_star(keep_a, 1, 2, keep_b)
        except KeyError as e:
            tb_names = [f.name for f in traceback.extract_tb(e.__traceback__)]
            msgs.append((e.args[0], tb_names, keep_a, list(keep_b)))
        return msgs

    msgs = catch_caller()
    assert msgs[0] == ("plain:still_here:[1, 2, 3]", ["catch_caller", "boom_plain"], "still_here", [1, 2, 3])
    assert msgs[1] == (("still_here", (1, 2, [1, 2, 3])), ["catch_caller", "boom_star"], "still_here", [1, 2, 3])

    # Loop-bearing *args function called inside caller loop
    def sum_star(scale, *vals):
        acc = 0
        for v in vals:
            acc += v * scale
        return acc

    total = 0
    for k in range(1, 6):
        total += sum_star(k, 1, 2, 3, 4)
    assert total == sum(k * 10 for k in range(1, 6))

    # Cross-module globals() isolation
    ns = {"G": 100}
    exec("def mod_star(x, *r): return (G, x, r)\ndef mod_plain(x): return G + x", ns)
    G = 999
    assert ns["mod_star"](1, 2, 3) == (100, 1, (2, 3))
    assert ns["mod_plain"](5) == 105
    assert G == 999

    # Unbound local arg raises UnboundLocalError without corrupting frame state
    def bad_arg_plain():
        if False:
            x = 1
        return add4(1, x, 3, 4)

    def bad_arg_star():
        if False:
            x = 1
        return star_id(1, x)

    for fn in (bad_arg_plain, bad_arg_star):
        try:
            fn()
            assert False
        except UnboundLocalError:
            pass
    print("frames_and_exceptions ok")


def test_recursion_and_code_rebind():
    def rec_plain(n):
        if n <= 0:
            return 0
        return 1 + rec_plain(n - 1)

    def rec_star(n, *acc):
        if n <= 0:
            return len(acc)
        return 1 + rec_star(n - 1, n)

    assert rec_plain(50) == 50
    assert rec_star(50) == 51

    old_limit = sys.getrecursionlimit()
    try:
        sys.setrecursionlimit(80)
        for fn in (rec_plain, rec_star):
            try:
                fn(200)
                assert False, "expected RecursionError"
            except RecursionError:
                pass
    finally:
        sys.setrecursionlimit(old_limit)

    # __code__ rebinding disables stale trampoline arity
    def target_a(*args):
        return ("a", args)

    def target_b(x, y):
        return ("b", x + y)

    target_a.__code__ = target_b.__code__
    assert target_a(3, 4) == ("b", 7)
    try:
        target_a(1, 2, 3)
        assert False
    except TypeError:
        pass
    print("recursion_and_code_rebind ok")


# ── 6. sys.settrace / sys.setprofile / sys.monitoring parity ────────────────

def test_hooks_parity():
    def h_plain(x, y):
        return x + y

    def h_star(x, *rest):
        return x + len(rest)

    class HObj:
        def m(self, a, *rest):
            return a + len(rest)

    obj = HObj()

    # sys.settrace
    trace_events = []
    def tracer(frame, event, arg):
        if event in ("call", "return") and frame.f_code.co_name in ("h_plain", "h_star", "m"):
            trace_events.append((event, frame.f_code.co_name))
        return tracer

    sys.settrace(tracer)
    try:
        assert h_plain(2, 3) == 5
        assert h_star(10, 1, 2) == 12
        assert obj.m(7, 8, 9) == 9
    finally:
        sys.settrace(None)
    assert trace_events == [
        ("call", "h_plain"), ("return", "h_plain"),
        ("call", "h_star"), ("return", "h_star"),
        ("call", "m"), ("return", "m"),
    ], f"unexpected trace_events: {trace_events}"

    # sys.setprofile
    prof_events = []
    def profiler(frame, event, arg):
        if event in ("call", "return") and frame.f_code.co_name in ("h_plain", "h_star", "m"):
            prof_events.append((event, frame.f_code.co_name))

    sys.setprofile(profiler)
    try:
        assert h_plain(2, 3) == 5
        assert h_star(10, 1, 2) == 12
        assert obj.m(7, 8, 9) == 9
    finally:
        sys.setprofile(None)
    assert prof_events == [
        ("call", "h_plain"), ("return", "h_plain"),
        ("call", "h_star"), ("return", "h_star"),
        ("call", "m"), ("return", "m"),
    ], f"unexpected prof_events: {prof_events}"

    # sys.monitoring
    tool_id = 3
    mon_events = []
    sys.monitoring.use_tool_id(tool_id, "v14_a7_test")
    try:
        def on_start(code, offset):
            if code.co_name in ("h_plain", "h_star", "m"):
                mon_events.append(("start", code.co_name))

        def on_ret(code, offset, retval):
            if code.co_name in ("h_plain", "h_star", "m"):
                mon_events.append(("ret", code.co_name, retval))

        sys.monitoring.register_callback(tool_id, sys.monitoring.events.PY_START, on_start)
        sys.monitoring.register_callback(tool_id, sys.monitoring.events.PY_RETURN, on_ret)
        sys.monitoring.set_events(
            tool_id,
            sys.monitoring.events.PY_START | sys.monitoring.events.PY_RETURN,
        )
        assert h_plain(2, 3) == 5
        assert h_star(10, 1, 2) == 12
        assert obj.m(7, 8, 9) == 9
    finally:
        sys.monitoring.set_events(tool_id, 0)
        sys.monitoring.register_callback(tool_id, sys.monitoring.events.PY_START, None)
        sys.monitoring.register_callback(tool_id, sys.monitoring.events.PY_RETURN, None)
        sys.monitoring.free_tool_id(tool_id)
    assert mon_events == [
        ("start", "h_plain"), ("ret", "h_plain", 5),
        ("start", "h_star"), ("ret", "h_star", 12),
        ("start", "m"), ("ret", "m", 9),
    ], f"unexpected mon_events: {mon_events}"
    print("hooks_parity ok")


test_star_tuple_identity()
test_fixed_defaults_and_star()
test_method_varargs()
test_temp_window_and_caller_register_safety()
test_frames_and_exceptions()
test_recursion_and_code_rebind()
test_hooks_parity()
print("ALL A7 PARITY TESTS PASSED")
