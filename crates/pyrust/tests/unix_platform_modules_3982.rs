//! Unconditional Rust integration tests for issue #3982 (U53) Unix platform
//! modules (`_posixsubprocess`, `_posixshmem`, `asyncio.unix_events`,
//! `_gdbm`/`dbm.gnu`, `_dbm`/`dbm.ndbm`).
//!
//! Unlike the differential parity fixture (which guards optional `_gdbm`/`_dbm`
//! in case the host CPython binary was built without `libgdbm`/`libndbm`),
//! these tests unconditionally exercise PyRust's pure-Rust implementations on
//! every Unix CI target (Linux x86_64/aarch64 and macOS x86_64/aarch64).

#![cfg(unix)]

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

fn run_pyrust(code: &str) -> String {
    let output = Command::new(pyrust_bin())
        .args(["-c", code])
        .output()
        .expect("run pyrust");
    assert!(
        output.status.success(),
        "pyrust -c failed (status {:?}):\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn gdbm_and_dbm_gnu_unconditional_roundtrip() {
    let out = run_pyrust(
        r#"
import _gdbm
import dbm
import dbm.gnu
import os
import tempfile

assert dbm.gnu.error is _gdbm.error
assert dbm.gnu.open is _gdbm.open
assert dbm.gnu.open_flags == _gdbm.open_flags == "rwcnfsu"
assert issubclass(_gdbm.error, OSError)

with tempfile.TemporaryDirectory() as td:
    p = os.path.join(td, "sample.gdbm")

    # Missing file with 'r' or 'w' raises _gdbm.error
    for flag in ("r", "w"):
        try:
            _gdbm.open(p, flag)
            assert False, f"expected error for {flag}"
        except _gdbm.error:
            pass

    # Invalid flags raise _gdbm.error
    for bad in ("", "x", "rz"):
        try:
            _gdbm.open(p, bad)
            assert False, f"expected error for {bad!r}"
        except _gdbm.error:
            pass

    # Create with 'c', CRUD, binary keys/values, firstkey/nextkey, reorganize, sync
    with dbm.gnu.open(p, "c") as g:
        g["a"] = "1"
        g[b"b\x00"] = b"2\xff"
        assert g["a"] == b"1"
        assert g[b"b\x00"] == b"2\xff"
        assert "a" in g and b"b\x00" in g and "z" not in g
        assert len(g) == 2
        assert g.get("a") == b"1"
        assert g.get("z") is None
        assert g.get("z", b"fallback") == b"fallback"
        assert g.setdefault("a", b"ignored") == b"1"
        assert g.setdefault("c", b"3") == b"3"
        assert g.setdefault("d") == b""
        assert g["d"] == b""
        assert g.keys() == [b"a", b"b\x00", b"c", b"d"]

        fk = g.firstkey()
        walked = []
        while fk is not None:
            walked.append(fk)
            fk = g.nextkey(fk)
        assert walked == [b"a", b"b\x00", b"c", b"d"]
        assert g.nextkey(b"nonexistent") is None

        del g["c"]
        assert len(g) == 3
        try:
            del g["c"]
            assert False
        except KeyError:
            pass
        g.reorganize()
        g.sync()

    # Closed handle raises _gdbm.error
    for op in (
        lambda: g["a"],
        lambda: len(g),
        lambda: "a" in g,
        lambda: g.keys(),
        lambda: g.firstkey(),
        lambda: g.sync(),
    ):
        try:
            op()
            assert False
        except _gdbm.error:
            pass
    g.close()  # idempotent

    # Read-only reopen via dbm.whichdb + dbm.open
    assert dbm.whichdb(p) == "dbm.gnu"
    with dbm.open(p, "r") as ro:
        assert ro["a"] == b"1"
        assert ro[b"b\x00"] == b"2\xff"
        try:
            ro["new"] = "nope"
            assert False
        except _gdbm.error:
            pass
        try:
            del ro["a"]
            assert False
        except _gdbm.error:
            pass

    # 'w' updates existing; 'n' truncates
    with dbm.gnu.open(p, "wf") as rw:
        rw["extra"] = "yes"
        rw.sync()
    with dbm.gnu.open(p, "r") as check:
        assert check["extra"] == b"yes"
    with dbm.gnu.open(p, "ns") as fresh:
        assert len(fresh) == 0

print("gdbm_ok")
"#,
    );
    assert_eq!(out.trim(), "gdbm_ok");
}

#[test]
fn ndbm_and_dbm_ndbm_unconditional_roundtrip() {
    let out = run_pyrust(
        r#"
import _dbm
import dbm
import dbm.ndbm
import os
import tempfile

assert dbm.ndbm.error is _dbm.error
assert dbm.ndbm.open is _dbm.open
assert dbm.ndbm.library == _dbm.library
assert isinstance(_dbm.library, str) and len(_dbm.library) > 0
assert issubclass(_dbm.error, OSError)

with tempfile.TemporaryDirectory() as td:
    p = os.path.join(td, "sample_ndbm")

    for flag in ("r", "w"):
        try:
            _dbm.open(p, flag)
            assert False
        except _dbm.error:
            pass

    for bad in ("", "x", "rw"):
        try:
            _dbm.open(p, bad)
            assert False
        except _dbm.error:
            pass

    with dbm.ndbm.open(p, "c") as d:
        d["x"] = "10"
        d[b"y\x01"] = b"20\x00"
        assert d["x"] == b"10"
        assert d[b"y\x01"] == b"20\x00"
        assert "x" in d and "missing" not in d
        assert len(d) == 2
        assert d.get("x") == b"10"
        assert d.get("missing", b"none") == b"none"
        assert d.setdefault("z", b"30") == b"30"
        assert d.setdefault("empty") == b""
        assert d.keys() == [b"x", b"y\x01", b"z", b"empty"]
        del d["z"]
        assert len(d) == 3

    # Closed handle raises _dbm.error
    for op in (lambda: d["x"], lambda: len(d), lambda: "x" in d, lambda: d.keys()):
        try:
            op()
            assert False
        except _dbm.error:
            pass
    d.close()

    assert dbm.whichdb(p) == "dbm.ndbm"
    with dbm.open(p, "r") as ro:
        assert ro["x"] == b"10"
        assert ro[b"y\x01"] == b"20\x00"
        try:
            ro["new"] = "nope"
            assert False
        except _dbm.error:
            pass

    with dbm.ndbm.open(p, "n") as fresh:
        assert len(fresh) == 0

print("ndbm_ok")
"#,
    );
    assert_eq!(out.trim(), "ndbm_ok");
}

#[test]
fn posixsubprocess_posixshmem_and_unix_events_unconditional() {
    let out = run_pyrust(
        r#"
import _posixshmem
import _posixsubprocess
import asyncio
import asyncio.unix_events as ue
import os
import sys
import warnings

# _posixshmem create + reopen + unlink
name = f"/pyrust_int_3982_{os.getpid()}"
try:
    _posixshmem.shm_unlink(name)
except FileNotFoundError:
    pass
fd = _posixshmem.shm_open(name, os.O_CREAT | os.O_EXCL | os.O_RDWR, 0o600)
try:
    os.ftruncate(fd, 8)
    os.write(fd, b"12345678")
    fd2 = _posixshmem.shm_open(name, os.O_RDONLY)
    try:
        assert os.read(fd2, 8) == b"12345678"
    finally:
        os.close(fd2)
finally:
    os.close(fd)
    _posixshmem.shm_unlink(name)

# _posixsubprocess with pass_fds
p_r, p_w = os.pipe()
err_r, err_w = os.pipe()
try:
    code = f"import os; os.write({p_w}, b'passed_fd_ok')"
    pid = _posixsubprocess.fork_exec(
        [sys.executable, "-c", code],
        (os.fsencode(sys.executable),),
        True,
        tuple(sorted((p_w, err_w))),
        None,
        None,
        -1, -1, -1, -1, -1, -1,
        err_r, err_w,
        True, False, -1, None, None, None, -1, None, False,
    )
    os.close(p_w); p_w = -1
    os.close(err_w); err_w = -1
    assert os.read(err_r, 1024) == b""
    assert os.read(p_r, 1024) == b"passed_fd_ok"
    _, st = os.waitpid(pid, 0)
    assert os.waitstatus_to_exitcode(st) == 0
finally:
    for f in (p_r, p_w, err_r, err_w):
        if f >= 0:
            os.close(f)

# asyncio.unix_events child watcher + global get/set_child_watcher
with warnings.catch_warnings():
    warnings.simplefilter("ignore", DeprecationWarning)
    w = asyncio.get_child_watcher()
    assert isinstance(w, ue.AbstractChildWatcher)
    tw = ue.ThreadedChildWatcher()
    asyncio.set_child_watcher(tw)
    assert asyncio.get_child_watcher() is tw
    asyncio.set_child_watcher(None)

print("unix_int_ok")
"#,
    );
    assert_eq!(out.trim(), "unix_int_ok");
}
