# Issue #3859: `sys.monitoring` (PEP 669) event dispatch, compared with
# CPython 3.12.3.
#
# Events are recorded only for the code objects under test (local event sets,
# or a filter on the reporting code's name for global ones), and lines are
# printed relative to `co_firstlineno`. Shapes whose instruction layout
# differs between a register VM and CPython's bytecode are left out: the line
# of offset 0 (CPython's `RESUME` sits on the `def` line), `try:` lines,
# exception-handler offsets, cleanup-handler `RERAISE`s, jump-threaded
# `continue` / `break`, conditional expressions and `sum(genexpr)`.
import sys

M = sys.monitoring
E = M.events
TOOL = 3
TARGETS = set()
log = []


def describe(value):
    if value is M.MISSING:
        return "MISSING"
    if isinstance(value, BaseException):
        return f"{type(value).__name__}{value.args!r}"
    if isinstance(value, type):
        return f"<class {value.__name__}>"
    if callable(value):
        name = getattr(value, "__qualname__", None) or getattr(value, "__name__", "?")
        return f"{type(value).__name__}:{name}"
    if isinstance(value, (int, str, float, tuple, list, dict, type(None))):
        return repr(value)
    return f"<{type(value).__name__}>"


def line_of(code, offset):
    if offset == 0:
        # CPython's offset 0 is `RESUME` on the `def` line.
        return "start"
    for start, end, line in code.co_lines():
        if start <= offset < end and line is not None:
            return line - code.co_firstlineno
    return None


def recorder(name):
    def callback(code, *args):
        if code.co_name not in TARGETS:
            return None
        if name == "LINE":
            log.append((name, code.co_name, args[0] - code.co_firstlineno))
        elif name in ("PY_START", "PY_RESUME"):
            log.append((name, code.co_name))
        elif name in ("PY_RETURN", "PY_YIELD", "STOP_ITERATION", "PY_THROW", "PY_UNWIND"):
            log.append((name, code.co_name, describe(args[1])))
        elif name == "EXCEPTION_HANDLED":
            log.append((name, code.co_name, describe(args[1])))
        elif name in ("RAISE", "RERAISE"):
            log.append((name, code.co_name, line_of(code, args[0]), describe(args[1])))
        elif name in ("CALL", "C_RETURN", "C_RAISE"):
            log.append((name, code.co_name, line_of(code, args[0]), describe(args[1]), describe(args[2])))
        elif name == "BRANCH":
            log.append((name, code.co_name, line_of(code, args[0])))
        elif name == "JUMP":
            log.append((name, code.co_name, line_of(code, args[0]), line_of(code, args[1])))
        return None

    return callback


EVENT_NAMES = [
    "PY_START", "PY_RESUME", "PY_RETURN", "PY_YIELD", "CALL", "LINE", "JUMP",
    "BRANCH", "STOP_ITERATION", "RAISE", "EXCEPTION_HANDLED", "PY_UNWIND",
    "PY_THROW", "RERAISE", "C_RETURN", "C_RAISE",
]


def register_all():
    for name in EVENT_NAMES:
        M.register_callback(TOOL, getattr(E, name), recorder(name))


def run(label, events, fn, *targets):
    log.clear()
    TARGETS.clear()
    TARGETS.update(f.__name__ for f in targets)
    local = events & ((1 << 10) - 1 | E.C_RETURN | E.C_RAISE)
    for f in targets:
        M.set_local_events(TOOL, f.__code__, local)
    M.set_events(TOOL, events & ~local)
    try:
        result = fn()
    except Exception as exc:
        result = f"escaped {describe(exc)}"
    M.set_events(TOOL, 0)
    for f in targets:
        M.set_local_events(TOOL, f.__code__, 0)
    print("==", label, "->", describe(result))
    for entry in log:
        print("  ", entry)


M.use_tool_id(TOOL, "parity")
register_all()

# ── Frame events ─────────────────────────────────────────────────────────────


def add(a, b):
    return a + b


def calls_add():
    return add(1, 2) + add(3, 4)


run("start/return", E.PY_START | E.PY_RETURN, calls_add, calls_add, add)


def gen():
    x = yield 1
    yield x + 1
    return "done"


def drive_gen():
    g = gen()
    first = next(g)
    second = g.send(10)
    try:
        next(g)
    except StopIteration as stop:
        return first, second, stop.value


run(
    "generator",
    E.PY_START | E.PY_RESUME | E.PY_RETURN | E.PY_YIELD,
    drive_gen,
    drive_gen,
    gen,
)


def sub():
    yield 1
    yield 2
    return 9


def deleg():
    result = yield from sub()
    return result


def drive_deleg():
    return list(deleg())


run(
    "yield-from",
    E.PY_START | E.PY_RESUME | E.PY_RETURN | E.PY_YIELD | E.STOP_ITERATION,
    drive_deleg,
    drive_deleg,
    deleg,
    sub,
)


async def co_inner():
    return 4


async def co_outer():
    value = await co_inner()
    return value * 2


def drive_coro():
    coro = co_outer()
    try:
        coro.send(None)
    except StopIteration as stop:
        return stop.value


run(
    "coroutine",
    E.PY_START | E.PY_RETURN | E.STOP_ITERATION,
    drive_coro,
    drive_coro,
    co_outer,
    co_inner,
)


def gen_with_handler():
    try:
        yield 1
    except KeyError as exc:
        yield f"caught {exc.args[0]}"
    yield 3


def drive_throw():
    g = gen_with_handler()
    out = [next(g), g.throw(KeyError("k")), next(g)]
    return out


run(
    "throw",
    E.PY_START | E.PY_RESUME | E.PY_YIELD | E.PY_THROW | E.RAISE | E.EXCEPTION_HANDLED,
    drive_throw,
    drive_throw,
    gen_with_handler,
)


def unstarted():
    yield 1


def drive_unstarted_throw():
    g = unstarted()
    try:
        g.throw(ValueError("v"))
    except ValueError as exc:
        return f"caught {exc.args[0]}"


def drive_unstarted_close():
    g = unstarted()
    g.close()
    return "closed"


EXC_EVENTS = E.PY_START | E.PY_THROW | E.RAISE | E.PY_UNWIND | E.EXCEPTION_HANDLED
run("throw-unstarted", EXC_EVENTS, drive_unstarted_throw, drive_unstarted_throw, unstarted)
run("close-unstarted", EXC_EVENTS, drive_unstarted_close, drive_unstarted_close, unstarted)

# ── Exceptions ───────────────────────────────────────────────────────────────


def fails(key):
    return {}[key]


def propagates():
    return fails("k")


def catches():
    try:
        propagates()
    except KeyError as exc:
        return f"handled {exc.args[0]}"


run(
    "raise/unwind/handled",
    E.RAISE | E.PY_UNWIND | E.EXCEPTION_HANDLED | E.PY_RETURN,
    catches,
    catches,
    propagates,
    fails,
)


def escapes():
    raise RuntimeError("out")


run("escape", E.RAISE | E.PY_UNWIND | E.PY_START, escapes, escapes)

# ── Calls ────────────────────────────────────────────────────────────────────


class Box:
    def method(self, value):
        return value

    @staticmethod
    def static(value):
        return value

    @classmethod
    def klass(cls, value):
        return value


def kw_target(*args, **kwargs):
    return len(args) + len(kwargs)


def calls():
    box = Box()
    box.method(1)
    Box.static(2)
    Box.klass(3)
    bound = box.method
    bound(4)
    kw_target(a=1)
    kw_target(*[5, 6])
    kw_target(**{})
    kw_target()
    len([1, 2])
    sorted([3, 1], key=None)
    s = "text"
    s.upper()
    [].append(7)
    dict(a=1)
    int("5")
    return "ok"


run("calls", E.CALL | E.C_RETURN | E.C_RAISE, calls, calls)


def c_raise():
    try:
        int("x")
    except ValueError:
        return "c_raise handled"


run("c_raise", E.CALL | E.C_RETURN | E.C_RAISE | E.RAISE | E.EXCEPTION_HANDLED, c_raise, c_raise)

# ── Lines and control flow ───────────────────────────────────────────────────


def lines(flag):
    total = 0
    if flag:
        total += 1
    else:
        total -= 1
    count = 0
    for i in range(3):
        if i % 2:
            count += i
    n = 0
    while n < 2:
        n += 1
    return total + count + n


def collect(seq):
    found = []
    for item in seq:
        if item > 1:
            found.append(item)
    return found


run("line", E.LINE, lambda: lines(True), lines)
run("line-else", E.LINE, lambda: lines(False), lines)
run("branch/jump", E.BRANCH | E.JUMP, lambda: lines(True), lines)
run("collect", E.LINE | E.BRANCH | E.JUMP, lambda: collect([1, 2, 3]), collect)


def listcomp():
    squares = [i * i for i in range(3)]
    return squares


run("inlined comprehension", E.PY_START | E.PY_RETURN | E.LINE, listcomp, listcomp)


def gen_lines():
    a = 1
    x = yield a
    y = (yield x) + 1
    yield y


def drive_gen_lines():
    g = gen_lines()
    return [next(g), g.send(5), g.send(6)]


run("generator lines", E.LINE | E.PY_RESUME, drive_gen_lines, gen_lines)

# ── DISABLE, restart_events, tool order ──────────────────────────────────────


def loop3():
    total = 0
    for i in range(3):
        total += i
    return total


seen = []


def disable_line(code, line):
    if code.co_name == "loop3":
        seen.append(line - code.co_firstlineno)
        return M.DISABLE
    return None


M.register_callback(TOOL, E.LINE, disable_line)
M.set_local_events(TOOL, loop3.__code__, E.LINE)
loop3()
print("disable first run:", seen)
seen.clear()
loop3()
print("disable second run:", seen)
M.restart_events()
loop3()
print("after restart_events:", seen)
M.set_local_events(TOOL, loop3.__code__, 0)

M.register_callback(TOOL, E.C_RETURN, lambda *args: M.DISABLE)
M.register_callback(TOOL, E.CALL, lambda *args: None)
M.set_local_events(TOOL, loop3.__code__, E.CALL)
try:
    loop3()
    print("non-local DISABLE: no error")
except ValueError as exc:
    print("non-local DISABLE:", exc)
print("C_RETURN callback after DISABLE:", M.register_callback(TOOL, E.C_RETURN, None))
M.set_local_events(TOOL, loop3.__code__, 0)
register_all()

order = []
for tool in (0, 2, 5):
    if tool != TOOL:
        M.use_tool_id(tool, f"tool{tool}")
for tool in (0, 2, 3, 5):
    M.register_callback(tool, E.PY_START, (lambda t: lambda code, off: order.append(t) if code.co_name == "add" else None)(tool))
    M.set_local_events(tool, add.__code__, E.PY_START)
add(0, 0)
print("tool order:", order)
for tool in (0, 2, 3, 5):
    M.set_local_events(tool, add.__code__, 0)
    M.register_callback(tool, E.PY_START, None)
for tool in (0, 2, 5):
    M.free_tool_id(tool)
register_all()

# ── Callback errors and re-entrancy ──────────────────────────────────────────


def victim():
    return "victim body ran"


def raising_start(code, offset):
    if code.co_name == "victim":
        raise LookupError("from PY_START")


M.register_callback(TOOL, E.PY_START, raising_start)
M.set_local_events(TOOL, victim.__code__, E.PY_START)
try:
    print(victim())
except LookupError as exc:
    print("PY_START callback error:", exc)
M.set_local_events(TOOL, victim.__code__, 0)


def raising_return(code, offset, value):
    if code.co_name == "victim":
        raise LookupError(f"from PY_RETURN with {value!r}")


M.register_callback(TOOL, E.PY_RETURN, raising_return)
M.set_local_events(TOOL, victim.__code__, E.PY_RETURN)
try:
    print(victim())
except LookupError as exc:
    print("PY_RETURN callback error:", exc)
M.set_local_events(TOOL, victim.__code__, 0)
register_all()

nested = []


def reentrant(code, offset):
    if code.co_name in ("add", "calls_add"):
        nested.append(code.co_name)
        add(5, 5)


M.register_callback(TOOL, E.PY_START, reentrant)
M.set_local_events(TOOL, add.__code__, E.PY_START)
M.set_local_events(TOOL, calls_add.__code__, E.PY_START)
calls_add()
print("re-entrancy suppressed:", nested)
M.set_local_events(TOOL, add.__code__, 0)
M.set_local_events(TOOL, calls_add.__code__, 0)

stopped = []


def stopper(code, offset):
    if code.co_name in ("add", "calls_add"):
        stopped.append(code.co_name)
        M.set_events(TOOL, 0)


M.register_callback(TOOL, E.PY_START, stopper)
M.set_events(TOOL, E.PY_START)
calls_add()
print("set_events(0) inside a callback:", stopped, M.get_events(TOOL))
register_all()

trace_order = []


def tracer(frame, event, arg):
    if frame.f_code.co_name == "add" and event == "call":
        trace_order.append("trace")
    return None


def monitor_start(code, offset):
    if code.co_name == "add":
        trace_order.append("monitor")


M.register_callback(TOOL, E.PY_START, monitor_start)
M.set_local_events(TOOL, add.__code__, E.PY_START)
sys.settrace(tracer)
add(1, 1)
sys.settrace(None)
M.set_local_events(TOOL, add.__code__, 0)
print("settrace before monitoring:", trace_order)
register_all()

# ── API surface ──────────────────────────────────────────────────────────────


def attempt(label, fn):
    try:
        print(label, "->", describe(fn()))
    except Exception as exc:
        print(label, "!!", type(exc).__name__, exc)


attempt("use_tool_id(6)", lambda: M.use_tool_id(6, "x"))
attempt("use_tool_id name", lambda: M.use_tool_id(1, 5))
attempt("use_tool_id in use", lambda: M.use_tool_id(TOOL, "again"))
attempt("use_tool_id arity", lambda: M.use_tool_id(1))
attempt("use_tool_id kw", lambda: M.use_tool_id(1, name="x"))
attempt("use_tool_id overflow", lambda: M.use_tool_id(2**40, "x"))
attempt("get_tool arity", lambda: M.get_tool())
attempt("set_events unused", lambda: M.set_events(2, E.LINE))
attempt("set_events range", lambda: M.set_events(TOOL, 1 << 17))
attempt("set_events negative", lambda: M.set_events(TOOL, -1))
attempt("set_events C_RETURN", lambda: M.set_events(TOOL, E.C_RETURN))
attempt("set_events CALL|C_*", lambda: M.set_events(TOOL, E.CALL | E.C_RETURN | E.C_RAISE))
attempt("get_events", lambda: M.get_events(TOOL))
M.set_events(TOOL, 0)
attempt("set_local_events non-code", lambda: M.set_local_events(9, add, 0))
attempt("set_local_events RAISE", lambda: M.set_local_events(TOOL, add.__code__, E.RAISE))
attempt("set_local_events -1", lambda: M.set_local_events(TOOL, add.__code__, -1))
attempt("set_local_events unused", lambda: M.set_local_events(2, add.__code__, E.LINE))
attempt("set_local_events CALL|C_*", lambda: M.set_local_events(TOOL, add.__code__, E.CALL | E.C_RETURN | E.C_RAISE))
attempt("get_local_events", lambda: M.get_local_events(TOOL, add.__code__))
M.set_local_events(TOOL, add.__code__, 0)
attempt("get_local_events non-code", lambda: M.get_local_events(TOOL, add))
attempt("register_callback two events", lambda: M.register_callback(TOOL, E.LINE | E.CALL, None))
attempt("register_callback invalid", lambda: M.register_callback(TOOL, 1 << 17, None))
attempt("register_callback non-callable", lambda: M.register_callback(TOOL, E.INSTRUCTION, 5))
attempt("register_callback previous", lambda: M.register_callback(TOOL, E.INSTRUCTION, None))
attempt("restart_events arity", lambda: M.restart_events(1))
attempt("_all_events empty", lambda: M._all_events())
M.set_events(TOOL, E.PY_START | E.RAISE)
attempt("_all_events", lambda: sorted(M._all_events().items()))
M.set_events(TOOL, 0)
M.free_tool_id(TOOL)
attempt("free keeps callbacks", lambda: M.register_callback(TOOL, E.PY_START, None) is not None)
print("sentinels:", type(M.MISSING).__name__, type(M.DISABLE).__name__, M.MISSING is not M.DISABLE)
