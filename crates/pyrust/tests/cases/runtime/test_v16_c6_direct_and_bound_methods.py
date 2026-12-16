# CPython 3.12.3 parity fixture for PyRust v16 Unit C6 (#4162):
#   1. Direct `DirectContainerRoute::Len` for `xs.__len__()` on exact builtin
#      containers (`list`, `tuple`, `dict`, `set`, `str`, `bytes`), subclass
#      overrides, polymorphic sites, and wrong-arity `TypeError`.
#   2. Flattened `DirectBoundFastOp` + zero-`TypeId` `BoundMethodState` for
#      bound builtin methods (`list.append`/`pop`, `dict.get`, `set.add` incl.
#      Decimal/custom-__eq__ key crossing #3714, `deque.*` incl. maxlen=0/N,
#      re-entrant eviction `__del__`, subclasses, bound `__len__`, bound `str`).
#   3. Streamlined `deque` & native method dispatch (bound & unbound).
#   4. Register-window direct native fast lane for `re.Match` (`.span()`,
#      `.start()`, `.end()`, `.group()`), covering 0/1/2/3 args, int/bool/str/
#      BigInt/out-of-range/unknown groups, custom `__index__`, `str` subclass,
#      unhashable key, kwargs, non-ASCII UTF-8 & `bytes` subjects, unmatched
#      optional groups, bound `m.span`/`m.group`, and active `sys.setprofile`/
#      `sys.settrace`.

import collections
import decimal
import re
import sys


def capture(fn):
    try:
        return ("ok", fn())
    except BaseException as exc:
        return ("err", type(exc).__name__, str(exc))


# =========================================================================
# 1. Direct container `__len__()` (warm monomorphic, polymorphic, subclass)
# =========================================================================

def call_len_list(x):
    return x.__len__()


def call_len_tuple(x):
    return x.__len__()


def call_len_dict(x):
    return x.__len__()


def call_len_set(x):
    return x.__len__()


def call_len_str(x):
    return x.__len__()


def call_len_bytes(x):
    return x.__len__()


def call_len_poly(x):
    return x.__len__()


def call_len_bad_arity(x):
    return x.__len__(1)


class SubList(list):
    def __len__(self):
        return super().__len__() + 100


class SubTuple(tuple):
    def __len__(self):
        return super().__len__() + 200


class SubDict(dict):
    def __len__(self):
        return super().__len__() + 300


class SubSet(set):
    def __len__(self):
        return super().__len__() + 400


class SubStr(str):
    def __len__(self):
        return super().__len__() + 500


class SubBytes(bytes):
    def __len__(self):
        return super().__len__() + 600


for _ in range(4):
    assert call_len_list([1, 2, 3]) == 3
    assert call_len_tuple((1, 2, 3, 4)) == 4
    assert call_len_dict({"a": 1, "b": 2}) == 2
    assert call_len_set({10, 20, 30, 40, 50}) == 5
    assert call_len_str("héllo🚀") == 6
    assert call_len_bytes(b"abcdefg") == 7

# Polymorphic site mixing exact containers and subclasses
poly_inputs = [
    [1, 2],
    SubList([1, 2]),
    (1, 2, 3),
    SubTuple((1, 2, 3)),
    {"k": 1},
    SubDict({"k": 1}),
    {1, 2, 3, 4},
    SubSet({1, 2, 3, 4}),
    "αβγ",
    SubStr("αβγ"),
    b"xy",
    SubBytes(b"xy"),
]
print("len_poly:", [call_len_poly(v) for v in poly_inputs])

# Monomorphic site later receiving a subclass must demote cleanly
print("len_list_then_sub:", call_len_list([1, 2]), call_len_list(SubList([1, 2])))
print("len_str_then_sub:", call_len_str("ab"), call_len_str(SubStr("ab")))
print("len_bytes_then_sub:", call_len_bytes(b"ab"), call_len_bytes(SubBytes(b"ab")))

# Wrong arity on warm & cold sites
for sample in ([1], (1,), {1: 2}, {1}, "a", b"a", collections.deque([1])):
    print("len_bad_arity:", type(sample).__name__, capture(lambda s=sample: call_len_bad_arity(s)))
    print("len_bad_arity_direct:", type(sample).__name__, capture(lambda s=sample: s.__len__(1)))


# =========================================================================
# 2. Bound builtin methods (DirectBoundFastOp + zero-TypeId BoundMethodState)
# =========================================================================

def call0(fn):
    return fn()


def call1(fn, a):
    return fn(a)


def call2(fn, a, b):
    return fn(a, b)


# 2a. list.append & list.pop (monomorphic + polymorphic + empty IndexError + bad arity)
xs = []
ap = xs.append
pp = xs.pop
for i in range(5):
    assert call1(ap, i) is None
print("list_bound:", xs, [call0(pp) for _ in range(5)], capture(lambda: call0(pp)))
print("list_append_bad:", capture(lambda: call2(ap, 1, 2)))
print("list_pop_idx:", capture(lambda: (ap(10), ap(20), call1(pp, 0))))

# Polymorphic bound method site (`entry.state_ptr != state_ptr`, matching same route)
lists = [[], [], []]
for idx, lst in enumerate(lists):
    f = lst.append
    call1(f, idx)
    call1(f, idx + 10)
print("list_bound_poly:", lists)

# 2b. dict.get (1-arg, 2-arg, missing, unhashable TypeError, dynamic key crossing)
d = {"a": 1, 2: "two", decimal.Decimal("3"): "dec3"}
dg = d.get
print(
    "dict_get_bound:",
    [call1(dg, "a"), call1(dg, "missing"), call1(dg, 2), call1(dg, 3)],
    [call2(dg, "a", 99), call2(dg, "missing", 99), call2(dg, 3, 99)],
    capture(lambda: call1(dg, [])),
    capture(lambda: call2(dg, [], 0)),
)


class CustomEqKey:
    def __init__(self, v):
        self.v = v

    def __hash__(self):
        return hash(self.v)

    def __eq__(self, other):
        return self.v == other


d_dyn = {CustomEqKey("k"): "from_custom"}
dg_dyn = d_dyn.get
print("dict_get_dyn:", call1(dg_dyn, "k"), call2(dg_dyn, "z", "fallback"))

# 2c. set.add (exact int/str, Decimal(1) / Object key crossing #3714, unhashable TypeError)
s = set()
sa = s.add
for v in (1, 2, "a", "b", 1, "a"):
    assert call1(sa, v) is None
print("set_add_exact:", sorted(x for x in s if isinstance(x, int)), sorted(x for x in s if isinstance(x, str)))
print("set_add_unhashable:", capture(lambda: call1(sa, [])))

s_cross = {decimal.Decimal(1)}
sa_cross = s_cross.add
call1(sa_cross, 1)
call1(sa_cross, 1)
print("set_add_cross_decimal:", len(s_cross), [type(x).__name__ for x in s_cross])

s_cross2 = {CustomEqKey(7)}
sa_cross2 = s_cross2.add
call1(sa_cross2, 7)
print("set_add_cross_obj:", len(s_cross2), [type(x).__name__ for x in s_cross2])

# 2d. Bound __len__ on all supported kinds (list, tuple, dict, set, str, bytes, range, deque)
len_targets = [
    [1, 2],
    (1, 2, 3),
    {"a": 1},
    {1, 2, 3, 4},
    "hello",
    b"world!",
    range(10),
    collections.deque([1, 2, 3, 4, 5]),
]
print("bound_len_all:", [call0(x.__len__) for x in len_targets])

# 2e. Bound str methods (flattened DirectBoundFastOp)
st = "  Hello, World!  "
print(
    "bound_str:",
    call0(st.upper),
    call0(st.lower),
    call0(st.strip),
    call1("xxabcxx".strip, "x"),
    call0("a b c".split),
    call1("a,b,c".split, ","),
    call0("a b c".rsplit),
    call1("a,b,c".rsplit, ","),
    call1("-".join, ["x", "y", "z"]),
    call1("hello".startswith, "he"),
    call1("hello".endswith, "lo"),
    call2("aabaa".replace, "a", "x"),
    call1("hello".find, "ll"),
)


# =========================================================================
# 3. collections.deque (unbound & bound, maxlen=0/N, empty, re-entrant, subclasses)
# =========================================================================

dq = collections.deque()
for i in range(5):
    dq.append(i)
    dq.appendleft(-i - 1)
print("deque_unbound_ops:", list(dq), dq.__len__(), dq.pop(), dq.popleft(), list(dq))

dq_b = collections.deque()
b_ap = dq_b.append
b_apl = dq_b.appendleft
b_pop = dq_b.pop
b_popl = dq_b.popleft
for i in range(4):
    call1(b_ap, i)
    call1(b_apl, 100 + i)
print("deque_bound_ops:", list(dq_b), call0(b_pop), call0(b_popl), list(dq_b))

# Empty IndexError (both unbound and bound)
dq_empty = collections.deque()
print(
    "deque_empty_err:",
    capture(lambda: dq_empty.pop()),
    capture(lambda: dq_empty.popleft()),
    capture(lambda: call0(dq_empty.pop)),
    capture(lambda: call0(dq_empty.popleft)),
)

# maxlen=0 & maxlen=2
dq0 = collections.deque(maxlen=0)
dq0_ap = dq0.append
dq0.append(1)
dq0.appendleft(2)
call1(dq0_ap, 3)
print("deque_maxlen0:", list(dq0), len(dq0), capture(lambda: dq0.pop()))

dq2 = collections.deque([1, 2], maxlen=2)
dq2_ap = dq2.append
dq2_apl = dq2.appendleft
dq2.append(3)
dq2.appendleft(0)
call1(dq2_ap, 9)
call1(dq2_apl, 8)
print("deque_maxlen2:", list(dq2), dq2.pop(), dq2.popleft(), list(dq2))

# Re-entrant eviction: evicted element's __del__ mutates the same deque!
reentrant_log = []


class EvictHook:
    def __init__(self, tag, target):
        self.tag = tag
        self.target = target

    def __del__(self):
        reentrant_log.append((self.tag, len(self.target)))


dq_re = collections.deque(maxlen=1)
dq_re.append(EvictHook("first", dq_re))
dq_re.append(EvictHook("second", dq_re))
dq_re.clear()
print("deque_reentrant_evict:", reentrant_log)


# Deque subclasses (inheriting, overriding, skipping super().__init__)
class PlainSubDeque(collections.deque):
    pass


class OverrideSubDeque(collections.deque):
    def append(self, x):
        super().append(x * 10)


class LazySubDeque(collections.deque):
    def __init__(self):
        pass


psd = PlainSubDeque()
psd.append(1)
psd.appendleft(2)
psd_ap = psd.append
call1(psd_ap, 3)
print("deque_plain_sub:", list(psd), psd.popleft(), psd.pop())

osd = OverrideSubDeque()
osd.append(4)
osd_ap = osd.append
call1(osd_ap, 5)
print("deque_override_sub:", list(osd))

lsd = LazySubDeque()
lsd.append("lazy")
print("deque_lazy_sub:", list(lsd), lsd.popleft())

# Patching a deque subclass must invalidate CallMethod's NativeMethod cache!
class PatchSubDeque(collections.deque):
    pass


def patch_append(d, x):
    return d.append(x)


patch_d = PatchSubDeque()
patch_append(patch_d, 1)
patch_append(patch_d, 2)
PatchSubDeque.append = lambda self, x: collections.deque.append(self, x + 100)
patch_append(patch_d, 3)
del PatchSubDeque.append
patch_append(patch_d, 4)
print("deque_patch_sub:", list(patch_d))


# =========================================================================
# 4. re.Match register-window direct fast methods (.span, .start, .end, .group)
# =========================================================================

pat = re.compile(r"(?P<word>[a-z]+)-(?P<num>\d+)(?:-(?P<opt>[A-Z]+))?")
m = pat.search("xxx foo-42 yyy")
assert m is not None


def m_span0(x):
    return x.span()


def m_span1(x, g):
    return x.span(g)


def m_start0(x):
    return x.start()


def m_start1(x, g):
    return x.start(g)


def m_end0(x):
    return x.end()


def m_end1(x, g):
    return x.end(g)


def m_group0(x):
    return x.group()


def m_group1(x, g):
    return x.group(g)


def m_group2(x, a, b):
    return x.group(a, b)


def m_group3(x, a, b, c):
    return x.group(a, b, c)


# Warm up every site and verify 0-arg, int, bool, named str, unmatched optional group
for _ in range(3):
    assert m_span0(m) == (4, 10)
    assert m_span1(m, 0) == (4, 10)
    assert m_span1(m, 1) == (4, 7)
    assert m_span1(m, True) == (4, 7)
    assert m_span1(m, False) == (4, 10)
    assert m_span1(m, "num") == (8, 10)
    assert m_span1(m, 3) == (-1, -1)
    assert m_start0(m) == 4
    assert m_start1(m, "num") == 8
    assert m_start1(m, 3) == -1
    assert m_end0(m) == 10
    assert m_end1(m, "word") == 7
    assert m_end1(m, 3) == -1
    assert m_group0(m) == "foo-42"
    assert m_group1(m, 0) == "foo-42"
    assert m_group1(m, 1) == "foo"
    assert m_group1(m, "num") == "42"
    assert m_group1(m, "opt") is None
    assert m_group2(m, 1, "num") == ("foo", "42")
    assert m_group3(m, 0, 1, 3) == ("foo-42", "foo", None)

print(
    "re_match_warm:",
    m_span0(m),
    m_start1(m, 2),
    m_end1(m, 2),
    m_group1(m, "word"),
    m_group2(m, "word", "opt"),
)

# Out-of-range, negative, BigInt, unknown str group -> IndexError
for bad_g in (-1, 4, 10**30, "no_such_group"):
    print(
        "re_bad_group:",
        bad_g,
        capture(lambda g=bad_g: m_span1(m, g)),
        capture(lambda g=bad_g: m_start1(m, g)),
        capture(lambda g=bad_g: m_end1(m, g)),
        capture(lambda g=bad_g: m_group1(m, g)),
    )

# Custom __index__, str subclass, unhashable key, bad arity, kwargs
index_calls = []


class CustomIdx:
    def __init__(self, n):
        self.n = n

    def __index__(self):
        index_calls.append(self.n)
        return self.n


class GroupStr(str):
    pass


print(
    "re_slow_indices:",
    m_span1(m, CustomIdx(2)),
    m_start1(m, CustomIdx(1)),
    m_end1(m, CustomIdx(2)),
    m_group1(m, CustomIdx(1)),
    m_group2(m, CustomIdx(1), GroupStr("num")),
    m_span1(m, GroupStr("word")),
    m_group1(m, GroupStr("word")),
    index_calls,
)
print(
    "re_unhashable_and_arity:",
    capture(lambda: m_span1(m, [])),
    capture(lambda: m_group1(m, [])),
    capture(lambda: m.span(0, 1)),
    capture(lambda: m.start(0, 1)),
    capture(lambda: m.end(0, 1)),
    capture(lambda: m.span(group=0)),
    capture(lambda: m.group(group=0)),
)

# Bound re.Match methods (`sp = m.span; sp()`, `g = m.group; g(1)`)
bm_span = m.span
bm_start = m.start
bm_end = m.end
bm_group = m.group
for _ in range(3):
    assert call0(bm_span) == (4, 10)
    assert call1(bm_span, "num") == (8, 10)
    assert call0(bm_start) == 4
    assert call1(bm_end, 1) == 7
    assert call0(bm_group) == "foo-42"
    assert call1(bm_group, "word") == "foo"
    assert call2(bm_group, 1, 2) == ("foo", "42")
print(
    "re_match_bound:",
    call1(bm_span, CustomIdx(1)),
    call1(bm_group, GroupStr("num")),
    capture(lambda: call1(bm_group, 99)),
)

# Non-ASCII UTF-8 and bytes subjects on warm fast sites
u_m = re.search(r"(?P<jp>日本語)-(\d+)-(🚀)", "αβ 日本語-789-🚀 ω")
b_m = re.search(rb"(?P<k>[a-z]+)=(\d+)", b"pre key=999 post")
for _ in range(3):
    assert m_span0(u_m) == (3, 12)
    assert m_span1(u_m, "jp") == (3, 6)
    assert m_start1(u_m, 3) == 11
    assert m_end1(u_m, 3) == 12
    assert m_group0(u_m) == "日本語-789-🚀"
    assert m_group1(u_m, "jp") == "日本語"
    assert m_group2(u_m, 2, 3) == ("789", "🚀")
    assert m_span0(b_m) == (4, 11)
    assert m_span1(b_m, "k") == (4, 7)
    assert m_group0(b_m) == b"key=999"
    assert m_group2(b_m, "k", 2) == (b"key", b"999")
print("re_unicode_and_bytes_ok:", m_group1(u_m, 3), m_span1(b_m, 2))

# sys.setprofile & sys.settrace active on warm fast sites
prof_events = []


def profiler(frame, event, arg):
    if event in ("call", "return"):
        prof_events.append((event, frame.f_code.co_name))
    elif event in ("c_call", "c_return"):
        name = getattr(arg, "__name__", str(arg))
        if name == "len":
            prof_events.append((event, name))


sys.setprofile(profiler)
try:
    p_sp = m_span0(m)
    p_g1 = m_group1(m, 1)
    p_ln = call_len_list([1, 2, 3])
    p_builtin_len = len([1, 2, 3])
    p_dq = collections.deque()
    p_dq.append(42)
    p_bm = []
    call1(p_bm.append, 7)
finally:
    sys.setprofile(None)

print("profile_results:", p_sp, p_g1, p_ln, p_builtin_len, list(p_dq), p_bm)
for expected in [
    ("call", "m_span0"),
    ("return", "m_span0"),
    ("call", "m_group1"),
    ("return", "m_group1"),
    ("call", "call_len_list"),
    ("return", "call_len_list"),
    ("c_call", "len"),
    ("c_return", "len"),
]:
    assert expected in prof_events, (expected, prof_events)

trace_lines = []


def tracer(frame, event, arg):
    if event == "call" and frame.f_code.co_name in ("m_span0", "m_group1", "call_len_list"):
        trace_lines.append(frame.f_code.co_name)
    return tracer


sys.settrace(tracer)
try:
    assert m_span0(m) == (4, 10)
    assert m_group1(m, "num") == "42"
    assert call_len_list([10, 20]) == 2
finally:
    sys.settrace(None)

print("trace_calls:", trace_lines)
print("ALL_V16_C6_PARITY_OK")
