# Parity fixture for the native `queue` / `_queue` modules (issue #3556).
#
# Everything printed here is deterministic: blocking calls are only used with
# a partner thread that is guaranteed to unblock them, and timeouts only with
# outcomes that do not depend on scheduling.

import queue
import _queue
import threading
import types
from queue import Empty, Full, LifoQueue, PriorityQueue, Queue, SimpleQueue


def catch(fn):
    try:
        result = fn()
    except BaseException as exc:
        return (type(exc).__name__, str(exc))
    return ("OK", result)


# ── 1. Module metadata ─────────────────────────────────────────────────────────

print("all:", queue.__all__)
print("doc:", queue.__doc__)
print("Empty is _queue.Empty:", Empty is _queue.Empty)
print("SimpleQueue is _queue.SimpleQueue:", SimpleQueue is _queue.SimpleQueue)
print("modules:", Empty.__module__, Full.__module__, SimpleQueue.__module__)
print("module of Queue family:", Queue.__module__, LifoQueue.__module__, PriorityQueue.__module__)
print("_PySimpleQueue module:", queue._PySimpleQueue.__module__)
print("exception mro:", [c.__name__ for c in Empty.__mro__], [c.__name__ for c in Full.__mro__])
print("Empty/Full unrelated:", issubclass(Empty, Full), issubclass(Full, Empty))
print("exception docs:", Empty.__doc__, "|", Full.__doc__)
print("class docs:", Queue.__doc__, "|", LifoQueue.__doc__, "|", SimpleQueue.__doc__)
print("PriorityQueue bases:", PriorityQueue.__bases__, LifoQueue.__bases__)
print("imports:", queue.threading is threading, queue.types is types)
print(
    "names:",
    sorted(n for n in dir(queue) if not n.startswith("__")),
)
print("_queue names:", sorted(n for n in dir(_queue) if not n.startswith("__")))
print("Queue.put doc:", Queue.put.__doc__.splitlines()[0])
print("Queue.task_done doc:", Queue.task_done.__doc__.splitlines()[0])
print("SimpleQueue.get doc:", SimpleQueue.get.__doc__.splitlines()[0])
print("SimpleQueue.qsize doc:", SimpleQueue.qsize.__doc__)
print("Queue.put qualname:", Queue.put.__qualname__, Queue.__init__.__qualname__)
print("SimpleQueue.put qualname:", SimpleQueue.put.__qualname__)

# ── 2. Generic aliases ─────────────────────────────────────────────────────────

for cls, arg in (
    (Queue, int),
    (LifoQueue, str),
    (PriorityQueue, tuple),
    (SimpleQueue, bytes),
    (queue._PySimpleQueue, float),
):
    alias = cls[arg]
    assert type(alias) is types.GenericAlias
    assert alias.__origin__ is cls
    assert alias.__args__ == (arg,)
    print("alias:", alias)
print("Queue[int, str]:", Queue[int, str])
print("alias call:", type(Queue[int]()).__name__, type(SimpleQueue[int]()).__name__)
print("SimpleQueue.__class_getitem__():", catch(lambda: SimpleQueue.__class_getitem__()))

# ── 3. Queue: construction and attributes ──────────────────────────────────────

q = Queue()
print("defaults:", q.maxsize, q.unfinished_tasks, type(q.queue).__name__)
print(
    "lock types:",
    type(q.mutex).__name__,
    type(q.not_empty).__name__,
    type(q.not_full).__name__,
    type(q.all_tasks_done).__name__,
)
print(
    "shared mutex:",
    q.not_empty._lock is q.mutex,
    q.not_full._lock is q.mutex,
    q.all_tasks_done._lock is q.mutex,
)
print("distinct conditions:", len({id(q.not_empty), id(q.not_full), id(q.all_tasks_done)}))
print("instance dict:", sorted(vars(q)))
print("maxsize kw:", Queue(maxsize=3).maxsize, Queue(-4).maxsize)
print("ctor errors:", catch(lambda: Queue(1, 2)), catch(lambda: Queue(foo=1)))

# ── 4. Queue: FIFO, bounds and error handling ──────────────────────────────────

for i in range(5):
    q.put(i)
print("unbounded:", q.qsize(), q.empty(), q.full(), q.unfinished_tasks)
print("order:", [q.get() for _ in range(5)], q.qsize(), q.empty())
print("get on empty:", catch(q.get_nowait), catch(lambda: q.get(False)), catch(lambda: q.get(block=False)))
print("get timeout 0:", catch(lambda: q.get(timeout=0)), catch(lambda: q.get(True, 0)))
print("get timeout small:", catch(lambda: q.get(timeout=0.01)), catch(lambda: q.get(True, 0.01)))
print("get timeout neg:", catch(lambda: q.get(timeout=-1)), catch(lambda: q.get(True, -0.5)))
print("get block=False ignores timeout:", catch(lambda: q.get(False, -1)))
print("get timeout type:", catch(lambda: q.get(timeout="x")))
print("get args:", catch(lambda: q.get(1, 2, 3)), catch(lambda: q.get(bogus=1)))

b = Queue(2)
b.put("a")
print("bounded 1/2:", b.qsize(), b.empty(), b.full())
b.put_nowait("b")
print("bounded 2/2:", b.qsize(), b.empty(), b.full())
print("put on full:", catch(lambda: b.put_nowait("c")), catch(lambda: b.put("c", False)))
print("put timeout:", catch(lambda: b.put("c", timeout=0)), catch(lambda: b.put("c", True, 0.01)))
print("put timeout neg:", catch(lambda: b.put("c", timeout=-1)))
print("put block=False ignores timeout:", catch(lambda: b.put("c", False, -1)))
print("put timeout type:", catch(lambda: b.put("c", timeout="x")))
print("put args:", catch(lambda: b.put()), catch(lambda: b.put(1, 2, 3, 4)), catch(lambda: b.put_nowait()))
print("after failed puts:", b.qsize(), b.unfinished_tasks, list(b.queue))
print("get frees a slot:", b.get(), b.full(), b.qsize())
b.put("c")
print("bounded order:", [b.get(), b.get()], b.empty())

u = Queue(0)
for i in range(20):
    u.put(i)
print("maxsize 0 is unbounded:", u.qsize(), u.full())
n = Queue(-1)
for i in range(20):
    n.put(i)
print("maxsize <0 is unbounded:", n.qsize(), n.full())
print("timeout ignored when unbounded:", catch(lambda: u.put(1, timeout=-1)))
f = Queue(1)
print("full() of empty bounded:", f.full())
f.put(1)
print("full() of full bounded:", f.full())
fl = Queue(maxsize=1.5)
fl.put(1)
print("float maxsize:", fl.full(), catch(lambda: fl.put_nowait(2)))

# ── 5. task_done() / join() ────────────────────────────────────────────────────

t = Queue()
t.join()
print("join on empty queue returns")
t.put("x")
t.put("y")
print("unfinished:", t.unfinished_tasks)
t.get()
t.task_done()
print("after one done:", t.unfinished_tasks)
t.get()
t.task_done()
print("after two done:", t.unfinished_tasks)
t.join()
print("task_done too many:", catch(t.task_done))
print("unfinished stays 0:", t.unfinished_tasks)
t.put(1)
t.get()
print("get without task_done keeps task:", t.unfinished_tasks)
t.task_done()
print("task_done args:", catch(lambda: t.task_done(1)))

# join() blocks until every task is done (deterministic: the worker only
# signals task_done after the main thread observed the pending state).
j = Queue()
for i in range(3):
    j.put(i)
log = []
go = threading.Event()


def worker():
    go.wait()
    while True:
        try:
            item = j.get_nowait()
        except Empty:
            break
        log.append(item)
        j.task_done()


w = threading.Thread(target=worker)
w.start()
print("pending before join:", j.unfinished_tasks)
go.set()
j.join()
w.join()
print("joined:", log, j.unfinished_tasks)

# ── 6. LifoQueue ───────────────────────────────────────────────────────────────

lq = LifoQueue(maxsize=3)
for item in "abc":
    lq.put(item)
print("lifo full:", lq.full(), lq.qsize(), catch(lambda: lq.put_nowait("d")))
print("lifo storage:", type(lq.queue).__name__, lq.queue)
print("lifo order:", [lq.get() for _ in range(3)], lq.empty())
print("lifo empty:", catch(lq.get_nowait), catch(lambda: lq.get(timeout=0.01)))
print("lifo alias:", LifoQueue[str])
print("lifo unfinished:", lq.unfinished_tasks)

# ── 7. PriorityQueue ───────────────────────────────────────────────────────────

pq = PriorityQueue(maxsize=5)
for item in [(3, "low"), (1, "high"), (2, "mid"), (1, "alpha"), (5, "last")]:
    pq.put(item)
print("pq full:", pq.full(), pq.qsize(), catch(lambda: pq.put_nowait((0, "zero"))))
print("pq storage:", type(pq.queue).__name__, pq.queue[0])
print("pq order:", [pq.get() for _ in range(5)], pq.empty())
print("pq empty:", catch(pq.get_nowait), catch(lambda: pq.get(timeout=0.01)))
ints = PriorityQueue()
for v in [5, 3, 9, 1, 7, 3]:
    ints.put(v)
print("pq ints:", [ints.get() for _ in range(6)])
print("pq mixed types:", catch(lambda: (ints.put(1), ints.put("a"))))
print("pq alias:", PriorityQueue[tuple])


class Job:
    def __init__(self, prio, name):
        self.prio, self.name = prio, name

    def __lt__(self, other):
        return self.prio < other.prio


jobs = PriorityQueue()
for p, name in [(2, "b"), (1, "a"), (3, "c")]:
    jobs.put(Job(p, name))
print("pq custom __lt__:", [jobs.get().name for _ in range(3)])

# ── 8. Subclasses overriding the storage hooks ─────────────────────────────────


class UniqueQueue(Queue):
    """A queue that drops duplicates (set-based storage)."""

    def _init(self, maxsize):
        self.queue = set()
        self.dropped = 0

    def _qsize(self):
        return len(self.queue)

    def _put(self, item):
        if item in self.queue:
            self.dropped += 1
            return
        self.queue.add(item)

    def _get(self):
        return self.queue.pop()


uq = UniqueQueue(maxsize=3)
for item in (1, 2, 2, 3):
    uq.put(item)
print("unique:", uq.qsize(), uq.dropped, uq.full(), sorted(uq.queue))
print("unique dup when full:", catch(lambda: uq.put_nowait(1)), uq.dropped, uq.unfinished_tasks)
print("unique unfinished:", uq.unfinished_tasks)
print("unique full:", catch(lambda: uq.put_nowait(9)))
print("unique drain:", sorted(uq.get() for _ in range(3)), uq.empty())
print("unique empty:", catch(uq.get_nowait))
print("unique alias:", UniqueQueue[int])
print("hook defaults:", type(UniqueQueue.__mro__[1]).__name__, UniqueQueue.__mro__[1] is Queue)


class TracingQueue(Queue):
    def __init__(self, maxsize=0):
        self.calls = []
        super().__init__(maxsize)

    def _init(self, maxsize):
        self.calls.append(("_init", maxsize))
        super()._init(maxsize)

    def _qsize(self):
        self.calls.append("_qsize")
        return super()._qsize()

    def _put(self, item):
        self.calls.append(("_put", item))
        super()._put(item)

    def _get(self):
        self.calls.append("_get")
        return super()._get()


tr = TracingQueue(2)
tr.put("p")
tr.put("q")
print("trace put:", tr.calls)
tr.calls.clear()
print("trace get:", tr.get(), tr.calls)
tr.calls.clear()
print("trace nowait:", tr.get_nowait(), catch(tr.get_nowait), tr.calls)
tr.calls.clear()
print("trace empty/full/qsize:", tr.empty(), tr.full(), tr.qsize(), tr.calls)


class Unbounded(Queue):
    def put(self, item, block=True, timeout=None):
        return ("put-called", item, block, timeout)

    def get(self, block=True, timeout=None):
        return ("get-called", block, timeout)


ub = Unbounded()
print("put_nowait dispatch:", ub.put_nowait(5))
print("get_nowait dispatch:", ub.get_nowait())

# ── 9. SimpleQueue ─────────────────────────────────────────────────────────────

s = SimpleQueue()
print("sq init:", s.qsize(), s.empty(), type(s).__name__)
for item in ("first", "second", "third"):
    s.put(item)
print("sq size:", s.qsize(), s.empty())
print("sq order:", [s.get(), s.get_nowait(), s.get(block=False)], s.qsize(), s.empty())
print("sq empty:", catch(s.get_nowait), catch(lambda: s.get(False)), catch(lambda: s.get(block=False)))
print("sq get timeout 0:", catch(lambda: s.get(timeout=0)), catch(lambda: s.get(True, 0)))
print("sq get timeout small:", catch(lambda: s.get(timeout=0.01)))
print("sq get timeout neg:", catch(lambda: s.get(timeout=-1)), catch(lambda: s.get(True, -0.5)))
print("sq get block=False ignores timeout:", catch(lambda: s.get(False, -1)))
print("sq get timeout type:", catch(lambda: s.get(timeout="x")))
print("sq get timeout nan:", catch(lambda: s.get(timeout=float("nan"))))
print("sq get timeout huge:", catch(lambda: s.get(timeout=10**30)))
s.put(1, block=False)
s.put(2, True, 5)
s.put(3, timeout=-1)
s.put_nowait(4)
print("sq put variants:", s.qsize(), [s.get() for _ in range(4)])
print("sq put kw item:", catch(lambda: s.put(item=7)), s.get())
print("sq put errors:", catch(lambda: s.put()), catch(lambda: s.put(1, 2, 3, 4)))
print("sq put bad kw:", catch(lambda: s.put(1, foo=2)), catch(lambda: s.put(1, item=2)))
print("sq nowait errors:", catch(lambda: s.put_nowait()), catch(lambda: s.put_nowait(1, 2)), catch(lambda: s.get_nowait(1)))
print("sq get errors:", catch(lambda: s.get(1, 2, 3)), catch(lambda: s.get(bar=1)))
print("sq noargs:", catch(lambda: s.qsize(1)), catch(lambda: s.empty(1)))
print("sq ctor:", catch(lambda: SimpleQueue(1)), catch(lambda: SimpleQueue(a=1)))
print("sq unbound:", catch(lambda: SimpleQueue.qsize(object())))
print("sq items stay objects:", s.put(None), s.get(), s.empty())
marker = object()
s.put(marker)
print("sq identity:", s.get() is marker)
print("sq alias:", SimpleQueue[int])


class SubSimple(SimpleQueue):
    def __init__(self, *args):
        self.args = args

    def put(self, item, block=True, timeout=None):
        super().put(("wrapped", item), block, timeout)


ss = SubSimple(1, 2)
ss.put("x")
print("sq subclass:", ss.args, ss.get(), ss.qsize(), vars(ss))


class NoInit(SimpleQueue):
    pass


ni = NoInit()
ni.put(1)
print("sq subclass without __init__:", ni.get(), catch(lambda: NoInit(1)))

# ── 10. _PySimpleQueue (the pure-Python fallback) ──────────────────────────────

ps = queue._PySimpleQueue()
print("py sq init:", ps.qsize(), ps.empty(), sorted(vars(ps)))
ps.put(1)
ps.put(2, block=False)
ps.put_nowait(3)
print("py sq:", ps.qsize(), ps.empty(), [ps.get(), ps.get_nowait(), ps.get(block=False)])
print("py sq empty:", catch(ps.get_nowait), catch(lambda: ps.get(timeout=0.01)))
print("py sq neg:", catch(lambda: ps.get(timeout=-1)))
print("py sq docs:", queue._PySimpleQueue.__doc__.splitlines()[0])

# ── 11. Threads ────────────────────────────────────────────────────────────────

# A blocked get() is woken by a later put().
for make in (Queue, LifoQueue, PriorityQueue, SimpleQueue):
    wq = make()
    got = []
    started = threading.Event()

    def getter():
        started.set()
        got.append(wq.get())

    th = threading.Thread(target=getter)
    th.start()
    started.wait()
    wq.put(42)
    th.join()
    print("wake getter:", make.__name__, got, wq.qsize())

# A blocked put() on a full queue is woken by a later get().
for make in (Queue, LifoQueue, PriorityQueue):
    fq = make(1)
    fq.put(1)
    done = threading.Event()
    started = threading.Event()

    def putter():
        started.set()
        fq.put(2)
        done.set()

    th = threading.Thread(target=putter)
    th.start()
    started.wait()
    first = fq.get()
    th.join()
    print("wake putter:", make.__name__, first, done.is_set(), fq.qsize(), fq.get())

# Bounded producer/consumer pipeline with task_done()/join().
pipe = Queue(maxsize=3)
results = []
results_lock = threading.Lock()
SENTINEL = object()
PRODUCERS, ITEMS, CONSUMERS = 3, 40, 4


def producer(pid):
    for i in range(ITEMS):
        pipe.put((pid, i))


def consumer():
    while True:
        item = pipe.get()
        try:
            if item is SENTINEL:
                return
            with results_lock:
                results.append(item)
        finally:
            pipe.task_done()


consumers = [threading.Thread(target=consumer) for _ in range(CONSUMERS)]
producers = [threading.Thread(target=producer, args=(p,)) for p in range(PRODUCERS)]
for th in consumers + producers:
    th.start()
for th in producers:
    th.join()
pipe.join()
for _ in consumers:
    pipe.put(SENTINEL)
for th in consumers:
    th.join()
pipe.join()
per_producer = {p: [i for (pid, i) in results if pid == p] for p in range(PRODUCERS)}
print("pipeline total:", len(results), pipe.unfinished_tasks, pipe.qsize())
print("pipeline per-producer order kept:", all(v == sorted(v) for v in per_producer.values()))
print("pipeline complete:", sorted(results) == [(p, i) for p in range(PRODUCERS) for i in range(ITEMS)])

# SimpleQueue with several producers and consumers.
sq = SimpleQueue()
collected = []
collected_lock = threading.Lock()
TOTAL = 4 * 25


def sq_producer(pid):
    for i in range(25):
        sq.put((pid, i))


def sq_consumer(count):
    for _ in range(count):
        item = sq.get()
        with collected_lock:
            collected.append(item)


cons = [threading.Thread(target=sq_consumer, args=(TOTAL // 2,)) for _ in range(2)]
prods = [threading.Thread(target=sq_producer, args=(p,)) for p in range(4)]
for th in cons + prods:
    th.start()
for th in prods + cons:
    th.join()
print("sq threads:", len(collected), sorted(collected) == [(p, i) for p in range(4) for i in range(25)], sq.qsize(), sq.empty())

# A timed get() on SimpleQueue / Queue that gets an item in time.
for make in (Queue, SimpleQueue):
    tq = make()
    out = []
    ready = threading.Event()

    def timed_getter():
        ready.set()
        out.append(tq.get(timeout=30))

    th = threading.Thread(target=timed_getter)
    th.start()
    ready.wait()
    tq.put("in time")
    th.join()
    print("timed get:", make.__name__, out)

# The same item is delivered to exactly one of several blocked getters.
many = SimpleQueue()
taken = []
taken_lock = threading.Lock()


def one_of_many():
    item = many.get()
    with taken_lock:
        taken.append(item)


ths = [threading.Thread(target=one_of_many) for _ in range(5)]
for th in ths:
    th.start()
for i in range(5):
    many.put(i)
for th in ths:
    th.join()
print("blocked getters:", sorted(taken), many.qsize())

print("done")
