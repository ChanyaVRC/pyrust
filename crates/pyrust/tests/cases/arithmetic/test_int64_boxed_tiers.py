# Ints are stored in three tiers (#3681): inline i48 for [-2**47, 2**47),
# a compact boxed i64 beyond that, and an arbitrary-precision BigInt outside
# i64.  Every tier must be indistinguishable from Python: arithmetic that
# crosses a boundary, comparisons, hashing, dict/set keys, alias identity,
# int methods, formatting and serialisation.  Values come from a list at
# runtime so the optimizer cannot constant-fold them.
import json
import marshal
import pickle

I48 = 1 << 47
I64 = 1 << 63

edges = [
    I48 - 1, I48, I48 + 1, -I48, -I48 - 1,
    (1 << 50) + 3, -(1 << 50) - 3, 1_700_000_000_000_000_000,
    I64 - 1, -I64, I64, -I64 - 1, (1 << 70) + 5,
]

# Arithmetic crossing each tier boundary, in both directions.
for a in edges:
    for b in [0, 1, -1, 2, 3, 1 << 20, I48, -I48, I64 - 1]:
        row = [a + b, a - b, b - a, a * b, a & b, a | b, a ^ b, -a, abs(a), ~a]
        if b:
            row += [a // b, a % b, divmod(a, b)]
        if 0 <= b < 80:
            row += [a << b, a >> b]
        print(a, b, row)

# Accumulators that walk across the i48 and i64 edges.
s = I48 - 5
seen = []
for i in range(10):
    s += 1
    seen.append(s)
print(seen, s > I48, s == I48 + 5)
t = I64 - 5
for i in range(10):
    t += 1
print(t, type(t).__name__, t - 10 == I64 - 5)
u = -I64 + 3
for i in range(6):
    u -= 1
print(u, u + 6 == -I64 + 3)
v = 1 << 40
for i in range(30):
    v *= 3
print(v, v.bit_length())
w = (1 << 70) + 5
w -= (1 << 70)
print(w, w + (1 << 60), type(w + (1 << 60)).__name__)

# Comparisons across tiers and with floats/bools.
for a in edges:
    print(a < I48, a <= I48, a == I48, a != I48, a > -I64, a == float(a), a < 1e300, a == True)

# Hashing and container keys unify across tiers.
for a in edges:
    print(hash(a), hash(a) == hash(a + 0), hash(a) == hash(float(a)) if abs(a) < (1 << 53) else None)
d = {}
for a in edges:
    d[a] = str(a)
for a in edges:
    assert d[(a + 1) - 1] == str(a)
print(len(d), sorted(d)[:3])
st = set(edges) | {e + 0 for e in edges}
print(len(st), (1 << 50) + 3 in st, I48 in st, I48 + 2 in st)

# Alias identity: an alias is the same object.
big = edges[5]
alias = big
print(alias is big, id(alias) == id(big))

# int methods.
for a in edges:
    print(
        a.bit_length(),
        a.bit_count(),
        a.to_bytes(16, "big", signed=True).hex(),
        int.from_bytes(a.to_bytes(16, "little", signed=True), "little", signed=True) == a,
        a.as_integer_ratio(),
        a.is_integer(),
        a.__index__() == a,
        isinstance(a, int),
        type(a) is int,
    )

# Formatting.
for a in edges:
    print(str(a), repr(a), hex(a), oct(a), bin(a)[:12], f"{a:,}", f"{a:>30d}", "%d" % a, float(a))

# Serialisation round-trips.
for a in edges:
    assert json.loads(json.dumps(a)) == a
    assert pickle.loads(pickle.dumps(a)) == a
    assert marshal.loads(marshal.dumps(a)) == a
print(json.dumps(edges))
print(pickle.loads(pickle.dumps(edges)) == edges)

# Builtins consuming i64-range ints.
print(sum(edges[:8]), max(edges), min(edges), sorted(edges)[:4])
print(pow(edges[5], 2), pow(edges[5], 3, 1_000_000_007), divmod(edges[7], 1 << 50))
print(list(range(I48 - 2, I48 + 3)), len(range(0, I64 - 1, 1 << 60)))
print(round(edges[7], -5), int(str(edges[7])) == edges[7], int(float(1 << 52)))
print([1, 2, 3][I48 - I48 + 1], "ab" * ((1 << 50) - (1 << 50) + 2))
