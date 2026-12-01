"""CPython 3.12.3 parity for the native `http.client` port (issue #3612).

Everything network-facing runs over loopback (`127.0.0.1`, ephemeral ports)
or over in-memory fake sockets, so the output is deterministic.
"""

import email.message
import http
import http.client as hc
import http.server as hs
import io
import socket
import sys
import threading


def show(label, func, *args, **kwargs):
    """Print the result of `func(*args, **kwargs)`, or the exception."""
    try:
        result = func(*args, **kwargs)
    except Exception as exc:  # noqa: BLE001 - parity output
        print(label, "->", type(exc).__name__, ascii(str(exc)))
        return None
    print(label, "=", ascii(result))
    return result


# ---------------------------------------------------------------------------
# 1. Module surface
# ---------------------------------------------------------------------------
print("all:", hc.__all__)
print("ports:", hc.HTTP_PORT, hc.HTTPS_PORT, hc._MAXLINE, hc._MAXHEADERS)
print("states:", hc._UNKNOWN, hc._CS_IDLE, hc._CS_REQ_STARTED, hc._CS_REQ_SENT)
print("namespace:", [k for k in vars(hc) if not k.startswith("__")])
print("expecting body:", sorted(hc._METHODS_EXPECTING_BODY))
print("imports:", hc.email is sys.modules["email"], hc.http is http, hc.io is io,
      hc.socket is socket, hc.sys is sys, hc.urlsplit.__name__,
      hc.collections.abc.Iterable.__name__, hc.errno.__name__, hc.re.__name__)
print("ssl:", hc.ssl is sys.modules["ssl"])
print("modules:", [m for m in ("email.parser", "email.message", "collections.abc",
                               "urllib.parse", "ssl") if m in sys.modules])
print("responses:", len(hc.responses), hc.responses[200], hc.responses[404],
      hc.responses[418], hc.responses[http.HTTPStatus.NOT_FOUND])
print("responses keys are members:",
      all(type(k) is http.HTTPStatus for k in hc.responses),
      list(hc.responses)[:3])
statuses = [name for name in http.HTTPStatus.__members__]
print("status constants:", len(statuses),
      all(getattr(hc, name) is http.HTTPStatus[name] for name in statuses))
print("status samples:", hc.OK, hc.NOT_FOUND, hc.CONTINUE, repr(hc.IM_A_TEAPOT))
print("error alias:", hc.error is hc.HTTPException)
print("doc head:", hc.__doc__.splitlines()[0])
print("https doc:", hc.HTTPSConnection.__doc__)
print("class docs:", hc.HTTPResponse.__doc__, hc.HTTPConnection.__doc__,
      hc.HTTPMessage.__doc__, hc.HTTPException.__doc__)
print("module names:", hc.HTTPResponse.__module__, hc.HTTPConnection.__module__,
      hc.RemoteDisconnected.__module__, hc.HTTPMessage.__qualname__)
print("connection attrs:", hc.HTTPConnection._http_vsn,
      hc.HTTPConnection._http_vsn_str, hc.HTTPConnection.default_port,
      hc.HTTPConnection.auto_open, hc.HTTPConnection.debuglevel,
      hc.HTTPConnection.response_class is hc.HTTPResponse,
      hc.HTTPSConnection.default_port)

# ---------------------------------------------------------------------------
# 2. Exception hierarchy
# ---------------------------------------------------------------------------
for cls in (hc.HTTPException, hc.NotConnected, hc.InvalidURL, hc.UnknownProtocol,
            hc.UnknownTransferEncoding, hc.UnimplementedFileMode,
            hc.IncompleteRead, hc.ImproperConnectionState, hc.CannotSendRequest,
            hc.CannotSendHeader, hc.ResponseNotReady, hc.BadStatusLine,
            hc.LineTooLong, hc.RemoteDisconnected):
    print("mro", cls.__name__, [c.__name__ for c in cls.__mro__])
print("subclass checks:",
      issubclass(hc.RemoteDisconnected, ConnectionResetError),
      issubclass(hc.RemoteDisconnected, ConnectionError),
      issubclass(hc.RemoteDisconnected, OSError),
      issubclass(hc.RemoteDisconnected, hc.BadStatusLine),
      issubclass(hc.RemoteDisconnected, hc.HTTPException),
      issubclass(hc.LineTooLong, hc.HTTPException),
      issubclass(hc.HTTPMessage, email.message.Message),
      issubclass(hc.HTTPResponse, io.BufferedIOBase),
      issubclass(hc.HTTPResponse, io.IOBase),
      issubclass(hc.HTTPSConnection, hc.HTTPConnection))

ir = hc.IncompleteRead(b"abc", 5)
print("IncompleteRead:", ir.args, ir.partial, ir.expected, repr(ir), str(ir))
ir2 = hc.IncompleteRead(b"ab")
print("IncompleteRead no expected:", ir2.args, ir2.expected, repr(ir2), str(ir2))
print("IncompleteRead kw:", repr(hc.IncompleteRead(partial=b"x", expected=0)))


class MyIncomplete(hc.IncompleteRead):
    pass


print("IncompleteRead subclass:", repr(MyIncomplete(b"xyz", 1)), str(MyIncomplete(b"")))
show("IncompleteRead()", hc.IncompleteRead)
up = hc.UnknownProtocol("HTTP/9.9")
print("UnknownProtocol:", up.args, up.version, str(up))
for line in ("GARBAGE", "", None, 0):
    bsl = hc.BadStatusLine(line)
    print("BadStatusLine:", ascii(bsl.args), ascii(bsl.line), ascii(str(bsl)))
ltl = hc.LineTooLong("header line")
print("LineTooLong:", ltl.args, str(ltl))
rd = hc.RemoteDisconnected("Remote end closed connection without response")
print("RemoteDisconnected:", rd.args, ascii(rd.line), str(rd), rd.errno, rd.strerror)
rd2 = hc.RemoteDisconnected(104, "reset")
print("RemoteDisconnected errno:", rd2.args, rd2.errno, rd2.strerror, str(rd2))
rd3 = hc.RemoteDisconnected()
print("RemoteDisconnected empty:", rd3.args, ascii(rd3.line), ascii(str(rd3)))
print("plain exceptions:", hc.NotConnected("x").args, str(hc.InvalidURL("bad")),
      hc.CannotSendRequest("Idle").args, str(hc.ResponseNotReady()))
try:
    raise hc.RemoteDisconnected("gone")
except ConnectionResetError as exc:
    print("caught as ConnectionResetError:", type(exc).__name__, exc)

# ---------------------------------------------------------------------------
# 3. parse_headers / HTTPMessage / header helpers
# ---------------------------------------------------------------------------
raw = io.BytesIO(
    b"Content-Type: text/html; charset=ISO-8859-1\r\n"
    b"Set-Cookie: a=1\r\n"
    b"set-cookie: b=2\r\n"
    b"X-Folded: first\r\n"
    b"  second\r\n"
    b"\tthird\r\n"
    b"X-Empty:\r\n"
    b"X-Latin: caf\xe9\r\n"
    b"\r\n"
    b"BODY"
)
msg = hc.parse_headers(raw)
print("msg type:", type(msg).__name__, isinstance(msg, email.message.Message))
print("msg keys:", msg.keys())
print("msg items:", ascii(msg.items()))
print("msg get:", msg["content-type"], msg.get("missing"), msg.get("missing", "d"))
print("msg get_all:", msg.get_all("SET-COOKIE"), msg.get_all("nope"))
print("msg folded:", ascii(msg["x-folded"]), ascii(msg["x-empty"]), ascii(msg["x-latin"]))
print("msg content:", msg.get_content_type(), msg.get_content_charset(),
      msg.get_param("charset"), ascii(msg.get_payload()))
print("msg len/contains:", len(msg), "set-cookie" in msg, "absent" in msg)
print("msg as_string:", ascii(msg.as_string()))
print("rest of stream:", raw.read())
print("getallmatchingheaders:", msg.getallmatchingheaders("Set-Cookie"),
      msg.getallmatchingheaders("x-folded"), msg.getallmatchingheaders("nothing"))
fake_keys = hc.HTTPMessage()
fake_keys["X-A:1"] = "v"
print("getallmatchingheaders colon key:", fake_keys.getallmatchingheaders("x-a"))
show("getallmatchingheaders bad", msg.getallmatchingheaders, 5)

# Defective headers end up in the payload, as with CPython's email parser.
odd = hc.parse_headers(io.BytesIO(b"A: 1\r\nno colon here\r\nB: 2\r\n\r\n"))
print("odd keys:", odd.keys(), ascii(odd.get_payload()),
      [type(d).__name__ for d in odd.defects])
print("lf only:", hc.parse_headers(io.BytesIO(b"A: 1\nB: 2\n\nrest")).items())
print("eof:", hc.parse_headers(io.BytesIO(b"A: 1\r\n")).items())
print("empty:", hc.parse_headers(io.BytesIO(b"")).items())


class MyMessage(hc.HTTPMessage):
    pass


custom = hc.parse_headers(io.BytesIO(b"X: y\r\n\r\n"), _class=MyMessage)
print("custom class:", type(custom).__name__, custom["x"])
custom2 = hc.parse_headers(io.BytesIO(b"X: y\r\n\r\n"), MyMessage)
print("custom positional:", type(custom2).__name__)

big = io.BytesIO(b"X-Big: " + b"a" * 70000 + b"\r\n\r\n")
show("line too long", hc.parse_headers, big)
exact = io.BytesIO(b"X: " + b"a" * (65536 - 5) + b"\r\n\r\n")
print("exact maxline ok:", len(hc.parse_headers(exact)["x"]))
show("100 headers", hc.parse_headers, io.BytesIO(b"X-H: 1\r\n" * 100 + b"\r\n"))
print("99 headers ok:", len(hc.parse_headers(io.BytesIO(b"X-H: 1\r\n" * 99 + b"\r\n"))))
print("read_headers:", hc._read_headers(io.BytesIO(b"A: 1\r\nB: 2\r\n\r\nbody")))
print("read_headers eof:", hc._read_headers(io.BytesIO(b"A: 1\r\n")))
print("parse_header_lines:", hc._parse_header_lines([b"A: 1\r\n", b"B: 2\r\n"]).items())
print("parse_header_lines class:",
      type(hc._parse_header_lines([b"A: 1\r\n"], MyMessage)).__name__)
show("parse_header_lines str", hc._parse_header_lines, ["A: 1\r\n"])
print("strip iface:", hc._strip_ipv6_iface(b"[fe80::1%eth0]"),
      hc._strip_ipv6_iface(b"[::1]"), hc._strip_ipv6_iface(b"host"))
show("strip iface assert", hc._strip_ipv6_iface, b"fe80::1%eth0")
print("encode:", hc._encode("caf\xe9"), hc._encode("abc", "body"))
try:
    hc._encode("x€y€z", "body")
except UnicodeEncodeError as exc:
    print("encode error:", ascii(str(exc)), exc.start, exc.end, exc.encoding,
          exc.__suppress_context__, exc.__cause__)
try:
    hc._encode("Ā" * 30)
except UnicodeEncodeError as exc:
    print("encode error default name:", ascii(exc.reason))
show("encode non-str", hc._encode, b"bytes")

print("section 1-3 ok")

# ---------------------------------------------------------------------------
# 4. HTTPResponse over an in-memory socket
# ---------------------------------------------------------------------------
class FakeStream(io.BytesIO):
    """A BytesIO with peek(), like the BufferedReader socket.makefile gives."""

    def peek(self, size=0):
        pos = self.tell()
        data = self.read(size if size > 0 else 8192)
        self.seek(pos)
        return data


class FakeSocket:
    def __init__(self, payload):
        self.payload = payload
        self.modes = []

    def makefile(self, mode="rb", buffering=None):
        self.modes.append(mode)
        return FakeStream(self.payload)


def response(payload, **kwargs):
    resp = hc.HTTPResponse(FakeSocket(payload), **kwargs)
    resp.begin()
    return resp


def state(resp):
    return (resp.version, resp.status, ascii(resp.reason), resp.chunked,
            resp.chunk_left, resp.length, resp.will_close, resp.isclosed())


sock = FakeSocket(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
fresh = hc.HTTPResponse(sock, method="GET")
print("fresh:", sock.modes, list(vars(fresh)), fresh.headers, fresh.msg,
      fresh.version, fresh.status, fresh.reason, fresh.chunked, fresh.will_close)
show("getheader before begin", fresh.getheader, "x")
show("getheaders before begin", fresh.getheaders)
show("geturl", fresh.geturl)
show("read before begin", hc.HTTPResponse(FakeSocket(b"x")).read)
fresh.begin()
print("after begin:", list(vars(fresh)), fresh.code, state(fresh))
fresh.begin()  # second call is a no-op
print("begin twice:", fresh.status)

body = b"line1\nline2\n1234567890"
cl = response(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\nX-Multi: one\r\n"
              b"X-Multi: two\r\nServer: fake\r\n\r\n" % len(body) + body + b"EXTRA",
              method="GET")
print("cl state:", state(cl))
print("cl headers:", cl.getheaders(), cl.getheader("x-multi"),
      cl.getheader("absent"), cl.getheader("absent", "dflt"),
      cl.getheader("absent", ["a", "b"]), cl.getheader("absent", 5),
      cl.info() is cl.headers is cl.msg, cl.getcode())
print("cl readline limit:", cl.readline(3), cl.readline(), cl.length)
print("cl peek:", cl.peek(4)[:4])
buf = bytearray(4)
print("cl readinto:", cl.readinto(buf), bytes(buf), cl.length)
print("cl read1:", cl.read1(3), cl.length)
print("cl read(100):", cl.read(100), cl.length, cl.isclosed())
print("cl read after:", cl.read(), cl.read(5), cl.read1(), cl.readline(),
      cl.readinto(bytearray(3)), cl.peek())
print("cl closed flag:", cl.closed, cl.fp)

whole = response(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhelloWORLD")
print("whole read:", whole.read(), whole.length, whole.isclosed(), whole.closed)

clip = response(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabcdef")
big_buf = bytearray(10)
print("readinto clipped:", clip.readinto(big_buf), bytes(big_buf), clip.length,
      clip.isclosed())
eof = response(b"HTTP/1.1 200 OK\r\n\r\nxy")
eof_buf = bytearray(5)
print("readinto until eof:", eof.readinto(eof_buf), bytes(eof_buf), eof.length,
      eof.readinto(eof_buf), eof.isclosed(), eof.readinto(bytearray(0)))
empty = response(b"HTTP/1.1 200 OK\r\n\r\n")
print("readinto empty buffer:", empty.readinto(bytearray(0)), empty.isclosed())

lines = response(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\na\nbb\nccc\ndd\nrest")
print("readlines:", lines.readlines())
lines2 = response(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\na\nbb\nccc\ndd\nrest")
print("readlines hint:", lines2.readlines(3), lines2.length)
lines3 = response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nx\ny\nz\nw\n")
print("iterate:", [line for line in lines3], iter(lines3) is lines3)

chunked_wire = (
    b"HTTP/1.1 200 OK\r\n"
    b"Transfer-Encoding: Chunked\r\n"
    b"Content-Length: 999\r\n"
    b"\r\n"
    b"5;ext=1;name=\"v\"\r\nHello\r\n"
    b"7\r\n, chunk\r\n"
    b"a\r\ned world!\n\r\n"
    b"6\r\nline2\n\r\n"
    b"0\r\n"
    b"X-Trailer: done\r\n"
    b"X-Other: 1\r\n"
    b"\r\n"
    b"GARBAGE"
)
ch = response(chunked_wire, method="GET")
print("chunked state:", state(ch))
print("chunked read(3):", ch.read(3), ch.chunk_left)
print("chunked read(4):", ch.read(4), ch.chunk_left)
buf = bytearray(8)
print("chunked readinto:", ch.readinto(buf), bytes(buf), ch.chunk_left)
print("chunked read1:", ch.read1(2), ch.chunk_left)
print("chunked peek:", ch.peek(1))
print("chunked readline:", ch.readline(), ch.readline(3))
print("chunked rest:", ch.read(), ch.chunk_left, ch.isclosed())
print("chunked after:", ch.read(), ch.read1(), ch.peek(), ch.readline())

ch2 = response(chunked_wire)
print("chunked readlines:", ch2.readlines())
ch3 = response(chunked_wire)
print("chunked read1 loop:", [ch3.read1() for _ in range(6)])
ch4 = response(chunked_wire)
out = []
while True:
    piece = bytearray(5)
    n = ch4.readinto(piece)
    if not n:
        break
    out.append(bytes(piece[:n]))
print("chunked readinto loop:", out)
ch5 = response(chunked_wire)
print("chunked read1(0):", ch5.read1(0), ch5.chunk_left)
print("chunked read(0):", ch5.read(0), ch5.chunk_left)

trunc = response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                 b"5\r\nHello\r\n8\r\nabc")
try:
    trunc.read()
except hc.IncompleteRead as exc:
    print("truncated chunk:", repr(exc), exc.partial, exc.expected,
          type(exc.__cause__).__name__, repr(exc.__cause__))
trunc2 = response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                  b"5\r\nHello\r\nzz\r\n")
try:
    trunc2.read()
except hc.IncompleteRead as exc:
    print("bad chunk size:", repr(exc), exc.partial,
          type(exc.__cause__).__name__, type(exc.__cause__.__context__).__name__,
          trunc2.isclosed())
trunc3 = response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                  b"5\r\nHel")
try:
    trunc3.readinto(bytearray(10))
except hc.IncompleteRead as exc:
    print("readinto truncated:", repr(exc), exc.partial,
          type(exc.__context__).__name__)
trunc4 = response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
show("chunked eof read1", trunc4.read1)
print("chunked eof peek:", response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked"
                                    b"\r\n\r\n").peek())
no_trailer = response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                      b"3\r\nabc\r\n0\r\n")
print("no trailer:", no_trailer.read(), no_trailer.isclosed())
long_chunk = response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                      + b"1" * 70000 + b"\r\n")
show("chunk size too long", long_chunk.read)
long_trailer = response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                        b"0\r\nX: " + b"t" * 70000 + b"\r\n\r\n")
show("trailer too long", long_trailer.read)
hex_chunk = response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                     b"0x3\r\nabc\r\n 2 \r\nde\r\n0\r\n\r\n")
print("hex prefix chunk:", hex_chunk.read())

inc = response(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort")
try:
    inc.read()
except hc.IncompleteRead as exc:
    print("incomplete:", repr(exc), str(exc), exc.partial, exc.expected,
          inc.isclosed())
inc2 = response(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort")
print("incomplete amt:", inc2.read(8), inc2.length, inc2.read(8), inc2.length,
      inc2.isclosed())

STATUS_CASES = [
    ("head", b"HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\nignored", {"method": "HEAD"}),
    ("204", b"HTTP/1.1 204 No Content\r\nContent-Length: 7\r\n\r\n", {}),
    ("304", b"HTTP/1.1 304 Not Modified\r\n\r\n", {}),
    ("101", b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: x\r\n\r\n", {}),
    ("http10", b"HTTP/1.0 200 OK\r\n\r\nuntil eof", {}),
    ("http09", b"HTTP/0.9 200 OK\r\nContent-Length: 2\r\n\r\nok", {}),
    ("http15", b"HTTP/1.5 200 OK\r\nContent-Length: 2\r\n\r\nok", {}),
    ("10 keep-alive", b"HTTP/1.0 200 OK\r\nKeep-Alive: timeout=5\r\n"
                      b"Content-Length: 2\r\n\r\nok", {}),
    ("10 connection keep-alive", b"HTTP/1.0 200 OK\r\nConnection: Keep-Alive\r\n"
                                 b"Content-Length: 2\r\n\r\nok", {}),
    ("10 proxy keep-alive", b"HTTP/1.0 200 OK\r\nProxy-Connection: keep-alive\r\n"
                            b"Content-Length: 2\r\n\r\nok", {}),
    ("11 close", b"HTTP/1.1 200 OK\r\nConnection: Close\r\nContent-Length: 2\r\n\r\nok", {}),
    ("11 no length", b"HTTP/1.1 200 OK\r\n\r\nuntil eof", {}),
    ("negative length", b"HTTP/1.1 200 OK\r\nContent-Length: -5\r\n\r\nabc", {}),
    ("bogus length", b"HTTP/1.1 200 OK\r\nContent-Length: 12abc\r\n\r\nabc", {}),
    ("spaced length", b"HTTP/1.1 200 OK\r\nContent-Length:  3 \r\n\r\nabcdef", {}),
    ("no reason", b"HTTP/1.1 200\r\nContent-Length: 2\r\n\r\nok", {}),
    ("long reason", b"HTTP/1.1 404 Not  Found  At All \r\nContent-Length: 0\r\n\r\n", {}),
    ("plus status", b"HTTP/1.1 +200 OK\r\nContent-Length: 0\r\n\r\n", {}),
    ("underscore status", b"HTTP/1.1 2_01 OK\r\nContent-Length: 0\r\n\r\n", {}),
    ("lf only", b"HTTP/1.1 200 OK\nContent-Length: 2\n\nok", {}),
    ("latin1 reason", b"HTTP/1.1 200 \xc7a va\r\nContent-Length: 0\r\n\r\n", {}),
    ("100 continue", b"HTTP/1.1 100 Continue\r\nX-Skip: 1\r\n\r\n"
                     b"HTTP/1.1 100 Continue\r\n\r\n"
                     b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok", {}),
]
for label, wire, kwargs in STATUS_CASES:
    try:
        resp = response(wire, **kwargs)
    except Exception as exc:  # noqa: BLE001
        print("status", label, "->", type(exc).__name__, ascii(exc.args))
        continue
    print("status", label, state(resp), resp.code, ascii(resp.read()),
          resp.getheaders())

ERROR_CASES = [
    ("empty", b""),
    ("garbage", b"GARBAGE\r\n\r\n"),
    ("icy", b"ICY 200 OK\r\n\r\n"),
    ("no status", b"HTTP/1.1\r\n\r\n"),
    ("alpha status", b"HTTP/1.1 abc OK\r\n\r\n"),
    ("low status", b"HTTP/1.1 99 Low\r\n\r\n"),
    ("high status", b"HTTP/1.1 1000 High\r\n\r\n"),
    ("http2", b"HTTP/2 200 OK\r\n\r\n"),
    ("http20", b"HTTP/2.0 200 OK\r\n\r\n"),
    ("long status", b"HTTP/1.1 200 " + b"x" * 70000 + b"\r\n\r\n"),
    ("long header", b"HTTP/1.1 200 OK\r\nX: " + b"y" * 70000 + b"\r\n\r\n"),
    ("too many headers", b"HTTP/1.1 200 OK\r\n" + b"X: 1\r\n" * 101 + b"\r\n"),
    ("long 100 header", b"HTTP/1.1 100 Continue\r\nX: " + b"y" * 70000 + b"\r\n\r\n"),
]
for label, wire in ERROR_CASES:
    resp = hc.HTTPResponse(FakeSocket(wire))
    try:
        resp.begin()
    except Exception as exc:  # noqa: BLE001
        ctx = type(exc.__context__).__name__ if exc.__context__ else None
        print("error", label, type(exc).__name__, ascii(exc.args)[:80], ctx,
              resp.fp is None)
    else:
        print("error", label, "no error", state(resp))

print("_read_status:", hc.HTTPResponse(FakeSocket(b"HTTP/1.1 200  OK  \r\n"))._read_status())
print("_read_status 2 parts:",
      hc.HTTPResponse(FakeSocket(b"HTTP/1.1 204\r\n"))._read_status())

# Closing and the io.IOBase defaults.
cr = response(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nabcd")
print("io flags:", cr.readable(), cr.writable(), cr.seekable(), cr.isatty(), cr.closed)
show("fileno", cr.fileno)
show("write", cr.write, b"x")
show("seek", cr.seek, 0)
show("tell", cr.tell)
show("truncate", cr.truncate)
show("detach", cr.detach)
show("writelines", cr.writelines, [b"x"])
ri1 = bytearray(2)
print("readinto1:", cr.readinto1(ri1), bytes(ri1))
with cr as entered:
    print("with:", entered is cr, cr.closed)
print("after with:", cr.closed, cr.isclosed(), cr.fp, "__IOBase_closed" in vars(cr))
cr.close()
show("flush closed", cr.flush)
show("enter closed", cr.__enter__)
show("isatty closed", cr.isatty)
print("read closed:", cr.read(), cr.readline(), cr.readinto(bytearray(1)))
cr2 = response(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nabcd")
cr2.flush()
cr2._close_conn()
print("close_conn:", cr2.fp, cr2.isclosed(), cr2.closed)
cr2.close()
print("close after close_conn:", cr2.closed)


class Recorder(FakeStream):
    log = []

    def close(self):
        Recorder.log.append("fp.close")
        super().close()

    def flush(self):
        Recorder.log.append("fp.flush")


class RecordingSocket(FakeSocket):
    def makefile(self, mode="rb", buffering=None):
        return Recorder(self.payload)


rr = hc.HTTPResponse(RecordingSocket(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"))
rr.begin()
rr.close()
print("close order:", Recorder.log)


class HookedResponse(hc.HTTPResponse):
    calls = []

    def _safe_read(self, amt):
        HookedResponse.calls.append(("_safe_read", amt))
        return super()._safe_read(amt)

    def _close_conn(self):
        HookedResponse.calls.append(("_close_conn",))
        super()._close_conn()

    def _check_close(self):
        HookedResponse.calls.append(("_check_close", self.version))
        return super()._check_close()

    def _read_status(self):
        version, status, reason = super()._read_status()
        HookedResponse.calls.append(("_read_status", version, status, reason))
        return version, status, reason


hooked = HookedResponse(FakeSocket(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked"
                                   b"\r\n\r\n3\r\nabc\r\n0\r\n\r\n"))
hooked.begin()
print("hooked read:", hooked.read(), HookedResponse.calls)

old_stdout = sys.stdout
captured = io.StringIO()
sys.stdout = captured
try:
    dbg = hc.HTTPResponse(FakeSocket(b"HTTP/1.1 100 Continue\r\nA: 1\r\n\r\n"
                                     b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n"
                                     b"X-Dbg: yes\r\n\r\nok"), debuglevel=1)
    dbg.begin()
finally:
    sys.stdout = old_stdout
print("debug output:", ascii(captured.getvalue()))

print("section 4 ok")

# ---------------------------------------------------------------------------
# 5. HTTPConnection over a capturing fake socket
# ---------------------------------------------------------------------------
class SharedStream:
    """One `makefile()` view of a fake socket's shared receive buffer."""

    def __init__(self, buf):
        self.buf = buf
        self.closed = False

    def read(self, n=-1):
        return self.buf.read(n)

    def read1(self, n=-1):
        return self.buf.read(n)

    def readline(self, limit=-1):
        return self.buf.readline(limit)

    def readinto(self, b):
        return self.buf.readinto(b)

    def peek(self, n=0):
        pos = self.buf.tell()
        data = self.buf.read(max(n, 1))
        self.buf.seek(pos)
        return data

    def flush(self):
        pass

    def close(self):
        self.closed = True


class CaptureSocket:
    def __init__(self, reply, address, timeout, source_address):
        self.recv_buf = io.BytesIO(reply)
        self.sent = []
        self.opts = []
        self.closed = False
        self.address = address
        self.timeout = timeout
        self.source_address = source_address

    def sendall(self, data):
        self.sent.append(memoryview(data).tobytes())

    def setsockopt(self, *args):
        self.opts.append(args)

    def makefile(self, mode="rb", buffering=None):
        return SharedStream(self.recv_buf)

    def close(self):
        self.closed = True

    def wire(self):
        return b"".join(self.sent)


OK_REPLY = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"


def make_conn(*args, reply=OK_REPLY, cls=hc.HTTPConnection, **kwargs):
    conn = cls(*args, **kwargs)
    socks = []

    def create(address, timeout=None, source_address=None):
        s = CaptureSocket(reply, address, timeout, source_address)
        socks.append(s)
        return s

    conn._create_connection = create
    return conn, socks


def sent(label, *args, method="GET", url="/", body=None, headers=None,
         reply=OK_REPLY, cls=hc.HTTPConnection, encode_chunked=False, **kwargs):
    conn, socks = make_conn(*args, reply=reply, cls=cls, **kwargs)
    try:
        if headers is None:
            conn.request(method, url, body, encode_chunked=encode_chunked)
        else:
            conn.request(method, url, body, headers, encode_chunked=encode_chunked)
    except Exception as exc:  # noqa: BLE001
        print("sent", label, "->", type(exc).__name__, ascii(str(exc)))
        return conn, socks
    print("sent", label, "=", socks[0].wire() if socks else None)
    return conn, socks


conn, socks = sent("default", "example.com")
print("connect args:", socks[0].address, socks[0].timeout is socket._GLOBAL_DEFAULT_TIMEOUT,
      socks[0].source_address, socks[0].opts == [(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)])
print("conn vars:", list(vars(conn)))
print("conn attrs:", conn.host, conn.port, conn.timeout is socket._GLOBAL_DEFAULT_TIMEOUT,
      conn.source_address, conn.blocksize, conn._method, conn._HTTPConnection__state,
      conn._buffer, conn._tunnel_host, conn._tunnel_headers, conn._raw_proxy_headers)
resp = conn.getresponse()
print("default response:", resp.status, resp.read(), conn._HTTPConnection__state,
      conn._HTTPConnection__response is resp, resp.isclosed())
sent("port", "example.com", 8080)
sent("port in host", "example.com:8081")
sent("ipv6", "[::1]:8080")
sent("ipv6 default port", "::1", 80)
sent("ipv6 zone", "fe80::1%eth0", 8080)
sent("idna host", "b\xfccher.example")
sent("absolute url", "proxy.example", 3128, url="http://other.example:81/path?q=1")
sent("absolute url zone", "proxy.example", url="http://[fe80::1%25eth0]:81/")
sent("absolute https url", "proxy.example", url="https://secure.example/x")
sent("empty url", "example.com", url="")
sent("custom headers", "example.com",
     headers={"Host": "custom.example", "accept-encoding": "gzip", "X-Int": 5,
              "X-Bytes": b"raw", "X-Status": http.HTTPStatus.OK, "X-Latin": "caf\xe9"})
sent("timeout/source", "example.com", timeout=3.5, source_address=("127.0.0.1", 0))

sent("post bytes", "example.com", method="POST", body=b"payload")
sent("post str", "example.com", method="POST", body="caf\xe9")
sent("post bytearray", "example.com", method="POST", body=bytearray(b"ba"))
sent("post memoryview", "example.com", method="POST", body=memoryview(b"mv"))
sent("post none", "example.com", method="POST")
sent("patch none", "example.com", method="patch")
sent("get none", "example.com", method="GET")
sent("put empty", "example.com", method="PUT", body=b"")
sent("post list", "example.com", method="POST", body=[b"ab", b"", b"cde"])
sent("post tuple", "example.com", method="POST", body=(b"x", bytearray(b"yz")))
sent("post generator", "example.com", method="POST",
     body=(part for part in [b"gen1", b"", b"gen22"]))
sent("post bytesio", "example.com", method="POST", body=io.BytesIO(b"file body"))
sent("post stringio", "example.com", method="POST", body=io.StringIO("text caf\xe9"))
sent("post blocksize", "example.com", method="POST", body=io.BytesIO(b"0123456789"),
     blocksize=4)
sent("explicit length", "example.com", method="POST", body=[b"a", b"b"],
     headers={"Content-Length": "2"})
sent("explicit te", "example.com", method="POST", body=[b"a", b"bc"],
     headers={"Transfer-Encoding": "chunked"}, encode_chunked=True)
sent("explicit te no encode", "example.com", method="POST", body=[b"a", b"bc"],
     headers={"Transfer-Encoding": "chunked"})
sent("encode_chunked ignored", "example.com", method="POST", body=b"abc",
     encode_chunked=True)
sent("non-latin1 body", "example.com", method="POST", body="€")
sent("non-ascii url", "example.com", url="/caf\xe9")
sent("bad body type", "example.com", method="POST", body=5)


class Readable:
    def __init__(self, chunks):
        self.chunks = list(chunks)
        self.sizes = []

    def read(self, size):
        self.sizes.append(size)
        return self.chunks.pop(0) if self.chunks else b""


reader = Readable([b"r1", b"r2"])
sent("custom readable", "example.com", method="POST", body=reader, blocksize=7)
print("readable sizes:", reader.sizes)


class Conn10(hc.HTTPConnection):
    _http_vsn = 10
    _http_vsn_str = "HTTP/1.0"


sent("http/1.0", "example.com", method="POST", body=[b"a", b"b"], cls=Conn10)

# Manual putrequest / putheader / endheaders.
conn, socks = make_conn("example.com")
conn.putrequest("POST", "/manual", skip_host=True, skip_accept_encoding=True)
conn.putheader("X-Multi", "a", b"b", 3)
conn.putheader(b"X-Bytes-Name", "v")
conn.putheader("X-Folded", "line1\r\n line2")
conn.putheader("X-None")
print("buffer:", conn._buffer, conn._HTTPConnection__state)
conn.endheaders(b"body!")
print("manual:", socks[0].wire(), conn._buffer, conn._HTTPConnection__state)
show("endheaders twice", conn.endheaders)
show("putheader after endheaders", conn.putheader, "X", "1")
show("putrequest while sent", conn.putrequest, "GET", "/")
print("manual response:", conn.getresponse().read())
show("getresponse again", conn.getresponse)

conn, socks = make_conn("example.com")
show("putheader before putrequest", conn.putheader, "X", "1")
show("getresponse before request", conn.getresponse)
show("endheaders before putrequest", conn.endheaders)
conn.putrequest("GET", "/")
for bad_name in ("Bad:Header", " Leading", "Bad\r\nHeader", "", "\tTab", "X\nY",
                 b"Bytes:Colon"):
    show("bad header name " + ascii(bad_name), conn.putheader, bad_name, "v")
for bad_value in ("a\r\nInjected: 1", "a\nb", "a\rb", "trailing\n", "a\r\n",
                  b"a\r\nb"):
    show("bad header value " + ascii(bad_value), conn.putheader, "X", bad_value)
for ok_value in ("a\r\n\tb", "a\n b", "a\r\n b"):
    show("ok header value " + ascii(ok_value), conn.putheader, "X", ok_value)
show("header int name", conn.putheader, 5, "v")
show("header value list", conn.putheader, "X", ["v"])
show("non-ascii header name", conn.putheader, "X-\xe9", "v")
show("non-latin1 header value", conn.putheader, "X", "€")
conn.close()
print("closed state:", conn._HTTPConnection__state, conn.sock, conn._buffer)

conn, socks = make_conn("example.com")
for bad_url in ("/a b", "/a\r\nb", "/a\x00", "/a\x7f", "/\x1f"):
    show("bad url " + ascii(bad_url), conn.putrequest, "GET", bad_url)
    conn.close()
for bad_method in ("G\r\nET", "GET\x00", "G\x1fT"):
    show("bad method " + ascii(bad_method), conn.putrequest, bad_method, "/")
    conn.close()
show("method with space and del", conn.putrequest, "G T\x7f", "/")
print("method buffer:", conn._buffer)
conn.close()
show("bytes url", conn.putrequest, "GET", b"/x")
conn.close()

# Keep-alive bookkeeping on one fake socket.
two = (b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\none"
       b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\ntwo")
conn, socks = make_conn("example.com", reply=two)
conn.request("GET", "/1")
first = conn.getresponse()
print("keep-alive first:", first.will_close, conn.sock is socks[0],
      conn._HTTPConnection__response is first)
conn.request("GET", "/2")
show("getresponse with unread prior", conn.getresponse)
print("first body:", first.read(), first.isclosed())
second = conn.getresponse()
print("keep-alive second:", second.read(), len(socks), socks[0].wire().count(b"GET"))
conn.close()
print("after close:", socks[0].closed, conn.sock, conn._HTTPConnection__response)
conn.close()

closing = b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok"
conn, socks = make_conn("example.com", reply=closing)
conn.request("GET", "/")
resp = conn.getresponse()
print("will_close:", resp.will_close, conn.sock, socks[0].closed,
      conn._HTTPConnection__response, resp.read())
conn.request("GET", "/again")
print("reconnected:", len(socks), conn.sock is socks[1])

conn, socks = make_conn("example.com", reply=b"")
conn.request("GET", "/")
try:
    conn.getresponse()
except hc.RemoteDisconnected as exc:
    print("remote disconnected:", exc.args, conn.sock, socks[0].closed,
          conn._HTTPConnection__state)

conn, socks = make_conn("example.com", reply=b"NOT HTTP\r\n")
conn.request("GET", "/")
show("bad status", conn.getresponse)
print("bad status state:", conn.sock is socks[0], conn._HTTPConnection__state)


class MyResponse(hc.HTTPResponse):
    created = []

    def __init__(self, sock, *args, **kwargs):
        MyResponse.created.append((args, sorted(kwargs.items())))
        super().__init__(sock, *args, **kwargs)


class MyConn(hc.HTTPConnection):
    response_class = MyResponse


conn, socks = make_conn("example.com", cls=MyConn)
conn.request("HEAD", "/")
resp = conn.getresponse()
print("response_class:", type(resp).__name__, MyResponse.created, resp.read())
conn.close()  # the HEAD response left its body unread on the socket
conn.set_debuglevel(1)
old_stdout = sys.stdout
captured = io.StringIO()
sys.stdout = captured
try:
    conn.request("POST", "/dbg", [b"x", b""])
    conn.getresponse().read()
finally:
    sys.stdout = old_stdout
print("debug send:", ascii(captured.getvalue()))
print("debuglevel response:", MyResponse.created[-1])

conn = hc.HTTPConnection("example.com")
conn.auto_open = 0
show("auto_open off", conn.send, b"x")
show("auto_open off request", conn.request, "GET", "/")

conn, socks = make_conn("example.com")
conn.connect()
conn.send(b"raw")
conn.send(bytearray(b"ba"))
conn.send([b"l1", b"l2"])
conn.send(io.BytesIO(b"file"))
conn.send(io.StringIO("text"))
show("send int", conn.send, 5)
show("send str", conn.send, "text")
print("send wire:", socks[0].wire())

# _get_hostport, _wrap_ipv6, validators and static helpers.
gh = hc.HTTPConnection("x")
for host, port in [("a.com", None), ("a.com:", None), ("[::1]", None),
                   ("[::1]:80", None), ("::1", None), ("a.com:99999", None),
                   ("a.com:+80", None), ("a.com: 81", None), ("a.com:8_2", None),
                   ("[::1]", 81), ("", None), ("a.com:abc", None), ("a:b:c", None),
                   ("[v6]x:1", None)]:
    show("hostport " + ascii((host, port)), gh._get_hostport, host, port)
show("hostport bytes", gh._get_hostport, b"a.com", None)
print("https hostport:", hc.HTTPSConnection("x")._get_hostport("a.com", None))
print("wrap ipv6:", gh._wrap_ipv6(b"::1"), gh._wrap_ipv6(b"[::1]"), gh._wrap_ipv6(b"h"))
show("validate host", gh._validate_host, "a\x00b")
show("validate path", gh._validate_path, "/ok")
show("validate method", gh._validate_method, "GET\n")
show("encode request", gh._encode_request, "GET /caf\xe9 HTTP/1.1")
print("get_content_length:", [
    hc.HTTPConnection._get_content_length(body, method)
    for body, method in [(None, "GET"), (None, "POST"), (None, "put"),
                         (b"abc", "GET"), ("caf\xe9", "GET"), (bytearray(4), "GET"),
                         (memoryview(b"xy"), "GET"), ([b"a"], "POST"),
                         (io.BytesIO(b"z"), "POST"), (5, "POST")]])
print("is_textIO:", hc.HTTPConnection._is_textIO(io.StringIO()),
      hc.HTTPConnection._is_textIO(io.BytesIO()), gh._is_textIO(io.StringIO()))
for bad_host in ("bad\r\nhost", "a b", "x\x7f"):
    show("constructor host " + ascii(bad_host), hc.HTTPConnection, bad_host)
show("constructor bad port", hc.HTTPConnection, "a.com:http")
show("constructor too many", hc.HTTPConnection, "a", 1, 2, 3, 4, 5)
kw_conn = hc.HTTPConnection(host="h", port=1, blocksize=1)
print("constructor kw:", [(k, v) for k, v in vars(kw_conn).items()
                          if k not in ("timeout", "_create_connection")],
      kw_conn._create_connection is socket.create_connection)

# Tunnelling.
tunnel_reply = (b"HTTP/1.1 200 Connection established\r\nVia: proxy\r\n\r\n"
                + OK_REPLY)
conn, socks = make_conn("proxy.example", 3128, reply=tunnel_reply)
conn.set_tunnel("target.example", 8443, headers={"Proxy-Authorization": "Basic eA=="})
print("tunnel attrs:", conn._tunnel_host, conn._tunnel_port, conn._tunnel_headers)
print("proxy headers before:", conn.get_proxy_response_headers())
conn.request("GET", "/secret")
print("tunnel wire:", socks[0].wire())
print("proxy headers:", conn.get_proxy_response_headers().items(),
      conn._raw_proxy_headers)
print("tunnel response:", conn.getresponse().read())
show("set_tunnel connected", conn.set_tunnel, "other.example")

conn, socks = make_conn("proxy.example", reply=tunnel_reply)
conn.set_tunnel("[::1]:9443", headers={"HOST": "explicit"})
conn.request("GET", "/")
print("tunnel ipv6 wire:", socks[0].wire())
conn, socks = make_conn("proxy.example", reply=tunnel_reply)
conn.set_tunnel("b\xfccher.example")
print("tunnel idna headers:", conn._tunnel_headers)
conn.request("GET", "/")
print("tunnel idna wire:", socks[0].wire())
conn.close()
conn.set_tunnel("again.example", 1)
print("tunnel reset headers:", conn._tunnel_headers)

conn, socks = make_conn("proxy.example",
                        reply=b"HTTP/1.1 407 Proxy Authentication Required  \r\n"
                              b"Proxy-Authenticate: Basic\r\n\r\n")
conn.set_tunnel("target.example")
show("tunnel failure", conn.request, "GET", "/")
print("tunnel failure state:", conn.sock, socks[0].closed, conn._raw_proxy_headers)


# HTTPS wiring (no TLS handshake: the context is a recorder).
class FakeContext:
    def __init__(self):
        self.calls = []

    def wrap_socket(self, sock, server_hostname=None):
        self.calls.append((type(sock).__name__, server_hostname))
        return sock


https = hc.HTTPSConnection("secure.example")
print("https attrs:", https.host, https.port, type(https._context).__name__,
      https._context.check_hostname, https._context.post_handshake_auth,
      list(vars(https))[-1])
ctx = hc._create_https_context(11)
print("https context:", type(ctx).__name__, ctx.post_handshake_auth,
      type(hc._create_https_context(10)).__name__)
fake_ctx = FakeContext()
conn, socks = make_conn("secure.example", 4443, cls=hc.HTTPSConnection,
                        context=fake_ctx, timeout=7)
conn.request("GET", "/")
print("https wire:", socks[0].wire(), fake_ctx.calls, socks[0].timeout)
fake_ctx = FakeContext()
conn, socks = make_conn("proxy.example", cls=hc.HTTPSConnection, context=fake_ctx,
                        reply=tunnel_reply)
conn.set_tunnel("target.example")
conn.request("GET", "/")
print("https tunnel:", fake_ctx.calls, socks[0].wire())
show("https positional timeout", hc.HTTPSConnection, "h", 1, 2)
show("https unknown kw", hc.HTTPSConnection, "h", bogus=1)

# Audit events.
audit_log = []
recording = True


def audit_hook(event, args):
    if recording and event.startswith("http.client"):
        audit_log.append((event, [type(a).__name__ for a in args]))


sys.addaudithook(audit_hook)
conn, socks = make_conn("audit.example", 8000)
conn.request("POST", "/", io.BytesIO(b"abc"))
recording = False
print("audit:", audit_log)

print("section 5 ok")

# ---------------------------------------------------------------------------
# 6. HTTPConnection against loopback servers
# ---------------------------------------------------------------------------
class Handler(hs.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format, *args):
        pass

    def read_body(self):
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            data = b""
            while True:
                size = int(self.rfile.readline().split(b";")[0], 16)
                if size == 0:
                    while self.rfile.readline() not in (b"\r\n", b"\n", b""):
                        pass
                    return data, "chunked"
                data += self.rfile.read(size)
                self.rfile.readline()
        length = int(self.headers.get("Content-Length", 0))
        return self.rfile.read(length), "length"

    def reply(self, body, *extra):
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        for name, value in extra:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/chunked":
            self.send_response(200)
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            self.wfile.write(b"4\r\nwiki\r\n5;x=y\r\npedia\r\n0\r\nX-T: 1\r\n\r\n")
        elif self.path == "/empty":
            self.send_response(204)
            self.end_headers()
        elif self.path == "/close":
            self.reply(b"closing", ("Connection", "close"))
        else:
            host = self.headers.get("Host").replace(str(self.server.server_port), "PORT")
            seen = (host, self.headers.get("Accept-Encoding"))
            self.reply(("GET %s %s" % (self.path, seen)).encode())

    def do_HEAD(self):
        self.send_response(200)
        self.send_header("Content-Length", "5")
        self.end_headers()

    def do_POST(self):
        data, how = self.read_body()
        self.reply(b"%s %s %d %r" % (self.path.encode(), how.encode(), len(data), data),
                   ("X-Expect", self.headers.get("Expect", "-")))

    do_PUT = do_POST


server = hs.HTTPServer(("127.0.0.1", 0), Handler)
port = server.server_address[1]
worker = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05})
worker.start()
try:
    conn = hc.HTTPConnection("127.0.0.1", port, timeout=10)
    conn.request("GET", "/a")
    first_sock = conn.sock
    print("sock timeout:", first_sock.gettimeout())
    r = conn.getresponse()
    print("loop get:", r.status, r.reason, r.version, r.will_close, r.read())
    conn.request("GET", "/b", headers={"Host": "custom", "Accept-Encoding": "gzip"})
    r = conn.getresponse()
    print("loop get headers:", r.read(), conn.sock is first_sock)
    for label, body in [("bytes", b"payload-1"), ("str", "caf\xe9"),
                        ("bytearray", bytearray(b"ba")), ("file", io.BytesIO(b"from file")),
                        ("text file", io.StringIO("text file")),
                        ("iterable", [b"it1-", b"", b"it2"]),
                        ("generator", (p for p in (b"g1", b"g2")))]:
        conn.request("POST", "/" + label.replace(" ", "_"), body)
        r = conn.getresponse()
        print("loop post", label, r.status, r.read(), conn.sock is first_sock)
    conn.request("PUT", "/put", b"x" * 20000)
    r = conn.getresponse()
    print("loop put large:", r.read()[:20], conn.sock is first_sock)
    conn.request("POST", "/expect", b"continue-body", {"Expect": "100-continue"})
    r = conn.getresponse()
    print("loop expect:", r.status, r.getheader("X-Expect"), r.read())
    conn.request("HEAD", "/head")
    r = conn.getresponse()
    print("loop head:", r.status, r.length, r.getheader("Content-Length"), r.read(),
          r.isclosed(), conn.sock is first_sock)
    conn.request("GET", "/chunked")
    r = conn.getresponse()
    print("loop chunked:", r.chunked, r.read(5), r.read(), r.isclosed(),
          conn.sock is first_sock)
    conn.request("GET", "/empty")
    r = conn.getresponse()
    print("loop 204:", r.status, r.length, r.read(), conn.sock is first_sock)
    conn.putrequest("POST", "/manual")
    conn.putheader("Content-Length", "6")
    conn.endheaders()
    conn.send(b"manual")
    r = conn.getresponse()
    print("loop manual:", r.read())
    conn.request("GET", "/close")
    r = conn.getresponse()
    print("loop close:", r.will_close, conn.sock, r.read(), r.isclosed())
    conn.request("GET", "/after-close")
    r = conn.getresponse()
    print("loop reconnect:", r.read(), conn.sock is not first_sock)
    with r:
        pass
    conn.close()
    print("loop closed:", conn.sock, r.closed)

    src = hc.HTTPConnection("127.0.0.1", port, timeout=10,
                            source_address=("127.0.0.1", 0))
    src.request("GET", "/source")
    print("loop source_address:", src.getresponse().read(),
          src.sock.getsockname()[0])
    src.close()
finally:
    server.shutdown()
    server.server_close()
    worker.join()
print("loopback server ok")


def raw_exchange(reply, read_body=False):
    """Send one request to a raw listening socket that answers with `reply`
    and closes."""
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        conn = hc.HTTPConnection("127.0.0.1", listener.getsockname()[1], timeout=10)
        try:
            conn.request("GET", "/raw")
            peer, _ = listener.accept()
            with peer:
                peer.settimeout(10)
                received = b""
                while b"\r\n\r\n" not in received:
                    chunk = peer.recv(4096)
                    if not chunk:
                        break
                    received += chunk
                if reply:
                    peer.sendall(reply)
            try:
                r = conn.getresponse()
                out = (r.status, r.read() if read_body else None)
            except Exception as exc:  # noqa: BLE001
                out = (type(exc).__name__, repr(exc), conn.sock is None)
            return received.split(b"\r\n")[0], out
        finally:
            conn.close()


print("raw remote disconnected:", raw_exchange(b""))
print("raw bad status:", raw_exchange(b"SPAM\r\n\r\n"))
print("raw http10 eof body:", raw_exchange(b"HTTP/1.0 200 OK\r\n\r\nuntil-eof",
                                           read_body=True))
print("raw incomplete:", raw_exchange(
    b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort", read_body=True))
print("raw incomplete chunked:", raw_exchange(
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nabc", read_body=True))

with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    free_port = listener.getsockname()[1]
refused = hc.HTTPConnection("127.0.0.1", free_port, timeout=10)
try:
    refused.request("GET", "/")
except OSError as exc:
    print("connection refused:", isinstance(exc, ConnectionRefusedError), refused.sock)

print("http_client_native_ok")
