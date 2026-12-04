# Parity tests for datetime.datetime.strptime (delegates to the native
# _strptime port) and the datetime.datetime_CAPI capsule (issue #3806, L25).
import datetime
import time
import _strptime

D = datetime.datetime


def show(label, func):
    try:
        print(label, repr(func()))
    except BaseException as exc:
        print(label, type(exc).__name__, exc)


# ── day-of-year rollover ─────────────────────────────────────────────────────
for text, fmt in [
    ("2023 366", "%Y %j"),
    ("2024 366", "%Y %j"),
    ("2023 365", "%Y %j"),
    ("2023 367", "%Y %j"),
    ("2023 000", "%Y %j"),
    ("1 0", "%j %w"),
    ("366", "%j"),
    ("2023 366 +0100 UTC", "%Y %j %z %Z"),
]:
    show(("strptime", text, fmt), lambda: D.strptime(text, fmt))
show("time.strptime", lambda: time.strptime("2023 366", "%Y %j"))
show("_strptime._strptime", lambda: _strptime._strptime("2023 366", "%Y %j"))
show("_strptime_datetime", lambda: _strptime._strptime_datetime(D, "2023 366", "%Y %j"))

# ── seconds ──────────────────────────────────────────────────────────────────
for text in ["59", "60", "61", "62", "00", "5"]:
    show(("%S", text), lambda: D.strptime(text, "%S"))
show("time %S 60", lambda: time.strptime("60", "%S")[5])
show("time %S 61", lambda: time.strptime("61", "%S")[5])

# ── calendar ranges ──────────────────────────────────────────────────────────
for text, fmt in [
    ("2024-02-29", "%Y-%m-%d"),
    ("2023-02-29", "%Y-%m-%d"),
    ("02-29", "%m-%d"),
    ("2024-04-31", "%Y-%m-%d"),
    ("0000-01-01", "%Y-%m-%d"),
    ("2024-13-01", "%Y-%m-%d"),
    ("99", "%y"),
    ("68", "%y"),
    ("2024 W10 1", "%Y W%W %w"),
    ("2024 10 1", "%G %V %u"),
]:
    show(("strptime", text, fmt), lambda: D.strptime(text, fmt))

# ── fractions and time zones ─────────────────────────────────────────────────
for text, fmt in [
    ("12:34:56.123456", "%H:%M:%S.%f"),
    ("12:34:56.5", "%H:%M:%S.%f"),
    ("12:34:56.1234567", "%H:%M:%S.%f"),
    ("+0900", "%z"),
    ("-05:30", "%z"),
    ("+053015.123456", "%z"),
    ("-053015.123456", "%z"),
    ("Z", "%z"),
    ("z", "%z"),
    ("+0000", "%z"),
    ("UTC", "%Z"),
    ("GMT", "%Z"),
    ("EST", "%Z"),
    ("12 PM", "%I %p"),
    ("12 AM", "%I %p"),
    ("Tue Jan  2 03:04:05 2024", "%a %b %d %H:%M:%S %Y"),
]:
    show(("strptime", text, fmt), lambda: D.strptime(text, fmt))
d = D.strptime("2020 +0530", "%Y %z")
print(d.utcoffset(), d.tzname(), d.tzinfo)
d = D.strptime("2020 UTC +0100", "%Y %Z %z")
print(d.utcoffset(), d.tzname(), d.tzinfo)

# ── errors ───────────────────────────────────────────────────────────────────
show("bad directive", lambda: D.strptime("1", "%Q"))
show("stray %", lambda: D.strptime("1", "%"))
show("non-str data", lambda: D.strptime(1, "%Y"))
show("non-str fmt", lambda: D.strptime("1", 1))
show("arity", lambda: D.strptime("1"))
show("unconverted", lambda: D.strptime("2020x", "%Y"))
show("no match", lambda: D.strptime("x", "%Y"))


# ── subclasses ───────────────────────────────────────────────────────────────
class MyDT(D):
    pass


r = MyDT.strptime("2020-01-02 03:04:05", "%Y-%m-%d %H:%M:%S")
print(type(r).__name__, r)
print(type(_strptime._strptime_datetime(MyDT, "2023 366", "%Y %j")).__name__)

# ── datetime_CAPI ────────────────────────────────────────────────────────────
capi = datetime.datetime_CAPI
print(hasattr(datetime, "datetime_CAPI"))
print(type(capi).__name__, type(capi).__module__, type(capi).__qualname__)
print(repr(capi).startswith('<capsule object "datetime.datetime_CAPI" at 0x'))
print(repr(capi).endswith(">"))
print("datetime_CAPI" in dir(datetime))
print([n for n in vars(datetime) if not n.startswith("__")])
print(datetime.__all__)
print(capi is datetime.datetime_CAPI, capi == capi, bool(capi), hash(capi) == hash(capi))
print(type(capi).__doc__.splitlines()[0])
show("create", lambda: type(capi)())
show("attr", lambda: capi.x)
show("setattr", lambda: setattr(capi, "x", 1))
show("not exported", lambda: datetime.PyCapsule)
show("star import", lambda: [n for n in dir(datetime) if "CAPI" in n])
ns = {}
exec("from datetime import *", ns)
print("datetime_CAPI" in ns)
