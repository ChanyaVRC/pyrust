"""`while True:` loops with a top or bottom `break` test close with one
conditional back-edge (#3676).  Every observable behaviour must match CPython:
break/continue/return placement, handler regions, tracebacks on later
iterations, module-global visibility, and non-int operands."""

import sys


def last_lineno(exc_type, func, *args):
    try:
        func(*args)
    except exc_type:
        tb = sys.exc_info()[2]
        while tb.tb_next is not None:
            tb = tb.tb_next
        return tb.tb_frame.f_code.co_name, tb.tb_lineno
    return None


# ── bottom break, function scope ───────────────────────────────────────────
def bottom_fn(n):
    i = 0
    while True:
        i += 1
        if i >= n:
            break
    return i


def bottom_total(n):
    i = 0
    total = 0
    while True:
        total += i
        i += 1
        if i >= n:
            break
    return total, i


print([bottom_fn(n) for n in (0, 1, 2, 7)])
print([bottom_total(n) for n in (0, 1, 2, 7)])


# ── top break, function scope ──────────────────────────────────────────────
def top_fn(n):
    i = 0
    while True:
        if i >= n:
            break
        i += 1
    return i


def top_total(n):
    i = 0
    total = 0
    while True:
        if i >= n:
            break
        total += i
        i += 1
    return total, i


print([top_fn(n) for n in (-3, 0, 1, 2, 7)])
print([top_total(n) for n in (-3, 0, 1, 2, 7)])


# ── break test with a fall-through tail after the loop ─────────────────────
def top_with_tail(n):
    i = 0
    acc = []
    while True:
        if i >= n:
            break
        acc.append(i)
        i += 1
    acc.append("tail")
    return acc


def bottom_with_tail(n):
    i = 0
    acc = []
    while True:
        acc.append(i)
        i += 1
        if i >= n:
            break
    acc.append("tail")
    return acc


print(top_with_tail(3), bottom_with_tail(3), bottom_with_tail(0))


# ── continue edges and interior branches ───────────────────────────────────
def with_continue_bottom(n):
    i = 0
    total = 0
    while True:
        i += 1
        if i % 3 == 0:
            continue
        total += i
        if i >= n:
            break
    return total, i


def with_continue_top(n):
    i = 0
    total = 0
    while True:
        if i >= n:
            break
        i += 1
        if i % 3 == 0:
            continue
        total += i
    return total, i


print(with_continue_bottom(10), with_continue_top(10))


# ── multiple breaks ─────────────────────────────────────────────────────────
def two_breaks(n, m):
    i = 0
    while True:
        if i >= n:
            break
        i += 1
        if i >= m:
            break
    return i


print([two_breaks(a, b) for a in (0, 3, 9) for b in (0, 4, 20)])


# ── nested loops ────────────────────────────────────────────────────────────
def nested(n, m):
    out = []
    i = 0
    while True:
        j = 0
        while True:
            j += 1
            if j >= m:
                break
        out.append((i, j))
        i += 1
        if i >= n:
            break
    return out


def nested_top(n, m):
    out = []
    i = 0
    while True:
        if i >= n:
            break
        j = 0
        while True:
            if j >= m:
                break
            j += 1
        out.append((i, j))
        i += 1
    return out


print(nested(3, 4), nested_top(3, 4))


# ── try / finally / with boundaries ─────────────────────────────────────────
events = []


def in_try_finally(n):
    i = 0
    while True:
        try:
            i += 1
            if i >= n:
                break
        finally:
            events.append(("fin", i))
    return i


def try_around_loop(n):
    i = 0
    try:
        while True:
            i += 1
            if i >= n:
                break
        events.append(("after-loop", i))
    finally:
        events.append(("outer-fin", i))
    return i


def try_top_break(n):
    i = 0
    try:
        while True:
            if i >= n:
                break
            i += 1
    finally:
        events.append(("top-fin", i))
    return i


class Ctx:
    def __enter__(self):
        events.append("enter")
        return self

    def __exit__(self, *exc):
        events.append("exit")
        return False


def in_with(n):
    i = 0
    while True:
        with Ctx():
            i += 1
            if i >= n:
                break
    return i


def with_around_loop(n):
    i = 0
    with Ctx():
        while True:
            if i >= n:
                break
            i += 1
    return i


print(in_try_finally(3), try_around_loop(3), try_top_break(3), in_with(2), with_around_loop(2))
print(events)


def except_in_loop(n):
    i = 0
    caught = 0
    while True:
        try:
            i += 1
            if i == 2:
                raise ValueError(i)
        except ValueError:
            caught += 1
        if i >= n:
            break
    return i, caught


print(except_in_loop(5))


# ── return from inside the loop and exit blocks ─────────────────────────────
def return_in_loop(n):
    i = 0
    while True:
        i += 1
        if i >= n:
            return ("ret", i)


print(return_in_loop(3), return_in_loop(0))


# ── non-int operands keep their generic semantics ───────────────────────────
def float_loop(limit):
    x = 0.5
    while True:
        x += 0.25
        if x >= limit:
            break
    return x


def str_loop(limit):
    s = ""
    while True:
        s += "a"
        if s >= limit:
            break
    return s


def big_loop(limit):
    x = 2**62
    while True:
        x += 2**61
        if x >= limit:
            break
    return x


def bool_loop(limit):
    x = False
    n = 0
    while True:
        n += 1
        x = n > limit
        if x == True:
            break
    return n


print(float_loop(2), str_loop("aaa"), big_loop(2**64), bool_loop(3))


# ── tracebacks: a comparison that fails on a later iteration ────────────────
def bad_bottom():
    i = 0
    limit = 5
    while True:
        i += 1
        limit = "a"
        if i >= limit:
            break


def bad_top():
    i = 0
    limit = 5
    while True:
        if i >= limit:
            break
        i += 1
        limit = "a"


def bad_body_after_top():
    i = 0
    limit = 5
    while True:
        if i >= limit:
            break
        limit = 1 / 0 if i == 2 else limit
        i += 1


def bad_const_cmp():
    x = 0
    while True:
        x += 1
        if x >= 3:
            break
        x = "s"


print(last_lineno(TypeError, bad_bottom))
print(last_lineno(TypeError, bad_top))
print(last_lineno(ZeroDivisionError, bad_body_after_top))
print(last_lineno(TypeError, bad_const_cmp))


class Flaky:
    def __init__(self):
        self.calls = 0

    def __ge__(self, other):
        self.calls += 1
        if self.calls == 3:
            raise RuntimeError("third compare")
        return False


def flaky_bottom():
    f = Flaky()
    while True:
        pass_through = 1
        if f >= 10:
            break


def flaky_top():
    f = Flaky()
    while True:
        if f >= 10:
            break
        pass_through = 1


print(last_lineno(RuntimeError, flaky_bottom))
print(last_lineno(RuntimeError, flaky_top))

# ── comparison evaluation count / order ─────────────────────────────────────
trace = []


class Probe:
    def __init__(self, name, stop_after):
        self.name = name
        self.left = stop_after

    def __ge__(self, other):
        trace.append(self.name)
        self.left -= 1
        return self.left <= 0


def count_bottom():
    p = Probe("b", 3)
    while True:
        trace.append("body")
        if p >= 0:
            break


def count_top():
    p = Probe("t", 3)
    while True:
        if p >= 0:
            break
        trace.append("body")


count_bottom()
count_top()
print(trace)

# ── module scope: globals stay observable between iterations ────────────────
snapshots = []


def snap():
    snapshots.append((globals().get("gi"), globals().get("gtotal")))
    return False


gi = 0
gtotal = 0
while True:
    gtotal += gi
    gi += 1
    if gi >= 5:
        break
print(gi, gtotal)

gi = 0
gtotal = 0
while True:
    if gi >= 5:
        break
    gtotal += gi
    gi += 1
print(gi, gtotal)

gi = 0
gtotal = 0
while True:
    gtotal += gi
    gi += 1
    if snap():
        break
    if gi >= 4:
        break
print(snapshots)

# A module-scope loop whose bound is rebound to a non-int mid-loop.
gi = 0
glimit = 10
try:
    while True:
        gi += 1
        if gi == 3:
            glimit = "x"
        if gi >= glimit:
            break
except TypeError as exc:
    print("TypeError", gi, exc)

# Module-scope loop that deletes a global the loop reads.
gk = 0
try:
    while True:
        gk += 1
        if gk == 2:
            del gk
        if gk >= 5:
            break
except NameError as exc:
    print("NameError", exc)


# ── generator / coroutine-shaped bodies ─────────────────────────────────────
def gen_bottom(n):
    i = 0
    while True:
        yield i
        i += 1
        if i >= n:
            break


def gen_top(n):
    i = 0
    while True:
        if i >= n:
            break
        yield i
        i += 1


print(list(gen_bottom(4)), list(gen_top(4)), list(gen_bottom(0)), list(gen_top(0)))


# ── loop variable observed by a closure ─────────────────────────────────────
def closure_loop(n):
    i = 0
    seen = []

    def peek():
        return i

    while True:
        i += 1
        seen.append(peek())
        if i >= n:
            break
    return seen


print(closure_loop(4))
