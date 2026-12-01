//! `strftime` for `date` / `time` / `datetime`: CPython's `wrap_strftime`
//! (which expands `%z`, `%:z`, `%Z` and `%f` itself, lazily and in format
//! order) followed by the C-library `strftime` of the remaining directives,
//! rendered here with the C ("POSIX") locale.

use crate::error::Result;

use super::calendar::{
    FULL_MONTHS, FULL_WEEKDAYS, SHORT_MONTHS, SHORT_WEEKDAYS, calc_iso_calendar,
};

/// The `time.struct_time` fields `strftime` formats.
#[derive(Clone, Copy)]
pub(super) struct TimeTuple {
    pub(super) year: i64,
    pub(super) month: i64,
    pub(super) day: i64,
    pub(super) hour: i64,
    pub(super) minute: i64,
    pub(super) second: i64,
    /// Monday == 0.
    pub(super) wday: i64,
    /// 1-based day of the year.
    pub(super) yday: i64,
}

/// The directives `wrap_strftime` replaces itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Special {
    /// `%z`: `+HHMM[SS[.ffffff]]`.
    Offset,
    /// `%:z`: `+HH:MM[:SS[.ffffff]]`.
    ColonOffset,
    /// `%Z`: the zone name.
    ZoneName,
    /// `%f`: microseconds.
    Micro,
}

fn name_at(table: &'static [&'static str], index: i64) -> &'static str {
    table[index.rem_euclid(table.len() as i64) as usize]
}

/// `format` with the given time tuple; `special` computes the `wrap_strftime`
/// replacements (each at most once, on first use).
pub(super) fn wrap_strftime(
    format: &str,
    tt: &TimeTuple,
    special: &mut dyn FnMut(Special) -> Result<String>,
) -> Result<String> {
    // The format is processed as a C string.
    let format = format.split('\0').next().unwrap_or("");
    let mut cache: [Option<String>; 4] = Default::default();
    let mut replacement = |which: Special| -> Result<String> {
        let slot = &mut cache[which as usize];
        if slot.is_none() {
            *slot = Some(special(which)?);
        }
        Ok(slot.clone().unwrap_or_default())
    };
    let wday_mon0 = tt.wday.rem_euclid(7);
    let wday_sun0 = (wday_mon0 + 1) % 7;
    let month = tt.month.clamp(1, 12);
    let mut out = String::with_capacity(format.len() + 16);
    let mut chars = format.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let Some(spec) = chars.next() else {
            out.push('%');
            break;
        };
        match spec {
            'z' => out.push_str(&replacement(Special::Offset)?),
            ':' if chars.peek() == Some(&'z') => {
                chars.next();
                out.push_str(&replacement(Special::ColonOffset)?);
            }
            'Z' => out.push_str(&replacement(Special::ZoneName)?),
            'f' => out.push_str(&replacement(Special::Micro)?),
            '%' => out.push('%'),
            'Y' => out.push_str(&format!("{:04}", tt.year)),
            'y' => out.push_str(&format!("{:02}", tt.year.rem_euclid(100))),
            'C' => out.push_str(&format!("{:02}", tt.year.div_euclid(100))),
            'm' => out.push_str(&format!("{:02}", tt.month)),
            'd' => out.push_str(&format!("{:02}", tt.day)),
            'e' => out.push_str(&format!("{:2}", tt.day)),
            'H' => out.push_str(&format!("{:02}", tt.hour)),
            'I' => out.push_str(&format!("{:02}", hour12(tt.hour))),
            'p' => out.push_str(if tt.hour < 12 { "AM" } else { "PM" }),
            'M' => out.push_str(&format!("{:02}", tt.minute)),
            'S' => out.push_str(&format!("{:02}", tt.second)),
            'j' => out.push_str(&format!("{:03}", tt.yday)),
            'a' => out.push_str(name_at(&SHORT_WEEKDAYS, wday_mon0)),
            'A' => out.push_str(name_at(&FULL_WEEKDAYS, wday_mon0)),
            'w' => out.push_str(&wday_sun0.to_string()),
            'u' => out.push_str(&(wday_mon0 + 1).to_string()),
            'b' | 'h' => out.push_str(SHORT_MONTHS[(month - 1) as usize]),
            'B' => out.push_str(FULL_MONTHS[(month - 1) as usize]),
            'U' => out.push_str(&format!("{:02}", (tt.yday + 6 - wday_sun0) / 7)),
            'W' => out.push_str(&format!("{:02}", (tt.yday + 6 - wday_mon0) / 7)),
            'G' => {
                let (iso_year, _, _) = calc_iso_calendar(tt.year, month, tt.day);
                out.push_str(&format!("{iso_year:04}"));
            }
            'V' => {
                let (_, iso_week, _) = calc_iso_calendar(tt.year, month, tt.day);
                out.push_str(&format!("{iso_week:02}"));
            }
            'c' => out.push_str(&format!(
                "{} {} {:2} {:02}:{:02}:{:02} {:04}",
                name_at(&SHORT_WEEKDAYS, wday_mon0),
                SHORT_MONTHS[(month - 1) as usize],
                tt.day,
                tt.hour,
                tt.minute,
                tt.second,
                tt.year
            )),
            'x' => out.push_str(&format!(
                "{:02}/{:02}/{:02}",
                tt.month,
                tt.day,
                tt.year.rem_euclid(100)
            )),
            'X' | 'T' => out.push_str(&format!("{:02}:{:02}:{:02}", tt.hour, tt.minute, tt.second)),
            'D' => out.push_str(&format!(
                "{:02}/{:02}/{:02}",
                tt.month,
                tt.day,
                tt.year.rem_euclid(100)
            )),
            'F' => out.push_str(&format!("{:04}-{:02}-{:02}", tt.year, tt.month, tt.day)),
            'R' => out.push_str(&format!("{:02}:{:02}", tt.hour, tt.minute)),
            'n' => out.push('\n'),
            't' => out.push('\t'),
            other => {
                out.push('%');
                out.push(other);
            }
        }
    }
    Ok(out)
}

fn hour12(hour: i64) -> i64 {
    match hour % 12 {
        0 => 12,
        h => h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_c_locale_directives() {
        let tt = TimeTuple {
            year: 2024,
            month: 2,
            day: 29,
            hour: 13,
            minute: 5,
            second: 9,
            wday: 3,
            yday: 60,
        };
        let mut special = |s: Special| {
            Ok(match s {
                Special::Offset => "+0530".to_string(),
                Special::ColonOffset => "+05:30".to_string(),
                Special::ZoneName => "IST%".to_string(),
                Special::Micro => "045000".to_string(),
            })
        };
        let out = wrap_strftime(
            "%Y-%m-%d %H:%I%p %j %a %A %w %u %b %B %U %W %G %V %z %:z %Z %f %% %c",
            &tt,
            &mut special,
        )
        .unwrap();
        assert_eq!(
            out,
            "2024-02-29 13:01PM 060 Thu Thursday 4 4 Feb February 08 09 2024 09 +0530 +05:30 IST% 045000 % Thu Feb 29 13:05:09 2024"
        );
        assert_eq!(wrap_strftime("a\0%Y", &tt, &mut special).unwrap(), "a");
    }
}
