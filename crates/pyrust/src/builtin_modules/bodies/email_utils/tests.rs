//! Rust unit tests for the native `email.utils` port.

use super::api::{match_continuation, text_signature};

#[test]
fn rfc2231_continuation_matches_the_source_pattern() {
    // `^(?P<name>\w+)\*((?P<num>[0-9]+)\*?)?$` with `re.ASCII`.
    assert_eq!(match_continuation("title*"), Some(("title", None)));
    assert_eq!(match_continuation("title*0"), Some(("title", Some("0"))));
    assert_eq!(match_continuation("title*12*"), Some(("title", Some("12"))));
    assert_eq!(match_continuation("a_b9*3"), Some(("a_b9", Some("3"))));
    // `$` also matches before a trailing newline.
    assert_eq!(match_continuation("n*\n"), Some(("n", None)));
    assert_eq!(match_continuation("n*7*\n"), Some(("n", Some("7"))));
    for name in [
        "title",
        "*0",
        "title**",
        "title*x",
        "title*0**",
        "n*\n\n",
        "é*0",
        "a-b*0",
    ] {
        assert_eq!(match_continuation(name), None, "{name:?}");
    }
}

#[test]
fn text_signatures_follow_the_source_defs() {
    assert_eq!(text_signature("parseaddr"), Some("(addr)"));
    assert_eq!(text_signature("getaddresses"), Some("(fieldvalues)"));
    assert_eq!(
        text_signature("collapse_rfc2231_value"),
        Some("(value, errors='replace', fallback_charset='us-ascii')")
    );
    assert_eq!(text_signature("localtime"), Some("(dt=None, isdst=None)"));
    assert_eq!(text_signature("nope"), None);
}
