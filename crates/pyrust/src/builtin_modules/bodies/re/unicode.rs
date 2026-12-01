//! Character classification and case mapping of the native `re` engine,
//! matching `_sre`'s `sre_lower_*` / `sre_upper_*` / `SRE_*_IS_*` helpers on
//! CPython 3.12.3 (Unicode 15.0).

use pyrust_builtins::string::{is_python_alnum, is_python_decimal, is_python_space_cp};
use pyrust_builtins::unicode_data::is_assigned_after_15_0;

/// `sre_lower_ascii`.
#[inline]
pub(super) fn lower_ascii(ch: u32) -> u32 {
    if (b'A' as u32..=b'Z' as u32).contains(&ch) {
        ch + 32
    } else {
        ch
    }
}

/// `sre_lower_locale` in the "C" locale: `ch < 256 ? tolower(ch) : ch`.
#[inline]
pub(super) fn lower_locale(ch: u32) -> u32 {
    lower_ascii(ch)
}

/// `sre_upper_locale` in the "C" locale.
#[inline]
pub(super) fn upper_locale(ch: u32) -> u32 {
    if (b'a' as u32..=b'z' as u32).contains(&ch) {
        ch - 32
    } else {
        ch
    }
}

/// `_sre.ascii_iscased`.
#[inline]
pub(super) fn ascii_iscased(ch: u32) -> bool {
    ch < 128 && (ch as u8).is_ascii_alphabetic()
}

/// A case mapping of the Unicode 15.0 database: mappings from or to a code
/// point assigned later do not exist for CPython 3.12.
#[inline]
fn mapped(from: char, to: Option<char>) -> u32 {
    match to {
        Some(to) if !is_assigned_after_15_0(from) && !is_assigned_after_15_0(to) => to as u32,
        _ => from as u32,
    }
}

/// `sre_lower_unicode` (`_PyUnicode_ToLowercase`): the first code point of
/// the full lowercase mapping.
#[inline]
pub(crate) fn lower_unicode(ch: u32) -> u32 {
    if ch < 128 {
        return lower_ascii(ch);
    }
    match char::from_u32(ch) {
        Some(c) => mapped(c, c.to_lowercase().next()),
        None => ch,
    }
}

/// `sre_upper_unicode` (`_PyUnicode_ToUppercase`): the first code point of
/// the full uppercase mapping.
#[inline]
pub(super) fn upper_unicode(ch: u32) -> u32 {
    if ch < 128 {
        return upper_locale(ch);
    }
    match char::from_u32(ch) {
        Some(c) => mapped(c, c.to_uppercase().next()),
        None => ch,
    }
}

/// `_sre.unicode_iscased`.
#[inline]
pub(crate) fn unicode_iscased(ch: u32) -> bool {
    ch != lower_unicode(ch) || ch != upper_unicode(ch)
}

/// `SRE_IS_DIGIT`.
#[inline]
pub(super) fn is_ascii_digit(ch: u32) -> bool {
    (b'0' as u32..=b'9' as u32).contains(&ch)
}

/// `SRE_IS_SPACE` (`Py_ISSPACE` on an ASCII code).
#[inline]
pub(super) fn is_ascii_space(ch: u32) -> bool {
    matches!(ch, 0x09..=0x0D | 0x20)
}

/// `SRE_IS_WORD`.
#[inline]
pub(super) fn is_ascii_word(ch: u32) -> bool {
    ch < 128 && ((ch as u8).is_ascii_alphanumeric() || ch == b'_' as u32)
}

/// `SRE_UNI_IS_DIGIT` (`Py_UNICODE_ISDECIMAL`).
#[inline]
pub(super) fn is_uni_digit(ch: u32) -> bool {
    if ch < 128 {
        return is_ascii_digit(ch);
    }
    char::from_u32(ch).is_some_and(is_python_decimal)
}

/// `SRE_UNI_IS_SPACE` (`Py_UNICODE_ISSPACE`).
#[inline]
pub(super) fn is_uni_space(ch: u32) -> bool {
    is_python_space_cp(ch)
}

/// `SRE_UNI_IS_WORD` (`Py_UNICODE_ISALNUM` or `_`).
#[inline]
pub(super) fn is_uni_word(ch: u32) -> bool {
    if ch < 128 {
        return is_ascii_word(ch);
    }
    char::from_u32(ch).is_some_and(is_python_alnum)
}

/// `SRE_LOC_IS_WORD` in the "C" locale.
#[inline]
pub(super) fn is_loc_word(ch: u32) -> bool {
    is_ascii_word(ch)
}

/// `SRE_IS_LINEBREAK`.
#[inline]
pub(super) fn is_linebreak(ch: u32) -> bool {
    ch == b'\n' as u32
}

/// `re._casefix._EXTRA_CASES` (CPython 3.12.3): maps a lowercased code point to
/// the other lowercased code points that share its uppercase.
pub(super) fn extra_cases(lower: u32) -> &'static [u32] {
    match lower {
        0x0069 => &[0x0131],
        0x0073 => &[0x017f],
        0x00b5 => &[0x03bc],
        0x0131 => &[0x0069],
        0x017f => &[0x0073],
        0x0345 => &[0x03b9, 0x1fbe],
        0x0390 => &[0x1fd3],
        0x03b0 => &[0x1fe3],
        0x03b2 => &[0x03d0],
        0x03b5 => &[0x03f5],
        0x03b8 => &[0x03d1],
        0x03b9 => &[0x0345, 0x1fbe],
        0x03ba => &[0x03f0],
        0x03bc => &[0x00b5],
        0x03c0 => &[0x03d6],
        0x03c1 => &[0x03f1],
        0x03c2 => &[0x03c3],
        0x03c3 => &[0x03c2],
        0x03c6 => &[0x03d5],
        0x03d0 => &[0x03b2],
        0x03d1 => &[0x03b8],
        0x03d5 => &[0x03c6],
        0x03d6 => &[0x03c0],
        0x03f0 => &[0x03ba],
        0x03f1 => &[0x03c1],
        0x03f5 => &[0x03b5],
        0x0432 => &[0x1c80],
        0x0434 => &[0x1c81],
        0x043e => &[0x1c82],
        0x0441 => &[0x1c83],
        0x0442 => &[0x1c84, 0x1c85],
        0x044a => &[0x1c86],
        0x0463 => &[0x1c87],
        0x1c80 => &[0x0432],
        0x1c81 => &[0x0434],
        0x1c82 => &[0x043e],
        0x1c83 => &[0x0441],
        0x1c84 => &[0x0442, 0x1c85],
        0x1c85 => &[0x0442, 0x1c84],
        0x1c86 => &[0x044a],
        0x1c87 => &[0x0463],
        0x1c88 => &[0xa64b],
        0x1e61 => &[0x1e9b],
        0x1e9b => &[0x1e61],
        0x1fbe => &[0x0345, 0x03b9],
        0x1fd3 => &[0x0390],
        0x1fe3 => &[0x03b0],
        0xa64b => &[0x1c88],
        0xfb05 => &[0xfb06],
        0xfb06 => &[0xfb05],
        _ => &[],
    }
}
