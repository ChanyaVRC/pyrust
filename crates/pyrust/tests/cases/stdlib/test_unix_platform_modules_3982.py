"""CPython 3.12.3 differential parity tests for issue #3982 (U53):
native Unix platform modules (`_posixsubprocess`, `_posixshmem`,
`asyncio.unix_events`, `dbm.gnu`/`_gdbm`, and `dbm.ndbm`/`_dbm`).

Runs byte-identically against CPython 3.12.3 on both Windows and POSIX.
"""

import asyncio
import dbm
import os
import sys
import tempfile
import warnings

WIN = sys.platform == "win32"

if WIN:
    # On Windows, Unix-only C extension modules raise ModuleNotFoundError.
    for mod_name in (
        "_posixsubprocess",
        "_posixshmem",
        "_gdbm",
        "dbm.gnu",
        "_dbm",
        "dbm.ndbm",
    ):
        try:
            __import__(mod_name)
            print("win_unexpected:", mod_name)
        except ModuleNotFoundError as exc:
            print("win_missing:", mod_name, type(exc).__name__, mod_name in sys.modules)

    # On Windows, asyncio.unix_events raises ImportError with CPython's exact message
    # and is never cached in sys.modules.
    for attempt in (1, 2):
        try:
            __import__("asyncio.unix_events")
            print("win_unix_events_unexpected:", attempt)
        except ImportError as exc:
            print(
                "win_unix_events_err:",
                attempt,
                type(exc).__name__,
                str(exc),
                "asyncio.unix_events" in sys.modules,
            )
else:
    import _posixshmem
    import _posixsubprocess
    import asyncio.unix_events as ue

    # ── 1. _posixsubprocess ──────────────────────────────────────────────────
    assert callable(_posixsubprocess.fork_exec)

    # Validation errors on bad pass_fds
    err_r, err_w = os.pipe()
    try:
        try:
            _posixsubprocess.fork_exec(
                [sys.executable],
                [sys.executable],
                True,
                [err_w],  # list instead of tuple -> TypeError
                None,
                None,
                -1,
                -1,
                -1,
                -1,
                -1,
                -1,
                err_r,
                err_w,
                True,
                False,
                -1,
                None,
                None,
                None,
                -1,
                None,
                False,
            )
            assert False, "expected TypeError"
        except TypeError:
            print("posixsubprocess_bad_pass_fds_type: TypeError")

        try:
            _posixsubprocess.fork_exec(
                [sys.executable],
                [sys.executable],
                True,
                (10, 5),  # unsorted -> ValueError
                None,
                None,
                -1,
                -1,
                -1,
                -1,
                -1,
                -1,
                err_r,
                err_w,
                True,
                False,
                -1,
                None,
                None,
                None,
                -1,
                None,
                False,
            )
            assert False, "expected ValueError"
        except ValueError:
            print("posixsubprocess_unsorted_pass_fds: ValueError")
    finally:
        os.close(err_r)
        os.close(err_w)

    # Spawn a real child via _posixsubprocess.fork_exec capturing stdout + env + cwd
    with tempfile.TemporaryDirectory() as tmpdir:
        c2p_r, c2p_w = os.pipe()
        err_r, err_w = os.pipe()
        try:
            code = (
                "import os, sys; "
                "sys.stdout.write(os.environ.get('PYRUST_U53', '') + ':' + os.path.basename(os.getcwd()))"
            )
            env_list = [b"PYRUST_U53=fork_ok"]
            pid = _posixsubprocess.fork_exec(
                [sys.executable, "-c", code],
                (os.fsencode(sys.executable),),
                True,
                (err_w,),
                tmpdir,
                env_list,
                -1,
                -1,
                c2p_r,
                c2p_w,
                -1,
                -1,
                err_r,
                err_w,
                True,
                False,
                -1,
                None,
                None,
                None,
                -1,
                None,
                False,
            )
            os.close(c2p_w)
            c2p_w = -1
            os.close(err_w)
            err_w = -1
            err_data = os.read(err_r, 4096)
            out_data = os.read(c2p_r, 4096)
            _, status = os.waitpid(pid, 0)
            rc = os.waitstatus_to_exitcode(status)
            assert err_data == b"", err_data
            assert rc == 0, rc
            assert out_data == f"fork_ok:{os.path.basename(tmpdir)}".encode(), out_data
            print("posixsubprocess_fork_exec_ok")
        finally:
            for fd in (c2p_r, c2p_w, err_r, err_w):
                if fd >= 0:
                    os.close(fd)

        # Failed exec reports OSError errno over errpipe
        err_r, err_w = os.pipe()
        try:
            missing_exe = os.path.join(tmpdir, "definitely_missing_binary_3982")
            pid = _posixsubprocess.fork_exec(
                [missing_exe],
                (os.fsencode(missing_exe),),
                True,
                (err_w,),
                None,
                None,
                -1,
                -1,
                -1,
                -1,
                -1,
                -1,
                err_r,
                err_w,
                True,
                False,
                -1,
                None,
                None,
                None,
                -1,
                None,
                False,
            )
            os.close(err_w)
            err_w = -1
            err_data = os.read(err_r, 4096)
            os.waitpid(pid, 0)
            assert err_data.startswith(b"OSError:"), err_data
            print("posixsubprocess_exec_errpipe_ok")
        finally:
            for fd in (err_r, err_w):
                if fd >= 0:
                    os.close(fd)

    # ── 2. _posixshmem ───────────────────────────────────────────────────────
    shm_name = f"/pyrust_u53_{os.getpid()}"
    try:
        _posixshmem.shm_unlink(shm_name)
    except FileNotFoundError:
        pass

    fd = _posixshmem.shm_open(shm_name, os.O_CREAT | os.O_EXCL | os.O_RDWR, mode=0o600)
    try:
        assert isinstance(fd, int) and fd >= 0
        os.ftruncate(fd, 16)
        os.write(fd, b"hello_shm_3982!!")
        os.lseek(fd, 0, os.SEEK_SET)
        assert os.read(fd, 16) == b"hello_shm_3982!!"

        # Duplicate O_CREAT | O_EXCL raises FileExistsError
        try:
            _posixshmem.shm_open(shm_name, os.O_CREAT | os.O_EXCL | os.O_RDWR, 0o600)
            assert False, "expected FileExistsError"
        except FileExistsError:
            print("posixshmem_exists_err: FileExistsError")
    finally:
        os.close(fd)
        _posixshmem.shm_unlink(shm_name)

    # Unlinking again raises FileNotFoundError
    try:
        _posixshmem.shm_unlink(shm_name)
        assert False, "expected FileNotFoundError"
    except FileNotFoundError:
        print("posixshmem_unlink_missing: FileNotFoundError")

    # ── 3. asyncio.unix_events ───────────────────────────────────────────────
    print("ue_all:", ue.__all__)
    for sym in ue.__all__:
        print(
            "asyncio_unix_reexport:",
            sym,
            getattr(asyncio, sym) is getattr(ue, sym),
            sym in asyncio.__all__,
        )

    assert asyncio.SelectorEventLoop is ue.SelectorEventLoop is ue._UnixSelectorEventLoop
    assert asyncio.DefaultEventLoopPolicy is ue.DefaultEventLoopPolicy is ue._UnixDefaultEventLoopPolicy
    print("unix_selector_mro:", [c.__name__ for c in ue.SelectorEventLoop.__mro__])
    print("unix_policy_mro:", [c.__name__ for c in ue.DefaultEventLoopPolicy.__mro__])
    assert ue._UnixDefaultEventLoopPolicy._loop_factory is ue._UnixSelectorEventLoop
    assert hasattr(ue, "_UnixReadPipeTransport")
    assert hasattr(ue, "_UnixWritePipeTransport")
    assert hasattr(ue, "_UnixSubprocessTransport")
    assert isinstance(ue.can_use_pidfd(), bool)
    assert ue.waitstatus_to_exitcode(0) == 0
    assert ue._sighandler_noop(0, None) is None

    # AbstractChildWatcher methods raise NotImplementedError
    abs_w = ue.AbstractChildWatcher()
    for call_fn in (
        lambda: abs_w.add_child_handler(1, lambda *a: None),
        lambda: abs_w.remove_child_handler(1),
        lambda: abs_w.attach_loop(None),
        lambda: abs_w.close(),
        lambda: abs_w.is_active(),
        lambda: abs_w.__enter__(),
        lambda: abs_w.__exit__(None, None, None),
    ):
        try:
            call_fn()
            assert False, "expected NotImplementedError"
        except NotImplementedError:
            pass
    print("abstract_child_watcher_ok")

    # Concrete child watchers + policy get/set_child_watcher
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", DeprecationWarning)
        for cls in (
            ue.SafeChildWatcher,
            ue.FastChildWatcher,
            ue.PidfdChildWatcher,
            ue.MultiLoopChildWatcher,
            ue.ThreadedChildWatcher,
        ):
            w = cls()
            assert isinstance(w, ue.AbstractChildWatcher)
            with w as entered:
                assert entered is w
            w.close()

        policy = ue.DefaultEventLoopPolicy()
        default_watcher = policy.get_child_watcher()
        assert isinstance(default_watcher, ue.AbstractChildWatcher)
        custom_watcher = ue.ThreadedChildWatcher()
        policy.set_child_watcher(custom_watcher)
        assert policy.get_child_watcher() is custom_watcher
        policy.set_child_watcher(None)
    print("child_watchers_ok")

    # Unix read/write pipe transport identity
    async def pipe_check():
        r_fd, w_fd = os.pipe()
        r_file = os.fdopen(r_fd, "rb", 0)
        w_file = os.fdopen(w_fd, "wb", 0)
        loop = asyncio.get_running_loop()
        assert isinstance(loop, ue._UnixSelectorEventLoop)
        received = []
        done = loop.create_future()

        class ReadProto(asyncio.Protocol):
            def data_received(self, data):
                received.append(data)

            def eof_received(self):
                if not done.done():
                    done.set_result(b"".join(received))
                return False

        r_tr, _ = await loop.connect_read_pipe(ReadProto, r_file)
        w_tr, _ = await loop.connect_write_pipe(asyncio.Protocol, w_file)
        assert isinstance(r_tr, ue._UnixReadPipeTransport)
        assert isinstance(w_tr, ue._UnixWritePipeTransport)
        w_tr.write(b"unix_pipe_3982")
        w_tr.close()
        result = await done
        r_tr.close()
        assert result == b"unix_pipe_3982", result

    asyncio.run(pipe_check())
    print("unix_pipe_transports_ok")

    # ── 4. Optional dbm.gnu/_gdbm & dbm.ndbm/_dbm (guarded for CPython builds
    #       that may lack libgdbm/libndbm; unconditionally exercised on PyRust
    #       in crates/pyrust/tests/unix_platform_modules_3982.rs) ──────────────
    with tempfile.TemporaryDirectory() as tmpdir:
        try:
            import _gdbm
            import dbm.gnu

            assert dbm.gnu.error is _gdbm.error
            assert dbm.gnu.open is _gdbm.open
            assert dbm.gnu.open_flags == _gdbm.open_flags
            assert issubclass(_gdbm.error, OSError)

            gpath = os.path.join(tmpdir, "test.gdbm")
            with dbm.gnu.open(gpath, "n") as g:
                g["alpha"] = "one"
                g[b"beta"] = b"two\x00"
                assert g["alpha"] == b"one"
                assert g[b"beta"] == b"two\x00"
                assert "alpha" in g and b"beta" in g and "missing" not in g
                assert len(g) == 2
                assert g.get("alpha") == b"one"
                assert g.get("missing", b"def") == b"def"
                assert g.setdefault("gamma", b"three") == b"three"
                assert g["gamma"] == b"three"
                fk = g.firstkey()
                walked = []
                while fk is not None:
                    walked.append(fk)
                    fk = g.nextkey(fk)
                assert sorted(walked) == [b"alpha", b"beta", b"gamma"]
                assert sorted(g.keys()) == [b"alpha", b"beta", b"gamma"]
                del g["beta"]
                assert len(g) == 2
                g.reorganize()
                g.sync()

            assert dbm.whichdb(gpath) == "dbm.gnu"
            with dbm.open(gpath, "r") as g2:
                assert g2["alpha"] == b"one"
                assert g2["gamma"] == b"three"
        except ModuleNotFoundError:
            pass

        try:
            import _dbm
            import dbm.ndbm

            assert dbm.ndbm.error is _dbm.error
            assert dbm.ndbm.open is _dbm.open
            assert dbm.ndbm.library == _dbm.library
            assert isinstance(_dbm.library, str) and len(_dbm.library) > 0
            assert issubclass(_dbm.error, OSError)

            npath = os.path.join(tmpdir, "test_ndbm")
            with dbm.ndbm.open(npath, "n") as n:
                n["k1"] = "v1"
                n[b"k2"] = b"v2\xff"
                assert n["k1"] == b"v1"
                assert n["k2"] == b"v2\xff"
                assert "k1" in n and "nope" not in n
                assert len(n) == 2
                assert n.get("k1") == b"v1"
                assert n.get("nope") is None
                assert n.setdefault("k3", b"v3") == b"v3"
                assert sorted(n.keys()) == [b"k1", b"k2", b"k3"]
                del n["k2"]
                assert len(n) == 2

            assert dbm.whichdb(npath) == "dbm.ndbm"
            with dbm.open(npath, "r") as n2:
                assert n2["k1"] == b"v1"
                assert n2["k3"] == b"v3"
        except ModuleNotFoundError:
            pass
    print("dbm_optional_ok")

print("unix_platform_modules_3982_ok")
