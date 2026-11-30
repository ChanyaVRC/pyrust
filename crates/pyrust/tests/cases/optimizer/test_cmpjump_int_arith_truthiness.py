"""Fused `if a <op> b:` jumps on int bitwise/arithmetic ops (#3562).

The int-int fast path answers only `result != 0`; every other operand shape
(bool, big int, float, zero divisor, overflow, user dunders) must behave
exactly like the unfused `BinOp` + `JumpIfFalse` sequence.
"""

I64_MAX = 2**63 - 1
I64_MIN = -(2**63)


def t_and(a, b):
    if a & b:
        return 1
    return 0


def t_or(a, b):
    if a | b:
        return 1
    return 0


def t_xor(a, b):
    if a ^ b:
        return 1
    return 0


def t_add(a, b):
    if a + b:
        return 1
    return 0


def t_sub(a, b):
    if a - b:
        return 1
    return 0


def t_mul(a, b):
    if a * b:
        return 1
    return 0


def t_mod(a, b):
    if a % b:
        return 1
    return 0


def t_floordiv(a, b):
    if a // b:
        return 1
    return 0


def t_shl(a, b):
    if a << b:
        return 1
    return 0


def c_and(a):
    if a & 1:
        return 1
    return 0


def c_mod(a):
    if a % 2:
        return 1
    return 0


def c_mod_neg(a):
    if a % -3:
        return 1
    return 0


def c_sub(a):
    if a - 5:
        return 1
    return 0


def c_add(a):
    if a + 1:
        return 1
    return 0


def c_add_not(a):
    if not (a + 1):
        return 1
    return 0


def c_mod_zero(a):
    if a % 0:
        return 1
    return 0


def run(fn, *args):
    try:
        return fn(*args)
    except Exception as exc:
        return type(exc).__name__ + ": " + str(exc)


ints = [0, 1, -1, 2, -2, 3, -3, 5, -5, 7, 255, -255, I64_MAX, I64_MIN, I64_MAX - 1, I64_MIN + 1]
ops = [t_and, t_or, t_xor, t_add, t_sub, t_mul, t_mod, t_floordiv]
for fn in ops:
    results = []
    for a in ints:
        for b in ints:
            results.append(run(fn, a, b))
    print(fn.__name__, results)

for fn in (c_and, c_mod, c_mod_neg, c_sub, c_add, c_add_not, c_mod_zero):
    print(fn.__name__, [run(fn, a) for a in ints])

# Divisibility sign cases (Python floored modulo vs truncated remainder).
print([run(t_mod, a, b) for a, b in [(-1, 2), (-2, 2), (0, -2), (1, -2), (-4, -2), (-3, -2), (7, -7)]])

# Overflow at the i64 boundary: the true big-int result decides the branch.
print(run(t_add, I64_MAX, 1), run(t_add, I64_MIN, -1), run(t_add, I64_MAX, I64_MIN))
print(run(t_sub, I64_MIN, 1), run(t_sub, I64_MAX, -1), run(t_sub, I64_MIN, I64_MIN))
print(run(t_mul, I64_MAX, 2), run(t_mul, I64_MIN, -1), run(t_mul, I64_MIN, 0))
print(run(t_mod, I64_MIN, -1), run(t_mod, I64_MIN, 1), run(t_mod, I64_MAX, -1))
print(run(t_floordiv, I64_MIN, -1))

# Zero divisor keeps raising ZeroDivisionError.
print(run(t_mod, 5, 0), run(t_mod, 0, 0), run(c_mod_zero, 5))
print(run(t_floordiv, 5, 0))

# bool operands are ints for these ops, but must still answer like CPython.
print([run(t_and, a, b) for a in (True, False) for b in (True, False, 1, 0)])
print([run(t_or, a, b) for a in (True, False) for b in (True, False, 1, 0)])
print([run(t_xor, a, b) for a in (True, False) for b in (True, False, 1, 0)])
print([run(t_add, a, b) for a in (True, False) for b in (True, False, -1, 1)])
print([run(t_sub, a, b) for a in (True, False) for b in (True, False, 1, 0)])
print([run(t_mod, a, b) for a in (True, False) for b in (True, 2, -1)])
print(run(c_and, True), run(c_and, False), run(c_mod, True), run(c_sub, True))

# Big ints outside i64.
big = 2**70
print(run(t_and, big, 1), run(t_and, big, big), run(t_or, big, 0), run(t_xor, big, big))
print(run(t_add, big, -big), run(t_sub, big, big), run(t_sub, big, 1), run(t_mul, big, 0))
print(run(t_mod, big, 2), run(t_mod, big + 1, 2), run(t_mod, big, big), run(t_mod, 5, big))
print(run(c_and, big), run(c_and, big + 1), run(c_mod, big), run(c_mod, big + 1), run(c_add, -big))
print(run(c_add, -1), run(c_add_not, -1), run(c_add_not, 4))

# Floats.
print(run(t_and, 1.0, 1), run(t_or, 1, 2.0))
print(run(t_add, 0.5, -0.5), run(t_sub, 1.5, 1.5), run(t_sub, 2.5, 1.5), run(t_mul, 0.0, 3))
print(run(t_mod, 4.0, 2), run(t_mod, 5.5, 2), run(t_mod, 5, 0.0), run(t_mod, 5.0, 0.0))
print(run(c_mod, 3.0), run(c_mod, 4.0), run(c_sub, 5.0), run(c_sub, 5.5), run(c_and, 1.5))

# None / str / list operands.
print(run(t_and, None, 1), run(t_add, "a", "b"), run(t_add, "", ""), run(t_add, [], []))
print(run(t_mod, "%d", 0), run(t_mod, "x", ()), run(t_mul, "ab", 0), run(t_mul, [0], 2))
print(run(t_sub, {1, 2}, {1, 2}), run(t_sub, {1, 2}, {1}), run(t_and, {1, 2}, {2}), run(t_or, set(), set()))


# User classes: dunder results and __bool__ must run in order.
events = []


class V:
    def __init__(self, v):
        self.v = v

    def __bool__(self):
        events.append("bool")
        return self.v

    def __and__(self, o):
        events.append("and")
        return self

    __or__ = __xor__ = __add__ = __sub__ = __mul__ = __mod__ = __and__
    __rand__ = __ror__ = __rxor__ = __radd__ = __rsub__ = __rmul__ = __rmod__ = __and__


for fn in (t_and, t_or, t_xor, t_add, t_sub, t_mul, t_mod):
    for v in (True, False):
        del events[:]
        print(fn.__name__, v, run(fn, V(v), 3), run(fn, 3, V(v)), events)

del events[:]
print(run(c_and, V(True)), run(c_mod, V(False)), run(c_sub, V(True)), events)


class Raiser:
    def __and__(self, o):
        raise ValueError("and")

    def __mod__(self, o):
        raise ValueError("mod")


print(run(t_and, Raiser(), 1), run(t_mod, Raiser(), 2), run(c_and, Raiser()), run(c_mod, Raiser()))


class MyInt(int):
    def __and__(self, o):
        events.append("MyInt.and")
        return 0

    def __mod__(self, o):
        events.append("MyInt.mod")
        return 0


del events[:]
print(run(t_and, MyInt(3), 1), run(t_mod, MyInt(3), 2), run(c_and, MyInt(3)), run(c_mod, MyInt(3)), events)
print(run(t_and, 3, MyInt(1)), run(t_mod, 3, MyInt(2)), run(t_add, MyInt(1), 1))


# Loops: comprehension filters and while loops using the fused jump.
xs = list(range(-6, 7))
print([x for x in xs if x & 1])
print([x for x in xs if x % 2])
print([x for x in xs if x % 3 == 0 or x % -3])
print([x for x in xs if x - 2])
print([x for x in xs if not x ^ 3])
print([x for x in xs if x | 4 if x & 2])
n = 0
i = 0
while i < 50:
    i += 1
    if i % 7:
        n += 1
print(n)


# Float / mixed arithmetic truthiness: `bool(x)` is `x != 0.0`.
nan = float("nan")
inf = float("inf")
fl = [0.0, -0.0, 0.5, -0.5, 1.5, 2.0, nan, inf, -inf, 1e308, 5e-324]
mix = fl + [0, 1, -1, 2, 3]
for fn in (t_add, t_sub, t_mul, t_mod):
    out = []
    for a in mix:
        for b in mix:
            out.append(run(fn, a, b))
    print(fn.__name__, "float", out)
print([run(c_mod, a) for a in mix])
print([run(c_sub, a) for a in mix])
print([run(c_add, a) for a in mix])
print([run(c_and, a) for a in mix])
print(run(t_add, 2**70, 0.5), run(t_sub, 2**53 + 1, 2.0**53), run(t_mod, 2**70, 3.0))


# Ops that are deliberately not fused still behave identically.
def f_floordiv_c(a):
    if a // 2:
        return 1
    return 0


def f_div_c(a):
    if a / 2:
        return 1
    return 0


def f_shl_c(a):
    if a << 1:
        return 1
    return 0


def f_shr_c(a):
    if a >> 1:
        return 1
    return 0


def f_pow_c(a):
    if a**2:
        return 1
    return 0


for fn in (f_floordiv_c, f_div_c, f_shl_c, f_shr_c, f_pow_c, t_shl, t_floordiv):
    if fn in (t_shl, t_floordiv):
        print(fn.__name__, [run(fn, a, b) for a in (0, 1, -1, 3, 2**70, 0.5, True) for b in (0, 1, 2, 70, -1)])
    else:
        print(fn.__name__, [run(fn, a) for a in (0, 1, -1, 2, 3, 2**70, 0.0, 0.5, -0.0, True, False)])
