# CPython 3.12 parity tests for the native `calendar` module (issue #3522).

import calendar
import contextlib
import datetime
import io
import sys
from calendar import (
    Calendar,
    Day,
    HTMLCalendar,
    IllegalMonthError,
    IllegalWeekdayError,
    LocaleHTMLCalendar,
    LocaleTextCalendar,
    Month,
    TextCalendar,
)


def show(label, *values):
    print(label, *values)


def attempt(label, func, *args, **kwargs):
    try:
        result = func(*args, **kwargs)
    except Exception as exc:
        print(label, "raises", type(exc).__name__, exc)
    else:
        print(label, "->", result)


# 1. enums and module constants
show("day_type", isinstance(calendar.MONDAY, Day), isinstance(calendar.SUNDAY, Day), issubclass(Day, int))
show("month_type", isinstance(calendar.JANUARY, Month), isinstance(calendar.DECEMBER, Month), issubclass(Month, int))
show("day_members", [d.name for d in Day], [d.value for d in Day])
show("month_members", [m.name for m in Month], [m.value for m in Month])
show("enum_mod", Day.__module__, Month.__module__, Day.__name__, Month.__qualname__)
show("enum_repr", repr(calendar.MONDAY), str(calendar.MONDAY), repr(calendar.JANUARY), str(calendar.DECEMBER))
show("enum_call", Day(3), Month(12), Day(3) is calendar.THURSDAY)
show("enum_arith", calendar.MONDAY + 1, calendar.JANUARY + 1, calendar.SUNDAY == 6)
show("const_ids", calendar.MONDAY is Day.MONDAY, calendar.JANUARY is Month.JANUARY)
show("epoch", calendar.EPOCH, calendar._EPOCH_ORD)
show("mdays", calendar.mdays)
show("error_alias", calendar.error is ValueError)
show("colwidth", calendar._colwidth, calendar._spacing)
show("all_len", len(calendar.__all__), calendar.__all__)
show("all_names_exist", all(hasattr(calendar, n) for n in calendar.__all__))
show("module_doc", calendar.__doc__.splitlines()[0])
show("module_attrs", [hasattr(calendar, n) for n in ("sys", "datetime", "IntEnum", "global_enum", "repeat", "warnings", "_locale", "c", "main", "different_locale")])

# 2. day_name / day_abbr / month_name / month_abbr
for seq in (calendar.day_name, calendar.day_abbr, calendar.month_name, calendar.month_abbr):
    show("seq", len(seq), list(seq), seq[0], seq[-1], seq[1:3], seq[::2], seq[-3:])
show("seq_iter", [n for n in calendar.month_name][:4], "March" in calendar.month_name, "Mar" in calendar.month_abbr)
show("seq_type", type(calendar.day_name).__name__, type(calendar.month_abbr).__name__)
show("seq_format", calendar.day_name.format, calendar.month_abbr.format)
attempt("day_name[7]", lambda: calendar.day_name[7])
attempt("month_name[13]", lambda: calendar.month_name[13])
attempt("day_name['x']", lambda: calendar.day_name["x"])
attempt("month_name[1.5]", lambda: calendar.month_name[1.5])
show("seq_enum_index", calendar.day_name[calendar.WEDNESDAY], calendar.month_name[calendar.MARCH])
show("seq_empty_slice", calendar.day_name[5:2], calendar.month_name[20:])

# 3. isleap / leapdays / weekday / monthrange / timegm
show("isleap", [(y, calendar.isleap(y)) for y in (1, 4, 100, 400, 1900, 1999, 2000, 2004, 2024, 2100, 2400, 0, -4, -100, -400)])
show("isleap_types", calendar.isleap(True), calendar.isleap(2000.0), calendar.isleap(10**30), calendar.isleap(4 * 10**30))
attempt("isleap('x')", calendar.isleap, "x")
attempt("isleap()", calendar.isleap)
show("leapdays", [calendar.leapdays(a, b) for a, b in ((2000, 2001), (1900, 2000), (1900, 2001), (2000, 2000), (2020, 2025), (2100, 2101), (1, 10000), (2000, 1900), (-10, 10), (-401, 401))])
show("leapdays_big", calendar.leapdays(10**20, 10**20 + 1000))
attempt("leapdays(1)", calendar.leapdays, 1)
show("weekday", [calendar.weekday(*d) for d in ((2024, 1, 1), (2024, 2, 29), (1970, 1, 1), (2000, 12, 31), (1, 1, 1), (9999, 12, 31))])
show("weekday_type", type(calendar.weekday(2024, 1, 1)).__name__, calendar.weekday(2024, 1, 1) is Day.MONDAY)
show("weekday_out_of_range_years", calendar.weekday(10000, 1, 1), calendar.weekday(0, 1, 1), calendar.weekday(-1, 3, 4), calendar.weekday(12345678901234567890, 5, 6))
attempt("weekday(2024, 13, 1)", calendar.weekday, 2024, 13, 1)
attempt("weekday(2024, 2, 30)", calendar.weekday, 2024, 2, 30)
attempt("weekday(2024, 0, 1)", calendar.weekday, 2024, 0, 1)
attempt("weekday('a', 1, 1)", calendar.weekday, "a", 1, 1)
show("monthrange", [calendar.monthrange(y, m) for y, m in ((2024, 2), (2023, 2), (1900, 2), (2000, 2), (2024, 12), (1, 1), (9999, 12), (10000, 1))])
for bad in (0, 13, -1, 100):
    attempt("monthrange(2024, %d)" % bad, calendar.monthrange, 2024, bad)
try:
    calendar.monthrange(2024, 13)
except IllegalMonthError as exc:
    show("monthrange_exc", exc.month, exc.args, str(exc), repr(exc), isinstance(exc, ValueError))
try:
    calendar.setfirstweekday(9)
except IllegalWeekdayError as exc:
    show("weekday_exc", exc.weekday, exc.args, str(exc), repr(exc), isinstance(exc, ValueError))
show("exc_bases", IllegalMonthError.__mro__[1].__name__, IllegalWeekdayError.__mro__[1].__name__, IllegalMonthError.__module__)
show("exc_construct", str(IllegalMonthError(3)), str(IllegalWeekdayError("x")), IllegalMonthError("m").month)
show("timegm", [
    calendar.timegm((1970, 1, 1, 0, 0, 0)),
    calendar.timegm((2000, 1, 1, 0, 0, 0)),
    calendar.timegm((2024, 2, 29, 12, 34, 56)),
    calendar.timegm((1969, 12, 31, 23, 59, 59)),
    calendar.timegm((1900, 1, 1, 0, 0, 0)),
    calendar.timegm((2024, 1, 1, 0, 0, 0, 0, 0, 0)),
    calendar.timegm(datetime.datetime(2024, 5, 6, 7, 8, 9).timetuple()),
    calendar.timegm([2038, 1, 19, 3, 14, 8]),
    calendar.timegm((2024, 1, 32, 0, 0, 0)),
    calendar.timegm((2024, 1, 1, 25, 61, 61)),
])
attempt("timegm(short)", calendar.timegm, (2024, 1, 1))
attempt("timegm(bad month)", calendar.timegm, (2024, 13, 1, 0, 0, 0))

# 4. Calendar
cal = Calendar()
show("cal_first", cal.firstweekday, cal.getfirstweekday(), cal._firstweekday, vars(cal))
show("iterweekdays", list(cal.iterweekdays()), list(Calendar(6).iterweekdays()), list(Calendar(9).iterweekdays()), list(Calendar(-1).iterweekdays()))
show("iterweekdays_lazy", type(cal.iterweekdays()).__name__, iter(cal.iterweekdays()) is not None)
it = cal.iterweekdays()
show("iterweekdays_next", next(it), next(it), list(it), list(it))
show("itermonthdays", list(cal.itermonthdays(2024, 2)))
show("itermonthdays_sun", list(Calendar(6).itermonthdays(2024, 9)))
show("itermonthdays2", list(cal.itermonthdays2(2024, 2))[:9])
show("itermonthdays2_sun", list(Calendar(calendar.SUNDAY).itermonthdays2(2023, 10))[:9])
show("itermonthdays3", list(cal.itermonthdays3(2024, 1))[:5], list(cal.itermonthdays3(2024, 1))[-3:])
show("itermonthdays3_dec", list(cal.itermonthdays3(2024, 12))[-4:])
show("itermonthdays4", list(cal.itermonthdays4(2024, 2))[:4], list(Calendar(3).itermonthdays4(2024, 2))[-3:])
show("itermonthdates", [d.isoformat() for d in cal.itermonthdates(2024, 2)])
show("itermonthdates_type", type(next(cal.itermonthdates(2024, 2))).__name__)
show("itermonthdates_min", [str(d) for d in cal.itermonthdates(1, 1)][:3])
show("itermonthdates_max_month", [str(d) for d in cal.itermonthdates(9999, 11)][-3:])
attempt("itermonthdates_max", lambda: list(cal.itermonthdates(9999, 12)))
show("itermonthdays3_min", list(cal.itermonthdays3(1, 1))[:3])
show("itermonthdays3_max", list(cal.itermonthdays3(9999, 12))[-3:])
show("itermonthdays4_min", list(cal.itermonthdays4(1, 1))[:2])
show("itermonthdays_far", list(cal.itermonthdays3(10000, 1))[:2], list(cal.itermonthdays(0, 1))[:3], list(cal.itermonthdays(-4, 2))[-3:])
show("monthdatescalendar", [[str(d) for d in w] for w in cal.monthdatescalendar(2024, 2)])
show("monthdays2calendar", cal.monthdays2calendar(2024, 2))
show("monthdayscalendar", cal.monthdayscalendar(2024, 2), Calendar(6).monthdayscalendar(2024, 2))
show("monthdayscalendar_feb28", Calendar().monthdayscalendar(2021, 2), Calendar(1).monthdayscalendar(2021, 2))
show("yeardatescalendar", [[len(m) for m in row] for row in cal.yeardatescalendar(2024)], cal.yeardatescalendar(2024, 4)[0][0][0][0])
show("yeardays2calendar", cal.yeardays2calendar(2024, 6)[1][0][:2])
show("yeardayscalendar", [[len(m) for m in row] for row in cal.yeardayscalendar(2024, 5)])
show("yeardayscalendar_w1", len(cal.yeardayscalendar(2024, 1)), len(cal.yeardayscalendar(2024, 12)), cal.yeardayscalendar(2024, 12)[0][11][-1])
show("year_neg_width", cal.yeardayscalendar(2024, -1))
attempt("year_zero_width", cal.yeardayscalendar, 2024, 0)
attempt("year_float_width", cal.yeardayscalendar, 2024, 1.5)
for method in ("itermonthdays", "itermonthdays2", "itermonthdays3", "itermonthdays4", "itermonthdates", "monthdayscalendar", "monthdays2calendar", "monthdatescalendar"):
    attempt(method + "(2024, 13)", lambda: list(getattr(cal, method)(2024, 13)))
    attempt(method + "(2024, 0)", lambda: list(getattr(cal, method)(2024, 0)))
gen = cal.itermonthdays(2024, 13)
show("lazy_error", type(gen).__name__)
attempt("lazy_error_next", next, gen)
attempt("itermonthdays()", cal.itermonthdays)
attempt("itermonthdays(1,2,3)", cal.itermonthdays, 1, 2, 3)
attempt("yeardatescalendar()", cal.yeardatescalendar)
attempt("Calendar(1, 2)", Calendar, 1, 2)

# 4b. firstweekday property
cal2 = Calendar(3)
show("fw_prop", cal2.firstweekday, cal2._firstweekday)
cal2.firstweekday = 10
show("fw_prop_set", cal2.firstweekday, cal2._firstweekday)
cal2.setfirstweekday(-1)
show("fw_prop_neg", cal2.firstweekday, cal2.getfirstweekday(), cal2._firstweekday)
show("fw_prop_class", type(Calendar.firstweekday).__name__)
attempt("fw_bad", lambda: Calendar("x").firstweekday)
show("fw_enum", Calendar(calendar.SATURDAY).firstweekday, type(Calendar(calendar.SATURDAY).firstweekday).__name__)

# 5. TextCalendar
tc = TextCalendar()
show("prweek_formatday", repr(tc.formatday(5, 0, 2)), repr(tc.formatday(0, 0, 2)), repr(tc.formatday(15, 3, 6)), repr(tc.formatday(7, 1, 3)))
show("formatweek", repr(tc.formatweek([(0, 0), (1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 6)], 2)))
show("formatweek_wide", repr(tc.formatweek([(0, 0), (31, 1)], 5)))
show("formatweekday", [tc.formatweekday(i, w) for i in (0, 6) for w in (1, 2, 3, 9, 10, 12)])
show("formatweekheader", repr(tc.formatweekheader(2)), repr(tc.formatweekheader(3)), repr(tc.formatweekheader(9)))
show("formatweekheader_sun", repr(TextCalendar(6).formatweekheader(2)))
show("formatmonthname", repr(tc.formatmonthname(2024, 2, 20)), repr(tc.formatmonthname(2024, 2, 20, False)), repr(tc.formatmonthname(2024, 12, 5)))
attempt("formatmonthname(13)", tc.formatmonthname, 2024, 13, 20)
attempt("formatmonthname(0)", tc.formatmonthname, 2024, 0, 20)
show("formatmonthname_year", repr(tc.formatmonthname("YY", 1, 20)), repr(tc.formatmonthname(-5, 1, 25)))
show("formatmonth", tc.formatmonth(2024, 2))
show("formatmonth_wl", tc.formatmonth(2024, 2, 3, 2))
show("formatmonth_small", tc.formatmonth(2024, 2, 0, 0) == tc.formatmonth(2024, 2, 2, 1), tc.formatmonth(2024, 2, 1, -5) == tc.formatmonth(2024, 2))
show("formatmonth_sun", TextCalendar(6).formatmonth(2023, 10))
show("formatmonth_6weeks", TextCalendar(0).formatmonth(2023, 7))
show("formatmonth_4weeks", TextCalendar(0).formatmonth(2026, 2))
show("formatmonth_wide", tc.formatmonth(2024, 12, 10, 1))
show("formatmonth_min", tc.formatmonth(1, 1))
show("formatmonth_max", tc.formatmonth(9999, 12))
attempt("formatmonth(13)", tc.formatmonth, 2024, 13)
attempt("formatmonth(0)", tc.formatmonth, 2024, 0)
show("formatyear", tc.formatyear(2024))
show("formatyear_wide", tc.formatyear(2023, 3, 2, 4, 2))
show("formatyear_cols", tc.formatyear(2021, 2, 1, 2, 4))
show("formatyear_one_col", tc.formatyear(2024, 2, 1, 6, 1)[:200])
show("formatyear_sun", TextCalendar(6).formatyear(1999, 2, 1, 3, 6))
show("formatyear_small", tc.formatyear(2024, 0, 0, 0, 12)[:300])
show("formatyear_year_type", tc.formatyear(5, 2, 1, 6, 4)[:120])
attempt("formatyear_m0", tc.formatyear, 2024, 2, 1, 6, 0)
attempt("formatyear_mneg", tc.formatyear, 2024, 2, 1, 6, -2)

buf = io.StringIO()
with contextlib.redirect_stdout(buf):
    tc.prmonth(2024, 2)
    tc.prmonth(2024, 3, 3, 2)
    tc.prweek([(0, 0), (1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 6)], 2)
    print("|")
    tc.pryear(2024)
    tc.pryear(2024, 2, 1, 4, 4)
show("print_len", len(buf.getvalue()))
print(buf.getvalue(), end="")
buf2 = io.StringIO()
with contextlib.redirect_stdout(buf2):
    show("pr_returns", tc.prmonth(2024, 1), tc.prweek([], 2), tc.pryear(2024))
print(buf2.getvalue().splitlines()[-1])
show("pr_year_eq", buf.getvalue().endswith(tc.formatyear(2024, 2, 1, 4, 4)))
show("pryear_default", TextCalendar().formatyear(2024, 0, 0) == TextCalendar().formatyear(2024, 2, 1))

# 6. HTMLCalendar
hc = HTMLCalendar()
show("html_attrs", hc.cssclasses, hc.cssclasses_weekday_head, hc.cssclass_noday, hc.cssclass_month_head, hc.cssclass_month, hc.cssclass_year, hc.cssclass_year_head)
show("html_shared", HTMLCalendar.cssclasses is HTMLCalendar.cssclasses_weekday_head)
show("html_formatday", hc.formatday(0, 0), hc.formatday(5, 2), hc.formatday(31, 6))
show("html_formatweek", hc.formatweek([(0, 0), (1, 1), (2, 2)]))
show("html_formatweekday", hc.formatweekday(0), hc.formatweekday(6))
show("html_formatweekheader", hc.formatweekheader(), HTMLCalendar(6).formatweekheader())
show("html_formatmonthname", hc.formatmonthname(2024, 2), hc.formatmonthname(2024, 2, False), hc.formatmonthname(2024, 2, withyear=False))
attempt("html_formatmonthname(13)", hc.formatmonthname, 2024, 13)
show("html_formatmonth", hc.formatmonth(2024, 2))
show("html_formatmonth_noyear", hc.formatmonth(2024, 2, False))
show("html_formatmonth_kw", hc.formatmonth(2024, 2, withyear=False) == hc.formatmonth(2024, 2, False))
show("html_formatyear", hc.formatyear(2024))
show("html_formatyear_w", hc.formatyear(2024, 4))
show("html_formatyear_w0", hc.formatyear(2024, 0) == hc.formatyear(2024, 1), hc.formatyear(2024, 12)[:200])
show("html_formatyear_w5", hc.formatyear(2023, 5).count("<tr>"))
show("html_formatyearpage", hc.formatyearpage(2024))
show("html_formatyearpage_args", hc.formatyearpage(2023, 2, css=None, encoding="ascii"))
show("html_formatyearpage_type", type(hc.formatyearpage(2024)).__name__)
show("html_formatyearpage_utf16", hc.formatyearpage(2024, 6, "x.css", "utf-16")[:40])
show("html_formatyearpage_default_enc", hc.formatyearpage(2024)[:40], sys.getdefaultencoding())
show("html_formatyearpage_pos", hc.formatyearpage(2024, 12, "a.css", "latin-1")[:120])
attempt("html_formatmonth(0)", hc.formatmonth, 2024, 0)
attempt("html_formatyearpage(enc)", hc.formatyearpage, 2024, 3, "c.css", "no-such-codec")
attempt("html_formatday()", hc.formatday, 1)
attempt("html_formatday(kw)", hc.formatday, 1, 2, bogus=1)

# 7. subclassing
class MyText(TextCalendar):
    def formatday(self, day, weekday, width):
        return "." * width if day == 0 else "%*d" % (width, day)

    def formatmonthname(self, theyear, themonth, width, withyear=True):
        return "<<%d/%d>>" % (theyear, themonth) if withyear else "<<%d>>" % themonth

    def formatweekheader(self, width):
        return "HEADER(%d)" % width


my = MyText(firstweekday=2)
show("sub_text_month", my.formatmonth(2024, 2))
show("sub_text_year", MyText().formatyear(2024, 2, 1, 6, 6)[:400])
show("sub_text_week", my.formatweek([(0, 0), (1, 1)], 3))


class MyHTML(HTMLCalendar):
    cssclasses = ["a", "b", "c", "d", "e", "f", "g"]
    cssclass_month = "M"
    cssclass_year = "Y"
    cssclass_year_head = "YH"
    cssclass_month_head = "MH"
    cssclass_noday = "none"
    cssclasses_weekday_head = ["w1", "w2", "w3", "w4", "w5", "w6", "w7"]

    def formatday(self, day, weekday):
        return "<td>%s</td>" % ("-" if day == 0 else day)


mh = MyHTML()
show("sub_html_month", mh.formatmonth(2024, 2))
show("sub_html_year", mh.formatyear(2024, 6)[:300])
show("sub_html_attrs", MyHTML.cssclasses_weekday_head, HTMLCalendar.cssclasses_weekday_head)
show("sub_html_name_head", mh.formatmonthname(2024, 1), mh.formatweekday(2))


class Tracing(Calendar):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.log = []

    def itermonthdays(self, year, month):
        self.log.append(("itermonthdays", year, month))
        return super().itermonthdays(year, month)

    def itermonthdates(self, year, month):
        self.log.append(("itermonthdates", year, month))
        return super().itermonthdates(year, month)

    def itermonthdays3(self, year, month):
        self.log.append(("itermonthdays3", year, month))
        return super().itermonthdays3(year, month)

    def monthdayscalendar(self, year, month):
        self.log.append(("monthdayscalendar", year, month))
        return super().monthdayscalendar(year, month)

    def monthdays2calendar(self, year, month):
        self.log.append(("monthdays2calendar", year, month))
        return super().monthdays2calendar(year, month)


tr = Tracing(1)
tr.monthdays2calendar(2024, 2)
tr.monthdatescalendar(2024, 2)
list(tr.itermonthdays4(2024, 2))
tr.yeardayscalendar(2024)
show("tracing_log", tr.log[:8], len(tr.log))
show("tracing_fw", tr.firstweekday, vars(tr)["_firstweekday"])


class Overriding(TextCalendar):
    @property
    def firstweekday(self):
        return 4

    @firstweekday.setter
    def firstweekday(self, value):
        self._firstweekday = value


ov = Overriding()
show("override_prop", list(ov.iterweekdays()), ov.getfirstweekday())
show("override_header", ov.formatweekheader(2))


class NoInit(Calendar):
    def __init__(self):
        pass


attempt("noinit", lambda: list(NoInit().iterweekdays()))
show("subclass_mro", [c.__name__ for c in TextCalendar.__mro__], [c.__name__ for c in LocaleHTMLCalendar.__mro__])
show("subclass_doc", Calendar.__doc__.strip().splitlines()[0], HTMLCalendar.__doc__.strip(), TextCalendar.__doc__.strip().splitlines()[0])
show("subclass_modules", Calendar.__module__, TextCalendar.__module__, HTMLCalendar.__module__, LocaleTextCalendar.__module__)
show("has_methods", [hasattr(Calendar, n) for n in ("iterweekdays", "itermonthdates", "itermonthdays", "itermonthdays2", "itermonthdays3", "itermonthdays4", "monthdatescalendar", "monthdays2calendar", "monthdayscalendar", "yeardatescalendar", "yeardays2calendar", "yeardayscalendar", "getfirstweekday", "setfirstweekday")])
show("text_methods", [hasattr(TextCalendar, n) for n in ("prweek", "formatday", "formatweek", "formatweekday", "formatweekheader", "formatmonthname", "prmonth", "formatmonth", "formatyear", "pryear")])
show("html_methods", [hasattr(HTMLCalendar, n) for n in ("formatday", "formatweek", "formatweekday", "formatweekheader", "formatmonthname", "formatmonth", "formatyear", "formatyearpage")])
show("html_no_pr", hasattr(HTMLCalendar, "prmonth"), hasattr(Calendar, "formatmonth"))

# 8. locale calendars
ltc = LocaleTextCalendar(locale="C")
show("ltc", ltc.locale, ltc.firstweekday, ltc.formatmonth(2024, 2) == tc.formatmonth(2024, 2))
show("ltc_header", ltc.formatweekheader(3), ltc.formatweekday(2, 9), repr(ltc.formatmonthname(2024, 3, 20)))
lhc = LocaleHTMLCalendar(2, locale="C")
show("lhc", lhc.locale, lhc.firstweekday, lhc.formatmonth(2024, 2) == HTMLCalendar(2).formatmonth(2024, 2))
show("lhc_parts", lhc.formatweekday(0), lhc.formatmonthname(2024, 3), lhc.formatmonthname(2024, 3, False))
show("locale_default", LocaleTextCalendar().locale in ("C", "", None) or isinstance(LocaleTextCalendar().locale, str), isinstance(LocaleHTMLCalendar().locale, str))
show("locale_classes", LocaleTextCalendar.__bases__[0].__name__, LocaleHTMLCalendar.__bases__[0].__name__)
with calendar.different_locale("C") as value:
    show("different_locale", value)
dl = calendar.different_locale("C")
show("different_locale_attrs", dl.locale, dl.oldlocale)
dl.__enter__()
show("different_locale_enter", dl.oldlocale is not None)
show("different_locale_exit", dl.__exit__(None, None, None))
attempt("locale_bad", lambda: LocaleTextCalendar(locale="no_such_locale_xx").formatweekday(0, 3))
show("get_default_locale", isinstance(calendar._get_default_locale(), str))

# 9. module level interface
show("default_c", type(calendar.c).__name__, calendar.c.firstweekday, calendar.firstweekday())
show("module_bound_self", all(getattr(calendar, n).__self__ is calendar.c for n in ("firstweekday", "monthcalendar", "prweek", "week", "weekheader", "prmonth", "month", "calendar", "prcal")))
show("weekheader", calendar.weekheader(2), calendar.weekheader(3), calendar.weekheader(10))
show("monthcalendar", calendar.monthcalendar(2024, 2))
show("week", repr(calendar.week([(0, 0), (1, 1), (2, 2)], 2)))
show("month", calendar.month(2024, 2))
show("month_wl", calendar.month(2024, 2, 4, 2))
show("calendar_year", calendar.calendar(2024)[:500])
show("calendar_year_args", calendar.calendar(2024, 1, 1, 3, 2)[:300])
calendar.setfirstweekday(calendar.SUNDAY)
show("setfirstweekday", calendar.firstweekday(), calendar.c.firstweekday, calendar.weekheader(2), calendar.monthcalendar(2024, 2)[0])
show("month_sun", calendar.month(2024, 2))
calendar.setfirstweekday(0)
show("setfirstweekday_reset", calendar.firstweekday(), calendar.weekheader(2))
for bad in (-1, 7, 100, "x", None, 2.5):
    attempt("setfirstweekday(%r)" % (bad,), calendar.setfirstweekday, bad)
calendar.setfirstweekday(3.0)
show("setfirstweekday_float", calendar.firstweekday(), calendar.c._firstweekday)
calendar.setfirstweekday(True)
show("setfirstweekday_bool", calendar.firstweekday(), calendar.c._firstweekday)
calendar.setfirstweekday(calendar.MONDAY)
buf3 = io.StringIO()
with contextlib.redirect_stdout(buf3):
    calendar.prmonth(2024, 2)
    calendar.prweek([(0, 0), (1, 1), (2, 2)], 2)
    print("|")
    calendar.prcal(2024, 2, 1, 4, 4)
    calendar.format(["a", "bb", "ccc"])
    calendar.format(["a", "bb", "ccc"], 4, 1)
print(buf3.getvalue(), end="")

# 10. formatstring / format
show("formatstring", repr(calendar.formatstring(["a", "bb", "ccc"])), repr(calendar.formatstring(["a", "bb"], 5, 2)))
show("formatstring_gen", repr(calendar.formatstring((s for s in "xyz"), 3, 1)), repr(calendar.formatstring([], 3, 1)))
show("formatstring_kw", repr(calendar.formatstring(cols=["a"], colwidth=3, spacing=1)))
attempt("formatstring(1)", calendar.formatstring, 1)
attempt("formatstring([1])", calendar.formatstring, [1])
attempt("formatstring()", calendar.formatstring)
buf4 = io.StringIO()
with contextlib.redirect_stdout(buf4):
    show("format_returns", calendar.format(["q", "rr"], 3, 1))
print(repr(buf4.getvalue()))

# 11. deprecated attributes and module __getattr__
import warnings
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    show("January", calendar.January, calendar.February)
    show("warnings", [(w.category.__name__, str(w.message)) for w in caught])
attempt("missing_attr", lambda: calendar.NoSuchThing)
attempt("missing_attr_getattr", getattr, calendar, "March")
show("hasattr_missing", hasattr(calendar, "Marchh"), getattr(calendar, "Marchh", "dflt"))

# 12. misc argument errors
attempt("TextCalendar.formatday()", tc.formatday)
attempt("TextCalendar.formatday(1,2)", tc.formatday, 1, 2)
attempt("formatweek(5)", tc.formatweek, 5, 2)
attempt("formatweek([1])", tc.formatweek, [1], 2)
attempt("formatweek([(1,2,3)])", tc.formatweek, [(1, 2, 3)], 2)
attempt("formatweekday(7)", tc.formatweekday, 7, 3)
attempt("formatyear()", tc.formatyear)
attempt("monthrange(kw)", calendar.monthrange, year=2024, month=2)
attempt("monthrange(extra)", calendar.monthrange, 2024, 2, 3)
attempt("isleap(kw)", calendar.isleap, year=2024)
attempt("isleap(bad kw)", calendar.isleap, yr=2024)
attempt("weekday(kw)", calendar.weekday, year=2024, month=2, day=1)
attempt("timegm()", calendar.timegm)

# 13. command line main
def run_main(*argv):
    out = io.StringIO()
    err = io.StringIO()
    try:
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            calendar.main(["calendar", *argv])
    except SystemExit as exc:
        print("main", argv, "SystemExit", exc.code)
    print("main", argv, repr(out.getvalue()[:150]), len(out.getvalue()), err.getvalue().startswith("usage:"))


run_main("2024", "2")
run_main("2024")
run_main("-w", "3", "-l", "2", "2024", "2")
run_main("-s", "2", "-m", "2", "2024")
run_main("2024", "2", "3")
run_main("-t", "bogus")
run_main("-L", "C", "2024", "2")


class _Out:
    def __init__(self):
        self.buffer = io.BytesIO()


out = _Out()
real = sys.stdout
sys.stdout = out
try:
    calendar.main(["calendar", "-t", "html", "2024"])
finally:
    sys.stdout = real
show("main_html", out.buffer.getvalue()[:200], len(out.buffer.getvalue()))
