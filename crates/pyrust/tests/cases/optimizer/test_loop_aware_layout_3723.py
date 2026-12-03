"""Loop-aware block layout (#3723): every loop is emitted as one contiguous
range and the blocks that leave it (break targets, returns, raises, the code
after the loop) are laid out after its back-edge.  This only moves code, so
every observable behaviour must match CPython: results, evaluation order,
exception regions, traceback line numbers, and `sys.settrace` line events."""

import sys


def last_lineno(exc_type, func, *args):
    try:
        func(*args)
    except exc_type as exc:
        tb = sys.exc_info()[2]
        while tb.tb_next is not None:
            tb = tb.tb_next
        return type(exc).__name__, tb.tb_frame.f_code.co_name, tb.tb_lineno
    return None


# ── top break followed by a tail, function scope ────────────────────────────
def countdown(n):
    acc = 0
    while True:
        if n == 0:
            break
        acc += n
        n -= 1
    assert acc >= 0, acc
    tail = [acc, n]
    tail.append("tail")
    return tail


print("countdown", [countdown(n) for n in (0, 1, 2, 10)])
print("countdown-float", countdown(3.0))
print("countdown-bool", countdown(True))


def countdown_bad_tail(n):
    acc = 0
    while True:
        if n == 0:
            break
        acc += n
        n -= 1
    assert acc > 100, ("small", acc)
    return acc


print("bad-tail", last_lineno(AssertionError, countdown_bad_tail, 3))


# ── a break reached only on a nested branch ─────────────────────────────────
def nested_branch_break(limit, picks):
    i = 0
    seen = []
    while True:
        if picks(i):
            if i > limit:
                seen.append(("break", i))
                break
            i += 2
        else:
            i += 1
        seen.append(i)
    seen.append("after")
    return seen


print("nested-branch", nested_branch_break(6, lambda k: k % 3 == 0))
print("nested-branch-0", nested_branch_break(-1, lambda k: True))


# ── multiple breaks, continue, while/else ───────────────────────────────────
def multi(n, stop):
    i = 0
    total = 0
    while i < n:
        i += 1
        if i == stop:
            total -= 1000
            break
        if i % 2:
            continue
        total += i
        if total > 40:
            total += 1
            break
    else:
        total = ("else", total)
    return total, i


print("multi", [multi(n, s) for n in (0, 5, 20) for s in (0, 3, 30)])


def while_true_else_like(n):
    out = []
    while True:
        if n <= 0:
            out.append("exit-a")
            break
        n -= 1
        if n == 5:
            out.append("exit-b")
            break
        out.append(n)
    out.append("tail")
    return out


print("two-exits", while_true_else_like(3), while_true_else_like(8))


# ── returns and raises as loop exits ────────────────────────────────────────
def find(xs, target):
    i = 0
    while True:
        if i >= len(xs):
            return -1
        if xs[i] == target:
            return i
        i += 1


print("find", find([4, 5, 6], 6), find([4, 5, 6], 9), find([], 1))


def raise_exit(n):
    i = 0
    while True:
        if i > n:
            raise ValueError(i)
        i += 1


print("raise-exit", last_lineno(ValueError, raise_exit, 2))


# ── try / except / finally inside and around loops ──────────────────────────
log = []


def try_in_loop(n):
    i = 0
    while True:
        try:
            if i >= n:
                break
            if i == 1:
                raise KeyError(i)
            if i == 2:
                i += 10
                continue
            i += 1
        except KeyError as exc:
            log.append(("caught", exc.args))
            i += 1
        finally:
            log.append(("finally", i))
    log.append(("after", i))
    return i


print("try-in-loop", try_in_loop(0), try_in_loop(5), log)
log.clear()


def return_from_finally_loop(n):
    i = 0
    while True:
        try:
            i += 1
            if i == n:
                return "ret", i
        finally:
            log.append(i)


print("finally-ret", return_from_finally_loop(3), log)
log.clear()


def except_break(items):
    out = []
    while True:
        try:
            out.append(items.pop())
        except IndexError:
            out.append("empty")
            break
        except TypeError:
            return "type"
    out.append("tail")
    return out


print("except-break", except_break([1, 2, 3]), except_break([]))


def loop_in_try(n):
    out = []
    try:
        while True:
            if n == 0:
                break
            out.append(10 // n)
            n -= 1
        out.append("tail")
        out.append(1 // n)
    except ZeroDivisionError:
        out.append("zde")
    finally:
        out.append("fin")
    return out


print("loop-in-try", loop_in_try(3))


class Ctx:
    def __enter__(self):
        log.append("enter")
        return self

    def __exit__(self, *exc):
        log.append(("exit", exc[0].__name__ if exc[0] else None))
        return False


def with_loop(n):
    i = 0
    while True:
        with Ctx():
            if i >= n:
                break
            i += 1
    log.append("tail")
    return i


print("with-loop", with_loop(2), log)
log.clear()


# ── nested loops ────────────────────────────────────────────────────────────
def nested(n):
    out = []
    for i in range(n):
        j = 0
        while True:
            if j >= i:
                break
            if j == 2:
                j += 3
                continue
            j += 1
        if i == 4:
            continue
        out.append((i, j))
    out.append("tail")
    return out


print("nested", nested(7))


def nested_return(grid, target):
    r = 0
    while True:
        if r >= len(grid):
            break
        c = 0
        while True:
            if c >= len(grid[r]):
                break
            if grid[r][c] == target:
                return r, c
            c += 1
        r += 1
    return None


print("nested-return", nested_return([[1, 2], [3, 4]], 4), nested_return([[1]], 9))


# ── generators ──────────────────────────────────────────────────────────────
def gen(n):
    while True:
        if n == 0:
            break
        yield n
        n -= 1
    yield "tail"


print("gen", list(gen(3)), list(gen(0)))


# ── tracebacks inside the loop and in the moved exit tail ───────────────────
def bad_in_body(n):
    i = 0
    while True:
        if i >= n:
            break
        i += 1
        x = 1 // (i - 2)
    return x


def bad_in_header():
    i = 0
    limit = 3
    while True:
        if i >= limit:
            break
        i += 1
        limit = None


def bad_after_break(n):
    while True:
        if n == 0:
            break
        n -= 1
    return 1 // n


print(last_lineno(ZeroDivisionError, bad_in_body, 5))
print(last_lineno(TypeError, bad_in_header))
print(last_lineno(ZeroDivisionError, bad_after_break, 2))


class Flaky:
    """Compares like its value, but raises on the third comparison."""

    def __init__(self, v):
        self.v = v
        self.calls = 0

    def _bump(self):
        self.calls += 1
        if self.calls == 3:
            raise RuntimeError("third compare")

    def __eq__(self, other):
        self._bump()
        return self.v == other

    def __lt__(self, other):
        self._bump()
        return self.v < other

    def __isub__(self, k):
        self.v -= k
        return self


def frame_lineno(func, *args):
    """The line `func` itself was executing when the comparison raised."""
    try:
        func(*args)
    except RuntimeError:
        tb = sys.exc_info()[2]
        while tb.tb_frame.f_code.co_name != func.__name__:
            tb = tb.tb_next
        return func.__name__, tb.tb_lineno
    return None


# The loop test re-runs at the back-edge; a later comparison with the same
# operator must not lend it its line.
def flaky_top_break_same_op_tail(n):
    n = Flaky(n)
    acc = 0
    while True:
        if n == 0:
            break
        acc += 1
        n -= 1
    assert acc == 5
    return acc


def flaky_while_same_op_tail(x):
    i = Flaky(0)
    while i < x:
        i.v += 1
    assert i < x + 1
    return i


print(frame_lineno(flaky_top_break_same_op_tail, 10))
print(frame_lineno(flaky_while_same_op_tail, 10))


# ── sys.settrace line events ────────────────────────────────────────────────
events = []


def tracer(frame, event, arg):
    if frame.f_code.co_name.startswith("traced_"):
        events.append((frame.f_code.co_name, event, frame.f_lineno - frame.f_code.co_firstlineno))
    return tracer


# (`while True:` lines and `break` lines are not traced yet on any layout, so
# the traced loops exit through their test or a `return`.)
def traced_return_exit(n):
    acc = 0
    while n >= 0:
        if n == 0:
            return acc
        acc += n
        n -= 1
    return None


def traced_for_return(xs):
    for x in xs:
        if x > 2:
            return x
        x += 1
    return -1


def traced_while_else(n):
    total = 0
    while n > 0:
        total += n
        n -= 1
    else:
        total = -total
    total += 1
    return total


def traced_nested(n):
    out = 0
    for i in range(n):
        j = i
        while j > 0:
            out += j
            j -= 1
        out *= 2
    return out


sys.settrace(tracer)
results = (
    traced_return_exit(2),
    traced_for_return([1, 3]),
    traced_for_return([]),
    traced_while_else(2),
    traced_nested(2),
)
sys.settrace(None)
print("traced", results)
for ev in events:
    print("  ", ev)


# ── module scope: the same shapes with a tail after the loop ────────────────
n = 1000
acc = 0
while True:
    if n == 0:
        break
    acc += n
    n -= 1
assert acc == 500500, acc
print("module-countdown", acc, n)

i = 0
total = 0
while True:
    if i >= 50:
        break
    total += i
    i += 1
print("module-top-break", total, i)

# A global rebound to a non-int mid-loop, and an int growing past 64 bits.
gi = 0
glimit = 10
try:
    while True:
        if gi >= glimit:
            break
        gi += 1
        if gi == 4:
            glimit = "x"
except TypeError as exc:
    print("module-TypeError", gi, exc)

big = 2**62
steps = 0
while True:
    if big > 2**65:
        break
    big += 2**61
    steps += 1
print("module-big", big, steps)


def observe():
    return gk


gk = 0
seen = []
while True:
    if gk >= 3:
        break
    seen.append(observe())
    gk += 1
print("module-observe", seen, gk)
