# Calling sys.__excepthook__ / sys.excepthook directly prints to the current
# sys.stderr (honouring redirection) and returns None.
import io
import sys

try:
    raise KeyError("x")
except KeyError as e:
    et, ev, tb = type(e), e, e.__traceback__

buf = io.StringIO()
old = sys.stderr
sys.stderr = buf
r1 = sys.__excepthook__(et, ev, tb)
r2 = sys.excepthook(et, ev, tb)
sys.__excepthook__(KeyError, 1, None)
sys.__excepthook__(ValueError, KeyError("a"), None)
sys.stderr = old
print(r1, r2)
print([line for line in buf.getvalue().splitlines() if not line.startswith("  File")])

for args in [(), (1,), (1, 2), (KeyError, KeyError("a"), None, 4)]:
    try:
        sys.__excepthook__(*args)
    except TypeError as exc:
        print(exc)
