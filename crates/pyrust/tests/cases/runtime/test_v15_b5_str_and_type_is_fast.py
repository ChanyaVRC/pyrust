"""Adversarial CPython 3.12.3 parity fixture for #4154 (v15 Wave 3 Unit B5):
- 1-arg `str(int/str/bool/None)` unary fast path in DirectTypeCallCache
- Dead-temp-`Move` DCE (preserving `UnboundLocalError` semantics)
- Fused `TypeIsGlobal` / `TypeIsGlobalJump` (`type(arg) is T`, `is not`, `if`)
"""

import builtins
import collections.abc
import sys
import traceback


def expect_err(fn, exc_type):
    try:
        fn()
    except exc_type as e:
        return f"{type(e).__name__}: {e}"
    raise AssertionError(f"expected {exc_type.__name__}")


# ── 1. str(int / str / bool / None) edge values & subclasses ──────────────────
class MyInt(int):
    def __str__(self):
        return f"MyInt({int.__str__(self)})"


class MyStr(str):
    def __str__(self):
        return f"MyStr({self.upper()})"


class PlainSubInt(int):
    pass


class PlainSubStr(str):
    pass


class CustomStrObj:
    def __init__(self, tag):
        self.tag = tag

    def __str__(self):
        return f"Custom({self.tag})"


class FailingStrObj:
    def __str__(self):
        raise ValueError("str boom")


def run_str_fast_edge_cases():
    ints = [
        0,
        1,
        -1,
        9,
        10,
        -10,
        99,
        100,
        -99,
        -100,
        99999,
        100000,
        123456,
        -123456,
        (1 << 47) - 1,
        -(1 << 47),
        1 << 47,
        -(1 << 47) - 1,
        (1 << 63) - 1,
        -(1 << 63),
        1 << 63,
        -(1 << 63) - 1,
        10**30,
        -(10**30),
    ]
    out_ints = [str(x) for x in ints]

    # Exact str identity preservation (str(s) is s for exact str)
    s_inline = "abc"
    s_heap = "abcdefghij"
    s_unicode = "caf\u00e9\u2603"
    s_empty = ""
    str_ident = [
        (str(s_empty), str(s_empty) is s_empty),
        (str(s_inline), str(s_inline) is s_inline),
        (str(s_heap), str(s_heap) is s_heap),
        (str(s_unicode), str(s_unicode) is s_unicode),
    ]

    # bool and None
    out_bool_none = [str(True), str(False), str(None)]

    # Subclasses & custom objects MUST NOT bypass __str__
    mi = MyInt(42)
    ms = MyStr("hi")
    psi = PlainSubInt(7)
    pss = PlainSubStr("yo")
    out_sub = [
        str(mi),
        type(str(mi)) is str,
        str(ms),
        type(str(ms)) is str,
        str(psi),
        type(str(psi)) is str,
        str(pss),
        type(str(pss)) is str,
        str(pss) is pss,
        str(CustomStrObj("k")),
        expect_err(lambda: str(FailingStrObj()), ValueError),
    ]

    # sys.set_int_max_str_digits: i64 always succeeds (< 640 digits), BigInt enforces limit
    old_limit = sys.get_int_max_str_digits()
    try:
        sys.set_int_max_str_digits(640)
        i64_ok = (str((1 << 63) - 1), str(-(1 << 63)))
        big_err = expect_err(lambda: str(10**700), ValueError)
    finally:
        sys.set_int_max_str_digits(old_limit)

    print("str_ints:", out_ints)
    print("str_ident:", str_ident)
    print("str_bool_none:", out_bool_none)
    print("str_sub:", out_sub)
    print("str_max_digits:", i64_ok, big_err.split(":")[0])


run_str_fast_edge_cases()


# ── 2. Shadowed str (local, global mid-loop, builtins.str, custom mapping) ────
def run_str_shadowing():
    # Local shadow
    def local_shadow(x):
        str = lambda v: f"local:{v}"
        return [str(v) for v in x]

    out_local = local_shadow([1, True, None, "a"])

    # Global shadow mid-loop
    ns = {}
    exec(
        """
def loop_str(items):
    res = []
    for idx, x in enumerate(items):
        if idx == 2:
            globals()['str'] = lambda v: f'g:{v}'
        res.append(str(x))
    return res
""",
        ns,
    )
    out_global_mid = ns["loop_str"]([1, 2, 3, 4])

    # builtins.str override
    orig_str = builtins.str
    try:
        def call_str(v):
            return str(v)

        before = call_str(123)
        builtins.str = lambda v: f"b:{v}"
        during = call_str(123)
    finally:
        builtins.str = orig_str
    after = call_str(123)

    # Custom Mapping locals in exec
    class CustomMap(collections.abc.Mapping):
        def __init__(self, data):
            self._d = data

        def __getitem__(self, k):
            return self._d[k]

        def __iter__(self):
            return iter(self._d)

        def __len__(self):
            return len(self._d)

    out_map = eval("str(42)", {}, CustomMap({"str": lambda v: f"map:{v}"}))
    print("str_shadow:", out_local, out_global_mid, (before, during, after), out_map)


run_str_shadowing()


# ── 3. type(x) is T / is not T / if type(x) is T across all types ─────────────
class FakeClassProp:
    @property
    def __class__(self):
        return int


class Meta(type):
    pass


class WithMeta(metaclass=Meta):
    pass


class PlainUser:
    pass


NoneType = type(None)
NON_CLASS_TARGET = 42
NONE_TARGET = None


def check_type_is_all():
    samples = [
        0,
        123456,
        (1 << 63) - 1,
        -(1 << 63),
        1 << 80,
        True,
        False,
        None,
        "",
        "abc",
        "long_heap_string_value",
        1.5,
        [1, 2],
        (),
        (1,),
        (1, 2),
        (1, 2, 3),
        (1, 2, 3, 4),
        {"a": 1},
        {1, 2},
        b"bytes",
        MyInt(5),
        MyStr("x"),
        PlainUser(),
        FakeClassProp(),
        int,
        WithMeta,
        len,
        check_type_is_all,
        sys,
    ]
    rows = []
    for x in samples:
        a = type(x) is int
        b = type(x) is bool
        c = type(x) is str
        d = type(x) is NoneType
        e = type(x) is float
        f = type(x) is list
        g = type(x) is tuple
        h = type(x) is dict
        i = type(x) is PlainUser
        j = type(x) is MyInt
        k = type(x) is type
        l = type(x) is Meta
        m = type(x) is not int
        n = type(x) is NON_CLASS_TARGET
        o = type(x) is NONE_TARGET
        p = type(x) is type(None)

        # Conditional jump forms (both true and false branches)
        if type(x) is int:
            br_is = 1
        else:
            br_is = 0
        if type(x) is not int:
            br_not = 1
        else:
            br_not = 0
        assert (br_is == 1) == a
        assert (br_not == 1) == m
        assert m == (not a)
        rows.append((a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p))
    print("type_is_all_count:", len(rows), "ints:", sum(r[0] for r in rows), "bools:", sum(r[1] for r in rows), "tuples:", sum(r[6] for r in rows))
    print("type_is_all_rows:", rows)


check_type_is_all()


# ── 4. Loop fusion, while type(x) is int, dead-temp-Move DCE ──────────────────
def run_loop_and_dce():
    # Warm loop with both TypeIsGlobal and TypeIsGlobalJump + rotated ForIterBack
    items = [0, 1, "a", True, None, 2, MyInt(3), 4]
    c_is = 0
    c_not = 0
    flags = []
    for x in items:
        flags.append(type(x) is int)
        if type(x) is int:
            c_is += 1
        if type(x) is not int:
            c_not += 1

    # while loop condition fused into TypeIsGlobalJump
    seq = [1, 2, 3, "stop", 4]
    idx = 0
    cur = seq[0]
    w_count = 0
    while type(cur) is int:
        w_count += 1
        idx += 1
        cur = seq[idx]

    # Same temp reused before loop and dead-assigned inside loop
    pre = len(items)
    acc = 0
    for i in range(pre):
        _ = type(i) is int
        acc += 1

    print("loop_dce:", flags, c_is, c_not, w_count, acc)


run_loop_and_dce()


# ── 5. Shadowed type / T (local, global mid-loop, builtins.type, mapping) ─────
def run_type_shadowing():
    # Local type shadow
    def local_type_shadow(x):
        type = lambda v: str
        return (type(x) is str, True if type(x) is str else False)

    out_local_type = local_type_shadow(123)

    # Local T shadow
    def local_t_shadow(x):
        int = str
        return (type(x) is int, True if type(x) is int else False)

    out_local_t = (local_t_shadow(123), local_t_shadow("abc"))

    # Global T reassigned mid-loop (tests global_cache invalidation!)
    ns1 = {}
    exec(
        """
T = int
def loop_rebind_t(items):
    out = []
    for i, x in enumerate(items):
        if i == 2:
            globals()['T'] = str
        out.append((type(x) is T, 1 if type(x) is T else 0))
    return out
""",
        ns1,
    )
    out_rebind_t = ns1["loop_rebind_t"]([1, "a", 2, "b"])

    # Global type reassigned mid-loop + side-effecting type mutating T!
    ns2 = {}
    exec(
        """
T = int
log = []
def fake_type(v):
    global T
    log.append(('call', v))
    T = str
    return str

def loop_rebind_type(items):
    out = []
    for i, x in enumerate(items):
        if i == 2:
            globals()['type'] = fake_type
        out.append((type(x) is T, 1 if type(x) is T else 0))
    return out, log
""",
        ns2,
    )
    out_rebind_type = ns2["loop_rebind_type"]([1, 2, 3, 4])

    # builtins.type override
    orig_type = builtins.type
    try:
        def check_builtin_type(v):
            return (type(v) is int, 1 if type(v) is int else 0)

        t_before = check_builtin_type(1)
        builtins.type = lambda v: str
        t_during = check_builtin_type(1)
    finally:
        builtins.type = orig_type
    t_after = check_builtin_type(1)

    # exec / eval with custom Mapping locals
    class CustomMap(collections.abc.Mapping):
        def __init__(self, data):
            self._d = data

        def __getitem__(self, k):
            return self._d[k]

        def __iter__(self):
            return iter(self._d)

        def __len__(self):
            return len(self._d)

    out_map1 = eval("type(1) is int", {}, CustomMap({"int": str}))
    out_map2 = eval("type(1) is str", {}, CustomMap({"type": lambda v: str}))
    print(
        "type_shadow:",
        out_local_type,
        out_local_t,
        out_rebind_t,
        out_rebind_type,
        (t_before, t_during, t_after),
        (out_map1, out_map2),
    )


run_type_shadowing()


# ── 6. Exact error parity, evaluation order, and multi-line line numbers ──────
def run_error_order_and_lines():
    # T undefined -> NameError
    def undef_t(x):
        return type(x) is UNDEFINED_TARGET_CLASS

    def undef_t_jump(x):
        if type(x) is UNDEFINED_TARGET_CLASS:
            return 1
        return 0

    e_undef_t = expect_err(lambda: undef_t(1), NameError)
    e_undef_tj = expect_err(lambda: undef_t_jump(1), NameError)

    # arg unset -> UnboundLocalError
    def unset_arg(flag):
        if flag:
            x = 1
        return type(x) is int

    def unset_arg_jump(flag):
        if flag:
            x = 1
        if type(x) is int:
            return 1
        return 0

    e_unset = expect_err(lambda: unset_arg(False), UnboundLocalError)
    e_unset_j = expect_err(lambda: unset_arg_jump(False), UnboundLocalError)

    # type(unset) is UNDEFINED_T: type defined -> UnboundLocalError MUST beat NameError(T)!
    def unset_vs_undef_t(flag):
        if flag:
            x = 1
        return type(x) is UNDEFINED_TARGET_CLASS

    def unset_vs_undef_t_jump(flag):
        if flag:
            x = 1
        if type(x) is UNDEFINED_TARGET_CLASS:
            return 1
        return 0

    e_order1 = expect_err(lambda: unset_vs_undef_t(False), UnboundLocalError)
    e_order1_j = expect_err(lambda: unset_vs_undef_t_jump(False), UnboundLocalError)

    # type undefined AND arg unset AND T undefined: NameError('type') MUST beat UnboundLocalError!
    ns_no_type = {"__builtins__": {}}
    exec(
        """
def f(flag):
    if flag:
        x = 1
    return type(x) is UNDEFINED_TARGET_CLASS

def g(flag):
    if flag:
        x = 1
    if type(x) is UNDEFINED_TARGET_CLASS:
        return 1
    return 0
""",
        ns_no_type,
    )
    e_order2 = expect_err(lambda: ns_no_type["f"](False), NameError)
    e_order2_j = expect_err(lambda: ns_no_type["g"](False), NameError)

    # Multi-line expression must report exact failing line!
    ns_ml = {}
    exec(
        "def ml(x):\n"
        "    return (\n"
        "        type(x)\n"
        "        is\n"
        "        UNDEFINED_ML_T\n"
        "    )\n",
        ns_ml,
    )
    try:
        ns_ml["ml"](1)
    except NameError as e:
        tb = e.__traceback__
        while tb.tb_next is not None:
            tb = tb.tb_next
        ml_lineno = tb.tb_lineno

    # Inside try/except inside a loop (tests exc_table compaction & remapping!)
    def caught_in_loop(items):
        out = []
        for x in items:
            try:
                if x == 1:
                    if type(x) is UNDEFINED_IN_TRY:
                        out.append("yes")
                else:
                    out.append(type(x) is int)
            except NameError:
                out.append("caught")
        return out

    print("err_undef_t:", e_undef_t, e_undef_tj)
    print("err_unset:", e_unset, e_unset_j)
    print("err_order1:", e_order1, e_order1_j)
    print("err_order2:", e_order2, e_order2_j)
    print("err_ml_lineno:", ml_lineno)
    print("err_try_loop:", caught_in_loop([0, 1, "a", 1, 2]))


run_error_order_and_lines()


# ── 7. sys.setprofile, sys.settrace, and sys.monitoring ───────────────────────
def run_hooks_parity():
    def target_fn(items):
        c = 0
        s = ""
        for x in items:
            if type(x) is int:
                s = str(x)
                c += 1
            b = type(x) is str
            if b:
                c += 10
        return c, s

    # sys.setprofile
    prof_events = []

    def profiler(frame, event, arg):
        if frame.f_code.co_name == "target_fn":
            if event in ("c_call", "c_return"):
                prof_events.append((event, getattr(arg, "__name__", repr(arg))))
            else:
                prof_events.append((event, frame.f_code.co_name))

    sys.setprofile(profiler)
    try:
        res_prof = target_fn([1, "a", 2])
    finally:
        sys.setprofile(None)

    # sys.settrace
    trace_lines = []

    def tracer(frame, event, arg):
        if frame.f_code.co_name == "target_fn":
            if event == "line":
                trace_lines.append(frame.f_lineno - frame.f_code.co_firstlineno)
            return tracer
        return None

    sys.settrace(tracer)
    try:
        res_trace = target_fn([1, "a", 2])
    finally:
        sys.settrace(None)

    # sys.monitoring CALL + C_RETURN + BRANCH
    mon = sys.monitoring
    TOOL = mon.DEBUGGER_ID
    mon_calls = []
    mon_creturns = []
    mon_branches = 0

    def on_call(code, offset, callable_obj, arg0):
        if code is target_fn.__code__:
            mon_calls.append((getattr(callable_obj, "__name__", str(callable_obj)), arg0))

    def on_creturn(code, offset, callable_obj, arg0):
        if code is target_fn.__code__:
            mon_creturns.append((getattr(callable_obj, "__name__", str(callable_obj)), arg0))

    def on_branch(code, offset, dest):
        nonlocal mon_branches
        if code is target_fn.__code__:
            mon_branches += 1

    mon.use_tool_id(TOOL, "b5_test")
    try:
        mon.register_callback(TOOL, mon.events.CALL, on_call)
        mon.register_callback(TOOL, mon.events.C_RETURN, on_creturn)
        mon.register_callback(TOOL, mon.events.BRANCH, on_branch)
        mon.set_local_events(
            TOOL,
            target_fn.__code__,
            mon.events.CALL | mon.events.BRANCH,
        )
        res_mon = target_fn([1, "a", 2])
    finally:
        mon.set_local_events(TOOL, target_fn.__code__, 0)
        mon.register_callback(TOOL, mon.events.CALL, None)
        mon.register_callback(TOOL, mon.events.C_RETURN, None)
        mon.register_callback(TOOL, mon.events.BRANCH, None)
        mon.free_tool_id(TOOL)

    print("hooks_prof:", res_prof, prof_events)
    print("hooks_trace:", res_trace, trace_lines)
    print("hooks_mon_calls:", res_mon, mon_calls)
    print("hooks_mon_creturns:", mon_creturns)
    print("hooks_mon_branches_positive:", mon_branches > 0)


run_hooks_parity()
