# CPython 3.12.3 parity tests for pre-interned keyed instance stores and
# hoisted `holds_for` validation in native `@dataclass` `__init__` (W11, #4021).
import gc
import weakref
from dataclasses import FrozenInstanceError, InitVar, KW_ONLY, dataclass, field


def attempt(label, fn, *args, **kwargs):
    try:
        res = fn(*args, **kwargs)
    except Exception as exc:
        print(label, "ERR", type(exc).__name__, exc)
    else:
        print(label, "OK", res)


# 1. Non-frozen dataclass with user-defined __setattr__ logging every call
setattr_log = []


@dataclass
class LoggedSetAttr:
    x: int
    y: str = "def"
    z: int = field(default_factory=lambda: 99)

    def __setattr__(self, name, value):
        setattr_log.append((name, value))
        object.__setattr__(self, name, value)


for i in range(4):
    o = LoggedSetAttr(i)
print("logged_setattr_pos:", setattr_log)
setattr_log.clear()
o_kw = LoggedSetAttr(z=7, x=1, y="k")
print("logged_setattr_kw:", setattr_log, list(vars(o_kw).items()))


# Subclass adding __setattr__ over a plain base dataclass
sub_log = []


@dataclass
class PlainBase:
    a: int
    b: int


class LoggedSub(PlainBase):
    def __setattr__(self, name, value):
        sub_log.append((name, value))
        object.__setattr__(self, name, value)


# Warm up PlainBase's InitWrites first, then instantiate LoggedSub
p_warm = [PlainBase(i, i + 1) for i in range(4)]
s_inst = LoggedSub(10, 20)
print("plain_then_sub:", [vars(p) for p in p_warm], vars(s_inst), sub_log)


# 2. Data-descriptor class attribute for a field (non-frozen and frozen)
desc_log = []


class TrackingDesc:
    def __init__(self, tag, default):
        self.tag = tag
        self.default = default

    def __set_name__(self, owner, name):
        self.private = f"_desc_{name}"

    def __get__(self, obj, objtype=None):
        if obj is None:
            return self.default
        return getattr(obj, self.private, self.default)

    def __set__(self, obj, value):
        desc_log.append((self.tag, value))
        object.__setattr__(obj, self.private, value * 2)


@dataclass
class WithDesc:
    a: int = TrackingDesc("a", 5)
    b: int = 1


for i in range(4):
    wd = WithDesc(i, i + 10)
print("desc_nonfrozen:", desc_log, wd.a, wd.b, list(vars(wd).items()))
desc_log.clear()
wd_def = WithDesc()
print("desc_nonfrozen_default:", desc_log, wd_def.a, wd_def.b)


@dataclass(frozen=True)
class FrozenWithDesc:
    a: int = TrackingDesc("fa", 3)
    b: int = 2


desc_log.clear()
for i in range(3):
    fwd = FrozenWithDesc(i, i + 5)
print("desc_frozen:", desc_log, fwd.a, fwd.b, list(vars(fwd).items()))


# Descriptor on field 0 mutating the class mid-init to add a descriptor on field 1
mid_desc_log = []


class MutatingDesc:
    def __init__(self):
        self.armed = False

    def __get__(self, obj, objtype=None):
        if obj is None:
            return 0
        return obj.__dict__.get("_m_a", 0)

    def __set__(self, obj, value):
        mid_desc_log.append(("a", value))
        object.__setattr__(obj, "_m_a", value)
        if self.armed:
            self.armed = False
            d = TrackingDesc("mid_b", 0)
            d.__set_name__(MidDescTarget, "b")
            MidDescTarget.b = d


mut_desc = MutatingDesc()


@dataclass
class MidDescTarget:
    a: int = mut_desc
    b: int = 10


m1 = MidDescTarget(1, 2)
m2 = MidDescTarget(3, 4)
mut_desc.armed = True
m3 = MidDescTarget(5, 6)
print("mid_desc:", mid_desc_log, desc_log, vars(m1), vars(m2), vars(m3), m3.b)


# 3. default_factory mutating the class or self mid-init
# 3a. default_factory installs a data descriptor on a later field mid-init
desc_log.clear()
factory_arm = {"install_desc": False}


def fac_install_desc():
    if factory_arm["install_desc"]:
        factory_arm["install_desc"] = False
        d = TrackingDesc("late_c", 0)
        d.__set_name__(FactoryAddsDesc, "c")
        FactoryAddsDesc.c = d
    return 100


@dataclass
class FactoryAddsDesc:
    a: int
    b: int = field(default_factory=fac_install_desc)
    c: int = 7


fad1 = FactoryAddsDesc(1)
fad2 = FactoryAddsDesc(2)
factory_arm["install_desc"] = True
fad3 = FactoryAddsDesc(3)
print("fac_adds_desc:", vars(fad1), vars(fad2), vars(fad3), fad3.c, desc_log)


# 3b. default_factory installs __setattr__ on the class mid-init
fac_setattr_log = []
fac_arm_sa = {"go": False}


def fac_install_setattr():
    if fac_arm_sa["go"]:
        fac_arm_sa["go"] = False

        def custom_sa(self, name, value):
            fac_setattr_log.append((name, value))
            object.__setattr__(self, name, value)

        FactoryAddsSetAttr.__setattr__ = custom_sa
    return 42


@dataclass
class FactoryAddsSetAttr:
    a: int
    b: int = field(default_factory=fac_install_setattr)
    c: int = 9


fsa1 = FactoryAddsSetAttr(1)
fsa2 = FactoryAddsSetAttr(2)
fac_arm_sa["go"] = True
fsa3 = FactoryAddsSetAttr(3)
fsa4 = FactoryAddsSetAttr(4, 5, 6)
print("fac_adds_setattr:", fac_setattr_log, vars(fsa2), vars(fsa3), vars(fsa4))


# 3c. default_factory replaces C.__init__ mid-init
init_replace_arm = {"go": False}
custom_init_calls = []


def fac_replace_init():
    if init_replace_arm["go"]:
        init_replace_arm["go"] = False

        def new_init(self, a, b=0, c=0):
            custom_init_calls.append((a, b, c))
            self.a = a * 10
            self.b = b
            self.c = c

        FactoryReplacesInit.__init__ = new_init
    return 55


@dataclass
class FactoryReplacesInit:
    a: int
    b: int = field(default_factory=fac_replace_init)
    c: int = 8


fri1 = FactoryReplacesInit(1)
fri2 = FactoryReplacesInit(2)
init_replace_arm["go"] = True
fri3 = FactoryReplacesInit(3)
fri4 = FactoryReplacesInit(4, 5, 6)
print("fac_replaces_init:", vars(fri2), vars(fri3), vars(fri4), custom_init_calls)


# 3d. default_factory mutates self mid-init (pre-setting later field & extra attr)
current_self = []


class CaptureSelfBase:
    def __new__(cls, *args, **kwargs):
        obj = super().__new__(cls)
        current_self.append(obj)
        return obj


def fac_mutate_self():
    obj = current_self[-1]
    obj.extra = "injected"
    obj.c = -1
    return 77


@dataclass
class FactoryMutatesSelf(CaptureSelfBase):
    a: int
    b: int = field(default_factory=fac_mutate_self)
    c: int = 3


fms1 = FactoryMutatesSelf(1)
fms2 = FactoryMutatesSelf(2)
print("fac_mutates_self_order:", list(vars(fms1).items()), list(vars(fms2).items()))


# 3e. default_factory as LAST field mutating __post_init__ mid-init
post_arm = {"go": False}
post_log = []


def fac_swap_post_init():
    if post_arm["go"]:
        post_arm["go"] = False

        def new_post(self):
            post_log.append(("new", self.a, self.b))

        FactorySwapsPostInit.__post_init__ = new_post
    return 88


@dataclass
class FactorySwapsPostInit:
    a: int
    b: int = field(default_factory=fac_swap_post_init)

    def __post_init__(self):
        post_log.append(("orig", self.a, self.b))


fsp1 = FactorySwapsPostInit(1)
fsp2 = FactorySwapsPostInit(2)
post_arm["go"] = True
fsp3 = FactorySwapsPostInit(3)
print("fac_swaps_post_init:", post_log)


# 3f. default_factory swaps self.__class__ mid-init to a subclass with __setattr__
swap_cls_log = []
swap_cls_arm = {"go": False}


def fac_swap_class():
    if swap_cls_arm["go"]:
        swap_cls_arm["go"] = False
        current_self[-1].__class__ = SwappedSubclass
    return 66


@dataclass
class FactorySwapsClass(CaptureSelfBase):
    a: int
    b: int = field(default_factory=fac_swap_class)
    c: int = 11


class SwappedSubclass(FactorySwapsClass):
    def __setattr__(self, name, value):
        swap_cls_log.append((name, value))
        object.__setattr__(self, name, value)


fsc1 = FactorySwapsClass(1)
fsc2 = FactorySwapsClass(2)
swap_cls_arm["go"] = True
fsc3 = FactorySwapsClass(3)
print("fac_swaps_class:", type(fsc2).__name__, type(fsc3).__name__, swap_cls_log, vars(fsc3))


# 4. vars(obj) exact key order: inheritance, overrides, InitVar, init=False, kw_only, __post_init__
@dataclass
class A:
    a: int = 1
    b: int = 2
    no_init_def: int = field(init=False, default=100)
    no_init_nodef: int = field(init=False)


@dataclass
class B(A):
    c: int = 3
    a: int = 10  # override field from A (keeps A's position in MRO field order)


@dataclass
class Mixin:
    m: int = 4


@dataclass
class Diamond(B, Mixin):
    init_only: InitVar[int] = 5
    _: KW_ONLY
    k1: int = 6
    k2: int = field(default_factory=lambda: 7)
    d: int = 8

    def __post_init__(self, init_only):
        self.no_init_nodef = init_only * 2
        self.after_post = self.a + self.k1


d_objs = [Diamond(a=11, b=12, c=13, m=14, init_only=15, k1=16, d=18) for _ in range(3)]
print("diamond_vars:", [list(vars(o).items()) for o in d_objs])
print("diamond_class_default:", d_objs[0].no_init_def, "no_init_def" in vars(d_objs[0]))


# Wide dataclass (> 16 fields crossing INDEX_THRESHOLD) + >40-byte field name (non-interned)
@dataclass
class WideAndLong:
    f00: int
    f01: int
    f02: int
    f03: int
    f04: int
    f05: int
    f06: int
    f07: int
    f08: int
    f09: int
    f10: int
    f11: int
    f12: int
    f13: int
    f14: int
    f15: int
    f16: int
    f17: int
    f18: int
    very_long_attribute_name_exceeding_forty_bytes_threshold_4021: int


wl_args = list(range(20))
wl1 = WideAndLong(*wl_args)
wl2 = WideAndLong(*[x + 100 for x in wl_args])
print("wide_keys_eq:", list(vars(wl1).keys()) == list(vars(wl2).keys()), len(vars(wl2)))
print("wide_long_val:", wl2.very_long_attribute_name_exceeding_forty_bytes_threshold_4021)
# Re-initialize existing instance (overwrite path + self-reference displaced value)
wl1.f00 = wl1
WideAndLong.__init__(wl1, *[x + 200 for x in wl_args])
print(
    "wide_reinit:",
    wl1.f00,
    wl1.f18,
    wl1.very_long_attribute_name_exceeding_forty_bytes_threshold_4021,
    list(vars(wl1).keys()) == list(vars(wl2).keys()),
)


# 5. slots=True and frozen=True (including FrozenInstanceError and object.__setattr__ in __post_init__)
@dataclass(slots=True)
class SlottedDC:
    x: int
    y: int = 2
    auto: int = field(init=False, default=99)


slotted = [SlottedDC(i) for i in range(4)]
print(
    "slotted:",
    [(s.x, s.y, s.auto, hasattr(s, "__dict__")) for s in slotted],
)
attempt("slotted_extra", setattr, slotted[0], "z", 1)


@dataclass(frozen=True)
class FrozenPost:
    x: int
    y: int
    total: int = field(init=False)

    def __post_init__(self):
        object.__setattr__(self, "total", self.x + self.y)


fp_objs = [FrozenPost(i, i + 1) for i in range(4)]
print("frozen_post:", [(o.x, o.y, o.total, list(vars(o).items())) for o in fp_objs])
attempt("frozen_set", setattr, fp_objs[0], "x", 99)
attempt("frozen_del", delattr, fp_objs[0], "x")


@dataclass(frozen=True, slots=True)
class FrozenSlottedPost:
    x: int
    y: int
    total: int = field(init=False)

    def __post_init__(self):
        object.__setattr__(self, "total", self.x * self.y)


fsp_objs = [FrozenSlottedPost(i + 2, i + 3) for i in range(4)]
print("frozen_slotted_post:", [(o.x, o.y, o.total) for o in fsp_objs])
attempt("frozen_slotted_set", setattr, fsp_objs[0], "x", 99)


# 6. gc.is_tracked equality (atomic vs container fields, dict-backed replacement) & weakrefs
was_gc_enabled = gc.isenabled()
gc.disable()
gc.collect()


@dataclass
class AtomicDC:
    x: int
    y: str


@dataclass
class ContainerDC:
    x: int
    items: list
    mapping: dict


@dataclass(slots=True, weakref_slot=True)
class WeakSlottedDC:
    x: int
    payload: object


a_dc = AtomicDC(1, "hello")
c_dc = ContainerDC(1, [1, 2], {"k": "v"})
s_dc = SlottedDC(1, 2)
f_dc = FrozenPost(2, 3)
print(
    "gc_tracked_instances:",
    gc.is_tracked(a_dc),
    gc.is_tracked(c_dc),
    gc.is_tracked(s_dc),
    gc.is_tracked(f_dc),
)


# Dict-backed instance via __new__ replacing __dict__: verify MAINTAIN_TRACKING parity
replaced_dicts = []


@dataclass
class DictBackedAtomic:
    x: int
    y: str

    def __new__(cls, *args, **kwargs):
        obj = super().__new__(cls)
        d = {}
        replaced_dicts.append(d)
        obj.__dict__ = d
        return obj


@dataclass
class DictBackedContainer:
    x: int
    items: list

    def __new__(cls, *args, **kwargs):
        obj = super().__new__(cls)
        d = {}
        replaced_dicts.append(d)
        obj.__dict__ = d
        return obj


dba1 = DictBackedAtomic(1, "a")
dba2 = DictBackedAtomic(2, "b")
dbc1 = DictBackedContainer(1, [1])
dbc2 = DictBackedContainer(2, [2])
print(
    "dict_backed_identity:",
    dba1.__dict__ is replaced_dicts[0],
    dba2.__dict__ is replaced_dicts[1],
    dbc1.__dict__ is replaced_dicts[2],
    dbc2.__dict__ is replaced_dicts[3],
)
print(
    "dict_backed_gc_tracked:",
    gc.is_tracked(dba1.__dict__),
    gc.is_tracked(dba2.__dict__),
    gc.is_tracked(dbc1.__dict__),
    gc.is_tracked(dbc2.__dict__),
)


# Weakrefs on plain, frozen, and weakref_slot slotted dataclasses + cycle collection
wr_a = weakref.ref(a_dc)
wr_f = weakref.ref(f_dc)
ws = WeakSlottedDC(7, None)
wr_ws = weakref.ref(ws)
print("weakrefs_alive:", wr_a() is a_dc, wr_f() is f_dc, wr_ws() is ws)

# Cycle collection on dataclass instances
cyc1 = ContainerDC(1, [], {})
cyc2 = ContainerDC(2, [cyc1], {"peer": cyc1})
cyc1.items.append(cyc2)
wr_c1 = weakref.ref(cyc1)
wr_c2 = weakref.ref(cyc2)
del cyc1, cyc2
gc.collect()
print("cycle_collected:", wr_c1() is None, wr_c2() is None)

# Direct drop weakref clearing
del a_dc, f_dc, ws
gc.collect()
print("weakrefs_dead:", wr_a() is None, wr_f() is None, wr_ws() is None)

if was_gc_enabled:
    gc.enable()
