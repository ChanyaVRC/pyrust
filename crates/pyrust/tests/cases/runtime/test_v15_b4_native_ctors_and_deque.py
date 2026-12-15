# Adversarial CPython 3.12.3 parity suite for PyRust v15 Wave 2 Unit B4 (#4153):
#   1. NativeStatePayload::InlineOps + NativeInitFastFn for io.BytesIO / io.StringIO
#   2. Register-window NativeNewFastFn for datetime.{date,datetime,timedelta}
#      + 3..=7 inline-int fast parse in datetime.__new__
#   3. collections.deque consolidated GC-traced NativeState + NativeInitFastFn

import collections
import copy
import datetime
import gc
import io
import pickle
import sys
import weakref


def expect_exc(fn, exc_type, substr=None):
    try:
        fn()
    except exc_type as e:
        if substr is not None:
            assert substr in str(e), f"expected {substr!r} in {str(e)!r}"
        return type(e).__name__, str(e)
    raise AssertionError(f"expected {exc_type.__name__} from {fn}")


# ── 1. io.BytesIO & io.StringIO ──────────────────────────────────────────────

# 0-arg, 1-arg, bytes-like, None, keyword args
b0 = io.BytesIO()
assert b0.getvalue() == b""
assert b0.tell() == 0
assert not b0.closed
assert b0.write(b"abc") == 3
assert b0.getvalue() == b"abc"

b1 = io.BytesIO(b"hello\nworld\n")
assert b1.getvalue() == b"hello\nworld\n"
assert b1.readline() == b"hello\n"
assert b1.tell() == 6

# Warm loop over register-window fast init
bio_vals = [io.BytesIO(b"xy").getvalue() for _ in range(25)]
assert all(v == b"xy" for v in bio_vals)
bio_empty = [io.BytesIO().tell() for _ in range(25)]
assert all(v == 0 for v in bio_empty)

# Non-bytes buffer-protocol fallback
b_ba = io.BytesIO(bytearray(b"buf"))
assert b_ba.getvalue() == b"buf"
b_mv = io.BytesIO(memoryview(b"view"))
assert b_mv.getvalue() == b"view"
b_kw = io.BytesIO(initial_bytes=b"kwdata")
assert b_kw.getvalue() == b"kwdata"

expect_exc(lambda: io.BytesIO(123), TypeError)
expect_exc(lambda: io.BytesIO(b"a", b"b"), TypeError)

# Re-calling __init__ on an existing BytesIO resets buffer & cursor (even if closed)
b1.__init__(b"reset")
assert b1.getvalue() == b"reset"
assert b1.tell() == 0
b1.close()
assert b1.closed
expect_exc(lambda: b1.getvalue(), ValueError, "closed file.")
b1.__init__(b"reopened")
assert not b1.closed
assert b1.getvalue() == b"reopened"

# getbuffer() export lock raises BufferError on resize/close until released
b_exp = io.BytesIO(b"1234")
mv = b_exp.getbuffer()
assert bytes(mv) == b"1234"
mv[0] = ord("9")
assert b_exp.getvalue() == b"9234"
expect_exc(lambda: b_exp.write(b"123456"), BufferError)
expect_exc(lambda: b_exp.truncate(1), BufferError)
expect_exc(lambda: b_exp.close(), BufferError)
mv.release()
b_exp.write(b"ABCDEF")
assert b_exp.getvalue() == b"ABCDEF"
b_exp.close()
assert b_exp.closed

# Subclasses of BytesIO (with default __init__, custom __init__, and __del__)
class MyBIO(io.BytesIO):
    pass


mb = MyBIO(b"sub\nline2\n")
assert isinstance(mb, MyBIO) and isinstance(mb, io.BytesIO)
assert mb.getvalue() == b"sub\nline2\n"
mb.tag = 42
assert mb.tag == 42

del_log = []


class FinalizedBIO(io.BytesIO):
    def __del__(self):
        del_log.append("bio_del")
        super().__del__()


fb = FinalizedBIO(b"fin")
assert fb.getvalue() == b"fin"
del fb
gc.collect()
assert del_log == ["bio_del"]

# BytesIO line iteration (loop_step via InlineOps), partial break, and __next__ override
b_iter = io.BytesIO(b"l1\nl2\nl3")
lines = [line for line in b_iter]
assert lines == [b"l1\n", b"l2\n", b"l3"]
assert b_iter.tell() == 8

b_part = io.BytesIO(b"a\nb\nc\n")
seen = []
for line in b_part:
    seen.append(line)
    if len(seen) == 1:
        break
assert seen == [b"a\n"]
assert next(b_part) == b"b\n"
assert list(b_part) == [b"c\n"]

b_closed_iter = io.BytesIO(b"a\nb\n")
b_closed_iter.close()
expect_exc(lambda: list(b_closed_iter), ValueError, "closed file.")


class CustomNextBIO(io.BytesIO):
    def __next__(self):
        line = super().__next__()
        return line.upper()


assert list(CustomNextBIO(b"hi\nbye\n")) == [b"HI\n", b"BYE\n"]

# Pickle & copy for BytesIO
b_pk = io.BytesIO(b"pickled")
b_pk.seek(3)
b_pk.extra = "ok"
b_unpk = pickle.loads(pickle.dumps(b_pk))
assert b_unpk.getvalue() == b"pickled"
assert b_unpk.tell() == 3
assert b_unpk.extra == "ok"

b_cp = copy.copy(b_pk)
assert b_cp.getvalue() == b"pickled"
assert b_cp.tell() == 3
b_cp.write(b"!")
assert b_pk.getvalue() == b"pickled"

b_dcp = copy.deepcopy(b_pk)
assert b_dcp.getvalue() == b"pickled"
assert b_dcp.tell() == 3
assert b_dcp.extra == "ok"

# StringIO: 0-arg, 1-arg, None, kwargs, newline modes, re-init, subclasses, iteration, pickle
s0 = io.StringIO()
assert s0.getvalue() == ""
assert s0.tell() == 0
assert not s0.closed
assert s0.write("hello") == 5
assert s0.getvalue() == "hello"

s1 = io.StringIO("line1\nline2\n")
assert s1.getvalue() == "line1\nline2\n"
s_none = io.StringIO(None)
assert s_none.getvalue() == ""

# Warm loop over register-window fast init
sio_vals = [io.StringIO("ok").getvalue() for _ in range(25)]
assert all(v == "ok" for v in sio_vals)
sio_empty = [io.StringIO().tell() for _ in range(25)]
assert all(v == 0 for v in sio_empty)

s_kw = io.StringIO(initial_value="a\r\nb\rc", newline=None)
assert s_kw.getvalue() == "a\nb\nc"
assert set(s_kw.newlines) == {"\r", "\r\n"}
s_crlf = io.StringIO("x\ny", "\r\n")
assert s_crlf.getvalue() == "x\r\ny"

expect_exc(lambda: io.StringIO(123), TypeError)
expect_exc(lambda: io.StringIO("", "bad"), ValueError)
expect_exc(lambda: io.StringIO("a", "\n", "extra"), TypeError)

# Re-calling StringIO.__init__
s1.seek(4)
s1.__init__("fresh\n", newline="\r\n")
assert s1.getvalue() == "fresh\r\n"
assert s1.tell() == 0
s1.close()
expect_exc(lambda: s1.getvalue(), ValueError, "closed file")
s1.__init__("again")
assert not s1.closed
assert s1.getvalue() == "again"

# StringIO line iteration (loop_step via InlineOps) & subclass override
s_iter = io.StringIO("u1\nu2\nu3")
assert [line for line in s_iter] == ["u1\n", "u2\n", "u3"]
s_part = io.StringIO("p1\np2\np3\n")
got = []
for line in s_part:
    got.append(line)
    break
assert got == ["p1\n"]
assert next(s_part) == "p2\n"
assert list(s_part) == ["p3\n"]


class MySIO(io.StringIO):
    pass


ms = MySIO("sub\n")
assert isinstance(ms, MySIO)
assert ms.getvalue() == "sub\n"


class CustomNextSIO(io.StringIO):
    def __next__(self):
        return "[" + super().__next__() + "]"


assert list(CustomNextSIO("a\nb\n")) == ["[a\n]", "[b\n]"]

# Pickle & copy for StringIO
s_pk = io.StringIO("hello\nworld", newline="\n")
s_pk.seek(5)
s_pk.meta = [1, 2]
s_unpk = pickle.loads(pickle.dumps(s_pk, protocol=2))
assert s_unpk.getvalue() == "hello\nworld"
assert s_unpk.tell() == 5
assert s_unpk.meta == [1, 2]

s_cp = copy.copy(s_pk)
assert s_cp.getvalue() == "hello\nworld"
assert s_cp.tell() == 5
s_dcp = copy.deepcopy(s_pk)
assert s_dcp.getvalue() == "hello\nworld"
assert s_dcp.meta == [1, 2] and s_dcp.meta is not s_pk.meta

# GC tracking & weakrefs for BytesIO / StringIO
assert gc.is_tracked(io.BytesIO()) is True
assert gc.is_tracked(io.StringIO()) is True
b_wr = io.BytesIO(b"w")
wr_b = weakref.ref(b_wr)
assert wr_b() is b_wr
del b_wr
gc.collect()
assert wr_b() is None


# ── 2. datetime.date, datetime.datetime, datetime.timedelta ──────────────────

date = datetime.date
dt_cls = datetime.datetime
td_cls = datetime.timedelta
tz_utc = datetime.timezone.utc

# Warm loops hitting register-window NativeNewFastFn
dates = [date(2024, 6, (i % 28) + 1) for i in range(30)]
assert dates[0] == date(2024, 6, 1) and dates[14] == date(2024, 6, 15)

dts3 = [dt_cls(2024, 6, 15) for _ in range(10)]
dts4 = [dt_cls(2024, 6, 15, 12) for _ in range(10)]
dts5 = [dt_cls(2024, 6, 15, 12, 30) for _ in range(10)]
dts6 = [dt_cls(2024, 6, 15, 12, 30, 45) for _ in range(10)]
dts7 = [dt_cls(2024, 6, 15, 12, 30, 45, 123456) for _ in range(10)]
assert dts3[-1] == dt_cls(2024, 6, 15, 0, 0, 0, 0)
assert dts4[-1].hour == 12 and dts4[-1].minute == 0
assert dts5[-1].minute == 30 and dts5[-1].second == 0
assert dts6[-1].second == 45 and dts6[-1].microsecond == 0
assert dts7[-1].microsecond == 123456

tds = [td_cls(i, 3600, 500) for i in range(-5, 15)]
assert tds[0] == td_cls(days=-5, seconds=3600, microseconds=500)
assert td_cls() == td_cls(0)
assert td_cls(1, 2, 3, 4, 5, 6, 7) == td_cls(
    days=1, seconds=2, microseconds=3, milliseconds=4, minutes=5, hours=6, weeks=7
)

# 8 args, tzinfo, fold kwargs
dt_tz = dt_cls(2024, 6, 15, 12, 30, 0, 0, tz_utc)
assert dt_tz.tzinfo is tz_utc and dt_tz.fold == 0
dt_kw = dt_cls(2024, 6, 15, 12, 30, tzinfo=tz_utc, fold=1)
assert dt_kw.tzinfo is tz_utc and dt_kw.fold == 1
assert date(year=2024, month=6, day=15) == date(2024, 6, 15)
assert td_cls(hours=2, minutes=30) == td_cls(seconds=9000)

# Subclasses (default __init__, custom __init__, custom __new__)
class MyDate(date):
    pass


class MyDT(dt_cls):
    pass


class MyTD(td_cls):
    pass


assert type(MyDate(2024, 6, 15)) is MyDate
assert type(MyDT(2024, 6, 15, 12, 0)) is MyDT
assert type(MyTD(5, 10)) is MyTD


class DateWithInit(date):
    def __init__(self, y, m, d):
        self.label = f"{y}-{m}-{d}"


di = DateWithInit(2024, 6, 15)
assert di.label == "2024-6-15"


class NotDate:
    __new__ = date.__new__


expect_exc(lambda: NotDate(2024, 6, 15), TypeError)

# bool, __index__, BigInt, out-of-range exact error parity
class Idx:
    def __init__(self, v):
        self.v = v

    def __index__(self):
        return self.v


assert date(True, True, True) == date(1, 1, 1)
assert date(Idx(2024), Idx(6), Idx(15)) == date(2024, 6, 15)
assert dt_cls(Idx(2024), True, Idx(15), True, False, True, Idx(99)) == dt_cls(
    2024, 1, 15, 1, 0, 1, 99
)
assert td_cls(True, 1.5) == td_cls(days=1, seconds=1, microseconds=500000)

expect_exc(lambda: date(2024, 13, 1), ValueError, "month must be in 1..12")
expect_exc(lambda: date(2024, 2, 30), ValueError, "day is out of range for month")
expect_exc(lambda: date(10000, 1, 1), ValueError, "year 10000 is out of range")
expect_exc(lambda: date(1 << 80, 1, 1), OverflowError)
expect_exc(lambda: date(1 << 40, 1, 1), OverflowError)
expect_exc(lambda: dt_cls(2024, 6, 15, 25, 0, 0), ValueError, "hour must be in 0..23")
expect_exc(lambda: dt_cls(2024, 6, 15, 1 << 40), OverflowError)
expect_exc(lambda: dt_cls(2024, 6, 15, "bad"), TypeError)
expect_exc(lambda: td_cls(1000000000), OverflowError)
expect_exc(lambda: td_cls(1 << 40), OverflowError)
expect_exc(lambda: td_cls("bad"), TypeError)

# Pickle 4B / 10B state bytes & round-trips
d_raw = date(b"\x07\xe8\x06\x0f")
assert d_raw == date(2024, 6, 15)
assert pickle.loads(pickle.dumps(d_raw)) == d_raw

dt_raw = dt_cls(b"\x07\xe8\x06\x0f\x0c\x1e\x2d\x01\xe2\x40")
assert dt_raw == dt_cls(2024, 6, 15, 12, 30, 45, 123456)
assert pickle.loads(pickle.dumps(dt_raw)) == dt_raw
assert pickle.loads(pickle.dumps(dt_tz)) == dt_tz
assert pickle.loads(pickle.dumps(td_cls(3, 4, 5))) == td_cls(3, 4, 5)

# sys.setprofile and sys.monitoring still observe native constructors
prof_events = []


def profiler(frame, event, arg):
    if event in ("c_call", "c_return"):
        prof_events.append((event, getattr(arg, "__name__", None)))


sys.setprofile(profiler)
try:
    _ = date(2024, 6, 15)
    _ = dt_cls(2024, 6, 15, 12, 0)
    _ = td_cls(1, 2)
    _ = io.BytesIO(b"a")
    _ = io.StringIO("a")
    _ = collections.deque([1, 2])
finally:
    sys.setprofile(None)

# At minimum setprofile remained active and didn't crash; check monitoring too
mon = sys.monitoring
tool_id = 3
mon_calls = []
mon.use_tool_id(tool_id, "b4_test")
try:
    mon.register_callback(
        tool_id,
        mon.events.CALL,
        lambda code, offset, callable_obj, arg0: mon_calls.append(callable_obj),
    )
    mon.set_events(tool_id, mon.events.CALL)

    def _run_mon():
        date(2024, 6, 15)
        dt_cls(2024, 6, 15, 12, 0)
        td_cls(1, 2)
        io.BytesIO(b"a")
        io.StringIO("a")
        collections.deque([1, 2])

    _run_mon()
finally:
    mon.set_events(tool_id, 0)
    mon.free_tool_id(tool_id)

assert date in mon_calls
assert dt_cls in mon_calls
assert td_cls in mon_calls
assert io.BytesIO in mon_calls
assert io.StringIO in mon_calls
assert collections.deque in mon_calls


# ── 3. collections.deque consolidated NativeState ────────────────────────────

deque = collections.deque

# Cyclic GC collection!
class _GcSentinel:
    pass


def _make_self_cycle():
    q_cyc = deque()
    q_cyc.append(q_cyc)
    assert repr(q_cyc) == "deque([[...]])"


gc.collect()
_make_self_cycle()
assert gc.collect() >= 1


def _make_obj_deque_cycle():
    s = _GcSentinel()
    q = deque([s])
    s.q = q
    return weakref.ref(s)


w1 = _make_obj_deque_cycle()
gc.collect()
assert w1() is None


def _make_two_deque_cycle():
    s = _GcSentinel()
    q_a = deque([s])
    q_b = deque([q_a])
    q_a.append(q_b)
    return weakref.ref(s)


w2 = _make_two_deque_cycle()
gc.collect()
assert w2() is None

# Constructors: 0-arg, list, tuple, generator, maxlen=None, maxlen=N, maxlen=0, kwargs
q0 = deque()
assert len(q0) == 0 and q0.maxlen is None and not q0
q1 = deque([1, 2, 3])
assert list(q1) == [1, 2, 3] and q1.maxlen is None
q2 = deque((4, 5, 6), 2)
assert list(q2) == [5, 6] and q2.maxlen == 2
q3 = deque([1, 2, 3], None)
assert list(q3) == [1, 2, 3] and q3.maxlen is None
q_zero = deque([1, 2, 3], 0)
assert len(q_zero) == 0 and q_zero.maxlen == 0
q_zero.append(99)
q_zero.appendleft(88)
assert len(q_zero) == 0
q_kw = deque(iterable=(10, 20, 30), maxlen=2)
assert list(q_kw) == [20, 30] and q_kw.maxlen == 2
q_gen = deque(x * 2 for x in range(4))
assert list(q_gen) == [0, 2, 4, 6]
q_bool = deque([1, 2, 3], True)
assert list(q_bool) == [3] and q_bool.maxlen == 1

# Warm loop over register-window fast init + append/popleft
for i in range(30):
    dq = deque([i, i + 1], 3)
    dq.append(i + 2)
    dq.append(i + 3)
    assert dq.popleft() == i + 1
    assert dq.pop() == i + 3
    assert len(dq) == 1

# Uninitialized deque via __new__
q_raw = deque.__new__(deque)
assert len(q_raw) == 0 and q_raw.maxlen is None
q_raw.append(7)
assert list(q_raw) == [7]

# maxlen read-only and invalid maxlen diagnostics
expect_exc(lambda: setattr(q1, "maxlen", 5), AttributeError, "not writable")
expect_exc(lambda: delattr(q1, "maxlen"), AttributeError)
expect_exc(lambda: deque([], -1), ValueError, "non-negative")
expect_exc(lambda: deque([], "bad"), TypeError, "integer")

# append / appendleft / pop / popleft / rotate / clear / insert / remove / index / count
q = deque([1, 2, 3], maxlen=4)
q.append(4)
assert list(q) == [1, 2, 3, 4]
q.append(5)
assert list(q) == [2, 3, 4, 5]
q.appendleft(1)
assert list(q) == [1, 2, 3, 4]
assert q.pop() == 4
assert q.popleft() == 1
q.rotate(1)
assert list(q) == [3, 2]
q.rotate(-1)
assert list(q) == [2, 3]
q.insert(1, 99)
assert list(q) == [2, 99, 3]
assert q.count(99) == 1
assert q.index(99) == 1
q.remove(99)
assert list(q) == [2, 3]
q[0] = 20
assert q[0] == 20
del q[0]
assert list(q) == [3]
q.clear()
assert len(q) == 0
expect_exc(lambda: q.pop(), IndexError, "empty deque")
expect_exc(lambda: q.popleft(), IndexError, "empty deque")

# Subclasses of deque
class MyDeque(deque):
    pass


md = MyDeque([1, 2, 3], 2)
assert type(md) is MyDeque and list(md) == [2, 3] and md.maxlen == 2
md.note = "hi"
assert md.note == "hi"
md2 = md + MyDeque([4])
assert type(md2) is MyDeque and list(md2) == [3, 4] and md2.maxlen == 2
md3 = md * 2
assert type(md3) is MyDeque and list(md3) == [2, 3] and md3.maxlen == 2

# copy, deepcopy (including cyclic deque with maxlen), pickle
q_orig = deque([[1], [2]], maxlen=3)
q_sh = copy.copy(q_orig)
assert list(q_sh) == [[1], [2]] and q_sh.maxlen == 3
assert q_sh[0] is q_orig[0]
q_sh.append([3])
assert len(q_orig) == 2

q_dp = copy.deepcopy(q_orig)
assert list(q_dp) == [[1], [2]] and q_dp.maxlen == 3
assert q_dp[0] is not q_orig[0]

q_self = deque(maxlen=2)
q_self.append(q_self)
q_self_dp = copy.deepcopy(q_self)
assert q_self_dp is not q_self
assert q_self_dp.maxlen == 2
assert q_self_dp[0] is q_self_dp
del q_self, q_self_dp
gc.collect()

q_p = pickle.loads(pickle.dumps(q_orig))
assert list(q_p) == [[1], [2]] and q_p.maxlen == 3
md_p = pickle.loads(pickle.dumps(md))
assert type(md_p) is MyDeque and list(md_p) == [2, 3] and md_p.maxlen == 2 and md_p.note == "hi"

# Concurrent mutation RuntimeError during forward/reverse iteration & re-__init__
q_mut = deque([1, 2, 3])
it = iter(q_mut)
assert next(it) == 1
q_mut.append(4)
expect_exc(lambda: next(it), RuntimeError, "mutated during iteration")

rit = reversed(q_mut)
assert next(rit) == 4
q_mut.popleft()
expect_exc(lambda: next(rit), RuntimeError, "mutated during iteration")

it2 = iter(q_mut)
assert next(it2) == 2
q_mut.__init__([9, 10])
expect_exc(lambda: next(it2), RuntimeError, "mutated during iteration")
assert list(q_mut) == [9, 10]

print("OK: v15_b4_native_ctors_and_deque")
