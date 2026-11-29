# CPython 3.12.3 parity fixture for the native `pprint` port (issue #3523).
#
# Exercises the public API (`pformat`, `pprint`, `pp`, `saferepr`,
# `isreadable`, `isrecursive`, `PrettyPrinter`), every option, every
# `_dispatch` handler, dataclasses, recursion markers (ids normalized),
# `_safe_key` ordering of mixed-type keys, subclass overrides and the
# argument validation.

import collections
import dataclasses
import io
import pprint
import re
import sys
import types


def norm(text):
    return re.sub(r"id=\d+", "id=N", text)


def show(title, text):
    print("== " + title)
    print(norm(text))


# ---------------------------------------------------------------------------
# Module surface
# ---------------------------------------------------------------------------
print(pprint.__all__)
print(sorted(name for name in pprint.__all__ if hasattr(pprint, name)))
print(pprint.pprint.__doc__)
print(pprint.pformat.__doc__)
print(pprint.pp.__doc__)
print(pprint.saferepr.__doc__)
print(pprint.isreadable.__doc__)
print(pprint.isrecursive.__doc__)
print(pprint.PrettyPrinter.__init__.__doc__)
print(pprint.PrettyPrinter.format.__doc__)
print(pprint.PrettyPrinter.__doc__)
print(pprint.__doc__)
print(pprint._safe_key.__slots__)
print(sorted(k.__name__ for k in pprint._builtin_scalars))

# ---------------------------------------------------------------------------
# Scalars and small containers
# ---------------------------------------------------------------------------
for value in [0, -5, 3.25, 1e100, 2 + 3j, True, False, None, "", "x", b"",
              b"abc", bytearray(b"ab"), [], (), {}, set(), frozenset(),
              (1,), [1], {1}, frozenset({1}), {"a": 1}, Ellipsis,
              NotImplemented, range(3), 10 ** 30]:
    print(repr(pprint.pformat(value)), pprint.isreadable(value),
          pprint.isrecursive(value))

# ---------------------------------------------------------------------------
# Options
# ---------------------------------------------------------------------------
data = {
    "alpha": list(range(12)),
    "beta": {"nested": [{"x": 1, "y": (2, 3)}, {"z": "zzz" * 10}]},
    "gamma": ("a" * 15, "b" * 15, "c" * 15),
    # One-line sets print in iteration order: keep them int-only and in
    # ascending order (string hashes are randomized per CPython process).
    "delta": {1, 2, 3},
    "epsilon": frozenset({4, 5}),
}
for indent in (1, 2, 4):
    for width in (20, 40, 80):
        show("indent=%d width=%d" % (indent, width),
             pprint.pformat(data, indent=indent, width=width))
for depth in (1, 2, 3):
    show("depth=%d" % depth, pprint.pformat(data, depth=depth))
    show("depth=%d narrow" % depth, pprint.pformat(data, depth=depth, width=30))
for compact in (False, True):
    show("compact=%s" % compact,
         pprint.pformat(list(range(40)), compact=compact, width=30))
    show("compact nested %s" % compact,
         pprint.pformat([[1, 2, 3] * 3, "x" * 20, [4, 5] * 6, 7, 8],
                        compact=compact, width=25))
for sort_dicts in (False, True):
    show("sort_dicts=%s" % sort_dicts,
         pprint.pformat({"b": 1, "a": 2, "c": {"z": 1, "y": 2}},
                        sort_dicts=sort_dicts, width=12))
for underscore in (False, True):
    show("underscore_numbers=%s" % underscore,
         pprint.pformat([1234567, -98765432, 10 ** 20, True, False, 0, 999,
                         1000, 12.5, {12345: 67890}],
                        underscore_numbers=underscore))
print(pprint.pformat(True, underscore_numbers=True))


class Num(int):
    pass


class Loud(int):
    def __repr__(self):
        return "Loud(%d)" % int(self)


print(pprint.pformat([Num(1234567), Loud(1234567)], underscore_numbers=True))
print(pprint.pformat(Num(-7654321), underscore_numbers=True))

# ---------------------------------------------------------------------------
# pprint() to a stream, pp(), PrettyPrinter methods
# ---------------------------------------------------------------------------
buf = io.StringIO()
pprint.pprint({"k": list(range(30))}, stream=buf, width=40)
pprint.pprint("short", stream=buf)
print(buf.getvalue(), end="")

buf = io.StringIO()
pprint.pp({"b": 1, "a": [3, 2, 1]}, stream=buf)
pprint.pp({"b": 1, "a": 2}, buf, sort_dicts=True)
pprint.pp(list(range(25)), buf, 4, 30)
print(buf.getvalue(), end="")
pprint.pp(object={"z": 0, "y": 1})
pprint.pprint({"z": 0, "y": 1})

printer = pprint.PrettyPrinter(indent=3, width=30, depth=2, compact=True,
                               sort_dicts=False, underscore_numbers=True)
print(sorted(vars(printer)))
print(printer.pformat({"x": [1000000, [2000000, [3]]], "a": "b"}))
print(printer.isreadable([1, 2]), printer.isrecursive([1, 2]))
print(printer.format([1, [2]], {}, 0, 0))
print(printer.format({"a": [1]}, {}, 1, 0))
print(printer._safe_repr([1, {2: 3}], {}, None, 0))
buf = io.StringIO()
pprint.PrettyPrinter(stream=buf, width=10).pprint([1, 2, 3, 4, 5])
print(buf.getvalue(), end="")

print(pprint.saferepr({"b": [1, 2], "a": (3,)}))
print(pprint.saferepr([1, "two", 3.0, None]))
print(pprint.isreadable(object()), pprint.isreadable(pprint))
print(pprint.isreadable([object()]), pprint.isreadable({"a": object()}))

# ---------------------------------------------------------------------------
# Strings, bytes, bytearray
# ---------------------------------------------------------------------------
lorem = ("Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do "
         "eiusmod tempor incididunt ut labore et dolore magna aliqua. ")
show("long str", pprint.pformat(lorem * 2))
show("long str width 30", pprint.pformat(lorem, width=30))
show("str in list", pprint.pformat([lorem, "short"], width=40))
show("str in dict", pprint.pformat({"text": lorem}, width=50))
show("multiline str", pprint.pformat("line one\nline two is a bit longer\n"
                                     "line three\n" * 3, width=25))
show("no spaces", pprint.pformat("x" * 100, width=30))
show("quotes", pprint.pformat("it's \"quoted\" " * 8, width=30))
show("unicode", pprint.pformat("café あいう " * 10, width=30))
show("tabs", pprint.pformat("a\tb c " * 20, width=30))
show("long bytes", pprint.pformat(bytes(range(64)), width=40))
show("bytes in list", pprint.pformat([b"abcdefgh" * 8], width=30))
show("bytes 8", pprint.pformat(b"abcdefgh", width=5))
show("short bytes", pprint.pformat(b"abcd", width=1))
show("bytearray", pprint.pformat(bytearray(b"0123456789" * 6), width=40))
show("bytearray nested", pprint.pformat({"ba": bytearray(range(40))}, width=40))

# ---------------------------------------------------------------------------
# Containers and collections
# ---------------------------------------------------------------------------
show("nested", pprint.pformat([{"a": [1, 2, {"b": (3, 4, [5, 6])}]},
                               ((7, 8), [9, [10, [11]]])] * 3, width=40))
show("tuple 1", pprint.pformat(("x" * 90,)))
show("tuple empty in list", pprint.pformat([(), [], {}, set()] * 10))
show("set", pprint.pformat(set(range(30)), width=40))
show("frozenset", pprint.pformat(frozenset(range(30)), width=40))
show("set of str", pprint.pformat({"pear", "apple", "fig", "kiwi"}, width=20))
show("mixed dict keys", pprint.pformat({1: "a", "b": 2, 2.5: "c", None: 0,
                                        (1, 2): "t"}, width=20))
show("mixed set", pprint.pformat({1, "b", 2.5, (1, 2), None, "a", 0}, width=10))
show("ordered dict", pprint.pformat(collections.OrderedDict(
    (str(i), i * i) for i in range(12)), width=40))
print(pprint.pformat(collections.OrderedDict()))
show("counter", pprint.pformat(collections.Counter("abracadabra" * 3), width=20))
print(pprint.pformat(collections.Counter()))
show("chainmap", pprint.pformat(collections.ChainMap(
    {"a": list(range(10))}, {"b": "x" * 30}, {}), width=40))
print(pprint.pformat(collections.ChainMap()))
show("deque", pprint.pformat(collections.deque(range(30)), width=40))
show("deque maxlen", pprint.pformat(collections.deque(range(30), maxlen=40),
                                    width=40))
print(pprint.pformat(collections.deque()))
show("defaultdict", pprint.pformat(collections.defaultdict(
    list, {"k%d" % i: [i] * 3 for i in range(6)}), width=40))
print(pprint.pformat(collections.defaultdict(int)))
show("userdict", pprint.pformat(collections.UserDict(
    {"k%d" % i: i for i in range(12)}), width=40))
show("userlist", pprint.pformat(collections.UserList(range(30)), width=40))
show("userstring", pprint.pformat(collections.UserString(lorem), width=40))
show("namespace", pprint.pformat(types.SimpleNamespace(
    alpha=list(range(12)), beta="b" * 30, gamma={"g": 1}), width=40))


class NS(types.SimpleNamespace):
    pass


show("namespace subclass", pprint.pformat(NS(x=list(range(20)), y=1), width=40))
show("mappingproxy", pprint.pformat(types.MappingProxyType(
    {"key%d" % i: "value%d" % i for i in range(8)}), width=40))


@dataclasses.dataclass
class Point:
    x: int
    y: int
    label: str = "origin"


@dataclasses.dataclass
class Shape:
    name: str
    points: list
    hidden: int = dataclasses.field(default=0, repr=False)
    meta: dict = dataclasses.field(default_factory=dict)


shape = Shape("polygon", [Point(i, i * i, "p%d" % i) for i in range(4)],
              meta={"color": "red", "tags": ["a", "b"]})
print(pprint.pformat(Point(1, 2)))
show("dataclass", pprint.pformat(shape, width=40))
show("dataclass in list", pprint.pformat([shape, shape], width=60))


@dataclasses.dataclass(repr=False)
class NoRepr:
    values: list


print(norm(pprint.pformat(NoRepr(list(range(40))))).split(" object at ")[0])


@dataclasses.dataclass
class Node:
    name: str
    children: list = dataclasses.field(default_factory=list)


root = Node("root" * 5)
root.children.append(root)
root.children.append(Node("leaf" * 10))
show("recursive dataclass", pprint.pformat(root, width=30))

# ---------------------------------------------------------------------------
# Subclasses: stock repr pretty-prints, custom repr falls back to repr()
# ---------------------------------------------------------------------------


class MyDict(dict):
    pass


class MyList(list):
    pass


class MyTuple(tuple):
    pass


class ReprDict(dict):
    def __repr__(self):
        return "ReprDict(%d)" % len(self)


class ReprList(list):
    def __repr__(self):
        return "<ReprList>"


show("dict subclass", pprint.pformat(MyDict({"k%d" % i: i for i in range(10)}),
                                     width=30))
show("list subclass", pprint.pformat(MyList(range(30)), width=30))
show("tuple subclass", pprint.pformat(MyTuple(range(30)), width=30))
show("custom repr", pprint.pformat([ReprDict(a=1), ReprList([1] * 50)] * 4,
                                   width=30))
print(pprint.saferepr(MyDict(b=2, a=1)), pprint.saferepr(MyList([3, 1])))
print(pprint.isreadable(ReprList()), pprint.isreadable(ReprDict()))

# ---------------------------------------------------------------------------
# Recursion
# ---------------------------------------------------------------------------
rec_list = [1, 2]
rec_list.append(rec_list)
rec_dict = {"a": 1}
rec_dict["self"] = rec_dict
rec_nested = {"lst": [0]}
rec_nested["lst"].append(rec_nested)


class Holder:
    def __init__(self):
        self.s = None

    def __repr__(self):
        return "Holder()"

    def __hash__(self):
        return 7

    def __eq__(self, other):
        return self is other


holder = Holder()
rec_set = {holder}
holder.s = rec_set
for name, obj in [("list", rec_list), ("dict", rec_dict),
                  ("nested", rec_nested), ("set", rec_set)]:
    show("recursive " + name, pprint.pformat(obj))
    show("recursive narrow " + name, pprint.pformat(obj, width=10))
    print(norm(pprint.saferepr(obj)), pprint.isrecursive(obj),
          pprint.isreadable(obj))
shared = [1, 2]
print(pprint.isrecursive([shared, shared]), pprint.isreadable([shared, shared]))
print(pprint.pformat([shared, shared]))
pp_obj = pprint.PrettyPrinter(width=10)
pp_obj.pformat(rec_list)
print(pp_obj._recursive, pp_obj._readable)
print(norm(pprint._recursion(rec_list)))

# Deep nesting: fine well inside the recursion limit, `RecursionError` (as
# CPython's recursive Python methods raise) well beyond it.
deep_ok = []
for _ in range(300):
    deep_ok = [deep_ok]
deep_bad = {}
for _ in range(1000):
    deep_bad = {"k": deep_bad}
print(len(pprint.saferepr(deep_ok)), len(pprint.pformat(deep_ok)))
for fn in (pprint.saferepr, pprint.pformat, pprint.isrecursive,
           pprint.isreadable):
    try:
        fn(deep_bad)
        print("no error")
    except RecursionError as exc:
        print("RecursionError:", exc)

# ---------------------------------------------------------------------------
# _safe_key / _safe_tuple, depth truncation
# ---------------------------------------------------------------------------
print(sorted([3, "a", 1, "b", 2.5, None], key=pprint._safe_key))
print(sorted([(2, "x"), (1, "y")], key=pprint._safe_tuple))
print(pprint._safe_key(1) < pprint._safe_key(2),
      pprint._safe_key("a") < pprint._safe_key(1),
      pprint._safe_key(1) < pprint._safe_key("a"))
print(pprint.pformat({i: {i: {i: [i]}} for i in range(3)}, depth=2))
print(pprint.pformat([[[[[1]]]], (((2,),),)], depth=3))
print(pprint.pformat({"a": [1, [2]], "b": {}}, depth=1))
print(list(pprint._wrap_bytes_repr(b"abcdefghij", 6, 1)))

# ---------------------------------------------------------------------------
# PrettyPrinter subclasses
# ---------------------------------------------------------------------------


class UpperPrinter(pprint.PrettyPrinter):
    def format(self, object, context, maxlevels, level):
        if isinstance(object, str):
            return repr(object.upper()), True, False
        return super().format(object, context, maxlevels, level)


up = UpperPrinter(width=30)
print(up.pformat({"key": ["value", "other", {"inner": "text"}], "n": 5}))
print(up.pformat(["abc"] * 10))
print(up.isreadable(["x"]), up.isrecursive(["x"]))


class HexPrinter(pprint.PrettyPrinter):
    def format(self, object, context, maxlevels, level):
        if type(object) is int:
            return hex(object), True, False
        return pprint.PrettyPrinter.format(self, object, context, maxlevels,
                                           level)


print(HexPrinter(width=20).pformat({"a": list(range(250, 262)), "b": 255}))


class UnreadablePrinter(pprint.PrettyPrinter):
    def format(self, object, context, maxlevels, level):
        rep, readable, recursive = super().format(object, context, maxlevels,
                                                  level)
        return rep, False, recursive


print(UnreadablePrinter().isreadable([1]), UnreadablePrinter().pformat([1]))


class Tagged:
    def __init__(self, items):
        self.items = items

    def __repr__(self):
        return "Tagged(%r)" % (self.items,)


class TaggedPrinter(pprint.PrettyPrinter):
    _dispatch = dict(pprint.PrettyPrinter._dispatch)

    def _pprint_tagged(self, object, stream, indent, allowance, context,
                       level):
        stream.write("Tagged(")
        self._format(object.items, stream, indent + 7, allowance + 1, context,
                     level)
        stream.write(")")

    _dispatch[Tagged.__repr__] = _pprint_tagged


print(TaggedPrinter(width=30).pformat([Tagged(list(range(20)))]))
print(pprint.pformat([Tagged(list(range(20)))], width=30))
print(len(pprint.PrettyPrinter._dispatch), Tagged.__repr__ in
      pprint.PrettyPrinter._dispatch)
print(pprint.PrettyPrinter._dispatch[list.__repr__] is
      pprint.PrettyPrinter._pprint_list)
print(pprint.PrettyPrinter._dispatch[frozenset.__repr__] is
      pprint.PrettyPrinter._dispatch[set.__repr__])


class ListOverride(pprint.PrettyPrinter):
    def _format_items(self, items, stream, indent, allowance, context, level):
        stream.write("<%d items>" % len(list(items)))


print(ListOverride(width=10).pformat([list(range(10)), (1, 2, 3, 4, 5, 6)]))


class StreamWriter:
    def __init__(self):
        self.parts = []

    def write(self, text):
        self.parts.append(text)


writer = StreamWriter()
pprint.pprint({"a": [1, 2, 3] * 5}, stream=writer, width=20)
print("".join(writer.parts), end="")
print(len(writer.parts) > 5)


# ---------------------------------------------------------------------------
# Protocol edges: overridden _format / _repr / _safe_repr / format results,
# builtin subclasses, odd widths, a user _dispatch entry, direct calls
# ---------------------------------------------------------------------------


class FmtOverride(pprint.PrettyPrinter):
    def _format(self, object, stream, indent, allowance, context, level):
        if isinstance(object, int):
            stream.write("<%d>" % object)
            return
        super()._format(object, stream, indent, allowance, context, level)


print(FmtOverride(width=20).pformat({"a": list(range(10)), "b": "x"}))
print(FmtOverride().pformat(5))


class ReprOverride(pprint.PrettyPrinter):
    def _repr(self, object, context, level):
        return super()._repr(object, context, level).upper()


print(ReprOverride(width=20).pformat({"ab": ["cd", "ef" * 10]}))


class SafeOverride(pprint.PrettyPrinter):
    def _safe_repr(self, object, context, maxlevels, level):
        if isinstance(object, float):
            return "F", True, False
        return super()._safe_repr(object, context, maxlevels, level)


print(SafeOverride().pformat([1.5, 2, {"x": 3.5}]))


class ListFormat(pprint.PrettyPrinter):
    def format(self, object, context, maxlevels, level):
        return list(super().format(object, context, maxlevels, level))


print(ListFormat().pformat([1, {"a": 2}]))
for result in [(1, 2), ("a", True, False, 4)]:
    class BadFormat(pprint.PrettyPrinter):
        def format(self, object, context, maxlevels, level, result=result):
            return result
    try:
        BadFormat().pformat([1])
    except ValueError as exc:
        print("ValueError:", exc)


class IntRepr(pprint.PrettyPrinter):
    def format(self, object, context, maxlevels, level):
        if object == 1:
            return 1, True, False
        return super().format(object, context, maxlevels, level)


try:
    IntRepr().pformat([1, 2])
except TypeError as exc:
    print("TypeError:", exc)
print(IntRepr().pformat({1: 2}))


class Text(str):
    pass


class Blob(bytes):
    pass


class Buffer(bytearray):
    pass


print(pprint.pformat(Text("word " * 30), width=30))
print(pprint.pformat(Blob(b"abcdefgh" * 10), width=30))
print(pprint.pformat(Buffer(b"abcdefgh" * 10), width=30))
print(pprint.pformat([Text("x"), Blob(b"y")]))

ns_rec = types.SimpleNamespace(a=1)
ns_rec.me = ns_rec
ns_rec.long = "x" * 80
print(norm(pprint.pformat(ns_rec)))


class EmptyRepr:
    def __repr__(self):
        return ""


print(repr(pprint.isreadable(EmptyRepr())), repr(pprint.isreadable([EmptyRepr()])),
      repr(pprint.isreadable({1: EmptyRepr()})),
      repr(pprint.PrettyPrinter().isreadable(EmptyRepr())))

print(pprint.pformat(list(range(5)), width=2 ** 63 - 1))
print(pprint.pformat(list(range(5)), width=10 ** 30))
print(pprint.pformat(list(range(5)), width=1))
print(pprint.pformat("a b c d", width=1))
print(pprint.pformat(("abc def ghi",), width=3))
print(pprint.pformat([[[1]]], depth=1.5), pprint.pformat([[[1]]], depth=True))
mutated = pprint.PrettyPrinter()
mutated._width = 10
mutated._indent_per_level = 3
print(mutated.pformat(list(range(5))))
print(pprint.saferepr(10 ** 50), pprint.pformat(-10 ** 25, underscore_numbers=True))

# More than 64 elements (merge path) and a small inconsistent mixed-type
# order (CPython's binary insertion sort, reproduced comparison for
# comparison).
print(pprint.pformat(set([i * 0.5 for i in range(80)] + list(range(70))),
                     width=60, compact=True))
print(pprint.pformat({(i * 37) % 101: i for i in range(100)}, compact=True,
                     width=70))
print(pprint.pformat({frozenset(): 1, 1: 2, 1.5: 3, 0: 4, 2.5: 5}, width=5))


class Box:
    def __init__(self, v):
        self.v = v

    def __repr__(self):
        return "Box(%r)" % (self.v,)


def _pprint_box(self, object, stream, indent, allowance, context, level):
    stream.write("Box(")
    self._format(object.v, stream, indent + 4, allowance + 1, context, level)
    stream.write(")")


pprint.PrettyPrinter._dispatch[Box.__repr__] = _pprint_box
print(pprint.pformat(Box(list(range(30))), width=30))
del pprint.PrettyPrinter._dispatch[Box.__repr__]
print(pprint.pformat(Box(list(range(30))), width=30))


class Boom:
    def __repr__(self):
        raise RuntimeError("boom")


try:
    pprint.pformat([Boom()])
except RuntimeError as exc:
    print("RuntimeError:", exc)

print(pprint.pformat(collections.Counter({"x" * 20: 3, "y" * 20: 2}),
                     indent=4, width=30))
print(pprint.pformat(collections.defaultdict(collections.deque, {
    "q": collections.deque([1, 2] * 15, maxlen=50)}), width=40))
print(pprint.pformat([collections.OrderedDict(a=list(range(20)))], width=40,
                     indent=3))

direct = pprint.PrettyPrinter()
ctx = {}
print(direct._safe_repr([1, 2], ctx, None, 0), ctx)
seen = [1]
print(norm(str(direct._safe_repr(seen, {id(seen): 1}, None, 0))))
print(direct.format({"a": 1}, {}, None, 0))
for call in [lambda s: direct._format([1, 2], s, 0, 0, {}, 0),
             lambda s: direct._pprint_list(list(range(30)), s, 0, 0, {}, 1),
             lambda s: direct._format_items([1, 2, 3], s, 0, 0, {}, 1),
             lambda s: direct._format_dict_items([("a", 1), ("b", 2)], s, 0,
                                                 0, {}, 1),
             lambda s: direct._pprint_str("ab cd " * 20, s, 0, 0, {}, 1),
             lambda s: direct._pprint_bytes(b"ab" * 50, s, 0, 0, {}, 2)]:
    out = io.StringIO()
    call(out)
    print(repr(out.getvalue()))
print(direct._repr("x", {}, 0))
print(list(pprint._wrap_bytes_repr(b"abcdefghijklmnop", 10, 2)))

pprint.pp([3, {"b": 1, "a": 2}], width=10)
pprint.pp({"b": 1, "a": 2}, None, 1, 80, None, sort_dicts=True)
saved_stdout = sys.stdout
captured = io.StringIO()
sys.stdout = captured
late = pprint.PrettyPrinter()
sys.stdout = saved_stdout
late.pprint([1, 2])
print(repr(captured.getvalue()))
silent = pprint.PrettyPrinter()
silent._stream = None
silent.pprint([1])

# ---------------------------------------------------------------------------
# Validation
# ---------------------------------------------------------------------------
for kwargs in [{"indent": -1}, {"depth": 0}, {"depth": -2}, {"width": 0}]:
    try:
        pprint.PrettyPrinter(**kwargs)
    except ValueError as exc:
        print("ValueError:", exc)
for args in [(), (1, 2, 3, 4, 5)]:
    try:
        pprint.pformat(*args)
    except TypeError as exc:
        print("TypeError:", exc)
try:
    pprint.pp()
except TypeError as exc:
    print("TypeError:", exc)
try:
    pprint.pp(1, object=2)
except TypeError as exc:
    print("TypeError:", exc)
try:
    pprint.PrettyPrinter(bogus=1)
except TypeError as exc:
    print("TypeError:", exc)
try:
    pprint.PrettyPrinter(indent="x")
except ValueError as exc:
    print("ValueError:", exc)
print(pprint.PrettyPrinter(indent="2", width=50.9)._width)
print(pprint.pformat([1, 2, 3], width=-5))
print("pprint native ok")
