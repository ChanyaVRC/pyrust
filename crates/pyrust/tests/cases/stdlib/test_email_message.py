"""CPython 3.12 parity tests for email.message (issue #3620)."""

import email
import email.charset
import email.errors
import email.generator
import email.iterators
import email.message
import email.policy
import email.utils
import inspect
import re
from email import policy as policies
from email._policybase import compat32
from email.charset import Charset
from email.message import EmailMessage, Message, MIMEPart

M = email.message


def show(label, value):
    print(label, re.sub(r"0x[0-9a-fA-F]+", "0xADDR", repr(value)))


def raises(label, exc_type, func, *args, **kwargs):
    try:
        result = func(*args, **kwargs)
    except Exception as exc:
        ok = exc_type.__name__ if isinstance(exc, exc_type) else "UNEXPECTED"
        print(label, "raised", type(exc).__name__, ok, exc)
    else:
        print(label, "returned", repr(result))


def raises_type(label, exc_type, func, *args, **kwargs):
    # Argument-binding errors only compare the exception type.
    try:
        func(*args, **kwargs)
    except Exception as exc:
        ok = exc_type.__name__ if isinstance(exc, exc_type) else "UNEXPECTED"
        print(label, "raised", type(exc).__name__, ok)
    else:
        print(label, "returned")


def flat(msg, **kw):
    """as_string() with the random boundary replaced."""
    text = msg.as_string(**kw)
    boundary = msg.get_boundary()
    if boundary:
        text = text.replace(boundary, "BOUNDARY")
    return text


# --- module surface -------------------------------------------------------

print("all", M.__all__)
print("names", [n for n in vars(M) if not n.startswith("__")])
print("module doc", M.__doc__)
print("imports", M.utils is email.utils, M.errors is email.errors, M.compat32 is compat32)
print("charset", M._charset is email.charset, M.Charset is Charset)
print("SEMISPACE", repr(M.SEMISPACE), M.tspecials.pattern)
print("Message doc", Message.__doc__.splitlines()[0])
print("MIMEPart doc", MIMEPart.__doc__, "EmailMessage doc", EmailMessage.__doc__)
print("mro", [c.__name__ for c in EmailMessage.__mro__])
print("module of classes", Message.__module__, MIMEPart.__module__, EmailMessage.__module__)
print("qualnames", Message.__qualname__, MIMEPart.__qualname__, EmailMessage.__qualname__)
print("body types", sorted(MIMEPart._body_types))
print("method names", Message.get.__name__, Message.get.__qualname__, MIMEPart.get_body.__qualname__)
print("method docs", Message.get.__doc__.splitlines()[0], Message.walk.__doc__.splitlines()[0])
print("no docs", MIMEPart.get_body.__doc__ is not None, MIMEPart.clear.__doc__)
for name in ["set_param", "get_params", "get_param", "add_header", "get_payload", "as_string", "walk"]:
    print("sig Message." + name, inspect.signature(getattr(Message, name)))
for name in ["get_body", "get_content", "set_content", "_add_multipart", "make_mixed", "as_string"]:
    print("sig MIMEPart." + name, inspect.signature(getattr(MIMEPart, name)))
print("sig EmailMessage.set_content", inspect.signature(EmailMessage.set_content))
for name in ["_splitparam", "_formatparam", "_parseparam", "_unquotevalue", "_decode_uu"]:
    print("sig", name, inspect.signature(getattr(M, name)))

# --- module helpers -------------------------------------------------------

show("splitparam", [M._splitparam(x) for x in ["text/plain", " a ; b=c ; d", "x;", ";"]])
show("formatparam", [
    M._formatparam("name"),
    M._formatparam("name", ""),
    M._formatparam("name", "value"),
    M._formatparam("name", "value", quote=False),
    M._formatparam("name", "a b", quote=False),
    M._formatparam("name", 'q"uote\\', quote=True),
    M._formatparam("name", "café"),
    M._formatparam("name", ("utf-8", "en", "café")),
    M._formatparam("name", ("iso-8859-1", "", "x y")),
])
show("parseparam", M._parseparam('text/plain; Charset = "utf-8"; name="a;b"; flag; x=\\"y;z'))
show("parseparam empty", [M._parseparam(""), M._parseparam(";;")])
show("unquotevalue", [M._unquotevalue('"abc"'), M._unquotevalue("<x>"), M._unquotevalue(("utf-8", "", '"v"'))])
show("decode_b", [M.decode_b(x) for x in [b"aGVsbG8=", b"aGVsbG8", b"aGV$sbG8=", b"aGV$sbG8", b"aGVsb"]])
UU = b"begin 644 cat.txt\n#0V%T\n`\nend\n"
show("decode_uu", M._decode_uu(UU))
raises("decode_uu no begin", ValueError, M._decode_uu, b"nothing here\n")
raises("decode_uu truncated", ValueError, M._decode_uu, b"begin 644 f\n\n")
raises("decode_uu bad mode", ValueError, M._decode_uu, b"begin xyz f\n#0V%T\n")
show("decode_uu octal prefix", M._decode_uu(b"begin 0o7_7 f\n#0V%T\nend\n"))

# --- Message: construction and state ---------------------------------------

m = Message()
print("init dict", list(vars(m)))
print("init state", m.policy is compat32, m._headers, m._unixfrom, m._payload, m._charset,
      m.preamble, m.epilogue, m.defects, m._default_type)
print("empty", len(m), list(m), m.keys(), m.is_multipart(), m.get_unixfrom(), m.get_charset())
print("empty str", repr(m.as_string()), repr(bytes(m)))
m.set_unixfrom("From nobody Mon Jan  1 00:00:00 2024")
print("unixfrom", m.get_unixfrom())
print("with unixfrom", repr(m.as_string(unixfrom=True)))
m2 = Message(policy=policies.SMTP)
print("custom policy", m2.policy is policies.SMTP)

# --- Message: header mapping ------------------------------------------------

m = Message()
m["Subject"] = "Hello"
m["To"] = "a@example.com"
m["to"] = "b@example.com"
m["X-Empty"] = ""
print("len", len(m), "keys", m.keys())
print("values", m.values())
print("items", m.items())
print("iter", list(m), type(iter(m)).__name__)
print("getitem", m["subject"], m["SUBJECT"], m["missing"])
print("get", m.get("to"), m.get("nope"), m.get("nope", "fallback"))
print("get_all", m.get_all("TO"), m.get_all("nope"), m.get_all("nope", []))
print("contains", "subject" in m, "SUBJECT" in m, "nope" in m)
print("raw_items", list(m.raw_items()), type(m.raw_items()).__name__)
del m["TO"]
print("after del", m.keys())
del m["not-there"]
print("del missing ok", m.keys())
m.set_raw("X-Raw", "  raw value ")
print("set_raw", m.items())
m.replace_header("x-raw", "replaced")
print("replace_header", m.items())
raises("replace_header missing", KeyError, m.replace_header, "X-Nope", "v")
m.add_header("Content-Disposition", "attachment", filename="bud.gif")
m.add_header("X-Flags", "base", flag_one=None, under_score="v")
m.add_header("X-Only-Params", None, a="1", b=None)
m.add_header("Content-Type", "text/plain", name="Fußballer.ppt")
m.add_header("X-Tuple", "x", title=("utf-8", "de", "Fußballer"))
for k, v in m.items():
    print("hdr", k, "=", v)
raises_type("add_header too many", TypeError, m.add_header, "A", "b", "c")
raises("header non-str name", AttributeError, m.get, 42)

# --- Message: payloads -------------------------------------------------------

m = Message()
m.set_payload("plain text\n")
print("payload", repr(m.get_payload()), repr(m.get_payload(decode=True)))
raises("payload index non-list", TypeError, m.get_payload, 0)
m["Content-Transfer-Encoding"] = "base64"
m.set_payload("aGVsbG8gd29y\nbGQ=\n")
print("base64", m.get_payload(decode=True), m.defects)
m.set_payload("aGVsbG8")
print("base64 padding", m.get_payload(decode=True), m.defects)
m.set_payload("aGV$sbG8=")
print("base64 chars", m.get_payload(decode=True), [type(d).__name__ for d in m.defects])
m.set_payload("aGVsb")
print("base64 length", m.get_payload(decode=True), [type(d).__name__ for d in m.defects])
strict_msg = Message(policy=compat32.clone(raise_on_defect=True))
strict_msg["Content-Transfer-Encoding"] = "base64"
strict_msg.set_payload("aGVsbG8")
raises("base64 raise_on_defect", email.errors.InvalidBase64PaddingDefect, strict_msg.get_payload, decode=True)

qp = Message()
qp["Content-Transfer-Encoding"] = "Quoted-Printable"
qp.set_payload("caf=C3=A9 =\nsoft=3D\n")
print("qp", qp.get_payload(decode=True))
uu = Message()
uu["Content-Transfer-Encoding"] = "x-uuencode"
uu.set_payload(UU.decode())
print("uu", uu.get_payload(decode=True))
uu.set_payload("garbage")
print("uu bad", uu.get_payload(decode=True))
for cte in ["7bit", "8bit", "binary", "unknown"]:
    x = Message()
    x["Content-Transfer-Encoding"] = cte
    x.set_payload("café")
    print("cte", cte, x.get_payload(decode=True))
x = Message()
x._payload = b"raw bytes"
print("bytes payload", x.get_payload(), x.get_payload(decode=True))
x["Content-Transfer-Encoding"] = "base64"
raises("bytes payload base64", UnboundLocalError, x.get_payload, decode=True)
x = Message()
x["Content-Transfer-Encoding"] = "quoted-printable"
raises("none payload qp", UnboundLocalError, x.get_payload, decode=True)

sur = Message()
sur["Content-Type"] = "text/plain; charset=latin-1"
sur.set_payload(b"na\xefve caf\xe9\n")
print("surrogate payload", repr(sur._payload), repr(sur.get_payload()), sur.get_payload(decode=True))
sur.set_param("charset", "bogus-charset")
print("surrogate bad charset", repr(sur.get_payload()))

# set_payload / set_charset
for cs in ["utf-8", "iso-8859-1", "us-ascii", "latin_1"]:
    x = Message()
    x.set_payload("héllo wörld" if cs != "us-ascii" else "hello", cs)
    print("set_payload", cs, x.items(), repr(x.get_payload()), x.get_payload(decode=True), str(x.get_charset()))
x = Message()
x.set_payload("hello")
x.set_charset(Charset("utf-8"))
print("set_charset obj", x.items(), repr(x.get_payload()))
x.set_charset(None)
print("set_charset None", x.items(), x.get_charset())
x = Message()
x["Content-Type"] = "text/html"
x.set_charset("utf-8")
print("set_charset existing ctype", x.items())
x = Message()
x.set_payload(b"bytes body")
print("set_payload bytes", repr(x.get_payload()))
x.set_payload(["not", "str"])
print("set_payload list", x.get_payload(), x.is_multipart())

# attach / multipart / walk
outer = Message()
outer["Content-Type"] = "multipart/mixed"
p1 = Message()
p1["Content-Type"] = "text/plain; charset=utf-8"
p1.set_payload("one\n")
p2 = Message()
p2["Content-Type"] = "text/html"
p2.set_payload("<b>two</b>\n")
outer.attach(p1)
outer.attach(p2)
print("multipart", outer.is_multipart(), len(outer.get_payload()), outer.get_payload(1) is p2)
print("multipart decode", outer.get_payload(decode=True))
print("walk", [p.get_content_type() for p in outer.walk()], type(outer.walk()).__name__)
print("charsets", outer.get_charsets(), outer.get_charsets("none"))
x = Message()
x.set_payload("text")
raises("attach to str payload", TypeError, x.attach, p1)
outer.set_boundary("XYZ")
print("boundary", outer.get_boundary(), outer["Content-Type"])
outer.preamble = "preamble text"
outer.epilogue = "epilogue text"
print(outer.as_string())
print(outer.as_bytes())
nested = Message()
nested["Content-Type"] = "multipart/alternative"
nested.attach(outer)
print("nested walk", [p.get_content_type() for p in nested.walk()])

# --- Message: Content-Type and parameters ----------------------------------

m = Message()
print("default type", m.get_content_type(), m.get_content_maintype(), m.get_content_subtype(), m.get_default_type())
m.set_default_type("message/rfc822")
print("set default", m.get_content_type(), m.get_default_type())
m["Content-Type"] = "Text/HTML; Charset=\"UTF-8\"; format=flowed"
print("ctype", m.get_content_type(), m.get_content_maintype(), m.get_content_subtype())
print("params", m.get_params(), m.get_params(unquote=False))
print("param", m.get_param("charset"), m.get_param("CHARSET", unquote=False), m.get_param("nope", "dflt"))
print("content charset", m.get_content_charset())
m.set_param("charset", "iso-8859-1")
print("set_param replace", m["content-type"])
m.set_param("delsp", "yes", requote=False)
print("set_param append", m["content-type"])
m.set_param("title", "café", charset="utf-8", language="fr")
print("set_param rfc2231", m["content-type"])
print("get rfc2231", m.get_param("title"), email.utils.collapse_rfc2231_value(m.get_param("title")))
m.set_param("format", "fixed", replace=True)
print("set_param replace=True", m.items())
m.del_param("delsp")
print("del_param", m["content-type"])
m.del_param("nope", header="X-Missing")
m.set_type("text/plain")
print("set_type", m.items())
raises("set_type bad", ValueError, m.set_type, "nonsense")
m.set_type("application/x-thing", header="X-Type")
print("set_type other header", m.items())
m.set_param("a", "b", header="X-Other")
print("set_param other header", m["X-Other"])
bad = Message()
bad["Content-Type"] = "invalid"
print("invalid ctype", bad.get_content_type(), bad.get_content_maintype())
bad.replace_header("content-type", "a/b/c")
print("invalid ctype 2", bad.get_content_type())
print("no ctype params", Message().get_params(), Message().get_params("fail"), Message().get_param("x"))
nb = Message()
raises("set_boundary no ctype", email.errors.HeaderParseError, nb.set_boundary, "b")
nb["Content-Type"] = 'multipart/mixed; boundary="old"; x=y'
nb.set_boundary("new")
print("set_boundary existing", nb["Content-Type"], nb.get_boundary())
nb2 = Message()
nb2["Content-Type"] = "multipart/mixed; flag"
nb2.set_boundary("b1")
print("set_boundary bare", nb2["Content-Type"])
print("boundary fail", Message().get_boundary("none"))
ws = Message()
ws["Content-Type"] = 'multipart/mixed; boundary="trail   "'
print("boundary rstrip", repr(ws.get_boundary()))

# filenames, dispositions, charsets
f = Message()
print("filename none", f.get_filename(), f.get_filename("dflt"), f.get_content_disposition())
f["Content-Type"] = 'application/octet-stream; name="  ctype-name.bin  "'
print("filename from ctype", repr(f.get_filename()))
f["Content-Disposition"] = 'ATTACHMENT; filename="disp.bin"'
print("filename from disp", f.get_filename(), f.get_content_disposition())
g = Message()
g["Content-Disposition"] = "attachment; filename*=utf-8''caf%C3%A9.txt"
print("filename rfc2231", g.get_filename())
g2 = Message()
g2["Content-Disposition"] = "inline"
print("disposition inline", g2.get_content_disposition())
cs = Message()
cs["Content-Type"] = "text/plain; charset*=us-ascii''UTF-8"
print("charset rfc2231", cs.get_content_charset())
cs2 = Message()
cs2["Content-Type"] = "text/plain; charset=\"café\""
print("charset non-ascii", cs2.get_content_charset("failed"))
print("charset missing", Message().get_content_charset(), Message().get_content_charset("x"))

# --- serialization -----------------------------------------------------------

s = Message()
s["From"] = "sender@example.com"
s["Subject"] = "A very long subject line that goes on and on and on so that it must be folded somewhere"
s.set_payload("From the start\nline two\n")
print(s.as_string())
print(s.as_string(maxheaderlen=40))
print(repr(s.as_string(policy=compat32.clone(linesep="\r\n"))))
print(str(s) == s.as_string(), bytes(s) == s.as_bytes())
print(s.as_bytes(policy=compat32.clone(linesep="\r\n")))
FROM_LINE = r"From nobody \w{3} \w{3} [ \d]\d \d\d:\d\d:\d\d \d{4}\n"
print("unixfrom default", re.match(FROM_LINE, s.as_string(unixfrom=True)) is not None)
print("unixfrom bytes", re.match(FROM_LINE.encode(), s.as_bytes(unixfrom=True)) is not None)
s.set_unixfrom("From me@example.com Thu Jan  1 00:00:00 1970")
print("unixfrom set", repr(s.as_string(unixfrom=True).splitlines()[0]))

# --- policy enforcement ------------------------------------------------------

e = EmailMessage()
e["Subject"] = "one"
raises("max count Subject", ValueError, e.__setitem__, "subject", "two")
e["From"] = "a@example.com"
raises("max count From", ValueError, e.__setitem__, "FROM", "b@example.com")
e["Received"] = "x"
e["Received"] = "y"
print("received allowed", e.get_all("received"))
c = Message()
c["Subject"] = "one"
c["Subject"] = "two"
print("compat32 duplicates", c.get_all("subject"))
print("header objects", type(e["subject"]).__name__, e["from"].addresses)

# --- MIMEPart / EmailMessage ------------------------------------------------

p = MIMEPart()
print("mimepart policy", p.policy is policies.default, list(vars(p)))
p2 = MIMEPart(policy=compat32)
print("mimepart compat32", p2.policy is compat32)

e = EmailMessage()
e["From"] = "a@example.com"
e["To"] = "b@example.com"
e["Subject"] = "Test"
e.set_content("Hello plain\n")
print("set_content", e.items(), e.get_content_type(), repr(e.get_content()))
print("mime-version once", e.get_all("MIME-Version"))
e.add_alternative("<p>Hello html</p>\n", subtype="html")
print("alternative", e.get_content_type(), [x.get_content_type() for x in e.iter_parts()])
e.add_attachment(b"\x00\x01\x02", maintype="application", subtype="octet-stream", filename="data.bin")
print("mixed", e.get_content_type(), [x.get_content_type() for x in e.iter_parts()])
print("walk", [x.get_content_type() for x in e.walk()])
print("body default", e.get_body().get_content_type())
print("body plain", e.get_body(preferencelist=("plain",)).get_content_type())
print("body html", e.get_body(("html", "plain")).get_content_type())
print("body none", e.get_body(("related",)))
atts = list(e.iter_attachments())
print("attachments", [(a.get_filename(), a.is_attachment(), a.get_content()) for a in atts])
print("is_attachment", [x.is_attachment() for x in e.walk()])
print("iter types", type(e.iter_parts()).__name__, type(e.iter_attachments()).__name__)
text = flat(e)
print(re.sub(r"===============\d+==", "BOUNDARY", text))
print("str utf8", "Hello plain" in str(e))

r = EmailMessage()
r.set_content("<img src='cid:img1'>", subtype="html")
r.add_related(b"GIF89a", maintype="image", subtype="gif", cid="<img1>")
print("related", r.get_content_type(), [x.get_content_type() for x in r.iter_parts()])
print("related disp", [x.get("content-disposition") for x in r.iter_parts()])
print("related body", r.get_body().get_content_type(), r.get_body(("html",)).get_content_type())
print("related attachments", [x.get_content_type() for x in r.iter_attachments()])
r.set_param("start", "<img1>")
print("related start attachments", [x.get_content_type() for x in r.iter_attachments()])
r.set_param("start", "<nope>")
print("related bad start", [x.get_content_type() for x in r.iter_attachments()])

mk = EmailMessage()
mk.set_content("body")
mk.make_related()
print("make_related", mk.get_content_type(), [x.get_content_type() for x in mk.iter_parts()])
mk.make_alternative()
print("make_alternative", mk.get_content_type(), [x.get_content_type() for x in mk.iter_parts()])
mk.make_mixed(boundary="explicit")
print("make_mixed", mk.get_content_type(), mk.get_boundary(), mk["content-type"])
raises("make_related from mixed", ValueError, mk.make_related)
raises("make_alternative from mixed", ValueError, mk.make_alternative)
raises("make_mixed from mixed", ValueError, mk.make_mixed)
empty = EmailMessage()
empty["Subject"] = "no content"
empty.make_mixed()
print("make_mixed empty", empty.items(), empty.get_payload())
print("iter_attachments non-multipart", list(EmailMessage().iter_attachments()))
alt = EmailMessage()
alt.make_alternative()
print("iter_attachments alternative", list(alt.iter_attachments()))
broken = EmailMessage()
broken["Content-Type"] = "multipart/mixed"
broken.set_payload("not a list")
print("iter_attachments str payload", list(broken.iter_attachments()))
relempty = EmailMessage()
relempty.make_related()
raises("iter_attachments empty related", IndexError, list, relempty.iter_attachments())

cl = EmailMessage()
cl["Subject"] = "keep"
cl.set_content("text")
cl.clear_content()
print("clear_content", cl.items(), cl.get_payload())
cl.clear()
print("clear", cl.items(), cl.get_payload())

bc = EmailMessage()
bc.set_content(b"\x89PNG", maintype="image", subtype="png", disposition="attachment", filename="a.png")
print("bytes content", bc.get_content_type(), bc.get_content(), bc.is_attachment(), bc.get_filename())
hc = EmailMessage()
hc.set_content("<h1>Hi</h1>", subtype="html", charset="utf-8", cte="quoted-printable")
print("html content", hc.items(), repr(hc.get_content()))
mp_get = MIMEPart()
mp_get.set_content("no mime version")
print("mimepart set_content", "MIME-Version" in mp_get, mp_get.items())
cm = email.policy.default.content_manager
print("explicit content manager", repr(e.get_body(("plain",)).get_content(content_manager=cm)))

# --- subclassing ------------------------------------------------------------


class HTTPLikeMessage(Message):
    def getallmatchingheaders(self, name):
        name = name.lower() + ":"
        n = len(name)
        lst = []
        hit = 0
        for line in self.keys():
            if line[:n].lower() == name:
                hit = 1
            elif not line[:1].isspace():
                hit = 0
            if hit:
                lst.append(line)
        return lst


h = HTTPLikeMessage()
h["Content-Length"] = "42"
h["Content-Type"] = "text/html; charset=UTF-8"
print("subclass", [c.__name__ for c in type(h).__mro__], h.get("content-length"), h.get_content_charset())
print("subclass dict", list(vars(h)))


class Recording(Message):
    def __init__(self, *a, **k):
        super().__init__(*a, **k)
        self.calls = []

    def get(self, name, failobj=None):
        self.calls.append(name)
        return super().get(name, failobj)

    def __setitem__(self, name, val):
        self.calls.append(("set", name))
        super().__setitem__(name, val.upper())


rec = Recording()
rec["Subject"] = "lower"
rec.add_header("X-Key", "value", k="v")
print("overrides", rec.items(), rec.get_content_type(), rec.calls)


# Method lookups follow instance shadows and class patches.
pm = Message()
pm["Content-Type"] = "text/html"
print("before patch", pm.get_content_type(), pm.get_content_type())
pm.get = lambda name, failobj=None: "image/png"
print("instance shadow", pm.get_content_type())
del pm.get
print("shadow removed", pm.get_content_type())
orig_get = Message.get
Message.get = lambda self, name, failobj=None: "audio/x-test"
print("class patch", pm.get_content_type(), pm["anything"])
Message.get = orig_get
print("restored", pm.get_content_type())


class UpperPolicy(email._policybase.Compat32):
    def header_fetch_parse(self, name, value):
        return value.upper()

    def header_max_count(self, name):
        return 2 if name.lower() == "x-two" else None


up = Message(policy=UpperPolicy())
up["X-Two"] = "abc"
up["X-Two"] = "def"
raises("python policy max count", ValueError, up.__setitem__, "x-two", "ghi")
print("python policy", up["x-two"], up.items(), up.get_all("X-TWO"))


class TrackedPayload(Message):
    log = []

    @property
    def _payload(self):
        return self.__dict__.get("_tracked")

    @_payload.setter
    def _payload(self, value):
        self.log.append(value)
        self.__dict__["_tracked"] = value


tp = TrackedPayload()
tp.set_payload("tracked body")
tp.attach  # attribute exists
print("descriptor payload", repr(tp.get_payload()), TrackedPayload.log, "_payload" in vars(tp))


class Part(MIMEPart):
    pass


pp = Part()
pp.set_content("x")
pp.add_attachment(b"y", maintype="application", subtype="octet-stream")
print("subclass parts", [type(x).__name__ for x in pp.iter_parts()], type(pp).__name__)

parsed = email.message_from_string(
    "From: a@example.com\nSubject: parsed\nContent-Type: multipart/mixed; boundary=\"b\"\n\n"
    "--b\nContent-Type: text/plain\n\nfirst\n--b\nContent-Type: text/plain\n\nsecond\n--b--\n"
)
print("parsed", type(parsed).__name__, [x.get_payload() for x in parsed.get_payload()])
parsed2 = email.message_from_string("Subject: hi\n\nbody\n", policy=email.policy.default)
print("parsed default", type(parsed2).__name__, parsed2["subject"], parsed2.get_content())
print("iterators walk", [x.get_content_type() for x in email.iterators.walk(parsed)])
