# Issue #4107 (v13 Z1): native-module CallMethod inline cache reusing
# PlainClassPlan / UserFunction / Builtin dispatch.
# Verifies 100% CPython 3.12.3 behavioral parity across invalidation,
# monkeypatching, reload, polymorphism, register survival, metaclass __call__,
# profiling/tracing/monitoring, tracebacks, sys._getframe, argument errors,
# PEP 562 __getattr__, ModuleType subclasses, and RecursionError depth.
import datetime
import importlib
import io
import math
import sys
import traceback
import types


def err(fn):
    try:
        return ("ok", fn())
    except BaseException as e:
        return ("err", type(e).__name__, str(e))


def tb_frames(tb, base):
    rows = []
    cur = tb
    while cur is not None:
        rows.append((cur.tb_lineno - base, cur.tb_frame.f_code.co_name))
        cur = cur.tb_next
    carets = []
    for entry in traceback.format_tb(tb):
        lines = entry.splitlines()
        # Keep the source line and any PEP 657 caret line, stripping file/line header.
        carets.append(tuple(lines[1:]))
    return rows, carets


BASE = sys._getframe().f_lineno


# 1. Warm loops across native-module PlainClass, Builtin, and UserFunction targets.
def warm_targets():
    dates = [datetime.date(2024, 5, 10 + i) for i in range(5)]
    dts = [datetime.datetime(2024, 5, 17, 12, i) for i in range(5)]
    tds = [datetime.timedelta(i) for i in range(5)]
    tds_kw = [datetime.timedelta(days=i) for i in range(5)]
    bios = [io.BytesIO().getvalue() for _ in range(5)]
    sios = [io.StringIO().getvalue() for _ in range(5)]
    sqrts = [math.sqrt(float(i * i)) for i in range(1, 6)]
    return (
        [d.isoformat() for d in dates],
        [dt.isoformat() for dt in dts],
        [td.days for td in tds],
        [td.days for td in tds_kw],
        bios,
        sios,
        sqrts,
    )


print("warm", warm_targets())


# 2. Monkeypatch mid-loop, restore, del (AttributeError wording), then restore again.
def monkeypatch_loop():
    orig_date = datetime.date
    out = []

    def call_site(y, m, d):
        return datetime.date(y, m, d)

    class FakeDate:
        def __init__(self, y, m, d):
            self.tag = ("fake", y, m, d)

        def __repr__(self):
            return repr(self.tag)

    try:
        for i in range(6):
            if i == 2:
                datetime.date = FakeDate
            elif i == 4:
                datetime.date = orig_date
            out.append(repr(call_site(2024, 5, 10 + i)))

        del datetime.date
        out.append(err(lambda: call_site(2024, 5, 20)))

        datetime.date = orig_date
        out.append(repr(call_site(2024, 5, 21)))
        out.append(repr(call_site(2024, 5, 22)))
    finally:
        datetime.date = orig_date
    return out


print("monkeypatch", monkeypatch_loop())


# 3. importlib.reload(datetime) and sys.modules['datetime'] replacement.
def reload_and_sys_modules():
    orig_mod = sys.modules["datetime"]
    orig_date = datetime.date
    out = []

    def make_via_mod(mod, day):
        return mod.date(2024, 6, day)

    try:
        for d in range(1, 4):
            out.append(make_via_mod(datetime, d).isoformat())

        reloaded = importlib.reload(datetime)
        for d in range(4, 7):
            out.append(make_via_mod(reloaded, d).isoformat())

        class ReplacementMod(types.ModuleType):
            pass

        fake_mod = ReplacementMod("datetime")
        fake_mod.date = lambda y, m, d: f"replaced:{y}-{m}-{d}"
        sys.modules["datetime"] = fake_mod
        import datetime as dt_alias

        out.append(make_via_mod(dt_alias, 7))
        out.append(make_via_mod(dt_alias, 8))
    finally:
        sys.modules["datetime"] = orig_mod
        orig_mod.date = orig_date
    return out


print("reload", reload_and_sys_modules())


# 4. Polymorphic loop over two distinct native modules [m1, m2] at the same call site.
def polymorphic_modules():
    math._poly_fn_4107 = lambda x: ("math", x + 1)
    io._poly_fn_4107 = lambda x: ("io", x * 2)
    try:
        mods = [math, io]
        out = []
        for i in range(10):
            m = mods[i & 1]
            out.append(m._poly_fn_4107(i))
        return out
    finally:
        del math._poly_fn_4107
        del io._poly_fn_4107


print("poly", polymorphic_modules())


# 5. Fast-local receiver survival (obj != dst must never clobber receiver register).
def fast_local_survival():
    m = datetime
    io_m = io
    math_m = math
    results = []
    for i in range(5):
        r1 = m.date(2024, 5, 10 + i)
        assert m is datetime
        r2 = io_m.BytesIO(b"ab")
        assert io_m is io
        r3 = math_m.sqrt(9.0)
        assert math_m is math
        results.append((r1.day, r2.getvalue(), r3))
    return results


print("survival", fast_local_survival())


# 6. Metaclass __call__ on a class placed on a native module (initial & added mid-loop).
def metaclass_call():
    class Meta(type):
        def __call__(cls, *args):
            return ("meta_call", cls.__name__, args)

    class WithMeta(metaclass=Meta):
        def __init__(self, x):
            self.x = x

    class DynamicMeta(type):
        pass

    class PlainThenMeta(metaclass=DynamicMeta):
        def __init__(self, x):
            self.x = x

    math._with_meta_4107 = WithMeta
    math._dyn_meta_4107 = PlainThenMeta
    try:
        r_init = [math._with_meta_4107(i) for i in range(4)]
        r_dyn = []
        for i in range(6):
            if i == 3:
                DynamicMeta.__call__ = lambda cls, *a: ("dyn_meta", cls.__name__, a)
            val = math._dyn_meta_4107(i)
            r_dyn.append(val if isinstance(val, tuple) else ("plain", val.x))
        return r_init, r_dyn
    finally:
        del math._with_meta_4107
        del math._dyn_meta_4107


print("metaclass", metaclass_call())


# 7. sys.setprofile, sys.settrace, and sys.monitoring armed mid-loop.
def hooks_mid_loop():
    def py_inc(x):
        return x + 1

    math._py_inc_4107 = py_inc

    def run_calls(n):
        acc = []
        for i in range(n):
            acc.append(
                (
                    datetime.date(2024, 5, 1 + i).day,
                    math.sqrt(4.0),
                    math._py_inc_4107(i),
                )
            )
        return acc

    try:
        # Warm caches first.
        warm = run_calls(3)

        # sys.setprofile armed mid-loop.
        prof_events = []

        def profiler(frame, event, arg):
            if event in ("call", "return") and frame.f_code.co_name == "py_inc":
                prof_events.append((event, frame.f_code.co_name))
            elif event in ("c_call", "c_return"):
                name = getattr(arg, "__name__", None)
                if name == "sqrt":
                    prof_events.append((event, name))

        sys.setprofile(profiler)
        try:
            r_prof = run_calls(2)
        finally:
            sys.setprofile(None)

        # sys.settrace armed mid-loop.
        trace_events = []

        def tracer(frame, event, arg):
            if frame.f_code.co_name == "py_inc" and event in ("call", "return"):
                trace_events.append((event, frame.f_code.co_name))
            return tracer

        sys.settrace(tracer)
        try:
            r_trace = run_calls(2)
        finally:
            sys.settrace(None)

        # sys.monitoring armed mid-loop (PEP 669).
        mon_events = []
        tool_id = 3
        sys.monitoring.use_tool_id(tool_id, "test_4107")
        try:
            sys.monitoring.register_callback(
                tool_id,
                sys.monitoring.events.PY_START,
                lambda code, offset: mon_events.append(("py_start", code.co_name))
                if code.co_name == "py_inc"
                else None,
            )
            sys.monitoring.register_callback(
                tool_id,
                sys.monitoring.events.PY_RETURN,
                lambda code, offset, retval: mon_events.append(
                    ("py_return", code.co_name, retval)
                )
                if code.co_name == "py_inc"
                else None,
            )
            sys.monitoring.set_events(
                tool_id,
                sys.monitoring.events.PY_START | sys.monitoring.events.PY_RETURN,
            )
            r_mon = run_calls(2)
        finally:
            sys.monitoring.set_events(tool_id, 0)
            sys.monitoring.free_tool_id(tool_id)

        # After disarming hooks, warm cache resumes cleanly.
        after = run_calls(2)
        return warm, r_prof, prof_events, r_trace, trace_events, r_mon, mon_events, after
    finally:
        del math._py_inc_4107


print("hooks", hooks_mid_loop())


# 8. Exceptions inside __init__ / __new__, sys._getframe(1).f_lineno, and carets.
def frames_and_tracebacks():
    seen_lines = []

    class BoomInit:
        def __init__(self, should_fail):
            seen_lines.append(("init", sys._getframe(1).f_lineno - BASE))
            if should_fail:
                raise RuntimeError("boom in __init__")

    class BoomNew:
        def __new__(cls, should_fail):
            seen_lines.append(("new", sys._getframe(1).f_lineno - BASE))
            if should_fail:
                raise RuntimeError("boom in __new__")
            return super().__new__(cls)

    def inspect_fn(x):
        seen_lines.append(("fn", sys._getframe(1).f_lineno - BASE))
        if x < 0:
            raise ValueError("neg")
        return x

    class BadIndex:
        def __index__(self):
            seen_lines.append(("index", sys._getframe(1).f_lineno - BASE))
            raise ValueError("bad index")

    math._BoomInit_4107 = BoomInit
    math._BoomNew_4107 = BoomNew
    math._inspect_fn_4107 = inspect_fn
    try:
        # Warm each site first, then trigger exception on the warm hit.
        for _ in range(3):
            math._BoomInit_4107(False)
            math._BoomNew_4107(False)
            math._inspect_fn_4107(1)
            datetime.date(2024, 5, 17)

        tb_out = []
        try:
            math._BoomInit_4107(True)
        except RuntimeError as e:
            tb_out.append(("init", str(e), tb_frames(e.__traceback__, BASE)))

        try:
            math._BoomNew_4107(True)
        except RuntimeError as e:
            tb_out.append(("new", str(e), tb_frames(e.__traceback__, BASE)))

        try:
            math._inspect_fn_4107(-1)
        except ValueError as e:
            tb_out.append(("fn", str(e), tb_frames(e.__traceback__, BASE)))

        try:
            datetime.date(BadIndex(), 5, 17)
        except ValueError as e:
            tb_out.append(("index", str(e), tb_frames(e.__traceback__, BASE)))

        return seen_lines, tb_out
    finally:
        del math._BoomInit_4107
        del math._BoomNew_4107
        del math._inspect_fn_4107


print("frames", frames_and_tracebacks())


# 9. Argument errors and keyword calls (CallMethodKw unchanged).
def arg_errors_and_kwargs():
    def call_bytesio_bad():
        return io.BytesIO(b"x", 1)

    def call_bytesio_bare_bad():
        cls = io.BytesIO
        return cls(b"x", 1)

    def call_date_bad():
        return datetime.date(2024, 13, 1)

    def call_sqrt_bad():
        return math.sqrt(-1.0)

    b1 = err(call_bytesio_bad)
    b2 = err(call_bytesio_bad)
    b_bare = err(call_bytesio_bare_bad)
    out = [
        (b1[0], b1[1], "takes at most 1 argument (2 given)" in b1[2], b1 == b2 == b_bare),
        err(call_date_bad),
        err(call_date_bad),
        err(call_sqrt_bad),
        err(call_sqrt_bad),
        datetime.date(year=2024, month=5, day=17).isoformat(),
        datetime.timedelta(days=2, hours=3).total_seconds(),
    ]
    return out


print("errors", arg_errors_and_kwargs())


# 10. PEP 562 module __getattr__ (must stay uncached) and ModuleType subclass.
def pep562_and_subclass():
    counter = [0]

    def dyn_getattr(name):
        if name == "_dyn_counter_4107":
            counter[0] += 1
            n = counter[0]
            return lambda: n
        raise AttributeError(f"module 'math' has no attribute {name!r}")

    math.__getattr__ = dyn_getattr
    try:
        pep_out = [math._dyn_counter_4107() for _ in range(5)]
    finally:
        del math.__getattr__

    sub_log = []

    class CustomModule(types.ModuleType):
        def __getattribute__(self, name):
            if name == "ping":
                sub_log.append(len(sub_log))
                return lambda x: ("sub", x, len(sub_log))
            return super().__getattribute__(name)

    cm = CustomModule("custom_4107")
    sub_out = [cm.ping(i) for i in range(5)]
    return pep_out, sub_out, sub_log


print("pep562_sub", pep562_and_subclass())


# 11. User functions on native module: 0-arg, multi-arg, defaults, variadic, recursive.
def user_fn_variants():
    def zero():
        return 42

    def with_default(a, b=10):
        return a + b

    def variadic(*args):
        return sum(args)

    def fact(n):
        if n <= 1:
            return 1
        return n * fact(n - 1)

    def with_try(x):
        try:
            return 100 // x
        except ZeroDivisionError:
            return -1

    math._u_zero = zero
    math._u_def = with_default
    math._u_var = variadic
    math._u_fact = fact
    math._u_try = with_try
    try:
        out = []
        for i in range(4):
            out.append(
                (
                    math._u_zero(),
                    math._u_def(i),
                    math._u_def(i, 5),
                    math._u_var(1, 2, i),
                    math._u_fact(5),
                    math._u_try(i),
                )
            )
        return out
    finally:
        del math._u_zero
        del math._u_def
        del math._u_var
        del math._u_fact
        del math._u_try


print("user_fns", user_fn_variants())


# 12. RecursionError depth parity for PythonInit via module attribute call vs bare call.
def recursion_parity():
    old_limit = sys.getrecursionlimit()
    sys.setrecursionlimit(80)
    try:
        bare_depth = [0]

        class BareRec:
            def __init__(self):
                bare_depth[0] += 1
                BareRec()

        mod_depth = [0]

        class ModRec:
            def __init__(self):
                mod_depth[0] += 1
                math._ModRec_4107()

        math._ModRec_4107 = ModRec
        try:
            bare_caught = False
            try:
                BareRec()
            except RecursionError:
                bare_caught = True

            mod_caught = False
            try:
                math._ModRec_4107()
            except RecursionError:
                mod_caught = True

            return bare_caught, mod_caught, bare_depth[0] == mod_depth[0]
        finally:
            del math._ModRec_4107
    finally:
        sys.setrecursionlimit(old_limit)


print("recursion", recursion_parity())
