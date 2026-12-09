# Issue #4033 (W9): a sync `with` statement loads and calls __enter__/__exit__
# through a fused special-method load (LoadSpecialForWith) plus a fused call
# (CallSpecialForWith). The fast path only fires for a plain Python function
# found on an unshadowed class; every other shape (descriptors, native context
# managers, missing methods, tracing, class patching) must behave exactly like
# the generic attribute load + call.
import contextlib
import io
import os
import sys
import tempfile
import threading


def err(fn):
    try:
        return fn()
    except BaseException as e:
        return f"{type(e).__name__}: {e}"


def chain(fn):
    try:
        fn()
    except BaseException as e:
        rows = []
        cur = e
        while cur is not None:
            rows.append(f"{type(cur).__name__}: {cur}")
            cur = cur.__context__
        return rows
    return "no error"


def walk(tb):
    rows = []
    n = tb
    while n is not None:
        rows.append((n.tb_lineno - BASE, n.tb_frame.f_code.co_name))
        n = n.tb_next
    return rows


BASE = sys._getframe().f_lineno


class CM:
    def __init__(self, log, name="cm", ret=False):
        self.log = log
        self.name = name
        self.ret = ret

    def __enter__(self):
        self.log.append(f"enter {self.name}")
        return self

    def __exit__(self, t, v, tb):
        self.log.append(f"exit {self.name} {t.__name__ if t else None} {v!r} {tb is not None}")
        return self.ret


# 1. Hot loop: the enter result binds, the exit sees (None, None, None).
def basic(n):
    log = []
    total = 0
    for i in range(n):
        with CM(log, f"c{i}") as c:
            total += len(c.name)
    return total, log[:4], len(log)


for _ in range(3):
    r = basic(40)
print("basic", r)


def enter_value():
    class Value:
        def __enter__(self):
            return 42

        def __exit__(self, *args):
            return None

    out = []
    for _ in range(5):
        with Value() as v:
            out.append(v)
        with Value():
            out.append("no-as")
    return out


print("enter value", enter_value())


# `*args` special methods on both exit paths, hot.
class VarCM:
    def __init__(self, log):
        self.log = log

    def __enter__(self, *args):
        self.log.append(len(args))
        return self

    def __exit__(self, *args):
        self.log.append(tuple(type(a).__name__ for a in args))
        return args[0] is KeyError


def var_hot(n):
    log = []
    cm = VarCM(log)
    for i in range(n):
        with cm:
            pass
        try:
            with cm:
                raise KeyError(i)
        except KeyError:
            log.append("escaped")
    return log[:6], len(log)


for _ in range(3):
    r = var_hot(30)
print("varargs hot", r)


# 2. __exit__ suppression matrix (truthiness of the return value).
class Bool:
    def __init__(self, v):
        self.v = v

    def __bool__(self):
        return self.v

    def __repr__(self):
        return f"Bool({self.v})"


class Len:
    def __init__(self, n):
        self.n = n

    def __len__(self):
        return self.n

    def __repr__(self):
        return f"Len({self.n})"


class BadBool:
    def __bool__(self):
        raise ValueError("bad bool")

    def __repr__(self):
        return "BadBool()"


def suppress(ret):
    log = []
    try:
        with CM(log, "s", ret):
            raise KeyError("k")
        log.append("after-with")
    except KeyError as e:
        log.append(f"escaped {e!r}")
    return log


for ret in (True, False, 1, 0, None, "", "x", [], [0], Bool(True), Bool(False), Len(0), Len(2)):
    for _ in range(3):
        r = suppress(ret)
    print("suppress", repr(ret), r)

print("badbool", chain(lambda: suppress(BadBool())))


# The normal-exit return value is discarded, never truth-tested.
def normal_exit_ignored(ret):
    log = []
    with CM(log, "n", ret):
        log.append("body")
    log.append("after")
    return log


print("normal exit badbool", normal_exit_ignored(BadBool()))
print("normal exit true", normal_exit_ignored(True))


# 3. Raising __enter__ / __exit__.
class EnterRaises:
    def __init__(self, log):
        self.log = log

    def __enter__(self):
        self.log.append("enter")
        raise RuntimeError("enter boom")

    def __exit__(self, *args):
        self.log.append("exit (unexpected)")
        return True


def enter_raises():
    log = []
    try:
        with EnterRaises(log):
            log.append("body (unexpected)")
    except RuntimeError as e:
        log.append(f"caught {e}")
    return log


for _ in range(3):
    r = enter_raises()
print("enter raises", r)


class ExitRaises:
    def __init__(self, log):
        self.log = log

    def __enter__(self):
        return self

    def __exit__(self, t, v, tb):
        self.log.append(f"exit {t.__name__ if t else None}")
        raise RuntimeError("exit boom")


def exit_raises_normal(log):
    with ExitRaises(log):
        log.append("body")


def exit_raises_exc(log):
    with ExitRaises(log):
        raise KeyError("orig")


for _ in range(3):
    log = []
    a = chain(lambda: exit_raises_normal(log))
    b = chain(lambda: exit_raises_exc(log))
print("exit raises", a, b, log)


# 4. break / continue / return inside `with`, in loops and generators.
def flow(log):
    out = []
    for i in range(6):
        with CM(log, f"f{i}"):
            if i == 1:
                continue
            if i == 3:
                break
            out.append(i)
    return out


def ret_in_with(log):
    for i in range(3):
        with CM(log, f"r{i}") as c:
            if i == 1:
                return c.name
    return None


def while_flow(log):
    i = 0
    while True:
        i += 1
        with CM(log, f"w{i}"):
            if i < 3:
                continue
            break
    return i


def nested_flow(log):
    for i in range(3):
        with CM(log, f"o{i}"):
            for j in range(3):
                with CM(log, f"i{i}{j}"):
                    if j == 1:
                        break
            if i == 1:
                return i
    return None


for fn in (flow, ret_in_with, while_flow, nested_flow):
    for _ in range(3):
        log = []
        r = fn(log)
    print(fn.__name__, r, log)


def gen(log):
    for i in range(4):
        with CM(log, f"g{i}"):
            if i == 1:
                continue
            yield i
            if i == 2:
                return


def gen_close(log):
    with CM(log, "gc"):
        yield 1
        yield 2


def gen_throw(log):
    with CM(log, "gt", True):
        yield 1
    yield "after suppressed throw"


for _ in range(3):
    log = []
    r = list(gen(log))
print("gen", r, log)

log = []
g = gen_close(log)
print("gen close", next(g), g.close(), log)

log = []
g = gen_throw(log)
print("gen throw", next(g), g.throw(KeyError("t")), log)


# A sync `with` inside a coroutine, suspended across an await.
class Suspend:
    def __await__(self):
        yield "suspended"


async def coro_with(log):
    for i in range(3):
        with CM(log, f"co{i}") as c:
            await Suspend()
            if i == 1:
                return c.name
    return None


def drive(coro):
    out = []
    try:
        while True:
            out.append(coro.send(None))
    except StopIteration as e:
        out.append(e.value)
    return out


for _ in range(3):
    log = []
    r = drive(coro_with(log))
print("coroutine", r, log)


# 5. Issue #2419: a raising __exit__ attributes the frame to the `with` header.
class ExitBoom:
    def __enter__(self):
        return self

    def __exit__(self, *args):
        raise ValueError("from exit")


def tb_exc():
    with ExitBoom():
        raise KeyError("orig")


def tb_nested():
    with CM([]):
        with ExitBoom():
            raise KeyError("orig")


for fn in (tb_exc, tb_nested):
    for _ in range(3):
        try:
            fn()
        except ValueError as e:
            rows = walk(e.__traceback__)
    print("tb", fn.__name__, rows)


# 6. Descriptor shapes for __enter__/__exit__ (never the plain-function path).
class ClassStatic:
    log = []

    @classmethod
    def __enter__(cls):
        return f"classmethod {cls.__name__}"

    @staticmethod
    def __exit__(*args):
        ClassStatic.log.append(len(args))
        return False


class PropCM:
    @property
    def __enter__(self):
        return lambda: "property enter"

    @property
    def __exit__(self):
        return lambda *args: args[0] is KeyError


class CallableObj:
    def __init__(self, tag):
        self.tag = tag

    def __call__(self, *args):
        return (self.tag, len(args))


class CallableCM:
    __enter__ = CallableObj("enter")
    __exit__ = CallableObj("exit")


class GetDesc:
    def __get__(self, inst, owner):
        return lambda *args: ("desc", type(inst).__name__, len(args))


class DescCM:
    __enter__ = GetDesc()
    __exit__ = GetDesc()


class Base:
    def __enter__(self):
        return "inherited"

    def __exit__(self, *args):
        return isinstance(args[1], KeyError)


class Child(Base):
    pass


def enter_once(factory):
    with factory() as v:
        return v


def raise_once(factory):
    try:
        with factory():
            raise KeyError("x")
        return "suppressed"
    except KeyError:
        return "raised"


def shapes(factory):
    out = []
    for _ in range(3):
        out.append(enter_once(factory))
        out.append(raise_once(factory))
    return out


for factory in (ClassStatic, PropCM, CallableCM, DescCM, Child):
    print("shape", factory.__name__, shapes(factory))
print("static exit argc", ClassStatic.log)


# Functions with defaults / varargs / keyword-only as __enter__/__exit__.
class Varargs:
    def __enter__(self, *args, **kw):
        return ("enter", args, kw)

    def __exit__(self, *args):
        return len(args) == 3 and args[0] is KeyError


class Defaults:
    def __enter__(self, a=1, b=2):
        return ("enter", a, b)

    def __exit__(self, t, v, tb, extra="x", *, kw=None):
        return t is KeyError and extra == "x" and kw is None


class WrongArity:
    def __enter__(self, needed):
        return needed

    def __exit__(self):
        return True


for factory in (Varargs, Defaults):
    print("arity", factory.__name__, shapes(factory))
print("wrong arity enter", err(lambda: shapes(WrongArity)))


class WrongExit:
    def __enter__(self):
        return self

    def __exit__(self):
        return True


def wrong_exit():
    with WrongExit():
        pass


print("wrong arity exit", err(wrong_exit))


# 7. Native context managers.
def natives():
    out = []
    with io.StringIO() as s:
        s.write("hello")
        out.append(s.getvalue())
    out.append(s.closed)
    with contextlib.nullcontext("nc") as v:
        out.append(v)
    lock = threading.Lock()
    with lock:
        out.append(lock.locked())
    out.append(lock.locked())
    rlock = threading.RLock()
    with rlock:
        with rlock:
            out.append("rlock")
    with tempfile.TemporaryDirectory() as d:
        out.append(os.path.isdir(d))
    out.append(os.path.isdir(d))
    with tempfile.TemporaryFile("w+") as f:
        f.write("tmp")
        f.seek(0)
        out.append(f.read())
    out.append(f.closed)
    with contextlib.suppress(KeyError):
        raise KeyError("suppressed")
    out.append("after suppress")

    @contextlib.contextmanager
    def managed(tag):
        out.append(f"setup {tag}")
        try:
            yield tag
        finally:
            out.append(f"teardown {tag}")

    with managed("a") as v:
        out.append(v)
    with contextlib.ExitStack() as stack:
        stack.callback(out.append, "exitstack callback")
        out.append(stack.enter_context(managed("b")))
    return out


for _ in range(2):
    r = natives()
print("natives", r)


# 8. Polymorphic sites: one `with` header sees many receiver types.
def use(cm):
    with cm as v:
        return v if not hasattr(v, "name") else v.name


def poly():
    log = []
    out = []
    makers = [
        lambda: CM(log, "p"),
        lambda: io.StringIO("s"),
        lambda: contextlib.nullcontext(7),
        Child,
        CallableCM,
        PropCM,
        lambda: CM(log, "q"),
    ]
    for i in range(21):
        v = use(makers[i % len(makers)]())
        out.append(type(v).__name__ if not isinstance(v, (str, int, tuple)) else v)
    return out[:7], len(out), len(log)


print("poly", poly())


# 9. Mid-loop class patching / deletion and late attribute additions.
def patching():
    class P:
        def __enter__(self):
            return "orig enter"

        def __exit__(self, *args):
            return False

    out = []
    for i in range(12):
        if i == 3:
            P.__enter__ = lambda self: "patched enter"
        if i == 5:
            P.__exit__ = lambda self, t, v, tb: t is KeyError
        if i == 7:
            del P.__enter__
        if i == 9:
            P.__enter__ = classmethod(lambda cls: "classmethod enter")
        try:
            with P() as v:
                out.append(v)
                if i % 2:
                    raise KeyError(i)
            out.append(f"ok {i}")
        except KeyError as e:
            out.append(f"raised {e}")
        except TypeError as e:
            out.append(f"TypeError {e}")
    return out


print("patching", patching())


def base_patching():
    class B:
        def __enter__(self):
            return "base"

        def __exit__(self, *args):
            return False

    class D(B):
        pass

    out = []
    for i in range(8):
        if i == 3:
            D.__enter__ = lambda self: "derived"
        if i == 5:
            B.__enter__ = lambda self: "base patched"
            del D.__enter__
        with D() as v:
            out.append(v)
    return out


print("base patching", base_patching())


def getattribute_class():
    class G:
        def __getattribute__(self, name):
            return object.__getattribute__(self, name)

        def __enter__(self):
            return "getattribute-defined"

        def __exit__(self, *args):
            return True

    return shapes(G)


print("getattribute class", getattribute_class())


# 10. Missing protocol methods.
class NoEnter:
    def __exit__(self, *args):
        return True


class NoExit:
    def __enter__(self):
        return self


class Neither:
    pass


def missing(cls):
    with cls():
        return "body (unexpected)"


for cls in (NoEnter, NoExit, Neither, int):
    for _ in range(3):
        r = err(lambda: missing(cls))
    print("missing", cls.__name__, r)


# 11. settrace call/line/return events across the fused calls (line events are
# recorded inside __enter__/__exit__; the `with` frame logs call/return only).
def traced_with():
    log = []
    with CM(log, "t") as c:
        x = c.name
    try:
        with CM(log, "u"):
            raise KeyError("k")
    except KeyError:
        pass
    return x, log


def run_trace(fn):
    events = []
    names = {"traced_with", "__enter__", "__exit__"}
    base = fn.__code__.co_firstlineno

    def tracer(frame, event, arg):
        code = frame.f_code
        name = code.co_name
        if name in names:
            if name != "traced_with":
                events.append((event, name, frame.f_lineno - code.co_firstlineno))
            elif event in ("call", "return"):
                events.append((event, name, frame.f_lineno - base))
            return tracer
        return None

    sys.settrace(tracer)
    try:
        res = fn()
    finally:
        sys.settrace(None)
    return res, events


for _ in range(3):
    traced_with()
res, events = run_trace(traced_with)
print("settrace", res)
for row in events:
    print("  ", row)
print("after trace", traced_with())


# Tracing switched on and off while a warm `with` site keeps running.
def toggle_trace():
    seen = []

    def tracer(frame, event, arg):
        if frame.f_code.co_name in ("__enter__", "__exit__"):
            seen.append((event, frame.f_code.co_name))
        return None

    log = []
    for i in range(6):
        if i == 2:
            sys.settrace(tracer)
        if i == 4:
            sys.settrace(None)
        with CM(log, f"t{i}"):
            pass
    sys.settrace(None)
    return seen, len(log)


print("toggle trace", toggle_trace())


# sys.setprofile call/return events for the Python-level special methods.
def run_profile(fn):
    events = []
    names = {"traced_with", "__enter__", "__exit__"}

    def profiler(frame, event, arg):
        if event in ("call", "return") and frame.f_code.co_name in names:
            events.append((event, frame.f_code.co_name))

    sys.setprofile(profiler)
    try:
        res = fn()
    finally:
        sys.setprofile(None)
    return res, events


res, events = run_profile(traced_with)
print("setprofile", res)
print("  ", events)


# 12. sys.monitoring PY_START/PY_RETURN/LINE (+ the normal-exit CALL).
M = sys.monitoring
E = M.events
TOOL = 4


def monitored():
    log = []
    with CM(log, "m") as c:
        y = c.name
    try:
        with CM(log, "e"):
            raise KeyError("k")
    except KeyError:
        pass
    return y, len(log)


def mon_run(fn):
    code = fn.__code__
    special = (CM.__enter__.__code__, CM.__exit__.__code__)
    events = []

    def on_start(c, off):
        if c.co_name in ("__enter__", "__exit__") or c is code:
            events.append(("PY_START", c.co_name))

    def on_return(c, off, val):
        if c.co_name in ("__enter__", "__exit__") or c is code:
            events.append(("PY_RETURN", c.co_name, type(val).__name__))

    def on_line(c, line):
        if c in special:
            events.append(("LINE", c.co_name, line - c.co_firstlineno))

    def on_call(c, off, callee, arg0):
        # Only the normal-exit __exit__ call is a CALL instruction in CPython;
        # filter to it (arg0 is the first None argument).
        name = getattr(callee, "__name__", "")
        if c is code and name == "__exit__" and arg0 is None:
            events.append(("CALL", name))

    M.use_tool_id(TOOL, "t4033")
    M.register_callback(TOOL, E.PY_START, on_start)
    M.register_callback(TOOL, E.PY_RETURN, on_return)
    M.register_callback(TOOL, E.LINE, on_line)
    M.register_callback(TOOL, E.CALL, on_call)
    M.set_events(TOOL, E.PY_START | E.PY_RETURN | E.CALL)
    for c in special:
        M.set_local_events(TOOL, c, E.LINE)
    try:
        res = fn()
    finally:
        for c in special:
            M.set_local_events(TOOL, c, 0)
        M.set_events(TOOL, 0)
        for ev in (E.PY_START, E.PY_RETURN, E.LINE, E.CALL):
            M.register_callback(TOOL, ev, None)
        M.free_tool_id(TOOL)
    return res, events


for _ in range(3):
    monitored()
res, events = mon_run(monitored)
print("monitoring", res)
for row in events:
    print("  ", row)
print("after monitoring", monitored())
