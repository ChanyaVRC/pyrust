# Parity test for issue #3763 (M35): `function.__get__`, `types.MethodType`,
# the `types.FunctionType(code, globals, ...)` constructor,
# `function.__type_params__`, hashable / comparable `code` objects, `co_flags`
# (including CO_NESTED), and `BaseException.args` / `__cause__` /
# `__context__` / `__traceback__` as `getset_descriptor` objects.
# Every line was compared byte-for-byte against CPython 3.12.3.
import inspect
import types


def show(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as e:
        print(label, "!!", type(e).__name__, e)


# --- function.__get__ ------------------------------------------------------

def f(*a):
    return a


for args, kw in [((), {}), ((1, 2, 3), {}), ((None,), {}), ((None, None), {}),
                 ((1,), {"x": 1}), ((), {"x": 1})]:
    try:
        r = f.__get__(*args, **kw)
        print("ok", type(r).__name__, r is f)
    except Exception as e:
        print(type(e).__name__, e)

m = f.__get__(1)
print(type(m).__name__, m.__self__, m.__func__ is f, m(2))
print(repr(m).split(" at ")[0])
print(m == f.__get__(1), hash(m) == hash(f.__get__(1)), m != f.__get__(2))
print(f.__get__(None, int) is f, f.__get__(1, int).__self__, f.__get__(1, None)(0))


class C:
    def g(self):
        return "g"


print(C.g.__get__(C())(), type(C.g.__get__(None, C)).__name__)
print(type(C.g.__get__(C)).__name__, C.g.__get__(C).__self__ is C)
c_inst = C()
print(C.g.__get__(c_inst, C).__self__ is c_inst)

w = f.__get__
print(w.__name__, w.__qualname__, w.__self__ is f, type(w).__name__)
print(w == f.__get__, f.__get__ == (lambda: 0).__get__, hash(w) == hash(f.__get__))
print(m.__name__, m.__qualname__, m.__module__, m.__doc__, m.__defaults__)
print(m.__call__(9))
m2 = (lambda x: x).__get__("s")
print(m2(), repr(m2).split(" at ")[0])
print(callable(m), callable(w))
f.attr = 7
print(m.attr)
show("set attr on method", lambda: setattr(m, "attr2", 1))
show("missing attr on method", lambda: m.nope)
print(type(m) is types.MethodType, isinstance(m, types.MethodType))
print(inspect.ismethod(m), inspect.isfunction(m), inspect.ismethoddescriptor(f))
print(type(m.__get__).__name__, m.__get__(3) is m, m.__get__(3).__self__)
print(type(c_inst.g.__get__).__name__, c_inst.g.__get__(5).__self__)


def doc_fn():
    "documented"


print(doc_fn.__get__(1).__doc__)

# --- types.MethodType --------------------------------------------------------

mt = types.MethodType(f, 1)
print(mt == m, mt(5))
for i, a in enumerate([(1, 2), (f, None), (f,), (f, 1, 2), ()]):
    show("MethodType case %d" % i, lambda: types.MethodType(*a))
show("MethodType kw", lambda: types.MethodType(f, obj=1))
print(types.MethodType(f, C()).__func__ is f)
mc = types.MethodType(f, C)
print(mc(1)[0] is C)
print(types.MethodType(len, [1, 2])(), repr(types.MethodType(len, [1, 2])).split(" at ")[0])
print(types.MethodType(C, 5).__func__ is C, type(types.MethodType(C.g, c_inst)).__name__)

# --- types.FunctionType ------------------------------------------------------

FT = types.FunctionType


def add(a, b=2, *, c=3):
    return a + b + c


g_ns = {"__name__": "modx", "Z": 100}
h = FT(add.__code__, g_ns)
print(h(1, 2, c=3), h.__name__, h.__qualname__, h.__module__, h.__defaults__, h.__kwdefaults__)
print(h.__globals__ is g_ns, h.__code__ is add.__code__, h.__closure__, h.__doc__)
print(type(h) is FT, h is not add, h == add)
show("missing defaults", lambda: h(1))
h2 = FT(add.__code__, g_ns, "renamed", (10,))
print(h2(1, c=0), h2.__name__, h2.__qualname__, h2.__defaults__)


def usesz():
    return Z


u = FT(usesz.__code__, g_ns)
print(u())
show("original globals", lambda: usesz())
show("empty globals", lambda: FT(usesz.__code__, {})())
print(FT(usesz.__code__, {}).__module__)


def setz():
    global Z
    Z = 7


FT(setz.__code__, g_ns)()
print(g_ns["Z"], "Z" in globals())


def outer_closure():
    x = 5

    def inner():
        return x

    return inner


inner = outer_closure()
print(inner.__code__.co_freevars)
closure_tuple = inner.__closure__
cell = closure_tuple[0]
k = FT(inner.__code__, {}, None, None, closure_tuple)
print(k(), k.__closure__[0] is cell, k.__closure__ is closure_tuple)
for args, kw in [
    ((), {}),
    ((add.__code__,), {}),
    ((1, {}), {}),
    ((None, {}), {}),
    ((add.__code__, 1), {}),
    ((add.__code__, None), {}),
    ((add.__code__, {}, 1), {}),
    ((add.__code__, {}, None, 1), {}),
    ((add.__code__, {}, None, None, 1), {}),
    ((inner.__code__, {}), {}),
    ((inner.__code__, {}, None, None, ()), {}),
    ((inner.__code__, {}, None, None, (1,)), {}),
    ((inner.__code__, {}, None, None, (cell, cell)), {}),
    ((add.__code__, {}, None, None, (cell,)), {}),
    ((add.__code__, {}, None, None, None, None), {}),
    ((add.__code__, {}), {"name": "kwname"}),
    ((add.__code__, {}), {"argdefs": (1,)}),
    ((add.__code__, {}), {"closure": None}),
    ((add.__code__, {}), {"bogus": None}),
    ((add.__code__, {}), {"kwdefaults": {"c": 9}}),
    ((add.__code__, {}), {"code": add.__code__}),
    ((), {"code": add.__code__, "globals": {}}),
    ((), {"code": add.__code__, "globals": {}, "name": "n", "argdefs": None,
          "closure": None, "x": 1}),
    ((add.__code__, {}, None, []), {}),
    ((add.__code__, {}, None, ()), {}),
]:
    try:
        r = FT(*args, **kw)
        print("ok", r.__name__, r.__defaults__, r.__kwdefaults__, r.__closure__)
    except Exception as e:
        print(type(e).__name__, e)

lam = lambda q: q * 2
lf = FT(lam.__code__, {})
print(lf(4), lf.__name__, lf.__qualname__)


class K:
    def meth(self):
        return "meth"


mf = FT(K.meth.__code__, {})
print(mf.__qualname__, mf(None))


def gen():
    yield 1
    yield 2


gf = FT(gen.__code__, {})
print(list(gf()), type(gf()).__name__)


def withdoc():
    "the doc"
    return 1


print(FT(withdoc.__code__, {}).__doc__)
d = add.__code__.replace(co_name="replaced")
rf = FT(d, {})
print(rf.__name__, rf(1, 1, c=1), rf.__code__ is d)
print(FT(add.__code__, {"__name__": 5}).__module__)


class DSub(dict):
    pass


print(FT(add.__code__, DSub(__name__="dsub")).__module__)
print(FT(add.__code__, {}, "nm").__qualname__)


class TupleSub(tuple):
    pass


print(FT(add.__code__, {}, None, TupleSub((4,)))(1, c=0))

# --- function.__type_params__ ----------------------------------------------


def plain():
    pass


print(plain.__type_params__)


def generic[T, *Ts, **P](x: T) -> T:
    return x


print(generic.__type_params__)
print([type(t).__name__ for t in generic.__type_params__])
print([t.__name__ for t in generic.__type_params__], generic(3))
show("lambda", lambda: (lambda: 1).__type_params__)


def setit(v):
    def h():
        pass

    h.__type_params__ = v
    return h.__type_params__


show("set (1,)", lambda: setit((1,)))
show("set list", lambda: setit([1]))
show("set None", lambda: setit(None))


class TS(tuple):
    pass


show("set tuple sub", lambda: type(setit(TS((1,)))).__name__)


def delit():
    def h():
        pass

    del h.__type_params__
    return h.__type_params__


show("del", delit)
show("in dict", lambda: "__type_params__" in plain.__dict__)


class CM:
    def m[U](self):
        pass


show("method tp", lambda: CM.m.__type_params__)
show("bound tp", lambda: CM().m.__type_params__)


class KG[V]:
    def m(self):
        pass


show("class method tp", lambda: KG.m.__type_params__)
show("class tp", lambda: KG.__type_params__)


def outer_generic[T]():
    def inner():
        pass

    return inner


show("inner of generic", lambda: outer_generic().__type_params__)


async def agen[T]():
    pass


show("async generic", lambda: agen.__type_params__)


class CMeth:
    @classmethod
    def cm[T](cls):
        pass

    @staticmethod
    def sm():
        pass


show("classmethod bound tp", lambda: CMeth.cm.__type_params__)
show("staticmethod tp", lambda: CMeth.sm.__type_params__)

# --- code objects: hash / eq -----------------------------------------------


def f1(x):
    return x + 1


def f2(x):
    return x - 1


def g1(x):
    return x + 1


print(hash(f1.__code__) == hash(f1.__code__), f1.__code__ == f1.__code__)
print(f1.__code__ != g1.__code__, f1.__code__ != f2.__code__)
cache = {f1.__code__: "ok"}
print(cache[f1.__code__], f1.__code__ in {f2.__code__}, type(hash(f1.__code__)).__name__)
print(len({f1.__code__, f1.__code__, g1.__code__}))
show("eq other", lambda: f1.__code__ == 1)
show("ne other", lambda: f1.__code__ != 1)
show("lt", lambda: f1.__code__ < f1.__code__)
la = [lambda: 1 for _ in range(2)]
show("comprehension lambdas eq", lambda: la[0].__code__ == la[1].__code__)
show("comprehension lambdas is", lambda: la[0].__code__ is la[1].__code__)
a_l = lambda: 1; b_l =        lambda: 1
print(a_l.__code__ == b_l.__code__, hash(a_l.__code__) == hash(b_l.__code__))
print(f1.__code__.replace(co_name="z", co_firstlineno=1) == f2.__code__.replace(co_name="z", co_firstlineno=1))
print(f1.__code__.replace() == f1.__code__)
print(f1.__code__.replace(co_filename="other") == f1.__code__)
print(f1.__code__.replace(co_qualname="other") == f1.__code__)
print(f1.__code__.replace(co_name="other") == f1.__code__)
print(f1.__code__.replace(co_firstlineno=99) == f1.__code__)
print(hash(f1.__code__) == hash(f1.__code__.replace(co_filename="x")))
print(len({f1.__code__, f1.__code__.replace(co_filename="q")}))
print(compile("1", "<a>", "eval") == compile("1.0", "<a>", "eval"))
print(compile("1", "<a>", "eval") == compile("True", "<a>", "eval"))
print(compile("x", "<a>", "eval") == compile("y", "<a>", "eval"))
print(compile("(1,)", "<a>", "eval") == compile("(1,)", "<a>", "eval"))
print(compile("0.0", "<a>", "eval") == compile("-0.0", "<a>", "eval"))
print(compile("1", "<a>", "eval") == compile("1", "<b>", "eval"))
print(compile("x=1", "<t>", "exec") == compile("x=2", "<t>", "exec"))


def make_g():
    def g():
        return 1

    return g


print(make_g().__code__ == make_g().__code__, make_g().__code__ is make_g().__code__)

# --- co_flags ----------------------------------------------------------------

for n in ("CO_OPTIMIZED", "CO_NEWLOCALS", "CO_VARARGS", "CO_VARKEYWORDS", "CO_NESTED",
          "CO_GENERATOR", "CO_NOFREE", "CO_COROUTINE", "CO_ITERABLE_COROUTINE",
          "CO_ASYNC_GENERATOR"):
    print(n, getattr(inspect, n))

print("lambda", (lambda: 1).__code__.co_flags)


def top():
    pass


def va(*a):
    pass


def kwf(**k):
    pass


def both(*a, **k):
    pass


async def co():
    pass


async def ag():
    yield 1


async def aw():
    await co()


print("top", top.__code__.co_flags, "va", va.__code__.co_flags)
print("kw", kwf.__code__.co_flags, "both", both.__code__.co_flags)
print("gen", gen.__code__.co_flags, "co", co.__code__.co_flags)
print("ag", ag.__code__.co_flags, "aw", aw.__code__.co_flags)
print("module", compile("x=1", "<t>", "exec").co_flags)
print("eval", compile("x", "<t>", "eval").co_flags)


def outer_flags():
    x = 1

    def inner():
        return x

    def inner2():
        return 5

    return inner, inner2


i1, i2 = outer_flags()
print("outer", outer_flags.__code__.co_flags, "inner", i1.__code__.co_flags,
      "inner nofree", i2.__code__.co_flags)


class KF:
    def m(self):
        pass

    def ms(self):
        return super().m


print("method", KF.m.__code__.co_flags, "method super", KF.ms.__code__.co_flags)


def genexp_holder():
    return (x for x in range(3))


print("genexp", genexp_holder().gi_code.co_flags, genexp_holder.__code__.co_flags)


def lc():
    return [x for x in range(3)]


def gen_va(*a, **k):
    yield


def gen_closure():
    y = 1

    def g():
        yield y

    return g


def lam_outer():
    z = 2
    return lambda: z


def nested_noclosure():
    def inner():
        pass

    return inner


async def acomp():
    return [x async for x in ag()]


def gtp_cl[T]():
    def inner():
        return T

    return inner


print("listcomp fn", lc.__code__.co_flags, "gen_va", gen_va.__code__.co_flags)
print("gen closure", gen_closure().__code__.co_flags, gen_closure.__code__.co_flags)
print("lam closure", lam_outer().__code__.co_flags, lam_outer.__code__.co_flags)
print("nested noclosure", nested_noclosure().__code__.co_flags)
print("acomp", acomp.__code__.co_flags, "generic", generic.__code__.co_flags)
print("generic closure", gtp_cl.__code__.co_flags, gtp_cl().__code__.co_flags)


@types.coroutine
def tc():
    yield


print("types.coroutine", tc.__code__.co_flags)

# --- BaseException getset descriptors ---------------------------------------

for name in ["args", "__cause__", "__context__", "__traceback__", "__notes__"]:
    try:
        desc = getattr(BaseException, name)
        print(name, type(desc).__name__, repr(desc), desc.__name__, desc.__qualname__,
              desc.__objclass__ is BaseException, desc.__doc__)
        print(" ", inspect.isgetsetdescriptor(desc), inspect.ismemberdescriptor(desc),
              inspect.isdatadescriptor(desc))
        print(" ", getattr(ValueError, name) is desc, getattr(OSError, name) is desc,
              getattr(KeyError, name) is desc)
    except Exception as e:
        print(name, type(e).__name__, e)

d = BaseException.args
t = BaseException.__traceback__
c = BaseException.__cause__
e = ValueError(1, 2)
print(d.__get__(e), d.__get__(None, ValueError) is d, d.__get__(e, ValueError))
d.__set__(e, [3, 4])
print(e.args, type(e.args).__name__)
d.__set__(e, (i for i in "xy"))
print(e.args)
show("set int", lambda: d.__set__(e, 5))
show("delete", lambda: d.__delete__(e))
show("get int", lambda: d.__get__(1))
show("set int receiver", lambda: d.__set__(1, ()))
show("del e.args", lambda: e.__delattr__("args"))
show("get()", lambda: d.__get__())
show("get 3 args", lambda: d.__get__(e, 1, 2))
show("get kw", lambda: d.__get__(e, owner=1))
show("get(None)", lambda: d.__get__(None))
show("set 1 arg", lambda: d.__set__(e))
show("delete 0 args", lambda: d.__delete__())
print(c.__get__(e))
c.__set__(e, KeyError("k"))
print(repr(e.__cause__), e.__suppress_context__)
show("cause int", lambda: c.__set__(e, 1))
show("cause delete", lambda: c.__delete__(e))
show("traceback int", lambda: t.__set__(e, 1))
print(t.__get__(e))
e2 = ValueError()
BaseException.__context__.__set__(e2, KeyError())
print(repr(e2.__context__), e2.__suppress_context__)
show("context str", lambda: BaseException.__context__.__set__(e2, "x"))
e3 = ValueError()
e3.__cause__ = KeyError()
print(e3.__suppress_context__)
try:
    raise ValueError("x")
except ValueError as err:
    tb = t.__get__(err)
    print(type(tb).__name__, tb is err.__traceback__)
    t.__set__(err, None)
    print(err.__traceback__)


class MyE(Exception):
    pass


class Over(Exception):
    args = "over"


print(MyE.args is d, MyE.__dict__.get("args"), Over.args, Over().args)
print(type(d) is types.GetSetDescriptorType)
print(hash(d) == hash(BaseException.args), d == BaseException.args, d != c)
print({BaseException.args: 1}[ValueError.args])
print(inspect.isgetsetdescriptor(Exception.args))
