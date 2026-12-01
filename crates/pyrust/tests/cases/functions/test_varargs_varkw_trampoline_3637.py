# Regression for issue #3637: positional and keyword calls into callees that
# declare `*args` and/or `**kwargs` (`def f(*a, **k)`, `def f(x, **k)`,
# `def m(self, *a, **k)`, ...) run on the VM call trampoline.  Each call site is
# driven several times in a loop so its keyword plan is cached before the
# trampolined calls, and every error case must keep CPython's exact wording.
import sys


def frames_of(exc):
    names = []
    tb = exc.__traceback__
    while tb is not None:
        names.append(tb.tb_frame.f_code.co_name)
        tb = tb.tb_next
    return names


def show_error(label, thunk):
    for _ in range(3):
        try:
            thunk()
        except TypeError as e:
            msg = str(e)
        else:
            msg = "no error"
    print(label, msg)


# --- def f(*a, **k): every positional / keyword shape --------------------------
def f_ak(*a, **k):
    return (a, k)


def ak_shapes(n):
    out = []
    for i in range(n):
        out.append(f_ak())
        out.append(f_ak(i))
        out.append(f_ak(i, i))
        out.append(f_ak(i, i + 1, i + 2))
        out.append(f_ak(i, i + 1, i + 2, i + 3, i + 4))
        out.append(f_ak(x=i))
        out.append(f_ak(i, x=i))
        out.append(f_ak(i, i, z=1, a=2, m=3))
        # The `*args` / `**kwargs` names themselves are not keyword params.
        out.append(f_ak(a=i, k=i + 1))
    return out


print("ak", ak_shapes(3))


def f_args_kwargs(*args, **kwargs):
    return (args, kwargs)


print("names", [f_args_kwargs(args=i, kwargs=-i) for i in range(2)])


# --- def f(a, **k) and def f(**k) ----------------------------------------------
def f_k(a, **k):
    return (a, k)


def k_shapes(n):
    out = []
    for i in range(n):
        out.append(f_k(i))
        out.append(f_k(i, x=i))
        out.append(f_k(a=i, x=i))
        out.append(f_k(x=i, a=-i))
    return out


print("k", k_shapes(3))


def only_k(**k):
    return k


print("only_k", [(only_k(), only_k(p=i), only_k(p=i, q=i)) for i in range(3)])

show_error("k dup", lambda: f_k(1, a=2))
show_error("k missing", lambda: f_k())
show_error("k missing kw", lambda: f_k(x=1))
show_error("k too many", lambda: f_k(1, 2))
show_error("only_k positional", lambda: only_k(1))
show_error("only_k two positional", lambda: only_k(1, 2))


# --- positional-only parameters: a same-named keyword goes into **kwargs -------
def posonly_k(x, /, **k):
    return (x, k)


def posonly_ak(x, y=5, /, *a, **k):
    return (x, y, a, k)


def posonly_calls(n):
    out = []
    for i in range(n):
        out.append(posonly_k(i, x=i + 1))
        out.append(posonly_k(i))
        out.append(posonly_ak(i, x=-i, y=-i))
        out.append(posonly_ak(i, i, i, y=0))
        out.append(posonly_ak(i))
    return out


print("posonly", posonly_calls(3))
show_error("posonly missing", lambda: posonly_k(x=1))
show_error("posonly_ak missing", lambda: posonly_ak(y=1))


def posonly_no_varkw(x, /, *a):
    return (x, a)


show_error("posonly as kw", lambda: posonly_no_varkw(1, x=2))


# --- keyword-only parameters, with and without defaults ------------------------
def kwonly_k(x, *, y=1, **k):
    return (x, y, k)


def kwonly_req(x, *, y, **k):
    return (x, y, k)


def star_kwonly(a, b=2, *args, c, d=4, **kw):
    return (a, b, args, c, d, kw)


def kwonly_calls(n):
    out = []
    for i in range(n):
        out.append(kwonly_k(i))
        out.append(kwonly_k(i, y=2, z=3))
        out.append(kwonly_k(x=i, z=i))
        out.append(kwonly_req(i, y=i))
        out.append(kwonly_req(i, y=i, w=0))
        out.append(star_kwonly(i, c=3))
        out.append(star_kwonly(i, 1, 2, 3, c=3, e=5))
        out.append(star_kwonly(c=i, a=0, d=9, zz=1))
    return out


print("kwonly", kwonly_calls(3))
show_error("kwonly too many", lambda: kwonly_k(1, 2))
show_error("kwonly missing", lambda: kwonly_req(1))
show_error("kwonly missing kw", lambda: kwonly_req(1, z=2))
show_error("star_kwonly missing", lambda: star_kwonly(1))
show_error("star_kwonly missing pos", lambda: star_kwonly(c=1))
show_error("star_kwonly dup", lambda: star_kwonly(1, a=1, c=2))


def star_kwonly_nodefault(*a, req):
    return (a, req)


print("star kwonly", [star_kwonly_nodefault(i, i, req=i) for i in range(2)])
show_error("star kwonly missing", lambda: star_kwonly_nodefault(1, 2))


# --- *args without **kwargs -----------------------------------------------------
def f_varargs(x, *a):
    return (x, a)


def varargs_calls(n):
    return [(f_varargs(i), f_varargs(i, i), f_varargs(x=i)) for i in range(n)]


print("varargs", varargs_calls(3))
show_error("varargs unexpected", lambda: f_varargs(1, y=2))
show_error("varargs dup", lambda: f_varargs(1, x=2))
show_error("varargs missing", lambda: f_varargs())


# --- defaults: shared mutable defaults, overridden __defaults__ ----------------
def mutable_default(x=[], *a, **k):
    x.append(len(a) + len(k))
    return list(x)


def mutable_kwonly(*a, acc=[], **k):
    acc.append(len(a) + len(k))
    return list(acc)


print("mutable", [mutable_default(), mutable_default(q=1), mutable_default()])
print("mutable kwonly", [mutable_kwonly(), mutable_kwonly(1, 2), mutable_kwonly(q=1)])


def overridden(a, b=1, *args, c=2, **kw):
    return (a, b, args, c, kw)


def override_calls():
    out = [overridden(0), overridden(0, c=0)]
    overridden.__defaults__ = (100,)
    overridden.__kwdefaults__ = {"c": 200}
    out.append(overridden(0))
    out.append(overridden(0, z=1))
    overridden.__kwdefaults__ = None
    out.append(overridden(0, c=5))
    return out


print("override", override_calls())
show_error("override kw missing", lambda: overridden(0))


# --- fresh dict / tuple per call ------------------------------------------------
def counter(*a, **k):
    k["n"] = k.get("n", 0) + 1
    return k


def fresh_dicts():
    seen = [counter() for _ in range(3)]
    seen += [counter(m=i) for i in range(3)]
    distinct = len({id(d) for d in seen}) == len(seen)
    return (seen, distinct)


print("fresh", fresh_dicts())


def keep(*a, **k):
    return (a, k)


def no_aliasing():
    first = keep(1, x=1)
    first[1]["x"] = 99
    second = keep(1, x=1)
    third = keep()
    third[1]["leak"] = True
    fourth = keep()
    return (first, second, third, fourth, type(first[0]).__name__)


print("aliasing", no_aliasing())


# --- bound methods, classmethods, staticmethods ---------------------------------
class Obj:
    def __init__(self, tag):
        self.tag = tag

    def m_ak(self, *a, **k):
        return (self.tag, a, k)

    def m_k(self, x, **k):
        return (self.tag, x, k)

    def m_all(*a, **k):
        return (len(a), type(a[0]).__name__, k)

    @classmethod
    def cm(cls, *a, **k):
        return (cls.__name__, a, k)

    @staticmethod
    def sm(*a, **k):
        return (a, k)


def method_calls(n):
    o = Obj("o")
    out = []
    for i in range(n):
        out.append(o.m_ak())
        out.append(o.m_ak(i, i))
        out.append(o.m_ak(i, y=i))
        out.append(o.m_k(i))
        out.append(o.m_k(x=i, z=i))
        out.append(o.m_all(i, q=i))
        out.append(o.cm(i, k=i))
        out.append(o.sm(i, k=i))
        bound = o.m_ak
        out.append(bound(i))
        out.append(bound(i, i, w=i))
        bound_k = o.m_k
        out.append(bound_k(i, x2=i))
        out.append(Obj.m_ak(o, i, z=i))
    return out


print("methods", method_calls(3))
show_error("method dup self", lambda: Obj("d").m_k(1, self=2))
show_error("method missing", lambda: Obj("d").m_k())
show_error("method dup", lambda: Obj("d").m_k(1, x=2))


class Sub(Obj):
    def m_ak(self, *a, **k):
        return ("sub", super().m_ak(*a, **k))


print("super", [Sub("s").m_ak(i, i, k=i) for i in range(2)])


# --- calls inside try:, errors unwinding through variadic frames -----------------
def boom(*a, **k):
    raise ValueError((a, k))


def boom_k(x, **k):
    return 1 // x


def try_calls(n):
    out = []
    for i in range(n):
        try:
            boom(i, flag=i)
        except ValueError as e:
            out.append(("caught", e.args, frames_of(e)))
        try:
            boom_k(0, z=i)
        except ZeroDivisionError as e:
            out.append(("zero", frames_of(e)))
        try:
            out.append(boom_k(1, z=i))
        finally:
            out.append("finally")
    return out


print("try", try_calls(2))


# --- recursion depth through variadic frames -------------------------------------
def rec(n, *a, **k):
    if n == 0:
        return len(a) + len(k)
    return rec(n - 1, n, depth=n)


def rec_forever(*a, **k):
    return rec_forever(*a, **k) if False else rec_forever(1, x=1)


print("rec", [rec(i) for i in range(5)], rec(200))
try:
    rec_forever()
except RecursionError:
    print("recursion caught")


# --- frame introspection ---------------------------------------------------------
def introspect(x, *a, **k):
    frame = sys._getframe()
    return (sorted(locals()), frame.f_back.f_code.co_name, frame.f_code.co_name)


def caller_of_introspect():
    return [introspect(1, 2, y=3), introspect(1)]


print("introspect", caller_of_introspect())


# --- callees that stay off the trampoline: closures, generators, handlers --------
def closure_ak(*a, **k):
    def inner():
        return (a, k)

    return inner()


def gen_ak(*a, **k):
    yield a
    yield k


def handler_ak(*a, **k):
    try:
        return (a, k["need"])
    except KeyError:
        return ("missing", a)


print(
    "other",
    [closure_ak(i, x=i) for i in range(2)],
    [list(gen_ak(i, y=i)) for i in range(2)],
    [handler_ak(i, need=i) for i in range(2)],
    [handler_ak(i) for i in range(2)],
)


# --- decorator-style forwarding --------------------------------------------------
def deco(fn):
    def wrapper(*args, **kwargs):
        return ("wrapped", fn(*args, **kwargs))

    return wrapper


@deco
def target(a, b=2, *, c=3):
    return (a, b, c)


print("deco", [target(i) for i in range(2)], target(1, 2, c=4), target(a=5))
