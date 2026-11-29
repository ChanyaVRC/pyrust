# CPython 3.12.3 parity for the native Rust `difflib` (issue #3532): the
# module / class surface, `SequenceMatcher` on str / bytes / lists / tuples /
# custom hashables (junk, autojunk and popular elements, hand-modified state,
# copies, subclass overrides), `get_close_matches`, the junk predicates,
# `Differ` / `ndiff` / `restore` (intraline markup, tabs, overrides,
# laziness), `unified_diff` / `context_diff` / `diff_bytes`, `_mdiff` and
# `HtmlDiff` (context, wrapping, tab size, escaping, templates), argument
# errors, exception chaining, and a deterministic differential sweep.

import copy
import difflib
from difflib import (
    Differ,
    HtmlDiff,
    IS_CHARACTER_JUNK,
    IS_LINE_JUNK,
    Match,
    SequenceMatcher,
    context_diff,
    diff_bytes,
    get_close_matches,
    ndiff,
    restore,
    unified_diff,
)


def show(label, f):
    try:
        print(label, f())
    except Exception as e:
        print(label, "->", type(e).__name__, e)


# --- Module / class surface ----------------------------------------------------
print("all:", difflib.__all__, type(difflib.__all__).__name__)
print("names:", [k for k in vars(difflib) if not (k.startswith("__") and k.endswith("__"))])
for cls in (SequenceMatcher, Differ, HtmlDiff):
    keys = [k for k in vars(cls) if k not in ("__dict__", "__weakref__")]
    print("class:", cls.__name__, cls.__qualname__, cls.__module__, keys)
    print("  doc:", cls.__doc__.splitlines()[1].strip())
print("aliases:", difflib._nlargest.__name__, difflib._namedtuple.__name__, difflib.GenericAlias.__name__)
print("module doc:", difflib.__doc__.splitlines()[1])
print("templates:", len(difflib._file_template), len(difflib._styles), len(difflib._table_template), len(difflib._legend))
print("template identity:", HtmlDiff._styles == difflib._styles, HtmlDiff._default_prefix)
print("method docs:", SequenceMatcher.ratio.__doc__.splitlines()[0])
print("  ", get_close_matches.__doc__.splitlines()[0], "|", ndiff.__doc__.splitlines()[1].strip())
print("Match:", Match.__name__, Match.__module__, Match.__doc__, Match._fields)
m = Match(1, 2, 3)
print("  ", m, m.a, m.b, m.size, tuple(m), m._asdict(), m._replace(size=9), isinstance(m, tuple))
print("GenericAlias:", SequenceMatcher[str], SequenceMatcher[int].__origin__ is SequenceMatcher,
      SequenceMatcher[list[int]].__args__)
print("generator types:", type(ndiff([], [])).__name__, type(unified_diff([], [])).__name__,
      type(restore([], 1)).__name__, type(SequenceMatcher().get_grouped_opcodes()).__name__,
      type(difflib._mdiff([], [])).__name__, type(diff_bytes(unified_diff, [], [])).__name__)

# --- SequenceMatcher on strings -------------------------------------------------
sm = SequenceMatcher(None, "abxcd", "abcd")
print("attrs:", list(vars(sm)))
print("blocks:", sm.get_matching_blocks())
print("b2j:", sm.b2j, sm.bjunk, sm.bpopular, sm.fullbcount)
print("ratios:", sm.ratio(), sm.quick_ratio(), sm.real_quick_ratio(), sm.fullbcount)
print("flm:", sm.find_longest_match(), sm.find_longest_match(1, 4, 0, 3), sm.find_longest_match(alo=2))
print("opcodes:", sm.get_opcodes())
g = sm.get_grouped_opcodes(0)
print("grouped n=0:", list(g), "| cached opcodes now:", sm.opcodes)
sm.set_seq1(sm.a)
print("same a keeps cache:", sm.matching_blocks is not None)
sm.set_seqs("qabxcd", "abycdf")
print("set_seqs:", sm.get_opcodes(), sm.ratio())
print("empty:", SequenceMatcher(None, "", "").ratio(), SequenceMatcher(None, "", "").get_opcodes(),
      list(SequenceMatcher(None, "", "").get_grouped_opcodes()))
print("one empty:", SequenceMatcher(None, "abc", "").get_opcodes(), SequenceMatcher(None, "", "abc").ratio())
print("disjoint:", SequenceMatcher(None, "abc", "xyz").get_matching_blocks())

sm = SequenceMatcher(lambda x: x == " ", "private Thread currentThread;", "private volatile Thread currentThread;")
print("junk space:", round(sm.ratio(), 3), sm.get_matching_blocks(), sm.bjunk, sm.get_opcodes())
sm = SequenceMatcher(IS_CHARACTER_JUNK, " abcd \t", "abcd abcd\t")
print("char junk:", sm.get_opcodes(), sorted(sm.bjunk), sm.find_longest_match(0, 7, 0, 10))
sm = SequenceMatcher(lambda x: x in "ab", "aabbccab", "abcabcab")
print("junk ab:", sm.get_matching_blocks(), sorted(sm.bjunk), sm.b2j)

# Popular elements (len(b) >= 200)
a = "x" * 300 + "abc"
b = "abc" + "x" * 300 + "q" * 5
for auto in (True, False):
    sm = SequenceMatcher(None, a, b, autojunk=auto)
    print("autojunk", auto, sorted(sm.bpopular), sm.get_matching_blocks()[:3], round(sm.ratio(), 5),
          round(sm.quick_ratio(), 5))
long_a = "a" * 205 + "b"
long_b = "a" * 205 + "c"
sm = SequenceMatcher(None, long_a, long_b)
print("popular a:", sorted(sm.bpopular), "a" in sm.b2j, sm.get_matching_blocks())
sm = SequenceMatcher(None, list(range(150)) * 2, list(range(150)) * 2 + [7] * 5)
print("popular ints:", sorted(sm.bpopular), len(sm.get_opcodes()), round(sm.ratio(), 6))
sm = SequenceMatcher(lambda x: x == 3, [3] * 250, [3] * 250)
print("junk vs popular:", sorted(sm.bjunk), sorted(sm.bpopular), sm.get_matching_blocks())

# --- Other sequence types ------------------------------------------------------------
print("ints:", SequenceMatcher(None, [1, 2, 3, 4, 5], [1, 2, 9, 4, 5, 6]).get_opcodes())
print("equal numbers:", SequenceMatcher(None, [1, 2, 3, 4], [1.0, 2, True, 4]).get_opcodes())
print("bytes:", SequenceMatcher(None, b"hello world", b"hallo welt").get_opcodes())
print("bytes b2j:", SequenceMatcher(None, b"", b"abca").b2j)
print("tuple vs str:", SequenceMatcher(None, (1, 2), "12").get_opcodes(),
      SequenceMatcher(None, ["a", "b"], "ab").get_opcodes(), SequenceMatcher(None, "ab", ["a", "b"]).get_opcodes())
print("tuples:", SequenceMatcher(None, [(1, 2), (3,)], [(3,), (1, 2)]).get_opcodes())
lines = ["one\n", "two\n", "three\n", "four\n"]
sm = SequenceMatcher(None, lines, ["zero\n"] + lines[:2] + ["tree\n", "four\n"])
print("lines:", sm.get_opcodes(), sm.b2j)
show("unhashable b", lambda: SequenceMatcher(None, "abc", [[1]]))
show("unhashable a", lambda: SequenceMatcher(None, [[1]], "abc").ratio())
show("None a", lambda: SequenceMatcher(None, None, "ab").ratio())
show("int a", lambda: SequenceMatcher(None, 5, "ab").ratio())
show("generator b", lambda: SequenceMatcher(None, "ab", (c for c in "ab")))


class Seq:
    def __init__(self, items):
        self.items = list(items)

    def __len__(self):
        return len(self.items)

    def __getitem__(self, i):
        return self.items[i]


class Key:
    def __init__(self, v):
        self.v = v

    def __hash__(self):
        return hash(self.v % 3)

    def __eq__(self, other):
        return isinstance(other, Key) and self.v % 3 == other.v % 3

    def __repr__(self):
        return f"K{self.v}"


show("custom seq", lambda: SequenceMatcher(None, Seq("abcd"), Seq("abxd")).get_opcodes())
show("range", lambda: SequenceMatcher(None, range(10), range(3, 12)).get_matching_blocks())
show("custom hash", lambda: SequenceMatcher(None, [Key(1), Key(2), Key(3)], [Key(4), Key(6), Key(5)]).get_opcodes())
show("custom b2j", lambda: SequenceMatcher(None, [Key(1), Key(2)], [Key(4), Key(7), Key(5)]).b2j)

# --- find_longest_match arguments ------------------------------------------------------
sm = SequenceMatcher(None, " abcd", "abcd abcd")
print("doc flm:", sm.find_longest_match(0, 5, 0, 9),
      SequenceMatcher(lambda x: x == " ", " abcd", "abcd abcd").find_longest_match(0, 5, 0, 9),
      SequenceMatcher(None, "ab", "c").find_longest_match(0, 2, 0, 1))
sm = SequenceMatcher(None, "abcabc", "xabcabx")
for args in [(-3, None, 0, None), (0, 10, 0, 3), (0, 6, 1.5, 5.5), (True, 6, 0, 7), (4, 2, 0, 7), (0, 6, 5, 2)]:
    show(f"flm{args}", lambda: sm.find_longest_match(*args))
show("flm float alo", lambda: sm.find_longest_match(0.5, 3))
show("flm kw", lambda: sm.find_longest_match(bhi=3, ahi=4))
show("flm extra", lambda: sm.find_longest_match(1, 2, 3, 4, 5))

# --- Hand-modified state, copies, mutation ------------------------------------------------
sm = SequenceMatcher(None, "abcd", "bcde")
print("before:", sm.ratio())
sm.a = "bcde"
show("stale cache", sm.ratio)
sm.matching_blocks = None
show("direct a", sm.ratio)
sm.b = "xbcdey"
sm.matching_blocks = None
show("direct b", lambda: (sm.get_matching_blocks(), sm.find_longest_match()))
sm.set_seq2("zzbcd")
del sm.b2j["d"]
sm.matching_blocks = None
show("del b2j", sm.get_matching_blocks)
sm.bjunk = {"b"}
sm.matching_blocks = None
show("bjunk set", sm.get_matching_blocks)
sm.bjunk = frozenset({"c"})
show("frozen bjunk", lambda: sm.find_longest_match(0, 4, 0, 5))

lst = ["a", "b", "c"]
sm = SequenceMatcher(None, ["x", "b", "c"], lst)
print("b list:", sm.get_opcodes())
lst[0] = "x"
sm.matching_blocks = sm.opcodes = None
show("mutated b", lambda: (sm.get_opcodes(), sm.b2j))
alst = ["q", "b"]
sm = SequenceMatcher(None, alst, ["q", "b", "c"])
print("a list:", sm.ratio())
alst.append("c")
sm.matching_blocks = None
show("mutated a", lambda: (sm.ratio(), sm.quick_ratio()))
sm.fullbcount = {"q": 5}
show("custom fullbcount", sm.quick_ratio)

sm = SequenceMatcher(lambda x: x == " ", "a b c d", "a  b c  d e")
c1 = copy.copy(sm)
c2 = copy.deepcopy(sm)
show("copies", lambda: (c1.ratio(), c1.get_opcodes(), c2.ratio(), c2.get_matching_blocks(), c2.quick_ratio()))


# --- Subclass overrides ------------------------------------------------------------------
class LoggingMatcher(SequenceMatcher):
    def find_longest_match(self, alo=0, ahi=None, blo=0, bhi=None):
        m = super().find_longest_match(alo, ahi, blo, bhi)
        print("  flm", alo, ahi, blo, bhi, "->", tuple(m))
        return m


print("override flm:", LoggingMatcher(None, "abcde", "abxde").get_matching_blocks())


class BlockMatcher(SequenceMatcher):
    def get_matching_blocks(self):
        return [(0, 0, 1), (2, 2, 1), (len(self.a), len(self.b), 0)]


bm = BlockMatcher(None, "abc", "axc")
print("override blocks:", bm.get_opcodes(), bm.ratio(), list(bm.get_grouped_opcodes(1)))


class ChainMatcher(SequenceMatcher):
    def _SequenceMatcher__chain_b(self):
        print("  chain_b for", self.b)
        super()._SequenceMatcher__chain_b()


print("override chain:", ChainMatcher(None, "ab", "ba").ratio())

# --- get_close_matches -----------------------------------------------------------------
print("close:", get_close_matches("appel", ["ape", "apple", "peach", "puppy"]))
words = ["while", "wheel", "whale", "wheels", "for", "with", "while", "else"]
print("close n/cutoff:", get_close_matches("wheel", words, n=2, cutoff=0.1),
      get_close_matches("wheel", words), get_close_matches("Apple", words))
print("close ties:", get_close_matches("ab", ["ba", "ab", "ac", "ca", "ab"], n=4, cutoff=0))
print("close lists:", get_close_matches(["a", "b"], [["a", "b"], ["a"], ["c"]]))
print("close tuple:", get_close_matches("abc", ("abd", "xbc", "abc"), n=5, cutoff=0.5))
for bad in [dict(n=0), dict(n=-1), dict(cutoff=-0.1), dict(cutoff=1.5), dict(n="x"), dict(cutoff="x")]:
    show(f"close {bad}", lambda: get_close_matches("a", ["a"], **bad))
show("close missing", lambda: get_close_matches("a"))

# --- Junk predicates -----------------------------------------------------------------
for line in ["\n", "   \n", "  #   \n", "#\n", "##\n", "# comment\n", "hello\n", "", " \t\f\r\n", "　# "]:
    print("line junk", repr(line), IS_LINE_JUNK(line))
print("line junk pat:", IS_LINE_JUNK("foo", lambda s: s if s == "foo" else None), IS_LINE_JUNK("x", lambda s: None))
for ch in [" ", "\t", "\n", "a", "", " \t", "\t "]:
    print("char junk", repr(ch), IS_CHARACTER_JUNK(ch))
print("char junk ws:", IS_CHARACTER_JUNK("x", "xy"), IS_CHARACTER_JUNK("z", "xy"), IS_CHARACTER_JUNK(3, [3]))
show("line junk bytes", lambda: IS_LINE_JUNK(b"\n"))
show("line junk int", lambda: IS_LINE_JUNK(3))
show("line junk pat None", lambda: IS_LINE_JUNK("x", None))
show("char junk int", lambda: IS_CHARACTER_JUNK(3))

# --- Differ / ndiff / restore -------------------------------------------------------------
text1 = [
    "  1. Beautiful is better than ugly.\n",
    "  2. Explicit is better than implicit.\n",
    "  3. Simple is better than complex.\n",
    "  4. Complex is better than complicated.\n",
]
text2 = [
    "  1. Beautiful is better than ugly.\n",
    "  3.   Simple is better than complex.\n",
    "  4. Complicated is better than complex.\n",
    "  5. Flat is better than nested.\n",
]
for line in Differ().compare(text1, text2):
    print("differ", repr(line))
delta = list(ndiff("one\ntwo\nthree\n".splitlines(True), "ore\ntree\nemu\n".splitlines(True)))
print("ndiff:", delta)
print("restore:", list(restore(delta, 1)), list(restore(delta, 2)))
for which in [3, "1", 2.0, "x", None, True, [1]]:
    show(f"restore {which!r}", lambda: list(restore(["  a\n", "- b\n", "+ c\n", "? x\n"], which)))
try:
    list(restore(delta, 0))
except ValueError as e:
    print("restore chain:", repr(e.__context__), e.__cause__, e.__suppress_context__)
show("restore nonstr", lambda: list(restore([[" ", " ", "a"], ("+", " ", "b")], 2)))

d = Differ()
print("tabs:", list(d.compare(["\tabcDefghiJkl\n", "x\n"], ["\tabcdefGhijkl\n", "y\n"])))
print("qformat:", list(d._qformat("\tabcDefghiJkl\n", "\tabcdefGhijkl\n", "  ^ ^  ^      ", "  ^ ^  ^      ")))
print("fancy:", list(d._fancy_replace(["abcDefghiJkl\n"], 0, 1, ["abcdefGhijkl\n"], 0, 1)))
print("fancy 2:", list(d._fancy_replace(["ab\n", "cd\n"], 0, 2, ["ab\n", "ce\n"], 0, 2)))
print("helper:", list(d._fancy_helper(["a"], 0, 1, [], 0, 0)), list(d._dump("?", "xyz", 0, 3)))
print("plain:", list(d._plain_replace(["a\n", "b\n"], 0, 2, ["c\n"], 0, 1)))
show("plain assert", lambda: list(d._plain_replace(["a"], 0, 0, ["b"], 0, 1)))
show("qformat nonstr", lambda: list(d._qformat(1, 2, "", "")))
print("compare str:", list(d.compare("abc", "abd")), list(ndiff("ab\ncd", "ab\nce")))
print("charjunk:", list(Differ(charjunk=IS_CHARACTER_JUNK).compare(["a b c\n"], ["a  b  x\n"])))
print("linejunk:", list(ndiff(["a\n", "\n", "b\n"], ["\n", "a\n", "b\n", "\n"], linejunk=IS_LINE_JUNK)))
print("identical sync:", list(ndiff(["x\n", "same\n", "y\n"], ["p\n", "same\n", "q\n"])))


def noisy_junk(x):
    print("  junk", repr(x))
    return False


gen = ndiff(["a\n", "bcd\n"], ["b\n", "bce\n"], linejunk=noisy_junk, charjunk=noisy_junk)
print("ndiff created (lazy)")
print("first:", next(gen))
print("rest:", list(gen))


class TagDiffer(Differ):
    def _dump(self, tag, x, lo, hi):
        for i in range(lo, hi):
            yield "<%s>%s" % (tag, x[i])

    def _qformat(self, aline, bline, atags, btags):
        yield f"Q[{aline.strip()}|{bline.strip()}|{atags}|{btags}]\n"


print("override differ:", list(TagDiffer().compare(["abcdefg\n", "zzz\n", "x\n"], ["abcdXfg\n", "yyy\n", "x\n"])))


class ListDiffer(Differ):
    def _fancy_replace(self, a, alo, ahi, b, blo, bhi):
        return [f"F[{alo}:{ahi}|{blo}:{bhi}]\n"]


print("override fancy:", list(ListDiffer().compare(["a\n", "b\n"], ["c\n", "b\n"])))

# --- Patched module globals --------------------------------------------------------------
calls = []


class LoudMatcher(SequenceMatcher):
    def set_seq1(self, a):
        calls.append(a if isinstance(a, str) else len(a))
        super().set_seq1(a)


original = difflib.SequenceMatcher
difflib.SequenceMatcher = LoudMatcher
try:
    show("patched close", lambda: get_close_matches("abc", ["abd", "xyz", "abc"]))
    show("patched ndiff", lambda: list(ndiff(["abc\n", "q\n"], ["abd\n", "q\n"])))
    show("patched unified", lambda: list(unified_diff(["a\n", "b\n"], ["a\n", "c\n"])))
finally:
    difflib.SequenceMatcher = original
print("patched calls:", calls)


class BadTagMatcher(SequenceMatcher):
    def get_opcodes(self):
        return [("equal", 0, 1, 0, 1), ("bogus", 1, 2, 1, 2)]


difflib.SequenceMatcher = BadTagMatcher
try:
    g = ndiff(["a\n", "b\n"], ["a\n", "c\n"])
    show("bad tag first", lambda: next(g))
    show("bad tag second", lambda: next(g))
finally:
    difflib.SequenceMatcher = original

# --- unified_diff / context_diff ---------------------------------------------------------
ua = "one two three four".split()
ub = "zero one tree four".split()
for line in unified_diff(ua, ub, "Original", "Current", "2005-01-26 23:30:50", "2010-04-02 10:20:52", lineterm=""):
    print("unified", repr(line))
ca = "one\ntwo\nthree\nfour\n".splitlines(True)
cb = "zero\none\ntree\nfour\n".splitlines(True)
for line in context_diff(ca, cb, "Original", "Current"):
    print("context", repr(line))
ga = [f"{i}\n" for i in range(1, 40)]
gb = ga[:]
gb[8:8] = ["i\n"]
gb[20] = "20x\n"
del gb[23:28]
gb[30] = "y\n"
for n in (0, 1, 3, 10):
    print("unified n", n, list(unified_diff(ga, gb, n=n)))
    print("context n", n, list(context_diff(ga, gb, n=n)))
print("identical:", list(unified_diff(["a\n"], ["a\n"])), list(context_diff([], [])))
print("insert only:", list(unified_diff([], ["a\n", "b\n"])), list(context_diff([], ["a\n"])))
print("delete only:", list(unified_diff(["a\n"], [])), list(context_diff(["a\n", "b\n"], [])))
print("dates:", list(unified_diff(["a"], ["b"], fromfiledate="d1", lineterm="")),
      list(context_diff(["a"], ["b"], tofiledate="d2", lineterm="")))
print("strings:", list(unified_diff("abc", "abd", lineterm="")))
print("negative n:", list(unified_diff(list("abcdefgh"), list("abXdefgY"), n=-1)))
print("huge n:", list(unified_diff(list("abcdefgh"), list("abXdefgY"), n=10**30)))
print("grouped:", list(SequenceMatcher(None, ga, gb).get_grouped_opcodes()))
print("grouped identical:", list(SequenceMatcher(None, ["a", "b"], ["a", "b"]).get_grouped_opcodes()))
lazy = unified_diff([b"x"], ["y"])
print("unified lazy:", type(lazy).__name__)
for label, f in [
    ("bytes lines", lambda: list(unified_diff([b"a\n"], [b"b\n"]))),
    ("mixed lines", lambda: list(context_diff(["a\n"], [b"b\n"]))),
    ("bytes name", lambda: list(context_diff(["a\n"], ["b\n"], fromfile=b"old"))),
    ("int date", lambda: list(context_diff(["a\n"], ["b\n"], tofiledate=1))),
    ("lazy raise", lambda: next(lazy)),
    ("missing", lambda: unified_diff([])),
    ("extra", lambda: context_diff([], [], "", "", "", "", 3, "\n", 1)),
]:
    show(label, f)
print("ranges:", [difflib._format_range_unified(s, e) for s, e in [(0, 0), (0, 1), (3, 5), (5, 5), (2, 9)]],
      [difflib._format_range_context(s, e) for s, e in [(0, 0), (0, 1), (3, 5), (5, 5), (2, 9)]])
print("helpers:", difflib._calculate_ratio(3, 0), difflib._calculate_ratio(3, 8), difflib._calculate_ratio(1.5, 4),
      repr(difflib._keep_original_ws("a\tb c", "  ^  ")))
show("check types", lambda: difflib._check_types(["a"], ["b"], "x", 1))
show("check types ok", lambda: difflib._check_types([], ["b"], "x"))

# --- diff_bytes -----------------------------------------------------------------------------
ba = [b"alpha\n", b"beta \xff\n", b"gamma\n"]
bb = [b"alpha\n", b"BETA \xfe\n", b"gamma\n"]
print("bytes unified:", list(diff_bytes(unified_diff, ba, bb, b"a.bin", b"b.bin", b"t1", b"t2")))
print("bytes context:", list(diff_bytes(context_diff, ba, bb, b"a.bin", b"b.bin", n=0)))
print("bytes lineterm:", list(diff_bytes(unified_diff, [b"a"], [b"b"], lineterm=b"")))
print("bytes custom dfunc:", list(diff_bytes(lambda *a: ["x\udcff", "y"], [b"a"], [b"b"])))
print("bytes bytearray:", list(diff_bytes(unified_diff, [bytearray(b"a\n")], [b"b\n"])))
try:
    list(diff_bytes(unified_diff, ["str"], [b"bytes"]))
except TypeError as e:
    print("bytes TypeError:", e, type(e.__cause__).__name__, e.__cause__ is e.__context__, e.__suppress_context__)
show("bytes str name", lambda: list(diff_bytes(unified_diff, [b"a"], [b"b"], fromfile="x")))
lazy = diff_bytes(unified_diff, ["str"], [b"x"])
print("bytes lazy:", type(lazy).__name__)

# --- _mdiff ------------------------------------------------------------------------------------
fa = ["a\n", "b\n", "c\n", "d\n", "e\n", "f\n", "g\n"]
fb = ["a\n", "B\n", "c\n", "e\n", "f\n", "x\n", "g\n", "h\n"]
for ctx in (None, 0, 1, 2):
    print("mdiff", ctx, list(difflib._mdiff(fa, fb, ctx)))
print("mdiff catch stop:", list(difflib._mdiff(["2"], ["3"], 1)))
print("mdiff intraline:", list(difflib._mdiff(["abcdef\n", "same\n"], ["abXdef\n", "same\n"])))
show("mdiff ctx -1", lambda: list(difflib._mdiff(["a\n"], ["b\n"], -1)))
show("mdiff ctx -3", lambda: list(difflib._mdiff(["a\n"], ["b\n"], -3)))
show("mdiff ctx float", lambda: list(difflib._mdiff(["a\n"], ["b\n"], 1.5)))

# --- HtmlDiff ------------------------------------------------------------------------------------
ha = ["line 1\n", "line\t2 <b>&\n", "line 3\n", "same\n", "same2\n", "\n", "tail\n"]
hb = ["line 1\n", "line  2 <i>&\n", "same\n", "same2\n", "added line that is quite long indeed\n", "\n", "tail!\n"]
print(HtmlDiff(tabsize=4, wrapcolumn=10).make_table(ha, hb, "from", "to"))
print(HtmlDiff(wrapcolumn=40).make_table(ha, hb, context=True, numlines=1))
print(HtmlDiff().make_table(ha, hb, context=True, numlines=0))
print(HtmlDiff(tabsize=2).make_table(ha, hb, fromdesc="<&>", todesc=""))
print(HtmlDiff().make_table([], []))
print(HtmlDiff().make_table(["a"], ["a"], context=True))
print(HtmlDiff(linejunk=IS_LINE_JUNK, charjunk=None).make_table(["x y\n", "\n"], ["x  y\n", "z\n"]))
page = HtmlDiff().make_file(ha, hb, "A", "B", context=True, numlines=2)
print("file head:", page[:200])
print("file tail:", page[-400:])
print("file ascii:", HtmlDiff().make_file(["café"], ["café €"], charset="ascii")[-900:-600])
show("html numlines -1", lambda: HtmlDiff().make_table(["a\n"], ["b\n"], context=True, numlines=-1))
show("html tabsize 0", lambda: HtmlDiff(tabsize=0).make_table(["\ta\n"], ["\tb\n"]))
show("html wrap str", lambda: HtmlDiff(wrapcolumn="x").make_table(["a" * 20], ["b"]))
show("html extra", lambda: HtmlDiff(1, 2, 3, 4, 5))
show("make_file kw", lambda: HtmlDiff().make_file([], [], charset="utf-8", bogus=1))
show("make_file pos charset", lambda: HtmlDiff().make_file([], [], "", "", False, 5, "utf-8"))


class CustomHtml(HtmlDiff):
    _styles = "STYLE"
    _legend = ""
    _table_template = "T[%(prefix)s|%(header_row)s|%(data_rows)s]"

    def _format_line(self, side, flag, linenum, text):
        return f"<{side}:{flag}:{linenum}:{text!r}>"


print("custom html:", CustomHtml().make_table(["a\n", "b\n"], ["a\n", "c\n"], "x", "y"))
print("custom file:", CustomHtml().make_file(["a"], ["b"], charset="ascii"))
h = HtmlDiff(wrapcolumn=5)
rows = []
h._split_line(rows, 1, "\0+abcdefghij\1kl")
print("split line:", rows)
print("wrapper:", list(h._line_wrapper([((1, "abcdefgh"), (1, "x"), True), (None, None, None)])))
h._make_prefix()
print("prefix:", h._prefix, HtmlDiff._default_prefix > 0)
print("collect:", h._collect_lines([((1, "a&b"), (2, "c"), False), (None, None, None)]))
print("format line:", h._format_line(0, True, 3, "a <b> &  "), h._format_line(1, False, ">", "x"))
print("convert flags:", h._convert_flags(["f1", "f2", "f3"], ["t1", "t2", "t3"], [False, True, False], False, 1))
print("convert empty:", h._convert_flags([], [], [], True, 5))
print("tab replace:", h._tab_newline_replace(["\ta b\n", "x\ty\r\n"], ["  \t\n"]))

# --- Generator protocol ----------------------------------------------------------------------
g = ndiff(["a\n"], ["b\n"])
print("gen:", iter(g) is g, type(g).__name__)
show("send fresh non-None", lambda: g.send(1))
show("send None", lambda: g.send(None))
show("send value", lambda: g.send(5))
show("close", g.close)
show("after close", lambda: next(g))
show("close again", g.close)
g = unified_diff(["a\n"], ["b\n"])
show("throw fresh", lambda: g.throw(ValueError("x")))
show("after throw", lambda: list(g))
g = context_diff(["a\n"], ["b\n"])
next(g)
show("throw started", lambda: g.throw(KeyError))
show("after", lambda: list(g))
g = SequenceMatcher(None, "abc", "abd").get_grouped_opcodes()
show("grouped close", lambda: (g.close(), list(g)))
g = Differ()._dump("+", ["x", "y"], 0, 2)
show("dump close", lambda: (next(g), g.close(), list(g)))


def close_while_running():
    gen = ndiff(["a\n"], ["b\n"], linejunk=lambda x: gen.close())
    return next(gen)


show("close while running", close_while_running)

# --- Argument errors ---------------------------------------------------------------------
for label, f in [
    ("sm noargs", lambda: SequenceMatcher().ratio()),
    ("sm extra", lambda: SequenceMatcher(None, "a", "b", True, 5)),
    ("sm kw", lambda: SequenceMatcher(bogus=1)),
    ("sm dup", lambda: SequenceMatcher(None, isjunk=None)),
    ("ratio extra", lambda: SequenceMatcher().ratio(1)),
    ("set_seq1 missing", lambda: SequenceMatcher().set_seq1()),
    ("ndiff missing", lambda: ndiff()),
    ("restore missing", lambda: restore([])),
    ("Differ extra", lambda: Differ(1, 2, 3)),
    ("dump missing", lambda: Differ()._dump("a")),
    ("grouped extra", lambda: SequenceMatcher().get_grouped_opcodes(1, 2)),
]:
    show(label, f)

# --- Deterministic differential sweep -------------------------------------------------------
state = 12345


def rnd(n):
    global state
    state = (state * 6364136223846793005 + 1442695040888963407) % (1 << 64)
    return (state >> 33) % n


ALPHA = "ab c\tdX#\n"
WORDS = ["foo\n", "bar\n", "baz\n", "\n", "  #\n", "foo bar\n", "\tx\n", "same\n"]


def rstr(maxlen, alpha=ALPHA):
    return "".join(alpha[rnd(len(alpha))] for _ in range(rnd(maxlen + 1)))


def rlines(maxn):
    out = []
    for _ in range(rnd(maxn + 1)):
        out.append(WORDS[rnd(len(WORDS))] if rnd(2) else rstr(10) + "\n")
    return out


def mutate(lines):
    out = list(lines)
    for _ in range(rnd(4)):
        op = rnd(3)
        if op == 0 and out:
            del out[rnd(len(out))]
        elif op == 1:
            out.insert(rnd(len(out) + 1), WORDS[rnd(len(WORDS))])
        elif out:
            i = rnd(len(out))
            p = rnd(len(out[i]) + 1)
            out[i] = out[i][:p] + ALPHA[rnd(len(ALPHA))] + out[i][p:]
    return out


for case in range(120):
    kind = case % 6
    if kind == 0:
        a, b = rstr(25), rstr(25)
        sm = SequenceMatcher([None, IS_CHARACTER_JUNK][rnd(2)], a, b)
        show("sweep sm", lambda: (sm.get_opcodes(), sm.ratio(), sm.quick_ratio(), list(sm.get_grouped_opcodes(rnd(3)))))
    elif kind == 1:
        a = rlines(7)
        b = mutate(a)
        show("sweep ndiff", lambda: list(ndiff(a, b)))
    elif kind == 2:
        a = rlines(9)
        b = mutate(a)
        show("sweep unified", lambda: list(unified_diff(a, b, n=rnd(4))))
        show("sweep context", lambda: list(context_diff(a, b, n=rnd(4))))
    elif kind == 3:
        word = rstr(5, "abcde")
        poss = [rstr(6, "abcde") for _ in range(rnd(10))]
        show("sweep close", lambda: get_close_matches(word, poss, n=1 + rnd(3), cutoff=rnd(8) / 10))
    elif kind == 4:
        a = rlines(5)
        b = mutate(a)
        show("sweep html", lambda: HtmlDiff(wrapcolumn=[None, 8][rnd(2)]).make_table(a, b, context=bool(rnd(2)), numlines=rnd(3)))
    else:
        n = 200 + rnd(60)
        a = [rnd(5) for _ in range(n)]
        b = [rnd(5) if rnd(6) else 9 for _ in range(n + rnd(9))]
        sm = SequenceMatcher(None, a, b, autojunk=bool(rnd(2)))
        show("sweep popular", lambda: (sorted(sm.bpopular), sm.get_matching_blocks()[:5], round(sm.ratio(), 12)))
print("final prefix counter:", HtmlDiff._default_prefix)
