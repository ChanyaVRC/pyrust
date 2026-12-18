import gc
import sys
import traceback


# ---------------------------------------------------------------------------
# 1. ShortIter identity __iter__ fast path & edge cases
# ---------------------------------------------------------------------------
class ShortIter:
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


class InheritedShortIter(ShortIter):
    pass


class OverrideDiffObj(ShortIter):
    def __iter__(self):
        return iter([10, 20, 30])


class OverrideNonIter(ShortIter):
    def __iter__(self):
        return 12345


class MissingNext:
    def __iter__(self):
        return self


class ClassMethodIter:
    calls = 0

    @classmethod
    def __iter__(cls):
        cls.calls += 1
        return iter([7, 8])

    def __next__(self):
        raise StopIteration


class StaticMethodIter:
    @staticmethod
    def __iter__():
        return iter([9, 10])

    def __next__(self):
        raise StopIteration


class DefaultArgIter:
    def __iter__(self=None):
        return self

    def __next__(self):
        raise StopIteration


# Basic & inherited ShortIter
assert [x for x in ShortIter(0)] == []
assert [x for x in ShortIter(2)] == [0, 1]
assert [x for x in ShortIter(5)] == [0, 1, 2, 3, 4]
assert [x for x in InheritedShortIter(3)] == [0, 1, 2]
assert [x for x in OverrideDiffObj(3)] == [10, 20, 30]
assert [x for x in ClassMethodIter()] == [7, 8]
assert ClassMethodIter.calls == 1
assert [x for x in StaticMethodIter()] == [9, 10]
assert [x for x in DefaultArgIter()] == []

# Non-iterator errors
for bad in (OverrideNonIter(2), MissingNext()):
    try:
        for _ in bad:
            pass
        assert False, "expected TypeError"
    except TypeError as exc:
        assert "non-iterator" in str(exc), str(exc)

# Instance attribute shadowing: `for` ignores instance dict dunders, direct call sees it
s_shadow = ShortIter(3)
s_shadow.__iter__ = lambda: iter([99])
s_shadow.__next__ = lambda: 777
assert [x for x in s_shadow] == [0, 1, 2]
assert list(s_shadow.__iter__()) == [99]
assert s_shadow.__next__() == 777

# Dynamic class mutation on __iter__ and __code__ rebinding
orig_iter = ShortIter.__iter__
try:
    ShortIter.__iter__ = lambda self: iter([42, 43])
    assert [x for x in ShortIter(3)] == [42, 43]

    ShortIter.__iter__ = None
    try:
        for _ in ShortIter(2):
            pass
        assert False, "expected TypeError when __iter__ is None"
    except TypeError as exc:
        assert "not iterable" in str(exc), str(exc)

    del ShortIter.__iter__
    try:
        for _ in ShortIter(2):
            pass
        assert False, "expected TypeError when __iter__ deleted"
    except TypeError as exc:
        assert "not iterable" in str(exc), str(exc)
finally:
    ShortIter.__iter__ = orig_iter

assert [x for x in ShortIter(3)] == [0, 1, 2]


# Code-object rebinding on __iter__
class RebindIter:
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


def _alt_iter(self):
    return iter([100, 101])


assert [x for x in RebindIter(2)] == [0, 1]
RebindIter.__iter__.__code__ = _alt_iter.__code__
assert [x for x in RebindIter(2)] == [100, 101]

# sys.settrace must observe __iter__ call/return events when active
trace_events = []


def tracer(frame, event, arg):
    if event in ("call", "return") and frame.f_code.co_name in ("__iter__", "__next__"):
        trace_events.append((event, frame.f_code.co_name))
    return tracer


sys.settrace(tracer)
try:
    got = [x for x in ShortIter(2)]
finally:
    sys.settrace(None)
assert got == [0, 1]
assert ("call", "__iter__") in trace_events
assert ("return", "__iter__") in trace_events

# sys.setprofile must observe __iter__ call/return events when active
prof_events = []


def profiler(frame, event, arg):
    if event in ("call", "return") and frame.f_code.co_name == "__iter__":
        prof_events.append((event, frame.f_code.co_name))


sys.setprofile(profiler)
try:
    got2 = [x for x in ShortIter(1)]
finally:
    sys.setprofile(None)
assert got2 == [0]
assert ("call", "__iter__") in prof_events
assert ("return", "__iter__") in prof_events

# ---------------------------------------------------------------------------
# 2. Cross-frame bare raise, instance raise, GC tracking, chaining & tracebacks
# ---------------------------------------------------------------------------
def raise_bare_ve():
    raise ValueError


def raise_bare_si():
    raise StopIteration


def raise_ve_arg(x):
    raise ValueError(x)


def raise_si_arg(x):
    raise StopIteration(x)


def middle_bare():
    raise_bare_ve()


def middle_arg(x):
    raise_ve_arg(x)


# Single-frame cross-frame catches: args, value, traceback frames & locals
for i in range(5):
    try:
        raise_bare_ve()
    except ValueError as e:
        assert e.args == ()
        assert gc.is_tracked(e) is True
        tb = e.__traceback__
        assert tb.tb_next is not None
        assert tb.tb_next.tb_frame.f_code.co_name == "raise_bare_ve"
        assert tb.tb_next.tb_frame.f_locals == {}

    try:
        raise_bare_si()
    except StopIteration as e:
        assert e.args == ()
        assert e.value is None
        assert gc.is_tracked(e) is True
        tb = e.__traceback__
        assert tb.tb_next is not None
        assert tb.tb_next.tb_frame.f_code.co_name == "raise_bare_si"

    try:
        raise_ve_arg(i)
    except ValueError as e:
        assert e.args == (i,)
        assert gc.is_tracked(e) is True
        tb = e.__traceback__
        assert tb.tb_next is not None
        assert tb.tb_next.tb_frame.f_code.co_name == "raise_ve_arg"
        assert tb.tb_next.tb_frame.f_locals == {"x": i}

    try:
        raise_si_arg(i)
    except StopIteration as e:
        assert e.args == (i,)
        assert e.value == i
        assert gc.is_tracked(e) is True

# Multi-frame unwind traceback order
try:
    middle_bare()
except ValueError as e:
    names = [fs.name for fs in traceback.extract_tb(e.__traceback__)]
    assert names[-2:] == ["middle_bare", "raise_bare_ve"], names

try:
    middle_arg(99)
except ValueError as e:
    names = [fs.name for fs in traceback.extract_tb(e.__traceback__)]
    assert names[-2:] == ["middle_arg", "raise_ve_arg"], names
    tb = e.__traceback__
    while tb.tb_next is not None:
        tb = tb.tb_next
    assert tb.tb_frame.f_locals == {"x": 99}

# gc.get_objects(0) visibility for freshly constructed & raised exceptions
ve0 = ValueError()
si0 = StopIteration()
ve1 = ValueError("abc")
si1 = StopIteration("xyz")
objs0 = gc.get_objects(0)
for obj in (ve0, si0, ve1, si1):
    assert gc.is_tracked(obj) is True
    assert any(o is obj for o in objs0)

# Implicit __context__ chaining (cross-frame bare & instance raises inside except)
try:
    try:
        raise KeyError("outer")
    except KeyError as outer:
        raise_bare_ve()
except ValueError as inner:
    assert isinstance(inner.__context__, KeyError)
    assert inner.__context__.args == ("outer",)
    assert inner.__cause__ is None
    assert inner.__suppress_context__ is False

try:
    try:
        raise KeyError("outer2")
    except KeyError:
        raise_bare_si()
except StopIteration as inner:
    assert isinstance(inner.__context__, KeyError)
    assert inner.__context__.args == ("outer2",)
    assert inner.value is None

try:
    try:
        raise KeyError("outer3")
    except KeyError:
        raise_ve_arg(123)
except ValueError as inner:
    assert isinstance(inner.__context__, KeyError)
    assert inner.__context__.args == ("outer3",)
    assert inner.args == (123,)

# Explicit raise ... from cause / None
try:
    raise ValueError from KeyError("root")
except ValueError as e:
    assert isinstance(e.__cause__, KeyError)
    assert e.__cause__.args == ("root",)
    assert e.__suppress_context__ is True

try:
    try:
        raise RuntimeError("hidden")
    except RuntimeError:
        raise StopIteration from None
except StopIteration as e:
    assert e.__cause__ is None
    assert e.__suppress_context__ is True
    assert isinstance(e.__context__, RuntimeError)

# Prebuilt exception re-raise MUST prepend traceback frames (no elision!)
prebuilt = ValueError("reused")
depths = []
for _ in range(4):
    try:
        raise prebuilt
    except ValueError as e:
        assert e is prebuilt
        n = 0
        tb = e.__traceback__
        while tb is not None:
            n += 1
            tb = tb.tb_next
        depths.append(n)
assert depths == [1, 2, 3, 4], depths


# Cross-frame prebuilt re-raise
def reraise_prebuilt(exc):
    raise exc


prebuilt2 = ValueError("cross_reused")
depths2 = []
for _ in range(3):
    try:
        reraise_prebuilt(prebuilt2)
    except ValueError as e:
        n = 0
        tb = e.__traceback__
        while tb is not None:
            n += 1
            tb = tb.tb_next
        depths2.append(n)
assert depths2 == [2, 4, 6], depths2


# Custom exception subclasses overriding __new__ / __init__
new_calls = []
init_calls = []


class CustomInitErr(ValueError):
    def __init__(self, msg="default"):
        init_calls.append(msg)
        super().__init__(msg)


class CustomNewErr(ValueError):
    def __new__(cls, *args):
        new_calls.append(args)
        return super().__new__(cls, *args)


def raise_custom_init():
    raise CustomInitErr


def raise_custom_new():
    raise CustomNewErr


try:
    raise_custom_init()
except CustomInitErr as e:
    assert e.args == ("default",)
assert init_calls == ["default"]

try:
    raise_custom_new()
except CustomNewErr as e:
    assert e.args == ()
assert new_calls == [()]

# Planned exception construction: 0, 1, 2, 3 args + subclass + kwargs + unset local
class PlainSubErr(ValueError):
    pass


class PlainSubStop(StopIteration):
    pass


for cls in (ValueError, PlainSubErr):
    e0 = cls()
    e1 = cls(10)
    e2 = cls(10, 20)
    e3 = cls(10, 20, 30)
    assert e0.args == ()
    assert e1.args == (10,)
    assert e2.args == (10, 20)
    assert e3.args == (10, 20, 30)
    assert gc.is_tracked(e0) and gc.is_tracked(e1) and gc.is_tracked(e2)

for cls in (StopIteration, PlainSubStop):
    s0 = cls()
    s1 = cls(42)
    s2 = cls(42, 99)
    assert s0.args == () and s0.value is None
    assert s1.args == (42,) and s1.value == 42
    assert s2.args == (42, 99) and s2.value == 42
    assert gc.is_tracked(s0) and gc.is_tracked(s1) and gc.is_tracked(s2)

# Unset local in 1-arg planned exception construction
def unset_arg_exc(flag):
    if flag:
        val = 1
    return ValueError(val)


try:
    unset_arg_exc(False)
    assert False, "expected UnboundLocalError"
except UnboundLocalError:
    pass
assert unset_arg_exc(True).args == (1,)

# Keyword arg rejected by ValueError
try:
    ValueError(bad_kw=1)
    assert False, "expected TypeError"
except TypeError:
    pass

# ---------------------------------------------------------------------------
# 3. Unwind with finally, context managers, except*, and sys.monitoring
# ---------------------------------------------------------------------------
log = []


class CM:
    def __init__(self, suppress=False):
        self.suppress = suppress

    def __enter__(self):
        log.append("enter")
        return self

    def __exit__(self, exc_type, exc_val, exc_tb):
        log.append(("exit", exc_type.__name__ if exc_type else None, exc_tb is not None))
        return self.suppress


with CM(suppress=True):
    raise_bare_ve()
assert log == ["enter", ("exit", "ValueError", True)], log

fin_ran = False
try:
    try:
        raise_ve_arg("fin")
    finally:
        fin_ran = True
except ValueError as e:
    assert fin_ran is True
    assert e.args == ("fin",)


# except* (PEP 654 ExceptionGroup) cross-frame unwind
def raise_group():
    raise ExceptionGroup("eg", [ValueError(1), TypeError(2)])


caught_vals = []
try:
    raise_group()
except* ValueError as eg:
    caught_vals.append(("V", [e.args for e in eg.exceptions]))
except* TypeError as eg:
    caught_vals.append(("T", [e.args for e in eg.exceptions]))
assert caught_vals == [("V", [(1,)]), ("T", [(2,)])], caught_vals

# sys.monitoring RAISE / EXCEPTION_HANDLED / PY_UNWIND parity
mon = sys.monitoring
TOOL = mon.DEBUGGER_ID
mon_events = []
mon.use_tool_id(TOOL, "v18_e4_test")
try:
    mon.register_callback(
        TOOL,
        mon.events.RAISE,
        lambda code, off, exc: mon_events.append(("RAISE", code.co_name, type(exc).__name__)),
    )
    mon.register_callback(
        TOOL,
        mon.events.EXCEPTION_HANDLED,
        lambda code, off, exc: mon_events.append(("HANDLED", code.co_name, type(exc).__name__)),
    )
    mon.register_callback(
        TOOL,
        mon.events.PY_UNWIND,
        lambda code, off, exc: mon_events.append(("UNWIND", code.co_name, type(exc).__name__)),
    )
    mon.set_events(
        TOOL,
        mon.events.RAISE | mon.events.EXCEPTION_HANDLED | mon.events.PY_UNWIND,
    )

    def mon_callee():
        raise ValueError

    def mon_caller():
        try:
            mon_callee()
        except ValueError:
            return "ok"

    assert mon_caller() == "ok"
finally:
    mon.set_events(TOOL, 0)
    mon.free_tool_id(TOOL)

assert ("RAISE", "mon_callee", "ValueError") in mon_events, mon_events
assert ("UNWIND", "mon_callee", "ValueError") in mon_events, mon_events
assert ("HANDLED", "mon_caller", "ValueError") in mon_events, mon_events

print("v18_e4_exc_unwind_and_shortiter ok")
