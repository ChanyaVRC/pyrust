# Issue #3847: `loop.run_in_executor(None, ...)` and `asyncio.to_thread()` run
# on worker threads of a lazily created default
# `ThreadPoolExecutor(thread_name_prefix="asyncio")`.  The loop keeps running
# coroutines meanwhile, and each worker's result reaches the loop through
# `call_soon_threadsafe`.  `set_default_executor()` only accepts a
# `ThreadPoolExecutor`; `shutdown_default_executor()` (also run by
# `asyncio.run()`) joins the pool, after which `run_in_executor(None, ...)`
# is refused.
#
# Every cross-thread wait below is a handshake with a generous timeout rather
# than a timing threshold: a regression prints `False` (or a timeout) instead
# of failing intermittently.
import asyncio
import concurrent.futures
import contextvars
import threading
import warnings

HANDSHAKE_TIMEOUT = 10.0

cv = contextvars.ContextVar("cv", default="unset")


def section(name):
    print(f"--- {name}")


def where():
    t = threading.current_thread()
    return t is threading.main_thread(), t.name.startswith("asyncio_")


async def worker_threads():
    section("worker threads")
    loop = asyncio.get_running_loop()
    print("default before:", loop._default_executor)
    print("to_thread:", await asyncio.to_thread(where))
    print("run_in_executor:", await loop.run_in_executor(None, where))
    ex = loop._default_executor
    print("default:", type(ex).__name__, ex._thread_name_prefix)
    await loop.run_in_executor(None, int)
    print("default reused:", loop._default_executor is ex)


async def loop_runs_while_worker_blocks():
    section("loop runs while a worker blocks")
    released = threading.Event()
    ticks = []

    def blocked():
        return released.wait(HANDSHAKE_TIMEOUT)

    async def ticker():
        for i in range(3):
            await asyncio.sleep(0.01)
            ticks.append(i)
        released.set()

    ok, _ = await asyncio.gather(asyncio.to_thread(blocked), ticker())
    print("worker released by a coroutine:", ok, ticks)

    loop = asyncio.get_running_loop()
    gate = threading.Event()
    fut = loop.run_in_executor(None, gate.wait, HANDSHAKE_TIMEOUT)
    print("pending future:", isinstance(fut, asyncio.Future), fut.done())
    gate.set()
    print("result:", await fut)


async def gathered_workers_run_concurrently():
    section("gathered to_thread calls run concurrently")
    barrier = threading.Barrier(3, timeout=HANDSHAKE_TIMEOUT)

    def meet(i):
        barrier.wait()
        return i, where()

    print(await asyncio.gather(*(asyncio.to_thread(meet, i) for i in range(3))))


async def context_and_kwargs():
    section("contextvars and keyword arguments")
    cv.set("from-coroutine")

    def read(a, *, b):
        return cv.get(), a, b

    print(await asyncio.to_thread(read, 1, b=2))

    def change():
        cv.set("changed-in-thread")
        return cv.get()

    print(await asyncio.to_thread(change), cv.get())
    # run_in_executor() does not copy the context: a pool thread sees its own.
    loop = asyncio.get_running_loop()
    print(await loop.run_in_executor(None, cv.get))


async def exceptions_propagate():
    section("exceptions propagate")

    class Boom(Exception):
        pass

    def fail(msg):
        raise Boom(msg)

    loop = asyncio.get_running_loop()
    for aw in (
        asyncio.to_thread(fail, "via to_thread"),
        loop.run_in_executor(None, fail, "via run_in_executor"),
        asyncio.to_thread(divmod, 1, 0),
    ):
        try:
            await aw
        except Exception as e:
            print(type(e).__name__, e)

    def chained():
        try:
            {}["k"]
        except KeyError as e:
            raise RuntimeError("outer") from e

    try:
        await asyncio.to_thread(chained)
    except RuntimeError as e:
        print(repr(e), repr(e.__cause__))


async def custom_executors():
    section("custom executors")
    loop = asyncio.get_running_loop()
    with concurrent.futures.ThreadPoolExecutor(
        max_workers=1, thread_name_prefix="custom"
    ) as ex:
        print(await loop.run_in_executor(ex, lambda: threading.current_thread().name))

    class InlineExecutor:
        def submit(self, fn, *args):
            f = concurrent.futures.Future()
            f.set_result(fn(*args))
            return f

    print(await loop.run_in_executor(InlineExecutor(), pow, 2, 5))
    for bad in (None, object(), InlineExecutor()):
        try:
            loop.set_default_executor(bad)
        except TypeError as e:
            print("TypeError:", e)
    loop.set_default_executor(
        concurrent.futures.ThreadPoolExecutor(thread_name_prefix="dflt")
    )
    print(await asyncio.to_thread(lambda: threading.current_thread().name))


async def wrap_future_and_cancellation():
    section("wrap_future and cancellation")
    cf = concurrent.futures.Future()
    t = threading.Thread(target=cf.set_result, args=("set by a thread",))
    t.start()
    print(await asyncio.wrap_future(cf))
    t.join()

    loop = asyncio.get_running_loop()
    gate = threading.Event()
    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as ex:
        running = asyncio.wrap_future(ex.submit(gate.wait, HANDSHAKE_TIMEOUT))
        queued_cf = ex.submit(print, "queued job ran")
        queued = asyncio.wrap_future(queued_cf)
        queued.cancel()
        await asyncio.sleep(0)
        print("queued cancelled:", queued.cancelled(), queued_cf.cancelled())
        try:
            await asyncio.wait_for(
                loop.run_in_executor(None, gate.wait, HANDSHAKE_TIMEOUT), 0.01
            )
        except TimeoutError:
            print("wait_for timed out")
        gate.set()
        print("running:", await running)


async def shutdown_default_executor():
    section("shutdown_default_executor")
    loop = asyncio.get_running_loop()
    print(await loop.shutdown_default_executor())
    try:
        loop.run_in_executor(None, int)
    except RuntimeError as e:
        print("RuntimeError:", e)
    with concurrent.futures.ThreadPoolExecutor(
        max_workers=1, thread_name_prefix="after"
    ) as ex:
        print(await loop.run_in_executor(ex, lambda: threading.current_thread().name))


async def shutdown_default_executor_timeout():
    section("shutdown_default_executor timeout")
    loop = asyncio.get_running_loop()
    gate = threading.Event()
    fut = loop.run_in_executor(None, gate.wait, HANDSHAKE_TIMEOUT)
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        await loop.shutdown_default_executor(0.01)
    for w in caught:
        print(w.category.__name__, w.message)
    print("executor kept:", type(loop._default_executor).__name__)
    gate.set()
    print("job result:", await fut)


for case in (
    worker_threads,
    loop_runs_while_worker_blocks,
    gathered_workers_run_concurrently,
    context_and_kwargs,
    exceptions_propagate,
    custom_executors,
    wrap_future_and_cancellation,
    shutdown_default_executor,
    shutdown_default_executor_timeout,
):
    asyncio.run(case())
    print("threads after asyncio.run:", threading.active_count())

section("run_forever and an explicit shutdown")
loop = asyncio.new_event_loop()
fut = loop.run_in_executor(None, sum, [1, 2, 3])
fut.add_done_callback(lambda f: loop.stop())
loop.run_forever()
print("result:", fut.result())
loop.run_until_complete(loop.shutdown_default_executor())
print("kept after shutdown:", type(loop._default_executor).__name__)
loop.close()
print("cleared by close:", loop._default_executor)

section("closed loop")
try:
    loop.run_in_executor(None, int)
except RuntimeError as e:
    print("RuntimeError:", e)
print("threads at exit:", threading.active_count())
