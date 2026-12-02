import builtins
import sys
from collections import deque
from types import MappingProxyType


def show(label, fn):
    try:
        print(label, "OK", repr(fn()))
    except BaseException as exc:
        print(label, "ERR", type(exc).__name__, str(exc))


# 1. Exact builtin containers (list, tuple of all sizes, inline/heap/unicode/surrogate str,
#    bytes, dict, set, range, bytearray, frozenset, dict views, deque).
xs_list = [1, 2, 3, 4]
xs_tup0 = ()
xs_tup1 = (1,)
xs_tup2 = (1, 2)
xs_tup3 = (1, 2, 3)
xs_tup5 = (1, 2, 3, 4, 5)
xs_str_inline = "abc"
xs_str_heap = "abcdefghij"
xs_str_uni = "こんにちは世界"
xs_str_sur = "a\ud800b"
xs_bytes = b"hello!"
xs_dict = {"a": 1, "b": 2, "c": 3}
xs_set = {10, 20, 30}
xs_range = range(2, 20, 3)
xs_range_empty = range(10, 2, 1)
xs_ba = bytearray(b"1234567")
xs_fs = frozenset({1, 2, 3, 4, 5})
xs_dq = deque([1, 2, 3, 4, 5, 6])
xs_mp_dict = MappingProxyType({"x": 1, "y": 2})

for name, obj in [
    ("list", xs_list),
    ("tup0", xs_tup0),
    ("tup1", xs_tup1),
    ("tup2", xs_tup2),
    ("tup3", xs_tup3),
    ("tup5", xs_tup5),
    ("str_inline", xs_str_inline),
    ("str_heap", xs_str_heap),
    ("str_uni", xs_str_uni),
    ("str_sur", xs_str_sur),
    ("bytes", xs_bytes),
    ("dict", xs_dict),
    ("set", xs_set),
    ("range", xs_range),
    ("range_empty", xs_range_empty),
    ("bytearray", xs_ba),
    ("frozenset", xs_fs),
    ("dict_keys", xs_dict.keys()),
    ("dict_values", xs_dict.values()),
    ("dict_items", xs_dict.items()),
    ("deque", xs_dq),
    ("mp_dict", xs_mp_dict),
]:
    total = 0
    for _ in range(3):
        total += len(obj)
    print("exact", name, total)


# 2. Range overflow & BigRange fallback.
show("range_overflow", lambda: len(range(-(1 << 62), 1 << 62)))
show("bigrange_fit", lambda: len(range(1 << 80, (1 << 80) + 5)))
show("bigrange_overflow", lambda: len(range(0, 1 << 80)))


# 3. Subclasses of builtin containers (overriding and inheriting __len__).
class MyList(list):
    def __len__(self):
        return 77


class MyListPlain(list):
    pass


class MyDict(dict):
    def __len__(self):
        return 88


class MyStr(str):
    def __len__(self):
        return 99


class MyDequeOverride(deque):
    def __len__(self):
        return 55


class MyDequePlain(deque):
    pass


show("sub_list_override", lambda: len(MyList([1, 2])))
show("sub_list_plain", lambda: len(MyListPlain([1, 2, 3])))
show("sub_dict_override", lambda: len(MyDict(a=1)))
show("sub_str_override", lambda: len(MyStr("hi")))
show("sub_deque_override", lambda: len(MyDequeOverride([1, 2])))
show("sub_deque_plain", lambda: len(MyDequePlain([1, 2, 3, 4])))


# 4. Custom __len__ (valid, negative, overflow, non-int) and MappingProxyType(user_obj).
class CustomLen:
    def __init__(self, val):
        self.val = val

    def __len__(self):
        return self.val


class CustomMapping:
    def __init__(self, val):
        self.val = val

    def __getitem__(self, key):
        raise KeyError(key)

    def __len__(self):
        return self.val


show("custom_ok", lambda: len(CustomLen(12)))
show("custom_neg", lambda: len(CustomLen(-1)))
show("custom_overflow", lambda: len(CustomLen(1 << 80)))
show("custom_typeerr", lambda: len(CustomLen("bad")))
show("no_len_int", lambda: len(42))
show("mp_user_obj", lambda: len(MappingProxyType(CustomMapping(19))))

# Released memoryview must still raise ValueError.
mv = memoryview(bytearray(b"abcd"))
show("mv_live", lambda: len(mv))
mv.release()
show("mv_released", lambda: len(mv))


# 5. Shadowed len (local, global, builtins.len) and aliased builtin len.
def shadowed_local():
    def len(x):
        return 1234

    return len([1, 2, 3])


show("shadow_local", shadowed_local)


def call_global_len(x):
    return len(x)


show("global_len_before", lambda: call_global_len([1, 2, 3]))
orig_builtin_len = builtins.len
try:
    builtins.len = lambda x: 4321
    show("builtins_patched", lambda: call_global_len([1, 2, 3]))
finally:
    builtins.len = orig_builtin_len
show("global_len_restored", lambda: call_global_len([1, 2, 3]))

aliased_len = len
show("aliased_len", lambda: aliased_len([1, 2, 3, 4, 5]))


# 6. Polymorphic call site mixing exact builtin containers, deque, subclasses, and errors.
def poly_len(items):
    out = []
    for item in items:
        out.append(len(item))
    return out


show(
    "poly",
    lambda: poly_len(
        [
            [1, 2],
            (1, 2, 3),
            "abcd",
            b"xy",
            {"k": 1},
            {1, 2, 3, 4},
            range(5),
            deque([1, 2, 3]),
            MyList([1]),
            CustomLen(9),
        ]
    ),
)


# 7. sys.setprofile must observe c_call / c_return for len() on exact builtin containers.
def profiled_len(xs):
    return len(xs) + len({"a": 1}) + len("hi") + len(deque([1, 2]))


# Warm the site before attaching profiler.
assert profiled_len([1, 2, 3]) == 8

prof_events = []


def profiler(frame, event, arg):
    if event in ("c_call", "c_return", "c_exception") and arg is len:
        prof_events.append(event)


sys.setprofile(profiler)
try:
    res = profiled_len([1, 2, 3])
finally:
    sys.setprofile(None)
print("profiled_res", res)
print("profiled_events", prof_events)


# 8. UnboundLocalError when passing an unassigned local to len() or id().
def unbound_len():
    if False:
        x = 1
    return len(x)


def unbound_id():
    if False:
        x = 1
    return id(x)


show("unbound_len", unbound_len)
show("unbound_id", unbound_id)
