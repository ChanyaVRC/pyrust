"""Comprehensive CPython 3.12.3 parity tests for native Rust urllib.request
(issue #3627).
"""

import base64
import hashlib
import http.cookiejar
import io
import os
import subprocess
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request as ur
import urllib.response
import warnings

# ---------------------------------------------------------------------------
# 1. __all__, __version__, docstrings, class hierarchy / MRO
# ---------------------------------------------------------------------------
expected_all = [
    "Request",
    "OpenerDirector",
    "BaseHandler",
    "HTTPDefaultErrorHandler",
    "HTTPRedirectHandler",
    "HTTPCookieProcessor",
    "ProxyHandler",
    "HTTPPasswordMgr",
    "HTTPPasswordMgrWithDefaultRealm",
    "HTTPPasswordMgrWithPriorAuth",
    "AbstractBasicAuthHandler",
    "HTTPBasicAuthHandler",
    "ProxyBasicAuthHandler",
    "AbstractDigestAuthHandler",
    "HTTPDigestAuthHandler",
    "ProxyDigestAuthHandler",
    "HTTPHandler",
    "FileHandler",
    "FTPHandler",
    "CacheFTPHandler",
    "DataHandler",
    "UnknownHandler",
    "HTTPErrorProcessor",
    "urlopen",
    "install_opener",
    "build_opener",
    "pathname2url",
    "url2pathname",
    "getproxies",
    "urlretrieve",
    "urlcleanup",
    "URLopener",
    "FancyURLopener",
    "HTTPSHandler",
]
assert ur.__all__ == expected_all, (ur.__all__, expected_all)
assert ur.__version__ == "%d.%d" % sys.version_info[:2]
assert isinstance(ur.__doc__, str) and "OpenerDirector" in ur.__doc__
assert isinstance(ur.urlopen.__doc__, str) and "Open the URL" in ur.urlopen.__doc__
assert isinstance(ur.build_opener.__doc__, str) and "opener object" in ur.build_opener.__doc__
assert isinstance(ur.urlretrieve.__doc__, str) and "temporary location" in ur.urlretrieve.__doc__
assert isinstance(ur.urlcleanup.__doc__, str)
assert isinstance(ur.Request.get_method.__doc__, str)
assert isinstance(ur.HTTPErrorProcessor.__doc__, str)
assert isinstance(ur.HTTPDigestAuthHandler.__doc__, str)
assert isinstance(ur.URLopener.__doc__, str)
assert isinstance(ur.FancyURLopener.__doc__, str)
assert isinstance(ur.ftpwrapper.__doc__, str)

assert issubclass(ur.HTTPBasicAuthHandler, ur.AbstractBasicAuthHandler)
assert issubclass(ur.HTTPBasicAuthHandler, ur.BaseHandler)
assert issubclass(ur.ProxyBasicAuthHandler, ur.AbstractBasicAuthHandler)
assert issubclass(ur.ProxyBasicAuthHandler, ur.BaseHandler)
assert issubclass(ur.HTTPDigestAuthHandler, ur.BaseHandler)
assert issubclass(ur.HTTPDigestAuthHandler, ur.AbstractDigestAuthHandler)
assert issubclass(ur.ProxyDigestAuthHandler, ur.BaseHandler)
assert issubclass(ur.ProxyDigestAuthHandler, ur.AbstractDigestAuthHandler)
assert issubclass(ur.HTTPHandler, ur.AbstractHTTPHandler)
assert issubclass(ur.HTTPSHandler, ur.AbstractHTTPHandler)
assert issubclass(ur.CacheFTPHandler, ur.FTPHandler)
assert issubclass(ur.FancyURLopener, ur.URLopener)
assert ur.HTTPRedirectHandler.http_error_301 is ur.HTTPRedirectHandler.http_error_302
assert ur.HTTPRedirectHandler.http_error_303 is ur.HTTPRedirectHandler.http_error_302
assert ur.HTTPRedirectHandler.http_error_307 is ur.HTTPRedirectHandler.http_error_302
assert ur.HTTPRedirectHandler.http_error_308 is ur.HTTPRedirectHandler.http_error_302
assert ur.HTTPErrorProcessor.https_response is ur.HTTPErrorProcessor.http_response
assert ur.HTTPHandler.http_request is ur.AbstractHTTPHandler.do_request_
assert ur.HTTPSHandler.https_request is ur.AbstractHTTPHandler.do_request_
assert ur.BaseHandler.handler_order == 500
assert ur.ProxyHandler.handler_order == 100
assert ur.HTTPDigestAuthHandler.handler_order == 490
assert ur.HTTPErrorProcessor.handler_order == 1000

print("metadata_and_mro_ok")

# ---------------------------------------------------------------------------
# 2. Request: properties, headers, proxies, subclassing
# ---------------------------------------------------------------------------
req = ur.Request(
    "<URL:http://User.Example:8080/p/q?a=1#sec1>",
    headers={"x-first": "1", "Content-Type": "text/plain"},
)
assert req.full_url == "http://User.Example:8080/p/q?a=1#sec1"
assert req.get_full_url() == "http://User.Example:8080/p/q?a=1#sec1"
assert req.type == "http"
assert req.host == "User.Example:8080"
assert req.selector == "/p/q?a=1"
assert req.fragment == "sec1"
assert req.origin_req_host == "user.example"
assert req.unverifiable is False
assert req.get_method() == "GET"

# full_url setter & deleter
req.full_url = "https://other.test/new#frag2"
assert req.type == "https"
assert req.host == "other.test"
assert req.selector == "/new"
assert req.fragment == "frag2"
assert req.full_url == "https://other.test/new#frag2"

del req.full_url
assert req.full_url is None
assert req.fragment is None
assert req.selector == ""

# Re-assign full_url without fragment
req.full_url = "http://example.com/resource"
assert req.full_url == "http://example.com/resource"
assert req.fragment is None

# Header capitalization & precedence in header_items()
req.add_unredirected_header("x-shared", "from-unred")
req.add_header("x-shared", "from-hdr")
req.add_unredirected_header("x-only-unred", "u")
assert req.has_header("X-shared")
assert req.has_header("X-only-unred")
assert not req.has_header("x-shared")  # exact capitalized key check matches CPython
assert req.get_header("X-shared") == "from-hdr"
assert req.get_header("X-only-unred") == "u"
assert req.get_header("X-missing", "dflt") == "dflt"
hdr_dict = dict(req.header_items())
assert hdr_dict["X-shared"] == "from-hdr"
assert hdr_dict["X-only-unred"] == "u"
req.remove_header("X-shared")
assert not req.has_header("X-shared")

# data property & Content-length clearing
req.add_header("Content-length", "42")
req.data = b"payload"
assert req.data == b"payload"
assert not req.has_header("Content-length")
assert req.get_method() == "POST"
req.method = "PATCH"
assert req.get_method() == "PATCH"
del req.data
assert req.data is None

# HTTPS tunneling proxy vs HTTP proxy
req_https = ur.Request("https://secure.example:8443/api")
assert not req_https.has_proxy()
req_https.set_proxy("proxy.corp:3128", "http")
assert req_https._tunnel_host == "secure.example:8443"
assert req_https.host == "proxy.corp:3128"
assert req_https.type == "https"
assert not req_https.has_proxy()

req_http = ur.Request("http://plain.example/api")
req_http.set_proxy("proxy.corp:3128", "http")
assert req_http.host == "proxy.corp:3128"
assert req_http.selector == "http://plain.example/api"
assert req_http.has_proxy()

# request_host fallback to Host header
req_nohost = ur.Request("http:///localpath", headers={"Host": "Fallback.Host:9000"})
assert ur.request_host(req_nohost) == "fallback.host"


# Python subclass of Request
class CustomRequest(ur.Request):
    def get_method(self):
        return "CUSTOM"


creq = CustomRequest("http://example.com/sub")
assert isinstance(creq, ur.Request)
assert creq.get_method() == "CUSTOM"

print("request_native_ok")

# ---------------------------------------------------------------------------
# 3. Parsing & proxy helpers, host utilities
# ---------------------------------------------------------------------------
assert ur.parse_http_list('a="1,2", b=3, c="x\\"y", d=') == [
    'a="1,2"',
    "b=3",
    'c="x"y"',
    "d=",
]
assert ur.parse_keqv_list(['a="1,2"', "b=3", 'empty=""']) == {
    "a": "1,2",
    "b": "3",
    "empty": "",
}

assert ur._parse_proxy("http://user:pass@proxy.test:8080/ignored") == (
    "http",
    "user",
    "pass",
    "proxy.test:8080",
)
assert ur._parse_proxy("proxy.test:3128") == (None, None, None, "proxy.test:3128")
try:
    ur._parse_proxy("http:/bad")
    assert False, "expected ValueError"
except ValueError:
    pass

assert ur._proxy_bypass_winreg_override("intranet", "<local>;*.corp.net") is True
assert ur._proxy_bypass_winreg_override("app.corp.net:443", "<local>;*.corp.net") is True
assert ur._proxy_bypass_winreg_override("public.org", "<local>;*.corp.net") is False

mac_settings = {
    "exclude_simple": True,
    "exceptions": ["127.0.0.1", "10.0/16", "*.local"],
}
assert ur._proxy_bypass_macosx_sysconf("simplehost", mac_settings) is True
assert ur._proxy_bypass_macosx_sysconf("10.0.5.7", mac_settings) is True
assert ur._proxy_bypass_macosx_sysconf("10.1.5.7", mac_settings) is False
assert ur._proxy_bypass_macosx_sysconf("printer.local", mac_settings) is True
assert ur._proxy_bypass_macosx_sysconf("example.com", mac_settings) is False

assert isinstance(ur.localhost(), str) and len(ur.localhost()) > 0
assert isinstance(ur.thishost(), tuple) and len(ur.thishost()) >= 1
assert ur.noheaders().items() == []
assert isinstance(ur.ftperrors(), tuple) and len(ur.ftperrors()) >= 1

print("helpers_native_ok")

# ---------------------------------------------------------------------------
# 4. Password managers & Auth handlers (offline unit checks)
# ---------------------------------------------------------------------------
pm = ur.HTTPPasswordMgr()
assert pm.reduce_uri("http://example.com/a/b", True) == ("example.com:80", "/a/b")
assert pm.reduce_uri("http://example.com/a/b", False) == ("example.com", "/a/b")
assert pm.reduce_uri("https://example.com", True) == ("example.com:443", "/")
assert pm.reduce_uri("example.com:8080", True) == ("example.com:8080", "/")
assert pm.is_suburi(("example.com:80", "/app"), ("example.com:80", "/app/sub")) is True
assert pm.is_suburi(("example.com:80", "/app"), ("example.com:80", "/apple")) is False
pm.add_password("Zone", "http://example.com/app", "alice", "s3cr3t")
assert pm.find_user_password("Zone", "http://example.com/app/page") == ("alice", "s3cr3t")
assert pm.find_user_password("Zone", "http://example.com:80/app/page") == ("alice", "s3cr3t")
assert pm.find_user_password("Other", "http://example.com/app/page") == (None, None)

pm_def = ur.HTTPPasswordMgrWithDefaultRealm()
pm_def.add_password(None, ["http://example.com/a", "http://example.com/b"], "bob", "pw")
assert pm_def.find_user_password("AnyRealm", "http://example.com/b/1") == ("bob", "pw")

pm_prior = ur.HTTPPasswordMgrWithPriorAuth()
pm_prior.add_password("R", "http://example.com/api", "carol", "top", is_authenticated=True)
assert pm_prior.is_authenticated("http://example.com/api/v1") is True
assert pm_prior.is_authenticated("http://other.com/api") is None
basic_prior = ur.HTTPBasicAuthHandler(pm_prior)
req_pa = ur.Request("http://example.com/api/v1")
basic_prior.http_request(req_pa)
expected_b64 = base64.b64encode(b"carol:top").decode("ascii")
assert req_pa.get_header("Authorization") == f"Basic {expected_b64}"

# _parse_realm: quoted, single-quoted, unquoted warning, unsupported scheme
bh = ur.HTTPBasicAuthHandler()
assert list(bh._parse_realm('Basic realm="My Realm"')) == [("Basic", "My Realm")]
assert list(bh._parse_realm("Basic realm='Single'")) == [("Basic", "Single")]
with warnings.catch_warnings(record=True) as caught_w:
    warnings.simplefilter("always")
    assert list(bh._parse_realm("Basic realm=Unquoted")) == [("Basic", "Unquoted")]
    assert any(issubclass(w.category, UserWarning) for w in caught_w)

# Digest auth offline calculation
dh = ur.HTTPDigestAuthHandler()
dh.add_password("testrealm", "http://example.com/dir/index.html", "Mufasa", "Circle Of Life")
H_md5, KD_md5 = dh.get_algorithm_impls("MD5")
assert H_md5("abc") == hashlib.md5(b"abc").hexdigest()
assert KD_md5("s", "d") == hashlib.md5(b"s:d").hexdigest()
H_sha, _ = dh.get_algorithm_impls("SHA")
assert H_sha("abc") == hashlib.sha1(b"abc").hexdigest()
try:
    dh.get_algorithm_impls("UNKNOWN")
    assert False, "expected ValueError"
except ValueError:
    pass

dreq = ur.Request("http://example.com/dir/index.html")
chal = {
    "realm": "testrealm",
    "nonce": "dcd98b7102dd2f0e8b11d0f600bfb0c093",
    "qop": "auth",
    "opaque": "5ccc069c403ebaf9f0171e9517f40e41",
}
auth_str = dh.get_authorization(dreq, chal)
assert 'username="Mufasa"' in auth_str
assert 'realm="testrealm"' in auth_str
assert 'uri="/dir/index.html"' in auth_str
assert 'opaque="5ccc069c403ebaf9f0171e9517f40e41"' in auth_str
assert "qop=auth, nc=00000001" in auth_str

print("auth_offline_ok")

# ---------------------------------------------------------------------------
# 5. Custom BaseHandler, OpenerDirector, ProxyHandler, DataHandler, FileHandler
# ---------------------------------------------------------------------------
od = ur.OpenerDirector()
try:
    od.add_handler(object())
    assert False, "expected TypeError"
except TypeError:
    pass


class TeaPotHandler(ur.BaseHandler):
    def http_error_418(self, req, fp, code, msg, hdrs):
        body = fp.read()
        fp.close()
        return urllib.response.addinfourl(
            io.BytesIO(b"HANDLED_418:" + body), hdrs, req.full_url, code=200
        )


class MockProtoHandler(ur.BaseHandler):
    handler_order = 200

    def mock_open(self, req):
        return urllib.response.addinfourl(
            io.BytesIO(b"MOCK_BODY:" + req.selector.encode("ascii")),
            {"Content-Type": "text/plain"},
            req.full_url,
            code=200,
        )


class CustomProxyHandler(ur.ProxyHandler):
    pass


op = ur.build_opener(
    MockProtoHandler,
    TeaPotHandler,
    CustomProxyHandler({"ftp": "http://proxy.local:8080"}),
)
assert not any(type(h) is ur.ProxyHandler for h in op.handlers)
assert any(type(h) is CustomProxyHandler for h in op.handlers)

with op.open("mock://srv/hello") as r:
    assert r.read() == b"MOCK_BODY:/hello"

# ProxyHandler attaches <scheme>_open callables dynamically
ph = ur.ProxyHandler({"HTTP": "http://proxy.local:8080"})
assert callable(getattr(ph, "http_open", None))

# DataHandler
with ur.urlopen("data:text/plain;charset=utf-8,Hello%20World") as r:
    assert r.read() == b"Hello World"
    assert r.headers["Content-type"] == "text/plain;charset=utf-8"

with ur.urlopen("data:text/plain;base64,SGVsbG8gQmFzZTY0") as r:
    assert r.read() == b"Hello Base64"
    assert r.headers["Content-type"] == "text/plain"

# FileHandler
with tempfile.TemporaryDirectory() as tmpdir:
    fpath = os.path.join(tmpdir, "note.txt")
    with open(fpath, "wb") as f:
        f.write(b"file-handler-content")
    p = ur.pathname2url(fpath)
    furl = "file:" + p if p.startswith("///") else "file://" + p
    with ur.urlopen(furl) as r:
        assert r.read() == b"file-handler-content"
        assert r.headers["Content-length"] == "20"

print("handlers_offline_ok")

# ---------------------------------------------------------------------------
# 6. Legacy URLopener / FancyURLopener (with DeprecationWarning)
# ---------------------------------------------------------------------------
with warnings.catch_warnings(record=True) as wlist:
    warnings.simplefilter("always")
    legacy_op = ur.FancyURLopener({})
    assert any(issubclass(w.category, DeprecationWarning) for w in wlist)
legacy_op.addheader("X-Legacy", "1")
assert ("X-Legacy", "1") in legacy_op.addheaders
with legacy_op.open("data:text/plain,legacy%20ok") as r:
    assert "legacy ok" in r.read()
legacy_op.close()

print("legacy_opener_ok")

# ---------------------------------------------------------------------------
# 7. Real loopback HTTP server: GET, POST, headers, 302/303/307/308 redirects,
#    404 HTTPError, 418 custom handler, Basic Auth 401, Digest Auth 401,
#    urlretrieve + urlcleanup + ContentTooShortError
# ---------------------------------------------------------------------------
_SERVER_CODE = r'''
import base64
import hashlib
import http.server
import sys

BASIC_EXPECTED = "Basic " + base64.b64encode(b"alice:secret").decode("ascii")
DIGEST_NONCE = "0123456789abcdef"
DIGEST_REALM = "digest-zone"

def _verify_digest(auth_hdr, method, uri):
    if not auth_hdr.startswith("Digest "):
        return False
    parts = {}
    for item in auth_hdr[7:].split(","):
        if "=" in item:
            k, v = item.strip().split("=", 1)
            parts[k.strip()] = v.strip().strip('"')
    if parts.get("username") != "bob" or parts.get("realm") != DIGEST_REALM:
        return False
    if parts.get("nonce") != DIGEST_NONCE:
        return False
    ha1 = hashlib.md5(f"bob:{DIGEST_REALM}:digestpw".encode("ascii")).hexdigest()
    ha2 = hashlib.md5(f"{method}:{uri}".encode("ascii")).hexdigest()
    nc = parts.get("nc", "")
    cnonce = parts.get("cnonce", "")
    qop = parts.get("qop", "")
    raw = f"{ha1}:{DIGEST_NONCE}:{nc}:{cnonce}:{qop}:{ha2}"
    expected = hashlib.md5(raw.encode("ascii")).hexdigest()
    return parts.get("response") == expected

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format, *args):
        pass

    def _send(self, code, body, headers=None, reason=None):
        self.send_response(code, reason)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        if headers:
            for k, v in headers.items():
                self.send_header(k, v)
        self.end_headers()
        if body:
            self.wfile.write(body)

    def do_GET(self):
        if self.path == "/__shutdown":
            self._send(200, b"bye")
            self.server._done = True
            return
        if self.path == "/echo":
            hdr = self.headers.get("X-Custom", "")
            self._send(200, f"GET:{hdr}".encode("utf-8"), {"Content-Type": "text/plain"})
            return
        if self.path == "/redir302":
            self._send(302, b"go", {"Location": "/dest"})
            return
        if self.path == "/redir307":
            self._send(307, b"go307", {"Location": "/dest"})
            return
        if self.path == "/dest":
            self._send(200, f"DEST:{self.command}".encode("utf-8"))
            return
        if self.path == "/missing":
            self._send(404, b"no-such-page", {"X-Why": "missing"})
            return
        if self.path == "/teapot":
            self._send(418, b"short-and-stout", reason="I'm a teapot")
            return
        if self.path == "/basic":
            if self.headers.get("Authorization") == BASIC_EXPECTED:
                self._send(200, b"BASIC_OK")
            else:
                self._send(401, b"need basic", {"WWW-Authenticate": 'Basic realm="basic-zone"'})
            return
        if self.path == "/digest":
            auth = self.headers.get("Authorization", "")
            if _verify_digest(auth, "GET", "/digest"):
                self._send(200, b"DIGEST_OK")
            else:
                chal = f'Digest realm="{DIGEST_REALM}", qop="auth", nonce="{DIGEST_NONCE}"'
                self._send(401, b"need digest", {"WWW-Authenticate": chal})
            return
        if self.path == "/file":
            self._send(200, b"abcdef0123456789")
            return
        if self.path == "/short":
            self.send_response(200)
            self.send_header("Content-Length", "100")
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(b"only10byte")
            return
        self._send(400, b"bad")

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length) if length > 0 else b""
        if self.path == "/post":
            self._send(200, b"POST:" + body)
            return
        if self.path == "/post303":
            self._send(303, b"see other", {"Location": "/dest"})
            return
        if self.path == "/post307":
            self._send(307, b"temp post", {"Location": "/dest"})
            return
        self._send(400, b"bad post")

with http.server.HTTPServer(("127.0.0.1", 0), Handler) as srv:
    srv._done = False
    sys.stdout.write(f"READY {srv.server_address[1]}\n")
    sys.stdout.flush()
    while not srv._done:
        srv.handle_request()
'''

proc = subprocess.Popen(
    [sys.executable, "-c", _SERVER_CODE],
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
)
try:
    ready = proc.stdout.readline().decode("ascii").strip()
    assert ready.startswith("READY "), f"unexpected ready: {ready!r}"
    port = int(ready.split()[1])
    base = f"http://127.0.0.1:{port}"

    # GET + custom header
    req1 = ur.Request(f"{base}/echo", headers={"X-Custom": "native-rust"})
    with ur.urlopen(req1, timeout=5) as r:
        assert r.status == 200
        assert r.read() == b"GET:native-rust"

    # POST
    with ur.urlopen(f"{base}/post", data=b"a=1&b=2", timeout=5) as r:
        assert r.status == 200
        assert r.read() == b"POST:a=1&b=2"

    # 302 and 307 GET redirects
    with ur.urlopen(f"{base}/redir302", timeout=5) as r:
        assert r.read() == b"DEST:GET"
        assert r.geturl() == f"{base}/dest"
    with ur.urlopen(f"{base}/redir307", timeout=5) as r:
        assert r.read() == b"DEST:GET"
        assert r.geturl() == f"{base}/dest"

    # 303 POST -> GET redirect
    with ur.urlopen(f"{base}/post303", data=b"body", timeout=5) as r:
        assert r.read() == b"DEST:GET"
        assert r.geturl() == f"{base}/dest"

    # 307 POST -> raises HTTPError 307 (CPython 3.12 semantics)
    try:
        ur.urlopen(f"{base}/post307", data=b"body", timeout=5)
        assert False, "expected HTTPError 307 for POST"
    except urllib.error.HTTPError as e:
        assert e.code == 307
        e.close()

    # 404 HTTPError with readable body & headers
    try:
        ur.urlopen(f"{base}/missing", timeout=5)
        assert False, "expected HTTPError 404"
    except urllib.error.HTTPError as e:
        assert e.code == 404
        assert e.headers["X-Why"] == "missing"
        with e as fp:
            assert fp.read() == b"no-such-page"

    # Custom http_error_418 handler
    tea_opener = ur.build_opener(TeaPotHandler)
    with tea_opener.open(f"{base}/teapot", timeout=5) as r:
        assert r.status == 200
        assert r.read() == b"HANDLED_418:short-and-stout"

    # HTTPBasicAuthHandler 401 challenge/response
    bpm = ur.HTTPPasswordMgrWithDefaultRealm()
    bpm.add_password("basic-zone", base, "alice", "secret")
    basic_opener = ur.build_opener(ur.HTTPBasicAuthHandler(bpm))
    with basic_opener.open(f"{base}/basic", timeout=5) as r:
        assert r.status == 200
        assert r.read() == b"BASIC_OK"

    # HTTPDigestAuthHandler 401 challenge/response
    dpm = ur.HTTPPasswordMgrWithDefaultRealm()
    dpm.add_password("digest-zone", base, "bob", "digestpw")
    digest_opener = ur.build_opener(ur.HTTPDigestAuthHandler(dpm))
    with digest_opener.open(f"{base}/digest", timeout=5) as r:
        assert r.status == 200
        assert r.read() == b"DIGEST_OK"

    # urlretrieve into temp file + urlcleanup
    dl_file, dl_hdrs = ur.urlretrieve(f"{base}/file")
    assert os.path.isfile(dl_file)
    with open(dl_file, "rb") as f:
        assert f.read() == b"abcdef0123456789"
    assert dl_hdrs["Content-Length"] == "16"
    ur.urlcleanup()
    assert not os.path.exists(dl_file)

    # urlretrieve ContentTooShortError
    with tempfile.TemporaryDirectory() as tmpdir:
        short_dest = os.path.join(tmpdir, "short.bin")
        try:
            ur.urlretrieve(f"{base}/short", short_dest)
            assert False, "expected ContentTooShortError"
        except urllib.error.ContentTooShortError as err:
            assert "10" in str(err) and "100" in str(err)
            assert err.content[0] == short_dest

    # Clean shutdown
    with ur.urlopen(f"{base}/__shutdown", timeout=5) as r:
        assert r.read() == b"bye"
finally:
    try:
        proc.wait(timeout=10)
    except Exception:
        proc.kill()
        proc.wait(timeout=5)
    if proc.stdout:
        proc.stdout.close()
    if proc.stderr:
        proc.stderr.close()

assert proc.returncode == 0
print("loopback_native_ok")
print("urllib_request_native_all_ok")
