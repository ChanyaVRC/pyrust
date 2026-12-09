import builtins
import sys
import types


# ============================================================================
# 1. Shared docstring Value identity and sibling isolation (#4014)
# ============================================================================
def mk_short():
    def inner(x):
        "hello"
        return x

    return inner


def mk_long():
    def inner(x):
        "This is a deliberately long docstring exceeding any small-string inline buffer."
        return x

    return inner


def mk_nodoc():
    def inner(x):
        return x

    return inner


def mk_lambda():
    return lambda x: x


s1 = mk_short()
s2 = mk_short()
print("short_doc_eq:", s1.__doc__ == "hello", s2.__doc__ == "hello")
print("short_doc_is:", s1.__doc__ is s2.__doc__)

l1 = mk_long()
l2 = mk_long()
print("long_doc_eq:", l1.__doc__ == l2.__doc__, len(l1.__doc__))
print("long_doc_is:", l1.__doc__ is l2.__doc__)

n1 = mk_nodoc()
n2 = mk_nodoc()
print("nodoc:", n1.__doc__ is None, n2.__doc__ is None, mk_lambda().__doc__ is None)

# Mutating / deleting __doc__ on one closure must NEVER affect siblings or future closures.
l1.__doc__ = "changed"
print(
    "doc_mutate_isolated:",
    l1.__doc__,
    l2.__doc__ == mk_long().__doc__,
    l2.__doc__ is mk_long().__doc__,
)
del l1.__doc__
print(
    "doc_delete_isolated:",
    l1.__doc__ is None,
    l2.__doc__ is mk_long().__doc__,
)
l2.__doc__ = 12345
print("doc_non_str:", l2.__doc__, mk_long().__doc__ is mk_long().__doc__)


# ============================================================================
# 2. Loop rebinding globals()['__builtins__'] mid-loop + all dict write paths
# ============================================================================
g = globals()
orig_builtins = g["__builtins__"]
_print = print
_setattr = setattr
_delattr = delattr
_range = range
try:
    custom_a = {"tag": "A"}
    custom_b = {"tag": "B"}
    custom_c = {"tag": "C"}
    custom_d = {"tag": "D"}
    custom_mod = types.ModuleType("custom_mod_4014")
    custom_mod.tag = "MOD"

    class SubMod(types.ModuleType):
        pass

    sub_mod = SubMod("sub_mod_4014")
    sub_mod.tag = "SUBMOD"

    # 2a. Loop rebinding via globals()['__builtins__'] on iteration 1
    fns_loop = []
    lams_loop = []
    for i in _range(4):
        if i == 1:
            g["__builtins__"] = custom_a
        elif i == 3:
            g["__builtins__"] = custom_b

        def f():
            return i

        fns_loop.append(f)
        lams_loop.append(lambda: i)

    _print(
        "loop_dict_rebind_def:",
        fns_loop[0].__builtins__ is builtins.__dict__,
        fns_loop[1].__builtins__ is custom_a,
        fns_loop[2].__builtins__ is custom_a,
        fns_loop[3].__builtins__ is custom_b,
    )
    _print(
        "loop_dict_rebind_lam:",
        lams_loop[0].__builtins__ is builtins.__dict__,
        lams_loop[1].__builtins__ is custom_a,
        lams_loop[2].__builtins__ is custom_a,
        lams_loop[3].__builtins__ is custom_b,
    )

    # 2b. STORE_GLOBAL from inside a function (uncached + repeated cached store)
    def set_global_builtins(val):
        global __builtins__
        __builtins__ = val

    def del_global_builtins():
        global __builtins__
        del __builtins__

    set_global_builtins(custom_c)

    def f_sg1():
        pass

    set_global_builtins(custom_d)

    def f_sg2():
        pass

    set_global_builtins(custom_mod)

    def f_sg3():
        pass

    set_global_builtins(sub_mod)

    def f_sg4():
        pass

    del_global_builtins()

    def f_sg_del():
        pass

    _print(
        "store_global_paths:",
        f_sg1.__builtins__ is custom_c,
        f_sg2.__builtins__ is custom_d,
        f_sg3.__builtins__ is custom_mod.__dict__,
        f_sg4.__builtins__ is sub_mod.__dict__,
        f_sg_del.__builtins__ is builtins.__dict__,
    )

    # 2c. dict.setdefault, dict.update, dict.pop, del globals()['__builtins__']
    g.setdefault("__builtins__", custom_a)

    def f_setdefault():
        pass

    g.update({"__builtins__": custom_b})

    def f_update():
        pass

    popped = g.pop("__builtins__")

    def f_pop():
        pass

    g["__builtins__"] = custom_c
    del g["__builtins__"]

    def f_delitem():
        pass

    _print(
        "dict_methods:",
        f_setdefault.__builtins__ is custom_a,
        f_update.__builtins__ is custom_b,
        popped is custom_b,
        f_pop.__builtins__ is builtins.__dict__,
        f_delitem.__builtins__ is builtins.__dict__,
    )

    # 2d. str-subclass key mutation on globals()
    g["__builtins__"] = orig_builtins

    class MyStr(str):
        pass

    g["__builtins__"] = custom_a

    def f_before_substr():
        pass

    g[MyStr("__builtins__")] = custom_d

    def f_after_substr():
        pass

    _print(
        "str_subclass_key:",
        f_before_substr.__builtins__ is custom_a,
        f_after_substr.__builtins__ is custom_d,
    )

    # 2e. setattr / delattr on module object (sys.modules[__name__])
    this_mod = sys.modules[__name__]
    _setattr(this_mod, "__builtins__", custom_c)

    def f_setattr():
        pass

    _delattr(this_mod, "__builtins__")

    def f_delattr():
        pass

    _print(
        "module_setattr_delattr:",
        f_setattr.__builtins__ is custom_c,
        f_delattr.__builtins__ is builtins.__dict__,
    )
finally:
    g["__builtins__"] = orig_builtins


# ============================================================================
# 3. Module-scope SyncModuleGlobal + del __builtins__ (pre-exposure via exec)
# ============================================================================
# Test inside fresh module-like exec namespaces without touching globals() dict directly
ns_sync = {}
exec(
    """
def f0():
    pass

__builtins__ = {"phase": 1}

def f1():
    pass

def f2():
    pass

__builtins__ = {"phase": 2}

def f3():
    pass

del __builtins__

def f4():
    pass
""",
    ns_sync,
)
print(
    "module_sync_and_del:",
    ns_sync["f0"].__builtins__ is builtins.__dict__,
    ns_sync["f1"].__builtins__,
    ns_sync["f1"].__builtins__ is ns_sync["f2"].__builtins__,
    ns_sync["f3"].__builtins__,
    ns_sync["f4"].__builtins__ is builtins.__dict__,
)


# ============================================================================
# 4. exec() with custom dict & module: nested def, lambda, class body, comps, PEP 695
# ============================================================================
exec_custom_dict = {
    "__build_class__": builtins.__build_class__,
    "range": builtins.range,
    "list": builtins.list,
    "marker": "DICT_4014",
}
ns_nested_dict = {"__name__": "exec_dict_mod_4014", "__builtins__": exec_custom_dict}
exec(
    """
def outer():
    def inner():
        "nested doc"
        return 1
    lam = lambda y: y + 1
    return inner, lam

class Box:
    def method(self):
        return 2

    def make_in_class(self):
        return [lambda i=i: i for i in range(3)]

def generic_fn[T](x: T) -> T:
    return x

comp_fns = [(lambda j=j: j) for j in range(3)]
gen_fns = list((lambda k=k: k) for k in range(2))
""",
    ns_nested_dict,
)
inner_d1, lam_d1 = ns_nested_dict["outer"]()
inner_d2, lam_d2 = ns_nested_dict["outer"]()
class_lams = ns_nested_dict["Box"]().make_in_class()
print(
    "exec_nested_dict:",
    ns_nested_dict["outer"].__builtins__ is exec_custom_dict,
    inner_d1.__builtins__ is exec_custom_dict,
    inner_d1.__doc__ is inner_d2.__doc__,
    lam_d1.__builtins__ is exec_custom_dict,
    lam_d2.__builtins__ is exec_custom_dict,
    ns_nested_dict["Box"].method.__builtins__ is exec_custom_dict,
    all(f.__builtins__ is exec_custom_dict for f in class_lams),
    ns_nested_dict["generic_fn"].__builtins__ is exec_custom_dict,
    all(f.__builtins__ is exec_custom_dict for f in ns_nested_dict["comp_fns"]),
    all(f.__builtins__ is exec_custom_dict for f in ns_nested_dict["gen_fns"]),
)

exec_custom_mod = types.ModuleType("exec_custom_mod_4014")
exec_custom_mod.__build_class__ = builtins.__build_class__
exec_custom_mod.range = builtins.range
exec_custom_mod.list = builtins.list
exec_custom_mod.marker = "MOD_4014"
ns_nested_mod = {"__name__": "exec_mod_mod_4014", "__builtins__": exec_custom_mod}
exec(
    """
def outer():
    def inner():
        return 1
    return inner, (lambda: 2)

class C:
    def m(self):
        return 3

lams = [lambda: x for x in range(2)]
""",
    ns_nested_mod,
)
inner_m, lam_m = ns_nested_mod["outer"]()
print(
    "exec_nested_mod:",
    ns_nested_mod["outer"].__builtins__ is exec_custom_mod.__dict__,
    inner_m.__builtins__ is exec_custom_mod.__dict__,
    lam_m.__builtins__ is exec_custom_mod.__dict__,
    ns_nested_mod["C"].m.__builtins__ is exec_custom_mod.__dict__,
    all(f.__builtins__ is exec_custom_mod.__dict__ for f in ns_nested_mod["lams"]),
)


# ============================================================================
# 5. exec(src, g, l) with SEPARATE globals and locals, mutating g['__builtins__']
# ============================================================================
sep_b1 = {"step": 1, "range": builtins.range}
sep_b2 = {"step": 2, "range": builtins.range}
sep_g = {"__builtins__": builtins}
sep_l = {}
sep_g["G"] = sep_g
sep_g["B1"] = sep_b1
sep_g["B2"] = sep_b2
exec(
    """
out = []
for i in range(4):
    if i == 1:
        G["__builtins__"] = B1
    elif i == 2:
        G["__builtins__"] = B2
    elif i == 3:
        del G["__builtins__"]
    def f():
        return i
    out.append(f)
""",
    sep_g,
    sep_l,
)
print(
    "exec_sep_gl:",
    sep_l["out"][0].__builtins__ is builtins.__dict__,
    sep_l["out"][1].__builtins__ is sep_b1,
    sep_l["out"][2].__builtins__ is sep_b2,
    sep_l["out"][3].__builtins__ is builtins.__dict__,
)

# Mutating globals via g.clear() in separate globals/locals exec
sep_g2 = {"__builtins__": builtins}
sep_l2 = {}
sep_g2["G"] = sep_g2
sep_g2["CUSTOM"] = {"cleared": False}
exec(
    """
G["__builtins__"] = CUSTOM
def before_clear():
    pass
G.clear()
def after_clear():
    pass
""",
    sep_g2,
    sep_l2,
)
print(
    "exec_sep_gl_clear:",
    sep_l2["before_clear"].__builtins__ == {"cleared": False},
    sep_l2["after_clear"].__builtins__ is builtins.__dict__,
)


# ============================================================================
# 6. types.FunctionType(code, custom_globals) & dict subclass / custom mapping
# ============================================================================
def factory_template():
    def inner():
        "ft doc"
        return 1

    return inner, (lambda: 2)


ft_b1 = {"ft": 1}
ft_b2 = {"ft": 2}
ft_globals = {"__builtins__": ft_b1}
ft_fn = types.FunctionType(factory_template.__code__, ft_globals)
ft_i1, ft_l1 = ft_fn()
ft_globals["__builtins__"] = ft_b2
ft_i2, ft_l2 = ft_fn()
ft_globals["__builtins__"] = builtins
ft_i3, ft_l3 = ft_fn()
print(
    "function_type_rebind:",
    ft_fn.__builtins__ is ft_b1,
    ft_i1.__builtins__ is ft_b1,
    ft_l1.__builtins__ is ft_b1,
    ft_i2.__builtins__ is ft_b2,
    ft_l2.__builtins__ is ft_b2,
    ft_i3.__builtins__ is builtins.__dict__,
    ft_l3.__builtins__ is builtins.__dict__,
    ft_i1.__doc__ is ft_i2.__doc__,
)


class CustomDict(dict):
    pass


cd_b1 = {"cd": 1}
cd_b2 = {"cd": 2}
cd_g = CustomDict(__builtins__=cd_b1)
cd_g["G"] = cd_g
cd_g["B2"] = cd_b2
exec(
    """
def cd_f1():
    pass
G["__builtins__"] = B2
def cd_f2():
    pass
""",
    cd_g,
)
print(
    "dict_subclass_globals:",
    cd_g["cd_f1"].__builtins__ is cd_b1,
    cd_g["cd_f2"].__builtins__ is cd_b2,
)


class CustomMapping:
    def __init__(self):
        self.data = {}

    def __getitem__(self, key):
        return self.data[key]

    def __setitem__(self, key, value):
        self.data[key] = value

    def __delitem__(self, key):
        del self.data[key]


cm_b1 = {"cm": 1}
cm_b2 = {"cm": 2}
cm_g = {"__builtins__": cm_b1}
cm_g["G"] = cm_g
cm_g["B2"] = cm_b2
cm_l = CustomMapping()
exec(
    """
def cm_f1():
    pass
G["__builtins__"] = B2
def cm_f2():
    pass
""",
    cm_g,
    cm_l,
)
print(
    "custom_mapping_locals:",
    cm_l["cm_f1"].__builtins__ is cm_b1,
    cm_l["cm_f2"].__builtins__ is cm_b2,
)
