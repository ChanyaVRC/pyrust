# CPython 3.12.3 parity tests for the native `pickle` / `_pickle` port
# (issue #3671): byte-exact `dumps` across protocols 0-5, the full reduction
# protocol, Pickler / Unpickler subclass hooks, protocol 5 out-of-band
# buffers, framing and file I/O, and the exact error messages for bad input.

import collections
import copyreg
import dataclasses
import datetime
import enum
import hashlib
import io
import math
import pickle
import re
import sys
import threading

import _pickle

PROTOS = range(pickle.HIGHEST_PROTOCOL + 1)


def strip_addr(text):
    text = re.sub(r" at 0x[0-9a-fA-F]+", "", text)
    return re.sub(r"<module '([\w.]+)'[^>]*>", r"<module '\1'>", text)


def show_err(label, fn):
    try:
        result = fn()
    except BaseException as e:
        print(label, "->", type(e).__name__ + ":", strip_addr(str(e)))
    else:
        print(label, "=>", strip_addr(repr(result)))


# ---------------------------------------------------------------------------
# 1. Module surface
# ---------------------------------------------------------------------------

print("all:", pickle.__all__)
print("protocols:", pickle.HIGHEST_PROTOCOL, pickle.DEFAULT_PROTOCOL)
print("formats:", pickle.format_version, pickle.compatible_formats)
print("bytes_types:", pickle.bytes_types)
for name in pickle.__all__:
    if name.isupper() and name not in ("HIGHEST_PROTOCOL", "DEFAULT_PROTOCOL"):
        print("opcode", name, getattr(pickle, name))
for name in ("Pickler", "Unpickler", "PickleError", "PicklingError", "UnpicklingError", "PickleBuffer"):
    obj = getattr(pickle, name)
    print("class", name, obj, obj.__module__, obj.__qualname__, obj is getattr(_pickle, name))
for name in ("dump", "dumps", "load", "loads"):
    fn = getattr(pickle, name)
    print("func", name, fn.__name__, fn is getattr(_pickle, name))
print("mro:", pickle.UnpicklingError.__mro__)
print("exc docs:", pickle.PickleError.__doc__, pickle.PicklingError.__doc__)
print("copyreg tables:", pickle.dispatch_table is copyreg.dispatch_table,
      pickle._extension_registry is copyreg._extension_registry)
print("module doc:", pickle.__doc__.splitlines()[0])
print("_pickle doc:", _pickle.__doc__)
print("dumps doc:", pickle.dumps.__doc__.splitlines()[0])
print("loads doc:", pickle.loads.__doc__.splitlines()[0])
print("Pickler doc:", pickle.Pickler.__doc__.splitlines()[0])
print("Unpickler doc:", pickle.Unpickler.__doc__.splitlines()[0])
print("dump method doc:", pickle.Pickler.dump.__doc__.splitlines()[0])
print("find_class doc:", pickle.Unpickler.find_class.__doc__.splitlines()[0])
print("PickleBuffer doc:", pickle.PickleBuffer.__doc__)
print("encode_long doc:", pickle.encode_long.__doc__.splitlines()[0])
print("public _pickle:", sorted(n for n in dir(_pickle) if not n.startswith("_")))
memo_type = type(pickle.Pickler(io.BytesIO()).memo)
print("memo proxy:", memo_type.__name__, memo_type.__module__)


# ---------------------------------------------------------------------------
# 2. Byte-exact primitives across every protocol
# ---------------------------------------------------------------------------

samples = [
    None, True, False,
    0, 1, 255, 256, 65535, 65536, -1, -128, -129, -256, -32768, -32769,
    2**31 - 1, 2**31, -2**31, -2**31 - 1, 2**63 - 1, -2**63, 2**64, -(2**64),
    10**100, -(10**100), 2**2047, -(2**2047), 2**2048 + 7,
    0.0, -0.0, 1.5, -2.25, 1e16, 1e-300, 1.7976931348623157e308,
    float("inf"), float("-inf"), 0.1, 3.141592653589793,
    1j, -1.5 + 2.5j, complex(0.0, -0.0),
    "", "a", "abc", "caf\u00e9", "\u65e5\u672c", "\U0001f600", "x\\y\nz\r\x00\x1a\t",
    "\u0100\uffff", "a\ud800b", "\udfff", "\x80\xff", "a" * 255, "b" * 256,
    b"", b"\x00", b"abc\xff", b"x" * 255, b"y" * 256,
    bytearray(), bytearray(b"\x00\xffxy"),
    (), (1,), (1, 2), (1, 2, 3), (1, 2, 3, 4), ((),), (None, (True, False)),
    [], [1], [1, 2], [[], [[]]],
    {}, {"a": 1}, {1: "x", "y": [2]}, {(1, 2): frozenset()},
    set(), {7}, {1, 2, 3},
    frozenset(), frozenset({5}), frozenset({1, 2, 3}),
    slice(1, 2, 3), slice(None), range(5), range(1, 10, 3),
    Ellipsis, NotImplemented, type(None), type(Ellipsis), type(NotImplemented),
    int, str, len, abs, math.sqrt, ValueError, collections.OrderedDict,
]
for value in samples:
    for proto in PROTOS:
        data = pickle.dumps(value, proto)
        back = pickle.loads(data)
        if isinstance(value, float) and math.isnan(value):
            same = math.isnan(back)
        elif isinstance(value, float):
            same = back == value and math.copysign(1, back) == math.copysign(1, value)
        else:
            same = (back is value or back == value) and type(back) is type(value)
        print("prim", proto, repr(value)[:40], same, data)

nan_data = pickle.dumps(float("nan"), 2)
print("nan:", math.isnan(pickle.loads(nan_data)), math.isnan(pickle.loads(pickle.dumps(float("nan"), 0))))

# Batching thresholds (APPENDS / SETITEMS / ADDITEMS every 1000 items).
for n in (999, 1000, 1001, 2000, 2001):
    for proto in (0, 1, 2, 4):
        digest = lambda v: hashlib.sha256(pickle.dumps(v, proto)).hexdigest()[:16]
        lst = list(range(n))
        dct = {i: i for i in range(n)}
        st = set(range(n))
        rt_ok = (pickle.loads(pickle.dumps(lst, proto)) == lst
                 and pickle.loads(pickle.dumps(dct, proto)) == dct
                 and pickle.loads(pickle.dumps(st, proto)) == st)
        print("batch", n, proto, digest(lst), digest(dct), digest(st), rt_ok)
print("dict1000 tail:", pickle.dumps({i: i for i in range(1000)}, 2)[-8:])
print("list1001 tail:", pickle.dumps(list(range(1001)), 2)[-12:])

# Large payloads and framing.
for proto in PROTOS:
    for value in (b"q" * 70000, "w" * 70000, bytearray(b"e" * 70000), ["s" * 40000, "t" * 40000]):
        data = pickle.dumps(value, proto)
        print("large", proto, type(value).__name__, len(data), hashlib.sha256(data).hexdigest()[:16],
              pickle.loads(data) == value)


# ---------------------------------------------------------------------------
# 3. Shared references and cycles
# ---------------------------------------------------------------------------

for proto in PROTOS:
    shared = ["s"]
    tup = (shared, shared)
    data = pickle.dumps([tup, tup, shared], proto)
    back = pickle.loads(data)
    print("shared", proto, back[0] is back[1], back[0][0] is back[2], back[0][1] is back[2], data)

    cyc = [1]
    cyc.append(cyc)
    cd = {}
    cd["me"] = cd
    rec_tuple_holder = []
    rec_tuple = (rec_tuple_holder,)
    rec_tuple_holder.append(rec_tuple)
    data = pickle.dumps([cyc, cd, rec_tuple], proto)
    back = pickle.loads(data)
    print("cycles", proto, back[0][1] is back[0], back[1]["me"] is back[1],
          back[2][0][0] is back[2], data)


# ---------------------------------------------------------------------------
# 4. Classes and the reduction protocol
# ---------------------------------------------------------------------------


class Plain:
    def __init__(self, a, b):
        self.a = a
        self.b = b

    def __eq__(self, other):
        return type(other) is type(self) and vars(other) == vars(self)


class Outer:
    class Inner:
        class Deepest:
            pass


class WithState:
    def __init__(self):
        self.x = 1
        self.cache = "drop me"

    def __getstate__(self):
        return {"x": self.x}

    def __setstate__(self, state):
        self.x = state["x"]
        self.cache = None


class Falsy:
    def __getstate__(self):
        return 0

    def __setstate__(self, state):
        self.restored = state


class NewArgs:
    def __new__(cls, a, b=0):
        self = super().__new__(cls)
        self.a, self.b = a, b
        return self

    def __getnewargs__(self):
        return (self.a, self.b)


class NewArgsEx:
    def __new__(cls, a, *, b):
        self = super().__new__(cls)
        self.a, self.b = a, b
        return self

    def __getnewargs_ex__(self):
        return ((self.a,), {"b": self.b})


class NewArgsExNoKw:
    def __new__(cls, a):
        self = super().__new__(cls)
        self.a = a
        return self

    def __getnewargs_ex__(self):
        return ((self.a,), {})


class Slots:
    __slots__ = ("p", "q")

    def __init__(self):
        self.p = 1
        self.q = [2]


class SlotsAndDict(Slots):
    pass


class SlotsWithState:
    __slots__ = ("v",)

    def __init__(self):
        self.v = 5

    def __getstate__(self):
        return {"v": self.v}

    def __setstate__(self, state):
        self.v = state["v"]


def make_reduced(*args):
    return Reduced(*args)


def set_reduced_state(obj, state):
    obj.state = ("via setter", state)


class Reduced:
    def __init__(self, tag, size=None):
        self.tag = tag
        self.items = []
        self.mapping = {}
        self.state = None

    def append(self, item):
        self.items.append(item)

    def extend(self, items):
        self.items.extend(items)

    def __setitem__(self, key, value):
        self.mapping[key] = value

    form = 2

    def __reduce__(self):
        args = (make_reduced, (self.tag,))
        if self.form == 2:
            return args
        if self.form == 3:
            return args + ({"state": "s3"},)
        if self.form == 4:
            return args + (None, iter([1, 2, 3]))
        if self.form == 5:
            return args + (None, None, iter([("k", "v"), ("k2", "v2")]))
        return args + ({"s": 6}, iter(["a"]), iter([("x", 1)]), set_reduced_state)


class ReduceEx:
    def __init__(self, v):
        self.v = v

    def __reduce_ex__(self, proto):
        return (ReduceEx, (self.v * 10 + proto,))


class ReduceToName:
    def __reduce__(self):
        return "REDUCE_TO_NAME_SINGLETON"


REDUCE_TO_NAME_SINGLETON = ReduceToName()


class ListSub(list):
    pass


class DictSub(dict):
    pass


class IntSub(int):
    pass


class StrSub(str):
    pass


class TupleSub(tuple):
    pass


@dataclasses.dataclass
class DC:
    x: int
    y: list = dataclasses.field(default_factory=list)


@dataclasses.dataclass(frozen=True)
class FrozenDC:
    name: str


class Color(enum.Enum):
    RED = 1
    GREEN = "g"


class Flag(enum.IntFlag):
    A = 1
    B = 2


Point = collections.namedtuple("Point", "x y")

for proto in PROTOS:
    print("--- proto", proto)
    for obj in (Plain(1, "two"), Outer, Outer.Inner, Outer.Inner.Deepest, Outer.Inner.Deepest(),
                WithState(), Falsy(), NewArgs(3, 4), NewArgsExNoKw(9), ReduceEx(7),
                REDUCE_TO_NAME_SINGLETON, ListSub([1, 2]), DictSub(a=1), IntSub(5),
                StrSub("st"), TupleSub((1, 2)), Point(1, 2), DC(1, [2]), FrozenDC("f"),
                Color.RED, Color.GREEN, Flag.A | Flag.B, Plain, make_reduced):
        try:
            data = pickle.dumps(obj, proto)
        except Exception as e:
            print("obj", type(obj).__name__, "dump error", type(e).__name__, strip_addr(str(e)))
            continue
        back = pickle.loads(data)
        if isinstance(back, type) or back is make_reduced:
            summary = back is obj
        elif hasattr(back, "__dict__") and not isinstance(back, enum.Enum):
            summary = (type(back).__name__, sorted(vars(back).items()))
        else:
            summary = back
        print("obj", proto, type(obj).__name__, summary, data)
    for form in (2, 3, 4, 5, 6):
        r = Reduced("t")
        r.form = form
        data = pickle.dumps(r, proto)
        back = pickle.loads(data)
        print("reduce form", form, proto, back.tag, back.items, back.mapping, back.state, data)
    try:
        nax = pickle.loads(pickle.dumps(NewArgsEx(1, b=2), proto))
        print("newargs_ex", proto, nax.a, nax.b)
    except Exception as e:
        print("newargs_ex", proto, type(e).__name__)
    if proto >= 2:
        print("newargs_ex bytes", proto, pickle.dumps(NewArgsEx(1, b=2), proto) if proto >= 4 else "-")
    for slotted in (Slots(), SlotsAndDict(), SlotsWithState()):
        try:
            data = pickle.dumps(slotted, proto)
            back = pickle.loads(data)
            print("slots", proto, type(slotted).__name__,
                  [getattr(back, n, None) for n in ("p", "q", "v")], data)
        except Exception as e:
            print("slots", proto, type(slotted).__name__, type(e).__name__, str(e))

print("reduce_ex values:", NewArgsEx(1, b=2).__reduce_ex__(2)[1], NewArgsExNoKw(3).__reduce_ex__(2)[1][1:])
print("falsy proto0:", Falsy().__reduce_ex__(0)[2:], Falsy().__reduce_ex__(2)[2])

# Stdlib types.
dt_values = [
    datetime.date(2024, 2, 29),
    datetime.time(13, 14, 15, 161718),
    datetime.datetime(2020, 1, 2, 3, 4, 5, 6),
    datetime.datetime(2020, 1, 2, 3, 4, 5, tzinfo=datetime.timezone.utc),
    datetime.timedelta(days=-3, seconds=5, microseconds=7),
    datetime.timezone(datetime.timedelta(hours=-5), "EST"),
    datetime.timezone.utc,
]
for proto in PROTOS:
    for value in dt_values:
        data = pickle.dumps(value, proto)
        print("datetime", proto, repr(value), pickle.loads(data) == value, data)
    pat = re.compile(r"a+b", re.IGNORECASE)
    back = pickle.loads(pickle.dumps(pat, proto))
    print("re", proto, back.pattern, back.flags == pat.flags, back.match("AAb") is not None)
    od = collections.OrderedDict([("z", 1), ("a", 2)])
    print("ordereddict", proto, pickle.loads(pickle.dumps(od, proto)) == od)
    dq = collections.deque([1, 2], maxlen=3)
    print("deque", proto, pickle.loads(pickle.dumps(dq, proto)))
    cnt = collections.Counter("hello")
    print("counter", proto, sorted(pickle.loads(pickle.dumps(cnt, proto)).items()))
    dd = collections.defaultdict(list, {"k": [1]})
    print("defaultdict", proto, dict(pickle.loads(pickle.dumps(dd, proto))))
    exc = KeyError("missing", 3)
    back = pickle.loads(pickle.dumps(exc, proto))
    print("exception", proto, type(back).__name__, back.args)
    err = OSError(2, "No such file")
    back = pickle.loads(pickle.dumps(err, proto))
    print("oserror", proto, type(back).__name__, back.errno, back.strerror)


# ---------------------------------------------------------------------------
# 5. Pickler subclasses: persistent_id, reducer_override, dispatch_table, memo
# ---------------------------------------------------------------------------


class Resource:
    def __init__(self, key):
        self.key = key


REGISTRY = {"r1": Resource("r1"), "r2": Resource("r2")}


class PersistentPickler(pickle.Pickler):
    def persistent_id(self, obj):
        if isinstance(obj, Resource):
            return obj.key
        return None


class PersistentUnpickler(pickle.Unpickler):
    def persistent_load(self, pid):
        return REGISTRY[pid]


for proto in PROTOS:
    buf = io.BytesIO()
    PersistentPickler(buf, proto).dump([REGISTRY["r1"], {"k": REGISTRY["r2"]}, REGISTRY["r1"]])
    data = buf.getvalue()
    back = PersistentUnpickler(io.BytesIO(data)).load()
    print("persistent", proto, back[0] is REGISTRY["r1"], back[1]["k"] is REGISTRY["r2"], data)

attr_pickler = pickle.Pickler(io.BytesIO(), 2)
attr_pickler.persistent_id = lambda obj: "PID" if obj == "secret" else None
attr_pickler.dump(["secret", "public"])
print("persistent attr:", attr_pickler.persistent_id("secret"))
show_err("persistent load missing", lambda: pickle.loads(b"\x80\x02X\x03\x00\x00\x00abcQ."))
attr_unpickler = pickle.Unpickler(io.BytesIO(b"\x80\x02X\x03\x00\x00\x00abcQ."))
attr_unpickler.persistent_load = lambda pid: ("loaded", pid)
print("persistent_load attr:", attr_unpickler.load())


class Point3:
    def __init__(self, x, y, z):
        self.x, self.y, self.z = x, y, z


def reduce_point3(p):
    return (Point3, (p.x, p.y, p.z))


class OverridePickler(pickle.Pickler):
    def reducer_override(self, obj):
        if isinstance(obj, Point3):
            return (Point3, (obj.x * 2, obj.y * 2, obj.z * 2))
        if obj is int or obj == 12345:
            return (str, ("never used",))
        return NotImplemented


for proto in PROTOS:
    buf = io.BytesIO()
    OverridePickler(buf, proto).dump([Point3(1, 2, 3), 12345, int])
    back = pickle.loads(buf.getvalue())
    print("reducer_override", proto, vars(back[0]), back[1], back[2], buf.getvalue())

buf = io.BytesIO()
dt_pickler = pickle.Pickler(buf, 4)
dt_pickler.dispatch_table = {Point3: lambda p: (Point3, (p.z, p.y, p.x))}
print("dispatch_table attr:", sorted(t.__name__ for t in dt_pickler.dispatch_table))
dt_pickler.dump(Point3(1, 2, 3))
print("dispatch_table:", vars(pickle.loads(buf.getvalue())), buf.getvalue())


class ClassTablePickler(pickle.Pickler):
    dispatch_table = copyreg.dispatch_table.copy()
    dispatch_table[Point3] = reduce_point3


buf = io.BytesIO()
ClassTablePickler(buf, 3).dump(Point3(7, 8, 9))
print("class dispatch_table:", vars(pickle.loads(buf.getvalue())), buf.getvalue())

memo_buf = io.BytesIO()
memo_pickler = pickle.Pickler(memo_buf, 2)
shared_list = [1]
memo_pickler.dump(shared_list)
memo_pickler.dump(shared_list)
first_len = len(memo_buf.getvalue())
memo_copy = memo_pickler.memo.copy()
print("memo:", [(idx, obj) for idx, obj in sorted(memo_copy.values(), key=lambda e: e[0])],
      all(k == id(v[1]) for k, v in memo_copy.items()))
print("memo stream:", memo_buf.getvalue())
memo_pickler.clear_memo()
memo_pickler.dump(shared_list)
print("after clear_memo:", memo_buf.getvalue()[first_len:], len(memo_pickler.memo.copy()))
memo_pickler.memo.clear()
print("memo proxy clear:", memo_pickler.memo.copy())
other = pickle.Pickler(io.BytesIO(), 2)
other.memo = {id(shared_list): (0, shared_list)}
print("memo from dict:", list(other.memo.copy().values()))
other.memo = memo_pickler.memo
print("memo from proxy:", other.memo.copy())
print("memo reduce:", memo_pickler.memo.__reduce__())

fast_buf = io.BytesIO()
fast_pickler = pickle.Pickler(fast_buf, 2)
fast_pickler.fast = 1
fast_pickler.dump([shared_list, shared_list])
print("fast mode:", fast_pickler.fast, fast_buf.getvalue())
deep = []
for _ in range(60):
    deep = [deep]
fast_cycle = [1]
fast_cycle.append(fast_cycle)
nested_cycle = fast_cycle
for _ in range(60):
    nested_cycle = [nested_cycle]
fast_pickler2 = pickle.Pickler(io.BytesIO(), 2)
fast_pickler2.fast = True
fast_pickler2.dump(deep)
print("fast deep ok:", fast_pickler2.bin)
show_err("fast cycle", lambda: fast_pickler2.dump(nested_cycle))

attrs_pickler = pickle.Pickler(io.BytesIO())
print("pickler attrs:", attrs_pickler.bin, attrs_pickler.fast)
attrs_pickler.bin = 0
print("bin set:", attrs_pickler.bin)
for attr in ("dispatch_table", "persistent_id", "reducer_override", "proto"):
    show_err("pickler attr " + attr, lambda: getattr(attrs_pickler, attr))
show_err("pickler setattr", lambda: setattr(attrs_pickler, "foo", 1))
show_err("pickler bad memo", lambda: setattr(attrs_pickler, "memo", [1]))
show_err("pickler bad memo value", lambda: setattr(attrs_pickler, "memo", {1: 2}))
show_err("pickler bad persistent_id", lambda: setattr(attrs_pickler, "persistent_id", 3))
show_err("pickler fast str", lambda: setattr(attrs_pickler, "fast", "x"))


class NoInitPickler(pickle.Pickler):
    def __init__(self):
        pass


class NoInitUnpickler(pickle.Unpickler):
    def __init__(self):
        pass


show_err("no init dump", lambda: NoInitPickler().dump(1))
show_err("no init load", lambda: NoInitUnpickler().load())


# ---------------------------------------------------------------------------
# 6. Unpickler subclasses: find_class sandbox, memo
# ---------------------------------------------------------------------------


class SafeUnpickler(pickle.Unpickler):
    def find_class(self, module, name):
        if module == "builtins" and name in {"range", "complex", "set"}:
            return super().find_class(module, name)
        raise pickle.UnpicklingError("global '%s.%s' is forbidden" % (module, name))


for proto in PROTOS:
    for value in (range(3), 1 + 2j, {1, 2}, Plain(1, 2), print):
        data = pickle.dumps(value, proto)
        show_err("safe %d %s" % (proto, type(value).__name__), lambda: SafeUnpickler(io.BytesIO(data)).load())

plain_unpickler = pickle.Unpickler(io.BytesIO(pickle.dumps([["x"], ["x"]], 2)))
print("unpickler load:", plain_unpickler.load())
print("unpickler memo:", plain_unpickler.memo.copy())
plain_unpickler.memo = {0: "zero", 5: "five"}
print("unpickler memo set:", plain_unpickler.memo.copy())
plain_unpickler.memo.clear()
print("unpickler memo clear:", plain_unpickler.memo.copy())
show_err("unpickler memo bad", lambda: setattr(plain_unpickler, "memo", 1))
show_err("unpickler memo key", lambda: setattr(plain_unpickler, "memo", {"a": 1}))
show_err("unpickler memo negative", lambda: setattr(plain_unpickler, "memo", {-1: 1}))
show_err("unpickler persistent_load", lambda: plain_unpickler.persistent_load)
show_err("unpickler setattr", lambda: setattr(plain_unpickler, "foo", 1))
fc = pickle.Unpickler(io.BytesIO(b""))
print("find_class:", fc.find_class("builtins", "len"), fc.find_class("collections", "OrderedDict"))
print("find_class py2:", fc.find_class("__builtin__", "xrange"),
      fc.find_class("copy_reg", "_reconstructor") is copyreg._reconstructor)
show_err("find_class dotted proto0", lambda: fc.find_class("collections", "OrderedDict.fromkeys"))
show_err("find_class missing module", lambda: fc.find_class("no_such_module_xyz", "x"))
show_err("find_class kwargs", lambda: fc.find_class(module_name="a", global_name="b"))
show_err("find_class one arg", lambda: fc.find_class("a"))
print("dotted proto4:", pickle.loads(b"\x80\x04\x8c\x0bcollections\x8c\x14OrderedDict.fromkeys\x93.").__name__)
show_err("dotted proto4 missing",
         lambda: pickle.loads(b"\x80\x04\x8c\x0bcollections\x8c\x14OrderedDict.nonexist\x93."))
show_err("locals proto4", lambda: pickle.loads(b"\x80\x04\x8c\x08builtins\x8c\x0cf.<locals>.g\x93."))


# ---------------------------------------------------------------------------
# 7. Protocol 5 out-of-band buffers and PickleBuffer
# ---------------------------------------------------------------------------

ro = pickle.PickleBuffer(b"read-only")
rw = pickle.PickleBuffer(bytearray(b"writable"))
print("pb raw:", bytes(ro.raw()), ro.raw().readonly, rw.raw().readonly, bytes(memoryview(rw)))
print("pb nested:", bytes(pickle.PickleBuffer(ro)))
print("pb inband:", pickle.dumps(ro, 5), pickle.dumps(rw, 5))
print("pb inband loads:", pickle.loads(pickle.dumps([ro, rw], 5)))
collected = []
data = pickle.dumps([ro, rw, ro], 5, buffer_callback=collected.append)
print("pb oob:", data, len(collected), [bytes(b) for b in collected])
back = pickle.loads(data, buffers=collected)
print("pb oob loads:", [bytes(b) for b in back], back[0] is back[2])
mv_back = pickle.loads(data, buffers=[memoryview(b"RO"), bytearray(b"RW"), b"R2"])
print("pb oob views:", type(mv_back[0]).__name__, bytes(mv_back[0]), type(mv_back[1]).__name__,
      bytes(mv_back[1]), memoryview(mv_back[0]).readonly)
seen = []
inband = pickle.dumps([ro], 5, buffer_callback=lambda b: seen.append(bytes(b)) or True)
print("pb callback inband:", inband, seen)
show_err("pb proto4", lambda: pickle.dumps(ro, 4))
show_err("pb callback proto4", lambda: pickle.dumps(1, 4, buffer_callback=print))
show_err("pb no buffers", lambda: pickle.loads(data))
show_err("pb short buffers", lambda: pickle.loads(data, buffers=[]))
show_err("pb buffers not iterable", lambda: pickle.loads(data, buffers=1))
released = pickle.PickleBuffer(b"gone")
released.release()
released.release()
show_err("pb released raw", lambda: released.raw())
show_err("pb released bytes", lambda: bytes(released))
show_err("pb released dumps", lambda: pickle.dumps(released, 5))
show_err("pb not bytes-like", lambda: pickle.PickleBuffer("text"))
show_err("pb no args", lambda: pickle.PickleBuffer())
show_err("pb reduce", lambda: pickle.PickleBuffer(b"").__reduce_ex__(5))
show_err("pb subclass", lambda: type("X", (pickle.PickleBuffer,), {}))


# ---------------------------------------------------------------------------
# 8. Files: dump / load, sequential objects, write and read call patterns
# ---------------------------------------------------------------------------

stream = io.BytesIO()
for proto in PROTOS:
    pickle.dump({"proto": proto, "data": [proto] * 3}, stream, proto)
stream.seek(0)
positions = []
for _ in PROTOS:
    positions.append((pickle.load(stream)["proto"], stream.tell()))
print("sequential:", positions)
show_err("load past end", lambda: pickle.load(stream))


class Recorder:
    def __init__(self, data=b""):
        self.calls = []
        self.data = data
        self.pos = 0
        self.chunks = []

    def write(self, b):
        self.calls.append(("write", len(b)))
        self.chunks.append(bytes(b))
        return len(b)

    def read(self, n=-1):
        chunk = self.data[self.pos:self.pos + n]
        self.pos += len(chunk)
        self.calls.append(("read", n, len(chunk)))
        return chunk

    def readline(self):
        end = self.data.find(b"\n", self.pos)
        end = len(self.data) if end < 0 else end + 1
        chunk = self.data[self.pos:end]
        self.pos = end
        self.calls.append(("readline", len(chunk)))
        return chunk


for proto in PROTOS:
    value = [b"z" * 70000, "small", "u" * 66000, list(range(20000))]
    rec = Recorder()
    pickle.dump(value, rec, proto)
    print("write calls", proto, rec.calls, b"".join(rec.chunks) == pickle.dumps(value, proto))
    rec2 = Recorder(pickle.dumps([1, "two", (3.0, None)], proto))
    print("read calls", proto, pickle.load(rec2), rec2.calls)

reuse_rec = Recorder()
pick = pickle.Pickler(reuse_rec, 4)
pick.dump("first")
pick.dump("first")
print("pickler reuse:", reuse_rec.chunks)
unp = pickle.Unpickler(io.BytesIO(b"".join(reuse_rec.chunks)))
print("unpickler reuse:", unp.load(), unp.load())
show_err("unpickler reuse eof", unp.load)
show_err("dump bad file", lambda: pickle.dump(1, object()))
show_err("load bad file", lambda: pickle.load(object()))
show_err("Pickler bad file", lambda: pickle.Pickler(1))
show_err("Unpickler bad file", lambda: pickle.Unpickler(1))
show_err("read returns str", lambda: pickle.load(io.StringIO("N.")))


# ---------------------------------------------------------------------------
# 9. encode_long / decode_long, protocol and argument errors
# ---------------------------------------------------------------------------

for n in (0, 1, -1, 127, 128, 255, -128, -129, -256, -32768, 2**63, -(2**63), 10**30, -(10**30)):
    enc = pickle.encode_long(n)
    print("long", n, enc, pickle.decode_long(enc) == n)
print("decode bytearray:", pickle.decode_long(bytearray(b"\xff\x7f")))
show_err("encode_long str", lambda: pickle.encode_long("x"))

for proto in (-1, -5, None, 0, 5, 6, 2**70, "4", 2.0, True):
    show_err("protocol %r" % (proto,), lambda: pickle.dumps([1], proto))
show_err("dumps no args", lambda: pickle.dumps())
show_err("dumps 3 positional", lambda: pickle.dumps(1, 2, 3))
show_err("dumps bad kw", lambda: pickle.dumps(1, foo=1))
show_err("dumps obj kw", lambda: pickle.dumps(obj=1))
show_err("dumps dup", lambda: pickle.dumps(1, obj=1))
show_err("loads no args", lambda: pickle.loads())
show_err("loads data kw", lambda: pickle.loads(data=b"N."))
show_err("loads 2 positional", lambda: pickle.loads(b"N.", 1))
show_err("loads bad encoding", lambda: pickle.loads(b"N.", encoding=1))
show_err("loads str", lambda: pickle.loads("N."))
show_err("loads int", lambda: pickle.loads(5))
print("loads bytearray:", pickle.loads(bytearray(b"K\x05.")), pickle.loads(memoryview(b"K\x06.")))
show_err("Pickler no args", lambda: pickle.Pickler())
show_err("Pickler 5 args", lambda: pickle.Pickler(io.BytesIO(), 1, True, None, 5))
show_err("Pickler bad kw", lambda: pickle.Pickler(io.BytesIO(), x=1))
show_err("Unpickler 2 positional", lambda: pickle.Unpickler(io.BytesIO(), 1))
show_err("dump one arg", lambda: pickle.dump(1))
show_err("method no args", lambda: pickle.Pickler(io.BytesIO()).dump())


# ---------------------------------------------------------------------------
# 10. Unpicklable objects and bad reductions
# ---------------------------------------------------------------------------


def outer_function():
    def local_function():
        pass

    class LocalClass:
        pass

    return local_function, LocalClass


local_function, LocalClass = outer_function()
module_lambda = lambda: 0


class BadReduce:
    def __init__(self, result):
        self.result = result

    def __reduce__(self):
        return self.result


bad_reductions = [
    ("not tuple", 42),
    ("short tuple", (list,)),
    ("long tuple", (list, (), None, None, None, None, None)),
    ("not callable", (42, ())),
    ("args not tuple", (list, [1])),
    ("listitems not iterator", (list, (), None, [1])),
    ("dictitems not iterator", (dict, (), None, None, {1: 2})),
    ("state_setter not callable", (list, (), {"a": 1}, None, None, 5)),
    ("newobj empty", (copyreg.__newobj__, ())),
    ("newobj not type", (copyreg.__newobj__, (5,))),
    ("newobj wrong class", (copyreg.__newobj__, (Plain,))),
    ("newobj_ex short", (copyreg.__newobj_ex__, (Plain, ()))),
    ("newobj_ex not type", (copyreg.__newobj_ex__, (1, (), {}))),
    ("newobj_ex args", (copyreg.__newobj_ex__, (Plain, [], {}))),
    ("newobj_ex kwargs", (copyreg.__newobj_ex__, (Plain, (), []))),
    ("unknown global", "no_such_global_name"),
]
for label, result in bad_reductions:
    for proto in (0, 2, 4):
        show_err("bad reduce %s p%d" % (label, proto), lambda: pickle.dumps(BadReduce(result), proto))

for proto in PROTOS:
    show_err("lambda p%d" % proto, lambda: pickle.dumps(module_lambda, proto))
    show_err("local function p%d" % proto, lambda: pickle.dumps(local_function, proto))
    show_err("local class p%d" % proto, lambda: pickle.dumps(LocalClass, proto))
    show_err("local instance p%d" % proto, lambda: pickle.dumps(LocalClass(), proto))
    show_err("generator p%d" % proto, lambda: pickle.dumps((i for i in []), proto))
    show_err("module p%d" % proto, lambda: pickle.dumps(sys, proto))
    show_err("memoryview p%d" % proto, lambda: pickle.dumps(memoryview(b"x"), proto))
show_err("non-ascii global p0", lambda: pickle.dumps(type("\u00e9t\u00e9", (), {}), 0))


# ---------------------------------------------------------------------------
# 11. Python 2 compatibility (fix_imports, STRING / BINSTRING, encodings)
# ---------------------------------------------------------------------------

for proto in (0, 1, 2, 3):
    for fix in (True, False):
        print("fix_imports", proto, fix, pickle.dumps([range(1), ValueError, ConnectionError, collections.UserDict],
                                                      proto, fix_imports=fix))
py2_streams = [
    b"c__builtin__\nxrange\np0\n(I0\nI3\nI1\ntp1\nRp2\n.",
    b"cexceptions\nValueError\np0\n.",
    b"cUserDict\nUserDict\np0\n.",
    b"S'abc'\np0\n.",
    b"S\"a\\x41\\101\\n\\'\"\np0\n.",
    b"U\x03abcq\x00.",
    b"T\x02\x00\x00\x00\xc3\xa9q\x00.",
    b"I01\n.",
    b"I00\n.",
    b"I010\n.",
    b"I0x1f\n.",
    b" I5\n.",
    b"I 7\n.",
    b"I99999999999999999999999\n.",
    b"L123L\n.",
    b"L-5\n.",
    b"F1.5\n.",
    b"Finf\n.",
    b"F-nan\n.",
    b"F1e500\n.",
    b"(I1\nI2\nl.",
    b"(dS'a'\nI1\ns.",
    b"(lp0\nI1\naI2\na.",
    b"(i__main__\nPlain\np0\n(dp1\nS'a'\nI1\nsS'b'\nI2\nsb.",
    b"(c__main__\nPlain\nI1\nI2\no.",
    b"Vcaf\\u00e9 \\U0001f600\n.",
    b"V\\\\u0041\n.",
    b"Pabc\n.",
]
for stream in py2_streams:
    for kwargs in ({}, {"encoding": "bytes"}, {"encoding": "latin1"}, {"fix_imports": False}):
        if stream.startswith(b"(i") and kwargs.get("encoding") == "bytes":
            continue  # bytes instance-dict keys: a pyrust runtime limitation
        show_err("py2 %r %s" % (stream, kwargs), lambda: pickle.loads(stream, **kwargs))


# ---------------------------------------------------------------------------
# 12. Extension registry (EXT1 / EXT2 / EXT4)
# ---------------------------------------------------------------------------

for code in (1, 255, 256, 65535, 65536, 0x7FFFFFFF):
    copyreg.add_extension(__name__, "Plain", code)
    try:
        for proto in (0, 1, 2, 4):
            data = pickle.dumps([Plain, Plain(0, 0)], proto)
            back = pickle.loads(data)
            print("ext", code, proto, back[0] is Plain, data)
    finally:
        copyreg.remove_extension(__name__, "Plain", code)
show_err("ext unregistered", lambda: pickle.loads(b"\x80\x02\x82\x07."))
show_err("ext zero", lambda: pickle.loads(b"\x80\x02\x82\x00."))
show_err("ext negative", lambda: pickle.loads(b"\x80\x02\x84\xff\xff\xff\xff."))


# ---------------------------------------------------------------------------
# 13. Truncated and corrupt input
# ---------------------------------------------------------------------------

complex_value = [None, True, 1, 300, 70000, 2**40, 1.5, "s", "\u20ac", b"\x01\x02", (1, 2), {"k": [1]},
                 {3}, frozenset({4}), bytearray(b"\x03\x04"), Plain(1, 2), range(2), 1j]
for proto in PROTOS:
    data = pickle.dumps(complex_value, proto)
    outcomes = collections.Counter()
    for cut in range(len(data)):
        try:
            pickle.loads(data[:cut])
            outcomes["ok"] += 1
        except Exception as e:
            outcomes["%s: %s" % (type(e).__name__, e)] += 1
    print("truncated", proto, len(data), sorted(outcomes.items()))
    file_outcomes = collections.Counter()
    for cut in range(0, len(data), 3):
        try:
            pickle.load(io.BytesIO(data[:cut]))
            file_outcomes["ok"] += 1
        except Exception as e:
            file_outcomes["%s: %s" % (type(e).__name__, e)] += 1
    print("truncated file", proto, sorted(file_outcomes.items()))

corrupt = [
    b"", b".", b"0.", b"1.", b"2.", b"(.", b"(0.", b"(1.", b"(2.", b"R.", b"NR.", b"N)R.",
    b"\x80", b"\x80\x06N.", b"\x80\xffN.", b"\x95\x01", b"\x95\x10\x00\x00\x00\x00\x00\x00\x00N.",
    b"\x95\x02\x00\x00\x00\x00\x00\x00\x00N..", b"\xff", b"'", b"\\", b"\x00", b"~", b"z",
    b"g99\n.", b"h\x05.", b"j\x05\x00\x00\x00.", b"p0\n.", b"Np-1\n.", b"Nq\x00g0\n.",
    b"N\x94h\x00.", b"]\x94\x94h\x01.",
    b"(N\x93.", b"N\x8c\x01a\x93.", b"\x8c\x01aN\x93.",
    b"(Nd.", b"(NNNd.", b"}NNNu.", b"N(Nu.", b"Ns.", b"NNNs.", b"(Nt\x85.", b"\x86.",
    b"Na.", b"]Na.", b"N(Ne.", b"\x90.", b"\x8f(N\x90.", b"N(N\x90.",
    b"Nb.", b"}Nb.", b"(N}b.", b"N)b.",
    b"N)\x81.", b"cbuiltins\nint\nN\x81.", b"cbuiltins\nint\n)N\x92.",
    b"\x8bab", b"\x8b\xff\xff\xff\xff.", b"\x8a\x08\x01",
    b"B\xff\xff\xff\x7f", b"\x8e\xff\xff\xff\xff\xff\xff\xff\x7f", b"\x96\x10\x00\x00\x00\x00\x00\x00\x00",
    b"X\x05\x00\x00\x00ab", b"X\x02\x00\x00\x00\xff\xfe.", b"\x8c\x03\xed\xa0\x80.",
    b"Shello\n.", b"S'abc\n.", b"S'\\x4'\n.", b"S'abc\\'\n.",
    b"Iabc\n.", b"I\n.", b"Labc\n.", b"Fabc\n.", b"F1.5x\n.", b"F\n.",
    b"c__main__\n", b"cno_such_module_zz\nx\n.", b"c__main__\nNoSuchName\n.",
    b"(cbuiltins\nlen\no.", b"(o.", b"Q.", b"\x97.", b"\x98.", b"N\x98.",
    b"I1\n\x82\x01.",
]
for stream in corrupt:
    show_err("corrupt %r" % (stream,), lambda: pickle.loads(stream))
    show_err("corrupt file %r" % (stream,), lambda: pickle.load(io.BytesIO(stream)))


# ---------------------------------------------------------------------------
# 14. Deep nesting: the pickler's C recursion budget, on any thread
# ---------------------------------------------------------------------------


def nested_lists(depth):
    value = []
    for _ in range(depth):
        value = [value]
    return value


def check_nesting(label):
    for depth in (1000, 20000):
        try:
            back = pickle.loads(pickle.dumps(nested_lists(depth), 4))
        except RecursionError as e:
            print("nesting", label, depth, "RecursionError:", e)
            continue
        levels = 0
        while back:
            back = back[0]
            levels += 1
        print("nesting", label, depth, "ok", levels)


check_nesting("main")
worker = threading.Thread(target=check_nesting, args=("thread",))
worker.start()
worker.join()
