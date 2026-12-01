# AllFloat homogeneous fast path for list.sort() / sorted() (pyrust-core's
# classify_sort).  Exact, NaN-free float lists (and float keys) take a native
# comparator; NaN, int/float mixes, bool, and float subclasses must stay on the
# general comparator and match CPython byte-for-byte.

inf = float("inf")
nan = float("nan")


def srt(seq, **kw):
    x = list(seq)
    x.sort(**kw)
    return x


def both(seq, **kw):
    a = sorted(seq, **kw)
    b = srt(seq, **kw)
    assert repr(a) == repr(b), (a, b)
    return a


# Plain floats, both directions.
print(both([3.5, -1.25, 2.0, 0.5, 9.75, -7.0]))
print(both([3.5, -1.25, 2.0, 0.5, 9.75, -7.0], reverse=True))
print(both([1.5]))
print(both([]))
print(both([2.5, 2.5, 1.5, 1.5]))

# Infinities.
print(both([inf, -inf, 0.0, 1e308, -1e308, inf, -inf]))
print(both([inf, -inf, 0.0, 1e308, -1e308], reverse=True))

# Signed zero: -0.0 == 0.0, so a stable sort keeps the original order.
print(both([0.0, -0.0]))
print(both([-0.0, 0.0]))
print(both([0.0, -0.0], reverse=True))
print(both([-0.0, 0.0], reverse=True))
print(both([0.0, -0.0, 1.0, -0.0, 0.0, -1.0]))
print(both([0.0, -0.0, 1.0, -0.0, 0.0, -1.0], reverse=True))

# Stability through float keys (key= all exact floats).
pairs = [("a", 1.0), ("b", 0.0), ("c", 1.0), ("d", -0.0), ("e", 0.0)]
print(both(pairs, key=lambda p: p[1]))
print(both(pairs, key=lambda p: p[1], reverse=True))
print(both([3, 1, 2, 5, 4], key=lambda n: n / 2))
print(both([3, 1, 2, 5, 4], key=float, reverse=True))
print(both(["bb", "a", "ccc"], key=lambda s: len(s) * 0.5))

# NaN lists stay on the general comparator: results (and order) match CPython.
print(both([3.0, nan, 1.0, 2.0]))
print(both([nan, 3.0, 1.0, 2.0]))
print(both([3.0, 1.0, 2.0, nan], reverse=True))
print(both([nan, nan, 1.0]))
print(both([1.0, 2.0, 3.0], key=lambda x: nan if x == 2.0 else x))

# int/float/bool mixes stay general (exact int-vs-float comparison).
print(both([1.5, 2, True, 0, 3.0]))
print(both([2**53 + 1, float(2**53), 2**53]))
print(both([float(2**53), 2**53 + 1, 2**53], reverse=True))
print(both([1.0, True, 0.5]))


# float subclasses (with and without overriding __lt__) stay general.
class RevFloat(float):
    def __lt__(self, other):
        return float(self) > float(other)


class PlainFloat(float):
    pass


print([float(x) for x in both([RevFloat(1.0), RevFloat(3.0), RevFloat(2.0)])])
print([float(x) for x in both([RevFloat(1.0), RevFloat(3.0), RevFloat(2.0)], reverse=True)])
print([float(x) for x in both([PlainFloat(2.0), PlainFloat(-1.0), PlainFloat(0.5)])])
print([float(x) for x in both([1.0, PlainFloat(0.0), 2.0])])
print(both([3, 1, 2], key=lambda n: RevFloat(n)))

# Mixed key types that must still raise TypeError like CPython.
for bad in ([1.0, "a"], [1.0, None]):
    for fn in (sorted, srt):
        try:
            fn(bad)
        except TypeError as exc:
            print("TypeError", exc)

# Result is a new/ in-place list; sort() returns None.
m = [2.5, 1.5, 0.5]
print(m.sort(), m)
print(sorted(m, key=lambda x: -x), m)
