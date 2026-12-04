# Parity tests for time.strptime, time.get_clock_info, time.thread_time(_ns)
# and the strftime / asctime `struct_time` range checks (issue #3782, M24).
#
# Everything printed is platform independent: no raw timestamps, no clock
# `implementation` strings and no year < 1000 strftime output.
import time


def show(label, func):
    try:
        print(label, func())
    except BaseException as exc:
        print(label, type(exc).__name__, exc)


def parsed(*args):
    result = time.strptime(*args)
    return tuple(result), result.tm_zone, result.tm_gmtoff


# ── time.strptime: result type and defaults ──────────────────────────────────
# (No module-level `struct_time` global: with one alive, CPython 3.12.3 prints a
# spurious "Exception ignored in tp_clear" at shutdown once exception cycles
# from the error cases below are collected.)
print(type(time.strptime("2024-01-02", "%Y-%m-%d")))
print(time.strptime("2024-01-02", "%Y-%m-%d"))
print(time.strptime("Tue Jan  2 03:04:05 2024"))
print(time.strptime("Thu Jan  1 00:00:00 1970"))
print(time.strptime)
print(time.strptime("2024-01-02 03:04:05", "%Y-%m-%d %H:%M:%S"))

# ── directives ───────────────────────────────────────────────────────────────
for args in [
    ("2024 060", "%Y %j"),
    ("2024 366", "%Y %j"),
    ("2023 366", "%Y %j"),
    ("2024 10 1", "%Y %W %w"),
    ("2024 10 1", "%Y %U %w"),
    ("2024 0 0", "%Y %W %w"),
    ("2021 00 1", "%Y %W %w"),
    ("2021 0 1", "%Y %U %u"),
    ("2024 10 3", "%G %V %u"),
    ("2020 53 7", "%G %V %u"),
    ("2021 53 7", "%G %V %u"),
    ("2024 10", "%G %V"),
    ("2024 10 3", "%Y %V %u"),
    ("2024 60 3", "%G %j %u"),
    ("23:59:60", "%H:%M:%S"),
    ("23:59:61", "%H:%M:%S"),
    ("23:59:62", "%H:%M:%S"),
    ("12:30 AM", "%I:%M %p"),
    ("12:30 PM", "%I:%M %p"),
    ("1:05 pm", "%I:%M %p"),
    ("99", "%y"),
    ("68", "%y"),
    ("69", "%y"),
    ("MON", "%a"),
    ("january 5", "%B %d"),
    ("Sep 5", "%b %d"),
    ("02/29", "%m/%d"),
    ("2024-02-29", "%Y-%m-%d"),
    ("2023-02-29", "%Y-%m-%d"),
    ("0000-01-01", "%Y-%m-%d"),
    ("12.5", "%S.%f"),
    ("Tue Jan  2 03:04:05 2024", "%c"),
    ("01/02/24", "%x"),
    ("03:04:05", "%X"),
    ("100%", "%Y%%"),
    ("20240102", "%Y%m%d"),
    ("a.b", "a.b"),
    ("axb", "a.b"),
    ("2024-01-02", "%Y -  %m-%d"),
]:
    show(args, lambda: parsed(*args))

# ── %z / %Z ──────────────────────────────────────────────────────────────────
for args in [
    ("2024-01-02 +0900", "%Y-%m-%d %z"),
    ("2024-01-02 -0530", "%Y-%m-%d %z"),
    ("2024-01-02 +09:00", "%Y-%m-%d %z"),
    ("2024-01-02 +09:00:30", "%Y-%m-%d %z"),
    ("2024-01-02 +090030.123456", "%Y-%m-%d %z"),
    ("2024-01-02 +09:0030", "%Y-%m-%d %z"),
    ("2024-01-02 Z", "%Y-%m-%d %z"),
    ("2024-01-02 z", "%Y-%m-%d %z"),
    ("2024-01-02 +9", "%Y-%m-%d %z"),
    ("2024-01-02 UTC", "%Y-%m-%d %Z"),
    ("2024-01-02 gmt", "%Y-%m-%d %Z"),
    ("2024-01-02 Utc +0100", "%Y-%m-%d %Z %z"),
    ("2024-01-02 EST", "%Y-%m-%d %Z"),
    ("2024-01-02", "%Y-%m-%d"),
]:
    show(args, lambda: parsed(*args))

# ── errors ───────────────────────────────────────────────────────────────────
for args in [
    ("2024-01-02x", "%Y-%m-%d"),
    ("2024-13-02", "%Y-%m-%d"),
    ("a", "b"),
    ("a",),
    ("2024", "%Q"),
    ("2024", "%"),
    ("2024", "% Y"),
    ("2024-01-02", "%Y-%m-%d%"),
    ("1 2", "%d %"),
    ("2024", "%Y %Y"),
    (1,),
    ("a", 1),
    (None,),
    (b"a",),
    (["a"],),
    ("a", None),
    ("a", b"b"),
]:
    show(args, lambda: parsed(*args))
show("no args", lambda: time.strptime())
show("three args", lambda: time.strptime("a", "b", "c"))
show("kw format", lambda: time.strptime("a", format="b"))
show("kw string", lambda: time.strptime(string="a"))

# ── _strptime helpers ────────────────────────────────────────────────────────
import _strptime

print(_strptime._strptime("2024-01-02 +0900 12.5", "%Y-%m-%d %z %S.%f"))
print(_strptime._strptime("2024-01-02 UTC", "%Y-%m-%d %Z"))
print(_strptime._strptime(data_string="2024", format="%Y"))
print(tuple(_strptime._strptime_time("2024-01-02", "%Y-%m-%d")))
show("_strptime_time()", lambda: _strptime._strptime_time())
show("_strptime_time 3 args", lambda: _strptime._strptime_time("a", "b", "c"))
show("_strptime_time kw only", lambda: _strptime._strptime_time(format="a"))
show("_strptime_time dup", lambda: _strptime._strptime_time("a", data_string="a"))
show("_strptime_time unknown kw", lambda: _strptime._strptime_time("a", x=1))
show("_strptime_time not str", lambda: _strptime._strptime_time(1))

# ── time.get_clock_info ──────────────────────────────────────────────────────
for name in ("monotonic", "perf_counter", "process_time", "thread_time", "time"):
    info = time.get_clock_info(name)
    print(
        name,
        type(info).__name__,
        type(info).__module__,
        list(vars(info)),
        isinstance(info.adjustable, bool),
        isinstance(info.implementation, str) and bool(info.implementation),
        isinstance(info.monotonic, bool),
        isinstance(info.resolution, float) and info.resolution > 0,
        info.monotonic,
        info.adjustable,
    )
show("clock", lambda: time.get_clock_info("clock"))
show("unknown", lambda: time.get_clock_info("nope"))
show("empty", lambda: time.get_clock_info(""))
show("int", lambda: time.get_clock_info(1))
show("None", lambda: time.get_clock_info(None))
show("bytes", lambda: time.get_clock_info(b"time"))
show("no args", lambda: time.get_clock_info())
show("two args", lambda: time.get_clock_info("time", "x"))
show("keyword", lambda: time.get_clock_info(name="time"))

# ── time.thread_time / thread_time_ns ────────────────────────────────────────
t1 = time.thread_time()
n1 = time.thread_time_ns()
total = 0
for i in range(200000):
    total += i
t2 = time.thread_time()
n2 = time.thread_time_ns()
print(isinstance(t1, float), isinstance(n1, int), t2 >= t1 >= 0.0, n2 >= n1 >= 0)
show("thread_time(1)", lambda: time.thread_time(1))
show("thread_time_ns(1)", lambda: time.thread_time_ns(1))
show("thread_time(a=1)", lambda: time.thread_time(a=1))
show("thread_time_ns(a=1)", lambda: time.thread_time_ns(a=1))
show("process_time(1)", lambda: time.process_time(1))
show("process_time_ns(1)", lambda: time.process_time_ns(1))
print(isinstance(time.process_time_ns(), int), time.process_time_ns() >= 0)

# ── strftime / asctime struct_time range checks and clamps ───────────────────
for yday in (0, 1, 366, 367, -1, 368):
    show(("%j yday", yday), lambda: time.strftime("%j", (2024, 3, 1, 0, 0, 0, 0, yday, 0)))
print(time.strftime("%Y-%m-%d %H:%M:%S %w %j", (2024, 1, 1, 0, 0, 0, 0, 1, 0)))
FIELDS = "%Y|%m|%d|%H|%M|%S|%w|%j|%a|%b"
for tup in [
    (2024, 0, 1, 0, 0, 0, 0, 1, 0),
    (2024, 13, 1, 0, 0, 0, 0, 1, 0),
    (2024, -1, 1, 0, 0, 0, 0, 1, 0),
    (2024, 1, 0, 0, 0, 0, 0, 1, 0),
    (2024, 1, 32, 0, 0, 0, 0, 1, 0),
    (2024, 1, -1, 0, 0, 0, 0, 1, 0),
    (2024, 1, 1, 24, 0, 0, 0, 1, 0),
    (2024, 1, 1, -1, 0, 0, 0, 1, 0),
    (2024, 1, 1, 0, 60, 0, 0, 1, 0),
    (2024, 1, 1, 0, -1, 0, 0, 1, 0),
    (2024, 1, 1, 0, 0, 62, 0, 1, 0),
    (2024, 1, 1, 0, 0, -1, 0, 1, 0),
    (2024, 1, 1, 0, 0, 0, -1, 1, 0),
    (2024, 1, 1, 0, 0, 0, 7, 1, 0),
    (2024, 1, 1, 0, 0, 0, -2, 1, 0),
    (2024, 1, 1, 0, 0, 0, -8, 1, 0),
    (2024, 1, 1, 0, 0, 0, -9, 1, 0),
    (2024, 1, 1, 0, 0, 0, 0, 1, 2),
    (2024, 1, 1, 0, 0, 0, 0, 1, -5),
]:
    show(("strftime", tup), lambda: time.strftime(FIELDS, tup))
    show(("asctime", tup), lambda: time.asctime(tup))
print(time.asctime((2024, 1, 1, 0, 0, 61, 0, 1, 0)))
