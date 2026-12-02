# Native `re` (issue #3664): parity with CPython 3.12.3's `Lib/re/` + `_sre`.
import copy
import pickle
import re
import types
import warnings


def show(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as exc:  # noqa: BLE001 - the exception itself is the result
        print(label, "!!", type(exc).__name__, exc)


def desc(m):
    if m is None:
        return None
    return (m.group(), m.span(), m.groups(), m.lastindex, m.lastgroup)


# --------------------------------------------------------------------------- #
# RegexFlag
# --------------------------------------------------------------------------- #
print("== RegexFlag")
for name in ("NOFLAG", "ASCII", "A", "IGNORECASE", "I", "LOCALE", "L", "UNICODE", "U",
             "MULTILINE", "M", "DOTALL", "S", "VERBOSE", "X", "DEBUG"):
    member = getattr(re, name)
    print(name, int(member), repr(member), str(member), type(member).__name__,
          member is getattr(re.RegexFlag, name))
print(re.A is re.ASCII, re.I is re.IGNORECASE, re.X is re.VERBOSE, re.U is re.UNICODE)
print(repr(re.I | re.M), str(re.I | re.M | re.S), int(re.I | re.M), type(re.I | re.M).__name__)
print(repr(re.I & re.M), repr(re.RegexFlag(0)), repr(re.I | 0x1000), repr(re.RegexFlag(0x1000)))
print(re.I == 2, re.I | 8, isinstance(re.I, int), re.I in (re.I | re.M), bool(re.NOFLAG))
print(issubclass(re.RegexFlag, int), re.RegexFlag.__name__, re.RegexFlag.__module__)
print([m.name for m in re.RegexFlag])
print(sorted(re.RegexFlag.__members__))
print(re.compile("a", re.I | re.M).flags, type(re.compile("a", re.I).flags).__name__)
print(re.compile("a").flags, re.compile("a", re.A).flags, re.compile(b"a").flags,
      re.compile(b"a", re.L).flags, re.compile("(?i)a").flags, re.compile("(?a)a").flags)
show("ASCII|UNICODE", lambda: re.compile("a", re.A | re.U))
show("LOCALE str", lambda: re.compile("a", re.L))
show("UNICODE bytes", lambda: re.compile(b"a", re.U))
show("ASCII|LOCALE bytes", lambda: re.compile(b"a", re.A | re.L))
show("inline L str", lambda: re.compile("(?L)a"))
show("inline u bytes", lambda: re.compile(b"(?u)a"))
show("inline au", lambda: re.compile("(?au)a"))
show("flags + compiled", lambda: re.compile(re.compile("a"), re.I))
show("compiled", lambda: re.compile(re.compile("a")) is re.compile("a"))
show("bad pattern type", lambda: re.compile(5))
show("bad flags type", lambda: re.compile("a", "i"))

# --------------------------------------------------------------------------- #
# re.error
# --------------------------------------------------------------------------- #
print("== error")
print(re.error.__name__, re.error.__module__, re.error.__mro__[1].__name__,
      issubclass(re.error, Exception))


def err(pattern, flags=0):
    try:
        re.compile(pattern, flags)
    except re.error as exc:
        print(repr(pattern), "!!", repr(exc.msg), exc.pos, exc.lineno, exc.colno,
              exc.pattern == pattern, "|", exc)
    except Exception as exc:  # noqa: BLE001
        print(repr(pattern), "!!", type(exc).__name__, exc)
    else:
        print(repr(pattern), "compiled")


for bad in [
    "(", ")", "(a", "a)", "[a", "[z-a]", "[a-\\w]", "[\\w-a]", "*", "+a", "a**", "a{2}{3}", "a{3,2}",
    "x{99999999999}", "(?", "(?P", "(?P<", "(?P<n", "(?P<n>a", "(?P<1a>x)", "(?P<a>x)(?P<a>y)",
    "(?P=", "(?P=a)", "(?P<a>(?P=a))", "(?Px)", "(?z)", "(?#", "(?#)", "(?<a)", "(?<",
    "\\", "a\\", "\\1", "(a)\\2", "(a\\1)", "\\8", "\\x", "\\xz", "\\x1", "\\u12", "\\U0011ffff",
    "\\N", "\\N{", "\\N{NO SUCH NAME}", "\\q", "\\_", "\\777", "[\\777]", "[\\8]", "[\\q]", "[\\b-a]",
    "(?i", "(?i)a(?m)", "a(?i)", "(?i-", "(?i-)", "(?-", "(?-i", "(?-i)", "(?i-i:a)", "(?-a:x)",
    "(?z:a)", "(?i z)", "(?-z:a)", "(?i-s+:a)", "(?au:a)", "(?t:a)", "(?-t:a)",
    "(?<=a+)b", "(?<!a|bc)d", "(?<=(a)\\1)", "(a)(?<=\\1)", "(?<=(?P<x>a))(?(x)b)", "(?<=a*)",
    "(?(1)a|b)", "(?(0)a)", "(?(a)b)", "(a)(?(1)b|c|d)", "(a)(?(1)b", "(?()a)", "(?(1", "(a)(?(2)b)",
    "a\nb(", "ab\ncd\n(ef", "(?x)\n  a  # c\n  (",
    "[[a]", "a{,}b", "a{", "a{1", "a{1,", "a{x}", "{2}", "()*", "^*", "$+", "\\b?", "(?:)+",
]:
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        err(bad)
for bad in [b"(", b"[z-a]", b"(?P<\xe9>a)", b"\\u1234", b"\\N{DIGIT ONE}", b"(?P<n>a)(?P=\xff)"]:
    err(bad)
e = re.error("boom")
print(e.msg, e.pattern, e.pos, e.lineno, e.colno, e.args)
e = re.error("boom", "ab\ncd", 4)
print(e.msg, e.pattern == "ab\ncd", e.pos, e.lineno, e.colno, e.args)
e = re.error("boom", b"ab", 1)
print(e.msg, e.pattern, e.pos, e.lineno, e.colno, str(e))
e = re.error(msg="m", pattern="p", pos=0)
print(str(e), e.lineno, e.colno)
show("error()", lambda: re.error())
print(repr(pickle.loads(pickle.dumps(re.error("x", "ab", 1))).args))

# --------------------------------------------------------------------------- #
# compile / search / match / fullmatch
# --------------------------------------------------------------------------- #
print("== matching")
p = re.compile(r"(\w+)@(\w+)\.com")
print(type(p).__name__, type(p).__module__, type(p) is re.Pattern, p.pattern, p.groups)
m = p.search("mail bob@example.com now")
print(type(m).__name__, type(m) is re.Match, desc(m), m.start(), m.end(), m.start(2), m.end(2),
      m.span(1), m.pos, m.endpos, m.string, m.re is p, m.regs)
print(bool(m), p.match("mail bob@example.com"), p.fullmatch("bob@example.com").group(1, 2))
print(desc(re.match("a|ab", "ab")), desc(re.fullmatch("a|ab", "ab")), desc(re.search("b|ab", "ab")))
print(desc(re.fullmatch("a*?", "aaa")), desc(re.fullmatch("(a|ab)(c|bcd)?", "abcd")))
p = re.compile("b+")
s = "abbbcbb"
print(desc(p.match(s)), desc(p.match(s, 1)), desc(p.match(s, 1, 3)), desc(p.search(s, 4)),
      desc(p.search(s, 2, 3)), desc(p.fullmatch(s, 1, 4)), desc(p.fullmatch(s, 1, 5)))
print(desc(p.search(s, -5, 100)), p.search(s, -5, 100).pos, p.search(s, -5, 100).endpos,
      desc(p.search(s, 5, 2)), desc(p.search(s, pos=5)), desc(p.search(string=s, endpos=2)))
e = re.compile("")
print(desc(e.match("abc", 3, 1)), e.match("abc", 3, 1).pos, e.match("abc", 3, 1).endpos,
      e.search("abc", 3, 1), desc(e.fullmatch("abc", 2, 2)))
print(desc(re.compile("^b").search("ab", 1)), desc(re.compile(r"\Ab").search("ab", 1)),
      desc(re.compile("a$").search("ab", 0, 1)), desc(re.compile(r"a\Z").search("ab", 0, 1)),
      desc(re.compile(r"(?<=a)b").search("ab", 1)), desc(re.compile(r"\bb").search("ab", 1)))
for pattern, string in [
    (r"^a", "ba\na"), (r"(?m)^a", "ba\na"), (r"a$", "a\n"), (r"a$", "a\n\n"), (r"a\Z", "a\n"),
    (r"(?m)a$", "a\nb"), (r"\Aa", "a"), (r"\ba\b", "x a y"), (r"\Ba\B", "bab a"), (r"\b", ""),
    (r"\B", ""), (r"\B", "a"), (r"\b", "a"), (r"^$", ""), (r"$", "a\n"), (r"(?m)$", "a\nb"),
    (r".", "\n"), (r"(?s).", "\n"), (r"a.c", "a\nc"), (r"(?s)a.c", "a\nc"), (r"[^a]", "\n"),
    (r"a{2,3}", "aaaa"), (r"a{2,3}?", "aaaa"), (r"a{,2}", "aaa"), (r"a{2,}", "aaaaa"), (r"a{0}b", "ab"),
    (r"a{,}", "a{,}"), (r"a{", "a{"), (r"a{1", "a{1"), (r"a{1,", "a{1,"), (r"x{}", "x{}"),
    (r"(a*)*", "b"), (r"(a*)+", "b"), (r"(a|b)*", "abab"), (r"(?:a|(b))*", "ab"), (r"((a)|b)+", "ab"),
    (r"(a*?)*?b", "aab"), (r"(a+|b+)*c", "aabbc"), (r"(?:(a)|(b))*", "ab"), (r"(a)|b", "b"),
    (r"()", ""), (r"(|a)+", "aa"), (r"(a|)+", "aa"), (r"(?:a?)*?b", "aab"), (r"(a?)*", "aa"),
]:
    show("%r on %r" % (pattern, string), lambda: desc(re.search(pattern, string)))

print("== flags")
for pattern, string, flags in [
    ("abc", "ABC", re.I), ("ABC", "abc", re.I), ("[a-c]+", "AbC", re.I), ("[^a]", "A", re.I),
    ("é", "É", re.I), ("É", "é", re.I), ("é", "É", re.I | re.A), ("[à-ÿ]+", "ÀÉ", re.I),
    ("ß", "ẞ", re.I), ("ſ", "s", re.I), ("s", "ſ", re.I), ("[s]", "ſ", re.I), ("K", "K", re.I),
    ("k", "K", re.I), ("[k]", "K", re.I), ("ı", "i", re.I), ("i", "ı", re.I), ("I", "ı", re.I),
    ("σ", "ς", re.I), ("µ", "μ", re.I), ("[^k]", "K", re.I), ("(?i)x", "X", 0), ("(?i:x)y", "Xy", 0),
    ("(?i:x)y", "XY", 0), ("x(?-i:y)", "Xy", re.I), ("x(?-i:y)", "XY", re.I), ("(?s:.)", "\n", 0),
    ("(?-s:.)", "\n", re.S), ("(?m:^a)", "b\na", 0), ("(?x: a b )c", "abc", 0), ("(?x: a b ) c", "ab c", 0),
    (r"\w+", "añ٣x", 0), (r"\w+", "añ٣x", re.A), (r"(?a:\w+)ñ", "añ", 0), (r"\d+", "1٣", 0),
    (r"\d+", "1٣", re.A), (r"\s+", " \u00a0\u2003", 0), (r"\s+", " \u00a0", re.A), (r"\W", "é", re.A),
    (r"\bé", "é", 0), (r"\bé", "é", re.A), (r"\S+", "a\x1cb", 0), (r"\S+", "a\x1cb", re.A),
    (r"[\w]+", "é_1", 0), (r"[\W]+", "é_1", re.A), (r"[\d-]+", "1-٣", 0), ("\U00010428", "\U00010400", re.I),
    ("[\U00010428]", "\U00010400", re.I), ("[\U00010400-\U0001044f]", "\U00010428", re.I),
    ("a  b # comment\n c", "abc", re.X), ("a\\ b[ ]c\\#", "a b c#", re.X), ("[a #]+", "a #", re.X),
    ("(?x) a   b", "ab", 0), ("a#b\nc", "ac", re.X), ("a b", "ab", re.X | re.I),
]:
    show("%r on %r %d" % (pattern, string, flags), lambda: desc(re.search(pattern, string, flags)))
# LOCALE is only exercised on ASCII: what a byte above 127 is depends on the
# locale of the machine running CPython.
print(desc(re.search(b"\\w+", b"ab\xe9c")), desc(re.search(b"\\w+", b"ab_1 c", re.L)),
      desc(re.search(b"AB", b"ab", re.I)), desc(re.search(b"\xe9", b"\xc9", re.I)),
      desc(re.search(b"[a-z]+", b"AbC", re.I | re.L)), desc(re.search(b"B", b"b", re.I | re.L)))

# --------------------------------------------------------------------------- #
# Character classes, quantifiers, atomic groups
# --------------------------------------------------------------------------- #
print("== classes and repeats")
for pattern, string in [
    (r"[\041-\176]+", "a b!~\x7f"), (r"[^\041-\176]+", "a b!~\x7f"), (r"\041", "!"), (r"\0", "\0"),
    (r"\08", "\x008"), (r"\101", "A"), (r"[\101]", "A"), (r"[\0]", "\0"), (r"\x41\u0042\U00000043", "ABC"),
    (r"[]a]+", "a]]b"), (r"[^]a]+", "bc]a"), (r"[-a]+", "a-b"), (r"[a-]+", "a-b"), (r"[a\-c]+", "a-cb"),
    (r"[a-c-e]+", "abc-e"), (r"[\]]", "]"), (r"[\[]", "["), (r"[\\]", "\\"), (r"[\n\t]+", "\n\t"),
    (r"[\b]", "\b"), (r"[\w.-]+@[\w.-]+", "me.x@a-b.c"), (r"[^\W\d_]+", "ab1_c"), (r"[\s\S]", "\n"),
    (r"[a-zA-Z0-9_]+", "aZ9_!"), (r"[\x00-\x1f]", "a\x1fb"), (r"[\u0100-\uffff]+", "aāb"),
    (r"\N{LATIN SMALL LETTER A}+", "aab"), (r"[\N{DIGIT ONE}-\N{DIGIT THREE}]+", "1234"),
    (r"a*+a", "aaa"), (r"a++a", "aaa"), (r"a?+a", "a"), (r"a?+a", "aa"), (r"a{1,3}+a", "aaaa"),
    (r"a{1,3}+a", "aaa"), (r"(?:ab)*+a", "ababa"), (r"(?:ab)++ab", "abab"), (r"(?:a|ab)*+c", "abc"),
    (r"(?:a|ab){2}+c", "abac"), (r"(a|ab)++c", "aabc"), (r"x*+", "xxx"), (r"(?:x?)*+y", "xxy"),
    (r"(?>a+)a", "aaa"), (r"(?>a+)b", "aab"), (r"(?>a|ab)c", "abc"), (r"(?>ab|a)c", "abc"),
    (r"(?>(a+))b", "aab"), (r"(?>a*)", "aaa"), (r"a(?>bc|b)c", "abcc"), (r"a(?>bc|b)c", "abc"),
    (r"<.*>", "<a><b>"), (r"<.*?>", "<a><b>"), (r"<.+?>", "<><b>"), (r"a??b", "ab"), (r"(a??)b", "ab"),
    (r"a*?", "aaa"), (r"a+?", "aaa"), (r"(a+?)(a*)", "aaa"), (r"(a{2}){2}", "aaaaa"), (r"(?:a{2}){2,}?", "aaaaaa"),
    (r"(a|b)*?c", "abc"), (r"(?:\d+\.)+\d+", "1.22.333x"), (r"(?:(\d+)\.?)+", "1.22.333"),
]:
    show("%r on %r" % (pattern, string), lambda: desc(re.search(pattern, string)))
# Which marks a failed alternative leaves behind is `_sre`'s business: a
# possessive repeat does not save them around an alternation, a greedy one does.
for pattern, string in [
    (r"(?:(a)x|ab)*+", "axab"), (r"(?:(a)x|ab)*", "axab"), (r"(?:(a)x|ab)++c", "axabc"),
    (r"(?>(?:(a)x|ab)*)", "axab"), (r"(?:(?:(a)x|ab)*+)*", "axab"), (r"(?:(a)x|ab)", "ab"),
    (r"(?:(a)(?!x)|ab)++", "aab"), (r"(?=(a)x|(a)b)++ab", "ab"),
]:
    show("%r regs on %r" % (pattern, string), lambda: re.match(pattern, string).regs)

# --------------------------------------------------------------------------- #
# Groups, Match and Pattern objects
# --------------------------------------------------------------------------- #
print("== groups")
p = re.compile(r"(?P<year>\d{4})-(?P<mon>\d\d)(?:-(?P<day>\d\d))?(x)?")
m = p.match("2024-05!")
print(p.groups, p.groupindex, type(p.groupindex).__name__, dict(p.groupindex),
      isinstance(p.groupindex, types.MappingProxyType), p.groupindex["mon"])
show("groupindex is read-only", lambda: p.groupindex.__setitem__("x", 1))
print(m.group(), m.group(0), m.group(1), m.group("mon"), m.group(1, "mon", 3), m.group("day"))
print(m[0], m[1], m["year"], m["day"], m.groups(), m.groups("?"), m.groups(default=0))
print(m.groupdict(), m.groupdict("-"), m.groupdict(default=None))
print(m.start("mon"), m.end("mon"), m.span("mon"), m.span("day"), m.start(4), m.end(4), m.span())
print(m.lastindex, m.lastgroup, m.regs, m.pos, m.endpos, repr(m))
for label, fn in [
    ("group(9)", lambda: m.group(9)), ("group(-1)", lambda: m.group(-1)),
    ("group('nope')", lambda: m.group("nope")), ("group(1.5)", lambda: m.group(1.5)),
    ("group(None)", lambda: m.group(None)), ("group([])", lambda: m.group([])),
    ("group(True)", lambda: m.group(True)), ("group(1, 9)", lambda: m.group(1, 9)),
    ("m[9]", lambda: m[9]), ("m['nope']", lambda: m["nope"]), ("m[1:2]", lambda: m[1:2]),
    ("start(9)", lambda: m.start(9)), ("span('nope')", lambda: m.span("nope")),
    ("end(1, 2)", lambda: m.end(1, 2)), ("groups(1, 2)", lambda: m.groups(1, 2)),
    ("group(k=1)", lambda: m.group(k=1)), ("len(m)", lambda: len(m)), ("iter(m)", lambda: iter(m)),
    ("m.x = 1", lambda: setattr(m, "x", 1)), ("m.pos = 1", lambda: setattr(m, "pos", 1)),
    ("p.x = 1", lambda: setattr(p, "x", 1)), ("p.flags = 1", lambda: setattr(p, "flags", 1)),
    ("Match()", lambda: re.Match()), ("Pattern()", lambda: re.Pattern()),
    ("subclass Pattern", lambda: type("P", (re.Pattern,), {})),
    ("subclass Match", lambda: type("M", (re.Match,), {})),
    ("p.match()", lambda: p.match()), ("p.match(1)", lambda: p.match(1)),
    ("p.match('a', 'b')", lambda: p.match("a", "b")), ("p.match('a', 0, 1, 2)", lambda: p.match("a", 0, 1, 2)),
    ("p.match('a', x=1)", lambda: p.match("a", x=1)), ("p.search(None)", lambda: p.search(None)),
    ("p.sub('x')", lambda: p.sub("x")), ("p.split()", lambda: p.split()),
    ("p.match(b'a')", lambda: p.match(b"a")), ("bytes p on str", lambda: re.compile(b"a").match("a")),
    ("p.match('a', 2**70)", lambda: p.match("a", 2 ** 70)),
    ("re.match()", lambda: re.match()), ("re.match('a')", lambda: re.match("a")),
    ("re.sub('a', 'b')", lambda: re.sub("a", "b")), ("re.search(k=1)", lambda: re.search("a", "b", k=1)),
    ("re.match('a','b',0,1)", lambda: re.match("a", "b", 0, 1)),
]:
    show(label, fn)
m = re.match(r"(a)(b)?((c)|(d))", "ad")
print(m.groups(), m.lastindex, m.lastgroup, m.regs, m.span(2), m.span(4), m.group(2, 4, 5))
m = re.match(r"((a)(b))", "ab")
print(m.lastindex, re.match(r"(a)(b)", "ab").lastindex, re.match(r"(?P<x>a)|(?P<y>b)", "b").lastgroup,
      re.match(r"(?P<x>a)(b)", "ab").lastgroup, re.match("a", "a").lastindex, re.match("a", "a").lastgroup)
m = re.search("é+", "aééb")
print(m.span(), m.group(), m.string, repr(m), re.search("b", "aééb").span(), re.search("(é)(b)", "aééb").regs)
m = re.search("(?<=(é))b", "aééb", 3)
print(m.span(), m.span(1), m.group(1), m.pos, m.endpos)
print(repr(re.match("a", "a" * 3)), repr(re.match(b"a", b"ab")), repr(re.search(r"\n", "a\nb")))

print("== Pattern object")
p1 = re.compile("a+", re.I)
p2 = re.compile("a+", re.I)
p3 = re.compile("a+")
p4 = re.compile(b"a+")
print(p1 is p2, p1 == p2, p1 == p3, p3 == p4, p1 != p3, hash(p1) == hash(p2), p1 == "a+", p1 != 1,
      len({p1, p2, p3}), p1 in {p2: 1})
show("p1 < p2", lambda: p1 < p2)
for p in [
    re.compile("a+"), re.compile("a", re.I), re.compile("a", re.I | re.M | re.S | re.X), re.compile("a", re.A),
    re.compile(b"a"), re.compile(b"a", re.L), re.compile(b"a", re.I), re.compile("(?i)a"), re.compile("a" * 300),
    re.compile("a'b"), re.compile("a\nb", re.U), re.compile("é", re.A | re.DEBUG) if False else re.compile("é"),
]:
    print(repr(p)[:260])
p = re.compile(r"(?P<w>\w+)", re.M)
print(copy.copy(p) is p, copy.deepcopy(p) is p, pickle.loads(pickle.dumps(p)) is p)
for proto in range(pickle.HIGHEST_PROTOCOL + 1):
    q = pickle.loads(pickle.dumps(re.compile(b"x(y)", re.I), proto))
    print(proto, q.pattern, q.flags, q.groups, q == re.compile(b"x(y)", re.I))
print(copy.copy(m) is m, copy.deepcopy(m) is m)
print(re.Pattern[str], re.Match[bytes], type(re.Pattern[str]).__name__, re.Pattern[str].__origin__ is re.Pattern,
      re.Match[str].__args__)
print(re.Pattern.__name__, re.Pattern.__qualname__, re.Pattern.__module__, re.Match.__name__, re.Match.__module__,
      repr(re.Pattern), repr(re.Match))
print(re.Pattern.__doc__)
print(re.Match.__doc__)

# --------------------------------------------------------------------------- #
# Look-around, backreferences, conditionals
# --------------------------------------------------------------------------- #
print("== look-around")
for pattern, string in [
    (r"a(?=b)", "acab"), (r"a(?!b)", "abac"), (r"(?<=a)b", "cbab"), (r"(?<!a)b", "abcb"),
    (r"(?<=ab)c", "abc"), (r"(?<=a|b)c", "bc"), (r"(?<=\w{2})c", "abc"), (r"(?<!^)a", "aa"),
    (r"(?=(a+))a*b\1", "baaabac"), (r"(?!(a))b", "b"), (r"(?=(a))?", "b"), (r"(?<=(a))b", "ab"),
    (r"(?<=é)b", "éb"), (r"(?<=\b)a", "a"), (r"(?<=a(?=b))b", "ab"), (r"(?<!ab)c", "abc xc"),
    (r"(?<=\d{3})x", "12x123x"), (r"^(?!.*bad).*$", "all good"), (r"^(?!.*bad).*$", "so bad"),
    (r"\w+(?<!ing)\b", "sing sung"), (r"(?<=^|,)\w+", "a,bb"), (r"(?i)(?<=A)b", "ab"),
    (r"(a)\1", "aa"), (r"(a)\1", "ab"), (r"(?P<x>ab)(?P=x)", "abab"), (r"(a|b)\1", "ba bb"),
    (r"(?i)(a)\1", "aA"), (r"(a)(?i:\1)", "aA"), (r"(?i)(é)\1", "éÉ"), (r"(?i)(ſ)\1", "ſs"),
    (r"(?i)(ß)\1", "ßẞ"), (r"(?ai)(é)\1", "éÉ"), (r"(a)?\1", "b"), (r"(a)?b\1", "b"), (r"(a*)\1", "aaaa"),
    (r"(\w+) \1", "the the cat"), (r"(.)(.)\2\1", "abba"), (r"(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\10", "abcdefghijj"),
    (r"(a)\0011", "a\x011"), (r"(a)(?(1)b|c)", "ab"), (r"(a)?(?(1)b|c)", "c"), (r"(a)?(?(1)b|c)", "ab"),
    (r"(?P<q>['\"])?\w+(?(q)(?P=q))", "'ab'"), (r"(<)?\w+(?(1)>)", "<ab"), (r"(<)?\w+(?(1)>)$", "<ab"),
    (r"(a)?(?(1)|b)", "b"), (r"(?:(a)|b)(?(1)c|d)", "bd"), (r"(?:(a)|b)(?(1)c|d)", "ad"), (r"(a)?(?(1)\1)x", "aax"),
]:
    show("%r on %r" % (pattern, string), lambda: desc(re.search(pattern, string)))

# --------------------------------------------------------------------------- #
# split / findall / finditer / sub / subn
# --------------------------------------------------------------------------- #
print("== split")
for args in [
    (r",", "a,b,,c"), (r",", "a,b,,c", 2), (r"(,)", "a,b,c"), (r"(,)|(;)", "a,b;c"), (r"\s*", "a b"),
    (r"x*", "axbc"), (r"", "abc"), (r"\b", "a b"), (r"(?=b)", "abab"), (r"\W+", "Words, words."),
    (r"(\W+)", "Words, words."), (r"\W+", "Words, words.", 1), (r"[a-f]+", "0a3B9", 0, re.I),
    (r"x", ""), (r"x", "abc"), (r",", "a,b", -1), (r"(a)|b", "xbxa"), (r"^", "a\nb"), (r"$", "a\nb"),
    (r"é", "aébéc"), (r"(?m)^", "a\nb\nc"),
]:
    show("split" + repr(args), lambda: re.split(*args))
print(re.compile(",").split("a,b,c", maxsplit=1), re.split(b",", b"a,b"), re.split(b"(,)", bytearray(b"a,b")))

print("== findall / finditer")
for args in [
    (r"\d+", "a1b22c333"), (r"(\d)(\w)", "1a2b"), (r"(\d)", "1a2b"), (r"(\d)|(a)", "1a"), (r"", "ab"),
    (r"a*", "baac"), (r"(a)*", "baac"), (r"\b", "a b"), (r"(?:a)(b)?", "aab"), (r"é(.)", "éaéb"),
    (r"\w+", "añ b", re.A), (r"a", ""), (r"$", "a\n"), (r"(?m)$", "a\nb"), (r"^|\w", "ab"), (r"a|", "ba"),
]:
    show("findall" + repr(args), lambda: re.findall(*args))
p = re.compile(r"\w")
print(p.findall("abcdef", 2), p.findall("abcdef", 2, 4), p.findall("abcdef", pos=4), p.findall(b"" if False else "", 0),
      re.findall(b"\\d", b"a1b2"), re.findall(b"(\\d)(.)", bytearray(b"1a2b")), re.findall("a", "aaa")[0])
it = re.finditer(r"\d+", "a1b22c333")
print(type(it).__name__, iter(it) is it, [(m.group(), m.span()) for m in it], list(it))
print([m.span() for m in re.finditer("", "ab")], [m.span() for m in re.finditer("x*", "axxb")],
      [m.span() for m in re.finditer(r"\b", "ab cd")], [m.span() for m in re.finditer("a|", "baa")],
      [m.span() for m in re.finditer("é*", "aééb")], [m.span() for m in re.finditer(r"(?=a)", "aa")])
calls = []


class Tracker(str):
    pass


it = re.compile("a").finditer("aXaXa")
first = next(it)
print(first.span(), next(it).span(), next(it).span(), next(it, "done"), next(it, "done"))
it = p.finditer("abcdef", 1, 3)
print([(m.group(), m.pos, m.endpos) for m in it])
sc = re.compile(r"\w").scanner("ab c")
print(type(sc).__name__, sc.pattern.pattern, sc.match().group(), sc.match().group(), sc.match(), sc.match(), sc.search())
sc = re.compile(r"\w").scanner("ab c", 1)
print(sc.search().span(), sc.search().span(), sc.search())
sc = re.compile("").scanner("ab")
print(sc.search().span(), sc.search().span(), sc.search().span(), sc.search())

print("== sub / subn")
for args in [
    ("a", "b", "aaa"), ("a", "b", "aaa", 2), ("a", "b", "xyz"), ("(a)(b)", r"\2\1", "abab"),
    ("(?P<x>a)", r"[\g<x>]", "aa"), ("(a)", r"\g<1>0", "a"), ("(a)", r"\g<0>!", "a"), ("a", r"\\", "a"),
    ("a", r"\n\t\r\a\b\f\v", "a"), ("a", r"\0", "a"), ("a", r"\07", "a"), ("a", r"\101", "a"),
    ("(a)", r"\18", "a"), ("(a)", r"\1\1", "a"), ("x*", "-", "abc"), ("", "-", "abc"), ("a*", "-", "baac"),
    (r"\b", "|", "ab cd"), ("(a)|b", r"[\1]", "ab"), ("(a)?b", r"<\1>", "b"), ("é", "e", "éé"),
    ("a", "é", "aba"), (".", "x", "a\nb"), ("(?s).", "x", "a\nb"), ("a", "b", "aaa", -1), ("$", "!", "a\n"),
    ("a", r"\g<0", "a"), ("a", r"\g", "a"), ("a", r"\g<>", "a"), ("a", r"\g<1>", "a"), ("a", r"\2", "a"),
    ("a", r"\g<x>", "a"), ("a", r"\g<1x>", "a"), ("a", r"\q", "a"), ("a", r"\777", "a"), ("a", "\\", "a"),
    ("a", r"\g<-1>", "a"), ("(a)", r"\g<01>", "a"), ("a", r"\_", "a"), ("a", r"\&", "a"),
]:
    show("sub" + repr(args), lambda: re.sub(*args))
    show("subn" + repr(args), lambda: re.subn(*args))
print(re.sub(r"\d+", lambda m: str(int(m.group()) * 2), "a1b22"), re.subn("a", lambda m: "", "banana"),
      re.sub("a", lambda m: None, "banana") if False else "", re.sub("(a)(b)?", lambda m: repr(m.groups()), "ab a"))
show("callable returns int", lambda: re.sub("a", lambda m: 1, "ba"))
show("callable returns bytes", lambda: re.sub("a", lambda m: b"x", "bab"))
show("bytes repl on str", lambda: re.sub("a", b"x", "bab"))
show("str repl on bytes", lambda: re.sub(b"a", "x", b"bab"))
show("int repl", lambda: re.sub("a", 5, "bab"))
show("sub count kw", lambda: re.sub("a", "b", "aaa", count=1))
show("pattern.sub kw", lambda: re.compile("a").sub(repl="b", string="aaa", count=2))
show("no match identity", lambda: (lambda s: re.sub("x", "y", s) is s)("abc" * 3))
show("bytes", lambda: re.sub(b"(a)", b"<\\1>", b"bab"))
show("bytes callable", lambda: re.sub(b"a", lambda m: m.group().upper(), b"bab"))
show("bytearray subject", lambda: re.sub(b"a", b"x", bytearray(b"bab")))
show("memoryview subject", lambda: re.sub(b"a", b"x", memoryview(b"bab")))
show("bytearray repl", lambda: re.sub(b"a", bytearray(b"x"), b"bab"))
show("bytes template nul", lambda: re.sub(b"a", b"\\0\\x", b"a"))
m = re.match(r"(?P<a>\w)(\w)?(\d)?", "xy")
for template in [r"\1-\2", r"\g<a>\g<2>", r"[\3]", r"\g<0>\\", "plain", r"\n", r"\9", r"\g<zz>", r"\q", ""]:
    show("expand(%r)" % template, lambda: m.expand(template))
show("expand bytes", lambda: re.match(b"(a)", b"a").expand(b"<\\1>"))
show("expand kw", lambda: m.expand(template=r"\1"))

# --------------------------------------------------------------------------- #
# bytes and buffers
# --------------------------------------------------------------------------- #
print("== bytes")
p = re.compile(b"[\x80-\xff]+")
m = p.search(b"ab\x80\xff\xfecd")
print(desc(m), m.string, type(m.group()).__name__, p.pattern, p.flags)
print(desc(re.search(b"\x80\xff", b"a\x80\xffb")), desc(re.search(b".", b"\xff")), desc(re.search(b"\\xff", b"\xff")),
      desc(re.search(b"\\377", b"\xff")), desc(re.search(b"[^a]", b"\x00")), desc(re.search(b"\\w", b"\xe9")),
      desc(re.search(b"\\W", b"\xe9")), desc(re.search(b"(?i)\xe9", b"\xc9")), desc(re.search(b"\\s", b"\x85")))
ba = bytearray(b"hello world")
m = re.search(b"o w", ba)
print(desc(m), m.string is ba, type(m.group()).__name__, re.findall(b"o", ba), re.split(b" ", ba),
      re.match(b"h", memoryview(ba)).group(), re.fullmatch(b"\\w+ \\w+", ba).span())
for label, fn in [
    ("str pattern on bytes", lambda: re.search("a", b"a")), ("bytes pattern on str", lambda: re.search(b"a", "a")),
    ("str pattern on bytearray", lambda: re.search("a", bytearray(b"a"))),
    ("pattern on int", lambda: re.search("a", 5)), ("pattern on None", lambda: re.search(b"a", None)),
    ("findall on list", lambda: re.findall("a", ["a"])), ("split on int", lambda: re.split("a", 1)),
    ("sub on int", lambda: re.sub("a", "b", 1)), ("bytearray pattern", lambda: re.compile(bytearray(b"a"))),
    ("str subclass", lambda: desc(re.search("b", Tracker("abc")))),
    ("str subclass string", lambda: type(re.search("b", Tracker("abc")).string).__name__),
    ("str subclass pattern", lambda: re.compile(Tracker("a+")).pattern),
]:
    show(label, fn)

# --------------------------------------------------------------------------- #
# escape, purge, cache, Scanner, misc
# --------------------------------------------------------------------------- #
print("== misc")
print(re.escape("a.b*c[d]{e}(f)|g^h$i\\j k\tl\nm-n&o~p#q\r\v\f!\"%',/:;<=>@_`é"))
print(re.escape(b"a.b*c \xff-"), re.escape(""), re.escape(b""), re.escape(bytearray(b"a.b")))
show("escape(5)", lambda: re.escape(5))
print(re.match(re.escape("a.b|c"), "a.b|c").group(), re.fullmatch(re.escape("\n# x"), "\n# x", re.X) is not None)
print(re.purge(), re.compile("zz") is re.compile("zz"), re.compile("zz", re.I) is re.compile("zz"))
before = re.compile("purge-me")
re.purge()
print(before is re.compile("purge-me"), before == re.compile("purge-me"))
many = [re.compile("cache%d" % i) for i in range(600)]
print(many[599] is re.compile("cache599"), many[0] is re.compile("cache0"), many[0] == re.compile("cache0"))
print(re.compile("a", re.I) is re.compile("a", 2), re.compile("a", re.DEBUG if False else 0) is re.compile("a"))


def s_ident(scanner, token):
    return ("ID", token)


def s_int(scanner, token):
    return ("INT", int(token))


scanner = re.Scanner([(r"[a-z_]\w*", s_ident), (r"\d+", s_int), (r"[-+*/=]", lambda s, t: ("OP", t)),
                      (r"\s+", None)])
print(scanner.scan("x = 3 + y42 * 7"))
print(scanner.scan("a + $ b"), type(scanner.scanner).__name__, scanner.scanner.pattern, scanner.scanner.groups,
      len(scanner.lexicon), scanner.scan(""))
print(re.Scanner([("A", "tok")], re.I).scan("aAb"), re.Scanner([(r"\w", lambda s, t: s.match.span())]).scan("ab"))
show("Scanner bad phrase", lambda: re.Scanner([("(", None)]))
show("Scanner()", lambda: re.Scanner())
print(sorted(re.__all__))
print(all(hasattr(re, name) for name in re.__all__), re.__version__, re.__name__, callable(re.template),
      hasattr(re, "T"), hasattr(re, "TEMPLATE"), hasattr(re, "DEBUG"), "DEBUG" in re.__all__)
print(re.__doc__.splitlines()[0])
for fn in (re.match, re.fullmatch, re.search, re.sub, re.subn, re.split, re.findall, re.finditer, re.compile,
           re.purge, re.escape):
    print(fn.__name__, "|", fn.__doc__.strip().splitlines()[0])
for name in ("match", "fullmatch", "search", "sub", "subn", "split", "findall", "finditer"):
    print("Pattern." + name, "|", getattr(re.Pattern, name).__doc__.strip().splitlines()[0])
for name in ("group", "start", "end", "span", "groups", "groupdict", "expand"):
    print("Match." + name, "|", getattr(re.Match, name).__doc__.strip().splitlines()[0])
print(re.error.__doc__.strip().splitlines()[0])
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    re.compile("[[a]")
    re.compile("[a-c--]")
    re.compile("[a&&b]")
    re.compile("[a||b]")
    re.compile("[a~~b]")
    re.compile("[a-b--c]")
    print([(w.category.__name__, str(w.message)) for w in caught])
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    print(re.template("a").flags, re.compile("a", re.T).flags)
    show("template repeat", lambda: re.compile("a*", re.T))
    print([(w.category.__name__, str(w.message)) for w in caught])

# Long subjects must not recurse natively.
big = "ab" * 50000
print(len(re.findall("(?:ab)", big)), re.fullmatch("(?:ab)*", big).end(), re.fullmatch("(?:a|b)*?", big).end(),
      re.fullmatch("(a|b)+", big).group(1), len(re.sub("(a)(b)", r"\2\1", big)), re.search("(?:ab)*c", big[:2000]))
print(re.search("x" * 20 + "y", "x" * 5000 + "y").span(), re.match(".*?b{3}", "ab" * 2000 + "bbb").end())
deep = "(" * 200 + "a" + ")" * 200
print(re.compile(deep).groups, re.match(deep, "a").lastindex, re.match("(?:" * 200 + "a" + ")" * 200, "a").span())
show("too deep", lambda: re.compile("(" * 5000 + ")" * 5000))
