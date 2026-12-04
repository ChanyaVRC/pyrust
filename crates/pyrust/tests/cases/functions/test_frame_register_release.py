# Parity fixture for #3819 — bulk register-window init (`extend_unset`) and
# tag-filtered teardown (`truncate_values`) on the call trampoline.
#
# Verifies that `__del__` firing order and `weakref` callback counts match
# CPython 3.12.3 across normal return, nested calls, methods, constructors,
# keyword/variadic calls, exception unwind, and recursion-limit unwind when
# frames mix inline primitives (int, float, bool, None, short str) with heap
# values (long str, list, tuple, dict, user instances).

import sys
import weakref

events = []


class Watch:
    def __init__(self, name):
        self.name = name

    def __del__(self):
        events.append(("del", self.name))


# --- 1. Normal return with interleaved primitives, heap values, and unused locals ---
def normal_return(take_branch):
    p_int = 42
    p_none = None
    p_bool = True
    p_float = 1.5
    p_sstr = "hi"
    w1 = Watch("n1")
    h_str = "a_longer_heap_allocated_string"
    w2 = Watch("n2")
    h_list = [1, 2, 3]
    h_tuple = (10, 20, 30, 40)
    h_dict = {"k": "heap_value_string"}
    w3 = Watch("n3")
    if take_branch:
        u0 = u1 = u2 = u3 = u4 = u5 = u6 = u7 = 0
        u8 = u9 = u10 = u11 = u12 = u13 = u14 = u15 = 0
        return u0 + u15
    return (
        p_int
        + (1 if p_none is None else 0)
        + int(p_bool)
        + int(p_float)
        + len(p_sstr)
        + len(h_str)
        + len(h_list)
        + len(h_tuple)
        + len(h_dict)
        + len(w1.name)
        + len(w2.name)
        + len(w3.name)
    )


events.clear()
print("normal_return:", normal_return(False))
print("normal_events:", events)


# --- 2. Nested trampolined calls release callee before caller ---
def leaf(tag):
    a = Watch(f"leaf_{tag}_a")
    b = Watch(f"leaf_{tag}_b")
    return a.name + ":" + b.name


def middle(tag):
    m = Watch(f"mid_{tag}")
    res = leaf(tag)
    return m.name + "->" + res


events.clear()
print("nested:", middle("1"))
print("nested_events:", events)


# --- 3. Methods, constructors, keyword calls, and variadic calls ---
class Box:
    def __init__(self, label):
        self.label = label
        w = Watch("init_" + label)
        self.seen = w.name

    def work(self, x):
        w = Watch("work_" + self.label)
        return f"{w.name}:{x}"


def kw_callee(a, b=10, c=20):
    w = Watch(f"kw_{a}_{b}_{c}")
    return w.name


def var_callee(a, *args, **kwargs):
    w = Watch(f"var_{a}_{len(args)}_{len(kwargs)}")
    return w.name


events.clear()
for i in range(2):
    box = Box(str(i))
    print("box:", box.work(i))
    print("kw:", kw_callee(i, c=i + 2, b=i + 1))
    print("var_pos:", var_callee(i, 1, 2))
    print("var_kw:", var_callee(i, 1, flag=True))
    box = None
print("mixed_events:", events)


# --- 4. Exception unwind through single and nested trampolined frames ---
def unwind_single():
    w1 = Watch("s1")
    p = 123
    w2 = Watch("s2")
    s = "inline"
    w3 = Watch("s3")
    raise ValueError(f"{w1.name}:{w2.name}:{w3.name}:{p}:{len(s)}")


events.clear()
try:
    unwind_single()
except ValueError as err:
    print("unwind_single_caught:", err)
print("unwind_single_events:", events)


def unwind_inner(n):
    w = Watch(f"u_in_{n}")
    xs = [1, 2, "heap_temp_string"]
    if n == 0:
        raise ValueError(f"{w.name}:{len(xs)}")
    return unwind_inner(n - 1)


events.clear()
try:
    unwind_inner(3)
except ValueError as err:
    print("unwind_caught:", err)
print("unwind_events_count:", len(events), sorted(events))


# --- 5. Half-built instance released when `__init__` raises ---
class FailingCtor:
    def __init__(self, tag):
        self.tag = tag
        local_w = Watch(f"fail_local_{tag}")
        self.local_seen = local_w.name
        raise RuntimeError(tag)

    def __del__(self):
        events.append(("del_ctor", self.tag))


events.clear()
for i in range(2):
    try:
        FailingCtor(f"c{i}")
    except RuntimeError as err:
        print("ctor_raised:", err)
print("ctor_fail_events:", sorted(events))


# --- 6. Weakref callback exact count on return, unwind, and recursion limit ---
class Trackable:
    pass


wr_fired = []
wr_holders = []


def make_tracked(tag):
    obj = Trackable()
    wr_holders.append(weakref.ref(obj, lambda _r, t=tag: wr_fired.append(t)))
    return obj


def wr_normal():
    a = make_tracked("wr_a")
    b = make_tracked("wr_b")
    return a is not b


wr_fired.clear()
print("wr_normal:", wr_normal())
print("wr_normal_fired:", wr_fired)

wr_fired.clear()
created = 0
old_limit = sys.getrecursionlimit()
sys.setrecursionlimit(40)
try:
    def wr_recurse(depth):
        global created
        obj = make_tracked(depth)
        created += 1
        pad = [obj, "recursion_heap_payload"]
        return 1 + wr_recurse(depth + 1) + len(pad)

    try:
        wr_recurse(0)
    except RecursionError:
        print("wr_recursion_caught:", True)
finally:
    sys.setrecursionlimit(old_limit)

print("wr_recursion_exact:", created > 5, len(wr_fired) == created, len(set(wr_fired)) == created)
