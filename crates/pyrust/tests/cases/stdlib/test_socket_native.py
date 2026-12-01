# Parity fixture for the native `socket` / `_socket` port (issue #3611).
# Everything is loopback-only (127.0.0.1, ephemeral ports) and prints only
# values that are deterministic on Linux and Windows.
import _socket
import enum
import io
import os
import re
import socket
import sys
import tempfile


def show(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as e:  # noqa: BLE001
        print(label, "->", type(e).__name__, e)


def show_type(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as e:  # noqa: BLE001
        print(label, "->", type(e).__name__)


def pair():
    srv = socket.create_server(("127.0.0.1", 0))
    cli = socket.create_connection(srv.getsockname(), timeout=5)
    conn, addr = srv.accept()
    srv.close()
    conn.settimeout(5)
    return cli, conn, addr


# 1. Enums -------------------------------------------------------------------
print("== enums")
print(repr(socket.AF_INET), str(socket.AF_INET), int(socket.AF_INET))
print(repr(socket.SOCK_STREAM), repr(socket.SOCK_DGRAM))
print(repr(socket.MSG_PEEK), repr(socket.AI_PASSIVE))
print(repr(socket.AI_PASSIVE | socket.AI_CANONNAME))
print(type(socket.AF_INET).__name__, socket.AF_INET.name, socket.AF_INET.value)
print(socket.AddressFamily.__module__, socket.SocketKind.__module__)
print(socket.MsgFlag.__module__, socket.AddressInfo.__module__)
print(issubclass(socket.AddressFamily, enum.IntEnum), issubclass(socket.SocketKind, enum.IntEnum))
print(issubclass(socket.MsgFlag, enum.IntFlag), issubclass(socket.AddressInfo, enum.IntFlag))
print(socket.AddressFamily(socket.AF_INET.value) is socket.AF_INET)
print(socket.AF_INET6 is socket.AddressFamily.AF_INET6, socket.AF_INET6 == _socket.AF_INET6)
print(type(_socket.AF_INET).__name__, type(socket.AF_UNSPEC).__name__)
print("AF_DECnet" in socket.AddressFamily.__members__)
print(socket.SocketKind(1) is socket.SOCK_STREAM, socket.MsgFlag(2) is socket.MSG_PEEK)
print(socket._intenum_converter(2, socket.AddressFamily), socket._intenum_converter(12345, socket.AddressFamily))
print(type(socket.SOL_SOCKET).__name__, type(socket.SO_REUSEADDR).__name__)
print((socket.SHUT_RD, socket.SHUT_WR, socket.SHUT_RDWR), socket.IPPROTO_TCP, socket.IPPROTO_UDP)

# 2. Module surface ------------------------------------------------------------
print("== surface")
print(socket.error is OSError, socket.timeout is TimeoutError)
print(repr(socket.gaierror), repr(socket.herror))
print(socket.gaierror.__mro__[1:3], socket.herror.__bases__)
print(socket.gaierror is _socket.gaierror, socket._socket is _socket)
print(repr(socket.SocketType), socket.SocketType is _socket.socket)
print(socket.socket.__mro__)
print(issubclass(socket.SocketIO, io.RawIOBase), socket.SocketIO.__module__)
print(type(socket._GLOBAL_DEFAULT_TIMEOUT).__name__, socket.has_ipv6)
print(socket._LOCALHOST, socket._LOCALHOST_V6, sorted(socket._blocking_errnos) == sorted({socket.EAGAIN, socket.EWOULDBLOCK}))
COMMON = {
    "fromfd", "getfqdn", "create_connection", "create_server", "has_dualstack_ipv6",
    "AddressFamily", "SocketKind", "socket", "SocketType", "socketpair", "error",
    "timeout", "gaierror", "herror", "getaddrinfo", "gethostname", "gethostbyname",
    "gethostbyname_ex", "gethostbyaddr", "getnameinfo", "getservbyname",
    "getservbyport", "getprotobyname", "getdefaulttimeout", "setdefaulttimeout",
    "htons", "htonl", "ntohs", "ntohl", "inet_aton", "inet_ntoa", "inet_pton",
    "inet_ntop", "dup", "close", "has_ipv6", "AF_INET", "AF_INET6", "SOCK_STREAM",
    "SOCK_DGRAM", "SOL_SOCKET", "SO_REUSEADDR", "IPPROTO_TCP", "TCP_NODELAY",
    "SHUT_RDWR", "AI_PASSIVE", "MSG_PEEK", "NI_NUMERICHOST", "SOMAXCONN",
    "INADDR_ANY", "INADDR_LOOPBACK",
}
print(socket.__all__[:7])
print(sorted({n for n in socket.__all__ if n in COMMON}))
print(all(hasattr(socket, n) for n in socket.__all__))
print("MsgFlag" in socket.__all__, "SocketIO" in socket.__all__, "_socket" in socket.__all__)
print(socket.INADDR_ANY, socket.INADDR_LOOPBACK, socket.NI_NUMERICHOST > 0, socket.SOMAXCONN > 0)
print(socket.create_connection.__doc__.splitlines()[0])
print(socket.socket.makefile.__doc__.splitlines()[0])
print(socket.getaddrinfo.__name__, socket.socket.__name__, socket.SocketIO.__name__)

# 3. Byte order and address conversion ----------------------------------------------
print("== convert")
print(socket.htons(1), socket.ntohs(socket.htons(0x1234)), socket.ntohl(socket.htonl(0x12345678)))
show("htons(-1)", lambda: socket.htons(-1))
show("htons(65536)", lambda: socket.htons(65536))
show("htons(1.5)", lambda: socket.htons(1.5))
show_type("htonl(-1)", lambda: socket.htonl(-1))
show_type("htonl(2**32)", lambda: socket.htonl(2**32))
show("htonl('x')", lambda: socket.htonl("x"))
show("inet_aton", lambda: socket.inet_aton("10.1"))
show("inet_aton bad", lambda: socket.inet_aton("1.2.3.4.5"))
show("inet_ntoa", lambda: socket.inet_ntoa(bytearray(b"\x7f\x00\x00\x01")))
show("inet_ntoa bad", lambda: socket.inet_ntoa(b"\x01"))
show("inet_pton v4", lambda: socket.inet_pton(socket.AF_INET, "192.0.2.33"))
show("inet_pton v6", lambda: socket.inet_pton(socket.AF_INET6, "::ffff:1.2.3.4"))
show("inet_pton bad", lambda: socket.inet_pton(socket.AF_INET, "1.2.3"))
show("inet_ntop v6", lambda: socket.inet_ntop(socket.AF_INET6, bytes(15) + b"\x01"))
show("inet_ntop len", lambda: socket.inet_ntop(socket.AF_INET, b"\x01\x02"))
show("inet_ntop family", lambda: socket.inet_ntop(1000, b"\x01\x02\x03\x04"))

# 4. Default timeout ---------------------------------------------------------------
print("== default timeout")
print(socket.getdefaulttimeout())
socket.setdefaulttimeout(2)
print(socket.getdefaulttimeout(), _socket.getdefaulttimeout())
with socket.socket() as s:
    print(s.gettimeout(), s.timeout, s.getblocking())
socket.setdefaulttimeout(None)
show("setdefaulttimeout(-1)", lambda: socket.setdefaulttimeout(-1))
show("setdefaulttimeout('x')", lambda: socket.setdefaulttimeout("x"))
show("setdefaulttimeout(nan)", lambda: socket.setdefaulttimeout(float("nan")))
print(socket.getdefaulttimeout())

# 5. Socket objects --------------------------------------------------------------
print("== socket objects")
s = socket.socket()
print(s.family, s.type, s.proto, repr(s.family), repr(s.type))
print(type(s.family).__name__, s.gettimeout(), s.getblocking())
s.settimeout(0.25)
print(s.gettimeout(), s.timeout, s.getblocking())
s.setblocking(False)
print(s.gettimeout(), s.getblocking())
s.setblocking(1)
print(s.gettimeout(), s.getblocking())
show("settimeout('x')", lambda: s.settimeout("x"))
show("settimeout(-1)", lambda: s.settimeout(-1))
show("recv(-1)", lambda: s.recv(-1))
show("recv()", lambda: s.recv())
show("recv(1, 2, 3)", lambda: s.recv(1, 2, 3))
show("recv(bufsize=1)", lambda: s.recv(bufsize=1))
show("send('str')", lambda: s.send("str"))
show("bind('x')", lambda: s.bind("x"))
show("bind(1-tuple)", lambda: s.bind(("127.0.0.1",)))
show("bind(port)", lambda: s.bind(("127.0.0.1", 70000)))
show("bind(host)", lambda: s.bind((1, 80)))
show("getstate", lambda: s.__getstate__())
show("sendto 1 arg", lambda: s.sendto(b"x"))
print(re.sub(r"fd=\d+", "fd=N", _socket.socket.__repr__(s)))
s.close()
print(s.fileno(), repr(s))
s.close()
show_type("recv closed", lambda: s.recv(1))
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as u:
    print(u.type, repr(u.type), u.proto)
print(u._closed, u.fileno())
show_type("socket(1000)", lambda: socket.socket(1000))
show("socket(family='x')", lambda: socket.socket(family="x"))


class MySock(socket.socket):
    pass


with MySock() as m:
    print(type(m).__name__, repr(m).startswith("<__main__.MySock fd="), isinstance(m, socket.SocketType))
print(re.sub(r"fd=-?\d+", "fd=N", repr(m)))

# 6. TCP loopback ----------------------------------------------------------------
print("== tcp")
srv = socket.create_server(("127.0.0.1", 0), backlog=5)
print(type(srv).__name__, srv.family, srv.type, srv.getsockname()[0])
print("laddr=" in repr(srv), "raddr=" in repr(srv))
cli = socket.create_connection(srv.getsockname(), timeout=5, source_address=("127.0.0.1", 0))
conn, addr = srv.accept()
print(type(conn).__name__, addr == cli.getsockname(), conn.getpeername() == cli.getsockname())
print(conn.family, conn.type, conn.gettimeout(), cli.gettimeout())
print("raddr=" in repr(conn))
conn.settimeout(5)
cli.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
print(bool(cli.getsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY)))
print(cli.getsockopt(socket.SOL_SOCKET, socket.SO_TYPE))
print(cli.send(b"abc"), cli.sendall(memoryview(b"defgh")))
buf = b""
while len(buf) < 8:
    buf += conn.recv(64)
print(buf)
cli.sendall(b"0123456789")
ba = bytearray(4)
n = conn.recv_into(ba)
got = bytes(ba[:n])
mv = memoryview(bytearray(16))
while len(got) < 10:
    k = conn.recv_into(mv, 10 - len(got))
    got += bytes(mv[:k])
print(got)
show("recv_into small", lambda: conn.recv_into(bytearray(2), 5))
show("recv_into bytes", lambda: conn.recv_into(b"xx"))
cli.sendall(b"peek")
print(conn.recv(4, socket.MSG_PEEK), conn.recv(4))
cli.sendall(b"rf")
data, frm = conn.recvfrom(2)
print(data)
cli.sendall(b"rfi")
rb = bytearray(8)
k, frm = conn.recvfrom_into(rb)
print(k, bytes(rb[:k]))
d = conn.dup()
print(type(d).__name__, d.family, d.type, d.gettimeout(), d.fileno() != conn.fileno())
d.sendall(b"from-dup")
print(cli.recv(64))
d.close()
conn.sendall(b"still")
print(cli.recv(64))
fd = conn.detach()
print(conn.fileno(), conn._closed, "[closed]" in repr(conn))
re_conn = socket.socket(fileno=fd)
print(re_conn.family, re_conn.type, re_conn.getpeername() == cli.getsockname())
ff = socket.fromfd(re_conn.fileno(), socket.AF_INET, socket.SOCK_STREAM)
ff.sendall(b"fromfd")
print(cli.recv(64))
ff.close()
cli.shutdown(socket.SHUT_WR)
print(re_conn.recv(16))
re_conn.close()
cli.close()
print(re_conn.fileno(), cli.fileno())
srv.close()

# 7. Timeouts and non-blocking mode --------------------------------------------------
print("== timeouts")
with socket.create_server(("127.0.0.1", 0)) as srv:
    srv.settimeout(0.05)
    try:
        srv.accept()
    except socket.timeout as e:
        print("accept:", type(e).__name__, e)
    srv.setblocking(False)
    try:
        srv.accept()
    except BlockingIOError:
        print("accept: BlockingIOError")
    srv.settimeout(None)
    cli = socket.create_connection(srv.getsockname())
    conn, _ = srv.accept()
    conn.settimeout(0.05)
    try:
        conn.recv(1)
    except TimeoutError as e:
        print("recv:", type(e).__name__, e)
    conn.setblocking(False)
    try:
        conn.recv(1)
    except BlockingIOError:
        print("recv: BlockingIOError")
    conn.close()
    cli.close()

# 8. UDP loopback -------------------------------------------------------------------
print("== udp")
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as a, \
        socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as b:
    a.bind(("127.0.0.1", 0))
    b.settimeout(5)
    a.settimeout(5)
    print(b.sendto(b"ping", a.getsockname()))
    data, sender = a.recvfrom(64)
    print(data, sender == b.getsockname())
    print(a.sendto(b"pong", 0, sender))
    rb = bytearray(16)
    k, frm = b.recvfrom_into(rb)
    print(k, bytes(rb[:k]), frm == a.getsockname())
    b.connect(a.getsockname())
    print(b.getpeername() == a.getsockname(), b.send(b"conn"))
    print(a.recv(64))
    show("sendto bad addr", lambda: a.sendto(b"x", "nope"))
    show("sendto 4 args", lambda: a.sendto(b"x", 0, 1, 2))

# 9. socketpair -------------------------------------------------------------------
print("== socketpair")
x, y = socket.socketpair()
print(type(x).__name__, type(y).__name__)
x.sendall(b"pair")
print(y.recv(16))
y.sendall(b"back")
print(x.recv(16))
x.close()
y.close()
if sys.platform == "win32":
    # The loopback fallback `Lib/socket.py` uses without `_socket.socketpair`
    # (on Linux `_socket.socketpair` is the OS call, AF_UNIX only).
    show("socketpair type", lambda: socket.socketpair(socket.AF_INET, socket.SOCK_DGRAM))
    show("socketpair proto", lambda: socket.socketpair(socket.AF_INET, socket.SOCK_STREAM, 6))
    show("socketpair family", lambda: socket.socketpair(12345))
    a6, b6 = socket.socketpair(socket.AF_INET)
    a6.sendall(b"inet")
    print(b6.recv(16))
    a6.close()
    b6.close()

print("== share / fromshare")
if hasattr(socket.socket, "share"):
    with socket.create_server(("127.0.0.1", 0)) as lst:
        info = lst.share(os.getpid())
        print(type(info).__name__, len(info), "fromshare" in socket.__all__)
        with socket.fromshare(info) as dup_lst:
            print(dup_lst.family, dup_lst.type, dup_lst.proto)
            print(dup_lst.getsockname() == lst.getsockname())
            with socket.create_connection(lst.getsockname(), timeout=5) as c:
                acc, _ = dup_lst.accept()
                c.sendall(b"shared")
                print(acc.recv(16))
                acc.close()
    show("fromshare size", lambda: socket.fromshare(b"xx"))
else:
    print("no share()", hasattr(socket, "fromshare"), "fromshare" in socket.__all__)

# 10. makefile ----------------------------------------------------------------------
print("== makefile binary")
cli, conn, _ = pair()
rf = conn.makefile("rb")
wf = cli.makefile("wb")
print(type(rf).__name__, type(wf).__name__, rf.mode, wf.mode)
print(rf.name == conn.fileno(), rf.readable(), rf.writable(), rf.seekable(), wf.writable())
print(re.sub(r"name=\d+", "name=N", repr(rf)), re.sub(r"name=\d+", "name=N", repr(wf)))
print(conn._io_refs, cli._io_refs)
print(wf.write(b"line one\nline two\n"), wf.write(bytearray(b"tail-without-newline")))
wf.flush()
print(rf.readline())
print(rf.peek(1)[:4], rf.read1(4))
print(rf.readline(3), rf.readline())
b4 = bytearray(4)
print(rf.readinto(b4), bytes(b4))
print(rf.read(4))
wf.writelines([b"a\n", b"b\n"])
wf.close()
print(wf.closed, cli._io_refs, cli.fileno() >= 0)
cli.close()
print(cli.fileno(), rf.read())
print(rf.read(), rf.readline())
show("wf.write closed", lambda: wf.write(b"x"))
show("wf.flush closed", lambda: wf.flush())
show("rf.write", lambda: rf.write(b"x"))
show("rf.seek", lambda: rf.seek(0))
show("rf.tell", lambda: rf.tell())
show("rf.truncate", lambda: rf.truncate())
rf.close()
print(rf.closed, conn._io_refs)
show("rf.read closed", lambda: rf.read())
show("rf.readline closed", lambda: rf.readline())
conn.close()

print("== makefile deferred close")
cli, conn, _ = pair()
rf = conn.makefile("rb")
conn.close()
print(conn._closed, conn._io_refs, conn.fileno() >= 0, "[closed]" in repr(conn))
cli.sendall(b"after close\n")
print(rf.readline())
rf.close()
print(conn._io_refs, conn.fileno())
cli.close()

print("== makefile garbage collection")
cli, conn, _ = pair()
rf = conn.makefile("rb")
conn.close()
print(conn._io_refs, conn.fileno() >= 0)
del rf
print(conn._io_refs, conn.fileno())
wf = cli.makefile("wb")
wf.write(b"flushed by the finalizer")
cli.close()
del wf
print(cli.fileno())

print("== makefile rwb")
cli, conn, _ = pair()
rw = conn.makefile("rwb")
print(type(rw).__name__, rw.readable(), rw.writable(), rw.seekable(), rw.closed)
show_type("rw.fileno", lambda: rw.fileno())
cli.sendall(b"hello rw\nmore")
print(rw.readline(), rw.read(4))
print(rw.write(b"reply\n"))
rw.flush()
print(cli.recv(64))
rw.close()
print(rw.closed, conn._io_refs)
conn.close()
cli.close()

print("== makefile unbuffered")
cli, conn, _ = pair()
raw = conn.makefile("rwb", buffering=0)
print(type(raw).__name__, raw.mode, raw.readable(), raw.writable(), raw.seekable())
print(raw.name == conn.fileno(), raw.fileno() == conn.fileno(), raw.closed, raw.isatty())
cli.sendall(b"raw-data\nnext\n")
b8 = bytearray(8)
print(raw.readinto(b8), bytes(b8))
print(raw.readline(), raw.read(2))
print(raw.write(b"raw-reply"))
print(cli.recv(64))
show("raw.seek", lambda: raw.seek(0))
show("raw.tell", lambda: raw.tell())
raw.close()
raw.close()
print(raw.closed, raw.name, conn._io_refs)
show("raw.readable closed", lambda: raw.readable())
show("raw.readinto closed", lambda: raw.readinto(bytearray(1)))
show("raw.fileno closed", lambda: raw.fileno())
conn.close()
cli.close()

print("== SocketIO direct")
cli, conn, _ = pair()
sio = socket.SocketIO(conn, "r")
print(sio.mode, sio.readable(), sio.writable(), conn._io_refs)
show("SocketIO.write ro", lambda: sio.write(b"x"))
show("SocketIO bad mode", lambda: socket.SocketIO(conn, "x"))
cli.sendall(b"abc")
print(sio.read(3))
cli.close()
print(sio.read(), sio.readall())
sio.close()
print(conn._io_refs)
conn.close()

print("== makefile text")
cli, conn, _ = pair()
tr = conn.makefile("r", encoding="utf-8")
tw = cli.makefile("w", encoding="utf-8", newline="\n")
print(type(tr).__name__, tr.mode, tw.mode, tr.encoding, tr.errors, tw.line_buffering)
print(type(tr.buffer).__name__, type(tw.buffer).__name__)
print(tw.write("h\xe9llo w\xf6rld\nsecond\n"), tw.write("third"))
tw.flush()
print(ascii(tr.readline()), ascii(tr.readline()))
tw.close()
cli.close()
print(ascii(tr.read()))
tr.close()
print(tr.closed, conn._io_refs)
conn.close()

cli, conn, _ = pair()
tw = cli.makefile("w", buffering=1, encoding="utf-8")
print(tw.line_buffering, type(tw.buffer).__name__)
tw.write("a\nb\n")
tw.flush()
rb = conn.makefile("rb")
print(rb.readline(), rb.readline())
tw.close()
rb.close()
cli.close()
conn.close()

cli, conn, _ = pair()
rw = conn.makefile("rw", encoding="ascii", newline="")
cli.sendall(b"x\r\ny\rz\n")
cli.shutdown(socket.SHUT_WR)
print([line for line in rw])
rw.write("ok\n")
rw.flush()
print(cli.recv(16))
rw.close()
conn.close()
cli.close()

cli, conn, _ = pair()
show("makefile bad mode", lambda: conn.makefile("x"))
show("makefile unbuffered text", lambda: conn.makefile("r", buffering=0))
print(conn._io_refs)
conn.close()
cli.close()

# 11. sendfile ----------------------------------------------------------------------
print("== sendfile")
cli, conn, _ = pair()
payload = bytes(range(256)) * 80
src = io.BytesIO(payload)
print(cli.sendfile(src), src.tell())
got = b""
while len(got) < len(payload):
    got += conn.recv(65536)
print(got == payload)
src = io.BytesIO(payload)
print(cli.sendfile(src, 100, 50), src.tell())
got = b""
while len(got) < 50:
    got += conn.recv(64)
print(got == payload[100:150])
with tempfile.TemporaryFile() as tf:
    tf.write(b"temp-file-data" * 100)
    tf.seek(0)
    print(cli.sendfile(tf, 14, 28), tf.tell())
got = b""
while len(got) < 28:
    got += conn.recv(64)
print(got)
print(cli._sendfile_use_send(io.BytesIO(b"direct"), 0, None))
print(conn.recv(16))
show("sendfile count 0", lambda: cli.sendfile(io.BytesIO(b"x"), 0, 0))
show("sendfile count str", lambda: cli.sendfile(io.BytesIO(b"x"), 0, "1"))
with tempfile.TemporaryFile("w+") as tf:
    show("sendfile text", lambda: cli.sendfile(tf))
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as u:
    show("sendfile dgram", lambda: u.sendfile(io.BytesIO(b"x")))
cli.setblocking(False)
show("sendfile nonblocking", lambda: cli.sendfile(io.BytesIO(b"x")))
print(issubclass(socket._GiveupOnSendfile, Exception), socket._GiveupOnSendfile.__module__)
cli.close()
conn.close()

# 12. Name resolution (numeric / loopback only) ------------------------------------
print("== resolution")
for res in socket.getaddrinfo("127.0.0.1", 80, socket.AF_INET, socket.SOCK_STREAM):
    print(repr(res[0]), repr(res[1]), res[3], res[4])
for res in socket.getaddrinfo(None, 0, socket.AF_INET, socket.SOCK_STREAM, 0, socket.AI_PASSIVE):
    print(repr(res[0]), repr(res[1]), res[4])
print(socket.getaddrinfo("127.0.0.1", "http", socket.AF_INET, socket.SOCK_STREAM)[0][4])
print(socket.getaddrinfo(b"127.0.0.1", b"8080", socket.AF_INET, socket.SOCK_DGRAM)[0][4])
print(socket.getaddrinfo(host="127.0.0.1", port=1, family=socket.AF_INET, type=socket.SOCK_STREAM)[0][4])
print(_socket.getaddrinfo("127.0.0.1", 80, socket.AF_INET, socket.SOCK_STREAM)[0][:2])
show("getaddrinfo port float", lambda: socket.getaddrinfo("127.0.0.1", 80.5))
show("getaddrinfo host int", lambda: socket.getaddrinfo(1, 80))
try:
    socket.getaddrinfo("not-numeric", 80, socket.AF_INET, socket.SOCK_STREAM, 0, socket.AI_NUMERICHOST)
except socket.gaierror as e:
    print("gaierror", isinstance(e, OSError), type(e.errno).__name__, type(e.strerror).__name__, len(e.args))
print(socket.gethostbyname("127.0.0.1"), socket.gethostbyname(""))
print(socket.gethostbyname_ex("127.0.0.1"))
print(socket.getnameinfo(("127.0.0.1", 80), socket.NI_NUMERICHOST | socket.NI_NUMERICSERV))
show("getnameinfo list", lambda: socket.getnameinfo(["127.0.0.1", 80], 0))
show("getnameinfo short", lambda: socket.getnameinfo(("127.0.0.1",), 0))
print(socket.getservbyname("http", "tcp"), socket.getservbyport(80, "tcp"), socket.getprotobyname("tcp"))
show("getservbyname bad", lambda: socket.getservbyname("no-such-service-x", "tcp"))
show("getservbyport bad", lambda: socket.getservbyport(70000))
show("getprotobyname bad", lambda: socket.getprotobyname("no-such-proto"))
print(type(socket.gethostname()).__name__, type(socket.getfqdn(" 127.0.0.1 ")).__name__)

# 13. create_server / create_connection options ------------------------------------
print("== create_server")
show("dualstack on AF_INET", lambda: socket.create_server(("127.0.0.1", 0), dualstack_ipv6=True))
print(type(socket.has_dualstack_ipv6()).__name__)
with socket.create_server(("127.0.0.1", 0), family=socket.AF_INET, backlog=0) as srv:
    print(srv.family, srv.type, srv.getblocking())
    with socket.create_connection(srv.getsockname(), all_errors=True) as c:
        a, _ = srv.accept()
        print(c.getpeername() == srv.getsockname())
        a.close()
try:
    socket.create_server(("127.0.0.1", 0), family=socket.AF_INET).close()
    blocker = socket.create_server(("127.0.0.1", 0))
    with socket.socket() as dup_bind:
        try:
            dup_bind.bind(blocker.getsockname())
        except OSError as e:
            print("bind in use:", type(e).__name__)
    blocker.close()
except OSError as e:
    print("unexpected", type(e).__name__)
show("create_connection bad addr", lambda: socket.create_connection(("127.0.0.1",)))
print("done")
