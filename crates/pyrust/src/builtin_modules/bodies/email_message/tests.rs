//! Unit tests for the pure parts of the `email.message` port.

use super::params::{parseparam_text, splitparam_text};
use super::payload::{
    CHARACTERS, LENGTH, PADDING, UuError, decode_b_bytes, decode_uu_bytes, parses_as_octal,
};
use super::support::{ascii_surrogateescape, py_rstrip, py_strip};

#[test]
fn splitparam_strips_both_halves() {
    assert_eq!(splitparam_text(" text/plain "), ("text/plain", None));
    assert_eq!(
        splitparam_text("text/plain ; charset=x; a=b"),
        ("text/plain", Some("charset=x; a=b"))
    );
    assert_eq!(splitparam_text(";"), ("", Some("")));
}

#[test]
fn parseparam_lowers_names_and_respects_quotes() {
    assert_eq!(
        parseparam_text("text/plain; Charset = \"utf-8\"; format=flowed"),
        vec!["text/plain", "charset=\"utf-8\"", "format=flowed"]
    );
    // A `;` inside a quoted value does not split the parameter.
    assert_eq!(
        parseparam_text("a; name=\"x;y\"; b"),
        vec!["a", "name=\"x;y\"", "b"]
    );
    // An escaped quote does not open a quoted string.
    assert_eq!(
        parseparam_text("a; n=\"x\\\";y\"; c"),
        vec!["a", "n=\"x\\\";y\"", "c"]
    );
    assert_eq!(parseparam_text(""), vec![""]);
    assert_eq!(parseparam_text("a;;b"), vec!["a", "", "b"]);
}

#[test]
fn decode_b_reports_cpython_defects() {
    assert_eq!(decode_b_bytes(b"aGVsbG8="), (b"hello".to_vec(), vec![]));
    assert_eq!(
        decode_b_bytes(b"aGVsbG8"),
        (b"hello".to_vec(), vec![PADDING])
    );
    assert_eq!(
        decode_b_bytes(b"aGV$sbG8="),
        (b"hello".to_vec(), vec![CHARACTERS])
    );
    assert_eq!(
        decode_b_bytes(b"aGV$sbG8"),
        (b"hello".to_vec(), vec![CHARACTERS, PADDING])
    );
    assert_eq!(decode_b_bytes(b"aGVsb"), (b"aGVsb".to_vec(), vec![LENGTH]));
}

#[test]
fn octal_modes_follow_int_parsing() {
    for good in [
        &b"644"[..],
        b"0o644",
        b"0O_7",
        b"6_4_4",
        b" 644\t",
        b"+7",
        b"-0",
    ] {
        assert!(parses_as_octal(good), "{good:?}");
    }
    for bad in [
        &b""[..],
        b"0o",
        b"8",
        b"_7",
        b"7_",
        b"6__4",
        b"- 7",
        b"0x7",
        b"7\x00",
    ] {
        assert!(!parses_as_octal(bad), "{bad:?}");
    }
}

#[test]
fn uudecode_handles_begin_end_and_errors() {
    let encoded = b"begin 644 file\n#0V%T\n`\nend\n";
    assert_eq!(decode_uu_bytes(encoded), Ok(b"Cat".to_vec()));
    assert_eq!(
        decode_uu_bytes(b"no begin here\n"),
        Err(UuError::Value("`begin` line not found"))
    );
    assert_eq!(
        decode_uu_bytes(b"begin 644 f\n\n"),
        Err(UuError::Value("Truncated input"))
    );
    // A non-octal mode skips the line.
    assert_eq!(
        decode_uu_bytes(b"begin xyz f\n#0V%T\n"),
        Err(UuError::Value("`begin` line not found"))
    );
}

#[test]
fn text_helpers_match_python() {
    assert_eq!(py_strip("\u{3000} a b \t"), "a b");
    assert_eq!(py_strip("   "), "");
    assert_eq!(py_rstrip(" a \n"), " a");
    assert_eq!(ascii_surrogateescape("ab"), Some(b"ab".to_vec()));
    assert_eq!(ascii_surrogateescape("\u{e9}"), None);
}
