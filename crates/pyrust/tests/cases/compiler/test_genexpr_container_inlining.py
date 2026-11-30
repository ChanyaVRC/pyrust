# Pins the guarded lowering of `list` / `tuple` / `set` and `str.join` applied
# directly to a generator expression (#3570): the elements are collected
# inside the `<genexpr>` frame when the callee is the canonical builtin (or
# the `join` receiver is an exact `str`), and the ordinary generator + call
# runs otherwise.
#
# Both sides are pinned: results, laziness and evaluation order, exceptions
# and their traceback frames / line numbers, PEP 479, and every deopt edge.
import builtins
import marshal
import sys
import traceback

xs = [3, 1, 4, 1, 5, 9, 2, 6]
words = ["spam", "eggs", "ham"]

print("== results")
print(list(x * 2 for x in xs), list(x for x in []))
print(tuple(x * 2 for x in xs), tuple(x for x in []), tuple(x for x in []) == ())
print(sorted(set(x % 4 for x in xs)), set(x for x in []))
print("".join(w for w in words), ", ".join(w.upper() for w in words if w != "ham"))
print("-".join(str(x) for x in xs), "".join(w for w in []), repr("".join(c for c in "")))
print(list(x * y for x in xs if x > 2 for y in (1, 2) if y != x))
print(tuple((i, v) for i, v in enumerate(words)), list(k for k in {"a": 1, "b": 2}))
print(list(i for i in range(10)), tuple(i for i in range(0)), len(list(i for i in range(5000))))
print(sorted(set(w[0] for w in words for _ in range(3))), "/".join(c for w in words for c in w[:2]))
print(list(x for x in (y * 3 for y in xs)), list(x for x in iter(xs) if x & 1))
print(type(list(x for x in xs)).__name__, type(tuple(x for x in xs)).__name__)
print(type(set(x for x in xs)).__name__, type("".join(w for w in words)).__name__)
# The first of equal elements is the one a set keeps.
print([type(v).__name__ for v in set(v for v in [1, 1.0, True])])
print([type(v).__name__ for v in set(v for v in [1.0, 1, True])])
# A fresh container per call.
print(list(x for x in xs) is list(x for x in xs), [list(x for x in "ab") for _ in range(2)])
nested = [list(c for c in w) for w in words]
print(nested, list(list(c for c in w) for w in words) == nested)
print(tuple(tuple(x for x in range(n)) for n in range(4)))
print("".join("".join(c for c in w) for w in words), set(len(w) for w in words) == {3, 4})
s = "abc"
print("".join(c for c in s) == s, ", ".join(w for w in ["only"]))

print("== source mutation and presizing")
src = [1, 2, 3]
print(list(src.append(x * 10) or x for x in src if len(src) < 6), src)
src = [1, 2, 3, 4]
print(list(src.pop() for _ in src), src)
d = {"a": 1}
try:
    list(d.setdefault(k + "x", 0) for k in d)
except RuntimeError as exc:
    print(type(exc).__name__, exc)


class LyingLen:
    def __len__(self):
        return 1000

    def __iter__(self):
        return iter([1, 2])


class NoLen:
    def __iter__(self):
        return iter([1, 2, 3])


print(list(x for x in LyingLen()), tuple(x for x in NoLen()), "".join(str(x) for x in NoLen()))

print("== laziness and evaluation order")
log = []


def note(x):
    log.append(x)
    return x


print(list(note(x) for x in xs[:4]), log)
log.clear()
it = iter(xs)
print(tuple(v for v in it if v < 5), list(it))
log.clear()
print("".join(note(w) for w in words), log)
log.clear()


def outer_iter():
    log.append("iter")
    return [1, 2]


print(list(note(x) for x in outer_iter()), log)
log.clear()

print("== errors")


class Unhashable:
    __hash__ = None

    def __repr__(self):
        return "Unhashable()"


class BadHash:
    def __hash__(self):
        raise ValueError("bad hash")

    def __repr__(self):
        return "BadHash()"


class BadEq:
    def __hash__(self):
        return 1

    def __eq__(self, other):
        raise KeyError("bad eq")

    def __repr__(self):
        return "BadEq()"


def frames(exc):
    out = []
    tb = exc.__traceback__
    while tb is not None:
        out.append(tb.tb_frame.f_code.co_name)
        tb = tb.tb_next
    return out


def run_list(data):
    return list(10 // x for x in data)


def run_tuple(data):
    return tuple(
        10 // x
        for x in data
        if x is not None
    )


def run_set(data):
    return set(note(x) for x in data)


def run_join(data):
    return "".join(note(x) for x in data)


def run_sep_join(data):
    sep = ", "
    return sep.join(note(x) for x in data)


def run_stop(it):
    return list(next(it) for _ in range(5))


def run_set_stop(it):
    return set(next(it) for _ in range(5))


def run_join_stop(it):
    return "".join(next(it) for _ in range(5))


def run_tuple_cond(data):
    return tuple(
        x
        for x in data
        if 10 // x
    )


for fn, data in [
    (run_list, [1, 0]),
    (run_list, [1, "a"]),
    (run_tuple, [5, None, 0]),
    (run_tuple_cond, [1, 0]),
    (run_set, [1, [2], 3]),
    (run_set, [1, Unhashable(), 3]),
    (run_set, [BadHash(), 2]),
    (run_set, [BadEq(), BadEq()]),
    (run_join, ["a", 1, "b", None]),
    (run_join, ["a", b"b"]),
    (run_sep_join, ["a", 2.5, "c"]),
    (run_stop, iter([1, 2])),
    (run_set_stop, iter([1, 2])),
    (run_join_stop, iter(["a"])),
]:
    log.clear()
    try:
        print(fn.__name__, fn(data))
    except BaseException as exc:
        print(fn.__name__, type(exc).__name__, exc, frames(exc), log)
        print("  cause:", repr(exc.__cause__), "context:", repr(exc.__context__))

# The exception an unhashable element raises is the one `set` raises, and a
# failing add keeps the context of an exception being handled.
try:
    try:
        raise RuntimeError("outer")
    except RuntimeError:
        set(x for x in [[1]])
except TypeError as exc:
    print(type(exc).__name__, exc, repr(exc.__context__), exc.__suppress_context__)

marker = ValueError("identity")


class Raises:
    def __hash__(self):
        raise marker


try:
    set(x for x in [1, Raises()])
except ValueError as exc:
    print(exc is marker, frames(exc))


# Caught in the very frame that made the call, the calling frame is still the
# head of the traceback.
def catch_here(kind, data):
    try:
        if kind == "set":
            return set(x for x in data)
        if kind == "join":
            return "".join(x for x in data)
        return list(10 // x for x in data)
    except Exception as exc:
        return type(exc).__name__, frames(exc)


print(catch_here("set", [[1]]), catch_here("join", ["a", 1]), catch_here("list", [0]))

# Re-running after a failure.
for data in ([1, 0], [1, 2], [[1]], [3, 4]):
    try:
        print(run_list(data), sorted(run_set(data)))
    except Exception as exc:
        print(type(exc).__name__)

for fn, data in [
    (run_tuple, [5, 0]),
    (run_set, [1, BadHash()]),
    (run_join, ["a", 1]),
    (run_sep_join, ["a", None]),
    (run_stop, iter([1])),
]:
    try:
        fn(data)
    except BaseException:
        traceback.print_exc(file=sys.stdout)

print("== str subclasses and other receivers")


class Loud(str):
    def join(self, iterable):
        return ("Loud.join", type(iterable).__name__, list(iterable))


class Quiet(str):
    pass


class Joiner:
    def join(self, iterable):
        return ("Joiner.join", type(iterable).__name__, list(iterable))


def join_with(sep):
    return sep.join(w for w in words)


print(join_with(Loud("+")), join_with("+"), join_with(Quiet("+")), type(join_with(Quiet("+"))))
print(join_with(Joiner()), join_with(b"|".decode()))
try:
    join_with(b"|")
except TypeError as exc:
    print(type(exc).__name__, exc)
print(b"".join(w.encode() for w in words), bytearray(b"-").join(w.encode() for w in words))
try:
    join_with(None)
except AttributeError as exc:
    print(type(exc).__name__, exc)


class Holder:
    sep = "::"

    def joined(self):
        return self.sep.join(w for w in words)


h = Holder()
print(h.joined())
h.sep = Loud("!")
print(h.joined())
seps = [", ", Loud("?"), "", Quiet("~")]
print([sep.join(c for c in "ab") for sep in seps])

print("== shadowing and rebinding")


def my_list(it, *rest):
    return ("my_list", type(it).__name__, [*it], rest)


def use_global_list():
    return list(x for x in xs[:3])


def use_global_tuple():
    return tuple(x for x in xs[:3])


def use_global_set():
    return set(x for x in xs[:3])


def use_local():
    list = my_list
    return list(x for x in xs[:2])


def use_param(tuple):
    return tuple(x for x in xs[:2])


def use_closure():
    set = my_list

    def inner():
        return set(x for x in xs[:2])

    return inner()


def use_late_local(flag):
    if flag:
        list = my_list
    return list(x for x in xs[:2])


print(use_global_list(), use_global_tuple(), sorted(use_global_set()))
print(use_local(), use_param(my_list), use_closure())
try:
    use_late_local(False)
except UnboundLocalError as exc:
    print(type(exc).__name__, exc)
print(use_late_local(True))

list = my_list
print(use_global_list(), list(x for x in xs[:2]))
del list
print(use_global_list())
tuple = my_list
print(use_global_tuple())
del tuple
set = my_list
print(use_global_set())
del set
print(use_global_list(), use_global_tuple(), sorted(use_global_set()))

real_list, real_tuple, real_set = builtins.list, builtins.tuple, builtins.set
builtins.list = my_list
builtins.tuple = my_list
builtins.set = my_list
try:
    print(use_global_list(), use_global_tuple(), use_global_set())
finally:
    builtins.list, builtins.tuple, builtins.set = real_list, real_tuple, real_set
print(use_global_list(), use_global_tuple(), sorted(use_global_set()))
del builtins.list
try:
    use_global_list()
except NameError as exc:
    print(type(exc).__name__, exc)
finally:
    builtins.list = real_list
print(use_global_list())


class Shadow:
    list = staticmethod(my_list)
    r = list(x for x in "ab")
    t = tuple(x for x in "ab")


print(Shadow.r, Shadow.t)

print("== scopes")


def walrus():
    r = list((last := x) for x in xs[:3])
    return r, last


def closures():
    k = 10
    fs = list((lambda: k + x) for x in (1, 2))
    return [f() for f in fs]


def free_vars(scale):
    return tuple(x * scale for x in xs[:3]), "".join(str(x * scale) for x in xs[:2])


class InClass:
    base = [1, 2, 3]
    doubled = list(x * 2 for x in base)
    words = sorted(set(w for w in ["b", "a", "b"]))


print(walrus(), closures(), free_vars(3), InClass.doubled, InClass.words)
try:

    class BadScope:
        k = 2
        r = list(x * k for x in (1, 2))

except NameError as exc:
    print(type(exc).__name__, exc)

print("== frames")


def frame_names():
    return list(sys._getframe(0).f_code.co_name + ">" + sys._getframe(1).f_code.co_name for _ in "a")


def qualnames():
    return list(sys._getframe(0).f_code.co_qualname for _ in "a"), "".join(
        sys._getframe(0).f_code.co_qualname for _ in "a"
    )


print(frame_names(), qualnames())

print("== code objects")


def uses_all(data, sep):
    return (
        list(x for x in data),
        tuple(x for x in data),
        set(x for x in data),
        sep.join(x for x in data),
        "".join(x for x in data),
    )


code = uses_all.__code__
print([c for c in code.co_consts if isinstance(c, type)])
print(marshal.loads(marshal.dumps(code)).co_name, uses_all(["a", "b"], "-")[3:])

print("== async")


async def agen():
    yield 1
    yield 2


async def collect():
    return [x async for x in agen()]


try:
    list(x async for x in agen())
except TypeError as exc:
    print(type(exc).__name__, exc)


def drive(coro):
    try:
        coro.send(None)
    except StopIteration as stop:
        return stop.value


print(drive(collect()))
