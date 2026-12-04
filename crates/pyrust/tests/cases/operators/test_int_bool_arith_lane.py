# Issue #3823: int/bool mixed arithmetic lane in BinOp / BinOpInPlace.
# `bool` is an `int` subclass without arithmetic overrides, so `int op bool`
# and `bool op int` give an exact `int` for + - * // %; `bool op bool` for
# those ops is an `int` too, while & | ^ on two bools stay `bool`.  Every
# shape runs hot (well past the inline-cache warm-up) and at the first call.

BIG = 1 << 70
I48 = 1 << 47
I63 = 1 << 63


def show(label, value):
    print(f"{label}: {type(value).__name__}:{value!r}")


def trap(label, fn):
    try:
        show(label, fn())
    except Exception as e:
        print(f"{label}: {type(e).__name__}: {e}")


# --- x += cond accumulation (BinOpInPlace) ---------------------------------
def count_members(keys, s):
    x = 0
    for k in keys:
        x += k in s
    return x


show("count_members", count_members(range(2000), set(range(0, 2000, 3))))


def inplace_all_ops(a, b):
    r = []
    x = a
    x += b
    r.append(x)
    x = a
    x -= b
    r.append(x)
    x = a
    x *= b
    r.append(x)
    x = a
    x //= b
    r.append(x)
    x = a
    x %= b
    r.append(x)
    return r


for _ in range(300):
    out = inplace_all_ops(7, True)
show("inplace int,True", out)
show("inplace types", [type(v).__name__ for v in out])
show("inplace True,7", inplace_all_ops(True, 7))
show("inplace -7,True", inplace_all_ops(-7, True))
show("inplace True,-7", inplace_all_ops(True, -7))
show("inplace False,5", inplace_all_ops(False, 5))
trap("inplace int,False", lambda: inplace_all_ops(7, False))
trap("inplace False,False", lambda: inplace_all_ops(False, False))


# --- plain BinOp (a OP b with two locals) ----------------------------------
def plain(a, b):
    return [a + b, a - b, a * b, a // b, a % b]


for _ in range(300):
    out = plain(9, True)
show("plain 9,True", out)
show("plain types", [type(v).__name__ for v in out])
show("plain True,9", plain(True, 9))
show("plain -9,True", plain(-9, True))
show("plain True,-9", plain(True, -9))
show("plain 0,True", plain(0, True))
show("plain False,3", plain(False, 3))
trap("plain 9,False", lambda: plain(9, False))
trap("plain -9,False", lambda: plain(-9, False))


def plain_add(a, b):
    return a + b


def plain_sub(a, b):
    return a - b


def plain_mul(a, b):
    return a * b


def plain_floordiv(a, b):
    return a // b


def plain_mod(a, b):
    return a % b


# one op per function, so each site is warm for a single operand shape
for fn in (plain_add, plain_sub, plain_mul, plain_floordiv, plain_mod):
    for _ in range(300):
        r = fn(5, True)
    show(fn.__name__ + " 5,True", r)
    for _ in range(300):
        r = fn(True, 5)
    show(fn.__name__ + " True,5", r)
    for _ in range(300):
        r = fn(-7, True)
    show(fn.__name__ + " -7,True", r)
    for _ in range(300):
        r = fn(True, -7)
    show(fn.__name__ + " True,-7", r)


# --- bool op bool ------------------------------------------------------------
def bool_pair(a, b):
    return [a + b, a - b, a * b, a // b, a % b]


for _ in range(300):
    out = bool_pair(True, True)
show("True,True arith", out)
show("True,True arith types", [type(v).__name__ for v in out])
show("False,True arith", bool_pair(False, True))
trap("True,False arith", lambda: bool_pair(True, False))


def bitwise(a, b):
    return [a & b, a | b, a ^ b]


for _ in range(300):
    out = bitwise(True, True)
show("True,True bitwise", out)
show("True,False bitwise", bitwise(True, False))
show("False,False bitwise", bitwise(False, False))
show("int,True bitwise", bitwise(2, True))
show("True,int bitwise", bitwise(True, 2))
show("3,True bitwise", bitwise(3, True))
show("bitwise inplace", [True, 2][0] | 2)


# --- i48 boundary and i64 / BigInt promotion --------------------------------
def edge(a, b):
    return [a + b, a - b, a * b, a // b, a % b]


for _ in range(300):
    out = edge(I48 - 1, True)
show("I48-1,True", out)
show("I48,True", edge(I48, True))
show("-I48,True", edge(-I48, True))
show("True,I48", edge(True, I48))
show("True,-I48", edge(True, -I48))
show("I63-1,True", edge(I63 - 1, True))
show("-I63,True", edge(-I63, True))
show("I63,True", edge(I63, True))
show("True,I63", edge(True, I63))
show("BIG,True", edge(BIG, True))
show("True,BIG", edge(True, BIG))
show("-BIG,True", edge(-BIG, True))

acc = 0
for k in (True, False, True, True):
    acc += k
show("acc", acc)

acc = (1 << 63) - 2
for k in (True, True, True):
    acc += k
show("acc promote", acc)

acc = -(1 << 63) + 1
for k in (True, True, True):
    acc -= k
show("acc promote neg", acc)

acc = 1 << 40
for k in (True, True, True):
    acc *= (k + 7)
show("acc mul", acc)


# --- result is a fresh exact int (not a bool) ---------------------------------
def ident(a, b):
    return a * b


for _ in range(300):
    r = ident(1, True)
show("1*True", r)
show("1*True is True", r is True)
show("True*1 is True", ident(True, 1) is True)
show("0+False is False", (lambda a, b: a + b)(0, False) is False)


# --- mixed shapes at one site (cache must not poison other shapes) ---------
def poly(a, b):
    return a + b


for a, b in [(1, 2), (1.5, 2), (True, 2), (2, True), ("a", "b"), (True, True),
             (1.5, True), (True, 1.5), ([1], [2]), (1, 2.5), (2, False)]:
    show(f"poly {a!r},{b!r}", poly(a, b))
for _ in range(300):
    poly(3, True)
for a, b in [(1.5, 2), ("a", "b"), (3, 4), (False, True), (3, False), (2 ** 70, True)]:
    show(f"poly2 {a!r},{b!r}", poly(a, b))


# --- user classes keep their operator protocol -------------------------------
class Num:
    def __init__(self, v):
        self.v = v

    def __add__(self, other):
        return ("add", self.v, other)

    def __radd__(self, other):
        return ("radd", self.v, other)


for _ in range(300):
    r = Num(1) + True
show("Num+True", r)
show("True+Num", True + Num(2))
show("5+Num", 5 + Num(3))


# --- subclass of int still goes through its own overrides ---------------------
class Odd(int):
    def __add__(self, other):
        return "odd-add"

    def __radd__(self, other):
        return "odd-radd"


show("Odd+True", Odd(3) + True)
show("int+Odd(bool operand)", 3 + Odd(1))

# --- error messages -----------------------------------------------------------
trap("int//False", lambda: 3 // False)
trap("int%False", lambda: 3 % False)
trap("True//0", lambda: (lambda a, b: a // b)(True, 0))
trap("True%0", lambda: (lambda a, b: a % b)(True, 0))
trap("True/False", lambda: (lambda a, b: a / b)(True, False))
