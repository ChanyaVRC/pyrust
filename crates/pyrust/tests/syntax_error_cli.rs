//! Top-level CLI syntax errors (scripts, `-c`, and piped stdin) must be
//! rendered with CPython 3.12's `File "...", line N`, source line, caret
//! indicator, and `SyntaxError`/`IndentationError`/`TabError` message.
//! Regression coverage for issues #2855 and #4046.

use std::env;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn normalize_newlines(bytes: &[u8]) -> String {
    // Windows' default `sys.stderr` writes `\r\n` (#3858).
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn run_script_stderr(source: &str) -> (String, String) {
    let mut path = env::temp_dir();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    path.push(format!(
        "pyrust_syntax_error_{}_{}.py",
        std::process::id(),
        n
    ));
    std::fs::write(&path, source).expect("write temporary script");

    let output = Command::new(pyrust_bin())
        .arg(&path)
        .output()
        .expect("run pyrust");
    let path_str = path.to_string_lossy().into_owned();
    let _ = std::fs::remove_file(&path);

    assert!(!output.status.success(), "invalid source unexpectedly ran");
    (path_str, normalize_newlines(&output.stderr))
}

fn assert_file_syntax_error(
    source: &str,
    lineno: usize,
    source_line: &str,
    caret_line: Option<&str>,
    exc_line: &str,
) {
    let (path, stderr) = run_script_stderr(source);
    let mut expected = format!("  File \"{path}\", line {lineno}\n    {source_line}\n");
    if let Some(caret) = caret_line {
        expected.push_str("    ");
        expected.push_str(caret);
        expected.push('\n');
    }
    expected.push_str(exc_line);
    expected.push('\n');
    assert_eq!(stderr, expected);
}

fn run_command_stderr(cmd: &str) -> String {
    let output = Command::new(pyrust_bin())
        .args(["-c", cmd])
        .output()
        .expect("run pyrust -c");
    assert!(!output.status.success(), "invalid -c unexpectedly ran");
    normalize_newlines(&output.stderr)
}

fn run_stdin_stderr(input: &str) -> String {
    let mut child = Command::new(pyrust_bin())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pyrust stdin");
    child
        .stdin
        .take()
        .expect("stdin piped")
        .write_all(input.as_bytes())
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait for pyrust stdin");
    assert!(!output.status.success(), "invalid stdin unexpectedly ran");
    normalize_newlines(&output.stderr)
}

#[test]
fn repeated_keyword_is_a_syntax_error() {
    assert_file_syntax_error(
        "f(a=1, a=2)\n",
        1,
        "f(a=1, a=2)",
        Some("       ^^^"),
        "SyntaxError: keyword argument repeated: a",
    );
}

#[test]
fn duplicate_parameter_is_a_syntax_error() {
    assert_file_syntax_error(
        "def g(x, x): pass\n",
        1,
        "def g(x, x): pass",
        Some("         ^"),
        "SyntaxError: duplicate argument 'x' in function definition",
    );
}

#[test]
fn unclosed_parenthesis_uses_cpython_message() {
    assert_file_syntax_error(
        "x = (1 +\n",
        1,
        "x = (1 +",
        Some("    ^"),
        "SyntaxError: '(' was never closed",
    );
}

#[test]
fn unclosed_parenthesis_after_complete_expression_uses_cpython_message() {
    assert_file_syntax_error(
        "x = (1\n",
        1,
        "x = (1",
        Some("    ^"),
        "SyntaxError: '(' was never closed",
    );
}

#[test]
fn unclosed_bracket_uses_cpython_message() {
    assert_file_syntax_error(
        "x = [1 +\n",
        1,
        "x = [1 +",
        Some("    ^"),
        "SyntaxError: '[' was never closed",
    );
}

#[test]
fn unclosed_brace_uses_cpython_message() {
    assert_file_syntax_error(
        "x = {1 +\n",
        1,
        "x = {1 +",
        Some("    ^"),
        "SyntaxError: '{' was never closed",
    );
}

#[test]
fn assignment_to_literal_uses_cpython_message() {
    assert_file_syntax_error(
        "1 = 2\n",
        1,
        "1 = 2",
        Some("^"),
        "SyntaxError: cannot assign to literal here. Maybe you meant '==' instead of '='?",
    );
}

#[test]
fn invalid_starred_expression_uses_cpython_message() {
    assert_file_syntax_error(
        "x = *a\n",
        1,
        "x = *a",
        Some("    ^^"),
        "SyntaxError: can't use starred expression here",
    );
}

#[test]
fn compiler_syntax_error_remains_a_syntax_error() {
    assert_file_syntax_error(
        "return 5\n",
        1,
        "return 5",
        Some("^^^^^^^^"),
        "SyntaxError: 'return' outside function",
    );
}

#[test]
fn multiline_script_syntax_error_prints_file_line_and_caret() {
    assert_file_syntax_error(
        "def f():\n    return x +\n",
        2,
        "return x +",
        Some("          ^"),
        "SyntaxError: invalid syntax",
    );
}

#[test]
fn script_indentation_error_underlines_single_char() {
    assert_file_syntax_error(
        "if True:\npass\n",
        2,
        "pass",
        Some("^"),
        "IndentationError: expected an indented block after 'if' statement on line 1",
    );
}

#[test]
fn script_unindent_mismatch_prints_file_line_and_caret() {
    assert_file_syntax_error(
        "if True:\n    x = 1\n  y = 2\n",
        3,
        "y = 2",
        Some("     ^"),
        "IndentationError: unindent does not match any outer indentation level",
    );
}

#[test]
fn script_tab_error_omits_caret_matching_cpython() {
    assert_file_syntax_error(
        "if True:\n\tpass\n \tpass\n",
        3,
        "pass",
        None,
        "TabError: inconsistent use of tabs and spaces in indentation",
    );
}

#[test]
fn dash_c_syntax_errors_match_cpython_display() {
    assert_eq!(
        run_command_stderr("x ="),
        "  File \"<string>\", line 1\n    x =\n       ^\nSyntaxError: invalid syntax\n"
    );
    assert_eq!(
        run_command_stderr("if x"),
        "  File \"<string>\", line 1\n    if x\n        ^\nSyntaxError: expected ':'\n"
    );
    assert_eq!(
        run_command_stderr("\"abc"),
        "  File \"<string>\", line 1\n    \"abc\n    ^\nSyntaxError: unterminated string literal (detected at line 1)\n"
    );
    assert_eq!(
        run_command_stderr("return 5"),
        "  File \"<string>\", line 1\nSyntaxError: 'return' outside function\n"
    );
    assert_eq!(
        run_command_stderr("if True:\npass"),
        "  File \"<string>\", line 2\n    pass\n    ^\nIndentationError: expected an indented block after 'if' statement on line 1\n"
    );
    assert_eq!(
        run_command_stderr("if True:\n\tpass\n \tpass\n"),
        "  File \"<string>\", line 3\n    pass\nTabError: inconsistent use of tabs and spaces in indentation\n"
    );
}

#[test]
fn piped_stdin_syntax_errors_match_cpython_display() {
    assert_eq!(
        run_stdin_stderr("x =\n"),
        "  File \"<stdin>\", line 1\n    x =\n       ^\nSyntaxError: invalid syntax\n"
    );
    assert_eq!(
        run_stdin_stderr("return 5\n"),
        "  File \"<stdin>\", line 1\nSyntaxError: 'return' outside function\n"
    );
}
