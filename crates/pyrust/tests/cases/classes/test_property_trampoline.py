# Parity tests for trampolined `@property` getters (issue #3825).
#
# Every section drives the same `GetAttr` site repeatedly so its `PropertyGet`
# inline cache is warm and executes on the call trampoline, then exercises
# exceptions/tracebacks, recursion limits, generator getters, `sys.settrace` /
# `sys.setprofile`, mid-loop deletion/replacement, and trampoline fallback
# shapes.

import inspect
import sys
import traceback


# --- 1. Getter AttributeError & ValueError: traceback frames & line numbers --
class Boom:
    def __init__(self, mode="ok"):
        self.mode = mode

    @property
    def val(self):
        if self.mode == "attr":
            raise AttributeError("getter-attr-err")
        if self.mode == "val":
            raise ValueError("getter-val-err")
        return 42


def read_val(o):
    return o.val


def read_val_in_try(o):
    try:
        return o.val
    except ValueError as exc:
        return ("caught-val", str(exc))


READ_VAL_LINE = inspect.getsourcelines(read_val)[1] + 1
BOOM_START = inspect.getsourcelines(Boom.val.fget)[1]
BOOM_ATTR_RAISE_LINE = BOOM_START + 3
BOOM_VAL_RAISE_LINE = BOOM_START + 5

b = Boom("ok")
for _ in range(8):
    assert read_val(b) == 42
    assert read_val_in_try(b) == 42

b.mode = "attr"
for i in range(4):
    try:
        read_val(b)
    except AttributeError as exc:
        frames = traceback.extract_tb(exc.__traceback__)
        if i == 0:
            print(
                "attr_err_tb",
                [(f.name, f.lineno) for f in frames[-2:]],
                frames[-2].lineno == READ_VAL_LINE,
                frames[-1].lineno == BOOM_ATTR_RAISE_LINE,
                str(exc),
            )

b.mode = "val"
print("in_try_caught", read_val_in_try(b))
for i in range(4):
    try:
        read_val(b)
    except ValueError as exc:
        frames = traceback.extract_tb(exc.__traceback__)
        if i == 0:
            print(
                "val_err_tb",
                [(f.name, f.lineno) for f in frames[-2:]],
                frames[-2].lineno == READ_VAL_LINE,
                frames[-1].lineno == BOOM_VAL_RAISE_LINE,
                str(exc),
            )

b.mode = "ok"
print("boom_recovered", read_val(b))


# --- 2. Adding __getattr__ mid-loop invalidates PropertyGet cache ------------
class LateGetAttr:
    def __init__(self, fail=False):
        self.fail = fail

    @property
    def x(self):
        if self.fail:
            raise AttributeError("missing-x")
        return "prop-ok"


def read_late(o):
    return o.x


lg = LateGetAttr(False)
for _ in range(6):
    assert read_late(lg) == "prop-ok"
LateGetAttr.__getattr__ = lambda self, name: "fallback:" + name
lg.fail = True
print("late_getattr_fallback", read_late(lg))


# --- 3. Recursive property hitting RecursionError ----------------------------
class RecProp:
    def __init__(self, n):
        self.n = n

    @property
    def countdown(self):
        if self.n <= 0:
            return 0
        self.n -= 1
        return 1 + self.countdown


def read_countdown(o):
    return o.countdown


# Warm both the outer `o.countdown` and inner `self.countdown` PropertyGet sites.
for _ in range(6):
    assert read_countdown(RecProp(3)) == 3

old_limit = sys.getrecursionlimit()
sys.setrecursionlimit(45)
try:
    caught = False
    try:
        read_countdown(RecProp(1000))
    except RecursionError:
        caught = True
    print("recursive_prop_caught", caught)
finally:
    sys.setrecursionlimit(old_limit)

# Confirm the trampoline still works cleanly after unwinding RecursionError.
print("recursive_prop_after", read_countdown(RecProp(4)))


# --- 4. Generator-function getter (trampoline-ineligible fallback) -----------
class GenProp:
    def __init__(self, start):
        self.start = start

    @property
    def items(self):
        yield self.start
        yield self.start + 1
        yield self.start + 2


def read_items(o):
    return o.items


gp = GenProp(10)
gen_results = []
for i in range(6):
    gp.start = 10 + i
    gen_results.append(list(read_items(gp)))
print("gen_prop", gen_results)


# --- 5. sys.settrace installed mid-loop after PropertyGet cache is warm ------
class Traced:
    def __init__(self, v):
        self._v = v

    @property
    def doubled(self):
        out = self._v * 2
        return out


def read_doubled(o):
    return o.doubled


tr = Traced(5)
# Warm the cache with tracing off so PropertyGet trampoline is active.
for _ in range(8):
    assert read_doubled(tr) == 10

events = []


def tracer(frame, event, arg):
    name = frame.f_code.co_name
    if name in ("read_doubled", "doubled"):
        events.append((name, event, arg if event == "return" else None))
    return tracer


for i in range(6):
    if i == 3:
        sys.settrace(tracer)
    v = read_doubled(tr)
    assert v == 10
sys.settrace(None)
print("settrace_events", events)


# --- 6. sys.setprofile installed mid-loop after PropertyGet cache is warm ----
prof_events = []


def profiler(frame, event, arg):
    name = frame.f_code.co_name
    if name in ("read_doubled", "doubled") and event in ("call", "return"):
        prof_events.append((name, event))


for i in range(6):
    if i == 4:
        sys.setprofile(profiler)
    assert read_doubled(tr) == 10
sys.setprofile(None)
print("setprofile_events", prof_events)


# --- 7. Mid-loop del and replacement of the property -------------------------
class MutProp:
    @property
    def x(self):
        return "v1"


def loop_mut_del(obj):
    out = []
    for i in range(8):
        if i == 4:
            del MutProp.x
        try:
            out.append(obj.x)
        except AttributeError:
            out.append("MISSING")
    return out


mp = MutProp()
print("midloop_del", loop_mut_del(mp))


class MutReplace:
    @property
    def x(self):
        return "p1"


def loop_mut_replace(obj):
    out = []
    for i in range(9):
        if i == 3:
            MutReplace.x = property(lambda self: "p2")
        elif i == 6:
            MutReplace.x = "plain-data"
        out.append(obj.x)
    return out


print("midloop_replace", loop_mut_replace(MutReplace()))


# --- 8. Trampoline edge cases: defaults, *args, bad arity, self_bind, loops --
class ArityBox:
    def __init__(self, v):
        self._v = v

    with_default = property(lambda self, bonus=100: self._v + bonus)
    with_varargs = property(lambda *args: (len(args), args[0]._v))
    with_kwonly = property(lambda self, *, factor=3: self._v * factor)
    bad_zero = property(lambda: 1)
    bad_two = property(lambda self, extra: extra)


def run_arity(o):
    res = []
    for _ in range(5):
        res.append((o.with_default, o.with_varargs, o.with_kwonly))
    errs = []
    for _ in range(3):
        try:
            _ = o.bad_zero
        except TypeError:
            errs.append("zero-TypeError")
        try:
            _ = o.bad_two
        except TypeError:
            errs.append("two-TypeError")
    return res[-1], errs


print("arity_box", run_arity(ArityBox(7)))


# self_bind inside a nested property getter (must fall back safely).
def make_self_bound_class():
    def getter(self):
        if self.n == 0:
            return 0
        self.n -= 1
        return 1 + getter(self)

    class SelfBound:
        def __init__(self, n):
            self.n = n

        x = property(getter)

    return SelfBound


SB = make_self_bound_class()
sb_out = [SB(i).x for i in range(6)]
print("self_bound_getter", sb_out)


# dst == obj register reuse (linked-list walk) + for-loop inside getter.
class Node:
    def __init__(self, v, nxt=None):
        self._v = v
        self._nxt = nxt

    @property
    def nxt(self):
        return self._nxt

    @property
    def tri(self):
        total = 0
        for i in range(self._v):
            total += i
        return total


def walk_nodes(head):
    cur = head
    vals = []
    while cur is not None:
        vals.append((cur._v, cur.tri))
        cur = cur.nxt
    return vals


head = None
for k in range(8, 0, -1):
    head = Node(k, head)
print("walk_nodes", walk_nodes(head))


# Closure capture + super() inside a trampolined property getter.
def make_closure_prop_class(offset):
    class BaseP:
        def __init__(self, v):
            self._v = v

        @property
        def x(self):
            return self._v + offset

    class SubP(BaseP):
        @property
        def x(self):
            return super().x * 2

    return SubP


SubP = make_closure_prop_class(5)


def read_subp(o):
    total = 0
    for _ in range(6):
        total += o.x
    return total


print("closure_super_prop", read_subp(SubP(4)))
