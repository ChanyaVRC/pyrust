# Adversarial CPython 3.12.3 parity fixture for ChanyaVRC/pyrust#4038 (X2):
# exact-class receiver shortcut in `new_receiver` and positional inline-int
# fast parse in `datetime.date.__new__`.

import datetime
import importlib
from datetime import date, datetime as dt, time, timedelta, timezone, tzinfo


def show(label, fn):
    try:
        res = fn()
        print(label, "->", repr(res))
    except Exception as exc:
        print(label, "!!", type(exc).__name__ + ":", exc)


# ── 1. Positional, keyword, and mixed arguments ──────────────────────────────
print("== 1. positional / keyword / mixed")
show("pos", lambda: date(2024, 1, 2))
show("pos_min", lambda: date(1, 1, 1))
show("pos_max", lambda: date(9999, 12, 31))
show("pos_direct_new", lambda: date.__new__(date, 2024, 1, 2))
show("kw_all", lambda: date(year=2024, month=1, day=2))
show("kw_reordered", lambda: date(day=2, year=2024, month=1))
show("mixed_1pos_2kw", lambda: date(2024, day=2, month=1))
show("mixed_2pos_1kw", lambda: date(2024, 1, day=2))
show("kw_duplicate", lambda: date(2024, 1, 2, year=2024))
show("kw_unknown", lambda: date(2024, 1, foo=2))

# ── 2. bool, int subclasses, and custom __index__ objects ────────────────────
print("== 2. bool / int subclass / __index__")
show("bool_valid_year", lambda: date(True, 1, 1))
show("bool_false_year", lambda: date(False, 1, 1))
show("bool_valid_md", lambda: date(2024, True, True))
show("bool_false_month", lambda: date(2024, False, 1))
show("bool_false_day", lambda: date(2024, 1, False))


class MyInt(int):
    pass


show("int_sub_all", lambda: date(MyInt(2024), MyInt(1), MyInt(2)))
show("int_sub_mixed", lambda: date(2024, MyInt(2), 29))


class GoodIndex:
    def __init__(self, v):
        self.v = v

    def __index__(self):
        return self.v


class BadIndexType:
    def __index__(self):
        return "not-an-int"


class RaisingIndex:
    def __index__(self):
        raise RuntimeError("boom in __index__")


class OverflowIndex:
    def __index__(self):
        return 1 << 40


log = []


class TrackingIndex:
    def __init__(self, tag, v):
        self.tag = tag
        self.v = v

    def __index__(self):
        log.append(self.tag)
        return self.v


show("index_good", lambda: date(GoodIndex(2024), GoodIndex(3), GoodIndex(15)))
show("index_bad_type", lambda: date(BadIndexType(), 1, 1))
show("index_raises", lambda: date(2024, RaisingIndex(), 1))
show("index_overflow", lambda: date(2024, 1, OverflowIndex()))
show(
    "index_order",
    lambda: date(TrackingIndex("y", 2024), TrackingIndex("m", 4), TrackingIndex("d", 5)),
)
print("index_order_log:", log)

# ── 3. Type errors, overflow errors, error ordering, and wrong arity ─────────
print("== 3. type / overflow / arity")
show("float_y", lambda: date(2024.0, 1, 1))
show("float_m", lambda: date(2024, 1.0, 1))
show("float_d", lambda: date(2024, 1, 2.0))
show("str_y", lambda: date("2024", 1, 1))
show("none_m", lambda: date(2024, None, 1))
show("overflow_pos_40", lambda: date(2**40, 1, 1))
show("overflow_neg_40", lambda: date(-(2**40), 1, 1))
show("overflow_i32_max_plus1", lambda: date(2**31, 1, 1))
show("overflow_i32_min_minus1", lambda: date(-(2**31) - 1, 1, 1))
show("overflow_bigint", lambda: date(2**100, 1, 1))
show("overflow_month", lambda: date(2024, 2**40, 1))
show("overflow_day", lambda: date(2024, 1, 2**40))
# Conversion/overflow errors must precede range validation (left-to-right).
show("order_bad_year_then_overflow", lambda: date(0, 2**40, 1))
show("order_bad_year_then_typeerr", lambda: date(0, "bad", 1))
show("order_overflow_then_typeerr", lambda: date(2**40, "bad", 1))
show("order_typeerr_then_overflow", lambda: date("bad", 2**40, 1))
show("arity_0", lambda: date())
show("arity_1_int", lambda: date(2024))
show("arity_2", lambda: date(2024, 1))
show("arity_4", lambda: date(2024, 1, 2, 3))

# ── 4. Out-of-range dates & leap years ───────────────────────────────────────
print("== 4. range / leap years")
show("year_0", lambda: date(0, 1, 1))
show("year_neg", lambda: date(-1, 1, 1))
show("year_10000", lambda: date(10000, 1, 1))
show("year_i32_max", lambda: date(2**31 - 1, 1, 1))
show("year_i32_min", lambda: date(-(2**31), 1, 1))
show("month_0", lambda: date(2024, 0, 1))
show("month_13", lambda: date(2024, 13, 1))
show("day_0", lambda: date(2024, 2, 0))
show("day_30_feb", lambda: date(2024, 2, 30))
show("leap_2024", lambda: date(2024, 2, 29))
show("nonleap_2023", lambda: date(2023, 2, 29))
show("leap_2000", lambda: date(2000, 2, 29))
show("nonleap_1900", lambda: date(1900, 2, 29))

# ── 5. Pickle bytes and latin-1 str states ───────────────────────────────────
print("== 5. pickle states")
show("pickle_bytes", lambda: date(b"\x07\xe8\x01\x02"))
show("pickle_latin1_str", lambda: date("\x07\xe8\x01\x02"))


class MyBytes(bytes):
    pass


show("pickle_bytes_sub", lambda: date(MyBytes(b"\x07\xe8\x01\x02")))
show("pickle_bad_len", lambda: date(b"\x07\xe8\x01"))
show("pickle_bad_month", lambda: date(b"\x07\xe8\x0d\x02"))
show("pickle_non_latin1", lambda: date("\u0100\x00\x01\x02"))
show("pickle_bytes_3args", lambda: date(b"\x07\xe8\x01\x02", 1, 2))

# ── 6. Subclasses and receiver checks ────────────────────────────────────────
print("== 6. subclasses & receivers")


class SubDate(date):
    pass


class SubSubDate(SubDate):
    pass


class SubDateTime(dt):
    def __new__(cls, *args, **kwargs):
        return dt.__new__(cls, *args, **kwargs)


class SubDateTimePlain(dt):
    pass


sd = SubDate(2024, 1, 2)
ssd = SubSubDate(2024, 1, 2)
print("sub_type:", type(sd) is SubDate, sd.year, sd.month, sd.day)
print("subsub_type:", type(ssd) is SubSubDate, ssd.year, ssd.month, ssd.day)
show("new_subdate", lambda: type(date.__new__(SubDate, 2024, 1, 2)) is SubDate)
show("new_datetime_unsafe", lambda: date.__new__(dt, 2024, 1, 2))
show("new_subdatetime_unsafe", lambda: date.__new__(SubDateTime, 2024, 1, 2))
try:
    date.__new__(SubDateTimePlain, 2024, 1, 2)
except TypeError as exc:
    print("new_subdatetime_plain_unsafe ->", "is not safe" in str(exc))
show("new_int_not_subtype", lambda: date.__new__(int, 2024, 1, 2))
show("new_non_type", lambda: date.__new__(123, 2024, 1, 2))
show("new_no_args", lambda: date.__new__())
show("tzinfo_new_ok", lambda: type(tzinfo.__new__(tzinfo)) is tzinfo)
show("tzinfo_new_timezone_unsafe", lambda: tzinfo.__new__(timezone))
show("tzinfo_new_int", lambda: tzinfo.__new__(int))

# ── 7. Sibling constructors (datetime, time, timedelta, timezone) ────────────
print("== 7. sibling constructors")
show("dt_ymd", lambda: dt(2024, 1, 2))
show("dt_full", lambda: dt(2024, 1, 2, 3, 4, 5, 6))
show("dt_new_direct", lambda: dt.__new__(dt, 2024, 1, 2))
show("dt_new_date_err", lambda: dt.__new__(date, 2024, 1, 2))
show("time_hm", lambda: time(12, 30))
show("time_new_direct", lambda: time.__new__(time, 12, 30))
show("time_new_int_err", lambda: time.__new__(int, 12, 30))
show("td_days", lambda: timedelta(days=1))
show("td_new_direct", lambda: timedelta.__new__(timedelta, days=1))
show("td_new_int_err", lambda: timedelta.__new__(int, days=1))
show("tz_new", lambda: timezone(timedelta(hours=2)))
show("tz_new_int_err", lambda: timezone.__new__(int, timedelta(hours=2)))

# ── 8. importlib.reload(datetime) old + new generation construction ──────────
print("== 8. importlib.reload(datetime)")
OldDate = datetime.date
OldDateTime = datetime.datetime
OldTime = datetime.time
OldDelta = datetime.timedelta


class OldSubDate(OldDate):
    pass


reloaded = importlib.reload(datetime)
NewDate = reloaded.date
NewDateTime = reloaded.datetime
NewTime = reloaded.time
NewDelta = reloaded.timedelta

d_old = OldDate(2024, 1, 2)
d_new = NewDate(2024, 1, 2)
d_old_sub = OldSubDate(2024, 1, 2)
print("old_date:", repr(d_old), type(d_old) is OldDate, d_old == d_new)
print("new_date:", repr(d_new), type(d_new) is NewDate)
print("old_sub_date:", type(d_old_sub) is OldSubDate, d_old_sub.year, d_old_sub.month, d_old_sub.day)
show("new_via_old_cls", lambda: NewDate.__new__(OldDate, 2024, 1, 2))
show("old_via_new_cls", lambda: OldDate.__new__(NewDate, 2024, 1, 2))
show("new_date_old_dt_unsafe", lambda: NewDate.__new__(OldDateTime, 2024, 1, 2))
show("old_dt", lambda: OldDateTime(2024, 1, 2, 3, 4))
show("new_dt", lambda: NewDateTime(2024, 1, 2, 3, 4))
show("old_time", lambda: OldTime(12, 30))
show("new_time", lambda: NewTime(12, 30))
show("old_td", lambda: OldDelta(days=1))
show("new_td", lambda: NewDelta(days=1))
