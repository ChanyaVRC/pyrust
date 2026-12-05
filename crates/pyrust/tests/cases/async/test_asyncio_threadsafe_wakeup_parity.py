# Issue #3853: an event loop running on one thread must wake up, with the
# GIL released while it idles, when another thread calls
# `loop.call_soon_threadsafe()` or `asyncio.run_coroutine_threadsafe()`.
# That covers a loop idling in `run_forever()`, one blocked in `select()` on
# its sockets, and `run_until_complete()` waiting on a future that a plain
# thread resolves.  `run_coroutine_threadsafe()` returns a
# `concurrent.futures.Future` chained to the `asyncio.Task`: results,
# exceptions and cancellation flow both ways.  `is_running()` and the event
# loop policy are thread-aware.
#
# Every cross-thread wait below is a handshake with a generous timeout rather
# than a timing threshold: a regression prints `False` (or a timeout) instead
# of failing intermittently.
import asyncio
import concurrent.futures
import contextvars
import socket
import threading

HANDSHAKE_TIMEOUT = 10.0

cv = contextvars.ContextVar("cv", default="unset")


def section(name):
    print(f"--- {name}")


class LoopThread:
    """A loop running `run_forever()` on a background thread."""

    def __init__(self, loop=None, name="loop-thread", daemon=False):
        self.loop = loop if loop is not None else asyncio.new_event_loop()
        self.ready = threading.Event()
        self.seen_loop = None
        self.thread = threading.Thread(target=self._run, name=name, daemon=daemon)

    def _run(self):
        asyncio.set_event_loop(self.loop)
        self.seen_loop = asyncio.get_event_loop()
        self.loop.call_soon(self.ready.set)
        self.loop.run_forever()

    def start(self):
        self.thread.start()
        return self.ready.wait(HANDSHAKE_TIMEOUT)

    def stop(self):
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(HANDSHAKE_TIMEOUT)
        alive = self.thread.is_alive()
        self.loop.close()
        return alive


def run_coroutine_threadsafe_basic():
    section("run_coroutine_threadsafe into run_forever on a thread")
    lt = LoopThread()
    print("started:", lt.start())
    print("is_running from main:", lt.loop.is_running())
    print("set_event_loop on the thread:", lt.seen_loop is lt.loop)

    async def coro():
        await asyncio.sleep(0.01)
        return (threading.current_thread().name, asyncio.get_running_loop() is lt.loop)

    fut = asyncio.run_coroutine_threadsafe(coro(), lt.loop)
    print("future type:", type(fut).__module__, type(fut).__name__)
    print("result:", fut.result(HANDSHAKE_TIMEOUT))
    print("done:", fut.done(), fut.cancelled())
    try:
        lt.loop.close()
    except RuntimeError as e:
        print("close while running:", e)
    # (`run_until_complete()`: the Windows proactor's `run_forever()` asserts
    # before it checks.)
    try:
        lt.loop.run_until_complete(lt.loop.create_future())
    except RuntimeError as e:
        print("run_until_complete while running:", e)
    print("thread alive after stop:", lt.stop())
    print("is_running after stop:", lt.loop.is_running(), lt.loop.is_closed())


def concurrent_submissions():
    section("concurrent submissions")
    lt = LoopThread()
    lt.start()

    async def square(i):
        await asyncio.sleep(0)
        return i * i

    futs = [asyncio.run_coroutine_threadsafe(square(i), lt.loop) for i in range(20)]
    print("in order:", [f.result(HANDSHAKE_TIMEOUT) for f in futs])

    results = {}

    def submitter(k):
        fs = [asyncio.run_coroutine_threadsafe(square(k * 10 + i), lt.loop) for i in range(10)]
        results[k] = sum(f.result(HANDSHAKE_TIMEOUT) for f in fs)

    threads = [threading.Thread(target=submitter, args=(k,)) for k in range(4)]
    for t in threads:
        t.start()
    for t in threads:
        t.join(HANDSHAKE_TIMEOUT)
    print("from 4 threads:", sorted(results.items()))
    done, not_done = concurrent.futures.wait(
        [asyncio.run_coroutine_threadsafe(square(i), lt.loop) for i in range(5)],
        timeout=HANDSHAKE_TIMEOUT,
    )
    print("concurrent.futures.wait:", sorted(f.result() for f in done), len(not_done))
    print("thread alive after stop:", lt.stop())


def exceptions_propagate():
    section("exceptions")
    lt = LoopThread()
    lt.start()
    raised = {}

    async def fail(exc):
        await asyncio.sleep(0)
        raised["exc"] = exc
        raise exc

    fut = asyncio.run_coroutine_threadsafe(fail(ValueError("bad value")), lt.loop)
    try:
        fut.result(HANDSHAKE_TIMEOUT)
    except ValueError as e:
        print("ValueError:", e, e is raised["exc"])

    fut = asyncio.run_coroutine_threadsafe(fail(KeyError("k")), lt.loop)
    exc = fut.exception(HANDSHAKE_TIMEOUT)
    print("exception():", type(exc).__name__, exc.args, exc is raised["exc"])

    # `_convert_future_exc` re-creates a plain TimeoutError from its args.
    fut = asyncio.run_coroutine_threadsafe(fail(TimeoutError("slow", 2)), lt.loop)
    exc = fut.exception(HANDSHAKE_TIMEOUT)
    print("TimeoutError:", type(exc).__name__, exc.args, exc is raised["exc"])

    class MyTimeout(TimeoutError):
        pass

    fut = asyncio.run_coroutine_threadsafe(fail(MyTimeout("sub")), lt.loop)
    exc = fut.exception(HANDSHAKE_TIMEOUT)
    print("TimeoutError subclass:", type(exc).__name__, exc is raised["exc"])

    def failing_factory(loop, coro, **kwargs):
        coro.close()
        raise RuntimeError("factory boom")

    handled = threading.Event()
    seen = []

    def handler(loop, context):
        seen.append(type(context["exception"]).__name__)
        handled.set()

    async def setup():
        asyncio.get_running_loop().set_task_factory(failing_factory)
        asyncio.get_running_loop().set_exception_handler(handler)

    asyncio.run_coroutine_threadsafe(setup(), lt.loop).result(HANDSHAKE_TIMEOUT)
    fut = asyncio.run_coroutine_threadsafe(fail(ValueError("never")), lt.loop)
    exc = fut.exception(HANDSHAKE_TIMEOUT)
    print("task factory error:", type(exc).__name__, exc)
    print("exception handler:", handled.wait(HANDSHAKE_TIMEOUT), seen)
    lt.loop.call_soon_threadsafe(lt.loop.set_task_factory, None)
    print("thread alive after stop:", lt.stop())


def cancellation():
    section("cancellation")
    lt = LoopThread()
    lt.start()
    started = threading.Event()
    task_cancelled = threading.Event()
    log = []

    async def waits_forever(catch):
        started.set()
        try:
            await asyncio.sleep(3600)
        except asyncio.CancelledError:
            log.append("task saw CancelledError")
            task_cancelled.set()
            if catch:
                return "swallowed"
            raise

    fut = asyncio.run_coroutine_threadsafe(waits_forever(False), lt.loop)
    print("started:", started.wait(HANDSHAKE_TIMEOUT))
    print("cancel():", fut.cancel())
    print("task cancelled:", task_cancelled.wait(HANDSHAKE_TIMEOUT), log)
    print("future:", fut.cancelled(), fut.done())
    try:
        fut.result(HANDSHAKE_TIMEOUT)
    except concurrent.futures.CancelledError:
        print("result() raised concurrent.futures.CancelledError")

    started.clear()
    task_cancelled.clear()
    fut = asyncio.run_coroutine_threadsafe(waits_forever(True), lt.loop)
    started.wait(HANDSHAKE_TIMEOUT)
    print("cancel() of a task that swallows it:", fut.cancel())
    print("task cancelled:", task_cancelled.wait(HANDSHAKE_TIMEOUT), log)
    print("future stays cancelled:", fut.cancelled())

    async def cancels_itself():
        asyncio.current_task().cancel()
        await asyncio.sleep(0)

    fut = asyncio.run_coroutine_threadsafe(cancels_itself(), lt.loop)
    try:
        fut.result(HANDSHAKE_TIMEOUT)
    except concurrent.futures.CancelledError:
        print("task cancelled on the loop -> future cancelled:", fut.cancelled())

    # Cancelled before the loop runs `callback()`: the future stays
    # cancelled, and `task.cancel` is queued behind the task's first step.
    gate = threading.Event()
    lt.loop.call_soon_threadsafe(gate.wait, HANDSHAKE_TIMEOUT)
    ran = []

    async def body():
        ran.append("ran")

    fut = asyncio.run_coroutine_threadsafe(body(), lt.loop)
    print("cancel() before scheduling:", fut.cancel())
    gate.set()
    tasks_done = asyncio.run_coroutine_threadsafe(asyncio.sleep(0, "flushed"), lt.loop)
    print(tasks_done.result(HANDSHAKE_TIMEOUT), ran, fut.cancelled())
    print("thread alive after stop:", lt.stop())


def handles_and_context():
    section("call_soon_threadsafe handles and context")
    lt = LoopThread()
    lt.start()
    gate = threading.Event()
    done = threading.Event()
    ran = []
    lt.loop.call_soon_threadsafe(gate.wait, HANDSHAKE_TIMEOUT)
    h1 = lt.loop.call_soon_threadsafe(ran.append, "kept")
    h2 = lt.loop.call_soon_threadsafe(ran.append, "cancelled")
    print("handle:", type(h1).__name__, h1.cancelled())
    h2.cancel()
    print("cancelled():", h2.cancelled())
    gate.set()
    lt.loop.call_soon_threadsafe(done.set)
    print("ran:", done.wait(HANDSHAKE_TIMEOUT), ran)

    seen = []
    done.clear()

    def record(tag):
        seen.append((tag, cv.get(), threading.current_thread().name))

    cv.set("main")
    ctx = contextvars.Context()
    ctx.run(cv.set, "ctx")
    lt.loop.call_soon_threadsafe(record, "default")
    lt.loop.call_soon_threadsafe(record, "explicit", context=ctx)
    lt.loop.call_soon_threadsafe(lambda: lt.loop.call_soon(record, "loop-side"))
    lt.loop.call_soon_threadsafe(lambda: lt.loop.call_soon(done.set))
    print("callbacks ran:", done.wait(HANDSHAKE_TIMEOUT))
    for item in seen:
        print(" ", item)
    cv.set("unset")
    print("thread alive after stop:", lt.stop())


def loop_blocked_in_select():
    section("loop blocked in select()")
    loop = asyncio.SelectorEventLoop()
    lt = LoopThread(loop)
    rsock, wsock = socket.socketpair()
    rsock.setblocking(False)
    received = []
    got_data = threading.Event()

    def on_readable():
        received.append(rsock.recv(100))
        got_data.set()

    loop.call_soon_threadsafe(loop.add_reader, rsock.fileno(), on_readable)
    lt.start()

    async def ping():
        return "pong"

    for _ in range(3):
        print("run_coroutine_threadsafe:", asyncio.run_coroutine_threadsafe(ping(), loop).result(HANDSHAKE_TIMEOUT))
    woke = threading.Event()
    loop.call_soon_threadsafe(woke.set)
    print("call_soon_threadsafe woke select():", woke.wait(HANDSHAKE_TIMEOUT))
    wsock.send(b"data")
    print("reader still works:", got_data.wait(HANDSHAKE_TIMEOUT), received)
    via = asyncio.run_coroutine_threadsafe(
        asyncio.to_thread(lambda: "via executor"), loop
    ).result(HANDSHAKE_TIMEOUT)
    print("to_thread inside the loop:", via)
    joined = asyncio.run_coroutine_threadsafe(loop.shutdown_default_executor(), loop)
    print("shutdown_default_executor:", joined.result(HANDSHAKE_TIMEOUT))
    loop.call_soon_threadsafe(loop.remove_reader, rsock.fileno())
    print("thread alive after stop:", lt.stop())
    rsock.close()
    wsock.close()


def run_until_complete_resolved_by_thread():
    section("run_until_complete resolved by a plain thread")

    async def main():
        loop = asyncio.get_running_loop()
        fut = loop.create_future()

        def worker():
            loop.call_soon_threadsafe(fut.set_result, "from_thread")

        t = threading.Thread(target=worker)
        t.start()
        res = await fut
        t.join(HANDSHAKE_TIMEOUT)
        return res

    print("asyncio.run:", asyncio.run(main()))

    loop = asyncio.new_event_loop()
    fut = loop.create_future()
    go = threading.Event()

    def late_worker():
        # Post only once the loop ran its last ready callback.
        go.wait(HANDSHAKE_TIMEOUT)
        loop.call_soon_threadsafe(fut.set_result, "late")

    t = threading.Thread(target=late_worker)
    t.start()
    loop.call_soon(go.set)
    print("run_until_complete:", loop.run_until_complete(fut))
    t.join(HANDSHAKE_TIMEOUT)

    # The same, with the loop running on a thread and main resolving it.
    fut2 = loop.create_future()
    out = []
    looping = threading.Event()

    def runner():
        loop.call_soon(looping.set)
        out.append(loop.run_until_complete(fut2))

    t = threading.Thread(target=runner)
    t.start()
    looping.wait(HANDSHAKE_TIMEOUT)
    loop.call_soon_threadsafe(fut2.set_result, "resolved by main")
    t.join(HANDSHAKE_TIMEOUT)
    print("run_until_complete on a thread:", out, t.is_alive())
    loop.close()


def running_checks():
    section("running checks")
    loop_a = asyncio.new_event_loop()
    loop_b = asyncio.new_event_loop()
    fut_b = loop_b.create_future()

    async def nested():
        try:
            loop_b.run_until_complete(fut_b)
        except RuntimeError as e:
            print("other loop:", e)
        try:
            loop_a.run_until_complete(fut_b)
        except RuntimeError as e:
            print("same loop:", e)
        print("is_running:", loop_a.is_running(), loop_b.is_running())

    loop_a.run_until_complete(nested())
    print("after:", loop_a.is_running())
    loop_a.close()
    loop_b.close()


def per_thread_policy():
    section("per-thread event loop policy")
    main_loop = asyncio.new_event_loop()
    asyncio.set_event_loop(main_loop)
    lt = LoopThread(name="policy-thread")
    lt.start()
    print("thread got its own loop:", lt.seen_loop is lt.loop, lt.seen_loop is not main_loop)
    print("main loop unchanged:", asyncio.get_event_loop() is main_loop)

    def no_loop():
        try:
            asyncio.get_event_loop()
        except RuntimeError as e:
            print("fresh thread:", e)

    t = threading.Thread(target=no_loop, name="fresh-thread")
    t.start()
    t.join(HANDSHAKE_TIMEOUT)
    try:
        asyncio.set_event_loop(42)
    except TypeError as e:
        print("TypeError:", e)
    print("still main loop:", asyncio.get_event_loop() is main_loop)
    print("thread alive after stop:", lt.stop())
    asyncio.set_event_loop(None)
    try:
        asyncio.get_event_loop()
    except RuntimeError as e:
        print("after set_event_loop(None):", e)
    main_loop.close()


def closed_loop_and_bad_arguments():
    section("closed loop and bad arguments")
    loop = asyncio.new_event_loop()
    loop.close()

    async def coro():
        return 1

    c = coro()
    try:
        asyncio.run_coroutine_threadsafe(c, loop)
    except RuntimeError as e:
        print("run_coroutine_threadsafe:", type(e).__name__, e)
    c.close()
    try:
        loop.call_soon_threadsafe(print, "never")
    except RuntimeError as e:
        print("call_soon_threadsafe:", type(e).__name__, e)

    loop = asyncio.new_event_loop()
    fut = loop.create_future()
    for bad in (42, coro, fut, (i for i in ())):
        try:
            asyncio.run_coroutine_threadsafe(bad, loop)
        except TypeError as e:
            print(type(bad).__name__, "->", e)
    fut.cancel()
    loop.close()


def daemon_loop_left_running():
    section("daemon loop left running at exit")
    lt = LoopThread(name="daemon-loop", daemon=True)
    print("started:", lt.start())

    async def ping():
        return "pong"

    print(asyncio.run_coroutine_threadsafe(ping(), lt.loop).result(HANDSHAKE_TIMEOUT))


for case in (
    run_coroutine_threadsafe_basic,
    concurrent_submissions,
    exceptions_propagate,
    cancellation,
    handles_and_context,
    loop_blocked_in_select,
    run_until_complete_resolved_by_thread,
    running_checks,
    per_thread_policy,
    closed_loop_and_bad_arguments,
):
    case()
    print("threads left:", threading.active_count())

daemon_loop_left_running()
