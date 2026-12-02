# Issue #3682: a `for` loop over a Python-class iterator runs a plain
# `__next__` on the call trampoline. Items, StopIteration (direct, subclass,
# raised by a helper), other exceptions with their full traceback, loops in
# `try:`, nested and recursive iterators, dynamic `__next__` mutation, and
# non-plain `__next__` callables must all behave exactly as in CPython.
import sys
import traceback


class It:
    def __init__(self, n):
        self.i = 0
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.i >= self.n:
            raise StopIteration
        self.i += 1
        return self.i


print("basic", [x for x in It(4)], sum(x for x in It(5)))
s = 0
for x in It(10):
    s += x
print("loop sum", s)


def stop_helper():
    raise StopIteration("from helper")


class HelperStop:
    def __init__(self, n):
        self.i = 0
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.i >= self.n:
            stop_helper()
        self.i += 1
        return self.i


print("helper stop", list(HelperStop(3)))
out = []
for v in HelperStop(3):
    out.append(v)
print("helper stop loop", out)


class MyStop(StopIteration):
    pass


class SubStop:
    def __init__(self):
        self.i = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.i += 1
        if self.i > 2:
            raise MyStop(self.i)
        return self.i


out = []
for v in SubStop():
    out.append(v)
print("subclass stop", out)


class Boom:
    def __init__(self):
        self.i = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.i += 1
        if self.i > 2:
            return 1 / 0
        return self.i


def consume():
    total = 0
    for v in Boom():
        total += v
    return total


try:
    consume()
except ZeroDivisionError:
    tb = traceback.extract_tb(sys.exc_info()[2])
    print("boom tb", [(f.name, f.line) for f in tb])

# the leaked-frame check: an unrelated error after exhausting via helper
for v in HelperStop(2):
    pass
try:
    raise RuntimeError("fresh")
except RuntimeError as e:
    print("fresh tb", [(f.name, f.line) for f in traceback.extract_tb(e.__traceback__)])

# for inside try
try:
    out = []
    for v in It(3):
        out.append(v)
    print("in try", out)
    for v in Boom():
        out.append(v)
except ZeroDivisionError as e:
    print("caught in try", out, type(e).__name__)


# nested custom iterators
pairs = []
for a in It(3):
    for b in It(a):
        pairs.append((a, b))
print("nested", pairs)


# __next__ that itself loops over a custom iterator
class Summing:
    def __init__(self, n):
        self.i = 0
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.i >= self.n:
            raise StopIteration
        self.i += 1
        t = 0
        for x in It(self.i):
            t += x
        return t


print("loop in next", list(Summing(4)), [v for v in Summing(4)])
out = []
for v in Summing(4):
    out.append(v)
print("loop in next 2", out)


# dynamic mutation of __next__ mid-loop
class Mut:
    def __init__(self):
        self.i = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.i += 1
        if self.i > 6:
            raise StopIteration
        return self.i


def other_next(self):
    self.i += 1
    if self.i > 6:
        raise StopIteration
    return -self.i


out = []
for v in Mut():
    out.append(v)
    if v == 2:
        Mut.__next__ = other_next
print("mutation", out)


class NoNext:
    def __iter__(self):
        return self


try:
    for v in NoNext():
        pass
except TypeError as e:
    print("nonext", e)


# staticmethod / classmethod / lambda / builtin __next__
class Static:
    n = 0

    def __iter__(self):
        return self

    @staticmethod
    def __next__():
        Static.n += 1
        if Static.n > 3:
            raise StopIteration
        return Static.n


print("static", [v for v in Static()])
out = []
for v in Static():
    out.append(v)
print("static loop", out)


class Lam:
    def __init__(self):
        self.it = iter([1, 2, 3])

    def __iter__(self):
        return self

    __next__ = lambda self: next(self.it)


out = []
for v in Lam():
    out.append(v)
print("lambda next", out)


class Defaults:
    def __init__(self):
        self.i = 0

    def __iter__(self):
        return self

    def __next__(self, step=2, *, cap=7):
        self.i += step
        if self.i > cap:
            raise StopIteration
        return self.i


out = []
for v in Defaults():
    out.append(v)
print("defaults", out)


# StopIteration value is ignored; break / else / continue
for v in It(3):
    if v == 2:
        continue
    print("cont", v)
else:
    print("else ran")
for v in It(3):
    if v == 2:
        break
else:
    print("else NOT expected")
print("after break", v)


# return inside a for over custom iter in a function
def find(n):
    for v in It(10):
        if v == n:
            return v * 100
    return None


print("find", find(4), find(20))


# generator consuming a custom iterator: StopIteration ends the inner for
def gen():
    for v in It(3):
        yield v * 10
    yield "done"


print("gen", list(gen()))


# Recursion through __next__
class Deep:
    def __init__(self, d):
        self.d = d
        self.done = False

    def __iter__(self):
        return self

    def __next__(self):
        if self.done:
            raise StopIteration
        self.done = True
        t = 0
        for x in Deep(self.d + 1):
            t += x
        return t


try:
    for v in Deep(0):
        pass
except RecursionError as e:
    print("recursion", type(e).__name__)


# frame introspection inside __next__
class Frames:
    def __init__(self):
        self.i = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.i += 1
        if self.i > 1:
            raise StopIteration
        f = sys._getframe(1)
        return (sys._getframe(0).f_code.co_name, f.f_code.co_name)


def frames_caller():
    for v in Frames():
        print("frames", v)


frames_caller()


# exception from __next__ chained context inside an except block
try:
    try:
        raise KeyError("k")
    except KeyError:
        for v in Boom():
            pass
except ZeroDivisionError as e:
    print("context", type(e.__context__).__name__)


# finally while propagating
def fin():
    try:
        raise ValueError("outer")
    finally:
        for v in HelperStop(2):
            pass


try:
    fin()
except ValueError as e:
    print("finally", e, [f.name for f in traceback.extract_tb(e.__traceback__)])


# StopIteration raised in __next__ inside a generator-body for: no PEP 479
def gen2():
    for v in HelperStop(2):
        yield v


print("gen2", list(gen2()))


# a __next__ that returns StopIteration instance (not raise)
class RetStop:
    def __init__(self):
        self.i = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.i += 1
        if self.i > 2:
            raise StopIteration
        return StopIteration(self.i)


print("retstop", [type(v).__name__ for v in RetStop()])


# A trampolined loop inside a callee from a `for` in a generator, driven by
# a for loop: exhaustion must resume each consumer at its own loop exit.
def outer():
    total = []
    for a in It(2):
        total.append(sum(v for v in It(a)))
        for b in HelperStop(a):
            total.append(b)
    return total


print("outer", outer(), list(outer()))


# Many iterations: steady-state cache hits and arena reuse.
s = 0
for v in It(10000):
    s += v
print("big", s)


# __next__ with a loop raises StopIteration after its own inner loop ended.
class InnerThenStop:
    def __init__(self):
        self.done = False

    def __iter__(self):
        return self

    def __next__(self):
        for _ in It(3):
            pass
        if self.done:
            raise StopIteration
        self.done = True
        return "once"


print("inner then stop", [v for v in InnerThenStop()])
out = []
for v in InnerThenStop():
    out.append(v)
print("inner then stop loop", out)


# A non-StopIteration from a helper inside __next__ keeps every frame.
def helper_fail():
    raise ValueError("helper")


class HelperFail:
    def __iter__(self):
        return self

    def __next__(self):
        return helper_fail()


def run_helper_fail():
    for v in HelperFail():
        pass


try:
    run_helper_fail()
except ValueError as e:
    print("helper fail", [(f.name, f.line) for f in traceback.extract_tb(e.__traceback__)])


# The `for` line is the caller frame's current line while `__next__` runs.
class CallerLine:
    def __init__(self):
        self.i = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.i += 1
        if self.i > 1:
            raise StopIteration
        caller = sys._getframe(1)
        return caller.f_lineno - caller.f_code.co_firstlineno


def caller_line():
    x = 0
    for v in CallerLine():
        print("caller line offset", v, x)


caller_line()
