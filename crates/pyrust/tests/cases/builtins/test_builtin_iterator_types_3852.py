# Parity fixture for issue #3852: the builtin iterator types are real,
# non-subclassable, non-instantiable `type` objects whose class dicts carry
# exactly CPython 3.12.3's slot wrappers / method descriptors, with working
# unbound calls and CPython-exact wrong-receiver / arity errors.
import collections
import collections.abc
import copy
import operator
import pickle


def show(label, fn):
    try:
        print(label, repr(fn()))
    except BaseException as exc:  # noqa: BLE001 - the error text is the result
        print(label, type(exc).__name__ + ":", exc)


class Seq:
    def __getitem__(self, index):
        if index < 3:
            return index * 10
        raise IndexError(index)

    def __repr__(self):
        return type(self).__name__ + "()"


class SizedSeq(Seq):
    def __len__(self):
        return 3


class Counter:
    """A finite `iter(callable, sentinel)` source with an address-free repr."""

    def __init__(self):
        self.n = 0

    def __call__(self):
        self.n += 1
        return self.n

    def __repr__(self):
        return "Counter(%d)" % self.n


D = {1: "a", 2: "b", 3: "c"}
OD = collections.OrderedDict(x=1, y=2)

MAKERS = [
    ("list_iterator", lambda: iter([1, 2, 3])),
    ("list_reverseiterator", lambda: reversed([1, 2, 3])),
    ("tuple_iterator", lambda: iter((1, 2, 3))),
    ("str_ascii_iterator", lambda: iter("abc")),
    ("str_iterator", lambda: iter("aé€")),
    ("bytes_iterator", lambda: iter(b"abc")),
    ("bytearray_iterator", lambda: iter(bytearray(b"abc"))),
    ("range_iterator", lambda: iter(range(1, 7, 2))),
    ("longrange_iterator", lambda: iter(range(2**70, 2**70 + 3))),
    ("set_iterator", lambda: iter({7})),
    ("set_iterator", lambda: iter(frozenset({8}))),
    ("dict_keyiterator", lambda: iter(D)),
    ("dict_keyiterator", lambda: iter(D.keys())),
    ("dict_valueiterator", lambda: iter(D.values())),
    ("dict_itemiterator", lambda: iter(D.items())),
    ("dict_reversekeyiterator", lambda: reversed(D)),
    ("dict_reversekeyiterator", lambda: reversed(D.keys())),
    ("dict_reversevalueiterator", lambda: reversed(D.values())),
    ("dict_reverseitemiterator", lambda: reversed(D.items())),
    ("callable_iterator", lambda: iter(Counter(), 4)),
    ("iterator", lambda: iter(Seq())),
    ("iterator", lambda: iter(SizedSeq())),
    ("memory_iterator", lambda: iter(memoryview(b"xyz"))),
    ("odict_iterator", lambda: iter(OD)),
    ("odict_iterator", lambda: reversed(OD)),
    ("odict_iterator", lambda: iter(OD.values())),
    ("odict_iterator", lambda: reversed(OD.items())),
]

# --- the type object itself -------------------------------------------------
seen = []
for expected, make in MAKERS:
    it = make()
    t = type(it)
    print("==", expected)
    print(t.__name__ == expected, repr(t), isinstance(t, type), type(t) is type)
    print(t.__module__, t.__qualname__, t.__mro__ == (t, object), t.__bases__)
    print(t.__base__ is object, t.__doc__, t.mro() == [t, object], t.__subclasses__())
    print(t is type(make()), issubclass(t, object), isinstance(it, t), isinstance(it, object))
    print(isinstance(1, t), isinstance([], t), isinstance(t, t))
    print(isinstance(it, collections.abc.Iterator), issubclass(t, collections.abc.Iterator))
    print(isinstance(it, collections.abc.Iterable), issubclass(t, collections.abc.Iterable))
    print(type(t.__dict__).__name__, list(t.__dict__), list(vars(t)) == list(t.__dict__))
    for key, value in t.__dict__.items():
        if key == "__doc__":
            print(" ", key, repr(value))
            continue
        print(" ", key, type(value).__name__, repr(value))
        print("   ", value.__name__, value.__qualname__, value.__objclass__ is t)
        print("   ", getattr(t, key) is value, getattr(t, key) == value)
    print(dir(t) == dir(it), hash(t) == hash(t), t == t, t != object)
    if expected not in seen:
        seen.append(expected)
        print(dir(t))
    for name in (
        "__iter__",
        "__next__",
        "__length_hint__",
        "__reduce__",
        "__setstate__",
        "__getattribute__",
        "__reduce_ex__",
        "__getstate__",
        "__init__",
        "__new__",
        "__eq__",
        "__hash__",
    ):
        print("  has", name, hasattr(t, name), hasattr(it, name), name in t.__dict__)

# --- construction and subclassing are refused --------------------------------
for expected, make in MAKERS:
    t = type(make())
    show("call", lambda: t())
    show("call-args", lambda: t(1, 2))
    show("new", lambda: t.__new__(t))
    show("object.new", lambda: object.__new__(t))

    def subclass():
        class Sub(t):
            pass

        return Sub

    show("subclass", subclass)
    show("type-subclass", lambda: type("Sub", (t,), {}))
    show("setattr-type", lambda: setattr(t, "x", 1))
    show("delattr-type", lambda: delattr(t, "__next__"))
    show("setattr-inst", lambda: setattr(make(), "x", 1))
    show("copy-type", lambda: copy.copy(t) is t)
    show("deepcopy-type", lambda: copy.deepcopy(t) is t)

# --- unbound calls with a correct receiver -----------------------------------
for expected, make in MAKERS:
    t = type(make())
    it = make()
    print("==", expected)
    show("iter", lambda: t.__iter__(it) is it)
    show("next", lambda: t.__next__(it))
    show("getattribute", lambda: t.__getattribute__(it, "__class__") is t)
    show("getattribute-missing", lambda: t.__getattribute__(it, "missing"))
    if "__length_hint__" in t.__dict__:
        show("length_hint", lambda: t.__length_hint__(it))
    if "__reduce__" in t.__dict__:
        show("reduce", lambda: t.__reduce__(it))
    if "__setstate__" in t.__dict__:
        show("setstate", lambda: t.__setstate__(it, 2))
        show("after-setstate", lambda: list(it))
    show("length_hint-op", lambda: operator.length_hint(make(), -1))
    show("rest", lambda: list(it))
    show("reduce_ex", lambda: type(make().__reduce_ex__(2)).__name__)

# --- arity / keyword / receiver errors ----------------------------------------
others = {
    "list_iterator": iter(()),
    "tuple_iterator": iter([]),
}
for expected, make in MAKERS:
    t = type(make())
    it = make()
    other = others.get(expected, iter([]))
    print("==", expected)
    for key in t.__dict__:
        if key == "__doc__":
            continue
        method = getattr(t, key)
        show(key + " ()", lambda: method())
        show(key + " (1,)", lambda: method(1))
        show(key + " (other,)", lambda: method(other))
        show(key + " (None,)", lambda: method(None))
        show(key + " kw", lambda: method(it, x=1))
        show(key + " extra", lambda: method(it, 1, 2))
    if "__setstate__" in t.__dict__:
        show("setstate str", lambda: t.__setstate__(it, "x"))
        # CPython's `longrange_iterator` stores a float cursor verbatim.
        if expected != "longrange_iterator":
            show("setstate float", lambda: t.__setstate__(it, 1.5))
        show("setstate none-arg", lambda: t.__setstate__(it))
    if "__length_hint__" in t.__dict__:
        show("length_hint extra", lambda: t.__length_hint__(it, 1))
    if "__reduce__" in t.__dict__:
        show("reduce extra", lambda: t.__reduce__(it, 1))
    show("next extra", lambda: t.__next__(it, 1))
    show("getattribute no-name", lambda: t.__getattribute__(it))
    show("getattribute int-name", lambda: t.__getattribute__(it, 1))

# Direct method calls: the type's own slot wrappers / method descriptors and
# the ones inherited from `object` (CPython invokes the descriptor itself, so
# an inherited method descriptor names `object`).
for expected, make in MAKERS:
    it = make()
    print("==", expected)
    show("direct sizeof", lambda: it.__sizeof__(1, 2))
    show("direct dir", lambda: it.__dir__(1, 2))
    show("direct format", lambda: it.__format__())
    show("direct format extra", lambda: it.__format__("", 1))
    show("direct reduce_ex", lambda: it.__reduce_ex__())
    show("direct eq", lambda: it.__eq__())
    show("direct hash", lambda: it.__hash__(1))
    show("direct next extra", lambda: it.__next__(1))
    show("direct iter extra", lambda: it.__iter__(1))
    for name in (
        "__iter__",
        "__next__",
        "__getattribute__",
        "__eq__",
        "__hash__",
        "__repr__",
        "__sizeof__",
        "__dir__",
        "__format__",
        "__reduce__",
        "__reduce_ex__",
        "__getstate__",
        "__length_hint__",
        "__setstate__",
    ):
        # A saved bound method names the iterator type instead of `object`.
        show("saved kw " + name, lambda: getattr(it, name)(x=1))
    show("direct kw next", lambda: it.__next__(x=1))
    show("direct kw getattribute", lambda: it.__getattribute__(x=1))
    show("direct kw sizeof", lambda: it.__sizeof__(x=1))
    show("direct kw reduce", lambda: it.__reduce__(x=1))
    show("direct kw reduce_ex", lambda: it.__reduce_ex__(x=1))
    show("direct kw length_hint", lambda: it.__length_hint__(x=1))
    show("direct kw setstate", lambda: it.__setstate__(x=1))
    show("eq-self", lambda: it.__eq__(it))
    show("ne-other", lambda: it.__ne__(1))
    show("format-empty", lambda: it.__format__("") == repr(it))
    show("sizeof-type", lambda: type(it.__sizeof__()).__name__)
    show("dir-match", lambda: sorted(it.__dir__()) == dir(it))
    show("getattribute-class", lambda: it.__getattribute__("__class__") is type(it))

# --- reductions round-trip through pickle and copy ----------------------------
for expected, make in MAKERS:
    if expected in ("memory_iterator", "callable_iterator"):
        continue
    it = make()
    next(it)
    show(expected + " pickle", lambda: list(pickle.loads(pickle.dumps(it))))
    show(expected + " copy", lambda: list(copy.copy(it)))
    show(expected + " rest", lambda: list(it))

show("memory pickle", lambda: pickle.dumps(iter(memoryview(b"ab"))))
show("memory reduce_ex", lambda: iter(memoryview(b"ab")).__reduce_ex__(2))
show("memory length_hint", lambda: operator.length_hint(iter(memoryview(b"ab")), 9))
show("callable reduce", lambda: type(iter(Counter(), 4)).__reduce__(iter(Counter(), 4)))
show("seq no-len hint", lambda: type(iter(Seq())).__length_hint__(iter(Seq())))
show("seq len hint", lambda: type(iter(SizedSeq())).__length_hint__(iter(SizedSeq())))
show("range reduce", lambda: type(iter(range(5))).__reduce__(iter(range(5))))
show("dict reduce", lambda: type(iter(D)).__reduce__(iter(D)))

# A partially consumed range iterator re-reduces from its live position.
r = iter(range(10))
next(r)
next(r)
show("range reduce live", lambda: type(r).__reduce__(r))
show("range setstate", lambda: type(r).__setstate__(r, 8) or list(r))

# Exhausted iterators keep their type and empty reductions.
done = iter([1])
list(done)
show("exhausted type", lambda: type(done).__name__)
show("exhausted next", lambda: type(done).__next__(done))
show("exhausted hint", lambda: type(done).__length_hint__(done))
show("exhausted reduce", lambda: type(done).__reduce__(done))

# The ordinary iteration protocol still flows through the real classes.
total = 0
for expected, make in MAKERS:
    for _ in make():
        total += 1
print("total", total)
print([next(make(), None) for _, make in MAKERS])
