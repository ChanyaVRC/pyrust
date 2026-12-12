# CPython 3.12.3 behavioral parity tests for issue #4116 (v13 Z10):
# FxBuildHasher pattern caches, strictly coherent compile_flags identity memo,
# and single-decode findall / split / literal-sub loops in re.
import contextlib
import io
import re


def show(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as exc:  # noqa: BLE001
        print(label, "!!", type(exc).__name__, exc)


# --------------------------------------------------------------------------- #
# 1. Cache identity, re.purge(), CACHE2 (>256) and CACHE (>512) eviction
# --------------------------------------------------------------------------- #
print("== cache identity & eviction")
re.purge()

p1 = re.compile(r"alpha_\d+")
p2 = re.compile(r"alpha_\d+")
print("same_before_purge:", p1 is p2)

# Distinct str objects with identical text must still hit the same cached Pattern.
s_a = "".join(["al", "pha_\\d+"])
s_b = "".join(["alpha", "_\\d+"])
p3 = re.compile(s_a)
p4 = re.compile(s_b)
print("equal_distinct_str_same_pattern:", p3 is p1, p4 is p1)

# Re-querying repeatedly exercises the fast identity memo.
for _ in range(8):
    assert re.compile(s_a) is p1
    assert re.compile(s_b) is p1
print("memo_repeat_ok:", True)

# re.purge() must invalidate CACHE, CACHE2, and the fast memo completely.
re.purge()
p5 = re.compile(r"alpha_\d+")
p6 = re.compile(r"alpha_\d+")
print("diff_after_purge:", p5 is not p1, "same_after_recompile:", p5 is p6)

# Fill past CACHE2 (256) but stay within CACHE (512): earliest entry is evicted
# from CACHE2 (and fast memo) yet must still hit CACHE and preserve identity.
re.purge()
base_pat = re.compile("evict_probe_0")
for i in range(1, 300):
    re.compile(f"evict_probe_{i}")
mid_pat = re.compile("evict_probe_0")
print("hit_cache_after_300:", mid_pat is base_pat)

# Fill past CACHE (512): oldest untouched entries must be evicted from CACHE.
re.purge()
early = [re.compile(f"cap_pat_{i}") for i in range(10)]
# Confirm early[0] is cached right now.
print("early0_cached_before_overflow:", re.compile("cap_pat_0") is early[0])
for i in range(10, 600):
    re.compile(f"cap_pat_{i}")
early0_after = re.compile("cap_pat_0")
print("early0_evicted_after_600:", early0_after is not early[0])
print("early0_recached:", re.compile("cap_pat_0") is early0_after)

# Module-level functions share the same cache and must stay coherent across purge.
re.purge()
print("mod_findall_before_purge:", re.findall(r"\d+", "a1b22c333"))
re.purge()
print("mod_findall_after_purge:", re.findall(r"\d+", "a1b22c333"))

# --------------------------------------------------------------------------- #
# 2. bytes vs str keys, flags separation, re.DEBUG non-caching
# --------------------------------------------------------------------------- #
print("== keys, flags, DEBUG")
re.purge()
p_str = re.compile("abc")
p_bytes = re.compile(b"abc")
p_str_i = re.compile("abc", re.I)
p_bytes_i = re.compile(b"abc", re.I)
print(
    "distinct_keys:",
    p_str is not p_bytes,
    p_str is not p_str_i,
    p_bytes is not p_bytes_i,
    p_str_i is not p_bytes_i,
    p_str == p_bytes,
    p_str == p_str_i,
)
print(
    "rehit_keys:",
    re.compile("abc") is p_str,
    re.compile(b"abc") is p_bytes,
    re.compile("abc", re.IGNORECASE) is p_str_i,
    re.compile(b"abc", re.IGNORECASE) is p_bytes_i,
)
print("findall_str_vs_bytes:", re.findall("abc", "xabcyABCz"), re.findall("abc", "xabcyABCz", re.I))
print("findall_bytes_flags:", re.findall(b"abc", b"xabcyABCz"), re.findall(b"abc", b"xabcyABCz", re.I))

# Interleaved multi-pattern loop (>4 patterns) to exercise fast memo rotation.
pats = [f"k{i}" for i in range(6)]
hits = [re.findall(p, "k0 k1 k2 k3 k4 k5 k2 k0") for p in pats]
hits2 = [re.findall(p, "k0 k1 k2 k3 k4 k5 k2 k0") for p in pats]
print("rotation_6_pats:", hits == hits2, hits)

# re.DEBUG must never be cached.
buf1 = io.StringIO()
with contextlib.redirect_stdout(buf1):
    d1 = re.compile(r"ab+", re.DEBUG)
buf2 = io.StringIO()
with contextlib.redirect_stdout(buf2):
    d2 = re.compile(r"ab+", re.DEBUG)
print(
    "debug_not_cached:",
    d1 is not d2,
    buf1.getvalue() == buf2.getvalue(),
    len(buf1.getvalue()) > 0,
    d1.findall("ab abb"),
    d2.findall("ab abb"),
)
buf3 = io.StringIO()
with contextlib.redirect_stdout(buf3):
    df = re.findall(r"ab+", "ab abb", re.DEBUG)
print("debug_findall:", df, len(buf3.getvalue()) > 0)

# Already-compiled patterns passed to module-level functions.
cp = re.compile(r"(\w+)=(\d+)")
print("mod_with_compiled_findall:", re.findall(cp, "a=1 b=22"))
print("mod_with_compiled_search:", re.search(cp, "a=1 b=22").groups())
print("mod_with_compiled_split:", re.split(re.compile(r"\s+"), "one   two\tthree"))
print("mod_with_compiled_sub:", re.sub(re.compile(r"\d+"), "#", "a1 b22"))
show("mod_compiled_with_flags", lambda: re.findall(cp, "a=1", re.I))

# --------------------------------------------------------------------------- #
# 3. str and bytes subclasses & bytes-like subjects/patterns
# --------------------------------------------------------------------------- #
print("== subclasses")


class MyStr(str):
    pass


class MyBytes(bytes):
    pass


ms_pat = MyStr("abc")
mb_pat = MyBytes(b"abc")
p_ms1 = re.compile(ms_pat)
p_ms2 = re.compile(ms_pat)
p_mb1 = re.compile(mb_pat)
p_mb2 = re.compile(mb_pat)
print(
    "subclass_pattern_not_confused:",
    p_ms1 is not p_str,
    type(p_ms1.pattern) is MyStr,
    p_mb1 is not p_bytes,
    type(p_mb1.pattern) is MyBytes,
    p_ms1.findall("abc abc"),
    p_mb1.findall(b"abc abc"),
)
# Ensure exact str/bytes cache is still intact after compiling subclasses.
print("exact_cache_intact:", re.compile("abc") is p_str, re.compile(b"abc") is p_bytes)

# Subclass subjects: full-subject slice must return exact str / bytes, not subclass!
s_exact = "hello"
s_sub = MyStr("hello")
b_exact = b"hello"
b_sub = MyBytes(b"hello")
ba_sub = bytearray(b"hello")
mv_sub = memoryview(b"hello")

fa_s_exact = re.findall(r".+", s_exact)
fa_s_sub = re.findall(r".+", s_sub)
fa_b_exact = re.findall(rb".+", b_exact)
fa_b_sub = re.findall(rb".+", b_sub)
fa_ba = re.findall(rb".+", ba_sub)
fa_mv = re.findall(rb".+", mv_sub)
print(
    "findall_full_types:",
    type(fa_s_exact[0]) is str,
    fa_s_exact[0] == "hello",
    type(fa_s_sub[0]) is str,
    fa_s_sub[0] == "hello",
    type(fa_b_exact[0]) is bytes,
    fa_b_exact[0] == b"hello",
    type(fa_b_sub[0]) is bytes,
    fa_b_sub[0] == b"hello",
    type(fa_ba[0]) is bytes,
    fa_ba[0] == b"hello",
    type(fa_mv[0]) is bytes,
    fa_mv[0] == b"hello",
)

# Subclass subjects in split / sub / subn (both matching and non-matching).
sp_sub_nomatch = re.split(r"zzz", s_sub)
sp_b_nomatch = re.split(rb"zzz", b_sub)
sub_exact_nomatch = re.sub(r"zzz", "X", s_exact)
sub_sub_nomatch = re.sub(r"zzz", "X", s_sub)
sub_b_exact_nomatch = re.sub(rb"zzz", b"X", b_exact)
sub_b_sub_nomatch = re.sub(rb"zzz", b"X", b_sub)
sub_ba_nomatch = re.sub(rb"zzz", b"X", ba_sub)
print(
    "nomatch_types:",
    type(sp_sub_nomatch[0]) is str,
    type(sp_b_nomatch[0]) is bytes,
    sub_exact_nomatch is s_exact,
    type(sub_sub_nomatch) is str,
    sub_sub_nomatch == "hello",
    sub_b_exact_nomatch is b_exact,
    type(sub_b_sub_nomatch) is bytes,
    sub_b_sub_nomatch == b"hello",
    type(sub_ba_nomatch) is bytes,
    sub_ba_nomatch == b"hello",
)
print(
    "subclass_match_ops:",
    re.split(r"l", s_sub),
    re.split(rb"l", b_sub),
    re.sub(r"l", "L", s_sub),
    re.subn(r"l", "L", s_sub, count=1),
    re.sub(rb"l", b"L", ba_sub),
    re.subn(rb"l", b"L", mv_sub, count=1),
)
# Subclass replacement literal
print("subclass_repl:", re.sub(r"l", MyStr("L"), "hello"), type(re.sub(r"l", MyStr("L"), "hello")) is str)
print("subclass_repl_b:", re.sub(rb"l", MyBytes(b"L"), b"hello"), type(re.sub(rb"l", MyBytes(b"L"), b"hello")) is bytes)
# Mismatched literal replacement type: succeeds if 0 matches, raises TypeError if >=1 match.
print("mismatch_repl_nomatch:", re.sub(r"zzz", b"X", "hello"))
show("mismatch_repl_match", lambda: re.sub(r"l", b"X", "hello"))
show("mismatch_repl_match_b", lambda: re.sub(rb"l", "X", b"hello"))

# --------------------------------------------------------------------------- #
# 4. Non-ASCII Unicode (BMP + astral emoji/CJK) with pos / endpos
# --------------------------------------------------------------------------- #
print("== non-ascii unicode")
uni = "あいう🚀日本語🎉えおcafé"
p_u0 = re.compile(r"[\w🚀🎉]+")
p_u1 = re.compile(r"([あ-お🚀🎉]+)")
p_u2 = re.compile(r"(.)(.)")
print("uni_findall_full:", p_u0.findall(uni), p_u1.findall(uni))
for pos, endpos in [
    (0, len(uni)),
    (0, 100),
    (2, 9),
    (3, 8),
    (4, 7),
    (-5, 6),
    (8, 3),
    (0, 0),
    (50, 60),
]:
    print(
        f"uni_slice({pos},{endpos}):",
        p_u0.findall(uni, pos, endpos),
        p_u2.findall(uni, pos, endpos),
        p_u0.search(uni, pos, endpos).span() if p_u0.search(uni, pos, endpos) else None,
        p_u0.match(uni, pos, endpos).span() if p_u0.match(uni, pos, endpos) else None,
    )
print("uni_split:", re.split(r"([🚀🎉])", uni))
print("uni_split_max1:", re.split(r"([🚀🎉])", uni, maxsplit=1))
print("uni_sub:", re.sub(r"[🚀🎉]", "★", uni))
print("uni_subn_1:", re.subn(r"[🚀🎉]", "★", uni, count=1))
print("uni_sub_backref:", re.sub(r"(🚀)(日本語)(🎉)", r"\3-\2-\1", uni))

# --------------------------------------------------------------------------- #
# 5. findall with 0, 1, 2, 3, and 4 capturing groups (including optional)
# --------------------------------------------------------------------------- #
print("== findall groups 0..4")
sample = "a1b2c3d4 a9c8 x"
print("grp0_str:", re.findall(r"[a-z]\d", sample))
print("grp1_str:", re.findall(r"([a-z])\d", sample))
print("grp1_opt_str:", re.findall(r"a(\d)?", "a1 a a2"))
print("grp2_str:", re.findall(r"([a-z])(\d)?", "a1 b c3"))
print("grp3_str:", re.findall(r"([a-z])(\d)?([a-z])?", "a1b c d4"))
print("grp4_str:", re.findall(r"([a-z])(\d)?([a-z])?(\d)?", "a1b2 c3 d"))
print("grp5_str:", re.findall(r"(a)(b)?(c)(d)?(e)", "abcde ace"))

sample_b = b"a1b2c3d4 a9c8 x"
print("grp0_bytes:", re.findall(rb"[a-z]\d", sample_b))
print("grp1_bytes:", re.findall(rb"([a-z])\d", sample_b))
print("grp1_opt_bytes:", re.findall(rb"a(\d)?", b"a1 a a2"))
print("grp2_bytes:", re.findall(rb"([a-z])(\d)?", b"a1 b c3"))
print("grp3_bytes:", re.findall(rb"([a-z])(\d)?([a-z])?", b"a1b c d4"))
print("grp4_bytes:", re.findall(rb"([a-z])(\d)?([a-z])?(\d)?", b"a1b2 c3 d"))
print("grp5_bytes:", re.findall(rb"(a)(b)?(c)(d)?(e)", b"abcde ace"))

# Non-ASCII with 0..4 groups and optional unmatched groups.
uni_grp = "あ1い🚀2う"
print("uni_grp0:", re.findall(r"[あい🚀]\d?", uni_grp))
print("uni_grp1:", re.findall(r"[あい🚀](\d)?", uni_grp))
print("uni_grp2:", re.findall(r"([あい🚀])(\d)?", uni_grp))
print("uni_grp3:", re.findall(r"([あい🚀])(\d)?([いう])?", uni_grp))
print("uni_grp4:", re.findall(r"([あい🚀])(\d)?([いう])?(\d)?", uni_grp))

# --------------------------------------------------------------------------- #
# 6. Zero-width / empty matches (must_advance) in findall, split, sub, subn
# --------------------------------------------------------------------------- #
print("== zero-width / must_advance")
print("zw_empty_str:", re.findall(r"", "ab"), re.findall(r"", ""))
print("zw_astar_str:", re.findall(r"a*", "aba"), re.findall(r"a*", "aa"))
print("zw_lookahead_str:", re.findall(r"(?=.)", "abc"))
print("zw_lookahead_grp:", re.findall(r"(?=(.))", "abc"))
print("zw_uni_empty:", re.findall(r"", "あ🚀"))
print("zw_bytes_empty:", re.findall(rb"", b"ab"), re.findall(rb"a*", b"aba"))

print("zw_split_empty:", re.split(r"", "ab"), re.split(r"", "あ🚀"))
print("zw_split_astar:", re.split(r"a*", "aba"))
print("zw_split_group_opt:", re.split(r"(,)|(;)", "a,b;c"))
print("zw_split_neg_max:", re.split(r",", "a,b,c", maxsplit=-1))
print("zw_split_bytes:", re.split(rb"a*", b"aba"), re.split(rb"(,)", b"a,b,c", maxsplit=1))

print("zw_sub_empty:", re.sub(r"", "-", "ab"), re.subn(r"", "-", "ab"))
print("zw_sub_astar:", re.sub(r"a*", "X", "aba"), re.subn(r"a*", "X", "aba"))
print("zw_sub_uni_empty:", re.sub(r"", "|", "あ🚀"))
print("zw_sub_bytes_empty:", re.sub(rb"", b"-", b"ab"), re.subn(rb"a*", b"X", b"aba"))
print("zw_sub_neg_count:", re.sub(r"a", "X", "aaa", count=-1), re.subn(r"a", "X", "aaa", count=-1))
print("zw_sub_count_1:", re.sub(r"", "-", "ab", count=1), re.subn(r"", "-", "ab", count=2))
print("zw_sub_callable:", re.sub(r"\d+", lambda m: str(int(m.group(0)) * 2), "x3y14z"))

# --------------------------------------------------------------------------- #
# 7. Keyword args & error parity
# --------------------------------------------------------------------------- #
print("== kwargs & errors")
print("kw_findall:", re.findall(string="a1b2", pattern=r"\d+"))
print("kw_split:", re.split(string="a,b,c", pattern=",", maxsplit=1))
print("kw_sub:", re.sub(string="a1b2", repl="X", pattern=r"\d+", count=1))
print("kw_search:", re.search(string="AbC", pattern="abc", flags=re.I).group(0))
show("err_str_pat_bytes_subj", lambda: re.findall("a", b"a"))
show("err_bytes_pat_str_subj", lambda: re.findall(b"a", "a"))
show("err_bad_pat_type", lambda: re.findall(123, "abc"))
show("err_bad_subj_type", lambda: re.findall("a", 123))
show("err_flags_overflow", lambda: re.compile("a", 1 << 40))
