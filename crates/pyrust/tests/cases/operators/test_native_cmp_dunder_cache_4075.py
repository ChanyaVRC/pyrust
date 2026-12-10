# Issue #4075: Native comparison-dunder inline cache (`UserDunderCacheEntry::NativeHit`).
# Every site below is warmed across multiple iterations and verified for byte-identical
# parity with CPython 3.12.3 across dataclass/datetime/timedelta comparisons, `!=`
# delegation, subtype priority, NotImplemented chaining, class mutation, ABA class reuse,
# megamorphic sites, Python subclass overrides, trace/profile/monitoring hooks, nested
# re-entrancy, non-bool returns, and exception unwinding.

import gc
import sys
from dataclasses import dataclass
from datetime import date, datetime, time, timedelta


def capture(label, fn):
    try:
        val = fn()
    except Exception as exc:
        val = f"{type(exc).__name__}: {exc}"
    print(label, val)


# 1. @dataclass with order=True and order=False: ==, !=, <, <=, >, >=
@dataclass(order=True)
class Point:
    x: int
    y: int


@dataclass(order=False)
class Unordered:
    x: int


def dc_eq(a, b):
    return a == b


def dc_ne(a, b):
    return a != b


def dc_lt(a, b):
    return a < b


def dc_le(a, b):
    return a <= b


def dc_gt(a, b):
    return a > b


def dc_ge(a, b):
    return a >= b


p1 = Point(1, 2)
p2 = Point(1, 2)
p3 = Point(1, 3)
u1 = Unordered(1)
u2 = Unordered(1)
u3 = Unordered(2)

for _ in range(10):
    r_eq = (dc_eq(p1, p2), dc_eq(p1, p3))
    r_ne = (dc_ne(p1, p2), dc_ne(p1, p3))
    r_lt = (dc_lt(p1, p3), dc_lt(p3, p1), dc_lt(p1, p2))
    r_le = (dc_le(p1, p2), dc_le(p1, p3), dc_le(p3, p1))
    r_gt = (dc_gt(p3, p1), dc_gt(p1, p3), dc_gt(p1, p2))
    r_ge = (dc_ge(p1, p2), dc_ge(p3, p1), dc_ge(p1, p3))

print("dc_order_true", r_eq, r_ne, r_lt, r_le, r_gt, r_ge)


def u_eq(a, b):
    return a == b


def u_ne(a, b):
    return a != b


def u_lt(a, b):
    return a < b


for _ in range(10):
    ru_eq = (u_eq(u1, u2), u_eq(u1, u3))
    ru_ne = (u_ne(u1, u2), u_ne(u1, u3))
print("dc_order_false", ru_eq, ru_ne)
capture("dc_order_false_lt", lambda: u_lt(u1, u3))

# Non-instance RHS on warmed sites
def dc_eq_int(a, n):
    return a == n


def dc_ne_int(a, n):
    return a != n


def dc_lt_int(a, n):
    return a < n


for _ in range(8):
    r_non_eq = dc_eq_int(p1, 1)
    r_non_ne = dc_ne_int(p1, 1)
print("dc_non_instance", r_non_eq, r_non_ne)
capture("dc_non_instance_lt", lambda: dc_lt_int(p1, 1))
capture("dc_non_instance_lt_warm", lambda: dc_lt_int(p1, 1))


# 2. Subclass RHS subtype-priority (Base == Sub MUST call Sub.__eq__ first;
#    Base < Sub MUST call Sub.__gt__ first) + NotImplemented fallback chain
calls = []


class SubPoint(Point):
    def __eq__(self, other):
        calls.append(("SubPoint.__eq__", type(other).__name__))
        return "sub-eq"

    def __gt__(self, other):
        calls.append(("SubPoint.__gt__", type(other).__name__))
        return "sub-gt"


class SubPointNI(Point):
    def __eq__(self, other):
        calls.append(("SubPointNI.__eq__", type(other).__name__))
        return NotImplemented

    def __gt__(self, other):
        calls.append(("SubPointNI.__gt__", type(other).__name__))
        return NotImplemented


def site_base_eq(a, b):
    return a == b


def site_base_lt(a, b):
    return a < b


# Warm with exact Point == Point / Point < Point first, then pass subclass RHS!
for _ in range(8):
    assert site_base_eq(p1, p2) is True
    assert site_base_lt(p1, p3) is True

sp = SubPoint(1, 2)
sp_ni = SubPointNI(1, 3)

calls.clear()
print("base_eq_sub", site_base_eq(p1, sp), calls)
calls.clear()
print("base_lt_sub", site_base_lt(p1, sp), calls)
calls.clear()
print("base_eq_sub_ni", site_base_eq(p1, sp_ni), calls)
calls.clear()
capture("base_lt_sub_ni", lambda: site_base_lt(p1, sp_ni))
print("base_lt_sub_ni_calls", calls)

# Direct cold-site subtype priority
def site_sub_cold_eq(a, b):
    return a == b


def site_sub_cold_lt(a, b):
    return a < b


calls.clear()
print("cold_sub", [site_sub_cold_eq(p1, sp) for _ in range(4)], [site_sub_cold_lt(p1, sp) for _ in range(4)], calls)


# Reflected dunder on unrelated class when dataclass returns NotImplemented
class Reflector:
    def __eq__(self, other):
        calls.append(("Reflector.__eq__", type(other).__name__))
        return "reflected-eq"

    def __gt__(self, other):
        calls.append(("Reflector.__gt__", type(other).__name__))
        return "reflected-gt"


def site_dc_refl_eq(a, b):
    return a == b


def site_dc_refl_lt(a, b):
    return a < b


ref = Reflector()
calls.clear()
print(
    "dc_reflected",
    [site_dc_refl_eq(p1, ref) for _ in range(4)],
    [site_dc_refl_lt(p1, ref) for _ in range(4)],
    calls,
)


# 3. datetime.date, datetime.datetime (subclass of date!), datetime.time, datetime.timedelta
d1 = date(2024, 6, 1)
d2 = date(2024, 6, 1)
d3 = date(2024, 6, 2)
dt1 = datetime(2024, 6, 1, 0, 0, 0)
dt2 = datetime(2024, 6, 1, 12, 0, 0)
td1 = timedelta(days=1, seconds=10)
td2 = timedelta(days=1, seconds=10)
td3 = timedelta(days=2)
t1 = time(10, 0)
t2 = time(11, 0)


def cmp_all(a, b):
    return (a == b, a != b, a < b, a <= b, a > b, a >= b)


def d_eq(a, b):
    return a == b


def d_ne(a, b):
    return a != b


def d_lt(a, b):
    return a < b


def td_eq(a, b):
    return a == b


def td_ne(a, b):
    return a != b


def td_lt(a, b):
    return a < b


for _ in range(10):
    rd = (d_eq(d1, d2), d_eq(d1, d3), d_ne(d1, d2), d_ne(d1, d3), d_lt(d1, d3), d_lt(d3, d1))
    rtd = (td_eq(td1, td2), td_eq(td1, td3), td_ne(td1, td2), td_ne(td1, td3), td_lt(td1, td3), td_lt(td3, td1))
print("date_td_warm", rd, rtd)
print("date_cmp_all", cmp_all(d1, d3), cmp_all(d1, d2))
print("datetime_cmp_all", cmp_all(dt1, dt2), cmp_all(dt1, dt1))
print("timedelta_cmp_all", cmp_all(td1, td3), cmp_all(td1, td2))
print("time_cmp_all", cmp_all(t1, t2), cmp_all(t1, t1))

# date vs datetime (datetime is a proper subclass of date!)
def site_date_dt_eq(a, b):
    return a == b


def site_date_dt_ne(a, b):
    return a != b


def site_date_dt_lt(a, b):
    return a < b


# Warm with date == date first, then compare date vs datetime
for _ in range(6):
    assert site_date_dt_eq(d1, d2) is True
    assert site_date_dt_ne(d1, d3) is True
    assert site_date_dt_lt(d1, d3) is True

print("date_eq_datetime", site_date_dt_eq(d1, dt1), site_date_dt_eq(dt1, d1))
print("date_ne_datetime", site_date_dt_ne(d1, dt1), site_date_dt_ne(dt1, d1))
capture("date_lt_datetime", lambda: site_date_dt_lt(d1, dt1))
capture("datetime_lt_date", lambda: site_date_dt_lt(dt1, d1))


# 4. Class mutation after cache warmup (patch + delete)
@dataclass(order=True)
class MutDC:
    v: int


def mut_eq(a, b):
    return a == b


def mut_lt(a, b):
    return a < b


m1, m2 = MutDC(1), MutDC(2)
print("mut_before", [mut_eq(m1, MutDC(1)) for _ in range(4)], [mut_lt(m1, m2) for _ in range(4)])

MutDC.__eq__ = lambda self, other: f"patched-eq:{self.v}:{other.v}"
print("mut_patched_eq", [mut_eq(m1, m2) for _ in range(4)])

del MutDC.__eq__
print("mut_del_eq", mut_eq(m1, m1), mut_eq(m1, MutDC(1)))

MutDC.__lt__ = lambda self, other: f"patched-lt:{self.v}:{other.v}"
print("mut_patched_lt", [mut_lt(m1, m2) for _ in range(4)])

del MutDC.__lt__
capture("mut_del_lt", lambda: mut_lt(m1, m2))


# 5. Class GC / address reuse (ABA safety)
def aba_eq(a, b):
    return a == b


def aba_lt(a, b):
    return a < b


aba_ok = True
for i in range(40):
    @dataclass(order=True)
    class Ephemeral:
        v: int

    e1 = Ephemeral(i)
    e2 = Ephemeral(i)
    e3 = Ephemeral(i + 1)
    if not (aba_eq(e1, e2) is True and aba_eq(e1, e3) is False and aba_lt(e1, e3) is True and aba_lt(e3, e1) is False):
        aba_ok = False
    del Ephemeral, e1, e2, e3
    if i % 10 == 0:
        gc.collect()
print("aba_safety", aba_ok)


# 6. Megamorphic site alternating distinct native and Python classes
class PyNum:
    def __init__(self, v):
        self.v = v

    def __eq__(self, other):
        return isinstance(other, PyNum) and self.v == other.v

    def __lt__(self, other):
        if isinstance(other, PyNum):
            return self.v < other.v
        return NotImplemented


def mega_eq(a, b):
    return a == b


def mega_lt(a, b):
    return a < b


pairs = [
    (p1, p2),
    (d1, d2),
    (td1, td2),
    (PyNum(5), PyNum(5)),
    (p1, p3),
    (d1, d3),
    (td1, td3),
    (PyNum(5), PyNum(6)),
]
mega_eq_res = [mega_eq(a, b) for a, b in pairs]
mega_lt_res = [mega_lt(a, b) for a, b in pairs]
print("megamorphic", mega_eq_res, mega_lt_res)


# 7. User class subclassing a native class (MyDate(date)) overriding __eq__ / __lt__
class MyDate(date):
    def __eq__(self, other):
        return ("mydate-eq", self.year, getattr(other, "year", other))

    def __lt__(self, other):
        return ("mydate-lt", self.day, getattr(other, "day", other))


def mydate_eq(a, b):
    return a == b


def mydate_lt(a, b):
    return a < b


md1 = MyDate(2024, 6, 1)
md2 = MyDate(2024, 6, 2)
print("mydate_override", [mydate_eq(md1, md2) for _ in range(4)], [mydate_lt(md1, md2) for _ in range(4)])
print("date_vs_mydate", d1 == md1, d1 < md2)


# 8. sys.settrace / sys.setprofile / sys.monitoring armed
def hook_cmp(a, b):
    return a == b


# Warm cache before arming hooks
for _ in range(6):
    assert hook_cmp(d1, d2) is True

trace_events = []


def tracer(frame, event, arg):
    if frame.f_code.co_name == "hook_cmp" and event in ("call", "return"):
        trace_events.append(event)
    return tracer


sys.settrace(tracer)
try:
    t_res = hook_cmp(d1, d2)
finally:
    sys.settrace(None)

prof_events = []


def profiler(frame, event, arg):
    if frame.f_code.co_name == "hook_cmp" and event in ("call", "return"):
        prof_events.append(event)


sys.setprofile(profiler)
try:
    p_res = hook_cmp(d1, d2)
finally:
    sys.setprofile(None)

mon_events = []
tool_id = 5
sys.monitoring.use_tool_id(tool_id, "test_native_cmp_4075")
try:
    def on_start(code, offset):
        if code.co_name == "hook_cmp":
            mon_events.append("py_start")

    def on_return(code, offset, retval):
        if code.co_name == "hook_cmp":
            mon_events.append("py_return")

    sys.monitoring.register_callback(tool_id, sys.monitoring.events.PY_START, on_start)
    sys.monitoring.register_callback(tool_id, sys.monitoring.events.PY_RETURN, on_return)
    sys.monitoring.set_events(
        tool_id,
        sys.monitoring.events.PY_START | sys.monitoring.events.PY_RETURN,
    )
    m_res = hook_cmp(d1, d2)
finally:
    sys.monitoring.set_events(tool_id, 0)
    sys.monitoring.free_tool_id(tool_id)

print("hooks", t_res, trace_events, p_res, prof_events, m_res, mon_events, hook_cmp(d1, d3))


# 9. Nested / re-entrant comparisons and exceptions raised mid-comparison
reentrant_log = []


class ReentrantField:
    def __init__(self, tag, boom=False):
        self.tag = tag
        self.boom = boom

    def __eq__(self, other):
        reentrant_log.append(("enter", self.tag, other.tag))
        # Re-enter native date comparison and dataclass comparison mid-flight
        inner_dt = d_eq(d1, d2)
        inner_dc = dc_eq(p1, p2)
        reentrant_log.append(("inner", inner_dt, inner_dc))
        if self.boom:
            raise ValueError(f"boom:{self.tag}")
        return self.tag == other.tag


@dataclass
class Outer:
    f: object


def outer_eq(a, b):
    return a == b


o1 = Outer(ReentrantField("a"))
o2 = Outer(ReentrantField("a"))
o_boom = Outer(ReentrantField("x", boom=True))

for _ in range(4):
    reentrant_log.clear()
    r_re = outer_eq(o1, o2)
print("reentrant_ok", r_re, reentrant_log)

reentrant_log.clear()
capture("reentrant_raise", lambda: outer_eq(o_boom, o2))
print("reentrant_raise_log", reentrant_log)
# Cache and interpreter state must remain intact after unwinding
reentrant_log.clear()
print("reentrant_after_raise", outer_eq(o1, o2), len(reentrant_log))


# 10. Non-bool truthy / falsy return values from field __eq__ (and != negation)
class WeirdResult:
    def __init__(self, truthy, label):
        self.truthy = truthy
        self.label = label

    def __bool__(self):
        return self.truthy

    def __repr__(self):
        return f"WeirdResult({self.label!r})"


class NonBoolField:
    def __init__(self, truthy, label):
        self.truthy = truthy
        self.label = label

    def __eq__(self, other):
        return WeirdResult(self.truthy, self.label)

    def __lt__(self, other):
        return WeirdResult(self.truthy, f"lt:{self.label}")


@dataclass(order=True)
class NonBoolBox:
    item: object


def nb_eq(a, b):
    return a == b


def nb_ne(a, b):
    return a != b


def nb_lt(a, b):
    return a < b


bt1 = NonBoolBox(NonBoolField(True, "yes1"))
bt2 = NonBoolBox(NonBoolField(True, "yes2"))
bf1 = NonBoolBox(NonBoolField(False, "no1"))
bf2 = NonBoolBox(NonBoolField(False, "no2"))
for _ in range(4):
    r_nb_eq_t = nb_eq(bt1, bt2)
    r_nb_eq_f = nb_eq(bf1, bf2)
    r_nb_ne_t = nb_ne(bt1, bt2)
    r_nb_ne_f = nb_ne(bf1, bf2)
    r_nb_lt_t = nb_lt(bt1, bf1)
    r_nb_lt_f = nb_lt(bf1, bt1)
print("non_bool", r_nb_eq_t, r_nb_eq_f, r_nb_ne_t, r_nb_ne_f, r_nb_lt_t, r_nb_lt_f)
