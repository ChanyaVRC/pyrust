# Issue #4114 (v13 Z6): `for x in <array>` steps the array iterator through
# the native loop-step hook instead of the generic `__next__` protocol.
# Every observable effect of the old per-step `__next__` call must survive:
# the cursor lives in the iterator object (#3675), the array's live length is
# re-read each step, exhaustion is permanent, and trace/profile hooks, GC
# introspection and cycle collection see what CPython 3.12.3 shows.
import array
import gc
import sys
import weakref

A = array.array


def capture(label, fn):
    try:
        res = fn()
        print(label, "OK", repr(res))
    except BaseException as exc:
        print(label, type(exc).__name__, str(exc))


# ── 1. Cursor stays in the iterator object (#3675) ──────────────────────────
a = A("i", [10, 20, 30, 40, 50])
it = iter(a)
for x in it:
    break
print("break then next:", x, next(it), list(it))

a = A("i", [10, 20, 30, 40, 50])
it = iter(a)
reduced = []
for x in it:
    reduced.append((x, it.__reduce__()[1:]))
    if x == 30:
        break
print("reduce mid-loop:", reduced)
print("reduce after break:", it.__reduce__()[1:], next(it), it.__reduce__()[1:])

# A second loop over the same iterator resumes where the first one stopped.
a = A("q", range(8))
it = iter(a)
first = []
for x in it:
    first.append(x)
    if x == 2:
        break
second = [x for x in it]
print("resume loop:", first, second)

# `next(it)` inside the loop body consumes from the same cursor.
a = A("h", range(10))
it = iter(a)
pairs = []
for x in it:
    pairs.append((x, next(it, None)))
print("next in body:", pairs)

# An inner loop over the same iterator drains it for the outer loop too.
a = A("b", range(6))
it = iter(a)
nested_same = []
for x in it:
    for y in it:
        nested_same.append((x, y))
        if y == 3:
            break
print("nested same iterator:", nested_same, list(it))

# ── 2. __setstate__ before and during the loop ──────────────────────────────
a = A("i", [0, 1, 2, 3, 4, 5, 6])
it = iter(a)
it.__setstate__(3)
print("setstate before loop:", [x for x in it])

for k in (-5, 0, 2, 7, 100):
    a = A("i", [0, 1, 2, 3, 4, 5, 6])
    it = iter(a)
    out = []
    for x in it:
        out.append(x)
        if x == 1:
            it.__setstate__(k)
        if len(out) > 20:
            break
    print("setstate mid-loop", k, out, it.__reduce__()[1:])

# ── 3. Live mutation of the array during the loop ───────────────────────────
a = A("i", [1, 2])
seen = []
for x in a:
    seen.append(x)
    if x < 5:
        a.append(x + 3)
print("live append:", seen, a.tolist())

a = A("i", [1, 2, 3, 4, 5, 6])
seen = []
for x in a:
    seen.append(x)
    a.pop()
print("live pop:", seen, a.tolist())

a = A("i", [1, 2, 3, 4])
seen = []
for x in a:
    seen.append(x)
    if x == 2:
        del a[:]
print("live clear:", seen, a.tolist())

a = A("d", [0.5, 1.5])
seen = []
for x in a:
    seen.append(x)
    if x == 1.5:
        a.extend([2.5, 3.5])
print("live extend:", seen, a.tolist())

a = A("i", [1, 2, 3, 4, 5])
seen = []
for x in a:
    seen.append(x)
    if x == 2:
        a[0:3] = A("i", [7])
print("live slice:", seen, a.tolist())

# Shrink past the cursor, then grow again: the loop already ended for good.
a = A("i", [1, 2, 3, 4])
it = iter(a)
seen = []
for x in it:
    seen.append(x)
    if x == 2:
        del a[1:]
a.extend([8, 9])
print("shrink then grow:", seen, list(it), a.tolist())

# ── 4. Permanent exhaustion ─────────────────────────────────────────────────
a = A("i", [1, 2, 3])
it = iter(a)
for x in it:
    pass
a.append(99)
capture("exhausted next", lambda: next(it))
print("exhausted second loop:", [x for x in it], it.__reduce__()[1:])
a.append(100)
again = []
for x in it:
    again.append(x)
print("exhausted third loop:", again, list(it))

a = A("i")
it = iter(a)
for x in it:
    print("never")
a.append(1)
print("empty exhausted:", list(it))

# ── 5. Partial consumers and independent iterators ──────────────────────────
a = A("i", range(10))
it = iter(a)
for x in it:
    if x == 3:
        break
print("list after partial loop:", list(it))

a = A("i", [1, 2, 3])
grid = []
for x in a:
    for y in a:
        grid.append(x * 10 + y)
print("nested independent:", grid)

a = A("i", [1, 2, 3, 4])
it1 = iter(a)
it2 = iter(a)
zipped = []
for x in it1:
    zipped.append((x, next(it2)))
    if x == 2:
        a.append(5)
print("two iterators:", zipped, list(it2))

# ── 6. Every typecode ───────────────────────────────────────────────────────
samples = [
    ("b", [-128, -1, 0, 1, 127]),
    ("B", [0, 1, 127, 255]),
    ("h", [-32768, -1, 0, 1, 32767]),
    ("H", [0, 1, 32767, 65535]),
    ("i", [-32768, -1, 0, 1, 32767]),
    ("I", [0, 1, 65535, 100000]),
    ("l", [-2147483648, -1, 0, 1, 2147483647]),
    ("L", [0, 1, 2147483647, 4294967295]),
    ("q", [-(1 << 63), -1, 0, 1, (1 << 63) - 1]),
    ("Q", [0, 1, 1 << 63, (1 << 64) - 1]),
    ("f", [-1.5, 0.0, 0.25, 3.5, float("inf")]),
    ("d", [-1e100, -0.5, -0.0, 0.0, 1.25, 1e100, float("-inf")]),
]
for tc, vals in samples:
    arr = A(tc, vals)
    looped = []
    for x in arr:
        looped.append(x)
    via_iter = []
    for x in iter(arr):
        via_iter.append(x)
    print("tc", tc, looped == vals, via_iter == vals, [type(x).__name__ for x in looped][:2], looped)

nan_loop = [x for x in A("d", [float("nan"), 1.0])]
print("tc d nan:", [x != x for x in nan_loop])

u = A("u", "aé中\U0001f600")
u_loop = []
for ch in u:
    u_loop.append(ch)
print("tc u:", ascii(u_loop), len(u_loop) == len(u), ascii("".join(u_loop)))
# A lone surrogate code unit stays one item on every platform.
us = A("u", "x\ud800y")
print("tc u surrogate:", ascii([ch for ch in us]))

# ── 7. Non-loop consumers ───────────────────────────────────────────────────
a = A("i", [3, 1, 4, 1, 5])
b = A("d", [2.5, 7.5, 1.0])
print("zip:", list(zip(a, b)))
print("enumerate:", list(enumerate(a)))
print("sum:", sum(a), sum(b), sum(iter(a)))
print("map:", list(map(lambda v: v * 2, a)))
print("filter:", list(filter(lambda v: v > 2, a)))
print("sorted/min/max:", sorted(a), min(a), max(a))
print("tuple/set:", tuple(a), sorted(set(a)))
for i, (x, y) in enumerate(zip(a, b)):
    print("enumerate zip loop:", i, x, y)

# ── 8. Trace and profile hooks during the loop ──────────────────────────────
TRACED = (
    "def walk(arr):\n"
    "    total = 0\n"
    "    for item in arr:\n"
    "        total += item\n"
    "    return total\n"
    "def walk_iter(arr):\n"
    "    it = iter(arr)\n"
    "    out = []\n"
    "    for item in it:\n"
    "        out = out + [item]\n"
    "    return out\n"
    "def consume(arr):\n"
    "    drained = (list(arr), tuple(arr), sorted(arr), sum(arr), max(arr), min(arr))\n"
    "    return drained, sum(iter(arr), 0.5)\n"
)
traced_ns = {}
exec(compile(TRACED, "<z6-traced>", "exec"), traced_ns)


def run_traced(fn, arg):
    events = []

    def tracer(frame, event, value):
        if frame.f_code.co_filename == "<z6-traced>":
            events.append((event, frame.f_code.co_name, frame.f_lineno))
        return tracer

    sys.settrace(tracer)
    try:
        result = fn(arg)
    finally:
        sys.settrace(None)
    return result, events


print("settrace walk:", run_traced(traced_ns["walk"], A("i", [1, 2, 3])))
print("settrace walk_iter:", run_traced(traced_ns["walk_iter"], A("B", [7, 8])))


def run_profiled(fn, arg):
    events = []

    def profiler(frame, event, value):
        if event in ("c_call", "c_return", "c_exception"):
            events.append((event, value.__name__))
        elif frame.f_code.co_filename == "<z6-traced>":
            events.append((event, frame.f_code.co_name))

    sys.setprofile(profiler)
    try:
        result = fn(arg)
    finally:
        sys.setprofile(None)
    return result, events


print("setprofile walk:", run_profiled(traced_ns["walk"], A("i", [4, 5, 6])))
print("setprofile walk_iter:", run_profiled(traced_ns["walk_iter"], A("q", [1, 2])))

# The native step raises and calls nothing: no RAISE / STOP_ITERATION / CALL.
mon = sys.monitoring
TOOL = mon.PROFILER_ID
mon_events = []
mon_mask = mon.events.RAISE | mon.events.STOP_ITERATION | mon.events.CALL


def mon_record(name):
    def callback(code, *args):
        if code.co_name == "walk":
            mon_events.append(name)

    return callback


mon.use_tool_id(TOOL, "z6")
for event_name in ("RAISE", "STOP_ITERATION", "CALL"):
    mon.register_callback(TOOL, getattr(mon.events, event_name), mon_record(event_name))
mon_walk = traced_ns["walk"]
mon_arr = A("i", [1, 2, 3, 4])
mon.set_events(TOOL, mon_mask)
try:
    mon_total = mon_walk(mon_arr)
finally:
    mon.set_events(TOOL, 0)
    mon.free_tool_id(TOOL)
print("monitoring walk:", mon_total, mon_events)

# ── 9. GC introspection and cycles ──────────────────────────────────────────
a = A("i", [1, 2, 3])
it = iter(a)
refs = gc.get_referents(it)
print("referents live:", len(refs), refs[0] is type(it), any(r is a for r in refs))
for x in it:
    pass
refs = gc.get_referents(it)
print("referents exhausted:", len(refs), any(r is a for r in refs))
print("tracked:", gc.is_tracked(a), gc.is_tracked(it), gc.is_tracked(iter(A("d"))))


class Arr(A):
    pass


def cycle_through_self():
    arr = Arr("i", [1, 2, 3])
    arr.me = arr
    return weakref.ref(arr)


def cycle_through_tuple():
    arr = Arr("i", [1, 2, 3])
    arr.t = (arr,)
    return weakref.ref(arr)


def cycle_through_unstarted_iterator():
    arr = Arr("i", [1, 2, 3])
    arr.it = iter(arr)
    return weakref.ref(arr)


def cycle_through_iterator():
    arr = Arr("i", [1, 2, 3])
    arr.it = iter(arr)
    for x in arr.it:
        break
    return weakref.ref(arr)


def cycle_through_suspended_loop():
    def walk(arr):
        for x in arr:
            yield x

    arr = Arr("i", [1, 2, 3])
    gen = walk(arr)
    next(gen)
    arr.gen = gen
    return weakref.ref(arr)


for label, make_cycle in (
    ("self", cycle_through_self),
    ("tuple", cycle_through_tuple),
    ("unstarted iterator", cycle_through_unstarted_iterator),
    ("iterator", cycle_through_iterator),
    ("suspended loop", cycle_through_suspended_loop),
):
    gc.collect()
    ref = make_cycle()
    gc.collect()
    print("cycle via", label, "collected:", ref() is None)

# copy.copy goes through __reduce__: an independent iterator at the cursor.
it = iter(A("i", [1, 2, 3, 4]))
for x in it:
    clone = __import__("copy").copy(it)
    break
print("copy mid-loop:", list(clone), list(it))

# ── 10. memoryview exports during the loop ──────────────────────────────────
a = A("i", [1, 2, 3, 4])
mv = memoryview(a)
seen = []
for x in a:
    seen.append(x)
    if x == 1:
        mv[2] = 300
        try:
            a.append(5)
        except BufferError as exc:
            seen.append(("BufferError", str(exc)))
mv.release()
print("memoryview during loop:", seen)
a.append(5)
print("after release:", [x for x in a])

# ── 11. Type identity and subclass iteration ────────────────────────────────
it = iter(A("i", [1]))
T = type(it)
print("iterator type:", T.__name__, T.__module__, T.__qualname__)
print("iterator class attrs:", sorted(k for k in ("__next__", "__iter__", "__reduce__", "__setstate__") if k in T.__dict__))


class Rev(A):
    def __iter__(self):
        return iter(self.tolist()[::-1])


class Twice(A):
    def __iter__(self):
        for x in A.__iter__(self):
            yield x
            yield x


class Plain(A):
    pass


print("subclass __iter__:", [x for x in Rev("i", [1, 2, 3])])
print("subclass generator __iter__:", [x for x in Twice("i", [1, 2])])
plain = Plain("i", [4, 5, 6])
pit = iter(plain)
print("plain subclass:", [x for x in plain], type(pit) is T, next(pit), list(pit))

# The loop source can be rebound or deleted mid-loop: the iterator keeps it.
src = A("i", [1, 2, 3])
kept = []
for x in src:
    kept.append(x)
    src = None
print("rebound source:", kept)

# ── 12. Consumer drivers: list/tuple/sum/max/min/any/all ────────────────────
# `list()` / `tuple()` / `sorted()` and `sum()` drain the iterator through the
# same native step as the loop; `max` / `min` / `any` / `all` keep `__next__`.
for tc, vals in (
    ("i", [3, -1, 4, 1, 5]),
    ("d", [2.5, -0.5, 1.0]),
    ("B", [0, 255, 7]),
    ("q", []),
    ("b", [0, 0]),
    ("u", "z\U0001f600a"),
):
    arr = A(tc, vals)
    if tc == "u":
        print("consumers u:", ascii(list(arr)), ascii(tuple(arr)), ascii(sorted(arr)), ascii(max(arr)), any(arr))
        capture("sum u:", lambda: sum(arr))
        continue
    print(
        "consumers", tc, list(arr), tuple(arr), sum(arr), sorted(arr),
        max(arr, default=None), min(arr, default=None), any(arr), all(arr),
    )
    print("consumers iter", tc, list(iter(arr)), tuple(iter(arr)), sum(iter(arr)), sum(iter(arr), 0.5))
print("consumers plain subclass:", list(Plain("i", [1, 2])), sum(Plain("h", [3, 4])), tuple(Plain("B", [9])))
print("consumers overriding __iter__:", list(Rev("i", [1, 2, 3])), sum(Twice("i", [1, 2])), tuple(Twice("b", [5])))

# A partial loop, then consumers resume at the shared cursor (#3675).
a = A("i", [1, 2, 3, 4, 5, 6])
it = iter(a)
for x in it:
    if x == 2:
        break
print("partial loop then list:", list(it), list(it), sum(it), tuple(it))
it = iter(a)
next(it), next(it), next(it)
print("partial next then sum:", sum(it), sum(it), list(it))
it = iter(a)
print("partial next then max:", next(it), max(it), list(it), min(it, default="empty"))
it = iter(a)
for x in it:
    if x == 4:
        print("list(it) inside its own loop:", list(it))
print("loop after inner drain:", list(it))
z = A("i", [1, 2, 0, 3, 4])
it = iter(z)
print("all short-circuit:", all(it), list(it))
it = iter(z)
print("any short-circuit:", any(it), list(it))

# Exhaustion is permanent for every consumer.
a = A("i", [7, 8])
it = iter(a)
print("exhaust via list:", list(it))
a.append(9)
print("after exhaustion:", list(it), tuple(it), sum(it), max(it, default="d"), any(it), all(it), list(a))
it = iter(a)
print("exhaust via sum:", sum(it))
a.extend([10, 11])
print("after sum exhaustion:", list(it), sum(it), list(a))


# Mutation from a consumer's own callbacks while it drains the iterator.
class Acc:
    def __init__(self, arr, seen):
        self.arr = arr
        self.seen = seen

    def __add__(self, x):
        self.seen.append(x)
        if x == 2:
            self.arr.append(5)
        if x == 3:
            self.arr.pop(0)
        if x == 5:
            self.arr.extend([6, 7])
        return self


grow = A("i", [1, 2, 3, 4])
seen = []
sum(grow, Acc(grow, seen))
print("sum with mutating __add__:", seen, list(grow))
grow = A("i", [1, 2, 3, 4])
seen = []
git = iter(grow)
sum(git, Acc(grow, seen))
print("sum(it) with mutating __add__:", seen, list(git), list(grow))


class Clear:
    def __init__(self, arr):
        self.arr = arr
        self.seen = []

    def __add__(self, x):
        self.seen.append(x)
        if x == 2:
            del self.arr[:]
        return self


shrink = A("i", [1, 2, 3, 4])
clear = sum(shrink, Clear(shrink))
print("sum with clearing __add__:", clear.seen, list(shrink))
shrink.extend([8, 9])
print("refilled after cleared drain:", list(shrink))


class Boom:
    def __add__(self, x):
        if x == 3:
            raise ValueError("boom at 3")
        return self


it = iter(A("i", [1, 2, 3, 4, 5]))
capture("sum raising __add__:", lambda: sum(it, Boom()))
print("after raising __add__:", list(it))


class Peek:
    def __init__(self, it):
        self.it = it
        self.seen = []

    def __add__(self, x):
        self.seen.append(x)
        if x == 1:
            self.seen.append(("peeked", next(self.it)))
        return self


it = iter(A("i", [1, 2, 3, 4]))
peek = sum(it, Peek(it))
print("sum with re-entrant next():", peek.seen, list(it))
keyed = A("i", [5, 1, 9])


def grow_key(v):
    if v == 1:
        keyed.append(42)
    return v


print("max key grows:", max(keyed, key=grow_key), list(keyed))
print("sorted key grows:", sorted(keyed, key=lambda v: -v), list(keyed))
mapped = A("i", [1, 2, 3])
print("list(map) grows:", list(map(lambda v: (mapped.append(v * 10) if v < 3 else None, v)[1], mapped)), list(mapped))

# memoryview export while a consumer drains: resizing is refused mid-drain.
a = A("i", [1, 2, 3])
mv = memoryview(a)


class Resize:
    def __init__(self):
        self.out = []

    def __add__(self, x):
        try:
            a.append(x)
        except BufferError as exc:
            self.out.append(("BufferError", str(exc)))
        self.out.append(x)
        return self


print("sum during export:", sum(a, Resize()).out, list(a))
mv.release()

# Hooks: no extra events from the consumer drivers' native steps.
print("settrace consume:", run_traced(traced_ns["consume"], A("i", [3, 1, 2])))
print("setprofile consume:", run_profiled(traced_ns["consume"], A("h", [2, 0, 5])))
cons_events = []


def cons_record(name):
    def callback(code, *args):
        if code.co_name == "consume":
            cons_events.append(name)

    return callback


mon.use_tool_id(TOOL, "z6-consume")
for event_name in ("RAISE", "STOP_ITERATION"):
    mon.register_callback(TOOL, getattr(mon.events, event_name), cons_record(event_name))
mon.set_events(TOOL, mon.events.RAISE | mon.events.STOP_ITERATION)
try:
    cons_result = traced_ns["consume"](A("i", [4, 0, 6]))
finally:
    mon.set_events(TOOL, 0)
    mon.free_tool_id(TOOL)
print("monitoring consume:", cons_result, cons_events)
