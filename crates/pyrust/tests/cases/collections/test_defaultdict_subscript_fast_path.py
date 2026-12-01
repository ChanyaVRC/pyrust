# Parity fixture for fast GetItem & SetItem dispatch on collections.defaultdict
# (#3633). Covers canonical factories (list, int, set, dict, float, str, tuple,
# bool), custom callable factories, default_factory=None, dynamic mutation of
# default_factory, subclasses overriding __missing__/__getitem__/__setitem__,
# runtime class mutation, k in dd / dd.get(k) (must NOT invoke factory),
# unhashable keys, factory raising exceptions, re-entrant factories and keys,
# polymorphic sites, uninitialized defaultdict.__new__, and iteration guards.

from collections import defaultdict


# 1. Warm loops with canonical factories (both hits and misses).
def warm_list(dd, keys):
    for i, k in enumerate(keys):
        dd[k].append(i)
    return sorted((k, list(v)) for k, v in dd.items())


def warm_int(dd, keys):
    for k in keys:
        dd[k] += 1
    return sorted(dd.items())


def warm_set(dd, pairs):
    for k, v in pairs:
        dd[k].add(v)
    return sorted((k, sorted(v)) for k, v in dd.items())


def warm_dict(dd, triples):
    for k, inner, v in triples:
        dd[k][inner] = v
    return sorted((k, sorted(v.items())) for k, v in dd.items())


print("list_int", warm_list(defaultdict(list), [0, 1, 0, 2, 1, 0]))
print("list_str", warm_list(defaultdict(list), ["a", "b", "a", "c", "b"]))
print("list_tup", warm_list(defaultdict(list), [(1, "x"), (2, "y"), (1, "x")]))
print("int_keys", warm_int(defaultdict(int), ["x", "y", "x", "x", "z"]))
print("int_ints", warm_int(defaultdict(int), [10, 20, 10, 30, 10]))
print("set_keys", warm_set(defaultdict(set), [("a", 1), ("a", 2), ("a", 1), ("b", 3)]))
print("dict_keys", warm_dict(defaultdict(dict), [("g", "x", 1), ("g", "y", 2), ("h", "z", 3)]))


# 2. Other canonical immutable primitive factories (float, str, bool, tuple).
def read_many(dd, keys):
    return [dd[k] for k in keys]


print("float_f", read_many(defaultdict(float), ["a", "b", "a"]))
print("str_f", read_many(defaultdict(str), ["a", "b", "a"]))
print("bool_f", read_many(defaultdict(bool), ["a", "b", "a"]))
print("tuple_f", read_many(defaultdict(tuple), ["a", "b", "a"]))


# 3. Primitive subclasses as default_factory must NOT be misclassified as canonical.
class MyList(list):
    pass


class MyInt(int):
    pass


dd_mylist = defaultdict(MyList)
vals_ml = [dd_mylist[k] for k in ["a", "b", "a"]]
print("subclass_list_factory", [type(v).__name__ for v in vals_ml], vals_ml[0] is vals_ml[2], vals_ml[0] is vals_ml[1])

dd_myint = defaultdict(MyInt)
vals_mi = [dd_myint[k] for k in ["a", "b", "a"]]
print("subclass_int_factory", [type(v).__name__ for v in vals_mi], vals_mi)


# 4. Custom callable factory (function, lambda, callable instance) & re-entrancy.
calls = []


def custom_factory():
    calls.append(len(calls))
    if len(calls) == 1:
        dd_custom["side"] = -1
    return len(calls) * 10


dd_custom = defaultdict(custom_factory)
print("custom", [dd_custom[k] for k in ["a", "a", "b", "side", "c"]], calls, sorted(dd_custom.items()))


class CallableFactory:
    def __init__(self):
        self.n = 0

    def __call__(self):
        self.n += 1
        return f"v{self.n}"


dd_obj_f = defaultdict(CallableFactory())
print("callable_inst", [dd_obj_f[k] for k in [1, 2, 1, 3]])


# 5. default_factory = None and dynamic mutation / deletion of default_factory.
def get_or_err(dd, k):
    try:
        return ("ok", dd[k])
    except Exception as e:
        return ("err", type(e).__name__, str(e))


dd_dyn = defaultdict(list)
print("dyn_1", get_or_err(dd_dyn, "a"))
print("dyn_2", get_or_err(dd_dyn, "a"))
dd_dyn.default_factory = None
print("dyn_none_hit", get_or_err(dd_dyn, "a"))
print("dyn_none_miss", get_or_err(dd_dyn, "b"))
dd_dyn.default_factory = int
print("dyn_int_miss", get_or_err(dd_dyn, "b"))
print("dyn_int_hit", get_or_err(dd_dyn, "b"))
del dd_dyn.default_factory
print("dyn_del_miss", get_or_err(dd_dyn, "c"))
dd_dyn.default_factory = 42
print("dyn_noncallable", get_or_err(dd_dyn, "d"))


# 6. k in dd and dd.get(k) MUST NOT invoke default_factory!
probe_calls = []


def spy_factory():
    probe_calls.append("called")
    return "created"


dd_spy = defaultdict(spy_factory)
dd_spy["present"] = "yes"
# Warm up the GetItem site first
_ = dd_spy["present"]
_ = dd_spy["present"]
print("in_present", "present" in dd_spy, "absent" in dd_spy, probe_calls)
print("get_present", dd_spy.get("present"), dd_spy.get("absent"), dd_spy.get("absent", 99), probe_calls)
print("len_unchanged", len(dd_spy), sorted(dd_spy.items()))
print("trigger_miss", dd_spy["absent"], probe_calls, "absent" in dd_spy)


# 7. Unhashable keys raise TypeError WITHOUT invoking default_factory!
unhash_calls = []


def never_factory():
    unhash_calls.append(1)
    return 0


dd_uh = defaultdict(never_factory)
dd_uh["ok"] = 1
_ = dd_uh["ok"]
_ = dd_uh["ok"]
for bad_key in [[1, 2], {"a": 1}, {1}, (1, [2])]:
    try:
        _ = dd_uh[bad_key]
    except TypeError as e:
        print("unhashable", type(e).__name__, "unhashable" in str(e))
print("unhash_factory_calls", unhash_calls)


# 8. Factory raising an exception must propagate cleanly and NOT insert the key.
boom_count = 0


def boom_factory():
    global boom_count
    boom_count += 1
    if boom_count == 2:
        raise ValueError("factory boom")
    return boom_count


dd_boom = defaultdict(boom_factory)
print("boom_1", get_or_err(dd_boom, "k1"))
print("boom_2", get_or_err(dd_boom, "k2"))
print("boom_k2_absent", "k2" in dd_boom, sorted(dd_boom.items()))
print("boom_3", get_or_err(dd_boom, "k2"))
print("boom_after", sorted(dd_boom.items()))


# 9. Subclasses overriding __missing__, __getitem__, and __setitem__.
class SubMissing(defaultdict):
    def __missing__(self, k):
        res = f"custom:{k}"
        self[k] = res
        return res


class SubGetItem(defaultdict):
    def __getitem__(self, k):
        return f"override_get:{k}"


class SubSetItem(defaultdict):
    def __init__(self, *args):
        super().__init__(*args)
        self.writes = []

    def __setitem__(self, k, v):
        self.writes.append((k, v))
        super().__setitem__(k, v)


def sub_read(d, k):
    return d[k]


def sub_write(d, k, v):
    d[k] = v


sm = SubMissing(list)
print("sub_missing", [sub_read(sm, "a"), sub_read(sm, "a"), sub_read(sm, "b")])
sg = SubGetItem(list)
print("sub_getitem", [sub_read(sg, "x"), sub_read(sg, "y")])
ss = SubSetItem(int)
sub_write(ss, "p", 1)
sub_write(ss, "p", 2)
print("sub_setitem", ss["p"], ss.writes)


# 10. Plain subclass (no override) + runtime class mutation invalidation.
class PlainSub(defaultdict):
    pass


def read_plain(d, k):
    return d[k]


def write_plain(d, k, v):
    d[k] = v


ps = PlainSub(int)
print("plain_sub_before", [read_plain(ps, "a"), read_plain(ps, "a")])
write_plain(ps, "a", 10)
write_plain(ps, "b", 20)
print("plain_sub_writes", read_plain(ps, "a"), read_plain(ps, "b"))
# Unrelated attribute mutation refreshes cache cleanly
PlainSub.tag = "ok"
print("plain_sub_tag", read_plain(ps, "c"), PlainSub.tag)
# Mutating __missing__ must immediately take effect
PlainSub.__missing__ = lambda self, k: f"dyn:{k}"
print("plain_sub_mut_missing", read_plain(ps, "d"), "d" in ps)
# Mutating __setitem__ must immediately take effect
mut_writes = []


def patched_setitem(self, k, v):
    mut_writes.append((k, v))
    defaultdict.__setitem__(self, k, v)


PlainSub.__setitem__ = patched_setitem
write_plain(ps, "e", 99)
print("plain_sub_mut_setitem", ps["e"], mut_writes)


# 11. Polymorphic sites mixing defaultdict, plain dict, and subclass.
def poly_get(m, k):
    return m[k]


def poly_set(m, k, v):
    m[k] = v


dd_p = defaultdict(int)
plain_p = {"a": 100}
sub_p = SubMissing(int)
print(
    "poly_get",
    poly_get(dd_p, "a"),
    poly_get(dd_p, "a"),
    poly_get(plain_p, "a"),
    poly_get(dd_p, "b"),
    poly_get(sub_p, "c"),
    poly_get(dd_p, "d"),
)
poly_set(dd_p, "x", 1)
poly_set(dd_p, "x", 2)
poly_set(plain_p, "x", 3)
poly_set(ss, "x", 4)
print("poly_set", dd_p["x"], plain_p["x"], ss["x"])


# 12. Uninitialized defaultdict.__new__(defaultdict).
raw = defaultdict.__new__(defaultdict)
print("raw_none", get_or_err(raw, "a"))
raw.default_factory = list
raw["a"].append(1)
raw["a"].append(2)
print("raw_after", raw["a"], dict(raw))

raw2 = defaultdict.__new__(defaultdict)
raw2["x"] = 42
print("raw2_set", raw2["x"])


# 13. Slice key on defaultdict (CPython 3.12 hashable slice).
dd_sl = defaultdict(list)
dd_sl[slice(1, 2)].append("s")
dd_sl[slice(1, 2)].append("t")
print("slice_key", dd_sl[slice(1, 2)], len(dd_sl))


# 14. Dynamic key with __eq__ mutating default_factory mid-lookup.
class MutatingKey:
    def __init__(self, v, target=None):
        self.v = v
        self.target = target

    def __hash__(self):
        return 777

    def __eq__(self, other):
        if self.target is not None:
            self.target.default_factory = lambda: "from_eq_mutation"
        return isinstance(other, MutatingKey) and self.v == other.v


dd_mk = defaultdict(int)
dd_mk[MutatingKey(1, dd_mk)] = 10
_ = dd_mk[1]  # warm site
print("mutating_key_miss", dd_mk[MutatingKey(2)], dd_mk[MutatingKey(1)])


# 15. Mutation during iteration must still raise RuntimeError.
dd_iter = defaultdict(int, {"a": 1, "b": 2})
_ = dd_iter["a"]
_ = dd_iter["a"]
try:
    for k in dd_iter:
        _ = dd_iter["new_key_during_iter"]
    print("iter_guard", "NO_ERROR")
except RuntimeError as e:
    print("iter_guard", type(e).__name__, "changed size" in str(e))
