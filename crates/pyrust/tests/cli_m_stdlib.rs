//! End-to-end `pyrust -m <stdlib module>` tests for the sixteen natively
//! ported modules that ship a command line (issue #3817): `calendar`, `gzip`,
//! `base64`, `zipfile`, `tarfile`, `ast`, `compileall`, `py_compile`,
//! `unittest`, `doctest`, `http.server`, `quopri`, `code`, `tabnanny`,
//! `filecmp` and `zipapp`.
//!
//! Expected exit codes and output were verified against CPython 3.12.3. The
//! tests avoid anything locale- or platform-specific (OS error texts, line
//! terminators, absolute paths) so they hold on Windows and Linux alike.
//!
//! Safety: the GUI/browser entry points (`wsgiref.simple_server`,
//! `webbrowser`, `pydoc -b`, `antigravity`, `turtle`, `tkinter`, `idlelib`)
//! are deliberately never invoked, and `http.server` only ever binds
//! `127.0.0.1` on an ephemeral port and is killed before the test returns.

use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

static COUNTER: AtomicU64 = AtomicU64::new(0);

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
        path.push(format!("pyrust_m_{tag}_{}_{}", std::process::id(), n));
        std::fs::create_dir_all(&path).expect("create temporary test directory");
        Self(path)
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let full = self.0.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("create parent directories");
        }
        std::fs::write(&full, content).expect("write fixture file");
        full
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn join(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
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

fn finish(output: Output) -> Run {
    Run {
        code: output.status.code(),
        // CRLF -> LF so assertions are the same on every platform.
        stdout: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        stderr: String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n"),
    }
}

/// Run `pyrust <args>` in `cwd`, feeding `stdin` (empty by default so a
/// command that unexpectedly reads stdin sees EOF instead of hanging).
fn run_in(cwd: &Path, args: &[&str], stdin: &[u8]) -> Run {
    let mut child = Command::new(pyrust_bin())
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pyrust");
    {
        let mut pipe = child.stdin.take().expect("child stdin");
        let _ = pipe.write_all(stdin);
    }
    finish(child.wait_with_output().expect("wait for pyrust"))
}

fn m(cwd: &Path, module_args: &[&str]) -> Run {
    let mut args = vec!["-m"];
    args.extend_from_slice(module_args);
    run_in(cwd, &args, b"")
}

fn m_stdin(cwd: &Path, module_args: &[&str], stdin: &[u8]) -> Run {
    let mut args = vec!["-m"];
    args.extend_from_slice(module_args);
    run_in(cwd, &args, stdin)
}

#[track_caller]
fn assert_exit(run: &Run, code: i32) {
    assert_eq!(
        run.code,
        Some(code),
        "unexpected exit status\nstdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
}

// ── calendar ────────────────────────────────────────────────────────────────

#[test]
fn calendar_prints_a_month_and_reports_usage_errors() {
    let dir = TempDir::new("calendar");
    let run = m(dir.path(), &["calendar", "2024", "2"]);
    assert_exit(&run, 0);
    assert_eq!(
        run.stdout,
        "   February 2024\nMo Tu We Th Fr Sa Su\n          1  2  3  4\n 5  6  7  8  9 10 11\n\
         12 13 14 15 16 17 18\n19 20 21 22 23 24 25\n26 27 28 29\n"
    );

    let help = m(dir.path(), &["calendar", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout.starts_with("usage: calendar.py [-h]"),
        "{}",
        help.stdout
    );

    // `-t html` takes only a year.
    let bad = m(dir.path(), &["calendar", "-t", "html", "2024", "2"]);
    assert_exit(&bad, 2);
    assert!(
        bad.stderr.contains("incorrect number of arguments"),
        "{}",
        bad.stderr
    );
}

// ── gzip ────────────────────────────────────────────────────────────────────

#[test]
fn gzip_compresses_and_decompresses_a_file() {
    let dir = TempDir::new("gzip");
    let help = m(dir.path(), &["gzip", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout.starts_with("usage: gzip.py [-h]"),
        "{}",
        help.stdout
    );

    dir.write("data.txt", "hello gzip\nsecond line\n");
    assert_exit(&m(dir.path(), &["gzip", "data.txt"]), 0);
    let packed = std::fs::read(dir.join("data.txt.gz")).expect("data.txt.gz");
    assert_eq!(&packed[..2], &[0x1f, 0x8b], "gzip magic");

    std::fs::remove_file(dir.join("data.txt")).unwrap();
    assert_exit(&m(dir.path(), &["gzip", "-d", "data.txt.gz"]), 0);
    assert_eq!(
        std::fs::read_to_string(dir.join("data.txt")).unwrap(),
        "hello gzip\nsecond line\n"
    );
}

// ── base64 / quopri (binary stdin and stdout) ───────────────────────────────

#[test]
fn base64_encodes_and_decodes_stdin() {
    let dir = TempDir::new("base64");
    let enc = m_stdin(dir.path(), &["base64", "-e"], b"hello world");
    assert_exit(&enc, 0);
    assert_eq!(enc.stdout, "aGVsbG8gd29ybGQ=\n");

    let dec = m_stdin(dir.path(), &["base64", "-d"], b"aGVsbG8gd29ybGQ=\n");
    assert_exit(&dec, 0);
    assert_eq!(dec.stdout, "hello world");

    // A file argument works as well, and the default action is `-e`.
    dir.write("in.bin", "hi");
    let file = m(dir.path(), &["base64", "in.bin"]);
    assert_exit(&file, 0);
    assert_eq!(file.stdout, "aGk=\n");

    let bad = m(dir.path(), &["base64", "-x"]);
    assert_exit(&bad, 2);
    assert!(
        bad.stderr.contains("option -x not recognized"),
        "{}",
        bad.stderr
    );
    assert!(
        bad.stderr.contains("-e: encode (default)"),
        "{}",
        bad.stderr
    );
}

#[test]
fn quopri_encodes_and_decodes_stdin() {
    let dir = TempDir::new("quopri");
    let enc = m_stdin(dir.path(), &["quopri"], "caf\u{e9} = x\n".as_bytes());
    assert_exit(&enc, 0);
    assert_eq!(enc.stdout, "caf=C3=A9 =3D x\n");

    let dec = m_stdin(dir.path(), &["quopri", "-d"], b"a=3Db=\n c\n");
    assert_exit(&dec, 0);
    assert_eq!(dec.stdout, "a=b c\n");

    let bad = m(dir.path(), &["quopri", "-h"]);
    assert_exit(&bad, 2);
    assert!(
        bad.stderr.contains("usage: quopri [-t | -d] [file] ..."),
        "{}",
        bad.stderr
    );
}

// ── zipfile / tarfile ───────────────────────────────────────────────────────

#[test]
fn zipfile_creates_lists_tests_and_extracts() {
    let dir = TempDir::new("zipfile");
    let help = m(dir.path(), &["zipfile", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout.starts_with("usage: __main__.py [-h]"),
        "{}",
        help.stdout
    );

    dir.write("src/a.txt", "alpha\n");
    dir.write("src/b.txt", "beta\n");
    assert_exit(
        &m(
            dir.path(),
            &["zipfile", "-c", "t.zip", "src/a.txt", "src/b.txt"],
        ),
        0,
    );

    let list = m(dir.path(), &["zipfile", "-l", "t.zip"]);
    assert_exit(&list, 0);
    assert!(list.stdout.starts_with("File Name"), "{}", list.stdout);
    assert!(list.stdout.contains("a.txt"), "{}", list.stdout);
    assert!(list.stdout.contains("b.txt"), "{}", list.stdout);

    let test = m(dir.path(), &["zipfile", "-t", "t.zip"]);
    assert_exit(&test, 0);
    assert_eq!(test.stdout, "Done testing\n");

    assert_exit(&m(dir.path(), &["zipfile", "-e", "t.zip", "out"]), 0);
    assert_eq!(
        std::fs::read_to_string(dir.join("out/a.txt")).unwrap(),
        "alpha\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("out/b.txt")).unwrap(),
        "beta\n"
    );

    // Not a zip file: the BadZipFile traceback exits with status 1.
    let bad = m(dir.path(), &["zipfile", "-t", "src/a.txt"]);
    assert_exit(&bad, 1);
    assert!(bad.stderr.contains("BadZipFile"), "{}", bad.stderr);
}

#[test]
fn tarfile_creates_lists_tests_and_extracts() {
    let dir = TempDir::new("tarfile");
    let help = m(dir.path(), &["tarfile", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout.starts_with("usage: tarfile.py [-h]"),
        "{}",
        help.stdout
    );

    dir.write("src/a.txt", "alpha\n");
    dir.write("src/b.txt", "beta\n");
    assert_exit(
        &m(
            dir.path(),
            &["tarfile", "-c", "t.tar", "src/a.txt", "src/b.txt"],
        ),
        0,
    );

    let list = m(dir.path(), &["tarfile", "-l", "t.tar"]);
    assert_exit(&list, 0);
    assert!(list.stdout.contains("src/a.txt"), "{}", list.stdout);
    assert!(list.stdout.contains("src/b.txt"), "{}", list.stdout);

    let test = m(dir.path(), &["tarfile", "-t", "t.tar"]);
    assert_exit(&test, 0);
    // `-t` reports the member list on stderr, like CPython.
    assert!(
        test.stderr.contains("<TarInfo 'src/a.txt'"),
        "{}",
        test.stderr
    );

    assert_exit(&m(dir.path(), &["tarfile", "-e", "t.tar", "out"]), 0);
    assert_eq!(
        std::fs::read_to_string(dir.join("out/src/a.txt")).unwrap(),
        "alpha\n"
    );

    // Not a tar archive: `-t` reports it and exits with status 1.
    dir.write("plain.txt", "not a tar\n");
    let bad = m(dir.path(), &["tarfile", "-t", "plain.txt"]);
    assert_exit(&bad, 1);
}

// ── ast ─────────────────────────────────────────────────────────────────────

#[test]
fn ast_dumps_a_file_stdin_and_modes() {
    let dir = TempDir::new("ast");
    dir.write("hello.py", "x = 1\n");
    let file = m(dir.path(), &["ast", "hello.py"]);
    assert_exit(&file, 0);
    assert_eq!(
        file.stdout,
        "Module(\n   body=[\n      Assign(\n         targets=[\n            Name(id='x', ctx=Store())],\n\
         \x20        value=Constant(value=1))],\n   type_ignores=[])\n"
    );

    let attrs = m_stdin(dir.path(), &["ast", "-a", "-i", "1"], b"x = 1\n");
    assert_exit(&attrs, 0);
    assert!(
        attrs.stdout.starts_with("Module(\n body=[\n"),
        "{}",
        attrs.stdout
    );
    assert!(
        attrs.stdout.contains("end_col_offset=5"),
        "{}",
        attrs.stdout
    );

    let eval = m_stdin(dir.path(), &["ast", "-m", "eval"], b"1+2");
    assert_exit(&eval, 0);
    assert!(
        eval.stdout.starts_with("Expression(\n   body=BinOp("),
        "{}",
        eval.stdout
    );

    let help = m(dir.path(), &["ast", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout.starts_with("usage: python -m ast [-h]"),
        "{}",
        help.stdout
    );

    let bad_mode = m(dir.path(), &["ast", "-m", "bogus"]);
    assert_exit(&bad_mode, 2);
    assert!(
        bad_mode.stderr.contains("invalid choice: 'bogus'"),
        "{}",
        bad_mode.stderr
    );

    let missing = m(dir.path(), &["ast", "nope.py"]);
    assert_exit(&missing, 2);
    assert!(
        missing.stderr.contains("can't open 'nope.py'"),
        "{}",
        missing.stderr
    );

    dir.write("bad.py", "def (:\n");
    let syntax = m(dir.path(), &["ast", "bad.py"]);
    assert_exit(&syntax, 1);
    assert!(syntax.stderr.contains("SyntaxError"), "{}", syntax.stderr);
}

// ── compileall / py_compile ─────────────────────────────────────────────────

fn has_pyc(dir: &Path, stem: &str) -> bool {
    let cache = dir.join("__pycache__");
    std::fs::read_dir(cache)
        .map(|entries| {
            entries.filter_map(|e| e.ok()).any(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with(&format!("{stem}.")) && name.ends_with(".pyc")
            })
        })
        .unwrap_or(false)
}

#[test]
fn compileall_compiles_a_tree_and_reports_failures() {
    let dir = TempDir::new("compileall");
    let help = m(dir.path(), &["compileall", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout.starts_with("usage: compileall.py [-h]"),
        "{}",
        help.stdout
    );
    assert!(
        help.stdout.contains("--invalidation-mode"),
        "{}",
        help.stdout
    );

    dir.write("pkg/mod_a.py", "VALUE = 1\n");
    let ok = m(dir.path(), &["compileall", "-q", "pkg"]);
    assert_exit(&ok, 0);
    assert_eq!(ok.stdout, "");
    assert!(has_pyc(&dir.join("pkg"), "mod_a"), "mod_a .pyc missing");

    dir.write("pkg/bad.py", "def (:\n");
    let bad = m(dir.path(), &["compileall", "-q", "pkg"]);
    assert_exit(&bad, 1);
    assert!(bad.stdout.contains("Error compiling"), "{}", bad.stdout);

    let opt = m(dir.path(), &["compileall", "--bogus"]);
    assert_exit(&opt, 2);
}

#[test]
fn py_compile_compiles_files_and_reports_errors() {
    let dir = TempDir::new("py_compile");
    let help = m(dir.path(), &["py_compile", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout.starts_with("usage: py_compile.py [-h] [-q]"),
        "{}",
        help.stdout
    );

    dir.write("good.py", "x = 1\n");
    assert_exit(&m(dir.path(), &["py_compile", "good.py"]), 0);
    assert!(has_pyc(dir.path(), "good"), "good .pyc missing");

    dir.write("bad.py", "def (:\n");
    let bad = m(dir.path(), &["py_compile", "bad.py"]);
    assert_exit(&bad, 1);
    assert!(bad.stderr.contains("SyntaxError"), "{}", bad.stderr);

    let quiet = m(dir.path(), &["py_compile", "-q", "bad.py"]);
    assert_exit(&quiet, 1);
    assert_eq!(quiet.stderr, "");

    // Names may also come from stdin with `-`.
    let from_stdin = m_stdin(dir.path(), &["py_compile", "-"], b"good.py\n");
    assert_exit(&from_stdin, 0);

    let missing = m(dir.path(), &["py_compile", "nope.py"]);
    assert_exit(&missing, 1);
    assert!(missing.stderr.contains("nope.py"), "{}", missing.stderr);
}

// ── unittest / doctest ──────────────────────────────────────────────────────

const PASSING_TESTS: &str = r#"import unittest

class T(unittest.TestCase):
    def test_a(self):
        self.assertEqual(1, 1)

    def test_b(self):
        self.assertTrue(True)
"#;

const FAILING_TEST: &str = r#"import unittest

class T(unittest.TestCase):
    def test_a(self):
        self.assertEqual(1, 2)
"#;

#[test]
fn unittest_runs_tests_and_maps_results_to_exit_codes() {
    let dir = TempDir::new("unittest");
    dir.write("test_ok.py", PASSING_TESTS);
    dir.write("test_bad.py", FAILING_TEST);

    let ok = m(dir.path(), &["unittest", "test_ok"]);
    assert_exit(&ok, 0);
    assert!(ok.stderr.contains("Ran 2 tests in "), "{}", ok.stderr);
    assert!(ok.stderr.trim_end().ends_with("OK"), "{}", ok.stderr);

    let verbose = m(dir.path(), &["unittest", "-v", "test_ok"]);
    assert_exit(&verbose, 0);
    assert!(
        verbose.stderr.contains("test_a (test_ok.T.test_a) ... ok"),
        "{}",
        verbose.stderr
    );
    assert!(
        verbose.stderr.contains("test_b (test_ok.T.test_b) ... ok"),
        "{}",
        verbose.stderr
    );

    let pattern = m(dir.path(), &["unittest", "-v", "-k", "test_a", "test_ok"]);
    assert_exit(&pattern, 0);
    assert!(
        pattern.stderr.contains("Ran 1 test in "),
        "{}",
        pattern.stderr
    );
    assert!(!pattern.stderr.contains("test_b"), "{}", pattern.stderr);

    let by_path = m(dir.path(), &["unittest", "test_ok.py"]);
    assert_exit(&by_path, 0);
    assert!(
        by_path.stderr.contains("Ran 2 tests in "),
        "{}",
        by_path.stderr
    );

    let bad = m(dir.path(), &["unittest", "test_bad"]);
    assert_exit(&bad, 1);
    assert!(
        bad.stderr.contains("FAIL: test_a (test_bad.T.test_a)"),
        "{}",
        bad.stderr
    );
    assert!(
        bad.stderr.contains("AssertionError: 1 != 2"),
        "{}",
        bad.stderr
    );
    assert!(bad.stderr.contains("FAILED (failures=1)"), "{}", bad.stderr);
    // unittest's own frames are hidden from the reported traceback.
    assert!(!bad.stderr.contains("<frozen unittest>"), "{}", bad.stderr);

    let missing = m(dir.path(), &["unittest", "no_such_test_module"]);
    assert_exit(&missing, 1);
    assert!(
        missing
            .stderr
            .contains("Failed to import test module: no_such_test_module"),
        "{}",
        missing.stderr
    );

    let help = m(dir.path(), &["unittest", "--help"]);
    assert_exit(&help, 0);
    assert!(help.stdout.starts_with("usage: "), "{}", help.stdout);
    assert!(
        help.stdout.contains(" -m unittest [-h] [-v] [-q]"),
        "{}",
        help.stdout
    );

    let bad_opt = m(dir.path(), &["unittest", "--bogus-option"]);
    assert_exit(&bad_opt, 2);
}

#[test]
fn doctest_runs_examples_and_maps_results_to_exit_codes() {
    let dir = TempDir::new("doctest");
    dir.write(
        "docok.py",
        "def f():\n    '''\n    >>> 1 + 1\n    2\n    '''\n",
    );
    dir.write(
        "docbad.py",
        "def f():\n    '''\n    >>> 1 + 1\n    3\n    '''\n",
    );
    dir.write("notes.txt", ">>> 2 * 3\n6\n");

    let ok = m(dir.path(), &["doctest", "docok.py"]);
    assert_exit(&ok, 0);
    assert_eq!(ok.stdout, "");

    let verbose = m(dir.path(), &["doctest", "-v", "docok.py"]);
    assert_exit(&verbose, 0);
    assert!(
        verbose
            .stdout
            .contains("Trying:\n    1 + 1\nExpecting:\n    2\nok\n"),
        "{}",
        verbose.stdout
    );
    assert!(
        verbose.stdout.contains("1 passed and 0 failed."),
        "{}",
        verbose.stdout
    );

    let bad = m(dir.path(), &["doctest", "docbad.py"]);
    assert_exit(&bad, 1);
    assert!(
        bad.stdout
            .contains("Failed example:\n    1 + 1\nExpected:\n    3\nGot:\n    2\n"),
        "{}",
        bad.stdout
    );
    assert!(
        bad.stdout.contains("***Test Failed*** 1 failures."),
        "{}",
        bad.stdout
    );

    // A non-`.py` argument is run as a doctest text file.
    assert_exit(&m(dir.path(), &["doctest", "notes.txt"]), 0);

    let missing_args = m(dir.path(), &["doctest"]);
    assert_exit(&missing_args, 2);
    assert!(
        missing_args
            .stderr
            .contains("the following arguments are required: file"),
        "{}",
        missing_args.stderr
    );

    let help = m(dir.path(), &["doctest", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout.starts_with("usage: doctest.py [-h] [-v]"),
        "{}",
        help.stdout
    );
}

// ── http.server ─────────────────────────────────────────────────────────────

#[test]
fn http_server_help_and_argument_errors() {
    let dir = TempDir::new("http_help");
    let help = m(dir.path(), &["http.server", "--help"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout
            .starts_with("usage: server.py [-h] [--cgi] [-b ADDRESS]"),
        "{}",
        help.stdout
    );
    assert!(
        help.stdout.contains("bind to this port (default: 8000)"),
        "{}",
        help.stdout
    );

    let bad = m(dir.path(), &["http.server", "notaport"]);
    assert_exit(&bad, 2);
    assert!(
        bad.stderr.contains("invalid int value: 'notaport'"),
        "{}",
        bad.stderr
    );
}

/// Kills the server when the test ends, pass or fail.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn http_server_serves_a_directory_on_an_ephemeral_loopback_port() {
    let dir = TempDir::new("http_serve");
    dir.write("index.txt", "served by pyrust\n");
    let child = Command::new(pyrust_bin())
        .current_dir(dir.path())
        .args(["-m", "http.server", "0", "-b", "127.0.0.1", "-d"])
        .arg(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn http.server");
    let mut server = KillOnDrop(child);

    // Read the "Serving HTTP on ..." banner from a helper thread so a server
    // that never starts fails the test instead of hanging it.
    let stdout = server.0.stdout.take().expect("server stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(line);
    });
    let banner = rx
        .recv_timeout(Duration::from_secs(60))
        .expect("http.server banner within 60 s");
    assert!(
        banner.starts_with("Serving HTTP on 127.0.0.1 port "),
        "unexpected banner: {banner:?}"
    );
    let port: u16 = banner
        .split(" port ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|p| p.parse().ok())
        .expect("port in banner");

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to server");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("read timeout");
    stream
        .write_all(b"GET /index.txt HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .expect("send request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    assert!(response.starts_with("HTTP/1.0 200 OK"), "{response}");
    assert!(response.ends_with("served by pyrust\n"), "{response}");
}

// ── code ────────────────────────────────────────────────────────────────────

#[test]
fn code_interact_reads_stdin_and_exits_cleanly_on_eof() {
    let dir = TempDir::new("code");
    let help = m(dir.path(), &["code", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout.starts_with("usage: code.py [-h] [-q]"),
        "{}",
        help.stdout
    );

    let eof = m_stdin(dir.path(), &["code", "-q"], b"");
    assert_exit(&eof, 0);

    let stmt = m_stdin(dir.path(), &["code", "-q"], b"print(1 + 1)\n");
    assert_exit(&stmt, 0);
    assert!(stmt.stdout.contains('2'), "{}", stmt.stdout);
}

// ── tabnanny / filecmp / zipapp ─────────────────────────────────────────────

#[test]
fn tabnanny_checks_files_and_reports_usage_errors() {
    let dir = TempDir::new("tabnanny");
    dir.write("clean.py", "if 1:\n    x = 1\n");

    let ok = m(dir.path(), &["tabnanny", "clean.py"]);
    assert_exit(&ok, 0);
    assert_eq!(ok.stdout, "");

    let verbose = m(dir.path(), &["tabnanny", "-v", "clean.py"]);
    assert_exit(&verbose, 0);
    assert_eq!(verbose.stdout, "'clean.py': Clean bill of health.\n");

    dir.write("tabbed.py", "if 1:\n        a = 1\n\tb = 2\n");
    let nag = m(dir.path(), &["tabnanny", "tabbed.py"]);
    assert_exit(&nag, 0);
    assert!(
        nag.stdout.starts_with("tabbed.py 3 '\\tb = 2"),
        "{}",
        nag.stdout
    );
    let names_only = m(dir.path(), &["tabnanny", "-q", "tabbed.py"]);
    assert_exit(&names_only, 0);
    assert_eq!(names_only.stdout, "tabbed.py\n");

    let no_args = m(dir.path(), &["tabnanny"]);
    assert_exit(&no_args, 1);
    assert!(
        no_args
            .stderr
            .starts_with("Usage: tabnanny.py [-v] file_or_directory ..."),
        "{}",
        no_args.stderr
    );

    let bad_opt = m(dir.path(), &["tabnanny", "-h"]);
    assert_exit(&bad_opt, 1);
    assert_eq!(bad_opt.stderr, "option -h not recognized\n");

    let missing = m(dir.path(), &["tabnanny", "nope.py"]);
    assert_exit(&missing, 1);
    assert!(
        missing.stderr.starts_with("'nope.py': I/O Error: "),
        "{}",
        missing.stderr
    );
}

#[test]
fn filecmp_reports_directory_differences() {
    let dir = TempDir::new("filecmp");
    dir.write("d1/same.txt", "s");
    dir.write("d2/same.txt", "s");
    // Different sizes: `filecmp` compares (type, size, mtime) signatures first.
    dir.write("d1/diff.txt", "1");
    dir.write("d2/diff.txt", "22");
    dir.write("d1/only1.txt", "x");
    dir.write("d2/only2.txt", "y");

    let expected = "diff d1 d2\nOnly in d1 : ['only1.txt']\nOnly in d2 : ['only2.txt']\n\
                    Identical files : ['same.txt']\nDiffering files : ['diff.txt']\n";
    let plain = m(dir.path(), &["filecmp", "d1", "d2"]);
    assert_exit(&plain, 0);
    assert_eq!(plain.stdout, expected);
    let recursive = m(dir.path(), &["filecmp", "-r", "d1", "d2"]);
    assert_exit(&recursive, 0);
    assert_eq!(recursive.stdout, expected);

    let wrong_arity = m(dir.path(), &["filecmp"]);
    assert_exit(&wrong_arity, 1);
    assert!(
        wrong_arity.stderr.contains("GetoptError"),
        "{}",
        wrong_arity.stderr
    );
}

#[test]
fn zipapp_builds_an_archive_and_reports_its_interpreter() {
    let dir = TempDir::new("zipapp");
    let help = m(dir.path(), &["zipapp", "--help"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout
            .starts_with("usage: zipapp.py [-h] [--output OUTPUT]"),
        "{}",
        help.stdout
    );

    dir.write("app/__main__.py", "print('from pyz')\n");
    let build = m(
        dir.path(),
        &[
            "zipapp",
            "app",
            "-o",
            "app.pyz",
            "-p",
            "/usr/bin/env python3",
        ],
    );
    assert_exit(&build, 0);
    let bytes = std::fs::read(dir.join("app.pyz")).expect("app.pyz");
    assert!(
        bytes.starts_with(b"#!/usr/bin/env python3\n"),
        "shebang line"
    );

    let info = m(dir.path(), &["zipapp", "app.pyz", "--info"]);
    assert_exit(&info, 0);
    assert_eq!(info.stdout, "Interpreter: /usr/bin/env python3\n");

    // `SystemExit("message")` prints the message to stderr and exits 1.
    let not_archive = m(dir.path(), &["zipapp", "app", "--info"]);
    assert_exit(&not_archive, 1);
    assert_eq!(
        not_archive.stderr,
        "Can only get info for an archive file\n"
    );
    let in_place = m(dir.path(), &["zipapp", "app.pyz"]);
    assert_exit(&in_place, 1);
    assert_eq!(
        in_place.stderr,
        "In-place editing of archives is not supported\n"
    );

    let no_source = m(dir.path(), &["zipapp"]);
    assert_exit(&no_source, 2);
    assert!(
        no_source
            .stderr
            .contains("the following arguments are required: source"),
        "{}",
        no_source.stderr
    );
}

// ── generic behavior shared by the drivers ──────────────────────────────────

#[test]
fn system_exit_string_codes_print_to_stderr() {
    let dir = TempDir::new("exit_msg");
    let run = run_in(dir.path(), &["-c", "raise SystemExit('boom')"], b"");
    assert_exit(&run, 1);
    assert_eq!(run.stderr, "boom\n");
    assert_eq!(run.stdout, "");
}

#[test]
fn standard_streams_expose_binary_buffers() {
    let dir = TempDir::new("stdio_buffer");
    let run = run_in(
        dir.path(),
        &[
            "-c",
            "import sys\ndata = sys.stdin.buffer.read()\nsys.stdout.buffer.write(data.upper())\n\
             sys.stdout.buffer.flush()",
        ],
        b"binary \xff\xfe ok",
    );
    assert_exit(&run, 0);
    assert_eq!(run.stdout, "BINARY \u{fffd}\u{fffd} OK");
}

// ── the same command lines through direct `<module>.main()` calls ───────────

#[test]
fn native_mains_can_be_called_directly() {
    let dir = TempDir::new("direct_main");
    dir.write("hello.py", "x = 1\n");
    dir.write("pkg/mod.py", "VALUE = 1\n");
    dir.write("app/__main__.py", "print('hi')\n");

    let script = "\
import sys, ast, compileall, py_compile, tabnanny, zipapp
sys.argv = ['ast', 'hello.py']
ast.main()
sys.argv = ['compileall', '-q', 'pkg']
print(compileall.main())
sys.argv = ['py_compile', 'hello.py']
py_compile.main()
sys.argv = ['tabnanny', '-q', 'hello.py']
tabnanny.main()
zipapp.main(['app', '-o', 'app.pyz'])
print('done')
";
    let run = run_in(dir.path(), &["-c", script], b"");
    assert_exit(&run, 0);
    assert!(run.stdout.starts_with("Module(\n"), "{}", run.stdout);
    assert!(run.stdout.ends_with("True\ndone\n"), "{}", run.stdout);
    assert!(dir.join("app.pyz").is_file());
    assert!(has_pyc(dir.path(), "hello"));
    assert!(has_pyc(&dir.join("pkg"), "mod"));
}
