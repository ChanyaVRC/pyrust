//! Rust unit tests of the native `subprocess` port's pure helpers.

use super::api::quote_arg;
use super::pipes::{normalize_universal_newlines, translate_newlines};
use super::popen::split_windows_cmdline;

fn list2cmdline(args: &[&str]) -> String {
    let mut out = String::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        quote_arg(arg, &mut out);
    }
    out
}

#[test]
fn list2cmdline_matches_cpython() {
    // Expected values computed with CPython 3.12.3's subprocess.list2cmdline.
    assert_eq!(
        list2cmdline(&["a", "b c", "d\te", ""]),
        "a \"b c\" \"d\te\" \"\""
    );
    assert_eq!(list2cmdline(&["a\"b"]), "a\\\"b");
    assert_eq!(list2cmdline(&["a\\b"]), "a\\b");
    assert_eq!(list2cmdline(&["a\\\"b"]), "a\\\\\\\"b");
    assert_eq!(list2cmdline(&["a\\\\\"b"]), "a\\\\\\\\\\\"b");
    assert_eq!(list2cmdline(&["trailing\\"]), "trailing\\");
    assert_eq!(list2cmdline(&["has space\\"]), "\"has space\\\\\"");
    assert_eq!(list2cmdline(&["has space\\\\"]), "\"has space\\\\\\\\\"");
    assert_eq!(list2cmdline(&["\"quoted\""]), "\\\"quoted\\\"");
    assert_eq!(list2cmdline(&["ab\\\\cd"]), "ab\\\\cd");
    assert_eq!(list2cmdline(&["\\"]), "\\");
    assert_eq!(list2cmdline(&["\\\""]), "\\\\\\\"");
    assert_eq!(list2cmdline(&["日本 語", "café\\"]), "\"日本 語\" café\\");
    assert_eq!(list2cmdline(&[]), "");
}

#[test]
fn split_windows_cmdline_takes_the_program_token() {
    assert_eq!(
        split_windows_cmdline("prog -c x"),
        ("prog".to_string(), Some("-c x".to_string()))
    );
    assert_eq!(
        split_windows_cmdline("  \"C:\\Program Files\\x.exe\"  a b"),
        (
            "C:\\Program Files\\x.exe".to_string(),
            Some("a b".to_string())
        )
    );
    assert_eq!(split_windows_cmdline("prog"), ("prog".to_string(), None));
    assert_eq!(
        split_windows_cmdline("\"unterminated"),
        ("unterminated".to_string(), None)
    );
    assert_eq!(split_windows_cmdline(" \t "), (String::new(), None));
}

#[test]
fn universal_newlines_translation() {
    assert_eq!(translate_newlines("a\r\nb\rc\n"), "a\nb\nc\n");
    assert_eq!(translate_newlines("no newlines"), "no newlines");
    assert_eq!(translate_newlines("\r\r\n\n"), "\n\n\n");
    // A trailing `\r` is carried into the next chunk.
    let mut pending = false;
    assert_eq!(normalize_universal_newlines("x\r", &mut pending), "x\n");
    assert!(pending);
    assert_eq!(normalize_universal_newlines("\ny", &mut pending), "y");
    assert!(!pending);
}
