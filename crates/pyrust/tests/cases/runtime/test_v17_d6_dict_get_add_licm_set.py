# CPython 3.12.3 parity suite for PyRust v17 Wave 3 Unit D6 (#4210):
#   1. Insn::DictGetAddStore (`d[k] = d.get(k, default) + delta`)
#   2. LoadNone & bool LoadConst LICM hoisting (including settrace line order)
#   3. CallGlobalUnary UNARY_BUILTIN_SET (`set(xs)`)

import sys

# ── 1. DictGetAddStore (`d[k] = d.get(k, default) + delta`) ──────────────────

def count_str_inline(n):
    keys = ["alpha", "beta", "gamma", "delta"]
    d = {}
    for i in range(n):
        k = keys[i & 3]
        d[k] = d.get(k, 0) + 1
    return d

assert count_str_inline(100) == {"alpha": 25, "beta": 25, "gamma": 25, "delta": 25}

def count_str_heap(n):
    keys = [
        "heap_string_key_alpha_0001",
        "heap_string_key_beta_0002",
        "heap_string_key_gamma_0003",
    ]
    d = {}
    for i in range(n):
        k = keys[i % 3]
        d[k] = d.get(k, 10) + 3
    return d

assert count_str_heap(9) == {
    "heap_string_key_alpha_0001": 19,
    "heap_string_key_beta_0002": 19,
    "heap_string_key_gamma_0003": 19,
}

def count_mixed_keys():
    d = {}
    for k in [0, 1, -5, 100000, "x", (1, "a"), True, False, (1, "a"), "x", 1]:
        d[k] = d.get(k, 0) + 1
    return d

dm = count_mixed_keys()
assert dm[0] == 2 and dm[1] == 3 and dm[-5] == 1 and dm[100000] == 1
assert dm["x"] == 2 and dm[(1, "a")] == 2
assert len(dm) == 6

# Key identity preservation for True == 1 and False == 0
def key_identity_true_first():
    d = {True: 1}
    for k in [1, 1]:
        d[k] = d.get(k, 0) + 1
    return d

dt = key_identity_true_first()
assert list(dt.keys())[0] is True and dt[1] == 3

def key_identity_int_first():
    d = {1: 1}
    for k in [True, True]:
        d[k] = d.get(k, 0) + 1
    return d

di = key_identity_int_first()
assert type(list(di.keys())[0]) is int and di[1] == 3

# Bool existing value and bool default value -> exact int result
def bool_existing_and_default():
    d = {"x": True}
    for k in ["x", "y", "y"]:
        d[k] = d.get(k, True) + 1
    return d

db = bool_existing_and_default()
assert db == {"x": 2, "y": 3}
assert type(db["x"]) is int and type(db["y"]) is int

# Inline i48 boundary and i64::MAX -> BigInt overflow promotion
def overflow_boundaries():
    d = {
        "i48": (1 << 47) - 1,
        "i64": (1 << 63) - 1,
        "neg": -(1 << 63),
    }
    for k in ["i48", "i48", "i64", "i64"]:
        d[k] = d.get(k, 0) + 1
    d["neg"] = d.get("neg", 0) + (-1)
    return d

dov = overflow_boundaries()
assert dov["i48"] == (1 << 47) + 1
assert dov["i64"] == (1 << 63) + 1
assert dov["neg"] == -(1 << 63) - 1

# Non-int values (float, custom __add__, TypeError) and non-int delta
class CustomAdder:
    def __init__(self, v):
        self.v = v

    def __add__(self, other):
        return CustomAdder(self.v + other * 10)

def non_int_values():
    d = {"f": 1.5, "c": CustomAdder(2)}
    for k in ["f", "c"]:
        d[k] = d.get(k, 0) + 1
    return d["f"], d["c"].v

assert non_int_values() == (2.5, 12)

def type_error_on_str_val():
    d = {"bad": "hello"}
    for k in ["bad"]:
        d[k] = d.get(k, 0) + 1

try:
    type_error_on_str_val()
    assert False, "expected TypeError"
except TypeError:
    pass

# Unhashable key raises TypeError
def unhashable_key():
    d = {}
    for k in [[1, 2]]:
        d[k] = d.get(k, 0) + 1

try:
    unhashable_key()
    assert False, "expected TypeError"
except TypeError:
    pass

# Dict subclass overriding get and __setitem__
sub_log = []

class SubDict(dict):
    def get(self, key, default=None):
        sub_log.append(("get", key, default))
        return super().get(key, default) + 100

    def __setitem__(self, key, value):
        sub_log.append(("set", key, value))
        super().__setitem__(key, value)

def run_subdict(sd):
    for k in ["a", "a"]:
        sd[k] = sd.get(k, 0) + 1

sd = SubDict()
run_subdict(sd)
assert sd == {"a": 202}
assert sub_log == [
    ("get", "a", 0),
    ("set", "a", 101),
    ("get", "a", 0),
    ("set", "a", 202),
]

# Non-dict custom mapping with .get() and __setitem__
class CustomMap:
    def __init__(self):
        self.data = {}

    def get(self, k, default=None):
        return self.data.get(k, default)

    def __setitem__(self, k, v):
        self.data[k] = v * 2

def run_custom_map(cm):
    for k in ["p", "p"]:
        cm[k] = cm.get(k, 0) + 1

cm = CustomMap()
run_custom_map(cm)
assert cm.data == {"p": 6}  # (0+1)*2 = 2, (2+1)*2 = 6

# Dict subclass whose .get() mutates module global key variable
mut_k = "orig"

class MutKeyDict(dict):
    def get(self, key, default=None):
        global mut_k
        mut_k = "mutated"
        return super().get(key, default)

mkd = MutKeyDict()
mkd[mut_k] = mkd.get(mut_k, 0) + 1
assert mkd == {"mutated": 1}

# globals() namespace sync
dyn_cnt = 5

def bump_globals():
    g = globals()
    for k in ["dyn_cnt", "dyn_cnt", "dyn_new"]:
        g[k] = g.get(k, 0) + 1

bump_globals()
assert dyn_cnt == 7
assert globals()["dyn_new"] == 1

# Dict with dynamic custom-hash/eq key
class DynKey:
    def __init__(self, k):
        self.k = k

    def __hash__(self):
        return hash(self.k)

    def __eq__(self, other):
        if isinstance(other, DynKey):
            return self.k == other.k
        return self.k == other

def dynamic_key_dict():
    d = {DynKey("alpha"): 10}
    for k in ["alpha", "beta"]:
        d[k] = d.get(k, 0) + 1
    return d["alpha"], d["beta"]

assert dynamic_key_dict() == (11, 1)

# Live iteration over dict: update existing succeeds, inserting new raises RuntimeError
def live_iter_update():
    d = {"a": 1, "b": 2}
    for k in d:
        d[k] = d.get(k, 0) + 10
    return d

assert live_iter_update() == {"a": 11, "b": 12}

def live_iter_insert_raises():
    d = {"a": 1}
    for _ in d:
        k = "new_key"
        d[k] = d.get(k, 0) + 1

try:
    live_iter_insert_raises()
    assert False, "expected RuntimeError"
except RuntimeError:
    pass

# sys.settrace and sys.monitoring on DictGetAddStore
trace_lines = []

def tracer(frame, event, arg):
    if event == "line" and frame.f_code.co_name == "traced_count":
        trace_lines.append(frame.f_lineno - frame.f_code.co_firstlineno)
    return tracer

def traced_count(keys):
    d = {}
    for k in keys:
        d[k] = d.get(k, 0) + 1
    return d

sys.settrace(tracer)
try:
    assert traced_count(["a", "b", "a"]) == {"a": 2, "b": 1}
finally:
    sys.settrace(None)
assert trace_lines == [1, 2, 3, 2, 3, 2, 3, 2, 4]

mon_events = []
tool_id = 3
sys.monitoring.use_tool_id(tool_id, "v17_d6_test")
try:
    sys.monitoring.register_callback(
        tool_id,
        sys.monitoring.events.CALL,
        lambda code, offset, callable, arg0: (
            mon_events.append(("call", getattr(callable, "__name__", str(callable)), arg0))
            if code.co_name == "traced_count"
            else None
        ),
    )
    sys.monitoring.set_events(tool_id, sys.monitoring.events.CALL)
    assert traced_count(["x", "x"]) == {"x": 2}
finally:
    sys.monitoring.set_events(tool_id, 0)
    sys.monitoring.register_callback(tool_id, sys.monitoring.events.CALL, None)
    sys.monitoring.free_tool_id(tool_id)
assert len(mon_events) == 2
assert mon_events[0][0] == "call" and mon_events[0][1] == "get" and isinstance(mon_events[0][2], dict)
assert mon_events[1][0] == "call" and mon_events[1][1] == "get" and isinstance(mon_events[1][2], dict)

# ── 2. LoadNone & bool LoadConst LICM ────────────────────────────────────────

def slice_loop(b, n):
    out = b""
    for i in range(n):
        out = b[1:5]
    return out

assert slice_loop(b"abcdefg", 5) == b"bcde"
assert slice_loop(b"abcdefg", 0) == b""

def cond_none_bool_loop(xs):
    res = []
    for x in xs:
        if x is None:
            res.append(False)
        elif x is True:
            res.append(None)
        else:
            res.append(True)
    return res

assert cond_none_bool_loop([None, True, 42, False]) == [False, None, True, True]
assert cond_none_bool_loop([]) == []

# Zero-trip loop must not bind a named local assigned None/True
def zero_trip_unbound():
    for _ in range(0):
        x = None
        y = True
    try:
        return (x, y)
    except UnboundLocalError:
        return "unbound"

assert zero_trip_unbound() == "unbound"

# sys.settrace line order on slice loop (0-trip and 2-trip) must never emit
# interior body lines before the loop header!
licm_lines = []

def licm_tracer(frame, event, arg):
    if event == "line" and frame.f_code.co_name == "traced_slice_loop":
        licm_lines.append(frame.f_lineno - frame.f_code.co_firstlineno)
    return licm_tracer

def traced_slice_loop(b, n):
    out = b""
    for i in range(n):
        out = b[1:5]
    return out

sys.settrace(licm_tracer)
try:
    assert traced_slice_loop(b"abcdef", 0) == b""
finally:
    sys.settrace(None)
assert licm_lines == [1, 2, 4]

licm_lines.clear()
sys.settrace(licm_tracer)
try:
    assert traced_slice_loop(b"abcdef", 2) == b"bcde"
finally:
    sys.settrace(None)
assert licm_lines == [1, 2, 3, 2, 3, 2, 4]

# ── 3. CallGlobalUnary UNARY_BUILTIN_SET ─────────────────────────────────────

def make_set(xs):
    return set(xs)

assert make_set([1, 2, 3, 2, 1]) == {1, 2, 3}
assert make_set([]) == set()
assert make_set(["a", "b", "a", None, True, 1, False, 0]) == {"a", "b", None, True, False}
assert make_set((10, 20, 10, "z")) == {10, 20, "z"}
assert make_set(()) == set()
assert make_set([1, 2.5, (3, 4), "hi"]) == {1, 2.5, (3, 4), "hi"}

# Unhashable element mid-list raises TypeError
try:
    make_set([1, "a", [2, 3]])
    assert False, "expected TypeError"
except TypeError:
    pass

# Custom __hash__ mutating the input list mid-iteration (CPython live-index semantics)
mut_list = []

class MutHash:
    def __init__(self, v):
        self.v = v

    def __hash__(self):
        if len(mut_list) < 4:
            mut_list.append(99)
        return hash(self.v)

    def __eq__(self, other):
        return isinstance(other, MutHash) and self.v == other.v

mut_list.extend([1, MutHash("m"), 2])
res_mut = make_set(mut_list)
assert 1 in res_mut and 2 in res_mut and 99 in res_mut and len(res_mut) == 4

# Non-list/tuple iterables & list subclass
assert make_set(x * 2 for x in range(4)) == {0, 2, 4, 6}
assert make_set(range(4)) == {0, 1, 2, 3}
assert make_set("abca") == {"a", "b", "c"}
assert make_set({"k1": 1, "k2": 2}) == {"k1", "k2"}

class CustomList(list):
    def __iter__(self):
        for x in super().__iter__():
            yield x + 100

assert make_set(CustomList([1, 2])) == {101, 102}

# Shadowed global `set` must invoke the rebound callable
def call_global_set(xs):
    return set(xs)

assert call_global_set([3, 1, 3]) == {1, 3}
_saved_set = set
try:
    set = list
    assert call_global_set((3, 1, 3)) == [3, 1, 3]
    set = lambda xs: ("shadow", len(xs))
    assert call_global_set([10, 20]) == ("shadow", 2)
finally:
    set = _saved_set
assert call_global_set([3, 1, 3]) == {1, 3}

print("v17_d6_dict_get_add_licm_set: ALL PASSED")
