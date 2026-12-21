/// Unicode `Final_Sigma` context check matching CPython's `handle_capital_sigma`:
/// U+03A3 (`Σ`) lowercases to `ς` (U+03C2) iff preceded by a `Cased` character
/// (skipping any `Case_Ignorable` characters) and NOT followed by a `Cased`
/// character (skipping any `Case_Ignorable` characters).
fn is_final_sigma(text: &str, sigma_byte_idx: usize) -> bool {
    let before = &text[..sigma_byte_idx];
    let mut cased_before = false;
    for c in before.chars().rev() {
        if unicode_data::is_case_ignorable(c) {
            continue;
        }
        cased_before = unicode_data::is_cased(c);
        break;
    }
    if !cased_before {
        return false;
    }
    let after = &text[sigma_byte_idx + '\u{03A3}'.len_utf8()..];
    for c in after.chars() {
        if unicode_data::is_case_ignorable(c) {
            continue;
        }
        return !unicode_data::is_cased(c);
    }
    true
}

/// Append the Unicode 15.0.0 full lowercase mapping of `c` at `byte_idx` within
/// surrogate-free `text`, applying the Greek `Final_Sigma` rule for `U+03A3`.
#[inline]
fn push_lowercase_in_context(text: &str, byte_idx: usize, c: char, out: &mut String) {
    if c == '\u{03A3}' {
        out.push(if is_final_sigma(text, byte_idx) {
            '\u{03C2}'
        } else {
            '\u{03C3}'
        });
    } else {
        unicode_data::push_lowercase(out, c);
    }
}

/// Unicode full case-folding (CaseFolding.txt status F and S, Unicode 15.0.0).
/// Handles multi-char expansions (ß→ss, ligatures) and stays pinned to Unicode
/// 15.0.0 regardless of `rustc`'s `std::char` Unicode version.
fn unicode_casefold(s: &str, is_ascii: bool) -> String {
    if is_ascii {
        return s.to_ascii_lowercase();
    }
    // Lone surrogates fold to themselves; the surrogate-free runs between them
    // go through the `char` path (one run covering all of `s` when it has no
    // surrogates, #3315).
    map_str_segments(s, |text, out| {
        for c in text.chars() {
            // CaseFolding.txt full folding: for most characters the fold equals
            // the Unicode 15.0.0 lowercase mapping, overriding only the
            // documented exceptions (µ→μ, ς→σ, ß→ss, ﬆ→st, Cherokee, …).
            match unicode_data::casefold_exception(c) {
                Some(folded) => out.push_str(folded),
                None => unicode_data::push_lowercase(out, c),
            }
        }
    })
}

/// `str.upper()` for a non-ASCII receiver (Unicode 15.0.0). Lone surrogates
/// (which CPython leaves unchanged) are copied through unchanged (#3315).
pub fn unicode_upper(s: &str) -> String {
    map_str_segments(s, |text, out| {
        for c in text.chars() {
            unicode_data::push_uppercase(out, c);
        }
    })
}

/// `str.lower()` for a non-ASCII receiver (Unicode 15.0.0).  A surrogate is
/// neither cased nor case-ignorable, so for the Final_Sigma rule it ends the
/// context scan exactly as a string boundary does: lowercasing each
/// surrogate-free run on its own matches CPython's `handle_capital_sigma` (#3315).
pub fn unicode_lower(s: &str) -> String {
    map_str_segments(s, |text, out| {
        for (idx, c) in text.char_indices() {
            push_lowercase_in_context(text, idx, c, out);
        }
    })
}

fn swapcase(s: &str, is_ascii: bool) -> String {
    if is_ascii {
        return s
            .chars()
            .map(|c| {
                if c.is_ascii_uppercase() {
                    c.to_ascii_lowercase()
                } else if c.is_ascii_lowercase() {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect();
    }
    // Surrogates are uncased: copied through unchanged (#3315).
    // CPython's `do_swapcase` maps Uppercase -> context-aware Lowercase (so
    // `Final_Sigma` applies), Lowercase -> Uppercase, and leaves Titlecase (`Lt`)
    // and uncased codepoints unchanged.
    map_str_segments(s, |text, out| {
        for (idx, c) in text.char_indices() {
            if unicode_data::is_upper(c) {
                push_lowercase_in_context(text, idx, c, out);
            } else if unicode_data::is_lower(c) {
                unicode_data::push_uppercase(out, c);
            } else {
                out.push(c);
            }
        }
    })
}

fn titlecase(s: &str, is_ascii: bool) -> String {
    if is_ascii {
        let mut out = String::with_capacity(s.len());
        let mut prev_cased = false;
        for c in s.chars() {
            if c.is_ascii_alphabetic() {
                if prev_cased {
                    out.push(c.to_ascii_lowercase());
                } else {
                    out.push(c.to_ascii_uppercase());
                }
                prev_cased = true;
            } else {
                out.push(c);
                prev_cased = false;
            }
        }
        return out;
    }
    // A lone surrogate is not cased, so it resets `prev_cased` exactly like the
    // start of the string: each surrogate-free run is title-cased with fresh
    // state and the surrogates are copied through (#3315).
    // CPython's `do_title` tracks `_PyUnicode_IsCased(ch)` (not `isalpha`, so
    // uncased letters like CJK reset word boundaries while cased non-letters
    // like Roman numerals `Ⅻ` and circled letters `ⓐ` participate), and applies
    // context-aware `Final_Sigma` lowercasing after cased characters.
    map_str_segments(s, |text, out| {
        let mut prev_cased = false;
        for (idx, c) in text.char_indices() {
            if prev_cased {
                push_lowercase_in_context(text, idx, c, out);
            } else {
                push_titlecase(out, c);
            }
            prev_cased = unicode_data::is_cased(c);
        }
    })
}

/// Push the Unicode 15.0.0 titlecase form of `c` onto `out`. Unlike
/// `push_uppercase`, this maps Lt digraphs to their titlecase form (ǆ→ǅ, ǳ→ǲ, …)
/// and applies SpecialCasing titlecase entries (ß→Ss, ﬀ→Ff, …); for all other
/// characters the titlecase mapping equals the Unicode 15.0.0 uppercase mapping.
fn push_titlecase(out: &mut String, c: char) {
    match unicode_data::to_titlecase(c) {
        Some(t) => out.push_str(t),
        None => unicode_data::push_uppercase(out, c),
    }
}

fn str_islower(s: &str, is_ascii: bool) -> bool {
    if is_ascii {
        let mut has_cased = false;
        for b in s.bytes() {
            if b.is_ascii_uppercase() {
                return false;
            }
            if b.is_ascii_lowercase() {
                has_cased = true;
            }
        }
        return has_cased;
    }
    // cesu8_codepoints: surrogate codepoints have no case; treat as uncased separator.
    let mut has_cased = false;
    for n in cesu8_codepoints(s) {
        let Some(c) = char::from_u32(n) else { continue };
        if unicode_data::is_upper(c) || unicode_data::is_title(c) {
            return false;
        }
        if unicode_data::is_lower(c) {
            has_cased = true;
        }
    }
    has_cased
}

fn str_isupper(s: &str, is_ascii: bool) -> bool {
    if is_ascii {
        let mut has_cased = false;
        for b in s.bytes() {
            if b.is_ascii_lowercase() {
                return false;
            }
            if b.is_ascii_uppercase() {
                has_cased = true;
            }
        }
        return has_cased;
    }
    // cesu8_codepoints: surrogate codepoints have no case; treat as uncased separator.
    let mut has_cased = false;
    for n in cesu8_codepoints(s) {
        let Some(c) = char::from_u32(n) else { continue };
        if unicode_data::is_lower(c) || unicode_data::is_title(c) {
            return false;
        }
        if unicode_data::is_upper(c) {
            has_cased = true;
        }
    }
    has_cased
}

fn str_istitle(s: &str, is_ascii: bool) -> bool {
    if is_ascii {
        let mut prev_cased = false;
        let mut has_cased = false;
        for b in s.bytes() {
            if b.is_ascii_uppercase() {
                if prev_cased {
                    return false;
                }
                prev_cased = true;
                has_cased = true;
            } else if b.is_ascii_lowercase() {
                if !prev_cased {
                    return false;
                }
                prev_cased = true;
                has_cased = true;
            } else {
                prev_cased = false;
            }
        }
        return has_cased;
    }
    // cesu8_codepoints: surrogate codepoints have no case; treat as uncased separator.
    let mut prev_cased = false;
    let mut has_cased = false;
    for n in cesu8_codepoints(s) {
        let c = match char::from_u32(n) {
            Some(c) => c,
            None => {
                prev_cased = false;
                continue;
            }
        };
        if unicode_data::is_upper(c) || unicode_data::is_title(c) {
            if prev_cased {
                return false; // uppercase/titlecase after cased (must follow non-cased)
            }
            prev_cased = true;
            has_cased = true;
        } else if unicode_data::is_lower(c) {
            if !prev_cased {
                return false; // lowercase after non-cased
            }
            prev_cased = true;
            has_cased = true;
        } else {
            prev_cased = false;
        }
    }
    has_cased
}

/// Python's `str.isidentifier()` on a Rust string (also the group-name rule of
/// the native `re` parser).
pub fn is_python_identifier(s: &str) -> bool {
    str_isidentifier(s, s.is_ascii())
}

fn str_isidentifier(s: &str, is_ascii: bool) -> bool {
    if s.is_empty() {
        return false;
    }
    if is_ascii {
        let mut bytes = s.bytes();
        let first = bytes.next().unwrap();
        if !first.is_ascii_alphabetic() && first != b'_' {
            return false;
        }
        return bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_');
    }
    // Use cesu8_codepoints to avoid chars() panicking on surrogate bytes.
    // A surrogate codepoint is not a valid identifier character → return false.
    //
    // Python identifiers use the Unicode XID_Start / XID_Continue properties
    // (plus `_`), not is_alphabetic / is_alphanumeric. Combining marks (Mn/Mc)
    // are XID_Continue but not alphanumeric; superscripts (²) are alphanumeric
    // but not XID_Continue.
    let mut codepoints = cesu8_codepoints(s);
    let first = match codepoints.next().and_then(char::from_u32) {
        Some(c) => c,
        None => return false, // empty or surrogate first codepoint
    };
    if !unicode_data::is_xid_start(first) {
        return false;
    }
    codepoints.all(|n| char::from_u32(n).is_some_and(unicode_data::is_xid_continue))
}

/// ASCII whitespace per Python's `str.isspace()` / `Py_UNICODE_ISSPACE`. In
/// addition to the usual ` \t\n\r\x0b\x0c`, CPython treats the C0 information
/// separators `\x1c`–`\x1f` (bidirectional class B/S) as whitespace.
#[inline]
fn is_python_space_ascii(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c | 0x1c..=0x1f)
}

/// Python's `str.isspace()`: the fixed whitespace set used by CPython's
/// `Py_UNICODE_ISSPACE` (Unicode 15.0). This differs from Rust's
/// `char::is_whitespace`, which omits `\x1c`–`\x1f` and `\x85`.
fn is_python_space(c: char) -> bool {
    is_python_space_cp(c as u32)
}

/// [`is_python_space`] on a raw codepoint, so lone surrogates (never
/// whitespace) can be classified without building a `char`.  Also `\s` of a
/// Python `str` regex (shared with the native `fractions` parser).
#[inline]
pub fn is_python_space_cp(cp: u32) -> bool {
    matches!(
        cp,
        0x09..=0x0D
            | 0x1C..=0x1F
            | 0x20
            | 0x85
            | 0xA0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
    )
}

/// Bit `b` is set for every ASCII byte `b` in `Py_UNICODE_ISSPACE`:
/// `\t\n\x0b\x0c\r`, `\x1c`–`\x1f` and the space.
const PY_ASCII_SPACE_MASK: u64 = (0b1_1111 << 0x09) | (0b1111 << 0x1C) | (1 << 0x20);

/// Byte length of the `Py_UNICODE_ISSPACE` codepoint that starts at byte `i`
/// of `b`, or 0 when it is not whitespace (or `i` is mid-codepoint).
///
/// Works on raw bytes: the only non-ASCII whitespace lead bytes are `C2`
/// (U+0085, U+00A0), `E1` (U+1680), `E2` (U+2000..=U+200A, U+2028, U+2029,
/// U+202F, U+205F) and `E3` (U+3000), so nothing is decoded and a lone
/// surrogate (`ED ..`) is simply non-whitespace (#3315).
#[inline(always)]
fn py_space_len_at(b: &[u8], i: usize) -> usize {
    let c = b[i];
    if c < 0x80 {
        return usize::from(c <= 0x20 && (PY_ASCII_SPACE_MASK >> c) & 1 != 0);
    }
    // Dispatch on the lead byte first so continuation bytes and every other
    // lead byte return without reading ahead.
    match c {
        0xC2 => 2 * usize::from(matches!(b.get(i + 1), Some(0x85 | 0xA0))),
        0xE1..=0xE3 => {
            let tail = (b.get(i + 1).copied(), b.get(i + 2).copied());
            let space = match c {
                0xE1 => tail == (Some(0x9A), Some(0x80)),
                0xE2 => matches!(
                    tail,
                    (Some(0x80), Some(0x80..=0x8A | 0xA8 | 0xA9 | 0xAF)) | (Some(0x81), Some(0x9F))
                ),
                _ => tail == (Some(0x80), Some(0x80)),
            };
            3 * usize::from(space)
        }
        _ => 0,
    }
}

/// Width in bytes of the codepoint whose lead byte is `lead`.
#[inline(always)]
fn codepoint_width(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0x80..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

/// Byte length of the whitespace codepoint that ends at byte `end` (> 0), or
/// 0.  A match is always a complete lead-plus-continuation sequence, so it
/// only occurs when `end` is a codepoint boundary.
#[inline(always)]
fn py_space_len_before(b: &[u8], end: usize) -> usize {
    let c = b[end - 1];
    if c < 0x80 {
        return usize::from(c <= 0x20 && (PY_ASCII_SPACE_MASK >> c) & 1 != 0);
    }
    if end >= 2 && py_space_len_at(b, end - 2) == 2 {
        2
    } else if end >= 3 && py_space_len_at(b, end - 3) == 3 {
        3
    } else {
        0
    }
}

/// First byte at or after `i` that does not start a whitespace codepoint.
#[inline(always)]
fn skip_py_spaces(b: &[u8], mut i: usize) -> usize {
    while i < b.len() {
        match py_space_len_at(b, i) {
            0 => break,
            k => i += k,
        }
    }
    i
}

/// Last byte boundary at or before `end` not preceded by whitespace.
#[inline(always)]
fn skip_py_spaces_back(b: &[u8], mut end: usize) -> usize {
    while end > 0 {
        match py_space_len_before(b, end) {
            0 => break,
            k => end -= k,
        }
    }
    end
}

/// Python's `str.isalnum()`: a character is alphanumeric when it is alphabetic
/// (`isalpha`), or has Numeric_Type Decimal (`isdecimal`), Digit (`isdigit`), or
/// Numeric (`isnumeric`). Symbol categories such as circled letters (So) are
/// none of these and are correctly excluded.
pub fn is_python_alnum(c: char) -> bool {
    is_python_alpha(c) || is_python_digit(c) || unicode_data::is_numeric(c)
}

// ─────────────────────────────────────────────────────────────────────────────

/// Python's `str.isdecimal()` (and the `\d` of a `str` regex): Unicode Nd
/// (DecimalNumber) category as of Unicode 15.0.
pub fn is_python_decimal(c: char) -> bool {
    !unicode_data::is_assigned_after_15_0(c)
        && c.general_category() == GeneralCategory::DecimalNumber
}

/// Python's str.isdigit(): Unicode Nd (DecimalNumber) category plus all codepoints with
/// Numeric_Type=Digit (category No). Authoritative list from CPython 3.12 / Unicode 15.
pub fn is_python_digit(c: char) -> bool {
    // Nd covers all decimal digit scripts (Arabic-Indic, Devanagari, etc.).
    // `general_category` tracks a newer Unicode than CPython 3.12 (Unicode 15.0),
    // so skip codepoints assigned in 16.0+ (Cn in 15.0) to keep parity.
    if !unicode_data::is_assigned_after_15_0(c)
        && c.general_category() == GeneralCategory::DecimalNumber
    {
        return true;
    }
    // Remaining codepoints with Numeric_Type=Digit (category No) per Unicode 15 / CPython 3.12.
    matches!(
        c as u32,
        0x00B2 | 0x00B3 | 0x00B9           // superscript 2, 3, 1
        | 0x1369..=0x1371                   // Ethiopic digits 1–9
        | 0x19DA                            // New Tai Lue Tham Digit One
        | 0x2070 | 0x2074..=0x2079         // superscript 0, 4–9
        | 0x2080..=0x2089                   // subscript 0–9
        | 0x2460..=0x2468                   // circled digits 1–9
        | 0x2474..=0x247C                   // parenthesized digits 1–9
        | 0x2488..=0x2490                   // digit full-stop 1–9
        | 0x24EA                            // circled digit 0
        | 0x24F5..=0x24FD                   // double circled digits 1–9
        | 0x24FF                            // negative circled digit 0
        | 0x2776..=0x277E                   // dingbat negative circled digits 1–9
        | 0x2780..=0x2788                   // dingbat circled sans-serif digits 1–9
        | 0x278A..=0x2792                   // dingbat negative circled sans-serif digits 1–9
        | 0x10A40..=0x10A43                 // Kharoshthi digits 1–4
        | 0x10E60..=0x10E68                 // Rumi digits 1–9
        | 0x11052..=0x1105A                 // Brahmi numbers 1–9
        | 0x1F100..=0x1F10A                 // digit full-stop/comma 0–9
    )
}

/// Python's str.isalpha(): Unicode general category L* (Letter).
///
/// `general_category` tracks a newer Unicode database than CPython 3.12
/// (Unicode 15.0); codepoints assigned in Unicode 16.0+ were `Cn` in 15.0, so
/// they must classify as non-alphabetic to stay byte-identical to python3.12.
pub fn is_python_alpha(c: char) -> bool {
    !unicode_data::is_assigned_after_15_0(c)
        && matches!(
            c.general_category(),
            GeneralCategory::UppercaseLetter
                | GeneralCategory::LowercaseLetter
                | GeneralCategory::TitlecaseLetter
                | GeneralCategory::ModifierLetter
                | GeneralCategory::OtherLetter
        )
}
