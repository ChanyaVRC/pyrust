# Issue #4112 (v13 Z5): Adversarial CPython 3.12.3 parity suite for MIR
# call-window operand retargeting (`Call`, `CallMethod`, `CallSpecialForWith`,
# `CallKw`, `CallMethodKw`, `CallSuperMethod`, `CallExArgs`, `BuildTuple`/`BuildList`).
import gc
import traceback


def fmt_exc_lines(fn):
    try:
        fn()
        return ("ok", None)
    except Exception as exc:
        lines = traceback.format_exception(type(exc), exc, exc.__traceback__)
        # Normalize file paths to a stable marker while keeping line numbers,
        # source lines, PEP 657 carets, and exception text verbatim.
        out = []
        for entry in lines:
            for ln in entry.splitlines():
                if ln.startswith('  File "'):
                    idx = ln.find('", line ')
                    out.append('  File "<fixture>' + ln[idx:])
                else:
                    out.append(ln)
        return (type(exc).__name__, out)


# 1. Nested calls: evaluation order + no clobbering across inner call windows.
def test_nested_calls():
    log = []

    def f(*args):
        log.append(("f", args))
        return ("f", args)

    def g(x, y=None):
        log.append(("g", x, y))
        return x * 10 + (0 if y is None else y)

    def h(a, b):
        log.append(("h", a, b))
        return a + b

    r1 = f(g(3), int)
    r2 = f(int, g(4))
    r3 = f(g(1, 2), h(3, 4), int, None)
    r4 = f(None, g(5, None), int, h(6, 7), None, int)

    def outer_global(x):
        return (x, int, None)

    r5 = outer_global(g(8))
    return (r1, r2, r3, r4, r5, log)


print("1.nested:", test_nested_calls())


# 2. Duplicate globals, multi-use locals, and tuple/list builds.
def test_duplicates_and_multi_use():
    def pair(a, b):
        return (a is b, a, b)

    t = int
    r1 = pair(int, int)
    r2 = pair(t, t)
    r3 = pair(None, None)
    r4 = isinstance(42, (int, int))
    r5 = isinstance("abc", (int, str))
    r6 = isinstance(3.14, (int, str))

    def pack(x):
        return ((x, None, 1, int), [None, x, int, 2])

    r7 = pack("v")
    return (r1, r2, r3, r4, r5, r6, r7, t is int)


print("2.dup_multi:", test_duplicates_and_multi_use())


# 3. Shadowed module global rebound and deleted mid-loop.
def test_shadowed_global_loop():
    global int

    def probe(i, ty):
        return (i, ty.__name__, isinstance(i, ty))

    out = []
    try:
        for i in range(4):
            out.append(probe(i, int))
            if i == 0:
                int = str
            elif i == 1:
                int = float
            elif i == 2:
                del int
    finally:
        if "int" in globals():
            del int
    # Verify builtin `int` is back after delete.
    out.append(probe(99, int))
    return out


print("3.shadowed_global:", test_shadowed_global_loop())


# 4. NameError / UnboundLocalError evaluation order + exact line & caret spans.
def _call_undef_first(f):
    return f(undefined_arg_alpha, 1)


def _call_undef_second(f):
    return f(1, undefined_arg_beta)


def _call_undef_fn():
    return undefined_fn_gamma(1, undefined_arg_delta)


def _call_method_undef(obj):
    return obj.m(1, undefined_arg_eps)


def _call_unbound_local(flag):
    if flag:
        x = 1
    return (lambda a, b: (a, b))(x, int)


def _call_raises_inside():
    def boom(a, b, c):
        raise ValueError(f"{a}:{b}:{c}")

    return boom(None, int.__name__, 7)


class _M:
    def m(self, *args, **kwargs):
        return (args, sorted(kwargs.items()))


print("4a.undef_first:", fmt_exc_lines(lambda: _call_undef_first(lambda a, b: (a, b))))
print("4b.undef_second:", fmt_exc_lines(lambda: _call_undef_second(lambda a, b: (a, b))))
print("4c.undef_fn:", fmt_exc_lines(_call_undef_fn))
print("4d.method_undef:", fmt_exc_lines(lambda: _call_method_undef(_M())))
print("4e.unbound_local:", fmt_exc_lines(lambda: _call_unbound_local(False)))
print("4f.raises_inside:", fmt_exc_lines(_call_raises_inside))


# 5. Raising LoadGlobal must not pin local callee in a scratch slot on unwind.
def test_no_scratch_pin_on_nameerror():
    events = []

    class Track:
        def __call__(self, *args):
            return args

        def __del__(self):
            events.append("del")

    obj = Track()
    try:
        obj(undefined_never_defined_4112)
    except NameError:
        events.append("caught")
        del obj
        gc.collect()
        events.append("after_del")
    return events


print("5.no_scratch_pin:", test_no_scratch_pin_on_nameerror())


# 6. Splat, keyword, method, method-kw, and super() calls.
def test_splat_kw_method_super():
    def collect(*args, **kwargs):
        return (args, sorted(kwargs.items()))

    a = [10, 20]
    kw = {"z": 99}
    r1 = collect(*a, int)
    r2 = collect(int, *a, k=None)
    r3 = collect(None, 1, a=None, b=int)
    r4 = collect(int, *a, k=None, **kw)

    m = _M()
    r5 = m.m(None, None, None)
    r6 = m.m("x", a=None, b=1, c=int)
    r7 = m.m(*a, k=int, **kw)

    class Base:
        def work(self, a, b, c):
            return ("base", a, b, c)

    class Child(Base):
        def work(self, x):
            return (super().work(None, 1, int), super().work(x, None, None))

    r8 = Child().work("hi")
    return (r1, r2, r3, r4, r5, r6, r7, r8)


print("6.splat_kw_method_super:", test_splat_kw_method_super())


# 7. Calls inside try/except, nested try/finally, PEP 709 inlined comprehensions,
#    `with` exits (normal & raising), closures (LoadCell), and generators.
def test_control_flow_and_generators():
    def tag(a, b, c=None):
        return (a, b, c)

    # try/except + nested try/finally
    fin_log = []
    try:
        try:
            x = tag(1, int, None)
            fin_log.append(x)
            raise KeyError("k")
        except KeyError:
            fin_log.append(tag(None, str, 2))
        finally:
            fin_log.append(tag(None, None, None))
    finally:
        fin_log.append("outer_finally")

    # PEP 709 inlined comprehensions (list, dict, set)
    items = [1, "a", 2, None, 3]
    lc = [isinstance(v, int) for v in items]
    dc = {i: tag(v, None, int) for i, v in enumerate(items)}
    sc = sorted(str(type(v).__name__) for v in items)

    # `with` exits: normal and raising, inside a loop with preceding calls
    cm_log = []

    class CM:
        def __init__(self, name, suppress=False):
            self.name = name
            self.suppress = suppress

        def __enter__(self):
            cm_log.append(("enter", self.name))
            return self.name

        def __exit__(self, et, ev, tb):
            cm_log.append(("exit", self.name, et.__name__ if et else None, tb is not None))
            return self.suppress

    for i in range(3):
        with CM(f"n{i}"):
            cm_log.append(tag(i, None, int))
        with CM(f"r{i}", suppress=True):
            cm_log.append(tag(None, i, None))
            raise RuntimeError("boom")

    # Closure cell loads (`LoadCell`) into call window
    cell_val = "cell_orig"

    def closure_reader(x):
        return tag(cell_val, x, int)

    c1 = closure_reader(1)
    cell_val = "cell_updated"
    c2 = closure_reader(2)

    # Generators with `yield` between calls and inside call arguments
    def gen(x):
        a = tag((yield x), int, None)
        b = tag(int, (yield a), None)
        c = tag(None, None, (yield b))
        return c

    g = gen("start")
    y0 = next(g)
    y1 = g.send("s1")
    y2 = g.send("s2")
    try:
        g.send("s3")
        y3 = "unexpected"
    except StopIteration as stop:
        y3 = stop.value

    return (fin_log, lc, dc, sc, cm_log, (c1, c2), (y0, y1, y2, y3))


print("7.cf_gen:", test_control_flow_and_generators())
