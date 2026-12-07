import binascii
import hashlib
import io
import struct


def check_exc(label, expected_type, fn, check_msg=True):
    try:
        fn()
    except Exception as exc:
        if check_msg:
            print(label, "EXC:", type(exc).__name__, "|", str(exc))
        else:
            print(label, "EXC:", type(exc).__name__)
        assert isinstance(exc, expected_type), (label, type(exc), expected_type)
    else:
        raise AssertionError(f"{label}: expected {expected_type.__name__}, got no exception")


def dump_mv(label, mv):
    print(
        label,
        mv.format,
        mv.ndim,
        mv.shape,
        mv.strides,
        mv.nbytes,
        mv.itemsize,
        mv.c_contiguous,
        mv.f_contiguous,
        mv.contiguous,
        mv.readonly,
        mv.tolist(),
        mv.tobytes("C"),
        mv.tobytes("F"),
        mv.tobytes("A"),
    )


# 1. 2D slicing across positive, negative, strided, single-row, and empty slices
m = memoryview(bytes(range(12))).cast("B", (3, 4))
dump_mv("m", m)
dump_mv("m[:]", m[:])
dump_mv("m[1:]", m[1:])
dump_mv("m[:2]", m[:2])
dump_mv("m[1:2]", m[1:2])
dump_mv("m[1:1]", m[1:1])
dump_mv("m[2:2]", m[2:2])
dump_mv("m[5:10]", m[5:10])
dump_mv("m[::2]", m[::2])
dump_mv("m[1::2]", m[1::2])
dump_mv("m[::-1]", m[::-1])
dump_mv("m[::-2]", m[::-2])
dump_mv("m[1:2:-1]", m[1:2:-1])
dump_mv("m[2:0:-1]", m[2:0:-1])
dump_mv("m[1:1:2]", m[1:1:2])
dump_mv("m[1:1:-2]", m[1:1:-2])
dump_mv("m[1:2:5]", m[1:2:5])
dump_mv("m[0:1:-1]", m[0:1:-1])
dump_mv("m[1:2][::-1]", m[1:2][::-1])
dump_mv("m[::2][::-1]", m[::2][::-1])
dump_mv("m[::-1][::-1]", m[::-1][::-1])
dump_mv("m[1:1][::-2]", m[1:1][::-2])
print("len/bool 2d slices:", len(m[1:]), bool(m[1:]), len(m[1:1]), bool(m[1:1]))

# Chained negative/strided slicing on 6x4
m6 = memoryview(bytes(range(24))).cast("B", (6, 4))
s1 = m6[::-1]
s2 = s1[1:5:2]
s3 = s2[::-1]
s4 = m6[1:5:2][::-1]
dump_mv("chained s1", s1)
dump_mv("chained s2", s2)
dump_mv("chained s3", s3)
dump_mv("chained s4", s4)
print("chained eq:", s3 == s4, s2 == s4, m6[::2] == m6[::-2][::-1])

# 2. Contiguity flags on shapes with size-1 dimensions
for shape, data in [
    ((1, 4), range(4)),
    ((4, 1), range(4)),
    ((1, 1), range(1)),
    ((2, 1, 3), range(6)),
    ((1, 3, 1), range(3)),
]:
    v = memoryview(bytes(data)).cast("B", shape)
    dump_mv(f"shape {shape}", v)
    dump_mv(f"shape {shape} [::-1]", v[::-1])
    dump_mv(f"shape {shape} [::2]", v[::2])
    dump_mv(f"shape {shape} [1:]", v[1:])

# 3. 3D views and multi-byte formats ('h', 'i', 'd', 'c', '?')
m3 = memoryview(bytes(range(24))).cast("B", (2, 3, 4))
dump_mv("m3[1:]", m3[1:])
dump_mv("m3[::-1]", m3[::-1])
dump_mv("m3[1:1]", m3[1:1])
print("m3[1, 2, 3]:", m3[1, 2, 3], "m3[-1, -1, -1]:", m3[-1, -1, -1])
print("m3[1:][0, 2, 3]:", m3[1:][0, 2, 3], "m3[::-1][0, 0, 0]:", m3[::-1][0, 0, 0])

ba_h = bytearray(struct.pack("24h", *range(-12, 12)))
m3h = memoryview(ba_h).cast("h", (2, 3, 4))
dump_mv("m3h[1:]", m3h[1:])
dump_mv("m3h[::-1]", m3h[::-1])
print("m3h[1:][0, 2, 3]:", m3h[1:][0, 2, 3])
m3h[::-1][0, 1, 2] = -500
print("m3h after rev write:", m3h.tolist())

ba_i = bytearray(struct.pack("6i", 10, -20, 30, -40, 50, -60))
m2i = memoryview(ba_i).cast("i", (3, 2))
dump_mv("m2i[::2]", m2i[::2])
dump_mv("m2i[::-1]", m2i[::-1])
m2i[::2][1, 1] = 99999
print("m2i after strided write:", m2i.tolist())

ba_d = bytearray(struct.pack("6d", 1.5, -2.5, 3.25, 4.75, -5.5, 6.0))
m2d = memoryview(ba_d).cast("d", (3, 2))
dump_mv("m2d[1:]", m2d[1:])
dump_mv("m2d[::-1]", m2d[::-1])
m2d[1:][0, 1] = 42.125
print("m2d after slice write:", m2d.tolist())

m2c = memoryview(b"abcdefgh").cast("c", (2, 4))
dump_mv("m2c[::-1]", m2c[::-1])
m2b = memoryview(bytes([0, 1, 0, 2, 3, 0])).cast("?", (3, 2))
dump_mv("m2b[::2]", m2b[::2])

# 4. Writable bytearray mutation via 2D slices & release locking
ba = bytearray(range(12))
mw = memoryview(ba).cast("B", (3, 4))
mw[1, 2] = 66
mw[-1, -1] = 77
s_tail = mw[1:]
s_tail[0, 0] = 44
s_rev = mw[::-1]
s_rev[0, 1] = 88
s_step = mw[::2]
s_step[1, 2] = 99
print("mutated ba:", list(ba))
print("mutated mw:", mw.tolist())
print("mutated s_tail:", s_tail.tolist())
print("mutated s_rev:", s_rev.tolist())
print("mutated s_step:", s_step.tolist())

mw.release()
check_exc("ba locked while subviews alive", BufferError, lambda: ba.append(1), check_msg=False)
print("s_tail alive after parent release:", s_tail.tolist())
s_tail.release()
s_rev.release()
s_step.release()
ba.append(123)
print("ba unlocked after all released:", len(ba), ba[-1])

# 5. 0D Ellipsis and () indexing/assignment
ba0 = bytearray(b"A")
m0 = memoryview(ba0).cast("B", ())
print("m0[...] is m0:", m0[...] is m0, "m0[()]:", m0[()])
m0[...] = 90
print("m0 after ... assign:", m0[()], ba0)
m0[()] = 65
print("m0 after () assign:", m0[()], ba0)
m0.release()

# 6. hex(), hash(), equality (including NaN and empty multi-dim views)
print("hex m[1:]:", m[1:].hex())
print("hex m[::2] sep:", m[::2].hex(":"))
print("hex m[::-1] sep/4:", m[::-1].hex(":", 4))
print("hex m[1:1]:", repr(m[1:1].hex()))

print("hash m[1:]:", hash(m[1:]) == hash(m[1:].tobytes()))
print("hash m[::2]:", hash(m[::2]) == hash(m[::2].tobytes()))
print("hash m[::-1]:", hash(m[::-1]) == hash(m[::-1].tobytes()))
print("hash m[1:1]:", hash(m[1:1]) == hash(b""))

m_b = memoryview(bytes(range(12))).cast("b", (3, 4))
print(
    "eq multidim:",
    m[1:] == memoryview(bytes(range(4, 12))).cast("B", (2, 4)),
    m[1:] == bytes(range(4, 12)),
    m[::2] == memoryview(bytes([0, 1, 2, 3, 8, 9, 10, 11])).cast("B", (2, 4)),
    m[::-1] == memoryview(bytes([8, 9, 10, 11, 4, 5, 6, 7, 0, 1, 2, 3])).cast("B", (3, 4)),
    m[1:] == m_b[1:],
    m[::-1] == m_b[::-1],
    memoryview(bytes([255] * 12)).cast("B", (3, 4))[1:]
    == memoryview(bytes([255] * 12)).cast("b", (3, 4))[1:],
    m == m[:],
    m[1:] == m[1:],
)

m04 = m[1:1]
m03 = memoryview(bytes(9)).cast("B", (3, 3))[1:1]
m034 = m3[1:1]
print(
    "eq empty multidim:",
    m04 == m03,
    m04 == m034,
    m04 == memoryview(b""),
    m04 == b"",
    m04 == memoryview(bytes(12)).cast("H", (3, 2))[1:1],
)

m_nan = memoryview(struct.pack("4f", 0.0, float("nan"), 2.0, 3.0)).cast("f", (2, 2))
print("nan eq:", m_nan == m_nan, m_nan != m_nan, m_nan[0:1] == m_nan[0:1], m_nan[1:] == m_nan[1:])
m_nan.release()
print("released nan self eq:", m_nan == m_nan)

# 7. cast() on sliced multi-dim views
print("m[1:].cast('B'):", m[1:].cast("B").shape, m[1:].cast("B").tolist())
print("m[1:].cast('H'):", m[1:].cast("H").shape, m[1:].cast("H").tolist())
print("m[1:].cast('B', (8,)):", m[1:].cast("B", (8,)).shape, m[1:].cast("B", (8,)).tolist())
print("m[1:2][::-1].cast('B'):", m[1:2][::-1].cast("B").tolist())
print("0d->1d cast:", memoryview(b"1").cast("B", ()).cast("B").tolist())
print("0d->1d explicit:", memoryview(b"1").cast("B", ()).cast("B", (1,)).tolist())
print("1d empty cast('H'):", memoryview(b"abc")[1:1].cast("H").shape)

check_exc("cast 2d->2d", TypeError, lambda: m[1:].cast("B", (4, 2)))
check_exc("cast 2d->0d", TypeError, lambda: m[1:].cast("B", ()))
check_exc("cast 0d->0d", TypeError, lambda: memoryview(b"1").cast("B", ()).cast("B", ()))
check_exc("cast 0d->2d", TypeError, lambda: memoryview(b"1").cast("B", ()).cast("B", (1, 1)))
check_exc("cast non-contig ::2", TypeError, lambda: m[::2].cast("B"))
check_exc("cast non-contig ::-1", TypeError, lambda: m[::-1].cast("B"))
check_exc("cast 2d empty", TypeError, lambda: m[1:1].cast("B"))
check_exc("cast 3d empty", TypeError, lambda: m3[1:1].cast("B"))
check_exc("cast 1d empty explicit", TypeError, lambda: memoryview(b"").cast("B", (0,)))
check_exc("cast bad shape type", TypeError, lambda: m[1:].cast("B", "bad"))
check_exc("cast 2d->2d precedence neg", TypeError, lambda: m.cast("B", (-1, 4)))

# 8. Buffer protocol consumers on sliced multi-dim views
print("bytes(m[1:]):", bytes(m[1:]))
print("bytes(m[::2]):", bytes(m[::2]))
print("bytes(m[::-1]):", bytes(m[::-1]))
print("bytes(m[1:1]):", bytes(m[1:1]))
print("bytearray(m[::2]):", bytearray(m[::2]))
print("bytearray(m[::-1]):", bytearray(m[::-1]))
print("memoryview(m[::2]):", memoryview(m[::2]).shape, memoryview(m[::2]).strides, memoryview(m[::2]) == m[::2])
print("m[::2].toreadonly():", m[::2].toreadonly().readonly, m[::2].toreadonly() == m[::2])
print("struct.unpack m[1:]:", struct.unpack("8B", m[1:]))
print("hashlib m[1:]:", hashlib.sha256(m[1:]).hexdigest())
print("binascii m[1:]:", binascii.hexlify(m[1:]))
check_exc("hashlib non-contig", BufferError, lambda: hashlib.sha256(m[::2]))
ba_io = bytearray(12)
mv_io = memoryview(ba_io).cast("B", (3, 4))
print("BytesIO.readinto mv_io[1:]:", io.BytesIO(b"ABCDEFGH").readinto(mv_io[1:]), bytes(ba_io))
mv_io.release()

# 9. Exact CPython 3.12.3 error semantics on getitem / setitem / iter / contains
check_exc("get m[1]", NotImplementedError, lambda: m[1])
check_exc("get m[-1]", NotImplementedError, lambda: m[-1])
check_exc("get m[100]", NotImplementedError, lambda: m[100])
check_exc("get m['a']", TypeError, lambda: m["a"])
check_exc("get m[1.5]", TypeError, lambda: m[1.5])
check_exc("get m[...]", TypeError, lambda: m[...])
check_exc("get m[1<<100]", IndexError, lambda: m[1 << 100])
check_exc("get m[()]", NotImplementedError, lambda: m[()])
check_exc("get m[(0,)]", NotImplementedError, lambda: m[(0,)])
check_exc("get m[(1<<100,)]", NotImplementedError, lambda: m[(1 << 100,)])
check_exc("get m3[1, 2]", NotImplementedError, lambda: m3[1, 2])
check_exc("get m[(slice(None),)]", NotImplementedError, lambda: m[(slice(None),)])
check_exc("get m[1:, 2:]", NotImplementedError, lambda: m[1:, 2:])
check_exc("get m1[(slice(1, 3),)]", NotImplementedError, lambda: memoryview(b"abcd")[(slice(1, 3),)])
check_exc("get m[1, :]", TypeError, lambda: m[1, :])
check_exc("get m[:, 1]", TypeError, lambda: m[:, 1])
check_exc("get m[0, 0, 'x']", TypeError, lambda: m[0, 0, "x"])
check_exc("get m[100, 'x']", TypeError, lambda: m[100, "x"])
check_exc("get m[0, 0, 0]", TypeError, lambda: m[0, 0, 0])
check_exc("get m[1, 4]", IndexError, lambda: m[1, 4])
check_exc("get m[100, 0]", IndexError, lambda: m[100, 0])
check_exc("get m[::0]", ValueError, lambda: m[::0])
check_exc("get m3[1:1][0, 0, 0]", IndexError, lambda: m3[1:1][0, 0, 0])

mw2 = memoryview(bytearray(12)).cast("B", (3, 4))
m1w = memoryview(bytearray(4))
check_exc("set mw2[1:] = ...", NotImplementedError, lambda: mw2.__setitem__(slice(1, None), m[1:]))
check_exc("set mw2[::0] = ...", NotImplementedError, lambda: mw2.__setitem__(slice(None, None, 0), b""))
check_exc("set mw2[(slice(1, None),)]", NotImplementedError, lambda: mw2.__setitem__((slice(1, None),), m[1:]))
check_exc("set mw2[(slice(None), slice(None))]", NotImplementedError, lambda: mw2.__setitem__((slice(None), slice(None)), m))
check_exc("set m1w[(slice(1, 3),)]", NotImplementedError, lambda: m1w.__setitem__((slice(1, 3),), b"ab"))
check_exc("set mw2[1] = ...", NotImplementedError, lambda: mw2.__setitem__(1, b"abcd"))
check_exc("set mw2[1<<100] = ...", NotImplementedError, lambda: mw2.__setitem__(1 << 100, b"abcd"))
check_exc("set mw2[(1,)] = ...", NotImplementedError, lambda: mw2.__setitem__((1,), b"abcd"))
check_exc("set mw2[()] = ...", NotImplementedError, lambda: mw2.__setitem__((), b"abcd"))
check_exc("set mw2['a'] = 1", TypeError, lambda: mw2.__setitem__("a", 1))
check_exc("set mw2[0, :] = 1", TypeError, lambda: mw2.__setitem__((0, slice(None)), 1))
check_exc("set mw2[0, 0, 'x'] = 1", TypeError, lambda: mw2.__setitem__((0, 0, "x"), 1))
check_exc("set mw2[0, 0, 0] = 1", TypeError, lambda: mw2.__setitem__((0, 0, 0), 1))
check_exc("set mw2[1, 4] = 1", IndexError, lambda: mw2.__setitem__((1, 4), 1))
check_exc("set ro m[1:]", TypeError, lambda: m.__setitem__(slice(1, None), m[1:]))
check_exc("set ro m[1, 2]", TypeError, lambda: m.__setitem__((1, 2), 0))
mw2.release()
m1w.release()

check_exc("0 in m", NotImplementedError, lambda: 0 in m)
check_exc("0 in m[1:1]", NotImplementedError, lambda: 0 in m[1:1])
check_exc("iter(m)", NotImplementedError, lambda: iter(m))
check_exc("list(m[1:1])", NotImplementedError, lambda: list(m[1:1]))
