# Parity tests for issue #3725: fusing continue-path `x += c; continue` /
# `x -= c; continue` into `COUNT_CMP_JUMP*` across module scope and function
# scope, including while..else, nested control flow, try/except, large-int
# transitions, non-int deopt, and sys.settrace line events.

import sys

namespace = globals()


# ── 1. Module-scope continue loops & deferred-sync flushing ───────────────────
# Even upper bound: final iteration exits via primary latch.
m_i = 0
m_total = 0
while m_i < 100:
    if m_i % 2 == 0:
        m_i += 1
        continue
    m_total += m_i
    m_i += 1
print("mod_even_bound", m_i, m_total, namespace["m_i"], namespace["m_total"])

# Odd upper bound: final iteration (m_i == 100) takes the `continue` latch
# (`m_i` becomes 101, fails `101 < 101`, exits through continue's fallthrough
# Jump -> deferred-sync stub!).
m_i2 = 0
m_total2 = 0
while m_i2 < 101:
    if m_i2 % 2 == 0:
        m_i2 += 1
        continue
    m_total2 += m_i2
    m_i2 += 1
print("mod_odd_bound", m_i2, m_total2, namespace["m_i2"], namespace["m_total2"])

# Zero-trip module-scope continue loop.
m_z = 0
m_zt = 99
while m_z < 0:
    if m_z % 2 == 0:
        m_z += 1
        continue
    m_zt += m_z
    m_z += 1
print("mod_zero_trip", m_z, m_zt, namespace["m_z"], namespace["m_zt"])

# Module-scope decrementing top-break `while True: if n == 0: break` + continue
# exiting on the continue latch (`m_d = 11`, last step `2 -> 1 -> 0` or `m_d = 10`).
m_d = 10
m_dt = 0
while True:
    if m_d == 0:
        break
    if m_d % 2 == 0:
        m_d -= 1
        continue
    m_dt += m_d
    m_d -= 1
print("mod_dec_top_break", m_d, m_dt, namespace["m_d"], namespace["m_dt"])

# Module-scope `while ... else:` exiting via continue latch vs break.
m_we = 0
m_we_sum = 0
m_we_else = False
while m_we < 7:
    if m_we % 2 == 0:
        m_we += 1
        continue
    m_we_sum += m_we
    m_we += 1
else:
    m_we_else = True
print("mod_while_else_cont_exit", m_we, m_we_sum, m_we_else, namespace["m_we"], namespace["m_we_else"])

m_wb = 0
m_wb_sum = 0
m_wb_else = False
while m_wb < 20:
    if m_wb % 2 == 0:
        m_wb += 1
        continue
    if m_wb == 7:
        break
    m_wb_sum += m_wb
    m_wb += 1
else:
    m_wb_else = True
print("mod_while_else_break", m_wb, m_wb_sum, m_wb_else, namespace["m_wb"], namespace["m_wb_else"])


# ── 2. Function-scope continue loops ──────────────────────────────────────────
def fn_reg_bound(n):
    i = 0
    total = 0
    while i < n:
        if i % 2 == 0:
            i += 1
            continue
        total += i
        i += 1
    return i, total


def fn_const_bound(start):
    i = start
    total = 0
    while i < 51:
        if i % 2 == 0:
            i += 1
            continue
        total += i
        i += 1
    return i, total


def fn_reversed_bound(limit):
    i = 0
    total = 0
    while limit > i:
        if i % 2 == 0:
            i += 1
            continue
        total += i
        i += 1
    return i, total


def fn_decrement_gt(n):
    total = 0
    while n > 0:
        if n % 2 == 0:
            n -= 1
            continue
        total += n
        n -= 1
    return n, total


def fn_decrement_top_break(n):
    total = 0
    while True:
        if n == 0:
            break
        if n % 3 == 0:
            n -= 1
            continue
        total += n
        n -= 1
    return n, total


def fn_decrement_nonaug(n):
    total = 0
    while n > 0:
        if n % 2 == 0:
            n = n - 1
            continue
        total += n
        n = n - 1
    return n, total


def fn_multi_continue(n):
    i = 0
    total = 0
    while i < n:
        if i % 3 == 0:
            i += 1
            continue
        if i % 5 == 0:
            i += 2
            continue
        total += i
        i += 1
    return i, total


def fn_continue_only_dynamic_primary(n, step):
    i = 0
    total = 0
    while i < 100:
        if i % 2 == 0:
            i += 1
            continue
        total += i
        i += step
    return i, total


def fn_len_header_continue(xs):
    i = 0
    total = 0
    while i < len(xs):
        if i % 2 == 0:
            i += 1
            continue
        total += i
        i += 1
    return i, total


def fn_while_else_modes(n, stop_at):
    i = 0
    total = 0
    ran_else = False
    while i < n:
        if i % 2 == 0:
            i += 1
            continue
        if i == stop_at:
            break
        total += i
        i += 1
    else:
        ran_else = True
    return i, total, ran_else


def fn_nested_if_continue_break(n):
    i = 0
    total = 0
    skipped = 0
    while i < n:
        if i % 2 == 0:
            skipped += 1
            if i % 6 == 0:
                i += 2
                continue
            i += 1
            continue
        elif i % 7 == 0:
            if i > 20:
                break
            i += 3
            continue
        total += i
        i += 1
    return i, total, skipped


def fn_nested_while_continue(rows, cols):
    r = 0
    acc = 0
    while r < rows:
        if r % 2 == 0:
            r += 1
            continue
        c = 0
        while c < cols:
            if c % 2 == 0:
                c += 1
                continue
            acc += r * 10 + c
            c += 1
        r += 1
    return r, acc


print("fn_reg_bound", [fn_reg_bound(x) for x in (-1, 0, 1, 2, 10, 11)])
print("fn_const_bound", [fn_const_bound(x) for x in (0, 49, 50, 51, 60)])
print("fn_reversed_bound", [fn_reversed_bound(x) for x in (0, 1, 10, 11)])
print("fn_decrement_gt", [fn_decrement_gt(x) for x in (-2, 0, 1, 2, 10, 11)])
print("fn_decrement_top_break", [fn_decrement_top_break(x) for x in (0, 1, 2, 3, 12)])
print("fn_decrement_nonaug", [fn_decrement_nonaug(x) for x in (0, 1, 10, 11)])
print("fn_multi_continue", [fn_multi_continue(x) for x in (0, 1, 6, 15, 21)])
print("fn_cont_only_dyn", fn_continue_only_dynamic_primary(100, 3), fn_continue_only_dynamic_primary(100, 4))
print("fn_len_header", fn_len_header_continue([]), fn_len_header_continue([0] * 10), fn_len_header_continue([0] * 11))
print(
    "fn_while_else",
    fn_while_else_modes(0, -1),
    fn_while_else_modes(10, -1),
    fn_while_else_modes(11, -1),
    fn_while_else_modes(20, 7),
)
print("fn_nested_if", [fn_nested_if_continue_break(x) for x in (0, 10, 25, 40)])
print("fn_nested_while", fn_nested_while_continue(0, 5), fn_nested_while_continue(6, 7), fn_nested_while_continue(7, 6))


# ── 3. i16 immediate boundaries on continue path ──────────────────────────────
def fn_i16_continue_bounds():
    # `i -= -32768` (`Sub(i16::MIN)`) must not overflow i16 negation.
    i = -65536
    hits = 0
    while i < 100000:
        if hits % 2 == 0:
            hits += 1
            i -= -32768
            continue
        hits += 1
        i += 1
    a = (hits, i)

    # `i -= 32767` (`imm = -32767`, fits i16).
    i = 100000
    hits = 0
    while i > 0:
        if hits % 2 == 0:
            hits += 1
            i -= 32767
            continue
        hits += 1
        i -= 1
    b = (hits, i)

    # `i = i - 32768` (`imm = -32768 == i16::MIN`, fits i16).
    i = 100000
    hits = 0
    while i > 0:
        if hits % 2 == 0:
            hits += 1
            i = i - 32768
            continue
        hits += 1
        i -= 1
    c = (hits, i)
    return a, b, c


print("i16_continue_bounds", fn_i16_continue_bounds())


# ── 4. try / except / finally interactions ────────────────────────────────────
def fn_loop_inside_try(n, trigger_err):
    i = 0
    total = 0
    try:
        while i < n:
            if i % 2 == 0:
                i += 1
                continue
            total += i
            i += 1
        if trigger_err:
            raise ValueError("after loop")
    except ValueError:
        return i, total, "caught"
    return i, total, "ok"


def fn_try_inside_loop(n):
    i = 0
    total = 0
    caught = 0
    finally_hits = 0
    while i < n:
        try:
            if i % 3 == 0:
                i += 1
                continue
            if i % 5 == 0:
                raise ZeroDivisionError()
            total += i
        except ZeroDivisionError:
            caught += 1
            i += 1
            continue
        finally:
            finally_hits += 1
        i += 1
    return i, total, caught, finally_hits


print("try_around_loop", fn_loop_inside_try(11, False), fn_loop_inside_try(11, True))
print("try_inside_loop", fn_try_inside_loop(0), fn_try_inside_loop(16))


# ── 5. Large-int tier transitions (+-2**47 and +-2**63) ───────────────────────
def fn_large_int_continue():
    # Crossing +2**47 upward via continue path.
    i = (1 << 47) - 4
    stop = (1 << 47) + 5
    acc = 0
    while i < stop:
        if i % 2 == 0:
            i += 1
            continue
        acc += i - (1 << 47)
        i += 1
    up_pos47 = (i - (1 << 47), acc)

    # Crossing -2**47 downward via continue path.
    n = -(1 << 47) + 4
    stop_n = -(1 << 47) - 5
    acc = 0
    while n > stop_n:
        if n % 2 == 0:
            n -= 1
            continue
        acc += n + (1 << 47)
        n -= 1
    down_neg47 = (n + (1 << 47), acc)

    # Crossing i64::MAX upward via continue path (`i += 5; continue`) into BigInt,
    # exiting cleanly when the new BigInt >= stop.
    i = (1 << 63) - 2
    stop_hi = (1 << 63) - 1
    steps = 0
    while i < stop_hi:
        if i % 2 == 0:
            steps += 1
            i += 5
            continue
        steps += 1
        i += 1
    cross_i64_max_exit = (steps, i - (1 << 63), type(i).__name__)

    # Crossing i64::MIN downward via continue path (`n -= 5; continue`) into BigInt,
    # exiting cleanly when the new BigInt <= stop_lo.
    n = -(1 << 63) + 2
    stop_lo = -(1 << 63)
    steps = 0
    while n > stop_lo:
        if n % 2 == 0:
            steps += 1
            n -= 5
            continue
        steps += 1
        n -= 1
    cross_i64_min_exit = (steps, n + (1 << 63), type(n).__name__)

    # Already-BigInt bounds: must deopt and still match CPython exactly.
    big_start = (1 << 65) - 3
    big_stop = (1 << 65) + 4
    big_acc = 0
    b = big_start
    while b < big_stop:
        if b % 2 == 0:
            b += 1
            continue
        big_acc += b - (1 << 65)
        b += 1
    already_bigint = (b - (1 << 65), big_acc, type(b).__name__)

    return up_pos47, down_neg47, cross_i64_max_exit, cross_i64_min_exit, already_bigint


print("large_int_continue", fn_large_int_continue())


# ── 6. Non-int deopt & custom dunders ─────────────────────────────────────────
class TrackedInt(int):
    add_calls = 0
    lt_calls = 0

    def __add__(self, other):
        TrackedInt.add_calls += 1
        return TrackedInt(int.__add__(self, other))

    def __lt__(self, other):
        TrackedInt.lt_calls += 1
        return int.__lt__(self, other)


class CustomCounter:
    def __init__(self, v):
        self.v = v
        self.iadd_calls = 0

    def __iadd__(self, other):
        self.iadd_calls += 1
        self.v += other
        return self

    def __mod__(self, other):
        return self.v % other

    def __lt__(self, other):
        return self.v < other

    def __radd__(self, other):
        return other + self.v


def fn_deopt_counter(start, stop):
    i = start
    total = 0
    while i < stop:
        if i % 2 == 0:
            i += 1
            continue
        total += i
        i += 1
    return i, total


print("deopt_float", fn_deopt_counter(0.0, 7.0), fn_deopt_counter(0, 6.5))
print("deopt_bool", fn_deopt_counter(False, 5))

TrackedInt.add_calls = 0
TrackedInt.lt_calls = 0
ti_res = fn_deopt_counter(TrackedInt(0), 5)
print("deopt_subclass", ti_res, type(ti_res[0]).__name__, TrackedInt.add_calls, TrackedInt.lt_calls)

cc = CustomCounter(0)
cc_res = fn_deopt_counter(cc, 5)
print("deopt_custom", cc_res[0] is cc, cc.v, cc_res[1], cc.iadd_calls)


# ── 7. sys.settrace line-event parity ─────────────────────────────────────────
trace_events = []


def tracer(frame, event, arg):
    if frame.f_code.co_name == "traced_continue":
        trace_events.append((event, frame.f_lineno - frame.f_code.co_firstlineno))
    return tracer


def traced_continue(n):
    i = 0
    total = 0
    while i < n:
        if i % 2 == 0:
            i += 1
            continue
        total += i
        i += 1
    return total


sys.settrace(tracer)
t_res_even = traced_continue(4)
t_res_odd = traced_continue(5)
sys.settrace(None)
print("traced_results", t_res_even, t_res_odd)
print("traced_events", trace_events)
