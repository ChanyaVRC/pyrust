# Parity test for CPython 3.12 MAINTAIN_TRACKING lazy dict tracking (V9, #3922):
# gc.is_tracked on atomic vs container dicts, comprehensions, mutation-triggered
# tracking, gc.get_objects/get_referrers visibility, cycle collection on once-atomic
# dicts, and gc.get_count() accounting.
import gc
import weakref


class Node:
    def __init__(self, tag):
        self.tag = tag


class HashableNode:
    def __init__(self, tag):
        self.tag = tag

    def __hash__(self):
        return hash(self.tag)


def contains_id(objects, target):
    return any(o is target for o in objects)


was_enabled = gc.isenabled()
gc.disable()
gc.collect()

# 1. Atomic-only dicts start untracked; container-bearing dicts start tracked.
atomic_cases = [
    ("empty", {}),
    ("str_int", {"a": 1}),
    ("str_bigint", {"a": 10**40}),
    ("str_float", {"a": 1.5}),
    ("str_bool", {"a": True}),
    ("str_none", {"a": None}),
    ("str_str", {"a": "b"}),
    ("str_bytes", {"a": b"abc"}),
    ("str_complex", {"a": 1 + 2j}),
    ("str_range", {"a": range(5)}),
    ("str_ellipsis", {"a": ...}),
    ("str_notimpl", {"a": NotImplemented}),
    ("str_empty_tuple", {"a": ()}),
    ("bytes_key", {b"k": 1}),
    ("complex_key", {1j: 1}),
    ("range_key", {range(3): 1}),
    ("empty_tuple_key", {(): 1}),
    ("dictcomp_int", {k: k for k in range(5)}),
    ("fromkeys_atomic", dict.fromkeys(["a", "b"], 1)),
    ("fromkeys_empty", dict.fromkeys([], [])),
    ("ctor_atomic", dict(a=1, b="x")),
    ("or_atomic", {"a": 1} | {"b": 2}),
]
for label, d in atomic_cases:
    print("atomic", label, gc.is_tracked(d))

tracked_cases = [
    ("str_list", {"a": []}),
    ("str_empty_dict", {"a": {}}),
    ("str_atomic_dict", {"a": {"b": 1}}),
    ("str_set", {"a": set()}),
    ("str_fresh_tuple", {"a": tuple([1, 2])}),
    ("str_list_tuple", {"a": ([],)}),
    ("str_frozenset", {"a": frozenset({1, 2})}),
    ("str_inst", {"a": Node("v")}),
    ("str_cls", {"a": Node}),
    ("str_builtin_fn", {"a": len}),
    ("tuple_key", {tuple([1, 2]): 3}),
    ("frozenset_key", {frozenset({1}): 3}),
    ("inst_key", {HashableNode("k"): 1}),
    ("dictcomp_list", {k: [k] for k in range(3)}),
    ("fromkeys_list", dict.fromkeys(["a"], [])),
    ("ctor_list", dict(a=[])),
    ("or_list", {"a": 1} | {"b": []}),
]
for label, d in tracked_cases:
    print("tracked", label, gc.is_tracked(d))

# 2. Mutation transitions an atomic dict to tracked synchronously.
d_new = {"a": 1}
print("mut_new_before:", gc.is_tracked(d_new))
d_new["b"] = 2
print("mut_new_atomic:", gc.is_tracked(d_new))
d_new["c"] = []
print("mut_new_list:", gc.is_tracked(d_new))

d_overwrite = {"a": 1}
d_overwrite["a"] = 2
print("mut_overwrite_atomic:", gc.is_tracked(d_overwrite))
d_overwrite["a"] = []
print("mut_overwrite_list:", gc.is_tracked(d_overwrite))

d_key = {"a": 1}
d_key[tuple([1, 2])] = 3
print("mut_tuple_key:", gc.is_tracked(d_key))

d_sd = {"a": 1}
d_sd.setdefault("b", 2)
print("setdefault_atomic:", gc.is_tracked(d_sd))
d_sd.setdefault("c", [])
print("setdefault_list:", gc.is_tracked(d_sd))

d_upd = {"a": 1}
d_upd.update({"b": 2})
print("update_atomic:", gc.is_tracked(d_upd))
d_upd.update({"c": []})
print("update_list:", gc.is_tracked(d_upd))

d_ior = {"a": 1}
d_ior |= {"b": 2}
print("ior_atomic:", gc.is_tracked(d_ior))
d_ior |= {"c": []}
print("ior_list:", gc.is_tracked(d_ior))

# 3. copy() and clear() tracking parity.
d_copy_atom = {"a": 1}
print("copy_atomic:", gc.is_tracked(d_copy_atom.copy()))
d_copy_tr = {"a": []}
del d_copy_tr["a"]
d_copy_tr["b"] = 1
print("copy_after_del:", gc.is_tracked(d_copy_tr), gc.is_tracked(d_copy_tr.copy()))
d_copy_tr.clear()
print("copy_after_clear:", gc.is_tracked(d_copy_tr), gc.is_tracked(d_copy_tr.copy()))

# 4. gc.get_objects() and gc.get_referrers() exclude untracked dicts and include
#    them immediately once mutated to hold a container.
sentinel = "v10b_unique_sentinel_string_3922"
d_vis = {"k": sentinel}
print("vis_before:", gc.is_tracked(d_vis), contains_id(gc.get_objects(), d_vis), contains_id(gc.get_referrers(sentinel), d_vis))
d_vis["box"] = []
print("vis_after:", gc.is_tracked(d_vis), contains_id(gc.get_objects(), d_vis), contains_id(gc.get_referrers(sentinel), d_vis))

# 5. Cycle soundness: once-atomic dicts mutated into cycles MUST be collected.
def make_self_cycle():
    d = {"a": 1}
    assert not gc.is_tracked(d)
    n = Node("self")
    ref = weakref.ref(n)
    d["node"] = n
    d["self"] = d
    assert gc.is_tracked(d)
    return ref


def make_mutual_dict_cycle():
    a = {"x": 1}
    b = {"y": 2}
    assert not gc.is_tracked(a)
    assert not gc.is_tracked(b)
    n = Node("mutual")
    ref = weakref.ref(n)
    a["b"] = b
    assert gc.is_tracked(a)
    assert not gc.is_tracked(b)
    b["a"] = a
    b["n"] = n
    assert gc.is_tracked(b)
    return ref


def make_key_cycle():
    d = {}
    assert not gc.is_tracked(d)
    k = HashableNode("key_cycle")
    ref = weakref.ref(k)
    d[k] = 42
    assert gc.is_tracked(d)
    k.back = d
    return ref


def make_overwrite_cycle():
    d = {"slot": 0}
    assert not gc.is_tracked(d)
    n = Node("overwrite")
    ref = weakref.ref(n)
    d["slot"] = n
    n.back = d
    assert gc.is_tracked(d)
    return ref


gc.collect()
refs = [
    make_self_cycle(),
    make_mutual_dict_cycle(),
    make_key_cycle(),
    make_overwrite_cycle(),
]
print("cycles_alive_before_collect:", [r() is not None for r in refs])
gc.collect()
print("cycles_alive_after_collect:", [r() is not None for r in refs])

# 6. gc.get_count()[0] reflects atomic dict allocations cleanly without double-counting on lazy track.
gc.collect()
shared_box = []
before = gc.get_count()[0]
kept_atomic = [{"k": i} for i in range(100)]
after_alloc = gc.get_count()[0]
for d in kept_atomic:
    d["v"] = shared_box
after_track = gc.get_count()[0]
print("count0_grew_for_atomic:", after_alloc - before >= 100)
print("count0_no_double_count_on_lazy_track:", after_track - after_alloc < 20)
del kept_atomic

if was_enabled:
    gc.enable()
print("enabled_restored:", gc.isenabled() == was_enabled)
