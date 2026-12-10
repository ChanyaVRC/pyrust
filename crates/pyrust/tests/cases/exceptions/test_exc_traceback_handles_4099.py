# Issue #4099 (X14): a catch that reuses its activation's parked traceback
# placeholder reaches the placeholder's state through a typed handle kept
# next to it, instead of decoding the value and downcasting its state.  The
# handle must never let a reused placeholder overwrite a traceback that user
# code kept (via the exception, `e.__traceback__` or `sys.exc_info()`), and
# nothing here may change what any traceback shows.
#
# Left out (pre-existing gaps, also on master): a traceback frame's live
# `f_lineno`, `f_back`, `tb_lasti` and `co_firstlineno` of unwound frames, and
# a generator that leaves its `except` after its caller's handled exception
# changed since the generator caught.
import os
import sys
import traceback

HERE = os.path.basename(__file__)


def norm(text):
    return text.replace(__file__, HERE)


def chain(tb):
    """(function name, line) of every traceback node, outermost first."""
    out = []
    while tb is not None:
        out.append((tb.tb_frame.f_code.co_name, tb.tb_lineno))
        tb = tb.tb_next
    return out


def fmt(tb):
    return norm("".join(traceback.format_tb(tb))).rstrip("\n")


def show(label, tb):
    print(label, chain(tb))
    print(fmt(tb))


def bare():
    raise ValueError("bare")


def with_args(a, b):
    total = a + b
    raise KeyError(total)


def middle(n):
    with_args(n, 1)


# --- 1. same-frame loop: kept tracebacks vs reused placeholders --------------
print("== 1. same-frame loop ==")


def keep_some_tracebacks(rounds):
    kept = []
    for i in range(rounds):
        try:
            if i % 3 == 0:
                raise ValueError(i)
            elif i % 3 == 1:
                raise KeyError(i)
            else:
                {}[i]
        except (ValueError, KeyError) as e:
            if i % 2 == 0:
                kept.append((i, e.__traceback__))
    return kept


for i, tb in keep_some_tracebacks(9):
    print(i, chain(tb), tb.tb_next is None)
    print(fmt(tb))


def keep_some_exceptions(rounds):
    kept = []
    for i in range(rounds):
        try:
            raise ValueError(i)
        except ValueError as e:
            if i % 3 != 1:
                kept.append(e)
    return kept


# The tracebacks are read only after the catching frame returned.
for exc in keep_some_exceptions(7):
    print(exc.args, chain(exc.__traceback__))


def keep_via_exc_info(rounds):
    kept = []
    for i in range(rounds):
        try:
            if i % 2:
                raise TypeError(i)
            raise IndexError(i)
        except (TypeError, IndexError):
            if i != 2:
                kept.append(sys.exc_info())
    return kept


for typ, val, tb in keep_via_exc_info(5):
    print(typ.__name__, val.args, chain(tb), val.__traceback__ is tb)


# --- 2. tb_frame identity and tb_next across loop iterations -----------------
print("== 2. tb_frame / tb_next ==")


def frame_identity(rounds):
    me = sys._getframe()
    tbs = []
    for i in range(rounds):
        try:
            if i % 2:
                middle(i)
            else:
                bare()
        except (ValueError, KeyError) as e:
            tb = e.__traceback__
            print(i, tb.tb_frame is me, tb.tb_frame is sys._getframe(), tb.tb_lineno)
            nxt = tb.tb_next
            print("  next", nxt.tb_frame.f_code.co_name, nxt.tb_lineno, nxt.tb_frame is me)
            tbs.append(tb)
    print("same frame", all(tb.tb_frame is me for tb in tbs))
    print("distinct nodes", len({id(tb) for tb in tbs}) == len(tbs))
    print("distinct next frames", len({id(tb.tb_next.tb_frame) for tb in tbs}) == len(tbs))
    return tbs


for tb in frame_identity(4):
    show("kept", tb)


def callee_locals(rounds):
    kept = []
    for i in range(rounds):
        try:
            with_args(i, 100)
        except KeyError as e:
            if i % 2 == 0:
                kept.append(e)
    return kept


for exc in callee_locals(5):
    tb = exc.__traceback__
    print(exc.args, chain(tb), sorted(tb.tb_next.tb_frame.f_locals.items()))


# --- 3. the catching frame's f_locals, read after the frame returned ---------
print("== 3. catching-frame locals ==")


def locals_after_exit(rounds):
    kept = []
    marker = "start"
    for i in range(rounds):
        try:
            raise ValueError(i)
        except ValueError as e:
            if i in (1, 3):
                kept.append(e)
        marker = f"after {i}"
    marker = "done"
    return kept


for exc in locals_after_exit(5):
    f_locals = exc.__traceback__.tb_frame.f_locals
    print(exc.args, f_locals["marker"], f_locals["i"], len(f_locals["kept"]))


def locals_exposed_mid_loop(rounds):
    kept = []
    for i in range(rounds):
        try:
            raise ValueError(i)
        except ValueError as e:
            kept.append(e)
        if i == 1:
            snapshot = sorted(locals())
    return kept, snapshot


kept, snapshot = locals_exposed_mid_loop(4)
print(snapshot)
for exc in kept:
    print(exc.args, exc.__traceback__.tb_frame.f_locals["i"], chain(exc.__traceback__))


# --- 4. exceptions escaping comprehensions -----------------------------------
print("== 4. comprehensions ==")


def boom(x):
    if x == 2:
        raise ValueError(x)
    return x


def escape(kind, rounds):
    kept = []
    for i in range(rounds):
        try:
            if kind == "list":
                [boom(x) for x in range(3)]
            elif kind == "set":
                {boom(x) for x in range(3)}
            elif kind == "dict":
                {x: boom(x) for x in range(3)}
            elif kind == "nested":
                [[boom(x + y) for x in range(2)] for y in range(2)]
            elif kind == "inline":
                [1 // (x - 1) for x in range(3)]
            else:
                list(boom(x) for x in range(3))
        except (ValueError, ZeroDivisionError) as e:
            kept.append(e)
    return kept


for kind in ("list", "set", "dict", "nested", "inline", "genexpr"):
    excs = escape(kind, 3)
    for exc in excs:
        print(kind, type(exc).__name__, chain(exc.__traceback__))
    print(fmt(excs[-1].__traceback__))


def frame_seen_from_comprehension():
    return [sys._getframe().f_code.co_name for _ in range(1)], [
        sys._getframe(1).f_code.co_name for _ in range(1)
    ]


print(frame_seen_from_comprehension())

module_kept = []
for i in range(3):
    try:
        {k: boom(k) for k in range(i + 1)}
    except ValueError as e:
        module_kept.append(e)
for exc in module_kept:
    show("module comp", exc.__traceback__)


# --- 5. re-raise and with_traceback ------------------------------------------
print("== 5. re-raise / with_traceback ==")


def reraise_bare(rounds):
    out = []
    for i in range(rounds):
        try:
            try:
                raise ValueError(i)
            except ValueError:
                raise
        except ValueError as e:
            out.append(e)
    return out


for exc in reraise_bare(3):
    show(f"bare {exc.args}", exc.__traceback__)


def reraise_explicit(rounds):
    out = []
    for i in range(rounds):
        try:
            try:
                bare()
            except ValueError as e:
                raise e
        except ValueError as e:
            out.append(e)
    return out


for exc in reraise_explicit(2):
    show("explicit", exc.__traceback__)


def other_traceback():
    try:
        middle(7)
    except KeyError as e:
        return e.__traceback__


def with_tb(rounds):
    other = other_traceback()
    out = []
    for i in range(rounds):
        try:
            try:
                raise ValueError(i)
            except ValueError as e:
                if i % 2:
                    raise e.with_traceback(None)
                raise e.with_traceback(other)
        except ValueError as e:
            out.append(e)
    return out, other


excs, other = with_tb(4)
show("other", other)
for exc in excs:
    show(f"with_traceback {exc.args}", exc.__traceback__)


def reraise_saved(rounds):
    saved = None
    out = []
    for i in range(rounds):
        try:
            if saved is None:
                raise KeyError(i)
            raise saved
        except KeyError as e:
            saved = e
            out.append(chain(e.__traceback__))
    return out


for item in reraise_saved(3):
    print("reraise saved", item)

try:
    try:
        bare()
    except ValueError as e:
        e.__traceback__ = None
        raise
except ValueError as e:
    show("cleared then bare raise", e.__traceback__)

for i in range(3):
    try:
        raise OSError(i)
    except OSError as e:
        e.__traceback__ = None
        print("cleared", i, e.__traceback__)


# --- 6. __traceback__ next to a replaced __dict__ -----------------------------
print("== 6. slot vs __dict__ ==")


class Err(Exception):
    pass


def dict_cases():
    for i in range(3):
        e = Err(i)
        e.__dict__ = {"__traceback__": "from dict", "n": i}
        try:
            raise e
        except Err as caught:
            tb = caught.__traceback__
            print(i, type(tb).__name__, caught.__dict__["__traceback__"], chain(tb))
        try:
            raise e
        except Err as caught:
            print("  again", chain(caught.__traceback__))
        e.__traceback__ = None
        print("  cleared", e.__traceback__, e.__dict__)


dict_cases()

e = Err("tb in dict only")
e.__dict__ = {"__traceback__": other}
try:
    raise e
except Err as caught:
    print("dict-only tb", chain(caught.__traceback__), caught.__dict__["__traceback__"] is other)

e = Err("swap dict after catch")
try:
    raise e
except Err as caught:
    first = caught.__traceback__
caught = None
e.__dict__ = {"__traceback__": None}
try:
    raise e
except Err as caught:
    print("swapped", chain(caught.__traceback__), caught.__traceback__.tb_next is first)


# --- 7. generators -------------------------------------------------------------
print("== 7. generators ==")


def catching_gen(rounds):
    for i in range(rounds):
        try:
            if i % 2:
                bare()
            raise KeyError(i)
        except (KeyError, ValueError) as e:
            yield type(e).__name__, chain(e.__traceback__)
    try:
        raise IndexError("gen")
    except IndexError:
        yield "inside except"
        raise


g = catching_gen(4)
for item in g:
    print(item)
    if item == "inside except":
        break
try:
    next(g)
except IndexError as e:
    show("gen reraise", e.__traceback__)


def keeping_gen(rounds):
    for i in range(rounds):
        try:
            raise ValueError(i)
        except ValueError as e:
            yield e


kept = list(keeping_gen(3))
for exc in kept:
    print("gen kept", exc.args, chain(exc.__traceback__))


def thrown_into():
    seen = []
    while True:
        try:
            yield seen
        except ValueError as e:
            seen.append(chain(e.__traceback__))


g = thrown_into()
next(g)
for i in range(3):
    seen = g.throw(ValueError(i))
print("thrown", seen)
g.close()


# --- 8. other frame kinds ------------------------------------------------------
print("== 8. module, class body, recursion ==")

module_tbs = []
for i in range(4):
    try:
        raise ValueError(i)
    except ValueError as e:
        if i % 2:
            module_tbs.append(e.__traceback__)
for tb in module_tbs:
    show("module", tb)


class Body:
    caught = []
    for i in range(3):
        try:
            raise ValueError(i)
        except ValueError as e:
            caught.append(chain(e.__traceback__))
    del i


print("class body", Body.caught)


def recurse(depth, out):
    for i in range(2):
        try:
            if depth:
                recurse(depth - 1, out)
            raise ValueError((depth, i))
        except ValueError as e:
            if i:
                out.append(e)
    return out


for exc in recurse(2, []):
    print("recurse", exc.args, chain(exc.__traceback__))


def sequential_calls():
    try:
        raise ValueError("once")
    except ValueError as e:
        return e


first = sequential_calls()
second = sequential_calls()
print("sequential", chain(first.__traceback__), chain(second.__traceback__))
print("distinct", first.__traceback__ is not second.__traceback__)


# --- 9. a long reuse loop keeps every kept traceback intact --------------------
print("== 9. long loop ==")


def long_loop(rounds):
    kept = {}
    for i in range(rounds):
        try:
            if i % 5 == 0:
                middle(i)
            elif i % 5 == 1:
                raise ValueError(i)
            else:
                [boom(2) for _ in range(1)]
        except (KeyError, ValueError) as e:
            if i % 7 == 0:
                kept[i] = e
            if i % 11 == 0:
                kept[-i - 1] = e.__traceback__
    return kept


summary = []
for key, value in sorted(long_loop(400).items()):
    tb = value if key < 0 else value.__traceback__
    summary.append((key, tuple(chain(tb))))
print(len(summary))
for key, nodes in summary[:6] + summary[-6:]:
    print(key, nodes)
print(sorted({nodes for _, nodes in summary}))
