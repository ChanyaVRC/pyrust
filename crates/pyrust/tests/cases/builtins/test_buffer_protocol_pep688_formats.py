# Parity fixture (T20, #4275): PEP 688 buffer protocol (__buffer__ /
# __release_buffer__, inspect.BufferFlags, collections.abc.Buffer), standard
# memoryview format codes, 1-D/N-D/0-D cast, toreadonly/release invariants,
# bytearray export-lock invariants, cross-format equality/hash, and multi-dim
# indexing/slicing/error semantics.
#
# Platform-dependent formats ('l', 'L', 'n', 'N', 'P') derive sizes and limits
# via struct.calcsize so stdout is identical across Windows x64 and Linux/macOS.

import array, collections.abc, inspect, io, mmap, struct


def section(title):
    print("== " + title + " ==")


def check_exc(label, exc_type, fn, show_msg=False):
    try:
        fn()
    except exc_type as exc:
        print(label, "OK:", type(exc).__name__, str(exc) if show_msg else "")
    except Exception as exc:
        print(label, "WRONG_EXC:", type(exc).__name__, str(exc))
    else:
        print(label, "FAILED: no exception")


# 1. inspect.BufferFlags values, aliases, and IntFlag combinations
section("1. inspect.BufferFlags")
BF = inspect.BufferFlags
flag_names = (
    "SIMPLE", "WRITABLE", "FORMAT", "ND", "STRIDES", "C_CONTIGUOUS", "F_CONTIGUOUS",
    "ANY_CONTIGUOUS", "INDIRECT", "CONTIG", "CONTIG_RO", "STRIDED", "STRIDED_RO",
    "RECORDS", "RECORDS_RO", "FULL", "FULL_RO", "READ", "WRITE",
)
print("flags:", [(n, int(getattr(BF, n))) for n in flag_names])
print("aliases/combos:", BF.CONTIG_RO is BF.ND, BF.STRIDED_RO is BF.STRIDES,
      int(BF.WRITABLE | BF.FORMAT), int(BF.FULL & ~BF.WRITABLE) == int(BF.FULL_RO),
      BF.WRITABLE in BF.FULL, BF.WRITABLE in BF.FULL_RO,
      BF.FORMAT in BF.RECORDS_RO, issubclass(BF, int))

# 2. PEP 688 custom __buffer__ / __release_buffer__ lifecycle, flags, slots, subclass
section("2. PEP 688 custom buffer lifecycle")
log = []

class CustomBuf:
    def __init__(self, data): self._buf, self._views = bytearray(data), []
    def __buffer__(self, flags):
        log.append(("buffer", int(flags)))
        v = memoryview(self._buf)
        self._views.append(v)
        return v
    def __release_buffer__(self, view):
        log.append(("release", view is self._views[-1], view.tobytes()))
        view.release()

class SlottedBuf:
    __slots__ = ("_data",)
    def __init__(self, data): self._data = bytearray(data)
    def __buffer__(self, flags): return memoryview(self._data)

class SubCustomBuf(CustomBuf):
    def __buffer__(self, flags):
        log.append(("sub_buffer", int(flags)))
        return super().__buffer__(flags)

cb = CustomBuf(b"abcdef")
with memoryview(cb) as mv:
    print("with mv:", mv.tobytes(), mv.format, mv.readonly, mv.nbytes)
    mv[0], mv[5] = ord("A"), ord("F")
print("after with:", bytes(cb._buf), log)

sb = SlottedBuf(b"slot")
with memoryview(sb) as smv:
    smv[0] = ord("S")
    print("slotted mv:", smv.tobytes())
print("slotted after:", bytes(sb._data))

log.clear()
scb = SubCustomBuf(b"sub")
with memoryview(scb) as scmv:
    scmv[0] = ord("X")
print("subclass after:", bytes(scb._buf), log)

# 3. PEP 688 error paths & deferred __release_buffer__ across derived views
section("3. PEP 688 errors & deferred release")

class BadReturnBuf:
    def __init__(self, ret): self._ret = ret
    def __buffer__(self, flags): return self._ret

class RaisingBuf:
    def __buffer__(self, flags): raise RuntimeError("boom in __buffer__")

class ReleasedReturnBuf:
    def __buffer__(self, flags):
        m = memoryview(b"abc"); m.release(); return m

class ReadonlyCustomBuf:
    def __init__(self): self.events = []
    def __buffer__(self, flags):
        self.events.append(("buf", int(flags))); return memoryview(b"abcd")
    def __release_buffer__(self, view):
        self.events.append(("rel",)); view.release()

for lbl, exc_t, fn in (
    ("bad ret bytes", TypeError, lambda: memoryview(BadReturnBuf(b"x"))),
    ("bad ret int", TypeError, lambda: memoryview(BadReturnBuf(123))),
    ("bad ret None", TypeError, lambda: memoryview(BadReturnBuf(None))),
    ("raising __buffer__", RuntimeError, lambda: memoryview(RaisingBuf())),
    ("released ret", ValueError, lambda: memoryview(ReleasedReturnBuf())),
    ("non-buf int", TypeError, lambda: memoryview(42)), ("non-buf str", TypeError, lambda: memoryview("abc")),
    ("non-buf list", TypeError, lambda: memoryview([1, 2])),
): check_exc(lbl, exc_t, fn)

ro_cb, ro_cb2 = ReadonlyCustomBuf(), ReadonlyCustomBuf()
ba_nc = bytearray(b"abcdefgh")
mv_nc, mv_rel = memoryview(ba_nc)[::2], memoryview(bytearray(b"abcd")); mv_rel.release()
for lbl, target in (
    ("ro_cb", ro_cb), ("raising", RaisingBuf()), ("ro_mv", memoryview(b"abcd")),
    ("noncontig_mv", mv_nc), ("released_mv", mv_rel), ("None", None),
): check_exc("pack_into " + lbl, TypeError, lambda t=target: struct.pack_into("<I", t, 0, 1), True)
for lbl, target in (("ro_cb", ro_cb2), ("raising", RaisingBuf()), ("released_mv", mv_rel), ("None", None)):
    check_exc("readinto " + lbl, TypeError, lambda t=target: io.BytesIO(b"1234").readinto(t), True)
print("ro_cb events:", ro_cb.events, ro_cb2.events); mv_nc.release()

log.clear(); cb2 = CustomBuf(b"01234567"); m_root = memoryview(cb2)
m_sl, m_cast, m_ro = m_root[2:6], m_root[2:6].cast("H"), m_root.toreadonly()
for v, lbl in ((m_root, "root"), (m_sl, "slice"), (m_cast, "cast")):
    v.release(); print("deferred " + lbl + ":", len(log))
m_ro.release(); print("deferred all:", len(log), [e[0] for e in log])
m_ro.release(); print("deferred idempotent:", len(log))

# 4. collections.abc.Buffer checks and virtual registration
section("4. collections.abc.Buffer")
BufABC = collections.abc.Buffer
class DisabledBuf: __buffer__ = None
class VirtualBuf: pass

print("isinstance:", [isinstance(x, BufABC) for x in (
    b"a", bytearray(b"a"), memoryview(b"a"), array.array("B", [1]),
    cb, sb, scb, DisabledBuf(), 1, "a", [1],
)])
print("issubclass:", [issubclass(c, BufABC) for c in (
    bytes, bytearray, memoryview, array.array, mmap.mmap,
    CustomBuf, SubCustomBuf, DisabledBuf, int, str, list, object,
)])
print("virtual before:", issubclass(VirtualBuf, BufABC), isinstance(VirtualBuf(), BufABC))
BufABC.register(VirtualBuf)
print("virtual after:", issubclass(VirtualBuf, BufABC), isinstance(VirtualBuf(), BufABC))

# 5. Standard integer & pointer format codes (portable across LP64/LLP64)
section("5. Integer and pointer format codes")
for fmt in ("b", "h", "i", "l", "q", "n"):
    sz = struct.calcsize(fmt)
    lo, hi = -(1 << (sz * 8 - 1)), (1 << (sz * 8 - 1)) - 1
    ba = bytearray(sz * 3)
    with memoryview(ba).cast(fmt) as mv:
        mv[0], mv[1], mv[2] = -7, 0, 42
        mid = mv.tolist()
        mv[0], mv[2] = lo, hi
        print("signed", fmt, mv.format, mv.itemsize == sz, mv.nbytes == sz * 3,
              mv.c_contiguous, mv.f_contiguous, mv.contiguous, mv.readonly, mid,
              mv[0] == lo and mv[2] == hi, mv.tobytes() == struct.pack("3" + fmt, lo, 0, hi),
              mv.hex() == bytes(ba).hex())
        check_exc(f"{fmt} hi+1", ValueError, lambda: mv.__setitem__(0, hi + 1))
        check_exc(f"{fmt} lo-1", ValueError, lambda: mv.__setitem__(0, lo - 1))
        check_exc(f"{fmt} bad", TypeError, lambda: mv.__setitem__(0, "1"))

for fmt in ("B", "H", "I", "L", "Q", "N"):
    sz = struct.calcsize(fmt)
    hi = (1 << (sz * 8)) - 1
    ba = bytearray(sz * 2)
    with memoryview(ba).cast(fmt) as mv:
        mv[0], mv[1] = 0, 123
        mid = mv.tolist()
        mv[1] = hi
        print("unsigned", fmt, mv.format, mv.itemsize == sz, mv.nbytes == sz * 2,
              mid, mv[0] == 0 and mv[1] == hi, mv.tobytes() == struct.pack("2" + fmt, 0, hi))
        check_exc(f"{fmt} neg", ValueError, lambda: mv.__setitem__(0, -1))
        check_exc(f"{fmt} hi+1", ValueError, lambda: mv.__setitem__(0, hi + 1))
        check_exc(f"{fmt} bad", TypeError, lambda: mv.__setitem__(0, 1.5))

sz_p = struct.calcsize("P")
hi_p, lo_p = (1 << (sz_p * 8)) - 1, -(1 << (sz_p * 8 - 1))
with memoryview(bytearray(sz_p * 3)).cast("P") as mvp:
    mvp[0], mvp[1], mvp[2] = 0, -1, lo_p
    print("ptr P:", mvp.format, mvp.itemsize == sz_p,
          mvp[0] == 0, mvp[1] == hi_p, mvp[2] == (1 << (sz_p * 8 - 1)))
    mvp[0] = hi_p; print("ptr P max:", mvp[0] == hi_p)
    check_exc("P hi+1", ValueError, lambda: mvp.__setitem__(0, hi_p + 1), True)
    check_exc("P lo-1", ValueError, lambda: mvp.__setitem__(0, lo_p - 1), True)
    check_exc("P bad", TypeError, lambda: mvp.__setitem__(0, 1.5))

# 6. Float (e/f/d), bool (?), char (c), and prefix formats (@/<,>,=,!,x)
section("6. Float, bool, char, and format prefixes")
with memoryview(bytearray(6)).cast("e") as mve:
    mve[0], mve[1], mve[2] = 1.5, -0.25, float("inf")
    print("fmt e:", mve.format, mve.itemsize, mve.tolist())
    check_exc("e overflow", ValueError, lambda: mve.__setitem__(0, 1e10), True)
    check_exc("e bigint", ValueError, lambda: mve.__setitem__(0, 10 ** 400), True)

with memoryview(bytearray(8)).cast("f") as mvf:
    mvf[0], mvf[1] = 3.5, -2.25
    print("fmt f:", mvf.format, mvf.itemsize, mvf.tolist())
    mvf[0], mvf[1] = 1e300, -1e300
    print("fmt f saturate:", mvf.tolist())
    check_exc("f bigint", ValueError, lambda: mvf.__setitem__(0, 10 ** 400), True)

with memoryview(bytearray(16)).cast("d") as mvd:
    mvd[0], mvd[1] = 1.25, -99.5
    print("fmt d:", mvd.format, mvd.itemsize, mvd.tolist())
    check_exc("d bigint", ValueError, lambda: mvd.__setitem__(0, 10 ** 400), True)

ba_bool = bytearray(b"\x00\x01\x05\xff")
with memoryview(ba_bool).cast("?") as mvb:
    print("fmt ? read:", mvb.format, mvb.itemsize, mvb.tolist())
    mvb[0], mvb[2] = "truthy", 0
    print("fmt ? write:", mvb.tolist(), list(ba_bool))

ba_c = bytearray(b"abc")
with memoryview(ba_c).cast("c") as mvc:
    print("fmt c read:", mvc.format, mvc.itemsize, mvc[0], mvc.tolist())
    mvc[1] = b"Z"
    print("fmt c write:", mvc.tolist(), bytes(ba_c))
    check_exc("c len 2", ValueError, lambda: mvc.__setitem__(0, b"xy"))
    check_exc("c len 0", ValueError, lambda: mvc.__setitem__(0, b""))
    check_exc("c int", TypeError, lambda: mvc.__setitem__(0, 65))

for pfmt in ("@b", "@B", "@h", "@H", "@i", "@d", "@e", "@?", "@c", "@P"):
    sz = struct.calcsize(pfmt)
    with memoryview(bytes(sz)).cast(pfmt) as pm:
        print("prefix ok:", pfmt, pm.format, pm.itemsize == sz)
for pfmt, bad_v in (("@B", -1), ("@e", 1e10), ("@P", 1 << 100)):
    with memoryview(bytearray(struct.calcsize(pfmt))).cast(pfmt) as pm:
        check_exc("prefix err " + pfmt, ValueError, lambda m=pm, v=bad_v: m.__setitem__(0, v), True)
for bad in ("<i", ">i", "=i", "!i", "<B", ">B", "=H", "!H", "x", "@x", "", "@", "2B", "ii", "u"):
    check_exc(f"bad fmt {bad!r}", ValueError, lambda f=bad: memoryview(bytes(8)).cast(f))

# 7. 1-D <-> 2-D <-> 3-D <-> 0-D cast and itemsize changes
section("7. Multi-dim and itemsize cast")
ba12 = bytearray(range(12))
m1 = memoryview(ba12)
m2, m3 = m1.cast("B", shape=(3, 4)), m1.cast("B", shape=[2, 2, 3])
m2_b, m3_b = m2.cast("B"), m3.cast("B", (12,))
print("2D:", m2.ndim, m2.shape, m2.strides, m2.tolist())
print("3D:", m3.ndim, m3.shape, m3.strides, m3.tolist())
print("back 1D:", m2_b.shape == (12,), m3_b.shape == (12,))

ba_s = bytearray(b"K")
with memoryview(ba_s).cast("B", shape=()) as m0:
    print("0D:", m0.ndim, m0.shape, m0.strides, m0.nbytes, m0[()], m0.tolist(), m0[...] is m0)
    m0[()] = 77; m0[...] = 88
    print("0D write:", m0[()], bytes(ba_s), m0.cast("B").tolist())
    check_exc("0D len", TypeError, lambda: len(m0)); check_exc("0D bool", TypeError, lambda: bool(m0))

ba16 = bytearray(struct.pack("2d", 1.5, -2.5)); mv_raw = memoryview(ba16)
mv_h, mv_kw = mv_raw.cast("H"), mv_raw.cast(format="H", shape=(2, 4))
mv_i = mv_h.cast("b").cast("I"); mv_d2 = mv_i.cast("c").cast("d")
print("itemsize chain:", mv_h.shape, mv_i.shape, mv_d2.tolist(), mv_kw.shape)
check_exc("non-byte->non-byte", TypeError, lambda: mv_h.cast("I"))
for v in (m1, m2, m3, m2_b, m3_b, mv_raw, mv_h, mv_i, mv_d2, mv_kw): v.release()

# 8. cast() validation errors
section("8. cast() validation errors")
m2e = memoryview(bytes(12)).cast("B", (3, 4))
print("empty 1D cast H:", memoryview(b"").cast("H").shape, memoryview(b"").cast("H").strides)
for lbl, exc_t, fn in (
    ("misaligned H", TypeError, lambda: memoryview(b"abc").cast("H")),
    ("misaligned i", TypeError, lambda: memoryview(b"12345").cast("i")),
    ("product mismatch", TypeError, lambda: memoryview(bytes(8)).cast("B", (2, 3))),
    ("neg shape", ValueError, lambda: memoryview(bytes(8)).cast("B", (-2, 4))),
    ("zero dim nonempty", ValueError, lambda: memoryview(bytes(8)).cast("B", (0, 3))),
    ("non-int dim", TypeError, lambda: memoryview(bytes(4)).cast("B", (2, "2"))),
    ("bad shape type", TypeError, lambda: memoryview(bytes(4)).cast("B", 4)),
    ("empty (0,)", TypeError, lambda: memoryview(b"").cast("B", (0,))),
    ("empty (0,3)", TypeError, lambda: memoryview(b"").cast("B", (0, 3))),
    ("non-contig ::2", TypeError, lambda: memoryview(b"abcdef")[::2].cast("B")),
    ("non-contig ::-1", TypeError, lambda: memoryview(b"abcdef")[::-1].cast("B")),
    ("2D->2D", TypeError, lambda: m2e.cast("B", (4, 3))),
    ("2D->0D", TypeError, lambda: m2e.cast("B", ())),
): check_exc(lbl, exc_t, fn)
m2e.release()

# 9. toreadonly(), release(), context manager, and post-release invariants
section("9. toreadonly, release, and context manager")
ba_r = bytearray(b"hello"); mw = memoryview(ba_r)
mro, mro2 = mw.toreadonly(), mw.toreadonly().toreadonly(); mw[0] = ord("H")
print("toreadonly:", mw.readonly, mro.readonly, mro2.readonly, mro.tobytes(), mro2.tobytes())
check_exc("toreadonly assign", TypeError, lambda: mro.__setitem__(0, 65))
try:
    with memoryview(ba_r) as exc_mv: raise KeyError("exit")
except KeyError: pass
check_exc("released on exc", ValueError, lambda: exc_mv.tobytes())

m_child = mw[1:4]; mw.release()
print("child survives:", m_child.tobytes(), mro.tobytes(), mw.release() is None)
for name, fn in (
    ("tolist", lambda: mw.tolist()), ("tobytes", lambda: mw.tobytes()), ("hex", lambda: mw.hex()),
    ("cast", lambda: mw.cast("B")), ("toreadonly", lambda: mw.toreadonly()), ("getitem", lambda: mw[0]),
    ("slice", lambda: mw[0:1]), ("setitem", lambda: mw.__setitem__(0, 1)), ("len", lambda: len(mw)),
    ("bool", lambda: bool(mw)), ("iter", lambda: list(mw)), ("contains", lambda: 72 in mw),
    ("hash", lambda: hash(mw)), ("enter", lambda: mw.__enter__()), ("format", lambda: mw.format),
    ("shape", lambda: mw.shape), ("strides", lambda: mw.strides), ("ndim", lambda: mw.ndim),
    ("itemsize", lambda: mw.itemsize), ("nbytes", lambda: mw.nbytes), ("readonly", lambda: mw.readonly),
    ("obj", lambda: mw.obj), ("c_contig", lambda: mw.c_contiguous), ("f_contig", lambda: mw.f_contiguous),
    ("contig", lambda: mw.contiguous), ("suboffsets", lambda: mw.suboffsets),
): check_exc("post-release " + name, ValueError, fn)
for v in (m_child, mro, mro2): v.release()

# 10. bytearray & bytearray-subclass export-lock invariants
section("10. bytearray export-lock invariants")
ba_l = bytearray(b"abcdef")
v1 = memoryview(ba_l)
v2, v3, v4 = v1[1:5], v1.cast("H"), v1.toreadonly()
for lbl, fn in (
    ("append", lambda: ba_l.append(1)), ("extend", lambda: ba_l.extend(b"xy")),
    ("pop", lambda: ba_l.pop()), ("clear", lambda: ba_l.clear()),
    ("insert", lambda: ba_l.insert(0, 1)), ("remove", lambda: ba_l.remove(ord("a"))),
    ("slice shrink", lambda: ba_l.__setitem__(slice(None), b"")),
    ("slice grow", lambda: ba_l.__setitem__(slice(None), b"0123456789")),
    ("del item", lambda: ba_l.__delitem__(0)), ("iadd", lambda: ba_l.__iadd__(b"z")),
    ("imul 2", lambda: ba_l.__imul__(2)), ("imul 0", lambda: ba_l.__imul__(0)),
    ("imul -1", lambda: ba_l.__imul__(-1)),
):
    check_exc("ba locked " + lbl, BufferError, fn)

ba_l[0], ba_l[1:3] = ord("A"), b"BC"
ba_l.reverse(); ba_l.reverse(); ba_l += b""; ba_l.extend(b""); ba_l *= 1
print("in-place:", bytes(ba_l), v1.tobytes(), v2.tobytes(), v4.tobytes())

ba_e = bytearray()
with memoryview(ba_e):
    ba_e *= 2; print("empty imul 2:", bytes(ba_e))

class SubBA(bytearray): pass
sba = SubBA(b"xy")
with memoryview(sba):
    def _sub_imul():
        global sba; sba *= 2
    check_exc("SubBA locked imul", BufferError, _sub_imul)

for v, lbl in ((v1, "v1"), (v2, "v2"), (v3, "v3")):
    v.release(); check_exc("locked after " + lbl, BufferError, lambda: ba_l.append(1))
v4.release(); ba_l.append(ord("!")); ba_l.extend(b"?")
print("unlocked:", bytes(ba_l))

# 11. Multi-dim indexing, slicing, assignment, contiguity, and errors
section("11. Multi-dim indexing, slicing, and errors")
ba_md = bytearray(range(24))
md2, md3 = memoryview(ba_md).cast("B", (4, 6)), memoryview(ba_md).cast("B", (2, 3, 4))
print("ND idx:", md2[1, 2], md2[-1, -2], md3[1, -1, -2])
md2[-1, -1] = 200
print("ND write:", md3[1, 2, 3], md2.tobytes("C") == md2.tobytes(None),
      md2.tobytes("C") == md2.tobytes("A"), md2.tobytes("F")[:4])
s_rev = md2[::-1]
print("2D rev:", s_rev.shape, s_rev.strides, s_rev.c_contiguous, s_rev.f_contiguous, s_rev.contiguous)

ba_s1 = bytearray(b"01234567")
ms1 = memoryview(ba_s1)
ms1[::2] = b"ABCD"; ms1[2:2] = b""
print("1D stepped assign:", bytes(ba_s1))
for lbl, exc_t, fn in (
    ("slice len", ValueError, lambda: ms1.__setitem__(slice(0, 2), b"123")),
    ("slice fmt", ValueError, lambda: ms1.__setitem__(slice(0, 4), memoryview(bytes(4)).cast("b"))),
    ("oob dim1", IndexError, lambda: md2[4, 0]), ("oob neg dim1", IndexError, lambda: md2[-5, 0]),
    ("oob dim2", IndexError, lambda: md2[0, 6]), ("2D int", NotImplementedError, lambda: md2[0]),
    ("3D partial", NotImplementedError, lambda: md3[0, 1]),
    ("2D tuple slices", NotImplementedError, lambda: md2[:, :]),
    ("2D too many", TypeError, lambda: md2[0, 0, 0]),
    ("2D slice assign", NotImplementedError, lambda: md2.__setitem__(slice(0, 1), bytes(6))),
    ("del item", TypeError, lambda: ms1.__delitem__(0)),
):
    check_exc(lbl, exc_t, fn)
for v in (md2, md3, s_rev, ms1): v.release()

# 12. Cross-format equality (==, !=)
section("12. Cross-format equality")
print("cross eq:",
      memoryview(b"\x00\x7f").cast("B") == memoryview(b"\x00\x7f").cast("b"),
      memoryview(b"\x80").cast("B") == memoryview(b"\x80").cast("b"),
      memoryview(b"\x80").cast("B") != memoryview(b"\x80").cast("b"),
      memoryview(b"\x00\x01").cast("B") == memoryview(b"\x00\x01").cast("?"),
      memoryview(b"\x01\x02").cast("B") == memoryview(struct.pack("2i", 1, 2)).cast("i"),
      memoryview(b"\x01\x02").cast("B") == memoryview(struct.pack("2d", 1.0, 2.0)).cast("d"),
      memoryview(b"a").cast("B") == memoryview(b"a").cast("c"),
      memoryview(b"a").cast("c") == b"a",
      memoryview(b"a").cast("c") == memoryview(b"a").cast("c"))
print("shape/type eq:",
      memoryview(bytes(6)).cast("B", (2, 3)) == memoryview(bytes(6)).cast("B", (3, 2)),
      memoryview(bytes(6)).cast("B", (2, 3)) == bytes(6),
      memoryview(b"a").cast("B", ()) == memoryview(b"a").cast("B", ()),
      memoryview(b"a").cast("B", ()) == memoryview(b"a"),
      memoryview(b"") == memoryview(bytes(4)).cast("B", (2, 2))[1:1],
      memoryview(b"abc") == [97, 98, 99], memoryview(b"abc") == bytearray(b"abc"))
m_nan = memoryview(struct.pack("2d", 1.0, float("nan"))).cast("d")
print("NaN:", m_nan == m_nan, m_nan != m_nan)
m_nan.release()
print("released eq:", m_nan == m_nan, m_nan == memoryview(b""))

# 13. hash() invariants and dict/set cross-format behavior
section("13. hash() invariants")
for lbl, v, ref in (
    ("1D B", memoryview(b"hello"), b"hello"),
    ("1D b ascii", memoryview(b"hello").cast("b"), b"hello"),
    ("1D b high", memoryview(b"\xff\x80").cast("b"), b"\xff\x80"),
    ("1D c", memoryview(b"hello").cast("c"), b"hello"),
    ("1D rev", memoryview(b"abcd")[::-1], b"dcba"),
    ("2D B", memoryview(b"abcdef").cast("B", (2, 3)), b"abcdef"),
    ("0D B", memoryview(b"A").cast("B", ()), b"A"),
):
    print("hash", lbl, hash(v) == hash(ref))
for lbl, exc_t, fn in (
    ("writable", ValueError, lambda: hash(memoryview(bytearray(b"ab")))),
    ("ba toreadonly", TypeError, lambda: hash(memoryview(bytearray(b"ab")).toreadonly())),
    ("fmt h", ValueError, lambda: hash(memoryview(bytes(4)).cast("h"))),
    ("fmt d", ValueError, lambda: hash(memoryview(bytes(8)).cast("d"))),
    ("fmt ?", ValueError, lambda: hash(memoryview(b"\x00\x01").cast("?"))),
):
    check_exc("hash " + lbl, exc_t, fn)
d = {b"abc": "bytes_val"}
print("dict:", d[memoryview(b"abc")], d[memoryview(b"abc").cast("b")],
      memoryview(b"abc").cast("c") in d)

# 14. Stdlib consumers, array/BytesIO locks, and builtin buffer dunders
section("14. Stdlib consumers and builtin buffer dunders")
cb_io = CustomBuf(b"\x00\x00\x00\x00")
struct.pack_into("<I", cb_io, 0, 0x01020304)
print("pack/unpack custom:", struct.unpack("<I", cb_io), bytes(cb_io), bytearray(cb_io))
arr = array.array("h", [10, -20, 30])
with memoryview(arr) as mva:
    mva[1] = -99; check_exc("array locked", BufferError, lambda: arr.append(40))
arr.append(40); print("array unlocked:", list(arr))
bio = io.BytesIO(b"hello")
gb = bio.getbuffer(); gb[0] = ord("H")
for lbl, fn in (("write", lambda: bio.write(b"!")), ("truncate", lambda: bio.truncate(2)),
                ("close", lambda: bio.close())):
    check_exc("BytesIO " + lbl, BufferError, fn)
gb.release(); bio.close(); print("BytesIO closed:", bio.closed)
bmv = b"hi".__buffer__(BF.FULL_RO)
print("bytes.__buffer__:", bmv.tobytes(), bmv.readonly); bmv.release()
ba_d = bytearray(b"hi")
bamv = ba_d.__buffer__(BF.FULL)
ba_d.__release_buffer__(bamv)
ba_d.append(ord("!")); print("ba __buffer__/__release_buffer__:", bytes(ba_d))
