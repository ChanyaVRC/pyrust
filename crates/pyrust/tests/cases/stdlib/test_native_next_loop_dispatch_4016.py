# Issue #4016: Direct native `__next__` dispatch in `IterNextCacheEntry` for
# `FOR_ITER` loops over native `pyrust_module` iterators (`array.array`,
# `csv.reader`, `re.finditer`, `io.StringIO`, `itertools`, etc.).
#
# Verifies 100% CPython 3.12.3 behavioral invariance across:
#   1. Subclasses of native iterables/iterators with Python `__next__` overrides
#      and non-descriptor `__next__` slots (ModuleFunction, primitive descriptors,
#      staticmethod/classmethod, properties);
#   2. Mid-loop `__next__` patching/deletion on subclasses, immutable native
#      class rejection, and mid-loop `__class__` swaps;
#   3. `sys.setprofile` and `sys.settrace` event log equality over native
#      iterator `for` loops (including arming/disarming mid-loop);
#   4. Exceptions raised inside native `__next__` (closed `StringIO`, malformed
#      `csv.reader` input, failing underlying iterator): exact type, message,
#      and traceback shape;
#   5. `break` + resume via `for`/`next()`, nested/re-entrant loops over the
#      same iterator, and `iter(callable, sentinel)`;
#   6. `StopIteration` subclass termination + regression sweeps on `array.array`,
#      `csv.reader`, `re.finditer`, `io.StringIO`, `io.BytesIO`, and `itertools`.

import array
import csv
import io
import itertools
import re
import sys
import traceback


def attempt(fn):
    try:
        return ("ok", fn())
    except BaseException as exc:
        return ("err", type(exc).__name__, str(exc))


# ── 1. Subclasses with Python `__next__` overrides & exotic `__next__` slots ─


class SubStringIOOverride(io.StringIO):
    def __init__(self, text):
        super().__init__(text)
        self.calls = 0

    def __next__(self):
        self.calls += 1
        line = super().__next__()
        return f"override[{self.calls}]:{line.strip()}"


sio_sub = SubStringIOOverride("alpha\nbeta\ngamma\n")
sub_lines = []
for line in sio_sub:
    sub_lines.append(line)
print("1a_sub_sio_override:", sub_lines, sio_sub.calls)


class SubIOBaseReadlineOverride(io.IOBase):
    def __init__(self, lines):
        self._lines = list(lines)

    def readline(self, size=-1):
        return self._lines.pop(0).upper() if self._lines else ""


iobase_rl = SubIOBaseReadlineOverride(["one\n", "two\n"])
print("1b_sub_iobase_readline:", [line for line in iobase_rl])


class SubArrayIterOverride(array.array):
    def __iter__(self):
        base_it = super().__iter__()

        class CustomIter:
            def __iter__(self):
                return self

            def __next__(self):
                return next(base_it) * 10

        return CustomIter()


arr_sub = SubArrayIterOverride("i", [1, 2, 3, 4])
print("1c_sub_array_override:", [x for x in arr_sub])


class SubArrayInherit(array.array):
    pass


print("1d_sub_array_inherit:", [x for x in SubArrayInherit("i", [5, 6, 7])])


class CustomNext:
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
        return v * v


print("1e_custom_next:", [x for x in CustomNext(5)])


# Non-MethodDescriptor `__next__` slots must keep exact CPython call semantics.
class ModuleFuncNext:
    def __iter__(self):
        return self

    __next__ = len


class PrimMethodNext:
    def __iter__(self):
        return self

    __next__ = str.upper


class PrimDunderNext:
    def __iter__(self):
        return self

    __next__ = list.__len__


class StaticMethodNext:
    count = 0

    def __iter__(self):
        return self

    @staticmethod
    def __next__():
        StaticMethodNext.count += 1
        if StaticMethodNext.count > 3:
            raise StopIteration
        return StaticMethodNext.count


class ClassMethodNext:
    count = 0

    def __iter__(self):
        return self

    @classmethod
    def __next__(cls):
        cls.count += 1
        if cls.count > 3:
            raise StopIteration
        return (cls.__name__, cls.count)


class PropertyNext:
    def __init__(self):
        self.items = [10, 20]

    def __iter__(self):
        return self

    @property
    def __next__(self):
        def step():
            if not self.items:
                raise StopIteration
            return self.items.pop(0)

        return step


print("1f_module_func_next:", attempt(lambda: list(ModuleFuncNext())))
print("1g_prim_method_next:", attempt(lambda: list(PrimMethodNext())))
print("1h_prim_dunder_next:", attempt(lambda: list(PrimDunderNext())))
print("1i_staticmethod_next:", [x for x in StaticMethodNext()])
print("1j_classmethod_next:", [x for x in ClassMethodNext()])
print("1k_property_next:", [x for x in PropertyNext()])


# ── 2. Mid-loop `__next__` patching/deletion & immutable native types ────────


class PatchableIO(io.StringIO):
    pass


patched_log = []
p_io = PatchableIO("L1\nL2\nL3\nL4\nL5\n")
for idx, line in enumerate(p_io):
    patched_log.append((idx, line.strip()))
    if idx == 0:
        # Native -> Python override mid-loop
        PatchableIO.__next__ = lambda self: "py1:" + io.StringIO.__next__(self)
    elif idx == 1:
        # Python -> different Python override mid-loop
        PatchableIO.__next__ = lambda self: "py2:" + io.StringIO.__next__(self)
    elif idx == 2:
        # Delete override -> back to inherited native `__next__` mid-loop
        del PatchableIO.__next__
print("2a_midloop_patch_delete:", patched_log)


# Mid-loop `__class__` swap between native-inherited and Python-overridden subclasses.
class SwapBase(io.StringIO):
    pass


class SwapPy(io.StringIO):
    def __next__(self):
        return "swapped:" + super().__next__()


swap_io = SwapBase("a\nb\nc\nd\n")
swap_out = []
for i, line in enumerate(swap_io):
    swap_out.append(line.strip())
    if i == 0:
        swap_io.__class__ = SwapPy
    elif i == 2:
        swap_io.__class__ = SwapBase
print("2b_midloop_class_swap:", swap_out)


# ── 3. `sys.setprofile` and `sys.settrace` event log equality ────────────────


def run_native_loops_profile(arr, sio, csv_it, re_it, iso_it):
    s = 0
    for x in arr:
        s += x
    sio_n = 0
    for line in sio:
        sio_n += len(line)
    csv_n = 0
    for row in csv_it:
        csv_n += len(row)
    re_n = 0
    for m in re_it:
        re_n += 1
    iso_s = 0
    for v in iso_it:
        iso_s += v
    return (s, sio_n, csv_n, re_n, iso_s)


class SubStringIOProfile(io.StringIO):
    def __next__(self):
        return "p:" + super().__next__()


def run_sub_override_loop():
    sub = SubStringIOProfile("p\nq\n")
    out = ""
    for line in sub:
        out += line
    return out


profile_events = []


def profiler(frame, event, arg):
    name = frame.f_code.co_name
    if name in ("run_native_loops_profile", "run_sub_override_loop", "__next__"):
        arg_name = getattr(arg, "__name__", None) if event.startswith("c_") else None
        profile_events.append((name, event, arg_name))


p_arr = array.array("i", [1, 2, 3])
p_sio = io.StringIO("x\nyy\n")
p_csv = csv.reader(["a,b", "1,2,3"])
p_re = re.finditer(r"\d+", "a1b22c333")
p_iso = itertools.islice(itertools.count(10), 3)

sys.setprofile(profiler)
try:
    prof_res = run_native_loops_profile(p_arr, p_sio, p_csv, p_re, p_iso)
    prof_sub_res = run_sub_override_loop()
finally:
    sys.setprofile(None)
print("3a_profile_result:", prof_res, prof_sub_res)
print("3b_profile_events:", profile_events)


def run_native_loops_trace():
    a = array.array("i", [1, 2, 3])
    s = 0
    for x in a:
        s += x
    sio = io.StringIO("x\ny\n")
    lines = []
    for line in sio:
        lines.append(line)
    rows = []
    for row in csv.reader(["a,b", "1,2"]):
        rows.append(row)
    matches = []
    for m in re.finditer(r"\d+", "a1b22c333"):
        matches.append(m.group(0))
    return (s, lines, rows, matches)


trace_events = []


def tracer(frame, event, arg):
    if frame.f_code.co_name == "run_native_loops_trace":
        trace_events.append(
            (event, frame.f_lineno - run_native_loops_trace.__code__.co_firstlineno)
        )
        return tracer
    return None


sys.settrace(tracer)
try:
    trace_res = run_native_loops_trace()
finally:
    sys.settrace(None)
print("3c_trace_result:", trace_res)
print("3d_trace_events:", trace_events)


# Arming setprofile and settrace MID-LOOP over a native iterator.
mid_prof_events = []


def mid_helper(v):
    return v + 1


def mid_profiler(frame, event, arg):
    name = frame.f_code.co_name
    if name in ("mid_loop_profile_target", "mid_helper"):
        arg_name = getattr(arg, "__name__", None) if event.startswith("c_") else None
        mid_prof_events.append((name, event, arg_name))


def mid_loop_profile_target():
    total = 0
    for x in array.array("i", [10, 20, 30, 40]):
        if x == 20:
            sys.setprofile(mid_profiler)
        total += mid_helper(x)
        if x == 30:
            sys.setprofile(None)
    return total


print("3e_midloop_profile:", mid_loop_profile_target(), mid_prof_events)


mid_trace_events = []


def mid_tracer(frame, event, arg):
    name = frame.f_code.co_name
    if name == "mid_helper":
        mid_trace_events.append((name, event))
        return mid_tracer
    return None


def mid_loop_trace_target():
    total = 0
    sio = io.StringIO("a\nb\nc\nd\n")
    for i, line in enumerate(sio):
        if i == 1:
            sys.settrace(mid_tracer)
        total += mid_helper(len(line))
        if i == 2:
            sys.settrace(None)
    return total


print("3f_midloop_trace:", mid_loop_trace_target(), mid_trace_events)


# ── 4. Exceptions raised inside native `__next__` (type, message, traceback) ─


def close_sio_mid_loop():
    sio = io.StringIO("first\nsecond\nthird\n")
    seen = []
    for line in sio:
        seen.append(line)
        sio.close()
    return seen


try:
    close_sio_mid_loop()
except Exception as exc:
    tb = traceback.extract_tb(exc.__traceback__)
    print(
        "4a_closed_sio_exc:",
        type(exc).__name__,
        str(exc),
        [(f.name, f.line) for f in tb],
    )


def malformed_csv_field_limit():
    old = csv.field_size_limit(4)
    try:
        rows = []
        for row in csv.reader(["a,b", "toolongfield,2"]):
            rows.append(row)
        return rows
    finally:
        csv.field_size_limit(old)


try:
    malformed_csv_field_limit()
except Exception as exc:
    tb = traceback.extract_tb(exc.__traceback__)
    print(
        "4b_csv_limit_exc:",
        type(exc).__module__,
        type(exc).__name__,
        str(exc),
        [(f.name, f.line) for f in tb],
    )


def csv_strict_unclosed_quote():
    rows = []
    for row in csv.reader(['"a,b', "still_open"], strict=True):
        rows.append(row)
    return rows


try:
    csv_strict_unclosed_quote()
except Exception as exc:
    tb = traceback.extract_tb(exc.__traceback__)
    print(
        "4c_csv_strict_exc:",
        type(exc).__name__,
        str(exc),
        [(f.name, f.line) for f in tb],
    )


def csv_inner_python_exc():
    def bad_source():
        yield "a,1"
        yield "b,2"
        raise KeyError("inner_boom")

    rows = []
    for row in csv.reader(bad_source()):
        rows.append(row)
    return rows


try:
    csv_inner_python_exc()
except Exception as exc:
    tb = traceback.extract_tb(exc.__traceback__)
    print(
        "4d_csv_inner_exc:",
        type(exc).__name__,
        str(exc),
        [(f.name, f.line) for f in tb],
    )


# ── 5. `break` + resume, nested/re-entrant loops, `iter(callable, sentinel)` ─


def test_break_and_resume(label, it):
    first_part = []
    for item in it:
        first_part.append(item)
        if len(first_part) == 2:
            break
    mid_next = next(it)
    rest = []
    for item in it:
        rest.append(item)
    tail_default = next(it, "<EOF>")
    print(f"5a_break_resume_{label}:", first_part, mid_next, rest, tail_default)


test_break_and_resume("array", iter(array.array("i", [1, 2, 3, 4, 5])))
test_break_and_resume("sio", io.StringIO("a\nb\nc\nd\ne\n"))
test_break_and_resume("csv", csv.reader(["1,a", "2,b", "3,c", "4,d", "5,e"]))
test_break_and_resume(
    "re_finditer",
    (m.group(0) for m in re.finditer(r"\w+", "one two three four five")),
)
# Direct re.finditer break + resume without generator wrapper
re_it = re.finditer(r"\d+", "1 2 3 4 5")
re_first = []
for m in re_it:
    re_first.append(m.group(0))
    if len(re_first) == 2:
        break
re_mid = next(re_it).group(0)
re_rest = [m.group(0) for m in re_it]
print("5a_break_resume_re_direct:", re_first, re_mid, re_rest, next(re_it, "<EOF>"))


# Nested / re-entrant loops sharing the exact same native iterator.
def test_nested_same_iter(label, it, transform=lambda x: x):
    pairs = []
    for outer in it:
        inner_seen = []
        for inner in it:
            inner_seen.append(transform(inner))
            if len(inner_seen) == 2:
                break
        pairs.append((transform(outer), inner_seen))
    print(f"5b_nested_same_{label}:", pairs)


test_nested_same_iter("array", iter(array.array("i", [1, 2, 3, 4, 5, 6, 7])))
test_nested_same_iter("sio", io.StringIO("1\n2\n3\n4\n5\n6\n7\n"), str.strip)
test_nested_same_iter("csv", csv.reader(["1", "2", "3", "4", "5", "6", "7"]))
test_nested_same_iter(
    "re", re.finditer(r"\d+", "1 2 3 4 5 6 7"), lambda m: m.group(0)
)
test_nested_same_iter("islice", itertools.islice(itertools.count(1), 7))


# `iter(callable, sentinel)`
call_seq = iter([10, 20, 30, -1, 40])
print("5c_callable_sentinel:", [x for x in iter(lambda: next(call_seq), -1)])


# ── 6. `StopIteration` subclass + regression sweeps ──────────────────────────


class CustomStop(StopIteration):
    pass


class SubStopIO(io.StringIO):
    def __next__(self):
        try:
            return super().__next__()
        except StopIteration:
            raise CustomStop("done_custom")


sub_stop_out = []
for line in SubStopIO("x\ny\n"):
    sub_stop_out.append(line.strip())
print("6a_stopiter_subclass_sio:", sub_stop_out)


class CustomStopSource:
    def __init__(self):
        self.rows = ["a,1", "b,2"]

    def __iter__(self):
        return self

    def __next__(self):
        if not self.rows:
            raise CustomStop("csv_done")
        return self.rows.pop(0)


print("6b_stopiter_subclass_csv:", [row for row in csv.reader(CustomStopSource())])
print(
    "6c_stopiter_subclass_islice:",
    [x for x in itertools.islice(CustomStopSource(), 10)],
)


# Ensure StopIteration frames from native loops do NOT leak into a later exception.
def loop_then_boom():
    for _ in array.array("i", [1, 2, 3]):
        pass
    for _ in io.StringIO("a\nb\n"):
        pass
    for _ in csv.reader(["1,2", "3,4"]):
        pass
    raise RuntimeError("clean_tb")


try:
    loop_then_boom()
except RuntimeError as exc:
    tb = traceback.extract_tb(exc.__traceback__)
    print("6d_no_tb_leak:", str(exc), [(f.name, f.line) for f in tb])


# Regression sweeps across native iterator types.
print("6e_array_i:", [x for x in array.array("i", range(-3, 4))])
print("6f_array_d:", [x for x in array.array("d", [0.5, 1.5, 2.5])])
print("6g_array_B:", [x for x in array.array("B", [0, 127, 255])])
print("6h_array_empty:", [x for x in array.array("i")])
print("6i_sio_empty:", [x for x in io.StringIO("")])
print("6j_sio_newlines:", [x for x in io.StringIO("a\rb\r\nc\nd")])
print("6k_bio:", [x for x in io.BytesIO(b"b1\nb2\nb3")])
print("6l_csv_quoted:", [r for r in csv.reader(['"a,b",c', 'd,"e""f"'])])
print("6m_csv_empty:", [r for r in csv.reader([])])
print(
    "6n_re_finditer:",
    [(m.group(0), m.span()) for m in re.finditer(r"[a-z]+|\d+", "abc123def45")],
)
print("6o_re_empty:", [m.group(0) for m in re.finditer(r"xyz", "abc")])
print("6p_itertools_count_islice:", [x for x in itertools.islice(itertools.count(10, 3), 5)])
print("6q_itertools_combinations:", [x for x in itertools.combinations("ABCD", 2)])
print("6r_itertools_chain:", [x for x in itertools.chain([1, 2], (3, 4), array.array("i", [5, 6]))])
