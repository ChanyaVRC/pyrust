//! Unit tests for the native `traceback` port: the text primitives, the
//! suggestion distance and the `def` argument binder, plus interpreter-level
//! checks of the PyRust-specific behaviour the CPython parity fixture cannot
//! pin by itself (frame line numbers seen through `f_back`, the starting
//! frame of a natively driven `walk_stack(None)`, and handled `StopIteration`
//! frames not leaking into the next traceback).

use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::args::{FORMAT_EXCEPTION, FS_INIT, TE_FORMAT, bind};
use super::exception::levenshtein_chars;
use super::support::splitlines_keepends;

fn run(src: &str) {
    let mut interp = Interpreter::default();
    if let Err(err) = interp.exec_source(src, None, None) {
        panic!("traceback unit test failed: {err:?}");
    }
}

fn positional(values: &[i64]) -> Vec<ExpandedCallArg> {
    values
        .iter()
        .map(|&n| ExpandedCallArg {
            name: None,
            value: Value::int(n),
        })
        .collect()
}

fn keyword(name: &str) -> ExpandedCallArg {
    ExpandedCallArg {
        name: Some(name.to_string()),
        value: Value::none(),
    }
}

fn bind_error(sig: &super::args::Sig, args: &[ExpandedCallArg]) -> String {
    match bind(sig, args) {
        Ok(_) => panic!("{} bound {} arguments", sig.qualname, args.len()),
        Err(err) => format!("{err}"),
    }
}

#[test]
fn splitlines_keepends_matches_str_splitlines() {
    let text = "a\x0bb\x0cc\x1cd\x1de\x1ef\u{85}g\u{2028}h\u{2029}i\r\nj\rk\nl";
    assert_eq!(
        splitlines_keepends(text),
        [
            "a\x0b",
            "b\x0c",
            "c\x1c",
            "d\x1d",
            "e\x1e",
            "f\u{85}",
            "g\u{2028}",
            "h\u{2029}",
            "i\r\n",
            "j\r",
            "k\n",
            "l"
        ]
    );
    assert!(splitlines_keepends("").is_empty());
    assert_eq!(splitlines_keepends("\n\n"), ["\n", "\n"]);
}

#[test]
fn levenshtein_distance_matches_suggestions_c() {
    let chars = |s: &str| s.chars().collect::<Vec<_>>();
    assert_eq!(
        levenshtein_chars(&chars("kitten"), &chars("sitting"), 100),
        6
    );
    assert_eq!(levenshtein_chars(&chars("abc"), &chars("abc"), 1), 0);
    // Case-only differences cost _CASE_COST each.
    assert_eq!(levenshtein_chars(&chars("abc"), &chars("ABC"), 100), 3);
    assert_eq!(levenshtein_chars(&chars(""), &chars("abcd"), 100), 8);
    // Over _MAX_STRING_SIZE, or impossible within max_cost: max_cost + 1.
    let long_a = "a".repeat(45);
    let long_b = "b".repeat(45);
    assert_eq!(levenshtein_chars(&chars(&long_a), &chars(&long_b), 3), 4);
    assert_eq!(levenshtein_chars(&chars("ab"), &chars("abcdefgh"), 3), 12);
    assert_eq!(levenshtein_chars(&chars("ab"), &chars("abcdefgh"), 30), 12);
}

#[test]
fn binder_reports_cpython_def_errors() {
    assert_eq!(
        bind_error(&FORMAT_EXCEPTION, &[keyword("exc")]),
        "TypeError: format_exception() got some positional-only arguments passed as keyword arguments: 'exc'"
    );
    assert_eq!(
        bind_error(&FORMAT_EXCEPTION, &[keyword("bogus"), keyword("exc")]),
        "TypeError: format_exception() got some positional-only arguments passed as keyword arguments: 'exc'"
    );
    assert_eq!(
        bind_error(&FORMAT_EXCEPTION, &positional(&[1, 2, 3, 4, 5, 6])),
        "TypeError: format_exception() takes from 1 to 5 positional arguments but 6 were given"
    );
    assert_eq!(
        bind_error(&FS_INIT, &positional(&[0])),
        "TypeError: FrameSummary.__init__() missing 3 required positional arguments: 'filename', 'lineno', and 'name'"
    );
    let mut args = positional(&[0, 1, 2, 3, 4]);
    args.push(keyword("colno"));
    assert_eq!(
        bind_error(&FS_INIT, &args),
        "TypeError: FrameSummary.__init__() takes 4 positional arguments but 5 positional arguments (and 1 keyword-only argument) were given"
    );
    assert_eq!(
        bind_error(&TE_FORMAT, &positional(&[0, 1])),
        "TypeError: TracebackException.format() takes 1 positional argument but 2 were given"
    );
    let mut args = positional(&[0]);
    args.push(keyword("chain"));
    args.push(keyword("chain"));
    assert_eq!(
        bind_error(&TE_FORMAT, &args),
        "TypeError: TracebackException.format() got multiple values for argument 'chain'"
    );
}

#[test]
fn stack_line_numbers_follow_f_back() {
    run(r#"
import sys, traceback

def inner():
    here = sys._getframe()
    assert here.f_back.f_lineno == 15, here.f_back.f_lineno
    assert sys._getframe(1).f_lineno == 15
    stack = traceback.extract_stack()
    assert [(f.name, f.lineno) for f in stack[-2:]] == [("outer", 15), ("inner", 8)], stack
    text = "".join(traceback.format_stack(limit=2))
    assert "line 15, in outer\n" in text and "line 10, in inner\n" in text, text
    return True

def outer():
    return inner()

assert outer()
"#);
}

#[test]
fn walk_stack_none_starts_at_the_caller_of_extract() {
    run(r#"
import traceback

def leaf():
    via_extract = [f.name for f in traceback.StackSummary.extract(traceback.walk_stack(None))]
    direct = [f.f_code.co_name for f, _ in traceback.walk_stack(None)]
    return via_extract, direct

def mid():
    return leaf()

def top():
    return mid()

via_extract, direct = top()
assert via_extract == ["leaf", "mid", "top", "<module>"], via_extract
# Advanced from Python, the source skips three frames above the caller.
assert direct == ["<module>"], direct
"#);
}

#[test]
fn generators_are_lazy_and_handled_stop_iteration_leaves_no_frames() {
    run(r#"
import traceback

class It:
    def __init__(self):
        self.n = 0
    def __iter__(self):
        return self
    def __next__(self):
        self.n += 1
        if self.n > 1:
            raise StopIteration
        return ("a.py", 1, "f", "x")

assert len(traceback.format_list(It())) == 1

def boom():
    raise KeyError("k")

try:
    boom()
except KeyError as exc:
    names = [f.name for f in traceback.extract_tb(exc.__traceback__)]
    assert names == ["<module>", "boom"], names
    te = traceback.TracebackException.from_exception(exc)

gen = te.format()
assert type(gen).__name__ == "generator"
assert next(gen) == "Traceback (most recent call last):\n"
gen.close()
assert list(gen) == []

weird = SyntaxError("m", ("w.py", 1, 1, "x\n"))
weird.text = 5
lines = traceback.TracebackException.from_exception(weird).format_exception_only()
assert next(lines) == '  File "w.py", line 1\n'
try:
    next(lines)
except AttributeError:
    pass
else:
    raise AssertionError("text.rstrip should fail lazily")
"#);
}
