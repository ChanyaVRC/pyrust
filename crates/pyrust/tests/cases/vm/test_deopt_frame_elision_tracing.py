"""Differential parity matrix for frame-elision & fast-call observability (#4261).

Exercises zero-frame inline `@property` getters (`SelfAttr`, `SlotAttr`,
`ReturnNone`), 1-hop `CallReg` targets, call trampolines, and `CallInlineBinOp`
leaf helpers under `sys.settrace`, `sys.setprofile`, `sys.monitoring`,
`sys._getframe`, `inspect.stack()`, and exception `__traceback__` chaining,
including mid-loop and in-callee hook toggling after warming.
"""
import inspect
import sys

TRACKED = set()

def track(*objs):
    for obj in objs:
        fn = obj.fget if isinstance(obj, property) else obj
        TRACKED.add(fn.__code__.co_name)

def rel(code, lineno): return lineno - code.co_firstlineno

def tb_chain(tb):
    out = []
    while tb is not None:
        c = tb.tb_frame.f_code
        if c.co_name in TRACKED:
            out.append((c.co_name, rel(c, tb.tb_lineno)))
        tb = tb.tb_next
    return out

class Box:
    def __init__(self, x):
        self._x = x
    @property
    def val(self):
        return self._x
    @property
    def empty(self):
        return None
    @property
    def computed(self):
        return self._x + 1
    @property
    def stack_prop(self):
        return capture_frames()
    @stack_prop.setter
    def stack_prop(self, sink):
        sink.append(capture_frames())
    @property
    def boom_prop(self):
        raise ValueError(f"boom:{self._x}")
    def bump(self, n):
        return self._x + n

class SlotBox:
    __slots__ = ("_x",)
    def __init__(self, x): self._x = x
    @property
    def sval(self):
        return self._x

def fn0():
    return 7
def fn1(x):
    return x + 2
def fn2(x, y):
    return x * 10 + y
def tramp_leaf(x):
    return x + 100
def tramp_mid(x):
    return tramp_leaf(x) + 1
def callreg_inspect(x):
    return capture_frames()
def callreg_boom(x):
    raise KeyError(x)
def tramp_inspect(x):
    return callreg_inspect(x)
def tramp_boom(x):
    return callreg_boom(x)

def capture_frames():
    gf, d = [], 0
    while True:
        try: f = sys._getframe(d)
        except ValueError: break
        if f.f_code.co_name in TRACKED:
            gf.append((f.f_code.co_name, rel(f.f_code, f.f_lineno)))
        d += 1
    st = [
        (fi.frame.f_code.co_name, rel(fi.frame.f_code, fi.lineno))
        for fi in inspect.stack() if fi.frame.f_code.co_name in TRACKED
    ]
    return gf[1:], st[1:]

class InspectAdd:
    def __add__(self, other):
        return capture_frames()

class BoomAdd:
    def __add__(self, other):
        raise RuntimeError(f"add:{other}")

def run_callreg(f0, f1, f2, n):
    acc = 0
    for i in range(n):
        acc += f0() + f1(i) + f2(i, 3)
    return acc

def run_props(b, sb, n):
    acc = 0
    for _ in range(n):
        acc += b.val + sb.sval + (1 if b.empty is None else 0) + b.computed
    return acc

def run_inline_leaf(n, a_val=None, b_val=None):
    def leaf_add(a, b):
        return a + b
    track(leaf_add)
    acc = 0
    for i in range(n):
        acc = leaf_add(acc, i)
    return leaf_add(a_val, b_val) if a_val is not None else acc

def run_bundle(b, sb, f0, f1, f2):
    def leaf_mul(a, b):
        return a * b
    track(leaf_mul)
    x = b.val + sb.sval
    e = b.empty
    c = b.computed
    r = f0() + f1(2) + f2(3, 4)
    m = b.bump(5)
    t = tramp_mid(1)
    k = leaf_mul(6, 7)
    nb = Box(9)
    return x + (0 if e is None else 1) + c + r + m + t + k + nb.val

def run_exc_bundle(empty_b, f_boom):
    out = []
    try: _ = empty_b.val
    except AttributeError: out.append("attr")
    try: f_boom(1)
    except KeyError: out.append("callreg")
    try: run_inline_leaf(2, "x", 1)
    except TypeError: out.append("inline")
    return out

track(
    Box.__init__, Box.val, Box.empty, Box.computed, Box.stack_prop,
    Box.boom_prop, Box.bump, SlotBox.__init__, SlotBox.sval,
    fn0, fn1, fn2, tramp_leaf, tramp_mid, capture_frames,
    callreg_inspect, callreg_boom, tramp_inspect, tramp_boom,
    InspectAdd.__add__, BoomAdd.__add__,
    run_callreg, run_props, run_inline_leaf, run_bundle, run_exc_bundle,
)

# ── 1. Warm all frame-elision and fast-call paths ────────────────────────────
box, sbox = Box(10), SlotBox(20)
empty_box, empty_sbox = object.__new__(Box), object.__new__(SlotBox)
warm = (
    run_props(box, sbox, 8) + run_callreg(fn0, fn1, fn2, 8)
    + run_inline_leaf(8) + run_bundle(box, sbox, fn0, fn1, fn2)
)
print("S1 warm:", warm)

# ── 2. sys.settrace across warmed @property, CallReg, trampoline, inline ─────
trace_log = []
def make_tracer(names):
    def tracer(frame, event, arg):
        c = frame.f_code
        if c.co_name not in names: return None
        if event == "exception": info = arg[0].__name__
        elif event == "return": info = repr(arg) if isinstance(arg, (int, str, type(None))) else type(arg).__name__
        else: info = None
        trace_log.append((event, c.co_name, rel(c, frame.f_lineno), info))
        return tracer
    return tracer

s2_targets = {
    "run_bundle", "val", "sval", "empty", "computed", "fn0", "fn1", "fn2",
    "bump", "tramp_mid", "tramp_leaf", "leaf_mul", "__init__",
    "callreg_boom", "run_inline_leaf", "leaf_add",
}
sys.settrace(make_tracer(s2_targets))
try:
    s2_a, s2_b = run_bundle(box, sbox, fn0, fn1, fn2), run_exc_bundle(empty_box, callreg_boom)
finally:
    sys.settrace(None)
print("S2 settrace:", s2_a, s2_b, "count:", len(trace_log))
for entry in trace_log: print("  S2:", entry)

# ── 3. sys.setprofile across warmed paths + builtin c_call/c_return ──────────
prof_log = []
def make_profiler(names, c_names):
    def profiler(frame, event, arg):
        if event in ("call", "return") and frame.f_code.co_name in names:
            prof_log.append((event, frame.f_code.co_name))
        elif event in ("c_call", "c_return", "c_exception"):
            cname = getattr(arg, "__name__", None)
            if cname in c_names: prof_log.append((event, cname))
    return profiler

def run_profile_driver(b, sb, f0, f1, f2, cfn):
    def leaf_sub(a, b):
        return a - b
    track(leaf_sub)
    v = b.val + sb.sval + (0 if b.empty is None else 1) + b.computed
    r = f0() + f1(1) + f2(2, 3) + b.bump(4) + leaf_sub(9, 4)
    return v + r + cfn([1, 2, 3]) + abs(-5)

track(run_profile_driver)
s3_targets = {"run_profile_driver", "val", "sval", "empty", "computed", "fn0", "fn1", "fn2", "bump", "leaf_sub"}
sys.setprofile(make_profiler(s3_targets, {"len", "abs"}))
try: s3_res = run_profile_driver(box, sbox, fn0, fn1, fn2, len)
finally: sys.setprofile(None)
print("S3 setprofile:", s3_res, prof_log)

# ── 4. sys.monitoring across inline @property, CallReg, trampoline, inline ───
M, E, TOOL = sys.monitoring, sys.monitoring.events, 3
mon_log, mon_targets = [], set()
MON_EVENTS = ("PY_START", "PY_RETURN", "RAISE", "PY_UNWIND")
MON_MASK = E.PY_START | E.PY_RETURN | E.RAISE | E.PY_UNWIND

def mon_desc(val):
    if isinstance(val, BaseException): return type(val).__name__
    return repr(val) if isinstance(val, (int, str, type(None))) else type(val).__name__

def mon_cb(ev_name):
    def cb(code, *args):
        if code.co_name not in mon_targets: return None
        mon_log.append((ev_name, code.co_name) if ev_name == "PY_START" else (ev_name, code.co_name, mon_desc(args[1])))
        return None
    return cb

def with_monitoring(name, fn):
    M.use_tool_id(TOOL, name)
    try:
        for ev_name in MON_EVENTS:
            M.register_callback(TOOL, getattr(E, ev_name), mon_cb(ev_name))
        return fn()
    finally:
        M.set_events(TOOL, 0)
        for ev_name in MON_EVENTS:
            M.register_callback(TOOL, getattr(E, ev_name), None)
        M.free_tool_id(TOOL)

mon_targets.update(s2_targets | {"run_exc_bundle"})
def run_s4():
    M.set_events(TOOL, MON_MASK)
    return run_bundle(box, sbox, fn0, fn1, fn2), run_exc_bundle(empty_box, callreg_boom)
s4_a, s4_b = with_monitoring("t5_frame_elision", run_s4)
print("S4 monitoring:", s4_a, s4_b, "count:", len(mon_log))
for entry in mon_log: print("  S4:", entry)

# ── 5. sys._getframe(n) and inspect.stack() inside elided/trampolined paths ──
def run_stack_checks(b, fn_insp):
    sink = []
    r0 = b.stack_prop
    r1 = b.stack_prop
    b.stack_prop = sink
    r2 = fn_insp(1)
    r3 = tramp_inspect(2)
    r4 = run_inline_leaf(4, InspectAdd(), 9)
    return r0, r1, sink[0], r2, r3, r4

track(run_stack_checks)
for label, (gf, st) in zip(("prop_cold", "prop_warm", "prop_set", "callreg", "tramp", "inline"), run_stack_checks(box, callreg_inspect)):
    print("S5", label, "match:", gf == st, gf)

# ── 6. tb_frame / tb_lineno / __traceback__ inside elided @property getters ──
def read_val_direct(obj):
    return obj.val if isinstance(obj, Box) else obj.sval

def read_val_outer(obj):
    try: return read_val_direct(obj)
    except AttributeError: raise

def read_boom_reraise(obj):
    try: return obj.boom_prop
    except ValueError: raise

track(read_val_direct, read_val_outer, read_boom_reraise)
for _ in range(4):
    read_val_direct(box); read_val_direct(sbox)
for tag, fn_call, target in (
    ("dict_attr", read_val_direct, empty_box), ("slot_attr", read_val_direct, empty_sbox),
    ("dict_reraise", read_val_outer, empty_box), ("slot_reraise", read_val_outer, empty_sbox),
    ("boom_reraise", read_boom_reraise, box),
):
    try: fn_call(target)
    except Exception as exc: print("S6", tag, type(exc).__name__, tb_chain(exc.__traceback__))

# ── 7. tb_frame / tb_lineno / __traceback__ inside CallReg, tramp, inline ────
def callreg_raise_wrap(f, x):
    return f(x)

def chain_raise_from(f, x):
    try: return callreg_raise_wrap(f, x)
    except KeyError as exc: raise ValueError("wrapped") from exc

track(callreg_raise_wrap, chain_raise_from)
for label, thunk in (
    ("inline_typeerr", lambda: run_inline_leaf(4, "a", 1)),
    ("inline_boomadd", lambda: run_inline_leaf(4, BoomAdd(), 2)),
    ("callreg_exc", lambda: callreg_raise_wrap(callreg_boom, 5)),
    ("tramp_exc", lambda: tramp_boom(6)),
):
    try: thunk()
    except Exception as exc: print("S7", label, type(exc).__name__, tb_chain(exc.__traceback__))
try: chain_raise_from(callreg_boom, 7)
except ValueError as exc:
    print("S7 chained:", tb_chain(exc.__traceback__), "cause:", tb_chain(exc.__cause__.__traceback__))

# ── 8. Mid-loop toggling of sys.settrace ON after warming, then OFF again ────
trace_log.clear()
s8_targets = {"val", "sval", "empty", "fn1", "leaf_add_m8"}
def midloop_settrace(b, sb, f1):
    def leaf_add_m8(a, b):
        return a + b
    track(leaf_add_m8)
    acc, tracer = 0, make_tracer(s8_targets)
    try:
        for i in range(6):
            if i == 3: sys.settrace(tracer)
            acc += b.val + sb.sval + (0 if b.empty is None else 1) + f1(i) + leaf_add_m8(i, 1)
            if i == 4: sys.settrace(None)
    finally: sys.settrace(None)
    return acc

print("S8 midloop settrace:", midloop_settrace(box, sbox, fn1), trace_log)

# ── 9. Mid-loop & in-callee toggling of sys.setprofile ON then OFF ───────────
prof_log.clear()
s9_targets = {"val", "sval", "empty", "fn1", "leaf_add_m9", "tramp_prof_ret", "tramp_prof_exc"}
def tramp_prof_ret(prof, x):
    sys.setprofile(prof); return x + 1
def tramp_prof_exc(prof, x):
    sys.setprofile(prof); raise ValueError(x)

def midloop_setprofile(b, sb, f1):
    def leaf_add_m9(a, b):
        return a + b
    track(leaf_add_m9)
    acc, prof = 0, make_profiler(s9_targets, {"len"})
    try:
        for i in range(6):
            if i == 3: sys.setprofile(prof)
            acc += b.val + sb.sval + (0 if b.empty is None else 1) + f1(i) + leaf_add_m9(i, 1) + len((i,))
            if i == 4: sys.setprofile(None)
        acc += tramp_prof_ret(prof, 10); sys.setprofile(None)
        try: tramp_prof_exc(prof, 20)
        except ValueError: pass
    finally: sys.setprofile(None)
    return acc

print("S9 midloop+callee setprofile:", midloop_setprofile(box, sbox, fn1), prof_log)

# ── 10. Mid-loop & in-callee toggling of sys.monitoring ON then OFF ──────────
mon_log.clear(); mon_targets.clear()
mon_targets.update({"val", "sval", "empty", "fn1", "leaf_add_m10", "tramp_mon_ret", "tramp_mon_exc", "midloop_monitoring"})
def tramp_mon_ret(x):
    M.set_events(TOOL, MON_MASK); return x + 2
def tramp_mon_exc(x):
    M.set_events(TOOL, MON_MASK); raise ValueError(x)

def midloop_monitoring(b, sb, f1):
    def leaf_add_m10(a, b):
        return a + b
    track(leaf_add_m10)
    acc = 0
    for i in range(6):
        if i == 3: M.set_events(TOOL, MON_MASK)
        acc += b.val + sb.sval + (0 if b.empty is None else 1) + f1(i) + leaf_add_m10(i, 1)
        if i == 4: M.set_events(TOOL, 0)
    acc += tramp_mon_ret(10); M.set_events(TOOL, 0)
    try: tramp_mon_exc(20)
    except ValueError: pass
    M.set_events(TOOL, 0)
    return acc

s10_res = with_monitoring("t5_midloop", lambda: midloop_monitoring(box, sbox, fn1))
print("S10 midloop+callee monitoring:", s10_res, mon_log)
