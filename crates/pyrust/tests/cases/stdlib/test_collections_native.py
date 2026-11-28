# CPython 3.12.3 parity for the 100% native `collections` (issue #3500):
# namedtuple / _tuplegetter, Counter, OrderedDict, ChainMap, UserDict,
# UserList, UserString, deque, defaultdict and the module namespace.

import collections
import collections.abc
import copy
import pickle
from collections import (
    ChainMap,
    Counter,
    OrderedDict,
    UserDict,
    UserList,
    UserString,
    defaultdict,
    deque,
    namedtuple,
)


def show(label, fn):
    try:
        print(label, repr(fn()))
    except Exception as exc:
        print(label, "!", type(exc).__name__, exc)


# ── Module namespace ─────────────────────────────────────────────────────────

print(collections.__all__)
print(collections.__doc__.splitlines()[0])
print(collections.__name__, collections.abc.__name__)
print(collections.abc is collections._collections_abc or collections.abc.Mapping is collections._collections_abc.Mapping)
for name in ["deque", "defaultdict", "OrderedDict", "Counter", "ChainMap",
             "UserDict", "UserList", "UserString", "_tuplegetter"]:
    cls = getattr(collections, name)
    print(name, cls.__module__, cls.__qualname__, cls.__name__)
print(callable(collections.namedtuple), collections.namedtuple.__name__)
print(collections._chain is __import__("itertools").chain)
print(collections._sys is __import__("sys"))
print(all(name in dir(collections) for name in collections.__all__))
print(OrderedDict.__doc__)
print(UserList.__doc__, UserDict.__doc__, UserString.__doc__)
print(ChainMap.__doc__.split("\n")[0])
print(Counter.__doc__.split("\n")[0])

# ── namedtuple ───────────────────────────────────────────────────────────────

Point = namedtuple("Point", "x y")
print(Point, Point.__name__, Point.__qualname__, Point.__module__, Point.__doc__)
print(Point._fields, Point._field_defaults, Point.__match_args__, Point.__slots__)
print(Point._fields is Point.__match_args__)
print(Point.__mro__)
p = Point(11, y=22)
print(p, p[0] + p[1], p.x + p.y, len(p), tuple(p), list(p))
x, y = p
print(x, y, p == (11, 22), p == Point(11, 22), hash(p) == hash((11, 22)))
print(isinstance(p, tuple), type(p).__name__, type(p) is Point)
print(p._asdict(), type(p._asdict()).__name__)
print(p._replace(x=100), p._replace(), p._replace(y=1, x=2))
print(Point._make([1, 2]), Point._make(iter("ab")), Point._make(range(2)))
print(p.__getnewargs__(), type(p.__getnewargs__()).__name__)
print(Point(**p._asdict()))
print(repr(Point(Point(1, 2), [3])))
print(Point.__new__.__qualname__, Point.__new__.__name__, Point.__new__.__doc__)
print(type(Point.x).__name__, Point.x.__doc__, Point.y.__doc__)
print(list(vars(Point)))

show("too many args", lambda: Point(1, 2, 3))
show("missing arg", lambda: Point(1))
show("missing both", lambda: Point())
show("dup arg", lambda: Point(1, x=2))
show("unknown kw", lambda: Point(1, 2, z=3))
show("_make short", lambda: Point._make([1]))
show("_make long", lambda: Point._make([1, 2, 3]))
show("_replace bad", lambda: p._replace(z=1))
show("_replace bad2", lambda: p._replace(x=1, z=1, w=2))
show("setattr field", lambda: setattr(p, "x", 5))
show("delattr field", lambda: delattr(p, "x"))
show("setattr other", lambda: setattr(p, "other", 5))

# Field name forms.
print(namedtuple("A", "a, b,c   d")._fields)
print(namedtuple("A", ["a", "b"])._fields, namedtuple("A", ("a",))._fields)
print(namedtuple("A", "")._fields, namedtuple("A", [])())
print(namedtuple("A", iter(["q", "r"]))._fields)
Single = namedtuple("Single", "only")
print(Single.__doc__, Single(1), Single.__new__.__doc__)
Empty = namedtuple("Empty", [])
print(Empty(), Empty.__doc__, Empty._make([]))
show("empty extra", lambda: Empty(1))

# Validation.
show("bad identifier", lambda: namedtuple("A", "a 1b"))
show("keyword", lambda: namedtuple("A", "a class"))
show("type keyword", lambda: namedtuple("def", "a"))
show("bad typename", lambda: namedtuple("1A", "a"))
show("underscore", lambda: namedtuple("A", "a _b"))
show("duplicate", lambda: namedtuple("A", "a b a"))
show("too many defaults", lambda: namedtuple("A", "a", defaults=(1, 2)))
show("non-iterable defaults", lambda: namedtuple("A", "a", defaults=1))
show("non-str field", lambda: namedtuple("A", [1, 2]))
show("positional rename", lambda: namedtuple("A", "a", True))
print(namedtuple(b"Bytes".decode(), "a").__name__)
print(namedtuple("A", ["a", "match", "case"])._fields)

# rename=True.
R = namedtuple("R", ["abc", "def", "ghi", "abc", "_x", "1y", "ok"], rename=True)
print(R._fields)
print(namedtuple("R2", "a a a", rename=True)._fields)
print(namedtuple("R3", ["_", "__", "class", "x"], rename=True)._fields)

# defaults.
D = namedtuple("D", "a b c", defaults=[10, 20])
print(D._field_defaults, D(1), D(1, 2), D(1, 2, 3), D(a=0, c=5))
print(D.__new__.__defaults__)
show("D missing", lambda: D())
show("D too many", lambda: D(1, 2, 3, 4))
D2 = namedtuple("D2", "a b", defaults=iter([None]))
print(D2._field_defaults, D2(0))
D3 = namedtuple("D3", "a b", defaults=())
print(D3._field_defaults)
show("D3 missing", lambda: D3(1))
shared = []
D4 = namedtuple("D4", "items", defaults=[shared])
print(D4().items is shared, D4(items=[1]).items)
print(namedtuple("D5", "a b", defaults=[float("nan")])(1))

# module=.
print(namedtuple("M", "a", module="some.module").__module__)
print(namedtuple("M", "a").__module__)
print(namedtuple("M", "a", module=None).__module__)

# Subclassing.
class Point3(namedtuple("Point3Base", "x y z")):
    __slots__ = ()

    @property
    def norm1(self):
        return abs(self.x) + abs(self.y) + abs(self.z)

    def __repr__(self):
        return "<" + super().__repr__() + ">"

q = Point3(1, -2, 3)
print(q, q.norm1, q._replace(z=0), type(q._replace(z=0)).__name__)
print(Point3._make([4, 5, 6]), type(Point3._make([4, 5, 6])).__name__)
print(q._asdict(), Point3.__mro__[1].__name__, Point3._fields)
show("subclass arity", lambda: Point3(1))


class WithNew(namedtuple("WithNew", "a b")):
    def __new__(cls, a, b=7):
        return super().__new__(cls, a, b)


print(WithNew(1), WithNew(1, 2), WithNew._make([3, 4]))


class WithDict(namedtuple("WithDict", "a")):
    pass


w = WithDict(1)
w.extra = 2
print(w, w.extra, vars(w))

# Pattern matching uses __match_args__.
match Point(3, 4):
    case Point(x, y):
        print("matched", x, y)

# copy / pickle round trips (classes defined at module level).
print(copy.copy(p), copy.deepcopy(p), copy.copy(p) == p)
for proto in range(2, pickle.HIGHEST_PROTOCOL + 1):
    r = pickle.loads(pickle.dumps(p, proto))
    print(proto, r, type(r) is Point)
print(pickle.loads(pickle.dumps(Point3(1, 2, 3))))

# _tuplegetter.
tg = collections._tuplegetter(1, "second")
print(tg.__doc__, tg.__get__((5, 6, 7)), tg.__get__(None, tuple) is tg)
show("tg index", lambda: collections._tuplegetter(5, None).__get__((1,)))
show("tg type", lambda: tg.__get__([1, 2]))
show("tg args", lambda: collections._tuplegetter(1))
show("tg set", lambda: tg.__set__((1, 2), 3))
show("tg delete", lambda: tg.__delete__((1, 2)))
print(tg.__reduce__()[0] is collections._tuplegetter, tg.__reduce__()[1])
Point.x.__doc__ = "the x coordinate"
print(Point.x.__doc__)
show("tg subclass", lambda: type("Sub", (collections._tuplegetter,), {}))
show("tg attr", lambda: setattr(Point.y, "other", 1))


# Field reads stay correct when the class changes under a warm call site.
def read_x(obj):
    return obj.x


Patched = namedtuple("Patched", "x y")
pp = Patched(1, 2)
print([read_x(pp) for _ in range(3)], read_x(Patched(3, 4)))
print(read_x(type("SubPatched", (Patched,), {})(5, 6)))
Patched.x = property(lambda self: "patched")
print(read_x(pp), read_x(pp))
del Patched.x
show("deleted field", lambda: read_x(pp))
OutOfRange = type("OutOfRange", (tuple,), {"x": collections._tuplegetter(5, None)})
oor = tuple.__new__(OutOfRange, (1,))
show("out of range", lambda: read_x(oor))
show("out of range again", lambda: read_x(oor))

# ── Counter ──────────────────────────────────────────────────────────────────

c = Counter("abracadabra")
print(c, c.most_common(), c.most_common(2), c.most_common(0))
print(sorted(c.elements()), c.total(), c["a"], c["z"], "z" in c)
print(Counter(), Counter({"a": 4, "b": 2}), Counter(a=4, b=2), Counter("aab", b=5))
print(Counter.__missing__(c, "q"), c.__reduce__())
c.update("aaz")
c.update({"b": 10})
c.update(Counter(x=1), y=2)
print(c)
c.subtract("abc")
c.subtract({"z": 5}, r=1)
print(c)
del c["missing"]
del c["a"]
print(c, "a" in c, c["a"])
print(Counter("aab") + Counter("bcc"), Counter("abbb") - Counter("bccd"))
print(Counter("abbb") | Counter("bcc"), Counter("abbb") & Counter("bcc"))
print(+Counter(a=1, b=0, c=-2), -Counter(a=1, b=0, c=-2))
c1 = Counter(a=3, b=1)
c1 += Counter(b=-1, c=2)
print(c1)
c1 -= Counter(a=1)
print(c1)
c1 |= Counter(a=5, d=1)
print(c1)
c1 &= Counter(a=4, c=1)
print(c1)
print(Counter(a=1) <= Counter(a=2), Counter(a=2) <= Counter(a=1))
print(Counter(a=1) < Counter(a=1), Counter(a=1) < Counter(a=1, b=1))
print(Counter(a=2) >= Counter(a=1), Counter(a=1) > Counter(a=1))
print(Counter(a=1, b=0) == Counter(a=1), Counter(a=1) != Counter(a=2))
print(Counter(a=1) == {"a": 1}, {"a": 1} == Counter(a=1), Counter(a=1, b=0) == {"a": 1})
show("Counter fromkeys", lambda: Counter.fromkeys("abc"))
show("Counter < dict", lambda: Counter(a=1) < {"a": 2})
print(repr(Counter({"x": 1.5, "y": 3})), repr(Counter({"a": "s", "b": 1})))
print(copy.copy(Counter("aab")), pickle.loads(pickle.dumps(Counter("aab"))))
print(type(Counter("ab").copy()).__name__, Counter("ab").copy())


class SubCounter(Counter):
    def __missing__(self, key):
        return -1


sc = SubCounter("ab")
print(sc["a"], sc["zz"], type(sc + sc).__name__, type(sc.copy()).__name__)

# ── OrderedDict ──────────────────────────────────────────────────────────────

od = OrderedDict([("a", 1), ("b", 2), ("c", 3)])
print(od, list(od), list(reversed(od)), list(od.keys()), list(od.values()))
print(list(reversed(od.keys())), list(reversed(od.items())), list(reversed(od.values())))
od.move_to_end("a")
print(list(od), repr(od))
od.move_to_end("a", last=False)
print(list(od))
od.move_to_end("b", False)
print(list(od))
show("move_to_end missing", lambda: od.move_to_end("zz"))
show("move_to_end no args", lambda: od.move_to_end())
print(od.popitem(), od.popitem(last=False), od)
show("popitem empty", lambda: OrderedDict().popitem())
show("popitem kw", lambda: OrderedDict(a=1).popitem(last=True))
print(OrderedDict(a=1, b=2) == OrderedDict(b=2, a=1))
print(OrderedDict(a=1, b=2) != OrderedDict(b=2, a=1))
print(OrderedDict(a=1, b=2) == {"b": 2, "a": 1}, {"b": 2, "a": 1} == OrderedDict(a=1, b=2))
print(OrderedDict(a=1, b=2) == OrderedDict(a=1, b=2), OrderedDict(a=1) == OrderedDict(a=2))
print(OrderedDict(a=1).__eq__(5), OrderedDict(a=1) == [("a", 1)])
print(OrderedDict.fromkeys("abc"), OrderedDict.fromkeys("ab", 0))
o2 = OrderedDict(x=1, y=2)
print(o2.copy(), o2.copy() is o2, o2 | {"z": 3}, {"z": 3} | o2, o2 | o2)
o2 |= [("w", 4)]
print(o2)
show("or non-dict", lambda: OrderedDict() | [1])
print(o2.__reduce__()[:4], list(o2.__reduce__()[4]))
o2.attr = "kept"
print(o2.__reduce__()[2])
print(copy.copy(o2), copy.deepcopy(o2), pickle.loads(pickle.dumps(o2)))
print(copy.copy(o2).attr, pickle.loads(pickle.dumps(o2)).attr)
show("init too many", lambda: OrderedDict(1, 2))
show("update too many", lambda: OrderedDict().update(1, 2))
print(OrderedDict([("k", 1)], z=2), OrderedDict({"a": 1}.items()))
show("bad pair", lambda: OrderedDict([(1,)]))
show("bad pair2", lambda: OrderedDict([(1, 2, 3)]))
upd = OrderedDict()
upd.update({"b": 1}, a=2)
upd.update([("c", 3)])
upd.update(UserDict(d=4))
print(upd, upd.setdefault("e", 5), upd.pop("b"), upd)
rec = OrderedDict(a=1)
rec["self"] = rec
print(repr(rec), repr(OrderedDict()), repr(OrderedDict(a=OrderedDict(b=1))))
print(OrderedDict[str, int], OrderedDict.__mro__)
show("hash", lambda: hash(OrderedDict()))
show("iter mutated", lambda: [od2 for od2 in [OrderedDict(a=1)] for _ in od2 if od2.__setitem__("z", 1)])


class SubOD(OrderedDict):
    def __setitem__(self, key, value):
        super().__setitem__(key, value * 2)


s = SubOD(a=1)
s.update(b=2)
s |= {"c": 3}
print(s, s.copy(), s | {"d": 1}, {"d": 1} | s, type(s.copy()).__name__)
print(SubOD.fromkeys("xy", 1), SubOD(a=1) == OrderedDict(a=2))


class LastUpdatedOrderedDict(OrderedDict):
    def __setitem__(self, key, value):
        super().__setitem__(key, value)
        self.move_to_end(key)


lu = LastUpdatedOrderedDict(a=1, b=2)
lu["a"] = 3
print(lu)

# ── ChainMap ─────────────────────────────────────────────────────────────────

base = {"a": 1, "b": 2}
over = {"b": 20, "c": 30}
cm = ChainMap(over, base)
print(cm, cm.maps, cm["a"], cm["b"], cm.get("c"), cm.get("zz", "dflt"))
print(len(cm), list(cm), list(cm.keys()), list(cm.items()), list(cm.values()))
print("a" in cm, "zz" in cm, bool(cm), bool(ChainMap()), bool(ChainMap({}, {})))
print(ChainMap(), ChainMap().maps, ChainMap({}).maps)
show("missing", lambda: cm["zz"])
cm["d"] = 4
print(over, base)
del cm["d"]
show("del missing first", lambda: cm.__delitem__("a"))
child = cm.new_child()
print(child, child.parents, child.parents.parents)
child2 = cm.new_child({"x": 1}, y=2)
print(child2.maps[0], cm.new_child(z=9).maps[0])
print(cm.copy(), cm.copy().maps[1] is base, copy.copy(cm).maps[0] is over)
pc = ChainMap({"k": 1, "j": 2}, {"m": 3})
print(pc.pop("j"), pc.pop("m", "default"), pc.popitem())
show("pop missing", lambda: pc.pop("m"))
show("popitem empty", lambda: ChainMap({}, {"a": 1}).popitem())
pc.clear()
print(pc)
print(ChainMap({"a": 1}) | {"b": 2}, {"b": 2} | ChainMap({"a": 1}, {"c": 3}))
cm2 = ChainMap({"a": 1})
cm2 |= {"q": 5}
print(cm2, ChainMap.fromkeys("ab"), ChainMap.fromkeys("ab", 0))
show("or list", lambda: ChainMap() | [])
print(isinstance(cm, collections.abc.MutableMapping), isinstance(cm, dict))
print(ChainMap.__mro__)
cm3 = ChainMap()
cm3["self"] = cm3
print(repr(cm3))
dd_chain = ChainMap(defaultdict(int), {"a": 1})
print(dd_chain["a"], dd_chain["new"])
print(cm == {"a": 1, "b": 20, "c": 30}, cm.pop("b"), cm)
print(ChainMap[str, int])


class DefaultChain(ChainMap):
    def __missing__(self, key):
        return f"no {key}"


print(DefaultChain({"a": 1})["zz"], type(DefaultChain().new_child()).__name__)

# ── UserDict ─────────────────────────────────────────────────────────────────

ud = UserDict(dict=1)
print(ud, ud.data, ud["dict"])
ud = UserDict({"a": 1}, b=2)
print(ud, len(ud), ud["a"], ud.get("zz"), ud.get("a", 0), "a" in ud, list(ud))
ud["c"] = 3
del ud["a"]
print(ud, ud.keys(), list(ud.items()), list(ud.values()))
show("missing key", lambda: ud["zz"])
show("del missing", lambda: ud.__delitem__("zz"))
show("positional-only", lambda: UserDict({"a": 1}, {"b": 2}))
print(ud.pop("b"), ud.setdefault("x", 9), ud, ud.popitem(), ud)
ud.update({"m": 1}, n=2)
print(ud, ud == {"c": 3, "m": 1, "n": 2}, ud == UserDict(ud))
print(ud | {"o": 3}, {"o": 3} | ud, ud | UserDict(p=4), type(ud | {}).__name__)
ud |= {"q": 5}
print(ud)
show("or list", lambda: ud | [])
print(ud.copy(), type(ud.copy()).__name__, ud.copy().data is ud.data)
print(copy.copy(ud), copy.copy(ud).data is ud.data, copy.deepcopy(ud))
print(UserDict.fromkeys("ab"), UserDict.fromkeys("ab", 1))
print(isinstance(ud, collections.abc.MutableMapping), isinstance(ud, dict))
print(UserDict.__mro__)
print(UserDict[str, int])


class Missing(UserDict):
    def __missing__(self, key):
        return key * 2


m = Missing(a=1)
print(m["a"], m["b"], m.get("b"), "b" in m)


class Tracking(UserDict):
    def __init__(self, *args, **kwargs):
        self.log = []
        super().__init__(*args, **kwargs)

    def __setitem__(self, key, value):
        self.log.append(key)
        super().__setitem__(key, value)


t = Tracking({"a": 1}, b=2)
t2 = t.copy()
print(t, t.log, t2, type(t2).__name__, t2.log, t2.data is t.data)
print(pickle.loads(pickle.dumps(UserDict(a=1))))

# ── UserList ─────────────────────────────────────────────────────────────────

ul = UserList([3, 1, 2])
print(ul, ul.data, len(ul), ul[0], ul[-1], ul[1:], type(ul[1:]).__name__)
print(UserList(), UserList((1, 2)), UserList(UserList([5])), UserList("ab"))
print(ul == [3, 1, 2], ul == UserList([3, 1, 2]), ul != [1], ul < [4], ul <= [3, 1, 2])
print(ul > [3], ul >= UserList([3, 1, 3]), 1 in ul, 9 in ul)
print(ul + [4], [0] + ul, ul + UserList([7]), ul + (8,), (9,) + ul if False else None)
print(ul * 2, 2 * ul, type(ul * 2).__name__)
ul2 = UserList([1])
ul2 += [2]
ul2 += UserList([3])
ul2 += (4,)
ul2 *= 2
print(ul2)
ul.append(5)
ul.insert(0, 0)
ul.extend([6, 7])
ul.extend(UserList([8]))
print(ul, ul.pop(), ul.pop(0), ul.count(1), ul.index(5), ul.index(2, 1))
ul.remove(5)
ul.reverse()
print(ul)
ul.sort()
print(ul)
ul.sort(key=lambda v: -v, reverse=False)
print(ul)
ul.sort(reverse=True)
print(ul)
ul[0] = 100
ul[1:3] = [200]
del ul[-1]
print(ul, ul.copy(), type(ul.copy()).__name__, copy.copy(ul), copy.copy(ul).data is ul.data)
ul.clear()
print(ul, list(reversed(UserList([1, 2]))), list(iter(UserList([1, 2]))))
show("index missing", lambda: UserList([1]).index(9))
show("remove missing", lambda: UserList([1]).remove(9))
show("pop empty", lambda: UserList().pop())
show("append arity", lambda: UserList().append())
show("hash", lambda: hash(UserList()))
show("cmp", lambda: UserList([1]) < 5)
print(isinstance(ul, collections.abc.MutableSequence), isinstance(ul, list))
print(UserList.__mro__, UserList.__rmul__ is UserList.__mul__)
print(UserList[int], pickle.loads(pickle.dumps(UserList([1, 2]))))


class MyList(UserList):
    pass


ml = MyList([1, 2, 3])
print(type(ml[:2]).__name__, type(ml + [1]).__name__, type(ml * 2).__name__, type(ml.copy()).__name__)

# ── UserString ───────────────────────────────────────────────────────────────

us = UserString("Hello, World")
print(us, repr(us), str(us), len(us), us.data, type(us.data).__name__)
print(UserString(42), UserString(UserString("x")), UserString(["a"]))
print(us[0], type(us[0]).__name__, us[1:5], us[::-1], us[-1])
print("World" in us, UserString("ell") in us, "xyz" in us)
print(us == "Hello, World", us == UserString("Hello, World"), us != "x")
print(us < "J", us <= UserString("Hello, World"), us > "A", us >= "Z")
print(us + "!", "> " + us, us + UserString("?"), us + 5, type(us + "!").__name__)
print(us * 2, 2 * us, UserString("%s-%d") % ("a", 3), "<%s>" % UserString("t"))
print(UserString("%(k)s") % {"k": "v"}, type(UserString("%s") % "x").__name__)
print(int(UserString("12")), float(UserString("1.5")), complex(UserString("1+2j")))
print(hash(us) == hash("Hello, World"), us.__getnewargs__())
print(us.capitalize(), us.casefold(), us.center(20, "*"), us.center(16))
print(us.count("l"), us.count(UserString("o")), us.count("l", 5), us.count("l", 0, 4))
print(us.encode(), us.encode("utf-16-le"), us.encode(None, None), us.encode(errors="ignore"))
print(us.endswith("World"), us.endswith(("x", "d")), us.startswith("Hell"), us.startswith("W", 7))
print(UserString("a\tb").expandtabs(), UserString("a\tb").expandtabs(2))
print(us.find("o"), us.find(UserString("o"), 5), us.rfind("o"), us.rfind(UserString("l")))
print(us.index("W"), us.rindex("l"), UserString("{0}-{x}").format(1, x=2))
print(UserString("{a}").format_map({"a": 5}))
show("index missing", lambda: us.index("zz"))
show("rindex missing", lambda: us.rindex("zz"))
print(UserString("abc").isalpha(), UserString("a1").isalnum(), UserString("é").isascii())
print(UserString("12").isdecimal(), UserString("12").isdigit(), UserString("x_1").isidentifier())
print(UserString("ab").islower(), UserString("½").isnumeric(), UserString("\n").isprintable())
print(UserString("  ").isspace(), UserString("Ab Cd").istitle(), UserString("AB").isupper())
print(UserString(", ").join(["a", "b"]), us.ljust(15, "."), us.rjust(15), us.lower(), us.upper())
print(UserString("  x  ").lstrip(), UserString("xxyxx").lstrip("x"), UserString("  x  ").rstrip())
print(UserString("  x  ").strip(), UserString("abca").strip("a"), us.swapcase(), us.title())
print(us.partition(", "), us.rpartition("o"), us.replace("l", "L"), us.replace("l", "L", 1))
print(us.replace(UserString("World"), UserString("There")))
print(us.split(), us.split(", "), us.rsplit("o", 1), UserString("a\nb\r\nc").splitlines())
print(UserString("a\nb").splitlines(True), UserString("a b c").split(maxsplit=1))
print(UserString("prefix-x").removeprefix("prefix-"), UserString("x.py").removesuffix(UserString(".py")))
print(UserString("abc").translate(UserString.maketrans("ab", "AB")), UserString("12").zfill(5))
print(UserString.maketrans is str.maketrans, UserString.__rmul__ is UserString.__mul__)
print(type(us.upper()).__name__, type(us.split()[0]).__name__, type(us.find("o")).__name__)
print(list(UserString("ab")), [type(ch).__name__ for ch in UserString("ab")])
print(list(reversed(UserString("ab"))), UserString("aba").index("a", 1))
print(isinstance(us, collections.abc.Sequence), isinstance(us, str))
print(UserString.__mro__)
print(sorted([UserString("b"), UserString("a")]), {UserString("k"): 1}["k"])
print(copy.copy(us), pickle.loads(pickle.dumps(us)), type(copy.copy(us)).__name__)
show("removeprefix kw", lambda: us.removeprefix(prefix="H"))
show("center arity", lambda: us.center())
show("int bad", lambda: int(UserString("x")))


class MyStr(UserString):
    pass


ms = MyStr("hi")
print(type(ms.upper()).__name__, type(ms[0]).__name__, type(ms + "x").__name__, ms.upper())

# ── deque / defaultdict ──────────────────────────────────────────────────────

dq = deque([1, 2, 3], maxlen=5)
dq.appendleft(0)
dq.extend([4, 5])
print(dq, dq.maxlen, list(reversed(dq)), dq.popleft(), dq.pop(), dq)
dq.rotate(2)
print(dq, dq.count(2), dq.index(2), isinstance(dq, collections.abc.MutableSequence))
print(deque[int], type(iter(deque())) is collections._deque_iterator)
dd = defaultdict(list)
dd["a"].append(1)
dd["b"]
print(dd, dd.default_factory, dict(dd), dd.copy(), isinstance(dd, dict))
print(defaultdict(int, a=1)["z"], repr(defaultdict(None)), defaultdict[str, int])
show("dd missing", lambda: defaultdict()["k"])
