# Parity fixture for ChanyaVRC/pyrust#4206 (PyRust v17 Wave 2 Unit D3):
# - Opaque::SmallBytes (2..=31 B) + BytesData view + PyKey::Bytes(Value)
# - PyKey::Str bit-eq & inline hash (<=5B inline vs >=6B heap)
# - PyDict in-place store & int-key fast path
# - POOL_SET + lazy GC tracking + bulk PySet::fill_primitive_prefix
import gc
import io
import pickle
import weakref

# 1. bytes across singleton (0, 1), SmallBytes (2..=31), and heap (>=32) lengths
LENGTHS = [0, 1, 2, 5, 16, 25, 31, 32, 33, 100]
samples = [bytes((i * 17 + j) & 0xFF for j in range(n)) for i, n in enumerate(LENGTHS)]

for n, b in zip(LENGTHS, samples):
    ba_copy = bytes(bytearray(b))
    mv = memoryview(b)
    assert len(b) == n
    assert b == ba_copy
    assert b == mv
    assert hash(b) == hash(ba_copy)
    assert hash(b) == hash(mv)
    # Dict & set lookup across SmallBytes, heap Bytes, and memoryview
    d = {b: n}
    assert d[ba_copy] == n
    assert d[mv] == n
    assert list(d.keys())[0] is b
    s = {b}
    assert ba_copy in s
    assert mv in s
    # Identity stability
    alias = b
    assert alias is b
    assert id(alias) == id(b)
    if n == 0:
        assert b is bytes()
    elif n == 1:
        assert b is bytes([b[0]])
    else:
        assert b is not ba_copy
        assert id(b) != id(ba_copy)
    # Slicing across tier boundaries
    assert b[:] == b
    assert b[::-1][::-1] == b
    if n >= 4:
        assert b[1:-1] == ba_copy[1:-1]
    # Pickle roundtrip across all protocols
    for proto in range(pickle.HIGHEST_PROTOCOL + 1):
        roundtrip = pickle.loads(pickle.dumps(b, protocol=proto))
        assert roundtrip == b
        assert type(roundtrip) is bytes

print("bytes_tiers_ok:", len(samples))

# Hash parity across SmallBytes arithmetic / repeat
assert hash(b"ab") == hash(b"ab" * 1)
assert b"abc" == bytes(bytearray(b"abc"))
assert hash(b"a" * 31) == hash(b"a" * 30 + b"a")
assert hash(b"a" * 32) == hash(b"a" * 31 + b"a")

# 2. bio_readlines-style 10k-line list (25-byte SmallBytes lines)
buf = b"".join(f"line {i:04d} some text here\n".encode("ascii") for i in range(10000))
lines = io.BytesIO(buf).readlines()
print(
    "bio_readlines_10k:",
    len(lines),
    lines[0],
    lines[4999],
    lines[-1],
    sum(len(x) for x in lines),
)

# 3. PyKey::Str bit-eq & inline hash (<=5B inline vs >=6B heap) & PyDict in-place store
str_keys = [
    "",
    "a",
    "ab",
    "abc",
    "abcd",
    "alpha",
    "beta",
    "gamma",
    "delta",
    "abcdef",
    "long_heap_key_01",
    "long_heap_key_02",
    "\u00e9",
    "\u3042",
    "\U0001f389",
    "\u3042\u3044\u3046",
]
counts = {}
for round_idx in range(5):
    for idx, k in enumerate(str_keys):
        # Fresh copy for heap strings to force pointer-distinct lookup/update
        probe = (k + "!")[:-1] if len(k) >= 6 else k
        counts[probe] = counts.get(probe, 0) + 1
print("str_counts:", len(counts), min(counts.values()), max(counts.values()))

# Existing-key identity preserved on heap str update (in-place value overwrite)
_parts = ["heap_key_identity_", "1"]
k_orig = "".join(_parts)
k_dup = "".join(_parts)
assert k_orig == k_dup and k_orig is not k_dup
d_id = {}
d_id[k_orig] = 100
d_id[k_dup] = 200
assert d_id[k_dup] == 200
assert list(d_id.keys())[0] is k_orig
print("heap_str_key_identity: True")

# Cross-type numeric key identity preservation in dict_store_pure_key
d_num1 = {}
d_num1[True] = 1
d_num1[1] = 2
k_num1 = list(d_num1.keys())[0]
print("dict_bool_then_int:", k_num1, type(k_num1).__name__, d_num1[True], d_num1[1])

d_num2 = {}
d_num2[1] = 10
d_num2[True] = 20
k_num2 = list(d_num2.keys())[0]
print("dict_int_then_bool:", k_num2, type(k_num2).__name__, d_num2[1], d_num2[True])

# Int-key dict comprehension & updates
d_int = {i: i * 3 for i in range(200)}
for i in range(200):
    d_int[i] = d_int[i] + 1
print("dict_int_sum:", len(d_int), sum(d_int.values()))

# 4. POOL_SET + bulk set(list) / set(tuple) + mid-list mutation + lazy GC cycle collection
s_range = set(list(range(1000)))
s_tuple = set(tuple(range(100)))
print("set_from_list_tuple:", len(s_range), 0 in s_range, 999 in s_range, len(s_tuple))

# Exercise POOL_SET recycling across many ephemeral sets without leakage
ephemeral_ids = []
for i in range(64):
    tmp = set([i, i + 1, "alpha", "longer_str_key", None, True])
    assert len(tmp) == 5 or len(tmp) == 6
    tmp.add(i + 1000)
    assert (i + 1000) in tmp
s_live1 = set([1, 2, 3])
s_live2 = set([1, 2, 3])
assert s_live1 == s_live2 and s_live1 is not s_live2 and id(s_live1) != id(s_live2)
print("pool_set_live_distinct: True")

# Mid-list custom __hash__ mutating the source list during set(xs)
mut_log = []


class Mutator:
    def __init__(self, target, tag):
        self.target = target
        self.tag = tag

    def __hash__(self):
        mut_log.append(self.tag)
        self.target.append(999)
        return 777

    def __eq__(self, other):
        return isinstance(other, Mutator) and self.tag == other.tag


xs = [1, 2, "a", None]
m = Mutator(xs, "hit")
xs.append(m)
xs.append(3)
s_mut = set(xs)
print(
    "set_mid_list_mutation:",
    mut_log,
    len(s_mut),
    1 in s_mut,
    3 in s_mut,
    999 in s_mut,
    m in s_mut,
)

# Cross-representation numeric equality in set(list) & s.add
s_cross = set([True, 1, 1.0, 2, "beta"])
print("set_cross_num:", len(s_cross), type(next(x for x in s_cross if x == 1)).__name__)

# Lazy GC tracking: cycles through set of custom objects, tuple-of-object, and frozenset-of-object
class Node:
    def __init__(self, name):
        self.name = name
        self.ref = None


def make_direct_set_cycle():
    n = Node("direct")
    s = set()
    s.add(n)
    n.ref = s
    return weakref.ref(n)


def make_tuple_set_cycle():
    n = Node("tuple")
    s = {1, "a"}
    s.add((n,))
    n.ref = s
    return weakref.ref(n)


def make_frozenset_set_cycle():
    n = Node("frozenset")
    s = set([1, 2, 3])
    s.add(frozenset([n]))
    n.ref = s
    return weakref.ref(n)


def make_list_ctor_set_cycle():
    n = Node("ctor")
    s = set([1, "a", n])
    n.ref = s
    return weakref.ref(n)


w1 = make_direct_set_cycle()
w2 = make_tuple_set_cycle()
w3 = make_frozenset_set_cycle()
w4 = make_list_ctor_set_cycle()
gc.collect()
print(
    "set_gc_cycles_reclaimed:",
    w1() is None,
    w2() is None,
    w3() is None,
    w4() is None,
)
print("set_gc_is_tracked:", gc.is_tracked(set()), gc.is_tracked({1, 2}))
