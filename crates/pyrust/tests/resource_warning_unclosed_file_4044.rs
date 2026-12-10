//! End-to-end CLI checks for issue #4044: a file object finalized while still
//! open warns `ResourceWarning: unclosed file <...>` under `-X dev`,
//! `PYTHONDEVMODE=1` and `-W always::ResourceWarning`, the default filters
//! keep it silent, and a dead temporary file is flushed before the next
//! statement runs.  Expectations mirror CPython 3.12.3.

use std::env;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const PYTHON_ENV_VARS_TO_CLEAR: &[&str] = &[
    "PYTHONWARNINGS",
    "PYTHONDEVMODE",
    "PYTHONTRACEMALLOC",
    "PYTHONPATH",
];

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let mut path = env::temp_dir();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        path.push(format!("pyrust_4044_{tag}_{}_{}", std::process::id(), n));
        std::fs::create_dir_all(&path).expect("create temporary test directory");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(dir: &TempDir, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(pyrust_bin());
    cmd.current_dir(&dir.0).args(args);
    for var in PYTHON_ENV_VARS_TO_CLEAR {
        cmd.env_remove(var);
    }
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.output().expect("run pyrust")
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n")
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

const UNCLOSED: &str = "open('data.txt', 'w').close()\nopen('data.txt')\nprint('next')\n";

fn assert_one_unclosed_warning(out: &Output) {
    assert!(out.status.success(), "stderr: {}", stderr_of(out));
    assert_eq!(stdout_of(out), "next\n");
    let stderr = stderr_of(out);
    let expected = "<string>:2: ResourceWarning: unclosed file \
                    <_io.TextIOWrapper name='data.txt' mode='r' encoding=";
    assert!(stderr.starts_with(expected), "stderr: {stderr}");
    assert_eq!(
        stderr.matches("ResourceWarning: unclosed file").count(),
        1,
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains(
            "ResourceWarning: Enable tracemalloc to get the object allocation traceback\n"
        ),
        "stderr: {stderr}"
    );
}

#[test]
fn x_dev_warns_once_for_an_unclosed_file() {
    let dir = TempDir::new("xdev");
    let out = run(&dir, &["-X", "dev", "-c", UNCLOSED], &[]);
    assert_one_unclosed_warning(&out);
}

#[test]
fn pythondevmode_warns_once_for_an_unclosed_file() {
    let dir = TempDir::new("devmode");
    let out = run(&dir, &["-c", UNCLOSED], &[("PYTHONDEVMODE", "1")]);
    assert_one_unclosed_warning(&out);
}

#[test]
fn w_always_resource_warning_warns_once() {
    let dir = TempDir::new("walways");
    let out = run(
        &dir,
        &["-W", "always::ResourceWarning", "-c", UNCLOSED],
        &[],
    );
    assert_one_unclosed_warning(&out);
}

#[test]
fn default_filters_ignore_resource_warning() {
    let dir = TempDir::new("default");
    let out = run(&dir, &["-c", UNCLOSED], &[]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "next\n");
    assert_eq!(stderr_of(&out), "");
}

#[test]
fn closed_files_never_warn_in_dev_mode() {
    let dir = TempDir::new("closed");
    let code = "with open('data.txt', 'w') as f:\n    f.write('x')\n\
                f = open('data.txt')\nf.close()\nimport sys\nprint(sys.stdout.closed)\n";
    let out = run(&dir, &["-X", "dev", "-c", code], &[]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "False\n");
    assert_eq!(stderr_of(&out), "");
}

#[test]
fn error_filter_reports_unraisable_on_the_raw_file() {
    let dir = TempDir::new("error");
    let out = run(&dir, &["-W", "error::ResourceWarning", "-c", UNCLOSED], &[]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "next\n");
    let stderr = stderr_of(&out);
    assert!(
        stderr.starts_with(
            "Exception ignored in: <_io.FileIO name='data.txt' mode='rb' closefd=True>\n"
        ),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("ResourceWarning: unclosed file <_io.TextIOWrapper name='data.txt'"),
        "stderr: {stderr}"
    );
}

#[test]
fn dead_temporary_file_is_flushed_before_the_next_statement() {
    let dir = TempDir::new("flush");
    let code = "import sys\nopen('m4044.py', 'w').write('X = 2\\n')\nsys.path.insert(0, '.')\n\
                import m4044\nprint(m4044.X)\n";
    let out = run(&dir, &["-c", code], &[]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "2\n");
}
