"""CPython 3.12.3 parity tests for PyRust v19 Wave 3 Unit F5:
- Generator yield/resume streamlining (fast_resumable == 2, skipped yield_dst write,
  frame_ptr checkout, GenDriving ZST restore, next/send direct drive)
- raise_as DeleteLocal / LoadExc / EndExcept fast lane
- Direct in-frame KeyError & single-probe exec_get_item
"""

import gc
import operator
import sys


# ---------------------------------------------------------------------------
# 1. Generator yield/resume streamlining
# ---------------------------------------------------------------------------

def gen_range(n):
    for i in range(n):
        yield i


def test_gen_for_and_next():
    total = 0
    for x in gen_range(10):
        total += x
    print("gen_for_sum:", total)

    g = gen_range(4)
    vals = []
    while True:
        v = next(g, "END")
        vals.append(v)
        if v == "END":
            break
    print("gen_next_default:", vals)

    g2 = gen_range(2)
    print("gen_next_plain:", next(g2), next(g2))
    try:
        next(g2)
    except StopIteration as e:
        print("gen_stop_args:", e.args, e.value)


def gen_echo():
    x = "init"
    for i in range(6):
        x = yield (i, x)
    return ("done", x)


def test_gen_send_and_alternating_none():
    # Crucial: alternating g.send(non_none) and next(g) must write sent value
    # on send(v) and yield None on next(g) (Insn::Yield writes Value::none()).
    g = gen_echo()
    try:
        g.send(123)
    except TypeError as e:
        print("send_just_started_err:", type(e).__name__)

    out = [g.send(None)]
    out.append(g.send("A"))
    out.append(next(g))
    out.append(g.send(99))
    out.append(next(g))
    send_bound = g.send
    out.append(send_bound("B"))
    try:
        send_bound("FINAL")
    except StopIteration as e:
        print("gen_echo_return:", e.value)
    print("gen_echo_out:", out)


def sub_gen():
    r1 = yield "sub1"
    r2 = yield ("sub2", r1)
    return ("sub_ret", r2)


def delegating_gen():
    # Mix plain yield BEFORE and AFTER yield from so fast_resumable must stay <= 1!
    a = yield "pre"
    res = yield from sub_gen()
    b = yield ("post", a, res)
    return ("deleg_done", b)


def test_yield_from_semantics():
    g = delegating_gen()
    seq = [next(g)]
    seq.append(g.send("sent_a"))
    seq.append(g.send("sent_r1"))
    seq.append(g.send("sent_r2"))
    try:
        g.send("sent_b")
    except StopIteration as e:
        print("yield_from_ret:", e.value)
    print("yield_from_seq:", seq)

    # yield from throw & close forwarding
    events = []

    def inner_catch():
        try:
            yield "in1"
            yield "in2"
        except ValueError as e:
            events.append(("inner_caught", str(e)))
            yield "after_catch"
        finally:
            events.append("inner_finally")

    def outer_deleg():
        yield "out0"
        yield from inner_catch()
        yield "out_end"

    g2 = outer_deleg()
    print("yf_throw_steps:", next(g2), next(g2), g2.throw(ValueError("boom")))
    g2.close()
    print("yf_events:", events)


def test_gen_throw_close_reentrant_and_giframe():
    log = []

    def g_cleanup():
        try:
            v = yield 1
            log.append(("got", v))
            yield 2
        except KeyError as e:
            log.append(("caught", e.args))
            yield 3
        finally:
            log.append("finally")

    g = g_cleanup()
    print("g_cleanup_1:", next(g))
    print("g_cleanup_throw:", g.throw(KeyError("k")))
    g.close()
    print("g_cleanup_log:", log)

    # gi_frame materialization mid-iteration clears fast_resumable and syncs
    # subsequent yields via vm_gen_drive_yield_sync_cold.
    def g_inspect(start):
        a = start
        yield a
        a += 5
        f_inside = sys._getframe(0)
        yield (a, f_inside.f_locals["a"])
        a += 5
        yield a

    gi = g_inspect(10)
    r1 = next(gi)
    fr1 = gi.gi_frame
    ln1 = fr1.f_lineno
    r2 = next(gi)
    ln2 = gi.gi_frame.f_lineno
    locals_after_r2 = dict(fr1.f_locals)
    r3 = next(gi)
    print(
        "gi_frame_inspect:",
        r1,
        r2,
        r3,
        ln2 > ln1,
        locals_after_r2["start"],
        locals_after_r2["a"],
    )

    # Re-entrant next/send raises ValueError
    def g_reentrant():
        yield next(holder[0])

    holder = [None]
    holder[0] = g_reentrant()
    try:
        next(holder[0])
    except ValueError as e:
        print("reentrant_err:", type(e).__name__, str(e))


def test_gen_with_consumer_user_iter_and_hooks():
    # Consumer holds a UserDefined iterator slot while driving a loop-bearing
    # generator, exercising parked_iter_cache / vm_gen_drive_restore_iter_cache.
    class CountIter:
        def __init__(self, n):
            self.i = 0
            self.n = n

        def __iter__(self):
            return self

        def __next__(self):
            if self.i >= self.n:
                raise StopIteration
            v = self.i
            self.i += 1
            return v

    acc = []
    for outer in CountIter(3):
        for inner in gen_range(3):
            acc.append((outer, inner))
    print("nested_user_iter_gen:", acc)

    # sys.settrace on generator
    trace_events = []

    def tracer(frame, event, arg):
        if frame.f_code.co_name == "gen_range" and event in ("call", "return"):
            trace_events.append((event, arg if event == "return" else None))
        return tracer

    sys.settrace(tracer)
    try:
        res = list(gen_range(3))
    finally:
        sys.settrace(None)
    print("trace_gen:", res, trace_events)

    # sys.monitoring on generator
    tool_id = 2
    mon_events = []
    sys.monitoring.use_tool_id(tool_id, "f5_gen_test")
    try:
        E = sys.monitoring.events
        sys.monitoring.register_callback(
            tool_id, E.PY_YIELD, lambda code, off, val: mon_events.append(("yield", val)) if code.co_name == "gen_range" else None
        )
        sys.monitoring.register_callback(
            tool_id, E.PY_RESUME, lambda code, off: mon_events.append(("resume",)) if code.co_name == "gen_range" else None
        )
        sys.monitoring.set_events(tool_id, E.PY_YIELD | E.PY_RESUME)
        out = [x for x in gen_range(3)]
    finally:
        sys.monitoring.set_events(tool_id, 0)
        sys.monitoring.free_tool_id(tool_id)
    print("mon_gen:", out, mon_events)


# ---------------------------------------------------------------------------
# 2. raise_as DeleteLocal / LoadExc / EndExcept fast lane
# ---------------------------------------------------------------------------

def test_raise_as_function_scope():
    # Basic loop + binding + cleanup
    msgs = []
    for i in range(4):
        try:
            raise ValueError(f"v{i}")
        except ValueError as e:
            msgs.append(e.args[0])
    print("raise_as_msgs:", msgs)

    # e must be unbound after except block even if bound before try
    e = "outer_value"
    try:
        raise ValueError("inner")
    except ValueError as e:
        inside = str(e)
    try:
        _ = e
        after = "STILL_BOUND"
    except UnboundLocalError:
        after = "UNBOUND"
    print("raise_as_cleanup:", inside, after)

    # Explicit `del e` inside except body + idempotent compiler cleanup
    try:
        raise ValueError("del_inside")
    except ValueError as e:
        got = str(e)
        del e
    try:
        _ = e
        after2 = "STILL_BOUND"
    except UnboundLocalError:
        after2 = "UNBOUND"
    print("raise_as_del_inside:", got, after2)

    # Nested except as + sys.exception() restoration across EndExcept
    sys_exc_log = []
    try:
        raise RuntimeError("outer")
    except RuntimeError as e1:
        sys_exc_log.append(("outer_before", str(sys.exception())))
        try:
            raise ValueError("inner")
        except ValueError as e2:
            sys_exc_log.append(("inner", str(sys.exception()), str(e2.__context__)))
        sys_exc_log.append(("outer_after", str(sys.exception())))
    sys_exc_log.append(("outside", sys.exception()))
    print("nested_except_sys_exc:", sys_exc_log)

    # Explicit `del` in function scope (bound & unbound)
    x = 42
    del x
    try:
        del x
    except UnboundLocalError:
        print("func_del_unbound:", True)


def test_raise_as_class_and_module_scope():
    # Class body (`FrameKind::Class`) must delete `e` from class namespace dict!
    class C:
        e = "class_initial"
        try:
            raise ValueError("in_class")
        except ValueError as e:
            captured = str(e)
        has_e_after = "e" in locals()

    print("class_scope_raise_as:", C.captured, C.has_e_after, hasattr(C, "e"))

    # Module scope (`FrameKind::Script`) via exec with explicit globals dict
    ns = {"e": "mod_initial"}
    exec(
        """
try:
    raise ValueError("in_module")
except ValueError as e:
    captured = str(e)
has_e_after = "e" in globals()
""",
        ns,
    )
    print("module_scope_raise_as:", ns["captured"], ns["has_e_after"], "e" in ns)


def test_raise_as_finalizer_and_hooks():
    # __del__ finalizer on exception (and payload) MUST fire immediately on except exit
    del_log = []

    class Payload:
        def __init__(self, tag):
            self.tag = tag

        def __del__(self):
            del_log.append(("del_payload", self.tag))

    class FinalizedError(Exception):
        def __del__(self):
            del_log.append(("del_exc", self.args[0]))

    def run_finalizer():
        try:
            raise FinalizedError("fin1", Payload("p1"))
        except FinalizedError as e:
            del_log.append(("inside", e.args[0]))
        del_log.append("after_except")

    run_finalizer()
    print("raise_as_finalizer:", del_log)

    # sys.settrace + sys.monitoring on raise_as
    trace_exc = []

    def tracer(frame, event, arg):
        if frame.f_code.co_name == "traced_raise_as" and event == "exception":
            trace_exc.append((arg[0].__name__, str(arg[1])))
        return tracer

    def traced_raise_as():
        try:
            raise ValueError("traced")
        except ValueError as e:
            return str(e)

    sys.settrace(tracer)
    try:
        r = traced_raise_as()
    finally:
        sys.settrace(None)
    print("traced_raise_as:", r, trace_exc)


# ---------------------------------------------------------------------------
# 3. Direct in-frame KeyError & single-probe exec_get_item
# ---------------------------------------------------------------------------

def test_keyerror_exact_dict_and_formatting():
    d = {1: "one", "a": "alpha", (1, 2): "pair", None: "none", b"k": "bytes"}
    # Hits including cross-type numeric/bool equality
    print("dict_hits:", d[1], d[True], d[1.0], d["a"], d[(1, 2)], d[None], d[b"k"])

    # Repeated in-frame KeyError misses with various pure keys
    missing_keys = [2, "missing", (3, 4), False, 3.5, b"no"]
    results = []
    expected_line = None
    for k in missing_keys:
        try:
            _ = d[k]
        except KeyError as e:
            ln = e.__traceback__.tb_lineno
            if expected_line is None:
                expected_line = ln
            results.append((type(e).__name__, e.args, str(e), repr(e), gc.is_tracked(e), ln == expected_line))
    print("keyerror_pure:", results)

    # operator.getitem (non-VM caller of exec_get_item)
    print("op_getitem_hit:", operator.getitem(d, "a"))
    try:
        operator.getitem(d, "nope")
    except KeyError as e:
        print("op_getitem_miss:", e.args, str(e))


def test_keyerror_unhashable_and_subclasses():
    d = {1: "a"}
    # Unhashable keys MUST raise TypeError, never KeyError!
    unhashables = [[], {}, set(), bytearray(b"x"), (1, [])]
    errs = []
    for bad in unhashables:
        try:
            _ = d[bad]
        except TypeError as e:
            errs.append(("TypeError", "unhashable" in str(e)))
        except KeyError:
            errs.append(("WRONG_KeyError", False))
    print("unhashable_errs:", errs)
    # In Python 3.12+, slice with hashable bounds IS hashable -> KeyError!
    try:
        _ = d[slice(1, 2)]
    except KeyError as e:
        print("slice_key_err:", type(e).__name__, e.args)

    # dict subclass with __missing__ MUST NOT take exact-dict KeyError shortcut
    class DefaultDictSub(dict):
        def __missing__(self, key):
            return ("missing", key)

    sub = DefaultDictSub({1: "hit"})
    print("subclass_missing:", sub[1], sub[2], sub["x"])

    # dict subclass overriding __getitem__
    class CustomGetItemDict(dict):
        def __getitem__(self, key):
            return ("custom", key, super().__getitem__(key))

    csub = CustomGetItemDict({"ok": 10})
    print("subclass_getitem_hit:", csub["ok"])

    # dict subclass calling super().__getitem__ inside an outer except handler:
    # must preserve unwound __getitem__ frame in traceback AND set __context__!
    def check_subclass_traceback():
        try:
            raise ValueError("outer_ctx")
        except ValueError:
            try:
                _ = csub["bad"]
            except KeyError as e:
                frames = []
                tb = e.__traceback__
                while tb is not None:
                    frames.append(tb.tb_frame.f_code.co_name)
                    tb = tb.tb_next
                return (e.args, type(e.__context__).__name__, frames)

    print("subclass_tb_context:", check_subclass_traceback())

    # Dynamic key in exact dict probed with int key must run custom __eq__
    eq_calls = []

    class MatchOne:
        def __hash__(self):
            return hash(1)

        def __eq__(self, other):
            eq_calls.append(other)
            return other == 1

    dyn_d = {MatchOne(): "matched"}
    print("dyn_dict_hit:", dyn_d[1], "eq_calls:", eq_calls)
    try:
        _ = dyn_d[2]
    except KeyError as e:
        print("dyn_dict_miss:", e.args)


def test_keyerror_hooks():
    d = {0: "zero"}
    mon_log = []
    tool_id = 3
    sys.monitoring.use_tool_id(tool_id, "f5_keyerror_test")
    try:
        E = sys.monitoring.events
        sys.monitoring.register_callback(
            tool_id,
            E.RAISE,
            lambda code, off, exc: mon_log.append(("RAISE", type(exc).__name__, exc.args))
            if code.co_name == "do_keyerror"
            else None,
        )
        sys.monitoring.register_callback(
            tool_id,
            E.EXCEPTION_HANDLED,
            lambda code, off, exc: mon_log.append(("HANDLED", type(exc).__name__, exc.args))
            if code.co_name == "do_keyerror"
            else None,
        )
        sys.monitoring.set_events(tool_id, E.RAISE | E.EXCEPTION_HANDLED)

        def do_keyerror():
            try:
                return d[99]
            except KeyError as e:
                return ("caught", e.args)

        res = do_keyerror()
    finally:
        sys.monitoring.set_events(tool_id, 0)
        sys.monitoring.free_tool_id(tool_id)
    print("keyerror_monitoring:", res, mon_log)


test_gen_for_and_next()
test_gen_send_and_alternating_none()
test_yield_from_semantics()
test_gen_throw_close_reentrant_and_giframe()
test_gen_with_consumer_user_iter_and_hooks()
test_raise_as_function_scope()
test_raise_as_class_and_module_scope()
test_raise_as_finalizer_and_hooks()
test_keyerror_exact_dict_and_formatting()
test_keyerror_unhashable_and_subclasses()
test_keyerror_hooks()
