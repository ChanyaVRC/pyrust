"""CPython 3.12.3 parity suite for PyRust v19 Unit F1 (`io.BytesIO.readinto`
register-window fast method, single-borrow `read_into_open`, and `BytesIO`
constructor polish)."""

import array
import io


def assert_raises(exc_type, fn, *args, **kwargs):
    try:
        fn(*args, **kwargs)
    except exc_type as exc:
        return exc
    except BaseException as exc:
        raise AssertionError(
            f"expected {exc_type.__name__}, got {type(exc).__name__}: {exc}"
        ) from exc
    raise AssertionError(f"expected {exc_type.__name__}, but call succeeded")


def test_closed_error_order():
    # CPython 3.12.3 validates the writable buffer argument BEFORE checking
    # whether the BytesIO stream is closed: non-writable args raise TypeError,
    # while valid writable buffers raise ValueError("I/O operation on closed file.").
    b = io.BytesIO(b"abcdef")
    b.close()
    ri = b.readinto

    for bad in (123, b"xyz", "xyz", None, [1, 2], memoryview(b"abc")):
        assert_raises(TypeError, b.readinto, bad)
        assert_raises(TypeError, ri, bad)
        assert_raises(TypeError, io.BytesIO.readinto, b, bad)
        assert_raises(TypeError, b.readinto1, bad)

    for good in (
        bytearray(4),
        bytearray(0),
        memoryview(bytearray(4)),
        array.array("B", [0, 0]),
    ):
        exc = assert_raises(ValueError, b.readinto, good)
        assert str(exc) == "I/O operation on closed file."
        exc2 = assert_raises(ValueError, ri, good)
        assert str(exc2) == "I/O operation on closed file."
        exc3 = assert_raises(ValueError, b.readinto1, good)
        assert str(exc3) == "I/O operation on closed file."


def test_arity_and_kwargs():
    b = io.BytesIO(b"abc")
    ri = b.readinto
    ba = bytearray(2)

    assert_raises(TypeError, b.readinto)
    assert_raises(TypeError, ri)
    assert_raises(TypeError, b.readinto, ba, ba)
    assert_raises(TypeError, ri, ba, ba)
    assert_raises(TypeError, b.readinto, buffer=ba)
    assert_raises(TypeError, ri, buffer=ba)


def test_backings_and_cursor_edges():
    # 1. Borrowed backing (exact bytes)
    src = b"0123456789abcdef"
    b = io.BytesIO(src)
    buf = bytearray(4)

    assert b.readinto(buf) == 4
    assert bytes(buf) == b"0123"
    assert b.tell() == 4

    # Bound method in loop (hits CallReg + DirectNativeMethod fast_method)
    ri = b.readinto
    chunks = []
    for _ in range(5):
        n = ri(buf)
        chunks.append((n, bytes(buf[:n])))
    assert chunks == [
        (4, b"4567"),
        (4, b"89ab"),
        (4, b"cdef"),
        (0, b""),
        (0, b""),
    ]
    assert b.tell() == 16

    # Empty bytearray
    b.seek(3)
    empty = bytearray(0)
    assert b.readinto(empty) == 0
    assert ri(empty) == 0
    assert b.tell() == 3

    # Past EOF preserves cursor
    b.seek(100)
    buf2 = bytearray(b"ZZZZ")
    assert b.readinto(buf2) == 0
    assert bytes(buf2) == b"ZZZZ"
    assert b.tell() == 100
    assert ri(buf2) == 0
    assert b.tell() == 100

    # 2. Inline backing (mutated via write)
    b.seek(0)
    b.write(b"ABCD")
    b.seek(0)
    buf3 = bytearray(6)
    assert b.readinto(buf3) == 6
    assert bytes(buf3) == b"ABCD45"
    assert ri(buf3) == 6
    assert bytes(buf3) == b"6789ab"
    assert b.readinto(buf3) == 4
    assert bytes(buf3) == b"cdefab"

    # 3. Shared backing (getbuffer active) + distinct bytearray
    b.seek(2)
    mv = b.getbuffer()
    try:
        buf4 = bytearray(5)
        assert b.readinto(buf4) == 5
        assert bytes(buf4) == b"CD456"
        assert ri(buf4) == 5
        assert bytes(buf4) == b"789ab"
    finally:
        mv.release()

    # 4. Exporting memoryview from target bytearray still allows readinto
    b.seek(0)
    ba_exp = bytearray(4)
    ba_mv = memoryview(ba_exp)
    try:
        assert ri(ba_exp) == 4
        assert bytes(ba_mv) == b"ABCD"
    finally:
        ba_mv.release()


def test_self_aliasing_getbuffer():
    # Forward overlap: copy src[2..6] into dst[0..4]
    b = io.BytesIO(b"abcdef")
    b.seek(2)
    mv = b.getbuffer()
    try:
        n = b.readinto(mv)
        assert n == 4
        assert bytes(mv) == b"cdefef"
        assert b.tell() == 6
    finally:
        mv.release()
    assert b.getvalue() == b"cdefef"

    # Backward overlap: copy src[0..4] into dst[2..6]
    b2 = io.BytesIO(b"abcdef")
    mv2 = b2.getbuffer()
    sub = mv2[2:6]
    try:
        n2 = b2.readinto(sub)
        assert n2 == 4
        assert bytes(mv2) == b"ababcd"
        assert b2.tell() == 4
    finally:
        sub.release()
        mv2.release()
    assert b2.getvalue() == b"ababcd"


def test_other_writable_buffers_and_subclasses():
    # memoryview slice
    b = io.BytesIO(b"hello world")
    raw = bytearray(b"----------")
    mv = memoryview(raw)[2:7]
    assert b.readinto(mv) == 5
    assert bytes(raw) == b"--hello---"
    mv.release()

    # array.array('B')
    arr = array.array("B", [0, 0, 0, 0, 0, 0])
    assert b.readinto(arr) == 6
    assert bytes(arr) == b" world"

    # bytearray subclass
    class SubBA(bytearray):
        pass

    b2 = io.BytesIO(b"subclass-bytes")
    sba = SubBA(8)
    assert b2.readinto(sba) == 8
    assert bytes(sba) == b"subclass"
    b2.close()
    exc = assert_raises(ValueError, b2.readinto, SubBA(4))
    assert str(exc) == "I/O operation on closed file."

    # Custom PEP 688 __buffer__ / __release_buffer__
    class CustomBuf:
        def __init__(self, size):
            self._ba = bytearray(size)
            self.events = []

        def __buffer__(self, flags):
            self.events.append(("buf", flags))
            return memoryview(self._ba)

        def __release_buffer__(self, view):
            self.events.append("rel")
            view.release()

    b3 = io.BytesIO(b"pep688")
    cb = CustomBuf(4)
    assert b3.readinto(cb) == 4
    assert bytes(cb._ba) == b"pep6"
    assert len(cb.events) == 2 and cb.events[0][0] == "buf" and cb.events[1] == "rel"

    # Closed BytesIO still acquires and releases custom __buffer__ before ValueError
    b3.close()
    cb2 = CustomBuf(4)
    exc = assert_raises(ValueError, b3.readinto, cb2)
    assert str(exc) == "I/O operation on closed file."
    assert len(cb2.events) == 2 and cb2.events[0][0] == "buf" and cb2.events[1] == "rel"

    # BytesIO subclass
    class SubBIO(io.BytesIO):
        pass

    sb = SubBIO(b"xyz123")
    ba = bytearray(3)
    sri = sb.readinto
    assert sb.readinto(ba) == 3
    assert bytes(ba) == b"xyz"
    assert sri(ba) == 3
    assert bytes(ba) == b"123"
    assert sri(ba) == 0


def test_bytesio_constructor_and_pool_recycle():
    data = b"payload-0123456789"
    BytesIO = io.BytesIO

    # Empty, exact bytes, bytearray, memoryview, subclass, kwarg
    assert io.BytesIO().getvalue() == b""
    assert io.BytesIO(b"").getvalue() == b""
    assert io.BytesIO(data).getvalue() == data
    assert BytesIO(data).getvalue() == data
    assert io.BytesIO(bytearray(data)).getvalue() == data
    assert io.BytesIO(memoryview(data)).getvalue() == data
    assert io.BytesIO(initial_bytes=data).getvalue() == data

    class SubBIO(io.BytesIO):
        pass

    assert SubBIO().getvalue() == b""
    assert SubBIO(data).getvalue() == data

    # Invalid constructor arguments
    assert_raises(TypeError, io.BytesIO, 123)
    assert_raises(TypeError, io.BytesIO, "not-bytes")
    assert_raises(TypeError, io.BytesIO, b"a", b"b")

    # Tight recycle loop exercising POOL_BYTESIO_STATE across Inline & Borrowed
    for i in range(64):
        b_empty = io.BytesIO()
        b_empty.write(b"abc")
        assert b_empty.getvalue() == b"abc"

        b_cow = io.BytesIO(data)
        assert b_cow.tell() == 0
        assert not b_cow.closed
        buf = bytearray(7)
        assert b_cow.readinto(buf) == 7
        assert bytes(buf) == b"payload"


def test_readinto_loop_scaling_correctness():
    # Mirror bio_readinto_{100,1k} loop shapes for both bound and method calls.
    payload = b"x" * 1024
    buf = bytearray(64)

    bio = io.BytesIO(payload)
    ri = bio.readinto
    total = 0
    for _ in range(20):
        total += ri(buf)
    assert total == 1024

    bio.seek(0)
    total2 = 0
    for _ in range(20):
        total2 += bio.readinto(buf)
    assert total2 == 1024


test_closed_error_order()
test_arity_and_kwargs()
test_backings_and_cursor_edges()
test_self_aliasing_getbuffer()
test_other_writable_buffers_and_subclasses()
test_bytesio_constructor_and_pool_recycle()
test_readinto_loop_scaling_correctness()
print("ALL_V19_F1_BIO_READINTO_PARITY_OK")
