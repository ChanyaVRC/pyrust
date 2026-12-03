# Entry-guarding `GetItemSeqIntOrExit` with `JumpIfNotSeq` (#3729).
#
# Verifies exact CPython 3.12.3 parity across:
# - module-scope and function-scope `for` / `while` / `while i < len(c)` loops
#   subscripting `dict`, `list`, small & heap `tuple`, `bytes`, `bytearray`
# - `list`, `tuple`, and `dict` subclasses with custom `__getitem__` observing
#   live `globals()` on every iteration
# - custom mapping objects and re-entrant `__getitem__` that rebind the
#   container global mid-loop (mapping <-> list)
# - containers rebound inside the loop body or by the `for` header
# - multiple subscript bases in one loop (list+tuple, list+dict, dict+list)
# - mid-loop side exits (bool/float/non-int elements, negative/OOB indices,
#   missing dict keys) and transient side-exit re-entry
# - zero-trip loops with unbound container names and `sys.settrace` hooks

import sys

ns = globals()


# ── 1. Module-scope dict subscripts (the primary #3729 target) ────────────────
d = {}
for i in range(200):
    d[i] = i * i
total = 0
for i in range(200):
    total += d[i]
print("mod_dict_for", total, i, ns["total"], ns["i"])

# Negative keys and non-contiguous keys in dict.
d_neg = {-3: 10, -2: 20, -1: 30, 0: 40, 1: 50}
neg_total = 0
for i in range(-3, 2):
    neg_total += d_neg[i]
print("mod_dict_neg", neg_total, i)

# Missing dict key raises exact KeyError with partial total synced.
d_short = {0: 10, 1: 20}
err_total = 0
try:
    for i in range(4):
        err_total += d_short[i]
except KeyError as e:
    print("mod_dict_keyerr", type(e).__name__, e.args, err_total, i, ns["err_total"])


# ── 2. Module-scope list and tuple (small 1..3 and heap >3) subscripts ────────
xs_list = [i * 3 for i in range(100)]
list_total = 0
for i in range(100):
    list_total += xs_list[i]
print("mod_list_for", list_total, i)

xs_t1 = (7,)
t1_total = 0
for i in range(1):
    t1_total += xs_t1[i]
print("mod_tuple1", t1_total)

xs_t2 = (11, 13)
t2_total = 0
for i in range(2):
    t2_total += xs_t2[i]
print("mod_tuple2", t2_total)

xs_t3 = (17, 19, 23)
t3_total = 0
for i in range(3):
    t3_total += xs_t3[i]
print("mod_tuple3", t3_total)

xs_theap = tuple(i * 5 for i in range(25))
theap_total = 0
for i in range(25):
    theap_total += xs_theap[i]
print("mod_tuple_heap", theap_total)

# Transient non-int element (bool) triggers side exit then re-enters fast copy.
xs_mixed = [1, 2, True, 4, 5, False, 7]
mixed_total = 0
for i in range(len(xs_mixed)):
    mixed_total += xs_mixed[i]
print("mod_list_bool_sideexit", mixed_total)

# Negative index on list triggers side exit cleanly.
xs_neg = [10, 20, 30, 40]
neg_idx_total = 0
for i in range(-4, 0):
    neg_idx_total += xs_neg[i]
print("mod_list_neg_idx", neg_idx_total)

# Out-of-bounds IndexError flushes deferred syncs before raising.
oob_total = 0
try:
    for i in range(6):
        oob_total += xs_neg[i]
except IndexError as e:
    print("mod_list_oob", type(e).__name__, oob_total, i, ns["oob_total"])


# ── 3. List, tuple, and dict subclasses with custom __getitem__ ───────────────
class TrackedList(list):
    def __init__(self, items):
        super().__init__(items)
        self.log = []

    def __getitem__(self, idx):
        self.log.append((idx, ns.get("sub_list_total")))
        return super().__getitem__(idx) * 2


class TrackedTuple(tuple):
    log = []

    def __getitem__(self, idx):
        TrackedTuple.log.append((idx, ns.get("sub_tuple_total")))
        return super().__getitem__(idx) + 1


class TrackedDict(dict):
    def __init__(self, mapping):
        super().__init__(mapping)
        self.log = []

    def __getitem__(self, idx):
        self.log.append((idx, ns.get("sub_dict_total")))
        return super().__getitem__(idx) + 10


tl = TrackedList([1, 2, 3, 4])
sub_list_total = 0
for i in range(4):
    sub_list_total += tl[i]
print("list_sub", sub_list_total, tl.log)

tt = TrackedTuple((10, 20, 30))
TrackedTuple.log = []
sub_tuple_total = 0
for i in range(3):
    sub_tuple_total += tt[i]
print("tuple_sub", sub_tuple_total, TrackedTuple.log)

td = TrackedDict({0: 1, 1: 2, 2: 3})
sub_dict_total = 0
for i in range(3):
    sub_dict_total += td[i]
print("dict_sub", sub_dict_total, td.log)


# ── 4. Custom mapping rebinding container global mid-loop ─────────────────────
class SwapToList:
    def __init__(self, target):
        self.target = target
        self.calls = 0

    def __getitem__(self, idx):
        self.calls += 1
        if idx == 1:
            ns["swap_c"] = self.target
        return idx + 100


swap_src = SwapToList([10, 20, 30, 40, 50])
swap_c = swap_src
swap_total = 0
for i in range(5):
    swap_total += swap_c[i]
print("swap_to_list", swap_total, swap_src.calls, type(swap_c) is list)


# ── 5. Bytes / bytearray / range in for and while i < len(c) loops ────────────
b_data = bytes([1, 2, 3, 4, 5])
b_total = 0
for i in range(5):
    b_total += b_data[i]
print("bytes_for", b_total)

b_while = 0
bi = 0
while bi < len(b_data):
    b_while += b_data[bi]
    bi += 1
print("bytes_len_while", b_while, bi)

ba_data = bytearray([10, 20, 30])
ba_total = 0
bai = 0
while bai < len(ba_data):
    ba_total += ba_data[bai]
    bai += 1
print("bytearray_len_while", ba_total, bai)

r_data = range(10, 15)
r_total = 0
for i in range(5):
    r_total += r_data[i]
print("range_sub_for", r_total)


# ── 6. While loops (inverted & len-header) at module and function scope ───────
dw = {0: 5, 1: 10, 2: 15, 3: 20}
dw_total = 0
dwi = 0
dwn = 4
while dwi < dwn:
    dw_total += dw[dwi]
    dwi += 1
print("mod_dict_while", dw_total, dwi)

dw_len_total = 0
dwi = 0
while dwi < len(dw):
    dw_len_total += dw[dwi]
    dwi += 1
print("mod_dict_len_while", dw_len_total, dwi)


def fn_while_sub(container, n):
    acc = 0
    k = 0
    while k < n:
        acc += container[k]
        k += 1
    return acc


def fn_len_while_sub(container):
    acc = 0
    k = 0
    while k < len(container):
        acc += container[k]
        k += 1
    return acc


print("fn_while_dict", fn_while_sub(dw, 4))
print("fn_while_list", fn_while_sub([5, 10, 15, 20], 4))
print("fn_while_tuple", fn_while_sub((5, 10, 15, 20), 4))
print("fn_while_sub_list", fn_while_sub(TrackedList([1, 2, 3]), 3))
print("fn_len_while_dict", fn_len_while_sub(dw))
print("fn_len_while_list", fn_len_while_sub([5, 10, 15, 20]))
print("fn_len_while_bytes", fn_len_while_sub(b"\x05\x0a\x0f"))


# ── 7. Multiple subscript bases in a single loop ──────────────────────────────
ma = [1, 2, 3, 4]
mb = (10, 20, 30, 40)
md = {0: 100, 1: 200, 2: 300, 3: 400}

m_lt = 0
for i in range(4):
    m_lt += ma[i] + mb[i]
print("multi_list_tuple", m_lt)

m_ld = 0
for i in range(4):
    m_ld += ma[i] + md[i]
print("multi_list_dict", m_ld)

m_dl = 0
for i in range(4):
    m_dl += md[i] + ma[i]
print("multi_dict_list", m_dl)


# ── 8. Containers rebound inside the loop region ──────────────────────────────
r_cur = [1, 2, 3, 4]
r_alt = {0: 10, 1: 20, 2: 30, 3: 40}
rebind_total = 0
for i in range(4):
    rebind_total += r_cur[i]
    r_cur = r_alt
print("rebind_in_body", rebind_total)

rows = [[10, 1], {0: 20, 1: 2}, (30, 3)]
rows_total = 0
for row in rows:
    rows_total += row[0]
print("rebind_by_for_header", rows_total)


# ── 9. Zero-trip loop with unbound container name ─────────────────────────────
zero_total = 0
for i in range(0):
    zero_total += never_bound_container[i]
print("zero_trip_unbound", zero_total)

try:
    for i in range(1):
        zero_total += never_bound_container[i]
except NameError as e:
    print("one_trip_unbound", type(e).__name__)


# ── 10. sys.settrace hook bypass ──────────────────────────────────────────────
trace_lines = []


def tracer(frame, event, arg):
    if event == "line" and frame.f_code.co_name == "<module>":
        trace_lines.append((frame.f_locals.get("tr_total"), frame.f_locals.get("tr_i")))
    return tracer


tr_list = [2, 4, 6]
tr_dict = {0: 1, 1: 3, 2: 5}
tr_total = 0
tr_i = -1
sys.settrace(tracer)
sys._getframe().f_trace = tracer
for tr_i in range(3):
    tr_total += tr_list[tr_i]
for tr_i in range(3):
    tr_total += tr_dict[tr_i]
sys.settrace(None)
sys._getframe().f_trace = None
print("trace_result", tr_total, tr_i, len(trace_lines) > 10, trace_lines[-1])
