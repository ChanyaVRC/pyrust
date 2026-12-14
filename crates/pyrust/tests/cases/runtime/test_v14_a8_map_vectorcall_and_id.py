"""Adversarial CPython 3.12.3 parity fixture for #4139 (v14 Wave 4 Unit A8):
- sum(map(fast_builtin, seq)) / list(map(fast_builtin, seq)) / tuple(map(...))
  hoisted 1-arg BuiltinFastDispatchFn vectorcall
- id() PyValueRef zero-clone argument binding
"""

import sys


def expect_err(fn, exc_type):
    try:
        fn()
    except exc_type as e:
        return f"{type(e).__name__}: {e}"
    raise AssertionError(f"expected {exc_type.__name__}")


# ── 1. Basic sum/list/tuple over map(fast_builtin, seq) ──────────────────────
class CustomAbs:
    def __init__(self, v):
        self.v = v

    def __abs__(self):
        return self.v


class CustomLen:
    def __init__(self, n):
        self.n = n

    def __len__(self):
        return self.n


print("sum-list-int:", sum(map(abs, [-1, -2, 3, -4, 0])))
print("sum-tuple-int:", sum(map(abs, (-1, -2, 3, -4, 0))))
print("sum-range:", sum(map(abs, range(-50, 50))))
print("sum-range-negstep:", sum(map(abs, range(20, -20, -3))))
print("sum-float-bool:", sum(map(abs, [-1.5, True, False, -2.5, -0.0])))
print("sum-bigint:", sum(map(abs, [-(1 << 63), -(1 << 100), 5])))
print("sum-custom-abs:", sum(map(abs, [-1, CustomAbs(10), -2, CustomAbs(20)])))
print("sum-empty:", sum(map(abs, [])), sum(map(abs, ())), sum(map(abs, range(0))))

print("list-abs-list:", list(map(abs, [-1, -2.5, True, False, -(1 << 70), CustomAbs(7)])))
print("tuple-abs-tuple:", tuple(map(abs, (-1, -2.5, True, CustomAbs(9)))))
print("list-abs-range:", list(map(abs, range(-4, 5))))
print("list-len-list:", list(map(len, ["", "a", "hello", [1, 2], (3, 4, 5), CustomLen(42)])))
print("tuple-len-tuple:", tuple(map(len, ("", "xy", [1], CustomLen(11)))))
print("list-empty:", list(map(len, [])), tuple(map(len, ())))

# Other unguarded NativeIterFrame sources: str, bytes, bytearray, reversed
print("sum-ord-str:", sum(map(ord, "hello")))
print("list-ord-unicode:", list(map(ord, "a\u00e9\u2603")))
print("sum-abs-bytes:", sum(map(abs, b"\x01\x02\x03\x04")))
print("list-abs-bytearray:", list(map(abs, bytearray(b"\x05\x06\x07"))))
print("list-abs-reversed:", list(map(abs, reversed([-1, -2, -3, -4]))))

# Partially consumed and already-exhausted map iterators
m_part = map(abs, [-1, -2, -3, -4])
print("part-first:", next(m_part))
print("part-sum:", sum(m_part))
print("part-after:", list(m_part), sum(m_part))

m_part_t = map(len, ("a", "bb", "ccc", "dddd"))
print("part-t-first:", next(m_part_t))
print("part-t-list:", list(m_part_t))
print("part-t-after:", list(m_part_t))


# ── 2. Mid-iteration TypeError preserves exact CPython map position ──────────
m_err_list = map(abs, [-1, -2, "bad", -4, -5])
print("err-sum-list:", expect_err(lambda: sum(m_err_list), TypeError))
print("err-sum-list-rem:", list(m_err_list))

m_err_list2 = map(abs, [-1, "bad", -3, -4])
print("err-list-list:", expect_err(lambda: list(m_err_list2), TypeError))
print("err-list-list-rem:", list(m_err_list2))

m_err_tuple = map(abs, (-1, "bad", -3, -4))
print("err-sum-tuple:", expect_err(lambda: sum(m_err_tuple), TypeError))
print("err-sum-tuple-rem:", list(m_err_tuple))

m_err_len = map(len, ["ab", 123, "wxyz", "q"])
print("err-len-list:", expect_err(lambda: list(m_err_len), TypeError))
print("err-len-list-rem:", list(m_err_len))

m_err_len_t = map(len, ("ab", 123, "wxyz"))
print("err-len-tuple:", expect_err(lambda: tuple(m_err_len_t), TypeError))
print("err-len-tuple-rem:", list(m_err_len_t))


# ── 3. StopIteration from callable terminates cleanly without latching done ──
class StopAbs:
    def __abs__(self):
        raise StopIteration("stop-here")


m_stop_sum = map(abs, [-1, -2, StopAbs(), -10, -20])
print("stop-sum:", sum(m_stop_sum))
print("stop-sum-rem:", list(m_stop_sum))

m_stop_list = map(abs, [-1, StopAbs(), -7, -8])
print("stop-list:", list(m_stop_list))
print("stop-list-rem:", list(m_stop_list))

m_stop_tuple = map(abs, (-2, StopAbs(), -9))
print("stop-tuple:", list(m_stop_tuple))
print("stop-tuple-rem:", list(m_stop_tuple))


# StopIteration raised by sum()'s accumulator (__add__) MUST propagate!
class StopAdder:
    def __init__(self, total=0):
        self.total = total

    def __add__(self, other):
        if other == 3:
            raise StopIteration("from-add")
        return StopAdder(self.total + other)


m_add_stop = map(abs, [-1, -2, -3, -4])
print("stop-from-add:", expect_err(lambda: sum(m_add_stop, StopAdder()), StopIteration))
print("stop-from-add-rem:", list(m_add_stop))


# ── 4. Re-entrant map callables and live backing list mutation ───────────────
reent_log = []


class ReentrantAbs:
    def __init__(self, target_ref, mode):
        self.target_ref = target_ref
        self.mode = mode

    def __abs__(self):
        m = self.target_ref[0]
        if self.mode == "next":
            stolen = next(m)
            reent_log.append(("stole", stolen))
            return 100 + stolen
        if self.mode == "drain":
            rest = list(m)
            reent_log.append(("drained", rest))
            return 500
        return 0


ref = [None]
m_re_sum = map(abs, [-1, ReentrantAbs(ref, "next"), -2, -3, -4])
ref[0] = m_re_sum
print("reent-sum-list:", sum(m_re_sum), reent_log, list(m_re_sum))

reent_log.clear()
ref = [None]
m_re_list = map(abs, [-1, ReentrantAbs(ref, "next"), -2, -3, -4])
ref[0] = m_re_list
print("reent-list-list:", list(m_re_list), reent_log, list(m_re_list))

reent_log.clear()
ref = [None]
m_re_tuple = map(abs, (-1, ReentrantAbs(ref, "next"), -2, -3))
ref[0] = m_re_tuple
print("reent-list-tuple:", list(m_re_tuple), reent_log, list(m_re_tuple))

reent_log.clear()
ref = [None]
m_re_drain = map(abs, [-1, ReentrantAbs(ref, "drain"), -2, -3])
ref[0] = m_re_drain
print("reent-drain:", list(m_re_drain), reent_log, list(m_re_drain))


# Live mutation of backing list during fast builtin call
class MutatingAbs:
    def __init__(self, lst, action):
        self.lst = lst
        self.action = action

    def __abs__(self):
        if self.action == "append":
            self.lst.append(-50)
        elif self.action == "clear":
            self.lst.clear()
        return 10


mut_xs = [-1, None, -2]
mut_xs[1] = MutatingAbs(mut_xs, "append")
print("mut-append:", list(map(abs, mut_xs)))

mut_xs2 = [-1, None, -2, -3]
mut_xs2[1] = MutatingAbs(mut_xs2, "clear")
print("mut-clear:", list(map(abs, mut_xs2)))

# Re-entrant eval("next(m)") inside map(eval, ...)
eval_m = None
eval_m = map(eval, ["1", "next(eval_m) + 10", "5", "7"])
print("reent-eval:", list(eval_m))


# Re-entrant custom sum start (__add__ calls next(m))
class ReentrantAdder:
    def __init__(self, total, m_ref):
        self.total = total
        self.m_ref = m_ref

    def __add__(self, other):
        extra = 0
        if other == 2:
            extra = next(self.m_ref[0]) * 10
        return ReentrantAdder(self.total + other + extra, self.m_ref)


add_ref = [None]
m_add_re = map(abs, [-1, -2, -3, -4])
add_ref[0] = m_add_re
res_adder = sum(m_add_re, ReentrantAdder(0, add_ref))
print("reent-adder:", res_adder.total, list(m_add_re))


# ── 5. sys.setprofile / sys.settrace parity ──────────────────────────────────
prof_events = []


def profiler(frame, event, arg):
    if event in ("c_call", "c_return"):
        name = getattr(arg, "__name__", str(arg))
        if name in ("sum", "list"):
            prof_events.append((event, name))
    elif event in ("call", "return") and frame.f_code.co_name in ("__abs__", "__len__"):
        prof_events.append((event, frame.f_code.co_name))


sys.setprofile(profiler)
try:
    s_prof = sum(map(abs, [-1, CustomAbs(2), -3]))
    l_prof = list(map(len, ["a", CustomLen(4), "bb"]))
finally:
    sys.setprofile(None)
print("prof-before:", s_prof, l_prof, prof_events)

# Arming sys.setprofile MID-LOOP inside __abs__
prof_events.clear()


class ArmProfilerAbs:
    def __abs__(self):
        sys.setprofile(profiler)
        return 99


try:
    s_mid = sum(map(abs, [-1, ArmProfilerAbs(), CustomAbs(2), -3]))
finally:
    sys.setprofile(None)
print("prof-mid-sum:", s_mid, prof_events)

prof_events.clear()
try:
    l_mid = list(map(abs, [-1, ArmProfilerAbs(), CustomAbs(2), -3]))
finally:
    sys.setprofile(None)
print("prof-mid-list:", l_mid, prof_events)

# sys.settrace armed during map(abs, ...)
trace_calls = []


def tracer(frame, event, arg):
    if event == "call" and frame.f_code.co_name == "__abs__":
        trace_calls.append(frame.f_code.co_name)
    return tracer


sys.settrace(tracer)
try:
    s_tr = sum(map(abs, [-1, CustomAbs(5), -2, CustomAbs(6)]))
finally:
    sys.settrace(None)
print("trace-sum:", s_tr, trace_calls)


# ── 6. Multi-arg map and non-fast callables unaffected ───────────────────────
print("multi-pow-list:", list(map(pow, [2, 3, 4], [3, 2, 1])))
print("multi-pow-sum:", sum(map(pow, [2, 3, 4], [3, 2, 1])))
print("lambda-list:", list(map(lambda x: x * 3, [1, 2, 3])))
print("lambda-sum:", sum(map(lambda x: x * 3, [1, 2, 3])))


# ── 7. id() PyValueRef + audit hook parity ───────────────────────────────────
class Box:
    pass


objs = [0, 1, -1, 1 << 100, 3.14, True, False, None, "abc", "longer_string_value", b"xy", [1], (2,), {3: 4}, {5}, Box(), Box]
ids = [id(o) for o in objs]
assert all(isinstance(v, int) for v in ids)
for o, iv in zip(objs, ids):
    assert id(o) == iv
a_box, b_box = Box(), Box()
assert id(a_box) != id(b_box)
a_lst, b_lst = [1, 2], [1, 2]
assert id(a_lst) != id(b_lst)
print("id-arity-0:", expect_err(lambda: id(), TypeError))
print("id-arity-2:", expect_err(lambda: id(1, 2), TypeError))
print("id-kw:", expect_err(lambda: id(obj=1), TypeError))

audit_seen = []
audit_enabled = True


def audit_hook(event, args):
    if audit_enabled and event == "builtins.id":
        audit_seen.append((event, len(args), isinstance(args[0], int), args[0]))


sys.addaudithook(audit_hook)
try:
    probe_obj = Box()
    got_id = id(probe_obj)
    got_int_id = id(123456)
    m_id_ids = list(map(id, [probe_obj, 123456]))
finally:
    audit_enabled = False

assert len(audit_seen) == 4
assert audit_seen[0][:3] == ("builtins.id", 1, True) and audit_seen[0][3] == got_id
assert audit_seen[1][:3] == ("builtins.id", 1, True) and audit_seen[1][3] == got_int_id
assert audit_seen[2][3] == got_id and audit_seen[3][3] == got_int_id
assert m_id_ids == [got_id, got_int_id]
print("id-audit-ok:", len(audit_seen), m_id_ids == [got_id, got_int_id])
