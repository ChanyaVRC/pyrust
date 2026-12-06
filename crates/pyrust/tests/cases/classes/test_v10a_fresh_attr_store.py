# Regression & parity tests for #3924 (V11): fast first-time attribute stores
# on fresh instances (SetInstanceAttr pre-interned key, inline append-at-hint,
# initial capacity reservation, and reference-read exec_set_attr).
from dataclasses import dataclass


# --- 1. Construction with 1, 2, 4, 9, and 20 attributes ----------------------
class C1:
    def __init__(self, a):
        self.a = a


class C2:
    def __init__(self, a, b):
        self.a = a
        self.b = b


class C4:
    def __init__(self, a, b, c, d):
        self.a = a
        self.b = b
        self.c = c
        self.d = d


class C9:
    def __init__(self, a0, a1, a2, a3, a4, a5, a6, a7, a8):
        self.a0 = a0
        self.a1 = a1
        self.a2 = a2
        self.a3 = a3
        self.a4 = a4
        self.a5 = a5
        self.a6 = a6
        self.a7 = a7
        self.a8 = a8


class C20:
    def __init__(self, base):
        self.f0 = base + 0
        self.f1 = base + 1
        self.f2 = base + 2
        self.f3 = base + 3
        self.f4 = base + 4
        self.f5 = base + 5
        self.f6 = base + 6
        self.f7 = base + 7
        self.f8 = base + 8
        self.f9 = base + 9
        self.f10 = base + 10
        self.f11 = base + 11
        self.f12 = base + 12
        self.f13 = base + 13
        self.f14 = base + 14
        self.f15 = base + 15
        self.f16 = base + 16
        self.f17 = base + 17
        self.f18 = base + 18
        self.f19 = base + 19


for i in range(6):
    o1 = C1(i)
    o2 = C2(i, i + 1)
    o4 = C4(i, i + 1, i + 2, i + 3)
    o9 = C9(i, i + 1, i + 2, i + 3, i + 4, i + 5, i + 6, i + 7, i + 8)
    o20 = C20(i)
print("c1", list(vars(o1).items()))
print("c2", list(vars(o2).items()))
print("c4", list(vars(o4).items()))
print("c9", list(vars(o9).items()))
print("c20", list(vars(o20).keys()), o20.f0, o20.f16, o20.f19)


# --- 2. Alternating attribute order between instances (hint miss & len==hint) -
class Box:
    pass


def set_y(o, v):
    o.y = v


def set_xy(o, x, y, flip):
    if flip:
        o.y = y
        o.x = x
    else:
        o.x = x
        o.y = y


# Train set_y at index 1 (`x` then `y`), then pass an instance that ALREADY has
# `y` at index 0 (len == 1 == hint!) — must overwrite in place, no duplicates!
a = Box()
a.x = 1
set_y(a, 2)
a2 = Box()
a2.x = 10
set_y(a2, 20)

b = Box()
b.y = 100
set_y(b, 200)
print("len_eq_hint_dup_guard", list(vars(b).items()), b.y)

alt_results = []
for i in range(8):
    o = Box()
    set_xy(o, i, i * 10, i % 2 == 1)
    alt_results.append((list(vars(o).keys()), o.x, o.y))
print("alt_order", alt_results)


# --- 3. __dict__ replaced mid-loop -------------------------------------------
def write_xy(o, x, y):
    o.x = x
    o.y = y


items = [Box() for _ in range(5)]
replaced = {}
for idx, o in enumerate(items):
    if idx == 3:
        o.__dict__ = replaced
    write_xy(o, idx, idx * 2)
print("dict_replaced", replaced, items[3].__dict__ is replaced)
print("dict_replaced_neighbors", list(vars(items[2]).items()), list(vars(items[4]).items()))


# --- 4. del o.x then re-store (vars order must move x to the end) ------------
d = Box()
for i in range(4):
    write_xy(d, i, i + 10)
print("before_del", list(vars(d).items()))
del d.x
print("after_del", list(vars(d).items()))
write_xy(d, 99, 100)
print("after_restore", list(vars(d).items()))
d.__dict__.clear()
write_xy(d, 7, 8)
print("after_clear", list(vars(d).items()))


# --- 5. Property setter / data descriptor on class and subclass --------------
prop_log = []


class BaseProp:
    def __init__(self, v):
        self.x = v


class SubProp(BaseProp):
    @property
    def x(self):
        return self._x

    @x.setter
    def x(self, val):
        prop_log.append(val)
        self._x = val * 3


def assign_x(o, v):
    o.x = v


bp = BaseProp(1)
for i in range(4):
    assign_x(bp, i)
sp = SubProp(10)
for i in range(3):
    assign_x(sp, i + 2)
print("prop_base", list(vars(bp).items()), bp.x)
print("prop_sub", list(vars(sp).items()), sp.x, prop_log)


# Dynamic descriptor added mid-loop invalidates SetInstanceAttr cache
class DynDesc:
    def __init__(self):
        self.x = 1


dyn_log = []


class Desc:
    def __set__(self, inst, value):
        dyn_log.append(value)
        inst.__dict__["_dyn"] = value


def set_dyn_x(o, v):
    o.x = v


dd = DynDesc()
for i in range(4):
    set_dyn_x(dd, i)
DynDesc.x = Desc()
set_dyn_x(dd, 42)
print("dyn_desc", dd.__dict__, dyn_log)


# --- 6. __setattr__ override and mid-loop patch ------------------------------
setattr_log = []


class CustomSet:
    def __init__(self, v):
        self.x = v

    def __setattr__(self, k, v):
        setattr_log.append((k, v))
        object.__setattr__(self, k, v)


cs = CustomSet(5)
cs.y = 6
print("custom_setattr", list(vars(cs).items()), setattr_log)


class Patchable:
    pass


patch_log = []


def set_p(o, v):
    o.x = v


p0 = Patchable()
for i in range(4):
    set_p(p0, i)
Patchable.__setattr__ = lambda self, k, v: (patch_log.append((k, v)), object.__setattr__(self, k, v))
set_p(p0, 99)
print("patched_setattr", p0.x, patch_log)


# --- 7. __slots__ and slots + __dict__ subclass ------------------------------
class Slotted:
    __slots__ = ("x", "y")

    def __init__(self, x, y):
        self.x = x
        self.y = y


class SlottedSub(Slotted):
    def __init__(self, x, y, z):
        super().__init__(x, y)
        self.z = z


sl = [Slotted(i, i + 1) for i in range(5)]
ss = [SlottedSub(i, i + 1, i + 2) for i in range(5)]
print("slots", [(o.x, o.y) for o in sl])
print("slots_sub", [(o.x, o.y, o.z, list(vars(o).items())) for o in ss])


# --- 8. Exception subclass write gate (V2 interaction) -----------------------
class AppError(ValueError):
    def __init__(self, msg, code):
        super().__init__(msg)
        self.code = code
        self.extra = msg + "!"


errs = [AppError(f"e{i}", i) for i in range(5)]
print("exc_sub", [(e.args, e.code, e.extra, list(vars(e).items())) for e in errs])
errs[0].args = ("updated",)
print("exc_args_set", errs[0].args, list(vars(errs[0]).items()))


# --- 9. Dataclass __init__ (normal and frozen) -------------------------------
@dataclass
class PointDC:
    x: int
    y: int
    z: int = 0


@dataclass(frozen=True)
class FrozenDC:
    x: int
    y: int


pts = [PointDC(i, i * 2, i * 3) for i in range(5)]
fpts = [FrozenDC(i, i + 10) for i in range(5)]
print("dc", [(p.x, p.y, p.z, list(vars(p).keys())) for p in pts])
print("frozen_dc", [(p.x, p.y) for p in fpts])


# --- 10. Aliasing (obj == val), long (>40-char) attr names, __del__ ----------
class SelfRef:
    def __init__(self):
        self.me = self
        self.attribute_name_longer_than_forty_characters_for_non_interned_path = 1


refs = [SelfRef() for _ in range(4)]
for idx, r in enumerate(refs):
    r.attribute_name_longer_than_forty_characters_for_non_interned_path = idx + 10
print(
    "self_ref_and_long",
    all(r.me is r for r in refs),
    [r.attribute_name_longer_than_forty_characters_for_non_interned_path for r in refs],
)

# Break cycles before exit
for r in refs:
    r.me = None


del_log = []


class TrackedVal:
    def __init__(self, n):
        self.n = n

    def __del__(self):
        del_log.append(self.n)


holder = Box()
for i in range(4):
    holder.v = TrackedVal(i)
holder.v = None
print("displaced_del", del_log)


# --- 11. Unset register error path preserved ---------------------------------
def unset_val_error():
    o = Box()
    o.x = missing_local
    missing_local = 1


def unset_obj_error():
    missing_obj.x = 1
    missing_obj = Box()


for fn in (unset_val_error, unset_obj_error):
    try:
        fn()
    except UnboundLocalError as e:
        print("unbound_err", type(e).__name__, "before assignment" in str(e))
