"""CPython 3.12.3 differential parity tests for issue #3898:
Windows asyncio policies/proactor classes, asyncio.windows_events,
asyncio.windows_utils, asyncio.proactor_events, _winapi, and _overlapped.

Runs byte-identically against CPython 3.12.3 on both Windows and POSIX.
"""

import asyncio
import asyncio.futures
import asyncio.proactor_events as pe
import asyncio.transports as tr
import os
import socket
import sys
import threading
import time

WIN = sys.platform == "win32"


# ---------------------------------------------------------------------------
# 1. Cross-platform `asyncio.proactor_events` & `_FlowControlMixin`
# ---------------------------------------------------------------------------
print("pe_all:", pe.__all__)
print("pe_doc_line1:", pe.__doc__.splitlines()[0])
print("pe_pkg:", pe.__package__)

print("mro_base_proactor:", [c.__name__ for c in pe.BaseProactorEventLoop.__mro__])
print("mro_base_pipe:", [c.__name__ for c in pe._ProactorBasePipeTransport.__mro__])
print("mro_read_pipe:", [c.__name__ for c in pe._ProactorReadPipeTransport.__mro__])
print("mro_base_write:", [c.__name__ for c in pe._ProactorBaseWritePipeTransport.__mro__])
print("mro_write_pipe:", [c.__name__ for c in pe._ProactorWritePipeTransport.__mro__])
print("mro_datagram:", [c.__name__ for c in pe._ProactorDatagramTransport.__mro__])
print("mro_duplex:", [c.__name__ for c in pe._ProactorDuplexPipeTransport.__mro__])
print("mro_socket:", [c.__name__ for c in pe._ProactorSocketTransport.__mro__])

print(
    "pe_docs_none:",
    pe.BaseProactorEventLoop.__doc__ is None,
    pe._ProactorWritePipeTransport.__doc__ is None,
    pe._ProactorDatagramTransport.__doc__ is None,
)
print("pe_dgram_max_size:", pe._ProactorDatagramTransport.max_size)
print("pe_base_write_tls:", pe._ProactorBaseWritePipeTransport._start_tls_compatible)

# `BaseProactorEventLoop` with a custom Python proactor (cross-platform!)
class _DummyProactor:
    def __init__(self):
        self.loop = None
        self.closed = False

    def set_loop(self, loop):
        self.loop = loop

    def select(self, timeout=None):
        return []

    def close(self):
        self.closed = True


dummy = _DummyProactor()
dummy_loop = pe.BaseProactorEventLoop(dummy)
print("dummy_attached:", dummy.loop is dummy_loop, dummy_loop._proactor is dummy, dummy_loop._selector is dummy)


# `_FlowControlMixin` water-limit validation
class _FakeFlow(tr._FlowControlMixin):
    def get_write_buffer_size(self):
        return 0


fc = _FakeFlow(loop=dummy_loop)
print("fc_default_limits:", fc.get_write_buffer_limits())
fc.set_write_buffer_limits(high=1024)
print("fc_high_only:", fc.get_write_buffer_limits())
fc.set_write_buffer_limits(low=100)
print("fc_low_only:", fc.get_write_buffer_limits())
fc.set_write_buffer_limits(high=500, low=100)
print("fc_both:", fc.get_write_buffer_limits())
try:
    fc.set_write_buffer_limits(high=10, low=20)
except ValueError as e:
    print("fc_bad_limits:", str(e))


async def _add(a, b):
    return a + b


print("dummy_run:", dummy_loop.run_until_complete(_add(19, 23)))

# `asyncio.futures._set_result_unless_cancelled`
f_ok = dummy_loop.create_future()
asyncio.futures._set_result_unless_cancelled(f_ok, "done")
f_cancel = dummy_loop.create_future()
f_cancel.cancel()
asyncio.futures._set_result_unless_cancelled(f_cancel, "ignored")
print("set_result_unless_cancelled:", f_ok.result(), f_cancel.cancelled())

dummy_loop.close()
print("dummy_closed:", dummy_loop.is_closed(), dummy.closed, dummy_loop._proactor is None)


# ---------------------------------------------------------------------------
# 2. Platform-specific surface & behavior
# ---------------------------------------------------------------------------
if not WIN:
    # Non-Windows: `asyncio.windows_events` and `asyncio.windows_utils` raise
    # `ImportError('win32 only')` every time (never cached in sys.modules).
    for mod_name in ("asyncio.windows_events", "asyncio.windows_utils"):
        for attempt in (1, 2):
            try:
                __import__(mod_name)
                print("posix_unexpected_import:", mod_name, attempt)
            except ImportError as e:
                print("posix_import_err:", mod_name, attempt, type(e).__name__, str(e), mod_name in sys.modules)

    for mod_name in ("_winapi", "_overlapped"):
        try:
            __import__(mod_name)
            print("posix_unexpected_native:", mod_name)
        except ModuleNotFoundError as e:
            print("posix_missing_native:", mod_name, type(e).__name__)

    for win_sym in (
        "WindowsSelectorEventLoopPolicy",
        "WindowsProactorEventLoopPolicy",
        "ProactorEventLoop",
        "IocpProactor",
    ):
        print("posix_no_sym:", win_sym, hasattr(asyncio, win_sym), win_sym in asyncio.__all__)

    print("posix_default_policy:", isinstance(asyncio.get_event_loop_policy(), asyncio.DefaultEventLoopPolicy))
else:
    import _overlapped
    import _winapi
    import asyncio.windows_events as we
    import asyncio.windows_utils as wu

    # --- Exports, __all__, MROs, docstrings ---
    print("we_all:", we.__all__)
    print("we_doc:", we.__doc__)
    print("wu_all:", wu.__all__)
    print("wu_doc:", wu.__doc__)
    print("wu_pipehandle_doc_line1:", wu.PipeHandle.__doc__.splitlines()[0])
    print("wu_popen_doc_line1:", wu.Popen.__doc__.splitlines()[0])
    print("winapi_ov_doc:", _winapi.Overlapped.__doc__)
    print("overlapped_ov_doc:", _overlapped.Overlapped.__doc__)
    print("we_wait_handle_doc_none:", we._WaitHandleFuture.__doc__ is None)

    for sym in we.__all__:
        print(
            "asyncio_reexport:",
            sym,
            getattr(asyncio, sym) is getattr(we, sym),
            sym in asyncio.__all__,
        )

    print("default_policy_is_proactor:", asyncio.DefaultEventLoopPolicy is asyncio.WindowsProactorEventLoopPolicy)
    print("selector_mro:", [c.__name__ for c in asyncio.SelectorEventLoop.__mro__])
    print("proactor_mro:", [c.__name__ for c in asyncio.ProactorEventLoop.__mro__])
    print("iocp_mro:", [c.__name__ for c in asyncio.IocpProactor.__mro__])
    print("win_sel_policy_mro:", [c.__name__ for c in asyncio.WindowsSelectorEventLoopPolicy.__mro__])
    print("win_pro_policy_mro:", [c.__name__ for c in asyncio.WindowsProactorEventLoopPolicy.__mro__])
    print(
        "policy_factories:",
        asyncio.WindowsSelectorEventLoopPolicy._loop_factory is asyncio.SelectorEventLoop,
        asyncio.WindowsProactorEventLoopPolicy._loop_factory is asyncio.ProactorEventLoop,
    )

    # --- Key constants parity ---
    print(
        "we_consts:",
        we.NULL,
        we.INFINITE,
        we.ERROR_CONNECTION_REFUSED,
        we.ERROR_CONNECTION_ABORTED,
        we.CONNECT_PIPE_INIT_DELAY,
        we.CONNECT_PIPE_MAX_DELAY,
    )
    print("wu_consts:", wu.BUFSIZE, wu.PIPE, wu.STDOUT)
    print(
        "winapi_consts:",
        _winapi.NULL,
        _winapi.INFINITE,
        _winapi.ERROR_IO_PENDING,
        _winapi.ERROR_BROKEN_PIPE,
        _winapi.ERROR_MORE_DATA,
        _winapi.ERROR_OPERATION_ABORTED,
        _winapi.ERROR_PIPE_BUSY,
        _winapi.ERROR_PIPE_CONNECTED,
        _winapi.PIPE_ACCESS_DUPLEX,
        _winapi.PIPE_ACCESS_INBOUND,
        _winapi.FILE_FLAG_OVERLAPPED,
        _winapi.FILE_FLAG_FIRST_PIPE_INSTANCE,
        _winapi.OPEN_EXISTING,
        _winapi.WAIT_OBJECT_0,
        _winapi.WAIT_TIMEOUT,
        _winapi.STILL_ACTIVE,
        _winapi.DUPLICATE_SAME_ACCESS,
        _winapi.FILE_TYPE_PIPE,
        _winapi.LOCALE_NAME_INVARIANT,
        _winapi.LOCALE_NAME_USER_DEFAULT,
    )
    print(
        "overlapped_consts:",
        _overlapped.NULL,
        _overlapped.INFINITE,
        _overlapped.ERROR_IO_PENDING,
        _overlapped.ERROR_NETNAME_DELETED,
        _overlapped.ERROR_OPERATION_ABORTED,
        _overlapped.ERROR_PIPE_BUSY,
        _overlapped.ERROR_PORT_UNREACHABLE,
        _overlapped.ERROR_SEM_TIMEOUT,
        _overlapped.SO_UPDATE_ACCEPT_CONTEXT,
        _overlapped.SO_UPDATE_CONNECT_CONTEXT,
        _overlapped.TF_REUSE_SOCKET,
    )

    # --- Policy switching (issue #3898 reproducer + proactor) ---
    try:
        asyncio.set_event_loop_policy(asyncio.WindowsSelectorEventLoopPolicy())
        sloop = asyncio.new_event_loop()
        assert isinstance(sloop, asyncio.AbstractEventLoop)
        assert isinstance(sloop, asyncio.SelectorEventLoop)
        assert sloop.run_until_complete(_add(1, 2)) == 3
        sloop.close()
        print("selector_policy_ok:", type(sloop).__name__, sloop.is_closed())

        asyncio.set_event_loop_policy(asyncio.WindowsProactorEventLoopPolicy())
        ploop = asyncio.new_event_loop()
        assert isinstance(ploop, asyncio.AbstractEventLoop)
        assert isinstance(ploop, asyncio.ProactorEventLoop)
        assert isinstance(ploop, pe.BaseProactorEventLoop)
        assert isinstance(ploop._proactor, asyncio.IocpProactor)
        print("proactor_policy_ok:", type(ploop).__name__, type(ploop._proactor).__name__)

        # `run_forever` + `stop`
        ran = []
        ploop.call_soon(lambda: (ran.append("cb"), ploop.stop()))
        ploop.run_forever()
        print("proactor_run_forever:", ran)

        # `call_soon_threadsafe` IOCP wakeup
        async def _test_threadsafe():
            lp = asyncio.get_running_loop()
            fut = lp.create_future()

            def _bg():
                time.sleep(0.01)
                lp.call_soon_threadsafe(fut.set_result, "iocp-woken")

            t = threading.Thread(target=_bg)
            t.start()
            res = await fut
            t.join()
            return res

        print("proactor_threadsafe:", ploop.run_until_complete(_test_threadsafe()))

        # TCP streams (`start_server` / `open_connection`)
        async def _test_tcp():
            async def _handle(reader, writer):
                data = await reader.read(64)
                writer.write(b"echo:" + data)
                await writer.drain()
                writer.close()
                await writer.wait_closed()

            server = await asyncio.start_server(_handle, "127.0.0.1", 0)
            port = server.sockets[0].getsockname()[1]
            reader, writer = await asyncio.open_connection("127.0.0.1", port)
            writer.write(b"win-proactor")
            await writer.drain()
            resp = await reader.read(64)
            writer.close()
            await writer.wait_closed()
            server.close()
            await server.wait_closed()
            return resp

        print("proactor_tcp:", ploop.run_until_complete(_test_tcp()))

        # Low-level TCP socket methods (`sock_accept`, `sock_connect`, `sock_sendall`, `sock_recv`, `sock_recv_into`)
        async def _test_sock_ops():
            lp = asyncio.get_running_loop()
            srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            srv.bind(("127.0.0.1", 0))
            srv.listen(1)
            srv.setblocking(False)
            port = srv.getsockname()[1]
            cli = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            cli.setblocking(False)

            async def _accept():
                conn, _addr = await lp.sock_accept(srv)
                data = await lp.sock_recv(conn, 16)
                await lp.sock_sendall(conn, data.upper())
                conn.close()

            task = asyncio.create_task(_accept())
            await lp.sock_connect(cli, ("127.0.0.1", port))
            await lp.sock_sendall(cli, b"hello")
            buf = bytearray(16)
            n = await lp.sock_recv_into(cli, buf)
            await task
            cli.close()
            srv.close()
            return bytes(buf[:n])

        print("proactor_sock_ops:", ploop.run_until_complete(_test_sock_ops()))

        # UDP (`sock_sendto`, `sock_recvfrom`, `sock_recvfrom_into`)
        async def _test_udp():
            lp = asyncio.get_running_loop()
            s1 = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            s1.bind(("127.0.0.1", 0))
            s1.setblocking(False)
            s2 = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            s2.bind(("127.0.0.1", 0))
            s2.setblocking(False)
            addr1 = s1.getsockname()
            addr2 = s2.getsockname()
            await lp.sock_sendto(s1, b"dgram1", addr2)
            d1, f1 = await lp.sock_recvfrom(s2, 64)
            assert f1 == addr1
            await lp.sock_sendto(s2, b"dgram2", addr1)
            buf = bytearray(64)
            n2, f2 = await lp.sock_recvfrom_into(s1, buf, 64)
            assert f2 == addr2
            s1.close()
            s2.close()
            return d1, bytes(buf[:n2])

        print("proactor_udp:", ploop.run_until_complete(_test_udp()))

        # Named pipes (`start_serving_pipe` / `create_pipe_connection`)
        async def _test_named_pipe():
            lp = asyncio.get_running_loop()
            addr = rf"\\.\pipe\pyrust-3898-{os.getpid()}-{time.monotonic_ns()}"
            got = lp.create_future()
            srv_closed = lp.create_future()

            class _SrvProto(asyncio.Protocol):
                def connection_made(self, transport):
                    self.transport = transport

                def data_received(self, data):
                    self.transport.write(b"srv:" + data)

                def eof_received(self):
                    return False

                def connection_lost(self, exc):
                    if not srv_closed.done():
                        srv_closed.set_result(True)

            class _CliProto(asyncio.Protocol):
                def connection_made(self, transport):
                    self.transport = transport
                    transport.write(b"cli")

                def data_received(self, data):
                    if not got.done():
                        got.set_result(data)
                    self.transport.close()

            servers = await lp.start_serving_pipe(_SrvProto, addr)
            _tr, _proto = await lp.create_pipe_connection(_CliProto, addr)
            res = await got
            await srv_closed
            for s in servers:
                s.close()
            return res

        print("proactor_named_pipe:", ploop.run_until_complete(_test_named_pipe()))

        # `IocpProactor.wait_for_handle` (timeout, signaled, and cancellation)
        async def _test_wait_handle():
            lp = asyncio.get_running_loop()
            ev = _overlapped.CreateEvent(None, True, False, None)
            try:
                r_timeout = await lp._proactor.wait_for_handle(ev, 0.01)
                f_cancel = lp._proactor.wait_for_handle(ev, 10.0)
                f_cancel.cancel()
                await asyncio.sleep(0.01)
                _overlapped.SetEvent(ev)
                r_sig = await lp._proactor.wait_for_handle(ev, 1.0)
                return r_timeout, f_cancel.cancelled(), r_sig
            finally:
                _winapi.CloseHandle(ev)

        print("proactor_wait_handle:", ploop.run_until_complete(_test_wait_handle()))

        ploop.close()
        print("proactor_closed:", ploop.is_closed())
    finally:
        asyncio.set_event_loop_policy(None)

    # `IocpProactor` standalone lifecycle
    pro = asyncio.IocpProactor()
    print("iocp_repr_open:", repr(pro))
    pro.close()
    pro.close()
    print("iocp_repr_closed:", repr(pro))
    try:
        pro.wait_for_handle(0)
    except RuntimeError as e:
        print("iocp_closed_err:", str(e))

    # --- `asyncio.windows_utils`: pipe(), PipeHandle, Popen ---
    rh, wh = wu.pipe(duplex=False, overlapped=(True, True))
    ph_r = wu.PipeHandle(rh)
    ph_w = wu.PipeHandle(wh)
    print("pipehandle_open:", ph_r.handle == rh, ph_r.fileno() == rh, repr(ph_r).startswith("<PipeHandle handle="))
    ov_r, err_r = _winapi.ReadFile(ph_r.fileno(), 32, overlapped=True)
    ov_w, err_w = _winapi.WriteFile(ph_w.fileno(), b"winutils-pipe", overlapped=True)
    wn, werr = ov_w.GetOverlappedResult(True)
    rn, rerr = ov_r.GetOverlappedResult(True)
    print("winutils_ov_io:", err_r == _winapi.ERROR_IO_PENDING, wn, werr, rn, rerr, ov_r.getbuffer())
    with ph_r:
        pass
    ph_w.close()
    ph_w.close()
    print("pipehandle_closed:", ph_r.handle is None, repr(ph_r))
    try:
        ph_r.fileno()
    except ValueError as e:
        print("pipehandle_closed_fileno:", str(e))

    proc = wu.Popen(
        [sys.executable, "-c", "import sys; sys.stdout.write('ok:' + sys.stdin.read())"],
        stdin=wu.PIPE,
        stdout=wu.PIPE,
    )
    print("wu_popen_types:", isinstance(proc.stdin, wu.PipeHandle), isinstance(proc.stdout, wu.PipeHandle))
    w_ov, _ = _winapi.WriteFile(proc.stdin.fileno(), b"sub", overlapped=True)
    w_ov.GetOverlappedResult(True)
    proc.stdin.close()
    r_ov, _ = _winapi.ReadFile(proc.stdout.fileno(), 64, overlapped=True)
    r_ov.GetOverlappedResult(True)
    sub_out = r_ov.getbuffer()
    proc.stdout.close()
    print("wu_popen_out:", sub_out, proc.wait())

    for label, kw in (("univ", {"universal_newlines": True}), ("buf", {"bufsize": 1})):
        try:
            wu.Popen([sys.executable, "-c", "pass"], **kw)
        except AssertionError:
            print("wu_popen_assert:", label)

    # --- `_winapi` primitives ---
    pr, pw = _winapi.CreatePipe(None, 0)
    try:
        print("winapi_pipe_type:", _winapi.GetFileType(pr) == _winapi.FILE_TYPE_PIPE)
        print("winapi_write:", _winapi.WriteFile(pw, b"sync-pipe"))
        print("winapi_peek0:", _winapi.PeekNamedPipe(pr))
        print("winapi_peek4:", _winapi.PeekNamedPipe(pr, 4))
        print("winapi_read:", _winapi.ReadFile(pr, 32))
    finally:
        _winapi.CloseHandle(pr)
        _winapi.CloseHandle(pw)

    cp = _winapi.GetCurrentProcess()
    pr2, pw2 = _winapi.CreatePipe(None, 0)
    dup = _winapi.DuplicateHandle(cp, pr2, cp, 0, False, _winapi.DUPLICATE_SAME_ACCESS)
    _winapi.CloseHandle(dup)
    _winapi.CloseHandle(pr2)
    _winapi.CloseHandle(pw2)

    print("winapi_lcmap:", _winapi.LCMapStringEx(_winapi.LOCALE_NAME_INVARIANT, _winapi.LCMAP_UPPERCASE, "pyrust"))
    print("winapi_misc:", isinstance(_winapi.GetVersion(), int), isinstance(_winapi.GetACP(), int), isinstance(_winapi.NeedCurrentDirectoryForExePath("python.exe"), bool))
    print("winapi_mod_exe:", os.path.basename(_winapi.GetModuleFileName(0)).lower().endswith(".exe"))

    try:
        _winapi.Overlapped()
    except TypeError as e:
        print("winapi_ov_ctor_err:", str(e))

    try:
        _winapi.CloseHandle(0)
    except OSError as e:
        print("winapi_invalid_handle:", type(e).__name__, e.winerror, e.errno)

    try:
        _winapi.CreateFileMapping(_winapi.INVALID_HANDLE_VALUE, 0, _winapi.PAGE_READWRITE, 0, 4096, None)
    except TypeError:
        print("winapi_cfm_none_typeerror: ok")

    hm = _winapi.CreateFileMapping(_winapi.INVALID_HANDLE_VALUE, 0, _winapi.PAGE_READWRITE, 0, 4096, "")
    try:
        view = _winapi.MapViewOfFile(hm, _winapi.FILE_MAP_ALL_ACCESS, 0, 0, 4096)
        try:
            print("winapi_vquery:", _winapi.VirtualQuerySize(view) >= 4096)
        finally:
            _winapi.UnmapViewOfFile(view)
    finally:
        _winapi.CloseHandle(hm)

    # --- `_overlapped` primitives ---
    e1 = _overlapped.CreateEvent(None, True, False, None)
    e2 = _overlapped.CreateEvent(None, True, True, None)
    try:
        print(
            "ov_events:",
            _winapi.WaitForSingleObject(e1, 0) == _winapi.WAIT_TIMEOUT,
            _winapi.WaitForSingleObject(e2, 0) == _winapi.WAIT_OBJECT_0,
            _winapi.WaitForMultipleObjects([e1, e2], False, 0) == _winapi.WAIT_OBJECT_0 + 1,
        )
        _overlapped.ResetEvent(e2)
        _overlapped.SetEvent(e1)
        print(
            "ov_events_toggled:",
            _winapi.WaitForSingleObject(e1, 0) == _winapi.WAIT_OBJECT_0,
            _winapi.WaitForSingleObject(e2, 0) == _winapi.WAIT_TIMEOUT,
        )
    finally:
        _winapi.CloseHandle(e1)
        _winapi.CloseHandle(e2)

    port = _overlapped.CreateIoCompletionPort(_overlapped.INVALID_HANDLE_VALUE, 0, 0, 0)
    try:
        print("iocp_empty:", _overlapped.GetQueuedCompletionStatus(port, 0))
        _overlapped.PostQueuedCompletionStatus(port, 99, 11, 2222)
        print("iocp_packet:", _overlapped.GetQueuedCompletionStatus(port, 1000))
    finally:
        _winapi.CloseHandle(port)

    print("ov_fmt_msg:", isinstance(_overlapped.FormatMessage(0), str), len(_overlapped.FormatMessage(5)) > 0)

    ov = _overlapped.Overlapped()
    print("ov_fresh:", ov.address > 0, ov.event > 0, ov.pending, ov.error)
    try:
        ov.getresult()
    except ValueError as e:
        print("ov_unattempted:", str(e))

print("all_3898_parity: ok")
