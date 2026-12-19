"""CPython 3.12.3 parity tests for PyRust Mini-v21 Unit H1 (#4248):
- Value::set_bool overwriting primitives, SSO strings, heap containers, heap
  strings/slices, boxed ints/bigints, PyInstance with __del__, weakrefs, and
  exact sys.getrefcount transitions
- BinOp short-circuit as_int + set_bool on `is` / `is not` including register
  aliasing (x = x is y, x = y is x, x = x is x, x = x is not y), unset
  operands (UnboundLocalError), True is 1 / False is 0, BigInt, float('nan')
- vm_exec_call_memo direct as_some/as_opaque UserFunction matching: pure
  recursive memo hits, disabled-memo (call4_local) bypass, non-UserFunction
  and Builtin rebinds (f = int, f = abs, callable instance, bound method),
  unset callee, and sys.settrace / sys.setprofile hooks.
"""

import sys
import weakref


# ---------------------------------------------------------------------------
# 1. Value::set_bool overwriting heap objects, __del__, weakref, refcounts
# ---------------------------------------------------------------------------
def test_set_bool_overwrites_heap_objects():
    events = []

    class Tracked:
        def __init__(self, tag):
            self.tag = tag

        def __del__(self):
            events.append(("del", self.tag))

    def make_cb(tag):
        def cb(_ref):
            events.append(("wr", tag))
        return cb

    a = int
    b = int
    c = str

    # Overwrite PyInstance with __del__ and weakref callback via `is` / `is not`
    slot = Tracked("inst_is")
    wr1 = weakref.ref(slot, make_cb("inst_is"))
    assert wr1() is slot
    slot = a is b
    assert slot is True
    assert wr1() is None
    assert ("wr", "inst_is") in events
    assert ("del", "inst_is") in events
    # Both callbacks ran immediately when the last reference was overwritten
    del_idx = events.index(("del", "inst_is"))
    assert del_idx >= 0

    events.clear()
    slot2 = Tracked("inst_is_not")
    wr2 = weakref.ref(slot2, make_cb("inst_is_not"))
    slot2 = a is not c
    assert slot2 is True
    assert wr2() is None
    assert ("del", "inst_is_not") in events
    assert ("wr", "inst_is_not") in events

    # Overwrite list, dict, set, tuple, bytes, heap str, sliced str, boxed ints
    # and verify exact sys.getrefcount drops cleanly on overwrite.
    heap_str = ("abcdefghij" * 20) + "!"
    sliced_str = heap_str[5:150]
    lst = [1, 2, 3]
    dct = {"k": "v"}
    st = {10, 20}
    tup = (1, 2, 3, 4, 5)
    byt = b"0123456789" * 10
    big_i64 = (1 << 60) + 12345
    big_int = (10 ** 30) + 7

    for obj in (heap_str, sliced_str, lst, dct, st, tup, byt, big_i64, big_int):
        rc_before = sys.getrefcount(obj)
        reg = obj
        rc_held = sys.getrefcount(obj)
        assert rc_held == rc_before + 1
        reg = a is b
        assert reg is True
        rc_after = sys.getrefcount(obj)
        assert rc_after == rc_before

        reg = obj
        assert sys.getrefcount(obj) == rc_before + 1
        reg = a is not b
        assert reg is False
        assert sys.getrefcount(obj) == rc_before

    # Overwrite SSO / primitives / bool -> bool -> heap -> bool in a loop
    cur = "ok"
    for i in range(60):
        if i % 3 == 0:
            cur = [i]
        elif i % 3 == 1:
            cur = {"i": i}
        else:
            cur = "x"
        cur = a is b if (i % 2 == 0) else a is c
        assert cur is (i % 2 == 0)


# ---------------------------------------------------------------------------
# 2. Register aliasing (dst == lhs, dst == rhs, dst == lhs == rhs)
# ---------------------------------------------------------------------------
def test_is_register_aliasing():
    events = []

    class Box:
        def __init__(self, label):
            self.label = label

        def __del__(self):
            events.append(self.label)

    # x = x is y (False, then True)
    y = Box("y")
    x = Box("x1")
    x = x is y
    assert x is False
    assert events == ["x1"]

    events.clear()
    x = y
    rc_y = sys.getrefcount(y)
    x = x is y
    assert x is True
    assert sys.getrefcount(y) == rc_y - 1
    assert events == []

    # x = y is x
    x = Box("x2")
    x = y is x
    assert x is False
    assert events == ["x2"]

    events.clear()
    x = y
    rc_y = sys.getrefcount(y)
    x = y is x
    assert x is True
    assert sys.getrefcount(y) == rc_y - 1

    # x = x is x (must evaluate True BEFORE dropping old x!)
    events.clear()
    x = Box("x_self_is")
    x = x is x
    assert x is True
    assert events == ["x_self_is"]

    # x = x is not x (must evaluate False BEFORE dropping old x!)
    events.clear()
    x = Box("x_self_is_not")
    x = x is not x
    assert x is False
    assert events == ["x_self_is_not"]

    # x = x is not y (distinct -> True; same -> False)
    events.clear()
    x = Box("x3")
    x = x is not y
    assert x is True
    assert events == ["x3"]

    events.clear()
    x = y
    x = x is not y
    assert x is False
    assert events == []

    # x = y is not x
    events.clear()
    x = Box("x4")
    x = y is not x
    assert x is True
    assert events == ["x4"]

    # Primitive aliasing
    p = 42
    q = 42
    p = p is q
    assert p is True
    p = 42
    p = p is not q
    assert p is False

    del y
    assert events == ["x4", "y"]


# ---------------------------------------------------------------------------
# 3. Unset operands (UnboundLocalError) & CPython identity edge cases
# ---------------------------------------------------------------------------
def test_is_unset_and_identity_edge_cases():
    def unset_lhs_is():
        b = int
        if False:
            a = int
        return a is b

    def unset_rhs_is():
        a = int
        if False:
            b = int
        return a is b

    def unset_rhs_int_lhs_is():
        a = 123
        if False:
            b = 123
        return a is b

    def unset_lhs_is_not():
        b = int
        if False:
            a = int
        return a is not b

    def unset_rhs_is_not():
        a = 123
        if False:
            b = 123
        return a is not b

    for fn in (
        unset_lhs_is,
        unset_rhs_is,
        unset_rhs_int_lhs_is,
        unset_lhs_is_not,
        unset_rhs_is_not,
    ):
        try:
            fn()
            assert False, f"{fn.__name__} did not raise UnboundLocalError"
        except UnboundLocalError:
            pass

    # True is 1 / False is 0 (bool vs int must never be identical)
    t = True
    f = False
    one = 1
    zero = 0
    assert (t is one) is False
    assert (one is t) is False
    assert (t is not one) is True
    assert (f is zero) is False
    assert (zero is f) is False
    assert (f is not zero) is True
    assert (t is True) is True
    assert (f is False) is True
    assert (t is f) is False

    # BigInt (10**30) identity (constructed dynamically to avoid constant folding)
    def make_big(digits):
        return int(digits) + 1

    digits = "1" + ("0" * 30)
    big1 = make_big(digits)
    big2 = make_big(digits)
    big1_alias = big1
    assert big1 == big2
    assert (big1 is big1_alias) is True
    assert (big1 is not big1_alias) is False
    assert (big1 is big2) is False
    assert (big1 is not big2) is True

    # float('nan') identity
    nan1 = float("nan")
    nan2 = float("nan")
    nan1_alias = nan1
    assert (nan1 is nan1) is True
    assert (nan1 is nan1_alias) is True
    assert (nan1 is not nan1) is False
    assert (nan1 is nan2) is False
    assert (nan1 is not nan2) is True

    # Builtin types & singletons in hot local loop
    cls_a = int
    cls_b = int
    cls_c = str
    hits = 0
    for _ in range(100):
        if cls_a is cls_b:
            hits += 1
        if cls_a is not cls_c:
            hits += 1
    assert hits == 200

    n1 = None
    n2 = None
    e1 = ...
    e2 = ...
    ni1 = NotImplemented
    ni2 = NotImplemented
    assert (n1 is n2) is True
    assert (e1 is e2) is True
    assert (ni1 is ni2) is True
    assert (n1 is e1) is False


# ---------------------------------------------------------------------------
# 4. CallMemo: pure hits, disabled-memo bypass, rebinds, and trace/profile
# ---------------------------------------------------------------------------
def test_call_memo_paths_and_hooks():
    # 4a. Pure recursive memo hits
    def fib(n):
        if n <= 1:
            return n
        return fib(n - 1) + fib(n - 2)

    assert fib(0) == 0
    assert fib(1) == 1
    assert fib(10) == 55
    assert fib(25) == 75025
    # Repeated call hits cache
    assert fib(25) == 75025

    # Non-int arg on a pure function falls through cleanly
    def add_one(x):
        return x + 1

    assert add_one(10) == 11
    assert add_one(10) == 11
    assert add_one(1.5) == 2.5

    # 4b. Disabled-memo (call4_local) bypass after >128 distinct misses
    def add4(a, b, c, d):
        return a + b + c + d

    total = 0
    for i in range(400):
        total += add4(i, i + 1, i + 2, i + 3)
    expected = sum(4 * i + 6 for i in range(400))
    assert total == expected

    # Wrong arity & exceptions after is_memo_pure is cleared
    try:
        add4(1, 2)
        assert False
    except TypeError:
        pass

    def div_fn(a, b):
        return a // b

    for i in range(1, 200):
        assert div_fn(i * 2, i) == 2
    try:
        div_fn(1, 0)
        assert False
    except ZeroDivisionError:
        pass

    # Unset arg on disabled-memo call
    def call_with_unset_arg():
        fn = add4
        if False:
            missing = 0
        return fn(1, 2, 3, missing)

    try:
        call_with_unset_arg()
        assert False
    except UnboundLocalError:
        pass

    # 4c. Non-UserFunction & Builtin rebinds at a CallMemo site
    class Multiplier:
        def __init__(self, k):
            self.k = k

        def __call__(self, x):
            return x * self.k

        def scale(self, x):
            return x * self.k + 1

    def rebind_callmemo_site(mode):
        def f(x):
            return x + 10

        # Warm f as pure UserFunction first
        res0 = f(5)
        assert res0 == 15

        if mode == "type":
            f = int
            return f("42")
        elif mode == "builtin":
            f = abs
            return f(-99)
        elif mode == "callable_instance":
            f = Multiplier(3)
            return f(7)
        elif mode == "bound_method":
            f = Multiplier(4).scale
            return f(6)
        elif mode == "deleted":
            del f
            return f(1)
        else:
            # Force disable memoization on f
            acc = 0
            for i in range(200):
                acc += f(i)
            return acc

    assert rebind_callmemo_site("type") == 42
    assert rebind_callmemo_site("builtin") == 99
    assert rebind_callmemo_site("callable_instance") == 21
    assert rebind_callmemo_site("bound_method") == 25
    assert rebind_callmemo_site("disabled") == sum(i + 10 for i in range(200))
    try:
        rebind_callmemo_site("deleted")
        assert False
    except UnboundLocalError:
        pass

    # Heap & SSO arguments through disabled-memo trampoline (clone_inline_fast)
    def pick_second(a, b, c, d):
        return b

    for i in range(200):
        assert pick_second(i, i + 1, i + 2, i + 3) == i + 1

    heap_list = [1, 2, 3]
    heap_str = "long_heap_string_" * 5
    sso_str = "hi"

    def run_heap_call():
        return pick_second(sso_str, heap_list, heap_str, 99)

    rcs = []
    for _ in range(6):
        got_list = run_heap_call()
        assert got_list is heap_list
        del got_list
        rcs.append((sys.getrefcount(heap_list), sys.getrefcount(heap_str)))
    # Steady-state refcounts across repeated calls must not drift (zero leak)
    assert len(set(rcs[1:])) == 1

    # 4d. sys.settrace and sys.setprofile on pure and disabled CallMemo calls
    def pure_sq(x):
        return x * x

    # Warm pure_sq cache first
    assert pure_sq(9) == 81

    traced = []

    def tracer(frame, event, arg):
        if event == "call":
            traced.append(frame.f_code.co_name)
        return tracer

    sys.settrace(tracer)
    try:
        r_pure = pure_sq(9)
        r_disabled = add4(1, 2, 3, 4)
    finally:
        sys.settrace(None)
    assert r_pure == 81
    assert r_disabled == 10
    assert "pure_sq" in traced
    assert "add4" in traced

    profiled = []

    def profiler(frame, event, arg):
        if event == "call":
            profiled.append(frame.f_code.co_name)

    sys.setprofile(profiler)
    try:
        r_pure2 = pure_sq(9)
        r_disabled2 = add4(2, 3, 4, 5)
    finally:
        sys.setprofile(None)
    assert r_pure2 == 81
    assert r_disabled2 == 14
    assert "pure_sq" in profiled
    assert "add4" in profiled


test_set_bool_overwrites_heap_objects()
test_is_register_aliasing()
test_is_unset_and_identity_edge_cases()
test_call_memo_paths_and_hooks()
print("ALL_H1_PARITY_OK")
