# Native consumers drain a Python generator in one VM entry (#3914): `list()`,
# `tuple()`, `sorted()`, `set()`, `str.join()` and unpacking take each plain
# `yield` value without leaving the VM per element. Every observable result,
# error, traceback, frame state and hook event must match CPython, including
# the fallbacks (`yield from`, `sys.settrace`) that still resume per element.
import sys
import traceback


def gen(n):
    for i in range(n):
        yield i


def tb_rows(exc):
    return [(f.name, f.lineno, f.line) for f in traceback.extract_tb(exc.__traceback__)]


# --- 1. Every collecting consumer ---------------------------------------------
print("1.", list(gen(5)), tuple(gen(4)), sorted(gen(4), reverse=True))
print("1.", sorted(set(gen(6))), "-".join(str(x) for x in gen(5)))
print("1.", "".join(c for c in "abc"), list(x * x for x in range(6)))
a, *b = gen(5)
print("1.", a, b)
x, y, z = gen(3)
print("1.", x, y, z)
*head, last = gen(4)
print("1.", head, last)
print("1.", [*gen(3)], (*gen(2), "end"), {*gen(3)} == {0, 1, 2})
print("1.", list(gen(0)), tuple(gen(0)), len(list(gen(1000))), sum(list(gen(1000))))
try:
    p, q = gen(3)
except ValueError as e:
    print("1. unpack", e)
try:
    p, q, r, s = gen(3)
except ValueError as e:
    print("1. unpack", e)


# --- 2. Return values are dropped, the frame ends done -------------------------
def returns(n):
    yield from range(n)
    return "ret"


def returns_plain():
    yield 1
    yield 2
    return 99


g = returns_plain()
print("2.", list(g), list(g), g.gi_frame, g.gi_running)
print("2.", list(returns(3)))
g = returns_plain()
print("2. partially consumed", next(g), list(g), list(g))
g = returns_plain()
g.close()
print("2. closed", list(g))


# --- 3. A generator raising mid-way: values lost, traceback through it ---------
def raiser():
    yield 1
    yield 2
    raise ValueError("mid-way")


def call_raiser():
    return list(raiser())


try:
    call_raiser()
except ValueError as e:
    print("3.", repr(e))
    for row in tb_rows(e):
        print("3.   ", row)

g = raiser()
try:
    tuple(g)
except ValueError as e:
    print("3. after", repr(e), list(g), g.gi_frame)


def divides(xs):
    for v in xs:
        yield 10 // v


try:
    sorted(divides([5, 2, 0, 1]))
except ZeroDivisionError as e:
    print("3.", repr(e), [row[:2] for row in tb_rows(e)])


# PEP 479: a StopIteration raised in the body becomes RuntimeError.
def stops():
    yield 1
    raise StopIteration("inner")


try:
    list(stops())
except RuntimeError as e:
    print("3. pep479", repr(e), repr(e.__cause__))


# --- 4. Re-entrant drain from inside the generator -----------------------------
def reentrant():
    yield 1
    try:
        list(holder[0])
    except ValueError as e:
        yield "reentrant: " + str(e)
    try:
        tuple(holder[0])
    except ValueError as e:
        yield "reentrant: " + str(e)
    yield 3


holder = [None]
holder[0] = reentrant()
print("4.", list(holder[0]))


def reentrant_escapes():
    yield 1
    yield list(holder[0])


holder[0] = reentrant_escapes()
try:
    list(holder[0])
except ValueError as e:
    print("4. escapes", e, holder[0].gi_frame)


# --- 5. Frame state probed from a callee mid-drain -----------------------------
# The generator's live frame is the callee's caller: its line is the running
# `yield` statement. (`gi_frame.f_lineno` of a *running* generator reports the
# `def` line in pyrust on every resume path, a separate pre-existing gap.)
def probe(gen_obj):
    live = sys._getframe(1)
    return (
        gen_obj.gi_running,
        gen_obj.gi_frame is not None,
        gen_obj.gi_frame.f_code.co_name,
        live.f_code.co_name,
        live.f_lineno,
        live.f_back.f_code.co_name,
    )


def probed():
    yield probe(cell[0])
    x = 1
    yield probe(cell[0])
    yield sys._getframe().f_back.f_code.co_name


cell = [None]
cell[0] = probed()
for row in list(cell[0]):
    print("5.", row)
print("5.", cell[0].gi_running, cell[0].gi_frame)


def drain_in_function():
    cell[0] = probed()
    return tuple(cell[0])


print("5.", drain_in_function())


# --- 6. A generator yielding itself --------------------------------------------
def self_yielding():
    yield me[0]
    yield me[0].gi_running
    yield me[0]


me = [None]
me[0] = self_yielding()
out = list(me[0])
print("6.", [o is me[0] if not isinstance(o, bool) else o for o in out], me[0].gi_frame)


# --- 7. yield from delegation (resumes per element) ----------------------------
def sub(n):
    got = yield n
    yield ("sub got", got)
    return n * 10


def delegator():
    r = yield from sub(1)
    yield ("delegator got", r)
    yield from (c for c in "xy")
    r = yield from sub(2)
    yield r


print("7.", list(delegator()))


def deep(n):
    if n == 0:
        yield "bottom"
        return
    yield n
    yield from deep(n - 1)
    yield -n


print("7.", list(deep(4)))


# --- 8. Generators nested inside a drained body --------------------------------
def doubled(n):
    for v in gen(n):  # gen-drive loop inside the drained frame
        yield v * 2


def nested_consumers(n):
    yield list(gen(n))  # nested drain
    yield sum(gen(n))  # native per-element resume of another generator
    yield max(gen(n))
    yield "".join(map(str, gen(n)))
    yield dict(zip(gen(n), doubled(n)))
    it = gen(n)
    yield next(it), next(it)
    yield list(it)


print("8.", list(doubled(5)))
print("8.", list(nested_consumers(4)))
print("8.", [list(gen(k)) for k in range(4)])
print("8.", list(list(gen(k)) for k in range(4)))


# --- 9. Exception state and cleanup across drained yields ----------------------
def exc_state():
    try:
        raise KeyError("handled")
    except KeyError:
        yield repr(sys.exception())
        yield repr(sys.exception())
    yield repr(sys.exception())
    try:
        yield "in try"
    finally:
        yield "in finally"


print("9.", list(exc_state()))
try:
    raise TypeError("outer")
except TypeError:
    print("9.", list(exc_state()), repr(sys.exception()))


class CM:
    def __init__(self, log):
        self.log = log

    def __enter__(self):
        self.log.append("enter")
        return self

    def __exit__(self, *exc):
        self.log.append(("exit", exc[0].__name__ if exc[0] else None))
        return False


def with_gen(log, fail):
    with CM(log):
        yield 1
        if fail:
            raise OSError("in with")
        yield 2
    yield 3


log = []
print("9.", list(with_gen(log, False)), log)
log = []
try:
    list(with_gen(log, True))
except OSError as e:
    print("9.", repr(e), log)


def caught_inside():
    for v in range(4):
        try:
            if v % 2:
                raise ValueError(v)
            yield v
        except ValueError as e:
            yield ("caught", e.args)


print("9.", list(caught_inside()))


# --- 10. sys.settrace observes every resume (per-element fallback) ------------
# (The line of a resumed generator's `call` event is a separate pre-existing
# gap, so only `line` events carry their line here.)
events = []


def tracer(frame, event, arg):
    if frame.f_code.co_name == "traced":
        line = frame.f_lineno if event == "line" else None
        events.append((event, line, arg if event == "return" else None))
        return tracer
    return None


def traced():
    yield "t1"
    yield "t2"


sys.settrace(tracer)
try:
    traced_out = list(traced())
finally:
    sys.settrace(None)
print("10.", traced_out)
for ev in events:
    print("10.   ", ev)

events.clear()
print("10. after", list(traced()), events)


# --- 11. Hooks armed mid-drain, profiling, finalizers inside a drain ----------
mid_events = []


def mid_tracer(frame, event, arg):
    if frame.f_code.co_name == "arms_tracing":
        mid_events.append((event, arg if event == "return" else None))
        return mid_tracer
    return None


def arms_tracing():
    yield 1
    sys.settrace(mid_tracer)
    yield 2
    yield 3


try:
    print("11.", list(arms_tracing()))
finally:
    sys.settrace(None)
print("11.", mid_events)

profiled_events = []


def profiler(frame, event, arg):
    if frame.f_code.co_name == "profiled" and event in ("call", "return"):
        profiled_events.append((event, arg if event == "return" else None))


def profiled():
    yield "p1"
    yield "p2"


sys.setprofile(profiler)
profiled_out = tuple(profiled())
sys.setprofile(None)
print("11.", profiled_out, profiled_events)


class Finalized:
    def __init__(self, n):
        self.n = n

    def __del__(self):
        print("11. del", self.n)


def finalizes(n):
    for i in range(n):
        d = Finalized(i)
        print("11. made", i)
        yield i
    print("11. gen end")


print("11.", list(finalizes(3)))


# --- 12. sys.monitoring observes every start/yield/resume/return --------------
mon = sys.monitoring
E = mon.events
mon_log = []


def mon_on_start(code, offset):
    if code.co_name == "mon_gen":
        mon_log.append("start")


def mon_on_resume(code, offset):
    if code.co_name == "mon_gen":
        mon_log.append("resume")


def mon_on_yield(code, offset, val):
    if code.co_name == "mon_gen":
        mon_log.append(("yield", val))


def mon_on_return(code, offset, val):
    if code.co_name == "mon_gen":
        mon_log.append(("return", val))


def mon_gen():
    yield "m1"
    yield "m2"
    return "done"


mon_tid = 3
mon.use_tool_id(mon_tid, "v10b_collect_test")
try:
    mon.register_callback(mon_tid, E.PY_START, mon_on_start)
    mon.register_callback(mon_tid, E.PY_RESUME, mon_on_resume)
    mon.register_callback(mon_tid, E.PY_YIELD, mon_on_yield)
    mon.register_callback(mon_tid, E.PY_RETURN, mon_on_return)
    mon.set_events(mon_tid, E.PY_START | E.PY_RESUME | E.PY_YIELD | E.PY_RETURN)
    mon_out = list(mon_gen())
finally:
    mon.set_events(mon_tid, E.NO_EVENTS)
    for ev in (E.PY_START, E.PY_RESUME, E.PY_YIELD, E.PY_RETURN):
        mon.register_callback(mon_tid, ev, None)
    mon.free_tool_id(mon_tid)
print("12. mon", mon_out, mon_log)

# close() with finally after partial consumption, then list()
close_log = []


def closeable():
    try:
        yield "c1"
        yield "c2"
    except GeneratorExit:
        close_log.append("genexit")
        raise
    finally:
        close_log.append("finally")


cg = closeable()
print("12. close", next(cg), cg.close(), list(cg), close_log)


# --- 13. Larger drains -------------------------------------------------------
def fib(n):
    a, b = 0, 1
    for _ in range(n):
        yield a
        a, b = b, a + b


print("13.", list(fib(15)), sum(tuple(fib(30))))
big = list(gen(5000))
print("13.", len(big), big[0], big[-1], big == list(range(5000)))
