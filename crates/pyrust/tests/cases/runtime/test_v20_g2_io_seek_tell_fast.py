"""CPython 3.12.3 parity suite for PyRust v20 Wave 1 Unit G2
(`io.BytesIO.{seek,tell}` & `io.StringIO.{seek,tell}` `DirectNativeMethod`
register-window fast paths)."""

import io
import sys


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


def test_bytesio_seek_tell_basic_and_backings():
    # 1. Borrowed COW backing (exact bytes)
    src = b"0123456789abcdef"
    bio = io.BytesIO(src)
    sk = bio.seek
    tl = bio.tell

    # Warm both direct method and bound-method sites across loops.
    for i in range(16):
        assert sk(i) == i
        assert tl() == i
        assert bio.seek(15 - i) == 15 - i
        assert bio.tell() == 15 - i

    # SEEK_SET / SEEK_CUR / SEEK_END (including clamping to 0)
    assert sk(0, io.SEEK_SET) == 0
    assert sk(6, io.SEEK_SET) == 6
    assert tl() == 6
    assert sk(4, io.SEEK_CUR) == 10
    assert bio.seek(-3, io.SEEK_CUR) == 7
    assert sk(-100, io.SEEK_CUR) == 0
    assert tl() == 0
    assert sk(0, io.SEEK_END) == 16
    assert sk(-4, io.SEEK_END) == 12
    assert bio.read(4) == b"cdef"
    assert tl() == 16
    assert sk(-100, io.SEEK_END) == 0
    assert tl() == 0
    assert bio.seek(-999, io.SEEK_END) == 0
    assert sk(5, io.SEEK_END) == 21
    assert tl() == 21
    assert bio.read() == b""
    assert tl() == 21

    # Huge negative SEEK_CUR clamps to 0 without OverflowError
    assert sk(10) == 10
    assert sk(-(1 << 63), io.SEEK_CUR) == 0
    assert tl() == 0
    assert bio.seek(10) == 10
    assert bio.seek(-(1 << 63), io.SEEK_CUR) == 0
    assert bio.tell() == 0

    # Seek past EOF does not grow buffer until write; write NUL-pads gap
    bio_gap = io.BytesIO(b"abc")
    gsk = bio_gap.seek
    gtl = bio_gap.tell
    assert gsk(6) == 6
    assert gtl() == 6
    assert bio_gap.getvalue() == b"abc"
    assert bio_gap.read() == b""
    assert gtl() == 6
    assert bio_gap.write(b"Z") == 1
    assert gtl() == 7
    assert bio_gap.getvalue() == b"abc\x00\x00\x00Z"

    # 2. Inline owned backing (mutated via write)
    bio.seek(0)
    assert bio.write(b"ABCD") == 4
    assert sk(0) == 0
    assert tl() == 0
    assert bio.read(6) == b"ABCD45"
    assert tl() == 6
    assert sk(-2, io.SEEK_CUR) == 4
    assert sk(0, io.SEEK_END) == 16

    # 3. Shared backing (active memoryview from getbuffer)
    mv = bio.getbuffer()
    try:
        assert sk(2) == 2
        assert tl() == 2
        assert sk(3, io.SEEK_CUR) == 5
        assert sk(-10, io.SEEK_CUR) == 0
        assert sk(-2, io.SEEK_END) == 14
        assert bio.read() == b"ef"
        assert tl() == 16
    finally:
        mv.release()


def test_bytesio_errors_and_edge_types():
    bio = io.BytesIO(b"abcdef")
    sk = bio.seek
    tl = bio.tell

    # Negative SEEK_SET
    for fn in (bio.seek, sk):
        exc = assert_raises(ValueError, fn, -1)
        assert str(exc) == "negative seek value -1"
        exc2 = assert_raises(ValueError, fn, -5, 0)
        assert str(exc2) == "negative seek value -5"

    # Invalid whence
    for bad_w in (-1, 3, 99):
        exc = assert_raises(ValueError, bio.seek, 0, bad_w)
        assert str(exc) == f"invalid whence ({bad_w}, should be 0, 1 or 2)"
        exc2 = assert_raises(ValueError, sk, 0, bad_w)
        assert str(exc2) == f"invalid whence ({bad_w}, should be 0, 1 or 2)"

    # Positive i64 overflow on SEEK_CUR / SEEK_END
    assert sk(10) == 10
    exc = assert_raises(OverflowError, sk, (1 << 63) - 1, io.SEEK_CUR)
    assert str(exc) == "new position too large"
    exc2 = assert_raises(OverflowError, bio.seek, (1 << 63) - 1, io.SEEK_END)
    assert str(exc2) == "new position too large"
    assert tl() == 10

    # Boxed i64 (outside inline i48 range) round-trip
    big_i64 = 1 << 50
    assert sk(big_i64) == big_i64
    assert tl() == big_i64
    assert bio.tell() == big_i64
    assert sk(1, io.SEEK_CUR) == big_i64 + 1
    assert tl() == big_i64 + 1

    # bool arguments (int subclass)
    assert sk(True) == 1
    assert tl() == 1
    assert sk(False, True) == 1
    assert bio.seek(True, False) == 1
    assert bio.seek(False, 2) == 6

    # BigInt overflow
    for huge in (1 << 100, -(1 << 100)):
        assert_raises(OverflowError, bio.seek, huge)
        assert_raises(OverflowError, sk, huge)
    assert_raises(OverflowError, bio.seek, 0, 1 << 40)
    assert_raises(OverflowError, sk, 0, 1 << 40)

    # Non-int, wrong arity, keyword args
    for bad in ("3", 1.5, None, [0]):
        assert_raises(TypeError, bio.seek, bad)
        assert_raises(TypeError, sk, bad)
        assert_raises(TypeError, bio.seek, 0, bad)
        assert_raises(TypeError, sk, 0, bad)

    assert_raises(TypeError, bio.seek)
    assert_raises(TypeError, sk)
    assert_raises(TypeError, bio.seek, 0, 0, 0)
    assert_raises(TypeError, sk, 0, 0, 0)
    assert_raises(TypeError, bio.tell, 1)
    assert_raises(TypeError, tl, 1)
    assert_raises(TypeError, bio.seek, pos=0)
    assert_raises(TypeError, sk, pos=0)
    assert_raises(TypeError, bio.seek, 0, whence=0)
    assert_raises(TypeError, sk, 0, whence=0)
    assert_raises(TypeError, bio.tell, x=1)
    assert_raises(TypeError, tl, x=1)

    # Closed BytesIO
    bio.close()
    assert_raises(TypeError, bio.seek)
    assert_raises(TypeError, sk)
    assert_raises(TypeError, bio.seek, "x")
    assert_raises(TypeError, sk, "x")
    assert_raises(TypeError, bio.seek, pos=0)
    assert_raises(TypeError, sk, pos=0)
    for fn in (
        lambda: bio.seek(0),
        lambda: sk(0),
        lambda: bio.seek(0, 1),
        lambda: sk(0, 1),
        lambda: bio.seek(-1),
        lambda: sk(-1),
        lambda: bio.tell(),
        lambda: tl(),
    ):
        exc = assert_raises(ValueError, fn)
        assert str(exc) == "I/O operation on closed file."


def test_stringio_seek_tell_and_unicode():
    # ASCII + multibyte Unicode (codepoint cursor, not UTF-8 byte length)
    sio = io.StringIO("a\u00e9\U0001f600z\nline2")
    sk = sio.seek
    tl = sio.tell

    # Warm loops
    for i in range(10):
        assert sk(i) == i
        assert tl() == i
        assert sio.seek(9 - i) == 9 - i
        assert sio.tell() == 9 - i

    assert sk(0) == 0
    assert sio.read(3) == "a\u00e9\U0001f600"
    assert tl() == 3
    assert sk(0, io.SEEK_CUR) == 3
    assert sio.seek(0, io.SEEK_CUR) == 3
    assert sk(0, io.SEEK_END) == 10
    assert tl() == 10
    assert sio.seek(0, io.SEEK_END) == 10

    # Seek past EOF + write NUL padding
    assert sk(13) == 13
    assert tl() == 13
    assert sio.read() == ""
    assert tl() == 13
    assert sio.write("!") == 1
    assert tl() == 14
    assert sio.getvalue() == "a\u00e9\U0001f600z\nline2\x00\x00\x00!"

    # Newline modes (newline="", "\n", "\r\n", None)
    for nl, text, expected_len in (
        ("", "a\r\nb\nc", 6),
        ("\n", "a\nb\nc", 5),
        ("\r\n", "a\nb", 4),
        (None, "a\r\nb\rc", 5),
    ):
        s = io.StringIO(text, newline=nl)
        s_sk = s.seek
        s_tl = s.tell
        assert s_tl() == 0
        assert s_sk(0, io.SEEK_END) == expected_len
        assert s_tl() == expected_len
        assert s_sk(2) == 2
        assert s_sk(0, io.SEEK_CUR) == 2
        assert s_tl() == 2


def test_stringio_errors_and_edge_types():
    sio = io.StringIO("abcdef")
    sk = sio.seek
    tl = sio.tell

    # Negative SEEK_SET
    for fn in (sio.seek, sk):
        exc = assert_raises(ValueError, fn, -1)
        assert str(exc) == "Negative seek position -1"
        exc2 = assert_raises(ValueError, fn, -7, 0)
        assert str(exc2) == "Negative seek position -7"

    # Nonzero SEEK_CUR / SEEK_END raise OSError
    for wh in (io.SEEK_CUR, io.SEEK_END):
        for off in (1, -1, 5):
            exc = assert_raises(OSError, sio.seek, off, wh)
            assert str(exc) == "Can't do nonzero cur-relative seeks"
            exc2 = assert_raises(OSError, sk, off, wh)
            assert str(exc2) == "Can't do nonzero cur-relative seeks"

    # Invalid whence
    for bad_w in (-1, 3, 42):
        exc = assert_raises(ValueError, sio.seek, 0, bad_w)
        assert str(exc) == f"Invalid whence ({bad_w}, should be 0, 1 or 2)"
        exc2 = assert_raises(ValueError, sk, 0, bad_w)
        assert str(exc2) == f"Invalid whence ({bad_w}, should be 0, 1 or 2)"

    # Boxed i64 round-trip
    big_i64 = 1 << 50
    assert sk(big_i64) == big_i64
    assert tl() == big_i64
    assert sio.tell() == big_i64
    assert sk(0, io.SEEK_CUR) == big_i64

    # bool arguments
    assert sk(True) == 1
    assert tl() == 1
    assert sk(False, True) == 1
    assert sio.seek(False, 2) == 6

    # BigInt overflow
    for huge in (1 << 100, -(1 << 100)):
        assert_raises(OverflowError, sio.seek, huge)
        assert_raises(OverflowError, sk, huge)
    assert_raises(OverflowError, sio.seek, 0, 1 << 40)
    assert_raises(OverflowError, sk, 0, 1 << 40)

    # Non-int, wrong arity, keyword args
    for bad in ("3", 1.5, None, [0]):
        assert_raises(TypeError, sio.seek, bad)
        assert_raises(TypeError, sk, bad)
        assert_raises(TypeError, sio.seek, 0, bad)
        assert_raises(TypeError, sk, 0, bad)

    assert_raises(TypeError, sio.seek)
    assert_raises(TypeError, sk)
    assert_raises(TypeError, sio.seek, 0, 0, 0)
    assert_raises(TypeError, sk, 0, 0, 0)
    assert_raises(TypeError, sio.tell, 1)
    assert_raises(TypeError, tl, 1)
    assert_raises(TypeError, sio.seek, pos=0)
    assert_raises(TypeError, sk, pos=0)
    assert_raises(TypeError, sio.seek, 0, whence=0)
    assert_raises(TypeError, sk, 0, whence=0)
    assert_raises(TypeError, sio.tell, x=1)
    assert_raises(TypeError, tl, x=1)

    # Closed StringIO (no trailing dot in ValueError!)
    sio.close()
    assert_raises(TypeError, sio.seek)
    assert_raises(TypeError, sk)
    assert_raises(TypeError, sio.seek, "x")
    assert_raises(TypeError, sk, "x")
    assert_raises(TypeError, sio.seek, pos=0)
    assert_raises(TypeError, sk, pos=0)
    for fn in (
        lambda: sio.seek(0),
        lambda: sk(0),
        lambda: sio.seek(0, 1),
        lambda: sk(0, 1),
        lambda: sio.seek(-1),
        lambda: sk(-1),
        lambda: sio.tell(),
        lambda: tl(),
    ):
        exc = assert_raises(ValueError, fn)
        assert str(exc) == "I/O operation on closed file"


def test_subclasses_and_monkey_patch():
    class SubBIOInherit(io.BytesIO):
        pass

    class SubBIOOverride(io.BytesIO):
        def __init__(self, data):
            super().__init__(data)
            self.log = []

        def seek(self, pos, whence=0):
            res = super().seek(pos, whence)
            self.log.append(("seek", pos, whence, res))
            return res

        def tell(self):
            res = super().tell()
            self.log.append(("tell", res))
            return res

    bi = SubBIOInherit(b"abcdef")
    bisk = bi.seek
    bitl = bi.tell
    for _ in range(5):
        assert bisk(3) == 3
        assert bitl() == 3
        assert bi.seek(-1, 1) == 2
        assert bi.tell() == 2

    bo = SubBIOOverride(b"abcdef")
    bosk = bo.seek
    botl = bo.tell
    assert bo.seek(4) == 4
    assert bosk(-2, 1) == 2
    assert bo.tell() == 2
    assert botl() == 2
    assert bo.log == [
        ("seek", 4, 0, 4),
        ("seek", -2, 1, 2),
        ("tell", 2),
        ("tell", 2),
    ]

    # Mid-loop monkey-patch on BytesIO subclass invalidates method cache
    class SubBIOPatch(io.BytesIO):
        pass

    bp = SubBIOPatch(b"012345")
    out = []
    for i in range(6):
        out.append((bp.seek(i), bp.tell()))
        if i == 2:
            SubBIOPatch.seek = lambda self, pos, w=0: io.BytesIO.seek(self, pos, w) + 100
            SubBIOPatch.tell = lambda self: io.BytesIO.tell(self) + 200
    assert out == [(0, 0), (1, 1), (2, 2), (103, 203), (104, 204), (105, 205)]
    del SubBIOPatch.seek
    del SubBIOPatch.tell

    # Same for StringIO
    class SubSIOInherit(io.StringIO):
        pass

    class SubSIOOverride(io.StringIO):
        def __init__(self, text):
            super().__init__(text)
            self.log = []

        def seek(self, pos, whence=0):
            res = super().seek(pos, whence)
            self.log.append(("seek", pos, whence, res))
            return res

        def tell(self):
            res = super().tell()
            self.log.append(("tell", res))
            return res

    si = SubSIOInherit("abcdef")
    sisk = si.seek
    sitl = si.tell
    for _ in range(5):
        assert sisk(3) == 3
        assert sitl() == 3
        assert si.seek(0, 2) == 6
        assert si.tell() == 6

    so = SubSIOOverride("abcdef")
    sosk = so.seek
    sotl = so.tell
    assert so.seek(2) == 2
    assert sosk(0, 2) == 6
    assert so.tell() == 6
    assert sotl() == 6
    assert so.log == [
        ("seek", 2, 0, 2),
        ("seek", 0, 2, 6),
        ("tell", 6),
        ("tell", 6),
    ]

    class SubSIOPatch(io.StringIO):
        pass

    sp = SubSIOPatch("012345")
    sout = []
    for i in range(6):
        sout.append((sp.seek(i), sp.tell()))
        if i == 2:
            SubSIOPatch.seek = lambda self, pos, w=0: io.StringIO.seek(self, pos, w) + 100
            SubSIOPatch.tell = lambda self: io.StringIO.tell(self) + 200
    assert sout == [(0, 0), (1, 1), (2, 2), (103, 203), (104, 204), (105, 205)]
    del SubSIOPatch.seek
    del SubSIOPatch.tell


def test_profile_and_trace_hooks():
    bio = io.BytesIO(b"0123456789")
    sio = io.StringIO("0123456789")
    bsk = bio.seek
    btl = bio.tell
    ssk = sio.seek
    stl = sio.tell

    def run_all():
        a = bsk(3)
        b = btl()
        c = bio.seek(1, io.SEEK_CUR)
        d = bio.tell()
        e = ssk(4)
        f = stl()
        g = sio.seek(0, io.SEEK_END)
        h = sio.tell()
        return (a, b, c, d, e, f, g, h)

    # Warm sites before arming hooks
    for _ in range(5):
        assert run_all() == (3, 3, 4, 4, 4, 4, 10, 10)

    prof_events = []

    def profiler(frame, event, arg):
        if event in ("call", "return"):
            prof_events.append((event, frame.f_code.co_name))

    sys.setprofile(profiler)
    try:
        res_prof = run_all()
    finally:
        sys.setprofile(None)

    assert res_prof == (3, 3, 4, 4, 4, 4, 10, 10)
    assert ("call", "run_all") in prof_events
    assert ("return", "run_all") in prof_events

    trace_events = []

    def tracer(frame, event, arg):
        if event in ("call", "return"):
            trace_events.append((event, frame.f_code.co_name))
        return tracer

    sys.settrace(tracer)
    try:
        res_trace = run_all()
    finally:
        sys.settrace(None)

    assert res_trace == (3, 3, 4, 4, 4, 4, 10, 10)
    assert ("call", "run_all") in trace_events
    assert ("return", "run_all") in trace_events


test_bytesio_seek_tell_basic_and_backings()
test_bytesio_errors_and_edge_types()
test_stringio_seek_tell_and_unicode()
test_stringio_errors_and_edge_types()
test_subclasses_and_monkey_patch()
test_profile_and_trace_hooks()
print("ALL_V20_G2_IO_SEEK_TELL_FAST_PARITY_OK")
