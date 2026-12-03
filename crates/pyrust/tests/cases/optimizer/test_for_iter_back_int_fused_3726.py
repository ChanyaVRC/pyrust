# The int-loop versioning pass's list / tuple / dict-key copy closes with a
# fused `ForIterBackInt` back-edge (#3726): it advances the cursor, stores the
# element in the loop variable, and skips the body-start `JumpIfNotInt` when
# the element is an int.  Anything else lands on that guard, which side-exits
# into the original loop exactly as the unfused `ForIterBack` + guard did.
#
# Every module-level loop below has a pure-int body, so it is versioned; the
# cases pin results, the loop variable left behind, live-namespace views,
# exception lines, mutation errors, and trace/profile events against CPython.

import sys
import threading
import weakref

namespace = globals()

try:
    raise RuntimeError("line marker")
except RuntimeError as marker:
    marker_line = marker.__traceback__.tb_lineno


# ── all-int sequences stay on the fused back-edge to exhaustion ──────────────
list_total = 0
for list_item in [3, 1, 4, 1, 5, 9, 2, 6]:
    list_total += list_item
print("list", list_item, list_total)

tuple_total = 0
for tuple_item in (2, 7, 1, 8, 2, 8):
    tuple_total += tuple_item
print("tuple", tuple_item, tuple_total)

# Boxed machine ints (beyond 48 bits) and negatives are ints too.
boxed_total = 0
for boxed_item in [2**40, -(2**50), 2**62, -1, 2**47, -(2**47) - 1]:
    boxed_total += boxed_item
print("boxed", boxed_item, boxed_total)

# Frozen-key dict walks use the same copy.
small = {5: "a", 6: "b", 7: "c"}
keys_total = 0
for key_item in small:
    keys_total += key_item
print("dict keys", key_item, keys_total)

wide = {k * 3: k for k in range(100)}
wide_total = 0
for wide_key in wide:
    wide_total += wide_key
print("wide dict keys", wide_key, wide_total)

range_list = list(range(1000))
range_total = 0
for range_item in range_list:
    range_total += range_item
print("long list", range_item, range_total)


# ── side exits at every position, then ints again ────────────────────────────
def side_exit_rows():
    rows = []
    for odd in (True, False, 2.5, 2**70, -(2**70), 1j):
        rows.append([odd, 1, 2, 3])
        rows.append([1, odd, 2, 3])
        rows.append([1, 2, 3, odd])
        rows.append([1, odd, 2, odd, 3])
    return rows


for row in side_exit_rows():
    exit_total = 0
    for exit_item in row:
        exit_total += exit_item
    print("side exit", row, exit_item, exit_total, type(exit_total).__name__)

for row in side_exit_rows():
    tup = tuple(row)
    tuple_exit_total = 0
    for tuple_exit_item in tup:
        tuple_exit_total += tuple_exit_item
    print("tuple side exit", tuple_exit_item, tuple_exit_total)

mixed_keys = {1: 0, True: 1, 2.5: 2, 3: 3}
mixed_key_total = 0
for mixed_key in mixed_keys:
    mixed_key_total += mixed_key
print("mixed dict keys", mixed_key, mixed_key_total, list(mixed_keys))

bool_keys = {False: 0, 4: 1}
bool_key_total = 0
for bool_key in bool_keys:
    bool_key_total += bool_key
print("bool-first dict keys", bool_key, bool_key_total)


# int subclasses are not exact ints: they side-exit and keep their type.
class Count(int):
    def __radd__(self, other):
        return Count(int(other) + int(self) + 100)


sub_total = 0
for sub_item in [1, Count(2), 3, Count(4)]:
    sub_total += sub_item
print("int subclass", sub_item, sub_total, type(sub_total).__name__)


# ── zero-trip and single-element loops ───────────────────────────────────────
zero_ran = 0
for zero_item in []:
    zero_ran += zero_item
print("empty list", zero_ran, "zero_item" in namespace)

for zero_tuple_item in ():
    zero_ran += zero_tuple_item
print("empty tuple", zero_ran, "zero_tuple_item" in namespace)

for zero_key in {}:
    zero_ran += zero_key
print("empty dict", zero_ran, "zero_key" in namespace)

one_total = 0
for one_item in [41]:
    one_total += one_item + 1
print("single", one_item, one_total)

one_odd_total = 0
for one_odd in [True]:
    one_odd_total += one_odd
print("single bool", one_odd, one_odd_total)


# ── the live namespace sees each iteration's loop variable ───────────────────
seen = []
for live_item in [10, 20, 30]:
    live_total = live_item
    seen.append((namespace["live_item"], namespace["live_total"]))
print("live", seen)


# ── repeated entry into a small loop (outer loop re-enters the copy) ─────────
grid = {i: i for i in range(8)}
grid_total = 0
for _ in range(50):
    for grid_key in grid:
        grid_total += grid_key
print("nested", grid_key, grid_total)

rows = [[1, 2], [3, "x"], (4, 5), [6, 7.5], [], [8]]
row_totals = []
for row in rows:
    row_total = 0
    try:
        for cell in row:
            row_total += cell
    except TypeError as exc:
        row_totals.append(("TypeError", str(exc), row_total, cell))
    else:
        row_totals.append((row_total, cell if row else None))
print("rows", row_totals)


# ── errors after a side exit report the body's own line ──────────────────────
err_total = 0
try:
    for err_item in [1, 2, "three", 4]:
        err_total += err_item
except TypeError as exc:
    tb = exc.__traceback__
    while tb.tb_next is not None:
        tb = tb.tb_next
    print("error", err_item, err_total, str(exc), tb.tb_lineno - marker_line)


# ── mutation during iteration ────────────────────────────────────────────────
grow = [1, 2, 3]
grow_total = 0
for grow_item in grow:
    grow_total += grow_item
    if len(grow) < 8:
        grow.append(grow_total)
print("list grows", grow_item, grow_total, grow)

shrink = [1, 2, 3, 4, 5, 6]
shrink_total = 0
for shrink_item in shrink:
    shrink_total += shrink_item
    del shrink[0]
print("list shrinks", shrink_item, shrink_total, shrink)

resized = {1: 1, 2: 2}
resized_total = 0
try:
    for resized_key in resized:
        resized_total += resized_key
        resized[resized_key + 10] = 0
except RuntimeError as exc:
    print("dict resized", resized_key, resized_total, exc)

rebound = [1, 2, 3]
rebound_total = 0
for rebound_item in rebound:
    rebound_total += rebound_item
    rebound = ["not", "iterated"]
print("rebound", rebound_item, rebound_total, rebound)


# ── list subclasses, user iterators and generators keep their behaviour ──────
class Ints(list):
    pass


class Reversed(list):
    def __iter__(self):
        return reversed(list(super().__iter__()))


sub_list_total = 0
for sub_list_item in Ints([1, 2, 3]):
    sub_list_total += sub_list_item
print("list subclass", sub_list_item, sub_list_total)

rev_total = 0
for rev_item in Reversed([1, 2, 3, 4]):
    rev_total = rev_total * 10 + rev_item
print("custom __iter__", rev_item, rev_total)

gen_total = 0
for gen_item in (n * n for n in range(5)):
    gen_total += gen_item
print("generator", gen_item, gen_total)


# ── inside functions (fast locals) ───────────────────────────────────────────
def summed(xs):
    total = 0
    for x in xs:
        total += x
    return total


print("function", [summed(xs) for xs in ([1, 2, 3], (4, True), {5: 0, 6: 0}, [], [1.5, 2])])


# ── trace and profile hooks see the original loop's events ───────────────────
# Under a trace or profile hook the int guard always side-exits, so the fused
# back-edge must land on it instead of skipping it.  (Only `line` events are
# compared: module-level `call` / `return` events are a separate, pre-existing
# gap.)
TRACED = (
    "trace_total = 0\n"
    "for trace_item in [1, 2, 3]:\n"
    "    trace_total += trace_item\n"
    "for trace_item in [4, True, 5]:\n"
    "    trace_total += trace_item\n"
    "for trace_item in (6, 7):\n"
    "    trace_total += trace_item\n"
    "for trace_item in {8: 0, 9: 0}:\n"
    "    trace_total += trace_item\n"
    "trace_done = trace_total\n"
)


def run_traced(source, filename):
    lines = []

    def tracer(frame, event, arg):
        if frame.f_code.co_filename == filename and event == "line":
            lines.append(frame.f_lineno)
        return tracer

    scope = {}
    sys.settrace(tracer)
    try:
        exec(compile(source, filename, "exec"), scope)
    finally:
        sys.settrace(None)
    return lines, scope["trace_done"], scope["trace_item"]


print("settrace", run_traced(TRACED, "<fused-trace>"))


def run_profiled(source, filename):
    calls = []

    def profiler(frame, event, arg):
        if event == "c_call":
            calls.append(arg.__name__)

    scope = {}
    sys.setprofile(profiler)
    try:
        exec(compile(source, filename, "exec"), scope)
    finally:
        sys.setprofile(None)
    return calls, scope["trace_done"], scope["trace_item"]


print("setprofile", run_profiled(TRACED, "<fused-profile>"))


# ── live weakrefs / pending finalizers arm the per-step safepoint ────────────
class Finalized:
    def __del__(self):
        print("finalized")


class Target:
    pass


anchor = Target()
watch = weakref.ref(anchor)
keeper = Finalized()
hooked_total = 0
for hooked_item in [1, 2, 3, 4.5, 5]:
    hooked_total += hooked_item
print("hooked", hooked_item, hooked_total, watch() is anchor)
del keeper


# ── a loop on another thread ─────────────────────────────────────────────────
thread_out = []


def threaded():
    total = 0
    for x in [1, 2, 3, True, 4]:
        total += x
    thread_out.append(total)


worker = threading.Thread(target=threaded)
worker.start()
worker.join()
print("thread", thread_out)
