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

#[test]
fn refold_prefers_q_unless_it_is_five_longer() {
    use super::refold::refold_unstructured;
    let fold = |text: &str| refold_unstructured("Subject", text, 78, "\n").unwrap();
    assert_eq!(fold("é"), "Subject: =?utf-8?q?=C3=A9?=\n");
    assert_eq!(fold("café"), "Subject: =?utf-8?q?caf=C3=A9?=\n");
    assert_eq!(fold("日本語"), "Subject: =?utf-8?b?5pel5pys6Kqe?=\n");
    assert_eq!(fold("abc é"), "Subject: abc =?utf-8?q?=C3=A9?=\n");
}

#[test]
fn refold_combines_encoded_words_across_plain_words() {
    use super::refold::refold_unstructured;
    let folded = refold_unstructured("Subject", "é abc é", 78, "\n").unwrap();
    assert_eq!(folded, "Subject: =?utf-8?b?w6kgYWJjIMOp?=\n");
}

#[test]
fn refold_rejects_a_line_too_short_for_an_encoded_word() {
    use super::refold::refold_unstructured;
    assert!(refold_unstructured("S", "é", 10, "\n").is_err());
}
