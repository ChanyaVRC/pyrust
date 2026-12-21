"""Parity: iterator fast-lane protocol edge-case matrix (#4264, T8).

Exercises cold and warmed loops across ShortIter, ForIterStopIter,
IterNextCacheEntry, PlainGenerator, MapFast, filter/reversed, ZipPair,
EnumerateElements, NativeStep (array.array), guarded deque, InlineNativeStep
(BytesIO/StringIO), and GetItemIter under mid-loop mutations and protocol edges.
"""
import array, collections, io, sys
def err(fn):
    try: return ("OK", fn())
    except BaseException as e: return (type(e).__name__, str(e))
def rle(seq):
    out = []
    for v in seq:
        if out and out[-1][0] == v: out[-1][1] += 1
        else: out.append([v, 1])
    return out
print("== 1 custom __iter__ self vs distinct vs non-iterator")
class SelfIter:
    def __init__(self, n): self.i, self.n = 0, n
    def __iter__(self): return self
    def __next__(self):
        if self.i >= self.n: raise StopIteration
        v = self.i; self.i += 1; return v
class DistinctNextOnly:
    def __init__(self, n): self.i, self.n = 0, n
    def __next__(self):
        if self.i >= self.n: raise StopIteration
        v = self.i; self.i += 1; return v
class DistinctIterable:
    def __init__(self, n): self.n = n
    def __iter__(self): return DistinctNextOnly(self.n)
class PlainObj: pass
class BadIterInt: __iter__ = lambda self: 42
class BadIterObj: __iter__ = lambda self: PlainObj()
class SelfNoNext: __iter__ = lambda self: self
class IterDisabled: __iter__ = None
class NextNoneSelf: __iter__ = lambda self: self; __next__ = None
class NextIntSelf: __iter__ = lambda self: self; __next__ = 7
print("1a", list(SelfIter(3)), sum(SelfIter(80)), [sum(SelfIter(5)) for _ in range(30)][-1])
print("1b", list(DistinctIterable(4)), sum(DistinctIterable(60)))
for tag, cls in [("int", BadIterInt), ("obj", BadIterObj), ("self_nonext", SelfNoNext),
                 ("none_iter", IterDisabled), ("none_next", NextNoneSelf), ("int_next", NextIntSelf)]:
    print("1c", tag, err(lambda c=cls: [x for x in c()]))
print("1d", err(lambda: type(iter(NextNoneSelf())).__name__), err(lambda: next(iter(NextNoneSelf()))))
print("== 2 StopIteration(value), subclasses, and ForIterStopIter")
class SubStop(StopIteration):
    def __init__(self, val=None, tag="sub"): super().__init__(val); self.tag = tag
class PayloadIter:
    def __init__(self, n, exc_fn): self.i, self.n, self.exc_fn = 0, n, exc_fn
    def __iter__(self): return self
    def __next__(self):
        if self.i >= self.n: raise self.exc_fn()
        v = self.i; self.i += 1; return v
def ret_gen(n, val):
    for i in range(n): yield i
    return val
def pep479_gen(): yield 1; raise StopIteration("escaped")
for tag, fn in [("bare", lambda: StopIteration), ("val", lambda: StopIteration("pay")),
                ("multi", lambda: StopIteration(1, 2)), ("sub", lambda: SubStop("sp", "t"))]:
    res = [x for x in PayloadIter(2, fn)]
    it2 = PayloadIter(1, fn); first = next(it2)
    try: next(it2); caught = None
    except StopIteration as e: caught = (type(e).__name__, e.value, e.args, getattr(e, "tag", None))
    print("2a", tag, res, first, caught, next(PayloadIter(0, fn), "DEF"))
g1 = ret_gen(3, "gval"); g2 = ret_gen(1, ("a", 9)); first_g = next(g2)
try: next(g2); gcaught = None
except StopIteration as e: gcaught = (e.value, e.args)
print("2b", [x for x in g1], next(g1, "END"), first_g, gcaught, err(lambda: list(pep479_gen())))
try: raise KeyError("outer")
except KeyError:
    print("2c", sum(SelfIter(60)), sys.exc_info()[0].__name__, str(sys.exc_info()[1]))
class GlobalStopIter:
    def __init__(self, n): self.i, self.n = 0, n
    def __iter__(self): return self
    def __next__(self):
        if self.i >= self.n: raise StopIteration
        self.i += 1; return self.i
print("2d_warm", [sum(GlobalStopIter(4)) for _ in range(25)][-1])
StopIteration = SubStop; print("2d_sub", list(GlobalStopIter(3)))
StopIteration = ValueError; print("2d_val", err(lambda: list(GlobalStopIter(3))))
del StopIteration
print("== 3 mid-loop class mutation on warmed ShortIter/IterNextCache")
class MutIter:
    def __init__(self, n): self.i, self.n = 0, n
    def __iter__(self): return self
    def __next__(self):
        if self.i >= self.n: raise StopIteration
        self.i += 1; return ("v1", self.i)
class AltIter:
    def __next__(self):
        if self.i >= self.n: raise StopIteration
        self.i += 1; return ("alt", self.i)
class CallableNext: __call__ = lambda self, *a: ("call", len(a))
mi, tags = MutIter(70), []
def run_mut():
    for tag, idx in mi:
        tags.append(tag)
        if idx == 30:
            def next_v2(self):
                if self.i >= self.n: raise StopIteration
                self.i += 1; return ("v2", self.i)
            MutIter.__next__ = next_v2
        elif idx == 40:
            MutIter.__next__ = staticmethod(lambda: ("sm", 41)); tags.append(next(mi)[0])
            MutIter.__next__ = classmethod(lambda cls: ("cm", cls.__name__)); tags.append(next(mi)[0])
            MutIter.__next__ = CallableNext(); tags.append(next(mi)[0])
            MutIter.__next__ = next_v2
        elif idx == 45: MutIter.__iter__ = lambda self: iter([("rebound_iter", 99)])
        elif idx == 50: mi.__class__ = AltIter
        elif idx == 55: del AltIter.__next__
print("3a", err(run_mut), rle(tags), list(MutIter(2)))
class DelNextIter:
    def __init__(self): self.i = 0
    def __iter__(self): return self
    def __next__(self): self.i += 1; return self.i
dn, dn_seen = DelNextIter(), []
def run_del_next():
    for x in dn:
        dn_seen.append(x)
        if x == 35: del DelNextIter.__next__
print("3b", err(run_del_next), len(dn_seen), err(lambda: next(dn)))
print("== 4 generator close() and throw() inside for-loop")
log4 = []
def gen_close_ok(n):
    try:
        for i in range(n): yield i
    finally: log4.append("closed")
g, seen = gen_close_ok(60), []
for x in g:
    seen.append(x)
    if x == 40: g.close()
print("4a", len(seen), seen[-1], log4)
def gen_ignore_exit():
    try: yield 1; yield 2
    except GeneratorExit: yield 99
g_ign = gen_ignore_exit()
def run_ign():
    for x in g_ign:
        if x == 1: g_ign.close()
def gen_catch_exit_return():
    try: yield 10; yield 20
    except GeneratorExit: return "bye"
g_ret, out4c = gen_catch_exit_return(), []
for x in g_ret:
    out4c.append(x)
    if x == 10: g_ret.close()
print("4b", err(run_ign), out4c)
def gen_throwable():
    for i in range(60):
        try: yield i
        except ValueError as e: yield ("caught", str(e))
        except KeyError: return "stopped_on_key"
gt, out4d = gen_throwable(), []
for x in gt:
    out4d.append(x)
    if x == 40: out4d.append(("from_throw", gt.throw(ValueError("boom"))))
    elif x == 42: out4d.append(("key_throw", err(lambda: gt.throw(KeyError("k")))))
def gen_reenter(): yield next(g_re)
g_re = gen_reenter()
def gen_throw_si(): yield 1; yield 2
gsi = gen_throw_si()
print("4c", len(out4d), out4d[-4:], err(lambda: next(g_re)), err(lambda: [gsi.throw(StopIteration("s")) for _ in gsi]))
print("== 5 map() (MapFast + generic) over mutating inputs")
xs5 = [-i for i in range(1, 51)]; m5, out5 = map(abs, xs5), []
for x in m5:
    out5.append(x)
    if x == 20: xs5.append(-99); out5.append(("aliased", next(m5)))
    elif x == 45: del xs5[48:]; break
print("5a", len(out5), out5[19:22], list(m5))
print("5b", sum(map(abs, (-1, -2, -3))), list(map(abs, range(-3, 2))), list(map(abs, reversed([-1, -4]))))
class StopAbs:
    def __init__(self, v, target=None, m_ref=None): self.v, self.target, self.m_ref = v, target, m_ref
    def __abs__(self):
        if self.v == 2 and self.target is not None: self.target.append(StopAbs(9))
        if self.v == 3: raise StopIteration("abs_stop")
        if self.v == 4 and self.m_ref is not None: return ("re", next(self.m_ref[0]))
        return self.v
ma_list, m_ref = [], [None]
ma_list.extend([StopAbs(1), StopAbs(2, ma_list), StopAbs(3), StopAbs(4, m_ref=m_ref), StopAbs(5), StopAbs(6)])
m_abs = map(abs, ma_list); m_ref[0] = m_abs
print("5c", [x for x in m_abs], [x for x in m_abs])
src5 = [1, 2, 3, 4]
def tricky_fn(x):
    if x == 2: src5.append(5); raise StopIteration("not_done")
    if x == 3: raise ValueError("bad3")
    return x * 10
m5d = map(tricky_fn, src5)
print("5d", list(m5d), err(lambda: next(m5d)), list(m5d))
a5, b5 = [1, 2, 3], [10, 20, 30, 40]
def add_mut(x, y):
    if x == 2: a5.append(4)
    return x + y
next_orig = next; next = lambda *a: "SHADOW"
res5e = list(map(add_mut, a5, b5)); next = next_orig
print("5e", res5e)
print("== 6 filter() and reversed() fast lanes")
xs6, out6a = [0, 1, 2, 3, 4], []
for x in filter(None, xs6):
    out6a.append(x)
    if x == 2: xs6.append(6)
src6 = [1, 2, 3, 4]
def pred6(x):
    if x == 2: src6.append(5); raise StopIteration
    return x % 2 == 1
f6 = filter(pred6, src6)
print("6a", out6a, list(f6), list(f6))
rx = [10, 20, 30, 40, 50]; ri, out6c = reversed(rx), []
for x in ri:
    out6c.append(x)
    if x == 50: rx.append(60)
    elif x == 40: rx.pop(); rx.pop(); out6c.append(("nxt", next(ri)))
rx2, out6d = [1, 2, 3, 4], []
for x in reversed(rx2):
    out6d.append(x)
    if x == 3: rx2.clear()
print("6b", out6c, list(ri), out6d, list(reversed(range(5, 0, -2))), list(reversed((7, 8, 9))))
print("== 7 zip() (ZipPair + strict=True/False)")
za, zb = list(range(45)), list(range(100, 145)); z7, out7a = zip(za, zb), []
for a, b in z7:
    out7a.append((a, b))
    if a == 20: za.append(999); zb.append(888); out7a.append(("nxt", next(z7)))
    elif a == 43: break
print("7a", len(out7a), out7a[20:22], list(z7))
print("7b", err(lambda: list(zip([1, 2], [3], strict=True))), err(lambda: list(zip([1], [2, 3], strict=True))),
      err(lambda: list(zip([1, 2], [3, 4], [5], strict=True))), err(lambda: list(zip([1], [2], [3, 4], strict=True))))
zs1, zs2, out7c = [1, 2, 3], [10, 20], []
for a, b in zip(zs1, zs2, strict=True):
    out7c.append((a, b))
    if a == 1: zs2.append(30)
print("7c", out7c)
print("== 8 enumerate() (EnumerateElements + BigInt + generic)")
es = list(range(10, 60)); e8, out8a = enumerate(es, 5), []
for i, v in e8:
    out8a.append((i, v))
    if i == 25: es.append(999); out8a.append(("nxt", next(e8)))
    elif i == 52: break
print("8a", len(out8a), out8a[20:22], list(e8)[:3])
print("8b", list(enumerate(["a", "b", "c"], (1 << 63) - 2)), [p for p in enumerate(range(3), 10)], list(enumerate(SelfIter(3), -1)))
print("== 9 array.array mutated during iteration (NativeStep)")
arr = array.array("i", range(50)); ait, out9 = iter(arr), []
for x in ait:
    out9.append(x)
    if x == 10: arr.append(500); out9.append(("nxt", next(ait)))
    elif x == 30: arr.pop(); del arr[0]
    elif x == 45: break
rest9 = list(ait); arr.append(777)
arr2, out9b = array.array("i", [1, 2, 3, 4, 5]), []
for x in arr2:
    out9b.append(x)
    if x == 2: del arr2[:]
print("9a", len(out9), out9[10:12], rest9[-3:], list(ait), out9b, sum(iter(array.array("i", [10, 20, 30]))))
print("== 10 collections.deque mutated during iteration")
dq, out10a = collections.deque(range(45)), []
for x in dq:
    out10a.append(x)
    if x == 10: dq[20] = 200
dq_for = collections.deque([1, 2, 3, 4])
def run_dq_for():
    for x in dq_for:
        if x == 2: dq_for.append(5)
print("10a", len(out10a), out10a[20], err(run_dq_for))
for tag, rev, mut in [("append", False, lambda d: d.append(99)), ("popleft", False, lambda d: d.popleft()),
                      ("rotate", False, lambda d: d.rotate(1)), ("clear", True, lambda d: d.clear()),
                      ("maxlen", False, lambda d: d.append(99))]:
    d = collections.deque([1, 2, 3], maxlen=3 if tag == "maxlen" else None)
    it = reversed(d) if rev else iter(d); first = next(it); mut(d)
    print("10b", tag, first, err(lambda: next(it)), err(lambda: next(it)))
print("== 11 io.BytesIO and io.StringIO mutated during iteration")
bio = io.BytesIO(b"".join(f"L{i}\n".encode() for i in range(45)))
out11a, jumped = [], False
for line in bio:
    out11a.append(line)
    if line == b"L20\n" and not jumped: jumped = True; bio.seek(0)
    elif line == b"L25\n": bio.truncate(bio.tell()); bio.write(b"TAIL\n"); bio.seek(bio.tell() - 5)
bio2 = io.BytesIO(b"a\nb\nc\n")
def run_bio_close():
    for _ in bio2: bio2.close()
sio, out11c = io.StringIO("".join(f"S{i}\n" for i in range(45))), []
for line in sio:
    out11c.append(line)
    if line == "S15\n": sio.truncate(sio.tell()); sio.write("END\n"); sio.seek(sio.tell() - 4)
print("11a", len(out11a), out11a[20:23], out11a[-2:], err(run_bio_close), len(out11c), out11c[-2:])
class SubSIO(io.StringIO): pass
class SubBIO(io.BytesIO): pass
sub_sio, out11s = SubSIO("a\nb\nc\n"), []
for line in sub_sio:
    out11s.append(line)
    if line == "a\n": SubSIO.__next__ = lambda self: "OVR"
    elif line == "OVR": del SubSIO.__next__
sub_bio, out11b = SubBIO(b"a\nb\nc\n"), []
for line in sub_bio:
    out11b.append(line)
    if line == b"a\n": SubBIO.__next__ = lambda self: b"X"
    elif line == b"X": del SubBIO.__next__
print("11b", out11s, out11b)
print("== 12 sequence-protocol (__getitem__ only) GetItemIter")
class SeqOnly:
    def __init__(self, data, term=IndexError): self.data, self.term = data, term
    def __getitem__(self, i):
        if i >= len(self.data): raise self.term("end")
        return self.data[i]
class SubIdx(IndexError): pass
orig_gi = SeqOnly.__getitem__; s12, out12a = SeqOnly(list(range(45))), []
for x in s12:
    out12a.append(x)
    if x == 10: s12.data.append(999)
    elif x == 30:
        def gi2(self, i):
            if i >= len(self.data): raise IndexError
            return self.data[i] * 10
        SeqOnly.__getitem__ = gi2
SeqOnly.__getitem__ = orig_gi
print("12a", len(out12a), out12a[29:33], out12a[-2:])
print("12b", list(SeqOnly([1, 2], StopIteration)), list(SeqOnly([3, 4], SubIdx)), err(lambda: list(SeqOnly([5], KeyError))))
class SeqDel:
    def __init__(self, d): self.d = d
    def __getitem__(self, i): return self.d[i]
class SeqAlt: __getitem__ = lambda self, i: ("alt", self.d[i])
sd = SeqDel([1, 2, 3]); it_sd = iter(sd); f12 = next(it_sd); del SeqDel.__getitem__
e12 = err(lambda: next(it_sd)); SeqDel.__getitem__ = lambda self, i: self.d[i] + 5; r12 = list(it_sd)
sa, out12s = SeqDel([10, 20, 30]), []
for x in sa:
    out12s.append(x)
    if x == 15: sa.__class__ = SeqAlt
sd2 = SeqOnly([10, 20]); it12 = iter(sd2)
print("12c", f12, e12, r12, out12s, list(it12), sd2.data.append(30) or list(it12))
class RevSeq:
    def __init__(self, d): self.d = d
    def __len__(self): return len(self.d)
    def __getitem__(self, i): return self.d[i]
rs, out12e = RevSeq([1, 2, 3, 4]), []
for x in reversed(rs):
    out12e.append(x)
    if x == 3: RevSeq.__getitem__ = lambda self, i: self.d[i] + 100
rs2 = RevSeq([1, 2, 3])
def run_rev_del():
    for x in reversed(rs2):
        if x == 103: del RevSeq.__getitem__
class MetaSeq(type):
    def __getitem__(cls, i):
        if i >= 4: raise IndexError
        return i
class MetaT(metaclass=MetaSeq): pass
out12m = []
for x in MetaT:
    out12m.append(x)
    if x == 1: MetaSeq.__getitem__ = lambda cls, i: i * 100 if i < 4 else (_ for _ in ()).throw(IndexError())
print("12d", out12e, err(run_rev_del), out12m)
