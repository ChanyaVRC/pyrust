//! `pyrust -m <native stdlib module>` for modules without a dedicated entry
//! (generic fallback: run the module body as `__main__`, exit 0) and the real
//! command lines of `pstats`, `random`, `uu`, `pickle`, `difflib`, `textwrap`
//! and `getopt`. Expected output was taken from CPython 3.12.3.
//!
//! The GUI/browser entry points (`wsgiref.simple_server`, `webbrowser`,
//! `antigravity`, `pydoc -b`, `turtle`, `tkinter`, `idlelib`) are never run.

use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("pyrust_mfb_{tag}_{}_{n}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create temporary test directory");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(cwd: &Path, args: &[&str], stdin: &[u8]) -> Run {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pyrust"))
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pyrust");
    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(stdin)
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait for pyrust");
    Run {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        stderr: String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    }
}

fn m(cwd: &Path, module_args: &[&str], stdin: &[u8]) -> Run {
    let mut args = vec!["-m"];
    args.extend_from_slice(module_args);
    run(cwd, &args, stdin)
}

#[test]
fn modules_without_a_command_line_run_their_body_and_exit_zero() {
    let dir = TempDir::new("generic");
    for module in [
        "os",
        "abc",
        "typing",
        "argparse",
        "functools",
        "collections.abc",
        "sched",
    ] {
        let r = m(&dir.0, &[module], b"");
        assert_eq!(r.code, Some(0), "-m {module}: {}", r.stderr);
        assert_eq!(r.stdout, "", "-m {module}");
        assert_eq!(r.stderr, "", "-m {module}");
    }
}

#[test]
fn deprecated_modules_do_not_warn_and_run_their_test_entry() {
    let dir = TempDir::new("deprecated");
    // CPython runs `test()` of these; with no arguments they list `.`/mailcaps.
    let r = m(&dir.0, &["imghdr"], b"");
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(r.stdout, "./: recursing down:\n");
    assert_eq!(r.stderr, "");
    let r = m(&dir.0, &["sndhdr"], b"");
    assert_eq!(r.stdout, "./: recursing down:\n");
    assert_eq!(r.stderr, "");
    let r = m(&dir.0, &["mailcap"], b"");
    assert_eq!(r.code, Some(0));
    assert!(r.stdout.starts_with("Mailcap files:\n"), "{}", r.stdout);
    assert_eq!(r.stderr, "");
}

#[test]
fn runpy_without_a_module_reports_and_runs_the_module_otherwise() {
    let dir = TempDir::new("runpy");
    let r = m(&dir.0, &["runpy"], b"");
    assert_eq!(r.code, Some(0));
    assert_eq!(r.stderr, "No module specified for execution\n");
    let r = m(&dir.0, &["runpy", "os"], b"");
    assert_eq!(
        (r.code, r.stdout.as_str(), r.stderr.as_str()),
        (Some(0), "", "")
    );
}

#[test]
fn c_modules_and_packages_keep_their_errors() {
    let dir = TempDir::new("errors");
    let r = m(&dir.0, &["math"], b"");
    assert_eq!(r.code, Some(1));
    assert!(r.stderr.contains("No code object available for math"));
    for package in ["json", "http", "email"] {
        let r = m(&dir.0, &[package], b"");
        assert_eq!(r.code, Some(1), "-m {package}");
        assert!(
            r.stderr.contains(&format!(
                "No module named {package}.__main__; '{package}' is a package and cannot be directly executed"
            )),
            "-m {package}: {}",
            r.stderr
        );
    }
}

#[test]
fn textwrap_getopt_and_difflib_run_their_main_blocks() {
    let dir = TempDir::new("small");
    let r = m(&dir.0, &["textwrap"], b"");
    assert_eq!(r.code, Some(0));
    assert_eq!(r.stdout, "Hello there.\n  This is indented.\n");

    let r = m(&dir.0, &["getopt"], b"");
    assert_eq!(r.stdout, "([], [])\n");
    let r = m(
        &dir.0,
        &["getopt", "-a", "1", "-b", "--alpha=3", "x", "y"],
        b"",
    );
    assert_eq!(
        r.stdout,
        "([('-a', '1'), ('-b', ''), ('--alpha', '3')], ['x', 'y'])\n"
    );
    let r = m(&dir.0, &["getopt", "-z"], b"");
    assert_eq!(r.code, Some(1));
    assert!(
        r.stderr.contains("option -z not recognized"),
        "{}",
        r.stderr
    );

    let r = m(&dir.0, &["difflib"], b"");
    assert_eq!(
        (r.code, r.stdout.as_str(), r.stderr.as_str()),
        (Some(0), "", "")
    );
}

#[test]
fn uu_encodes_decodes_and_rejects_text_mode_on_streams() {
    let dir = TempDir::new("uu");
    std::fs::write(dir.0.join("in.txt"), "hello world\n").unwrap();
    let r = m(&dir.0, &["uu", "in.txt"], b"");
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    // The mode is the file's (0666 on Windows, e.g. 0644 on Linux).
    assert!(r.stdout.starts_with("begin 6"), "{}", r.stdout);
    assert!(
        r.stdout.ends_with(" in.txt\n,:&5L;&\\@=V]R;&0*\n \nend\n"),
        "{}",
        r.stdout
    );
    assert_eq!(r.stderr, "");

    let r = m(&dir.0, &["uu"], b"abc");
    assert_eq!(r.stdout, "begin 666 -\n#86)C\n \nend\n");
    let r = m(&dir.0, &["uu", "-d"], b"begin 666 -\n#86)C\n \nend\n");
    assert_eq!(r.stdout, "abc");

    let r = m(&dir.0, &["uu", "-t"], b"");
    assert_eq!(r.code, Some(1));
    assert!(
        r.stdout.ends_with(": cannot do -t from stdin\n"),
        "{}",
        r.stdout
    );
    let r = m(&dir.0, &["uu", "a", "b", "c"], b"");
    assert_eq!(r.code, Some(2));
    assert!(r.stderr.contains("incorrect number of arguments"));
}

#[test]
fn pickle_displays_files_stdin_and_help() {
    let dir = TempDir::new("pickle");
    let make =
        "import pickle; pickle.dump({'a': [1, 2, (3, 4)], 'b': 'x' * 5}, open('t.pkl', 'wb'))";
    assert_eq!(run(&dir.0, &["-c", make], b"").code, Some(0));

    let r = m(&dir.0, &["pickle", "t.pkl", "t.pkl"], b"");
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(
        r.stdout,
        "{'a': [1, 2, (3, 4)], 'b': 'xxxxx'}\n{'a': [1, 2, (3, 4)], 'b': 'xxxxx'}\n"
    );
    let pkl = std::fs::read(dir.0.join("t.pkl")).unwrap();
    let r = m(&dir.0, &["pickle", "-"], &pkl);
    assert_eq!(r.stdout, "{'a': [1, 2, (3, 4)], 'b': 'xxxxx'}\n");

    let r = m(&dir.0, &["pickle"], b"");
    assert_eq!(r.code, Some(0));
    assert!(
        r.stdout.starts_with("usage: pickle.py [-h] [-t] [-v] [pickle_file ...]\n\ndisplay contents of the pickle files\n"),
        "{}",
        r.stdout
    );
    let r = m(&dir.0, &["pickle", "-x"], b"");
    assert_eq!(r.code, Some(2));
    assert!(
        r.stderr
            .contains("pickle.py: error: unrecognized arguments: -x")
    );
    let r = m(&dir.0, &["pickle", "-t"], b"");
    assert_eq!((r.code, r.stdout.as_str()), (Some(0), ""));
}

#[test]
fn random_prints_the_distribution_report() {
    let dir = TempDir::new("random");
    let r = m(&dir.0, &["random"], b"");
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let lines: Vec<&str> = r.stdout.lines().collect();
    // 18 generators x (header, moments, blank).
    assert_eq!(lines.len(), 54, "{}", r.stdout);
    assert!(
        lines[0].ends_with(" sec, 10000 times random()"),
        "{}",
        lines[0]
    );
    assert!(lines[1].starts_with("avg ") && lines[1].contains(", stddev "));
    assert!(
        lines[3].ends_with("times normalvariate(0.0, 1.0)"),
        "{}",
        lines[3]
    );
    assert!(lines[51].ends_with("times triangular(0.0, 1.0, 0.3333333333333333)"));
}

#[test]
fn pstats_browser_reads_profiles_and_answers_commands() {
    let dir = TempDir::new("pstats");
    let r = m(&dir.0, &["pstats"], b"");
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(
        r.stdout,
        "Welcome to the profile statistics browser.\n% \nGoodbye.\n"
    );

    let make = "import cProfile; cProfile.run('sum(range(10))', 'p.prof')";
    assert_eq!(run(&dir.0, &["-c", make], b"").code, Some(0));
    let session = b"stats 0\nsort\nread nonexistent.prof\nstats 1.5\nreverse\nstrip\nquit\n";
    let r = m(&dir.0, &["pstats", "p.prof"], session);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(
        r.stdout
            .starts_with("Welcome to the profile statistics browser.\np.prof% ")
    );
    assert!(r.stdout.contains("function calls"), "{}", r.stdout);
    assert!(
        r.stdout
            .contains("Valid sort keys (unique prefixes are accepted):\ncalls -- call count\n")
    );
    assert!(
        r.stdout.contains("Fraction argument must be in [0, 1]\n"),
        "{}",
        r.stdout
    );
    assert!(r.stdout.ends_with("Goodbye.\n"));

    let r = m(&dir.0, &["pstats"], b"help quit\nstats\nfoo\n");
    assert!(
        r.stdout.contains("Leave the profile browser.\n"),
        "{}",
        r.stdout
    );
    assert!(r.stdout.contains("No statistics object is loaded.\n"));
    assert!(r.stdout.contains("*** Unknown syntax: foo\n"));
}
