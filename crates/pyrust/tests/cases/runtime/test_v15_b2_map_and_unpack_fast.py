"""Adversarial CPython 3.12.3 parity fixture for #4147 (v15 Wave 1 Unit B2):
- IterState::MapFast(Box<MapFastCursor>) for bare `for x in map(builtin, iter):`
- Zero-clone 2/3-tuple `try_unpack_exact_inline` (including self-aliasing)
- Direct pair unpack on `ForIter`/`ForIterBack` (`for a, b in pairs:`,
  `d.items()`, `enumerate(...)`, `zip(...)`, plus local-var `for item in ...: a, b = item`)
"""

import gc
import sys


def expect_err(fn, exc_type):
    try:
        fn()
    except exc_type as e:
        return f"{type(e).__name__}: {e}"
    raise AssertionError(f"expected {exc_type.__name__}")


# ── 1. Basic bare for-in-map loops across list, tuple, range, and NativeFrame ─
class CustomAbs:
    def __init__(self, v):
        self.v = v

    def __abs__(self):
        return self.v


class CustomLen:
    def __init__(self, n):
        self.n = n

    def __len__(self):
        return self.n


def run_map_basics():
    out_list = []
    for x in map(abs, [-1, -2, 3, -4, 0, -(1 << 70), -1.5, True, False, CustomAbs(9)]):
        out_list.append(x)

    out_len = []
    for n in map(len, ["", "a", "hello", [1, 2], (3, 4, 5), CustomLen(42)]):
        out_len.append(n)

    total_range = 0
    for x in map(abs, range(-10, 10)):
        total_range += x

    out_range_neg = []
    for x in map(abs, range(10, -10, -4)):
        out_range_neg.append(x)

    out_tuple = []
    for x in map(abs, (-5, 0, -2, CustomAbs(11), -3.5)):
        out_tuple.append(x)

    out_str = []
    for c in map(ord, "ab\u00e9"):
        out_str.append(c)

    out_bytes = []
    for b in map(abs, b"\x01\x02\x03"):
        out_bytes.append(b)

    out_ba = []
    for b in map(abs, bytearray(b"\x04\x05")):
        out_ba.append(b)

    out_rev = []
    for x in map(abs, reversed([-1, -2, -3])):
        out_rev.append(x)

    # Empty sources
    empty_count = 0
    for _ in map(abs, []):
        empty_count += 1
    for _ in map(abs, ()):
        empty_count += 1
    for _ in map(abs, range(0)):
        empty_count += 1

    # Int-loop-versioned ForIterBackInt path (accumulator loop over map(abs, ...))
    acc_list = 0
    for x in map(abs, [-1, -2, -3, -4, -5]):
        acc_list += x
    acc_tuple = 0
    for x in map(abs, (-10, -20, -30)):
        acc_tuple += x

    print("map-list:", out_list)
    print("map-len:", out_len)
    print("map-range:", total_range, out_range_neg)
    print("map-tuple:", out_tuple)
    print("map-native:", out_str, out_bytes, out_ba, out_rev)
    print("map-empty:", empty_count, acc_list, acc_tuple)


run_map_basics()


# ── 2. Re-entrant next(m), partial consumption, break, and list(m) ───────────
def run_map_reentrant():
    log = []

    class ReentrantAbs:
        def __init__(self, ref, mode):
            self.ref = ref
            self.mode = mode

        def __abs__(self):
            m = self.ref[0]
            if self.mode == "next":
                stolen = next(m)
                log.append(("stole", stolen))
                return 100 + stolen
            if self.mode == "drain":
                rest = list(m)
                log.append(("drained", rest))
                return 500
            return 0

    # List source: re-entrant next(m) + break + list(m)
    ref = [None]
    m = map(abs, [-1, ReentrantAbs(ref, "next"), -2, -3, -4, -5])
    ref[0] = m
    seen = []
    for x in m:
        seen.append(x)
        if x == 3:
            break
    print("reent-list-break:", seen, log, list(m), list(m))

    # Tuple source: re-entrant next(m) + partial consumption before loop
    log.clear()
    ref = [None]
    m_t = map(abs, (-10, -1, ReentrantAbs(ref, "next"), -2, -3, -4))
    ref[0] = m_t
    first = next(m_t)
    seen_t = []
    for x in m_t:
        seen_t.append(x)
        if len(seen_t) == 2:
            break
    print("reent-tuple-break:", first, seen_t, log, list(m_t))

    # Drain inside __abs__
    log.clear()
    ref = [None]
    m_d = map(abs, [-1, ReentrantAbs(ref, "drain"), -2, -3])
    ref[0] = m_d
    seen_d = []
    for x in m_d:
        seen_d.append(x)
    print("reent-drain:", seen_d, log, list(m_d))

    # Calling next(m) directly inside the loop body + break + list(m)
    m_body = map(abs, [-1, -2, -3, -4, -5, -6])
    seen_body = []
    for x in m_body:
        seen_body.append((x, next(m_body)))
        if len(seen_body) == 2:
            break
    print("body-next-break:", seen_body, list(m_body))

    # Exhausted map reused in a second for loop
    m_ex = map(abs, [-1, -2])
    first_pass = [x for x in m_ex]
    second_pass = []
    for x in m_ex:
        second_pass.append(x)
    print("exhausted-reuse:", first_pass, second_pass)


run_map_reentrant()


# ── 3. StopIteration from callable terminates cleanly WITHOUT latching done ──
def run_map_stop_iteration():
    class StopAbs:
        def __abs__(self):
            raise StopIteration("stop-from-abs")

    class BoomAbs:
        def __abs__(self):
            raise ValueError("boom-from-abs")

    m_stop = map(abs, [-1, -2, StopAbs(), -10, -20])
    seen = []
    for x in m_stop:
        seen.append(x)
    after_next = next(m_stop)
    after_rest = list(m_stop)
    print("stop-list:", seen, after_next, after_rest)

    m_stop_t = map(abs, (-3, StopAbs(), -7, -8))
    seen_t = []
    for x in m_stop_t:
        seen_t.append(x)
    print("stop-tuple:", seen_t, next(m_stop_t), list(m_stop_t))

    # Non-StopIteration error propagates and leaves cursor past the bad element
    m_err = map(abs, [-1, BoomAbs(), -5, -6])
    seen_err = []

    def drive_err():
        for x in m_err:
            seen_err.append(x)

    print("boom-err:", expect_err(drive_err, ValueError), seen_err, list(m_err))

    # Ensure swallowed StopIteration does not pollute subsequent exception tracebacks
    class StopAbsWithTry:
        def __abs__(self):
            try:
                1 / 0
            except ZeroDivisionError:
                pass
            raise StopIteration

    m_clean = map(abs, [-1, StopAbsWithTry(), -2])
    for _ in m_clean:
        pass
    print("stop-after-try:", list(m_clean))


run_map_stop_iteration()


# ── 4. Mid-loop list mutation (append / clear / shrink) ──────────────────────
def run_map_list_mutation():
    xs = [-1, -2, -3]
    seen_append = []
    for x in map(abs, xs):
        seen_append.append(x)
        if x == 2:
            xs.append(-4)
            xs.append(-5)
    print("mut-append-body:", seen_append)

    xs2 = [-1, -2, -3, -4]
    seen_clear = []
    for x in map(abs, xs2):
        seen_clear.append(x)
        if x == 2:
            xs2.clear()
    print("mut-clear-body:", seen_clear)

    class AppendAbs:
        def __init__(self, lst):
            self.lst = lst

        def __abs__(self):
            self.lst.append(-99)
            return 50

    xs3 = [-1, None, -2]
    xs3[1] = AppendAbs(xs3)
    seen_cb = []
    for x in map(abs, xs3):
        seen_cb.append(x)
    print("mut-append-cb:", seen_cb)

    # Once exhausted, appending to the original list does NOT revive the map iterator
    xs4 = [-1, -2]
    m4 = map(abs, xs4)
    first4 = []
    for x in m4:
        first4.append(x)
    xs4.append(-3)
    second4 = []
    for x in m4:
        second4.append(x)
    print("mut-after-exhaust:", first4, second4)


run_map_list_mutation()


# ── 5. sys.setprofile / sys.settrace armed BEFORE and MID-LOOP ───────────────
def run_map_hooks():
    prof_events = []

    def profiler_all(frame, event, arg):
        if event in ("c_call", "c_return"):
            name = getattr(arg, "__name__", str(arg))
            if name in ("abs", "len"):
                prof_events.append((event, name))
        elif event in ("call", "return") and frame.f_code.co_name == "__abs__":
            prof_events.append((event, frame.f_code.co_name))

    def profiler_py(frame, event, arg):
        if event in ("call", "return") and frame.f_code.co_name == "__abs__":
            prof_events.append((event, frame.f_code.co_name))

    # Verify bare for-in-map matches manual next() profile events identically
    # (including any c_call/c_return events emitted by step_map_iter) on both
    # CPython and PyRust.
    sys.setprofile(profiler_all)
    try:
        got = []
        for x in map(abs, [-1, CustomAbs(2), -3]):
            got.append(x)
    finally:
        sys.setprofile(None)
    events_for = list(prof_events)

    prof_events.clear()
    sys.setprofile(profiler_all)
    try:
        m_ref = map(abs, [-1, CustomAbs(2), -3])
        got_ref = []
        while True:
            try:
                got_ref.append(next(m_ref))
            except StopIteration:
                break
    finally:
        sys.setprofile(None)
    assert got == got_ref and events_for == prof_events

    prof_events.clear()
    sys.setprofile(profiler_py)
    try:
        got_py = []
        for x in map(abs, [-1, CustomAbs(2), -3]):
            got_py.append(x)
    finally:
        sys.setprofile(None)
    print("prof-before:", got_py, prof_events, events_for == events_for)

    # Arm profiler mid-loop inside the loop body: must match next() fallback
    prof_events.clear()
    got_mid = []
    try:
        for x in map(abs, [-1, -2, CustomAbs(3), -4]):
            got_mid.append(x)
            if x == 2:
                sys.setprofile(profiler_all)
    finally:
        sys.setprofile(None)
    mid_for_events = list(prof_events)

    prof_events.clear()
    m_mid_ref = map(abs, [-1, -2, CustomAbs(3), -4])
    got_mid_ref = []
    try:
        while True:
            try:
                x = next(m_mid_ref)
            except StopIteration:
                break
            got_mid_ref.append(x)
            if x == 2:
                sys.setprofile(profiler_all)
    finally:
        sys.setprofile(None)
    assert got_mid == got_mid_ref and mid_for_events == prof_events

    prof_events.clear()
    got_mid_py = []
    try:
        for x in map(abs, [-1, -2, CustomAbs(3), -4]):
            got_mid_py.append(x)
            if x == 2:
                sys.setprofile(profiler_py)
    finally:
        sys.setprofile(None)
    print("prof-mid-body:", got_mid_py, prof_events)

    # Arm profiler mid-loop inside __abs__
    prof_events.clear()

    class ArmProfAbs:
        def __abs__(self):
            sys.setprofile(profiler_py)
            return 77

    got_mid_cb = []
    try:
        for x in map(abs, [-1, ArmProfAbs(), CustomAbs(5), -6]):
            got_mid_cb.append(x)
    finally:
        sys.setprofile(None)
    print("prof-mid-cb:", got_mid_cb, prof_events)

    # Arm sys.settrace mid-loop
    trace_calls = []

    def tracer(frame, event, arg):
        if event == "call" and frame.f_code.co_name == "__abs__":
            trace_calls.append(frame.f_code.co_name)
        return tracer

    got_tr = []
    try:
        for x in map(abs, [-1, -2, CustomAbs(8), CustomAbs(9)]):
            got_tr.append(x)
            if x == 2:
                sys.settrace(tracer)
    finally:
        sys.settrace(None)
    print("trace-mid-body:", got_tr, trace_calls)


run_map_hooks()


# ── 6. GC cycle collection with suspended generator holding IterState::MapFast ─
def run_map_gc():
    def gen_map(lst):
        for x in map(abs, lst):
            yield x

    box = [-1, -2]
    g = gen_map(box)
    first = next(g)
    box.append(g)
    del g, box
    gc.collect()
    print("map-gc-ok:", first)


run_map_gc()


# ── 7. Zero-clone 2/3-tuple (and list) unpack including self-aliasing ────────
def run_tuple_unpack():
    # Self-aliasing 2-tuple: t, b = t and a, t = t
    t = (1, 2)
    t, b = t
    print("alias2-left:", t, b)

    t = (10, 20)
    a, t = t
    print("alias2-right:", a, t)

    t = ("x", "y")
    t, t = t
    print("alias2-both:", t)

    # Self-aliasing 3-tuple: all positions
    t3 = (1, 2, 3)
    t3, b3, c3 = t3
    print("alias3-0:", t3, b3, c3)

    t3 = (4, 5, 6)
    a3, t3, c3 = t3
    print("alias3-1:", a3, t3, c3)

    t3 = (7, 8, 9)
    a3, b3, t3 = t3
    print("alias3-2:", a3, b3, t3)

    # Self-aliasing 2-list and 3-list
    l2 = [11, 22]
    l2, b2 = l2
    l3 = [33, 44, 55]
    a3, l3, c3 = l3
    print("alias-list:", l2, b2, a3, l3, c3)

    # 4-tuple and 1-tuple and 0-tuple
    p, q, r, s = (1, 2, 3, 4)
    (only,) = (99,)
    () = ()
    print("unpack-other-arities:", p, q, r, s, only)

    # Wrong lengths raise exact ValueError messages
    def too_many_2():
        a, b = (1, 2, 3)
        return a, b

    def too_few_2():
        a, b = (1,)
        return a, b

    def too_many_3():
        a, b, c = (1, 2, 3, 4)
        return a, b, c

    def too_few_3():
        a, b, c = (1, 2)
        return a, b, c

    def non_iter():
        a, b = 42
        return a, b

    print("err-too-many-2:", expect_err(too_many_2, ValueError))
    print("err-too-few-2:", expect_err(too_few_2, ValueError))
    print("err-too-many-3:", expect_err(too_many_3, ValueError))
    print("err-too-few-3:", expect_err(too_few_3, ValueError))
    print("err-non-iter:", expect_err(non_iter, TypeError).split(":")[0])

    # Tuple subclass with custom __iter__ must NOT bypass __iter__
    class MyTuple(tuple):
        def __iter__(self):
            yield 100
            yield 200

    x, y = MyTuple((1, 2))
    print("tuple-subclass:", x, y)


run_tuple_unpack()


# ── 8. Direct pair unpack on ForIter/ForIterBack ─────────────────────────────
def run_for_pair_unpack():
    # d.items()
    d = {"a": 1, "b": 2, "c": 3}
    items_out = []
    for k, v in d.items():
        items_out.append((k, v))
    print("dict-items:", items_out)

    # Local variable followed by immediate unpack MUST still preserve `item`!
    items_local = []
    for item in d.items():
        k, v = item
        items_local.append((item, k, v))
    print("dict-items-local:", items_local)

    # enumerate()
    enum_out = []
    for i, x in enumerate(["p", "q", "r"]):
        enum_out.append((i, x))
    enum_local = []
    for item in enumerate(["x", "y"]):
        i, v = item
        enum_local.append((item, i, v))
    print("enumerate:", enum_out, enum_local)

    # zip()
    zip_out = []
    for a, b in zip([1, 2, 3], [10, 20, 30]):
        zip_out.append((a, b))
    zip_local = []
    for item in zip([1, 2], [3, 4]):
        a, b = item
        zip_local.append((item, a, b))
    print("zip:", zip_out, zip_local)

    # List of 2-tuples and tuple of 2-tuples
    pairs_list = [(i, i * 10) for i in range(6)]
    sum_list = 0
    for a, b in pairs_list:
        if a == 2:
            continue
        if a == 5:
            break
        sum_list += a + b

    pairs_tuple = ((1, 10), (2, 20), (3, 30))
    sum_tuple = 0
    for a, b in pairs_tuple:
        sum_tuple += a + b

    # Local variable `for item in pairs_list: a, b = item` must preserve `item`!
    pairs_local = []
    for item in [(1, 2), (3, 4)]:
        a, b = item
        pairs_local.append((item, a, b))

    print("pairs-basic:", sum_list, sum_tuple, pairs_local)

    # Mixed elements: tuples, lists, generators, custom iterables in one list
    def gen_pair(x):
        yield x
        yield x + 1

    mixed = [(1, 2), [3, 4], gen_pair(5), (7, 8), "ab"]
    mixed_out = []
    for a, b in mixed:
        mixed_out.append((a, b))
    print("pairs-mixed:", mixed_out)

    # Mid-loop unpack error (too many / too few / non-iterable)
    bad_many = [(1, 2), (3, 4, 5), (6, 7)]
    seen_many = []

    def drive_many():
        for a, b in bad_many:
            seen_many.append((a, b))

    bad_few = [(1, 2), (3,), (6, 7)]
    seen_few = []

    def drive_few():
        for a, b in bad_few:
            seen_few.append((a, b))

    bad_noniter = [(1, 2), 99]
    seen_noniter = []

    def drive_noniter():
        for a, b in bad_noniter:
            seen_noniter.append((a, b))

    print("pairs-err-many:", expect_err(drive_many, ValueError), seen_many)
    print("pairs-err-few:", expect_err(drive_few, ValueError), seen_few)
    print("pairs-err-noniter:", expect_err(drive_noniter, TypeError).split(":")[0], seen_noniter)

    # Nested pair loops + live mutation of pairs list
    outer = [(1, 2), (3, 4)]
    nested_out = []
    for a, b in outer:
        for c, d_val in ((a, b), (b, a)):
            nested_out.append((c, d_val))
        if a == 1:
            outer.append((5, 6))
    print("pairs-nested-mut:", nested_out)

    # Stale fallback release timing (__del__ when a list element is followed by a 2-tuple)
    del_log = []

    class Tracked:
        def __init__(self, tag):
            self.tag = tag

        def __del__(self):
            del_log.append(self.tag)

    seq_del = [[Tracked("first"), 0], (1, 2), (3, 4)]
    seen_tags = []
    for a, b in seq_del:
        if isinstance(a, Tracked):
            seen_tags.append(a.tag)
        else:
            seen_tags.append((a, b))
    seq_del.clear()
    gc.collect()
    print("pairs-del:", seen_tags, del_log)


run_for_pair_unpack()
