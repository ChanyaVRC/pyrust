# Parity test for #3807: `marshal.dumps` byte parity (versions 0-4) with
# CPython 3.12.3 and `inspect.signature` of NamedTuple / namedtuple classes.
#
# Every value handed to `marshal.dumps` below is held by a name (a loop
# variable or a variable), so CPython's `Py_REFCNT(v) == 1` shortcut never
# applies to the top-level object.
import inspect
import io
import marshal
import typing
import collections


def show(label, data):
    print(label, data.hex())


# ---------------------------------------------------------------------------
# L21: marshal byte parity
# ---------------------------------------------------------------------------
print("version", marshal.version)

for obj in (
    None,
    True,
    False,
    ...,
    StopIteration,
    0,
    1,
    -1,
    2**30,
    2**31,
    2**40,
    2**62,
    2**100,
    -(2**65),
    0.0,
    -0.0,
    2.5,
    -3.14,
    0.1,
    1e100,
    1e16,
    1e17,
    1e-5,
    5e-324,
    1.7976931348623157e308,
    float("inf"),
    float("-inf"),
    1 + 2j,
    complex(0.1, -2.5e-7),
    "",
    "a",
    "hello",
    "hello world",
    "x" * 200,
    "y " * 150,
    "日本語",
    "é",
    b"",
    b"x",
    b"hello",
    (),
    (1,),
    (1, "a", None, 2.5, b"x", [1], {1: 2}),
    [],
    [1, 2],
    [[1], [2]],
    {},
    {1: 2},
    {"k": [1], "j": 2},
    {"a b": 1, "c d": 2},
    set(),
    {1},
    frozenset([1]),
    frozenset(),
    tuple(range(256)),
    bytearray(b"ab"),
):
    for ver in (0, 1, 2, 3, 4):
        show((ver, type(obj).__name__, repr(obj)[:24]), marshal.dumps(obj, ver))
    # The default version is 4.
    print("default", marshal.dumps(obj) == marshal.dumps(obj, 4))

# Versions 0 and 1 write floats as "%.17g" text.
for number in (
    1 / 3,
    2 / 3,
    0.3,
    100.0,
    123456789.123456789,
    1e15,
    12345678901234567.0,
    9007199254740993.0,
    1e21,
    1e22,
    1.5e300,
    2.2250738585072014e-308,
    0.0001,
    0.00001234,
    -1e-10,
    float("nan"),
    complex(1 / 3, -1e22),
    complex(float("inf"), float("-inf")),
):
    for ver in (0, 1, 2):
        data = marshal.dumps(number, ver)
        show((ver, "number"), data)
        back = marshal.loads(data)
        print(ver, "number back", repr(back))

# Shared objects: FLAG_REF on the first mention, TYPE_REF afterwards.
word = "hello"
text = "hello world"
items = [1]
pair = (items, items)
strs = (word, word, text, text)
big = 2**70
mid = 2**40
longs = (big, big, mid, mid)
half = 1.5
floats = (half, half, 2.5, half)
blob = b"xyz"
blobs = (blob, blob, b"", b"", b"x", b"x")
dicts = {1: 2}
nested = [dicts, dicts, [items, 1], items]
empties = ((), (), [], [])
mixed = (word, items, text, items, word, 7, 7, 2.5, 2.5, None, dicts, dicts)
for ver in (0, 1, 2, 3, 4):
    for label, value in (
        ("pair", pair),
        ("strs", strs),
        ("longs", longs),
        ("floats", floats),
        ("blobs", blobs),
        ("nested", nested),
        ("empties", empties),
        ("mixed", mixed),
    ):
        show((ver, label), marshal.dumps(value, ver))

# Round trips keep the sharing of v3/v4 data.
for ver in (3, 4):
    out = marshal.loads(marshal.dumps(nested, ver))
    print(ver, out == nested, out[0] is out[1], out[2][0] is out[3])
    out = marshal.loads(marshal.dumps(mixed, ver))
    print(ver, out == mixed, out[1] is out[3], out[0] is out[4], out[-1] is out[-2])

# A self-referencing list needs references (v3+).
cycle = [1]
cycle.append(cycle)
for ver in (3, 4):
    data = marshal.dumps(cycle, ver)
    show((ver, "cycle"), data)
    back = marshal.loads(data)
    print(ver, back[0], back[1] is back)
for ver in (0, 1, 2):
    try:
        marshal.dumps(cycle, ver)
    except ValueError as exc:
        print(ver, "cycle", type(exc).__name__, exc)

# dump / load through a file object.
for ver in (0, 1, 2, 3, 4):
    stream = io.BytesIO()
    marshal.dump(pair, stream, ver)
    marshal.dump(strs, stream, ver)
    marshal.dump(None, stream, ver)
    raw = stream.getvalue()
    show((ver, "dump"), raw)
    stream.seek(0)
    first = marshal.load(stream)
    second = marshal.load(stream)
    third = marshal.load(stream)
    print(ver, first == pair, second == strs, third)
    try:
        marshal.load(stream)
    except EOFError as exc:
        print(ver, "load at EOF", exc)

# Hand-written v3/v4 streams with every type code.
streams = [
    b"\xe9\x07\x00\x00\x00",
    b"\xa9\x02\xda\x03abcr\x01\x00\x00\x00",
    b"\xa9\x03\xfa\x01x\xda\x01yr\x01\x00\x00\x00",
    b"\xa8\x02\x00\x00\x00\xf4\x03\x00\x00\x00absr\x01\x00\x00\x00",
    b"\xdb\x02\x00\x00\x00\xe9\x01\x00\x00\x00r\x00\x00\x00\x00",
    b"\xa9\x01\x41\x04\x00\x00\x00test",
    b"\xa9\x01\x5a\x04test",
    b"\xa9\x01\x61\x04\x00\x00\x00test",
    b"\xa9\x01\x74\x04\x00\x00\x00test",
    b"\xa9\x01\x7a\x04test",
    b"\xa9\x01I\x01\x00\x00\x00\x00\x00\x00\x00",
]
for raw in streams:
    try:
        value = marshal.loads(raw)
        print(raw.hex(), repr(value))
        if isinstance(value, tuple) and len(value) > 1:
            print("  shared", value[0] is value[1])
        if isinstance(value, list) and len(value) > 1:
            print("  cycle", value[1] is value)
    except Exception as exc:
        print(raw.hex(), type(exc).__name__, exc)

for bad in (b"", b"\xe9\x01", b"\x00", b"r\x00\x00\x00\x00", b"\xa9\x01", b"z\x05ab", b"?"):
    try:
        marshal.loads(bad)
    except Exception as exc:
        print(bad.hex(), type(exc).__name__, exc)

try:
    marshal.dumps(object())
except ValueError as exc:
    print("unmarshallable", exc)

# ---------------------------------------------------------------------------
# L22: inspect.signature of NamedTuple / namedtuple classes
# ---------------------------------------------------------------------------


class P(typing.NamedTuple):
    x: int
    y: str = "a"


Q = typing.NamedTuple("Q", [("a", int), ("b", float)])
R = collections.namedtuple("R", ["u", "v"], defaults=[42])
S = collections.namedtuple("S", "a b c", defaults=(1, 2))
E2 = collections.namedtuple("E2", [])


class Empty(typing.NamedTuple):
    pass


class Sub(P):
    pass


class Sub2(R):
    def extra(self):
        return 1


class WithMethod(typing.NamedTuple):
    a: int
    b: int = 0

    def method(self):
        return self.a + self.b


for name, cls in (
    ("P", P),
    ("Q", Q),
    ("R", R),
    ("S", S),
    ("E2", E2),
    ("Empty", Empty),
    ("Sub", Sub),
    ("Sub2", Sub2),
    ("WithMethod", WithMethod),
):
    sig = inspect.signature(cls)
    print(name, "signature", sig)
    print(name, "parameters", list(sig.parameters.items()))
    print(name, "return", sig.return_annotation is inspect.Signature.empty)
    print(name, "__new__ signature", inspect.signature(cls.__new__))
    print(name, "__new__ annotations", cls.__new__.__annotations__)
    print(name, "__new__ defaults", cls.__new__.__defaults__)
    print(name, "__new__ kwdefaults", cls.__new__.__kwdefaults__)
    print(name, "__new__ names", cls.__new__.__name__, cls.__new__.__qualname__)
    print(name, "__new__ module", cls.__new__.__module__)
    print(name, "__new__ doc", cls.__new__.__doc__)
    print(name, "_fields", cls._fields, cls._field_defaults)
    print(name, "annotations", getattr(cls, "__annotations__", "none"))
    print(name, "from_callable", inspect.Signature.from_callable(cls))
    print(name, "eval_str", inspect.signature(cls, eval_str=True))
    print(name, "no follow_wrapped", inspect.signature(cls, follow_wrapped=False))

print("P.__new__ is P.__new__", P.__new__ is P.__new__)
print("Sub.__new__ is P.__new__", Sub.__new__ is P.__new__)
print("annotations shared", P.__new__.__annotations__ == P.__annotations__)
print("bind", inspect.signature(P).bind(1))
print("bind defaults", inspect.signature(R).bind(1).arguments)
try:
    inspect.signature(P).bind()
except TypeError as exc:
    print("bind error", exc)
print("apply", P(*inspect.signature(P).bind(5, y="q").args))
print("factories", inspect.signature(typing.NamedTuple))
print("factories", inspect.signature(collections.namedtuple))
print("instance", end=" ")
try:
    inspect.signature(P(1))
except TypeError as exc:
    print(exc)
