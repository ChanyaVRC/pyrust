# Parity fixture for class-creation hook order, Python 3.12 __set_name__ notes,
# __mro_entries__, C3 MRO conflicts, zero-arg super()/__class__ cells, and
# types.new_class/prepare_class (ChanyaVRC/pyrust#4280).
import types

def show_err(label, fn):
    try: res = fn()
    except BaseException as exc: print(f"{label}: {type(exc).__name__}: {exc}")
    else: print(f"{label}: OK {res!r}")

# === 1. Full end-to-end class-creation hook call order & kwarg forwarding ===
print("=== 1. full hook order ===")
log = []

class RecordingDict(dict):
    def __setitem__(self, k, v):
        if not k.startswith("__"): log.append(f"ns.__setitem__:{k}")
        super().__setitem__(k, v)

class OrderMeta(type):
    @classmethod
    def __prepare__(mcls, name, bases, **kw):
        log.append(f"{mcls.__name__}.__prepare__:{name}:{[b.__name__ for b in bases]}:{sorted(kw.items())}")
        return RecordingDict()
    def __new__(mcls, name, bases, ns, **kw):
        log.append(f"{mcls.__name__}.__new__:{name}:{sorted(kw.items())}")
        cls = super().__new__(mcls, name, bases, ns, **kw)
        log.append(f"{mcls.__name__}.__new__.after:{name}")
        return cls
    def __init__(cls, name, bases, ns, **kw):
        log.append(f"{type(cls).__name__}.__init__:{name}:{sorted(kw.items())}")
        super().__init__(name, bases, ns)

class SubOrderMeta(OrderMeta): pass
class TrackedDesc:
    def __set_name__(self, owner, name): log.append(f"__set_name__:{owner.__name__}.{name}")
class OrderBase(metaclass=SubOrderMeta):
    def __init_subclass__(cls, **kw):
        log.append(f"__init_subclass__:{cls.__name__}:{sorted(kw.items())}"); super().__init_subclass__()
class BaseEntry:
    def __mro_entries__(self, bases):
        log.append(f"__mro_entries__:{len(bases)}"); return (OrderBase,)

log.clear(); entry_inst = BaseEntry()
class FullOrder(entry_inst, metaclass=OrderMeta, flag=1, mode="fast"):
    log.append("body.start")
    first = TrackedDesc(); second = TrackedDesc()
    log.append("body.end")
print("meta:", type(FullOrder).__name__, "orig_ok:", FullOrder.__orig_bases__ == (entry_inst,))
for item in log: print(" ", item)

# === 2. Failure propagation & short-circuiting at each stage ===
print("=== 2. failure short-circuiting ===")
class FailMeta(type):
    fail_stage = None
    @classmethod
    def __prepare__(mcls, name, bases, **kw):
        log.append("prepare")
        if mcls.fail_stage == "prepare": raise RuntimeError("boom-prepare")
        return {}
    def __new__(mcls, name, bases, ns, **kw):
        log.append("new"); return super().__new__(mcls, name, bases, ns, **kw)
    def __init__(cls, name, bases, ns, **kw):
        log.append("init")
        if cls.fail_stage == "init": raise RuntimeError("boom-init")
        super().__init__(name, bases, ns)
class FailDesc:
    def __init__(self, fail=False): self.fail = fail
    def __set_name__(self, owner, name):
        log.append(f"set_name:{name}")
        if self.fail: raise ValueError(f"boom-{name}")
class FailBase(metaclass=FailMeta):
    def __init_subclass__(cls, fail_isc=False, **kw):
        log.append("init_subclass")
        if fail_isc: raise KeyError("boom-isc")

for stage in ("prepare", "body", "set_name", "init_subclass", "init"):
    log.clear()
    FailMeta.fail_stage = stage
    try:
        class Failed(FailBase, fail_isc=(stage == "init_subclass")):
            log.append("body")
            if stage == "body": raise RuntimeError("boom-body")
            d1 = FailDesc(stage == "set_name")
            d2 = FailDesc(False)
    except BaseException as exc:
        print(f"stage={stage}: {type(exc).__name__}: {exc} | log={log}")
FailMeta.fail_stage = None

# === 3. Python 3.12 __set_name__ exception handling & __notes__ ===
print("=== 3. __set_name__ 3.12 notes ===")
class RaisingDesc:
    def __init__(self, factory): self.factory = factory
    def __set_name__(self, owner, name): raise self.factory()

def pre_noted():
    e = ValueError("pre")
    e.add_note("existing-note")
    return e

for label, factory in (
    ("ValueError", lambda: ValueError("v-err")),
    ("TypeError", lambda: TypeError("t-err")),
    ("RuntimeError", lambda: RuntimeError("r-err")),
    ("BaseException", lambda: BaseException("b-err")),
    ("pre_noted", pre_noted),
):
    try:
        class Host: attr = RaisingDesc(factory)
    except BaseException as exc:
        print(label, type(exc).__name__, str(exc), exc.__cause__, getattr(exc, "__notes__", None))

class NestedClassWithSetName:
    def __set_name__(self, owner, name): print("WRONG: NestedClassWithSetName.__set_name__")
class MetaWithSetName(type):
    def __set_name__(self, owner, name): print(f"MetaWithSetName.__set_name__: {self.__name__} {owner.__name__}.{name}")
class NestedWithMeta(metaclass=MetaWithSetName): pass
class ClassAttrHost:
    plain = NestedClassWithSetName
    with_meta = NestedWithMeta
print("class attr host ok:", ClassAttrHost.plain is NestedClassWithSetName)

# === 4. __mro_entries__ interactions ===
print("=== 4. __mro_entries__ ===")
class MroEntry:
    def __init__(self, result): self.result = result
    def __mro_entries__(self, bases): return self.result

class B1: pass
class B2: pass
e0, e1, e2 = MroEntry(()), MroEntry((B1,)), MroEntry((B1, B2))
class FromZero(e0): pass
class FromOne(e1): pass
class FromPair(e0, e2): pass
print("FromZero:", [c.__name__ for c in FromZero.__bases__], FromZero.__orig_bases__ == (e0,))
print("FromOne:", [c.__name__ for c in FromOne.__bases__], types.get_original_bases(FromOne) == (e1,))
print("FromPair:", [c.__name__ for c in FromPair.__bases__], FromPair.__orig_bases__ == (e0, e2))
show_err("non-tuple", lambda: exec("class BadMro(MroEntry([B1])): pass", {"MroEntry": MroEntry, "B1": B1}))

class TypeSubWithMroEntries(type):
    def __mro_entries__(self, bases):
        print("WRONG: type subclass __mro_entries__ called")
        return ()
class ActualTypeBase(metaclass=TypeSubWithMroEntries): pass
class SubOfActual(ActualTypeBase): pass
print("type-sub skipped:", [c.__name__ for c in SubOfActual.__bases__], hasattr(SubOfActual, "__orig_bases__"))

# === 5. C3 MRO linearization, conflicts, duplicate base & metaclass conflict ===
print("=== 5. C3 MRO & conflicts ===")
class O: pass
class A(O): pass
class B(O): pass
class C(O): pass
class D(A, B): pass
class E(B, C): pass
class F(D, E): pass
print("F mro:", [c.__name__ for c in F.__mro__], "bases:", [c.__name__ for c in F.__bases__])
show_err("mro_base_sub", lambda: type("Bad1", (O, A), {}))
show_err("mro_cross", lambda: type("Bad2", (type("X", (A, B), {}), type("Y", (B, A), {})), {}))
show_err("dup_base", lambda: type("Dup", (A, A), {}))

class M1(type):
    @classmethod
    def __prepare__(mcls, name, bases, **kw): log.append("M1.prepare"); return {}
class M2(type): pass
class BaseM2(metaclass=M2): pass
log.clear()
show_err("meta_conflict_stmt", lambda: exec("class MC(BaseM2, metaclass=M1):\n    log.append('MC.body')", {"BaseM2": BaseM2, "M1": M1, "log": log}))
print("meta_conflict_log:", log)

# === 6. Zero-arg super() across method kinds, properties & metaclass hooks ===
print("=== 6. super() method kinds & hooks ===")
class SBase:
    def m(self): return f"SBase.m:{type(self).__name__}"
    @classmethod
    def cm(cls): return f"SBase.cm:{cls.__name__}"
    @property
    def p(self): return self._v
    @p.setter
    def p(self, v): self._v = v * 10
    @p.deleter
    def p(self): self._v = -1

class HookCallMeta(type):
    def __init__(cls, name, bases, ns):
        log.append(f"HookCallMeta.init:{cls.cm()}")
        super().__init__(name, bases, ns)
class HookCallDesc:
    def __set_name__(self, owner, name): log.append(f"HookCallDesc.set_name:{owner.cm()}")

log.clear()
class SChild(SBase, metaclass=HookCallMeta):
    hook_d = HookCallDesc()
    def m(self): return "SChild+" + super().m()
    @classmethod
    def cm(cls): return "SChild+" + super().cm()
    @staticmethod
    def sm_noarg(): return super()
    @staticmethod
    def sm_witharg(obj): return "sm+" + super().m()
    @property
    def p(self): return super().p + 1
    @p.setter
    def p(self, v): super(SChild, type(self)).p.fset(self, v + 2)
    @p.deleter
    def p(self): super(SChild, type(self)).p.fdel(self)

print("hook_super_log:", log)
sc = SChild()
sc.p = 3
print("methods:", sc.m(), SChild.cm(), SChild.sm_witharg(sc), sc.p)
del sc.p
print("after del p:", sc._v)
show_err("sm_noarg", SChild.sm_noarg)

# === 7. Zero-arg super() & __class__ in closures, comps, genexprs, lambdas ===
print("=== 7. super() closures/comps/lambdas ===")
class CompChild(SBase):
    def nested_noarg(self):
        def inner(): return super().m()
        return inner()
    def nested_witharg(self):
        def inner(x): return super().m()
        return inner(self)
    def deep_class_cell(self):
        def a():
            def b(): return __class__.__name__
            return b()
        return a()
    def comps(self):
        return ([super().m() for _ in range(2)], {i: super().m() for i in range(1)}, {super().m() for _ in range(2)})
    def genexp(self): return list(super().m() for _ in range(1))
    def lam_noarg(self): return (lambda: super().m())()
    def lam_witharg(self): return (lambda s: super().m())(self)

cc = CompChild()
print("nested_witharg:", cc.nested_witharg(), "deep_class:", cc.deep_class_cell())
print("comps:", cc.comps(), "lam_witharg:", cc.lam_witharg())
show_err("nested_noarg", cc.nested_noarg)
show_err("genexp", cc.genexp)
show_err("lam_noarg", cc.lam_noarg)

# === 8. Zero-arg super() parameter binding, deletion & moved methods ===
print("=== 8. super() param & binding edges ===")
class EdgeChild(SBase):
    def renamed(this): return super().m()
    def rebind_ok(self): self = EdgeChild(); return super().m()
    def rebind_bad(self): self = SBase(); return super().m()
    def del_self_bare(self): del self; return super()
    def del_self_attr(self): del self; return super().m()

def external_method(self): return super().m()
class Other:
    moved = EdgeChild.renamed
    ext = external_method

ec = EdgeChild()
print("renamed:", ec.renamed(), "rebind_ok:", ec.rebind_ok())
show_err("rebind_bad", ec.rebind_bad)
show_err("del_self_bare", ec.del_self_bare)
show_err("del_self_attr", ec.del_self_attr)
show_err("moved_method", lambda: Other().moved())
show_err("external_method", lambda: Other().ext())

# === 9. __classcell__ validation ===
print("=== 9. __classcell__ ===")
show_err("type_bad_cell", lambda: type("T", (), {"__classcell__": 123}))
c_ok = types.CellType()
T_ok = type("T_ok", (), {"__classcell__": c_ok})
print("type_valid_cell:", c_ok.cell_contents is T_ok, "__classcell__" in T_ok.__dict__)

class ReplaceCellMeta(type):
    def __new__(mcls, name, bases, ns): ns["__classcell__"] = 123; return super().__new__(mcls, name, bases, ns)
class DropCellMeta(type):
    def __new__(mcls, name, bases, ns): ns.pop("__classcell__", None); return super().__new__(mcls, name, bases, ns)
class SwapCellMeta(type):
    def __new__(mcls, name, bases, ns): super().__new__(mcls, name, bases, ns); return type("Swapped", (), {})

show_err("replace_cell", lambda: exec("class RC(metaclass=ReplaceCellMeta):\n    def f(self): return super()", {"ReplaceCellMeta": ReplaceCellMeta}))
show_err("drop_cell", lambda: exec("class DC(metaclass=DropCellMeta):\n    def f(self): return super()", {"DropCellMeta": DropCellMeta}))
show_err("swap_cell", lambda: exec("class SC(metaclass=SwapCellMeta):\n    def f(self): return super()", {"SwapCellMeta": SwapCellMeta}))

# === 10. types.new_class & types.prepare_class parity ===
print("=== 10. types.new_class & prepare_class ===")
log.clear()
orig_kw = {"metaclass": OrderMeta, "k": 7}
meta, ns, kw_out = types.prepare_class("Prep", (OrderBase,), orig_kw)
print("prepare_class:", meta.__name__, type(ns).__name__, kw_out, "orig_kw_intact:", orig_kw == {"metaclass": OrderMeta, "k": 7})
log.clear()
e_new = BaseEntry()
def exec_body(ns):
    log.append("exec_body.start"); ns["d"] = TrackedDesc(); log.append("exec_body.end")
Dyn = types.new_class("DynCls", (e_new,), {"metaclass": OrderMeta, "x": 5}, exec_body)
print("Dyn:", type(Dyn).__name__, [c.__name__ for c in Dyn.__bases__], Dyn.__orig_bases__ == (e_new,))
for item in log: print(" ", item)
