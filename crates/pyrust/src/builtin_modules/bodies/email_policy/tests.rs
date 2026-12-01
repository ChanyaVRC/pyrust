//! Unit tests for the pure parts of the `email.policy` port.

use super::fold::{tokens, wrap_utf8};

#[test]
fn tokens_follow_re_split_without_empty_strings() {
    assert_eq!(tokens(""), Vec::<&str>::new());
    assert_eq!(tokens("abc"), vec!["abc"]);
    assert_eq!(tokens("a b"), vec!["a", " ", "b"]);
    assert_eq!(tokens(" a"), vec![" ", "a"]);
    assert_eq!(tokens("a \t b "), vec!["a", " \t ", "b", " "]);
}

#[test]
fn utf8_wrap_breaks_at_blanks_without_encoding() {
    let folded = wrap_utf8("Subject", "aaa bbb ccc ddd", 14, "\n");
    assert_eq!(folded, "Subject: aaa\n bbb ccc ddd\n");
}

#[test]
fn utf8_wrap_keeps_a_long_word_whole() {
    let folded = wrap_utf8("X", "abcdefghijklmnop", 5, "\r\n");
    assert_eq!(folded, "X: abcdefghijklmnop\r\n");
}
