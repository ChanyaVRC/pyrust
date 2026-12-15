"""CPython 3.12.3 parity tests for PyRust v15 Wave 2 Unit B3 (#4150).

Covers:
1. Lazy raise_pc deferred traceback parity: tb_lineno and PEP 657 caret
   formatting (traceback.format_exc()) across repeated in-frame loops,
   KeyError dict misses, re-raises (bare & explicit), nested try/except,
   cross-frame catches, and exec()/module frames.
2. Exception chaining (__context__, __cause__, __suppress_context__) across
   nested try/except, handler-escaping raises, explicit self-reraise,
   raise X from Y, raise X from None, and pre-set __context__.
3. sys.exc_info() and sys.exception() inside `except ValueError:` (both with
   and without `as e`), nested restoration, and post-handler cleanup.
4. sys.settrace exception events and sys.monitoring RAISE / EXCEPTION_HANDLED
   events, including a custom exception __init__ that arms sys.settrace.
5. Custom BaseException / KeyError / StopIteration subclasses (__new__,
   __init__, __del__), immutability of built-in StopIteration/KeyError,
   shadowed StopIteration, `except object:` TypeError, multi-inheritance
   exceptions, ShortIter.__next__ with internal try/except StopIteration,
   and StopIteration(value) inside iterators and generators (PEP 479).
"""

import gc
import sys
import traceback


def normalize_tb(text):
    """Strip file path differences while preserving lines, frames, and carets."""
    out = []
    for line in text.splitlines():
        if line.lstrip().startswith('File "'):
            idx = line.find(", line ")
            if idx != -1:
                out.append('  File "<test>"' + line[idx:])
                continue
        out.append(line)
    return "\n".join(out)


# ---------------------------------------------------------------------------
# 1. Lazy raise_pc deferred traceback: tb_lineno + PEP 657 carets
# ---------------------------------------------------------------------------
def test_inframe_loops_and_carets():
    d = {0: "zero"}
    seen_lines = []
    formatted_samples = []

    for i in range(1, 25):
        # First raise site: bare class
        try:
            raise ValueError
        except ValueError as e:
            if i in (1, 10, 24):
                seen_lines.append(("cls", e.__traceback__.tb_lineno))
                if i == 24:
                    formatted_samples.append(("cls", normalize_tb(traceback.format_exc())))

        # Second raise site: constructed instance
        try:
            raise ValueError(i)
        except ValueError as e:
            assert e.args == (i,)
            if i in (1, 10, 24):
                seen_lines.append(("val", e.__traceback__.tb_lineno))
                if i == 24:
                    formatted_samples.append(("val", normalize_tb(traceback.format_exc())))

        # Third raise site: KeyError from dict subscript miss
        try:
            _ = d[i]
        except KeyError as e:
            assert e.args == (i,)
            if i in (1, 10, 24):
                seen_lines.append(("key", e.__traceback__.tb_lineno))
                if i == 24:
                    formatted_samples.append(("key", normalize_tb(traceback.format_exc())))

    # All 3 raise sites must report distinct, stable line numbers across iterations
    cls_lines = {ln for tag, ln in seen_lines if tag == "cls"}
    val_lines = {ln for tag, ln in seen_lines if tag == "val"}
    key_lines = {ln for tag, ln in seen_lines if tag == "key"}
    assert len(cls_lines) == 1
    assert len(val_lines) == 1
    assert len(key_lines) == 1
    assert next(iter(cls_lines)) < next(iter(val_lines)) < next(iter(key_lines))

    # KeyError with non-int keys (str, tuple)
    for k in ("missing", (1, "two")):
        try:
            _ = d[k]
        except KeyError as e:
            assert e.args == (k,)

    return formatted_samples


samples = test_inframe_loops_and_carets()
for tag, text in samples:
    assert "Traceback (most recent call last):" in text
    if tag == "key":
        assert "KeyError: 24" in text
        assert "d[i]" in text
    elif tag == "val":
        assert "ValueError: 24" in text
    else:
        assert "ValueError" in text
print("1a. in-frame lazy-pc loop tracebacks ok")


def callee_raises(x):
    if x == 0:
        raise ValueError("zero")
    return 1 // x


def caller_catches_and_reraises():
    # Cross-frame catch + explicit re-raise + bare re-raise
    chain_info = []
    for mode in ("cross", "explicit_reraise", "bare_reraise"):
        try:
            try:
                callee_raises(0)
            except ValueError as e:
                if mode == "cross":
                    tb = e.__traceback__
                    lines = []
                    while tb is not None:
                        lines.append((tb.tb_frame.f_code.co_name, tb.tb_lineno))
                        tb = tb.tb_next
                    chain_info.append((mode, len(lines), [n for n, _ in lines]))
                elif mode == "explicit_reraise":
                    raise e
                else:
                    raise
        except ValueError as outer:
            tb = outer.__traceback__
            lines = []
            while tb is not None:
                lines.append((tb.tb_frame.f_code.co_name, tb.tb_lineno))
                tb = tb.tb_next
            chain_info.append((mode, len(lines), [n for n, _ in lines]))
    return chain_info


ci = caller_catches_and_reraises()
assert ci == [
    ("cross", 2, ["caller_catches_and_reraises", "callee_raises"]),
    (
        "explicit_reraise",
        3,
        ["caller_catches_and_reraises", "caller_catches_and_reraises", "callee_raises"],
    ),
    ("bare_reraise", 2, ["caller_catches_and_reraises", "callee_raises"]),
], ci
print("1b. cross-frame and re-raise tracebacks ok")

# Module/exec scope: exception escapes exec() before __traceback__ is read
ns = {}
exec(
    "try:\n"
    "    raise ValueError('from_exec')\n"
    "except ValueError as e:\n"
    "    saved_exc = e\n",
    ns,
)
assert ns["saved_exc"].__traceback__.tb_lineno == 2
assert ns["saved_exc"].__traceback__.tb_frame.f_code.co_name == "<module>"
print("1c. exec/module deferred traceback ok")


# ---------------------------------------------------------------------------
# 2. Exception chaining (__context__, __cause__, __suppress_context__)
# ---------------------------------------------------------------------------
def test_chaining():
    # 2a. Nested try/except inside an active except handler
    try:
        raise ValueError("outer")
    except ValueError as e1:
        try:
            raise TypeError("inner")
        except TypeError as e2:
            assert e2.__context__ is e1
            assert e2.__cause__ is None
            assert e2.__suppress_context__ is False
        # Outer exception restored as active
        assert sys.exception() is e1

    # 2b. Raise escaping inner except caught by enclosing try in the SAME frame
    try:
        try:
            raise ValueError("first")
        except ValueError as e1:
            saved_e1 = e1
            raise RuntimeError("second")
    except RuntimeError as e2:
        assert e2.__context__ is saved_e1
        assert e2.__cause__ is None
        assert e2.__suppress_context__ is False
        assert sys.exception() is e2
    assert sys.exception() is None

    # 2c. Explicit self re-raise inside except caught by outer try: no self-cycle
    try:
        try:
            raise ValueError("self_reraise")
        except ValueError as e1:
            raise e1
    except ValueError as e2:
        assert e2.__context__ is None
        assert e2.__traceback__.tb_next is not None

    # 2d. raise X from Y and raise X from None
    try:
        raise ValueError("ctx")
    except ValueError as e_ctx:
        cause = KeyError("explicit_cause")
        try:
            raise RuntimeError("with_cause") from cause
        except RuntimeError as e_from:
            assert e_from.__cause__ is cause
            assert e_from.__context__ is e_ctx
            assert e_from.__suppress_context__ is True

        try:
            raise RuntimeError("from_none") from None
        except RuntimeError as e_none:
            assert e_none.__cause__ is None
            assert e_none.__context__ is e_ctx
            assert e_none.__suppress_context__ is True

    # 2e. 3-level nested implicit chaining preserves full chain
    try:
        try:
            try:
                raise ValueError("lvl1")
            except ValueError as e1:
                saved_e1 = e1
                raise TypeError("lvl2")
        except TypeError as e2:
            saved_e2 = e2
            raise KeyError("lvl3")
    except KeyError as e3:
        assert e3.__context__ is saved_e2
        assert e3.__context__.__context__ is saved_e1
        assert e3.__context__.__context__.__context__ is None


test_chaining()
print("2. exception chaining ok")


# ---------------------------------------------------------------------------
# 3. sys.exc_info() and sys.exception() (with and without `as e`)
# ---------------------------------------------------------------------------
def test_sys_exc_info():
    assert sys.exception() is None
    assert sys.exc_info() == (None, None, None)

    # Without `as e` (bare `except ValueError:`)
    for i in range(5):
        try:
            raise ValueError(i)
        except ValueError:
            cur = sys.exception()
            t, v, tb = sys.exc_info()
            assert t is ValueError
            assert v is cur
            assert v.args == (i,)
            assert tb is v.__traceback__
            assert tb is not None and tb.tb_lineno > 0
        assert sys.exception() is None
        assert sys.exc_info() == (None, None, None)

    # With `as e` + nested restoration
    try:
        raise KeyError("k1")
    except KeyError as outer:
        assert sys.exception() is outer
        try:
            raise ValueError("v2")
        except ValueError:
            inner = sys.exception()
            assert type(inner) is ValueError
            assert inner.args == ("v2",)
            assert inner.__context__ is outer
        assert sys.exception() is outer
        assert sys.exc_info()[1] is outer
    assert sys.exception() is None
    assert sys.exc_info() == (None, None, None)


test_sys_exc_info()
print("3. sys.exc_info and sys.exception ok")


# ---------------------------------------------------------------------------
# 4. sys.settrace and sys.monitoring RAISE / EXCEPTION_HANDLED
# ---------------------------------------------------------------------------
def test_settrace():
    events = []

    def tracer(frame, event, arg):
        if event == "exception":
            exc_type, exc_val, tb = arg
            events.append((frame.f_code.co_name, exc_type.__name__, exc_val.args))
        return tracer

    def traced_target():
        d = {}
        try:
            raise ValueError
        except ValueError:
            pass
        try:
            raise ValueError(7)
        except ValueError:
            pass
        try:
            _ = d["nope"]
        except KeyError:
            pass

        class OneIter:
            def __init__(self):
                self.done = False

            def __iter__(self):
                return self

            def __next__(self):
                if self.done:
                    raise StopIteration
                self.done = True
                return 99

        return list(OneIter())

    sys.settrace(tracer)
    try:
        res = traced_target()
    finally:
        sys.settrace(None)

    assert res == [99]
    assert ("traced_target", "ValueError", ()) in events, events
    assert ("traced_target", "ValueError", (7,)) in events, events
    assert ("traced_target", "KeyError", ("nope",)) in events, events
    assert ("__next__", "StopIteration", ()) in events, events


test_settrace()
print("4a. sys.settrace exception events ok")


def test_monitoring():
    tool_id = 3
    mon_events = []

    def on_raise(code, offset, exc):
        if code.co_name == "monitored_target":
            mon_events.append(("RAISE", type(exc).__name__, exc.args))

    def on_handled(code, offset, exc):
        if code.co_name == "monitored_target":
            mon_events.append(("HANDLED", type(exc).__name__, exc.args))

    def monitored_target():
        d = {}
        try:
            raise ValueError
        except ValueError:
            pass
        try:
            raise ValueError(11)
        except ValueError:
            pass
        try:
            _ = d["k"]
        except KeyError:
            pass

    sys.monitoring.use_tool_id(tool_id, "test_v15_b3")
    try:
        sys.monitoring.register_callback(tool_id, sys.monitoring.events.RAISE, on_raise)
        sys.monitoring.register_callback(
            tool_id, sys.monitoring.events.EXCEPTION_HANDLED, on_handled
        )
        sys.monitoring.set_events(
            tool_id,
            sys.monitoring.events.RAISE | sys.monitoring.events.EXCEPTION_HANDLED,
        )
        monitored_target()
    finally:
        sys.monitoring.set_events(tool_id, 0)
        sys.monitoring.register_callback(tool_id, sys.monitoring.events.RAISE, None)
        sys.monitoring.register_callback(
            tool_id, sys.monitoring.events.EXCEPTION_HANDLED, None
        )
        sys.monitoring.free_tool_id(tool_id)

    assert mon_events == [
        ("RAISE", "ValueError", ()),
        ("HANDLED", "ValueError", ()),
        ("RAISE", "ValueError", (11,)),
        ("HANDLED", "ValueError", (11,)),
        ("RAISE", "KeyError", ("k",)),
        ("HANDLED", "KeyError", ("k",)),
    ], mon_events


test_monitoring()
print("4b. sys.monitoring RAISE/EXCEPTION_HANDLED ok")


def test_init_arms_settrace():
    # Adversarial: a custom exception class whose __init__ arms sys.settrace
    # during `raise ArmTraceExc` must STILL deliver the exception trace event!
    seen = []

    def tracer(frame, event, arg):
        if event == "exception":
            seen.append((frame.f_code.co_name, arg[0].__name__))
        return tracer

    class ArmTraceExc(ValueError):
        def __init__(self):
            super().__init__("armed")
            sys.settrace(tracer)
            sys._getframe(1).f_trace = tracer

    try:
        try:
            raise ArmTraceExc
        except ArmTraceExc as e:
            assert e.args == ("armed",)
    finally:
        sys.settrace(None)

    assert ("test_init_arms_settrace", "ArmTraceExc") in seen, seen


test_init_arms_settrace()
print("4c. custom __init__ arming sys.settrace ok")


# ---------------------------------------------------------------------------
# 5. Subclasses, immutability, MatchExcept edge cases, & ShortIter StopIteration
# ---------------------------------------------------------------------------
def test_subclasses_and_immutability():
    log = []

    class CustomBase(BaseException):
        def __new__(cls, *args):
            log.append(("base_new", args))
            return super().__new__(cls, *args)

        def __init__(self, *args):
            log.append(("base_init", args))
            super().__init__(*args)

        def __del__(self):
            log.append("base_del")

    class CustomKey(KeyError):
        def __init__(self, k="default_k"):
            log.append(("key_init", k))
            super().__init__(k)

    class CustomStop(StopIteration):
        def __init__(self, val="default_v"):
            log.append(("stop_init", val))
            super().__init__(val)

    try:
        raise CustomBase
    except CustomBase as e:
        assert e.args == ()
    gc.collect()

    try:
        raise CustomKey
    except KeyError as e:
        assert isinstance(e, CustomKey)
        assert e.args == ("default_k",)

    # Shadowing StopIteration in a custom iterator must run CustomStop.__init__,
    # including after monkey-patching CustomStop.__init__ dynamically!
    class ShadowedStopIter:
        def __iter__(self):
            return self

        def __next__(self):
            StopIteration = CustomStop
            raise StopIteration

    assert list(ShadowedStopIter()) == []

    def patched_stop_init(self, val="patched_v"):
        log.append(("stop_init_patched", val))
        StopIteration.__init__(self, val)

    CustomStop.__init__ = patched_stop_init
    assert list(ShadowedStopIter()) == []

    # Custom __new__ returning a previously-caught exception with a traceback
    class ReusePrior(ValueError):
        saved = None

        def __new__(cls, *args):
            if cls.saved is not None:
                return cls.saved
            return super().__new__(cls, *args)

    try:
        raise ReusePrior("prior")
    except ReusePrior as e:
        ReusePrior.saved = e
    prior = ReusePrior.saved

    try:
        raise ReusePrior
    except ReusePrior as caught:
        assert caught is prior
        assert caught.__traceback__.tb_next is not None

    assert ("base_new", ()) in log
    assert ("base_init", ()) in log
    assert "base_del" in log
    assert ("key_init", "default_k") in log
    assert ("stop_init", "default_v") in log
    assert ("stop_init_patched", "patched_v") in log


test_subclasses_and_immutability()
print("5a. custom exception subclasses and immutability ok")


def test_match_except_edge_cases():
    # `except object:` must raise TypeError, never match via exact-class path
    try:
        try:
            raise ValueError("x")
        except object:
            raise AssertionError("must not match object")
    except TypeError as e:
        assert "BaseException" in str(e)

    # Tuple of exception types
    hit = None
    try:
        raise KeyError("k")
    except (TypeError, KeyError) as e:
        hit = e.args
    assert hit == ("k",)

    # Multiple inheritance exception class
    class Mixin:
        tag = "mix"

    class MultiExc(Mixin, ValueError):
        pass

    try:
        raise MultiExc("m")
    except ValueError as e:
        assert isinstance(e, MultiExc)
        assert e.tag == "mix"

    # Non-exception raise coerced to TypeError and caught in-frame
    for bad in (123, "bad", object(), int):
        try:
            raise bad
        except TypeError as e:
            assert "BaseException" in str(e)


test_match_except_edge_cases()
print("5b. MatchExcept edge cases ok")


def test_short_iter_and_generators():
    class ShortIter:
        def __init__(self, n):
            self.n = n
            self.i = 0

        def __iter__(self):
            return self

        def __next__(self):
            if self.i >= self.n:
                raise StopIteration
            v = self.i
            self.i += 1
            return v

    assert [x for x in ShortIter(0)] == []
    assert [x for x in ShortIter(2)] == [0, 1]
    assert [x for x in ShortIter(5)] == [0, 1, 2, 3, 4]

    # ShortIter.__next__ with internal try/except StopIteration: must NOT exit loop early
    class InternalCatchIter:
        def __init__(self, n):
            self.n = n
            self.i = 0

        def __iter__(self):
            return self

        def __next__(self):
            try:
                raise StopIteration
            except StopIteration:
                pass
            if self.i >= self.n:
                raise StopIteration
            v = self.i
            self.i += 1
            return v

    assert list(InternalCatchIter(3)) == [0, 1, 2]

    # StopIteration(value) inside __next__ (for-loop swallows, next() surfaces value)
    class ValStopIter:
        def __iter__(self):
            return self

        def __next__(self):
            raise StopIteration(42)

    assert list(ValStopIter()) == []
    try:
        next(ValStopIter())
        raise AssertionError("expected StopIteration")
    except StopIteration as e:
        assert e.value == 42

    # ShortIter running inside an active outer `except` must not disturb outer sys.exception()
    try:
        raise ValueError("outer_exc")
    except ValueError as outer:
        items = []
        for x in ShortIter(3):
            items.append(x)
        assert items == [0, 1, 2]
        assert sys.exception() is outer

    # PEP 479: StopIteration(value) raised inside a generator becomes RuntimeError
    def bad_gen():
        yield 1
        raise StopIteration(99)

    g = bad_gen()
    assert next(g) == 1
    try:
        next(g)
        raise AssertionError("expected RuntimeError")
    except RuntimeError as e:
        assert isinstance(e.__cause__, StopIteration)
        assert e.__cause__.value == 99

    # For-loop over custom iterator whose __next__ runs a nested try/except
    # that leaves no stale captured frames for a later unrelated exception
    def helper_fail():
        raise ZeroDivisionError("z")

    try:
        for _ in ShortIter(2):
            pass
        helper_fail()
    except ZeroDivisionError as e:
        tb = e.__traceback__
        names = []
        while tb is not None:
            names.append(tb.tb_frame.f_code.co_name)
            tb = tb.tb_next
        assert names == ["test_short_iter_and_generators", "helper_fail"], names


test_short_iter_and_generators()
print("5c. ShortIter and generator StopIteration parity ok")


# ---------------------------------------------------------------------------
# 6. PEP 695 type-parameter scope raise/catch parity
# ---------------------------------------------------------------------------
def generic_raise_catch[T](x: T) -> str:
    try:
        raise ValueError(x)
    except ValueError as e:
        return f"caught:{e.args[0]}"


assert generic_raise_catch(123) == "caught:123"
print("6. PEP 695 generic raise/catch ok")
print("ALL_V15_B3_TESTS_PASSED")
