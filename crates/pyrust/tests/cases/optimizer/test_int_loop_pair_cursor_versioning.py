# Module-scope `for a, b in <enumerate|zip|dict.items()>` loops get a guarded
# out-of-line copy whose `k`/`v`/accumulator module syncs are deferred to the
# loop exits (#3683).  The module namespace must stay indistinguishable from
# the unversioned loop: after a normal exit, a `break`, a zero-trip loop, a
# non-int element side exit, and an exception, and when the cursor is not one
# of the guarded native pair cursors at all.
#
# Line checks are recorded as offsets from a marker raise so they survive edits
# elsewhere in this file.

import sys

namespace = globals()

try:
    raise RuntimeError("line marker")
except RuntimeError as marker:
    marker_line = marker.__traceback__.tb_lineno


def visible(*names):
    return [name for name in names if name in namespace]


# ── The three guarded pair cursors ────────────────────────────────────────────
items_src = {i: i * 2 for i in range(50)}
items_total = 0
for items_key, items_value in items_src.items():
    items_total += items_key + items_value
print("items", items_total, items_key, items_value, namespace["items_key"])

enum_src = list(range(100, 160))
enum_total = 0
for enum_index, enum_value in enumerate(enum_src):
    enum_total += enum_index * enum_value
print("enumerate", enum_total, enum_index, enum_value, namespace["enum_value"])

zip_left = list(range(40))
zip_right = tuple(range(1000, 1040))
zip_total = 0
for zip_a, zip_b in zip(zip_left, zip_right):
    zip_total += zip_a * zip_b
print("zip", zip_total, zip_a, zip_b, namespace["zip_b"])

# Unequal lengths, enumerate start and range sources, a mutated-then-stable dict.
zip_total = 0
for zip_a, zip_b in zip([1, 2, 3], [10, 20]):
    zip_total += zip_a * zip_b
print("zip short", zip_total, zip_a, zip_b)
enum_total = 0
for enum_index, enum_value in enumerate([3, 4], start=10):
    enum_total += enum_index * enum_value
print("enumerate start", enum_total, enum_index, enum_value)
enum_total = 0
for enum_index, enum_value in enumerate(range(5, 10)):
    enum_total += enum_index * enum_value
print("enumerate range", enum_total, enum_index, enum_value)
mutated = {1: 1, 2: 2}
mutated[3] = 3
del mutated[1]
items_total = 0
for items_key, items_value in mutated.items():
    items_total += items_key * items_value
print("items after mutation", items_total, items_key, items_value)

# ── Zero-trip loops publish nothing ───────────────────────────────────────────
for never_key, never_value in {}.items():
    items_total += never_key
for never_index, never_item in enumerate([]):
    items_total += never_index
for never_a, never_b in zip([], [1]):
    items_total += never_a
print("zero-trip", visible("never_key", "never_value", "never_index", "never_item", "never_a", "never_b"))
kept_key = "kept"
for kept_key, kept_value in enumerate(()):
    items_total += kept_key
print("zero-trip keeps", kept_key, visible("kept_value"), items_total)

# A copied fast local is never published under another name on a zero-trip exit.
copy_source = 5
for copy_index in range(0):
    copy_target = copy_source
print("zero-trip copy", visible("copy_target", "copy_index"))

# ── First-binding order in the module namespace ───────────────────────────────
order_total = 0
for order_key, order_value in {7: 8}.items():
    order_total += order_key + order_value
print("binding order", [name for name in namespace if name.startswith("order_")])

# ── break keeps the values of the breaking iteration ──────────────────────────
break_total = 0
for break_index, break_value in enumerate([5, 6, 7, 8]):
    break_total += break_index * break_value
    if break_total > 10:
        break
print("break", break_index, break_value, break_total)

# ── Non-int elements leave through a side exit and resume the original loop ───
mixed_total = 0
for mixed_index, mixed_value in enumerate([1, 2, 3.5, 4, True, 5]):
    mixed_total += mixed_index + mixed_value
print("mixed", mixed_index, mixed_value, mixed_total)

str_total = 0
for str_key, str_value in {"a": 1, "b": 2}.items():
    str_total += str_value
print("str keys", str_total, str_key, str_value)

big_total = 0
for big_index, big_value in enumerate([2**62, 2**62, 2**62]):
    big_total += big_value + big_index
print("bigint", big_total, big_index, big_value)

# ── An exception after a side exit sees every completed iteration ─────────────
try:
    raise_total = 0
    for raise_index, raise_value in enumerate([1, 2, None, 4]):
        raise_total += raise_value
except TypeError as error:
    print(
        "raise",
        type(error).__name__,
        namespace["raise_index"],
        namespace["raise_value"],
        namespace["raise_total"],
        error.__traceback__.tb_lineno - marker_line,
    )

try:
    for bad_key, bad_value in {1: 1, "two": 2, 3: 3}.items():
        raise_total += bad_key + bad_value
except TypeError as error:
    print("raise items", error, namespace["bad_key"], namespace["bad_value"], raise_total)


# ── A user `__radd__` reached through the side exit reads the live namespace ──
class Probe:
    def __radd__(self, other):
        observed.append((other, namespace["probe_index"], namespace["probe_total"]))
        return other


observed = []
probe_total = 0
for probe_index, probe_value in enumerate([1, 2, Probe(), 8]):
    probe_total += probe_value
print("probe", observed, probe_total, probe_index)

# ── Unguarded cursors and shapes keep the original loop ───────────────────────
gen_total = 0
for gen_index, gen_value in enumerate(value for value in [1, 2, 3]):
    gen_total += gen_index + gen_value
print("generator source", gen_total, gen_index, gen_value)


class Mapping(dict):
    pass


sub_total = 0
for sub_key, sub_value in Mapping({1: 2, 3: 4}).items():
    sub_total += sub_key + sub_value
print("dict subclass", sub_total, sub_key, sub_value)

nested_total = 0
for nested_index, (nested_a, nested_b) in enumerate([(1, 2), (3, 4)]):
    nested_total += nested_index + nested_a + nested_b
print("nested unpack", nested_total, nested_index, nested_a, nested_b)

branch_total = 0
for branch_index, branch_value in enumerate([1, 2, 3, 4]):
    if branch_value == 2:
        branch_total += branch_index
print("branching body", branch_total, branch_index, branch_value)

mutating = {1: 1, 2: 2}
try:
    for mut_key, mut_value in mutating.items():
        mutating[mut_key + 10] = mut_value
except RuntimeError as error:
    print("mutating body", error, mut_key)

# ── Line events under sys.settrace still fire on every iteration ──────────────
events = []


def tracer(frame, event, arg):
    if event == "line" and frame.f_code.co_name == "<module>":
        events.append(frame.f_lineno - marker_line)
    return tracer


sys.settrace(tracer)
sys._getframe().f_trace = tracer
trace_total = 0
for trace_key, trace_value in {1: 2, 3: 4}.items():
    trace_total += trace_key + trace_value
sys.settrace(None)
print("trace", events, trace_total, trace_key, trace_value)
