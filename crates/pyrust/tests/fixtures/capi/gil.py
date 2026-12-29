# Drives capi_fixture_gil and prints every result. The E2E test runs this under
# PyRust and under CPython 3.12 and requires identical output.
import sys, threading, time, _imp

sys.path.insert(0, sys.argv[1])
import capi_fixture_gil as m

live = getattr(_imp, "_capi_live_proxies", lambda: 0)
before = live()

print("sum_unlocked", m.sum_unlocked(100000))
print("ensure_held", m.ensure_held())
print("ensure_after_save", m.ensure_after_save())
print("interp_id", m.interp_id())

# A thread blocked in C without the GIL must not stop the others from running.
result = []
waiter = threading.Thread(target=lambda: result.append(m.wait_flag()))
waiter.start()
time.sleep(0.05)
m.set_flag(True)
waiter.join()
print("wait_flag", result)

# The exception a thread set before giving the GIL up stays its own: another
# thread's successful C call must not see it, and the owner gets it back.
m.set_flag(False)
errors = []


def raiser():
    try:
        m.err_then_wait()
    except BaseException as e:
        errors.append((type(e).__name__, str(e)))


raiser_thread = threading.Thread(target=raiser)
raiser_thread.start()
while not m.is_ready():
    time.sleep(0.001)
print("other thread call", m.add_checked((2, 3)))
m.set_flag(True)
raiser_thread.join()
print("owner error", errors)

# Four threads in C at once, each with its own saved GIL.
totals = {}


def work(i):
    for _ in range(20):
        totals[i] = m.sum_unlocked(50000 + i)[1]
        assert m.ensure_after_save() == (True, 9)


threads = [threading.Thread(target=work, args=(i,)) for i in range(4)]
for t in threads:
    t.start()
for t in threads:
    t.join()
print("threads", sorted(totals.items()))

for i in range(300):
    m.sum_unlocked(10)
    m.ensure_held()
    m.ensure_after_save()
    m.interp_id()
print("leaks", live() - before)
