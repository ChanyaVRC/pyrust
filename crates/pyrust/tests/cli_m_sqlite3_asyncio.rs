//! End-to-end `pyrust -m sqlite3`, `pyrust -m asyncio`, `runpy.run_module`,
//! and direct submodule import tests (issue #3902, U22b).
//!
//! Expected exit codes, usage text, banners, prompts, and outputs were verified
//! against CPython 3.12.3. Assertions normalize line endings and handle
//! Windows/Linux platform differences (`CTRL-Z` vs `CTRL-D`, `sys.platform`).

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
        path.push(format!("pyrust_u22b_{tag}_{}_{}", std::process::id(), n));
        std::fs::create_dir_all(&path).expect("create temporary test directory");
        Self(path)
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

fn c_stdin(cwd: &Path, code: &str, stdin: &[u8]) -> Run {
    run_in(cwd, &["-c", code], stdin)
}

fn sqlite_version(cwd: &Path) -> String {
    let r = c(cwd, "import sqlite3; print(sqlite3.sqlite_version)");
    assert_eq!(r.code, Some(0), "stderr: {}", r.stderr);
    r.stdout.trim().to_string()
}

// ============================================================================
// 1. `pyrust -m sqlite3`
// ============================================================================

#[test]
fn cli_sqlite3_version_and_help() {
    let dir = TempDir::new("sqlite3_ver_help");
    let ver = sqlite_version(dir.path());

    for flag in ["-v", "--version"] {
        let r = m(dir.path(), &["sqlite3", flag]);
        assert_eq!(r.code, Some(0), "flag={flag}, stderr={}", r.stderr);
        assert_eq!(r.stdout, format!("SQLite version {ver}\n"));
        assert!(r.stderr.is_empty(), "stderr={}", r.stderr);
    }

    for flag in ["-h", "--help"] {
        let r = m(dir.path(), &["sqlite3", flag]);
        assert_eq!(r.code, Some(0), "flag={flag}, stderr={}", r.stderr);
        assert!(
            r.stdout
                .contains("usage: python -m sqlite3 [-h] [-v] [filename] [sql]"),
            "stdout={}",
            r.stdout
        );
        assert!(
            r.stdout.contains("Python sqlite3 CLI"),
            "stdout={}",
            r.stdout
        );
        assert!(
            r.stdout.contains("Print underlying SQLite library version"),
            "stdout={}",
            r.stdout
        );
        assert!(r.stderr.is_empty(), "stderr={}", r.stderr);
    }
}

#[test]
fn cli_sqlite3_oneshot_memory_and_errors() {
    let dir = TempDir::new("sqlite3_oneshot");

    let r = m(dir.path(), &["sqlite3", ":memory:", "select 1+1"]);
    assert_eq!(r.code, Some(0), "stderr={}", r.stderr);
    assert_eq!(r.stdout, "(2,)\n");
    assert!(r.stderr.is_empty(), "stderr={}", r.stderr);

    // `-m sqlite3.__main__` works identically.
    let r = m(
        dir.path(),
        &["sqlite3.__main__", ":memory:", "select 6*7, 'ok'"],
    );
    assert_eq!(r.code, Some(0), "stderr={}", r.stderr);
    assert_eq!(r.stdout, "(42, 'ok')\n");
    assert!(r.stderr.is_empty(), "stderr={}", r.stderr);

    // Invalid SQL exits 1 and prints `<Type> (<sqlite_errorname>): <msg>` to stderr.
    let r = m(
        dir.path(),
        &["sqlite3", ":memory:", "select * from nonexistent"],
    );
    assert_eq!(r.code, Some(1), "stdout={}, stderr={}", r.stdout, r.stderr);
    assert!(r.stdout.is_empty(), "stdout={}", r.stdout);
    assert_eq!(
        r.stderr,
        "OperationalError (SQLITE_ERROR): no such table: nonexistent\n"
    );
}

#[test]
fn cli_sqlite3_file_persistence_and_autocommit() {
    let dir = TempDir::new("sqlite3_file");
    let db_path = dir.join("test.db");
    let db_str = db_path.to_str().expect("utf-8 temp path");

    // `isolation_level=None` commits each one-shot SQL statement automatically.
    let r = m(
        dir.path(),
        &[
            "sqlite3",
            db_str,
            "create table items(id integer, name text)",
        ],
    );
    assert_eq!(r.code, Some(0), "stderr={}", r.stderr);
    assert!(r.stdout.is_empty());

    let r = m(
        dir.path(),
        &[
            "sqlite3",
            db_str,
            "insert into items values (1, 'alpha'), (2, 'beta')",
        ],
    );
    assert_eq!(r.code, Some(0), "stderr={}", r.stderr);

    let r = m(
        dir.path(),
        &["sqlite3", db_str, "select id, name from items order by id"],
    );
    assert_eq!(r.code, Some(0), "stderr={}", r.stderr);
    assert_eq!(r.stdout, "(1, 'alpha')\n(2, 'beta')\n");
    assert!(r.stderr.is_empty());
}

#[test]
fn cli_sqlite3_piped_shell_multiline_dotcommands_and_error_recovery() {
    let dir = TempDir::new("sqlite3_shell");
    let ver = sqlite_version(dir.path());
    let eofkey = if cfg!(windows) { "CTRL-Z" } else { "CTRL-D" };

    // Multi-line SQL accumulation, dot-commands (`.version`, `.help`, `.quit`),
    // and SQLite error recovery without exiting the shell.
    let script = concat!(
        "create table kv(k text, v int);\n",
        "insert into kv values ('a', 10), ('b', 20);\n",
        "select\n",
        "  k, v\n",
        "from kv\n",
        "order by k;\n",
        "select * from missing_tbl;\n",
        ".version\n",
        ".help\n",
        ".quit\n",
        "select 999;\n",
    );
    let r = m_stdin(dir.path(), &["sqlite3", ":memory:"], script.as_bytes());
    assert_eq!(r.code, Some(0), "stdout={}, stderr={}", r.stdout, r.stderr);
    assert_eq!(
        r.stdout,
        format!(
            "sqlite> sqlite> sqlite>     ...     ...     ... ('a', 10)\n('b', 20)\nsqlite> sqlite> {ver}\nsqlite> Enter SQL code and press enter.\nsqlite> "
        )
    );
    assert_eq!(
        r.stderr,
        format!(
            "sqlite3 shell, running on SQLite version {ver}\n\
             Connected to a transient in-memory database\n\
             \n\
             Each command will be run using execute() on the cursor.\n\
             Type \".help\" for more information; type \".quit\" or {eofkey} to quit.\n\
             OperationalError (SQLITE_ERROR): no such table: missing_tbl\n"
        )
    );

    // Clean exit on EOF (no `.quit`).
    let r_eof = m_stdin(dir.path(), &["sqlite3"], b"select 3+4;\n");
    assert_eq!(r_eof.code, Some(0), "stderr={}", r_eof.stderr);
    assert_eq!(r_eof.stdout, "sqlite> (7,)\nsqlite> ");
    assert!(
        r_eof
            .stderr
            .contains(&format!("sqlite3 shell, running on SQLite version {ver}")),
        "stderr={}",
        r_eof.stderr
    );
}

#[test]
fn sqlite3_main_import_and_runpy() {
    let dir = TempDir::new("sqlite3_import_runpy");

    let r = c(
        dir.path(),
        concat!(
            "import code, sqlite3, sqlite3.__main__ as m\n",
            "assert sorted(k for k in dir(m) if not k.startswith('__')) == [\n",
            "    'ArgumentParser', 'InteractiveConsole', 'SqliteInteractiveConsole',\n",
            "    'dedent', 'execute', 'main', 'sqlite3', 'sys',\n",
            "]\n",
            "con = sqlite3.connect(':memory:')\n",
            "console = m.SqliteInteractiveConsole(con)\n",
            "assert isinstance(console, code.InteractiveConsole)\n",
            "m.execute(con, 'select 10 + 5')\n",
            "con.close()\n",
        ),
    );
    assert_eq!(r.code, Some(0), "stderr={}", r.stderr);
    assert_eq!(r.stdout, "(15,)\n");

    let r_runpy = c(
        dir.path(),
        "import runpy, sys; sys.argv = ['sqlite3', ':memory:', 'select 2+3']; runpy.run_module('sqlite3', run_name='__main__')",
    );
    assert_eq!(r_runpy.code, Some(0), "stderr={}", r_runpy.stderr);
    assert_eq!(r_runpy.stdout, "(5,)\n");
    assert!(r_runpy.stderr.is_empty(), "stderr={}", r_runpy.stderr);
}

// ============================================================================
// 2. `pyrust -m asyncio`
// ============================================================================

#[test]
fn cli_asyncio_top_level_await_and_variable_persistence() {
    let dir = TempDir::new("asyncio_await");
    let platform = if cfg!(windows) { "win32" } else { "linux" };

    let script = concat!(
        "await asyncio.sleep(0); print('ok')\n",
        "x = await asyncio.sleep(0, result=42)\n",
        "print(x)\n",
        "await asyncio.sleep(0, result=99)\n",
        "x + 8\n",
        "print(__name__, __package__)\n",
    );
    let r = m_stdin(dir.path(), &["asyncio"], script.as_bytes());
    assert_eq!(r.code, Some(0), "stdout={}, stderr={}", r.stdout, r.stderr);
    assert_eq!(
        r.stdout,
        ">>> ok\n>>> >>> 42\n>>> 99\n>>> 50\n>>> __main__ asyncio\n>>> "
    );
    assert!(r.stderr.starts_with("asyncio REPL "), "stderr={}", r.stderr);
    assert!(
        r.stderr.contains(&format!(" on {platform}\n")),
        "stderr={}",
        r.stderr
    );
    assert!(
        r.stderr
            .contains("Use \"await\" directly instead of \"asyncio.run()\".\n"),
        "stderr={}",
        r.stderr
    );
    assert!(
        r.stderr.contains(">>> import asyncio\n"),
        "stderr={}",
        r.stderr
    );
    assert!(
        r.stderr.ends_with("\nexiting asyncio REPL...\n"),
        "stderr={}",
        r.stderr
    );
}

#[test]
fn cli_asyncio_async_for_async_with_and_gather() {
    let dir = TempDir::new("asyncio_async_stmts");

    let script = concat!(
        "async def gen():\n",
        "    for i in range(3):\n",
        "        await asyncio.sleep(0)\n",
        "        yield i * 10\n",
        "\n",
        "out = []\n",
        "async for v in gen():\n",
        "    out.append(v)\n",
        "\n",
        "print(out)\n",
        "class CM:\n",
        "    async def __aenter__(self):\n",
        "        await asyncio.sleep(0)\n",
        "        return 'entered'\n",
        "    async def __aexit__(self, *a):\n",
        "        await asyncio.sleep(0)\n",
        "\n",
        "async with CM() as val:\n",
        "    print(val)\n",
        "\n",
        "print(await asyncio.gather(asyncio.sleep(0, result='a'), asyncio.sleep(0, result='b')))\n",
    );
    let r = m_stdin(dir.path(), &["asyncio"], script.as_bytes());
    assert_eq!(r.code, Some(0), "stdout={}, stderr={}", r.stdout, r.stderr);
    assert!(r.stdout.contains("[0, 10, 20]\n"), "stdout={}", r.stdout);
    assert!(r.stdout.contains("entered\n"), "stdout={}", r.stdout);
    assert!(r.stdout.contains("['a', 'b']\n"), "stdout={}", r.stdout);
    assert!(
        r.stderr.ends_with("\nexiting asyncio REPL...\n"),
        "stderr={}",
        r.stderr
    );
    assert!(!r.stderr.contains("Traceback"), "stderr={}", r.stderr);
}

#[test]
fn cli_asyncio_exception_and_syntax_error_recovery() {
    let dir = TempDir::new("asyncio_errors");

    let script = concat!(
        "1 / 0\n",
        "def (\n",
        "async def boom():\n",
        "    await asyncio.sleep(0)\n",
        "    raise ValueError('oops')\n",
        "\n",
        "await boom()\n",
        "print(await asyncio.sleep(0, result='recovered'))\n",
    );
    let r = m_stdin(dir.path(), &["asyncio"], script.as_bytes());
    assert_eq!(r.code, Some(0), "stdout={}, stderr={}", r.stdout, r.stderr);
    assert!(r.stdout.contains("recovered\n"), "stdout={}", r.stdout);
    assert!(
        r.stderr.contains("ZeroDivisionError: division by zero\n"),
        "stderr={}",
        r.stderr
    );
    assert!(r.stderr.contains("SyntaxError:"), "stderr={}", r.stderr);
    assert!(
        r.stderr.contains("ValueError: oops\n"),
        "stderr={}",
        r.stderr
    );
    assert!(
        !r.stderr.contains("Task exception was never retrieved"),
        "stderr={}",
        r.stderr
    );
    assert!(
        r.stderr.ends_with("\nexiting asyncio REPL...\n"),
        "stderr={}",
        r.stderr
    );
}

#[test]
fn cli_asyncio_clean_exit_codes() {
    let dir = TempDir::new("asyncio_exits");

    let r0 = m_stdin(dir.path(), &["asyncio"], b"exit()\n");
    assert_eq!(r0.code, Some(0), "stderr={}", r0.stderr);

    let r_quit = m_stdin(dir.path(), &["asyncio"], b"quit()\n");
    assert_eq!(r_quit.code, Some(0), "stderr={}", r_quit.stderr);

    let r5 = m_stdin(dir.path(), &["asyncio"], b"import sys; sys.exit(5)\n");
    assert_eq!(r5.code, Some(5), "stderr={}", r5.stderr);

    let r3 = m_stdin(
        dir.path(),
        &["asyncio"],
        b"import sys; await asyncio.sleep(0); sys.exit(3)\n",
    );
    assert_eq!(r3.code, Some(3), "stderr={}", r3.stderr);
}

#[test]
fn asyncio_main_import_and_runpy() {
    let dir = TempDir::new("asyncio_import_runpy");

    let r = c(
        dir.path(),
        concat!(
            "import asyncio, asyncio.__main__ as m, code, threading\n",
            "assert sorted(k for k in dir(m) if not k.startswith('__')) == [\n",
            "    'AsyncIOInteractiveConsole', 'REPLThread', 'ast', 'asyncio', 'code',\n",
            "    'concurrent', 'futures', 'inspect', 'sys', 'threading', 'types', 'warnings',\n",
            "]\n",
            "loop = asyncio.new_event_loop()\n",
            "try:\n",
            "    console = m.AsyncIOInteractiveConsole({'asyncio': asyncio}, loop)\n",
            "    assert isinstance(console, code.InteractiveConsole)\n",
            "    assert issubclass(m.REPLThread, threading.Thread)\n",
            "finally:\n",
            "    loop.close()\n",
            "print('ok')\n",
        ),
    );
    assert_eq!(r.code, Some(0), "stderr={}", r.stderr);
    assert_eq!(r.stdout, "ok\n");

    let r_runpy = c_stdin(
        dir.path(),
        "import runpy; runpy.run_module('asyncio', run_name='__main__')",
        b"x = await asyncio.sleep(0, result=77)\nprint(x)\n",
    );
    assert_eq!(r_runpy.code, Some(0), "stderr={}", r_runpy.stderr);
    assert_eq!(r_runpy.stdout, ">>> >>> 77\n>>> ");
    assert!(
        r_runpy.stderr.ends_with("\nexiting asyncio REPL...\n"),
        "stderr={}",
        r_runpy.stderr
    );

    let r_sub = m_stdin(
        dir.path(),
        &["asyncio.__main__"],
        b"print(await asyncio.sleep(0, result=123))\n",
    );
    assert_eq!(r_sub.code, Some(0), "stderr={}", r_sub.stderr);
    assert_eq!(r_sub.stdout, ">>> 123\n>>> ");
}
