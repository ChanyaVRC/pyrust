"""Parity: float and mixed int/float comparisons in fused CmpJumpIf* / CmpJumpIf*Const (#3800).

Exercises:
- Float-float comparisons (`<`, `<=`, `>`, `>=`, `==`, `!=`) in `if`, `while`, `assert`,
  and compound `and`/`or` branch contexts (reg-reg and reg-const).
- Mixed `int`/`float` comparisons in both orders, including boundary values around 2^53,
  2^63, `i64::MAX`, `i64::MIN`, and `BigInt` (> 2^64).
- IEEE-754 edge cases: `NaN`, `-0.0`, `+0.0`, `+inf`, `-inf`.
- `float` and `int` subclasses overriding rich comparison dunders (must fall back to slow path).
- Float insertion-sort loop pattern (`while j >= 0 and a[j] > key:`).
"""


def cmp_all_reg(a, b):
    res = []
    res.append(1 if a < b else 0)
    res.append(1 if a <= b else 0)
    res.append(1 if a > b else 0)
    res.append(1 if a >= b else 0)
    res.append(1 if a == b else 0)
    res.append(1 if a != b else 0)
    # Inverted branch polarity (`not (a <op> b)` emits CmpJumpIfTrue)
    res.append(1 if not (a < b) else 0)
    res.append(1 if not (a <= b) else 0)
    res.append(1 if not (a > b) else 0)
    res.append(1 if not (a >= b) else 0)
    res.append(1 if not (a == b) else 0)
    res.append(1 if not (a != b) else 0)
    return res


def cmp_const_float(x):
    res = []
    res.append(1 if x < 0.0 else 0)
    res.append(1 if x <= 0.0 else 0)
    res.append(1 if x > 0.0 else 0)
    res.append(1 if x >= 0.0 else 0)
    res.append(1 if x == 0.0 else 0)
    res.append(1 if x != 0.0 else 0)
    res.append(1 if not (x < 0.0) else 0)
    res.append(1 if not (x <= 0.0) else 0)
    res.append(1 if not (x > 0.0) else 0)
    res.append(1 if not (x >= 0.0) else 0)
    res.append(1 if not (x == 0.0) else 0)
    res.append(1 if not (x != 0.0) else 0)
    return res


def cmp_const_int(x):
    res = []
    res.append(1 if x < 0 else 0)
    res.append(1 if x <= 0 else 0)
    res.append(1 if x > 0 else 0)
    res.append(1 if x >= 0 else 0)
    res.append(1 if x == 0 else 0)
    res.append(1 if x != 0 else 0)
    return res


def cmp_const_2p53(x):
    # 9007199254740992.0 == float(1 << 53)
    res = []
    res.append(1 if x < 9007199254740992.0 else 0)
    res.append(1 if x <= 9007199254740992.0 else 0)
    res.append(1 if x > 9007199254740992.0 else 0)
    res.append(1 if x >= 9007199254740992.0 else 0)
    res.append(1 if x == 9007199254740992.0 else 0)
    res.append(1 if x != 9007199254740992.0 else 0)
    return res


# 1. Float-float basic, -0.0, NaN, +-inf
nan = float("nan")
pinf = float("inf")
ninf = float("-inf")
nzero = -0.0
pzero = 0.0

for label, a, b in [
    ("1.5_vs_2.5", 1.5, 2.5),
    ("2.5_vs_1.5", 2.5, 1.5),
    ("2.5_vs_2.5", 2.5, 2.5),
    ("nzero_vs_pzero", nzero, pzero),
    ("pzero_vs_nzero", pzero, nzero),
    ("nan_vs_nan", nan, nan),
    ("nan_vs_1.0", nan, 1.0),
    ("1.0_vs_nan", 1.0, nan),
    ("nan_vs_pinf", nan, pinf),
    ("ninf_vs_pinf", ninf, pinf),
    ("pinf_vs_pinf", pinf, pinf),
    ("ninf_vs_ninf", ninf, ninf),
    ("pinf_vs_1e308", pinf, 1e308),
    ("ninf_vs_-1e308", ninf, -1e308),
]:
    print("ff", label, cmp_all_reg(a, b))

# 2. Const float & const int comparisons
for label, v in [
    ("pzero", 0.0),
    ("nzero", -0.0),
    ("pos", 0.25),
    ("neg", -0.25),
    ("nan", nan),
    ("pinf", pinf),
    ("ninf", ninf),
    ("int_0", 0),
    ("int_1", 1),
    ("int_neg1", -1),
    ("big_pos", 1 << 100),
    ("big_neg", -(1 << 100)),
]:
    print("cf", label, cmp_const_float(v))
    print("ci", label, cmp_const_int(v))

# 3. Mixed int/float precision boundaries (2^53, 2^63, i64::MAX, i64::MIN, BigInt)
i53 = 1 << 53
f53 = float(i53)
i63_max = (1 << 63) - 1
i63_min = -(1 << 63)
f63 = float(1 << 63)
f63_prev = float((1 << 63) - 1024)
huge_pos = 1 << 120
huge_neg = -(1 << 120)

for label, a, b in [
    ("i53_vs_f53", i53, f53),
    ("i53+1_vs_f53", i53 + 1, f53),
    ("f53_vs_i53+1", f53, i53 + 1),
    ("i53-1_vs_f53", i53 - 1, f53),
    ("-i53-1_vs_-f53", -i53 - 1, -f53),
    ("-f53_vs_-i53-1", -f53, -i53 - 1),
    ("i63max_vs_f63", i63_max, f63),
    ("f63_vs_i63max", f63, i63_max),
    ("i63max_vs_f63prev", i63_max, f63_prev),
    ("i63min_vs_-f63", i63_min, -f63),
    ("i63min_vs_ninf", i63_min, ninf),
    ("i63max_vs_pinf", i63_max, pinf),
    ("i53+1_vs_nan", i53 + 1, nan),
    ("nan_vs_i53+1", nan, i53 + 1),
    ("0_vs_nzero", 0, nzero),
    ("0_vs_-0.5", 0, -0.5),
    ("0_vs_0.5", 0, 0.5),
    ("-1_vs_-0.5", -1, -0.5),
    ("-1_vs_-1.5", -1, -1.5),
    ("huge_vs_pinf", huge_pos, pinf),
    ("huge_vs_ninf", huge_pos, ninf),
    ("huge_vs_nan", huge_pos, nan),
    ("neg_huge_vs_ninf", huge_neg, ninf),
    ("bool_T_vs_1.0", True, 1.0),
    ("1.0_vs_bool_T", 1.0, True),
    ("bool_F_vs_nzero", False, nzero),
]:
    print("mix", label, cmp_all_reg(a, b))

for label, v in [
    ("i53-1", i53 - 1),
    ("i53", i53),
    ("i53+1", i53 + 1),
    ("i53+2", i53 + 2),
    ("huge", huge_pos),
    ("nan", nan),
]:
    print("c53", label, cmp_const_2p53(v))


# 4. While loops with float reg-reg, float reg-const, mixed int/float, and insertion sort
def countdown_const(x):
    steps = 0
    while x > 0.0:
        x -= 0.25
        steps += 1
    return steps, x


def countup_reg(limit):
    x = 0.0
    steps = 0
    while x < limit:
        x += 0.5
        steps += 1
    return steps, x


def countup_mixed_int_limit(n):
    x = 0.0
    steps = 0
    while x < n:
        x += 0.5
        steps += 1
    return steps, x


def countup_mixed_float_limit(limit):
    i = 0
    while i < limit:
        i += 1
    return i


def while_nan_never_enters(x):
    entered = 0
    while x < 1.0:
        entered += 1
        break
    while x > 1.0:
        entered += 10
        break
    while x == x:
        entered += 100
        break
    not_eq = 0
    while x != x:
        not_eq += 1
        break
    return entered, not_eq


def insertion_sort_float(arr):
    a = list(arr)
    for i in range(1, len(a)):
        key = a[i]
        j = i - 1
        while j >= 0 and a[j] > key:
            a[j + 1] = a[j]
            j -= 1
        a[j + 1] = key
    return a


print("countdown_const", countdown_const(2.0), countdown_const(-0.0), countdown_const(nan))
print("countup_reg", countup_reg(3.5), countup_reg(0.0), countup_reg(nan))
print("countup_mixed_int", countup_mixed_int_limit(3))
print("countup_mixed_float", countup_mixed_float_limit(3.5), countup_mixed_float_limit(3.0))
print("while_nan", while_nan_never_enters(nan))
print("isort", insertion_sort_float([3.5, -0.0, 1.25, 0.0, -2.5, 1.25, 4.0, -10.5]))

# 5. Assert (CmpJumpIfTrue / CmpJumpIfTrueConst)
def test_asserts(a, b):
    assert a < b
    assert a <= b
    assert b > a
    assert b >= a
    assert a != b
    assert a == a
    assert a > 0.0
    assert a != 0.0
    assert nan != nan
    assert nan != a
    assert not (nan == nan)
    assert not (nan < a)
    return "asserts-ok"


print(test_asserts(1.5, 2.5))

# 6. Float and int subclasses MUST fall back to slow path and invoke overrides
log = []


class LoudFloat(float):
    def __lt__(self, other):
        log.append(("fl_lt", float(self), float(other)))
        return False

    def __le__(self, other):
        log.append(("fl_le", float(self), float(other)))
        return False

    def __gt__(self, other):
        log.append(("fl_gt", float(self), float(other)))
        return True

    def __ge__(self, other):
        log.append(("fl_ge", float(self), float(other)))
        return True

    def __eq__(self, other):
        log.append(("fl_eq", float(self), float(other)))
        return True

    def __ne__(self, other):
        log.append(("fl_ne", float(self), float(other)))
        return False


class LoudInt(int):
    def __lt__(self, other):
        log.append(("in_lt", int(self), other))
        return False

    def __gt__(self, other):
        log.append(("in_gt", int(self), other))
        return True


def exercise_subclasses():
    lf = LoudFloat(1.0)
    li = LoudInt(1)
    r = []
    # Subclass on LHS (reg-reg and reg-const)
    r.append(1 if lf < 2.0 else 0)
    r.append(1 if lf <= 2.0 else 0)
    r.append(1 if lf > 2.0 else 0)
    r.append(1 if lf >= 2.0 else 0)
    r.append(1 if lf == 2.0 else 0)
    r.append(1 if lf != 2.0 else 0)
    two = 2.0
    r.append(1 if lf < two else 0)
    # Subclass on RHS (plain float on LHS must invoke reflected dunder on LoudFloat)
    r.append(1 if two < lf else 0)
    r.append(1 if two > lf else 0)
    r.append(1 if two == lf else 0)
    # int subclass on LHS vs float (reg-const and reg-reg)
    r.append(1 if li < 2.0 else 0)
    r.append(1 if li > two else 0)
    return r


print("sub_res", exercise_subclasses())
print("sub_log", log)
