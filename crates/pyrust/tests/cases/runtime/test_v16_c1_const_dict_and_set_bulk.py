"""CPython 3.12.3 parity tests for v16 Unit C1:
- Constant-string-key dict literals (`BuildConstKeyDict` + pre-hashed `PyDict` fast fill)
- `set(list)` / `frozenset(list)` bulk primitive prefix fill
"""

import dis
import gc
import io
import sys
import weakref
from contextlib import redirect_stdout
from decimal import Decimal
from fractions import Fraction


def test_const_key_dict_basic_and_sizes():
    # Empty dict stays untracked and works normally
    d0 = {}
    assert d0 == {}
    assert len(d0) == 0
    assert gc.is_tracked(d0) is False

    # 1..10 constant string keys (covering n <= 5 and n > 5 table sizing)
    d1 = {"a": 1}
    d2 = {"a": 1, "b": 2}
    d3 = {"a": 1, "b": 2, "c": 3}
    d5 = {"k1": 1, "k2": 2, "k3": 3, "k4": 4, "k5": 5}
    d6 = {"k1": 1, "k2": 2, "k3": 3, "k4": 4, "k5": 5, "k6": 6}
    d12 = {
        "k0": 0, "k1": 1, "k2": 2, "k3": 3, "k4": 4, "k5": 5,
        "k6": 6, "k7": 7, "k8": 8, "k9": 9, "k10": 10, "k11": 11,
    }
    assert list(d1.items()) == [("a", 1)]
    assert list(d2.items()) == [("a", 1), ("b", 2)]
    assert list(d3.items()) == [("a", 1), ("b", 2), ("c", 3)]
    assert list(d5.items()) == [(f"k{i}", i) for i in range(1, 6)]
    assert list(d6.items()) == [(f"k{i}", i) for i in range(1, 7)]
    assert list(d12.items()) == [(f"k{i}", i) for i in range(12)]

    # Empty string, Unicode, and long heap string keys
    du = {
        "": 0,
        "café": 1,
        "日本語キー": 2,
        "rocket_🚀_key": 3,
        "a_very_long_heap_allocated_string_key_exceeding_sso_limit_1234567890": 4,
    }
    assert du[""] == 0
    assert du["café"] == 1
    assert du["日本語キー"] == 2
    assert du["rocket_🚀_key"] == 3
    assert du["a_very_long_heap_allocated_string_key_exceeding_sso_limit_1234567890"] == 4
    assert list(du.keys()) == [
        "",
        "café",
        "日本語キー",
        "rocket_🚀_key",
        "a_very_long_heap_allocated_string_key_exceeding_sso_limit_1234567890",
    ]


def test_const_key_dict_duplicates_and_eval_order():
    events = []

    def rec(tag, val):
        events.append(tag)
        return val

    d = {"a": rec("first_a", 1), "b": rec("b", 2), "a": rec("second_a", 3)}
    assert events == ["first_a", "b", "second_a"]
    assert d == {"a": 3, "b": 2}
    # First-insertion key position preserved, last value wins
    assert list(d.keys()) == ["a", "b"]
    assert list(d.values()) == [3, 2]

    # Multiple duplicates, empty string, Unicode
    d_dup = {"": 1, "x": 2, "": 3, "日本語": 4, "x": 5, "日本語": 6, "": 7}
    assert list(d_dup.items()) == [("", 7), ("x", 5), ("日本語", 6)]

    # Exception mid-evaluation stops before later values
    events.clear()

    def boom():
        events.append("boom")
        raise ValueError("stop")

    try:
        _ = {"a": rec("ok", 1), "a": boom(), "b": rec("never", 2)}
        assert False, "expected ValueError"
    except ValueError as exc:
        assert str(exc) == "stop"
    assert events == ["ok", "boom"]


def test_const_key_dict_non_str_splat_and_over_255():
    # Non-str numeric/Object keys must keep full BuildDict semantics
    d_int_dup = {1: "a", 2: "b", 1: "c"}
    assert list(d_int_dup.items()) == [(1, "c"), (2, "b")]
    assert gc.is_tracked({1: 1, 2: 2}) is False
    assert gc.is_tracked({1: [], 2: 2}) is True
    assert gc.is_tracked({1: [], 1: 2}) is True

    d_int_bool = {1: "a", True: "b"}
    assert len(d_int_bool) == 1
    assert d_int_bool[1] == "b"
    assert type(next(iter(d_int_bool))) is int

    d_dec_int = {Decimal(1): "a", 1: "b"}
    assert len(d_dec_int) == 1
    assert d_dec_int[1] == "b"
    assert type(next(iter(d_dec_int))) is Decimal

    d_int_dec = {1: "a", Decimal(1): "b"}
    assert len(d_int_dec) == 1
    assert d_int_dec[Decimal(1)] == "b"
    assert type(next(iter(d_int_dec))) is int

    # Splat dict
    base = {"b": 2, "a": 99}
    d_splat = {"a": 1, **base, "c": 3}
    assert list(d_splat.items()) == [("a", 99), ("b", 2), ("c", 3)]

    # F-string key mixed with literal string key
    suffix = "2"
    d_fstr = {"a": 1, f"b{suffix}": 2}
    assert d_fstr == {"a": 1, "b2": 2}

    # >255 constant string keys (falls back to BuildDict cleanly)
    pairs = ", ".join(f'"k{i}": {i}' for i in range(260))
    ns = {}
    exec(f"big = {{{pairs}}}", ns)
    assert len(ns["big"]) == 260
    assert ns["big"]["k0"] == 0
    assert ns["big"]["k259"] == 259


def test_const_key_dict_gc_tracking_and_cycles():
    # Atomic values -> untracked
    assert gc.is_tracked({"a": 1}) is False
    assert gc.is_tracked({"a": 1, "b": "s", "c": 3.5, "d": True, "e": None}) is False
    assert gc.is_tracked({"a": b"bytes", "b": (), "c": 1 + 2j, "d": object()}) is False

    # Container values -> tracked
    assert gc.is_tracked({"a": []}) is True
    assert gc.is_tracked({"a": 1, "b": []}) is True
    assert gc.is_tracked({"a": {}}) is True
    assert gc.is_tracked({"a": ([],)}) is True

    # Duplicate key where overwritten value was trackable stays tracked
    assert gc.is_tracked({"a": [], "a": 1}) is True
    assert gc.is_tracked({"a": 1, "a": []}) is True

    # Cyclic dict collection
    class Holder:
        pass

    h = Holder()
    d = {"self": None, "holder": h}
    d["self"] = d
    h.d = d
    assert gc.is_tracked(d) is True
    w = weakref.ref(h)
    del d, h
    gc.collect()
    assert w() is None

    # Pool recycling transitions: atomic -> tracked -> atomic -> duplicate
    for i in range(40):
        a = {"x": i, "y": i + 1}
        assert gc.is_tracked(a) is False
        b = {"x": [i], "y": i}
        assert gc.is_tracked(b) is True
        c = {"x": i, "x": i + 2}
        assert gc.is_tracked(c) is False
        assert c == {"x": i + 2}


def test_const_key_dict_subsequent_mutations_and_table_transitions():
    d = {"a": 1, "b": 2, "c": 3}
    assert d.get("a") == 1
    assert d.get("z", -1) == -1
    assert "b" in d and "z" not in d

    d["d"] = 4
    d["b"] = 20
    assert d.pop("a") == 1
    assert d.pop("missing", 99) == 99
    assert d.setdefault("e", 5) == 5
    assert d.setdefault("b", 0) == 20
    d.update({"f": 6, "c": 30})
    d2 = d.copy()
    assert d2 == d and d2 is not d
    assert list(d.items()) == [("b", 20), ("c", 30), ("d", 4), ("e", 5), ("f", 6)]
    assert list(reversed(d)) == ["f", "e", "d", "c", "b"]

    # Transition Unicode table -> General table (int + Decimal collision)
    d[1] = "int1"
    assert d[True] == "int1"
    d[Decimal(1)] = "dec1"
    assert d[1] == "dec1"
    assert d[Decimal(1)] == "dec1"
    assert (d | {"g": 7})["g"] == 7

    # Mutation journal + copy after delete/reinsert
    d3 = {"k1": 1, "k2": 2, "k3": 3}
    del d3["k2"]
    d3["k4"] = 4
    d3_copy = d3.copy()
    assert list(d3_copy.items()) == [("k1", 1), ("k3", 3), ("k4", 4)]
    assert d3_copy.popitem() == ("k4", 4)
    d3_copy.clear()
    assert d3_copy == {}

    # Variable value ordering (contiguous and non-contiguous register windows)
    def make_same_order(x, y):
        return {"x": x, "y": y}

    def make_rev_order(x, y):
        return {"y": y, "x": x}

    def make_single(x):
        return {"only": x}

    assert make_same_order(10, 20) == {"x": 10, "y": 20}
    assert list(make_rev_order(10, 20).items()) == [("y", 20), ("x", 10)]
    assert make_single(42) == {"only": 42}


def test_const_key_dict_dis_unbound_trace_and_monitoring():
    def sample(x):
        return {"a": 1, "b": x}

    def sample_dup(x):
        return {"a": x, "a": x + 1}

    assert sample(2) == {"a": 1, "b": 2}
    assert sample_dup(5) == {"a": 6}

    # dis.dis and dis.get_instructions succeed and show BUILD_CONST_KEY_MAP
    buf = io.StringIO()
    with redirect_stdout(buf):
        dis.dis(sample)
        dis.dis(sample_dup)
    assert len(buf.getvalue()) > 0
    opnames = [ins.opname for ins in dis.get_instructions(sample)]
    assert "BUILD_CONST_KEY_MAP" in opnames

    # UnboundLocalError on unset value register
    def unbound_val(flag):
        if flag:
            y = 10
        return {"a": 1, "b": y}

    assert unbound_val(True) == {"a": 1, "b": 10}
    try:
        unbound_val(False)
        assert False, "expected UnboundLocalError"
    except UnboundLocalError as exc:
        assert "y" in str(exc)

    # sys.settrace line events
    traced_lines = []

    def tracer(frame, event, arg):
        if event == "line" and frame.f_code.co_name == "traced_fn":
            traced_lines.append(frame.f_lineno - frame.f_code.co_firstlineno)
        return tracer

    def traced_fn(v):
        d1 = {"a": 1, "b": v}
        d2 = {
            "x": v + 1,
            "y": v + 2,
        }
        return (d1, d2)

    sys.settrace(tracer)
    try:
        r1, r2 = traced_fn(10)
    finally:
        sys.settrace(None)
    assert r1 == {"a": 1, "b": 10}
    assert r2 == {"x": 11, "y": 12}
    assert len(traced_lines) >= 3

    # sys.monitoring LINE events
    mon_lines = []
    tool_id = 3
    sys.monitoring.use_tool_id(tool_id, "v16_c1_test")
    try:
        def on_line(code, lineno):
            if code.co_name == "traced_fn":
                mon_lines.append(lineno - code.co_firstlineno)

        sys.monitoring.register_callback(tool_id, sys.monitoring.events.LINE, on_line)
        sys.monitoring.set_events(tool_id, sys.monitoring.events.LINE)
        r1, r2 = traced_fn(20)
        assert r1 == {"a": 1, "b": 20}
        assert r2 == {"x": 21, "y": 22}
    finally:
        sys.monitoring.set_events(tool_id, 0)
        sys.monitoring.register_callback(tool_id, sys.monitoring.events.LINE, None)
        sys.monitoring.free_tool_id(tool_id)
    assert len(mon_lines) >= 3


def test_set_from_list_primitives_and_collisions():
    # Empty, single, large int, duplicates
    assert set([]) == set()
    assert set([42]) == {42}
    s_int = set(list(range(200)))
    assert len(s_int) == 200
    assert 0 in s_int and 199 in s_int and 200 not in s_int
    assert set([i % 13 for i in range(200)]) == set(range(13))

    # Homogeneous string lists (empty, SSO, Unicode, long heap strings, duplicates)
    str_items = ["", "a", "b", "a", "日本語", "long_string_value_exceeding_sso_0123456789"] * 5
    s_str = set(str_items)
    assert s_str == {"", "a", "b", "日本語", "long_string_value_exceeding_sso_0123456789"}
    assert frozenset(str_items) == frozenset(s_str)

    # int / bool / float / Decimal / Fraction collisions: first key wins
    s1 = set([1, True, 1.0])
    assert len(s1) == 1 and 1 in s1
    assert type(next(iter(s1))) is int

    s2 = set([True, 1, 1.0])
    assert len(s2) == 1 and True in s2
    assert type(next(iter(s2))) is bool

    s3 = set([0, False, 0.0, -0.0])
    assert len(s3) == 1 and 0 in s3
    assert type(next(iter(s3))) is int

    s4 = set([1, Decimal(1), Fraction(1, 1)])
    assert len(s4) == 1
    assert type(next(iter(s4))) is int

    s5 = set([Decimal(1), 1, True])
    assert len(s5) == 1
    assert type(next(iter(s5))) is Decimal

    # Mixed primitives + BigInts beyond inline i64 range
    big = 10**30
    mixed = [1, "a", True, None, big, -big, 2**63, -2**63, "b", False, None, 1]
    sm = set(mixed)
    assert len(sm) == 9
    assert big in sm and (-big) in sm and None in sm and "a" in sm
    assert frozenset(mixed) == frozenset(sm)
    assert set(tuple(mixed)) == sm


def test_set_from_list_mutating_custom_hash_and_eq():
    # Custom __hash__ appending to source list mid-iteration (after int prefix)
    src = [1, 2, 3]

    class Appender:
        def __init__(self, extra):
            self.extra = extra

        def __hash__(self):
            src.append(self.extra)
            return 999

        def __eq__(self, other):
            return isinstance(other, Appender) and self.extra == other.extra

    src.append(Appender(100))
    res = set(src)
    assert 1 in res and 2 in res and 3 in res and 100 in res
    assert len(res) == 5

    # Custom __hash__ clearing source list mid-iteration (after str prefix)
    src2 = ["a", "b"]

    class Clearer:
        def __hash__(self):
            src2.clear()
            return 123

        def __eq__(self, other):
            return self is other

    src2.extend([Clearer(), "should_not_be_seen"])
    res2 = set(src2)
    assert "a" in res2 and "b" in res2
    assert "should_not_be_seen" not in res2
    assert len(res2) == 3

    # Custom __eq__ mutating source list when colliding with prior int key
    src3 = [1, 2]

    class EqualToOne:
        def __hash__(self):
            return hash(1)

        def __eq__(self, other):
            if other == 1:
                src3.append(77)
                return True
            return False

    src3.append(EqualToOne())
    res3 = set(src3)
    assert res3 == {1, 2, 77}
    assert type(next(x for x in res3 if x == 1)) is int

    # Exception in __hash__ after primitive prefix propagates cleanly
    class BadHash:
        def __hash__(self):
            raise RuntimeError("hash boom")

    try:
        set([1, 2, 3, BadHash(), 4])
        assert False, "expected RuntimeError"
    except RuntimeError as exc:
        assert str(exc) == "hash boom"


test_const_key_dict_basic_and_sizes()
test_const_key_dict_duplicates_and_eval_order()
test_const_key_dict_non_str_splat_and_over_255()
test_const_key_dict_gc_tracking_and_cycles()
test_const_key_dict_subsequent_mutations_and_table_transitions()
test_const_key_dict_dis_unbound_trace_and_monitoring()
test_set_from_list_primitives_and_collisions()
test_set_from_list_mutating_custom_hash_and_eq()
print("ALL_V16_C1_TESTS_PASSED")
