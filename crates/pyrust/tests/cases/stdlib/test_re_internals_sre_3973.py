# CPython 3.12.3 differential parity tests for issue #3973 (U49):
# Native re._constants, re._casefix, re._parser, re._compiler, and deprecated
# sre_constants / sre_parse / sre_compile aliases.

import contextlib
import io
import re
import sys
import warnings

import re._casefix
import re._compiler
import re._constants
import re._parser


def capture_stdout(fn):
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        res = fn()
    return res, buf.getvalue()


def show_exc(label, fn):
    try:
        r = fn()
        print(label, "OK", repr(r))
    except re.error as e:
        print(label, "re.error", repr(e.msg), e.pos, e.lineno, e.colno)
    except Exception as e:
        print(label, type(e).__name__, str(e))


# ===========================================================================
# 1. Package attribute bindings on `re`
# ===========================================================================
print("== 1. re package attributes")
print(
    re._constants is sys.modules["re._constants"],
    re._casefix is sys.modules["re._casefix"],
    re._parser is sys.modules["re._parser"],
    re._compiler is sys.modules["re._compiler"],
)


# ===========================================================================
# 2. re._constants
# ===========================================================================
print("== 2. re._constants")
c = re._constants
print("dir:", sorted(a for a in dir(c) if not a.startswith("__")))
print("MAGIC:", c.MAGIC, "MAXGROUPS:", c.MAXGROUPS, "error:", c.error is re.error)
print(
    "MAXREPEAT:",
    int(c.MAXREPEAT),
    repr(c.MAXREPEAT),
    str(c.MAXREPEAT),
    format(c.MAXREPEAT),
    format(c.MAXREPEAT, "x"),
    isinstance(c.MAXREPEAT, int),
    isinstance(c.MAXREPEAT, c._NamedIntConstant),
    c.MAXREPEAT.name,
)
print(
    "NamedInt:",
    issubclass(c._NamedIntConstant, int),
    c._NamedIntConstant.__reduce__ is None,
    int(c.LITERAL),
    repr(c.LITERAL),
    str(c.LITERAL),
    format(c.LITERAL),
    format(c.LITERAL, "d"),
    format(c.LITERAL, "04x"),
    c.LITERAL == 16,
    c.LITERAL + 1,
)
custom_nic = c._NamedIntConstant(77, "CUSTOM_OP")
print("custom NamedInt:", int(custom_nic), repr(custom_nic), str(custom_nic), custom_nic.name, custom_nic == 77)

print("OPCODES len:", len(c.OPCODES))
print("OPCODES:", [(int(x), repr(x), x is getattr(c, x.name)) for x in c.OPCODES])
print("MIN_REPEAT/MAX_REPEAT:", int(c.MIN_REPEAT), repr(c.MIN_REPEAT), int(c.MAX_REPEAT), repr(c.MAX_REPEAT))
print("MIN_REPEAT in OPCODES:", c.MIN_REPEAT in c.OPCODES, "MAX_REPEAT in OPCODES:", c.MAX_REPEAT in c.OPCODES)
print("ATCODES:", [(int(x), repr(x), x is getattr(c, x.name)) for x in c.ATCODES])
print("CHCODES:", [(int(x), repr(x), x is getattr(c, x.name)) for x in c.CHCODES])

for map_name in (
    "OP_IGNORE",
    "OP_LOCALE_IGNORE",
    "OP_UNICODE_IGNORE",
    "AT_MULTILINE",
    "AT_LOCALE",
    "AT_UNICODE",
    "CH_LOCALE",
    "CH_UNICODE",
):
    d = getattr(c, map_name)
    print(map_name, [(repr(k), int(k), repr(v), int(v)) for k, v in d.items()])

print(
    "flags:",
    c.SRE_FLAG_TEMPLATE,
    c.SRE_FLAG_IGNORECASE,
    c.SRE_FLAG_LOCALE,
    c.SRE_FLAG_MULTILINE,
    c.SRE_FLAG_DOTALL,
    c.SRE_FLAG_UNICODE,
    c.SRE_FLAG_VERBOSE,
    c.SRE_FLAG_DEBUG,
    c.SRE_FLAG_ASCII,
)
print("info:", c.SRE_INFO_PREFIX, c.SRE_INFO_LITERAL, c.SRE_INFO_CHARSET)


# ===========================================================================
# 3. re._casefix
# ===========================================================================
print("== 3. re._casefix")
cf = re._casefix
print("len:", len(cf._EXTRA_CASES))
print("items:", sorted(cf._EXTRA_CASES.items()))


# ===========================================================================
# 4. re._parser — constants, State, Tokenizer, SubPattern, fix_flags
# ===========================================================================
print("== 4. re._parser surface")
p = re._parser
print("parser non-const dir:", sorted(a for a in dir(p) if not a.startswith("__") and not hasattr(c, a)))
print(
    "star re-exports identical:",
    all(getattr(p, name) is getattr(c, name) for name in dir(c) if not name.startswith("_")),
)
print("SPECIAL_CHARS:", repr(p.SPECIAL_CHARS), "REPEAT_CHARS:", repr(p.REPEAT_CHARS))
print("DIGITS:", sorted(p.DIGITS), "OCTDIGITS:", sorted(p.OCTDIGITS))
print("HEXDIGITS:", sorted(p.HEXDIGITS), "WHITESPACE:", sorted(p.WHITESPACE))
print("ASCIILETTERS len:", len(p.ASCIILETTERS), "TYPE_FLAGS:", p.TYPE_FLAGS, "GLOBAL_FLAGS:", p.GLOBAL_FLAGS)
print("MAXWIDTH:", p.MAXWIDTH)
print("FLAGS:", sorted(p.FLAGS.items()))
print("ESCAPES:", sorted((k, (repr(v[0]), v[1])) for k, v in p.ESCAPES.items()))
print("CATEGORIES:", sorted((k, repr(v)) for k, v in p.CATEGORIES.items()))

# State
st = p.State()
print("State init:", st.flags, st.groupdict, st.groupwidths, st.lookbehindgroups, st.groups)
g1 = st.opengroup()
g2 = st.opengroup("foo")
print("opengroup:", g1, g2, st.groups, st.groupdict, st.checkgroup(g1), st.checkgroup(g2))
show_exc("dup group", lambda: st.opengroup("foo"))
sp_dummy = p.SubPattern(st, [(c.LITERAL, 97)])
st.closegroup(g1, sp_dummy)
print("after closegroup:", st.checkgroup(g1), st.checkgroup(g2), st.groupwidths)

# Tokenizer (str and bytes)
tok = p.Tokenizer(r"a\nb[123](?P<hi>x)")
print("tok init:", tok.istext, tok.pos, tok.tell(), repr(tok.next))
print("tok match a:", tok.match("a"), tok.pos, repr(tok.next))
print("tok get:", repr(tok.get()), tok.pos, repr(tok.next))
print("tok match z:", tok.match("z"), repr(tok.get()))
tok.match("[")
print("tok getwhile:", repr(tok.getwhile(5, p.DIGITS)), repr(tok.next))
tok.get()
tok.get()
tok.get()
tok.get()
tok.match("<")
print("tok getuntil:", repr(tok.getuntil(">", "group name")), tok.tell())
saved_pos = tok.tell()
print("tok rest:", repr(tok.get()), repr(tok.get()), repr(tok.get()))
tok.seek(saved_pos)
print("tok after seek:", tok.tell(), repr(tok.next))
err_obj = tok.error("boom", 1)
print("tok error:", type(err_obj) is re.error, repr(err_obj.msg), err_obj.pos)

btok = p.Tokenizer(b"a\xffb")
print("btok:", btok.istext, btok.string, [btok.get(), btok.get(), btok.get(), btok.get()])
show_exc("tok getuntil missing", lambda: p.Tokenizer("abc").getuntil(">", "group name"))
show_exc("tok getuntil empty", lambda: p.Tokenizer(">").getuntil(">", "group name"))

# SubPattern operations
sp = p.parse(r"abc")
print("sp len/repr:", len(sp), repr(sp), sp.getwidth())
print("sp index:", repr(sp[0]), repr(sp[-1]))
sp_slice = sp[1:]
print("sp slice:", type(sp_slice) is p.SubPattern, repr(sp_slice), sp_slice.getwidth())
sp.append((c.LITERAL, ord("d")))
sp.insert(0, (c.LITERAL, ord("Z")))
sp[2] = (c.LITERAL, ord("X"))
del sp[1]
print("sp mutated:", repr(sp), len(sp), sp.getwidth())
_, dump_out = capture_stdout(lambda: p.parse(r"(?P<k>\d+)-([a-z]+)").dump())
print("sp dump:\n" + dump_out, end="")

# fix_flags
for src, fl in [
    ("a", 0),
    ("a", re.I),
    ("a", re.A),
    ("a", re.U),
    (b"a", 0),
    (b"a", re.L),
    (b"a", re.A),
]:
    print("fix_flags:", type(src).__name__, fl, "->", p.fix_flags(src, fl))
show_exc("fix_flags A|U", lambda: p.fix_flags("a", re.A | re.U))
show_exc("fix_flags L str", lambda: p.fix_flags("a", re.L))
show_exc("fix_flags U bytes", lambda: p.fix_flags(b"a", re.U))
show_exc("fix_flags A|L bytes", lambda: p.fix_flags(b"a", re.A | re.L))


# ===========================================================================
# 5. re._parser.parse across comprehensive regex syntax
# ===========================================================================
print("== 5. re._parser.parse")
patterns = [
    (r"hello", 0),
    (r"(\d+)-([a-z]+)", 0),
    (r"(?P<word>\w+)\s+(?P=word)", 0),
    (r"(?:ab|ac|ad)", 0),
    (r"a|b|c", 0),
    (r"[a]", 0),
    (r"[^a]", 0),
    (r"[a-z0-9_\-\]]", 0),
    (r"[^0-9\s]", 0),
    (r"a*b+c?d{2}e{2,4}f{2,}g{,3}h{}i{foo}", 0),
    (r"a*?b+?c??d{2,4}?", 0),
    (r"a*+b++c?+d{2,4}+", 0),
    (r"(?>a+|b)c", 0),
    (r"(?=foo)(?!bar)(?<=baz)(?<!qux)x", 0),
    (r"(a)(?(1)b|c)", 0),
    (r"(?P<g>a)(?(g)b)", 0),
    (r"(?im)^foo$|\bbar\B|\Abaz\Z", 0),
    (r"(?i:abc)(?-i:DEF)(?m-s:^.$)", 0),
    (r"a(?#a comment here)b", 0),
    (r"\x41\u00e9\U0001f600\N{LATIN SMALL LETTER A}\0\012\101\.\n\t", 0),
    ("  a # comment\n  b [ ] \\# \\  c", re.VERBOSE),
    (b"(\\d+)-([a-z]+)", 0),
    (b"(?L)\\w+\\xff", 0),
    (r"([a-z])\1", 0),
]

for pat, fl in patterns:
    parsed = p.parse(pat, fl)
    print(
        "PARSE",
        repr(pat),
        fl,
        "|",
        repr(parsed),
        "| w=",
        parsed.getwidth(),
        "| g=",
        parsed.state.groups,
        parsed.state.groupdict,
        "| fl=",
        parsed.state.flags,
    )

# FutureWarnings in character classes
with warnings.catch_warnings(record=True) as cw:
    warnings.simplefilter("always")
    p.parse("[[a]")
    p.parse("[a-c--]")
    p.parse("[a&&b]")
    p.parse("[a||b]")
    p.parse("[a~~b]")
    print("charset warnings:", [(w.category.__name__, str(w.message)) for w in cw])

# Syntax errors
for bad_pat in [
    "(",
    ")",
    "(a",
    "a)",
    "[a",
    "[z-a]",
    "[a-\\w]",
    "*",
    "a**",
    "a{3,2}",
    "x{99999999999}",
    "(?P<1a>x)",
    "(?P<a>x)(?P<a>y)",
    "(?P=missing)",
    "(?P<a>(?P=a))",
    "(?z)",
    "(?#unterminated",
    "(?<=\\1)(a)",
    "\\x1",
    "\\u12",
    "\\U0011ffff",
    "\\N{NO SUCH CHAR}",
    "\\777",
    "\\q",
    "a(?i)b",
    "(?i-i:a)",
    "(?(0)a)",
    "(?(1)a|b|c)",
]:
    show_exc("bad " + repr(bad_pat), lambda bp=bad_pat: p.parse(bp))


# ===========================================================================
# 6. re._parser.parse_template
# ===========================================================================
print("== 6. re._parser.parse_template")
pat_str = re.compile(r"(?P<first>\w+)-(\d+)")
for tmpl in [
    r"plain",
    r"\2:\1!",
    r"\g<first>=\g<2>=\g<0>",
    r"\n\t\\\0\012\101",
]:
    print("tmpl str:", repr(tmpl), "->", repr(p.parse_template(tmpl, pat_str)))

pat_bytes = re.compile(b"(?P<first>\\w+)-(\\d+)")
for tmpl in [b"plain", b"\\2:\\1!", b"\\g<first>=\\g<0>", b"\\n\\0\\101"]:
    print("tmpl bytes:", repr(tmpl), "->", repr(p.parse_template(tmpl, pat_bytes)))

show_exc("tmpl bad group", lambda: p.parse_template(r"\9", pat_str))
show_exc("tmpl bad g name", lambda: p.parse_template(r"\g<nope>", pat_str))
show_exc("tmpl missing <", lambda: p.parse_template(r"\g1", pat_str))
show_exc("tmpl bad escape", lambda: p.parse_template(r"\q", pat_str))
show_exc("tmpl bad octal", lambda: p.parse_template(r"\777", pat_str))


# ===========================================================================
# 7. re._compiler — isstring, _code, dis, compile, DEBUG, helpers
# ===========================================================================
print("== 7. re._compiler")
cmp = re._compiler
print("compiler non-const dir:", sorted(a for a in dir(cmp) if not a.startswith("__") and not hasattr(c, a)))
print(
    "compiler star re-exports identical:",
    all(getattr(cmp, name) is getattr(c, name) for name in dir(c) if not name.startswith("_")),
)
print("MAXCODE/CODEBITS:", cmp.MAXCODE, cmp._CODEBITS, cmp._EXTRA_CASES is cf._EXTRA_CASES)
print("_parser/_sre:", cmp._parser is p, cmp._sre.__name__)


class MyStr(str):
    pass


class MyBytes(bytes):
    pass


for obj in ["abc", b"abc", bytearray(b"abc"), memoryview(b"abc"), MyStr("a"), MyBytes(b"a"), 123, None, p.parse("a")]:
    print("isstring:", type(obj).__name__, cmp.isstring(obj))

# _code and dis parity
code_cases = [
    (r"hello", 0),
    (r"hello", re.I),
    (r"(\d+)-([a-z]+)", 0),
    (r"(?P<w>\w+)\s+(?P=w)", re.I),
    (r"(?:ab|ac|ad)", 0),
    (r"a*b+c?d{2,5}e*?f+?g*+h++", 0),
    (r"(?>a+|b)c", 0),
    (r"(?=foo)(?!bar)(?<=ab)(?<!cd)x", 0),
    (r"(a)(?(1)b|c)", 0),
    (r"[a-zA-Z0-9_]", 0),
    (r"[\u0100-\u0200\u0400-\u0500]", 0),
    (r"s", re.I),
    (r"\u017f", re.I),
    (rb"(\d+)-([a-z]+)", 0),
    (b"abc", re.I),
]
for pat, fl in code_cases:
    parsed = p.parse(pat, fl)
    code = cmp._code(parsed, fl)
    print("CODE", repr(pat), fl, "len=", len(code), "code=", code)
    _, dis_out = capture_stdout(lambda cd=code: cmp.dis(cd))
    print("DIS", repr(pat), fl + ":\n" + dis_out if isinstance(fl, str) else f"{fl}:\n" + dis_out, end="")

# re.compile with re.DEBUG
_, dbg_out = capture_stdout(lambda: re.compile(r"(\d+)-([a-z]+)", re.DEBUG))
print("DEBUG:\n" + dbg_out, end="")

# re._compiler.compile on str, bytes, and SubPattern
p1 = cmp.compile(r"(\d+)-([a-z]+)")
m1 = p1.match("123-abc")
print("compile str:", p1.pattern, p1.groups, p1.flags, m1.groups() if m1 else None)

p2 = cmp.compile(b"(\\d+)-([a-z]+)")
m2 = p2.match(b"456-xyz")
print("compile bytes:", p2.pattern, p2.groups, p2.flags, m2.groups() if m2 else None)

sp_custom = p.parse(r"(?P<num>\d+):(?P<tag>[a-z]+)")
p3 = cmp.compile(sp_custom)
m3 = p3.match("42:ok")
m3b = p3.match(b"99:go")
print(
    "compile SubPattern:",
    p3.pattern,
    p3.groups,
    dict(p3.groupindex),
    m3.groupdict() if m3 else None,
    m3b.groupdict() if m3b else None,
)

# Mutated SubPattern compiled into working Pattern
sp_mut = p.parse(r"foo")
sp_mut.append((c.LITERAL, ord("!")))
p4 = cmp.compile(sp_mut)
print("compile mutated SubPattern:", bool(p4.fullmatch("foo!")), bool(p4.fullmatch("foo")))

# Helper parity
print("_combine_flags:", cmp._combine_flags(re.U, re.I, 0), cmp._combine_flags(re.U | re.I, re.A, re.I))
print("_generate_overlap_table:", cmp._generate_overlap_table([1, 2, 1, 2, 3, 1, 2]))
print("_hex_code:", cmp._hex_code([0, 1, 16, 255, 65536]))
print("_simple:", cmp._simple(p.parse("a")), cmp._simple(p.parse("ab")), cmp._simple(p.parse("[a-z]")))
print("_bytes_to_codes:", cmp._bytes_to_codes(b"\x01\x00\x00\x00\x02\x00\x00\x00"))


# ===========================================================================
# 8. Deprecated sre_* aliases + issue #3973 reproducer
# ===========================================================================
print("== 8. sre_* deprecated aliases")
for mod_name in ("sre_constants", "sre_parse", "sre_compile"):
    sys.modules.pop(mod_name, None)

with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    import sre_compile
    import sre_constants
    import sre_parse

print("warnings:", [(x.category.__name__, str(x.message)) for x in w])
print(
    "sre_constants parity:",
    sre_constants.LITERAL is re._constants.LITERAL,
    sre_constants.MAXREPEAT is re._constants.MAXREPEAT,
    sre_constants.OPCODES is re._constants.OPCODES,
    sre_constants.error is re.error,
)
print(
    "sre_parse parity:",
    sre_parse.parse is re._parser.parse,
    sre_parse.SubPattern is re._parser.SubPattern,
    sre_parse.State is re._parser.State,
    sre_parse.Tokenizer is re._parser.Tokenizer,
    sre_parse.OPCODES is re._constants.OPCODES,
)
print(
    "sre_compile parity:",
    sre_compile.compile is re._compiler.compile,
    sre_compile.isstring is re._compiler.isstring,
    sre_compile.dis is re._compiler.dis,
    sre_compile._code is re._compiler._code,
)

# Exact issue #3973 reproducer
parsed = sre_parse.parse(r"(\d+)-([a-z]+)")
assert len(parsed) == 3
print("issue 3973 reproducer OK:", len(parsed), repr(parsed))
