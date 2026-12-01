"""CPython 3.12.3 parity for the native `http.server` port (issue #3626).

Covers the module surface (namespace order, `__all__`, constants, class
attributes, docstrings), the request-handler helpers that need no socket
(`date_time_string`, `version_string`, `log_*`, `translate_path`,
`guess_type`, `_url_collapse_path`, `is_cgi`, `is_python`, `nobody_uid`,
`executable`, `_get_best_family`, `test`), and real loopback exchanges with
`HTTPServer` / `ThreadingHTTPServer` serving `BaseHTTPRequestHandler`,
`SimpleHTTPRequestHandler` and `CGIHTTPRequestHandler` subclasses.

Every socket is bound to 127.0.0.1 on an ephemeral port.  The synchronous
cases send the whole request before `server.handle_request()` runs (the
client half-closes when the server must see EOF), so nothing races; the
threaded case only prints after `shutdown()`.  Responses are printed with
their `Date` / `Server` values masked (the clock and `sys.version` differ),
and served files get a fixed mtime so `Last-Modified` is stable.
"""

import contextlib
import email.utils
import functools
import http
import http.client
import http.server as hs
import io
import os
import pathlib
import re
import shutil
import socket
import socketserver
import sys
import tempfile
import threading
import time


def section(title):
    print()
    print("==", title)


def show_exc(label, func, *args, **kwargs):
    try:
        result = func(*args, **kwargs)
    except Exception as exc:  # noqa: BLE001
        print(label, "->", type(exc).__name__, exc)
    else:
        print(label, "=>", repr(result))


def first_line(text):
    return None if text is None else text.strip().splitlines()[0]


# ---------------------------------------------------------------------------
section("module surface")
# ---------------------------------------------------------------------------
print(hs.__all__)
print(hs.__version__)
print([k for k in vars(hs) if not k.startswith("__") or k in ("__version__", "__all__")])
print(repr(hs.DEFAULT_ERROR_MESSAGE))
print(hs.DEFAULT_ERROR_CONTENT_TYPE)
print(hs.nobody)
print(hs.HTTPStatus is http.HTTPStatus)
for name in ("copy", "datetime", "email", "html", "http", "io", "itertools",
             "mimetypes", "os", "posixpath", "select", "shutil", "socket",
             "socketserver", "sys", "time", "urllib"):
    print(name, getattr(hs, name) is sys.modules[name])
print(len(hs.__doc__), first_line(hs.__doc__))

for cls in (hs.HTTPServer, hs.ThreadingHTTPServer, hs.BaseHTTPRequestHandler,
            hs.SimpleHTTPRequestHandler, hs.CGIHTTPRequestHandler):
    print(cls.__name__, cls.__module__, cls.__qualname__)
    print("   mro:", [c.__name__ for c in cls.__mro__])
    print("   vars:", list(vars(cls)))
    doc = cls.__doc__
    print("   doc:", None if doc is None else (len(doc), first_line(doc)))

print(issubclass(hs.HTTPServer, socketserver.TCPServer))
print(issubclass(hs.ThreadingHTTPServer, socketserver.ThreadingMixIn))
print(issubclass(hs.BaseHTTPRequestHandler, socketserver.StreamRequestHandler))
print(hs.HTTPServer.allow_reuse_address, hs.ThreadingHTTPServer.daemon_threads)
print(hs.ThreadingHTTPServer.block_on_close, hs.HTTPServer.request_queue_size)

B = hs.BaseHTTPRequestHandler
print(B.sys_version.startswith("Python/"), B.sys_version == "Python/" + sys.version.split()[0])
print(B.server_version, B.default_request_version, B.protocol_version)
print(B.error_message_format is hs.DEFAULT_ERROR_MESSAGE or B.error_message_format == hs.DEFAULT_ERROR_MESSAGE)
print(B.error_content_type)
print(B.weekdayname)
print(B.monthname)
print(B.MessageClass is http.client.HTTPMessage)
print(B.rbufsize, B.wbufsize, B.timeout, B.disable_nagle_algorithm)
print(len(B.responses), type(B.responses).__name__)
print(list(B.responses)[:5])
print(B.responses[http.HTTPStatus.NOT_FOUND])
print(B.responses[200], B.responses[418])
print(all(B.responses[s] == (s.phrase, s.description) for s in http.HTTPStatus))
table = B._control_char_table
print(len(table), list(table)[:3], list(table)[-3:])
print(table[0], table[0x1f], table[0x7f], table[0x9f], table[0x5c])
print(0x20 in table, 0xa0 in table)

S = hs.SimpleHTTPRequestHandler
print(S.server_version, S.index_pages)
print(S.extensions_map)
print(S.extensions_map is S._encodings_map_default)

C = hs.CGIHTTPRequestHandler
print(C.cgi_directories, C.rbufsize, C.have_fork == hasattr(os, "fork"))

for owner, names in (
    (hs.BaseHTTPRequestHandler, (
        "parse_request", "handle_expect_100", "handle_one_request", "handle",
        "send_error", "send_response", "send_response_only", "send_header",
        "end_headers", "flush_headers", "log_request", "log_error",
        "log_message", "version_string", "date_time_string",
        "log_date_time_string", "address_string")),
    (hs.SimpleHTTPRequestHandler, (
        "__init__", "do_GET", "do_HEAD", "send_head", "list_directory",
        "translate_path", "copyfile", "guess_type")),
    (hs.CGIHTTPRequestHandler, (
        "do_POST", "send_head", "is_cgi", "is_executable", "is_python",
        "run_cgi")),
    (hs.HTTPServer, ("server_bind",)),
):
    for name in names:
        doc = getattr(owner, name).__doc__
        print(owner.__name__ + "." + name, None if doc is None else (len(doc), first_line(doc)))
for func in (hs._url_collapse_path, hs.nobody_uid, hs.executable,
             hs._get_best_family, hs.test):
    doc = func.__doc__
    print(func.__name__, callable(func), None if doc is None else (len(doc), first_line(doc)))


# ---------------------------------------------------------------------------
section("handler helpers without a server")
# ---------------------------------------------------------------------------
class Probe(hs.SimpleHTTPRequestHandler):
    """A handler whose socketserver steps are no-ops."""

    def setup(self):
        pass

    def handle(self):
        pass

    def finish(self):
        pass

    def log_date_time_string(self):
        return "01/Jan/2000 00:00:00"


probe = Probe(object(), ("127.0.0.1", 4321), None, directory="/srv/www")
print(probe.directory, probe.client_address, probe.server)
print(Probe(object(), ("10.0.0.1", 1), None, directory=pathlib.PurePosixPath("/srv/p")).directory)
print(Probe(object(), ("10.0.0.1", 1), None).directory == os.getcwd())
show_exc("bad kwarg", Probe, object(), ("h", 1), None, bogus=1)
show_exc("missing args", Probe, object())

print(B.date_time_string(None, 0))
print(B.date_time_string(None, 1700000000))
print(B.date_time_string(None, 1700000000.75))
print(B.date_time_string(None, 951782400))
print(probe.date_time_string(86400 * 365))
now_text = probe.date_time_string()
print(re.fullmatch(r"[A-Z][a-z]{2}, \d\d [A-Z][a-z]{2} \d{4} \d\d:\d\d:\d\d GMT", now_text) is not None)
print(email.utils.parsedate_to_datetime(now_text).tzinfo is not None)
real_log_time = hs.BaseHTTPRequestHandler.log_date_time_string(probe)
print(re.fullmatch(r"\d\d/[A-Z][a-z]{2}/\d{4} \d\d:\d\d:\d\d", real_log_time) is not None)
print(probe.address_string())
print(probe.version_string() == "SimpleHTTP/0.6 " + B.sys_version)


class Versioned(Probe):
    server_version = "Custom/9.9"
    sys_version = "Snake/1"


print(Versioned(object(), ("h", 1), None).version_string())

log_buf = io.StringIO()
with contextlib.redirect_stderr(log_buf):
    probe.log_message("hello %s %d", "a\x00b\nc\x7f\x9f\\d\xa0e", 7)
    probe.log_message("no args here")
    probe.log_message("%s", "\u20ac tab\there")
    probe.log_error("error %r", "x")
    probe.requestline = "GET /p HTTP/1.0"
    probe.log_request()
    probe.log_request(http.HTTPStatus.NOT_FOUND, 12)
    probe.log_request(201, "77")
print(ascii(log_buf.getvalue()))
show_exc("log_message too many args", probe.log_message, "plain", 1)
show_exc("log_message missing args", probe.log_message, "%s %s", 1)
show_exc("send_error missing code", probe.send_error)
show_exc("log_request extra", probe.log_request, 1, 2, 3)


class Collect(Probe):
    def log_message(self, format, *args):
        self.logged.append(format % args)


collector = Collect(object(), ("127.0.0.1", 1), None)
collector.logged = []
collector.requestline = "PUT /x HTTP/1.1"
collector.log_request(http.HTTPStatus.CREATED)
collector.log_error("code %d, message %s", http.HTTPStatus.BAD_REQUEST, "Bad")
print(ascii(collector.logged))

# send_response_only / send_header / end_headers on a buffer
collector.wfile = io.BytesIO()
collector.request_version = "HTTP/1.1"
collector.close_connection = False
collector.send_response_only(200)
collector.send_response_only(299)
collector.send_response_only(http.HTTPStatus.IM_A_TEAPOT, "Short and stout")
collector.send_header("X-Int", 5)
collector.send_header("Connection", "close")
print(collector.close_connection)
collector.send_header("connection", "KEEP-ALIVE")
print(collector.close_connection)
collector.send_header("Connection", "Upgrade")
print(collector.close_connection)
print(len(collector._headers_buffer), collector.wfile.getvalue())
collector.end_headers()
print(collector.wfile.getvalue())
print(collector._headers_buffer)
collector.flush_headers()
print(collector.wfile.getvalue()[-2:])
show_exc("send_header non-latin1", collector.send_header, "X", "\u20ac")
show_exc("send_header bad keyword", collector.send_header, 5, "v")

old_style = Collect(object(), ("127.0.0.1", 1), None)
old_style.logged = []
old_style.wfile = io.BytesIO()
old_style.request_version = "HTTP/0.9"
old_style.close_connection = True
old_style.send_response_only(200)
old_style.send_header("Connection", "keep-alive")
old_style.end_headers()
old_style.flush_headers()
print(hasattr(old_style, "_headers_buffer"), old_style.wfile.getvalue(), old_style.close_connection)

# translate_path
tp = Probe(object(), ("h", 1), None, directory="ROOT")
for request_path in (
    "/", "", "/a/b", "/a/b/", "/a/../b", "/../../etc/passwd", "/a/./b/.",
    "/a%2Fb", "/a?x=1#f", "/a#frag/", "/%E2%82%AC", "/a//b", "//a",
    "/a/..", "/C:/x", "/..%5C..%5Cx", "/a%20b", "/a\\b", "/%zz", "/%ff",
    "/a/b ", "/./", "/a/b/..", "/a/../../..",
):
    translated = tp.translate_path(request_path)
    print(repr(request_path), "->", ascii(translated.replace(os.sep, "/")))

# guess_type
for name in ("a.html", "A.HTML", "x.htm", "x.txt", "x.gz", "x.Z", "x.z",
             "x.bz2", "x.XZ", "x.tar.gz", "noext", "x.pyrustzz", "dir.d/file",
             ".hidden", "x.JSON"):
    print(name, probe.guess_type(name))


class MapProbe(Probe):
    extensions_map = {".rst": "text/x-rst", "": "application/x-empty"}


print(MapProbe(object(), ("h", 1), None).guess_type("x.rst"),
      MapProbe(object(), ("h", 1), None).guess_type("noext"),
      MapProbe(object(), ("h", 1), None).guess_type("x.RST"))

# _url_collapse_path / is_cgi / is_python / executable / nobody_uid
for path in (
    "/", "//", "/.//", "/../", "/./", "/foo", "/foo/", "/foo/../bar",
    "/foo/./bar", "//foo//bar//", "/foo/bar/..", "/foo/bar/.",
    "/foo/../../", "/../foo", "/a/b?x=1/../y", "/a%2e%2e/b", "/a/%2e%2e/b",
    "", "foo", "foo/bar", "/foo/bar/../../../baz", "/a/b/c?q", "?q",
    "/a/./../b", "/.", "/..", "..", ".", "/a/b/.?x",
):
    show_exc("collapse " + repr(path), hs._url_collapse_path, path)
show_exc("collapse bytes", hs._url_collapse_path, b"/x")
show_exc("collapse int", hs._url_collapse_path, 5)

cgi_probe = type("CGIProbe", (hs.CGIHTTPRequestHandler,), {
    "setup": lambda self: None,
    "handle": lambda self: None,
    "finish": lambda self: None,
})(object(), ("127.0.0.1", 1), None, directory="ROOT")
for path in (
    "/cgi-bin/test.py", "/cgi-bin/sub/test.py?x=1", "/htbin/a", "/cgi-bin",
    "/cgi-bin/", "/cgi-binx/test.py", "/x/cgi-bin/test.py",
    "/a/../cgi-bin/t.py", "//cgi-bin//t.py", "/cgi-bin/../t.py",
    "/CGI-BIN/t.py", "/cgi-bin%2ft.py", "/", "/htbin/x/y/z?a=b",
):
    cgi_probe.path = path
    if hasattr(cgi_probe, "cgi_info"):
        del cgi_probe.cgi_info
    result = cgi_probe.is_cgi()
    print("is_cgi", repr(path), result, getattr(cgi_probe, "cgi_info", None))
cgi_probe.cgi_directories = ["/scripts/deep"]
cgi_probe.path = "/scripts/deep/run.py/extra"
print("is_cgi custom", cgi_probe.is_cgi(), cgi_probe.cgi_info)
for name in ("a.py", "a.PYW", "a.pyc", "a", "dir.py/x", "x.Py"):
    print("is_python", name, cgi_probe.is_python(name))
print(hs.executable(os.path.join(tempfile.gettempdir(), "definitely-missing-pyrust-3626")))
print(hs.executable(sys.executable))
print(cgi_probe.is_executable(sys.executable))
uid = hs.nobody_uid()
print(type(uid).__name__, hs.nobody in (None, uid), hs.nobody_uid() == uid)
if uid == -1:
    print("nobody uid: no pwd module")
else:
    print("nobody uid: from pwd", hs.nobody == uid)
print(hs._get_best_family("127.0.0.1", 0) == (socket.AF_INET, ("127.0.0.1", 0)))

print("helpers_ok")


# ---------------------------------------------------------------------------
# Loopback helpers
# ---------------------------------------------------------------------------
def norm(data):
    data = re.sub(rb"Date: [^\r\n]*\r\n", b"Date: <date>\r\n", data)
    data = re.sub(rb"Server: [^\r\n]*\r\n", b"Server: <server>\r\n", data)
    return data


def show(label, data):
    print(label)
    for line in norm(data).split(b"\r\n"):
        print("   ", line)


def exchange(srv, payload, half_close=False, threaded=False):
    """Send `payload`, let the server handle that one connection, then read
    the whole reply until the server closes it.

    Every payload is consumed in full by the server, so closing the
    connection never resets it.  `threaded` runs the server side in a worker
    thread, for payloads larger than the socket buffers."""
    with socket.create_connection(srv.server_address, timeout=20) as cli:
        worker = None
        if threaded:
            worker = threading.Thread(target=srv.handle_request)
            worker.start()
        cli.sendall(payload)
        if half_close:
            cli.shutdown(socket.SHUT_WR)
        if worker is None:
            srv.handle_request()
        else:
            worker.join()
        chunks = []
        while True:
            data = cli.recv(65536)
            if not data:
                break
            chunks.append(data)
    return b"".join(chunks)


# ---------------------------------------------------------------------------
section("HTTPServer + BaseHTTPRequestHandler")
# ---------------------------------------------------------------------------
class Echo(hs.BaseHTTPRequestHandler):
    timeout = 20
    logged = []

    def log_message(self, format, *args):
        Echo.logged.append(format % args)

    def describe(self):
        lines = [
            "command=%r path=%r version=%r" % (self.command, self.path, self.request_version),
            "requestline=%r close=%r" % (self.requestline, self.close_connection),
            "headers=%s %r" % (type(self.headers).__name__, self.headers.items()),
        ]
        return ("\n".join(lines) + "\n").encode("latin-1", "backslashreplace")

    def reply(self, code=200, body=b"", extra=()):
        self.send_response(code)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", len(body))
        for key, value in extra:
            self.send_header(key, value)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def do_GET(self):
        if self.path == "/teapot":
            self.send_error(http.HTTPStatus.IM_A_TEAPOT)
        elif self.path == "/explained":
            self.send_error(404, "Nope <b>", "Because & so <i>")
        elif self.path == "/nocontent":
            self.send_error(204)
        elif self.path == "/notmodified":
            self.send_error(http.HTTPStatus.NOT_MODIFIED, "Same")
        elif self.path == "/info":
            self.send_error(102)
        elif self.path == "/unknown":
            self.send_error(599)
        elif self.path == "/custom":
            self.send_response(299)
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif self.path == "/phrase":
            self.send_response(200, "Fine Indeed")
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"ok")
        elif self.path == "/close":
            self.reply(body=b"closing", extra=[("Connection", "close")])
        else:
            self.reply(body=self.describe())

    do_HEAD = do_GET

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        data = self.rfile.read(length)
        self.reply(201, b"got:" + data)


with hs.HTTPServer(("127.0.0.1", 0), Echo) as srv:
    host, port = srv.server_address
    print(host, port > 0, srv.server_port == port, isinstance(srv.server_name, str))
    print(type(srv.socket).__name__, srv.RequestHandlerClass is Echo)

    show("GET 1.0", exchange(srv, b"GET /hello?a=1 HTTP/1.0\r\nX-One: 1\r\nX-Two:  two  \r\n\r\n"))
    show("HEAD 1.0", exchange(srv, b"HEAD /hello HTTP/1.0\r\n\r\n"))
    show("POST", exchange(srv, b"POST /p HTTP/1.0\r\nContent-Length: 7\r\n\r\npayload"))
    show("teapot", exchange(srv, b"GET /teapot HTTP/1.0\r\n\r\n"))
    show("explained", exchange(srv, b"GET /explained HTTP/1.0\r\n\r\n"))
    show("HEAD error", exchange(srv, b"HEAD /explained HTTP/1.0\r\n\r\n"))
    show("204", exchange(srv, b"GET /nocontent HTTP/1.0\r\n\r\n"))
    show("304", exchange(srv, b"GET /notmodified HTTP/1.0\r\n\r\n"))
    show("102", exchange(srv, b"GET /info HTTP/1.0\r\n\r\n"))
    show("599", exchange(srv, b"GET /unknown HTTP/1.0\r\n\r\n"))
    show("299", exchange(srv, b"GET /custom HTTP/1.0\r\n\r\n"))
    show("phrase", exchange(srv, b"GET /phrase HTTP/1.0\r\n\r\n"))
    show("double slash", exchange(srv, b"GET //evil.example//x HTTP/1.0\r\n\r\n"))
    show("lf only", exchange(srv, b"GET /lf HTTP/1.0\nX-A: b\n\n"))
    show("extra spaces", exchange(srv, b"GET   /spaced   HTTP/1.0  \r\n\r\n"))
    show("unsupported", exchange(srv, b"BREW /pot HTTP/1.0\r\n\r\n"))
    show("lowercase get", exchange(srv, b"get / HTTP/1.0\r\n\r\n"))
    show("bad version", exchange(srv, b"GET / HTTP/1.x\r\n\r\n"))
    show("bad version 2", exchange(srv, b"GET / HTTP/1.1.1\r\n\r\n"))
    show("bad version 3", exchange(srv, b"GET / FTP/1.0\r\n\r\n"))
    show("bad version 4", exchange(srv, b"GET / HTTP/12345678901.0\r\n\r\n"))
    show("http2", exchange(srv, b"GET / HTTP/2.0\r\n\r\n"))
    show("bad syntax", exchange(srv, b"GET / extra HTTP/1.0\r\n\r\n"))
    show("one word", exchange(srv, b"GET\r\n\r\n"))
    show("blank line", exchange(srv, b"\r\n"))
    show("empty", exchange(srv, b"", half_close=True))
    show("http/0.9", exchange(srv, b"GET /old\r\n\r\n"))
    show("http/0.9 post", exchange(srv, b"POST /old\r\n\r\n"))
    show("control chars", exchange(srv, b"GET /a\x01b\x7fc HTTP/1.0\r\n\r\n"))
    show("latin-1 path", exchange(srv, b"GET /caf\xe9 HTTP/1.0\r\n\r\n"))
    long_line = b"GET /" + b"a" * (65537 - 5)
    show("uri too long", exchange(srv, long_line, threaded=True))
    long_header = b"GET / HTTP/1.0\r\nX: " + b"a" * (65537 - 3)
    show("header too long", exchange(srv, long_header, threaded=True))
    many = b"GET / HTTP/1.0\r\n" + b"".join(b"H%d: v\r\n" % i for i in range(101))
    show("too many headers", exchange(srv, many))
    show("100 headers", exchange(srv, b"GET / HTTP/1.0\r\n" + b"".join(b"H%d: v\r\n" % i for i in range(100)) + b"\r\n"))
    show("1.1 to 1.0 server", exchange(srv, b"GET /v HTTP/1.1\r\nHost: x\r\n\r\n"))
    show("expect ignored on 1.0 server", exchange(srv, b"POST /e HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\nhi"))
print(ascii(Echo.logged))
Echo.logged.clear()


class Echo11(Echo):
    protocol_version = "HTTP/1.1"


with hs.HTTPServer(("127.0.0.1", 0), Echo11) as srv:
    show("keep-alive pipeline", exchange(
        srv,
        b"GET /one HTTP/1.1\r\nHost: x\r\n\r\n"
        b"HEAD /two HTTP/1.1\r\nHost: x\r\n\r\n"
        b"POST /three HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\n\r\nabc"
        b"GET /four HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    ))
    show("keep-alive until eof", exchange(
        srv,
        b"GET /a HTTP/1.1\r\n\r\nGET /b HTTP/1.1\r\n\r\n",
        half_close=True,
    ))
    show("1.0 request keep-alive", exchange(
        srv,
        b"GET /ka HTTP/1.0\r\nConnection: keep-alive\r\n\r\nGET /ka2 HTTP/1.0\r\n\r\n",
    ))
    # The connection-closing cases send no half-close: a server that kept the
    # connection open would wait for the handler timeout and log it.
    show("1.0 request default close", exchange(srv, b"GET /c HTTP/1.0\r\n\r\n"))
    show("handler closes", exchange(srv, b"GET /close HTTP/1.1\r\n\r\n"))
    show("connection CLOSE", exchange(srv, b"GET /x HTTP/1.1\r\nConnection: CLOSE\r\n\r\n"))
    show("expect 100", exchange(
        srv,
        b"POST /up HTTP/1.1\r\nExpect: 100-Continue\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody",
    ))
    show("expect from 1.0 client", exchange(
        srv,
        b"POST /up HTTP/1.0\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\nhi",
    ))
    show("error closes keep-alive", exchange(srv, b"BREW / HTTP/1.1\r\n\r\n"))
    show("http2 on 1.1", exchange(srv, b"GET / HTTP/2.0\r\n\r\n"))
print(ascii(Echo.logged))
Echo.logged.clear()


class Picky(Echo11):
    """Rejects 100-continue, uses its own MessageClass and error page."""

    error_message_format = "E%(code)d|%(message)s|%(explain)s"
    error_content_type = "text/x-error"

    class MessageClass(http.client.HTTPMessage):
        pass

    def handle_expect_100(self):
        self.send_error(http.HTTPStatus.EXPECTATION_FAILED, "No <thanks>")
        return False


with hs.HTTPServer(("127.0.0.1", 0), Picky) as srv:
    show("expect rejected", exchange(
        srv,
        b"PUT /x HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 0\r\n\r\n",
    ))
    show("custom message class", exchange(srv, b"GET /m HTTP/1.1\r\nConnection: close\r\nA: 1\r\n\r\n"))
    show("custom error format", exchange(srv, b"BREW / HTTP/1.1\r\n\r\n"))
print(ascii(Echo.logged))
Echo.logged.clear()


class DefaultLog(Echo):
    def log_message(self, format, *args):
        hs.BaseHTTPRequestHandler.log_message(self, format, *args)

    def log_date_time_string(self):
        return "<now>"


log_buf = io.StringIO()
with hs.HTTPServer(("127.0.0.1", 0), DefaultLog) as srv:
    with contextlib.redirect_stderr(log_buf):
        exchange(srv, b"GET /logged\x1b[31m HTTP/1.0\r\n\r\n")
        exchange(srv, b"BREW /x HTTP/1.0\r\n\r\n")
        exchange(srv, b"GET / HTTP/9.9\r\n\r\n")
print(ascii(log_buf.getvalue()))

print("base_server_ok")


# ---------------------------------------------------------------------------
section("ThreadingHTTPServer + http.client keep-alive")
# ---------------------------------------------------------------------------
class Counter(hs.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 20
    seen = []

    def log_message(self, format, *args):
        pass

    def do_GET(self):
        Counter.seen.append((self.path, threading.current_thread() is not threading.main_thread()))
        body = ("you asked for %s" % self.path).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_PUT(self):
        length = int(self.headers["Content-Length"])
        body = self.rfile.read(length)[::-1]
        self.send_response(http.HTTPStatus.ACCEPTED)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


with hs.ThreadingHTTPServer(("127.0.0.1", 0), Counter) as srv:
    print(srv.daemon_threads, isinstance(srv, socketserver.ThreadingMixIn))
    worker = threading.Thread(target=srv.serve_forever, kwargs={"poll_interval": 0.05})
    worker.start()
    try:
        conn = http.client.HTTPConnection("127.0.0.1", srv.server_port, timeout=20)
        results = []
        for path in ("/first", "/second?x=y", "/third"):
            conn.request("GET", path)
            resp = conn.getresponse()
            results.append((resp.status, resp.reason, resp.version, resp.read()))
        conn.request("PUT", "/rev", body=b"stressed")
        resp = conn.getresponse()
        results.append((resp.status, resp.reason, resp.getheader("Content-Length"), resp.read()))
        conn.request("DELETE", "/nope")
        resp = conn.getresponse()
        results.append((resp.status, resp.reason, resp.getheader("Connection"), len(resp.read()) > 0))
        conn.close()
    finally:
        srv.shutdown()
        worker.join()
for item in results:
    print(item)
print(Counter.seen)


# ---------------------------------------------------------------------------
section("SimpleHTTPRequestHandler")
# ---------------------------------------------------------------------------
MTIME = 1700000000
OLDER = email.utils.formatdate(MTIME - 3600, usegmt=True)
SAME = email.utils.formatdate(MTIME, usegmt=True)
NEWER = email.utils.formatdate(MTIME + 3600, usegmt=True)


def write(path, data):
    with open(path, "wb") as f:
        f.write(data)
    os.utime(path, (MTIME, MTIME))


class Quiet(hs.SimpleHTTPRequestHandler):
    timeout = 20
    logged = []

    def log_message(self, format, *args):
        Quiet.logged.append(format % args)


with tempfile.TemporaryDirectory() as root:
    write(os.path.join(root, "hello.txt"), b"Hello static file!\n")
    write(os.path.join(root, "page.html"), b"<p>page</p>")
    write(os.path.join(root, "data.gz"), b"\x1f\x8b fake")
    write(os.path.join(root, "a b&c.txt"), b"spaced")
    write(os.path.join(root, "café.txt"), b"accent")
    write(os.path.join(root, "blob.pyrustzz"), b"\x00\x01")
    os.mkdir(os.path.join(root, "sub"))
    write(os.path.join(root, "sub", "index.html"), b"<h1>Sub Index</h1>")
    os.mkdir(os.path.join(root, "old"))
    write(os.path.join(root, "old", "index.htm"), b"<h1>htm</h1>")
    listing = os.path.join(root, "listing")
    os.mkdir(listing)
    for name in ("Zeta.txt", "alpha.txt", "Beta 'q' & b.txt", "x&y.json"):
        write(os.path.join(listing, name), b"x")
    os.mkdir(os.path.join(listing, "inner"))
    os.mkdir(os.path.join(root, "empty"))

    handler = functools.partial(Quiet, directory=pathlib.Path(root))
    with hs.HTTPServer(("127.0.0.1", 0), handler) as srv:
        def get(label, path, method="GET", headers=()):
            lines = [("%s %s HTTP/1.0" % (method, path)).encode("utf-8")]
            lines += [("%s: %s" % item).encode("latin-1") for item in headers]
            show(label, exchange(srv, b"\r\n".join(lines) + b"\r\n\r\n"))

        get("static", "/hello.txt")
        get("static HEAD", "/hello.txt", "HEAD")
        get("html", "/page.html")
        get("gzip map", "/data.gz")
        get("unknown type", "/blob.pyrustzz")
        get("quoted name", "/a%20b%26c.txt")
        get("utf-8 name", "/caf%C3%A9.txt")
        get("query+fragment", "/hello.txt?x=1#frag")
        get("dir redirect", "/sub")
        get("dir redirect query", "/sub?q=1#top")
        get("dir HEAD redirect", "/sub", "HEAD")
        get("dir index", "/sub/")
        get("dir index.htm", "/old/")
        get("listing", "/listing/")
        get("listing HEAD", "/listing/", "HEAD")
        get("root listing", "/")
        get("empty listing", "/empty/?a=%3Cb%3E")
        get("missing", "/does-not-exist.txt")
        get("missing HEAD", "/does-not-exist.txt", "HEAD")
        get("trailing slash on file", "/hello.txt/")
        get("traversal", "/../../../hello.txt")
        get("encoded traversal", "/%2e%2e/%2e%2e/hello.txt")
        get("ims same", "/hello.txt", headers=[("If-Modified-Since", SAME)])
        get("ims newer", "/hello.txt", headers=[("If-Modified-Since", NEWER)])
        get("ims older", "/hello.txt", headers=[("If-Modified-Since", OLDER)])
        get("ims no tz", "/hello.txt", headers=[("If-Modified-Since", "Tue, 14 Nov 2023 22:13:20")])
        get("ims other tz", "/hello.txt", headers=[("If-Modified-Since", "Tue, 14 Nov 2023 23:13:20 +0100")])
        get("ims garbage", "/hello.txt", headers=[("If-Modified-Since", "not a date")])
        get("ims with etag", "/hello.txt", headers=[("If-Modified-Since", SAME), ("If-None-Match", "x")])
        get("post unsupported", "/hello.txt", "POST", headers=[("Content-Length", "0")])
    print(ascii(Quiet.logged))
    Quiet.logged.clear()

    class Shouty(Quiet):
        extensions_map = {".txt": "text/x-shout"}

        def copyfile(self, source, outputfile):
            outputfile.write(source.read().upper())

        def translate_path(self, path):
            Quiet.logged.append("translate " + path)
            return super().translate_path(path)

    with hs.HTTPServer(("127.0.0.1", 0), functools.partial(Shouty, directory=root)) as srv:
        show("copyfile hook", exchange(srv, b"GET /hello.txt HTTP/1.0\r\n\r\n"))
    print(ascii(Quiet.logged))
    Quiet.logged.clear()

    probe_dir = Probe(object(), ("h", 1), None, directory=root)
    probe_dir.path = "/listing/"
    probe_dir.wfile = io.BytesIO()
    probe_dir.request_version = "HTTP/1.0"
    probe_dir.requestline = "GET /listing/ HTTP/1.0"
    probe_dir.command = "GET"
    log_buf = io.StringIO()
    with contextlib.redirect_stderr(log_buf):
        f = probe_dir.list_directory(listing)
        print(type(f).__name__, f.read().count(b"<li>"))
        f.close()
        print(norm(probe_dir.wfile.getvalue()))
        probe_dir.wfile = io.BytesIO()
        print(probe_dir.list_directory(os.path.join(root, "nope")))
        print(norm(probe_dir.wfile.getvalue()).split(b"\r\n")[0])
    print(ascii(log_buf.getvalue()))
    print(probe_dir.guess_type(os.path.join(root, "hello.txt")))


# ---------------------------------------------------------------------------
section("CGIHTTPRequestHandler (no script is run)")
# ---------------------------------------------------------------------------
class QuietCGI(hs.CGIHTTPRequestHandler):
    timeout = 20
    logged = []

    def log_message(self, format, *args):
        QuietCGI.logged.append(format % args)


with tempfile.TemporaryDirectory() as root:
    write(os.path.join(root, "plain.txt"), b"not a script")
    os.mkdir(os.path.join(root, "cgi-bin"))
    os.mkdir(os.path.join(root, "cgi-bin", "folder"))
    with hs.HTTPServer(("127.0.0.1", 0), functools.partial(QuietCGI, directory=root)) as srv:
        show("cgi static", exchange(srv, b"GET /plain.txt HTTP/1.0\r\n\r\n"))
        show("cgi post non-script", exchange(srv, b"POST /plain.txt HTTP/1.0\r\nContent-Length: 0\r\n\r\n"))
        show("cgi missing script", exchange(srv, b"GET /cgi-bin/missing.py?x=1 HTTP/1.0\r\n\r\n"))
        show("cgi post missing script", exchange(srv, b"POST /cgi-bin/nope.sh HTTP/1.0\r\nContent-Length: 0\r\n\r\n"))
        show("cgi dir not a file", exchange(srv, b"GET /cgi-bin/ HTTP/1.0\r\n\r\n"))
        show("cgi nested dir", exchange(srv, b"GET /cgi-bin/folder/ HTTP/1.0\r\n\r\n"))
        show("cgi HEAD missing", exchange(srv, b"HEAD /cgi-bin/missing.py HTTP/1.0\r\n\r\n"))
    print(ascii(QuietCGI.logged))


# ---------------------------------------------------------------------------
section("test()")
# ---------------------------------------------------------------------------
class OneShot(hs.HTTPServer):
    def serve_forever(self, poll_interval=0.5):
        raise KeyboardInterrupt


class TestHandler(hs.BaseHTTPRequestHandler):
    pass


out = io.StringIO()
with contextlib.redirect_stdout(out):
    try:
        hs.test(HandlerClass=TestHandler, ServerClass=OneShot,
                protocol="HTTP/1.1", port=0, bind="127.0.0.1")
    except SystemExit as exc:
        exit_code = exc.code
print(exit_code, OneShot.address_family == socket.AF_INET, TestHandler.protocol_version)
print(re.sub(r"(port |:)\d+", r"\1<port>", out.getvalue()).splitlines())

print("http_server_ok")
