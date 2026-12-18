import gc
import sys
import weakref


# 1. id() / is consistency across inline ints, boundaries, BigInts, bools, floats, strs, objects
def check_identity_and_id():
    nan1 = float("nan")
    nan2 = float("nan")
    pos_zero = 0.0
    neg_zero = -0.0

    class Box:
        def m(self):
            return 1

    box = Box()
    bm1 = box.m
    bm2 = box.m
    vals = [
        0,
        1,
        -1,
        42,
        -(1 << 43),
        (1 << 43) - 1,
        -(1 << 43) - 1,
        1 << 43,
        -(1 << 47),
        (1 << 47) - 1,
        1 << 47,
        -(1 << 63),
        (1 << 63) - 1,
        1 << 100,
        True,
        False,
        None,
        Ellipsis,
        NotImplemented,
        pos_zero,
        neg_zero,
        1.5,
        nan1,
        nan2,
        "",
        "a",
        "hello",
        "long_heap_string_key",
        [],
        {},
        box,
        bm1,
        bm2,
    ]
    ids = [id(v) for v in vals]
    for i, a in enumerate(vals):
        for j, b in enumerate(vals):
            assert (a is b) == (ids[i] == ids[j]), (i, j)
            assert (a is not b) == (ids[i] != ids[j]), (i, j)

    # Explicit bool vs int separation (bound to locals to avoid literal SyntaxWarning)
    zero = 0
    one = 1
    assert id(True) != id(one)
    assert id(False) != id(zero)
    assert True is not one
    assert False is not zero
    assert nan1 is nan1
    assert nan1 is not nan2
    assert pos_zero is not neg_zero
    assert box is not None
    assert None is None
    assert (zero is None) is False
    assert (one is True) is False
    assert (zero is False) is False

    # Many distinct ints stay distinct and stable
    many = list(range(-500, 500))
    many_ids = [id(x) for x in many]
    assert len(set(many_ids)) == len(many)
    for x, xid in zip(many, many_ids):
        assert id(x) == xid
    print("identity_ok")


# 2. Heap-str & inline-str dict/set hashing/equality and const-key dict GC tracking
def check_str_dicts_and_sets():
    d = {}
    s = set()
    keys = [
        "",
        "a",
        "abcde",
        "abcdef",
        "alpha_key",
        "beta_key",
        "gamma_longer_heap_key_01",
        "delta_longer_heap_key_02",
    ]
    for idx, k in enumerate(keys):
        d[k] = idx
        s.add(k)
    for idx, k in enumerate(keys):
        probe = (k + "X")[:-1]
        assert d[probe] == idx
        assert probe in s
        d[probe] = idx + 100
        assert d[k] == idx + 100

    # BUILD_CONST_KEY_MAP with primitive values vs container values
    d_prim = {"alpha_key": 1, "beta_key": "value_str"}
    d_obj = {"alpha_key": [1, 2], "beta_key": 3}
    assert d_prim == {"alpha_key": 1, "beta_key": "value_str"}
    assert d_obj["alpha_key"] == [1, 2]
    assert gc.is_tracked(d_prim) is False
    assert gc.is_tracked(d_obj) is True
    print("str_dict_ok")


# 3. BoundMethod receiver refcount, gc.get_referents, weakrefs, __del__, and cycle collection
def check_bound_method_lifecycle():
    del_log = []

    class Owner:
        def __init__(self, tag):
            self.tag = tag

        def meth(self, x):
            return (self.tag, x)

        def __del__(self):
            del_log.append(self.tag)

    o = Owner("live")
    rc0 = sys.getrefcount(o)
    m = o.meth
    rc1 = sys.getrefcount(o)
    assert rc1 == rc0 + 1
    assert m(7) == ("live", 7)

    refs = gc.get_referents(m)
    assert any(r is o for r in refs)
    assert any(r is Owner.meth for r in refs)
    del refs

    wr_o = weakref.ref(o)
    wr_m = weakref.ref(m)
    assert wr_o() is o
    assert wr_m() is m

    # Dropping a second bound method while `o` is alive must not trigger __del__
    m2 = o.meth
    assert sys.getrefcount(o) == rc0 + 2
    del m2
    assert sys.getrefcount(o) == rc0 + 1
    assert del_log == []

    # Dropping `o` keeps Owner alive via `m`
    del o
    assert wr_o() is not None
    assert del_log == []
    assert m(9) == ("live", 9)

    # Dropping `m` releases both `m` and Owner
    del m
    assert wr_m() is None
    assert wr_o() is None
    assert del_log == ["live"]

    # Reference cycle through bound method is collected by cyclic GC
    cyc = Owner("cycle")
    wr_cyc = weakref.ref(cyc)
    cyc.self_m = cyc.meth
    del cyc
    gc.collect()
    assert wr_cyc() is None
    assert del_log == ["live", "cycle"]
    print("bound_method_ok")


# 4. Exception pool recycle with standard shapes, custom attrs, and StopIteration
def check_exception_recycle():
    class CustomErr(ValueError):
        pass

    assert gc.is_tracked(ValueError()) is True
    assert gc.is_tracked(StopIteration()) is True

    for i in range(64):
        e = ValueError(i)
        assert e.args == (i,)
        assert e.__traceback__ is None
        if i % 4 == 0:
            e.extra = i
            assert e.extra == i
        if i % 8 == 0:
            e.add_note(f"note-{i}")
            assert e.__notes__ == [f"note-{i}"]

        si = StopIteration(i)
        assert si.value == i
        assert si.args == (i,)
        assert si.__traceback__ is None

        si0 = StopIteration()
        assert si0.value is None
        assert si0.args == ()

        ce = CustomErr("msg", i)
        assert ce.args == ("msg", i)

    # Recycled exceptions must never leak stale attributes or notes
    fresh_ve = ValueError("clean")
    assert not hasattr(fresh_ve, "extra")
    assert not hasattr(fresh_ve, "__notes__")
    fresh_si = StopIteration()
    assert fresh_si.value is None
    assert not hasattr(fresh_si, "__notes__")
    print("exc_recycle_ok")


check_identity_and_id()
check_str_dicts_and_sets()
check_bound_method_lifecycle()
check_exception_recycle()
