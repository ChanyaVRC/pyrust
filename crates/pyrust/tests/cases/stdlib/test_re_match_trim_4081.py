# CPython 3.12.3 behavioral parity tests for issue #4081 (X12):
# trimming fixed per-call Match/Subject overhead in re/objects.rs and re/api.rs.
import copy
import gc
import importlib
import pickle
import re


def show(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as exc:  # noqa: BLE001
        print(label, "!!", type(exc).__name__, exc)


def snap(m):
    if m is None:
        return None
    return (
        m.group(0),
        m.groups(),
        m.span(),
        m.start(),
        m.end(),
        m.pos,
        m.endpos,
        m.regs,
        m.lastindex,
        m.lastgroup,
    )


# --------------------------------------------------------------------------- #
# 1. Non-ASCII subjects: lazy str_codepoint_len, char-index spans, pos/endpos
# --------------------------------------------------------------------------- #
print("== non-ascii")
nonascii_samples = [
    ("日本語", "あいう日本語えお🚀🎉"),
    (r"(?P<word>café)-(?P<emoji>🚀+)", "前café-🚀🚀後"),
    (r"(e\u0301)(\w+)", "αβe\u0301γδΩ"),
    (r"(\w+)", "こんにちは世界123"),
    (r"(a)?(b)?(c)?(d)?", "あいうbdえお"),
]
for pat_s, text in nonascii_samples:
    p = re.compile(pat_s)
    m = p.search(text)
    print("search:", pat_s, snap(m), m.groupdict() if m else None)
    # Also test accessing group/span WITHOUT touching m.endpos first, then endpos.
    m2 = re.search(pat_s, text)
    g0 = m2.group(0)
    sp = m2.span()
    ep = m2.endpos
    print("re.search:", g0, sp, ep, ep == len(text))

# Long non-ASCII subject exercising SWAR char counting and lazy codepoint len.
long_nonascii = "あ" * 300 + "KEY_4081" + "🚀" * 300
p_long = re.compile(r"(KEY)_(\d+)")
ml = p_long.search(long_nonascii)
print(
    "long_nonascii:",
    ml.group(0),
    ml.group(1, 2),
    ml.span(),
    ml.span(1),
    ml.span(2),
    ml.start(2),
    ml.end(2),
    ml.pos,
    ml.endpos,
    len(long_nonascii),
    ml.regs,
)

# Boundary pos / endpos combinations on non-ASCII string (char len 7, byte len 22).
s_uni = "あいう🚀えおか"
assert len(s_uni) == 7
p_any = re.compile(r"(.)")
p_empty = re.compile(r"")
for pos, endpos in [
    (0, 100),      # endpos >= byte_len
    (0, 15),       # char_len < endpos < byte_len
    (0, 7),        # endpos == char_len
    (0, 4),        # mid-string endpos
    (-10, 100),    # negative pos, huge endpos
    (-10, -5),     # both negative
    (0, 0),        # empty window at 0
    (3, 5),        # starts on 4-byte emoji
    (4, 7),        # starts after 4-byte emoji
    (5, 2),        # endpos < pos
    (100, 200),    # pos > len
    (100, 3),      # pos > len, endpos < len
]:
    print(
        f"bounds({pos},{endpos}):",
        snap(p_any.search(s_uni, pos, endpos)),
        snap(p_empty.search(s_uni, pos, endpos)),
        snap(p_empty.match(s_uni, pos, endpos)),
    )

# Lone surrogates (CESU-8 in pyrust): 1 codepoint each despite 3-byte encoding.
s_surr = "\ud800ab\udfffcd"
assert len(s_surr) == 6
m_surr = re.compile(r"(b).(c)").search(s_surr)
print(
    "surrogate:",
    m_surr.span(),
    m_surr.span(1),
    m_surr.span(2),
    m_surr.pos,
    m_surr.endpos,
    m_surr.regs,
    [ord(ch) for ch in m_surr.group(0)],
)
m_surr_pos = re.compile(r"(c)(d)").search(s_surr, 3, 6)
print("surrogate_pos:", m_surr_pos.span(), m_surr_pos.pos, m_surr_pos.endpos, m_surr_pos.groups())

# --------------------------------------------------------------------------- #
# 2. bytes / bytearray / memoryview subjects
# --------------------------------------------------------------------------- #
print("== bytes-like")
pb = re.compile(rb"(?P<head>[a-z]+)(\d+)")
for label, subj in [
    ("bytes", b"__abc42__"),
    ("bytearray", bytearray(b"__abc42__")),
    ("memoryview", memoryview(b"__abc42__")),
]:
    mb = pb.search(subj)
    print(
        label,
        mb.string is subj,
        type(mb.group(0)).__name__,
        mb.group(0),
        mb.group(1, "head", 2),
        mb.groups(),
        mb.groupdict(),
        mb.span(),
        mb.span("head"),
        mb.pos,
        mb.endpos,
        mb.regs,
    )
# Full-subject match on bytes vs bytearray/memoryview
mb_full_b = re.compile(rb"hello").fullmatch(b"hello")
ba_full = bytearray(b"hello")
mb_full_ba = re.compile(rb"hello").fullmatch(ba_full)
print(
    "bytes_full:",
    type(mb_full_b.group(0)).__name__,
    mb_full_b.group(0) == b"hello",
    type(mb_full_ba.group(0)).__name__,
    mb_full_ba.string is ba_full,
)
print("finditer_mv:", [m.group(0) for m in re.finditer(rb"\w+", memoryview(b"one two"))])

# --------------------------------------------------------------------------- #
# 3. str subclass subject (builtin_data_backing)
# --------------------------------------------------------------------------- #
print("== str subclass")


class MyStr(str):
    pass


for label, sub in [("ascii_sub", MyStr("alpha123")), ("nonascii_sub", MyStr("あalpha🚀"))]:
    m_full = re.compile(r".+").fullmatch(sub)
    m_part = re.compile(r"(alpha)").search(sub)
    print(
        label,
        m_full.string is sub,
        type(m_full.string) is MyStr,
        type(m_full.group(0)) is str,
        type(m_part.group(0)) is str,
        type(m_part.group(1)) is str,
        m_full.span(),
        m_full.endpos,
        m_part.span(),
        m_part.regs,
    )

# --------------------------------------------------------------------------- #
# 4. Match accessors, multi-arg group, custom __index__, re-entrant __index__
# --------------------------------------------------------------------------- #
print("== match accessors")
p_acc = re.compile(r"(?P<a_grp>foo)-(?P<b_grp>bar)(?:-(?P<c_grp>baz))?(?:-(?P<d_grp>qux))?")
m_acc = p_acc.search("xx foo-bar-qux yy")
print("m[0]:", m_acc[0], "m[1]:", m_acc[1], "m['b_grp']:", m_acc["b_grp"], "m[MyStr]:", m_acc[MyStr("a_grp")])
print("group():", m_acc.group(), "group(0):", m_acc.group(0), "group(False):", m_acc.group(False), "group(True):", m_acc.group(True))
print("group(2args):", m_acc.group(0, 1))
print("group(3args):", m_acc.group(0, 1, "b_grp"))
print("group(4args):", m_acc.group(0, 1, "b_grp", "c_grp"))
print("groups():", m_acc.groups())
print("groups(pos):", m_acc.groups("MISSING"))
print("groups(kw):", m_acc.groups(default="DEF"))
print("groupdict():", m_acc.groupdict())
print("groupdict(pos):", m_acc.groupdict("MISSING"))
print("groupdict(kw):", m_acc.groupdict(default="DEF"))
print("lastindex/lastgroup:", m_acc.lastindex, m_acc.lastgroup)
print("regs cached:", m_acc.regs is m_acc.regs, m_acc.regs)
print("expand:", m_acc.expand(r"\1/\g<b_grp>"), m_acc.expand(template=r"[\g<a_grp>]"))
print("repr:", repr(m_acc))

# Zero-group, 1-group, 2-group, 3-group, 4-group tuples
for gpat, gstr in [
    (r"ab", "ab"),
    (r"(a)b", "ab"),
    (r"(a)(b)", "ab"),
    (r"(a)(b)(c)", "abc"),
    (r"(a)(b)(c)(d)", "abcd"),
]:
    mg = re.match(gpat, gstr)
    print("tuple_shapes:", mg.groups(), mg.regs, mg.span())


class ReentrantIndex:
    def __init__(self, target, idx):
        self.target = target
        self.idx = idx
        self.seen = []

    def __index__(self):
        # Re-entrantly inspect the SAME Match object while match_group / match_span is active!
        self.seen.append((self.target.group(0), self.target.span(), self.target.regs))
        return self.idx


ri = ReentrantIndex(m_acc, 2)
print("reentrant group:", m_acc.group(ri), len(ri.seen))
print("reentrant span:", m_acc.span(ri), m_acc.start(ri), m_acc.end(ri), len(ri.seen))
print("reentrant getitem:", m_acc[ri], len(ri.seen))
print("reentrant multi:", m_acc.group(0, ri, "a_grp"), len(ri.seen))

# --------------------------------------------------------------------------- #
# 5. copy / deepcopy / pickle parity (#3797)
# --------------------------------------------------------------------------- #
print("== copy and pickle")
p_cp = re.compile(r"(a)(b)")
m_cp = p_cp.search("ab")
print("copy(p):", copy.copy(p_cp) is p_cp, "deepcopy(p):", copy.deepcopy(p_cp) is p_cp)
print("copy(m):", copy.copy(m_cp) is m_cp, "deepcopy(m):", copy.deepcopy(m_cp) is m_cp)
print("pickle(p):", pickle.loads(pickle.dumps(p_cp)) == p_cp)
for proto in range(pickle.HIGHEST_PROTOCOL + 1):
    show(f"pickle(m, {proto})", lambda proto=proto: pickle.dumps(m_cp, protocol=proto))
show("m.__copy__(1)", lambda: m_cp.__copy__(1))
show("m.__copy__(x=1)", lambda: m_cp.__copy__(x=1))
show("m.__deepcopy__()", lambda: m_cp.__deepcopy__())
show("m.__deepcopy__(1, 2)", lambda: m_cp.__deepcopy__(1, 2))

# --------------------------------------------------------------------------- #
# 6. re.purge() and Match surviving `del pat; gc.collect()`
# --------------------------------------------------------------------------- #
print("== purge and lifetime")
p_life = re.compile(r"(?P<tok>[a-z]+)(\d+)")
m_life = p_life.search("pre abc99 post")
re.purge()
m_after_purge = p_life.search("xyz12")
del p_life
gc.collect()
print(
    "after_del_gc:",
    m_life.group(0),
    m_life.group("tok", 2),
    m_life.span(),
    m_life.endpos,
    m_life.regs,
    m_life.re.pattern,
    m_life.re.search("def34").groups(),
    m_after_purge.groups(),
)

# --------------------------------------------------------------------------- #
# 7. finditer, SRE_Scanner, and sub/subn with re-entrant callable repl(m)
# --------------------------------------------------------------------------- #
print("== finditer scanner sub")
p_tok = re.compile(r"([a-zA-Zあ-ん]+)|(\d+)")
tok_text = "foo 123 あい 456 bar"
print(
    "finditer:",
    [(m.group(0), m.groups(), m.span(), m.lastindex) for m in p_tok.finditer(tok_text)],
)
print(
    "re.finditer:",
    [(m.group(0), m.span()) for m in re.finditer(r"(\w+)", "α β γ")],
)
print(
    "re.findall_2g:",
    re.findall(r"(\w+)=(\d+)", "a=1 b=2 c=3"),
    "re.findall_3g:",
    re.findall(r"(\w)(\w)(\w)", "abcdef"),
)

# SRE_Scanner
sc = re.compile(r"(\w+)|(\s+)").scanner("hi あ 42")
print("scanner.pattern:", sc.pattern.pattern)
sc_out = []
while True:
    ms = sc.match()
    if ms is None:
        break
    sc_out.append((ms.group(0), ms.span(), ms.lastindex))
print("scanner_out:", sc_out)

# Re-entrant sub with callable repl calling BOTH re.search AND same pat.search!
p_reent = re.compile(r"\[(\w+)\]")


def repl_reentrant(m):
    inner = m.group(1)
    # Re-enter the EXACT same compiled Pattern (exercises pat.pool re-entrancy)
    nested_same = p_reent.search("[" + inner.upper() + "]")
    # Also call module-level re.search inside repl
    nested_mod = re.search(r"(\d+)", inner)
    tag = nested_mod.group(1) if nested_mod else "none"
    return f"<{nested_same.group(1)}:{tag}:{m.start()}-{m.end()}>"


print("sub_reentrant:", p_reent.sub(repl_reentrant, "a [x1] b [yz] c [k99]"))
print("subn_reentrant:", re.subn(p_reent, repl_reentrant, "あ [x1] 🚀 [k2]", 1))
print("split_fast:", re.split(r"(,)", "a,b,c"), re.split(r",", "a,b,c", 1))

# --------------------------------------------------------------------------- #
# 8. importlib.reload(re) safety
# --------------------------------------------------------------------------- #
print("== reload")
p_pre = re.compile(r"(?P<k>\w+)")
m_pre = p_pre.search("hello")
M_pre = re.Match
importlib.reload(re)
m_pre_after = p_pre.search("world")
p_post = re.compile(r"(?P<k>\w+)")
m_post = p_post.search("again")
print(
    "reload:",
    M_pre is re.Match,
    type(m_pre) is M_pre,
    type(m_pre_after) is M_pre,
    isinstance(m_pre_after, re.Match),
    isinstance(m_post, re.Match),
    m_pre_after.group("k"),
    m_post.group("k"),
    re.search(r"\d+", "a123b").span(),
)

# --------------------------------------------------------------------------- #
# 9. Error wordings and validation order
# --------------------------------------------------------------------------- #
print("== errors")
p_err = re.compile(r"(?P<x>a)(b)")
m_err = p_err.search("ab")
for label, fn in [
    ("group(-1)", lambda: m_err.group(-1)),
    ("group(99)", lambda: m_err.group(99)),
    ("group('nope')", lambda: m_err.group("nope")),
    ("group(bigint)", lambda: m_err.group(10**30)),
    ("group(unhashable)", lambda: m_err.group([])),
    ("group(kw)", lambda: m_err.group(x=1)),
    ("group(0, kw)", lambda: m_err.group(0, x=1)),
    ("span(-1)", lambda: m_err.span(-1)),
    ("span('nope')", lambda: m_err.span("nope")),
    ("span(0, 1)", lambda: m_err.span(0, 1)),
    ("span(group=0)", lambda: m_err.span(group=0)),
    ("start(0, 1)", lambda: m_err.start(0, 1)),
    ("end(group=0)", lambda: m_err.end(group=0)),
    ("groups(1, 2)", lambda: m_err.groups(1, 2)),
    ("groups(foo=1)", lambda: m_err.groups(foo=1)),
    ("groupdict(1, 2)", lambda: m_err.groupdict(1, 2)),
    ("groupdict(foo=1)", lambda: m_err.groupdict(foo=1)),
    ("getitem('nope')", lambda: m_err["nope"]),
    ("getitem_arity", lambda: re.Match.__getitem__(m_err)),
    ("bad_recv_group", lambda: re.Match.group(object())),
    ("bad_recv_group_arg", lambda: re.Match.group(object(), 0)),
    ("bad_recv_group_kw", lambda: re.Match.group(object(), x=1)),
    ("bad_recv_span", lambda: re.Match.span(object())),
    ("bad_recv_start", lambda: re.Match.start(object(), 0)),
    ("bad_recv_end", lambda: re.Match.end(object(), x=1)),
    ("bad_recv_groups", lambda: re.Match.groups(object())),
    ("bad_recv_groupdict", lambda: re.Match.groupdict(object())),
    ("bad_recv_string", lambda: re.Match.string.__get__(object())),
    ("bad_recv_endpos", lambda: re.Match.endpos.__get__(object())),
    ("bad_recv_pat_search", lambda: re.Pattern.search(object(), "a")),
    ("bad_recv_pat_match", lambda: re.Pattern.match(object(), "a")),
    ("bad_recv_pat_fullmatch", lambda: re.Pattern.fullmatch(object(), "a")),
    ("pat_search_0", lambda: p_err.search()),
    ("pat_search_4", lambda: p_err.search("a", 0, 1, 2)),
    ("pat_search_kw", lambda: p_err.search("a", bad=1)),
    ("pat_search_order", lambda: p_err.search(123, "bad_pos")),
    ("pat_split_order", lambda: p_err.split(123, "bad")),
    ("pat_sub_order", lambda: p_err.sub("x", 123, "bad")),
    ("mod_search_1", lambda: re.search("a")),
    ("mod_search_4", lambda: re.search("a", "b", 0, 1)),
    ("mod_search_kw", lambda: re.search("a", "b", bad=1)),
    ("mod_search_compiled_flags", lambda: re.search(p_err, "ab", re.I)),
    ("mod_search_unhashable", lambda: re.search([], "ab")),
    ("mod_compile_0", lambda: re.compile()),
    ("mod_compile_3", lambda: re.compile("a", 0, 1)),
    ("mod_purge_arg", lambda: re.purge(1)),
]:
    show(label, fn)

try:
    re.Match.__getitem__(object(), 0)
except TypeError as exc:
    print("bad_recv_getitem:", "__getitem__" in str(exc), "re.Match" in str(exc))

