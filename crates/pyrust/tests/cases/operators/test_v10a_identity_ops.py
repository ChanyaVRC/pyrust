# Issue #3917: identity fast arms for `is` and `is not` in BinOp and CmpJump.
# Covers statement/expression form (`x = a is b`) and branch form (`if a is b:`),
# hot loops past cache warm-up, separate `type()` calls, bound methods, floats,
# custom `__eq__` immunity, unbound local diagnostics, and `sys.settrace`.
import sys


def show(label, value):
    print(f"{label}: {type(value).__name__}:{value!r}")


def trap(label, fn):
    try:
        show(label, fn())
    except Exception as e:
        print(f"{label}: {type(e).__name__}: {e}")


class Base:
    def f(self):
        return 1


class Sub(Base):
    pass


class EqTrap:
    def __eq__(self, other):
        raise AssertionError("__eq__ must not be called by is / is not")

    def __ne__(self, other):
        raise AssertionError("__ne__ must not be called by is / is not")


# --- Statement / BinOp form (`a is b`, `a is not b`) ------------------------
def binop_is(a, b):
    return a is b


def binop_is_not(a, b):
    return a is not b


def binop_alias(a, b):
    a = a is b
    return a


def binop_hot_types(xs, target):
    same = 0
    diff = 0
    for x in xs:
        r1 = type(x) is target
        r2 = type(x) is not target
        if r1:
            same += 1
        if r2:
            diff += 1
    return same, diff


# --- Branch / CmpJump form (`if a is b:`, `if a is not b:`) -----------------
def branch_is(a, b):
    if a is b:
        return True
    return False


def branch_is_not(a, b):
    if a is not b:
        return True
    return False


def branch_hot_types(xs, target):
    same = 0
    diff = 0
    for x in xs:
        if type(x) is target:
            same += 1
        if type(x) is not target:
            diff += 1
    return same, diff


def branch_type_is_global_int(xs):
    hits = 0
    misses = 0
    for x in xs:
        if type(x) is int:
            hits += 1
        if type(x) is not int:
            misses += 1
    return hits, misses


def branch_const_ellipsis(xs):
    hits = 0
    misses = 0
    for x in xs:
        if x is ...:
            hits += 1
        if x is not ...:
            misses += 1
    return hits, misses


# Warm both BinOp and CmpJump sites well past inline-cache thresholds.
b_inst = Base()
s_inst = Sub()
eq_a = EqTrap()
eq_b = EqTrap()
big_a = (10**30) + 1
big_b = (10**30) + 1
f_val = float("1.5")
nan_val = float("nan")
pos_zero = 0.0
neg_zero = -0.0
list_a = [1, 2]
list_b = [1, 2]

pairs = [
    ("none_same", None, None),
    ("none_false", None, False),
    ("bool_true", True, True),
    ("bool_false", False, False),
    ("bool_diff", True, False),
    ("bool_int_1", True, 1),
    ("bool_int_0", False, 0),
    ("small_int", 42, 42),
    ("diff_int", 42, 43),
    ("big_int_same", big_a, big_a),
    ("big_int_diff", big_a, big_b),
    ("float_same", f_val, f_val),
    ("float_nan_same", nan_val, nan_val),
    ("float_nan_diff", nan_val, float("nan")),
    ("float_pos_neg_zero", pos_zero, neg_zero),
    ("float_int", 1.0, 1),
    ("list_same", list_a, list_a),
    ("list_diff", list_a, list_b),
    ("cls_int", int, int),
    ("cls_diff", int, str),
    ("cls_user", Base, Base),
    ("cls_sub", Sub, Base),
    ("inst_same", b_inst, b_inst),
    ("inst_diff", b_inst, Base()),
    ("eq_trap_same", eq_a, eq_a),
    ("eq_trap_diff", eq_a, eq_b),
    ("ellipsis_same", ..., ...),
    ("ellipsis_none", ..., None),
]

for _ in range(100):
    for _, a, b in pairs:
        binop_is(a, b)
        binop_is_not(a, b)
        branch_is(a, b)
        branch_is_not(a, b)

for label, a, b in pairs:
    show(
        label,
        (
            binop_is(a, b),
            binop_is_not(a, b),
            binop_alias(a, b),
            branch_is(a, b),
            branch_is_not(a, b),
        ),
    )

# Separate type() calls (opaque class wrappers) on primitives, user instances, subclasses
show("type_int_same", (type(1) is int, type(1) is not int, type(1) is type(2)))
show("type_bool_int", (type(True) is bool, type(True) is int, type(True) is not int))
show("type_none", (type(None) is type(None), type(None) is not type(None)))
show("type_base", (type(b_inst) is Base, type(b_inst) is type(Base())))
show("type_sub", (type(s_inst) is Sub, type(s_inst) is Base, type(s_inst) is not Base))
show("type_sub_vs_base", (type(s_inst) is type(b_inst), type(s_inst) is not type(b_inst)))

mixed = [1, True, 2, "x", b_inst, s_inst, None, 3.5] * 30
show("binop_hot_int", binop_hot_types(mixed, int))
show("binop_hot_base", binop_hot_types(mixed, Base))
show("binop_hot_sub", binop_hot_types(mixed, Sub))
show("branch_hot_int", branch_hot_types(mixed, int))
show("branch_hot_base", branch_hot_types(mixed, Base))
show("branch_hot_sub", branch_hot_types(mixed, Sub))
show("branch_global_int", branch_type_is_global_int(mixed))
show("branch_const_ellipsis", branch_const_ellipsis([..., 1, None, ..., "a"] * 30))

# Bound methods: `a.f is a.f` must stay False while `m = a.f; m is m` is True.
m = b_inst.f
show("bound_method_fresh", (b_inst.f is b_inst.f, b_inst.f is not b_inst.f))
show("bound_method_alias", (m is m, m is not m))
show(
    "bound_method_branch",
    (
        True if b_inst.f is b_inst.f else False,
        True if b_inst.f is not b_inst.f else False,
        True if m is m else False,
        True if m is not m else False,
    ),
)

# Unbound local errors (both BinOp and CmpJump / CmpJumpConst)
def unbound_lhs_binop_is():
    res = a is int
    a = int
    return res


def unbound_rhs_binop_is():
    a = int
    res = a is b
    b = int
    return res


def unbound_lhs_binop_is_not():
    res = a is not int
    a = int
    return res


def unbound_rhs_binop_is_not():
    a = int
    res = a is not b
    b = int
    return res


def unbound_lhs_branch_is():
    if a is int:
        return 1
    a = int
    return 0


def unbound_rhs_branch_is():
    a = int
    if a is b:
        return 1
    b = int
    return 0


def unbound_lhs_branch_is_not():
    if a is not int:
        return 1
    a = int
    return 0


def unbound_lhs_const_branch():
    if a is ...:
        return 1
    a = ...
    return 0


trap("unbound_lhs_binop_is", unbound_lhs_binop_is)
trap("unbound_rhs_binop_is", unbound_rhs_binop_is)
trap("unbound_lhs_binop_is_not", unbound_lhs_binop_is_not)
trap("unbound_rhs_binop_is_not", unbound_rhs_binop_is_not)
trap("unbound_lhs_branch_is", unbound_lhs_branch_is)
trap("unbound_rhs_branch_is", unbound_rhs_branch_is)
trap("unbound_lhs_branch_is_not", unbound_lhs_branch_is_not)
trap("unbound_lhs_const_branch", unbound_lhs_const_branch)


# sys.settrace line events must remain unchanged
def traced_identity(v):
    r1 = type(v) is int
    r2 = type(v) is not str
    if type(v) is int:
        tag = "int"
    else:
        tag = "other"
    return (r1, r2, tag)


base_line = traced_identity.__code__.co_firstlineno
events = []


def tracer(frame, event, arg):
    if frame.f_code is traced_identity.__code__:
        events.append((event, frame.f_lineno - base_line))
    return tracer


sys.settrace(tracer)
try:
    t1 = traced_identity(7)
    t2 = traced_identity("hi")
finally:
    sys.settrace(None)

show("traced_results", (t1, t2))
show("traced_events", events)
