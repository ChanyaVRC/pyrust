# Issue #3739: a started, suspended generator that becomes unreachable is
# closed (`close()` runs its `finally:` / `with` exit) when it is dropped --
# by `del`, rebinding, scope exit, expression temporaries, an abandoned
# `for` loop, a cleared container and interpreter shutdown.  An unstarted
# generator, an exhausted one and an already-closed one are not finalized
# again; a generator that ignores GeneratorExit or raises from `finally` is
# reported through `sys.unraisablehook` and execution continues; a nested
# `yield from` chain closes the innermost generator first.
import gc
import sys


def section(name):
    print(f"--- {name}")


def hook(unraisable):
    exc = unraisable.exc_value
    obj = unraisable.object
    print(
        "unraisable:",
        type(exc).__name__,
        exc,
        "| err_msg:",
        unraisable.err_msg,
        "| object:",
        getattr(obj, "__qualname__", type(obj).__name__),
    )


sys.unraisablehook = hook


def gen(name):
    try:
        yield 1
        yield 2
    finally:
        print("finally", name)


# 1. del of the last reference.
section("del")
g = gen("del")
print(next(g))
del g
print("after del")

# 2. Rebinding the only name.
section("rebind")
g = gen("rebind-1")
next(g)
g = gen("rebind-2")
print("rebound")
next(g)
g = None
print("after rebind")


# 3. Scope exit: a local of a returning function.
section("scope exit")


def use_locally():
    local = gen("local")
    print("local got", next(local))
    print("returning")


use_locally()
print("after scope exit")


def raise_out():
    local = gen("unwound")
    next(local)
    raise KeyError("out")


try:
    raise_out()
except KeyError as exc:
    print("caught", exc)
print("after unwind")

# 4. Expression temporaries.
section("temporaries")
print("next ->", next(gen("temp")))
print("list ->", [next(gen("in-comp")) for _ in range(2)])

# 5. Breaking out of a for loop drops the loop's iterator.
section("for break")
for x in gen("loop"):
    print("x", x)
    break
print("after break")


def loop_in_function():
    for x in gen("fn-loop"):
        if x == 1:
            return "returned " + str(x)


print(loop_in_function())

# 6. An unstarted generator never runs its body.
section("unstarted")
g = gen("unstarted")
del g
print("after unstarted")

# 7. Exhausted and explicitly closed generators finalize only once.
section("exhausted / closed")
g = gen("exhausted")
print(list(g))
del g
g = gen("closed")
next(g)
g.close()
print("closed explicitly")
del g
print("after closed")

# 8. A generator with no handler around the yield has nothing to run.
section("no finally")


def plain():
    yield 1
    print("never printed")


g = plain()
next(g)
del g
print("after plain")

# 9. Nested `yield from`: the innermost generator is closed first.
section("yield from")


def inner(name):
    try:
        yield "inner"
    finally:
        print("inner finally", name)


def outer(name):
    try:
        yield from inner(name)
    finally:
        print("outer finally", name)


g = outer("chain")
print(next(g))
del g
print("after chain")


def plain_outer():
    yield from inner("plain-outer")


g = plain_outer()
next(g)
del g
print("after plain outer")

# 10. `with` blocks exit on drop.
section("with")


class Manager:
    def __enter__(self):
        print("enter")
        return self

    def __exit__(self, *exc_info):
        print("exit", exc_info[0].__name__)
        return False


def with_gen():
    with Manager():
        yield 1


g = with_gen()
next(g)
del g
print("after with")


# Closing through a declining `__exit__` re-raises GeneratorExit bare; the
# next exception caught elsewhere still gets its own traceback.
def thrown_into():
    try:
        yield 1
    except ValueError as exc:
        print("caught with traceback:", exc.__traceback__ is not None)
        yield 2


g = with_gen()
next(g)
g = thrown_into()
next(g)
print(g.throw(ValueError("after with drop")))
del g

# 11. except GeneratorExit sees the close; a generator that ignores it, or
# raises from `finally`, is reported as unraisable.
section("errors during drop")


def catches():
    try:
        yield 1
    except GeneratorExit:
        print("caught GeneratorExit")
        raise


def stubborn():
    try:
        yield 1
    except GeneratorExit:
        print("ignoring GeneratorExit")
    yield 2


def raiser():
    try:
        yield 1
    finally:
        raise ValueError("boom in finally")


g = catches()
next(g)
del g
g = stubborn()
next(g)
del g
print("after stubborn")
g = raiser()
next(g)
del g
print("after raiser")

# 12. Containers and gc.collect().
section("containers and gc")
holder = {"a": gen("dict-value")}
next(holder["a"])
del holder["a"]
print("after dict del")
box = [gen("listed")]
next(box[0])
box.pop()
print("after pop")
g = gen("before-collect")
next(g)
del g
print("collected", gc.collect() >= 0)

# 13. A generator finalizer may resume work that drops further generators.
section("cascade")


def owner():
    child = gen("child")
    next(child)
    try:
        yield "owner"
    finally:
        print("owner finally")


g = owner()
next(g)
del g
print("after cascade")

# 14. Interpreter shutdown closes a generator still alive in __main__.
# (The default hook is restored first: a `__main__` function installed as
# `sys.unraisablehook` keeps `__main__`'s globals alive from `sys` until late
# in CPython's teardown, when generator finalizers no longer run.)
section("shutdown")
sys.unraisablehook = sys.__unraisablehook__
exit_log = []


def logging_gen(name):
    try:
        yield 1
    finally:
        # Globals are still bound while shutdown finalizes generators.
        exit_log.append(name)
        print("finally", name, "log", exit_log)


survivor = gen("at exit")
next(survivor)
_private_survivor = logging_gen("private")
next(_private_survivor)
logged = logging_gen("logged")
next(logged)
print("end of script")
