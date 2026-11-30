# zip()/map() list-tuple cursor fast path (#3569): observable semantics must
# stay those of CPython's list_iterator/tuple_iterator adapters.

# --- plain rows -----------------------------------------------------------
xs = [1, 2, 3]
print(list(zip(xs, xs)))
print(list(zip(xs, xs, xs)))
print(list(zip(xs)))
print(list(zip(xs, "abc", b"xyz", (7, 8, 9), bytearray(b"pqr"))))
print([a + b for a, b in zip(xs, xs)])
print([a + b + c for a, b, c in zip(xs, xs, xs)])
for p in zip(xs, xs):
    print(type(p).__name__, p, len(p))

# --- laziness: nothing fetched before the first next() --------------------
log = []
class Lazy:
    def __init__(self, items):
        self.items = items
    def __iter__(self):
        log.append("iter")
        return iter(self.items)
z = zip(Lazy([1, 2]), [3, 4])
print(log)
print(list(z), log)

# --- mutation during iteration is observed live ---------------------------
a = [1, 2, 3]
b = [10, 20, 30, 40]
out = []
for x, y in zip(a, b):
    out.append((x, y))
    if x == 1:
        a.append(4)
print(out)

a = [1, 2, 3]
out = []
for x, y in zip(a, a):
    out.append((x, y))
    if len(a) > 1:
        a.pop()
print(out)

# exhaustion latches even if the list is extended afterwards
a = [1]
z = zip(a, a)
print(list(z))
a.append(2)
print(list(z), next(z, "done"))

# --- shortest source: first-exhausted stops, later sources untouched ------
it = iter([1, 2, 3, 4])
print(list(zip([1, 2], it)))
print(list(it))
it = iter([1, 2, 3, 4])
print(list(zip(it, [1, 2])))
print(list(it))
for x, y in zip([1, 2, 3], [9]):
    print(x, y)

# --- aliasing the same iterator / zip --------------------------------------
it = iter([1, 2, 3, 4, 5, 6])
print(list(zip(it, it)))
z = zip([1, 2, 3, 4], [5, 6, 7, 8])
for x, y in z:
    print(x, y)
    break
print(next(z))
print(list(z))
it = iter("abcdef")
z = zip(it, [1, 2, 3])
for x, y in z:
    print(x, y)
    break
print(next(it), next(z), list(z))

# --- strict=True messages ---------------------------------------------------
for args in [([1, 2], [3]), ([1], [3, 4]), ([1, 2], [3], [5, 6]),
             ([1, 2], [3, 4], [5]), ([1], [3, 4], [5, 6]), ([], [1], [2])]:
    try:
        print(list(zip(*args, strict=True)))
    except ValueError as e:
        print("ValueError", e)
    try:
        for row in zip(*args, strict=True):
            pass
        print("ok")
    except ValueError as e:
        print("ValueError", e)
try:
    for x, y in zip([1, 2], [3], strict=True):
        pass
except ValueError as e:
    print(e)
print(list(zip([1, 2], (3, 4), strict=True)))

# --- subclasses overriding __iter__ ----------------------------------------
class RevList(list):
    def __iter__(self):
        return reversed(list(list.__iter__(self)))
class ConstTuple(tuple):
    def __iter__(self):
        return iter((0, 0, 0))
print(list(zip(RevList([1, 2, 3]), [4, 5, 6])))
print(list(zip(ConstTuple((1, 2, 3)), [4, 5, 6])))
for x, y in zip(RevList([1, 2, 3]), ConstTuple((7, 8, 9))):
    print(x, y)

# --- mixed fast and generic sources ------------------------------------------
def gen():
    yield "g1"
    yield "g2"
print(list(zip([1, 2, 3], gen(), (4, 5, 6))))
print(list(zip(gen(), [1, 2, 3])))
print(list(zip(range(5), [1, 2], {1: 2, 3: 4})))
for x, y in zip([1, 2, 3], gen()):
    print(x, y)

# --- error from a source mid-row ---------------------------------------------
def boom():
    yield 1
    raise KeyError("boom")
try:
    print(list(zip([1, 2, 3], boom())))
except KeyError as e:
    print("KeyError", e)

# --- copy of zip over lists -------------------------------------------
import copy
z = zip([1, 2, 3], [4, 5, 6])
next(z)
z2 = copy.copy(z)
print(list(z), list(z2))

# --- map over a list/tuple cursor ---------------------------------------------
xs = [-1, 2, -3]
print(list(map(abs, xs)), list(map(abs, tuple(xs))), list(map(str, "abc")))
print(list(map(lambda v: v * 2, xs)))
a = [1, 2, 3]
out = []
for v in map(lambda v: v * 10, a):
    out.append(v)
    if v == 10:
        a.append(4)
print(out)
m = map(abs, [-1, -2])
print(list(m), next(m, "done"))
m = map(lambda v: v, [1])
print(list(m))
it = iter([1, 2, 3])
m = map(lambda v: v, it)
print(next(m), next(it), next(m, "done"))
print(list(map(lambda x, y: x + y, [1, 2, 3], [10, 20])))
def bad(v):
    if v == 2:
        raise ValueError("bad 2")
    return v
m = map(bad, [1, 2, 3])
print(next(m))
try:
    next(m)
except ValueError as e:
    print("ValueError", e)
print(next(m))
log = []
m = map(lambda v: log.append(v) or v, [1, 2, 3])
print(log)
print(next(m), log)
