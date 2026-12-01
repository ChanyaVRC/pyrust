# next(g) / next(g, default) / g.send(v) resumed on the generator trampoline
# (#3638): every observable result, error, and frame state must match CPython.
import sys


def counter(n):
    for k in range(n):
        yield k


def returns_value():
    yield 1
    return "done"


# --- next(g): values, then StopIteration carrying the return value ---
g = counter(3)
print(next(g), next(g), next(g))
try:
    next(g)
except StopIteration as e:
    print("stop", e.args, e.value)
try:
    next(g)
except StopIteration as e:
    print("stop again", e.args, e.value)

g = returns_value()
print(next(g))
try:
    next(g)
except StopIteration as e:
    print("stop value", e.args, e.value)


# --- next(g, default) ---
g = counter(2)
print([next(g, "d") for _ in range(4)])
g = returns_value()
print(next(g, None), next(g, "dflt"), next(g, "dflt2"))


def loop_next(n):
    g = counter(n)
    total = 0
    while True:
        x = next(g, None)
        if x is None:
            return total
        total += x


print(loop_next(1000))


# --- errors escaping the body propagate (default does not catch them) ---
def raiser():
    yield 1
    raise ValueError("boom")


g = raiser()
print(next(g, "d"))
try:
    next(g, "d")
except ValueError as e:
    print("ValueError", e)
print(next(g, "after"))


# PEP 479: StopIteration raised inside the body becomes RuntimeError.
def stops():
    yield 1
    raise StopIteration("inner")


g = stops()
next(g)
try:
    next(g, "d")
except RuntimeError as e:
    print("RuntimeError", e, type(e.__cause__).__name__, e.__cause__)


# --- gi_running / re-entrancy / gi_frame / gi_suspended ---
def reentrant():
    yield gen_self.gi_running
    try:
        next(gen_self)
    except ValueError as e:
        yield "ValueError: " + str(e)
    yield sys._getframe(1).f_code.co_name


def caller_of_reentrant():
    return [next(gen_self), next(gen_self), next(gen_self)]


gen_self = reentrant()
print(caller_of_reentrant())
print(gen_self.gi_running, gen_self.gi_suspended, gen_self.gi_frame is not None)
print(next(gen_self, "end"), gen_self.gi_frame, gen_self.gi_suspended)


# --- send() ---
def echo():
    received = []
    v = yield "start"
    while v is not None:
        received.append(v)
        v = yield v * 2
    return received


g = echo()
try:
    g.send(1)
except TypeError as e:
    print("TypeError", e)
print(g.send(None))
print(g.send(3), g.send(5), next(g, "x"))
try:
    g.send(7)
except StopIteration as e:
    print("send stop", e.value)

g = echo()
print(next(g), g.send(10))
try:
    g.send(None)
except StopIteration as e:
    print("send None stop", e.value)


# --- close()/throw() after next-driven resumes ---
def closable():
    try:
        yield 1
        yield 2
    finally:
        print("finally ran")


g = closable()
print(next(g))
g.close()
print(next(g, "closed"))


def plain():
    x = yield 1
    yield x


g = plain()
print(next(g))
try:
    g.throw(KeyError("k"))
except KeyError as e:
    print("thrown", e)
print(next(g, "dead"))


# --- yield from under next() ---
def inner():
    a = yield "i1"
    yield ("i2", a)
    return "inner-ret"


def outer():
    r = yield from inner()
    yield ("outer", r)


g = outer()
print(next(g), g.send("sent"), next(g), next(g, "fin"))


# --- nested drives: a generator advancing another one ---
def pairs(src):
    while True:
        a = next(src, None)
        b = next(src, None)
        if a is None:
            return
        yield (a, b)


print(list(pairs(counter(5))))


# --- traceback through a next()-driven generator ---
def deep_fail():
    yield 1
    1 / 0


def consume_fail():
    g = deep_fail()
    next(g)
    next(g)


try:
    consume_fail()
except ZeroDivisionError as e:
    tb = e.__traceback__
    names = []
    while tb is not None:
        names.append((tb.tb_frame.f_code.co_name, tb.tb_lineno))
        tb = tb.tb_next
    print(names)


# --- exception context inside a handler ---
def raises_in_handler():
    yield 1
    raise KeyError("inner")


g = raises_in_handler()
next(g)
try:
    try:
        raise OSError("outer")
    except OSError:
        next(g)
except KeyError as e:
    print("context", type(e.__context__).__name__, e.__context__)


# --- caller frame line while the generator runs ---
def report_caller_line():
    yield sys._getframe(1).f_lineno


def line_probe():
    g = report_caller_line()
    here = sys._getframe().f_lineno + 1
    got = next(g)
    return got - here


print("caller line offset", line_probe())


# --- shadowed next / other iterators unaffected ---
def shadow():
    def next(it, *rest):
        return ("shadowed", rest)

    return next(counter(1)), next(counter(1), 5)


print(shadow())
it = iter([1, 2])
print(next(it), next(it), next(it, "empty"))
it = iter(range(2))
print(next(it), next(it), next(it, "empty"))
try:
    next(5)
except TypeError as e:
    print("TypeError", e)


async def coro():
    return 1


c = coro()
try:
    next(c)
except TypeError as e:
    print("TypeError", e)
c.close()


# --- generator with a try block takes the native path, same results ---
def guarded():
    try:
        yield 1
        yield 2
    except GeneratorExit:
        raise
    return 3


g = guarded()
print(next(g), next(g), next(g, "g-default"))


# --- deep recursion through next() still raises RecursionError ---
def rec(n):
    yield next(rec(n + 1))


try:
    next(rec(0))
except RecursionError:
    print("RecursionError")
