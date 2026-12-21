# PEP 654: ExceptionGroup derive(), __notes__, chaining, except*, and traceback rendering (T18, #4273)
import traceback


def shape(eg):
    if eg is None:
        return None
    if isinstance(eg, BaseExceptionGroup):
        return (type(eg).__name__, eg.message, tuple(shape(e) for e in eg.exceptions))
    return (type(eg).__name__, eg.args)


# === Section 1: Custom ExceptionGroup / BaseExceptionGroup subclass with derive() ===
class TaggedEG(ExceptionGroup):
    def __new__(cls, message, excs, tag="default"):
        obj = super().__new__(cls, message, excs)
        obj.tag = tag
        return obj
    def __init__(self, message, excs, tag="default"):
        super().__init__(message, excs)
    def derive(self, excs):
        return TaggedEG(self.message, excs, tag=self.tag)

class TaggedBEG(BaseExceptionGroup):
    def __new__(cls, message, excs, code=0):
        obj = super().__new__(cls, message, excs)
        obj.code = code
        return obj
    def derive(self, excs):
        return TaggedBEG(self.message, excs, self.code)


teg = TaggedEG("outer", [TaggedEG("inner", [ValueError(1), KeyError(2)], tag="in"), TypeError(3)], tag="out")
sub_t = teg.subgroup(ValueError)
print("S1 subgroup:", type(sub_t).__name__, sub_t.tag, type(sub_t.exceptions[0]).__name__, sub_t.exceptions[0].tag)
m_t, r_t = teg.split((ValueError, TypeError))
print("S1 split m:", shape(m_t), m_t.tag, m_t.exceptions[0].tag)
print("S1 split r:", shape(r_t), r_t.tag, r_t.exceptions[0].tag)

tbeg = TaggedBEG("base", [KeyboardInterrupt("k"), ValueError("v")], 77)
bm, br = tbeg.split(KeyboardInterrupt)
print("S1 tbeg split:", type(bm).__name__, bm.code, type(br).__name__, br.code)

try:
    raise TaggedEG("from-star", [ValueError(10), TypeError(20)], tag="star-tag")
except* ValueError as caught_ve:
    print("S1 except* VE:", type(caught_ve).__name__, caught_ve.tag, shape(caught_ve))
except* TypeError as caught_te:
    print("S1 except* TE:", type(caught_te).__name__, caught_te.tag, shape(caught_te))

# === Section 2: derive() error cases & BaseExceptionGroup/ExceptionGroup promotion/demotion ===
class BadDeriveReturn(ExceptionGroup):
    def derive(self, excs):
        return ValueError("not-a-group")

class BadDeriveNone(ExceptionGroup):
    def derive(self, excs):
        return None


for bad_cls in (BadDeriveReturn, BadDeriveNone):
    for op in ("subgroup", "split"):
        try:
            getattr(bad_cls("bad", [ValueError(1), TypeError(2)]), op)(ValueError)
        except TypeError as e:
            print("S2 bad derive:", bad_cls.__name__, op, str(e))

beg_mix = BaseExceptionGroup("mix", [KeyboardInterrupt("ki"), ValueError("ve"), SystemExit(1)])
print("S2 beg->VE:", type(beg_mix.subgroup(ValueError)).__name__)
print("S2 beg->KI:", type(beg_mix.subgroup(KeyboardInterrupt)).__name__)
bm2, br2 = beg_mix.split(ValueError)
print("S2 beg split:", type(bm2).__name__, type(br2).__name__)
print("S2 beg.derive(VE):", type(beg_mix.derive([ValueError("x")])).__name__)
print("S2 beg.derive(KI):", type(beg_mix.derive([KeyboardInterrupt()])).__name__)
eg_plain = ExceptionGroup("plain", [ValueError(1)])
print("S2 eg.derive(KI):", type(eg_plain.derive([KeyboardInterrupt()])).__name__)
print("S2 eg.derive(VE):", type(eg_plain.derive([ValueError(2)])).__name__)

for bad_arg in ([], [42], 42):
    try:
        eg_plain.derive(bad_arg)
    except (TypeError, ValueError) as e:
        print("S2 derive invalid:", repr(bad_arg), type(e).__name__, str(e))

# === Section 3: Deeply nested subgroup()/split() with type, tuple, callable predicates ===
deep = BaseExceptionGroup(
    "L0",
    [
        ExceptionGroup(
            "L1a",
            [
                ExceptionGroup("L2a", [ValueError("a"), TypeError("b")]),
                ExceptionGroup("L2b", [KeyError("c")]),
            ],
        ),
        BaseExceptionGroup(
            "L1b",
            [
                KeyboardInterrupt("ki"),
                ExceptionGroup("L2c", [ValueError("d"), RuntimeError("r")]),
            ],
        ),
        ExceptionGroup("L1c", [LookupError("lu")]),
    ],
)

print("S3 none match:", deep.subgroup(ZeroDivisionError), deep.split(ZeroDivisionError)[0] is None, deep.split(ZeroDivisionError)[1] is deep)
print("S3 type VE:", shape(deep.subgroup(ValueError)))
m_tup, r_tup = deep.split((KeyError, KeyboardInterrupt))
print("S3 tuple m:", shape(m_tup))
print("S3 tuple r:", shape(r_tup))

class TruthyObj:
    def __init__(self, flag):
        self.flag = flag
    def __bool__(self):
        return self.flag

pred_sub = deep.subgroup(lambda e: TruthyObj(isinstance(e, ValueError) and e.args == ("d",)))
print("S3 truthy pred:", shape(pred_sub))

target_l2a = deep.exceptions[0].exceptions[0]
matched_direct = deep.subgroup(lambda e: isinstance(e, ExceptionGroup) and e.message == "L2a")
print("S3 direct group pred:", shape(matched_direct), matched_direct.exceptions[0].exceptions[0] is target_l2a)

def boom_pred(e):
    if isinstance(e, TypeError):
        raise RuntimeError("pred-failed")
    return False

try:
    deep.subgroup(boom_pred)
except RuntimeError as e:
    print("S3 pred raised:", str(e))

# === Section 4: __notes__ preservation & copy semantics across subgroup/split/except* ===
leaf_v = ValueError("v")
leaf_v.add_note("leaf-note-1")
leaf_t = TypeError("t")
leaf_t.add_note("leaf-note-2")
eg_notes = ExceptionGroup("noted", [leaf_v, leaf_t])
eg_notes.add_note("group-note-1")

sm, sr = eg_notes.split(ValueError)
print("S4 split notes:", sm.__notes__, sr.__notes__)
print("S4 notes distinct:", sm.__notes__ is not eg_notes.__notes__, sr.__notes__ is not eg_notes.__notes__, sm.__notes__ is not sr.__notes__)
sm.add_note("only-on-sm")
print("S4 after mutate sm:", eg_notes.__notes__, sm.__notes__, sr.__notes__)
print("S4 leaf notes identity:", sm.exceptions[0] is leaf_v, sm.exceptions[0].__notes__)

eg_seq = ExceptionGroup("seq", [ValueError(1), TypeError(2)])
eg_seq.__notes__ = ("tup-a", "tup-b")
print("S4 tuple notes:", eg_seq.subgroup(ValueError).__notes__)
eg_bad_notes = ExceptionGroup("badn", [ValueError(1), TypeError(2)])
eg_bad_notes.__notes__ = 999
print("S4 non-seq notes:", hasattr(eg_bad_notes.subgroup(ValueError), "__notes__"))

eg_star_n = ExceptionGroup("star-noted", [ValueError("x"), KeyError("y")])
eg_star_n.add_note("star-group-note")
eg_star_n.exceptions[0].add_note("star-leaf-note")
try:
    raise eg_star_n
except* ValueError as c_ve:
    c_ve.add_note("added-in-handler")
    print("S4 except* VE notes:", c_ve.__notes__, c_ve.exceptions[0].__notes__)
except* KeyError as c_ke:
    print("S4 except* KE notes:", c_ke.__notes__)
print("S4 orig notes untouched:", eg_star_n.__notes__)

# === Section 5: __cause__, __context__, __suppress_context__ in subgroup/split ===
cause_e = KeyError("the-cause")
ctx_e = RuntimeError("the-ctx")
eg_meta = ExceptionGroup("meta", [ValueError(1), TypeError(2)])
eg_meta.__cause__ = cause_e
eg_meta.__context__ = ctx_e
sub_m = eg_meta.subgroup(ValueError)
print("S5 meta:", sub_m.__cause__ is cause_e, sub_m.__context__ is ctx_e, sub_m.__suppress_context__)

eg_ctx_only = ExceptionGroup("ctx-only", [ValueError(1), TypeError(2)])
eg_ctx_only.__context__ = ctx_e
sub_co = eg_ctx_only.subgroup(ValueError)
print("S5 ctx-only:", sub_co.__cause__, sub_co.__context__ is ctx_e, sub_co.__suppress_context__)

# === Section 6: except* chaining: new raises, bare raise, and combining multiple clauses ===
try:
    try:
        raise ExceptionGroup("orig", [ValueError("v"), TypeError("t")])
    except* ValueError:
        raise KeyError("from-ve")
    except* TypeError:
        raise IndexError("from-te")
except BaseException as combined:
    print("S6a combined:", shape(combined), type(combined.__context__).__name__)
    for sub in combined.exceptions:
        print("S6a child:", type(sub).__name__, shape(sub.__context__))

try:
    try:
        raise ExceptionGroup("orig-cause", [ValueError("v"), TypeError("t")])
    except* ValueError as eg_v:
        raise RuntimeError("wrapped") from eg_v
    except* TypeError:
        pass
except RuntimeError as r_exc:
    print("S6b explicit cause:", r_exc.args, shape(r_exc.__cause__), r_exc.__suppress_context__)

try:
    try:
        raise ExceptionGroup("keep-msg", [ValueError("v"), TypeError("t"), KeyError("k")])
    except* ValueError:
        raise
    except* TypeError:
        pass
except BaseException as merged:
    print("S6c bare+residual:", shape(merged), merged.__suppress_context__)

try:
    try:
        raise ExceptionGroup("triple", [ValueError("v"), TypeError("t"), KeyError("k")])
    except* ValueError:
        raise
    except* TypeError:
        raise ZeroDivisionError("z")
except BaseException as comb2:
    print("S6d bare+new+res:", shape(comb2))

try:
    try:
        raise ValueError("plain-reraise")
    except* ValueError:
        raise
except BaseException as wrapped_plain:
    print("S6e plain bare:", shape(wrapped_plain))

def inner_star():
    try:
        raise ExceptionGroup("nested-star", [ValueError("v"), TypeError("t"), OSError("o")])
    except* ValueError:
        raise LookupError("new-lu")

try:
    try:
        inner_star()
    except* LookupError as lu:
        print("S6f outer caught LU:", shape(lu))
    except* TypeError as te:
        print("S6f outer caught TE:", shape(te))
except BaseException as final_res:
    print("S6f final residual:", shape(final_res))

# === Section 7: Combining BaseException + Exception from except* produces BaseExceptionGroup ===
try:
    try:
        raise BaseExceptionGroup("base-star", [ValueError("v"), TypeError("t")])
    except* ValueError:
        raise KeyboardInterrupt("ki-raised")
    except* TypeError:
        raise RuntimeError("rt-raised")
except BaseException as base_comb:
    print("S7 base combined:", type(base_comb).__name__, shape(base_comb))

# === Section 8: __traceback__ frames preserved across except* and split ===
def tb_raise():
    raise ExceptionGroup("tb-eg", [ValueError("v"), TypeError("t")])

def tb_mid():
    try:
        tb_raise()
    except* ValueError as eg:
        tb, frames = eg.__traceback__, []
        while tb:
            frames.append(tb.tb_frame.f_code.co_name)
            tb = tb.tb_next
        print("S8 caught frames:", frames)

try:
    tb_mid()
except BaseException as res_tb:
    tb, frames = res_tb.__traceback__, []
    while tb:
        frames.append(tb.tb_frame.f_code.co_name)
        tb = tb.tb_next
    print("S8 residual frames:", frames)

# === Section 9: traceback.format_exception() deterministic rendering via <t18> ===
T18_SRC = """\
class CustomEG(ExceptionGroup):
    def derive(self, excs):
        return CustomEG(self.message, excs)

def build_and_raise():
    try:
        raise KeyError("root-cause")
    except KeyError as root:
        leaf1 = ValueError("bad-val")
        leaf1.add_note("leaf1 note")
        inner = CustomEG("inner-grp", [leaf1, TypeError("bad-type")])
        inner.add_note("inner note")
        outer = CustomEG("outer-grp", [inner, RuntimeError("boom")])
        outer.add_note("outer note")
        raise outer from root

try:
    build_and_raise()
except BaseException as exc:
    RESULT_FMT_CAUSE = "".join(traceback.format_exception(exc))

def raise_context_group():
    try:
        raise ZeroDivisionError("ctx-err")
    except ZeroDivisionError:
        raise ExceptionGroup("ctx-grp", [ValueError("v1"), KeyError("k1")])

try:
    raise_context_group()
except BaseException as exc:
    RESULT_FMT_CTX = "".join(traceback.format_exception(exc))
"""

ns = {"traceback": traceback}
exec(compile(T18_SRC, "<t18>", "exec"), ns)
print("S9 cause fmt:")
print(ns["RESULT_FMT_CAUSE"], end="")
print("S9 ctx fmt:")
print(ns["RESULT_FMT_CTX"], end="")

# === Section 10: traceback.format_exception() after except* partial handling ===
T18_STAR_SRC = """\
def run_star():
    try:
        eg = ExceptionGroup("star-fmt", [ValueError("v"), TypeError("t")])
        eg.add_note("top-note")
        raise eg
    except* ValueError:
        raise RuntimeError("handler-err")

try:
    run_star()
except BaseException as exc:
    RESULT_STAR_FMT = "".join(traceback.format_exception(exc))
"""

ns2 = {"traceback": traceback}
exec(compile(T18_STAR_SRC, "<t18>", "exec"), ns2)
print("S10 star fmt:")
print(ns2["RESULT_STAR_FMT"], end="")
print("ALL T18 PEP 654 SECTIONS DONE")
