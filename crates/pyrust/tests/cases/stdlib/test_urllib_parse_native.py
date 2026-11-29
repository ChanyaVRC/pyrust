# CPython 3.12.3 parity for the native `urllib.parse` port (#3545).
#
# Covers the module surface (`__all__`, scheme tables, namespace and class
# dictionary order, docstrings), urlparse / urlsplit / urlunparse /
# urlunsplit / urljoin / urldefrag for `str` and `bytes` (IPv6 brackets,
# ports, NFKC netloc check, WHATWG stripping, allow_fragments, RFC 3986
# dot segments), the result classes (properties, encode / decode, geturl,
# named tuple behaviour, __slots__, subclasses), quoting and unquoting,
# parse_qs / parse_qsl / urlencode, unwrap and the legacy split helpers,
# the lru_cache wrappers and clear_cache(), late binding through the module
# globals, and CPython's errors for odd argument types.  Everything printed
# is platform independent.
import copy
import pickle
import sys
import urllib
import urllib.parse as P
import warnings
from urllib.parse import (
    DefragResult,
    DefragResultBytes,
    ParseResult,
    ParseResultBytes,
    SplitResult,
    SplitResultBytes,
    parse_qs,
    parse_qsl,
    quote,
    quote_from_bytes,
    quote_plus,
    unquote,
    unquote_plus,
    unquote_to_bytes,
    unwrap,
    urldefrag,
    urlencode,
    urljoin,
    urlparse,
    urlsplit,
    urlunparse,
    urlunsplit,
)


def attempt(label, fn):
    try:
        result = fn()
    except Exception as e:  # noqa: BLE001
        print(label, "!!", type(e).__name__, e)
    else:
        print(label, "->", repr(result))


# --- 1. module surface ------------------------------------------------------

print("identity:", sys.modules["urllib.parse"] is P, urllib.parse is P)
print("all:", P.__all__)
print("uses_relative:", P.uses_relative)
print("uses_netloc:", P.uses_netloc)
print("uses_params:", P.uses_params)
print("non_hierarchical:", P.non_hierarchical)
print("uses_query:", P.uses_query)
print("uses_fragment:", P.uses_fragment)
print("scheme_chars:", P.scheme_chars)
print("c0:", repr(P._WHATWG_C0_CONTROL_OR_SPACE), P._UNSAFE_URL_BYTES_TO_REMOVE)
print("always_safe:", sorted(P._ALWAYS_SAFE) == sorted(P._ALWAYS_SAFE_BYTES), P._ALWAYS_SAFE_BYTES)
print("implicit:", P._implicit_encoding, P._implicit_errors, P._hexdig)
print("ResultBase:", P.ResultBase is P._NetlocResultMixinStr)
LAZY = {"re", "ipaddress", "_asciire"}
ns = [n for n in vars(P) if not (n.startswith("__") and n.endswith("__"))]
print("namespace:", [n for n in ns if n not in LAZY])
print("module doc:", P.__doc__.splitlines()[0])
for fn in [urlparse, urlsplit, urlunparse, urlunsplit, urljoin, urldefrag, quote, quote_plus,
           quote_from_bytes, unquote, unquote_plus, unquote_to_bytes, parse_qs, parse_qsl,
           urlencode, unwrap, P.clear_cache]:
    print("doc:", fn.__name__, repr(fn.__doc__.splitlines()[0]))
print("lazy re:", P.re.__name__, P.ipaddress.__name__, P._asciire.pattern == "([\x00-\x7f]+)")

# --- 2. result classes ------------------------------------------------------

for cls in [P._ResultMixinStr, P._ResultMixinBytes, P._NetlocResultMixinBase,
            P._NetlocResultMixinStr, P._NetlocResultMixinBytes, DefragResult, SplitResult,
            ParseResult, DefragResultBytes, SplitResultBytes, ParseResultBytes]:
    print("class:", cls.__name__, cls.__module__, list(vars(cls)),
          [c.__name__ for c in cls.__mro__], repr(cls.__doc__)[:50])
for base in [P._DefragResultBase, P._SplitResultBase, P._ParseResultBase]:
    print("base:", base.__name__, base.__module__, base._fields, base.__doc__.strip().splitlines()[0])
    print("  fields:", [getattr(base, f).__doc__.strip().splitlines()[0] for f in base._fields])
print("counterparts:", SplitResult._encoded_counterpart is SplitResultBytes,
      ParseResultBytes._decoded_counterpart is ParseResult,
      DefragResult._encoded_counterpart is DefragResultBytes)
print("generic:", SplitResult[str], ParseResultBytes[bytes], type(vars(P._NetlocResultMixinBase)["__class_getitem__"]).__name__)

r = urlsplit("HTTP://User:Pw@Example.COM:8080/a/b?x=1#frag")
print("repr:", repr(r))
print("fields:", r.scheme, r.netloc, r.path, r.query, r.fragment)
print("props:", r.username, r.password, r.hostname, r.port)
print("info:", r._userinfo, r._hostinfo)
print("geturl:", r.geturl())
print("tuple:", isinstance(r, tuple), len(r), r[0], r[-1], r[1:3], tuple(r))
print("nt:", r._replace(fragment=""), r._asdict(), SplitResult._make(list(r)) == r)
print("eq/hash:", r == tuple(r), hash(r) == hash(tuple(r)), r < urlsplit("z:"))
print("pickle:", pickle.loads(pickle.dumps(r)) == r, type(pickle.loads(pickle.dumps(r))).__name__)
print("copy:", copy.copy(r) == r, copy.deepcopy(r) == r)
print("slots:", SplitResult.__slots__, hasattr(r, "__dict__"))
try:
    r.extra = 1
except AttributeError as e:
    print("setattr:", e)
e = r.encode()
print("encode:", repr(e), type(e).__name__, e.hostname, e.port, e.username)
print("decode:", repr(e.decode()), e.decode() == r)
print("encode latin-1:", urlsplit("http://\xe9/").encode("latin-1"))
attempt("encode ascii fails", lambda: urlsplit("http://\xe9/").encode())
attempt("decode fails", lambda: urlsplit(b"http://h/").encode())
attempt("encode arity", lambda: r.encode("ascii", "strict", "x"))
attempt("geturl arity", lambda: r.geturl(1))
print("defrag geturl:", DefragResult("u", "f").geturl(), DefragResult("u", "").geturl(),
      DefragResultBytes(b"u", b"f").geturl())
pr = urlparse(b"https://h:443/p;params?q#f")
print("bytes parse:", repr(pr), pr.hostname, pr.port, pr.geturl())
print("bytes decode:", repr(pr.decode()))


class Sub(SplitResult):
    __slots__ = ()

    @property
    def netloc(self):
        return "override:9"


s = Sub("http", "orig:1", "/p", "", "")
print("subclass:", s.hostname, s.port, s.geturl(), type(s.encode()).__name__)


class Hosted(SplitResult):
    @property
    def _hostinfo(self):
        return ("UPPER", "77")


print("subclass hostinfo:", Hosted("a", "b", "c", "d", "e").hostname, Hosted("a", "b", "c", "d", "e").port)

# --- 3. urlsplit / urlparse ---------------------------------------------------

URLS = [
    "", "http://www.python.org", "http://www.python.org#abc", "http://www.python.org?q=abc",
    "http://a/b/c/d;p?q#f", "file:///tmp/junk.txt", "svn+ssh://svn.zope.org/repos/main/",
    "git+ssh://git@github.com/user/project.git", "path/to/file", "//netloc/path",
    "/path;p?q#f", "mailto:1337@example.org", "sip:alice@atlanta.com;maddr=239.255.255.1",
    "tel:+1-816-555-1212", "news:comp.infosystems", "HtTpS://h/", "a1+-.:b", "a_b:c", "1http://x/",
    "http:", "http://", "http:///", "http://host:/", "http://h/p#f#g", "http://h/p?a?b#c?d",
    "//h:80", "///p", "itms-services://?action=download-manifest",
    " \t\r\nhttp://ex\tam\rpl\ne.com/a b ", "\x00\x1fhttp://x/", "s3://bucket/key",
    "http://\xe9xample.com/", "http://[::1]:8080/path", "http://[2001:DB8::1]/",
    "http://[fe80::822a:a8ff:fe49:470c%tESt]:1234/keys", "http://user:pw@[::ffff:192.0.2.1]:443/x",
    "http://[v1.fe]/", "http://[::]/", "http://[1:2:3:4:5:6:1.2.3.4]/", "http://[::1.2.3.4]/",
]
BAD_URLS = [
    "http://[::1/", "http://::1]/", "http://[vg.x]/", "http://[127.0.0.1]/",
    "http://[1:2:3:4:5:6:7:8:9]/", "http://[1::2::3]/", "http://[::1.2.3.04]/", "http://[:1]/",
    "http://[1:]/", "http://[12345::]/", "http://[g::]/", "http://[::1%]/", "http://[::1%a%b]/",
    "http://\u2100.com/", "http://a\uff03b/", "http://user@\u2100/", "http://h\u2047x/",
]
for url in URLS + BAD_URLS:
    attempt(f"split {url!r}", lambda: tuple(urlsplit(url)))
    attempt(f"split nofrag {url!r}", lambda: tuple(urlsplit(url, allow_fragments=False)))
    attempt(f"parse {url!r}", lambda: tuple(urlparse(url, "dflt")))
    attempt(f"roundtrip {url!r}", lambda: (urlunsplit(urlsplit(url)), urlunparse(urlparse(url))))
    attempt(f"defrag {url!r}", lambda: tuple(urldefrag(url)))
    if url.isascii():
        b = url.encode()
        attempt(f"bsplit {b!r}", lambda: tuple(urlsplit(b)))
        attempt(f"bparse {b!r}", lambda: (tuple(urlparse(b)), urlparse(b).geturl()))

for netloc in ["h", "h:80", "h:", "u@h", "u:@h", ":p@h", "a@b:c@h:90", "H:00080", "h:65535",
               "h:65536", "h:abc", "h:-1", "h:\u0663", "h:99999999999999999999", "[::1]:x",
               "[FE80::1%ZoNe]", "\xc9XAMPLE.\u0130", "[::1]", "u:p@[::1]:7"]:
    for cls in (SplitResult, SplitResultBytes):
        value = netloc if cls is SplitResult else netloc.encode("utf-8")

        def props(value=value, cls=cls):
            res = cls("", value, "", "", "")
            out = [res.username, res.password, res.hostname]
            try:
                out.append(res.port)
            except ValueError as e:
                out.append(f"ValueError: {e}")
            return out

        attempt(f"props {cls.__name__} {netloc!r}", props)
attempt("odd netloc int", lambda: SplitResult("", 5, "", "", "").hostname)
attempt("odd netloc bytes in str", lambda: SplitResult("", b"h", "", "", "").hostname)

# --- 4. urlunsplit / urlunparse -----------------------------------------------

for comps in [("http", "", "p", "", ""), ("http", "", "//p", "", ""), ("", "", "//p", "", ""),
              ("", "h", "p", "", ""), ("mailto", "", "a@b", "", ""), ("file", "", "", "", ""),
              ("", "", "", "q", "f"), ("s", "n", "", "", ""), (b"http", b"h", b"/p", b"q", b"f"),
              ("http", b"", "/p", None, 0), ("", "", None, "", ""), ("http", None, "", "", ""),
              "abcde", ("a", "b", "c", "d"), ("a", "b", "c", "d", "e", "f"), [], None, 5,
              ("http", b"h", "", "", "")]:
    attempt(f"urlunsplit {comps!r}", lambda: urlunsplit(comps))
for comps in [("http", "h", "/p", "a=1", "q", "f"), ("", "", "p", "x", "", ""),
              (b"http", b"h", b"/p", b"x", b"", b""), ("http", "h", None, "x", "", ""),
              ("a", "b", "c", "d", "e"), "abcdef"]:
    attempt(f"urlunparse {comps!r}", lambda: urlunparse(comps))

# --- 5. urljoin -----------------------------------------------------------------

BASE = "http://a/b/c/d;p?q"
for rel in ["g:h", "g", "./g", "g/", "/g", "//g", "?y", "g?y", "#s", "g#s", "g?y#s", ";x",
            "g;x", "g;x?y#s", "", ".", "./", "..", "../", "../g", "../..", "../../", "../../g",
            "../../../g", "../../../../g", "/./g", "/../g", "g.", ".g", "g..", "..g", "./../g",
            "./g/.", "g/./h", "g/../h", "g;x=1/./y", "g;x=1/../y", "g?y/./x", "g?y/../x",
            "g#s/./x", "g#s/../x", "http:g", "http:", "//a/b", "///x", "ftp://x/y", "..//x", "?", "#"]:
    attempt(f"join {rel!r}", lambda: (urljoin(BASE, rel), urljoin(BASE, rel, False),
                                      urljoin(BASE.encode(), rel.encode())))
for base, rel in [("http://a/b/c/d", "../../../../x"), ("http://a", "b"), ("mailto:a@b", "c"),
                  ("svn://a/b/", "../c"), ("file:///a/b", "c"), ("http://a/b/c/", "../../.."),
                  ("http://a/b/c?q", ""), ("", "x"), ("http://a/", None), ("http:///b/c", "d"),
                  ("custom://a/b", "c"), ("http://a/b;p", "c;q"), ("http://a/b", b"c"),
                  (b"http://a/b", "c"), (b"", b"x"), (None, "x")]:
    attempt(f"join2 {base!r} {rel!r}", lambda: urljoin(base, rel))

# --- 6. quoting -------------------------------------------------------------------

for text in ["", "abc", "a b", "a+b", "/a/b c", "~user", "El Ni\xf1o", "\u65e5\u672c",
             "a%20b", "\x00\x7f\x80", "\U0001f600", "!*'();:@&=+$,/?#[]", "a\udcffb"]:
    attempt(f"quote {text!r}", lambda: (quote(text), quote(text, safe=""), quote(text, b"/ ~"),
                                        quote(text, safe="\xe9a")))
    attempt(f"quote_plus {text!r}", lambda: (quote_plus(text), quote_plus(text, safe="/ ")))
    attempt(f"quote latin-1 {text!r}", lambda: quote(text, encoding="latin-1"))
    attempt(f"quote latin-1 replace {text!r}", lambda: quote(text, encoding="latin-1", errors="replace"))
    attempt(f"quote surrogatepass {text!r}", lambda: quote(text, errors="surrogatepass"))
for data in [b"", b"abc", b"a b", b"\x00\xff", b"a+b c", bytearray(b"x y")]:
    attempt(f"quote_from_bytes {data!r}", lambda: (quote_from_bytes(data), quote_from_bytes(data, " "),
                                                   quote_from_bytes(data, [32, 200]), quote(data),
                                                   quote_plus(data)))
    attempt(f"quote bytes encoding {data!r}", lambda: quote(data, encoding="utf-8"))
    attempt(f"quote bytes errors {data!r}", lambda: quote(data, errors="strict"))
attempt("quote_plus bytes safe", lambda: (quote_plus(b"a b", safe=b"/"), quote_plus("a b", safe=b"/")))
attempt("quote_from_bytes str", lambda: quote_from_bytes("abc"))
attempt("quote big", lambda: len(quote("a b" * 100000)))
attempt("quote odd safe", lambda: quote("a b", safe=None))
attempt("quote odd safe2", lambda: quote("a b", safe=["a"]))

for text in ["", "abc", "a%20b", "a+b", "%", "%%", "%4", "%41", "%4G", "%GG", "%e9", "%C3%A9",
             "%c3%a9", "%E2%82", "100%", "\xe9%41\xe9", "%41\xe9%42", "a%2Bb", "%f0%9f%98%80",
             "%ff%fe", "%ED%B3%BF", "abc%2", "%u0041"]:
    attempt(f"unquote {text!r}", lambda: (unquote(text), unquote(text, "latin-1"),
                                          unquote(text, errors="ignore"),
                                          unquote(text, errors="surrogateescape"),
                                          unquote(text, None, None), unquote_plus(text)))
    attempt(f"unquote strict {text!r}", lambda: unquote(text, errors="strict"))
    attempt(f"unquote_to_bytes {text!r}", lambda: (unquote_to_bytes(text), unquote_to_bytes(text.encode())))
    attempt(f"unquote bytes {text!r}", lambda: unquote(text.encode()))
attempt("unquote bogus encoding", lambda: unquote("%41", encoding="bogus"))
attempt("unquote bogus errors", lambda: unquote("%ff", errors="bogus"))
attempt("unquote no escapes", lambda: unquote("abc", encoding="bogus"))
attempt("unquote_to_bytes surrogate", lambda: unquote_to_bytes("\udcff"))
attempt("unquote_to_bytes bytearray", lambda: (unquote_to_bytes(bytearray(b"abc")),))
attempt("unquote_to_bytes bytearray pct", lambda: unquote_to_bytes(bytearray(b"a%41")))
attempt("_unquote_impl", lambda: (P._unquote_impl("a%41"), P._unquote_impl("abc"), P._unquote_impl(b"")))
attempt("_generate_unquoted_parts", lambda: list(P._generate_unquoted_parts("\xe9%41\xe9", "utf-8", "replace")))
attempt("_Quoter", lambda: (sorted(P._Quoter(b"/").safe)[:3], repr(P._Quoter(b"")), isinstance(P._Quoter(b""), dict)))
attempt("_Quoter missing", lambda: P._Quoter(b"/").__missing__(32))
attempt("_Quoter subscript", lambda: (P._Quoter(b"/")[47], P._Quoter(b"/")[200]))
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    print("Quoter:", P.Quoter is P._Quoter)
    print("Quoter warning:", [(w.category.__name__, str(w.message)) for w in caught])

# --- 7. query strings ---------------------------------------------------------------

for qs in ["", "a=1", "a=1&b=2", "a=1&a=2", "a", "a=", "=b", "&", "&&a=1&&", "a=1;b=2",
           "a=%20b+c", "a+b=c+d", "%E9=%E9", "a=1&b", "a==b", "k=%ZZ"]:
    for keep in (False, True):
        for strict in (False, True):
            attempt(f"parse_qsl {qs!r} {keep} {strict}", lambda: parse_qsl(qs, keep, strict))
            attempt(f"parse_qs {qs!r} {keep} {strict}", lambda: parse_qs(qs, keep, strict))
    attempt(f"bytes qs {qs!r}", lambda: (parse_qsl(qs.encode(), True), parse_qs(qs.encode())))
    attempt(f"separator {qs!r}", lambda: (parse_qsl(qs, separator=";"), parse_qsl(qs, separator=b";"),
                                          parse_qsl(qs.encode(), separator=";")))
    attempt(f"latin-1 {qs!r}", lambda: parse_qsl(qs, encoding="latin-1", errors="strict"))
for limit in [None, 0, 1, 2, 3, 10]:
    attempt(f"max_num_fields {limit}", lambda: (parse_qsl("a=1&b=2&c=3", max_num_fields=limit),))
    attempt(f"bytes max_num_fields {limit}", lambda: parse_qs(b"a=1&b=2", max_num_fields=limit))
for sep in ["", b"", "&&", "\xe9", b"\xff", None, 1, "ab"]:
    attempt(f"bad separator {sep!r}", lambda: (parse_qsl("a=1ab=2", separator=sep),
                                               parse_qsl(b"a=1ab=2", separator=sep)))
attempt("qs memoryview", lambda: parse_qsl(memoryview(b"a=1&b=2")))
attempt("qs bytearray", lambda: parse_qsl(bytearray(b"a=1+2&b=%41")))
attempt("qs int", lambda: parse_qsl(5))
attempt("qs None", lambda: parse_qsl(None))
attempt("parse_qs dupes", lambda: parse_qs("a=1&b=2&a=3&c=&a=4", keep_blank_values=True))
attempt("parse_qs keywords", lambda: parse_qs(qs="x=1", keep_blank_values=1, strict_parsing=0,
                                              encoding="ascii", errors="ignore", max_num_fields=5,
                                              separator="&"))
attempt("parse_qsl bad keyword", lambda: parse_qsl("x=1", bogus=1))
attempt("parse_qsl no args", lambda: parse_qsl())
attempt("parse_qsl too many", lambda: parse_qsl("a", 1, 2, 3, 4, 5, 6, 7))

for query in [{"a": 1, "b": "x y"}, [("a", 1), ("b", 2)], (("a", "\xe9"),), {"k": [1, 2]},
              {"k": (1, "x y")}, {"k": "str"}, {"k": b"by tes"}, {b"bk": b"bv"}, {"k": None},
              {"k": [b"a b", "c d"]}, {"k": {1: 2}}, {"k": 3.5}, [], {}, [("a", "b", "c")],
              ["ab"], "ab", [1], 5, [("a",)], {"a b": "c&d=e"}, {"k": range(3)}, {"k": "~/x"}]:
    for doseq in (False, True):
        attempt(f"urlencode {query!r} {doseq}", lambda: (urlencode(query, doseq),
                                                         urlencode(query, doseq, quote_via=quote),
                                                         urlencode(query, doseq, safe="/~ "),
                                                         urlencode(query, doseq, encoding="latin-1")))
        attempt(f"urlencode custom {query!r} {doseq}",
                lambda: urlencode(query, doseq, quote_via=lambda s, safe="", e=None, r=None: f"<{s!r}|{safe}|{e}|{r}>"))
try:
    urlencode(5)
except TypeError as exc:
    print("urlencode cause:", type(exc.__cause__).__name__, exc.__cause__, exc.__suppress_context__)
try:
    urlencode(["ab"])
except TypeError as exc:
    print("urlencode cause 2:", type(exc.__cause__).__name__, exc.__cause__.args)

# --- 8. unwrap and the legacy helpers ---------------------------------------------

for url in ["<URL:http://a/b>", " <URL: http://a/b > ", "<http://a>", "URL:x", "plain", "<>",
            "<", ">", "", " URL:  y ", "<URL:>", "\u3000<x>\u3000", "\x1c<y>\x1d", 5, None]:
    attempt(f"unwrap {url!r}", lambda: unwrap(url))
for name in ["_splittype", "_splithost", "_splituser", "_splitpasswd", "_splitport",
             "_splitnport", "_splitquery", "_splittag", "_splitattr", "_splitvalue", "_to_bytes"]:
    fn = getattr(P, name)
    results = []
    for arg in ["http://a/b", "HTTP:x", "//h:80/p", "//h?q", "//h#f", "///x", "u:p@h:1", "u@h",
                "h", "h:", "h:80", "h:x", "h:1:2", ":80", "/p?q", "/p#t", "/p;a=1;b", "a=b=c",
                "\xe9:x", "", "a:", ":a", "//", "h:\u0663", "h:080", "h:99999999999999999999"]:
        try:
            results.append(fn(arg))
        except Exception as exc:  # noqa: BLE001
            results.append(f"{type(exc).__name__}: {exc}")
    print("legacy:", name, results)
    attempt(f"legacy bytes {name}", lambda: fn(b"http://a"))
    attempt(f"legacy None {name}", lambda: fn(None))
attempt("_splitnport defport", lambda: (P._splitnport("h", 55), P._splitnport(host="h:", defport=None)))
try:
    P._to_bytes("\xe9")
except UnicodeError as exc:
    print("to_bytes:", type(exc).__name__, exc, type(exc.__context__).__name__)
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    for name in ["splittype", "splithost", "splituser", "splitpasswd", "splitport",
                 "splitnport", "splitquery", "splittag", "splitattr", "splitvalue", "to_bytes"]:
        attempt(name, lambda: getattr(P, name)("http://u:p@h:80/a;x?q#t"))
    for w in caught:
        print("warning:", w.category.__name__, w.message, w.filename == __file__)

# --- 9. caches ------------------------------------------------------------------------

P.clear_cache()
print("cache empty:", urlsplit.cache_info(), P._byte_quoter_factory.cache_info())
urlsplit("http://a/b")
urlsplit("http://a/b")
urlparse("http://a/b")
urlsplit("http://a/b", "", 1)
print("cache hits:", urlsplit.cache_info())
print("cache identity:", urlsplit("http://x/") is urlsplit("http://x/"))
quote("a b")
quote("c d")
quote("e f", safe="")
print("quoter cache:", P._byte_quoter_factory.cache_info())
P.clear_cache()
print("cache cleared:", urlsplit.cache_info(), P._byte_quoter_factory.cache_info())
print("cache params:", urlsplit.cache_parameters(), P._byte_quoter_factory.cache_parameters())
print("wrapper:", urlsplit.__name__, urlsplit.__qualname__, urlsplit.__module__,
      urlsplit.__wrapped__.__name__, urlsplit.__doc__.splitlines()[0])
attempt("unhashable", lambda: urlsplit(bytearray(b"x")))
attempt("unhashable scheme", lambda: urlsplit("x", []))

# --- 10. late binding through module globals --------------------------------------

P.uses_netloc.append("myproto")
P.uses_relative.append("myproto")
print("patched join:", urljoin("myproto://h/a/b", "../c"), urlunsplit(("myproto", "", "/x", "", "")))
P.uses_netloc.remove("myproto")
P.uses_relative.remove("myproto")
print("unpatched join:", urljoin("myproto://h/a/b", "../c"), urlunsplit(("myproto", "", "/x", "", "")))
P.uses_params.append("myproto")
print("patched params:", tuple(urlparse("myproto:a;b")))
P.uses_params.remove("myproto")
original = P.urlsplit
P.urlsplit = lambda url, scheme="", af=True: original("http://patched/" + url, scheme, af)
print("patched urlsplit:", tuple(urlparse("x")))
P.urlsplit = original
original = P.quote_from_bytes
P.quote_from_bytes = lambda bs, safe="/": "<%r>" % (bs,)
print("patched quote_from_bytes:", quote("a b"), quote_plus("a b"))
P.quote_from_bytes = original
original = P.scheme_chars
P.scheme_chars = "abc"
print("patched scheme_chars:", tuple(urlsplit("abc:x")), tuple(urlsplit("http:x")))
P.scheme_chars = original
original = P.unquote
P.unquote = lambda s, encoding="utf-8", errors="replace": s.upper()
print("patched unquote:", unquote_plus("a+b"), parse_qsl("k=v+w"))
P.unquote = original
original = P.SplitResult
P.SplitResult = lambda *a: ("custom",) + a
print("patched SplitResult:", urlsplit("http://fresh-key/"))
P.SplitResult = original
P.clear_cache()

# --- 11. argument binding and odd types ----------------------------------------------

attempt("urlsplit no args", lambda: urlsplit())
attempt("urlparse keywords", lambda: urlparse(url="http://a", scheme="s", allow_fragments=0))
attempt("urlparse bad keyword", lambda: urlparse("x", bogus=1))
attempt("urljoin missing", lambda: urljoin("a"))
attempt("quote missing", lambda: quote())
attempt("quote too many", lambda: quote("a", "/", None, None, 1))
attempt("unquote duplicate", lambda: unquote("a", string="b"))
attempt("mix 1", lambda: urlparse("http://a", b"x"))
attempt("mix 2", lambda: urljoin("http://a", b"b"))
attempt("bad ascii", lambda: urlsplit(b"http://\xff/"))
attempt("_coerce_args", lambda: (P._coerce_args("a", "b")[:2], P._coerce_args(b"a", b"")[:2]))
attempt("_coerce_args empty", lambda: P._coerce_args())
attempt("_coerce_args keyword", lambda: P._coerce_args(x=1))
attempt("_noop/_encode_result/_decode_args", lambda: (P._noop(5), P._encode_result("abc"),
                                                     P._decode_args((b"a", b"", None))))
attempt("_splitparams", lambda: (P._splitparams("a/b;c"), P._splitparams("a;b/c"),
                                 P._splitparams("abc"), P._splitparams("/x;y;z")))
attempt("_splitnetloc", lambda: (P._splitnetloc("//a/b"), P._splitnetloc("//a?b", 2),
                                 P._splitnetloc("abc", 1), P._splitnetloc("\xe9\xe9/x", 1),
                                 P._splitnetloc("ab", -1)))
attempt("_checknetloc", lambda: P._checknetloc("a\u2100b"))
attempt("_checknetloc ok", lambda: P._checknetloc("\xe9a"))
for host in ["::1", "v1.x", "1.2.3.4", "zz", "v1.", "V1.x", "::1%eth0", "v.x"]:
    attempt(f"_check_bracketed_host {host!r}", lambda: P._check_bracketed_host(host))
attempt("missing attribute", lambda: P.no_such_thing)
attempt("__getattr__ direct", lambda: P.__getattr__(5))

ODD = [None, 0, 1, 1.5, [], ["a"], ("a",), b"", b"a%41", bytearray(b"a%41"), bytearray(b""), "",
       "a%41", {"a": 1}]
for value in ODD:
    tag = f"{type(value).__name__}:{value!r}"
    for name in ["unquote", "unquote_plus", "unquote_to_bytes", "quote", "quote_plus",
                 "quote_from_bytes", "urlsplit", "urlparse", "urldefrag", "parse_qsl", "parse_qs",
                 "urlencode", "unwrap", "urlunsplit", "urlunparse"]:
        attempt(f"{name} {tag}", lambda: getattr(P, name)(value))
    attempt(f"urljoin {tag}", lambda: (urljoin(value, "x"), urljoin("http://a/b", value)))
    attempt(f"quote safe {tag}", lambda: quote("a b/c", safe=value))
    attempt(f"quote_plus safe {tag}", lambda: quote_plus("a b/c", safe=value))
    attempt(f"urlsplit scheme {tag}", lambda: urlsplit("//x/y", scheme=value))
    attempt(f"urlsplit allow_fragments {tag}", lambda: urlsplit("http://x/y#f", allow_fragments=value))
    attempt(f"parse_qsl max_num_fields {tag}", lambda: parse_qsl("a=1&b=2", max_num_fields=value))
    attempt(f"quote encoding {tag}", lambda: quote("a\xe9", encoding=value))
    attempt(f"unquote encoding {tag}", lambda: unquote("a%41", encoding=value))
