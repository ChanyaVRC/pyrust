"""Adversarial CPython 3.12.3 parity tests for issue #4126 (v13 Z4).

Exercises finalizer-armed fast paths across:
1. Late `Cls.__del__ = f` attachment BEFORE any prior arming (unarmed -> armed)
   and AFTER `open(os.devnull).close()` armed finalizers (cache invalidation).
2. Base class gaining `Base.__del__ = f` after subclass instances already exist
   (single inheritance and multiple inheritance / MRO `class_epoch` invalidation).
3. Removing `del Cls.__del__` mid-run and re-adding it later.
4. `__del__` on exception subclasses (both defined upfront and late-attached)
   raised as bare class (`raise Cls`) and with args (`raise Cls("x")`) in loops.
5. PEP 442 resurrection (runs once on first drop, never repeats on second drop).
6. PEP 442 cyclic GC ordering (weakref callback before `__del__`) + live weakref
   callbacks on non-finalizable instances while finalizers are armed + bound
   method holding last reference.
7. Generator finalization (`GeneratorExit` on drop, #3739) and forgotten open
   file flush on drop (#3318) using `tempfile.TemporaryDirectory()`.
8. `threading.Thread` teardown with pending finalizers.
"""

import gc
import os
import tempfile
import threading
import weakref

# ---------------------------------------------------------------------------
# 1a. Late Cls.__del__ attached BEFORE finalizers were ever armed.
# (Must run before any open() or class defining __del__!)
# ---------------------------------------------------------------------------
log_1a = []


class PreArm:
    def __init__(self, tag):
        self.tag = tag


p1 = PreArm("pre1")
p2 = PreArm("pre2")
del p1  # dropped while unarmed; must not fire anything


def _prearm_del(self):
    log_1a.append(self.tag)


PreArm.__del__ = _prearm_del
del p2  # created while unarmed, dropped after __del__ attached
p3 = PreArm("pre3")
del p3
assert log_1a == ["pre2", "pre3"], f"1a failed: {log_1a}"
print("1a ok:", log_1a)

# ---------------------------------------------------------------------------
# 1b. Arm via open(os.devnull).close(), warm negative del_slot_cache, then
# attach __del__ to a class with existing instances.
# ---------------------------------------------------------------------------
open(os.devnull, "rb").close()

log_1b = []


class AfterOpen:
    def __init__(self, tag):
        self.tag = tag


# Drop a throwaway instance to populate del_slot_cache = (ver, epoch, False).
AfterOpen("warm")
a1 = AfterOpen("existing")


def _after_open_del(self):
    log_1b.append(self.tag)


AfterOpen.__del__ = _after_open_del
del a1
a2 = AfterOpen("new")
del a2
assert log_1b == ["existing", "new"], f"1b failed: {log_1b}"
print("1b ok:", log_1b)

# ---------------------------------------------------------------------------
# 2. Base class gaining __del__ after subclass instances exist (single + MI).
# ---------------------------------------------------------------------------
log_2 = []


class Base:
    def __init__(self, tag):
        self.tag = tag


class Sub(Base):
    pass


# Warm Sub's negative del_slot_cache before mutating Base.
Sub("warm")
s_old = Sub("sub_old")


def _base_del(self):
    log_2.append(("base", self.tag))


Base.__del__ = _base_del
del s_old
s_new = Sub("sub_new")
del s_new
assert log_2 == [("base", "sub_old"), ("base", "sub_new")], f"2a failed: {log_2}"

log_2b = []


class Left:
    pass


class Right:
    pass


class Multi(Left, Right):
    def __init__(self, tag):
        self.tag = tag


Multi("warm")
m_old = Multi("m_old")
Right.__del__ = lambda self: log_2b.append(("right", self.tag))
del m_old
m_new = Multi("m_new")
del m_new
assert log_2b == [("right", "m_old"), ("right", "m_new")], f"2b failed: {log_2b}"
print("2 ok:", log_2, log_2b)

# ---------------------------------------------------------------------------
# 3. Removing del Cls.__del__ mid-run and re-adding it later.
# ---------------------------------------------------------------------------
log_3 = []


class Toggle:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        log_3.append(("v1", self.tag))


t1 = Toggle("t1")
del t1
del Toggle.__del__
t2 = Toggle("t2")
del t2  # must NOT fire, and warms negative del_slot_cache
t3 = Toggle("t3")  # created while __del__ is absent
Toggle.__del__ = lambda self: log_3.append(("v2", self.tag))
del t3  # must fire v2
t4 = Toggle("t4")
del t4
assert log_3 == [("v1", "t1"), ("v2", "t3"), ("v2", "t4")], f"3 failed: {log_3}"
print("3 ok:", log_3)

# ---------------------------------------------------------------------------
# 4. __del__ on exception subclasses (upfront and late-attached), bare raise
#    and arg raise in loops.
# ---------------------------------------------------------------------------
exc_del_count = 0


class MyErr(ValueError):
    def __del__(self):
        global exc_del_count
        exc_del_count += 1


for _ in range(5):
    try:
        raise MyErr
    except MyErr:
        pass

for i in range(5):
    try:
        raise MyErr(f"m{i}")
    except MyErr as e:
        assert e.args == (f"m{i}",)

gc.collect()
assert exc_del_count == 10, f"4a failed: {exc_del_count}"

late_exc_count = 0


class LateErr(ValueError):
    pass


# Warm LateErr's negative del_slot_cache on both bare raise and arg raise.
for _ in range(3):
    try:
        raise LateErr
    except LateErr:
        pass
    try:
        raise LateErr("warm")
    except LateErr:
        pass

held_late = LateErr("held")


def _late_exc_del(self):
    global late_exc_count
    late_exc_count += 1


LateErr.__del__ = _late_exc_del
del held_late
for _ in range(3):
    try:
        raise LateErr
    except LateErr:
        pass
    try:
        raise LateErr("hot")
    except LateErr as e:
        assert e.args == ("hot",)

gc.collect()
assert late_exc_count == 7, f"4b failed: {late_exc_count}"
print("4 ok:", exc_del_count, late_exc_count)

# ---------------------------------------------------------------------------
# 5. PEP 442 resurrection: first drop resurrects, second drop does NOT repeat.
# ---------------------------------------------------------------------------
resurrected = []
res_log = []


class Phoenix:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        res_log.append(self.tag)
        if not resurrected:
            resurrected.append(self)


ph = Phoenix("once")
del ph
assert res_log == ["once"] and len(resurrected) == 1, f"5a failed: {res_log}"
resurrected.clear()
gc.collect()
assert res_log == ["once"], f"5b failed (repeated __del__): {res_log}"
print("5 ok:", res_log)

# ---------------------------------------------------------------------------
# 6. PEP 442 cycle GC ordering (weakref callback before __del__), non-del
#    weakref callback while armed, and bound-method last reference.
# ---------------------------------------------------------------------------
events_6 = []


class CycleNode:
    def __init__(self, name):
        self.name = name

    def __del__(self):
        events_6.append(("del", self.name))


c1 = CycleNode("a")
c2 = CycleNode("b")
c1.other = c2
c2.other = c1
wr_c1 = weakref.ref(c1, lambda r: events_6.append(("wr", "a")))
del c1, c2
gc.collect()
assert events_6[0] == ("wr", "a"), f"6a weakref must run before __del__: {events_6}"
assert ("del", "a") in events_6 and ("del", "b") in events_6, f"6a missing del: {events_6}"
assert wr_c1() is None

# Non-finalizable object with weakref callback while finalizers are armed.
wr_plain_log = []


class Plain:
    def ping(self):
        return 1


Plain()  # warm negative del_slot_cache
pl = Plain()
wr_pl = weakref.ref(pl, lambda r: wr_plain_log.append("plain_dead"))
del pl
assert wr_plain_log == ["plain_dead"] and wr_pl() is None, f"6b failed: {wr_plain_log}"

# Bound method holding the sole remaining reference to an instance.
bm_log = []


class BmPlain:
    def m(self):
        return 1


bm_p = BmPlain().m
wr_bm = weakref.ref(bm_p.__self__, lambda r: bm_log.append("bm_plain_wr"))
del bm_p
assert bm_log == ["bm_plain_wr"] and wr_bm() is None, f"6c failed: {bm_log}"


class BmDel:
    def m(self):
        return 2

    def __del__(self):
        bm_log.append("bm_del")


bm_d = BmDel().m
del bm_d
assert bm_log == ["bm_plain_wr", "bm_del"], f"6d failed: {bm_log}"
print("6 ok:", events_6[0], wr_plain_log, bm_log)

# ---------------------------------------------------------------------------
# 7. Generator finalization (#3739) and forgotten open file flush (#3318).
# ---------------------------------------------------------------------------
gen_log = []


def tracked_gen():
    try:
        yield "v1"
        yield "v2"
    except GeneratorExit:
        gen_log.append("gen_exit")
        raise


g = tracked_gen()
assert next(g) == "v1"
del g
assert gen_log == ["gen_exit"], f"7a failed: {gen_log}"

with tempfile.TemporaryDirectory() as tmpdir:
    fpath = os.path.join(tmpdir, "unclosed_4126.txt")

    def write_and_forget(path):
        f = open(path, "w", encoding="utf-8")
        f.write("flushed-on-drop-4126\n")
        # intentionally drop without calling f.close()

    write_and_forget(fpath)
    gc.collect()
    with open(fpath, "r", encoding="utf-8") as rf:
        content = rf.read()
    assert content == "flushed-on-drop-4126\n", f"7b failed: {content!r}"
print("7 ok:", gen_log, content.strip())

# ---------------------------------------------------------------------------
# 8. threading.Thread teardown with pending finalizers.
# ---------------------------------------------------------------------------
thread_log = []


class ThreadItem:
    def __init__(self, idx):
        self.idx = idx

    def __del__(self):
        thread_log.append(self.idx)


class ThreadErr(RuntimeError):
    def __del__(self):
        thread_log.append("err")


def worker():
    items = [ThreadItem(i) for i in range(4)]
    del items
    try:
        raise ThreadErr("boom")
    except ThreadErr:
        pass
    # Also drop a non-finalizable exception & plain object in the worker thread.
    for _ in range(10):
        try:
            raise ValueError
        except ValueError:
            pass
        Plain()


th = threading.Thread(target=worker)
th.start()
th.join()
gc.collect()
assert sorted(x for x in thread_log if isinstance(x, int)) == [0, 1, 2, 3], f"8a failed: {thread_log}"
assert thread_log.count("err") == 1, f"8b failed: {thread_log}"
print("8 ok:", sorted(x for x in thread_log if isinstance(x, int)), thread_log.count("err"))
print("ALL_4126_PARITY_OK")
