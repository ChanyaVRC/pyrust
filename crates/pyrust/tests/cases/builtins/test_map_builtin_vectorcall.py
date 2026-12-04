# map(builtin, iterable) over a single plain source: registry builtins with a
# typed positional fast entry must behave exactly like the generic call path
# (results, laziness, arity/type errors, shadowing).
import builtins

# --- Basic registry builtins over list / tuple / str / bytes / range ---
print(list(map(abs, [-3, 4, -5.5, True, -0.0])))
print(list(map(abs, (-1, -2, 3))))
print(list(map(ord, "aZé中")))
print(list(map(chr, b"abc")))
print(list(map(len, ["", "ab", [1, 2, 3], (), {1: 2}, {1, 2}, b"xyz"])))
print(list(map(repr, [1, "a", None, 2.5, (1,), [2]])))
print(list(map(hex, [0, 255, -1])))
print(list(map(bin, range(4))))
print(list(map(oct, [8, 64])))
print(list(map(callable, [len, 1, abs, "x", map])))
print(sum(map(abs, range(-5, 6))))
print(list(map(ascii, ["é", "a"])))

# --- Class constructors passed as the mapped callable ---
print(list(map(str, [1, 2.5, None, "x"])))
print(list(map(int, ["1", " 2 ", "-3"])))
print(list(map(float, ["1.5", 2, "inf"])))
print(list(map(bool, [0, 1, "", "a"])))
print(list(map(tuple, ["ab", [1, 2]])))

# --- Method descriptors (dotted registry names) take the full path ---
print(list(map(str.upper, ["ab", "Cd"])))
print(list(map(str.strip, [" a ", "b  "])))
print(list(map(list.copy, [[1], [2, 3]])))
print([list(k) for k in map(dict.keys, [{1: 2}, {}])])
print(list(map(int.bit_length, [0, 1, 255])))

# --- Mid-stream errors: preceding items are consumed, then TypeError ---
it = map(len, [[1], "ab", 3, "tail"])
print(next(it))
print(next(it))
try:
    next(it)
except TypeError as e:
    print("TypeError:", e)
print(next(it))
print(list(it))

try:
    list(map(abs, [1, -2, "x"]))
except TypeError as e:
    print("TypeError:", e)

try:
    list(map(ord, ["a", "bc"]))
except TypeError as e:
    print("TypeError:", e)

try:
    list(map(chr, [65, -1]))
except ValueError as e:
    print("ValueError:", e)

try:
    list(map(int, ["1", "x"]))
except ValueError as e:
    print("ValueError:", e)

try:
    list(map(int, ["x"]))
except ValueError as e:
    print("ValueError:", e)

# --- Arity errors from a one-argument map call ---
for fn in (isinstance, divmod, pow, getattr, setattr, hasattr, issubclass):
    try:
        list(map(fn, [1]))
    except TypeError as e:
        print(fn.__name__, "TypeError:", e)
    else:
        print(fn.__name__, "no error")

# --- Variadic / optional-arity builtins ---
print(list(map(round, [1.4, 2.5, 3.5, -0.5])))
print(list(map(sorted, ["ba", [3, 1, 2]])))
print(list(map(sum, [[1, 2], (3, 4)])))
print(list(map(max, [[1, 5, 2], "abc"])))
print(list(map(min, [[4, 2], (9,)])))
print(list(map(reversed, [[1, 2]]))[0].__class__.__name__)
print(list(map(id, [])) == [])
print(list(map(hash, [1, "a", (1, 2), 2.0])) == [hash(1), hash("a"), hash((1, 2)), hash(2.0)])

# --- Exhaustion and re-use ---
it = map(abs, [-1, -2])
print(next(it), next(it))
for _ in range(2):
    try:
        next(it)
    except StopIteration:
        print("stop")
print(list(it))

# --- Laziness: the source is advanced only as map is consumed ---
def source():
    for v in (-1, -2, "x", -4):
        print("yield", v)
        yield v

it = map(abs, source())
print(next(it))
print(next(it))
try:
    next(it)
except TypeError as e:
    print("TypeError:", e)
print(next(it))

# --- Shadowed names: map receives whatever value the name currently holds ---
real_abs = abs
real_len = len


def shadow_in_function():
    abs = lambda x: x * 100
    len = str
    return list(map(abs, [1, 2])), list(map(len, [1, 2]))


print(shadow_in_function())
print(list(map(abs, [-1, -2])))
abs = lambda x: ("shadowed", x)
print(list(map(abs, [-1, -2])))
print(list(map(builtins.abs, [-1, -2])))
print(list(map(real_abs, [-7])))
del abs
print(list(map(abs, [-9])))

builtins.len = lambda x: "patched"
print(list(map(len, ["a", "bb"])))
builtins.len = real_len
print(list(map(len, ["a", "bb"])))

# --- A user class instance as the mapped callable ---
class Doubler:
    def __call__(self, x):
        return x * 2


print(list(map(Doubler(), [1, "a", [3]])))

# --- Builtin bound through a variable / container / partial ---
fns = [abs, len, repr]
print([list(map(f, [[-1]] if f is len else [-1])) for f in fns])

import functools

print(list(map(functools.partial(divmod, 7), [2, 3])))

# --- Multi-source map is unaffected ---
print(list(map(pow, [2, 3], [3, 2])))
print(list(map(divmod, [7, 8, 9], [2, 3])))
print(list(map(max, [1, 5], [3, 2], [0, 9])))
