"""CPython 3.12.3 parity tests for the native `rlcompleter` module (issue #3598).

Covers the module surface and namespace order, `Completer.__init__` validation,
`complete()` state iteration and the blank-text/readline branches,
`global_matches` keyword postfixes and namespace/builtins merging,
`attr_matches` (dotted expressions, instance + inherited members, private and
dunder hiding, properties that must not run, unevaluable expressions),
`_callable_postfix`, `get_class_members`, subclass overrides, and call-time
reads of the module globals (`keyword`, `builtins`, `inspect`, `re`,
`get_class_members`, `readline`, `_readline_available`).
"""

import rlcompleter
import types
from rlcompleter import Completer, get_class_members


def show(label, value):
    print(f"{label}: {value!r}")


def err(label, fn):
    try:
        result = fn()
    except BaseException as exc:
        print(f"{label}: {type(exc).__name__}: {exc}")
    else:
        print(f"{label}: OK {result!r}")


# --- 1. Module surface -------------------------------------------------------
show("__all__", rlcompleter.__all__)
show("module doc first line", rlcompleter.__doc__.splitlines()[0])
show("module doc last line", rlcompleter.__doc__.rstrip().splitlines()[-1])
show("Completer.__module__", Completer.__module__)
show("Completer.__name__", Completer.__name__)
show("Completer.__doc__", Completer.__doc__)
show("get_class_members.__module__", get_class_members.__module__)
show("get_class_members.__name__", get_class_members.__name__)
show("get_class_members.__doc__", get_class_members.__doc__)
for name in ("__init__", "complete", "_callable_postfix", "global_matches", "attr_matches"):
    doc = getattr(Completer, name).__doc__
    show(f"Completer.{name}.__doc__", None if doc is None else doc.splitlines()[0])
show("Completer.__init__ doc is full",
     Completer.__init__.__doc__.rstrip().splitlines()[-1].strip())
show("attr_matches doc last line", Completer.attr_matches.__doc__.rstrip().splitlines()[-1].strip())
show("Completer own methods",
     [n for n in vars(Completer) if n in
      ("__init__", "complete", "_callable_postfix", "global_matches", "attr_matches")])
show("namespace order",
     [k for k in vars(rlcompleter) if k in
      ("atexit", "builtins", "inspect", "keyword", "re", "__main__", "__all__",
       "Completer", "get_class_members", "readline", "_readline_available")])
show("module deps",
     [type(getattr(rlcompleter, n)).__name__ for n in
      ("atexit", "builtins", "inspect", "keyword", "re", "__main__")])
show("_readline_available is bool", type(rlcompleter._readline_available).__name__)
show("readline attr tracks availability",
     hasattr(rlcompleter, "readline") == rlcompleter._readline_available)
if rlcompleter._readline_available:
    import readline
    show("readline completer is a Completer.complete",
         isinstance(getattr(readline.get_completer(), "__self__", None), Completer))


# --- 2. Completer.__init__ ---------------------------------------------------
err("Completer(123)", lambda: Completer(123))
err("Completer(['a'])", lambda: Completer(["a"]))
err("Completer('x')", lambda: Completer("x"))
err("Completer((1,))", lambda: Completer((1,)))
for falsy in ({}, [], (), "", 0, False):
    c = Completer(falsy)
    show(f"Completer({falsy!r}) vars", vars(c))
    show(f"Completer({falsy!r}) namespace is arg", c.namespace is falsy)
show("Completer() vars", vars(Completer()))
show("Completer(None) vars", vars(Completer(None)))
d = {"a": 1}
c = Completer(d)
show("Completer(dict) vars", vars(c))
show("namespace is the dict", c.namespace is d)
c = Completer(namespace=d)
show("Completer(namespace=d) vars", vars(c))
err("Completer(1, 2)", lambda: Completer({}, 2))
err("Completer(foo=1)", lambda: Completer(foo=1))
err("Completer.__init__()", lambda: Completer.__init__())


class DictSub(dict):
    pass


ds = DictSub(x=1)
show("dict subclass accepted", Completer(ds).namespace is ds)
show("matches attr absent before complete", hasattr(Completer(d), "matches"))


# --- Helper objects ----------------------------------------------------------
def fn_no_args():
    return 1


def fn_with_args(a, b=2):
    return a + b


def fn_star(*args, **kwargs):
    return args


class Callable0:
    def __call__(self):
        return 1


class Callable2:
    def __call__(self, a, b):
        return a


class Base:
    base_val = 10

    def base_zero(self):
        return 0

    def base_one(self, x):
        return x

    @property
    def base_prop(self):
        raise RuntimeError("base property must not run")

    @staticmethod
    def static_zero():
        return 0

    @classmethod
    def class_one(cls, a):
        return a


class Inner:
    leaf_num = 42

    def leaf_call(self):
        return 42

    def leaf_arg(self, z):
        return z


class Child(Base):
    child_val = 20
    _private = 1
    __secret = 2
    none_attr = None
    zero_attr = 0
    empty_attr = ""

    def __init__(self, name):
        self.name = name
        self.nested = Inner()
        self.inst_fn = fn_with_args
        self.inst_none = None

    def zero_method(self):
        return self.name

    def arg_method(self, y):
        return y

    @property
    def computed(self):
        raise RuntimeError("property must NOT be evaluated during completion!")

    @property
    def exits(self):
        raise SystemExit("not an Exception")


class OnlyPrivate:
    def __init__(self):
        self._hidden = 1


class NoSingle:
    def __init__(self):
        self.visible = 1


class GetAttrObj:
    calls = []

    def __getattr__(self, name):
        GetAttrObj.calls.append(name)
        raise AttributeError(name)


obj = Child("demo")
ns = {
    "fn_no_args": fn_no_args,
    "fn_with_args": fn_with_args,
    "fn_star": fn_star,
    "Child": Child,
    "Base": Base,
    "obj": obj,
    "my_var": 99,
    "my_none": None,
    "my_str": "text",
    "try_custom": 123,
    "callable0": Callable0(),
    "callable2": Callable2(),
    "lam": lambda: 0,
    "lam2": lambda a: a,
    "only_private": OnlyPrivate(),
    "no_single": NoSingle(),
    "getattr_obj": GetAttrObj(),
    "ünï": Child("uni"),
    "plain_obj": object(),
}
comp = Completer(ns)


def pub(matches, *names):
    """The entries of `matches` named in `names` (stable subset)."""
    return [m for m in matches if m in names]


# --- 3. global_matches: keywords, soft keywords --------------------------------
import keyword

for word in keyword.kwlist + keyword.softkwlist:
    got = [m for m in comp.global_matches(word) if m in (word, word + " ", word + ":")]
    print(f"kw {word!r}: {got}")
show("kw 'tr'", sorted(m for m in comp.global_matches("tr") if m.startswith("tr")))
show("kw 'fin'", comp.global_matches("fin"))
show("kw 'impo'", comp.global_matches("impo"))
show("kw 'matc'", comp.global_matches("matc"))
show("kw '_' contains soft kw '_'", "_" in comp.global_matches("_"))
show("kw 'ca'", [m for m in comp.global_matches("ca") if m.startswith(("case", "callable0", "callable2"))])
show("kw '' includes keywords",
     all(w in comp.global_matches("") or w + " " in comp.global_matches("")
         or w + ":" in comp.global_matches("") for w in ("if", "True", "try", "case")))


# --- 4. global_matches: deterministic namespace + builtins --------------------
fake_builtins = types.SimpleNamespace(
    zz_len=len, zz_dict=dict, zz_int=int, zz_obj=object, zz_val=5, zz_dup=1,
    __builtins__={},
)
real_builtins = rlcompleter.builtins
rlcompleter.builtins = fake_builtins
try:
    ns2 = {"zz_mine": fn_no_args, "zz_args": fn_with_args, "zz_dup": fn_no_args,
           "__builtins__": {"x": 1}, "zz_none": None, "zz_cls": Child}
    c2 = Completer(ns2)
    show("order: namespace then builtins", c2.global_matches("zz"))
    show("__builtins__ skipped", c2.global_matches("__"))
    show("dup resolved from namespace", c2.global_matches("zz_dup"))
    show("no match", c2.global_matches("qq"))
    show("exact", c2.global_matches("zz_mine"))
    show("seen keyword suppresses ns", Completer({"if": 1, "iffy": 2}).global_matches("if"))
    show("ns word equal to keyword postfix once",
         [m for m in Completer({"try": fn_no_args}).global_matches("try")])
    show("complete() iterates in that order",
         [c2.complete("zz", i) for i in range(len(c2.global_matches("zz")) + 2)])
finally:
    rlcompleter.builtins = real_builtins


# --- 5. global_matches against the real builtins -------------------------------
real = Completer({}).global_matches
for name in ("len", "abs", "dict", "object", "print", "isinstance", "sorted", "list",
             "str", "int", "max", "min", "sum", "any", "all", "id", "repr"):
    got = [m for m in real(name) if m.rstrip("(): ") == name]
    print(f"builtin {name}: {got}")
show("None/True/False have no postfix",
     [m for m in real("N") + real("T") + real("F") if m.rstrip(" :") in ("None", "True", "False")])
show("__builtins__ never offered", "__builtins__" not in Completer({"__builtins__": 1}).global_matches("__"))
show("namespace callable postfix",
     Completer(ns).global_matches("fn_") + Completer(ns).global_matches("lam")
     + Completer(ns).global_matches("callable0") + Completer(ns).global_matches("callable2"))
show("namespace plain values", sorted(Completer(ns).global_matches("my_")))
show("class in ns", [m for m in Completer(ns).global_matches("Child") if m.startswith("Child(")])


# --- 6. _callable_postfix ------------------------------------------------------
cp = comp._callable_postfix
show("postfix plain int", cp(5, "five"))
show("postfix None", cp(None, "n"))
show("postfix no-arg fn", cp(fn_no_args, "f"))
show("postfix arg fn", cp(fn_with_args, "f"))
show("postfix *args fn", cp(fn_star, "f"))
show("postfix callable0", cp(Callable0(), "c"))
show("postfix callable2", cp(Callable2(), "c"))
show("postfix lambda0", cp(lambda: 0, "l"))
show("postfix lambda1", cp(lambda a: a, "l"))
show("postfix bound zero", cp(obj.zero_method, "m"))
show("postfix bound one", cp(obj.arg_method, "m"))
show("postfix class Child", cp(Child, "C"))
show("postfix class Inner", cp(Inner, "I"))
show("postfix builtin len", cp(len, "len"))
show("postfix object class", cp(object, "object"))
show("postfix word suffix kept", cp(fn_no_args, "a.b.c"))
show("postfix non-str word", cp(7, 3.5))
err("postfix str word + callable", lambda: cp(fn_no_args, 5))
err("postfix arity", lambda: comp._callable_postfix(1))
err("postfix kw", lambda: comp._callable_postfix(val=1, word="w"))


class BadSig:
    __signature__ = 5

    def __call__(self):
        return 0


err("postfix TypeError from inspect propagates", lambda: cp(BadSig(), "bad"))

# inspect.signature raising ValueError -> bare "(" ; TypeError propagates; reads the
# `inspect` module global at call time.
real_inspect = rlcompleter.inspect


class FakeSig:
    def __init__(self, params):
        self.parameters = params


class FakeInspect:
    def __init__(self, behaviour):
        self.behaviour = behaviour
        self.seen = []

    def signature(self, val):
        self.seen.append(val)
        if self.behaviour == "value":
            raise ValueError("no signature")
        if self.behaviour == "type":
            raise TypeError("no signature type")
        return FakeSig(self.behaviour)


try:
    for behaviour in ("value", {}, {"x": 1}, [], "type"):
        fake = FakeInspect(behaviour)
        rlcompleter.inspect = fake
        err(f"fake inspect {behaviour!r}", lambda: cp(fn_with_args, "w"))
        show(f"fake inspect {behaviour!r} saw", len(fake.seen))
    fake = FakeInspect({})
    rlcompleter.inspect = fake
    cp(5, "not callable")
    show("signature not consulted for non-callables", fake.seen)
finally:
    rlcompleter.inspect = real_inspect


# --- 7. attr_matches ------------------------------------------------------------
PUBLIC = (
    "obj.arg_method(", "obj.base_one(", "obj.base_val", "obj.base_zero()",
    "obj.child_val", "obj.computed", "obj.exits", "obj.name", "obj.nested",
    "obj.zero_method()", "obj.base_prop", "obj.static_zero()", "obj.class_one(",
    "obj.none_attr", "obj.zero_attr", "obj.empty_attr", "obj.inst_fn(",
    "obj.inst_none",
)
res = comp.attr_matches("obj.")
show("obj. public", pub(res, *PUBLIC))
show("obj. sorted", res == sorted(res))
show("obj. hides _private", "obj._private" not in res)
show("obj. hides dunders", not any(m.startswith("obj.__") for m in res))
show("obj. hides mangled", not any(m.startswith("obj._") for m in res))
show("obj. has no duplicates", len(res) == len(set(res)))

res = comp.attr_matches("obj._")
show("obj._ shows private", pub(res, "obj._private"))
show("obj._ hides dunders", not any(m.startswith("obj.__") for m in res))
res = comp.attr_matches("obj.__")
show("obj.__ shows dunders", pub(res, "obj.__class__(", "obj.__init__(", "obj.__dict__",
                                   "obj.__doc__", "obj.__module__"))
res = comp.attr_matches("obj.__cl")
show("obj.__cl", res)
show("obj.na", comp.attr_matches("obj.na"))
show("obj.zero", comp.attr_matches("obj.zero"))
show("obj.base_", comp.attr_matches("obj.base_"))
show("obj.none", comp.attr_matches("obj.none"))
show("obj.inst", comp.attr_matches("obj.inst"))
show("obj.nested.leaf", comp.attr_matches("obj.nested.leaf"))
show("obj.nested.", pub(comp.attr_matches("obj.nested."),
                        "obj.nested.leaf_num", "obj.nested.leaf_call()", "obj.nested.leaf_arg("))
show("obj.nested.leaf_c", comp.attr_matches("obj.nested.leaf_c"))
show("Child.base", comp.attr_matches("Child.base"))
show("Child.", pub(comp.attr_matches("Child."), "Child.child_val", "Child.base_val",
                   "Child.zero_method(", "Child.static_zero()", "Child.class_one(",
                   "Child.base_prop"))
show("Base.s", comp.attr_matches("Base.s"))
show("obj.__class__.", pub(comp.attr_matches("obj.__class__."), "obj.__class__.child_val",
                           "obj.__class__.zero_method("))
show("callable0.", pub(comp.attr_matches("callable0."), "callable0.__call__()"))
show("callable0.__ca", comp.attr_matches("callable0.__ca"))
show("callable2.__ca", comp.attr_matches("callable2.__ca"))
show("my_str.spl", comp.attr_matches("my_str.spl"))

# Only-private objects: the public listing is empty, so the `_` filter is relaxed.
show("only_private.", pub(comp.attr_matches("only_private."), "only_private._hidden"))
show("no_single.", pub(comp.attr_matches("no_single."), "no_single.visible"))
show("no_single._ falls back to dunders",
     pub(comp.attr_matches("no_single._"), "no_single.__class__(", "no_single.__init__(",
         "no_single.__dict__"))
show("plain_obj. only dunders",
     pub(comp.attr_matches("plain_obj."), "plain_obj.__class__(", "plain_obj.__init__(",
         "plain_obj.__doc__"))
show("plain_obj._ dunders", pub(comp.attr_matches("plain_obj._"),
                                "plain_obj.__class__(", "plain_obj.__eq__("))

# Unicode identifiers go through the `\w` class.
show("ünï.na", comp.attr_matches("ünï.na"))
show("ünï.nested.leaf_n", comp.attr_matches("ünï.nested.leaf_n"))

# Unevaluable / unmatched expressions.
show("missing root", comp.attr_matches("does_not_exist.x"))
show("missing attr", comp.attr_matches("obj.no_such_attribute_zzz"))
show("missing deep", comp.attr_matches("obj.nested.nope.x"))
show("no dot", comp.attr_matches("obj"))
show("empty text", comp.attr_matches(""))
show("leading space", comp.attr_matches(" obj.na"))
show("call expr", comp.attr_matches("fn_no_args().x"))
show("index expr", comp.attr_matches("ns[0].x"))
show("number", comp.attr_matches("1.5"))
show("trailing text is ignored", comp.attr_matches("obj.na me"))
show("double dot", pub(comp.attr_matches("obj..foo"), "obj.name", "obj.nested"))
show("dot only", comp.attr_matches("."))
show("dot start", comp.attr_matches(".x"))
show("property raising in expr", comp.attr_matches("obj.computed.x"))
err("BaseException from expr propagates", lambda: comp.attr_matches("obj.exits.x"))
show("syntax-ish expr", comp.attr_matches("a b.c"))

# Properties are never evaluated.
show("computed listed without evaluation", comp.attr_matches("obj.comput"))
show("base_prop listed without evaluation", comp.attr_matches("obj.base_p"))

# `__getattr__` hooks are consulted only for the names dir() reports.
GetAttrObj.calls.clear()
show("getattr_obj.", pub(comp.attr_matches("getattr_obj."), "getattr_obj.calls"))
show("getattr hook calls", GetAttrObj.calls)

# Other namespaces and module objects.
import os
import sys

mod_ns = {"os": os, "sys": sys, "types": types}
mc = Completer(mod_ns)
show("os.path.joi", mc.attr_matches("os.path.joi"))
show("os.path.sep", mc.attr_matches("os.path.sep"))
show("sys.vers", mc.attr_matches("sys.vers"))
show("os.pat", mc.attr_matches("os.pat"))
show("types.SimpleNamesp", mc.attr_matches("types.SimpleNamesp"))
show("sys.modules.ge", mc.attr_matches("sys.modules.ge"))

# Builtin-typed receivers.
show("list literal-like", Completer({"lst": [1, 2]}).attr_matches("lst.app"))
show("dict value", Completer({"dd": {"a": 1}}).attr_matches("dd.ke"))
show("tuple value", Completer({"tt": (1,)}).attr_matches("tt.cou"))
show("set value", Completer({"ss": {1}}).attr_matches("ss.uni"))
show("class object", Completer({"K": dict}).attr_matches("K.fromk"))

# Arity errors.
err("attr_matches()", lambda: comp.attr_matches())
err("attr_matches(1)", lambda: comp.attr_matches(1))
err("attr_matches None", lambda: comp.attr_matches(None))
err("global_matches()", lambda: comp.global_matches())
err("global_matches(None)", lambda: comp.global_matches(None))
err("global_matches(1)", lambda: comp.global_matches(1))
err("global_matches kw", lambda: comp.global_matches(text="fn_"))


# --- 8. get_class_members -----------------------------------------------------------
class A:
    a_attr = 1

    def a_meth(self):
        pass


class B(A):
    b_attr = 2


class C(A):
    c_attr = 3


class D(B, C):
    d_attr = 4


def count(name, members):
    return members.count(name)


gcm = get_class_members(D)
show("diamond a_attr count", count("a_attr", gcm))
show("diamond b_attr count", count("b_attr", gcm))
show("diamond c_attr count", count("c_attr", gcm))
show("diamond d_attr count", count("d_attr", gcm))
show("diamond object method count", count("__init__", gcm) == count("__init__", gcm))
show("D own sorted prefix",
     [n for n in dir(D) if not n.startswith("_")] == [n for n in sorted(set(dir(D))) if not n.startswith("_")])
show("object members", [n for n in get_class_members(object) if not n.startswith("_")])
show("object has dunders", "__class__" in get_class_members(object))
show("instance (no __bases__)", [n for n in get_class_members(5) if n == "bit_length"])
show("string value", [n for n in get_class_members("s") if n == "upper"])
show("returns list", type(get_class_members(A)).__name__)
show("A is dir(A) + dir(object)", get_class_members(A) == dir(A) + dir(object))
show("D layout", get_class_members(D) == dir(D) + dir(B) + dir(A) + dir(object)
     + dir(C) + dir(A) + dir(object))
err("get_class_members()", lambda: get_class_members())
err("get_class_members(1, 2)", lambda: get_class_members(1, 2))
err("get_class_members(klass=A)", lambda: type(get_class_members(klass=A)).__name__)


class WithBases:
    __bases__ = ()

    def __dir__(self):
        return ["zeta", "alpha"]


show("hasattr __bases__ instance", get_class_members(WithBases()))


class Fixed:
    @property
    def __bases__(self):
        return (A,)

    def __dir__(self):
        return ["fixed_attr"]


show("__bases__ property recursion", count("a_attr", get_class_members(Fixed())))

# attr_matches goes through the module-level get_class_members at call time.
real_gcm = rlcompleter.get_class_members
calls = []


def fake_gcm(klass):
    calls.append(klass)
    return ["injected_member"]


rlcompleter.get_class_members = fake_gcm
try:
    res = Completer({"o": Inner()}).attr_matches("o.inj")
    show("patched get_class_members result", res)
    show("patched get_class_members called with class", calls == [Inner])
finally:
    rlcompleter.get_class_members = real_gcm


# --- 9. complete(text, state) -----------------------------------------------------------
def collect(completer, text, limit=500):
    out = []
    state = 0
    while state < limit:
        value = completer.complete(text, state)
        if value is None:
            break
        out.append(value)
        state += 1
    return out


show("complete 'fn_'", sorted(collect(comp, "fn_")))
show("complete 'fn_' stable", collect(comp, "fn_") == collect(comp, "fn_"))
show("complete 'obj.nested.leaf'", collect(comp, "obj.nested.leaf"))
show("complete nonexistent", collect(comp, "zzz_never_matches"))
show("complete attr nonexistent", collect(comp, "obj.zzz_never_matches"))
show("complete dotted missing root", collect(comp, "nothing_here.x"))
show("complete state beyond", [comp.complete("my_", 50), comp.complete("my_", 51)])
comp.complete("fn_", 0)
show("complete negative state", comp.complete("fn_", -1) == comp.matches[-1])
show("complete matches cached", comp.matches == comp.global_matches("fn_"))
comp.complete("obj.nested.leaf", 0)
show("complete attr cached", comp.matches)
show("complete state 1 reuses matches", comp.complete("this is ignored", 1))
show("complete state 0 recomputes", comp.complete("my_var", 0))
show("complete keyword", collect(comp, "retur"))
show("complete keyword try", collect(comp, "try"))
err("complete float state", lambda: comp.complete("fn_", 1.0))
err("complete str state", lambda: comp.complete("fn_", "x"))
err("complete text None", lambda: comp.complete(None, 0))
err("complete text int", lambda: comp.complete(5, 0))
err("complete arity", lambda: comp.complete("x"))
err("complete kwargs", lambda: comp.complete(text="my_var", state=0))

fresh = Completer({"abc": 1})
err("state != 0 before state 0", lambda: fresh.complete("ab", 1))
err("state 0 then 1", lambda: (fresh.complete("ab", 0), fresh.complete("ab", 1)))


class FakeReadline:
    def __init__(self):
        self.log = []

    def insert_text(self, text):
        self.log.append(("insert_text", text))

    def redisplay(self):
        self.log.append(("redisplay",))


saved_available = rlcompleter._readline_available
had_readline = hasattr(rlcompleter, "readline")
saved_readline = getattr(rlcompleter, "readline", None)
try:
    rlcompleter._readline_available = False
    for blank in ("", " ", "   ", "\t", "\n", " \t\n "):
        show(f"blank {blank!r} (no readline)",
             [comp.complete(blank, 0), comp.complete(blank, 1), comp.complete(blank, 5)])
    
    fake = FakeReadline()
    rlcompleter.readline = fake
    rlcompleter._readline_available = True
    show("blank with readline state 0", comp.complete("  ", 0))
    show("blank with readline state 1", comp.complete("  ", 1))
    show("blank with readline log", fake.log)
    show("non-blank untouched by readline", comp.complete("my_var", 0))
    show("readline log unchanged", len(fake.log))
    rlcompleter._readline_available = 0
    show("falsy availability int", comp.complete(" ", 0))
    rlcompleter._readline_available = "yes"
    fake.log.clear()
    show("truthy availability str", comp.complete(" ", 0))
    show("truthy availability log", fake.log)
finally:
    rlcompleter._readline_available = saved_available
    if had_readline:
        rlcompleter.readline = saved_readline
    elif hasattr(rlcompleter, "readline"):
        del rlcompleter.readline

# Unicode / str-subclass text.
class MyStr(str):
    pass


show("str subclass text", comp.complete(MyStr("my_va"), 0))
show("str subclass dotted", comp.complete(MyStr("obj.nested.leaf_n"), 0))


# --- 10. Default namespace is __main__ -------------------------------------------------------
main_comp = Completer()
show("use_main_ns", main_comp.use_main_ns)
show("namespace not bound yet", hasattr(main_comp, "namespace"))
main_sentinel_xyz = 777
main_func_xyz = fn_no_args
show("main sentinel found", collect(main_comp, "main_sentinel_"))
show("main func found", collect(main_comp, "main_func_x"))
show("namespace is __main__.__dict__", main_comp.namespace is __import__("__main__").__dict__)
show("main attr via complete", collect(main_comp, "obj.nested.leaf_n"))
main_comp.namespace = {"stale": 1}
show("rebinds on each complete", collect(main_comp, "main_sentinel_"))
main_comp.use_main_ns = 0
main_comp.namespace = {"only_here_q": 1}
show("use_main_ns off keeps namespace", collect(main_comp, "only_here"))
show("use_main_ns off ignores main", collect(main_comp, "main_sentinel_"))
main_comp.use_main_ns = []
main_comp.namespace = {"only_here_q": 1}
show("falsy use_main_ns", collect(main_comp, "main_sentinel_"))

# Patched __main__ global.
real_main = rlcompleter.__main__
fake_main = types.ModuleType("fake_main")
fake_main.patched_main_name = 1
rlcompleter.__main__ = fake_main
try:
    pm = Completer()
    show("patched __main__", collect(pm, "patched_main"))
finally:
    rlcompleter.__main__ = real_main

# Namespace mutation is visible between calls.
live = {"first_one": 1}
lc = Completer(live)
show("live before", collect(lc, "first"))
live["first_two"] = fn_no_args
show("live after", sorted(collect(lc, "first")))
del live["first_one"]
show("live after delete", collect(lc, "first"))


# --- 11. Patching keyword / builtins / re ----------------------------------------------------
real_keyword = rlcompleter.keyword
rlcompleter.keyword = types.SimpleNamespace(kwlist=["alpha", "try", "None", "beta"],
                                            softkwlist=["_", "gamma", "finally"])
try:
    fakekw = Completer({})
    show("patched keywords all", [m for m in fakekw.global_matches("") if m[:1] in "abgtnf_"
                                  and m.rstrip(" :") in ("alpha", "try", "None", "beta", "_",
                                                         "gamma", "finally")])
    show("patched keywords 'a'", [m for m in fakekw.global_matches("a") if m.startswith("alpha")])
finally:
    rlcompleter.keyword = real_keyword

real_re = rlcompleter.re


class FakeMatch:
    def __init__(self, groups):
        self.groups = groups

    def group(self, *which):
        return tuple(self.groups[i - 1] for i in which)


class FakeRe:
    def __init__(self, result):
        self.result = result
        self.calls = []

    def match(self, pattern, text):
        self.calls.append((pattern, text))
        return self.result


try:
    fre = FakeRe(None)
    rlcompleter.re = fre
    show("patched re no match", comp.attr_matches("obj.na"))
    show("patched re call", fre.calls)
    fre = FakeRe(FakeMatch(["obj.nested", None, "leaf_n"]))
    rlcompleter.re = fre
    show("patched re match used", comp.attr_matches("whatever"))
finally:
    rlcompleter.re = real_re


# --- 12. Subclasses -----------------------------------------------------------------------------
class Tagging(Completer):
    def __init__(self, namespace=None):
        super().__init__(namespace)
        self.events = []

    def _callable_postfix(self, val, word):
        self.events.append(("postfix", word))
        return word + ("!" if callable(val) else "?")

    def global_matches(self, text):
        self.events.append(("global", text))
        return super().global_matches(text)

    def attr_matches(self, text):
        self.events.append(("attr", text))
        return super().attr_matches(text)


tg = Tagging(ns)
show("Tagging vars keys", sorted(vars(tg)))
show("override postfix global", tg.global_matches("fn_"))
show("override postfix attr", tg.attr_matches("obj.nested.leaf_"))
show("override complete dispatch", [tg.complete("my_v", 0), tg.complete("my_v", 1)])
show("override attr dispatch", tg.complete("obj.nested.leaf_n", 0))
show("override events", [e for e in tg.events if e[0] != "postfix"])
show("override postfix events", sorted(set(e for e in tg.events if e[0] == "postfix")))
show("Tagging isinstance", isinstance(tg, Completer))
show("Tagging module", Tagging.__module__)


class Replacing(Completer):
    def global_matches(self, text):
        return ["g:" + text]

    def attr_matches(self, text):
        return ["a:" + text, "b:" + text]


rp = Replacing({})
show("replacing global", [rp.complete("abc", i) for i in range(3)])
show("replacing attr", [rp.complete("abc.d", i) for i in range(4)])
show("replacing state0 recompute", [rp.complete("x", 0), rp.complete("y.z", 0)])


class NoSuper(Completer):
    def __init__(self):
        pass


err("NoSuper.complete", lambda: NoSuper().complete("x", 0))
err("NoSuper.global_matches", lambda: NoSuper().global_matches("x"))
err("NoSuper.attr_matches", lambda: NoSuper().attr_matches("x.y"))


class OverrideComplete(Completer):
    def complete(self, text, state):
        return "wrapped:" + str(super().complete(text, state))


oc = OverrideComplete({"wx": 1})
show("override complete", [oc.complete("w", 0), oc.complete("w", 1)])


class WithAttrs(Completer):
    use_main_ns = 0
    namespace = {"class_level_ns": 1}


show("class-level namespace", WithAttrs.__new__(WithAttrs).complete("class_level", 0))

# The bound method is usable as a readline completer callback.
cb = Completer({"cbword": 1}).complete
show("bound method", [cb("cbw", 0), cb("cbw", 1)])
show("bound method self", type(cb.__self__).__name__)
show("unbound call", Completer.complete(Completer({"ub1": 1}), "ub", 0))
err("unbound arity", lambda: Completer.complete())
show("method names", sorted(n for n in dir(Completer) if not n.startswith("__")))

print("rlcompleter native parity ok")
