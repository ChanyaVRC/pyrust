"""CPython 3.12.3 parity tests for Phase 4C-MIR (#4186):
1. Multi-use `elided_const` in `mir/lower_bytecode/emit.rs` (elide `MirOp::Const`
   whenever ALL uses across all blocks, terminators, and edge args are `BinOp`
   RHS with `lhs != rhs`).
2. Expanded `Call` base forwarding to `Terminator::Return` and
   `Terminator::Branch` (plus skipping no-op `elided_const`s) in
   `mir/lower_bytecode/emit_ops.rs`.
"""

import dis
import io
import sys
import weakref


def section(name):
    print(f"=== {name} ===")


# 1. Multi-use constants across types, branches, loops, and mixed non-RHS uses
section("multi_use_consts")


def test_multi_use_consts():
    # Straight-line multi-use int, large int, float, str, bytes, bool, None, bigint, complex
    def multi_int(x, y):
        c1 = 1
        c2 = 100000
        a = x + c1
        b = y + c1
        d = a + c2
        e = b - c2
        return (a, b, d, e, x * 3 + y * 3)

    def multi_types(x, s, b, z, obj):
        f1 = x + 0.5
        f2 = f1 * 0.5
        s1 = s + "!"
        s2 = s1 + "!"
        b1 = b + b"?"
        b2 = b1 + b"?"
        z1 = z + 2j
        z2 = z1 - 2j
        big = 10**40
        bg1 = x + big
        bg2 = bg1 - big
        n1 = obj is None
        n2 = obj is not None
        t1 = (x == True)
        t2 = (x != True)
        return (f1, f2, s1, s2, b1, b2, z1, z2, bg1, bg2, n1, n2, t1, t2)

    # Cross-block and loop uses of a dominating constant
    def cross_block_and_loop(xs, flag):
        step = 100000
        acc = 0
        for v in xs:
            if flag:
                acc += step
                acc = acc + v
            else:
                acc -= step
                acc = acc + v
            if v > 0:
                acc = acc + step
        return acc

    # Negative / guard cases: constant used as LHS, Call arg, Return, or phi/edge arg
    # alongside BinOp RHS uses MUST NOT be wrongly elided.
    def const_mixed_uses(x, flag):
        k = 77777
        r_rhs1 = x + k
        r_rhs2 = x * k
        r_lhs = k - x
        r_call = abs(k)
        r_phi = k if flag else x
        return (r_rhs1, r_rhs2, r_lhs, r_call, r_phi, k)

    # Self-operand BinOp (`lhs == rhs` with a constant)
    def const_self_binop(flag):
        k = 123456
        a = k + k
        b = (k + 1) + (k + 1)
        return (a, b, k if flag else 0)

    # Augmented assignments with small and large ints, floats, strings
    def aug_multi(x, y, s):
        x += 1
        x += 1
        y += 100000
        y -= 100000
        y *= 3
        y *= 3
        s += "ab"
        s += "ab"
        return (x, y, s)

    # Special float constants (-0.0, inf, nan)
    def special_floats(x):
        a = x + -0.0
        b = x - -0.0
        c = x + float("inf")
        d = x + float("nan")
        return (a, b, c, d != d)

    print("multi_int:", multi_int(10, 20))
    print("multi_types_none:", multi_types(1, "hi", b"hi", 1 + 1j, None))
    print("multi_types_obj:", multi_types(2, "ok", b"ok", 3 - 4j, 42))
    print("cross_t:", cross_block_and_loop([1, -2, 3, 0, 5], True))
    print("cross_f:", cross_block_and_loop([1, -2, 3, 0, 5], False))
    print("mixed_t:", const_mixed_uses(10, True))
    print("mixed_f:", const_mixed_uses(10, False))
    print("self_binop:", const_self_binop(True), const_self_binop(False))
    print("aug_multi:", aug_multi(5, 7, "z"))
    print("special_floats:", special_floats(0.0))


test_multi_use_consts()


# 2. Custom dunders (__add__, __radd__, __iadd__) and exact exception order
section("custom_dunders_and_aug")


def test_custom_dunders():
    log = []

    class CustomNum:
        def __init__(self, v, boom_at=None):
            self.v = v
            self.boom_at = boom_at

        def __add__(self, other):
            log.append(("add", self.v, other))
            if self.boom_at == other:
                raise ValueError(f"add_boom:{other}")
            return CustomNum(self.v + other, self.boom_at)

        def __radd__(self, other):
            log.append(("radd", other, self.v))
            return CustomNum(other + self.v, self.boom_at)

        def __iadd__(self, other):
            log.append(("iadd", self.v, other))
            if self.boom_at == other:
                raise RuntimeError(f"iadd_boom:{other}")
            self.v += other
            return self

        def __repr__(self):
            return f"CustomNum({self.v})"

    def run_custom(a, b, c):
        step = 100000
        r1 = a + step
        r2 = b + step
        r3 = step + a
        c += step
        c += 1
        c += 1
        return (r1.v, r2.v, r3.v, c.v)

    c_obj = CustomNum(5)
    c_id = id(c_obj)
    res = run_custom(CustomNum(1), CustomNum(2), c_obj)
    print("custom_res:", res, "same_id:", id(c_obj) == c_id)
    print("custom_log:", log)

    # Exception order inside multi-use const BinOp
    log.clear()
    try:
        run_custom(CustomNum(1, boom_at=100000), CustomNum(2), CustomNum(3))
    except Exception as e:
        print("custom_err_add:", type(e).__name__, str(e), log)

    log.clear()
    try:
        run_custom(CustomNum(1), CustomNum(2), CustomNum(3, boom_at=1))
    except Exception as e:
        print("custom_err_iadd:", type(e).__name__, str(e), log)

    # Mutable attribute augmented assign with multi-use constant
    class Holder:
        def __init__(self, x):
            self.x = x

    def holder_aug(h1, h2):
        h1.x += 100000
        h2.x += 100000
        h1.x += 1
        h2.x += 1
        return (h1.x, h2.x)

    print("holder_aug:", holder_aug(Holder(10), Holder(20)))


test_custom_dunders()


# 3. Call base forwarding to Return and Branch (and post-call elided_const BinOp)
section("call_forwarding")


def test_call_forwarding():
    # Return forwarding: 0, 1, 2, 3 args; local callee; global callee; closure callee
    def ret0(fn_):
        return fn_()

    def ret1(fn_, x):
        return fn_(x)

    def ret2(fn_, x, y):
        return fn_(x, y)

    def ret_after_binop_const(fn_, x):
        return fn_(x) + 1

    def ret_after_binop_large(fn_, x):
        return fn_(x) + 100000

    def ret_global_len(x):
        return len(x)

    def ret_closure(x):
        bias = 100

        def add_bias(v):
            return v + bias

        def inner(v):
            return add_bias(v)

        return inner(x)

    # Branch forwarding: if/else, ternary, loop condition, edge copies (phi args)
    def br_ternary(fn_, x):
        return 1 if fn_(x) else 2

    def br_if_else_phi(fn_, x, a, b):
        if fn_(x):
            res = a + 1
        else:
            res = b + 2
        return res

    def br_while_loop(pred, step, x):
        acc = 0
        while pred(x):
            acc += x
            x = step(x)
        return acc

    def br_nested_and_break(fn_, xs):
        out = []
        for x in xs:
            if fn_(x):
                out.append(x)
            else:
                if x < 0:
                    break
        return out

    # Multi-use call result (MUST NOT lose value after Branch)
    def br_multi_use(fn_, x, fallback):
        v = fn_(x)
        if v:
            return ("truthy", v)
        return ("falsy", v, fallback)

    # Call in try/except with Return (PopExcept intervenes) and with Branch (no PopExcept before Branch)
    def try_ret(fn_, x):
        try:
            return fn_(x)
        except ValueError as e:
            return ("caught_ret", str(e))

    def try_branch(fn_, x):
        try:
            if fn_(x):
                return "yes"
            return "no"
        except ValueError as e:
            return ("caught_br", str(e))

    # Custom __bool__ (normal & raising) on forwarded Branch
    class BoolObj:
        def __init__(self, val, boom=False):
            self.val = val
            self.boom = boom

        def __bool__(self):
            if self.boom:
                raise KeyError("bool_boom")
            return self.val

    def make_bool(v):
        if v == "boom":
            return BoolObj(True, boom=True)
        return BoolObj(bool(v))

    def boom_fn(x):
        raise ValueError(f"boom:{x}")

    print("ret0:", ret0(lambda: 42))
    print("ret1:", ret1(lambda v: v * 3, 7))
    print("ret2:", ret2(lambda a, b: a * 10 + b, 3, 4))
    print("ret_binop1:", ret_after_binop_const(lambda v: v * 2, 9))
    print("ret_binop_lg:", ret_after_binop_large(lambda v: v * 2, 9))
    print("ret_len:", ret_global_len([1, 2, 3, 4]))
    print("ret_closure:", ret_closure(23))
    print("br_ternary:", br_ternary(lambda v: v > 0, 5), br_ternary(lambda v: v > 0, -1))
    print("br_phi:", br_if_else_phi(bool, 1, 10, 20), br_if_else_phi(bool, 0, 10, 20))
    print("br_while:", br_while_loop(lambda v: v > 0, lambda v: v - 1, 5))
    print("br_break:", br_nested_and_break(lambda v: v > 0, [3, 0, 2, -1, 99]))
    print("br_multi:", br_multi_use(lambda v: v, [1, 2], "fb"), br_multi_use(lambda v: v, [], "fb"))
    print("try_ret:", try_ret(lambda v: v + 1, 4), try_ret(boom_fn, 4))
    print("try_br:", try_branch(lambda v: v > 0, 1), try_branch(lambda v: v > 0, 0), try_branch(boom_fn, 1))
    print("bool_ok:", br_ternary(make_bool, 1), br_ternary(make_bool, 0))
    try:
        br_ternary(make_bool, "boom")
    except Exception as e:
        print("bool_boom:", type(e).__name__, str(e))


test_call_forwarding()


# 4. Side effects, aliasing, UnboundLocalError, and temporary lifetime (__del__)
section("side_effects_and_lifetimes")


def test_side_effects_and_lifetimes():
    # Side-effecting callee mutating closure cell & global
    state = [0]

    def mut_callee(x):
        state[0] += x
        return state[0] > 5

    def call_and_branch_side_effect(fn_, x):
        before = state[0]
        if fn_(x):
            return ("gt", before, state[0])
        return ("le", before, state[0])

    print("se1:", call_and_branch_side_effect(mut_callee, 3))
    print("se2:", call_and_branch_side_effect(mut_callee, 4))

    # UnboundLocalError when callee is unbound
    def unbound_ret(flag, x):
        if flag:
            fn_ = lambda v: v + 1
        return fn_(x)

    def unbound_branch(flag, x):
        if flag:
            fn_ = lambda v: v > 0
        if fn_(x):
            return 1
        return 2

    for name, thunk in [
        ("unbound_ret", lambda: unbound_ret(False, 5)),
        ("unbound_branch", lambda: unbound_branch(False, 5)),
    ]:
        try:
            thunk()
            print(name, "NO_ERR")
        except Exception as e:
            print(name, type(e).__name__)
    print("unbound_ok:", unbound_ret(True, 5), unbound_branch(True, 5))

    # Deterministic refcounting / __del__ on forwarded Branch temporary
    del_log = []

    class Tracked:
        def __init__(self, tag, truth):
            self.tag = tag
            self.truth = truth

        def __bool__(self):
            del_log.append(("bool", self.tag))
            return self.truth

        def __del__(self):
            del_log.append(("del", self.tag))

    def check_drop_on_branch(factory, tag, truth):
        if factory(tag, truth):
            del_log.append(("then", tag))
            return True
        del_log.append(("else", tag))
        return False

    r_t = check_drop_on_branch(Tracked, "T", True)
    r_f = check_drop_on_branch(Tracked, "F", False)
    print("drop_branch:", r_t, r_f, del_log)

    # Weakref check on forwarded Return
    def make_refable():
        class R:
            pass

        return R()

    def passthrough(fn_):
        return fn_()

    obj = passthrough(make_refable)
    wr = weakref.ref(obj)
    alive_before = wr() is not None
    del obj
    alive_after = wr() is not None
    print("weakref:", alive_before, alive_after)


test_side_effects_and_lifetimes()


# 5. Observability: sys.settrace, sys.setprofile, sys.monitoring, dis.dis
section("observability")


def obs_ret(fn_, x):
    return fn_(x)


def obs_multiline_ret(fn_, x):
    return (
        fn_(x)
    )


def obs_branch(fn_, x):
    if fn_(x):
        return x + 100000
    return x - 100000


def obs_multi_const(x):
    a = x + 100000
    b = a + 100000
    c = b - 100000
    return c


def obs_helper(v):
    return v > 0


# sys.settrace
trace_log = []


def trace_fn(frame, event, arg):
    name = frame.f_code.co_name
    if name in ("obs_ret", "obs_multiline_ret", "obs_branch", "obs_multi_const", "obs_helper"):
        if event in ("call", "line", "return"):
            trace_log.append((name, event, frame.f_lineno - frame.f_code.co_firstlineno))
    return trace_fn


sys.settrace(trace_fn)
try:
    o1 = obs_ret(obs_helper, 5)
    o2 = obs_multiline_ret(obs_helper, -1)
    o3 = obs_branch(obs_helper, 5)
    o4 = obs_branch(obs_helper, -1)
    o5 = obs_multi_const(7)
finally:
    sys.settrace(None)

print("obs_vals:", (o1, o2, o3, o4, o5))
print("trace_log:", trace_log)

# sys.setprofile
prof_log = []


def prof_fn(frame, event, arg):
    name = frame.f_code.co_name
    if name in ("obs_ret", "obs_branch", "obs_helper") and event in ("call", "return"):
        prof_log.append((name, event))


sys.setprofile(prof_fn)
try:
    p1 = obs_ret(obs_helper, 3)
    p2 = obs_branch(obs_helper, 0)
finally:
    sys.setprofile(None)

print("prof_vals:", (p1, p2))
print("prof_log:", prof_log)

# sys.monitoring
if hasattr(sys, "monitoring"):
    mon = sys.monitoring
    tool_id = 3
    mon_log = []
    mon.use_tool_id(tool_id, "p4c_test")
    try:
        mon.register_callback(
            tool_id,
            mon.events.PY_START,
            lambda code, off: mon_log.append(("start", code.co_name))
            if code.co_name in ("obs_ret", "obs_branch", "obs_helper")
            else None,
        )
        mon.register_callback(
            tool_id,
            mon.events.PY_RETURN,
            lambda code, off, val: mon_log.append(("ret", code.co_name))
            if code.co_name in ("obs_ret", "obs_branch", "obs_helper")
            else None,
        )
        mon.set_events(tool_id, mon.events.PY_START | mon.events.PY_RETURN)
        m1 = obs_ret(obs_helper, 3)
        m2 = obs_branch(obs_helper, 0)
    finally:
        mon.set_events(tool_id, 0)
        mon.free_tool_id(tool_id)
    print("mon_vals:", (m1, m2))
    print("mon_log:", mon_log)

# dis.dis smoke test
for fn in (obs_ret, obs_branch, obs_multi_const):
    buf = io.StringIO()
    dis.dis(fn, file=buf)
    print(f"dis_{fn.__name__}_ok:", len(buf.getvalue()) > 0)
