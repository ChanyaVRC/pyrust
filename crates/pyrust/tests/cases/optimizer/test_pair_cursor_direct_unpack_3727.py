# Module-scope pair-cursor direct unpack, dead-MOVE elimination, and
# enumerate-counter guard omission (#3727).
#
# Verifies exact CPython 3.12.3 parity across:
# - direct fast-local unpack for enumerate / dict.items() / zip
# - enumerate(xs, start) with negative, bool, int-subclass, __index__,
#   i64-boundary, and BigInt starts
# - zero-trip loops with unbound, pre-bound, deleted, and aliased globals()
# - iter-0 and mid-loop side exits with floats, bools, BigInts, strings,
#   raising values, and re-entrant __radd__ / __add__ probes inspecting globals()
# - non-consecutive fast locals (fallback path)
# - unused first/second elements (no spurious side exits, exact final bindings)
# - nested and sequential pair loops, subscripts with BigInt index, and settrace

import sys

ns = globals()


def present(*names):
    return [n for n in names if n in ns]


# ── 1. enumerate(xs, start=...) edge cases ────────────────────────────────────
xs_small = [10, 20, 30, 40]

# Bool start: counter must be exact `int`, never `bool`.
bool_total = 0
for bk, bv in enumerate(xs_small, start=True):
    bool_total += bk + bv
print("bool_true", bool_total, bk, type(bk) is int, bv, ns["bk"], ns["bv"])

bool_false_total = 0
for bfk, bfv in enumerate(xs_small, start=False):
    bool_false_total += bfk + bfv
print("bool_false", bool_false_total, bfk, type(bfk) is int, bfv)

# Negative start and i64::MIN start.
neg_total = 0
for nk, nv in enumerate(xs_small, start=-10):
    neg_total += nk * nv
print("neg", neg_total, nk, nv)

min64_total = 0
for mnk, mnv in enumerate([1, 2, 3], start=-(2**63)):
    min64_total += mnk + mnv
print("min64", min64_total, mnk, mnv)

# Crossing inline i48 (2**47) and i64::MAX (2**63 - 1) -> BigInt mid-loop.
i48_total = 0
for k48, v48 in enumerate([1, 2, 3, 4], start=2**47 - 2):
    i48_total += k48 + v48
print("i48_cross", i48_total, k48, v48)

i64_total = 0
for k64, v64 in enumerate([1, 2, 3, 4], start=2**63 - 2):
    i64_total += k64 + v64
print("i64_cross", i64_total, k64, v64)

# Pure BigInt start (positive and negative) with arithmetic + floor div + mod.
big_total = 0
for bigk, bigv in enumerate([5, 6, 7], start=10**30):
    big_total += bigk + bigv + (bigk // 3) + (bigk % 7)
print("big_pos", big_total, bigk, bigv)

big_neg_total = 0
for bnk, bnv in enumerate([5, 6, 7], start=-(10**30)):
    big_neg_total += bnk + bnv
print("big_neg", big_neg_total, bnk, bnv)


# Custom __index__ and int subclass as enumerate start.
class IdxStart:
    def __index__(self):
        return 100


class IntSub(int):
    pass


idx_total = 0
for ik, iv in enumerate([1, 2, 3], start=IdxStart()):
    idx_total += ik + iv
print("idx_start", idx_total, ik, type(ik) is int, iv)

sub_start_total = 0
for sk, sv in enumerate([1, 2, 3], start=IntSub(50)):
    sub_start_total += sk + sv
print("int_sub_start", sub_start_total, sk, type(sk) is int, sv)

# enumerate over range, tuple, bytes, str.
rng_total = 0
for rk, rv in enumerate(range(10, 15), start=5):
    rng_total += rk * rv
print("enum_range", rng_total, rk, rv)

bytes_total = 0
for byk, byv in enumerate(b"ABCD"):
    bytes_total += byk + byv
print("enum_bytes", bytes_total, byk, byv)

tup_total = 0
for tk, tv in enumerate((7, 8, 9)):
    tup_total += tk + tv
print("enum_tuple", tup_total, tk, tv)

# ── 2. Zero-trip + aliased globals() + deleted bindings (#3683 preservation) ──
z_total = 0
for zk_unbound, zv_unbound in enumerate([]):
    z_total += zk_unbound + zv_unbound
print("zero_unbound", present("zk_unbound", "zv_unbound"), z_total)

zk_pre = "orig_k"
zv_pre = "orig_v"
ns["zk_pre"] = "aliased_k"
ns["zv_pre"] = "aliased_v"
z_pre_total = 7
for zk_pre, zv_pre in enumerate([]):
    z_pre_total += zk_pre + zv_pre
print("zero_aliased_enum", zk_pre, zv_pre, ns["zk_pre"], ns["zv_pre"], z_pre_total)

dk_pre = "d_k"
dv_pre = "d_v"
ns["dk_pre"] = "d_k_alias"
for dk_pre, dv_pre in {}.items():
    z_pre_total += dk_pre + dv_pre
print("zero_aliased_dict", dk_pre, dv_pre, ns["dk_pre"], z_pre_total)

zk_del = 123
zv_del = 456
del zk_del
del zv_del
for zk_del, zv_del in zip([], [1, 2]):
    z_pre_total += zk_del + zv_del
print("zero_deleted_zip", present("zk_del", "zv_del"), z_pre_total)

# ── 3. Iter-0 and mid-loop side exits with live namespace inspection ──────────
try:
    s0_total = 0
    for s0_k, s0_v in enumerate(["boom"]):
        s0_total += s0_k + s0_v
except TypeError as e:
    print(
        "side_exit_iter0_enum",
        type(e).__name__,
        ns["s0_k"],
        ns["s0_v"],
        ns["s0_total"],
        [n for n in ns if n.startswith("s0_")],
    )

try:
    sm_total = 0
    for sm_k, sm_v in enumerate([10, 20, "boom", 40]):
        sm_total += sm_k + sm_v
except TypeError as e:
    print("side_exit_mid_enum", type(e).__name__, ns["sm_k"], ns["sm_v"], ns["sm_total"])

try:
    sd_total = 0
    for sd_k, sd_v in {1: 10, "bad_key": 20, 3: 30}.items():
        sd_total += sd_k + sd_v
except TypeError as e:
    print("side_exit_dict_key", type(e).__name__, ns["sd_k"], ns["sd_v"], ns["sd_total"])

try:
    sz_total = 0
    for sz_k, sz_v in zip([1, "bad_a", 3], [10, 20, 30]):
        sz_total += sz_k + sz_v
except TypeError as e:
    print("side_exit_zip_first", type(e).__name__, ns["sz_k"], ns["sz_v"], ns["sz_total"])

# Re-entrant __radd__ reading and mutating globals() mid-loop, then returning int
# so subsequent iterations re-enter the fast copy.
spy_log = []


class SpyVal:
    def __radd__(self, other):
        spy_log.append((other, ns["spy_k"], ns["spy_v"] is self, ns["spy_total"]))
        return other + 100


spy_total = 0
for spy_k, spy_v in enumerate([1, 2, SpyVal(), 4, 5]):
    spy_total += spy_k + spy_v
print("spy_enum", spy_log, spy_total, spy_k, spy_v)

# Bool keys/values in dict.items() and zip(): side-exit preserves exact values.
dict_bool_total = 0
for db_k, db_v in {True: 10, 2: False, 3: 30}.items():
    dict_bool_total += db_k + db_v
print("dict_bool", dict_bool_total, db_k, db_v)

zip_mixed_total = 0
for zm_a, zm_b in zip([1, 2.5, True, 4], [10, 20, 30, 40]):
    zip_mixed_total += zm_a + zm_b
print("zip_mixed", zip_mixed_total, zm_a, zm_b)

# ── 4. Non-consecutive fast locals (fallback path) ────────────────────────────
nc_v = "init_v"
nc_k = "init_k"
nc_total = 0
for nc_k, nc_v in enumerate([10, 20, 3.5, 40]):
    nc_total += nc_k + nc_v
print("non_consec", nc_total, nc_k, nc_v, ns["nc_k"], ns["nc_v"])

nc_z_v = "keep_v"
nc_z_k = "keep_k"
for nc_z_k, nc_z_v in enumerate([]):
    nc_total += nc_z_k + nc_z_v
print("non_consec_zero", nc_z_k, nc_z_v)

# ── 5. Unused first / second elements ─────────────────────────────────────────
only_k_total = 0
for ok_k, ok_v in enumerate(["a", "b", "c", "d"], start=5):
    only_k_total += ok_k
print("only_k", only_k_total, ok_k, ok_v, ns["ok_v"])

only_v_total = 0
for ov_k, ov_v in {"x": 10, "y": 20, "z": 30}.items():
    only_v_total += ov_v
print("only_v", only_v_total, ov_k, ov_v, ns["ov_k"])

neither_total = 0
for ne_k, ne_v in enumerate(["p", "q", "r"]):
    neither_total += 1
print("neither", neither_total, ne_k, ne_v)

# ── 6. Nested and sequential pair loops (register liveness / temp reuse) ──────
nested_total = 0
for _outer in range(3):
    for nest_k, nest_v in enumerate([1, 2, 3, 4]):
        nested_total += nest_k + nest_v
print("nested", nested_total, nest_k, nest_v)

seq_a = 0
for sa_k, sa_v in enumerate([1, 2, 3]):
    seq_a += sa_k + sa_v
seq_b = 0
for sb_k, sb_v in {10: 20, 30: 40}.items():
    seq_b += sb_k + sb_v
seq_c = 0
for sc_k, sc_v in zip([2, 3], [5, 7]):
    seq_c += sc_k * sc_v
print("sequential", seq_a, sa_k, sa_v, seq_b, sb_k, sb_v, seq_c, sc_k, sc_v)

# ── 7. Subscript inside pair loop with BigInt enumerate counter ───────────────
sub_xs = [100, 200, 300]
sub_total = 0
for sub_k, sub_v in enumerate(sub_xs):
    sub_total += sub_xs[sub_k]
print("sub_ok", sub_total, sub_k, sub_v)

try:
    sub_oob_total = 0
    for oob_k, oob_v in enumerate(sub_xs, start=10**30):
        sub_oob_total += sub_xs[oob_k]
except IndexError as e:
    print("sub_bigint_oob", type(e).__name__, ns["oob_k"], ns["oob_v"], ns["sub_oob_total"])

# ── 8. sys.settrace bypasses guarded copies cleanly ───────────────────────────
trace_hits = 0


def count_tracer(frame, event, arg):
    global trace_hits
    if event == "line" and frame.f_code.co_name == "<module>":
        trace_hits += 1
    return count_tracer


sys.settrace(count_tracer)
sys._getframe().f_trace = count_tracer
tr_total = 0
for tr_k, tr_v in enumerate([10, 20, 30]):
    tr_total += tr_k + tr_v
sys.settrace(None)
print("trace_enum", tr_total, tr_k, tr_v, trace_hits > 5)
