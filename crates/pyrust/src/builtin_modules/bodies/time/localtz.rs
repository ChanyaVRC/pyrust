//! Platform calendar layer shared by `time` and `datetime` (issue #3795).
//!
//! CPython 3.12.3 converts between epoch seconds and broken-down time with
//! the platform C library: `_PyTime_localtime` / `_PyTime_gmtime`
//! (`Python/pytime.c`), `time.mktime` and `init_timezone`
//! (`Modules/timemodule.c`).  This layer calls the same functions, so every
//! platform rule and quirk (DST tables, `TZ` handling, range errors) carries
//! over unchanged:
//!
//! * Unix (glibc, musl, macOS): `localtime_r`, `gmtime_r`, `mktime`,
//!   `tzset` and the `tzname` global.  The zone name and UTC offset of a
//!   broken-down time are its `tm_zone` / `tm_gmtoff`, and `time.timezone`
//!   / `altzone` / `daylight` / `tzname` come from probing January and July
//!   of the current year.
//! * Windows (UCRT): `_localtime64_s` (which rejects timestamps before 1970
//!   or past year 3000 with `EINVAL`), `_gmtime64_s` (12 hours before 1970
//!   at the earliest), `_mktime64`, `_tzset` and `_get_timezone` /
//!   `_get_daylight` / `_get_dstbias` / `_get_tzname` — all of which honour
//!   a `TZ` environment variable — plus `GetTimeZoneInformation` for
//!   `time.tzname`.  The C `struct tm` has no zone fields there, so CPython
//!   takes the zone name from `strftime("%Z")` (`_tzname[tm_isdst != 0]` in
//!   the ANSI code page) and `time.localtime().tm_gmtoff` from its 32-bit
//!   `timegm` fallback.

use crate::error::{PyError, Result};

/// A `struct tm` from the C library's `localtime` / `gmtime`, in
/// `time.struct_time` conventions (full year, 1-based month and day of
/// year, 0 = Monday).
#[derive(Clone, Debug)]
pub(crate) struct BrokenDown {
    pub(crate) year: i64,
    pub(crate) mon: i64,
    pub(crate) mday: i64,
    pub(crate) hour: i64,
    pub(crate) min: i64,
    pub(crate) sec: i64,
    pub(crate) wday: i64,
    pub(crate) yday: i64,
    pub(crate) isdst: i64,
    /// The `tm_zone` `time.localtime` / `time.gmtime` report: the real
    /// `tm_zone` on Unix; `strftime("%Z")` / `"UTC"` on Windows.
    pub(crate) zone: String,
    /// The `tm_gmtoff` `time.localtime` / `time.gmtime` report: the real
    /// `tm_gmtoff` on Unix; CPython's `timegm(&tm) - t` (32-bit wrapping) /
    /// 0 on Windows.
    pub(crate) gmtoff: i64,
}

/// The `struct tm` fields `time.mktime` hands to the C library, in C
/// conventions (`tm_year` = year - 1900, 0-based month).
#[derive(Clone, Copy, Debug)]
pub(crate) struct MktimeInput {
    pub(crate) tm_year: i32,
    pub(crate) tm_mon: i32,
    pub(crate) tm_mday: i32,
    pub(crate) tm_hour: i32,
    pub(crate) tm_min: i32,
    pub(crate) tm_sec: i32,
    pub(crate) tm_yday: i32,
    pub(crate) tm_isdst: i32,
}

/// `time.timezone`, `time.altzone`, `time.daylight` and `time.tzname`.
#[derive(Clone, Debug)]
pub(crate) struct TzConstants {
    pub(crate) timezone: i64,
    pub(crate) altzone: i64,
    pub(crate) daylight: i64,
    pub(crate) tzname: [String; 2],
}

/// CPython's `error_time_t_overflow()`.
pub(crate) fn time_t_overflow() -> PyError {
    PyError::named(
        "OverflowError",
        "timestamp out of range for platform time_t",
    )
}

/// Seconds since the epoch of a broken-down wall time read as UTC
/// (proleptic Gregorian; <https://howardhinnant.github.io/date_algorithms.html>).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn civil_seconds(year: i64, mon: i64, mday: i64, hour: i64, min: i64, sec: i64) -> i64 {
    let y = if mon <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if mon > 2 { mon - 3 } else { mon + 9 };
    let doy = (153 * mp + 2) / 5 + mday - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    days * 86_400 + hour * 3600 + min * 60 + sec
}

/// `strftime("%z")` text for an offset of `gmtoff` seconds east of UTC:
/// sign, then `hhmm` (`(minutes / 60) * 100 + minutes % 60`, at least four
/// digits), as glibc, macOS libc and the UCRT all print it.
fn format_utc_offset(gmtoff: i64) -> String {
    let sign = if gmtoff < 0 { '-' } else { '+' };
    let minutes = gmtoff.unsigned_abs() / 60;
    format!("{sign}{:04}", (minutes / 60) * 100 + minutes % 60)
}

// `c_long` / `time_t` are `i64` on the 64-bit CI targets (so the widening
// conversions below are no-ops there) but 32 bits wide on 32-bit Unix.
#[cfg(unix)]
#[allow(clippy::useless_conversion, clippy::unnecessary_fallible_conversions)]
mod platform {
    use std::ffi::{CStr, c_char};

    use super::{BrokenDown, MktimeInput, TzConstants, time_t_overflow};
    use crate::error::{PyError, Result};

    // `tzset(3)` and the `tzname` global (read by `strftime("%Z")`).  The
    // `libc` crate does not expose them on every Unix, so declare them
    // directly (they exist in glibc, musl and macOS libSystem).
    #[allow(non_upper_case_globals)]
    unsafe extern "C" {
        fn tzset();
        static mut tzname: [*mut c_char; 2];
    }

    /// Reset `errno` before a call whose failure is reported through it.
    fn clear_errno() {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        // SAFETY: `__errno_location` returns the calling thread's `errno`.
        unsafe {
            *libc::__errno_location() = 0;
        }
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "dragonfly"
        ))]
        // SAFETY: `__error` returns the calling thread's `errno`.
        unsafe {
            *libc::__error() = 0;
        }
    }

    /// `PyErr_SetFromErrno(PyExc_OSError)` for the current `errno`
    /// (`EINVAL` when the C library left it at 0, like `_PyTime_localtime`).
    fn errno_error() -> PyError {
        let errno = std::io::Error::last_os_error()
            .raw_os_error()
            .filter(|&e| e != 0)
            .unwrap_or(libc::EINVAL);
        PyError::from_io_error(&std::io::Error::from_raw_os_error(errno), None)
    }

    /// `PyUnicode_DecodeLocale(s, "surrogateescape")` for a zone name
    /// (always ASCII in practice).
    fn decode(s: *const c_char) -> String {
        if s.is_null() {
            return String::new();
        }
        // SAFETY: the C library hands out NUL-terminated zone names that
        // stay valid until the next `tzset` / `localtime` call.
        unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
    }

    /// `tzset()`.
    pub(crate) fn tzset_now() {
        // SAFETY: `tzset` takes no arguments; it refreshes the C library's
        // time zone state from `TZ` / the system configuration.
        unsafe { tzset() }
    }

    /// The `tzname[index]` global, decoded.
    fn tzname_at(index: usize) -> String {
        // SAFETY: `tzname` is the C library's two-element array of zone
        // name pointers; it is read by value, never referenced.
        let names = unsafe { std::ptr::addr_of!(tzname).read() };
        decode(names[index.min(1)])
    }

    /// `init_timezone()` without `HAVE_DECL_TZNAME`: `struct tm` has
    /// `tm_zone` on glibc, musl and macOS, so autoconf never checks for the
    /// `tzname` declaration and CPython probes the zone in effect at the
    /// start of the current (Julian) year and half a year later instead of
    /// reading the C globals.  It does not call `tzset()` itself.
    pub(crate) fn init_timezone() -> TzConstants {
        const YEAR: libc::time_t = (365 * 24 + 6) * 3600;
        // SAFETY: `time(NULL)` only returns the current time.
        let now = unsafe { libc::time(std::ptr::null_mut()) };
        let jan = now / YEAR * YEAR;
        let (janzone, janname) = probe_zone(jan);
        let (julyzone, julyname) = probe_zone(jan + YEAR / 2);
        if janzone < julyzone {
            // DST is reversed in the southern hemisphere.
            TzConstants {
                timezone: julyzone,
                altzone: janzone,
                daylight: i64::from(janzone != julyzone),
                tzname: [julyname, janname],
            }
        } else {
            TzConstants {
                timezone: janzone,
                altzone: julyzone,
                daylight: i64::from(janzone != julyzone),
                tzname: [janname, julyname],
            }
        }
    }

    /// `_PyTime_localtime(t)` then `get_zone` / `get_gmtoff`: seconds west
    /// of UTC and the zone name (`tm_zone`, or three spaces when it is
    /// null), cut to 9 bytes like CPython's `char name[10]` buffers.
    fn probe_zone(t: libc::time_t) -> (i64, String) {
        // SAFETY: an all-zero `tm` is a valid value (null `tm_zone`).
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: both pointers refer to live stack values.  CPython ignores
        // a failure here as well and reads the (zeroed) `tm`.
        unsafe { libc::localtime_r(&t, &mut tm) };
        let zone: *const c_char = tm.tm_zone;
        let name: Vec<u8> = if zone.is_null() {
            b"   ".to_vec()
        } else {
            // SAFETY: `tm_zone` points at a NUL-terminated name owned by the
            // C library.
            unsafe { CStr::from_ptr(zone) }
                .to_bytes()
                .iter()
                .take(9)
                .copied()
                .collect()
        };
        (
            -i64::from(tm.tm_gmtoff),
            String::from_utf8_lossy(&name).into_owned(),
        )
    }

    /// `localtime_r` (`local`) or `gmtime_r` of `t`.
    fn convert(t: i64, local: bool) -> Result<BrokenDown> {
        let tt = libc::time_t::try_from(t).map_err(|_| time_t_overflow())?;
        // SAFETY: an all-zero `tm` is a valid value (null `tm_zone`).
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        clear_errno();
        // SAFETY: both pointers refer to live stack values; the result is
        // only read when the call succeeded.
        let ret = unsafe {
            if local {
                libc::localtime_r(&tt, &mut tm)
            } else {
                libc::gmtime_r(&tt, &mut tm)
            }
        };
        if ret.is_null() {
            return Err(errno_error());
        }
        Ok(BrokenDown {
            year: i64::from(tm.tm_year) + 1900,
            mon: i64::from(tm.tm_mon) + 1,
            mday: i64::from(tm.tm_mday),
            hour: i64::from(tm.tm_hour),
            min: i64::from(tm.tm_min),
            sec: i64::from(tm.tm_sec),
            wday: (i64::from(tm.tm_wday) + 6) % 7,
            yday: i64::from(tm.tm_yday) + 1,
            isdst: i64::from(tm.tm_isdst),
            // `tm_zone` is `*const` on glibc/musl and `*mut` on macOS; both
            // coerce to the `*const` parameter.
            zone: decode(tm.tm_zone),
            gmtoff: i64::from(tm.tm_gmtoff),
        })
    }

    pub(crate) fn localtime(t: i64) -> Result<BrokenDown> {
        convert(t, true)
    }

    pub(crate) fn gmtime(t: i64) -> Result<BrokenDown> {
        convert(t, false)
    }

    pub(crate) fn utc_offset(_t: i64, tm: &BrokenDown) -> Result<i64> {
        Ok(tm.gmtoff)
    }

    pub(crate) fn mktime(input: &MktimeInput) -> Option<i64> {
        // SAFETY: an all-zero `tm` is a valid value (null `tm_zone`).
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        tm.tm_year = input.tm_year;
        tm.tm_mon = input.tm_mon;
        tm.tm_mday = input.tm_mday;
        tm.tm_hour = input.tm_hour;
        tm.tm_min = input.tm_min;
        tm.tm_sec = input.tm_sec;
        tm.tm_yday = input.tm_yday;
        tm.tm_isdst = input.tm_isdst;
        // Sentinel: `mktime` overwrites `tm_wday` only when it succeeds.
        tm.tm_wday = -1;
        // SAFETY: `tm` is a live, fully initialised stack value.
        let tt = unsafe { libc::mktime(&mut tm) };
        if tt == -1 && tm.tm_wday == -1 {
            None
        } else {
            Some(i64::from(tt))
        }
    }

    /// `%Z`: `tm_zone`, else (glibc: also when empty) `tzname[tm_isdst]`
    /// for a known DST flag, else nothing.
    pub(crate) fn strftime_zone(zone: Option<&str>, isdst: i64) -> String {
        let usable = if cfg!(target_os = "macos") {
            zone
        } else {
            zone.filter(|z| !z.is_empty())
        };
        if let Some(z) = usable {
            return z.to_string();
        }
        if isdst < 0 {
            return String::new();
        }
        // POSIX: strftime behaves as if `tzset()` ran before reading
        // `tzname`.
        tzset_now();
        tzname_at(usize::from(isdst != 0))
    }

    /// `%z`: nothing for an unknown DST flag, else the struct's `tm_gmtoff`.
    pub(crate) fn strftime_offset(gmtoff: i64, isdst: i64) -> String {
        if isdst < 0 {
            String::new()
        } else {
            // glibc truncates `tm_gmtoff` to `int` before formatting.
            super::format_utc_offset(i64::from(gmtoff as i32))
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::{c_char, c_int, c_long};
    use std::sync::Once;

    use super::{BrokenDown, MktimeInput, TzConstants, civil_seconds};
    use crate::error::{PyError, PyErrorKind, Result};

    /// The UCRT `struct tm`.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Tm {
        tm_sec: c_int,
        tm_min: c_int,
        tm_hour: c_int,
        tm_mday: c_int,
        tm_mon: c_int,
        tm_year: c_int,
        tm_wday: c_int,
        tm_yday: c_int,
        tm_isdst: c_int,
    }

    // The 64-bit `time_t` UCRT entry points that MSVC's `<time.h>` maps
    // `localtime_s` / `gmtime_s` / `mktime` / `tzset` / ... to.
    unsafe extern "C" {
        #[link_name = "_localtime64_s"]
        fn localtime64_s(tm: *mut Tm, t: *const i64) -> c_int;
        #[link_name = "_gmtime64_s"]
        fn gmtime64_s(tm: *mut Tm, t: *const i64) -> c_int;
        #[link_name = "_mktime64"]
        fn mktime64(tm: *mut Tm) -> i64;
        #[link_name = "_tzset"]
        fn crt_tzset();
        #[link_name = "_get_timezone"]
        fn get_timezone(seconds: *mut c_long) -> c_int;
        #[link_name = "_get_daylight"]
        fn get_daylight(hours: *mut c_int) -> c_int;
        #[link_name = "_get_dstbias"]
        fn get_dstbias(seconds: *mut c_long) -> c_int;
        #[link_name = "_get_tzname"]
        fn get_tzname(len: *mut usize, buf: *mut c_char, size: usize, index: c_int) -> c_int;
    }

    /// `PyErr_SetFromErrno(PyExc_OSError)` for a C runtime `errno` (the
    /// UCRT time functions only ever report `EINVAL`).
    fn errno_error(errno: c_int) -> PyError {
        let strerror = match errno {
            22 => "Invalid argument",
            34 => "Result too large",
            _ => "Unknown error",
        };
        PyError::new(PyErrorKind::OsError {
            class_name: "OSError",
            errno: i64::from(errno),
            strerror: strerror.to_string(),
            filename: None,
            filename2: None,
            winerror: None,
        })
    }

    /// The UCRT's internal once-only `__tzset()`, which `strftime` and the
    /// conversion functions run before reading the time zone globals.
    fn ensure_tzset() {
        static INIT: Once = Once::new();
        // SAFETY: `_tzset` takes no arguments; it (re)loads the UCRT's time
        // zone globals from `TZ` or the system settings.
        INIT.call_once(|| unsafe { crt_tzset() });
    }

    /// Decode bytes in the ANSI code page (`PyUnicode_DecodeLocale` in
    /// CPython's default Windows locale).
    fn decode_ansi(bytes: &[u8]) -> String {
        use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
        if bytes.is_empty() {
            return String::new();
        }
        let Ok(len) = i32::try_from(bytes.len()) else {
            return String::from_utf8_lossy(bytes).into_owned();
        };
        // SAFETY: `bytes` is a live buffer of `len` bytes; a null output
        // buffer with size 0 asks for the required length.
        let needed =
            unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
        let cap = usize::try_from(needed).unwrap_or(0);
        if cap == 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        let mut wide = vec![0u16; cap];
        // SAFETY: `wide` holds exactly `needed` UTF-16 units.
        let written = unsafe {
            MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), needed)
        };
        wide.truncate(usize::try_from(written).unwrap_or(0));
        String::from_utf16_lossy(&wide)
    }

    /// `_tzname[index]`, decoded.
    fn tzname_at(index: c_int) -> String {
        ensure_tzset();
        let mut buf = [0u8; 128];
        let mut len = 0usize;
        // SAFETY: `buf` is a live buffer of `buf.len()` bytes, `len` a live
        // out-pointer and `index` is 0 or 1.
        let err = unsafe { get_tzname(&mut len, buf.as_mut_ptr().cast(), buf.len(), index) };
        if err != 0 {
            return String::new();
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        decode_ansi(&buf[..end])
    }

    /// A NUL-terminated UTF-16 name from `TIME_ZONE_INFORMATION`.
    fn wide_name(name: &[u16]) -> String {
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        String::from_utf16_lossy(&name[..end])
    }

    pub(crate) fn init_timezone() -> TzConstants {
        use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
        let mut tz: c_long = 0;
        let mut dl: c_int = 0;
        // SAFETY: `_tzset` has no preconditions; the getters write through
        // live out-pointers.
        unsafe {
            crt_tzset();
            get_timezone(&mut tz);
            get_daylight(&mut dl);
        }
        // SAFETY: an all-zero `TIME_ZONE_INFORMATION` is valid, and the
        // call writes through a live out-pointer.
        let info = unsafe {
            let mut info: TIME_ZONE_INFORMATION = std::mem::zeroed();
            GetTimeZoneInformation(&mut info);
            info
        };
        let timezone_secs = i64::from(tz);
        TzConstants {
            timezone: timezone_secs,
            // The UCRT has no `altzone` global: `timezone - 3600`.
            altzone: timezone_secs - 3600,
            daylight: i64::from(dl),
            tzname: [wide_name(&info.StandardName), wide_name(&info.DaylightName)],
        }
    }

    /// CPython's `timegm` fallback (`Modules/timemodule.c`): plain C `int`
    /// arithmetic, so it wraps for local times past January 2038.
    fn timegm_fallback(tm: &Tm) -> i64 {
        let year = i64::from(tm.tm_year);
        let seconds = i64::from(tm.tm_sec)
            + i64::from(tm.tm_min) * 60
            + i64::from(tm.tm_hour) * 3600
            + i64::from(tm.tm_yday) * 86_400
            + (year - 70) * 31_536_000
            + ((year - 69) / 4) * 86_400
            - ((year - 1) / 100) * 86_400
            + ((year + 299) / 400) * 86_400;
        i64::from(seconds as i32)
    }

    /// `tm` in `time.struct_time` conventions, with the given extras.
    fn broken_down(tm: &Tm, zone: String, gmtoff: i64) -> BrokenDown {
        BrokenDown {
            year: i64::from(tm.tm_year) + 1900,
            mon: i64::from(tm.tm_mon) + 1,
            mday: i64::from(tm.tm_mday),
            hour: i64::from(tm.tm_hour),
            min: i64::from(tm.tm_min),
            sec: i64::from(tm.tm_sec),
            wday: (i64::from(tm.tm_wday) + 6) % 7,
            yday: i64::from(tm.tm_yday) + 1,
            isdst: i64::from(tm.tm_isdst),
            zone,
            gmtoff,
        }
    }

    pub(crate) fn localtime(t: i64) -> Result<BrokenDown> {
        let mut tm = Tm::default();
        // SAFETY: both pointers refer to live stack values.
        let err = unsafe { localtime64_s(&mut tm, &t) };
        if err != 0 {
            return Err(errno_error(err));
        }
        let zone = tzname_at(c_int::from(tm.tm_isdst != 0));
        Ok(broken_down(&tm, zone, timegm_fallback(&tm) - t))
    }

    pub(crate) fn gmtime(t: i64) -> Result<BrokenDown> {
        let mut tm = Tm::default();
        // SAFETY: both pointers refer to live stack values.
        let err = unsafe { gmtime64_s(&mut tm, &t) };
        if err != 0 {
            return Err(errno_error(err));
        }
        // `time_gmtime`: `tmtotuple(state, &buf, "UTC", 0)`.
        Ok(broken_down(&tm, "UTC".to_string(), 0))
    }

    /// `datetime`'s Windows offset: the local wall time minus the
    /// `_PyTime_gmtime` wall time of the same instant.
    pub(crate) fn utc_offset(t: i64, local: &BrokenDown) -> Result<i64> {
        let utc = gmtime(t)?;
        let wall = |b: &BrokenDown| civil_seconds(b.year, b.mon, b.mday, b.hour, b.min, b.sec);
        Ok(wall(local) - wall(&utc))
    }

    pub(crate) fn mktime(input: &MktimeInput) -> Option<i64> {
        let mut tm = Tm {
            tm_sec: input.tm_sec,
            tm_min: input.tm_min,
            tm_hour: input.tm_hour,
            tm_mday: input.tm_mday,
            tm_mon: input.tm_mon,
            tm_year: input.tm_year,
            // Sentinel: `mktime` overwrites `tm_wday` only when it succeeds.
            tm_wday: -1,
            tm_yday: input.tm_yday,
            tm_isdst: input.tm_isdst,
        };
        // SAFETY: `tm` is a live, fully initialised stack value.
        let tt = unsafe { mktime64(&mut tm) };
        if tt == -1 && tm.tm_wday == -1 {
            None
        } else {
            Some(tt)
        }
    }

    /// `%Z`: the UCRT ignores the struct and prints `_tzname[tm_isdst != 0]`.
    pub(crate) fn strftime_zone(_zone: Option<&str>, isdst: i64) -> String {
        tzname_at(c_int::from(isdst != 0))
    }

    /// `%z`: the UCRT derives the offset from `_timezone` (plus `_dstbias`
    /// when `tm_isdst` is non-zero), not from the struct.
    pub(crate) fn strftime_offset(_gmtoff: i64, isdst: i64) -> String {
        ensure_tzset();
        let mut tz: c_long = 0;
        let mut bias: c_long = 0;
        // SAFETY: the getters write through live out-pointers.
        unsafe {
            get_timezone(&mut tz);
            if isdst != 0 {
                get_dstbias(&mut bias);
            }
        }
        super::format_utc_offset(-(i64::from(tz) + i64::from(bias)))
    }
}

/// `init_timezone()`: `time.timezone`, `time.altzone`, `time.daylight` and
/// `time.tzname` the way CPython computes them (the C globals after
/// `tzset()` on Windows, a January / July `localtime` probe on Unix).
pub(crate) fn init_timezone() -> TzConstants {
    platform::init_timezone()
}

/// `tzset()` (the extra call `time.tzset()` makes before `init_timezone`).
#[cfg(unix)]
pub(crate) fn tzset() {
    platform::tzset_now();
}

/// `_PyTime_localtime(t)` plus the zone name / offset `time.localtime`
/// reports.
pub(crate) fn localtime(t: i64) -> Result<BrokenDown> {
    platform::localtime(t)
}

/// `_PyTime_gmtime(t)` plus the zone name / offset `time.gmtime` reports.
pub(crate) fn gmtime(t: i64) -> Result<BrokenDown> {
    platform::gmtime(t)
}

/// The UTC offset `datetime` attaches to local time `tm` (the conversion of
/// `t`): `tm_gmtoff` on Unix, local minus `gmtime` wall time on Windows.
pub(crate) fn utc_offset(t: i64, tm: &BrokenDown) -> Result<i64> {
    platform::utc_offset(t, tm)
}

/// `mktime(&tm)` with CPython's failure test (`-1` with `tm_wday` still at
/// its sentinel); `None` means "mktime argument out of range".
pub(crate) fn mktime(input: &MktimeInput) -> Option<i64> {
    platform::mktime(input)
}

/// `strftime`'s `%Z` for a `struct tm` carrying `zone` (`tm_zone`, only
/// set from a `struct_time` on Unix) and the normalized DST flag `isdst`.
pub(crate) fn strftime_zone(zone: Option<&str>, isdst: i64) -> String {
    platform::strftime_zone(zone, isdst)
}

/// `strftime`'s `%z` for a `struct tm` carrying `gmtoff` (`tm_gmtoff`, 0
/// unless set from a `struct_time` on Unix) and the normalized DST flag.
pub(crate) fn strftime_offset(gmtoff: i64, isdst: i64) -> String {
    platform::strftime_offset(gmtoff, isdst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_offset_text_matches_c_strftime() {
        assert_eq!(format_utc_offset(0), "+0000");
        assert_eq!(format_utc_offset(32_400), "+0900");
        assert_eq!(format_utc_offset(-18_000), "-0500");
        assert_eq!(format_utc_offset(19_800), "+0530");
        assert_eq!(format_utc_offset(-12_600), "-0330");
        // Seconds are truncated, not rounded (LMT offsets).
        assert_eq!(format_utc_offset(33_539), "+0918");
    }

    #[test]
    fn civil_seconds_counts_from_the_epoch() {
        assert_eq!(civil_seconds(1970, 1, 1, 0, 0, 0), 0);
        assert_eq!(civil_seconds(1970, 1, 1, 9, 0, 0), 32_400);
        assert_eq!(civil_seconds(1969, 12, 31, 23, 59, 59), -1);
        assert_eq!(civil_seconds(2024, 3, 1, 0, 0, 0), 1_709_251_200);
    }

    #[test]
    fn gmtime_is_utc() {
        let tm = gmtime(1_709_251_200).expect("gmtime");
        assert_eq!(
            (
                tm.year, tm.mon, tm.mday, tm.hour, tm.wday, tm.yday, tm.isdst
            ),
            (2024, 3, 1, 0, 4, 61, 0)
        );
        assert_eq!(tm.gmtoff, 0);
    }

    #[test]
    fn localtime_and_mktime_round_trip() {
        for t in [0_i64, 86_400, 1_000_000_000, 1_700_000_000, 1_719_792_000] {
            let tm = localtime(t).expect("localtime");
            let back = mktime(&MktimeInput {
                tm_year: (tm.year - 1900) as i32,
                tm_mon: (tm.mon - 1) as i32,
                tm_mday: tm.mday as i32,
                tm_hour: tm.hour as i32,
                tm_min: tm.min as i32,
                tm_sec: tm.sec as i32,
                tm_yday: (tm.yday - 1) as i32,
                tm_isdst: tm.isdst as i32,
            });
            // Windows' mktime rejects local times before the epoch in UTC.
            if let Some(back) = back {
                assert_eq!(back, t, "mktime(localtime({t}))");
            }
            let offset = utc_offset(t, &tm).expect("utc offset");
            assert_eq!(
                civil_seconds(tm.year, tm.mon, tm.mday, tm.hour, tm.min, tm.sec) - offset,
                t
            );
        }
    }

    #[test]
    fn init_timezone_orders_standard_before_daylight() {
        let tz = init_timezone();
        // Unix sorts the January / July probes so `timezone` is the larger
        // (standard) offset; Windows reports `timezone - 3600`.
        assert!(tz.altzone <= tz.timezone, "{tz:?}");
        if cfg!(unix) {
            assert_eq!(tz.daylight, i64::from(tz.altzone != tz.timezone), "{tz:?}");
        } else {
            assert_eq!(tz.altzone, tz.timezone - 3600, "{tz:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_crt_rejects_out_of_range_timestamps() {
        assert!(localtime(-1).is_err());
        assert!(gmtime(-43_201).is_err());
        assert!(gmtime(-43_200).is_ok());
    }
}
