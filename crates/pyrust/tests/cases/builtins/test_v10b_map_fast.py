"""map() over plain registry builtins: cached fast entry must match CPython."""

# Basic single-source maps over builtins with a typed fast entry.
print(list(map(abs, [-3, 2, -1, 0, -2.5])))
print(sum(map(len, ["ab", "", "xyz", [1, 2], (1,)])))
print(list(map(str, [1, 2.5, None, "x"])))
print(list(map(int, ["1", " 2 ", "3"])))

# for-loop consumption.
acc = []
for v in map(abs, range(-3, 3)):
    acc.append(v)
print(acc)

# next() stepping and exhaustion stays exhausted.
it = map(abs, [-1, -2])
print(next(it), next(it))
for _ in range(2):
    try:
        next(it)
    except StopIteration:
        print("stop")

# Error mid-iteration: the iterator stays resumable after the error.
it = map(len, ["a", 5, "bcd"])
print(next(it))
try:
    next(it)
except TypeError as e:
    print("TypeError", e)
print(next(it))
try:
    next(it)
except StopIteration:
    print("done")

# Error in the very first element.
it = map(abs, ["x", -4])
try:
    next(it)
except TypeError as e:
    print("TypeError", e)
print(next(it))

# Rebinding the global name mid-iteration does not change the mapped func.
src = [-1, -2, -3, -4]
it = map(abs, src)
print(next(it))
saved = abs


def fake(x):
    return "fake"


abs = fake
try:
    print(list(it))
    print(list(map(abs, [1])))
finally:
    abs = saved
print(list(map(abs, [-9])))

# Multi-iterable map (not the single-source path); stops at the shortest.
print(list(map(pow, [2, 3, 4], [1, 2, 3, 4])))
print(list(map(max, [1, 5], [3, 2], [0, 9])))
print(list(map(divmod, [7, 9], [2, 4])))

# Arity mismatch: map(pow, xs) calls pow(x) with a single argument.
try:
    list(map(pow, [1, 2]))
except TypeError as e:
    print("TypeError", e)

# Builtin with a keyword-less optional second parameter called with one arg.
print(list(map(round, [1.4, 2.6, -0.5, 2.5])))
print(list(map(bool, [0, 1, "", "a", [], [0]])))
print(list(map(repr, ["a", 1])))

# Dotted/method-style builtin and non-builtin callables still work.
print(list(map(str.upper, ["a", "b"])))
print(list(map(lambda x: x * 2, [1, 2, 3])))
print(list(map(int.bit_length, [1, 255, 256])))

# Source variants: list, tuple, str, bytes, range, generator, dict, set-free.
print(list(map(ord, "héllo")))
print(list(map(abs, (-1, 2, -3))))
print(list(map(abs, bytes([1, 2, 3]))))
print(list(map(abs, range(-2, 3))))
print(list(map(abs, (x for x in (-5, 6)))))
print(list(map(len, {"a": 1, "bb": 2})))

# Mutating the source list while mapping follows list-iterator semantics.
xs = [-1, -2, -3]
it = map(abs, xs)
print(next(it))
xs.append(-4)
xs[1] = -20
print(list(it))

# Pickle/copy of a map object preserves behaviour on the remaining items.
import copy

it = map(abs, [-1, -2, -3])
next(it)
it2 = copy.copy(it)
print(list(it), list(it2))

# Reduce (__reduce__) round trip keeps the function.
it = map(abs, [-1, -2, -3])
next(it)
cls, args = it.__reduce__()
print(cls.__name__, args[0] is abs, list(args[1]))

# Profile hook path: tracing a map over a builtin still yields the same data.
import sys

events = []


def prof(frame, event, arg):
    if event in ("c_call", "c_return"):
        events.append(event)


sys.setprofile(prof)
r = list(map(abs, [-1, -2]))
sys.setprofile(None)
print(r)

# Large loop for stability.
total = 0
data = list(range(-500, 500))
for _ in range(20):
    total += sum(map(abs, data))
print(total)
