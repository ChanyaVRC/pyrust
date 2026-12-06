//! Non-terminal stdin and the interactive loop (`-i`, `PYTHONSTARTUP`,
//! `sys.ps1` / `sys.ps2`), issue #3889 (U24).
//!
//! Every expectation here was observed on CPython 3.12.3 with the same
//! arguments, environment and piped stdin:
//!
//! * stdin that is not a terminal and no `-i`: run as a plain script named
//!   `<stdin>` — no banner, no prompts, no expression echo, `PYTHONSTARTUP`
//!   and `PYTHONINSPECT` ignored;
//! * `-i`: the interactive loop even on a pipe — prompts (`sys.ps1` /
//!   `sys.ps2`) and the banner go to **stderr**, results to stdout, and
//!   `PYTHONSTARTUP` runs only when no script, `-c` or `-m` was given.
//!
//! No browser/GUI module is ever started by these probes.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BANNER_PREFIX: &str = "Python 3.12.3 (";
const COPYRIGHT_LINE: &str =
    "Type \"help\", \"copyright\", \"credits\" or \"license\" for more information.\n";

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn lines(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn run_with_env(args: &[&str], stdin: &str, envs: &[(&str, &OsStr)]) -> Run {
    let mut command = Command::new(pyrust_bin());
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Start from a clean interpreter environment, whatever the host exports.
    for (key, _) in env::vars_os() {
        if key.to_string_lossy().starts_with("PYTHON") {
            command.env_remove(key);
        }
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn pyrust");
    {
        let mut pipe = child.stdin.take().expect("stdin pipe");
        // A child that exits early (`exit(3)`) may close the pipe first.
        let _ = pipe.write_all(stdin.as_bytes());
    }
    let Output {
        status,
        stdout,
        stderr,
    } = child.wait_with_output().expect("wait for pyrust");
    Run {
        code: status.code(),
        stdout: lines(&stdout),
        stderr: lines(&stderr),
    }
}

fn run(args: &[&str], stdin: &str) -> Run {
    run_with_env(args, stdin, &[])
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = env::temp_dir().join(format!(
            "pyrust_repl_stdin_{label}_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        TempDir(dir)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).expect("write temp file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn banner_then(rest: &str) -> String {
    format!("<banner>{rest}")
}

/// Replace the version banner (two lines) with a marker so the prompts that
/// follow can be compared exactly.
fn mask_banner(stderr: &str) -> String {
    let Some(rest) = stderr.strip_prefix(BANNER_PREFIX) else {
        return stderr.to_string();
    };
    let (_, after_first_line) = rest.split_once('\n').expect("banner first line");
    match after_first_line.strip_prefix(COPYRIGHT_LINE) {
        Some(prompts) => banner_then(prompts),
        None => banner_then(&format!("<no-copyright-line>{after_first_line}")),
    }
}

// ── stdin that is not a terminal: a plain script ─────────────────────────────

#[test]
fn piped_stdin_runs_silently_as_a_script() {
    let out = run(
        &[],
        "print(1)\nimport sys\nprint(hasattr(sys, 'ps1'), hasattr(sys, 'ps2'), sys.flags.interactive, sys.flags.inspect)\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "1\nFalse False 0 0\n");
    assert_eq!(out.stderr, "", "no banner and no prompts on a pipe");
}

#[test]
fn piped_stdin_does_not_echo_expression_values() {
    let out = run(&[], "1 + 1\nx = 3\nx\n'text'\n");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "");
}

#[test]
fn piped_stdin_is_named_stdin_with_empty_argv0() {
    let out = run(
        &[],
        "import sys\nprint(sys.argv, __file__, repr(sys.path[0]), __name__)\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "[''] <stdin> '' __main__\n");
}

#[test]
fn piped_stdin_error_prints_traceback_and_exits_1() {
    let out = run(&[], "print(1)\n1/0\nprint(2)\n");
    assert_eq!(out.code, Some(1));
    assert_eq!(out.stdout, "1\n");
    assert!(
        out.stderr.starts_with(
            "Traceback (most recent call last):\n  File \"<stdin>\", line 2, in <module>\n"
        ),
        "got stderr:\n{}",
        out.stderr
    );
    assert!(
        out.stderr
            .ends_with("ZeroDivisionError: division by zero\n"),
        "got stderr:\n{}",
        out.stderr
    );
    assert!(
        !out.stderr.contains(">>>"),
        "no prompts on a pipe:\n{}",
        out.stderr
    );
}

#[test]
fn piped_stdin_ignores_pythonstartup_and_pythoninspect() {
    let dir = TempDir::new("ignored");
    let startup = dir.write("startup.py", "print('STARTUP ran')\n");
    let out = run_with_env(
        &[],
        "print(1)\n",
        &[
            ("PYTHONSTARTUP", startup.as_os_str()),
            ("PYTHONINSPECT", OsStr::new("1")),
        ],
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "1\n");
    assert_eq!(out.stderr, "");
}

#[test]
fn pythoninspect_without_a_terminal_does_not_enter_the_loop() {
    // `-c` finishes; PYTHONINSPECT needs an interactive stdin (a terminal or
    // `-i`) before CPython enters the loop, so the piped line is never read.
    let out = run_with_env(
        &["-c", "x = 1"],
        "print(x)\n",
        &[("PYTHONINSPECT", OsStr::new("1"))],
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "");
}

#[test]
fn quiet_flag_changes_nothing_for_a_piped_script() {
    let out = run(&["-q"], "print(1)\n");
    assert_eq!(out.stdout, "1\n");
    assert_eq!(out.stderr, "");
}

#[test]
fn dash_runs_piped_stdin_as_a_script_too() {
    let out = run(&["-"], "print(1)\n1 + 1\n");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "1\n");
    assert_eq!(out.stderr, "");
}

// ── -i with piped stdin: the interactive loop ────────────────────────────────

#[test]
fn inspect_flag_on_a_pipe_prints_banner_and_prompts_to_stderr() {
    let out = run(
        &["-i"],
        "print(1)\n1+1\nimport sys\nprint(sys.ps1, sys.ps2)\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    // The banner goes to stderr, never stdout; so do all five prompts
    // (four lines plus the final EOF) and the newline written at EOF.
    assert_eq!(out.stdout, "1\n2\n>>>  ... \n");
    assert_eq!(mask_banner(&out.stderr), "<banner>>>> >>> >>> >>> >>> \n");
    assert!(out.stderr.starts_with(BANNER_PREFIX), "{}", out.stderr);
}

#[test]
fn quiet_suppresses_the_interactive_banner_only() {
    let out = run(&["-i", "-q"], "print(1)\n1+1\n");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "1\n2\n");
    assert_eq!(out.stderr, ">>> >>> >>> \n");
}

#[test]
fn no_site_drops_the_copyright_line_of_the_banner() {
    let out = run(&["-i", "-S"], "");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(
        mask_banner(&out.stderr),
        "<banner><no-copyright-line>>>> \n"
    );
}

#[test]
fn empty_input_prompts_once_and_ends_with_a_newline() {
    let out = run(&["-i", "-q"], "");
    assert_eq!(out.code, Some(0));
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, ">>> \n");
}

#[test]
fn dash_with_inspect_is_interactive_with_argv_dash() {
    let out = run(
        &["-i", "-q", "-", "a"],
        "import sys\nprint(sys.argv, '__file__' in globals())\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "['-', 'a'] False\n");
    assert_eq!(out.stderr, ">>> >>> >>> \n");
}

#[test]
fn interactive_session_has_empty_argv0_and_no_file() {
    let out = run(
        &["-i", "-q"],
        "import sys\nprint(sys.argv, '__file__' in globals(), repr(sys.path[0]))\n",
    );
    assert_eq!(out.stdout, "[''] False ''\n");
}

#[test]
fn interactive_loop_echoes_expression_values_and_sets_underscore() {
    let out = run(
        &["-i", "-q"],
        "None\n'a'\n_\n5\n_\nimport sys\nsys.displayhook = lambda v: print('DH', v)\n6\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "'a'\n'a'\n5\n5\nDH 6\n");
    assert_eq!(out.stderr, ">>> >>> >>> >>> >>> >>> >>> >>> >>> \n");
}

#[test]
fn block_statements_wait_for_an_empty_line_with_the_ps2_prompt() {
    let out = run(
        &["-i", "-q"],
        "for i in range(2):\n    print(i)\n\nx = 1\nx\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "0\n1\n1\n");
    assert_eq!(out.stderr, ">>> ... ... >>> >>> >>> \n");
}

#[test]
fn clauses_join_the_open_block() {
    let out = run(
        &["-i", "-q"],
        "if 0:\n    print(1)\nelse:\n    print(2)\n\n",
    );
    assert_eq!(out.stdout, "2\n");
    assert_eq!(out.stderr, ">>> ... ... ... ... >>> \n");
}

#[test]
fn block_cut_off_by_eof_still_runs() {
    let out = run(&["-i", "-q"], "for i in range(2):\n    print(i)\n");
    assert_eq!(out.stdout, "0\n1\n");
    assert_eq!(out.stderr, ">>> ... ... \n>>> \n");
}

#[test]
fn last_line_without_newline_asks_for_more_input_first() {
    let out = run(&["-i", "-q"], "print(1)");
    assert_eq!(out.stdout, "1\n");
    assert_eq!(out.stderr, ">>> ... \n>>> \n");
}

#[test]
fn open_brackets_strings_and_backslashes_continue_with_ps2() {
    let out = run(
        &["-i", "-q"],
        "x = (1,\n 2)\nx\ny = '''a\nb'''\ny\nz = 1 + \\\n 2\nz\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "(1, 2)\n'a\\nb'\n3\n");
    assert_eq!(out.stderr, ">>> ... >>> >>> ... >>> >>> ... >>> >>> \n");
}

#[test]
fn comments_and_blank_lines_only_reprompt() {
    let out = run(&["-i", "-q"], "# comment\nprint(1)\n\n\n1\n");
    assert_eq!(out.stdout, "1\n1\n");
    assert_eq!(out.stderr, ">>> >>> >>> >>> >>> >>> \n");
}

#[test]
fn prompts_follow_sys_ps1_and_sys_ps2_as_they_change() {
    let out = run(
        &["-i", "-q"],
        "import sys\nsys.ps1='P> '\nsys.ps2='C> '\nif 1:\n    pass\n\n1\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "1\n");
    assert_eq!(out.stderr, ">>> >>> P> P> C> C> P> P> \n");
}

#[test]
fn prompts_use_str_of_non_string_prompt_objects() {
    let out = run(
        &["-i", "-q"],
        "import sys\nclass P:\n    n = 0\n    def __str__(self):\n        P.n += 1\n        return f'[{P.n}]> '\n\nsys.ps1 = P()\n1\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert!(
        out.stderr.contains("[1]> ") && out.stderr.contains("[2]> "),
        "got stderr:\n{}",
        out.stderr
    );
}

#[test]
fn errors_print_a_stdin_traceback_and_the_loop_continues() {
    let out = run(&["-i", "-q"], "1/0\nprint(2)\n");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "2\n");
    assert_eq!(
        out.stderr,
        ">>> Traceback (most recent call last):\n  File \"<stdin>\", line 1, in <module>\nZeroDivisionError: division by zero\n>>> >>> \n"
    );
}

#[test]
fn function_traceback_names_both_frames() {
    let out = run(&["-i", "-q"], "def f():\n    1/0\n\nf()\n");
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        ">>> ... ... >>> Traceback (most recent call last):\n  File \"<stdin>\", line 1, in <module>\n  File \"<stdin>\", line 2, in f\nZeroDivisionError: division by zero\n>>> \n"
    );
}

#[test]
fn syntax_errors_report_and_the_loop_continues() {
    let out = run(&["-i", "-q"], "x = = 1\nprint(2)\n");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "2\n");
    assert!(
        out.stderr.contains("SyntaxError:"),
        "got stderr:\n{}",
        out.stderr
    );
    assert!(out.stderr.starts_with(">>> "), "{}", out.stderr);
    assert!(out.stderr.ends_with(">>> >>> \n"), "{}", out.stderr);
}

#[test]
fn unicode_and_crlf_lines_are_read_cleanly() {
    let out = run(&["-i", "-q"], "print('é')\r\n'é'\r\nx = 1\r\nx\r\n");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "é\n'é'\n1\n");
    assert_eq!(out.stderr, ">>> >>> >>> >>> >>> \n");
}

#[test]
fn quit_name_is_an_expression_not_a_command() {
    // CPython 3.12 shows the hint instead of leaving the loop; EOF ends it.
    let out = run(&["-i", "-q"], "quit\n");
    assert_eq!(out.code, Some(0));
    assert!(
        out.stdout.starts_with("Use quit() or "),
        "got stdout:\n{}",
        out.stdout
    );
    assert_eq!(out.stderr, ">>> >>> \n");
}

#[test]
fn exit_calls_end_the_loop_with_their_status() {
    let out = run(&["-i", "-q"], "print(1)\nexit()\nprint(2)\n");
    assert_eq!(out.code, Some(0));
    assert_eq!(out.stdout, "1\n");
    assert_eq!(out.stderr, ">>> >>> ", "no EOF newline after exit()");

    let out = run(&["-i", "-q"], "exit(3)\nprint(2)\n");
    assert_eq!(out.code, Some(3));
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, ">>> ");

    let out = run(&["-i", "-q"], "raise SystemExit(4)\nprint(2)\n");
    assert_eq!(out.code, Some(4));
    assert_eq!(out.stderr, ">>> ");

    let out = run(&["-i", "-q"], "import sys\nsys.exit()\nprint(2)\n");
    assert_eq!(out.code, Some(0));
    assert_eq!(out.stderr, ">>> >>> ");

    let out = run(&["-i", "-q"], "raise SystemExit('boom')\n");
    assert_eq!(out.code, Some(1));
    assert_eq!(out.stderr, ">>> boom\n");
}

#[test]
fn atexit_callbacks_run_when_the_loop_ends() {
    let out = run(
        &["-i", "-q"],
        "import atexit\n_ = atexit.register(print, 'bye')\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "bye\n");
    assert_eq!(out.stderr, ">>> >>> >>> \n");
}

// ── -i after a command, script or module ─────────────────────────────────────

#[test]
fn inspect_after_command_has_no_banner_and_keeps_globals() {
    let out = run(
        &["-i", "-c", "x = 42"],
        "print(x)\nx\nimport sys\nprint(sys.ps1)\n",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "42\n42\n>>> \n");
    assert_eq!(out.stderr, ">>> >>> >>> >>> >>> \n");
}

#[test]
fn inspect_after_command_with_quiet_is_unchanged() {
    let out = run(&["-i", "-q", "-c", "x = 42"], "x\n");
    assert_eq!(out.stdout, "42\n");
    assert_eq!(out.stderr, ">>> >>> \n");
}

#[test]
fn inspect_after_command_exposes_flags_and_argv() {
    let out = run(
        &[
            "-i",
            "-q",
            "-c",
            "import sys; print(sys.flags.inspect, sys.flags.interactive, sys.argv)",
            "x",
        ],
        "",
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "1 1 ['-c', 'x']\n");
    assert_eq!(out.stderr, ">>> \n");
}

#[test]
fn inspect_after_failing_command_reports_then_enters_the_loop() {
    let out = run(&["-i", "-c", "1/0"], "print('after')\n");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "after\n");
    assert!(
        out.stderr.starts_with(
            "Traceback (most recent call last):\n  File \"<string>\", line 1, in <module>\n"
        ),
        "got stderr:\n{}",
        out.stderr
    );
    assert!(
        out.stderr
            .ends_with("ZeroDivisionError: division by zero\n>>> >>> \n"),
        "got stderr:\n{}",
        out.stderr
    );
}

#[test]
fn inspect_defers_system_exit_from_the_command_into_the_loop() {
    let out = run(&["-i", "-c", "raise SystemExit(5)"], "print('after')\n");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "after\n");
    assert!(
        out.stderr.contains("SystemExit: 5\n>>> >>> \n"),
        "got stderr:\n{}",
        out.stderr
    );
}

#[test]
fn system_exit_inside_the_loop_after_a_command_still_exits() {
    let out = run(&["-i", "-c", "pass"], "import sys\nsys.exit(6)\n");
    assert_eq!(out.code, Some(6));
    assert_eq!(out.stderr, ">>> >>> ");
}

#[test]
fn inspect_after_script_runs_it_first_without_banner() {
    let dir = TempDir::new("script");
    let script = dir.write("s.py", "print('script ran')\nz = 5\n");
    let out = run(&["-i", script.to_str().unwrap()], "print(z)\nz\n");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "script ran\n5\n5\n");
    assert_eq!(out.stderr, ">>> >>> >>> \n");
}

#[test]
fn pythoninspect_with_inspect_flag_behaves_like_inspect_flag() {
    let out = run_with_env(
        &["-i", "-q", "-c", "x = 1"],
        "x\n",
        &[("PYTHONINSPECT", OsStr::new("1"))],
    );
    assert_eq!(out.stdout, "1\n");
    assert_eq!(out.stderr, ">>> >>> \n");
}

// ── PYTHONSTARTUP ────────────────────────────────────────────────────────────

const STARTUP: &str = "import sys\nprint('STARTUP ran', hasattr(sys, 'ps1'))\nsv = 7\n";

#[test]
fn startup_file_runs_before_the_first_prompt_in_main() {
    let dir = TempDir::new("startup");
    let startup = dir.write("st.py", STARTUP);
    let out = run_with_env(
        &["-i"],
        "print(sv)\n",
        &[("PYTHONSTARTUP", startup.as_os_str())],
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    // `sys.ps1` is not bound yet while the startup file runs.
    assert_eq!(out.stdout, "STARTUP ran False\n7\n");
    assert_eq!(mask_banner(&out.stderr), "<banner>>>> >>> \n");
}

#[test]
fn startup_file_runs_with_quiet_and_without_a_banner() {
    let dir = TempDir::new("startup_q");
    let startup = dir.write("st.py", STARTUP);
    let out = run_with_env(
        &["-i", "-q"],
        "print(sv)\n",
        &[("PYTHONSTARTUP", startup.as_os_str())],
    );
    assert_eq!(out.stdout, "STARTUP ran False\n7\n");
    assert_eq!(out.stderr, ">>> >>> \n");
}

#[test]
fn startup_file_is_ignored_by_dash_e_and_dash_capital_i() {
    let dir = TempDir::new("startup_ignored");
    let startup = dir.write("st.py", STARTUP);
    for flag in ["-E", "-I"] {
        let out = run_with_env(
            &["-i", "-q", flag],
            "print(1)\nprint('sv' in globals())\n",
            &[("PYTHONSTARTUP", startup.as_os_str())],
        );
        assert_eq!(out.code, Some(0), "{flag}: {}", out.stderr);
        assert_eq!(out.stdout, "1\nFalse\n", "{flag}");
        assert_eq!(out.stderr, ">>> >>> >>> \n", "{flag}");
    }
}

#[test]
fn empty_pythonstartup_is_ignored() {
    let out = run_with_env(
        &["-i", "-q"],
        "print(1)\n",
        &[("PYTHONSTARTUP", OsStr::new(""))],
    );
    assert_eq!(out.stdout, "1\n");
    assert_eq!(out.stderr, ">>> >>> \n");
}

#[test]
fn startup_file_does_not_run_for_command_script_or_module_with_inspect() {
    let dir = TempDir::new("startup_scripts");
    let startup = dir.write("st.py", STARTUP);
    let script = dir.write("s.py", "print('script ran')\nz = 5\n");
    let env = [("PYTHONSTARTUP", startup.as_os_str())];

    let out = run_with_env(&["-i", "-c", "pass"], "print('sv' in globals())\n", &env);
    assert_eq!(out.stdout, "False\n");
    assert_eq!(out.stderr, ">>> >>> \n");

    let out = run_with_env(&["-i", script.to_str().unwrap()], "print(z)\n", &env);
    assert_eq!(out.stdout, "script ran\n5\n");
    assert_eq!(out.stderr, ">>> >>> \n");
}

#[test]
fn startup_file_runs_for_dash_with_inspect() {
    let dir = TempDir::new("startup_dash");
    let startup = dir.write("st.py", STARTUP);
    let out = run_with_env(
        &["-i", "-q", "-"],
        "print(1)\n",
        &[("PYTHONSTARTUP", startup.as_os_str())],
    );
    assert_eq!(out.stdout, "STARTUP ran False\n1\n");
    assert_eq!(out.stderr, ">>> >>> \n");
}

#[test]
fn startup_file_sees_file_and_main_and_leaves_no_file_behind() {
    let dir = TempDir::new("startup_file");
    let startup = dir.write(
        "sf.py",
        "print(__file__ == %FILE%, __name__)\n\ndef sf():\n    return 3\n",
    );
    let text = fs::read_to_string(&startup)
        .unwrap()
        .replace("%FILE%", &format!("{:?}", startup.to_str().unwrap()));
    fs::write(&startup, text).unwrap();
    let out = run_with_env(
        &["-i", "-q"],
        "print(sf())\nprint('__file__' in globals())\n",
        &[("PYTHONSTARTUP", startup.as_os_str())],
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "True __main__\n3\nFalse\n");
    assert_eq!(out.stderr, ">>> >>> >>> \n");
}

#[test]
fn startup_file_does_not_echo_expression_statements() {
    let dir = TempDir::new("startup_expr");
    let startup = dir.write("st.py", "1 + 1\n'text'\n");
    let out = run_with_env(&["-i", "-q"], "", &[("PYTHONSTARTUP", startup.as_os_str())]);
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, ">>> \n");
}

#[test]
fn startup_file_may_replace_the_prompts() {
    let dir = TempDir::new("startup_ps");
    let startup = dir.write("st.py", "import sys\nsys.ps1 = 'S> '\nsys.ps2 = 'T> '\n");
    let out = run_with_env(
        &["-i", "-q"],
        "1\n",
        &[("PYTHONSTARTUP", startup.as_os_str())],
    );
    assert_eq!(out.stdout, "1\n");
    assert_eq!(out.stderr, "S> S> \n");
}

#[test]
fn startup_atexit_handlers_stay_registered_until_exit() {
    let dir = TempDir::new("startup_atexit");
    let startup = dir.write(
        "st.py",
        "import atexit\natexit.register(print, 'from startup')\n",
    );
    let out = run_with_env(
        &["-i", "-q"],
        "print('in loop')\n",
        &[("PYTHONSTARTUP", startup.as_os_str())],
    );
    assert_eq!(out.stdout, "in loop\nfrom startup\n");
}

#[test]
fn missing_startup_file_is_reported_and_the_loop_still_starts() {
    let dir = TempDir::new("startup_missing");
    let missing = dir.0.join("nonexistent.py");
    let out = run_with_env(
        &["-i", "-q"],
        "print(1)\n",
        &[("PYTHONSTARTUP", missing.as_os_str())],
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "1\n");
    let path = missing.to_str().unwrap().replace('\\', "\\\\");
    assert_eq!(
        out.stderr,
        format!(
            "Could not open PYTHONSTARTUP\nFileNotFoundError: [Errno 2] No such file or directory: '{path}'\n>>> >>> \n"
        )
    );
}

#[test]
fn failing_startup_file_prints_its_traceback_and_continues() {
    let dir = TempDir::new("startup_error");
    let bad = dir.write("bad.py", "1/0\n");
    let out = run_with_env(
        &["-i", "-q"],
        "print(1)\n",
        &[("PYTHONSTARTUP", bad.as_os_str())],
    );
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "1\n");
    assert!(
        out.stderr
            .starts_with("Traceback (most recent call last):\n  File \""),
        "got stderr:\n{}",
        out.stderr
    );
    assert!(
        out.stderr.contains("line 1, in <module>")
            && out
                .stderr
                .ends_with("ZeroDivisionError: division by zero\n>>> >>> \n"),
        "got stderr:\n{}",
        out.stderr
    );
}

#[test]
fn startup_system_exit_ends_the_process_before_any_prompt() {
    let dir = TempDir::new("startup_exit");
    let startup = dir.write("sx.py", "raise SystemExit(9)\n");
    let out = run_with_env(
        &["-i", "-q"],
        "print(1)\n",
        &[("PYTHONSTARTUP", startup.as_os_str())],
    );
    assert_eq!(out.code, Some(9));
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "");
}
