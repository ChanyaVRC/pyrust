"""Regression and CPython 3.12.3 parity tests for issue #4043:
os.dup, os.dup2, os.read, os.write, os.fstat, os.isatty, os.fdopen,
and inheritable flags on redirected standard file descriptors 0, 1, 2
(both piped and redirected to files).
"""

import errno
import os
import stat
import subprocess
import sys
import tempfile


def assert_ebadf(fn, *, require_no_winerror=True):
    try:
        fn()
    except OSError as exc:
        assert exc.errno == errno.EBADF, f"expected EBADF, got {exc!r}"
        if require_no_winerror:
            assert getattr(exc, "winerror", None) is None, (
                f"expected winerror=None, got {exc!r}"
            )
        return
    raise AssertionError("expected OSError(EBADF), but call succeeded")


# ── 1. os.dup on standard fds 0, 1, 2 (piped under parity_compare) ──────────
d0 = os.dup(0)
d1 = os.dup(1)
d2 = os.dup(2)
try:
    assert d0 > 2 and d1 > 2 and d2 > 2
    assert len({d0, d1, d2}) == 3
    assert os.get_inheritable(d0) is False
    assert os.get_inheritable(d1) is False
    assert os.get_inheritable(d2) is False
    sys.stdout.flush()
    assert os.write(d1, b"dup1_write\n") == 11
finally:
    os.close(d0)
    os.close(d1)
    os.close(d2)

for closed_fd in (d0, d1, d2):
    assert_ebadf(lambda f=closed_fd: os.write(f, b"x"))
    assert_ebadf(lambda f=closed_fd: os.dup(f))
    assert_ebadf(lambda f=closed_fd: os.fstat(f), require_no_winerror=False)
    assert os.isatty(closed_fd) is False

print("1_dup_std_ok", flush=True)


# ── 2. os.dup2(1, 9) and inheritable flag ────────────────────────────────────
assert os.dup2(1, 9) == 9
try:
    assert os.get_inheritable(9) is True
    sys.stdout.flush()
    assert os.write(9, b"dup2_fd9_write\n") == 15
finally:
    os.close(9)
assert_ebadf(lambda: os.write(9, b"x"))

assert os.dup2(1, 10, False) == 10
try:
    assert os.get_inheritable(10) is False
finally:
    os.close(10)

# dup2(fd, fd, inheritable) parity (PEP 446: True preserves; False uses dup3 on Linux -> EINVAL)
orig_inh1 = os.get_inheritable(1)
try:
    os.set_inheritable(1, False)
    assert os.dup2(1, 1, True) == 1
    assert os.get_inheritable(1) is False
    os.set_inheritable(1, True)
    if sys.platform.startswith("linux"):
        try:
            os.dup2(1, 1, False)
            raise AssertionError("expected EINVAL on Linux dup2(1, 1, False)")
        except OSError as exc:
            assert exc.errno == errno.EINVAL, exc
    else:
        assert os.dup2(1, 1, False) == 1
        assert os.get_inheritable(1) is False
finally:
    os.set_inheritable(1, orig_inh1)

# dup2 with invalid source must NOT close a valid destination fd
d_keep = os.dup(1)
try:
    assert_ebadf(lambda: os.dup2(99999, d_keep))
    sys.stdout.flush()
    assert os.write(d_keep, b"dup2_preserved\n") == 15
finally:
    os.close(d_keep)

print("2_dup2_ok", flush=True)


# ── 3. os.write on fd 1 and fd 2 ─────────────────────────────────────────────
sys.stdout.flush()
sys.stderr.flush()
assert os.write(1, b"") == 0
assert os.write(1, b"hello\n") == 6
assert os.write(2, b"") == 0
print("3_write_ok", flush=True)


# ── 4. Save / redirect / restore round-trip on fd 1, fd 2, and fd 0 ─────────
with tempfile.TemporaryFile() as tf:
    saved = os.dup(1)
    try:
        sys.stdout.flush()
        assert os.dup2(tf.fileno(), 1) == 1
        assert os.write(1, b"redirected_raw\n") == 15
        print("redirected_print", flush=True)
    finally:
        assert os.dup2(saved, 1) == 1
        os.close(saved)
    tf.seek(0)
    captured_out = tf.read()
print("4_stdout_roundtrip:", captured_out == b"redirected_raw\nredirected_print" + os.linesep.encode(), flush=True)

with tempfile.TemporaryFile() as tf:
    saved = os.dup(2)
    try:
        sys.stderr.flush()
        assert os.dup2(tf.fileno(), 2) == 2
        assert os.write(2, b"err_raw\n") == 8
        print("err_print", file=sys.stderr, flush=True)
    finally:
        assert os.dup2(saved, 2) == 2
        os.close(saved)
    tf.seek(0)
    captured_err = tf.read()
print("4_stderr_roundtrip:", captured_err == b"err_raw\nerr_print" + os.linesep.encode(), flush=True)

with tempfile.TemporaryFile() as tf:
    tf.write(b"stdin_redirected_payload")
    tf.flush()
    tf.seek(0)
    saved = os.dup(0)
    try:
        assert os.dup2(tf.fileno(), 0) == 0
        chunk1 = os.read(0, 6)
        chunk2 = os.read(0, 64)
        eof_chunk = os.read(0, 16)
    finally:
        assert os.dup2(saved, 0) == 0
        os.close(saved)
print("4_stdin_roundtrip:", chunk1, chunk2, eof_chunk, flush=True)


# ── 5. os.fdopen on dup(1) and directly on fd 1 ──────────────────────────────
sys.stdout.flush()
dup_for_fdopen = os.dup(1)
with os.fdopen(dup_for_fdopen, "wb", closefd=True) as fobj:
    fobj.write(b"from_fdopen_dup\n")
    fobj.flush()
assert_ebadf(lambda: os.write(dup_for_fdopen, b"x"))

with os.fdopen(1, "wb", closefd=False) as fobj:
    fobj.write(b"from_fdopen_direct\n")
    fobj.flush()
print("5_fdopen_ok", flush=True)


# ── 6. os.fstat, os.isatty, get_inheritable, set_inheritable on 0, 1, 2 ──────
for fd in (0, 1, 2):
    st = os.fstat(fd)
    assert stat.S_ISFIFO(st.st_mode) or stat.S_ISREG(st.st_mode) or stat.S_ISCHR(st.st_mode)
    assert isinstance(os.isatty(fd), bool)
    orig = os.get_inheritable(fd)
    try:
        os.set_inheritable(fd, not orig)
        assert os.get_inheritable(fd) is (not orig)
    finally:
        os.set_inheritable(fd, orig)
        assert os.get_inheritable(fd) is orig
print("6_meta_std_ok", flush=True)


# ── 7. Closing fd 1 raises EBADF until restored via dup2 ─────────────────────
saved_out = os.dup(1)
try:
    sys.stdout.flush()
    os.close(1)
    assert_ebadf(lambda: os.write(1, b"x"))
    assert_ebadf(lambda: os.dup(1))
    assert_ebadf(lambda: os.close(1))
    assert_ebadf(lambda: os.get_inheritable(1))
    assert_ebadf(lambda: os.set_inheritable(1, True))
    assert_ebadf(lambda: os.fstat(1), require_no_winerror=False)
    assert os.isatty(1) is False
finally:
    assert os.dup2(saved_out, 1) == 1
    os.close(saved_out)
print("7_close_restore_ok", flush=True)


# ── 8. EBADF on invalid negative / unallocated descriptors ───────────────────
for bad in (-1, 99999):
    assert_ebadf(lambda b=bad: os.dup(b))
    assert_ebadf(lambda b=bad: os.dup2(b, 9))
    assert_ebadf(lambda b=bad: os.dup2(b, b))
    assert_ebadf(lambda b=bad: os.write(b, b"x"))
    assert_ebadf(lambda b=bad: os.read(b, 1))
    assert_ebadf(lambda b=bad: os.close(b))
    assert_ebadf(lambda b=bad: os.get_inheritable(b))
    assert_ebadf(lambda b=bad: os.set_inheritable(b, True))
    assert_ebadf(lambda b=bad: os.fstat(b), require_no_winerror=False)
    assert os.isatty(bad) is False
assert_ebadf(lambda: os.dup2(1, -1))
print("8_ebadf_ok", flush=True)


# ── 9. Subprocess tests: piped AND redirected to files ───────────────────────
CHILD_PIPED = """
import os, stat
d0, d1, d2 = os.dup(0), os.dup(1), os.dup(2)
assert d0 > 2 and d1 > 2 and d2 > 2
assert os.write(d1, b"P1:") == 3
os.close(d0); os.close(d1); os.close(d2)
assert os.dup2(1, 9) == 9
assert os.write(9, b"P2:") == 3
os.close(9)
assert os.write(1, b"") == 0
assert os.write(2, b"E1") == 2
assert stat.S_ISFIFO(os.fstat(0).st_mode)
assert stat.S_ISFIFO(os.fstat(1).st_mode)
assert stat.S_ISFIFO(os.fstat(2).st_mode)
assert not os.isatty(0) and not os.isatty(1) and not os.isatty(2)
got = os.read(0, 64)
assert os.write(1, got) == len(got)
"""

proc_pipe = subprocess.run(
    [sys.executable, "-c", CHILD_PIPED],
    input=b"piped-in",
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
    check=True,
)
print("9_subproc_piped:", proc_pipe.stdout, proc_pipe.stderr, flush=True)

CHILD_FILE = """
import os, stat
d1 = os.dup(1)
assert d1 > 2
assert os.write(d1, b"F1:") == 3
os.close(d1)
assert os.dup2(1, 9) == 9
assert os.write(9, b"F2:") == 3
os.close(9)
assert os.write(1, b"") == 0
assert os.write(2, b"FE") == 2
assert stat.S_ISREG(os.fstat(0).st_mode)
assert stat.S_ISREG(os.fstat(1).st_mode)
assert stat.S_ISREG(os.fstat(2).st_mode)
assert os.lseek(1, 0, os.SEEK_CUR) == 6
os.fsync(1)
got = os.read(0, 64)
assert os.write(1, got) == len(got)
"""

with tempfile.TemporaryDirectory() as td:
    in_p = os.path.join(td, "in.bin")
    out_p = os.path.join(td, "out.bin")
    err_p = os.path.join(td, "err.bin")
    with open(in_p, "wb") as f:
        f.write(b"file-in")
    with open(in_p, "rb") as fin, open(out_p, "wb") as fout, open(err_p, "wb") as ferr:
        subprocess.run(
            [sys.executable, "-c", CHILD_FILE],
            stdin=fin,
            stdout=fout,
            stderr=ferr,
            check=True,
        )
    with open(out_p, "rb") as fout, open(err_p, "rb") as ferr:
        print("9_subproc_file:", fout.read(), ferr.read(), flush=True)

print("ALL_4043_OK", flush=True)
