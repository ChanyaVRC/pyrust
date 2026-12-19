# CPython 3.12.3 parity suite for PyRust v20 Wave 3 Unit G5 (#4246):
#   1. CallGlobalUnary(UNARY_BUILTIN_CALLABLE) & local `c = callable; c(x)`
#   2. Fused `super().m(...)` with `SuperMethodCacheEntry::tramp_func`

import builtins
import functools
import operator
import sys


# ── 1. callable() parity ──────────────────────────────────────────────────────


def test_callable_all_value_kinds():
    def fn(x):
        return x

    class Plain:
        pass

    class WithCall:
        def __call__(self, x):
            return x + 1

    class InheritedCall(WithCall):
        pass

    class WithMethods:
        def inst_m(self):
            return 1

        @classmethod
        def cls_m(cls):
            return 2

        @staticmethod
        def static_m():
            return 3

    class Meta(type):
        def __call__(cls, *args, **kwargs):
            return super().__call__(*args, **kwargs)

    class MetaCls(metaclass=Meta):
        pass

    plain = Plain()
    with_call = WithCall()
    inherited_call = InheritedCall()
    wm = WithMethods()
    meta_inst = MetaCls()

    # Instance-dict __call__ MUST NOT make an instance callable!
    plain.__call__ = lambda: 99
    assert callable(plain) is False

    # Deleting class __call__ makes previously callable instances non-callable,
    # and adding class __call__ makes previously non-callable instances callable.
    class Dynamic:
        pass

    dyn = Dynamic()
    assert callable(dyn) is False
    Dynamic.__call__ = lambda self: 42
    assert callable(dyn) is True
    del Dynamic.__call__
    assert callable(dyn) is False

    # Primitives & containers (non-Opaque & non-callable Opaque)
    non_callables = [
        None,
        True,
        False,
        0,
        1,
        -42,
        10**30,
        3.14,
        1 + 2j,
        "",
        "abc",
        b"",
        b"xyz",
        (),
        (1,),
        (1, 2),
        (1, 2, 3),
        (1, 2, 3, 4),
        [],
        [1, 2],
        {},
        {"a": 1},
        set(),
        {1, 2},
        frozenset([1]),
        range(5),
        slice(1, 2),
        NotImplemented,
        Ellipsis,
        sys,
        (x for x in range(2)),
        plain,
        meta_inst,
        wm,
    ]
    for v in non_callables:
        assert callable(v) is False, f"expected False for {v!r}"

    # Callables: functions, lambdas, builtins, classes, bound/class/static methods,
    # callable builtin objects, callable instances.
    callables = [
        fn,
        lambda x: x,
        len,
        callable,
        int,
        str,
        object,
        Plain,
        WithCall,
        InheritedCall,
        Meta,
        MetaCls,
        wm.inst_m,
        WithMethods.cls_m,
        wm.cls_m,
        WithMethods.static_m,
        wm.static_m,
        [].append,
        "a".upper,
        with_call,
        inherited_call,
        functools.partial(fn, 1),
        operator.attrgetter("x"),
        operator.itemgetter(0),
        operator.methodcaller("strip"),
    ]
    for v in callables:
        assert callable(v) is True, f"expected True for {v!r}"

    # Local alias `c = callable; c(x)` hits try_direct_unary_builtin_call
    c = callable
    for v in non_callables[:12]:
        assert c(v) is False
    for v in callables[:12]:
        assert c(v) is True
    assert c(plain) is False
    assert c(with_call) is True


def test_callable_shadowing_and_monkeypatch():
    def run_global(x):
        return callable(x)

    # Warm global cache
    for i in range(5):
        assert run_global(i) is False
        assert run_global(len) is True

    # Shadow in module globals
    globals()["callable"] = lambda x: ("shadow", x)
    try:
        assert run_global(7) == ("shadow", 7)
    finally:
        del globals()["callable"]

    assert run_global(7) is False

    # Monkey-patch builtins.callable
    orig = builtins.callable
    builtins.callable = lambda x: ("patched", x)
    try:
        assert run_global(9) == ("patched", 9)
    finally:
        builtins.callable = orig

    assert run_global(9) is False


def test_callable_profile_hook():
    events = []

    def prof(frame, event, arg):
        if event in ("c_call", "c_return") and arg is callable:
            events.append(event)

    def check(x):
        return callable(x)

    # Warm first so global_cache is populated
    assert check(1) is False
    assert check(len) is True

    sys.setprofile(prof)
    try:
        r1 = check(123)
        r2 = check(len)
    finally:
        sys.setprofile(None)

    assert r1 is False
    assert r2 is True
    assert events == ["c_call", "c_return", "c_call", "c_return"]


# ── 2. Fused super().m(...) parity ────────────────────────────────────────────


def test_super_call_arities_and_assignment_aliasing():
    class Base:
        def f0(self):
            return 100

        def f1(self, x):
            return x * 2

        def f2(self, a, b):
            return a * 10 + b

        def fvar(self, *args):
            return sum(args)

        def fkw(self, x, y=5):
            return x + y

    class Derived(Base):
        def f0(self):
            return super().f0() + 1

        def f1(self, x):
            return super().f1(x) + 1

        def f1_alias(self, x):
            x = super().f1(x)
            return x + 3

        def f1_const(self):
            return super().f1(7)

        def f2_contig(self, a, b):
            return super().f2(a, b) + 1

        def f2_swapped(self, a, b):
            return super().f2(b, a) + 1

        def f2_const(self, a):
            return super().f2(a, 9)

        def fvar(self, a, b):
            return super().fvar(a, b) + 1

        def fkw_call(self, x):
            return super().fkw(x, y=20)

    d = Derived()
    for i in range(6):
        assert d.f0() == 101
        assert d.f1(i) == i * 2 + 1
        assert d.f1_alias(i) == i * 2 + 3
        assert d.f1_const() == 14
        assert d.f2_contig(i, i + 1) == i * 10 + (i + 1) + 1
        assert d.f2_swapped(i, i + 1) == (i + 1) * 10 + i + 1
        assert d.f2_const(i) == i * 10 + 9
        assert d.fvar(i, 4) == i + 5
        assert d.fkw_call(i) == i + 20


def test_super_diamond_and_mro_mutation():
    class Root:
        def m(self, x):
            return [f"Root:{x}"]

    class Left(Root):
        def m(self, x):
            return ["Left"] + super().m(x)

    class Right(Root):
        def m(self, x):
            return ["Right"] + super().m(x)

    class Diamond(Left, Right):
        def m(self, x):
            return ["Diamond"] + super().m(x)

    d = Diamond()
    l = Left()
    for i in range(5):
        assert d.m(i) == ["Diamond", "Left", "Right", f"Root:{i}"]
        assert l.m(i) == ["Left", f"Root:{i}"]

    # Mutate method on base class, delete to fall through to grandparent, and
    # switch receiver __class__ to exercise polymorphic MRO lookup.
    class Grand:
        def val(self, x):
            return x + 100

    class B1(Grand):
        def val(self, x):
            return x + 1

    class Mixin(Grand):
        def val(self, x):
            return x + 1000

    class C(B1):
        def val(self, x):
            return super().val(x)

    class CWithMixin(C, Mixin):
        pass

    c = C()
    for _ in range(4):
        assert c.val(5) == 6
    B1.val = lambda self, x: x + 10
    for _ in range(4):
        assert c.val(5) == 15
    del B1.val
    for _ in range(4):
        assert c.val(5) == 105
    c.__class__ = CWithMixin
    for _ in range(4):
        assert c.val(5) == 1005


def test_super_classmethod_staticmethod_property_descriptor_and_builtins():
    class CustomDesc:
        def __get__(self, obj, objtype=None):
            return lambda x: ("desc", obj is not None, objtype.__name__, x)

    class Base:
        @classmethod
        def cm(cls, x):
            return (cls.__name__, x)

        @staticmethod
        def sm(x):
            return ("sm", x)

        @property
        def prop(self):
            return lambda x: ("prop", x)

        desc = CustomDesc()
        not_callable = 42

        def gen(self, x):
            yield x
            yield x + 1

    class Child(Base):
        @classmethod
        def cm(cls, x):
            return super().cm(x)

        def sm(self, x):
            return super().sm(x)

        def prop_call(self, x):
            return super().prop(x)

        def desc_call(self, x):
            return super().desc(x)

        def bad_call(self, x):
            return super().not_callable(x)

        def gen_call(self, x):
            return list(super().gen(x))

        def repr_call(self):
            return super().__repr__()

        def in_try(self, x):
            try:
                return super().sm(x)
            except Exception:
                return "err"

    ch = Child()
    for _ in range(4):
        assert Child.cm(7) == ("Child", 7)
        assert ch.cm(8) == ("Child", 8)
        assert ch.sm(9) == ("sm", 9)
        assert ch.prop_call(10) == ("prop", 10)
        assert ch.desc_call(11) == ("desc", True, "Child", 11)
        assert ch.gen_call(3) == [3, 4]
        assert ch.repr_call().startswith("<")
        assert ch.in_try(12) == ("sm", 12)

    try:
        ch.bad_call(1)
        assert False, "expected TypeError"
    except TypeError:
        pass


def test_super_shadowing_del_self_closure_and_error_order():
    class Base:
        def f(self, x):
            return x + 1

    class Child(Base):
        def f(self, x):
            return super().f(x)

        def del_self(self, x):
            del self
            return super().f(x)

        def closure_self(self, x):
            def inner():
                return self

            res = super().f(x)
            return (res, inner() is self)

        def missing_method(self, x):
            return super().missing(x)

        def missing_method_const(self):
            return super().missing(1)

        def existing_then_unbound(self):
            return super().f(unbound)
            unbound = 1  # noqa: F841

    ch = Child()
    for i in range(4):
        assert ch.f(i) == i + 1
        assert ch.closure_self(i) == (i + 1, True)

    # Shadow global `super`
    class FakeSuper:
        def f(self, x):
            return ("fake_global", x)

    globals()["super"] = lambda: FakeSuper()
    try:
        assert ch.f(5) == ("fake_global", 5)
    finally:
        del globals()["super"]

    assert ch.f(5) == 6

    # Error order: shadowed `super()` raising ValueError fires BEFORE reading unbound arg!
    def raising_super():
        raise ValueError("super_first")

    globals()["super"] = raising_super
    try:
        ch.existing_then_unbound()
        assert False, "expected ValueError from super() before unbound arg"
    except ValueError as e:
        assert str(e) == "super_first"
    finally:
        del globals()["super"]

    # Monkey-patch builtins.super
    class FakeBuiltinSuper:
        def f(self, x):
            return ("fake_builtin", x)

    orig_super = builtins.super
    builtins.super = lambda: FakeBuiltinSuper()
    try:
        assert ch.f(6) == ("fake_builtin", 6)
    finally:
        builtins.super = orig_super

    assert ch.f(6) == 7

    # del self must raise (UnboundLocalError in CPython 3.12 / RuntimeError on missing arg)
    try:
        ch.del_self(1)
        assert False, "expected error after del self"
    except (RuntimeError, UnboundLocalError):
        pass

    # Fused super().missing(x) and super().missing(1) MUST raise AttributeError!
    try:
        ch.missing_method(1)
        assert False, "expected AttributeError"
    except AttributeError:
        pass

    try:
        ch.missing_method_const()
        assert False, "expected AttributeError"
    except AttributeError:
        pass

    # super().f(unbound) MUST raise UnboundLocalError!
    try:
        ch.existing_then_unbound()
        assert False, "expected UnboundLocalError"
    except UnboundLocalError:
        pass


def test_super_trace_and_profile_hooks():
    class Base:
        def f(self, x):
            return x * 3

    class Derived(Base):
        def f(self, x):
            return super().f(x)

    d = Derived()
    # Warm caches first
    for _ in range(4):
        assert d.f(2) == 6

    # settrace sees call into Base.f
    traced = []

    def tracer(frame, event, arg):
        if event == "call" and frame.f_code.co_name == "f":
            traced.append(frame.f_code.co_qualname)
        return tracer

    sys.settrace(tracer)
    try:
        assert d.f(4) == 12
    finally:
        sys.settrace(None)
    assert len(traced) == 2

    # setprofile sees both Derived.f and Base.f calls
    prof_events = []

    def profiler(frame, event, arg):
        if event == "call" and frame.f_code.co_name == "f":
            prof_events.append(frame.f_code.co_name)

    sys.setprofile(profiler)
    try:
        assert d.f(5) == 15
    finally:
        sys.setprofile(None)
    assert prof_events == ["f", "f"]


test_callable_all_value_kinds()
test_callable_shadowing_and_monkeypatch()
test_callable_profile_hook()
test_super_call_arities_and_assignment_aliasing()
test_super_diamond_and_mro_mutation()
test_super_classmethod_staticmethod_property_descriptor_and_builtins()
test_super_shadowing_del_self_closure_and_error_order()
test_super_trace_and_profile_hooks()
print("v20_g5_ok")
