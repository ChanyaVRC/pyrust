"""CPython 3.12.3 differential parity tests for issue #3903 (U27):
loop socket/sendfile/pipe/unix APIs, the AbstractEventLoop method surface,
StreamReader.set_transport, asyncio.streams.FlowControlMixin and the
asyncio.trsock.TransportSocket methods.

Runs byte-identically against CPython 3.12.3 on both Windows and POSIX.
"""

import asyncio
import asyncio.streams
import asyncio.trsock
import io
import os
import socket
import sys
import tempfile

WIN = sys.platform == "win32"

# ---------------------------------------------------------------------------
# 1. AbstractEventLoop: the complete method set, all NotImplementedError
# ---------------------------------------------------------------------------
print(
    "abstract_methods:",
    sorted(n for n in dir(asyncio.AbstractEventLoop) if not n.startswith("__")),
)


class _Abstract(asyncio.AbstractEventLoop):
    pass


_loop = _Abstract()
_sync_calls = [
    ("run_forever", ()),
    ("stop", ()),
    ("is_running", ()),
    ("is_closed", ()),
    ("close", ()),
    ("call_exception_handler", ({},)),
    ("add_reader", (0, print)),
    ("remove_reader", (0,)),
    ("add_writer", (0, print)),
    ("remove_writer", (0,)),
    ("add_signal_handler", (2, print)),
    ("remove_signal_handler", (2,)),
    ("get_exception_handler", ()),
    ("set_exception_handler", (None,)),
    ("default_exception_handler", ({},)),
    ("get_debug", ()),
    ("set_debug", (False,)),
    ("get_task_factory", ()),
    ("set_task_factory", (None,)),
    ("set_default_executor", (None,)),
    ("_timer_handle_cancelled", (None,)),
]
for _name, _args in _sync_calls:
    try:
        getattr(_loop, _name)(*_args)
    except NotImplementedError as e:
        print("abstract_sync:", _name, "NotImplementedError", e.args)

_async_calls = [
    ("shutdown_asyncgens", ()),
    ("shutdown_default_executor", ()),
    ("run_in_executor", (None, print)),
    ("getaddrinfo", ("localhost", 80)),
    ("getnameinfo", (("127.0.0.1", 80),)),
    ("create_connection", (print,)),
    ("create_server", (print,)),
    ("create_unix_connection", (print,)),
    ("create_unix_server", (print,)),
    ("create_datagram_endpoint", (print,)),
    ("connect_accepted_socket", (print, None)),
    ("connect_read_pipe", (print, None)),
    ("connect_write_pipe", (print, None)),
    ("sendfile", (None, None)),
    ("start_tls", (None, None, None)),
    ("sock_recv", (None, 1)),
    ("sock_recv_into", (None, bytearray(1))),
    ("sock_recvfrom", (None, 1)),
    ("sock_recvfrom_into", (None, bytearray(1))),
    ("sock_sendall", (None, b"x")),
    ("sock_sendto", (None, b"x", None)),
    ("sock_connect", (None, None)),
    ("sock_accept", (None,)),
    ("sock_sendfile", (None, None)),
    ("subprocess_shell", (print, "x")),
    ("subprocess_exec", (print, "x")),
]
for _name, _args in _async_calls:
    _coro = None
    try:
        _coro = getattr(_loop, _name)(*_args)
        _coro.send(None)
    except NotImplementedError as e:
        print("abstract_async:", _name, "NotImplementedError", e.args)
    finally:
        if _coro is not None:
            _coro.close()

# ---------------------------------------------------------------------------
# 2. StreamReader.set_transport
# ---------------------------------------------------------------------------
print("stream_reader_set_transport:", hasattr(asyncio.StreamReader, "set_transport"))


async def set_transport_scenario():
    reader = asyncio.StreamReader()
    marker = object()
    print("set_transport_first:", reader.set_transport(marker))
    try:
        reader.set_transport(marker)
    except AssertionError as e:
        print("set_transport_twice:", type(e).__name__, e.args)


asyncio.run(set_transport_scenario())

# ---------------------------------------------------------------------------
# 3. asyncio.streams.FlowControlMixin
# ---------------------------------------------------------------------------
FCM = asyncio.streams.FlowControlMixin
print("fcm_name:", FCM.__name__, FCM.__module__)
print("fcm_mro:", [c.__name__ for c in FCM.__mro__])
print("fcm_in_asyncio:", hasattr(asyncio, "FlowControlMixin"))
print("fcm_not_in_all:", "FlowControlMixin" in asyncio.streams.__all__)
print("srp_mro:", [c.__name__ for c in asyncio.StreamReaderProtocol.__mro__])
print(
    "fcm_methods:",
    sorted(n for n in vars(FCM) if not n.startswith("__")),
)


async def fcm_scenario():
    loop = asyncio.get_running_loop()
    fcm = FCM(loop=loop)
    print("fcm_initial:", fcm._paused, len(fcm._drain_waiters), fcm._connection_lost)
    await fcm._drain_helper()
    print("drain_not_paused: ok")
    fcm.pause_writing()
    print("paused:", fcm._paused)
    try:
        fcm.pause_writing()
    except AssertionError as e:
        print("double_pause:", type(e).__name__, e.args)
    drain = asyncio.ensure_future(fcm._drain_helper())
    await asyncio.sleep(0)
    print("drain_waiters:", len(fcm._drain_waiters), drain.done())
    fcm.resume_writing()
    await drain
    print("drain_resumed:", drain.result(), len(fcm._drain_waiters), fcm._paused)
    try:
        fcm.resume_writing()
    except AssertionError as e:
        print("double_resume:", type(e).__name__, e.args)
    # connection_lost with an exception wakes paused drains
    fcm.pause_writing()
    drain = asyncio.ensure_future(fcm._drain_helper())
    await asyncio.sleep(0)
    fcm.connection_lost(ConnectionError("boom"))
    try:
        await drain
    except ConnectionError as e:
        print("drain_lost:", type(e).__name__, e.args)
    try:
        await fcm._drain_helper()
    except ConnectionResetError as e:
        print("drain_after_lost:", type(e).__name__, e.args)
    try:
        fcm._get_close_waiter(None)
    except NotImplementedError as e:
        print("get_close_waiter:", type(e).__name__, e.args)
    # connection_lost with no pause is a no-op wake
    fcm2 = FCM(loop=loop)
    fcm2.connection_lost(None)
    print("lost_unpaused:", fcm2._connection_lost)
    # a StreamReaderProtocol is a FlowControlMixin
    srp = asyncio.StreamReaderProtocol(asyncio.StreamReader())
    print("srp_isinstance:", isinstance(srp, FCM))


asyncio.run(fcm_scenario())

# ---------------------------------------------------------------------------
# 4. asyncio.trsock.TransportSocket
# ---------------------------------------------------------------------------
TS = asyncio.trsock.TransportSocket
print(
    "trsock_methods:",
    sorted(n for n in dir(TS) if not n.startswith("__")),
)
_a, _b = socket.socketpair()
_ts = TS(_a)
print("ts_sock_is:", _ts._sock is _a)
print("ts_family_type_proto:", _ts.family == _a.family, _ts.type == _a.type, _ts.proto == _a.proto)
print("ts_fileno:", _ts.fileno() == _a.fileno())
print("ts_gettimeout:", _ts.gettimeout())
print("ts_settimeout_zero:", _ts.settimeout(0), _ts.settimeout(0.0))
try:
    _ts.settimeout(1)
except ValueError as e:
    print("ts_settimeout_1:", type(e).__name__, e.args)
print("ts_setblocking_false:", _ts.setblocking(False), _ts.setblocking(0))
try:
    _ts.setblocking(True)
except ValueError as e:
    print("ts_setblocking_true:", type(e).__name__, e.args)
print("ts_inheritable:", _ts.get_inheritable() == _a.get_inheritable())
print(
    "ts_sockopt:",
    _ts.setsockopt(socket.SOL_SOCKET, socket.SO_KEEPALIVE, 1),
    _ts.getsockopt(socket.SOL_SOCKET, socket.SO_TYPE) == _a.type,
)
_dup = _ts.dup()
print("ts_dup:", type(_dup).__name__, _dup.fileno() != _a.fileno())
_dup.close()
try:
    _ts.getsockbyname()
except AttributeError as e:
    print("ts_getsockbyname:", type(e).__name__)
try:
    _ts.__getstate__()
except TypeError as e:
    print("ts_getstate:", type(e).__name__, e.args)
print("ts_repr:", repr(_ts).startswith("<asyncio.TransportSocket fd="), repr(_ts).endswith(">"))
_ts.shutdown(socket.SHUT_WR)
print("ts_shutdown_eof:", _b.recv(1))
_a.close()
_b.close()

# ---------------------------------------------------------------------------
# 5. loop.sock_sendto / sock_recvfrom / sock_recvfrom_into
# ---------------------------------------------------------------------------


async def udp_scenario(label):
    loop = asyncio.get_running_loop()
    s1 = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s2 = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s1.setblocking(False)
    s2.setblocking(False)
    s2.bind(("127.0.0.1", 0))
    addr = s2.getsockname()
    # recvfrom first: has to wait for readiness
    pending = asyncio.ensure_future(loop.sock_recvfrom(s2, 64))
    await asyncio.sleep(0.01)
    print(label, "recvfrom_pending:", pending.done())
    sent = await loop.sock_sendto(s1, b"hello", addr)
    data, peer = await pending
    print(label, "sendto/recvfrom:", sent, data, peer[0], peer[1] == s1.getsockname()[1])
    # data already queued: immediate path
    await loop.sock_sendto(s1, b"queued", addr)
    await asyncio.sleep(0.01)
    data, peer = await loop.sock_recvfrom(s2, 64)
    print(label, "recvfrom_ready:", data, peer[0])
    # sock_recvfrom_into, default and explicit nbytes
    buf = bytearray(16)
    pending = asyncio.ensure_future(loop.sock_recvfrom_into(s2, buf))
    await asyncio.sleep(0.01)
    await loop.sock_sendto(s1, b"into-1", addr)
    nbytes, peer = await pending
    print(label, "recvfrom_into:", nbytes, bytes(buf[:nbytes]), peer[0])
    buf = bytearray(16)
    await loop.sock_sendto(s1, b"abc", addr)
    nbytes, peer = await loop.sock_recvfrom_into(s2, buf, 8)
    print(label, "recvfrom_into_nbytes:", nbytes, bytes(buf[:nbytes]))
    # empty datagram
    await loop.sock_sendto(s1, b"", addr)
    data, peer = await loop.sock_recvfrom(s2, 8)
    print(label, "empty_datagram:", data)
    # connected-style address tuple types
    print(label, "addr_types:", type(addr).__name__, type(peer).__name__)
    # cancellation of a pending recvfrom leaves the socket usable
    pending = asyncio.ensure_future(loop.sock_recvfrom(s2, 64))
    await asyncio.sleep(0.01)
    pending.cancel()
    try:
        await pending
    except asyncio.CancelledError:
        print(label, "recvfrom_cancelled")
    await loop.sock_sendto(s1, b"after-cancel", addr)
    data, _ = await loop.sock_recvfrom(s2, 64)
    print(label, "after_cancel:", data)
    s1.close()
    s2.close()


async def udp_blocking_scenario():
    loop = asyncio.get_running_loop()
    loop.set_debug(True)
    s1 = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s2 = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s2.bind(("127.0.0.1", 0))
    addr = s2.getsockname()
    for name, args in (
        ("sock_sendto", (s1, b"x", addr)),
        ("sock_recvfrom", (s2, 8)),
        ("sock_recvfrom_into", (s2, bytearray(8))),
    ):
        try:
            await getattr(loop, name)(*args)
        except ValueError as e:
            print("blocking_socket:", name, type(e).__name__, e.args)
    loop.set_debug(False)
    s1.close()
    s2.close()


asyncio.run(udp_scenario("default"))
asyncio.run(udp_scenario("selector"), loop_factory=asyncio.SelectorEventLoop)
# the "socket must be non-blocking" check only exists on selector loops
asyncio.run(udp_blocking_scenario(), loop_factory=asyncio.SelectorEventLoop)

# ---------------------------------------------------------------------------
# 6. loop.sock_sendfile / loop.sendfile over TCP loopback
# ---------------------------------------------------------------------------
_PAYLOAD = bytes((i * 7 + i // 251) % 256 for i in range(300_000))


async def tcp_pair(loop):
    server = socket.socket()
    server.bind(("127.0.0.1", 0))
    server.listen()
    server.setblocking(False)
    client = socket.socket()
    client.setblocking(False)
    await loop.sock_connect(client, server.getsockname())
    conn, _ = await loop.sock_accept(server)
    server.close()
    return client, conn


async def read_all(loop, conn):
    chunks = []
    while True:
        chunk = await loop.sock_recv(conn, 65536)
        if not chunk:
            break
        chunks.append(chunk)
    return b"".join(chunks)


async def sock_sendfile_scenario(label, path):
    loop = asyncio.get_running_loop()
    # whole file
    client, conn = await tcp_pair(loop)
    with open(path, "rb") as f:
        sender = asyncio.ensure_future(loop.sock_sendfile(client, f))
        received = asyncio.ensure_future(read_all(loop, conn))
        sent = await sender
        print(label, "whole_file:", sent, f.tell())
        client.close()
        data = await received
        print(label, "whole_file_data:", len(data), data == _PAYLOAD)
    conn.close()
    # offset + count
    client, conn = await tcp_pair(loop)
    with open(path, "rb") as f:
        sender = asyncio.ensure_future(loop.sock_sendfile(client, f, 1000, 5000))
        received = asyncio.ensure_future(read_all(loop, conn))
        sent = await sender
        print(label, "offset_count:", sent, f.tell())
        client.close()
        data = await received
        print(label, "offset_count_data:", len(data), data == _PAYLOAD[1000:6000])
    conn.close()
    # offset only
    client, conn = await tcp_pair(loop)
    with open(path, "rb") as f:
        sender = asyncio.ensure_future(loop.sock_sendfile(client, f, 299_000))
        received = asyncio.ensure_future(read_all(loop, conn))
        sent = await sender
        print(label, "offset_only:", sent, f.tell())
        client.close()
        data = await received
        print(label, "offset_only_data:", data == _PAYLOAD[299_000:])
    conn.close()
    # count larger than the remaining file
    client, conn = await tcp_pair(loop)
    with open(path, "rb") as f:
        sender = asyncio.ensure_future(loop.sock_sendfile(client, f, 299_990, 100))
        received = asyncio.ensure_future(read_all(loop, conn))
        sent = await sender
        print(label, "count_past_eof:", sent, f.tell())
        client.close()
        data = await received
        print(label, "count_past_eof_data:", data == _PAYLOAD[299_990:])
    conn.close()
    # parameter validation
    client, conn = await tcp_pair(loop)
    with open(path, "rb") as f:
        for kwargs in (
            {"offset": -1},
            {"offset": "1"},
            {"count": 0},
            {"count": -5},
            {"count": 1.5},
        ):
            try:
                await loop.sock_sendfile(client, f, **kwargs)
            except (TypeError, ValueError) as e:
                print(label, "sendfile_param:", kwargs, type(e).__name__, e.args)
    with open(path, "r") as text:
        try:
            await loop.sock_sendfile(client, text)
        except ValueError as e:
            print(label, "sendfile_text_mode:", type(e).__name__, e.args)
    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    udp.setblocking(False)
    with open(path, "rb") as f:
        try:
            await loop.sock_sendfile(udp, f)
        except ValueError as e:
            print(label, "sendfile_udp:", type(e).__name__, e.args)
    udp.close()
    client.close()
    conn.close()


class Collector(asyncio.Protocol):
    def __init__(self, done):
        self.done = done
        self.chunks = []

    def data_received(self, data):
        self.chunks.append(data)

    def connection_lost(self, exc):
        if not self.done.done():
            self.done.set_result(b"".join(self.chunks))


async def loop_sendfile_scenario(label, path):
    loop = asyncio.get_running_loop()
    done = loop.create_future()
    server = await loop.create_server(
        lambda: Collector(done), "127.0.0.1", 0
    )
    port = server.sockets[0].getsockname()[1]

    class Client(asyncio.Protocol):
        def __init__(self):
            self.lost = loop.create_future()

        def connection_lost(self, exc):
            self.lost.set_result(exc)

    transport, protocol = await loop.create_connection(Client, "127.0.0.1", port)
    for args in ((10, 20_000), (20_010,), (0, 100)):
        with open(path, "rb") as f:
            sent = await loop.sendfile(transport, f, *args)
            print(label, "sendfile:", args, sent, f.tell())
    bio = io.BytesIO(b"bytesio-fallback")
    sent_bio = await loop.sendfile(transport, bio)
    print(label, "sendfile_bytesio:", sent_bio, bio.tell())
    if WIN and label == "selector":
        with open(path, "rb") as f:
            try:
                await loop.sendfile(transport, f, fallback=False)
            except asyncio.SendfileNotAvailableError as e:
                print(label, "sendfile_no_fallback:", type(e).__name__)
    with open(path, "r") as text:
        try:
            await loop.sendfile(transport, text)
        except ValueError as e:
            print(label, "sendfile_text_mode:", type(e).__name__, e.args)
    transport.close()
    await protocol.lost
    data = await done
    expected = _PAYLOAD[10:20_010] + _PAYLOAD[20_010:] + _PAYLOAD[:100] + b"bytesio-fallback"
    print(label, "sendfile_data:", len(data), data == expected)
    server.close()
    await server.wait_closed()
    try:
        await loop.sendfile(transport, io.BytesIO())
    except RuntimeError as e:
        print(label, "sendfile_closing:", type(e).__name__, e.args)


with tempfile.TemporaryDirectory() as tmp:
    _path = os.path.join(tmp, "payload.bin")
    with open(_path, "wb") as _f:
        _f.write(_PAYLOAD)
    asyncio.run(sock_sendfile_scenario("default", _path))
    asyncio.run(
        sock_sendfile_scenario("selector", _path), loop_factory=asyncio.SelectorEventLoop
    )
    asyncio.run(loop_sendfile_scenario("default", _path))
    asyncio.run(
        loop_sendfile_scenario("selector", _path), loop_factory=asyncio.SelectorEventLoop
    )

# ---------------------------------------------------------------------------
# 7. loop.connect_accepted_socket
# ---------------------------------------------------------------------------


async def accepted_scenario(label):
    loop = asyncio.get_running_loop()
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    listener.setblocking(False)
    client = socket.socket()
    client.setblocking(False)
    await loop.sock_connect(client, listener.getsockname())
    conn, _ = await loop.sock_accept(listener)
    listener.close()

    received = loop.create_future()
    events = []

    class Proto(asyncio.Protocol):
        def connection_made(self, transport):
            events.append("connection_made")
            self.transport = transport

        def data_received(self, data):
            events.append("data_received")
            received.set_result(data)

        def connection_lost(self, exc):
            events.append("connection_lost")

    transport, protocol = await loop.connect_accepted_socket(Proto, conn)
    print(label, "accepted_types:", type(protocol).__name__, transport.is_closing())
    print(label, "accepted_socket_extra:", transport.get_extra_info("socket") is not None)
    await loop.sock_sendall(client, b"ping")
    print(label, "accepted_data:", await received)
    protocol.transport.write(b"pong")
    print(label, "accepted_reply:", await loop.sock_recv(client, 16))
    client.close()
    await asyncio.sleep(0.05)
    print(label, "accepted_events:", events)
    transport.close()
    await asyncio.sleep(0)

    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        await loop.connect_accepted_socket(Proto, udp)
    except ValueError as e:
        print(label, "accepted_udp:", type(e).__name__, e.args[0].startswith("A Stream Socket was expected, got "))
    udp.close()
    s = socket.socket()
    for kwargs in ({"ssl_handshake_timeout": 1}, {"ssl_shutdown_timeout": 1}):
        try:
            await loop.connect_accepted_socket(Proto, s, **kwargs)
        except ValueError as e:
            print(label, "accepted_ssl_timeout:", type(e).__name__, e.args)
    s.close()


asyncio.run(accepted_scenario("default"))
asyncio.run(accepted_scenario("selector"), loop_factory=asyncio.SelectorEventLoop)

# ---------------------------------------------------------------------------
# 8. Platform-specific: signal handlers, pipes, UNIX sockets
# ---------------------------------------------------------------------------
if WIN:

    async def windows_scenario(label):
        loop = asyncio.get_running_loop()
        try:
            loop.add_signal_handler(2, print)
        except NotImplementedError as e:
            print(label, "win_add_signal_handler:", type(e).__name__, e.args)
        try:
            loop.remove_signal_handler(2)
        except NotImplementedError as e:
            print(label, "win_remove_signal_handler:", type(e).__name__, e.args)
        try:
            await loop.create_unix_server(print, "x")
        except NotImplementedError as e:
            print(label, "win_create_unix_server:", type(e).__name__, e.args)
        try:
            await loop.create_unix_connection(print, "x")
        except NotImplementedError as e:
            print(label, "win_create_unix_connection:", type(e).__name__, e.args)
        print(label, "win_has_af_unix:", hasattr(socket, "AF_UNIX"))

    asyncio.run(windows_scenario("default"))
    asyncio.run(windows_scenario("selector"), loop_factory=asyncio.SelectorEventLoop)

    async def windows_selector_pipes():
        loop = asyncio.get_running_loop()
        r, w = os.pipe()
        with os.fdopen(r, "rb") as rf, os.fdopen(w, "wb") as wf:
            try:
                await loop.connect_read_pipe(asyncio.Protocol, rf)
            except NotImplementedError as e:
                print("win_connect_read_pipe:", type(e).__name__, e.args)
            try:
                await loop.connect_write_pipe(asyncio.Protocol, wf)
            except NotImplementedError as e:
                print("win_connect_write_pipe:", type(e).__name__, e.args)

    asyncio.run(windows_selector_pipes(), loop_factory=asyncio.SelectorEventLoop)
else:
    import signal

    async def signal_scenario():
        loop = asyncio.get_running_loop()
        got = loop.create_future()
        calls = []

        def handler(*args):
            calls.append(args)
            if not got.done():
                got.set_result(None)

        loop.add_signal_handler(signal.SIGUSR1, handler, "a", 1)
        print("signal_installed:", signal.getsignal(signal.SIGUSR1) is not signal.SIG_DFL)
        os.kill(os.getpid(), signal.SIGUSR1)
        await asyncio.wait_for(got, 5)
        print("signal_handler_called:", calls)
        print("signal_remove:", loop.remove_signal_handler(signal.SIGUSR1))
        print("signal_remove_again:", loop.remove_signal_handler(signal.SIGUSR1))
        print("signal_restored:", signal.getsignal(signal.SIGUSR1) == signal.SIG_DFL)
        for bad in (10_000, "x"):
            try:
                loop.add_signal_handler(bad, print)
            except (TypeError, ValueError) as e:
                print("signal_bad:", repr(bad), type(e).__name__, e.args)

        async def coro():
            pass

        c = coro()
        try:
            loop.add_signal_handler(signal.SIGUSR1, c)
        except TypeError as e:
            print("signal_coroutine:", type(e).__name__, e.args)
        c.close()
        try:
            loop.add_signal_handler(signal.SIGKILL, print)
        except (RuntimeError, OSError) as e:
            print("signal_sigkill:", type(e).__name__)

    asyncio.run(signal_scenario())

    class ReadProto(asyncio.Protocol):
        def __init__(self, loop):
            self.chunks = []
            self.eof = False
            self.lost = loop.create_future()

        def data_received(self, data):
            self.chunks.append(data)

        def eof_received(self):
            self.eof = True

        def connection_lost(self, exc):
            self.lost.set_result(exc)

    class WriteProto(asyncio.Protocol):
        def __init__(self, loop):
            self.lost = loop.create_future()

        def connection_lost(self, exc):
            self.lost.set_result(exc)

    async def pipe_scenario():
        loop = asyncio.get_running_loop()
        r, w = os.pipe()
        rfile = os.fdopen(r, "rb", 0)
        wfile = os.fdopen(w, "wb", 0)
        rproto = ReadProto(loop)
        rtransport, rproto = await loop.connect_read_pipe(lambda: rproto, rfile)
        wtransport, wproto = await loop.connect_write_pipe(lambda: WriteProto(loop), wfile)
        print("pipe_types:", type(rtransport).__name__, type(wtransport).__name__)
        print("pipe_extra:", rtransport.get_extra_info("pipe") is rfile, wtransport.get_extra_info("pipe") is wfile)
        print("pipe_flags:", rtransport.is_reading(), wtransport.can_write_eof(), wtransport.is_closing())
        wtransport.write(b"hello ")
        wtransport.write(bytearray(b"pipe"))
        wtransport.write(memoryview(b"!"))
        print("pipe_buffer_size:", wtransport.get_write_buffer_size())
        await asyncio.sleep(0.05)
        print("pipe_data:", b"".join(rproto.chunks))
        rtransport.pause_reading()
        print("pipe_paused:", rtransport.is_reading())
        wtransport.write(b"later")
        await asyncio.sleep(0.05)
        print("pipe_while_paused:", b"".join(rproto.chunks))
        rtransport.resume_reading()
        await asyncio.sleep(0.05)
        print("pipe_resumed:", b"".join(rproto.chunks))
        wtransport.write_eof()
        print("pipe_closing:", wtransport.is_closing())
        print("pipe_write_lost:", await wproto.lost)
        await rproto.lost
        print("pipe_eof_read:", rproto.eof, rtransport.is_closing())
        regular = tempfile.TemporaryFile()
        try:
            await loop.connect_read_pipe(asyncio.Protocol, regular)
        except ValueError as e:
            print("pipe_regular_read:", type(e).__name__, e.args)
        try:
            await loop.connect_write_pipe(asyncio.Protocol, regular)
        except ValueError as e:
            print("pipe_regular_file:", type(e).__name__, e.args)
        regular.close()

    asyncio.run(pipe_scenario())

    async def unix_scenario():
        loop = asyncio.get_running_loop()
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "s.sock")
            received = loop.create_future()

            class ServerProto(asyncio.Protocol):
                def connection_made(self, transport):
                    self.transport = transport

                def data_received(self, data):
                    received.set_result(data)
                    self.transport.write(data.upper())
                    self.transport.close()

            server = await loop.create_unix_server(ServerProto, path)
            print("unix_server_socket:", os.path.exists(path), len(server.sockets))
            answer = loop.create_future()

            class ClientProto(asyncio.Protocol):
                def connection_made(self, transport):
                    transport.write(b"unix hello")

                def data_received(self, data):
                    answer.set_result(data)

            transport, protocol = await loop.create_unix_connection(ClientProto, path)
            print("unix_server_got:", await received)
            print("unix_client_got:", await answer)
            transport.close()
            server.close()
            await server.wait_closed()
            # a stale socket file is replaced
            server = await loop.create_unix_server(ServerProto, path)
            server.close()
            await server.wait_closed()
            # argument validation
            usock = socket.socket(socket.AF_UNIX)
            tsock = socket.socket()
            try:
                for kwargs in (
                    {},
                    {"path": path, "sock": usock},
                    {"ssl": True},
                    {"path": path, "ssl_handshake_timeout": 1},
                ):
                    try:
                        await loop.create_unix_server(ServerProto, **kwargs)
                    except (TypeError, ValueError) as e:
                        print("unix_server_args:", sorted(kwargs), type(e).__name__, e.args)
                for kwargs in (
                    {},
                    {"path": path, "server_hostname": "x"},
                    {"path": path, "ssl_handshake_timeout": 1},
                    {"sock": tsock},
                ):
                    try:
                        await loop.create_unix_connection(ClientProto, **kwargs)
                    except (TypeError, ValueError) as e:
                        print(
                            "unix_connection_args:",
                            sorted(kwargs),
                            type(e).__name__,
                            e.args[0][:40],
                        )
            finally:
                usock.close()
                tsock.close()
            try:
                await loop.create_unix_connection(ClientProto, os.path.join(tmp, "missing"))
            except OSError as e:
                print("unix_connect_missing:", type(e).__name__)

    asyncio.run(unix_scenario())
print("done")
