"""CPython 3.12.3 parity suite for PyRust v18 Wave 1 Unit E2 (#4213):
- io.BytesIO COW zero-decode cursor (empty, 1B, SmallBytes 2..=31B, heap Bytes >=32B)
- io.BytesIO single-borrow init_fast + invalid args / bytearray / memoryview / subclass parity
- dict_get_add_store_fusion pre-scan gating (non-candidate .get() + fused d[k]=d.get(k,0)+delta)
- issubclass fast path (identity, object, primitives, multi-hop MRO, MI, metaclass, ABC, Protocol, tuples, unions, __bases__ mutation)
"""

import abc
import copy
import gc
import io
import typing
import weakref

# ---------------------------------------------------------------------------
# 1. io.BytesIO COW zero-decode cursor across all bytes representations
# ---------------------------------------------------------------------------
SAMPLES = [
    b"",
    b"a",
    b"\n",
    b"short\nlines\nhere",  # SmallBytes (16 B)
    b"1234567890\n1234567890\n123456789",  # 31 B SmallBytes boundary
    b"1234567890\n1234567890\n1234567890",  # 32 B heap Bytes boundary
    b"".join(f"row_{i:04d}_payload_data\n".encode() for i in range(200)),
]

for sample in SAMPLES:
    expected_lines = sample.splitlines(keepends=True)

    # iter() / for-loop fast path (bytesio_loop_step)
    bio = io.BytesIO(sample)
    got_iter = [line for line in bio]
    assert got_iter == expected_lines, (len(sample), got_iter[:3], expected_lines[:3])
    assert bio.tell() == len(sample)
    assert bio.getvalue() == sample

    # readline() / readline(size)
    bio.seek(0)
    got_rl = []
    while True:
        chunk = bio.readline()
        if not chunk:
            break
        got_rl.append(chunk)
    assert got_rl == expected_lines

    bio.seek(0)
    if sample:
        assert bio.readline(2) == sample[:2] if b"\n" not in sample[:2] else sample[: sample.index(b"\n") + 1]
    assert bio.readline(0) == b""

    # readlines(hint)
    bio.seek(0)
    assert bio.readlines() == expected_lines
    bio.seek(0)
    assert bio.readlines(-1) == expected_lines
    bio.seek(0)
    assert bio.readlines(None) == expected_lines
    if expected_lines:
        bio.seek(0)
        partial = bio.readlines(1)
        assert partial == [expected_lines[0]]

    # read() & read(n)
    bio.seek(0)
    assert bio.read() == sample
    bio.seek(0)
    assert bio.read(3) == sample[:3]
    assert bio.read() == sample[3:]

    # COW on write() preserves original sample
    snap = bytes(sample)
    bio_w = io.BytesIO(sample)
    assert bio_w.write(b"ZZ") == 2
    assert sample == snap
    assert bio_w.getvalue()[:2] == b"ZZ"
    assert bio_w.getvalue()[2:] == snap[2:]

    # COW on truncate() preserves original sample
    bio_t = io.BytesIO(sample)
    cut = len(sample) // 2
    assert bio_t.truncate(cut) == cut
    assert bio_t.getvalue() == snap[:cut]
    assert sample == snap

    # COW on getbuffer() + BufferError on resize/close while exported
    bio_g = io.BytesIO(sample)
    mv = bio_g.getbuffer()
    if len(mv) > 0:
        mv[0] = 0x5A
        assert bio_g.getvalue()[0] == 0x5A
        assert sample == snap
    for op in (lambda: bio_g.write(b"x"), lambda: bio_g.truncate(0), lambda: bio_g.close()):
        try:
            op()
        except BufferError:
            pass
        else:
            raise AssertionError("expected BufferError while memoryview exported")
    mv.release()
    bio_g.close()
    assert bio_g.closed

# bytearray / memoryview must be eagerly copied (never borrowed)
ba = bytearray(b"alpha\nbeta\ngamma\n")
bio_ba = io.BytesIO(ba)
ba[0] = ord("A")
assert list(bio_ba) == [b"alpha\n", b"beta\n", b"gamma\n"]

mv_src = memoryview(ba)
bio_mv = io.BytesIO(mv_src)
ba[1] = ord("L")
assert bio_mv.getvalue() == b"Alpha\nbeta\ngamma\n"
mv_src.release()

# readinto() including self-aliasing readinto(bio.getbuffer())
bio_ri = io.BytesIO(b"abcdef")
dst = bytearray(4)
assert bio_ri.readinto(dst) == 4
assert bytes(dst) == b"abcd"

bio_alias = io.BytesIO(b"0123456789")
bio_alias.seek(3)
mv_alias = bio_alias.getbuffer()
assert bio_alias.readinto(mv_alias[:5]) == 5
assert bytes(mv_alias) == b"3456756789"
mv_alias.release()

# Invalid init arguments -> TypeError
for bad in (123, "hello", [1, 2], object()):
    try:
        io.BytesIO(bad)
    except TypeError:
        pass
    else:
        raise AssertionError(f"expected TypeError for BytesIO({bad!r})")

try:
    io.BytesIO(b"a", b"b")
except TypeError:
    pass
else:
    raise AssertionError("expected TypeError for 2 args to BytesIO")


# Subclass overrides of __init__ and __next__
class CustomBytesIO(io.BytesIO):
    def __init__(self, data=b""):
        self.init_seen = len(data)
        super().__init__(data)


cb = CustomBytesIO(b"x\ny\n")
assert cb.init_seen == 4
assert list(cb) == [b"x\n", b"y\n"]


class OverrideNextBytesIO(io.BytesIO):
    def __next__(self):
        line = super().__next__()
        return line.upper()


onb = OverrideNextBytesIO(b"ab\ncd\n")
assert list(onb) == [b"AB\n", b"CD\n"]

# copy.copy, weakref, GC
bio_ref_src = b"copied_payload_for_weakref_and_gc_check\n"
bio_ref = io.BytesIO(bio_ref_src)
bio_dup = copy.copy(bio_ref)
bio_dup.write(b"MOD")
assert bio_ref.getvalue() == bio_ref_src
assert bio_dup.getvalue().startswith(b"MOD")

wr = weakref.ref(bio_ref)
assert wr() is bio_ref
del bio_ref
gc.collect()
assert wr() is None


# ---------------------------------------------------------------------------
# 2. dict_get_add_store_fusion pre-scan gating & runtime semantics
# ---------------------------------------------------------------------------
def dict_count_fused(keys):
    d = {}
    for k in keys:
        d[k] = d.get(k, 0) + 1
    return d


def dict_count_const_delta(keys):
    d = {}
    for k in keys:
        d[k] = d.get(k, 0.5) + 1.5
    return d


def dict_get_non_candidates(d, keys):
    # Exercises functions with "get" in names that must NOT fuse
    total = 0
    for k in keys:
        v = d.get(k)
        if v is not None:
            total += v
    out = {}
    for k in keys:
        out[k] = out.get(k, 10) - 1
    return total, out


keys = ["alpha", "beta", "alpha", "gamma", "beta", "alpha"]
c1 = dict_count_fused(keys)
assert c1 == {"alpha": 3, "beta": 2, "gamma": 1}
c2 = dict_count_const_delta(keys)
assert c2 == {"alpha": 5.0, "beta": 3.5, "gamma": 2.0}
tot, sub_map = dict_get_non_candidates(c1, keys)
assert tot == 14
assert sub_map == {"alpha": 7, "beta": 8, "gamma": 9}


# Custom dict subclass overriding get / __setitem__ must still execute overrides
class TrackingDict(dict):
    def __init__(self):
        super().__init__()
        self.gets = 0
        self.sets = 0

    def get(self, k, default=None):
        self.gets += 1
        return super().get(k, default)

    def __setitem__(self, k, v):
        self.sets += 1
        return super().__setitem__(k, v)


def count_into(d, items):
    for k in items:
        d[k] = d.get(k, 0) + 1
    return d


td = count_into(TrackingDict(), ["a", "b", "a"])
assert dict(td) == {"a": 2, "b": 1}
assert td.gets == 3 and td.sets == 3


# Unhashable key inside fused loop still raises TypeError on the exact line
def count_with_exc(items):
    d = {}
    caught = 0
    for k in items:
        try:
            d[k] = d.get(k, 0) + 1
        except TypeError:
            caught += 1
    return d, caught


d_ok, caught = count_with_exc(["a", [], "a"])
assert d_ok == {"a": 2} and caught == 1


# ---------------------------------------------------------------------------
# 3. issubclass_fast trim & full CPython 3.12 semantics
# ---------------------------------------------------------------------------
class Root:
    pass


class MixinA:
    pass


class MixinB:
    pass


class Mid(Root, MixinA):
    pass


class Leaf(Mid):
    pass


class Deep(Leaf, MixinB):
    pass


class Unrelated:
    pass


# Warm caches & verify identity / object / primitive / multi-hop / MI
for _ in range(3):
    assert issubclass(Root, Root)
    assert issubclass(Root, object)
    assert issubclass(Mid, Root)
    assert issubclass(Mid, MixinA)
    assert issubclass(Leaf, Root)
    assert issubclass(Leaf, MixinA)
    assert issubclass(Deep, Root)
    assert issubclass(Deep, MixinA)
    assert issubclass(Deep, MixinB)
    assert not issubclass(Deep, Unrelated)
    assert not issubclass(Root, Unrelated)
    assert issubclass(bool, int)
    assert issubclass(int, int)
    assert not issubclass(int, bool)
    assert issubclass(int, object)
    assert not issubclass(Root, int)
    assert not issubclass(int, Root)

# Tuple & nested tuple & union second arg
assert issubclass(Deep, (Unrelated, (MixinB, int)))
assert not issubclass(Deep, (Unrelated, (str, int)))
assert issubclass(bool, int | str)
assert not issubclass(float, int | str)
assert issubclass(bool, typing.Union[int, str])
assert not issubclass(float, typing.Union[int, str])


# Metaclass __subclasscheck__ MUST run even when cls is classinfo
meta_calls = []


class CheckMeta(type):
    def __subclasscheck__(cls, sub):
        meta_calls.append((cls.__name__, sub))
        return sub is int


class Hooked(metaclass=CheckMeta):
    pass


assert not issubclass(Hooked, Hooked)
assert issubclass(int, Hooked)
assert not issubclass(42, Hooked)  # custom __subclasscheck__ receives non-class arg 1!
assert meta_calls == [("Hooked", Hooked), ("Hooked", int), ("Hooked", 42)]


# abc.ABCMeta + virtual subclass registration
class MyABC(metaclass=abc.ABCMeta):
    pass


class VirtualImpl:
    pass


assert not issubclass(VirtualImpl, MyABC)
MyABC.register(VirtualImpl)
assert issubclass(VirtualImpl, MyABC)


# typing.Protocol structural issubclass
@typing.runtime_checkable
class HasFoo(typing.Protocol):
    def foo(self): ...


class WithFoo:
    def foo(self):
        return 1


class WithoutFoo:
    pass


assert issubclass(WithFoo, HasFoo)
assert not issubclass(WithoutFoo, HasFoo)


# Dynamic metaclass __subclasscheck__ attachment invalidates cached stamps
class DynMeta(type):
    pass


class DynTarget(metaclass=DynMeta):
    pass


class DynOther:
    pass


assert issubclass(DynTarget, DynTarget)
assert not issubclass(DynOther, DynTarget)
DynMeta.__subclasscheck__ = lambda cls, sub: sub is DynOther
assert issubclass(DynOther, DynTarget)
assert not issubclass(DynTarget, DynTarget)

# Non-class arg 1 on plain target raises TypeError
try:
    issubclass(123, Root)
except TypeError:
    pass
else:
    raise AssertionError("expected TypeError for non-class arg 1")

try:
    issubclass(Root, 123)
except TypeError:
    pass
else:
    raise AssertionError("expected TypeError for non-class arg 2")

print("OK: test_v18_e2_bio_cow_and_fusion_gate")
