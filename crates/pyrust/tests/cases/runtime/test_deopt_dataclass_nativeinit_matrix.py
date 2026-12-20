"""Parity: @dataclass NativeInit fast-lane adversarial deopt matrix (#4263, T7).

Exercises cold and warmed hot-loop construction across positional CallReg
(argc 0/1/2), Call (argc 3+), CallKw, and *args/**kwargs unpacking:
1) kw_only, 2) slots, 3) frozen + __setattr__/descriptors/__bases__,
4) default_factory, 5) InitVar, 6) __post_init__, 7) inheritance,
8) post-decoration __init__/__post_init__ mutation, 9) __new__ override,
10) metaclass __call__, 11) field(init=False), 12) mixed/splat/error CallReg.
"""
from dataclasses import InitVar, KW_ONLY, dataclass, field
from typing import ClassVar


def rle(tag, seq):
    out = []
    for v in seq:
        if out and out[-1][0] == v: out[-1][1] += 1
        else: out.append([v, 1])
    print(tag, out)
def catch(fn):
    try: return ("OK", fn())
    except Exception as e: return ("E", type(e).__name__, str(e))
def catch_type(fn):
    try: return ("OK", fn())
    except Exception as e: return ("E", type(e).__name__)
print("== 1 kw_only")
@dataclass(kw_only=True)
class KwClass: a: int; b: int = 10; c: int = field(default=20, kw_only=False)
@dataclass
class KwSentinel: x: int; _: KW_ONLY; y: int; z: int = 9
@dataclass
class KwOptOnly: x: int; _: KW_ONLY; y: int = 5
def run_1():
    c1, c2, c3, s = KwClass, KwSentinel, KwOptOnly, []
    print("1a cold:", c1(1, a=2), c1(3, a=4, b=5), c2(1, y=2), c3(7))
    print("1a err:", catch(lambda: c1(1, 2)), catch(lambda: c2(1)), catch(lambda: c2(1, 2)))
    for i in range(60):
        k1, k2, k3, k4 = c1(i, a=i + 1), c2(i, y=i * 2), c3(i), c3(i, y=i + 3)
        s.append((k1.a - k1.c, k1.b, k2.y == i * 2, k2.z, k3.y, k4.y - k4.x))
    rle("1b", s); print("1c warmed err:", catch(lambda: c1(1)), catch(lambda: c2(1, 2)))
run_1()
print("== 2 slots=True")
@dataclass(slots=True)
class SlPlain: a: int; b: int = 2
@dataclass(frozen=True, slots=True)
class SlFrozen: a: int; b: int = 3
@dataclass(slots=True, weakref_slot=True)
class SlWeak: a: int
@dataclass(slots=True)
class SlChild(SlPlain): c: int = 4
@dataclass
class DictChildOfSl(SlPlain): c: int = 5
@dataclass
class DictBase: a: int
@dataclass(slots=True)
class SlChildOfDict(DictBase): b: int = 6
@dataclass(frozen=True)
class FrzDictOfSlFrz(SlFrozen): c: int = 7
@dataclass(slots=True)
class SlIvCv:
    a: int; cv: ClassVar[int] = 99; iv: InitVar[int] = 5
    def __post_init__(self, iv): self.a += iv
class NonDcSlSub(SlPlain):
    __slots__ = ("extra",)
    def __init__(self, a, extra=9): super().__init__(a); self.extra = extra
def run_2():
    print("2a slots:", SlPlain.__slots__, SlFrozen.__slots__, SlWeak.__slots__, SlChild.__slots__, SlChildOfDict.__slots__, SlIvCv.__slots__)
    p_c, f_c, ch_c, dc_c, sd_c, fc_c, s = SlPlain, SlFrozen, SlChild, DictChildOfSl, SlChildOfDict, FrzDictOfSlFrz, []
    for i in range(60):
        p, p2, f, ch = p_c(i), p_c(i, i + 1), f_c(i), ch_c(i, i + 1, i + 2)
        dc, sd, fc = dc_c(i), sd_c(i), fc_c(i)
        s.append((p.b, p2.b - p2.a, f.b, ch.c - ch.a, hasattr(p, "__dict__"), hasattr(dc, "__dict__"), hasattr(sd, "__dict__"), fc.c))
    rle("2b", s)
    sf, fc, ns = SlFrozen(1, 2), FrzDictOfSlFrz(1, 2, 3), NonDcSlSub(5)
    print("2c mut:", catch_type(lambda: setattr(sf, "a", 9)), catch_type(lambda: setattr(sf, "extra", 9)), catch_type(lambda: delattr(sf, "a")), catch_type(lambda: delattr(sf, "extra")), catch_type(lambda: setattr(fc, "a", 9)), catch_type(lambda: setattr(fc, "extra", 9)), SlIvCv(10), (ns.a, ns.b, ns.extra, hasattr(ns, "__dict__")))
run_2()
print("== 3 frozen + __setattr__ + descriptors + __bases__")
def _bad_frz():
    @dataclass(frozen=True)
    class BadF:
        x: int
        def __setattr__(self, k, v): pass
@dataclass(frozen=True)
class FrzBase: x: int; y: int = 2
class NonDcSubFrz(FrzBase): pass
log3, flog3 = [], []
@dataclass
class MutSA: x: int; y: int = 1
class TrackDescr:
    def __get__(self, obj, tp=None): return self if obj is None else obj.__dict__.get("_d", -1)
    def __set__(self, obj, val): log3.append(("D", val)); obj.__dict__["_d"] = val * 10
@dataclass(frozen=True)
class FrzDescr: x: int
class FrzTrackDescr:
    def __get__(self, obj, tp=None): return self if obj is None else obj.__dict__.get("_fx", -1)
    def __set__(self, obj, val): flog3.append(val); object.__setattr__(obj, "_fx", val + 100)
class SABase1: pass
class SABase2:
    def __setattr__(self, k, v): object.__setattr__(self, k, v * 2 if isinstance(v, int) else v)
@dataclass
class BasesSwapDC(SABase1): x: int = 0
def run_3():
    fb, nsf = FrzBase(10), NonDcSubFrz(10); nsf.extra = 99
    print("3a bad frozen:", catch_type(_bad_frz))
    print("3b frozen+sub:", catch(lambda: setattr(fb, "x", 1)), catch(lambda: setattr(fb, "z", 1)), catch(lambda: setattr(nsf, "x", 1)), nsf.extra)
    c, fc, bc, s, sf, sb = MutSA, FrzDescr, BasesSwapDC, [], [], []
    for i in range(90):
        if i == 30:
            def _sa(self, k, v): log3.append(("S", k, v)); object.__setattr__(self, k, v)
            c.__setattr__ = _sa; fc.x = FrzTrackDescr(); bc.__bases__ = (SABase2,)
        elif i == 60: del c.__setattr__; c.x = TrackDescr()
        o, bo = c(i, i + 1), bc(x=i)
        s.append((o.x == i, o.x == i * 10, o.y - i)); sf.append(fc(i).x - i); sb.append((bo.x == i, bo.x == i * 2))
    rle("3c", s); rle("3d frz descr", sf); rle("3e bases swap", sb)
    print("3f counts:", sum(1 for t in log3 if t[0] == "S"), sum(1 for t in log3 if t[0] == "D"), len(flog3))
run_3()
print("== 4 default_factory")
fcnt, mut_log4 = [0], []
def mk_list(): fcnt[0] += 1; return [fcnt[0]]
def maybe_boom():
    fcnt[0] += 1
    if fcnt[0] == 16: raise ValueError("factory boom")
    return fcnt[0]
@dataclass
class FacDC: a: int; items: list = field(default_factory=mk_list); tag: int = field(default_factory=maybe_boom)
def sneaky_fac():
    if not mut_log4:
        def _sa(self, k, v): mut_log4.append(k); object.__setattr__(self, k, v)
        SneakyFac.__setattr__ = _sa
    return 7
@dataclass
class SneakyFac: a: int = field(default_factory=sneaky_fac); b: int = 2
@dataclass(kw_only=True, slots=True, frozen=True)
class KwSlFrzFac: a: int; items: list = field(default_factory=lambda: [1, 2])
def run_4():
    c, s = FacDC, []
    for i in range(40):
        if i % 5 == 0: o = c(i, [99], 88); s.append(("OVR", o.items[0], o.tag))
        else: s.append(catch_type(lambda i=i: len(c(i).items)))
    rle("4a", s)
    o1, o2 = FacDC(1), FacDC(2); o1.items.append(999)
    sf1, sf2, k1, k2 = SneakyFac(), SneakyFac(10, 20), KwSlFrzFac(a=1), KwSlFrzFac(a=2); k1.items.append(9)
    print("4b:", len(o1.items), len(o2.items), fcnt[0], (sf1.a, sf1.b, sf2.a, sf2.b, mut_log4), len(k1.items), len(k2.items), catch_type(lambda: KwSlFrzFac(1)))
run_4()
print("== 5 InitVar")
@dataclass
class IvBase:
    a: int; iv1: InitVar[int]; iv2: InitVar[int] = 10; _: KW_ONLY; iv3: InitVar[int] = 20
    total: int = field(init=False, default=0)
    def __post_init__(self, iv1, iv2, iv3): self.total = self.a + iv1 + iv2 + iv3
@dataclass
class IvSub(IvBase):
    extra: int = 5; iv4: InitVar[int] = 30
    def __post_init__(self, iv1, iv2, iv3, iv4): super().__post_init__(iv1, iv2, iv3); self.total += self.extra + iv4
@dataclass
class IvNoInit:
    iv: InitVar[int] = field(init=False)
    def __post_init__(self, iv): self.got = iv
@dataclass(frozen=True, slots=True)
class ComboDC:
    a: int; iv: InitVar[int]; items: list = field(default_factory=lambda: [1])
    _: KW_ONLY; k: int = 5; computed: int = field(init=False)
    def __post_init__(self, iv): object.__setattr__(self, "computed", self.a + iv + self.k + len(self.items))
def run_5():
    b_c, s_c, co_c, out = IvBase, IvSub, ComboDC, []
    for i in range(60):
        b = b_c(i, 1) if i % 2 == 0 else b_c(i, 1, 2, iv3=3)
        c, co = s_c(i, 1, extra=2), co_c(i, 10, k=20)
        out.append((b.total - i, hasattr(b, "iv1"), c.total - i, hasattr(c, "iv4"), co.computed - i))
    rle("5a", out[:4] + out[-2:]); print("5b iv init=False:", catch_type(lambda: IvNoInit()))
run_5()
print("== 6 __post_init__")
@dataclass(frozen=True, slots=True)
class FrzPost:
    a: int; doubled: int = field(init=False)
    def __post_init__(self):
        if self.a < 0: raise ValueError("neg")
        object.__setattr__(self, "doubled", self.a * 2)
@dataclass
class ShadowPost:
    __post_init__: object
    def __post_init__(self): self.ran = "cls"
pi_log = []
@dataclass
class SwapPostKind:
    x: int
    def __post_init__(self): pi_log.append(("reg", self.x))
def run_6():
    fp_c, sp_c, sp_log, s = FrzPost, SwapPostKind, [], []
    rle("6a frz+slots", [catch_type(lambda v=(-1 if i == 25 else i): fp_c(v).doubled - v * 2) for i in range(60)])
    sp = ShadowPost(lambda: sp_log.append("inst")); print("6b shadow:", sp_log, hasattr(sp, "ran"))
    for i in range(90):
        if i == 30: sp_c.__post_init__ = staticmethod(lambda: pi_log.append(("st",)))
        elif i == 60: sp_c.__post_init__ = classmethod(lambda cls: pi_log.append(("cm", cls.__name__)))
        sp_c(i); s.append(pi_log[-1][0])
    rle("6c kind swap", s)
run_6()
print("== 7 inheritance")
@dataclass
class BaseDC: a: int; b: int = 2
@dataclass
class ChildDC(BaseDC): c: int = 3
class NonDCChild(BaseDC):
    def __init__(self, a, extra=9): super().__init__(a, a + 1); self.extra = extra
class PlainSubOfDC(BaseDC): pass
@dataclass(init=True)
class CustomInitKeep:
    a: int
    def __init__(self, a): self.a = a * 100
@dataclass(init=False)
class NoInitDC(BaseDC): c: int = 7
@dataclass(init=False)
class BareNoInit: a: int = 1
@dataclass
class DcErr(Exception): code: int; msg: str = "fail"
def run_7():
    s, sb = [], []
    for i in range(60):
        if i == 30: PlainSubOfDC.__setattr__ = lambda self, k, v: object.__setattr__(self, k, v * 2 if k == "a" else v)
        o1, o2, o3, o4, o5, o6 = ChildDC(i), NonDCChild(i), CustomInitKeep(i), NoInitDC(i, i + 1), BareNoInit(), PlainSubOfDC(i)
        s.append((o1.c, o2.b - o2.a, o2.extra, o3.a - i * 100, o4.b - o4.a, o4.c, o5.a, o6.a == i * 2))
    rle("7a", s)
    @dataclass
    class MBase: a: int
    @dataclass(init=False)
    class MChild(MBase): b: int = 2
    for i in range(60):
        if i == 20: MBase.__init__ = lambda self, a: setattr(self, "a", a + 100)
        elif i == 40: del MBase.__init__
        sb.append(catch_type(lambda i=i: MChild(i).a - i))
    rle("7b base_mut", sb); print("7c err+exc:", catch_type(lambda: BareNoInit(1)), DcErr(404).args)
run_7()
print("== 8 post-decoration mutation mid-loop")
@dataclass
class MutInit: a: int; b: int = 10
@dataclass
class OtherInit: z: int; w: int = 20
@dataclass
class MutPost:
    a: int
    def __post_init__(self): self.tag = "v1"
@dataclass
class NoPostOrig: a: int
def run_8():
    cls, orig, s_pos, s_kw = MutInit, MutInit.__init__, [], []
    for i in range(180):
        if i == 30:
            def f1(self, a, b=99): self.a = a + 1000; self.b = b
            cls.__init__ = f1
        elif i == 60:
            def f2(self, b, a=3): self.a = a + 2000; self.b = b
            cls.__init__ = f2
        elif i == 90: cls.__init__ = OtherInit.__init__
        elif i == 120: del cls.__init__
        elif i == 150: cls.__init__ = orig
        try:
            o = cls(i)
            s_pos.append(("OK", getattr(o, "a", None) == i, getattr(o, "a", None) == i + 1000,
                          getattr(o, "z", None) == i, getattr(o, "b", getattr(o, "w", -1)) == i))
        except Exception as e: s_pos.append(("E", type(e).__name__))
        try: ok = cls(a=i, b=5); s_kw.append(("OK", ok.a - i, ok.b))
        except Exception as e: s_kw.append(("E", type(e).__name__))
    rle("8a pos", s_pos); rle("8a kw", s_kw)
    @dataclass
    class MutKind: a: int
    sk, sp, sn = [], [], []
    for i in range(100):
        if i == 20: MutKind.__init__ = staticmethod(lambda *a: None)
        elif i == 40: MutKind.__init__ = classmethod(lambda c, *a: None)
        elif i == 60: MutKind.__init__ = lambda self, a: 123
        elif i == 80: MutKind.__init__ = 42
        sk.append((catch_type(lambda i=i: type(MutKind(i)).__name__), catch_type(lambda i=i: type(MutKind(a=i)).__name__)))
    for i in range(90):
        if i == 30:
            MutPost.__post_init__ = lambda self: setattr(self, "tag", "v2")
            NoPostOrig.__post_init__ = lambda self: setattr(self, "ran", True)
        elif i == 60: del MutPost.__post_init__
        sp.append(catch_type(lambda i=i: MutPost(i).tag)); sn.append(hasattr(NoPostOrig(i), "ran"))
    rle("8b kinds", sk); rle("8c MutPost", sp); rle("8d NoPost", sn)
run_8()
print("== 9 custom __new__ override")
init_calls9, sub_log9 = [0], []
@dataclass
class NewDiffType:
    a: int
    def __new__(cls, a): return ("ALT", a) if a % 2 == 0 else super().__new__(cls)
    def __post_init__(self): init_calls9[0] += 1
@dataclass
class BaseNewSub:
    a: int
    def __new__(cls, a): return object.__new__(SubNewSub) if cls is BaseNewSub and a < 0 else super().__new__(cls)
    def __post_init__(self): sub_log9.append(("Base", self.a))
@dataclass
class SubNewSub(BaseNewSub):
    b: int = 99
    def __post_init__(self): sub_log9.append(("Sub", self.a, self.b))
@dataclass
class NewMidLoop: a: int; b: int = 2
def run_9():
    s9a = [(type(r := NewDiffType(i)).__name__, r[0] if isinstance(r, tuple) else r.a - i) for i in range(40)]
    rle("9a", s9a[:4] + s9a[-2:]); print("9a calls+sub:", init_calls9[0], BaseNewSub(1), BaseNewSub(-1), sub_log9)
    cls, s9b = NewMidLoop, []
    for i in range(120):
        if i == 30: cls.__new__ = staticmethod(lambda c, *a, **k: ("HIJACK", len(a)))
        elif i == 60: del cls.__new__
        elif i == 90: cls.__new__ = object.__new__
        s9b.append(catch_type(lambda i=i: (type(x := cls(i, i + 1)).__name__, x[0] if isinstance(x, tuple) else x.b - x.a)))
    rle("9b", s9b)
run_9()
print("== 10 metaclass __call__ override")
class MetaCall(type):
    called = 0
    def __call__(cls, *args, **kw):
        MetaCall.called += 1
        return "META_SENTINEL" if args and args[0] == -1 else super().__call__(*args, **kw)
@dataclass
class MetaDC(metaclass=MetaCall): a: int; b: int = 3
@dataclass(slots=True)
class SlMetaDC(metaclass=MetaCall): a: int; b: int = 4
class MutableMeta(type): pass
@dataclass
class MutMetaDC(metaclass=MutableMeta): a: int
def run_10():
    rle("10a", [r if isinstance(r := MetaDC(-1 if i == 20 else i), str) else r.b for i in range(40)])
    print("10a sl+meta:", SlMetaDC.__slots__, SlMetaDC(5), MetaCall.called)
    cls, s = MutMetaDC, []
    for i in range(90):
        if i == 30: MutableMeta.__call__ = lambda c, *a, **k: ("M", a[0] * 2)
        elif i == 60: del MutableMeta.__call__
        r = cls(i); s.append((type(r).__name__, r[0] if isinstance(r, tuple) else r.a - i))
    rle("10b", s)
run_10()
print("== 11 field(init=False)")
@dataclass
class IfDict:
    a: int; d: int = field(init=False, default=42)
    f: list = field(init=False, default_factory=lambda: [1]); u: int = field(init=False)
@dataclass(slots=True)
class IfSlots:
    a: int; d: int = field(init=False, default=42)
    f: list = field(init=False, default_factory=lambda: [2]); u: int = field(init=False)
@dataclass(frozen=True, slots=True)
class IfFrzSlots:
    a: int; d: int = field(init=False, default=42)
    f: list = field(init=False, default_factory=lambda: [3]); u: int = field(init=False)
    def __post_init__(self): object.__setattr__(self, "u", self.a + 10)
@dataclass
class DictChildOfIfSlots(IfSlots): y: int = 1
@dataclass(slots=True)
class SlChildOfIfDict(IfDict): y: int = 1
def run_11():
    s = []
    for i in range(60):
        x1, x2, x3 = IfDict(i), IfSlots(i), IfFrzSlots(i)
        s.append(("d" in x1.__dict__, x1.d, x1.f, catch_type(lambda: x1.u),
                  x2.d, x2.f, catch_type(lambda: x2.u), x3.d, x3.f, x3.u - i))
    rle("11a", s)
    x1 = IfDict(1); IfDict.d = 99; x1b = IfDict(2); x1b.__init__(20)
    print("11b:", x1.d, x1b.d, x1b.a, catch_type(lambda: DictChildOfIfSlots(1).d), SlChildOfIfDict(1).d,
          catch_type(lambda: IfDict(1, 2)), catch_type(lambda: IfDict(1, d=2)), catch_type(lambda: IfSlots(1, 2)))
run_11()
print("== 12 CallReg / Call / CallKw / splats / poly / diagnostics / self / UBL")
@dataclass
class MixDC: a: int; b: int = 2; c: int = 3
@dataclass
class SelfFieldDC: self: int = 1; b: int = 2
@dataclass(slots=True)
class NoneDefDC: a: object = None; b: object = 5
def call_reg_sites(cls, x, y, z):
    o1, o2, o3 = cls(x), cls(x, z), cls(x, y, z)
    return (o1.a, o1.b, o1.c, o2.b, o3.c)
def make1(cls, v): return cls(v)
def test_ubl(trigger):
    cls = MixDC
    for i in range(20): x = i; _ = cls(x); _ = cls(a=x)
    if trigger == 1: return cls(unbound_v)
    if trigger == 2: return cls(a=unbound_v)
    if False: unbound_v = 1
def run_12():
    mc, sc, nc, s = MixDC, SelfFieldDC, NoneDefDC, []
    for i in range(60):
        t = call_reg_sites(mc, i, i + 1, i + 2)
        okw, osp1, osp2 = mc(i, c=i + 5), mc(*(i, i + 1)), mc(**{"a": i, "c": i + 7})
        osp3, sf0, sf1, sf2, n0, n1 = mc(i, *(i + 1,), **{"c": i + 9}), sc(), sc(i), sc(self=i, b=i + 1), nc(), nc(None, None)
        s.append((t[3] - t[0], t[4] - t[0], okw.c - okw.a, osp1.b - osp1.a, osp2.c - osp2.a, osp3.c - osp3.a, sf0.self, sf1.self - i, sf2.b - sf2.self, n0.a, n0.b, n1.b))
    rle("12a", s)
    print("12b poly:", [(type(o := make1(c, i)).__name__, o.a) for i in range(2) for c in (MixDC, SlPlain, SlFrozen, FacDC, CustomInitKeep)])
    print("12c err:", catch(lambda: mc()), catch(lambda: mc(1, 2, 3, 4)), catch(lambda: mc(1, a=2)), catch(lambda: mc(1, nope=2)), catch(lambda: mc(*(1, 2, 3, 4))), catch(lambda: mc(1, **{"a": 2})), catch(lambda: mc(1, **{"bad": 2})), catch(lambda: sc(__dataclass_self__=1)), catch(lambda: test_ubl(1)), catch(lambda: test_ubl(2)))
run_12()
