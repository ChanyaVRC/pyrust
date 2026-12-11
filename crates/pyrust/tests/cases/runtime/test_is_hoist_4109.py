"""Adversarial parity for `is` / `is not` identity ops (#4109).

The VM hoists identity comparison ahead of the BinOp inline-cache borrow; the
unset-operand diagnostics, identity semantics and "never calls __eq__"
guarantees must stay byte-identical to CPython 3.12.3.
"""

import sys
import traceback


def show(label, thunk):
    try:
        print(label, repr(thunk()))
    except BaseException as exc:
        tb = exc.__traceback__
        while tb.tb_next is not None:
            tb = tb.tb_next
        print(label, type(exc).__name__, exc, "line", tb.tb_lineno)


# --- unset operands: exact UnboundLocalError / NameError -----------------------
def lhs_unset():
    if False:
        a = 1
    b = 2
    return a is b


def rhs_unset():
    a = 1
    if False:
        b = 2
    return a is not b


def both_unset():
    if False:
        a = b = 1
    return a is b


def deleted_local():
    a = object()
    b = a
    del a
    return a is b


def unset_in_loop():
    out = []
    one = 1
    for i in range(3):
        if i == 2:
            del i
        try:
            out.append(i is one)
        except UnboundLocalError as exc:
            out.append(str(exc))
    return out


show("lhs_unset", lhs_unset)
show("rhs_unset", rhs_unset)
show("both_unset", both_unset)
show("deleted_local", deleted_local)
show("unset_in_loop", unset_in_loop)


one_g = 1


def global_unset():
    return missing_global_a is missing_global_b


def global_unset_rhs():
    return one_g is not missing_global_c


show("global_unset", global_unset)
show("global_unset_rhs", global_unset_rhs)


def cell_unset():
    def inner():
        return later is None

    r = []
    try:
        inner()
    except NameError as exc:
        r.append((type(exc).__name__, str(exc)))
    later = None
    r.append(inner())
    return r


show("cell_unset", cell_unset)


# Traceback text (line + caret) for an unset operand.
def tb_text():
    try:
        lhs_unset()
    except UnboundLocalError:
        lines = traceback.format_exc().splitlines()
        return [ln.strip() for ln in lines[-3:]]


print("tb_text", tb_text())

# --- small / large ints, bool vs int ------------------------------------------
small_a = 5
small_b = 5
big_a = 10**30
big_b = 10**30
print("small", small_a is small_b, small_a is not small_b)
print("big", big_a is big_b, big_a is not big_b, big_a is big_a, big_a is not big_a)
print("int_pairs", [(x is y) for x, y in [(0, 0), (-5, -5), (1, 2), (256, 256)]])
one_i = 1
zero_i = 0
print("bool_int", True is True, True is not one_i, False is not zero_i, True is one_i, False is zero_i)
print("bool_chain", [x is True for x in (True, 1, 1.0, "x", None)])
print("bool_not", [x is not False for x in (False, 0, 0.0, "", None)])

# --- floats / NaN --------------------------------------------------------------
nan = float("nan")
print("nan_self", nan is nan, nan is not nan, nan == nan)
print("nan_two", float("nan") is float("nan"), float("nan") is not float("nan"))
fa = 0.0
fb = -0.0
print("negzero", fa is fb, fa is not fb, fa == fb, fb is fb)
fl = [1.5, 1.5]
print("float_list", fl[0] is fl[1], fl[0] is fl[0], fl[0] is not fl[0])
inf = float("inf")
print("inf", inf is inf, inf is not -inf)

# --- None, expression (non-branch) position, loops, comprehensions -------------
n = None
print("none", None is None, None is not None, n is None, n is not None)
res = n is None
res2 = n is not None
print("none_store", res, res2, type(res).__name__)
print("none_comp", [v is None for v in (None, 0, "", [], None)])
print("none_comp_not", [v is not None for v in (None, 0, "", [], None)])
print("none_set", sorted({v is None for v in (None, 1)}))
print("none_dict", {i: v is None for i, v in enumerate((None, 1, None))})
print("none_gen", sum(1 for v in (None, 1, None, 2) if v is not None))
cnt = 0
for v in (None, 1, None, 3, None):
    if v is None:
        cnt += 1
    cnt += (v is not None) * 10
print("none_loop", cnt)
k = 0
three = 3
acc = []
while k < 6:
    acc.append((k is three, k is not three))
    k += 1
print("while_loop", acc)

# --- bound-method identity -----------------------------------------------------
class A:
    def f(self):
        return 1

    @classmethod
    def c(cls):
        return 2

    @staticmethod
    def s():
        return 3


a = A()
m = a.f
print("bound", a.f is a.f, a.f is not a.f, m is m, m is not m, m is a.f)
print("class_func", A.f is A.f, A.s is A.s, A.c is A.c, a.s is A.s)
print("builtin_method", [].append is [].append, len is len, print is not len)

# --- __eq__ / __ne__ / __bool__ / __hash__ never invoked by `is` ---------------
calls = []


class Boom:
    def __eq__(self, other):
        raise RuntimeError("__eq__ called")

    def __ne__(self, other):
        raise RuntimeError("__ne__ called")

    def __bool__(self):
        raise RuntimeError("__bool__ called")

    __hash__ = None


class Recorder:
    def __eq__(self, other):
        calls.append(("eq", id(other) == id(self)))
        return True

    def __ne__(self, other):
        calls.append(("ne", id(other) == id(self)))
        return False


bm = Boom()
bm2 = Boom()
print("boom", bm is bm, bm is not bm, bm is bm2, bm is not bm2)
rec = Recorder()
rec2 = Recorder()
r1 = rec is rec
r2 = rec is not rec2
r3 = rec is rec2
print("recorder", r1, r2, r3, calls)
try:
    bm == bm
except RuntimeError as exc:
    print("boom_eq_still_raises", exc)
print("recorder_eq_calls", rec == rec2, calls)
print("is_result_type", type(bm is bm).__name__, type(bm is not bm).__name__)

# --- type(x) is int and friends ------------------------------------------------
vals = [1, True, 1.0, "s", None, [], (), {}, 10**30, A(), A, int]
print("type_is_int", [type(x) is int for x in vals])
print("type_is_not_int", [type(x) is not int for x in vals])
print("type_is_bool", [type(x) is bool for x in vals])
print("type_is_cls", [type(x) is A for x in vals])


def type_branch(x):
    if type(x) is int:
        return "int"
    if type(x) is not str:
        return "other"
    return "str"


print("type_branch", [type_branch(x) for x in vals])

# --- chained comparisons -------------------------------------------------------
true_v = True
p = object()
q = p
r = object()
print("chain_is", p is q is p, p is q is r, p is r is q)
print("chain_is_not", p is not r is not p, p is not r is not q, p is not q is not r)
print("chain_mixed", p is q is not r, p is not r is q, one_i < three is true_v, None is None is None)
chain_calls = []


def tap(tag, val):
    chain_calls.append(tag)
    return val


print("chain_short", tap("a", p) is tap("b", r) is tap("c", p), chain_calls)

# --- a few other shapes --------------------------------------------------------
s_a = "abc"
s_b = s_a
print("str_ident", s_a is s_b, s_a is not s_b)
t1 = (1, 2)
t2 = (1, 2, 3)
print("tuple", t1 is t1, t1 is not t2)
e1 = []
e2 = []
print("lists", e1 is e1, e1 is e2, e1 is not e2, [] is not [])
print("modules", sys is sys, sys is not traceback)
print("exc", ValueError is ValueError, ValueError is not Exception)
print("ellipsis", ... is Ellipsis, NotImplemented is not NotImplemented)
