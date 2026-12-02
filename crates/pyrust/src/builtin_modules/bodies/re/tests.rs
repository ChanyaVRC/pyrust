//! Unit tests of the native `re` engine: parser, compiler and matcher driven
//! directly, without an interpreter.

use super::compiler::{self, Program};
use super::parser::{
    self, Host, ParseError, SRE_FLAG_DOTALL, SRE_FLAG_IGNORECASE, SRE_FLAG_MULTILINE,
    SRE_FLAG_UNICODE, SRE_FLAG_VERBOSE, TemplatePart,
};
use super::unicode;
use super::vm::{Bytes, Exec, Machine, Utf8};

/// A parser host without `unicodedata` or `repr`.
struct NoHost;

impl Host for NoHost {
    fn lookup_name(&mut self, name: &str) -> Option<u32> {
        (name == "DIGIT ONE").then_some('1' as u32)
    }

    fn repr(&mut self, text: &str) -> String {
        format!("'{text}'")
    }
}

fn chars(text: &str) -> Vec<u32> {
    text.chars().map(|c| c as u32).collect()
}

fn compile(pattern: &str, flags: u32) -> Program {
    let mut warnings = Vec::new();
    let parsed = parser::parse(
        &chars(pattern),
        true,
        flags,
        &mut NoHost,
        1000,
        &mut warnings,
    )
    .unwrap_or_else(|err| panic!("{pattern:?} failed to parse: {err:?}"));
    let flags = flags | parsed.state.flags;
    compiler::compile(
        &parsed.seq,
        flags,
        parsed.state.groups() - 1,
        &parsed.state.groupwidths,
    )
    .unwrap_or_else(|err| panic!("{pattern:?} failed to compile: {err:?}"))
}

fn parse_error(pattern: &str) -> (String, Option<usize>) {
    let mut warnings = Vec::new();
    match parser::parse(&chars(pattern), true, 0, &mut NoHost, 1000, &mut warnings) {
        Err(ParseError::Re { msg, pos }) => (msg, pos),
        Err(other) => panic!("{pattern:?}: unexpected error {other:?}"),
        Ok(_) => panic!("{pattern:?} parsed"),
    }
}

/// The span of the first match and of every group, in subject units.
type Spans = Vec<Option<(usize, usize)>>;

fn spans(machine: &Machine, whole: (usize, usize), groups: usize) -> Spans {
    let mut out = vec![Some(whole)];
    for group in 0..groups {
        out.push(machine.marks(group));
    }
    out
}

fn search(pattern: &str, flags: u32, subject: &str) -> Option<Spans> {
    let prog = compile(pattern, flags | SRE_FLAG_UNICODE);
    let groups = prog.nslots / 2;
    let mut machine = Machine::new(&prog);
    let units = subject.as_bytes();
    let found = if subject.is_ascii() {
        Exec {
            prog: &prog,
            text: Bytes(units),
            end: units.len(),
        }
        .search(&mut machine, 0, false)
    } else {
        Exec {
            prog: &prog,
            text: Utf8(units),
            end: units.len(),
        }
        .search(&mut machine, 0, false)
    };
    found.map(|whole| spans(&machine, whole, groups))
}

fn fullmatch(pattern: &str, subject: &str) -> bool {
    let prog = compile(pattern, SRE_FLAG_UNICODE);
    let mut machine = Machine::new(&prog);
    let units = subject.as_bytes();
    Exec {
        prog: &prog,
        text: Bytes(units),
        end: units.len(),
    }
    .run(&mut machine, 0, true, false)
    .is_some()
}

fn whole(pattern: &str, subject: &str) -> Option<(usize, usize)> {
    search(pattern, 0, subject).and_then(|spans| spans[0])
}

#[test]
fn literals_classes_and_anchors() {
    assert_eq!(whole("b+", "abbbc"), Some((1, 4)));
    assert_eq!(whole(r"[\041-\176]+", "a b!~"), Some((0, 1)));
    assert_eq!(whole("[]a]+", "x]a]"), Some((1, 4)));
    assert_eq!(whole("[^a-c]", "abcd"), Some((3, 4)));
    assert_eq!(whole(r"\d+", "ab123"), Some((2, 5)));
    assert_eq!(whole("^b", "ab"), None);
    assert_eq!(whole("a$", "a\n"), Some((0, 1)));
    assert_eq!(whole(r"a\Z", "a\n"), None);
    assert_eq!(whole(r"\bfoo\b", "a foo b"), Some((2, 5)));
    assert_eq!(whole(r"\B", ""), None);
    assert_eq!(whole("zzz", "xxzzzx"), Some((2, 5)));
    assert_eq!(whole("zzz", "xxzzx"), None);
}

#[test]
fn flags_change_matching() {
    assert_eq!(
        search("abc", SRE_FLAG_IGNORECASE, "xABC").unwrap()[0],
        Some((1, 4))
    );
    assert_eq!(
        search("^b", SRE_FLAG_MULTILINE, "a\nb").unwrap()[0],
        Some((2, 3))
    );
    assert_eq!(
        search("a.b", SRE_FLAG_DOTALL, "a\nb").unwrap()[0],
        Some((0, 3))
    );
    assert!(search("a.b", 0, "a\nb").is_none());
    assert_eq!(
        search("a b # c", SRE_FLAG_VERBOSE, "ab").unwrap()[0],
        Some((0, 2))
    );
    assert_eq!(whole("(?i:A)b", "ab"), Some((0, 2)));
    assert_eq!(whole("(?i:A)b", "aB"), None);
    // `_casefix`: 's' and LATIN SMALL LETTER LONG S share an uppercase.
    assert!(search("s", SRE_FLAG_IGNORECASE, "\u{17f}").is_some());
    assert!(search("[k]", SRE_FLAG_IGNORECASE, "\u{212a}").is_some());
}

#[test]
fn repeats_follow_sre() {
    assert_eq!(whole("a*?", "aaa"), Some((0, 0)));
    assert_eq!(whole("a+?", "aaa"), Some((0, 1)));
    assert_eq!(whole("<.*>", "<a><b>"), Some((0, 6)));
    assert_eq!(whole("<.*?>", "<a><b>"), Some((0, 3)));
    assert_eq!(whole("a{2,3}", "aaaa"), Some((0, 3)));
    // A zero-width iteration ends a repeat but is still recorded.
    assert_eq!(
        search("(a*)*", 0, "b").unwrap(),
        vec![Some((0, 0)), Some((0, 0))]
    );
    assert_eq!(
        search("(a*)+", 0, "b").unwrap(),
        vec![Some((0, 0)), Some((0, 0))]
    );
    assert_eq!(
        search("(?:(a)|b)*", 0, "ab").unwrap(),
        vec![Some((0, 2)), Some((0, 1))]
    );
    assert!(fullmatch("(?:ab)*", &"ab".repeat(50_000)));
    assert!(fullmatch("(a|b)*?", &"ab".repeat(50_000)));
}

#[test]
fn possessive_and_atomic_never_give_back() {
    assert_eq!(whole("a*+a", "aaa"), None);
    assert_eq!(whole("a?+a", "a"), None);
    assert_eq!(whole("a{1,3}+a", "aaaa"), Some((0, 4)));
    assert_eq!(whole("(?>a+)a", "aaa"), None);
    assert_eq!(whole("(?>a|ab)c", "abc"), None);
    assert_eq!(whole("(?>ab|a)c", "abc"), Some((0, 3)));
    // Each possessive iteration is atomic on its own.
    assert_eq!(whole("(?:a|ab){2}+c", "abac"), None);
    assert_eq!(whole("(?:ab)*+a", "ababa"), Some((0, 5)));
}

#[test]
fn look_around_and_references() {
    assert_eq!(whole("a(?=b)", "acab"), Some((2, 3)));
    assert_eq!(whole("a(?!b)", "abac"), Some((2, 3)));
    assert_eq!(whole("(?<=a)b", "cbab"), Some((3, 4)));
    assert_eq!(whole("(?<!a)b", "abcb"), Some((3, 4)));
    assert_eq!(whole(r"(a|b)\1", "ba bb"), Some((3, 5)));
    assert_eq!(whole(r"(?P<x>ab)(?P=x)", "abab"), Some((0, 4)));
    assert!(search(r"(a)\1", SRE_FLAG_IGNORECASE, "aA").is_some());
    assert_eq!(whole("(a)?(?(1)b|c)", "c"), Some((0, 1)));
    assert_eq!(whole("(<)?x(?(1)>)$", "<x"), Some((1, 2)));
    assert_eq!(whole("^(<)?x(?(1)>)$", "<x"), None);
    assert_eq!(
        search("(?=(a))?", 0, "b").unwrap(),
        vec![Some((0, 0)), None]
    );
}

#[test]
fn marks_follow_sre_save_and_restore() {
    // Inside a possessive repeat `_sre` does not push the marks around an
    // alternation: the group set by the alternative that then failed keeps
    // its new position.
    assert_eq!(
        search("(?:(a)x|ab)*+", 0, "axab").unwrap(),
        vec![Some((0, 4)), Some((2, 3))]
    );
    // A greedy repeat does push them.
    assert_eq!(
        search("(?:(a)x|ab)*", 0, "axab").unwrap(),
        vec![Some((0, 4)), Some((0, 1))]
    );
    // A mark above the restored `lastmark` is not a match.
    assert_eq!(
        search("(?:(a)x|ab)", 0, "ab").unwrap(),
        vec![Some((0, 2)), None]
    );
}

#[test]
fn utf8_subjects_use_byte_offsets() {
    // 'é' is two units; positions are unit offsets.
    assert_eq!(whole("é+", "aééb"), Some((1, 5)));
    assert_eq!(whole("(?<=é)b", "éb"), Some((2, 3)));
    assert_eq!(whole(".b", "éb"), Some((0, 3)));
    assert_eq!(whole(r"\w+", "añ٣ x"), Some((0, 5)));
    assert_eq!(whole("b", "ééb"), Some((4, 5)));
    assert_eq!(whole("é", "abc"), None);
    assert_eq!(whole("[^a]+?b", "éçb"), Some((0, 5)));
}

#[test]
fn bytes_subjects_keep_raw_bytes() {
    let mut warnings = Vec::new();
    let pattern: Vec<u32> = vec![
        b'[' as u32,
        0x80,
        b'-' as u32,
        0xff,
        b']' as u32,
        b'+' as u32,
    ];
    let parsed = parser::parse(&pattern, false, 0, &mut NoHost, 1000, &mut warnings).unwrap();
    let prog = compiler::compile(
        &parsed.seq,
        parsed.state.flags,
        parsed.state.groups() - 1,
        &parsed.state.groupwidths,
    )
    .unwrap();
    let subject = [b'a', 0x80, 0xff, 0xfe, b'b'];
    let mut machine = Machine::new(&prog);
    let found = Exec {
        prog: &prog,
        text: Bytes(&subject),
        end: subject.len(),
    }
    .search(&mut machine, 0, false);
    assert_eq!(found, Some((1, 4)));
}

#[test]
fn must_advance_skips_an_empty_match_at_the_start() {
    let prog = compile("a*", 0);
    let mut machine = Machine::new(&prog);
    let exec = Exec {
        prog: &prog,
        text: Bytes(b"baa"),
        end: 3,
    };
    assert_eq!(exec.search(&mut machine, 0, false), Some((0, 0)));
    assert_eq!(exec.search(&mut machine, 0, true), Some((1, 3)));
    // `endpos` bounds the match and `$`.
    let bounded = Exec {
        prog: &prog,
        text: Bytes(b"baa"),
        end: 2,
    };
    assert_eq!(bounded.search(&mut machine, 1, false), Some((1, 2)));
}

#[test]
fn parser_reports_cpython_errors() {
    assert_eq!(
        parse_error("("),
        ("missing ), unterminated subpattern".to_string(), Some(0))
    );
    assert_eq!(
        parse_error(")"),
        ("unbalanced parenthesis".to_string(), Some(0))
    );
    assert_eq!(parse_error("*"), ("nothing to repeat".to_string(), Some(0)));
    assert_eq!(parse_error("a**"), ("multiple repeat".to_string(), Some(2)));
    assert_eq!(
        parse_error("a{3,2}"),
        ("min repeat greater than max repeat".to_string(), Some(2))
    );
    assert_eq!(
        parse_error("[z-a]"),
        ("bad character range z-a".to_string(), Some(1))
    );
    assert_eq!(
        parse_error(r"(a)\2"),
        ("invalid group reference 2".to_string(), Some(4))
    );
    assert_eq!(
        parse_error("(?P<a>x)(?P<a>y)"),
        (
            "redefinition of group name 'a' as group 2; was group 1".to_string(),
            Some(12)
        )
    );
    assert_eq!(
        parse_error("a(?i)"),
        (
            "global flags not at the start of the expression".to_string(),
            Some(1)
        )
    );
    assert_eq!(
        parse_error("a\\"),
        ("bad escape (end of pattern)".to_string(), Some(1))
    );
    assert_eq!(parse_error(r"\q"), ("bad escape \\q".to_string(), Some(0)));
}

#[test]
fn lookbehind_needs_a_fixed_width() {
    let mut warnings = Vec::new();
    let parsed = parser::parse(
        &chars("(?<=a+)b"),
        true,
        0,
        &mut NoHost,
        1000,
        &mut warnings,
    )
    .unwrap();
    let err = compiler::compile(
        &parsed.seq,
        parsed.state.flags,
        parsed.state.groups() - 1,
        &parsed.state.groupwidths,
    )
    .unwrap_err();
    assert_eq!(err.0, "look-behind requires fixed-width pattern");
}

#[test]
fn deep_nesting_is_bounded() {
    let pattern = format!("{}a{}", "(".repeat(600), ")".repeat(600));
    let mut warnings = Vec::new();
    let result = parser::parse(&chars(&pattern), true, 0, &mut NoHost, 500, &mut warnings);
    assert!(matches!(result, Err(ParseError::Recursion)));
}

#[test]
fn templates_split_literals_and_groups() {
    let groupindex = [("n".to_string(), 1u32)].into_iter().collect();
    let parts =
        parser::parse_template(&chars(r"a\1b\g<n>\n"), true, 1, &groupindex, &mut NoHost).unwrap();
    assert_eq!(
        parts,
        vec![
            TemplatePart::Literal(chars("a")),
            TemplatePart::Group(1),
            TemplatePart::Literal(chars("b")),
            TemplatePart::Group(1),
            TemplatePart::Literal(chars("\n")),
        ]
    );
    assert!(parser::parse_template(&chars(r"\2"), true, 1, &groupindex, &mut NoHost).is_err());
}

#[test]
fn case_mapping_matches_unicode_15() {
    assert_eq!(unicode::lower_unicode('A' as u32), 'a' as u32);
    assert_eq!(unicode::lower_unicode(0x130), 'i' as u32);
    assert_eq!(unicode::upper_unicode(0xdf), 'S' as u32);
    // U+A7DC was assigned in Unicode 16.0: U+019B has no uppercase in 15.0.
    assert_eq!(unicode::upper_unicode(0x19b), 0x19b);
    assert_eq!(unicode::lower_unicode(0x1c89), 0x1c89);
    assert!(unicode::unicode_iscased(0x17f));
    assert!(!unicode::unicode_iscased('1' as u32));
    assert_eq!(unicode::extra_cases('s' as u32), &[0x17f]);
}
