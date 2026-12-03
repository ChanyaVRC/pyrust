import collections
import operator


def show(label, fn):
    try:
        print(label, repr(fn()))
    except BaseException as e:
        print(label, "raises", type(e).__name__, e)


# ---- N5: bound dict.__getitem__ honours __missing__ ----
class D(dict):
    def __missing__(self, k):
        return f"miss:{k}"


d = D()
f = d.__getitem__
print(d["a"])
print(dict.__getitem__(d, "a"))
print(d.__getitem__("a"))
print(f("a"))
print(getattr(d, "__getitem__")("a"))
print(operator.methodcaller("__getitem__", "a")(d))
print(operator.getitem(d, "a"))
d["x"] = 1
print(f("x"), d.__getitem__("x"), dict.__getitem__(d, "x"))
print("a" in d, d.get("a"), d.get("a", 5), len(d))
show("setdefault-missing", lambda: d.setdefault("q", 3))
show("pop-missing", lambda: d.pop("zz"))

show("defaultdict", lambda: collections.defaultdict(list).__getitem__("a"))
show("defaultdict-unbound", lambda: dict.__getitem__(collections.defaultdict(list), "a"))
show("Counter", lambda: collections.Counter().__getitem__("a"))
show("Counter-unbound", lambda: dict.__getitem__(collections.Counter(), "a"))
dd = collections.defaultdict(int)
g = dd.__getitem__
g("k")
print(sorted(dd.items()))
dd2 = collections.defaultdict(None)
show("defaultdict-none", lambda: dd2.__getitem__("a"))
show("OrderedDict-missing", lambda: collections.OrderedDict().__getitem__("a"))


class NoMissing(dict):
    pass


nm = NoMissing()
show("no-missing-bound", lambda: nm.__getitem__("a"))
show("no-missing-unbound", lambda: dict.__getitem__(nm, "a"))
show("no-missing-subscript", lambda: nm["a"])


class Boom(Exception):
    pass


class Raiser(dict):
    def __missing__(self, k):
        raise Boom(f"boom:{k}")


r = Raiser()
show("raiser-bound", lambda: r.__getitem__("a"))
show("raiser-unbound", lambda: dict.__getitem__(r, "a"))
show("raiser-subscript", lambda: r["a"])


class KeyErrRaiser(dict):
    def __missing__(self, k):
        raise KeyError("custom", k)


show("keyerr-raiser", lambda: KeyErrRaiser().__getitem__("a"))


class Base(dict):
    def __missing__(self, k):
        return ("base", k)


class Mid(Base):
    pass


class Leaf(Mid):
    pass


show("multilevel-bound", lambda: Leaf().__getitem__(1))
show("multilevel-unbound", lambda: dict.__getitem__(Leaf(), 1))

# dynamically attached / overridden on the class
nm2 = NoMissing()
bound_before = nm2.__getitem__
show("before-attach", lambda: bound_before("a"))
NoMissing.__missing__ = lambda self, k: ("dyn", k)
show("after-attach-old-bound", lambda: bound_before("a"))
show("after-attach-new-bound", lambda: nm2.__getitem__("a"))
show("after-attach-unbound", lambda: dict.__getitem__(nm2, "a"))
NoMissing.__missing__ = lambda self, k: ("dyn2", k)
show("after-override", lambda: bound_before("a"))
del NoMissing.__missing__
show("after-del", lambda: bound_before("a"))

# instance attribute __missing__ is ignored (type lookup only)
nm3 = NoMissing()
nm3.__missing__ = lambda k: ("inst", k)
show("instance-missing-bound", lambda: nm3.__getitem__("a"))
show("instance-missing-unbound", lambda: dict.__getitem__(nm3, "a"))
show("instance-missing-subscript", lambda: nm3["a"])


# overriding __getitem__ itself
class Over(dict):
    def __missing__(self, k):
        return f"over-miss:{k}"

    def __getitem__(self, k):
        return f"over-get:{k}"


o = Over()
print(o.__getitem__("a"))
print(o["a"])
print(dict.__getitem__(o, "a"))
o["z"] = 9
print(dict.__getitem__(o, "z"), o["z"])


class SuperOver(dict):
    def __missing__(self, k):
        return f"sm:{k}"

    def __getitem__(self, k):
        return "wrapped:" + str(super().__getitem__(k))


so = SuperOver()
print(so["a"], so.__getitem__("b"))

# __missing__ that is not callable / non-function descriptors
class StaticMissing(dict):
    __missing__ = staticmethod(lambda k: ("static", k))


show("staticmethod-missing", lambda: StaticMissing().__getitem__("a"))
show("staticmethod-missing-sub", lambda: StaticMissing()["a"])


class ClassMissing(dict):
    @classmethod
    def __missing__(cls, k):
        return (cls.__name__, k)


show("classmethod-missing", lambda: ClassMissing().__getitem__("a"))


class NoneMissing(dict):
    __missing__ = None


show("none-missing", lambda: NoneMissing().__getitem__("a"))
show("none-missing-sub", lambda: NoneMissing()["a"])


class Call:
    def __call__(self, k):
        return ("callobj", k)


class CallableMissing(dict):
    __missing__ = Call()


show("callable-obj-missing", lambda: CallableMissing().__getitem__("a"))

# unhashable key
show("unhashable-bound", lambda: D().__getitem__([]))
show("unhashable-unbound", lambda: dict.__getitem__(D(), []))

# arg count errors
show("noargs", lambda: D().__getitem__())
show("twoargs", lambda: D().__getitem__(1, 2))
show("exact-dict-missing", lambda: {}.__getitem__("a"))
show("exact-dict-bound-hit", lambda: {"a": 1}.__getitem__("a"))
fg = {"a": 1}.__getitem__
print(fg("a"))
show("exact-dict-bound-miss", lambda: fg("b"))

# __missing__ keeps working through the slot-wrapper repr / attribute
print(D.__getitem__ is dict.__getitem__)

# __missing__ inserts into self (memoizing)
class Memo(dict):
    def __missing__(self, k):
        v = k * 2
        self[k] = v
        return v


mm = Memo()
mf = mm.__getitem__
print(mf(2), mf(2), dict(mm))

# subclass of defaultdict
class DD(collections.defaultdict):
    pass


ddd = DD(list)
print(ddd.__getitem__("a"), dict.__getitem__(ddd, "b"))
print(sorted(ddd))

# UserDict-like: get / in / pop must not call __missing__
calls = []


class Tracker(dict):
    def __missing__(self, k):
        calls.append(k)
        return None


t = Tracker()
t.get("a")
"a" in t
t.pop("a", None)
t.setdefault("b", 1)
print(calls)
t.__getitem__("c")
dict.__getitem__(t, "d")
t["e"]
print(calls)


# ---- L11: dict.fromkeys on subclasses calls cls() and __setitem__ ----
class D2(dict):
    def __setitem__(self, k, v):
        super().__setitem__(k, v + 1)


show("D2.fromkeys-none", lambda: D2.fromkeys("ab"))
show("D2.fromkeys-10", lambda: D2.fromkeys("ab", 10))
show("D2.fromkeys-type", lambda: type(D2.fromkeys("ab", 10)).__name__)
show("D2.fromkeys-empty", lambda: D2.fromkeys([]))
show("D2().fromkeys", lambda: D2().fromkeys("ab", 10))
show("D2.fromkeys.__get__", lambda: dict.__dict__["fromkeys"].__get__(None, D2)("ab", 10))
bf = D2.fromkeys
show("bound-fromkeys-call", lambda: bf("xy", 1))
show("bound-fromkeys-self", lambda: bf.__self__.__name__)

log = []


class Log(dict):
    def __init__(self, *a, **kw):
        log.append(("init", a, kw))
        super().__init__(*a, **kw)

    def __setitem__(self, k, v):
        log.append(("set", k, v))
        super().__setitem__(k, v)


show("Log.fromkeys", lambda: Log.fromkeys("abca", 7))
print(log)
log.clear()
show("Log.fromkeys-empty", lambda: Log.fromkeys(()))
print(log)
log.clear()


# no __setitem__ override: still result is the subclass
class Plain(dict):
    pass


show("Plain.fromkeys", lambda: (type(Plain.fromkeys("ab", 3)).__name__, Plain.fromkeys("ab", 3)))
show("dict.fromkeys-exact", lambda: (type(dict.fromkeys("ab")).__name__, dict.fromkeys("ab")))
show("dict.fromkeys-dup", lambda: dict.fromkeys("abca", 0))
show("dict.fromkeys-dict-arg", lambda: dict.fromkeys({"x": 1, "y": 2}, "v"))
show("dict.fromkeys-set-arg", lambda: dict.fromkeys(frozenset([1]), "v"))
show("dict.fromkeys-gen", lambda: dict.fromkeys((i for i in range(3)), []))
show("dict.fromkeys-same-value", lambda: (lambda x: x[0] is x[1])(list(dict.fromkeys("ab", []).values())))

# defaultdict / OrderedDict / Counter
show("defaultdict.fromkeys", lambda: collections.defaultdict.fromkeys("ab", 1))
show("defaultdict.fromkeys-type", lambda: type(collections.defaultdict.fromkeys("ab", 1)).__name__)
show("defaultdict.fromkeys-factory", lambda: collections.defaultdict.fromkeys("ab", 1).default_factory)
show("OrderedDict.fromkeys", lambda: collections.OrderedDict.fromkeys("ba", 1))
show("OrderedDict.fromkeys-type", lambda: type(collections.OrderedDict.fromkeys("ba", 1)).__name__)
show("OrderedDict.fromkeys-default", lambda: collections.OrderedDict.fromkeys("ba"))
show("Counter.fromkeys", lambda: collections.Counter.fromkeys("ab", 1))
show("Counter.fromkeys-noval", lambda: collections.Counter.fromkeys("ab"))
show("Counter().fromkeys", lambda: collections.Counter().fromkeys("ab", 1))

# subclass whose constructor needs args
class NeedsArg(dict):
    def __init__(self, required):
        super().__init__()


show("NeedsArg.fromkeys", lambda: NeedsArg.fromkeys("ab"))


# cls() returns a non-dict object that supports __setitem__
class Weird:
    def __init__(self):
        self.data = {}

    def __setitem__(self, k, v):
        self.data[k] = v


class WeirdDict(dict):
    def __new__(cls):
        return Weird()


show("WeirdDict.fromkeys", lambda: WeirdDict.fromkeys("ab", 1).data)


# cls() returns an object without __setitem__
class NoSet(dict):
    def __new__(cls):
        return object()


show("NoSet.fromkeys", lambda: NoSet.fromkeys("ab", 1))
show("NoSet.fromkeys-empty", lambda: type(NoSet.fromkeys([])).__name__)


# __setitem__ raising
class RaiseOnSecond(dict):
    def __setitem__(self, k, v):
        if k == "b":
            raise Boom("set b")
        super().__setitem__(k, v)


show("RaiseOnSecond.fromkeys", lambda: RaiseOnSecond.fromkeys("abc"))


# iterable is a dict (fast path internally in CPython for exact dict)
class Sub3(dict):
    def __setitem__(self, k, v):
        log.append((k, v))
        super().__setitem__(k, v)


show("Sub3.fromkeys-dict", lambda: Sub3.fromkeys({"p": 1, "q": 2}, 0))
print(log)
log.clear()
show("Sub3.fromkeys-set", lambda: Sub3.fromkeys({5}, 0))
print(log)
log.clear()

# iteration error / mutation
show("fromkeys-noniter", lambda: dict.fromkeys(5))
show("Sub3.fromkeys-noniter", lambda: Sub3.fromkeys(5))
show("fromkeys-unhashable", lambda: dict.fromkeys([[1]]))
show("Sub3.fromkeys-unhashable", lambda: Sub3.fromkeys([[1]]))
show("Sub3.fromkeys-unhashable-dict-first", lambda: Sub3.fromkeys([1, [2]]))
print(log)
log.clear()

# argument validation
show("fromkeys-noargs", lambda: dict.fromkeys())
show("fromkeys-3args", lambda: dict.fromkeys("a", 1, 2))
show("fromkeys-kw-value", lambda: dict.fromkeys("a", value=1))
show("fromkeys-kw-iterable", lambda: dict.fromkeys(iterable="a"))
show("Sub3.fromkeys-noargs", lambda: Sub3.fromkeys())
show("Sub3.fromkeys-3args", lambda: Sub3.fromkeys("a", 1, 2))
show("Sub3.fromkeys-kw-value", lambda: Sub3.fromkeys("a", value=1))
show("Plain.fromkeys-kw-value", lambda: Plain.fromkeys("a", value=1))
show("dict().fromkeys-kw", lambda: {}.fromkeys("a", value=1))
show("dict().fromkeys", lambda: {1: 2}.fromkeys("ab", 0))
show("dict.fromkeys-self", lambda: Plain().fromkeys("ab", 0))
print(log)
log.clear()

# value is evaluated once and shared
class Share(dict):
    def __setitem__(self, k, v):
        log.append(v)
        super().__setitem__(k, v)


v = object()
Share.fromkeys("abc", v)
print(len(log), all(x is v for x in log))
log.clear()


# subclass __setitem__ invoked via metaclass-like cls override
class Meta(type):
    pass


class WithMeta(dict, metaclass=Meta):
    def __setitem__(self, k, v):
        log.append(("meta-set", k))
        super().__setitem__(k, v)


show("WithMeta.fromkeys", lambda: WithMeta.fromkeys("ab"))
print(log)
log.clear()

# subclass overriding fromkeys itself
class OwnFromkeys(dict):
    @classmethod
    def fromkeys(cls, it, value=None):
        return ("own", list(it), value)


show("OwnFromkeys.fromkeys", lambda: OwnFromkeys.fromkeys("ab", 2))
show("OwnFromkeys.dict-fromkeys", lambda: dict.fromkeys.__func__ if hasattr(dict.fromkeys, "__func__") else "no __func__")
show("super-fromkeys", lambda: type("S", (dict,), {"fromkeys": classmethod(lambda cls, it, v=None: super(cls, cls).fromkeys(it, v))}).fromkeys("ab", 4))

# exact dict is unaffected by a subclass overriding __setitem__
show("exact-after-subclass", lambda: dict.fromkeys("ab", 1))

# generator iterable consumed lazily; __setitem__ sees interleaving
order = []


def gen():
    for ch in "ab":
        order.append(("yield", ch))
        yield ch


class Inter(dict):
    def __setitem__(self, k, v):
        order.append(("set", k))
        super().__setitem__(k, v)


Inter.fromkeys(gen())
print(order)
