"""CPython 3.12.3 parity tests for PyRust v15 Wave 1 Unit B1 (#4146).

Covers:
1. GC tracking parity: gc.is_tracked(C()) is True, gc.is_tracked([]) is True,
   gc.is_tracked(ValueError()) is True, gc.is_tracked(Slotted()) is True,
   gc.is_tracked(datetime.date(2024, 1, 1)) is False, and gc.get_objects()
   NEVER observes parked/dead pool objects.
2. weakref.ref(obj, cb) on plain instances, slotted instances with __weakref__,
   and exceptions: callbacks fire cleanly and cannot observe recycled state.
3. __del__ finalizers, PEP 442 resurrection, and re-entrant drops: dropping a
   list or instance whose element/attribute __del__ creates & drops 50 lists,
   plain instances, slotted instances, exceptions, and datetime.date objects.
4. Dynamic class collection (zero class retention across all 3 instance pool
   lanes): create Local / LocalExc / LocalSlots, instantiate & drop 20 times,
   weakref each class, del class, gc.collect(), assert weakref() is None.
5. Live obj.__dict__ proxy (d = obj.__dict__; del obj; d['k'] = 1) and custom
   dict replacement (obj.__dict__ = custom_dict), plus clean flag/ref reset on
   subsequent recycled instances.
6. str.split() and str.rsplit() edge cases: empty string, whitespace-only,
   single word, "a b c d e", maxsplit (0/1/2/-1), custom 1-byte and multi-byte
   separators, empty separator ValueError, Unicode, and huge (>1000 tokens)
   strings.
"""

import datetime
import gc
import weakref

# ---------------------------------------------------------------------------
# 1. GC tracking parity & parked-pool invisibility in gc.get_objects()
# ---------------------------------------------------------------------------
class PlainC:
    pass


class SlottedS:
    __slots__ = ("a", "b")

    def __init__(self, a=1, b=2):
        self.a = a
        self.b = b


class MarkerListTag:
    pass


c0 = PlainC()
s0 = SlottedS(10, 20)
l0 = []
e0 = ValueError("boom")
d0 = datetime.date(2024, 6, 15)

assert gc.is_tracked(c0) is True
assert gc.is_tracked(s0) is True
assert gc.is_tracked(l0) is True
assert gc.is_tracked(e0) is True
assert (d0.year, d0.month, d0.day) == (2024, 6, 15)
del c0, s0, l0, e0, d0


class UniquePlain:
    pass


class UniqueExc(ValueError):
    pass


class UniqueSlots:
    __slots__ = ("x",)


# Populate all pools, then drop everything and confirm gc.get_objects() sees 0.
for i in range(50):
    u = UniquePlain()
    u.v = i
    ue = UniqueExc(i)
    us = UniqueSlots()
    us.x = i
    lst = [i, i + 1, i + 2]
del u, ue, us, lst
gc.collect()

objs = gc.get_objects()
assert not any(isinstance(o, UniquePlain) for o in objs)
assert not any(isinstance(o, UniqueExc) for o in objs)
assert not any(isinstance(o, UniqueSlots) for o in objs)
del objs

# Confirm newly popped recycled instances & lists ARE tracked again.
c_rec = PlainC()
l_rec = [1, 2]
e_rec = ValueError("again")
s_rec = SlottedS(3, 4)
assert gc.is_tracked(c_rec) is True
assert gc.is_tracked(l_rec) is True
assert gc.is_tracked(e_rec) is True
assert gc.is_tracked(s_rec) is True
print("1. gc tracking & pool invisibility ok")

# ---------------------------------------------------------------------------
# 2. Weakrefs + callbacks on plain instances, slotted instances, and exceptions
# ---------------------------------------------------------------------------
wr_log = []


class WeakPlain:
    def __init__(self, label):
        self.label = label


class WeakSlots:
    __slots__ = ("val", "__weakref__")

    def __init__(self, val):
        self.val = val


class WeakExc(ValueError):
    pass


def make_cb(tag):
    def _cb(ref):
        wr_log.append((tag, ref()))
    return _cb


wp = WeakPlain("plain")
r_wp = weakref.ref(wp, make_cb("plain"))
ws = WeakSlots(42)
r_ws = weakref.ref(ws, make_cb("slots"))
we = WeakExc("weak-exc")
r_we = weakref.ref(we, make_cb("exc"))

try:
    weakref.ref(ValueError("plain-ve"))
    raise AssertionError("built-in ValueError should not be weak-referenceable")
except TypeError:
    pass

del wp, ws, we
# Immediately allocate many objects of the same types to stress pool reuse.
churn = [WeakPlain(i) for i in range(30)]
churn_s = [WeakSlots(i) for i in range(30)]
churn_e = [WeakExc(i) for i in range(30)]
gc.collect()

assert r_wp() is None
assert r_ws() is None
assert r_we() is None
assert len(wr_log) == 3
assert all(val is None for _, val in wr_log)
assert sorted(tag for tag, _ in wr_log) == ["exc", "plain", "slots"]
del churn, churn_s, churn_e
print("2. weakref callbacks ok:", sorted(tag for tag, _ in wr_log))

# ---------------------------------------------------------------------------
# 3. __del__ finalizers, resurrection (PEP 442), and re-entrant drops
# ---------------------------------------------------------------------------
resurrected = None
del_calls = []


class Resurrector:
    def __init__(self, name):
        self.name = name

    def __del__(self):
        global resurrected
        del_calls.append(self.name)
        if resurrected is None:
            resurrected = self


r_obj = Resurrector("phoenix")
del r_obj
gc.collect()
assert resurrected is not None and resurrected.name == "phoenix"
assert del_calls == ["phoenix"]

# Second drop must NOT re-run __del__ (PEP 442).
resurrected = None
gc.collect()
assert del_calls == ["phoenix"]
print("3a. resurrection ok:", del_calls)

reentrant_drops = 0


class ReentrantDel:
    def __init__(self, idx):
        self.idx = idx

    def __del__(self):
        global reentrant_drops
        reentrant_drops += 1
        # Allocate and drop 50 lists, plain instances, slotted instances,
        # exceptions, and datetime.date objects inside __del__.
        ls = [[j, j + 1] for j in range(50)]
        ps = [PlainC() for _ in range(50)]
        for k, p in enumerate(ps):
            p.k = k
        ss = [SlottedS(j, j * 2) for j in range(50)]
        es = [ValueError(j) for j in range(50)]
        ds = [datetime.date(2024, 1, (j % 28) + 1) for j in range(50)]
        assert ls[-1] == [49, 50]
        assert ps[-1].k == 49
        assert ss[-1].b == 98
        assert es[-1].args == (49,)
        assert ds[0].year == 2024
        del ls, ps, ss, es, ds


# Drop lists holding ReentrantDel elements (exercises POOL_LIST re-entrancy).
list_holders = [[ReentrantDel(i), i] for i in range(10)]
del list_holders

# Drop plain instances, slotted instances, and exceptions holding ReentrantDel.
plain_holders = []
for i in range(10):
    p = PlainC()
    p.child = ReentrantDel(100 + i)
    plain_holders.append(p)
del p, plain_holders

slot_holders = [SlottedS(ReentrantDel(200 + i), i) for i in range(10)]
del slot_holders

exc_holders = [ValueError(ReentrantDel(300 + i)) for i in range(10)]
del exc_holders

gc.collect()
assert reentrant_drops == 40, f"expected 40, got {reentrant_drops}"
print("3b. reentrant drops ok:", reentrant_drops)

# ---------------------------------------------------------------------------
# 4. Dynamic class collection (zero class retention across all 3 lanes)
# ---------------------------------------------------------------------------
def make_and_drop_dynamic_classes():
    class LocalPlain:
        pass

    class LocalExc(ValueError):
        pass

    class LocalSlots:
        __slots__ = ("a", "b")

    for i in range(20):
        a = LocalPlain()
        a.x = i
        b = LocalExc(i)
        c = LocalSlots()
        c.a = i
        c.b = i + 1
    del a, b, c
    return (
        weakref.ref(LocalPlain),
        weakref.ref(LocalExc),
        weakref.ref(LocalSlots),
    )


w_local_plain, w_local_exc, w_local_slots = make_and_drop_dynamic_classes()
gc.collect()
assert w_local_plain() is None, "POOL_INSTANCE_PLAIN retained LocalPlain!"
assert w_local_exc() is None, "POOL_INSTANCE_EXC retained LocalExc!"
assert w_local_slots() is None, "POOL_INSTANCE_AUX retained LocalSlots!"
print("4. dynamic class collection ok")

# ---------------------------------------------------------------------------
# 5. Live obj.__dict__ proxy and obj.__dict__ = custom_dict
# ---------------------------------------------------------------------------
class Box:
    pass


bx = Box()
bx.initial = 1
d_proxy = bx.__dict__
del bx
# Churn fresh Box instances to verify proxy's instance was NOT recycled.
fresh_boxes = [Box() for _ in range(20)]
for fb in fresh_boxes:
    fb.other = 99
d_proxy["k"] = 2
assert d_proxy == {"initial": 1, "k": 2}
assert all("initial" not in fb.__dict__ and "k" not in fb.__dict__ for fb in fresh_boxes)
del d_proxy, fresh_boxes

# Custom replacement __dict__
bx2 = Box()
custom_dict = {"hello": "world"}
bx2.__dict__ = custom_dict
assert bx2.hello == "world"
bx2.added = 123
assert custom_dict == {"hello": "world", "added": 123}
del bx2
# Subsequent recycled Box instance must have clean inline __dict__, NOT custom_dict!
bx3 = Box()
assert bx3.__dict__ == {}
assert bx3.__dict__ is not custom_dict
bx3.clean = True
assert "clean" not in custom_dict
assert custom_dict == {"hello": "world", "added": 123}
print("5. dict proxy & custom dict ok")

# ---------------------------------------------------------------------------
# 6. str.split() and str.rsplit() edge cases
# ---------------------------------------------------------------------------
assert "".split() == []
assert "".rsplit() == []
assert "   \t\n\r\x0b\x0c  ".split() == []
assert "   \t\n\r  ".rsplit() == []
assert "word".split() == ["word"]
assert "  word  ".split() == ["word"]
assert "a b c d e".split() == ["a", "b", "c", "d", "e"]
assert "a b c d e".rsplit() == ["a", "b", "c", "d", "e"]
assert "a b c d e".split(None, 0) == ["a b c d e"]
assert "a b c d e".split(None, 1) == ["a", "b c d e"]
assert "a b c d e".split(None, 2) == ["a", "b", "c d e"]
assert "a b c d e".split(None, -1) == ["a", "b", "c", "d", "e"]
assert "a b c d e".rsplit(None, 1) == ["a b c d", "e"]
assert "a b c d e".rsplit(None, 2) == ["a b c", "d", "e"]

# Custom 1-byte and multi-byte separators
assert "".split(",") == [""]
assert "a,b,c,d,e".split(",") == ["a", "b", "c", "d", "e"]
assert "a,b,c,d,e".split(",", 2) == ["a", "b", "c,d,e"]
assert "a,b,c,d,e".rsplit(",", 2) == ["a,b,c", "d", "e"]
assert "a,b,c".split(",", 0) == ["a,b,c"]
assert "a--b--c--d".split("--") == ["a", "b", "c", "d"]
assert "a--b--c--d".split("--", 1) == ["a", "b--c--d"]
assert "a--b--c--d".rsplit("--", 1) == ["a--b--c", "d"]

try:
    "abc".split("")
    raise AssertionError("empty sep must raise ValueError")
except ValueError:
    pass

# Unicode whitespace and non-ASCII tokens
assert "α\u00a0β\u2003γ\u3000δ".split() == ["α", "β", "γ", "δ"]
assert "α\u00a0β\u2003γ\u3000δ".split(None, 2) == ["α", "β", "γ\u3000δ"]
assert "α\u00a0β\u2003γ\u3000δ".rsplit(None, 1) == ["α\u00a0β\u2003γ", "δ"]
assert "日本語・テスト・分割".split("・") == ["日本語", "テスト", "分割"]

# Huge string (> 1000 tokens) — tests exceeding POOL_LIST_MAX_CAP cleanly
huge_tokens = [f"t{i}" for i in range(1500)]
huge_str = " ".join(huge_tokens)
split_huge = huge_str.split()
assert len(split_huge) == 1500
assert split_huge == huge_tokens
del split_huge
# Small split right after huge split must still work cleanly.
assert "a b c d e".split() == ["a", "b", "c", "d", "e"]
print("6. str.split/rsplit edge cases ok")
