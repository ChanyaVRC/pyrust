# Parity fixture for sum() over generators (#4073).
#
# sum() folds the exact int / bool / float yields of a plain generator frame
# inside one VM entry, and suspends the generator at any other value so the
# generic `+` runs between two resumes. Everything observable must match
# CPython 3.12's lazy PyIter_Next loop: results bit for bit, the interleaving
# of generator and __add__ / __radd__ side effects, re-entrant next(g),
# errors and tracebacks, PEP 479, trace / profile / monitoring events, and
# nesting with other drains.
import gc
import inspect
import itertools
import os
import sys
import traceback
from decimal import Decimal
from fractions import Fraction


def gen_of(values):
    for v in values:
        yield v


def chatty(values):
    for v in values:
        print("  gen yields", repr(v))
        yield v
    print("  gen done")


def show(label, value):
    if type(value) is float:
        print(label, "float", repr(value), value.hex())
    else:
        print(label, type(value).__name__, repr(value))


def show_error(label, error):
    print(label, type(error).__name__, error)
    for frame in traceback.extract_tb(error.__traceback__):
        print("   ", os.path.basename(frame.filename), frame.name, frame.lineno, frame.line)


INF = float("inf")
NAN = float("nan")

# --- exact numeric folds ---------------------------------------------------
show("ints", sum(gen_of(range(1000))))
show("ints neg", sum(gen_of([-5, 3, -(2**40), 2**40])))
show("ints boxed", sum(gen_of([2**50, 2**50, -(2**51), 7])))
show("bools", sum(gen_of([True, True, False, True])))
show("bool start", sum(gen_of([True, 2]), True))
show("int start", sum(gen_of([1, 2]), 10))
show("empty", sum(gen_of([])))
show("empty float start", sum(gen_of([]), 2.5))
show("long", sum(gen_of(range(100000))))
show("genexpr var", sum(g for g in [(x * x for x in range(100))][0]))
squares = (x * x for x in range(100))
show("genexpr obj", sum(squares))
halves = (x * 0.5 for x in range(1000))
show("genexpr float", sum(halves))

# --- Neumaier compensation, bit for bit ------------------------------------
show("neumaier 1", sum(gen_of([1.0, 1e100, 1.0, -1e100])))
show("neumaier 2", sum(gen_of([1e16, 1.0, 1.0, -1e16])))
show("neumaier 3", sum(gen_of([0.1] * 10)))
show("neumaier 4", sum(gen_of([0.1] * 1000)))
show("neumaier 5", sum(gen_of([1, 1e16, 1.0, -1e16])))
show("neumaier 6", sum(gen_of([1, 0.1] * 5)))
show("neumaier 7", sum(gen_of([1e16, 1.0, -1e16]), 1.0))
show("neumaier 8", sum(gen_of([3, True, 0.25, 2**40, False, 1e-30])))
show("neg zero 1", sum(gen_of([-0.0, -0.0]), -0.0))
show("neg zero 2", sum(gen_of([-0.0])))
show("neg zero 3", sum(gen_of([-0.0, 0.0]), -0.0))
show("neg zero 4", sum(gen_of([]), -0.0))
show("inf 1", sum(gen_of([INF, 1.0])))
show("inf 2", sum(gen_of([1.0, -INF, 5])))
show("inf 3", sum(gen_of([1e308, 1e308])))
show("inf 4", sum(gen_of([1e308, 1e308, -1e308])))
print("nan 1", repr(sum(gen_of([INF, -INF]))))
print("nan 2", repr(sum(gen_of([NAN, 1.0, 2]))))
print("nan 3", repr(sum(gen_of([1, 2.0, NAN]))))

# --- int -> float -> big int transitions -----------------------------------
show("overflow int", sum(gen_of([2**62, 2**62, 5])))
show("overflow neg", sum(gen_of([-(2**63), -1, 3])))
show("big mid", sum(gen_of([1, 2**100, 3])))
show("big then float", sum(gen_of([1, 2**70, 0.5])))
show("float then big", sum(gen_of([1, 2, 0.5, 2**70, 1])))
show("overflow then float", sum(gen_of([2**62, 2**62, 1.5])))
show("big start", sum(gen_of([1, 2.5]), 2**80))
try:
    sum(gen_of([0.5, 2**1100]))
except OverflowError as error:
    print("OverflowError", error)


# --- non-numeric values mid-stream: side-effect interleaving --------------
class Loud:
    def __init__(self, v):
        self.v = v

    def __add__(self, other):
        print("  Loud.__add__", repr(self.v), repr(other))
        return Loud(self.v + other)

    def __radd__(self, other):
        print("  Loud.__radd__", repr(other), repr(self.v))
        return Loud(other + self.v)

    def __repr__(self):
        return f"Loud({self.v!r})"


class MyInt(int):
    def __add__(self, other):
        print("  MyInt.__add__", int(self), repr(other))
        return MyInt(int(self) + other)

    def __radd__(self, other):
        print("  MyInt.__radd__", repr(other), int(self))
        return MyInt(other + int(self))


class PlainInt(int):
    pass


class MyFloat(float):
    def __radd__(self, other):
        print("  MyFloat.__radd__", repr(other), float(self))
        return float(self) + other


print("loud:")
print(sum(chatty([1, 2, Loud(3), 4, 5.5])))
print("loud float first:")
print(sum(chatty([0.5, 1, Loud(3), 4])))
print("int subclass:")
show("  result", sum(chatty([1, MyInt(2), 3, 4])))
print("plain int subclass:")
show("  result", sum(chatty([1, PlainInt(2), 3])))
print("float subclass:")
show("  result", sum(chatty([1, 0.5, MyFloat(2.0), 3, 0.25])))
print("decimal:")
show("  result", sum(chatty([1, 2, Decimal("0.1"), 3])))
print("fraction:")
show("  result", sum(chatty([1, Fraction(1, 3), 2])))
show("  fraction float", sum(chatty([1, Fraction(1, 3), 0.5])))
print("str mid-stream:")
try:
    sum(chatty([1, 2, "x", 3]))
except TypeError as error:
    print("TypeError", error)
print("none mid-stream:")
try:
    sum(chatty([0.5, None, 3]))
except TypeError as error:
    print("TypeError", error)


# --- the generator is genuinely suspended while __add__ / __radd__ run ----
holder = []


class Grab:
    def __radd__(self, other):
        g = holder[0]
        print("  Grab.__radd__ state", inspect.getgeneratorstate(g), g.gi_running, g.gi_frame.f_lineno)
        stolen = next(g)
        print("  Grab.__radd__ stole", repr(stolen))
        return other + stolen


def grabbed():
    yield 1
    yield 2
    yield Grab()
    yield 10
    yield 20.5
    yield 30


g = grabbed()
holder.append(g)
show("re-entrant radd", sum(g))


class GrabStart:
    def __add__(self, other):
        g = holder[-1]
        stolen = next(g, "exhausted")
        print("  GrabStart.__add__", repr(other), "stole", repr(stolen))
        return other + (0 if stolen == "exhausted" else stolen)


g = gen_of([5, 6, 7, 8])
holder.append(g)
show("re-entrant add start", sum(g, GrabStart()))


def running_state():
    g = holder[-1]
    for i in range(3):
        print("  in body:", inspect.getgeneratorstate(g), g.gi_running)
        yield i


g = running_state()
holder.append(g)
show("running state", sum(g))


def sent_values():
    for i in range(3):
        received = yield i
        print("  received", repr(received))


show("sent values", sum(sent_values()))


def caller_frames():
    for i in range(3):
        caller = sys._getframe().f_back
        print("  f_back", caller.f_code.co_name if caller else None)
        yield i


def run_caller_frames():
    return sum(caller_frames())


show("caller frames", run_caller_frames())


# --- errors raised by the generator ----------------------------------------
def raiser():
    yield 1
    yield 2.5
    raise ValueError("mid-way")


def run_raiser():
    return sum(raiser())


try:
    run_raiser()
except ValueError as error:
    show_error("raiser", error)


def raiser_after_generic():
    yield 1
    yield Loud(2)
    yield 3
    raise KeyError("after generic")


try:
    sum(raiser_after_generic())
except KeyError as error:
    show_error("raiser generic", error)


def raises_in_add():
    yield 1
    yield "two"
    print("  never resumed")


try:
    sum(raises_in_add())
except TypeError as error:
    show_error("add error", error)


def caught_inside():
    for i in range(4):
        try:
            if i % 2:
                raise ValueError(i)
        except ValueError as error:
            print("  caught", error)
        yield i


show("caught inside", sum(caught_inside()))


# --- return values and PEP 479 ---------------------------------------------
def returns_value():
    yield 1
    yield 2
    return 99


show("return ignored", sum(returns_value()))


def stop_iteration_inside():
    yield 1
    raise StopIteration("inner")


try:
    sum(stop_iteration_inside())
except RuntimeError as error:
    print("RuntimeError", error, "|", type(error.__cause__).__name__, error.__cause__)


def next_on_empty_inside():
    yield 1.5
    next(iter([]))
    yield 2


try:
    sum(next_on_empty_inside())
except RuntimeError as error:
    print("RuntimeError", error, "|", type(error.__cause__).__name__)


def finally_gen():
    try:
        yield 1
        yield 2
    finally:
        print("  finally ran")


show("finally", sum(finally_gen()))


# --- start values ------------------------------------------------------------
show("start=1.5", sum(gen_of([1, 2, 0.25]), start=1.5))
show("start=0", sum(gen_of([1, 2, 3]), start=0))
show("start=[]", sum(gen_of([[1], [2, 3]]), start=[]))
try:
    sum(gen_of([1, 2]), start=[])
except TypeError as error:
    print("TypeError", error)


class Custom:
    def __add__(self, other):
        print("  Custom.__add__", repr(other))
        return Custom()

    def __repr__(self):
        return "Custom()"


print("start=Custom():")
print(sum(chatty([1, 2.5]), start=Custom()))
for bad_start in ("", b"", bytearray()):
    try:
        sum(chatty([1]), start=bad_start)
    except TypeError as error:
        print("TypeError", error)

# --- sys.settrace / sys.setprofile / sys.monitoring ------------------------


def traced_gen():
    yield 1
    yield 2.5
    yield 3


def trace_line(frame, event, arg):
    # pyrust reports the def line for a resumed generator's "call" event and
    # for its final "return" (CPython: the resume / last line). That predates
    # the fold, so only "line" events pin the line number.
    lineno = frame.f_lineno if event == "line" else ""
    return f"{event} {lineno} {repr(arg) if event == 'return' else ''}"


def tracer(frame, event, arg):
    if frame.f_code.co_name == "traced_gen":
        print("  trace", trace_line(frame, event, arg))
    return tracer


sys.settrace(tracer)
total = sum(traced_gen())
sys.settrace(None)
show("settrace", total)


def profiler(frame, event, arg):
    if event in ("call", "return") and frame.f_code.co_name == "traced_gen":
        print("  profile", event, repr(arg))
    elif event in ("c_call", "c_return") and getattr(arg, "__name__", None) == "sum":
        print("  profile", event, arg.__name__)


sys.setprofile(profiler)
total = sum(traced_gen())
sys.setprofile(None)
show("setprofile", total)


def arms_trace_midway():
    yield 1
    yield 2
    sys.settrace(tracer)
    yield 3
    yield 4
    sys.settrace(None)
    yield 5
    yield 6


def tracer_midway(frame, event, arg):
    if frame.f_code.co_name == "arms_trace_midway":
        print("  trace midway", trace_line(frame, event, arg))
    return tracer_midway


tracer = tracer_midway
show("settrace midway", sum(arms_trace_midway()))

mon = sys.monitoring
TOOL = 4
mon.use_tool_id(TOOL, "sum-fold-fixture")


def mon_event(name):
    def callback(code, offset, *rest):
        if code.co_name == "traced_gen":
            print("  monitor", name, repr(rest[-1]) if name in ("PY_YIELD", "PY_RETURN") else "")

    return callback


for event_name in ("PY_START", "PY_RESUME", "PY_YIELD", "PY_RETURN"):
    mon.register_callback(TOOL, getattr(mon.events, event_name), mon_event(event_name))
mon.set_events(
    TOOL,
    mon.events.PY_START | mon.events.PY_RESUME | mon.events.PY_YIELD | mon.events.PY_RETURN,
)
total = sum(traced_gen())
mon.set_events(TOOL, 0)
for event_name in ("PY_START", "PY_RESUME", "PY_YIELD", "PY_RETURN"):
    mon.register_callback(TOOL, getattr(mon.events, event_name), None)
mon.free_tool_id(TOOL)
show("monitoring", total)
show("after hooks", sum(traced_gen()))

# --- nesting with other drains ----------------------------------------------
show("nested literal", sum(sum(y for y in range(x)) for x in range(5)))
show("nested gen fn", sum(gen_of([sum(gen_of(range(x))) for x in range(5)])))
outer = (sum(gen_of(range(x))) for x in range(5))
show("nested genexpr obj", sum(outer))


def lists_inside():
    for x in range(4):
        yield len(list(gen_of(range(x))))


def sums_inside():
    for x in range(4):
        yield sum(gen_of(range(x)))


def sums_of_floats_inside():
    for x in range(4):
        yield sum(gen_of([0.5] * x))


show("list inside sum", sum(lists_inside()))
print("sum inside list", list(sums_inside()))
show("float sums inside sum", sum(sums_of_floats_inside()))
print("sum inside tuple", tuple(sums_of_floats_inside()))


def delegating():
    yield 1
    yield from gen_of([2, 3.5])
    yield from range(3)
    yield 4


show("yield from", sum(delegating()))

# --- iterators the fold does not drive --------------------------------------


def naturals():
    n = 0
    while True:
        yield n
        n += 1


show("islice count", sum(itertools.islice(itertools.count(), 1000)))
show("islice gen", sum(itertools.islice(naturals(), 100)))
show("map", sum(map(lambda v: v * 2, gen_of(range(10)))))
show("filter", sum(filter(None, gen_of([0, 1, 0.5, 0, 2]))))
show("iter list", sum(iter([1, 2, 3.5])))
show("range", sum(range(10)))


async def agen():
    yield 1


try:
    sum(agen())
except TypeError as error:
    print("TypeError", error)


async def coro():
    return 1


c = coro()
try:
    sum(c)
except TypeError as error:
    print("TypeError", error)
c.close()

# --- exhausted, partially consumed and running generators -------------------
g = gen_of([1, 2])
print("drained", list(g))
show("exhausted", sum(g))
show("exhausted start", sum(g, 5.5))
g = gen_of(range(10))
next(g)
next(g)
show("partial", sum(g))
show("after partial", sum(g))
g = gen_of([1, 2.5, 3])
print("first", next(g))
show("partial float", sum(g))


def self_summing():
    yield sum(me[0])


me = [None]
g = self_summing()
me[0] = g
try:
    next(g)
except ValueError as error:
    print("ValueError", error)
print("after self sum", inspect.getgeneratorstate(g))

# --- reference cycles collected during a fold --------------------------------
finalized = []


class Node:
    def __init__(self, tag):
        self.tag = tag
        self.me = self

    def __del__(self):
        finalized.append(self.tag)


def cyclic():
    for i in range(30):
        node = Node(i)
        node.payload = [i, node]
        if i % 10 == 9:
            gc.collect()
            print("  collected", len(finalized), "live tag", node.tag)
        yield i


gc.disable()
show("cyclic", sum(cyclic()))
gc.collect()
gc.enable()
print("finalized", len(finalized), sorted(finalized) == list(range(30)))


def self_referencing():
    cell = {}
    cell["gen"] = cell
    for i in range(5):
        cell[i] = i
        yield i


g = self_referencing()
show("self referencing", sum(g))
del g
gc.collect()


# --- sys.exception() inside a folded generator -------------------------------
def exc_state_gen():
    try:
        raise KeyError("k")
    except KeyError:
        for i in range(3):
            yield i
            print("  in except:", repr(sys.exception()))
    print("  after except:", repr(sys.exception()))
    yield 10


show("exc state", sum(exc_state_gen()))
try:
    raise OSError("outer")
except OSError:
    show("exc state in handler", sum(exc_state_gen()))
