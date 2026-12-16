"""CPython 3.12.3 parity tests for Phase 4B (#4181):
Op-to-window direct backward retargeting (`BinOp`, `BinOpConst`, `BinOpImm`,
`UnaryOp`, `GetAttr`, `GetItem`, `FormatValue`) in `emit_window_operands`.

Covers:
1. Exact exception evaluation order (ZeroDivisionError, NameError, AttributeError,
   IndexError, KeyError, UnboundLocalError, custom raising dunders).
2. Side-effecting dunders (`__add__`, `__getattr__`, `@property`, `__getitem__`,
   `__format__`, `__neg__`) mutating globals, closure cells, and sibling state.
3. Multi-use aliasing, live-after-call preservation, nested calls, forwarded
   callee expressions, and deep subexpression register reuse.
4. Loop / LICM interaction (`for i in range(n)` with calls, f-strings, lists,
   dicts, negative-step range).
5. Try/except boundaries and mid-block exception handlers.
6. Observability (`sys.settrace`, `sys.setprofile`, `sys.monitoring`, `dis.dis`).
"""

import dis
import io
import sys


def section(name):
    print(f"=== {name} ===")


# 1. Exact exception evaluation order & UnboundLocalError
section("exception_order")


def test_exception_order():
    events = []

    def rec_fn(*args):
        events.append(("call", args))
        return args

    class Obj:
        def __init__(self, x):
            self.x = x

        @property
        def prop(self):
            events.append("prop")
            return self.x

        @property
        def boom_prop(self):
            events.append("boom_prop")
            raise RuntimeError("prop_err")

    def side_a():
        events.append("side_a")
        return 10

    def side_b():
        events.append("side_b")
        return 20

    def side_boom():
        events.append("side_boom")
        raise ValueError("side_boom")

    obj = Obj(7)
    arr = [100, 200]

    # f(1/0, undef) -> ZeroDivisionError before NameError
    try:
        rec_fn(1 / 0, undef_global_name)
    except Exception as e:
        print("div_then_undef:", type(e).__name__)

    # f(undef, 1/0) -> NameError before ZeroDivisionError
    try:
        rec_fn(undef_global_name, 1 / 0)
    except Exception as e:
        print("undef_then_div:", type(e).__name__)

    # f(a.missing, b[99]) -> AttributeError before IndexError
    try:
        rec_fn(obj.missing, arr[99])
    except Exception as e:
        print("attr_then_idx:", type(e).__name__)

    # f(b[99], a.missing) -> IndexError before AttributeError
    try:
        rec_fn(arr[99], obj.missing)
    except Exception as e:
        print("idx_then_attr:", type(e).__name__)

    # f(side_a() + side_b(), obj.prop) -> full order
    events.clear()
    res = rec_fn(side_a() + side_b(), obj.prop)
    print("side_ok:", res, events)

    # f(side_a() + side_boom(), obj.boom_prop) -> stops at side_boom
    events.clear()
    try:
        rec_fn(side_a() + side_boom(), obj.boom_prop)
    except Exception as e:
        print("side_err1:", type(e).__name__, str(e), events)

    # f(side_a() + side_b(), obj.boom_prop) -> side_a, side_b, then boom_prop
    events.clear()
    try:
        rec_fn(side_a() + side_b(), obj.boom_prop)
    except Exception as e:
        print("side_err2:", type(e).__name__, str(e), events)

    # UnboundLocalError ordering with retargeted expr args
    def unbound_arg2(fn_, a, b, flag):
        if flag:
            u = 5
        return fn_(a + b, u)

    def unbound_callee(a, b, c, flag):
        if flag:
            fn_ = rec_fn
        return fn_(a + b, c.x)

    def unbound_with_div(fn_, flag):
        if flag:
            u = 1
        return fn_(1 / 0, u)

    def unbound_before_div(fn_, flag):
        if flag:
            u = 1
        return fn_(u, 1 / 0)

    for label, thunk in [
        ("unbound_arg2", lambda: unbound_arg2(rec_fn, 1, 2, False)),
        ("unbound_callee", lambda: unbound_callee(1, 2, obj, False)),
        ("unbound_with_div", lambda: unbound_with_div(rec_fn, False)),
        ("unbound_before_div", lambda: unbound_before_div(rec_fn, False)),
    ]:
        try:
            thunk()
            print(label, "NO_ERR")
        except Exception as e:
            print(label, type(e).__name__)
    print("unbound_arg2_ok:", unbound_arg2(rec_fn, 1, 2, True))
    print("unbound_callee_ok:", unbound_callee(1, 2, obj, True))


test_exception_order()


# 2. Side-effecting dunders mutating sibling state, globals, and closure cells
section("side_effecting_dunders")

GLOBAL_STATE = 0


def test_side_effecting_dunders():
    global GLOBAL_STATE
    cell_val = 10
    box = [100]
    log = []

    class MutAdd:
        def __init__(self, tag, delta):
            self.tag = tag
            self.delta = delta

        def __add__(self, other):
            nonlocal cell_val
            global GLOBAL_STATE
            log.append(("add", self.tag, other, cell_val, GLOBAL_STATE, box[0]))
            cell_val += self.delta
            GLOBAL_STATE += self.delta
            box[0] += self.delta
            return self.delta * 10 + other

    class MutAttr:
        def __init__(self, tag, delta):
            self._tag = tag
            self._delta = delta

        def __getattr__(self, name):
            nonlocal cell_val
            global GLOBAL_STATE
            log.append(("getattr", self._tag, name, cell_val, GLOBAL_STATE, box[0]))
            cell_val += self._delta
            GLOBAL_STATE += self._delta
            box[0] += self._delta
            return f"{self._tag}.{name}:{box[0]}"

    class MutItem:
        def __init__(self, tag, delta):
            self.tag = tag
            self.delta = delta

        def __getitem__(self, key):
            nonlocal cell_val
            global GLOBAL_STATE
            log.append(("getitem", self.tag, key, cell_val, GLOBAL_STATE, box[0]))
            cell_val += self.delta
            GLOBAL_STATE += self.delta
            box[0] += self.delta
            return (self.tag, key, cell_val)

    class MutNeg:
        def __init__(self, tag, delta):
            self.tag = tag
            self.delta = delta

        def __neg__(self):
            nonlocal cell_val
            global GLOBAL_STATE
            log.append(("neg", self.tag, cell_val, GLOBAL_STATE, box[0]))
            cell_val += self.delta
            GLOBAL_STATE += self.delta
            box[0] += self.delta
            return -self.delta

    class MutFmt:
        def __init__(self, tag, delta):
            self.tag = tag
            self.delta = delta

        def __format__(self, spec):
            nonlocal cell_val
            global GLOBAL_STATE
            log.append(("fmt", self.tag, spec, cell_val, GLOBAL_STATE, box[0]))
            cell_val += self.delta
            GLOBAL_STATE += self.delta
            box[0] += self.delta
            return f"<{self.tag}:{cell_val}:{box[0]}>"

    def collect(*args):
        return args

    def run_all(fn_, ma, mb, mi, mn, mf):
        # Cell/global read BEFORE vs AFTER mutating dunders
        r1 = fn_(cell_val, ma + 1, cell_val, GLOBAL_STATE, mb.x, GLOBAL_STATE)
        r2 = fn_(mi[2], -mn, box[0], ma + 3)
        r3 = f"{mf}-{cell_val}-{ma + 4}-{mb.y}-{GLOBAL_STATE}"
        r4 = [ma + 5, mb.z, mi[6], -mn]
        r5 = {"a": ma + 7, "b": mb.w, "c": -mn}
        r6 = {cell_val: ma + 8, GLOBAL_STATE: mb.q}
        return (r1, r2, r3, r4, r5, r6)

    GLOBAL_STATE = 1
    out = run_all(
        collect,
        MutAdd("A", 2),
        MutAttr("B", 3),
        MutItem("I", 4),
        MutNeg("N", 5),
        MutFmt("F", 6),
    )
    print("mut_out:", out)
    print("mut_final:", cell_val, GLOBAL_STATE, box[0])
    print("mut_log:", log)


test_side_effecting_dunders()


# 3. Multi-use aliasing, live-after-call, nested calls, forwarded callees, reuse
section("aliasing_and_nesting")


def test_aliasing_and_nesting():
    class Box:
        def __init__(self, x):
            self.x = x

        def combine(self, p, q):
            return (self.x, p, q)

        def self_call(self, other):
            return (self.x, other.x)

    def pair(u, v):
        return (u, v)

    def triple(u, v, w):
        return (u, v, w)

    # Multi-use `x = a + b; f(x, x)`
    def multi_same_window(fn_, a, b):
        x = a + b
        return fn_(x, x)

    # Live-after-call `x = a + b; f(x); return x`
    def live_after_call(fn_, a, b):
        x = a + b
        y = fn_(x, b + 1)
        return (x, y)

    # Multi-use GetAttr / GetItem / UnaryOp across call + return
    def multi_ops(fn_, c, arr, i, v):
        gx = c.x
        gi = arr[i]
        un = -v
        r = fn_(gx, gi, un)
        return (r, gx, gi, un, [un, un, -v], {gx: gi, gi: gx})

    # CallMethod where receiver aliases arg (`t = obj.sub; t.self_call(t)`)
    def method_alias(holder):
        t = holder.sub
        return t.self_call(t)

    # Nested calls + forwarded call result into op + into callee slot 0
    class CallableNum:
        def __init__(self, n):
            self.n = n

        def __add__(self, delta):
            return CallableNum(self.n + delta)

        def __call__(self, arg):
            return self.n * 100 + arg

    def make_cn(a):
        return CallableNum(a)

    def nested_patterns(fn_, g, a, b, c):
        offset = 3
        r1 = fn_(a + 1, g(b) + 2)
        r2 = fn_(g(a) + 1, b + 2)
        r3 = (make_cn(a) + 3)(b + 4)
        r3b = (make_cn(a) + offset)(b)
        r4 = f"{g(a) + 1}-{b + 2}"
        r5 = fn_((a + 1) + 2, b + 3, (c.x + 4) * 5)
        r6 = c.combine(a + b, c.x + 10)
        return (r1, r2, r3, r3b, r4, r5, r6)

    holder = Box(0)
    holder.sub = Box(77)
    box = Box(9)

    print("multi_same:", multi_same_window(pair, 10, 20))
    print("live_after:", live_after_call(pair, 10, 20))
    print("multi_ops:", multi_ops(triple, box, [5, 6, 7], 1, 4))
    print("method_alias:", method_alias(holder))
    print("nested:", nested_patterns(lambda *xs: xs, lambda z: z * 10, 2, 3, box))


test_aliasing_and_nesting()


# 4. Loops with LICM & negative-step range
section("loops_and_licm")


def test_loops_and_licm():
    class C:
        def __init__(self, x):
            self.x = x

    def add2(u, v):
        return u + v

    def loop_calls(fn_, a, c, n):
        total = 0
        for i in range(n):
            total += fn_(a + i, c.x)
        return total

    def loop_fstrings(a, c, n):
        out = []
        for i in range(n):
            out.append(f"{a}-{i}")
            out.append(f"{a + i}:{c.x}")
        return out

    def loop_containers(k1, k2, a, b, c, n):
        lists = []
        dicts1 = []
        dicts2 = []
        for i in range(n):
            lists.append([a + i, b + 2])
            dicts1.append({"a": a + i, "b": c.x})
            dicts2.append({k1: a + i, k2: c.x})
        return (lists, dicts1, dicts2)

    def loop_neg_range():
        return [i for i in range(10, 0, -2)]

    c = C(5)
    print("loop_calls:", loop_calls(add2, 10, c, 5))
    print("loop_fstrings:", loop_fstrings(10, c, 4))
    print("loop_containers:", loop_containers("x", "y", 1, 2, c, 3))
    print("loop_neg_range:", loop_neg_range())


test_loops_and_licm()


# 5. Try/except boundaries
section("try_except")


def test_try_except():
    class C:
        def __init__(self, x):
            self.x = x

    def fn_(u, v):
        return (u, v)

    def guarded(a, b, c):
        pre = a + 100
        try:
            res = fn_(a // b, c.x)
        except ZeroDivisionError:
            res = ("zero", pre)
        except AttributeError:
            res = ("attr", pre)
        return (res, pre)

    print("guarded_ok:", guarded(10, 2, C(3)))
    print("guarded_zero:", guarded(10, 0, C(3)))
    print("guarded_attr:", guarded(10, 2, object()))


test_try_except()


# 6. Observability: sys.settrace, sys.setprofile, sys.monitoring, dis.dis
section("observability")


def obs_target(fn_, a, b, c, arr, i):
    r1 = fn_(a + b, c.x)
    r2 = fn_(arr[i], -a)
    r3 = f"{a}-{b}|{a + 1}:{c.x}"
    r4 = [a + 1, b + 2]
    r5 = {"a": a + 1, "b": c.x}
    return (r1, r2, r3, r4, r5)


class ObsBox:
    def __init__(self, x):
        self.x = x


def obs_fn(u, v):
    return (u, v)


# sys.settrace
trace_events = []


def trace_cb(frame, event, arg):
    if frame.f_code.co_name == "obs_target" and event in ("call", "line", "return"):
        trace_events.append((event, frame.f_lineno - frame.f_code.co_firstlineno))
    return trace_cb


sys.settrace(trace_cb)
try:
    t_res = obs_target(obs_fn, 3, 4, ObsBox(9), [10, 20, 30], 2)
finally:
    sys.settrace(None)
print("trace_res:", t_res)
print("trace_events:", trace_events)

# sys.setprofile
prof_events = []


def prof_cb(frame, event, arg):
    if frame.f_code.co_name in ("obs_target", "obs_fn") and event in ("call", "return"):
        prof_events.append((event, frame.f_code.co_name))


sys.setprofile(prof_cb)
try:
    p_res = obs_target(obs_fn, 3, 4, ObsBox(9), [10, 20, 30], 2)
finally:
    sys.setprofile(None)
print("prof_eq:", p_res == t_res)
print("prof_events:", prof_events)

# sys.monitoring
if hasattr(sys, "monitoring"):
    mon = sys.monitoring
    tool_id = 3
    mon_events = []
    mon.use_tool_id(tool_id, "p4b_test")
    try:
        mon.register_callback(
            tool_id,
            mon.events.PY_START,
            lambda code, off: mon_events.append(("start", code.co_name))
            if code.co_name in ("obs_target", "obs_fn")
            else None,
        )
        mon.register_callback(
            tool_id,
            mon.events.PY_RETURN,
            lambda code, off, val: mon_events.append(("ret", code.co_name))
            if code.co_name in ("obs_target", "obs_fn")
            else None,
        )
        mon.set_events(tool_id, mon.events.PY_START | mon.events.PY_RETURN)
        m_res = obs_target(obs_fn, 3, 4, ObsBox(9), [10, 20, 30], 2)
    finally:
        mon.set_events(tool_id, 0)
        mon.free_tool_id(tool_id)
    print("mon_eq:", m_res == t_res)
    print("mon_events:", mon_events)

# dis.dis smoke test (output format differs across VMs, verify non-empty and clean)
buf = io.StringIO()
dis.dis(obs_target, file=buf)
print("dis_ok:", len(buf.getvalue()) > 0)
