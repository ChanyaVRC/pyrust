# Parity fixture for issue #3906 (U31):
# - socket.if_nameindex / if_nametoindex / if_indextoname
# - Windows socket.socket.ioctl + SIO_* / RCVALL_* constants
# - signal.set_wakeup_fd + wakeup byte delivery
# - Windows errno.WSA* constants + errno.errorcode reverse mapping
import _signal
import _socket
import errno
import os
import pathlib
import signal
import socket
import sys
import threading


def show(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as exc:  # noqa: BLE001
        print(label, "->", type(exc).__name__, exc)


def show_type(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as exc:  # noqa: BLE001
        print(label, "->", type(exc).__name__)


# 1. socket.if_nameindex / if_nametoindex / if_indextoname ---------------------
print("== socket if_*")
for name in ("if_nameindex", "if_nametoindex", "if_indextoname"):
    print(
        name,
        hasattr(socket, name),
        hasattr(_socket, name),
        getattr(socket, name) is getattr(_socket, name),
        name in socket.__all__,
        getattr(socket, name).__doc__.splitlines()[0],
    )

ni = socket.if_nameindex()
print(
    "if_nameindex shape:",
    type(ni).__name__,
    len(ni) > 0,
    all(
        isinstance(item, tuple)
        and len(item) == 2
        and type(item[0]) is int
        and item[0] > 0
        and type(item[1]) is str
        and len(item[1]) > 0
        for item in ni
    ),
)
idx0, name0 = ni[0]
print("roundtrip str:", socket.if_nametoindex(name0) == idx0)
print("roundtrip bytes:", socket.if_nametoindex(name0.encode()) == idx0)
print("roundtrip PathLike:", socket.if_nametoindex(pathlib.PurePath(name0)) == idx0)
print("roundtrip indextoname:", socket.if_indextoname(idx0) == name0)

show("if_nameindex(1)", lambda: socket.if_nameindex(1))
show("if_nametoindex()", lambda: socket.if_nametoindex())
show("if_nametoindex(123)", lambda: socket.if_nametoindex(123))
show("if_nametoindex(nul)", lambda: socket.if_nametoindex("a\x00b"))
show("if_nametoindex(missing)", lambda: socket.if_nametoindex("__nonexistent_iface_3906__"))
show("if_indextoname()", lambda: socket.if_indextoname())
show("if_indextoname('1')", lambda: socket.if_indextoname("1"))
show_type("if_indextoname(-1)", lambda: socket.if_indextoname(-1))
show_type("if_indextoname(2**32)", lambda: socket.if_indextoname(2**32))
show_type("if_indextoname(9999999)", lambda: socket.if_indextoname(9999999))


# 2. signal.set_wakeup_fd ------------------------------------------------------
print("== signal.set_wakeup_fd")
print("shared:", signal.set_wakeup_fd is _signal.set_wakeup_fd)
print("doc0:", signal.set_wakeup_fd.__doc__.splitlines()[0])
print("initial -1:", signal.set_wakeup_fd(-1))

r_sock, w_sock = socket.socketpair()
try:
    r_sock.setblocking(False)
    w_sock.setblocking(False)
    w_fd = w_sock.fileno()

    prev1 = signal.set_wakeup_fd(w_fd)
    prev2 = signal.set_wakeup_fd(w_fd, warn_on_full_buffer=False)
    print("register prevs:", prev1 == -1, prev2 == w_fd)

    # Custom signal handler receives signal AND wakeup socket receives 1 byte.
    handled = []
    old_term = signal.signal(signal.SIGTERM, lambda s, f: handled.append(s))
    try:
        signal.raise_signal(signal.SIGTERM)
        got = r_sock.recv(16)
        print("SIGTERM wakeup:", handled == [int(signal.SIGTERM)], got == bytes([int(signal.SIGTERM)]))
    finally:
        signal.signal(signal.SIGTERM, old_term)

    # Ignored signal does not write a wakeup byte.
    old_term = signal.signal(signal.SIGTERM, signal.SIG_IGN)
    try:
        signal.raise_signal(signal.SIGTERM)
        try:
            extra = r_sock.recv(16)
            print("SIG_IGN unexpected:", extra)
        except BlockingIOError:
            print("SIG_IGN no wakeup: ok")
    finally:
        signal.signal(signal.SIGTERM, old_term)

    # default_int_handler raises KeyboardInterrupt AND writes SIGINT byte.
    try:
        signal.raise_signal(signal.SIGINT)
    except KeyboardInterrupt:
        got_int = r_sock.recv(16)
        print("SIGINT wakeup:", got_int == bytes([int(signal.SIGINT)]))

    prev3 = signal.set_wakeup_fd(-1)
    print("reset prev matches:", prev3 == w_fd)
finally:
    signal.set_wakeup_fd(-1)
    r_sock.close()
    w_sock.close()

# Argument validation
show("set_wakeup_fd()", lambda: signal.set_wakeup_fd())
show("set_wakeup_fd(fd=-1)", lambda: signal.set_wakeup_fd(fd=-1))
show("set_wakeup_fd(-1, True)", lambda: signal.set_wakeup_fd(-1, True))
show("set_wakeup_fd(-1, bad=1)", lambda: signal.set_wakeup_fd(-1, bad=1))
show("set_wakeup_fd('1')", lambda: signal.set_wakeup_fd("1"))
show("set_wakeup_fd(2**100)", lambda: signal.set_wakeup_fd(2**100))

# Platform-specific fd validation
if sys.platform != "win32":
    br, bw = socket.socketpair()
    try:
        try:
            signal.set_wakeup_fd(bw.fileno())
        except ValueError as exc:
            print("blocking fd ValueError:", "must be in non-blocking mode" in str(exc))
    finally:
        signal.set_wakeup_fd(-1)
        br.close()
        bw.close()
    show("invalid fd 999999", lambda: signal.set_wakeup_fd(999999))
else:
    show_type("win invalid fd -2", lambda: signal.set_wakeup_fd(-2))
    show_type("win invalid fd 999999", lambda: signal.set_wakeup_fd(999999))
    pr, pw = os.pipe()
    try:
        old_p = signal.set_wakeup_fd(pw)
        old_h = signal.signal(signal.SIGTERM, lambda s, f: None)
        try:
            signal.raise_signal(signal.SIGTERM)
            print("win pipe wakeup:", old_p == -1, os.read(pr, 1) == bytes([int(signal.SIGTERM)]))
        finally:
            signal.signal(signal.SIGTERM, old_h)
            signal.set_wakeup_fd(-1)
    finally:
        os.close(pr)
        os.close(pw)

# Non-main thread rejection
thread_err = []


def worker():
    try:
        signal.set_wakeup_fd(-1)
    except Exception as exc:  # noqa: BLE001
        thread_err.append((type(exc).__name__, str(exc)))


t = threading.Thread(target=worker)
t.start()
t.join()
print("worker thread:", thread_err)


# 3. Platform-gated Windows WSA* errno & socket.ioctl --------------------------
print("== platform")
if sys.platform == "win32":
    expected_wsa = [
        ("WSABASEERR", 10000),
        ("WSAEINTR", 10004),
        ("WSAEBADF", 10009),
        ("WSAEACCES", 10013),
        ("WSAEFAULT", 10014),
        ("WSAEINVAL", 10022),
        ("WSAEMFILE", 10024),
        ("WSAEWOULDBLOCK", 10035),
        ("WSAEINPROGRESS", 10036),
        ("WSAEALREADY", 10037),
        ("WSAENOTSOCK", 10038),
        ("WSAEDESTADDRREQ", 10039),
        ("WSAEMSGSIZE", 10040),
        ("WSAEPROTOTYPE", 10041),
        ("WSAENOPROTOOPT", 10042),
        ("WSAEPROTONOSUPPORT", 10043),
        ("WSAESOCKTNOSUPPORT", 10044),
        ("WSAEOPNOTSUPP", 10045),
        ("WSAEPFNOSUPPORT", 10046),
        ("WSAEAFNOSUPPORT", 10047),
        ("WSAEADDRINUSE", 10048),
        ("WSAEADDRNOTAVAIL", 10049),
        ("WSAENETDOWN", 10050),
        ("WSAENETUNREACH", 10051),
        ("WSAENETRESET", 10052),
        ("WSAECONNABORTED", 10053),
        ("WSAECONNRESET", 10054),
        ("WSAENOBUFS", 10055),
        ("WSAEISCONN", 10056),
        ("WSAENOTCONN", 10057),
        ("WSAESHUTDOWN", 10058),
        ("WSAETOOMANYREFS", 10059),
        ("WSAETIMEDOUT", 10060),
        ("WSAECONNREFUSED", 10061),
        ("WSAELOOP", 10062),
        ("WSAENAMETOOLONG", 10063),
        ("WSAEHOSTDOWN", 10064),
        ("WSAEHOSTUNREACH", 10065),
        ("WSAENOTEMPTY", 10066),
        ("WSAEPROCLIM", 10067),
        ("WSAEUSERS", 10068),
        ("WSAEDQUOT", 10069),
        ("WSAESTALE", 10070),
        ("WSAEREMOTE", 10071),
        ("WSASYSNOTREADY", 10091),
        ("WSAVERNOTSUPPORTED", 10092),
        ("WSANOTINITIALISED", 10093),
        ("WSAEDISCON", 10101),
    ]
    wsa_names = sorted(k for k in vars(errno) if k.startswith("WSA"))
    print("wsa count:", len(wsa_names), len(expected_wsa))
    print(
        "wsa values & errorcode:",
        all(
            getattr(errno, name) == code and errno.errorcode[code] == name
            for name, code in expected_wsa
        ),
    )

    # SIO_* / RCVALL_* constants
    win_consts = [
        ("RCVALL_OFF", 0),
        ("RCVALL_ON", 1),
        ("RCVALL_SOCKETLEVELONLY", 2),
        ("RCVALL_MAX", 3),
        ("SIO_RCVALL", 2550136833),
        ("SIO_KEEPALIVE_VALS", 2550136836),
        ("SIO_LOOPBACK_FAST_PATH", 2550136848),
    ]
    print(
        "sio/rcvall consts:",
        all(
            getattr(socket, name) == val and name in socket.__all__
            for name, val in win_consts
        ),
    )

    # socket.ioctl
    print(
        "has ioctl:",
        hasattr(socket.socket, "ioctl"),
        hasattr(_socket.socket, "ioctl"),
        socket.socket.ioctl.__doc__.splitlines()[0],
    )
    s = socket.socket()
    print("ioctl keepalive tuple:", s.ioctl(socket.SIO_KEEPALIVE_VALS, (1, 10000, 1000)))
    print("ioctl keepalive list:", s.ioctl(socket.SIO_KEEPALIVE_VALS, [0, 1000, 1000]))
    print("ioctl loopback True:", s.ioctl(socket.SIO_LOOPBACK_FAST_PATH, True))
    print("ioctl loopback False:", s.ioctl(socket.SIO_LOOPBACK_FAST_PATH, False))
    show("ioctl()", lambda: s.ioctl())
    show("ioctl(1)", lambda: s.ioctl(1))
    show("ioctl(kw)", lambda: s.ioctl(cmd=1, option=2))
    show("ioctl(bad cmd)", lambda: s.ioctl(999999, 0))
    show("ioctl(cmd str)", lambda: s.ioctl("bad", 0))
    show("ioctl(ka non-seq)", lambda: s.ioctl(socket.SIO_KEEPALIVE_VALS, 1))
    show("ioctl(ka len 2)", lambda: s.ioctl(socket.SIO_KEEPALIVE_VALS, (1, 2)))
    show("ioctl(ka bad item)", lambda: s.ioctl(socket.SIO_KEEPALIVE_VALS, (1, "a", 3)))
    show("ioctl(lfp str)", lambda: s.ioctl(socket.SIO_LOOPBACK_FAST_PATH, "abc"))
    show("ioctl(rcvall str)", lambda: s.ioctl(socket.SIO_RCVALL, "bad"))
    show_type("ioctl(rcvall off unbound)", lambda: s.ioctl(socket.SIO_RCVALL, socket.RCVALL_OFF))

    # Connected socket ioctl
    c1, c2 = socket.socketpair()
    try:
        print("ioctl connected keepalive:", c1.ioctl(socket.SIO_KEEPALIVE_VALS, (1, 5000, 1000)))
    finally:
        c1.close()
        c2.close()

    s.close()
    show("ioctl closed bad cmd", lambda: s.ioctl(999999, 0))
    show_type("ioctl closed valid", lambda: s.ioctl(socket.SIO_KEEPALIVE_VALS, (1, 10000, 1000)))
else:
    print("unix no WSA:", not hasattr(errno, "WSAEWOULDBLOCK"))
    print("unix no ioctl:", not hasattr(socket.socket, "ioctl"))
