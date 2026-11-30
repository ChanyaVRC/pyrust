# CPython 3.12.3 parity fixture for `threading` interpreter shutdown
# (issue #3555): `sys.exit()` in the main thread runs `threading._shutdown()`,
# which calls the `_register_atexit` callbacks (newest first) and then waits
# for every non-daemon thread, all before the `atexit` callbacks.  The
# worker only finishes once a threading-atexit callback releases it, so the
# order is deterministic.

import atexit
import sys
import threading

release = threading.Event()
order = []


def worker():
    release.wait(10.0)
    print("non-daemon worker finished:", threading.current_thread().name)


def first_registered():
    print("threading atexit: first registered")
    release.set()


threading._register_atexit(first_registered)
threading._register_atexit(print, "threading atexit:", "second registered")
atexit.register(lambda: print("atexit callback, main stopped:", not threading.main_thread().is_alive()))

threading.Thread(target=worker, name="Lingering").start()
threading.Thread(target=release.wait, args=(10.0,), daemon=True).start()
print("main exiting, shutting down:", threading._SHUTTING_DOWN)
sys.exit(0)
