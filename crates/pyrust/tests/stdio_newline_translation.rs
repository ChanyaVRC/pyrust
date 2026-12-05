//! Newline translation of the text standard streams (issue #3858).
//!
//! CPython 3.12.3's `create_stdio` gives `sys.stdin`/`sys.stdout`/`sys.stderr`
//! `newline=None` on Windows (`\r\n`, `\r` read as `\n`; `\n` written as
//! `\r\n`) and `newline="\n"` elsewhere (no translation).  Every case compares
//! the *raw* bytes of the child's piped stdout/stderr, with the platform's
//! expectation spelled out, and runs the same command on the interpreter named
//! by `PYRUST_PYTHON` when one is configured.

use std::env;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// `\n` as the platform's default text streams write it.
const NL: &str = if cfg!(windows) { "\r\n" } else { "\n" };

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

fn run(program: &PathBuf, args: &[&str], stdin: &[u8]) -> Output {
    let mut cmd = Command::new(program);
    for key in [
        "PYTHONIOENCODING",
        "PYTHONUNBUFFERED",
        "PYTHONUTF8",
        "PYTHONLEGACYWINDOWSSTDIO",
        "PYTHONWARNINGS",
        "PYTHONSTARTUP",
    ] {
        cmd.env_remove(key);
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn interpreter");
    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(stdin)
        .expect("write stdin");
    child.wait_with_output().expect("wait for interpreter")
}

/// Run `source` with `stdin` on pyrust (and CPython when configured) and
/// require exactly `stdout` / `stderr` bytes and exit status `code`.
fn expect_raw(source: &str, stdin: &[u8], code: i32, stdout: &str, stderr: &str) {
    let mut programs = vec![("pyrust", pyrust_bin())];
    if let Some(python) = env::var_os("PYRUST_PYTHON") {
        programs.push(("CPython", PathBuf::from(python)));
    }
    for (label, program) in programs {
        let output = run(&program, &["-X", "utf8", "-c", source], stdin);
        let context = format!("{label}: {source}");
        assert_eq!(output.status.code(), Some(code), "{context}");
        assert_eq!(
            output.stdout,
            stdout.as_bytes(),
            "{context}\nstdout {:?}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(
            output.stderr,
            stderr.as_bytes(),
            "{context}\nstderr {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn print_and_write_use_the_platform_newline() {
    expect_raw("print('x')", b"", 0, &format!("x{NL}"), "");
    expect_raw(
        "import sys; sys.stdout.write('a\\nb\\n\\n')",
        b"",
        0,
        &format!("a{NL}b{NL}{NL}"),
        "",
    );
    expect_raw(
        "import sys; sys.stderr.write('e\\n'); print('o', file=sys.stderr)",
        b"",
        0,
        "",
        &format!("e{NL}o{NL}"),
    );
    expect_raw(
        "import sys; print('a', 'b', sep='\\n', end='\\n\\n'); sys.stdout.writelines(['c\\n', 'd\\n'])",
        b"",
        0,
        &format!("a{NL}b{NL}{NL}c{NL}d{NL}"),
        "",
    );
}

#[test]
fn stream_attributes_describe_the_platform_default() {
    // `newlines` is only tracked while reading with universal newlines.
    expect_raw(
        "import sys; print(sys.stdout.newlines, sys.stderr.newlines, sys.stdin.newlines)",
        b"",
        0,
        &format!("None None None{NL}"),
        "",
    );
}

#[test]
fn reconfigure_newline_changes_what_is_written() {
    // CPython 3.12.3 writes "\n" untranslated for newline="\n" and "" on
    // every platform, and the given string for "\r" / "\r\n".
    for (newline, written) in [
        ("'\\n'", "\n"),
        ("''", "\n"),
        ("'\\r'", "\r"),
        ("'\\r\\n'", "\r\n"),
    ] {
        expect_raw(
            &format!(
                "import sys; sys.stdout.reconfigure(newline={newline}); print('x'); print('y')"
            ),
            b"",
            0,
            &format!("x{written}y{written}"),
            "",
        );
    }
    // `None` restores the platform default.
    expect_raw(
        "import sys; sys.stdout.reconfigure(newline='\\r'); print('a'); \
         sys.stdout.reconfigure(newline=None); print('b')",
        b"",
        0,
        &format!("a\rb{NL}"),
        "",
    );
    expect_raw(
        "import sys; sys.stderr.reconfigure(newline='\\n'); sys.stderr.write('e\\n')",
        b"",
        0,
        "",
        "e\n",
    );
}

#[test]
fn binary_layer_is_never_translated() {
    expect_raw(
        "import sys; sys.stdout.buffer.write(b'x\\n\\r\\ny\\r\\n'); sys.stdout.buffer.flush()",
        b"",
        0,
        "x\n\r\ny\r\n",
        "",
    );
    expect_raw(
        "import sys; sys.stderr.buffer.write(b'e\\n'); sys.stderr.buffer.flush()",
        b"",
        0,
        "",
        "e\n",
    );
    // Text written first, then flushed, then binary: each layer keeps its own
    // newline rule.
    expect_raw(
        "import sys; print('t'); sys.stdout.flush(); sys.stdout.buffer.write(b'b\\n')",
        b"",
        0,
        &format!("t{NL}b\n"),
        "",
    );
}

#[test]
fn text_stdin_reads_follow_the_platform_default() {
    let input = b"a\r\nb\rc\nd";
    // Windows reads with universal newlines; elsewhere lines split at "\n"
    // only and nothing is translated or recorded.
    let (read, newlines) = if cfg!(windows) {
        ("'a\\nb\\nc\\nd'", "('\\r', '\\n', '\\r\\n')")
    } else {
        ("'a\\r\\nb\\rc\\nd'", "None")
    };
    expect_raw(
        "import sys; data = sys.stdin.read(); print(repr(data)); print(sys.stdin.newlines)",
        input,
        0,
        &format!("{read}{NL}{newlines}{NL}"),
        "",
    );
    let lines = if cfg!(windows) {
        "['a\\n', 'b\\n', 'c\\n', 'd']"
    } else {
        "['a\\r\\n', 'b\\rc\\n', 'd']"
    };
    expect_raw(
        "import sys; print(repr(sys.stdin.readlines()))",
        input,
        0,
        &format!("{lines}{NL}"),
        "",
    );
    // `input()` strips the translated newline on Windows, and only "\n"
    // elsewhere.
    let first = if cfg!(windows) { "'a'" } else { "'a\\r'" };
    expect_raw(
        "print(repr(input()))",
        b"a\r\nrest",
        0,
        &format!("{first}{NL}"),
        "",
    );
}

#[test]
fn stdin_reconfigure_selects_the_read_mode() {
    let input = b"a\r\nb\rc\nd";
    for (newline, read, newlines) in [
        ("None", "'a\\nb\\nc\\nd'", "('\\r', '\\n', '\\r\\n')"),
        ("''", "'a\\r\\nb\\rc\\nd'", "('\\r', '\\n', '\\r\\n')"),
        ("'\\n'", "'a\\r\\nb\\rc\\nd'", "None"),
        ("'\\r'", "'a\\r\\nb\\rc\\nd'", "None"),
        ("'\\r\\n'", "'a\\r\\nb\\rc\\nd'", "None"),
    ] {
        expect_raw(
            &format!(
                "import sys; sys.stdin.reconfigure(newline={newline}); \
                 print(repr(sys.stdin.read())); print(sys.stdin.newlines)"
            ),
            input,
            0,
            &format!("{read}{NL}{newlines}{NL}"),
            "",
        );
    }
}

#[test]
fn stdin_binary_layer_is_never_translated() {
    expect_raw(
        "import sys; print(sys.stdin.buffer.read())",
        b"a\r\nb\n",
        0,
        &format!("b'a\\r\\nb\\n'{NL}"),
        "",
    );
}

#[test]
fn uncaught_exception_report_uses_the_platform_newline() {
    // The last line of the traceback goes through `sys.stderr`.
    let output = run(&pyrust_bin(), &["-c", "raise ValueError('boom')"], b"");
    let expected = format!("ValueError: boom{NL}");
    assert!(
        output.stderr.ends_with(expected.as_bytes()),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    // `SystemExit` with a message prints it to `sys.stderr`.
    expect_raw("raise SystemExit('bye')", b"", 1, "", &format!("bye{NL}"));
}

#[test]
fn text_wrapper_over_a_memory_buffer_uses_os_linesep() {
    // A user-made wrapper has the same default on every platform's behalf:
    // `os.linesep` for `newline=None`.
    expect_raw(
        "import io, os; b = io.BytesIO(); t = io.TextIOWrapper(b, encoding='utf-8'); \
         t.write('x\\ny\\n'); t.flush(); \
         print(b.getvalue() == ('x\\ny\\n'.replace('\\n', os.linesep)).encode())",
        b"",
        0,
        &format!("True{NL}"),
        "",
    );
    // `StringIO` never translates on write: its default is `newline="\n"`.
    expect_raw(
        "import io; s = io.StringIO(); s.write('x\\ny\\n'); print(repr(s.getvalue()))",
        b"",
        0,
        &format!("'x\\ny\\n'{NL}"),
        "",
    );
}
