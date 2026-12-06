//! End-to-end `pyrust -m <module>` and `runpy.run_module` tests for the 17
//! stdlib tool CLI entrypoints (issue #3896, U22a):
//! `uuid`, `tokenize`, `inspect`, `sysconfig`, `platform`, `mimetypes`,
//! `symtable`, `pyclbr`, `modulefinder`, `pickletools`, `http.cookies`,
//! `encodings.rot_13`, `this`, `string`, `heapq`, `webbrowser`, and
//! `wsgiref.simple_server`.
//!
//! Expected exit codes, usage text, and outputs were verified against
//! CPython 3.12.3. Assertions normalize line endings and avoid platform- or
//! locale-specific OS error wording so they pass on Windows and Linux alike.
//!
//! Safety: `webbrowser` and `wsgiref.simple_server` are NEVER invoked
//! unmocked with a live browser launch. Help/usage error exits are tested
//! directly on `-m webbrowser`, and execution paths are tested strictly with
//! monkeypatched `webbrowser.open` and `wsgiref.simple_server.make_server`.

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
        path.push(format!("pyrust_u22a_{tag}_{}_{}", std::process::id(), n));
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

fn c(cwd: &Path, code: &str) -> Run {
    run_in(cwd, &["-c", code], b"")
}

// ============================================================================
// 1. uuid
// ============================================================================

#[test]
fn cli_uuid_versions_and_validation() {
    let dir = TempDir::new("uuid");

    // Default is uuid4.
    let out = m(dir.path(), &["uuid"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let u4 = out.stdout.trim();
    assert_eq!(u4.len(), 36, "unexpected uuid4: {u4:?}");
    assert_eq!(u4.as_bytes()[14], b'4', "expected version 4 in {u4:?}");

    // uuid1
    let out = m(dir.path(), &["uuid", "-u", "uuid1"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let u1 = out.stdout.trim();
    assert_eq!(u1.len(), 36, "unexpected uuid1: {u1:?}");
    assert_eq!(u1.as_bytes()[14], b'1', "expected version 1 in {u1:?}");

    // uuid3 with @dns (exact RFC 4122 / CPython 3.12.3 test vector)
    let out = m(
        dir.path(),
        &["uuid", "-u", "uuid3", "-n", "@dns", "-N", "python.org"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "6fa459ea-ee8a-3ca4-894e-db77e160355e\n");

    // uuid5 with @dns and explicit namespace UUID string
    let out = m(
        dir.path(),
        &["uuid", "-u", "uuid5", "-n", "@dns", "-N", "python.org"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "886313e1-3b8a-5372-9b90-0c9aee199e5d\n");

    let out = m(
        dir.path(),
        &[
            "uuid",
            "--uuid",
            "uuid5",
            "--namespace",
            "6ba7b810-9dad-11d1-80b4-00c04fd430c8",
            "--name",
            "python.org",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "886313e1-3b8a-5372-9b90-0c9aee199e5d\n");

    // Missing namespace/name for uuid5 -> argparse error (exit 2)
    let out = m(dir.path(), &["uuid", "-u", "uuid5"]);
    assert_eq!(out.code, Some(2));
    assert!(
        out.stderr
            .contains("Incorrect number of arguments. uuid5 requires a namespace and a name."),
        "stderr: {}",
        out.stderr
    );

    // Help
    let out = m(dir.path(), &["uuid", "-h"]);
    assert_eq!(out.code, Some(0));
    assert!(out.stdout.contains("--uuid"));
    assert!(out.stdout.contains("--namespace"));
    assert!(out.stdout.contains("--name"));

    // Direct uuid.main() and runpy.run_module("uuid", run_name="__main__")
    let out = c(
        dir.path(),
        "import sys, uuid, runpy\n\
         sys.argv = ['uuid.py', '-u', 'uuid5', '-n', '@dns', '-N', 'python.org']\n\
         uuid.main()\n\
         runpy.run_module('uuid', run_name='__main__')\n",
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(
        out.stdout,
        "886313e1-3b8a-5372-9b90-0c9aee199e5d\n886313e1-3b8a-5372-9b90-0c9aee199e5d\n"
    );
}

// ============================================================================
// 2. tokenize
// ============================================================================

#[test]
fn cli_tokenize_file_stdin_exact_and_errors() {
    let dir = TempDir::new("tokenize");
    let src_path = dir.write("expr.py", "x = 1 + 2\n");
    let src_str = src_path.to_string_lossy().into_owned();

    // Default file tokenization uses generic OP token type and includes ENCODING.
    let out = m(dir.path(), &["tokenize", &src_str]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stdout.contains("ENCODING"), "stdout:\n{}", out.stdout);
    assert!(out.stdout.contains("OP"), "stdout:\n{}", out.stdout);
    assert!(out.stdout.contains("'x'"), "stdout:\n{}", out.stdout);
    assert!(out.stdout.contains("ENDMARKER"), "stdout:\n{}", out.stdout);

    // -e / --exact reports exact token names (EQUAL, PLUS).
    let out = m(dir.path(), &["tokenize", "-e", &src_str]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stdout.contains("EQUAL"), "stdout:\n{}", out.stdout);
    assert!(out.stdout.contains("PLUS"), "stdout:\n{}", out.stdout);

    // Stdin tokenization (defaults to stdin when no filename is given).
    let out = m_stdin(dir.path(), &["tokenize", "-e"], b"a = 42\n");
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stdout.contains("1,0-1,1:"), "stdout:\n{}", out.stdout);
    assert!(out.stdout.contains("EQUAL"), "stdout:\n{}", out.stdout);
    assert!(out.stdout.contains("'42'"), "stdout:\n{}", out.stdout);

    // Missing file -> exit 1 with error: on stderr.
    let out = m(dir.path(), &["tokenize", "does_not_exist_12345.py"]);
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr.starts_with("error: "),
        "expected 'error: ' prefix, got: {}",
        out.stderr
    );

    // TokenError (unclosed multiline string) -> exit 1 with filename:line:col: error:.
    let bad_path = dir.write("bad.py", "x = '''unterminated\n");
    let bad_str = bad_path.to_string_lossy().into_owned();
    let out = m(dir.path(), &["tokenize", &bad_str]);
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr.contains(": error: "),
        "expected location error, got: {}",
        out.stderr
    );

    // Help
    let out = m(dir.path(), &["tokenize", "-h"]);
    assert_eq!(out.code, Some(0));
    assert!(out.stdout.contains("usage: python -m tokenize"));
}

// ============================================================================
// 3. inspect
// ============================================================================

#[test]
fn cli_inspect_details_source_and_errors() {
    let dir = TempDir::new("inspect");
    dir.write(
        "sample_mod.py",
        "def greet(name):\n    return f'hi {name}'\n\nclass Box:\n    pass\n",
    );
    dir.write("sample_pkg/__init__.py", "VALUE = 1\n");

    // Builtin module -> exit 1 with exact CPython message on stderr.
    let out = m(dir.path(), &["inspect", "--details", "builtins"]);
    assert_eq!(out.code, Some(1));
    assert_eq!(out.stderr, "Can't get info for builtin modules.\n");

    // Missing module -> exit 2 with exact CPython format on stderr.
    let out = m(dir.path(), &["inspect", "nonexistent_mod_u22a"]);
    assert_eq!(out.code, Some(2));
    assert!(
        out.stderr
            .starts_with("Failed to import nonexistent_mod_u22a (ModuleNotFoundError:"),
        "stderr: {}",
        out.stderr
    );

    // --details on a filesystem module
    let out = m(dir.path(), &["inspect", "--details", "sample_mod"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("Target: sample_mod\n"),
        "stdout:\n{}",
        out.stdout
    );
    assert!(out.stdout.contains("Origin: "), "stdout:\n{}", out.stdout);
    assert!(
        out.stdout.contains("sample_mod.py"),
        "stdout:\n{}",
        out.stdout
    );
    assert!(out.stdout.contains("Cached: "), "stdout:\n{}", out.stdout);
    assert!(out.stdout.contains("Loader: "), "stdout:\n{}", out.stdout);

    // --details on a package prints Submodule search path
    let out = m(dir.path(), &["inspect", "--details", "sample_pkg"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("Submodule search path: "),
        "stdout:\n{}",
        out.stdout
    );

    // --details on module:qualname prints Line:
    let out = m(dir.path(), &["inspect", "--details", "sample_mod:greet"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("Target: sample_mod:greet\n"),
        "stdout:\n{}",
        out.stdout
    );
    assert!(out.stdout.contains("Line: 0\n"), "stdout:\n{}", out.stdout);

    // Without --details prints source code of the target object
    let out = m(dir.path(), &["inspect", "sample_mod:greet"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "def greet(name):\n    return f'hi {name}'\n\n");
}

// ============================================================================
// 4. sysconfig
// ============================================================================

#[test]
fn cli_sysconfig_output_and_runpy() {
    let dir = TempDir::new("sysconfig");
    let out = m(dir.path(), &["sysconfig"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.starts_with("Platform: \""),
        "stdout:\n{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("Python version: \"3.12\"\n"),
        "stdout:\n{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("Current installation scheme: \""),
        "stdout:\n{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("\nPaths: \n\t"),
        "stdout:\n{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("\nVariables: \n\t"),
        "stdout:\n{}",
        out.stdout
    );

    // Verify runpy.run_module("sysconfig", run_name="__main__") matches -m sysconfig.
    let out_runpy = c(
        dir.path(),
        "import runpy\nrunpy.run_module('sysconfig', run_name='__main__')\n",
    );
    assert_eq!(out_runpy.code, Some(0), "stderr: {}", out_runpy.stderr);
    assert_eq!(out_runpy.stdout, out.stdout);
}

// ============================================================================
// 5. platform
// ============================================================================

#[test]
fn cli_platform_flags_and_parity() {
    let dir = TempDir::new("platform");

    let expected = c(
        dir.path(),
        "import platform\n\
         print(platform.platform(True, False))\n\
         print(platform.platform(True, True))\n\
         print(platform.platform(False, False))\n\
         print(platform.platform(False, True))\n",
    );
    assert_eq!(expected.code, Some(0), "stderr: {}", expected.stderr);
    let lines: Vec<&str> = expected.stdout.lines().collect();
    assert_eq!(lines.len(), 4);

    let out_default = m(dir.path(), &["platform"]);
    assert_eq!(out_default.code, Some(0));
    assert_eq!(out_default.stdout.trim(), lines[0]);

    let out_terse = m(dir.path(), &["platform", "--terse"]);
    assert_eq!(out_terse.code, Some(0));
    assert_eq!(out_terse.stdout.trim(), lines[1]);

    let out_terse_bare = m(dir.path(), &["platform", "terse"]);
    assert_eq!(out_terse_bare.code, Some(0));
    assert_eq!(out_terse_bare.stdout.trim(), lines[1]);

    let out_nonaliased = m(dir.path(), &["platform", "--nonaliased"]);
    assert_eq!(out_nonaliased.code, Some(0));
    assert_eq!(out_nonaliased.stdout.trim(), lines[2]);

    let out_both = m(dir.path(), &["platform", "terse", "nonaliased"]);
    assert_eq!(out_both.code, Some(0));
    assert_eq!(out_both.stdout.trim(), lines[3]);
}

// ============================================================================
// 6. mimetypes
// ============================================================================

#[test]
fn cli_mimetypes_options_and_help() {
    let dir = TempDir::new("mimetypes");

    let out = m(dir.path(), &["mimetypes", "index.html", "archive.tar.gz"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(
        out.stdout,
        "type: text/html encoding: None\ntype: application/x-tar encoding: gzip\n"
    );

    let out = m(dir.path(), &["mimetypes", "-e", "text/html"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.trim().starts_with('.'),
        "expected extension, got: {:?}",
        out.stdout
    );

    // -l / --lenient searches non-standard (strict=False) types. Register a
    // synthetic strict=False type so host /etc/mime.types or Windows Registry
    // entries cannot mask the strict-vs-lenient distinction.
    let out_lenient = c(
        dir.path(),
        concat!(
            "import sys, mimetypes\n",
            "mimetypes.add_type('application/x-u22a-lenient', '.u22alenient', strict=False)\n",
            "sys.argv = ['mimetypes.py', 'sample.u22alenient']\n",
            "mimetypes._main()\n",
            "sys.argv = ['mimetypes.py', '-l', 'sample.u22alenient']\n",
            "mimetypes._main()\n",
            "sys.argv = ['mimetypes.py', '-l', '-e', 'application/x-u22a-lenient']\n",
            "mimetypes._main()\n",
        ),
    );
    assert_eq!(out_lenient.code, Some(0), "stderr: {}", out_lenient.stderr);
    assert_eq!(
        out_lenient.stdout,
        "I don't know anything about type sample.u22alenient\n\
         type: application/x-u22a-lenient encoding: None\n\
         .u22alenient\n"
    );

    let out = m(dir.path(), &["mimetypes", "file.unknownext_xyz"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(
        out.stdout,
        "I don't know anything about type file.unknownext_xyz\n"
    );

    let out = m(dir.path(), &["mimetypes", "-h"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stdout.contains("Usage: mimetypes.py [options] type"));

    let out = m(dir.path(), &["mimetypes", "--no-such-flag"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stdout.contains("Usage: mimetypes.py [options] type"));
}

// ============================================================================
// 7. symtable
// ============================================================================

#[test]
fn cli_symtable_file_and_default() {
    let dir = TempDir::new("symtable");
    let sample = dir.write("sym.py", "x = 1\ndef compute(a):\n    return a + x\n");
    let sample_str = sample.to_string_lossy().into_owned();

    let out = m(dir.path(), &["symtable", &sample_str]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("<symbol 'x'> True False\n"),
        "stdout:\n{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("<symbol 'compute'> True True\n"),
        "stdout:\n{}",
        out.stdout
    );

    // No-arg invocation succeeds cleanly.
    let out = m(dir.path(), &["symtable"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stdout.contains("<symbol '"), "stdout:\n{}", out.stdout);

    // Nonexistent file fails.
    let out = m(dir.path(), &["symtable", "missing_sym_file.py"]);
    assert_ne!(out.code, Some(0));
}

// ============================================================================
// 8. pyclbr
// ============================================================================

#[test]
fn cli_pyclbr_file_and_module() {
    let dir = TempDir::new("pyclbr");
    let sample = dir.write(
        "browse_me.py",
        "class Alpha:\n    def first(self):\n        pass\n\nclass Beta(Alpha):\n    def second(self):\n        pass\n\ndef top_fn():\n    pass\n",
    );
    let sample_str = sample.to_string_lossy().into_owned();

    let out_file = m(dir.path(), &["pyclbr", &sample_str]);
    assert_eq!(out_file.code, Some(0), "stderr: {}", out_file.stderr);
    assert!(
        out_file
            .stdout
            .contains("class Alpha [] 1\n  def first 2\n"),
        "stdout:\n{}",
        out_file.stdout
    );
    assert!(
        out_file.stdout.contains("class Beta ["),
        "stdout:\n{}",
        out_file.stdout
    );
    assert!(
        out_file.stdout.contains("  def second 6\n"),
        "stdout:\n{}",
        out_file.stdout
    );
    assert!(
        out_file.stdout.contains("def top_fn 9\n"),
        "stdout:\n{}",
        out_file.stdout
    );

    // Also works by module name in cwd.
    let out_mod = m(dir.path(), &["pyclbr", "browse_me"]);
    assert_eq!(out_mod.code, Some(0), "stderr: {}", out_mod.stderr);
    assert!(
        out_mod.stdout.contains("class Alpha [] 1\n  def first 2\n"),
        "stdout:\n{}",
        out_mod.stdout
    );
    assert!(
        out_mod.stdout.contains("def top_fn 9\n"),
        "stdout:\n{}",
        out_mod.stdout
    );
}

// ============================================================================
// 9. modulefinder
// ============================================================================

#[test]
fn cli_modulefinder_script_and_options() {
    let dir = TempDir::new("modulefinder");
    dir.write("dep_mod.py", "ANSWER = 42\n");
    dir.write("entry.py", "import dep_mod\nimport missing_xyz_mod\n");

    let out = m(dir.path(), &["modulefinder", "-q", "entry.py"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stdout.contains("Name"), "stdout:\n{}", out.stdout);
    assert!(out.stdout.contains("m __main__"), "stdout:\n{}", out.stdout);
    assert!(out.stdout.contains("m dep_mod"), "stdout:\n{}", out.stdout);
    assert!(
        out.stdout
            .contains("? missing_xyz_mod imported from __main__"),
        "stdout:\n{}",
        out.stdout
    );

    // -x excludes a module from missing report.
    let out = m(
        dir.path(),
        &["modulefinder", "-q", "-x", "missing_xyz_mod", "entry.py"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        !out.stdout.contains("missing_xyz_mod"),
        "expected excluded module to be omitted:\n{}",
        out.stdout
    );

    // Invalid option prints getopt message and returns cleanly (CPython test() behavior).
    let out = m(dir.path(), &["modulefinder", "-Z"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("option -Z not recognized"),
        "stdout:\n{}",
        out.stdout
    );
}

// ============================================================================
// 10. pickletools
// ============================================================================

#[test]
fn cli_pickletools_disassemble_options_and_test() {
    let dir = TempDir::new("pickletools");
    let p1 = dir.join("one.pkl");
    let p2 = dir.join("two.pkl");
    let out_file = dir.join("dis.txt");

    let setup = c(
        dir.path(),
        &format!(
            "import pickle\n\
             open({p1:?}, 'wb').write(pickle.dumps([1, 2], protocol=4))\n\
             open({p2:?}, 'wb').write(pickle.dumps({{'k': 'v'}}, protocol=4))\n"
        ),
    );
    assert_eq!(setup.code, Some(0), "stderr: {}", setup.stderr);

    // No args prints help and exits 0.
    let out = m(dir.path(), &["pickletools"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("disassemble one or more pickle files"),
        "stdout:\n{}",
        out.stdout
    );

    // Single file disassembly with -a (annotate) and -l 2 (indentlevel).
    let p1_s = p1.to_string_lossy().into_owned();
    let p2_s = p2.to_string_lossy().into_owned();
    let out_s = out_file.to_string_lossy().into_owned();

    let out = m(dir.path(), &["pickletools", "-a", "-l", "2", &p1_s]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("PROTO      4"),
        "stdout:\n{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("Protocol version indicator."),
        "stdout:\n{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("highest protocol among opcodes = 4\n"),
        "stdout:\n{}",
        out.stdout
    );

    // Multiple files with custom preamble, -m (memo), and -o (output file).
    let out = m(
        dir.path(),
        &[
            "pickletools",
            "-m",
            "-p",
            "*** {name} ***",
            "-o",
            &out_s,
            &p1_s,
            &p2_s,
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stdout.is_empty(), "expected empty stdout with -o");
    let written = std::fs::read_to_string(&out_file)
        .expect("read -o output")
        .replace("\r\n", "\n");
    assert!(
        written.contains(&format!("*** {p1_s} ***\n")),
        "written:\n{written}"
    );
    assert!(
        written.contains(&format!("*** {p2_s} ***\n")),
        "written:\n{written}"
    );

    // -t self-test exits 0.
    let out = m(dir.path(), &["pickletools", "-t"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
}

// ============================================================================
// 11. http.cookies
// ============================================================================

#[test]
fn cli_http_cookies_exits_cleanly() {
    let dir = TempDir::new("http_cookies");
    let out = m(dir.path(), &["http.cookies"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "");

    let out = c(
        dir.path(),
        "import runpy\n\
         ns = runpy.run_module('http.cookies', run_name='__main__')\n\
         assert 'SimpleCookie' in ns and 'BaseCookie' in ns and 'Morsel' in ns\n\
         print('ok')\n",
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "ok\n");
}

// ============================================================================
// 12. encodings.rot_13
// ============================================================================

#[test]
fn cli_encodings_rot_13_filter_and_api() {
    let dir = TempDir::new("rot13");
    let out = m_stdin(dir.path(), &["encodings.rot_13"], b"Hello, Python 3.12!\n");
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "Uryyb, Clguba 3.12!\n");

    // Round-trip
    let round = m_stdin(dir.path(), &["encodings.rot_13"], out.stdout.as_bytes());
    assert_eq!(round.code, Some(0), "stderr: {}", round.stderr);
    assert_eq!(round.stdout, "Hello, Python 3.12!\n");

    // Direct rot13(infile, outfile) API
    let out = c(
        dir.path(),
        "import io, encodings.rot_13 as r13\n\
         buf = io.StringIO()\n\
         r13.rot13(io.StringIO('Abc Xyz'), buf)\n\
         print(buf.getvalue())\n",
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "Nop Klm\n");
}

// ============================================================================
// 13. this
// ============================================================================

#[test]
fn cli_this_prints_zen_of_python() {
    let dir = TempDir::new("this");
    let out = m(dir.path(), &["this"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout
            .starts_with("The Zen of Python, by Tim Peters\n\nBeautiful is better than ugly.\n"),
        "stdout:\n{}",
        out.stdout
    );
    assert!(
        out.stdout
            .ends_with("Namespaces are one honking great idea -- let's do more of those!\n"),
        "stdout:\n{}",
        out.stdout
    );

    // runpy.run_module("this") prints even when `this` was already imported.
    let out = c(
        dir.path(),
        concat!(
            "import io, contextlib, this, runpy\n",
            "buf = io.StringIO()\n",
            "with contextlib.redirect_stdout(buf):\n",
            "    ns = runpy.run_module('this', run_name='__main__')\n",
            "assert 'Beautiful is better than ugly.' in buf.getvalue()\n",
            "assert 's' in ns and 'd' in ns\n",
            "print('ok')\n",
        ),
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stdout.ends_with("ok\n"), "stdout:\n{}", out.stdout);
}

// ============================================================================
// 14. string
// ============================================================================

#[test]
fn cli_string_exits_cleanly() {
    let dir = TempDir::new("string");
    let out = m(dir.path(), &["string"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "");

    let out = c(
        dir.path(),
        "import runpy\n\
         ns = runpy.run_module('string', run_name='__main__')\n\
         assert 'Template' in ns and 'Formatter' in ns and 'ascii_letters' in ns\n\
         print('ok')\n",
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "ok\n");
}

// ============================================================================
// 15. heapq
// ============================================================================

#[test]
fn cli_heapq_runs_doctests() {
    let dir = TempDir::new("heapq");
    let out = m(dir.path(), &["heapq"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "TestResults(failed=0, attempted=2)\n");
}

// ============================================================================
// 16. webbrowser (STRICTLY SAFE: help/error exits + mocked webbrowser.open)
// ============================================================================

#[test]
fn cli_webbrowser_help_errors_and_mocked_open() {
    let dir = TempDir::new("webbrowser");

    // -h / --help print usage to stderr and exit 0 without calling open().
    for flag in ["-h", "--help"] {
        let out = m(dir.path(), &["webbrowser", flag]);
        assert_eq!(out.code, Some(0), "flag={flag} stderr: {}", out.stderr);
        assert!(out.stdout.is_empty());
        assert!(
            out.stderr
                .contains("Usage: webbrowser.py [-n | -t | -h] url"),
            "stderr: {}",
            out.stderr
        );
    }

    // Missing URL prints usage to stderr and exits 1 without calling open().
    let out = m(dir.path(), &["webbrowser"]);
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr
            .contains("Usage: webbrowser.py [-n | -t | -h] url"),
        "stderr: {}",
        out.stderr
    );

    // Invalid option prints getopt error + usage to stderr and exits 1.
    let out = m(dir.path(), &["webbrowser", "--unknown-flag"]);
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr.contains("--unknown-flag"),
        "stderr: {}",
        out.stderr
    );
    assert!(
        out.stderr
            .contains("Usage: webbrowser.py [-n | -t | -h] url"),
        "stderr: {}",
        out.stderr
    );

    // Mocked webbrowser.open: verify default (0), -n (1), -t (2), and runpy.
    let out = c(
        dir.path(),
        concat!(
            "import io, sys, contextlib, webbrowser, runpy\n",
            "calls = []\n",
            "webbrowser.open = lambda url, new=0: calls.append((url, new))\n",
            "for argv, expected in [\n",
            "    (['webbrowser.py', 'https://example.com'], ('https://example.com', 0)),\n",
            "    (['webbrowser.py', '-n', 'https://example.com/win'], ('https://example.com/win', 1)),\n",
            "    (['webbrowser.py', '-t', 'https://example.com/tab'], ('https://example.com/tab', 2)),\n",
            "]:\n",
            "    sys.argv = argv\n",
            "    buf = io.StringIO()\n",
            "    with contextlib.redirect_stdout(buf):\n",
            "        webbrowser.main()\n",
            "    assert buf.getvalue() == '\\a\\n', repr(buf.getvalue())\n",
            "    assert calls[-1] == expected, (calls[-1], expected)\n",
            "sys.argv = ['webbrowser.py', '-t', 'https://example.com/runpy']\n",
            "buf = io.StringIO()\n",
            "with contextlib.redirect_stdout(buf):\n",
            "    runpy.run_module('webbrowser', run_name='__main__')\n",
            "assert buf.getvalue() == '\\a\\n'\n",
            "assert calls[-1] == ('https://example.com/runpy', 2)\n",
            "print('ok', len(calls))\n",
        ),
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "ok 4\n");
}

// ============================================================================
// 17. wsgiref.simple_server (STRICTLY MOCKED — ZERO browser launches!)
// ============================================================================

#[test]
fn cli_wsgiref_simple_server_mocked() {
    let dir = TempDir::new("wsgiref_simple_server");

    // 1. Fully mocked server & browser via runpy.run_module.
    let out = c(
        dir.path(),
        concat!(
            "import webbrowser, wsgiref.simple_server as ss, runpy\n",
            "events = []\n",
            "class FakeSock:\n",
            "    def getsockname(self):\n",
            "        return ('127.0.0.1', 18000)\n",
            "class FakeServer:\n",
            "    socket = FakeSock()\n",
            "    def __enter__(self):\n",
            "        events.append('enter')\n",
            "        return self\n",
            "    def __exit__(self, exc_type, exc_val, exc_tb):\n",
            "        events.append(('exit', exc_type is None))\n",
            "        return False\n",
            "    def handle_request(self):\n",
            "        events.append('handle_request')\n",
            "def fake_make_server(host, port, app):\n",
            "    events.append(('make_server', host, port, app is ss.demo_app))\n",
            "    return FakeServer()\n",
            "ss.make_server = fake_make_server\n",
            "webbrowser.open = lambda url: events.append(('open', url))\n",
            "runpy.run_module('wsgiref.simple_server', run_name='__main__')\n",
            "assert events == [\n",
            "    ('make_server', '', 8000, True),\n",
            "    'enter',\n",
            "    ('open', 'http://localhost:8000/xyz?abc'),\n",
            "    'handle_request',\n",
            "    ('exit', True),\n",
            "], events\n",
            "print('mock-ok')\n",
        ),
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout
            .contains("Serving HTTP on 127.0.0.1 port 18000 ...\n"),
        "stdout:\n{}",
        out.stdout
    );
    assert!(out.stdout.ends_with("mock-ok\n"), "stdout:\n{}", out.stdout);

    // 2. Real loopback ephemeral server (port 0) with mocked webbrowser.open
    //    that triggers a single local HTTP request to demo_app.
    let out = c(
        dir.path(),
        concat!(
            "import socket, threading, webbrowser, wsgiref.simple_server as ss, runpy\n",
            "orig_make_server = ss.make_server\n",
            "opened = []\n",
            "received = []\n",
            "bound_port = []\n",
            "threads = []\n",
            "def ephemeral_make_server(host, port, app):\n",
            "    srv = orig_make_server('127.0.0.1', 0, app)\n",
            "    bound_port.append(srv.socket.getsockname()[1])\n",
            "    return srv\n",
            "def fake_open(url):\n",
            "    opened.append(url)\n",
            "    port = bound_port[0]\n",
            "    def fetch():\n",
            "        with socket.create_connection(('127.0.0.1', port), timeout=5) as s:\n",
            "            s.sendall(b'GET /xyz?abc HTTP/1.0\\r\\nHost: localhost\\r\\n\\r\\n')\n",
            "            chunks = []\n",
            "            while True:\n",
            "                chunk = s.recv(4096)\n",
            "                if not chunk:\n",
            "                    break\n",
            "                chunks.append(chunk)\n",
            "            received.append(b''.join(chunks).decode('utf-8', 'replace'))\n",
            "    t = threading.Thread(target=fetch)\n",
            "    t.start()\n",
            "    threads.append(t)\n",
            "    return True\n",
            "ss.make_server = ephemeral_make_server\n",
            "webbrowser.open = fake_open\n",
            "runpy.run_module('wsgiref.simple_server', run_name='__main__')\n",
            "for t in threads:\n",
            "    t.join(timeout=5)\n",
            "assert opened == ['http://localhost:8000/xyz?abc'], opened\n",
            "assert received and 'Hello world!' in received[0], received\n",
            "assert 'QUERY_STRING' in received[0] and \"'abc'\" in received[0], received\n",
            "print('loopback-ok')\n",
        ),
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("Serving HTTP on 127.0.0.1 port "),
        "stdout:\n{}",
        out.stdout
    );
    assert!(
        out.stdout.ends_with("loopback-ok\n"),
        "stdout:\n{}",
        out.stdout
    );
}
