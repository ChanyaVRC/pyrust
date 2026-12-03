# Issue #3739: `sys.set_asyncgen_hooks` is wired into async generators --
# the first `__anext__` / `asend` / `athrow` / `aclose` calls `firstiter`,
# and dropping a started, unfinished generator calls the `finalizer` hook
# captured then.  The event loop installs its own hooks while it runs: the
# finalizer schedules `aclose()` as a task, and `shutdown_asyncgens()` (run
# by `asyncio.run()` / `Runner.close()`) closes every generator still alive,
# reporting failures to the loop's exception handler.
import asyncio
import sys


def section(name):
    print(f"--- {name}")


async def agen(name, n=3):
    try:
        for i in range(n):
            yield i
    finally:
        print("finally", name)


async def agen_await_cleanup(name):
    try:
        yield 1
    finally:
        await asyncio.sleep(0)
        print("async cleanup done", name)


# 1. An abandoned, partially consumed generator is closed by the loop.
section("abandoned")


async def abandoned():
    b = agen_await_cleanup("awaiting")
    print("got", await anext(b))
    del b
    for _ in range(3):
        await asyncio.sleep(0)
    print("cleanup task ran")
    a = agen("abandoned")
    print("got", await anext(a))
    print("leaving")


asyncio.run(abandoned())
print("after run")

# 2. anext() with a default, and a one-shot temporary.
section("anext default")


async def anext_default():
    print("default ->", await anext(agen("empty", 0), "dflt"))
    print("first ->", await anext(agen("temporary"), "unused"))
    await asyncio.sleep(0)
    print("after sleep")


asyncio.run(anext_default())

# 3. Breaking out of `async for`.
section("async for break")


async def async_for_break():
    async for x in agen("loop"):
        print("x", x)
        if x == 1:
            break
    print("after break")
    await asyncio.sleep(0)
    print("after sleep")


asyncio.run(async_for_break())

# 4. Async comprehensions run the generator to completion.
section("async comprehension")


async def comprehension():
    print("comp", [x async for x in agen("comp")])


asyncio.run(comprehension())

# 5. Several abandoned generators, and several still alive at shutdown.
section("multiple")
closed_at_shutdown = []


async def tracked(name):
    try:
        yield name
        yield name
    finally:
        closed_at_shutdown.append(name)


async def multiple():
    first = agen("first")
    second = agen("second")
    await anext(first)
    await anext(second)
    del first
    del second
    await asyncio.sleep(0)
    print("dropped two")
    global keep
    keep = [tracked(f"kept-{i}") for i in range(3)]
    for g in keep:
        await anext(g)
    print("returning with three alive")


asyncio.run(multiple())
print("closed at shutdown:", sorted(closed_at_shutdown))
print("ag_running after shutdown:", [g.ag_running for g in keep])
del keep

# 6. The loop's hooks are installed only while it runs.
section("loop hooks")


async def show_hooks():
    loop = asyncio.get_running_loop()
    firstiter, finalizer = sys.get_asyncgen_hooks()
    print("firstiter:", firstiter.__name__, firstiter.__self__ is loop)
    print("finalizer:", finalizer.__name__, finalizer.__self__ is loop)


print("before:", tuple(sys.get_asyncgen_hooks()))
asyncio.run(show_hooks())
print("after:", tuple(sys.get_asyncgen_hooks()))

# 7. aclose() failures at shutdown go to the loop's exception handler.
section("shutdown errors")


async def bad_cleanup():
    try:
        yield 1
    finally:
        raise RuntimeError("cleanup failed")


async def shutdown_errors():
    def handler(loop, context):
        print(
            "handler:",
            context["message"].split(" <")[0],
            type(context["exception"]).__name__,
            context["exception"],
            context["asyncgen"].__qualname__,
        )

    asyncio.get_running_loop().set_exception_handler(handler)
    global bad
    bad = bad_cleanup()
    await anext(bad)
    print("returning")


asyncio.run(shutdown_errors())
del bad

# 8. A manually managed loop.
section("manual loop")


async def manual():
    global held
    held = agen("held")
    print("held got", await anext(held))


loop = asyncio.new_event_loop()
loop.run_until_complete(manual())
print("before shutdown_asyncgens")
loop.run_until_complete(loop.shutdown_asyncgens())
print("after shutdown_asyncgens")
loop.close()
del held

# 9. Custom hooks via sys.set_asyncgen_hooks.
section("custom hooks")


def firstiter(gen):
    print("firstiter", gen.__qualname__)


def finalizer(gen):
    print("finalizer", gen.__qualname__, gen.ag_running)
    closer = gen.aclose()
    try:
        closer.send(None)
    except StopIteration:
        print("closed by finalizer")


def drive(awaitable):
    try:
        awaitable.send(None)
    except StopIteration as stop:
        return stop.value
    raise AssertionError("suspended")


old_hooks = sys.get_asyncgen_hooks()
sys.set_asyncgen_hooks(firstiter=firstiter, finalizer=finalizer)
g = agen("custom")
print("created, no hook yet")
print("value", drive(g.__anext__()))
print("value", drive(g.asend(None)))
del g
print("after drop")

g = agen("unstarted")
del g
print("unstarted dropped silently")

g = agen("exhausted", 1)
print("value", drive(g.__anext__()))
try:
    drive(g.__anext__())
except StopAsyncIteration:
    print("exhausted")
del g
print("exhausted dropped silently")

g = agen("closed")
drive(g.aclose())
print("aclose on unstarted triggers firstiter only")
del g


def failing_firstiter(gen):
    raise ValueError("firstiter failed")


sys.set_asyncgen_hooks(firstiter=failing_firstiter)
g = agen("failing")
try:
    g.__anext__()
except ValueError as exc:
    print("first __anext__ raised:", exc)
print("second __anext__ ok:", drive(g.__anext__()))
sys.set_asyncgen_hooks(*old_hooks)
del g
print("hooks restored:", tuple(sys.get_asyncgen_hooks()) == tuple(old_hooks))

# 10. Without hooks a dropped async generator is closed directly.
section("no hooks")
g = agen("no hooks")
print("value", drive(g.__anext__()))
del g
print("end")
