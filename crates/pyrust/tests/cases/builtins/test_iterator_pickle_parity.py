# __reduce__ / __setstate__ / pickle / copy of the built-in iterators (#3754).
import copy
import pickle


def shown(value):
    """Stable text for a reduction: no addresses, iterators by type name."""
    if isinstance(value, tuple):
        return "(" + ", ".join(shown(v) for v in value) + ("," if len(value) == 1 else "") + ")"
    if isinstance(value, list):
        return "[" + ", ".join(shown(v) for v in value) + "]"
    if isinstance(value, type) or type(value).__name__ == "builtin_function_or_method":
        return "<" + value.__name__ + ">"
    if hasattr(value, "__next__"):
        return "<" + type(value).__name__ + ">"
    text = repr(value)
    if " object at 0x" in text:
        return "<" + type(value).__name__ + " object>"
    return text


def attempt(label, fn):
    try:
        print(label, "=>", fn())
    except BaseException as exc:
        print(label, "!!", type(exc).__name__, exc)


class Seq:
    """Legacy __getitem__-only sequence."""

    def __getitem__(self, i):
        if i < 4:
            return i * 10
        raise IndexError(i)


class Sized:
    def __init__(self):
        self.data = [1, 2, 3, 4]

    def __len__(self):
        return len(self.data)

    def __getitem__(self, i):
        return self.data[i]


def mk_dict():
    return {1: "a", 2: "b", 3: "c", 4: "d"}


MAKERS = {
    "list": lambda: iter([1, 2, 3, 4]),
    "list_reversed": lambda: reversed([1, 2, 3, 4]),
    "tuple": lambda: iter((1, 2, 3, 4)),
    "str_ascii": lambda: iter("abcd"),
    "str_unicode": lambda: iter("aβcd"),
    "bytes": lambda: iter(b"abcd"),
    "bytearray": lambda: iter(bytearray(b"abcd")),
    "range": lambda: iter(range(4)),
    "range_step": lambda: iter(range(10, 0, -3)),
    "range_reversed": lambda: reversed(range(5)),
    "longrange": lambda: iter(range(10**30, 10**30 + 4)),
    "longrange_reversed": lambda: reversed(range(10**30, 10**30 + 4)),
    "getitem": lambda: iter(Seq()),
    "getitem_reversed": lambda: reversed(Sized()),
    "set": lambda: iter({1, 2, 3, 4}),
    "frozenset": lambda: iter(frozenset({1, 2, 3, 4})),
    "dict_keys": lambda: iter(mk_dict()),
    "dict_keys_view": lambda: iter(mk_dict().keys()),
    "dict_values": lambda: iter(mk_dict().values()),
    "dict_items": lambda: iter(mk_dict().items()),
    "dict_reversed": lambda: reversed(mk_dict()),
    "dict_reversed_keys": lambda: reversed(mk_dict().keys()),
    "dict_reversed_values": lambda: reversed(mk_dict().values()),
    "dict_reversed_items": lambda: reversed(mk_dict().items()),
    "callable": lambda: iter([5, 4, 3, 2, 1].pop, 2),
    "enumerate": lambda: enumerate("abcd", 5),
    "zip": lambda: zip([1, 2, 3, 4], "abcd"),
    "zip_strict": lambda: zip([1, 2, 3, 4], "abcd", strict=True),
    "map": lambda: map(abs, [-1, -2, -3, -4]),
    "map_two": lambda: map(max, [1, 2, 3, 4], [4, 3, 2, 1]),
    "filter": lambda: filter(None, [0, 1, 2, 3]),
    "filter_func": lambda: filter(bool, [0, 1, 2, 3]),
}

print("== reductions")
for name, make in MAKERS.items():
    it = make()
    attempt(name + " fresh", lambda: shown(it.__reduce__()))
    next(it)
    attempt(name + " advanced", lambda: shown(it.__reduce__()))
    for _ in it:
        pass
    attempt(name + " exhausted", lambda: shown(it.__reduce__()))

print("== surface")
for name, make in MAKERS.items():
    it = make()
    print(
        name,
        hasattr(it, "__reduce__"),
        hasattr(it, "__reduce_ex__"),
        hasattr(it, "__setstate__"),
    )

print("== pickle round trips")
for name, make in MAKERS.items():
    if name == "callable":
        continue  # shares list.pop's list through the pickle: checked below
    for proto in range(6):
        def roundtrip(proto=proto, make=make):
            it = make()
            next(it)
            clone = pickle.loads(pickle.dumps(it, protocol=proto))
            return (type(clone).__name__, list(clone), list(it))
        attempt("%s p%d" % (name, proto), roundtrip)

print("== callable_iterator pickle")
for proto in range(6):
    def callable_roundtrip(proto=proto):
        it = iter([5, 4, 3, 2, 1].pop, 2)
        next(it)
        clone = pickle.loads(pickle.dumps(it, protocol=proto))
        return (type(clone).__name__, list(clone), list(it))
    attempt("callable p%d" % proto, callable_roundtrip)

print("== exhausted iterators pickle empty")
for name, make in MAKERS.items():
    if name == "callable":
        continue
    def exhausted_roundtrip(make=make):
        it = make()
        for _ in it:
            pass
        return list(pickle.loads(pickle.dumps(it)))
    attempt(name, exhausted_roundtrip)

print("== copy.copy / copy.deepcopy")
for name, make in MAKERS.items():
    if name == "callable":
        continue
    def shallow(make=make):
        it = make()
        next(it)
        clone = copy.copy(it)
        return (list(clone), list(it))
    def deep(make=make):
        it = make()
        next(it)
        clone = copy.deepcopy(it)
        return (list(clone), list(it))
    attempt(name + " copy", shallow)
    attempt(name + " deepcopy", deep)

print("== independence of an unpickled iterator")
source = [1, 2, 3, 4, 5]
it = iter(source)
next(it)
clone = pickle.loads(pickle.dumps(it))
print(next(it), next(it), next(clone), list(clone), list(it))

print("== live sequence is shared with the reduction")
data = [1, 2, 3]
it = iter(data)
next(it)
reduction = it.__reduce__()
data.append(4)
print(reduction[1][0] is data, reduction[2], list(it))
it = iter(data)
next(it)
data.clear()
print(shown(it.__reduce__()), list(it))
data = [1, 2, 3]
it = reversed(data)
next(it)
data.clear()
print(shown(it.__reduce__()), list(it))

print("== observed exhaustion releases the source")
it = iter([1, 2, 3])
list(it)
print(shown(it.__reduce__()))
it = iter([1, 2, 3])
next(it); next(it); next(it)
print(shown(it.__reduce__()))
print(shown(it.__reduce__()), next(it, "end"), shown(it.__reduce__()))
it = reversed([1, 2, 3])
next(it); next(it); next(it)
print(shown(it.__reduce__()))
print(next(it, "end"), shown(it.__reduce__()))
it = iter("ab")
next(it); next(it)
print(shown(it.__reduce__()))
print(next(it, "end"), shown(it.__reduce__()))
it = iter(range(3))
next(it); next(it); next(it)
print(shown(it.__reduce__()), next(it, "end"), shown(it.__reduce__()))

print("== __setstate__ on sequence cursors")
SEQ_MAKERS = ["list", "list_reversed", "tuple", "str_ascii", "str_unicode", "bytes", "getitem"]
for name in SEQ_MAKERS:
    for state in [-5, -1, 0, 1, 2, 3, 4, 5, 100, True, 10**30, 1.0, "1", None, (1,)]:
        def setstate(name=name, state=state):
            it = MAKERS[name]()
            it.__setstate__(state)
            return list(it)
        attempt("%s setstate(%r)" % (name, state), setstate)
    def rewind(name=name):
        it = MAKERS[name]()
        next(it)
        it.__setstate__(0)
        return list(it)
    attempt(name + " rewind", rewind)
    def revive(name=name):
        it = MAKERS[name]()
        list(it)
        it.__setstate__(0)
        return list(it)
    attempt(name + " exhausted setstate", revive)
    attempt(name + " no args", lambda name=name: MAKERS[name]().__setstate__())
    attempt(name + " two args", lambda name=name: MAKERS[name]().__setstate__(1, 2))
    attempt(name + " reduce arg", lambda name=name: MAKERS[name]().__reduce__(1))

print("== __setstate__ on range cursors")
for name in ["range", "range_step", "range_reversed", "longrange", "longrange_reversed"]:
    for state in [-5, 0, 1, 2, 4, 100, True, 10**30]:
        def range_setstate(name=name, state=state):
            it = MAKERS[name]()
            it.__setstate__(state)
            return list(it)
        attempt("%s setstate(%r)" % (name, state), range_setstate)
    def range_rewind(name=name):
        it = MAKERS[name]()
        next(it)
        it.__setstate__(0)
        return list(it)
    attempt(name + " rewind", range_rewind)
    def range_revive(name=name):
        it = MAKERS[name]()
        list(it)
        it.__setstate__(0)
        return list(it)
    attempt(name + " exhausted setstate", range_revive)
    attempt(name + " no args", lambda name=name: MAKERS[name]().__setstate__())
for state in [1.0, "1", None, (1,)]:
    attempt("range setstate(%r)" % (state,), lambda state=state: iter(range(4)).__setstate__(state))
for state in [10**30]:
    attempt("range setstate(%r)" % (state,), lambda state=state: iter(range(4)).__setstate__(state))

print("== zip.__setstate__")
z = zip([1, 2], [3, 4])
print(len(z.__reduce__()))
z.__setstate__(True)
print(len(z.__reduce__()), z.__reduce__()[2])
z.__setstate__(0)
print(len(z.__reduce__()))
z.__setstate__([1])
print(z.__reduce__()[2])
z = zip([1, 2], [3])
z.__setstate__(True)
attempt("strict mismatch", lambda: list(z))
print(shown(zip().__reduce__()))

print("== manual reconstruction")
it = iter([1, 2, 3, 4])
next(it)
ctor, args, state = it.__reduce__()
rebuilt = ctor(*args)
rebuilt.__setstate__(state)
print(list(rebuilt))
it = reversed([1, 2, 3, 4])
next(it)
ctor, args, state = it.__reduce__()
rebuilt = ctor(*args)
rebuilt.__setstate__(state)
print(list(rebuilt))
it = iter(range(10))
next(it)
ctor, args, state = it.__reduce__()
print(list(ctor(*args)), state)

print("== __reduce_ex__ argument handling")
attempt("reduce_ex(4)", lambda: shown(iter([1]).__reduce_ex__(4)))
attempt("reduce_ex()", lambda: iter([1]).__reduce_ex__())
attempt("reduce_ex('x')", lambda: iter([1]).__reduce_ex__("x"))
attempt("enumerate reduce_ex", lambda: shown(enumerate("a").__reduce_ex__(2)))

print("== enumerate with an arbitrary precision counter")
big = enumerate("ab", 10**30)
next(big)
print(big.__reduce__()[1][1])
print(pickle.loads(pickle.dumps(big)).__next__())

print("== dict / set cursors drain into a list")
d = {1: 2, 3: 4}
it = iter(d)
next(it)
d[5] = 6
attempt("dict mutated reduce", lambda: it.__reduce__())
s = {1, 2}
it = iter(s)
next(it)
s.add(7)
attempt("set mutated reduce", lambda: it.__reduce__())
d = {1: 2, 3: 4, 5: 6}
it = iter(d)
next(it)
reduction = it.__reduce__()
d[7] = 8
print(shown(reduction), list(it) if False else "-")
d = {1: 2, 3: 4, 5: 6}
it = iter(d)
next(it)
clone = pickle.loads(pickle.dumps(it))
d[7] = 8
print(list(clone))

print("== unpicklable iterators stay unpicklable")
def gen():
    yield 1

generator = gen()
attempt("generator reduce", lambda: generator.__reduce__())
for proto in range(6):
    attempt("generator pickle %d" % proto, lambda proto=proto: pickle.dumps(gen(), protocol=proto))
attempt("generator copy", lambda: copy.copy(gen()))
attempt("generator deepcopy", lambda: copy.deepcopy(gen()))
attempt("generator expression", lambda: pickle.dumps(x for x in [1]))
mv = iter(memoryview(b"abc"))
print(type(mv).__name__, hasattr(mv, "__setstate__"))
attempt("memory_iterator reduce", lambda: mv.__reduce__())
attempt("memory_iterator reduce_ex", lambda: mv.__reduce_ex__(4))
for proto in range(6):
    attempt("memory_iterator pickle %d" % proto, lambda proto=proto: pickle.dumps(mv, protocol=proto))
attempt("memory_iterator copy", lambda: copy.copy(mv))
attempt("memory_iterator deepcopy", lambda: copy.deepcopy(mv))

print("== reductions that carry unpicklable payloads")
attempt("map with lambda", lambda: pickle.dumps(map(lambda x: x, [1])))
attempt("enumerate over generator", lambda: pickle.dumps(enumerate(gen())))
attempt("zip over generator", lambda: pickle.dumps(zip(gen())))

print("== subclasses reduce to themselves")


class SubEnumerate(enumerate):
    pass


class SubZip(zip):
    pass


class SubMap(map):
    pass


class SubFilter(filter):
    pass


for cls, args in [
    (SubEnumerate, ("ab", 3)),
    (SubZip, ([1, 2], [3, 4])),
    (SubMap, (abs, [1, -2])),
    (SubFilter, (None, [0, 1, 2])),
]:
    def sub_reduce(cls=cls, args=args):
        it = cls(*args)
        next(it)
        reduction = it.__reduce__()
        return (reduction[0].__name__, len(reduction))
    def sub_pickle(cls=cls, args=args):
        it = cls(*args)
        next(it)
        clone = pickle.loads(pickle.dumps(it))
        return (type(clone).__name__, list(clone), list(it))
    attempt(cls.__name__ + " reduce", sub_reduce)
    attempt(cls.__name__ + " pickle", sub_pickle)
    attempt(cls.__name__ + " copy", lambda cls=cls, args=args: type(copy.copy(cls(*args))).__name__)

print("== shared references and nesting")
shared = [1, 2, 3]
first, second = iter(shared), iter(shared)
next(first)
x, y, restored = pickle.loads(pickle.dumps((first, second, shared)))
print(x.__reduce__()[1][0] is restored, y.__reduce__()[1][0] is restored, x.__reduce__()[2], y.__reduce__()[2])
cycle = []
cyc = iter(cycle)
cycle.append(cyc)
print(type(pickle.loads(pickle.dumps(cyc))).__name__)
nested = zip(iter([1, 2]), enumerate("ab"), map(abs, [-1, -2]))
next(nested)
print(list(pickle.loads(pickle.dumps(nested))))
big = enumerate("ab", 2**64)
next(big)
print(list(pickle.loads(pickle.dumps(big))))

print("== range cursors near the machine word limits")
edge = iter(range(2**62, 2**63 - 1, 2**61))
print(edge.__reduce__()[1], list(pickle.loads(pickle.dumps(edge))))
edge = iter(range(-(2**63), -(2**63) + 3))
next(edge)
print(edge.__reduce__()[1])
edge = iter(range(2**63 - 3, 2**63))
list(edge)
print(edge.__reduce__()[1])
for src in [range(0), "", [], (), b"", {}, set()]:
    print(type(iter(src)).__name__, shown(iter(src).__reduce__()))

print("== reversed sequences")
for src in [(1, 2, 3), "abc", b"abc", bytearray(b"abc"), range(3)]:
    it = reversed(src)
    next(it)
    print(type(it).__name__, shown(it.__reduce__()), list(pickle.loads(pickle.dumps(it))))

print("== dict cursors snapshot at reduction time")
d = {1: 1, 2: 2}
it = iter(d)
data = pickle.dumps(it)
d[3] = 3
print(list(pickle.loads(data)))

print("== zip strict state survives a round trip")
z = zip("ab", "cd", strict=True)
next(z)
print(list(pickle.loads(pickle.dumps(z))))
z = zip("ab", "c", strict=True)
next(z)
attempt("strict mismatch after round trip", lambda: list(pickle.loads(pickle.dumps(z))))
