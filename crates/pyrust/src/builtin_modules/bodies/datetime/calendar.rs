//! Proleptic Gregorian calendar arithmetic (`Modules/_datetimemodule.c`'s
//! "General calendrical helper functions" and normalizers) and the
//! locale-independent name tables used by `strftime` / `strptime`.

use crate::error::{PyError, Result};

pub(super) const MIN_YEAR: i64 = 1;
pub(super) const MAX_YEAR: i64 = 9999;
/// `date(MAXYEAR, 12, 31).toordinal()`.
pub(super) const MAX_ORDINAL: i64 = 3_652_059;
/// `-MAX_DELTA_DAYS <= timedelta.days <= MAX_DELTA_DAYS`.
pub(super) const MAX_DELTA_DAYS: i64 = 999_999_999;

pub(super) const SHORT_WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
pub(super) const FULL_WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
pub(super) const SHORT_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
pub(super) const FULL_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const DAYS_IN_MONTH: [i64; 13] = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
const DAYS_BEFORE_MONTH: [i64; 13] = [0, 0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];

/// Days in 4, 100 and 400 year cycles.
const DI4Y: i64 = 1461;
const DI100Y: i64 = 36_524;
const DI400Y: i64 = 146_097;

pub(super) fn is_leap_year(year: i64) -> bool {
    // CPython casts the year to `unsigned int` first.
    let ayear = year as u32;
    ayear.is_multiple_of(4) && (!ayear.is_multiple_of(100) || ayear.is_multiple_of(400))
}

/// `days_in_month(year, month)` for `1 <= month <= 12` (0 otherwise).
pub(super) fn month_length(year: i64, month: i64) -> i64 {
    if !(1..=12).contains(&month) {
        return 0;
    }
    if month == 2 && is_leap_year(year) {
        29
    } else {
        DAYS_IN_MONTH[month as usize]
    }
}

/// `days_before_month(year, month)`.
pub(super) fn days_before_month(year: i64, month: i64) -> i64 {
    let mut days = DAYS_BEFORE_MONTH[month.clamp(1, 12) as usize];
    if month > 2 && is_leap_year(year) {
        days += 1;
    }
    days
}

/// `days_before_year(year)` (C truncating division, like CPython).
fn days_before_year(year: i64) -> i64 {
    let y = year - 1;
    y * 365 + y / 4 - y / 100 + y / 400
}

/// `check_date_args`.
pub(super) fn validate_ymd(year: i64, month: i64, day: i64) -> Result<()> {
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return Err(PyError::named(
            "ValueError",
            format!("year {year} is out of range"),
        ));
    }
    if !(1..=12).contains(&month) {
        return Err(PyError::named("ValueError", "month must be in 1..12"));
    }
    if day < 1 || day > month_length(year, month) {
        return Err(PyError::named(
            "ValueError",
            "day is out of range for month",
        ));
    }
    Ok(())
}

/// `check_time_args`.
pub(super) fn validate_hms(hour: i64, minute: i64, second: i64, us: i64, fold: i64) -> Result<()> {
    let bad = |msg: &str| Err(PyError::named("ValueError", msg.to_string()));
    if !(0..=23).contains(&hour) {
        return bad("hour must be in 0..23");
    }
    if !(0..=59).contains(&minute) {
        return bad("minute must be in 0..59");
    }
    if !(0..=59).contains(&second) {
        return bad("second must be in 0..59");
    }
    if !(0..=999_999).contains(&us) {
        return bad("microsecond must be in 0..999999");
    }
    if fold != 0 && fold != 1 {
        return bad("fold must be either 0 or 1");
    }
    Ok(())
}

/// Proleptic Gregorian ordinal where `0001-01-01 == 1` (`ymd_to_ord`).
pub(super) fn ymd_to_ord(year: i64, month: i64, day: i64) -> i64 {
    days_before_year(year) + days_before_month(year, month) + day
}

/// Inverse of [`ymd_to_ord`] for `ord >= 1` (`ord_to_ymd`).
pub(super) fn ord_to_ymd(ordinal: i64) -> (i64, i64, i64) {
    let n0 = ordinal - 1;
    let n400 = n0.div_euclid(DI400Y);
    let mut n = n0.rem_euclid(DI400Y);
    let mut year = n400 * 400 + 1;
    let n100 = n / DI100Y;
    n %= DI100Y;
    let n4 = n / DI4Y;
    n %= DI4Y;
    let n1 = n / 365;
    n %= 365;
    year += n100 * 100 + n4 * 4 + n1;
    if n1 == 4 || n100 == 4 {
        return (year - 1, 12, 31);
    }
    let leapyear = n1 == 3 && (n4 != 24 || n100 == 3);
    let mut month = (n + 50) >> 5;
    let mut preceding = DAYS_BEFORE_MONTH[month as usize] + i64::from(month > 2 && leapyear);
    if preceding > n {
        month -= 1;
        preceding -= month_length(year, month);
    }
    n -= preceding;
    (year, month, n + 1)
}

pub(super) fn day_of_year(year: i64, month: i64, day: i64) -> i64 {
    days_before_month(year, month) + day
}

/// Monday = 0 .. Sunday = 6, from an ordinal.
pub(super) fn weekday_from_ord(ord: i64) -> i64 {
    (ord + 6).rem_euclid(7)
}

/// `weekday(year, month, day)`.
pub(super) fn weekday(year: i64, month: i64, day: i64) -> i64 {
    weekday_from_ord(ymd_to_ord(year, month, day))
}

/// Ordinal of the Monday starting ISO week 1 of `year`.
pub(super) fn iso_week1_monday(year: i64) -> i64 {
    let first_day = ymd_to_ord(year, 1, 1);
    let first_weekday = (first_day + 6).rem_euclid(7);
    let mut week1_monday = first_day - first_weekday;
    if first_weekday > 3 {
        week1_monday += 7;
    }
    week1_monday
}

/// `date_isocalendar`: `(iso_year, iso_week, iso_weekday)`.
pub(super) fn calc_iso_calendar(year: i64, month: i64, day: i64) -> (i64, i64, i64) {
    let mut year = year;
    let mut week1_monday = iso_week1_monday(year);
    let today = ymd_to_ord(year, month, day);
    let mut week = (today - week1_monday).div_euclid(7);
    let mut wday = (today - week1_monday).rem_euclid(7);
    if week < 0 {
        year -= 1;
        week1_monday = iso_week1_monday(year);
        week = (today - week1_monday).div_euclid(7);
        wday = (today - week1_monday).rem_euclid(7);
    } else if week >= 52 && today >= iso_week1_monday(year + 1) {
        year += 1;
        week = 0;
    }
    (year, week + 1, wday + 1)
}

/// Why [`iso_to_ymd`] rejected its input.
pub(super) enum IsoError {
    Week,
    Day,
}

/// `iso_to_ymd`: the (unchecked) calendar date of an ISO week date.
pub(super) fn iso_to_ymd(
    iso_year: i64,
    iso_week: i64,
    iso_day: i64,
) -> std::result::Result<(i64, i64, i64), IsoError> {
    if iso_week <= 0 || iso_week >= 53 {
        let mut out_of_range = true;
        if iso_week == 53 {
            // ISO years have 53 weeks on years starting with a Thursday and
            // on leap years starting on a Wednesday.
            let first_weekday = weekday(iso_year, 1, 1);
            if first_weekday == 3 || (first_weekday == 2 && is_leap_year(iso_year)) {
                out_of_range = false;
            }
        }
        if out_of_range {
            return Err(IsoError::Week);
        }
    }
    if iso_day <= 0 || iso_day >= 8 {
        return Err(IsoError::Day);
    }
    let day_1 = iso_week1_monday(iso_year);
    let day_offset = (iso_week - 1) * 7 + iso_day - 1;
    Ok(ord_to_ymd(day_1 + day_offset))
}

/// `date.fromisocalendar` validation and conversion (used by `strptime`).
pub(super) fn from_iso_cal(iso_year: i64, iso_week: i64, iso_day: i64) -> Result<(i64, i64, i64)> {
    if !(MIN_YEAR..=MAX_YEAR).contains(&iso_year) {
        return Err(PyError::named(
            "ValueError",
            format!("Year is out of range: {iso_year}"),
        ));
    }
    match iso_to_ymd(iso_year, iso_week, iso_day) {
        Ok(ymd) => Ok(ymd),
        Err(IsoError::Week) => Err(PyError::named(
            "ValueError",
            format!("Invalid week: {iso_week}"),
        )),
        Err(IsoError::Day) => Err(PyError::named(
            "ValueError",
            format!("Invalid day: {iso_day} (range is [1, 7])"),
        )),
    }
}

/// `divmod(x, y)` for `y > 0` with a non-negative remainder.
pub(super) fn floor_divmod(x: i64, y: i64) -> (i64, i64) {
    (x.div_euclid(y), x.rem_euclid(y))
}

/// `normalize_pair(hi, lo, factor)`.
pub(super) fn normalize_pair(hi: &mut i64, lo: &mut i64, factor: i64) {
    if *lo < 0 || *lo >= factor {
        let (num_hi, rem) = floor_divmod(*lo, factor);
        *lo = rem;
        *hi += num_hi;
    }
}

fn date_overflow() -> PyError {
    PyError::named("OverflowError", "date value out of range")
}

/// `normalize_y_m_d` (`1 <= month <= 12` on entry).
pub(super) fn normalize_date(y: &mut i64, m: &mut i64, d: &mut i64) -> Result<()> {
    let dim = month_length(*y, *m);
    if *d < 1 || *d > dim {
        if *d == 0 {
            *m -= 1;
            if *m > 0 {
                *d = month_length(*y, *m);
            } else {
                *y -= 1;
                *m = 12;
                *d = 31;
            }
        } else if *d == dim + 1 {
            *m += 1;
            *d = 1;
            if *m > 12 {
                *m = 1;
                *y += 1;
            }
        } else {
            let ordinal = ymd_to_ord(*y, *m, 1) + *d - 1;
            if !(1..=MAX_ORDINAL).contains(&ordinal) {
                return Err(date_overflow());
            }
            let (ny, nm, nd) = ord_to_ymd(ordinal);
            *y = ny;
            *m = nm;
            *d = nd;
            return Ok(());
        }
    }
    if (MIN_YEAR..=MAX_YEAR).contains(y) {
        Ok(())
    } else {
        Err(date_overflow())
    }
}

/// `normalize_datetime`.
#[allow(clippy::too_many_arguments)]
pub(super) fn normalize_datetime(
    year: &mut i64,
    month: &mut i64,
    day: &mut i64,
    hour: &mut i64,
    minute: &mut i64,
    second: &mut i64,
    microsecond: &mut i64,
) -> Result<()> {
    normalize_pair(second, microsecond, 1_000_000);
    normalize_pair(minute, second, 60);
    normalize_pair(hour, minute, 60);
    normalize_pair(day, hour, 24);
    normalize_date(year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinals_round_trip() {
        assert_eq!(ymd_to_ord(1, 1, 1), 1);
        assert_eq!(ymd_to_ord(9999, 12, 31), MAX_ORDINAL);
        assert_eq!(ymd_to_ord(1970, 1, 1), 719_163);
        for ord in [1, 59, 60, 365, 366, 730_120, 738_945, MAX_ORDINAL] {
            let (y, m, d) = ord_to_ymd(ord);
            assert_eq!(ymd_to_ord(y, m, d), ord);
        }
        assert_eq!(ord_to_ymd(MAX_ORDINAL), (9999, 12, 31));
        assert_eq!(ord_to_ymd(146_097), (400, 12, 31));
    }

    #[test]
    fn iso_calendar_matches_cpython() {
        assert_eq!(calc_iso_calendar(2024, 1, 1), (2024, 1, 1));
        assert_eq!(calc_iso_calendar(2021, 1, 3), (2020, 53, 7));
        assert_eq!(calc_iso_calendar(2024, 12, 30), (2025, 1, 1));
        assert!(matches!(iso_to_ymd(2024, 53, 1), Err(IsoError::Week)));
        assert!(matches!(iso_to_ymd(2020, 53, 7), Ok((2021, 1, 3))));
        assert!(matches!(iso_to_ymd(2024, 1, 8), Err(IsoError::Day)));
    }

    #[test]
    fn normalize_date_steps() {
        let (mut y, mut m, mut d) = (2024, 3, 0);
        normalize_date(&mut y, &mut m, &mut d).unwrap();
        assert_eq!((y, m, d), (2024, 2, 29));
        let (mut y, mut m, mut d) = (9999, 12, 32);
        assert!(normalize_date(&mut y, &mut m, &mut d).is_err());
        let (mut y, mut m, mut d) = (2024, 1, 400);
        normalize_date(&mut y, &mut m, &mut d).unwrap();
        assert_eq!((y, m, d), (2025, 2, 3));
    }
}
