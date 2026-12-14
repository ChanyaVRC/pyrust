"""Parity tests for #4134 (PyRust v14 A6): shared FnColdMeta, precomputed
Rc<[UserFunctionParam]>, and precomputed trampoline_arity on MakeFunction."""

import copy
import gc
import inspect
import types


def section(name):
    print(f"=== {name} ===")


# 1. __defaults__ and __kwdefaults__ isolation across sibling closures
section("defaults_isolation")


def make_default_free():
    def f(a, b):
        return (a, b)

    return f


f1 = make_default_free()
f2 = make_default_free()
f1.__defaults__ = (99,)
print("free_f1_call:", f1(1), f1(1, 2), f1.__defaults__)
print("free_f2_defaults:", f2.__defaults__)
try:
    f2(1)
except TypeError as exc:
    print("free_f2_missing:", type(exc).__name__, "b" in str(exc))

f1.__defaults__ = None
try:
    f1(1)
except TypeError as exc:
    print("free_f1_cleared:", type(exc).__name__, "b" in str(exc))

f3 = make_default_free()
print("free_f3_defaults:", f3.__defaults__, f3(3, 4))


def make_with_defaults(tag):
    def g(a, b=tag, *, c=tag * 10):
        return (a, b, c)

    return g


g1 = make_with_defaults(1)
g2 = make_with_defaults(2)
print("withdef_init:", g1(0), g2(0), g1.__defaults__, g1.__kwdefaults__, g2.__defaults__, g2.__kwdefaults__)
g1.__defaults__ = (777,)
g1.__kwdefaults__ = {"c": 888}
print("withdef_mut_g1:", g1(0), g1.__defaults__, g1.__kwdefaults__)
print("withdef_unchanged_g2:", g2(0), g2.__defaults__, g2.__kwdefaults__)
g1.__kwdefaults__["c"] = 999
print("withdef_mut_dict_g1:", g1(0), g2(0))
g1.__defaults__ = None
g1.__kwdefaults__ = None
try:
    g1(0)
except TypeError as exc:
    print("withdef_cleared_g1:", type(exc).__name__)
print("withdef_still_ok_g2:", g2(0))


def make_kwonly_free():
    def h(a, *, k):
        return (a, k)

    return h


h1 = make_kwonly_free()
h2 = make_kwonly_free()
h1.__kwdefaults__ = {"k": "hello"}
print("kwfree_h1:", h1(1), h1.__kwdefaults__)
print("kwfree_h2:", h2.__kwdefaults__)
try:
    h2(1)
except TypeError as exc:
    print("kwfree_h2_err:", type(exc).__name__)


# 2. __name__ and __qualname__ isolation across sibling closures
section("name_qualname_isolation")


def make_named():
    def inner(x):
        return x + 1

    return inner


n1 = make_named()
n2 = make_named()
n1.__name__ = "renamed_inner"
n1.__qualname__ = "custom.qual.inner"
n3 = make_named()
print("names:", (n1.__name__, n1.__qualname__), (n2.__name__, n2.__qualname__), (n3.__name__, n3.__qualname__))

lambdas = [lambda x: x * 2 for _ in range(3)]
lambdas[0].__name__ = "first_lam"
lambdas[0].__qualname__ = "first.lam"
print(
    "lambdas_names:",
    [(fn.__name__, fn.__qualname__) for fn in lambdas],
    [fn(5) for fn in lambdas],
)


# 3. __annotations__ lazy materialization & isolation (unannotated, annotated, PEP 563)
section("annotations")


def make_unannotated():
    def u(x, y):
        return x + y

    return u


u1 = make_unannotated()
u2 = make_unannotated()
a1 = u1.__annotations__
print("unannot_same_obj:", a1 is u1.__annotations__, a1 == {})
print("unannot_distinct:", u1.__annotations__ is not u2.__annotations__)
u1.__annotations__["x"] = int
print("unannot_no_leak:", u1.__annotations__, u2.__annotations__, make_unannotated().__annotations__)
u1.__annotations__ = {"return": str}
print("unannot_reassigned:", u1.__annotations__, u2.__annotations__)
del u1.__annotations__
print("unannot_deleted:", u1.__annotations__, u2.__annotations__)

lam1 = lambda x: x
lam2 = lambda x: x
print("lam_annot_identity:", lam1.__annotations__ is lam1.__annotations__, lam1.__annotations__ is not lam2.__annotations__)
lam1.__annotations__["k"] = 42
print("lam_annot_no_leak:", lam1.__annotations__, lam2.__annotations__)


def make_annotated(t):
    def ann(x: t, y: str = "ok") -> tuple:
        return (x, y)

    return ann


an1 = make_annotated(int)
an2 = make_annotated(float)
print("annot_values:", an1.__annotations__, an2.__annotations__)
print("annot_distinct:", an1.__annotations__ is not an2.__annotations__)
an1.__annotations__["extra"] = bool
print("annot_no_leak:", an1.__annotations__, an2.__annotations__)

pep563_ns = {}
exec(
    "from __future__ import annotations\n"
    "def mk():\n"
    "    def p(a: int, b: list[str] = []) -> dict[str, int]:\n"
    "        return {}\n"
    "    return p\n",
    pep563_ns,
)
p1 = pep563_ns["mk"]()
p2 = pep563_ns["mk"]()
print("pep563:", p1.__annotations__, p2.__annotations__, p1.__annotations__ is not p2.__annotations__)
p1.__annotations__["a"] = "mutated"
print("pep563_no_leak:", p1.__annotations__, p2.__annotations__)


# 4. types.FunctionType and __code__ rebinding
section("function_type_and_code_rebind")


def base_fn(a, b=10):
    return a + b


ft1 = types.FunctionType(base_fn.__code__, globals(), "custom_ft", (20,))
ft2 = types.FunctionType(base_fn.__code__, globals())
print("ft1:", ft1.__name__, ft1.__qualname__, ft1.__defaults__, ft1(5), ft1(5, 6))
print("ft2:", ft2.__name__, ft2.__qualname__, ft2.__defaults__, ft2(5, 6))
print("base_unchanged:", base_fn.__name__, base_fn.__defaults__, base_fn(5))


def make_closure_for_ft(k):
    def c(x):
        return x + k

    return c


orig_c = make_closure_for_ft(100)
ft_c = types.FunctionType(orig_c.__code__, globals(), "ft_closure", None, orig_c.__closure__)
print("ft_closure:", ft_c.__name__, ft_c(7), orig_c.__name__, orig_c(7))


def target_a(x):
    return x + 1


def target_b(x):
    return x * 10


target_a.__code__ = target_b.__code__
print("rebind:", target_a.__name__, target_a.__qualname__, target_a(4), target_b.__name__, target_b(4))

replaced_code = base_fn.__code__.replace(co_name="replaced_name", co_qualname="replaced.qual")
ft_rep = types.FunctionType(replaced_code, globals())
print(
    "code_replace:",
    ft_rep.__name__,
    ft_rep.__qualname__,
    ft_rep(2, 3),
    base_fn.__name__,
    base_fn.__qualname__,
)


# 5. inspect.signature on various parameter shapes
section("inspect_signature")


def sig_plain(a, b):
    return a + b


def sig_complex(p1, /, p2, p3=3, *args, k1, k2=2, **kwargs):
    return (p1, p2, p3, args, k1, k2, kwargs)


def sig_annot(a: int, b: str = "x") -> bool:
    return True


print("sig_plain:", str(inspect.signature(sig_plain)))
print("sig_complex:", str(inspect.signature(sig_complex)))
print("sig_annot:", str(inspect.signature(sig_annot)))
sig_plain.__defaults__ = (42,)
print("sig_plain_mut:", str(inspect.signature(sig_plain)), sig_plain(1))


# 6. Loop closures, per-iteration defaults, >2 free vars, comprehensions/genexprs
section("closures_and_comprehensions")

fns = [lambda x, i=i: x + i for i in range(5)]
print("loop_default_lambdas:", [fn(10) for fn in fns])

late_fns = []
for i in range(4):
    def make_one(v):
        return lambda x: x + v

    late_fns.append(make_one(i))
print("loop_closures:", [fn(10) for fn in late_fns])


def many_free_vars(a, b, c, d):
    def inner(x):
        return x + a + b + c + d

    return inner


mf1 = many_free_vars(1, 2, 3, 4)
mf2 = many_free_vars(10, 20, 30, 40)
print("many_free:", mf1(5), mf2(5))

gen_vals = [list(x * k for x in range(4)) for k in (1, 2, 3)]
print("genexpr_loop:", gen_vals)


# 7. copy.copy, copy.deepcopy, gc.get_referents, __doc__ isolation
section("copy_gc_doc")


def doc_factory():
    def documented(x):
        """shared docstring"""
        return x

    return documented


d1 = doc_factory()
d2 = doc_factory()
print("doc_shared:", d1.__doc__ == "shared docstring", d1.__doc__ is d2.__doc__)
d1.__doc__ = "override"
print("doc_isolated:", d1.__doc__, d2.__doc__, doc_factory().__doc__)

print("copy_identity:", copy.copy(d2) is d2, copy.deepcopy(d2) is d2)

marker = ["sentinel_default"]


def with_marker(x: int = marker):
    return x


with_marker.custom_attr = 123
with_marker.__defaults__ = (marker,)
ann_dict = with_marker.__annotations__
refs = gc.get_referents(with_marker)
print("gc_tracks_fn:", gc.is_tracked(with_marker))
print("gc_referents_has_annots:", ann_dict in refs)
print("gc_referents_has_defaults:", with_marker.__defaults__ in refs)
print("gc_referents_has_dict:", with_marker.__dict__ in refs)

import weakref


def make_cycle():
    holder = []

    def cyc(x=holder):
        return x

    holder.append(cyc)
    return weakref.ref(cyc)


cyc_ref = make_cycle()
gc.collect()
print("gc_breaks_default_cycle:", cyc_ref() is None)


# 8. Trampoline & exception-handler & generator & CallMemo sanity
section("trampoline_and_handlers")


def make_try_fn(offset):
    def f(x):
        try:
            return x + offset
        except TypeError:
            return -1

    return f


tf = make_try_fn(5)
print("try_fn:", tf(10), tf("bad"))


def make_gen_fn(n):
    def g():
        for i in range(n):
            yield i * i

    return g


print("gen_fn:", list(make_gen_fn(5)()))


def fact(n):
    if n <= 1:
        return 1
    return n * fact(n - 1)


print("fact:", fact(6))
