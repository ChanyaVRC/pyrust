# Parity fixture for the native `datetime` module (issue #3609): a port of
# CPython 3.12.3's `_datetime` C module.  Pins constructors and their
# `getargs` error wording, timedelta normalization / float rounding /
# arithmetic, ISO 8601 parsing (every 3.11+ form), ISO calendars, strftime,
# tz-aware comparison / hashing / arithmetic (PEP 495 fold rules), custom
# tzinfo subclasses with `fromutc`, `timezone`, subclassing, and the compact
# pickle states.  Everything here is independent of the local time zone and
# of the platform C library.

import copy
import datetime as D
import pickle
import warnings
from datetime import MAXYEAR, MINYEAR, UTC, date, datetime, time, timedelta, timezone, tzinfo


def show(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as exc:
        print(label, "!!", type(exc).__name__ + ":", exc)


# ── 1. Module surface ────────────────────────────────────────────────────────
print("== module")
print(D.__all__)
print(D.__doc__)
print(MINYEAR, MAXYEAR, UTC is timezone.utc, D.UTC is D.timezone.utc)
print([n for n in vars(D) if not n.startswith("__") and n != "datetime_CAPI"])
for cls in (date, datetime, time, timedelta, tzinfo, timezone):
    print(cls.__name__, cls.__qualname__, cls.__module__, [b.__name__ for b in cls.__mro__])
    print("  doc:", repr(cls.__doc__))
ic_type = type(date(2024, 1, 1).isocalendar())
print(ic_type.__name__, ic_type.__module__, [b.__name__ for b in ic_type.__mro__])
print(repr(ic_type.__doc__))
print(hasattr(D, "IsoCalendarDate"))
print(issubclass(datetime, date), issubclass(timezone, tzinfo), isinstance(datetime(2024, 1, 1), date))
print(isinstance(timezone.utc, tzinfo), issubclass(date, datetime))
show("subclass timezone", lambda: type("X", (timezone,), {}))
show("subclass IsoCalendarDate", lambda: type("X", (ic_type,), {}))
show("date instance attr", lambda: setattr(date(2024, 1, 1), "x", 1))
show("timedelta instance attr", lambda: setattr(timedelta(1), "x", 1))
show("timezone instance attr", lambda: setattr(timezone.utc, "x", 1))
show("tzinfo instance attr", lambda: setattr(tzinfo(), "x", 1))
show("date vars", lambda: vars(date(2024, 1, 1)))
show("date.__new__(int)", lambda: date.__new__(int, 1, 1, 1))
show("date.__new__(datetime)", lambda: date.__new__(datetime, 2024, 1, 1))
show("datetime.__new__(date)", lambda: datetime.__new__(date, 2024, 1, 1))
show("timedelta.__new__(date)", lambda: timedelta.__new__(date))
show("tzinfo(1, 2, x=3) type", lambda: type(tzinfo(1, 2, x=3)).__name__)

# ── 2. timedelta ─────────────────────────────────────────────────────────────
print("== timedelta")
print(repr(timedelta.min), repr(timedelta.max), repr(timedelta.resolution))
print(str(timedelta.min), str(timedelta.max), str(timedelta.resolution))
for kwargs in [
    {},
    {"days": 1},
    {"days": -1},
    {"seconds": 86401},
    {"seconds": -1},
    {"microseconds": -1},
    {"microseconds": 1000000},
    {"milliseconds": 1},
    {"milliseconds": -1500},
    {"minutes": 61},
    {"hours": 25},
    {"weeks": 1},
    {"weeks": -2, "days": 3, "hours": -4},
    {"days": 1, "seconds": 2, "microseconds": 3, "milliseconds": 4, "minutes": 5, "hours": 6, "weeks": 7},
    {"days": True},
    {"days": 10**8, "weeks": 10**7},
    {"seconds": 10**12},
]:
    td = timedelta(**kwargs)
    print("td", kwargs, repr(td), str(td), td.days, td.seconds, td.microseconds, bool(td))
for kwargs in [
    {"seconds": 0.5},
    {"microseconds": 0.5},
    {"microseconds": 1.5},
    {"microseconds": 2.5},
    {"microseconds": -0.5},
    {"microseconds": -1.5},
    {"microseconds": -2.5},
    {"seconds": 0.5, "microseconds": 0.5},
    {"seconds": 1e-7},
    {"seconds": 1.4999999e-6},
    {"days": 0.1, "hours": 0.1, "minutes": 0.1, "seconds": 0.1, "milliseconds": 0.1, "microseconds": 0.1, "weeks": 0.1},
    {"days": 1 / 3},
    {"weeks": -1 / 7},
    {"hours": 1.5, "microseconds": 0.25},
    {"days": -0.0},
    {"milliseconds": 0.0005},
    {"milliseconds": 0.0015},
    {"minutes": 1e-8},
    {"days": 123456.789},
    {"days": 999999999.9},
]:
    show("tdf %s" % sorted(kwargs.items()), lambda: timedelta(**kwargs))
show("td positional", lambda: timedelta(1, 2, 3, 4, 5, 6, 7))
show("td too many", lambda: timedelta(1, 2, 3, 4, 5, 6, 7, 8))
show("td bad kw", lambda: timedelta(x=1))
show("td bad type", lambda: timedelta("1"))
show("td bad type kw", lambda: timedelta(hours=[1]))
show("td days 10**9", lambda: timedelta(days=10**9))
show("td days -10**9", lambda: timedelta(days=-10**9))
show("td days 10**10", lambda: timedelta(days=10**10))
show("td days 1e20", lambda: timedelta(days=1e20))
show("td days inf", lambda: timedelta(days=float("inf")))
show("td days nan", lambda: timedelta(days=float("nan")))
show("td seconds 10**30", lambda: timedelta(seconds=10**30))

a = timedelta(days=2, seconds=30, microseconds=7)
b = timedelta(days=-1, seconds=15)
c = timedelta(microseconds=5)
for label, fn in [
    ("a+b", lambda: a + b),
    ("a-b", lambda: a - b),
    ("b-a", lambda: b - a),
    ("-a", lambda: -a),
    ("+b", lambda: +b),
    ("abs(b)", lambda: abs(b)),
    ("a*3", lambda: a * 3),
    ("3*a", lambda: 3 * a),
    ("a*-1", lambda: a * -1),
    ("a*True", lambda: a * True),
    ("a*0.5", lambda: a * 0.5),
    ("0.5*a", lambda: 0.5 * a),
    ("c*0.5", lambda: c * 0.5),
    ("c*1.5", lambda: c * 1.5),
    ("c*0.1", lambda: c * 0.1),
    ("c*-0.5", lambda: c * -0.5),
    ("a/2", lambda: a / 2),
    ("a/3", lambda: a / 3),
    ("c/2", lambda: c / 2),
    ("c/-2", lambda: c / -2),
    ("c/2.0", lambda: c / 2.0),
    ("c/4.0", lambda: c / 4.0),
    ("a/0.25", lambda: a / 0.25),
    ("a//2", lambda: a // 2),
    ("b//2", lambda: b // 2),
    ("b//-7", lambda: b // -7),
    ("a/b", lambda: a / b),
    ("a//b", lambda: a // b),
    ("b//a", lambda: b // a),
    ("a%b", lambda: a % b),
    ("b%a", lambda: b % a),
    ("divmod(a,b)", lambda: divmod(a, b)),
    ("divmod(b,a)", lambda: divmod(b, a)),
    ("divmod(-a,c)", lambda: divmod(-a, c)),
    ("a/c", lambda: a / c),
    ("max/res", lambda: timedelta.max / timedelta.resolution),
    ("max//res", lambda: timedelta.max // timedelta.resolution),
    ("a.total_seconds()", lambda: a.total_seconds()),
    ("b.total_seconds()", lambda: b.total_seconds()),
    ("max.total_seconds()", lambda: timedelta.max.total_seconds()),
    ("min.total_seconds()", lambda: timedelta.min.total_seconds()),
    ("a/0", lambda: a / 0),
    ("a//0", lambda: a // 0),
    ("a/0.0", lambda: a / 0.0),
    ("a/timedelta(0)", lambda: a / timedelta(0)),
    ("a//timedelta(0)", lambda: a // timedelta(0)),
    ("a%timedelta(0)", lambda: a % timedelta(0)),
    ("divmod(a,timedelta(0))", lambda: divmod(a, timedelta(0))),
    ("a*inf", lambda: a * float("inf")),
    ("a*nan", lambda: a * float("nan")),
    ("a/inf", lambda: a / float("inf")),
    ("a/nan", lambda: a / float("nan")),
    ("a*1e20", lambda: a * 1e20),
    ("a*10**30", lambda: a * 10**30),
    ("-max", lambda: -timedelta.max),
    ("min-res", lambda: timedelta.min - timedelta.resolution),
    ("max+res", lambda: timedelta.max + timedelta.resolution),
    ("abs(min)", lambda: abs(timedelta.min)),
    ("a+1", lambda: a + 1),
    ("1-a", lambda: 1 - a),
    ("a//2.0", lambda: a // 2.0),
    ("a%2", lambda: a % 2),
    ("divmod(a,2)", lambda: divmod(a, 2)),
    ("a**2", lambda: a**2),
    ("a<1", lambda: a < 1),
    ("a=='a'", lambda: a == "a"),
    ("a!=None", lambda: a != None),
    ("a.total_seconds(1)", lambda: a.total_seconds(1)),
]:
    show(label, fn)
print("cmp", a > b, a >= b, b < a, b <= b, a == timedelta(2, 30, 7), a != b, c == timedelta(microseconds=5.0))
print("sorted", sorted([a, b, c, timedelta(0), -c]))
for td in (timedelta(0), timedelta(1), timedelta(-1, 5, 6), a, b, timedelta.max, timedelta.min):
    print("hash", repr(td), hash(td))
print("hash eq", hash(timedelta(hours=48)) == hash(timedelta(days=2)), hash(c) == hash(timedelta(microseconds=5)))
print("reduce", a.__reduce__(), timedelta.min.__reduce__())


class MyTD(timedelta):
    pass


m = MyTD(days=1, hours=1)
print("subclass", repr(m), str(m), type(m).__name__, isinstance(m, timedelta))
print("subclass results", type(m + m).__name__, type(-m).__name__, type(+m).__name__, type(abs(m)).__name__)
print("subclass results", type(m * 2).__name__, type(m / 2).__name__, type(m // 2).__name__, type(m % m).__name__)
print("subclass reduce", m.__reduce__())
print("subclass eq/hash", m == timedelta(days=1, hours=1), hash(m) == hash(timedelta(days=1, hours=1)))

# ── 3. date ──────────────────────────────────────────────────────────────────
print("== date")
print(repr(date.min), repr(date.max), repr(date.resolution), str(date.min), str(date.max))
for label, fn in [
    ("date()", lambda: date()),
    ("date(1)", lambda: date(1)),
    ("date(1,2)", lambda: date(1, 2)),
    ("date(1,2,3,4)", lambda: date(1, 2, 3, 4)),
    ("date(1,2,3,x=1)", lambda: date(1, 2, 3, x=1)),
    ("date(1,year=2)", lambda: date(1, year=2)),
    ("date(1,2,day=3,month=4)", lambda: date(1, 2, day=3, month=4)),
    ("date(year=2024,month=2,day=29)", lambda: date(year=2024, month=2, day=29)),
    ("date(month=1,day=1)", lambda: date(month=1, day=1)),
    ("date('x')", lambda: date("x")),
    ("date(2024.0,1,1)", lambda: date(2024.0, 1, 1)),
    ("date(None,1,1)", lambda: date(None, 1, 1)),
    ("date(True,True,True)", lambda: date(True, True, True)),
    ("date(0,1,1)", lambda: date(0, 1, 1)),
    ("date(10000,1,1)", lambda: date(10000, 1, 1)),
    ("date(2024,0,1)", lambda: date(2024, 0, 1)),
    ("date(2024,13,1)", lambda: date(2024, 13, 1)),
    ("date(2024,1,0)", lambda: date(2024, 1, 0)),
    ("date(2023,2,29)", lambda: date(2023, 2, 29)),
    ("date(2024,2,29)", lambda: date(2024, 2, 29)),
    ("date(1900,2,29)", lambda: date(1900, 2, 29)),
    ("date(2000,2,29)", lambda: date(2000, 2, 29)),
    ("date(2024,4,31)", lambda: date(2024, 4, 31)),
]:
    show(label, fn)
for ordinal in [1, 2, 59, 60, 365, 366, 730120, 738945, 738946, 3652058, 3652059]:
    d = date.fromordinal(ordinal)
    print("ordinal", ordinal, repr(d), d.toordinal(), d.weekday(), d.isoweekday(), d.ctime(), d.isocalendar())
show("fromordinal(0)", lambda: date.fromordinal(0))
show("fromordinal(3652060)", lambda: date.fromordinal(3652060))
show("fromordinal(1.0)", lambda: date.fromordinal(1.0))
show("fromordinal()", lambda: date.fromordinal())
show("fromordinal(n=1)", lambda: date.fromordinal(n=1))
for text in [
    "2024-02-29", "20240229", "2024-W09-4", "2024W094", "2024-W09", "2024W09", "2020-W53-1",
    "2020W537", "0001-01-01", "9999-12-31", "2024-W01-1", "2025-W01-1",
    "2024-13-01", "2024-02-30", "0000-01-01", "2024-W53-1", "2024-W54-1", "2024-W01-8",
    "2024-W00-1", "9999-W52-7", "2024-0101", "202401-01", "2024-W011", "2024W01-1",
    "2024-01", "2024", "24-01-01", "2024-1-01", "2024-01-1", "2024/01/01", "2024-01-01T00:00",
    "2024-01-01 ", " 2024-01-01", "２０２４-01-01", "2024-01\x0001", "",
]:
    show("date.fromisoformat(%r)" % text, lambda: date.fromisoformat(text))
show("fromisoformat(1)", lambda: date.fromisoformat(1))
show("fromisoformat()", lambda: date.fromisoformat())
show("fromisoformat(kw)", lambda: date.fromisoformat(date_string="2024-01-01"))
for args in [(2024, 1, 1), (2020, 53, 7), (2024, 53, 1), (2024, 0, 1), (2024, 1, 0), (2024, 1, 8),
             (0, 1, 1), (10000, 1, 1), (9999, 52, 5), (9999, 52, 6), (1, 1, 1), (2**40, 1, 1),
             (2024, 1, 1.0)]:
    show("fromisocalendar%s" % (args,), lambda: date.fromisocalendar(*args))
show("fromisocalendar kw", lambda: date.fromisocalendar(year=2024, week=10, day=3))
show("fromisocalendar missing", lambda: date.fromisocalendar(2024, 1))
for d in [date(2024, 1, 1), date(2021, 1, 3), date(2024, 12, 30), date(2019, 12, 30), date(2015, 12, 31),
          date(2016, 1, 3), date(1, 1, 1), date(9999, 12, 31)]:
    ic = d.isocalendar()
    print("isocal", d, repr(ic), ic.year, ic.week, ic.weekday, tuple(ic), ic[0], ic[1:], len(ic),
          ic == (ic.year, ic.week, ic.weekday), date.fromisocalendar(*ic) == d)
ic = date(2024, 2, 29).isocalendar()
print("ic reduce", ic.__reduce__())
print("ic pickle", [type(pickle.loads(pickle.dumps(ic, p))).__name__ for p in range(6)])
print("ic copy", type(copy.copy(ic)).__name__, copy.deepcopy(ic))
print("ic new", repr(ic_type(1, 2, 3)), repr(ic_type(year=1, week=2, weekday=3)))
show("ic new bad", lambda: ic_type(1, 2))
show("ic new float", lambda: ic_type(1, 2, 3.0))

d = date(2024, 2, 29)
print("date basics", repr(d), str(d), d.year, d.month, d.day, d.isoformat(), d.ctime(), d.timetuple())
print("date fmt", format(d, ""), format(d, "%Y/%m/%d"), f"{d:%d.%m.%Y}", d.strftime("%a %A %b %B %j %U %W %w %u"))
print("date fmt", d.strftime("%G-W%V-%u %y %p %I %H:%M:%S.%f [%z] [%:z] [%Z] %%"))
show("strftime()", lambda: d.strftime())
show("strftime(1)", lambda: d.strftime(1))
show("strftime(format=1)", lambda: d.strftime(format=1))
show("strftime(nul)", lambda: d.strftime("ab\x00%Y"))
show("strftime(kw)", lambda: d.strftime(format="%Y"))
show("isoformat(1)", lambda: d.isoformat(1))
show("toordinal(1)", lambda: d.toordinal(1))
for label, fn in [
    ("d+1day", lambda: d + timedelta(days=1)),
    ("1day+d", lambda: timedelta(days=1) + d),
    ("d-1day", lambda: d - timedelta(days=1)),
    ("d+366", lambda: d + timedelta(days=366)),
    ("d-365*4", lambda: d - timedelta(days=365 * 4)),
    ("d+23h", lambda: d + timedelta(hours=23)),
    ("d+25h", lambda: d + timedelta(hours=25)),
    ("d-1us", lambda: d - timedelta(microseconds=1)),
    ("d-date", lambda: d - date(2023, 2, 28)),
    ("date-d", lambda: date(2023, 2, 28) - d),
    ("d+date", lambda: d + date(2023, 2, 28)),
    ("d+1", lambda: d + 1),
    ("d-1", lambda: d - 1),
    ("max+1", lambda: date.max + timedelta(1)),
    ("min-1", lambda: date.min - timedelta(1)),
    ("d+huge", lambda: d + timedelta(days=3 * 10**6)),
    ("d<1", lambda: d < 1),
    ("d==1", lambda: d == 1),
    ("d.replace()", lambda: d.replace()),
    ("d.replace(year=2023)", lambda: d.replace(year=2023)),
    ("d.replace(2025,3,1)", lambda: d.replace(2025, 3, 1)),
    ("d.replace(month=13)", lambda: d.replace(month=13)),
    ("d.replace(1,2,3,4)", lambda: d.replace(1, 2, 3, 4)),
    ("d.replace(x=1)", lambda: d.replace(x=1)),
    ("d.replace(year=None)", lambda: d.replace(year=None)),
]:
    show(label, fn)
print("date cmp", date(2024, 2, 28) < d, d <= d, d > date(2024, 1, 1), d >= d, d == date(2024, 2, 29), d != date(2024, 3, 1))
print("date sort", sorted([date(2024, 3, 1), d, date(1, 1, 1), date.max]))
print("date hash", hash(d) == hash(date(2024, 2, 29)), len({d, date(2024, 2, 29), date(2024, 3, 1)}))
print("date reduce", d.__reduce__(), date(1, 1, 1).__reduce__(), date(255, 2, 28).__reduce__())
print("date copy", copy.copy(d) == d, copy.deepcopy(d) == d)

# ── 4. tzinfo / timezone ─────────────────────────────────────────────────────
print("== timezone")
tz_ist = timezone(timedelta(hours=5, minutes=30))
tz_neg = timezone(timedelta(hours=-4, seconds=-30))
tz_named = timezone(timedelta(hours=2), "CEST")
tz_us = timezone(timedelta(microseconds=-1))
for tz in (timezone.utc, timezone.min, timezone.max, tz_ist, tz_neg, tz_named, tz_us,
           timezone(timedelta(0), "Z"), timezone(timedelta(0), ""), timezone(timedelta(seconds=-61))):
    print("tz", repr(tz), str(tz), tz.tzname(None), tz.utcoffset(None), tz.dst(None), tz.__getinitargs__(), tz.__reduce__())
print("tz utc", timezone(timedelta(0)) is timezone.utc, timezone(timedelta(hours=0)) is UTC,
      timezone(timedelta(0), "UTC") is UTC, timezone.utc.utcoffset(None) is timezone.utc.utcoffset(None))
print("tz eq", timezone(timedelta(0), "Z") == UTC, tz_ist == timezone(timedelta(minutes=330), "IST"), tz_ist != tz_neg, UTC == 1, UTC != None)
print("tz hash", hash(UTC), hash(tz_ist), hash(tz_named) == hash(timezone(timedelta(hours=2))))
for label, fn in [
    ("timezone()", lambda: timezone()),
    ("timezone(1)", lambda: timezone(1)),
    ("timezone(td,1)", lambda: timezone(timedelta(0), 1)),
    ("timezone(td,'x',1)", lambda: timezone(timedelta(0), "x", 1)),
    ("timezone(kw)", lambda: timezone(offset=timedelta(hours=1), name="X")),
    ("timezone(+24h)", lambda: timezone(timedelta(hours=24))),
    ("timezone(-24h)", lambda: timezone(-timedelta(hours=24))),
    ("timezone(max)", lambda: timezone(timedelta(hours=23, minutes=59, seconds=59, microseconds=999999))),
    ("timezone(-max)", lambda: timezone(-timedelta(hours=23, minutes=59, seconds=59, microseconds=999999))),
    ("timezone(MyTD)", lambda: timezone(MyTD(hours=3))),
    ("timezone(MyTD) offset type", lambda: type(timezone(MyTD(hours=3)).utcoffset(None)).__name__),
    ("utc.tzname(1)", lambda: UTC.tzname(1)),
    ("utc.utcoffset(date)", lambda: UTC.utcoffset(date(2024, 1, 1))),
    ("utc.dst(time)", lambda: UTC.dst(time())),
    ("utc.tzname()", lambda: UTC.tzname()),
    ("utc.fromutc(1)", lambda: UTC.fromutc(1)),
    ("utc.fromutc(naive)", lambda: UTC.fromutc(datetime(2024, 1, 1))),
    ("ist.fromutc(aware)", lambda: tz_ist.fromutc(datetime(2024, 1, 1, 20, tzinfo=tz_ist))),
    ("ist.fromutc(other tz)", lambda: tz_ist.fromutc(datetime(2024, 1, 1, tzinfo=UTC))),
    ("utc<utc", lambda: UTC < UTC),
    ("tzinfo().tzname(None)", lambda: tzinfo().tzname(None)),
    ("tzinfo().utcoffset(None)", lambda: tzinfo().utcoffset(None)),
    ("tzinfo().dst(None)", lambda: tzinfo().dst(None)),
    ("tzinfo().fromutc(1)", lambda: tzinfo().fromutc(1)),
    ("tzinfo().fromutc(dt)", lambda: tzinfo().fromutc(datetime(2024, 1, 1))),
    ("tzinfo().utcoffset()", lambda: tzinfo().utcoffset()),
    ("tzinfo().__reduce__()", lambda: tzinfo().__reduce__()),
]:
    show(label, fn)


class FixedTZ(tzinfo):
    def __init__(self, hours=0, dst_hours=0, name="FIX"):
        self.hours = hours
        self.dst_hours = dst_hours
        self.name = name

    def __getinitargs__(self):
        return (self.hours, self.dst_hours, self.name)

    def __repr__(self):
        return "FixedTZ(%r, %r, %r)" % (self.hours, self.dst_hours, self.name)

    def utcoffset(self, dt):
        return timedelta(hours=self.hours)

    def dst(self, dt):
        return timedelta(hours=self.dst_hours)

    def tzname(self, dt):
        return self.name


fixed = FixedTZ(3, 1, "CUSTOM")
print("custom reduce", fixed.__reduce__())
print("custom fromutc", fixed.fromutc(datetime(2024, 6, 1, 12, tzinfo=fixed)))
print("custom astimezone", datetime(2024, 6, 1, 12, tzinfo=UTC).astimezone(fixed))
for proto in range(6):
    rt = pickle.loads(pickle.dumps(fixed, proto))
    print("custom pickle", proto, rt, rt.__dict__)


class BadTZ(tzinfo):
    def __repr__(self):
        return "BadTZ()"

    def utcoffset(self, dt):
        return 5

    def dst(self, dt):
        return "x"

    def tzname(self, dt):
        return 7


class BigTZ(tzinfo):
    def __repr__(self):
        return "BigTZ()"

    def utcoffset(self, dt):
        return timedelta(hours=24)

    def dst(self, dt):
        return timedelta(hours=-24)

    def tzname(self, dt):
        return None


class NoneTZ(tzinfo):
    def __repr__(self):
        return "NoneTZ()"

    def utcoffset(self, dt):
        return None

    def dst(self, dt):
        return None

    def tzname(self, dt):
        return None


class PctTZ(tzinfo):
    def __repr__(self):
        return "PctTZ()"

    def utcoffset(self, dt):
        return timedelta(hours=1, seconds=1, microseconds=1)

    def dst(self, dt):
        return timedelta(0)

    def tzname(self, dt):
        return "A%Zb%%c"


base = datetime(2024, 2, 29, 13, 5, 9, 123456)
for tz in (BadTZ(), BigTZ(), NoneTZ(), PctTZ(), tzinfo()):
    name = type(tz).__name__
    aware = base.replace(tzinfo=tz)
    for label, fn in [
        ("utcoffset", lambda: aware.utcoffset()),
        ("dst", lambda: aware.dst()),
        ("tzname", lambda: aware.tzname()),
        ("isoformat", lambda: aware.isoformat()),
        ("str", lambda: str(aware)),
        ("timetuple", lambda: aware.timetuple()),
        ("utctimetuple", lambda: aware.utctimetuple()),
        ("strftime", lambda: aware.strftime("[%Z|%z|%:z|%f]")),
        ("time utcoffset", lambda: time(1, tzinfo=tz).utcoffset()),
        ("time isoformat", lambda: time(1, 2, 3, 4, tzinfo=tz).isoformat()),
        ("time strftime", lambda: time(1, 2, 3, 4, tzinfo=tz).strftime("[%Z|%z|%:z|%f|%H]")),
        ("fromutc", lambda: tz.fromutc(aware)),
        # A `None` offset falls back to local time, so only the tzinfo is shown.
        ("astimezone(UTC)", lambda: aware.astimezone(UTC).tzinfo),
        ("- naive", lambda: aware - base),
        ("== naive", lambda: aware == base),
        ("< UTC", lambda: aware < base.replace(tzinfo=UTC)),
        ("hash == naive", lambda: hash(aware) == hash(base)),
        ("timestamp", lambda: aware.timestamp()),
    ]:
        show("%s %s" % (name, label), fn)

# ── 5. time ──────────────────────────────────────────────────────────────────
print("== time")
print(repr(time.min), repr(time.max), repr(time.resolution), str(time.min), str(time.max))
for label, fn in [
    ("time()", lambda: time()),
    ("time(1)", lambda: time(1)),
    ("time(1,2,3,4,UTC)", lambda: time(1, 2, 3, 4, UTC)),
    ("time(1,2,3,4,None,5)", lambda: time(1, 2, 3, 4, None, 5)),
    ("time(1,2,3,4,5,6,7)", lambda: time(1, 2, 3, 4, 5, 6, 7)),
    ("time(x=1)", lambda: time(x=1)),
    ("time(1,hour=1)", lambda: time(1, hour=1)),
    ("time(minute=5)", lambda: time(minute=5)),
    ("time(1,tzinfo=1)", lambda: time(1, tzinfo=1)),
    ("time(fold=2)", lambda: time(fold=2)),
    ("time(fold=1.0)", lambda: time(fold=1.0)),
    ("time(-1)", lambda: time(-1)),
    ("time(24)", lambda: time(24)),
    ("time(0,60)", lambda: time(0, 60)),
    ("time(0,0,60)", lambda: time(0, 0, 60)),
    ("time(0,0,0,10**6)", lambda: time(0, 0, 0, 10**6)),
    ("time(0,0,0,-1)", lambda: time(0, 0, 0, -1)),
    ("time('1')", lambda: time("1")),
]:
    show(label, fn)
t_full = time(13, 5, 9, 123456, timezone.utc)
for t in (time(0, 0), time(0, 0, 1), time(1, 2, 0, 3), t_full, time(1, 30, fold=1), time(1, 30, tzinfo=tz_ist, fold=1)):
    print("time", repr(t), str(t), bool(t), t.hour, t.minute, t.second, t.microsecond, t.tzinfo, t.fold,
          t.utcoffset(), t.dst(), t.tzname())
for spec in ["auto", "hours", "minutes", "seconds", "milliseconds", "microseconds"]:
    print("time iso", spec, t_full.isoformat(spec), time(1, 2).isoformat(timespec=spec), time(1, 2, 3, 999).isoformat(spec))
show("time iso bad", lambda: t_full.isoformat("x"))
show("time iso int", lambda: t_full.isoformat(1))
show("time iso nul", lambda: t_full.isoformat("hours\x00"))
show("time iso 2 args", lambda: t_full.isoformat("auto", 1))
print("time fmt", format(t_full, ""), format(t_full, "%H:%M:%S.%f %z %:z %Z"), t_full.strftime("%Y-%m-%d %j %a %p %I"))
for text in [
    "04", "04:23", "0423", "04:23:01", "042301", "04:23:01.000384", "04:23:01,5", "04:23:01.123456Z",
    "04:23:01+05:30", "04:23:01-0400", "04:23:01+02:30:45.123456", "T04:23", "12:30.5", "12.5",
    "1230.5", "12,5", "12:30:45.1234567890", "12Z", "12+01", "12:00+00:00", "12:00-00:00",
    "12:00+0000.5", "12:00+00:00:01.5", "12:30:45-23:59:59.999999", "12:30:45.5Z", "12:30:45:5",
    "t12:00", "12:00Z ", "12:00z", "12:00+24:00", "12:00+23:60", "24:00", "1", "", "12:3", "12:30:",
    "12:30:45.", "12:30:45.123a", "12:3045", "1230:45", "12:30:45+", "12:30:45+5", "12:30:45+05:3",
    "12:30:45 ", "T", "TT12", "12\x00", "12:30\x00:45", "12:30:45.5-",
]:
    show("time.fromisoformat(%r)" % text, lambda: time.fromisoformat(text))
show("time.fromisoformat(1)", lambda: time.fromisoformat(1))
t_utc = time(12, 0, tzinfo=UTC)
t_p2 = time(14, 0, tzinfo=timezone(timedelta(hours=2)))
t_naive = time(12, 0)
print("time cmp", t_utc == t_p2, t_utc != t_p2, t_utc <= t_p2, t_naive == t_utc, t_naive != t_utc,
      time(1) < time(2), time(1, fold=1) == time(1), time(1, tzinfo=tz_ist) == time(1, tzinfo=tz_ist))
print("time hash", hash(t_utc) == hash(t_p2), hash(time(1, fold=1)) == hash(time(1)),
      hash(time(1, tzinfo=tz_ist, fold=1)) == hash(time(1, tzinfo=tz_ist)), hash(t_utc))
show("time naive<aware", lambda: t_naive < t_utc)
show("time<1", lambda: t_naive < 1)
show("time==1", lambda: t_naive == 1)
show("time+td", lambda: t_naive + timedelta(1))
print("time replace", repr(t_full.replace(hour=8, tzinfo=None, fold=1)), repr(t_full.replace()), repr(time(1).replace(tzinfo=tz_ist)))
show("time replace fold=-1", lambda: t_full.replace(fold=-1))
show("time replace bad tz", lambda: t_full.replace(tzinfo=1))
show("time replace hour=24", lambda: t_full.replace(hour=24))
print("time reduce", t_full.__reduce__(), time(1, 30, fold=1).__reduce_ex__(4), time(1, 30, fold=1).__reduce_ex__(3))
show("time reduce_ex()", lambda: t_full.__reduce_ex__())
show("time reduce_ex('x')", lambda: t_full.__reduce_ex__("x"))

# ── 6. datetime ──────────────────────────────────────────────────────────────
print("== datetime")
print(repr(datetime.min), repr(datetime.max), repr(datetime.resolution), str(datetime.min), str(datetime.max))
for label, fn in [
    ("datetime()", lambda: datetime()),
    ("datetime(1,2)", lambda: datetime(1, 2)),
    ("datetime(2024,1,1,1,2,3,4,UTC,1)", lambda: datetime(2024, 1, 1, 1, 2, 3, 4, UTC, 1)),
    ("datetime(kw)", lambda: datetime(year=2024, month=1, day=2, hour=3, minute=4, second=5, microsecond=6, tzinfo=UTC, fold=1)),
    ("datetime(2024,1,1,24)", lambda: datetime(2024, 1, 1, 24)),
    ("datetime(2024,1,1,tzinfo=5)", lambda: datetime(2024, 1, 1, tzinfo=5)),
    ("datetime(2024,1,1,x=5)", lambda: datetime(2024, 1, 1, x=5)),
    ("datetime(2024,2,30)", lambda: datetime(2024, 2, 30)),
    ("datetime(2024,1,1,fold=2)", lambda: datetime(2024, 1, 1, fold=2)),
]:
    show(label, fn)
dt1 = datetime(2024, 2, 29, 13, 5, 9, 123000, timezone(timedelta(hours=9)))
print("dt basics", repr(dt1), str(dt1), dt1.date(), dt1.time(), dt1.timetz(), dt1.ctime(), dt1.year, dt1.month, dt1.day,
      dt1.hour, dt1.minute, dt1.second, dt1.microsecond, dt1.tzinfo, dt1.fold)
for sep in ("T", " ", "x", "é"):
    for spec in ("auto", "hours", "minutes", "seconds", "milliseconds", "microseconds"):
        print("dt iso", repr(sep), spec, dt1.isoformat(sep, spec), datetime(2024, 1, 2, 3, 4).isoformat(sep=sep, timespec=spec))
show("dt iso sep int", lambda: dt1.isoformat(1))
show("dt iso sep long", lambda: dt1.isoformat("ab"))
show("dt iso sep kw long", lambda: dt1.isoformat(sep="ab"))
show("dt iso spec int", lambda: dt1.isoformat("T", 1))
show("dt iso spec bad", lambda: dt1.isoformat("T", "x"))
show("dt iso 3 args", lambda: dt1.isoformat("T", "auto", 1))
show("dt iso bad kw", lambda: dt1.isoformat(x=1))
for text in [
    "2024-02-29", "20240229", "2024-02-29T13:05", "2024-02-29 13:05:09.123456Z", "2024-02-29t13:05:09+09:00",
    "2024-W09-4T08:00:00-05:00", "20240229T130509Z", "2024-W09T08", "2024W09T08:30", "2024W094T08",
    "2024-W09-0000", "2024W090000", "2024W0900000", "2024-02-29é13:05", "2024-02-29T13:05:09.5+05:30:15",
    "2024-02-29T24:00", "2024-02-30T10:00", "2024-02-29T", "2024-02-29T13:05:09+24:00", "2024-02-2913:05",
    "2024-W01-", "2024-02", "short", "", "2024-02-29T13:05:09+0530", "2024-02-29T1305", "2024-02-29T13",
    "2024-02-29T13:05:09.123456789", "2024-02-29T13:05:09-00:00",
]:
    show("dt.fromisoformat(%r)" % text, lambda: datetime.fromisoformat(text))
show("dt.fromisoformat(1)", lambda: datetime.fromisoformat(1))
show("dt.fromisoformat(kw)", lambda: datetime.fromisoformat(date_string="2024-01-01"))
for label, fn in [
    ("combine", lambda: datetime.combine(date(2024, 5, 6), time(7, 8, 9, tzinfo=UTC))),
    ("combine tz None", lambda: datetime.combine(date(2024, 5, 6), time(7, 8, 9, tzinfo=UTC), tzinfo=None)),
    ("combine kw", lambda: datetime.combine(date=date(2024, 1, 1), time=time(2, fold=1), tzinfo=tz_ist)),
    ("combine dt", lambda: datetime.combine(dt1, time(1))),
    ("combine bad date", lambda: datetime.combine(1, time())),
    ("combine bad time", lambda: datetime.combine(date(2024, 1, 1), 1)),
    ("combine bad tz", lambda: datetime.combine(date(2024, 1, 1), time(1), 5)),
    ("combine()", lambda: datetime.combine()),
    ("fromordinal", lambda: datetime.fromordinal(738945)),
    ("fromisocalendar", lambda: datetime.fromisocalendar(2024, 9, 4)),
    ("replace", lambda: dt1.replace(year=2025, day=28, tzinfo=UTC, fold=1)),
    ("replace()", lambda: dt1.replace()),
    ("replace fold=2", lambda: dt1.replace(fold=2)),
    ("replace tz=1", lambda: dt1.replace(tzinfo=1)),
    ("replace 9 pos", lambda: dt1.replace(1, 2, 3, 4, 5, 6, 7, None, 1)),
    ("replace 10", lambda: dt1.replace(1, 2, 3, 4, 5, 6, 7, 8, 9, 10)),
    ("replace bad kw", lambda: dt1.replace(x=1)),
    ("timetuple", lambda: dt1.timetuple()),
    ("utctimetuple", lambda: dt1.utctimetuple()),
    ("naive utctimetuple", lambda: base.utctimetuple()),
    ("utctimetuple overflow", lambda: datetime(1, 1, 1, tzinfo=timezone(timedelta(hours=1))).utctimetuple()),
    ("timestamp aware", lambda: dt1.timestamp()),
    ("timestamp min", lambda: datetime(1, 1, 1, tzinfo=UTC).timestamp()),
    ("timestamp max", lambda: datetime.max.replace(tzinfo=UTC).timestamp()),
    ("timestamp +1h", lambda: datetime(1, 1, 1, tzinfo=timezone(timedelta(hours=1))).timestamp()),
    ("astimezone UTC", lambda: dt1.astimezone(UTC)),
    ("astimezone ist", lambda: dt1.astimezone(tz_ist)),
    ("astimezone same", lambda: dt1.astimezone(dt1.tzinfo) is dt1),
    ("astimezone bad", lambda: dt1.astimezone(1)),
    ("astimezone bad kw", lambda: dt1.astimezone(x=1)),
    ("astimezone overflow", lambda: datetime(1, 1, 1, tzinfo=timezone(timedelta(hours=1))).astimezone(UTC)),
]:
    show(label, fn)
for ts in [0, 1, -1, 0.5, -1.5, 1.0000005, 1.0000015, -0.0000005, 1709211909.123456, True, 2**31]:
    show("fromtimestamp(%r, UTC)" % (ts,), lambda: datetime.fromtimestamp(ts, UTC))
for ts in ["x", float("nan"), float("inf"), 1e200, 2**70]:
    show("fromtimestamp(%r, UTC)" % (ts,), lambda: datetime.fromtimestamp(ts, UTC))
show("fromtimestamp tz kw", lambda: datetime.fromtimestamp(timestamp=86400.25, tz=tz_ist))
show("fromtimestamp bad tz", lambda: datetime.fromtimestamp(0, 5))
show("fromtimestamp()", lambda: datetime.fromtimestamp())
show("fromtimestamp custom tz", lambda: datetime.fromtimestamp(86400, fixed))
show("date.fromtimestamp('x')", lambda: date.fromtimestamp("x"))
show("date.fromtimestamp(nan)", lambda: date.fromtimestamp(float("nan")))
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    print("utcfromtimestamp", repr(datetime.utcfromtimestamp(1709211909.5)), repr(datetime.utcfromtimestamp(-1)))
    print("utcnow", type(datetime.utcnow()).__name__)
    show("utcfromtimestamp()", lambda: datetime.utcfromtimestamp())
    show("utcfromtimestamp(kw)", lambda: datetime.utcfromtimestamp(ts=1))
    show("utcnow(1)", lambda: datetime.utcnow(1))
for w in caught:
    print("warning", w.category.__name__, w.message)
now_utc = datetime.now(UTC)
print("now", type(now_utc).__name__, now_utc.tzinfo is UTC, now_utc.year >= 2024, now_utc.fold)
print("now tz", datetime.now(tz=tz_ist).tzinfo is tz_ist, datetime.now(fixed).tzinfo is fixed)
show("now bad", lambda: datetime.now(1))
show("now 2 args", lambda: datetime.now(1, 2))
print("today", type(date.today()).__name__, type(datetime.today()).__name__)

dt_u = datetime(2024, 1, 1, 0, 0, tzinfo=UTC)
dt_p2 = datetime(2024, 1, 1, 2, 0, tzinfo=timezone(timedelta(hours=2)))
dt_n = datetime(2024, 1, 1, 0, 0)
d_plain = date(2024, 1, 1)
for label, fn in [
    ("u+3h", lambda: dt_u + timedelta(hours=3)),
    ("30m+u", lambda: timedelta(minutes=30) + dt_u),
    ("u-1us", lambda: dt_u - timedelta(microseconds=1)),
    ("p2-u", lambda: dt_p2 - dt_u),
    ("u-p2", lambda: dt_u - dt_p2),
    ("n-n", lambda: dt_n - datetime(2023, 12, 31, 23, 59, 59, 999999)),
    ("n-u", lambda: dt_n - dt_u),
    ("n+1", lambda: dt_n + 1),
    ("n-date", lambda: dt_n - d_plain),
    ("date-n", lambda: d_plain - dt_n),
    ("max+1us", lambda: datetime.max + timedelta(microseconds=1)),
    ("min-1us", lambda: datetime.min - timedelta(microseconds=1)),
    ("max-min", lambda: datetime.max - datetime.min),
    ("u==p2", lambda: dt_u == dt_p2),
    ("u<p2", lambda: dt_u < dt_p2),
    ("u<=p2", lambda: dt_u <= dt_p2),
    ("n==u", lambda: dt_n == dt_u),
    ("n!=u", lambda: dt_n != dt_u),
    ("n<u", lambda: dt_n < dt_u),
    ("date==n", lambda: d_plain == dt_n),
    ("n==date", lambda: dt_n == d_plain),
    ("date!=n", lambda: d_plain != dt_n),
    ("n<date", lambda: dt_n < d_plain),
    ("date<n", lambda: d_plain < dt_n),
    ("date>=n", lambda: d_plain >= dt_n),
    ("date.__eq__(n)", lambda: date.__eq__(d_plain, dt_n)),
    ("n==1", lambda: dt_n == 1),
    ("n<1", lambda: dt_n < 1),
]:
    show(label, fn)
print("dt hash", hash(dt_u) == hash(dt_p2), hash(dt_u), hash(dt_u) == hash(timedelta(days=d_plain.toordinal())),
      hash(dt_n) == hash(datetime(2024, 1, 1)), hash(dt_n.replace(fold=1)) == hash(dt_n))
print("dt sort", sorted([dt_p2 + timedelta(hours=1), dt_u - timedelta(1), dt_u]))
print("dt copy", copy.copy(dt1) == dt1, copy.deepcopy(dt1) == dt1, copy.copy(UTC) is UTC, copy.deepcopy(UTC) is UTC)
print("dt reduce", dt1.__reduce__(), dt_n.replace(fold=1).__reduce_ex__(4), dt_n.replace(fold=1).__reduce_ex__(2))
show("dt reduce_ex()", lambda: dt1.__reduce_ex__())
show("dt reduce(1)", lambda: dt1.__reduce__(1))

# strptime
for text, fmt in [
    ("2024-02-29 13:05:09.045000", "%Y-%m-%d %H:%M:%S.%f"),
    ("29 Feb 2024 01:05 PM", "%d %b %Y %I:%M %p"),
    ("February 29, 2024 12:30 AM", "%B %d, %Y %I:%M %p"),
    ("24-060", "%y-%j"),
    ("2024-W09-4", "%G-W%V-%u"),
    ("2024-02-29 13:05:09+0530", "%Y-%m-%d %H:%M:%S%z"),
    ("2024-02-29 13:05:09-05:30:15", "%Y-%m-%d %H:%M:%S%z"),
    ("2024-02-29 13:05:09Z", "%Y-%m-%d %H:%M:%S%z"),
    ("2024-02-29 13:05:09+0000", "%Y-%m-%d %H:%M:%S%z"),
    ("2024-02-29 13:05:09+0000 UTC", "%Y-%m-%d %H:%M:%S%z %Z"),
    ("100% 2024-03-01", "100%% %Y-%m-%d"),
    ("2024/02/29", "%Y-%m-%d"),
    ("2024-02-29 extra", "%Y-%m-%d"),
    ("2023-02-29", "%Y-%m-%d"),
]:
    show("strptime(%r, %r)" % (text, fmt), lambda: datetime.strptime(text, fmt))
show("strptime(1, fmt)", lambda: datetime.strptime(1, "%Y"))
show("strptime(s, 1)", lambda: datetime.strptime("2024", 1))
show("strptime(s)", lambda: datetime.strptime("2024"))
show("strptime(kw)", lambda: datetime.strptime(s="2024", f="%Y"))

# ── 7. fold and DST-aware tzinfo subclasses (PEP 495) ────────────────────────
print("== fold")
ZERO = timedelta(0)
HOUR = timedelta(hours=1)


def first_sunday_on_or_after(dt):
    return dt + timedelta(days=(6 - dt.weekday()) % 7)


class Eastern(tzinfo):
    """US Eastern rules since 2007, fold-aware, base-class fromutc()."""

    def __repr__(self):
        return "Eastern()"

    def utcoffset(self, dt):
        return timedelta(hours=-5) + self.dst(dt)

    def dst(self, dt):
        if dt is None or dt.tzinfo is None:
            return ZERO
        start = first_sunday_on_or_after(datetime(dt.year, 3, 8, 2))
        end = first_sunday_on_or_after(datetime(dt.year, 11, 1, 2))
        naive = dt.replace(tzinfo=None)
        if start + HOUR <= naive < end - HOUR:
            return HOUR
        if end - HOUR <= naive < end:
            return ZERO if dt.fold else HOUR
        if start <= naive < start + HOUR:
            return HOUR if dt.fold else ZERO
        return ZERO

    def tzname(self, dt):
        return "EDT" if self.dst(dt) else "EST"


class FoldingEastern(Eastern):
    """The same rules with the documentation's fold-setting fromutc()."""

    def __repr__(self):
        return "FoldingEastern()"

    def fromutc(self, dt):
        assert dt.tzinfo is self
        start = first_sunday_on_or_after(datetime(dt.year, 3, 8, 2)).replace(tzinfo=self)
        end = first_sunday_on_or_after(datetime(dt.year, 11, 1, 2)).replace(tzinfo=self)
        std_time = dt + timedelta(hours=-5)
        dst_time = std_time + HOUR
        if end <= dst_time < end + HOUR:
            return std_time.replace(fold=1)
        if std_time < start or dst_time >= end:
            return std_time
        if start <= std_time < end - HOUR:
            return dst_time
        return std_time


for tz in (Eastern(), FoldingEastern()):
    for hour in range(4, 8):
        u = datetime(2024, 11, 3, hour, 30, tzinfo=UTC)
        local = u.astimezone(tz)
        print("fall", repr(tz), u.time(), repr(local), local.tzname(), local.utcoffset(), local.dst(),
              local.astimezone(UTC) == u, local.timestamp() == u.timestamp())
    for hour in range(5, 9):
        u = datetime(2024, 3, 10, hour, 30, tzinfo=UTC)
        local = u.astimezone(tz)
        print("spring", repr(tz), u.time(), repr(local), local.tzname(), local.utcoffset(), local.dst())
east = FoldingEastern()
amb0 = datetime(2024, 11, 3, 1, 30, tzinfo=east)
amb1 = amb0.replace(fold=1)
print("ambiguous", amb0.utcoffset(), amb1.utcoffset(), amb0.tzname(), amb1.tzname(), amb0 == amb1, hash(amb0) == hash(amb1))
print("ambiguous utc", amb0.astimezone(UTC), amb1.astimezone(UTC), amb1 - amb0, amb0.timestamp(), amb1.timestamp())
utc_equiv = amb0.astimezone(UTC)
print("pep495 eq", amb0 == utc_equiv, utc_equiv == amb0, amb0 != utc_equiv, amb1 == amb1.astimezone(UTC))
gap = datetime(2024, 3, 10, 2, 30, tzinfo=east)
print("gap", gap.utcoffset(), gap.replace(fold=1).utcoffset(), gap.astimezone(UTC), gap.replace(fold=1).astimezone(UTC))
print("naive fold", datetime(2024, 11, 3, 1, 30, fold=1) == datetime(2024, 11, 3, 1, 30), repr(amb1), str(amb1))
print("time fold", repr(amb1.time()), repr(amb1.timetz()), amb1.timetz().fold)
show("tzinfo.fromutc inconsistent", lambda: type("Bad", (tzinfo,), {
    "utcoffset": lambda self, dt: HOUR,
    "dst": lambda self, dt: None if dt.hour == 1 else ZERO,
})().fromutc(datetime(2024, 1, 1, 0, tzinfo=None)))


class DstNone(tzinfo):
    def utcoffset(self, dt):
        return HOUR

    def dst(self, dt):
        return None if dt.hour == 1 else ZERO


dn = DstNone()
show("fromutc dst None", lambda: dn.fromutc(datetime(2024, 1, 1, 1, tzinfo=dn)))
show("fromutc dst inconsistent", lambda: dn.fromutc(datetime(2024, 1, 1, 0, tzinfo=dn)))

# ── 8. Subclassing ───────────────────────────────────────────────────────────
print("== subclasses")


class SubD(date):
    def __repr__(self):
        return "SubD<%s>" % date.isoformat(self)


class SubT(time):
    pass


class SubDT(datetime):
    extra = "x"


class IsoDT(datetime):
    def isoformat(self, sep="T", timespec="auto"):
        return "ISO:" + datetime.isoformat(self, sep, timespec)

    def timetuple(self):
        return datetime(2000, 1, 1).timetuple()


class NewDT(datetime):
    def __new__(cls, *args, **kwargs):
        print("  NewDT.__new__", args, sorted(kwargs))
        return super().__new__(cls, *args, **kwargs)


sd = SubD(2024, 1, 2)
st = SubT(1, 2)
sdt = SubDT(2024, 1, 2, 3, 4)
print("SubD", repr(sd), str(sd), type(SubD.fromordinal(sd.toordinal())).__name__, type(sd.replace(day=3)).__name__,
      type(sd + timedelta(1)).__name__, type(sd - timedelta(1)).__name__, type(SubD.fromisoformat("2024-01-02")).__name__,
      type(SubD.fromisocalendar(2024, 1, 2)).__name__, type(sd - date(2024, 1, 1)).__name__)
print("SubT", repr(st), str(st), type(st.replace(hour=3)).__name__, type(SubT.fromisoformat("01:02")).__name__,
      st == time(1, 2), hash(st) == hash(time(1, 2)))
print("SubDT", repr(sdt), str(sdt), type(sdt.replace(hour=5)).__name__, type(SubDT.combine(sd, st)).__name__,
      type(sdt + timedelta(1)).__name__, type(sdt - timedelta(1)).__name__, type(sdt - sdt).__name__,
      type(SubDT.strptime("2024-01-02", "%Y-%m-%d")).__name__, type(SubDT.fromisoformat("2024-01-02")).__name__,
      type(sdt.date()).__name__, type(sdt.time()).__name__, type(SubDT.fromtimestamp(0, UTC)).__name__,
      type(SubDT.now(UTC)).__name__, type(sdt.replace(tzinfo=UTC).astimezone(tz_ist)).__name__)
idt = IsoDT(2024, 1, 2, 3, 4)
print("IsoDT", str(idt), idt.strftime("%Y-%m-%d"), format(idt, "%j"), format(idt, ""), repr(idt))
print("NewDT add")
ndt = NewDT(2024, 1, 2, tzinfo=UTC)
print(" ", repr(ndt + timedelta(hours=1)))
print("NewDT replace (no __new__)")
print(" ", repr(ndt.replace(hour=5)))
print("NewDT fromisoformat")
print(" ", repr(NewDT.fromisoformat("2024-01-02T03:04:05+01:00")))
print("NewDT strptime")
print(" ", repr(NewDT.strptime("2024-01-02 03:04 +0100", "%Y-%m-%d %H:%M %z")))
print("NewDT combine")
print(" ", repr(NewDT.combine(date(2024, 1, 2), time(3, fold=1))))

# ── 9. Pickle ────────────────────────────────────────────────────────────────
print("== pickle")
objs = [
    timedelta(0), timedelta(days=-2, seconds=3600, microseconds=42), timedelta.max, timedelta.min,
    date(2024, 1, 15), date(1, 1, 1), date(9999, 12, 31), date(255, 2, 28), date(256, 12, 31),
    time(0, 0), time(12, 30, 45, 123456), time(23, 59, 59, 999999), time(1, 30, fold=1),
    time(12, 30, tzinfo=timezone(timedelta(hours=9))), time(1, 30, tzinfo=UTC, fold=1),
    datetime(2024, 1, 15, 12, 30, 45, 123456), datetime(1, 1, 1), datetime(9999, 12, 31, 23, 59, 59, 999999),
    datetime(2024, 1, 15, 12, 30, tzinfo=UTC), datetime(2024, 1, 15, 12, 30, tzinfo=timezone(timedelta(hours=9), "JST")),
    datetime(2024, 11, 3, 1, 30, fold=1), datetime(2024, 11, 3, 1, 30, tzinfo=UTC, fold=1),
    timezone.utc, timezone.min, timezone.max, timezone(timedelta(hours=-5)), timezone(timedelta(minutes=1), "M"),
    timezone(timedelta(0), "ZERO"),
]
for obj in objs:
    for proto in range(pickle.HIGHEST_PROTOCOL + 1):
        data = pickle.dumps(obj, proto)
        rt = pickle.loads(data)
        assert type(rt) is type(obj) and rt == obj, (obj, proto)
        extra = rt.fold if isinstance(obj, (datetime, time)) else ""
        print("pickle", repr(obj), proto, data.hex(), extra)
for proto in range(6):
    print("utc singleton", proto, pickle.loads(pickle.dumps(UTC, proto)) is UTC,
          pickle.loads(pickle.dumps(timezone(timedelta(0)), proto)) is UTC)
for state in [b"\x07\xe8\x01\x0f", "\x07\xe8\x01\x0f", b"\x07\xe8\x0d\x0f", b"\x07\xe8\x02\x1e", bytearray(b"\x07\xe8\x01\x0f"), "Ā\x00\x01\x01"]:
    show("date(%r)" % (state,), lambda: date(state))
for args in [(b"\x0c\x1e\x2d\x01\xe2\x40",), (b"\x8c\x1e\x2d\x01\xe2\x40",), (b"\x0c\x1e\x2d\x01\xe2\x40", UTC),
             (b"\x0c\x1e\x2d\x01\xe2\x40", 1), (b"\x18\x1e\x2d\x01\xe2\x40",), ("\x0c\x1e\x2d\x01\xe2\x40",)]:
    show("time" + repr(args), lambda: time(*args))
for args in [(b"\x07\xe8\x01\x0f\x0c\x1e\x2d\x01\xe2\x40",), (b"\x07\xe8\x81\x0f\x0c\x1e\x2d\x01\xe2\x40",),
             (b"\x07\xe8\x01\x0f\x0c\x1e\x2d\x01\xe2\x40", UTC), (b"\x07\xe8\x01\x0f\x0c\x1e\x2d\x01\xe2\x40", 1),
             (b"\x07\xe8\x0d\x0f\x0c\x1e\x2d\x01\xe2\x40",), (b"\x07\xe8\x01\x0f\x0c\x1e\x3d\x01\xe2\x40",)]:
    show("datetime" + repr(args), lambda: datetime(*args))
print("fold rt", pickle.loads(pickle.dumps(datetime(2024, 11, 3, 1, 30, fold=1), 4)).fold,
      pickle.loads(pickle.dumps(datetime(2024, 11, 3, 1, 30, fold=1), 3)).fold,
      pickle.loads(pickle.dumps(time(1, 30, fold=1), 5)).fold, pickle.loads(pickle.dumps(time(1, 30, fold=1), 2)).fold)
bundle = (date(2024, 1, 15), datetime(2024, 1, 15, tzinfo=UTC), time(1, 2, tzinfo=UTC), timedelta(3), UTC, tz_named)
for proto in range(6):
    data = pickle.dumps(bundle, proto)
    print("bundle", proto, data.hex(), pickle.loads(data) == bundle)
sub = SubDT(2024, 1, 15, 1, 2, 3, 4, tzinfo=UTC, fold=1)
sub.note = "kept?"
for proto in range(6):
    rt = pickle.loads(pickle.dumps(sub, proto))
    print("sub pickle", proto, type(rt).__name__, rt == sub, rt.fold, hasattr(rt, "note"))
print("getstate", sub.__getstate__(), date(2024, 1, 1).__getstate__(), UTC.__getstate__(), tzinfo().__getstate__())
