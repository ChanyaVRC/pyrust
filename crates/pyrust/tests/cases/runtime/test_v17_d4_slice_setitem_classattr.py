# CPython 3.12.3 parity suite for PyRust v17 Wave 2 Unit D4 (#4204):
# 1. Zero-clone GetSlice fast path (list / tuple / ASCII str / bytes) + slow fallbacks
# 2. Single-hop SetItem for exact dicts and lists + slow fallbacks
# 3. Streamlined AttrCacheEntry::ClassObjAttr (K.k) + invalidation/descriptors/metaclasses

from collections import OrderedDict, defaultdict


def section(name):
    print("===", name, "===")


# =============================================================================
# 1. GetSlice: list / tuple / str (ASCII + Unicode + emoji) / bytes
# =============================================================================
section("getslice_core")

lst = [10, 20, 30, 40, 50, 60]
tup = (10, 20, 30, 40, 50, 60)
tup1 = (99,)
tup0 = ()
s_short = "abcde"
s_long = "abcdefghijklmno"
s_sub = s_long[2:12]  # >5B sliced substring
s_uni = "héllo 🌍🚀 world"
b_empty = b""
b_one = b"Z"
b_short = b"0123456789abcdef"  # 16B (<= 32B)
b_long = bytes(range(64))  # 64B (> 32B)


def exercise_seq(seq, label):
    print(label, "full", seq[:], seq[0:len(seq)], seq[::1], seq[-1000:1000])
    print(label, "pos", seq[1:4], seq[:3], seq[3:], seq[4:1], seq[100:200])
    print(label, "neg", seq[-4:-1], seq[-2:], seq[:-2], seq[-100:-200])
    print(label, "step+", seq[::2], seq[1:6:2], seq[0:6:3], seq[1:5:999999])
    print(label, "step-", seq[::-1], seq[::-2], seq[4:1:-1], seq[5:0:-2], seq[1:4:-1], seq[-10:-20:-1], seq[10:0:-1], seq[4:0:-999999])
    print(label, "bool", seq[False:True], seq[True:4:True], seq[True:False:-1], seq[::True])
    print(label, "big", seq[-10**30:10**30], seq[1:4:10**30], seq[4:1:-10**30])
    try:
        _ = seq[::0]
    except ValueError as e:
        print(label, "step0", type(e).__name__, e)
    try:
        _ = seq[::False]
    except ValueError as e:
        print(label, "stepFalse", type(e).__name__, e)


exercise_seq(lst, "list")
exercise_seq(tup, "tuple")
exercise_seq(s_short, "str_short")
exercise_seq(s_long, "str_long")
exercise_seq(s_uni, "str_uni")
exercise_seq(b_short, "bytes_short")
exercise_seq(b_long, "bytes_long")
exercise_seq([], "list_empty")
exercise_seq((), "tuple_empty")
exercise_seq("", "str_empty")
exercise_seq(b"", "bytes_empty")

# Full-slice identity invariants
section("getslice_identity")
print("tuple full:", tup[:] is tup, tup[0:len(tup)] is tup, tup[-100:100] is tup, tup[::1] is tup)
print("tuple partial/step:", tup[1:] is tup, tup[:3] is tup, tup[::-1] is tup, tup[::2] is tup)
print("tuple small:", tup0[:] is tup0, tup1[:] is tup1)
t2 = (1, 2)
t3 = (1, 2, 3)
print("tuple 2/3:", t2[:] is t2, t3[:] is t3, t3[::-1], t3[::2], t3[1:2])

b2 = b"2"
print("bytes full:", b_short[:] is b_short, b_short[0:len(b_short)] is b_short, b_short[-99:99] is b_short, b_short[::1] is b_short)
print("bytes long/small:", b_long[:] is b_long, b_empty[:] is b_empty, b_one[:] is b_one)
print("bytes partial/step:", b_short[1:] is b_short, b_short[::-1] is b_short, b_short[2:3] is b2, b_short[5:2] is b_empty)

empty_s = ""
print("str full ascii:", s_short[:] is s_short, s_long[:] is s_long, s_long[0:len(s_long)] is s_long, s_long[-99:99] is s_long, s_long[::1] is s_long)
print("str full sub/uni/empty:", s_sub[:] is s_sub, s_uni[:] is s_uni, empty_s[:] is empty_s)
print("str partial/step:", s_long[1:] is s_long, s_long[::-1] is s_long, s_uni[1:] is s_uni, s_uni[::-1])

empty_l = []
print("list full copy:", lst[:] is lst, lst[0:len(lst)] is lst, lst[::1] is lst, empty_l[:] is empty_l, lst[:] == lst)

# Custom __index__, clobbering, and error precedence
section("getslice_index_and_errors")


class Idx:
    def __init__(self, n, tag=None, log=None):
        self.n = n
        self.tag = tag
        self.log = log

    def __index__(self):
        if self.log is not None:
            self.log.append(self.tag)
        return self.n


print("index values:", lst[Idx(1):Idx(5):Idx(2)])
print("index str full:", s_long[Idx(0):Idx(len(s_long)):Idx(1)] is s_long)
print("index bytes full:", b_short[Idx(0):Idx(len(b_short)):Idx(1)] is b_short)

# Bad bound TypeError
for target in (lst, tup, s_long, b_short):
    try:
        _ = target["bad":2]
    except TypeError as e:
        print("bad_lo:", type(target).__name__, type(e).__name__)
    try:
        _ = target[1:"bad"]
    except TypeError as e:
        print("bad_hi:", type(target).__name__, type(e).__name__)
    try:
        _ = target[1:2:"bad"]
    except TypeError as e:
        print("bad_st:", type(target).__name__, type(e).__name__)

# dict[1:2] raises TypeError (unhashable slice) or delegates cleanly
try:
    _ = {1: "a"}[1:2]
except Exception as e:
    print("dict_slice:", type(e).__name__, e)

# Non-subscriptable target raises TypeError
num = 42
try:
    _ = num[1:2:0]
except TypeError as e:
    print("int_slice:", type(e).__name__, e)

# UnboundLocalError left-to-right order: obj -> start -> stop -> step
section("getslice_unbound_order")


def unbound_obj():
    a = 1
    b = 2
    c = 1
    if False:
        x = [1, 2, 3]
    return x[a:b:c]


def unbound_start():
    x = [1, 2, 3]
    b = 2
    c = 1
    if False:
        a = 0
    return x[a:b:c]


def unbound_stop():
    x = [1, 2, 3]
    a = 0
    c = 1
    if False:
        b = 2
    return x[a:b:c]


def unbound_step():
    x = [1, 2, 3]
    a = 0
    b = 2
    if False:
        c = 1
    return x[a:b:c]


def unbound_all():
    if False:
        x = [1, 2, 3]
        a = 0
        b = 2
        c = 1
    return x[a:b:c]


for fn in (unbound_obj, unbound_start, unbound_stop, unbound_step, unbound_all):
    try:
        fn()
    except UnboundLocalError as e:
        print(fn.__name__, type(e).__name__, e)

# Subclasses of list / tuple / str / bytes / int + range / bytearray / memoryview
section("getslice_subclasses")


class MyList(list):
    pass


class MyTuple(tuple):
    pass


class MyStr(str):
    pass


class MyBytes(bytes):
    pass


class MyInt(int):
    pass


class CustomSlice:
    def __getitem__(self, key):
        return ("custom", type(key).__name__, key.start, key.stop, key.step)


ml = MyList([1, 2, 3, 4])
mt = MyTuple((1, 2, 3, 4))
ms = MyStr("abcdef")
mb = MyBytes(b"abcdef")
print("MyList:", type(ml[:]).__name__, ml[:] == [1, 2, 3, 4], ml[:] is ml)
print("MyTuple:", type(mt[:]).__name__, mt[:] == (1, 2, 3, 4), mt[:] is mt)
print("MyStr:", type(ms[:]).__name__, ms[:] == "abcdef", ms[:] is ms)
print("MyBytes:", type(mb[:]).__name__, mb[:] == b"abcdef", mb[:] is mb)
print("MyInt bounds:", lst[MyInt(1):MyInt(5):MyInt(2)], s_long[MyInt(2):MyInt(7)])
print("CustomSlice:", CustomSlice()[1:5:2])
print("range slice:", list(range(20)[2:15:3]), list(range(10)[::-2]))
ba = bytearray(b"abcdef")
print("bytearray slice:", ba[1:5:2], ba[::-1])
mv = memoryview(b"abcdef")
print("memoryview slice:", bytes(mv[1:5:2]))

# =============================================================================
# 2. SetItem: exact dict (single-hop), list, subclasses, globals()
# =============================================================================
section("setitem_exact_dict")


def setitem_loop():
    d = {k: k for k in range(1000)}
    assert len(d) == 1000 and d[0] == 0 and d[999] == 999
    keys = ["alpha", "beta", "gamma", "delta", "a_longer_heap_string_key"]
    counts = {}
    for i in range(200):
        k = keys[i % len(keys)]
        counts[k] = counts.get(k, 0) + 1
    return counts


print("counts:", setitem_loop())

d = {}
d[0] = "zero"
d[False] = "false_replaces_zero"
d[1] = "one"
d[True] = "true_replaces_one"
d[None] = "none_val"
d[(1, "two", None)] = "tuple_val"
d[2**80] = "big"
d[b"key"] = "bytes_val"
d[1.5] = "float_val"
print("mixed dict:", d[0], d[1], d[None], d[(1, "two", None)], d[2**80], d[b"key"], d[1.5], len(d))
print("key types preserved:", type(list(d)[0]).__name__, type(list(d)[1]).__name__)


class CustomKey:
    def __init__(self, v):
        self.v = v

    def __hash__(self):
        return hash(self.v)

    def __eq__(self, other):
        if isinstance(other, CustomKey):
            return self.v == other.v
        return self.v == other

    def __repr__(self):
        return f"CK({self.v!r})"


ck = CustomKey(7)
d_dyn = {ck: "first"}
d_dyn[7] = "via_int"
print("dynamic key:", d_dyn, list(d_dyn)[0] is ck)

# Unhashable keys raise TypeError
for bad_k in ([1, 2], {"a": 1}, (1, [2])):
    try:
        d[bad_k] = 99
    except TypeError as e:
        print("unhashable:", type(e).__name__, e)

# dict subclasses override __setitem__
section("setitem_subclasses_and_list")


class SpyDict(dict):
    def __init__(self):
        super().__init__()
        self.log = []

    def __setitem__(self, k, v):
        self.log.append((k, v))
        super().__setitem__(k, v * 2 if isinstance(v, int) else v)


sd = SpyDict()
sd[1] = 5
sd["x"] = 10
sd[None] = "ok"
print("SpyDict:", dict(sd), sd.log)

dd = defaultdict(int)
dd["a"] = 3
dd["b"] += 4
print("defaultdict:", dict(dd))

od = OrderedDict()
od["x"] = 1
od["y"] = 2
od["x"] = 3
print("OrderedDict:", list(od.items()))

# list[i] = v (positive, negative, OOB, bool, BigInt, __index__, slice)
arr = [0, 1, 2, 3, 4]
arr[0] = 10
arr[-1] = 40
arr[True] = 11
arr[Idx(2)] = 22
arr[1:3] = [100, 200]
print("list setitem:", arr)

for bad_i in (10, -10, 2**80, -(2**80)):
    try:
        arr[bad_i] = 1
    except IndexError as e:
        print("list oob:", bad_i, type(e).__name__, e)

# Namespace alias dict (globals())
section("setitem_globals")
g_target = 10


def read_g_target():
    return g_target


print("g before:", read_g_target())
g = globals()
g["g_target"] = 42
print("g after:", read_g_target(), g_target)
g["g_new_d4"] = "created"
print("g new:", g_new_d4)
del g["g_new_d4"]

# Live-iterator mutation check
d_iter = {0: 0, 1: 1, 2: 2}
for k in d_iter:
    d_iter[k] = k + 10
print("iter inplace:", d_iter)
try:
    for k in d_iter:
        d_iter[k + 100] = 0
except RuntimeError as e:
    print("iter grow:", type(e).__name__, e)

# =============================================================================
# 3. AttrCacheEntry::ClassObjAttr (K.k)
# =============================================================================
section("class_obj_attr")


def read_k(cls):
    return cls.k


def read_k_loop(cls, n=20):
    res = None
    for _ in range(n):
        res = cls.k
    return res


class Base:
    k = 100

    @classmethod
    def cm(cls):
        return ("cm", cls.__name__)

    @staticmethod
    def sm(x):
        return ("sm", x + 1)

    def reg(self, x):
        return ("reg", x)


class Sub(Base):
    pass


print("warm Base:", read_k_loop(Base))
Base.k = 200
print("mutated Base:", read_k_loop(Base))
Base.k = "inline"
print("inline str:", read_k_loop(Base))
Base.k = "a_much_longer_heap_string_value"
print("heap str:", read_k_loop(Base))
sentinel = [1, 2, 3]
Base.k = sentinel
print("list identity:", read_k_loop(Base) is sentinel)

print("inherited Sub:", read_k_loop(Sub) is sentinel)
Base.k = "from_base_2"
print("base mutated -> Sub:", read_k_loop(Sub))
Sub.k = "own_sub"
print("sub shadowed:", read_k_loop(Sub), read_k_loop(Base))
del Sub.k
print("sub unshadowed:", read_k_loop(Sub))
del Base.k
for c in (Base, Sub):
    try:
        read_k(c)
    except AttributeError as e:
        print("deleted:", c.__name__, type(e).__name__, e)
Base.k = "restored"
print("restored:", read_k_loop(Base), read_k_loop(Sub))

# Descriptors on class
print("classmethod:", Base.cm(), Sub.cm())
print("staticmethod:", Base.sm(5), Sub.sm(5))
print("regular fn:", Base.reg(None, 7))

# Metaclass @property, __getattr__, and __getattribute__
section("class_obj_attr_metaclass")


class MetaProp(type):
    @property
    def k(cls):
        return f"meta-prop:{cls.__name__}"


class WithMetaProp(metaclass=MetaProp):
    k = "shadowed_by_data_desc"


print("meta property:", read_k_loop(WithMetaProp))


class MetaGetAttr(type):
    def __getattr__(cls, name):
        return f"meta-getattr:{cls.__name__}:{name}"


class WithMetaGetAttr(metaclass=MetaGetAttr):
    k = "own_k"


print("meta getattr own:", read_k_loop(WithMetaGetAttr))
del WithMetaGetAttr.k
print("meta getattr fallback:", read_k_loop(WithMetaGetAttr))


class MetaNonData(type):
    k = "meta-nondata"


class WithMetaNonData(metaclass=MetaNonData):
    k = "own_over_meta"


print("meta nondata own:", read_k_loop(WithMetaNonData))
del WithMetaNonData.k
print("meta nondata fallback:", read_k_loop(WithMetaNonData))


class UserDesc:
    def __get__(self, obj, owner):
        return f"desc:{obj}:{owner.__name__}"


class WithUserDesc:
    k = UserDesc()


print("user desc:", read_k_loop(WithUserDesc))


# Polymorphic / mixed receiver site (class + instance + different classes)
class A:
    k = "A"


class B:
    k = "B"


def read_poly(x):
    return x.k


a_inst = A()
a_inst.k = "a_inst"
print("poly:", [read_poly(x) for x in (A, A, A, B, B, a_inst, A, B, WithMetaProp)])
