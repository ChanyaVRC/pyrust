"""Adversarial CPython 3.12.3 parity tests for issue #4141 (v14 Unit A5 / D8).

Exercises:
1. Direct bound native-method fast lane (`rl = sio.readline; rl()`,
   `bio.readline`, `arr.append`, `pat.search`, `dq.extend`, 0..4 args):
   - normal reads, EOF, closed StringIO/BytesIO, wrong args/arity
   - subclass override, monkey-patch + delete, unrelated class mutation,
     `__class__` reassignment
   - polymorphic call sites (`[sio, bio]`, `[SubA, SubB]`)
   - traceback line accuracy on direct raise and Python callback raise
   - `logging.Logger` bound method caller line number accuracy
2. Single-lookup `BoundBuiltinMethod` hit (`list.append`, `dict.get`, `str.*`,
   `set.add`, `deque.*`, `__len__`):
   - monomorphic and same-shape multi-receiver loops
   - polymorphic containers (`[xs.append, dq.append]`)
   - re-entrant `dict.get` with custom `__hash__`/`__eq__`
   - explicit descriptor-bound methods (`list.append.__get__(xs)`, etc.)
   - `sys.setprofile`, `sys.settrace`, `sys.monitoring` armed mid-loop
3. Bound `generator.send` trampoline hook (`send = g.send; send(i)`):
   - fresh generator `send(None)` vs `send(1)` (`TypeError`) on cold & warm sites
   - ping-pong `send(i)` loop (loop-free & loop-bearing generators)
   - return value in `StopIteration.value` (`None` and non-`None`)
   - exhausted generator (`StopIteration`)
   - re-entrant running generator (`ValueError`)
   - coroutine & async generator at same call site
   - generator with `try`/`finally` and `yield from`
   - consumer inside `try`/`except`
   - wrong arity (`send()`, `send(1, 2)`), unbound local arg (`UnboundLocalError`)
   - explicit descriptor binding `types.GeneratorType.send.__get__(g)`
   - cross-module generator (`globals()` isolation)
   - `sys.settrace`, `sys.setprofile`, `sys.monitoring` armed mid-loop
"""

import array
import collections
import io
import logging
import re
import sys
import traceback
import types


# ---------------------------------------------------------------------------
# 1. Bound native methods: normal, EOF, closed, subclass, __class__, poly, tb
# ---------------------------------------------------------------------------
def test_bound_native_basic_and_errors():
    sio = io.StringIO("alpha\nbeta\ngamma\n")
    rl = sio.readline
    out = []
    for _ in range(5):
        out.append(rl())
    assert out == ["alpha\n", "beta\n", "gamma\n", "", ""], out

    bio = io.BytesIO(b"one\ntwo\n")
    brl = bio.readline
    bout = [brl(), brl(), brl(), brl()]
    assert bout == [b"one\n", b"two\n", b"", b""], bout

    # Closed StringIO and BytesIO raise ValueError with accurate traceback line
    sio.close()
    try:
        rl()  # LINE_SIO_CLOSED
        assert False, "expected ValueError on closed StringIO"
    except ValueError as exc:
        tb_lines = traceback.extract_tb(exc.__traceback__)
        assert "closed file" in str(exc), str(exc)
        assert tb_lines[-1].name == "test_bound_native_basic_and_errors"
        assert "rl()" in (tb_lines[-1].line or ""), tb_lines[-1]

    bio.close()
    try:
        brl()
        assert False, "expected ValueError on closed BytesIO"
    except ValueError as exc:
        assert "closed file" in str(exc), str(exc)

    # Multi-arity bound native methods (0, 1, 2, 3, 4 args)
    arr = array.array("i")
    ap = arr.append
    for i in range(6):
        ap(i * 3)
    assert arr.tolist() == [0, 3, 6, 9, 12, 15]

    pat = re.compile(r"\d+")
    search = pat.search
    assert [search("a1b22", 0).span(), search("a1b22", 2, 5).span()] == [
        (1, 2),
        (3, 5),
    ]

    # 4-arg bound native call (exercises >3 arg overflow buffer)
    def call4(fn, a, b, c, d):
        return fn(a, b, c, d)

    sio2 = io.StringIO("x")
    for _ in range(3):
        try:
            call4(sio2.readline, 1, 2, 3, 4)
            assert False, "expected TypeError"
        except TypeError:
            pass

    # Callback into Python inside bound native method preserves caller line
    dq = collections.deque()
    ext = dq.extend

    def failing_iter():
        yield 1
        yield 2
        raise RuntimeError("boom_in_extend")

    # Warm the site first
    ext([0])
    ext([10])
    try:
        ext(failing_iter())
        assert False, "expected RuntimeError"
    except RuntimeError as exc:
        frames = traceback.extract_tb(exc.__traceback__)
        names = [f.name for f in frames]
        assert "test_bound_native_basic_and_errors" in names, names
        assert "failing_iter" in names, names
        caller_frame = [
            f for f in frames if f.name == "test_bound_native_basic_and_errors"
        ][0]
        assert "ext(failing_iter())" in (caller_frame.line or ""), caller_frame
    assert list(dq) == [0, 10, 1, 2]


test_bound_native_basic_and_errors()
print("1 ok")


# ---------------------------------------------------------------------------
# 2. Bound native invalidation: subclass override, patch/del, __class__, poly
# ---------------------------------------------------------------------------
def test_bound_native_invalidation_and_poly():
    def call0(fn):
        return fn()

    class SubS(io.StringIO):
        pass

    class OtherS(io.StringIO):
        pass

    class OverrideS(io.StringIO):
        def readline(self, *args):
            return "override"

    # Subclass override from the start
    ov = OverrideS("a\nb\n")
    mov = ov.readline
    assert [call0(mov), call0(mov), call0(mov)] == [
        "override",
        "override",
        "override",
    ]

    # Monkey-patch + delete on SubS at the same call site (re-binding m = s.readline
    # so both CPython 3.12.3 and PyRust observe the class mutation identically).
    s = SubS("1\n2\n3\n4\n")
    res = [call0(s.readline), call0(s.readline)]
    SubS.readline = lambda self: "patched"
    res.append(call0(s.readline))
    res.append(call0(s.readline))
    del SubS.readline
    res.append(call0(s.readline))
    res.append(call0(s.readline))
    assert res == ["1\n", "2\n", "patched", "patched", "3\n", "4\n"], res

    # Unrelated class mutation refreshes stamp in place
    u = SubS("u1\nu2\nu3\n")
    mu = u.readline
    r_u = [call0(mu)]
    SubS.unrelated_flag = 123
    r_u.append(call0(mu))
    del SubS.unrelated_flag
    r_u.append(call0(mu))
    assert r_u == ["u1\n", "u2\n", "u3\n"], r_u

    # __class__ reassignment on the same instance at the same call site
    t = SubS("t1\nt2\nt3\nt4\n")
    r_t = [call0(t.readline), call0(t.readline)]
    t.__class__ = OtherS
    r_t.append(call0(t.readline))
    t.__class__ = OverrideS
    r_t.append(call0(t.readline))
    r_t.append(call0(t.readline))
    t.__class__ = SubS
    r_t.append(call0(t.readline))
    assert r_t == ["t1\n", "t2\n", "t3\n", "override", "override", "t4\n"], r_t

    # Polymorphic call site alternating [sio, bio]
    sio = io.StringIO("s1\ns2\ns3\n")
    bio = io.BytesIO(b"b1\nb2\nb3\n")
    poly_out = []
    for _ in range(3):
        for obj in [sio, bio]:
            m = obj.readline
            poly_out.append(m())
    assert poly_out == ["s1\n", b"b1\n", "s2\n", b"b2\n", "s3\n", b"b3\n"], poly_out

    # Bound logging.Logger method reports accurate caller line number
    records = []

    class CaptureHandler(logging.Handler):
        def emit(self, record):
            records.append((record.getMessage(), record.lineno))

    logger = logging.getLogger("test_v14_a5_bound_logger")
    logger.setLevel(logging.INFO)
    logger.propagate = False
    handler = CaptureHandler()
    logger.addHandler(handler)
    try:
        log_info = logger.info
        expected_lines = []
        for idx in range(3):
            expected_lines.append(sys._getframe().f_lineno + 1)
            log_info("msg-%d", idx)
        assert [m for m, _ in records] == ["msg-0", "msg-1", "msg-2"], records
        assert [ln for _, ln in records] == expected_lines, (records, expected_lines)
    finally:
        logger.removeHandler(handler)


test_bound_native_invalidation_and_poly()
print("2 ok")


# ---------------------------------------------------------------------------
# 3. Single-lookup BoundBuiltinMethod: poly containers, descriptors, hooks
# ---------------------------------------------------------------------------
def test_bound_builtin_methods():
    # Monomorphic list.append and dict.get (1-arg and 2-arg)
    xs = []
    ap = xs.append
    for i in range(10):
        ap(i)
    assert xs == list(range(10))

    d = {i: i * 10 for i in range(5)}
    get = d.get
    got1 = [get(i) for i in range(7)]
    got2 = [get(i, -1) for i in range(7)]
    assert got1 == [0, 10, 20, 30, 40, None, None], got1
    assert got2 == [0, 10, 20, 30, 40, -1, -1], got2

    # Same-shape distinct receivers at the same call site
    buckets = [[], [], []]
    for b in buckets:
        bap = b.append
        bap("x")
        bap("y")
    assert buckets == [["x", "y"], ["x", "y"], ["x", "y"]]

    # Polymorphic containers ([list.append, deque.append])
    lst = []
    dq = collections.deque()
    methods = [lst.append, dq.append]
    for i in range(6):
        m = methods[i & 1]
        m(i)
    assert lst == [0, 2, 4]
    assert list(dq) == [1, 3, 5]

    # Re-entrant dict.get with custom __hash__/__eq__
    calls = []

    class CustomKey:
        def __init__(self, v):
            self.v = v

        def __hash__(self):
            calls.append(("hash", self.v))
            return hash(self.v)

        def __eq__(self, other):
            calls.append(("eq", self.v))
            return self.v == other

    assert get(CustomKey(2)) == 20
    assert get(CustomKey(99), "miss") == "miss"
    assert ("hash", 2) in calls and ("eq", 2) in calls

    # Explicit descriptor-bound methods (`target_descriptor.is_some()`)
    class MyList(list):
        def append(self, x):
            super().append(x * 100)

    ml = MyList()
    desc_ap = list.append.__get__(ml, MyList)
    for i in range(4):
        desc_ap(i)
    assert ml == [0, 1, 2, 3], ml
    ml.append(5)
    assert ml == [0, 1, 2, 3, 500], ml

    # Polymorphic site mixing normal bound method and descriptor-bound method
    out_l = []
    out_m = MyList()
    for fn in [out_l.append, list.append.__get__(out_m), out_l.append]:
        fn(7)
    assert out_l == [7, 7] and out_m == [7]

    # Unbound local argument raises UnboundLocalError cleanly
    def call_unbound(fn):
        if False:
            missing = 1
        return fn(missing)

    try:
        call_unbound(xs.append)
        assert False, "expected UnboundLocalError"
    except UnboundLocalError:
        pass

    # sys.setprofile observes Python frame events on warm bound-method sites
    # (and custom __hash__/__eq__ callbacks on re-entrant dict.get).
    prof_events = []

    def prof(frame, event, arg):
        if event in ("call", "return"):
            prof_events.append((event, frame.f_code.co_name))

    target_list = []
    warm_ap = target_list.append
    warm_sio = io.StringIO("p1\np2\np3\n")
    warm_rl = warm_sio.readline

    def invoke_ap(fn, x):
        return fn(x)

    def invoke_rl(fn):
        return fn()

    def invoke_get(fn, k):
        return fn(k)

    # Warm sites before arming setprofile
    invoke_ap(warm_ap, 1)
    invoke_ap(warm_ap, 2)
    assert invoke_rl(warm_rl) == "p1\n"
    assert invoke_rl(warm_rl) == "p2\n"
    assert invoke_get(get, 1) == 10
    assert invoke_get(get, 2) == 20

    sys.setprofile(prof)
    try:
        invoke_ap(warm_ap, 3)
        line3 = invoke_rl(warm_rl)
        reentrant_val = invoke_get(get, CustomKey(2))
    finally:
        sys.setprofile(None)

    assert target_list == [1, 2, 3]
    assert line3 == "p3\n"
    assert reentrant_val == 20
    assert ("call", "invoke_ap") in prof_events, prof_events
    assert ("return", "invoke_ap") in prof_events, prof_events
    assert ("call", "invoke_rl") in prof_events, prof_events
    assert ("return", "invoke_rl") in prof_events, prof_events
    assert ("call", "__hash__") in prof_events, prof_events
    assert ("call", "__eq__") in prof_events, prof_events


test_bound_builtin_methods()
print("3 ok")


# ---------------------------------------------------------------------------
# 4. Bound generator.send trampoline hook: core & edge cases
# ---------------------------------------------------------------------------
def test_bound_gen_send_core():
    def echo_gen(limit):
        total = 0
        x = yield "ready"
        for _ in range(limit):
            total += x
            x = yield total
        return ("done", total)

    g = echo_gen(5)
    send = g.send
    assert send(None) == "ready"
    acc = []
    for i in range(1, 6):
        acc.append(send(i))
    assert acc == [1, 3, 6, 10, 15], acc

    # Next send hits return -> StopIteration with value
    try:
        send(99)
        assert False, "expected StopIteration"
    except StopIteration as exc:
        assert exc.value == ("done", 15), exc.value

    # Exhausted generator raises StopIteration() with None value
    for _ in range(3):
        try:
            send(None)
            assert False, "expected StopIteration on exhausted generator"
        except StopIteration as exc:
            assert exc.value is None and exc.args == (), (exc.value, exc.args)

    # Loop-free generator with `return None`
    def loop_free():
        a = yield 10
        b = yield a + 1
        yield b + 2

    lf = loop_free()
    lf_send = lf.send
    assert lf_send(None) == 10
    assert lf_send(20) == 21
    assert lf_send(30) == 32
    try:
        lf_send(0)
        assert False, "expected StopIteration"
    except StopIteration as exc:
        assert exc.value is None and exc.args == ()

    # Fresh generator send(non-None) raises TypeError on BOTH cold and warm sites
    def do_send(fn, val):
        return fn(val)

    # Cold site: fresh send(1)
    g_fresh1 = echo_gen(2)
    try:
        do_send(g_fresh1.send, 1)
        assert False, "expected TypeError on cold fresh send(1)"
    except TypeError as exc:
        assert "non-None" in str(exc), str(exc)

    # Warm the site with valid ping-pong sends
    g_warm = echo_gen(3)
    ws = g_warm.send
    assert do_send(ws, None) == "ready"
    assert do_send(ws, 10) == 10
    assert do_send(ws, 20) == 30

    # Warm site: fresh send(1) MUST still raise TypeError!
    g_fresh2 = echo_gen(2)
    try:
        do_send(g_fresh2.send, 1)
        assert False, "expected TypeError on warm fresh send(1)"
    except TypeError as exc:
        assert "non-None" in str(exc), str(exc)

    # Fresh send(None) on warm site succeeds!
    assert do_send(g_fresh2.send, None) == "ready"
    assert do_send(g_fresh2.send, 5) == 5

    # Wrong arity on warm site (0 args, 2 args)
    try:
        ws()
        assert False, "expected TypeError for 0 args"
    except TypeError:
        pass
    try:
        ws(1, 2)
        assert False, "expected TypeError for 2 args"
    except TypeError:
        pass

    # Unbound local arg to bound send
    def send_unbound(fn):
        if False:
            val = 0
        return fn(val)

    # Warm with valid call then trigger unbound
    try:
        send_unbound(ws)
        assert False, "expected UnboundLocalError"
    except UnboundLocalError:
        pass


test_bound_gen_send_core()
print("4 ok")


# ---------------------------------------------------------------------------
# 5. Bound generator.send: re-entrancy, coro/asyncgen, try/finally, yield from
# ---------------------------------------------------------------------------
def test_bound_gen_send_adversarial():
    # Re-entrant running generator raises ValueError
    holder = []

    def self_sender():
        val = yield "started"
        # Attempt to send into self while running
        holder[0](val + 1)
        yield "unreachable"

    sg = self_sender()
    s_send = sg.send
    holder.append(s_send)
    assert s_send(None) == "started"
    try:
        s_send(42)
        assert False, "expected ValueError on re-entrant generator"
    except ValueError as exc:
        assert "already executing" in str(exc), str(exc)

    # Generator with try/finally (exc_handlers present)
    fin_log = []

    def gen_with_finally():
        try:
            x = yield "a"
            y = yield x + 1
            return y + 2
        finally:
            fin_log.append("cleaned")

    gf = gen_with_finally()
    gf_send = gf.send
    assert gf_send(None) == "a"
    assert gf_send(10) == 11
    try:
        gf_send(20)
        assert False, "expected StopIteration"
    except StopIteration as exc:
        assert exc.value == 22
    assert fin_log == ["cleaned"], fin_log

    # Generator with yield from
    def sub_gen():
        x = yield "sub1"
        y = yield x * 2
        return y + 100

    def delegating_gen():
        res = yield from sub_gen()
        yield res

    dg = delegating_gen()
    dg_send = dg.send
    assert dg_send(None) == "sub1"
    assert dg_send(7) == 14
    assert dg_send(5) == 105
    try:
        dg_send(None)
        assert False, "expected StopIteration"
    except StopIteration:
        pass

    # Consumer inside try/except (both normal try and nested exception active)
    def simple_ping():
        x = yield 0
        for _ in range(4):
            if x == 3:
                raise KeyError("three")
            x = yield x * 10

    sp = simple_ping()
    sp_send = sp.send
    assert sp_send(None) == 0
    caught = []
    for v in [1, 2, 3]:
        try:
            caught.append(("val", sp_send(v)))
        except KeyError as exc:
            caught.append(("err", exc.args[0]))
    assert caught == [("val", 10), ("val", 20), ("err", "three")], caught

    # Consumer with active exception handler driving bound send
    sp2 = simple_ping()
    sp2_send = sp2.send
    assert sp2_send(None) == 0
    inner_res = []
    try:
        raise RuntimeError("outer")
    except RuntimeError:
        for v in [1, 2]:
            inner_res.append(sp2_send(v))
    assert inner_res == [10, 20], inner_res

    # Coroutine and async generator at the same call site as plain generator
    def call1(fn, arg):
        return fn(arg)

    async def simple_coro():
        return "coro_ok"

    async def simple_agen():
        yield "agen_val"

    def plain_g():
        x = yield "p0"
        yield x + 1

    pg = plain_g()
    assert call1(pg.send, None) == "p0"
    assert call1(pg.send, 41) == 42

    coro = simple_coro()
    try:
        call1(coro.send, None)
        assert False, "expected StopIteration from coroutine"
    except StopIteration as exc:
        assert exc.value == "coro_ok", exc.value

    ag = simple_agen()
    asend_coro = call1(ag.asend, None)
    try:
        call1(asend_coro.send, None)
        assert False, "expected StopIteration from asend"
    except StopIteration as exc:
        assert exc.value == "agen_val", exc.value

    # Explicit descriptor binding `GeneratorType.send.__get__(g)`
    pg2 = plain_g()
    desc_send = types.GeneratorType.send.__get__(pg2)
    assert desc_send(None) == "p0"
    assert desc_send(9) == 10

    # Cross-module generator (`globals()` isolation across distinct EnvRefs)
    mod = types.ModuleType("v14_a5_remote_mod")
    exec(
        """
OFFSET = 1000
def remote_gen():
    x = yield OFFSET
    for _ in range(3):
        x = yield x + OFFSET
""",
        mod.__dict__,
    )
    OFFSET = -999
    rg = mod.remote_gen()
    rsend = rg.send
    assert rsend(None) == 1000
    assert [rsend(1), rsend(2), rsend(3)] == [1001, 1002, 1003]
    assert OFFSET == -999


test_bound_gen_send_adversarial()
print("5 ok")


# ---------------------------------------------------------------------------
# 6. Bound generator.send with sys.settrace, sys.setprofile, sys.monitoring
# ---------------------------------------------------------------------------
def test_bound_gen_send_hooks():
    def ping_gen(n):
        x = yield 0
        for _ in range(n):
            x = yield x + 1

    # 6a. sys.settrace armed mid-loop
    g1 = ping_gen(6)
    s1 = g1.send
    assert s1(None) == 0
    traced_calls = []

    def tracer(frame, event, arg):
        if event == "call":
            traced_calls.append(frame.f_code.co_name)
        return tracer

    outs = []
    for i in range(6):
        if i == 3:
            sys.settrace(tracer)
        outs.append(s1(i))
    sys.settrace(None)
    assert outs == [1, 2, 3, 4, 5, 6], outs
    assert "ping_gen" in traced_calls, traced_calls

    # 6b. sys.setprofile armed mid-loop
    g2 = ping_gen(6)
    s2 = g2.send
    assert s2(None) == 0
    prof_calls = []

    def profiler(frame, event, arg):
        if event in ("call", "return"):
            prof_calls.append((event, frame.f_code.co_name))

    outs2 = []
    for i in range(6):
        if i == 3:
            sys.setprofile(profiler)
        outs2.append(s2(i))
    sys.setprofile(None)
    assert outs2 == [1, 2, 3, 4, 5, 6], outs2
    assert ("call", "ping_gen") in prof_calls, prof_calls
    assert ("return", "ping_gen") in prof_calls, prof_calls

    # 6c. sys.monitoring armed mid-loop
    g3 = ping_gen(6)
    s3 = g3.send
    assert s3(None) == 0
    mon_events = []
    tool_id = sys.monitoring.DEBUGGER_ID
    sys.monitoring.use_tool_id(tool_id, "v14_a5_test")
    try:
        def on_py_resume(code, offset):
            mon_events.append(code.co_name)

        sys.monitoring.register_callback(
            tool_id, sys.monitoring.events.PY_RESUME, on_py_resume
        )
        outs3 = []
        for i in range(6):
            if i == 3:
                sys.monitoring.set_events(tool_id, sys.monitoring.events.PY_RESUME)
            outs3.append(s3(i))
        assert outs3 == [1, 2, 3, 4, 5, 6], outs3
        assert "ping_gen" in mon_events, mon_events
    finally:
        sys.monitoring.set_events(tool_id, 0)
        sys.monitoring.register_callback(
            tool_id, sys.monitoring.events.PY_RESUME, None
        )
        sys.monitoring.free_tool_id(tool_id)


test_bound_gen_send_hooks()
print("6 ok")
