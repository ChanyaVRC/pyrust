# Issue #3828: an exception that escapes a function and is caught by the
# caller reuses the catching frame's parked traceback placeholder, even though
# that placeholder now lists the frames the exception unwound through.  The
# handler's END_EXCEPT drops those frames, or stops reusing the placeholder
# while the exception is still alive.  Nothing below may change what a
# traceback shows, nor how long the callees' locals live.
import sys
import weakref


def chain(exc):
    """(function name, line) of every traceback node, outermost first."""
    out = []
    tb = exc.__traceback__
    while tb is not None:
        out.append((tb.tb_frame.f_code.co_name, tb.tb_lineno))
        tb = tb.tb_next
    return out


def innermost_locals(exc):
    tb = exc.__traceback__
    while tb.tb_next is not None:
        tb = tb.tb_next
    return sorted(tb.tb_frame.f_locals.items())


def bare():
    raise ValueError("bare")


def with_args(a, b):
    total = a + b
    raise KeyError(total)


def middle(n):
    with_args(n, 1)


# --- 1. a loop of caught escapes: every kept exception reports its own frames
def collect(rounds):
    kept = []
    for i in range(rounds):
        try:
            if i % 3 == 0:
                bare()
            elif i % 3 == 1:
                with_args(i, 10)
            else:
                middle(i)
        except (ValueError, KeyError) as e:
            kept.append(e)
    return kept


for exc in collect(6):
    print(type(exc).__name__, chain(exc), innermost_locals(exc))


# --- 2. only some exceptions survive their handler ---------------------------
def keep_odd(rounds):
    kept = []
    for i in range(rounds):
        try:
            with_args(i, 100)
        except KeyError as e:
            if i % 2:
                kept.append(e)
    return kept


for exc in keep_odd(5):
    print("kept", exc.args, chain(exc), innermost_locals(exc))


# --- 3. the callee's locals are freed when the exception goes ----------------
# The callee creates the object itself, so only its traceback frame's locals
# can keep it alive.
class Tracked:
    def __init__(self, name):
        self.name = name


REFS = []


def hold_and_raise(name):
    obj = Tracked(name)
    REFS.append(weakref.ref(obj))
    raise ValueError(obj.name)


def drops_locals():
    for i in range(3):
        try:
            hold_and_raise("t%d" % i)
        except ValueError:
            pass
        print("after handler", i, [r() is None for r in REFS])


drops_locals()
REFS.clear()


# Every reference to the stored exception lives in a helper frame, so the
# catching frame's own registers never hold it.
def keep_handled(box):
    box.append(sys.exception())


def show_kept(box):
    print("stored chain:", chain(box[0]), box[0].args)


def drops_after_store():
    box = []
    try:
        hold_and_raise("stored")
    except ValueError:
        keep_handled(box)
    print("stored exception keeps the frame:", REFS[0]() is not None)
    # Another catch in the same activation must not disturb the stored one.
    try:
        bare()
    except ValueError:
        pass
    show_kept(box)
    print("still kept:", REFS[0]() is not None)
    box.clear()
    print("stored dropped:", REFS[0]() is None)


drops_after_store()
REFS.clear()


def drops_after_loop():
    # The last catch of a loop must not keep its frames until the
    # activation returns.
    for i in range(2):
        try:
            hold_and_raise("loop%d" % i)
        except ValueError:
            pass
    print("after loop:", [r() is None for r in REFS])


drops_after_loop()
REFS.clear()


# --- 4. the traceback is read inside the handler ------------------------------
def read_in_handler():
    for i in range(3):
        try:
            middle(i)
        except KeyError as e:
            print("read", i, chain(e), innermost_locals(e))


read_in_handler()


# --- 5. a handler that raises again, caught in the same frame ----------------
def raise_in_handler():
    for i in range(2):
        try:
            try:
                with_args(i, 0)
            except KeyError:
                bare()
        except ValueError as e:
            ctx = e.__context__
            print("outer", chain(e), "context", type(ctx).__name__, chain(ctx))


raise_in_handler()


# --- 6. return / break / continue out of the handler --------------------------
def ret_from_handler(i):
    try:
        with_args(i, 5)
    except KeyError as e:
        return chain(e)


def loop_exits():
    out = []
    for i in range(4):
        try:
            bare()
        except ValueError:
            if i == 1:
                continue
            if i == 3:
                break
            out.append(i)
    return out


print("return", ret_from_handler(1), ret_from_handler(2))
print("loop exits", loop_exits())


# --- 7. a generator and the module frame catch escapes too --------------------
def gen_catcher():
    for i in range(3):
        try:
            middle(i)
        except KeyError as e:
            yield chain(e)


for item in gen_catcher():
    print("gen", item)

module_kept = []
for i in range(3):
    try:
        with_args(i, 7)
    except KeyError as e:
        module_kept.append(e)
for exc in module_kept:
    print("module", chain(exc), innermost_locals(exc))


# --- 8. bare re-raise from a caller's handler ----------------------------------
def reraiser():
    try:
        middle(4)
    except KeyError:
        raise


for i in range(2):
    try:
        reraiser()
    except KeyError as e:
        print("reraised", chain(e))


# --- 9. an escape after many caught ones (formatted + f_globals check) --------
def final():
    for i in range(3):
        try:
            middle(i)
        except KeyError:
            pass
    middle(99)


try:
    final()
except KeyError as e:
    print("final", e.args, chain(e), innermost_locals(e))
    tb = e.__traceback__
    while tb is not None:
        assert tb.tb_frame.f_globals is globals()
        tb = tb.tb_next
    print("final f_globals ok")


# --- 10. nested closure f_globals and locals on unwind ------------------------
def make_closure_raiser(x):
    def inner():
        y = x + 1
        raise ValueError(y)

    return inner


c_raiser = make_closure_raiser(41)
for _ in range(3):
    try:
        c_raiser()
    except ValueError as e:
        tb = e.__traceback__
        while tb.tb_next is not None:
            tb = tb.tb_next
        assert tb.tb_frame.f_globals is globals()
        print("closure", e.args, sorted(tb.tb_frame.f_locals.items()))


# --- 11. StopIteration fast exit in for-loop __next__ (direct, helper, trace) -
def raise_stop():
    raise StopIteration


class ShortIter:
    def __init__(self, n, via_helper=False):
        self.i = 0
        self.n = n
        self.via_helper = via_helper

    def __iter__(self):
        return self

    def __next__(self):
        if self.i >= self.n:
            if self.via_helper:
                raise_stop()
            raise StopIteration
        v = self.i
        self.i += 1
        return v


print("iter direct", list(ShortIter(3)), [x for x in ShortIter(2)])
print("iter helper", list(ShortIter(3, True)), [x for x in ShortIter(2, True)])

# Ensure an unrelated exception raised after ShortIter exhaustion has no stale frames.
for _ in range(2):
    for _x in ShortIter(1, True):
        pass
try:
    bare()
except ValueError as e:
    print("after iter helper", chain(e))

# Ensure sys.settrace still receives the exception event for StopIteration in __next__.
trace_events = []


def tracer(frame, event, arg):
    if event == "exception" and frame.f_code.co_name == "__next__":
        trace_events.append((frame.f_code.co_name, arg[0].__name__))
    return tracer


sys.settrace(tracer)
try:
    total = 0
    for x in ShortIter(2):
        total += x
finally:
    sys.settrace(None)
print("traced iter", total, trace_events)


# --- 12. inner cross-frame handler escapes into outer same-frame handler ------
def inner_handler_escape():
    REFS.clear()
    try:
        try:
            hold_and_raise("inner_esc")
        except ValueError:
            bare()
    except ValueError as e:
        ctx = e.__context__
        print("esc outer", chain(e), "ctx", chain(ctx))
    print("esc inner freed", [r() is None for r in REFS])


inner_handler_escape()
REFS.clear()
