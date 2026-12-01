//! Unit tests for the pure parts of the `email.header` port.

use super::formatter::{Accumulator, Formatter, split_fws_pairs};

fn pairs(text: &str) -> Vec<(String, String)> {
    split_fws_pairs(text)
}

fn p(fws: &str, part: &str) -> (String, String) {
    (fws.to_string(), part.to_string())
}

#[test]
fn split_pairs_follow_re_split_reshaping() {
    assert_eq!(pairs(""), Vec::<(String, String)>::new());
    assert_eq!(pairs("a"), vec![p("", "a")]);
    assert_eq!(pairs("a b"), vec![p("", "a"), p(" ", "b")]);
    assert_eq!(pairs(" a"), vec![p(" ", "a")]);
    assert_eq!(pairs("a "), vec![p("", "a"), p(" ", "")]);
    assert_eq!(pairs("a \t b"), vec![p("", "a"), p(" \t ", "b")]);
    assert_eq!(pairs(" "), vec![p(" ", "")]);
}

#[test]
fn accumulator_length_counts_the_initial_size() {
    let mut acc = Accumulator::new(9);
    assert_eq!(acc.len(), 9);
    acc.push(" ".into(), "abc".into());
    assert_eq!(acc.len(), 13);
    assert_eq!(acc.text(), " abc");
    assert!(!acc.is_onlyws());
    acc.reset(None);
    assert_eq!(acc.len(), 0);
    assert!(acc.is_onlyws());
}

#[test]
fn accumulator_pop_of_empty_is_empty_pair() {
    let mut acc = Accumulator::new(0);
    assert_eq!(acc.pop(), p("", ""));
    acc.push("".into(), " ".into());
    assert!(acc.is_onlyws());
    acc.push("".into(), "".into());
    assert_eq!(acc.pop_from(1), vec![p("", "")]);
}

#[test]
fn formatter_folds_ascii_at_the_best_split() {
    let mut fm = Formatter::new(0, 10, " ".into(), ";, \t".into());
    fm.ascii_split("", "aaa bbb ccc ddd").unwrap();
    assert_eq!(fm.text("\n"), "aaa bbb\n ccc ddd");
}

#[test]
fn formatter_keeps_an_unbreakable_word_whole() {
    let mut fm = Formatter::new(0, 5, " ".into(), ";, \t".into());
    fm.ascii_split("", "abcdefghij").unwrap();
    assert_eq!(fm.text("\n"), "abcdefghij");
}
