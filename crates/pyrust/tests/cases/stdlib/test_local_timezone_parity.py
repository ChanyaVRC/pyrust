# Parity tests for OS local time zone support in `time` and `datetime`
# (issue #3795, M25).
#
# Local time comes from the platform C library on both interpreters, so the
# output depends on the machine's zone (and on the platform: Windows rejects
# local timestamps before 1970, has no `time.tzset`, ...).  The harness runs
# CPython 3.12.3 and pyrust on the same machine, so everything printed here
# must match byte for byte wherever it runs.  Zone names are printed with
# `ascii()` because Windows reports localized names.
#
# Sections:
#   1. the machine's zone: constants, localtime / mktime / ctime / strftime,
#      datetime fromtimestamp / timestamp / astimezone, gettmarg errors;
#   2. a child interpreter started with TZ=EST5EDT (honoured by glibc and by
#      the Windows UCRT alike): DST, folds and gaps;
#   3. Unix only: switching TZ at run time with time.tzset().
#
# No struct_time or exception is kept in a module-level global: with one
# alive, CPython 3.12.3 can print a spurious "Exception ignored in tp_clear"
# at shutdown.
import datetime
import os
import subprocess
import sys
import time
import warnings

warnings.simplefilter("ignore", DeprecationWarning)


def show(label, func):
    try:
        result = func()
    except BaseException as exc:
        print(label, "->", type(exc).__name__, exc)
    else:
        print(label, "->", result)


def st(t):
    """A struct_time as plain data (fields, tm_zone, tm_gmtoff)."""
    return tuple(t), ascii(t.tm_zone), t.tm_gmtoff


def constants():
    print("timezone/altzone/daylight:", time.timezone, time.altzone, time.daylight)
    print("tzname:", ascii(time.tzname))
    print("types:", type(time.timezone).__name__, type(time.altzone).__name__,
          type(time.daylight).__name__, type(time.tzname).__name__)


TIMESTAMPS = [
    0, 1, 86400, 1e9, 1e9 + 0.75, 1_700_000_000, 1_704_067_200, 1_719_792_000,
    1_730_611_800, 1_710_054_000, 2**31 - 1, 2**31, 1e10, 32_536_799_999,
    32_536_850_399, 32_536_850_400, -1, -0.5, -43_200, -43_201, -86_400,
    -3_000_000_000, 2**62,
]


def machine_zone():
    print("== machine zone")
    constants()
    print("has tzset:", hasattr(time, "tzset"))

    print("-- localtime / gmtime")
    for ts in TIMESTAMPS:
        show(("localtime", ts), lambda: st(time.localtime(ts)))
        show(("gmtime", ts), lambda: st(time.gmtime(ts)))
    for bad in (float("nan"), float("inf"), 1e300, "1", 2**63, -2**63 - 1, True, None):
        show(("localtime arg", repr(bad)), lambda: time.localtime(bad).tm_year > 0)

    print("-- mktime")
    for ts in (0, 86400, 1e9, 1_700_000_000, 1_719_792_000, 1e10):
        show(("mktime(localtime)", ts), lambda: time.mktime(time.localtime(ts)))
    for tup in [
        (1969, 12, 31, 0, 0, 0, 0, 0, 0),
        (1970, 1, 1, 0, 0, 0, 0, 0, 0),
        (1970, 1, 2, 0, 0, 0, 0, 0, -1),
        (2000, 1, 1, 0, 0, 0, 0, 0, -1),
        (2024, 1, 1, 0, 0, 0, 0, 1, 0),
        (2024, 1, 1, 0, 0, 0, 0, 1, 1),
        (2024, 7, 1, 0, 0, 0, 0, 1, -1),
        (2024, 7, 1, 0, 0, 0, 0, 1, 0),
        (2024, 7, 1, 0, 0, 0, 0, 1, 1),
        (2024, 13, 40, 25, 61, 61, 0, 0, 0),
        (2024, 0, 0, 0, 0, 0, 0, 0, 0),
        (2024, 2, 30, 9, 0, 0, 5, 5, 0),
        (2024, 1, 1, -1, 0, 0, 5, 5, 0),
        (2024, 1, 1, 0, 0, -100000, 5, 5, 0),
        (2024, 1, 1, 0, 0, 0, 5, 5, 5),
        (2024, 1, 1, 0, 0, 0, 5, 5, True),
        (3000, 12, 31, 23, 59, 59, 0, 0, -1),
        (3001, 1, 2, 0, 0, 0, 0, 0, -1),
    ]:
        show(("mktime", tup), lambda: time.mktime(tup))
    print("mktime(struct_time) == mktime(tuple):",
          time.mktime(time.localtime(1e9)) == time.mktime(tuple(time.localtime(1e9))))

    print("-- gettmarg errors")
    for tup in [
        (2**40, 1, 1, 0, 0, 0, 0, 0, 0),
        (2**31, 1, 1, 0, 0, 0, 0, 0, 0),
        (-2**31, 1, 1, 0, 0, 0, 0, 0, 0),
        (2024, 1.0, 1, 0, 0, 0, 0, 0, 0),
        (2024, "1", 1, 0, 0, 0, 0, 0, 0),
        (2024, 1, 1, 0, 0, 0, 0, 0, 0.5),
        (2024, 1, 1, 0, 0, 0, 0, 0, 2**31),
    ]:
        show(("mktime", tup), lambda: time.mktime(tup))
        show(("asctime", tup), lambda: time.asctime(tup))
        show(("strftime", tup), lambda: time.strftime("%Y", tup))

    print("-- ctime / asctime")
    for ts in (0, 1e9, 1_719_792_000, -1):
        show(("ctime", ts), lambda: time.ctime(ts))
    t = time.time()
    print("ctime(t) == asctime(localtime(t)):", time.ctime(t) == time.asctime(time.localtime(t)))
    print("asctime() is a str:", type(time.asctime()).__name__)

    print("-- strftime %z / %Z")
    for ts in (0, 1e9, 1_704_067_200, 1_719_792_000):
        show(("strftime localtime", ts), lambda: ascii(time.strftime("%z|%Z", time.localtime(ts))))
        show(("strftime gmtime", ts), lambda: ascii(time.strftime("%z|%Z", time.gmtime(ts))))
    for isdst in (-2, -1, 0, 1, 2):
        for month in (1, 7):
            tup = (2024, month, 1, 0, 0, 0, 0, 1, isdst)
            show(("strftime tuple", month, isdst), lambda: ascii(time.strftime("%z|%Z", tup)))
    custom = time.struct_time((2024, 1, 1, 0, 0, 0, 0, 1, 0, "XYZ", 3600))
    print("custom struct_time:", ascii(custom.tm_zone), custom.tm_gmtoff)
    show("strftime custom", lambda: ascii(time.strftime("%z|%Z", custom)))
    neg = time.struct_time((2024, 1, 1, 0, 0, 0, 0, 1, 0, "ABC", -12600))
    show("strftime negative", lambda: ascii(time.strftime("%z|%Z", neg)))
    bare = time.struct_time((2024, 1, 1, 0, 0, 0, 0, 1, 0))
    show("strftime bare struct_time", lambda: ascii(time.strftime("%z|%Z", bare)))
    print("strftime() %z matches localtime():",
          time.strftime("%z") == time.strftime("%z", time.localtime()))
    del custom, neg, bare

    print("-- datetime.fromtimestamp / timestamp")
    for ts in TIMESTAMPS:
        def naive(ts=ts):
            dt = datetime.datetime.fromtimestamp(ts)
            return dt, dt.fold, dt.timestamp()
        show(("fromtimestamp", ts), naive)
        show(("fromtimestamp utc", ts),
             lambda: datetime.datetime.fromtimestamp(ts, datetime.timezone.utc))
        show(("utcfromtimestamp", ts), lambda: datetime.datetime.utcfromtimestamp(ts))
        show(("date.fromtimestamp", ts), lambda: datetime.date.fromtimestamp(ts))

    print("-- datetime.timestamp / astimezone (naive local)")
    for args in [
        (1970, 1, 1), (1970, 1, 1, 9), (1970, 1, 2), (2000, 1, 1),
        (2024, 1, 1, 2), (2024, 6, 1), (2024, 3, 10, 2, 30), (2024, 11, 3, 1, 30),
        (2038, 1, 19, 12), (2100, 1, 1), (1, 1, 1), (9999, 12, 31),
    ]:
        for fold in (0, 1):
            dt = datetime.datetime(*args, fold=fold)
            show(("timestamp", args, fold), dt.timestamp)

            def aware(dt=dt):
                a = dt.astimezone()
                return a, ascii(a.tzname()), a.utcoffset(), a.fold
            show(("astimezone", args, fold), aware)
            show(("astimezone utc", args, fold),
                 lambda: dt.astimezone(datetime.timezone.utc))

    print("-- datetime.astimezone (aware -> local)")
    for args in [(2024, 1, 1), (2024, 7, 1), (1970, 1, 1, 12), (2024, 11, 3, 6, 30)]:
        def to_local(args=args):
            a = datetime.datetime(*args, tzinfo=datetime.timezone.utc).astimezone()
            return a, ascii(a.tzname()), ascii(repr(a.tzinfo))
        show(("aware", args), to_local)
    print("local tzinfo type:",
          type(datetime.datetime(2024, 1, 1, tzinfo=datetime.timezone.utc).astimezone().tzinfo).__name__)

    print("-- now / today")
    t1 = time.time()
    now = datetime.datetime.now()
    t2 = time.time()
    print("now() is local:", datetime.datetime.fromtimestamp(t1 - 1) <= now
          <= datetime.datetime.fromtimestamp(t2 + 1), now.tzinfo is None)
    t1 = time.time()
    today = datetime.date.today()
    t2 = time.time()
    print("today() is local:",
          today in (datetime.date.fromtimestamp(t1), datetime.date.fromtimestamp(t2)))
    print("mktime(localtime()) ~ time():", abs(time.mktime(time.localtime()) - time.time()) < 5)


CHILD_CODE = r'''
import datetime, time, warnings
warnings.simplefilter("ignore", DeprecationWarning)

def show(label, func):
    try:
        result = func()
    except BaseException as exc:
        print(label, "->", type(exc).__name__, exc)
    else:
        print(label, "->", result)

print("constants:", time.timezone, time.altzone, time.daylight)
for isdst in (-1, 0, 1):
    for month in (1, 7):
        tup = (2024, month, 1, 0, 0, 0, 0, 1, isdst)
        show(("strftime tuple", month, isdst), lambda: time.strftime("%z|%Z", tup))
for ts in (1704067200, 1719792000, 1710052200, 1710054000, 1730611800, 1730613600, 1730615400):
    show(("localtime", ts), lambda: (tuple(time.localtime(ts)), time.localtime(ts).tm_zone,
                                     time.localtime(ts).tm_gmtoff,
                                     time.strftime("%z|%Z", time.localtime(ts))))
    def naive(ts=ts):
        dt = datetime.datetime.fromtimestamp(ts)
        return dt, dt.fold, dt.timestamp()
    show(("fromtimestamp", ts), naive)
for tup in [(2024, 7, 1, 0, 0, 0, 0, 1, -1), (2024, 7, 1, 0, 0, 0, 0, 1, 0),
            (2024, 7, 1, 0, 0, 0, 0, 1, 1), (2024, 1, 1, 0, 0, 0, 0, 1, 1),
            (2024, 3, 10, 2, 30, 0, 0, 1, -1), (2024, 3, 10, 2, 30, 0, 0, 1, 0),
            (2024, 3, 10, 2, 30, 0, 0, 1, 1), (2024, 11, 3, 1, 30, 0, 0, 1, -1),
            (2024, 11, 3, 1, 30, 0, 0, 1, 0), (2024, 11, 3, 1, 30, 0, 0, 1, 1)]:
    show(("mktime", tup), lambda: time.mktime(tup))
for args in [(2024, 1, 15, 12), (2024, 7, 15, 12), (2024, 3, 10, 2, 30), (2024, 3, 10, 1, 59, 59),
             (2024, 3, 10, 3), (2024, 11, 3, 1, 30), (2024, 11, 3, 0, 59, 59), (2024, 11, 3, 2)]:
    for fold in (0, 1):
        dt = datetime.datetime(*args, fold=fold)
        def aware(dt=dt):
            a = dt.astimezone()
            return dt.timestamp(), a, a.tzname(), a.utcoffset(), repr(a.tzinfo)
        show(("naive", args, fold), aware)
for args in [(2024, 3, 10, 6, 59, 59), (2024, 3, 10, 7), (2024, 11, 3, 5, 30), (2024, 11, 3, 6, 30)]:
    show(("utc->local", args),
         lambda: datetime.datetime(*args, tzinfo=datetime.timezone.utc).astimezone())
'''


def child_with_tz(tz):
    print("== child TZ=%s" % tz)
    env = dict(os.environ)
    env["TZ"] = tz
    proc = subprocess.run(
        [sys.executable, "-c", CHILD_CODE],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=120,
    )
    print("returncode:", proc.returncode)
    for line in proc.stdout.decode("utf-8", "replace").splitlines():
        print(line)
    if proc.returncode:
        print(proc.stderr.decode("utf-8", "replace"))


ZONE_TIMESTAMPS = [
    0, 1e9, 1_704_067_200, 1_719_792_000, 1_710_052_200, 1_710_054_000,
    1_730_611_800, 1_730_613_600, 1_730_615_400, -1, -3_000_000_000,
]


def unix_zone(tz):
    print("== TZ=%r" % (tz,))
    if tz is None:
        if "TZ" in os.environ:
            del os.environ["TZ"]
    else:
        os.environ["TZ"] = tz
    time.tzset()
    constants()
    # %Z of a plain tuple reads the C library's tzname, which later
    # conversions may update; check it while it is fresh.
    for isdst in (-1, 0, 1):
        tup = (2024, 1, 1, 0, 0, 0, 0, 1, isdst)
        show(("strftime tuple", isdst), lambda: ascii(time.strftime("%z|%Z", tup)))
    for ts in ZONE_TIMESTAMPS:
        show(("localtime", ts), lambda: st(time.localtime(ts)))
        show(("strftime", ts), lambda: ascii(time.strftime("%z|%Z", time.localtime(ts))))
        show(("mktime", ts), lambda: time.mktime(time.localtime(ts)))

        def naive(ts=ts):
            dt = datetime.datetime.fromtimestamp(ts)
            a = dt.astimezone()
            return dt, dt.fold, dt.timestamp(), a, ascii(a.tzname()), a.utcoffset()
        show(("datetime", ts), naive)
    for args in [(2024, 3, 10, 2, 30), (2024, 11, 3, 1, 30), (2024, 10, 6, 2, 15),
                 (2024, 4, 7, 1, 45), (2024, 3, 31, 1, 30), (2024, 10, 27, 1, 30)]:
        for fold in (0, 1):
            dt = datetime.datetime(*args, fold=fold)

            def aware(dt=dt):
                a = dt.astimezone()
                return dt.timestamp(), a, ascii(a.tzname()), a.utcoffset()
            show(("naive", args, fold), aware)
    for tup in [(2024, 3, 10, 2, 30, 0, 0, 1, -1), (2024, 11, 3, 1, 30, 0, 0, 1, -1),
                (2024, 11, 3, 1, 30, 0, 0, 1, 0), (2024, 11, 3, 1, 30, 0, 0, 1, 1)]:
        show(("mktime", tup), lambda: time.mktime(tup))
    show("utc->local", lambda: datetime.datetime(2024, 7, 1, tzinfo=datetime.timezone.utc).astimezone())


machine_zone()
child_with_tz("EST5EDT")

if hasattr(time, "tzset"):
    original = os.environ.get("TZ")
    try:
        for zone in ["UTC", "Asia/Tokyo", "America/New_York", "Australia/Lord_Howe",
                     "Europe/Dublin", "EST5EDT", "<+0330>-3:30", ""]:
            unix_zone(zone)
    finally:
        unix_zone(original)
else:
    print("time.tzset is not available")
