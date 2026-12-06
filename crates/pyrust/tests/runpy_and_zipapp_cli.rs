//! End-to-end CLI subprocess tests for executing `.pyz` zipapp archives,
//! `.zip` archives, and directories containing `__main__.py` via
//! `pyrust <path> [args...]`, plus `zipapp.create_archive` -> `pyrust out.pyz`
//! round-trips (issue #3888).

use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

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
        path.push(format!("pyrust_zipapp_{tag}_{}_{}", std::process::id(), n));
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
        stdout: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        stderr: String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n"),
    }
}

fn run_in(cwd: &Path, args: &[&str]) -> Run {
    let mut child = Command::new(pyrust_bin())
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pyrust");
    if let Some(mut pipe) = child.stdin.take() {
        let _ = pipe.write_all(b"");
    }
    finish(child.wait_with_output().expect("wait for pyrust"))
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

const APP_MAIN_SCRIPT: &str = r#"import os, sys
from helper import greet
from subpkg import mod

print("argv_tail:", sys.argv[1:])
print("path0_basename:", os.path.basename(sys.path[0].rstrip("/\\")))
print("name:", __name__)
print("pkg:", repr(__package__))
print("file_ends_main:", __file__.endswith("__main__.py"))
print("cached_ends_pyc:", bool(__cached__) and __cached__.endswith(".pyc"))
print("loader:", type(__loader__).__name__)
print(
    "spec:",
    __spec__.name,
    repr(__spec__.parent),
    __spec__.has_location,
    __spec__.origin == __file__,
    __spec__.cached == __cached__,
    __spec__.submodule_search_locations,
)
print("greet:", greet("pyrust"), mod.VALUE)
"#;

#[test]
fn execute_directory_with_main_and_sibling_imports() {
    let dir = TempDir::new("dir_exec");
    dir.write("mydir/helper.py", "def greet(who): return f'hello {who}'\n");
    dir.write("mydir/subpkg/__init__.py", "INIT = True\n");
    dir.write("mydir/subpkg/mod.py", "VALUE = 42\n");
    dir.write("mydir/__main__.py", APP_MAIN_SCRIPT);

    let abs = dir.join("mydir");
    let abs_str = abs.to_string_lossy().into_owned();
    let trailing = format!("{abs_str}{}", std::path::MAIN_SEPARATOR);

    for args in [
        vec![abs_str.as_str(), "one", "two"],
        vec!["mydir", "one", "two"],
        vec![trailing.as_str(), "one", "two"],
        vec!["-P", abs_str.as_str(), "one", "two"],
        vec!["-I", abs_str.as_str(), "one", "two"],
    ] {
        let res = run_in(dir.path(), &args);
        assert_exit(&res, 0);
        assert_eq!(
            res.stdout,
            "argv_tail: ['one', 'two']\n\
             path0_basename: mydir\n\
             name: __main__\n\
             pkg: ''\n\
             file_ends_main: True\n\
             cached_ends_pyc: True\n\
             loader: SourceFileLoader\n\
             spec: __main__ '' True True True None\n\
             greet: hello pyrust 42\n",
            "args={args:?}"
        );
    }
}

#[test]
fn execute_zip_archive_with_main_and_sibling_imports() {
    let dir = TempDir::new("zip_exec");
    let builder = r#"import zipfile, sys
with zipfile.ZipFile(sys.argv[1], "w") as zf:
    zf.writestr("helper.py", "def greet(who): return f'zip {who}'\n")
    zf.writestr("subpkg/__init__.py", "INIT = True\n")
    zf.writestr("subpkg/mod.py", "VALUE = 77\n")
    zf.writestr("__main__.py", sys.argv[2])
"#;
    let zip_path = dir.join("app.zip");
    let zip_str = zip_path.to_string_lossy().into_owned();
    let mk = run_in(dir.path(), &["-c", builder, &zip_str, APP_MAIN_SCRIPT]);
    assert_exit(&mk, 0);

    for args in [
        vec![zip_str.as_str(), "x", "y"],
        vec!["app.zip", "x", "y"],
        vec!["-P", zip_str.as_str(), "x", "y"],
    ] {
        let res = run_in(dir.path(), &args);
        assert_exit(&res, 0);
        assert_eq!(
            res.stdout,
            "argv_tail: ['x', 'y']\n\
             path0_basename: app.zip\n\
             name: __main__\n\
             pkg: ''\n\
             file_ends_main: True\n\
             cached_ends_pyc: True\n\
             loader: zipimporter\n\
             spec: __main__ '' True True True None\n\
             greet: zip pyrust 77\n",
            "args={args:?}"
        );
    }
}

#[test]
fn execute_pyz_zipapp_with_shebang_compression_and_create_archive_e2e() {
    let dir = TempDir::new("pyz_e2e");
    dir.write("src/helper.py", "def greet(who): return f'pyz {who}'\n");
    dir.write("src/subpkg/__init__.py", "");
    dir.write("src/subpkg/mod.py", "VALUE = 123\n");
    dir.write("src/__main__.py", APP_MAIN_SCRIPT);

    let out_pyz = dir.join("app.pyz");
    let out_str = out_pyz.to_string_lossy().into_owned();
    let src_str = dir.join("src").to_string_lossy().into_owned();

    // Create a compressed `.pyz` archive with a `#!` shebang via `zipapp.create_archive`.
    let mk = run_in(
        dir.path(),
        &[
            "-c",
            "import sys, zipapp\nzipapp.create_archive(sys.argv[1], sys.argv[2], interpreter='/usr/bin/env python3', compressed=True)\n",
            &src_str,
            &out_str,
        ],
    );
    assert_exit(&mk, 0);

    // Confirm the shebang header was actually written before the zip payload.
    let raw = std::fs::read(&out_pyz).expect("read app.pyz");
    assert!(raw.starts_with(b"#!/usr/bin/env python3\n"));

    let res = run_in(dir.path(), &[&out_str, "argA"]);
    assert_exit(&res, 0);
    assert_eq!(
        res.stdout,
        "argv_tail: ['argA']\n\
         path0_basename: app.pyz\n\
         name: __main__\n\
         pkg: ''\n\
         file_ends_main: True\n\
         cached_ends_pyc: True\n\
         loader: zipimporter\n\
         spec: __main__ '' True True True None\n\
         greet: pyz pyrust 123\n"
    );

    // Also test `zipapp.create_archive(..., main="entry:run")` via `-m zipapp`.
    dir.write(
        "entry_src/entry.py",
        "import sys\ndef run():\n    print('entry-ran', sys.argv[1:])\n",
    );
    let entry_pyz = dir.join("entry.pyz");
    let entry_str = entry_pyz.to_string_lossy().into_owned();
    let cli_mk = run_in(
        dir.path(),
        &[
            "-m",
            "zipapp",
            "entry_src",
            "-o",
            &entry_str,
            "-m",
            "entry:run",
            "-p",
            "/usr/bin/env python3",
            "-c",
        ],
    );
    assert_exit(&cli_mk, 0);

    let entry_run = run_in(dir.path(), &[&entry_str, "k1", "k2"]);
    assert_exit(&entry_run, 0);
    assert_eq!(entry_run.stdout, "entry-ran ['k1', 'k2']\n");
}

#[test]
fn missing_main_in_directory_and_zip_reports_cpython_error() {
    let dir = TempDir::new("missing_main");
    let empty_dir = dir.join("emptydir");
    std::fs::create_dir_all(&empty_dir).expect("create emptydir");
    let empty_str = empty_dir.to_string_lossy().into_owned();

    let res_dir = run_in(dir.path(), &[&empty_str]);
    assert_exit(&res_dir, 1);
    assert_eq!(res_dir.stdout, "");
    assert!(
        res_dir.stderr.contains("can't find '__main__' module in "),
        "stderr={:?}",
        res_dir.stderr
    );
    assert!(
        res_dir.stderr.contains("emptydir"),
        "stderr={:?}",
        res_dir.stderr
    );

    let nomain_zip = dir.join("nomain.zip");
    let nomain_str = nomain_zip.to_string_lossy().into_owned();
    let mk = run_in(
        dir.path(),
        &[
            "-c",
            "import sys, zipfile\nwith zipfile.ZipFile(sys.argv[1], 'w') as zf: zf.writestr('other.py', 'x = 1\\n')\n",
            &nomain_str,
        ],
    );
    assert_exit(&mk, 0);

    let res_zip = run_in(dir.path(), &[&nomain_str]);
    assert_exit(&res_zip, 1);
    assert_eq!(res_zip.stdout, "");
    assert!(
        res_zip.stderr.contains("can't find '__main__' module in "),
        "stderr={:?}",
        res_zip.stderr
    );
    assert!(
        res_zip.stderr.contains("nomain.zip"),
        "stderr={:?}",
        res_zip.stderr
    );
}

#[test]
fn plain_text_pyz_runs_as_normal_script_and_dir_exit_hooks_work() {
    let dir = TempDir::new("fallback_and_exit");
    let plain = dir.write("notazip.pyz", "print('plain-pyz-script')\n");
    let res = run_in(dir.path(), &[&plain.to_string_lossy()]);
    assert_exit(&res, 0);
    assert_eq!(res.stdout, "plain-pyz-script\n");

    dir.write(
        "exitdir/__main__.py",
        "import atexit, sys\natexit.register(lambda: print('atexit-ok'))\nprint('body-ok')\nsys.exit(5)\n",
    );
    let exit_run = run_in(dir.path(), &["exitdir"]);
    assert_exit(&exit_run, 5);
    assert_eq!(exit_run.stdout, "body-ok\natexit-ok\n");

    dir.write("errdir/__main__.py", "1 / 0\n");
    let err_run = run_in(dir.path(), &["errdir"]);
    assert_exit(&err_run, 1);
    assert!(err_run.stderr.contains("Traceback"), "{}", err_run.stderr);
    assert!(
        err_run.stderr.contains("ZeroDivisionError"),
        "{}",
        err_run.stderr
    );
}
