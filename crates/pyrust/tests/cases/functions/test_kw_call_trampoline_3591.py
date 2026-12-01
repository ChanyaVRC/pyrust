# Regression for issue #3591: keyword calls to plain Python functions and
# methods (`f(a=1)`, `f(1, b=2)`, `o.m(a=1)`, `m = o.m; m(a=1)`) run on the VM
# call trampoline through the call site's cached keyword plan.  Each site is
# driven several times so its plan is cached before the trampolined calls, and
# every error case must keep CPython's exact wording.
import sys


def frames_of(exc):
    names = []
    tb = exc.__traceback__
    while tb is not None:
        names.append(tb.tb_frame.f_code.co_name)
        tb = tb.tb_next
    return names


def show_error(label, thunk):
    try:
        thunk()
    except TypeError as e:
        print(label, "TypeError", e)
    else:
        print(label, "no error")


# --- plain keyword shapes -------------------------------------------------------
def f(a, b=10, c=20):
    return (a, b, c)


def kw_shapes(n):
    out = []
    for idx in range(n):
        out.append(f(a=idx))
        out.append(f(idx, b=idx + 1))
        out.append(f(b=idx, a=-idx))
        out.append(f(idx, c=7, b=8))
    return out


print("shapes", kw_shapes(4))


# --- keyword-only parameters, with and without defaults ------------------------
def kwonly(x, *, k, m=5):
    return (x, k, m)


def kwonly_calls(n):
    return [(kwonly(idx, k=idx * 2), kwonly(x=idx, m=1, k=0)) for idx in range(n)]


print("kwonly", kwonly_calls(3))


# --- positional-only parameters --------------------------------------------------
def posonly(a, /, b, c=3):
    return (a, b, c)


def posonly_calls(n):
    return [posonly(idx, b=idx + 1) for idx in range(n)]


print("posonly", posonly_calls(3))
show_error("posonly-as-kw", lambda: posonly(a=1, b=2))


# --- binding errors at a warmed-up site keep CPython's wording ------------------
def two(a, b):
    return a + b


def dup_site(flag):
    if flag:
        return two(1, a=2)
    return two(1, b=2)


print("warm", [dup_site(False) for _ in range(3)])
show_error("duplicate", lambda: dup_site(True))


def unexpected_site(n):
    return two(a=n, z=1)


show_error("unexpected", lambda: unexpected_site(1))
show_error("unexpected-again", lambda: unexpected_site(2))


def missing_site():
    return two(b=1)


show_error("missing", missing_site)
show_error("missing-kwonly", lambda: kwonly(1))
show_error("missing-kwonly-pos", lambda: kwonly(x=1))


# --- defaults: values, sharing, and overrides -----------------------------------
def acc(x, *, into=[]):
    into.append(x)
    return len(into)


def acc_calls(n):
    return [acc(x=idx) for idx in range(n)]


print("mutable default", acc_calls(4), acc.__kwdefaults__["into"])


def g(a, b=1):
    return a * 100 + b


def g_loop(n):
    return [g(a=idx) for idx in range(n)]


print("before override", g_loop(3))
g.__defaults__ = (7,)
print("after override", g_loop(3))
del g.__defaults__
show_error("after delete", lambda: g_loop(1))


def k(*, a=1):
    return a


def k_loop(n):
    return [k(a=idx) for idx in range(n)] + [k()]


print("kwdefaults before", k_loop(2))
k.__kwdefaults__ = {"a": 99}
print("kwdefaults after", k_loop(2))


# --- closures from one def share the plan but keep their own defaults ----------
def make_adder(base):
    def add(x, y=base):
        return x + y

    return add


def closure_calls():
    adders = [make_adder(10), make_adder(20)]
    return [adder(x=idx) for idx in range(3) for adder in adders]


print("closures", closure_calls())


# --- methods: fused `o.m(...)` and bound `m = o.m; m(...)` ------------------------
class P:
    def __init__(self, base):
        self.base = base

    def m(self, a, b=2, *, scale=1):
        return (self.base + a + b) * scale

    @staticmethod
    def sm(a, b=1):
        return a - b

    @classmethod
    def cm(cls, a=0):
        return (cls.__name__, a)


def method_calls(n):
    p = P(100)
    bound = p.m
    out = []
    for idx in range(n):
        out.append(p.m(a=idx))
        out.append(p.m(idx, scale=2))
        out.append(bound(a=idx, b=0))
        out.append(P.m(p, a=idx))
        out.append(P.sm(a=idx))
        out.append(p.cm(a=idx))
    return out


print("methods", method_calls(3))
show_error("method-unexpected", lambda: P(0).m(a=1, q=2))
show_error("method-duplicate", lambda: P(0).m(1, a=2))
show_error("bound-missing", lambda: P(0).m(b=1))


# --- a polymorphic call site ------------------------------------------------------
def poly_a(x, y=1):
    return ("a", x, y)


def poly_b(y, x=2):
    return ("b", x, y)


def poly_c(*args, **kwargs):
    return ("c", args, sorted(kwargs.items()))


def poly(fn, n):
    return [fn(x=idx, y=idx) for idx in range(n)]


print("poly", poly(poly_a, 2), poly(poly_b, 2), poly(poly_c, 2), poly(poly_a, 2))


class Q:
    def m(self, a, b=0):
        return ("Q", a, b)


class R:
    def m(self, b, a=5):
        return ("R", a, b)


def poly_methods():
    return [obj.m(a=1, b=2) for obj in (Q(), R(), Q(), R())]


print("poly methods", poly_methods())


# --- non-trampoline callees still bind correctly ---------------------------------
def with_try(a, b=1):
    try:
        return a // b
    except ZeroDivisionError:
        return "div0"


def gen(n, *, step=1):
    yield from range(0, n, step)


def closure_param(a, b=2):
    return lambda: a + b


def other_callees():
    return [
        with_try(a=6, b=3),
        with_try(a=1, b=0),
        list(gen(n=5, step=2)),
        closure_param(a=1)(),
    ]


print("other callees", other_callees(), other_callees())


# --- errors raised inside a keyword-called frame -------------------------------
def boom(a, b=0):
    return a // b


def call_in_try(n):
    out = []
    for idx in range(n):
        try:
            out.append(boom(a=idx, b=idx % 2))
        except ZeroDivisionError as e:
            out.append(("caught", str(e)))
    return out


print("try", call_in_try(4))


def uncaught():
    return boom(a=1)


try:
    uncaught()
except ZeroDivisionError as e:
    print("traceback", frames_of(e))


# --- frame introspection from a keyword-called frame ----------------------------
def caller_name(a, *, b=None):
    return (sys._getframe(1).f_code.co_name, sorted(locals()))


def introspect():
    return [caller_name(a=idx) for idx in range(2)]


print("introspect", introspect())


# --- recursion through keyword calls -----------------------------------------------
def fact(n, *, acc=1):
    if n <= 1:
        return acc
    return fact(n=n - 1, acc=acc * n)


print("fact", fact(n=10), fact(n=25))


def down(n):
    return down(n=n + 1)


try:
    down(n=0)
except RecursionError as e:
    print("recursion", type(e).__name__, str(e))


def safe_down(depth):
    try:
        return down(n=depth)
    except RecursionError:
        return "limited"


print("recursion in try", safe_down(0), safe_down(1))
