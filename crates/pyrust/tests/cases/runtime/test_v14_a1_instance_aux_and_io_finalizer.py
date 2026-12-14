"""CPython 3.12.3 parity tests for PyRust v14 Wave 1 Unit A1 (#4130).

Covers:
1. Exact io.BytesIO / io.StringIO explicit __del__() still closes streams
   (both before and after finalizers are armed).
2. Subclasses of io.BytesIO and io.StringIO overriding close() or __del__()
   still finalize on drop, even when defined AFTER exact BytesIO/StringIO
   instances were created and dropped (proves del_slot_cache is not poisoned).
3. gc.is_tracked(io.BytesIO()) is True, gc.is_tracked(io.StringIO()) is True,
   gc.get_referents(...) parity, and cyclic collection of memory streams.
4. copy.copy / copy.deepcopy on datetime.date, datetime.datetime,
   datetime.timedelta, re.Match, re.Pattern, io.StringIO, io.BytesIO, and
   __slots__ instances (including wide >2 slots and subclasses).
5. Re-entrant drop safety: __slots__ and inline-entry attributes holding
   objects whose __del__ allocates and drops >32 more slotted, inline-entry,
   and inline-native-state instances (proves TLS pool re-entrancy safety).
6. Wide instance (>16 attrs) triggering Option<Box<HashMap>> index creation,
   lookup, overwrite, shift-remove rebuild, and fallback below threshold.
7. re.Match with 6 capturing groups (7 Regs entries, inline cap 8) and 10
   capturing groups (11 Regs entries, heap spill) parity.
"""

import copy
import datetime
import gc
import io
import os
import re
import weakref

# ---------------------------------------------------------------------------
# 1. Exact BytesIO / StringIO before any finalizer is armed
# ---------------------------------------------------------------------------
b0 = io.BytesIO(b"hello")
assert not b0.closed
b0.__del__()
assert b0.closed
del b0

s0 = io.StringIO("world")
assert not s0.closed
s0.__del__()
assert s0.closed
del s0

# Create and drop many exact instances before defining subclasses.
for _ in range(32):
    _b = io.BytesIO(b"abc")
    _s = io.StringIO("xyz")
del _b, _s
print("1. exact pre-arm ok")

# ---------------------------------------------------------------------------
# 2. Subclasses of BytesIO / StringIO defined AFTER exact instances dropped
# ---------------------------------------------------------------------------
sub_events = []


class SubBytesClose(io.BytesIO):
    def close(self):
        if not self.closed:
            sub_events.append("SubBytesClose.close")
        super().close()


class SubStringClose(io.StringIO):
    def close(self):
        if not self.closed:
            sub_events.append("SubStringClose.close")
        super().close()


class SubBytesDel(io.BytesIO):
    def __del__(self):
        sub_events.append("SubBytesDel.__del__")
        super().__del__()


class SubStringDel(io.StringIO):
    def __del__(self):
        sub_events.append("SubStringDel.__del__")
        super().__del__()


sb1 = SubBytesClose(b"1")
del sb1
ss1 = SubStringClose("2")
del ss1
sb2 = SubBytesDel(b"3")
del sb2
ss2 = SubStringDel("4")
del ss2
gc.collect()
assert sub_events == [
    "SubBytesClose.close",
    "SubStringClose.close",
    "SubBytesDel.__del__",
    "SubStringDel.__del__",
], f"unexpected sub_events: {sub_events}"
print("2. subclass finalizers ok:", sub_events)

# Now arm finalizers via real file too, and verify exact BytesIO/StringIO still
# behave identically on explicit __del__ and normal drop.
open(os.devnull, "rb").close()

b1 = io.BytesIO(b"x")
b1.__del__()
assert b1.closed
s1 = io.StringIO("x")
s1.__del__()
assert s1.closed

for _ in range(32):
    _b2 = io.BytesIO(b"armed")
    _s2 = io.StringIO("armed")
del _b2, _s2
print("2b. exact post-arm ok")

# ---------------------------------------------------------------------------
# 3. GC tracking, referents, and cyclic collection
# ---------------------------------------------------------------------------
bio_gc = io.BytesIO(b"gc")
sio_gc = io.StringIO("gc")
assert gc.is_tracked(bio_gc) is True
assert gc.is_tracked(sio_gc) is True
assert io.BytesIO in gc.get_referents(bio_gc)
assert io.StringIO in gc.get_referents(sio_gc)
assert not any(type(r).__name__ == "_native_state" for r in gc.get_referents(bio_gc))
assert not any(type(r).__name__ == "_native_state" for r in gc.get_referents(sio_gc))

marker = ["sentinel"]
bio_gc.extra = marker
sio_gc.extra = marker
d_bio = bio_gc.__dict__
d_sio = sio_gc.__dict__
assert d_bio in gc.get_referents(bio_gc)
assert d_sio in gc.get_referents(sio_gc)
print(
    "3. gc.is_tracked:",
    gc.is_tracked(bio_gc),
    gc.is_tracked(sio_gc),
    io.BytesIO in gc.get_referents(bio_gc),
    io.StringIO in gc.get_referents(sio_gc),
)

# Cyclic garbage with exact memory streams and subclasses
raw_b = io.BytesIO(b"raw_cyc")
raw_b.self_ref = raw_b
w_raw_b = weakref.ref(raw_b)
del raw_b

raw_s = io.StringIO("raw_cyc")
raw_s.self_ref = raw_s
w_raw_s = weakref.ref(raw_s)
del raw_s


class CycBytes(io.BytesIO):
    pass


cb = CycBytes(b"cyc")
cb.self_ref = cb
w_cb = weakref.ref(cb)
del cb
gc.collect()
assert w_raw_b() is None and w_raw_s() is None and w_cb() is None
print("3b. cyclic stream collected ok")

# ---------------------------------------------------------------------------
# 4. copy.copy / copy.deepcopy across inline native-state & __slots__ types
# ---------------------------------------------------------------------------
d = datetime.date(2026, 12, 14)
dt = datetime.datetime(2026, 12, 14, 16, 30, 45, 123456, tzinfo=datetime.timezone.utc)
td = datetime.timedelta(days=5, seconds=12, microseconds=34)

for val in (d, dt, td):
    c = copy.copy(val)
    dc = copy.deepcopy(val)
    assert c == val and dc == val and type(c) is type(val) and type(dc) is type(val)


class SubDate(datetime.date):
    pass


sd = SubDate(2026, 12, 14)
sd_c = copy.copy(sd)
sd_d = copy.deepcopy(sd)
assert sd_c == sd and sd_d == sd and type(sd_c) is SubDate and type(sd_d) is SubDate


class SubSio(io.StringIO):
    pass


ss_cp = SubSio("abc")
ss_cp.meta = [1, 2]
ss_c = copy.copy(ss_cp)
ss_d = copy.deepcopy(ss_cp)
assert ss_c.getvalue() == "abc" and ss_d.getvalue() == "abc"
assert ss_c.meta is ss_cp.meta
assert ss_d.meta == ss_cp.meta and ss_d.meta is not ss_cp.meta

pat = re.compile(r"(?P<k>[a-z]+)=(\d+)")
m = pat.search("alpha=42")
assert copy.copy(pat) is pat and copy.deepcopy(pat) is pat
assert copy.copy(m) is m and copy.deepcopy(m) is m
assert m.group(0) == "alpha=42" and m.groupdict() == {"k": "alpha"}

sio = io.StringIO("line1\nline2\n")
sio.readline()
sio_c = copy.copy(sio)
sio_d = copy.deepcopy(sio)
assert sio_c is not sio and sio_d is not sio
assert sio_c.tell() == sio.tell() == sio_d.tell()
sio_c.write("X")
assert sio.getvalue() == "line1\nline2\n"
assert sio_d.getvalue() == "line1\nline2\n"

bio = io.BytesIO(b"abcdef")
bio.seek(2)
bio_c = copy.copy(bio)
bio_d = copy.deepcopy(bio)
assert bio_c is not bio and bio_d is not bio
assert bio_c.read(2) == b"cd" and bio_d.read(2) == b"cd" and bio.read(2) == b"cd"


class Slots2:
    __slots__ = ("a", "b")

    def __init__(self, a, b):
        self.a = a
        self.b = b


class Slots4:
    __slots__ = ("a", "b", "c", "d")

    def __init__(self, a, b, c, d):
        self.a = a
        self.b = b
        self.c = c
        self.d = d


sl2 = Slots2([1], {"k": 2})
sl2_c = copy.copy(sl2)
sl2_d = copy.deepcopy(sl2)
assert sl2_c.a is sl2.a and sl2_d.a == sl2.a and sl2_d.a is not sl2.a
assert sl2_c.b is sl2.b and sl2_d.b == sl2.b and sl2_d.b is not sl2.b

sl4 = Slots4([10], [20], [30], [40])
sl4_c = copy.copy(sl4)
sl4_d = copy.deepcopy(sl4)
assert sl4_c.d is sl4.d and sl4_d.d == [40] and sl4_d.d is not sl4.d
print("4. copy/deepcopy ok")

# ---------------------------------------------------------------------------
# 5. Re-entrant drop safety for SPARE_NATIVE_STATE_AUX & SPARE_INLINE_ENTRIES
# ---------------------------------------------------------------------------
reentrant_count = 0


class PlainBox:
    def __init__(self, x, y):
        self.x = x
        self.y = y


class TriggerOnDel:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        global reentrant_count
        reentrant_count += 1
        # Allocate and drop slotted, inline-entry, and inline-native-state objects
        # right inside __del__ to exercise TLS pool re-entrancy.
        tmp_slots = [Slots2(i, i + 1) for i in range(24)]
        tmp_plain = [PlainBox(i, i + 2) for i in range(24)]
        tmp_dates = [datetime.date(2026, 1, (i % 28) + 1) for i in range(24)]
        tmp_matches = [pat.search(f"k={i}") for i in range(24)]
        assert tmp_slots[-1].b == 24
        assert tmp_plain[-1].y == 25
        assert tmp_dates[0].year == 2026
        assert tmp_matches[-1].group(2) == "23"
        del tmp_slots, tmp_plain, tmp_dates, tmp_matches


holders_slots = [Slots2(TriggerOnDel(f"s{i}"), i) for i in range(20)]
holders_plain = [PlainBox(TriggerOnDel(f"p{i}"), i) for i in range(20)]
del holders_slots
del holders_plain
gc.collect()
assert reentrant_count == 40, f"expected 40 reentrant drops, got {reentrant_count}"
print("5. reentrant drop safety ok:", reentrant_count)

# ---------------------------------------------------------------------------
# 6. Wide instance (>16 attrs) Option<Box<HashMap>> index & shift-remove
# ---------------------------------------------------------------------------
class Wide:
    pass


w = Wide()
for i in range(25):
    setattr(w, f"a{i}", i * 10)
assert len(w.__dict__) == 25
assert w.a0 == 0 and w.a16 == 160 and w.a24 == 240
assert list(w.__dict__.keys()) == [f"a{i}" for i in range(25)]

# Overwrite via hash index
w.a17 = 999
assert w.a17 == 999

# Shift-remove while still wide (> 16), forcing index rebuild
for i in (0, 5, 10, 15, 20):
    delattr(w, f"a{i}")
assert len(w.__dict__) == 20
assert list(w.__dict__.keys()) == [f"a{i}" for i in range(25) if i not in (0, 5, 10, 15, 20)]
assert w.a17 == 999 and w.a24 == 240

# Drop below INDEX_THRESHOLD (<= 16), releasing boxed index cleanly
for i in range(1, 10):
    if hasattr(w, f"a{i}"):
        delattr(w, f"a{i}")
assert len(w.__dict__) == 12
assert w.a17 == 999 and w.a24 == 240

# Grow back above threshold (> 16)
for i in range(10):
    setattr(w, f"b{i}", i)
assert len(w.__dict__) == 22
assert w.b9 == 9 and w.a17 == 999
print("6. wide instance boxed index ok:", len(w.__dict__))

# ---------------------------------------------------------------------------
# 7. re::Regs inline cap 8 (6 groups = 7 regs) & heap spill (10 groups = 11 regs)
# ---------------------------------------------------------------------------
tok_pat = re.compile(
    r"(?P<NUM>\d+)|(?P<ID>[A-Za-z_]\w*)|(?P<OP>[+\-*/=])|(?P<LP>\()|(?P<RP>\))|(?P<WS>\s+)"
)
tokens = [
    (m.lastgroup, m.group(), m.span(), m.lastindex)
    for m in tok_pat.finditer("x = (12 + y) * 3")
    if m.lastgroup != "WS"
]
print("7a. re_tokenize 6-group ok:", len(tokens), tokens[0], tokens[-1])

many_pat = re.compile(
    r"(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)"
)
mm = many_pat.match("abcdefghij")
assert mm is not None
assert mm.groups() == ("a", "b", "c", "d", "e", "f", "g", "h", "i", "j")
assert mm.group(10) == "j" and mm.span(10) == (9, 10)
print("7b. re 10-group spill ok:", mm.groups())
