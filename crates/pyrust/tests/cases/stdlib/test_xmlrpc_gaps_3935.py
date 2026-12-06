import datetime
import decimal
import gzip
import io
import os
import pydoc
import re
import subprocess
import sys
import urllib.request as ureq
import xmlrpc.client as xc
import xmlrpc.server as xs

# ---------------------------------------------------------------------------
# 1. xmlrpc.client aliases, WRAPPERS, Fast*, escape
# ---------------------------------------------------------------------------
assert xc.Server is xc.ServerProxy
assert xc.Boolean is bool
assert xc.boolean is bool
assert xc.boolean(1) is True
assert xc.boolean(0) is False
assert xc.WRAPPERS == (xc.DateTime, xc.Binary)
assert xc.FastParser is None
assert xc.FastMarshaller is None
assert xc.FastUnmarshaller is None
assert xc.escape("a & <b> > c") == "a &amp; &lt;b&gt; &gt; c"
assert xc.escape("plain 'quoted' \"text\"") == "plain 'quoted' \"text\""
print("client_aliases_ok")

# ---------------------------------------------------------------------------
# 2. gzip_encode, gzip_decode, GzipDecodedResponse
# ---------------------------------------------------------------------------
raw_payload = b"hello xmlrpc gzip payload! " * 40
compressed = xc.gzip_encode(raw_payload)
assert isinstance(compressed, bytes)
assert compressed[:2] == b"\x1f\x8b"
assert xc.gzip_decode(compressed) == raw_payload
assert xc.gzip_decode(compressed, max_decode=len(raw_payload)) == raw_payload
assert xc.gzip_decode(compressed, max_decode=-1) == raw_payload

try:
    xc.gzip_decode(compressed, max_decode=len(raw_payload) - 1)
    assert False, "expected ValueError for max_decode exceeded"
except ValueError as e:
    assert str(e) == "max gzipped payload length exceeded"

try:
    xc.gzip_decode(b"not valid gzip data")
    assert False, "expected ValueError for invalid gzip data"
except ValueError as e:
    assert str(e) == "invalid data"

assert issubclass(xc.GzipDecodedResponse, gzip.GzipFile)


class FakeGzipResp:
    def __init__(self, data):
        self._data = data

    def read(self):
        return self._data


gdr = xc.GzipDecodedResponse(FakeGzipResp(compressed))
chunks = []
while True:
    c = gdr.read(64)
    if not c:
        break
    chunks.append(c)
gdr.close()
assert b"".join(chunks) == raw_payload
assert gdr.io.closed
print("client_gzip_ok")

# ---------------------------------------------------------------------------
# 3. Marshaller.dispatch + dump_* methods
# ---------------------------------------------------------------------------
assert isinstance(xc.Marshaller.dispatch, dict)
expected_m_keys = {
    type(None),
    bool,
    int,
    float,
    str,
    bytes,
    bytearray,
    tuple,
    list,
    dict,
    datetime.datetime,
    xc.DateTime,
    xc.Binary,
    "_arbitrary_instance",
}
assert set(xc.Marshaller.dispatch.keys()) == expected_m_keys
assert xc.Marshaller.dump_int is xc.Marshaller.dump_long
assert xc.Marshaller.dispatch[int] is xc.Marshaller.dump_long
assert xc.Marshaller.dispatch[bool] is xc.Marshaller.dump_bool
assert xc.Marshaller.dispatch[type(None)] is xc.Marshaller.dump_nil
assert xc.Marshaller.dispatch[float] is xc.Marshaller.dump_double
assert xc.Marshaller.dispatch[str] is xc.Marshaller.dump_unicode
assert xc.Marshaller.dispatch[bytes] is xc.Marshaller.dump_bytes
assert xc.Marshaller.dispatch[bytearray] is xc.Marshaller.dump_bytes
assert xc.Marshaller.dispatch[tuple] is xc.Marshaller.dump_array
assert xc.Marshaller.dispatch[list] is xc.Marshaller.dump_array
assert xc.Marshaller.dispatch[dict] is xc.Marshaller.dump_struct
assert xc.Marshaller.dispatch[datetime.datetime] is xc.Marshaller.dump_datetime
assert xc.Marshaller.dispatch[xc.DateTime] is xc.Marshaller.dump_instance
assert xc.Marshaller.dispatch[xc.Binary] is xc.Marshaller.dump_instance
assert xc.Marshaller.dispatch["_arbitrary_instance"] is xc.Marshaller.dump_instance

m = xc.Marshaller(allow_none=True)
assert m.encoding is None
assert m.allow_none is True
assert m.memo == {}
assert m.data is None

# Direct dump_* calls
buf = []
m.dump_nil(None, buf.append)
assert "".join(buf) == "<value><nil/></value>"

buf = []
m.dump_bool(True, buf.append)
m.dump_bool(False, buf.append)
assert "".join(buf) == "<value><boolean>1</boolean></value>\n<value><boolean>0</boolean></value>\n"

buf = []
m.dump_int(123, buf.append)
assert "".join(buf) == "<value><int>123</int></value>\n"

buf = []
m.dump_double(2.5, buf.append)
assert "".join(buf) == "<value><double>2.5</double></value>\n"

buf = []
m.dump_unicode("a<b&c>", buf.append)
assert "".join(buf) == "<value><string>a&lt;b&amp;c&gt;</string></value>\n"

buf = []
m.dump_unicode("hi", buf.append, escape=lambda s: s.upper())
assert "".join(buf) == "<value><string>HI</string></value>\n"

buf = []
m.dump_bytes(bytearray(b"abc"), buf.append)
assert "".join(buf) == "<value><base64>\nYWJj\n</base64></value>\n"

buf = []
m.dump_datetime(datetime.datetime(2026, 5, 1, 9, 8, 7), buf.append)
assert "".join(buf) == "<value><dateTime.iso8601>20260501T09:08:07</dateTime.iso8601></value>\n"


class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y


pt_xml = m.dumps((Point(3, 4),))
assert xc.loads("<methodResponse>" + pt_xml + "</methodResponse>") == (({"x": 3, "y": 4},), None)


class SubStr(str):
    pass


try:
    m.dumps((SubStr("nope"),))
    assert False, "expected TypeError for str subclass"
except TypeError:
    pass

# Recursive list/dict detection
rec_list = []
rec_list.append(rec_list)
try:
    m.dumps((rec_list,))
    assert False, "expected TypeError for recursive list"
except TypeError as e:
    assert "recursive" in str(e)

rec_dict = {}
rec_dict["self"] = rec_dict
try:
    m.dumps((rec_dict,))
    assert False, "expected TypeError for recursive dict"
except TypeError as e:
    assert "recursive" in str(e)


# Custom Marshaller dispatch override
class Tag:
    def __init__(self, label):
        self.label = label


class CustomMarshaller(xc.Marshaller):
    dispatch = dict(xc.Marshaller.dispatch)

    def dump_tag(self, value, write):
        write("<value><string>TAG:" + value.label + "</string></value>\n")

    dispatch[Tag] = dump_tag


cm = CustomMarshaller()
tag_xml = cm.dumps((Tag("ok"),))
assert xc.loads("<methodResponse>" + tag_xml + "</methodResponse>") == (("TAG:ok",), None)
print("marshaller_dispatch_ok")

# ---------------------------------------------------------------------------
# 4. Unmarshaller.dispatch + end_* methods
# ---------------------------------------------------------------------------
assert isinstance(xc.Unmarshaller.dispatch, dict)
expected_u_keys = {
    "array",
    "base64",
    "bigdecimal",
    "biginteger",
    "boolean",
    "dateTime.iso8601",
    "double",
    "fault",
    "float",
    "i1",
    "i2",
    "i4",
    "i8",
    "int",
    "methodName",
    "name",
    "nil",
    "params",
    "string",
    "struct",
    "value",
}
assert set(xc.Unmarshaller.dispatch.keys()) == expected_u_keys
assert xc.Unmarshaller.dispatch["i8"] is xc.Unmarshaller.end_int
assert xc.Unmarshaller.dispatch["bigdecimal"] is xc.Unmarshaller.end_bigdecimal
assert xc.Unmarshaller.dispatch["name"] is xc.Unmarshaller.end_string
assert xc.Unmarshaller.dispatch["dateTime.iso8601"] is xc.Unmarshaller.end_dateTime

u = xc.Unmarshaller()
u.xml(None, None)
u.end_nil("")
u.end_boolean("1")
u.end_boolean("0")
u.end_int("42")
u.end_double("3.25")
u.end_bigdecimal("123.456")
u.end_string("hello")
u.end_base64("YWJj")
u.end_dateTime("20260501T12:30:45")
u.end_dispatch("i8", "9000000000")
u.end_params("")
res = u.close()
assert res[0] is None
assert res[1] is True
assert res[2] is False
assert res[3] == 42
assert res[4] == 3.25
assert res[5] == decimal.Decimal("123.456")
assert res[6] == "hello"
assert isinstance(res[7], xc.Binary) and res[7].data == b"abc"
assert isinstance(res[8], xc.DateTime) and res[8].value == "20260501T12:30:45"
assert res[9] == 9000000000

# bigdecimal through loads()
bd_xml = (
    "<?xml version='1.0'?>"
    "<methodResponse><params>"
    "<param><value><bigdecimal>9876543210.125</bigdecimal></value></param>"
    "</params></methodResponse>"
)
assert xc.loads(bd_xml) == ((decimal.Decimal("9876543210.125"),), None)

# Unknown tag inside <value> raises ResponseError
bad_tag_xml = (
    "<?xml version='1.0'?>"
    "<methodResponse><params>"
    "<param><value><bogustag>1</bogustag></value></param>"
    "</params></methodResponse>"
)
try:
    xc.loads(bad_tag_xml)
    assert False, "expected ResponseError for unknown tag"
except xc.ResponseError:
    pass

# Bad boolean raises TypeError
try:
    u2 = xc.Unmarshaller()
    u2.end_boolean("2")
    assert False, "expected TypeError for bad boolean"
except TypeError:
    pass
print("unmarshaller_dispatch_ok")

# ---------------------------------------------------------------------------
# 5. Transport hooks (send_request, send_headers, send_content, parse_response)
# ---------------------------------------------------------------------------
t = xc.Transport()
assert t.accept_gzip_encoding is True
assert t.encode_threshold is None
assert t.user_agent.startswith("Python-xmlrpc/")
host, extra, x509 = t.get_host_info("alice:secret@example.com:8080")
assert host == "example.com:8080"
assert extra == [("Authorization", "Basic YWxpY2U6c2VjcmV0")]
assert x509 == {}


class MockConn:
    def __init__(self):
        self.debug = 0
        self.req = None
        self.headers = []
        self.body = None

    def set_debuglevel(self, lvl):
        self.debug = lvl

    def putrequest(self, method, handler, skip_accept_encoding=False):
        self.req = (method, handler, skip_accept_encoding)

    def putheader(self, k, v):
        self.headers.append((k, v))

    def endheaders(self, body):
        self.body = body


class HookTransport(xc.Transport):
    def __init__(self, conn, **kw):
        super().__init__(**kw)
        self._mock_conn = conn

    def make_connection(self, host):
        return self._mock_conn


mc1 = MockConn()
ht1 = HookTransport(mc1, headers=[("X-Custom", "1")])
ht1.encode_threshold = 5
ht1.send_request("example.com", "/RPC2", b"<methodCall/>", False)
assert mc1.req == ("POST", "/RPC2", True)
hdr_dict = dict(mc1.headers)
assert hdr_dict["X-Custom"] == "1"
assert hdr_dict["Accept-Encoding"] == "gzip"
assert hdr_dict["Content-Type"] == "text/xml"
assert hdr_dict["Content-Encoding"] == "gzip"
assert xc.gzip_decode(mc1.body) == b"<methodCall/>"


# Transport.parse_response with gzipped response stream
class MockHTTPResponse:
    def __init__(self, raw_bytes, encoding=""):
        self._bio = io.BytesIO(raw_bytes)
        self._encoding = encoding

    def getheader(self, name, default=""):
        if name.lower() == "content-encoding":
            return self._encoding
        return default

    def read(self, amt=None):
        return self._bio.read(amt)


resp_xml = xc.dumps((777,), methodresponse=True).encode("utf-8")
ht1.verbose = False
assert ht1.parse_response(MockHTTPResponse(resp_xml)) == (777,)
assert ht1.parse_response(MockHTTPResponse(xc.gzip_encode(resp_xml), "gzip")) == (777,)

st = xc.SafeTransport(context="dummy-ctx")
assert isinstance(st, xc.Transport)
assert st.context == "dummy-ctx"
print("transport_hooks_ok")

# ---------------------------------------------------------------------------
# 6. SimpleXMLRPCRequestHandler.aepattern, accept_encodings, decode_request_content
# ---------------------------------------------------------------------------
assert xs.SimpleXMLRPCRequestHandler.rpc_paths == ("/", "/RPC2", "/pydoc.css")
assert xs.SimpleXMLRPCRequestHandler.wbufsize == -1
assert xs.SimpleXMLRPCRequestHandler.disable_nagle_algorithm is True
assert xs.SimpleXMLRPCRequestHandler.encode_threshold == 1400
assert isinstance(xs.SimpleXMLRPCRequestHandler.aepattern, re.Pattern)


class DummyHandler(xs.SimpleXMLRPCRequestHandler):
    def __init__(self, headers):
        self.headers = headers
        self.responses = []
        self.sent_headers = []
        self.ended = False

    def send_response(self, code, message=None):
        self.responses.append((code, message))

    def send_header(self, k, v):
        self.sent_headers.append((k, v))

    def end_headers(self):
        self.ended = True


dh = DummyHandler({"Accept-Encoding": "gzip, deflate;q=0.5, br; q=0.8"})
encs = dh.accept_encodings()
assert encs == {"gzip": 1.0, "deflate": 0.5, "br": 0.8}
assert DummyHandler({}).accept_encodings() == {}

# decode_request_content: identity
dh_id = DummyHandler({})
assert dh_id.decode_request_content(b"hello") == b"hello"
assert dh_id.responses == []

# decode_request_content: valid gzip
dh_gz = DummyHandler({"content-encoding": "gzip"})
assert dh_gz.decode_request_content(xc.gzip_encode(b"compressed-body")) == b"compressed-body"
assert dh_gz.responses == []

# decode_request_content: corrupt gzip -> 400
dh_bad = DummyHandler({"content-encoding": "gzip"})
assert dh_bad.decode_request_content(b"corrupt") is None
assert dh_bad.responses[0][0] == 400
assert dh_bad.ended is True

# decode_request_content: unsupported encoding -> 501
dh_501 = DummyHandler({"content-encoding": "br"})
assert dh_501.decode_request_content(b"xyz") is None
assert dh_501.responses[0][0] == 501
assert dh_501.ended is True
print("request_handler_encodings_ok")

# ---------------------------------------------------------------------------
# 7. ServerHTMLDoc
# ---------------------------------------------------------------------------
assert issubclass(xs.ServerHTMLDoc, pydoc.HTMLDoc)
doc = xs.ServerHTMLDoc()


def sample_fn(x, y=1):
    """Add x and y. See PEP 8, RFC 1952, and https://example.com/."""
    return x + y


routine_html = doc.docroutine(sample_fn, "sample_fn")
assert '<a name="-sample_fn"><strong>sample_fn</strong></a>(x, y=1)' in routine_html
assert 'href="https://peps.python.org/pep-0008/"' in routine_html
assert 'href="https://www.rfc-editor.org/rfc/rfc1952.txt"' in routine_html
assert 'href="https://example.com"' in routine_html

tuple_routine = doc.docroutine(("(a, b)", "Tuple doc with self.x"), "custom_fn")
assert '<a name="-custom_fn"><strong>custom_fn</strong></a>(a, b)' in tuple_routine
assert "self.<strong>x</strong>" in tuple_routine

srv_html = doc.docserver("Demo & Server", "Top doc for sample_fn()", {"sample_fn": sample_fn})
assert "Demo &amp; Server" in srv_html
assert 'href="#-sample_fn"' in srv_html
assert "Methods" in srv_html

page_html = doc.page("My Title", "<p>Body</p>")
assert page_html == (
    '<!DOCTYPE>\n'
    '<html lang="en">\n'
    '<head>\n'
    '<meta charset="utf-8">\n'
    '<title>Python: My Title</title>\n'
    '<link rel="stylesheet" type="text/css" href="/pydoc.css">'
    '</head><body><p>Body</p></body></html>'
)
other_html = doc.docother(42, "num")
assert "num" in other_html and "42" in other_html
print("server_html_doc_ok")

# ---------------------------------------------------------------------------
# 8. CGIXMLRPCRequestHandler & DocCGIXMLRPCRequestHandler
# ---------------------------------------------------------------------------
assert issubclass(xs.CGIXMLRPCRequestHandler, xs.SimpleXMLRPCDispatcher)
assert issubclass(xs.DocCGIXMLRPCRequestHandler, xs.CGIXMLRPCRequestHandler)
assert issubclass(xs.DocCGIXMLRPCRequestHandler, xs.XMLRPCDocGenerator)


def capture_cgi(fn):
    raw_out = io.BytesIO()
    wrapper = io.TextIOWrapper(raw_out, encoding="utf-8", newline="\n")
    old_stdout = sys.stdout
    sys.stdout = wrapper
    try:
        fn()
        wrapper.flush()
    finally:
        sys.stdout = old_stdout
    return raw_out.getvalue()


cgi = xs.CGIXMLRPCRequestHandler()
cgi.register_function(lambda a, b: a + b, "add")

# handle_xmlrpc
req_xml = xc.dumps((15, 27), "add")
out_bytes = capture_cgi(lambda: cgi.handle_xmlrpc(req_xml))
hdrs_raw, body_raw = out_bytes.split(b"\n\n", 1)
assert b"Content-Type: text/xml" in hdrs_raw
assert f"Content-Length: {len(body_raw)}".encode("ascii") in hdrs_raw
assert xc.loads(body_raw) == ((42,), None)

# handle_get on CGIXMLRPCRequestHandler -> 400
get_bytes = capture_cgi(lambda: cgi.handle_get())
get_hdrs, get_body = get_bytes.split(b"\n\n", 1)
assert b"Status: 400 Bad Request" in get_hdrs
assert b"400" in get_body

# handle_request with REQUEST_METHOD=POST + stdin
old_env_rm = os.environ.get("REQUEST_METHOD")
old_env_cl = os.environ.get("CONTENT_LENGTH")
old_stdin = sys.stdin
try:
    os.environ["REQUEST_METHOD"] = "POST"
    os.environ["CONTENT_LENGTH"] = str(len(req_xml))
    sys.stdin = io.StringIO(req_xml)
    post_bytes = capture_cgi(lambda: cgi.handle_request())
    _, post_body = post_bytes.split(b"\n\n", 1)
    assert xc.loads(post_body) == ((42,), None)

    # handle_request with REQUEST_METHOD=GET on DocCGIXMLRPCRequestHandler
    doc_cgi = xs.DocCGIXMLRPCRequestHandler()
    doc_cgi.set_server_title("CGI Doc Title")
    doc_cgi.set_server_name("CGI Doc Name")

    def greet(who):
        """Say hello."""
        return "hi " + who

    doc_cgi.register_function(greet)
    os.environ["REQUEST_METHOD"] = "GET"
    doc_bytes = capture_cgi(lambda: doc_cgi.handle_request())
    doc_hdrs, doc_body = doc_bytes.split(b"\n\n", 1)
    assert b"Content-Type: text/html" in doc_hdrs
    assert f"Content-Length: {len(doc_body)}".encode("ascii") in doc_hdrs
    doc_text = doc_body.decode("utf-8")
    assert "CGI Doc Title" in doc_text
    assert "CGI Doc Name" in doc_text
    assert "greet" in doc_text
    assert "Say&nbsp;hello." in doc_text
finally:
    sys.stdin = old_stdin
    if old_env_rm is None:
        if "REQUEST_METHOD" in os.environ:
            del os.environ["REQUEST_METHOD"]
    else:
        os.environ["REQUEST_METHOD"] = old_env_rm
    if old_env_cl is None:
        if "CONTENT_LENGTH" in os.environ:
            del os.environ["CONTENT_LENGTH"]
    else:
        os.environ["CONTENT_LENGTH"] = old_env_cl
print("cgi_handlers_ok")

# ---------------------------------------------------------------------------
# 9. MultiPathXMLRPCServer (unit + real loopback routing to /rpc1 and /rpc2)
# ---------------------------------------------------------------------------
assert issubclass(xs.MultiPathXMLRPCServer, xs.SimpleXMLRPCServer)

mp_unit = xs.MultiPathXMLRPCServer(("127.0.0.1", 0), bind_and_activate=False)
d1 = xs.SimpleXMLRPCDispatcher()
d1.register_function(lambda: "one", "who")
d2 = xs.SimpleXMLRPCDispatcher()
d2.register_function(lambda: "two", "who")
assert mp_unit.add_dispatcher("/one", d1) is d1
assert mp_unit.add_dispatcher("/two", d2) is d2
assert mp_unit.get_dispatcher("/one") is d1
assert mp_unit.get_dispatcher("/two") is d2
try:
    mp_unit.get_dispatcher("/missing")
    assert False, "expected KeyError"
except KeyError:
    pass

who_req = xc.dumps((), "who").encode("utf-8")
assert xc.loads(mp_unit._marshaled_dispatch(who_req, path="/one")) == (("one",), None)
assert xc.loads(mp_unit._marshaled_dispatch(who_req, path="/two")) == (("two",), None)
try:
    xc.loads(mp_unit._marshaled_dispatch(who_req, path="/missing"))
    assert False, "expected Fault for missing path"
except xc.Fault as f:
    assert f.faultCode == 1

_MP_SERVER_CODE = '''
import sys
import xmlrpc.server as xs

class MultiHandler(xs.SimpleXMLRPCRequestHandler):
    rpc_paths = ("/rpc1", "/rpc2")
    encode_threshold = 100

with xs.MultiPathXMLRPCServer(("127.0.0.1", 0), requestHandler=MultiHandler, logRequests=False) as srv:
    disp1 = xs.SimpleXMLRPCDispatcher()
    disp1.register_function(lambda x: f"rpc1:{x}", "echo")
    disp1.register_function(lambda n: "A" * n, "big")

    disp2 = xs.SimpleXMLRPCDispatcher()
    disp2.register_function(lambda x: f"rpc2:{x}", "echo")

    srv.add_dispatcher("/rpc1", disp1)
    srv.add_dispatcher("/rpc2", disp2)

    port = srv.server_address[1]
    sys.stdout.write(f"READY {port}\\n")
    sys.stdout.flush()
    for _ in range(4):
        srv.handle_request()
'''

proc = subprocess.Popen(
    [sys.executable, "-c", _MP_SERVER_CODE],
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
)
try:
    ready = proc.stdout.readline().decode("ascii").strip()
    assert ready.startswith("READY "), ready
    port = int(ready.split()[1])

    with xc.Server(f"http://127.0.0.1:{port}/rpc1") as p1:
        assert p1.echo("hi") == "rpc1:hi"
        # Trigger gzip response (size > 100)
        assert p1.big(500) == "A" * 500
        # Trigger gzip request encoding too
        p1("transport").encode_threshold = 10
        assert p1.echo("gzip-req") == "rpc1:gzip-req"

    with xc.ServerProxy(f"http://127.0.0.1:{port}/rpc2") as p2:
        assert p2.echo("hi") == "rpc2:hi"
finally:
    if proc.poll() is None:
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()
            proc.wait()
assert proc.returncode == 0
print("multipath_loopback_ok")
print("xmlrpc_gaps_3935_all_ok")
