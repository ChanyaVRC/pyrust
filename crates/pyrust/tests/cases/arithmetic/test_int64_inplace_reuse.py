# Verify in-place PyInt64 slot reuse (#3728) preserves CPython 3.12.3
# immutability across aliases, constant pools, closures, containers, globals,
# CountCmpJump loops, and i48 <-> PyInt64 <-> BigInt transitions.

I48 = 1 << 47
I64 = 1 << 63

# 1. Aliasing safety across all augmented and plain integer ops.
def test_aliasing():
    base = (1 << 50) + 7
    x = base + 0
    y = x
    x += 1
    assert y == base and x == base + 1

    y = x
    x -= 3
    assert y == base + 1 and x == base - 2

    y = x
    x *= 2
    assert y == base - 2 and x == (base - 2) * 2

    y = x
    x //= 3
    assert y == (base - 2) * 2 and x == ((base - 2) * 2) // 3

    y = x
    x %= (1 << 49)
    assert y != x

    x = (1 << 50) + 15
    y = x
    x &= (1 << 50) + 5
    assert y == (1 << 50) + 15 and x == (1 << 50) + 5

    y = x
    x |= 0xFF
    assert y == (1 << 50) + 5 and x == ((1 << 50) + 5) | 0xFF

    y = x
    x ^= 0xAA
    assert y == (((1 << 50) + 5) | 0xFF) and x == y ^ 0xAA

    x = (1 << 48) + 3
    y = x
    x <<= 2
    assert y == (1 << 48) + 3 and x == ((1 << 48) + 3) << 2

    y = x
    x >>= 1
    assert y == ((1 << 48) + 3) << 2 and x == ((1 << 48) + 3) << 1

    # Plain binop with dst == lhs and dst == rhs, plus self-add dst == lhs == rhs.
    x = (1 << 50) + 11
    y = x
    x = x + 1
    assert y == (1 << 50) + 11 and x == (1 << 50) + 12

    z = x
    x = 5 + x
    assert z == (1 << 50) + 12 and x == (1 << 50) + 17

    w = x
    x += x
    assert w == (1 << 50) + 17 and x == 2 * ((1 << 50) + 17)
    print("aliasing ok", x)


# 2. Constant-pool immutability across repeated calls.
def const_pool_step(k):
    x = 1125899906842624  # 2**50 literal in code.consts
    x += k
    return x


def test_const_pool():
    r1 = const_pool_step(1)
    r2 = const_pool_step(2)
    r3 = const_pool_step(0)
    assert r1 == (1 << 50) + 1
    assert r2 == (1 << 50) + 2
    assert r3 == (1 << 50)
    print("const_pool ok", r1, r2, r3)


# 3. Closures (nonlocal + captured snapshots).
def test_closures():
    acc = 1 << 50
    snaps = []

    def bump(n):
        nonlocal acc
        for i in range(n):
            acc += i
            snaps.append(acc)

    def read_acc():
        return acc

    before = read_acc()
    bump(5)
    after = read_acc()
    assert before == 1 << 50
    assert snaps == [(1 << 50) + 0, (1 << 50) + 1, (1 << 50) + 3, (1 << 50) + 6, (1 << 50) + 10]
    assert after == (1 << 50) + 10
    print("closures ok", after)


# 4. Containers (list, tuple, dict, set, instance attribute).
class Box:
    def __init__(self, v):
        self.v = v


def test_containers():
    x = (1 << 51) + 1
    lst = [x]
    tup = (x, x + 0)
    dct = {"k": x, x: "v"}
    st = {x}
    box = Box(x)

    for step in range(10):
        x += step + 1

    orig = (1 << 51) + 1
    assert lst[0] == orig
    assert tup == (orig, orig)
    assert dct["k"] == orig and dct[orig] == "v"
    assert orig in st and x not in st
    assert box.v == orig
    assert x == orig + 55
    print("containers ok", x, lst[0])


# 5. CountCmpJump / BinOpImm / BinOpConst loops crossing +-2**47 and +-2**63.
def test_loops_and_transitions():
    # Positive i48 -> PyInt64 -> i48
    i = I48 - 4
    seen = []
    while i < I48 + 4:
        seen.append(i)
        i += 1
    assert seen == [I48 - 4, I48 - 3, I48 - 2, I48 - 1, I48, I48 + 1, I48 + 2, I48 + 3]

    # Unique loop counter (no append alias) crossing +2**47 via CountCmpJump
    c = I48 - 10
    acc = I48 - 5
    while c < I48 + 10:
        acc += 1
        c += 1
    assert c == I48 + 10 and acc == I48 + 15

    # Shrink from PyInt64 back to inline i48 and verify small-int identity
    s = (1 << 50) + 5
    for _ in range(4):
        s += 1
    s -= (1 << 50) + 4
    assert s == 5 and s is 5

    # Negative i48 -> PyInt64 -> i48
    neg = -I48 + 3
    for _ in range(10):
        neg -= 1
    assert neg == -I48 - 7
    for _ in range(10):
        neg += 1
    assert neg == -I48 + 3

    # PyInt64 -> BigInt -> PyInt64 -> i48 (positive overflow)
    hi = I64 - 3
    for _ in range(6):
        hi += 1
    assert hi == I64 + 3
    for _ in range(6):
        hi -= 1
    assert hi == I64 - 3
    hi -= (I64 - 10)
    assert hi == 7 and hi is 7

    # PyInt64 -> BigInt -> PyInt64 (negative overflow)
    lo = -I64 + 2
    for _ in range(5):
        lo -= 1
    assert lo == -I64 - 3
    for _ in range(5):
        lo += 1
    assert lo == -I64 + 2

    # BinOpConst (> i16 immediate) in a loop
    big_step = 100_000
    k = I48 - 200_000
    for _ in range(10):
        k += big_step
    assert k == I48 + 800_000
    print("transitions ok", c, acc, hi, lo, k)


# 6. Module-level versioned loop accumulator crossing 2**47 + global aliasing.
G_ACC = (1 << 47) - 50
G_SAVED = G_ACC
g_i = 0
while g_i < 200:
    G_ACC += g_i
    g_i += 1
assert G_SAVED == (1 << 47) - 50
assert G_ACC == (1 << 47) - 50 + (200 * 199 // 2)
print("global loop ok", G_ACC, G_SAVED)


# 7. int subclass must still preserve subclass semantics.
class MyInt(int):
    def __iadd__(self, other):
        return MyInt(int(self) + other + 100)


def test_int_subclass():
    m = MyInt(1 << 50)
    alias = m
    m += 1
    assert isinstance(m, MyInt)
    assert int(m) == (1 << 50) + 101
    assert int(alias) == (1 << 50)
    print("subclass ok", int(m), int(alias))


test_aliasing()
test_const_pool()
test_closures()
test_containers()
test_loops_and_transitions()
test_int_subclass()
