# Equal keys of different representations share one set/dict slot (#3714).
#
# CPython puts every pair with `hash(a) == hash(b)` and `a == b` in a single
# slot, whatever their types: `0.5`, `Fraction(1, 2)` and `Decimal("0.5")`;
# `1`, `1.0`, `True`, `1+0j`, `Decimal(1)` and `Fraction(1)`; a `str` and a
# user class whose `__hash__`/`__eq__` mirror it.  pyrust stores primitives and
# objects under different native key representations, so set membership,
# set deduplication and dict literals used to keep both keys.  The slot keeps
# the first-inserted key object; a dict keeps the last-assigned value.
#
# Sets iterate in hash order in CPython but insertion order in pyrust, so set
# contents are printed as sorted reprs.

from decimal import Decimal
from fractions import Fraction


class MyInt(int):
    pass


class EqInt(int):
    def __eq__(self, other):
        return int(self) == other

    __hash__ = int.__hash__


class Like:
    """Hashes and compares like the wrapped value."""

    def __init__(self, target):
        self.target = target

    def __hash__(self):
        return hash(self.target)

    def __eq__(self, other):
        if isinstance(other, Like):
            return self.target == other.target
        return self.target == other

    def __repr__(self):
        return f"Like({self.target!r})"


def show(label, value):
    if isinstance(value, (set, frozenset)):
        print(label, type(value).__name__, len(value), sorted(map(repr, value)))
    else:
        items = [(repr(k), type(k).__name__, v) for k, v in value.items()]
        print(label, len(value), items)


print("-- issue repro --")
print(len({Fraction(1, 2), 0.5}), len({Decimal("0.5"), 0.5}), 0.5 in {Decimal("0.5")})
print(len({Decimal(1): 1, 1: 2}), len({Fraction(1, 1): 1, 1: 2}), 1 in {Decimal(1)})

print("-- set displays, both insertion orders --")
show("frac-first", {Fraction(1, 2), 0.5})
show("float-first", {0.5, Fraction(1, 2)})
show("dec-first", {Decimal("0.5"), 0.5})
show("float-first2", {0.5, Decimal("0.5")})
show("all-ones-bool", {True, Decimal(1), Fraction(1), 1.0, 1 + 0j, 1})
show("all-ones-dec", {Decimal(1), True, Fraction(1), 1.0, 1 + 0j, 1})
show("frac-dec", {Fraction(1), Decimal(1)})
show("comp", {x for x in [Decimal(2), 2, 2.0, Fraction(2)]})
show("comp2", {x for x in [2, Decimal(2), 2.0, Fraction(2)]})
show("set()", set([1, Decimal(1), 1.0, Fraction(1), MyInt(1), EqInt(1)]))
show("set()2", set([EqInt(1), Decimal(1), 1, 1.0]))
show("frozenset", frozenset([Decimal(1), 1, 1.0, Fraction(1)]))
show("frozenset2", frozenset([1, Decimal(1), 1.0, Fraction(1)]))
show("str-like", {"a", Like("a")})
show("str-like2", {Like("a"), "a"})
show("tuple-like", {(1, 2), Like((1, 2))})
show("tuple-like2", {Like((1, 2)), (1, 2)})
show("nested", {(1, Decimal(2)), (1, 2)})
show("nested2", {(1, 2), (1, Decimal(2))})
show("none-like", {None, Like(None)})
show("none-like2", {Like(None), None})

print("-- membership --")
cases = [
    ("0.5 in {Decimal('0.5')}", lambda: 0.5 in {Decimal("0.5")}),
    ("Decimal('0.5') in {0.5}", lambda: Decimal("0.5") in {0.5}),
    ("1 in {Decimal(1)}", lambda: 1 in {Decimal(1)}),
    ("Decimal(1) in {1}", lambda: Decimal(1) in {1}),
    ("True in {Decimal(1)}", lambda: True in {Decimal(1)}),
    ("Decimal(1) in {True}", lambda: Decimal(1) in {True}),
    ("MyInt(1) in {1}", lambda: MyInt(1) in {1}),
    ("1 in {MyInt(1)}", lambda: 1 in {MyInt(1)}),
    ("EqInt(1) in {1}", lambda: EqInt(1) in {1}),
    ("1 in {EqInt(1)}", lambda: 1 in {EqInt(1)}),
    ("1.0 in {EqInt(1)}", lambda: 1.0 in {EqInt(1)}),
    ("Fraction(1, 2) in {0.5}", lambda: Fraction(1, 2) in {0.5}),
    ("0.5 in {Fraction(1, 2)}", lambda: 0.5 in {Fraction(1, 2)}),
    ("0.5 in frozenset", lambda: 0.5 in frozenset({Fraction(1, 2)})),
    ("Fraction in frozenset", lambda: Fraction(1, 2) in frozenset({0.5})),
    ("'a' in {Like('a')}", lambda: "a" in {Like("a")}),
    ("Like('a') in {'a'}", lambda: Like("a") in {"a"}),
    ("7 in {Like(7)}", lambda: 7 in {Like(7)}),
    ("Like(7) in {7}", lambda: Like(7) in {7}),
    ("2.5 in {Like(2.5)}", lambda: 2.5 in {Like(2.5)}),
    ("Like(2.5) in {2.5}", lambda: Like(2.5) in {2.5}),
    ("(1, 2) in {Like((1, 2))}", lambda: (1, 2) in {Like((1, 2))}),
    ("Like((1, 2)) in {(1, 2)}", lambda: Like((1, 2)) in {(1, 2)}),
    ("(1, 2) in {(1, Decimal(2))}", lambda: (1, 2) in {(1, Decimal(2))}),
    ("(1, Decimal(2)) in {(1, 2)}", lambda: (1, Decimal(2)) in {(1, 2)}),
    ("None in {Like(None)}", lambda: None in {Like(None)}),
    ("2**61 in {Decimal(2**61)}", lambda: 2**61 in {Decimal(2**61)}),
    ("Decimal(2**61) in {2**61}", lambda: Decimal(2**61) in {2**61}),
    ("2**64 in {Fraction(2**64)}", lambda: 2**64 in {Fraction(2**64)}),
    ("Fraction(2**64) in {2**64}", lambda: Fraction(2**64) in {2**64}),
    ("1e20 in {Decimal(10**20)}", lambda: 1e20 in {Decimal(10**20)}),
    ("-1 in {Decimal(-1)}", lambda: -1 in {Decimal(-1)}),
    ("Decimal(-1) in {-1}", lambda: Decimal(-1) in {-1}),
    ("-2 in {Decimal(-1)}", lambda: -2 in {Decimal(-1)}),
    ("1+0j in {Decimal(1)}", lambda: (1 + 0j) in {Decimal(1)}),
    ("Decimal(1) in {1+0j}", lambda: Decimal(1) in {1 + 0j}),
    ("False in {Decimal(0)}", lambda: False in {Decimal(0)}),
    ("-0.0 in {Decimal(0)}", lambda: -0.0 in {Decimal(0)}),
    ("Decimal(1) in {1: 0}", lambda: Decimal(1) in {1: 0}),
    ("1 in {Decimal(1): 0}", lambda: 1 in {Decimal(1): 0}),
    ("0.5 in {Fraction(1, 2): 0}", lambda: 0.5 in {Fraction(1, 2): 0}),
    ("Fraction(1, 2) in {0.5: 0}", lambda: Fraction(1, 2) in {0.5: 0}),
]
for label, check in cases:
    print(label, check())

print("-- set mutation --")
s = {1, 2, 3}
s.add(Decimal(1))
s.add(Fraction(2))
s.add(EqInt(3))
show("add", s)
s = {Decimal(1), Fraction(2), EqInt(3)}
s.add(1)
s.add(2.0)
s.add(3)
show("add2", s)
s = {1, 2.5, "x"}
s.discard(Decimal(1))
s.discard(Fraction(5, 2))
s.discard(Like("x"))
show("discard", s)
s = {Decimal(1), Fraction(5, 2), Like("x")}
s.discard(1)
s.discard(2.5)
s.discard("x")
show("discard2", s)
s = {1, 0.5}
s.remove(Decimal(1))
s.remove(Fraction(1, 2))
show("remove", s)
s = {Decimal(1), Fraction(1, 2)}
s.remove(1)
s.remove(0.5)
show("remove2", s)
try:
    {1}.remove(Decimal(2))
except KeyError as e:
    print("remove-miss", repr(e))
s = {Decimal(i) for i in range(6)}
for i in range(0, 6, 2):
    s.discard(i)
s.add(1)
s.add(6)
show("discard-loop", s)

print("-- set algebra --")
a = {1, 0.5, "x", 7}
b = {Decimal(1), Fraction(1, 2), Like("x"), 8}
show("or", a | b)
show("ror", b | a)
show("and", a & b)
show("rand", b & a)
show("sub", a - b)
show("rsub", b - a)
show("xor", a ^ b)
show("rxor", b ^ a)
print("eq", {1, 0.5} == {Decimal(1), Fraction(1, 2)}, {Decimal(1), Fraction(1, 2)} == {1, 0.5})
print("ne", {1, 0.5} != {Decimal(1), Fraction(1, 2)})
print("le", {1} <= {Decimal(1), 2}, {Decimal(1)} <= {1, 2}, {Decimal(1)} < {1, 2})
print("ge", {1, 2} >= {Decimal(1)}, {Decimal(1), 2} >= {1})
print("fs-eq", frozenset({1, 0.5}) == frozenset({Decimal(1), Fraction(1, 2)}))
print("fs-hash", hash(frozenset({1, 0.5})) == hash(frozenset({Decimal(1), Fraction(1, 2)})))
show("fs-or", frozenset({1}) | {Decimal(1), Decimal(2)})
print("isdisjoint", {1}.isdisjoint({Decimal(1)}), {Decimal(1)}.isdisjoint({1}))
print("issubset", {1}.issubset([Decimal(1)]), {Decimal(1)}.issubset([1]))
print("issuperset", {1}.issuperset([Decimal(1)]), {Decimal(1)}.issuperset([1]))
show("union", {1}.union([Decimal(1), Fraction(1)]))
show("intersection", {1, 2}.intersection([Decimal(1)]))
show("difference", {1, 2}.difference([Decimal(1)]))
show("symdiff", {1, 2}.symmetric_difference([Decimal(1), Decimal(3)]))
s = {1, 2}
s.update([Decimal(1), Fraction(2), 3])
show("update", s)
s = {1, 2}
s.update({Decimal(1), Fraction(2), 3})
show("update-set", s)
s = {1, 2, 3}
s.intersection_update([Decimal(1), Fraction(2)])
show("intersection_update", s)
s = {1, 2, 3}
s.difference_update([Decimal(1), Fraction(2)])
show("difference_update", s)
s = {1, 2, 3}
s.symmetric_difference_update([Decimal(1), Fraction(5)])
show("symmetric_difference_update", s)
s = {1, 2, 3}
s |= {Decimal(1)}
show("ior", s)
s = {1, 2, 3}
s &= {Decimal(1)}
show("iand", s)
s = {1, 2, 3}
s -= {Decimal(1)}
show("isub", s)
s = {1, 2, 3}
s ^= {Decimal(1), Decimal(4)}
show("ixor", s)

print("-- set subclasses, unpacking, method forms --")


class S(set):
    pass


s = S({1, 2})
s |= {Decimal(1), Decimal(3)}
show("sub|=", s)
s = S({Decimal(1), 2})
s |= {1, 3}
show("sub|=2", s)
s = S({1, 2, 3})
s ^= {Decimal(1), Decimal(4)}
show("sub^=", s)
s = S({1, 2, 3})
s &= {Decimal(1), Decimal(4)}
show("sub&=", s)
s = S({1, 2, 3})
s -= {Decimal(1)}
show("sub-=", s)
show("unpack", {*[1, 2], *[Decimal(1), Fraction(2)]})
show("unpack2", {*[Decimal(1)], *[1, 1.0]})
print("__contains__", {Decimal(1)}.__contains__(1), frozenset({1}).__contains__(Decimal(1)))
print("frozenset-key", len({frozenset({1}), frozenset({Decimal(1)})}))
show("keys-view-and", {Decimal(1): 0, 2: 0}.keys() & {1, 2.0})
print("isdisjoint-gen", {1, 2}.isdisjoint(x for x in [Decimal(2)]))


class Boom:
    """Collides with 1 and raises from the equality that must run."""

    def __hash__(self):
        return hash(1)

    def __eq__(self, other):
        raise ValueError("boom")


for label, check in [
    ("boom-in", lambda: 1 in {Boom()}),
    ("boom-add", lambda: {Boom()}.add(1)),
    ("boom-set", lambda: {Boom(), 1}),
    ("boom-dict", lambda: {Boom(): 1, 1: 2}),
    ("boom-other-hash", lambda: 2 in {Boom()}),
]:
    try:
        print(label, check())
    except ValueError as e:
        print(label, "ValueError", e)

print("-- dict literals, both insertion orders --")
show("d-dec-int", {Decimal(1): "a", 1: "b"})
show("d-int-dec", {1: "a", Decimal(1): "b"})
show("d-frac-int", {Fraction(1, 1): "a", 1: "b"})
show("d-int-frac", {1: "a", Fraction(1, 1): "b"})
show("d-dec-float", {Decimal("0.5"): "a", 0.5: "b"})
show("d-float-dec", {0.5: "a", Decimal("0.5"): "b"})
show("d-bool-first", {True: "a", Decimal(1): "b", Fraction(1): "c", 1.0: "d", 1 + 0j: "e", 1: "f"})
show("d-dec-first", {Decimal(1): "a", True: "b", Fraction(1): "c", 1.0: "d", 1 + 0j: "e", 1: "f"})
show("d-str-like", {"a": 1, Like("a"): 2})
show("d-like-str", {Like("a"): 1, "a": 2})
show("d-none-like", {None: 1, Like(None): 2})
show("d-like-none", {Like(None): 1, None: 2})
show("d-intsub", {1: "a", MyInt(1): "b", EqInt(1): "c"})
show("d-eqint-first", {EqInt(1): "a", MyInt(1): "b", 1: "c"})
show("d-big", {2**70: "a", Decimal(2**70): "b", Fraction(2**70): "c", float(2**70): "d"})
show("d-big-dec", {Decimal(2**70): "a", 2**70: "b", Fraction(2**70): "c", float(2**70): "d"})
show("d-mixed", {Decimal(1): "a", "k": "b", 2: "c", Fraction(2): "d", "k2": "e", 1.0: "f"})

print("-- dict operations --")
d = {1: "a", 0.5: "b", "x": "c"}
print("get", d.get(Decimal(1)), d.get(Fraction(1, 2)), d.get(Like("x")))
print("getitem", d[Decimal(1)], d[Fraction(1, 2)], d[Like("x")])
d[Decimal(1)] = "A"
d[Fraction(1, 2)] = "B"
d[Like("x")] = "C"
show("setitem", d)
print("pop", d.pop(Decimal(1)), d.pop(Fraction(1, 2)))
show("after-pop", d)
del d[Like("x")]
show("after-del", d)
d = {Decimal(1): "a", Fraction(1, 2): "b", Like("x"): "c"}
print("get2", d.get(1), d.get(0.5), d.get("x"), d.get(True), d.get(1.0))
d[1] = "A"
d[0.5] = "B"
d["x"] = "C"
show("setitem2", d)
print("setdefault", d.setdefault(1.0, "Z"), d.setdefault(Decimal("0.5"), "Z"))
del d[True]
show("after-del2", d)
show("dict()", dict([(1, "a"), (Decimal(1), "b"), (1.0, "c")]))
show("dict()2", dict([(Decimal(1), "a"), (1, "b"), (1.0, "c")]))
d = {}
d.update({Decimal(1): "a"})
d.update({1: "b"})
show("update", d)
show("fromkeys", dict.fromkeys([Decimal(1), 1, True, 1.0]))
show("fromkeys2", dict.fromkeys([1, Decimal(1), True, 1.0]))
show("dcomp", {k: i for i, k in enumerate([Decimal(1), 1, 1.0, Fraction(1)])})
show("dcomp2", {k: i for i, k in enumerate([1, Decimal(1), 1.0, Fraction(1)])})
show("dunpack", {**{Decimal(1): "a"}, **{1: "b"}})
show("dunpack2", {**{1: "a"}, **{Decimal(1): "b"}})
show("dor", {Decimal(1): "a"} | {1: "b"})
show("dor2", {1: "a"} | {Decimal(1): "b"})

print("-- larger mixed collections --")
print("union-count", len({i for i in range(100)} | {Decimal(i) for i in range(50, 150)}))
print("union-count2", len({Decimal(i) for i in range(100)} | {i for i in range(50, 150)}))
print("and-count", len(set(range(200)) & {Fraction(i, 2) for i in range(400)}))
print("sub-count", len({Fraction(i, 2) for i in range(400)} - set(range(200))))
s = set(range(100))
hits = sum(1 for i in range(200) if Decimal(i) in s)
print("probe-loop", hits)
s = set(range(50))
for i in range(25, 75):
    s.add(Fraction(i))
s.discard(Decimal(10))
print("grow-loop", len(s), Decimal(30) in s, 10 in s, 74 in s)
big = {i: i for i in range(300)}
for i in range(0, 300, 7):
    big[Decimal(i)] = -i
print("bigdict", len(big), big[14], big[Fraction(21)])

print("-- NaN identity still finds itself --")
x = Decimal("NaN")
print("same nan", x in {x}, x in {x: 1})
print("distinct nan", Decimal("NaN") in {float("nan")}, float("nan") in {Decimal("NaN")})
