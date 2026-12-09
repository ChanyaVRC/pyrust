# Issue #4025 (W8): BuildList / BuildTuple / BuildString / FormatValue /
# FormatValueSpec / GetAttrForWith moved from the cold opcode dispatcher into
# hot dispatch arms. Behaviour must be unchanged: `with` protocol TypeErrors,
# f-string __format__ failures, automatic GC polling after BuildList, trace
# line events, and exception-table unwinding.
import gc
import sys


def err(fn):
    try:
        fn()
    except BaseException as e:
        return f"{type(e).__name__}: {e}"
    return "no error"


# 1. `with` / `async with` on objects missing __enter__ / __exit__ (both protocols).
class Neither:
    pass


class OnlyEnter:
    def __enter__(self):
        return self


class OnlyExit:
    def __exit__(self, *a):
        return False


class Both:
    def __enter__(self):
        return 7

    def __exit__(self, *a):
        return False


class OnlyAEnter:
    async def __aenter__(self):
        return self


class OnlyAExit:
    async def __aexit__(self, *a):
        return False


class BothA:
    async def __aenter__(self):
        return 5

    async def __aexit__(self, *a):
        return False


def sync_with(obj):
    def run():
        with obj as v:
            return v

    return run


def async_with(obj):
    async def run():
        async with obj as v:
            return v

    def drive():
        c = run()
        try:
            c.send(None)
        except StopIteration as si:
            return si.value

    return drive


for cls in (Neither, OnlyEnter, OnlyExit, Both):
    for _ in range(3):  # warm the attr inline cache
        r = err(sync_with(cls()))
    print("with", cls.__name__, r)

for cls in (Neither, OnlyAEnter, OnlyAExit, BothA):
    for _ in range(3):
        r = err(async_with(cls()))
    print("async with", cls.__name__, r)

# a cached site that sees different classes, then loses the attribute
class Flip:
    def __enter__(self):
        return 1

    def __exit__(self, *a):
        return False


def use(o):
    with o:
        return "ok"


f = Flip()
print([err(lambda: use(f)) for _ in range(3)])
del Flip.__exit__
print(err(lambda: use(f)))
del Flip.__enter__
print(err(lambda: use(f)))

# unset-register style error: `with` on a name deleted before use.
def with_unbound():
    x = 1
    del x
    with x:
        pass


print(err(with_unbound))


# __getattr__-provided protocol methods are not looked up on instances.
class Dyn:
    def __getattr__(self, name):
        raise AssertionError("should not be consulted for with")


print(err(sync_with(Dyn())))

# 2. f-strings: __format__ raising, dynamic specs, conversions.
class Fmt:
    def __init__(self, tag):
        self.tag = tag

    def __format__(self, spec):
        if spec == "boom":
            raise ValueError(f"boom in {self.tag}")
        return f"<{self.tag}:{spec}>"

    def __repr__(self):
        return f"Fmt({self.tag!r})"

    def __str__(self):
        return f"str-{self.tag}"


def fmt_plain(x):
    return f"{x}"


def fmt_spec(x, spec):
    return f"[{x:{spec}}]"


def fmt_literal_spec(x):
    return f"{x:abc}"


def fmt_concat(x, y):
    return f"a{x}b{y}c"


def fmt_conv(x):
    return f"{x!r}|{x!s}|{x!a}|{x!r:>12}|{x!s:^12}"


def fmt_boom(x):
    first = 1
    return f"{first} {x:boom} tail"


o = Fmt("o")
for _ in range(3):
    r = (fmt_plain(o), fmt_spec(o, "w"), fmt_literal_spec(o), fmt_concat(o, 3), fmt_conv(o))
print(r)
print(fmt_spec(12, ">6"), fmt_spec(3.14159, ".2f"), fmt_spec("ab", "*^6"), fmt_spec(255, "#x"))
print(ascii(fmt_conv("\xe9")), fmt_conv(None))
print(err(lambda: fmt_spec(o, "boom")))
print(err(lambda: fmt_spec(1, "zz")))
print(err(lambda: fmt_spec("s", 5)))


def tb_lines(fn, *args):
    try:
        fn(*args)
    except BaseException as e:
        tb = e.__traceback__
        out = []
        while tb is not None:
            out.append((tb.tb_frame.f_code.co_name, tb.tb_lineno))
            tb = tb.tb_next
        return type(e).__name__, str(e), out


print(tb_lines(fmt_boom, o))
print(tb_lines(fmt_spec, o, "boom"))


class BadFormat:
    def __format__(self, spec):
        return 5


print(err(lambda: fmt_plain(BadFormat())))
print(err(lambda: fmt_spec(BadFormat(), "q")))


class BadStr:
    def __str__(self):
        return 5


print(err(lambda: f"{BadStr()}"))

# BuildString with several fragments / single fragment / empty.
def frag(a, b):
    return f"{a}{b}", f"{a}", f"", f"x{a}"


print(frag("p", 2), frag(1.5, None))

# 3. gc.callbacks around list-building loops crossing the automatic threshold.
class Node:
    pass


def build_lists(n):
    keep = None
    for i in range(n):
        keep = [i, keep]  # BuildList, chain keeps nested lists alive briefly
    return keep


def churn_cycles(n):
    for _ in range(n):
        a = Node()
        b = [a, 1, 2]
        a.me = b  # a <-> b cycle through a list built by BuildList


events = []


def cb(phase, info):
    events.append((phase, info["generation"]))


gc.collect()
before = gc.get_stats()[0]["collections"]
gc.callbacks.append(cb)
churn_cycles(5000)
build_lists(5000)
gc.callbacks.remove(cb)
starts = [e for e in events if e[0] == "start"]
stops = [e for e in events if e[0] == "stop"]
print("gc balanced:", len(starts) == len(stops), "auto ran:", len(starts) > 0)
print("gc gen0 grew:", gc.get_stats()[0]["collections"] > before)
print("gc generations valid:", all(g in (0, 1, 2) for _, g in events))

gc.disable()
events.clear()
gc.callbacks.append(cb)
churn_cycles(5000)
gc.callbacks.remove(cb)
print("gc disabled no events:", events == [])
gc.enable()
gc.collect()

# Tuple / list contents unaffected.
def builders(a, b, c, d):
    return [], [a], [a, b], (a,), (a, b), (a, b, c), (a, b, c, d), ()


print(builders(1, "x", None, 2.5))


def unset_in_list():
    y = 1
    del y
    return [y, 2]


def unset_in_tuple():
    y = 1
    del y
    return (y, 2)


def unset_in_tuple_big():
    y = 1
    del y
    return (1, 2, 3, 4, y)


print(err(unset_in_list), err(unset_in_tuple), err(unset_in_tuple_big))

# 4. Trace line events across builders / f-strings / with.
def traced_body(a):
    lst = [a, a + 1]
    tup = (a, lst)
    s = f"{a}-{lst!r}-{tup}"
    t = f"{a:>{4}}"
    with Both() as v:
        w = v + a
    return lst, tup, s, t, w


def run_trace(fn, *args):
    lines = []
    base = fn.__code__.co_firstlineno
    code = fn.__code__

    def tracer(frame, event, arg):
        if frame.f_code is code:
            if event == "line":
                lines.append(frame.f_lineno - base)
            return tracer
        return None

    sys.settrace(tracer)
    try:
        res = fn(*args)
    finally:
        sys.settrace(None)
    return res, sorted(set(lines))


print(run_trace(traced_body, 3))


def traced_boom():
    return fmt_spec(Fmt("t"), "boom")


print(err(lambda: run_trace(traced_boom)))
print(sys.gettrace())

# sys.monitoring (PEP 669) LINE events for the same shapes.
M = sys.monitoring
E = M.events
TOOL = 4
mlog = []


def mon_run(fn, *args):
    code = fn.__code__
    base = code.co_firstlineno
    del mlog[:]

    def on_line(c, line):
        if c is code:
            mlog.append(line - base)

    M.use_tool_id(TOOL, "t4025")
    M.register_callback(TOOL, E.LINE, on_line)
    M.set_local_events(TOOL, code, E.LINE)
    try:
        res = fn(*args)
    finally:
        M.set_local_events(TOOL, code, 0)
        M.register_callback(TOOL, E.LINE, None)
        M.free_tool_id(TOOL)
    return res, sorted(set(mlog))


print(mon_run(traced_body, 2))

# 5. Exception-table unwinding when GetAttrForWith / FormatValue raise.
def unwind_with():
    out = []
    try:
        try:
            with Neither():
                out.append("body")
        finally:
            out.append("inner-finally")
    except TypeError as e:
        out.append(f"caught {e}")
    else:
        out.append("no error")
    finally:
        out.append("outer-finally")
    return out


def unwind_fmt():
    out = []
    for spec in ("ok", "boom", "ok"):
        try:
            try:
                out.append(f"{Fmt('u'):{spec}}")
            finally:
                out.append("f:" + spec)
        except ValueError as e:
            out.append(f"caught {e}")
        else:
            out.append("else")
    return out


def unwind_nested_with():
    log = []

    class CM:
        def __enter__(self):
            log.append("enter")
            return self

        def __exit__(self, t, v, tb):
            log.append(f"exit {t.__name__ if t else None}")
            return False

    try:
        with CM():
            with Neither():
                log.append("unreachable")
    except TypeError as e:
        log.append(f"caught {e}")
    return log


for fn in (unwind_with, unwind_fmt, unwind_nested_with):
    for _ in range(2):
        r = fn()
    print(fn.__name__, r)


def gen_with():
    try:
        with Neither():
            yield 1
    except TypeError as e:
        yield f"gen caught {e}"


print(list(gen_with()))


def gen_fmt():
    for spec in ("a", "boom"):
        try:
            yield f"{Fmt('g'):{spec}}"
        except ValueError:
            yield "caught"


g = gen_fmt()
print(next(g), next(g))
