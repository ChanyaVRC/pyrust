// `calendar` module — 100% native Rust implementation of CPython 3.12.3's
// `Lib/calendar.py` (issues #3185, #3522).
//
// The module mirrors the CPython source: the `IllegalMonthError` /
// `IllegalWeekdayError` exceptions, the `Day` / `Month` `IntEnum`s (registered
// with `enum.global_enum`, exactly like the `@global_enum` decorator does),
// the localized `day_name` / `day_abbr` / `month_name` / `month_abbr`
// sequences, the `isleap` / `leapdays` / `weekday` / `monthrange` / `timegm`
// helpers, the `Calendar`, `TextCalendar`, `HTMLCalendar`,
// `LocaleTextCalendar` and `LocaleHTMLCalendar` classes, the
// `different_locale` context manager and the old module-level interface
// (`c`, `firstweekday`, `monthcalendar`, `prweek`, `week`, `weekheader`,
// `prmonth`, `month`, `calendar`, `prcal`, `format`, `formatstring`).
//
// Like the Python source, every step goes back through `self`: the iterator
// methods, `formatday` / `formatweek` / `formatmonthname` / `formatweekheader`
// / `monthdays2calendar` ... are all resolved with ordinary attribute lookups,
// so subclasses overriding any of them behave exactly as in CPython.  The
// iterator methods are lazy generators (`ProviderIterator`), so errors such
// as `IllegalMonthError` surface from the first `next()`, as in CPython.
//
// The per-interpreter state of the module (`c`, the module-level bound
// methods, the name sequences) lives in the module's attribute dictionary.
//
// Reference: <https://docs.python.org/3.12/library/calendar.html>

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{self, Sig};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, ProviderIterator};
use crate::value::{PyModule, Value, ValueKind};

#[path = "calendar/docs.rs"]
mod docs;
#[path = "calendar/main_cli.rs"]
mod main_cli;

/// Number of days per month (except for February in leap years).
const MDAYS: [i64; 13] = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// `_colwidth = 7*3 - 1` — amount printed by `prweek()`.
const COLWIDTH: i64 = 7 * 3 - 1;
/// `_spacing = 6` — number of spaces between columns.
const SPACING: i64 = 6;
/// `EPOCH`.
const EPOCH: i64 = 1970;

const MONTH_NAMES: [&str; 12] = [
    "JANUARY",
    "FEBRUARY",
    "MARCH",
    "APRIL",
    "MAY",
    "JUNE",
    "JULY",
    "AUGUST",
    "SEPTEMBER",
    "OCTOBER",
    "NOVEMBER",
    "DECEMBER",
];
const DAY_NAMES: [&str; 7] = [
    "MONDAY",
    "TUESDAY",
    "WEDNESDAY",
    "THURSDAY",
    "FRIDAY",
    "SATURDAY",
    "SUNDAY",
];

const ALL: [&str; 38] = [
    "IllegalMonthError",
    "IllegalWeekdayError",
    "setfirstweekday",
    "firstweekday",
    "isleap",
    "leapdays",
    "weekday",
    "monthrange",
    "monthcalendar",
    "prmonth",
    "month",
    "prcal",
    "calendar",
    "timegm",
    "month_name",
    "month_abbr",
    "day_name",
    "day_abbr",
    "Calendar",
    "TextCalendar",
    "HTMLCalendar",
    "LocaleTextCalendar",
    "LocaleHTMLCalendar",
    "weekheader",
    "Day",
    "Month",
    "JANUARY",
    "FEBRUARY",
    "MARCH",
    "APRIL",
    "MAY",
    "JUNE",
    "JULY",
    "AUGUST",
    "SEPTEMBER",
    "OCTOBER",
    "NOVEMBER",
    "DECEMBER",
];
const ALL_DAYS: [&str; 7] = [
    "MONDAY",
    "TUESDAY",
    "WEDNESDAY",
    "THURSDAY",
    "FRIDAY",
    "SATURDAY",
    "SUNDAY",
];

macro_rules! sig {
    ($qualname:literal, [$($param:literal),* $(,)?], $defaults:expr) => {
        Sig {
            qualname: $qualname,
            params: &[$($param),*],
            defaults: $defaults,
            kwonly: &[],
            var_kw: false,
        }
    };
}

// The `def`s of `Lib/calendar.py`: CPython reports arity errors for these in
// the interpreter's `initialize_locals` wording, not the macro's.
const SIG_ILLEGAL_MONTH_INIT: Sig = sig!("IllegalMonthError.__init__", ["self", "month"], 0);
const SIG_ILLEGAL_MONTH_STR: Sig = sig!("IllegalMonthError.__str__", ["self"], 0);
const SIG_ILLEGAL_WEEKDAY_INIT: Sig = sig!("IllegalWeekdayError.__init__", ["self", "weekday"], 0);
const SIG_ILLEGAL_WEEKDAY_STR: Sig = sig!("IllegalWeekdayError.__str__", ["self"], 0);
const SIG_GETATTR: Sig = sig!("__getattr__", ["name"], 0);
const SIG_LOCALIZED_INIT: Sig = sig!("_localized_month.__init__", ["self", "format"], 0);
const SIG_LOCALIZED_MONTH_GETITEM: Sig = sig!("_localized_month.__getitem__", ["self", "i"], 0);
const SIG_LOCALIZED_MONTH_LEN: Sig = sig!("_localized_month.__len__", ["self"], 0);
const SIG_LOCALIZED_DAY_INIT: Sig = sig!("_localized_day.__init__", ["self", "format"], 0);
const SIG_LOCALIZED_DAY_GETITEM: Sig = sig!("_localized_day.__getitem__", ["self", "i"], 0);
const SIG_LOCALIZED_DAY_LEN: Sig = sig!("_localized_day.__len__", ["self"], 0);
const SIG_ISLEAP: Sig = sig!("isleap", ["year"], 0);
const SIG_LEAPDAYS: Sig = sig!("leapdays", ["y1", "y2"], 0);
const SIG_WEEKDAY: Sig = sig!("weekday", ["year", "month", "day"], 0);
const SIG_MONTHRANGE: Sig = sig!("monthrange", ["year", "month"], 0);
const SIG_CAL_INIT: Sig = sig!("Calendar.__init__", ["self", "firstweekday"], 1);
const SIG_CAL_GETFIRST: Sig = sig!("Calendar.getfirstweekday", ["self"], 0);
const SIG_CAL_SETFIRST: Sig = sig!("Calendar.setfirstweekday", ["self", "firstweekday"], 0);
const SIG_CAL_ITERWEEKDAYS: Sig = sig!("Calendar.iterweekdays", ["self"], 0);
const SIG_CAL_MONTHDATES: Sig = sig!("Calendar.itermonthdates", ["self", "year", "month"], 0);
const SIG_CAL_MONTHDAYS: Sig = sig!("Calendar.itermonthdays", ["self", "year", "month"], 0);
const SIG_CAL_MONTHDAYS2: Sig = sig!("Calendar.itermonthdays2", ["self", "year", "month"], 0);
const SIG_CAL_MONTHDAYS3: Sig = sig!("Calendar.itermonthdays3", ["self", "year", "month"], 0);
const SIG_CAL_MONTHDAYS4: Sig = sig!("Calendar.itermonthdays4", ["self", "year", "month"], 0);
const SIG_CAL_MONTHDATESCAL: Sig =
    sig!("Calendar.monthdatescalendar", ["self", "year", "month"], 0);
const SIG_CAL_MONTHDAYS2CAL: Sig =
    sig!("Calendar.monthdays2calendar", ["self", "year", "month"], 0);
const SIG_CAL_MONTHDAYSCAL: Sig = sig!("Calendar.monthdayscalendar", ["self", "year", "month"], 0);
const SIG_CAL_YEARDATES: Sig = sig!("Calendar.yeardatescalendar", ["self", "year", "width"], 1);
const SIG_CAL_YEARDAYS2: Sig = sig!("Calendar.yeardays2calendar", ["self", "year", "width"], 1);
const SIG_CAL_YEARDAYS: Sig = sig!("Calendar.yeardayscalendar", ["self", "year", "width"], 1);
const SIG_TEXT_PRWEEK: Sig = sig!("TextCalendar.prweek", ["self", "theweek", "width"], 0);
const SIG_TEXT_FORMATDAY: Sig = sig!(
    "TextCalendar.formatday",
    ["self", "day", "weekday", "width"],
    0
);
const SIG_TEXT_FORMATWEEK: Sig = sig!("TextCalendar.formatweek", ["self", "theweek", "width"], 0);
const SIG_TEXT_FORMATWEEKDAY: Sig = sig!("TextCalendar.formatweekday", ["self", "day", "width"], 0);
const SIG_TEXT_FORMATWEEKHEADER: Sig = sig!("TextCalendar.formatweekheader", ["self", "width"], 0);
const SIG_TEXT_FORMATMONTHNAME: Sig = sig!(
    "TextCalendar.formatmonthname",
    ["self", "theyear", "themonth", "width", "withyear"],
    1
);
const SIG_TEXT_PRMONTH: Sig = sig!(
    "TextCalendar.prmonth",
    ["self", "theyear", "themonth", "w", "l"],
    2
);
const SIG_TEXT_FORMATMONTH: Sig = sig!(
    "TextCalendar.formatmonth",
    ["self", "theyear", "themonth", "w", "l"],
    2
);
const SIG_TEXT_FORMATYEAR: Sig = sig!(
    "TextCalendar.formatyear",
    ["self", "theyear", "w", "l", "c", "m"],
    4
);
const SIG_TEXT_PRYEAR: Sig = sig!(
    "TextCalendar.pryear",
    ["self", "theyear", "w", "l", "c", "m"],
    4
);
const SIG_HTML_FORMATDAY: Sig = sig!("HTMLCalendar.formatday", ["self", "day", "weekday"], 0);
const SIG_HTML_FORMATWEEK: Sig = sig!("HTMLCalendar.formatweek", ["self", "theweek"], 0);
const SIG_HTML_FORMATWEEKDAY: Sig = sig!("HTMLCalendar.formatweekday", ["self", "day"], 0);
const SIG_HTML_FORMATWEEKHEADER: Sig = sig!("HTMLCalendar.formatweekheader", ["self"], 0);
const SIG_HTML_FORMATMONTHNAME: Sig = sig!(
    "HTMLCalendar.formatmonthname",
    ["self", "theyear", "themonth", "withyear"],
    1
);
const SIG_HTML_FORMATMONTH: Sig = sig!(
    "HTMLCalendar.formatmonth",
    ["self", "theyear", "themonth", "withyear"],
    1
);
const SIG_HTML_FORMATYEAR: Sig = sig!("HTMLCalendar.formatyear", ["self", "theyear", "width"], 1);
const SIG_HTML_FORMATYEARPAGE: Sig = sig!(
    "HTMLCalendar.formatyearpage",
    ["self", "theyear", "width", "css", "encoding"],
    3
);
const SIG_DIFF_LOCALE_INIT: Sig = sig!("different_locale.__init__", ["self", "locale"], 0);
const SIG_DIFF_LOCALE_ENTER: Sig = sig!("different_locale.__enter__", ["self"], 0);
const SIG_DIFF_LOCALE_EXIT: Sig = sig!("different_locale.__exit__", ["self"], 0);
const SIG_GET_DEFAULT_LOCALE: Sig = sig!("_get_default_locale", [], 0);
const SIG_LOCALE_TEXT_INIT: Sig = sig!(
    "LocaleTextCalendar.__init__",
    ["self", "firstweekday", "locale"],
    2
);
const SIG_LOCALE_TEXT_FORMATWEEKDAY: Sig = sig!(
    "LocaleTextCalendar.formatweekday",
    ["self", "day", "width"],
    0
);
const SIG_LOCALE_TEXT_FORMATMONTHNAME: Sig = sig!(
    "LocaleTextCalendar.formatmonthname",
    ["self", "theyear", "themonth", "width", "withyear"],
    1
);
const SIG_LOCALE_HTML_INIT: Sig = sig!(
    "LocaleHTMLCalendar.__init__",
    ["self", "firstweekday", "locale"],
    2
);
const SIG_LOCALE_HTML_FORMATWEEKDAY: Sig =
    sig!("LocaleHTMLCalendar.formatweekday", ["self", "day"], 0);
const SIG_LOCALE_HTML_FORMATMONTHNAME: Sig = sig!(
    "LocaleHTMLCalendar.formatmonthname",
    ["self", "theyear", "themonth", "withyear"],
    1
);
const SIG_SETFIRSTWEEKDAY: Sig = sig!("setfirstweekday", ["firstweekday"], 0);
const SIG_FORMAT: Sig = sig!("format", ["cols", "colwidth", "spacing"], 2);
const SIG_FORMATSTRING: Sig = sig!("formatstring", ["cols", "colwidth", "spacing"], 2);
const SIG_TIMEGM: Sig = sig!("timegm", ["tuple"], 0);

// ---------------------------------------------------------------------------
// Interpreter plumbing
// ---------------------------------------------------------------------------

fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

fn call_pos(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (name, value) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*name).to_string()),
            value: value.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_pos(interp, callee, pos)
}

/// A builtin (`max`, `range`, `print`, ...) the way the source reaches it
/// through the builtins namespace.
fn bi(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

fn call_builtin(interp: &mut Interpreter, name: &str, pos: &[Value]) -> Result<Value> {
    let callee = bi(interp, name)?;
    call_pos(interp, callee, pos)
}

/// A module global of `calendar` (CPython resolves the names the functions
/// use through the module's globals, so patched names are honoured).
fn module_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = interp.load_module(MODULE_NAME)?;
    interp.get_attr(&module, name)
}

fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    interp.truthy_value(value)
}

fn binop(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

fn cmp(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<bool> {
    let result = binop(interp, a, op, b)?;
    truthy(interp, &result)
}

fn add_i(interp: &mut Interpreter, a: &Value, n: i64) -> Result<Value> {
    binop(interp, a, BinaryOp::Add, &Value::int(n))
}

fn percent(interp: &mut Interpreter, fmt: &str, value: Value) -> Result<Value> {
    interp.eval_binary(Value::string(fmt), BinaryOp::Mod, value)
}

fn repr_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    call_builtin(interp, "repr", std::slice::from_ref(value))
}

fn rstrip(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    call_method(interp, value, "rstrip", &[])
}

fn center(interp: &mut Interpreter, value: &Value, width: &Value) -> Result<Value> {
    call_method(interp, value, "center", std::slice::from_ref(width))
}

fn newlines(interp: &mut Interpreter, l: &Value) -> Result<Value> {
    binop(interp, &Value::string("\n"), BinaryOp::Mul, l)
}

fn join_strs(interp: &mut Interpreter, sep: &str, parts: Vec<Value>) -> Result<Value> {
    call_method(interp, &Value::string(sep), "join", &[Value::list(parts)])
}

/// The plain-`int` value of an int, bool, or `__index__` object, `None` when it
/// is not an integer at all.
fn small_int(value: &Value) -> Option<i64> {
    match value.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        _ => value.as_int(),
    }
}

fn type_name_of(interp: &mut Interpreter, value: &Value) -> String {
    interp
        .get_attr(value, "__class__")
        .and_then(|cls| interp.get_attr(&cls, "__name__"))
        .ok()
        .and_then(|name| name.as_str().map(str::to_string))
        .unwrap_or_else(|| "object".to_string())
}

/// `operator.index(value)` as an `i64` (the `range()` / `repeat()` /
/// `enumerate()` argument conversion).
fn index_i64(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    if let Some(n) = small_int(value) {
        return Ok(n);
    }
    let converted = match interp.get_attr(value, "__index__") {
        Ok(method) => call_pos(interp, method, &[])?,
        Err(err) if err.class_name_is("AttributeError") => {
            let name = type_name_of(interp, value);
            return Err(type_error(format!(
                "'{name}' object cannot be interpreted as an integer"
            )));
        }
        Err(err) => return Err(err),
    };
    match small_int(&converted) {
        Some(n) => Ok(n),
        None => Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t".to_string(),
        )),
    }
}

/// `next(it)`, `None` once the iterator is exhausted.
fn next_of(interp: &mut Interpreter, iterator: &Value) -> Result<Option<Value>> {
    match interp.call_next(iterator, None) {
        Ok(item) => Ok(Some(item)),
        Err(err) if err.class_name_is("StopIteration") => Ok(None),
        Err(err) => Err(err),
    }
}

/// Whether `iter(value)` works (the unpacking error wording differs).
fn value_is_iterable(interp: &mut Interpreter, value: &Value) -> bool {
    call_builtin(interp, "iter", std::slice::from_ref(value)).is_ok()
}

/// `a, b = value` for exactly `N` items.
fn unpack<const N: usize>(interp: &mut Interpreter, value: &Value) -> Result<[Value; N]> {
    let items = match interp.collect_iterable(value) {
        Ok(items) => items,
        Err(err) if err.class_name_is("TypeError") && !value_is_iterable(interp, value) => {
            let name = type_name_of(interp, value);
            return Err(type_error(format!(
                "cannot unpack non-iterable {name} object"
            )));
        }
        Err(err) => return Err(err),
    };
    if items.len() < N {
        return Err(value_error(format!(
            "not enough values to unpack (expected {N}, got {})",
            items.len()
        )));
    }
    if items.len() > N {
        return Err(value_error(format!(
            "too many values to unpack (expected {N})"
        )));
    }
    let mut it = items.into_iter();
    Ok(std::array::from_fn(|_| {
        it.next().unwrap_or_else(Value::none)
    }))
}

/// `seq[start:stop]`.
fn slice_of(interp: &mut Interpreter, seq: &Value, start: Value, stop: Value) -> Result<Value> {
    let slice = bi(interp, "slice")?;
    let slice = call_pos(interp, slice, &[start, stop])?;
    interp.eval_index(seq, slice)
}

fn date_class(interp: &mut Interpreter) -> Result<Value> {
    let datetime = interp.load_module("datetime")?;
    interp.get_attr(&datetime, "date")
}

/// `print(text, end='')`.
fn print_no_newline(interp: &mut Interpreter, text: Value) -> Result<Value> {
    let print = bi(interp, "print")?;
    call_kw(interp, print, &[text], &[("end", Value::string(""))])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Exceptions
// ---------------------------------------------------------------------------

fn illegal_month_error(interp: &mut Interpreter, month: &Value) -> PyError {
    raise_class(interp, "IllegalMonthError", month)
}

fn illegal_weekday_error(interp: &mut Interpreter, weekday: &Value) -> PyError {
    raise_class(interp, "IllegalWeekdayError", weekday)
}

fn raise_class(interp: &mut Interpreter, class_name: &str, arg: &Value) -> PyError {
    match module_attr(interp, class_name)
        .and_then(|cls| call_pos(interp, cls, std::slice::from_ref(arg)))
    {
        Ok(instance) => PyError::raised(instance),
        Err(err) => err,
    }
}

// ---------------------------------------------------------------------------
// isleap / leapdays / weekday / monthrange / timegm
// ---------------------------------------------------------------------------

fn isleap_i64(year: i64) -> bool {
    year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

/// `year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)`.
fn isleap_value(interp: &mut Interpreter, year: &Value) -> Result<bool> {
    if let Some(y) = small_int(year) {
        return Ok(isleap_i64(y));
    }
    let r4 = binop(interp, year, BinaryOp::Mod, &Value::int(4))?;
    if !cmp(interp, &r4, BinaryOp::Eq, &Value::int(0))? {
        return Ok(false);
    }
    let r100 = binop(interp, year, BinaryOp::Mod, &Value::int(100))?;
    if cmp(interp, &r100, BinaryOp::Ne, &Value::int(0))? {
        return Ok(true);
    }
    let r400 = binop(interp, year, BinaryOp::Mod, &Value::int(400))?;
    cmp(interp, &r400, BinaryOp::Eq, &Value::int(0))
}

/// `y2//4 - y1//4 - (y2//100 - y1//100) + (y2//400 - y1//400)` over `y - 1`.
fn leapdays_value(interp: &mut Interpreter, y1: &Value, y2: &Value) -> Result<Value> {
    if let (Some(a), Some(b)) = (small_int(y1), small_int(y2)) {
        let (a, b) = (i128::from(a) - 1, i128::from(b) - 1);
        let n = (b.div_euclid(4) - a.div_euclid(4)) - (b.div_euclid(100) - a.div_euclid(100))
            + (b.div_euclid(400) - a.div_euclid(400));
        if let Ok(n) = i64::try_from(n) {
            return Ok(Value::int(n));
        }
    }
    let y1 = add_i(interp, y1, -1)?;
    let y2 = add_i(interp, y2, -1)?;
    let mut total = Value::int(0);
    for (divisor, sign) in [(4, 1), (100, -1), (400, 1)] {
        let d = Value::int(divisor);
        let hi = binop(interp, &y2, BinaryOp::FloorDiv, &d)?;
        let lo = binop(interp, &y1, BinaryOp::FloorDiv, &d)?;
        let diff = binop(interp, &hi, BinaryOp::Sub, &lo)?;
        let op = if sign > 0 {
            BinaryOp::Add
        } else {
            BinaryOp::Sub
        };
        total = binop(interp, &total, op, &diff)?;
    }
    Ok(total)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    MDAYS[month as usize] + i64::from(month == 2 && isleap_i64(year))
}

/// Weekday (0 = Monday) of a valid proleptic Gregorian date in years 1..=9999.
fn weekday_ymd(year: i64, month: i64, day: i64) -> i64 {
    let y = year - 1;
    let mut ordinal = y * 365 + y / 4 - y / 100 + y / 400;
    for m in 1..month {
        ordinal += days_in_month(year, m);
    }
    ordinal += day;
    (ordinal + 6).rem_euclid(7)
}

/// `weekday(year, month, day)` as a plain `int`.
fn weekday_i64(interp: &mut Interpreter, year: &Value, month: &Value, day: &Value) -> Result<i64> {
    // Fast path: plain ints naming a valid date.
    if let (ValueKind::Int(y), ValueKind::Int(m), ValueKind::Int(d)) =
        (year.kind(), month.kind(), day.kind())
    {
        let y = if (1..=9999).contains(&y) {
            y
        } else {
            2000 + y.rem_euclid(400)
        };
        if (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m) {
            return Ok(weekday_ymd(y, m, d));
        }
    }
    // `if not datetime.MINYEAR <= year <= datetime.MAXYEAR:`
    let in_range = cmp(interp, &Value::int(1), BinaryOp::Le, year)?
        && cmp(interp, year, BinaryOp::Le, &Value::int(9999))?;
    let year = if in_range {
        year.clone()
    } else {
        let rem = binop(interp, year, BinaryOp::Mod, &Value::int(400))?;
        add_i_rev(interp, 2000, &rem)?
    };
    let date = date_class(interp)?;
    let date = call_pos(interp, date, &[year, month.clone(), day.clone()])?;
    let weekday = call_method(interp, &date, "weekday", &[])?;
    index_i64(interp, &weekday)
}

fn add_i_rev(interp: &mut Interpreter, n: i64, value: &Value) -> Result<Value> {
    binop(interp, &Value::int(n), BinaryOp::Add, value)
}

/// `Day(n)`.
fn day_member(interp: &mut Interpreter, n: i64) -> Result<Value> {
    let day = module_attr(interp, "Day")?;
    call_pos(interp, day, &[Value::int(n)])
}

/// `1 <= month <= 12`, raising `IllegalMonthError` otherwise.
fn validate_month(interp: &mut Interpreter, month: &Value) -> Result<()> {
    if let ValueKind::Int(m) = month.kind() {
        return if (1..=12).contains(&m) {
            Ok(())
        } else {
            Err(illegal_month_error(interp, month))
        };
    }
    let ok = cmp(interp, &Value::int(1), BinaryOp::Le, month)?
        && cmp(interp, month, BinaryOp::Le, &Value::int(12))?;
    if ok {
        Ok(())
    } else {
        Err(illegal_month_error(interp, month))
    }
}

/// `monthrange(year, month)` as `(weekday of the 1st, days, month)` ints.
fn monthrange_parts(
    interp: &mut Interpreter,
    year: &Value,
    month: &Value,
) -> Result<(i64, i64, i64)> {
    validate_month(interp, month)?;
    let day1 = weekday_i64(interp, year, month, &Value::int(1))?;
    let month_i = index_i64(interp, month)?;
    if !(1..=12).contains(&month_i) {
        return Err(illegal_month_error(interp, month));
    }
    let ndays = MDAYS[month_i as usize] + i64::from(month_i == 2 && isleap_value(interp, year)?);
    Ok((day1, ndays, month_i))
}

/// `_monthlen(year, month)`.
fn monthlen(interp: &mut Interpreter, year: &Value, month: i64) -> Result<i64> {
    Ok(MDAYS[month as usize] + i64::from(month == 2 && isleap_value(interp, year)?))
}

fn timegm(interp: &mut Interpreter, tuple: &Value) -> Result<Value> {
    let head = slice_of(interp, tuple, Value::none(), Value::int(6))?;
    let [year, month, day, hour, minute, second] = unpack::<6>(interp, &head)?;
    let date = date_class(interp)?;
    let date = call_pos(interp, date, &[year, month, Value::int(1)])?;
    let ordinal = call_method(interp, &date, "toordinal", &[])?;
    let epoch_ord = module_attr(interp, "_EPOCH_ORD")?;
    let days = binop(interp, &ordinal, BinaryOp::Sub, &epoch_ord)?;
    let days = binop(interp, &days, BinaryOp::Add, &day)?;
    let days = add_i(interp, &days, -1)?;
    let hours = binop(interp, &days, BinaryOp::Mul, &Value::int(24))?;
    let hours = binop(interp, &hours, BinaryOp::Add, &hour)?;
    let minutes = binop(interp, &hours, BinaryOp::Mul, &Value::int(60))?;
    let minutes = binop(interp, &minutes, BinaryOp::Add, &minute)?;
    let seconds = binop(interp, &minutes, BinaryOp::Mul, &Value::int(60))?;
    binop(interp, &seconds, BinaryOp::Add, &second)
}

// ---------------------------------------------------------------------------
// Localized day / month name sequences
// ---------------------------------------------------------------------------

/// `[datetime.date(2001, i + 1, 1).strftime for i in range(12)]` with the
/// `lambda x: ""` inserted in front (months), or the seven days of the week.
fn name_formatters(interp: &mut Interpreter, months: bool, empty_name: Value) -> Result<Value> {
    let date = date_class(interp)?;
    let mut funcs = Vec::new();
    if months {
        funcs.push(empty_name);
        for i in 0..12 {
            let d = call_pos(
                interp,
                date.clone(),
                &[Value::int(2001), Value::int(i + 1), Value::int(1)],
            )?;
            funcs.push(interp.get_attr(&d, "strftime")?);
        }
    } else {
        // January 1, 2001, was a Monday.
        for i in 0..7 {
            let d = call_pos(
                interp,
                date.clone(),
                &[Value::int(2001), Value::int(1), Value::int(i + 1)],
            )?;
            funcs.push(interp.get_attr(&d, "strftime")?);
        }
    }
    Ok(Value::list(funcs))
}

/// `_localized_month.__getitem__` / `_localized_day.__getitem__`.
fn localized_getitem(
    interp: &mut Interpreter,
    this: &Value,
    index: &Value,
    table_name: &str,
) -> Result<Value> {
    let table = interp.get_attr(this, table_name)?;
    let funcs = interp.eval_index(&table, index.clone())?;
    let slice = bi(interp, "slice")?;
    let is_slice = call_builtin(interp, "isinstance", &[index.clone(), slice])?;
    if truthy(interp, &is_slice)? {
        let mut out = Vec::new();
        for f in interp.collect_iterable(&funcs)? {
            let format = interp.get_attr(this, "format")?;
            out.push(call_pos(interp, f, &[format])?);
        }
        Ok(Value::list(out))
    } else {
        let format = interp.get_attr(this, "format")?;
        call_pos(interp, funcs, &[format])
    }
}

// ---------------------------------------------------------------------------
// Calendar iterators (lazy generators)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum GenKind {
    WeekDays,
    MonthDays,
    MonthDays2,
    MonthDays3,
    MonthDays4,
    MonthDates,
}

struct GenState {
    kind: GenKind,
    this: Value,
    year: Value,
    month: Value,
    started: bool,
    done: bool,
    buf: Vec<Value>,
    pos: usize,
    inner: Option<Value>,
    counter: Value,
}

fn start_generator(interp: &mut Interpreter, st: &mut GenState) -> Result<()> {
    st.started = true;
    match st.kind {
        GenKind::WeekDays => {
            let fw = interp.get_attr(&st.this, "firstweekday")?;
            let end = add_i(interp, &fw, 7)?;
            let range = bi(interp, "range")?;
            let range = call_pos(interp, range, &[fw, end])?;
            for i in interp.collect_iterable(&range)? {
                st.buf
                    .push(binop(interp, &i, BinaryOp::Mod, &Value::int(7))?);
            }
        }
        GenKind::MonthDays => {
            let (day1, ndays, _) = monthrange_parts(interp, &st.year, &st.month)?;
            let fw = interp.get_attr(&st.this, "firstweekday")?;
            let fw = index_i64(interp, &fw)?;
            let before = (day1 - fw).rem_euclid(7);
            let after = (fw - day1 - ndays).rem_euclid(7);
            st.buf.extend((0..before).map(|_| Value::int(0)));
            st.buf.extend((1..=ndays).map(Value::int));
            st.buf.extend((0..after).map(|_| Value::int(0)));
        }
        GenKind::MonthDays3 => {
            let (day1, ndays, month_i) = monthrange_parts(interp, &st.year, &st.month)?;
            let fw = interp.get_attr(&st.this, "firstweekday")?;
            let fw = index_i64(interp, &fw)?;
            let before = (day1 - fw).rem_euclid(7);
            let after = (fw - day1 - ndays).rem_euclid(7);
            // `y, m = _prevmonth(year, month)`
            let (py, pm) = if month_i == 1 {
                (add_i(interp, &st.year, -1)?, 12)
            } else {
                (st.year.clone(), month_i - 1)
            };
            let end = monthlen(interp, &py, pm)? + 1;
            for d in (end - before)..end {
                st.buf.push(Value::tuple(vec![
                    py.clone(),
                    Value::int(pm),
                    Value::int(d),
                ]));
            }
            for d in 1..=ndays {
                st.buf.push(Value::tuple(vec![
                    st.year.clone(),
                    st.month.clone(),
                    Value::int(d),
                ]));
            }
            // `y, m = _nextmonth(year, month)`
            let (ny, nm) = if month_i == 12 {
                (add_i(interp, &st.year, 1)?, 1)
            } else {
                (st.year.clone(), month_i + 1)
            };
            for d in 1..=after {
                st.buf.push(Value::tuple(vec![
                    ny.clone(),
                    Value::int(nm),
                    Value::int(d),
                ]));
            }
        }
        GenKind::MonthDates | GenKind::MonthDays4 => {
            let inner = call_method(
                interp,
                &st.this,
                "itermonthdays3",
                &[st.year.clone(), st.month.clone()],
            )?;
            st.inner = Some(inner);
            st.counter = Value::int(0);
        }
        GenKind::MonthDays2 => {
            let inner = call_method(
                interp,
                &st.this,
                "itermonthdays",
                &[st.year.clone(), st.month.clone()],
            )?;
            st.inner = Some(inner);
            let fw = interp.get_attr(&st.this, "firstweekday")?;
            st.counter = Value::int(index_i64(interp, &fw)?);
        }
    }
    Ok(())
}

fn generator_step(interp: &mut Interpreter, st: &mut GenState) -> Result<Option<Value>> {
    if st.done {
        return Ok(None);
    }
    if !st.started {
        start_generator(interp, st)?;
    }
    match st.kind {
        GenKind::WeekDays | GenKind::MonthDays | GenKind::MonthDays3 => {
            let item = st.buf.get(st.pos).cloned();
            if item.is_some() {
                st.pos += 1;
            }
            Ok(item)
        }
        GenKind::MonthDates => {
            let inner = st.inner.clone().unwrap_or_else(Value::none);
            let Some(item) = next_of(interp, &inner)? else {
                return Ok(None);
            };
            let [y, m, d] = unpack::<3>(interp, &item)?;
            let date = date_class(interp)?;
            Ok(Some(call_pos(interp, date, &[y, m, d])?))
        }
        GenKind::MonthDays2 => {
            let inner = st.inner.clone().unwrap_or_else(Value::none);
            let Some(day) = next_of(interp, &inner)? else {
                return Ok(None);
            };
            let weekday = binop(interp, &st.counter, BinaryOp::Mod, &Value::int(7))?;
            st.counter = add_i(interp, &st.counter, 1)?;
            Ok(Some(Value::tuple(vec![day, weekday])))
        }
        GenKind::MonthDays4 => {
            let inner = st.inner.clone().unwrap_or_else(Value::none);
            let Some(item) = next_of(interp, &inner)? else {
                return Ok(None);
            };
            let [y, m, d] = unpack::<3>(interp, &item)?;
            let fw = interp.get_attr(&st.this, "firstweekday")?;
            let sum = binop(interp, &fw, BinaryOp::Add, &st.counter)?;
            let weekday = binop(interp, &sum, BinaryOp::Mod, &Value::int(7))?;
            st.counter = add_i(interp, &st.counter, 1)?;
            Ok(Some(Value::tuple(vec![y, m, d, weekday])))
        }
    }
}

fn advance_generator(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    // The state is moved out while Python code runs, so a re-entrant `next()`
    // reports what a running generator would.
    let taken = state_rc
        .borrow_mut()
        .downcast_mut::<Option<GenState>>()
        .map(Option::take);
    let mut st = match taken {
        Some(Some(st)) => st,
        Some(None) => return Err(value_error("generator already executing")),
        None => {
            return Err(PyError::runtime(
                "internal: calendar iterator state corrupted".to_string(),
            ));
        }
    };
    let result = generator_step(interp, &mut st);
    if !matches!(result, Ok(Some(_))) {
        // An exhausted generator and one that raised are both finished.
        st.done = true;
        st.buf.clear();
        st.inner = None;
    }
    if let Some(slot) = state_rc.borrow_mut().downcast_mut::<Option<GenState>>() {
        *slot = Some(st);
    }
    result
}

fn make_generator(kind: GenKind, this: Value, year: Value, month: Value) -> Value {
    let state = GenState {
        kind,
        this,
        year,
        month,
        started: false,
        done: false,
        buf: Vec::new(),
        pos: 0,
        inner: None,
        counter: Value::int(0),
    };
    Value::generator(Box::new(ProviderIterator::new(
        Box::new(Some(state)),
        advance_generator,
        "generator",
        "generator",
        None,
    )))
}

// ---------------------------------------------------------------------------
// Calendar
// ---------------------------------------------------------------------------

/// `Calendar.getfirstweekday`: `self._firstweekday % 7`.
fn get_first_weekday(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let first = interp.get_attr(this, "_firstweekday")?;
    binop(interp, &first, BinaryOp::Mod, &Value::int(7))
}

/// `Calendar.setfirstweekday`: `self._firstweekday = firstweekday`.
fn set_first_weekday(interp: &mut Interpreter, this: &Value, value: Value) -> Result<()> {
    interp.assign_attr(this.clone(), "_firstweekday", value)
}

/// `Calendar.__init__`: `self.firstweekday = firstweekday`.
fn calendar_init(interp: &mut Interpreter, this: &Value, firstweekday: Value) -> Result<Value> {
    interp.assign_attr(this.clone(), "firstweekday", firstweekday)?;
    Ok(Value::none())
}

/// `[seq[i:i+n] for i in range(0, len(seq), n)]` for a list of rows.
fn chunk(interp: &mut Interpreter, items: &[Value], size: i64) -> Result<Value> {
    let range = bi(interp, "range")?;
    let range = call_pos(
        interp,
        range,
        &[
            Value::int(0),
            Value::int(i64::try_from(items.len()).unwrap_or(i64::MAX)),
            Value::int(size),
        ],
    )?;
    let mut out = Vec::new();
    for start in interp.collect_iterable(&range)? {
        let start = index_i64(interp, &start)?.max(0) as usize;
        let end = start.saturating_add(size.max(0) as usize).min(items.len());
        out.push(Value::list(items[start..end].to_vec()));
    }
    Ok(Value::list(out))
}

/// `list(self.<method>(year, month))` cut into rows of seven.
fn month_matrix(
    interp: &mut Interpreter,
    this: &Value,
    method: &str,
    year: &Value,
    month: &Value,
) -> Result<Value> {
    let it = call_method(interp, this, method, &[year.clone(), month.clone()])?;
    let items = interp.collect_iterable(&it)?;
    chunk(interp, &items, 7)
}

/// `[months[i:i+width] for i in range(0, len(months), width)]` with
/// `months = [self.<method>(year, m) for m in Month]`.
fn year_matrix(
    interp: &mut Interpreter,
    this: &Value,
    method: &str,
    year: &Value,
    width: &Value,
) -> Result<Value> {
    let month_cls = module_attr(interp, "Month")?;
    let members = interp.collect_iterable(&month_cls)?;
    let mut months = Vec::new();
    for m in members {
        months.push(call_method(interp, this, method, &[year.clone(), m])?);
    }
    // `range(0, len(months), width)` validates `width` like CPython does.
    let range = bi(interp, "range")?;
    let range = call_pos(
        interp,
        range,
        &[
            Value::int(0),
            Value::int(i64::try_from(months.len()).unwrap_or(i64::MAX)),
            width.clone(),
        ],
    )?;
    let width_i = index_i64(interp, width)?;
    let mut out = Vec::new();
    for start in interp.collect_iterable(&range)? {
        let start = index_i64(interp, &start)?.max(0) as usize;
        let end = start
            .saturating_add(width_i.max(0) as usize)
            .min(months.len());
        out.push(Value::list(months[start..end].to_vec()));
    }
    Ok(Value::list(out))
}

// ---------------------------------------------------------------------------
// TextCalendar
// ---------------------------------------------------------------------------

fn text_formatday(interp: &mut Interpreter, day: &Value, width: &Value) -> Result<Value> {
    let s = if cmp(interp, day, BinaryOp::Eq, &Value::int(0))? {
        Value::string("")
    } else {
        percent(interp, "%2i", day.clone())?
    };
    center(interp, &s, width)
}

fn text_formatweek(
    interp: &mut Interpreter,
    this: &Value,
    theweek: &Value,
    width: &Value,
) -> Result<Value> {
    let mut parts = Vec::new();
    for item in interp.collect_iterable(theweek)? {
        let [d, wd] = unpack::<2>(interp, &item)?;
        parts.push(call_method(
            interp,
            this,
            "formatday",
            &[d, wd, width.clone()],
        )?);
    }
    join_strs(interp, " ", parts)
}

fn text_formatweekday(interp: &mut Interpreter, day: &Value, width: &Value) -> Result<Value> {
    let names = if cmp(interp, width, BinaryOp::Ge, &Value::int(9))? {
        module_attr(interp, "day_name")?
    } else {
        module_attr(interp, "day_abbr")?
    };
    let name = interp.eval_index(&names, day.clone())?;
    let cut = slice_of(interp, &name, Value::none(), width.clone())?;
    center(interp, &cut, width)
}

fn text_formatweekheader(interp: &mut Interpreter, this: &Value, width: &Value) -> Result<Value> {
    let days = call_method(interp, this, "iterweekdays", &[])?;
    let mut parts = Vec::new();
    for i in interp.collect_iterable(&days)? {
        parts.push(call_method(
            interp,
            this,
            "formatweekday",
            &[i, width.clone()],
        )?);
    }
    join_strs(interp, " ", parts)
}

fn text_formatmonthname(
    interp: &mut Interpreter,
    theyear: &Value,
    themonth: &Value,
    width: &Value,
    withyear: &Value,
) -> Result<Value> {
    let names = module_attr(interp, "month_name")?;
    let mut s = interp.eval_index(&names, themonth.clone())?;
    if truthy(interp, withyear)? {
        s = percent(interp, "%s %r", Value::tuple(vec![s, theyear.clone()]))?;
    }
    center(interp, &s, width)
}

fn max_of(interp: &mut Interpreter, a: i64, b: &Value) -> Result<Value> {
    call_builtin(interp, "max", &[Value::int(a), b.clone()])
}

fn text_formatmonth(
    interp: &mut Interpreter,
    this: &Value,
    theyear: &Value,
    themonth: &Value,
    w: &Value,
    l: &Value,
) -> Result<Value> {
    let w = max_of(interp, 2, w)?;
    let l = max_of(interp, 1, l)?;
    let w1 = add_i(interp, &w, 1)?;
    let w7 = binop(interp, &Value::int(7), BinaryOp::Mul, &w1)?;
    let monthwidth = add_i(interp, &w7, -1)?;
    let s = call_method(
        interp,
        this,
        "formatmonthname",
        &[theyear.clone(), themonth.clone(), monthwidth],
    )?;
    let mut s = rstrip(interp, &s)?;
    let nl = newlines(interp, &l)?;
    s = binop(interp, &s, BinaryOp::Add, &nl)?;
    let header = call_method(interp, this, "formatweekheader", std::slice::from_ref(&w))?;
    let header = rstrip(interp, &header)?;
    s = binop(interp, &s, BinaryOp::Add, &header)?;
    let nl = newlines(interp, &l)?;
    s = binop(interp, &s, BinaryOp::Add, &nl)?;
    let weeks = call_method(
        interp,
        this,
        "monthdays2calendar",
        &[theyear.clone(), themonth.clone()],
    )?;
    for week in interp.collect_iterable(&weeks)? {
        let line = call_method(interp, this, "formatweek", &[week, w.clone()])?;
        let line = rstrip(interp, &line)?;
        s = binop(interp, &s, BinaryOp::Add, &line)?;
        let nl = newlines(interp, &l)?;
        s = binop(interp, &s, BinaryOp::Add, &nl)?;
    }
    Ok(s)
}

/// `formatstring(cols, colwidth, spacing)` over already-collected columns.
fn format_columns(
    interp: &mut Interpreter,
    cols: &[Value],
    colwidth: &Value,
    spacing: &Value,
) -> Result<Value> {
    let spacing = binop(interp, spacing, BinaryOp::Mul, &Value::string(" "))?;
    let mut parts = Vec::new();
    for col in cols {
        parts.push(center(interp, col, colwidth)?);
    }
    call_method(interp, &spacing, "join", &[Value::list(parts)])
}

fn text_formatyear(
    interp: &mut Interpreter,
    this: &Value,
    theyear: &Value,
    w: &Value,
    l: &Value,
    c: &Value,
    m: &Value,
) -> Result<Value> {
    let w = max_of(interp, 2, w)?;
    let l = max_of(interp, 1, l)?;
    let c = max_of(interp, 2, c)?;
    // colwidth = (w + 1) * 7 - 1
    let w1 = add_i(interp, &w, 1)?;
    let w7 = binop(interp, &w1, BinaryOp::Mul, &Value::int(7))?;
    let colwidth = add_i(interp, &w7, -1)?;
    let mut v: Vec<Value> = Vec::new();
    // a(repr(theyear).center(colwidth*m+c*(m-1)).rstrip())
    let year_repr = repr_of(interp, theyear)?;
    let a = binop(interp, &colwidth, BinaryOp::Mul, m)?;
    let m_minus_1 = add_i(interp, m, -1)?;
    let b = binop(interp, &c, BinaryOp::Mul, &m_minus_1)?;
    let total = binop(interp, &a, BinaryOp::Add, &b)?;
    let title = center(interp, &year_repr, &total)?;
    v.push(rstrip(interp, &title)?);
    v.push(newlines(interp, &l)?);
    let header = call_method(interp, this, "formatweekheader", std::slice::from_ref(&w))?;
    let rows = call_method(
        interp,
        this,
        "yeardays2calendar",
        &[theyear.clone(), m.clone()],
    )?;
    for (i, row) in interp.collect_iterable(&rows)?.into_iter().enumerate() {
        // months in this row: range(m*i+1, min(m*(i+1)+1, 13))
        let i = Value::int(i as i64);
        let start = binop(interp, m, BinaryOp::Mul, &i)?;
        let start = add_i(interp, &start, 1)?;
        let next = add_i(interp, &i, 1)?;
        let stop = binop(interp, m, BinaryOp::Mul, &next)?;
        let stop = add_i(interp, &stop, 1)?;
        let stop = call_builtin(interp, "min", &[stop, Value::int(13)])?;
        let range = bi(interp, "range")?;
        let months = call_pos(interp, range, &[start, stop])?;
        let months = interp.collect_iterable(&months)?;
        v.push(newlines(interp, &l)?);
        let mut names = Vec::new();
        for k in &months {
            names.push(call_method(
                interp,
                this,
                "formatmonthname",
                &[
                    theyear.clone(),
                    k.clone(),
                    colwidth.clone(),
                    Value::bool_(false),
                ],
            )?);
        }
        let line = format_columns(interp, &names, &colwidth, &c)?;
        v.push(rstrip(interp, &line)?);
        v.push(newlines(interp, &l)?);
        let headers: Vec<Value> = months.iter().map(|_| header.clone()).collect();
        let line = format_columns(interp, &headers, &colwidth, &c)?;
        v.push(rstrip(interp, &line)?);
        v.push(newlines(interp, &l)?);
        // max number of weeks for this row
        let cals = interp.collect_iterable(&row)?;
        let mut height: Option<Value> = None;
        for cal in &cals {
            let len = call_builtin(interp, "len", std::slice::from_ref(cal))?;
            height = Some(match height {
                None => len,
                Some(best) => {
                    if cmp(interp, &len, BinaryOp::Gt, &best)? {
                        len
                    } else {
                        best
                    }
                }
            });
        }
        let Some(height) = height else {
            return Err(value_error("max() arg is an empty sequence"));
        };
        let range = bi(interp, "range")?;
        let rows_range = call_pos(interp, range, &[height])?;
        for j in interp.collect_iterable(&rows_range)? {
            let mut weeks = Vec::new();
            for cal in &cals {
                let len = call_builtin(interp, "len", std::slice::from_ref(cal))?;
                if cmp(interp, &j, BinaryOp::Ge, &len)? {
                    weeks.push(Value::string(""));
                } else {
                    let week = interp.eval_index(cal, j.clone())?;
                    weeks.push(call_method(interp, this, "formatweek", &[week, w.clone()])?);
                }
            }
            let line = format_columns(interp, &weeks, &colwidth, &c)?;
            v.push(rstrip(interp, &line)?);
            v.push(newlines(interp, &l)?);
        }
    }
    join_strs(interp, "", v)
}

// ---------------------------------------------------------------------------
// HTMLCalendar
// ---------------------------------------------------------------------------

fn html_formatday(
    interp: &mut Interpreter,
    this: &Value,
    day: &Value,
    weekday: &Value,
) -> Result<Value> {
    if cmp(interp, day, BinaryOp::Eq, &Value::int(0))? {
        // day outside month
        let noday = interp.get_attr(this, "cssclass_noday")?;
        percent(interp, "<td class=\"%s\">&nbsp;</td>", noday)
    } else {
        let classes = interp.get_attr(this, "cssclasses")?;
        let class = interp.eval_index(&classes, weekday.clone())?;
        percent(
            interp,
            "<td class=\"%s\">%d</td>",
            Value::tuple(vec![class, day.clone()]),
        )
    }
}

fn html_formatweek(interp: &mut Interpreter, this: &Value, theweek: &Value) -> Result<Value> {
    let mut parts = Vec::new();
    for item in interp.collect_iterable(theweek)? {
        let [d, wd] = unpack::<2>(interp, &item)?;
        parts.push(call_method(interp, this, "formatday", &[d, wd])?);
    }
    let s = join_strs(interp, "", parts)?;
    percent(interp, "<tr>%s</tr>", s)
}

fn html_formatweekday(interp: &mut Interpreter, this: &Value, day: &Value) -> Result<Value> {
    let heads = interp.get_attr(this, "cssclasses_weekday_head")?;
    let class = interp.eval_index(&heads, day.clone())?;
    let abbr = module_attr(interp, "day_abbr")?;
    let name = interp.eval_index(&abbr, day.clone())?;
    percent(
        interp,
        "<th class=\"%s\">%s</th>",
        Value::tuple(vec![class, name]),
    )
}

fn html_formatweekheader(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let days = call_method(interp, this, "iterweekdays", &[])?;
    let mut parts = Vec::new();
    for i in interp.collect_iterable(&days)? {
        parts.push(call_method(interp, this, "formatweekday", &[i])?);
    }
    let s = join_strs(interp, "", parts)?;
    percent(interp, "<tr>%s</tr>", s)
}

fn html_formatmonthname(
    interp: &mut Interpreter,
    this: &Value,
    theyear: &Value,
    themonth: &Value,
    withyear: &Value,
) -> Result<Value> {
    let names = module_attr(interp, "month_name")?;
    let name = interp.eval_index(&names, themonth.clone())?;
    let s = if truthy(interp, withyear)? {
        percent(interp, "%s %s", Value::tuple(vec![name, theyear.clone()]))?
    } else {
        percent(interp, "%s", name)?
    };
    let head = interp.get_attr(this, "cssclass_month_head")?;
    percent(
        interp,
        "<tr><th colspan=\"7\" class=\"%s\">%s</th></tr>",
        Value::tuple(vec![head, s]),
    )
}

fn html_formatmonth(
    interp: &mut Interpreter,
    this: &Value,
    theyear: &Value,
    themonth: &Value,
    withyear: &Value,
) -> Result<Value> {
    let mut v: Vec<Value> = Vec::new();
    let class = interp.get_attr(this, "cssclass_month")?;
    v.push(percent(
        interp,
        "<table border=\"0\" cellpadding=\"0\" cellspacing=\"0\" class=\"%s\">",
        class,
    )?);
    v.push(Value::string("\n"));
    let name = {
        let callee = interp.get_attr(this, "formatmonthname")?;
        call_kw(
            interp,
            callee,
            &[theyear.clone(), themonth.clone()],
            &[("withyear", withyear.clone())],
        )?
    };
    v.push(name);
    v.push(Value::string("\n"));
    v.push(call_method(interp, this, "formatweekheader", &[])?);
    v.push(Value::string("\n"));
    let weeks = call_method(
        interp,
        this,
        "monthdays2calendar",
        &[theyear.clone(), themonth.clone()],
    )?;
    for week in interp.collect_iterable(&weeks)? {
        v.push(call_method(interp, this, "formatweek", &[week])?);
        v.push(Value::string("\n"));
    }
    v.push(Value::string("</table>"));
    v.push(Value::string("\n"));
    join_strs(interp, "", v)
}

fn html_formatyear(
    interp: &mut Interpreter,
    this: &Value,
    theyear: &Value,
    width: &Value,
) -> Result<Value> {
    let mut v: Vec<Value> = Vec::new();
    let width = call_builtin(interp, "max", &[width.clone(), Value::int(1)])?;
    let class = interp.get_attr(this, "cssclass_year")?;
    v.push(percent(
        interp,
        "<table border=\"0\" cellpadding=\"0\" cellspacing=\"0\" class=\"%s\">",
        class,
    )?);
    v.push(Value::string("\n"));
    let head = interp.get_attr(this, "cssclass_year_head")?;
    v.push(percent(
        interp,
        "<tr><th colspan=\"%d\" class=\"%s\">%s</th></tr>",
        Value::tuple(vec![width.clone(), head, theyear.clone()]),
    )?);
    // for i in range(JANUARY, JANUARY+12, width):
    let january = module_attr(interp, "JANUARY")?;
    let stop = add_i(interp, &january, 12)?;
    let range = bi(interp, "range")?;
    let starts = call_pos(interp, range, &[january, stop, width.clone()])?;
    for i in interp.collect_iterable(&starts)? {
        // months in this row
        let end = binop(interp, &i, BinaryOp::Add, &width)?;
        let end = call_builtin(interp, "min", &[end, Value::int(13)])?;
        let range = bi(interp, "range")?;
        let months = call_pos(interp, range, &[i, end])?;
        v.push(Value::string("<tr>"));
        for m in interp.collect_iterable(&months)? {
            v.push(Value::string("<td>"));
            let callee = interp.get_attr(this, "formatmonth")?;
            v.push(call_kw(
                interp,
                callee,
                &[theyear.clone(), m],
                &[("withyear", Value::bool_(false))],
            )?);
            v.push(Value::string("</td>"));
        }
        v.push(Value::string("</tr>"));
    }
    v.push(Value::string("</table>"));
    join_strs(interp, "", v)
}

fn html_formatyearpage(
    interp: &mut Interpreter,
    this: &Value,
    theyear: &Value,
    width: &Value,
    css: &Value,
    encoding: Value,
) -> Result<Value> {
    let encoding = if encoding.is_none() {
        let sys = interp.load_module("sys")?;
        call_method(interp, &sys, "getdefaultencoding", &[])?
    } else {
        encoding
    };
    let xml_decl = percent(
        interp,
        "<?xml version=\"1.0\" encoding=\"%s\"?>\n",
        encoding.clone(),
    )?;
    let mut v: Vec<Value> = vec![xml_decl];
    v.push(Value::string(
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">\n",
    ));
    v.push(Value::string("<html>\n"));
    v.push(Value::string("<head>\n"));
    v.push(percent(
        interp,
        "<meta http-equiv=\"Content-Type\" content=\"text/html; charset=%s\" />\n",
        encoding.clone(),
    )?);
    if !css.is_none() {
        v.push(percent(
            interp,
            "<link rel=\"stylesheet\" type=\"text/css\" href=\"%s\" />\n",
            css.clone(),
        )?);
    }
    v.push(percent(
        interp,
        "<title>Calendar for %d</title>\n",
        theyear.clone(),
    )?);
    v.push(Value::string("</head>\n"));
    v.push(Value::string("<body>\n"));
    v.push(call_method(
        interp,
        this,
        "formatyear",
        &[theyear.clone(), width.clone()],
    )?);
    v.push(Value::string("</body>\n"));
    v.push(Value::string("</html>\n"));
    let page = join_strs(interp, "", v)?;
    call_method(
        interp,
        &page,
        "encode",
        &[encoding, Value::string("xmlcharrefreplace")],
    )
}

// ---------------------------------------------------------------------------
// Locale support
// ---------------------------------------------------------------------------

/// `_locale.setlocale(_locale.LC_TIME, value)`.
fn set_time_locale(interp: &mut Interpreter, value: Value) -> Result<Value> {
    let locale = module_attr(interp, "_locale")?;
    let lc_time = interp.get_attr(&locale, "LC_TIME")?;
    call_method(interp, &locale, "setlocale", &[lc_time, value])
}

fn different_locale_enter(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let old = set_time_locale(interp, Value::none())?;
    interp.assign_attr(this.clone(), "oldlocale", old)?;
    let locale = interp.get_attr(this, "locale")?;
    set_time_locale(interp, locale)?;
    Ok(Value::none())
}

fn different_locale_exit(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let old = interp.get_attr(this, "oldlocale")?;
    if old.is_none() {
        return Ok(Value::none());
    }
    set_time_locale(interp, old)?;
    Ok(Value::none())
}

/// `with different_locale(self.locale): return body()`.
fn with_locale(
    interp: &mut Interpreter,
    this: &Value,
    body: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<Value> {
    let class = module_attr(interp, "different_locale")?;
    let locale = interp.get_attr(this, "locale")?;
    let guard = call_pos(interp, class, &[locale])?;
    call_method(interp, &guard, "__enter__", &[])?;
    let outcome = body(interp);
    call_method(
        interp,
        &guard,
        "__exit__",
        &[Value::none(), Value::none(), Value::none()],
    )?;
    outcome
}

/// `_get_default_locale()`.
fn get_default_locale(interp: &mut Interpreter) -> Result<Value> {
    let locale = set_time_locale(interp, Value::none())?;
    if cmp(interp, &locale, BinaryOp::Eq, &Value::string("C"))? {
        let class = module_attr(interp, "different_locale")?;
        let guard = call_pos(interp, class, &[Value::string("")])?;
        call_method(interp, &guard, "__enter__", &[])?;
        let inner = set_time_locale(interp, Value::none());
        call_method(
            interp,
            &guard,
            "__exit__",
            &[Value::none(), Value::none(), Value::none()],
        )?;
        return inner;
    }
    Ok(locale)
}

// ---------------------------------------------------------------------------
// Module-level interface
// ---------------------------------------------------------------------------

fn module_setfirstweekday(interp: &mut Interpreter, firstweekday: Value) -> Result<Value> {
    let monday = module_attr(interp, "MONDAY")?;
    let sunday = module_attr(interp, "SUNDAY")?;
    let ok = cmp(interp, &monday, BinaryOp::Le, &firstweekday)?
        && cmp(interp, &firstweekday, BinaryOp::Le, &sunday)?;
    if !ok {
        return Err(illegal_weekday_error(interp, &firstweekday));
    }
    let c = module_attr(interp, "c")?;
    interp.assign_attr(c, "firstweekday", firstweekday)?;
    Ok(Value::none())
}

fn collect_cols(interp: &mut Interpreter, cols: &Value) -> Result<Vec<Value>> {
    interp.collect_iterable(cols)
}

/// Build `Day` / `Month` the way `@global_enum class X(IntEnum)` does and
/// export their members onto the module.
fn install_enums(interp: &mut Interpreter, module: &Rc<RefCell<PyModule>>) -> Result<()> {
    let enum_mod = interp.load_module("enum")?;
    let global_enum = interp.get_attr(&enum_mod, "global_enum")?;
    let module_value = Value::py_module(Rc::clone(module));
    for (class_name, names, first) in [
        ("Month", &MONTH_NAMES[..], 1_i64),
        ("Day", &DAY_NAMES[..], 0_i64),
    ] {
        let members: Vec<(&str, i64)> = names
            .iter()
            .enumerate()
            .map(|(i, name)| (*name, first + i as i64))
            .collect();
        let cls = crate::builtin_modules::macros::build_int_enum(
            interp,
            MODULE_NAME,
            class_name,
            &members,
        )?;
        module
            .borrow_mut()
            .insert_attr(class_name.to_string(), cls.clone());
        call_pos(interp, global_enum.clone(), std::slice::from_ref(&cls))?;
        for (name, _) in &members {
            let member = interp.get_attr(&cls, name)?;
            module_value_insert(&module_value, name, member);
        }
    }
    Ok(())
}

fn module_value_insert(module: &Value, name: &str, value: Value) {
    if let ValueKind::PyModule(m) = module.kind() {
        m.borrow_mut().insert_attr(name.to_string(), value);
    }
}

fn class_rc_of(
    module: &Rc<RefCell<PyModule>>,
    name: &str,
) -> Option<Rc<RefCell<crate::value::PyClass>>> {
    let value = module.borrow().get_attr_value(name)?;
    match value.kind() {
        ValueKind::PyClass(cls) => Some(Rc::clone(cls)),
        _ => None,
    }
}

/// Post-import wiring that the CPython source performs at import time.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let module_value = Value::py_module(Rc::clone(module));

    // import sys, datetime, locale as _locale, warnings;
    // from enum import IntEnum, global_enum; from itertools import repeat
    let sys = interp.load_module("sys")?;
    let datetime = interp.load_module("datetime")?;
    let locale = interp.load_module("locale")?;
    let warnings = interp.load_module("warnings")?;
    let enum_mod = interp.load_module("enum")?;
    let itertools = interp.load_module("itertools")?;
    let int_enum = interp.get_attr(&enum_mod, "IntEnum")?;
    let global_enum = interp.get_attr(&enum_mod, "global_enum")?;
    let repeat = interp.get_attr(&itertools, "repeat")?;
    for (name, value) in [
        ("sys", sys),
        ("datetime", datetime.clone()),
        ("_locale", locale),
        ("warnings", warnings),
        ("IntEnum", int_enum),
        ("global_enum", global_enum),
        ("repeat", repeat),
    ] {
        module_value_insert(&module_value, name, value);
    }

    // `error = ValueError`
    let value_error_cls = bi(interp, "ValueError")?;
    module_value_insert(&module_value, "error", value_error_cls);

    install_enums(interp, module)?;

    // `cssclasses_weekday_head = cssclasses` (the very same list).
    if let Some(html) = class_rc_of(module, "HTMLCalendar") {
        let shared = html.borrow().attrs.get("cssclasses").cloned();
        if let Some(shared) = shared {
            html.borrow_mut()
                .attrs
                .insert("cssclasses_weekday_head".to_string(), shared);
        }
    }

    // `_localized_month._months` / `_localized_day._days`.
    let empty_name = interp.get_attr(&module_value, "_empty_month_name")?;
    module.borrow_mut().attrs.shift_remove("_empty_month_name");
    let months = name_formatters(interp, true, empty_name)?;
    let days = name_formatters(interp, false, Value::none())?;
    if let Some(cls) = class_rc_of(module, "_localized_month") {
        cls.borrow_mut().attrs.insert("_months".to_string(), months);
    }
    if let Some(cls) = class_rc_of(module, "_localized_day") {
        cls.borrow_mut().attrs.insert("_days".to_string(), days);
    }

    // day_name / day_abbr / month_name / month_abbr
    let day_cls = module_attr(interp, "_localized_day")?;
    let month_cls = module_attr(interp, "_localized_month")?;
    let day_name = call_pos(interp, day_cls.clone(), &[Value::string("%A")])?;
    let day_abbr = call_pos(interp, day_cls, &[Value::string("%a")])?;
    let month_name = call_pos(interp, month_cls.clone(), &[Value::string("%B")])?;
    let month_abbr = call_pos(interp, month_cls, &[Value::string("%b")])?;
    module_value_insert(&module_value, "day_name", day_name);
    module_value_insert(&module_value, "day_abbr", day_abbr);
    module_value_insert(&module_value, "month_name", month_name);
    module_value_insert(&module_value, "month_abbr", month_abbr);

    // `c = TextCalendar()` and the old module-level interface (bound methods
    // of `c`).
    let text_calendar = module_attr(interp, "TextCalendar")?;
    let c = call_pos(interp, text_calendar, &[])?;
    module_value_insert(&module_value, "c", c.clone());
    for (name, method) in [
        ("firstweekday", "getfirstweekday"),
        ("monthcalendar", "monthdayscalendar"),
        ("prweek", "prweek"),
        ("week", "formatweek"),
        ("weekheader", "formatweekheader"),
        ("prmonth", "prmonth"),
        ("month", "formatmonth"),
        ("calendar", "formatyear"),
        ("prcal", "pryear"),
    ] {
        let bound = interp.get_attr(&c, method)?;
        module_value_insert(&module_value, name, bound);
    }

    // `_EPOCH_ORD = datetime.date(EPOCH, 1, 1).toordinal()`
    let date = interp.get_attr(&datetime, "date")?;
    let epoch = call_pos(
        interp,
        date,
        &[Value::int(EPOCH), Value::int(1), Value::int(1)],
    )?;
    let epoch_ord = call_method(interp, &epoch, "toordinal", &[])?;
    module_value_insert(&module_value, "_EPOCH_ORD", epoch_ord);
    Ok(())
}

fn all_list() -> Value {
    let mut names: Vec<Value> = ALL.iter().map(|n| Value::string(*n)).collect();
    names.extend(ALL_DAYS.iter().map(|n| Value::string(*n)));
    Value::list(names)
}

fn mdays_list() -> Value {
    Value::list(MDAYS.iter().map(|n| Value::int(*n)).collect())
}

fn css_classes() -> Value {
    Value::list(
        ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
            .iter()
            .map(|n| Value::string(*n))
            .collect(),
    )
}

/// The positional arguments after the leading `self` of `*args` methods.
fn drop_varargs(args: &[ExpandedCallArg], keep: usize) -> Vec<ExpandedCallArg> {
    let mut positional = 0usize;
    args.iter()
        .filter(|arg| {
            if arg.name.is_some() {
                return true;
            }
            positional += 1;
            positional <= keep
        })
        .cloned()
        .collect()
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
        "mdays" => mdays_list(),
        "EPOCH" => Value::int(EPOCH),
        "_colwidth" => Value::int(COLWIDTH),
        "_spacing" => Value::int(SPACING),
    }

    // `__getattr__` of PEP 562: the deprecated `January` / `February`.
    fn __getattr__(args) -> Result<Value> {
        let mut b = args::bind(&SIG_GETATTR, args)?;
        let name = b.take_or_none(0);
        let text = name.as_str().unwrap_or_default().to_string();
        if text == "January" || text == "February" {
            let warnings = _interp.load_module("warnings")?;
            let message = format!(
                "The '{text}' attribute is deprecated, use '{}' instead",
                text.to_uppercase()
            );
            let category = bi(_interp, "DeprecationWarning")?;
            let warn = _interp.get_attr(&warnings, "warn")?;
            call_kw(
                _interp,
                warn,
                &[Value::string(message), category],
                &[("stacklevel", Value::int(2))],
            )?;
            return Ok(Value::int(if text == "January" { 1 } else { 2 }));
        }
        Err(PyError::named(
            "AttributeError",
            format!("module '{MODULE_NAME}' has no attribute '{text}'"),
        ))
    }

    class IllegalMonthError("ValueError") {
        fn __init__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_ILLEGAL_MONTH_INIT, args)?;
            let this = b.take_or_none(0);
            let month = b.take_or_none(1);
            _interp.assign_attr(this, "month", month)?;
            Ok(Value::none())
        }

        fn __str__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_ILLEGAL_MONTH_STR, args)?;
            let this = b.take_or_none(0);
            let month = _interp.get_attr(&this, "month")?;
            percent(_interp, "bad month number %r; must be 1-12", month)
        }
    }

    class IllegalWeekdayError("ValueError") {
        fn __init__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_ILLEGAL_WEEKDAY_INIT, args)?;
            let this = b.take_or_none(0);
            let weekday = b.take_or_none(1);
            _interp.assign_attr(this, "weekday", weekday)?;
            Ok(Value::none())
        }

        fn __str__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_ILLEGAL_WEEKDAY_STR, args)?;
            let this = b.take_or_none(0);
            let weekday = _interp.get_attr(&this, "weekday")?;
            percent(
                _interp,
                "bad weekday number %r; must be 0 (Monday) to 6 (Sunday)",
                weekday,
            )
        }
    }

    class _localized_month {
        fn __init__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALIZED_INIT, args)?;
            let this = b.take_or_none(0);
            let format = b.take_or_none(1);
            _interp.assign_attr(this, "format", format)?;
            Ok(Value::none())
        }

        fn __getitem__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALIZED_MONTH_GETITEM, args)?;
            let this = b.take_or_none(0);
            let index = b.take_or_none(1);
            localized_getitem(_interp, &this, &index, "_months")
        }

        fn __len__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALIZED_MONTH_LEN, args)?;
            let _this = b.take_or_none(0);
            Ok(Value::int(13))
        }
    }

    class _localized_day {
        fn __init__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALIZED_DAY_INIT, args)?;
            let this = b.take_or_none(0);
            let format = b.take_or_none(1);
            _interp.assign_attr(this, "format", format)?;
            Ok(Value::none())
        }

        fn __getitem__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALIZED_DAY_GETITEM, args)?;
            let this = b.take_or_none(0);
            let index = b.take_or_none(1);
            localized_getitem(_interp, &this, &index, "_days")
        }

        fn __len__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALIZED_DAY_LEN, args)?;
            let _this = b.take_or_none(0);
            Ok(Value::int(7))
        }
    }

    /// `lambda x: ""` of `_localized_month._months[0]`; moved off the module
    /// by `post_load_init`.
    fn _empty_month_name(_format: PyValue) -> Result<Value> {
        Ok(Value::string(""))
    }

    fn isleap(args) -> Result<Value> {
        let mut b = args::bind(&SIG_ISLEAP, args)?;
        let year = b.take_or_none(0);
        Ok(Value::bool_(isleap_value(_interp, &year)?))
    }

    fn leapdays(args) -> Result<Value> {
        let mut b = args::bind(&SIG_LEAPDAYS, args)?;
        let y1 = b.take_or_none(0);
        let y2 = b.take_or_none(1);
        leapdays_value(_interp, &y1, &y2)
    }

    fn weekday(args) -> Result<Value> {
        let mut b = args::bind(&SIG_WEEKDAY, args)?;
        let year = b.take_or_none(0);
        let month = b.take_or_none(1);
        let day = b.take_or_none(2);
        let n = weekday_i64(_interp, &year, &month, &day)?;
        day_member(_interp, n)
    }

    fn monthrange(args) -> Result<Value> {
        let mut b = args::bind(&SIG_MONTHRANGE, args)?;
        let year = b.take_or_none(0);
        let month = b.take_or_none(1);
        let (day1, ndays, _) = monthrange_parts(_interp, &year, &month)?;
        let day1 = day_member(_interp, day1)?;
        Ok(Value::tuple(vec![day1, Value::int(ndays)]))
    }

    class Calendar {
        constants {
            "__doc__" => Value::string(docs::CALENDAR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_INIT, args)?;
            let this = b.take_or_none(0);
            let firstweekday = b.take_or(1, || Value::int(0));
            calendar_init(_interp, &this, firstweekday)
        }

        fn getfirstweekday(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_GETFIRST, args)?;
            let this = b.take_or_none(0);
            get_first_weekday(_interp, &this)
        }

        fn setfirstweekday(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_SETFIRST, args)?;
            let this = b.take_or_none(0);
            let firstweekday = b.take_or_none(1);
            set_first_weekday(_interp, &this, firstweekday)?;
            Ok(Value::none())
        }

        #[getter]
        fn firstweekday(#[positional_only] this: PyValueRef<'_>) -> Result<Value> {
            get_first_weekday(_interp, this.0)
        }

        #[setter("firstweekday")]
        fn set_firstweekday_property(
            #[positional_only] this: PyValueRef<'_>,
            value: PyValue,
        ) -> Result<Value> {
            set_first_weekday(_interp, this.0, value.0)?;
            Ok(Value::none())
        }

        fn iterweekdays(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_ITERWEEKDAYS, args)?;
            let this = b.take_or_none(0);
            Ok(make_generator(GenKind::WeekDays, this, Value::none(), Value::none()))
        }

        fn itermonthdates(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_MONTHDATES, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let month = b.take_or_none(2);
            Ok(make_generator(GenKind::MonthDates, this, year, month))
        }

        fn itermonthdays(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_MONTHDAYS, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let month = b.take_or_none(2);
            Ok(make_generator(GenKind::MonthDays, this, year, month))
        }

        fn itermonthdays2(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_MONTHDAYS2, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let month = b.take_or_none(2);
            Ok(make_generator(GenKind::MonthDays2, this, year, month))
        }

        fn itermonthdays3(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_MONTHDAYS3, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let month = b.take_or_none(2);
            Ok(make_generator(GenKind::MonthDays3, this, year, month))
        }

        fn itermonthdays4(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_MONTHDAYS4, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let month = b.take_or_none(2);
            Ok(make_generator(GenKind::MonthDays4, this, year, month))
        }

        fn monthdatescalendar(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_MONTHDATESCAL, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let month = b.take_or_none(2);
            month_matrix(_interp, &this, "itermonthdates", &year, &month)
        }

        fn monthdays2calendar(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_MONTHDAYS2CAL, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let month = b.take_or_none(2);
            month_matrix(_interp, &this, "itermonthdays2", &year, &month)
        }

        fn monthdayscalendar(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_MONTHDAYSCAL, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let month = b.take_or_none(2);
            month_matrix(_interp, &this, "itermonthdays", &year, &month)
        }

        fn yeardatescalendar(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_YEARDATES, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let width = b.take_or(2, || Value::int(3));
            year_matrix(_interp, &this, "monthdatescalendar", &year, &width)
        }

        fn yeardays2calendar(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_YEARDAYS2, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let width = b.take_or(2, || Value::int(3));
            year_matrix(_interp, &this, "monthdays2calendar", &year, &width)
        }

        fn yeardayscalendar(args) -> Result<Value> {
            let mut b = args::bind(&SIG_CAL_YEARDAYS, args)?;
            let this = b.take_or_none(0);
            let year = b.take_or_none(1);
            let width = b.take_or(2, || Value::int(3));
            year_matrix(_interp, &this, "monthdayscalendar", &year, &width)
        }
    }

    class TextCalendar("Calendar") {
        constants {
            "__doc__" => Value::string(docs::TEXTCALENDAR_DOC),
        }

        fn prweek(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TEXT_PRWEEK, args)?;
            let this = b.take_or_none(0);
            let theweek = b.take_or_none(1);
            let width = b.take_or_none(2);
            let text = call_method(_interp, &this, "formatweek", &[theweek, width])?;
            print_no_newline(_interp, text)
        }

        fn formatday(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TEXT_FORMATDAY, args)?;
            let _this = b.take_or_none(0);
            let day = b.take_or_none(1);
            let _weekday = b.take_or_none(2);
            let width = b.take_or_none(3);
            text_formatday(_interp, &day, &width)
        }

        fn formatweek(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TEXT_FORMATWEEK, args)?;
            let this = b.take_or_none(0);
            let theweek = b.take_or_none(1);
            let width = b.take_or_none(2);
            text_formatweek(_interp, &this, &theweek, &width)
        }

        fn formatweekday(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TEXT_FORMATWEEKDAY, args)?;
            let _this = b.take_or_none(0);
            let day = b.take_or_none(1);
            let width = b.take_or_none(2);
            text_formatweekday(_interp, &day, &width)
        }

        fn formatweekheader(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TEXT_FORMATWEEKHEADER, args)?;
            let this = b.take_or_none(0);
            let width = b.take_or_none(1);
            text_formatweekheader(_interp, &this, &width)
        }

        fn formatmonthname(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TEXT_FORMATMONTHNAME, args)?;
            let _this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let themonth = b.take_or_none(2);
            let width = b.take_or_none(3);
            let withyear = b.take_or(4, || Value::bool_(true));
            text_formatmonthname(_interp, &theyear, &themonth, &width, &withyear)
        }

        fn prmonth(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TEXT_PRMONTH, args)?;
            let this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let themonth = b.take_or_none(2);
            let w = b.take_or(3, || Value::int(0));
            let l = b.take_or(4, || Value::int(0));
            let text = call_method(_interp, &this, "formatmonth", &[theyear, themonth, w, l])?;
            print_no_newline(_interp, text)
        }

        fn formatmonth(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TEXT_FORMATMONTH, args)?;
            let this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let themonth = b.take_or_none(2);
            let w = b.take_or(3, || Value::int(0));
            let l = b.take_or(4, || Value::int(0));
            text_formatmonth(_interp, &this, &theyear, &themonth, &w, &l)
        }

        fn formatyear(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TEXT_FORMATYEAR, args)?;
            let this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let w = b.take_or(2, || Value::int(2));
            let l = b.take_or(3, || Value::int(1));
            let c = b.take_or(4, || Value::int(6));
            let m = b.take_or(5, || Value::int(3));
            text_formatyear(_interp, &this, &theyear, &w, &l, &c, &m)
        }

        fn pryear(args) -> Result<Value> {
            let mut b = args::bind(&SIG_TEXT_PRYEAR, args)?;
            let this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let w = b.take_or(2, || Value::int(0));
            let l = b.take_or(3, || Value::int(0));
            let c = b.take_or(4, || Value::int(6));
            let m = b.take_or(5, || Value::int(3));
            let text = call_method(_interp, &this, "formatyear", &[theyear, w, l, c, m])?;
            print_no_newline(_interp, text)
        }
    }

    class HTMLCalendar("Calendar") {
        constants {
            "__doc__" => Value::string(docs::HTMLCALENDAR_DOC),
            "cssclasses" => css_classes(),
            "cssclass_noday" => Value::string("noday"),
            "cssclass_month_head" => Value::string("month"),
            "cssclass_month" => Value::string("month"),
            "cssclass_year_head" => Value::string("year"),
            "cssclass_year" => Value::string("year"),
        }

        fn formatday(args) -> Result<Value> {
            let mut b = args::bind(&SIG_HTML_FORMATDAY, args)?;
            let this = b.take_or_none(0);
            let day = b.take_or_none(1);
            let weekday = b.take_or_none(2);
            html_formatday(_interp, &this, &day, &weekday)
        }

        fn formatweek(args) -> Result<Value> {
            let mut b = args::bind(&SIG_HTML_FORMATWEEK, args)?;
            let this = b.take_or_none(0);
            let theweek = b.take_or_none(1);
            html_formatweek(_interp, &this, &theweek)
        }

        fn formatweekday(args) -> Result<Value> {
            let mut b = args::bind(&SIG_HTML_FORMATWEEKDAY, args)?;
            let this = b.take_or_none(0);
            let day = b.take_or_none(1);
            html_formatweekday(_interp, &this, &day)
        }

        fn formatweekheader(args) -> Result<Value> {
            let mut b = args::bind(&SIG_HTML_FORMATWEEKHEADER, args)?;
            let this = b.take_or_none(0);
            html_formatweekheader(_interp, &this)
        }

        fn formatmonthname(args) -> Result<Value> {
            let mut b = args::bind(&SIG_HTML_FORMATMONTHNAME, args)?;
            let this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let themonth = b.take_or_none(2);
            let withyear = b.take_or(3, || Value::bool_(true));
            html_formatmonthname(_interp, &this, &theyear, &themonth, &withyear)
        }

        fn formatmonth(args) -> Result<Value> {
            let mut b = args::bind(&SIG_HTML_FORMATMONTH, args)?;
            let this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let themonth = b.take_or_none(2);
            let withyear = b.take_or(3, || Value::bool_(true));
            html_formatmonth(_interp, &this, &theyear, &themonth, &withyear)
        }

        fn formatyear(args) -> Result<Value> {
            let mut b = args::bind(&SIG_HTML_FORMATYEAR, args)?;
            let this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let width = b.take_or(2, || Value::int(3));
            html_formatyear(_interp, &this, &theyear, &width)
        }

        fn formatyearpage(args) -> Result<Value> {
            let mut b = args::bind(&SIG_HTML_FORMATYEARPAGE, args)?;
            let this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let width = b.take_or(2, || Value::int(3));
            let css = b.take_or(3, || Value::string("calendar.css"));
            let encoding = b.take_or_none(4);
            html_formatyearpage(_interp, &this, &theyear, &width, &css, encoding)
        }
    }

    class different_locale {
        fn __init__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_DIFF_LOCALE_INIT, args)?;
            let this = b.take_or_none(0);
            let locale = b.take_or_none(1);
            _interp.assign_attr(this.clone(), "locale", locale)?;
            _interp.assign_attr(this, "oldlocale", Value::none())?;
            Ok(Value::none())
        }

        fn __enter__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_DIFF_LOCALE_ENTER, args)?;
            let this = b.take_or_none(0);
            different_locale_enter(_interp, &this)
        }

        fn __exit__(args) -> Result<Value> {
            // `def __exit__(self, *args)`
            let kept = drop_varargs(args, 1);
            let mut b = args::bind(&SIG_DIFF_LOCALE_EXIT, &kept)?;
            let this = b.take_or_none(0);
            different_locale_exit(_interp, &this)
        }
    }

    fn _get_default_locale(args) -> Result<Value> {
        let _ = args::bind(&SIG_GET_DEFAULT_LOCALE, args)?;
        get_default_locale(_interp)
    }

    class LocaleTextCalendar("TextCalendar") {
        constants {
            "__doc__" => Value::string(docs::LOCALETEXTCALENDAR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALE_TEXT_INIT, args)?;
            let this = b.take_or_none(0);
            let firstweekday = b.take_or(1, || Value::int(0));
            let mut locale = b.take_or_none(2);
            calendar_init(_interp, &this, firstweekday)?;
            if locale.is_none() {
                locale = get_default_locale(_interp)?;
            }
            _interp.assign_attr(this, "locale", locale)?;
            Ok(Value::none())
        }

        fn formatweekday(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALE_TEXT_FORMATWEEKDAY, args)?;
            let this = b.take_or_none(0);
            let day = b.take_or_none(1);
            let width = b.take_or_none(2);
            with_locale(_interp, &this, |interp| text_formatweekday(interp, &day, &width))
        }

        fn formatmonthname(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALE_TEXT_FORMATMONTHNAME, args)?;
            let this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let themonth = b.take_or_none(2);
            let width = b.take_or_none(3);
            let withyear = b.take_or(4, || Value::bool_(true));
            with_locale(_interp, &this, |interp| {
                text_formatmonthname(interp, &theyear, &themonth, &width, &withyear)
            })
        }
    }

    class LocaleHTMLCalendar("HTMLCalendar") {
        constants {
            "__doc__" => Value::string(docs::LOCALEHTMLCALENDAR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALE_HTML_INIT, args)?;
            let this = b.take_or_none(0);
            let firstweekday = b.take_or(1, || Value::int(0));
            let mut locale = b.take_or_none(2);
            calendar_init(_interp, &this, firstweekday)?;
            if locale.is_none() {
                locale = get_default_locale(_interp)?;
            }
            _interp.assign_attr(this, "locale", locale)?;
            Ok(Value::none())
        }

        fn formatweekday(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALE_HTML_FORMATWEEKDAY, args)?;
            let this = b.take_or_none(0);
            let day = b.take_or_none(1);
            with_locale(_interp, &this.clone(), |interp| {
                html_formatweekday(interp, &this, &day)
            })
        }

        fn formatmonthname(args) -> Result<Value> {
            let mut b = args::bind(&SIG_LOCALE_HTML_FORMATMONTHNAME, args)?;
            let this = b.take_or_none(0);
            let theyear = b.take_or_none(1);
            let themonth = b.take_or_none(2);
            let withyear = b.take_or(3, || Value::bool_(true));
            with_locale(_interp, &this.clone(), |interp| {
                html_formatmonthname(interp, &this, &theyear, &themonth, &withyear)
            })
        }
    }

    fn setfirstweekday(args) -> Result<Value> {
        let mut b = args::bind(&SIG_SETFIRSTWEEKDAY, args)?;
        let firstweekday = b.take_or_none(0);
        module_setfirstweekday(_interp, firstweekday)
    }

    #[py_name = "format"]
    fn format_cols(args) -> Result<Value> {
        let mut b = args::bind(&SIG_FORMAT, args)?;
        let cols = b.take_or_none(0);
        let colwidth = b.take_or(1, || Value::int(COLWIDTH));
        let spacing = b.take_or(2, || Value::int(SPACING));
        let cols = collect_cols(_interp, &cols)?;
        let text = format_columns(_interp, &cols, &colwidth, &spacing)?;
        let print = bi(_interp, "print")?;
        call_pos(_interp, print, &[text])?;
        Ok(Value::none())
    }

    fn formatstring(args) -> Result<Value> {
        let mut b = args::bind(&SIG_FORMATSTRING, args)?;
        let cols = b.take_or_none(0);
        let colwidth = b.take_or(1, || Value::int(COLWIDTH));
        let spacing = b.take_or(2, || Value::int(SPACING));
        let cols = collect_cols(_interp, &cols)?;
        format_columns(_interp, &cols, &colwidth, &spacing)
    }

    fn timegm(args) -> Result<Value> {
        let mut b = args::bind(&SIG_TIMEGM, args)?;
        let tuple = b.take_or_none(0);
        timegm(_interp, &tuple)
    }

    #[py_name = "main"]
    fn calendar_main(args) -> Result<Value> {
        main_cli::main(_interp, args)
    }
}

#[cfg(test)]
mod tests {
    use crate::interpreter::Interpreter;

    #[test]
    fn subclass_overrides_are_dispatched_through_self() {
        let mut interp = Interpreter::default();
        let src = r#"
import calendar

class Dots(calendar.TextCalendar):
    def formatday(self, day, weekday, width):
        return "." * width if day == 0 else "%*d" % (width, day)

text = Dots().formatmonth(2024, 2)
assert text.splitlines()[2] == ".. .. ..  1  2  3  4", text
assert calendar.monthrange(2024, 2) == (calendar.THURSDAY, 29)
assert calendar.timegm((1970, 1, 2, 0, 0, 0)) == 86400
assert calendar.month_name[2] == "February" and len(calendar.month_abbr) == 13
"#;
        interp
            .exec_source(src, None, None)
            .expect("native calendar should dispatch through subclasses");
    }

    #[test]
    fn iterators_are_lazy_and_validate_the_month_on_first_next() {
        let mut interp = Interpreter::default();
        let src = r#"
import calendar

gen = calendar.Calendar().itermonthdays(2024, 13)
try:
    next(gen)
except calendar.IllegalMonthError as exc:
    assert str(exc) == "bad month number 13; must be 1-12"
else:
    raise AssertionError("expected IllegalMonthError")
assert list(calendar.Calendar(6).iterweekdays()) == [6, 0, 1, 2, 3, 4, 5]
"#;
        interp
            .exec_source(src, None, None)
            .expect("calendar iterators should be lazy");
    }
}
