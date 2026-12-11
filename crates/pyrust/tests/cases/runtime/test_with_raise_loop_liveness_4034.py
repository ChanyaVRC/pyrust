# Issue #4034: MIR liveness / regalloc must keep values live into active
# exception handlers alive across out-of-line cold `raise` blocks (and any
# other protected blocks laid out after their handler by loop-aware layout).
import asyncio


class CM:
    def __init__(self, log, tag, suppress=True):
        self.log = log
        self.tag = tag
        self.suppress = suppress

    def __enter__(self):
        self.log.append(f"enter:{self.tag}")
        return f"val:{self.tag}"

    def __exit__(self, exc_type, exc, tb):
        self.log.append(
            f"exit:{self.tag}:{exc_type.__name__ if exc_type else None}:{exc!r}:{tb is not None}"
        )
        return self.suppress


# 1. Exact #4034 repro: `for` loop with suppressing `__exit__` and unconditional `raise`.
def repro_for_suppress():
    log = []
    for i in range(3):
        with CM(log, f"s{i}", suppress=True):
            raise KeyError(f"k{i}")
    return "ok", log


print("1.repro_for_suppress:", repro_for_suppress())


# 2. Non-suppressing `__exit__` must run on the context manager and propagate KeyError
#    (never a bogus TypeError from a clobbered context register).
def repro_for_propagate():
    log = []
    try:
        for i in range(3):
            with CM(log, f"p{i}", suppress=False):
                raise KeyError(f"k{i}")
        return "unexpected", log
    except KeyError as e:
        return f"caught:{type(e).__name__}:{e}", log


print("2.repro_for_propagate:", repro_for_propagate())


# 3. `while` loop variants: suppressing, propagating, and sibling `break`/`continue`.
def while_suppress():
    log = []
    i = 0
    while i < 3:
        i += 1
        with CM(log, f"ws{i}", suppress=True):
            raise KeyError(i)
    return i, log


def while_propagate():
    log = []
    i = 0
    try:
        while i < 3:
            i += 1
            with CM(log, f"wp{i}", suppress=False):
                raise ValueError(i)
        return "unexpected", log
    except ValueError as e:
        return f"caught:{e}", log


def while_branches():
    log = []
    i = 0
    out = []
    while i < 6:
        i += 1
        with CM(log, f"wb{i}", suppress=True) as v:
            if i == 2:
                out.append(("continue", v))
                continue
            if i == 5:
                out.append(("break", v))
                break
            if i % 2 == 1:
                raise KeyError(f"odd:{i}")
            out.append(("normal", v))
    return out, log


print("3a.while_suppress:", while_suppress())
print("3b.while_propagate:", while_propagate())
print("3c.while_branches:", while_branches())


# 4. `with factory() as v: raise ...` inside `for` and `while` loops.
def make_cm(log, tag, suppress=True):
    return CM(log, tag, suppress)


def factory_for_and_while():
    log = []
    seen = []
    for i in range(2):
        with make_cm(log, f"ff{i}", True) as v:
            seen.append(v)
            raise KeyError(v)
    j = 0
    while j < 2:
        j += 1
        with make_cm(log, f"fw{j}", True) as v:
            seen.append(v)
            raise RuntimeError(v)
    return seen, log


print("4.factory_for_and_while:", factory_for_and_while())


# 5. `with X() as v:` followed by `try: with Y(): raise ...` inside a loop.
def with_then_try_with_loop():
    log = []
    out = []
    for i in range(3):
        with CM(log, f"x{i}", False) as v:
            out.append(v)
        try:
            with CM(log, f"y{i}", suppress=(i % 2 == 0)):
                raise KeyError(f"ty{i}")
            out.append(f"suppressed:{i}")
        except KeyError as e:
            out.append(f"escaped:{e}")
    return out, log


print("5.with_then_try_with_loop:", with_then_try_with_loop())


# 6. Multi-item `with A(), B(): raise ...` and triple `with A(), B(), C(): raise ...`
#    inside a loop (outer AND inner context registers must stay live across the raise block
#    AND outer must stay live across inner's `__exit__` handler!).
def multi_item_suppress_outer():
    log = []
    for i in range(2):
        with CM(log, f"o{i}", suppress=True), CM(log, f"i{i}", suppress=False):
            raise KeyError(f"m{i}")
    return "ok", log


def multi_item_suppress_inner():
    log = []
    for i in range(2):
        with CM(log, f"o{i}", suppress=False), CM(log, f"i{i}", suppress=True):
            raise KeyError(f"mi{i}")
    return "ok", log


def multi_item_triple_propagate():
    log = []
    try:
        for i in range(2):
            with (
                CM(log, f"a{i}", False) as va,
                CM(log, f"b{i}", False) as vb,
                CM(log, f"c{i}", False) as vc,
            ):
                raise ValueError((va, vb, vc))
        return "unexpected", log
    except ValueError as e:
        return f"caught:{e}", log


print("6a.multi_item_suppress_outer:", multi_item_suppress_outer())
print("6b.multi_item_suppress_inner:", multi_item_suppress_inner())
print("6c.multi_item_triple_propagate:", multi_item_triple_propagate())


# 7. Nested `with` + `try`/`except`/`finally` + `raise` inside loops where outer
#    locals and temporaries are read in `except` and `finally`.
def nested_with_try_except_finally():
    log = []
    out = []
    for i in range(3):
        outer_val = f"outer-{i}"
        try:
            with CM(log, f"nt{i}", suppress=(i == 1)) as v:
                try:
                    with CM(log, f"ni{i}", suppress=False):
                        raise KeyError((i, v, outer_val))
                except ValueError:
                    out.append("wrong-except")
                finally:
                    out.append(f"inner-fin:{i}:{v}:{outer_val}")
        except KeyError as e:
            out.append(f"outer-exc:{outer_val}:{e.args[0][0]}")
        finally:
            out.append(f"outer-fin:{i}:{outer_val}")
    return out, log


print("7.nested_with_try_except_finally:", nested_with_try_except_finally())


# 8. `async with` inside `async for` and `while` loops with `raise`.
class AsyncCM:
    def __init__(self, log, tag, suppress=True):
        self.log = log
        self.tag = tag
        self.suppress = suppress

    async def __aenter__(self):
        self.log.append(f"aenter:{self.tag}")
        return f"aval:{self.tag}"

    async def __aexit__(self, exc_type, exc, tb):
        self.log.append(
            f"aexit:{self.tag}:{exc_type.__name__ if exc_type else None}:{exc!r}:{tb is not None}"
        )
        return self.suppress


class AsyncRange:
    def __init__(self, n):
        self.i = 0
        self.n = n

    def __aiter__(self):
        return self

    async def __anext__(self):
        if self.i >= self.n:
            raise StopAsyncIteration
        val = self.i
        self.i += 1
        return val


async def async_with_loops():
    log = []
    seen = []
    async for i in AsyncRange(2):
        async with AsyncCM(log, f"af{i}", True) as v:
            seen.append(v)
            raise KeyError(f"ak{i}")

    j = 0
    while j < 2:
        j += 1
        async with AsyncCM(log, f"ao{j}", True), AsyncCM(log, f"ai{j}", False):
            raise ValueError(f"av{j}")

    try:
        async for i in AsyncRange(2):
            async with AsyncCM(log, f"ap{i}", False):
                raise RuntimeError(f"ar{i}")
    except RuntimeError as e:
        seen.append(f"caught:{e}")

    return seen, log


print("8.async_with_loops:", asyncio.run(async_with_loops()))


# 9. Complex `raise ValueError(expr1, expr2, expr3, ...)` expression creating heavy
#    register pressure inside the out-of-line cold raise block.
def helper(a, b):
    return a * 10 + b


def high_register_pressure_raise():
    log = []
    captured = []

    class CaptureCM(CM):
        def __exit__(self, exc_type, exc, tb):
            captured.append(exc.args if exc else None)
            return super().__exit__(exc_type, exc, tb)

    for i in range(3):
        a = i + 1
        b = i + 2
        c = i + 3
        with CaptureCM(log, f"hp{i}", suppress=True):
            raise ValueError(
                helper(a, b) + c,
                [a, b, c, a + b, b + c],
                {"k": (a * b, b * c, a + b + c)},
                f"{a}:{b}:{c}:{helper(c, a)}",
            )
    return captured, log


print("9.high_register_pressure_raise:", high_register_pressure_raise())


# 10. `match` inside `with` inside a loop with unconditional `raise` in arms.
def match_inside_with_loop():
    log = []
    seen = []
    for item in [0, [1, 2], "other"]:
        with CM(log, f"mt:{item}", suppress=True):
            match item:
                case 0:
                    seen.append("zero")
                    raise KeyError("zero")
                case [x, y]:
                    seen.append(("pair", x, y))
                    raise ValueError(x + y)
                case _:
                    seen.append("default")
                    raise RuntimeError(item)
    return seen, log


print("10.match_inside_with_loop:", match_inside_with_loop())


# 11. `with` + `try`/`except*` inside a loop with `raise`.
def with_and_except_star_loop():
    log = []
    out = []
    for i in range(2):
        try:
            with CM(log, f"es{i}", suppress=False):
                raise ExceptionGroup("eg", [KeyError(i), ValueError(i + 10)])
        except* KeyError as eg:
            out.append(("K", [e.args[0] for e in eg.exceptions]))
        except* ValueError as eg:
            out.append(("V", [e.args[0] for e in eg.exceptions]))
    return out, log


print("11.with_and_except_star_loop:", with_and_except_star_loop())
