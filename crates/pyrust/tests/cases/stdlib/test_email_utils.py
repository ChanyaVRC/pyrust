"""CPython 3.12.3 parity tests for the native `email.utils` and
`email._parseaddr` modules (issue #3610).

Covers the module surfaces (names, namespace order, `__all__`, docstrings,
signatures; 3.12.3 has no `strict` keyword), `parseaddr` / `getaddresses`
(quoted names, comments, angle brackets, route addresses, groups, folded
headers, domain literals, malformed input), the `AddrlistClass` /
`AddressList` parsers (method by method, instance state, set operations,
subclass overrides), `formataddr`, `quote` / `unquote`, `formatdate` /
`format_datetime`, `parsedate` / `parsedate_tz` / `_parsedate_tz` /
`parsedate_to_datetime` / `mktime_tz`, the RFC 2231 helpers, `make_msgid`,
`localtime`, `_has_surrogates` / `_sanitize`, and argument errors.
"""

import datetime
import email
import email._parseaddr
import email.charset
import email.utils
import inspect
import re
import warnings
from email._parseaddr import AddressList, AddrlistClass


def show(label, value):
    print(f"{label}: {value!r}")


def err(label, fn):
    try:
        result = fn()
    except BaseException as exc:
        print(f"{label}: {type(exc).__name__}: {exc}")
    else:
        print(f"{label}: OK {result!r}")


utils = email.utils
pa = email._parseaddr

# --- 1. Module surfaces --------------------------------------------------------
show("utils.__all__", utils.__all__)
show("utils.__doc__", utils.__doc__)
show("utils names", [k for k in vars(utils) if not k.startswith("__")])
show("pa.__all__", pa.__all__)
show("pa.__doc__", pa.__doc__)
show("pa names", [k for k in vars(pa) if not k.startswith("__")])
show("constants", (utils.COMMASPACE, utils.EMPTYSTRING, utils.UEMPTYSTRING, utils.CRLF, utils.TICK))
show("pa constants", (pa.SPACE, pa.EMPTYSTRING, pa.COMMASPACE))
show("_monthnames", pa._monthnames)
show("_daynames", pa._daynames)
show("_timezones", pa._timezones)
show("imports", [utils.os.__name__, utils.re.__name__, utils.time.__name__,
                 utils.random.__name__, utils.socket.__name__, utils.datetime.__name__,
                 utils.urllib.__name__, utils.urllib.parse.__name__])
show("pa imports", [pa.time.__name__, pa.calendar.__name__])
show("reexports", [utils.quote is pa.quote, utils._AddressList is pa.AddressList,
                   utils.mktime_tz is pa.mktime_tz, utils.parsedate is pa.parsedate,
                   utils.parsedate_tz is pa.parsedate_tz,
                   utils._parsedate_tz is pa._parsedate_tz,
                   utils.Charset is email.charset.Charset])
show("patterns", [utils.specialsre.pattern, utils.escapesre.pattern,
                  utils.rfc2231_continuation.pattern])
show("rfc2231_continuation ASCII", bool(utils.rfc2231_continuation.flags & re.ASCII))
show("email.utils is attr", email.utils is utils)

functions = [
    "_has_surrogates", "_sanitize", "formataddr", "getaddresses",
    "_format_timetuple_and_zone", "formatdate", "format_datetime", "make_msgid",
    "parsedate_to_datetime", "parseaddr", "unquote", "decode_rfc2231",
    "encode_rfc2231", "decode_params", "collapse_rfc2231_value", "localtime",
]
for name in functions:
    f = getattr(utils, name)
    print(name, f.__name__, f.__module__, str(inspect.signature(f)), repr(f.__doc__))
for name in ["parsedate_tz", "_parsedate_tz", "parsedate", "mktime_tz", "quote"]:
    f = getattr(pa, name)
    print(name, f.__name__, f.__module__, str(inspect.signature(f)), repr(f.__doc__))
show("strict in parseaddr", "strict" in inspect.signature(utils.parseaddr).parameters)
show("strict in getaddresses", "strict" in inspect.signature(utils.getaddresses).parameters)

for cls in (AddrlistClass, AddressList):
    show(cls.__name__ + " module", cls.__module__)
    show(cls.__name__ + " doc", cls.__doc__)
    show(cls.__name__ + " methods", [k for k in vars(cls) if not k.startswith("__")])
    show(cls.__name__ + " dunders", sorted(k for k in ("__init__", "__len__", "__add__",
                                                       "__iadd__", "__sub__", "__isub__",
                                                       "__getitem__") if k in vars(cls)))
show("AddressList bases", [b.__name__ for b in AddressList.__mro__])
for name in ["gotonext", "getaddrlist", "getaddress", "getrouteaddr", "getaddrspec",
             "getdomain", "getdelimited", "getquote", "getcomment", "getdomainliteral",
             "getatom", "getphraselist"]:
    print("doc", name, repr(getattr(AddrlistClass, name).__doc__))
show("AddrlistClass.__init__ doc", AddrlistClass.__init__.__doc__)

# --- 2. parseaddr ----------------------------------------------------------------
addresses = [
    "Alice <alice@example.com>",
    '"Smith, Alice" <alice@example.com>',
    "bob@example.com",
    "bob@example.com (Bob Jones)",
    "(Comment) bob@example.com",
    "Bob Jones <bob@example.com> (work)",
    "<bob@example.com>",
    "<@route.example,@other.example:bob@example.com>",
    "Bob <bob@[127.0.0.1]>",
    "bob@[IPv6:::1]",
    '"quoted \\"name\\"" <q@example.com>',
    '"a\\\\b" <a@example.com>',
    'joe."smith jr"@example.com',
    "joe . smith @ example . com",
    "Undisclosed recipients:;",
    "Group: a@example.com, B <b@example.com>;",
    "Group: a@example.com, B <b@example.com>; trailing@example.com",
    "Alice\r\n <alice@example.com>",
    "Alice\n\t<alice@example.com>",
    "a@example.com, b@example.com",
    "",
    "   ",
    "alice",
    "alice@",
    "@example.com",
    "a@malicious.org@important.com",
    "<a@b@c.com>",
    "alice@example.com>",
    "<alice@example.com",
    "Alice <alice@example.com",
    "Alice alice@example.com>",
    "Alice (unclosed <alice@example.com>",
    "Alice) <alice@example.com>",
    '"unterminated <alice@example.com>',
    "a.b.c@d.e.f",
    "first.last@sub.example.com",
    "x(c1)@y(c2).com",
    "a@b.com (c1) (c2)",
    "Name (c1) <a@b.com> (c2)",
    "foo bar baz <a@b.com>",
    "J. Random Hacker <jrh@example.com>",
    "<>",
    "Mr. X <x@y.z>",
    "Tést <test@example.com>",
    "a\\@b@example.com",
    ",,a@b.com,,",
    ";",
    ":",
    "<:a@b.com>",
    "<@a.com:b@c.com",
]
for addr in addresses:
    show("parseaddr " + repr(addr), utils.parseaddr(addr))
show("parseaddr None", utils.parseaddr(None))
show("parseaddr 0", utils.parseaddr(0))
show("parseaddr list", utils.parseaddr(["a@b.com"]))
show("parseaddr list2", utils.parseaddr(["Al", " ", "<", "a@b", ">"]))
err("parseaddr int", lambda: utils.parseaddr(123))
err("parseaddr bytes", lambda: utils.parseaddr(b"a@b.com"))
err("parseaddr strict", lambda: utils.parseaddr("a@b.com", strict=False))
err("parseaddr no args", lambda: utils.parseaddr())

# --- 3. getaddresses ------------------------------------------------------------
show("getaddresses basic", utils.getaddresses([
    "Alice <alice@example.com>, Bob <bob@example.com>",
    "Carol <carol@example.com>",
    "Team: dave@example.com, Eve <eve@example.com>;",
]))
show("getaddresses empty", utils.getaddresses([]))
show("getaddresses blanks", utils.getaddresses(["", " "]))
show("getaddresses folded", utils.getaddresses(["Alice\r\n <a@example.com>,\r\n\tBob <b@example.com>"]))
show("getaddresses malformed", utils.getaddresses(["alice@example.com>", "<bob@example.com", '"x" <y'] ))
show("getaddresses non-str", utils.getaddresses([1, None, "a@b.c"]))
show("getaddresses tuple", utils.getaddresses(("x@y.z",)))
show("getaddresses generator", utils.getaddresses(s for s in ["g@h.i", "j@k.l"]))
show("getaddresses commas", utils.getaddresses(['"a, b" <ab@x.y>, c@d.e']))
err("getaddresses int", lambda: utils.getaddresses(5))
err("getaddresses strict", lambda: utils.getaddresses(["a@b.c"], strict=True))


# --- 4. AddrlistClass / AddressList ---------------------------------------------
def state(p):
    return (p.pos, p.commentlist)


p = AddrlistClass('  (c1)\t(c2) "q\\"x" rest')
show("init attrs", [k for k in vars(p)])
show("init values", (p.specials, p.pos, p.LWS, p.CR, p.FWS, p.atomends, p.phraseends, p.field, p.commentlist))
show("gotonext", (p.gotonext(), state(p)))
show("getquote", (p.getquote(), state(p)))
show("getatom", (p.getatom(), state(p)))
show("gotonext2", (p.gotonext(), state(p)))
show("getatom phraseends", (p.getatom(p.phraseends), state(p)))

p = AddrlistClass("(outer (inner) \\) x) [1.2\\].3] <a@b>")
show("getcomment", (p.getcomment(), state(p)))
p.pos += 1
show("getdomainliteral", (p.getdomainliteral(), state(p)))
p.pos += 1
show("getrouteaddr", (p.getrouteaddr(), state(p)))
show("getrouteaddr end", AddrlistClass("x").getrouteaddr())
show("getdelimited mismatch", AddrlistClass("abc").getdelimited("[", "]"))
q = AddrlistClass("{a(b)c}")
show("getdelimited custom", (q.getdelimited("{", "}"), state(q)))
q = AddrlistClass("{a(b)c}")
show("getdelimited nocomments", (q.getdelimited("{", "}", False), state(q)))
p = AddrlistClass("a . b@ c . d (x)")
show("getaddrspec", (p.getaddrspec(), state(p)))
p = AddrlistClass("ex.am(cm)ple.com rest")
show("getdomain", (p.getdomain(), state(p)))
p = AddrlistClass("x@y@z")
p.pos = 2
show("getdomain @", (p.getdomain(), state(p)))
p = AddrlistClass('Mr. "Q" (c) Smith <s@t.u>')
show("getphraselist", (p.getphraselist(), state(p)))
p = AddrlistClass("a@b.c, (only comment), d@e.f")
show("getaddress1", (p.getaddress(), state(p)))
show("getaddress2", (p.getaddress(), state(p)))
show("getaddress3", (p.getaddress(), state(p)))
show("getaddrlist", AddrlistClass("a@b.c,,d@e.f").getaddrlist())
p = AddrlistClass("abc")
p.pos = -1
show("negative pos", (p.getatom(), state(p)))
err("getquote at end", lambda: AddrlistClass("").getquote())
err("getdelimited at end", lambda: AddrlistClass("x").getdelimited())
err("getatom list field", lambda: AddrlistClass([1, 2]).getatom())
show("getatom list of str", AddrlistClass(["ab", "c", " ", "d"]).getatom())
p = AddrlistClass("a b")
p.LWS = "b"
show("custom LWS", (p.gotonext(), p.getatom(), state(p)))
p = AddrlistClass("x(c)y")
p.commentlist = ["pre"]
show("existing commentlist", (p.getdomain(), p.commentlist))
err("deleted field", lambda: (lambda q: (delattr(q, "field"), q.gotonext()))(AddrlistClass("x")))


class Upper(AddrlistClass):
    def getatom(self, atomends=None):
        return super().getatom(atomends).upper()


class NoComments(AddrlistClass):
    def getcomment(self):
        result = super().getcomment()
        return "<" + result + ">"


class Tracing(AddressList):
    calls = []

    def getaddress(self):
        Tracing.calls.append(self.pos)
        return super().getaddress()


show("override getatom", Upper("john.doe@example.com (x)").getaddrlist())
show("override getcomment", NoComments("a@b.c (hi) (there)").getaddrlist())
t = Tracing("a@b.c, d@e.f")
show("override getaddress", (t.addresslist, Tracing.calls))
inst = AddrlistClass("a@b.c (x)")


def patched_comment():
    inst.pos += 3
    return "patched"


inst.getcomment = patched_comment
show("instance override", (inst.getaddrlist(), inst.pos, inst.commentlist))

a = AddressList("a@b.c, Bob <b@c.d>")
b = AddressList("b@c.d, e@f.g")
show("len", (len(a), len(b), len(AddressList(""))))
show("getitem", (a[0], a[-1], a[0:1]))
show("in", (("", "a@b.c") in a, ("x", "y") in a))
show("iter", list(a))
show("add", (a + b).addresslist)
show("sub", (a - b).addresslist)
c = AddressList("a@b.c, x@y.z")
c += b
show("iadd", c.addresslist)
c -= a
show("isub", c.addresslist)
d = AddressList("a@b.c, d@e.f, g@h.i")
d -= d
show("isub self", d.addresslist)
e = AddressList("a@b.c")
e += e
show("iadd self", e.addresslist)
show("add type", type(a + b).__name__)
err("getitem out of range", lambda: a[10])
show("AddressList(None)", (AddressList(None).addresslist, AddressList(None).field))

# --- 5. formataddr ----------------------------------------------------------------
pairs = [
    ("Alice", "alice@example.com"),
    ("Smith, Alice", "alice@example.com"),
    ('A "B" \\C', "a@example.com"),
    ("", "plain@example.com"),
    (None, "plain@example.com"),
    ("José", "jose@example.com"),
    ("日本語", "nihongo@example.com"),
    ("Dr. Who", "who@example.com"),
    ("a[b]", "x@y.z"),
    ("semi;colon", "x@y.z"),
    ("at@sign", "x@y.z"),
    ("plain name", "x@y.z"),
]
for pair in pairs:
    show("formataddr " + repr(pair), utils.formataddr(pair))
show("formataddr latin-1", utils.formataddr(("José", "j@x.y"), "iso-8859-1"))
show("formataddr Charset", utils.formataddr(("José", "j@x.y"), email.charset.Charset("utf-8")))
show("formataddr list", utils.formataddr(["Name", "n@x.y"]))
err("formataddr non-ascii address", lambda: utils.formataddr(("A", "jösé@x.y")))
err("formataddr 3-tuple", lambda: utils.formataddr(("a", "b", "c")))
err("formataddr 1-tuple", lambda: utils.formataddr(("a",)))
err("formataddr bytes name", lambda: utils.formataddr((b"x", "a@b.c")))
err("formataddr bad charset", lambda: utils.formataddr(("José", "j@x.y"), 5))


class HE:
    def header_encode(self, s):
        return "ENC(" + s + ")"


show("formataddr duck charset", utils.formataddr(("Zoë", "z@x.y"), HE()))

# --- 6. quote / unquote ----------------------------------------------------------
for s in ['a"b\\c', "plain", "", '\\\\', '"']:
    show("quote " + repr(s), utils.quote(s))
for s in ['"hello \\"world\\" \\\\!"', "<id@example.com>", "plain", '"', "<", '""', "<>",
          '"x', "x\"", "<x", "x>", "'single'", '"<both>"', "<\"x\">", "é", '"é"']:
    show("unquote " + repr(s), utils.unquote(s))
show("unquote list", utils.unquote(["a"]))
err("unquote bytes", lambda: utils.unquote(b'"x"'))
err("unquote int", lambda: utils.unquote(5))
err("quote bytes", lambda: utils.quote(b"x"))
err("quote int", lambda: utils.quote(5))

# --- 7. formatdate / format_datetime ----------------------------------------------
for tv in (0, 1, 86399.9, 1000000000, 1700000000.5, 4102444800):
    show("formatdate " + repr(tv), (utils.formatdate(tv), utils.formatdate(tv, usegmt=True)))
show("formatdate kw", utils.formatdate(timeval=1e9, usegmt=True))
show("formatdate now shape", bool(re.fullmatch(
    r"[A-Z][a-z]{2}, \d\d [A-Z][a-z]{2} \d{4} \d\d:\d\d:\d\d -0000", utils.formatdate())))
show("formatdate localtime shape", bool(re.fullmatch(
    r"[A-Z][a-z]{2}, \d\d [A-Z][a-z]{2} \d{4} \d\d:\d\d:\d\d [+-]\d{4}",
    utils.formatdate(0, localtime=True, usegmt=True))))
err("formatdate str", lambda: utils.formatdate("x"))
utc = datetime.timezone.utc
dts = [
    datetime.datetime(2024, 1, 2, 3, 4, 5, tzinfo=utc),
    datetime.datetime(2024, 1, 2, 3, 4, 5),
    datetime.datetime(1999, 12, 31, 23, 59, 59, tzinfo=datetime.timezone(datetime.timedelta(hours=5, minutes=30))),
    datetime.datetime(2000, 2, 29, 12, 0, tzinfo=datetime.timezone(-datetime.timedelta(hours=8))),
    datetime.datetime(1, 1, 1, tzinfo=utc),
    datetime.datetime(9999, 12, 31, 23, 59, 59, 999999),
    datetime.datetime(2024, 6, 1, tzinfo=datetime.timezone(datetime.timedelta(seconds=30))),
]
for dt in dts:
    show("format_datetime " + dt.isoformat(), utils.format_datetime(dt))
show("format_datetime usegmt", utils.format_datetime(dts[0], usegmt=True))
show("format_datetime date-ish", utils.format_datetime(datetime.datetime(2024, 3, 4)))
err("format_datetime usegmt naive", lambda: utils.format_datetime(dts[1], usegmt=True))
err("format_datetime usegmt offset", lambda: utils.format_datetime(dts[2], usegmt=True))
err("format_datetime usegmt zero offset", lambda: utils.format_datetime(
    datetime.datetime(2024, 1, 1, tzinfo=datetime.timezone(datetime.timedelta(0), "Z")), usegmt=True))
err("format_datetime date", lambda: utils.format_datetime(datetime.date(2024, 1, 1)))
err("format_datetime str", lambda: utils.format_datetime("2024"))
show("_format_timetuple_and_zone", utils._format_timetuple_and_zone((2024, 5, 6, 7, 8, 9, 0, 0, 0), "+0100"))
show("_format_timetuple_and_zone neg wday", utils._format_timetuple_and_zone((2024, 5, 6, 7, 8, 9, -1, 0, 0), "Z"))
err("_format_timetuple_and_zone short", lambda: utils._format_timetuple_and_zone((2024,), "Z"))
err("_format_timetuple_and_zone month 13", lambda: utils._format_timetuple_and_zone((2024, 13, 1, 0, 0, 0, 0), "Z"))

# --- 8. parsedate & friends --------------------------------------------------------
dates = [
    "Fri, 09 Nov 2001 01:08:47 -0000",
    "Tue, 15 Nov 1994 08:12:31 +0200",
    "Tue, 15 Nov 1994 08:12:31 GMT",
    "15 Nov 1994 08:12:31 UTC",
    "Mon, 20 Nov 1995 19:12:08 EST",
    "Mon, 20 Nov 1995 19:12:08 PDT",
    "Mon, 20 Nov 1995 19:12:08 cdt",
    "Mon, 20 Nov 1995 19:12:08 Z",
    "Mon, 20 Nov 1995 19:12:08 UT",
    "Mon, 20 Nov 1995 19:12:08 XYZ",
    "Mon, 20 Nov 1995 19:12:08",
    "Mon, 20 Nov 95 19:12:08 +0000",
    "Mon, 20 Nov 68 19:12:08 +0000",
    "Mon, 20 Nov 69 19:12:08 +0000",
    "Mon, 20 Nov 00 19:12:08 +0000",
    "Monday, 20-Nov-95 19:12:08 GMT",
    "20-Nov-1995 19:12:08 GMT",
    "Mon,20 Nov 1995 19:12:08 +0100",
    "Mon , 20 Nov 1995 19:12:08 +0100",
    "20 November 1995 19:12 +0100",
    "Nov 20 1995 19:12:08 +0100",
    "1995 Nov 20 19:12:08 +0100",
    "20 Nov 19:12:08 1995 +0100",
    "20 Nov 1995 19.12.08 +0100",
    "20 Nov 1995 19.12 +0100",
    "20 Nov 1995 19:12:08+0100",
    "20 Nov 1995 19:12:08-0530",
    "20 Nov 1995 19:12:08 -0530",
    "20 Nov 1995 19:12:08 +2359",
    "20 Nov 1995 19:12:08 -0001",
    "20 Nov 1995 19:12:08 +12345",
    "20 Nov 1995, 19:12:08, +0100",
    "20 Nov 1995 19:12:08 +01_00",
    "20, Nov, 1995, 19:12:08",
    "Thu, 01 Jan 1970 00:00:00 +0000",
    "Wed, 31 Dec 2099 23:59:59 +1400",
    "Sat, 29 Feb 2025 12:00:00 +0000",
    "Sun, 31 Apr 2024 12:00:00 +0000",
    "Sun, 01 Jan 2024 25:00:00 +0000",
    "Sun, 01 Jan 2024 12:61:00 +0000",
    "Sun, 01 Jan 2024 12:00:60 +0000",
    "Sun, 01 Jan 0 12:00:00 +0000",
    "Sun, 01 Jan -5 12:00:00 +0000",
    "Sun, 01 Foo 2024 12:00:00 +0000",
    "Sun, 01 Jan 2024",
    "Sun, 01 Jan 2024 12",
    "Sun, 01 Jan 2024 1:2:3:4 +0000",
    "Sun, xx Jan 2024 12:00:00 +0000",
    "Jan",
    "not a date",
    "",
    "   ",
    "Fri,",
    "Fri, 09 Nov 2001 01:08:47 -0000 extra stuff",
    "09 Nov 2001 01:08:47 -0000",
    "9 Nov 2001 1:8:47",
    "Tue, 15 Nov 1994 08:12:31 +0200 (CEST)",
    "Fri, 09 Nov 2001 01:08:47 +0000",
    "Fri, 09 Nov 2001 01:08:47 -0000",
    "Fri, 09 Nov 2001 01:08:47 +0000",
    "Fri, 09 nov 2001 01:08:47 +0000",
    "Fri, 09 NOVEMBER 2001 01:08:47 +0000",
    "Fri, 09 Nov 2001 01:08:47 est",
    "Fri, 09 Nov 2001 01:08:47 ,",
    "Fri, 09 Nov 2001, 01:08:47",
    "Fri, 09 Nov 2001 01:08:47 GMT+0100",
    "Fri, 09 Nov ٢٠٠١ 01:08:47 +0000"[:0] + "Fri, 09 Nov 2001 01:08:47 +0000",
]
for d in dates:
    print("date", repr(d))
    show("  parsedate", utils.parsedate(d))
    show("  parsedate_tz", utils.parsedate_tz(d))
    show("  _parsedate_tz", utils._parsedate_tz(d))
    err("  parsedate_to_datetime", lambda: utils.parsedate_to_datetime(d))
    tz = utils.parsedate_tz(d)
    if tz is not None and utils._parsedate_tz(d)[9] is not None:
        err("  mktime_tz", lambda: utils.mktime_tz(tz))
show("parsedate None", (utils.parsedate(None), utils.parsedate_tz(None), utils._parsedate_tz(None)))
show("parsedate 0", utils.parsedate(0))
err("parsedate int", lambda: utils.parsedate(5))
err("parsedate bytes", lambda: utils.parsedate(b"Fri, 09 Nov 2001 01:08:47 -0000"))
err("parsedate_to_datetime None", lambda: utils.parsedate_to_datetime(None))
err("parsedate_to_datetime empty", lambda: utils.parsedate_to_datetime(""))
naive = utils.parsedate_to_datetime("Fri, 09 Nov 2001 01:08:47 -0000")
show("naive", (naive, naive.tzinfo))
aware = utils.parsedate_to_datetime("Tue, 15 Nov 1994 08:12:31 +0200")
show("aware", (aware.isoformat(), aware.utcoffset(), type(aware.tzinfo).__name__))
show("round trip", utils.format_datetime(aware))
show("mktime_tz", utils.mktime_tz((2001, 11, 9, 1, 8, 47, 0, 1, -1, 0)))
show("mktime_tz offset", utils.mktime_tz((2001, 11, 9, 1, 8, 47, 0, 1, -1, -18000)))
show("mktime_tz list", utils.mktime_tz([1970, 1, 1, 0, 0, 0, 0, 1, -1, 3600]))
show("mktime_tz None type", type(utils.mktime_tz((2001, 11, 9, 1, 8, 47, 0, 1, -1, None))).__name__)
err("mktime_tz short", lambda: utils.mktime_tz((2001, 11, 9)))
err("mktime_tz None list", lambda: utils.mktime_tz([2001, 11, 9, 1, 8, 47, 0, 1, -1, None]))

# --- 9. RFC 2231 -----------------------------------------------------------------
show("encode_rfc2231", utils.encode_rfc2231("hello world", "utf-8", "en"))
show("encode_rfc2231 plain", utils.encode_rfc2231("foo bar/baz?"))
show("encode_rfc2231 charset", utils.encode_rfc2231("café", "utf-8"))
show("encode_rfc2231 latin-1", utils.encode_rfc2231("café", "latin-1"))
show("encode_rfc2231 language only", utils.encode_rfc2231("x y", language="fr"))
show("encode_rfc2231 empty charset", utils.encode_rfc2231("x y", ""))
err("encode_rfc2231 non-ascii", lambda: utils.encode_rfc2231("café"))
for s in ["utf-8'en'hello%20world", "plain", "a'b", "a'b'c'd", "''", "'''"]:
    show("decode_rfc2231 " + repr(s), utils.decode_rfc2231(s))
err("decode_rfc2231 bytes", lambda: utils.decode_rfc2231(b"a'b'c"))

params_cases = [
    [("attachment", ""), ("filename*0*", "utf-8''caf%C3%A9"), ("filename*1*", "%20menu.txt")],
    [("text/plain", ""), ("charset", '"us-ascii"'), ("format", "flowed")],
    [("x", ""), ("title*", "us-ascii'en-us'This%20is%20%2A%2A%2Afun%2A%2A%2A")],
    [("x", ""), ("title*1", "second"), ("title*0", '"first "'), ("other", "o")],
    [("x", ""), ("name*10", "k"), ("name*2", "c"), ("name*1", "b"), ("name*0", "a")],
    [("x", ""), ("name*0*", "iso-8859-1''%E9t%E9"), ("name*1", " plain")],
    [("x", ""), ("bad*x", "v"), ("ok*", "''v%20w")],
    [("x", ""), ("quote", 'a"b\\c')],
    [("x", ""), ("n*\n", "nl")],
    [("x", ""), ("n*0*", "%"), ("n*1*", "%4"), ("n*2*", "%41")],
    [("only", "")],
]
for params in params_cases:
    show("decode_params " + repr(params[1:2]), utils.decode_params(params))
err("decode_params mixed numbering", lambda: utils.decode_params(
    [("x", ""), ("n*", "a"), ("n*0", "b")]))
err("decode_params empty", lambda: utils.decode_params([]))
err("decode_params bad pair", lambda: utils.decode_params([("x", ""), ("a", "b", "c")]))
show("decode_params str pairs", utils.decode_params(["xy", "ab"]))

collapse_cases = [
    ("utf-8", "", "caf\xc3\xa9"),
    ("utf-8", "en", "bad \xff byte"),
    ("iso-8859-1", "", "\xe9t\xe9"),
    (None, None, "plain"),
    (None, None, "caf\xe9"),
    ("no-such-charset", "", '"fallback"'),
    ("us-ascii", "", "x\x80y"),
    '"quoted"',
    "<angle>",
    "plain",
    ("a", "b"),
    ("a", "b", "c", "d"),
]
for value in collapse_cases:
    err("collapse " + repr(value), lambda: utils.collapse_rfc2231_value(value))
show("collapse errors=ignore", utils.collapse_rfc2231_value(("utf-8", "", "a\xffb"), errors="ignore"))
show("collapse fallback", utils.collapse_rfc2231_value((None, "", "caf\xe9"), fallback_charset="latin-1"))
err("collapse strict", lambda: utils.collapse_rfc2231_value(("utf-8", "", "a\xffb"), errors="strict"))
err("collapse bad charset type", lambda: utils.collapse_rfc2231_value((5, "", "x")))

# --- 10. make_msgid --------------------------------------------------------------
mid = utils.make_msgid()
show("make_msgid shape", bool(re.fullmatch(r"<\d+\.\d+\.\d+@[^>]+>", mid)))
show("make_msgid idstring", bool(re.fullmatch(r"<\d+\.\d+\.\d+\.test@example\.org>",
                                              utils.make_msgid(idstring="test", domain="example.org"))))
show("make_msgid domain", utils.make_msgid(domain="d.example").endswith("@d.example>"))
show("make_msgid unique", utils.make_msgid() != utils.make_msgid())
err("make_msgid int idstring", lambda: utils.make_msgid(idstring=5))
show("make_msgid int domain", utils.make_msgid(domain=5).endswith("@5>"))

# --- 11. localtime ----------------------------------------------------------------
aware_utc = datetime.datetime(2024, 1, 2, 3, 4, 5, tzinfo=utc)
lt = utils.localtime(aware_utc)
show("localtime aware", (lt.tzinfo is not None, lt.timestamp() == aware_utc.timestamp()))
show("localtime now", utils.localtime().tzinfo is not None)
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    lt2 = utils.localtime(aware_utc, isdst=1)
    lt3 = utils.localtime(aware_utc, isdst=None)
show("localtime isdst warnings", [(w.category.__name__, str(w.message)) for w in caught])
show("localtime isdst result", lt2 == lt)
err("localtime str", lambda: utils.localtime("x"))

# --- 12. surrogates -----------------------------------------------------------------
for s in ["plain", "café", "a\udcffb", "\udc80", ""]:
    show("_has_surrogates " + repr(s), utils._has_surrogates(s))
    show("_sanitize " + repr(s), utils._sanitize(s))
err("_has_surrogates bytes", lambda: utils._has_surrogates(b"x"))

# --- 13. Argument errors -------------------------------------------------------------
err("formataddr no args", lambda: utils.formataddr())
err("formataddr extra", lambda: utils.formataddr(("a", "b"), "utf-8", 3))
err("formatdate kw", lambda: utils.formatdate(bogus=1))
err("format_datetime dup", lambda: utils.format_datetime(dts[0], dt=dts[0]))
err("decode_params no args", lambda: utils.decode_params())
err("unquote kw", lambda: utils.unquote(str='"x"'))
show("unquote kw ok", utils.unquote(str='"x"'))
err("quote no args", lambda: pa.quote())
err("parsedate_tz extra", lambda: pa.parsedate_tz("a", "b"))
err("mktime_tz no args", lambda: utils.mktime_tz())
err("AddrlistClass no args", lambda: AddrlistClass())
err("getatom extra", lambda: AddrlistClass("x").getatom(None, 1))
err("getdelimited missing", lambda: AddrlistClass("x").getdelimited("x"))
