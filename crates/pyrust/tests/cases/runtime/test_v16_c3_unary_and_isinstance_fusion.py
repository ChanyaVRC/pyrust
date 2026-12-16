"""Adversarial CPython 3.12.3 parity fixture for #4163 (v16 Wave 2 Unit C3):
- Zero-clone builtin global cache lookup (`WeakValueCache::builtin_name`, `with_py_class`)
- Expanded unary builtin fast paths (`abs`, `bool`, `ord`, `chr`, `len`, `id`, `str`)
- Fused `CallGlobalUnary` and `IsInstanceGlobal` (single class & 2-class tuple)
"""

import abc
import builtins
import dis
import io
import math
import sys


def expect_err(fn, exc_type):
    try:
        fn()
    except exc_type as e:
        return f"{type(e).__name__}: {e}"
    raise AssertionError(f"expected {exc_type.__name__}")


# ── 1. Unary builtins edge cases (abs, bool, ord, chr, len, id, str) ──────────
class SubInt(int):
    def __abs__(self):
        return int.__abs__(self) + 1000

    def __bool__(self):
        return False

    def __str__(self):
        return f"SubInt({int.__str__(self)})"


class SubFloat(float):
    def __abs__(self):
        return 999.5


class SubList(list):
    def __len__(self):
        return 77

    def __bool__(self):
        return False


class CustomUnary:
    def __init__(self, v):
        self.v = v

    def __abs__(self):
        return self.v * 10

    def __bool__(self):
        return self.v == 0

    def __len__(self):
        return self.v + 3

    def __str__(self):
        return f"CustomUnary({self.v})"


class IndexObj:
    def __init__(self, v):
        self.v = v

    def __index__(self):
        return self.v


def run_unary_edge_cases():
    # abs edge values: inline ints, 48-bit boundary, i64::MIN, BigInt, bool, -0.0, float, complex, subclasses
    abs_inputs = [
        0,
        1,
        -1,
        42,
        -42,
        -(1 << 47),
        (1 << 47) - 1,
        -(1 << 63),
        (1 << 63) - 1,
        -(1 << 100),
        True,
        False,
        -0.0,
        0.0,
        -3.25,
        float("-inf"),
        complex(3, -4),
        SubInt(-5),
        SubFloat(-2.5),
        CustomUnary(7),
    ]
    abs_out = [abs(x) for x in abs_inputs]
    abs_neg_zero_sign = math.copysign(1.0, abs(-0.0))
    abs_nan_sign = math.copysign(1.0, abs(-float("nan")))
    abs_err = expect_err(lambda: abs("nope"), TypeError)

    # bool edge values: primitives, containers, NaN, -0.0, BigInt, subclasses, custom __bool__/__len__
    bool_inputs = [
        None,
        True,
        False,
        0,
        1,
        -1,
        1 << 60,
        1 << 100,
        0.0,
        -0.0,
        0.5,
        float("nan"),
        "",
        "x",
        b"",
        b"a",
        [],
        [0],
        (),
        (0,),
        {},
        {"k": 1},
        set(),
        {1},
        SubInt(5),
        SubList([1, 2]),
        CustomUnary(0),
        CustomUnary(1),
    ]
    bool_out = [bool(x) for x in bool_inputs]

    # ord edge values: ASCII, non-ASCII Unicode, lone surrogate, 1-byte bytes, errors
    ord_ok = [
        ord("A"),
        ord("\x00"),
        ord("\x7f"),
        ord("\u00e9"),
        ord("\u4e2d"),
        ord("\U0001f600"),
        ord("\udc80"),
        ord(b"A"),
        ord(b"\xff"),
    ]
    ord_errs = [
        expect_err(lambda: ord(""), TypeError),
        expect_err(lambda: ord("ab"), TypeError),
        expect_err(lambda: ord(b""), TypeError),
        expect_err(lambda: ord(b"ab"), TypeError),
        expect_err(lambda: ord(65), TypeError),
    ]

    # chr edge values: ASCII, non-ASCII, max codepoint, bool, surrogate, __index__, errors
    chr_ok = [
        chr(0),
        chr(65),
        chr(0xE9),
        chr(0x4E2D),
        chr(0x1F600),
        chr(0x10FFFF),
        chr(True),
        chr(False),
        ord(chr(0xD800)),
        chr(IndexObj(66)),
    ]
    chr_errs = [
        expect_err(lambda: chr(-1), ValueError),
        expect_err(lambda: chr(0x110000), ValueError),
        expect_err(lambda: chr(1 << 40), OverflowError),
        expect_err(lambda: chr("A"), TypeError),
    ]

    # len, id, str in warm loops
    len_items = [[1, 2], (3,), "abc", b"xy", {"a": 1}, {1, 2, 3}, SubList([1]), CustomUnary(4)]
    len_out = [len(x) for x in len_items]

    id_obj = object()
    id_same = all(id(id_obj) == id(id_obj) for _ in range(10))

    str_out = [str(x) for x in [0, -42, True, False, None, "hi", SubInt(9), CustomUnary(2)]]

    print("abs_out:", abs_out)
    print("abs_signs:", abs_neg_zero_sign, abs_nan_sign, abs_err)
    print("bool_out:", bool_out)
    print("ord_ok:", ord_ok)
    print("ord_errs:", ord_errs)
    print("chr_ok:", chr_ok)
    print("chr_errs:", chr_errs)
    print("len_out:", len_out)
    print("id_same:", id_same)
    print("str_out:", str_out)


run_unary_edge_cases()


# ── 2. Global / builtins / local / exec shadowing mid-loop ────────────────────
def loop_abs(xs):
    out = []
    for x in xs:
        out.append(abs(x))
    return out


def loop_bool(xs):
    out = []
    for x in xs:
        out.append(bool(x))
    return out


def loop_ord(xs):
    out = []
    for x in xs:
        out.append(ord(x))
    return out


def loop_chr(xs):
    out = []
    for x in xs:
        out.append(chr(x))
    return out


def loop_len(xs):
    out = []
    for x in xs:
        out.append(len(x))
    return out


def loop_str(xs):
    out = []
    for x in xs:
        out.append(str(x))
    return out


def loop_id_check(xs):
    out = []
    for x in xs:
        out.append(id(x))
    return out


def run_shadowing_tests():
    # Warm fast paths first
    warm_abs = loop_abs([-3, -1, 2])
    warm_bool = loop_bool([0, 1, ""])
    warm_ord = loop_ord(["a", "b"])
    warm_chr = loop_chr([65, 66])
    warm_len = loop_len([[1], "ab"])
    warm_str = loop_str([1, True, None])

    # Shadow in module globals (including aliasing one builtin to another: abs = len!)
    globals()["abs"] = len
    try:
        shadow_abs_as_len = loop_abs(["ab", [1, 2, 3]])
    finally:
        del globals()["abs"]

    globals()["bool"] = lambda x: f"B:{x}"
    globals()["ord"] = lambda x: f"O:{x}"
    globals()["chr"] = lambda x: f"C:{x}"
    globals()["len"] = lambda x: 999
    globals()["str"] = lambda x: f"S:{x}"
    globals()["id"] = lambda x: 424242
    try:
        shadow_global = (
            loop_bool([0, 1]),
            loop_ord(["a"]),
            loop_chr([65]),
            loop_len([[1]]),
            loop_str([7]),
            loop_id_check(["x"]),
        )
    finally:
        for k in ("bool", "ord", "chr", "len", "str", "id"):
            del globals()[k]

    # Restore works cleanly
    restored = (loop_abs([-5]), loop_bool([0, 1]), loop_ord(["A"]), loop_chr([65]))

    # Shadow in builtins.__dict__
    orig_abs = builtins.abs
    orig_isinstance = builtins.isinstance
    try:
        builtins.abs = lambda x: -999
        builtins.isinstance = lambda obj, cls: "SHADOW_ISINST"
        b_abs = loop_abs([1, -2])
        b_isinst = isinstance(1, int)
    finally:
        builtins.abs = orig_abs
        builtins.isinstance = orig_isinstance

    # Shadow in local scope
    def local_shadow():
        abs = lambda x: x + 100
        isinstance = lambda x, t: "LOCAL"
        return abs(-5), isinstance(1, int)

    # Shadow mid-loop via exec(code, ns)
    ns = {}
    exec(
        "def f(xs, ns):\n"
        "    out = []\n"
        "    for i, x in enumerate(xs):\n"
        "        if i == 2:\n"
        "            ns['abs'] = lambda v: v * 100\n"
        "        out.append(abs(x))\n"
        "    return out\n",
        ns,
    )
    mid_loop_abs = ns["f"]([-1, -2, -3, -4], ns)

    # Shadow isinstance mid-loop in exec
    ns2 = {}
    exec(
        "class A: pass\n"
        "class B: pass\n"
        "def g(xs, ns):\n"
        "    out = []\n"
        "    for i, x in enumerate(xs):\n"
        "        if i == 2:\n"
        "            ns['A'] = B\n"
        "        out.append((isinstance(x, A), isinstance(x, (A, int))))\n"
        "    return out\n",
        ns2,
    )
    mid_loop_isinst = ns2["g"]([ns2["A"](), ns2["B"](), ns2["A"](), ns2["B"](), 5], ns2)

    print("warm:", warm_abs, warm_bool, warm_ord, warm_chr, warm_len, warm_str)
    print("shadow_abs_as_len:", shadow_abs_as_len)
    print("shadow_global:", shadow_global)
    print("restored:", restored)
    print("shadow_builtins:", b_abs, b_isinst)
    print("local_shadow:", local_shadow())
    print("mid_loop_abs:", mid_loop_abs)
    print("mid_loop_isinst:", mid_loop_isinst)


run_shadowing_tests()


# ── 3. sys.addaudithook with id(x) ────────────────────────────────────────────
def run_audit_id_test():
    events = []
    active = True

    def hook(event, args):
        if active and event == "builtins.id":
            events.append((event, len(args), type(args[0]) is int))

    def call_id_loop(objs):
        res = []
        for o in objs:
            res.append(id(o))
        return res

    # Warm before installing audit hook
    o1, o2 = object(), object()
    r_before = call_id_loop([o1, o2])

    sys.addaudithook(hook)
    try:
        r_during = call_id_loop([o1, o2, o1])
    finally:
        active = False

    print("audit_id_same:", r_before[0] == r_during[0], r_before[1] == r_during[1])
    print("audit_id_events:", events)


run_audit_id_test()


# ── 4. isinstance(x, T) & isinstance(x, (T0, T1)) semantics ───────────────────
class BaseA:
    pass


class ChildA(BaseA):
    pass


class MixinB:
    pass


class MultiAB(ChildA, MixinB):
    pass


class UnrelatedC:
    pass


class CustomClassProp:
    @property
    def __class__(self):
        return BaseA


class CustomGetAttr:
    def __getattribute__(self, name):
        if name == "__class__":
            return BaseA
        return object.__getattribute__(self, name)


class CountingMeta(type):
    calls = 0

    def __instancecheck__(cls, inst):
        CountingMeta.calls += 1
        return getattr(inst, "magic", False)


class MetaTarget(metaclass=CountingMeta):
    pass


class MagicObj:
    magic = True


class MyABC(abc.ABC):
    pass


class VirtualMember:
    pass


MyABC.register(VirtualMember)

UNION_TARGET = int | str
BAD_TARGET = 42


def check_single_int(x):
    return isinstance(x, int)


def check_single_bool(x):
    return isinstance(x, bool)


def check_single_base(x):
    return isinstance(x, BaseA)


def check_tuple_user(x):
    return isinstance(x, (BaseA, UnrelatedC))


def check_tuple_prim(x):
    return isinstance(x, (int, str))


def check_tuple_obj(x):
    return isinstance(x, (UnrelatedC, object))


def check_meta(x):
    return isinstance(x, MetaTarget)


def check_meta_shortcircuit(x):
    return isinstance(x, (int, MetaTarget))


def check_meta_first(x):
    return isinstance(x, (MetaTarget, int))


def check_abc(x):
    return isinstance(x, MyABC)


def check_abc_tuple(x):
    return isinstance(x, (UnrelatedC, MyABC))


def check_union(x):
    return isinstance(x, UNION_TARGET)


def check_bad_single(x):
    return isinstance(x, BAD_TARGET)


def check_bad_tuple(x):
    return isinstance(x, (int, BAD_TARGET))


def run_isinstance_semantics():
    # bool is subclass of int, int is NOT bool
    bool_int = (
        check_single_int(1),
        check_single_int(True),
        check_single_int(False),
        check_single_int(1.5),
        check_single_bool(True),
        check_single_bool(False),
        check_single_bool(1),
        check_single_bool(0),
    )

    # Single & multiple inheritance, warm loops
    objs = [BaseA(), ChildA(), MixinB(), MultiAB(), UnrelatedC(), 42, "hi", None]
    single_res = [check_single_base(o) for o in objs]
    single_res_warm = [check_single_base(o) for o in objs]
    tuple_user_res = [check_tuple_user(o) for o in objs]
    tuple_user_warm = [check_tuple_user(o) for o in objs]
    tuple_prim_res = [check_tuple_prim(o) for o in [1, True, "a", 1.5, [], BaseA()]]
    tuple_obj_res = [check_tuple_obj(o) for o in [1, UnrelatedC(), None]]

    # Custom __class__ property and __getattribute__
    ccp = CustomClassProp()
    cga = CustomGetAttr()
    custom_cls_res = (
        check_single_base(ccp),
        check_tuple_user(ccp),
        isinstance(ccp, CustomClassProp),
        check_single_base(cga),
        check_tuple_user(cga),
    )

    # Custom metaclass __instancecheck__ + exact Py_IS_TYPE + short-circuiting
    CountingMeta.calls = 0
    mt = MetaTarget()
    mo = MagicObj()
    # Exact instance of MetaTarget: CPython Py_IS_TYPE wins without calling __instancecheck__
    m_exact = check_meta(mt)
    calls_after_exact = CountingMeta.calls
    m_magic = check_meta(mo)
    calls_after_magic = CountingMeta.calls
    # Short-circuit: int matches first -> MetaTarget.__instancecheck__ NOT called!
    m_sc = check_meta_shortcircuit(123)
    calls_after_sc = CountingMeta.calls
    # Non-match on int -> MetaTarget.__instancecheck__ IS called!
    m_nosc = check_meta_shortcircuit(mo)
    calls_after_nosc = CountingMeta.calls
    # MetaTarget first -> __instancecheck__ called even when second is int!
    m_first = check_meta_first(123)
    calls_after_first = CountingMeta.calls

    # ABC virtual subclass
    vm = VirtualMember()
    abc_res = (check_abc(vm), check_abc(UnrelatedC()), check_abc_tuple(vm), check_abc_tuple(UnrelatedC()))

    # UnionType global target
    union_res = (check_union(1), check_union("a"), check_union(1.5))

    # Non-type global target: TypeError & tuple short-circuit
    bad_single_err = expect_err(lambda: check_bad_single(1), TypeError)
    bad_tuple_hit = check_bad_tuple(1)
    bad_tuple_err = expect_err(lambda: check_bad_tuple("a"), TypeError)

    # Mutate class mid-loop to add custom __getattribute__ -> invalidates receiver plan
    class MutRec:
        pass

    mr = MutRec()
    mut_before = check_single_base(mr)
    MutRec.__getattribute__ = (
        lambda self, name: BaseA if name == "__class__" else object.__getattribute__(self, name)
    )
    mut_after = check_single_base(mr)

    print("bool_int:", bool_int)
    print("single_res:", single_res == single_res_warm, single_res)
    print("tuple_user:", tuple_user_res == tuple_user_warm, tuple_user_res)
    print("tuple_prim:", tuple_prim_res)
    print("tuple_obj:", tuple_obj_res)
    print("custom_cls:", custom_cls_res)
    print(
        "meta:",
        (m_exact, calls_after_exact),
        (m_magic, calls_after_magic),
        (m_sc, calls_after_sc),
        (m_nosc, calls_after_nosc),
        (m_first, calls_after_first),
    )
    print("abc_res:", abc_res)
    print("union_res:", union_res)
    print("bad_targets:", bad_single_err, bad_tuple_hit, bad_tuple_err)
    print("mut_receiver:", mut_before, mut_after)


run_isinstance_semantics()


# ── 5. Evaluation order, NameError, UnboundLocalError, try/except in loop ─────
def run_error_order_tests():
    # Undefined T0
    def undef_t0(x):
        return isinstance(x, UNDEFINED_C3_T0)

    # Undefined T1 even when x matches T0 (int)!
    def undef_t1(x):
        return isinstance(x, (int, UNDEFINED_C3_T1))

    # Unbound local arg BEFORE undefined T0 (CPython left-to-right: isinstance, arg, T0)
    def unbound_before_t0():
        if False:
            x = 1
        return isinstance(x, UNDEFINED_C3_T0)

    def unbound_before_tuple():
        if False:
            x = 1
        return isinstance(x, (int, UNDEFINED_C3_T1))

    def unbound_unary():
        if False:
            x = 1
        return abs(x)

    # try/except inside a loop (verifies exc_table compaction & remapping)
    def caught_loop(items):
        out = []
        for x in items:
            try:
                if x == "bad_abs":
                    out.append(abs(x))
                elif x == "bad_ord":
                    out.append(ord(x))
                elif x == "bad_t0":
                    out.append(isinstance(x, UNDEFINED_C3_T0))
                elif x == "bad_t1":
                    out.append(isinstance(1, (int, UNDEFINED_C3_T1)))
                else:
                    out.append((abs(x), isinstance(x, (int, float))))
            except (TypeError, NameError) as e:
                out.append(type(e).__name__)
        return out

    print("err_undef_t0:", expect_err(lambda: undef_t0(1), NameError))
    print("err_undef_t1:", expect_err(lambda: undef_t1(1), NameError))
    print("err_unbound_t0:", expect_err(unbound_before_t0, UnboundLocalError))
    print("err_unbound_tuple:", expect_err(unbound_before_tuple, UnboundLocalError))
    print("err_unbound_unary:", expect_err(unbound_unary, UnboundLocalError))
    print("caught_loop:", caught_loop([-2, "bad_abs", "bad_ord", "bad_t0", "bad_t1", -3.5]))


run_error_order_tests()


# ── 6. sys.setprofile, sys.settrace, sys.monitoring, and dis.dis ──────────────
def run_hooks_and_dis_tests():
    def target(items):
        total = 0
        for x in items:
            if isinstance(x, (int, float)):
                total += abs(x)
            elif isinstance(x, str):
                total += len(x) + ord(x[0])
            if bool(x):
                total += 1
        return total

    # sys.setprofile: must fire c_call / c_return for fused builtins
    prof_events = []

    def profiler(frame, event, arg):
        if frame.f_code.co_name == "target":
            if event in ("c_call", "c_return"):
                prof_events.append((event, getattr(arg, "__name__", repr(arg))))
            else:
                prof_events.append((event, frame.f_code.co_name))

    sys.setprofile(profiler)
    try:
        res_prof = target([-3, "ab", 0])
    finally:
        sys.setprofile(None)

    # sys.settrace: exact line trace
    trace_lines = []

    def tracer(frame, event, arg):
        if frame.f_code.co_name == "target":
            if event == "line":
                trace_lines.append(frame.f_lineno - frame.f_code.co_firstlineno)
            return tracer
        return None

    sys.settrace(tracer)
    try:
        res_trace = target([-3, "ab", 0])
    finally:
        sys.settrace(None)

    # sys.monitoring: CALL & C_RETURN events
    mon = sys.monitoring
    TOOL = mon.DEBUGGER_ID
    mon_calls = []
    mon_creturns = []

    def on_call(code, offset, callable_obj, arg0):
        if code is target.__code__:
            mon_calls.append((getattr(callable_obj, "__name__", str(callable_obj)), arg0))

    def on_creturn(code, offset, callable_obj, arg0):
        if code is target.__code__:
            mon_creturns.append((getattr(callable_obj, "__name__", str(callable_obj)), arg0))

    mon.use_tool_id(TOOL, "c3_test")
    try:
        mon.register_callback(TOOL, mon.events.CALL, on_call)
        mon.register_callback(TOOL, mon.events.C_RETURN, on_creturn)
        mon.set_local_events(TOOL, target.__code__, mon.events.CALL)
        res_mon = target([-3, "ab", 0])
    finally:
        mon.set_local_events(TOOL, target.__code__, 0)
        mon.register_callback(TOOL, mon.events.CALL, None)
        mon.register_callback(TOOL, mon.events.C_RETURN, None)
        mon.free_tool_id(TOOL)

    # dis.dis and dis.get_instructions succeed cleanly on fused functions
    buf = io.StringIO()
    dis.dis(target, file=buf)
    dis.dis(check_single_base, file=buf)
    dis.dis(check_tuple_user, file=buf)
    dis.dis(loop_abs, file=buf)
    dis_ok = len(buf.getvalue()) > 0 and len(list(dis.get_instructions(target))) > 0

    print("hooks_prof:", res_prof, prof_events)
    print("hooks_trace:", res_trace, trace_lines)
    print("hooks_mon_calls:", res_mon, mon_calls)
    print("hooks_mon_creturns:", mon_creturns)
    print("dis_ok:", dis_ok)


run_hooks_and_dis_tests()
