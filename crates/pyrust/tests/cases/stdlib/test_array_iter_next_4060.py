# Issue #4060 (X5): single native-state resolution in arrayiterator.__next__.
# Verifies CPython 3.12.3 parity across live mutations during iteration,
# permanent exhaustion, partial consumption/resume, __reduce__/__setstate__,
# all supported typecodes, invalid receiver/arity TypeError wordings, and
# iteration with a live memoryview export.
import array
import pickle
import warnings

A = array.array
IterType = type(iter(A("i")))


def capture(label, fn):
    try:
        res = fn()
        print(label, "OK", repr(res))
    except BaseException as exc:
        print(label, type(exc).__name__, str(exc))


# ── 1. Live mutation during `for x in a` ────────────────────────────────────
# 1a. append during iteration
a = A("i", [1, 2])
seen = []
for x in a:
    seen.append(x)
    if x == 1:
        a.append(3)
    elif x == 3:
        a.append(4)
print("live append:", seen, a.tolist())

# 1b. pop() shrinking from the end during iteration
a = A("i", [10, 20, 30, 40, 50])
seen = []
for x in a:
    seen.append(x)
    if x == 20:
        a.pop()
        a.pop()
print("live pop end:", seen, a.tolist())

# 1c. pop(0) shifting elements during iteration
a = A("i", [10, 20, 30, 40, 50])
seen = []
for x in a:
    seen.append(x)
    if a:
        a.pop(0)
print("live pop head:", seen, a.tolist())

# 1d. clear (`del a[:]`) during iteration (immediate exhaustion)
a = A("i", [1, 2, 3, 4])
seen = []
for x in a:
    seen.append(x)
    if x == 2:
        del a[:]
print("live clear:", seen, a.tolist())

# 1e. extend() during iteration
a = A("i", [1, 2])
seen = []
for x in a:
    seen.append(x)
    if x == 2:
        a.extend([3, 4, 5])
print("live extend:", seen, a.tolist())

# 1f. slice-assignment during iteration (grow, replace, shrink, delete tail)
a = A("i", [1, 2, 3])
seen = []
for x in a:
    seen.append(x)
    if x == 1:
        a[1:2] = A("i", [20, 21])
    elif x == 21:
        a[3:] = A("i", [30, 40])
print("live slice grow:", seen, a.tolist())

a = A("i", [1, 2, 3, 4, 5])
seen = []
for x in a:
    seen.append(x)
    if x == 2:
        a[2:] = A("i")
print("live slice shrink:", seen, a.tolist())

# ── 2. Exhausted iterator never revives after subsequent append/extend/slice ─
a = A("i", [1, 2])
it = iter(a)
print("exhaust normal:", next(it), next(it))
capture("exhaust stop 1", lambda: next(it))
a.append(3)
a.extend([4, 5])
a[:] = A("i", [10, 20, 30])
capture("exhaust stays dead after append", lambda: next(it))
print("exhaust list:", list(it))

# Exhaustion caused by clearing (`del a[:]`) also stays dead after re-populating
a = A("i", [10, 20, 30])
it = iter(a)
print("clear exhaust first:", next(it))
del a[:]
capture("clear exhaust stop", lambda: next(it))
a.extend([99, 100, 101])
capture("clear exhaust stays dead", lambda: next(it))

# Exhaustion on initially empty array stays dead after append
a = A("i")
it = iter(a)
capture("empty exhaust stop", lambda: next(it))
a.append(42)
capture("empty exhaust stays dead", lambda: next(it))

# ── 3. Partial consumption: `break` + `next(it)`, `list(it)`, multi-iter ────
a = A("i", [10, 20, 30, 40, 50])
it = iter(a)
print("iter self identity:", iter(it) is it)
first_part = []
for x in it:
    first_part.append(x)
    if x == 20:
        break
print("after break:", first_part, next(it), list(it), list(it))

# Multiple independent iterators over the same array
a = A("i", [1, 2, 3])
it1 = iter(a)
it2 = iter(a)
print("multi iter step 1:", next(it1))
a.append(4)
print("multi iter step 2:", next(it1), next(it2), list(it1), list(it2))

# ── 4. __reduce__() and __setstate__() positions & pickle ───────────────────
a = A("i", [10, 20, 30, 40])
it = iter(a)
print("reduce fresh:", it.__reduce__()[1:])
print("reduce step1:", next(it), it.__reduce__()[1:])
for x in it:
    if x == 20:
        break
print("reduce after break:", it.__reduce__()[1:])
print("reduce drain:", list(it))
print("reduce exhausted:", it.__reduce__()[1:])

# __setstate__ clamping (note: calling __setstate__ on an exhausted arrayiterator
# segfaults CPython 3.12.3 due to NULL ao deref, so test live clamping + exhausted reduce)
a = A("i", [5, 6, 7, 8])
it = iter(a)
it.__setstate__(2)
print("setstate 2:", it.__reduce__()[1:], next(it))
it.__setstate__(-10)
print("setstate neg:", it.__reduce__()[1:], next(it))
it.__setstate__(999)
print("setstate past end:", it.__reduce__()[1:])
capture("setstate past end next", lambda: next(it))
print("setstate after exhaust reduce:", it.__reduce__()[1:], list(it))

# Pickle round-trip mid-iteration and exhausted
a = A("d", [1.5, 2.5, 3.5, 4.5])
it = iter(a)
next(it)
restored = pickle.loads(pickle.dumps(it))
print("pickle mid:", list(restored), list(it))
restored_dead = pickle.loads(pickle.dumps(it))
print("pickle exhausted:", list(restored_dead), restored_dead.__reduce__()[1:])

# ── 5. All supported typecodes (platform-independent values) ────────────────
tc_samples = [
    ("b", [-128, -1, 0, 1, 127]),
    ("B", [0, 1, 127, 255]),
    ("h", [-32768, -1, 0, 1, 32767]),
    ("H", [0, 1, 32767, 65535]),
    ("i", [-32768, -1, 0, 1, 32767]),
    ("I", [0, 1, 65535, 100000]),
    ("l", [-2147483648, -1, 0, 1, 2147483647]),
    ("L", [0, 1, 2147483647, 4294967295]),
    ("q", [-(1 << 63), -1, 0, 1, (1 << 63) - 1]),
    ("Q", [0, 1, 1 << 63, (1 << 64) - 1]),
    ("f", [-1.5, 0.0, 0.25, 3.5]),
    ("d", [-1e100, -0.5, 0.0, 1.25, 1e100]),
]
for tc, vals in tc_samples:
    arr = A(tc, vals)
    got_for = [x for x in arr]
    got_list = list(arr)
    it = iter(arr)
    got_next = []
    while True:
        try:
            got_next.append(next(it))
        except StopIteration:
            break
    print(f"tc {tc}:", got_for == vals, got_list == vals, got_next == vals, got_for)

with warnings.catch_warnings():
    warnings.simplefilter("ignore", DeprecationWarning)
    u_arr = A("u", "a\u00e9\u4e2d")
    print("tc u:", ascii([x for x in u_arr]), ascii(list(u_arr)))

if "w" in array.typecodes:
    w_arr = A("w", "a\u00e9\u4e2d\U0001f600")
    print("tc w:", ascii([x for x in w_arr]), ascii(list(w_arr)))

# ── 6. Invalid receiver & wrong arity exact TypeError wordings ──────────────
class Dummy:
    pass


arr_i = A("i", [10, 20, 30])
it = iter(arr_i)
capture("unbound no args", lambda: IterType.__next__())
capture("unbound object()", lambda: IterType.__next__(object()))
capture("unbound object() + extra arg", lambda: IterType.__next__(object(), 1))
capture("unbound object() + kwarg", lambda: IterType.__next__(object(), x=1))
capture("unbound int", lambda: IterType.__next__(123))
capture("unbound array", lambda: IterType.__next__(arr_i))
capture("unbound Dummy", lambda: IterType.__next__(Dummy()))
capture("unbound __iter__ no args", lambda: IterType.__iter__())
capture("unbound __iter__ object()", lambda: IterType.__iter__(object()))
capture("unbound __reduce__ object()", lambda: IterType.__reduce__(object()))
capture("unbound __setstate__ object()", lambda: IterType.__setstate__(object(), 0))
capture("bound extra pos arg", lambda: it.__next__(1))
capture("bound extra pos args", lambda: it.__next__(1, 2))
capture("bound kwarg", lambda: it.__next__(x=1))
capture("unbound valid + extra arg", lambda: IterType.__next__(it, 1))
capture("unbound valid + kwarg", lambda: IterType.__next__(it, x=1))
# Verify failed arity checks did NOT advance or exhaust `it`
print("after bad arity still at 0:", next(it), IterType.__next__(it), next(it))
capture("after bad arity exhausted", lambda: next(it))
capture("exhausted bad arity", lambda: it.__next__(1))

# ── 7. Iterating while a memoryview(a) export is live ───────────────────────
a = A("i", [1, 2, 3, 4])
mv = memoryview(a)
it = iter(a)
print("mv live next 1:", next(it))
# Mutating elements in-place through memoryview is visible live
mv[1] = 200
mv[3] = 400
print("mv live remaining:", next(it), list(it))
# Resizing while memoryview is live fails with BufferError, iteration still works
it2 = iter(a)
print("mv live iter2 first:", next(it2))
capture("mv live resize fails", lambda: a.append(5))
print("mv live iter2 rest:", list(it2))
mv.release()
a.append(5)
print("after mv release:", list(a))
