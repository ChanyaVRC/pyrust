# Parity coverage for the direct presized set(list|tuple) and
# frozenset(list|tuple) constructor fast path (#3824).
#
# Sets iterate in hash order in CPython and insertion order in pyrust, so
# multi-element contents are displayed as sorted (type_name, repr) pairs.

from decimal import Decimal
from fractions import Fraction
import math


def show(label, s):
    entries = sorted((type(x).__name__, repr(x)) for x in s)
    print(label, type(s).__name__, len(s), entries)


# 1. Pure primitive lists and tuples (empty, small tuples 1..3, heap tuples,
#    inline/heap strings, ints, bools, None, duplicates).
for ctor in (set, frozenset):
    name = ctor.__name__
    show(f"{name}-empty-list", ctor([]))
    show(f"{name}-empty-tuple", ctor(()))
    show(f"{name}-tup1", ctor((1,)))
    show(f"{name}-tup2", ctor(("a", "a")))
    show(f"{name}-tup3", ctor((1, "hello_world_long", None)))
    show(
        f"{name}-prim-list",
        ctor([3, 1, 2, 1, "x", "long_string_value", "x", None, None, False, True]),
    )
    show(
        f"{name}-prim-tuple",
        ctor((3, 1, 2, 1, "x", "long_string_value", "x", None, None, False, True)),
    )
    # Large ints outside inline i48 range mixed with small ints.
    big = 1 << 60
    huge = 1 << 100
    show(f"{name}-bigints-list", ctor([1, big, huge, big, 1]))
    show(f"{name}-bigints-tuple", ctor((1, big, huge, big, 1)))


# 2. CPython numeric unification: first-inserted key wins across int/float/bool/complex/Decimal/Fraction.
for ctor in (set, frozenset):
    name = ctor.__name__
    for seq_name, seq in (
        ("1-1.0-True", [1, 1.0, True, 1 + 0j]),
        ("1.0-1-True", [1.0, 1, True, 1 + 0j]),
        ("True-1-1.0", [True, 1, 1.0, 1 + 0j]),
        ("1j0-1-1.0-True", [1 + 0j, 1, 1.0, True]),
        ("0-0.0-False", [0, 0.0, -0.0, False]),
        ("False-0-0.0", [False, 0, 0.0]),
        ("dec-1-1.0-True", [Decimal(1), 1, 1.0, True]),
        ("1-dec-1.0-True", [1, Decimal(1), 1.0, True]),
        ("half-frac", [0.5, Fraction(1, 2), Decimal("0.5")]),
        ("frac-half", [Fraction(1, 2), 0.5, Decimal("0.5")]),
    ):
        show(f"{name}-list-{seq_name}", ctor(seq))
        show(f"{name}-tuple-{seq_name}", ctor(tuple(seq)))

    # Negative zero sign preservation when -0.0 is inserted first.
    s_neg0 = ctor([-0.0, 0.0, 0, False])
    only = next(iter(s_neg0))
    print(f"{name}-neg0", type(only).__name__, math.copysign(1.0, only))

    # NaN identity dedup: same NaN object deduplicates; distinct NaNs stay distinct.
    nan = float("nan")
    print(f"{name}-same-nan", len(ctor([nan, nan])), len(ctor((nan, nan))))
    print(
        f"{name}-diff-nan",
        len(ctor([float("nan"), float("nan")])),
        len(ctor((float("nan"), float("nan")))),
    )


# 3. Custom __hash__ / __eq__ call-order logging (primitives interleaved with objects).
log = []


class Logged:
    def __init__(self, tag, h, val):
        self.tag = tag
        self.h = h
        self.val = val

    def __hash__(self):
        log.append(("hash", self.tag))
        return self.h

    def __eq__(self, other):
        other_tag = other.tag if isinstance(other, Logged) else other
        log.append(("eq", self.tag, other_tag))
        if isinstance(other, Logged):
            return self.val == other.val
        return self.val == other

    def __repr__(self):
        return f"Logged({self.tag!r})"


for ctor in (set, frozenset):
    name = ctor.__name__
    for container in (list, tuple):
        log.clear()
        seq = container([
            10,
            Logged("a", 42, "x"),
            20,
            Logged("b", 42, "x"),
            Logged("c", 42, "y"),
            10,
        ])
        res = ctor(seq)
        show(f"{name}-{container.__name__}-logged", res)
        print(f"{name}-{container.__name__}-log", log)

    # Cross-representation dedup between primitive and custom object (both orders).
    for container in (list, tuple):
        log.clear()
        s1 = ctor(container([1, Logged("one", 1, 1)]))
        show(f"{name}-{container.__name__}-int-then-obj", s1)
        print(f"{name}-{container.__name__}-int-then-obj-log", log)

        log.clear()
        s2 = ctor(container([Logged("one", 1, 1), 1]))
        show(f"{name}-{container.__name__}-obj-then-int", s2)
        print(f"{name}-{container.__name__}-obj-then-int-log", log)

        log.clear()
        s3 = ctor(container([Logged("none", hash(None), None), None]))
        show(f"{name}-{container.__name__}-obj-then-none", s3)
        print(f"{name}-{container.__name__}-obj-then-none-log", log)


# 4. Unhashable elements: exact TypeError messages and stop-on-first-error order.
class Unhashable:
    __hash__ = None


for ctor in (set, frozenset):
    name = ctor.__name__
    for label, seq in (
        ("list-in-list", [1, 2, []]),
        ("dict-in-list", ["a", {}]),
        ("set-in-list", [None, {1}]),
        ("nested-tuple-list", [1, (2, [3])]),
        ("custom-unhashable", [1, Unhashable()]),
        ("list-in-tuple", (1, 2, [])),
        ("nested-tuple-in-tuple", (1, (2, {"k": "v"}))),
    ):
        try:
            ctor(seq)
        except TypeError as exc:
            print(f"{name}-err-{label}", type(exc).__name__, exc)

    # Verify __hash__ stops before items after the unhashable element.
    log.clear()
    try:
        ctor([Logged("before", 7, 7), [], Logged("after", 8, 8)])
    except TypeError as exc:
        print(f"{name}-stop-on-err", exc, log)


# 5. List mutation during __hash__ and during __eq__ (live list_iterator semantics).
for ctor in (set, frozenset):
    name = ctor.__name__

    # Append during __hash__ -> newly appended item is visited.
    xs = []

    class MutAppend:
        def __hash__(self):
            xs.append(99)
            return 777

        def __repr__(self):
            return "MutAppend()"

    xs.extend([1, MutAppend(), 2])
    show(f"{name}-mut-append", ctor(xs))

    # Clear during __hash__ -> remaining elements are skipped.
    ys = []

    class MutClear:
        def __hash__(self):
            ys.clear()
            return 888

        def __repr__(self):
            return "MutClear()"

    ys.extend([1, MutClear(), 2, 3])
    show(f"{name}-mut-clear", ctor(ys))

    # Pop from front during __hash__ -> index advances over shifted list.
    zs = []

    class MutPop0:
        def __hash__(self):
            zs.pop(0)
            return 999

        def __repr__(self):
            return "MutPop0()"

    zs.extend([10, 20, MutPop0(), 30, 40])
    show(f"{name}-mut-pop0", ctor(zs))

    # Append during __eq__ -> newly appended item is visited.
    ws = []

    class MutEq:
        def __init__(self, tag, mutate):
            self.tag = tag
            self.mutate = mutate

        def __hash__(self):
            return 555

        def __eq__(self, other):
            if self.mutate and isinstance(other, MutEq):
                ws.append(123)
            return isinstance(other, MutEq)

        def __repr__(self):
            return f"MutEq({self.tag!r})"

    ws.extend([MutEq("a", True), MutEq("b", False)])
    show(f"{name}-mut-eq", ctor(ws))


# 6. Exact-type boundary: list/tuple subclasses with custom __iter__ must NOT bypass __iter__.
class CustomList(list):
    def __iter__(self):
        yield "from_custom_list"
        yield 42


class CustomTuple(tuple):
    def __iter__(self):
        yield "from_custom_tuple"
        yield 99


for ctor in (set, frozenset):
    name = ctor.__name__
    show(f"{name}-list-subclass", ctor(CustomList([1, 2, 3])))
    show(f"{name}-tuple-subclass", ctor(CustomTuple((1, 2, 3))))


# 7. frozenset identity reuse and range/iterable controls.
fs = frozenset([1, 2, 3])
print("frozenset-identity", frozenset(fs) is fs)
print("set-from-frozenset", set(fs) == {1, 2, 3}, type(set(fs)).__name__)
show("set-range", set(range(6)))
show("frozenset-range", frozenset(range(6)))
for ctor in (set, frozenset):
    try:
        ctor(None)
    except TypeError as exc:
        print(f"{ctor.__name__}-none-err", type(exc).__name__, exc)
