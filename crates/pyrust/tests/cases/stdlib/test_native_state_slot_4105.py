# Issue #4105: the Rust payload of `#[native_state(T)]` classes moved from the
# name-keyed `__pyrust_native_state__` C-style slot into a dedicated typed
# field. None of that may be observable:
#   1. `copy.copy` / `copy.deepcopy` of native-state objects (`StringIO`,
#      `BytesIO`, `re.Pattern`, `re.Match`, `datetime`, `array`, array
#      iterators, `deque`) and their Python subclasses, including copy
#      independence; `csv.reader` stays unpicklable;
#   2. the internal name is not an attribute, and a same-named user attribute
#      (instance `__dict__`, `__slots__`, class attribute) never reaches the
#      payload;
#   3. `obj.__dict__ = {...}` replacement keeps the payload (#1981);
#   4. `__class__` reassignment between compatible / incompatible subclasses;
#   5. `gc.get_referents` and `gc.collect()` on cycles running through
#      native-state objects, including GC-traced payloads (asyncio `Future`
#      callbacks, weakref callbacks);
#   6. pickle round-trips of native-state objects;
#   7. a payload replaced by re-running `__init__` / `__setstate__`.

import array
import asyncio
import collections
import copy
import csv
import datetime
import gc
import io
import pickle
import re
import weakref

NAME = "__pyrust_native_state__"


def attempt(fn):
    try:
        return repr(fn())
    except Exception as exc:
        return f"{type(exc).__name__}: {exc}"


# ── 1. copy / deepcopy ───────────────────────────────────────────────────────
print("== copy")

src = io.StringIO("alpha\nbeta\ngamma\n")
src.readline()
shallow = copy.copy(src)
deep = copy.deepcopy(src)
print("sio", shallow is src, deep is src, shallow.tell(), deep.tell())
print("sio read", repr(shallow.readline()), repr(deep.read()), repr(src.readline()))
shallow.write("ZZ")
print("sio independent", repr(src.getvalue()), repr(shallow.getvalue()))

bsrc = io.BytesIO(b"0123456789")
bsrc.seek(3)
bshallow = copy.copy(bsrc)
bdeep = copy.deepcopy(bsrc)
print("bio", bshallow is bsrc, bshallow.tell(), bdeep.tell(), bshallow.read(2), bdeep.read())
bdeep.write(b"!!")
print("bio deep independent", bsrc.getvalue(), bdeep.getvalue(), bsrc.tell())

pat = re.compile(r"(?P<word>[a-z]+)(\d*)", re.I)
print("pattern", copy.copy(pat) is pat, copy.deepcopy(pat) is pat)
mat = pat.search("--Hello42--")
print("match", copy.copy(mat) is mat, copy.deepcopy(mat) is mat, mat.groups())
print("match groupdict", copy.deepcopy(mat).groupdict())

day = datetime.date(2024, 2, 29)
moment = datetime.datetime(2024, 2, 29, 23, 59, 58, 123456, tzinfo=datetime.timezone.utc)
for obj in (day, moment, datetime.timedelta(days=3, microseconds=7), datetime.time(1, 2, 3)):
    c = copy.copy(obj)
    d = copy.deepcopy(obj)
    print(type(obj).__name__, c == obj, d == obj, type(c) is type(obj), repr(d))

arr = array.array("i", [1, 2, 3, 4])
carr = copy.copy(arr)
darr = copy.deepcopy(arr)
carr.append(5)
darr[0] = 99
print("array", arr, carr, darr, carr is arr)

it = iter(array.array("b", [10, 20, 30, 40]))
next(it)
print("array iter copy", attempt(lambda: list(copy.copy(it))))
print("array iter deepcopy", attempt(lambda: list(copy.deepcopy(it))))
print("array iter after", list(it))

reader = csv.reader(["a,b", "c,d"])
print("csv.reader", next(reader), hasattr(reader, NAME), reader.line_num, next(reader))

dq = collections.deque([1, [2]], maxlen=5)
dq_c = copy.copy(dq)
dq_d = copy.deepcopy(dq)
dq_c.append(3)
print("deque", dq, dq_c, dq_d, dq_c[1] is dq[1], dq_d[1] is dq[1])


class TaggedIO(io.StringIO):
    pass


tagged = TaggedIO("one\ntwo\n")
tagged.readline()
tagged.tag = ["shared"]
tc = copy.copy(tagged)
td = copy.deepcopy(tagged)
print("subclass", type(tc).__name__, type(td).__name__, tc.tell(), td.tell())
print("subclass dict", tc.tag is tagged.tag, td.tag is tagged.tag, td.tag)
tc.write("!")
print("subclass independent", repr(tagged.getvalue()), repr(tc.getvalue()))


class Day(datetime.date):
    pass


sub_day = Day(2020, 5, 17)
sub_day.note = {"k": [1]}
sd_c = copy.copy(sub_day)
sd_d = copy.deepcopy(sub_day)
print("date subclass", type(sd_c).__name__, sd_c == sub_day, sd_d.isoformat())
print("date subclass dict", attempt(lambda: sd_c.note), attempt(lambda: sd_d.note))


# ── 2. The internal name is not an attribute ─────────────────────────────────
print("== attribute isolation")

plain = io.StringIO("payload")
print("hasattr", hasattr(plain, NAME), hasattr(pat, NAME), hasattr(day, NAME), hasattr(arr, NAME))
print("getattr", attempt(lambda: getattr(plain, NAME)))
print("dir", NAME in dir(plain), NAME in dir(pat), NAME in dir(io.StringIO))
print("vars", vars(plain))
setattr(plain, NAME, 123)
print("set on StringIO", getattr(plain, NAME), vars(plain), repr(plain.getvalue()))
print("del", attempt(lambda: delattr(plain, NAME)), hasattr(plain, NAME), repr(plain.read()))
print("set on Pattern", attempt(lambda: setattr(pat, NAME, 1)), pat.pattern)
print("set on date", attempt(lambda: setattr(day, NAME, 1)), day.isoformat())
print("set on array", attempt(lambda: setattr(arr, NAME, 1)), arr.tolist())


class SlotIO(io.StringIO):
    __slots__ = (NAME, "extra")


slot_io = SlotIO("slotted")
print("slots before", hasattr(slot_io, NAME), attempt(lambda: getattr(slot_io, NAME)))
setattr(slot_io, NAME, 123)
slot_io.extra = "x"
print("slots after", getattr(slot_io, NAME), repr(slot_io.read()), slot_io.tell())
print("slots copy", attempt(lambda: getattr(copy.copy(slot_io), NAME)))


class ClassAttrIO(io.StringIO):
    __pyrust_native_state__ = "class-level"


cattr = ClassAttrIO("cls")
print("class attr", getattr(cattr, NAME), repr(cattr.read()))


class SubDay(datetime.date):
    pass


sday = SubDay(2001, 1, 1)
setattr(sday, NAME, 123)
print("date subclass attr", getattr(sday, NAME), sday.year, sday.isoformat(), vars(sday))


# ── 3. __dict__ replacement keeps the payload (#1981) ────────────────────────
print("== __dict__ replacement")



class Arr(array.array):
    pass


replaced = Arr("h", [7, 8, 9])
replaced.before = 1
replaced.__dict__ = {}
print("empty dict", vars(replaced), replaced.tolist(), len(replaced))
replaced.__dict__ = {NAME: "spoof", "x": [1]}
print("spoof dict", getattr(replaced, NAME), replaced.pop(), replaced.tolist())
rc = copy.copy(replaced)
rd = copy.deepcopy(replaced)
print("spoof copy", rc.tolist(), rd.tolist(), type(rc).__name__, type(rd).__name__)
print("spoof copy dict", attempt(lambda: rc.x), attempt(lambda: rd.x))
print("spoof pickle", pickle.loads(pickle.dumps(replaced)).tolist())

rday = Day(1999, 12, 31)
rday.__dict__ = {NAME: 0}
print("date dict", rday.isoformat(), getattr(rday, NAME), copy.copy(rday) == rday)
rday.__dict__ = {}
print("date dict cleared", vars(rday), rday.toordinal(), copy.deepcopy(rday).isoformat())


# ── 4. __class__ reassignment ────────────────────────────────────────────────
print("== __class__")


class OtherIO(io.StringIO):
    def kind(self):
        return "other"


moved = TaggedIO("first\nsecond\n")
moved.readline()
moved.__class__ = OtherIO
print("compatible", type(moved).__name__, moved.kind(), repr(moved.readline()), moved.tell())
print("incompatible", attempt(lambda: setattr(moved, "__class__", Day)))
print("still works", repr(moved.getvalue()), type(moved).__name__)
moved.__class__ = TaggedIO
print("moved back", type(moved).__name__, repr(moved.read()), copy.copy(moved).tell())

dmoved = Day(2010, 10, 10)
dmoved.__class__ = SubDay
print("date compatible", type(dmoved).__name__, dmoved.isoformat(), dmoved.weekday())


# ── 5. GC referents and cycles ───────────────────────────────────────────────
print("== gc")


class Node(io.StringIO):
    pass


node = Node("cyclic")
node.me = node
node_ref = weakref.ref(node)
del node
gc.collect()
print("stringio subclass cycle", node_ref() is None)

raw = io.StringIO("raw")
raw.me = raw
raw_ref = weakref.ref(raw)
del raw
gc.collect()
print("stringio cycle", raw_ref() is None)



def referent_names(obj):
    return sorted(type(r).__name__ for r in gc.get_referents(obj))


print("array referents", referent_names(arr))

# `Future` keeps its loop, callbacks and result in GC-traced native state.
loop = asyncio.new_event_loop()
traced = loop.create_future()
print("future referents", referent_names(traced))
callback = lambda f: None
traced.add_done_callback(callback)
print("future callback referents", referent_names(traced))
print("future callback visited", any(r is callback for r in gc.get_referents(traced)))
result = ["result"]
traced.remove_done_callback(callback)
traced.set_result(result)
print("future result referents", referent_names(traced))
print("future result visited", any(r is result for r in gc.get_referents(traced)))
del traced, callback, result

fut = loop.create_future()
fut_probe = weakref.ref(fut)
fut.add_done_callback(lambda f, keep=fut: None)
del fut
gc.collect()
print("future callback cycle", fut_probe() is None)


class Payload:
    pass


fut2 = loop.create_future()
payload = Payload()
payload.fut = fut2
fut2.set_result(payload)
payload_probe = weakref.ref(payload)
del fut2, payload
gc.collect()
print("future result cycle", payload_probe() is None)
loop.close()


# ── 6. pickle round-trips ────────────────────────────────────────────────────
print("== pickle")

for proto in (0, 2, pickle.HIGHEST_PROTOCOL):
    values = [
        day,
        moment,
        datetime.timedelta(seconds=-1),
        arr,
        array.array("d", [0.5, -1.25]),
        pat,
        io.StringIO("pickled"),
        collections.deque([1, 2], maxlen=3),
        Day(2022, 2, 2),
    ]
    out = []
    for value in values:
        loaded = attempt(lambda value=value: pickle.loads(pickle.dumps(value, proto)))
        out.append(loaded if not loaded.startswith("<_io") else "StringIO")
    print(proto, out)

sio_state = io.StringIO("state")
sio_state.read(2)
sio_back = pickle.loads(pickle.dumps(sio_state))
print("stringio pickle", repr(sio_back.getvalue()), sio_back.tell())
print("pattern pickle", pickle.loads(pickle.dumps(pat)) == pat)


# ── 7. Replacing the payload ─────────────────────────────────────────────────
print("== replace")

again = io.StringIO("old")
again.read()
again.__init__("new value")
print("reinit", repr(again.getvalue()), again.tell())
again.__setstate__(("restored", "\n", 3, {"a": 1}))
print("setstate", repr(again.getvalue()), again.tell(), vars(again))
print("bad setstate", attempt(lambda: again.__setstate__(("x",))))
print("after bad", repr(again.getvalue()), again.tell())
again.close()
print("closed", again.closed, attempt(again.getvalue))
uninit = io.StringIO.__new__(io.StringIO)
print("uninitialized", attempt(uninit.getvalue), attempt(lambda: copy.copy(uninit)))
