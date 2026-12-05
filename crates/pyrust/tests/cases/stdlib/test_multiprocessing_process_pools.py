# Parity fixture for process pools: `multiprocessing.Pool` and
# `concurrent.futures.ProcessPoolExecutor` (issue #3846).
#
# Covers builtin and user functions, worker exceptions, initializer /
# initargs, maxtasksperchild, terminate() during a running task, and worker
# output written to the shared stdout (it used to corrupt pyrust's frame
# channel: the parent hung while allocating gigabytes).
#
# Every print is flushed: on Linux CPython forks pool workers, and a line still
# sitting in the parent's stdout buffer would be written again by the child.

import multiprocessing as mp
import os
import sys
import time
from concurrent.futures import ProcessPoolExecutor

_OFFSET = 0


def set_offset(value):
    global _OFFSET
    _OFFSET = value


def add_offset(x):
    return x + _OFFSET


def square(x):
    return x * x


def add(a, b, scale=1):
    return (a + b) * scale


def inverse(x):
    return 100 // x


def check_positive(x):
    if x < 0:
        raise ValueError(f"negative: {x}")
    return x


def worker_pid(_x):
    return os.getpid()


def sleep_then_return(seconds):
    time.sleep(seconds)
    return seconds


def chatty(x):
    print(f"worker print {x}", flush=True)
    print(f"worker dunder {x}", file=sys.__stdout__, flush=True)
    return -x


def show(*args):
    print(*args, flush=True)


def pool_section():
    with mp.Pool(processes=2) as pool:
        show("map abs:", pool.map(abs, [-1, -2, -3]))
        show("map len:", pool.map(len, ["", "a", "bb", "ccc"], chunksize=2))
        show("starmap pow:", pool.starmap(pow, [(2, 3), (3, 2), (5, 0)]))
        show("apply pow:", pool.apply(pow, (2, 10)))
        show("apply kwds:", pool.apply(add, (3, 4), {"scale": 5}))
        show("map square:", pool.map(square, range(8)))

        ar = pool.apply_async(square, (12,))
        ar.wait(timeout=30)
        show("apply_async:", ar.ready(), ar.get(timeout=30), ar.successful())

        mr = pool.map_async(square, [4, 5])
        show("map_async:", mr.get(timeout=30), mr.successful())
        smr = pool.starmap_async(add, [(1, 1), (2, 2)])
        show("starmap_async:", smr.get(timeout=30))

        show("imap:", list(pool.imap(square, [1, 2, 3])))
        show("imap_unordered:", sorted(pool.imap_unordered(square, [1, 2, 3])))
        it = pool.imap(inverse, [50, 0, 25])
        show("imap next:", it.next(timeout=30))
        try:
            it.next(timeout=30)
        except ZeroDivisionError as exc:
            show("imap error:", type(exc).__name__, exc)
        show("imap after error:", it.next(timeout=30))

        try:
            pool.map(inverse, [1, 0, 2])
        except ZeroDivisionError as exc:
            show("map error:", type(exc).__name__, exc)
        try:
            pool.apply(check_positive, (-7,))
        except ValueError as exc:
            show("apply error:", type(exc).__name__, exc)
        bad = pool.apply_async(check_positive, (-1,))
        bad.wait(timeout=30)
        show("apply_async error:", bad.ready(), bad.successful())

        child = pool.apply(worker_pid, (0,))
        show("pid differs:", isinstance(child, int) and child != os.getpid())

    pool = mp.Pool(2, initializer=set_offset, initargs=(100,))
    show("initializer:", pool.map(add_offset, [1, 2, 3]))
    pool.close()
    pool.join()

    pool = mp.Pool(1, maxtasksperchild=1)
    pids = pool.map(worker_pid, range(3), chunksize=1)
    pool.close()
    pool.join()
    show("maxtasksperchild workers:", len(set(pids)))

    pool = mp.Pool(1)
    running = pool.apply_async(sleep_then_return, (60,))
    time.sleep(0.2)
    started = time.monotonic()
    pool.terminate()
    pool.join()
    show("terminate returns promptly:", time.monotonic() - started < 20, running.ready())

    try:
        pool.apply(square, (1,))
    except ValueError as exc:
        show("after terminate:", type(exc).__name__, exc)


def executor_section():
    with ProcessPoolExecutor(max_workers=2) as ex:
        show("ppe map abs:", list(ex.map(abs, [-4, -5])))
        show("ppe map pow:", list(ex.map(pow, [2, 3], [5, 2])))
        show("ppe map chunksize:", list(ex.map(square, range(7), chunksize=3)))
        show("ppe map timeout:", list(ex.map(square, [9], timeout=60)))

        fut = ex.submit(add, 1, 2, scale=10)
        show("ppe submit:", fut.result(timeout=60), fut.done(), fut.exception())

        bad = ex.submit(inverse, 0)
        exc = bad.exception(timeout=60)
        show("ppe exception():", type(exc).__name__, exc, bad.done())
        try:
            bad.result()
        except ZeroDivisionError as err:
            show("ppe result() raises:", type(err).__name__, err)
        try:
            list(ex.map(check_positive, [1, -2, 3]))
        except ValueError as err:
            show("ppe map error:", type(err).__name__, err)

        show("ppe pid differs:", ex.submit(worker_pid, 0).result(timeout=60) != os.getpid())

    try:
        ex.submit(square, 2)
    except RuntimeError as err:
        show("ppe after shutdown:", err)

    ex = ProcessPoolExecutor(max_workers=2, initializer=set_offset, initargs=(7,))
    futures = [ex.submit(add_offset, n) for n in range(3)]
    show("ppe initializer:", [f.result(timeout=60) for f in futures])
    ex.shutdown(wait=True, cancel_futures=False)
    show("ppe shutdown done:", all(f.done() for f in futures))

    # max_tasks_per_child needs a non-fork context on Linux (CPython 3.12).
    spawn = mp.get_context("spawn")
    with ProcessPoolExecutor(max_workers=1, mp_context=spawn, max_tasks_per_child=1) as ex:
        pids = [ex.submit(worker_pid, n).result(timeout=60) for n in range(3)]
    show("ppe max_tasks_per_child workers:", len(set(pids)))


def worker_output_section():
    # Worker output reaches the parent's stdout; it must not disturb the
    # pool's own result channel.
    with mp.Pool(1) as pool:
        show("pool chatty:", pool.map(chatty, [1, 2]))
    with ProcessPoolExecutor(max_workers=1) as ex:
        show("ppe chatty:", list(ex.map(chatty, [3])))


if __name__ == "__main__":
    started = time.monotonic()
    pool_section()
    executor_section()
    worker_output_section()
    show("finished in time:", time.monotonic() - started < 90)
    show("process_pools_ok")
