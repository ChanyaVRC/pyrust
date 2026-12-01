# Unwound-frame locals captured lazily, and `except E as e:` binding without a
# lingering copy (issue #3590).
import sys
import traceback


def frames_of(tb):
    out = []
    while tb is not None:
        out.append(tb.tb_frame)
        tb = tb.tb_next
    return out


# 1. f_locals of unwound frames hold the values at unwind time, in slot order.
def leaf(a, b=2):
    c = a + b
    items = [a, b, c]
    raise ValueError(c)


def middle(x):
    y = x * 10
    leaf(y)


try:
    middle(1)
except ValueError as e:
    fs = frames_of(e.__traceback__)
    print([f.f_code.co_name for f in fs])
    print(fs[1].f_locals)
    print(fs[2].f_locals)
    print(list(fs[2].f_locals))
    # Same frame object, same mapping object on every read.
    print(fs[2].f_locals is fs[2].f_locals)
    print(e.__traceback__.tb_next.tb_next.tb_frame is fs[2])


# 2. A rebinding after the unwind is not visible; mutating a shared object is.
def mutates(box):
    n = 1
    box.append(n)
    raise KeyError("k")


box = []
try:
    mutates(box)
except KeyError as e:
    box.append(99)
    print(e.__traceback__.tb_next.tb_frame.f_locals)


# 3. Unbound / deleted locals are absent from the mapping.
def partial(flag):
    if flag:
        later = 1
    gone = 5
    del gone
    raise RuntimeError("x")


try:
    partial(False)
except RuntimeError as e:
    print(sorted(e.__traceback__.tb_next.tb_frame.f_locals))


# 4. Closures and cells still go through the full snapshot.
def outer():
    captured = "cell"

    def inner(arg):
        local = arg + captured
        raise TypeError(local)

    inner("v")


try:
    outer()
except TypeError as e:
    for f in frames_of(e.__traceback__)[1:]:
        print(f.f_code.co_name, sorted((k, v) for k, v in f.f_locals.items() if not callable(v)))


# 5. Generators and methods.
def gen(limit):
    total = 0
    for k in range(limit):
        total += k
        yield k
    raise LookupError(total)


class C:
    def method(self, v):
        w = v + 1
        raise IndexError(w)


try:
    list(gen(3))
except LookupError as e:
    print(sorted(frames_of(e.__traceback__)[-1].f_locals.items()))
try:
    C().method(4)
except IndexError as e:
    loc = frames_of(e.__traceback__)[-1].f_locals
    print(sorted(k for k in loc), loc["w"], loc["v"])


# 6. Formatting after the frames are gone.
def deep3():
    z = 3
    raise ZeroDivisionError("deep")


def deep2():
    deep3()


def deep1():
    deep2()


try:
    deep1()
except ZeroDivisionError:
    text = traceback.format_exc()
    print(text.count("File "), "deep3" in text, text.strip().splitlines()[-1])
    print(sys.exc_info()[0].__name__, type(sys.exception()).__name__)


# 7. `except E as e` deletes `e`, and the caught exception is released
#    promptly (no hidden copy survives the handler).
class Tracked(Exception):
    alive = 0

    def __init__(self):
        Tracked.alive += 1

    def __del__(self):
        Tracked.alive -= 1


def catch_and_drop():
    try:
        raise Tracked()
    except Tracked as e:
        pass
    after = Tracked.alive
    try:
        e
    except UnboundLocalError as err:
        print("UnboundLocalError", err)
    return after


print("alive after handler:", catch_and_drop(), Tracked.alive)


def multi_handlers(kind):
    try:
        raise kind()
    except KeyError as k:
        return "key", type(k).__name__
    except (ValueError, TypeError) as v:
        return "val", type(v).__name__
    except Exception:
        return "other", None


print(multi_handlers(KeyError), multi_handlers(TypeError), multi_handlers(OSError))


# 8. Context, cause, finally, and a global / nonlocal `as` target.
g_exc = None


def global_target():
    global g_exc
    try:
        raise ValueError("g")
    except ValueError as g_exc:
        print("in handler", repr(g_exc))
    try:
        g_exc
    except NameError as err:
        print("NameError", err)


global_target()


def nonlocal_target():
    seen = []

    def bind():
        try:
            raise OSError("cell")
        except OSError as caught:
            seen.append(lambda: caught)
            print(repr(seen[0]()))
        try:
            seen[0]()
        except NameError as err:
            print("NameError", err)

    bind()


nonlocal_target()


def chained():
    try:
        try:
            raise KeyError("inner")
        except KeyError as first:
            raise ValueError("outer") from first
    except ValueError as second:
        print(repr(second.__cause__), repr(second.__context__), second.__suppress_context__)
    finally:
        print("finally")


chained()

try:
    raise ExceptionGroup("eg", [ValueError(1), TypeError(2)])
except* ValueError as group:
    print("star", [repr(x) for x in group.exceptions])
except* TypeError as group:
    print("star", [repr(x) for x in group.exceptions])


# 9. Many iterations in one frame: every caught exception stays distinct.
def loop_catch():
    seen = []
    for idx in range(3):
        try:
            raise ValueError(idx)
        except ValueError as e:
            seen.append((e.args[0], e.__traceback__.tb_lineno - loop_catch.__code__.co_firstlineno))
    return seen


print(loop_catch())


def loop_unwind():
    tbs = []
    for idx in range(3):
        try:
            leaf(idx)
        except ValueError as e:
            tbs.append(e.__traceback__)
    return [frames_of(tb)[-1].f_locals for tb in tbs]


print(loop_unwind())
