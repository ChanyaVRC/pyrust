# CPython 3.12.3 differential parity tests for issue #3954 (U42):
# `sys.getunicodeinternedsize`, stack trampoline APIs, `sys.__interactivehook__`
# + `site.enablerlcompleter`, `sys._setprofileallthreads` / `_settraceallthreads`,
# and `sys._stdlib_dir`, `sys._git`, `sys._vpath`, `sys._framework`,
# `sys._debugmallocstats`.

import os
import site
import subprocess
import sys
import threading

# ===========================================================================
# 1. sys.getunicodeinternedsize()
# ===========================================================================

n_intern = sys.getunicodeinternedsize()
print("intern_type:", type(n_intern) is int, n_intern > 0)

for label, call in [
    ("pos_arg", lambda: sys.getunicodeinternedsize(True)),
    ("kw_arg", lambda: sys.getunicodeinternedsize(_only_immortal=True)),
]:
    try:
        call()
        print("intern_err", label, "UNEXPECTED_OK")
    except TypeError as exc:
        print("intern_err", label, type(exc).__name__)


# ===========================================================================
# 2. Stack trampoline APIs
# ===========================================================================

print("tramp_init:", type(sys.is_stack_trampoline_active()) is bool, sys.is_stack_trampoline_active())
print("tramp_deact_noop:", repr(sys.deactivate_stack_trampoline()), sys.is_stack_trampoline_active())

for label, call in [
    ("act_0args", lambda: sys.activate_stack_trampoline()),
    ("act_2args", lambda: sys.activate_stack_trampoline("perf", "extra")),
    ("act_kw", lambda: sys.activate_stack_trampoline(backend="perf")),
    ("act_int", lambda: sys.activate_stack_trampoline(123)),
    ("deact_1arg", lambda: sys.deactivate_stack_trampoline(1)),
    ("is_act_1arg", lambda: sys.is_stack_trampoline_active(1)),
]:
    try:
        call()
        print("tramp_err", label, "UNEXPECTED_OK")
    except TypeError as exc:
        print("tramp_err", label, type(exc).__name__)

try:
    sys.activate_stack_trampoline("invalid_backend")
    print("tramp_invalid: UNEXPECTED_OK")
except ValueError as exc:
    print("tramp_invalid:", type(exc).__name__, str(exc))

try:
    res = sys.activate_stack_trampoline("perf")
    print("tramp_perf:", repr(res), sys.is_stack_trampoline_active())
    res2 = sys.deactivate_stack_trampoline()
    print("tramp_perf_after_deact:", repr(res2), sys.is_stack_trampoline_active())
except ValueError as exc:
    print("tramp_perf:", type(exc).__name__, str(exc), sys.is_stack_trampoline_active())
    print("tramp_perf_after_deact:", repr(sys.deactivate_stack_trampoline()), sys.is_stack_trampoline_active())


# ===========================================================================
# 3. sys.__interactivehook__ & site.enablerlcompleter
# ===========================================================================

print(
    "interactivehook_startup:",
    hasattr(sys, "__interactivehook__"),
    callable(sys.__interactivehook__),
    getattr(sys.__interactivehook__, "__name__", None),
)
print("site_enablerlcompleter:", hasattr(site, "enablerlcompleter"), callable(site.enablerlcompleter))

orig_hook = sys.__interactivehook__
try:
    del sys.__interactivehook__
    print("interactivehook_deleted:", hasattr(sys, "__interactivehook__"))
    ret = site.enablerlcompleter()
    print(
        "interactivehook_reinstalled:",
        repr(ret),
        hasattr(sys, "__interactivehook__"),
        callable(sys.__interactivehook__),
        getattr(sys.__interactivehook__, "__name__", None),
    )
finally:
    sys.__interactivehook__ = orig_hook


# ===========================================================================
# 4. sys._setprofileallthreads & sys._settraceallthreads
# ===========================================================================

for name in ("_setprofileallthreads", "_settraceallthreads"):
    fn = getattr(sys, name)
    for label, call in [
        ("0args", lambda f=fn: f()),
        ("2args", lambda f=fn: f(None, None)),
        ("kw", lambda f=fn: f(function=None)),
    ]:
        try:
            call()
            print(name, label, "UNEXPECTED_OK")
        except TypeError as exc:
            print(name, label, type(exc).__name__)

# Audit hook verification
audit_events = []


def _audit_recorder(event, args):
    if event in ("sys.setprofile", "sys.settrace"):
        audit_events.append((event, args))


sys.addaudithook(_audit_recorder)
sys._setprofileallthreads(None)
sys._settraceallthreads(None)
print("audit_setall:", audit_events[:2])

# 4a. sys.setprofile is per-thread; sys._setprofileallthreads affects all live threads
prof_events = []
worker_seen_after_single = []
worker_seen_after_all = []
ready1 = threading.Event()
step1 = threading.Event()
step1_done = threading.Event()
step2 = threading.Event()
step2_done = threading.Event()


def _prof_worker():
    ready1.set()
    step1.wait(5)
    worker_seen_after_single.append(sys.getprofile())
    step1_done.set()
    step2.wait(5)
    worker_seen_after_all.append(sys.getprofile())

    def inner_prof_target():
        return 7 * 6

    inner_prof_target()
    step2_done.set()


def _prof_hook(frame, event, arg):
    if event in ("call", "return") and frame.f_code.co_name == "inner_prof_target":
        prof_events.append((threading.current_thread().name, event))


t1 = threading.Thread(target=_prof_worker, name="prof_w1")
t1.start()
try:
    ready1.wait(5)
    sys.setprofile(_prof_hook)
    print("single_prof_main:", sys.getprofile() is _prof_hook)
    step1.set()
    step1_done.wait(5)
    print("single_prof_worker_is_none:", worker_seen_after_single == [None])
    sys.setprofile(None)

    sys._setprofileallthreads(_prof_hook)
    print("all_prof_main:", sys.getprofile() is _prof_hook)
    step2.set()
    step2_done.wait(5)
    t1.join(5)
    print("all_prof_worker_got_hook:", worker_seen_after_all == [_prof_hook])
    print("all_prof_events:", prof_events)
finally:
    sys._setprofileallthreads(None)
    t1.join(5)
print("all_prof_cleared:", sys.getprofile())

# 4b. sys._settraceallthreads affects all live threads
trace_events = []
worker_trace_seen = []
ready2 = threading.Event()
go2 = threading.Event()
done2 = threading.Event()


def _trace_worker():
    ready2.set()
    go2.wait(5)
    worker_trace_seen.append(sys.gettrace())

    def inner_trace_target():
        a = 10
        b = a + 5
        return b

    inner_trace_target()
    done2.set()


def _trace_hook(frame, event, arg):
    if frame.f_code.co_name == "inner_trace_target":
        trace_events.append((threading.current_thread().name, event))
    return _trace_hook


t2 = threading.Thread(target=_trace_worker, name="trace_w2")
t2.start()
try:
    ready2.wait(5)
    sys._settraceallthreads(_trace_hook)
    print("all_trace_main:", sys.gettrace() is _trace_hook)
    go2.set()
    done2.wait(5)
    t2.join(5)
    print("all_trace_worker_got_hook:", worker_trace_seen == [_trace_hook])
    event_kinds = [ev for name, ev in trace_events if name == "trace_w2"]
    print(
        "all_trace_events_valid:",
        "call" in event_kinds and "line" in event_kinds and "return" in event_kinds,
    )
finally:
    sys._settraceallthreads(None)
    t2.join(5)
print("all_trace_cleared:", sys.gettrace())

# 4c. Newly spawned thread after _setprofileallthreads/_settraceallthreads does NOT inherit
new_thread_hooks = []


def _fresh_worker():
    new_thread_hooks.append((sys.getprofile(), sys.gettrace()))


try:
    sys._setprofileallthreads(_prof_hook)
    sys._settraceallthreads(_trace_hook)
    t3 = threading.Thread(target=_fresh_worker, name="fresh_w3")
    t3.start()
    t3.join(5)
finally:
    sys._setprofileallthreads(None)
    sys._settraceallthreads(None)
print("fresh_thread_hooks:", new_thread_hooks)


# ===========================================================================
# 5. Platform / internal attributes & _debugmallocstats
# ===========================================================================

print("stdlib_dir:", hasattr(sys, "_stdlib_dir"), sys._stdlib_dir is None or (isinstance(sys._stdlib_dir, str) and len(sys._stdlib_dir) > 0))
print(
    "git:",
    hasattr(sys, "_git"),
    isinstance(sys._git, tuple),
    len(sys._git) == 3,
    all(isinstance(part, str) for part in sys._git),
)
print("vpath_platform_parity:", hasattr(sys, "_vpath") == (sys.platform == "win32"))
if hasattr(sys, "_vpath"):
    print("vpath_type:", isinstance(sys._vpath, str))
print("framework:", hasattr(sys, "_framework"), repr(sys._framework))

print("debugmallocstats_callable:", callable(sys._debugmallocstats))
try:
    sys._debugmallocstats(1)
    print("debugmallocstats_err: UNEXPECTED_OK")
except TypeError as exc:
    print("debugmallocstats_err:", type(exc).__name__)

# _debugmallocstats writes to C/OS stderr (not Python's sys.stderr) and returns None.
proc = subprocess.run(
    [
        sys.executable,
        "-S",
        "-c",
        (
            "import contextlib, io, sys\n"
            "buf = io.StringIO()\n"
            "with contextlib.redirect_stderr(buf):\n"
            "    ret = sys._debugmallocstats()\n"
            "print(repr(ret), len(buf.getvalue()) == 0)\n"
        ),
    ],
    capture_output=True,
    text=True,
)
print(
    "debugmallocstats_call:",
    proc.returncode,
    proc.stdout.strip(),
    len(proc.stderr) > 0,
)
