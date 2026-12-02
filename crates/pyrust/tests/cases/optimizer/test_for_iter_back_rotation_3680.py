# `for` loops close with a bottom `ForIterBack` instead of `Jump` back to the
# header `ForIter` (#3680).  The rotated back-edge must behave exactly like
# the jump + header: for/else, break, continue, nested loops, loops inside
# try/except/finally, unpack fusion, generator- and user-iterator-driven
# loops, `__next__` errors, and `sys.settrace` line events on every iteration.
import sys


def for_else(xs):
    s = 0
    for x in xs:
        if x == 3:
            continue
        if x == 7:
            break
        s += x
    else:
        s = -s
    return s


print("for_else", for_else(range(5)), for_else(range(10)), for_else([]), for_else(iter([1, 2, 3, 4])))


def empty_bodies(n):
    for i in range(n):
        pass
    for x in [1, 2, 3]:
        pass
    for c in "abc":
        pass
    return i, x, c


print("empty_bodies", empty_bodies(4))


def nested(n):
    out = []
    for a in range(n):
        for b in range(a):
            if b == 1:
                continue
            out.append((a, b))
        else:
            out.append(a)
    return out


print("nested", nested(4))


def in_try(xs):
    log = []
    try:
        for x in xs:
            try:
                if x == 2:
                    raise ValueError(x)
                log.append(x)
            except ValueError as e:
                log.append(("caught", e.args))
                continue
            finally:
                log.append("fin")
        else:
            log.append("else")
    finally:
        log.append("outer-fin")
    return log


print("in_try", in_try([1, 2, 3]))


def unpack(d):
    out = []
    for k, v in d.items():
        out.append(k + v)
    for i, x in enumerate("xy"):
        out.append((i, x))
    for a, b in zip([1, 2], [3, 4]):
        out.append(a * b)
    for i, (a, b) in enumerate(zip("pq", "rs")):
        out.append((i, a, b))
    for a, *rest in [(1, 2, 3), (4,)]:
        out.append((a, rest))
    return out


print("unpack", unpack({"a": "b", "c": "d"}))


def gen(n):
    for i in range(n):
        yield i * 10
    return "done"


def consume_gens():
    out = []
    for a in gen(2):
        for b in gen(3):
            out.append(a + b)
    return out


print("gens", consume_gens())


def relay(n):
    for x in gen(n):
        yield x + 1


print("relay", list(relay(3)))


class Countdown:
    def __init__(self, n):
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.n <= 0:
            raise StopIteration
        self.n -= 1
        return self.n


print("user iter", [x for x in Countdown(3)], sum(x for x in Countdown(4)))


def user_loop():
    out = []
    for x in Countdown(3):
        out.append(x)
    return out


print("user loop", user_loop())


class Exploding:
    def __init__(self):
        self.n = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.n += 1
        if self.n == 3:
            raise KeyError("third")
        return self.n


def next_error():
    seen = []
    try:
        for x in Exploding():
            seen.append(x)
    except KeyError as e:
        return seen, repr(e), e.__traceback__.tb_lineno
    return seen


print("next error", next_error())


def gen_error():
    yield 1
    raise ZeroDivisionError("in generator")


def drive_error():
    seen = []
    try:
        for x in gen_error():
            seen.append(x)
    except ZeroDivisionError as e:
        return seen, str(e), e.__traceback__.tb_lineno
    return seen


print("gen error", drive_error())


def mutate_during_loop():
    xs = [1, 2, 3]
    out = []
    for x in xs:
        out.append(x)
        if x == 1:
            xs.append(4)
    return out


print("mutate", mutate_during_loop())


events = []


def tracer(frame, event, arg):
    if frame.f_code.co_name.startswith("traced_"):
        events.append((frame.f_code.co_name, event, frame.f_lineno - frame.f_code.co_firstlineno))
    return tracer


def traced_one_liner():
    for i in range(3): pass
    return i


def traced_body():
    total = 0
    for i in range(2):
        total += i
        total *= 2
    else:
        total += 100
    for j in [5, 6, 7]:
        if j == 6:
            total -= j
    return total, j


def traced_unpack():
    s = 0
    for k, v in {1: 2, 3: 4}.items():
        s += k * v
    for p, q in zip([1], [2]): s += p + q
    return s


sys.settrace(tracer)
results = (traced_one_liner(), traced_body(), traced_unpack())
sys.settrace(None)
print("traced", results)
for ev in events:
    print("  ", ev)
