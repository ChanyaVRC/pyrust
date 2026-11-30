# Dict comprehensions with a single unconditional clause pre-size their entry
# storage from the source length (Insn::BuildDictReserve). The reservation is a
# capacity hint only, so every case here must match CPython byte-for-byte.

# --- presize-eligible sources (single clause, no `if`) ---
print({x: x * 2 for x in range(10)})
print({x: x for x in []})
print({x: 1 for x in [10, 20, 30]})
print({x: x for x in (1, 2, 3)})
print({c: ord(c) for c in "héllo😀"})  # str iterates by scalar; multibyte-safe
print({b: b for b in b"abc"})  # bytes -> ints
print(sorted({x: x for x in {1, 2, 3, 4, 5}}))  # set source
print({k: v for k, v in {"a": 1, "b": 2, "c": 3}.items()})  # items view
print({k: k for k in {"a": 1, "b": 2, "c": 3}})  # dict keys
print({x: x for x in range(0)})  # empty range
print({x: x for x in range(1)})  # single-element range
print({x: x for x in range(10, 0, -2)})  # negative step
print({x: x for x in bytearray(b"xyz")})  # unknown-len source -> reserve nothing

# --- duplicate keys: reserved capacity must not change length/order/values ---
print({x % 3: x for x in range(10)})
print({c: i for i, c in enumerate("abracadabra")})
print({c: 1 for c in "mississippi"})
d = {x % 2: x for x in range(1000)}
print(d, len(d))

# --- NOT presize-eligible ---
print({x: x for x in range(20) if x % 2 == 0})  # condition
print({(x, y): x * y for x in range(3) for y in range(3)})  # nested for


# --- a huge lazy source must never pre-allocate it (and must raise lazily) ---
try:
    {i: 1 // (10 - i) for i in range(10**12)}
except ZeroDivisionError as exc:
    print("ZeroDivisionError", exc)

try:
    {[i]: i for i in range(10**12)}
except TypeError as exc:
    print("TypeError", exc)

def stop_early():
    out = {}
    try:
        out = {i: (_ for _ in ()).throw(KeyError(i)) for i in range(10**9)}
    except KeyError as exc:
        print("KeyError", exc.args)
    return out


print(stop_early())


# lazy consumption + side-effect ordering must be unchanged
class It:
    def __init__(self):
        self.n = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.n += 1
        if self.n > 3:
            raise StopIteration
        return self.n


print({x: x for x in It()})


class K:
    def __init__(self, n):
        self.n = n

    def __hash__(self):
        print("hash", self.n)
        return self.n % 2

    def __eq__(self, other):
        print("eq", self.n, other.n)
        return self.n == other.n

    def __repr__(self):
        return f"K{self.n}"


print({K(i): i for i in range(4)})

# result must be a genuine, independent, mutable dict
a = {x: x for x in range(3)}
b = {x: x for x in range(3)}
a[99] = 99
print(a, b, a is b)

# walrus target still leaks to the enclosing scope
print({(y := x): x for x in range(3)}, y)


# comprehension inside a function
def sq():
    return {i: i * i for i in range(5)}


print(sq())

# deleting then re-inserting keeps insertion order identical to CPython
e = {i: i for i in range(8)}
del e[3], e[0]
e[3] = "x"
e[0] = "y"
print(e)

# larger source to exercise growth past the pre-reserved capacity boundaries
print(len({x: x for x in range(1000)}))
print(sum({x: x for x in range(100)}.values()))

# dict views (length read from the live backing dict)
src = {"a": 1, "b": 2, "c": 3}
print({k: v for k, v in src.items()}, {k: k for k in src.keys()}, {v: v for v in src.values()})
print({k: v for k, v in reversed(src.items())})


class SubD(dict):
    pass


print({k: v for k, v in SubD(x=1, y=2).items()})
print({k: v for k, v in {}.items()})
