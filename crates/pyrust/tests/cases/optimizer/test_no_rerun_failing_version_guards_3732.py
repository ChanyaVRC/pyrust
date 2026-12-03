# Parity tests for #3732 (B12): unversioned fallback loops bypass the entry
# versioning guard chain on subsequent iterations while preserving exact
# CPython 3.12.3 semantics across float/str/object loops, mixed int-float-int
# transitions, break/continue, globals() aliasing, zero-trip loops, and
# exception regions.

ns = globals()

# ── 1. Module-scope float loops (for list/tuple/range, while, while True, len) ─
float_list = [0.5 * i for i in range(20)]
float_total = 0.0
for fx in float_list:
    float_total += fx
print("float_list", float_total, fx, ns["float_total"], ns["fx"])

float_tuple = tuple(float_list)
float_tuple_total = 0.0
for ftx in float_tuple:
    float_tuple_total += ftx
print("float_tuple", float_tuple_total, ftx)

float_range_total = 0.0
for fri in range(15):
    float_range_total += fri
print("float_range", float_range_total, fri)

fi = 0.0
fn = 10.0
fwhile_total = 0.0
while fi < fn:
    fwhile_total += fi
    fi += 1.0
print("float_while", fwhile_total, fi, ns["fwhile_total"], ns["fi"])

fbt_i = 0.0
fbt_total = 0.0
while True:
    fbt_total += fbt_i
    fbt_i += 0.5
    if fbt_i >= 5.0:
        break
print("float_bottom_tested", fbt_total, fbt_i)

flen_i = 0
flen_total = 0.0
while flen_i < len(float_list):
    flen_total += float_list[flen_i]
    flen_i += 1
print("float_len_while", flen_total, flen_i)

# ── 2. Module-scope str loops ────────────────────────────────────────────────
parts = ["a", "bb", "ccc", "dddd"]
joined = ""
for part in parts:
    joined += part
print("str_for", joined, part, ns["joined"], ns["part"])

s_i = 0
s_joined = ""
while s_i < len(parts):
    s_joined += parts[s_i]
    s_i += 1
print("str_len_while", s_joined, s_i)

# ── 3. Module-scope generic object, custom iterator, generator, dict loops ───
class Box:
    def __init__(self, v):
        self.v = v

    def __add__(self, other):
        if isinstance(other, Box):
            return Box(self.v + other.v)
        return Box(self.v + other)

    def __repr__(self):
        return f"Box({self.v})"


boxes = [Box(i) for i in range(6)]
box_acc = Box(0)
for bx in boxes:
    box_acc += bx
print("box_for", box_acc, bx)


class CustomIter:
    def __init__(self, items):
        self._items = items
        self._idx = 0

    def __iter__(self):
        return self

    def __next__(self):
        if self._idx >= len(self._items):
            raise StopIteration
        val = self._items[self._idx]
        self._idx += 1
        return val


ci_total = 0
for cx in CustomIter([1, 2, 3, 4, 5]):
    ci_total += cx
print("custom_iter", ci_total, cx)


def gen_nums(limit):
    for k in range(limit):
        yield k * 0.5


gen_total = 0.0
for gx in gen_nums(8):
    gen_total += gx
print("gen_for", gen_total, gx)

dmap = {i: i * 3 for i in range(10)}
dmap_total = 0
for di in range(10):
    dmap_total += dmap[di]
print("dict_subscr_for", dmap_total, di, ns["dmap_total"])

dlen_i = 0
dlen_total = 0
while dlen_i < len(dmap):
    dlen_total += dmap[dlen_i]
    dlen_i += 1
print("dict_subscr_len_while", dlen_total, dlen_i)

# ── 4. Pair loops (enumerate, zip, dict.items) with non-int values ───────────
enum_total = 0.0
for ei, ev in enumerate([1.5, 2.5, 3.5]):
    enum_total += ei + ev
print("enum_float", enum_total, ei, ev)

zip_total = 0.0
for za, zb in zip([1, 2, 3], [0.25, 0.5, 0.75]):
    zip_total += za + zb
print("zip_mixed", zip_total, za, zb)

df = {1: 1.5, 2: 2.5, 3: 3.5}
items_total = 0.0
for dk, dv in df.items():
    items_total += dk + dv
print("dict_items_float", items_total, dk, dv)

# ── 5. Mixed int -> float -> int transitions ─────────────────────────────────
# 5a. Single loop with side exit from int fast copy to float slow loop.
mixed_seq = [1, 2, 3, 4.5, 5, 6]
mixed_total = 0
for mx in mixed_seq:
    mixed_total += mx
print("mixed_single", mixed_total, type(mixed_total).__name__, mx, ns["mixed_total"])

# 5b. Transient non-int (bool and custom __radd__ returning int) mid-loop.
observed_globals = []


class TransientInt:
    def __init__(self, val):
        self.val = val

    def __radd__(self, other):
        observed_globals.append((ns["t_item"].val, ns["t_total"]))
        return other + self.val


transient_seq = [1, 2, True, 3, TransientInt(10), 4, 5]
t_total = 0
for t_item in transient_seq:
    t_total += t_item
print("transient_mixed", t_total, type(t_total).__name__, t_item, observed_globals)

# 5c. Outer loop re-entering inner loop: int -> float -> int (external entry
# must still re-enter the guard block on each outer iteration).
batches = [
    ([1, 2, 3, 4], 0),
    ([1.5, 2.5, 3.5], 0.0),
    ([10, 20, 30], 0),
]
batch_results = []
for b_xs, b_init in batches:
    b_total = b_init
    for b_x in b_xs:
        b_total += b_x
    batch_results.append((b_total, type(b_total).__name__, b_x))
print("outer_reentry", batch_results)

# ── 6. break, continue, and else clauses in non-int loops ────────────────────
bc_total = 0.0
for bc_x in [0.0, 1.0, 2.0, 3.0, 4.0, 5.0]:
    if bc_x == 0:
        continue
    if bc_x == 4:
        break
    bc_total += bc_x
else:
    bc_total = -1.0
print("for_break_continue", bc_total, bc_x)

fc_total = 0.0
for fc_x in [0.0, 1.0, 0.0, 2.0, 3.0]:
    if fc_x == 0:
        continue
    fc_total += fc_x
else:
    fc_total += 100.0
print("for_continue_else", fc_total, fc_x)

wc_i = 0
wc_n = 8
wc_total = 0.0
while wc_i < wc_n:
    if wc_i % 2 == 0:
        wc_i += 1
        continue
    if wc_i == 7:
        break
    wc_total += wc_i
    wc_i += 1
else:
    wc_total = -1.0
print("while_break_continue", wc_total, wc_i)

# ── 7. globals() aliasing & live namespace mutation mid-loop ─────────────────
alias_log = []


class MutatingAdder:
    def __init__(self, delta):
        self.delta = delta

    def __radd__(self, other):
        alias_log.append((ns["alias_total"], ns["alias_x"].delta))
        ns["alias_side"] = ns["alias_total"] + self.delta
        return other + self.delta


alias_side = 0
alias_total = 0.0
for alias_x in [MutatingAdder(1.0), MutatingAdder(2.5), MutatingAdder(4.0)]:
    alias_total += alias_x
print("globals_alias", alias_total, alias_side, alias_log, ns["alias_total"])

# ── 8. Zero-trip loops & exception regions ───────────────────────────────────
zt_total = 0.0
for zt_x in []:
    zt_total += zt_x
print("zero_trip_list", zt_total, "zt_x" in ns)

zt_r_total = 0.0
for zt_r in range(0):
    zt_r_total += zt_r
print("zero_trip_range", zt_r_total, "zt_r" in ns)

zt_wi = 5.0
zt_wt = 0.0
while zt_wi < 5.0:
    zt_wt += zt_wi
    zt_wi += 1.0
print("zero_trip_while", zt_wt, zt_wi)

try:
    raise RuntimeError("marker")
except RuntimeError as marker:
    marker_line = marker.__traceback__.tb_lineno

err_total = 0.0
try:
    for err_x in [1.0, 2.0, "bad", 4.0]:
        err_total += err_x
except TypeError as exc:
    print(
        "exc_for_typeerror",
        err_total,
        err_x,
        ns["err_total"],
        ns["err_x"],
        exc.__traceback__.tb_lineno - marker_line,
    )

d_err = {0: 1, 1: 2}
d_err_total = 0
try:
    for d_err_i in range(4):
        d_err_total += d_err[d_err_i]
except KeyError as exc:
    print(
        "exc_dict_keyerror",
        d_err_total,
        d_err_i,
        ns["d_err_total"],
        ns["d_err_i"],
        exc.args,
    )
