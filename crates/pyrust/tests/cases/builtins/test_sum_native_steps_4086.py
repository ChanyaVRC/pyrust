# Parity fixture for sum() over native lazy iterators (#4086).
#
# sum() steps map / filter / enumerate / zip / provider iterators directly
# instead of through next(). Everything observable must match CPython 3.12's
# lazy PyIter_Next loop: results bit for bit, the interleaving of callable and
# __add__ / __radd__ side effects, StopIteration raised by a wrapped callable
# (terminates sum() but must not latch the iterator, #2983), zip(strict=True)
# mismatches, re-entrant next(it) from user code, errors, and trace / profile
# events.
import itertools
import operator
import sys


def show(label, value):
    if type(value) is float:
        print(label, "float", repr(value), value.hex())
    else:
        print(label, type(value).__name__, repr(value))


def show_raises(label, thunk):
    try:
        value = thunk()
    except BaseException as error:
        print(label, "raised", type(error).__name__, error)
    else:
        show(label, value)


INF = float("inf")
NAN = float("nan")

# --- plain map / filter results --------------------------------------------
show("map abs", sum(map(abs, [-1, 2, -3, 4])))
show("map abs big", sum(map(abs, range(-1000, 1000))))
show("map len", sum(map(len, ["a", "bb", "ccc", ""])))
show("map empty", sum(map(abs, [])))
show("map start", sum(map(abs, [-1, -2]), 100))
show("map float start", sum(map(abs, [-1, -2]), 0.5))
show("map user fn", sum(map(lambda x: x * 2, range(10))))
show("map two iterables", sum(map(operator.mul, [1, 2, 3], [4, 5, 6])))
show("map uneven a", sum(map(operator.add, [1, 2, 3, 4], [10, 20])))
show("map uneven b", sum(map(operator.add, [1, 2], [10, 20, 30, 40])))
show("map three", sum(map(lambda a, b, c: a + b + c, [1, 2], [3, 4], [5, 6])))
show("map str", sum(map(int, "12345")))
show("map float", sum(map(float, [1, 2, 3])))
show("filter none", sum(filter(None, [0, 1, 2, 0, 3, False, True])))
show("filter bool", sum(filter(bool, [0, 5, 0, 7])))
show("filter pred", sum(filter(lambda x: x % 2, range(100))))
show("filter empty", sum(filter(None, [0, 0, 0])))
show("filter start", sum(filter(None, [0, 3]), 10))
show("filter in map", sum(map(abs, filter(None, [-3, 0, 4, 0, -5]))))
show("map in filter", sum(filter(lambda x: x > 2, map(abs, [-1, -3, 2, -4]))))
show("enumerate pairs", sum(enumerate([10, 20, 30]), ()))
show("enumerate start", sum(enumerate("ab", 5), ()))
show("enumerate empty", sum(enumerate([]), ()))
show("zip pairs", sum(zip([1, 2, 3], "abc"), ()))
show("zip uneven", sum(zip([1, 2, 3], "ab"), ()))
show("zip uneven 2", sum(zip([1, 2], "abcd"), ()))
show("zip triple", sum(zip([1, 2], [3, 4], [5, 6]), ()))
show("zip empty", sum(zip(), ()))
show("list start", sum(map(lambda x: [x], range(3)), []))
show("zip strict ok", sum(zip([1, 2], [3, 4], strict=True), ()))
show("itertools accumulate", sum(itertools.accumulate([1, 2, 3, 4])))
show("itertools chain", sum(itertools.chain([1, 2], (3, 4), range(5))))
show("itertools islice", sum(itertools.islice(range(100), 10, 20)))
show("itertools repeat", sum(itertools.repeat(3, 5)))
show("itertools count", sum(itertools.islice(itertools.count(10, 5), 4)))
show("itertools starmap", sum(itertools.starmap(operator.mul, [(1, 2), (3, 4)])))
show("itertools product", sum(itertools.product([1], [2]), ()))
show("itertools zip_longest", sum(itertools.zip_longest([1, 2], [3], fillvalue=0), ()))
show("reversed", sum(reversed([1, 2, 3, 4])))
show("dict values map", sum(map(abs, {"a": -1, "b": -2}.values())))
show("dict items", sum(dict(a=1, b=2).items(), ()))
show("set map", sum(map(abs, {-1, -2, -3})))
show("bytes map", sum(map(int, b"\x01\x02\x03")))

# --- numeric transitions ----------------------------------------------------
show("int to float", sum(map(float, [1, 2]), 1))
show("int then float", sum(map(lambda x: x, [1, 2, 0.5, 3])))
show("float then int", sum(map(lambda x: x, [0.5, 1, 2])))
show("overflow to big", sum(map(lambda x: x, [2**62, 2**62, 2**62])))
show("big item", sum(map(lambda x: x, [1, 2**100, 3])))
show("big then float", sum(map(lambda x: x, [2**100, 0.5, 1])))
show("float then big", sum(map(lambda x: x, [0.5, 2**100])))
show("bool items", sum(map(bool, [1, 0, 2, ""])))
show("bool start", sum(map(bool, [1, 1]), True))
show("complex", sum(map(complex, [1, 2], [3, 4])))
show("start list", sum(map(lambda x: [x], [1, 2, 3]), []))
show("start tuple", sum(map(lambda x: (x,), [1, 2, 3]), ()))
show("start float inf", sum(map(abs, [1, 2]), INF))
show("start float", sum(map(abs, [-1, -2]), 1.5))
show("neumaier 1", sum(map(abs, [1.0, 1e100, 1.0, -1e100])))
show("neumaier 1 id", sum(map(lambda x: x, [1.0, 1e100, 1.0, -1e100])))
show("neumaier 2", sum(map(lambda x: x, [1e16, 1.0, 1.0, -1e16])))
show("neumaier 3", sum(map(lambda x: x, [0.1] * 10)))
show("neumaier 4", sum(map(lambda x: x, [0.1] * 1000)))
show("neumaier 5", sum(map(lambda x: x, [1, 1e16, 1.0, -1e16])))
show("neumaier 6", sum(map(lambda x: x, [1, 0.1] * 5)))
show("neumaier filter", sum(filter(None, [1.0, 1e100, 1.0, -1e100])))
show("neg zero", sum(map(lambda x: x, [-0.0])))
show("neg zero start", sum(map(lambda x: x, [-0.0]), -0.0))
show("neg zeros", sum(map(lambda x: x, [-0.0, -0.0]), -0.0))
show("empty neg zero start", sum(map(lambda x: x, []), -0.0))
show("inf", sum(map(lambda x: x, [1.0, INF, 2.0])))
show("inf neg", sum(map(lambda x: x, [INF, -INF])))
show("nan", sum(map(lambda x: x, [1.0, NAN, 2.0])))
show("nan then inf", sum(map(lambda x: x, [NAN, INF])))
show("float abs", sum(map(abs, [-0.5, -0.25, 0.125])))

# --- start / element type errors -------------------------------------------
show_raises("start str", lambda: sum(map(abs, [1]), ""))
show_raises("start bytes", lambda: sum(map(abs, [1]), b""))
show_raises("start bytearray", lambda: sum(map(abs, [1]), bytearray()))
show_raises("elements str", lambda: sum(map(str, [1, 2])))
show_raises("elements str start", lambda: sum(map(str, [1, 2]), ""))
show_raises("elements none", lambda: sum(map(lambda x: None, [1])))
show_raises("elements list", lambda: sum(map(lambda x: [x], [1, 2])))
show_raises("zip default start", lambda: sum(zip([1], [2])))
show_raises("enumerate default start", lambda: sum(enumerate([1])))
show_raises("map keyword start", lambda: sum(map(abs, [-1]), start=5))


# --- StopIteration from the callable: terminates sum, no latch (#2983) ------
class Counter:
    def __init__(self):
        self.calls = []

    def __call__(self, x):
        self.calls.append(x)
        if x == 3:
            raise StopIteration("stop at 3")
        return x * 10


counter = Counter()
m = map(counter, [1, 2, 3, 4, 5])
show("map stop sum", sum(m))
print("calls after sum", counter.calls)
show_raises("map stop next 1", lambda: next(m))
print("calls after next", counter.calls)
show_raises("map stop next 2", lambda: next(m))
print("calls after next 2", counter.calls)
show("map stop rest", list(m))
show_raises("map stop next 3", lambda: next(m))


def stop_pred(x):
    print("  pred", x)
    if x == 4:
        raise StopIteration
    return x % 2


f = filter(stop_pred, [1, 2, 3, 4, 5, 6, 7])
show("filter stop sum", sum(f))
show_raises("filter stop next", lambda: next(f))
show("filter stop rest", list(f))


def stop_map_two(a, b):
    if a == 2:
        raise StopIteration("two")
    return a + b


m2 = map(stop_map_two, [1, 2, 3], [10, 20, 30])
show("map2 stop sum", sum(m2))
show_raises("map2 stop next", lambda: next(m2))
show("map2 stop rest", list(m2))


def stop_class(x):
    class MyStop(StopIteration):
        pass

    if x == 2:
        raise MyStop()
    return x


ms = map(stop_class, [1, 2, 3])
show("stop subclass sum", sum(ms))
show_raises("stop subclass next", lambda: next(ms))


# --- other exceptions from the callable / predicate -------------------------
log = []


def boom(x):
    log.append(("boom", x))
    if x == 3:
        raise ValueError("boom 3")
    return x


m = map(boom, [1, 2, 3, 4, 5])
show_raises("map ValueError", lambda: sum(m))
print(log)
show("map after ValueError", list(m))


def boom_pred(x):
    log.append(("pred", x))
    if x == 4:
        raise ValueError("pred 4")
    return True


log.clear()
f = filter(boom_pred, [1, 2, 3, 4, 5, 6])
show_raises("filter ValueError", lambda: sum(f))
print(log)
show("filter after ValueError", list(f))

# --- side-effect interleaving with __add__ / __radd__ -----------------------
events = []


class Num:
    def __init__(self, v):
        self.v = v

    def __add__(self, other):
        events.append(("add", self.v, other if not isinstance(other, Num) else other.v))
        return Num(self.v + (other.v if isinstance(other, Num) else other))

    def __radd__(self, other):
        events.append(("radd", other, self.v))
        return Num(other + self.v)

    def __repr__(self):
        return "Num(%r)" % self.v


def make(x):
    events.append(("make", x))
    return Num(x)


events.clear()
result = sum(map(make, [1, 2, 3]))
print(result)
print(events)

events.clear()


def keep(x):
    events.append(("keep?", x))
    return x % 2 == 1


result = sum(map(make, filter(keep, [1, 2, 3, 4, 5])))
print(result)
print(events)

events.clear()
result = sum(map(make, [1, 2, 3]), Num(100))
print(result)
print(events)

events.clear()
result = sum(zip(map(make, [1, 2]), [3, 4]), ())
print(result)
print(events)


# __add__ raising mid-way leaves the iterator positioned after the element
class Exploding:
    def __init__(self, v):
        self.v = v

    def __radd__(self, other):
        events.append(("exploding radd", other, self.v))
        if self.v == 2:
            raise KeyError("exploding 2")
        return other + self.v


events.clear()
m = map(Exploding, [1, 2, 3, 4])
show_raises("add raises", lambda: sum(m))
print(events)
show("after add raised", [e.v for e in m])

# --- re-entrant next() on the same iterator from user code ------------------
holder = {}


class Reentrant:
    def __init__(self, v):
        self.v = v

    def __add__(self, other):
        # consume the iterator being summed
        extra = next(holder["it"], None)
        events.append(("reentrant add", self.v, other, extra.v if extra else None))
        return Reentrant(self.v + (other if isinstance(other, int) else other.v))

    def __radd__(self, other):
        extra = next(holder["it"], None)
        events.append(("reentrant radd", other, self.v, extra.v if extra else None))
        return Reentrant(other + self.v)

    def __repr__(self):
        return "Reentrant(%r)" % self.v


events.clear()
holder["it"] = it = map(Reentrant, range(1, 9))
show("reentrant map", sum(it))
print(events)

events.clear()
holder["it"] = it = filter(lambda r: r.v % 2, map(Reentrant, range(1, 12)))
show("reentrant filter", sum(it))
print(events)


class ReentrantTuple:
    def __init__(self, v):
        self.v = v

    def __add__(self, other):
        extra = next(holder["it"], None)
        events.append(("tuple add", other, extra))
        return self

    __radd__ = __add__


events.clear()
holder["it"] = it = zip(map(ReentrantTuple, range(5)), range(5))
res = sum(it, ())
print(events)

# user callable that re-enters the same map / filter / enumerate
calls = []


def reenter_map(x):
    calls.append(("f", x))
    if x == 2:
        got = next(holder["it"], "none")
        calls.append(("inner next", got))
    return x


holder["it"] = it = map(reenter_map, [1, 2, 3, 4, 5])
show("callable reenters map", sum(it))
print(calls)

calls.clear()


def reenter_pred(x):
    calls.append(("p", x))
    if x == 2:
        got = next(holder["it"], "none")
        calls.append(("inner next", got))
    return True


holder["it"] = it = filter(reenter_pred, [1, 2, 3, 4, 5])
show("pred reenters filter", sum(it))
print(calls)

calls.clear()


def src_gen():
    for i in range(1, 6):
        calls.append(("src", i))
        if i == 2:
            calls.append(("inner next", next(holder["it"], "none")))
        yield i


holder["it"] = it = enumerate(src_gen())
show_raises("source reenters enumerate", lambda: sum(it, ()))
print(calls)

# --- zip(strict=True) --------------------------------------------------------
show_raises("zip strict 2 < 1", lambda: sum(zip([1, 2, 3], [1, 2], strict=True), ()))
show_raises("zip strict 1 < 2", lambda: sum(zip([1, 2], [1, 2, 3], strict=True), ()))
show_raises("zip strict 3", lambda: sum(zip([1, 2], [1, 2], [1], strict=True), ()))
show_raises("zip strict 3b", lambda: sum(zip([1], [1, 2], [1, 2], strict=True), ()))
show_raises("zip strict ok", lambda: sum(zip([1, 2], [3, 4], strict=True), ()))
show_raises("zip strict gen", lambda: sum(zip((x for x in range(3)), range(2), strict=True), ()))
show_raises("zip strict empty", lambda: sum(zip([], [], strict=True), ()))
z = zip([1, 2, 3], [1, 2], strict=True)
show_raises("zip strict state", lambda: sum(z, ()))
show_raises("zip strict state next", lambda: next(z))
show("zip strict state list", list(z))
show_raises("map strict zip", lambda: sum(map(sum, zip([1, 2, 3], [1, 2], strict=True)), 0))

# --- wrapping a generator / custom iterator ----------------------------------


def numbers(n):
    for i in range(n):
        print("  gen", i)
        yield i


show("map over gen", sum(map(abs, numbers(4))))
show("filter over gen", sum(filter(None, numbers(4))))
show("enumerate over gen", sum(enumerate(numbers(3)), ()))
show("zip over gens", sum(zip(numbers(2), numbers(3)), ()))
show("genexpr over map", sum(x for x in map(abs, [-1, -2])))


class Countdown:
    def __init__(self, n):
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.n <= 0:
            raise StopIteration
        self.n -= 1
        print("  countdown", self.n)
        return self.n


show("map over custom", sum(map(lambda x: x * 3, Countdown(4))))
show("filter over custom", sum(filter(None, Countdown(4))))
show("zip over custom", sum(zip(Countdown(3), Countdown(2)), ()))


class GetItemSeq:
    def __getitem__(self, i):
        if i >= 4:
            raise IndexError
        return i + 1


show("map over getitem", sum(map(abs, GetItemSeq())))
show("map over iter()", sum(map(abs, iter([1, -2, 3]))))
show("map over map", sum(map(abs, map(operator.neg, [1, -2, 3]))))
show("map over range iter", sum(map(abs, iter(range(10)))))
show("map over reversed", sum(map(abs, reversed(range(5)))))

# a source iterator that raises
def bad_source():
    yield 1
    yield 2
    raise OSError("source failed")


show_raises("map source raises", lambda: sum(map(abs, bad_source())))
show_raises("filter source raises", lambda: sum(filter(None, bad_source())))
show_raises("enumerate source raises", lambda: sum(enumerate(bad_source()), ()))
show_raises("zip source raises", lambda: sum(zip(bad_source(), range(5)), ()))


def stopping_source():
    yield 1
    yield 2
    raise StopIteration  # becomes RuntimeError (PEP 479)


show_raises("map source stop", lambda: sum(map(abs, stopping_source())))

# --- partially consumed iterators; continue afterwards ------------------------
m = map(abs, [-1, -2, -3, -4, -5])
next(m)
show("partial map", sum(m))
show("partial map exhausted", sum(m))
show_raises("partial map next", lambda: next(m))
f = filter(None, [0, 1, 0, 2, 0, 3])
next(f)
show("partial filter", sum(f))
e = enumerate([5, 6, 7])
next(e)
show("partial enumerate", sum(e, ()))
z = zip([1, 2, 3], [4, 5, 6])
next(z)
show("partial zip", sum(z, ()))
show("exhausted zip", sum(z, ()))

# --- nesting -------------------------------------------------------------------
rows = [[-1, 2, -3], [4, -5], [], [6]]
show("nested map", sum(map(lambda x: sum(map(abs, x)), rows)))
show("nested filter", sum(map(lambda x: sum(filter(None, x)), rows)))
show("nested start", sum(map(lambda x: sum(map(abs, x), 10), rows), 1000))
show("nested enumerate", sum(map(lambda r: sum(enumerate(r), ()), [[1, 2], [3]]), ()))
show("nested floats", sum(map(lambda x: sum(map(float, x)), [[0.1] * 10, [0.2] * 5])))
show("nested three", sum(map(lambda a: sum(map(lambda b: sum(map(abs, b)), a)), [[[-1, 2], [3]], [[-4]]])))

# the callable runs sum() over the same iterator it belongs to
shared = iter([1, 2, 3, 4, 5, 6])


def drain_shared(x):
    return x + sum(itertools.islice(shared, 1))


show("callable drains source", sum(map(drain_shared, shared)))

# --- sum() over a lazily-evaluated user iterable that returns a map ----------


class Lazy:
    def __iter__(self):
        return map(abs, [-1, -2, -3])


show("sum lazy", sum(Lazy()))


class LazyFilter:
    def __iter__(self):
        return filter(None, [0, 4, 0, 5])


show("sum lazy filter", sum(LazyFilter()))

# --- map / filter / zip / enumerate subclasses are not native iterators --------


class MyMap(map):
    pass


show("map subclass", sum(MyMap(abs, [-1, -2])))


class MyFilter(filter):
    pass


show("filter subclass", sum(MyFilter(None, [0, 1, 2])))


class MyZip(zip):
    pass


show("zip subclass", sum(MyZip([1, 2], [3, 4]), ()))


class MyEnumerate(enumerate):
    pass


show("enumerate subclass", sum(MyEnumerate([1, 2]), ()))

# --- sum shadowed callable names / no leak of mutated start --------------------
start = [0]
result = sum(map(lambda x: [x], [1, 2]), start)
show("start list result", result)
show("start list unchanged", start)

# --- sys.settrace / sys.setprofile -----------------------------------------------


def traced_fn(x):
    return x * 2


def trace_fn(frame, event, arg):
    if frame.f_code.co_name == "traced_fn":
        print("  trace", event, frame.f_lineno if event == "line" else "")
    return trace_fn


sys.settrace(trace_fn)
total = sum(map(traced_fn, [1, 2, 3]))
sys.settrace(None)
show("settrace map", total)


def traced_pred(x):
    return x > 1


sys.settrace(lambda frame, event, arg: print("  ptrace", event) if frame.f_code.co_name == "traced_pred" and event != "line" else None)
total = sum(filter(traced_pred, [1, 2, 3]))
sys.settrace(None)
show("settrace filter", total)


def profiler(frame, event, arg):
    if event in ("call", "return") and frame.f_code.co_name == "traced_fn":
        print("  profile", event, repr(arg) if event == "return" else "")
    elif event in ("c_call", "c_return") and getattr(arg, "__name__", None) == "sum":
        print("  profile", event, arg.__name__)


sys.setprofile(profiler)
total = sum(map(traced_fn, [1, 2]))
total2 = sum(map(abs, [-1, -2]))
sys.setprofile(None)
show("setprofile map", total)
show("setprofile map abs", total2)

# trace armed from inside the callable, midway through the sum
steps = []


def arm(x):
    steps.append(x)
    if x == 2:
        sys.settrace(lambda frame, event, arg: None)
    if x == 4:
        sys.settrace(None)
    return x


show("arm trace midway", sum(map(arm, [1, 2, 3, 4, 5])))
print(steps)

# --- tracebacks of errors raised inside the stepped callable -------------------


def fails(x):
    if x == 2:
        1 / 0
    return x


import traceback

try:
    sum(map(fails, [1, 2, 3]))
except ZeroDivisionError as error:
    print("ZeroDivisionError", error)
    for frame in traceback.extract_tb(error.__traceback__):
        print("   ", frame.name, frame.line)

try:
    sum(filter(fails, [1, 2, 3]))
except ZeroDivisionError as error:
    print("ZeroDivisionError", error)
    for frame in traceback.extract_tb(error.__traceback__):
        print("   ", frame.name, frame.line)


class AddFails:
    def __radd__(self, other):
        raise RuntimeError("radd failed")


try:
    sum(map(lambda x: AddFails(), [1]))
except RuntimeError as error:
    print("RuntimeError", error)
    for frame in traceback.extract_tb(error.__traceback__):
        print("   ", frame.name, frame.line)

# a swallowed StopIteration inside an except block keeps the in-flight error
try:
    raise ValueError("outer")
except ValueError as outer:
    show("sum inside except", sum(map(stop_class, [1, 2, 3])))
    print(type(outer).__name__, outer, len(traceback.extract_tb(outer.__traceback__)))

# --- sum + dict / set / str consumers sanity -----------------------------------
show("sum len of map keys", sum(map(len, {"a": 1, "bb": 2, "ccc": 3})))
show("sum map str len", sum(map(len, map(str, range(100)))))
show("big map", sum(map(abs, range(-50000, 50000))))
show("big filter", sum(filter(None, range(100000))))
show("big zip", sum(map(sum, zip(range(1000), range(1000)))))
show("big floats", sum(map(float, range(100000))))
show("big enumerate idx", sum(i for i, _ in enumerate(range(1000))))
