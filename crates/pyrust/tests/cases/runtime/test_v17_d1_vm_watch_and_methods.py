# CPython 3.12.3 parity fixture for PyRust v17 Wave 1 Unit D1 (#4200):
#   1. V17-W1 (`TypeIsGlobal` / `TypeIsGlobalJump` / `CallGlobalUnary` /
#      `IsInstanceGlobal`): exact type checks, bool-vs-int, shadowed globals,
#      left-to-right evaluation & `UnboundLocalError`, and trace/profile/
#      monitoring hooks.
#   2. Container-first `Insn::CallMethod` & zero-waste `resolve_method_cached`:
#      exact builtin containers (`dict.get`, `set.add`, `list.append`, `str.*`,
#      `bytes.*`, `tuple.*`), subclasses overriding methods, plain user methods,
#      instance shadowing, class mutation, `Base.f(o, x)`, `with` `__exit__`,
#      generator `.send`, module calls, and `UnboundLocalError`.
#   3. V17-W4 (`try_exec_bound_object_call` single cache borrow + zero-clone
#      fast native path): bound `StringIO.readline`, `BytesIO.readline`,
#      `re.Pattern.search`, `re.Match.span`/`group`, `list.append`, `deque.*`,
#      subclass overrides, `__class__` swap, stale stamp refresh, polymorphic
#      call sites, and hooks.
#   4. Single-borrow `deque` native dispatch: `append`/`appendleft`/`pop`/
#      `popleft`, `maxlen=0`/`maxlen=N`, re-entrant eviction `__del__` mutating
#      the same deque and re-entering the same function, `deque` subclasses
#      (inherited, monkey-patched, instance-shadowed, Python-overridden), wrong
#      arity, `UnboundLocalError`, polymorphism, and hooks.

import collections
import gc
import io
import math
import re
import sys


def capture(fn):
    try:
        return ("ok", fn())
    except BaseException as exc:
        return ("err", exc.__class__.__name__, str(exc))


def capture_type(fn):
    try:
        return ("ok", fn())
    except BaseException as exc:
        return ("err", exc.__class__.__name__)

class IntSub(int):
    pass


def check_type_is_int(x):
    return type(x) is int


def check_type_is_not_int(x):
    return type(x) is not int


def branch_type_is_int(x):
    if type(x) is int:
        return "exact-int"
    return "other"


def branch_type_is_not_int(x):
    if type(x) is not int:
        return "not-int"
    return "exact-int"


def check_unbound_type_is(flag):
    if flag:
        x = 1
    return type(x) is int


def check_unbound_type_if(flag):
    if flag:
        x = 1
    if type(x) is int:
        return 1
    return 0


def check_unary_and_isinstance(x):
    return (
        abs(x) if isinstance(x, (int, float)) else -1,
        bool(x),
        str(x),
        isinstance(x, int),
        isinstance(x, (int, str)),
    )


samples = [0, 42, -7, True, False, 1.5, "hi", None, IntSub(3)]
for _ in range(3):
    t_is = [check_type_is_int(v) for v in samples]
    t_is_not = [check_type_is_not_int(v) for v in samples]
    b_is = [branch_type_is_int(v) for v in samples]
    b_is_not = [branch_type_is_not_int(v) for v in samples]
    u_inst = [check_unary_and_isinstance(v) for v in samples]
print("type_is:", t_is)
print("type_is_not:", t_is_not)
print("branch_is:", b_is)
print("branch_is_not:", b_is_not)
print("unary_isinstance:", u_inst)
print("unbound_type_is:", capture(lambda: check_unbound_type_is(False)))
print("unbound_type_if:", capture(lambda: check_unbound_type_if(False)))

# Shadow global `type`, then shadow global `int`, verify exact left-to-right order.
eval_log = []


def make_shadow_test():
    def f(x):
        return type(x) is int

    def g(x):
        if type(x) is int:
            return "hit"
        return "miss"

    return f, g


f_shadow, g_shadow = make_shadow_test()
assert f_shadow(1) is True
assert g_shadow(1) == "hit"

# Shadow `type` in globals
orig_type_present = "type" in globals()
globals()["type"] = lambda v: (eval_log.append(("shadow_type", v)), int)[1]
print("shadow_type_f:", f_shadow("abc"), g_shadow("abc"), eval_log)
del globals()["type"]
assert not orig_type_present

# After deleting shadow, exact builtin semantics return immediately
print("restored_type_f:", f_shadow("abc"), f_shadow(1), g_shadow("abc"), g_shadow(1))

# Shadow `int` in globals
globals()["int"] = str
print("shadow_int_f:", f_shadow("abc"), f_shadow(1), g_shadow("abc"), g_shadow(1))
del globals()["int"]
print("restored_int_f:", f_shadow("abc"), f_shadow(1), g_shadow("abc"), g_shadow(1))

# Left-to-right evaluation order: `type` lookup runs before unbound `x` read,
# and `type(x)` runs before target global lookup.
order_events = []


def order_type_raises(flag):
    if flag:
        x = 1
    return type(x) is MissingTarget


globals()["type"] = lambda v: (order_events.append("called"), int)[1]
print("order_unbound_arg:", capture(lambda: order_type_raises(False)), order_events)
print("order_missing_target:", capture(lambda: order_type_raises(True)), order_events)
del globals()["type"]


# =========================================================================
# 2. Container-first `CallMethod` & zero-waste `resolve_method_cached`
# =========================================================================

class SubDict(dict):
    def get(self, key, default=None):
        return ("subdict", super().get(key, default))


class SubSet(set):
    def add(self, item):
        super().add(item)
        super().add(("shadow", item))


class SubList(list):
    def append(self, item):
        super().append(("sublist", item))


class SubStr(str):
    def upper(self):
        return "SUB:" + super().upper()


def call_dict_get1(d, k):
    return d.get(k)


def call_dict_get2(d, k, default):
    return d.get(k, default)


def call_set_add(s, x):
    return s.add(x)


def call_list_append(xs, x):
    return xs.append(x)


def call_str_upper(s):
    return s.upper()


def call_poly_get(obj, k, default):
    return obj.get(k, default)


def call_poly_append(obj, x):
    return obj.append(x)


d_plain = {"alpha": 10, "beta": 20}
s_plain = set()
xs_plain = []
for i in range(4):
    assert call_dict_get1(d_plain, "alpha") == 10
    assert call_dict_get1(d_plain, "missing") is None
    assert call_dict_get2(d_plain, "beta", -1) == 20
    assert call_dict_get2(d_plain, "missing", -1) == -1
    assert call_set_add(s_plain, i) is None
    assert call_list_append(xs_plain, i) is None
    assert call_str_upper("abc") == "ABC"

print("plain_containers:", sorted(s_plain), xs_plain)

# Subclasses at polymorphic & dedicated sites
sd = SubDict({"a": 1})
ss = SubSet()
sl = SubList()
print(
    "sub_containers:",
    call_poly_get(d_plain, "alpha", 0),
    call_poly_get(sd, "a", 0),
    call_poly_get(sd, "z", 9),
    call_str_upper(SubStr("hi")),
)
call_set_add(ss, 7)
call_poly_append(xs_plain, 99)
call_poly_append(sl, 99)
print("sub_mutated:", sorted(ss, key=repr), xs_plain, sl)


# Plain user methods, shadowing, class mutation, variadic, Base.f(o, x), `with`
class Counter:
    def __init__(self, base):
        self.base = base

    def add(self, x):
        return self.base + x

    def var(self, *args):
        return (self.base, args)


class Stateless:
    def ping(self, x):
        return x * 2


class Ctx:
    def __init__(self):
        self.events = []

    def __enter__(self):
        self.events.append("enter")
        return self

    def __exit__(self, exc_type, exc, tb):
        self.events.append(("exit", exc_type is not None))
        return False


def call_user_add(o, x):
    return o.add(x)


def call_user_var(o, a, b):
    return o.var(a, b)


def call_stateless(o, x):
    return o.ping(x)


def call_class_func(o, x):
    return Counter.add(o, x)


def call_with_ctx(c):
    with c:
        c.events.append("body")


def call_gen_send(g, v):
    return g.send(v)


def call_mod_fabs(x):
    return math.fabs(x)


def call_unbound_recv(flag):
    if flag:
        o = []
    return o.append(1)


def call_unbound_arg(o, flag):
    if flag:
        x = 1
    return o.append(x)


c1 = Counter(10)
st = Stateless()
ctx = Ctx()
for i in range(4):
    assert call_user_add(c1, i) == 10 + i
    assert call_user_var(c1, i, i + 1) == (10, (i, i + 1))
    assert call_stateless(st, i) == i * 2
    assert call_class_func(c1, i) == 10 + i
    call_with_ctx(ctx)
    assert call_mod_fabs(-float(i)) == float(i)

# Instance shadow & delete
c1.add = lambda x: 1000 + x
r_shadow = call_user_add(c1, 5)
del c1.add
r_unshadow = call_user_add(c1, 5)

# Class monkey-patch & restore
orig_add = Counter.add
Counter.add = lambda self, x: 2000 + self.base + x
r_patched = call_user_add(c1, 5)
r_cls_patched = call_class_func(c1, 5)
Counter.add = orig_add
r_restored = call_user_add(c1, 5)


def echo_gen():
    v = yield "ready"
    while True:
        v = yield v * 3


g = echo_gen()
assert next(g) == "ready"
gen_vals = [call_gen_send(g, i) for i in range(1, 5)]
print(
    "user_methods:",
    r_shadow,
    r_unshadow,
    r_patched,
    r_cls_patched,
    r_restored,
    len(ctx.events),
    gen_vals,
    capture_type(lambda: call_unbound_recv(False))
    in (("err", "UnboundLocalError"), ("err", "NameError")),
    capture(lambda: call_unbound_arg([], False)),
)


# =========================================================================
# 3. V17-W4: Single-borrow bound object calls (`StringIO`, `BytesIO`, `re`, etc.)
# =========================================================================

def invoke0(m):
    return m()


def invoke1(m, x):
    return m(x)


def invoke_unbound_arg(m, flag):
    if flag:
        x = 0
    return m(x)


sio = io.StringIO("l0\nl1\nl2\nl3\n")
rl = sio.readline
sio_lines = [invoke0(rl) for _ in range(5)]

bio = io.BytesIO(b"b0\nb1\nb2\n")
brl = bio.readline
bio_lines = [invoke0(brl) for _ in range(4)]

pat = re.compile(r"(?P<num>\d+)")
psearch = pat.search
m_obj = invoke1(psearch, "abc123def")
m_span = m_obj.span
m_group = m_obj.group

# Warm zero-clone DirectNativeFast::Fn bound calls (`re.Match.span`/`group`)
spans = [invoke0(m_span) for _ in range(4)]
groups = [invoke1(m_group, g_id) for g_id in (0, 1, "num", 1)]
group_err = capture(lambda: invoke1(m_group, 99))
span_err = capture(lambda: invoke1(m_span, 99))
unbound_match_arg = capture(lambda: invoke_unbound_arg(m_group, False))

# Bound StringIO subclass override, monkey-patch, `__class__` swap, stale stamp
class SubSIO(io.StringIO):
    pass


class OtherSIO(io.StringIO):
    pass


class OverrideSIO(io.StringIO):
    def readline(self, *args):
        return "OVERRIDE"


def call_bound_sio(m):
    return m()


ssio = SubSIO("a\nb\nc\nd\ne\nf\n")
ms = ssio.readline
sio_lifecycle = [call_bound_sio(ms), call_bound_sio(ms)]
# Unrelated class mutation triggers stale-stamp refresh in DirectBoundNativeRoute
SubSIO.unrelated = 42
sio_lifecycle.append(call_bound_sio(ms))
del SubSIO.unrelated
sio_lifecycle.append(call_bound_sio(ms))
# Re-binding after monkey-patch & delete works identically in CPython & PyRust
SubSIO.readline = lambda self: "PATCHED"
sio_lifecycle.append(call_bound_sio(ssio.readline))
del SubSIO.readline
sio_lifecycle.append(call_bound_sio(ssio.readline))
# Override subclass and sibling subclass at the same call site
ov_sio = OverrideSIO("ov\n")
ot_sio = OtherSIO("ot1\not2\n")
sio_lifecycle.append(call_bound_sio(ov_sio.readline))
sio_lifecycle.append(call_bound_sio(ot_sio.readline))
sio_lifecycle.append(call_bound_sio(ms))

# Polymorphic bound-method site mixing Direct, Native, GenSend, and user bound
def call_bound_poly0(fn):
    return fn()


def call_bound_poly1(fn, x):
    return fn(x)


xs_b = []
dq_b = collections.deque()
sio_b = io.StringIO("p1\np2\n")
g_b = echo_gen()
assert next(g_b) == "ready"
poly0_res = [
    call_bound_poly0(sio_b.readline),
    call_bound_poly0(m_obj.span),
    call_bound_poly0(xs_b.__len__),
    call_bound_poly0(dq_b.__len__),
]
poly1_res = [
    call_bound_poly1(xs_b.append, 1),
    call_bound_poly1(dq_b.append, 2),
    call_bound_poly1(g_b.send, 7),
    call_bound_poly1(c1.add, 5),
    call_bound_poly1(m_obj.group, 1),
]
print(
    "bound_native:",
    sio_lines,
    bio_lines,
    spans,
    groups,
    group_err,
    span_err,
    unbound_match_arg,
    sio_lifecycle,
    poly0_res,
    poly1_res,
    xs_b,
    list(dq_b),
)


# =========================================================================
# 4. Single-borrow `deque` native dispatch (edge cases + re-entrant eviction)
# =========================================================================

def dq_append(q, x):
    return q.append(x)


def dq_appendleft(q, x):
    return q.appendleft(x)


def dq_pop(q):
    return q.pop()


def dq_popleft(q):
    return q.popleft()


def dq_bad_arity_push(q):
    return q.append(1, 2)


def dq_bad_arity_pop(q):
    return q.pop(0)


def dq_unbound_arg(q, flag):
    if flag:
        x = 1
    return q.append(x)


q = collections.deque([1, 2, 3])
out_dq = []
for i in range(4, 9):
    dq_append(q, i)
    out_dq.append(dq_popleft(q))
    dq_appendleft(q, -i)
    out_dq.append(dq_pop(q))
print("dq_basic:", out_dq, list(q))

# Empty pop / popleft IndexError
q_empty = collections.deque()
print(
    "dq_empty:",
    capture(lambda: dq_pop(q_empty)),
    capture(lambda: dq_popleft(q_empty)),
    capture_type(lambda: dq_bad_arity_push(q_empty)),
    capture_type(lambda: dq_bad_arity_pop(q_empty)),
    capture(lambda: dq_unbound_arg(q_empty, False)),
)

# maxlen=0 and maxlen=N eviction with re-entrant `__del__` mutating the same
# deque and re-entering the same function (verifies deferred_drop happens AFTER
# releasing both `inst_rc` and `builtin_method_cache` borrows!).
del_log = []


class ReentrantEvict:
    def __init__(self, tag, target_q, reenter):
        self.tag = tag
        self.target_q = target_q
        self.reenter = reenter

    def __del__(self):
        del_log.append(("del", self.tag, len(self.target_q)))
        if self.reenter:
            self.reenter = False
            dq_append(self.target_q, ("from_del", self.tag))


q_max2 = collections.deque(maxlen=2)
dq_append(q_max2, ReentrantEvict("e1", q_max2, True))
dq_append(q_max2, ReentrantEvict("e2", q_max2, False))
# Next append evicts e1; e1.__del__ re-enters dq_append(q_max2, ...)
dq_append(q_max2, "e3")
gc.collect()
print("dq_reentrant_evict:", list(q_max2), del_log)

q_max0 = collections.deque(maxlen=0)
ev0_log = []


class Evict0:
    def __del__(self):
        ev0_log.append("ev0")


for _ in range(3):
    dq_append(q_max0, Evict0())
gc.collect()
print("dq_max0:", len(q_max0), ev0_log)


# Deque subclasses: inherited native method, monkey-patched, instance-shadowed,
# and Python-overridden.
class SubDequePass(collections.deque):
    pass


class SubDequeOverride(collections.deque):
    def append(self, x):
        super().append(("ov", x))

    def popleft(self):
        return ("pl", super().popleft())


def call_sub_dq_append(q, x):
    return q.append(x)


def call_sub_dq_popleft(q):
    return q.popleft()


sdp = SubDequePass()
for i in range(3):
    call_sub_dq_append(sdp, i)
sub_dq_res = [call_sub_dq_popleft(sdp)]

# Instance shadow on deque subclass (note: exact deque has no __dict__, subclass does)
sdp.append = lambda x: ("inst_shadow", x)
sub_dq_res.append(call_sub_dq_append(sdp, 99))
del sdp.append
call_sub_dq_append(sdp, 100)
sub_dq_res.append(list(sdp))

# Class monkey-patch on deque subclass
SubDequePass.append = lambda self, x: ("cls_patch", x)
sub_dq_res.append(call_sub_dq_append(sdp, 200))
del SubDequePass.append
call_sub_dq_append(sdp, 300)
sub_dq_res.append(list(sdp))

# Python-overridden deque subclass (dedicated + polymorphic with plain deque)
sdo = SubDequeOverride()
for i in range(3):
    call_sub_dq_append(sdo, i)
sub_ov_res = [call_sub_dq_popleft(sdo) for _ in range(3)]

# Polymorphic site mixing deque, list, and user class
q_poly = collections.deque()
l_poly = []


class CustomAppend:
    def __init__(self):
        self.items = []

    def append(self, x):
        self.items.append(("custom", x))


ca = CustomAppend()
for target in (q_poly, q_poly, l_poly, ca, q_poly):
    call_poly_append(target, 42)
print("dq_sub_and_poly:", sub_dq_res, sub_ov_res, list(q_poly), l_poly, ca.items)


# =========================================================================
# 5. Hooks parity: `sys.setprofile`, `sys.settrace`, `sys.monitoring`
# =========================================================================

prof_events = []


def profiler(frame, event, arg):
    if event in ("call", "return", "c_call", "c_return"):
        name = frame.f_code.co_name if event in ("call", "return") else getattr(arg, "__name__", str(arg))
        prof_events.append((event, name))


def hooked_workload():
    d = {"k": 1}
    s = set()
    q = collections.deque([10])
    sio = io.StringIO("line1\n")
    rl = sio.readline
    m = pat.search("z99z")
    sp = m.span
    c = Counter(5)
    t1 = type(1) is int
    t2 = 1 if type("x") is int else 0
    v1 = d.get("k", 0)
    s.add(1)
    q.append(20)
    v2 = q.popleft()
    v3 = rl()
    v4 = sp()
    v5 = c.add(3)
    return (t1, t2, v1, len(s), v2, list(q), v3, v4, v5)


# Warm up caches before arming hooks!
assert hooked_workload() == (True, 0, 1, 1, 10, [20], "line1\n", (1, 3), 8)
assert hooked_workload() == (True, 0, 1, 1, 10, [20], "line1\n", (1, 3), 8)

sys.setprofile(profiler)
try:
    res_prof = hooked_workload()
finally:
    sys.setprofile(None)

c_calls = [name for ev, name in prof_events if ev == "c_call"]
c_returns = [name for ev, name in prof_events if ev == "c_return"]
py_calls = [name for ev, name in prof_events if ev == "call"]
py_returns = [name for ev, name in prof_events if ev == "return"]
print("profile_res:", res_prof)
print(
    "profile_has_all:",
    "hooked_workload" in py_calls,
    "hooked_workload" in py_returns,
    "add" in py_calls,
    "add" in py_returns,
    "len" in c_calls,
    "len" in c_returns,
)

trace_lines = []


def tracer(frame, event, arg):
    if event == "line" and frame.f_code.co_name == "hooked_workload":
        trace_lines.append(frame.f_lineno)
    return tracer


sys.settrace(tracer)
try:
    res_trace = hooked_workload()
finally:
    sys.settrace(None)
print("trace_res:", res_trace, len(trace_lines) > 10)

# sys.monitoring parity
TOOL_ID = 3
mon_events = []
sys.monitoring.use_tool_id(TOOL_ID, "v17_d1_test")
try:
    sys.monitoring.set_events(TOOL_ID, sys.monitoring.events.PY_START | sys.monitoring.events.CALL)
    sys.monitoring.register_callback(
        TOOL_ID,
        sys.monitoring.events.PY_START,
        lambda code, offset: mon_events.append(("py_start", code.co_name)),
    )
    sys.monitoring.register_callback(
        TOOL_ID,
        sys.monitoring.events.CALL,
        lambda code, offset, callable_obj, arg0: mon_events.append(
            ("call", getattr(callable_obj, "__name__", type(callable_obj).__name__))
        ),
    )
    res_mon = hooked_workload()
finally:
    sys.monitoring.set_events(TOOL_ID, 0)
    sys.monitoring.free_tool_id(TOOL_ID)

mon_py = [name for kind, name in mon_events if kind == "py_start"]
mon_calls = [name for kind, name in mon_events if kind == "call"]
print(
    "monitoring_res:",
    res_mon,
    "hooked_workload" in mon_py,
    "add" in mon_py,
    "get" in mon_calls,
    "append" in mon_calls,
    "popleft" in mon_calls,
    "readline" in mon_calls,
    "span" in mon_calls,
)
