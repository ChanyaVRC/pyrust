"""Parity tests for V5 (#3918): fast path for base-layout and StopIteration exception construction."""

import gc


def test_base_layout_arities_and_identity():
    sentinel = object()
    for i in range(6):
        e0 = ValueError()
        assert type(e0) is ValueError
        assert type(e0.args) is tuple
        assert e0.args == ()
        assert e0.__traceback__ is None

        e1 = ValueError(sentinel)
        assert type(e1.args) is tuple
        assert len(e1.args) == 1
        assert e1.args[0] is sentinel

        e2 = ValueError(sentinel, i)
        assert e2.args == (sentinel, i)
        assert e2.args[0] is sentinel

        e3 = ValueError(1, 2, 3)
        assert e3.args == (1, 2, 3)

        e5 = ValueError(0, 1, 2, 3, i)
        assert e5.args == (0, 1, 2, 3, i)

        k1 = KeyError(sentinel)
        assert type(k1) is KeyError
        assert k1.args[0] is sentinel

        # Starred unpacking goes through the expanded plan path too.
        star_args = (sentinel, i, "x")
        es = ValueError(*star_args)
        assert es.args == (sentinel, i, "x")
        assert es.args[0] is sentinel
        es4 = ValueError(*(0, 1, 2, 3, i))
        assert es4.args == (0, 1, 2, 3, i)


def test_stop_iteration_arities_and_identity():
    sentinel = object()
    for i in range(6):
        s0 = StopIteration()
        assert type(s0) is StopIteration
        assert type(s0.args) is tuple
        assert s0.args == ()
        assert s0.value is None
        assert s0.__traceback__ is None

        s1 = StopIteration(sentinel)
        assert type(s1.args) is tuple
        assert s1.args == (sentinel,)
        assert s1.args[0] is sentinel
        assert s1.value is sentinel

        s_none = StopIteration(None)
        assert s_none.args == (None,)
        assert s_none.value is None

        s2 = StopIteration(sentinel, i)
        assert s2.args == (sentinel, i)
        assert s2.value is sentinel

        s3 = StopIteration(5, 6, 7)
        assert s3.args == (5, 6, 7)
        assert s3.value == 5

        s5 = StopIteration(i, 1, 2, 3, 4)
        assert s5.args == (i, 1, 2, 3, 4)
        assert s5.value == i

        # Starred unpacking path.
        ss = StopIteration(*(sentinel, i))
        assert ss.args == (sentinel, i)
        assert ss.value is sentinel


def test_keyword_arg_type_errors():
    class PlainErr(ValueError):
        pass

    class PlainStop(StopIteration):
        pass

    for cls in (ValueError, PlainErr, StopIteration, PlainStop):
        msgs = []
        for _ in range(4):
            try:
                cls(msg="bad")
            except TypeError as err:
                msgs.append(str(err))
            # Interleave valid positional calls at the same class.
            ok = cls(1)
            assert ok.args == (1,)
        assert len(msgs) == 4
        assert len(set(msgs)) == 1
        assert "takes no keyword arguments" in msgs[0]
        assert cls.__name__ in msgs[0]

        # Also check kwargs unpacking via **dict.
        try:
            cls(**{"value": 1})
            assert False, "expected TypeError"
        except TypeError as err:
            assert str(err) == msgs[0]


def test_subclass_with_init_new_and_plain_mixin():
    class CustomInit(ValueError):
        def __init__(self, x, extra=10):
            super().__init__(x)
            self.extra = extra

    class CustomStopInit(StopIteration):
        def __init__(self, x, tag="t"):
            super().__init__(x)
            self.tag = tag

    class CustomNew(ValueError):
        def __new__(cls, x):
            inst = super().__new__(cls, x)
            inst.from_new = x * 2
            return inst

    class CustomStopNew(StopIteration):
        def __new__(cls, x):
            inst = super().__new__(cls, x)
            inst.from_new = x + 1
            return inst

    class PlainStopValue(StopIteration, ValueError):
        pass

    for i in range(4):
        e = CustomInit(i)
        assert e.args == (i,)
        assert e.extra == 10

        s = CustomStopInit(i)
        assert s.args == (i,)
        assert s.value == i
        assert s.tag == "t"

        en = CustomNew(i)
        assert en.args == (i,)
        assert en.from_new == i * 2

        sn = CustomStopNew(i)
        assert sn.args == (i,)
        assert sn.value == i
        assert sn.from_new == i + 1

        sv = PlainStopValue(i, "extra")
        assert isinstance(sv, StopIteration)
        assert isinstance(sv, ValueError)
        assert sv.args == (i, "extra")
        assert sv.value == i


def test_mid_loop_new_and_init_invalidation():
    class PatchNew(ValueError):
        pass

    seen = []
    for i in range(6):
        if i == 3:
            def custom_new(cls, x):
                inst = ValueError.__new__(cls, x)
                inst.patched = x + 100
                return inst

            PatchNew.__new__ = custom_new
        e = PatchNew(i)
        seen.append((e.args, getattr(e, "patched", None)))

    assert seen == [
        ((0,), None),
        ((1,), None),
        ((2,), None),
        ((3,), 103),
        ((4,), 104),
        ((5,), 105),
    ]

    # Patching __new__ on a base class mid-loop must invalidate a subclass site.
    class BaseErr(ValueError):
        pass

    class SubErr(BaseErr):
        pass

    sub_seen = []
    for i in range(6):
        if i == 3:
            def base_new(cls, x):
                inst = ValueError.__new__(cls, x)
                inst.from_base = ("base", x)
                return inst

            BaseErr.__new__ = base_new
        e = SubErr(i)
        sub_seen.append((e.args, getattr(e, "from_base", None)))

    assert sub_seen == [
        ((0,), None),
        ((1,), None),
        ((2,), None),
        ((3,), ("base", 3)),
        ((4,), ("base", 4)),
        ((5,), ("base", 5)),
    ]

    # Same mid-loop invalidation for a StopIteration subclass.
    class PatchStop(StopIteration):
        pass

    stop_seen = []
    for i in range(6):
        if i == 3:
            def stop_init(self, x):
                self.args = (x,)
                self.value = x * 10

            PatchStop.__init__ = stop_init
        s = PatchStop(i)
        stop_seen.append((s.args, s.value))

    assert stop_seen == [
        ((0,), 0),
        ((1,), 1),
        ((2,), 2),
        ((3,), 30),
        ((4,), 40),
        ((5,), 50),
    ]


def test_unbound_local_argument_error():
    def bad_ve():
        for i in range(4):
            if i == 3:
                return ValueError(missing)
            ValueError(i)
        missing = 1

    try:
        bad_ve()
        assert False, "expected UnboundLocalError"
    except UnboundLocalError as err:
        assert "missing" in str(err)

    def bad_stop():
        for i in range(4):
            if i == 3:
                return StopIteration(missing)
            StopIteration(i)
        missing = 1

    try:
        bad_stop()
        assert False, "expected UnboundLocalError"
    except UnboundLocalError as err:
        assert "missing" in str(err)


def test_raise_catch_and_gc_tracking():
    for i in range(5):
        try:
            raise ValueError(i)
        except ValueError as e:
            assert e.args == (i,)
            assert e.__traceback__ is not None

        try:
            raise StopIteration(i)
        except StopIteration as e:
            assert e.args == (i,)
            assert e.value == i
            assert e.__traceback__ is not None

    # Warm the call sites first so gc.is_tracked checks the fast-path outputs.
    ve0 = None
    ve1 = None
    si0 = None
    si1 = None
    for i in range(4):
        ve0 = ValueError()
        ve1 = ValueError(i)
        si0 = StopIteration()
        si1 = StopIteration(i)

    assert gc.is_tracked(ve0)
    assert gc.is_tracked(ve1)
    assert gc.is_tracked(si0)
    assert gc.is_tracked(si1)

    # Automatic GC trigger parity on fast-path exception allocations.
    saved = gc.get_threshold()
    was_enabled = gc.isenabled()
    try:
        gc.enable()
        gc.collect()
        gc.set_threshold(10, 10, 10)
        before = gc.get_stats()[0]["collections"]
        keep = []
        for i in range(40):
            keep.append(ValueError(i))
            keep.append(StopIteration(i))
        after = gc.get_stats()[0]["collections"]
        assert after > before
    finally:
        gc.set_threshold(*saved)
        if not was_enabled:
            gc.disable()


test_base_layout_arities_and_identity()
test_stop_iteration_arities_and_identity()
test_keyword_arg_type_errors()
test_subclass_with_init_new_and_plain_mixin()
test_mid_loop_new_and_init_invalidation()
test_unbound_local_argument_error()
test_raise_catch_and_gc_tracking()
print("OK")
