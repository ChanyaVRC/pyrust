# Int-keyed dicts and sets under the block-local bucket hash (#3721).
#
# pyrust places runs of consecutive integer keys in neighbouring hash buckets
# (keys sharing `x >> B` share one bucket block).  That must stay invisible:
# equal numeric keys of every representation still share one slot (the slot
# keeps the first-inserted key, a dict keeps the last value), dict order is
# insertion order, and adversarial patterns -- strides of `1 << k`, negative
# runs, `i64` boundaries and block-boundary neighbours -- keep exact
# membership, deletion and re-insertion semantics.
#
# Sets iterate in hash order in CPython but insertion order in pyrust, so set
# contents are printed sorted.


def show(label, value):
    print(f"{label}: {value!r}")


print("== equal numeric keys share one slot ==")
for n in (0, 1, 31, 32, 33, -1, -32, -33, 2**31, 2**47, 2**53, -(2**53)):
    d = {n: "int", float(n): "float", complex(n, 0): "complex"}
    if n in (0, 1):
        d[bool(n)] = "bool"
    show(n, list(d.items()))
    s = {float(n), n, complex(n, -0.0)}
    show(f"set {n}", [type(x).__name__ for x in s])

for n in (2**63 - 1, -(2**63), -(2**63) + 1, 2**63, -(2**63) - 1, 10**20):
    d = {n: "int"}
    f = float(n)
    d[f] = "float"
    show(n, [(type(k).__name__, v) for k, v in d.items()])
    show(f"{n} in {{float}}", n in {f})

print("== block boundaries ==")
d = {}
for i in range(-70, 70):
    d[i] = i * i
for i in range(-70, 70, 3):
    d[float(i)] = -i
show("len", len(d))
show("types", sorted({type(k).__name__ for k in d}))
show("head", list(d.items())[:6])
show("lookups", [d[i] for i in (-64, -33, -32, -31, -1, 0, 1, 31, 32, 33, 63, 64)])
show("missing", [i in d for i in (-71, 70, 0.5, 31.5, 2**40)])

print("== strided keys ==")
for k in (0, 1, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 40, 48, 55, 62):
    count = min(400, 2 ** (63 - k) - 1)
    keys = [i << k for i in range(count)] + [-(i << k) - 1 for i in range(count)]
    d = {key: idx for idx, key in enumerate(keys)}
    s = set(keys)
    hits = sum(1 for key in keys if key in s and d[key] >= 0)
    absent = [key ^ (1 << 62) for key in keys[:50]] + [key + (1 << k) // 2 for key in keys[1:50] if k]
    misses = sum(1 for key in absent if key in s or key in d)
    for key in keys[::7]:
        del d[key]
        s.discard(key)
    for key in keys[::14]:
        d[key] = -1
        s.add(key)
    show(
        f"k={k}",
        (len(keys), len(d), len(s), hits, misses, sum(d.values()), list(d)[-3:], sorted(s)[:3]),
    )

print("== sequential build, delete, reinsert ==")
s = set(range(5000))
d = dict.fromkeys(range(5000), 0)
for i in range(0, 5000, 2):
    s.remove(i)
    del d[i]
show("after delete", (len(s), len(d), min(s), max(s), list(d)[:4]))
for i in range(4998, -1, -2):
    s.add(i)
    d[i] = 1
show("after reinsert", (len(s), len(d), sorted(s) == list(range(5000)), list(d)[:4], list(d)[-4:]))
show("dict comp", list({i: i * 2 for i in range(-40, 40, 7)}.items()))
show("set of negatives", sorted(set(range(-100, 0, 9))))

print("== counters and fromkeys ==")
counts = {}
for i in range(3000):
    key = (i * 37) % 257 - 128
    counts[key] = counts.get(key, 0) + 1
show("counts", (len(counts), sum(counts.values()), list(counts.items())[:5]))
f = dict.fromkeys([3, 3.0, True, 1, 1 + 0j, 2**40, float(2**40)], "v")
show("fromkeys", list(f.items()))

print("== frozenset and tuple keys ==")
fs_a = frozenset(range(64))
fs_b = frozenset(range(63, -1, -1))
show("frozenset eq/hash", (fs_a == fs_b, hash(fs_a) == hash(fs_b)))
by_fs = {fs_a: "a"}
by_fs[fs_b] = "b"
by_fs[frozenset(float(i) for i in range(64))] = "c"
show("frozenset keys", (len(by_fs), by_fs[fs_a]))
grid = {(x, y): x * 100 + y for x in range(-5, 30) for y in range(-5, 30)}
show("grid", (len(grid), grid[(0, 0)], grid[(29, -5)], grid[(-5, 29)], (30, 0) in grid))
show("grid float probe", (grid[(1.0, 2.0)], (1.5, 2) in grid, grid[(True, 0)]))
show("grid order", list(grid)[:3] + list(grid)[-2:])
