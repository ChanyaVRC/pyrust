# Exact dict/set fast paths for `d[k]`, `d[k] = v`, `k in d` and `k in s`
# (#3722).  The VM answers these from one native probe when the receiver is an
# exact dict/set and the key's hash/equality cannot run Python code.  Pin the
# fast results and every edge that must fall back: dynamic keys that compare
# equal across representations, KeyError identity, subclasses, unhashable
# keys, live-iterator mutation checks, and namespace dicts whose writes must
# reach cached global/builtin lookups.

import builtins
from collections import OrderedDict, defaultdict
from fractions import Fraction


def section(name):
    print("--", name)


# ── primitive keys in function scope (fused CmpJump / BinOp / Get / Set) ──
section("primitive keys")


def churn(d, s, keys):
    hits = 0
    misses = 0
    total = 0
    for k in keys:
        if k in d:
            hits += 1
            total += d[k]
        else:
            misses += 1
            d[k] = len(d)
        if k not in s:
            s.add(k)
        r1 = k in s
        r2 = k not in d
        d[k] = d[k] + 1
        total += r1 + r2
    return hits, misses, total


d = {}
s = set()
print(churn(d, s, [1, 2, 3, 1, 2, 4, 1]))
print(d, sorted(s))

str_keys = ["a", "bb", "a", "ccc", "bb", "a", ""]
d = {}
s = set()
print(churn(d, s, str_keys))
print(d, sorted(s))

mixed = [None, 1.5, b"x", (1, "t"), frozenset({1, 2}), 2**70, -0.0, 3j, ...]
d = {}
s = set()
print(churn(d, s, mixed + mixed))
print(len(d), len(s), d[None], d[1.5], d[b"x"], d[(1, "t")], d[frozenset({2, 1})])
print(d[2**70], d[0.0], d[3j], d[...])

# A dict and set that outgrow the small-table layouts.
d = {}
s = set()
print(churn(d, s, list(range(300)) + list(range(0, 300, 7))))
print(len(d), len(s), sum(d.values()))

# ── cross-type numeric equality keeps the first key object ──
section("numeric equality")
d = {1: "int"}
d[True] = "bool"
d[1.0] = "float"
print(d, type(list(d)[0]).__name__)
print(d[True], d[1.0], True in d, 1.0 in d, 1 + 0j in d)
d = {0.0: "zero"}
d[-0.0] = "negzero"
d[False] = "false"
print(d, repr(list(d)[0]))
s = {1, 2.0}
print(True in s, 2 in s, 1.0 in s, 3 in s, 2 + 0j in s)

# ── KeyError carries the exact original key ──
section("KeyError identity")


def missing(d, k):
    try:
        d[k]
    except KeyError as e:
        print(type(e).__name__, repr(e), e.args[0] is k)


big = 2**80
key_tuple = (1, ("nested", 2))
for k in ["absent", big, key_tuple, None, 9.25, (), frozenset()]:
    missing({1: 1, "x": 2}, k)
missing({}, "empty")

# ── unhashable keys ──
section("unhashable")
for op in (
    lambda: {1: 2}[[1]],
    lambda: {1: 2}.__setitem__([1], 3),
    lambda: [1] in {1: 2},
    lambda: [1] in {1, 2},
    lambda: {1: 2}[{}],
    lambda: (1, [2]) in {1: 2},
):
    try:
        print(op())
    except TypeError as e:
        print("TypeError", e)


def store_unhashable(d):
    k = [1]
    try:
        d[k] = 1
    except TypeError as e:
        print("TypeError", e)


store_unhashable({})

# ── user __hash__/__eq__ keys ──
section("user keys")


class Key:
    calls = 0

    def __init__(self, v):
        self.v = v

    def __hash__(self):
        Key.calls += 1
        return hash(self.v)

    def __eq__(self, other):
        Key.calls += 1
        if isinstance(other, Key):
            return self.v == other.v
        return self.v == other

    def __repr__(self):
        return f"Key({self.v!r})"


k1 = Key(1)
d = {k1: "obj"}
# Primitive probes must still find the Python-equal object key.
print(d[1], 1 in d, 2 in d, d.get(1))
d[1] = "replaced"
print(d, list(d)[0] is k1)
d["s"] = "str"
print(d["s"], "s" in d, len(d))
s = {Key("a")}
print("a" in s, "b" in s, Key("a") in s)
Key.calls = 0
print(Key(5) in {5: 0}, Key(5) in {5}, Key.calls > 0)

# Fraction/Decimal-style objects equal to floats.
half = Fraction(1, 2)
d = {half: "frac"}
print(d[0.5], 0.5 in d, 0.25 in d)
d[0.5] = "float"
print(d, type(list(d)[0]).__name__)
s = {half}
print(0.5 in s, 0.5 not in s, 1.5 in s)

# A tuple nesting a user key equals a plain tuple.
d = {(Key(1), 2): "nested"}
print(d[(1, 2)], (1, 2) in d, (1, 3) in d)
d[(1, 2)] = "updated"
print(d)
s = {(Key("x"),)}
print(("x",) in s, ("y",) in s)

# Removing the last dynamic key re-enables the native answer.
d = {half: 1, 2: 2}
del d[half]
d[3] = 3
print(d, 0.5 in d, d[2], 2 in d)

# __eq__ that mutates the dict during a lookup.


class Mutator:
    def __init__(self, target):
        self.target = target

    def __hash__(self):
        return hash(7)

    def __eq__(self, other):
        self.target.clear()
        return False


d = {}
d[Mutator(d)] = "m"
d2 = {7: "seven"}
d2_key = Mutator(d2)
print(d2_key in d2, d2)
print(7 in d, len(d))

# ── subclasses keep their protocol methods ──
section("subclasses")


class Missing(dict):
    def __missing__(self, key):
        return ("missing", key)


m = Missing(a=1)
print(m["a"], m["b"], "b" in m)


class Loud(dict):
    def __getitem__(self, key):
        return ("get", key, dict.__getitem__(self, key))

    def __setitem__(self, key, value):
        dict.__setitem__(self, key, value * 10)

    def __contains__(self, key):
        return key == "always"


ld = Loud()
ld["k"] = 2
print(ld["k"], "k" in ld, "always" in ld, dict.__contains__(ld, "k"))


class OddSet(set):
    def __contains__(self, item):
        return item == "odd"


os_ = OddSet({1})
print(1 in os_, "odd" in os_)

dd = defaultdict(list)
dd["x"].append(1)
dd["y"] = [2]
print(dict(dd), dd["z"], "z" in dd, "w" in dd)

od = OrderedDict(a=1, b=2)
od["a"] = 3
od.move_to_end("a")
od["c"] = 4
print(list(od.items()), od["b"], "c" in od)

# ── live-iterator mutation checks ──
section("iteration mutation")
d = {i: i for i in range(5)}
for k in d:
    d[k] = d[k] * 10
print(d)
try:
    for k in d:
        d[k + 100] = 0
except RuntimeError as e:
    print("RuntimeError", e)
d = {"a": 1, "b": 2}
try:
    for k in d:
        d["a"] = 5
        d[k * 2] = 0
except RuntimeError as e:
    print("RuntimeError", e)
print(d)
d = {(1, 2): 0}
for k in d.keys():
    d[(1, 2)] += 1
    d[1, 2] += 1
print(d)
src = {i: i * i for i in range(6)}
out = {}
for k, v in src.items():
    out[k] = v
    out[k] += 1
print(out)
s = {1, 2, 3}
try:
    for x in s:
        if x not in s:
            print("impossible")
        s.add(x + 10)
except RuntimeError as e:
    print("RuntimeError", e)

# ── namespace dicts reach cached global and builtin lookups ──
section("namespaces")


def read_len(xs):
    return len(xs)


def read_counter():
    return counter


counter = 0
print(read_len([1, 2]), read_counter())
g = globals()
for idx in range(3):
    g["counter"] = idx
    print(read_counter(), counter)
g["fresh_name"] = "new"
print(fresh_name, "fresh_name" in g, g["fresh_name"])
del g["fresh_name"]
print("fresh_name" in g)
# The key names the very global it lives in: the write rebinds that name
# (short and long strings, replace and insert, untracked and mid-iteration).
k = "k"
g[k] = "replaced-k"
print(k)
long_self_named_key_3722 = "long_self_named_key_3722"
g[long_self_named_key_3722] = 7
print(long_self_named_key_3722)
j = "inserted_by_key_3722"
g[j] = "fresh"
print(inserted_by_key_3722, j)
_name = None
k = "k"
for _name in g:
    g[k] = "again"
    break
print(k)

bd = builtins.__dict__
original_len = bd["len"]
bd["len"] = lambda xs: -1
print(read_len([1, 2]), len([1]))
bd["len"] = original_len
print(read_len([1, 2]), "len" in bd)
bd["extra_builtin_3722"] = 42
print(extra_builtin_3722)
del bd["extra_builtin_3722"]
try:
    print(extra_builtin_3722)
except NameError as e:
    print("NameError", e)


def function_scope_globals():
    gl = globals()
    gl["set_inside"] = 5
    return set_inside, gl["set_inside"], "set_inside" in gl


print(function_scope_globals())

# ── str subclass keys go through Python equality ──
section("str subclass keys")


class Tag(str):
    def __eq__(self, other):
        print("Tag.__eq__", other)
        return str.__eq__(self, other)

    __hash__ = str.__hash__


d = {"a": 1}
print(d[Tag("a")], Tag("a") in d)
d[Tag("a")] = 2
print(d, type(list(d)[0]).__name__)
d2 = {Tag("b"): 1}
print(d2["b"], "b" in d2, type(list(d2)[0]).__name__)

# ── module-scope loops use the same opcodes ──
section("module scope")
counts = {}
seen = set()
for word in "the cat the hat the end".split():
    if word in counts:
        counts[word] += 1
    else:
        counts[word] = 1
    flag = word not in seen
    seen.add(word)
    print(word, flag, counts[word])
print(counts, sorted(seen))
