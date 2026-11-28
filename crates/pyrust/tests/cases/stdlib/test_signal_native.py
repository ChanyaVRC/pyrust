# CPython 3.12.3 parity tests for the native `signal` / `_signal` modules
# (issue #3506).  Portable between Linux and Windows: platform-only names are
# guarded with `hasattr` / `sys.platform`.

import enum
import errno
import pickle
import signal
import sys
import _signal

# ── Signals / Handlers are IntEnums ──────────────────────────────────────────
print("Signals:", issubclass(signal.Signals, enum.IntEnum), signal.Signals.__module__)
print("Handlers:", issubclass(signal.Handlers, enum.IntEnum), signal.Handlers.__module__)
print("isinstance SIGINT:", isinstance(signal.SIGINT, signal.Signals))
print("isinstance SIG_DFL:", isinstance(signal.SIG_DFL, signal.Handlers))
print("isinstance SIG_IGN:", isinstance(signal.SIG_IGN, signal.Handlers))
print("SIGINT == int:", signal.SIGINT == int(signal.SIGINT) == 2)
print("names:", signal.SIGINT.name, signal.SIG_IGN.name, signal.SIG_DFL.name)
print("repr:", repr(signal.SIGINT), repr(signal.SIG_IGN))
print("str:", str(signal.SIGINT), str(signal.SIG_DFL))
print("Handlers members:", list(signal.Handlers))
print("Signals sorted by value:", [int(s) for s in signal.Signals] == sorted(int(s) for s in signal.Signals))
print("lookup:", signal.Signals(2) is signal.SIGINT, signal.Signals["SIGTERM"] is signal.SIGTERM)
print("Handlers lookup:", signal.Handlers(0) is signal.SIG_DFL, signal.Handlers(1) is signal.SIG_IGN)
print("pickle:", pickle.loads(pickle.dumps(signal.SIGINT)) is signal.SIGINT)
print("no SIG_ members in Signals:", not any(s.name.startswith("SIG_") for s in signal.Signals))

# ── _signal is the plain-int layer ───────────────────────────────────────────
print("_signal ints:", type(_signal.SIGINT) is int, type(_signal.SIG_DFL) is int, _signal.NSIG == signal.NSIG)
print("_signal names:", sorted(n for n in dir(_signal) if n.startswith("SIG") and n.isupper()) == sorted(
    n for n in dir(signal) if n.startswith("SIG") and n.isupper() and n not in ("Signals",)
))
for name in ("default_int_handler", "signal", "getsignal", "raise_signal", "strsignal", "valid_signals"):
    print("has", name, hasattr(_signal, name), hasattr(signal, name))
print("default_int_handler shared:", signal.default_int_handler is _signal.default_int_handler)
print("signal.signal wraps:", signal.signal is not _signal.signal, signal.signal.__doc__ == _signal.signal.__doc__)
print("getsignal doc:", signal.getsignal.__doc__ == _signal.getsignal.__doc__)
print("valid_signals doc:", signal.valid_signals.__doc__ == _signal.valid_signals.__doc__)
print("_signal ints back:", type(_signal.getsignal(signal.SIGINT)).__name__, type(_signal.signal(signal.SIGTERM, 0)).__name__)
print("_signal valid_signals ints:", all(type(n) is int for n in _signal.valid_signals()))
print("module doc:", signal.__doc__, _signal.__doc__.splitlines()[0])
print("helpers:", signal._int_to_enum(2, signal.Signals) is signal.SIGINT, signal._int_to_enum(12345, signal.Signals),
      signal._int_to_enum("x", signal.Signals), signal._enum_to_int(signal.SIGINT) is not signal.SIGINT,
      type(signal._enum_to_int(signal.SIGINT)).__name__, signal._enum_to_int("abc"), signal._enum_to_int(None))

# ── valid_signals() ──────────────────────────────────────────────────────────
valid = signal.valid_signals()
print("valid_signals:", type(valid).__name__, signal.SIGINT in valid, signal.SIGTERM in valid)
print("valid members:", all(isinstance(s, signal.Signals) for s in valid if int(s) in {int(m) for m in signal.Signals}))
print("valid ints:", sorted(int(s) for s in valid))
try:
    signal.valid_signals(1)
except TypeError:
    print("valid_signals(1) TypeError")

# ── getsignal / signal round trip ────────────────────────────────────────────
calls = []


def handler(signum, frame):
    calls.append((signum, type(signum).__name__, frame is None or hasattr(frame, "f_code")))


print("SIGINT default:", signal.getsignal(signal.SIGINT) is signal.default_int_handler)
before = signal.getsignal(signal.SIGTERM)
print("SIGTERM default:", before is signal.SIG_DFL, isinstance(before, signal.Handlers))

prev = signal.signal(signal.SIGTERM, handler)
print("prev is SIG_DFL:", prev is signal.SIG_DFL, type(prev).__name__)
print("getsignal is handler:", signal.getsignal(signal.SIGTERM) is handler)
print("getsignal(int):", signal.getsignal(int(signal.SIGTERM)) is handler)
print("_signal.getsignal:", _signal.getsignal(signal.SIGTERM) is handler)

prev = signal.signal(signal.SIGTERM, signal.SIG_IGN)
print("prev is handler:", prev is handler)
print("now SIG_IGN:", signal.getsignal(signal.SIGTERM) is signal.SIG_IGN, repr(signal.getsignal(signal.SIGTERM)))

prev = signal.signal(signal.SIGTERM, signal.SIG_DFL)
print("prev is SIG_IGN:", prev is signal.SIG_IGN)
print("now SIG_DFL:", signal.getsignal(signal.SIGTERM) is signal.SIG_DFL)

prev = signal.signal(signal.SIGTERM, 1)
print("int 1 -> SIG_IGN:", signal.getsignal(signal.SIGTERM) is signal.SIG_IGN, prev is signal.SIG_DFL)
prev = signal.signal(int(signal.SIGTERM), 0)
print("int 0 -> SIG_DFL:", signal.getsignal(signal.SIGTERM) is signal.SIG_DFL, prev is signal.SIG_IGN)
prev = signal.signal(signal.SIGTERM, "1")
print("str '1' -> SIG_IGN:", signal.getsignal(signal.SIGTERM) is signal.SIG_IGN)
prev = signal.signal(signal.SIGTERM, 0.0)
print("float 0.0 -> SIG_DFL:", signal.getsignal(signal.SIGTERM) is signal.SIG_DFL)
prev = signal.signal(signal.SIGTERM, True)
print("True -> SIG_IGN:", signal.getsignal(signal.SIGTERM) is signal.SIG_IGN)
signal.signal(signal.SIGTERM, signal.SIG_DFL)

lam = lambda s, f: None
signal.signal(signal.SIGTERM, lam)
print("lambda stored:", signal.getsignal(signal.SIGTERM) is lam)
signal.signal(signal.SIGTERM, signal.SIG_DFL)

# keyword arguments reach the Python-level wrappers
signal.signal(signalnum=signal.SIGTERM, handler=handler)
print("kw getsignal:", signal.getsignal(signalnum=signal.SIGTERM) is handler)
signal.signal(signal.SIGTERM, signal.SIG_DFL)

# ── default_int_handler ──────────────────────────────────────────────────────
try:
    signal.default_int_handler(signal.SIGINT, None)
except KeyboardInterrupt as exc:
    print("default_int_handler KeyboardInterrupt:", exc.args)
for bad_args in ((), (1,), (1, 2, 3)):
    try:
        signal.default_int_handler(*bad_args)
    except TypeError as exc:
        print("default_int_handler", len(bad_args), "TypeError:", exc)
print("default_int_handler doc:", signal.default_int_handler.__doc__)

# ── strsignal ────────────────────────────────────────────────────────────────
print("strsignal SIGINT:", signal.strsignal(signal.SIGINT))
print("strsignal SIGTERM:", signal.strsignal(signal.SIGTERM))
print("strsignal int:", signal.strsignal(2))
for bad in (0, -1, signal.NSIG, 10**6):
    try:
        signal.strsignal(bad)
    except ValueError as exc:
        print("strsignal", bad, "ValueError:", exc)
for bad in ("x", 2.5, None):
    for fn in (signal.strsignal, signal.getsignal, signal.raise_signal):
        try:
            fn(bad)
        except TypeError as exc:
            print(fn.__name__, repr(bad), "TypeError:", exc)
try:
    signal.strsignal(2**40)
except OverflowError as exc:
    print("strsignal overflow:", exc)

# ── error handling ───────────────────────────────────────────────────────────
for bad in (-1, signal.NSIG, 99999):
    for label, fn in (
        ("getsignal", lambda s=bad: signal.getsignal(s)),
        ("signal", lambda s=bad: signal.signal(s, signal.SIG_DFL)),
    ):
        try:
            fn()
        except ValueError as exc:
            print(label, bad, "ValueError:", exc)
for bad_handler in (42, "not-callable", None, [], -1):
    try:
        signal.signal(signal.SIGTERM, bad_handler)
    except (TypeError, ValueError) as exc:
        print("bad handler", repr(bad_handler), type(exc).__name__, exc)
try:
    signal.signal(signal.SIGTERM)
except TypeError as exc:
    print("signal arity:", exc)
try:
    _signal.signal(signal.SIGTERM)
except TypeError as exc:
    print("_signal.signal arity:", exc)
try:
    signal.getsignal()
except TypeError as exc:
    print("getsignal arity:", exc)
if sys.platform != "win32":
    for uncatchable in (signal.SIGKILL, signal.SIGSTOP):
        try:
            signal.signal(uncatchable, signal.SIG_IGN)
        except OSError as exc:
            print("uncatchable", uncatchable.name, exc.errno == errno.EINVAL)
else:
    try:
        signal.signal(3, signal.SIG_IGN)
    except ValueError as exc:
        print("invalid win32 signal:", exc)

# ── raise_signal runs a registered handler cleanly ───────────────────────────
calls.clear()
old = signal.signal(signal.SIGTERM, handler)
try:
    signal.raise_signal(signal.SIGTERM)
    signal.raise_signal(int(signal.SIGTERM))
finally:
    restored = signal.signal(signal.SIGTERM, old)
print("raise_signal calls:", [c[:2] for c in calls])
print("frame ok:", all(c[2] for c in calls))
print("restored handler:", restored is handler, signal.getsignal(signal.SIGTERM) is old)

calls.clear()
old = signal.signal(signal.SIGTERM, signal.SIG_IGN)
signal.raise_signal(signal.SIGTERM)
signal.signal(signal.SIGTERM, old)
print("raise_signal SIG_IGN is a no-op:", calls == [])

try:
    signal.raise_signal(signal.SIGINT)
except KeyboardInterrupt:
    print("raise_signal(SIGINT) -> KeyboardInterrupt")


def boom(signum, frame):
    raise RuntimeError("handler failed %d" % signum)


old = signal.signal(signal.SIGTERM, boom)
try:
    signal.raise_signal(signal.SIGTERM)
except RuntimeError as exc:
    print("handler exception propagates:", exc)
finally:
    signal.signal(signal.SIGTERM, old)

for bad in (-1, signal.NSIG, 10**6):
    try:
        signal.raise_signal(bad)
    except OSError as exc:
        print("raise_signal", bad, "OSError", exc.errno == errno.EINVAL, exc.strerror)
if sys.platform == "win32":
    try:
        signal.raise_signal(0)
    except OSError as exc:
        print("raise_signal(0) OSError", exc.errno == errno.EINVAL)

# ── platform-specific constants ──────────────────────────────────────────────
if sys.platform == "win32":
    for name in ("SIGBREAK", "CTRL_C_EVENT", "CTRL_BREAK_EVENT"):
        val = getattr(signal, name)
        print("win", name, isinstance(val, signal.Signals), int(val))
    print("win SIGBREAK strsignal:", repr(signal.strsignal(signal.SIGBREAK)))
else:
    for name in ("SIGHUP", "SIGALRM", "SIGKILL", "SIGUSR1", "SIGCHLD", "SIGPIPE"):
        val = getattr(signal, name)
        print("posix", name, isinstance(val, signal.Signals), val.name)
    print("posix SIGPIPE ignored:", signal.getsignal(signal.SIGPIPE) is signal.SIG_IGN)

# ── Sigmasks only exist where pthread_sigmask does ───────────────────────────
if hasattr(signal, "Sigmasks"):
    print("Sigmasks:", [m.name for m in signal.Sigmasks], issubclass(signal.Sigmasks, enum.IntEnum))
    print("Sigmasks module:", signal.Sigmasks.__module__, isinstance(signal.SIG_BLOCK, signal.Sigmasks))
    print("Sigmasks values:", [int(m) for m in signal.Sigmasks] == [int(_signal.SIG_BLOCK), int(_signal.SIG_UNBLOCK), int(_signal.SIG_SETMASK)])

    # An empty block returns the (empty) previous mask as a set of Signals.
    previous = signal.pthread_sigmask(signal.SIG_BLOCK, [])
    print("pthread_sigmask empty:", type(previous).__name__, len(previous))

    # A blocked raise_signal stays pending until the signal is unblocked.
    calls.clear()
    saved = signal.signal(signal.SIGUSR1, handler)
    previous = signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGUSR1})
    signal.raise_signal(signal.SIGUSR1)
    pending = signal.sigpending()
    print("blocked, handler not run:", calls == [])
    print("sigpending:", pending == {signal.SIGUSR1}, [type(s).__name__ for s in pending])
    blocked = signal.pthread_sigmask(signal.SIG_SETMASK, previous)
    print("previous mask held SIGUSR1:", blocked == {signal.SIGUSR1}, [type(s).__name__ for s in blocked])
    print("delivered on unblock:", [c[:2] for c in calls], signal.sigpending() == set())
    signal.signal(signal.SIGUSR1, saved)

    # SIG_UNBLOCK returns the mask in force before the call.
    signal.pthread_sigmask(signal.SIG_BLOCK, [signal.SIGUSR2])
    print("unblock returns old:", signal.pthread_sigmask(signal.SIG_UNBLOCK, [signal.SIGUSR2]) == {signal.SIGUSR2})
    print("unblocked now:", signal.pthread_sigmask(signal.SIG_BLOCK, []) == set())
    try:
        signal.pthread_sigmask(signal.SIG_BLOCK, [0])
    except ValueError:
        print("pthread_sigmask ValueError for 0")
else:
    print("no Sigmasks:", not hasattr(_signal, "pthread_sigmask"), not hasattr(signal, "pthread_sigmask"))
