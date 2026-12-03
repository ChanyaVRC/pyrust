# Parity tests for issue #3724: fusing decrementing counters (`x -= c`, `x = x - c`)
# and `==`/`!=` exits (plus reversed comparisons) into `COUNT_CMP_JUMP*` across
# module scope and function scope.

namespace = globals()


# ── 1. Module-scope top-break `== 0`, `> 0`, `!= 0`, reversed cmp, non-aug sub ──
m_n = 100
m_acc = 0
while True:
    if m_n == 0:
        break
    m_acc += m_n
    m_n -= 1
print("mod_while_true_eq", m_n, m_acc, namespace["m_n"], namespace["m_acc"])

# Zero-trip module-scope top-break
m_zero = 0
m_zero_acc = 7
while True:
    if m_zero == 0:
        break
    m_zero_acc += m_zero
    m_zero -= 1
print("mod_zero_trip", m_zero, m_zero_acc, namespace["m_zero"], namespace["m_zero_acc"])

# Module-scope `while n > 0` and `while n != 0`
m_gt = 25
m_gt_acc = 0
while m_gt > 0:
    m_gt_acc += m_gt
    m_gt -= 1
print("mod_gt", m_gt, m_gt_acc, namespace["m_gt"], namespace["m_gt_acc"])

m_ne = 20
m_ne_acc = 0
while m_ne != 0:
    m_ne_acc += m_ne
    m_ne -= 2
print("mod_ne_step2", m_ne, m_ne_acc, namespace["m_ne"], namespace["m_ne_acc"])


# ── 2. Function-scope countdown, `==`/`!=`, reversed operands, negative steps ───
def countdown_while_true_eq(n):
    acc = 0
    while True:
        if n == 0:
            break
        acc += n
        n -= 1
    return n, acc


def countdown_gt_zero(n):
    acc = 0
    while n > 0:
        acc += n
        n -= 1
    return n, acc


def countdown_ne_zero(n):
    acc = 0
    while n != 0:
        acc += n
        n -= 1
    return n, acc


def countdown_gt_reg(n, limit):
    acc = 0
    while n > limit:
        acc += n
        n -= 1
    return n, acc


def countdown_reversed_reg(n, limit):
    acc = 0
    while limit < n:
        acc += n
        n -= 1
    return n, acc


def countdown_reversed_ne(n, limit):
    acc = 0
    while limit != n:
        acc += n
        n -= 1
    return n, acc


def countdown_nonaug_sub(n):
    acc = 0
    while n > 0:
        acc += n
        n = n - 1
    return n, acc


def countup_sub_negative_step(start, stop):
    acc = 0
    i = start
    while i < stop:
        acc += i
        i -= -1
    return i, acc


def countup_sub_negative_step_ne(start, stop):
    acc = 0
    i = start
    while i != stop:
        acc += i
        i -= -3
    return i, acc


def len_header_variants(xs):
    i = 0
    a = 0
    while i != len(xs):
        a += xs[i]
        i += 1
    j = 0
    b = 0
    while len(xs) > j:
        b += xs[j]
        j += 1
    return i, a, j, b


print("fn_while_true_eq", [countdown_while_true_eq(x) for x in (0, 1, 10, 100)])
print("fn_gt_zero", [countdown_gt_zero(x) for x in (-5, 0, 1, 10)])
print("fn_ne_zero", [countdown_ne_zero(x) for x in (0, 1, 10)])
print("fn_gt_reg", countdown_gt_reg(10, 3), countdown_gt_reg(3, 3), countdown_gt_reg(-2, -7))
print(
    "fn_rev_reg",
    countdown_reversed_reg(10, 3),
    countdown_reversed_reg(3, 3),
    countdown_reversed_reg(-2, -7),
)
print("fn_rev_ne", countdown_reversed_ne(5, -2), countdown_reversed_ne(-2, -2))
print("fn_nonaug_sub", countdown_nonaug_sub(0), countdown_nonaug_sub(15))
print("fn_sub_neg_step", countup_sub_negative_step(-3, 5), countup_sub_negative_step(5, 5))
print("fn_sub_neg_step_ne", countup_sub_negative_step_ne(-6, 6))
print("fn_len_variants", len_header_variants([]), len_header_variants([3, 1, 4, 1, 5]))


# ── 3. i16 immediate boundaries (`Sub(-32768)` reject, `Sub(32767)`, `Sub(32768)`) ──
def sub_i16_boundaries():
    # `n -= -32768` (`Sub(i16::MIN)`) must not overflow i16 negation.
    n = -65536
    hits = 0
    while n < 100000:
        hits += 1
        n -= -32768
    a = (hits, n)

    # `n -= 32767` (`imm = -32767`, fits i16).
    n = 100000
    hits = 0
    while n > 0:
        hits += 1
        n -= 32767
    b = (hits, n)

    # `n = n - 32768` (`imm = -32768 == i16::MIN`, fits i16).
    n = 100000
    hits = 0
    while n > 0:
        hits += 1
        n = n - 32768
    c = (hits, n)

    # `n = n - (-32768)` (`+32768`, overflows i16, must stay unfused and exact).
    n = -65536
    hits = 0
    while n < 100000:
        hits += 1
        n = n - (-32768)
    d = (hits, n)

    # `n -= 0` with immediate break on first iteration (`==` / `!=`).
    n = 5
    hits = 0
    while True:
        hits += 1
        if hits == 3:
            break
        n -= 0
    e = (hits, n)
    return a, b, c, d, e


print("i16_bounds", sub_i16_boundaries())


# ── 4. Tier transitions across +-2**47 (i48 <-> PyInt64) and +-2**63 (i64 <-> BigInt) ──
def tier_boundaries():
    # Downward across +2**47 (PyInt64 -> i48) with `==` exit.
    n = (1 << 47) + 4
    stop = (1 << 47) - 4
    steps = 0
    while True:
        if n == stop:
            break
        steps += 1
        n -= 1
    down_pos47 = (steps, n - (1 << 47))

    # Downward across -2**47 (i48 -> PyInt64) with `!=` exit.
    n = -(1 << 47) + 4
    stop = -(1 << 47) - 4
    steps = 0
    while n != stop:
        steps += 1
        n -= 1
    down_neg47 = (steps, n + (1 << 47))

    # Downward across -2**47 with an aliased snapshot saved mid-loop.
    n = -(1 << 47) - 1
    stop = -(1 << 47) - 6
    saved = []
    while n > stop:
        saved.append(n + (1 << 47))
        n -= 1
    aliased_neg47 = (saved, n + (1 << 47))

    # Downward across -(1 << 63) (`i64::MIN` -> `BigInt`) with `n -= 1` and `!=`.
    n = -(1 << 63) + 3
    stop = -(1 << 63) - 3
    steps = 0
    while n != stop:
        steps += 1
        n -= 1
    cross_i64_min_ne = (steps, n + (1 << 63), type(n).__name__)

    # Crossing `i64::MIN` from an i64 start while stop is also i64:
    # `n` starts at `-(1 << 63) + 2`, decrements by 5 past `i64::MIN` into BigInt,
    # then compares `n > stop` (false -> exits cleanly).
    n = -(1 << 63) + 2
    stop = -(1 << 63)
    steps = 0
    while n > stop:
        steps += 1
        n -= 5
    cross_i64_min_gt = (steps, n + (1 << 63), type(n).__name__)

    # Crossing `i64::MAX` via `n -= -5` (`imm = +5`) into BigInt with `==` exit.
    n = (1 << 63) - 3
    stop = (1 << 63) - 1
    steps = 0
    while n < stop:
        steps += 1
        n -= -5
    cross_i64_max_sub_neg = (steps, n - (1 << 63), type(n).__name__)

    # Reversed comparison crossing -2**47.
    n = -(1 << 47) + 3
    stop = -(1 << 47) - 3
    steps = 0
    while stop < n:
        steps += 1
        n -= 1
    rev_neg47 = (steps, n + (1 << 47))

    return (
        down_pos47,
        down_neg47,
        aliased_neg47,
        cross_i64_min_ne,
        cross_i64_min_gt,
        cross_i64_max_sub_neg,
        rev_neg47,
    )


print("tier_bounds", tier_boundaries())


# ── 5. Non-int deopt / fallback (float, bool, int subclass, custom dunder object) ──
class TrackedInt(int):
    sub_calls = 0
    eq_calls = 0

    def __sub__(self, other):
        TrackedInt.sub_calls += 1
        return TrackedInt(int.__sub__(self, other))

    def __eq__(self, other):
        TrackedInt.eq_calls += 1
        return int.__eq__(self, other)


class CustomCountdown:
    def __init__(self, v):
        self.v = v
        self.isub_calls = 0

    def __isub__(self, other):
        self.isub_calls += 1
        self.v -= other
        return self

    def __eq__(self, other):
        return self.v == other

    def __radd__(self, other):
        return other + self.v


# Float counter (must fail JumpIfNotInt and run unversioned loop)
print("deopt_float", countdown_while_true_eq(4.0), countdown_gt_zero(3.5))

# Bool counter (True is not exact int, must deopt)
print("deopt_bool", countdown_while_true_eq(True), countdown_ne_zero(False))

# Int subclass (must invoke overridden __sub__ and __eq__)
TrackedInt.sub_calls = 0
TrackedInt.eq_calls = 0
ti_res = countdown_while_true_eq(TrackedInt(4))
print("deopt_subclass", ti_res, type(ti_res[0]).__name__, TrackedInt.sub_calls, TrackedInt.eq_calls)

# Custom object with __isub__ and __eq__
cc = CustomCountdown(4)
cc_res = countdown_while_true_eq(cc)
print("deopt_custom", cc_res[0] is cc, cc.v, cc_res[1], cc.isub_calls)

# Non-int stop value in register-stop countdown
print("deopt_float_stop", countdown_gt_reg(5, 1.5), countdown_reversed_reg(5, 1.5))

# Module-scope non-int deopt (float counter)
m_deopt = 4.0
m_deopt_acc = 0.0
while True:
    if m_deopt == 0:
        break
    m_deopt_acc += m_deopt
    m_deopt -= 1
print("mod_deopt_float", m_deopt, m_deopt_acc, namespace["m_deopt"], namespace["m_deopt_acc"])
