# Issue #3571: Python-to-Python calls made from inside a `try:` block run on
# the VM call trampoline, and an error escaping the callee is caught by the
# caller's handler during the trampoline unwind. These cases pin the handler
# semantics that path must keep: exception state, `finally` ordering,
# implicit context, `except*`, generators, constructors, recursion limits, and
# traceback shape.
import sys
import traceback


def ok(x):
    return x + 1


def boom(x):
    raise ValueError(x)


def mid(x):
    return boom(x) + 1


def top(x):
    return mid(x) * 2


def reraise_bare():
    raise


def peek():
    return repr(sys.exception()), sys.exc_info()[0]


def call_without_raise():
    try:
        r = ok(1)
    except ValueError:
        r = -1
    return r


def one_frame_raise():
    try:
        boom(2)
    except ValueError as e:
        return repr(e), repr(sys.exception())


def three_frame_traceback():
    try:
        top(3)
    except ValueError as e:
        tb = e.__traceback__
        names = []
        while tb is not None:
            names.append(tb.tb_frame.f_code.co_name)
            tb = tb.tb_next
        return names


def catch_line_numbers():
    try:
        boom(4)
    except ValueError as e:
        tb = e.__traceback__
        first = tb.tb_lineno - catch_line_numbers.__code__.co_firstlineno
        last = tb.tb_next.tb_lineno - boom.__code__.co_firstlineno
        return first, last, tb.tb_next.tb_frame.f_code.co_name


def unmatched_inner_handler():
    try:
        try:
            boom(5)
        except KeyError:
            return "wrong"
    except ValueError as e:
        return "outer", repr(e)


def finally_ordering():
    log = []
    try:
        try:
            boom(6)
        finally:
            log.append(("finally", repr(sys.exception())))
    except ValueError:
        log.append(("except", repr(sys.exception())))
    log.append(("after", repr(sys.exception())))
    return log


def finally_without_raise():
    log = []
    try:
        v = ok(7)
    finally:
        log.append(("finally", repr(sys.exception())))
    return v, log


def implicit_context():
    def inner():
        raise TypeError("t")

    try:
        try:
            boom(8)
        except ValueError:
            inner()
    except TypeError as e:
        return repr(e), repr(e.__context__), e.__suppress_context__


def exception_seen_by_callee():
    out = []
    try:
        boom(9)
    except ValueError:
        out.append(peek())
    out.append(repr(sys.exception()))
    return out


def bare_raise_in_callee():
    out = []
    try:
        boom(10)
    except ValueError:
        out.append(peek())
        try:
            reraise_bare()
        except ValueError as e:
            out.append(("inner", repr(e), repr(sys.exception())))
        out.append(("after-inner", repr(sys.exception())))
    out.append(("after-outer", repr(sys.exception())))
    return out


def bare_raise_without_active_exception():
    try:
        reraise_bare()
    except RuntimeError as e:
        return "runtime", str(e)


def with_statement_suppression():
    class Suppress:
        def __enter__(self):
            return self

        def __exit__(self, t, v, tb):
            return t is ValueError

    with Suppress():
        boom(11)
    return "suppressed", repr(sys.exception())


def except_star():
    def group():
        raise ExceptionGroup("g", [ValueError(1), KeyError(2)])

    res = []
    try:
        group()
    except* ValueError as a:
        res.append(("v", len(a.exceptions)))
    except* KeyError as b:
        res.append(("k", len(b.exceptions)))
    try:
        boom(12)
    except* ValueError as eg:
        res.append(("wrapped", [repr(x) for x in eg.exceptions]))
    return res, repr(sys.exception())


def gen(n):
    for i in range(n):
        yield ok(i)
    boom("gen")


def generator_consumer_in_try():
    out = []
    try:
        for v in gen(3):
            out.append(v)
    except ValueError as e:
        out.append(repr(e))
    return out


def generator_body_with_try():
    def g():
        for i in range(3):
            try:
                yield boom(i)
            except ValueError as e:
                yield "caught-" + str(e)

    return list(g())


class Point:
    def __init__(self, x):
        if x < 0:
            raise ValueError("negative")
        self.x = x

    def add(self, y):
        if y < 0:
            raise ValueError("add-negative")
        return self.x + y


class ReturnsValue:
    def __init__(self):
        return 5


def methods_and_constructors():
    out = []
    try:
        p = Point(1)
        out.append(p.add(2))
        p.add(-1)
    except ValueError as e:
        out.append(repr(e))
    try:
        Point(-1)
    except ValueError as e:
        out.append(repr(e))
    try:
        ReturnsValue()
    except TypeError as e:
        out.append(str(e))
    s = 0
    for v in (1, -1, 2, -2):
        try:
            s += Point(v).add(v)
        except ValueError:
            s += 100
    out.append(s)
    return out


def recursion_limit_in_try():
    def r(n):
        return r(n + 1)

    try:
        r(0)
    except RecursionError as e:
        return type(e).__name__, repr(sys.exception())


def shallow():
    return 1


def recurse_through_try(n):
    # The limit can be hit entering the trampolined `shallow()` call itself,
    # which this frame's own handler must catch.
    try:
        return shallow() + recurse_through_try(n + 1)
    except RecursionError:
        return -1


def recursion_limit_at_trampolined_call():
    return recurse_through_try(0) > 0, repr(sys.exception())


def deep(n):
    if n == 0:
        raise ValueError("deep")
    return deep(n - 1)


def deep_unwind():
    try:
        deep(50)
    except ValueError as e:
        tb = e.__traceback__
        count = 0
        while tb:
            count += 1
            tb = tb.tb_next
        return count


def formatted_traceback():
    try:
        deep(2)
    except ValueError:
        text = traceback.format_exc()
        return text.count("in deep"), text.count("deep(n - 1)")


def many_iterations():
    total = 0
    for i in range(1000):
        try:
            if i % 3 == 0:
                boom(i)
            total += ok(i)
        except ValueError:
            total -= 1
    return total, repr(sys.exception())


def locals_survive_catch():
    a = 1
    try:
        b = mid(5)
    except ValueError:
        b = a + 100
    c = ok(b)
    return a, b, c


def defaults_in_try(a, b=2):
    if a:
        raise ValueError(a + b)
    return b


def omitted_defaults():
    out = []
    try:
        out.append(defaults_in_try(0))
        defaults_in_try(1)
    except ValueError as e:
        out.append(repr(e))
    return out


def else_clause():
    try:
        x = ok(13)
    except ValueError:
        return "wrong"
    else:
        return "else", x


def nested_callee_chain():
    def a():
        return b()

    def b():
        return 1 / 0

    try:
        a()
    except ZeroDivisionError as e:
        r = type(e).__name__
    else:
        r = "else"
    finally:
        r = (r, "finally")
    return r


def make_base():
    raise ValueError("base")


def type_param_scope_in_try():
    try:

        class C[T](make_base()):
            pass

    except ValueError as e:
        here = "visible"
        return repr(e), here, ok(1)


for case in (
    call_without_raise,
    one_frame_raise,
    three_frame_traceback,
    catch_line_numbers,
    unmatched_inner_handler,
    finally_ordering,
    finally_without_raise,
    implicit_context,
    exception_seen_by_callee,
    bare_raise_in_callee,
    bare_raise_without_active_exception,
    with_statement_suppression,
    except_star,
    generator_consumer_in_try,
    generator_body_with_try,
    methods_and_constructors,
    recursion_limit_in_try,
    recursion_limit_at_trampolined_call,
    deep_unwind,
    formatted_traceback,
    many_iterations,
    locals_survive_catch,
    omitted_defaults,
    else_clause,
    nested_callee_chain,
    type_param_scope_in_try,
):
    print(case.__name__, case())
