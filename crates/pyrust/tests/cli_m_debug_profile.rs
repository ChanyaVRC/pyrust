//! End-to-end `pyrust -m <module>` tests for `cProfile`, `profile`, `trace`,
//! and `pdb` (issue #3883, U21).
//!
//! Expected exit codes, usage text, and behaviors were verified against
//! CPython 3.12.3. Assertions avoid locale- and platform-specific OS error
//! wording and line terminators so they pass on both Windows and Linux.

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
        path.push(format!("pyrust_u21_{tag}_{}_{}", std::process::id(), n));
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

// ── cProfile ────────────────────────────────────────────────────────────────

#[test]
fn cprofile_cli_profiles_scripts_modules_and_validates_options() {
    let dir = TempDir::new("cprofile");
    dir.write("sub/helper.py", "def double(n):\n    return n * 2\n");
    dir.write(
        "sub/work.py",
        "import sys\nimport helper\ndef compute(n):\n    return helper.double(sum(range(n)))\n\
         print('WORK', compute(10), sys.argv[1:])\n",
    );
    dir.write(
        "mod_target.py",
        "import sys\ndef greet(who):\n    return 'hi ' + who\nprint(greet(sys.argv[1]))\n",
    );

    let no_args = m(dir.path(), &["cProfile"]);
    assert_exit(&no_args, 2);
    assert!(
        no_args
            .stdout
            .starts_with("Usage: cProfile.py [-o output_file_path] [-s sort]"),
        "{}",
        no_args.stdout
    );

    let help = m(dir.path(), &["cProfile", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout
            .starts_with("Usage: cProfile.py [-o output_file_path] [-s sort]"),
        "{}",
        help.stdout
    );
    assert!(
        help.stdout.contains("-o OUTFILE, --outfile=OUTFILE"),
        "{}",
        help.stdout
    );
    assert!(
        help.stdout.contains("-s SORT, --sort=SORT"),
        "{}",
        help.stdout
    );
    assert!(
        help.stdout
            .contains("-m                    Profile a library module"),
        "{}",
        help.stdout
    );

    // Script mode with `-s calls`, sibling import via `sys.path[0]`, and script args.
    let run = m(
        dir.path(),
        &["cProfile", "-s", "calls", "sub/work.py", "alpha", "beta"],
    );
    assert_exit(&run, 0);
    assert!(
        run.stdout.contains("WORK 90 ['alpha', 'beta']\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("Ordered by: call count"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("(compute)"), "{}", run.stdout);
    assert!(run.stdout.contains("(double)"), "{}", run.stdout);

    // `-o` writes a stats file readable by `pstats.Stats` without printing stats.
    let dump = m(
        dir.path(),
        &["cProfile", "-o", "out.prof", "sub/work.py", "x"],
    );
    assert_exit(&dump, 0);
    assert_eq!(dump.stdout, "WORK 90 ['x']\n");
    assert!(dir.join("out.prof").is_file());
    let verify = run_in(
        dir.path(),
        &[
            "-c",
            "import pstats; st = pstats.Stats('out.prof'); \
             assert any(k[2] == 'compute' for k in st.stats); print('OK')",
        ],
        b"",
    );
    assert_exit(&verify, 0);
    assert_eq!(verify.stdout, "OK\n");

    // `-m` module mode.
    let mod_run = m(
        dir.path(),
        &["cProfile", "-s", "calls", "-m", "mod_target", "world"],
    );
    assert_exit(&mod_run, 0);
    assert!(mod_run.stdout.contains("hi world\n"), "{}", mod_run.stdout);
    assert!(mod_run.stdout.contains("(greet)"), "{}", mod_run.stdout);

    // Invalid `-s` choice and unknown option.
    let bad_sort = m(dir.path(), &["cProfile", "-s", "bogus", "sub/work.py"]);
    assert_exit(&bad_sort, 2);
    assert!(
        bad_sort
            .stderr
            .contains("option -s: invalid choice: 'bogus'"),
        "{}",
        bad_sort.stderr
    );

    let bad_opt = m(dir.path(), &["cProfile", "-c", "1+1"]);
    assert_exit(&bad_opt, 2);
    assert!(
        bad_opt.stderr.contains("no such option: -c"),
        "{}",
        bad_opt.stderr
    );
}

// ── profile ─────────────────────────────────────────────────────────────────

#[test]
fn profile_cli_profiles_scripts_modules_and_dumps_stats() {
    let dir = TempDir::new("profile");
    dir.write("sub/helper.py", "def triple(n):\n    return n * 3\n");
    dir.write(
        "sub/work.py",
        "import sys\nimport helper\ndef compute(n):\n    return helper.triple(sum(range(n)))\n\
         print('PROF', compute(6), sys.argv[1:])\n",
    );
    dir.write(
        "mod_target.py",
        "import sys\ndef tag(s):\n    return '[' + s + ']'\nprint(tag(sys.argv[1]))\n",
    );

    let no_args = m(dir.path(), &["profile"]);
    assert_exit(&no_args, 2);
    assert!(
        no_args
            .stdout
            .starts_with("Usage: profile.py [-o output_file_path] [-s sort]"),
        "{}",
        no_args.stdout
    );

    let help = m(dir.path(), &["profile", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout
            .starts_with("Usage: profile.py [-o output_file_path] [-s sort]"),
        "{}",
        help.stdout
    );
    assert!(
        help.stdout
            .contains("-m                    Profile a library module."),
        "{}",
        help.stdout
    );

    let run = m(
        dir.path(),
        &["profile", "-s", "calls", "sub/work.py", "arg1"],
    );
    assert_exit(&run, 0);
    assert!(run.stdout.contains("PROF 45 ['arg1']\n"), "{}", run.stdout);
    assert!(
        run.stdout.contains("Ordered by: call count"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("(compute)"), "{}", run.stdout);
    assert!(run.stdout.contains("(triple)"), "{}", run.stdout);

    let dump = m(
        dir.path(),
        &["profile", "-o", "py.prof", "sub/work.py", "z"],
    );
    assert_exit(&dump, 0);
    assert_eq!(dump.stdout, "PROF 45 ['z']\n");
    assert!(dir.join("py.prof").is_file());
    let verify = run_in(
        dir.path(),
        &[
            "-c",
            "import pstats; st = pstats.Stats('py.prof'); \
             assert any(k[2] == 'compute' for k in st.stats); print('OK')",
        ],
        b"",
    );
    assert_exit(&verify, 0);
    assert_eq!(verify.stdout, "OK\n");

    let mod_run = m(
        dir.path(),
        &["profile", "-s", "calls", "-m", "mod_target", "ok"],
    );
    assert_exit(&mod_run, 0);
    assert!(mod_run.stdout.contains("[ok]\n"), "{}", mod_run.stdout);
    assert!(mod_run.stdout.contains("(tag)"), "{}", mod_run.stdout);
}

// ── trace ───────────────────────────────────────────────────────────────────

#[test]
fn trace_cli_supports_count_trace_listfuncs_trackcalls_report_and_errors() {
    let dir = TempDir::new("trace");
    dir.write(
        "prog.py",
        "import sys\ndef branch(x):\n    if x > 0:\n        return x + 1\n    return -1\n\
         def main_fn():\n    return branch(5)\nprint('OUT', main_fn(), sys.argv[1:])\n",
    );
    dir.write(
        "mod_trace.py",
        "import sys\ndef ping():\n    return 'pong'\nprint(ping(), sys.argv[1:])\n",
    );

    let help = m(dir.path(), &["trace", "-h"]);
    assert_exit(&help, 0);
    assert!(
        help.stdout.starts_with("usage: trace.py [-h] [--version]"),
        "{}",
        help.stdout
    );
    assert!(help.stdout.contains("Main options:"), "{}", help.stdout);
    assert!(help.stdout.contains("Modifiers:"), "{}", help.stdout);
    assert!(help.stdout.contains("Filters:"), "{}", help.stdout);

    let version = m(dir.path(), &["trace", "--version"]);
    assert_exit(&version, 0);
    assert_eq!(version.stdout, "trace 2.0\n");

    // Validation errors match CPython 3.12.3 exit code 2 and message.
    let no_args = m(dir.path(), &["trace"]);
    assert_exit(&no_args, 2);
    assert!(
        no_args.stderr.contains(
            "must specify one of --trace, --count, --report, --listfuncs, or --trackcalls"
        ),
        "{}",
        no_args.stderr
    );
    let report_no_file = m(dir.path(), &["trace", "-r"]);
    assert_exit(&report_no_file, 2);
    assert!(
        report_no_file
            .stderr
            .contains("-r/--report requires -f/--file"),
        "{}",
        report_no_file.stderr
    );
    let conflict = m(dir.path(), &["trace", "-l", "-c", "prog.py"]);
    assert_exit(&conflict, 2);
    assert!(
        conflict
            .stderr
            .contains("cannot specify both --listfuncs and (--trace or --count)"),
        "{}",
        conflict.stderr
    );
    let summary_bad = m(dir.path(), &["trace", "-s", "-t", "prog.py"]);
    assert_exit(&summary_bad, 2);
    assert!(
        summary_bad
            .stderr
            .contains("--summary can only be used with --count or --report"),
        "{}",
        summary_bad.stderr
    );
    let no_prog = m(dir.path(), &["trace", "-c"]);
    assert_exit(&no_prog, 2);
    assert!(
        no_prog
            .stderr
            .contains("progname is missing: required with the main options"),
        "{}",
        no_prog.stderr
    );

    // `--count --missing --summary -C coverdir` + `-f counts.pkl`.
    let count = m(
        dir.path(),
        &[
            "trace",
            "--count",
            "-m",
            "-s",
            "-C",
            "cover",
            "-f",
            "counts.pkl",
            "prog.py",
            "a1",
        ],
    );
    assert_exit(&count, 0);
    assert!(count.stdout.contains("OUT 6 ['a1']\n"), "{}", count.stdout);
    assert!(
        count.stdout.contains("lines   cov%   module   (path)\n"),
        "{}",
        count.stdout
    );
    let cover_text = std::fs::read_to_string(dir.join("cover/prog.cover")).expect("prog.cover");
    assert!(
        cover_text.contains("    1:         return x + 1"),
        "{cover_text}"
    );
    assert!(cover_text.contains(">>>>>>     return -1"), "{cover_text}");
    assert!(dir.join("counts.pkl").is_file());

    // `--report -f counts.pkl -s -C cover2`.
    let report = m(
        dir.path(),
        &["trace", "-r", "-f", "counts.pkl", "-s", "-C", "cover2"],
    );
    assert_exit(&report, 0);
    assert!(
        report.stdout.contains("lines   cov%   module   (path)\n"),
        "{}",
        report.stdout
    );
    assert!(dir.join("cover2/prog.cover").is_file());

    // `--trace` and `--timing`.
    let traced = m(dir.path(), &["trace", "-t", "-g", "prog.py"]);
    assert_exit(&traced, 0);
    assert!(
        traced
            .stdout
            .contains(" --- modulename: prog, funcname: branch\n"),
        "{}",
        traced.stdout
    );
    assert!(
        traced.stdout.contains("prog.py(4):         return x + 1\n"),
        "{}",
        traced.stdout
    );

    // `--listfuncs`.
    let funcs = m(dir.path(), &["trace", "--listfuncs", "prog.py"]);
    assert_exit(&funcs, 0);
    assert!(
        funcs.stdout.contains("\nfunctions called:\n"),
        "{}",
        funcs.stdout
    );
    assert!(
        funcs
            .stdout
            .contains("modulename: prog, funcname: branch\n"),
        "{}",
        funcs.stdout
    );
    assert!(
        funcs
            .stdout
            .contains("modulename: prog, funcname: main_fn\n"),
        "{}",
        funcs.stdout
    );

    // `--trackcalls`.
    let callers = m(dir.path(), &["trace", "--trackcalls", "prog.py"]);
    assert_exit(&callers, 0);
    assert!(
        callers.stdout.contains("\ncalling relationships:\n"),
        "{}",
        callers.stdout
    );
    assert!(
        callers.stdout.contains("prog.main_fn -> prog.branch\n"),
        "{}",
        callers.stdout
    );

    // `--module`.
    let mod_run = m(
        dir.path(),
        &["trace", "--module", "--listfuncs", "mod_trace", "extra"],
    );
    assert_exit(&mod_run, 0);
    assert!(
        mod_run.stdout.contains("pong ['extra']\n"),
        "{}",
        mod_run.stdout
    );
    assert!(
        mod_run
            .stdout
            .contains("modulename: mod_trace, funcname: ping\n"),
        "{}",
        mod_run.stdout
    );

    // Missing file exits 1 with CPython's message prefix.
    let missing = m(dir.path(), &["trace", "-c", "missing_script.py"]);
    assert_exit(&missing, 1);
    assert!(
        missing
            .stderr
            .contains("Cannot run file 'missing_script.py' because:"),
        "{}",
        missing.stderr
    );
}

// ── pdb ─────────────────────────────────────────────────────────────────────

#[test]
fn pdb_cli_supports_script_module_commands_postmortem_and_errors() {
    let dir = TempDir::new("pdb");
    dir.write(
        "script.py",
        "import sys\nx = 21\ny = x * 2\nprint('VAL', y, sys.argv[1:])\n",
    );
    dir.write(
        "mod_dbg.py",
        "import sys\nval = 7\nprint('MOD_DBG', val, sys.argv[1:])\n",
    );
    dir.write("crash.py", "secret = 123\nraise ValueError('kaboom')\n");
    dir.write("exits.py", "import sys\nprint('exiting')\nsys.exit(4)\n");
    dir.write("bad.py", "def (:\n");
    dir.write("subdir/placeholder.txt", "x");

    // No args and `-h` without target both exit 2 in CPython 3.12.3.
    let no_args = m(dir.path(), &["pdb"]);
    assert_exit(&no_args, 2);
    assert!(
        no_args
            .stdout
            .starts_with("usage: pdb.py [-c command] ... [-m module | pyfile] [arg] ..."),
        "{}",
        no_args.stdout
    );
    let help_no_target = m(dir.path(), &["pdb", "-h"]);
    assert_exit(&help_no_target, 2);
    assert!(
        help_no_target
            .stdout
            .starts_with("usage: pdb.py [-c command] ..."),
        "{}",
        help_no_target.stdout
    );

    // `-h` with target exits 0.
    let help_with_target = m(dir.path(), &["pdb", "-h", "script.py"]);
    assert_exit(&help_with_target, 0);
    assert!(
        help_with_target
            .stdout
            .starts_with("usage: pdb.py [-c command] ..."),
        "{}",
        help_with_target.stdout
    );

    // `-c` scripted commands: step, inspect, quit.
    let stepped = m(
        dir.path(),
        &[
            "pdb",
            "-c",
            "n",
            "-c",
            "n",
            "-c",
            "p x",
            "-c",
            "q",
            "script.py",
        ],
    );
    assert_exit(&stepped, 0);
    assert!(stepped.stdout.contains("21\n"), "{}", stepped.stdout);

    // `-c continue` runs script with args, prints restart notice, and exits cleanly on EOF.
    let cont = m(dir.path(), &["pdb", "-c", "continue", "script.py", "argA"]);
    assert_exit(&cont, 0);
    assert!(cont.stdout.contains("VAL 42 ['argA']\n"), "{}", cont.stdout);
    assert!(
        cont.stdout
            .contains("The program finished and will be restarted\n"),
        "{}",
        cont.stdout
    );

    // `-m` module target with `-c continue`.
    let mod_run = m(
        dir.path(),
        &["pdb", "-c", "continue", "-m", "mod_dbg", "m1"],
    );
    assert_exit(&mod_run, 0);
    assert!(
        mod_run.stdout.contains("MOD_DBG 7 ['m1']\n"),
        "{}",
        mod_run.stdout
    );
    assert!(
        mod_run
            .stdout
            .contains("The program finished and will be restarted\n"),
        "{}",
        mod_run.stdout
    );

    // Post-mortem debugging on uncaught exception with stdin commands.
    let pm = m_stdin(
        dir.path(),
        &["pdb", "-c", "continue", "crash.py"],
        b"p secret\nq\n",
    );
    assert_exit(&pm, 0);
    assert!(pm.stderr.contains("ValueError: kaboom"), "{}", pm.stderr);
    assert!(
        pm.stdout
            .contains("Uncaught exception. Entering post mortem debugging\n"),
        "{}",
        pm.stdout
    );
    assert!(pm.stdout.contains("123\n"), "{}", pm.stdout);
    assert!(
        pm.stdout.contains("Post mortem debugger finished."),
        "{}",
        pm.stdout
    );

    // Script calling `sys.exit(4)` prints exit notice and stops on `q` from stdin.
    let exited = m_stdin(dir.path(), &["pdb", "-c", "continue", "exits.py"], b"q\n");
    assert_exit(&exited, 0);
    assert!(exited.stdout.contains("exiting\n"), "{}", exited.stdout);
    assert!(
        exited
            .stdout
            .contains("The program exited via sys.exit(). Exit status: 4\n"),
        "{}",
        exited.stdout
    );

    // Error exit codes: missing file, directory, syntax error, nonexistent module, bad option.
    let missing = m(dir.path(), &["pdb", "nope.py"]);
    assert_exit(&missing, 1);
    assert_eq!(missing.stdout, "Error: nope.py does not exist\n");

    let is_dir = m(dir.path(), &["pdb", "subdir"]);
    assert_exit(&is_dir, 1);
    assert_eq!(is_dir.stdout, "Error: subdir is a directory\n");

    let syntax = m(dir.path(), &["pdb", "-c", "continue", "bad.py"]);
    assert_exit(&syntax, 1);
    assert!(syntax.stderr.contains("SyntaxError"), "{}", syntax.stderr);

    let bad_mod = m(dir.path(), &["pdb", "-m", "no_such_module_u21"]);
    assert_exit(&bad_mod, 1);
    assert!(
        bad_mod
            .stdout
            .contains("ImportError: No module named no_such_module_u21"),
        "{}",
        bad_mod.stdout
    );

    let bad_opt = m(dir.path(), &["pdb", "-z"]);
    assert_exit(&bad_opt, 1);
    assert!(bad_opt.stderr.contains("GetoptError"), "{}", bad_opt.stderr);
}

// ── direct `<module>.main()` calls ──────────────────────────────────────────

#[test]
fn debug_and_profile_mains_are_exposed_and_callable_directly() {
    let dir = TempDir::new("direct_u21");
    dir.write("tiny.py", "def f():\n    return 7\nprint('TINY', f())\n");

    let script = "\
import sys, cProfile, profile, trace, pdb
assert all(hasattr(m, 'main') for m in (cProfile, profile, trace, pdb))

sys.argv = ['cProfile.py', '-o', 'cp.prof', 'tiny.py']
parser = cProfile.main()
assert parser is not None

sys.argv = ['profile.py', '-o', 'py.prof', 'tiny.py']
parser2 = profile.main()
assert parser2 is not None

sys.argv = ['trace.py', '--count', '-C', 'cov', 'tiny.py']
trace.main()

sys.argv = ['pdb.py', '-c', 'p 40 + 2', '-c', 'q', 'tiny.py']
pdb.main()
print('ALL_OK')
";
    let run = run_in(dir.path(), &["-c", script], b"");
    assert_exit(&run, 0);
    assert!(run.stdout.contains("TINY 7\n"), "{}", run.stdout);
    assert!(run.stdout.contains("42\n"), "{}", run.stdout);
    assert!(run.stdout.ends_with("ALL_OK\n"), "{}", run.stdout);
    assert!(dir.join("cp.prof").is_file());
    assert!(dir.join("py.prof").is_file());
    assert!(dir.join("cov/tiny.cover").is_file());
}
