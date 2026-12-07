# Parity fixture for V8 builtin CALL_METHOD fast-path cache probing and
# slot-indexed collections.deque push/pop operations (#3921).
# Covers polymorphic builtin method sites (list/dict/str/set/bytes/deque/user/class),
# deque subclass overrides, instance attribute shadowing (including __dict__ replacement
# and non-shadowing sibling attributes), maxlen eviction order & read-only enforcement,
# and deque.__init__ re-call refreshing slots and maxlen on warm sites.

import copy
from collections import deque


# 1. Warm monomorphic builtin container method sites (dict/set/str/list)
def warm_containers():
    d = {"a": 1, "b": 2}
    s = set()
    xs = []
    joined = []
    hits = []
    misses = []
    lens = []
    for i in range(6):
        hits.append(d.get("a"))
        misses.append(d.get("missing", i))
        s.add(i & 3)
        xs.append(i)
        lens.append(xs.__len__())
        joined.append("-".join(["x", str(i)]))
    return hits, misses, sorted(s), xs, lens, joined


print("warm_containers", warm_containers())


# 2. Polymorphic CALL_METHOD sites switching receiver types across builtins,
#    instances, and class objects (tests resolve_method_cached /
#    resolve_class_function_cached / probe_builtin_method_cache transitions).
class CustomAppend:
    def __init__(self):
        self.log = []

    def append(self, x):
        self.log.append(x)
        return ("custom", x)


class CustomGet:
    def get(self, k, default=None):
        return ("custom_get", k, default)


class ClassMethodTarget:
    def f(x, y):
        return (x, y)


def poly_append_site(obj, x):
    return obj.append(x)


def poly_get_site(obj, k, default=None):
    return obj.get(k, default)


def poly_upper_site(obj):
    return obj.upper()


def poly_add_site(obj, x):
    return obj.add(x)


def poly_call_f(obj, a, b):
    return obj.f(a, b)


# Warm on exact list, then switch to deque, CustomAppend, and back to list
lst = []
dq = deque()
ca = CustomAppend()
for i in range(4):
    poly_append_site(lst, i)
for i in range(4):
    poly_append_site(dq, i)
for i in range(3):
    poly_append_site(ca, i)
poly_append_site(lst, 99)
poly_append_site(dq, 99)
print("poly_append", lst, list(dq), ca.log)

# Warm on exact dict, then switch to CustomGet and dict subclass
class SubDict(dict):
    def get(self, k, default=None):
        return ("subdict", super().get(k, default))


d0 = {"k": 10}
sd = SubDict({"k": 20})
cg = CustomGet()
get_out = []
for _ in range(3):
    get_out.append(poly_get_site(d0, "k", -1))
for target in (sd, cg, d0):
    get_out.append(poly_get_site(target, "k", -1))
    get_out.append(poly_get_site(target, "z", -1))
print("poly_get", get_out)

# Warm on str, switch to bytes and str subclass
class SubStr(str):
    def upper(self):
        return "sub:" + str.upper(self)


upper_out = [poly_upper_site("ab") for _ in range(3)]
upper_out.append(poly_upper_site(b"cd"))
upper_out.append(poly_upper_site(SubStr("ef")))
upper_out.append(poly_upper_site("gh"))
print("poly_upper", upper_out)

# Warm on set, switch to custom class with .add
class Bag:
    def __init__(self):
        self.items = []

    def add(self, x):
        self.items.append(x)
        return len(self.items)


s0 = set()
bag = Bag()
for i in range(3):
    poly_add_site(s0, i)
bag_res = [poly_add_site(bag, i) for i in range(3)]
poly_add_site(s0, 10)
print("poly_add", sorted(s0), bag.items, bag_res)

# Warm on ClassObjAttr (`Class.f(a, b)`), then switch to instance and builtin
class InstF:
    def f(self, a, b):
        return ("inst", a + b)


class_out = [poly_call_f(ClassMethodTarget, i, i + 1) for i in range(3)]
class_out.append(poly_call_f(InstF(), 10, 20))
class_out.append(poly_call_f(ClassMethodTarget, 7, 8))
print("poly_class_fn", class_out)


# 3. Unbound local receiver after warming a builtin method site
def unbound_after_warm(flag):
    items = []
    for i in range(3):
        items.append(i)
    if flag:
        del items
    try:
        items.append(4)
        return "no-error"
    except NameError:
        return "NameError"


print("unbound_after_warm", unbound_after_warm(False), unbound_after_warm(True))


# 4. Deque subclass overrides & sibling attributes vs attribute shadowing
class SubDeque(deque):
    pass


class OverrideAppendDeque(deque):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.events = []

    def append(self, x):
        self.events.append(("append", x))
        super().append(x + 100)

    def popleft(self):
        v = super().popleft()
        self.events.append(("popleft", v))
        return v


def push_and_pop(q, x):
    q.append(x)
    return q.popleft()


# Subclass with unrelated instance attributes (non-empty __dict__, no shadow)
sub_with_attr = SubDeque()
sub_with_attr.tag = "keep"
sub_with_attr.extra = 42
sub_out = [push_and_pop(sub_with_attr, i) for i in range(5)]
print("sub_with_attr", sub_out, sub_with_attr.tag, sub_with_attr.extra, list(sub_with_attr))

# Instance-level attribute shadowing on a warmed SubDeque site
def warm_sub_append(q, x):
    return q.append(x)


sd1 = SubDeque()
sd2 = SubDeque()
for i in range(4):
    warm_sub_append(sd1, i)

shadow_calls = []
sd2.append = lambda x: shadow_calls.append(x) or "shadowed"
print("shadow_attr", warm_sub_append(sd2, 7), shadow_calls, list(sd2))
# Non-shadowed sibling attribute on sd1 still takes native append
sd1.note = "ok"
print("sibling_attr_still_native", warm_sub_append(sd1, 8), list(sd1), sd1.note)

# Replacement __dict__ shadowing and clearing
sd3 = SubDeque()
for i in range(3):
    warm_sub_append(sd3, i)
dict_shadow_calls = []
sd3.__dict__ = {"append": lambda x: dict_shadow_calls.append(x) or "dict_shadow"}
print("dict_replace_shadow", warm_sub_append(sd3, 55), dict_shadow_calls, list(sd3))
sd3.__dict__ = {}
warm_sub_append(sd3, 66)
print("dict_replace_empty", list(sd3))

# Class override dispatch
ov = OverrideAppendDeque()
ov_vals = []
for i in range(4):
    ov.append(i)
    ov_vals.append(ov.popleft())
print("override_dispatch", ov_vals, ov.events, list(ov))


# 5. maxlen eviction order (right/left, 0/1/3/bool) & read-only enforcement
def run_evictions(limit):
    qr = deque(maxlen=limit)
    ql = deque(maxlen=limit)
    for i in range(6):
        qr.append(i)
        ql.appendleft(i)
    return qr.maxlen, list(qr), list(ql)


for lim in (None, 0, 1, 3, False, True):
    print("evict", repr(lim), run_evictions(lim))

ro = deque([1, 2], maxlen=2)
try:
    ro.maxlen = 5
    print("maxlen_readonly", "no-error")
except AttributeError:
    print("maxlen_readonly", "AttributeError")


# 6. Re-calling deque.__init__ refreshes slots and maxlen on warm sites
def warm_push_right(q, seq):
    for x in seq:
        q.append(x)
    return q.maxlen, list(q)


def warm_push_left(q, seq):
    for x in seq:
        q.appendleft(x)
    return q.maxlen, list(q)


reinit_q = deque([1, 2, 3])
print("reinit_0", warm_push_right(reinit_q, [4, 5]))
# Unbounded -> bounded maxlen=3
reinit_q.__init__([10, 20], maxlen=3)
print("reinit_1", warm_push_right(reinit_q, [30, 40, 50]))
# Bounded -> maxlen=0
reinit_q.__init__([1, 2], maxlen=0)
print("reinit_2", warm_push_right(reinit_q, [9, 8]), warm_push_left(reinit_q, [7, 6]))
# maxlen=0 -> bounded maxlen=2 (left eviction)
reinit_q.__init__([], maxlen=2)
print("reinit_3", warm_push_left(reinit_q, [1, 2, 3, 4]))
# Bounded -> unbounded
reinit_q.__init__([100], maxlen=None)
print("reinit_4", warm_push_right(reinit_q, [200, 300, 400]))

# Copy / deepcopy keep independent storage and maxlen
orig = deque([1, 2], maxlen=2)
shallow = copy.copy(orig)
deep = copy.deepcopy(orig)
warm_push_right(shallow, [3])
warm_push_left(deep, [0])
print("copies", list(orig), orig.maxlen, list(shallow), shallow.maxlen, list(deep), deep.maxlen)
