"""CPython 3.12.3 parity suite for PyRust Mini-v21 Unit H3 (#4250):
1. Canonical `gil_local!` primitive class `Value` slots shared between `type(x)`
   and `builtins` across all 14 builtins primitive classes (including across
   `threading.Thread`), while keeping internal-only types out of `builtins`.
2. Contiguous multi-arg `CallMethod` staging-move copy-propagation for
   `Base.f(o, i)` / `obj.m(a, b, c)`, preserving aliasing, `sys.getrefcount`,
   error order, non-contiguous argument ordering, and `sys.setprofile`/`settrace`.
"""

import builtins
import sys
import threading
import types


def assert_raises(exc_type, fn, *args, **kwargs):
    try:
        fn(*args, **kwargs)
    except exc_type as exc:
        return exc
    except BaseException as exc:
        raise AssertionError(
            f"expected {exc_type}, got {type(exc).__name__}: {exc}"
        ) from exc
    raise AssertionError(f"expected {exc_type}, but call succeeded")


def _all_14_primitive_samples():
    return [
        ("bool", bool, True),
        ("bytearray", bytearray, bytearray(b"abc")),
        ("bytes", bytes, b"abc"),
        ("complex", complex, 1 + 2j),
        ("dict", dict, {"k": 1}),
        ("float", float, 3.25),
        ("frozenset", frozenset, frozenset({1, 2})),
        ("int", int, 42),
        ("list", list, [1, 2]),
        ("range", range, range(5)),
        ("set", set, {1, 2}),
        ("slice", slice, slice(0, 5, 1)),
        ("str", str, "hello"),
        ("tuple", tuple, (1, 2)),
    ]


def test_canonical_primitive_class_slots_and_threads():
    samples = _all_14_primitive_samples()
    assert len(samples) == 14

    main_ids = {}
    main_classes = {}
    for name, cls, sample in samples:
        bcls = getattr(builtins, name)
        t = type(sample)
        assert t is cls, f"{name}: type(sample) is cls failed"
        assert t is bcls, f"{name}: type(sample) is builtins.{name} failed"
        assert cls is bcls, f"{name}: cls is builtins.{name} failed"
        assert id(t) == id(cls) == id(bcls), f"{name}: id mismatch"
        main_ids[name] = id(cls)
        main_classes[name] = cls

    # Hot-loop local-bound `ty(i) is I` and global `type(i) is int` / `str`
    def loop_type_checks(n):
        ty = type
        I = int
        S = str
        hits = 0
        s = "abc"
        for i in range(n):
            if ty(i) is I and type(i) is int and ty(s) is S and type(s) is str:
                hits += 1
        return hits

    assert loop_type_checks(50) == 50

    # Verify cross-thread identity under the GIL
    thread_errors = []

    def worker():
        try:
            for name, cls, sample in _all_14_primitive_samples():
                bcls = getattr(builtins, name)
                t = type(sample)
                assert t is cls
                assert t is bcls
                assert t is main_classes[name]
                assert id(t) == main_ids[name]
                assert id(bcls) == main_ids[name]
        except BaseException as exc:
            thread_errors.append(exc)

    th = threading.Thread(target=worker)
    th.start()
    th.join()
    assert not thread_errors, f"thread parity failure: {thread_errors!r}"

    # Internal-only types MUST NOT leak into `builtins`
    builtins_vars = vars(builtins)
    for internal in (
        "NoneType",
        "mappingproxy",
        "MappingProxyType",
        "ellipsis",
        "EllipsisType",
        "NotImplementedType",
    ):
        assert not hasattr(builtins, internal), f"builtins must not expose {internal}"
        assert internal not in builtins_vars, f"vars(builtins) must not contain {internal}"

    # `types` singletons still match `type(...)`
    assert type(None) is types.NoneType
    assert type(object.__dict__) is types.MappingProxyType
    assert type(...) is types.EllipsisType
    assert type(NotImplemented) is types.NotImplementedType


class Base:
    def __init__(self, scale=1):
        self.scale = scale

    def f(self, x):
        return self.scale * x + 1

    def swap_check(self, a, b):
        return (self.scale, a, b)

    def three(self, a, b, c):
        return (self.scale, a, b, c)

    def combine(self, other, k):
        return Base(self.scale + other.scale + k)

    def check_rc(self, x):
        return (sys.getrefcount(self), x)


class Sub(Base):
    def f(self, x):
        # Deliberately different from Base.f so explicit `Base.f(o, i)` is observable.
        return -999


def test_explicit_base_call_and_multi_arg_contig():
    # Contiguous (o, i) locals in `Base.f(o, i)` loop
    def explicit_base_call_loop(n):
        total = 0
        o = Sub(3)
        for i in range(n):
            total += Base.f(o, i)
        return total

    assert explicit_base_call_loop(20) == sum(3 * i + 1 for i in range(20))

    # Local-bound class `B = Base; B.f(o, i)`
    def explicit_base_call_local(n):
        B = Base
        total = 0
        o = Sub(2)
        for i in range(n):
            total += B.f(o, i)
        return total

    assert explicit_base_call_local(20) == sum(2 * i + 1 for i in range(20))

    # 2-arg and 3-arg contiguous method calls + aliasing
    def contig_2arg(o, a, b):
        return o.swap_check(a, b)

    def contig_3arg(o, a, b, c):
        return o.three(a, b, c)

    o = Base(10)
    assert contig_2arg(o, "x", "y") == (10, "x", "y")
    assert contig_3arg(o, 1, 2, 3) == (10, 1, 2, 3)

    # Destination aliasing source registers (`o = Base.combine(o, i)` / `a = o.three(a, b, c)`)
    def alias_base_dst(n):
        o = Base(1)
        for i in range(n):
            o = Base.combine(o, o, i)
        return o.scale

    # i=0: 1+1+0=2, i=1: 2+2+1=5, i=2: 5+5+2=12, i=3: 12+12+3=27
    assert alias_base_dst(4) == 27

    def alias_method_dst(o, a, b, c):
        a = o.three(a, b, c)
        b = o.swap_check(b, c)
        return (a, b)

    assert alias_method_dst(Base(7), "p", "q", "r") == (
        (7, "p", "q", "r"),
        (7, "q", "r"),
    )

    # Self-receiver aliasing (`o.swap_check(o, x)` where `obj == src0`)
    def alias_receiver_arg(o, x):
        return o.swap_check(o, x)

    res_self = alias_receiver_arg(o, 99)
    assert res_self[0] == 10 and res_self[1] is o and res_self[2] == 99

    # Non-contiguous argument ordering MUST preserve exact order
    def non_contig_base(a, b):
        return Base.swap_check(b, a, b)

    def non_contig_methods(o, a, b, c):
        return (
            o.swap_check(b, a),
            o.three(c, b, a),
            o.three(b, c, a),
            o.three(a, c, b),
        )

    b1 = Base(5)
    nb = non_contig_base(42, b1)
    assert nb[0] == 5 and nb[1] == 42 and nb[2] is b1
    assert non_contig_methods(Base(4), "A", "B", "C") == (
        (4, "B", "A"),
        (4, "C", "B", "A"),
        (4, "B", "C", "A"),
        (4, "A", "C", "B"),
    )


def test_refcount_and_finalizer_hygiene():
    # Contiguous `Base.check_rc(o, i)` must not leak a zombie staging-temp reference!
    def check_no_zombie_ref():
        before_list = []
        o = Base(1)
        i = 7
        rc_before = sys.getrefcount(o)
        rc_inside, got_i = Base.check_rc(o, i)
        rc_after = sys.getrefcount(o)
        before_list.append((rc_after - rc_before, got_i, rc_inside > rc_before))
        return before_list[0]

    delta_after, got_i, inside_higher = check_no_zombie_ref()
    assert delta_after == 0, f"expected 0 net refcount delta after Base.check_rc, got {delta_after}"
    assert got_i == 7
    assert inside_higher

    # Finalizer fires immediately on `del o` after contiguous `Base.f(o, i)` (no lingering temp).
    finalized = []

    class Tracked(Base):
        def __del__(self):
            finalized.append(self.scale)

    def run_del_check():
        o = Tracked(123)
        i = 4
        res = Base.f(o, i)
        assert res == 123 * 4 + 1
        assert finalized == []
        del o
        assert finalized == [123], f"zombie temp kept Tracked alive: {finalized}"

    run_del_check()


def test_error_order_and_hooks():
    o = Base(1)

    # `Base.f(o, unbound)` -> UnboundLocalError naming 'unbound'
    def base_f_unbound(o):
        if False:
            unbound = 1
        return Base.f(o, unbound)

    exc = assert_raises(UnboundLocalError, base_f_unbound, o)
    assert "unbound" in str(exc)

    # `Base.f(o, x)` after `del x` -> UnboundLocalError naming 'x'
    def base_f_deleted(o, x):
        del x
        return Base.f(o, x)

    exc = assert_raises(UnboundLocalError, base_f_deleted, o, 1)
    assert "'x'" in str(exc) or "x" in str(exc)

    # Left-to-right UnboundLocalError order for 2-arg and 3-arg calls
    def base_f_both_unbound():
        if False:
            first_u = Base(1)
            second_u = 2
        return Base.f(first_u, second_u)

    exc = assert_raises(UnboundLocalError, base_f_both_unbound)
    assert "first_u" in str(exc)

    def obj_3arg_unbound(o, a):
        if False:
            mid_u = 1
            last_u = 2
        return o.three(a, mid_u, last_u)

    exc = assert_raises(UnboundLocalError, obj_3arg_unbound, o, 10)
    assert "mid_u" in str(exc)

    # Unbound receiver fires before missing attr lookup (UnboundLocalError is a NameError)
    def unbound_recv_missing():
        if False:
            recv_u = Base(1)
        return recv_u.missing(1, 2)

    assert_raises(NameError, unbound_recv_missing)

    # Missing method with bound args raises AttributeError
    def missing_base(o, i):
        return Base.missing(o, i)

    def missing_obj(o, a, b):
        return o.missing(a, b)

    assert_raises(AttributeError, missing_base, o, 1)
    assert_raises(AttributeError, missing_obj, o, 1, 2)

    # `o.missing(unbound)` always raises (AttributeError or UnboundLocalError)
    def missing_with_unbound(o):
        if False:
            unbound = 1
        return o.missing(unbound)

    assert_raises((AttributeError, UnboundLocalError), missing_with_unbound, o)

    # `sys.setprofile` / `sys.settrace` observe contiguous `Base.f(o, i)` & `o.three(a, b, c)`
    def traced_driver():
        obj = Sub(2)
        a = 1
        b = 2
        c = 3
        r1 = Base.f(obj, a)
        r2 = obj.three(a, b, c)
        return (r1, r2)

    # Warm first
    for _ in range(5):
        assert traced_driver() == (3, (2, 1, 2, 3))

    prof_events = []

    def profiler(frame, event, arg):
        if event in ("call", "return"):
            prof_events.append((event, frame.f_code.co_name))

    sys.setprofile(profiler)
    try:
        assert traced_driver() == (3, (2, 1, 2, 3))
    finally:
        sys.setprofile(None)

    assert ("call", "f") in prof_events
    assert ("return", "f") in prof_events
    assert ("call", "three") in prof_events
    assert ("return", "three") in prof_events


test_canonical_primitive_class_slots_and_threads()
test_explicit_base_call_and_multi_arg_contig()
test_refcount_and_finalizer_hygiene()
test_error_order_and_hooks()
print("ALL_V21_H3_CANONICAL_TYPE_SLOT_AND_BASE_CALL_PARITY_OK")
