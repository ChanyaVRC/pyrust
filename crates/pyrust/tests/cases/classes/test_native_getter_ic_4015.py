# Parity tests for the native `#[getter]` attribute inline cache (issue #4015).
#
# Native getters (`io.StringIO.closed`, `datetime.date.year`,
# `re.Match.lastindex`, `array.array.typecode`, ...) are getset descriptors in
# CPython.  Every section drives one `GetAttr` site repeatedly so its inline
# cache is warm, then changes the receiver class, the class dict, the getter's
# outcome or the installed hooks, and checks the site still reports exactly
# what generic lookup would.

import array
import datetime
import gc
import inspect
import io
import re
import sys
import traceback
import weakref


# --- 1. Warm sites over several native getter families ----------------------
def read_closed(o):
    return o.closed


def read_year(o):
    return o.year


def read_lastindex(o):
    return o.lastindex


def read_typecode(o):
    return o.typecode


sio = io.StringIO("abc")
day = datetime.date(2024, 5, 6)
match = re.match(r"(a)(b)?", "ab")
arr = array.array("i", [1, 2, 3])
warm = []
for i in range(8):
    if i == 5:
        sio.close()
    warm.append(
        (read_closed(sio), read_year(day), read_lastindex(match), read_typecode(arr))
    )
print("warm", warm)
print("other_values", read_year(datetime.date(1999, 1, 2)), read_typecode(array.array("d")))
print("lastindex_none", read_lastindex(re.match(r"a", "a")))


# --- 2. Subclass overriding the native property, alternating receivers -------
class SubIO(io.StringIO):
    @property
    def closed(self):
        return "sub-closed"


class PlainSub(io.StringIO):
    pass


class Duck:
    closed = "duck-closed"


class DuckSlots:
    __slots__ = ("closed",)

    def __init__(self):
        self.closed = "slot-closed"


receivers = [
    io.StringIO(),
    SubIO(),
    PlainSub(),
    Duck(),
    DuckSlots(),
    io.BytesIO(),
    io.StringIO(),
]
receivers[-1].close()
mixed = []
for i in range(4):
    for r in receivers:
        mixed.append(read_closed(r))
print("mixed_receivers", mixed[: len(receivers)], mixed == mixed[: len(receivers)] * 4)


# Base and subclass instances alternating at one site, then monomorphic again.
def read_alt(o):
    return o.closed


base, sub = io.StringIO(), SubIO()
alt = [read_alt(base if i % 2 else sub) for i in range(10)]
print("alternating", alt)
print("after_alternating", [read_alt(base) for _ in range(5)])


# --- 3. Monkeypatching / deleting a property on a Python subclass mid-loop ---
def loop_patch(obj):
    out = []
    for i in range(12):
        if i == 3:
            PlainSub.closed = property(lambda self: "patched")
        elif i == 6:
            del PlainSub.closed
        elif i == 9:
            obj.close()
        out.append(obj.closed)
    return out


print("midloop_patch", loop_patch(PlainSub()))

try:
    del PlainSub.closed
except AttributeError as exc:
    print("del_missing", type(exc).__name__, str(exc))


class Overrides(io.StringIO):
    @property
    def closed(self):
        return "own"


def loop_del_override(obj):
    out = []
    for i in range(8):
        if i == 4:
            del Overrides.closed
        out.append(obj.closed)
    return out


print("midloop_del_override", loop_del_override(Overrides()))
try:
    del Overrides.closed
except AttributeError as exc:
    print("del_override_again", type(exc).__name__, str(exc))


# --- 4. sys.setprofile / sys.monitoring event logs around warm getter sites --
def profiled_reader(o, d):
    total = 0
    for _ in range(3):
        if not o.closed:
            total += d.year
    return total


def py_helper(o):
    return o.closed


def profiled_mixed(o):
    return (o.closed, py_helper(o), len("ab"))


fresh = io.StringIO()
for _ in range(8):
    profiled_reader(fresh, day)
    profiled_mixed(fresh)

prof_events = []


def profiler(frame, event, arg):
    name = frame.f_code.co_name
    if name in ("profiled_reader", "profiled_mixed", "py_helper"):
        if event in ("call", "return"):
            prof_events.append((name, event, arg if event == "return" else None))
        elif event in ("c_call", "c_return") and getattr(arg, "__name__", "") == "len":
            prof_events.append((name, event, "len"))


results = []
for i in range(6):
    if i == 3:
        sys.setprofile(profiler)
    results.append((profiled_reader(fresh, day), profiled_mixed(fresh)))
sys.setprofile(None)
print("setprofile_results", results)
print("setprofile_events", prof_events)
results_after = [profiled_reader(fresh, day) for _ in range(4)]
print("after_profile", results_after)

trace_events = []


def tracer(frame, event, arg):
    if frame.f_code.co_name == "profiled_reader":
        trace_events.append((event, frame.f_lineno - profiled_reader.__code__.co_firstlineno))
    return tracer


sys.settrace(tracer)
traced_total = profiled_reader(fresh, day)
sys.settrace(None)
print("settrace", traced_total, trace_events)

mon = sys.monitoring
TOOL = 4
mon.use_tool_id(TOOL, "native-getter-ic")
mon_events = []
watched = {profiled_reader.__code__, profiled_mixed.__code__, py_helper.__code__}


def on_start(code, offset):
    if code in watched:
        mon_events.append(("start", code.co_name))


def on_return(code, offset, value):
    if code in watched:
        mon_events.append(("return", code.co_name, value))


mon.register_callback(TOOL, mon.events.PY_START, on_start)
mon.register_callback(TOOL, mon.events.PY_RETURN, on_return)
mon.set_events(TOOL, mon.events.PY_START | mon.events.PY_RETURN)
try:
    mon_results = (profiled_reader(fresh, day), profiled_mixed(fresh))
finally:
    mon.set_events(TOOL, 0)
    mon.register_callback(TOOL, mon.events.PY_START, None)
    mon.register_callback(TOOL, mon.events.PY_RETURN, None)
    mon.free_tool_id(TOOL)
print("monitoring", mon_results, mon_events)
print("after_monitoring", [profiled_mixed(fresh) for _ in range(3)])


# --- 5. Getter raising at a cached site inside try/except --------------------
def read_newlines(o):
    try:
        return o.newlines
    except ValueError as exc:
        return ("caught", type(exc).__name__, str(exc))


def read_newlines_raw(o):
    return o.newlines


READ_RAW_LINE = inspect.getsourcelines(read_newlines_raw)[1] + 1

live = io.StringIO("x\ny\n")
dead = io.StringIO()
dead.close()
for _ in range(6):
    assert read_newlines(live) is None
    assert read_newlines_raw(live) is None
print("raise_in_try", [read_newlines(o) for o in (live, dead, live)])
for i in range(3):
    try:
        read_newlines_raw(dead)
    except ValueError as exc:
        frames = traceback.extract_tb(exc.__traceback__)
        if i == 0:
            print(
                "raise_tb",
                type(exc).__name__,
                str(exc),
                frames[-1].name,
                frames[-1].lineno == READ_RAW_LINE,
                exc.__context__ is None,
            )
print("raise_recovered", read_newlines_raw(live))

uninit = io.StringIO.__new__(io.StringIO)
for _ in range(2):
    print("uninit_newlines", read_newlines(uninit))


# --- 6. __getattr__ on a subclass must see the getter's AttributeError -------
class NamedBytes(io.BytesIO):
    name = "named-buffer"


class Wrapper(io.TextIOWrapper):
    pass


class HookedWrapper(io.TextIOWrapper):
    def __getattr__(self, name):
        return "hook:" + name


def read_name(o):
    try:
        return o.name
    except AttributeError as exc:
        return ("AttributeError", str(exc))


named = Wrapper(NamedBytes(), encoding="utf-8")
anonymous = Wrapper(io.BytesIO(), encoding="utf-8")
for _ in range(6):
    assert read_name(named) == "named-buffer"
print("name_missing", read_name(anonymous))
hooked = HookedWrapper(io.BytesIO(), encoding="utf-8")
print("hooked", [read_name(hooked) for _ in range(4)])
Wrapper.__getattr__ = lambda self, name: "late:" + name
print("late_hook", [read_name(anonymous) for _ in range(3)], read_name(named))
del Wrapper.__getattr__
print("hook_removed", read_name(anonymous), read_name(named))


# --- 7. Cached sites hold receiver classes weakly ----------------------------
def make_and_read():
    class Temp(io.StringIO):
        pass

    t = Temp()
    seen = [read_closed(t) for _ in range(6)]
    return seen, weakref.ref(Temp)


seen, temp_ref = make_and_read()
gc.collect()
print("weak_class", seen, temp_ref() is None)


# --- 8. Methods with interpreter-routed calls used as a property fget --------
class Group(BaseExceptionGroup):
    derived = property(BaseExceptionGroup.derive)
    halves = property(BaseExceptionGroup.split)


def read_derived(o):
    try:
        return o.derived
    except TypeError as exc:
        return ("TypeError", str(exc))


def read_halves(o):
    try:
        return o.halves
    except TypeError as exc:
        return ("TypeError", str(exc))


group = Group("msg", [ValueError("x")])
print("routed_derive", [read_derived(group) for _ in range(4)])
print("routed_split", [read_halves(group) for _ in range(4)])
print("final", read_closed(io.StringIO()), read_year(datetime.date(2000, 1, 1)))
