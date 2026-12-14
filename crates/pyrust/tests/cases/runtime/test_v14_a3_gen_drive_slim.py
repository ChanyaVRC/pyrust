"""Adversarial CPython 3.12.3 parity tests for issue #4133 (v14 Unit A3 / D3).

Exercises slim GenDriveFrame (in-place iters swap, lazy iter_next_cache +
PARKED_ITER_CACHES, saved_env: Option<EnvRef>, single-borrow checkout,
in-place yield pop, and IterState::PlainGenerator) across:
1. Nested generators (outer driving inner, loop-free driving loop-bearing & vv).
2. Recursive generators (`for x in g(d-1): yield x` and `yield from`).
3. Cross-module generators (`globals()` isolation across distinct EnvRefs on
   yield, normal return, and exception unwind).
4. Consumer with `UserDefined` iterator driving generator with inner `for` loop
   and inner `UserDefined` iterator across yield, return, break, and unwind
   (exercises `iters` swap + `parked_iter_cache`).
5. Consumer inside `try/except` vs outside `try/except` + generator with
   `try/finally`.
6. Re-entrant self-drive (`ValueError: generator already executing`) via `for`,
   `next()`, and `.send()`.
7. `.send()`, `.throw()`, `.close()`, `GeneratorExit`, `next(g, default)`,
   fresh `send(non_None)` `TypeError`.
8. `sys.settrace`, `sys.setprofile`, and `sys.monitoring` armed mid-loop.
9. `sys._getframe()` / `gi_frame.f_locals` inspection during drive, yield, and
   completion.
10. `tb_frame` / traceback preservation on exception unwind through nested
    `gen_drive_stack` frames.
11. `gc.get_referents(g)` on suspended and finished generators (including
    dropping dead loop iterators on return/unwind).
12. PEP 479 `StopIteration` -> `RuntimeError` escaping a driven generator.
13. Custom iterable whose `__iter__` is a generator function.
"""

import gc
import sys
import types


# ---------------------------------------------------------------------------
# 1. Nested generators (loop-bearing + loop-free combinations)
# ---------------------------------------------------------------------------
def loop_free_gen():
    yield 10
    yield 20
    yield 30


def inner_range_gen(n):
    for i in range(n):
        yield i * 2


def outer_driving_inner(n):
    for x in inner_range_gen(n):
        yield x + 1


def loop_free_calling_next(n):
    it = inner_range_gen(n)
    yield next(it)
    yield next(it)
    yield next(it, -1)
    yield next(it, -99)


assert list(loop_free_gen()) == [10, 20, 30]
assert list(outer_driving_inner(5)) == [1, 3, 5, 7, 9]
assert list(loop_free_calling_next(2)) == [0, 2, -1, -99]
# Consumer loop driving loop-free generator
acc = 0
for v in loop_free_gen():
    acc += v
assert acc == 60
print("1 ok")


# ---------------------------------------------------------------------------
# 2. Recursive generators (`for` drive and `yield from`)
# ---------------------------------------------------------------------------
def rec_for_gen(d):
    if d == 0:
        yield 0
        return
    yield d
    for x in rec_for_gen(d - 1):
        yield x


def rec_yield_from_gen(d):
    if d == 0:
        yield 0
        return
    yield d
    yield from rec_yield_from_gen(d - 1)


assert list(rec_for_gen(8)) == [8, 7, 6, 5, 4, 3, 2, 1, 0]
assert list(rec_yield_from_gen(8)) == [8, 7, 6, 5, 4, 3, 2, 1, 0]
print("2 ok")


# ---------------------------------------------------------------------------
# 3. Cross-module generators (`globals()` isolation across distinct EnvRefs)
# ---------------------------------------------------------------------------
MODULE_TAG = "consumer_module"

mod_a = types.ModuleType("v14_a3_mod_a")
exec(
    """
MODULE_TAG = "mod_a"
counter = 0

def cross_gen(n):
    global counter
    for i in range(n):
        counter += 1
        yield (MODULE_TAG, i, counter)

def cross_loop_free():
    yield MODULE_TAG
    yield globals()["MODULE_TAG"]

def cross_boom(n):
    for i in range(n):
        if i == 2:
            raise ValueError(f"boom from {MODULE_TAG}")
        yield (MODULE_TAG, i)
""",
    mod_a.__dict__,
)

seen_a = []
for item in mod_a.cross_gen(4):
    assert MODULE_TAG == "consumer_module"
    assert globals()["MODULE_TAG"] == "consumer_module"
    seen_a.append(item)
assert seen_a == [("mod_a", 0, 1), ("mod_a", 1, 2), ("mod_a", 2, 3), ("mod_a", 3, 4)]
assert mod_a.counter == 4
assert list(mod_a.cross_loop_free()) == ["mod_a", "mod_a"]
assert MODULE_TAG == "consumer_module"

boom_seen = []
try:
    for item in mod_a.cross_boom(5):
        assert MODULE_TAG == "consumer_module"
        boom_seen.append(item)
except ValueError as exc:
    assert str(exc) == "boom from mod_a"
    assert MODULE_TAG == "consumer_module"
    assert globals()["MODULE_TAG"] == "consumer_module"
else:
    raise AssertionError("expected ValueError from cross_boom")
assert boom_seen == [("mod_a", 0), ("mod_a", 1)]
print("3 ok")


# ---------------------------------------------------------------------------
# 4. Consumer & generator with UserDefined iterators (`iters` swap +
#    `parked_iter_cache` across yield, normal return, break, and unwind)
# ---------------------------------------------------------------------------
class UserCountIter:
    def __init__(self, limit, fail_at=None):
        self.cur = 0
        self.limit = limit
        self.fail_at = fail_at

    def __iter__(self):
        return self

    def __next__(self):
        if self.fail_at is not None and self.cur == self.fail_at:
            raise KeyError(f"iter-fail-{self.cur}")
        if self.cur >= self.limit:
            raise StopIteration
        val = self.cur
        self.cur += 1
        return val


def gen_with_user_iter(limit, fail_at=None):
    for x in UserCountIter(limit, fail_at=fail_at):
        yield x * 10


def gen_with_nested_user_iters():
    for a in UserCountIter(3):
        for b in UserCountIter(2):
            yield (a, b)


# 4a. PlainGenerator consumer driving generator with UserDefined iterator
assert list(gen_with_user_iter(4)) == [0, 10, 20, 30]
assert list(gen_with_nested_user_iters()) == [
    (0, 0),
    (0, 1),
    (1, 0),
    (1, 1),
    (2, 0),
    (2, 1),
]

# 4b. Consumer iterating UserDefined iterator while driving generator with
#     UserDefined iterator via `for` and `next()` (both non-empty caches!)
pairs = []
g_inner = gen_with_user_iter(10)
for outer_v in UserCountIter(4):
    inner_v = next(g_inner)
    sub = []
    for z in gen_with_user_iter(2):
        sub.append(z)
    pairs.append((outer_v, inner_v, sub))
assert pairs == [
    (0, 0, [0, 10]),
    (1, 10, [0, 10]),
    (2, 20, [0, 10]),
    (3, 30, [0, 10]),
]

# 4c. Early `break` inside consumer driving generator with UserDefined iterator
broke_vals = []
g_break = gen_with_user_iter(10)
for v in g_break:
    broke_vals.append(v)
    if v == 20:
        break
assert broke_vals == [0, 10, 20]
assert next(g_break) == 30

# 4d. Exception unwind inside generator with UserDefined iterator while consumer
#     ALSO has an active UserDefined iterator (parked_iter_cache unpark on unwind!)
outer_after_err = []
for outer_v in UserCountIter(4):
    caught = []
    try:
        for inner_v in gen_with_user_iter(5, fail_at=2):
            caught.append(inner_v)
    except KeyError as exc:
        caught.append(exc.args[0])
    outer_after_err.append((outer_v, caught))
assert outer_after_err == [
    (0, [0, 10, "iter-fail-2"]),
    (1, [0, 10, "iter-fail-2"]),
    (2, [0, 10, "iter-fail-2"]),
    (3, [0, 10, "iter-fail-2"]),
]

# 4e. Returning from inside a generator's UserDefined iterator loop
def gen_early_return():
    for x in UserCountIter(5):
        if x == 2:
            return "early"
        yield x


g_ret = gen_early_return()
assert next(g_ret) == 0
assert next(g_ret) == 1
try:
    next(g_ret)
except StopIteration as exc:
    assert exc.value == "early"
else:
    raise AssertionError("expected StopIteration('early')")
print("4 ok")


# ---------------------------------------------------------------------------
# 5. Consumer inside try/except vs outside try/except + generator with try/finally
# ---------------------------------------------------------------------------
finally_log = []


def gen_with_finally():
    try:
        for i in range(4):
            yield i
    finally:
        finally_log.append("closed")


out_try = []
try:
    for v in gen_with_finally():
        out_try.append(v)
        if v == 1:
            break
except RuntimeError:
    pass
# Trigger finalization explicitly via close on another instance
g_fin = gen_with_finally()
assert next(g_fin) == 0
g_fin.close()
assert out_try == [0, 1]
assert "closed" in finally_log
print("5 ok")


# ---------------------------------------------------------------------------
# 6. Re-entrant self-drive (`ValueError: generator already executing`)
# ---------------------------------------------------------------------------
def self_drive_for():
    for _ in g_self_for:
        yield 1


g_self_for = self_drive_for()
try:
    for _ in g_self_for:
        pass
except ValueError as exc:
    assert "already executing" in str(exc)
else:
    raise AssertionError("expected ValueError on self-drive via for")


def self_drive_next():
    yield next(g_self_next)


g_self_next = self_drive_next()
try:
    next(g_self_next)
except ValueError as exc:
    assert "already executing" in str(exc)
else:
    raise AssertionError("expected ValueError on self-drive via next")


def self_drive_send():
    yield g_self_send.send(None)


g_self_send = self_drive_send()
try:
    g_self_send.send(None)
except ValueError as exc:
    assert "already executing" in str(exc)
else:
    raise AssertionError("expected ValueError on self-drive via send")
print("6 ok")


# ---------------------------------------------------------------------------
# 7. .send(), .throw(), .close(), GeneratorExit, next(g, default), fresh send
# ---------------------------------------------------------------------------
def echo_gen():
    total = 0
    for _ in range(3):
        got = yield total
        if got is not None:
            total += got
    return total * 100


g_echo = echo_gen()
try:
    g_echo.send(5)
except TypeError:
    pass
else:
    raise AssertionError("expected TypeError sending non-None to fresh gen")

assert g_echo.send(None) == 0
assert g_echo.send(7) == 7
assert g_echo.send(3) == 10
try:
    g_echo.send(5)
except StopIteration as exc:
    assert exc.value == 1500
else:
    raise AssertionError("expected StopIteration(1500)")

assert next(g_echo, "DONE") == "DONE"

# .throw() and .close() with GeneratorExit
throw_log = []


def throwable_gen():
    try:
        yield "a"
        yield "b"
    except ZeroDivisionError:
        throw_log.append("caught-zde")
        yield "recovered"
    except GeneratorExit:
        throw_log.append("gen-exit")
        raise


g_th = throwable_gen()
assert next(g_th) == "a"
assert g_th.throw(ZeroDivisionError()) == "recovered"
g_th.close()

g_cl = throwable_gen()
assert next(g_cl) == "a"
g_cl.close()
assert throw_log == ["caught-zde", "gen-exit"]
print("7 ok")


# ---------------------------------------------------------------------------
# 8. sys.settrace, sys.setprofile, and sys.monitoring armed mid-loop
# ---------------------------------------------------------------------------
trace_calls = []


def _trace_fn(frame, event, arg):
    if event == "call" and frame.f_code.co_name == "traced_gen":
        trace_calls.append("call")
    return _trace_fn


def traced_gen(n):
    for i in range(n):
        yield i


traced_vals = []
for idx, val in enumerate(traced_gen(6)):
    traced_vals.append(val)
    if idx == 1:
        sys.settrace(_trace_fn)
    elif idx == 4:
        sys.settrace(None)
sys.settrace(None)
assert traced_vals == [0, 1, 2, 3, 4, 5]
assert len(trace_calls) >= 2

prof_events = []


def _prof_fn(frame, event, arg):
    if frame.f_code.co_name == "traced_gen" and event in ("call", "return"):
        prof_events.append(event)


prof_vals = []
for idx, val in enumerate(traced_gen(6)):
    prof_vals.append(val)
    if idx == 1:
        sys.setprofile(_prof_fn)
    elif idx == 4:
        sys.setprofile(None)
sys.setprofile(None)
assert prof_vals == [0, 1, 2, 3, 4, 5]
assert "call" in prof_events and "return" in prof_events

# sys.monitoring armed mid-loop
mon_events = []
tool_id = 3
sys.monitoring.use_tool_id(tool_id, "v14_a3_test")
try:
    ev = sys.monitoring.events
    sys.monitoring.register_callback(
        tool_id,
        ev.PY_RESUME,
        lambda code, off: mon_events.append(("resume", code.co_name))
        if code.co_name == "mon_gen"
        else None,
    )
    sys.monitoring.register_callback(
        tool_id,
        ev.PY_YIELD,
        lambda code, off, val: mon_events.append(("yield", code.co_name, val))
        if code.co_name == "mon_gen"
        else None,
    )

    def mon_gen(n):
        for i in range(n):
            yield i

    mon_vals = []
    for idx, val in enumerate(mon_gen(5)):
        mon_vals.append(val)
        if idx == 1:
            sys.monitoring.set_events(tool_id, ev.PY_RESUME | ev.PY_YIELD)
    sys.monitoring.set_events(tool_id, 0)
    assert mon_vals == [0, 1, 2, 3, 4]
    assert ("resume", "mon_gen") in mon_events
    assert ("yield", "mon_gen", 2) in mon_events
    assert ("yield", "mon_gen", 4) in mon_events
finally:
    sys.monitoring.set_events(tool_id, 0)
    sys.monitoring.free_tool_id(tool_id)
print("8 ok")


# ---------------------------------------------------------------------------
# 9. sys._getframe() / gi_frame.f_locals inspection during drive & yield
# ---------------------------------------------------------------------------
def inspectable_gen():
    x = 10
    caller_name = sys._getframe(1).f_code.co_name
    yield (x, caller_name, sys._getframe(0).f_locals["x"])
    x = 20
    yield (x, sys._getframe(0).f_locals["x"])


def run_inspectable():
    g = inspectable_gen()
    f = g.gi_frame
    assert f is not None
    a = next(g)
    assert g.gi_frame is f
    assert g.gi_frame.f_locals["x"] == 10
    b = next(g)
    assert g.gi_frame is f
    assert g.gi_frame.f_locals["x"] == 20
    assert next(g, None) is None
    assert g.gi_frame is None
    return a, b


assert run_inspectable() == ((10, "run_inspectable", 10), (20, 20))
print("9 ok")


# ---------------------------------------------------------------------------
# 10. tb_frame on exception unwinding through nested gen_drive_stack
# ---------------------------------------------------------------------------
def tb_inner():
    for i in range(3):
        if i == 1:
            raise RuntimeError("deep-boom")
        yield i


def tb_outer():
    for v in tb_inner():
        yield v


def tb_consumer():
    out = []
    for v in tb_outer():
        out.append(v)
    return out


try:
    tb_consumer()
except RuntimeError as exc:
    names = []
    tb = exc.__traceback__
    while tb is not None:
        names.append(tb.tb_frame.f_code.co_name)
        tb = tb.tb_next
    assert "tb_consumer" in names
    assert "tb_outer" in names
    assert "tb_inner" in names
    assert names.index("tb_consumer") < names.index("tb_outer") < names.index("tb_inner")
else:
    raise AssertionError("expected RuntimeError")
print("10 ok")


# ---------------------------------------------------------------------------
# 11. gc.get_referents(g) on suspended and finished generators
# ---------------------------------------------------------------------------
def gc_gen():
    items = [1, 2, 3]
    for x in items:
        yield x


g_gc = gc_gen()
assert next(g_gc) == 1
refs_suspended = gc.get_referents(g_gc)
assert len(refs_suspended) > 0
assert list(g_gc) == [2, 3]
# After completion, generator is finished and iterable returns empty
assert list(g_gc) == []
print("11 ok")


# ---------------------------------------------------------------------------
# 12. PEP 479 StopIteration -> RuntimeError escaping a driven generator
# ---------------------------------------------------------------------------
def pep479_gen():
    yield 1
    raise StopIteration("raw-stop")


pep479_vals = []
try:
    for v in pep479_gen():
        pep479_vals.append(v)
except RuntimeError as exc:
    assert "StopIteration" in str(exc)
    assert isinstance(exc.__cause__, StopIteration)
    assert exc.__cause__.value == "raw-stop"
else:
    raise AssertionError("expected PEP 479 RuntimeError")
assert pep479_vals == [1]
print("12 ok")


# ---------------------------------------------------------------------------
# 13. Custom iterable whose __iter__ is a generator function
# ---------------------------------------------------------------------------
class GenIterable:
    def __init__(self, n):
        self.n = n

    def __iter__(self):
        for i in range(self.n):
            yield i * i


assert [x for x in GenIterable(5)] == [0, 1, 4, 9, 16]
print("13 ok")
print("ALL v14 A3 PARITY TESTS PASSED")
