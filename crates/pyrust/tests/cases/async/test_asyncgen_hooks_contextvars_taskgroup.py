"""CPython 3.12.3 parity suite for async-generator hooks, contextvars isolation,
TaskGroup, and asyncio.timeout (issue #4274, T19).

100% deterministic: uses only asyncio.sleep(0), Event/Future handoffs,
call_soon, timeout(0), and loop.time() - 1 / + 1000 (no wall-clock races).
"""
import asyncio
import gc
import re
import sys
from contextvars import Context, ContextVar, Token, copy_context

def section(n, title): print(f"=== {n}. {title} ===")
def norm(s): return re.sub(r"0x[0-9a-fA-F]+", "0x?", str(s))

def drive_sync(aw):
    try:
        aw.send(None)
    except StopIteration as stop:
        return stop.value
    raise AssertionError("awaitable suspended unexpectedly")

def expect_sync(label, fn):
    try: print(label, "OK:", fn())
    except BaseException as e: print(label, "EXC:", type(e).__name__, norm(e))

async def expect_async(label, aw):
    try: print(label, "OK:", await aw)
    except BaseException as e: print(label, "EXC:", type(e).__name__, norm(e))

async def wait_cancel(ev, flag=None, on_cancel_exc=None):
    ev.set()
    try:
        await asyncio.Future()
    except asyncio.CancelledError:
        if flag is not None: flag[0] = True
        if on_cancel_exc is not None: raise on_cancel_exc
        raise

async def simple_agen(tag, log):
    try:
        yield f"{tag}:0"
        yield f"{tag}:1"
    finally:
        log.append(f"fin:{tag}")

async def sec1_anext_asend():
    section(1, "asyncgen anext/asend/StopAsyncIteration")
    async def echo_agen():
        x = yield "ready"
        while x is not None: x = yield f"got:{x}"
        yield "bye"
    g = echo_agen()
    await expect_async("just-started non-None", g.asend(123))
    print("prime:", await g.asend(None), "s1:", await g.asend("a"), "s2:", await g.asend("b"))
    print("anext:", await anext(g))
    await expect_async("exhausted", anext(g))
    print("anext default:", await anext(g, "FALLBACK"))
    await expect_async("asend after end", g.asend(None))

async def sec2_athrow_aclose():
    section(2, "asyncgen athrow/aclose/GeneratorExit")
    async def athrow_agen(log):
        try:
            yield 1
            yield 2
        except ValueError as e:
            log.append(f"caught:{e}")
            yield 99
        finally:
            await asyncio.sleep(0)
            log.append("finally")
    async def ignore_genexit():
        try: yield 1
        except GeneratorExit: yield 2
    async def failing_close():
        try: yield 1
        finally: raise KeyError("close_boom")
    log, log2, log3, log4, log5 = [], [], [], [], []
    g = athrow_agen(log)
    print("caught athrow:", await anext(g), await g.athrow(ValueError("v1")))
    await expect_async("after caught", anext(g))
    print("after caught log:", log)
    g2 = athrow_agen(log2)
    await anext(g2)
    await expect_async("uncaught athrow", g2.athrow(TypeError("uncaught")))
    print("uncaught log/frame:", log2, g2.ag_frame)
    g3 = athrow_agen(log3)
    await expect_async("unstarted athrow", g3.athrow(ValueError("pre")))
    print("unstarted log/frame:", log3, g3.ag_frame)
    print("closed athrow:", await g3.athrow(ValueError("post")))
    expect_sync("closed athrow.throw", lambda: g3.athrow(ValueError("x")).throw(TypeError("direct")))
    print("exhausted athrow:", await g.athrow(ValueError("after_end")))
    g4, g5 = athrow_agen(log4), athrow_agen(log5)
    await g4.aclose(); await g4.aclose()
    await anext(g5); await g5.aclose(); await g5.aclose()
    print("aclose idempotent:", log4, g4.ag_frame, log5, g5.ag_frame)
    g6, g7 = ignore_genexit(), failing_close()
    await anext(g6)
    try: await g6.aclose()
    except RuntimeError as e: print("ignore GeneratorExit EXC:", type(e).__name__, str(e))
    del g6
    await anext(g7); await expect_async("failing aclose", g7.aclose())

async def sec3_introspection():
    section(3, "asyncgen introspection attrs")
    gate, entered_await, holder = asyncio.Event(), asyncio.Event(), []
    async def inspected():
        sg = holder[0]
        print("running:", sg.ag_running, sg.ag_frame is not None, sg.ag_code.co_name, sg.ag_await is None)
        yield "y1"
        entered_await.set()
        await gate.wait()
        yield "y2"
    g = inspected()
    holder.append(g)
    print("unstarted:", g.ag_running, g.ag_frame is not None, g.ag_code.co_name, g.ag_await is None)
    v1 = await anext(g)
    print("at yield:", v1, g.ag_running, g.ag_frame is not None, g.ag_await is None)
    step_task = asyncio.create_task(anext(g))
    await entered_await.wait()
    await asyncio.sleep(0)
    print("at inner await:", g.ag_running, g.ag_frame is not None, g.ag_await is not None)
    await expect_async("concurrent asend", g.asend(None))
    gate.set()
    v2 = await step_task
    await g.aclose()
    print("after close:", v2, g.ag_running, g.ag_frame is None, g.ag_code.co_name, g.ag_await is None)

def sec4_manual_hooks():
    section(4, "sys.set_asyncgen_hooks & manual gc.collect")
    saved, events = sys.get_asyncgen_hooks(), []
    print("default:", type(saved).__name__, len(saved), saved.firstiter, saved.finalizer, saved[0] is saved.firstiter)
    firstiter = lambda gen: events.append(("firstiter", gen.__name__))
    def finalizer(gen):
        events.append(("finalizer", gen.__name__, gen.ag_running))
        drive_sync(gen.aclose())
    try:
        expect_sync("bad firstiter", lambda: sys.set_asyncgen_hooks(firstiter=123))
        expect_sync("bad finalizer", lambda: sys.set_asyncgen_hooks(finalizer="bad"))
        sys.set_asyncgen_hooks(firstiter=firstiter)
        h1 = sys.get_asyncgen_hooks()
        sys.set_asyncgen_hooks(finalizer=finalizer)
        h2 = sys.get_asyncgen_hooks()
        print("partial:", h1.firstiter is firstiter, h1.finalizer is None, h2.firstiter is firstiter, h2.finalizer is finalizer)
        g0 = simple_agen("unstarted", events); del g0; gc.collect()
        print("after unstarted:", events)
        g1 = simple_agen("live", events)
        print("steps:", drive_sync(g1.__anext__()), drive_sync(g1.asend(None)))
        del g1; gc.collect()
        print("after live drop:", events)
        events.clear()
        g2 = simple_agen("done", events)
        drive_sync(g2.__anext__()); drive_sync(g2.__anext__())
        expect_sync("exhaust g2", lambda: drive_sync(g2.__anext__()))
        del g2; gc.collect()
        print("after exhausted drop:", events)
    finally:
        sys.set_asyncgen_hooks(*saved)
    print("restored:", tuple(sys.get_asyncgen_hooks()) == tuple(saved))

def sec5_shutdown_asyncgens():
    section(5, "asyncio.run shutdown_asyncgens")
    saved, log, kept = sys.get_asyncgen_hooks(), [], []
    outer_fi, outer_fin = (lambda g: log.append("outer_fi")), (lambda g: log.append("outer_fin"))
    async def cleanup_agen(name):
        try:
            yield name; yield name + "_2"
        finally:
            await asyncio.sleep(0); log.append(f"closed:{name}")
    async def bad_shutdown_agen():
        try: yield "bad"
        finally: raise ValueError("shutdown_err")
    async def body():
        loop = asyncio.get_running_loop()
        hooks = sys.get_asyncgen_hooks()
        print("in run hooks:", hooks.firstiter.__self__ is loop, hooks.finalizer.__self__ is loop)
        loop.set_exception_handler(lambda lp, ctx: log.append(("exc", type(ctx["exception"]).__name__, str(ctx["exception"]))))
        ab = cleanup_agen("abandoned")
        await anext(ab); del ab; gc.collect()
        for _ in range(3): await asyncio.sleep(0)
        for g in (cleanup_agen("kept0"), cleanup_agen("kept1"), bad_shutdown_agen()):
            await anext(g); kept.append(g)
    async def boom(): raise RuntimeError("run_boom")
    try:
        sys.set_asyncgen_hooks(firstiter=outer_fi, finalizer=outer_fin)
        asyncio.run(body())
        after = sys.get_asyncgen_hooks()
        print("restored:", after.firstiter is outer_fi, after.finalizer is outer_fin)
        print("shutdown log:", sorted(str(x) for x in log))
        print("kept closed:", [g.ag_frame is None for g in kept])
        expect_sync("run boom", lambda: asyncio.run(boom()))
        after_err = sys.get_asyncgen_hooks()
        print("restored after error:", after_err.firstiter is outer_fi, after_err.finalizer is outer_fin)
    finally:
        kept.clear(); sys.set_asyncgen_hooks(*saved)

def sec6_contextvars_core():
    section(6, "contextvars ContextVar/Token/reset")
    v_unset, v_def = ContextVar("v_unset"), ContextVar("v_def", default="D")
    expect_sync("unset get", v_unset.get)
    print("defaults:", v_unset.get("fb"), v_def.get(), v_def.get("ovr"))
    t1, t2 = v_unset.set("one"), v_unset.set("two")
    print("tokens:", t1.var is v_unset, t1.old_value is Token.MISSING, t2.old_value, v_unset.get())
    expect_sync("wrong var", lambda: v_def.reset(t2))
    v_unset.reset(t2)
    print("after reset t2:", v_unset.get())
    expect_sync("double reset", lambda: v_unset.reset(t2))
    v_unset.reset(t1)
    expect_sync("after reset t1", v_unset.get)
    c1, c2 = Context(), Context()
    tok_c1 = c1.run(v_def.set, "in_c1")
    expect_sync("diff ctx reset", lambda: c2.run(v_def.reset, tok_c1))
    c1.run(v_def.reset, tok_c1)
    print("reset in own ctx:", v_def in c1)
    expect_sync("Token() direct", Token)

def sec7_context_run_mapping():
    section(7, "Context.run / copy_context / Mapping")
    va, vb = ContextVar("va", default="a0"), ContextVar("vb", default="b0")
    ta = va.set("main_a")
    try:
        ctx = Context()
        res = ctx.run(lambda x, y=2: (va.get(), va.set("ctx_a"), vb.set("ctx_b"), x + y)[0::3], 10, y=5)
        print("ctx.run:", res, "main:", va.get(), "in ctx:", ctx[va], ctx[vb])
        ctx.run(lambda: expect_sync("reenter", lambda: ctx.run(lambda: None)))
        print("usable after reenter:", ctx.run(va.get))
        expect_sync("ctx.run exc", lambda: ctx.run(lambda: (va.set("before_boom"), 1 / 0)))
        print("after exc:", va.get(), ctx[va], ctx.run(va.get))
        snap = copy_context()
        va.set("main_a2"); snap.run(va.set, "snap_a")
        print("copy_context:", va.get(), snap[va])
        other = ContextVar("other")
        print("mapping:", len(ctx), va in ctx, other in ctx, ctx.get(va), ctx.get(other, "miss"))
        print("keys/items:", sorted(k.name for k in ctx.keys()), sorted((k.name, v) for k, v in ctx.items()))
        ctx_copy = ctx.copy()
        print("eq copy:", ctx == ctx_copy, ctx is not ctx_copy)
        ctx_copy.run(va.set, "diff")
        print("mutated copy:", ctx == ctx_copy, ctx[va], ctx_copy[va])
        expect_sync("missing key", lambda: ctx[other])
    finally:
        va.reset(ta)

async def sec8_contextvars_async():
    section(8, "contextvars across tasks, await, asyncgen")
    req_id = ContextVar("req_id", default="none")
    tok = req_id.set("parent")
    try:
        ev1, ev2 = asyncio.Event(), asyncio.Event()
        async def worker(tag, wait_ev, set_ev):
            seen0 = req_id.get(); req_id.set(tag)
            if set_ev: set_ev.set()
            if wait_ev: await wait_ev.wait()
            await asyncio.sleep(0)
            return seen0, req_id.get()
        t1, t2 = asyncio.create_task(worker("T1", ev2, ev1)), asyncio.create_task(worker("T2", ev1, ev2))
        print("siblings:", await t1, await t2, "parent:", req_id.get())
        explicit = Context(); explicit.run(req_id.set, "explicit_0")
        t3 = asyncio.create_task(worker("explicit_1", None, None), context=explicit)
        print("explicit:", await t3, explicit[req_id], t3.get_context() is explicit, req_id.get())
        async def ctx_stream():
            for i in range(3):
                b = req_id.get(); await asyncio.sleep(0); yield (i, b, req_id.get())
        async def task_with_agen(tag):
            req_id.set(tag); out = []
            async for item in ctx_stream():
                out.append(item)
                if item[0] == 1: req_id.set(tag + "_mut")
            return out, req_id.get()
        ta, tb = asyncio.create_task(task_with_agen("A")), asyncio.create_task(task_with_agen("B"))
        print("agen ctx:", await ta, await tb, "parent:", req_id.get())
    finally:
        req_id.reset(tok)

async def sec9_taskgroup_normal():
    section(9, "TaskGroup normal, context, invalid states")
    cv, ev, order = ContextVar("tg_cv", default="root"), asyncio.Event(), []
    async def step_task(label, wait_first=False):
        if wait_first: await ev.wait()
        order.append((label, cv.get())); cv.set(label + "_done")
        if not wait_first: ev.set()
        return label, cv.get()
    c_custom = Context(); c_custom.run(cv.set, "custom_ctx")
    async with asyncio.TaskGroup() as tg:
        t1 = tg.create_task(step_task("first"), name="tg-first")
        t2 = tg.create_task(step_task("second", True), name="tg-second", context=c_custom)
    print("results:", t1.result(), t2.result(), t1.get_name(), t2.get_name())
    print("order:", order, "custom:", c_custom[cv], "outer:", cv.get())
    tg2 = asyncio.TaskGroup()
    for label, setup in (("before", False), ("after", True)):
        if setup:
            async with tg2:
                await expect_async("re-enter", tg2.__aenter__())
        coro = asyncio.sleep(0)
        try: tg2.create_task(coro)
        except RuntimeError as e: print(label, "err:", ("is finished" if setup else "has not been entered") in str(e))
        finally: coro.close()

async def sec10_taskgroup_errors():
    section(10, "TaskGroup ExceptionGroup & sibling cancellation")
    started, cancelled = asyncio.Event(), [False]
    async def fail_after(*evs, exc):
        for ev in evs: await ev.wait()
        raise exc
    try:
        async with asyncio.TaskGroup() as tg:
            ts = tg.create_task(wait_cancel(started, cancelled))
            tg.create_task(fail_after(started, exc=ValueError("v_only")))
    except* ValueError as eg:
        print("single EG:", type(eg).__name__, eg.message, [str(e) for e in eg.exceptions])
    print("sibling cancelled:", cancelled[0], ts.cancelled())
    ra, rb = asyncio.Event(), asyncio.Event()
    try:
        async with asyncio.TaskGroup() as tg:
            tg.create_task(wait_cancel(ra, None, TypeError("err2")))
            tg.create_task(wait_cancel(rb, None, KeyError("err3")))
            tg.create_task(fail_after(ra, rb, exc=ValueError("err1")))
    except ExceptionGroup as eg:
        print("multi EG:", type(eg).__name__, len(eg.exceptions), sorted((type(e).__name__, str(e)) for e in eg.exceptions))

async def sec11_taskgroup_base_nested():
    section(11, "TaskGroup BaseException & nested TaskGroups")
    class CustomBase(BaseException): pass
    class CustomKI(KeyboardInterrupt): pass
    async def raise_exc(e): await asyncio.sleep(0); raise e
    try:
        async with asyncio.TaskGroup() as tg:
            tg.create_task(raise_exc(CustomBase("cb")))
    except BaseExceptionGroup as eg:
        print("custom Base:", type(eg).__name__, isinstance(eg, ExceptionGroup), [(type(e).__name__, str(e)) for e in eg.exceptions])
    started, child_c = asyncio.Event(), [False]
    try:
        async with asyncio.TaskGroup() as tg:
            tg.create_task(wait_cancel(started, child_c))
            await started.wait(); raise CustomKI("fatal")
    except CustomKI as e:
        print("CustomKI direct:", type(e).__name__, str(e), child_c[0])
    outer_ready, outer_c = asyncio.Event(), [False]
    async def inner_runner():
        await outer_ready.wait()
        async with asyncio.TaskGroup() as inner:
            inner.create_task(raise_exc(RuntimeError("deep_fail")))
    try:
        async with asyncio.TaskGroup() as outer:
            outer.create_task(wait_cancel(outer_ready, outer_c))
            outer.create_task(inner_runner())
    except* RuntimeError as eg:
        sub = eg.exceptions[0]
        print("nested TG:", type(eg).__name__, type(sub).__name__, [str(e) for e in sub.exceptions], outer_c[0])

async def sec12_taskgroup_cancel():
    section(12, "TaskGroup CancelledError vs sibling cancel")
    s, sib_done = asyncio.Event(), False
    async def ok_sibling():
        nonlocal sib_done
        await s.wait(); await asyncio.sleep(0); sib_done = True; return "ok"
    async with asyncio.TaskGroup() as tg:
        tc, tok = tg.create_task(wait_cancel(s)), tg.create_task(ok_sibling())
        await s.wait(); tc.cancel()
    print("single child cancel:", tc.cancelled(), tok.result(), sib_done)
    ready = asyncio.Event()
    async def tg_parent(exc=None):
        async with asyncio.TaskGroup() as tg:
            tg.create_task(wait_cancel(ready, None, exc))
    pt = asyncio.create_task(tg_parent())
    await ready.wait(); pt.cancel()
    await expect_async("ext cancel", pt)
    print("ext cancel cancelled:", pt.cancelled())
    ready.clear()
    pt2 = asyncio.create_task(tg_parent(ValueError("cleanup_err")))
    await ready.wait(); pt2.cancel()
    try: await pt2
    except ExceptionGroup as eg: print("ext cancel + child err:", type(eg).__name__, [str(e) for e in eg.exceptions])

async def sec13_timeout_core():
    section(13, "asyncio.timeout & timeout_at")
    loop = asyncio.get_running_loop()
    try:
        async with asyncio.timeout(0) as cm0: await asyncio.sleep(0)
    except TimeoutError as e:
        print("timeout(0):", type(e).__name__, type(e.__cause__).__name__, cm0.expired(), repr(cm0))
    async with asyncio.timeout(None) as cm_none:
        print("timeout(None):", cm_none.when(), cm_none.expired(), repr(cm_none))
        await asyncio.sleep(0)
    print("timeout(None) after:", cm_none.expired(), repr(cm_none))
    wf, wi = float(int(loop.time()) + 10000), int(loop.time()) + 10000
    async with asyncio.timeout_at(wf) as cm_wf:
        print("whole float:", type(cm_wf.when()).__name__, repr(cm_wf).replace(str(wf), "WF"))
    async with asyncio.timeout_at(wi) as cm_wi:
        print("int when:", type(cm_wi.when()).__name__, repr(cm_wi).replace(str(wi), "WI"))
    async with asyncio.timeout(1000) as cm_dis:
        cm_dis.reschedule(None)
        print("reschedule(None):", cm_dis.when(), cm_dis.expired(), repr(cm_dis))
        await asyncio.sleep(0)
    try:
        async with asyncio.timeout(None) as cm_imm:
            cm_imm.reschedule(loop.time() - 1); await asyncio.sleep(0)
    except TimeoutError:
        print("reschedule past:", cm_imm.expired(), repr(cm_imm))
    cm_err = asyncio.timeout_at(None)
    print("created repr:", repr(cm_err))
    expect_sync("reschedule before", lambda: cm_err.reschedule(None))
    async with cm_err: pass
    expect_sync("reschedule finish", lambda: cm_err.reschedule(None))
    expect_sync("reschedule expired", lambda: cm_imm.reschedule(None))
    await expect_async("re-enter", cm_err.__aenter__())

async def sec14_timeout_cancel_nested():
    section(14, "timeout cancellation, uncancel, nested, TaskGroup")
    loop, task = asyncio.get_running_loop(), asyncio.current_task()
    ready, saw = asyncio.Event(), {}
    async def ext_target():
        async with asyncio.timeout(1000) as cm:
            saw["cm"] = cm; await wait_cancel(ready)
    t = asyncio.create_task(ext_target())
    await ready.wait(); t.cancel()
    await expect_async("ext cancel in timeout", t)
    print("ext cancel expired:", t.cancelled(), saw["cm"].expired())
    try:
        async with asyncio.timeout(0) as cm_c:
            try: await asyncio.sleep(0)
            except asyncio.CancelledError:
                print("during expiry:", task.cancelling(), cm_c.expired()); raise
    except TimeoutError:
        print("after expiry:", task.cancelling(), cm_c.expired())
    async with asyncio.timeout(0) as cm_sup:
        try: await asyncio.sleep(0)
        except asyncio.CancelledError: pass
    print("suppressed CE:", task.cancelling(), cm_sup.expired(), repr(cm_sup))
    ready2 = asyncio.Event()
    async def both():
        async with asyncio.timeout(None) as cm:
            cm.reschedule(loop.time() - 1); await wait_cancel(ready2)
    t2 = asyncio.create_task(both())
    await ready2.wait(); t2.cancel()
    await expect_async("timeout + ext cancel", t2)
    print("both cancelled:", t2.cancelled())
    try:
        async with asyncio.timeout(None) as outer:
            async with asyncio.timeout(1000) as inner:
                outer.reschedule(loop.time() - 1); await asyncio.Future()
    except TimeoutError:
        print("nested outer:", outer.expired(), inner.expired())
    async with asyncio.timeout(1000) as outer2:
        try:
            async with asyncio.timeout(0) as inner2: await asyncio.sleep(0)
        except TimeoutError:
            print("nested inner:", outer2.expired(), inner2.expired())
    print("outer2 ok:", outer2.expired())
    tg_c, tg_ready = [False], asyncio.Event()
    try:
        async with asyncio.timeout(None) as cm_tg:
            async with asyncio.TaskGroup() as tg:
                tg.create_task(wait_cancel(tg_ready, tg_c))
                await tg_ready.wait(); cm_tg.reschedule(loop.time() - 1); await asyncio.Future()
    except TimeoutError:
        print("timeout + TaskGroup:", cm_tg.expired(), tg_c[0], task.cancelling())

asyncio.run(sec1_anext_asend())
asyncio.run(sec2_athrow_aclose())
asyncio.run(sec3_introspection())
sec4_manual_hooks()
sec5_shutdown_asyncgens()
sec6_contextvars_core()
sec7_context_run_mapping()
asyncio.run(sec8_contextvars_async())
asyncio.run(sec9_taskgroup_normal())
asyncio.run(sec10_taskgroup_errors())
asyncio.run(sec11_taskgroup_base_nested())
asyncio.run(sec12_taskgroup_cancel())
asyncio.run(sec13_timeout_core())
asyncio.run(sec14_timeout_cancel_nested())
