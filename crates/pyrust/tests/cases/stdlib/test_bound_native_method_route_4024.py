# Issue #4024: direct bound native-method call route in `DirectBoundMethod`
# (`m = sio.readline; m()`, `ap = arr.append; ap(x)`, `se = pat.search; se(s)`).
#
# Verifies CPython 3.12.3 behavioural invariance of stored bound methods of
# native `pyrust_module` class instances called at plain `Call` sites:
#   1. Results and receiver state across `io`, `array`, `re`, `collections`,
#      `csv` bound methods, including calls inside loops and comprehensions;
#   2. Subclass receivers (inherited native methods), instance-dict shadowing
#      after binding, and `__class__` reassignment between calls;
#   3. Wrong arity, wrong argument types, and keyword arguments: exact
#      `TypeError` wording (cases whose wording already matches CPython; the
#      route's equality with the uncached path for every arity is pinned by
#      the Rust unit tests in `direct_method_sites.rs`);
#   4. `sys.setprofile` Python-frame and `sys.settrace` event logs over bound
#      native calls (including frames a native method creates), armed before
#      the call or mid-loop;
#   5. Polymorphic call sites alternating native, list/set/dict, deque, and
#      user bound methods;
#   6. Exceptions raised inside bound native methods (closed `StringIO`,
#      failing `re.sub` callbacks, failing `array.extend` iterables): exact
#      type, message, and traceback shape, plus the caller line observed by
#      Python frames the native body creates.

import array
import collections
import csv
import io
import re
import sys
import traceback


def attempt(fn):
    try:
        return ("ok", fn())
    except BaseException as exc:
        return ("err", type(exc).__name__, str(exc))


def call0(m):
    return m()


def call1(m, x):
    return m(x)


def call2(m, x, y):
    return m(x, y)


# ── 1. Results and receiver state ────────────────────────────────────────────


def stringio_bound():
    sio = io.StringIO("alpha\nbeta\ngamma\n")
    readline = sio.readline
    tell = sio.tell
    out = []
    for _ in range(4):
        out.append((readline(), tell()))
    seek = sio.seek
    write = sio.write
    getvalue = sio.getvalue
    seek(0)
    write("ALPHA")
    out.append((tell(), getvalue()))
    read = sio.read
    seek(6)
    out.append((read(2), read(), read()))
    return out


print("1a_stringio:", stringio_bound())


def array_bound():
    arr = array.array("i")
    ap = arr.append
    for idx in range(6):
        ap(idx * idx)
    pop = arr.pop
    index = arr.index
    count = arr.count
    tolist = arr.tolist
    extend = arr.extend
    extend([7, 7])
    return (tolist(), pop(), pop(0), index(9), count(7), len(arr))


print("1b_array:", array_bound())


def re_bound():
    pat = re.compile(r"(\d+)-(\w+)")
    search = pat.search
    match = pat.match
    findall = pat.findall
    sub = pat.sub
    split = pat.split
    out = []
    for text in ["x 12-ab y", "34-cd", "nothing", "56-ef 78-gh"]:
        m = search(text)
        out.append(m.groups() if m else None)
        m = match(text)
        out.append(m.group(0) if m else None)
    out.append(findall("1-a 2-b 3-c"))
    out.append(sub(r"\2:\1", "1-a 2-b"))
    out.append(split("p1-aq2-br"))
    out.append(search("zz 9-q", 3).span())
    return out


print("1c_re:", re_bound())


def deque_bound():
    dq = collections.deque([1, 2, 3], maxlen=6)
    extend = dq.extend
    rotate = dq.rotate
    count = dq.count
    index = dq.index
    remove = dq.remove
    appendleft = dq.appendleft
    extend([4, 5])
    rotate(2)
    appendleft(0)
    remove(3)
    return (list(dq), count(4), index(5))


print("1d_deque:", deque_bound())


def csv_bound():
    sio = io.StringIO()
    writerow = csv.writer(sio, lineterminator="\n").writerow
    for row in (["a", "b"], [1, "x,y"], []):
        writerow(row)
    return sio.getvalue()


print("1e_csv:", repr(csv_bound()))


def comprehension_bound():
    sio = io.StringIO("".join("l%d\n" % idx for idx in range(5)))
    readline = sio.readline
    lines = [readline().strip() for _ in range(6)]
    arr = array.array("d")
    ap = arr.append
    [ap(idx / 2) for idx in range(4)]
    return lines, arr.tolist()


print("1f_comprehension:", comprehension_bound())


# Fresh bound-method objects at the same site, on distinct receivers.
def fresh_objects():
    out = []
    for text in ["one\n", "two\nthree\n", ""]:
        sio = io.StringIO(text)
        out.append(call0(sio.readline))
        out.append(call0(sio.tell))
    return out


print("1g_fresh_objects:", fresh_objects())


# ── 2. Subclasses, shadowing, `__class__` reassignment ───────────────────────


class SubIO(io.StringIO):
    pass


class OtherSubIO(io.StringIO):
    pass


class SubArray(array.array):
    pass


def subclass_bound():
    sub = SubIO("s1\ns2\ns3\n")
    rl = sub.readline
    out = [rl(), call0(rl)]
    sa = SubArray("i", [1])
    ap = sa.append
    for idx in range(3):
        ap(idx)
    out.append(sa.tolist())
    return out


print("2a_subclass:", subclass_bound())


def shadow_after_bind():
    sub = SubIO("p\nq\nr\n")
    rl = sub.readline
    first = rl()
    sub.readline = lambda: "instance"
    return (first, rl(), sub.readline(), rl())


print("2b_shadow:", shadow_after_bind())


def class_swap_between_inheriting():
    obj = SubIO("1\n2\n3\n4\n5\n")
    rl = obj.readline
    out = []
    for idx in range(5):
        out.append((type(obj).__name__, rl()))
        obj.__class__ = OtherSubIO if idx % 2 == 0 else SubIO
    return out


print("2c_class_swap:", class_swap_between_inheriting())


def unrelated_class_mutation():
    sub = SubIO("m1\nm2\nm3\n")
    rl = sub.readline
    out = []
    for idx in range(3):
        SubIO.counter = idx
        OtherSubIO.flag = idx
        out.append(rl())
    del SubIO.counter
    return out


print("2d_unrelated_mutation:", unrelated_class_mutation())


# ── 3. Arity, argument types, keywords ───────────────────────────────────────


def arity_errors():
    sio = io.StringIO("abc\ndef\n")
    rl = sio.readline
    tl = sio.tell
    arr = array.array("i")
    ap = arr.append
    se = re.compile(r"\d+").search
    ro = collections.deque([1, 2, 3]).rotate
    cases = [
        lambda: rl("x"),
        lambda: rl(2),
        lambda: tl(),
        lambda: ap(),
        lambda: ap(1, 2),
        lambda: ap("x"),
        lambda: ap(x=1),
        lambda: ap(2**40),
        lambda: se(),
        lambda: se(string="a12").group(0),
        lambda: se("a12", 0, 10, 5),
        lambda: se(12),
        lambda: ro("x"),
    ]
    out = []
    for case in cases:
        out.append(attempt(case))
    return out


for label, result in zip("abcdefghijklm", arity_errors()):
    print("3" + label + "_arity:", result)


# ── 4. setprofile / settrace event logs ──────────────────────────────────────


def upper_cb(match):
    return match.group(0).upper()


def profile_target():
    sio = io.StringIO("x\nyy\n")
    rl = sio.readline
    arr = array.array("i")
    ap = arr.append
    sub = re.compile("y+").sub
    total = 0
    for _ in range(3):
        total += len(rl())
        ap(total)
    return (total, arr.tolist(), sub(upper_cb, "xyyzy"))


profile_events = []
PROFILED = {"profile_target", "upper_cb"}


# Python-frame `call` / `return` events, including frames a bound native
# method creates (`sub(upper_cb, ...)`).
def profiler(frame, event, arg):
    if frame.f_code.co_name in PROFILED and event in ("call", "return"):
        profile_events.append(
            (event, frame.f_code.co_name, arg if event == "return" else None)
        )


sys.setprofile(profiler)
try:
    prof_result = profile_target()
finally:
    sys.setprofile(None)
print("4a_profile_result:", prof_result)
print("4b_profile_events:", profile_events)


trace_events = []


def tracer(frame, event, arg):
    if frame.f_code.co_name in PROFILED:
        trace_events.append(
            (
                event,
                frame.f_code.co_name,
                frame.f_lineno - frame.f_code.co_firstlineno,
            )
        )
        return tracer
    return None


sys.settrace(tracer)
try:
    trace_result = profile_target()
finally:
    sys.settrace(None)
print("4c_trace_result:", trace_result)
print("4d_trace_events:", trace_events)


mid_events = []


def mid_profiler(frame, event, arg):
    if frame.f_code.co_name == "upper_cb" and event in ("call", "return"):
        mid_events.append((event, arg if event == "return" else None))


def mid_loop_target():
    sub = re.compile("[a-e]").sub
    rl = io.StringIO("a\nb\nc\nd\ne\n").readline
    lines = []
    for idx in range(5):
        if idx == 1:
            sys.setprofile(mid_profiler)
        lines.append(sub(upper_cb, rl()))
        if idx == 3:
            sys.setprofile(None)
    return lines


print("4e_midloop_profile:", mid_loop_target(), mid_events)


mid_trace = []


def mid_tracer(frame, event, arg):
    if frame.f_code.co_name == "traced_step":
        mid_trace.append((event, frame.f_lineno - traced_step.__code__.co_firstlineno))
        return mid_tracer
    return None


def traced_step(ap, rl, idx):
    ap(idx)
    return rl()


def mid_trace_target():
    arr = array.array("i")
    ap = arr.append
    rl = io.StringIO("t0\nt1\nt2\nt3\n").readline
    lines = []
    for idx in range(4):
        if idx == 1:
            sys.settrace(mid_tracer)
        lines.append(traced_step(ap, rl, idx))
        if idx == 2:
            sys.settrace(None)
    return arr.tolist(), lines


print("4f_midloop_trace:", mid_trace_target(), mid_trace)


# ── 5. Polymorphic call sites ────────────────────────────────────────────────


class Plain:
    def __init__(self):
        self.seen = []

    def add(self, x):
        self.seen.append(x)
        return len(self.seen)

    def zero(self):
        return "plain-zero"


def polymorphic():
    sio = io.StringIO("p1\np2\np3\n")
    lst = [9, 8]
    st = set()
    dct = {"k": "v"}
    dq = collections.deque()
    arr = array.array("i")
    plain = Plain()
    pat = re.compile("b+")
    zero_args = [sio.readline, lst.pop, plain.zero, sio.tell, dq.copy, arr.tolist]
    one_arg = [
        (lst.append, 1),
        (st.add, 2),
        (dct.get, "k"),
        (dq.append, 4),
        (arr.append, 5),
        (plain.add, 6),
        (pat.search, "abbc"),
        (sio.readline, 1),
    ]
    out0 = []
    out1 = []
    for _ in range(2):
        for m in zero_args:
            res = call0(m)
            out0.append(list(res) if isinstance(res, collections.deque) else res)
        for m, arg in one_arg:
            res = call1(m, arg)
            out1.append(res.span() if isinstance(res, re.Match) else res)
    return out0, out1, lst, sorted(st), list(dq), arr.tolist(), plain.seen


print("5a_polymorphic:", polymorphic())


def alternating_same_method():
    a = io.StringIO("a1\na2\na3\n")
    b = SubIO("b1\nb2\nb3\n")
    c = OtherSubIO("c1\nc2\nc3\n")
    out = []
    for _ in range(3):
        for sio in (a, b, c):
            out.append(call0(sio.readline))
    return out


print("5b_alternating:", alternating_same_method())


def mixed_arity_site():
    sio = io.StringIO("0123456789\n")
    rl = sio.readline
    out = []
    for size in (2, 3, -1, 0):
        out.append(call1(rl, size))
    sio.seek(0)
    out.append(call0(rl))
    return out


print("5c_mixed_arity:", mixed_arity_site())


# ── 6. Exceptions raised inside bound native methods ─────────────────────────


def closed_readline():
    sio = io.StringIO("first\nsecond\n")
    rl = sio.readline
    out = [rl()]
    sio.close()
    out.append(rl())
    return out


try:
    closed_readline()
except Exception as exc:
    tb = traceback.extract_tb(exc.__traceback__)
    print("6a_closed:", type(exc).__name__, str(exc), [(f.name, f.line) for f in tb])


def failing_callback(match):
    raise LookupError("callback failed on " + match.group(0))


def sub_with_failing_callback():
    sub = re.compile(r"\d+").sub
    return sub(failing_callback, "a1b22")


try:
    sub_with_failing_callback()
except Exception as exc:
    tb = traceback.extract_tb(exc.__traceback__)
    print("6b_callback:", type(exc).__name__, str(exc), [(f.name, f.line) for f in tb])


def bad_items():
    yield 1
    yield 2
    raise KeyError("gen-boom")


def extend_with_failing_iterable():
    arr = array.array("i")
    extend = arr.extend
    try:
        extend(bad_items())
    finally:
        print("6c_partial:", arr.tolist())


try:
    extend_with_failing_iterable()
except Exception as exc:
    tb = traceback.extract_tb(exc.__traceback__)
    print("6c_extend:", type(exc).__name__, str(exc), [(f.name, f.line) for f in tb])


caller_lines = []


def recording_repl(match):
    frame = sys._getframe(1)
    caller_lines.append(
        (frame.f_code.co_name, frame.f_lineno - caller_with_callback.__code__.co_firstlineno)
    )
    return "<" + match.group(0) + ">"


def caller_with_callback():
    sub = re.compile(r"\w").sub
    first = sub(recording_repl, "ab")
    second = sub(
        recording_repl,
        "c",
    )
    return first + second


print("6d_caller_lines:", caller_with_callback(), caller_lines)


def type_error_inside():
    sio = io.StringIO()
    write = sio.write
    write("ok")
    return write(5)


try:
    type_error_inside()
except Exception as exc:
    tb = traceback.extract_tb(exc.__traceback__)
    print("6e_write_type:", type(exc).__name__, [(f.name, f.line) for f in tb])
