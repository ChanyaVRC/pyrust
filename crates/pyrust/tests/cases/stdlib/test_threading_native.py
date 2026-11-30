# CPython 3.12.3 parity fixture for the native `threading` port (issue #3555).
#
# Every cross-thread scenario is ordered with Events / Barriers: timeouts
# that are expected to expire are short and nobody can satisfy them, and
# waits that must succeed use long timeouts, so results never depend on
# scheduling.  Results are printed from the main thread only.

import _thread
import io
import sys
import threading
import time
import warnings
import weakref


def catch(fn, *args, **kwargs):
    try:
        return ("OK", fn(*args, **kwargs))
    except BaseException as exc:
        return (type(exc).__name__, str(exc))


def deprecations(fn):
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        result = fn()
    return result, [(w.category.__name__, str(w.message)) for w in caught]


def no_addr(text):
    return text.split(" at 0x")[0]


def no_ident(text, *idents):
    for ident in idents:
        if ident is not None:
            text = text.replace(str(ident), "ID")
    return text


LONG = 10.0


# ── 1. Module surface ─────────────────────────────────────────────────────────

print("__all__:", threading.__all__)
print("TIMEOUT_MAX:", type(threading.TIMEOUT_MAX).__name__, threading.TIMEOUT_MAX > 1e6)
print("ThreadError:", threading.ThreadError is RuntimeError, _thread.error is RuntimeError)
print("Lock factory:", threading.Lock is threading._allocate_lock, threading.Lock is _thread.allocate_lock)
print("RLock types:", threading._CRLock is _thread.RLock, threading._PyRLock is threading._RLock)
print("local type:", threading.local is _thread._local, threading.local.__name__, threading.local.__module__)
print("excepthook:", threading.excepthook is threading.__excepthook__, threading.excepthook is _thread._excepthook)
print("ExceptHookArgs:", threading.ExceptHookArgs is _thread._ExceptHookArgs, threading.ExceptHookArgs.__name__)
print("BrokenBarrierError:", threading.BrokenBarrierError.__mro__[1:3], threading.BrokenBarrierError.__module__)
for cls in (threading.Condition, threading.Semaphore, threading.BoundedSemaphore,
            threading.Event, threading.Barrier, threading.Thread, threading.Timer):
    print("class:", cls.__module__, cls.__qualname__, [b.__name__ for b in cls.__mro__])
print("lock type:", type(threading.Lock()).__module__, type(threading.Lock()).__qualname__)
print("hooks:", threading.gettrace(), threading.getprofile(), threading._trace_hook, threading._profile_hook)
print("registry:", type(threading._active).__name__, type(threading._limbo).__name__)

# ── 2. Lock ───────────────────────────────────────────────────────────────────

lk = threading.Lock()
print("lock repr:", no_addr(repr(lk)))
print("lock acquire:", lk.acquire(), lk.locked(), no_addr(repr(lk)))
print("lock busy:", lk.acquire(False), lk.acquire(True, 0), lk.acquire(timeout=0.01), lk.acquire(blocking=False))
print("lock aliases:", lk.locked_lock(), catch(lk.release_lock), lk.locked(), lk.acquire_lock(), lk.locked())
lk.release()
print("lock release unlocked:", catch(lk.release))
for args, kwargs in [
    ((False, 1), {}),
    ((True, -2), {}),
    ((True, -0.5), {}),
    ((True, "x"), {}),
    ((True, None), {}),
    ((True, float("nan")), {}),
    ((True, threading.TIMEOUT_MAX * 2), {}),
    ((True, 1e300), {}),
    ((True, 10**10), {}),
    ((True, 10**30), {}),
    ((1, 2, 3), {}),
    ((), {"foo": 1}),
    ((True,), {"blocking": False}),
    ((False,), {"timeout": -1}),
]:
    print("lock acquire args:", args, kwargs, catch(lk.acquire, *args, **kwargs))
    if lk.locked():
        lk.release()
print("lock locked() arg:", catch(lk.locked, 1))
print("lock setattr:", catch(setattr, lk, "x", 1))
print("lock new:", catch(type(lk)))
print("lock subclass:", catch(type, "Sub", (type(lk),), {}))
with lk as entered:
    print("lock with:", entered, lk.locked())
print("lock after with:", lk.locked())
try:
    with lk:
        raise KeyError("boom")
except KeyError:
    pass
print("lock after exc:", lk.locked())
print("lock exit args:", lk.acquire(), catch(lk.__exit__, 1, 2, 3), lk.locked())

# ── 3. RLock (C and Python versions) ──────────────────────────────────────────

for factory in (threading.RLock, threading._PyRLock):
    tag = factory.__name__
    r = factory()
    print(tag, "type:", type(r).__module__, type(r).__qualname__)
    print(tag, "repr:", no_addr(repr(r)))
    print(tag, "acquire:", r.acquire(), r.acquire(), r.acquire(False), r._is_owned(), r._recursion_count())
    print(tag, "repr held:", no_ident(no_addr(repr(r)), threading.get_ident()))
    state = r._release_save()
    print(tag, "release_save:", state[0], state[1] == threading.get_ident(), r._is_owned(), r._recursion_count())
    print(tag, "release_save again:", catch(r._release_save))
    r._acquire_restore(state)
    print(tag, "acquire_restore:", r._is_owned(), r._recursion_count())
    for _ in range(3):
        r.release()
    print(tag, "over-release:", catch(r.release))
    print(tag, "bad args:", catch(r.acquire, False, 1), catch(r.acquire, True, -2))
    with r as a1:
        with r as a2:
            print(tag, "with:", a1, a2, r._recursion_count())
    print(tag, "after with:", r._recursion_count(), catch(r.release))

print("RLock args ignored:", no_addr(repr(threading.RLock(1, x=2))))
r = threading.RLock()
print("RLock acquire_restore bad:", catch(r._acquire_restore, 5), catch(r._acquire_restore, (1,)))
print("RLock setattr:", catch(setattr, r, "x", 1))


class MyRLock(_thread.RLock):
    pass


mr = MyRLock()
print("RLock subclass:", no_addr(repr(mr)), mr.acquire(), mr._is_owned())
mr.release()

# Ownership across threads.
held = threading.RLock()
held.acquire()
cross = {}


def rlock_probe():
    cross["release"] = catch(held.release)
    cross["acquire"] = held.acquire(False)
    cross["owned"] = held._is_owned()
    cross["count"] = held._recursion_count()


t = threading.Thread(target=rlock_probe)
t.start()
t.join(LONG)
held.release()
print("RLock cross-thread:", sorted(cross.items()))

# ── 4. Lock across threads (blocking with the GIL released) ───────────────────

owner_has_lock = threading.Event()
owner_may_release = threading.Event()
shared_lock = threading.Lock()


def lock_owner():
    with shared_lock:
        owner_has_lock.set()
        owner_may_release.wait(LONG)


t = threading.Thread(target=lock_owner)
t.start()
owner_has_lock.wait(LONG)
blocked = shared_lock.acquire(timeout=0.02)
owner_may_release.set()
later = shared_lock.acquire(timeout=LONG)
shared_lock.release()
t.join(LONG)
print("lock cross-thread:", blocked, later, t.is_alive())

counter = {"n": 0}
count_lock = threading.Lock()


def bump(times):
    for _ in range(times):
        with count_lock:
            counter["n"] += 1


workers = [threading.Thread(target=bump, args=(250,)) for _ in range(4)]
for w in workers:
    w.start()
for w in workers:
    w.join(LONG)
print("lock contention:", counter["n"], [w.is_alive() for w in workers])

# ── 5. Condition ──────────────────────────────────────────────────────────────

c = threading.Condition()
print("cond repr:", no_addr(repr(c)).split(" object")[0])
print("cond vars:", sorted(vars(c)))
print("cond lock vars:", sorted(vars(threading.Condition(threading.Lock()))))
print("cond unacquired:", catch(c.wait, 0), catch(c.notify), catch(c.notify_all), catch(c.wait_for, lambda: True))
with c:
    print("cond wait timeouts:", c.wait(0), c.wait(-1), c.wait(0.01), c.wait_for(lambda: 0, 0.01))
    calls = []
    print("cond wait_for:", c.wait_for(lambda: calls.append(1) or len(calls) >= 2, 0.01), len(calls))
    c.notify(); c.notify(5); c.notify_all()
print("cond bad lock:", catch(threading.Condition, 1))
print("cond bad kw:", catch(threading.Condition, lock=None, x=1))
with c:
    print("cond notifyAll:", deprecations(c.notifyAll))

ready = threading.Condition()
state = {"go": False, "seen": []}
arrived = threading.Semaphore(0)


def cond_waiter(i):
    with ready:
        arrived.release()
        ok = ready.wait_for(lambda: state["go"], LONG)
        state["seen"].append((i, ok))


waiters = [threading.Thread(target=cond_waiter, args=(i,)) for i in range(3)]
for w in waiters:
    w.start()
for _ in waiters:
    arrived.acquire(timeout=LONG)
with ready:
    state["go"] = True
    ready.notify_all()
for w in waiters:
    w.join(LONG)
print("cond notify_all:", sorted(state["seen"]), [w.is_alive() for w in waiters])

# notify(n) wakes at most n waiters.
nc = threading.Condition()
woken = []
in_wait = threading.Semaphore(0)


def one_shot_waiter(i):
    with nc:
        in_wait.release()
        if nc.wait(LONG):
            woken.append(i)


ws = [threading.Thread(target=one_shot_waiter, args=(i,)) for i in range(3)]
for w in ws:
    w.start()
for _ in ws:
    in_wait.acquire(timeout=LONG)
with nc:
    print("cond waiters queued:", len(nc._waiters))
    nc.notify(2)
    print("cond waiters left:", len(nc._waiters))
while len(woken) < 2:
    time.sleep(0.001)
with nc:
    nc.notify()
for w in ws:
    w.join(LONG)
print("cond notify(n):", sorted(woken))


class TracingLock:
    def __init__(self):
        self.inner = threading.Lock()
        self.calls = []

    def acquire(self, *args):
        self.calls.append(("acquire",) + args)
        return self.inner.acquire(*args)

    def release(self):
        self.calls.append(("release",))
        self.inner.release()

    def __enter__(self):
        return self.acquire()

    def __exit__(self, *exc):
        self.release()


tl = TracingLock()
tc = threading.Condition(tl)
with tc:
    print("cond custom lock wait:", tc.wait(0.01))
print("cond custom lock calls:", tl.calls)
print("cond custom unowned:", catch(tc.notify))

# ── 6. Semaphore / BoundedSemaphore ───────────────────────────────────────────

print("sem bad init:", catch(threading.Semaphore, -1), catch(threading.Semaphore, "a"))
s = threading.Semaphore(2)
print("sem vars:", sorted(vars(s)), s._value, no_addr(repr(s)).split(" at")[0], repr(s).split(": ")[1])
print("sem acquire:", s.acquire(), s.acquire(blocking=False), s.acquire(blocking=False), s.acquire(timeout=0), s.acquire(timeout=0.01), s._value)
print("sem errors:", catch(s.acquire, False, 0.1), catch(s.release, 0), catch(s.release, "a"))
s.release(3)
print("sem release(n):", s._value)
with s as entered:
    print("sem with:", entered, s._value)
print("sem after with:", s._value)

b = threading.BoundedSemaphore(2)
print("bsem vars:", sorted(vars(b)), repr(b).split(": ")[1])
print("bsem over-release:", catch(b.release))
b.acquire(); b.acquire()
print("bsem over-release n:", catch(b.release, 3), b._value)
b.release(2)
print("bsem restored:", b._value, catch(b.release))

gate = threading.Semaphore(0)
gate_started = threading.Event()
gate_result = []


def gate_waiter():
    gate_started.set()
    gate_result.append(gate.acquire(timeout=LONG))


t = threading.Thread(target=gate_waiter)
t.start()
gate_started.wait(LONG)
gate.release()
t.join(LONG)
print("sem cross-thread:", gate_result, gate._value)

limit = threading.BoundedSemaphore(2)
peak = {"cur": 0, "max": 0}
peak_lock = threading.Lock()
both_inside = threading.Barrier(2)


def limited(i):
    with limit:
        with peak_lock:
            peak["cur"] += 1
            peak["max"] = max(peak["max"], peak["cur"])
        if i < 2:
            both_inside.wait(LONG)
        with peak_lock:
            peak["cur"] -= 1


ts = [threading.Thread(target=limited, args=(i,)) for i in range(5)]
for t in ts:
    t.start()
for t in ts:
    t.join(LONG)
print("bsem limit:", peak, limit._value)

# ── 7. Event ──────────────────────────────────────────────────────────────────

e = threading.Event()
print("event init:", sorted(vars(e)), e.is_set(), e.wait(0), e.wait(0.01), repr(e).split(": ")[1])
e.set()
print("event set:", e.is_set(), e.wait(), e.wait(0), repr(e).split(": ")[1])
print("event isSet:", deprecations(e.isSet))
e.clear()
print("event clear:", e.is_set(), e.wait(0.01))

flag = threading.Event()
flag_seen = []


def flag_waiter():
    flag_seen.append(flag.wait(LONG))


ts = [threading.Thread(target=flag_waiter) for _ in range(3)]
for t in ts:
    t.start()
flag.set()
for t in ts:
    t.join(LONG)
print("event cross-thread:", flag_seen)

# ── 8. Barrier ────────────────────────────────────────────────────────────────

ba = threading.Barrier(3)
print("barrier init:", sorted(vars(ba)), ba.parties, ba.n_waiting, ba.broken, repr(ba).split(": ")[1])
print("barrier zero parties:", repr(threading.Barrier(0)).split(": ")[1])

actions = []
bar = threading.Barrier(3, action=lambda: actions.append(threading.current_thread().name))
indices = []
index_lock = threading.Lock()


def bar_worker():
    first = bar.wait(LONG)
    second = bar.wait(LONG)
    with index_lock:
        indices.append((first, second))


ts = [threading.Thread(target=bar_worker, name=f"bar-{i}") for i in range(3)]
for t in ts:
    t.start()
for t in ts:
    t.join(LONG)
print("barrier cycles:", sorted(i for i, _ in indices), sorted(j for _, j in indices), len(actions), bar.broken, bar.n_waiting)

timed = threading.Barrier(2, timeout=0.01)
print("barrier timeout:", catch(timed.wait), timed.broken, repr(timed).split(": ")[1])
print("barrier broken wait:", catch(timed.wait))
timed.reset()
print("barrier reset:", timed.broken, timed.n_waiting)


def bad_action():
    raise ValueError("action failed")


failing = threading.Barrier(1, action=bad_action)
print("barrier action error:", catch(failing.wait), failing.broken)

for how in ("abort", "reset"):
    gate_bar = threading.Barrier(3)
    outcomes = []

    def stuck():
        outcomes.append(catch(gate_bar.wait, LONG)[0])

    ts = [threading.Thread(target=stuck) for _ in range(2)]
    for t in ts:
        t.start()
    while gate_bar.n_waiting < 2:
        time.sleep(0.001)
    getattr(gate_bar, how)()
    for t in ts:
        t.join(LONG)
    print("barrier", how + ":", sorted(outcomes), gate_bar.broken)

# ── 9. Thread ─────────────────────────────────────────────────────────────────

main = threading.main_thread()
print("main:", main.name, main.daemon, main.is_alive(), main.ident == threading.get_ident(), main.native_id == threading.get_native_id())
print("main repr:", no_ident(repr(main), main.ident))
print("main current:", threading.current_thread() is main, threading.currentThread is not None)
print("main join self:", catch(main.join))
print("main daemon set:", catch(setattr, main, "daemon", True))

collected = []
t = threading.Thread(target=lambda a, b=0: collected.append(a + b), args=(2,), kwargs={"b": 3})
print("thread vars:", sorted(vars(t)))
print("thread fresh:", t.name.startswith("Thread-"), t.name.endswith(" (<lambda>)"), t.ident, t.native_id, t.is_alive(), t.daemon)
print("thread repr initial:", repr(t).split(", ")[1])
print("thread join before start:", catch(t.join))
t.start()
t.join(LONG)
print("thread done:", collected, t.is_alive(), isinstance(t.ident, int), isinstance(t.native_id, int))
print("thread repr stopped:", no_ident(repr(t).split(", ")[1], t.ident))
print("thread start twice:", catch(t.start))
print("thread vars after run:", sorted(vars(t)))


def named_target():
    pass


print("thread auto name:", threading.Thread(target=named_target).name.split(" ", 1)[1])
print("thread explicit name:", threading.Thread(name=123).name, repr(threading.Thread(name="Box", daemon=True)))
print("thread daemon raw:", threading.Thread(daemon=1).daemon, threading.Thread(daemon=0).daemon)
print("thread group:", catch(threading.Thread, group=1), catch(threading.Thread, 1))
print("thread bad kw:", catch(threading.Thread, bogus=1))

rt = threading.Thread(target=collected.append, args=("direct",))
rt.run()
print("thread run direct:", collected[-1], catch(rt.run))

renamed = threading.Thread(name="before")
renamed.name = 42
renamed.daemon = True
print("thread setters:", repr(renamed.name), renamed.daemon)
print("thread deprecated getters:", deprecations(renamed.getName), deprecations(renamed.isDaemon))
print("thread deprecated setters:", deprecations(lambda: renamed.setName("after")), deprecations(lambda: renamed.setDaemon(False)), renamed.name, renamed.daemon)


class Worker(threading.Thread):
    def __init__(self, value):
        super().__init__(name="Worker")
        self.value = value
        self.result = None

    def run(self):
        self.result = (self.value * 2, threading.current_thread() is self, self.name)


w = Worker(21)
w.start()
w.join(LONG)
print("thread subclass:", w.result, w.is_alive())


class Broken(threading.Thread):
    def __init__(self):
        pass


br = Broken()
print("thread no init:", catch(br.start), catch(br.join), catch(lambda: br.name), catch(repr, br), catch(br.is_alive), catch(setattr, br, "daemon", True), catch(lambda: br.ident))

inside = {}
hold = threading.Event()
entered = threading.Event()


def introspect():
    me = threading.current_thread()
    inside["is_main"] = me is threading.main_thread()
    inside["ident"] = threading.get_ident() == me.ident
    inside["native"] = threading.get_native_id() == me.native_id
    inside["alive"] = me.is_alive()
    inside["join_self"] = catch(me.join)
    inside["join_main"] = catch(threading.main_thread().join, 0.01)
    inside["main_alive"] = threading.main_thread().is_alive()
    inside["daemon_child"] = threading.Thread().daemon
    entered.set()
    hold.wait(LONG)


t = threading.Thread(target=introspect, name="Inspector", daemon=True)
t.start()
entered.wait(LONG)
print("running repr:", no_ident(repr(t), t.ident))
print("running registry:", threading.active_count(), len(threading.enumerate()), t in threading.enumerate(), main in threading.enumerate())
t.join(0.01)
print("join timeout:", t.is_alive())
hold.set()
t.join(LONG)
print("thread introspection:", sorted(inside.items()))
print("after join:", t.is_alive(), threading.active_count(), threading.enumerate() == [main])
print("deprecated registry:", deprecations(threading.activeCount), deprecations(lambda: threading.currentThread() is main))

# ── 10. excepthook / ExceptHookArgs ───────────────────────────────────────────

eha = threading.ExceptHookArgs([ValueError, ValueError("x"), None, main])
print("ExceptHookArgs:", eha.exc_type.__name__, str(eha.exc_value), eha.exc_traceback, eha.thread is main, len(eha), isinstance(eha, tuple))
print("ExceptHookArgs repr:", repr(threading.ExceptHookArgs([1, 2, 3, 4])))
print("ExceptHookArgs errors:", catch(threading.ExceptHookArgs, [1, 2, 3]), catch(threading.ExceptHookArgs, 5))
print("excepthook errors:", catch(threading.excepthook, 1), catch(threading.excepthook))
print("excepthook SystemExit:", threading.excepthook(threading.ExceptHookArgs([SystemExit, SystemExit(0), None, main])))

saved_stderr = sys.stderr
sys.stderr = io.StringIO()
try:
    try:
        raise ValueError("direct boom")
    except ValueError as exc:
        threading.excepthook(threading.ExceptHookArgs([type(exc), exc, exc.__traceback__, main]))
        threading.excepthook(threading.ExceptHookArgs([type(exc), exc, exc.__traceback__, None]))
    text = sys.stderr.getvalue()
finally:
    sys.stderr = saved_stderr
lines = text.splitlines()
print("excepthook direct:", lines[0], [l for l in lines if l.startswith("ValueError")])
print("excepthook no thread:", [no_ident(l, threading.get_ident()) for l in lines if l.startswith("Exception in thread")])

hooked = []
original = threading.excepthook
threading.excepthook = lambda args: hooked.append((args.exc_type.__name__, str(args.exc_value), args.thread.name, args.exc_traceback is not None))
try:
    for target, name in [(lambda: 1 / 0, "Zero"), (lambda: sys.exit(3), "Exit"), (lambda: None, "Fine")]:
        t = threading.Thread(target=target, name=name)
        t.start()
        t.join(LONG)
finally:
    threading.excepthook = original
print("excepthook patched:", hooked)

sys.stderr = io.StringIO()
try:
    def boom():
        raise KeyError("in thread")

    t = threading.Thread(target=boom, name="Boomer")
    t.start()
    t.join(LONG)
    text = sys.stderr.getvalue()
finally:
    sys.stderr = saved_stderr
lines = text.splitlines()
print("excepthook default:", lines[0], lines[-1])

failing_hook_log = []


def failing_hook(args):
    raise RuntimeError("hook failed")


def record_sys_hook(exc_type, exc_value, exc_tb):
    failing_hook_log.append((exc_type.__name__, str(exc_value), exc_value.__suppress_context__))


threading.excepthook = failing_hook
saved_sys_hook = sys.excepthook
sys.excepthook = record_sys_hook
sys.stderr = io.StringIO()
try:
    t = threading.Thread(target=lambda: 1 / 0)
    t.start()
    t.join(LONG)
    text = sys.stderr.getvalue()
finally:
    sys.stderr = saved_stderr
    sys.excepthook = saved_sys_hook
    threading.excepthook = original
print("excepthook failing:", text.splitlines(), failing_hook_log)

t = threading.Thread(target=lambda: [][1], name="NoneHook")
threading.excepthook = None
print("excepthook None thread:", catch(threading.Thread))
sys.stderr = io.StringIO()
try:
    t.start()
    t.join(LONG)
    text = sys.stderr.getvalue()
finally:
    sys.stderr = saved_stderr
    threading.excepthook = original
print("excepthook None:", text.splitlines()[0], text.splitlines()[-1])

# ── 11. Timer ─────────────────────────────────────────────────────────────────

fired = []
tm = threading.Timer(0.01, lambda *a, **k: fired.append((a, k)), args=[1, 2], kwargs={"k": 3})
print("timer vars:", sorted(vars(tm)), tm.interval, tm.finished.is_set())
print("timer repr:", repr(tm).split("(")[0])
tm.start()
tm.join(LONG)
print("timer fired:", fired, tm.finished.is_set(), tm.is_alive())

skipped = []
tc2 = threading.Timer(LONG, lambda: skipped.append("late"))
tc2.start()
tc2.cancel()
tc2.join(LONG)
print("timer cancelled:", skipped, tc2.finished.is_set(), tc2.is_alive())
print("timer defaults:", threading.Timer(1, print).args, threading.Timer(1, print).kwargs)

# ── 12. local ─────────────────────────────────────────────────────────────────

loc = threading.local()
loc.x = 1
print("local basic:", loc.x, loc.__dict__, catch(lambda: loc.missing))
print("local errors:", catch(delattr, loc, "missing"), catch(setattr, loc, "__dict__", {}), catch(delattr, loc, "__dict__"))
print("local init args:", catch(threading.local, 1), catch(threading.local, a=1))
del loc.x
print("local del:", hasattr(loc, "x"), loc.__dict__)
loc.y = 5
seen_in_thread = {}


def local_reader():
    seen_in_thread["has_y"] = hasattr(loc, "y")
    loc.y = "thread"
    seen_in_thread["dict"] = dict(loc.__dict__)


t = threading.Thread(target=local_reader)
t.start()
t.join(LONG)
print("local isolation:", sorted(seen_in_thread.items()), loc.y)

init_calls = []


class CountingLocal(threading.local):
    kind = "counting"

    def __init__(self, base):
        init_calls.append(threading.current_thread().name)
        self.base = base
        self.items = []

    @property
    def doubled(self):
        return self.base * 2


cl = CountingLocal(base=4)
cl.items.append("main")
per_thread = []
per_thread_lock = threading.Lock()


def counting_worker(i):
    cl.items.append(i)
    with per_thread_lock:
        per_thread.append((i, cl.base, cl.doubled, list(cl.items), cl.kind))


ts = [threading.Thread(target=counting_worker, args=(i,), name=f"L{i}") for i in range(3)]
for t in ts:
    t.start()
for t in ts:
    t.join(LONG)
print("local subclass:", sorted(per_thread), cl.items, sorted(init_calls))
print("local subclass errors:", catch(lambda: cl.nope), catch(setattr, cl, "doubled", 1))
cl.kind = "shadowed"
print("local class attr shadow:", cl.kind, CountingLocal.kind)
del cl.kind
print("local class attr restored:", cl.kind)


class SlotLocal(threading.local):
    __slots__ = ("slot",)


sl = SlotLocal()
sl.slot = "slot value"
sl.extra = "dict value"
print("local slots:", sl.slot, sl.extra, sorted(sl.__dict__.items()))


class FailingInit(threading.local):
    def __init__(self):
        if threading.current_thread() is not threading.main_thread():
            raise ValueError("no init here")
        self.ok = True


fi = FailingInit()
fi_result = []
t = threading.Thread(target=lambda: fi_result.append((catch(lambda: fi.ok), catch(lambda: fi.ok))))
t.start()
t.join(LONG)
print("local failing init:", fi_result, fi.ok)


class Payload:
    pass


payload_refs = []


def store_payload():
    item = Payload()
    loc.payload = item
    payload_refs.append(weakref.ref(item))


t = threading.Thread(target=store_payload)
t.start()
t.join(LONG)
print("local released at thread exit:", payload_refs[0]() is None, hasattr(loc, "payload"))

# ── 13. Raw threads, dummy threads, stack size, hooks ─────────────────────────

raw = {}
raw_done = threading.Event()


def raw_worker(a, b=0):
    me = threading.current_thread()
    raw["sum"] = a + b
    raw["dummy"] = isinstance(me, threading._DummyThread)
    raw["name"] = me.name.split("-")[0]
    raw["daemon"] = me.daemon
    raw["alive"] = me.is_alive()
    raw["join"] = catch(me.join)
    raw["ident"] = me.ident == threading.get_ident()
    raw["tid"] = threading.get_ident()
    raw_done.set()


ident = _thread.start_new_thread(raw_worker, (10,), {"b": 32})
raw_done.wait(LONG)
print("raw thread:", isinstance(ident, int), ident == raw.pop("tid"), sorted(raw.items()))
print("raw thread errors:", catch(_thread.start_new_thread, 1, ()), catch(_thread.start_new_thread, print, []), catch(_thread.start_new_thread, print, (), []))

unraisable = []
raw_failed = threading.Event()
saved_unraisablehook = sys.unraisablehook


def record_unraisable(u):
    unraisable.append((u.exc_type.__name__, str(u.exc_value), u.err_msg, u.object is raw_boom))
    raw_failed.set()


def raw_boom():
    raise OSError("raw failure")


sys.unraisablehook = record_unraisable
try:
    _thread.start_new_thread(raw_boom, ())
    raw_failed.wait(LONG)
finally:
    sys.unraisablehook = saved_unraisablehook
print("raw thread unraisable:", unraisable)

print("stack_size:", threading.stack_size(), catch(threading.stack_size, -1), catch(threading.stack_size, 1), catch(threading.stack_size, "a"), catch(threading.stack_size, 1, 2))
print("stack_size set:", threading.stack_size(65536), threading.stack_size(0), threading.stack_size())
threading.stack_size(1 << 20)
sized = []
t = threading.Thread(target=lambda: sized.append(threading.stack_size()))
t.start()
t.join(LONG)
threading.stack_size(0)
print("stack_size thread:", sized)


def hook(frame, event, arg):
    return None


hooks_seen = []
threading.settrace(hook)
threading.setprofile(hook)
print("hooks set:", threading.gettrace() is hook, threading.getprofile() is hook, threading._trace_hook is hook)
threading.settrace(None)
threading.setprofile(None)
threading.settrace_all_threads(None)
threading.setprofile_all_threads(None)
print("hooks cleared:", threading.gettrace(), threading.getprofile(), sys.gettrace(), sys.getprofile())

print("register_atexit:", catch(threading._register_atexit, print, "threading atexit callback", 1, sep=":"))

# Leave a daemon thread blocked forever: interpreter exit must not wait for it.
forever = threading.Event()
threading.Thread(target=forever.wait, daemon=True).start()
print("threading native ok")
