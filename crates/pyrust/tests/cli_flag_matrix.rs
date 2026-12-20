//! Differential CLI flag matrix integration tests comparing PyRust directly
//! against local CPython 3.12 (issue #4267 / T28).
//!
//! Covers thin/zero-coverage flags (`-B`, `-s`, `-u`, `-d`, `-R`, `-q`, `-P`,
//! `--check-hash-based-pycs`), bundled short flags (`-BEsS`, `-OB`, `-OOB`,
//! `-bb`, `-qB`, `-IB`, attached `-c` / `-m`), `-I` / `-E` / env var
//! interactions, `-O` / `-OO` optimization semantics, `-W` filter ordering,
//! `-c` / `-m` / `-` / `--` termination & `sys.argv` semantics, and unknown /
//! invalid flag error formatting (`-?`, `-J`, `-Z`, `--nonexistent-flag`).
//!
//! Every child process runs with a clean `PYTHON*`-scrubbed environment,
//! `BROWSER=""`, and a wall-clock timeout derived from `support/child_limits`.

#[path = "support/child_limits.rs"]
mod child_limits;

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

type FlagCase<'a> = (&'a str, &'a [&'a str], &'a [(&'a str, &'a str)]);

#[derive(Debug, Clone)]
struct PythonInfo {
    bin: PathBuf,
    resolved_executable: Option<String>,
}

#[derive(Debug)]
struct RunResult {
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

/// Discover CPython 3.12 using the same precedence as `parity_compare.rs`:
/// `PYRUST_PYTHON` -> ancestor `.venv` -> `python3.12` -> platform fallback.
fn find_python_executable(root: &Path) -> PathBuf {
    if let Some(python) = env::var_os("PYRUST_PYTHON") {
        return PathBuf::from(python);
    }

    let mut dir = root;
    loop {
        let venv_unix = dir.join(".venv").join("bin").join("python");
        if venv_unix.exists() {
            return venv_unix;
        }
        let venv_win = dir.join(".venv").join("Scripts").join("python.exe");
        if venv_win.exists() {
            return venv_win;
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => break,
        }
    }

    // On Windows, `CreateProcessW`/`SearchPathW` does not append `.exe` when a
    // filename already contains a dot (`python3.12`), so probe `python3.12.exe`
    // explicitly before falling back to `python`.
    let candidates: &[&str] = if cfg!(windows) {
        &["python3.12.exe", "python3.12", "python", "py"]
    } else {
        &["python3.12", "python3"]
    };
    let mut first_working: Option<PathBuf> = None;
    for candidate in candidates {
        if let Ok(out) = Command::new(candidate)
            .env("BROWSER", "")
            .arg("--version")
            .output()
            && out.status.success()
        {
            let ver = String::from_utf8_lossy(&out.stdout);
            if ver.starts_with("Python 3.12.") {
                return PathBuf::from(candidate);
            }
            if first_working.is_none() {
                first_working = Some(PathBuf::from(candidate));
            }
        }
    }
    first_working.unwrap_or_else(|| PathBuf::from(candidates.last().copied().unwrap_or("python3")))
}

fn cpython_info() -> &'static PythonInfo {
    static CACHED: OnceLock<PythonInfo> = OnceLock::new();
    CACHED.get_or_init(|| {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let bin = find_python_executable(&manifest_dir);
        let resolved_executable = Command::new(&bin)
            .env("BROWSER", "")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .replace("\r\n", "\n")
            })
            .filter(|s| !s.is_empty());
        PythonInfo {
            bin,
            resolved_executable,
        }
    })
}

fn strip_win_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let raw = env::temp_dir().join(format!(
            "pyrust_cli_matrix_{tag}_{}_{}",
            std::process::id(),
            n
        ));
        fs::create_dir_all(&raw).expect("create temp dir");
        let canonical = fs::canonicalize(&raw).unwrap_or(raw);
        Self(strip_win_verbatim(canonical))
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let full = self.0.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&full, content).expect("write fixture file");
        full
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn drain_pipe<R: Read + Send + 'static>(mut pipe: R) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

fn run_interpreter(
    bin: &Path,
    cwd: Option<&Path>,
    args: &[&str],
    extra_env: &[(&str, &str)],
    stdin_data: Option<&str>,
) -> RunResult {
    let mut cmd = Command::new(bin);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    // Scrub all host PYTHON* variables so every matrix vector starts from a
    // clean interpreter environment.
    for (k, _) in env::vars_os() {
        if k.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("PYTHON")
        {
            cmd.env_remove(k);
        }
    }
    cmd.env("BROWSER", "");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.args(args)
        .stdin(if stdin_data.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .unwrap_or_else(|e| panic!("failed to spawn {}: {e}", bin.display()));

    if let Some(input) = stdin_data
        && let Some(mut pipe) = child.stdin.take()
    {
        let _ = pipe.write_all(input.as_bytes());
    }

    let stdout_rx = drain_pipe(child.stdout.take().expect("stdout piped"));
    let stderr_rx = drain_pipe(child.stderr.take().expect("stderr piped"));

    let timeout_secs = child_limits::child_timeout_secs();
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut poll = Duration::from_micros(200);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!(
                        "{} timed out after {timeout_secs}s for args {args:?}",
                        bin.display()
                    );
                }
                thread::sleep(poll);
                poll = (poll * 2).min(Duration::from_millis(10));
            }
            Err(e) => panic!("failed to wait on {}: {e}", bin.display()),
        }
    };

    let stdout_bytes = stdout_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_default();
    let stderr_bytes = stderr_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_default();

    RunResult {
        exit_code: status.code(),
        stdout: String::from_utf8_lossy(&stdout_bytes).replace("\r\n", "\n"),
        stderr: String::from_utf8_lossy(&stderr_bytes).replace("\r\n", "\n"),
    }
}

fn looks_like_interpreter_prog(prefix: &str) -> bool {
    let lower = prefix.to_ascii_lowercase();
    let tail = lower.rsplit(['/', '\\']).next().unwrap_or(lower.as_str());
    tail.starts_with("python") || tail.starts_with("pyrust")
}

/// Normalize executable paths (`argv[0]`, resolved `sys.executable`, `.exe`)
/// to `<PROG>` so error/usage messages compare cleanly across CPython & PyRust.
fn normalize_prog(text: &str, bin: &Path, extra_prog: Option<&str>) -> String {
    let mut out = text.replace("\r\n", "\n");
    if let Some(resolved) = extra_prog
        && (resolved.contains('/') || resolved.contains('\\'))
    {
        out = out.replace(resolved, "<PROG>");
    }
    let raw_bin = bin.to_string_lossy();
    if raw_bin.contains('/') || raw_bin.contains('\\') {
        out = out.replace(raw_bin.as_ref(), "<PROG>");
    }
    if let Ok(canon) = fs::canonicalize(bin) {
        let canon = strip_win_verbatim(canon);
        let canon_str = canon.to_string_lossy();
        if canon_str.contains('/') || canon_str.contains('\\') {
            out = out.replace(canon_str.as_ref(), "<PROG>");
        }
    }

    let mut normalized_lines = Vec::new();
    for line in out.split('\n') {
        if let Some(rest) = line.strip_prefix("usage: ")
            && let Some(idx) = rest.find(" [option] ...")
        {
            normalized_lines.push(format!("usage: <PROG>{}", &rest[idx..]));
            continue;
        }
        if let Some((prefix, suffix)) = line.split_once(": ")
            && looks_like_interpreter_prog(prefix)
            && (suffix.starts_with("can't open file ") || suffix.starts_with("No module named "))
        {
            normalized_lines.push(format!("<PROG>: {suffix}"));
            continue;
        }
        normalized_lines.push(line.to_string());
    }
    normalized_lines.join("\n")
}

/// Compare return code, normalized stdout, and normalized stderr of PyRust
/// directly against local CPython 3.12 for a single CLI vector.
fn assert_cli_parity(
    label: &str,
    cwd: Option<&Path>,
    args: &[&str],
    extra_env: &[(&str, &str)],
    stdin_data: Option<&str>,
) -> (RunResult, RunResult) {
    let cpy = cpython_info();
    let pyrust = pyrust_bin();

    let expected = run_interpreter(&cpy.bin, cwd, args, extra_env, stdin_data);
    let actual = run_interpreter(&pyrust, cwd, args, extra_env, stdin_data);

    let exp_out = normalize_prog(
        &expected.stdout,
        &cpy.bin,
        cpy.resolved_executable.as_deref(),
    );
    let act_out = normalize_prog(&actual.stdout, &pyrust, None);
    let exp_err = normalize_prog(
        &expected.stderr,
        &cpy.bin,
        cpy.resolved_executable.as_deref(),
    );
    let act_err = normalize_prog(&actual.stderr, &pyrust, None);

    assert_eq!(
        actual.exit_code, expected.exit_code,
        "[{label}] exit code mismatch for args={args:?} env={extra_env:?}\n\
         --- CPython stdout ---\n{exp_out}\n--- CPython stderr ---\n{exp_err}\n\
         --- PyRust stdout ---\n{act_out}\n--- PyRust stderr ---\n{act_err}"
    );
    assert_eq!(
        act_out, exp_out,
        "[{label}] stdout mismatch for args={args:?} env={extra_env:?}\n\
         --- CPython stderr ---\n{exp_err}\n--- PyRust stderr ---\n{act_err}"
    );
    assert_eq!(
        act_err, exp_err,
        "[{label}] stderr mismatch for args={args:?} env={extra_env:?}\n\
         --- CPython stdout ---\n{exp_out}\n--- PyRust stdout ---\n{act_out}"
    );

    (expected, actual)
}

/// Strip echoed `<string>` source and caret lines from tracebacks for cases
/// where PyRust echoes `-c` source while CPython omits it (same normalization
/// convention as `parity_compare.rs`).
fn normalize_string_traceback(stderr: &str) -> String {
    let mut lines = Vec::new();
    for line in stderr.lines() {
        let trimmed = line.trim();
        if line.starts_with("    ")
            || (!trimmed.is_empty() && trimmed.chars().all(|c| c == '^' || c == '~'))
        {
            continue;
        }
        lines.push(line);
    }
    lines.join("\n")
}

// ── 1. Previously zero / thin-coverage individual flags ──────────────────────

#[test]
fn thin_coverage_individual_flags_parity() {
    let cases: &[FlagCase<'_>] = &[
        (
            "-B sets dont_write_bytecode",
            &[
                "-B",
                "-c",
                "import sys; print(sys.flags.dont_write_bytecode, sys.dont_write_bytecode)",
            ],
            &[],
        ),
        (
            "-BB clamps dont_write_bytecode to 1",
            &[
                "-BB",
                "-c",
                "import sys; print(sys.flags.dont_write_bytecode, sys.dont_write_bytecode)",
            ],
            &[],
        ),
        (
            "-s disables user site",
            &[
                "-s",
                "-c",
                "import site, sys; print(sys.flags.no_user_site, site.ENABLE_USER_SITE)",
            ],
            &[],
        ),
        (
            "-ss clamps no_user_site to 1",
            &["-ss", "-c", "import sys; print(sys.flags.no_user_site)"],
            &[],
        ),
        (
            "-d sets debug=1",
            &["-d", "-c", "import sys; print(sys.flags.debug)"],
            &[],
        ),
        (
            "-dd increments debug=2",
            &["-dd", "-c", "import sys; print(sys.flags.debug)"],
            &[],
        ),
        (
            "-R enables hash randomization and overrides PYTHONHASHSEED=0",
            &[
                "-R",
                "-c",
                "import sys; print(sys.flags.hash_randomization)",
            ],
            &[("PYTHONHASHSEED", "0")],
        ),
        (
            "-q sets quiet=1",
            &["-q", "-c", "import sys; print(sys.flags.quiet)"],
            &[],
        ),
        (
            "-qq increments quiet=2",
            &["-qq", "-c", "import sys; print(sys.flags.quiet)"],
            &[],
        ),
        (
            "-P enables safe_path and omits empty sys.path entry",
            &[
                "-P",
                "-c",
                "import sys; print(sys.flags.safe_path, '' in sys.path)",
            ],
            &[],
        ),
    ];

    for &(label, args, envs) in cases {
        let (exp, _) = assert_cli_parity(label, None, args, envs, None);
        assert_eq!(exp.exit_code, Some(0), "[{label}] expected exit 0");
    }
}

// ── 2. -u (unbuffered) and PYTHONUNBUFFERED parity ───────────────────────────

#[test]
fn unbuffered_flag_and_env_parity() {
    let probe = "import sys; print(\
        sys.stdout.write_through, \
        sys.stdout.line_buffering, \
        type(sys.stdout.buffer).__name__, \
        sys.stderr.write_through, \
        sys.stderr.line_buffering, \
        type(sys.stderr.buffer).__name__, \
        type(sys.stdin.buffer).__name__\
    )";

    let cases: &[FlagCase<'_>] = &[
        ("default buffered stdio", &["-c", probe], &[]),
        ("-u unbuffered stdout/stderr", &["-u", "-c", probe], &[]),
        (
            "PYTHONUNBUFFERED=1 unbuffered",
            &["-c", probe],
            &[("PYTHONUNBUFFERED", "1")],
        ),
        (
            "PYTHONUNBUFFERED=0 stays buffered",
            &["-c", probe],
            &[("PYTHONUNBUFFERED", "0")],
        ),
        (
            "-E ignores PYTHONUNBUFFERED=1",
            &["-E", "-c", probe],
            &[("PYTHONUNBUFFERED", "1")],
        ),
    ];

    for &(label, args, envs) in cases {
        let (exp, _) = assert_cli_parity(label, None, args, envs, None);
        assert_eq!(exp.exit_code, Some(0), "[{label}] expected exit 0");
    }
}

// ── 3. --check-hash-based-pycs modes and validation errors ───────────────────

#[test]
fn check_hash_based_pycs_modes_and_errors_parity() {
    for mode in ["default", "always", "never"] {
        let label = format!("--check-hash-based-pycs {mode}");
        let (exp, _) = assert_cli_parity(
            &label,
            None,
            &[
                "--check-hash-based-pycs",
                mode,
                "-c",
                "import _imp; print(_imp.check_hash_based_pycs)",
            ],
            &[],
            None,
        );
        assert_eq!(exp.exit_code, Some(0));
        assert_eq!(exp.stdout, format!("{mode}\n"));
    }

    let (bad, _) = assert_cli_parity(
        "--check-hash-based-pycs invalid value",
        None,
        &["--check-hash-based-pycs", "bogus"],
        &[],
        None,
    );
    assert_eq!(bad.exit_code, Some(2));

    let (missing, _) = assert_cli_parity(
        "--check-hash-based-pycs missing argument",
        None,
        &["--check-hash-based-pycs"],
        &[],
        None,
    );
    assert_eq!(missing.exit_code, Some(2));
}

// ── 4. Bundled short flags & attached -c ─────────────────────────────────────

#[test]
fn bundled_short_flags_parity() {
    let cases: &[FlagCase<'_>] = &[
        (
            "-BEsS bundle ignores env and site",
            &[
                "-BEsS",
                "-c",
                "import sys; print(\
                    sys.flags.dont_write_bytecode, \
                    sys.flags.ignore_environment, \
                    sys.flags.no_user_site, \
                    sys.flags.no_site, \
                    sys.flags.optimize, \
                    'site' in sys.modules\
                )",
            ],
            &[("PYTHONOPTIMIZE", "2")],
        ),
        (
            "-OB bundle",
            &[
                "-OB",
                "-c",
                "import sys; print(sys.flags.optimize, sys.flags.dont_write_bytecode, __debug__)",
            ],
            &[],
        ),
        (
            "-OOB bundle",
            &[
                "-OOB",
                "-c",
                "import sys; print(sys.flags.optimize, sys.flags.dont_write_bytecode, __debug__)",
            ],
            &[],
        ),
        (
            "-bb bundle",
            &[
                "-bb",
                "-c",
                "import sys; print(sys.flags.bytes_warning, sys.warnoptions)",
            ],
            &[],
        ),
        (
            "-qB bundle",
            &[
                "-qB",
                "-c",
                "import sys; print(sys.flags.quiet, sys.flags.dont_write_bytecode)",
            ],
            &[],
        ),
        (
            "-IB bundle",
            &[
                "-IB",
                "-c",
                "import sys; print(\
                    sys.flags.isolated, \
                    sys.flags.ignore_environment, \
                    sys.flags.no_user_site, \
                    sys.flags.safe_path, \
                    sys.flags.dont_write_bytecode, \
                    sys.flags.optimize\
                )",
            ],
            &[("PYTHONOPTIMIZE", "2")],
        ),
        (
            "-IEsS repeated boolean flags clamp to 1",
            &[
                "-IEsS",
                "-EE",
                "-SS",
                "-c",
                "import sys; print(\
                    sys.flags.isolated, \
                    sys.flags.ignore_environment, \
                    sys.flags.no_user_site, \
                    sys.flags.no_site\
                )",
            ],
            &[],
        ),
        ("attached -cprint(1)", &["-cprint(1)"], &[]),
        (
            "bundled -Bc attached command with trailing args",
            &[
                "-Bcimport sys; print(sys.flags.dont_write_bytecode, sys.argv)",
                "a",
                "-m",
                "ignored",
            ],
            &[],
        ),
    ];

    for &(label, args, envs) in cases {
        let (exp, _) = assert_cli_parity(label, None, args, envs, None);
        assert_eq!(exp.exit_code, Some(0), "[{label}] expected exit 0");
    }
}

// ── 5. Attached and bundled -m ───────────────────────────────────────────────

#[test]
fn bundled_and_attached_dash_m_parity() {
    let dir = TempDir::new("bundled_m");
    dir.write(
        "matrix_mod.py",
        "import sys\n\
         print(\n\
             __name__,\n\
             sys.argv[1:],\n\
             sys.flags.dont_write_bytecode,\n\
             sys.flags.optimize,\n\
             sys.flags.quiet,\n\
         )\n",
    );

    let cases: &[(&str, &[&str])] = &[
        ("attached -m", &["-mmatrix_mod", "x", "--flag"]),
        ("bundled -Bm attached", &["-Bmmatrix_mod", "a", "-c", "b"]),
        ("bundled -OBqm attached", &["-OBqmmatrix_mod", "z"]),
    ];

    for &(label, args) in cases {
        let (exp, _) = assert_cli_parity(label, Some(dir.path()), args, &[], None);
        assert_eq!(exp.exit_code, Some(0), "[{label}] expected exit 0");
    }
}

// ── 6. Isolation (-I vs -E vs default) & PYTHON* env interactions ────────────

#[test]
fn isolation_flags_and_env_interactions_parity() {
    let ext_dir = TempDir::new("env_pythonpath");
    ext_dir.write("ext_only_mod.py", "TAG = 'from_pythonpath'\n");
    let ext_path = ext_dir.path().to_string_lossy().into_owned();

    let probe = concat!(
        "import sys\n",
        "try:\n",
        "    import ext_only_mod\n",
        "    ext = ext_only_mod.TAG\n",
        "except ModuleNotFoundError:\n",
        "    ext = None\n",
        "print(\n",
        "    sys.flags.isolated,\n",
        "    sys.flags.ignore_environment,\n",
        "    sys.flags.no_user_site,\n",
        "    sys.flags.safe_path,\n",
        "    sys.flags.optimize,\n",
        "    sys.flags.dont_write_bytecode,\n",
        "    sys.flags.hash_randomization,\n",
        "    sys.warnoptions,\n",
        "    '' in sys.path,\n",
        "    ext,\n",
        ")\n",
    );

    let full_env: &[(&str, &str)] = &[
        ("PYTHONPATH", &ext_path),
        ("PYTHONOPTIMIZE", "2"),
        ("PYTHONDONTWRITEBYTECODE", "1"),
        ("PYTHONHASHSEED", "0"),
        ("PYTHONNOUSERSITE", "1"),
        ("PYTHONSAFEPATH", "1"),
        ("PYTHONWARNINGS", "error"),
    ];

    assert_cli_parity(
        "default honors all PYTHON* vars",
        None,
        &["-c", probe],
        full_env,
        None,
    );
    assert_cli_parity(
        "-E ignores all PYTHON* vars",
        None,
        &["-E", "-c", probe],
        full_env,
        None,
    );
    assert_cli_parity(
        "-I isolates and ignores all PYTHON* vars",
        None,
        &["-I", "-c", probe],
        full_env,
        None,
    );

    // Zero-value env semantics: PYTHONDONTWRITEBYTECODE=0 and PYTHONNOUSERSITE=0
    // stay 0, while PYTHONSAFEPATH=0 still sets safe_path=True.
    assert_cli_parity(
        "zero-value env vars",
        None,
        &[
            "-c",
            "import sys; print(sys.flags.dont_write_bytecode, sys.flags.no_user_site, sys.flags.safe_path)",
        ],
        &[
            ("PYTHONDONTWRITEBYTECODE", "0"),
            ("PYTHONNOUSERSITE", "0"),
            ("PYTHONSAFEPATH", "0"),
        ],
        None,
    );

    // CLI + env count flags take max(cli, env), not sum.
    assert_cli_parity(
        "PYTHONOPTIMIZE=2 + -O and PYTHONDEBUG=2 + -d take max",
        None,
        &[
            "-O",
            "-d",
            "-c",
            "import sys; print(sys.flags.optimize, sys.flags.debug)",
        ],
        &[("PYTHONOPTIMIZE", "2"), ("PYTHONDEBUG", "2")],
        None,
    );
    assert_cli_parity(
        "PYTHONOPTIMIZE=1 + -OO takes max",
        None,
        &["-OO", "-c", "import sys; print(sys.flags.optimize)"],
        &[("PYTHONOPTIMIZE", "1")],
        None,
    );
}

// ── 7. -O / -OO optimization, __debug__, assert stripping, docstrings ────────

#[test]
fn optimize_levels_asserts_and_docstrings_parity() {
    let script = concat!(
        "\"\"\"mod doc\"\"\"\n",
        "import builtins, sys\n",
        "def f():\n",
        "    \"\"\"fn doc\"\"\"\n",
        "    try:\n",
        "        assert False, 'tripped'\n",
        "        return 'stripped'\n",
        "    except AssertionError as e:\n",
        "        return f'fired:{e}'\n",
        "class C:\n",
        "    \"\"\"cls doc\"\"\"\n",
        "print(sys.flags.optimize, __debug__, builtins.__debug__, f(), __doc__, f.__doc__, C.__doc__)\n",
    );

    let cases: &[FlagCase<'_>] = &[
        ("default optimize=0", &["-c", script], &[]),
        (
            "-O strips asserts keeps docstrings",
            &["-O", "-c", script],
            &[],
        ),
        (
            "-OO strips asserts and docstrings",
            &["-OO", "-c", script],
            &[],
        ),
        ("-OOO optimize=3", &["-OOO", "-c", script], &[]),
        (
            "PYTHONOPTIMIZE=2 matches -OO",
            &["-c", script],
            &[("PYTHONOPTIMIZE", "2")],
        ),
    ];

    for &(label, args, envs) in cases {
        let (exp, _) = assert_cli_parity(label, None, args, envs, None);
        assert_eq!(exp.exit_code, Some(0), "[{label}] expected exit 0");
    }
}

// ── 8. -W warning filter combos and precedence order ─────────────────────────

#[test]
fn warning_flag_combos_and_order_parity() {
    let filter_probe = concat!(
        "import sys, warnings\n",
        "print(sys.warnoptions)\n",
        "print([(a, c.__name__, m) for a, _, c, m, _ in warnings.filters])\n",
    );

    let cases: &[FlagCase<'_>] = &[
        (
            "-W ignore silences UserWarning",
            &[
                "-W",
                "ignore",
                "-c",
                "import warnings; warnings.warn('quiet'); print('done')",
            ],
            &[],
        ),
        (
            "-W error raises UserWarning",
            &[
                "-W",
                "error",
                "-c",
                concat!(
                    "import warnings\n",
                    "try:\n",
                    "    warnings.warn('boom')\n",
                    "except UserWarning as e:\n",
                    "    print('caught', e)\n",
                ),
            ],
            &[],
        ),
        (
            "-W default::DeprecationWarning filter list",
            &["-W", "default::DeprecationWarning", "-c", filter_probe],
            &[],
        ),
        (
            "multiple -W options preserve reverse-prepend precedence",
            &[
                "-W",
                "ignore",
                "-W",
                "error::UserWarning",
                "-W",
                "default::DeprecationWarning",
                "-c",
                filter_probe,
            ],
            &[],
        ),
        (
            "PYTHONWARNINGS followed by -W precedence",
            &["-W", "error::UserWarning", "-c", filter_probe],
            &[("PYTHONWARNINGS", "ignore,once::RuntimeWarning")],
        ),
        (
            "attached -Wignore and bundled -BWerror::UserWarning",
            &["-Wignore", "-BWerror::UserWarning", "-c", filter_probe],
            &[],
        ),
    ];

    for &(label, args, envs) in cases {
        let (exp, _) = assert_cli_parity(label, None, args, envs, None);
        assert_eq!(exp.exit_code, Some(0), "[{label}] expected exit 0");
    }

    // Also verify uncaught -W error produces exit code 1 and matching exception.
    let cpy = cpython_info();
    let pyrust = pyrust_bin();
    let uncaught_args = &[
        "-W",
        "error",
        "-c",
        "import warnings; warnings.warn('boom')",
    ];
    let exp = run_interpreter(&cpy.bin, None, uncaught_args, &[], None);
    let act = run_interpreter(&pyrust, None, uncaught_args, &[], None);
    assert_eq!(act.exit_code, exp.exit_code);
    assert_eq!(exp.exit_code, Some(1));
    assert_eq!(act.stdout, exp.stdout);
    assert_eq!(
        normalize_string_traceback(&act.stderr),
        normalize_string_traceback(&exp.stderr),
        "[-W error uncaught] traceback mismatch"
    );
}

// ── 9. -c, -m, - (stdin), and script option termination & sys.argv ───────────

#[test]
fn dash_c_dash_m_stdin_conflicts_and_argv_parity() {
    let dir = TempDir::new("termination_argv");
    dir.write("argv_mod.py", "import sys; print('mod', sys.argv[1:])\n");
    dir.write("argv_script.py", "import sys; print('script', sys.argv)\n");

    assert_cli_parity(
        "-c terminates options before -m and unknown flags",
        Some(dir.path()),
        &[
            "-c",
            "import sys; print(sys.argv)",
            "-m",
            "argv_mod",
            "-V",
            "--unknown",
        ],
        &[],
        None,
    );

    assert_cli_parity(
        "-m terminates options before -c and unknown flags",
        Some(dir.path()),
        &["-m", "argv_mod", "-c", "print(999)", "-V", "--unknown"],
        &[],
        None,
    );

    assert_cli_parity(
        "- (stdin) terminates options before -c and -m",
        Some(dir.path()),
        &["-", "-c", "print(999)", "-m", "argv_mod", "--arg"],
        &[],
        Some("import sys; print('stdin', sys.argv)\n"),
    );

    assert_cli_parity(
        "script file terminates options before -c -m -V",
        Some(dir.path()),
        &["argv_script.py", "-c", "x", "-m", "y", "-V", "--unknown"],
        &[],
        None,
    );

    assert_cli_parity(
        "no args with piped stdin sets sys.argv=['']",
        Some(dir.path()),
        &[],
        &[],
        Some("import sys; print('plain_stdin', sys.argv)\n"),
    );

    assert_cli_parity(
        "empty -c command exits 0 with no output",
        None,
        &["-c", ""],
        &[],
        None,
    );
}

// ── 10. -- separator interactions ────────────────────────────────────────────

#[test]
fn double_dash_separator_parity() {
    let dir = TempDir::new("double_dash");
    dir.write(
        "-dash-script.py",
        "import os, sys; print('dash_script', sys.argv, os.path.basename(__file__))\n",
    );

    assert_cli_parity(
        "-- executes dash-prefixed script file",
        Some(dir.path()),
        &["--", "-dash-script.py", "--after", "-c", "x"],
        &[],
        None,
    );

    assert_cli_parity(
        "-- - reads stdin with trailing args",
        Some(dir.path()),
        &["--", "-", "arg1", "-c", "x"],
        &[],
        Some("import sys; print('dd_stdin', sys.argv)\n"),
    );

    assert_cli_parity(
        "-- alone reads piped stdin with sys.argv=['']",
        Some(dir.path()),
        &["--"],
        &[],
        Some("import sys; print('dd_empty', sys.argv)\n"),
    );

    let (missing, _) = assert_cli_parity(
        "-- -c treats -c as missing script file (rc=2)",
        Some(dir.path()),
        &["--", "-c", "print(1)"],
        &[],
        None,
    );
    assert_eq!(missing.exit_code, Some(2));
}

// ── 11. Unknown & invalid flags (rc=2 + error formatting parity) ─────────────

#[test]
fn unknown_and_invalid_flags_error_parity() {
    let cases: &[(&str, &[&str])] = &[
        ("unknown short flag -Z", &["-Z"]),
        ("reserved Jython flag -J", &["-J"]),
        ("bundled reserved flag -BJ", &["-BJ"]),
        ("bundled unknown flag -BZ", &["-BZ"]),
        (
            "unknown long flag --nonexistent-flag",
            &["--nonexistent-flag"],
        ),
        ("missing -c argument", &["-c"]),
        ("missing -m argument", &["-m"]),
        ("missing -W argument", &["-W"]),
        ("missing -X argument", &["-X"]),
    ];

    for &(label, args) in cases {
        let (exp, _) = assert_cli_parity(label, None, args, &[], None);
        assert_eq!(exp.exit_code, Some(2), "[{label}] expected exit 2");
    }
}

// ── 12. -? help flag and option precedence parity ────────────────────────────

#[test]
fn help_question_mark_and_flag_precedence_parity() {
    let cpy = cpython_info();
    let pyrust = pyrust_bin();

    // -?, -? --nonexistent-flag, and -B? all exit 0 with empty stderr and
    // matching usage header (full help body text intentionally differs slightly
    // between CPython and PyRust, e.g. PyRust documents `--emit mir`).
    for (label, args) in [
        ("-? prints help and exits 0", &["-?"][..]),
        (
            "-? short-circuits before unknown flags",
            &["-?", "--nonexistent-flag"][..],
        ),
        ("bundled -B? prints help and exits 0", &["-B?"][..]),
    ] {
        let exp = run_interpreter(&cpy.bin, None, args, &[], None);
        let act = run_interpreter(&pyrust, None, args, &[], None);
        assert_eq!(act.exit_code, exp.exit_code, "[{label}] exit code");
        assert_eq!(exp.exit_code, Some(0), "[{label}] expected exit 0");
        assert_eq!(act.stderr, exp.stderr, "[{label}] stderr");
        let exp_first = normalize_prog(
            exp.stdout.lines().next().unwrap_or(""),
            &cpy.bin,
            cpy.resolved_executable.as_deref(),
        );
        let act_first = normalize_prog(act.stdout.lines().next().unwrap_or(""), &pyrust, None);
        assert_eq!(act_first, exp_first, "[{label}] usage header");
    }

    // Unlike -h/-?, -V does NOT short-circuit unknown options that follow it.
    let (v_bad, _) = assert_cli_parity(
        "-V followed by unknown flag still exits 2",
        None,
        &["-V", "--nonexistent-flag"],
        &[],
        None,
    );
    assert_eq!(v_bad.exit_code, Some(2));
}
