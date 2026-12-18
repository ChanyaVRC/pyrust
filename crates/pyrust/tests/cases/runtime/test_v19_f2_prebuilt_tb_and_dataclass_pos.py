"""CPython 3.12.3 parity tests for PyRust v19 Wave 1 Unit F2 (#4225):
1. In-place run-length DeferredTraceback prepend on same-frame `raise e`
2. @dataclass NativeInitPlan::run_positional & positional register-window fast path
"""

import dataclasses
from dataclasses import InitVar, dataclass, field
import sys
import traceback


def tb_nodes(tb):
    out = []
    while tb is not None:
        out.append(tb)
        tb = tb.tb_next
    return out


# =============================================================================
# Part 1: In-place run-length DeferredTraceback prepend (`raise e`)
# =============================================================================

# 1.1 Repeated same-frame `raise e` loop: exact length, distinct nodes,
# shared frame, exact line numbers, int tb_lasti.
def test_tb_same_frame_loop():
    e = ValueError("loop")
    line_raise = None
    for i in range(5):
        try:
            if line_raise is None:
                line_raise = sys._getframe().f_lineno + 1
            raise e
        except ValueError:
            pass
    nodes = tb_nodes(e.__traceback__)
    assert len(nodes) == 5, len(nodes)
    assert len({id(n) for n in nodes}) == 5
    cur_frame = sys._getframe()
    assert all(n.tb_frame is cur_frame for n in nodes)
    assert [n.tb_lineno for n in nodes] == [line_raise] * 5
    assert all(isinstance(n.tb_lasti, int) for n in nodes)
    print("tb_same_frame_loop ok")


# 1.2 Spare-placeholder detachment: unrelated catches in the same frame MUST
# NOT overwrite `e.__traceback__` (both after 1 catch and after 2+ catches).
def test_tb_spare_detachment():
    e = ValueError("keep")
    l1 = sys._getframe().f_lineno + 2
    try:
        raise e
    except ValueError:
        pass
    l2 = sys._getframe().f_lineno + 2
    try:
        raise e
    except ValueError:
        pass
    lk = sys._getframe().f_lineno + 2
    try:
        raise KeyError("other")
    except KeyError as k:
        k_saved = k
    for _ in range(10):
        try:
            raise RuntimeError("noise")
        except RuntimeError:
            pass

    e_nodes = tb_nodes(e.__traceback__)
    k_nodes = tb_nodes(k_saved.__traceback__)
    assert [n.tb_lineno for n in e_nodes] == [l2, l1], [n.tb_lineno for n in e_nodes]
    assert len({id(n) for n in e_nodes}) == 2
    assert [n.tb_lineno for n in k_nodes] == [lk], [n.tb_lineno for n in k_nodes]
    assert e_nodes[0] is not k_nodes[0]
    assert e_nodes[1] is not k_nodes[0]
    print("tb_spare_detachment ok")


# 1.3 Materializing `tb1 = e.__traceback__` BEFORE re-raising `e` MUST preserve
# `tb1` identity as `tb_next`.
def test_tb_materialize_then_reraise_identity():
    e = ValueError("mat")
    l1 = sys._getframe().f_lineno + 2
    try:
        raise e
    except ValueError:
        tb1 = e.__traceback__

    l2 = sys._getframe().f_lineno + 2
    try:
        raise e
    except ValueError:
        tb2 = e.__traceback__
    assert tb2 is not tb1
    assert tb2.tb_next is tb1
    assert [n.tb_lineno for n in tb_nodes(tb2)] == [l2, l1]

    # Now re-raise 4 more times without materializing between iterations:
    l3 = sys._getframe().f_lineno + 3
    for _ in range(4):
        try:
            raise e
        except ValueError:
            pass
    nodes = tb_nodes(e.__traceback__)
    assert len(nodes) == 6, len(nodes)
    assert [n.tb_lineno for n in nodes] == [l3, l3, l3, l3, l2, l1]
    assert nodes[4] is tb2
    assert nodes[5] is tb1
    assert len({id(n) for n in nodes}) == 6
    print("tb_materialize_identity ok")


# 1.4 Re-raising `e` from two different lines in the same function AND from a
# different function + recursive frames preserves exact order and frames.
def _helper_raise(exc):
    raise exc


def _helper_catch_and_reraise(exc):
    try:
        raise exc
    except ValueError:
        pass


def _recursive_raise(exc, depth):
    try:
        raise exc
    except ValueError:
        pass
    if depth > 0:
        _recursive_raise(exc, depth - 1)
    try:
        raise exc
    except ValueError:
        pass


def test_tb_mixed_lines_and_frames():
    e = ValueError("mixed")
    expected_lines = []
    for i in range(6):
        if i % 2 == 0:
            ln = sys._getframe().f_lineno + 2
            try:
                raise e
            except ValueError:
                pass
            expected_lines.append(ln)
        else:
            ln = sys._getframe().f_lineno + 2
            try:
                raise e
            except ValueError:
                pass
            expected_lines.append(ln)

    nodes = tb_nodes(e.__traceback__)
    assert [n.tb_lineno for n in nodes] == list(reversed(expected_lines))
    assert len({id(n) for n in nodes}) == 6
    cur_frame = sys._getframe()
    assert all(n.tb_frame is cur_frame for n in nodes)

    # Cross-function raise + same-frame run-length after cross-function
    e2 = ValueError("cross")
    try:
        _helper_raise(e2)
    except ValueError:
        pass
    l_after = sys._getframe().f_lineno + 3
    for _ in range(3):
        try:
            raise e2
        except ValueError:
            pass
    nodes2 = tb_nodes(e2.__traceback__)
    assert len(nodes2) == 5, len(nodes2)
    assert [n.tb_frame.f_code.co_name for n in nodes2] == [
        "test_tb_mixed_lines_and_frames",
        "test_tb_mixed_lines_and_frames",
        "test_tb_mixed_lines_and_frames",
        "test_tb_mixed_lines_and_frames",
        "_helper_raise",
    ]
    assert [n.tb_lineno for n in nodes2[:3]] == [l_after, l_after, l_after]

    # Separate helper frame followed by same-frame loop
    e3 = ValueError("separate")
    _helper_catch_and_reraise(e3)
    for _ in range(3):
        try:
            raise e3
        except ValueError:
            pass
    nodes3 = tb_nodes(e3.__traceback__)
    assert [n.tb_frame.f_code.co_name for n in nodes3] == [
        "test_tb_mixed_lines_and_frames",
        "test_tb_mixed_lines_and_frames",
        "test_tb_mixed_lines_and_frames",
        "_helper_catch_and_reraise",
    ]

    # Recursive calls (different activations of the same function!)
    e4 = ValueError("rec")
    _recursive_raise(e4, 2)
    nodes4 = tb_nodes(e4.__traceback__)
    assert len(nodes4) == 6
    assert [n.tb_frame.f_code.co_name for n in nodes4] == ["_recursive_raise"] * 6
    # Distinct activations must have distinct frame locals for `depth`
    depths = [n.tb_frame.f_locals["depth"] for n in nodes4]
    assert depths == [2, 1, 0, 0, 1, 2], depths
    print("tb_mixed_lines_and_frames ok")


# 1.5 `with_traceback(None)` reset + 200,000-iteration O(1) memory & clean drop
def test_tb_reset_and_200k_drop():
    e = ValueError("reset")
    for _ in range(5):
        try:
            raise e
        except ValueError:
            pass
    assert len(tb_nodes(e.__traceback__)) == 5
    e.with_traceback(None)
    assert e.__traceback__ is None
    try:
        raise e
    except ValueError:
        pass
    assert len(tb_nodes(e.__traceback__)) == 1

    # 200,000-iteration uninspected loop: must drop cleanly with O(1) memory
    # and zero stack overflow.
    big = ValueError("big")
    for _ in range(200_000):
        try:
            raise big
        except ValueError:
            pass
    del big
    print("tb_reset_and_200k_drop ok")


# 1.6 Escaped exception materialized after function exit + format_exception carets
def _make_escaped_exc():
    local_tag = "captured_local"
    e = ValueError("escaped")
    for _ in range(3):
        try:
            raise e
        except ValueError:
            pass
    return e, local_tag


def test_tb_escaped_and_context():
    e, tag = _make_escaped_exc()
    nodes = tb_nodes(e.__traceback__)
    assert len(nodes) == 3
    assert len({id(n) for n in nodes}) == 3
    assert all(n.tb_frame is nodes[0].tb_frame for n in nodes)
    assert nodes[0].tb_frame.f_locals["local_tag"] == tag
    formatted = "".join(traceback.format_exception(type(e), e, e.__traceback__))
    assert formatted.count("raise e") == 3, formatted

    # Re-raising inside an except handler preserves __context__
    e_ctx = ValueError("inner")
    try:
        raise KeyError("outer")
    except KeyError as outer:
        for _ in range(3):
            try:
                raise e_ctx
            except ValueError:
                pass
        assert e_ctx.__context__ is outer
    assert len(tb_nodes(e_ctx.__traceback__)) == 3
    print("tb_escaped_and_context ok")


# =============================================================================
# Part 2: @dataclass NativeInitPlan::run_positional & positional fast path
# =============================================================================

@dataclass
class Point3:
    x: int
    y: int
    z: int


@dataclass
class WithDefaults:
    a: int
    b: int = 10
    c: str = "hi"


@dataclass
class WithFactory:
    x: int
    items: list = field(default_factory=list)


@dataclass(frozen=True)
class FrozenPoint:
    x: int
    y: int = 5


@dataclass(slots=True)
class SlottedPoint:
    x: int
    y: int = 7
    tag: str = field(default="fixed", init=False)


@dataclass(frozen=True, slots=True)
class FrozenSlotted:
    a: int
    b: int = 2


def caller_lineno():
    f = sys._getframe(1)
    while f is not None and f.f_code.co_name in ("__init__", "__post_init__", "<lambda>"):
        f = f.f_back
    return f.f_lineno


@dataclass
class WithPostInit:
    x: int
    y: int
    total: int = field(init=False)
    caller_line: int = field(init=False)

    def __post_init__(self):
        self.total = self.x + self.y
        self.caller_line = caller_lineno()


@dataclass
class WithInitVar:
    x: int
    scale: InitVar[int] = 2
    scaled: int = field(init=False)

    def __post_init__(self, scale):
        self.scaled = self.x * scale


@dataclass(kw_only=True)
class KwOnlyRequired:
    x: int
    y: int = 3


@dataclass
class KwOnlyOptional:
    x: int
    y: int = field(default=99, kw_only=True)


def test_dataclass_positional_semantics():
    # Plain 3-field dataclass in hot loop
    acc = 0
    for i in range(100):
        p = Point3(i, i + 1, i + 2)
        acc += p.x + p.y + p.z
    assert acc == sum(3 * i + 3 for i in range(100))

    # Defaults (partial and full)
    for i in range(20):
        d1 = WithDefaults(i)
        d2 = WithDefaults(i, i + 1)
        d3 = WithDefaults(i, i + 1, "ok")
        assert (d1.a, d1.b, d1.c) == (i, 10, "hi")
        assert (d2.a, d2.b, d2.c) == (i, i + 1, "hi")
        assert (d3.a, d3.b, d3.c) == (i, i + 1, "ok")

    # default_factory creates distinct lists and sees exact call-site line
    f1 = WithFactory(1)
    f2 = WithFactory(2)
    f1.items.append(42)
    assert f1.items == [42] and f2.items == []
    assert WithFactory(3, [9]).items == [9]

    @dataclass
    class FactoryLineCheck:
        line: int = field(default_factory=lambda: caller_lineno())

    _ = FactoryLineCheck()
    expected_fac_line = sys._getframe().f_lineno + 1
    flc = FactoryLineCheck()
    assert flc.line == expected_fac_line, (flc.line, expected_fac_line)

    # frozen=True
    for i in range(20):
        fp = FrozenPoint(i)
        assert (fp.x, fp.y) == (i, 5)
    try:
        fp.x = 123
        assert False, "expected FrozenInstanceError"
    except dataclasses.FrozenInstanceError:
        pass

    # slots=True (including init=False with default) & frozen+slots
    for i in range(20):
        sp = SlottedPoint(i)
        assert (sp.x, sp.y, sp.tag) == (i, 7, "fixed")
        assert not hasattr(sp, "__dict__")
        fs = FrozenSlotted(i, i + 3)
        assert (fs.a, fs.b) == (i, i + 3)
    try:
        fs.a = 0
        assert False, "expected FrozenInstanceError"
    except dataclasses.FrozenInstanceError:
        pass

    # __post_init__ sees exact caller f_lineno
    _ = WithPostInit(1, 2)
    expected_pi_line = sys._getframe().f_lineno + 1
    wpi = WithPostInit(3, 4)
    assert wpi.total == 7
    assert wpi.caller_line == expected_pi_line, (wpi.caller_line, expected_pi_line)

    # InitVar
    for i in range(10):
        wiv1 = WithInitVar(i)
        wiv2 = WithInitVar(i, 5)
        assert wiv1.scaled == i * 2
        assert wiv2.scaled == i * 5
        assert "scale" not in wiv1.__dict__
        assert "scale" not in wiv2.__dict__

    # kw_only=True
    for i in range(10):
        ko = KwOnlyOptional(i)
        assert (ko.x, ko.y) == (i, 99)
    try:
        KwOnlyRequired()
        assert False, "expected TypeError"
    except TypeError:
        pass
    try:
        KwOnlyRequired(1)
        assert False, "expected TypeError"
    except TypeError:
        pass
    assert KwOnlyRequired(x=5).x == 5

    # Wrong arity TypeError + __del__ count parity
    del_count = 0

    @dataclass
    class WithDel:
        x: int
        y: int

        def __del__(self):
            nonlocal del_count
            del_count += 1

    # Warm the fast path
    for _ in range(5):
        obj = WithDel(1, 2)
        del obj
    assert del_count == 5
    try:
        WithDel(1)
        assert False, "expected TypeError"
    except TypeError:
        pass
    try:
        WithDel(1, 2, 3)
        assert False, "expected TypeError"
    except TypeError:
        pass
    assert del_count == 7, del_count

    # Class mutation after warming invalidates cache cleanly
    @dataclass
    class MutDC:
        x: int
        y: int

    for i in range(5):
        assert MutDC(i, i + 1).x == i
    set_log = []

    def custom_setattr(self, name, val):
        set_log.append((name, val))
        object.__setattr__(self, name, val)

    MutDC.__setattr__ = custom_setattr
    m = MutDC(10, 20)
    assert (m.x, m.y) == (10, 20)
    assert set_log == [("x", 10), ("y", 20)], set_log

    # Subclass inheriting dataclass __init__
    class PlainSub(Point3):
        pass

    for i in range(10):
        ps = PlainSub(i, 1, 2)
        assert isinstance(ps, PlainSub) and (ps.x, ps.y, ps.z) == (i, 1, 2)

    print("dataclass_positional_semantics ok")


def test_dataclass_hooks():
    # Warm Point3 first
    for i in range(10):
        _ = Point3(i, 1, 2)

    # sys.setprofile must observe Point3 construction without breaking
    prof_events = []

    def prof(frame, event, arg):
        prof_events.append(event)

    sys.setprofile(prof)
    try:
        p = Point3(1, 2, 3)
        assert (p.x, p.y, p.z) == (1, 2, 3)
    finally:
        sys.setprofile(None)
    assert len(prof_events) > 0

    # sys.settrace must preserve behavior (run inside a callee frame so both
    # CPython and PyRust fire local line events under VM_HOOK_TRACE).
    trace_lines = []

    def tracer(frame, event, arg):
        if event == "line":
            trace_lines.append(frame.f_lineno)
        return tracer

    def _make_under_trace():
        return Point3(4, 5, 6)

    sys.settrace(tracer)
    try:
        p2 = _make_under_trace()
        assert (p2.x, p2.y, p2.z) == (4, 5, 6)
    finally:
        sys.settrace(None)
    assert len(trace_lines) > 0

    # sys.monitoring must preserve behavior
    tool_id = 4
    mon_calls = []
    sys.monitoring.use_tool_id(tool_id, "v19_f2_test")
    sys.monitoring.register_callback(
        tool_id,
        sys.monitoring.events.CALL,
        lambda code, offset, callable_obj, arg0: mon_calls.append(callable_obj),
    )
    sys.monitoring.set_events(tool_id, sys.monitoring.events.CALL)
    try:
        p3 = Point3(7, 8, 9)
        assert (p3.x, p3.y, p3.z) == (7, 8, 9)
    finally:
        sys.monitoring.set_events(tool_id, 0)
        sys.monitoring.register_callback(tool_id, sys.monitoring.events.CALL, None)
        sys.monitoring.free_tool_id(tool_id)
    assert Point3 in mon_calls
    print("dataclass_hooks ok")


test_tb_same_frame_loop()
test_tb_spare_detachment()
test_tb_materialize_then_reraise_identity()
test_tb_mixed_lines_and_frames()
test_tb_reset_and_200k_drop()
test_tb_escaped_and_context()
test_dataclass_positional_semantics()
test_dataclass_hooks()
print("ALL_V19_F2_CHECKS_PASSED")
