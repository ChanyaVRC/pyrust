# CPython 3.12.3 parity for the native `timeit` module (issue #3514).
#
# Every timing below uses a deterministic fake timer, so the output is
# byte-identical on CPython 3.12.3 and on pyrust.

import contextlib
import gc
import io
import itertools
import sys
import time
import timeit
import warnings


def outcome(fn, *args, **kwargs):
    try:
        return ("OK", fn(*args, **kwargs))
    except BaseException as e:
        return (type(e).__name__, str(e))


class Clock:
    """Monotonic fake timer: every call advances by a fixed step."""

    def __init__(self, step=0.05, start=0.0):
        self.now = start
        self.step = step
        self.calls = 0

    def __call__(self):
        value = self.now
        self.now += self.step
        self.calls += 1
        return value


class IterClock:
    """Fake timer driven by the timed statement (``tick`` per iteration)."""

    def __init__(self, per_iter):
        self.t = 0.0
        self.per_iter = per_iter
        self.ticks = 0

    def tick(self):
        self.t += self.per_iter
        self.ticks += 1

    def __call__(self):
        return self.t


def fl(values):
    return [round(v, 9) for v in values]


# ---------------------------------------------------------------------------
# 1. Module surface
# ---------------------------------------------------------------------------
print("== module surface ==")
print("__all__:", timeit.__all__)
print("dummy_src_name:", repr(timeit.dummy_src_name))
print("default_number:", timeit.default_number, type(timeit.default_number).__name__)
print("default_repeat:", timeit.default_repeat, type(timeit.default_repeat).__name__)
print("default_timer is perf_counter:", timeit.default_timer is time.perf_counter)
print("template:", repr(timeit.template))
print("reindent a:", repr(timeit.reindent("a\nb\nc", 4)))
print("reindent b:", repr(timeit.reindent("single", 8)))
print("reindent c:", repr(timeit.reindent("", 3)))
print("reindent d:", repr(timeit.reindent("x\n\ny\n", 2)))
print("reindent e:", repr(timeit.reindent("a\nb", 0)))
print("reindent bad:", outcome(timeit.reindent, 5, 2))
print("reindent arity:", outcome(timeit.reindent, "a"))
print("module name:", timeit.__name__)
print("module doc head:", timeit.__doc__.splitlines()[0])
print("module doc len:", len(timeit.__doc__))
for name in ("Timer", "timeit", "repeat", "main", "reindent"):
    print("callable", name, callable(getattr(timeit, name)))
print("Timer.__module__:", timeit.Timer.__module__)
print("Timer.__name__:", timeit.Timer.__name__)
print("Timer.__doc__ head:", timeit.Timer.__doc__.splitlines()[0])
print("Timer.__doc__ len:", len(timeit.Timer.__doc__))
for name in ("__init__", "print_exc", "timeit", "repeat", "autorange"):
    print("Timer." + name, getattr(timeit.Timer, name) is not None)
for name in ("gc", "itertools", "sys", "time"):
    print("global", name, getattr(timeit, name) is sys.modules[name])
print("_globals is globals:", timeit._globals is globals)
for fn in (timeit.reindent, timeit.timeit, timeit.repeat, timeit.main, timeit.Timer.__init__,
           timeit.Timer.print_exc, timeit.Timer.timeit, timeit.Timer.repeat, timeit.Timer.autorange):
    print("doc", fn.__name__, len(fn.__doc__), fn.__doc__.splitlines()[0])
print("instance dict:", sorted(timeit.Timer("pass").__dict__))
print("Timer.__qualname__:", timeit.Timer.__qualname__, timeit.main.__name__, timeit.timeit.__module__)
print("no private callback:", not hasattr(timeit, "_verbose_callback"))
print("public names:", sorted(n for n in dir(timeit) if not n.startswith("_")))

# ---------------------------------------------------------------------------
# 2. Timer with string statements
# ---------------------------------------------------------------------------
print("== string statements ==")
clock = Clock(0.05)
t = timeit.Timer("x += 1", "x = 0", timer=clock)
print("timer attr is clock:", t.timer is clock)
print("src:", repr(t.src))
print("inner callable:", callable(t.inner), t.inner.__name__)
print("timeit 10:", repr(t.timeit(10)), clock.calls)
print("timeit 0:", repr(t.timeit(0)), clock.calls)
print("timeit negative:", repr(t.timeit(-3)), clock.calls)
print("repeat 3x10:", fl(t.repeat(3, 10)), clock.calls)
print("repeat 0:", t.repeat(0, 10), clock.calls)
print("repeat kw:", fl(t.repeat(number=2, repeat=2)), clock.calls)

raw = timeit.Timer("pass", timer=Clock(0.05))
print("raw repeat:", [repr(v) for v in raw.repeat(4, 1)])

ml = timeit.Timer("y = x + 1\nz = y * 2", "a = 1\nx = a + 2", timer=Clock(0.5))
print("multiline src:", repr(ml.src))
print("multiline timeit:", repr(ml.timeit(5)))

indented = timeit.Timer(
    "if True:\n    q = 1\n    r = q + 1", "def helper():\n    return 3\nv = helper()",
    timer=Clock(0.25),
)
print("indented src:", repr(indented.src))
print("indented timeit:", repr(indented.timeit(3)))

default = timeit.Timer(timer=Clock(0.125))
print("defaults src:", repr(default.src))
print("defaults timeit:", repr(default.timeit(4)))
print("default timer attr:", timeit.Timer().timer is time.perf_counter)

print("setup runs once:")
log = []
once = timeit.Timer("log.append(1)", "log.append(0)", timer=Clock(0.01), globals={"log": log})
once.timeit(5)
print("  ", log)

# ---------------------------------------------------------------------------
# 3. Callable statements and mixed forms
# ---------------------------------------------------------------------------
print("== callables ==")
calls = []


def my_setup():
    calls.append("setup")


def my_stmt():
    calls.append("stmt")


ct = timeit.Timer(my_stmt, my_setup, timer=Clock(0.1))
print("callable src:", repr(ct.src))
print("callable timeit:", repr(ct.timeit(4)), calls)
calls.clear()
print("callable repeat:", fl(ct.repeat(2, 3)), calls)

mix_log = []
m1 = timeit.Timer(lambda: mix_log.append(1), "a = 1", timer=Clock(0.2))
print("mix1 src:", repr(m1.src))
print("mix1:", repr(m1.timeit(3)), mix_log)
mix_log.clear()
m2 = timeit.Timer("1 + 1", lambda: mix_log.append("s"), timer=Clock(0.2))
print("mix2 src:", repr(m2.src))
print("mix2:", repr(m2.timeit(3)), mix_log)


class Callable:
    def __init__(self):
        self.n = 0

    def __call__(self):
        self.n += 1


obj = Callable()
print("callable obj:", repr(timeit.Timer(obj, timer=Clock(0.5)).timeit(7)), obj.n)

# ---------------------------------------------------------------------------
# 4. globals
# ---------------------------------------------------------------------------
print("== globals ==")
ns = {"factor": 7, "acc": []}
gt = timeit.Timer("acc.append(factor)", globals=ns, timer=Clock(0.05))
print("globals timeit:", repr(gt.timeit(4)), ns["acc"])
print("globals untouched keys:", sorted(k for k in ns if not k.startswith("__")))

live = {"counter": 0}
lt = timeit.Timer("global counter; counter += 1", globals=live, timer=Clock(0.05))
lt.timeit(6)
print("live globals:", live["counter"])
live["counter"] = 100
lt.timeit(2)
print("live globals again:", live["counter"])

setup_ns = {}
st = timeit.Timer("pass", "global from_setup; from_setup = 5", globals=setup_ns, timer=Clock(0.05))
st.timeit(1)
print("setup global:", setup_ns.get("from_setup"))

mod_t = timeit.Timer("v = default_number + default_repeat", timer=Clock(0.1))
print("module namespace default:", repr(mod_t.timeit(2)))
print("module namespace reindent:", repr(timeit.Timer("reindent('a', 1)", timer=Clock(0.1)).timeit(2)))
print("missing name:", outcome(timeit.Timer("undefined_name_xyz", timer=Clock(0.1)).timeit, 1))
print("missing in globals:", outcome(timeit.Timer("default_number", globals={}, timer=Clock(0.1)).timeit, 1))

# ---------------------------------------------------------------------------
# 5. Validation
# ---------------------------------------------------------------------------
print("== validation ==")
print("bad stmt:", outcome(timeit.Timer, 123))
print("bad setup:", outcome(timeit.Timer, "pass", 456))
print("bad both (setup first):", outcome(timeit.Timer, 1, 2))
print("None stmt:", outcome(timeit.Timer, None))
print("None setup:", outcome(timeit.Timer, "pass", None))
print("bytes stmt:", outcome(timeit.Timer, b"pass"))
print("bytes setup:", outcome(timeit.Timer, "pass", b"pass"))
print("list stmt:", outcome(timeit.Timer, ["pass"]))
print("bad setup, bad syntax stmt:", outcome(timeit.Timer, "def (", 5))
print("syntax stmt:", outcome(timeit.Timer, "def (")[0])
print("syntax setup:", outcome(timeit.Timer, "pass", "def (")[0])
print("return stmt:", outcome(timeit.Timer, "return 1")[0])
print("return setup:", outcome(timeit.Timer, "pass", "return 1")[0])
print("syntax stmt after setup:", outcome(timeit.Timer, "x +", "x = 1")[0])
print("stmt valid only with setup prefix:", outcome(timeit.Timer, "  y = 2", "if True:\n  x = 1")[0])
print("too many args:", outcome(timeit.Timer, "a", "b", None, None, "e"))
print("unexpected kw:", outcome(timeit.Timer, "a", bogus=1))
print("module timeit bad stmt:", outcome(timeit.timeit, 5))
print("module repeat bad setup:", outcome(timeit.repeat, "pass", 5))
print("timeit bad number:", outcome(timeit.Timer("pass", timer=Clock()).timeit, "a"))
print("timeit float number:", outcome(timeit.Timer("pass", timer=Clock()).timeit, 2.5))
print("repeat bad count:", outcome(timeit.Timer("pass", timer=Clock()).repeat, "a"))
print("timeit arity:", outcome(timeit.Timer("pass", timer=Clock()).timeit, 1, 2))
print("print_exc arity:", outcome(timeit.Timer("pass").print_exc, 1, 2))

# ---------------------------------------------------------------------------
# 6. gc handling
# ---------------------------------------------------------------------------
print("== gc ==")
states = []
gc_ns = {"gc": gc, "states": states}
gt = timeit.Timer("states.append(gc.isenabled())", globals=gc_ns, timer=Clock(0.1))
was = gc.isenabled()
gc.enable()
gt.timeit(3)
print("enabled during run:", states, "after:", gc.isenabled())
gc.disable()
states.clear()
gt.timeit(2)
print("disabled stays disabled:", states, "after:", gc.isenabled())
gc.enable()

boom = timeit.Timer("1 / 0", timer=Clock(0.1))
print("raises:", outcome(boom.timeit, 1))
print("gc restored after exception:", gc.isenabled())
gc.disable()
print("raises again:", outcome(boom.timeit, 1))
print("gc still disabled after exception:", gc.isenabled())
gc.enable()

setup_boom = timeit.Timer("pass", "1 / 0", timer=Clock(0.1))
print("setup raises:", outcome(setup_boom.timeit, 1))
print("gc restored after setup exception:", gc.isenabled())

timer_boom = timeit.Timer("pass", timer=lambda: 1 / 0)
print("timer raises:", outcome(timer_boom.timeit, 1))
print("gc restored after timer exception:", gc.isenabled())

stmt_exc = timeit.Timer(lambda: (_ for _ in ()).throw(KeyError("k")), timer=Clock(0.1))
print("callable raises:", outcome(stmt_exc.timeit, 1))
print("gc restored after callable exception:", gc.isenabled())
if not was:
    gc.disable()

# ---------------------------------------------------------------------------
# 7. autorange
# ---------------------------------------------------------------------------
print("== autorange ==")
ic = IterClock(0.005)
auto = timeit.Timer(ic.tick, timer=ic)
cb_log = []
res = auto.autorange(lambda n, dt: cb_log.append((n, round(dt, 9))))
print("autorange:", (res[0], round(res[1], 9)))
print("callback:", cb_log)
print("ticks:", ic.ticks)

ic = IterClock(0.025)
auto = timeit.Timer(ic.tick, timer=ic)
print("no callback:", [round(v, 9) for v in auto.autorange()])

ic = IterClock(0.3)
auto = timeit.Timer(ic.tick, timer=ic)
cb_log = []
print("first trial enough:", [round(v, 9) for v in auto.autorange(lambda n, dt: cb_log.append(n))])
print("callback numbers:", cb_log)

ic = IterClock(0.0001)
auto = timeit.Timer(ic.tick, timer=ic)
cb_log = []
res = auto.autorange(lambda n, dt: cb_log.append(n))
print("many trials:", res[0], round(res[1], 9), cb_log)

ic = IterClock(0.1)
auto = timeit.Timer(ic.tick, timer=ic)
res = auto.autorange(None)
print("callback None:", res[0], round(res[1], 9))
print("falsy callback skipped:", auto.autorange(0)[0])

fixed = timeit.Timer("pass", timer=Clock(0.3))
print("constant duration:", fixed.autorange())
seen = []


class Bounded(timeit.Timer):
    def timeit(self, number=timeit.default_number):
        seen.append(number)
        if len(seen) > 8:
            return 0.2
        return 0.01


b = Bounded("pass")
print("override timeit in autorange:", b.autorange(lambda n, dt: None), seen)

print("autorange error in callback:", outcome(timeit.Timer("pass", timer=Clock(0.5)).autorange, lambda n, dt: 1 / 0))
print("autorange arity:", outcome(timeit.Timer("pass").autorange, 1, 2))

# ---------------------------------------------------------------------------
# 8. Module-level helpers and subclassing
# ---------------------------------------------------------------------------
print("== module helpers ==")
print("timeit():", repr(timeit.timeit("x + 1", setup="x = 41", timer=Clock(0.125), number=5)))
print("repeat():", fl(timeit.repeat("x + 1", setup="x = 41", timer=Clock(0.125), repeat=2, number=5)))
print("timeit() positional:", repr(timeit.timeit("pass", "pass", Clock(0.5), 3)))
print("repeat() positional:", fl(timeit.repeat("pass", "pass", Clock(0.5), 3, 3)))
print("timeit globals:", repr(timeit.timeit("global n; n += 1", timer=Clock(0.25), number=3, globals={"n": 0})))
print("timeit callable:", repr(timeit.timeit(lambda: None, timer=Clock(0.25), number=3)))
print("repeat callable:", fl(timeit.repeat(lambda: None, timer=Clock(0.25), number=3, repeat=2)))
real = timeit.timeit("1 + 1", number=50)
print("real timeit float:", isinstance(real, float) and real >= 0.0)
real_rep = timeit.repeat("1 + 1", repeat=3, number=20)
print("real repeat list:", isinstance(real_rep, list) and len(real_rep) == 3 and all(isinstance(x, float) for x in real_rep))
real_default = timeit.Timer("pass").repeat(repeat=2, number=3)
print("default timer repeat:", len(real_default), all(v >= 0 for v in real_default))


class Recording(timeit.Timer):
    def __init__(self, *args, **kwargs):
        self.seen = []
        super().__init__(*args, **kwargs)

    def timeit(self, number=timeit.default_number):
        self.seen.append(number)
        return super().timeit(number)


rec = Recording("pass", timer=Clock(0.25))
print("subclass repeat:", fl(rec.repeat(3, 4)), rec.seen)
print("subclass is Timer:", isinstance(rec, timeit.Timer), type(rec).__mro__[1].__name__)
ic = IterClock(0.1)
rec = Recording(ic.tick, timer=ic)
print("subclass autorange:", rec.autorange(), rec.seen)

# ---------------------------------------------------------------------------
# 9. print_exc
# ---------------------------------------------------------------------------
print("== print_exc ==")


def shown(text):
    keep = []
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if "<timeit-src>" in line:
            keep.append(line.strip().split(",")[0] + "," + ",".join(line.strip().split(",")[1:]))
            if i + 1 < len(lines):
                keep.append("  > " + lines[i + 1].strip())
    keep.append(lines[-1])
    return keep


err_t = timeit.Timer("1 / 0", timer=Clock(0.1))
buf = io.StringIO()
try:
    err_t.timeit(1)
except ZeroDivisionError:
    err_t.print_exc(file=buf)
for line in shown(buf.getvalue()):
    print("tb1:", line)
print("starts with Traceback:", buf.getvalue().startswith("Traceback (most recent call last):"))

setup_t = timeit.Timer("pass", "a = 1\nb = a / 0", timer=Clock(0.1))
buf = io.StringIO()
try:
    setup_t.timeit(1)
except ZeroDivisionError:
    setup_t.print_exc(file=buf)
for line in shown(buf.getvalue()):
    print("tb2:", line)

multi_t = timeit.Timer("x = 1\ny = x[5]\nz = 3", timer=Clock(0.1))
buf = io.StringIO()
try:
    multi_t.timeit(2)
except TypeError:
    multi_t.print_exc(file=buf)
for line in shown(buf.getvalue()):
    print("tb3:", line)


def failing():
    raise ValueError("from callable")


call_t = timeit.Timer(failing, timer=Clock(0.1))
buf = io.StringIO()
try:
    call_t.timeit(1)
except ValueError:
    call_t.print_exc(file=buf)
for line in shown(buf.getvalue()):
    print("tb4:", line)

import linecache

print("linecache has src:", timeit.dummy_src_name in linecache.cache)
entry = linecache.cache[timeit.dummy_src_name]
print("linecache entry:", entry[0] == len(err_t.src) or entry[0], entry[1], entry[3])
print("linecache lines:", entry[2] == call_t.src.split("\n"))
print("linecache first lines:", entry[2][:3])

stderr_buf = io.StringIO()
with contextlib.redirect_stderr(stderr_buf):
    try:
        err_t.timeit(1)
    except ZeroDivisionError:
        err_t.print_exc()
print("default file is stderr:", stderr_buf.getvalue().rstrip().splitlines()[-1])

# `print_exc` when src was cleared.
no_src = timeit.Timer("1 / 0", timer=Clock(0.1))
no_src.src = None
buf = io.StringIO()
try:
    no_src.timeit(1)
except ZeroDivisionError:
    no_src.print_exc(file=buf)
print("src None last line:", buf.getvalue().splitlines()[-1])

# ---------------------------------------------------------------------------
# 10. main()
# ---------------------------------------------------------------------------
print("== main ==")


def run_main(argv, wrap_timer=None, **kwargs):
    out = io.StringIO()
    err = io.StringIO()
    old_path = list(sys.path)
    try:
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            try:
                rc = timeit.main(argv, _wrap_timer=wrap_timer, **kwargs)
            except BaseException as e:
                rc = (type(e).__name__, str(e))
    finally:
        sys.path[:] = old_path
    return rc, out.getvalue(), err.getvalue()


def fake(step):
    return lambda _timer: Clock(step)


def show(label, result):
    rc, out, err = result
    print(label, "rc=%r" % (rc,))
    print("  stdout:", repr(out))
    print("  stderr:", repr(err))


show("basic", run_main(["-n", "5", "-r", "3", "1+1"], fake(0.05)))
show("basic 2", run_main(["-n", "10", "-r", "3", "1+1"], fake(0.005)))
show("long opts", run_main(
    ["--number=5", "--repeat=2", "--setup=x = 1", "--unit=msec", "x + 1"], fake(0.01)))
show("long opts separate", run_main(
    ["--number", "5", "--repeat", "2", "--setup", "x = 1", "x + 1"], fake(0.01)))
show("long prefix", run_main(["--num=2", "--rep=2", "--ver", "pass"], fake(0.01)))
show("one loop", run_main(["-n", "1", "-r", "1", "pass"], fake(0.001)))
show("plural", run_main(["-n", "2", "-r", "1", "pass"], fake(0.001)))
show("repeat clamp zero", run_main(["-n", "3", "-r", "0", "pass"], fake(0.002)))
show("repeat clamp negative", run_main(["-n", "3", "-r", "-4", "pass"], fake(0.002)))
show("default repeat", run_main(["-n", "3", "pass"], fake(0.002)))
show("process timer", run_main(["-n", "2", "-r", "2", "-p", "pass"], fake(0.002)))
show("process long", run_main(["-n", "2", "-r", "2", "--process", "pass"], fake(0.002)))

for unit in ("nsec", "usec", "msec", "sec"):
    show("unit " + unit, run_main(["-n", "4", "-r", "2", "-u", unit, "pass"], fake(0.012)))

for step in (4e-9, 4e-7, 4e-5, 4e-3, 4.0, 4000.0, 0.0, 1.5e-12):
    show("scale %r" % step, run_main(["-n", "1", "-r", "2", "pass"], fake(step)))

show("verbose", run_main(["-n", "2", "-r", "2", "-v", "-u", "usec", "pass"], fake(0.002)))
show("verbose x2", run_main(["-n", "3", "-r", "2", "-vv", "pass"], fake(0.0123456)))
show("verbose x3", run_main(["-n", "3", "-r", "2", "-v", "-v", "-v", "pass"], fake(0.0123456)))
show("verbose long", run_main(["-n", "3", "-r", "2", "--verbose", "pass"], fake(0.0123456)))

# stmt / setup joining.
show("multi stmt", run_main(["-n", "2", "-r", "1", "a = 1", "b = a + 1", "  c = b"], fake(0.01)))
show("indented stmt", run_main(["-n", "2", "-r", "1", "if True:", "    x = 1"], fake(0.01)))
show("multi setup", run_main(["-n", "2", "-r", "1", "-s", "a = 1", "-s", "b = a + 1", "b + a"], fake(0.01)))
show("setup long multi", run_main(["-n", "2", "-r", "1", "--setup=a = 1", "-sb = 2", "a + b"], fake(0.01)))
show("attached values", run_main(["-n2", "-r2", "-umsec", "pass"], fake(0.01)))
show("double dash", run_main(["-n", "1", "-r", "1", "--", "-1"], fake(0.01)))
show("no stmt", run_main(["-n", "1", "-r", "1"], fake(0.01)))

# Autorange through main(): the timed statement drives the clock.
state = IterClock(0.05)
timeit._fake_clock = state
show("autorange", run_main(["-r", "2", "_fake_clock.tick()"], lambda _timer: state))
state = IterClock(0.05)
timeit._fake_clock = state
show("autorange verbose", run_main(["-r", "2", "-v", "_fake_clock.tick()"], lambda _timer: state))
state = IterClock(0.002)
timeit._fake_clock = state
show("autorange verbose x2", run_main(["-r", "1", "-vv", "_fake_clock.tick()"], lambda _timer: state))
state = IterClock(0.07)
timeit._fake_clock = state
show("autorange unit", run_main(["-r", "2", "-u", "usec", "_fake_clock.tick()"], lambda _timer: state))
del timeit._fake_clock

# Errors and special exits.
show("bad unit", run_main(["-u", "bogus", "pass"]))
show("unknown short", run_main(["-Z"]))
show("unknown long", run_main(["--bogus"]))
show("ambiguous long", run_main(["--re", "pass"]))
show("missing arg", run_main(["-n"]))
show("missing long arg", run_main(["--number"]))
show("long no arg", run_main(["--process=1", "pass"]))
show("bad number", run_main(["-n", "abc", "pass"]))
show("bad repeat", run_main(["-r", "1.5", "pass"]))
rc, out, err = run_main(["-n", "1", "def ("], fake(0.01))
print("syntax error stmt:", rc[0], repr(out), repr(err))

rc, out, err = run_main(["-h"])
print("help:", rc, out == timeit.__doc__ + " ", repr(err))
rc, out, err = run_main(["--help"])
print("help long:", rc, out == timeit.__doc__ + " ", repr(err))
rc, out, err = run_main(["-n", "1", "-h", "pass"])
print("help wins:", rc, out == timeit.__doc__ + " ")

# Exceptions raised by the timed code.
def filtered(err):
    return shown(err) if err else []


rc, out, err = run_main(["-n", "1", "-r", "1", "1/0"], fake(0.01))
print("error stmt:", rc, repr(out))
for line in filtered(err):
    print("  tb:", line)
rc, out, err = run_main(["-n", "1", "-r", "1", "-s", "1/0", "pass"], fake(0.01))
print("error setup:", rc, repr(out))
for line in filtered(err):
    print("  tb:", line)
rc, out, err = run_main(["-r", "1", "1/0"], fake(0.01))
print("error in autorange:", rc, repr(out))
for line in filtered(err):
    print("  tb:", line)
rc, out, err = run_main(["-n", "1", "-r", "1", "pass"], lambda _t: (lambda: 1 / 0))
print("error in timer:", rc, repr(out), err.rstrip().splitlines()[-1])
rc, out, err = run_main(["-r", "1", "pass"], lambda _t: (lambda: 1 / 0))
print("error in timer autorange:", rc, repr(out), err.rstrip().splitlines()[-1])

# Unreliable-results warning (worst >= best * 4).
skewed = iter([0.0, 1.0, 0.0, 5.0])
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    rc, out, err = run_main(["-n", "1", "-r", "2", "pass"], lambda _t: (lambda: next(skewed)))
print("unreliable:", rc, repr(out), repr(err), len(caught))
print("  category:", caught[0].category.__name__, "filename:", repr(caught[0].filename), "lineno:", caught[0].lineno)
print("  message:", str(caught[0].message))

skewed = iter([0.0, 1.0, 0.0, 3.0])
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    rc, out, err = run_main(["-n", "1", "-r", "2", "pass"], lambda _t: (lambda: next(skewed)))
print("reliable:", rc, repr(out), len(caught))

skewed = iter([0.0, 0.001, 0.0, 0.5])
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    rc, out, err = run_main(["-n", "1", "-r", "2", "-u", "usec", "pass"], lambda _t: (lambda: next(skewed)))
print("unit in warning:", rc, repr(out), str(caught[0].message))

# sys.path handling: main() inserts the current directory.
before = list(sys.path)
try:
    timeit.main(["-n", "1", "-r", "1", "pass"], _wrap_timer=fake(0.01))
    print("path[0] after main:", repr(sys.path[0]), "grew by", len(sys.path) - len(before))
finally:
    sys.path[:] = before

# `args=None` reads sys.argv[1:].
old_argv = sys.argv
sys.argv = ["timeit", "-n", "2", "-r", "1", "pass"]
try:
    show("argv default", run_main(None, fake(0.01)))
finally:
    sys.argv = old_argv

# `_wrap_timer` is keyword-only.
print("wrap_timer positional:", outcome(timeit.main, [], fake(0.01)))
print("main unknown kw:", outcome(timeit.main, [], bogus=1))
print("main default timer:", (lambda r: (r[0], r[1].endswith(" per loop\n")))(run_main(["-n", "1", "-r", "1", "pass"])))
print("wrap_timer receives timer:", end=" ")
received = []
run_main(["-n", "1", "-r", "1", "pass"], lambda t: received.append(t) or Clock(0.01))
print(received[0] is time.perf_counter)
received.clear()
run_main(["-n", "1", "-r", "1", "-p", "pass"], lambda t: received.append(t) or Clock(0.01))
print(received[0] is time.process_time)
print("main returns None:", run_main(["-n", "1", "-r", "1", "pass"], fake(0.01))[0] is None)
