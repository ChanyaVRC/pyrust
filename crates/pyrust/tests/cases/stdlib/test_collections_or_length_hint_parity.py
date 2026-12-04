# Parity (#3779): defaultdict `|` keeps the class and default_factory, and
# operator.length_hint / __length_hint__ work for itertools.repeat.
import collections
import itertools
import operator
import types


def show(name, thunk):
    try:
        value = thunk()
    except Exception as exc:
        print(name, type(exc).__name__, exc)
    else:
        print(name, type(value).__name__, repr(value))


# ---- M33: defaultdict | dict --------------------------------------------
d1 = collections.defaultdict(int, a=1)
d2 = collections.defaultdict(list, a=2, c=3)
show("dd|dict", lambda: d1 | {"b": 2})
r = d1 | {"b": 2}
print(r.default_factory, dict(r), r is d1, r["zz"], d1)
show("dict|dd", lambda: {"b": 2} | d1)
print(({"b": 2} | d1).default_factory)
show("dd|dd", lambda: d1 | d2)
print((d1 | d2).default_factory, (d2 | d1).default_factory)
show("none factory", lambda: collections.defaultdict(None, a=1) | {"b": 2})
show("right wins", lambda: {"a": 1} | collections.defaultdict(int, a=2))
show("dd|int", lambda: d1 | 123)
show("int|dd", lambda: 123 | d1)
show("dd|list", lambda: d1 | [("c", 3)])
show("dd|None", lambda: d1 | None)
show("dd|str", lambda: d1 | "ab")
for other in ([("c", 3)], None, 5, [1], {"k": 1}, collections.OrderedDict(k=1),
              collections.Counter("a")):
    show("__or__", lambda other=other: d1.__or__(other))
    show("__ror__", lambda other=other: d1.__ror__(other))
x = collections.defaultdict(int, a=1)
y = x
x |= {"b": 2}
x |= [("c", 3)]
print(x is y, x, x.default_factory)

a = collections.defaultdict(int, a=1, b=2)
r = a | {"b": 9, "c": 3}
r["z"]
print(a, r)

tuple_key = collections.defaultdict(int)
tuple_key[(1, 2)] = 1
print(tuple_key | {(1, 2): 5})
print(collections.defaultdict(int, b=2) | collections.defaultdict(None))


class MyDD(collections.defaultdict):
    pass


show("MyDD|dict", lambda: MyDD(int) | {"a": 1})
show("dict|MyDD", lambda: {"a": 1} | MyDD(int))
show("dd|MyDD", lambda: collections.defaultdict(list, z=3) | MyDD(int, x=1))
show("MyDD|dd", lambda: MyDD(int, x=1) | collections.defaultdict(list, z=3))


class DD(collections.defaultdict):
    def __init__(self, *a, **k):
        print("init", a, k)
        super().__init__(*a, **k)


dd = DD(int, x=1)
show("DD|dict", lambda: dd | {"y": 2})
show("dict|DD", lambda: {"y": 2} | dd)
dd |= {"q": 1}
print(type(dd).__name__, dd)


class MyDict(dict):
    pass


show("MyDict|dict", lambda: MyDict(a=1) | {"b": 1})

# Other mappings that share the dict `|` protocol.
od = collections.OrderedDict
show("od|dict", lambda: od(a=1) | {"b": 2})
show("dict|od", lambda: {"b": 2} | od(a=1))
show("dd|od", lambda: d1 | od(b=2))
show("od|dd", lambda: od(b=2) | d1)
show("counter|counter", lambda: collections.Counter("aab") | collections.Counter("bcc"))
show("counter|dict", lambda: collections.Counter("aab") | {"a": 5})
show("dict|counter", lambda: {"a": 5} | collections.Counter("aab"))
show("counter|dd", lambda: collections.Counter(a=1) | collections.defaultdict(int, b=2))
show("dd|counter", lambda: collections.defaultdict(int, b=2) | collections.Counter(a=1))
show("chainmap|dict", lambda: collections.ChainMap({"a": 1}) | {"b": 2})
show("dict|chainmap", lambda: {"b": 2} | collections.ChainMap({"a": 1}))
show("dd|chainmap", lambda: d1 | collections.ChainMap({"c": 1}))
show("chainmap|dd", lambda: collections.ChainMap({"c": 1}) | d1)
show("userdict|dict", lambda: collections.UserDict(a=1) | {"b": 2})
show("dict|userdict", lambda: {"b": 2} | collections.UserDict(a=1))
show("dd|userdict", lambda: d1 | collections.UserDict(c=1))
show("userdict|dd", lambda: collections.UserDict(c=1) | d1)
show("dd|mappingproxy", lambda: d1 | types.MappingProxyType({"m": 1}))

# ---- L4: operator.length_hint / __length_hint__ --------------------------
rep = itertools.repeat(1, 4)
print(operator.length_hint(rep), rep.__length_hint__())
next(rep)
print(operator.length_hint(rep), rep.__length_hint__())
for _ in range(3):
    next(rep)
print(operator.length_hint(rep), rep.__length_hint__())
print(operator.length_hint(itertools.repeat(1, -5)), itertools.repeat(1, -5).__length_hint__())
print(itertools.repeat(1, 0).__length_hint__())
unbounded = itertools.repeat(1)
print(operator.length_hint(unbounded), operator.length_hint(unbounded, 99))
show("unbounded dunder", lambda: unbounded.__length_hint__())
next(unbounded)
show("unbounded dunder after next", lambda: unbounded.__length_hint__())
print(hasattr(unbounded, "__length_hint__"), "__length_hint__" in dir(unbounded))
print(callable(itertools.repeat.__length_hint__))
show("len(repeat)", lambda: len(itertools.repeat(1, 3)))
show("hint arg error", lambda: itertools.repeat(1, 2).__length_hint__(1))
show("bad default", lambda: operator.length_hint(unbounded, "x"))
show("float default", lambda: operator.length_hint(unbounded, 1.5))
show("big default", lambda: operator.length_hint(unbounded, 2**70))
show("neg default", lambda: operator.length_hint(unbounded, -3))
show("bool default", lambda: operator.length_hint(unbounded, True))
show("no args", lambda: operator.length_hint())
show("kw default", lambda: operator.length_hint(unbounded, default=3))
show("list", lambda: operator.length_hint([1, 2, 3]))
show("None", lambda: operator.length_hint(None, 9))
show("int", lambda: operator.length_hint(5, 9))


def hint_class(name, body):
    return type(name, (), {"__length_hint__": body})


class LenRaises:
    def __len__(self):
        raise TypeError("lenerr")

    def __length_hint__(self):
        return 7


class LenNegative:
    def __len__(self):
        return -1


class LenNotImplemented:
    def __len__(self):
        return NotImplemented


class LenHuge:
    def __len__(self):
        return 2**70


class HintNone:
    __length_hint__ = None


cases = {
    "five": hint_class("five", lambda self: 5),
    "notimpl": hint_class("notimpl", lambda self: NotImplemented),
    "str": hint_class("str", lambda self: "x"),
    "negative": hint_class("negative", lambda self: -1),
    "true": hint_class("true", lambda self: True),
    "huge": hint_class("huge", lambda self: 2**70),
    "typeerror": hint_class("typeerror", lambda self: (_ for _ in ()).throw(TypeError("boom"))),
    "keyerror": hint_class("keyerror", lambda self: (_ for _ in ()).throw(KeyError("k"))),
    "LenRaises": LenRaises,
    "LenNegative": LenNegative,
    "LenNotImplemented": LenNotImplemented,
    "LenHuge": LenHuge,
    "HintNone": HintNone,
}
for name, cls in cases.items():
    show("hint " + name, lambda cls=cls: operator.length_hint(cls(), 9))

# Sibling iterators.
its = {
    "list_it": iter([1, 2, 3]),
    "tuple_it": iter((1, 2)),
    "str_it": iter("abc"),
    "bytes_it": iter(b"ab"),
    "bytearray_it": iter(bytearray(b"abc")),
    "range_it": iter(range(5)),
    "set_it": iter({1, 2}),
    "frozenset_it": iter(frozenset([1, 2])),
    "dict_keys": iter({1: 2}),
    "dict_vals": iter({1: 2}.values()),
    "dict_items": iter({1: 2}.items()),
    "reversed": reversed([1, 2, 3]),
    "reversed_range": reversed(range(4)),
    "reversed_dict": reversed({1: 2}),
    "deque_it": iter(collections.deque([1, 2])),
    "deque_rev": reversed(collections.deque([1, 2])),
    "dd_it": iter(collections.defaultdict(int, a=1)),
    "odict_it": iter(collections.OrderedDict(a=1)),
    "islice": itertools.islice([1, 2, 3], 2),
    "map": map(str, [1]),
    "zip": zip([1], [2]),
    "enumerate": enumerate([1]),
    "filter": filter(None, [1]),
    "count": itertools.count(),
    "cycle": itertools.cycle([1]),
    "chain": itertools.chain([1]),
    "batched": itertools.batched([1, 2, 3], 2),
    "accumulate": itertools.accumulate([1, 2]),
    "product": itertools.product([1], [2]),
    "permutations": itertools.permutations([1, 2]),
    "combinations": itertools.combinations([1, 2, 3], 2),
    "compress": itertools.compress([1], [1]),
    "dropwhile": itertools.dropwhile(bool, [1]),
    "takewhile": itertools.takewhile(bool, [1]),
    "starmap": itertools.starmap(max, [(1, 2)]),
    "zip_longest": itertools.zip_longest([1], [2]),
    "pairwise": itertools.pairwise([1, 2, 3]),
    "groupby": itertools.groupby([1]),
    "tee": itertools.tee([1, 2])[0],
    "filterfalse": itertools.filterfalse(None, [1]),
    "genexpr": (x for x in [1]),
    "callable_it": iter(int, 1),
}
for name, it in its.items():
    print(name, operator.length_hint(it, -7), hasattr(it, "__length_hint__"))
    try:
        print("  dunder", it.__length_hint__())
    except Exception as exc:
        print("  dunder", type(exc).__name__, exc)
