"""CPython 3.12 parity tests for email.header (issue #3618)."""

import binascii
import inspect
import re
import sys

import email.base64mime
import email.charset
import email.errors
import email.header
import email.quoprimime
from email.charset import Charset
from email.errors import HeaderParseError
from email.header import Header, decode_header, make_header

H = email.header


def show(label, value):
    print(label, repr(value))


def raises(label, exc_type, func, *args, **kwargs):
    try:
        result = func(*args, **kwargs)
    except Exception as exc:
        print(label, "raised", type(exc).__name__, exc_type.__name__ if isinstance(exc, exc_type) else "UNEXPECTED", exc)
    else:
        print(label, "returned", repr(result))


# --- module surface -------------------------------------------------------

print("all", H.__all__)
print("module doc", H.__doc__)
print("names", [n for n in vars(H) if not n.startswith("__")])
print("consts", H.NL, repr(H.SPACE), H.BSPACE, repr(H.SPACE8), repr(H.EMPTYSTRING), H.MAXLINELEN, repr(H.FWS))
print("usascii/utf8", str(H.USASCII), str(H.UTF8), type(H.USASCII).__name__, H.USASCII.header_encoding, H.UTF8.header_encoding)
print("HeaderParseError", H.HeaderParseError is email.errors.HeaderParseError, H.Charset is Charset, H._charset is email.charset)
print("ecre", H.ecre.flags & re.VERBOSE != 0, H.ecre.flags & re.MULTILINE != 0, H.fcre.pattern, H._embedded_header.pattern)
print("fcre", bool(H.fcre.match("Subject:")), bool(H.fcre.match("Sub ject:")), bool(H.fcre.match("Subject")))
print("embedded", bool(H._embedded_header.search("a\nB: c")), bool(H._embedded_header.search("a\n b: c")))
print("modules", H.re is re, H.binascii is binascii, H.email is email)
print("max_append", H._max_append is email.quoprimime._max_append)
print("class modules", Header.__module__, H._ValueFormatter.__module__, H._Accumulator.__module__)
print("class names", Header.__name__, H._ValueFormatter.__qualname__, H._Accumulator.__qualname__)
print("class docs", Header.__doc__, H._ValueFormatter.__doc__, H._Accumulator.__doc__)
print("hash", Header.__hash__)
raises("hash(Header)", TypeError, hash, Header("x"))
print("sig Header.__init__", inspect.signature(Header.__init__))
print("sig decode_header", inspect.signature(decode_header))
print("sig make_header", inspect.signature(make_header))
print("sig encode", inspect.signature(Header.encode))
print("sig append", inspect.signature(Header.append))
print("sig vf", inspect.signature(H._ValueFormatter.__init__))
print("doc decode_header", decode_header.__doc__.splitlines()[0])
print("doc make_header", make_header.__doc__.splitlines()[0])
print("doc Header.__init__", Header.__init__.__doc__.splitlines()[0])
print("doc Header.__str__", Header.__str__.__doc__)
print("doc Header.append", Header.append.__doc__.splitlines()[0])
print("doc Header.encode", Header.encode.__doc__.splitlines()[0])
print("doc Header._nonctext", Header._nonctext.__doc__.strip())
print("doc Header.__eq__", Header.__eq__.__doc__)
print("doc Header._normalize", Header._normalize.__doc__)

# --- decode_header --------------------------------------------------------

DECODE_CASES = [
    "Plain ASCII Subject",
    "",
    " leading and trailing ",
    "=?utf-8?B?SGVsbG8g5LiW55WM?=",
    "=?utf-8?Q?Caf=C3=A9_au_lait?=",
    "=?UTF-8?q?Caf=C3=A9?=",
    "=?utf-8?b?SGVsbG8=?=",
    "=?ISO-8859-1?Q?p=F6stal?=",
    "=?iso-8859-1?q?p=F6stal?= =?iso-8859-1?q?_mail?=",
    "Re: =?iso-8859-1?q?p=F6stal?=  =?iso-8859-1?q?_mail?=",
    "=?utf-8?q?a?= =?utf-8?q?b?=",
    "=?utf-8?q?a?=   =?utf-8?b?Yg==?=",
    "=?utf-8?q?a?= =?iso-8859-1?q?b?=",
    "=?utf-8?q?a?= plain =?utf-8?q?b?=",
    "plain =?utf-8?q?a?= plain two",
    "  =?utf-8?q?a?=  trailing  ",
    "pre=?utf-8?q?a?=post",
    "=?utf-8?q?a?==?utf-8?q?b?=",
    "=?utf-8?q?a?=\t=?utf-8?q?b?=",
    "=?utf-8?q?a?= \t =?utf-8?q?b?= text",
    "=?utf-8?B?SGVsbG8?=",
    "=?utf-8?B?SGVsbG8gV29ybGQ?=",
    "=?utf-8?B??=",
    "=?utf-8?Q??=",
    "=??q?abc?=",
    "=?utf-8?x?abc?=",
    "=?utf-8?q?abc",
    "=?utf-8?q?=E4=BD=A0=E5=A5=BD?=",
    "=?utf-8?b?5L2g5aW9?= =?utf-8?b?5L2g5aW9?=",
    "=?unknown-charset?q?abc?=",
    "=?utf-8?q?a_b_c?=",
    "=?utf-8?q?a=20b?=",
    "=?utf-8?q?=?=",
    "=?utf-8?q?=4?=",
    "=?utf-8?q?=ZZ?=",
    "first line\n =?utf-8?q?a?=\n =?utf-8?q?b?= tail",
    "folded =?utf-8?q?one?=\r\n =?utf-8?q?two?=",
    "line one\nline two",
    "=?utf-8?q?x?=\n\n=?utf-8?q?y?=",
    "=?us-ascii?q?plain?=",
    "=?utf-8*en?q?lang?=",
    "=?utf-8?Q?=C3=A9?= =?utf-8?Q?=A9?=",
]
for n, value in enumerate(DECODE_CASES):
    try:
        show("decode[%d]" % n, decode_header(value))
    except Exception as exc:
        print("decode[%d]" % n, "raised", type(exc).__name__, exc)

for label, bad in [
    ("bad b64 chars", "=?utf-8?b?@@@@?="),
    ("bad b64 length 1", "=?utf-8?b?A?="),
    ("bad b64 padding", "=?utf-8?b?=A==?="),
    ("bad b64 mixed", "ok =?utf-8?b?!!!?= tail"),
]:
    raises(label, HeaderParseError, decode_header, bad)

try:
    decode_header("=?utf-8?b?@@@@?=")
except HeaderParseError as exc:
    print("HeaderParseError args", exc.args, isinstance(exc, email.errors.MessageError), isinstance(exc, email.errors.MessageParseError))

raises("decode int", TypeError, decode_header, 5)
raises("decode None", TypeError, decode_header, None)
raises("decode bytes", TypeError, decode_header, b"=?utf-8?q?a?=")

# Header instances
h = Header("Hello ", "us-ascii")
h.append("世界", "utf-8")
show("decode Header", decode_header(h))
show("decode empty Header", decode_header(Header()))
h2 = Header("plain")
show("decode plain Header", decode_header(h2))
h3 = Header(b"caf\xe9", "iso-8859-1")
show("decode latin1 Header", decode_header(h3))
h4 = Header(b"\xff\xfe", "unknown-8bit")
show("decode unknown-8bit Header", decode_header(h4))
h5 = Header("a")
h5.append("b", "utf-8")
h5.append("c", "iso-8859-1")
show("decode multi Header", decode_header(h5))

# any object with _chunks acts like a Header
class Chunks:
    _chunks = [("x", "us-ascii"), ("y", Charset("utf-8"))]

show("decode duck", decode_header(Chunks()))

# str subclasses
class MyStr(str):
    pass

show("decode str subclass", decode_header(MyStr("=?utf-8?q?sub?= class")))
show("decode str subclass plain", decode_header(MyStr("plain")))

# --- make_header ----------------------------------------------------------

def hdr(header):
    return str(header), header.encode()

for n, value in enumerate(DECODE_CASES):
    try:
        decoded = decode_header(value)
        made = make_header(decoded)
        show("roundtrip[%d]" % n, hdr(made))
    except Exception as exc:
        print("roundtrip[%d]" % n, "raised", type(exc).__name__, exc)

show("make bytes+charset", hdr(make_header([(b"caf\xc3\xa9", "utf-8"), (b" plain", None)])))
show("make str chunks", hdr(make_header([("Hello", None), ("World", "us-ascii")])))
show("make unknown-8bit", hdr(make_header([(b"\xe4\xf6", "unknown-8bit")])))
show("make mixed", hdr(make_header([(b"ascii", None), (b"\xe4\xf6", "iso-8859-1"), (b"more", None)])))
show("make Charset obj", hdr(make_header([("x", Charset("utf-8")), (b"y", Charset("iso-8859-1"))])))
show("make empty", hdr(make_header([])))
show("make generator", hdr(make_header(iter([("g", None), ("h", "utf-8")]))))
show("make options", make_header([("a " * 40, None)], maxlinelen=30, header_name="Subject", continuation_ws="\t").encode())
mh = make_header([("x", None)], maxlinelen=17, header_name="X-Test", continuation_ws="\t")
print("make attrs", mh._maxlinelen, mh._headerlen, repr(mh._continuation_ws))
raises("make bad charset", Exception, make_header, [(b"x", "no-such-charset-xyz")])
raises("make bad pair", ValueError, make_header, [("only one",)])
raises("make bad type", TypeError, make_header, 5)
raises("make bad bytes ascii", UnicodeDecodeError, make_header, [(b"\xff", None)])

# --- Header construction --------------------------------------------------

h = Header()
print("empty", repr(str(h)), repr(h.encode()), h._chunks, h._maxlinelen, h._headerlen, repr(h._continuation_ws), str(h._charset))
print("vars order", list(vars(Header("abc", "utf-8", 40, "Subject", "\t"))))
h = Header("abc", "utf-8", 40, "Subject", "\t")
print("vars", h._maxlinelen, h._headerlen, repr(h._continuation_ws), str(h._charset), h._chunks[0][0], str(h._chunks[0][1]))
h = Header("abc", Charset("iso-8859-1"))
print("charset object", str(h._charset), h._charset.input_charset)
h = Header("é")
print("auto utf8", str(h), [(a, str(b)) for a, b in h._chunks])
h = Header("é", "us-ascii")
print("auto utf8 explicit", [(a, str(b)) for a, b in h._chunks])
h = Header("é", "iso-8859-1")
print("latin1", [(a, str(b)) for a, b in h._chunks], h.encode())
raises("bad charset name", Exception, Header, "x", "no-such-charset-xyz")
raises("unencodable", UnicodeEncodeError, Header, "世界", "iso-8859-1")
raises("bytes bad decode", UnicodeDecodeError, Header, b"\xff", "utf-8")
h = Header(b"\xffabc", "utf-8", errors="replace")
print("bytes errors replace", repr(str(h)))
h = Header(b"\xffabc", "utf-8", errors="ignore")
print("bytes errors ignore", repr(str(h)))
raises("bytes ascii bad", UnicodeDecodeError, Header, b"\xff")
raises("non-str non-bytes", Exception, Header, 5)
h = Header("日本語", "utf-8", errors="replace")
print("str errors replace", str(h), h.encode())
h = Header(maxlinelen=0)
print("maxlinelen 0", h._maxlinelen)

# --- append ---------------------------------------------------------------

h = Header("Hello")
h.append(" there")
h.append(b" bytes")
h.append("é")
h.append("ü", "utf-8")
h.append(b"\xc3\xa9", "utf-8")
h.append("x", Charset("iso-8859-1"))
h.append(bytearray(b" ba"))
print("append chunks", [(a, str(b)) for a, b in h._chunks])
print("append str", repr(str(h)))
print("append encode", repr(h.encode()))
h = Header()
h.append(b"\xe4\xf6", "unknown-8bit")
print("append unknown-8bit", [(a, str(b)) for a, b in h._chunks], repr(str(h)))
print("unknown-8bit encode", repr(h.encode()))
h = Header()
h.append(b"\xe4\xf6", "iso-8859-1")
print("append latin1 bytes", [(a, str(b)) for a, b in h._chunks], repr(h.encode()))
h = Header()
h.append(b"\xe4\xf6", "iso-8859-1", "strict")
h.append(b"\xe4\xf6\xff", "utf-8", "replace")
print("append errors", [(a, str(b)) for a, b in h._chunks])
h = Header()
raises("append bad errors", Exception, h.append, b"\xff", "utf-8", "strict")
raises("append bad codec errors", Exception, h.append, b"x", "utf-8", "no-such-handler")
raises("append no args", TypeError, h.append)
raises("append int", Exception, h.append, 5)
raises("append bad charset", Exception, h.append, "x", "no-such-charset-xyz")
h = Header("x", "utf-8")
h.append("y")
print("default charset reused", [(a, str(b)) for a, b in h._chunks])
h = Header()
h.append("é", "us-ascii", "replace")
print("us-ascii replace", [(a, str(b)) for a, b in h._chunks])
h = Header()
h.append("é", "us-ascii", "ignore")
print("us-ascii ignore", [(a, str(b)) for a, b in h._chunks])
h = Header()
h.append("é", "us-ascii", "xmlcharrefreplace")
print("us-ascii xmlcharrefreplace", [(a, str(b)) for a, b in h._chunks])

# --- __str__ / __eq__ / __ne__ / _nonctext --------------------------------

h = Header("Hello ", "us-ascii")
h.append("世界", "utf-8")
print("str", repr(str(h)), h == "Hello 世界", h != "Hello 世界", h == "other", h != "other")
print("str idempotent", repr(str(h)), repr(str(h)), [(a, str(b)) for a, b in h._chunks])
print("eq header", Header("abc") == Header("abc"), Header("abc") == Header("abd"), Header("abc") != Header("abd"))
print("eq other types", Header("abc") == 5, Header("abc") == None, Header("abc") != None, Header("abc") == b"abc")
print("eq str on left", "abc" == Header("abc"), "abd" == Header("abc"))
print("eq direct", Header("abc").__eq__("abc"), Header("abc").__eq__(5))
for chunk_args in [
    [("a", "us-ascii"), ("é", "utf-8")],
    [("é", "utf-8"), ("a", "us-ascii")],
    [("é", "utf-8"), (" a", "us-ascii")],
    [("é ", "utf-8"), ("a", "us-ascii")],
    [("a ", "us-ascii"), ("é", "utf-8")],
    [("a", "us-ascii"), (" é", "utf-8")],
    [("é", "utf-8"), ("ü", "iso-8859-1")],
    [("(a)", "us-ascii"), ("é", "utf-8"), ("(b)", "us-ascii")],
    [("a\\", "us-ascii"), ("é", "utf-8")],
    [("", "us-ascii"), ("é", "utf-8"), ("", "us-ascii")],
    [("é", "utf-8"), ("\t", "us-ascii"), ("é", "utf-8")],
    [("a", "us-ascii"), ("b", "us-ascii"), ("c", "us-ascii")],
]:
    h = Header()
    for s, cs in chunk_args:
        h.append(s, cs)
    print("chunks", chunk_args, "->", repr(str(h)), repr(h.encode()))

for ch in ["a", " ", "\t", "(", ")", "\\", "\n", "é", "", "ab", " ", " "]:
    print("nonctext", repr(ch), Header()._nonctext(ch))
raises("nonctext int", AttributeError, Header()._nonctext, 5)

h = Header()
h._chunks = [("a", Charset("utf-8")), ("b", Charset("utf-8")), ("c", None), ("d", Charset("utf-8"))]
h._normalize()
print("normalize", [(a, None if b is None else str(b)) for a, b in h._chunks])
h = Header()
h._normalize()
print("normalize empty", h._chunks)
h = Header("a")
h.append("b")
h.append("c", "utf-8")
h.append("d", "utf-8")
h._normalize()
print("normalize 2", [(a, str(b)) for a, b in h._chunks])
h = Header("one")
h.append("two")
print("normalize join", [(a, str(b)) for a, b in h._chunks], repr(str(h)))
print("normalize after str", [(a, str(b)) for a, b in h._chunks])

# --- encode ---------------------------------------------------------------

LONG_ASCII = "The quick brown fox jumps over the lazy dog, and then; it runs away from the farmer who owns the land"
show("short", Header("short subject").encode())
show("long default", Header(LONG_ASCII).encode())
show("long maxlinelen 40", Header(LONG_ASCII, maxlinelen=40).encode())
show("long maxlinelen 20", Header(LONG_ASCII, maxlinelen=20).encode())
show("long maxlinelen 1", Header("a b c", maxlinelen=1).encode())
show("long header_name", Header(LONG_ASCII, header_name="Subject").encode())
show("long header_name 2", Header(LONG_ASCII, maxlinelen=40, header_name="X-Very-Long-Header-Name").encode())
show("long ws tab", Header(LONG_ASCII, maxlinelen=40, continuation_ws="\t").encode())
show("long ws 8", Header(LONG_ASCII, maxlinelen=40, continuation_ws=" " * 8).encode())
show("long linesep crlf", Header(LONG_ASCII, maxlinelen=40).encode(linesep="\r\n"))
show("long linesep custom", Header(LONG_ASCII, maxlinelen=40).encode(linesep="|"))
show("encode maxlinelen arg", Header(LONG_ASCII).encode(maxlinelen=30))
show("encode maxlinelen 0", Header(LONG_ASCII).encode(maxlinelen=0))
show("init maxlinelen 0", Header(LONG_ASCII, maxlinelen=0).encode())
show("encode splitchars ;", Header("aaa;bbb ccc;ddd eee;fff ggg", maxlinelen=15).encode(splitchars=";"))
show("encode splitchars ,", Header("aaa,bbb ccc,ddd eee,fff ggg", maxlinelen=15).encode(splitchars=","))
show("encode splitchars space", Header("aaa;bbb ccc;ddd eee;fff ggg", maxlinelen=15).encode(splitchars=" "))
show("encode splitchars tab", Header("aaa;bbb\tccc;ddd\teee;fff\tggg", maxlinelen=15).encode(splitchars="\t"))
show("encode splitchars empty", Header("aaa;bbb ccc;ddd eee;fff ggg", maxlinelen=15).encode(splitchars=""))
show("encode splitchars default", Header("aaa;bbb ccc;ddd eee;fff ggg", maxlinelen=15).encode())
show("encode splitchars order", Header("aa bb,cc;dd ee,ff;gg hh", maxlinelen=12).encode(splitchars=",;"))
show("encode splitchars order 2", Header("aa bb,cc;dd ee,ff;gg hh", maxlinelen=12).encode(splitchars=";,"))
show("no break", Header("x" * 120).encode())
show("no break header", Header("x" * 120, header_name="Subject").encode())
show("no break then words", Header("x" * 90 + " y z", maxlinelen=40).encode())
show("words then no break", Header("a b " + "x" * 90 + " y z", maxlinelen=40).encode())
show("tabs", Header("aaa\tbbb\tccc\tddd\teee", maxlinelen=10).encode())
show("multi space", Header("aaa   bbb    ccc     ddd", maxlinelen=10).encode())
show("leading space", Header("   aaa bbb", maxlinelen=6).encode())
show("trailing space", Header("aaa bbb   ", maxlinelen=6).encode())
show("only space", Header("   ").encode())
show("empty", Header("").encode())
show("embedded newline", Header("line one\n continued").encode())
show("embedded newlines", Header("one\n two\n\tthree").encode())
show("embedded CR", Header("one\r two").encode())
show("embedded newline trailing", Header("one\n").encode())
show("embedded newline leading", Header("\none").encode())
show("embedded blank line", Header("one\n\n two").encode())
raises("embedded header", HeaderParseError, Header("one\nX-Evil: bad").encode)
raises("embedded header 2", HeaderParseError, Header("one\nFrom: me").encode)
show("embedded not header", Header("one\n X-Evil: bad").encode())
raises("encode bad linesep", Exception, Header("a").encode, linesep=5)
raises("encode bad splitchars", Exception, Header("a").encode, splitchars=5)
raises("encode bad maxlinelen", Exception, Header(LONG_ASCII).encode, maxlinelen="x")

# non-ASCII (RFC 2047)
show("utf8 short", Header("Café", "utf-8").encode())
show("utf8 auto", Header("Café").encode())
show("utf8 long", Header("日本語のテキスト " * 6, "utf-8").encode())
show("utf8 long maxlinelen 40", Header("日本語のテキスト " * 6, "utf-8", maxlinelen=40).encode())
show("utf8 long header_name", Header("日本語のテキスト " * 6, "utf-8", header_name="Subject").encode())
show("utf8 long ws tab", Header("日本語のテキスト " * 6, "utf-8", continuation_ws="\t").encode())
show("utf8 linesep", Header("日本語のテキスト " * 6, "utf-8").encode(linesep="\r\n"))
show("utf8 maxlinelen arg", Header("日本語のテキスト " * 6, "utf-8").encode(maxlinelen=50))
show("utf8 maxlinelen 0", Header("日本語のテキスト " * 6, "utf-8").encode(maxlinelen=0))
show("latin1 q", Header("Käse und Wurst", "iso-8859-1").encode())
show("latin1 long", Header("Käse und Wurst " * 8, "iso-8859-1").encode())
show("latin1 long 30", Header("Käse und Wurst " * 8, "iso-8859-1", maxlinelen=30).encode())
show("latin1 header", Header("Käse und Wurst " * 8, "iso-8859-1", header_name="Subject").encode())
show("mixed", (lambda h: (h.append(" and plain ascii text"), h.encode())[1])(Header("Café", "utf-8")))
show("mixed 2", (lambda h: (h.append("é", "utf-8"), h.append(" tail", "us-ascii"), h.encode())[2])(Header("head ")))
show("mixed 3", (lambda h: (h.append("é", "utf-8"), h.append("tail", "us-ascii"), h.encode())[2])(Header("head")))
show("mixed 4", (lambda h: (h.append("é", "utf-8"), h.append("(tail)", "us-ascii"), h.encode())[2])(Header("(head)")))
show("mixed long", (lambda h: (h.append("é " * 30, "utf-8"), h.append("ascii " * 20, "us-ascii"), h.encode())[2])(Header("start ", maxlinelen=50)))
show("two charsets", (lambda h: (h.append("ü", "iso-8859-1"), h.encode())[1])(Header("é", "utf-8")))
show("utf8 multi-line value", Header("é\nü", "utf-8").encode())
show("utf8 multi-line value 2", Header("é\n ü\n\tö", "utf-8").encode())
show("utf8 empty line", Header("é\n\nü", "utf-8").encode())
show("utf8 trailing nl", Header("é\n", "utf-8").encode())
show("encode unknown-8bit", (lambda h: (h.append(b"\xe4\xf6", "unknown-8bit"), h.encode())[1])(Header("x")))
show("encode twice", (lambda h: (h.encode(), h.encode(), h.encode(maxlinelen=20))[2])(Header(LONG_ASCII)))
show("encode after str", (lambda h: (str(h), h.encode())[1])(Header(LONG_ASCII, maxlinelen=30)))
show("encode no chunks", Header(maxlinelen=10).encode())
show("encode header_name only", Header("", header_name="Subject").encode())

# Long structured values
show("received", Header("from mail.example.com (mail.example.com [192.0.2.1]) by mx.example.org with ESMTP id 12345; Mon, 1 Jan 2024 00:00:00 +0000", header_name="Received").encode())
show("to list", Header("Alice <alice@example.com>, Bob <bob@example.com>, Carol <carol@example.com>, Dave <dave@example.com>", header_name="To").encode())
show("content-type", Header('multipart/mixed; boundary="==============1234567890=="; charset="utf-8"; format=flowed; delsp=yes', header_name="Content-Type", continuation_ws="\t").encode())

# --- _ValueFormatter / _Accumulator ----------------------------------------

vf = H._ValueFormatter(9, 20, " ", ";, \t")
vf.feed("", "aaa bbb ccc ddd eee fff", H.USASCII)
print("vf str", repr(str(vf)), repr(vf._str("|")))
vf = H._ValueFormatter(0, 30, " ", ";, \t")
vf.feed("", "short", H.USASCII)
vf.add_transition()
vf.feed("", "é" * 20, H.UTF8)
vf.newline()
print("vf lines", repr(vf._str("\n")))
vf = H._ValueFormatter(0, 12, " ", ";, \t")
vf._ascii_split("", "aaa bbb ccc ddd", ";, \t")
print("vf ascii split", repr(str(vf)))
vf = H._ValueFormatter(0, 12, " ", ";, \t")
vf._append_chunk("", "aaa")
vf._append_chunk(" ", "bbb")
vf._append_chunk(" ", "ccc")
print("vf append chunk", repr(str(vf)))
vf = H._ValueFormatter(0, 12, " ", ";, \t")
print("vf maxlengths", [x for _, x in zip(range(4), vf._maxlengths())])
print("vf maxlengths iter", iter(vf._maxlengths()) is not None)

acc = H._Accumulator(5)
print("acc", len(acc), repr(str(acc)), acc.part_count(), acc.is_onlyws(), acc.pop())
acc.push(" ", "abc")
acc.push("", "def")
print("acc 2", len(acc), repr(str(acc)), acc.part_count(), acc.is_onlyws())
print("acc pop_from", acc.pop_from(1), len(acc), repr(str(acc)))
acc.reset([(" ", "x"), ("  ", "y")])
print("acc reset", len(acc), repr(str(acc)), acc.part_count())
acc.reset()
print("acc reset empty", len(acc), acc.is_onlyws())
acc.push(" ", " ")
print("acc onlyws", acc.is_onlyws())

# --- interplay with other email modules -------------------------------------

print("charset.header_encode_lines", Charset("utf-8").header_encode_lines("é" * 10, iter([20, 30, 30, 30])))
print("quoprimime header_decode", email.quoprimime.header_decode("a_b=C3=A9"))
print("base64mime decode", email.base64mime.decode("SGVsbG8="))
print("_max_append", (lambda L: (email.quoprimime._max_append(L, "  abc", 10), email.quoprimime._max_append(L, "def", 10, "-"), email.quoprimime._max_append(L, "ghijkl", 10), L)[3])([]))
raises("_max_append bytes", TypeError, email.quoprimime._max_append, [], b" xyz", 10)

# Header subclass keeps working through the native methods
class MyHeader(Header):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.extra = "set"

mh = MyHeader("sub class", maxlinelen=5)
print("subclass", str(mh), repr(mh.encode()), mh.extra, mh == "sub class", isinstance(mh, Header), list(vars(mh)))
print("subclass decode", decode_header(mh))
print("make_header type", type(make_header([("a", None)])).__name__)

# patched globals are honoured
saved = H.MAXLINELEN
H.MAXLINELEN = 10
print("patched MAXLINELEN", repr(Header("aaa bbb ccc ddd").encode()))
H.MAXLINELEN = saved
print("restored", repr(Header("aaa bbb ccc ddd").encode()))
