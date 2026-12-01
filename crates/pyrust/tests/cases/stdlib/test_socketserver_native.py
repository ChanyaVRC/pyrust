"""CPython 3.12.3 parity for the native `socketserver` (issue #3595).

Every network test binds `127.0.0.1` port 0 and waits with generous timeouts,
so the fixture is deterministic on Linux and Windows.
"""

import contextlib
import http.server
import io
import os
import socket
import socketserver
import sys
import threading

TIMEOUT = 20.0


def section(title):
    print("--", title)


@contextlib.contextmanager
def quiet_stderr():
    """Capture what `handle_error()` prints (tracebacks differ in paths)."""
    buf = io.StringIO()
    with contextlib.redirect_stderr(buf):
        yield buf


def connect(addr):
    return socket.create_connection(addr, timeout=TIMEOUT)


def recv_all(sock):
    chunks = []
    while True:
        chunk = sock.recv(4096)
        if not chunk:
            return b"".join(chunks)
        chunks.append(chunk)


def socket_pair():
    """A connected loopback pair (pyrust has no `socket.socketpair()`)."""
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        listener.settimeout(TIMEOUT)
        client = connect(listener.getsockname())
        server_side, _ = listener.accept()
    server_side.settimeout(TIMEOUT)
    return client, server_side


class serving:
    """`serve_forever()` on a background thread, `shutdown()` on exit."""

    def __init__(self, server, poll_interval=0.01):
        self.server = server
        self.thread = threading.Thread(
            target=server.serve_forever, args=(poll_interval,), daemon=True
        )

    def __enter__(self):
        self.thread.start()
        return self.server

    def __exit__(self, *exc):
        self.server.shutdown()
        self.thread.join(TIMEOUT)
        assert not self.thread.is_alive()


# ---------------------------------------------------------------------------
section("module surface")
# ---------------------------------------------------------------------------
print(socketserver.__version__)
print(socketserver.__doc__.splitlines()[0])
expected_all = [
    "BaseServer", "TCPServer", "UDPServer", "ThreadingUDPServer",
    "ThreadingTCPServer", "BaseRequestHandler", "StreamRequestHandler",
    "DatagramRequestHandler", "ThreadingMixIn",
]
if hasattr(os, "fork"):
    expected_all += ["ForkingUDPServer", "ForkingTCPServer", "ForkingMixIn"]
if hasattr(socket, "AF_UNIX"):
    expected_all += [
        "UnixStreamServer", "UnixDatagramServer",
        "ThreadingUnixStreamServer", "ThreadingUnixDatagramServer",
    ]
    if hasattr(os, "fork"):
        expected_all += ["ForkingUnixStreamServer", "ForkingUnixDatagramServer"]
print(socketserver.__all__ == expected_all)
for name in socketserver.__all__:
    assert hasattr(socketserver, name), name
print(hasattr(socketserver, "ForkingMixIn") == hasattr(os, "fork"))
print(hasattr(socketserver, "UnixStreamServer") == hasattr(socket, "AF_UNIX"))
print([n for n in vars(socketserver) if not n.startswith("__")][:9])
import selectors

print(socketserver._ServerSelector is getattr(
    selectors, "PollSelector", selectors.SelectSelector))
print(socketserver.time is __import__("time").monotonic)
print(socketserver.BufferedIOBase is io.BufferedIOBase)
print(socketserver.socket is socket, socketserver.os is os, socketserver.sys is sys)

for cls in (socketserver.BaseServer, socketserver.TCPServer, socketserver.UDPServer,
            socketserver.ThreadingMixIn, socketserver.ThreadingTCPServer,
            socketserver.ThreadingUDPServer, socketserver.BaseRequestHandler,
            socketserver.StreamRequestHandler, socketserver.DatagramRequestHandler,
            socketserver._SocketWriter, socketserver._Threads,
            socketserver._NoThreads):
    # (CPython's C `_io` bases `_BufferedIOBase` / `_IOBase` are not modelled)
    print(cls.__module__, cls.__qualname__,
          [c.__name__ for c in cls.__mro__ if c is cls or not c.__name__.startswith("_")])

print(socketserver.ThreadingTCPServer.__doc__)
print(socketserver.BaseServer.serve_forever.__doc__.splitlines()[0])
print(socketserver.TCPServer.server_bind.__doc__.strip().splitlines()[0])
print(socketserver.BaseRequestHandler.__doc__.splitlines()[0])
print(socketserver._NoThreads.__doc__.strip())

section("class attributes")
print(socketserver.BaseServer.timeout)
print(socketserver.TCPServer.address_family == socket.AF_INET)
print(socketserver.TCPServer.socket_type == socket.SOCK_STREAM)
print(socketserver.UDPServer.socket_type == socket.SOCK_DGRAM)
print(socketserver.TCPServer.request_queue_size)
print(socketserver.TCPServer.allow_reuse_address, socketserver.TCPServer.allow_reuse_port)
print(socketserver.UDPServer.allow_reuse_address, socketserver.UDPServer.allow_reuse_port)
print(socketserver.UDPServer.max_packet_size)
print(socketserver.ThreadingMixIn.daemon_threads, socketserver.ThreadingMixIn.block_on_close)
print(type(socketserver.ThreadingMixIn._threads).__name__)
print(socketserver.StreamRequestHandler.rbufsize, socketserver.StreamRequestHandler.wbufsize)
print(socketserver.StreamRequestHandler.timeout,
      socketserver.StreamRequestHandler.disable_nagle_algorithm)
if hasattr(os, "fork"):
    print(socketserver.ForkingMixIn.timeout, socketserver.ForkingMixIn.active_children,
          socketserver.ForkingMixIn.max_children, socketserver.ForkingMixIn.block_on_close)
if hasattr(socket, "AF_UNIX"):
    print(socketserver.UnixStreamServer.address_family == socket.AF_UNIX)
    print(socketserver.UnixDatagramServer.address_family == socket.AF_UNIX)
    print(socketserver.UnixDatagramServer.socket_type == socket.SOCK_DGRAM)

# ---------------------------------------------------------------------------
section("BaseRequestHandler lifecycle")
# ---------------------------------------------------------------------------
events = []


class Lifecycle(socketserver.BaseRequestHandler):
    def setup(self):
        events.append(("setup", self.request, self.client_address, self.server))

    def handle(self):
        events.append(("handle",))
        if self.request == "boom":
            raise RuntimeError("handle failed")

    def finish(self):
        events.append(("finish",))


h = Lifecycle("r", ("c", 1), "srv")
print(events, h.request, h.client_address, h.server)

events.clear()
try:
    Lifecycle("boom", ("c", 2), "srv")
except RuntimeError as exc:
    print("raised", exc)
print(events)


class SetupFails(Lifecycle):
    def setup(self):
        events.append(("setup",))
        raise ValueError("setup failed")


events.clear()
try:
    SetupFails("r", ("c", 3), "srv")
except ValueError as exc:
    print("raised", exc)
print(events)  # neither handle() nor finish() ran


class FinishOverrides(Lifecycle):
    def finish(self):
        events.append(("finish",))
        raise KeyError("finish failed")


events.clear()
try:
    FinishOverrides("boom", ("c", 4), "srv")
except KeyError as exc:
    print("raised", type(exc).__name__, exc, type(exc.__context__).__name__)
print(events)

plain = socketserver.BaseRequestHandler("req", "addr", "server")
print(plain.request, plain.client_address, plain.server)
print(socketserver.BaseRequestHandler.setup(plain), socketserver.BaseRequestHandler.handle(plain),
      socketserver.BaseRequestHandler.finish(plain))
try:
    socketserver.BaseRequestHandler("only", "two")
except TypeError as exc:
    print(exc)

# ---------------------------------------------------------------------------
section("BaseServer without a socket")
# ---------------------------------------------------------------------------
class Recorder(socketserver.BaseServer):
    def __init__(self, *args):
        super().__init__(*args)
        self.log = []

    def server_close(self):
        self.log.append("server_close")


rec = Recorder(("addr", 1), Lifecycle)
print(rec.server_address, rec.RequestHandlerClass.__name__, rec.timeout)
print(rec.verify_request("r", "a"), rec.server_activate(), rec.service_actions(),
      rec.handle_timeout(), rec.close_request("r"), rec.shutdown_request("r"))
events.clear()
rec.finish_request("r", ("c", 5))
print(events[0][0], events[-1])
with rec as same:
    print(same is rec)
print(rec.log)
print(sorted(k for k in vars(rec) if "shut" in k))
print(rec.fileno if hasattr(rec, "fileno") else "no fileno")

# ---------------------------------------------------------------------------
section("TCPServer + StreamRequestHandler")
# ---------------------------------------------------------------------------
class Echo(socketserver.StreamRequestHandler):
    def handle(self):
        line = self.rfile.readline()
        if line == b"boom\n":
            raise ValueError("handler failed")
        self.wfile.write(b"echo:" + line)


with socketserver.TCPServer(("127.0.0.1", 0), Echo) as srv:
    host, port = srv.server_address
    print(host, port > 0, srv.fileno() > 0, srv.socket.family == socket.AF_INET)
    print(srv.socket.type == socket.SOCK_STREAM, srv.RequestHandlerClass is Echo)
    with connect(srv.server_address) as cli:
        cli.sendall(b"hello\n")
        print(srv.handle_request())
        print(cli.recv(100))
        print(cli.recv(100))  # shutdown_request() sent FIN
    with connect(srv.server_address) as cli:
        cli.sendall(b"boom\n")
        with quiet_stderr() as err:
            srv.handle_request()
        text = err.getvalue()
        print(text.splitlines()[0] == "-" * 40)
        print("Exception occurred during processing of request from" in text)
        print("ValueError: handler failed" in text)
        print(text.rstrip().splitlines()[-1] == "-" * 40)
        print(cli.recv(100))
    with connect(srv.server_address) as cli:
        cli.sendall(b"again\n")
        srv.handle_request()
        print(cli.recv(100))
print(srv.fileno())


class Hooks(socketserver.TCPServer):
    allow_reuse_address = True
    timeout = 0.05

    def __init__(self, *args, **kwargs):
        self.calls = []
        self.reject = False
        super().__init__(*args, **kwargs)

    def verify_request(self, request, client_address):
        self.calls.append("verify")
        return not self.reject

    def process_request(self, request, client_address):
        self.calls.append("process")
        super().process_request(request, client_address)

    def finish_request(self, request, client_address):
        self.calls.append("finish")
        super().finish_request(request, client_address)

    def shutdown_request(self, request):
        self.calls.append("shutdown_request")
        super().shutdown_request(request)

    def close_request(self, request):
        self.calls.append("close_request")
        super().close_request(request)

    def handle_timeout(self):
        self.calls.append("timeout")

    def handle_error(self, request, client_address):
        self.calls.append(("error", type(sys.exc_info()[1]).__name__))

    def get_request(self):
        self.calls.append("get")
        return super().get_request()


with Hooks(("127.0.0.1", 0), Echo) as srv:
    print(srv.allow_reuse_address)
    with connect(srv.server_address) as cli:
        cli.sendall(b"one\n")
        srv.handle_request()
        print(cli.recv(100), srv.calls)
    srv.calls.clear()
    srv.reject = True
    with connect(srv.server_address) as cli:
        cli.sendall(b"two\n")
        srv.handle_request()
        print(cli.recv(100), srv.calls)
    srv.calls.clear()
    srv.reject = False
    with connect(srv.server_address) as cli:
        cli.sendall(b"boom\n")
        srv.handle_request()
        print(cli.recv(100), srv.calls)
    srv.calls.clear()
    srv.handle_request()  # nobody connects: handle_timeout()
    print(srv.calls)
    srv.calls.clear()
    srv.timeout = None
    srv.socket.settimeout(0.05)  # settimeout() also bounds handle_request()
    srv.handle_request()
    print(srv.calls)
    srv.socket.settimeout(None)


class Flaky(socketserver.TCPServer):
    def get_request(self):
        raise OSError("accept failed")


with Flaky(("127.0.0.1", 0), Echo) as srv:
    print(srv._handle_request_noblock())


class Exploding(socketserver.TCPServer):
    def __init__(self, *args, **kwargs):
        self.closed_requests = []
        super().__init__(*args, **kwargs)

    def process_request(self, request, client_address):
        raise KeyboardInterrupt("stop")

    def close_request(self, request):
        self.closed_requests.append(request)
        super().close_request(request)


with Exploding(("127.0.0.1", 0), Echo) as srv:
    with connect(srv.server_address):
        try:
            srv.handle_request()
        except KeyboardInterrupt as exc:
            print("propagated", exc, len(srv.closed_requests))


class Failing(socketserver.TCPServer):
    def process_request(self, request, client_address):
        raise RuntimeError("process failed")


with Failing(("127.0.0.1", 0), Echo) as srv:
    with connect(srv.server_address) as cli:
        with quiet_stderr() as err:
            srv.handle_request()
        print("RuntimeError: process failed" in err.getvalue(), cli.recv(10))

# bind_and_activate=False: bind and listen by hand
manual = socketserver.TCPServer(("127.0.0.1", 0), Echo, bind_and_activate=False)
print(manual.server_address)
manual.allow_reuse_address = True
manual.server_bind()
print(manual.server_address[1] > 0)
manual.server_activate()
with connect(manual.server_address) as cli:
    cli.sendall(b"manual\n")
    manual.handle_request()
    print(cli.recv(100))
manual.server_close()
print(manual.fileno())

# a failing bind closes the socket and re-raises
with socketserver.TCPServer(("127.0.0.1", 0), Echo) as first:
    clash = None
    try:
        clash = socketserver.TCPServer(first.server_address, Echo)
    except OSError as exc:
        print("bind failed", type(exc).__name__)
    print(clash is None)

# a keyword-bound constructor
with socketserver.TCPServer(
    ("127.0.0.1", 0), RequestHandlerClass=Echo, bind_and_activate=True
) as kw:
    print(kw.server_address[0])
try:
    socketserver.TCPServer(("127.0.0.1", 0))
except TypeError as exc:
    print(exc)

# ---------------------------------------------------------------------------
section("serve_forever / shutdown / service_actions")
# ---------------------------------------------------------------------------
class Counting(socketserver.TCPServer):
    allow_reuse_address = True

    def __init__(self, *args):
        self.ticks = 0
        super().__init__(*args)

    def service_actions(self):
        self.ticks += 1


with Counting(("127.0.0.1", 0), Echo) as srv:
    with serving(srv):
        for word in (b"a\n", b"b\n", b"c\n"):
            with connect(srv.server_address) as cli:
                cli.sendall(word)
                print(recv_all(cli))
    print(srv.ticks > 0)
    # serve_forever() is restartable after shutdown()
    with serving(srv):
        with connect(srv.server_address) as cli:
            cli.sendall(b"d\n")
            print(recv_all(cli))
    print(srv.__dict__["_BaseServer__shutdown_request"])
    print(srv.__dict__["_BaseServer__is_shut_down"].is_set())


class StopServing(Exception):
    pass


class Stopper(socketserver.TCPServer):
    def service_actions(self):
        raise StopServing("from service_actions")


with Stopper(("127.0.0.1", 0), Echo) as srv:
    try:
        srv.serve_forever(0.01)
    except StopServing as exc:
        print("serve_forever raised", exc)
    print(srv.__dict__["_BaseServer__is_shut_down"].is_set())
    print(srv.__dict__["_BaseServer__shutdown_request"])

# ---------------------------------------------------------------------------
section("StreamRequestHandler variants")
# ---------------------------------------------------------------------------
seen = {}


class Probe(socketserver.StreamRequestHandler):
    def handle(self):
        seen["connection"] = self.connection is self.request
        seen["rfile"] = hasattr(self.rfile, "readline")
        seen["wfile"] = type(self.wfile).__name__ == "_SocketWriter"
        seen["timeout"] = self.connection.gettimeout()
        seen["writable"] = self.wfile.writable()
        seen["fileno"] = self.wfile.fileno() == self.connection.fileno()
        self.wfile.write(b"probe\n")
        seen["closed_in_handle"] = self.wfile.closed

    def finish(self):
        super().finish()
        seen["wfile_closed"] = self.wfile.closed
        seen["rfile_closed"] = self.rfile.closed


def probe(handler_class):
    seen.clear()
    with socketserver.TCPServer(("127.0.0.1", 0), handler_class) as srv:
        with connect(srv.server_address) as cli:
            srv.handle_request()
            data = recv_all(cli)
    return data, dict(sorted(seen.items()))


print(probe(Probe))


class Buffered(Probe):
    wbufsize = -1


print(probe(Buffered))


class SmallBuffer(Probe):
    wbufsize = 4


print(probe(SmallBuffer))


class Timed(Probe):
    timeout = 7.5
    rbufsize = 1


print(probe(Timed))


class NoDelay(Probe):
    disable_nagle_algorithm = True
    wbufsize = -1

    def handle(self):
        nodelay = self.connection.getsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY)
        seen["nodelay"] = bool(nodelay)
        super().handle()


print(probe(NoDelay))

# ---------------------------------------------------------------------------
section("_SocketWriter")
# ---------------------------------------------------------------------------
left, right = socket_pair()
with left, right:
    w = socketserver._SocketWriter(left)
    print(type(w).__name__, isinstance(w, io.BufferedIOBase), w.writable(), w.readable())
    print(w.seekable(), w.closed, w.fileno() == left.fileno())
    print(w.write(b"abc"), w.write(bytearray(b"de")), w.write(memoryview(b"fghi")))
    print(w.flush())
    print(right.recv(100))
    try:
        w.write("text")
    except TypeError as exc:
        print("TypeError")
    with w as same:
        print(same is w)
    print(w.closed)
    try:
        w.flush()
    except ValueError as exc:
        print("ValueError", exc)
    try:
        w.read()
    except io.UnsupportedOperation as exc:
        print("UnsupportedOperation", exc)
    print(w.close())

# ---------------------------------------------------------------------------
section("UDPServer + DatagramRequestHandler")
# ---------------------------------------------------------------------------
class Shout(socketserver.DatagramRequestHandler):
    def handle(self):
        data = self.rfile.read()
        assert data == self.packet
        assert self.socket is self.server.socket
        self.wfile.write(b"UDP:" + data.upper())


with socketserver.UDPServer(("127.0.0.1", 0), Shout) as usrv:
    print(usrv.socket.type == socket.SOCK_DGRAM, usrv.fileno() > 0)
    print(usrv.server_activate())
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as cli:
        cli.settimeout(TIMEOUT)
        cli.sendto(b"ping", usrv.server_address)
        usrv.handle_request()
        data, peer = cli.recvfrom(100)
        print(data, peer == usrv.server_address)
    with serving(usrv):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as cli:
            cli.settimeout(TIMEOUT)
            cli.sendto(b"pong", usrv.server_address)
            print(cli.recvfrom(100)[0])
print(usrv.fileno())


class FakeDatagramSocket:
    def __init__(self):
        self.sent = []

    def sendto(self, data, address):
        self.sent.append((data, address))


fake = FakeDatagramSocket()


class Record(socketserver.DatagramRequestHandler):
    def handle(self):
        print(type(self.rfile).__name__, type(self.wfile).__name__, self.rfile.read())
        self.wfile.write(b"one")
        self.wfile.write(b"two")


Record((b"payload", fake), ("1.2.3.4", 99), None)
print(fake.sent)
try:
    socketserver.DatagramRequestHandler("not-a-pair", ("x", 1), None)
except (TypeError, ValueError) as exc:
    print(type(exc).__name__, exc)
try:
    socketserver.DatagramRequestHandler((1, 2, 3), ("x", 1), None)
except (TypeError, ValueError) as exc:
    print(type(exc).__name__, exc)

# ---------------------------------------------------------------------------
section("ThreadingMixIn")
# ---------------------------------------------------------------------------
class Rendezvous(socketserver.StreamRequestHandler):
    """Needs every client at once: only concurrent handling can pass."""

    def handle(self):
        index = self.rfile.readline().strip()
        self.server.barrier.wait(TIMEOUT)
        self.server.names.add(threading.current_thread().name)
        self.wfile.write(b"ok:" + index)


class RendezvousServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self, *args, clients):
        self.barrier = threading.Barrier(clients)
        self.names = set()
        super().__init__(*args)


def concurrent_clients(server, clients, results):
    def one(i):
        with connect(server.server_address) as cli:
            cli.sendall(b"%d\n" % i)
            results[i] = recv_all(cli)

    threads = [threading.Thread(target=one, args=(i,)) for i in range(clients)]
    for t in threads:
        t.start()
    for t in threads:
        t.join(TIMEOUT)
        assert not t.is_alive()


with RendezvousServer(("127.0.0.1", 0), Rendezvous, clients=3) as srv:
    results = {}
    with serving(srv):
        concurrent_clients(srv, 3, results)
    print(sorted(results.items()))
    print(len(srv.names), threading.current_thread().name in srv.names)
    print("_threads" in vars(srv), type(srv._threads).__name__, len(srv._threads))

print(socketserver.ThreadingMixIn in socketserver.ThreadingTCPServer.__mro__[1:2])
print(issubclass(socketserver.ThreadingUDPServer, socketserver.UDPServer))


class Slow(socketserver.StreamRequestHandler):
    release = threading.Event()
    finished = []

    def handle(self):
        self.rfile.readline()
        Slow.release.wait(TIMEOUT)
        Slow.finished.append(threading.current_thread().daemon)
        self.wfile.write(b"slow\n")


class BlockingServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True


with BlockingServer(("127.0.0.1", 0), Slow) as srv:
    print(srv.daemon_threads, srv.block_on_close)
    with connect(srv.server_address) as cli:
        cli.sendall(b"go\n")
        srv.handle_request()  # starts the handler thread and returns
        threads = srv._threads
        print(type(threads).__name__, len(threads), threads[0].daemon)
        # server_close() joins the non-daemon handler thread
        timer = threading.Timer(0.2, Slow.release.set)
        timer.start()
    srv.server_close()
    timer.join()
    print(Slow.finished, len(srv._threads))
    print(srv.socket.fileno())


class DaemonServer(socketserver.ThreadingTCPServer):
    daemon_threads = True


Slow.release.clear()
Slow.finished.clear()
with DaemonServer(("127.0.0.1", 0), Slow) as srv:
    with connect(srv.server_address) as cli:
        cli.sendall(b"go\n")
        srv.handle_request()
        print(len(srv._threads))  # daemon threads are not tracked
        Slow.release.set()
        print(recv_all(cli), Slow.finished)


class NoBlock(socketserver.ThreadingTCPServer):
    block_on_close = False


Slow.release.clear()
Slow.finished.clear()
with NoBlock(("127.0.0.1", 0), Slow) as srv:
    with connect(srv.server_address) as cli:
        cli.sendall(b"go\n")
        srv.handle_request()
        print("_threads" in vars(srv), type(srv._threads).__name__)
        Slow.release.set()
        print(recv_all(cli))

# handler exceptions in threads go through handle_error(), and the request
# is always shut down
class Thrower(socketserver.StreamRequestHandler):
    def handle(self):
        raise LookupError("in thread")


class ThrowServer(socketserver.ThreadingTCPServer):
    def __init__(self, *args):
        self.errors = []
        self.shut = threading.Event()
        super().__init__(*args)

    def handle_error(self, request, client_address):
        self.errors.append(type(sys.exc_info()[1]).__name__)

    def shutdown_request(self, request):
        super().shutdown_request(request)
        self.shut.set()


with ThrowServer(("127.0.0.1", 0), Thrower) as srv:
    with connect(srv.server_address) as cli:
        srv.handle_request()
        print(recv_all(cli))
        print(srv.shut.wait(TIMEOUT))
    srv.server_close()
    print(srv.errors)

# ThreadingUDPServer: every datagram is answered
class UDPEcho(socketserver.DatagramRequestHandler):
    def handle(self):
        self.wfile.write(self.rfile.read()[::-1])


with socketserver.ThreadingUDPServer(("127.0.0.1", 0), UDPEcho) as usrv:
    with serving(usrv):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as cli:
            cli.settimeout(TIMEOUT)
            for word in (b"abc", b"xyz"):
                cli.sendto(word, usrv.server_address)
                print(cli.recvfrom(100)[0])

# ---------------------------------------------------------------------------
section("_Threads / _NoThreads")
# ---------------------------------------------------------------------------
class FakeThread:
    def __init__(self, name, daemon=False, alive=True):
        self.name, self.daemon, self.alive, self.joined = name, daemon, alive, 0

    def is_alive(self):
        return self.alive

    def join(self):
        self.joined += 1


ts = socketserver._Threads()
print(isinstance(ts, list), ts)
a, b, c = FakeThread("a"), FakeThread("b", alive=False), FakeThread("c", daemon=True)
ts.append(a)
ts.append(b)
ts.append(c)  # daemon: ignored
print([t.name for t in ts])
d = FakeThread("d")
ts.append(d)  # reaps b first
print([t.name for t in ts])
a.alive = False
ts.reap()
print([t.name for t in ts])
popped = ts.pop_all()
print([t.name for t in popped], ts, type(popped).__name__)
ts.append(a)
ts.append(d)
ts.join()
print(a.joined, d.joined, len(ts))
ts.join()
print(a.joined, d.joined)
none = socketserver._NoThreads()
print(none.append(a), none.join(), len(vars(none)))

# ---------------------------------------------------------------------------
section("http.server on top of socketserver")
# ---------------------------------------------------------------------------
print(issubclass(http.server.HTTPServer, socketserver.TCPServer))
print(issubclass(http.server.ThreadingHTTPServer, socketserver.ThreadingMixIn))
print(issubclass(http.server.BaseHTTPRequestHandler, socketserver.StreamRequestHandler))


class Hello(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"hello " + self.path.encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


for server_class in (http.server.HTTPServer, http.server.ThreadingHTTPServer):
    with server_class(("127.0.0.1", 0), Hello) as httpd:
        with serving(httpd):
            with connect(httpd.server_address) as cli:
                cli.sendall(b"GET /x HTTP/1.0\r\n\r\n")
                reply = recv_all(cli)
            print(server_class.__name__, reply.splitlines()[0], reply.endswith(b"hello /x"))

# ---------------------------------------------------------------------------
section("Unix domain sockets")
# ---------------------------------------------------------------------------
if hasattr(socket, "AF_UNIX"):
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "s.sock")
        with socketserver.ThreadingUnixStreamServer(path, Echo) as usrv:
            print(usrv.server_address == path)
            with serving(usrv):
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as cli:
                    cli.settimeout(TIMEOUT)
                    cli.connect(path)
                    cli.sendall(b"unix\n")
                    print(recv_all(cli))
else:
    print("no AF_UNIX")

# ---------------------------------------------------------------------------
section("ForkingMixIn")
# ---------------------------------------------------------------------------
if hasattr(os, "fork"):
    print([c.__name__ for c in socketserver.ForkingTCPServer.__mro__])
    print([c.__name__ for c in socketserver.ForkingUDPServer.__mro__])

    class Reaper(socketserver.ForkingMixIn, socketserver.TCPServer):
        pass

    r = Reaper(("127.0.0.1", 0), Echo)
    print(r.active_children, r.collect_children(), r.service_actions(), r.handle_timeout())
    r.server_close()
    r.active_children = set()
    print(r.collect_children(blocking=True), r.active_children)
    try:
        r.collect_children(True)
    except TypeError as exc:
        print(exc)

    with socketserver.ForkingTCPServer(("127.0.0.1", 0), Echo) as srv:
        with connect(srv.server_address) as cli:
            cli.sendall(b"forked\n")
            srv.handle_request()
            print(recv_all(cli))
            print(len(srv.active_children))
        srv.server_close()
        print(len(srv.active_children))
else:
    print("no fork")

print("socketserver_native_ok")
