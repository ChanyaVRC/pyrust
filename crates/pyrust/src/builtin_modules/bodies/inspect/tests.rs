//! Unit tests of the pure text helpers of the native `inspect` port.

use super::callargs::strip_typing_prefixes;
use super::from_callable::strip_non_python_syntax_text;
use super::source::{
    BlockFinderState, cleandoc_text, expandtabs, indentsize_text, matches_def_line,
};

use crate::builtin_modules::tokenize::lexer::{
    TOK_DEDENT, TOK_INDENT, TOK_NAME, TOK_NEWLINE, TOK_OP,
};

#[test]
fn cleandoc_removes_common_margin_and_blank_edges() {
    assert_eq!(
        cleandoc_text("First line.\n\n        Second.\n            Third.\n\n    "),
        "First line.\n\nSecond.\n    Third."
    );
    assert_eq!(cleandoc_text("   only"), "only");
    assert_eq!(cleandoc_text(""), "");
    assert_eq!(cleandoc_text("\n\n  a\n  b\n\n"), "a\nb");
    assert_eq!(cleandoc_text("x\n\tindented"), "x\nindented");
}

#[test]
fn expandtabs_and_indentsize_follow_str_semantics() {
    assert_eq!(expandtabs("a\tb"), "a       b");
    assert_eq!(expandtabs("ab\r\tc"), "ab\r        c");
    assert_eq!(indentsize_text("    abc"), 4);
    assert_eq!(indentsize_text("\tabc"), 8);
    assert_eq!(indentsize_text("  \t x"), 9);
    assert_eq!(indentsize_text(""), 0);
}

#[test]
fn def_line_pattern_matches_the_source_regex() {
    assert!(matches_def_line("def f():\n"));
    assert!(matches_def_line("    def f(x):\n"));
    assert!(matches_def_line("async def f():\n"));
    assert!(matches_def_line("  async   def g():\n"));
    assert!(matches_def_line("@decorator\n"));
    assert!(matches_def_line("    @deco(1)\n"));
    assert!(matches_def_line("f = lambda x: x\n"));
    assert!(matches_def_line("g = (lambda: 1)\n"));
    assert!(!matches_def_line("defx = 1\n"));
    assert!(!matches_def_line("x = mylambda: 1\n"));
    assert!(!matches_def_line("return 1\n"));
    assert!(!matches_def_line("lambda_ = 1\n"));
    assert!(matches_def_line("def\n"));
}

#[test]
fn text_signatures_are_stripped_like_cpython() {
    assert_eq!(
        strip_non_python_syntax_text("($self, a, /)"),
        ("(self, a, /)".to_string(), Some(0))
    );
    assert_eq!(
        strip_non_python_syntax_text("($module, obj, /)"),
        ("(module, obj, /)".to_string(), Some(0))
    );
    assert_eq!(
        strip_non_python_syntax_text("(a, b=1, *args, c, **kw)"),
        ("(a, b=1, *args, c, **kw)".to_string(), None)
    );
    assert_eq!(
        strip_non_python_syntax_text("(x,\n y)"),
        ("(x, y)".to_string(), None)
    );
    assert_eq!(
        strip_non_python_syntax_text("(a=sys.maxsize, d=(1,2), e=\"x, y\")"),
        ("(a=sys.maxsize, d=(1, 2), e=\"x, y\")".to_string(), None)
    );
    assert_eq!(
        strip_non_python_syntax_text("(a: int)"),
        ("(a:int)".to_string(), None)
    );
    assert_eq!(strip_non_python_syntax_text("()"), ("()".to_string(), None));
}

#[test]
fn typing_prefixes_are_removed_from_dotted_names() {
    assert_eq!(strip_typing_prefixes("typing.List[int]"), "List[int]");
    assert_eq!(
        strip_typing_prefixes("typing.Union[typing.List[int], None]"),
        "Union[List[int], None]"
    );
    assert_eq!(strip_typing_prefixes("mytyping.X"), "mytyping.X");
    assert_eq!(
        strip_typing_prefixes("typing.Callable[[int], str]"),
        "Callable[[int], str]"
    );
}

#[test]
fn block_finder_ends_a_def_block_at_its_dedent() {
    let mut finder = BlockFinderState::new();
    // def f():
    assert!(!finder.tokeneater(TOK_NAME, "def", (1, 0), (1, 3)));
    assert!(!finder.tokeneater(TOK_NAME, "f", (1, 4), (1, 5)));
    assert!(!finder.tokeneater(TOK_OP, ":", (1, 7), (1, 8)));
    assert!(!finder.tokeneater(TOK_NEWLINE, "\n", (1, 8), (1, 9)));
    //     return 1
    assert!(!finder.tokeneater(TOK_INDENT, "    ", (2, 0), (2, 4)));
    assert_eq!(finder.body_col0, Some(4));
    assert!(!finder.tokeneater(TOK_NAME, "return", (2, 4), (2, 10)));
    assert!(!finder.tokeneater(TOK_NEWLINE, "\n", (2, 12), (2, 13)));
    assert_eq!(finder.last, 2);
    // x = 1
    assert!(finder.tokeneater(TOK_DEDENT, "", (3, 0), (3, 0)));
    assert_eq!(finder.last, 2);
}

#[test]
fn block_finder_ends_a_lambda_at_its_newline() {
    let mut finder = BlockFinderState::new();
    assert!(!finder.tokeneater(TOK_NAME, "f", (1, 0), (1, 1)));
    assert!(!finder.started);
    let mut finder = BlockFinderState::new();
    assert!(!finder.tokeneater(TOK_NAME, "lambda", (1, 4), (1, 10)));
    assert!(finder.islambda);
    assert!(finder.tokeneater(TOK_NEWLINE, "\n", (2, 5), (2, 6)));
    assert_eq!(finder.last, 2);
}
