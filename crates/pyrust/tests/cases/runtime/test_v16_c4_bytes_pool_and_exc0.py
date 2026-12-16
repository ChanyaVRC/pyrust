# CPython 3.12.3 parity fixture for PyRust v16 Wave 2 Unit C4 (#4166):
#   1. POOL_BYTES + Value::bytes_from_slice + 0/1-byte singletons (V16-W2)
#   2. BytesIO state pool (POOL_BYTESIO_STATE) + getbuffer export lock / copy / pickle
#   3. POOL_INSTANCE_EXC / POOL_INSTANCE_STOP_ITER 0-arg & multi-arg exception parity (V16-6)

import copy
import gc
import io
import pickle
import threading
import weakref

EMPTY_B = b""
B_A = b"a"
B_0 = b"\x00"
B_FF = b"\xff"
B_NL = b"\n"
B_Y = b"y"
B_W = b"w"
B_Z = b"Z"
EMPTY_T = ()

# =========================================================================
# 1. Bytes 0/1-byte singletons, identity stability, and POOL_BYTES edges
# =========================================================================

print("empty_is:", EMPTY_B is bytes(), EMPTY_B is bytes(0), EMPTY_B is b"abc"[1:1], EMPTY_B is bytes([]))
print("one_byte_is:", B_A is bytes([97]), B_0 is bytes([0]), B_FF is bytes([255]))
print("slice_1_is:", b"xyz"[1:2] is B_Y, b"\x00\xff"[1:2] is B_FF)

# All 256 1-byte singletons match bytes([i])
all_256_match = True
single_ids = set()
for i in range(256):
    a = bytes([i])
    b = bytes([i])
    if a is not b or a != b or len(a) != 1 or a[0] != i:
        all_256_match = False
        break
    single_ids.add(id(a))
print("all_256_singletons:", all_256_match, len(single_ids))


# bytes subclasses must NOT collapse to builtin singletons
class MyBytes(bytes):
    pass


mb0 = MyBytes(b"")
mb1 = MyBytes(b"a")
print(
    "bytes_subclass:",
    type(mb0).__name__,
    mb0 == b"",
    mb0 is EMPTY_B,
    mb1 == b"a",
    mb1 is B_A,
    MyBytes(b"a") is MyBytes(b"a"),
)

# bytes are not GC-tracked and not weakrefable
print("bytes_gc_tracked:", gc.is_tracked(b""), gc.is_tracked(b"a"), gc.is_tracked(b"hello world"))
try:
    weakref.ref(b"hello world")
    print("bytes_weakref: unexpected_ok")
except TypeError as exc:
    print("bytes_weakref:", type(exc).__name__)

# id() stability while alive across many short & boundary-sized bytes objects
live_chunks = []
for n in [2, 3, 7, 15, 16, 17, 31, 32, 33, 64, 127, 128, 129, 256]:
    bio_tmp = io.BytesIO(bytes([65 + (n % 26)]) * n + b"\n")
    chunk = bio_tmp.readline()
    live_chunks.append((n, chunk, id(chunk)))

# Create and drop many temporary short bytes while live_chunks are still alive
for k in range(200):
    tmp_bio = io.BytesIO(f"temp-line-{k:04d}\n".encode("ascii"))
    for line in tmp_bio:
        assert len(line) == 15

ids_distinct = len({item[2] for item in live_chunks}) == len(live_chunks)
ids_stable = all(id(chunk) == saved_id for _, chunk, saved_id in live_chunks)
contents_intact = all(
    chunk == bytes([65 + (n % 26)]) * n + b"\n" for n, chunk, _ in live_chunks
)
print("bytes_id_stability:", ids_distinct, ids_stable, contents_intact)

# Cross-thread singleton identity
thread_results = []


def _bytes_thread_worker():
    thread_results.append(
        (EMPTY_B is bytes(), B_A is bytes([97]), id(EMPTY_B) == id(bytes()), id(B_A))
    )


t = threading.Thread(target=_bytes_thread_worker)
t.start()
t.join()
print(
    "bytes_thread_identity:",
    thread_results[0][0],
    thread_results[0][1],
    thread_results[0][2],
    thread_results[0][3] == id(B_A),
)

# =========================================================================
# 2. BytesIO iteration, read/readline/readlines/getvalue, state pooling
# =========================================================================

# Empty BytesIO returns singleton b""
empty_bio = io.BytesIO()
print(
    "empty_bio:",
    empty_bio.getvalue() is EMPTY_B,
    empty_bio.read() is EMPTY_B,
    empty_bio.readline() is EMPTY_B,
    empty_bio.readlines(),
    list(empty_bio),
)

# 1-byte lines, short lines, boundary lengths (127/128/129), and huge >4 KiB lines
mixed_lines = [
    b"\n",
    b"a",
    b"\n",
    b"xy\n",
    b"0123456789abcdef\n",
    b"A" * 126 + b"\n",
    b"B" * 127 + b"\n",
    b"C" * 128 + b"\n",
    b"D" * 129 + b"\n",
    b"H" * 5000 + b"\n",
    b"Z",
]
mixed_payload = b"".join(mixed_lines)

expected_lines = [
    b"\n",
    b"a\n",
    b"xy\n",
    b"0123456789abcdef\n",
    b"A" * 126 + b"\n",
    b"B" * 127 + b"\n",
    b"C" * 128 + b"\n",
    b"D" * 129 + b"\n",
    b"H" * 5000 + b"\n",
    b"Z",
]

bio_iter = io.BytesIO(mixed_payload)
got_iter = []
for line in bio_iter:
    got_iter.append(line)
print(
    "bio_iter_mixed:",
    got_iter == expected_lines,
    got_iter[0] is B_NL,
    got_iter[-1] is B_Z,
    bio_iter.tell() == len(mixed_payload),
)

bio_rl = io.BytesIO(mixed_payload)
got_rl = bio_rl.readlines()
print(
    "bio_readlines_mixed:",
    got_rl == expected_lines,
    got_rl[0] is B_NL,
    got_rl[-1] is B_Z,
    bio_rl.tell() == len(mixed_payload),
)

# readlines(hint) positive boundary
bio_hint = io.BytesIO(b"a\nb\nc\nd\n")
h1 = bio_hint.readlines(2)
h2 = bio_hint.readlines(3)
h3 = bio_hint.readlines()
print("bio_readlines_hint:", h1, h2, h3, bio_hint.tell())

# next() and readline(size)
bio_next = io.BytesIO(b"x\nyz\nw")
print(
    "bio_next_readline:",
    next(bio_next),
    bio_next.readline(1) is B_Y,
    bio_next.readline(),
    next(bio_next) is B_W,
)
try:
    next(bio_next)
    print("bio_next_eof: unexpected_ok")
except StopIteration:
    print("bio_next_eof: StopIteration")

# BytesIO state pool churn: empty, small, exact 1024 B, oversized >1024 B, closed
for i in range(60):
    b = io.BytesIO()
    assert b.tell() == 0
    assert not b.closed
    assert b.getvalue() == b""
    if i % 4 == 0:
        b.write(b"small payload " + bytes([65 + (i % 26)]))
        b.seek(4)
        b.close()
    elif i % 4 == 1:
        b.write(b"k" * 1024)
        b.seek(512)
    elif i % 4 == 2:
        b.write(b"M" * 2048)
        b.seek(100)
        b.close()
    del b

fresh_after_churn = io.BytesIO()
print(
    "bio_after_churn:",
    fresh_after_churn.getvalue(),
    fresh_after_churn.tell(),
    fresh_after_churn.closed,
)

# Re-initializing an existing BytesIO via __init__
reinit_bio = io.BytesIO(b"initial")
reinit_bio.seek(3)
reinit_bio.close()
reinit_bio.__init__(b"fresh\nline2\n")
print(
    "bio_reinit:",
    reinit_bio.closed,
    reinit_bio.tell(),
    reinit_bio.getvalue(),
    list(reinit_bio),
)

# BytesIO.getbuffer() export lock: BufferError on close/truncate/resize/__setstate__
lock_bio = io.BytesIO(b"abcdef")
mv = lock_bio.getbuffer()
mv[0] = ord("Z")
print("bio_getbuffer_mut:", lock_bio.getvalue())

lock_errors = []
for op_name, op in [
    ("close", lambda: lock_bio.close()),
    ("truncate", lambda: lock_bio.truncate(2)),
    ("resize_write", lambda: (lock_bio.seek(0, 2), lock_bio.write(b"more"))),
    ("setstate", lambda: lock_bio.__setstate__((b"x", 0, None))),
]:
    try:
        op()
        lock_errors.append((op_name, "ok"))
    except BufferError:
        lock_errors.append((op_name, "BufferError"))
print("bio_export_lock:", lock_errors)

# Iteration while memoryview is live still works and reflects mutations
lock_bio.seek(0)
print("bio_iter_shared:", list(lock_bio))
mv.release()
lock_bio.truncate(3)
print("bio_after_release:", lock_bio.getvalue())
lock_bio.close()
print("bio_closed_after_release:", lock_bio.closed)
del lock_bio

# Verify next fresh BytesIO is completely clean after Shared buffer drop
post_shared_bio = io.BytesIO(b"clean")
print("bio_post_shared:", post_shared_bio.getvalue(), post_shared_bio.tell())


# BytesIO subclass with custom attrs and __del__
del_events = []


class CustomBytesIO(io.BytesIO):
    def __init__(self, initial=b"", tag="default"):
        super().__init__(initial)
        self.tag = tag

    def __del__(self):
        del_events.append(self.tag)


sub_bio = CustomBytesIO(b"sub1\nsub2\n", tag="alpha")
print("bio_sub:", sub_bio.tag, list(sub_bio), sub_bio.getvalue())
del sub_bio
gc.collect()
print("bio_sub_del:", del_events)

# copy / deepcopy / pickle on BytesIO
orig_bio = io.BytesIO(b"hello\nworld\n")
orig_bio.seek(6)
orig_bio.extra = [1, 2]

sh_bio = copy.copy(orig_bio)
dp_bio = copy.deepcopy(orig_bio)
orig_bio.write(b"WORLD")
orig_bio.extra.append(3)
print(
    "bio_copy:",
    orig_bio.getvalue(),
    sh_bio.getvalue(),
    sh_bio.tell(),
    sh_bio.extra,
    dp_bio.getvalue(),
    dp_bio.tell(),
    dp_bio.extra,
)

for proto in (0, 1):
    try:
        pickle.dumps(io.BytesIO(b"abc"), protocol=proto)
        print(f"bio_pickle_p{proto}: unexpected_ok")
    except TypeError:
        print(f"bio_pickle_p{proto}: TypeError")

for proto in (2, 3, 4, 5):
    src = io.BytesIO(b"pickled\ndata")
    src.seek(8)
    src.marker = proto
    restored = pickle.loads(pickle.dumps(src, protocol=proto))
    print(
        f"bio_pickle_p{proto}:",
        restored.getvalue(),
        restored.tell(),
        restored.marker,
        restored.read(),
    )

# =========================================================================
# 3. Exception 0-arg & multi-arg POOL_INSTANCE_EXC / POOL_INSTANCE_STOP_ITER
# =========================================================================

# Basic constructors and slot values
e_ve0 = ValueError()
e_ve1 = ValueError("bad value")
e_ve2 = ValueError("a", 2)
e_ke = KeyError("k")
e_si0 = StopIteration()
e_si_none = StopIteration(None)
e_si42 = StopIteration(42)
e_si_multi = StopIteration(10, 20)

print(
    "exc_basic:",
    e_ve0.args is EMPTY_T,
    e_ve0.__traceback__ is None,
    e_ve1.args,
    e_ve2.args,
    e_ke.args,
    e_si0.args is EMPTY_T,
    e_si0.value is None,
    e_si0.__traceback__ is None,
    e_si_none.args,
    e_si_none.value is None,
    e_si42.args,
    e_si42.value,
    e_si_multi.args,
    e_si_multi.value,
)

# GC tracking parity (U14d/U14e)
print(
    "exc_gc_tracked:",
    gc.is_tracked(ValueError()),
    gc.is_tracked(StopIteration()),
    gc.is_tracked(KeyError("k")),
    gc.is_tracked(ValueError("msg")),
)


# Cyclic exception collection (proves pooled exceptions remain GC-tracked!)
class _Box:
    pass


def _make_exc_cycles():
    b1 = _Box()
    v = ValueError()
    v.box = b1
    b1.exc = v

    b2 = _Box()
    s = StopIteration()
    s.value = b2
    b2.exc = s
    return weakref.ref(b1), weakref.ref(b2)


# Warm pools first
for _ in range(32):
    _ = ValueError()
    _ = StopIteration()

wr_v, wr_s = _make_exc_cycles()
gc.collect()
print("exc_cycle_collected:", wr_v() is None, wr_s() is None)


# Mutate / delete slots, add notes & cause/context, then drop and verify fresh pooled reuse
def _dirty_exceptions():
    try:
        raise ValueError("inner")
    except ValueError as err:
        tb = err.__traceback__

    for _ in range(25):
        v = ValueError("dirty")
        v.__traceback__ = tb
        v.args = (1, 2, 3)
        v.extra = "leaked?"
        v.add_note("note1")
        v.__cause__ = KeyError("c")
        del v

        s = StopIteration("dirty_val")
        s.__traceback__ = tb
        s.value = [1, 2, 3]
        s.extra = "leaked_si?"
        s.add_note("si_note")
        del s

        # Delete .value on StopIteration (resets C member to None in CPython 3.12)
        s_del = StopIteration(99)
        del s_del.value
        assert s_del.value is None
        del s_del

        v_tb = ValueError()
        v_tb.__traceback__ = tb
        v_tb.__traceback__ = None
        del v_tb


_dirty_exceptions()

# Fresh exceptions after dirty pool churn must be 100% spotless
clean_ok = True
for _ in range(40):
    v0 = ValueError()
    s0 = StopIteration()
    s1 = StopIteration(77)
    if (
        v0.args is not EMPTY_T
        or v0.__traceback__ is not None
        or v0.__cause__ is not None
        or hasattr(v0, "extra")
        or hasattr(v0, "__notes__")
    ):
        clean_ok = False
    if (
        s0.args is not EMPTY_T
        or s0.value is not None
        or s0.__traceback__ is not None
        or hasattr(s0, "extra")
        or hasattr(s0, "__notes__")
    ):
        clean_ok = False
    if s1.args != (77,) or s1.value != 77 or s1.__traceback__ is not None:
        clean_ok = False
print("exc_pool_clean_after_dirty:", clean_ok)

# Deleting args / __traceback__ parity
for exc_obj, attr in [(ValueError(), "args"), (ValueError(), "__traceback__")]:
    try:
        delattr(exc_obj, attr)
        print(f"exc_del_{attr}: ok")
    except (TypeError, AttributeError) as err:
        print(f"exc_del_{attr}:", type(err).__name__)


# Custom BaseException & StopIteration subclasses (plain, custom __init__, __del__, dynamic)
class CustomBaseExc(BaseException):
    pass


class CustomStopIter(StopIteration):
    pass


class CustomInitStopIter(StopIteration):
    def __init__(self, x, y):
        super().__init__(x + y)
        self.pair = (x, y)


exc_del_log = []


class FinalizedExc(ValueError):
    def __del__(self):
        exc_del_log.append(self.args)


cb0 = CustomBaseExc()
csi0 = CustomStopIter()
csi1 = CustomStopIter("done")
cisi = CustomInitStopIter(3, 4)
print(
    "exc_subclasses:",
    cb0.args is EMPTY_T,
    csi0.args is EMPTY_T,
    csi0.value is None,
    csi1.args,
    csi1.value,
    cisi.args,
    cisi.value,
    cisi.pair,
    gc.is_tracked(cb0),
    gc.is_tracked(csi0),
)

fe = FinalizedExc("bye")
del fe
gc.collect()
print("exc_finalizer:", exc_del_log)


# Dynamic exception subclass must NOT be pinned by POOL_INSTANCE_EXC / POOL_INSTANCE_STOP_ITER
def _dynamic_exc_classes():
    class DynVE(ValueError):
        pass

    class DynSI(StopIteration):
        pass

    e1 = DynVE()
    e2 = DynSI()
    assert e1.args is EMPTY_T and e2.value is None
    return weakref.ref(DynVE), weakref.ref(DynSI)


wr_dyn_ve, wr_dyn_si = _dynamic_exc_classes()
gc.collect()
print("exc_dynamic_class_freed:", wr_dyn_ve() is None, wr_dyn_si() is None)

# Repeated raise ValueError / raise StopIteration in loop (exercises raise_cls + pool)
caught_ve = 0
caught_si = 0
caught_si_val = 0
for i in range(50):
    try:
        if i % 3 == 0:
            raise ValueError
        elif i % 3 == 1:
            raise StopIteration
        else:
            raise StopIteration(i)
    except ValueError as e:
        assert e.args is EMPTY_T and e.__traceback__ is not None
        caught_ve += 1
    except StopIteration as e:
        assert e.__traceback__ is not None
        if i % 3 == 1:
            assert e.args is EMPTY_T and e.value is None
            caught_si += 1
        else:
            assert e.args == (i,) and e.value == i
            caught_si_val += 1

print("exc_raise_loop:", caught_ve, caught_si, caught_si_val)
