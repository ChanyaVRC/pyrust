"""Builtin-subclass fast-lane behavioral invariance matrix (T3, #4258).

Exact-primitive fast lanes (str split/join, PyKey::Str hash/eq, SmallBytes, list
len(), `d[k] = d.get(k, 0) + 1`, BytesIO/StringIO seek/tell/readinto, numeric
fold sinks, exact-type compares/subscripts) must deoptimize for subclasses that
override dunders/methods, both cold and after warming on exact primitives.
Return values, exact types and per-method call counts must match CPython 3.12.
Hash values and set iteration order are never printed.
"""

import io
import operator

C = {}

def bump(k):
    C[k] = C.get(k, 0) + 1

def show(label, v):
    print(label, repr(v), type(v).__name__)

def sec(title, fn):
    C.clear()
    try:
        fn()
    except Exception as e:  # noqa: BLE001
        print(title, "EXC", type(e).__name__, e)
    print(title, "calls", sorted(C.items()))
    C.clear()

# 01: str subclass with custom __hash__/__eq__ as dict keys (PyKey::Str lane)
class HS(str):
    def __hash__(self): bump("hs.hash"); return str.__hash__(self)
    def __eq__(self, o): bump("hs.eq"); return str.__eq__(self, o)

def s01():
    d = {}
    d[HS("a")] = 1
    d[HS("a")] = 2
    d["a"] = 3
    d[HS("b")] = 4
    show("cold", (list(d.items()), len(d), [type(k).__name__ for k in d]))
    show("cold-get", (d.get("a"), d.get(HS("b")), d[HS("a")], HS("z") in d))
    wd = {}
    for i in range(2000):
        k = "w%d" % (i % 50)
        wd[k] = wd.get(k, 0) + 1
    C.clear()
    for i in range(1500):
        k = "w%d" % (i % 50)
        if i % 5 == 3:
            k = HS(k)
        wd[k] = wd.get(k, 0) + 1
    show("warm-mixed", (sum(wd.values()), len(wd), sorted(wd.items())[:3], {type(k).__name__ for k in wd}))
    del wd[HS("w3")]
    show("pop", (wd.pop(HS("w4")), HS("w4") in wd, len(wd)))

# 02: str subclass as set elements / membership
def s02():
    s = {HS("x"), HS("y"), "x"}
    show("cold-set", (len(s), sorted(s), HS("x") in s, "y" in s, "q" in s))
    base = {"e%d" % i for i in range(40)}
    n = 0
    for i in range(1200):
        n += "e%d" % (i % 60) in base
    C.clear()
    for i in range(1200):
        k = "e%d" % (i % 60)
        if i % 4 == 1:
            k = HS(k)
        n += k in base
    show("warm-mixed-in", n)
    fs = frozenset(HS("f%d" % i) for i in range(5))
    show("frozen", (len(fs), HS("f3") in fs, "f3" in fs, sorted(map(str, fs))))
    show("setops", (sorted({HS("a"), "b"} & {"a", "c"}), sorted({"a"} | {HS("b")})))

# 03: str subclass overriding __str__/__len__/split/join
class SS(str):
    def __str__(self): bump("ss.str"); return "STR"
    def __len__(self): bump("ss.len"); return 42
    def split(self, *a, **k): bump("ss.split"); return ["custom"]
    def join(self, it): bump("ss.join"); return "J"

def s03():
    s = SS("a b")
    show("len", len(s))
    show("str", str(s))
    show("fmt", "%s|%r|{}".format(s) + f"{s}")
    show("split", s.split())
    show("join", SS(",").join(["a", "b"]))
    show("exact-split", str.split(s))
    show("exact-join", str.join(SS(","), ["a", "b"]))
    show("sep-sub", "a b c".split(SS(" ")))
    show("items-sub", "-".join([SS("x"), SS("y")]))
    parts = "a b c d".split()
    tot = 0
    for i in range(1500):
        tot += len("a b c d".split()) + len(",".join(parts))
    C.clear()
    out = []
    for i in range(1500):
        t = SS("a b c d") if i % 5 == 0 else "a b c d"
        sep = SS(",") if i % 7 == 0 else ","
        ps = t.split()
        out.append((type(ps).__name__, len(ps), sep.join(parts)))
    show("warm-mixed", (tot, len(out), sorted(set(out))))

# 04: bytes subclass: SmallBytes (<=16 bytes) and heap bytes
class HB(bytes):
    def __hash__(self): bump("hb.hash"); return bytes.__hash__(self)
    def __eq__(self, o): bump("hb.eq"); return bytes.__eq__(self, o)
    def __len__(self): bump("hb.len"); return 99
    def __getitem__(self, i): bump("hb.getitem"); return 7

def s04():
    for tag, raw in (("small", b"abc"), ("heap", bytes(range(40)) * 3)):
        h = HB(raw)
        show(tag + "-len", (len(h), len(raw)))
        show(tag + "-idx", (h[0], raw[0], h[-1]))
        show(tag + "-iter", list(h)[:4])
        show(tag + "-eq", (h == raw, raw == h, h != raw, HB(raw) == HB(raw)))
        d = {raw: 1}
        d[h] = 2
        show(tag + "-dict", (len(d), d[h], d[raw], type(list(d)[0]).__name__))
        show(tag + "-cat", (type(raw + h).__name__, len(h + raw), h * 2 == raw * 2, bytes(h) == raw))
        show(tag + "-join", (len(b"-".join([h, raw])), len(h.join([b"1", b"2"])), h.hex()[:6]))
    show("slice", (HB(b"abcdef")[1:3], HB(b"abcdef").upper(), HB(b"x") in {b"x"}))
    sm = [b"k%d" % i for i in range(20)]
    d = {k: len(k) for k in sm}
    n = 0
    for i in range(1500):
        n += d[sm[i % 20]] + len(sm[i % 20]) + sm[i % 20][1]
    C.clear()
    m = 0
    for i in range(1500):
        k = sm[i % 20]
        if i % 6 == 2:
            k = HB(k)
        m += d[k] + len(k) + k[1]
    show("warm-mixed", (n, m))

# 05: int subclass in sum/min/max/range/tight loops
class NI(int):
    def __add__(self, o): bump("ni.add"); return int.__add__(self, o)
    def __radd__(self, o): bump("ni.radd"); return int.__radd__(self, o)
    def __lt__(self, o): bump("ni.lt"); return int.__lt__(self, o)
    def __gt__(self, o): bump("ni.gt"); return int.__gt__(self, o)
    def __eq__(self, o): bump("ni.eq"); return int.__eq__(self, o)
    def __hash__(self): bump("ni.hash"); return int.__hash__(self)
    def __index__(self): bump("ni.index"); return 2

def s05():
    show("sum", (sum([NI(1), 2, NI(3)]), sum([NI(5)]), sum([1, 2, NI(3), 4], NI(10))))
    show("minmax", (min(NI(3), 2, NI(1)), max([NI(3), 9, NI(7)]), max(NI(4), NI(4))))
    show("range", (list(range(NI(3))), list(range(NI(1), NI(6), NI(2)))))
    show("index", ([10, 20, 30, 40][NI(3)], "abcd"[NI(1)], operator.index(NI(5))))
    show("ops", (NI(2) + 3, 3 + NI(2), NI(2) * 3, NI(7) // 2, NI(2) < 3, 1 > NI(5)))
    show("eqhash", (NI(4) == 4, 4 == NI(4), {NI(4): "v"}[4], 4 in {NI(4)}))
    exact = list(range(300))
    for _ in range(3):
        sum(exact), min(exact), max(exact)
    C.clear()
    mixed = [NI(x) if x % 50 == 7 else x for x in range(300)]
    acc = 0
    for x in mixed:
        acc += x
    show("mixed-fold", (sum(mixed), min(mixed), max(mixed), acc, type(acc).__name__))
    acc2 = 0
    for i in range(1500):
        v = NI(i) if i % 100 == 3 else i
        acc2 = acc2 + v if i % 2 else v + acc2
    show("mixed-loop", acc2)

# 06: float subclass
class NF(float):
    def __add__(self, o): bump("nf.add"); return float.__add__(self, o)
    def __radd__(self, o): bump("nf.radd"); return float.__radd__(self, o)
    def __lt__(self, o): bump("nf.lt"); return float.__lt__(self, o)
    def __gt__(self, o): bump("nf.gt"); return float.__gt__(self, o)
    def __eq__(self, o): bump("nf.eq"); return float.__eq__(self, o)
    def __hash__(self): bump("nf.hash"); return float.__hash__(self)
    def __float__(self): bump("nf.float"); return 100.0

def s06():
    show("sum", (sum([NF(1.5), 2.5, NF(3.0)]), sum([1.0, NF(2.0)]), sum([NF(0.5)], 1.0)))
    show("minmax", (min(NF(3.5), 2.0, NF(1.25)), max([NF(3.5), 9.0, NF(7.0)])))
    show("float()", (float(NF(2.5)), float(2.5), NF(2.5) + 1, 1 + NF(2.5)))
    show("cmp", (NF(1.5) < 2.0, 2.0 < NF(1.5), NF(2.0) == 2.0, 2.0 == NF(2.0)))
    show("dict", ({NF(2.0): "a"}[2.0], {2.0: "b"}[NF(2.0)], 2 in {NF(2.0)}))
    exact = [i * 0.5 for i in range(300)]
    for _ in range(3):
        sum(exact), min(exact), max(exact)
    C.clear()
    mixed = [NF(x) if i % 40 == 5 else x for i, x in enumerate(exact)]
    acc = 0.0
    for x in mixed:
        acc += x
    show("mixed", (sum(mixed), min(mixed), max(mixed), acc, type(acc).__name__))

# 07: list subclass with __len__/__iter__/__getitem__/__eq__
class LL(list):
    def __len__(self): bump("ll.len"); return 3
    def __iter__(self): bump("ll.iter"); return iter([10, 20, 30])
    def __getitem__(self, i): bump("ll.getitem"); return ("gi", i)
    def __eq__(self, o): bump("ll.eq"); return "EQ"

def s07():
    ll = LL([1, 2, 3, 4, 5])
    show("len", len(ll))
    show("iter", [x for x in ll])
    a, b, c = ll
    show("unpack", (a, b, c))
    show("sum", (sum(ll), max(ll), min(ll)))
    show("sorted", (sorted(ll), sorted(ll, reverse=True), list(ll), tuple(ll), [*ll]))
    show("getitem", (ll[1], ll[0:2], ll[-1]))
    show("eq", (ll == [1], [1] == ll, ll == ll, ll != [1]))
    show("raw", (3 in ll, ",".join(map(str, list.__iter__(ll))), list.__len__(ll)))
    show("zip", (list(zip(ll, "xyz")), list(enumerate(ll))))
    show("call", (lambda *a: a)(*ll))
    ex = [1, 2, 3]
    n = 0
    for i in range(1500):
        n += len(ex) + sum(ex)
        for v in ex:
            n += v
    C.clear()
    m = 0
    for i in range(1500):
        x = LL(ex) if i % 100 == 4 else ex
        m += len(x) + sum(x)
        for v in x:
            m += v
        p, q, r = x
        m += p + q + r
    show("warm-mixed", (n, m))

# 08: tuple subclass
class TT(tuple):
    def __len__(self): bump("tt.len"); return 2
    def __iter__(self): bump("tt.iter"); return iter((7, 8))
    def __getitem__(self, i): bump("tt.getitem"); return ("tg", i)
    def __eq__(self, o): bump("tt.eq"); return "EQ"
    __hash__ = tuple.__hash__

def s08():
    t = TT((1, 2, 3, 4))
    show("len", len(t))
    show("iter", [x for x in t])
    a, b = t
    show("unpack", (a, b))
    show("fold", (sum(t), sorted(t), max(t), list(t), tuple(t), (*t, 0)))
    show("getitem", (t[0], t[1:3]))
    show("eq", (t == (1,), (1,) == t, t != (1,)))
    show("raw", (3 in t, tuple.__len__(t), tuple.__getitem__(t, 3), (lambda *a: a)(*t)))
    ex = (1, 2, 3)
    n = 0
    for i in range(1500):
        n += len(ex) + sum(ex)
        for v in ex:
            n += v
    C.clear()
    m = 0
    for i in range(1500):
        x = TT(ex) if i % 100 == 4 else ex
        m += len(x) + sum(x)
        for v in x:
            m += v
        m += x[0] if isinstance(x[0], int) else 0
    show("warm-mixed", (n, m))

# 09: dict subclass in `d[k] = d.get(k, 0) + 1` (DictGetAddStore)
class GetD(dict):
    def get(self, k, d=None): bump("gd.get"); return dict.get(self, k, d) + 1000

class SetD(dict):
    def __setitem__(self, k, v): bump("sd.set"); dict.__setitem__(self, k, v * 2)

class MissD(dict):
    def __missing__(self, k): bump("md.missing"); return -5
    def __getitem__(self, k): bump("md.getitem"); return dict.__getitem__(self, k)

class ContD(dict):
    def __contains__(self, k): bump("cd.contains"); return k == "magic"
    def __len__(self): bump("cd.len"); return 77

def count_words(d, words):
    for w in words:
        d[w] = d.get(w, 0) + 1
    return d

def s09():
    words = ["a", "b", "a", "c", "b", "a"]
    for cls in (GetD, SetD):
        show(cls.__name__ + "-cold", dict(count_words(cls(), words)))
        C.clear()
    wl = ["w%d" % (i % 30) for i in range(2000)]
    show("warm-exact", sorted(count_words({}, wl).items())[:3])
    C.clear()
    for cls in (GetD, SetD, dict, GetD):
        r = count_words(cls(), wl[:600])
        show("mixed-" + cls.__name__, (sum(r.values()), type(r).__name__, len(r)))
    md = MissD({"k": 1})
    show("missing", (md["k"], md["zz"], md.get("zz"), "zz" in md))
    md["c"] = 0
    for i in range(300):
        md["c"] += 1
    show("missing-aug", (md["c"], len(md)))
    cd = ContD({"a": 1, "b": 2})
    show("contains", ("a" in cd, "magic" in cd, "a" not in cd, len(cd), len(dict(cd)), list(cd)))
    exact_in = 0
    ex = {"a": 1}
    for i in range(1500):
        exact_in += ("a" in ex) + len(ex)
    C.clear()
    acc = 0
    for i in range(1500):
        x = cd if i % 50 == 1 else ex
        acc += ("a" in x) + len(x)
    show("warm-contains-len", (exact_in, acc))

# 10: set subclass with __contains__/__iter__/__len__
class CS(set):
    def __contains__(self, x): bump("cs.contains"); return x == "magic" or set.__contains__(self, x)
    def __iter__(self): bump("cs.iter"); return iter(sorted(set.__iter__(self)))
    def __len__(self): bump("cs.len"); return 7

def s10():
    s = CS({3, 1, 2})
    show("in", (1 in s, "magic" in s, 9 in s, 1 not in s))
    show("len", len(s))
    show("iter", ([x for x in s], list(s), sorted(s), sum(s), max(s)))
    show("copy-ops", [sorted(x) for x in (s | {9}, s & {1}, s.copy(), s.union([5]), {0} | s)])
    show("copy-types", [type(x).__name__ for x in (s | {9}, s.copy(), s.union([5]), s & {1})])
    show("ctor", (sorted(set(s)), sorted(frozenset(s)), s == {1, 2, 3}, {1, 2, 3} == s))
    show("raw", (set.__len__(s), sorted(set.__iter__(s)), s.issubset({1, 2, 3, 4})))
    ex = {1, 2, 3}
    n = 0
    for i in range(1500):
        n += (i % 5 in ex) + len(ex)
    C.clear()
    m = 0
    for i in range(1500):
        x = s if i % 100 == 3 else ex
        m += (i % 5 in x) + len(x)
    show("warm-mixed", (n, m))

# 11: BytesIO subclass seek/tell/read/readinto/write
class BI(io.BytesIO):
    def seek(self, *a): bump("bi.seek"); return super().seek(*a)
    def tell(self): bump("bi.tell"); return super().tell() + 1000
    def read(self, n=-1): bump("bi.read"); return super().read(n)
    def readinto(self, b): bump("bi.readinto"); return super().readinto(b) + 100
    def write(self, b): bump("bi.write"); return super().write(b)

def drive_bio(b, rounds):
    acc = []
    buf = bytearray(4)
    for i in range(rounds):
        b.seek(i % 3)
        r = b.readinto(buf)
        acc.append((b.tell(), r, bytes(buf)))
    return acc[-1], len(acc), sum(a[0] + a[1] for a in acc)

def s11():
    for cls in (io.BytesIO, BI):
        b = cls(b"0123456789")
        show(cls.__name__ + "-cold", drive_bio(b, 5))
        show(cls.__name__ + "-rw", (b.seek(0, 2), b.write(b"xy"), b.tell(), b.getvalue(), b.seek(1), b.read(3), b.read()))
        show(cls.__name__ + "-misc", (b.readline(), list(b), b.tell(), b.getbuffer().nbytes))
    C.clear()
    ex = io.BytesIO(b"0123456789")
    drive_bio(ex, 2000)
    C.clear()
    tot = 0
    for i in range(1000):
        x = BI(b"0123456789") if i % 100 == 7 else ex
        tot += drive_bio(x, 2)[2]
    show("warm-mixed", tot)
    w = BI()
    for i in range(30):
        w.write(b"ab")
    show("writes", (w.getvalue(), w.tell()))

# 12: StringIO subclass
class SI(io.StringIO):
    def seek(self, *a): bump("si.seek"); return super().seek(*a)
    def tell(self): bump("si.tell"); return super().tell() + 1000
    def read(self, n=-1): bump("si.read"); return super().read(n).upper()
    def write(self, s): bump("si.write"); return super().write(s) + 1

    def readline(self, *a):
        bump("si.readline")
        line = super().readline(*a)
        return line + "!" if line else line

def drive_sio(s, rounds):
    acc = []
    for i in range(rounds):
        s.seek(i % 3)
        acc.append((s.tell(), s.read(4)))
    return acc[-1], len(acc), sum(a[0] for a in acc)

def s12():
    for cls in (io.StringIO, SI):
        s = cls("hello\nworld\n")
        show(cls.__name__ + "-cold", drive_sio(s, 5))
        show(cls.__name__ + "-rw", (s.seek(0, 2), s.write("ab"), s.tell(), s.getvalue()))
        s.seek(0)
        show(cls.__name__ + "-iter", (s.readline(), list(s), s.tell()))
    w = SI()
    print("p1", "p2", sep="-", file=w)
    show("print", (w.getvalue(), w.tell()))
    C.clear()
    ex = io.StringIO("abcdefghij")
    drive_sio(ex, 2000)
    C.clear()
    tot = 0
    for i in range(1000):
        x = SI("abcdefghij") if i % 100 == 7 else ex
        tot += drive_sio(x, 2)[2]
    show("warm-mixed", tot)

# 13: warmed lanes, then fresh subclass instances through the same code objects
def lane_len(x): return len(x)
def lane_join(sep, parts): return sep.join(parts)
def lane_split(s): return s.split()
def lane_sub(x, i): return x[i]
def lane_cmp(a, b): return (a < b, a == b, a > b)
def lane_fold(it): return (sum(it), min(it), max(it))

def s13():
    for _ in range(600):
        lane_len([1, 2]), lane_len("ab"), lane_len(b"ab"), lane_len({1: 2}), lane_len({1})
        lane_join(",", ["a", "b"]), lane_split("a b"), lane_sub([1, 2], 0), lane_sub("ab", 1)
        lane_cmp(1, 2), lane_cmp("a", "b"), lane_cmp(1.5, 2.5), lane_fold([1, 2, 3])
    C.clear()
    show("len", [lane_len(x) for x in (LL([1]), TT((1,)), SS("a"), HB(b"a"), CS({1}), ContD())])
    show("join", [lane_join(s, ["a", "b"]) for s in (SS(","), ",")])
    show("split", [lane_split(s) for s in (SS("a b"), "a b")])
    show("sub", [lane_sub(x, 1) for x in (LL([1, 2]), TT((1, 2)), HB(b"ab"), [1, 2], MissD({1: 5}))])
    show("cmp", [lane_cmp(a, b) for a, b in ((NI(1), 2), (2, NI(1)), (NF(1.5), 2.5), (HS("a"), "a"), ("a", HS("b")))])
    show("fold", [lane_fold(x) for x in ([NI(3), 1, 2], [3, NI(1), 2], (NI(3), 1), [NF(1.5), 2.0])])

# 14: exact-type compares / subscripts with reflected-operand priority
class R(int):
    def __lt__(self, o): bump("r.lt"); return "R<"
    def __gt__(self, o): bump("r.gt"); return "R>"
    def __getitem__(self, i): bump("r.getitem"); return "R[]"

class RS(str):
    __hash__ = str.__hash__
    def __eq__(self, o): bump("rs.eq"); return "RS=="
    def __contains__(self, o): bump("rs.contains"); return "RSin"
    def __getitem__(self, i): bump("rs.getitem"); return "RS[]"

def s14():
    show("int", (R(1) < 2, 2 < R(1), 1 < R(2), R(1) > 2, 2 > R(1), R(3) == 3))
    show("str", (RS("a") == "a", "a" == RS("a"), "a" != RS("a"), RS("a") in ["a"], "a" in RS("b")))
    show("sub", (R(5)[1], RS("abc")[1], "abc"[R(1)], [7, 8, 9][R(2)], (7, 8, 9)[R(0)]))
    show("slice", "abcd"[R(1):R(3)])
    for _ in range(800):
        1 < 2, "a" == "a", "abc"[1], [1, 2][0]
    C.clear()
    n = 0
    for i in range(1200):
        a, b = (R(i), i + 1) if i % 97 == 5 else (i, i + 1)
        n += (a < b) is True
        n += ("x" == "x") + (a == b)
    show("warm", n)
    show("mixed-eq", [(x == "a", x[0]) for x in ("a", HS("a"), "b", RS("b"))])

# 15: subclass constructors/conversions keep their exact type
def s15():
    show("ctor", [type(c(v)).__name__ for c, v in ((HS, "a"), (NI, 5), (NF, 1.5), (HB, b"a"), (LL, [1]), (TT, (1,)), (CS, {1}), (GetD, {}))])
    show("conv", (str(HS("q")), repr(HS("q")), int(NI(5)), float(NF(1.0)), bytes(HB(b"z")), list(LL([1])), tuple(TT((1,)))))
    show("ops", (HS("a").upper(), HS("a") + "b", HS("a") * 2, NI(2) ** 2, -NI(3), abs(NI(-3)), NF(1.5) * 2, round(NF(1.4))))
    show("bool", (bool(NI(0)), bool(HS("")), bool(LL()), bool(GetD()), bool(CS()), not TT()))
    for _ in range(500):
        "a".upper(), 2 + 3, 1.5 * 2
    C.clear()
    show("mixed", [(NI(i) + 1, HS("a%d" % i).upper(), NF(i) * 2) for i in range(3)])
    show("hashes", (hash(NI(7)) == 7, hash(NF(2.0)) == 2, hash(HS("a")) == hash("a"), hash(HB(b"a")) == hash(b"a")))

# 16: warmed exact loop that swaps to subclass dict/keys inside the same body
def s16():
    keys = ["a", "b", "c"]
    for rounds in (0, 1):
        d, tot = {}, 0
        for i in range(2400):
            k = keys[i % 3]
            if rounds and i == 2000:
                d = GetD(d)
                keys = [HS(x) for x in keys]
            d[k] = d.get(k, 0) + 1
            tot += len(d)
        show("swap-%d" % rounds, (sorted(d.items()), tot, type(d).__name__, sorted({type(x).__name__ for x in keys})))
        keys = ["a", "b", "c"]

for _n, _f in sorted((k, v) for k, v in dict(globals()).items() if k.startswith("s") and k[1:].isdigit()):
    sec(_n, _f)
