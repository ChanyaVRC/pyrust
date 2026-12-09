# `for x in gen():` re-entry bookkeeping (#4028): every resume of a driven
# generator re-enters the generator trampoline.  Trimming that bookkeeping must
# leave every observable piece of generator state exactly as CPython 3.12.3
# shows it: frame chains, gi_* flags, trace/profile/monitoring events, the
# generator protocol called mid-loop, handled-exception state, recursion
# accounting, StopIteration values, finalization, and the single-entry
# consumers (list / sum / ...).
import gc
import sys


def gen(n):
    for i in range(n):
        yield i


def chain_names(frame, limit=6):
    out = []
    while frame is not None and len(out) < limit:
        out.append(frame.f_code.co_name)
        frame = frame.f_back
    return out


# --- 1. sys._getframe() / f_back chain at every step -------------------------


def chain_gen(n):
    for i in range(n):
        here = sys._getframe()
        back = here.f_back
        yield (
            i,
            chain_names(here),
            back.f_code.co_name,
            back.f_lineno - first_line_of(back.f_code),
            sys._getframe(1) is back,
            here.f_code is chain_gen.__code__,
            back.f_code is chain_consumer.__code__,
        )


def first_line_of(code):
    return code.co_firstlineno


def chain_consumer():
    rows = []
    for row in chain_gen(3):
        rows.append(row)
    return rows


for row in chain_consumer():
    print("chain", row)


# Comprehension consumer (PEP 709 inlines it into the enclosing function).
def comp_consumer():
    return [row[1] for row in chain_gen(2)]


print("comp", comp_consumer())


# Frame identity: the generator's frame object is the same at every resume
# and is the one gi_frame reports between steps.
def identity_gen():
    for i in range(3):
        yield sys._getframe()


def identity_consumer():
    g = identity_gen()
    frames = []
    for f in g:
        frames.append(f)
        print("ident step", f is g.gi_frame, f.f_back is None)
    print("ident same", frames[0] is frames[1] is frames[2])
    print("ident after", g.gi_frame)


identity_consumer()


# Nested generators: an inner generator driven by an outer one.
def inner_chain(n):
    for i in range(n):
        yield chain_names(sys._getframe())


def outer_chain(n):
    for names in inner_chain(n):
        yield names + ["|"] + chain_names(sys._getframe())


def nested_consumer():
    for names in outer_chain(2):
        print("nested", names)


nested_consumer()


# `yield from` delegation: the delegate's f_back is the delegating generator.
def leaf(n):
    for i in range(n):
        yield chain_names(sys._getframe())


def delegator(n):
    r = yield from leaf(n)
    yield ["delegator-done", r]


def yf_consumer():
    for names in delegator(2):
        print("yieldfrom", names)


yf_consumer()


# --- 2. gi_running / gi_suspended / gi_frame / gi_yieldfrom ------------------


def flags(g):
    return (
        g.gi_running,
        g.gi_suspended,
        g.gi_frame is not None,
        g.gi_yieldfrom is not None,
    )


def self_observer(n):
    for i in range(n):
        yield ("inside", i, flags(observed))


observed = self_observer(3)
print("before", flags(observed))
for item in observed:
    print(item, "between", flags(observed), observed.gi_frame.f_lineno - self_observer.__code__.co_firstlineno)
print("after normal", flags(observed))


def raises_after(n):
    for i in range(n):
        yield i
    raise KeyError("done")


broken = raises_after(2)
try:
    for item in broken:
        print("raises_after item", item, flags(broken))
except KeyError as exc:
    print("after exceptional", repr(exc), flags(broken))


def yf_observer():
    yield from inner_for_flags()


def inner_for_flags():
    yield "x"
    yield "y"


yfo = yf_observer()
for item in yfo:
    print("yf", item, flags(yfo), type(yfo.gi_yieldfrom).__name__)
print("yf after", flags(yfo), yfo.gi_yieldfrom)


# --- 3. settrace / setprofile / sys.monitoring event logs --------------------


def traced_gen(n):
    yield 0
    yield n


def traced_consumer():
    total = 0
    for x in traced_gen(1):
        total += x
    return total


def make_tracer(log, base_names):
    # Every resume of a driven generator is a `call` / `return` pair under a
    # tracer; `line` events carry the line relative to the function.
    def tracer(frame, event, arg):
        name = frame.f_code.co_name
        if name in base_names:
            if event == "line":
                log.append((event, name, frame.f_lineno - frame.f_code.co_firstlineno))
            elif event == "exception":
                log.append((event, name, arg[0].__name__))
            elif event == "return":
                log.append((event, name, arg))
            else:
                log.append((event, name))
            return tracer
        return None

    return tracer


trace_log = []
sys.settrace(make_tracer(trace_log, {"traced_gen", "traced_consumer"}))
traced_result = traced_consumer()
sys.settrace(None)
print("settrace result", traced_result)
for entry in trace_log:
    print("trace", entry)


def raising_traced_gen():
    yield 1
    raise ValueError("traced")


def raising_traced_consumer():
    for x in raising_traced_gen():
        last = x


trace_log = []
sys.settrace(make_tracer(trace_log, {"raising_traced_gen", "raising_traced_consumer"}))
try:
    raising_traced_consumer()
except ValueError as exc:
    trace_log.append(("caught", repr(exc)))
sys.settrace(None)
for entry in trace_log:
    print("trace-exc", entry)

profile_log = []


def profiler(frame, event, arg):
    if event in ("call", "return") and frame.f_code.co_name in ("traced_gen", "traced_consumer"):
        profile_log.append((event, frame.f_code.co_name, arg))


sys.setprofile(profiler)
profiled_result = traced_consumer()
sys.setprofile(None)
print("setprofile result", profiled_result)
for entry in profile_log:
    print("profile", entry)

mon = sys.monitoring
TOOL = 3
mon.use_tool_id(TOOL, "gen4028")
mon_log = []
watched = {traced_gen.__code__, traced_consumer.__code__, raising_traced_gen.__code__}


def mon_cb(event_name):
    def cb(code, offset, *rest):
        if code in watched:
            extra = rest[0] if rest and isinstance(rest[0], (int, type(None))) else type(rest[0]).__name__ if rest else None
            mon_log.append((event_name, code.co_name, extra))

    return cb


E = mon.events
for name in ("PY_START", "PY_RESUME", "PY_YIELD", "PY_RETURN", "PY_UNWIND", "STOP_ITERATION"):
    mon.register_callback(TOOL, getattr(E, name), mon_cb(name))
mon.set_events(TOOL, E.PY_START | E.PY_RESUME | E.PY_YIELD | E.PY_RETURN | E.PY_UNWIND)
mon_result = traced_consumer()
try:
    for x in raising_traced_gen():
        pass
except ValueError:
    mon_log.append(("caught",))
mon.set_events(TOOL, 0)
for name in ("PY_START", "PY_RESUME", "PY_YIELD", "PY_RETURN", "PY_UNWIND", "STOP_ITERATION"):
    mon.register_callback(TOOL, getattr(E, name), None)
mon.free_tool_id(TOOL)
print("monitoring result", mon_result)
for entry in mon_log:
    print("monitor", entry)

# The drive must work again (no stale hook state) once every hook is off.
print("after hooks", sum(x for x in gen(5)), [x for x in gen(3)])


# --- 4. throw / close / send mid-loop and re-entrant drives ------------------


def plain(n):
    for i in range(n):
        yield i


def send_mid_loop():
    g = plain(6)
    seen = []
    for x in g:
        seen.append(x)
        if x == 1:
            seen.append(("sent", g.send("ignored")))
    return seen


print("send mid-loop", send_mid_loop())


def throw_mid_loop():
    g = plain(5)
    seen = []
    try:
        for x in g:
            seen.append(x)
            if x == 2:
                g.throw(KeyError("thrown"))
    except KeyError as exc:
        seen.append(("caught", repr(exc), g.gi_frame is None))
    seen.append(("after", list(g)))
    return seen


print("throw mid-loop", throw_mid_loop())


def close_mid_loop():
    g = plain(5)
    seen = []
    for x in g:
        seen.append(x)
        if x == 1:
            g.close()
            seen.append(("closed", flags(g)))
    seen.append(("after", next(g, "exhausted")))
    return seen


print("close mid-loop", close_mid_loop())


def next_mid_loop():
    g = plain(9)
    seen = []
    for x in g:
        seen.append((x, next(g), next(g, "dflt")))
    return seen


print("next mid-loop", next_mid_loop())


def reentrant(op):
    def body():
        yield 0
        yield op(me)
        yield 2

    me = body()
    out = []
    try:
        for x in me:
            out.append(x)
    except ValueError as exc:
        out.append(("ValueError", str(exc), flags(me)))
    out.append(("rest", list(me)))
    return out


print("reentrant next", reentrant(next))
print("reentrant send", reentrant(lambda g: g.send(None)))
print("reentrant throw", reentrant(lambda g: g.throw(KeyError("k"))))
print("reentrant close", reentrant(lambda g: g.close()))
print("reentrant list", reentrant(list))


def reentrant_for():
    def body():
        yield 0
        for y in me:
            yield ("inner", y)
        yield 3

    me = body()
    try:
        return [x for x in me]
    except ValueError as exc:
        return ("ValueError", str(exc), me.gi_running, list(me))


print("reentrant for", reentrant_for())


# --- 5. Handled-exception state across yields (#3713) ------------------------


def exc_view():
    return repr(sys.exception()), repr(sys.exc_info()[1])


def yields_in_except():
    try:
        raise KeyError("in-gen")
    except KeyError:
        yield ("in except", exc_view())
        yield ("still in except", exc_view())
    yield ("after except", exc_view())


def handled_consumer():
    for item in yields_in_except():
        print("hx", item, "consumer sees", exc_view())
    try:
        raise IndexError("consumer")
    except IndexError:
        for item in yields_in_except():
            print("hx in handler", item, "consumer sees", exc_view())
        print("hx handler end", exc_view())
    print("hx done", exc_view())


handled_consumer()


def plain_exc_view(n):
    for i in range(n):
        yield exc_view()


def driven_inside_handler():
    try:
        raise LookupError("outer")
    except LookupError:
        print("plain gen in handler", list(plain_exc_view(2)))
        for v in plain_exc_view(2):
            print("plain gen step", v, exc_view())
    print("plain gen after", [v for v in plain_exc_view(1)])


driven_inside_handler()


def finally_gen():
    try:
        yield 1
        yield 2
    finally:
        print("finally ran", exc_view())


for v in finally_gen():
    print("finally item", v)
for v in finally_gen():
    print("finally break", v)
    break
gc.collect()


# Tracebacks across a multi-level pipeline.
def stage_a():
    yield 1
    yield 1 // 0


def stage_b():
    for x in stage_a():
        yield x + 1


def stage_c():
    for x in stage_b():
        yield x * 2


def pipeline_tb():
    try:
        for x in stage_c():
            print("pipe item", x)
    except ZeroDivisionError as exc:
        firsts = {
            f.__name__: f.__code__.co_firstlineno
            for f in (pipeline_tb, stage_a, stage_b, stage_c)
        }
        tb = exc.__traceback__
        frames = []
        while tb is not None:
            name = tb.tb_frame.f_code.co_name
            frames.append((name, tb.tb_lineno - firsts[name]))
            tb = tb.tb_next
        print("pipe tb", frames)
        print("pipe context", exc.__context__, exc.__cause__)


pipeline_tb()


def stop_inside():
    yield 1
    raise StopIteration("leaked")


try:
    for v in stop_inside():
        print("pep479 item", v)
except RuntimeError as exc:
    print("pep479", repr(exc), repr(exc.__cause__))


# --- 6. Recursion limit with nested generator pipelines ----------------------


def deep_pipe(d):
    if d == 0:
        yield from gen(2)
        return
    for x in deep_pipe(d - 1):
        yield x


def deep_for(d):
    if d == 0:
        for i in range(2):
            yield i
        return
    for x in deep_for(d - 1):
        yield x + 1


old_limit = sys.getrecursionlimit()
sys.setrecursionlimit(120)
for maker in (deep_for, deep_pipe):
    try:
        list(maker(500))
        print("no recursion error", maker.__name__)
    except RecursionError as exc:
        print("RecursionError", maker.__name__, str(exc))
    try:
        total = 0
        for x in maker(500):
            total += x
        print("no recursion error (for)", maker.__name__)
    except RecursionError as exc:
        print("RecursionError (for)", maker.__name__, str(exc))
    print("shallow after", maker.__name__, list(maker(10)))
sys.setrecursionlimit(old_limit)
print("limit restored", sys.getrecursionlimit() == old_limit)


def down(d):
    yield d
    for x in down(d + 1):
        yield x


def depth_for(limit):
    # Every driven generator frame counts once against the limit, so the
    # exact depth reached before RecursionError matches CPython.
    sys.setrecursionlimit(limit)
    reached = []
    try:
        for d in down(0):
            reached.append(d)
    except RecursionError as exc:
        reached.append(str(exc))
    sys.setrecursionlimit(old_limit)
    return len(reached), reached[-2:]


def depth_list(limit):
    sys.setrecursionlimit(limit)
    try:
        result = len(list(down(0)))
    except RecursionError as exc:
        result = str(exc)
    sys.setrecursionlimit(old_limit)
    return result


def depth_next(limit):
    sys.setrecursionlimit(limit)
    g = down(0)
    steps = 0
    try:
        while True:
            next(g)
            steps += 1
    except RecursionError:
        pass
    sys.setrecursionlimit(old_limit)
    return steps, g.gi_running, g.gi_frame is None


for limit in (30, 55, 80):
    print("depth", limit, depth_for(limit), depth_list(limit), depth_next(limit))
print("depth after", list(down(0).__next__() for _ in range(2)), sum(gen(10)))


# --- 7. StopIteration values and finalization ---------------------------------


def returns(v):
    yield "a"
    return v


def collect_return(v):
    r = yield from returns(v)
    return r


g = returns(42)
print("ret", [x for x in g])
try:
    next(g)
except StopIteration as exc:
    print("ret again", exc.value, exc.args)
g = collect_return(7)
for x in g:
    print("collect item", x)
try:
    next(g)
except StopIteration as exc:
    print("collect after", exc.value)
g = returns(9)
print("next value", next(g))
try:
    next(g)
except StopIteration as exc:
    print("stop value", exc.value, exc.args)
g = returns(None)
next(g)
try:
    next(g)
except StopIteration as exc:
    print("stop none", exc.value, exc.args)
g = returns((1, 2))
next(g)
try:
    next(g)
except StopIteration as exc:
    print("stop tuple", exc.value, exc.args)


class Noisy:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        print("del", self.tag)


def holds(tag, n):
    keep = Noisy(tag)
    for i in range(n):
        yield i
    print("holds end", keep.tag)


for x in holds("exhausted", 2):
    print("holds item", x)
print("after exhausted loop")
for x in holds("broken", 5):
    if x == 1:
        break
print("after break")
gc.collect()
print("after collect")


def guarded(tag):
    try:
        for i in range(5):
            yield i
    except GeneratorExit:
        print("GeneratorExit", tag)
        raise
    finally:
        print("guarded finally", tag)


g = guarded("del")
for x in g:
    if x == 2:
        break
print("before del")
del g
gc.collect()
print("after del")


def cyclic():
    me = yield 0
    yield me


cg = cyclic()
next(cg)
cg.send(cg)
del cg
print("cycle collected", gc.collect() >= 0)


# --- 8. Single-entry consumers stay unchanged --------------------------------

print("list", list(gen(5)))
print("tuple", tuple(gen(4)))
print("sum", sum(gen(101)))
print("sum start", sum(gen(10), 100))
print("min max", min(gen(5)), max(gen(5)))
print("sorted", sorted(gen(4), reverse=True))
print("join", "-".join(str(x) for x in gen(4)))
print("set", sorted(set(gen(4))))
print("dict", dict((x, x * x) for x in gen(3)))
print("any all", any(gen(3)), all(gen(3)))
print("enumerate", list(enumerate(gen(3))))
print("zip", list(zip(gen(3), gen(4))))
print("map", list(map(str, gen(3))))
print("unpack", [*gen(3)], (lambda *a: a)(*gen(2)))
print("listcomp nested", [[y for y in gen(x)] for x in gen(4)])


def many_short():
    total = 0
    for _ in range(200):
        for x in gen(3):
            total += x
    return total


print("many short", many_short())


def mixed_drive():
    g = gen(10)
    out = []
    for x in g:
        out.append(x)
        if x % 3 == 0:
            out.append(next(g, None))
    return out, list(g)


print("mixed", mixed_drive())


def swap_slot():
    # The same loop slot drives different generator objects in turn.
    out = []
    for g in [gen(2), gen(3), (y * 10 for y in range(2))]:
        for x in g:
            out.append(x)
    return out


print("swap slot", swap_slot())
