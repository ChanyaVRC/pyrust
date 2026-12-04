//! Uncaught top-level exceptions are reported through `sys.excepthook`
//! (CPython 3.12 `PyErr_PrintEx`).  Regression coverage for issue #3836.
//!
//! Expected outputs were verified against CPython 3.12.3.

use std::env;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Run {
    stdout: String,
    stderr: String,
    code: i32,
}

impl Run {
    fn from_output(output: Output) -> Self {
        Run {
            stdout: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
            stderr: String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n"),
            code: output.status.code().expect("process exit code"),
        }
    }
}

/// Run `source` as a script file; returns the script path with the result so
/// stderr traceback `File` lines can be matched.
fn run_script(source: &str) -> (Run, String) {
    let mut path = env::temp_dir();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    path.push(format!("pyrust_excepthook_{}_{}.py", std::process::id(), n));
    std::fs::write(&path, source).expect("write temporary script");
    let output = Command::new(pyrust_bin())
        .arg(&path)
        .output()
        .expect("run pyrust");
    let shown = path.to_string_lossy().into_owned();
    let _ = std::fs::remove_file(&path);
    (Run::from_output(output), shown)
}

fn run_command(source: &str) -> Run {
    Run::from_output(
        Command::new(pyrust_bin())
            .args(["-c", source])
            .output()
            .expect("run pyrust"),
    )
}

fn run_stdin(source: &str) -> Run {
    use std::io::Write as _;
    let mut child = Command::new(pyrust_bin())
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pyrust");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(source.as_bytes())
        .expect("write stdin");
    Run::from_output(child.wait_with_output().expect("wait for pyrust"))
}

#[test]
fn custom_hook_receives_type_value_and_traceback() {
    let (run, _) = run_script(
        r#"import sys
def my_hook(exc_type, exc_value, exc_tb):
    print("HOOK", exc_type.__name__, exc_value, exc_tb is not None,
          type(exc_tb).__name__, isinstance(exc_value, exc_type),
          exc_value.__traceback__ is exc_tb)
sys.excepthook = my_hook
raise KeyError("boom")
"#,
    );
    assert_eq!(
        run.stdout,
        "HOOK KeyError 'boom' True traceback True True\n"
    );
    assert_eq!(run.stderr, "", "no default traceback once a hook ran");
    assert_eq!(run.code, 1);
}

#[test]
fn hook_traceback_lists_frames_outermost_first() {
    let (run, _) = run_script(
        r#"import sys
def hook(t, v, tb):
    node = tb
    while node:
        print(node.tb_frame.f_code.co_name, node.tb_lineno)
        node = node.tb_next
sys.excepthook = hook
def inner():
    raise ValueError("x")
def outer():
    inner()
outer()
"#,
    );
    assert_eq!(run.stdout, "<module> 12\nouter 11\ninner 9\n");
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, 1);
}

#[test]
fn hook_module_frame_exposes_module_globals() {
    let (run, _) = run_script(
        r#"import sys
marker = 42
def hook(t, v, tb):
    print(tb.tb_frame.f_globals["marker"], tb.tb_frame.f_globals is globals())
sys.excepthook = hook
raise RuntimeError
"#,
    );
    assert_eq!(run.stdout, "42 True\n");
    assert_eq!(run.code, 1);
}

#[test]
fn hook_sees_last_exc_variables() {
    let (run, _) = run_script(
        r#"import sys
def hook(t, v, tb):
    print(sys.last_type is t, sys.last_value is v, sys.last_exc is v,
          sys.last_traceback is tb)
sys.excepthook = hook
raise KeyError("x")
"#,
    );
    assert_eq!(run.stdout, "True True True True\n");
}

#[test]
fn default_hook_still_publishes_last_exc_variables() {
    let (run, _) = run_script(
        r#"import sys, atexit
atexit.register(lambda: print("atexit", sys.last_type.__name__,
                              repr(sys.last_value),
                              sys.last_traceback is not None,
                              sys.last_exc is sys.last_value))
raise KeyError("x")
"#,
    );
    assert_eq!(run.stdout, "atexit KeyError KeyError('x') True True\n");
    assert!(
        run.stderr.contains("KeyError: 'x'"),
        "stderr: {}",
        run.stderr
    );
    assert_eq!(run.code, 1);
}

#[test]
fn hook_receives_chained_exception_with_cause() {
    let (run, _) = run_script(
        r#"import sys
def hook(t, v, tb):
    print(t.__name__, repr(v), repr(v.__cause__), tb is not None)
sys.excepthook = hook
try:
    raise KeyError("first")
except KeyError as e:
    raise ValueError("second") from e
"#,
    );
    assert_eq!(
        run.stdout,
        "ValueError ValueError('second') KeyError('first') True\n"
    );
    assert_eq!(run.code, 1);
}

#[test]
fn hook_receives_base_exception_subclass_and_group() {
    let (run, _) = run_script(
        r#"import sys
def hook(t, v, tb):
    print(t.__name__, tb is not None)
sys.excepthook = hook
class Custom(BaseException):
    pass
raise Custom("x")
"#,
    );
    assert_eq!(run.stdout, "Custom True\n");
    assert_eq!(run.code, 1);

    let (run, _) = run_script(
        r#"import sys
def hook(t, v, tb):
    print(t.__name__, [type(e).__name__ for e in v.exceptions])
sys.excepthook = hook
raise ExceptionGroup("g", [ValueError(1), KeyError(2)])
"#,
    );
    assert_eq!(run.stdout, "ExceptionGroup ['ValueError', 'KeyError']\n");
    assert_eq!(run.code, 1);
}

#[test]
fn hook_receives_syntax_error_from_exec() {
    let (run, _) = run_script(
        r#"import sys
def hook(t, v, tb):
    print(t.__name__, v.lineno, tb is not None)
sys.excepthook = hook
exec("def:")
"#,
    );
    assert_eq!(run.stdout, "SyntaxError 1 True\n");
    assert_eq!(run.code, 1);
}

#[test]
fn hook_runs_in_command_mode() {
    let run = run_command(
        "import sys\n\
         sys.excepthook = lambda t, v, tb: print('HOOK', t.__name__, v)\n\
         raise KeyError('boom')\n",
    );
    assert_eq!(run.stdout, "HOOK KeyError 'boom'\n");
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, 1);
}

#[test]
fn hook_runs_for_stdin_script() {
    let run = run_stdin(
        "import sys\n\
         sys.excepthook = lambda t, v, tb: print('HOOK', t.__name__, v)\n\
         raise KeyError('boom')\n",
    );
    assert_eq!(run.stdout, "HOOK KeyError 'boom'\n");
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, 1);
}

#[test]
fn hook_runs_in_module_mode() {
    let mut dir = env::temp_dir();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.push(format!(
        "pyrust_excepthook_mod_{}_{}",
        std::process::id(),
        n
    ));
    std::fs::create_dir_all(&dir).expect("create module dir");
    std::fs::write(
        dir.join("hooked_main.py"),
        "import sys\n\
         sys.excepthook = lambda t, v, tb: print('HOOK', t.__name__, v)\n\
         raise KeyError('boom')\n",
    )
    .expect("write module");
    let output = Command::new(pyrust_bin())
        .args(["-m", "hooked_main"])
        .current_dir(&dir)
        .output()
        .expect("run pyrust -m");
    let _ = std::fs::remove_dir_all(&dir);
    let run = Run::from_output(output);
    assert_eq!(run.stdout, "HOOK KeyError 'boom'\n");
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, 1);
}

#[test]
fn failing_hook_reports_both_exceptions() {
    let (run, path) = run_script(
        r#"import sys
def bad_hook(t, v, tb):
    raise ValueError("hook failed")
sys.excepthook = bad_hook
raise KeyError("orig")
"#,
    );
    let expected = format!(
        "Error in sys.excepthook:\n\
         Traceback (most recent call last):\n\
         \x20 File \"{path}\", line 3, in bad_hook\n\
         \x20   raise ValueError(\"hook failed\")\n\
         ValueError: hook failed\n\
         \n\
         Original exception was:\n\
         Traceback (most recent call last):\n\
         \x20 File \"{path}\", line 5, in <module>\n\
         \x20   raise KeyError(\"orig\")\n\
         KeyError: 'orig'\n"
    );
    assert_eq!(run.stderr, expected);
    assert_eq!(run.stdout, "");
    assert_eq!(run.code, 1);
}

#[test]
fn deleted_hook_is_reported_and_default_traceback_printed() {
    let (run, path) = run_script(
        r#"import sys
del sys.excepthook
raise KeyError("orig")
"#,
    );
    let expected = format!(
        "sys.excepthook is missing\n\
         Traceback (most recent call last):\n\
         \x20 File \"{path}\", line 3, in <module>\n\
         \x20   raise KeyError(\"orig\")\n\
         KeyError: 'orig'\n"
    );
    assert_eq!(run.stderr, expected);
    assert_eq!(run.code, 1);
}

#[test]
fn non_callable_hook_reports_type_error() {
    for (value, type_name) in [("None", "NoneType"), ("123", "int")] {
        let (run, path) = run_script(&format!(
            "import sys\nsys.excepthook = {value}\nraise KeyError(\"orig\")\n"
        ));
        let expected = format!(
            "Error in sys.excepthook:\n\
             TypeError: '{type_name}' object is not callable\n\
             \n\
             Original exception was:\n\
             Traceback (most recent call last):\n\
             \x20 File \"{path}\", line 3, in <module>\n\
             \x20   raise KeyError(\"orig\")\n\
             KeyError: 'orig'\n"
        );
        assert_eq!(run.stderr, expected, "hook = {value}");
        assert_eq!(run.code, 1);
    }
}

#[test]
fn hook_calling_sys_exit_sets_exit_code() {
    let (run, _) = run_script(
        r#"import sys
def hook(t, v, tb):
    sys.exit(42)
sys.excepthook = hook
raise KeyError("orig")
"#,
    );
    assert_eq!(run.code, 42);
    assert_eq!(run.stderr, "");
}

#[test]
fn hook_raising_system_exit_message_is_printed() {
    let (run, _) = run_script(
        r#"import sys
def hook(t, v, tb):
    raise SystemExit("from hook")
sys.excepthook = hook
raise KeyError("orig")
"#,
    );
    assert_eq!(run.stderr, "from hook\n");
    assert_eq!(run.code, 1);
}

#[test]
fn system_exit_bypasses_hook() {
    let (run, _) = run_script(
        r#"import sys
sys.excepthook = lambda *a: print("SHOULD NOT RUN")
raise SystemExit(5)
"#,
    );
    assert_eq!(run.stdout, "");
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, 5);

    let (run, _) = run_script(
        r#"import sys
sys.excepthook = lambda *a: print("SHOULD NOT RUN")
raise SystemExit("bye")
"#,
    );
    assert_eq!(run.stdout, "");
    assert_eq!(run.stderr, "bye\n");
    assert_eq!(run.code, 1);
}

#[test]
fn atexit_callbacks_still_run_after_hook() {
    let (run, _) = run_script(
        r#"import sys, atexit
atexit.register(lambda: print("atexit ran"))
sys.excepthook = lambda *a: print("HOOK")
raise KeyError("x")
"#,
    );
    assert_eq!(run.stdout, "HOOK\natexit ran\n");
    assert_eq!(run.code, 1);
}

#[test]
fn default_hook_output_is_unchanged() {
    let (run, path) = run_script("raise KeyError(\"orig\")\n");
    let expected = format!(
        "Traceback (most recent call last):\n\
         \x20 File \"{path}\", line 1, in <module>\n\
         \x20   raise KeyError(\"orig\")\n\
         KeyError: 'orig'\n"
    );
    assert_eq!(run.stderr, expected);
    assert_eq!(run.code, 1);

    // Restoring `sys.__excepthook__` selects the default rendering again.
    let (run, _) = run_script(
        r#"import sys
sys.excepthook = lambda *a: print("custom")
sys.excepthook = sys.__excepthook__
raise KeyError("orig")
"#,
    );
    assert_eq!(run.stdout, "");
    assert!(run.stderr.ends_with("KeyError: 'orig'\n"), "{}", run.stderr);
}

#[test]
fn dunder_excepthook_prints_traceback_to_redirected_stderr() {
    let (run, path) = run_script(
        r#"import sys, io
try:
    raise KeyError("x")
except KeyError as e:
    et, ev, tb = type(e), e, e.__traceback__
buf = io.StringIO()
old = sys.stderr
sys.stderr = buf
r = sys.__excepthook__(et, ev, tb)
r2 = sys.excepthook(et, ev, tb)
sys.stderr = old
print(repr(r), repr(r2))
print(buf.getvalue(), end="")
"#,
    );
    let block = format!(
        "Traceback (most recent call last):\n\
         \x20 File \"{path}\", line 3, in <module>\n\
         \x20   raise KeyError(\"x\")\n\
         KeyError: 'x'\n"
    );
    assert_eq!(run.stdout, format!("None None\n{block}{block}"));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, 0);
}

#[test]
fn dunder_excepthook_renders_message_notes_and_empty_cases() {
    let (run, _) = run_script(
        r#"import sys
class E(Exception):
    pass
e = E("m")
e.add_note("n1")
sys.__excepthook__(E, e, None)
sys.__excepthook__(E, E(), None)
sys.__excepthook__(E, E(1, 2), None)
sys.__excepthook__(ValueError, KeyError("a"), None)
sys.__excepthook__(KeyError, KeyError("a"), 5)
"#,
    );
    assert_eq!(run.stdout, "");
    assert_eq!(
        run.stderr,
        "E: m\nn1\nE\nE: (1, 2)\nKeyError: 'a'\nKeyError: 'a'\n"
    );
    assert_eq!(run.code, 0);
}

#[test]
fn dunder_excepthook_rejects_non_exception_values() {
    let (run, _) = run_script(
        r#"import sys
sys.__excepthook__(KeyError, 1, None)
sys.__excepthook__("x", "y", None)
sys.__excepthook__(KeyError, None, None)
sys.__excepthook__(ValueError, object(), None)
"#,
    );
    assert_eq!(
        run.stderr,
        "TypeError: print_exception(): Exception expected for value, int found\n\
         TypeError: print_exception(): Exception expected for value, str found\n\
         TypeError: print_exception(): Exception expected for value, NoneType found\n\
         TypeError: print_exception(): Exception expected for value, object found\n"
    );
    assert_eq!(run.code, 0);
}

#[test]
fn dunder_excepthook_checks_arguments() {
    let (run, _) = run_script(
        r#"import sys
for args in [(), (1,), (1, 2), (KeyError, KeyError("a"), None, 4)]:
    try:
        sys.__excepthook__(*args)
    except TypeError as exc:
        print(exc)
try:
    sys.__excepthook__(type=KeyError, value=KeyError(1), traceback=None)
except TypeError as exc:
    print(exc)
"#,
    );
    assert_eq!(
        run.stdout,
        "excepthook expected 3 arguments, got 0\n\
         excepthook expected 3 arguments, got 1\n\
         excepthook expected 3 arguments, got 2\n\
         excepthook expected 3 arguments, got 4\n\
         sys.excepthook() takes no keyword arguments\n"
    );
}
