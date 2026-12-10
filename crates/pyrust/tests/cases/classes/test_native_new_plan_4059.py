# Regression for issue #4059: a class whose `__new__` is a registered native
# built-in and whose `__init__` is `object.__init__` (the `datetime` classes,
# their plain subclasses, ...) constructs through a call-site plan that calls
# that `__new__` directly.  Every construction below is driven several times
# from the same call site so the plan is cached before the observed call, and
# every deviation (a custom `__init__` / `__new__`, a finalizer, a metaclass
# `__call__`, class mutation, profiling, monitoring) must keep CPython's
# behaviour.
import copy
import gc
import pickle
import sys
from datetime import date, datetime, time, timedelta, timezone, tzinfo
from decimal import Decimal
from fractions import Fraction


def show_error(label, fn):
    try:
        value = fn()
    except Exception as exc:  # noqa: BLE001 - the wording is the point
        print(label, type(exc).__name__, exc)
    else:
        print(label, "ok", repr(value))


def call_label(name, args, kwargs):
    # Each value is repr'd on its own (not through a container repr).
    parts = [repr(arg) for arg in args]
    parts += [f"{key}={value!r}" for key, value in sorted(kwargs.items())]
    return f"{name}({', '.join(parts)})"


# --- the datetime classes: positional, keyword, arity and value errors -------
def make_dates(n):
    return [date(2024, 1, day) for day in range(1, n + 1)]


def make_dates_kw(n):
    return [date(year=2024, month=2, day=day) for day in range(1, n + 1)]


def make_datetimes(n):
    return [datetime(2024, 3, 4, 5, 6, 7, us) for us in range(n)]


def make_datetimes_kw(n):
    return [
        datetime(2024, 3, 4, hour=5, minute=6, second=7, microsecond=us, fold=1)
        for us in range(n)
    ]


def make_times(n):
    return [time(hour, 30, 15, 999) for hour in range(n)]


def make_times_kw(n):
    return [time(hour=hour, minute=1, tzinfo=timezone.utc) for hour in range(n)]


def make_deltas(n):
    return [timedelta(days, 3600, 5) for days in range(n)]


def make_deltas_kw(n):
    return [timedelta(weeks=1, days=days, hours=1.5, milliseconds=2) for days in range(n)]


print("dates", make_dates(4))
print("dates_kw", make_dates_kw(3))
print("datetimes", make_datetimes(3))
print("datetimes_kw", [(d, d.fold) for d in make_datetimes_kw(3)])
print("times", make_times(3))
print("times_kw", make_times_kw(3))
print("deltas", make_deltas(3))
print("deltas_kw", make_deltas_kw(3))
print("types", [type(x).__name__ for x in (make_dates(1)[0], make_datetimes(1)[0],
                                          make_times(1)[0], make_deltas(1)[0])])


def date_call(*args, **kwargs):
    return date(*args, **kwargs)


def datetime_call(*args, **kwargs):
    return datetime(*args, **kwargs)


def time_call(*args, **kwargs):
    return time(*args, **kwargs)


def delta_call(*args, **kwargs):
    return timedelta(*args, **kwargs)


def date_positional(a, b, c):
    return date(a, b, c)


for _ in range(3):
    date_positional(2024, 1, 1)
show_error("date month", lambda: date_positional(2024, 13, 1))
show_error("date day", lambda: date_positional(2024, 2, 30))
show_error("date year", lambda: date_positional(0, 1, 1))
show_error("date str", lambda: date_positional("2024", 1, 1))
show_error("date float", lambda: date_positional(2024.0, 1, 1))
show_error("date ok after errors", lambda: date_positional(2024, 2, 29))

for args, kwargs in [
    ((), {}),
    ((2024,), {}),
    ((2024, 1), {}),
    ((2024, 1, 2, 3), {}),
    ((2024, 1), {"day": 2}),
    ((2024, 1, 2), {"day": 2}),
    ((), {"year": 2024, "month": 1, "day": 2, "extra": 1}),
    ((), {"month": 1, "day": 2}),
]:
    show_error(call_label("date", args, kwargs), lambda: date_call(*args, **kwargs))

for args, kwargs in [
    ((), {}),
    ((2024,), {}),
    ((2024, 1, 2, 24), {}),
    ((2024, 1, 2, 0, 60), {}),
    ((2024, 1, 2, 0, 0, 60), {}),
    ((2024, 1, 2, 0, 0, 0, 1000000), {}),
    ((2024, 1, 2, 0, 0, 0, 0, 1), {}),
    ((2024, 1, 2), {"fold": 2}),
    ((2024, 1, 2, 0, 0, 0, 0, None, 0, 9), {}),
    ((2024, 1, 2), {"tzinfo": timezone(timedelta(hours=-3), "X")}),
]:
    show_error(call_label("datetime", args, kwargs), lambda: datetime_call(*args, **kwargs))

for args, kwargs in [
    ((), {}),
    ((24,), {}),
    ((1, 60), {}),
    ((1, 2, 3, 4, 5), {}),
    ((1, 2, 3, 4, None, 0, 9), {}),
    ((), {"fold": 1}),
    ((), {"fold": -1}),
    ((), {"hour": "1"}),
]:
    show_error(call_label("time", args, kwargs), lambda: time_call(*args, **kwargs))

for args, kwargs in [
    ((), {}),
    ((1, 2, 3, 4, 5, 6, 7), {}),
    ((1, 2, 3, 4, 5, 6, 7, 8), {}),
    (("x",), {}),
    ((), {"days": 10**10}),
    ((), {"seconds": 1.5, "microseconds": -1}),
    ((), {"fortnights": 1}),
    ((0.5, 0.25), {}),
]:
    show_error(call_label("timedelta", args, kwargs), lambda: delta_call(*args, **kwargs))

for _ in range(3):
    show_error("tz", lambda: timezone(timedelta(hours=1), "CET"))
show_error("tz bad", lambda: timezone(timedelta(hours=25)))
show_error("tz utc", lambda: timezone(timedelta(0)) is timezone.utc)


# --- other native `__new__` classes ------------------------------------------
def make_misc():
    return [(Decimal("1.25"), Fraction(3, 6), Fraction("1/3")) for _ in range(3)]


print("misc", make_misc()[-1])
show_error("decimal bad", lambda: Decimal("x"))
show_error("fraction zero", lambda: Fraction(1, 0))


# --- subclasses ----------------------------------------------------------------
class D(date):
    pass


def make_d(n):
    return [D(2024, 1, day) for day in range(1, n + 1)]


ds = make_d(3)
print("D", [(type(d).__name__, d.day, isinstance(d, date)) for d in ds])
ds[0].note = "has dict"
print("D dict", ds[0].note, D(2024, 1, 2) == date(2024, 1, 2))
print("D kw", [type(x).__name__ for x in [D(year=2024, month=5, day=6) for _ in range(3)]])

init_log = []


class DInit(date):
    def __init__(self, *args, **kwargs):
        init_log.append((type(self).__name__, args, sorted(kwargs.items())))


def make_dinit():
    return [DInit(2024, 1, day) for day in range(1, 4)]


print("DInit", make_dinit(), init_log)
init_log.clear()
print("DInit kw", [DInit(2024, 1, day=day) for day in range(1, 3)], init_log)
init_log.clear()


class DInitBad(date):
    def __init__(self, *args):
        return 5


for _ in range(2):
    show_error("DInitBad", lambda: DInitBad(2024, 1, 2))


class DForeign(date):
    def __new__(cls, *args):
        return date(2000, 1, 1)

    def __init__(self, *args):
        init_log.append("DForeign.__init__ must not run")


def make_dforeign():
    return [DForeign(2024, 1, day) for day in range(1, 4)]


print("DForeign", [(type(x).__name__, str(x)) for x in make_dforeign()], init_log)


class DSubNew(date):
    def __new__(cls, *args):
        return DSubChild(*args)


class DSubChild(DSubNew):
    __new__ = date.__new__

    def __init__(self, *args):
        init_log.append(("DSubChild.__init__", args))


def make_dsub():
    return [DSubNew(2024, 1, day) for day in range(1, 3)]


print("DSubNew", [(type(x).__name__, str(x)) for x in make_dsub()], init_log)
init_log.clear()

del_log = []


class DDel(date):
    def __del__(self):
        del_log.append(self.day)


def make_ddel():
    for day in range(1, 4):
        DDel(2024, 1, day)


make_ddel()
gc.collect()
print("DDel", sorted(del_log))

meta_log = []


class Meta(type):
    def __call__(cls, *args, **kwargs):
        meta_log.append(("call", cls.__name__, args))
        return super().__call__(*args, **kwargs)


class DMeta(date, metaclass=Meta):
    pass


def make_dmeta():
    return [DMeta(2024, 1, day) for day in range(1, 4)]


print("DMeta", [type(x).__name__ for x in make_dmeta()], meta_log)


class DSlots(date):
    __slots__ = ("tag",)


def make_dslots():
    out = []
    for day in range(1, 4):
        obj = DSlots(2024, 1, day)
        obj.tag = day
        out.append((obj.tag, hasattr(obj, "__dict__")))
    return out


print("DSlots", make_dslots())


class DTime(time):
    pass


class DDelta(timedelta):
    pass


class DDateTime(datetime):
    pass


def make_subs():
    return [
        (DTime(1, 2), DDelta(1, 2), DDateTime(2024, 1, 2, 3))
        for _ in range(3)
    ]


print("subs", [[type(x).__name__ for x in row] for row in make_subs()][-1])
show_error("date.__new__(datetime)", lambda: date.__new__(datetime, 2024, 1, 2))


# --- class mutation after the call site is warm --------------------------------
class M(date):
    pass


def make_m(day):
    return M(2024, 1, day)


print("M warm", [type(make_m(day)).__name__ for day in range(1, 4)])
M.__new__ = staticmethod(lambda cls, *args: ("patched", cls.__name__, args))
print("M patched new", make_m(5))
del M.__new__
print("M restored new", type(make_m(6)).__name__, make_m(6))
M.__init__ = lambda self, *args: init_log.append(("M init", args))
print("M patched init", type(make_m(7)).__name__, init_log)
init_log.clear()
del M.__init__
print("M restored init", type(make_m(8)).__name__, init_log)


class M2(date):
    pass


def make_m2(day):
    return M2(2024, 1, day)


for day in range(1, 4):
    make_m2(day)
M2.__init__ = lambda self, *args: init_log.append(("M2 init", args))
print("M2 patched init", make_m2(9), init_log)
init_log.clear()
M2.__init__ = object.__init__
print("M2 object init", make_m2(10), init_log)
date.__new__  # a read is not a mutation
print("M2 again", make_m2(11), type(make_m2(11)).__name__)


class Base(date):
    pass


class Leaf(Base):
    pass


def make_leaf(day):
    return Leaf(2024, 1, day)


for day in range(1, 4):
    make_leaf(day)
Base.__init__ = lambda self, *args: init_log.append(("Base init", type(self).__name__))
print("Leaf after base patch", make_leaf(4), init_log)
init_log.clear()
del Base.__init__
print("Leaf after base restore", make_leaf(5), init_log)


# --- mutation while the native `__new__` runs -----------------------------------
class Mid(date):
    pass


class PatchingIndex:
    def __init__(self, value, action):
        self.value = value
        self.action = action

    def __index__(self):
        self.action()
        return self.value


def make_mid(month):
    return Mid(2024, month, 1)


for _ in range(3):
    make_mid(1)


def patch_mid_init():
    Mid.__init__ = lambda self, *args: init_log.append(("Mid init", len(args)))


print("Mid patched mid-new", make_mid(PatchingIndex(2, patch_mid_init)), init_log)
init_log.clear()
del Mid.__init__
print("Mid restored", make_mid(3), init_log)


# --- re-entrant constructions and errors inside `__new__` ----------------------
nested = []


class NestingIndex:
    def __init__(self, value):
        self.value = value

    def __index__(self):
        nested.append(date(1999, 12, 31))
        nested.append(D(2001, 2, 3))
        nested.append(timedelta(days=self.value))
        nested.append(datetime(2020, self.value, 1, tzinfo=timezone.utc))
        return self.value


class RaisingIndex:
    def __index__(self):
        raise ValueError("boom from __index__")


class InnerErrorIndex:
    def __index__(self):
        try:
            date(2024, 13, 1)
        except ValueError as exc:
            nested.append(str(exc))
        return 7


def build(month):
    return date(2024, month, 2)


def build_d(month):
    return D(2024, month, 2)


for _ in range(3):
    build(1)
    build_d(1)
print("nested", build(NestingIndex(5)), build_d(NestingIndex(6)), nested)
nested.clear()
for _ in range(3):
    show_error("raising", lambda: build(RaisingIndex()))
    show_error("raising D", lambda: build_d(RaisingIndex()))
    show_error("after raising", lambda: (build(3), build_d(4)))
print("inner error", build(InnerErrorIndex()), build_d(InnerErrorIndex()), nested)
nested.clear()


class DeepIndex:
    def __init__(self, depth):
        self.depth = depth

    def __index__(self):
        if self.depth:
            nested.append(build(DeepIndex(self.depth - 1)))
        return 1 + self.depth % 12


print("deep", build(DeepIndex(6)), nested)
nested.clear()


# --- profiling and monitoring observe the same events --------------------------
def profile_probe():
    a = date(2024, 1, 2)
    b = D(2024, 1, 3)
    c = timedelta(hours=1)
    d = date(2024, PatchingIndex(3, lambda: None), 4)
    return a, b, c, d


for _ in range(3):
    profile_probe()

events = []


def profiler(frame, event, arg):
    if event.startswith("c_"):
        name = getattr(arg, "__name__", type(arg).__name__)
    else:
        name = frame.f_code.co_name
    if name != "setprofile":
        events.append((event, name))


sys.setprofile(profiler)
profile_probe()
sys.setprofile(None)
print("profile", events)
print("after profile", profile_probe())

monitor_events = []
E = sys.monitoring.events
TOOL = 3


def on_call(code, offset, callable_, arg0):
    if code.co_name == "profile_probe":
        monitor_events.append(("call", getattr(callable_, "__name__", "?"), repr(arg0)))


def on_c_return(code, offset, callable_, arg0):
    if code.co_name == "profile_probe":
        monitor_events.append(("c_return", getattr(callable_, "__name__", "?")))


sys.monitoring.use_tool_id(TOOL, "native-new-4059")
sys.monitoring.register_callback(TOOL, E.CALL, on_call)
sys.monitoring.register_callback(TOOL, E.C_RETURN, on_c_return)
# `C_RETURN` follows the `CALL` event; it cannot be enabled on its own.
sys.monitoring.set_events(TOOL, E.CALL)
profile_probe()
sys.monitoring.set_events(TOOL, 0)
sys.monitoring.register_callback(TOOL, E.CALL, None)
sys.monitoring.register_callback(TOOL, E.C_RETURN, None)
sys.monitoring.free_tool_id(TOOL)
print("monitoring", monitor_events)
print("after monitoring", profile_probe())


# --- copy and pickle round-trip through the planned constructors ---------------
def roundtrips():
    out = []
    for value in (
        date(2024, 1, 2),
        D(2024, 1, 3),
        datetime(2024, 1, 2, 3, 4, 5, 6, timezone.utc, fold=1),
        time(1, 2, 3, 4, timezone(timedelta(hours=2), "Z2")),
        timedelta(1, 2, 3),
        DDelta(4, 5, 6),
    ):
        shallow = copy.copy(value)
        deep = copy.deepcopy(value)
        pickled = pickle.loads(pickle.dumps(value))
        out.append(
            (
                type(shallow).__name__,
                shallow == value,
                type(deep).__name__,
                deep == value,
                type(pickled).__name__,
                pickled == value,
                str(pickled),
            )
        )
    return out


for _ in range(2):
    rows = roundtrips()
for row in rows:
    print("roundtrip", row)
print("pickle protocols", [pickle.loads(pickle.dumps(date(2024, 1, 2), p)) for p in range(6)])
print("state ctor", [date(b"\x07\xe8\x01\x02") for _ in range(3)][-1])


class TZ(tzinfo):
    def utcoffset(self, dt):
        return timedelta(hours=1)


print("tzinfo subclass", [datetime(2024, 1, 2, tzinfo=TZ()).utcoffset() for _ in range(3)][-1])
