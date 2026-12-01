//! Rust unit tests for the text helpers of the native `email._parseaddr` /
//! `email.utils` ports (lone-surrogate safety included: pyrust strings keep
//! lone surrogates as three-byte sequences that `str::chars` must never see).

use super::support::{code_points, is_blank, lower, quote_text, split_whitespace, upper};

/// `'a\udcffb'`: pyrust's representation of a lone surrogate.
fn with_surrogate() -> String {
    let mut text = String::from("a");
    text.push_str(&pyrust_core::cesu8_encode_codepoint(0xDCFF));
    text.push('b');
    text
}

#[test]
fn split_whitespace_uses_python_white_space() {
    assert_eq!(split_whitespace("  a\tb\r\nc  "), vec!["a", "b", "c"]);
    // U+001C..U+001F and U+0085 are white space for `str.split()`.
    assert_eq!(
        split_whitespace("a\u{1c}b\u{85}c\u{3000}d"),
        vec!["a", "b", "c", "d"]
    );
    assert!(split_whitespace(" \t ").is_empty());
    let text = format!("x {}", with_surrogate());
    assert_eq!(
        split_whitespace(&text),
        vec!["x", with_surrogate().as_str()]
    );
}

#[test]
fn blank_and_case_helpers_match_str_methods() {
    assert!(is_blank(""));
    assert!(is_blank(" \t\u{a0}"));
    assert!(!is_blank(" x "));
    assert!(!is_blank(&with_surrogate()));
    assert_eq!(lower("MON"), "mon");
    assert_eq!(upper("est"), "EST");
    // Full case mapping: `'ﬆ'.upper() == 'ST'`, `'ſ'.upper() == 'S'`.
    assert_eq!(upper("e\u{fb06}"), "EST");
    assert_eq!(upper("e\u{17f}t"), "EST");
    let text = with_surrogate();
    assert_eq!(code_points(&upper(&text)).count(), 3);
}

#[test]
fn quote_escapes_backslashes_and_double_quotes_only() {
    assert_eq!(quote_text(r#"a"b\c"#), r#"a\"b\\c"#);
    assert_eq!(quote_text("é\""), "é\\\"");
    let text = with_surrogate();
    assert_eq!(quote_text(&text), text);
}

#[test]
fn code_points_report_byte_ranges() {
    let text = with_surrogate();
    let points: Vec<(usize, usize, u32)> = code_points(&text).collect();
    assert_eq!(points, vec![(0, 1, 0x61), (1, 4, 0xDCFF), (4, 5, 0x62)]);
}

#[test]
fn quoted_printable_header_decode_skips_lone_surrogates() {
    let decode = crate::builtin_modules::email_quoprimime::qp_header_decode_str;
    assert_eq!(decode("a_b=41=4"), "a bA=4");
    assert_eq!(decode("=e9=C3"), "\u{e9}\u{c3}");
    let text = format!("{}_=41", with_surrogate());
    assert_eq!(decode(&text), format!("{} A", with_surrogate()));
}
