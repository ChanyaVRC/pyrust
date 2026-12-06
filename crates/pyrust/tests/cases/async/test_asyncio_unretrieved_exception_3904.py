"""CPython 3.12.3 differential parity tests for issue #3904 (U28):
unretrieved Task/Future exceptions, pending Task destruction, _log_traceback,
cyclic GC finalization, debug source_traceback, and default/call exception handlers.
"""

import asyncio
import contextlib
import contextvars
import gc
import io
import traceback


# ---------------------------------------------------------------------------
# 1. Core reproducer: unretrieved Task & fire-and-forget Task exceptions
# ---------------------------------------------------------------------------
async def test_unretrieved_task():
    loop = asyncio.get_running_loop()
    seen = []

    def handler(lp, ctx):
        fut = ctx.get("future")
        seen.append(
            (
                lp is loop,
                sorted(ctx.keys()),
                ctx["message"],
                type(ctx["exception"]).__name__,
                ctx["exception"].args,
                type(fut).__name__,
                fut._log_traceback,
            )
        )

    loop.set_exception_handler(handler)

    async def boom(tag):
        raise ValueError(tag)

    # Bound task deleted after completion
    t = asyncio.create_task(boom("oops"))
    await asyncio.sleep(0.02)
    print("task_log_tb_before_del:", t._log_traceback)
    del t
    gc.collect()
    print("unretrieved_task:", seen)
    seen.clear()

    # Fire-and-forget task (never stored in a local)
    asyncio.create_task(boom("fire-and-forget"))
    await asyncio.sleep(0.02)
    gc.collect()
    print("fire_and_forget_task:", seen)
    seen.clear()


asyncio.run(test_unretrieved_task())


# ---------------------------------------------------------------------------
# 2. Unretrieved Future exception (create_future and Future(loop=...))
# ---------------------------------------------------------------------------
async def test_unretrieved_future():
    loop = asyncio.get_running_loop()
    seen = []

    def handler(lp, ctx):
        fut = ctx.get("future")
        seen.append(
            (
                sorted(ctx.keys()),
                ctx["message"],
                type(ctx["exception"]).__name__,
                ctx["exception"].args,
                type(fut).__name__,
                fut._log_traceback,
            )
        )

    loop.set_exception_handler(handler)

    f1 = loop.create_future()
    print("fut_initial_log_tb:", f1._log_traceback)
    f1.set_exception(ValueError("f1-boom"))
    print("fut_after_set_exc_log_tb:", f1._log_traceback)
    del f1
    gc.collect()
    print("unretrieved_create_future:", seen)
    seen.clear()

    f2 = asyncio.Future(loop=loop)
    f2.set_exception(KeyError("f2-boom"))
    del f2
    gc.collect()
    print("unretrieved_Future_ctor:", seen)
    seen.clear()


asyncio.run(test_unretrieved_future())


# ---------------------------------------------------------------------------
# 3. Retrieved exceptions and cancelled tasks/futures MUST NOT report
# ---------------------------------------------------------------------------
async def test_retrieved_and_cancelled():
    loop = asyncio.get_running_loop()
    seen = []
    loop.set_exception_handler(lambda lp, ctx: seen.append(ctx["message"]))

    async def boom(tag):
        raise RuntimeError(tag)

    # Task retrieved via await
    t1 = asyncio.create_task(boom("await"))
    try:
        await t1
    except RuntimeError:
        pass
    print("t1_log_tb:", t1._log_traceback)
    del t1

    # Task retrieved via result()
    t2 = asyncio.create_task(boom("result"))
    await asyncio.sleep(0.02)
    try:
        t2.result()
    except RuntimeError:
        pass
    print("t2_log_tb:", t2._log_traceback)
    del t2

    # Task retrieved via exception()
    t3 = asyncio.create_task(boom("exception"))
    await asyncio.sleep(0.02)
    exc = t3.exception()
    print("t3_exc:", type(exc).__name__, exc.args, "log_tb:", t3._log_traceback)
    del t3

    # Future retrieved via await / result() / exception()
    f1 = loop.create_future()
    f1.set_exception(ValueError("fa"))
    try:
        await f1
    except ValueError:
        pass
    del f1

    f2 = loop.create_future()
    f2.set_exception(ValueError("fr"))
    try:
        f2.result()
    except ValueError:
        pass
    del f2

    f3 = loop.create_future()
    f3.set_exception(ValueError("fe"))
    _ = f3.exception()
    del f3

    # Normal result does not set _log_traceback
    f_ok = loop.create_future()
    f_ok.set_result(42)
    print("f_ok_log_tb:", f_ok._log_traceback)
    del f_ok

    async def ok():
        return 99

    t_ok = asyncio.create_task(ok())
    await t_ok
    print("t_ok_log_tb:", t_ok._log_traceback)
    del t_ok

    # Cancelled Future and cancelled Task
    f_canc = loop.create_future()
    f_canc.cancel()
    del f_canc

    async def sleeper():
        await asyncio.sleep(10)

    t_canc = asyncio.create_task(sleeper())
    await asyncio.sleep(0.01)
    t_canc.cancel()
    await asyncio.sleep(0.01)
    print("t_canc_log_tb:", t_canc._log_traceback)
    del t_canc

    # cancel() on already-finished failed Future / Task clears _log_traceback
    f_fin = loop.create_future()
    f_fin.set_exception(ValueError("fin"))
    print("f_fin_cancel:", f_fin.cancel(), "log_tb:", f_fin._log_traceback)
    del f_fin

    t_fin = asyncio.create_task(boom("fin-task"))
    await asyncio.sleep(0.02)
    print("t_fin_cancel:", t_fin.cancel(), "log_tb:", t_fin._log_traceback)
    del t_fin

    gc.collect()
    print("retrieved_and_cancelled_seen:", seen)


asyncio.run(test_retrieved_and_cancelled())


# ---------------------------------------------------------------------------
# 4. _log_traceback setter validation
# ---------------------------------------------------------------------------
async def test_log_traceback_setter():
    loop = asyncio.get_running_loop()
    seen = []
    loop.set_exception_handler(lambda lp, ctx: seen.append(ctx["message"]))

    f = loop.create_future()
    for bad in (True, 1, "yes"):
        try:
            f._log_traceback = bad
            print("unexpected_ok:", bad)
        except ValueError as e:
            print("setter_err:", bad, str(e))

    f.set_exception(ValueError("suppressed"))
    print("before_suppress:", f._log_traceback)
    f._log_traceback = False
    print("after_suppress_False:", f._log_traceback)
    f._log_traceback = 0
    print("after_suppress_0:", f._log_traceback)
    del f
    gc.collect()
    print("suppressed_seen:", seen)


asyncio.run(test_log_traceback_setter())


# ---------------------------------------------------------------------------
# 5. Cyclic GC collection (closure cycle, attribute cycle, exception-arg cycle,
#    and PEP 442 resurrection)
# ---------------------------------------------------------------------------
async def test_cyclic_gc():
    loop = asyncio.get_running_loop()
    seen = []
    resurrected = []

    def handler(lp, ctx):
        seen.append((ctx["message"], type(ctx["exception"]).__name__, ctx["exception"].args[0]))

    loop.set_exception_handler(handler)

    # 5a. Task referenced in its own coroutine closure
    async def make_closure_cycle():
        t = None

        async def boom():
            _ = t
            raise RuntimeError("closure-cycle")

        t = asyncio.create_task(boom())
        await asyncio.sleep(0.02)
        del t

    await make_closure_cycle()
    gc.collect()
    print("closure_cycle:", seen)
    seen.clear()

    # 5b. Task with attribute self-cycle
    async def simple_boom():
        raise RuntimeError("attr-cycle")

    t_attr = asyncio.create_task(simple_boom())
    t_attr.self_ref = t_attr
    await asyncio.sleep(0.02)
    del t_attr
    gc.collect()
    print("attr_cycle:", seen)
    seen.clear()

    # 5c. Future referenced inside its own exception args
    f_cyc = loop.create_future()
    f_cyc.set_exception(ValueError("exc-arg-cycle", f_cyc))
    del f_cyc
    gc.collect()
    print("exc_arg_cycle:", seen)
    seen.clear()

    # 5d. PEP 442: resurrecting Future inside exception handler logs once only
    def resurrect_handler(lp, ctx):
        seen.append(ctx["message"])
        resurrected.append(ctx["future"])

    loop.set_exception_handler(resurrect_handler)
    f_res = loop.create_future()
    f_res.set_exception(ValueError("once-only"))
    del f_res
    gc.collect()
    print("resurrect_first:", seen, "kept:", len(resurrected))
    resurrected.clear()
    gc.collect()
    print("resurrect_after_drop:", seen)


asyncio.run(test_cyclic_gc())


# ---------------------------------------------------------------------------
# 6. Pending Task destroyed, _log_destroy_pending, invalid Task, raw __new__
# ---------------------------------------------------------------------------
async def test_pending_and_edge_cases():
    # 6a. Pending task destroyed when loop closes before it runs
    lp1 = asyncio.new_event_loop()
    seen1 = []
    lp1.set_exception_handler(lambda lp, ctx: seen1.append((sorted(ctx.keys()), ctx["message"])))

    async def never():
        await asyncio.sleep(10)

    c1 = never()
    t1 = lp1.create_task(c1)
    print("task_log_destroy_pending_default:", t1._log_destroy_pending)
    lp1.close()
    del t1
    gc.collect()
    c1.close()
    print("pending_destroyed_after_close:", seen1)

    # 6b. _log_destroy_pending = False suppresses pending warning
    lp2 = asyncio.new_event_loop()
    seen2 = []
    lp2.set_exception_handler(lambda lp, ctx: seen2.append(ctx["message"]))
    c2 = never()
    t2 = lp2.create_task(c2)
    t2._log_destroy_pending = False
    print("task_log_destroy_pending_false:", t2._log_destroy_pending)
    lp2.close()
    del t2
    gc.collect()
    c2.close()
    print("pending_suppressed:", seen2)

    # 6c. Orphaned pending task awaiting an unreachable Future collected via gc.collect()
    loop = asyncio.get_running_loop()
    seen3 = []
    loop.set_exception_handler(lambda lp, ctx: seen3.append(ctx["message"]))

    async def wait_forever():
        await asyncio.get_running_loop().create_future()

    t_orphan = asyncio.create_task(wait_forever())
    await asyncio.sleep(0.02)
    del t_orphan
    gc.collect()
    print("orphan_pending_task:", seen3)
    seen3.clear()

    # 6d. Invalid Task(123) and uninitialized Future.__new__ / Task.__new__
    try:
        asyncio.Task(123, loop=loop)
    except TypeError as e:
        print("invalid_task_typeerror:", type(e).__name__)
    raw_f = asyncio.Future.__new__(asyncio.Future)
    raw_t = asyncio.Task.__new__(asyncio.Task)
    del raw_f, raw_t
    gc.collect()
    print("invalid_and_raw_seen:", seen3)


asyncio.run(test_pending_and_edge_cases())


# ---------------------------------------------------------------------------
# 7. Subclasses, closed loop safety, debug source_traceback, ContextVar
# ---------------------------------------------------------------------------
async def test_subclasses_debug_and_context():
    loop = asyncio.get_running_loop()
    seen = []

    class MyFuture(asyncio.Future):
        pass

    class MyTask(asyncio.Task):
        pass

    async def boom():
        raise ValueError("sub")

    loop.set_exception_handler(lambda lp, ctx: seen.append((ctx["message"], type(ctx["future"]).__name__)))
    mf = MyFuture(loop=loop)
    mf.set_exception(ValueError("mf"))
    del mf
    gc.collect()

    mt = MyTask(boom(), loop=loop)
    await asyncio.sleep(0.02)
    del mt
    gc.collect()
    print("subclasses:", seen)
    seen.clear()

    # Debug mode source_traceback
    f_nodbg = loop.create_future()
    print("nodbg_source_tb:", f_nodbg._source_traceback)
    del f_nodbg

    dbg_seen = []
    loop.set_exception_handler(
        lambda lp, ctx: dbg_seen.append(
            (
                ctx["message"],
                "source_traceback" in ctx,
                isinstance(ctx.get("source_traceback"), traceback.StackSummary),
                len(ctx.get("source_traceback", [])) > 0,
            )
        )
    )
    loop.set_debug(True)
    f_dbg = loop.create_future()
    f_dbg.set_exception(RuntimeError("dbg-fut"))
    del f_dbg
    gc.collect()

    t_dbg = asyncio.create_task(boom())
    await asyncio.sleep(0.02)
    del t_dbg
    gc.collect()
    loop.set_debug(False)
    print("debug_source_tb:", dbg_seen)

    # ContextVar propagation in call_exception_handler
    cv = contextvars.ContextVar("cv_3904", default="root")
    ctx_seen = []
    loop.set_exception_handler(lambda lp, ctx: ctx_seen.append((ctx["message"], cv.get())))

    async def boom_with_cv():
        cv.set("from-task")
        raise ValueError("cv-err")

    t_cv = asyncio.create_task(boom_with_cv())
    await asyncio.sleep(0.02)
    del t_cv
    gc.collect()
    print("handler_contextvar:", ctx_seen)

    # Closed loop still delivers unretrieved future exception cleanly
    lp_closed = asyncio.new_event_loop()
    closed_seen = []
    lp_closed.set_exception_handler(lambda lp, ctx: closed_seen.append(ctx["message"]))
    f_cl = lp_closed.create_future()
    f_cl.set_exception(ValueError("after-close"))
    lp_closed.close()
    del f_cl
    gc.collect()
    print("closed_loop_future:", closed_seen)


asyncio.run(test_subclasses_debug_and_context())


# ---------------------------------------------------------------------------
# 8. gather / TaskGroup / shield do not leave spurious unretrieved exceptions
# ---------------------------------------------------------------------------
async def test_combinators():
    loop = asyncio.get_running_loop()
    seen = []
    loop.set_exception_handler(lambda lp, ctx: seen.append(ctx["message"]))

    async def fail_fast():
        await asyncio.sleep(0.01)
        raise ValueError("fast")

    async def fail_slow():
        await asyncio.sleep(0.03)
        raise RuntimeError("slow")

    try:
        await asyncio.gather(fail_fast(), fail_slow())
    except ValueError:
        pass
    await asyncio.sleep(0.05)
    gc.collect()
    print("gather_two_failures_seen:", seen)
    seen.clear()

    try:
        async with asyncio.TaskGroup() as tg:
            tg.create_task(fail_fast())
    except BaseExceptionGroup:
        pass
    gc.collect()
    print("taskgroup_seen:", seen)
    seen.clear()


asyncio.run(test_combinators())


# ---------------------------------------------------------------------------
# 9. default_exception_handler output and custom handler error fallback
# ---------------------------------------------------------------------------
async def test_default_handler():
    loop = asyncio.get_running_loop()

    # Empty context
    buf0 = io.StringIO()
    with contextlib.redirect_stderr(buf0):
        loop.default_exception_handler({})
    print("default_empty:", repr(buf0.getvalue()))

    # Unretrieved Future with default handler
    buf1 = io.StringIO()
    with contextlib.redirect_stderr(buf1):
        f = loop.create_future()
        f.set_exception(ValueError("def-fut"))
        del f
        gc.collect()
    lines1 = buf1.getvalue().splitlines()
    print(
        "default_future:",
        lines1[0],
        lines1[1].startswith("future: <Future finished exception=ValueError('def-fut')>"),
        lines1[-1],
    )

    # Unretrieved Task with default handler
    buf2 = io.StringIO()
    async def boom_def():
        raise KeyError("def-task")

    with contextlib.redirect_stderr(buf2):
        t = asyncio.create_task(boom_def())
        await asyncio.sleep(0.02)
        del t
        gc.collect()
    lines2 = buf2.getvalue().splitlines()
    print("default_task:", lines2[0], lines2[1].startswith("future: <Task finished"), lines2[-1])

    # Custom handler raising an error falls back to default_exception_handler
    buf3 = io.StringIO()
    def broken_handler(lp, ctx):
        raise RuntimeError("handler-broke")

    loop.set_exception_handler(broken_handler)
    with contextlib.redirect_stderr(buf3):
        f3 = loop.create_future()
        f3.set_exception(ValueError("orig"))
        del f3
        gc.collect()
    lines3 = buf3.getvalue().splitlines()
    print("broken_handler_fallback:", lines3[0], lines3[-1])


asyncio.run(test_default_handler())
