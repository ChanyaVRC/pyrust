# Pins the same-frame raise -> catch semantics that the #3827 fast paths
# (bare-class construction, single implicit-context attach, traceback slot
# access, one captured-frame reset per catch) must preserve: `raise Cls`
# still runs `Cls()` with every construction hook, `__context__` is set
# exactly once and never to the exception itself, `__traceback__` is fresh
# per catch and reuses a carried chain, and `sys.exception()` is restored.
import abc
import sys


def tb_lines(tb):
    out = []
    while tb is not None:
        out.append(tb.tb_lineno - FIRST)
        tb = tb.tb_next
    return out


FIRST = sys._getframe().f_lineno

print("== raise bare built-in class ==")
for cls in (ValueError, KeyError, TypeError, StopIteration, OSError, SystemExit):
    try:
        raise cls
    except BaseException as e:
        print(cls.__name__, type(e).__name__, e.args, e.__context__, e.__cause__)
        print("  tb", tb_lines(e.__traceback__), e.__suppress_context__)
print("StopIteration value:", end=" ")
try:
    raise StopIteration
except StopIteration as e:
    print(e.value)


print("== raise bare user classes (every construction hook runs) ==")


class Plain(Exception):
    pass


class WithInit(ValueError):
    def __init__(self, msg="default"):
        super().__init__(msg)
        self.msg = msg


class WithNew(Exception):
    def __new__(cls, *args):
        print("  WithNew.__new__", args)
        return super().__new__(cls, "from-new")


class Meta(type):
    def __call__(cls, *args):
        print("  Meta.__call__", cls.__name__, args)
        return super().__call__("from-meta")


class WithMeta(Exception, metaclass=Meta):
    pass


class WithDel(Exception):
    def __del__(self):
        print("  WithDel.__del__")


for cls in (Plain, WithInit, WithNew, WithMeta):
    try:
        raise cls
    except Exception as e:
        print(cls.__name__, type(e).__name__, e.args, getattr(e, "msg", None))

def raise_with_del():
    try:
        raise WithDel
    except WithDel as e:
        print("WithDel caught", e.args)


raise_with_del()
print("after WithDel")


class AbcErr(Exception, metaclass=abc.ABCMeta):
    pass


try:
    raise AbcErr
except AbcErr as e:
    print("abc metaclass:", type(e).__name__, e.args)


class InitRaises(Exception):
    def __init__(self):
        raise KeyError("from-init")


try:
    raise InitRaises
except KeyError as e:
    print("init raised:", repr(e), e.__context__)

print("== construction facts change between raises ==")


class Patched(Exception):
    pass


for step in range(3):
    if step == 1:
        def init(self, *args):
            Exception.__init__(self, "patched-init")

        Patched.__init__ = init
    if step == 2:
        del Patched.__init__
    try:
        raise Patched
    except Patched as e:
        print(step, e.args)


class Base(Exception):
    pass


class Child(Base):
    pass


for step in range(2):
    if step == 1:
        def base_init(self, *args):
            Exception.__init__(self, "base-init")

        Base.__init__ = base_init
    try:
        raise Child
    except Child as e:
        print("child", step, e.args)

print("== non-exceptions are rejected ==")
for bad in (int, object, 3, "s", None):
    try:
        raise bad
    except TypeError as e:
        print(repr(bad), "->", e, e.__context__)

print("== except clause matching ==")


class Mixin:
    pass


class Multi(Mixin, KeyError):
    pass


class Deep(Child):
    pass


def match(raised, clause):
    try:
        try:
            raise raised
        except clause:
            return "matched"
    except TypeError as e:
        return "TypeError: " + str(e)
    except BaseException as e:
        return "missed " + type(e).__name__


for raised, clause in (
    (ValueError, ValueError),
    (ValueError, Exception),
    (ValueError, BaseException),
    (ValueError, KeyError),
    (KeyError, LookupError),
    (Deep, Base),
    (Deep, Child),
    (Base, Deep),
    (Multi, KeyError),
    (Multi, LookupError),
    (Multi, Multi),
    (Multi, Mixin),
    (ValueError, object),
    (ValueError, int),
    (ValueError, (KeyError, ValueError)),
    (ValueError, (KeyError, int)),
    (SystemExit, Exception),
    (KeyboardInterrupt, BaseException),
):
    name = clause.__name__ if isinstance(clause, type) else tuple(c.__name__ for c in clause)
    print(raised.__name__, name, match(raised, clause))

print("== implicit __context__ is attached exactly once ==")
try:
    raise ValueError("outer")
except ValueError as outer:
    try:
        raise KeyError("inner")
    except KeyError as inner:
        print(repr(inner.__context__), inner.__context__ is outer)
    try:
        {}["native"]
    except KeyError as native:
        print("native", repr(native.__context__), native.__context__ is outer)
    try:
        raise outer
    except ValueError as same:
        print("reraise self", same is outer, same.__context__)
    try:
        raise RuntimeError("twice")
    except RuntimeError as e:
        ctx = e.__context__
        try:
            raise e
        except RuntimeError as again:
            print("raised twice", again.__context__ is ctx is outer)


def raiser():
    raise IndexError("callee")


try:
    raise ValueError("handled")
except ValueError as handled:
    try:
        raiser()
    except IndexError as e:
        print("callee context", repr(e.__context__), e.__context__ is handled)
    try:
        try:
            raise LookupError("a")
        except LookupError:
            raise ArithmeticError("b")
    except ArithmeticError as e:
        print("chain", repr(e.__context__), repr(e.__context__.__context__))

try:
    try:
        raise ValueError("first")
    finally:
        print("finally sees", repr(sys.exception()))
except ValueError as e:
    print("after finally", repr(e), e.__context__)

try:
    raise ValueError("cause-holder") from KeyError("cause")
except ValueError as e:
    print("from:", repr(e.__cause__), e.__suppress_context__, e.__context__)

print("== __traceback__ per catch ==")
e = ValueError("reused")
for i in range(3):
    e.__traceback__ = None
    try:
        raise e
    except ValueError as caught:
        print(i, caught is e, tb_lines(caught.__traceback__))

first_tb = None
for i in range(3):
    try:
        raise e
    except ValueError as caught:
        tb = caught.__traceback__
        print(i, tb_lines(tb), tb.tb_next is first_tb if i else None)
        first_tb = tb

try:
    raise ValueError("bare reraise")
except ValueError:
    try:
        raise
    except ValueError as e2:
        print("bare", tb_lines(e2.__traceback__))

tb_holder = None
try:
    raise KeyError("wt")
except KeyError as e3:
    tb_holder = e3.__traceback__
try:
    raise ValueError("with_traceback").with_traceback(tb_holder)
except ValueError as e4:
    print("with_traceback", tb_lines(e4.__traceback__), e4.__traceback__.tb_next is tb_holder)

print("== reused per-frame traceback placeholder ==")


def alternating(n):
    out = []
    for i in range(n):
        try:
            if i % 2:
                raise ValueError(i)
            else:
                raise KeyError(i)
        except (ValueError, KeyError) as e:
            if i >= n - 3:
                out.append((type(e).__name__, tb_lines(e.__traceback__)))
    return out


print(alternating(7))


def kept_alive():
    kept = []
    for i in range(4):
        try:
            if i % 2:
                raise ValueError(i)
            raise KeyError(i)
        except LookupError as e:
            kept.append(e)
        except ValueError as e:
            kept.append(e)
    return [(repr(e), tb_lines(e.__traceback__)) for e in kept]


for row in kept_alive():
    print(row)


def locals_mid_loop():
    seen = []
    for i in range(4):
        try:
            raise ValueError(i)
        except ValueError as e:
            if i == 1:
                snapshot = locals()
                seen.append(sorted(k for k in snapshot if k != "snapshot"))
            tb = e.__traceback__
            seen.append((i, tb.tb_frame.f_locals["i"], tb_lines(tb)))
    return seen


for row in locals_mid_loop():
    print(row)


def last_error(n):
    err = None
    for i in range(n):
        try:
            if i == n - 1:
                raise KeyError(i)
            raise ValueError(i)
        except Exception as e:
            err = e
    return err


err = last_error(4)
tb = err.__traceback__
print(repr(err), tb_lines(tb), tb.tb_frame.f_locals["i"], tb.tb_frame.f_code.co_name)
del err, tb

module_rows = []
for i in range(5):
    try:
        if i % 2:
            raise ValueError(i)
        raise KeyError(i)
    except LookupError as e:
        if i == 4:
            module_rows.append(tb_lines(e.__traceback__))
    except ValueError as e:
        if i == 3:
            module_rows.append(tb_lines(e.__traceback__))
print(module_rows)

print("== sys.exception() is restored ==")
print(sys.exception())
for handler in ("typed", "base", "bare"):
    try:
        raise ValueError(handler)
    except ValueError if handler == "typed" else BaseException:
        print(handler, repr(sys.exception()))
    print(handler, "after", sys.exception())
try:
    raise ValueError("bare-except")
except:  # noqa: E722
    print("bare except", repr(sys.exception()))
print("after bare except", sys.exception())

try:
    raise ValueError("lvl1")
except ValueError:
    try:
        raise KeyError("lvl2")
    except KeyError:
        try:
            raise IndexError("lvl3")
        except IndexError:
            print(repr(sys.exception()))
        print(repr(sys.exception()))
    print(repr(sys.exception()))
print(sys.exception())


def loop_catch(n):
    seen = []
    for i in range(n):
        try:
            if i % 3 == 0:
                raise ValueError(i)
            elif i % 3 == 1:
                raise KeyError
            else:
                {}[i]
        except (ValueError, KeyError) as e:
            seen.append((type(e).__name__, e.args, e.__context__, sys.exception() is e))
        if sys.exception() is not None:
            seen.append("leak")
    return seen


for row in loop_catch(6):
    print(row)

print("== raise in handler body escapes to outer catch ==")


def escape_from_handler():
    try:
        raise ValueError("v")
    except ValueError:
        raise KeyError("k")


try:
    escape_from_handler()
except KeyError as e:
    print(repr(e), repr(e.__context__), sys.exception() is e)
print(sys.exception())

print("== assert inside a handler gets the context ==")
try:
    raise ValueError("assert-ctx")
except ValueError:
    try:
        assert False, "boom"
    except AssertionError as e:
        print(repr(e), repr(e.__context__))
