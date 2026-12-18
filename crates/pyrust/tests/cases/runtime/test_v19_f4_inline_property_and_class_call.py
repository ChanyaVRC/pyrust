"""CPython 3.12.3 parity tests for v19 F4 (#4228):
- Zero-frame inline `@property` getter fast path (`SelfAttr` / `SlotAttr` / `PolyAttr` / `ReturnNone`)
- `Base.f(o, i)` `ClassObjAttr` direct weak-function cache polish
"""

import sys
import traceback


# ---------------------------------------------------------------------------
# 1. Basic SelfAttr (dict), SlotAttr (__slots__), PolyAttr, ReturnNone, and
#    non-inlined (computed / closure / docstring) properties
# ---------------------------------------------------------------------------
class Boxed:
    def __init__(self, v):
        self._x = v

    @property
    def x(self):
        return self._x

    @property
    def doc_x(self):
        """Return _x."""
        return self._x

    @property
    def none_ret(self):
        return None

    @property
    def pass_ret(self):
        pass

    @property
    def computed(self):
        return self._x + 1


class Slotted:
    __slots__ = ("_x", "_y")

    def __init__(self, v):
        self._x = v

    @property
    def x(self):
        return self._x

    @property
    def y(self):
        return self._y


class SubA(Boxed):
    pass


class SubB(Boxed):
    pass


def make_closure_prop_class(offset):
    class ClosureProp:
        def __init__(self, v):
            self._x = v

        @property
        def x(self):
            return self._x + offset

    return ClosureProp


def read_x(o):
    return o.x


def read_doc_x(o):
    return o.doc_x


def read_none(o):
    return o.none_ret


def read_pass(o):
    return o.pass_ret


def read_computed(o):
    return o.computed


def read_slotted_x(o):
    return o.x


def read_slotted_y(o):
    return o.y


b = Boxed(42)
s = Slotted(99)
for _ in range(5):
    assert read_x(b) == 42
    assert read_doc_x(b) == 42
    assert read_none(b) is None
    assert read_pass(b) is None
    assert read_computed(b) == 43
    assert read_slotted_x(s) == 99

# Polymorphic subclasses sharing an inherited `@property` (`PolyAttr` inside fget)
sa = SubA(7)
sb = SubB(8)


def read_sub_a(o):
    return o.x


def read_sub_b(o):
    return o.x


for _ in range(5):
    assert read_sub_a(sa) == 7
    assert read_sub_b(sb) == 8

# Closure-capturing property getter must NOT be misclassified
CP = make_closure_prop_class(100)
cp = CP(5)


def read_cp(o):
    return o.x


for _ in range(5):
    assert read_cp(cp) == 105


# ---------------------------------------------------------------------------
# 2. Missing self._x (dict & __slots__) -> AttributeError traceback MUST
#    include the property getter frame `x` / `y`
# ---------------------------------------------------------------------------
def tb_func_names(exc):
    return [frame.name for frame in traceback.extract_tb(exc.__traceback__)]


b2 = Boxed(10)
for _ in range(3):
    assert read_x(b2) == 10
del b2._x
try:
    read_x(b2)
    assert False, "expected AttributeError after del b2._x"
except AttributeError as e:
    names = tb_func_names(e)
    assert names[-2:] == ["read_x", "x"], f"unexpected traceback frames: {names}"

# Unset slot on __slots__ class (after warming on a set slot)
s2 = Slotted(11)
s2._y = 22
for _ in range(3):
    assert read_slotted_y(s2) == 22
del s2._y
try:
    read_slotted_y(s2)
    assert False, "expected AttributeError after del s2._y"
except AttributeError as e:
    names = tb_func_names(e)
    assert names[-2:] == ["read_slotted_y", "y"], f"unexpected slot traceback frames: {names}"


# ---------------------------------------------------------------------------
# 3. Nested @property / descriptor / __getattr__ shadowing _x
# ---------------------------------------------------------------------------
class NestedProp:
    def __init__(self, v):
        self.__dict__["_x"] = v

    @property
    def _x(self):
        return self.__dict__["_x"] * 10

    @property
    def x(self):
        return self._x


def read_nested(o):
    return o.x


np = NestedProp(3)
for _ in range(5):
    assert read_nested(np) == 30


# Dynamically install a descriptor for `_x` AFTER warming `o.x`
class DynamicShadow:
    def __init__(self, v):
        self._x = v

    @property
    def x(self):
        return self._x


def read_dyn(o):
    return o.x


ds = DynamicShadow(5)
for _ in range(5):
    assert read_dyn(ds) == 5

DynamicShadow._x = property(lambda self: self.__dict__["_x"] + 500)
for _ in range(5):
    assert read_dyn(ds) == 505


# Class with `__getattr__` fallback when `_x` is absent
class WithGetAttr:
    @property
    def x(self):
        return self._x

    def __getattr__(self, name):
        return f"fallback:{name}"


def read_ga(o):
    return o.x


ga = WithGetAttr()
for _ in range(5):
    assert read_ga(ga) == "fallback:_x"
ga._x = "direct"
for _ in range(5):
    assert read_ga(ga) == "direct"
del ga._x
for _ in range(5):
    assert read_ga(ga) == "fallback:_x"


# ---------------------------------------------------------------------------
# 4. `Prop.x.fget.__code__ = new_code` (`code_rebound`) invalidates inline
#    SelfAttr AND ReturnNone cleanly
# ---------------------------------------------------------------------------
class RebindTarget:
    def __init__(self, v):
        self._x = v
        self._y = v + 1000

    @property
    def x(self):
        return self._x

    @property
    def n(self):
        return None


def alt_y(self):
    return self._y


def alt_const(self):
    return 777


def read_rebind_x(o):
    return o.x


def read_rebind_n(o):
    return o.n


rt = RebindTarget(4)
for _ in range(5):
    assert read_rebind_x(rt) == 4
    assert read_rebind_n(rt) is None

RebindTarget.x.fget.__code__ = alt_y.__code__
RebindTarget.n.fget.__code__ = alt_const.__code__
for _ in range(5):
    assert read_rebind_x(rt) == 1004
    assert read_rebind_n(rt) == 777


# ---------------------------------------------------------------------------
# 5. `Prop.x = property(other_fn)` AND `Prop.x.__init__(other_fn)`
# ---------------------------------------------------------------------------
class MutProp:
    def __init__(self, v):
        self._x = v
        self._y = v * 2

    @property
    def x(self):
        return self._x


def read_mut(o):
    return o.x


mp = MutProp(6)
for _ in range(5):
    assert read_mut(mp) == 6

# In-place mutation via property.__init__
MutProp.x.__init__(lambda self: self._y + 1)
for _ in range(5):
    assert read_mut(mp) == 13

# Replace via class attribute assignment
MutProp.x = property(lambda self: self._y + 2)
for _ in range(5):
    assert read_mut(mp) == 14

# Replace with ReturnNone property
def ret_none(self):
    return None


MutProp.x = property(ret_none)
for _ in range(5):
    assert read_mut(mp) is None

# Reinit to unreadable property (fget=None)
MutProp.x.__init__(None)
try:
    read_mut(mp)
    assert False, "expected AttributeError for unreadable property"
except AttributeError:
    pass


# `__class__` reassignment invalidation
class ClassA:
    def __init__(self, v):
        self._x = v

    @property
    def x(self):
        return self._x


class ClassB:
    @property
    def x(self):
        return self._x + 50


def read_reclass(o):
    return o.x


rc_obj = ClassA(3)
for _ in range(5):
    assert read_reclass(rc_obj) == 3
rc_obj.__class__ = ClassB
for _ in range(5):
    assert read_reclass(rc_obj) == 53


# ---------------------------------------------------------------------------
# 6. `sys.setrecursionlimit` boundary -> `RecursionError`
# ---------------------------------------------------------------------------
class RecBox:
    def __init__(self, v):
        self._x = v

    @property
    def x(self):
        return self._x

    @property
    def n(self):
        return None


rb = RecBox(1)


def warm_rec(o):
    return o.x, o.n


for _ in range(5):
    assert warm_rec(rb) == (1, None)


def recurse_prop(o, mode):
    if mode == "x":
        _ = o.x
    else:
        _ = o.n
    return recurse_prop(o, mode)


old_limit = sys.getrecursionlimit()
try:
    sys.setrecursionlimit(120)
    for mode in ("x", "n"):
        hit_rec = False
        try:
            recurse_prop(rb, mode)
        except RecursionError:
            hit_rec = True
        assert hit_rec, f"expected RecursionError for mode={mode}"
finally:
    sys.setrecursionlimit(old_limit)


# ---------------------------------------------------------------------------
# 7. `sys.settrace` / `sys.setprofile` / `sys.monitoring` observe call/return
#    of inlineable `@property` getters (SelfAttr, SlotAttr, ReturnNone)
# ---------------------------------------------------------------------------
def exercise_traced_props(b_obj, s_obj):
    return b_obj.x, s_obj.x, b_obj.none_ret


# Warm caches thoroughly BEFORE arming hooks
for _ in range(5):
    assert exercise_traced_props(b, s) == (42, 99, None)

# 7a. sys.settrace
trace_events = []


def tracer(frame, event, arg):
    if event in ("call", "return"):
        trace_events.append((event, frame.f_code.co_name))
    return tracer


sys.settrace(tracer)
try:
    res = exercise_traced_props(b, s)
finally:
    sys.settrace(None)
assert res == (42, 99, None)
assert ("call", "x") in trace_events and ("return", "x") in trace_events
assert ("call", "none_ret") in trace_events and ("return", "none_ret") in trace_events
assert trace_events.count(("call", "x")) == 2
assert trace_events.count(("return", "x")) == 2

# 7b. sys.setprofile
profile_events = []


def profiler(frame, event, arg):
    if event in ("call", "return"):
        profile_events.append((event, frame.f_code.co_name))


sys.setprofile(profiler)
try:
    res = exercise_traced_props(b, s)
finally:
    sys.setprofile(None)
assert res == (42, 99, None)
assert profile_events.count(("call", "x")) == 2
assert profile_events.count(("return", "x")) == 2
assert profile_events.count(("call", "none_ret")) == 1
assert profile_events.count(("return", "none_ret")) == 1

# 7c. sys.monitoring
mon = sys.monitoring
TOOL_ID = mon.DEBUGGER_ID
mon_events = []
mon.use_tool_id(TOOL_ID, "test_v19_f4")
try:
    mon.register_callback(
        TOOL_ID, mon.events.PY_START, lambda code, off: mon_events.append(("start", code.co_name))
    )
    mon.register_callback(
        TOOL_ID,
        mon.events.PY_RETURN,
        lambda code, off, val: mon_events.append(("return", code.co_name)),
    )
    mon.set_events(TOOL_ID, mon.events.PY_START | mon.events.PY_RETURN)
    res = exercise_traced_props(b, s)
finally:
    mon.set_events(TOOL_ID, 0)
    mon.register_callback(TOOL_ID, mon.events.PY_START, None)
    mon.register_callback(TOOL_ID, mon.events.PY_RETURN, None)
    mon.free_tool_id(TOOL_ID)
assert res == (42, 99, None)
assert mon_events.count(("start", "x")) == 2
assert mon_events.count(("return", "x")) == 2
assert mon_events.count(("start", "none_ret")) == 1
assert mon_events.count(("return", "none_ret")) == 1


# ---------------------------------------------------------------------------
# 8. `Base.f(o, i)` `ClassObjAttr` polish + MRO / metaclass / code_rebound
# ---------------------------------------------------------------------------
class BaseCall:
    def __init__(self, v):
        self.v = v

    def f(self, i):
        return self.v + i


class ChildCall(BaseCall):
    def f(self, i):
        return BaseCall.f(self, i) * 2


def explicit_call(o, i):
    return BaseCall.f(o, i)


def inherited_explicit_call(o, i):
    return ChildCall.f(o, i)


co = ChildCall(10)
for i in range(5):
    assert explicit_call(co, i) == 10 + i
    assert inherited_explicit_call(co, i) == (10 + i) * 2

# Mutate BaseCall.f -> must invalidate ClassObjAttr cache
orig_base_f = BaseCall.f
BaseCall.f = lambda self, i: self.v + i + 100
for i in range(5):
    assert explicit_call(co, i) == 110 + i
    assert inherited_explicit_call(co, i) == (110 + i) * 2

# Restore and test MRO mutation on subclass
BaseCall.f = orig_base_f


class GrandChild(ChildCall):
    pass


def gc_call(o, i):
    return GrandChild.f(o, i)


gco = GrandChild(3)
for i in range(5):
    assert gc_call(gco, i) == (3 + i) * 2

GrandChild.f = lambda self, i: self.v * 10 + i
for i in range(5):
    assert gc_call(gco, i) == 30 + i

del GrandChild.f
for i in range(5):
    assert gc_call(gco, i) == (3 + i) * 2


# `Base.f.__code__ = new_code` (`code_rebound`) invalidates tramp_func fast path
class CodeRebindBase:
    def __init__(self, v):
        self.v = v

    def f(self, i):
        return self.v + i


def alt_f(self, i):
    return self.v * 100 + i


def call_crb(o, i):
    return CodeRebindBase.f(o, i)


crb = CodeRebindBase(2)
for i in range(5):
    assert call_crb(crb, i) == 2 + i

CodeRebindBase.f.__code__ = alt_f.__code__
for i in range(5):
    assert call_crb(crb, i) == 200 + i


# Custom metaclass with data descriptor must NOT be bypassed by ClassObjAttr
class MetaDesc:
    def __get__(self, obj, objtype=None):
        return lambda o, i: o.v + i + 999

    def __set__(self, obj, value):
        pass


class CustomMeta(type):
    f = MetaDesc()


class MetaClassed(metaclass=CustomMeta):
    def __init__(self, v):
        self.v = v

    def f(self, i):
        return self.v + i


def call_meta(o, i):
    return MetaClassed.f(o, i)


mo = MetaClassed(1)
for i in range(5):
    assert call_meta(mo, i) == 1000 + i

print("v19_f4_ok")
