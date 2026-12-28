# all_tasks() registry accuracy with many tasks (live-task registry is O(1)).
import asyncio

N = 5000


async def work(gate):
    await gate.wait()
    return 1


async def main():
    gate = asyncio.Event()
    tasks = [asyncio.ensure_future(work(gate)) for _ in range(N)]
    await asyncio.sleep(0)
    live = asyncio.all_tasks()
    print(len(live), all(t in live for t in tasks), asyncio.current_task() in live)

    gate.set()
    results = await asyncio.gather(*tasks)
    print(sum(results), len(asyncio.all_tasks()))

    # cancelled and orphaned-then-finished tasks are removed as well
    gate2 = asyncio.Event()
    more = [asyncio.ensure_future(work(gate2)) for _ in range(100)]
    await asyncio.sleep(0)
    for t in more[:50]:
        t.cancel()
    await asyncio.sleep(0)
    print(len(asyncio.all_tasks()) - 1)
    gate2.set()
    await asyncio.gather(*more, return_exceptions=True)
    print(len(asyncio.all_tasks()))


asyncio.run(main())
