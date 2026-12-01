"""CPython 3.12 parity tests for email.parser (issue #3621)."""

import email
import email._policybase
import email.feedparser
import email.message
import email.parser
import email.policy
import http.client
import inspect
import io
import os
import tempfile

P = email.parser


def raises_type(label, exc_type, func, *args, **kwargs):
    try:
        func(*args, **kwargs)
    except Exception as exc:
        ok = exc_type.__name__ if isinstance(exc, exc_type) else "UNEXPECTED"
        print(label, "raised", type(exc).__name__, ok)
    else:
        print(label, "returned")


# --- module surface ---------------------------------------------------------

print("all", P.__all__)
print("names", [n for n in vars(P) if not n.startswith("__")])
print("package", P.__package__)
print("module doc", P.__doc__)
print(
    "imports",
    P.StringIO is io.StringIO,
    P.FeedParser is email.feedparser.FeedParser,
    P.BytesFeedParser is email.feedparser.BytesFeedParser,
    P.compat32 is email._policybase.compat32,
)
print(
    "TextIOWrapper",
    P.TextIOWrapper.__name__,
    P.TextIOWrapper.__module__,
    issubclass(P.TextIOWrapper, io.TextIOBase),
)

for cls_name in ("Parser", "HeaderParser", "BytesParser", "BytesHeaderParser"):
    cls = getattr(P, cls_name)
    print(
        "class",
        cls_name,
        cls.__module__,
        cls.__qualname__,
        [c.__name__ for c in cls.__mro__],
        cls.__doc__,
    )

print(
    "method docs",
    P.Parser.__init__.__doc__.splitlines()[0],
    P.Parser.parse.__doc__.splitlines()[0],
    P.Parser.parsestr.__doc__.splitlines()[0],
    P.HeaderParser.parse.__doc__,
    P.HeaderParser.parsestr.__doc__,
    P.BytesParser.__init__.__doc__.splitlines()[0],
    P.BytesParser.parse.__doc__.splitlines()[0],
    P.BytesParser.parsebytes.__doc__.splitlines()[0],
    P.BytesHeaderParser.parse.__doc__,
    P.BytesHeaderParser.parsebytes.__doc__,
)

for cls_name, method_name in [
    ("Parser", "parse"),
    ("Parser", "parsestr"),
    ("HeaderParser", "parse"),
    ("HeaderParser", "parsestr"),
    ("BytesParser", "__init__"),
    ("BytesParser", "parse"),
    ("BytesParser", "parsebytes"),
    ("BytesHeaderParser", "parse"),
    ("BytesHeaderParser", "parsebytes"),
]:
    m = getattr(getattr(P, cls_name), method_name)
    print("sig", f"{cls_name}.{method_name}", inspect.signature(m))


# --- sample messages --------------------------------------------------------

SIMPLE = (
    "From: alice@example.com\n"
    "To: bob@example.com\n"
    "Subject: Hello\n"
    "\n"
    "Body text.\n"
)

MULTIPART = (
    "From sender@example.com Mon Jan  1 00:00:00 2024\n"
    "From: Alice <alice@example.com>\n"
    "To: Bob <bob@example.com>\n"
    "Subject: Folded\n"
    " subject line\n"
    'Content-Type: multipart/mixed; boundary="sep"\n'
    "\n"
    "Preamble\n"
    "--sep\n"
    "Content-Type: text/plain; charset=utf-8\n"
    "\n"
    "Part one\n"
    "--sep\n"
    "Content-Type: text/html; charset=utf-8\n"
    "\n"
    "<p>Part two</p>\n"
    "--sep--\n"
    "Epilogue"
)


# --- Parser -----------------------------------------------------------------

p = P.Parser()
print("parser defaults", p._class, p.policy is email._policybase.compat32)

m = p.parsestr(SIMPLE)
print("parsestr simple", type(m).__name__, m["From"], m["Subject"], repr(m.get_payload()))

m_fp = p.parse(io.StringIO(SIMPLE))
print("parse simple", type(m_fp).__name__, m_fp["To"], repr(m_fp.get_payload()))

m_mp = p.parsestr(MULTIPART)
print(
    "parsestr multipart",
    m_mp.is_multipart(),
    m_mp.get_unixfrom(),
    repr(m_mp["Subject"]),
    [part.get_content_type() for part in m_mp.get_payload()],
    [part.get_payload() for part in m_mp.get_payload()],
    repr(m_mp.preamble),
    repr(m_mp.epilogue),
)

m_ho = p.parsestr(MULTIPART, headersonly=True)
print(
    "parsestr headersonly",
    m_ho.is_multipart(),
    isinstance(m_ho.get_payload(), str),
    "--sep" in m_ho.get_payload(),
)

m_ho_pos = p.parse(io.StringIO(MULTIPART), True)
print("parse headersonly pos", m_ho_pos.is_multipart(), "--sep" in m_ho_pos.get_payload())


# Chunked reader verifying fp.read(8192) is used in a loop.
class ChunkedStringReader:
    def __init__(self, text, step=5000):
        self.text = text
        self.pos = 0
        self.step = step
        self.sizes = []

    def read(self, size=-1):
        self.sizes.append(size)
        if self.pos >= len(self.text):
            return ""
        end = min(len(self.text), self.pos + min(self.step, size if size > 0 else self.step))
        chunk = self.text[self.pos:end]
        self.pos = end
        return chunk


big_body = "x" * 20000
reader = ChunkedStringReader("Subject: Big\n\n" + big_body, step=5000)
m_big = p.parse(reader)
print("chunked read", m_big["Subject"], len(m_big.get_payload()), reader.sizes)


# Custom _class (HTTPMessage and user Message subclasses)
http_raw = "Content-Type: text/plain\r\nX-Custom: 42\r\n\r\nignored"
hmsg = P.Parser(_class=http.client.HTTPMessage).parsestr(http_raw)
print(
    "http message",
    isinstance(hmsg, http.client.HTTPMessage),
    hmsg["Content-Type"],
    hmsg["X-Custom"],
)


class CustomMessage(email.message.Message):
    tag = "custom"


cm = P.Parser(CustomMessage).parsestr(SIMPLE)
print("custom class", type(cm).__name__, cm.tag, cm["Subject"])


class ZeroArgMessage(email.message.Message):
    def __init__(self):
        super().__init__()
        self.zero_arg = True


zm = P.Parser(ZeroArgMessage).parsestr(SIMPLE)
print("zero arg class", type(zm).__name__, zm.zero_arg, zm["Subject"])


# Custom policy
em_default = P.Parser(policy=email.policy.default).parsestr(MULTIPART)
print(
    "policy default",
    type(em_default).__name__,
    em_default.policy is email.policy.default,
    str(em_default["Subject"]),
    em_default.is_multipart(),
)

em_smtp = P.Parser(policy=email.policy.SMTP).parsestr(SIMPLE)
print("policy smtp", type(em_smtp).__name__, em_smtp.policy is email.policy.SMTP)


# Argument binding errors
raises_type("parser pos policy", TypeError, P.Parser, None, email.policy.default)
raises_type("parser bad kw", TypeError, P.Parser, nope=1)
raises_type("parse missing fp", TypeError, p.parse)
raises_type("parsestr missing text", TypeError, p.parsestr)


# --- HeaderParser -----------------------------------------------------------

hp = P.HeaderParser()
print("header parser is Parser", isinstance(hp, P.Parser))

hp_str = hp.parsestr(MULTIPART)
hp_str_false = hp.parsestr(MULTIPART, headersonly=False)
hp_fp = hp.parse(io.StringIO(MULTIPART))
hp_fp_false = hp.parse(io.StringIO(MULTIPART), headersonly=False)
print(
    "header parser",
    hp_str.is_multipart(),
    hp_str_false.is_multipart(),
    hp_fp.is_multipart(),
    hp_fp_false.is_multipart(),
    "--sep" in hp_str.get_payload(),
    "--sep" in hp_fp_false.get_payload(),
)

hp_custom = P.HeaderParser(_class=CustomMessage, policy=email.policy.default).parsestr(MULTIPART)
print("header parser custom", type(hp_custom).__name__, hp_custom.is_multipart())


# --- BytesParser ------------------------------------------------------------

bp = P.BytesParser()
print(
    "bytes parser init",
    isinstance(bp.parser, P.Parser),
    bp.parser._class,
    bp.parser.policy is email._policybase.compat32,
)

# parsebytes with bytes and bytearray
m_b = bp.parsebytes(SIMPLE.encode("ascii"))
m_ba = bp.parsebytes(bytearray(SIMPLE.encode("ascii")))
print("parsebytes", m_b["Subject"], repr(m_b.get_payload()), m_ba["Subject"])

# parsebytes with headersonly=True
m_bho = bp.parsebytes(MULTIPART.encode("ascii"), headersonly=True)
print("parsebytes headersonly", m_bho.is_multipart(), "--sep" in m_bho.get_payload())

# parsebytes preserves CRLF (decodes directly via text.decode)
crlf_raw = b"Subject: CRLF\r\n\r\nline1\r\nline2"
m_crlf_bytes = bp.parsebytes(crlf_raw)
print("parsebytes crlf", m_crlf_bytes["Subject"], repr(m_crlf_bytes.get_payload()))

# parse with BytesIO: underlying stream MUST NOT be closed (TextIOWrapper.detach in finally)
bio = io.BytesIO(MULTIPART.encode("ascii"))
m_bio = bp.parse(bio)
print(
    "bytes parse BytesIO",
    bio.closed,
    m_bio.is_multipart(),
    [part.get_content_type() for part in m_bio.get_payload()],
)
bio.seek(0)
print("bytes parse still readable", bio.read(4))

# parse translates CRLF via TextIOWrapper universal newlines
bio_crlf = io.BytesIO(crlf_raw)
m_crlf_fp = bp.parse(bio_crlf)
print("bytes parse crlf", bio_crlf.closed, m_crlf_fp["Subject"], repr(m_crlf_fp.get_payload()))

# parse with a real binary file on disk: underlying file remains open
fd, tmp_path = tempfile.mkstemp(prefix="pyrust_email_parser_", suffix=".eml")
try:
    os.write(fd, SIMPLE.encode("ascii"))
    os.close(fd)
    with open(tmp_path, "rb") as f:
        m_file = bp.parse(f)
        print("bytes parse real file", f.closed, m_file["Subject"], repr(m_file.get_payload()))
finally:
    if os.path.exists(tmp_path):
        os.unlink(tmp_path)

# Non-ASCII / surrogateescape bytes in both parse() and parsebytes()
raw_non_ascii = b"Subject: caf\xc3\xa9\n\n\x80\xffbody"
m_na_bytes = bp.parsebytes(raw_non_ascii)
print(
    "surrogateescape parsebytes",
    m_na_bytes.get_payload(decode=True),
    m_na_bytes._payload.encode("ascii", "surrogateescape"),
    m_na_bytes.as_bytes() == raw_non_ascii,
)

bio_na = io.BytesIO(raw_non_ascii)
m_na_fp = bp.parse(bio_na)
print(
    "surrogateescape parse",
    bio_na.closed,
    m_na_fp.get_payload(decode=True),
    m_na_fp._payload.encode("ascii", "surrogateescape"),
    m_na_fp.as_bytes() == raw_non_ascii,
)

# Multi-chunk (>8192 bytes) binary input via BytesParser.parse
big_bin = b"Subject: BigBin\n\n" + b"A" * 10000 + b"\x80\xff" + b"B" * 10000
bio_big = io.BytesIO(big_bin)
m_big_bin = bp.parse(bio_big)
print(
    "big binary parse",
    bio_big.closed,
    m_big_bin["Subject"],
    len(m_big_bin.get_payload(decode=True)),
    m_big_bin.as_bytes() == big_bin,
)

# Custom policy and _class forwarded through BytesParser(*args, **kw)
bp_def = P.BytesParser(policy=email.policy.default)
m_bp_def = bp_def.parsebytes(MULTIPART.encode("ascii"))
print("bytes parser default policy", type(m_bp_def).__name__, m_bp_def.is_multipart())

bp_cls = P.BytesParser(CustomMessage)
m_bp_cls = bp_cls.parsebytes(SIMPLE.encode("ascii"))
print("bytes parser custom class", type(m_bp_cls).__name__, m_bp_cls.tag)

# memoryview has no .decode in CPython 3.12
raises_type("parsebytes memoryview", AttributeError, bp.parsebytes, memoryview(b"Subject: x\n\n"))


# Verify TextIOWrapper.detach() runs in finally even when self.parser.parse raises
class FailingParser:
    def parse(self, fp, headersonly=False):
        fp.read(8)
        raise RuntimeError("boom")


bp_fail = P.BytesParser()
bp_fail.parser = FailingParser()
bio_fail = io.BytesIO(SIMPLE.encode("ascii"))
raises_type("bytes parse finally detach", RuntimeError, bp_fail.parse, bio_fail)
print("bio_fail still open", bio_fail.closed)
bio_fail.seek(0)
print("bio_fail readable after error", bio_fail.read(5))


# --- BytesHeaderParser ------------------------------------------------------

bhp = P.BytesHeaderParser()
print("bytes header parser is BytesParser", isinstance(bhp, P.BytesParser))

bhp_bytes = bhp.parsebytes(MULTIPART.encode("ascii"))
bhp_bytes_false = bhp.parsebytes(MULTIPART.encode("ascii"), headersonly=False)
bio_bhp = io.BytesIO(MULTIPART.encode("ascii"))
bhp_fp = bhp.parse(bio_bhp)
bio_bhp2 = io.BytesIO(MULTIPART.encode("ascii"))
bhp_fp_false = bhp.parse(bio_bhp2, headersonly=False)
print(
    "bytes header parser",
    bhp_bytes.is_multipart(),
    bhp_bytes_false.is_multipart(),
    bhp_fp.is_multipart(),
    bhp_fp_false.is_multipart(),
    bio_bhp.closed,
    bio_bhp2.closed,
    "--sep" in bhp_bytes.get_payload(),
    "--sep" in bhp_fp_false.get_payload(),
)


# --- Subclassing & dispatch -------------------------------------------------

calls = []


class TrackingParser(P.Parser):
    def parse(self, fp, headersonly=False):
        calls.append(("parse", headersonly))
        return super().parse(fp, headersonly=headersonly)


tp = TrackingParser()
m_tp = tp.parsestr(SIMPLE, headersonly=True)
print("subclass dispatch", calls, m_tp["Subject"])


# --- Re-exported FeedParser / BytesFeedParser & email helpers ---------------

fp_obj = P.FeedParser()
fp_obj.feed("Subject: Fed\n\n")
fp_obj.feed("chunk")
m_fed = fp_obj.close()
print("feedparser", m_fed["Subject"], repr(m_fed.get_payload()))

bfp_obj = P.BytesFeedParser()
bfp_obj.feed(b"Subject: BFed\n\n")
bfp_obj.feed(b"\x80chunk")
m_bfed = bfp_obj.close()
print(
    "bytesfeedparser",
    m_bfed["Subject"],
    m_bfed.get_payload(decode=True),
    m_bfed._payload.encode("ascii", "surrogateescape"),
)

# Top-level email convenience functions backed by email.parser
print("msg_from_string", email.message_from_string(SIMPLE)["Subject"])
print("msg_from_bytes", email.message_from_bytes(SIMPLE.encode("ascii"))["Subject"])
print("msg_from_file", email.message_from_file(io.StringIO(SIMPLE))["Subject"])
bio_top = io.BytesIO(SIMPLE.encode("ascii"))
print("msg_from_bfile", email.message_from_binary_file(bio_top)["Subject"], bio_top.closed)
