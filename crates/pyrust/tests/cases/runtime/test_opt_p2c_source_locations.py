# Phase 2C (#4184): Direct BytecodeStream / SourceLocs tracking parity tests.
# Verifies traceback line numbers, PEP 657 carets, co_lines(), co_positions(),
# sys.settrace line sequences, and sys.monitoring LINE events across all
# bytecode optimizer transforms (PRE, LICM, loop inversion, backedge threading,
# cmpjump fusion, not-invert, cross-jump, exit-inline, and int-loop versioning).

import sys
import traceback


def trace_calls(fn, *args):
    base = fn.__code__.co_firstlineno
    events = []

    def tracer(frame, event, arg):
        if frame.f_code is fn.__code__ and event in ("call", "line", "return", "exception"):
            events.append((event, frame.f_lineno - base))
        return tracer

    sys.settrace(tracer)
    try:
        res = fn(*args)
    finally:
        sys.settrace(None)
    return res, events


def format_caret_tail(fn, *args):
    base = fn.__code__.co_firstlineno
    try:
        fn(*args)
    except Exception as exc:
        tb = exc.__traceback__
        target_tb = None
        while tb is not None:
            if tb.tb_frame.f_code.co_name == fn.__name__:
                target_tb = tb
            tb = tb.tb_next
        assert target_tb is not None
        frame_line = target_tb.tb_lineno - base
        lines = traceback.format_exception(type(exc), exc, exc.__traceback__)
        # Extract the source line + optional caret/tilde line for `fn`'s frame.
        text = "".join(lines).splitlines()
        marker = f", in {fn.__name__}"
        caret = ""
        for idx, line in enumerate(text):
            if marker in line and idx + 2 < len(text):
                cand = text[idx + 2]
                stripped = cand.strip()
                if stripped and set(stripped) <= {"^", "~"}:
                    caret = cand
        return type(exc).__name__, frame_line, caret
    raise AssertionError("expected exception")


def format_exc_line(fn, *args):
    exc_name, frame_line, _ = format_caret_tail(fn, *args)
    return exc_name, frame_line


# 1. S10 regression: PRE diamond + trailing raising BinOp preserves exact caret & trace
def pre_diamond_and_raise(flag, bad):
    a = 10
    b = 20
    if flag:
        x = a + b
    else:
        x = 5
    z = a + b
    return bad + z


print("pre_true_trace:", trace_calls(pre_diamond_and_raise, True, 1))
print("pre_false_trace:", trace_calls(pre_diamond_and_raise, False, 1))
print("pre_raise_true:", format_caret_tail(pre_diamond_and_raise, True, "bad"))
print("pre_raise_false:", format_caret_tail(pre_diamond_and_raise, False, "bad"))


# 2. LICM loop: hoisted constant must NOT fire interior line on zero-trip or before header
def licm_loop(n):
    i = 0
    total = 0
    while i < n:
        c = 123456
        total += c + i
        i += 1
    return total


print("licm_zero:", trace_calls(licm_loop, 0))
print("licm_two:", trace_calls(licm_loop, 2))


# 3. Loop inversion: iteration-2 raising comparison keeps header line and caret
class BoomAfterOne:
    def __init__(self):
        self.calls = 0

    def __gt__(self, other):
        self.calls += 1
        if self.calls >= 2:
            raise ValueError("iter2 boom")
        return True


def inverted_while_raise(limit):
    i = 0
    while i < limit:
        i += 1
    return i


print("inv_raise:", format_exc_line(inverted_while_raise, BoomAfterOne()))


def inverted_while_body_binop_raise(n, bad):
    i = 0
    while i < n:
        if i == 1:
            return bad + i
        i += 1
    return 0


print("inv_body_caret:", format_caret_tail(inverted_while_body_binop_raise, 3, "x"))


# 4. Top-break and bottom-break `while True:` back-edge threading
def top_break_loop(n):
    i = 0
    acc = 0
    while True:
        if i >= n:
            break
        acc += i
        i += 1
    return acc


def bottom_break_loop(n):
    i = 0
    acc = 0
    while True:
        acc += i
        i += 1
        if i >= n:
            break
    return acc


print("top_break_vals:", top_break_loop(0), top_break_loop(5))
print("bottom_break_vals:", bottom_break_loop(5))


class EqBoomAfterOne:
    def __init__(self):
        self.calls = 0

    def __eq__(self, other):
        self.calls += 1
        if self.calls >= 2:
            raise RuntimeError("eq boom")
        return False


def top_break_raise(target):
    i = 0
    while True:
        if i == target:
            break
        i += 1
    return i


print("top_break_raise:", format_exc_line(top_break_raise, EqBoomAfterOne()))


# 5. Exit-inline & cross-jump: return line must fire on both branches, distinct raise lines stay distinct
def exit_inline_fn(cond):
    if cond:
        x = 10
    else:
        x = 20
    return x


print("exit_inline_true:", trace_calls(exit_inline_fn, True))
print("exit_inline_false:", trace_calls(exit_inline_fn, False))


def cross_jump_distinct_lines(cond, s):
    if cond:
        return s + 1
    else:
        return s + 1


print("cj_true:", format_caret_tail(cross_jump_distinct_lines, True, "a"))
print("cj_false:", format_caret_tail(cross_jump_distinct_lines, False, "a"))


# 6. `not` boolean jump caret + fused comparison caret
class BadBool:
    def __bool__(self):
        raise ValueError("bad bool")


def not_branch_fn():
    if not BadBool():
        return 1
    return 0


print("not_branch_raise:", format_exc_line(not_branch_fn))


# 7. Int-versioned `for` and `while` loops: trace + co_lines + co_positions
def int_for_sum(n):
    total = 0
    for i in range(n):
        total += i
    return total


print("int_for_sum_val:", int_for_sum(10))
print("int_for_sum_trace:", trace_calls(int_for_sum, 3))

# Semantic co_lines / co_positions invariants (bytecode-offset independent)
for fn in (pre_diamond_and_raise, licm_loop, top_break_loop, exit_inline_fn, int_for_sum):
    co = fn.__code__
    base = co.co_firstlineno
    line_set = sorted({ln - base for _, _, ln in co.co_lines() if ln is not None})
    pos_lines = {pos[0] - base for pos in co.co_positions() if pos[0] is not None}
    assert all(ln >= 0 for ln in line_set), (fn.__name__, line_set)
    assert set(line_set) == pos_lines, (fn.__name__, line_set, pos_lines)
    for ln, end_ln, col, end_col in co.co_positions():
        if col is not None and end_col is not None:
            assert 0 <= col <= end_col, (fn.__name__, ln, col, end_col)
print("co_lines_positions_ok: True")


# 8. sys.monitoring LINE events parity across loops & branches
def monitored_fn(flag, n):
    a = 3
    b = 4
    if flag:
        s = a + b
    else:
        s = 0
    t = a + b
    for i in range(n):
        s += i
    return s + t


mon_tool = sys.monitoring.DEBUGGER_ID
mon_lines = []
mon_base = monitored_fn.__code__.co_firstlineno


def on_line(code, lineno):
    if code is monitored_fn.__code__:
        mon_lines.append(lineno - mon_base)


sys.monitoring.use_tool_id(mon_tool, "p2c_test")
try:
    sys.monitoring.register_callback(mon_tool, sys.monitoring.events.LINE, on_line)
    sys.monitoring.set_local_events(mon_tool, monitored_fn.__code__, sys.monitoring.events.LINE)
    r1 = monitored_fn(True, 2)
    r2 = monitored_fn(False, 2)
finally:
    sys.monitoring.set_local_events(mon_tool, monitored_fn.__code__, 0)
    sys.monitoring.register_callback(mon_tool, sys.monitoring.events.LINE, None)
    sys.monitoring.free_tool_id(mon_tool)

print("monitoring:", r1, r2, mon_lines)


# 9. `elif` condition line attribution (single-line and multi-line elif)
def elif_trace_fn(x):
    if isinstance(x, int):
        return abs(x)
    elif isinstance(x, (str, bytes)):
        return len(x)
    elif (
        isinstance(x, (list, tuple))
    ):
        return 99
    return 0


print("elif_int:", trace_calls(elif_trace_fn, -5))
print("elif_str:", trace_calls(elif_trace_fn, "abc"))
print("elif_list:", trace_calls(elif_trace_fn, [1, 2]))
print("elif_none:", trace_calls(elif_trace_fn, None))
