# Parity test for exact gc.get_referents / gc.get_referrers / gc.is_finalized (U14a, #3873).
import gc
import types
import weakref


class Box:
    def __init__(self, value):
        self.value = value


class SlottedBox:
    __slots__ = ("slot_val",)

    def __init__(self, value):
        self.slot_val = value


def has_ref(container, target):
    return any(r is target for r in gc.get_referents(container))


# 1. Built-in containers: list, tuple, dict values, set, frozenset
sentinel = object()
lst = [sentinel]
tup1 = (sentinel,)
tup4 = (1, 2, 3, sentinel)
dct = {"k": sentinel}
st = {sentinel}
fs = frozenset([sentinel])

print("list:", has_ref(lst, sentinel))
print("tuple1:", has_ref(tup1, sentinel))
print("tuple4:", has_ref(tup4, sentinel))
print("dict_val:", has_ref(dct, sentinel))
print("set:", has_ref(st, sentinel))
print("frozenset:", has_ref(fs, sentinel))

# 2. Instances (inline attrs & __slots__) and bound method
inst = Box(sentinel)
slotted = SlottedBox(sentinel)
print("inst_val:", has_ref(inst, sentinel))
print("inst_cls:", has_ref(inst, Box))
print("slotted_val:", has_ref(slotted, sentinel))


class MethodOwner:
    def m(self):
        return self


mo = MethodOwner()
bm = mo.m
print("bound_method_self:", has_ref(bm, mo))
print("bound_method_func:", has_ref(bm, MethodOwner.m))

# 3. Functions: __defaults__, __kwdefaults__, __dict__, and closure cell contents
def make_closure(captured):
    def fn(a=None, *, k=None):
        return (captured, a, k)

    return fn


fn = make_closure(sentinel)
defs = (sentinel,)
kwdefs = {"k": sentinel}
fn.__defaults__ = defs
fn.__kwdefaults__ = kwdefs
fn.extra = sentinel

print("fn_defaults:", has_ref(fn, fn.__defaults__))
print("fn_kwdefaults:", has_ref(fn, fn.__kwdefaults__))
print("fn_dict:", has_ref(fn, fn.__dict__))
print("cell_contents:", has_ref(fn.__closure__[0], sentinel))

# 4. Descriptors & mappingproxy
def getter(self):
    return sentinel


prop = property(getter)
print("property_fget:", has_ref(prop, getter))

cm = classmethod(getter)
sm = staticmethod(getter)
print("classmethod_func:", has_ref(cm, getter))
print("staticmethod_func:", has_ref(sm, getter))

mp_dict = types.MappingProxyType(dct)
print("mappingproxy_dict:", has_ref(mp_dict, dct))

# 5. weakref.ref callback edge
def wr_cb(_r):
    pass


wr = weakref.ref(inst, wr_cb)
print("weakref_cb:", has_ref(wr, wr_cb))

# 6. Traceback & frame referents
def raise_and_capture():
    try:
        1 / 0
    except ZeroDivisionError as exc:
        return exc.__traceback__


tb = raise_and_capture()
print("tb_frame:", has_ref(tb, tb.tb_frame))
print("frame_code:", has_ref(tb.tb_frame, tb.tb_frame.f_code))

# 7. Suspended generator holds its local referent
def make_gen(item):
    held = item
    yield 1
    return held


gen = make_gen(sentinel)
next(gen)
print("gen_local:", has_ref(gen, sentinel))
gen.close()

# 8. gc.get_referrers finds container holding target
holder = [sentinel]
print("referrers_has_list:", any(r is holder for r in gc.get_referrers(sentinel)))

# 9. gc.is_finalized: False on live object, True after __del__ resurrection
resurrected = []


class Resurrecting:
    def __del__(self):
        resurrected.append(self)


def trigger_resurrection():
    obj = Resurrecting()
    before = gc.is_finalized(obj)
    del obj
    return before


before_finalized = trigger_resurrection()
gc.collect()
print("is_finalized_live_plain:", gc.is_finalized(inst))
print("is_finalized_before_del:", before_finalized)
print("is_finalized_resurrected:", len(resurrected) == 1 and gc.is_finalized(resurrected[0]))
resurrected.clear()
