# __module__ tracking for user functions and type()-created classes (#4039).
#
# CPython 3.12.3 `PyFunction_New` stores the defining globals' `__name__`
# verbatim (any object; `None` when the key is absent), and `type_new` seeds a
# namespace without `__module__` from the running frame's globals `__name__`
# (leaving it absent when that key is missing). PyRust memoizes the
# `__name__` capture on the root namespace, so this fixture also pins every
# `__name__` mutation path that must invalidate the memo.
import functools
import inspect
import pickle
import sys
import types

sys.dont_write_bytecode = True

import _func_module_4039_a as mod_a  # noqa: E402
import _func_module_4039_b as mod_b  # noqa: E402

A = "_func_module_4039_a"
B = "_func_module_4039_b"


def show(label, *values):
    print(label, *values)


def attr_or_error(obj, name):
    try:
        return repr(getattr(obj, name))
    except AttributeError as exc:
        return f"AttributeError({exc})"


# ============================================================================
# 1. Imported module: functions, lambdas, methods, closures, generators, async
# ============================================================================
show("module_name:", mod_a.__name__ == A)
show(
    "plain:",
    mod_a.g.__module__ == A,
    mod_a.lam.__module__ == A,
    mod_a.outer.__module__ == A,
    mod_a.outer().__module__ == A,
    all(f.__module__ == A for f in mod_a.make_closures()),
)
show(
    "generators_async:",
    mod_a.gen.__module__ == A,
    mod_a.coro.__module__ == A,
    mod_a.agen.__module__ == A,
    mod_a.generic_fn.__module__ == A,
)
show(
    "methods:",
    mod_a.C.m.__module__ == A,
    mod_a.C().m.__module__ == A,
    mod_a.C.cm.__module__ == A,
    vars(mod_a.C)["cm"].__module__ == A,
    mod_a.C.sm.__module__ == A,
    vars(mod_a.C)["sm"].__module__ == A,
    mod_a.C.prop.fget.__module__ == A,
    mod_a.C.Nested.nm.__module__ == A,
    mod_a.make_local_class().lm.__module__ == A,
)
show(
    "classes:",
    mod_a.C.__module__ == A,
    mod_a.C.Nested.__module__ == A,
    mod_a.make_local_class().__module__ == A,
    mod_a.NT.__module__ == A,
    mod_a.TNT.__module__ == A,
    mod_a.Color.__module__ == A,
    mod_a.FColor.__module__ == A,
    mod_a.DC.__module__ == A,
)
c_closure_1 = mod_a.outer()
c_closure_2 = mod_a.outer()
c_closure_1.__module__ = "x_4039"
show("closure_isolated:", c_closure_1.__module__, c_closure_2.__module__ == A)
del c_closure_1.__module__
show("closure_del:", c_closure_1.__module__, c_closure_2.__module__ == A)
del c_closure_1.__module__
show("closure_del_again:", c_closure_1.__module__)
c_closure_1.__module__ = 42
show("closure_non_str:", c_closure_1.__module__, mod_a.outer().__module__ == A)

# ============================================================================
# 2. type() in an imported module, explicit __module__, repr
# ============================================================================
show(
    "type_in_module:",
    mod_a.D.__module__ == A,
    repr(mod_a.D) == f"<class '{A}.D'>",
    mod_a.DMeth.__module__ == A,
    mod_a.DMeth.meth.__module__ == A,
    list(vars(mod_a.D)).index("__module__"),
)
show("type_explicit_module:", mod_a.E.__module__, repr(mod_a.E))
show(
    "type_called_from_module_fn:",
    mod_a.make_dyn().__module__ == A,
    repr(mod_a.make_dyn()) == f"<class '{A}.Dyn'>",
)
show("class_del_module:", mod_a.NoModule.__module__ == A)
here = type("Here", (), {})
show("type_in_main:", here.__module__, repr(here))
show("type_custom:", repr(type("Q", (), {"__module__": "custom"})))
show("type_non_str:", type("Q", (), {"__module__": 7}).__module__, repr(type("Q", (), {"__module__": 7})))
show("type_none:", type("Q", (), {"__module__": None}).__module__, repr(type("Q", (), {"__module__": None})))
show("type_keys:", list(type("K", (), {"x": 1}).__dict__)[:2])
show("type_new_explicit:", type.__new__(type, "TN", (), {}).__module__)


class Meta(type):
    def __new__(mcs, name, bases, ns):
        return super().__new__(mcs, name, bases, ns)


show("metaclass_call:", Meta("MC", (), {}).__module__, repr(Meta("MC", (), {})))

# ============================================================================
# 3. pickle / inspect.getmodule / functools.wraps round-trips
# ============================================================================
show(
    "pickle_functions:",
    pickle.loads(pickle.dumps(mod_a.g)) is mod_a.g,
    pickle.loads(pickle.dumps(mod_a.C.m)) is mod_a.C.m,
    pickle.loads(pickle.dumps(mod_a.outer)) is mod_a.outer,
    pickle.loads(pickle.dumps(mod_a.gen)) is mod_a.gen,
    pickle.loads(pickle.dumps(mod_a.coro)) is mod_a.coro,
)
show(
    "pickle_classes:",
    pickle.loads(pickle.dumps(mod_a.D)) is mod_a.D,
    pickle.loads(pickle.dumps(mod_a.C)) is mod_a.C,
    type(pickle.loads(pickle.dumps(mod_a.D()))) is mod_a.D,
)
for proto in range(pickle.HIGHEST_PROTOCOL + 1):
    assert pickle.loads(pickle.dumps(mod_a.g, proto)) is mod_a.g
    assert pickle.loads(pickle.dumps(mod_a.C.m, proto)) is mod_a.C.m
show("pickle_all_protocols:", True)
try:
    pickle.dumps(mod_a.lam)
except pickle.PicklingError as exc:
    show("pickle_lambda:", type(exc).__name__, "<lambda>" in str(exc), A in str(exc))
show(
    "inspect_getmodule:",
    inspect.getmodule(mod_a.g) is mod_a,
    inspect.getmodule(mod_a.lam) is mod_a,
    inspect.getmodule(mod_a.C.m) is mod_a,
    inspect.getmodule(mod_a.D) is mod_a,
    inspect.getmodule(mod_a.outer()) is mod_a,
)


@functools.wraps(mod_a.g)
def wrapper(*args):
    return mod_a.g(*args)


show("functools_wraps:", wrapper.__module__ == A, wrapper(1))


def main_fn():
    pass


show("main_invariance:", main_fn.__module__, (lambda: 0).__module__, here.__module__)

# ============================================================================
# 4. Call-error function names use __module__ (_PyObject_FunctionStr)
# ============================================================================
for fn in (mod_a.kw, main_fn):
    try:
        fn(**{"a": 1}, **{"a": 2})
    except TypeError as exc:
        show("kw_error:", str(exc).replace(A, "<mod_a>"))

# ============================================================================
# 5. exec() with explicit globals: def / lambda / class / type()
# ============================================================================
SRC = """
def f():
    pass

lam = lambda: 0

class K:
    def m(self):
        pass

D = type("D", (), {})
"""


def describe_exec(label, ns):
    show(
        label,
        repr(ns["f"].__module__),
        repr(ns["lam"].__module__),
        repr(ns["K"].__module__),
        repr(ns["K"].m.__module__),
        attr_or_error(ns["D"], "__module__"),
        "__module__" in ns["D"].__dict__,
        repr(ns["D"]),
    )


ns = {"__name__": "modq"}
exec(SRC, ns)
describe_exec("exec_named:", ns)
ns = {}
exec(SRC, ns)
describe_exec("exec_empty:", ns)
ns = {"__name__": 5}
exec(SRC, ns)
describe_exec("exec_int_name:", ns)
ns = {"__name__": None}
exec(SRC, ns)
describe_exec("exec_none_name:", ns)

sep_g = {"__name__": "glob_4039"}
sep_l = {"__name__": "loc_4039"}
exec(SRC, sep_g, sep_l)
describe_exec("exec_separate_locals:", sep_l)


class GetItemDict(dict):
    def __getitem__(self, key):
        if key == "__name__":
            return "from_getitem"
        return dict.__getitem__(self, key)


sub_g = GetItemDict(__name__="dict_subclass_4039")
exec(SRC, sub_g)
describe_exec("exec_dict_subclass:", sub_g)
sub_g2 = GetItemDict()
exec(SRC, sub_g2)
describe_exec("exec_dict_subclass_empty:", sub_g2)

ns = {}
exec("class B2:\n    del __module__\n", ns)
show("exec_class_del_module:", attr_or_error(ns["B2"], "__module__"), repr(ns["B2"]))

ns = {"__name__": "body_shadow_4039"}
exec(
    "class A:\n"
    "    __name__ = 'zzz'\n"
    "    def m(self):\n"
    "        pass\n"
    "    D = type('D', (), {})\n",
    ns,
)
show("exec_class_body_shadow:", ns["A"].__module__, ns["A"].m.__module__, ns["A"].D.__module__)

ns = {"__name__": "nested_4039"}
exec(
    "class Outer:\n"
    "    __name__ = 'zzz'\n"
    "    class Inner:\n"
    "        def m(self):\n"
    "            pass\n",
    ns,
)
show("exec_nested_class:", ns["Outer"].__module__, ns["Outer"].Inner.__module__, ns["Outer"].Inner.m.__module__)

ns = {}
exec("class M(type):\n    pass\nD = M('D', (), {})\n", ns)
show("exec_metaclass_no_name:", ns["M"].__module__, attr_or_error(ns["D"], "__module__"), repr(ns["D"]))

# ============================================================================
# 6. __name__ mutation paths in exec namespaces (memo invalidation)
# ============================================================================
ns = {"__name__": "m1"}
exec(
    """
def a():
    pass
__name__ = "m2"
def b():
    pass
Db = type("Db", (), {})
del __name__
def c():
    pass
Dc = type("Dc", (), {})
__name__ = "m3"
def d():
    pass
""",
    ns,
)
show(
    "exec_module_scope_rebind:",
    ns["a"].__module__,
    ns["b"].__module__,
    ns["Db"].__module__,
    ns["c"].__module__,
    "__module__" in ns["Dc"].__dict__,
    ns["d"].__module__,
)

loop_g = {"__name__": "loop0"}
loop_g["G"] = loop_g
exec(
    """
out = []
for i in range(5):
    if i == 1:
        G["__name__"] = "loop1"
    elif i == 2:
        G.update({"__name__": "loop2"})
    elif i == 3:
        del G["__name__"]
    elif i == 4:
        G.setdefault("__name__", "loop4")
    def f():
        return i
    out.append(f)
    out.append(lambda: i)
    out.append(type("T", (), {}))
""",
    loop_g,
)
show(
    "exec_loop_dict_mutation:",
    [attr_or_error(obj, "__module__") for obj in loop_g["out"]],
)

pop_out = []
pop_g = {"__name__": "pop0", "OUT": pop_out}
pop_g["G"] = pop_g
exec(
    """
def run():
    out = OUT
    g = G
    def before():
        pass
    out.append(before)
    g.pop("__name__")
    def after_pop():
        pass
    out.append(after_pop)
    g["__name__"] = "pop1"
    def after_set():
        pass
    out.append(after_set)
    g.clear()
    def after_clear():
        pass
    out.append(after_clear)
    g["__name__"] = "pop2"
    def after_refill():
        pass
    out.append(after_refill)
run()
""",
    pop_g,
)
show("exec_dict_pop_clear:", [repr(f.__module__) for f in pop_out], sorted(pop_g))


class MyStr(str):
    pass


sub_key_g = {"__name__": "k0"}
sub_key_g["G"] = sub_key_g
sub_key_g["MyStr"] = MyStr
exec(
    """
def before():
    pass
G[MyStr("__name__")] = "k1"
def after():
    pass
r = (before, after)
""",
    sub_key_g,
)
show("exec_str_subclass_key:", [f.__module__ for f in sub_key_g["r"]])

store_g = {"__name__": "s0"}
exec(
    """
def setname(v):
    global __name__
    __name__ = v

def delname():
    global __name__
    del __name__

setname("s1")
def f1():
    pass
setname("s2")
def f2():
    pass
setname("s3")
def f3():
    pass
delname()
def f4():
    pass
setname("s5")
def f5():
    pass
r = [f1, f2, f3, f4, f5]
""",
    store_g,
)
show("exec_store_global:", [f.__module__ for f in store_g["r"]])

sep_g2 = {"__name__": "sep0"}
sep_g2["G"] = sep_g2
sep_l2 = {}
exec(
    """
out = []
for i in range(3):
    if i == 1:
        G["__name__"] = "sep1"
    elif i == 2:
        del G["__name__"]
    def f():
        return i
    out.append(f)
""",
    sep_g2,
    sep_l2,
)
show("exec_separate_loop:", [f.__module__ for f in sep_l2["out"]])

# ============================================================================
# 7. Non-exposed module namespace: module-scope / global / del rebinding
# ============================================================================
show(
    "module_b_loop:",
    [f.__module__ for f in mod_b.loop_fns],
    mod_b.D_loop.__module__,
)
show(
    "module_b_store_global:",
    mod_b.first.__module__ == B,
    mod_b.sg1.__module__,
    mod_b.sg2.__module__,
    mod_b.D_sg2.__module__,
    repr(mod_b.after_global_del.__module__),
    "__module__" in mod_b.D_after_global_del.__dict__,
)
show(
    "module_b_store_del:",
    mod_b.after_store.__module__,
    repr(mod_b.after_del.__module__),
    mod_b.AfterDel.__module__,
    repr(mod_b.AfterDel.m.__module__),
    attr_or_error(mod_b.D_after_del, "__module__"),
    mod_b.restored.__module__ == B,
)
show("module_b_make_initial:", mod_b.make().__module__ == B)
setattr(mod_b, "__name__", "via_setattr_4039")
show("module_b_setattr:", mod_b.make().__module__)
mod_b.__name__ = "via_assign_4039"
show("module_b_assign:", mod_b.make().__module__)
delattr(mod_b, "__name__")
show("module_b_delattr:", repr(mod_b.make().__module__))
mod_b.set_name("via_global_store_4039")
show("module_b_global_store:", mod_b.make().__module__)
mod_b.__name__ = B
show("module_b_restored:", mod_b.make().__module__ == B)

# ============================================================================
# 8. Main module globals rebinding, types.FunctionType
# ============================================================================
g = globals()
orig_name = g["__name__"]
try:
    g["__name__"] = "changed_main_4039"

    def after_change():
        pass

    T_after = type("T_after", (), {})
finally:
    g["__name__"] = orig_name


def after_restore():
    pass


show(
    "main_globals_rebind:",
    after_change.__module__,
    T_after.__module__,
    after_restore.__module__,
)


def factory_template():
    def inner():
        return 1

    return inner, (lambda: 2), type("FT", (), {})


ft_globals = {"__name__": "ftmod_4039"}
ft_fn = types.FunctionType(factory_template.__code__, ft_globals)
ft_1 = ft_fn()
ft_globals["__name__"] = "ftmod2_4039"
ft_2 = ft_fn()
del ft_globals["__name__"]
ft_3 = ft_fn()
show(
    "function_type:",
    ft_fn.__module__,
    [ft_1[0].__module__, ft_1[1].__module__, ft_1[2].__module__],
    [ft_2[0].__module__, ft_2[1].__module__, ft_2[2].__module__],
    [repr(ft_3[0].__module__), repr(ft_3[1].__module__), attr_or_error(ft_3[2], "__module__")],
    repr(types.FunctionType(factory_template.__code__, {}).__module__),
)

# ============================================================================
# 9. Builtin / stdlib invariance
# ============================================================================
import json  # noqa: E402
import textwrap  # noqa: E402

show(
    "builtin_stdlib:",
    len.__module__,
    int.__module__,
    object.__module__,
    json.dumps.__module__,
    textwrap.dedent.__module__,
    types.SimpleNamespace.__module__,
)
