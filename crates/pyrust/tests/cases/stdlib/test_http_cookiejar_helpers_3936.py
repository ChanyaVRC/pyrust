"""CPython 3.12.3 differential parity tests for http.cookiejar helpers, constants, and CookieJar regexes (#3936)."""

import http.cookiejar as cj
import logging
import os
import re
import tempfile
import types
import urllib.request as ureq


# ===========================================================================
# 0. Issue #3936 reproducer
# ===========================================================================
print("=== 0. reproducer ===")
assert cj.split_header_words(['foo="bar"; baz=1']) == [[("foo", "bar"), ("baz", "1")]]
assert cj.join_header_words([[("foo", "bar"), ("baz", "1")]]) == "foo=bar; baz=1"
assert cj.escape_path("/a b/c") == "/a%20b/c"
assert cj.strip_quotes('"abc"') == "abc"
print("reproducer: ok")


# ===========================================================================
# 1. Module constants, compiled regexes, and CookieJar class regex attributes
# ===========================================================================
print("=== 1. constants & regexes ===")
print("__all__:", cj.__all__)
print("DEFAULT_HTTP_PORT:", repr(cj.DEFAULT_HTTP_PORT))
print("MISSING_FILENAME_TEXT:", repr(cj.MISSING_FILENAME_TEXT))
print("NETSCAPE_HEADER_TEXT:", repr(cj.NETSCAPE_HEADER_TEXT))
print("HTTPONLY_ATTR:", repr(cj.HTTPONLY_ATTR))
print("HTTPONLY_PREFIX:", repr(cj.HTTPONLY_PREFIX))
print("EPOCH_YEAR:", cj.EPOCH_YEAR)
print("DAYS:", cj.DAYS)
print("MONTHS:", cj.MONTHS)
print("MONTHS_LOWER:", cj.MONTHS_LOWER)
print("UTC_ZONES:", sorted(cj.UTC_ZONES.items()))
print("HTTP_PATH_SAFE:", repr(cj.HTTP_PATH_SAFE))
print("debug/logger:", cj.debug, cj.logger)
print("Absent is class:", isinstance(cj.Absent, type))
print("timegm callable:", callable(cj.timegm))

for name in (
    "NETSCAPE_MAGIC_RGX",
    "TIMEZONE_RE",
    "STRICT_DATE_RE",
    "WEEKDAY_RE",
    "LOOSE_HTTP_DATE_RE",
    "ISO_DATE_RE",
    "HEADER_TOKEN_RE",
    "HEADER_QUOTED_VALUE_RE",
    "HEADER_VALUE_RE",
    "HEADER_ESCAPE_RE",
    "HEADER_JOIN_ESCAPE_RE",
    "IPV4_RE",
    "cut_port_re",
    "ESCAPED_CHAR_RE",
):
    pat = getattr(cj, name)
    assert isinstance(pat, re.Pattern), f"{name} not Pattern"
    print(f"mod.{name}:", repr(pat.pattern), pat.flags)

for name in (
    "non_word_re",
    "quote_re",
    "strict_domain_re",
    "domain_re",
    "dots_re",
    "magic_re",
):
    pat = getattr(cj.CookieJar, name)
    assert isinstance(pat, re.Pattern), f"CookieJar.{name} not Pattern"
    print(f"CookieJar.{name}:", repr(pat.pattern), pat.flags)

assert cj.FileCookieJar.magic_re is cj.CookieJar.magic_re
assert cj.LWPCookieJar.magic_re is cj.CookieJar.magic_re
assert cj.MozillaCookieJar.magic_re is cj.CookieJar.magic_re
assert not hasattr(cj.MozillaCookieJar, "header")

# Verify module-level imported names exist
for mod_name in ("os", "copy", "datetime", "re", "time", "urllib", "_threading", "http"):
    assert isinstance(getattr(cj, mod_name), types.ModuleType), mod_name
print("constants_and_regexes: ok")


# ===========================================================================
# 2. Header parsing & joining helpers
# ===========================================================================
print("=== 2. header helpers ===")
m = re.search(r"\d+", "abc123def")
print("unmatched ascii:", repr(cj.unmatched(m)))
m_uni = re.search(r"\d+", "héllo42wörld")
print("unmatched unicode:", repr(cj.unmatched(m_uni)))

for hdrs in (
    ['foo="bar"; port="80,81"; discard, bar=baz'],
    ['text/html; charset="iso-8859-1"'],
    [r'Basic realm="\"foo\bar\""'],
    ['a=b; c="d"; e=f'],
    ["foo", "bar=1"],
    [";;;===   "],
    ['a = "hello world" ; b = 123 , c = , d'],
    ["a=b, , c=d"],
    ['foo="unterminated'],
    [],
):
    print("split:", repr(hdrs), "->", repr(cj.split_header_words(hdrs)))

try:
    cj.split_header_words("not-a-list")
    assert False, "expected AssertionError"
except AssertionError:
    print("split_str_raises: AssertionError")

for lists in (
    [[("foo", "bar"), ("baz", "1")]],
    [[("text/plain", None), ("charset", "iso-8859-1")]],
    [[("text/plain", None)], [("charset", "iso-8859-1")]],
    [[("a", ""), ("b", "x y"), ("c", 'a"b\\c'), ("d", "café")]],
    [[("k", "abc\n")]],
    [[]],
    [[], [("a", "1")], []],
):
    print("join:", repr(lists), "->", repr(cj.join_header_words(lists)))

for s in ('"abc"', '"', '""', '"a', 'a"', '""a""', "abc", ""):
    print("strip_quotes:", repr(s), "->", repr(cj.strip_quotes(s)))

for ns in (
    ["foo=bar; Path=/; Domain=.example.com; Secure; Expires=Wed, 09 Feb 1994 22:23:32 GMT"],
    ['foo=bar; Version="1"; Max-Age=3600; HttpOnly'],
    ["foo=bar; expires=invalid"],
    ["=bar; Path=/"],
    ["foo=; ; bar=baz"],
    ["foo"],
    ["foo=bar; VERSION=1; PATH=/x; CustomAttr=Val"],
    ["   ; foo=bar"],
    ["foo=bar; version"],
):
    print("parse_ns:", repr(ns), "->", repr(cj.parse_ns_headers(ns)))


# ===========================================================================
# 3. escape_path & uppercase_escaped_char
# ===========================================================================
print("=== 3. escape_path ===")
m_esc = cj.ESCAPED_CHAR_RE.search("/a%2fb")
print("uppercase_escaped_char:", repr(cj.uppercase_escaped_char(m_esc)))
for p in (
    "/a b/c",
    "/%2f/%2F/%7e",
    "/foo?bar=1#baz",
    "/café/path",
    "/a%20b/c%3d1",
    "/!;:@&=+$,~*()",
    "",
):
    print("escape_path:", repr(p), "->", repr(cj.escape_path(p)))


# ===========================================================================
# 4. Date/time helpers
# ===========================================================================
print("=== 4. date/time helpers ===")
for tz in (
    "GMT",
    "UTC",
    "UT",
    "Z",
    "gmt",
    "EST",
    "",
    "+0000",
    "-0000",
    "+0530",
    "-0800",
    "+5",
    "-5",
    "0530",
    "05:30",
    "+05:30",
    "-12:45",
    "12345",
    "+1:2",
):
    print("tz:", repr(tz), "->", repr(cj.offset_from_tz_string(tz)))

print("_timegm epoch:", repr(cj._timegm((1970, 1, 1, 0, 0, 0))))
print("_timegm pre-epoch:", repr(cj._timegm((1969, 12, 31, 23, 59, 59))))
print("_timegm float sec:", repr(cj._timegm((1994, 2, 9, 22, 23, 32.0))))
print("_str2time name:", repr(cj._str2time("09", "Feb", "1994", "22", "23", "32", "GMT")))
print("_str2time num:", repr(cj._str2time("09", "02", "1994", None, None, None, None)))
print("_str2time bad mon:", repr(cj._str2time("09", "13", "1994", None, None, None, None)))
print("_str2time maxyear:", repr(cj._str2time("01", "Jan", "10000", "0", "0", "0", "GMT")))

for s in (
    "Wed, 09 Feb 1994 22:23:32 GMT",
    "Tuesday, 08-Feb-94 14:15:29 GMT",
    "Tuesday, 08-Feb-1994 14:15:29 GMT",
    "09 Feb 1994 22:23:32 GMT",
    "08-Feb-94 14:15:29 GMT",
    "08-Feb-1994 14:15:29 GMT",
    "08/Feb/1994 14:15:29 GMT",
    "09 Feb 1994",
    "09 Feb 1994 22:23 GMT",
    "09 Feb 1994 22:23:32 +0200",
    "09 Feb 1994 22:23:32 -0500 (EST)",
    "09 Feb 1994 22:23:32 EST",
    "09 Feb 1994 22:23:32",
    "09 02 1994 22:23:32 GMT",
    "2020-01-01 00:00:00 GMT",
    "Sun, 01 Jan 1970 00:00:00 GMT",
    "Wed, 31 Dec 1969 23:59:59 GMT",
    "01 Jan 2000 24:00:00 GMT",
    "01 Jan 2000 00:00:61 GMT",
    "01 Jan 2000 00:00:62 GMT",
    "01 Jan 10000 00:00:00 GMT",
    "   09 Feb 1994 22:23:32 GMT   ",
    "08-Feb-20 14:15:29 GMT",
    "08-Feb-99 14:15:29 GMT",
    "08-Feb-00 14:15:29 GMT",
    "Sun, 06 Nov 1994 08:49:37 GMT",
    "Sun Nov  6 08:49:37 1994",
    "bad date",
    "",
):
    r = cj.http2time(s)
    print("http2time:", repr(s), "->", type(r).__name__, repr(r))

for s in (
    "1994-02-03 14:15:29 -0100",
    "1994-02-03 14:15:29",
    "1994-02-03",
    "1994-02-03T14:15:29",
    "1994-02-03t14:15:29z",
    "19940203T141529Z",
    "19940203",
    "1994/02/03 14:15:29+02:30",
    "1994-02-03 14:15Z",
    "1969-12-31 23:59:59Z",
    "  1994-02-03T14:15:29Z  ",
    "not a date",
    "",
):
    r = cj.iso2time(s)
    print("iso2time:", repr(s), "->", type(r).__name__, repr(r))

try:
    cj.iso2time("1994-02-03 14:15:29.5Z")
    assert False, "expected ValueError"
except ValueError:
    print("iso2time_frac_sec: ValueError")

for ts in (0, 760832612, 760832612.9, -1, -0.5, True):
    print("time2isoz:", repr(ts), "->", repr(cj.time2isoz(ts)))
    print("time2netscape:", repr(ts), "->", repr(cj.time2netscape(ts)))

# No-arg calls produce valid formatted strings
assert re.match(r"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}Z$", cj.time2isoz())
assert re.match(r"^[A-Z][a-z]{2}, \d{2}-[A-Z][a-z]{2}-\d{4} \d{2}:\d{2}:\d{2} GMT$", cj.time2netscape())
for fn in (cj.time2isoz, cj.time2netscape):
    try:
        fn("bad")
        assert False, "expected TypeError"
    except TypeError:
        pass
print("time_format_errors: ok")


# ===========================================================================
# 5. Domain, HDN, reach, and request helpers
# ===========================================================================
print("=== 5. domain & request helpers ===")
for s in (
    "example.com",
    "127.0.0.1",
    ".example.com",
    "example.com.",
    "",
    "localhost",
    "foo_bar.com",
    "a.123",
    "[::1]",
    "www.acme.com",
    "acme.com",
    "acme.local",
):
    print(
        "hdn:",
        repr(s),
        cj.is_HDN(s),
        cj.liberal_is_HDN(s),
        repr(cj.reach(s)),
    )

for a, b in (
    ("www.example.com", ".example.com"),
    ("www.example.com", "example.com"),
    (".example.com", ".example.com"),
    ("a.b.com.org", ".b.com"),
    ("a.b.com", ".b.com"),
    ("127.0.0.1", "127.0.0.1"),
    ("127.0.0.1", ".0.0.1"),
    ("foo.local", ".local"),
    ("EXAMPLE.COM", "example.com"),
    ("sub.EXAMPLE.com", ".example.COM"),
):
    print(
        "match:",
        repr(a),
        repr(b),
        cj.domain_match(a, b),
        cj.user_domain_match(a, b),
    )

for url, origin in (
    ("http://Example.COM:8080/a b/c?x=1", "example.com"),
    ("https://Example.COM/path", "other.org"),
    ("http://localhost/foo", "localhost"),
    ("http://sub.example.com/p", "www.example.com"),
    ("http://[::1]:8080/p", "::1"),
    ("http://example.com", "example.com"),
):
    req = ureq.Request(url)
    req.origin_req_host = origin
    print(
        "req:",
        repr(url),
        repr(cj.request_host(req)),
        repr(cj.eff_request_host(req)),
        repr(cj.request_path(req)),
        repr(cj.request_port(req)),
        cj.is_third_party(req),
    )

# Custom request with empty URL netloc falling back to Host header
class _HostHeaderReq:
    host = "fallback.example:9090"
    origin_req_host = "fallback.example"
    def get_full_url(self):
        return "/only/path"
    def get_header(self, name, default=None):
        if name == "Host":
            return "Fallback.Example:9090"
        return default

hreq = _HostHeaderReq()
print(
    "host_fallback:",
    repr(cj.request_host(hreq)),
    repr(cj.eff_request_host(hreq)),
    repr(cj.request_path(hreq)),
    repr(cj.request_port(hreq)),
    cj.is_third_party(hreq),
)


# ===========================================================================
# 6. deepvalues
# ===========================================================================
print("=== 6. deepvalues ===")
nested = {"a": {"b": 1, "c": {"d": 2}}, "e": 3, "empty": {"x": {}}}
it = cj.deepvalues(nested)
assert iter(it) is it
print("deepvalues first:", next(it))
print("deepvalues rest:", list(it))
print("deepvalues exhausted:", list(it))
print("deepvalues empty:", list(cj.deepvalues({})))

# Custom mapping object (has .items and .values)
class _CustomMap:
    def __init__(self, d):
        self._d = d
    def items(self):
        return self._d.items()
    def values(self):
        return self._d.values()

print("deepvalues custom:", list(cj.deepvalues(_CustomMap({"k": _CustomMap({"m": 42})}))))


# ===========================================================================
# 7. lwp_cookie_str, CookieJar internal helpers, DefaultCookiePolicy & FileCookieJar
# ===========================================================================
print("=== 7. lwp_cookie_str & CookieJar ===")
c1 = cj.Cookie(
    0,
    "sid",
    "a b",
    None,
    False,
    ".EXAMPLE.com",
    True,
    True,
    "/app",
    True,
    True,
    2000000000,
    False,
    "hi",
    "https://ex.com",
    {"HttpOnly": None, "SameSite": "Lax"},
)
assert c1.domain == ".example.com"
print("lwp c1:", repr(cj.lwp_cookie_str(c1)))

c2 = cj.Cookie(
    1,
    "tok",
    None,
    "80,443",
    True,
    "example.com",
    False,
    False,
    "/",
    False,
    False,
    None,
    True,
    None,
    None,
    {},
)
print("lwp c2:", repr(cj.lwp_cookie_str(c2)))

c3 = cj.Cookie(
    0, "z", "1", None, False, "example.com", False, False, "/", False, False, 0, False, None, None, {}
)
print("lwp c3 (expires=0):", repr(cj.lwp_cookie_str(c3)))

# CookieJar internal methods & RFC 2965 formatting
jar = cj.CookieJar(policy=cj.DefaultCookiePolicy(rfc2965=True))
c_v1 = cj.Cookie(
    1,
    "v1c",
    'a"b',
    "80",
    True,
    ".example.com",
    True,
    True,
    "/app",
    True,
    False,
    None,
    True,
    None,
    None,
    {},
)
jar.set_cookie(c_v1)
req_v1 = ureq.Request("http://www.example.com/app/x")
jar.add_cookie_header(req_v1)
print("v1 Cookie header:", repr(req_v1.get_header("Cookie")))
print("cookies_for_request:", [c.name for c in jar._cookies_for_request(req_v1)])
print("cookie_attrs v1:", jar._cookie_attrs([c_v1]))
print("jar str:", str(jar))
print("jar repr:", repr(jar))

# DefaultCookiePolicy strict_domain & path_return_ok edge cases
pol = cj.DefaultCookiePolicy(strict_domain=True)
assert pol.path_return_ok("/app", ureq.Request("http://example.com/app")) is True
assert pol.path_return_ok("/app", ureq.Request("http://example.com/app/sub")) is True
assert pol.path_return_ok("/app", ureq.Request("http://example.com/app2")) is False
assert pol.path_return_ok("/app/", ureq.Request("http://example.com/app/sub")) is True

c_couk = cj.Cookie(
    0, "x", "1", None, False, ".co.uk", True, True, "/", True, False, None, True, None, None, {}
)
assert pol.set_ok_domain(c_couk, ureq.Request("http://www.co.uk/")) is False

# FileCookieJar missing filename error matches MISSING_FILENAME_TEXT
try:
    cj.FileCookieJar().load()
    assert False, "expected ValueError"
except ValueError as exc:
    assert str(exc) == cj.MISSING_FILENAME_TEXT, repr(str(exc))

# MozillaCookieJar #HttpOnly_ round-trip
with tempfile.TemporaryDirectory() as tmpdir:
    p = os.path.join(tmpdir, "moz_ho.txt")
    m1 = cj.MozillaCookieJar(p)
    c_ho = cj.Cookie(
        0,
        "ho",
        "secret",
        None,
        False,
        ".example.com",
        True,
        True,
        "/",
        False,
        True,
        2000000000,
        False,
        None,
        None,
        {cj.HTTPONLY_ATTR: ""},
    )
    m1.set_cookie(c_ho)
    m1.save(ignore_discard=True, ignore_expires=True)
    with open(p, "r") as fh:
        raw = fh.read()
    assert "#HttpOnly_.example.com\tTRUE\t/\tTRUE\t2000000000\tho\tsecret\n" in raw, repr(raw)

    m2 = cj.MozillaCookieJar(p)
    m2.load(ignore_discard=True, ignore_expires=True)
    loaded = list(m2)
    assert len(loaded) == 1
    assert loaded[0].name == "ho"
    assert loaded[0].has_nonstandard_attr(cj.HTTPONLY_ATTR) is True

# _debug no-op when debug is False
assert cj._debug("ignored %s", 1) is None

print("all_3936_checks_ok")
